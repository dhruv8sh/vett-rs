//! Text an agent writes is shown before it is posted.
//!
//! An action that needs a draft only drafts it, and answers [`drafted`]. The view's
//! `action_result` passes that to [`draft_result`], which opens a form showing the text
//! ([`draft_wizard`]); submitting it runs the same action again with exactly that text,
//! which the person then confirms.

use serde_json::{Value, json};
use vett_sdk::protocol::ViewContext;

use crate::state::ViewState;
use crate::widget::{block, col, field_spec, fill, form, markdown};

/// The answer of an action that drafted and posted nothing. `target` says what the text is
/// for, and comes back with the submit as `args.for`.
pub fn drafted(title: &Value, body: &Value, target: Value) -> Value {
    json!({ "drafted": { "title": title, "body": body, "for": target } })
}

/// The effects of `action` having ended, for the wizard `mode`: opens it on a fresh draft,
/// closes it once the draft is posted.
pub fn draft_result(view: &ViewContext, result: &Value, action: &str, mode: &str) -> Value {
    if result["ok"] != true || result["action"] != action {
        return json!({});
    }
    let state = ViewState::of(view);
    let draft = &result["value"]["drafted"];
    if draft.is_object() {
        return json!({
            "state": state.with(json!({ "mode": mode, "draft": draft }), &[]),
            "form": { "id": mode, "values": { "title": draft["title"] } },
        });
    }
    if state.mode() == Some(mode) && result["value"]["dry_run"] != true {
        return json!({ "state": state.with(json!({}), &["mode", "draft"]) });
    }
    json!({})
}

/// The wizard showing the draft while `state.mode` is `mode`: its body as it will be
/// posted, and its title to edit.
pub fn draft_wizard(
    view: &ViewContext,
    mode: &str,
    heading: &str,
    label: &str,
    action: &str,
) -> Option<Value> {
    let state = ViewState::of(view);
    let draft = state.get("draft");
    if state.mode() != Some(mode) || !draft.is_object() {
        return None;
    }
    let title = field_spec(
        "title",
        "title",
        "text",
        json!({ "value": draft["title"], "required": true }),
    );
    let args = json!({ "body": draft["body"], "for": draft["for"] });
    let body = draft["body"].as_str().unwrap_or("");
    Some(block(
        Some(heading),
        col(
            vec![
                markdown(body),
                form(mode, vec![title], label, action, Some(args)),
            ],
            vec![fill(2), fill(1)],
        ),
        Some("info"),
    ))
}
