# Adding a coding agent

vett runs agents (Claude Code, the Codex CLI, ...) through three seams. An agent needs only the ones it supports.

1. **Catalog** — `crates/vett-core/src/agents.rs`. One `AgentInfo`: its name, install link, what it can do, and how its processes look. Everything that lists agents reads it: the `agent.<class>.agent` settings, `--agent`, `vett doctor` and `vett setup`, its program's key under `agents` in config.ron, and the detection of running sessions. With no capability set, vett only recognises its sessions.

2. **Interactive sessions** (`interactive`) — a `TerminalAgent` in `crates/vett-launch/src/launchers/`, registered in `default_registry`. It says which arguments the agent takes; the terminal window, the program check, the prompt limit and the records are shared. Set a `supports_*` capability to false for what the agent cannot take, and the launch says it was ignored.

   ```rust
   pub const ACME: TerminalAgent = TerminalAgent {
       agent: "acme",
       description: "Acme CLI in a new terminal window",
       install: "install Acme",
       capabilities: LauncherCapabilities { supports_effort: false, ..LauncherCapabilities::TERMINAL },
       args: |input| {
           let mut a = AgentArgs::default();
           a.option("--model", input.model.as_ref());
           a.paste(input.noted_prompt()); // or its option that fills in a prompt without sending it
           a
       },
   };
   ```

3. **Headless work** (`review`, `draft`, `advise`) — an `AgentAdapter` in a crate of its own, `crates/adapters/vett-agent-<name>`, returning the ports it has, plus one line in `adapter()` in `crates/vett-daemon/src/agent.rs`. `vett-agent-codex` is the small example. Claim `review` only if it meets the review contract in `crates/vett-core/src/agent_adapter.rs`: read-only tools, and nothing loaded from the checkout under review.

Tests fail when the catalog claims something the adapters or launchers do not have, or the other way round.

A review runs on its project's `agent.review.agent`; `--agent` cannot pick another one for a single review, because a queued review does not store its agent.
