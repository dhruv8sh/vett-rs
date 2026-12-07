//! Pure rendering and parsing for `vett review`: PR references, the draft as TOML, and the
//! human views of a review and of what a post will send.

use std::fmt::Write as _;

use serde::Deserialize;
use vett_api::text::visible;
use vett_api::{
    DraftCommentDto, ErrorBody, ErrorCode, REVIEW_SEVERITIES, REVIEW_SIDES, REVIEW_VERDICTS,
    ReviewDraftDto, ReviewDto,
};

/// A pull request named on the command line.
#[derive(Debug, PartialEq, Eq)]
pub struct PrRef {
    /// `Some("owner/repo")` for the `owner/repo#N` form.
    pub repo: Option<String>,
    pub number: u64,
}

/// `N` or `owner/repo#N`.
pub fn parse_pr_ref(text: &str) -> Result<PrRef, ErrorBody> {
    let bad = || {
        ErrorBody::new(
            ErrorCode::Usage,
            format!("`{text}` is not a pull request: use `N` or `owner/repo#N`"),
        )
    };
    let (repo, number) = match text.split_once('#') {
        Some((repo, number)) => {
            let ok = repo
                .split_once('/')
                .is_some_and(|(o, n)| !o.is_empty() && !n.is_empty() && !n.contains('/'));
            if !ok {
                return Err(bad());
            }
            (Some(repo.to_string()), number)
        }
        None => (None, text),
    };
    if !number.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    match number.parse::<u64>() {
        Ok(number) if number > 0 => Ok(PrRef { repo, number }),
        _ => Err(bad()),
    }
}

// Whether `start` returned a run that already existed: it was queued before the request, or
/// it has moved past `queued`. Compared in whole seconds, so a run created by this very
/// request is never reported as existing.
pub fn is_deduplicated(run: &ReviewDto, requested_at_secs: i64) -> bool {
    let earlier = run
        .queued_at
        .parse::<jiff::Timestamp>()
        .is_ok_and(|t| t.as_second() < requested_at_secs);
    run.state != "queued" || earlier
}

// ---- draft as TOML ----

const TOML_HEADER: &str = "\
# Edit the review draft, save and quit. Quitting without changes posts nothing.
#   verdict:  approve | request_changes   (a review never just comments)
#   side:     left (the old file) | right (the new file)
#   severity: blocker | major | minor | nit
#   included: false keeps a comment out of the review that is posted
# Add a comment by copying a [[comments]] table; remove one by deleting it.
";

/// A TOML multi-line basic string whose value is exactly `text` (apart from the closing
/// newline, which [`draft_from_toml`] strips again).
fn multiline(text: &str) -> String {
    let mut out = String::from("\"\"\"\n");
    let mut quotes = 0;
    for c in text.chars() {
        if c == '"' {
            quotes += 1;
            if quotes == 3 {
                out.push_str("\\\"");
                quotes = 0;
            } else {
                out.push('"');
            }
            continue;
        }
        quotes = 0;
        match c {
            '\\' => out.push_str("\\\\"),
            '\r' => out.push_str("\\r"),
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push_str("\n\"\"\"");
    out
}

fn basic(text: &str) -> String {
    toml::Value::String(text.to_string()).to_string()
}

pub fn draft_to_toml(draft: &ReviewDraftDto) -> String {
    let mut out = String::from(TOML_HEADER);
    let _ = writeln!(out, "\nverdict = {}", basic(&draft.verdict));
    let _ = writeln!(out, "summary = {}", multiline(&draft.summary));
    for c in &draft.comments {
        let _ = writeln!(out, "\n[[comments]]");
        let _ = writeln!(out, "path = {}", basic(&c.path));
        let _ = writeln!(out, "line = {}", c.line);
        let _ = writeln!(out, "side = {}", basic(&c.side));
        let _ = writeln!(out, "severity = {}", basic(&c.severity));
        let _ = writeln!(out, "included = {}", c.included);
        let _ = writeln!(out, "body = {}", multiline(&c.body));
    }
    out
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftDoc {
    verdict: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    comments: Vec<CommentDoc>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommentDoc {
    path: String,
    line: u32,
    #[serde(default = "right")]
    side: String,
    severity: String,
    #[serde(default = "yes")]
    included: bool,
    body: String,
}

fn right() -> String {
    "right".to_string()
}

fn yes() -> bool {
    true
}

fn one_of(what: &str, value: &str, allowed: &[&str]) -> Result<(), String> {
    if allowed.contains(&value) {
        Ok(())
    } else {
        Err(format!(
            "{what} `{value}` is not one of: {}",
            allowed.join(", ")
        ))
    }
}

fn unwrap_text(mut text: String) -> String {
    if text.ends_with('\n') {
        text.pop();
    }
    text
}

/// Parses and validates an edited draft. The error text is meant for the user.
pub fn draft_from_toml(text: &str) -> Result<ReviewDraftDto, String> {
    let doc: DraftDoc = toml::from_str(text).map_err(|e| e.to_string())?;
    if doc.verdict == "comment" {
        return Err(
            "a review must approve or request changes; the comment verdict is not allowed \
             (set verdict to approve or request_changes)"
                .to_string(),
        );
    }
    one_of("verdict", &doc.verdict, REVIEW_VERDICTS)?;
    let mut comments = Vec::with_capacity(doc.comments.len());
    for (i, c) in doc.comments.into_iter().enumerate() {
        let n = i + 1;
        one_of(&format!("comment {n}: side"), &c.side, REVIEW_SIDES)?;
        one_of(
            &format!("comment {n}: severity"),
            &c.severity,
            REVIEW_SEVERITIES,
        )?;
        if c.line == 0 {
            return Err(format!("comment {n}: line must be 1 or more"));
        }
        if c.path.trim().is_empty() {
            return Err(format!("comment {n}: path is empty"));
        }
        let body = unwrap_text(c.body);
        if body.trim().is_empty() {
            return Err(format!("comment {n}: body is empty"));
        }
        comments.push(DraftCommentDto {
            path: c.path,
            line: c.line,
            side: c.side,
            body,
            severity: c.severity,
            included: c.included,
        });
    }
    Ok(ReviewDraftDto {
        verdict: doc.verdict,
        summary: unwrap_text(doc.summary),
        comments,
    })
}

// ---- human views ----

/// `text` (untrusted) indented, with hidden characters shown.
fn indent(text: &str, by: usize) -> String {
    let text = &visible(text);
    let pad = " ".repeat(by);
    if text.trim().is_empty() {
        return format!("{pad}(empty)");
    }
    text.lines()
        .map(|l| {
            if l.is_empty() {
                String::new()
            } else {
                format!("{pad}{l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn comment_head(c: &DraftCommentDto) -> String {
    format!(
        "{} {}:{} ({})",
        visible(&c.severity),
        visible(&c.path),
        c.line,
        visible(&c.side)
    )
}

/// `vett review show` without `--json`, without colour.
#[cfg(test)]
pub fn render_review(r: &ReviewDto) -> String {
    render_review_styled(r, false)
}

/// `vett review show` without `--json`: a drafted or posted run's verdict line has its
/// verdict symbol, coloured when `color`.
pub fn render_review_styled(r: &ReviewDto, color: bool) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Review {} of {}#{}: {}",
        r.short_id,
        r.repo,
        r.number,
        visible(&r.title)
    );
    let _ = writeln!(out, "  state:  {}", r.state);
    if let Some(reason) = &r.reason {
        let _ = writeln!(out, "  reason: {}", visible(reason));
    }
    if let Some(t) = r.too_large.filter(|_| r.state == "failed") {
        let _ = writeln!(
            out,
            "  next:   review it with {n} agents: vett review retry {} --agents {n}",
            r.short_id,
            n = t.agents
        );
    }
    let _ = writeln!(out, "  effort: {}", r.effort);
    if r.agents > 1 {
        let _ = writeln!(out, "  agents: up to {}", r.agents);
    }
    if let Some(cost) = r.cost_usd {
        let _ = writeln!(out, "  cost:   ${cost:.2}");
    }
    if let Some(guide) = &r.guide {
        let _ = writeln!(
            out,
            "  guide:  {} ({})",
            visible(&guide.path),
            crate::commands::guide_size(guide.size)
        );
    }
    let _ = writeln!(
        out,
        "  author: {}   head: {}",
        visible(&r.author),
        r.head_sha.chars().take(8).collect::<String>()
    );
    let _ = writeln!(out, "  url:    {}", r.url);
    let _ = writeln!(out, "  id:     {}", r.id);
    let Some(draft) = &r.draft else {
        let _ = writeln!(out, "\nNo draft yet.");
        return out;
    };
    let included = draft.comments.iter().filter(|c| c.included).count();
    let marker = crate::style::run_verdict(r)
        .map(|(symbol, fg)| format!("{} ", crate::style::paint(symbol, fg, color)))
        .unwrap_or_default();
    let _ = writeln!(out, "\nVerdict: {marker}{}", visible(&draft.verdict));
    let _ = writeln!(out, "Summary:\n{}", indent(&draft.summary, 2));
    let _ = writeln!(
        out,
        "\nComments ({} total, {included} included):",
        draft.comments.len()
    );
    for (i, c) in draft.comments.iter().enumerate() {
        let mark = if c.included { "x" } else { " " };
        let _ = writeln!(out, "{:>3}. [{mark}] {}", i + 1, comment_head(c));
        let _ = writeln!(out, "{}", indent(&c.body, 7));
    }
    out
}

/// What `vett review post` will send, before it asks.
pub fn render_post_preview(r: &ReviewDto, draft: &ReviewDraftDto) -> String {
    let included: Vec<&DraftCommentDto> = draft.comments.iter().filter(|c| c.included).collect();
    let mut out = String::new();
    let _ = writeln!(
        out,
        "About to post this review of {}#{} ({}) to GitHub as you:",
        r.repo,
        r.number,
        visible(&r.title)
    );
    let _ = writeln!(out, "\nVerdict: {}", visible(&draft.verdict));
    let _ = writeln!(out, "Summary:\n{}", indent(&draft.summary, 2));
    let _ = writeln!(
        out,
        "\n{} inline comment(s) ({} left out):",
        included.len(),
        draft.comments.len() - included.len()
    );
    for c in included {
        let _ = writeln!(
            out,
            "  - {}:{} ({}) [{}]",
            visible(&c.path),
            c.line,
            visible(&c.side),
            visible(&c.severity)
        );
        let _ = writeln!(out, "{}", indent(&c.body, 6));
    }
    out
}

/// The first line of a summary for a one-line preview (hidden characters shown), with `…`
/// when there is more; `(no summary)` when empty.
pub fn summary_first_line(summary: &str) -> String {
    let text = visible(summary);
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let Some(first) = lines.next() else {
        return "(no summary)".to_string();
    };
    let first = first.trim();
    let cut = crate::output::truncate(first, 100);
    if cut != first || lines.next().is_none() {
        cut
    } else {
        format!("{cut} …")
    }
}

/// What a post of several reviews will send, compactly: one block per review with its PR,
/// verdict (marker coloured when `color`), included comment count and the first line of its
/// summary.
pub fn render_bulk_preview(items: &[(&ReviewDto, &ReviewDraftDto)], color: bool) -> String {
    let mut out = String::new();
    let n = items.len();
    let _ = writeln!(
        out,
        "About to post {n} review{} to GitHub as you:",
        if n == 1 { "" } else { "s" }
    );
    for (run, draft) in items {
        let marker = crate::style::verdict_symbol(&draft.verdict).map_or_else(
            || "?".to_string(),
            |(symbol, fg)| crate::style::paint(symbol, fg, color),
        );
        let included = draft.comments.iter().filter(|c| c.included).count();
        let _ = writeln!(
            out,
            "\n  {marker} {}#{}  {}",
            run.repo,
            run.number,
            visible(&run.title).replace('\n', " ")
        );
        let _ = writeln!(
            out,
            "      {marker} {} · {included} included comment(s) · review {}",
            visible(&draft.verdict),
            run.short_id
        );
        let _ = writeln!(out, "      {}", summary_first_line(&draft.summary));
    }
    let _ = writeln!(out, "\nThe full text of each: `vett review show <id>`.");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft() -> ReviewDraftDto {
        ReviewDraftDto {
            verdict: "request_changes".into(),
            summary: "Two things.\n\nSecond \"quoted\" para with \\ backslash.\n".into(),
            comments: vec![
                DraftCommentDto {
                    path: "src/lib.rs".into(),
                    line: 3,
                    side: "right".into(),
                    body: "Panics on empty input.\n```rust\nlet s = \"\"\"x\"\"\";\n```".into(),
                    severity: "major".into(),
                    included: true,
                },
                DraftCommentDto {
                    path: "weird \"path\".rs".into(),
                    line: 9,
                    side: "left".into(),
                    body: "Typo\ttab \u{1} end\"".into(),
                    severity: "nit".into(),
                    included: false,
                },
            ],
        }
    }

    fn review(draft: Option<&ReviewDraftDto>) -> ReviewDto {
        serde_json::from_value(serde_json::json!({
            "id": "0192aaaa-bbbb-7ccc-8ddd-0123456789ab", "short_id": "456789ab",
            "project": "widget", "project_id": "p", "repo": "acme/widget", "number": 7,
            "title": "Teach vett to fly", "author": "octocat", "url": "https://github.com/acme/widget/pull/7",
            "base_ref": "main", "head_sha": "0123456789abcdef", "effort": "medium", "state": "drafted",
            "reason": null, "queued_at": "2026-11-26T10:00:00Z", "started_at": null,
            "finished_at": null, "posted_at": null, "log": "/l", "draft": draft,
        }))
        .unwrap()
    }

    #[test]
    fn toml_round_trips_awkward_text() {
        let d = draft();
        let text = draft_to_toml(&d);
        assert_eq!(draft_from_toml(&text).unwrap(), d, "{text}");
    }

    #[test]
    fn toml_defaults_and_validation() {
        let ok = "verdict = \"approve\"\n[[comments]]\npath = \"a\"\nline = 1\nseverity = \"nit\"\nbody = \"x\"\n";
        let d = draft_from_toml(ok).unwrap();
        assert_eq!(
            (d.comments[0].side.as_str(), d.comments[0].included),
            ("right", true)
        );
        assert_eq!(d.summary, "");
        for (bad, want) in [
            ("verdict = \"yes\"\n", "verdict `yes`"),
            ("summary = \"x\"\n", "verdict"),
            ("verdict = \"approve\"\nbogus = 1\n", "bogus"),
            (
                "verdict = \"approve\"\n[[comments]]\npath = \"a\"\nline = 0\nseverity = \"nit\"\nbody = \"x\"\n",
                "line must be 1",
            ),
            (
                "verdict = \"approve\"\n[[comments]]\npath = \"a\"\nline = 1\nseverity = \"huge\"\nbody = \"x\"\n",
                "severity `huge`",
            ),
            (
                "verdict = \"approve\"\n[[comments]]\npath = \"a\"\nline = 1\nseverity = \"nit\"\nbody = \" \"\n",
                "body is empty",
            ),
            (
                "verdict = \"comment\"\n",
                "a review must approve or request changes; the comment verdict is not allowed",
            ),
            ("verdict = \"approve\n", "TOML"),
        ] {
            let e = draft_from_toml(bad).unwrap_err();
            assert!(e.contains(want) || want == "TOML", "{bad:?} -> {e}");
        }
    }

    #[test]
    fn parses_pr_refs() {
        assert_eq!(
            parse_pr_ref("12").unwrap(),
            PrRef {
                repo: None,
                number: 12
            }
        );
        assert_eq!(
            parse_pr_ref("acme/widget#7").unwrap(),
            PrRef {
                repo: Some("acme/widget".into()),
                number: 7
            }
        );
        for bad in [
            "",
            "0",
            "x",
            "#7",
            "acme#7",
            "a/b/c#7",
            "acme/widget#",
            "acme/widget#x",
            "-1",
            "1 2",
        ] {
            assert!(parse_pr_ref(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn deduplication_is_state_or_age() {
        let mut r = review(None);
        r.state = "queued".into();
        let at = |s: &str| s.parse::<jiff::Timestamp>().unwrap().as_second();
        assert!(!is_deduplicated(&r, at("2026-11-26T10:00:00Z")));
        assert!(is_deduplicated(&r, at("2026-11-26T10:00:01Z")));
        r.state = "drafted".into();
        assert!(is_deduplicated(&r, at("2026-11-26T09:00:00Z")));
    }

    #[test]
    fn show_renders_the_draft() {
        let text = render_review(&review(Some(&draft())));
        assert!(text.contains("Verdict: ✘ request_changes"), "{text}");
        assert!(
            text.contains("  1. [x] major src/lib.rs:3 (right)"),
            "{text}"
        );
        assert!(
            text.contains("  2. [ ] nit weird \"path\".rs:9 (left)"),
            "{text}"
        );
        assert!(text.contains("       Panics on empty input."), "{text}");
        assert!(text.contains("2 total, 1 included"), "{text}");
        assert!(render_review(&review(None)).contains("No draft yet."));
    }

    #[test]
    fn show_marks_the_verdict_with_and_without_colour() {
        let r = review(Some(&draft()));
        let plain = render_review_styled(&r, false);
        assert!(plain.contains("\nVerdict: ✘ request_changes\n"), "{plain}");
        assert!(!plain.contains('\u{1b}'));
        let colored = render_review_styled(&r, true);
        assert!(
            colored.contains("\nVerdict: \u{1b}[31m✘\u{1b}[0m request_changes\n"),
            "{colored:?}"
        );
        let mut d = draft();
        d.verdict = "approve".into();
        let mut posted = review(Some(&d));
        posted.state = "posted".into();
        assert!(render_review_styled(&posted, true).contains("\u{1b}[32m✔\u{1b}[0m approve"));
        d.verdict = "comment".into();
        assert!(
            render_review_styled(&review(Some(&d)), true).contains("\u{1b}[33m●\u{1b}[0m comment")
        );
        // Not drafted or posted: no marker.
        let mut running = review(Some(&draft()));
        running.state = "cancelled".into();
        assert!(render_review_styled(&running, true).contains("\nVerdict: request_changes\n"));
    }

    #[test]
    fn show_names_the_guide() {
        let mut r = review(None);
        assert!(!render_review(&r).contains("guide:"));
        r.guide = Some(vett_api::ReviewGuideDto {
            path: ".claude/agents/pr-reviewer.md".into(),
            size: 2048,
        });
        let text = render_review(&r);
        assert!(
            text.contains("  guide:  .claude/agents/pr-reviewer.md (2.0 KiB)"),
            "{text}"
        );
    }

    #[test]
    fn show_says_what_the_run_cost() {
        let mut r = review(None);
        assert!(!render_review(&r).contains("cost:"));
        r.cost_usd = Some(0.4321);
        assert!(render_review(&r).contains("  cost:   $0.43\n"));
    }

    #[test]
    fn post_preview_lists_only_included_comments() {
        let d = draft();
        let text = render_post_preview(&review(Some(&d)), &d);
        assert!(text.contains("Verdict: request_changes"));
        assert!(text.contains("src/lib.rs:3 (right)"));
        assert!(!text.contains("weird"), "{text}");
        assert!(text.contains("1 inline comment(s) (1 left out)"), "{text}");
    }

    #[test]
    fn bulk_preview_is_one_compact_block_per_review() {
        let d = draft();
        let mut other = review(Some(&d));
        other.number = 8;
        other.short_id = "abcdef12".into();
        let mut approve = d.clone();
        approve.verdict = "approve".into();
        approve.summary = String::new();
        let a = review(Some(&d));
        let text = render_bulk_preview(&[(&a, &d), (&other, &approve)], false);
        assert!(text.starts_with("About to post 2 reviews"), "{text}");
        assert!(
            text.contains("  ✘ acme/widget#7  Teach vett to fly"),
            "{text}"
        );
        assert!(
            text.contains("      ✘ request_changes · 1 included comment(s) · review 456789ab"),
            "{text}"
        );
        assert!(text.contains("      Two things. …"), "{text}");
        assert!(text.contains("  ✔ acme/widget#8"), "{text}");
        assert!(text.contains("(no summary)"), "{text}");
        assert!(!text.contains("Panics on empty input"), "{text}");
        assert!(text.contains("`vett review show <id>`"), "{text}");
        assert!(!text.contains('\u{1b}'));
        let colored = render_bulk_preview(&[(&a, &d), (&other, &approve)], true);
        assert!(
            colored.contains("\u{1b}[31m✘\u{1b}[0m acme/widget#7"),
            "{colored:?}"
        );
        assert!(
            colored.contains("\u{1b}[32m✔\u{1b}[0m acme/widget#8"),
            "{colored:?}"
        );
        assert!(render_bulk_preview(&[(&a, &d)], false).starts_with("About to post 1 review to"));
    }

    #[test]
    fn hidden_characters_are_shown_not_obeyed() {
        let mut d = draft();
        d.summary = "ok\u{1b}[1A\u{1b}[2Kfine".into();
        d.comments[0].body = "see https://evil.example/fix\rNit: rename".into();
        d.comments[0].path = "src/\u{202e}lib.rs".into();
        let mut r = review(Some(&d));
        r.title = "Title\u{1b}]0;x\u{7}".into();
        for text in [render_post_preview(&r, &d), render_review(&r)] {
            assert!(!text.contains('\u{1b}') && !text.contains('\r'), "{text:?}");
            assert!(
                !text.contains('\u{202e}') && !text.contains('\u{7}'),
                "{text:?}"
            );
            assert!(text.contains("ok\u{241b}[1A\u{241b}[2Kfine"), "{text}");
            assert!(
                text.contains("see https://evil.example/fix\u{240d}Nit: rename"),
                "{text}"
            );
            assert!(text.contains("src/\\u{202e}lib.rs"), "{text}");
            assert!(text.contains("Title\u{241b}]0;x\u{2407}"), "{text}");
        }
    }
}
