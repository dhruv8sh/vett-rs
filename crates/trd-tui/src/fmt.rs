//! Small text helpers for display.

use ratatui::style::{Style, Stylize};
use ratatui::text::Span;
use trd_api::ReviewDto;

/// How long ago `at` (RFC 3339) was, compactly: `42s`, `5m`, `3h`, `2d`. `?` if unparsable.
pub fn age(at: &str, now: jiff::Timestamp) -> String {
    let Ok(then) = at.parse::<jiff::Timestamp>() else {
        return "?".to_string();
    };
    let secs = now.as_second().saturating_sub(then.as_second()).max(0);
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

/// `HH:MM:SS` of an RFC 3339 timestamp in UTC, or the input if unparsable.
pub fn clock(at: &str) -> String {
    at.parse::<jiff::Timestamp>()
        .map_or_else(|_| at.to_string(), |t| t.strftime("%H:%M:%S").to_string())
}

/// `12.3 KiB`, or bytes below 1 KiB.
pub fn size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        #[allow(clippy::cast_precision_loss)]
        let kib = bytes as f64 / 1024.0;
        format!("{kib:.1} KiB")
    }
}

/// The marker of a review verdict: green `✔` approve, red `✘` request changes, yellow `●`
/// comment.
pub fn verdict_marker(verdict: &str) -> Option<Span<'static>> {
    Some(match verdict {
        "approve" => "✔".green(),
        "request_changes" => "✘".red(),
        "comment" => "●".yellow(),
        _ => return None,
    })
}

/// The verdict marker of a drafted or posted run with a draft; `None` otherwise.
pub fn run_verdict_marker(run: &ReviewDto) -> Option<Span<'static>> {
    if !matches!(run.state.as_str(), "drafted" | "posted") {
        return None;
    }
    verdict_marker(&run.draft.as_ref()?.verdict)
}

/// A colour for a build/review/task state.
pub fn state_style(state: &str) -> Style {
    match state {
        "running" | "active" => Style::new().yellow(),
        "queued" => Style::new().blue(),
        "succeeded" | "posted" | "done" => Style::new().green(),
        "failed" => Style::new().red(),
        "drafted" => Style::new().magenta(),
        "cancelled" | "abandoned" => Style::new().dark_gray(),
        _ => Style::new(),
    }
}

/// Makes process output safe to draw: drops ANSI escape sequences and control characters,
/// expands tabs and keeps only what follows the last carriage return of each line.
pub fn sanitize(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.peek() {
                Some('[') => {
                    chars.next();
                    // CSI: parameters and intermediates, then one final byte in @..~.
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    // OSC: up to BEL or ESC \.
                    chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            },
            '\r' => {
                if chars.peek() != Some(&'\n') {
                    let start = out.rfind('\n').map_or(0, |i| i + 1);
                    out.truncate(start);
                }
            }
            '\t' => out.push_str("    "),
            '\n' => out.push('\n'),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Makes untrusted text (a draft, a PR title) safe to draw without hiding anything: every
/// hidden character is shown as a visible stand-in (`\r` as `␍`, ESC as `␛`, see
/// [`trd_api::text::visible`]) and tabs are expanded. Unlike [`sanitize`], nothing is dropped,
/// so what is shown is what would be posted.
pub fn draft_text(raw: &str) -> String {
    trd_api::text::visible(raw).replace('\t', "    ")
}

/// The last `max` lines of `text`.
pub fn tail_lines(text: &str, max: usize) -> Vec<&str> {
    let lines: Vec<&str> = text.lines().collect();
    let skip = lines.len().saturating_sub(max);
    lines[skip..].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ages() {
        let now: jiff::Timestamp = "2026-11-26T12:00:00Z".parse().unwrap();
        assert_eq!(age("2026-11-26T11:59:30Z", now), "30s");
        assert_eq!(age("2026-11-26T11:00:00Z", now), "1h");
        assert_eq!(age("2026-11-24T12:00:00Z", now), "2d");
        assert_eq!(age("nonsense", now), "?");
        assert_eq!(clock("2026-11-26T11:59:30Z"), "11:59:30");
    }

    #[test]
    fn sanitizes_escapes_and_carriage_returns() {
        assert_eq!(sanitize("\u{1b}[31mred\u{1b}[0m ok\n"), "red ok\n");
        assert_eq!(sanitize("10%\r50%\r100%\ndone\r\n"), "100%\ndone\n");
        assert_eq!(sanitize("a\tb\u{7}\u{1b}]0;title\u{7}c"), "a    bc");
    }
}
