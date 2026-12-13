# Project configuration (`.vett/project.toml`)

A project can describe what it wants from agents in one neutral file in its own clone,
`.vett/project.toml`, whichever agent ends up doing the work. Each agent adapter maps it to
its own format: the Claude adapter, for example, turns `context.review` into the review
prompt and `agent.review.model` into `claude --model`.

```toml
# .vett/project.toml

[context]
review = [".vett/review-guide.md"]          # the review guide
pr_create = ["docs/pr-style.md"]            # how pull request titles and bodies are written
issue_create = ["docs/issue-style.md"]      # how issues are written
launch = ["AGENTS.md"]                      # attached to every launched session

[agent.review]
agent = "claude"
model = "opus"
effort = "high"

[agent.pr_issue]
model = "sonnet"

[agent.launch]
launcher = "claude"
```

Nested tables name the dotted setting keys (`[agent.review]` `model` is
`agent.review.model`), so every key is one `vett config list` shows. Paths are relative to the
project root.

## What the file may set

What work the project wants and who does it:

- `context.*`: guide files for each action (review, `pr_create`, `issue_create`, launch,
  build, ...).
- `agent.<class>.agent`, `.model` and `.effort` for every class (`review`, `planning`,
  `pr_issue`, `launch`, `helper`, `build`).
- `agent.launch.launcher`, `profile.*` and `persona.review`.

It cannot set how much an agent may do (`agent.launch.permission_mode`), global-only settings
or machine settings: a branch you check out can change the file, so it gets no say over
permissions. An unknown key, a key it may not set or an invalid value is ignored, and a file
that is not valid TOML is ignored as a whole. Everything else still works, and
`vett config list --project <name>` lists what was ignored and why.

## Precedence

From lowest to highest: the system default, `config.toml`, a global `vett config set`, the
project file, then a `vett config set --project <name>`. A value you store for the project
still wins over the file, and `vett config unset --project <name>` goes back to it. `vett config list`
marks values from the file as `project (.vett/project.toml)`.

The file is read only from the project's registered clone, with the same checks as review
guides: never from a pull request checkout, task worktree or vett's own directories, it must
stay inside the clone (symlinks included), and it is subject to the size cap.

## Switching a project's agent

Change `agent.<class>.agent` (and, if you like, `model`) in the file. Nothing else needs to
change: guides and context are agent-neutral. Which agents each class accepts depends on the
adapters this vett has.

## Sessions

The worktree map and idle, prune and launch checks recognise sessions of every agent CLI in
vett's signature table (`claude`, `codex`, `gemini`, `opencode`, `aider`), not only `claude`.

## Migrating an existing project

You don't have to change anything. Without `.vett/project.toml`, vett behaves exactly as before:

- Review guides are still found in `.claude/agents/*review*.md` and `.vett/prompts/review.md`,
  and the guide you remembered with `vett review guide set` is still used.
- Personas still come from `.vett/personas` and `.claude/agents`.
- Settings stored with `vett config set` keep their values and still win.
- `CLAUDE.md`, `AGENTS.md` and `GEMINI.md` are still read by the agents that read them, in
  launched sessions. Reviews still load no project memory, as before.

To move a project over, list the files it already uses in the neutral file and commit it, for
example:

```toml
[context]
review = [".claude/agents/pr-reviewer.md"]
```

Then `vett config unset --project <name>` any stored values the file now covers, so the file is what
decides.
