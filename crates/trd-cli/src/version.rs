//! Replaces a daemon left running by an older trd binary.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionAction {
    Nothing,
    /// Stop the daemon; the next command starts the matching one.
    Restart,
    /// Tell the user instead of acting.
    Warn,
}

use std::cmp::Ordering;

use trd_api::{StatusDto, VERSION, routes};

use crate::ctx::Ctx;

/// `1.2.3` or `1.2.3-rc1` (build metadata after `+` is ignored). A pre-release sorts before
/// its release. `None` if the core is not dotted numbers.
fn parse(version: &str) -> Option<(Vec<u64>, Option<&str>)> {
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

fn compare(a: &(Vec<u64>, Option<&str>), b: &(Vec<u64>, Option<&str>)) -> Ordering {
    a.0.cmp(&b.0).then_with(|| match (a.1, b.1) {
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
        return VersionAction::Warn;
    };
    match compare(&theirs, &ours) {
        Ordering::Equal => VersionAction::Nothing,
        Ordering::Less if !busy => VersionAction::Restart,
        Ordering::Less | Ordering::Greater => VersionAction::Warn,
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
    let busy = match ctx.plain_client.get::<StatusDto>(routes::STATUS).await {
        Ok(s) => s.builds_running + s.builds_queued > 0,
        Err(_) => return,
    };
    match decide(Some(&theirs), VERSION, busy) {
        VersionAction::Nothing => {}
        VersionAction::Restart => {
            if ctx
                .plain_client
                .post_empty::<serde_json::Value>(routes::SHUTDOWN)
                .await
                .is_ok()
            {
                eprintln!(
                    "trd: stopped the daemon from trd {theirs}; the next command starts trd {VERSION}"
                );
            }
        }
        VersionAction::Warn => match (parse(&theirs), parse(VERSION)) {
            (Some(t), Some(o)) if compare(&t, &o) == Ordering::Less => eprintln!(
                "trd: the daemon is from trd {theirs} (this is {VERSION}); it will be replaced \
                 once no builds are queued or running, or stop it with `trd daemon stop`"
            ),
            (Some(_), Some(_)) => eprintln!(
                "trd: this trd ({VERSION}) is older than the running daemon ({theirs}); \
                 upgrade trd"
            ),
            _ => eprintln!(
                "trd: cannot compare the daemon version ({theirs}) with this trd ({VERSION})"
            ),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{VersionAction, decide};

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
        assert_eq!(decide(Some("0.1.0"), "0.2.0", true), VersionAction::Warn);
        // A newer daemon is never replaced by an older binary.
        assert_eq!(decide(Some("0.3.0"), "0.2.0", false), VersionAction::Warn);
        assert_eq!(decide(Some("0.3.0"), "0.2.0", true), VersionAction::Warn);
        assert_eq!(decide(Some("0.3.0"), "0.3.0", true), VersionAction::Nothing);
        // Components compare numerically, not as text.
        assert_eq!(
            decide(Some("0.9.0"), "0.10.0", false),
            VersionAction::Restart
        );
        assert_eq!(decide(Some("0.10.0"), "0.9.0", false), VersionAction::Warn);
        // Unparsable versions are reported, never acted on.
        assert_eq!(decide(Some("banana"), "0.2.0", false), VersionAction::Warn);
        assert_eq!(decide(Some("0.2.0"), "x.y", false), VersionAction::Warn);
        // A pre-release sorts before its release.
        assert_eq!(
            decide(Some("0.2.0-rc1"), "0.2.0", false),
            VersionAction::Restart
        );
        assert_eq!(
            decide(Some("0.2.0"), "0.2.0-rc1", false),
            VersionAction::Warn
        );
    }
}
