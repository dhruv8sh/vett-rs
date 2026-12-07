# Model routing and external model routers

Date: 2026-12-07
Status: draft, open questions at the end

## Goal

Two related things the user chose together:

1. **vett picks the model per job.** Routing rules choose the model (and optionally the
   effort) for each agent job from facts about it: its class, its diff size, its labels, its
   project. A cheap model takes small diffs and triage, a strong one takes large reviews and
   authoring. When a model fails with a rate limit, an overload or "model not available",
   vett falls back to the next model in the rule's chain.
2. **An external router or provider can serve it.** vett runs its agents through
   claude-code-router (`ANTHROPIC_BASE_URL`), a LiteLLM proxy, OpenRouter or Bedrock/Vertex.
   Each provider has a base URL and auth, configured once by the user. Models can be named
   with their provider, and their cost is tracked correctly. Claude's `total_cost_usd`
   uses Anthropic prices, which are wrong for other models.

## Today

- Each `AgentClass` has `agent.<class>.{agent,model,effort}` settings, which
  `SettingsService::profile` turns into an `AgentProfile`. Tasks, reviews and builds also
  go through `selection::resolve` (flag, chosen profile, project default, user default,
  built-in). Reviews freeze the model into `ReviewRun.model` at enqueue (`new_run`).
  pr_issue and helper use `AgentProfile` plus the request's `ProfileOverride`.
- `vett-agent-claude` passes `--model` (`build_args`, `advise_args`, author args), and the
  child inherits the daemon's environment. Bedrock/Vertex work only through
  `[agents] claude_user_settings = true` (the user's `env`/`apiKeyHelper`), which widens
  what a prompt-injected review can read. `vett-launch::claude_argv` passes `--model` to
  interactive sessions.
- `parse_usage` keeps `total_cost_usd` and only the costliest model of `modelUsage`.

So the model is fixed at enqueue, nothing looks at the job's size, a failed model is never
retried with another, and every agent talks to claude's own endpoint.

## Concepts

| Term | Meaning |
|---|---|
| **Provider** | A named endpoint plus auth, defined only in the user's routing file: base URL, how to get the key, extra non-secret env, the model for claude's background calls, and how its cost is priced. `anthropic` is built in: claude's own login, no changes. |
| **Model ref** | `provider::model`, or just `model` for the default provider. `ccr::openrouter,qwen/qwen3-coder`, `litellm::gpt-5`, `sonnet`. The part after `::` goes to `--model` unchanged. `::` appears in no known model id, unlike `:` (`deepseek-r1:free`, Bedrock `…-v1:0`) and `@` (Vertex `claude-sonnet-4@2025…`). |
| **Rule** | Match conditions that pick a model ref, plus an optional effort and fallback chain. |
| **Route decision** | The model that ran, the reason, the facts it matched on and every attempt. It is stored with the job and shown in the CLI and TUI. |

## Settings shape

### Routing files

Rules are structured, so they live in TOML files that are read for every job, as profiles
are. Changing them needs no daemon restart.

- **User:** `~/.config/vett/routing.toml` (next to `profiles/`, through `vett-paths`). It can
  hold `[providers.*]`, `[prices.*]` and `[[rule]]`.
- **Project:** `.vett/routing.toml` in the **registered clone**. It can hold only
  `[[rule]]`. A `providers` or `prices` table there is a parse error, and its rules can only
  name providers the user defined.

```toml
# ~/.config/vett/routing.toml
[providers.ccr]                      # claude-code-router on this machine
base_url = "http://127.0.0.1:3456"
api_key_env = "CCR_API_KEY"          # optional; the variable's name, never its value
small_model = "openrouter,qwen/qwen3-coder"   # ANTHROPIC_DEFAULT_HAIKU_MODEL
pricing = "table"                    # "table" (vett's prices) or "agent" (trust claude's)

[providers.litellm]
base_url = "https://llm.internal.example"
api_key_helper = "pass show work/litellm"     # a command printing the key

[providers.bedrock]                  # replaces claude_user_settings for Bedrock
env = { CLAUDE_CODE_USE_BEDROCK = "1", AWS_REGION = "eu-west-1", AWS_PROFILE = "work" }
pricing = "agent"

[prices."openrouter,qwen/qwen3-coder"]   # USD per million tokens (cache_* optional)
input = 0.20
output = 0.80

[[rule]]
name = "bots"
class = ["review"]
author = ["dependabot[bot]", "renovate[bot]"]
model = "haiku"
effort = "low"

[[rule]]
name = "small-review"
class = ["review"]
diff_lines = { max = 150 }
model = "ccr::openrouter,qwen/qwen3-coder"
fallback = ["sonnet"]

[[rule]]
name = "triage"
class = ["helper", "pr_issue"]
model = "haiku"
```

Rule keys: `name` (required, unique per file), match keys (all optional, ANDed; a list
matches any of its values): `class`, `project` (user file only), `repo`, `profile`,
`effort`, `labels`, `author`, `diff_lines = { min, max }`, `diff_files = { min, max }`.
Outputs: `model` (required), `effort`, and `fallback` (up to 2 model refs, so 3 attempts
in all). Unknown keys are an error, as in `Profile::parse`.

### Settings (database, layered as today)

- `routing.enabled` (bool, default `true`, project or global). Turns rules off without
  editing files.
- `routing.project_rules` (bool, default `true`, global only). Whether `.vett/routing.toml`
  files from clones are read at all.
- `agent.<class>.model` now accepts a model ref (`litellm::gpt-5`). `Kind::Text` validation
  already allows it; the provider name is checked when the job resolves.

### Profiles and per-start overrides

- Profiles (`Profile::parse`) gain `provider = "name"` (applies to the profile's model) and
  `route = false` (this profile's choices are final; no rules).
- `SelectionRequest` and `ProfileOverride` gain `provider` and `no_route`. CLI flags:
  `--provider NAME` and `--no-route`. `--model` accepts a model ref.

## Rule matching and precedence

Per field (model with its provider, then effort), the first level that sets it wins:

1. explicit flag or TUI pick,
2. the chosen profile (`--profile`),
3. **the first matching rule**: project rules in file order, then user rules in file order,
4. the remembered default profiles (project, then user),
5. built-in `agent.<class>.*`.

Levels 1–2 are *pinned*: rules never override what the user chose for this start. Rules
beat remembered defaults because a rule says "for jobs like this" and a default says
"otherwise"; a rule can match `profile = "strict"` to apply only under it. `--no-route`, a
profile with `route = false` or `routing.enabled = false` skip rules entirely.

A rule that sets only `model` leaves effort to levels 4–5. The `effort` match key sees the
effort resolved without rules. A condition whose fact is unknown never matches, so
`diff_lines` rules skip jobs without a diff.

Facts (`RouteFacts`) per class:

| Class | Diff facts | Other facts | Routed when |
|---|---|---|---|
| review | `git diff --numstat base...head` of the fetched PR | repo, labels, author, profile, effort | at **start**, after fetch (in `review_fetched`) |
| pr_issue | numstat of `Vcs::compare` (PR); none for issues | repo | at the request |
| helper (base pick) | none | repo | at the request |
| launch | none | profile, effort | when the daemon builds `TaskLaunchPlanDto` |
| build, planning | none | (no agent runs yet; rules are kept for later) | n/a |

Reviews route at start, not enqueue: the diff is only known then, and a run queued before
a restart still routes correctly. Enqueue stores the pinned choices; queued runs show
`model: routed at start`.

## Fallback

A chain is `[rule model, fallback...]`, or a single pinned or default model (no fallback).
For each attempt:

- When the next chain entry is on the same provider, it is also passed as claude's own
  `--fallback-model`, which switches models inside the run when the primary is overloaded.
- When the run fails, the adapter classifies the failure (`ModelFailure`) from the JSON
  `result`/`is_error` and the stderr tail: `RateLimited` (429, `rate_limit_error`),
  `Overloaded` (529, `overloaded_error`), `ModelUnavailable` (404 or `not_found_error`
  naming the model, a router's "model not found"), `ProviderUnreachable` (connection
  refused or DNS failure to the base URL). Anything else, timeouts included, is not
  classified and fails the job as today.
- A classified failure with chain entries left starts the next attempt (after
  `retry-after` for `RateLimited`, capped at 60 s). At most 3 attempts.
- Each attempt's usage is its own cost entry. The cap is checked only before the first
  attempt, as running jobs finish today.
- Fallback crosses providers only to a model the chain names explicitly, because the
  provider decides who receives the code.

Reviews, drafts and base picks are read-only, so rerunning them is safe. Interactive
launches get no fallback (no `-p`, so no `--fallback-model`); the session shows the error.

## Provider configuration

The claude process gets a provider as **one `--settings` JSON argument** that vett
generates from the user's routing file:

```json
{"env": {"ANTHROPIC_BASE_URL": "http://127.0.0.1:3456",
         "ANTHROPIC_DEFAULT_HAIKU_MODEL": "openrouter,qwen/qwen3-coder"},
 "apiKeyHelper": "printenv CCR_API_KEY"}
```

- `api_key_env = "NAME"` becomes the helper `printenv NAME`, run in claude's own environment
  (the daemon's for background jobs, the terminal's for launches). claude sends the
  helper's output as `X-Api-Key` and `Authorization: Bearer`, which claude-code-router,
  LiteLLM and OpenRouter accept.
- **No secret is stored or passed in argv.** A literal `api_key`, or an `env` name
  containing `KEY`, `TOKEN`, `SECRET` or `PASSWORD`, is a parse error that points to the
  two options.
- With a router provider, vett removes `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN` and
  `CLAUDE_CODE_OAUTH_TOKEN` from the child (`env -u` for launches), so Anthropic
  credentials never reach a third party.
- `base_url` must be `https://`; `http://` is allowed only for loopback hosts.
- Flag settings beat the user's settings file, so a provider also wins when
  `claude_user_settings` is on.
- Launches: `TaskLaunchPlanDto` carries the non-secret runtime (`ProviderRuntimeDto`), and
  `vett-launch` adds it to the argv. The CLI never parses routing files.

Task 0 of the plan first checks that claude honours `--settings` under
`--setting-sources ""`, and that `apiKeyHelper` wins over a stored OAuth login. If not,
background jobs get the env set on the child and vett runs the helper itself.

## Cost accounting

- `parse_usage` keeps the per-model breakdown of `modelUsage` (`inputTokens`,
  `outputTokens`, `cacheReadInputTokens`, `cacheCreationInputTokens`, `costUSD`) in a new
  `AgentUsage.models: Vec<ModelUsage>`. A routed run often uses two models (main and small).
- Pricing is per model line, the first of:
  1. a `[prices."provider::model"]` entry, then `[prices."model"]`;
  2. claude's `costUSD`, when the provider is `anthropic` or has `pricing = "agent"`;
  3. otherwise the line is **unpriced**: tokens are recorded and its cost is 0.
- `CostEntry` gains `provider`, `priced: Priced { Agent, Table, Partial, Unpriced }` and
  `route` (the rule name). `cost_micros` is the priced sum; totals and the cap use it.
- `vett cost --by provider` is new; `--by model` keys become `provider::model`; reports
  count unpriced calls.
- Unpriced calls count as $0 against the cap. With a cap set, the day's first one emits
  `cost.unpriced` (see open questions).

## Security

- **The review agent still never loads settings from the untrusted checkout.**
  `--setting-sources` stays `""` (or `user` when opted in), `--strict-mcp-config` stays,
  and the only new input is the `--settings` JSON, built by vett from the user's routing
  file.
- Routing files come only from the user's config dir and the **registered clone**, through
  `SelectionFiles` and its protections (no symlink escapes, size cap, no hidden characters,
  vett's own dirs refused). A PR that adds `.vett/routing.toml` does not affect its own
  review, as with profiles.
- Project rules only pick among the user's providers. They cannot define a base URL, env,
  helper or price. Otherwise anyone who could merge into a project could send the user's
  agents, and the code they read, to their own endpoint. `routing.project_rules = false`
  turns project rules off entirely.
- `api_key_helper` is a shell command from the user's own file, trusted like `apps.*`.
  `describe_args` keeps logging argv, `--settings` included (it holds no secret). Helper
  output is never logged.
- With Bedrock/Vertex as providers, users can turn `claude_user_settings` back off.

## CLI and TUI: which model ran, and why

- Each routed job stores a `RouteDecision`: model ref, effort, source (`flag`,
  `profile <name>`, `rule <name> (project|user)`, `default profile <name>`,
  `setting agent.review.model`, `agent default`), the facts used, and its attempts.
- `vett review show`: `model: sonnet (rule small-review, user; 42 lines, 3 files)`, or
  `sonnet (fallback after ccr::…: rate limited)`. `vett review list` gets a `model` column;
  `--json` carries the whole decision. `--dry-run-selection` prints the route too.
- `vett route list`: both files' rules with origin and parse errors, and the providers (key
  sources by name only). `vett route explain --class review --pr owner/repo#12` (or
  `--diff-lines N`, …): the matching rule and why each earlier one missed. No agent runs.
- `vett provider list`; `vett provider check NAME [--yes]` makes one tiny `claude -p` call
  through the provider and asks first.
- TUI: a model column in Reviews, the decision and attempts in the review detail, the route
  in the start dialogs' preview line (`routed at start (2 rules depend on the diff)`), and a
  read-only Routing section in Settings. Fallbacks appear in the event log
  (`agent.fallback`).

## Errors

A broken routing file, or a rule or flag naming an unknown provider, fails the job with a
validation error naming the file and line, as a broken profile does. vett never silently
skips a broken file. A key variable missing from the daemon's environment shows as claude's
auth error; the adapter maps "apiKeyHelper failed" to `Auth`, with a hint pointing to
`vett provider check`.

## Migration

Without a routing file nothing changes: no rules, no providers, `agent.<class>.model` works
as before, and existing cost rows read as `provider = anthropic, priced = agent`. Store
migrations add the new columns with those defaults. `claude_user_settings` stays. The README
shows the Bedrock provider as the recommended replacement.

## Non-goals

- vett is not a router or proxy: no HTTP server, no request translation, no load balancing
  or latency-based picking. claude-code-router, LiteLLM and OpenRouter do that.
- Routing by an LLM judging the diff, or by past review quality.
- Agents other than Claude Code (`agent.<class>.agent` stays `claude`).
- Switching models mid-run beyond claude's own `--fallback-model`.
- Fetching prices online (for example OpenRouter's model list).
- Storing secrets in any form.

## Open questions

1. Should rules beat the **remembered default profiles** (proposed), or only the built-in
   settings? The proposal means a default profile's `model` is shadowed by any matching rule.
2. Should **project rules** (`.vett/routing.toml` in the clone) be on by default (proposed),
   or opt-in per project?
3. **Unpriced calls and the cap:** count them as $0 with a warning (proposed), or refuse
   background calls through an unpriced model while a cap is set?
4. Should fallback also cover **timeouts** and generic 5xx? Proposed: no, because a slow
   router would double the wait.
5. **Cross-provider fallback** only when listed explicitly (proposed), or never?
6. Is **changed lines plus files** the right diff measure, or should rules also match paths
   (`paths = ["migrations/**"]`), which needs a glob crate?
7. Should **interactive launches** follow rules at all, or only flags and profiles?
