# Model Routing Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** vett picks the model for each agent job from routing rules (class, diff size,
labels, author, project, profile, effort), with fallback on rate limits, overloads and
unavailable models. It can run agents through external providers and routers
(claude-code-router, LiteLLM, OpenRouter, Bedrock/Vertex) and prices their cost correctly.

**Architecture:** A pure `vett-core::routing` module parses routing files, matches rules and
prices usage. `RoutingService` loads the user's and the registered clone's
`routing.toml` through `SelectionFiles` and turns a job's facts into a `RouteDecision`.
Jobs (reviews at start, PR/issue drafts, base picks, launches) ask it for a decision and
run an attempt loop over the decision's chain. The claude adapter turns a provider into one
`--settings` JSON argument and strips Anthropic credentials from the child. It classifies
failures (`ModelFailure`) and reports per-model usage. `CostService` prices each model line
from the price table, or trusts claude's `costUSD`. The CLI and TUI show the decision.

**Tech Stack:** Rust workspace, tokio, axum, serde/toml, rusqlite, ratatui, clap. Build and
test with `justrust` (never bare cargo for check/test/clippy; `cargo fmt` is fine).

**Spec:** `docs/superpowers/specs/2026-12-07-vett-model-routing-design.md`

## Global Constraints

- `justrust check|test|clippy` with cargo's arguments. Run `cargo fmt --all` before each
  commit. `justrust clippy --workspace --all-targets -- -D warnings` must pass at the end of
  each task.
- Follow existing patterns: pure types in `vett-core/src/*.rs`, services in
  `vett-core/src/services/`, ports in `vett-core/src/ports.rs`, fakes in
  `crates/vett-testkit/src/fakes.rs`, DTOs in `crates/vett-api/src/dto.rs`, route constants
  in `crates/vett-api/src/routes.rs`, daemon routes in `crates/vett-daemon/src/routes/`,
  conversions in `crates/vett-daemon/src/convert.rs`, store migrations appended to
  `MIGRATIONS` in `crates/adapters/vett-store-sqlite/src/lib.rs`.
- Names: model ref separator `::`; built-in provider `anthropic`; files `routing.toml`
  (user config dir) and `.vett/routing.toml` (registered clone); settings
  `routing.enabled`, `routing.project_rules`; event kinds `agent.fallback`,
  `cost.unpriced`; a chain (model plus fallbacks) has at most 3 entries, so a job makes at
  most 3 attempts.
- Precedence per field: flag > chosen profile > first matching rule (project file, then user
  file) > remembered default profiles > `agent.<class>.*`. Levels 1–2 are pinned.
- Never: a secret in a setting, a file, argv or a log; a provider, env, helper or price from
  a project file; any file from a PR checkout, task worktree or vett's own dirs.
- Commit messages: conventional (`feat(core): …`).

---

### Task 0: Spike — confirm claude's behaviour (no production code)

**Files:** none committed except notes in this plan's checkboxes. Use a scratch dir.

Check the claude behaviours the design relies on, against the installed `claude` and a tiny
local endpoint that logs request headers and answers 529, 429 or 404 on demand.

- [ ] `claude -p --setting-sources "" --settings '{"env":{"ANTHROPIC_BASE_URL":"http://127.0.0.1:PORT"},"apiKeyHelper":"printf test-key"}' "hi"`
  reaches the fake endpoint, with `x-api-key: test-key` and/or `Authorization: Bearer test-key`.
- [ ] With the user logged in through OAuth and `ANTHROPIC_API_KEY` unset by `env -u`, the
  request to the fake endpoint carries **no** OAuth token, only the helper's key.
- [ ] `--fallback-model` is accepted with `-p`, and switches on a 529 from the fake.
- [ ] Record the exact `result`/stderr text for 429, 529, 404-model and connection refused
  (these become the classifier's test fixtures in Task 6).
- [ ] Record what `modelUsage` keys and `costUSD` look like for an unknown model name.

**Verification:** every box ticked, with the observed outputs saved as Task 6's fixtures
in `crates/adapters/vett-agent-claude/src/fixtures/`. If the first or second box fails,
note it here and build Task 5 on the spec's fallback (env on the child, helper run by vett).

### Task 1: Core routing types and file parsing

**Files:**
- Create: `crates/vett-core/src/routing.rs`; register it in `crates/vett-core/src/lib.rs`.
- Test: unit tests in the same file (the `selection.rs` style).

**Produces:**
```rust
pub const DEFAULT_PROVIDER: &str = "anthropic";
pub const MAX_CHAIN: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProviderName(String);          // [A-Za-z0-9_-]+, not "anthropic" when defined

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModelRef { pub provider: ProviderName, pub model: String }
impl FromStr for ModelRef { /* "p::m" or "m" (provider anthropic); model non-empty, no whitespace, not starting with '-' */ }
impl Display for ModelRef { /* "m" for anthropic, else "p::m" */ }

pub enum Pricing { Agent, Table }
pub struct Provider { pub name: ProviderName, pub base_url: Option<Url-as-String>, pub api_key_env: Option<String>,
                      pub api_key_helper: Option<String>, pub small_model: Option<String>,
                      pub env: BTreeMap<String, String>, pub pricing: Pricing }
pub struct Price { pub input: f64, pub output: f64, pub cache_read: f64, pub cache_write: f64 } // USD / Mtok
pub struct Range { pub min: Option<u64>, pub max: Option<u64> }
pub enum RuleOrigin { Project, User }
pub struct Rule { pub name: String, pub origin: RuleOrigin, pub class: Vec<AgentClass>, pub project: Vec<String>,
                  pub repo: Vec<RepoSlug>, pub profile: Vec<ProfileName>, pub effort: Vec<String>,
                  pub labels: Vec<String>, pub author: Vec<String>, pub diff_lines: Option<Range>,
                  pub diff_files: Option<Range>, pub model: ModelRef, pub effort_out: Option<String>,
                  pub fallback: Vec<ModelRef> }
pub struct UserRouting { pub providers: BTreeMap<ProviderName, Provider>, pub prices: BTreeMap<String, Price>, pub rules: Vec<Rule> }
pub struct ProjectRouting { pub rules: Vec<Rule> }
pub fn parse_user(text: &str) -> Result<UserRouting, String>;
pub fn parse_project(text: &str) -> Result<ProjectRouting, String>;
```
Wire structs use `#[serde(deny_unknown_fields)]` like `selection::Wire`. Refused, each with
an error naming the key: hidden characters; a provider `api_key`, and `env` names
containing `KEY`/`TOKEN`/`SECRET`/`PASSWORD` (case-insensitive), both with a hint naming
`api_key_env`/`api_key_helper`; both of those set at once; a `base_url` that is not
`https://` (`http://` only for `127.0.0.1`, `[::1]`, `localhost`); efforts outside
`settings::EFFORTS`; classes `AgentClass::from_str` rejects; `fallback.len() >= MAX_CHAIN`;
duplicate rule names; negative or non-finite prices. `parse_project` also refuses
`providers`, `prices` (only the user's file may define them) and the `project` match key.

- [ ] Write failing tests: `ModelRef` parse/display round-trips (`sonnet`,
  `ccr::openrouter,qwen/qwen3-coder`, `litellm::gpt-5`, `deepseek/deepseek-r1:free` stays one
  model, `bad name::x` refused, `::x` and `p::` refused). `parse_user` covers every rule above.
  `parse_project` refuses providers, prices and `project`.
- [ ] Implement.
- [ ] `justrust test -p vett-core routing`; clippy; commit `feat(core): routing types and files`.

### Task 2: Rule matching and pricing (pure)

**Files:** `crates/vett-core/src/routing.rs` (continued); `crates/vett-core/src/cost.rs`.

**Produces:**
```rust
pub struct DiffStat { pub files: u64, pub added: u64, pub removed: u64 }   // lines() = added + removed
pub struct RouteFacts { pub class: AgentClass, pub project: Option<String>, pub repo: Option<RepoSlug>,
                        pub profile: Option<ProfileName>, pub effort: Option<String>, pub labels: Vec<String>,
                        pub author: Option<String>, pub diff: Option<DiffStat> }
pub enum ChoiceSource { Flag, Profile(ProfileName), Rule { name: String, origin: RuleOrigin },
                        DefaultProfile(ProfileName), Setting(String /*key*/), AgentDefault }
pub struct Pinned { pub model: Option<ModelRef>, pub effort: Option<String>, pub source: Option<ChoiceSource> }
pub struct Fallbacks { pub model: Option<ModelRef>, pub effort: Option<String>, pub source: ChoiceSource } // levels 4–5
pub struct RouteDecision { pub model: Option<ModelRef>, pub effort: Option<String>, pub source: ChoiceSource,
                           pub chain: Vec<ModelRef>, pub facts: RouteFacts, pub attempts: Vec<Attempt> }
pub struct Attempt { pub model: Option<ModelRef>, pub outcome: AttemptOutcome, pub cost_micros: Option<u64> }
pub enum AttemptOutcome { Ok, Failed(ModelFailure), Error }
#[derive(Copy, ..)] pub enum ModelFailure { RateLimited, Overloaded, ModelUnavailable, ProviderUnreachable }

/// Why each rule before the match did not match (for `route explain`).
pub struct RuleMiss { pub rule: String, pub origin: RuleOrigin, pub reason: String }
pub fn route(project: &[Rule], user: &[Rule], facts: &RouteFacts, pinned: &Pinned,
             fallbacks: &Fallbacks, enabled: bool) -> (RouteDecision, Vec<RuleMiss>);
pub fn price_line(line: &ModelUsage, provider: &ProviderName, routing: &UserRouting) -> (u64 /*micros*/, Priced);
```
Matching per the spec: all conditions ANDed, lists OR, an unknown fact never matches,
project rules before user rules, first match wins. Per field, the pinned value wins over the
rule, and the rule wins over `fallbacks`. The chain is `[model] + rule.fallback` only when
the model came from the rule, else `[model]`. When the model is `None` (the agent's
default), the chain is empty and the job passes no `--model`.

In `cost.rs`, add `ModelUsage { model, input_tokens, output_tokens, cache_read_tokens,
cache_write_tokens, cost_micros }`, `AgentUsage.models: Vec<ModelUsage>`
(`#[serde(default)]`) and `pub enum Priced { Agent, Table, Partial, Unpriced }`. `price_line`:
the price of `provider::model`, else of `model`; else, for `anthropic` or
`pricing = "agent"`, the line's claude cost; else 0 and `Unpriced`. Table math uses
micro-dollars per token, rounded once per line.

- [ ] Table-driven tests for `route`: each match key alone; AND across keys; unknown diff
  skips `diff_lines` rules; project before user; pinned model with a rule effort; pinned
  effort with a rule model; `enabled = false`; chain only from rule-sourced models; misses
  explain each rule (`class review ≠ helper`, `diff 312 lines > max 150`, `no diff`).
- [ ] `price_line` tests: exact provider key beats the bare model key; agent pricing;
  `Unpriced`; cache tokens priced.
- [ ] `justrust test -p vett-core`; clippy; commit `feat(core): route matching and pricing`.

### Task 3: Settings, profiles and selection levels

**Files:**
- `crates/vett-core/src/settings.rs`: new `Section::Routing` (add it to `Section::ALL`,
  `as_str`, `title`); defs `routing.enabled` (Bool, true) and `routing.project_rules`
  (Bool, true, description says global only). `AgentProfile` gains
  `provider: Option<ProviderName>` and `fallback_model: Option<String>`, both filled by the
  routing service, not by settings. `ProfileOverride` gains `provider: Option<String>` and
  `no_route: bool`. `AgentProfile::with` checks a `provider` override as a `ProviderName`,
  and a model override as a `ModelRef`.
- `crates/vett-core/src/selection.rs`: `Wire` and `Profile` gain `provider` and
  `route: Option<bool>`. `SelectionRequest` gains `provider` and `no_route`.
  `ResolvedSelection` gains `pinned: Pinned`, `fallbacks: Fallbacks` and `route: bool`
  (false when `no_route`, or when the deciding profile has `route = false`). `resolve`
  fills `pinned` from levels 1–2 and `fallbacks` from 3–5, and keeps `model`/`effort`
  as today, so a caller that ignores routing sees no change.
- `crates/vett-core/tests/selection.rs` and `tests/settings.rs`: extend.

- [ ] Tests: the existing `keys_are_unique_and_profiles_complete` still passes, and the
  new defaults validate. `Profile::parse` accepts `provider`/`route` and refuses a bad
  provider name. `resolve` puts a flag model into `pinned` with `ChoiceSource::Flag`, a
  chosen profile's into `pinned` with `Profile(name)`, and a remembered default's into
  `fallbacks` with `DefaultProfile(name)`; `no_route` and `route = false` clear `route`.
- [ ] `justrust test -p vett-core`; clippy; commit `feat(core): routing settings and selection levels`.

### Task 4: Reading routing files (`SelectionFiles`)

**Files:**
- `crates/vett-core/src/ports.rs`: in `SelectionFiles`, add
  ```rust
  /// The user's `routing.toml` and, with `project`, the clone's `.vett/routing.toml`:
  /// each `None` when absent, else its path and text (size-capped, hidden characters refused).
  async fn routing_files(&self, project: Option<&Path>) -> Result<RoutingFiles, PortError>;
  pub struct RoutingFiles { pub user: Option<(PathBuf, String)>, pub project: Option<(PathBuf, String)> }
  ```
- `crates/vett-paths/src/lib.rs`: `UserDirs.routing = <config>/routing.toml`.
- `crates/vett-daemon/src/selection_fs.rs`: implement with the same guards as profiles (the
  `own`-dir refusal, no symlink escapes, `MAX_SELECTION_FILE_BYTES`).
- `crates/vett-testkit/src/fakes.rs`: the fake `SelectionFiles` gets settable routing texts.

- [ ] Adapter tests (temp dirs, like the existing `selection_fs.rs` tests): both files
  found; absent gives `None`; a symlink to outside the clone is refused; a clone inside
  vett's own dirs is refused; oversized and hidden-character files are refused.
- [ ] `justrust test -p vett-daemon selection_fs -p vett-paths`; clippy; commit
  `feat(daemon): read routing files`.

### Task 5: `RoutingService`

**Files:**
- Create: `crates/vett-core/src/services/routing.rs`; register it in `services/mod.rs`.
- Wire it in `crates/vett-daemon/src/state.rs` (`AppState.routing: Arc<RoutingService>`).

**Produces:**
```rust
pub struct RoutingService { files: Arc<dyn SelectionFiles>, settings: Arc<SettingsService>, store: Arc<dyn Store> }
pub struct Routed { pub decision: RouteDecision, pub misses: Vec<RuleMiss> }
/// Parses the files (errors name the file), applies `routing.enabled` (project scope) and
/// `routing.project_rules` (global), checks that every provider named by the chain exists.
pub async fn decide(&self, project: Option<ProjectId>, facts: RouteFacts, pinned: Pinned,
                    fallbacks: Fallbacks, route: bool) -> CoreResult<Routed>;
/// The non-secret runtime of `provider` (None for anthropic).
pub async fn runtime(&self, provider: &ProviderName) -> CoreResult<Option<ProviderRuntime>>;
pub async fn user_routing(&self) -> CoreResult<UserRouting>;           // for pricing and listings
pub async fn catalog(&self, project: Option<ProjectId>) -> CoreResult<RoutingCatalog>; // rules, providers, errors

// in routing.rs (pure, so adapters and DTOs share it)
pub struct ProviderRuntime { pub name: ProviderName, pub settings_json: String, pub unset_env: Vec<String> }
pub fn runtime_of(p: &Provider) -> ProviderRuntime;
```
`runtime_of` builds `{"env": {...}, "apiKeyHelper": ...}`: `ANTHROPIC_BASE_URL` from
`base_url`, `ANTHROPIC_DEFAULT_HAIKU_MODEL` and `ANTHROPIC_SMALL_FAST_MODEL` from
`small_model`, the provider's `env`, and `printenv NAME` for `api_key_env`. `unset_env` is
`ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN` and `CLAUDE_CODE_OAUTH_TOKEN` (only when a key
source or `base_url` is set; Bedrock/Vertex providers keep the user's AWS/GCP env).
A project file that fails to parse is an error only when `routing.project_rules` is on.

- [ ] Service tests with testkit fakes: no files gives a decision equal to the
  `fallbacks`; project rules ignored with `routing.project_rules = false`;
  `routing.enabled = false` per project; unknown provider in a project rule is `Invalid`
  naming the file; `runtime_of` JSON exact (key order stable via `BTreeMap`) and never
  containing a key value; `unset_env` rules.
- [ ] `justrust test -p vett-core routing`; clippy; commit `feat(core): routing service`.

### Task 6: Claude adapter: provider, fallback model, failure class, per-model usage

**Files:** `crates/adapters/vett-agent-claude/src/lib.rs`, `advise.rs`, `author.rs`,
`src/tests.rs`, and new `src/fixtures/` (from Task 0).

- `ReviewSpec` (`crates/vett-core/src/review.rs`) gains
  `provider: Option<ProviderRuntime>` and `fallback_model: Option<String>`, both
  `#[serde(default)]`. `AgentProfile` already carries them (Task 3).
- `build_args`, `advise_args` and the author args: after `--model`, push
  `--fallback-model M` when set, and `--settings <settings_json>` when a provider is set.
  `--setting-sources` and `--strict-mcp-config` stay exactly as they are.
- Spawning (`ReviewAgent::start` and `run_once`): `cmd.env_remove(v)` for each `unset_env`.
- `parse_usage` fills `AgentUsage.models` from every `modelUsage` entry. `model` stays the
  costliest, for old readers.
- New `pub fn classify_failure(stdout: &str, stderr_tail: &str) -> Option<ModelFailure>`,
  conservative and matched on the Task 0 fixtures: `429`/`rate_limit_error` →
  `RateLimited`; `529`/`overloaded_error` → `Overloaded`; `404`/`not_found_error` with
  "model", or "model not found"/"Invalid model" → `ModelUnavailable`;
  `ECONNREFUSED`/"Connection error"/"getaddrinfo" → `ProviderUnreachable`. Timeouts → `None`.
- Reporting: `StartedReview` (`review.rs`) gains `failure: FailureSlot`
  (`Arc<Mutex<Option<ModelFailure>>>`), filled in `finish` next to `usage`.
  `PortError` (`crates/vett-core/src/error.rs`) gains
  `#[serde(default, skip_serializing_if = "Option::is_none")] pub model_failure: Option<ModelFailure>`
  plus `with_model_failure()`. Update the two struct-literal sites; `parse_suggestion` and
  the author parse set it on failure. An "apiKeyHelper" failure in stderr maps to
  `PortErrorKind::Auth` with the hint `vett provider check <name>`.

- [ ] Fake-claude tests (`tests.rs` helpers that record argv; extend the script to also
  write `env` to a file): `--settings` JSON present and exact; `--setting-sources ""`
  unchanged with a provider; `ANTHROPIC_API_KEY` absent from the child env with a router
  provider and present without one; `--fallback-model` passed; no `--settings` for
  anthropic.
- [ ] `classify_failure` on every fixture, plus negative cases (a normal `is_error` text and
  a timeout give `None`). `parse_usage` with two `modelUsage` entries fills both lines.
- [ ] Update `FakeReviewAgent`, `FakeBaseAdvisor` and `FakeDraftWriter`
  (`crates/vett-testkit/src/fakes.rs`) to script a sequence of outcomes per call:
  `Ok(usage)` or `Fail(ModelFailure, usage)`. Record the model and provider each call got.
- [ ] `justrust test -p vett-agent-claude -p vett-testkit`; clippy; commit
  `feat(claude): providers, fallback model and failure classes`.

### Task 7: Diff stats for routing facts

**Files:**
- `crates/vett-core/src/ports.rs`: `Vcs::diff_stat(&self, root: &Path, base: &str, head: &str) -> Result<DiffStat, PortError>`.
- `crates/adapters/vett-vcs-git/src/lib.rs`: `git -C root diff --numstat base...head`;
  binary files (`-\t-`) count as files with 0 lines. `compare` fills a new
  `Comparison.numstat: Option<DiffStat>` (`crates/vett-core/src/authoring.rs`) the same way,
  counting the whole diff rather than the truncated text.
- `crates/vett-testkit`: the fake `Vcs` returns a configurable `DiffStat`.

- [ ] vcs-git tests: a repo with a two-file change (one binary) gives `files 2` and the
  exact added/removed counts; `compare` fills `numstat` even when `diff_truncated`.
- [ ] `justrust test -p vett-vcs-git`; clippy; commit `feat(vcs): diff stats`.

### Task 8: Cost entries with provider and pricing

**Files:** `crates/vett-core/src/cost.rs`, `crates/vett-core/src/services/costs.rs`,
`crates/adapters/vett-store-sqlite/src/lib.rs`, `crates/vett-api/src/dto.rs`
(`COST_GROUPS`, the cost DTOs), `crates/vett-core/src/event.rs`.

- `CostEntry` gains `provider: ProviderName` (default `anthropic`), `priced: Priced` and
  `route: Option<String>`. `CostService::record` takes the provider and the rule name, and
  prices `usage.models` with `routing::price_line` against
  `RoutingService::user_routing()`. With no lines (old claude), it falls back to
  `usage.cost_micros`, priced as `Agent` for anthropic and `Unpriced` otherwise.
  `cost_micros` stores the priced sum. `Priced` is `Partial` when some lines are unpriced.
- `CostGroup::Provider` (`"provider"`); `CostGroup::Model` keys become `ModelRef` display
  strings. `CostRow` gains `unpriced_calls`.
- With a cap set, the first `Unpriced`/`Partial` entry of the local day emits
  `EventKind::CostUnpriced` (`cost.unpriced`), once per day, remembered in `StateStore` like
  `cost.cap_notified.*`.
- Store migration: one `ALTER TABLE cost_entries ADD COLUMN` each for
  `provider TEXT NOT NULL DEFAULT 'anthropic'`, `priced TEXT NOT NULL DEFAULT 'agent'` and
  `route TEXT`; `insert_cost`/`list_costs` read and write them.
- `crates/vett-testkit/src/contract.rs`: extend the `CostStore` contract.

- [ ] Tests: `aggregate` by provider; unpriced counts; `record` prices a two-line usage (one
  table, one agent) to the exact micro-dollar; a router model with no price is `Unpriced`
  at $0 and emits `cost.unpriced` once a day only when a cap is set; old rows read as
  `anthropic`/`agent`.
- [ ] `justrust test -p vett-core -p vett-store-sqlite -p vett-testkit`; clippy; commit
  `feat(cost): price routed models`.

### Task 9: Reviews: route at start, attempt loop, record the decision

**Files:** `crates/vett-core/src/services/reviews.rs`, `crates/vett-core/src/review.rs`,
`crates/vett-core/src/event.rs`, `crates/adapters/vett-store-sqlite/src/lib.rs`,
`crates/vett-daemon/src/state.rs` (pass `RoutingService` to `ReviewService::new`).

- `ReviewRun` gains `pinned: Pinned`, `defaults: Fallbacks`, `labels: Vec<String>` and
  `route: Option<RouteDecision>` (all `#[serde(default)]`). `new_run` fills the first three
  from the selection and the `ReviewRequest`, so a run started after a restart routes the
  same way. `run.model` becomes the last attempt's model, kept for old readers.
- `review_fetched`: after `add_detached_worktree`, call `vcs.diff_stat(root, &base, &head)`
  (a failure gives `diff: None`, not a failed review), build `RouteFacts` from the run, call
  `routing.decide`, and save the decision on the run before the agent starts.
- `run_agent` becomes an attempt loop over `decision.chain` (one attempt without `--model`
  when it is empty). It sets `spec.model`, `spec.provider` (`routing.runtime`) and
  `spec.fallback_model` (the next entry, if it is on the same provider). After `done` it
  reads `usage` and `failure`. On a classified failure with entries left and no cancel
  requested, it records the attempt's cost (`CostService::record` with provider and rule,
  Task 8), emits `EventKind::AgentFallback`
  (`agent.fallback`, payload `{job, from, to, failure}`), waits out `retry-after` for
  `RateLimited` (capped at 60 s, cancellable), and starts again.
- `finish` records the last attempt as today; `run.cost_micros` is the sum of all
  attempts. The `review.started` payload gains `model`, `provider` and `rule`.
- Store: a migration with one `ALTER TABLE reviews ADD COLUMN … TEXT` each for `route`,
  `pinned`, `defaults` and `labels` (JSON), read and written by the review row mapping.

- [ ] Service tests (`crates/vett-core/tests/reviews.rs`, with fakes): a pinned model is
  never routed; a `diff_lines` rule picks by the fake `DiffStat`; `diff_stat` failure falls
  through to non-diff rules; `Overloaded` then success makes two cost entries, an
  `agent.fallback` event, and two attempts in the decision with `run.model` = the second; a
  cross-provider entry is used only when listed; the chain is exhausted after 3 attempts; a
  cancel during the retry wait ends as `Cancelled`; an unclassified failure does not retry;
  a queued run reloaded from the store routes the same way.
- [ ] Store test (`crates/adapters/vett-store-sqlite/tests/store.rs`): round-trip of
  `route`/`pinned`; old rows read as `None`/default.
- [ ] `justrust test -p vett-core -p vett-store-sqlite`; clippy; commit
  `feat(reviews): route reviews at start with fallback`.

### Task 10: PR/issue drafts and base picks

**Files:** `crates/vett-core/src/services/costs.rs` (`MeteredAdvisor`, `MeteredWriter`),
`crates/vett-core/src/services/authoring.rs`, `crates/vett-core/src/services/base.rs`,
`crates/vett-daemon/src/routes/authoring.rs`, `crates/vett-daemon/src/routes/tasks.rs`.

- Replace the profile building in `routes/authoring.rs::profile` and `suggest_base` with
  `routing.decide`. `pinned` comes from the request's `ProfileOverride` (flag);
  `fallbacks` comes from `SettingsService::profile` (`ChoiceSource::Setting`). Facts: class,
  project, repo; for `plan_pr`, `Comparison.numstat`, which means deciding after the
  compare, so `AuthoringService::plan_pr` takes a `decide` closure that receives the
  `Comparison`.
- `MeteredAdvisor`/`MeteredWriter` become `RoutedAdvisor`/`RoutedWriter`. They hold the
  decision and the `RoutingService`, and loop over the chain: per attempt they set
  `AgentProfile.model/provider/fallback_model`, call the inner port, record the cost, and
  continue on `Err(e)` with `e.model_failure.is_some()` while entries remain (with the same
  `agent.fallback` event). They return the final result plus the decision.
- `PrDraftDto`, the issue draft DTO and `SuggestBaseDto` gain
  `route: Option<RouteDecisionDto>` (defined in Task 12; add the field there).

- [ ] Tests: `crates/vett-core/tests/authoring.rs` and `tests/base.rs` (or the existing
  files that cover `plan_pr`/`suggest`). A `triage` rule routes helper to haiku; a pr_issue
  rule with `diff_lines` uses `numstat`; `RateLimited` then success records two entries and
  returns the second model; a flag model is pinned.
- [ ] Daemon route tests in `crates/vett-daemon/tests/api.rs`: the draft response carries
  `route`.
- [ ] `justrust test -p vett-core -p vett-daemon`; clippy; commit
  `feat(authoring): route drafts and base picks`.

### Task 11: Launches

**Files:** `crates/vett-daemon/src/routes/tasks.rs` (the handler that returns
`TaskLaunchPlanDto`), `crates/vett-api/src/dto.rs`, `crates/vett-launch/src/lib.rs`,
`crates/vett-cli/src/commands/launch.rs`, the TUI launch effect in
`crates/vett-tui/src/runtime.rs`.

- The daemon decides with facts `{class: launch, project, profile, effort}` and returns
  `TaskLaunchPlanDto.model` as the routed model's `--model` value, plus
  `provider: Option<ProviderRuntimeDto { name, settings_json, unset_env }>` and
  `route: Option<RouteDecisionDto>`.
- `vett_launch::Request` gains `provider: Option<ProviderRuntime>` (a launch-local mirror
  struct; `vett-launch` does not depend on `vett-core` today, so check `Cargo.toml` and keep
  it that way). `claude_argv` adds `--settings JSON` after `--model`. `plan` prefixes
  `env -u VAR …` before `VETT_TASK=…`.
- No fallback for launches.

- [ ] `vett-launch` tests: argv with a provider carries `--settings`, and the terminal
  command starts with `env -u ANTHROPIC_API_KEY -u ANTHROPIC_AUTH_TOKEN -u CLAUDE_CODE_OAUTH_TOKEN VETT_TASK=…`;
  the script text has the same; no provider means argv unchanged (existing tests pass as
  they are).
- [ ] CLI launch test (`--json` output) shows `model` and the route source.
- [ ] `justrust test -p vett-launch -p vett-cli`; clippy; commit `feat(launch): routed models and providers`.

### Task 12: API and daemon routes

**Files:** `crates/vett-api/src/dto.rs`, `crates/vett-api/src/routes.rs`,
`crates/vett-daemon/src/routes/routing.rs` (new), `routes/mod.rs`, `convert.rs`,
`crates/vett-client/src/` (new methods), `crates/vett-client/tests/routing.rs`.

DTOs (model refs travel in their display form, enums as snake_case strings):
```rust
pub struct AttemptDto { pub model: Option<String>, pub outcome: String /*ok|rate_limited|overloaded|model_unavailable|provider_unreachable|error*/, pub cost_usd: Option<f64> }
pub struct RouteDecisionDto { pub model: Option<String>, pub provider: String, pub effort: Option<String>,
    pub source: String /*flag|profile|rule|default_profile|setting|agent_default*/, pub source_name: Option<String>,
    pub origin: Option<String>, pub diff_lines: Option<u64>, pub diff_files: Option<u64>, pub chain: Vec<String>, pub attempts: Vec<AttemptDto> }
pub struct RoutingCatalogDto { pub rules: Vec<RuleDto /*name, origin, file, summary*/>,
    pub providers: Vec<ProviderDto /*name, base_url, key: "env NAME"|"helper", pricing*/>, pub errors: Vec<ErrorBody> }
pub struct RouteExplainReq { pub class: String, pub project: Option<String>, pub cwd: Option<String>, pub pr: Option<String>,
    pub diff_lines: Option<u64>, pub diff_files: Option<u64>, pub labels: Vec<String>, pub author: Option<String>,
    #[serde(flatten)] pub selection: SelectionRequestDto }
pub struct RouteExplainDto { pub decision: RouteDecisionDto, pub misses: Vec<RuleMissDto> }
```
- `ReviewDto` gains `route: Option<RouteDecisionDto>`. `SelectionRequestDto` gains
  `provider` and `no_route` (`#[serde(default)]`, so old clients still work).
  `ResolvedSelectionDto` gains `route`.
- Routes: `GET /v1/routing` → `RoutingCatalogDto`; `POST /v1/routing/explain` →
  `RouteExplainDto` (a `pr` gets a fetch and `diff_stat` under the project's git lock, with
  no agent run); `POST /v1/providers/{name}/check` → `{ ok, model, error? }` (one minimal
  `claude -p` call at `low` effort, cost recorded as `helper`, gated by the cap).

- [ ] Route tests in `crates/vett-daemon/tests/api.rs`: catalog with a broken project file
  lists the error; explain with `diff_lines` hits the right rule and lists misses;
  `ReviewDto.route` is serialized; DTO serde round-trips; absent new fields deserialize.
- [ ] Client tests. `justrust test -p vett-api -p vett-daemon -p vett-client`; clippy; commit
  `feat(api): routing catalog, explain and provider check`.

### Task 13: CLI

**Files:** `crates/vett-cli/src/cli.rs`, new `crates/vett-cli/src/commands/route.rs` and
`commands/provider.rs`, `commands/mod.rs`, `commands/review.rs`,
`commands/selection_args.rs`, `commands/cost.rs`, `crates/vett-cli/src/output.rs`.

- `vett route list [--project P] [--json]`; `vett route explain --class C [--pr REPO#N] [--diff-lines N] [--diff-files N] [--label L]… [--author A] [selection flags]`.
- `vett provider list`; `vett provider check NAME [--yes]` (asks on a TTY; without a TTY
  it requires `--yes`).
- `--provider NAME` and `--no-route` on `vett review start`, `vett task launch`,
  `vett task new` (base pick), `vett pr draft`/`vett issue draft`. They go into
  `SelectionRequestDto` and `ProfileOverride`.
- `vett review show`: a `model:` line rendered from `RouteDecisionDto`
  (`sonnet (rule small-review, user; 42 lines, 3 files)`, and on fallback
  `sonnet (fallback after ccr::…: rate limited)`). `vett review list`: a `model` column (a
  queued routed run shows `at start`).
- `--dry-run-selection` prints `route:` (`selection_args.rs::print`).
- `vett cost --by provider`; the report footer adds `N unpriced calls (add [prices] to routing.toml)`.

- [ ] CLI e2e tests (`crates/vett-cli/tests/e2e.rs` pattern, with an isolated `VETT_HOME` and a
  `routing.toml`): `route list --json`; `route explain --class helper` names the rule;
  `review show --json` carries `route`; `cost --by provider --json`; `provider check`
  without `--yes` and without a TTY fails with a usage error.
- [ ] `justrust test -p vett-cli`; clippy; commit `feat(cli): route and provider commands`.

### Task 14: TUI

**Files:** `crates/vett-tui/src/views/reviews.rs`, `views/review_start.rs`,
`views/launch.rs`, `views/settings.rs`, `crates/vett-tui/src/msg.rs`
(`Resource::Routing`, `Loaded::Routing`), `crates/vett-tui/src/runtime.rs`.

- Reviews list: a `model` column (`at start` for queued routed runs).
- Review detail: a "Model" block with the decision line and one line per attempt.
- Review start and launch dialogs: the preview line includes the route (from the resolve
  route); for reviews with diff-dependent rules: `model: routed at start (N rules depend on
  the diff)`.
- Settings tab: a read-only "Routing" section built from `GET /v1/routing` (rules with
  origin, providers with key source by name, errors in the error style). Changing rules
  stays in the files; `e` opens `routing.toml` in `apps.editor`, like other file settings.
- Event log: `agent.fallback` and `cost.unpriced` get readable lines.

- [ ] TUI tests (the `testutil` pattern): the model column and detail with two attempts
  render; the preview line for a diff-dependent rule; the routing section lists an error row.
- [ ] `justrust test -p vett-tui`; clippy; commit `feat(tui): show routed models`.

### Task 15: Docs

**Files:** `README.md`: a "Model routing and providers" section with the spec's
`routing.toml` example, precedence, fallback, setups for claude-code-router, LiteLLM,
OpenRouter and Bedrock (replacing `claude_user_settings`), pricing, and the security notes.

- [ ] Commit `docs: model routing and providers`.

## Final verification

- [ ] `justrust clippy --workspace --all-targets -- -D warnings` and
  `justrust test --workspace` pass.
- [ ] Manual: with claude-code-router on `127.0.0.1:3456` and a `small-review` rule, a small
  PR's review runs through the router, `vett review show` names the rule, and
  `vett cost --by provider` shows `ccr` at the table price.
- [ ] Manual: with a first chain entry whose endpoint always answers 529, the review falls
  back to `sonnet` and the event log shows `agent.fallback`.
- [ ] Manual: `ps -o args` of a routed review shows no key, and the claude child's
  `/proc/<pid>/environ` has no `ANTHROPIC_API_KEY`.
- [ ] Manual: a PR that adds `.vett/routing.toml` does not change its own review's model.
