//! Reads the `JUnit` XML nextest writes (its `reporter/aggregator/junit.rs` and the
//! `quick-junit` crate):
//!
//! - one `<testsuite>` per test binary, one `<testcase name classname time>` per test, where
//!   `classname` is the binary's id: `crate`, `crate::it` or `crate::bin/x`;
//! - a test that failed has `<failure>` or `<error>` (`type`, `message`, the panic as text),
//!   its output in `<system-out>` and `<system-err>`, and a `<rerunFailure>` or
//!   `<rerunError>` per retry;
//! - a flaky test passed in the end: a `<flakyFailure>` or `<flakyError>` per failed attempt,
//!   each with that attempt's text and output, and no `<failure>` (unless flaky tests are
//!   set to fail).
//!
//! What was read before a cut or malformed place is kept.

use jiff::{SignedDuration, Timestamp};
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion, escape};

/// One failed attempt at a test.
#[derive(Debug, Default, Clone, PartialEq)]
pub(super) struct Attempt {
    /// Such as `test failure with exit code 101`.
    pub(super) kind: String,
    pub(super) message: String,
    /// What nextest took from the output: the panic, usually.
    pub(super) text: String,
    pub(super) out: String,
    pub(super) err: String,
}

/// One `<testcase>`.
#[derive(Debug, Default, Clone, PartialEq)]
pub(super) struct Case {
    pub(super) name: String,
    /// The test binary's id.
    pub(super) binary: String,
    pub(super) millis: Option<u64>,
    pub(super) failed: Option<Attempt>,
    /// The first failed attempt of a test that then passed.
    pub(super) flaky: Option<Attempt>,
    /// Attempts beside the one that counted.
    pub(super) retries: u32,
    skipped: bool,
    out: String,
    err: String,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Junit {
    /// The tests that ran.
    pub(super) cases: Vec<Case>,
    /// When the run ended: about when the report was written.
    pub(super) written: Option<Timestamp>,
    /// Whether the report was read to its end; else why not.
    pub(super) problem: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tag {
    Case,
    /// `<failure>` and `<error>`.
    Failure,
    /// The first `<flakyFailure>` or `<flakyError>`.
    Flaky,
    Out,
    Err,
    Other,
}

fn attribute(e: &BytesStart<'_>, name: &str) -> Option<String> {
    let a = e.try_get_attribute(name).ok()??;
    let value = a.normalized_value(XmlVersion::Explicit1_0).ok()?;
    Some(value.into_owned())
}

/// `time="1.234"`, seconds, as a duration no longer than a year.
fn seconds(e: &BytesStart<'_>) -> Option<SignedDuration> {
    let secs: f64 = attribute(e, "time")?.trim().parse().ok()?;
    (0.0..=31_536_000.0)
        .contains(&secs)
        .then(|| SignedDuration::from_secs_f64(secs))
}

fn attempt(e: &BytesStart<'_>) -> Attempt {
    Attempt {
        kind: attribute(e, "type").unwrap_or_default(),
        message: attribute(e, "message").unwrap_or_default(),
        ..Attempt::default()
    }
}

#[derive(Default)]
struct Parser {
    open: Vec<Tag>,
    case: Option<Case>,
    out: Junit,
}

impl Parser {
    fn start(&mut self, e: &BytesStart<'_>) {
        let parent = self.open.last().copied();
        let name = e.name();
        let name = name.as_ref();
        if name == b"testsuites" {
            self.out.written = attribute(e, "timestamp")
                .and_then(|t| t.parse::<Timestamp>().ok())
                .and_then(|t| t.checked_add(seconds(e).unwrap_or_default()).ok());
        }
        let tag = match (name, self.case.as_mut()) {
            (b"testcase", None) => {
                self.case = Some(Case {
                    name: attribute(e, "name").unwrap_or_default(),
                    binary: attribute(e, "classname").unwrap_or_default(),
                    millis: seconds(e).and_then(|d| u64::try_from(d.as_millis()).ok()),
                    ..Case::default()
                });
                Tag::Case
            }
            (b"failure" | b"error", Some(case)) if parent == Some(Tag::Case) => {
                case.failed = Some(attempt(e));
                Tag::Failure
            }
            (b"flakyFailure" | b"flakyError", Some(case)) if parent == Some(Tag::Case) => {
                case.retries += 1;
                if case.flaky.is_none() {
                    case.flaky = Some(attempt(e));
                    Tag::Flaky
                } else {
                    Tag::Other
                }
            }
            (b"rerunFailure" | b"rerunError", Some(case)) if parent == Some(Tag::Case) => {
                case.retries += 1;
                Tag::Other
            }
            (b"skipped", Some(case)) => {
                case.skipped = true;
                Tag::Other
            }
            (b"system-out", Some(_)) => Tag::Out,
            (b"system-err", Some(_)) => Tag::Err,
            _ => Tag::Other,
        };
        self.open.push(tag);
    }

    fn end(&mut self) {
        if self.open.pop() != Some(Tag::Case) {
            return;
        }
        let Some(mut case) = self.case.take() else {
            return;
        };
        if case.skipped {
            return;
        }
        let (out, err) = (std::mem::take(&mut case.out), std::mem::take(&mut case.err));
        // A test's own output is that of the attempt that counted.
        if let Some(failed) = &mut case.failed {
            (failed.out, failed.err) = (out, err);
        }
        self.out.cases.push(case);
    }

    /// Where text goes here, if it is of use.
    fn sink(&mut self) -> Option<&mut String> {
        let case = self.case.as_mut()?;
        match self.open.as_slice() {
            [.., Tag::Failure] => Some(&mut case.failed.as_mut()?.text),
            [.., Tag::Flaky] => Some(&mut case.flaky.as_mut()?.text),
            [.., Tag::Flaky, Tag::Out] => Some(&mut case.flaky.as_mut()?.out),
            [.., Tag::Flaky, Tag::Err] => Some(&mut case.flaky.as_mut()?.err),
            [.., Tag::Case, Tag::Out] => Some(&mut case.out),
            [.., Tag::Case, Tag::Err] => Some(&mut case.err),
            _ => None,
        }
    }

    fn text(&mut self, text: &str) {
        if let Some(sink) = self.sink() {
            sink.push_str(text);
        }
    }
}

pub(super) fn parse(xml: &str) -> Junit {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().allow_dangling_amp = true;
    let mut p = Parser::default();
    let mut any = false;
    let problem = loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                any = true;
                p.start(&e);
            }
            Ok(Event::Empty(e)) => {
                any = true;
                p.start(&e);
                p.end();
            }
            Ok(Event::End(_)) => p.end(),
            Ok(Event::Text(t)) => p.text(&t.decode().unwrap_or_default()),
            Ok(Event::CData(t)) => p.text(&t.decode().unwrap_or_default()),
            Ok(Event::GeneralRef(r)) => {
                if let Ok(Some(c)) = r.resolve_char_ref() {
                    p.text(c.encode_utf8(&mut [0; 4]));
                } else if let Ok(name) = r.decode()
                    && let Some(text) = escape::resolve_xml_entity(&name)
                {
                    p.text(text);
                }
            }
            Ok(Event::Eof) if !any => break Some("it is empty".to_owned()),
            Ok(Event::Eof) if !p.open.is_empty() => break Some("it ends too early".to_owned()),
            Ok(Event::Eof) => break None,
            Ok(_) => {}
            Err(e) => break Some(e.to_string()),
        }
    };
    p.out.problem = problem;
    p.out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As nextest writes it: `fixtures/fixture-project-junit.xml` of its repository, shortened.
    const REPORT: &str = include_str!("../../tests/junit.xml");

    #[test]
    fn a_report_of_nextest_is_read() {
        let got = parse(REPORT);
        assert_eq!(got.problem, None);
        assert_eq!(
            got.written.unwrap().to_string(),
            "2024-01-09T07:50:12.687Z",
            "the start of the run and how long it took"
        );
        let [cwd, assert, flaky] = got.cases.as_slice() else {
            panic!("{:?}", got.cases);
        };
        assert_eq!(cwd.name, "test_cwd");
        assert_eq!(cwd.binary, "fixture-project::basic");
        assert_eq!(cwd.millis, Some(4));
        assert_eq!((&cwd.failed, &cwd.flaky, cwd.retries), (&None, &None, 0));

        let failed = assert.failed.as_ref().unwrap();
        assert_eq!(failed.kind, "test failure");
        assert!(failed.text.starts_with("thread 'test_failure_assert'"));
        assert!(failed.text.contains("left == right"));
        assert!(failed.out.contains("test test_failure_assert ... FAILED"));
        assert!(failed.err.contains("  left: 4\n right: 5"));
        assert_eq!(assert.retries, 1);

        assert_eq!(flaky.failed, None);
        assert_eq!(flaky.retries, 2);
        let first = flaky.flaky.as_ref().unwrap();
        assert!(first.text.contains("attempt 1 % 4"), "{}", first.text);
        assert!(!first.text.contains("attempt 2"), "the first one only");
        assert!(first.err.contains("attempt 1 % 4"));
    }

    #[test]
    fn a_cut_report_keeps_what_came_before() {
        let cut = REPORT.find("test_flaky_mod_4").unwrap();
        let got = parse(&REPORT[..cut]);
        assert_eq!(got.cases.len(), 2);
        assert!(got.problem.is_some());
        // Every cut is survived.
        for (i, _) in REPORT.char_indices() {
            assert!(parse(&REPORT[..i]).cases.len() <= 3);
        }
    }

    #[test]
    fn odd_reports_do_not_fail() {
        assert_eq!(parse("").problem.as_deref(), Some("it is empty"));
        assert!(parse("not xml at all").problem.is_some());
        assert!(parse("<a><b></a>").problem.is_some());
        let got = parse(
            "<testsuites timestamp='soon' time='-1'><testsuite><testcase name='a' time='NaN'/>\
             <testcase name='b'><skipped/></testcase>\
             <testcase name='c &lt;T&gt;'><error message='no &amp; start'/>\
             <system-out><![CDATA[x<y]]> &#65;&unknown;</system-out></testcase>\
             </testsuite></testsuites>",
        );
        assert_eq!((got.written, &got.problem), (None, &None));
        assert_eq!(got.cases.len(), 2, "a skipped test did not run");
        assert_eq!(got.cases[0].millis, None);
        assert_eq!(got.cases[1].name, "c <T>");
        let failed = got.cases[1].failed.as_ref().unwrap();
        assert_eq!(failed.message, "no & start");
        assert_eq!(failed.out, "x<y A");
    }
}
