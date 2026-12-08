//! Writing pull requests and issues: what an agent is given to draft one, and how its draft
//! (or the user's) is checked before anything is sent to the forge. Pure: the service
//! ([`crate::services::authoring`]) gathers the inputs through the ports.

use serde::{Deserialize, Serialize};

use crate::base::{IssueContext, one_line};
use crate::error::{CoreError, CoreResult};
use crate::project::RepoSlug;
use crate::review::{ReviewRun, hidden_marks};

/// The diff handed to the agent is cut to this many bytes.
pub const MAX_DIFF_BYTES: usize = 60_000;
/// At most this many commit messages go to the agent.
pub const MAX_COMMITS: usize = 50;
/// The longest title kept, in characters.
pub const MAX_TITLE: usize = 256;
/// The longest body kept, in characters (GitHub's limit is 65 536).
pub const MAX_BODY: usize = 60_000;
/// Repository templates larger than this are skipped.
pub const MAX_TEMPLATE_BYTES: usize = 32 * 1024;
/// At most this many issue templates go to the agent.
pub const MAX_ISSUE_TEMPLATES: usize = 10;

/// The pull request template files, most preferred first (GitHub's own order). Matched
/// case-insensitively; a file in [`PR_TEMPLATE_DIR`] comes after all of them.
pub const PR_TEMPLATE_PATHS: [&str; 3] = [
    ".github/pull_request_template.md",
    "pull_request_template.md",
    "docs/pull_request_template.md",
];
/// A directory of several pull request templates; the first `.md` (by name) is used.
pub const PR_TEMPLATE_DIR: &str = ".github/PULL_REQUEST_TEMPLATE";
/// The issue templates (`*.md`; the YAML forms are not supported).
pub const ISSUE_TEMPLATE_DIR: &str = ".github/ISSUE_TEMPLATE";

/// A title and a body, as an agent wrote them or as they will be sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    pub title: String,
    pub body: String,
}

/// A file of the repository read at some commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoFile {
    /// Relative to the repository root, `/`-separated, as git names it.
    pub path: String,
    pub content: String,
}

/// A task's branch compared with its base.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comparison {
    /// The commit the base resolved to.
    pub base_rev: String,
    /// Commits on the branch that the base does not have.
    pub ahead: u32,
    /// `git diff --stat` of the merge base against the branch.
    pub stat: String,
    /// The diff, cut to the size asked for.
    pub diff: String,
    pub diff_truncated: bool,
    /// The messages of the commits ahead, oldest first, at most [`MAX_COMMITS`].
    pub commits: Vec<String>,
}

/// Everything an agent sees when it writes a pull request. All of it is untrusted data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrContext {
    pub repo: RepoSlug,
    pub base: String,
    pub head: String,
    pub stat: String,
    pub diff: String,
    pub diff_truncated: bool,
    pub commits: Vec<String>,
    /// The issue the task is for, when its name starts with the issue's number.
    pub issue: Option<IssueContext>,
    /// The repository's pull request template, from the base commit.
    pub template: Option<RepoFile>,
}

/// Everything an agent sees when it writes an issue. All of it is untrusted data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueBrief {
    pub repo: RepoSlug,
    /// The user's rough description (or a review finding).
    pub description: String,
    /// Where the description comes from, e.g. a review comment's pull request and line.
    pub source: Option<String>,
    pub milestone: Option<String>,
    /// The repository's issue templates (Markdown ones).
    pub templates: Vec<RepoFile>,
}

/// What a draft is asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)] // one per draft, moved once
pub enum DraftRequest {
    PullRequest(PrContext),
    Issue(IssueBrief),
}

impl DraftRequest {
    /// `pull request` or `issue`.
    pub fn what(&self) -> &'static str {
        match self {
            Self::PullRequest(_) => "pull request",
            Self::Issue(_) => "issue",
        }
    }
}

/// The issue a task is for: the number its name (or slug) starts with, followed by `-`,
/// e.g. `42-fix-login`.
pub fn linked_issue(name: &str) -> Option<u64> {
    let digits: String = name.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() || !name[digits.len()..].starts_with('-') {
        return None;
    }
    digits.parse().ok().filter(|n| *n > 0)
}

/// The pull request template to use among `files` (read from the base commit): the first
/// of [`PR_TEMPLATE_PATHS`] that exists (case-insensitively), else the first `.md` of
/// [`PR_TEMPLATE_DIR`] by path. Empty files do not count.
pub fn pick_pr_template(files: &[RepoFile]) -> Option<RepoFile> {
    let usable = |f: &&RepoFile| !f.content.trim().is_empty();
    for wanted in PR_TEMPLATE_PATHS {
        if let Some(f) = files
            .iter()
            .filter(usable)
            .find(|f| f.path.eq_ignore_ascii_case(wanted))
        {
            return Some(f.clone());
        }
    }
    let dir = format!("{}/", PR_TEMPLATE_DIR.to_ascii_lowercase());
    let mut in_dir: Vec<&RepoFile> = files
        .iter()
        .filter(usable)
        .filter(|f| {
            let lower = f.path.to_ascii_lowercase();
            lower.starts_with(&dir) && is_md(&lower) && !lower[dir.len()..].contains('/')
        })
        .collect();
    in_dir.sort_by(|a, b| a.path.cmp(&b.path));
    in_dir.first().map(|f| (*f).clone())
}

fn is_md(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("md"))
}

/// The issue templates among `files`: `.md` files directly in [`ISSUE_TEMPLATE_DIR`],
/// sorted by path, at most [`MAX_ISSUE_TEMPLATES`].
pub fn issue_templates(files: &[RepoFile]) -> Vec<RepoFile> {
    let dir = format!("{}/", ISSUE_TEMPLATE_DIR.to_ascii_lowercase());
    let mut out: Vec<RepoFile> = files
        .iter()
        .filter(|f| {
            let lower = f.path.to_ascii_lowercase();
            lower.starts_with(&dir) && is_md(&lower) && !lower[dir.len()..].contains('/')
        })
        .filter(|f| !f.content.trim().is_empty())
        .cloned()
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out.truncate(MAX_ISSUE_TEMPLATES);
    out
}

/// `text` cut to at most `max` bytes on a character boundary, and whether it was cut.
pub fn cap_bytes(text: &str, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text.to_string(), false);
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}

/// Multi-line text without hidden characters: `\r\n` becomes `\n`, other hidden characters
/// go, trailing whitespace of the whole text goes.
pub fn clean_text(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let cleaned: String = hidden_marks(&text)
        .filter_map(|(c, hidden)| (!hidden).then_some(c))
        .collect();
    cleaned.trim_end().to_string()
}

fn cut_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

fn invalid(message: impl Into<String>, hint: Option<&str>) -> CoreError {
    CoreError::Invalid {
        message: message.into(),
        hint: hint.map(str::to_string),
    }
}

/// A title as it will be sent: one clean line of at most [`MAX_TITLE`] characters.
/// `Invalid` when nothing is left.
pub fn clean_title(title: &str) -> CoreResult<String> {
    let title = one_line(title, MAX_TITLE);
    if title.is_empty() {
        return Err(invalid("the title is empty", Some("give it a title")));
    }
    Ok(title)
}

/// A body as it will be sent: clean, at most [`MAX_BODY`] characters.
pub fn clean_body(body: &str) -> String {
    cut_chars(clean_text(body).trim_start_matches('\n'), MAX_BODY)
}

/// Whether `body` already closes issue `number` (`closes #N`, `fixes #N`, `resolves #N`
/// and their other forms, any case).
pub fn closes(body: &str, number: u64) -> bool {
    let lower = body.to_lowercase();
    let wanted = format!("#{number}");
    [
        "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
    ]
    .iter()
    .any(|kw| {
        lower
            .match_indices(&format!("{kw} {wanted}"))
            .any(|(i, m)| {
                let before_ok = i == 0 || !lower[..i].ends_with(|c: char| c.is_alphanumeric());
                let after = &lower[i + m.len()..];
                before_ok && !after.starts_with(|c: char| c.is_ascii_digit())
            })
    })
}

/// An agent's draft made safe to show and send: a clean one-line title, a clean body, and,
/// for a pull request that closes an issue, `Closes #N` at the end unless it already says
/// so. `Invalid` when the title is empty.
pub fn clean_draft(raw: &Draft, closes_issue: Option<u64>) -> CoreResult<Draft> {
    let title = clean_title(&raw.title).map_err(|_| {
        invalid(
            "the agent wrote no title",
            Some("try again, or pass --title"),
        )
    })?;
    let body = close_issue(clean_body(&raw.body), closes_issue);
    Ok(Draft { title, body })
}

/// `body` ending with `Closes #N` for `closes_issue`, unless it already says so.
pub fn close_issue(mut body: String, closes_issue: Option<u64>) -> String {
    if let Some(n) = closes_issue
        && !closes(&body, n)
    {
        if !body.is_empty() {
            body.push_str("\n\n");
        }
        body.push_str("Closes #");
        body.push_str(&n.to_string());
    }
    body
}

/// A review comment turned into an issue's rough description and its source line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// `path:line`.
    pub location: String,
    pub description: String,
    /// `From the review of <PR url>, at path:line`.
    pub source: String,
}

/// Comment `index` (0-based) of `run`'s draft as an issue's starting point. `NotFound` when
/// the run has no draft or no such comment.
pub fn review_finding(run: &ReviewRun, index: usize) -> CoreResult<Finding> {
    let comment = run
        .draft
        .as_ref()
        .and_then(|d| d.comments.get(index))
        .ok_or_else(|| CoreError::NotFound {
            what: format!("comment {} of review {}", index + 1, run.id),
        })?;
    let location = format!("{}:{}", comment.path, comment.line);
    Ok(Finding {
        description: clean_text(&comment.body),
        source: format!("From the review of {}, at {location}", run.url),
        location,
    })
}

/// The body a finding's issue starts from without an agent: the comment, then where it was
/// found.
pub fn finding_body(finding: &Finding) -> String {
    format!("{}\n\n{}", finding.description, finding.source)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(path: &str, content: &str) -> RepoFile {
        RepoFile {
            path: path.into(),
            content: content.into(),
        }
    }

    #[test]
    fn a_linked_issue_is_the_leading_number_before_a_dash() {
        assert_eq!(linked_issue("42-fix-login"), Some(42));
        assert_eq!(linked_issue("7-x"), Some(7));
        for name in ["fix-42", "42", "42fix", "0-x", "-1-x", "", "x-1"] {
            assert_eq!(linked_issue(name), None, "{name}");
        }
    }

    #[test]
    fn the_pr_template_follows_githubs_precedence() {
        let files = vec![
            f(".github/PULL_REQUEST_TEMPLATE/b.md", "dir b"),
            f(".github/PULL_REQUEST_TEMPLATE/a.md", "dir a"),
            f("docs/pull_request_template.md", "docs"),
            f("PULL_REQUEST_TEMPLATE.md", "root"),
        ];
        assert_eq!(pick_pr_template(&files).unwrap().content, "root");
        let mut more = files.clone();
        more.push(f(".github/pull_request_template.md", "github"));
        assert_eq!(pick_pr_template(&more).unwrap().content, "github");
        assert_eq!(pick_pr_template(&files[..3]).unwrap().content, "docs");
        assert_eq!(pick_pr_template(&files[..2]).unwrap().content, "dir a");
        // Empty files and files deeper in the directory do not count.
        let odd = vec![
            f(".github/pull_request_template.md", " \n"),
            f(".github/PULL_REQUEST_TEMPLATE/x/y.md", "deep"),
            f(".github/PULL_REQUEST_TEMPLATE/a.txt", "txt"),
        ];
        assert_eq!(pick_pr_template(&odd), None);
    }

    #[test]
    fn issue_templates_are_the_markdown_files_of_the_directory() {
        let files = vec![
            f(".github/ISSUE_TEMPLATE/feature.md", "feature"),
            f(".github/ISSUE_TEMPLATE/bug.md", "bug"),
            f(".github/ISSUE_TEMPLATE/config.yml", "yml"),
            f(".github/ISSUE_TEMPLATE/empty.md", ""),
        ];
        let t = issue_templates(&files);
        let paths: Vec<&str> = t.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                ".github/ISSUE_TEMPLATE/bug.md",
                ".github/ISSUE_TEMPLATE/feature.md"
            ]
        );
    }

    #[test]
    fn a_draft_is_cleaned_and_closes_its_issue_once() {
        let d = clean_draft(
            &Draft {
                title: "Fix\u{202e} the\nlogin \u{1b}[31m".into(),
                body: "\r\nBody\u{200b} text\r\n\r\n".into(),
            },
            Some(42),
        )
        .unwrap();
        assert_eq!(d.title, "Fix the login [31m");
        assert_eq!(d.body, "Body text\n\nCloses #42");
        let d = clean_draft(
            &Draft {
                title: "t".into(),
                body: "This fixes #42.".into(),
            },
            Some(42),
        )
        .unwrap();
        assert_eq!(d.body, "This fixes #42.");
        let d = clean_draft(
            &Draft {
                title: "t".into(),
                body: "Fixes #421".into(),
            },
            Some(42),
        )
        .unwrap();
        assert!(d.body.ends_with("Closes #42"), "{}", d.body);
        let d = clean_draft(
            &Draft {
                title: "t".into(),
                body: String::new(),
            },
            Some(3),
        )
        .unwrap();
        assert_eq!(d.body, "Closes #3");
        assert!(
            clean_draft(
                &Draft {
                    title: " \u{200b}\n".into(),
                    body: "b".into()
                },
                None
            )
            .is_err()
        );
    }

    #[test]
    fn long_titles_and_bodies_are_cut() {
        let d = clean_draft(
            &Draft {
                title: "x".repeat(MAX_TITLE * 2),
                body: "y".repeat(MAX_BODY * 2),
            },
            None,
        )
        .unwrap();
        assert_eq!(d.title.chars().count(), MAX_TITLE);
        assert_eq!(d.body.chars().count(), MAX_BODY);
    }

    #[test]
    fn cap_bytes_cuts_on_a_char_boundary() {
        assert_eq!(cap_bytes("héllo", 2), ("h".to_string(), true));
        assert_eq!(cap_bytes("abc", 3), ("abc".to_string(), false));
    }
}
