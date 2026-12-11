//! Small text helpers for display.

use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use vett_api::{BoardStatusDto, CiStatusDto, ItemStateDto, ReviewDto, ReviewStatusDto};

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

/// `owner/repo#N` fitted to `width` characters, never losing the number: the full form if it
/// fits, else without the owner (`repo#N`), else the repo name cut from the left
/// (`…po#N`), else just `#N` (even if that is wider).
pub fn pr_label(repo: &str, number: u64, width: usize) -> String {
    let full = format!("{repo}#{number}");
    if full.chars().count() <= width {
        return full;
    }
    let name = repo.rsplit('/').next().unwrap_or(repo);
    let short = format!("{name}#{number}");
    if short.chars().count() <= width {
        return short;
    }
    let suffix = format!("#{number}");
    let room = width.saturating_sub(suffix.chars().count() + 1);
    if room == 0 {
        return suffix;
    }
    let chars: Vec<char> = name.chars().collect();
    let tail: String = chars[chars.len().saturating_sub(room)..].iter().collect();
    format!("…{tail}{suffix}")
}

/// The terminal colour of a GitHub Projects option colour (`GRAY`, `BLUE`, `GREEN`,
/// `YELLOW`, `ORANGE`, `RED`, `PINK`, `PURPLE`); `None` for anything else.
pub fn board_color(github: &str) -> Option<Color> {
    Some(match github.to_ascii_uppercase().as_str() {
        "GRAY" => Color::Gray,
        "BLUE" => Color::Blue,
        "GREEN" => Color::Green,
        "YELLOW" => Color::Yellow,
        // 256-colour orange; terminals without it pick the nearest.
        "ORANGE" => Color::Indexed(208),
        "RED" => Color::Red,
        "PINK" => Color::LightMagenta,
        "PURPLE" => Color::Magenta,
        _ => return None,
    })
}

/// `#9, #10`.
pub fn issue_numbers(numbers: &[u64]) -> String {
    numbers
        .iter()
        .map(|n| format!("#{n}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// An issue's links as words the filter matches: `blocked by #9 #10 parent #7`.
pub fn links_text(parent: Option<u64>, blocked_by: &[u64]) -> String {
    let mut words = Vec::new();
    if !blocked_by.is_empty() {
        words.push("blocked by".to_string());
        words.extend(blocked_by.iter().map(|n| format!("#{n}")));
    }
    if let Some(p) = parent {
        words.push(format!("parent #{p}"));
    }
    words.join(" ")
}

/// A title followed by its open blockers in red (`⊘#9,#10`) and its parent dimmed (`↑#7`).
pub fn title_with_links(title: &str, parent: Option<u64>, blocked_by: &[u64]) -> Line<'static> {
    let mut spans = vec![Span::from(title.to_string())];
    if !blocked_by.is_empty() {
        let list: Vec<String> = blocked_by.iter().map(|n| format!("#{n}")).collect();
        spans.push(Span::from(format!(" ⊘{}", list.join(","))).red());
    }
    if let Some(p) = parent {
        spans.push(Span::from(format!(" ↑#{p}")).dim());
    }
    Line::from(spans)
}

/// The status column: the board Status in its option's colour, or a dim `-` when the item
/// is on no board.
pub fn board_span(status: Option<&BoardStatusDto>) -> Span<'static> {
    match status {
        None => Span::from("-").dim(),
        Some(s) => {
            let span = Span::from(s.name.clone());
            match board_color(&s.color) {
                Some(color) => span.fg(color),
                None => span,
            }
        }
    }
}

/// The board Status text the `/` filter matches (empty when on no board).
pub fn board_text(status: Option<&BoardStatusDto>) -> &str {
    status.map_or("", |s| s.name.as_str())
}

/// GitHub's open/closed/merged state as one coloured character: green `●` open, magenta
/// `◆` merged, dim `✕` closed.
pub fn state_marker(state: ItemStateDto) -> Span<'static> {
    match state {
        ItemStateDto::Open => "●".green(),
        ItemStateDto::Merged => "◆".magenta(),
        ItemStateDto::Closed => "✕".dim(),
    }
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
/// [`vett_api::text::visible`]) and tabs are expanded. Unlike [`sanitize`], nothing is dropped,
/// so what is shown is what would be posted.
pub fn draft_text(raw: &str) -> String {
    vett_api::text::visible(raw).replace('\t', "    ")
}

/// The last `max` lines of `text`.
pub fn tail_lines(text: &str, max: usize) -> Vec<&str> {
    let lines: Vec<&str> = text.lines().collect();
    let skip = lines.len().saturating_sub(max);
    lines[skip..].to_vec()
}

/// A pull request's review status: green `✔ approved`, red `✘ changes`, yellow `● pending`,
/// grey `– none` (also when unknown), then `, ✎ N` in cyan when reviews also commented.
/// Uses the verdict markers' glyphs so a tick means the same everywhere.
pub fn review_status_spans(status: Option<&ReviewStatusDto>) -> Vec<Span<'static>> {
    let Some(s) = status else {
        return vec![Span::raw("–").dark_gray()];
    };
    let mut spans = vec![match s.status.as_str() {
        "approved" => "✔ approved".green(),
        "changes_requested" => "✘ changes".red(),
        "pending" => "● pending".yellow(),
        _ => "– none".dark_gray(),
    }];
    if s.comments > 0 {
        spans.push(Span::raw(", "));
        spans.push(Span::raw(format!("✎ {}", s.comments)).cyan());
    }
    spans
}

/// What a pull request of yours waits on you for: red `✘ alice` (`✘ alice +1` for more)
/// for reviewers whose latest verdict requests changes, then cyan `✎ N` for review threads
/// neither resolved nor outdated. Empty when there is nothing to act on: approvals, pending
/// requests, superseded or dismissed reviews and resolved threads are left out.
pub fn needs_action_spans(
    status: Option<&ReviewStatusDto>,
    unresolved_threads: Option<u32>,
) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let changes = status.map_or(&[][..], |s| s.changes_requested_by.as_slice());
    if let Some((first, rest)) = changes.split_first() {
        let more = if rest.is_empty() {
            String::new()
        } else {
            format!(" +{}", rest.len())
        };
        spans.push(Span::raw(format!("✘ {first}{more}")).red());
    }
    if let Some(n) = unresolved_threads.filter(|n| *n > 0) {
        if !spans.is_empty() {
            spans.push(Span::raw(", "));
        }
        spans.push(Span::raw(format!("✎ {n}")).cyan());
    }
    spans
}

/// [`needs_action_spans`] as plain text, for the filter.
pub fn needs_action_text(
    status: Option<&ReviewStatusDto>,
    unresolved_threads: Option<u32>,
) -> String {
    needs_action_spans(status, unresolved_threads)
        .iter()
        .map(|s| s.content.as_ref())
        .collect()
}

/// [`review_status_spans`] as plain text, for the filter.
pub fn review_status_text(status: Option<&ReviewStatusDto>) -> String {
    review_status_spans(status)
        .iter()
        .map(|s| s.content.as_ref())
        .collect()
}

/// Whether the pull request has failing CI checks.
pub fn is_ci_failing(ci: Option<&CiStatusDto>) -> bool {
    ci.is_some_and(|c| c.state.as_deref() == Some("failure"))
}

/// Whether the pull request has merge conflicts against its base branch.
pub fn is_conflicting(mergeable: &str) -> bool {
    mergeable == "conflicting"
}

/// Compact `checks` column spans: red `conflict` badge and/or CI status (`✘ CI`, `● CI`,
/// `✔ CI`, or dim `–`).
pub fn checks_spans(mergeable: &str, ci: Option<&CiStatusDto>) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let conflict = is_conflicting(mergeable);
    if conflict {
        spans.push("conflict".red().bold());
    }
    let ci_span = match ci.and_then(|c| c.state.as_deref()) {
        Some("failure") => Some("✘ CI".red()),
        Some("pending") => Some("● CI".yellow()),
        Some("success") => Some("✔ CI".green()),
        _ => None,
    };
    if let Some(s) = ci_span {
        if conflict {
            spans.push(Span::raw(" "));
        }
        spans.push(s);
    } else if !conflict {
        spans.push("–".dark_gray());
    }
    spans
}

/// Plain text for `/` filtering across conflict state, CI state, and failing check names.
pub fn checks_text(mergeable: &str, ci: Option<&CiStatusDto>) -> String {
    let mut parts = Vec::new();
    if is_conflicting(mergeable) {
        parts.push("conflict".to_string());
    }
    if let Some(c) = ci {
        match c.state.as_deref() {
            Some("failure") => {
                parts.push("ci fail".to_string());
                for f in &c.failed {
                    parts.push(f.name.clone());
                }
            }
            Some("pending") => parts.push("ci pending".to_string()),
            Some("success") => parts.push("ci pass".to_string()),
            _ => {}
        }
    }
    parts.join(" ")
}

/// Builds the PR inspection dialog showing merge conflicts, failing CI checks, review
/// verdicts, and board status before opening in the browser.
#[allow(clippy::too_many_arguments)]
pub fn inspect_pr_dialog(
    repo: &str,
    number: u64,
    title: &str,
    author: &str,
    head_ref: &str,
    base_ref: &str,
    is_draft: bool,
    updated_at: &str,
    wall: jiff::Timestamp,
    mergeable: &str,
    ci: Option<&CiStatusDto>,
    review_status: Option<&ReviewStatusDto>,
    board_status: Option<&BoardStatusDto>,
    url: &str,
) -> crate::widgets::ConfirmDialog {
    let branch = if base_ref.is_empty() {
        head_ref.to_string()
    } else {
        format!("{head_ref} -> {base_ref}")
    };
    let draft_tag = if is_draft { " [draft]" } else { "" };
    let mut lines = vec![
        format!("title   {title}{draft_tag}"),
        format!("branch  {branch}"),
        format!("author  {author} · updated {}", age(updated_at, wall)),
        String::new(),
    ];
    let merge_line = match mergeable {
        "conflicting" => {
            let base = if base_ref.is_empty() {
                "base branch"
            } else {
                base_ref
            };
            format!("✘ Merge conflicts against {base} — resolve before merging")
        }
        "mergeable" => "✔ No merge conflicts".to_string(),
        _ => "● Mergeability unknown".to_string(),
    };
    lines.push(merge_line);
    match ci {
        Some(c) => match c.state.as_deref() {
            Some("failure") => {
                lines.push(format!(
                    "✘ CI failing ({} of {} checks failed):",
                    c.failed.len(),
                    c.total
                ));
                for f in &c.failed {
                    let detail = if f.detail.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", f.detail)
                    };
                    lines.push(format!("    ✘ {}{detail}", f.name));
                }
            }
            Some("pending") => lines.push(format!(
                "● CI running ({} of {} checks pending)",
                c.pending, c.total
            )),
            Some("success") => lines.push(format!("✔ CI passing ({} checks)", c.total)),
            _ => lines.push(format!("– CI neutral ({} checks)", c.total)),
        },
        None => lines.push("– No CI checks".to_string()),
    }
    match review_status {
        Some(rs) => {
            let mut line = match rs.status.as_str() {
                "changes_requested" => {
                    if rs.changes_requested_by.is_empty() {
                        "✘ Changes requested".to_string()
                    } else {
                        format!(
                            "✘ Changes requested by {}",
                            rs.changes_requested_by.join(", ")
                        )
                    }
                }
                "pending" => {
                    if rs.pending_from.is_empty() {
                        "● Reviews pending".to_string()
                    } else {
                        format!("● Waiting on review from {}", rs.pending_from.join(", "))
                    }
                }
                "approved" => {
                    if rs.approved_by.is_empty() {
                        "✔ Approved".to_string()
                    } else {
                        format!("✔ Approved by {}", rs.approved_by.join(", "))
                    }
                }
                _ => "– No reviews yet".to_string(),
            };
            if rs.comments > 0 {
                use std::fmt::Write as _;
                let s = if rs.comments == 1 { "" } else { "s" };
                let _ = write!(line, " ({} comment{s})", rs.comments);
            }
            lines.push(line);
        }
        None => lines.push("– Review status unknown".to_string()),
    }
    if let Some(b) = board_status {
        lines.push(format!("board   {}: {}", b.project, b.name));
    }
    lines.push(format!("url     {url}"));
    crate::widgets::ConfirmDialog::new(format!("{repo}#{number}"), lines)
        .with_marks()
        .with_key('o', "open in browser")
        .with_esc("close")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pr_labels_always_keep_the_number() {
        let repo = "IABTechLab/trusted-server";
        assert_eq!(pr_label("o/b", 7, 18), "o/b#7");
        assert_eq!(pr_label(repo, 1613, 30), "IABTechLab/trusted-server#1613");
        assert_eq!(pr_label(repo, 1613, 29), "trusted-server#1613");
        assert_eq!(pr_label(repo, 1613, 19), "trusted-server#1613");
        assert_eq!(pr_label(repo, 1613, 18), "…usted-server#1613");
        assert_eq!(pr_label(repo, 1613, 15), "…ed-server#1613");
        assert_eq!(pr_label(repo, 1613, 7), "…r#1613");
        assert_eq!(pr_label(repo, 1613, 6), "#1613");
        assert_eq!(pr_label(repo, 1613, 3), "#1613");
        for w in 0..40 {
            let l = pr_label(repo, 1613, w);
            assert!(l.ends_with("#1613"), "{w}: {l}");
            assert!(l.chars().count() <= w.max(5), "{w}: {l}");
        }
    }

    #[test]
    fn board_colours_map_githubs_names() {
        for (name, color) in [
            ("GRAY", Color::Gray),
            ("BLUE", Color::Blue),
            ("GREEN", Color::Green),
            ("YELLOW", Color::Yellow),
            ("ORANGE", Color::Indexed(208)),
            ("RED", Color::Red),
            ("PINK", Color::LightMagenta),
            ("PURPLE", Color::Magenta),
            ("purple", Color::Magenta),
        ] {
            assert_eq!(board_color(name), Some(color), "{name}");
        }
        assert_eq!(board_color(""), None);
        assert_eq!(board_color("TEAL"), None);
        let status = BoardStatusDto {
            project: "Roadmap".into(),
            name: "In Review".into(),
            color: "PURPLE".into(),
        };
        let span = board_span(Some(&status));
        assert_eq!(span.content, "In Review");
        assert_eq!(span.style.fg, Some(Color::Magenta));
        assert_eq!(board_span(None).content, "-");
    }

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
