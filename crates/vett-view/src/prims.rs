//! Frontend-only primitives. A view host gets these and nothing else: views have no daemon
//! power, and actions go to the daemon as [`Effect::Action`](crate::Effect::Action).

use serde::{Deserialize, Serialize};
use vett_engine::{Cx, LuauType, PrimError, PrimitiveDef, Registry, primitive};

/// Every primitive a view host offers.
pub const PRIMITIVES: &[PrimitiveDef] = &[VIEW_NOW, VIEW_FORMAT_AGE];

/// The registry a view host is built with: [`PRIMITIVES`] only.
pub fn registry() -> Registry {
    Registry::builder()
        .add_static(PRIMITIVES)
        .build()
        .expect("the view primitives register cleanly")
}

/// The current time, RFC 3339 in UTC.
#[primitive(ns = "view", caps = none, effect = read)]
async fn view_now(_cx: &Cx) -> Result<String, PrimError> {
    Ok(jiff::Timestamp::now().to_string())
}

/// Arguments of `view.format_age`.
#[derive(Debug, Serialize, Deserialize, LuauType)]
pub struct AgeArgs {
    /// An RFC 3339 timestamp.
    pub at: String,
}

/// How long ago `at` was, e.g. `"3h ago"`.
#[primitive(ns = "view", caps = none, effect = read)]
async fn view_format_age(_cx: &Cx, args: AgeArgs) -> Result<String, PrimError> {
    let at: jiff::Timestamp = args
        .at
        .parse()
        .map_err(|e| PrimError::invalid_args(format!("`at` is not an RFC 3339 time: {e}")))?;
    Ok(format_age(at, jiff::Timestamp::now()))
}

/// `"just now"`, `"42s ago"`, `"5m ago"`, `"3h ago"`, `"2d ago"`, `"6w ago"`, `"1y ago"`;
/// times in the future read `"in 3h"`.
pub fn format_age(at: jiff::Timestamp, now: jiff::Timestamp) -> String {
    let secs = now.as_second() - at.as_second();
    let (future, s) = (secs < 0, secs.unsigned_abs());
    let amount = match s {
        0..=4 => return "just now".to_owned(),
        5..=59 => format!("{s}s"),
        60..=3_599 => format!("{}m", s / 60),
        3_600..=86_399 => format!("{}h", s / 3_600),
        86_400..=1_209_599 => format!("{}d", s / 86_400),
        1_209_600..=31_535_999 => format!("{}w", s / 604_800),
        _ => format!("{}y", s / 31_536_000),
    };
    if future {
        format!("in {amount}")
    } else {
        format!("{amount} ago")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primitives_are_sound() {
        vett_engine::testing::assert_sound(PRIMITIVES);
    }

    #[test]
    fn registry_has_only_view_primitives() {
        let r = registry();
        let names: Vec<&str> = r.iter().map(vett_engine::Entry::full).collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(names.iter().all(|n| n.starts_with("view.")), "{names:?}");
    }

    #[test]
    fn ages_read_naturally() {
        let now: jiff::Timestamp = "2026-12-19T12:00:00Z".parse().unwrap();
        let ago = |s: i64| {
            format_age(
                jiff::Timestamp::from_second(now.as_second() - s).unwrap(),
                now,
            )
        };
        assert_eq!(ago(2), "just now");
        assert_eq!(ago(42), "42s ago");
        assert_eq!(ago(300), "5m ago");
        assert_eq!(ago(3 * 3600), "3h ago");
        assert_eq!(ago(2 * 86_400), "2d ago");
        assert_eq!(ago(6 * 604_800), "6w ago");
        assert_eq!(ago(400 * 86_400), "1y ago");
        assert_eq!(ago(-3 * 3600), "in 3h");
    }
}
