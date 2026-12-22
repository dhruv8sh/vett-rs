//! A diff too large for one agent: split by file into parts that agents review side by
//! side, once the user agreed to that many agents, then their drafts joined into one.

use std::fmt::Write as _;
use std::ops::Range;

use vett_core::review::{ReviewDraft, ReviewOutcome, Verdict, is_hidden_at};

use crate::diff::clean_path;

/// One file's section of a diff: from its `diff --git` line up to the next one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Section<'a> {
    path: String,
    text: &'a str,
}

/// What one agent reviews.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// The diff of the part's files, in diff order.
    pub diff: String,
    /// Their paths, in diff order.
    pub paths: Vec<String>,
}

/// How a diff splits among agents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub parts: Vec<Part>,
    /// Files whose diff alone is over the limit, with its size: no agent reviews them.
    pub skipped: Vec<(String, usize)>,
}

/// Which part an agent reviews: `index` of `count` (1-based), of `files` files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartNote {
    pub index: usize,
    pub count: usize,
    pub files: usize,
}

/// The sections of `diff`, one per file, in order. A line that starts with `diff --git `
/// always starts a section: inside a hunk every line starts with ` `, `+`, `-` or `\`.
fn sections(diff: &str) -> Vec<Section<'_>> {
    let mut starts: Vec<usize> = Vec::new();
    let mut at = 0;
    for line in diff.split_inclusive('\n') {
        if line.starts_with("diff --git ") {
            starts.push(at);
        }
        at += line.len();
    }
    if starts.first() != Some(&0) {
        // Text before the first header (none in git's output) joins the first section.
        if starts.is_empty() {
            starts.push(0);
        } else {
            starts[0] = 0;
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(i, &start)| {
            let end = starts.get(i + 1).copied().unwrap_or(diff.len());
            let text = &diff[start..end];
            Section {
                path: section_path(text),
                text,
            }
        })
        .collect()
}

/// The file a section changes: its new path, or its old one when deleted.
fn section_path(text: &str) -> String {
    let (mut old, mut new) = (None, None);
    for line in text.lines().skip(1) {
        if line.starts_with("@@") || line.starts_with("Binary files ") {
            break;
        }
        if let Some(p) = line
            .strip_prefix("+++ ")
            .or_else(|| line.strip_prefix("rename to "))
        {
            new = clean_path(p).or(new);
        } else if let Some(p) = line
            .strip_prefix("--- ")
            .or_else(|| line.strip_prefix("rename from "))
        {
            old = clean_path(p).or(old);
        }
    }
    new.or(old).unwrap_or_else(|| {
        // No `---`/`+++` lines (a binary or mode-only change): `diff --git a/x b/x`.
        let header = text.lines().next().unwrap_or_default();
        let rest = header.strip_prefix("diff --git ").unwrap_or(header);
        let half = rest.len() / 2;
        clean_path(rest.get(half..).unwrap_or(rest).trim_start()).unwrap_or_else(|| rest.into())
    })
}

/// Consecutive runs of `sizes`, each summing to at most `cap` (every size is at most `cap`).
fn pack(sizes: &[usize], cap: usize) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let (mut start, mut sum) = (0, 0);
    for (i, &size) in sizes.iter().enumerate() {
        if i > start && sum + size > cap {
            out.push(start..i);
            (start, sum) = (i, 0);
        }
        sum += size;
    }
    if start < sizes.len() {
        out.push(start..sizes.len());
    }
    out
}

/// Splits `diff` into as few parts of at most `limit` bytes as consecutive files allow
/// (files stay in diff order, so a directory mostly stays in one part), evened out when
/// that takes no more parts. A file whose diff alone is over `limit` is skipped.
pub fn plan(diff: &str, limit: usize) -> Plan {
    let mut skipped = Vec::new();
    let kept: Vec<Section<'_>> = sections(diff)
        .into_iter()
        .filter(|s| {
            let fits = s.text.len() <= limit;
            if !fits {
                skipped.push((s.path.clone(), s.text.len()));
            }
            fits
        })
        .collect();
    let sizes: Vec<usize> = kept.iter().map(|s| s.text.len()).collect();
    let mut ranges = pack(&sizes, limit);
    if ranges.len() > 1 {
        let total: usize = sizes.iter().sum();
        let largest = sizes.iter().copied().max().unwrap_or(0);
        let even = pack(&sizes, total.div_ceil(ranges.len()).max(largest));
        if even.len() == ranges.len() {
            ranges = even;
        }
    }
    let parts = ranges
        .into_iter()
        .map(|range| Part {
            diff: kept[range.clone()].iter().map(|s| s.text).collect(),
            paths: kept[range].iter().map(|s| s.path.clone()).collect(),
        })
        .collect();
    Plan { parts, skipped }
}

/// What the agent of one part is told, after the review prompt. Counts only: file names
/// come from the pull request and stay in the handed-over files.
pub fn part_prompt(note: PartNote) -> String {
    format!(
        "\n## You review one part of this pull request\n\n\
         The pull request is too large for one reviewer, so {count} agents review it side by \
         side, each a part of the changed files. You review part {index} of {count}: the {files} \
         files listed in `files.txt`. The diff file holds only their changes, not the whole \
         pull request. Comment only on these files. Read other files in the checkout when you \
         need them to understand this part, but leave their review to the other agents. Your \
         summary covers this part only: vett joins the parts' summaries into one review.\n",
        count = note.count,
        index = note.index,
        files = note.files,
    )
}

/// `1 file`, `2 files`.
fn files(n: usize) -> String {
    if n == 1 {
        "1 file".to_string()
    } else {
        format!("{n} files")
    }
}

fn mib(bytes: usize) -> usize {
    bytes.div_ceil(1024 * 1024)
}

/// A path from the pull request (untrusted) for a Markdown code span: hidden characters,
/// line breaks, tabs and backticks become `?`.
fn shown(path: &str) -> String {
    let mut prev = None;
    let mut chars = path.chars().peekable();
    let mut out = String::with_capacity(path.len());
    while let Some(c) = chars.next() {
        let bad = matches!(c, '\n' | '\t' | '`') || is_hidden_at(prev, c, chars.peek().copied());
        out.push(if bad { '?' } else { c });
        prev = Some(c);
    }
    out
}

/// `` `first` `` … `` `last` `` (or the one file) of a part.
fn span(paths: &[String]) -> String {
    match paths {
        [] => String::new(),
        [only] => format!("`{}`", shown(only)),
        [first, .., last] => format!("`{}` \u{2026} `{}`", shown(first), shown(last)),
    }
}

/// One reason line, for a list item.
fn one_line(text: &str) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    line.trim().to_string()
}

/// Joins the parts' outcomes (in part order) into the review's. A cancelled part cancels
/// the review; when every part failed, it fails. Otherwise the drafts become one: it
/// requests changes when any part does and approves only when all do and nothing went
/// unreviewed. Its summary says how the review was split and what
/// went unreviewed (a failed part, a skipped file) before each part's summary, and its
/// comments are capped at `max_comments` like one agent's.
pub fn merge(
    parts: &[Part],
    outcomes: Vec<ReviewOutcome>,
    skipped: &[(String, usize)],
    limit: usize,
    max_comments: usize,
) -> ReviewOutcome {
    if outcomes
        .iter()
        .any(|o| matches!(o, ReviewOutcome::Cancelled))
    {
        return ReviewOutcome::Cancelled;
    }
    let count = parts.len();
    let mut drafts = Vec::new();
    let mut unreviewed = Vec::new();
    for (i, (part, outcome)) in parts.iter().zip(outcomes).enumerate() {
        let what = format!("part {} of {count} ({})", i + 1, files(part.paths.len()));
        match outcome {
            ReviewOutcome::Drafted(draft) => drafts.push((i, part, draft)),
            ReviewOutcome::Failed(reason) => {
                unreviewed.push(format!(
                    "- {what}, {}: {}",
                    span(&part.paths),
                    one_line(&reason)
                ));
            }
            ReviewOutcome::TooLarge(t) => {
                unreviewed.push(format!("- {what}: {}", t.reason()));
            }
            ReviewOutcome::Cancelled => unreachable!("handled above"),
        }
    }
    for (path, bytes) in skipped {
        unreviewed.push(format!(
            "- `{}`: its diff alone is {} MiB, more than one agent reviews ({} MiB)",
            shown(path),
            mib(*bytes),
            mib(limit),
        ));
    }
    if drafts.is_empty() {
        return ReviewOutcome::Failed(format!(
            "no part of the review produced a draft:\n{}",
            unreviewed.join("\n")
        ));
    }
    let total: usize = parts.iter().map(|p| p.diff.len()).sum();
    let mut summary = if count == 1 {
        format!(
            "This pull request was reviewed in part ({} MiB of diff).\n",
            mib(total)
        )
    } else {
        format!(
            "This pull request was reviewed by {count} agents side by side, each a part of its \
             files ({} MiB of diff in all).\n",
            mib(total)
        )
    };
    if !unreviewed.is_empty() {
        let _ = write!(
            summary,
            "\n**Not everything was reviewed**, so this is not an approval. No agent \
             reviewed:\n{}\n",
            unreviewed.join("\n")
        );
    }
    // It approves only when every part does and nothing went unreviewed. There is no third
    // verdict to post, and the draft can be edited before posting.
    let verdict = if !unreviewed.is_empty()
        || drafts
            .iter()
            .any(|(_, _, d)| d.verdict == Verdict::RequestChanges)
    {
        Verdict::RequestChanges
    } else {
        Verdict::Approve
    };
    let mut comments = Vec::new();
    for (i, part, draft) in drafts {
        let _ = write!(
            summary,
            "\n### Part {} of {count}: {}, {}\n\n{}\n",
            i + 1,
            files(part.paths.len()),
            span(&part.paths),
            draft.summary.trim()
        );
        comments.extend(draft.comments);
    }
    let mut draft = ReviewDraft {
        verdict,
        summary: summary.trim_end().to_string(),
        comments,
    };
    let max = max_comments.max(1);
    let overflow = crate::cap_comments(&mut draft, max);
    if !overflow.is_empty() {
        draft.summary = format!(
            "{}\n\nMore comments (over the limit of {max} inline comments):\n{}",
            draft.summary,
            overflow.join("\n")
        );
    }
    ReviewOutcome::Drafted(draft)
}

#[cfg(test)]
mod tests {
    use vett_core::review::{DraftComment, Severity, Side, TooLarge};

    use super::*;

    fn file(path: &str, lines: usize) -> String {
        let mut s = format!(
            "diff --git a/{path} b/{path}\nindex 1..2 100644\n--- a/{path}\n+++ b/{path}\n\
             @@ -0,0 +1,{lines} @@\n"
        );
        for _ in 0..lines {
            s.push_str("+x\n");
        }
        s
    }

    #[test]
    fn sections_follow_the_file_headers_and_name_each_file() {
        let diff = format!(
            "{}{}diff --git a/old.rs b/new.rs\nsimilarity index 100%\nrename from old.rs\n\
             rename to new.rs\ndiff --git a/gone b/gone\ndeleted file mode 100644\n\
             --- a/gone\n+++ /dev/null\n@@ -1 +0,0 @@\n-diff --git a/fake b/fake\n\
             diff --git a/i.png b/i.png\nBinary files a/i.png and b/i.png differ\n",
            file("a/x.rs", 2),
            file("b.rs", 1)
        );
        let s = sections(&diff);
        let paths: Vec<&str> = s.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(paths, ["a/x.rs", "b.rs", "new.rs", "gone", "i.png"]);
        assert_eq!(s.iter().map(|s| s.text).collect::<String>(), diff);
        assert!(s[3].text.ends_with("-diff --git a/fake b/fake\n"));
    }

    #[test]
    fn parts_keep_files_in_order_evened_out_under_the_limit() {
        // Five files of about 100 bytes: one part of 250 takes two each, three parts in
        // all; evened out to ceil(500/3)=167, still three parts.
        let files: Vec<String> = (0..5).map(|i| file(&format!("f{i}"), 10)).collect();
        let size = files[0].len();
        let diff: String = files.concat();
        let plan = plan(&diff, size * 2 + size / 2);
        let got: Vec<Vec<&str>> = plan
            .parts
            .iter()
            .map(|p| p.paths.iter().map(String::as_str).collect())
            .collect();
        assert_eq!(got, vec![vec!["f0", "f1"], vec!["f2", "f3"], vec!["f4"]]);
        assert_eq!(plan.parts[0].diff, files[..2].concat());
        assert_eq!(plan.skipped, vec![]);

        // Greedy 4+4+1 at a limit of 4 files evens out to 3+3+3.
        let files: Vec<String> = (0..9).map(|i| file(&format!("g{i}"), 10)).collect();
        let plan = super::plan(&files.concat(), files[0].len() * 4);
        let sizes: Vec<usize> = plan.parts.iter().map(|p| p.paths.len()).collect();
        assert_eq!(sizes, [3, 3, 3]);
    }

    #[test]
    fn a_file_over_the_limit_alone_is_skipped() {
        let small = file("small", 1);
        let big = file("big", 100);
        let plan = plan(&format!("{small}{big}"), big.len() - 1);
        assert_eq!(plan.parts.len(), 1);
        assert_eq!(plan.parts[0].paths, ["small"]);
        assert_eq!(plan.skipped, vec![("big".to_string(), big.len())]);
    }

    fn part(paths: &[&str], bytes: usize) -> Part {
        Part {
            diff: "x".repeat(bytes),
            paths: paths.iter().map(|p| (*p).to_string()).collect(),
        }
    }

    fn comment(path: &str, severity: Severity) -> DraftComment {
        DraftComment {
            path: path.into(),
            line: 1,
            side: Side::Right,
            body: format!("{severity} in {path}"),
            severity,
            included: true,
        }
    }

    fn drafted(verdict: Verdict, summary: &str, comments: Vec<DraftComment>) -> ReviewOutcome {
        ReviewOutcome::Drafted(ReviewDraft {
            verdict,
            summary: summary.into(),
            comments,
        })
    }

    #[test]
    fn drafts_join_into_one_that_requests_changes_if_any_part_does() {
        let parts = [
            part(&["a/1.rs", "a/2.rs"], 3 << 20),
            part(&["b.rs"], 2 << 20),
        ];
        let out = merge(
            &parts,
            vec![
                drafted(
                    Verdict::Approve,
                    "A looks fine.",
                    vec![comment("a/1.rs", Severity::Nit)],
                ),
                drafted(
                    Verdict::RequestChanges,
                    "B breaks.\n",
                    vec![comment("b.rs", Severity::Blocker)],
                ),
            ],
            &[],
            8 << 20,
            30,
        );
        let ReviewOutcome::Drafted(d) = out else {
            panic!("{out:?}")
        };
        assert_eq!(d.verdict, Verdict::RequestChanges);
        assert_eq!(
            d.summary,
            "This pull request was reviewed by 2 agents side by side, each a part of its files \
             (5 MiB of diff in all).\n\
             \n### Part 1 of 2: 2 files, `a/1.rs` \u{2026} `a/2.rs`\n\nA looks fine.\n\
             \n### Part 2 of 2: 1 file, `b.rs`\n\nB breaks."
        );
        let paths: Vec<&str> = d.comments.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(paths, ["a/1.rs", "b.rs"]);
        assert!(d.validate().is_ok());
    }

    #[test]
    fn what_no_agent_reviewed_is_said_first_and_comments_are_capped() {
        let parts = [
            part(&["a.rs"], 10),
            part(&["b`\u{200b}.rs"], 10),
            part(&["c.rs"], 10),
        ];
        let out = merge(
            &parts,
            vec![
                drafted(
                    Verdict::Approve,
                    "A.",
                    vec![
                        comment("a.rs", Severity::Nit),
                        comment("a.rs", Severity::Major),
                    ],
                ),
                ReviewOutcome::Failed("claude exited with status 1\nmore".into()),
                ReviewOutcome::TooLarge(TooLarge {
                    diff_bytes: 9 << 20,
                    limit_bytes: 8 << 20,
                    agents: 2,
                }),
            ],
            &[("huge.json".into(), 9 << 20)],
            8 << 20,
            1,
        );
        let ReviewOutcome::Drafted(d) = out else {
            panic!("{out:?}")
        };
        // What nobody reviewed cannot be approved.
        assert_eq!(d.verdict, Verdict::RequestChanges);
        assert!(
            d.summary.contains("so this is not an approval"),
            "{}",
            d.summary
        );
        assert!(
            d.summary.contains(
                "**Not everything was reviewed**, so this is not an approval. No agent reviewed:\n\
                 - part 2 of 3 (1 file), `b??.rs`: claude exited with status 1\n\
                 - part 3 of 3 (1 file): the diff is 9 MiB"
            ),
            "{}",
            d.summary
        );
        assert!(
            d.summary.contains(
                "- `huge.json`: its diff alone is 9 MiB, more than one agent reviews (8 MiB)"
            ),
            "{}",
            d.summary
        );
        assert_eq!(d.comments.len(), 1);
        assert_eq!(d.comments[0].severity, Severity::Major);
        assert!(
            d.summary
                .ends_with("More comments (over the limit of 1 inline comments):\n- [nit] a.rs:1 \u{2014} nit in a.rs"),
            "{}",
            d.summary
        );
        assert!(d.validate().is_ok());
    }

    #[test]
    fn a_cancelled_part_cancels_and_no_draft_fails() {
        let parts = [part(&["a"], 1), part(&["b"], 1)];
        let cancelled = merge(
            &parts,
            vec![
                drafted(Verdict::Approve, "ok", vec![]),
                ReviewOutcome::Cancelled,
            ],
            &[],
            8,
            30,
        );
        assert_eq!(cancelled, ReviewOutcome::Cancelled);
        let failed = merge(
            &parts,
            vec![
                ReviewOutcome::Failed("x".into()),
                ReviewOutcome::Failed("y".into()),
            ],
            &[],
            8,
            30,
        );
        let ReviewOutcome::Failed(reason) = failed else {
            panic!("{failed:?}")
        };
        assert!(
            reason.starts_with("no part of the review produced a draft:\n- part 1 of 2"),
            "{reason}"
        );
    }

    #[test]
    fn the_part_prompt_names_no_file() {
        let p = part_prompt(PartNote {
            index: 2,
            count: 3,
            files: 40,
        });
        assert!(p.contains("You review part 2 of 3: the 40 files"), "{p}");
    }
}
