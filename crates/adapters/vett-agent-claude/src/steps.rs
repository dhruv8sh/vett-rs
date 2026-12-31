//! Runs one step of a workflow: `claude -p`, the prompt on its input, its progress as a
//! stream of JSON lines, the last of which (`type: result`) has the structured answer and the
//! cost.
//!
//! A verifier and a planner are held to the review contract: read-only tools in the worktree,
//! and nothing of it loaded. An author works as the person's own sessions do, with their
//! settings; one that is to change nothing has only the tools that read.

use std::path::Path;

use serde_json::Value;
use vett_core::error::PortError;
use vett_core::ports::StepAgent;
use vett_core::workflow::step::{Line, Role, Step, StepCommand, StepEnd};

use crate::advise::parse_answer;
use crate::{ALLOWED_TOOLS, ClaudeReviewAgent, DENIED_TOOLS, TOOLS};

/// What no step does, whatever the person's settings allow their own sessions.
const NEVER: [&str; 6] = [
    "Bash(git push:*)",
    "Bash(gh pr:*)",
    "Bash(gh issue:*)",
    "Bash(gh api:*)",
    "Bash(vett pr:*)",
    "Bash(vett workflow:*)",
];
/// The aliases of the latest models, which every version knows.
const MODELS: [&str; 4] = ["fable", "opus", "sonnet", "haiku"];

impl StepAgent for ClaudeReviewAgent {
    fn command(&self, step: &Step, _: &Path) -> Result<StepCommand, PortError> {
        let mut argv: Vec<String> = vec![self.binary.display().to_string()];
        let mut add = |args: &[&str]| argv.extend(args.iter().map(|a| (*a).to_owned()));
        add(&["-p", "--output-format", "stream-json", "--verbose"]);
        add(&["--json-schema", &step.schema.to_string()]);
        if let Some(model) = &step.model {
            add(&["--model", model]);
        }
        if let Some(effort) = &step.effort {
            add(&["--effort", effort]);
        }
        // The tool lists take all that follows, so each ends at the next flag.
        match step.role {
            Role::Author { writes: true } => {
                if let Some(mode) = &step.permission_mode {
                    add(&["--permission-mode", mode]);
                }
                add(&["--disallowedTools"]);
                add(&NEVER);
            }
            Role::Author { writes: false } => {
                add(&["--strict-mcp-config", "--permission-mode", "dontAsk"]);
                add(&["--tools", TOOLS, "--disallowedTools"]);
                add(&DENIED_TOOLS);
            }
            Role::Verifier | Role::Planner => {
                let sources = if self.user_settings { "user" } else { "" };
                add(&["--setting-sources", sources, "--strict-mcp-config"]);
                add(&["--disable-slash-commands", "--permission-mode", "dontAsk"]);
                add(&["--tools", TOOLS, "--disallowedTools"]);
                add(&DENIED_TOOLS);
                add(&["--allowedTools"]);
                add(&ALLOWED_TOOLS);
            }
        }
        Ok(StepCommand {
            argv,
            cwd: step.cwd.clone(),
        })
    }

    fn line(&self, line: &str) -> Line {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            return Line {
                show: Some(line.to_owned()),
                keep: false,
            };
        };
        let kind = event["type"].as_str().unwrap_or_default();
        let parts = event["message"]["content"].as_array();
        let said: Vec<String> = match kind {
            "assistant" => parts.into_iter().flatten().filter_map(part).collect(),
            _ => Vec::new(),
        };
        Line {
            show: (!said.is_empty()).then(|| said.join("\n")),
            keep: kind == "result",
        }
    }

    fn read(&self, ok: bool, kept: &str, stderr: &str) -> StepEnd {
        let last = kept.lines().last().unwrap_or_default();
        let denied = serde_json::from_str::<Value>(last)
            .ok()
            .and_then(|doc| doc["permission_denials"].as_array().map(|d| refused(d)))
            .unwrap_or_default();
        StepEnd {
            answer: parse_answer(last, ok, stderr, "answer").map_err(|e| e.message),
            usage: crate::parse_usage(last),
            notes: denied.into_iter().collect(),
        }
    }

    fn models(&self) -> Vec<String> {
        MODELS.map(str::to_owned).to_vec()
    }
}

/// What the agent says, or the tool it uses and on what.
fn part(part: &Value) -> Option<String> {
    match part["type"].as_str()? {
        "text" => part["text"].as_str().map(str::to_owned),
        "tool_use" => {
            let name = part["name"].as_str()?;
            Some(format!("> {name} {}", subject(&part["input"])))
        }
        _ => None,
    }
}

fn subject(input: &Value) -> String {
    let keys = ["command", "file_path", "pattern", "path", "description"];
    let of = keys.iter().find_map(|k| input[*k].as_str());
    let line = of.unwrap_or_default().lines().next().unwrap_or_default();
    line.chars().take(200).collect()
}

/// `None` when nothing was refused.
fn refused(denials: &[Value]) -> Option<String> {
    let mut tools: Vec<String> = denials
        .iter()
        .map(|d| {
            let name = d["tool_name"].as_str().unwrap_or("a tool");
            format!("{name} {}", subject(&d["tool_input"]))
                .trim_end()
                .to_owned()
        })
        .collect();
    tools.dedup();
    let more = tools.len().saturating_sub(5);
    tools.truncate(5);
    let and = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    (!tools.is_empty()).then(|| {
        format!(
            "It was not allowed to use: {}{and}. The project's permission mode and Claude \
             Code's settings decide that.",
            tools.join("; ")
        )
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn step(role: Role) -> Step {
        Step {
            agent: "claude".into(),
            role,
            title: "t".into(),
            task: "fix".into(),
            project: "widget".into(),
            cwd: "/wt".into(),
            prompt: "the prompt".into(),
            schema: json!({"type": "object"}),
            model: Some("opus".into()),
            effort: Some("high".into()),
            permission_mode: Some("acceptEdits".into()),
        }
    }

    fn argv(role: Role) -> Vec<String> {
        let agent = ClaudeReviewAgent::new("/bin/claude".into());
        agent.command(&step(role), Path::new("/d")).unwrap().argv
    }

    fn after<'a>(argv: &'a [String], flag: &str) -> &'a str {
        &argv[argv.iter().position(|a| a == flag).unwrap() + 1]
    }

    #[test]
    fn a_verifier_reads_only_and_loads_nothing() {
        for role in [Role::Verifier, Role::Planner] {
            let argv = argv(role);
            assert_eq!(after(&argv, "--setting-sources"), "");
            assert_eq!(after(&argv, "--tools"), "Read,Grep,Glob");
            assert_eq!(after(&argv, "--permission-mode"), "dontAsk");
            assert!(argv.contains(&"--strict-mcp-config".to_owned()));
            assert_eq!(argv[argv.len() - 3..], ALLOWED_TOOLS);
        }
    }

    #[test]
    fn an_author_never_pushes_and_the_prompt_is_no_argument() {
        let writer = argv(Role::Author { writes: true });
        assert_eq!(after(&writer, "--permission-mode"), "acceptEdits");
        assert!(writer.contains(&"Bash(git push:*)".to_owned()));
        assert!(!writer.iter().any(|a| a.contains("the prompt")));
        assert_eq!(after(&writer, "--model"), "opus");
        assert_eq!(after(&writer, "--effort"), "high");
        let reader = argv(Role::Author { writes: false });
        assert_eq!(after(&reader, "--tools"), "Read,Grep,Glob");
    }

    #[test]
    fn lines_are_shown_and_the_result_is_read() {
        let agent = ClaudeReviewAgent::new("claude".into());
        let said = agent.line(
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Looking"},
            {"type":"tool_use","name":"Bash","input":{"command":"make\nx"}}]}}"#,
        );
        assert_eq!(said.show.as_deref(), Some("Looking\n> Bash make"));
        assert!(!said.keep);
        let result = json!({"type": "result", "is_error": false, "total_cost_usd": 0.5,
            "usage": {"input_tokens": 3}, "structured_output": {"status": "done"},
            "permission_denials": [
                {"tool_name": "Bash", "tool_input": {"command": "cargo test"}}]})
        .to_string();
        assert!(agent.line(&result).keep);
        let end = agent.read(true, &result, "");
        assert_eq!(end.answer.unwrap()["status"], "done");
        assert_eq!(end.usage.unwrap().cost_micros, 500_000);
        assert!(end.notes[0].contains("Bash cargo test"));
        let failed = agent.read(false, "", "not logged in");
        assert!(failed.answer.unwrap_err().contains("not logged in"));
    }
}
