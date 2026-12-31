# Workflows

A workflow takes a task through steps: agents that work, agents that verify them, commands, and points where a person decides. An agent suggests one for a task, or you use one you saved. Nothing runs before you approve it. After that it runs unattended until it is done, fails, or needs you.

```sh
vett workflow run fix-login --wish "keep the API"   # an agent suggests the steps
vett workflow status fix-login                      # the steps and how they are doing
vett workflow approve fix-login --cap 10            # start; nothing new once $10 is spent
vett workflow retry fix-login api --note "Use v2"   # answer a step that waits
vett workflow pass|skip fix-login api               # go on without it
vett workflow cancel fix-login

vett workflow suggest "fix bugs, with review"        # an agent makes one, for no task
vett workflow save bugfix --from fix-login          # keep the steps of that run
vett workflow save bugfix --file steps.json --replace
vett workflow run other --workflow bugfix
vett workflow list|show|delete
```

A run is named by its id, or by its task: that is the task's newest run. All of them take `--json`. A task has one run going at a time.

There are three ways to make one: by hand, by an agent from a prompt alone (to save and use again), and by an agent for a task, with a prompt if you like. `vett workflow suggest "add a security review" --from bugfix --save bugfix` has an agent improve a saved one. With `--project`, the agent of `suggest` reads that project's code and names its commands; without, checks may lack a command for you to fill in. Nothing is saved without `--save`, and whoever stops waiting stops the agent.

In the desktop app, the line above the graph asks the agent to improve a suggestion, a saved workflow or a draft, as often as you like. It gets the graph with your changes and what you asked before; **Undo improvement** takes its last answer back. Each time is a new session of the planning agent.

In the desktop app, all of this is in the **Workflows** tab above Terminal: **New** has the three ways, or choose a task to get a suggestion or use a saved workflow; change the steps of the graph, set a cost cap and approve it. It also shows a run at work, with its agents' sessions, and answers steps that wait. A run that stopped at its cap or a restart has **Go on** there.

## Progress and approvals

- **On the graph**, a step at work shows how long it has been at it and the last line its agent or command printed. A loop says how often it sent the work back.
- **Approvals are popups**, over whatever page of the desktop app is open. They show the approval's `goal`, the commands vett runs once you agree, and what the steps before it said they did. **Later** puts it aside; the button above the graph brings it back.
- **The Tasks page** has a Workflow column, the steps with their latest lines in the details, and the same answers (`w` in the terminal).
- **A desktop notification** comes when a run waits for you, has a plan to approve, fails or is done (`notifications.workflow`, with `notifications.enabled`).
- `vett workflow status <task>` prints the latest lines too.

## Steps

```json
{"nodes": [
  {"id": "fix", "title": "Fix the login", "kind": "agent", "goal": "Keep the session on resume.",
   "writes": true, "done_when": ["a test covers it"],
   "run_by": {"agent": "claude", "model": "sonnet", "effort": "medium"},
   "verify_by": {"agent": "claude", "model": "opus", "effort": "high"}},
  {"id": "test", "title": "Test", "kind": "check", "command": "make test", "needs": ["fix"]},
  {"id": "look", "title": "Look at it", "kind": "approval", "needs": ["test"]}
]}
```

- `agent`: an agent works towards `goal`. What `run_by` leaves out comes from the settings, as for a launch.
- `check`: a command in the task's worktree, through the build queue, always on this machine.
  - `"waits": true` is for one that only waits for something elsewhere, such as CI: it takes no place in the build queue, so other tasks' commands run meanwhile.
  - A `vett` it calls is the same build as the daemon.
- `approval`: waits for you, and shows you `goal`.

To end with a pull request, put an approval before the commands that make it. Agents cannot push, so vett does it, once you said yes:

```json
{"id": "ok", "title": "Push and open a PR", "kind": "approval", "needs": ["test"],
 "goal": "Commit everything, push the branch and open a pull request"},
{"id": "commit", "title": "Commit", "kind": "check", "needs": ["ok"],
 "command": "git add -A && git commit -m 'Keep the session on resume'"},
{"id": "pr", "title": "Open the PR", "kind": "check", "needs": ["commit"],
 "command": "vett pr create \"$(git branch --show-current)\" --yes"}
```

`vett workflow skip` on an approval goes on like a yes; to say no, cancel the run.

A step starts when all steps in `needs` passed or were skipped. Up to three agents that only read run side by side. An agent that writes and a check never run at the same time as another of these: all share the task's worktree.

## Loops

```json
{"id": "test", "title": "Test", "kind": "check", "command": "make test", "needs": ["fix"],
 "redo": {"step": "fix", "times": 3}}
```

A check, or an agent that changes no files, can send the work back with `redo` when the command fails or the agent finds something that must change. `step` is an agent's step anywhere before it, so a loop can hold several steps. That step gets what was found, and it and all steps after it run again, approvals too. After `times` rounds (1 to 5) the step waits for you; `retry` gives it all its rounds again.

- When several steps find problems at once, they go back together, once all that would run again has ended.
- Loops can lie in one another: when the outer one goes back, the inner one gets its rounds anew.
- An agent with `redo` is shown what was changed since the loop's first step that writes.
- The cost cap holds for every round. A command that could not be run at all fails the run and is not sent back.

Agents that suggest a workflow are told of tests, self-reviews and loops as good practice, and decide themselves what fits.

## Agents' steps

Each runs as a session of the daemon, so `vett session list` and `attach` show it at work, as does **Show its session** in the desktop app. It runs headless, so you cannot type to it: when it has a question, the step waits and `retry --note` answers it.

It gets the task with its issue and comments, its goal, `done_when`, the summaries of the steps it needs and what the verifier found last time. It is told not to push or open pull requests, and the engine pushes, merges or posts only through a command that a step names.

The permission mode is the project's. With none set, a step that writes gets `acceptEdits`. `plan` cannot write, so such a step waits and says so. A workflow never picks `bypassPermissions` by itself; it is used only where your settings do. A step that only reads gets read-only tools.

A command has a session too: **Show its output**, or `attach`, shows all it prints from the start, and at last how it ended. That session only shows it: closing or stopping it leaves the command at work. `vett workflow cancel` stops the command. The queue keeps the whole output for `vett build log`; of a command that only `waits`, just the end stays, with the step.

How a step's end is known: its session runs `vett workflow-step`, which runs `claude -p` or `codex exec` with a JSON Schema for the answer. When that program exits, its answer and exit code are written to a private directory, and the session ends. A session that ends without them was stopped, and the step waits for you. Time limits: 15 minutes to plan, 30 to verify, 3 hours to work.

## Verification

`verify_by` names an agent that checks the step in a new session with read-only tools. It gets the goal, `done_when` and what changed in the worktree since the step began, not what the author said about it. If it rejects the work, the author gets the findings and tries again, twice at most; then the step waits for you. Only agents that can review can verify: today that is Claude Code.

A failed check without `redo` fails the run; `retry` runs it again.

## Cost

Agents' reported costs are added up, planning included, and also count in `vett cost`. At the cap, or the daily limit of the settings, nothing new starts and the run waits; `approve` with a new cap goes on. Agents that already run are not stopped, so a run can go over its cap. Codex reports no price; the run then says that its cost is not fully known, and the cap cannot count it.

## After a restart

Runs are stored. Steps that ran when the daemon stopped wait for you with the reason; nothing is run again by itself.

## What the planner sees

The issue with its comments, the pull request with reviews and unresolved comments, failing CI jobs with the end of their logs, earlier runs of the task, and the branch's diff stat. Each part is cut to a limit, and marked where it was cut. All of it is given as data that may be untrusted. It picks agents, models and efforts only from what is installed and set up; an answer that does not hold up gets one more try, then the run fails with the reason.

Paired phones see on the Tasks page how a task's workflow is doing, with the latest lines. They cannot start, approve or cancel one.
