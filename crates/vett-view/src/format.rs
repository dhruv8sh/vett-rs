//! Text the frontends share.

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
