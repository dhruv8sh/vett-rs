//! Finds running Claude Code sessions.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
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

fn file_name(arg: &str) -> Option<&OsStr> {
    Path::new(arg).file_name()
}

fn is_claude(p: &ProcInfo) -> bool {
    if p.name == "claude" {
        return true;
    }
    p.name == "node"
        && p.cmd.iter().skip(1).any(|arg| {
            file_name(arg) == Some(OsStr::new("claude")) || arg.ends_with("claude-code/cli.js")
        })
}

/// Claude sessions among `procs`: a process named `claude`, or `node` running a `claude`
/// script. A match with a matching ancestor is not a separate session, and one without a
/// working directory is skipped.
pub fn sessions(procs: &[ProcInfo]) -> Vec<AgentProcess> {
    let by_pid: HashMap<u32, &ProcInfo> = procs.iter().map(|p| (p.pid, p)).collect();
    let matched: HashSet<u32> = procs
        .iter()
        .filter(|p| is_claude(p))
        .map(|p| p.pid)
        .collect();
    let has_matching_ancestor = |p: &ProcInfo| {
        let mut seen = HashSet::from([p.pid]);
        let mut next = p.parent;
        while let Some(pid) = next {
            if !seen.insert(pid) {
                break;
            }
            if matched.contains(&pid) {
                return true;
            }
            next = by_pid.get(&pid).and_then(|a| a.parent);
        }
        false
    };
    procs
        .iter()
        .filter(|p| matched.contains(&p.pid) && !has_matching_ancestor(p))
        .filter_map(|p| {
            Some(AgentProcess {
                pid: p.pid,
                parent: p.parent,
                started: Timestamp::from_second(p.started).ok()?,
                cwd: p.cwd.clone()?,
                vett_task: p.vett_task.clone(),
            })
        })
        .collect()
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
