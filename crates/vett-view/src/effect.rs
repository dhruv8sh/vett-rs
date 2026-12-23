//! What a key handler asks for. Handlers return a JSON object of effects; it is parsed strictly
//! so a typo is an error with a suggestion, not a silent no-op.

use serde_json::{Map, Value as Json};
use vett_engine::suggest::{hint, suggest};
use vett_protocol::{ActionRequest, RequestId, RowId, TabId};

/// The effect keys a handler may return.
pub const EFFECT_KEYS: &[&str] = &[
    "state",
    "action",
    "args",
    "rows",
    "dry_run",
    "query",
    "open_tab",
    "notify",
    "copy",
    "open_url",
    "form",
    "launch",
    "refresh",
    "pass",
    "highlight",
];

/// One thing for the frontend to do. `state` is applied by the [`TabView`](crate::TabView)
/// itself and never surfaces here, as are `form` and `highlight`; `query` is applied too and also surfaces, so the
/// frontend can update its query input.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Effect {
    /// Run a model action on the daemon.
    Action {
        action: String,
        /// The rows: given by the handler, else the selection, else the focused row.
        rows: Vec<RowId>,
        /// `null` when absent.
        args: Json,
        dry_run: bool,
    },
    /// The instance's query changed to this text.
    Query(String),
    /// Open (or switch to) another tab.
    OpenTab(String),
    /// Show a transient message.
    Notify(String),
    /// Put text on the clipboard.
    Copy(String),
    /// Open a URL in the system browser.
    OpenUrl(String),
    /// Focus the query input (the built-in `/`; handlers cannot return it).
    FocusQuery,
    /// Open (or switch to) another tab and set its query.
    OpenTabQuery { tab: String, query: String },
    /// Ask the daemon to rerun this tab's source now.
    Refresh,
    /// Open something on this machine: a terminal, the editor, or an agent session.
    Launch(Launch),
}

/// What [`Effect::Launch`] opens. The shell runs it with `vett-launch`, never a shell.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Launch {
    /// A terminal window in `path`.
    Terminal { path: String },
    /// The editor (`apps.editor`) on `path` (a file or directory).
    Editor { path: String },
    /// An interactive agent session in the worktree `path`.
    Agent {
        path: String,
        /// The task's slug (window title).
        #[serde(default)]
        task: Option<String>,
        #[serde(default)]
        prompt: Option<String>,
        /// `plan`, `edit` or `auto` (the launcher's modes).
        #[serde(default)]
        mode: Option<String>,
        #[serde(default)]
        effort: Option<String>,
        #[serde(default)]
        model: Option<String>,
    },
}

impl Effect {
    /// The daemon request for an [`Effect::Action`] on `tab`; `None` for other effects.
    pub fn to_request(&self, id: RequestId, tab: &TabId) -> Option<ActionRequest> {
        match self {
            Effect::Action {
                action,
                rows,
                args,
                dry_run,
            } => Some(ActionRequest {
                id,
                tab: tab.clone(),
                action: action.clone(),
                rows: rows.clone(),
                args: args.clone(),
                dry_run: *dry_run,
            }),
            _ => None,
        }
    }
}

/// A form id and the values to set.
pub(crate) type FormSet = (String, Map<String, Json>);

/// Parsed handler output.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Parsed {
    /// `pass = true`: the key's built-in runs too.
    pub pass: bool,
    pub state: Option<Json>,
    /// `form = { id, values }`: values to set, applied by the instance.
    pub form: Option<FormSet>,
    /// `highlight = "<row id>"`: the row to highlight, applied by the instance.
    pub highlight: Option<RowId>,
    pub effects: Vec<Effect>,
}

/// A page as frontends name it: `page:prs:prs` is `prs:prs`.
fn page_id(tab: &str) -> String {
    tab.strip_prefix("page:").unwrap_or(tab).to_owned()
}

/// `open_tab = "page:package:page"` or `open_tab = { tab, query }`.
fn parse_open_tab(v: Option<&Json>) -> Result<Option<Effect>, String> {
    match v {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(t)) => Ok(Some(Effect::OpenTab(page_id(t)))),
        Some(Json::Object(o)) => {
            let tab = text(o, "tab")?.ok_or("`open_tab.tab` is required")?;
            let query = text(o, "query")?.unwrap_or_default();
            if let Some(k) = o.keys().find(|k| *k != "tab" && *k != "query") {
                return Err(format!(
                    "unknown `open_tab` key `{k}`; use `tab` and `query`"
                ));
            }
            Ok(Some(Effect::OpenTabQuery {
                tab: page_id(&tab),
                query,
            }))
        }
        Some(other) => Err(format!(
            "`open_tab` must be a tab id or {{ tab, query }}, got {}",
            kind(other)
        )),
    }
}

fn flag(m: &Map<String, Json>, k: &str) -> Result<bool, String> {
    match m.get(k) {
        None | Some(Json::Null) => Ok(false),
        Some(Json::Bool(b)) => Ok(*b),
        Some(other) => Err(format!("`{k}` must be a boolean, got {}", kind(other))),
    }
}

fn text(m: &Map<String, Json>, k: &str) -> Result<Option<String>, String> {
    match m.get(k) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(s)) => Ok(Some(s.clone())),
        Some(other) => Err(format!("`{k}` must be a string, got {}", kind(other))),
    }
}

fn kind(v: &Json) -> &'static str {
    match v {
        Json::Null => "null",
        Json::Bool(_) => "a boolean",
        Json::Number(_) => "a number",
        Json::String(_) => "a string",
        Json::Array(_) => "a list",
        Json::Object(_) => "an object",
    }
}

/// `form = { id, values }`.
fn parse_form(v: Option<&Json>) -> Result<Option<FormSet>, String> {
    match v {
        None | Some(Json::Null) => Ok(None),
        Some(Json::Object(f)) => {
            for k in f.keys() {
                if k != "id" && k != "values" {
                    return Err(format!("unknown `form` key `{k}`; use `id` and `values`"));
                }
            }
            let id = match f.get("id") {
                Some(Json::String(id)) => id.clone(),
                _ => return Err("`form.id` must be a string".into()),
            };
            let values = match f.get("values") {
                None | Some(Json::Null) => Map::new(),
                Some(Json::Object(v)) => v.clone(),
                Some(other) => {
                    return Err(format!(
                        "`form.values` must be an object, got {}",
                        kind(other)
                    ));
                }
            };
            Ok(Some((id, values)))
        }
        Some(other) => Err(format!(
            "`form` must be an object {{ id, values }}, got {}",
            kind(other)
        )),
    }
}

fn parse_launch(v: Option<&Json>) -> Result<Option<Launch>, String> {
    let Some(v) = v.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let l: Launch = serde_json::from_value(v.clone()).map_err(|e| {
        format!(
            "`launch` must be {{ kind: \"terminal\" | \"editor\" | \"agent\", path, ... }}: {e}"
        )
    })?;
    let (Launch::Terminal { path } | Launch::Editor { path } | Launch::Agent { path, .. }) = &l;
    if path.is_empty() {
        return Err("`launch.path` is empty".into());
    }
    Ok(Some(l))
}

/// Parses a handler's return value. `default_rows` is used when an action names no rows.
pub(crate) fn parse(v: &Json, default_rows: impl FnOnce() -> Vec<RowId>) -> Result<Parsed, String> {
    let m = match v {
        Json::Null => return Ok(Parsed::default()),
        Json::Object(m) => m,
        other => {
            return Err(format!(
                "a key handler must return an object of effects (or null), got {}",
                kind(other)
            ));
        }
    };
    for k in m.keys() {
        if !EFFECT_KEYS.contains(&k.as_str()) {
            return Err(format!(
                "unknown effect `{k}`{}; effects are {}",
                hint(suggest(k, EFFECT_KEYS.iter().copied())),
                EFFECT_KEYS.join(", ")
            ));
        }
    }
    let mut out = Parsed {
        pass: false,
        state: m.get("state").filter(|s| !s.is_null()).cloned(),
        form: None,
        highlight: text(m, "highlight")?.map(RowId),
        effects: Vec::new(),
    };
    out.form = parse_form(m.get("form"))?;
    if let Some(s) = &out.state
        && !s.is_object()
    {
        return Err(format!("`state` must be an object, got {}", kind(s)));
    }
    let action = text(m, "action")?;
    if action.is_none() {
        for k in ["args", "rows", "dry_run"] {
            if m.get(k).is_some_and(|v| !v.is_null()) {
                return Err(format!("`{k}` is only allowed together with `action`"));
            }
        }
    }
    if let Some(action) = action {
        let rows = match m.get("rows") {
            None | Some(Json::Null) => default_rows(),
            Some(Json::Array(a)) => a
                .iter()
                .map(|r| match r {
                    Json::String(s) => Ok(RowId(s.clone())),
                    other => Err(format!(
                        "`rows` must list row ids (strings), got {}",
                        kind(other)
                    )),
                })
                .collect::<Result<_, _>>()?,
            Some(other) => {
                return Err(format!(
                    "`rows` must be a list of row ids, got {}",
                    kind(other)
                ));
            }
        };
        let dry_run = match m.get("dry_run") {
            None | Some(Json::Null) => false,
            Some(Json::Bool(b)) => *b,
            Some(other) => return Err(format!("`dry_run` must be a boolean, got {}", kind(other))),
        };
        out.effects.push(Effect::Action {
            action,
            rows,
            args: m.get("args").cloned().unwrap_or(Json::Null),
            dry_run,
        });
    }
    if let Some(q) = text(m, "query")? {
        out.effects.push(Effect::Query(q));
    }
    if let Some(e) = parse_open_tab(m.get("open_tab"))? {
        out.effects.push(e);
    }
    out.pass = flag(m, "pass")?;
    if flag(m, "refresh")? {
        out.effects.push(Effect::Refresh);
    }
    if let Some(t) = text(m, "notify")? {
        out.effects.push(Effect::Notify(t));
    }
    if let Some(t) = text(m, "copy")? {
        out.effects.push(Effect::Copy(t));
    }
    if let Some(t) = text(m, "open_url")? {
        out.effects.push(Effect::OpenUrl(t));
    }
    if let Some(l) = parse_launch(m.get("launch"))? {
        out.effects.push(Effect::Launch(l));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[allow(
        clippy::needless_pass_by_value,
        reason = "reads better with json! literals"
    )]
    fn p(v: Json) -> Result<Parsed, String> {
        parse(&v, || vec![RowId::from("focused")])
    }

    #[test]
    fn open_tab_query_refresh_and_pass() {
        let out = p(json!({"open_tab": {"tab": "items", "query": "milestone:v1"}, "refresh": true, "pass": true})).unwrap();
        assert!(out.pass);
        assert_eq!(
            out.effects,
            vec![
                Effect::OpenTabQuery {
                    tab: "items".into(),
                    query: "milestone:v1".into()
                },
                Effect::Refresh
            ]
        );
        assert!(
            p(json!({"open_tab": {"tab": "a", "q": "x"}}))
                .unwrap_err()
                .contains("unknown `open_tab` key")
        );
        assert!(p(json!({"open_tab": {}})).unwrap_err().contains("required"));
        assert!(
            p(json!({"refresh": "yes"}))
                .unwrap_err()
                .contains("boolean")
        );
    }

    #[test]
    fn launch_parses_and_checks() {
        let out =
            p(json!({"launch": {"kind": "agent", "path": "/w", "task": "t", "mode": "plan"}}))
                .unwrap();
        assert_eq!(
            out.effects,
            vec![Effect::Launch(Launch::Agent {
                path: "/w".into(),
                task: Some("t".into()),
                prompt: None,
                mode: Some("plan".into()),
                effort: None,
                model: None
            })]
        );
        assert_eq!(
            p(json!({"launch": {"kind": "editor", "path": "/f"}}))
                .unwrap()
                .effects,
            vec![Effect::Launch(Launch::Editor { path: "/f".into() })]
        );
        assert!(
            p(json!({"launch": {"kind": "shell", "path": "/"}}))
                .unwrap_err()
                .contains("launch")
        );
        assert!(
            p(json!({"launch": {"kind": "terminal", "path": ""}}))
                .unwrap_err()
                .contains("empty")
        );
        assert!(p(json!({"launch": {"kind": "terminal", "path": "/", "cmd": "rm"}})).is_err());
        assert!(
            p(json!({"lanch": {}}))
                .unwrap_err()
                .contains("did you mean `launch`")
        );
    }

    #[test]
    fn null_and_empty_mean_nothing() {
        assert_eq!(p(json!(null)).unwrap(), Parsed::default());
        assert_eq!(p(json!({})).unwrap(), Parsed::default());
    }

    #[test]
    fn every_effect_parses() {
        let out = p(json!({
            "state": { "n": 1 }, "action": "merge", "args": { "squash": true },
            "rows": ["a", "b"], "dry_run": true, "query": "is:open", "open_tab": "prs",
            "notify": "hi", "copy": "c", "open_url": "https://x"
        }))
        .unwrap();
        assert_eq!(out.state, Some(json!({ "n": 1 })));
        assert_eq!(out.form, None);
        assert_eq!(
            out.effects,
            vec![
                Effect::Action {
                    action: "merge".into(),
                    rows: vec!["a".into(), "b".into()],
                    args: json!({ "squash": true }),
                    dry_run: true
                },
                Effect::Query("is:open".into()),
                Effect::OpenTab("prs".into()),
                Effect::Notify("hi".into()),
                Effect::Copy("c".into()),
                Effect::OpenUrl("https://x".into()),
            ]
        );
    }

    #[test]
    fn form_effects_parse() {
        let out = p(json!({ "form": { "id": "new", "values": { "title": "t" } } })).unwrap();
        let (id, values) = out.form.unwrap();
        assert_eq!(id, "new");
        assert_eq!(values["title"], "t");
        assert!(
            p(json!({ "form": { "values": {} } }))
                .unwrap_err()
                .contains("form.id")
        );
        assert!(
            p(json!({ "form": { "id": "f", "vals": {} } }))
                .unwrap_err()
                .contains("`vals`")
        );
        assert!(
            p(json!({ "form": "x" }))
                .unwrap_err()
                .contains("`form` must be an object")
        );
        assert!(
            p(json!({ "from": {} }))
                .unwrap_err()
                .contains("did you mean `form`?")
        );
    }

    #[test]
    fn action_rows_default() {
        let out = p(json!({ "action": "delete" })).unwrap();
        assert_eq!(
            out.effects,
            vec![Effect::Action {
                action: "delete".into(),
                rows: vec!["focused".into()],
                args: Json::Null,
                dry_run: false
            }]
        );
    }

    #[test]
    fn unknown_effects_suggest() {
        let e = p(json!({ "acton": "x" })).unwrap_err();
        assert!(
            e.contains("unknown effect `acton` (did you mean `action`?)"),
            "{e}"
        );
        let e = p(json!({ "zzzzzzzz": 1 })).unwrap_err();
        assert!(e.contains("unknown effect `zzzzzzzz`;"), "{e}");
    }

    #[test]
    fn bad_shapes_are_errors() {
        assert!(p(json!("x")).unwrap_err().contains("object of effects"));
        assert!(
            p(json!({ "notify": 3 }))
                .unwrap_err()
                .contains("`notify` must be a string")
        );
        assert!(
            p(json!({ "rows": ["a"] }))
                .unwrap_err()
                .contains("only allowed together")
        );
        assert!(
            p(json!({ "action": "a", "rows": [1] }))
                .unwrap_err()
                .contains("row ids")
        );
        assert!(
            p(json!({ "action": "a", "dry_run": "y" }))
                .unwrap_err()
                .contains("boolean")
        );
        assert!(
            p(json!({ "state": 1 }))
                .unwrap_err()
                .contains("`state` must be an object")
        );
    }

    #[test]
    fn requests_carry_the_action() {
        let e = Effect::Action {
            action: "a".into(),
            rows: vec!["r".into()],
            args: json!(1),
            dry_run: true,
        };
        let r = e.to_request(RequestId(7), &TabId::from("t")).unwrap();
        assert_eq!(
            (r.id, r.action.as_str(), r.dry_run),
            (RequestId(7), "a", true)
        );
        assert!(
            Effect::Notify("x".into())
                .to_request(RequestId(1), &TabId::from("t"))
                .is_none()
        );
    }
}
