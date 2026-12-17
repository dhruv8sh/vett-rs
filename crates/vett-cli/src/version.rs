//! Replaces a daemon left running by an older vett binary.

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
    /// Newer than us: this vett should be upgraded.
    Newer,
    /// One of the versions is not dotted numbers.
    Unparsable,
    /// Same version, different build, and builds are queued or running.
    DifferentBuild,
}

use std::cmp::Ordering;
use std::time::Duration;

use vett_api::{ErrorBody, ErrorCode, StatusDto, VERSION, routes};
use vett_client::{Client, DaemonVersion};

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

/// Only a daemon older than this binary is replaced (and only when idle). A daemon that
/// answered without a version predates the handshake, so it is older. A newer or
/// unrecognisable one is left alone: an older binary must not stop a daemon whose database
/// it cannot read.
/// `same_build` is whether the daemon's build fingerprint is ours; an equal version with a
/// different (or missing) fingerprint is treated like an older daemon.
pub fn decide(daemon: &DaemonVersion, ours: &str, busy: bool, same_build: bool) -> VersionAction {
    let other_build = |busy: bool| {
        if same_build {
            VersionAction::Nothing
        } else if busy {
            VersionAction::Warn(WarnReason::DifferentBuild)
        } else {
            VersionAction::Restart
        }
    };
    let theirs = match daemon {
        DaemonVersion::NotSeen => return VersionAction::Nothing,
        DaemonVersion::Unreported if busy => return VersionAction::Warn(WarnReason::Busy),
        DaemonVersion::Unreported => return VersionAction::Restart,
        DaemonVersion::Reported(v) => v.as_str(),
    };
    if theirs == ours {
        return other_build(busy);
    }
    let (Some(theirs), Some(ours)) = (parse(theirs), parse(ours)) else {
        return VersionAction::Warn(WarnReason::Unparsable);
    };
    match compare(&theirs, &ours) {
        Ordering::Equal => other_build(busy),
        Ordering::Less if busy => VersionAction::Warn(WarnReason::Busy),
        Ordering::Less => VersionAction::Restart,
        Ordering::Greater => VersionAction::Warn(WarnReason::Newer),
    }
}

/// `theirs` names the daemon's version: `vett 0.1.0`, or `an older trd`.
fn warn(theirs: &str, reason: WarnReason) {
    match reason {
        WarnReason::Busy => eprintln!(
            "vett: the daemon is from {theirs} (this is {VERSION}); it will be replaced \
             once no builds are queued or running, or stop it with `vett daemon stop`"
        ),
        WarnReason::Newer => eprintln!(
            "vett: this vett ({VERSION}) is older than the running daemon ({theirs}); \
             upgrade trd"
        ),
        WarnReason::DifferentBuild => eprintln!(
            "vett: the running daemon is a different build; run `vett daemon stop` when it is idle"
        ),
        WarnReason::Unparsable => {
            eprintln!(
                "vett: cannot compare the daemon version ({theirs}) with this vett ({VERSION})"
            );
        }
    }
}

/// Best effort, after a command: never fails the command and never writes to stdout.
/// Only an idle daemon is restarted, so this never waits for a build's stop grace.
pub async fn check(ctx: &Ctx) {
    let seen = ctx.client.daemon_version();
    let same_build = vett_api::build::same_build(
        vett_api::build::fingerprint(),
        ctx.client.daemon_build().as_deref(),
    );
    let theirs = match &seen {
        DaemonVersion::NotSeen => return,
        DaemonVersion::Reported(v) if v == VERSION && same_build => return,
        DaemonVersion::Reported(v) if v == VERSION => format!("a different build of vett {v}"),
        DaemonVersion::Reported(v) => format!("vett {v}"),
        // A pre-handshake daemon (M1) does not report its version.
        DaemonVersion::Unreported => "an older trd".to_string(),
    };
    // Short timeouts: the command is done, a stuck daemon must not hang it.
    let client = ctx
        .plain_client
        .clone()
        .with_timeouts(STOP_REQUEST_TIMEOUT, STOP_REQUEST_TIMEOUT);
    // A daemon without builds reports no builds_* fields: they default to 0.
    let busy = match client.get::<StatusDto>(routes::STATUS).await {
        Ok(s) => s.builds_running + s.builds_queued > 0,
        Err(_) => return,
    };
    match decide(&seen, VERSION, busy, same_build) {
        VersionAction::Nothing => {}
        VersionAction::Warn(reason) => warn(&theirs, reason),
        VersionAction::Restart => match stop_idle(ctx, &client).await {
            StopOutcome::Stopped => eprintln!(
                "vett: stopped the daemon from {theirs}; the next command starts vett {VERSION}"
            ),
            StopOutcome::StillRunning => eprintln!(
                "vett: asked the daemon from {theirs} to stop, but it is still running; \
                 stop it with `vett daemon stop`"
            ),
            StopOutcome::Busy => warn(&theirs, WarnReason::Busy),
            StopOutcome::CannotReplace(e) => {
                let hint = e.hint.map(|h| format!("; {h}")).unwrap_or_default();
                eprintln!(
                    "vett: left the daemon from {theirs} running: this vett ({VERSION}) could not \
                     start one: {}{hint}",
                    e.message
                );
            }
            StopOutcome::Failed(_) => {}
        },
    }
}

/// What came of asking a daemon to make way for this build.
pub enum StopOutcome {
    Stopped,
    /// It accepted the request but still holds its lock.
    StillRunning,
    /// Builds are queued or running.
    Busy,
    /// Left running: this build could not start a daemon in its place (#17).
    CannotReplace(ErrorBody),
    /// The request itself failed.
    Failed(ErrorBody),
}

/// Stops an idle daemon that [`decide`] said to [`VersionAction::Restart`], unless this build
/// could not start one in its place.
pub async fn stop_idle(ctx: &Ctx, client: &Client) -> StopOutcome {
    if let Err(e) = vett_daemon::preflight(&ctx.paths) {
        return StopOutcome::CannotReplace(e);
    }
    // The daemon re-checks that it is idle: a build may have been submitted since.
    match client
        .post_empty::<serde_json::Value>(routes::SHUTDOWN_IF_IDLE)
        .await
    {
        Ok(_) if wait_for_exit(&ctx.paths.pid_file(), EXIT_WAIT).await => StopOutcome::Stopped,
        Ok(_) => StopOutcome::StillRunning,
        Err(e) if e.body().code == ErrorCode::Conflict => StopOutcome::Busy,
        Err(e) => StopOutcome::Failed(e.body()),
    }
}

#[cfg(test)]
mod tests {
    use vett_client::DaemonVersion;

    use super::{VersionAction, WarnReason, decide};

    fn r(v: &str) -> DaemonVersion {
        DaemonVersion::Reported(v.to_string())
    }

    #[test]
    fn a_daemon_without_a_version_header_is_older() {
        // Pre-handshake (M1) daemons answer without `x-vett-version`.
        assert_eq!(
            decide(&DaemonVersion::Unreported, "0.2.0", false, true),
            VersionAction::Restart
        );
        assert_eq!(
            decide(&DaemonVersion::Unreported, "0.2.0", true, true),
            VersionAction::Warn(WarnReason::Busy)
        );
        // No response at all: nothing to compare.
        assert_eq!(
            decide(&DaemonVersion::NotSeen, "0.2.0", true, true),
            VersionAction::Nothing
        );
    }

    #[test]
    fn restarts_only_an_idle_older_daemon() {
        assert_eq!(
            decide(&r("0.1.0"), "0.1.0", false, true),
            VersionAction::Nothing
        );
        assert_eq!(
            decide(&DaemonVersion::NotSeen, "0.2.0", false, true),
            VersionAction::Nothing
        );
        assert_eq!(
            decide(&r("0.1.0"), "0.2.0", false, true),
            VersionAction::Restart
        );
        assert_eq!(
            decide(&r("0.1.0"), "0.2.0", true, true),
            VersionAction::Warn(WarnReason::Busy)
        );
        // A newer daemon is never replaced by an older binary.
        assert_eq!(
            decide(&r("0.3.0"), "0.2.0", false, true),
            VersionAction::Warn(WarnReason::Newer)
        );
        assert_eq!(
            decide(&r("0.3.0"), "0.2.0", true, true),
            VersionAction::Warn(WarnReason::Newer)
        );
        assert_eq!(
            decide(&r("0.3.0"), "0.3.0", true, true),
            VersionAction::Nothing
        );
        // Components compare numerically, not as text.
        assert_eq!(
            decide(&r("0.9.0"), "0.10.0", false, true),
            VersionAction::Restart
        );
        assert_eq!(
            decide(&r("0.10.0"), "0.9.0", false, true),
            VersionAction::Warn(WarnReason::Newer)
        );
        // Unparsable versions are reported, never acted on.
        assert_eq!(
            decide(&r("banana"), "0.2.0", false, true),
            VersionAction::Warn(WarnReason::Unparsable)
        );
        assert_eq!(
            decide(&r("0.2.0"), "x.y", false, true),
            VersionAction::Warn(WarnReason::Unparsable)
        );
        // A pre-release sorts before its release.
        assert_eq!(
            decide(&r("0.2.0-rc1"), "0.2.0", false, true),
            VersionAction::Restart
        );
        assert_eq!(
            decide(&r("0.2.0"), "0.2.0-rc1", false, true),
            VersionAction::Warn(WarnReason::Newer)
        );
    }

    #[test]
    fn a_different_build_of_the_same_version_is_treated_as_older() {
        let v = r("0.2.0");
        assert_eq!(decide(&v, "0.2.0", false, true), VersionAction::Nothing);
        assert_eq!(decide(&v, "0.2.0", true, true), VersionAction::Nothing);
        assert_eq!(decide(&v, "0.2.0", false, false), VersionAction::Restart);
        assert_eq!(
            decide(&v, "0.2.0", true, false),
            VersionAction::Warn(WarnReason::DifferentBuild)
        );
        // A newer daemon is still never replaced.
        assert_eq!(
            decide(&r("0.3.0"), "0.2.0", false, false),
            VersionAction::Warn(WarnReason::Newer)
        );
    }

    #[test]
    fn missing_components_count_as_zero() {
        assert_eq!(
            decide(&r("0.2"), "0.2.0", false, true),
            VersionAction::Nothing
        );
        assert_eq!(
            decide(&r("0.2.0"), "0.2", true, true),
            VersionAction::Nothing
        );
        assert_eq!(
            decide(&r("0.2"), "0.2.1", false, true),
            VersionAction::Restart
        );
        assert_eq!(
            decide(&r("0.2.1"), "0.2", false, true),
            VersionAction::Warn(WarnReason::Newer)
        );
    }
}
