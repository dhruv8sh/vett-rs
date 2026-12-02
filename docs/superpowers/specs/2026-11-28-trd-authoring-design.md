# vett authoring design

- **Status:** approved implementation direction; API/core work is in progress on 2026-11-28.
- **Scope:** draft then explicitly create GitHub pull requests and issues. This does not add agent sessions, tickets, workflows, or autonomous posting.

## Intent

`vett` should help turn completed task work and review findings into accurate GitHub text without making a remote change until the human has reviewed it. A pull request or issue therefore always has two distinct operations: **draft** is read-only; **create** is the confirmed, remote side effect.

## Pull requests

- `POST /v1/tasks/{key}/pr/draft` validates that a non-abandoned task has commits ahead of its selected base, discovers an issue number at the start of the task name or slug, and returns a title/body. Supplied title and body are retained; otherwise the configured `agent.pr_issue` profile writes the missing fields.
- The drafting context is the branch comparison, bounded commits, the linked issue, one repository PR template, and trusted `context.pr_create` files. Repository-derived data is untrusted agent input; context files are trusted system-prompt guidance. Drafting never pushes, opens, or edits GitHub data.
- `POST /v1/tasks/{key}/pr` validates the final title/body, rechecks that commits exist, refuses if a PR already exists for the head branch, pushes without force, then creates the PR. It records its number on the task and emits `pr.created` only after creation succeeds.
- A requested milestone or labels are best effort after the PR exists. Their failure is returned in `warnings`; it must not make the already-created PR look unsuccessful. A rejected push is a conflict with a non-force-push remediation hint.

## Issues

- `POST /v1/issues/draft` resolves a project from an explicit project, a review finding, or `cwd`. It accepts either a rough description or one numbered review finding, never both. It uses repository issue templates and trusted `context.issue_create` files when it asks the configured `agent.pr_issue` profile to fill missing title/body.
- `POST /v1/issues` creates an issue only after the caller supplies final text. Requested milestones must be open and labels must already exist; `vett` never creates labels. A configured board Status must be one of that board's options.
- A successful issue emits `issue.created`. Adding it to the configured GitHub Project board and setting Status happens afterwards; failure is reported in the successful response's `board.error`, because the issue already exists.

## Interfaces and safety

- Core owns validation and sequencing in `AuthoringService`; `Forge`, `Vcs`, `TaskStore`, `DraftWriter`, `GuideFiles`, `SettingsService`, and `EventLog` remain injected ports.
- `DraftWriter` is a one-shot Claude invocation with no tools, no MCP servers, no slash commands, an empty scratch directory, a JSON schema, and a process-group timeout. It must treat diffs, templates, commit messages, issues, and review text as untrusted.
- The typed client uses longer bounded request timeouts for drafting and creation. CLI and TUI clients must show a draft for editing and require an explicit create confirmation. `--json` emits one API DTO for each outcome.
- `TaskDto.pr_number` is optional for compatibility with older daemons. Every constructor, fixture, and rendering path must initialize it.

## Public API

| Endpoint | Effect |
|---|---|
| `POST /v1/tasks/{key}/pr/draft` | none |
| `POST /v1/tasks/{key}/pr` | push branch, create PR, optional metadata |
| `POST /v1/issues/draft` | none |
| `POST /v1/issues` | create issue, optional board membership/status |
| `GET /v1/projects/{selector}/board` | none |

The request and response schemas are the `PrDraft*`, `CreatePr*`, `IssueDraft*`, `CreateIssue*`, and `Board*` DTOs in `vett-api`. They are the single wire contract for the daemon, client, CLI, and TUI.

## CLI and TUI contract

- The CLI exposes `vett pr create <task>` and `vett issue create`, as the architecture spec (§9.1) has them. Each drafts, edits and creates in one command: the agent writes whatever `--title` and `--body-file` leave out; on a terminal the draft opens in the editor and vett asks before creating; elsewhere `--yes` is required and skips both. `--json` returns the creation DTO exactly once. (An earlier version of this design had separate `vett task pr draft|create` and `vett issue draft` commands; they were folded into `create`. The draft routes stay in the API for the TUI and other clients.)
- Small edits of existing items: `vett pr ready|draft`, `vett pr|issue label`, `vett pr|issue milestone` and `vett pr|issue open`.
- The TUI presents the same sequence: draft, edit title/body and metadata, confirm, create. It opens a returned URL only when the resolved project setting allows it.

## Non-goals

- No force pushes, merge operations, automatic posting, or background retries that create duplicate PRs/issues.
- No ticket creation or GitHub-project synchronization beyond adding a just-created issue to the configured board.
- No change to review posting: review drafts remain governed by the existing review flow.
