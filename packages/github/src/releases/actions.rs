//! Drafting notes, creating the draft release, and what the view keeps of both.
//!
//! The notes live in the view until a release has them: `state.drafts` holds the text a
//! form starts from, by row, and the form of that row (`release:ID`) what was typed since.

use serde_json::{Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::{Error, ViewContext};
use vett_ui::{ViewState, drafted, merge, notify, s};

use super::unknown;

/// The form that asks an agent for the notes of row `id`.
pub(crate) fn notes_form(id: &str) -> String {
    format!("notes:{id}")
}

/// The form with the title and notes of row `id`'s release.
pub(crate) fn release_form(id: &str) -> String {
    format!("release:{id}")
}

/// The form that throws the notes of row `id` away.
pub(crate) fn discard_form(id: &str) -> String {
    format!("discard:{id}")
}

/// What a form is for: the cursor may be elsewhere when it is sent.
pub(crate) fn target(r: &Value) -> Value {
    json!({ "id": s(&r["id"]), "repo": s(&r["repo"]), "milestone": s(&r["title"]) })
}

/// The title and notes of row `id` as they are now, typed text included.
pub(crate) fn text_of(view: &ViewContext, id: &str) -> (String, String) {
    let state = ViewState::of(view);
    let typed = state.form(&release_form(id));
    let draft = &state.get("drafts")[id];
    let now = |key: &str| {
        let value = if typed[key].is_string() {
            &typed[key]
        } else {
            &draft[key]
        };
        s(value)
    };
    (now("title"), now("body"))
}

pub(crate) fn has_notes(view: &ViewContext, id: &str) -> bool {
    !text_of(view, id).1.trim().is_empty()
}

pub(crate) fn run(host: &Host, action: &str, rows: &[Value], args: &Value) -> Result<Value, Error> {
    let known = matches!(action, "notes" | "release" | "discard");
    if !known {
        return Err(unknown(format!("no action `{action}`")));
    }
    let of = match rows {
        _ if args["for"].is_object() => args["for"].clone(),
        [row] => target(row),
        _ => return Err(Error::new("bad_request", "one milestone at a time")),
    };
    let (repo, milestone) = (&of["repo"], &of["milestone"]);
    let out = match action {
        "notes" => host.primitive(
            "release.draft_notes",
            json!({
                "repo": repo,
                "milestone": milestone,
                "force_over_cap": args["force_over_cap"] == true,
            }),
        )?,
        "release" => {
            let body = args["body"].as_str().unwrap_or("");
            if body.trim().is_empty() {
                return Err(Error::new("bad_request", "the release has no notes"));
            }
            host.primitive(
                "milestone.draft_release",
                json!({
                    "repo": repo,
                    "milestone": milestone,
                    "name": s(&args["title"]),
                    "body": body,
                }),
            )?
        }
        _ => return Ok(json!({ "discarded": of })),
    };
    if out["dry_run"] == true {
        return Ok(json!({ "dry_run": true }));
    }
    Ok(match action {
        "notes" => drafted(&out["title"], &out["body"], of),
        _ => json!({ "released": { "for": of, "url": out["url"] } }),
    })
}

/// `state[key]` with `value` for row `id`; `null` removes it.
fn with_row(state: &ViewState, key: &str, id: &str, value: Value) -> Value {
    let mut all = state.get(key).as_object().cloned().unwrap_or_default();
    if value.is_null() {
        all.remove(id);
    } else {
        all.insert(id.to_owned(), value);
    }
    Value::Object(all)
}

/// The effects of an action having ended.
pub(crate) fn ended(view: &ViewContext, result: &Value) -> Value {
    let state = ViewState::of(view);
    let value = &result["value"];
    if result["ok"] != true {
        // Under the form that failed, which is still open with all its text.
        let kind = format!("{}:", s(&result["action"]));
        return match state.mode() {
            Some(mode) if mode.starts_with(&kind) => state.set(json!({
                "error": { "mode": mode, "message": result["error"] },
            })),
            _ => json!({}),
        };
    }
    if value["drafted"].is_object() {
        return arrived(view, &state, &value["drafted"]);
    }
    let (of, released) = if value["released"].is_object() {
        (&value["released"]["for"], true)
    } else if value["discarded"].is_object() {
        (&value["discarded"], false)
    } else {
        return json!({});
    };
    let id = s(&of["id"]);
    let mut patch =
        json!({ "drafts": with_row(&state, "drafts", &id, Value::Null), "error": null });
    let name = s(&of["milestone"]);
    let mut said = format!("the notes of {name} are discarded");
    if released {
        let url = &value["released"]["url"];
        patch["released"] = with_row(&state, "released", &id, url.clone());
        said = format!("{name} has a draft release: publish it at {}", s(url));
    }
    merge(
        merge(state.set(patch), notify(said)),
        json!({ "form": { "id": release_form(&id), "values": { "title": null, "body": null } } }),
    )
}

/// The agent's notes are here: opens them, unless the person is in another form. What the
/// person wrote meanwhile stays above them.
fn arrived(view: &ViewContext, state: &ViewState, draft: &Value) -> Value {
    let id = s(&draft["for"]["id"]);
    let form = release_form(&id);
    let (title, body) = if has_notes(view, &id) {
        let (title, own) = text_of(view, &id);
        (
            title,
            format!("{}\n\n{}", own.trim_end(), s(&draft["body"])),
        )
    } else {
        (s(&draft["title"]), s(&draft["body"]))
    };
    let kept = json!({ "title": title, "body": body, "for": draft["for"] });
    let mut patch = json!({ "drafts": with_row(state, "drafts", &id, kept), "error": null });
    let name = s(&draft["for"]["milestone"]);
    let said = if state.mode().is_none_or(|m| m == form) {
        patch["mode"] = form.clone().into();
        format!("the notes of {name} are ready: read them before the release is made")
    } else {
        format!(
            "the notes of {name} are ready: {} opens them",
            super::commands::edit_button(view)
        )
    };
    merge(
        merge(state.set(patch), notify(said)),
        json!({ "form": { "id": form, "values": { "title": title, "body": body } } }),
    )
}
