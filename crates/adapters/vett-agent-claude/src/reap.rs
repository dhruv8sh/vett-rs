//! Agents a daemon that died left running. Each agent runs in its own process group, so it
//! outlives a daemon killed with SIGKILL. While it runs, a record next to the review's log
//! names its group and when its leader started; the next daemon stops the groups whose
//! leader is still that process (a recycled pid has another start time) before the review
//! runs again.
//!
//! Only Linux tells a process's start time (`/proc`): elsewhere nothing is recorded, and
//! nothing is stopped.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process_group};

/// How long a group gets to end after SIGTERM before it is killed.
const TERM_GRACE: Duration = Duration::from_secs(2);

/// The directory of records for the review logging to `log`: `<log>.agents`.
fn records_dir(log: &Path) -> PathBuf {
    let mut name = log.as_os_str().to_owned();
    name.push(".agents");
    PathBuf::from(name)
}

/// When process `pid` started, in clock ticks since boot; `None` when it is gone (or a
/// zombie), or the system does not tell.
fn start_time(pid: Pid) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", pid.as_raw_nonzero())).ok()?;
    // The command name (field 2) may hold spaces and parentheses: fields after it are
    // counted from its closing parenthesis. State is field 3, starttime field 22.
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    if fields.next()? == "Z" {
        return None;
    }
    fields.nth(18)?.parse().ok()
}

/// Names a running agent's group while it lives; dropping it (the agent ended) forgets it.
pub(crate) struct Record(PathBuf);

impl Record {
    /// Records `pgid`, led by a process that is running now, for the review logging to
    /// `log`. `None` when it cannot be recorded: the agent then runs unrecorded.
    pub(crate) fn new(log: &Path, pgid: Pid) -> Option<Self> {
        let started = start_time(pgid)?;
        let dir = records_dir(log);
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join(pgid.as_raw_nonzero().to_string());
        std::fs::write(&path, started.to_string()).ok()?;
        Some(Self(path))
    }

    /// [`Record::new`] for a group that may not have started (no pid).
    pub(crate) fn of(log: &Path, pgid: Option<Pid>) -> Option<Self> {
        Self::new(log, pgid?)
    }

    #[cfg(test)]
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Record {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        if let Some(dir) = self.0.parent() {
            // Only when empty: another part of the review may still run.
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// Stops every agent group recorded for the review logging to `log` whose leader is still
/// the recorded process: SIGTERM, then SIGKILL after [`TERM_GRACE`]. Forgets every record.
/// Returns how many groups it stopped.
pub(crate) fn reap(log: &Path) -> usize {
    let dir = records_dir(log);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return 0;
    };
    let mut stopped = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let pgid = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.parse::<i32>().ok())
            .and_then(Pid::from_raw);
        let recorded = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok());
        if let (Some(pgid), Some(recorded)) = (pgid, recorded)
            && start_time(pgid) == Some(recorded)
            && kill_process_group(pgid, Signal::TERM).is_ok()
        {
            stopped.push((pgid, recorded));
        }
        let _ = std::fs::remove_file(&path);
    }
    let _ = std::fs::remove_dir(&dir);
    let deadline = Instant::now() + TERM_GRACE;
    while Instant::now() < deadline
        && stopped
            .iter()
            .any(|(pgid, started)| start_time(*pgid) == Some(*started))
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    for (pgid, _) in &stopped {
        // The group may already be gone.
        let _ = kill_process_group(*pgid, Signal::KILL);
    }
    stopped.len()
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use rustix::process::Pid;

    use super::{Record, reap};

    fn alive(pid: u32) -> bool {
        // A zombie (killed, not yet reaped by us) counts as gone.
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| {
            !s.rsplit(')')
                .next()
                .unwrap_or("")
                .trim_start()
                .starts_with('Z')
        })
    }

    fn sleeper() -> std::process::Child {
        use std::os::unix::process::CommandExt as _;
        Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reap_stops_a_group_left_running_and_forgets_it() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("review.log");
        let mut child = sleeper();
        let pgid = Pid::from_raw(i32::try_from(child.id()).unwrap()).unwrap();
        // The daemon dies: the record is never dropped.
        std::mem::forget(Record::new(&log, pgid));

        assert_eq!(reap(&log), 1);
        let started = Instant::now();
        while alive(child.id()) {
            assert!(started.elapsed() < Duration::from_secs(5), "still running");
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = child.wait();
        assert_eq!(reap(&log), 0, "the record is gone");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_record_whose_pid_was_reused_stops_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("review.log");
        let mut child = sleeper();
        let pgid = Pid::from_raw(i32::try_from(child.id()).unwrap()).unwrap();
        let record = Record::new(&log, pgid).unwrap();
        // The same pid, started at another time: not the agent's.
        std::fs::write(record.path(), "1").unwrap();
        std::mem::forget(record);

        assert_eq!(reap(&log), 0);
        assert!(alive(child.id()), "an unrelated process was stopped");
        assert_eq!(reap(&log), 0, "the stale record is gone");
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn an_agent_that_ended_leaves_no_record() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("review.log");
        let mut child = sleeper();
        let pgid = Pid::from_raw(i32::try_from(child.id()).unwrap()).unwrap();
        drop(Record::new(&log, pgid));
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert_eq!(reap(&log), 0);
    }
}
