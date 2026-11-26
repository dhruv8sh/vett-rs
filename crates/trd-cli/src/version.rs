//! Replaces a daemon left running by an older trd binary.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionAction {
    Nothing,
    /// Stop the daemon; the next command starts the matching one.
    Restart,
    /// Tell the user instead of acting.
    Warn(WarnReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarnReason {
    /// Older than us, but builds are queued or running.
    Busy,
    /// Newer than us: this trd should be upgraded.
    Newer,
    /// One of the versions is not dotted numbers.
    Unparsable,
}

use std::cmp::Ordering;
use std::time::Duration;

use trd_api::{ErrorCode, StatusDto, VERSION, routes};

use crate::commands::daemon::{STOP_REQUEST_TIMEOUT, wait_for_exit};
use crate::ctx::Ctx;

/// How long to wait for a replaced daemon to release its lock.
const EXIT_WAIT: Duration = Duration::from_secs(5);

type Parsed<'a> = (Vec<u64>, Option<&'a str>);

/// `1.2.3` or `1.2.3-rc1` (build metadata after `+` is ignored). A pre-release sorts before
/// its release. `None` if the core is not dotted numbers.
fn parse(version: &str) -> Option<Parsed<'_>> {
    let version = version.split('+').next()?;
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let nums = core
        .split('.')
        .map(|p| p.parse::<u64>().ok())
        .collect::<Option<Vec<_>>>()?;
    Some((nums, pre))
}

fn compare(a: &Parsed<'_>, b: &Parsed<'_>) -> Ordering {
    let len = a.0.len().max(b.0.len());
    let padded = |v: &Vec<u64>| {
        let mut v = v.clone();
        v.resize(len, 0);
        v
    };
    padded(&a.0)
        .cmp(&padded(&b.0))
        .then_with(|| match (a.1, b.1) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(x), Some(y)) => x.cmp(y),
        })
}

/// Only a daemon older than this binary is replaced (and only when idle). A newer or
/// unrecognisable one is left alone: an older binary must not stop a daemon whose database
/// it cannot read.
pub fn decide(daemon: Option<&str>, ours: &str, busy: bool) -> VersionAction {
    let Some(theirs) = daemon else {
        return VersionAction::Nothing;
    };
    if theirs == ours {
        return VersionAction::Nothing;
    }
    let (Some(theirs), Some(ours)) = (parse(theirs), parse(ours)) else {
        return VersionAction::Warn(WarnReason::Unparsable);
    };
    match compare(&theirs, &ours) {
        Ordering::Equal => VersionAction::Nothing,
        Ordering::Less if busy => VersionAction::Warn(WarnReason::Busy),
        Ordering::Less => VersionAction::Restart,
        Ordering::Greater => VersionAction::Warn(WarnReason::Newer),
    }
}

fn warn(theirs: &str, reason: WarnReason) {
    match reason {
        WarnReason::Busy => eprintln!(
            "trd: the daemon is from trd {theirs} (this is {VERSION}); it will be replaced \
             once no builds are queued or running, or stop it with `trd daemon stop`"
        ),
        WarnReason::Newer => eprintln!(
            "trd: this trd ({VERSION}) is older than the running daemon ({theirs}); \
             upgrade trd"
        ),
        WarnReason::Unparsable => {
            eprintln!(
                "trd: cannot compare the daemon version ({theirs}) with this trd ({VERSION})"
            );
        }
    }
}

/// Best effort, after a command: never fails the command and never writes to stdout.
/// Only an idle daemon is restarted, so this never waits for a build's stop grace.
pub async fn check(ctx: &Ctx) {
    let Some(theirs) = ctx.client.daemon_version() else {
        return;
    };
    if theirs == VERSION {
        return;
    }
    // Short timeouts: the command is done, a stuck daemon must not hang it.
    let client = ctx
        .plain_client
        .clone()
        .with_timeouts(STOP_REQUEST_TIMEOUT, STOP_REQUEST_TIMEOUT);
    let busy = match client.get::<StatusDto>(routes::STATUS).await {
        Ok(s) => s.builds_running + s.builds_queued > 0,
        Err(_) => return,
    };
    match decide(Some(&theirs), VERSION, busy) {
        VersionAction::Nothing => {}
        VersionAction::Warn(reason) => warn(&theirs, reason),
        VersionAction::Restart => {
            // The daemon re-checks that it is idle: a build may have been submitted since.
            match client
                .post_empty::<serde_json::Value>(routes::SHUTDOWN_IF_IDLE)
                .await
            {
                Ok(_) => {
                    if wait_for_exit(&ctx.paths.pid_file(), EXIT_WAIT).await {
                        eprintln!(
                            "trd: stopped the daemon from trd {theirs}; the next command starts trd {VERSION}"
                        );
                    } else {
                        eprintln!(
                            "trd: asked the daemon from trd {theirs} to stop, but it is still running; \
                             stop it with `trd daemon stop`"
                        );
                    }
                }
                Err(e) if e.body().code == ErrorCode::Conflict => warn(&theirs, WarnReason::Busy),
                Err(_) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{VersionAction, WarnReason, decide};

    #[test]
    fn restarts_only_an_idle_older_daemon() {
        assert_eq!(
            decide(Some("0.1.0"), "0.1.0", false),
            VersionAction::Nothing
        );
        assert_eq!(decide(None, "0.2.0", false), VersionAction::Nothing);
        assert_eq!(
            decide(Some("0.1.0"), "0.2.0", false),
            VersionAction::Restart
        );
        assert_eq!(
            decide(Some("0.1.0"), "0.2.0", true),
            VersionAction::Warn(WarnReason::Busy)
        );
        // A newer daemon is never replaced by an older binary.
        assert_eq!(
            decide(Some("0.3.0"), "0.2.0", false),
            VersionAction::Warn(WarnReason::Newer)
        );
        assert_eq!(
            decide(Some("0.3.0"), "0.2.0", true),
            VersionAction::Warn(WarnReason::Newer)
        );
        assert_eq!(decide(Some("0.3.0"), "0.3.0", true), VersionAction::Nothing);
        // Components compare numerically, not as text.
        assert_eq!(
            decide(Some("0.9.0"), "0.10.0", false),
            VersionAction::Restart
        );
        assert_eq!(
            decide(Some("0.10.0"), "0.9.0", false),
            VersionAction::Warn(WarnReason::Newer)
        );
        // Unparsable versions are reported, never acted on.
        assert_eq!(
            decide(Some("banana"), "0.2.0", false),
            VersionAction::Warn(WarnReason::Unparsable)
        );
        assert_eq!(
            decide(Some("0.2.0"), "x.y", false),
            VersionAction::Warn(WarnReason::Unparsable)
        );
        // A pre-release sorts before its release.
        assert_eq!(
            decide(Some("0.2.0-rc1"), "0.2.0", false),
            VersionAction::Restart
        );
        assert_eq!(
            decide(Some("0.2.0"), "0.2.0-rc1", false),
            VersionAction::Warn(WarnReason::Newer)
        );
    }

    #[test]
    fn missing_components_count_as_zero() {
        assert_eq!(decide(Some("0.2"), "0.2.0", false), VersionAction::Nothing);
        assert_eq!(decide(Some("0.2.0"), "0.2", true), VersionAction::Nothing);
        assert_eq!(decide(Some("0.2"), "0.2.1", false), VersionAction::Restart);
        assert_eq!(
            decide(Some("0.2.1"), "0.2", false),
            VersionAction::Warn(WarnReason::Newer)
        );
    }
}
