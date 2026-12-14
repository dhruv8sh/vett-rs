//! Finds running agent and IDE launcher sessions on the machine.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use vett_core::Timestamp;
use vett_core::agent::AgentProcess;
use vett_core::error::PortError;
use vett_core::ports::Processes;

/// The environment variable vett sets on the sessions it launches.
const TASK_VAR: &str = "VETT_TASK";

/// What the matcher needs to know about one process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: u32,
    pub parent: Option<u32>,
    pub name: String,
    pub cmd: Vec<String>,
    pub cwd: Option<PathBuf>,
    /// Unix seconds.
    pub started: i64,
    pub vett_task: Option<String>,
}

/// A session matched from a [`ProcInfo`] by a [`ProcessMatcher`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchedSession {
    pub launcher: &'static str,
    pub cwd: PathBuf,
    pub status: Option<String>,
}

/// Pluggable rule that recognizes one kind of running agent/launcher process.
pub trait ProcessMatcher: Send + Sync {
    fn match_proc(&self, proc: &ProcInfo, ancestors: &[&ProcInfo]) -> Option<MatchedSession>;
}

fn file_name(arg: &str) -> Option<&OsStr> {
    Path::new(arg).file_name()
}

fn is_vscode_proc(p: &ProcInfo) -> bool {
    matches!(
        p.name.as_str(),
        "code" | "Code" | "code-insiders" | "Code - Insiders" | "cursor" | "Cursor"
    ) || (p.name == "Electron"
        && p.cmd.first().is_some_and(|exe| {
            exe.contains("Visual Studio Code")
                || exe.contains("/code/")
                || exe.contains("Cursor.app")
        }))
        || p.cmd.iter().any(|a| a == "--type=extensionHost")
}

fn is_shell(p: &ProcInfo) -> bool {
    let base = p.name.strip_prefix('-').unwrap_or(&p.name);
    let base = Path::new(base)
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or(base);
    matches!(
        base,
        "sh" | "bash" | "zsh" | "fish" | "dash" | "ash" | "ksh" | "tcsh" | "csh" | "nu" | "pwsh"
    )
}

fn is_vscode_extension_host(p: &ProcInfo) -> bool {
    p.cmd.iter().any(|a| a == "--type=extensionHost")
}

fn is_vscode_pty_host(p: &ProcInfo) -> bool {
    p.cmd.iter().any(|a| a == "--type=ptyHost")
}

/// Returns `true` only when the nearest VS Code ancestor is the extension host with no
/// shell or PTY host between it and the agent process (excludes integrated terminals).
fn is_vscode_extension_spawned(ancestors: &[&ProcInfo]) -> bool {
    for a in ancestors {
        if is_shell(a) || is_vscode_pty_host(a) {
            return false;
        }
        if is_vscode_extension_host(a) {
            return true;
        }
        if is_vscode_proc(a) {
            return false;
        }
    }
    false
}

/// How one agent CLI's processes are recognised: the table that makes session detection
/// adapter-driven. An agent adapter adds its row here; the launcher name is the agent's name.
pub struct AgentSignature {
    /// The launcher name sessions get (the agent's name, e.g. `claude`).
    pub launcher: &'static str,
    /// The launcher name when a VS Code extension spawned it; `None`: same as `launcher`.
    pub vscode_launcher: Option<&'static str>,
    /// Process names of the native binary.
    pub names: &'static [&'static str],
    /// Interpreters the CLI may run under (`node`, `python3`, ...).
    pub interpreters: &'static [&'static str],
    /// Under an interpreter: an argument whose file name is one of these...
    pub scripts: &'static [&'static str],
    /// ...or that ends with one of these.
    pub script_suffixes: &'static [&'static str],
}

impl AgentSignature {
    fn matches(&self, p: &ProcInfo) -> bool {
        if self.names.contains(&p.name.as_str()) {
            return true;
        }
        self.interpreters.contains(&p.name.as_str())
            && p.cmd.iter().skip(1).any(|arg| {
                file_name(arg)
                    .and_then(OsStr::to_str)
                    .is_some_and(|f| self.scripts.contains(&f))
                    || self.script_suffixes.iter().any(|s| arg.ends_with(s))
            })
    }
}

const PYTHON: &[&str] = &["python", "python3"];

/// Every agent CLI vett recognises, tried in order.
pub const AGENT_SIGNATURES: &[AgentSignature] = &[
    AgentSignature {
        launcher: "claude",
        vscode_launcher: Some("vscode-claude"),
        names: &["claude"],
        interpreters: &["node"],
        scripts: &["claude"],
        script_suffixes: &["claude-code/cli.js"],
    },
    AgentSignature {
        launcher: "codex",
        vscode_launcher: Some("vscode-codex"),
        names: &["codex", "codex-app-server"],
        interpreters: &["node"],
        scripts: &["codex"],
        script_suffixes: &["codex/bin/codex.js"],
    },
    AgentSignature {
        launcher: "gemini",
        vscode_launcher: None,
        names: &["gemini"],
        interpreters: &["node"],
        scripts: &["gemini"],
        script_suffixes: &["@google/gemini-cli/dist/index.js"],
    },
    AgentSignature {
        launcher: "opencode",
        vscode_launcher: None,
        names: &["opencode"],
        interpreters: &["node", "bun"],
        scripts: &["opencode"],
        script_suffixes: &[],
    },
    AgentSignature {
        launcher: "aider",
        vscode_launcher: None,
        names: &["aider"],
        interpreters: PYTHON,
        scripts: &["aider"],
        script_suffixes: &[],
    },
];

impl ProcessMatcher for AgentSignature {
    fn match_proc(&self, proc: &ProcInfo, ancestors: &[&ProcInfo]) -> Option<MatchedSession> {
        if !self.matches(proc) {
            return None;
        }
        let cwd = proc.cwd.clone()?;
        let launcher = match self.vscode_launcher {
            Some(vscode) if is_vscode_extension_spawned(ancestors) => vscode,
            _ => self.launcher,
        };
        Some(MatchedSession {
            launcher,
            cwd,
            status: None,
        })
    }
}

/// Extracts `--folder-uri=file:///path/to/dir` from VS Code process args.
fn vscode_folder_uri(proc: &ProcInfo) -> Option<PathBuf> {
    if !is_vscode_proc(proc) {
        return None;
    }
    proc.cmd.iter().find_map(|arg| {
        let rest = arg.strip_prefix("--folder-uri=file://")?;
        let decoded = percent_decode_str(rest).decode_utf8().ok()?;
        let path = PathBuf::from(decoded.as_ref());
        path.is_absolute().then_some(path)
    })
}

/// Default process matchers tried in order for agent processes: one per agent signature.
pub fn default_matchers() -> Vec<&'static dyn ProcessMatcher> {
    AGENT_SIGNATURES
        .iter()
        .map(|s| s as &'static dyn ProcessMatcher)
        .collect()
}

fn ancestor_chain<'a>(p: &ProcInfo, by_pid: &HashMap<u32, &'a ProcInfo>) -> Vec<&'a ProcInfo> {
    let mut chain = Vec::new();
    let mut seen = HashSet::from([p.pid]);
    let mut next = p.parent;
    while let Some(pid) = next {
        if !seen.insert(pid) {
            break;
        }
        if let Some(&anc) = by_pid.get(&pid) {
            chain.push(anc);
            next = anc.parent;
        } else {
            break;
        }
    }
    chain
}

/// Running sessions among `procs` using [`default_matchers`] plus VS Code `--folder-uri`
/// windows that do not already have an active child agent session.
pub fn sessions(procs: &[ProcInfo]) -> Vec<AgentProcess> {
    sessions_with(procs, &default_matchers())
}

/// Running sessions among `procs` using custom `matchers`.
pub fn sessions_with(procs: &[ProcInfo], matchers: &[&dyn ProcessMatcher]) -> Vec<AgentProcess> {
    let by_pid: HashMap<u32, &ProcInfo> = procs.iter().map(|p| (p.pid, p)).collect();
    let mut matched_by_pid: HashMap<u32, MatchedSession> = HashMap::new();
    for p in procs {
        let ancestors = ancestor_chain(p, &by_pid);
        if let Some(m) = matchers.iter().find_map(|m| m.match_proc(p, &ancestors)) {
            matched_by_pid.insert(p.pid, m);
        }
    }

    let has_matching_ancestor = |p: &ProcInfo| {
        ancestor_chain(p, &by_pid)
            .iter()
            .any(|anc| matched_by_pid.contains_key(&anc.pid))
    };

    let mut result = Vec::new();
    let mut covered_cwds: HashSet<PathBuf> = HashSet::new();
    for p in procs {
        if let Some(m) = matched_by_pid.get(&p.pid)
            && !has_matching_ancestor(p)
            && let Ok(started) = Timestamp::from_second(p.started)
        {
            covered_cwds.insert(m.cwd.clone());
            result.push(AgentProcess {
                pid: p.pid,
                parent: p.parent,
                started,
                cwd: m.cwd.clone(),
                vett_task: p.vett_task.clone(),
                launcher: m.launcher.to_string(),
                status: m.status.clone(),
            });
        }
    }

    // Surface open VS Code workspace windows that do not already host a matched agent child.
    let mut vscode_matched_pids: HashSet<u32> = HashSet::new();
    let vscode_candidates: Vec<(&ProcInfo, PathBuf)> = procs
        .iter()
        .filter_map(|p| {
            let folder = vscode_folder_uri(p)?;
            vscode_matched_pids.insert(p.pid);
            Some((p, folder))
        })
        .collect();
    for (p, folder) in vscode_candidates {
        let anc_has_vscode = ancestor_chain(p, &by_pid)
            .iter()
            .any(|a| vscode_matched_pids.contains(&a.pid));
        if anc_has_vscode || covered_cwds.iter().any(|c| c.starts_with(&folder)) {
            continue;
        }
        if let Ok(started) = Timestamp::from_second(p.started) {
            covered_cwds.insert(folder.clone());
            result.push(AgentProcess {
                pid: p.pid,
                parent: p.parent,
                started,
                cwd: folder,
                vett_task: p.vett_task.clone(),
                launcher: "vscode".to_string(),
                status: Some("open".to_string()),
            });
        }
    }

    result
}

/// Scans the machine's processes with sysinfo.
pub struct SysProcesses;

fn scan() -> Vec<ProcInfo> {
    let Ok(mut system) = System::new() else {
        return Vec::new();
    };
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_cmd(UpdateKind::Always)
            .with_cwd(UpdateKind::Always)
            .with_environ(UpdateKind::Always),
    );
    let prefix = format!("{TASK_VAR}=");
    system
        .processes()
        .iter()
        .map(|(pid, p)| ProcInfo {
            pid: pid.as_u32(),
            parent: p.parent().map(sysinfo::Pid::as_u32),
            name: p.name().to_string_lossy().into_owned(),
            cmd: p
                .cmd()
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect(),
            cwd: p.cwd().map(Path::to_path_buf),
            started: i64::try_from(p.start_time()).unwrap_or(0),
            vett_task: p.environ().iter().find_map(|e| {
                e.to_string_lossy()
                    .strip_prefix(&prefix)
                    .map(str::to_string)
            }),
        })
        .collect()
}

#[async_trait]
impl Processes for SysProcesses {
    async fn agents(&self) -> Result<Vec<AgentProcess>, PortError> {
        let procs = tokio::task::spawn_blocking(scan)
            .await
            .map_err(|e| PortError::internal(format!("process scan failed: {e}")))?;
        Ok(sessions(&procs))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, parent: Option<u32>, name: &str, cmd: &[&str]) -> ProcInfo {
        ProcInfo {
            pid,
            parent,
            name: name.to_string(),
            cmd: cmd.iter().map(|s| (*s).to_string()).collect(),
            cwd: Some(PathBuf::from("/work")),
            started: 1_700_000_000,
            vett_task: None,
        }
    }

    fn pids(procs: &[ProcInfo]) -> Vec<u32> {
        sessions(procs).iter().map(|a| a.pid).collect()
    }

    #[test]
    fn matches_plain_claude() {
        let procs = [proc(10, Some(1), "claude", &["claude"])];
        let found = sessions(&procs);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].pid, 10);
        assert_eq!(found[0].parent, Some(1));
        assert_eq!(found[0].cwd, PathBuf::from("/work"));
        assert_eq!(found[0].started.as_second(), 1_700_000_000);
        assert_eq!(found[0].launcher, "claude");
        assert_eq!(found[0].status, None);
    }

    #[test]
    fn matches_node_running_claude_code() {
        let procs = [
            proc(10, None, "node", &["node", "/x/claude-code/cli.js"]),
            proc(11, None, "node", &["node", "/usr/bin/claude", "--resume"]),
        ];
        assert_eq!(pids(&procs), vec![10, 11]);
    }

    #[test]
    fn matches_codex_cli_and_node_wrapper() {
        let procs = [
            proc(10, Some(1), "codex", &["codex", "--model", "o3"]),
            proc(
                11,
                None,
                "node",
                &[
                    "node",
                    "/usr/local/lib/node_modules/@openai/codex/bin/codex.js",
                ],
            ),
        ];
        let found = sessions(&procs);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].launcher, "codex");
        assert_eq!(found[1].launcher, "codex");
    }

    #[test]
    fn matches_every_agent_in_the_signature_table() {
        let procs = [
            proc(10, None, "gemini", &["gemini"]),
            proc(11, None, "node", &["node", "/usr/bin/gemini", "-p", "x"]),
            proc(12, None, "opencode", &["opencode"]),
            proc(13, None, "bun", &["bun", "/home/u/.bun/bin/opencode"]),
            proc(14, None, "aider", &["aider", "--model", "sonnet"]),
            proc(
                15,
                None,
                "python3",
                &["python3", "/home/u/.local/bin/aider"],
            ),
            proc(16, None, "python3", &["python3", "manage.py", "runserver"]),
        ];
        let found = sessions(&procs);
        let launchers: Vec<&str> = found.iter().map(|s| s.launcher.as_str()).collect();
        assert_eq!(
            launchers,
            ["gemini", "gemini", "opencode", "opencode", "aider", "aider"]
        );
    }

    #[test]
    fn tags_vscode_ancestors_as_extension_sessions() {
        let mut host = proc(2, Some(1), "Code", &["Code", "--type=extensionHost"]);
        host.cwd = Some(PathBuf::from("/"));
        let procs = [
            host,
            proc(10, Some(2), "claude", &["claude"]),
            proc(11, Some(2), "codex", &["codex"]),
        ];
        let found = sessions(&procs);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].launcher, "vscode-claude");
        assert_eq!(found[1].launcher, "vscode-codex");
    }

    #[test]
    fn surfaces_vscode_workspace_window_when_no_agent_child_runs() {
        let mut win = proc(
            2,
            Some(1),
            "Code",
            &["Code", "--folder-uri=file:///wt/fix%20login"],
        );
        win.cwd = None;
        let found = sessions(&[win]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].launcher, "vscode");
        assert_eq!(found[0].cwd, PathBuf::from("/wt/fix login"));
        assert_eq!(found[0].status.as_deref(), Some("open"));
    }

    #[test]
    fn integrated_terminal_agent_is_not_tagged_as_vscode_extension() {
        let mut code = proc(2, Some(1), "Code", &["Code", "--folder-uri=file:///other"]);
        code.cwd = None;
        let mut pty = proc(3, Some(2), "Code", &["Code", "--type=ptyHost"]);
        pty.cwd = None;
        let mut ext = proc(4, Some(2), "Code", &["Code", "--type=extensionHost"]);
        ext.cwd = None;
        let bash_from_code = proc(5, Some(2), "bash", &["bash"]);
        let zsh_from_pty = proc(6, Some(3), "zsh", &["-zsh"]);
        let bash_from_ext = proc(7, Some(4), "bash", &["bash"]);
        let procs = [
            code,
            pty,
            ext,
            bash_from_code,
            zsh_from_pty,
            bash_from_ext,
            proc(10, Some(5), "claude", &["claude"]),
            proc(11, Some(6), "codex", &["codex"]),
            proc(12, Some(7), "claude", &["claude"]),
        ];
        let found = sessions(&procs);
        assert_eq!(found[0].launcher, "claude");
        assert_eq!(found[1].launcher, "codex");
        assert_eq!(found[2].launcher, "claude");
    }

    #[test]
    fn vscode_window_is_suppressed_when_agent_child_is_running_in_folder() {
        let mut win = proc(2, Some(1), "Code", &["Code", "--folder-uri=file:///work"]);
        win.cwd = None;
        let mut ext = proc(3, Some(2), "Code", &["Code", "--type=extensionHost"]);
        ext.cwd = None;
        let procs = [win, ext, proc(10, Some(3), "codex", &["codex"])];
        let found = sessions(&procs);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].pid, 10);
        assert_eq!(found[0].launcher, "vscode-codex");
    }

    #[test]
    fn ignores_other_node_programs() {
        let procs = [
            proc(10, None, "node", &["node", "server.js"]),
            proc(11, None, "bash", &["bash", "claude"]),
        ];
        assert_eq!(pids(&procs), Vec::<u32>::new());
    }

    #[test]
    fn drops_children_and_descendants_of_a_session() {
        let procs = [
            proc(10, Some(1), "claude", &["claude"]),
            proc(11, Some(10), "claude", &["claude"]),
            proc(12, Some(10), "sh", &["sh"]),
            proc(13, Some(12), "claude", &["claude"]),
        ];
        assert_eq!(pids(&procs), vec![10]);
    }

    #[test]
    fn skips_sessions_without_cwd() {
        let mut p = proc(10, None, "claude", &["claude"]);
        p.cwd = None;
        assert_eq!(pids(&[p]), Vec::<u32>::new());
    }

    #[test]
    fn carries_vett_task() {
        let mut p = proc(10, None, "claude", &["claude"]);
        p.vett_task = Some("fix-bug".to_string());
        assert_eq!(sessions(&[p])[0].vett_task.as_deref(), Some("fix-bug"));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    // GitHub's runners hide the child from sysinfo's /proc scan (it reads its comm, yet the
    // scan lists 280 processes without it); run locally with `-- --ignored`.
    #[ignore = "needs a full /proc view; run locally with --ignored"]
    async fn finds_a_live_claude_process() {
        use std::os::unix::process::CommandExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(tmp.path()).unwrap();
        let exe = dir.join("claude");
        std::os::unix::fs::symlink("/bin/sleep", &exe).unwrap();
        // argv[0] stays `sleep`: multicall coreutils dispatch on it; the process name
        // comes from the executable's file name, `claude`.
        let mut child = std::process::Command::new(&exe)
            .arg0("sleep")
            .arg("30")
            .current_dir(&dir)
            .env(TASK_VAR, "live-task")
            .spawn()
            .unwrap();
        // Wait for the exec: until then the child still has the test binary's name.
        let comm = format!("/proc/{}/comm", child.id());
        for _ in 0..200 {
            if std::fs::read_to_string(&comm).is_ok_and(|c| c.trim() == "claude") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let comm_now = std::fs::read_to_string(&comm).unwrap_or_default();
        let found = SysProcesses.agents().await;
        let _ = child.kill();
        let _ = child.wait();
        let found = found.unwrap();
        let mine = found
            .iter()
            .find(|a| a.pid == child.id())
            .unwrap_or_else(|| {
                let all = scan();
                let me = all.iter().find(|p| p.pid == child.id()).cloned();
                let parent = me
                    .as_ref()
                    .and_then(|m| m.parent)
                    .and_then(|pp| all.iter().find(|p| p.pid == pp).cloned());
                panic!(
                    "no session for pid {} (comm {comm_now:?}); found {found:?}; \
                     scanned {} procs; me {me:?}; parent {parent:?}",
                    child.id(),
                    all.len()
                )
            });
        assert_eq!(mine.cwd, dir);
        assert_eq!(mine.vett_task.as_deref(), Some("live-task"));
    }
}
