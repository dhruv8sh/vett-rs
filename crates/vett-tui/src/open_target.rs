//! `--open <target>`: a `vett://` link, a flow JSON file, or a tab/view name.
//!
//! A target that names nothing says what it could have named (custom tabs, built-in views)
//! and spots the common mix-up of passing a workflow profile name where a tab is expected.

use std::fmt::Write as _;
use std::path::Path;

use vett_api::flow::{DeepLink, TabBaseView};

use crate::app::App;

/// Applies a `--open` target (`vett://...`, path to a flow JSON file, or a tab/view name).
pub fn apply_open_target(app: &mut App, target: &str) -> Result<(), String> {
    if let Some(rest) = target.strip_prefix("vett://") {
        return match DeepLink::parse(target) {
            Ok(link) => crate::script::apply_deep_link(app, &link)
                .map_err(|e| with_hint(app, e, link_name(rest))),
            // `vett://view/<custom tab id>`: views and tabs share one tab strip, so accept it.
            Err(e) => match view_link_name(rest) {
                Some(name) if app.select_tab_id(name) => Ok(()),
                Some(name) => Err(with_hint(app, e, Some(name))),
                None => Err(e),
            },
        };
    }
    let path = Path::new(target);
    if path.is_file() {
        let spec = vett_client::flow::load_tab_spec(path)?;
        app.open_transient_tab(spec);
        return Ok(());
    }
    if app.select_tab_id(target) {
        return Ok(());
    }
    Err(with_hint(
        app,
        format!("cannot open '{target}': not a vett:// URI, flow file, or tab name"),
        Some(target),
    ))
}

/// The name in `view/<name>[?...]`, if `rest` is a view link.
fn view_link_name(rest: &str) -> Option<&str> {
    let name = rest.strip_prefix("view/")?;
    let name = name.split(['?', '#']).next().unwrap_or(name);
    (!name.is_empty()).then_some(name)
}

/// The name in `tab/<name>` or `view/<name>`, for hints.
fn link_name(rest: &str) -> Option<&str> {
    view_link_name(rest).or_else(|| {
        let name = rest.strip_prefix("tab/")?;
        let name = name.split(['?', '#']).next().unwrap_or(name);
        (!name.is_empty()).then_some(name)
    })
}

/// Appends what can be opened, and flags `name` when it is a workflow profile, not a tab.
fn with_hint(app: &App, err: String, name: Option<&str>) -> String {
    let tabs: Vec<&str> = app.tab_config.tabs.iter().map(|t| t.id.as_str()).collect();
    let mut out = err;
    if let Some(name) = name
        && app
            .workflows_dir
            .as_deref()
            .and_then(|d| vett_client::flow::list_workflows(d).ok())
            .is_some_and(|w| w.iter().any(|w| w == name))
    {
        let _ = write!(
            out,
            ". '{name}' is a workflow profile, not a tab: switch to it with `vett workflow switch {name}` or Settings › Workflows"
        );
    }
    if tabs.is_empty() {
        out.push_str(". No custom tabs are defined");
    } else {
        let _ = write!(
            out,
            ". Custom tabs: {} (open with vett://tab/<id>)",
            tabs.join(", ")
        );
    }
    let views: Vec<&str> = TabBaseView::ALL.iter().map(|v| v.as_str()).collect();
    let _ = write!(out, ". Views: {}", views.join(", "));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use vett_api::flow::TabSpec;

    fn app_with_tab() -> App {
        let mut app = crate::testutil::app();
        app.tab_config
            .upsert(TabSpec {
                id: "ts-prs-to-fix".into(),
                title: "TS PRs to Fix".into(),
                position: Some(3),
                base_view: TabBaseView::Prs,
                projects: Vec::new(),
                query: "is:conflicting".into(),
                rules: Vec::new(),
                shortcut: None,
                hidden: false,
            })
            .unwrap();
        app
    }

    #[test]
    fn a_tab_link_opens_the_custom_tab() {
        let mut app = app_with_tab();
        apply_open_target(&mut app, "vett://tab/ts-prs-to-fix").unwrap();
        assert_eq!(app.active_tab.as_deref(), Some("ts-prs-to-fix"));
    }

    #[test]
    fn a_view_link_naming_a_custom_tab_opens_it() {
        let mut app = app_with_tab();
        apply_open_target(&mut app, "vett://view/ts-prs-to-fix").unwrap();
        assert_eq!(app.active_tab.as_deref(), Some("ts-prs-to-fix"));
    }

    #[test]
    fn an_unknown_name_lists_tabs_and_views() {
        let mut app = app_with_tab();
        let err = apply_open_target(&mut app, "vett://view/nope").unwrap_err();
        assert!(err.contains("Custom tabs: ts-prs-to-fix"), "{err}");
        assert!(err.contains("prs"), "{err}");
        let err = apply_open_target(&mut app, "vett://tab/nope").unwrap_err();
        assert!(err.contains("Custom tabs: ts-prs-to-fix"), "{err}");
    }

    #[test]
    fn a_workflow_name_is_called_out() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ts-prs-resolve.json"), r#"{"tabs":[]}"#).unwrap();
        let mut app = app_with_tab();
        app.workflows_dir = Some(dir.path().to_path_buf());
        let err = apply_open_target(&mut app, "vett://view/ts-prs-resolve").unwrap_err();
        assert!(err.contains("is a workflow profile, not a tab"), "{err}");
        assert!(err.contains("vett workflow switch ts-prs-resolve"), "{err}");
    }

    #[test]
    fn a_builtin_view_link_still_works() {
        let mut app = app_with_tab();
        apply_open_target(&mut app, "vett://view/worktrees").unwrap();
        assert_eq!(app.view, crate::app::ViewId::Worktrees);
    }
}
