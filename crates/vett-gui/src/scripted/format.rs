//! Cell values as the table shows them.

use std::fmt::Write as _;

use vett_protocol::Value;

use super::widget::Tone;

/// A formatted cell.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cell {
    pub text: String,
    /// Shown on hover (the full time of an age).
    pub hover: Option<String>,
    /// Clickable target.
    pub url: Option<String>,
    /// Drawn as a badge.
    pub badge: bool,
    /// The badge's tone.
    pub tone: Option<Tone>,
    /// Several badges, drawn side by side; `text` has all of them.
    pub tags: Vec<(String, Option<Tone>)>,
}

/// Formats `v`; timestamps read as ages relative to `now`.
pub fn cell(v: &Value, now: jiff::Timestamp) -> Cell {
    let text = |s: String| Cell {
        text: s,
        ..Cell::default()
    };
    match v {
        Value::Bool(b) => text(if *b { "yes" } else { "no" }.into()),
        Value::Int(n) => text(n.to_string()),
        Value::Float(f) => text(format!("{f}")),
        Value::String(s) => text(vett_view::tilde(s).into_owned()),
        Value::Timestamp(t) => Cell {
            text: vett_view::format_age(*t, now),
            hover: Some(t.to_string()),
            ..Cell::default()
        },
        Value::DurationMs(ms) => text(duration(*ms)),
        Value::List(items) => {
            let cells: Vec<Cell> = items.iter().map(|i| cell(i, now)).collect();
            let texts: Vec<&str> = cells.iter().map(|c| c.text.as_str()).collect();
            let all = text(texts.join(", "));
            if cells.is_empty() || !cells.iter().all(|c| c.badge) {
                return all;
            }
            Cell {
                hover: Some(all.text.clone()),
                tags: cells.into_iter().map(|c| (c.text, c.tone)).collect(),
                ..all
            }
        }
        Value::Map(m) => {
            let mut s = String::new();
            for (k, v) in m {
                if !s.is_empty() {
                    s.push_str(", ");
                }
                let _ = write!(s, "{k}={}", cell(v, now).text);
            }
            text(s)
        }
        Value::Link { label, uri } => Cell {
            text: label.clone(),
            hover: Some(uri.clone()),
            url: Some(uri.clone()),
            ..Cell::default()
        },
        Value::Badge { text: t, tone } => Cell {
            text: t.clone(),
            badge: true,
            tone: Tone::from_protocol(*tone),
            ..Cell::default()
        },
        _ => Cell::default(),
    }
}

/// `850ms`, `4.2s`, `3m 4s`, `2h 5m`.
pub fn duration(ms: u64) -> String {
    let s = ms / 1000;
    match ms {
        0..=999 => format!("{ms}ms"),
        1_000..=59_999 => format!("{}.{}s", s, (ms % 1000) / 100),
        60_000..=3_599_999 => format!("{}m {}s", s / 60, s % 60),
        _ => format!("{}h {}m", s / 3600, (s % 3600) / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn now() -> jiff::Timestamp {
        "2026-12-19T12:00:00Z".parse().unwrap()
    }

    #[test]
    fn timestamps_are_ages_with_the_full_time_on_hover() {
        let t: jiff::Timestamp = "2026-12-19T09:00:00Z".parse().unwrap();
        let c = cell(&Value::Timestamp(t), now());
        assert_eq!(c.text, "3h ago");
        assert_eq!(c.hover.as_deref(), Some("2026-12-19T09:00:00Z"));
    }

    #[test]
    fn links_badges_and_scalars() {
        let c = cell(
            &Value::Link {
                label: "#1".into(),
                uri: "https://x/1".into(),
            },
            now(),
        );
        assert_eq!(
            (c.text.as_str(), c.url.as_deref()),
            ("#1", Some("https://x/1"))
        );
        let c = cell(
            &Value::Badge {
                text: "ok".into(),
                tone: vett_protocol::Tone::Success,
            },
            now(),
        );
        assert!(c.badge);
        assert_eq!(c.tone, Some(Tone::Success));
        assert_eq!(cell(&Value::Bool(true), now()).text, "yes");
        assert_eq!(cell(&Value::Int(4), now()).text, "4");
        assert_eq!(cell(&Value::Null, now()).text, "");
        let l = Value::List(vec![Value::Int(1), "a".into()]);
        assert_eq!(cell(&l, now()).text, "1, a");
        assert_eq!(cell(&l, now()).tags, []);
        let tag = |t: &str, tone| Value::Badge {
            text: t.into(),
            tone,
        };
        let l = Value::List(vec![
            tag("conflict", vett_protocol::Tone::Danger),
            tag("✎ 2", vett_protocol::Tone::Info),
        ]);
        let c = cell(&l, now());
        assert_eq!(c.text, "conflict, ✎ 2");
        assert_eq!(c.tags[0], ("conflict".to_owned(), Some(Tone::Danger)));
        assert_eq!(c.tags.len(), 2);
        let m = Value::Map(BTreeMap::from([("k".to_owned(), Value::Int(1))]));
        assert_eq!(cell(&m, now()).text, "k=1");
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(duration(850), "850ms");
        assert_eq!(duration(4_200), "4.2s");
        assert_eq!(duration(184_000), "3m 4s");
        assert_eq!(duration(7_500_000), "2h 5m");
    }
}
