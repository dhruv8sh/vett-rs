//! GitHub Actions: workflow runs, their jobs, and the readable end of a job's log.

use serde::{Deserialize, Serialize};

use crate::Timestamp;
use crate::project::RepoSlug;
use crate::review::hidden_marks;

/// Whether a run, job or step that ended with `conclusion` failed. A cancelled one did not.
pub fn is_failure(conclusion: Option<&str>) -> bool {
    matches!(
        conclusion,
        Some("failure" | "timed_out" | "startup_failure")
    )
}

fn took_ms(from: Option<Timestamp>, to: Option<Timestamp>) -> Option<u64> {
    u64::try_from(to?.as_millisecond() - from?.as_millisecond()).ok()
}

/// A run of a workflow, as of its latest attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowRun {
    pub repo: RepoSlug,
    pub id: u64,
    /// The workflow's name.
    pub workflow: String,
    /// The pull request's title, the commit's first line, or what the workflow sets.
    pub title: String,
    /// `None` when GitHub names none.
    pub branch: Option<String>,
    /// What started it: `push`, `pull_request`, `schedule`, ...
    pub event: String,
    pub head_sha: String,
    /// GitHub's word: `queued`, `in_progress`, `completed`, `waiting`, ...
    pub status: String,
    /// GitHub's word once completed: `success`, `failure`, `cancelled`, `timed_out`, ...
    pub conclusion: Option<String>,
    pub attempt: u32,
    /// The open pull request of this repository that it ran for.
    pub pr: Option<u64>,
    pub url: String,
    pub created_at: Timestamp,
    /// When the latest attempt started.
    pub started_at: Timestamp,
    pub updated_at: Timestamp,
}

impl WorkflowRun {
    pub fn failed(&self) -> bool {
        is_failure(self.conclusion.as_deref())
    }

    /// How long the latest attempt took; `None` until it completes.
    pub fn duration_ms(&self) -> Option<u64> {
        took_ms(
            Some(self.started_at),
            (self.status == "completed").then_some(self.updated_at),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobStep {
    pub number: u32,
    pub name: String,
    pub status: String,
    pub conclusion: Option<String>,
}

/// One job of a run. `status` and `conclusion` are as in [`WorkflowRun`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: u64,
    pub name: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub started_at: Option<Timestamp>,
    pub completed_at: Option<Timestamp>,
    pub url: String,
    pub steps: Vec<JobStep>,
}

impl Job {
    pub fn failed(&self) -> bool {
        is_failure(self.conclusion.as_deref())
    }

    pub fn duration_ms(&self) -> Option<u64> {
        took_ms(self.started_at, self.completed_at)
    }
}

/// A log as fetched: untrusted, and only its end when `cut`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawLog {
    pub text: String,
    /// The start is missing, so the first line may be half of one.
    pub cut: bool,
}

/// The end of a log, as plain lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEnd {
    pub text: String,
    /// Earlier lines were left out.
    pub truncated: bool,
}

/// The longest line kept, in characters.
const MAX_LINE: usize = 1000;

/// `text` without terminal escape sequences and hidden characters (see
/// [`crate::review::is_hidden_char`]). Newlines stay; a tab becomes spaces, and a carriage
/// return a new line, so that nothing is written over.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text.chars().peekable();
    while let Some(c) = rest.next() {
        // What follows ESC, or the 8-bit control that stands for ESC and it.
        let kind = match c {
            '\u{1b}' => match rest.next_if(|c| ('\u{20}'..='\u{7e}').contains(c)) {
                Some(kind) => kind,
                None => continue,
            },
            '\u{9b}' => '[',
            '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}' => ']',
            '\r' => {
                if rest.peek() != Some(&'\n') {
                    out.push('\n');
                }
                continue;
            }
            '\t' => {
                out.push_str("    ");
                continue;
            }
            c => {
                out.push(c);
                continue;
            }
        };
        match kind {
            // CSI: parameters, then one final character.
            '[' => {
                while rest
                    .next_if(|c| ('\u{20}'..='\u{3f}').contains(c))
                    .is_some()
                {}
                rest.next_if(|c| ('\u{40}'..='\u{7e}').contains(c));
            }
            // OSC, DCS, SOS, PM, APC: text up to BEL or ST. One left open ends with its line,
            // so that it cannot hide the rest of the log.
            ']' | 'P' | 'X' | '^' | '_' => loop {
                match rest.peek() {
                    None | Some('\n' | '\r') => break,
                    Some('\u{7}' | '\u{9c}') => {
                        rest.next();
                        break;
                    }
                    Some('\u{1b}') => {
                        rest.next();
                        rest.next_if_eq(&'\\');
                        break;
                    }
                    Some(_) => {
                        rest.next();
                    }
                }
            },
            // Intermediates, then one final character.
            '\u{20}'..='\u{2f}' => {
                while rest
                    .next_if(|c| ('\u{20}'..='\u{2f}').contains(c))
                    .is_some()
                {}
                rest.next_if(|c| ('\u{30}'..='\u{7e}').contains(c));
            }
            _ => {}
        }
    }
    hidden_marks(&out)
        .filter(|(_, hidden)| !hidden)
        .map(|(c, _)| c)
        .collect()
}

/// [`plain`] text on one line: names and titles.
pub fn plain_line(text: &str) -> String {
    plain(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A line of an Actions log without the time it starts with.
fn without_time(line: &str) -> &str {
    match line.split_once(' ') {
        Some((time, rest)) if time.ends_with('Z') && time.parse::<Timestamp>().is_ok() => rest,
        None if line.ends_with('Z') && line.parse::<Timestamp>().is_ok() => "",
        _ => line,
    }
}

const ERROR: &str = "##[error]";

/// The runner's own markers as words. `None`: a line that only marks something.
fn without_marker(line: &str) -> Option<String> {
    if line.starts_with("##[endgroup]") {
        return None;
    }
    for (marker, word) in [
        (ERROR, "error: "),
        ("##[warning]", "warning: "),
        ("##[group]", ""),
        ("[command]", "$ "),
    ] {
        if let Some(rest) = line.strip_prefix(marker) {
            return Some(format!("{word}{rest}"));
        }
    }
    Some(line.to_owned())
}

fn shorter(line: String) -> String {
    match line.char_indices().nth(MAX_LINE) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line,
    }
}

/// The readable end of a failing job's log, in at most `max` bytes of whole lines: [`plain`]
/// text without the runner's timestamps. It ends at the last error the runner reported, when
/// there is one: what follows are the job's later steps and its cleanup.
pub fn log_end(raw: &RawLog, max: usize) -> LogEnd {
    let text = plain(&raw.text);
    let mut lines: Vec<&str> = text
        .split('\n')
        .skip(usize::from(raw.cut))
        .map(without_time)
        .collect();
    if let Some(last) = lines.iter().rposition(|l| l.starts_with(ERROR)) {
        lines.truncate(last + 1);
    }
    let mut kept = Vec::new();
    let mut size = 0;
    let mut truncated = raw.cut;
    for line in lines.iter().rev() {
        let Some(line) = without_marker(line.trim_end()) else {
            continue;
        };
        if kept.is_empty() && line.is_empty() {
            continue;
        }
        let line = shorter(line);
        size += line.len() + 1;
        if size > max {
            truncated = true;
            break;
        }
        kept.push(line);
    }
    kept.reverse();
    LogEnd {
        text: kept.join("\n"),
        truncated,
    }
}

/// `log` again, in at most `max` bytes of whole lines.
pub fn shorten(log: &LogEnd, max: usize) -> LogEnd {
    if log.text.len() <= max {
        return log.clone();
    }
    // A cut at a line's end keeps that line: look from the character before.
    let mut from = log.text.len() - max;
    while !log.text.is_char_boundary(from) {
        from += 1;
    }
    let text = if log.text[..from].ends_with('\n') {
        &log.text[from..]
    } else {
        log.text[from..].split_once('\n').map_or("", |(_, t)| t)
    };
    LogEnd {
        text: text.to_owned(),
        truncated: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(text: &str) -> RawLog {
        RawLog {
            text: text.into(),
            cut: false,
        }
    }

    #[test]
    fn escape_sequences_and_hidden_characters_go() {
        assert_eq!(plain("\u{1b}[1m\u{1b}[31merror\u{1b}[0m: x"), "error: x");
        assert_eq!(plain("\u{9b}31mred"), "red");
        assert_eq!(
            plain("\u{1b}]8;;https://evil\u{7}link\u{1b}]8;;\u{1b}\\!"),
            "link!"
        );
        assert_eq!(plain("\u{1b}]0;title\nnext"), "\nnext", "an open one ends");
        assert_eq!(plain("\u{1b}(Bx\u{1b}7y\u{1b}"), "xy");
        assert_eq!(plain("a\u{202e}b\u{200b}c\u{7}\u{8}d"), "abcd");
        assert_eq!(plain("10%\r20%\r\nok\tx"), "10%\n20%\nok    x");
        assert_eq!(plain("é 日本語 ♻\u{fe0f}"), "é 日本語 ♻\u{fe0f}");
        assert_eq!(plain_line(" a\n\u{1b}[2Jb\t c "), "a b c");
    }

    #[test]
    fn the_end_of_a_log_is_its_last_error() {
        let log = raw("\u{feff}2026-12-17T09:51:00.7278257Z ##[group]Run make\n\
             2026-12-17T09:51:00.7278257Z \u{1b}[36mmake\u{1b}[0m\n\
             2026-12-17T09:51:00.7278257Z ##[endgroup]\n\
             2026-12-17T09:51:01.0Z [command]/usr/bin/make\n\
             2026-12-17T09:51:01.0Z\n\
             2026-12-17T09:51:01.0Z no rule\n\
             2026-12-17T09:51:01.0Z ##[error]Process completed with exit code 2.\n\
             2026-12-17T09:51:02.0Z Post job cleanup.\n");
        let end = log_end(&log, 1000);
        assert_eq!(
            end.text,
            "Run make\nmake\n$ /usr/bin/make\n\nno rule\nerror: Process completed with exit code 2."
        );
        assert!(!end.truncated);
        assert_eq!(log_end(&raw("a\nb\n\n"), 100).text, "a\nb");
    }

    #[test]
    fn a_long_log_keeps_whole_lines_of_its_end() {
        let long: Vec<String> = (0..1000).map(|i| format!("line {i}")).collect();
        let end = log_end(&raw(&long.join("\n")), 20);
        assert_eq!(end.text, "line 998\nline 999");
        assert!(end.truncated);
        let cut = RawLog {
            text: "alf a line\nwhole".into(),
            cut: true,
        };
        let end = log_end(&cut, 100);
        assert_eq!((end.text.as_str(), end.truncated), ("whole", true));
        let wide = log_end(&raw(&"é".repeat(5000)), 100_000);
        assert_eq!(wide.text.chars().count(), MAX_LINE + 1);
    }

    #[test]
    fn shortening_keeps_whole_lines() {
        let log = LogEnd {
            text: "one\ntwé\nthree".into(),
            truncated: false,
        };
        assert_eq!(shorten(&log, 100), log);
        for (max, text) in [(5, "three"), (6, "three"), (8, "three"), (10, "twé\nthree")] {
            let short = shorten(&log, max);
            assert_eq!(
                (short.text.as_str(), short.truncated),
                (text, true),
                "{max}"
            );
        }
        assert_eq!(shorten(&log, 4).text, "");
    }
}
