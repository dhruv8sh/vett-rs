//! The terminal's and the desktop's views and keys. The detail pane is below the table: logs need the width.

use serde_json::{Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::{Command, Error, Surface, ViewContext};
use vett_ui::{
    Model, Page, TabPage, TableOpts, ViewState, block, button, col, command as cmd, copy, counts,
    detail_open, dismiss, empty, fill, len, link, merge, nothing, notify, num, on_phone, on_row,
    open_tab_at, open_url, page, page_commands, paged, prune, run_page_command, s, scroll, span,
    table, text, title, toolbar, with_toolbar,
};

use super::TAB;
use super::model::{JOBS, details, no_rerun};

const RULES: [(&str, &str, &str); 2] = [
    ("failing", "Failing", "danger"),
    ("running", "Running", "warning"),
];

const FAILING: &str = "is:failing";

/// The desktop's log starts at its top, so it gets fewer lines: the end is what matters.
const DESKTOP_LINES: usize = 25;

pub(crate) fn commands() -> Vec<Command> {
    let c = |name, key, short, help, on_item| cmd(TAB, name, key, short, help, on_item);
    let mut out = vec![
        c(
            "inspect",
            "enter",
            "inspect",
            "show the run's failing jobs, their failing step and the end of the log, or hide them",
            true,
        ),
        c("close", "esc", "close", "close the detail pane", false),
        c(
            "failing",
            "f",
            "failing only",
            "show only the failing runs, or all of them",
            false,
        ),
        c("open", "o", "open", "open the run in the browser", true),
        c(
            "copy_url",
            "y",
            "copy url",
            "copy the run's URL to the clipboard",
            true,
        ),
        c(
            "rerun",
            "R",
            "re-run",
            "run the failed jobs of the selected runs again (asks first)",
            true,
        ),
        c(
            "pull_request",
            "V",
            "pull request",
            "go to the run's pull request",
            true,
        ),
    ];
    out.extend(page_commands(TAB, JOBS));
    out
}

// ---------------------------------------------------------------- detail

/// What was loaded of run `r`, if the last run loaded is this one.
pub(super) fn loaded(state: &ViewState, r: &Value) -> Option<Value> {
    Some(state.get("run"))
        .filter(|l| l["id"].is_string() && s(&l["id"]) == s(&r["id"]))
        .cloned()
}

/// Whether the run has moved on since `l` was loaded of it.
fn outdated(l: &Value, r: &Value) -> bool {
    s(&l["seen"]) != s(&r["updated"])
}

/// `245000` as `4m 05s`.
fn took(ms: &Value) -> String {
    let Some(ms) = num(ms) else {
        return String::new();
    };
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a run's length"
    )]
    let secs = (ms / 1000.0) as u64;
    match (secs / 3600, secs / 60 % 60, secs % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m {s:02}s"),
        (h, m, _) => format!("{h}h {m:02}m"),
    }
}

fn tone(r: &Value) -> &'static str {
    match s(&r["state"]).as_str() {
        "failing" => "danger",
        "running" | "queued" => "warning",
        "passed" => "success",
        _ => "muted",
    }
}

/// `✘ failure · attempt 2 · 4m 05s · pull_request · fix/login @ 8503a336 · PR #12`.
pub(super) fn about(r: &Value) -> Value {
    let mut parts = Vec::new();
    if num(&r["attempt"]).unwrap_or(1.0) > 1.0 {
        parts.push(format!("attempt {}", s(&r["attempt"])));
    }
    parts.push(took(&r["took"]));
    parts.push(s(&r["event"]));
    let (branch, sha) = (s(&r["branch"]), s(&r["sha"]));
    parts.push(if branch == sha {
        sha
    } else {
        format!("{branch} @ {sha}")
    });
    if !empty(&r["pr"]) {
        parts.push(format!("PR #{}", s(&r["pr"])));
    }
    parts.retain(|p| !p.is_empty());
    vett_ui::spans(vec![
        span(s(&r["result"]), Some(tone(r))),
        span(format!(" · {}", parts.join(" · ")), None),
    ])
}

fn count(n: u64, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// One failing job: its failing step over the end of its log.
fn job(j: &Value, surface: Surface) -> Value {
    let step = if empty(&j["step"]) {
        String::new()
    } else {
        format!(" in step: {}", s(&j["step"]))
    };
    let head = text(
        format!("✘ {}: {}{step}", s(&j["name"]), s(&j["result"])),
        Some("danger"),
    );
    let log = s(&j["log"]);
    let body = if !empty(&j["error"]) {
        text(format!("no log: {}", s(&j["error"])), Some("muted"))
    } else if log.is_empty() {
        text("the log is empty", Some("muted"))
    } else {
        let lines: Vec<&str> = log.lines().collect();
        let skip = match surface {
            Surface::Gui | Surface::Mobile => lines.len().saturating_sub(DESKTOP_LINES),
            Surface::Tui => 0,
        };
        let mut shown = lines[skip..].join("\n");
        if skip > 0 || j["cut"] == true {
            shown = format!("… earlier lines are in the browser\n{shown}");
        }
        match surface {
            Surface::Gui | Surface::Mobile => text(shown, None),
            // From its end; the wheel scrolls up.
            Surface::Tui => scroll(text(shown, None), Some(u16::MAX), None),
        }
    };
    match surface {
        // The page scrolls, not the log in it.
        Surface::Mobile => col(vec![head, body], Vec::new()),
        _ => col(vec![head, body], vec![len(1), fill(1)]),
    }
}

/// The failing jobs of a loaded run, one at a time.
pub(super) fn jobs(l: &Value, view: &ViewContext) -> Value {
    if !empty(&l["error"]) {
        return text(
            format!("could not read the jobs: {}", s(&l["error"])),
            Some("danger"),
        );
    }
    let failing = l["failing"].as_array().map_or(&[][..], Vec::as_slice);
    match failing {
        [] => {
            let n = |k: &str| l[k].as_u64().unwrap_or(0);
            let going = n("going");
            let found = match n("jobs") {
                0 if on_phone(view) => {
                    "GitHub lists no jobs: the run on GitHub says why".to_owned()
                }
                0 => "GitHub lists no jobs: o opens the run, which says why".to_owned(),
                jobs => format!("{}, none failing", count(jobs, "job")),
            };
            let line = if going > 0 {
                format!("{found}, {going} not done yet")
            } else {
                found
            };
            text(line, Some("muted"))
        }
        [one] => job(one, view.surface),
        many => {
            let pages = many
                .iter()
                .enumerate()
                .map(|(i, j)| {
                    // Three names do not fit beside each other there; the job says its own.
                    let title = if on_phone(view) {
                        format!("Job {}", i + 1)
                    } else {
                        s(&j["name"])
                    };
                    TabPage::new(title, Value::Null)
                })
                .collect();
            let selected = ViewState::of(view).int("page").unwrap_or(1);
            paged(pages, selected, "page", |i| job(&many[i], view.surface))
        }
    }
}

/// What to know or press, under the jobs.
pub(super) fn foot(r: &Value, l: Option<&Value>, surface: Surface) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(l) = l {
        let shown = l["failing"].as_array().map_or(0, Vec::len);
        if outdated(l, r) {
            let how = match surface {
                Surface::Mobile => "show its jobs again",
                _ => "enter loads it again",
            };
            parts.push(format!("the run has changed: {how}"));
        }
        let failed = num(&l["failed"]).unwrap_or(0.0);
        if failed > num(&json!(shown)).unwrap_or(0.0) {
            let all = match surface {
                Surface::Mobile => "GitHub has them all",
                _ => "o shows them all",
            };
            parts.push(format!("{shown} of {failed} failing jobs: {all}"));
        }
        if surface == Surface::Tui && shown > 1 {
            parts.push("{ } next job".to_owned());
        }
    }
    if surface == Surface::Tui {
        if no_rerun(r).is_none() {
            parts.push("R re-run failed jobs".to_owned());
        }
        parts.push("o open".to_owned());
        if !empty(&r["pr"]) {
            parts.push("V pull request".to_owned());
        }
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn detail(view: &ViewContext) -> Value {
    let Some(r) = Model::of(view).focused() else {
        return block(Some("Run"), nothing("no run selected"), None);
    };
    let l = loaded(&ViewState::of(view), r);
    let body = match &l {
        Some(l) => jobs(l, view),
        None => text(
            if s(&r["state"]) == "failing" {
                "enter shows the failing jobs and the end of their logs"
            } else {
                "enter shows its jobs"
            },
            Some("muted"),
        ),
    };
    let mut children = vec![about(r), text(s(&r["title"]), None), body];
    let mut sizes = vec![len(1), len(1), fill(1)];
    if let Some(foot) = foot(r, l.as_ref(), view.surface) {
        children.push(text(foot, Some("muted")));
        sizes.push(len(1));
    }
    let name = format!("{} · {}", s(&r["workflow"]), s(&r["repo"]));
    block(Some(&name), col(children, sizes), None)
}

// ---------------------------------------------------------------- page

pub(super) fn only_failing(query: &str) -> bool {
    query.split_whitespace().any(|w| w == FAILING)
}

/// The query with `is:failing` added, or removed when it is there.
fn toggled(query: &str) -> String {
    if only_failing(query) {
        let rest: Vec<&str> = query.split_whitespace().filter(|w| *w != FAILING).collect();
        return rest.join(" ");
    }
    format!("{FAILING} {query}").trim().to_owned()
}

/// How many fail and run, and which repositories could not be read.
pub(super) fn header(model: Model<'_>) -> Value {
    let mut out = counts(model, &RULES);
    let problems = model.extras()["problems"].as_array();
    if let Some([first, rest @ ..]) = problems.map(Vec::as_slice)
        && let Some(spans) = out["spans"].as_array_mut()
    {
        let more = if rest.is_empty() {
            String::new()
        } else {
            format!(" (and {} more)", rest.len())
        };
        spans.push(span(
            format!("  could not refresh {}{more}", s(first)),
            Some("warning"),
        ));
    }
    out
}

/// What `r`, the highlighted run, can do.
pub(super) fn actions(view: &ViewContext, r: &Value) -> Vec<Value> {
    let act =
        |label: &str, action: &str| button(label, json!({ "action": action, "rows": [r["id"]] }));
    let l = loaded(&ViewState::of(view), r);
    let mut items = Vec::new();
    if l.as_ref()
        .is_none_or(|l| outdated(l, r) || !empty(&l["error"]))
    {
        let label = if s(&r["state"]) == "failing" {
            "Show failing jobs"
        } else {
            "Show jobs"
        };
        items.push(merge(
            act(label, "details"),
            json!({ "variant": "primary" }),
        ));
    }
    if no_rerun(r).is_none() {
        items.push(act("Re-run failed jobs…", "rerun"));
    }
    if !empty(&r["pr"]) {
        items.push(button("Go to pull request", pull_request(r)));
    }
    items.push(link("Open on GitHub", s(&r["url"])));
    items
}

/// The page's check box: only the failing runs, or all.
pub(super) fn failing_filter(model: Model<'_>) -> Value {
    let query = model.query();
    let toggled = json!({ "query": toggled(query) });
    vett_ui::filter("Failing", only_failing(query), toggled)
}

/// What the page says without a run.
pub(super) fn no_runs(model: Model<'_>) -> String {
    vett_ui::empty_text(
        model,
        "no workflow runs: push a branch of a project that uses GitHub Actions",
    )
}

pub(crate) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let gui = view.surface == Surface::Gui;
    let failing = only_failing(model.query());
    let narrow = !gui && view.size.width < 100.0;
    let opts = TableOpts {
        columns: narrow.then(|| {
            ["result", "project", "workflow", "branch", "title"]
                .map(String::from)
                .to_vec()
        }),
        // The result column says it.
        show_tags: Some(false),
        align: Some("left"),
        ..TableOpts::default()
    };
    let none = if failing && model.total() > 0 {
        "no failing runs (f: all runs)".to_owned()
    } else {
        no_runs(model)
    };
    let body = page(Page {
        header: Some(header(model)),
        main: block(Some(&title(model, model.query())), table(&none, opts), None),
        detail: detail_open(view).then(|| detail(view)),
        actions: model
            .focused()
            .filter(|_| gui)
            .and_then(|r| toolbar(actions(view, r))),
        dir: Some("v"),
        ratio: Some(0.45),
        item_hints: (!gui).then(|| model.focused().is_some()),
        ..Page::default()
    });
    let top = gui.then(|| toolbar(vec![failing_filter(model)])).flatten();
    prune(with_toolbar(top, body))
}

// ---------------------------------------------------------------- keys

/// The run's pull request on its own page.
fn pull_request(r: &Value) -> Value {
    if empty(&r["pr"]) {
        return notify("the run has no open pull request");
    }
    let query = format!("repo:{} number:{}", s(&r["repo"]), s(&r["pr"]));
    open_tab_at("page:github:prs", &query)
}

/// Shows `run`, as [`details`] loaded it, from its first job.
fn show(view: &ViewContext, run: &Value) -> Value {
    ViewState::of(view).set(json!({ "detail": true, "run": run, "page": 1 }))
}

/// The button's answer; the key loads by itself.
pub(crate) fn action_result(view: &ViewContext, result: &Value) -> Value {
    if result["action"] == "details" && result["ok"] == true && result["dry_run"] != true {
        return show(view, &result["value"]);
    }
    Value::Null
}

fn inspect(host: &Host, view: &ViewContext) -> Result<Value, Error> {
    let Some(r) = Model::of(view).focused() else {
        return Ok(notify("no run selected"));
    };
    let state = ViewState::of(view);
    let shown = loaded(&state, r).is_some_and(|l| !outdated(&l, r) && empty(&l["error"]));
    if shown {
        return Ok(state.set(json!({ "detail": !detail_open(view) })));
    }
    Ok(show(view, &details(host, r)?))
}

pub(crate) fn command(host: &Host, name: &str, view: &ViewContext) -> Result<Value, Error> {
    let model = Model::of(view);
    let state = ViewState::of(view);
    // Only between the failing jobs shown; else the keys turn the tab's pages.
    let pages = model
        .focused()
        .and_then(|r| loaded(&state, r))
        .and_then(|l| l["failing"].as_array().map(Vec::len))
        .unwrap_or(0);
    let paging = detail_open(view) && pages > 1;
    if let Some(effects) = run_page_command(view, name, pages, "page", paging) {
        return Ok(prune(effects));
    }
    let on_run = |f: &dyn Fn(&Value) -> Value| on_row(view, "run", f);
    Ok(prune(match name {
        "inspect" => inspect(host, view)?,
        "close" => dismiss(view, detail_open(view)),
        "failing" => json!({ "query": toggled(model.query()) }),
        "open" => on_run(&|r| open_url(&s(&r["url"]))),
        "copy_url" => on_run(&|r| copy(&s(&r["url"]))),
        "pull_request" => on_run(&pull_request),
        "rerun" => on_run(&|r| match no_rerun(r) {
            Some(why) if model.selected().is_empty() => {
                notify(format!("cannot re-run {}: {why}", s(&r["workflow"])))
            }
            _ => json!({ "action": "rerun" }),
        }),
        other => {
            return Err(Error::new(
                "unknown_method",
                format!("no command `{other}`"),
            ));
        }
    }))
}
