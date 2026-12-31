//! Runs the steps of workflows: agents as sessions, so that a person can look on, and commands
//! through the build queue.
//!
//! A step's session runs `vett workflow-step <dir>` ([`run_step`]), which runs the agent's CLI
//! headless and shows what it does. The step ends when that CLI exits: then `run_step` writes
//! what it answered and how it exited into `<dir>`, and exits. The daemon waits for the
//! session's end and reads that. Without it, the step was stopped.
//!
//! A command has a session too, which only shows what it prints ([`Views`]): ending that leaves
//! the command at work.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read as _, Seek as _, SeekFrom, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use vett_core::agents;
use vett_core::build::{BuildOutcome, BuildPriority, BuildState, BuildTarget};
use vett_core::error::{PortError, PortErrorKind};
use vett_core::ports::{BuildRunner, CheckRunner, StepAgent, StepRunner};
use vett_core::services::builds::{BuildService, NewBuild};
use vett_core::settings::EFFORTS;
use vett_core::workflow::step::{
    Check, Role, SCHEMA_FILE, StartedCheck, StartedStep, Step, StepEnd,
};
use vett_core::workflow::{AgentOption, cut};
use vett_session::Start;
use vett_session::host::Host;

use crate::agent::{AgentLocator, step_agent_named};

const CALL_FILE: &str = "call.json";
const PROMPT_FILE: &str = "prompt.md";
const KEPT_FILE: &str = "kept.jsonl";
const STDERR_FILE: &str = "stderr.txt";
/// Written last: that it is there says that the agent ended by itself.
const EXIT_FILE: &str = "exit";
/// In place of a call: the session shows a command's output.
const VIEW_FILE: &str = "view.json";
/// How the command that a session shows ended.
const END_FILE: &str = "end.json";
/// The end of the agent's error output that is kept.
const STDERR_MAX: usize = 16 << 10;
/// How long the agent's output is awaited once it exited: something it left may hold it open.
const LAST_WORDS: Duration = Duration::from_secs(2);
/// The end of a command's output that is kept.
const OUTPUT_MAX: usize = 4_000;
const POLL: Duration = Duration::from_millis(300);

/// How long a step may take.
fn limit(role: Role) -> Duration {
    Duration::from_secs(match role {
        Role::Planner => 15 * 60,
        Role::Verifier => 30 * 60,
        Role::Author { .. } => 3 * 60 * 60,
    })
}

/// What `run_step` is to run.
#[derive(Serialize, Deserialize)]
struct Call {
    agent: String,
    argv: Vec<String>,
    cwd: PathBuf,
}

/// Agents' steps in the daemon's sessions.
pub struct SessionSteps {
    pub host: Arc<Host>,
    pub agents: Arc<dyn AgentLocator>,
    /// The program that has `workflow-step`.
    pub vett: Option<PathBuf>,
    /// Holds a directory for each step that runs.
    pub dir: PathBuf,
}

fn io(what: &str) -> impl Fn(std::io::Error) -> PortError + '_ {
    move |e| PortError::internal(format!("cannot {what}: {e}"))
}

impl SessionSteps {
    /// Removes what steps of an earlier daemon left.
    pub fn clean(&self) {
        let _ = fs::remove_dir_all(&self.dir);
    }

    fn prepare(&self, step: &mut Step, agent: &dyn StepAgent) -> Result<PathBuf, PortError> {
        // Prompts and answers hold the project's code: nobody else may read them.
        let mut private = fs::DirBuilder::new();
        private.recursive(true).mode(0o700);
        private.create(&self.dir).map_err(io("make a directory"))?;
        let dir = tempfile::Builder::new()
            .prefix("step-")
            .tempdir_in(&self.dir)
            .map_err(io("make a directory"))?;
        if step.cwd.as_os_str().is_empty() {
            dir.path().clone_into(&mut step.cwd);
        }
        let command = agent.command(step, dir.path())?;
        let call = Call {
            agent: step.agent.clone(),
            argv: command.argv,
            cwd: command.cwd,
        };
        let call = serde_json::to_string(&call).map_err(|e| PortError::internal(e.to_string()))?;
        for (name, text) in [
            (CALL_FILE, &call),
            (PROMPT_FILE, &step.prompt),
            (SCHEMA_FILE, &step.schema.to_string()),
        ] {
            fs::write(dir.path().join(name), text).map_err(io("write the step"))?;
        }
        Ok(dir.keep())
    }
}

#[async_trait]
impl StepRunner for SessionSteps {
    async fn start(&self, mut step: Step) -> Result<StartedStep, PortError> {
        let agent = self.agents.steps(&step.agent, step.role)?;
        let vett = self.vett.clone();
        let vett = vett.ok_or_else(|| PortError::internal("vett's own program is not known"))?;
        let dir = self.prepare(&mut step, agent.as_ref())?;
        let start = Start {
            title: step.title,
            task: Some(step.task).filter(|t| !t.is_empty()),
            project: Some(step.project).filter(|p| !p.is_empty()),
            cwd: step.cwd,
            command: vec![vett.into(), "workflow-step".into(), dir.clone().into()],
            env: vett_session::environment(),
            at_once: true,
            ..Start::default()
        };
        let session = match self.host.start(start) {
            Ok(info) => info.id,
            Err(why) => {
                let _ = fs::remove_dir_all(&dir);
                return Err(PortError::new(PortErrorKind::Unavailable, why));
            }
        };
        let (host, id, limit) = (self.host.clone(), session.clone(), limit(step.role));
        let (ended, mut end) = tokio::sync::oneshot::channel();
        // A thread of its own: it waits for hours.
        std::thread::Builder::new()
            .name("vett-step".into())
            .spawn(move || {
                host.wait(&id);
                let _ = ended.send(());
            })
            .map_err(io("wait for the step"))?;
        let (host, id) = (self.host.clone(), session.clone());
        let done = async move {
            let late = tokio::time::timeout(limit, &mut end).await.is_err();
            if late {
                let _ = host.stop(&id);
                let _ = end.await;
            }
            let mut end = read(&dir, agent.as_ref());
            if late {
                end.answer = Err(format!(
                    "it was stopped after {} minutes",
                    limit.as_secs() / 60
                ));
            }
            let _ = fs::remove_dir_all(&dir);
            end
        };
        Ok(StartedStep {
            session,
            done: Box::pin(done),
        })
    }

    fn stop(&self, session: &str) {
        let _ = self.host.stop(session);
    }

    fn latest(&self, session: &str) -> Option<String> {
        self.host.latest(session)
    }

    fn options(&self) -> Vec<AgentOption> {
        let usable = agents::CATALOG.iter().filter_map(|info| {
            let agent = step_agent_named(info.name)?;
            let role = Role::Author { writes: true };
            Some(AgentOption {
                name: info.name.to_owned(),
                title: info.title.trim_start_matches("the ").to_owned(),
                installed: self.agents.steps(info.name, role).is_ok(),
                models: agent.models(),
                efforts: EFFORTS.iter().map(|e| (*e).to_owned()).collect(),
                can_verify: info.capabilities.review,
            })
        });
        usable.collect()
    }
}

/// How the step in `dir` ended.
fn read(dir: &Path, agent: &dyn StepAgent) -> StepEnd {
    let text = |name: &str| fs::read_to_string(dir.join(name)).ok();
    match text(EXIT_FILE) {
        Some(code) => {
            let kept = text(KEPT_FILE).unwrap_or_default();
            let stderr = text(STDERR_FILE).unwrap_or_default();
            agent.read(code.trim() == "0", &kept, &stderr)
        }
        None => StepEnd {
            answer: Err("its session was stopped before the agent ended".into()),
            usage: None,
            notes: Vec::new(),
        },
    }
}

/// `vett workflow-step <dir>`: runs the agent's CLI of the step in `dir`, shows what it does
/// on this terminal, and writes how it ended into `dir`. The exit code of the CLI. For a
/// command, shows what it prints until it ends.
pub fn run_step(dir: &Path) -> anyhow::Result<i32> {
    if let Ok(view) = fs::read_to_string(dir.join(VIEW_FILE)) {
        return follow(dir, &serde_json::from_str(&view)?, &mut show);
    }
    let call: Call = serde_json::from_str(&fs::read_to_string(dir.join(CALL_FILE))?)?;
    let agent = step_agent_named(&call.agent)
        .ok_or_else(|| anyhow::anyhow!("there is no agent `{}`", call.agent))?;
    let (program, args) = call
        .argv
        .split_first()
        .ok_or_else(|| anyhow::anyhow!("no program"))?;
    // Of this process group, so that the end of the session ends it too.
    let started = Command::new(program)
        .args(args)
        .current_dir(&call.cwd)
        .stdin(fs::File::open(dir.join(PROMPT_FILE))?)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let kept = Arc::new(Mutex::new(String::new()));
    let errors = Arc::new(Mutex::new(String::new()));
    let code = match started {
        Err(e) => {
            let why = format!("cannot start {program}: {e}");
            println!("{why}");
            add(&errors, &why);
            127
        }
        Ok(mut child) => {
            let (read, all_read) = mpsc::channel();
            if let Some(out) = child.stdout.take() {
                let (kept, read) = (kept.clone(), read.clone());
                std::thread::spawn(move || {
                    each_line(out, |line| {
                        let seen = agent.line(line);
                        if let Some(text) = seen.show {
                            show(&text);
                        }
                        if seen.keep {
                            add(&kept, line);
                        }
                    });
                    let _ = read.send(());
                });
            }
            if let Some(err) = child.stderr.take() {
                let errors = errors.clone();
                std::thread::spawn(move || {
                    each_line(err, |line| {
                        show(line);
                        add(&errors, line);
                    });
                    let _ = read.send(());
                });
            }
            let status = child.wait()?;
            for _ in 0..2 {
                let _ = all_read.recv_timeout(LAST_WORDS);
            }
            status.code().unwrap_or(1)
        }
    };
    let text = |of: &Mutex<String>| of.lock().unwrap_or_else(PoisonError::into_inner).clone();
    fs::write(dir.join(KEPT_FILE), text(&kept))?;
    fs::write(dir.join(STDERR_FILE), cut(&text(&errors), STDERR_MAX, true))?;
    let exit = dir.join(EXIT_FILE);
    fs::write(exit.with_extension("tmp"), code.to_string())?;
    fs::rename(exit.with_extension("tmp"), exit)?;
    Ok(code)
}

fn add(to: &Mutex<String>, line: &str) {
    let mut to = to.lock().unwrap_or_else(PoisonError::into_inner);
    to.push_str(line);
    to.push('\n');
}

fn each_line(from: impl std::io::Read, mut with: impl FnMut(&str)) {
    let mut from = BufReader::new(from);
    let mut line = Vec::new();
    while matches!(from.read_until(b'\n', &mut line), Ok(n) if n > 0) {
        with(String::from_utf8_lossy(&line).trim_end());
        line.clear();
    }
}

/// What agents print may hold control characters from files they read.
fn show(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", vett_core::ci::plain(text));
}

/// The last line of a log that may be long.
fn last_line(log: &Path) -> Option<String> {
    const END: u64 = 4096;
    let mut log = fs::File::open(log).ok()?;
    let from = log.metadata().ok()?.len().saturating_sub(END);
    log.seek(SeekFrom::Start(from)).ok()?;
    let mut end = Vec::new();
    log.take(END).read_to_end(&mut end).ok()?;
    let end = vett_core::ci::plain(&String::from_utf8_lossy(&end));
    let mut lines = end.lines().rev().map(str::trim);
    let last = lines.find(|l| !l.is_empty())?;
    Some(last.chars().take(300).collect())
}

/// What a session that shows a command follows.
#[derive(Serialize, Deserialize)]
struct Shown {
    command: String,
    /// It is there once the command started.
    log: PathBuf,
    /// It takes its turn in the build queue.
    queued: bool,
}

#[derive(Serialize, Deserialize)]
struct Ended {
    /// Why it failed, if it did.
    why: Option<String>,
}

/// Shows what the command of `view` prints, until the daemon says in `dir` that it ended.
fn follow(dir: &Path, view: &Shown, show: &mut dyn FnMut(&str)) -> anyhow::Result<i32> {
    show(&format!("$ {}", view.command.trim()));
    show("");
    let mut log = None;
    let mut line = Vec::new();
    for turn in 0_u64.. {
        // Looked for first, so that all it printed is shown.
        let end = fs::read_to_string(dir.join(END_FILE)).ok();
        if log.is_none() {
            log = fs::File::open(&view.log).ok().map(BufReader::new);
        }
        match &mut log {
            Some(log) => {
                while log.read_until(b'\n', &mut line)? > 0 {
                    if line.ends_with(b"\n") {
                        show(String::from_utf8_lossy(&line).trim_end());
                        line.clear();
                    }
                }
            }
            None if turn == 3 && view.queued => show("It waits for its turn in the build queue."),
            None => {}
        }
        if let Some(end) = end {
            if !line.is_empty() {
                show(String::from_utf8_lossy(&line).trim_end());
            }
            let end: Ended = serde_json::from_str(&end)?;
            show("");
            show(end.why.as_deref().unwrap_or("The command passed."));
            return Ok(i32::from(end.why.is_some()));
        }
        std::thread::sleep(POLL);
    }
    Ok(0)
}

/// Starts sessions that show what commands print, so that a person can look on.
pub struct Views {
    pub host: Arc<Host>,
    /// The program that has `workflow-step`.
    pub vett: PathBuf,
    /// Holds a directory for each command that runs.
    pub dir: PathBuf,
}

/// The session that shows a command.
struct View {
    host: Arc<Host>,
    session: String,
    dir: PathBuf,
}

impl Views {
    /// `None`: it cannot be shown, which is no reason not to run it.
    fn open(&self, check: &Check, log: &Path) -> Option<View> {
        let mut private = fs::DirBuilder::new();
        private.recursive(true).mode(0o700);
        private.create(&self.dir).ok()?;
        let dir = tempfile::Builder::new()
            .prefix("view-")
            .tempdir_in(&self.dir)
            .ok()?;
        let shown = Shown {
            command: check.command.clone(),
            log: log.to_owned(),
            queued: !check.waits,
        };
        let shown = serde_json::to_string(&shown).ok()?;
        fs::write(dir.path().join(VIEW_FILE), shown).ok()?;
        let start = Start {
            title: check.title.clone(),
            task: Some(check.task_slug.clone()),
            project: Some(check.project_name.clone()),
            cwd: check.cwd.clone(),
            command: vec![
                self.vett.clone().into(),
                "workflow-step".into(),
                dir.path().into(),
            ],
            env: vett_session::environment(),
            at_once: true,
            ..Start::default()
        };
        let session = self.host.start(start).ok()?.id;
        Some(View {
            host: self.host.clone(),
            session,
            dir: dir.keep(),
        })
    }
}

/// The command ended: its session says so and ends, then `log` goes, unless it is kept.
fn finish(view: Option<View>, end: &Result<String, (String, String)>, log: Option<PathBuf>) {
    let forget = move || {
        if let Some(log) = log {
            let _ = fs::remove_file(log);
        }
    };
    let Some(view) = view else {
        return forget();
    };
    let why = end.as_ref().err().map(|(_, why)| why.clone());
    let end = serde_json::to_string(&Ended { why }).unwrap_or_default();
    let (to, tmp) = (view.dir.join(END_FILE), view.dir.join("end.tmp"));
    let said = fs::write(&tmp, end).and_then(|()| fs::rename(&tmp, to));
    std::thread::spawn(move || {
        if said.is_err() {
            let _ = view.host.stop(&view.session);
        }
        view.host.wait(&view.session);
        let _ = fs::remove_dir_all(&view.dir);
        forget();
    });
}

/// Commands of check steps, in the build queue.
pub struct QueuedChecks {
    /// `None`: nobody can look on.
    pub views: Option<Views>,
    pub builds: Arc<BuildService>,
    /// Where the queue writes its logs.
    pub logs: PathBuf,
    pub beside: Beside,
}

type Stop = Box<dyn Fn() + Send + Sync>;

/// Runs the commands that only wait, beside the queue.
pub struct Beside {
    runner: Arc<dyn BuildRunner>,
    logs: PathBuf,
    /// How to stop them, by id.
    waiting: Arc<Mutex<HashMap<String, Stop>>>,
}

impl Beside {
    pub fn new(runner: Arc<dyn BuildRunner>, logs: PathBuf) -> Self {
        Self {
            runner,
            logs,
            waiting: Arc::default(),
        }
    }

    /// Whether it is one of these.
    fn stop(&self, id: &str) -> bool {
        let waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        waiting.get(id).map(|stop| stop()).is_some()
    }

    async fn start(&self, check: Check, views: Option<&Views>) -> Result<StartedCheck, PortError> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let id = format!("wait-{}-{next}", std::process::id());
        let log = self.logs.join(format!("{id}.log"));
        // Of a daemon that died, long ago.
        let _ = fs::remove_file(&log);
        let started = self.runner.start(&check.command, &check.cwd, &log).await?;
        let waiting = self.waiting.clone();
        waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.clone(), started.cancel);
        let view = views.and_then(|v| v.open(&check, &log));
        let session = view.as_ref().map(|v| v.session.clone());
        let (name, end) = (id.clone(), started.done);
        let done = async move {
            let end = end.await;
            waiting
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&name);
            let output = output(&log);
            let end = match end {
                BuildOutcome::Exited(0) => Ok(output),
                BuildOutcome::Exited(code) => {
                    Err((output, format!("the command failed with exit code {code}")))
                }
                BuildOutcome::Signalled(signal) => {
                    Err((output, format!("the command was ended by signal {signal}")))
                }
                BuildOutcome::Cancelled => Err((output, "it was cancelled".into())),
                BuildOutcome::Error(why) => Err((output, why)),
            };
            finish(view, &end, Some(log));
            end
        };
        Ok(StartedCheck {
            id,
            session,
            done: Box::pin(done),
        })
    }
}

/// The end of what a command printed.
fn output(log: &Path) -> String {
    let raw = fs::read(log).unwrap_or_default();
    let output = vett_core::ci::plain(&String::from_utf8_lossy(&raw));
    cut(output.trim_end(), OUTPUT_MAX, true)
}

#[async_trait]
impl CheckRunner for QueuedChecks {
    async fn start(&self, check: Check) -> Result<StartedCheck, PortError> {
        if check.waits {
            return self.beside.start(check, self.views.as_ref()).await;
        }
        let queued = self
            .builds
            .submit(NewBuild {
                project: Some(check.project),
                task: Some(check.task),
                command: check.command.clone(),
                cwd: check.cwd.clone(),
                priority: BuildPriority::Workflow,
                requested_by: "workflow".into(),
                target: BuildTarget::Local,
                stage: None,
            })
            .await
            .map_err(|e| PortError::internal(e.to_string()))?;
        let (builds, id) = (self.builds.clone(), queued.id);
        let log = self.logs.join(format!("{id}.log"));
        let view = self.views.as_ref().and_then(|v| v.open(&check, &log));
        let session = view.as_ref().map(|v| v.session.clone());
        // The queue starts it within a second, and says how it ended.
        let done = async move {
            let end = loop {
                tokio::time::sleep(POLL).await;
                let job = match builds.get(id).await {
                    Ok(job) => job,
                    Err(e) => break Err((String::new(), format!("build {id}: {e}"))),
                };
                if matches!(job.state, BuildState::Queued | BuildState::Running) {
                    continue;
                }
                let output = output(&log);
                if job.state == BuildState::Succeeded {
                    break Ok(output);
                }
                let why = match (job.reason, job.exit_code) {
                    (Some(reason), _) => reason,
                    (None, Some(code)) => format!("the command failed with exit code {code}"),
                    (None, None) => "the command failed".into(),
                };
                break Err((output, why));
            };
            finish(view, &end, None);
            end
        };
        Ok(StartedCheck {
            id: id.to_string(),
            session,
            done: Box::pin(done),
        })
    }

    async fn stop(&self, id: &str) {
        if self.beside.stop(id) {
            return;
        }
        if let Ok(id) = id.parse() {
            let why = "the workflow was cancelled".to_owned();
            let _ = self.builds.cancel(id, why).await;
        }
    }

    async fn latest(&self, id: &str) -> Option<String> {
        if id.starts_with("wait-") {
            return last_line(&self.logs.join(format!("{id}.log")));
        }
        let job = self.builds.get(id.parse().ok()?).await.ok()?;
        if job.state == BuildState::Queued {
            return Some("it waits for its turn in the build queue".into());
        }
        last_line(&self.logs.join(format!("{id}.log")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_line_of_a_log_is_read_from_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        assert_eq!(last_line(&log), None);
        fs::write(&log, "").unwrap();
        assert_eq!(last_line(&log), None);
        let filler = "x".repeat(10_000);
        fs::write(
            &log,
            format!("{filler}\n\u{1b}[32mtest a ok\u{1b}[0m  \n\n"),
        )
        .unwrap();
        assert_eq!(last_line(&log).as_deref(), Some("test a ok"));
    }

    #[test]
    fn a_command_is_shown_from_its_first_line_to_how_it_ended() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let view = Shown {
            command: "make test".into(),
            log: log.clone(),
            queued: true,
        };
        let mut seen = Vec::new();
        let code = follow(dir.path(), &view, &mut |line| {
            seen.push(line.to_owned());
            // It starts once it had its turn, prints half a line, and then fails.
            if line.contains("its turn") {
                fs::write(&log, "one\ntwo").unwrap();
            }
            if line == "one" {
                let mut log = fs::OpenOptions::new().append(true).open(&log).unwrap();
                log.write_all(b" more\nlast").unwrap();
                let why = Some("exit code 2".to_owned());
                let end = serde_json::to_string(&Ended { why }).unwrap();
                fs::write(dir.path().join(END_FILE), end).unwrap();
            }
        });
        assert_eq!(code.unwrap(), 1);
        let turn = "It waits for its turn in the build queue.";
        let all = [
            "$ make test",
            "",
            turn,
            "one",
            "two more",
            "last",
            "",
            "exit code 2",
        ];
        assert_eq!(seen, all);
    }

    #[tokio::test]
    async fn a_command_that_only_waits_runs_beside_the_queue_and_can_be_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let runner = Arc::new(vett_build::LocalRunner::new());
        let beside = Beside::new(runner, dir.path().join("logs"));
        let check = |command: &str| Check {
            project: "01a22c96-4a4e-72ba-abe3-47380a681efb".parse().unwrap(),
            task: "01a2b50a-8780-72de-9a7b-6f503eceb4de".parse().unwrap(),
            title: "fix-login: Wait".into(),
            task_slug: "fix-login".into(),
            project_name: "widget".into(),
            command: command.into(),
            cwd: dir.path().into(),
            waits: true,
        };
        let ok = beside.start(check("echo green"), None).await.unwrap();
        assert_eq!(ok.done.await, Ok("green".to_owned()));
        let bad = beside.start(check("echo red; exit 3"), None).await.unwrap();
        let (said, why) = bad.done.await.unwrap_err();
        assert!(said == "red" && why.contains("exit code 3"), "{said} {why}");
        let long = beside.start(check("sleep 60"), None).await.unwrap();
        assert!(beside.stop(&long.id));
        assert!(long.done.await.unwrap_err().1.contains("cancelled"));
        assert!(!beside.stop(&long.id) && !beside.stop("other"));
    }
}
