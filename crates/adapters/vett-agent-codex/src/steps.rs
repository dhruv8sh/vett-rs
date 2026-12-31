//! Runs one step of a workflow: `codex exec`, the prompt on its input, its progress as a
//! stream of JSON lines, the last message of which is the structured answer.
//!
//! It never verifies: see the crate's docs. A planner runs in the call's own directory, as a
//! draft does; an author in the worktree, where the sandbox lets it write (and gives it no
//! network), or only read.

use std::path::{Path, PathBuf};

use serde_json::Value;
use vett_core::error::{PortError, PortErrorKind};
use vett_core::ports::StepAgent;
use vett_core::workflow::step::{Line, Role, SCHEMA_FILE, Step, StepCommand, StepEnd};

use crate::{CodexAgent, json_object, last_lines, parse_events, reasoning_effort};

impl StepAgent for CodexAgent {
    fn command(&self, step: &Step, dir: &Path) -> Result<StepCommand, PortError> {
        let (sandbox, cwd) = match step.role {
            Role::Verifier => {
                return Err(PortError::new(
                    PortErrorKind::Invalid,
                    "codex cannot verify: it loads instructions from the worktree it judges",
                ));
            }
            Role::Planner => ("read-only", dir.to_owned()),
            Role::Author { writes: false } => ("read-only", step.cwd.clone()),
            Role::Author { writes: true } => ("workspace-write", step.cwd.clone()),
        };
        let schema = dir.join(SCHEMA_FILE).display().to_string();
        let mut argv: Vec<String> = vec![self.binary.display().to_string()];
        let mut add = |args: &[&str]| argv.extend(args.iter().map(|a| (*a).to_owned()));
        add(&["exec", "--skip-git-repo-check", "--sandbox", sandbox]);
        add(&["--json", "--output-schema", &schema]);
        if let Some(model) = &step.model {
            add(&["--model", model]);
        }
        if let Some(effort) = &step.effort {
            let effort = reasoning_effort(effort);
            add(&["-c", &format!("model_reasoning_effort=\"{effort}\"")]);
        }
        add(&["-"]);
        Ok(StepCommand { argv, cwd })
    }

    fn line(&self, line: &str) -> Line {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            return Line {
                show: Some(line.to_owned()),
                keep: false,
            };
        };
        let item = &event["item"];
        let text = |v: &Value| v.as_str().map(str::to_owned);
        let first = |v: &Value| v.as_str().and_then(|s| s.lines().next().map(str::to_owned));
        let show = match (event["type"].as_str(), item["type"].as_str()) {
            (Some("item.started"), Some("command_execution")) => {
                first(&item["command"]).map(|c| format!("> {c}"))
            }
            (Some("item.completed"), Some("agent_message" | "reasoning")) => text(&item["text"]),
            (Some("item.completed"), Some("file_change")) => {
                let changes = item["changes"].as_array();
                let paths = changes.into_iter().flatten();
                let paths: Vec<&str> = paths.filter_map(|c| c["path"].as_str()).collect();
                Some(format!("> edit {}", paths.join(" ")))
            }
            _ => failure(&event),
        };
        let keep = matches!(
            event["type"].as_str(),
            Some("turn.completed" | "turn.failed" | "error")
        ) || item["type"] == "agent_message" && event["type"] == "item.completed";
        Line { show, keep }
    }

    fn read(&self, ok: bool, kept: &str, stderr: &str) -> StepEnd {
        let (usage, last) = parse_events(kept);
        let answer = last.as_deref().and_then(json_object);
        let answer = match answer {
            Some(answer) if ok => Ok(answer),
            _ => {
                let events = kept.lines().filter_map(|l| serde_json::from_str(l).ok());
                let said = events.filter_map(|e: Value| failure(&e)).next_back();
                let said = said.unwrap_or_else(|| last_lines(stderr, 5));
                let what = if ok { "gave no answer" } else { "failed" };
                Err(if said.is_empty() {
                    format!("codex {what}")
                } else {
                    format!("codex {what}: {said}")
                })
            }
        };
        StepEnd {
            answer,
            usage,
            notes: Vec::new(),
        }
    }

    /// Those codex last listed for its own picker.
    fn models(&self) -> Vec<String> {
        let home = std::env::var_os("CODEX_HOME").map(PathBuf::from);
        let home = home.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".codex")));
        let list = home.and_then(|h| std::fs::read_to_string(h.join("models_cache.json")).ok());
        list.map(|l| listed(&l)).unwrap_or_default()
    }
}

fn failure(event: &Value) -> Option<String> {
    let said = match event["type"].as_str()? {
        "error" => &event["message"],
        "turn.failed" => &event["error"]["message"],
        _ => return None,
    };
    said.as_str().map(str::to_owned)
}

/// The models of `models_cache.json` codex shows in its picker; none when it is not as known.
fn listed(cache: &str) -> Vec<String> {
    let cache: Value = serde_json::from_str(cache).unwrap_or_default();
    let models = cache["models"].as_array().into_iter().flatten();
    let shown = models.filter(|m| m["visibility"] == "list");
    let names = shown.filter_map(|m| m["slug"].as_str());
    names.map(str::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn command(role: Role) -> Result<StepCommand, PortError> {
        let step = Step {
            agent: "codex".into(),
            role,
            title: "t".into(),
            task: "fix".into(),
            project: "widget".into(),
            cwd: "/wt".into(),
            prompt: "the prompt".into(),
            schema: json!({}),
            model: Some("gpt".into()),
            effort: Some("max".into()),
            permission_mode: Some("bypassPermissions".into()),
        };
        CodexAgent::new("/bin/codex".into()).command(&step, Path::new("/d"))
    }

    #[test]
    fn an_author_is_in_the_sandbox_and_nobody_verifies() {
        assert!(command(Role::Verifier).is_err());
        let writer = command(Role::Author { writes: true }).unwrap();
        let line = writer.argv.join(" ");
        assert_eq!(
            line,
            "/bin/codex exec --skip-git-repo-check --sandbox workspace-write --json \
             --output-schema /d/schema.json --model gpt -c model_reasoning_effort=\"xhigh\" -"
        );
        assert_eq!(writer.cwd, Path::new("/wt"));
        let planner = command(Role::Planner).unwrap();
        assert_eq!(planner.cwd, Path::new("/d"), "no AGENTS.md of the worktree");
        assert!(planner.argv.contains(&"read-only".to_owned()));
    }

    #[test]
    fn the_last_message_is_the_answer_and_a_failure_says_why() {
        let codex = CodexAgent::new("codex".into());
        let message = r#"{"type":"item.completed","item":{"type":"agent_message","text":"{\"status\":\"done\"}"}}"#;
        let usage = r#"{"type":"turn.completed","usage":{"input_tokens":5}}"#;
        assert!(codex.line(message).keep && codex.line(usage).keep);
        let end = codex.read(true, &format!("{message}\n{usage}"), "");
        assert_eq!(end.answer.unwrap()["status"], "done");
        assert_eq!(end.usage.unwrap().cost_micros, 0, "it names no price");
        let failed = r#"{"type":"turn.failed","error":{"message":"no login"}}"#;
        assert!(codex.line(failed).keep);
        let end = codex.read(false, failed, "noise");
        assert_eq!(end.answer.unwrap_err(), "codex failed: no login");
        assert!(codex.read(true, "", "").answer.is_err());
    }

    #[test]
    fn models_are_those_of_the_picker() {
        let cache = r#"{"models": [{"slug": "a", "visibility": "list"},
            {"slug": "b", "visibility": "hide"}]}"#;
        assert_eq!(listed(cache), ["a"]);
        assert_eq!(listed("nonsense"), [""; 0]);
    }
}
