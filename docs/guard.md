# vett guard

The vett guard is a Claude Code hook (`~/.claude/hooks/vett/guard.lua`, rules in
`~/.claude/hooks/vett/rules.lua`) that blocks the raw `git` and `gh` commands vett covers and
names the vett command to use instead. It lives outside this repository; check it with
`lua ~/.claude/hooks/vett/guard.lua global self-test`.

| Raw command | Rule | Use instead |
|---|---|---|
| `git checkout -b`, `git switch -c`, `git branch <name>` | `new-branch`, `branch-create` | `vett task new "<title>"` |
| `git worktree add` / `remove` / `prune` | `worktree-add`, `worktree-remove` | `vett task new`, `vett review checkout <pr>` (a PR head), `vett task abandon`, `vett task prune` |
| `gh pr create` | `pr-create` | `vett pr create <task>` |
| `gh pr ready` | `pr-ready` | `vett pr ready` / `vett pr draft` |
| `gh pr merge` | `pr-merge` | `vett pr merge <number\|task>` |
| `gh pr\|issue edit --add-label/--remove-label` | `item-labels` | `vett pr label` / `vett issue label` |
| `gh pr\|issue edit --milestone` | `item-milestone` | `vett pr milestone` / `vett issue milestone` |
| `gh issue create` | `issue-create` | `vett issue create` |
| `gh pr review` | `pr-review` | `vett review start` → `show` / `edit` / `post` |
| `gh pr\|issue view --web` | `open-in-browser` | `vett pr open` / `vett issue open` |
| `gh api` writes to `…/milestones` | `milestone-write` | `vett milestone …` |
| `gh label create` | `label-create` | `vett label create <name> [--color] [--description]` |
| `gh label list` | `label-list` | `vett label list` |
| `gh api` writes to `…/sub_issues`, `…/sub_issue`; GraphQL `addSubIssue` / `removeSubIssue` | `sub-issue-write` | `vett issue parent <child> <parent\|--none>` |
| `gh api` writes to `…/dependencies/blocked_by`; GraphQL `addBlockedBy` / `removeBlockedBy` | `dependency-write` | `vett issue block <n> --by <m> [--unblock]` |
| `gh project item-edit --single-select-option-id` (board Status) | `board-status` | `vett issue status` / `vett pr status` |

Read-only `gh api` calls (no method, fields or input; or `-X GET`), GraphQL queries, and
reordering sub-issues (`…/sub_issues/priority`, which vett does not cover yet) stay allowed.
The guard cannot tell a Status edit from another single-select field; for another field, end
the command with `# vett-guard: allow <reason>`.
