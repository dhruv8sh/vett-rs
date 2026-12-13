//! `vett config list|get|set|unset`: settings, globally or per project.

use serde_json::Value;
use vett_api::{SettingDto, SettingsDto};

use super::CmdResult;
use crate::cli::ConfigCommand;
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, command: ConfigCommand) -> CmdResult {
    match command {
        ConfigCommand::List { project } => {
            let all = ctx.client.settings(project.as_deref()).await?;
            if ctx.json {
                output::print_json(&all);
            } else {
                print_list(&all);
            }
        }
        ConfigCommand::Get { key, project } => {
            let all = ctx.client.settings(project.as_deref()).await?;
            let Some(one) = all.get(&key) else {
                return Err(vett_api::ErrorBody::new(
                    vett_api::ErrorCode::Invalid,
                    format!("unknown setting `{key}`"),
                )
                .with_hint("see `vett config list`"));
            };
            if ctx.json {
                output::print_json(one);
            } else {
                out!("{}", show_value(one));
            }
        }
        ConfigCommand::Set {
            key,
            value,
            project,
        } => {
            let set = ctx
                .client
                .set_setting(&key, project.as_deref(), parse_value(&value))
                .await?;
            report(ctx, &set, "set");
        }
        ConfigCommand::Unset { key, project } => {
            let set = ctx.client.unset_setting(&key, project.as_deref()).await?;
            report(ctx, &set, "unset");
        }
    }
    Ok(())
}

/// A JSON list is taken as is; anything else is a string the daemon converts to the
/// setting's type (`true`, `12`, `a.md,b.md`).
fn parse_value(raw: &str) -> Value {
    if raw.trim_start().starts_with('[')
        && let Ok(v) = serde_json::from_str::<Value>(raw)
    {
        return v;
    }
    Value::from(raw)
}

fn report(ctx: &Ctx, s: &SettingDto, what: &str) {
    if ctx.json {
        output::print_json(s);
    } else {
        out!("{} {what}: {} ({})", s.key, show_value(s), s.source);
    }
}

/// A value for people: lists comma-joined, empty text as `(agent default)` or `(none)`, an
/// environment default as its hint.
pub fn show_value(s: &SettingDto) -> String {
    match &s.value {
        Value::Null => s
            .default_hint
            .clone()
            .map_or_else(|| "(unset)".to_string(), |h| format!("(system: {h})")),
        Value::String(t) if t.is_empty() => "(agent default)".to_string(),
        Value::String(t) => t.clone(),
        Value::Array(items) if items.is_empty() => "(none)".to_string(),
        Value::Array(items) => items
            .iter()
            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    }
}

fn print_list(all: &SettingsDto) {
    out!("Settings: {}", all.scope);
    let width = all.settings.iter().map(|s| s.key.len()).max().unwrap_or(0);
    let mut section = "";
    for s in &all.settings {
        if s.section != section {
            section = &s.section;
            out!("");
            out!("[{section}]");
        }
        let source = if s.from_config && s.source == "project" {
            "project (.vett/project.toml)".to_string()
        } else if s.from_config {
            "global (config file)".to_string()
        } else {
            s.source.clone()
        };
        out!("  {:width$}  {}  ({source})", s.key, show_value(s));
    }
    if !all.problems.is_empty() {
        out!("");
        out!("Problems (ignored):");
        for p in &all.problems {
            out!("  {p}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_strings_unless_a_json_list() {
        assert_eq!(parse_value("true"), Value::from("true"));
        assert_eq!(parse_value("code -w"), Value::from("code -w"));
        assert_eq!(parse_value(r#"["a b.md"]"#), serde_json::json!(["a b.md"]));
        assert_eq!(parse_value("[x"), Value::from("[x"));
    }
}
