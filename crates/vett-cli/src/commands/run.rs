//! `vett run <command>`: runs a package command in the daemon.

use std::io::IsTerminal;

use serde_json::{Map, Value};
use vett_api::{EffectDto, ErrorBody, ErrorCode, RunCommandDto, RunCommandReq};

use super::CmdResult;
use crate::cli::RunArgs;
use crate::ctx::Ctx;
use crate::output;

/// Types one `--arg` value: `true`/`false`, `null`, integers and finite decimals become
/// those; a value starting with `{`, `[` or `"` is parsed as JSON; anything else is a string.
pub fn typed(v: &str) -> Result<Value, String> {
    match v {
        "true" => return Ok(Value::Bool(true)),
        "false" => return Ok(Value::Bool(false)),
        "null" => return Ok(Value::Null),
        _ => {}
    }
    if let Ok(i) = v.parse::<i64>() {
        return Ok(Value::from(i));
    }
    let numeric = v
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E'))
        && v.chars().any(|c| c.is_ascii_digit());
    if numeric
        && let Ok(f) = v.parse::<f64>()
        && f.is_finite()
    {
        return Ok(Value::from(f));
    }
    if v.starts_with(['{', '[', '"']) {
        return serde_json::from_str(v).map_err(|e| format!("`{v}` is not valid JSON: {e}"));
    }
    Ok(Value::String(v.to_owned()))
}

/// The command's arguments: `--args-json` (an object), then each `--arg k=v` over it.
pub fn build_args(pairs: &[String], json: Option<&str>) -> Result<Value, ErrorBody> {
    let usage = |m: String| ErrorBody::new(ErrorCode::Usage, m);
    let mut map = match json {
        None => Map::new(),
        Some(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(m)) => m,
            Ok(_) => return Err(usage("--args-json must be a JSON object".into())),
            Err(e) => return Err(usage(format!("--args-json is not valid JSON: {e}"))),
        },
    };
    for p in pairs {
        let (k, v) = p
            .split_once('=')
            .ok_or_else(|| usage(format!("`--arg {p}`: write key=value")))?;
        if k.is_empty() {
            return Err(usage(format!("`--arg {p}`: the key is empty")));
        }
        map.insert(k.to_owned(), typed(v).map_err(usage)?);
    }
    Ok(Value::Object(map))
}

pub async fn run(ctx: &Ctx, args: RunArgs) -> CmdResult {
    let mut req = RunCommandReq {
        command: args.command.clone(),
        args: build_args(&args.arg, args.args_json.as_deref())?,
        dry_run: args.dry_run,
        confirmed: false,
        unattended: args.yes,
    };
    let mut out = ctx.client.run_command(&req).await?;
    if out.outcome == "needs_confirmation" {
        let tty = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
        if ctx.json || !tty {
            if ctx.json {
                output::print_json(&out);
            } else {
                print_effects(&out.effects, true);
            }
            return Err(ErrorBody::new(
                ErrorCode::Refused,
                format!(
                    "`{}` makes destructive changes and needs confirmation",
                    args.command
                ),
            )
            .with_hint(
                "run it on a terminal to confirm, or pass --yes (the package's confirm_free applies)",
            ));
        }
        eprintln!("`{}` would make these changes:", args.command);
        print_effects(&out.effects, false);
        let yes = dialoguer::Confirm::new()
            .with_prompt("Go ahead?")
            .default(false)
            .interact_opt()
            .ok()
            .flatten()
            .unwrap_or(false);
        if !yes {
            return Err(ErrorBody::new(
                ErrorCode::Usage,
                "cancelled; nothing was changed",
            ));
        }
        req.confirmed = true;
        out = ctx.client.run_command(&req).await?;
    }
    if ctx.json {
        output::print_json(&out);
    } else {
        print_outcome(&args.command, &out);
    }
    Ok(())
}

/// One line per effect: `effect primitive: preview`.
pub fn effect_lines(effects: &[EffectDto]) -> Vec<String> {
    effects
        .iter()
        .map(|e| {
            let preview = match &e.preview {
                Value::Null => String::new(),
                v => format!(
                    "\n    {}",
                    serde_json::to_string_pretty(v)
                        .unwrap_or_default()
                        .replace('\n', "\n    ")
                ),
            };
            format!("  {:<11} {}{preview}", e.effect, e.primitive)
        })
        .collect()
}

fn print_effects(effects: &[EffectDto], to_stderr: bool) {
    for l in effect_lines(effects) {
        if to_stderr {
            eprintln!("{l}");
        } else {
            out!("{l}");
        }
    }
}

pub fn print_outcome(command: &str, r: &RunCommandDto) {
    match r.outcome.as_str() {
        "preview" => {
            if r.effects.is_empty() {
                out!("Preview of `{command}`: no changes.");
            } else {
                out!("Preview of `{command}`: it would");
                print_effects(&r.effects, false);
            }
        }
        _ => {
            if !r.effects.is_empty() {
                out!("`{command}` made these changes:");
                print_effects(&r.effects, false);
            }
        }
    }
    match &r.result {
        Value::Null => {}
        Value::String(s) => out!("{s}"),
        v => out!(
            "{}",
            serde_json::to_string_pretty(v).expect("output serializes")
        ),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn arg_values_are_typed() {
        assert_eq!(typed("42").unwrap(), json!(42));
        assert_eq!(typed("-3").unwrap(), json!(-3));
        assert_eq!(typed("1.5").unwrap(), json!(1.5));
        assert_eq!(typed("true").unwrap(), json!(true));
        assert_eq!(typed("false").unwrap(), json!(false));
        assert_eq!(typed("null").unwrap(), Value::Null);
        assert_eq!(typed("hello").unwrap(), json!("hello"));
        assert_eq!(typed("").unwrap(), json!(""));
        assert_eq!(typed("inf").unwrap(), json!("inf"));
        assert_eq!(typed("NaN").unwrap(), json!("NaN"));
        assert_eq!(typed("1e3").unwrap(), json!(1000.0));
        assert_eq!(typed("v1.2").unwrap(), json!("v1.2"));
        assert_eq!(typed("\"42\"").unwrap(), json!("42"));
        assert_eq!(typed("[1,2]").unwrap(), json!([1, 2]));
        assert_eq!(typed("{\"a\":1}").unwrap(), json!({"a": 1}));
        assert!(typed("{nope").is_err());
    }

    #[test]
    fn args_merge_over_json() {
        let v = build_args(
            &["n=2".into(), "name=x=y".into()],
            Some(r#"{"n": 1, "keep": true}"#),
        )
        .unwrap();
        assert_eq!(v, json!({"n": 2, "keep": true, "name": "x=y"}));
        assert_eq!(build_args(&[], None).unwrap(), json!({}));
    }

    #[test]
    fn bad_args_are_usage_errors() {
        for (pairs, j) in [
            (vec!["novalue".to_string()], None),
            (vec!["=1".to_string()], None),
            (vec![], Some("[1]")),
            (vec![], Some("{")),
        ] {
            let e = build_args(&pairs, j).unwrap_err();
            assert_eq!(e.code, ErrorCode::Usage, "{pairs:?} {j:?}");
        }
    }

    #[test]
    fn effects_render_with_previews() {
        let lines = effect_lines(&[
            EffectDto {
                primitive: "review.delete".into(),
                effect: "destructive".into(),
                preview: json!({"would_call": "review.delete"}),
            },
            EffectDto {
                primitive: "fs.write".into(),
                effect: "write".into(),
                preview: Value::Null,
            },
        ]);
        assert!(
            lines[0].starts_with("  destructive review.delete\n"),
            "{}",
            lines[0]
        );
        assert!(lines[0].contains("\"would_call\": \"review.delete\""));
        assert_eq!(lines[1], "  write       fs.write");
    }
}
