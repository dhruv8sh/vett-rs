use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use serde::de::{MapAccess, Visitor};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use vett_core::agents;
use vett_core::forge::BoardRef;
use vett_core::project::RepoSlug;
use vett_core::services::boards::BoardPrefs;
use vett_core::services::project_views::PriorityFields;
use vett_host::files::RootConfig;
use vett_paths::Paths;

/// The config file exists but cannot be used; the message names the file and the problem.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ConfigError(pub String);

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub user: UserConfig,
    pub tools: ToolsConfig,
    pub builds: BuildsConfig,
    pub agents: AgentsConfig,
    pub terminal: TerminalConfig,
    pub worktrees: WorktreesConfig,
    /// Per repository (`"owner/name"`) settings.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub projects: BTreeMap<String, RepoConfig>,
    /// `[remote.NAME]`: machines builds can run on.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub remote: BTreeMap<String, RemoteConfig>,
}

/// `[remote.NAME]`: a machine builds can run on (`vett build run --remote NAME`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteConfig {
    /// Only `ssh` exists.
    #[serde(default = "default_remote_kind")]
    pub kind: String,
    /// What `ssh` connects to: `user@host` or an alias from `~/.ssh/config`.
    pub host: String,
    /// Absolute directory on the host builds are staged under (not `/`).
    pub root: String,
    /// Builds running there at once; at least 1.
    #[serde(default = "default_remote_max")]
    pub max_concurrent: usize,
    /// Run the command under `mise exec --`.
    #[serde(default)]
    pub use_mise: bool,
    /// Run locally when the build cannot be started there (never after it started).
    #[serde(default)]
    pub fallback_local: bool,
    /// rsync `--exclude` patterns, relative.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excludes: Vec<String>,
}

fn default_remote_kind() -> String {
    "ssh".to_string()
}

fn default_remote_max() -> usize {
    1
}

impl RemoteConfig {
    /// The SSH adapter's settings; its control sockets go in `control_dir`.
    pub fn ssh_host(&self, name: &str, control_dir: &Path) -> vett_build::SshHost {
        let mut host =
            vett_build::SshHost::new(name, self.host.clone(), self.root.clone(), control_dir);
        host.use_mise = self.use_mise;
        host.excludes.clone_from(&self.excludes);
        host
    }
}

/// `[projects."owner/name".builds]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RepoBuildsConfig {
    /// The remote this repository's builds run on unless `--local` or `--remote` says
    /// otherwise; overrides `[builds] default_remote`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_remote: Option<String>,
}

/// `[projects."owner/name"]`: settings of one GitHub repository.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RepoConfig {
    /// The GitHub Projects board (its number, or its title) whose Status to show when an
    /// issue or PR is on several projects. Default: the first project that has a Status.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub board: Option<BoardRef>,
    /// The single-select field shown as `prio` in project views. Default `Priority`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority_field: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub builds: RepoBuildsConfig,
}

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

impl Config {
    /// The settings this file supplies as their global layer (see `vett_core::settings`):
    /// `[terminal] command` is `apps.terminal`. Everything else here is daemon-only.
    pub fn settings_layer(&self) -> BTreeMap<String, serde_json::Value> {
        let mut layer = BTreeMap::new();
        if let Some(command) = self
            .terminal
            .command
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
        {
            // One program, as it always was: a path with spaces stays one word.
            layer.insert(
                "apps.terminal".to_string(),
                serde_json::Value::from(vett_core::settings::quote_word(command)),
            );
        }
        if let Some(dir) = self
            .worktrees
            .dir
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
        {
            layer.insert(
                "worktree.dir".to_string(),
                serde_json::Value::from(dir.to_string()),
            );
        }
        layer
    }

    /// Checks every `[remote.NAME]` and that each `default_remote` names one.
    pub fn check_remotes(&self) -> Result<(), ConfigError> {
        for (name, remote) in &self.remote {
            vett_core::build::validate_remote_name(name)
                .map_err(|e| ConfigError(format!("remote.{name}: {e}")))?;
            if remote.kind != "ssh" {
                return Err(ConfigError(format!(
                    "remote.{name}: unknown kind `{}`; only \"ssh\" exists",
                    remote.kind
                )));
            }
            if remote.max_concurrent == 0 {
                return Err(ConfigError(format!(
                    "remote.{name}: max_concurrent must be at least 1"
                )));
            }
            remote
                .ssh_host(name, Path::new("/"))
                .validate()
                .map_err(|e| ConfigError(e.message))?;
        }
        let known = |key: &str, name: &Option<String>| match name {
            Some(n) if !self.remote.contains_key(n) => Err(ConfigError(format!(
                "{key} `{n}` is not a configured [remote.{n}]"
            ))),
            _ => Ok(()),
        };
        known("builds.default_remote", &self.builds.default_remote)?;
        for (repo, cfg) in &self.projects {
            known(
                &format!("projects.\"{repo}\".builds.default_remote"),
                &cfg.builds.default_remote,
            )?;
        }
        Ok(())
    }

    /// The remote a repository's builds use by default: its own, else the global one.
    pub fn default_remote(&self, repo: Option<&str>) -> Option<String> {
        repo.and_then(|r| self.projects.get(r))
            .and_then(|c| c.builds.default_remote.clone())
            .or_else(|| self.builds.default_remote.clone())
    }

    /// The configured board of each repository. Fails on a key that is not `owner/name`.
    pub fn board_prefs(&self) -> Result<BoardPrefs, ConfigError> {
        let mut prefs = BoardPrefs::new();
        for (key, repo) in &self.projects {
            let slug: RepoSlug = key.parse().map_err(|_| {
                ConfigError(format!(
                    "projects.\"{key}\" is not a repository like \"owner/name\""
                ))
            })?;
            if let Some(board) = &repo.board {
                prefs.insert(slug, board.clone());
            }
        }
        Ok(prefs)
    }

    /// The configured priority field of each repository. Fails on a key that is not
    /// `owner/name`.
    pub fn priority_fields(&self) -> Result<PriorityFields, ConfigError> {
        let mut fields = PriorityFields::new();
        for (key, repo) in &self.projects {
            let slug: RepoSlug = key.parse().map_err(|_| {
                ConfigError(format!(
                    "projects.\"{key}\" is not a repository like \"owner/name\""
                ))
            })?;
            if let Some(field) = &repo.priority_field {
                fields.insert(slug, field.clone());
            }
        }
        Ok(fields)
    }
}

/// How `vett task launch` and the TUI open a new terminal window. Read by the CLI and TUI
/// (they open the window, not the daemon).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TerminalConfig {
    /// The terminal program (a name on `PATH` or a path) whose file name is one of kitty,
    /// alacritty, foot, wezterm, ghostty, konsole, gnome-terminal or xterm. Default:
    /// `$TERMINAL`, else the first of those found on `PATH`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// Where new task worktrees are created when `worktree.dir` is not overridden in settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorktreesConfig {
    /// Base directory for new task worktrees (relative to the project root, or an
    /// absolute/`~/` path). Default: vett's data directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UserConfig {
    pub login: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ToolsConfig {
    pub gh: PathBuf,
    pub git: PathBuf,
}

impl Default for ToolsConfig {
    fn default() -> Self {
        Self {
            gh: PathBuf::from("gh"),
            git: PathBuf::from("git"),
        }
    }
}

/// Upper bound for `builds.stop_grace_secs`.
pub const MAX_STOP_GRACE_SECS: u64 = 3600;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BuildsConfig {
    /// Default: one build per 8 CPUs, at least one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_concurrent: Option<usize>,
    pub max_load_factor: f64,
    pub min_free_mem: String,
    /// How long a stopping daemon lets running builds finish before cancelling them.
    pub stop_grace_secs: u64,
    /// The `[remote.NAME]` builds inside a registered project run on by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_remote: Option<String>,
}

impl Default for BuildsConfig {
    fn default() -> Self {
        Self {
            max_concurrent: None,
            max_load_factor: 0.8,
            min_free_mem: "2GiB".to_string(),
            stop_grace_secs: 30,
            default_remote: None,
        }
    }
}

impl BuildsConfig {
    pub fn limits(&self, cpus: usize) -> Result<vett_core::build::BuildLimits, ConfigError> {
        let mut limits = vett_core::build::BuildLimits::for_cpus(cpus);
        if let Some(max) = self.max_concurrent {
            if max == 0 {
                return Err(ConfigError(
                    "builds.max_concurrent must be at least 1".into(),
                ));
            }
            limits.max_concurrent = max;
        }
        if !(self.max_load_factor > 0.0 && self.max_load_factor.is_finite()) {
            return Err(ConfigError(
                "builds.max_load_factor must be a positive number".into(),
            ));
        }
        limits.max_load_factor = self.max_load_factor;
        if self.stop_grace_secs > MAX_STOP_GRACE_SECS {
            return Err(ConfigError(format!(
                "builds.stop_grace_secs must be at most {MAX_STOP_GRACE_SECS} (one hour)"
            )));
        }
        limits.min_free_mem = parse_size(&self.min_free_mem).ok_or_else(|| {
            ConfigError(format!(
                "builds.min_free_mem `{}` is not a size like \"2GiB\" or \"512MiB\"",
                self.min_free_mem
            ))
        })?;
        Ok(limits)
    }

    pub fn stop_grace(&self) -> Duration {
        Duration::from_secs(self.stop_grace_secs)
    }
}

/// Bounds for `agents.max_review`; values outside are clamped.
pub const MAX_REVIEW_RANGE: std::ops::RangeInclusive<usize> = 1..=16;

/// `[agents]`. Besides the fields below, every agent of the catalog has a key by its name
/// for its program, e.g. `claude: "/opt/claude"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentsConfig {
    /// How many agent reviews run at once (default 2; clamped to 1..=16).
    pub max_review: usize,
    /// Agents' programs by agent name (a path, or a name looked up on `PATH`). Default: the
    /// agent's name on the daemon's `PATH`, looked up when it is needed.
    pub programs: BTreeMap<String, PathBuf>,
    /// Whether review agents load your own Claude Code settings (`~/.claude/settings.json`).
    /// Default false: reviews then load no settings file at all, because your allow rules
    /// (e.g. a bare `Read`, or `additionalDirectories`) would let an agent that a pull
    /// request prompt-injects read files outside the checkout, such as credentials, and put
    /// them in a draft. Set it to true only if Claude Code needs that file to run at all,
    /// e.g. its `env` or `apiKeyHelper` for Bedrock or Vertex; login credentials (OAuth,
    /// keychain, `ANTHROPIC_API_KEY`) work without it. Settings from the pull request's
    /// checkout are never loaded either way.
    pub claude_user_settings: bool,
    /// `[agents.limits]`: most agent runs at once per provider (`claude`) or model id,
    /// across all projects. Each at least 1.
    pub limits: BTreeMap<String, usize>,
}

/// Written by hand for the agents' own keys: serde's `flatten` does not read RON structs.
impl Serialize for AgentsConfig {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let programs: Vec<_> = agents::CATALOG
            .iter()
            .filter_map(|a| Some((a.name, self.programs.get(a.name)?)))
            .collect();
        let limits = usize::from(!self.limits.is_empty());
        let mut out = s.serialize_struct("AgentsConfig", 2 + programs.len() + limits)?;
        out.serialize_field("max_review", &self.max_review)?;
        for (name, program) in programs {
            out.serialize_field(name, program)?;
        }
        out.serialize_field("claude_user_settings", &self.claude_user_settings)?;
        if limits > 0 {
            out.serialize_field("limits", &self.limits)?;
        }
        out.end()
    }
}

impl<'de> Deserialize<'de> for AgentsConfig {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        /// A key, which RON writes without quotes.
        struct Key(String);
        impl<'de> Deserialize<'de> for Key {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct Name;
                impl Visitor<'_> for Name {
                    type Value = Key;
                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str("a field of `agents`")
                    }
                    fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<Key, E> {
                        Ok(Key(s.to_owned()))
                    }
                }
                d.deserialize_identifier(Name)
            }
        }
        struct Fields;
        impl<'de> Visitor<'de> for Fields {
            type Value = AgentsConfig;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("the `agents` settings")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<AgentsConfig, A::Error> {
                let mut out = AgentsConfig::default();
                let mut seen = BTreeSet::new();
                while let Some(Key(key)) = map.next_key()? {
                    match key.as_str() {
                        "max_review" => out.max_review = map.next_value()?,
                        "claude_user_settings" => out.claude_user_settings = map.next_value()?,
                        "limits" => out.limits = map.next_value()?,
                        agent if agents::find(agent).is_some() => {
                            if let Some(program) = map.next_value::<Option<PathBuf>>()? {
                                out.programs.insert(key.clone(), program);
                            }
                        }
                        _ => {
                            let known: Vec<_> = agents::CATALOG.iter().map(|a| a.name).collect();
                            return Err(serde::de::Error::custom(format!(
                                "unknown field `{key}`, expected `max_review`, \
                                 `claude_user_settings`, `limits` or an agent ({})",
                                known.join(", ")
                            )));
                        }
                    }
                    if !seen.insert(key.clone()) {
                        return Err(serde::de::Error::custom(format!("duplicate field `{key}`")));
                    }
                }
                Ok(out)
            }
        }
        d.deserialize_struct("AgentsConfig", &[], Fields)
    }
}

impl Default for AgentsConfig {
    fn default() -> Self {
        Self {
            max_review: 2,
            limits: BTreeMap::new(),
            programs: BTreeMap::new(),
            claude_user_settings: false,
        }
    }
}

impl AgentsConfig {
    /// Every `[agents.limits]` value is at least 1.
    pub fn check_limits(&self) -> Result<(), ConfigError> {
        match self.limits.iter().find(|(_, n)| **n == 0) {
            Some((key, _)) => Err(ConfigError(format!(
                "agents.limits.{key} must be at least 1"
            ))),
            None => Ok(()),
        }
    }

    /// `max_review` clamped to [`MAX_REVIEW_RANGE`].
    pub fn max_review(&self) -> usize {
        self.max_review
            .clamp(*MAX_REVIEW_RANGE.start(), *MAX_REVIEW_RANGE.end())
    }
}

/// `"2GiB"` → 2147483648. Units: B, KiB, MiB, GiB, TiB (powers of 1024), or none for bytes.
fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let split = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (digits, unit) = s.split_at(split);
    let n: u64 = digits.parse().ok()?;
    let shift = match unit.trim() {
        "" | "B" => 0,
        "KiB" => 10,
        "MiB" => 20,
        "GiB" => 30,
        "TiB" => 40,
        _ => return None,
    };
    n.checked_mul(1u64 << shift)
}

/// The settings file in effect: the one `vett.ron` names (`config.ron`), else a
/// `config.toml` the daemon has not migrated yet.
pub fn file(paths: &Paths) -> anyhow::Result<PathBuf> {
    let ron = RootConfig::load(paths)?.config_path(paths);
    let toml = paths.config_file();
    Ok(if !ron.exists() && toml.exists() {
        toml
    } else {
        ron
    })
}

fn is_toml(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "toml")
}

/// `config` as a RON file.
fn to_ron(config: &Config) -> anyhow::Result<String> {
    let pretty = ron::ser::PrettyConfig::new()
        .struct_names(false)
        .extensions(ron::extensions::Extensions::IMPLICIT_SOME);
    let body = vett_host::files::ron_options().to_string_pretty(config, pretty)?;
    // The extension is how vett reads files anyway; the attribute is noise.
    let body = body
        .strip_prefix("#![enable(implicit_some)]\n")
        .unwrap_or(&body);
    Ok(format!("// vett settings.\n{body}\n"))
}

/// Turns `config.toml` into the RON settings file, once: nothing happens when there is no
/// `config.toml` or the RON file already exists. The TOML file (and its comments) stays as
/// a backup, whose path is returned. An invalid `config.toml` is left untouched.
pub fn migrate(paths: &Paths) -> anyhow::Result<Option<PathBuf>> {
    let toml = paths.config_file();
    let ron = RootConfig::load(paths)?.config_path(paths);
    if !toml.exists() || ron.exists() || is_toml(&ron) {
        return Ok(None);
    }
    let config = Config::load(&toml)?;
    let text = to_ron(&config)?;
    let back: Config = vett_host::files::parse(&ron, &text)?;
    anyhow::ensure!(
        back == config,
        "cannot migrate {} without losing settings; write {} by hand",
        toml.display(),
        ron.display()
    );
    let mut backup = toml.with_extension("toml.bak");
    let mut n = 1;
    while backup.exists() {
        backup = toml.with_extension(format!("toml.bak{n}"));
        n += 1;
    }
    vett_host::files::write_atomic(&ron, text.as_bytes())?;
    std::fs::rename(&toml, &backup)
        .with_context(|| format!("cannot keep {} as a backup", toml.display()))?;
    Ok(Some(backup))
}

impl Config {
    /// The person's settings (see [`file`]).
    pub fn load_user(paths: &Paths) -> anyhow::Result<Self> {
        Self::load(&file(paths)?)
    }

    /// A RON file, or TOML when the name ends in `.toml`. A missing file yields the
    /// defaults. Unknown keys are an error naming the file.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let cfg: Self = if is_toml(path) {
                    toml::from_str(&text).map_err(anyhow::Error::from)
                } else {
                    vett_host::files::parse(path, &text).map_err(anyhow::Error::from)
                }
                .with_context(|| format!("invalid config file {}", path.display()))?;
                // The CPU count does not matter for validation.
                cfg.builds
                    .limits(1)
                    .with_context(|| format!("invalid config file {}", path.display()))?;
                cfg.board_prefs()
                    .with_context(|| format!("invalid config file {}", path.display()))?;
                cfg.check_remotes()
                    .with_context(|| format!("invalid config file {}", path.display()))?;
                cfg.agents
                    .check_limits()
                    .with_context(|| format!("invalid config file {}", path.display()))?;
                Ok(cfg)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    /// Writes atomically (temp file + rename), in the format the name says. Comments are
    /// not kept, so the previous file stays beside it with `.bak` added.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let text = if is_toml(path) {
            toml::to_string_pretty(self)?
        } else {
            to_ron(self)?
        };
        if let Ok(old) = std::fs::read(path) {
            let mut backup = path.as_os_str().to_owned();
            backup.push(".bak");
            vett_host::files::write_atomic(Path::new(&backup), &old)?;
        }
        vett_host::files::write_atomic(path, text.as_bytes())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults_and_save_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config/config.toml");
        assert_eq!(Config::load(&path).unwrap(), Config::default());
        let mut cfg = Config::default();
        cfg.user.login = Some("octocat".into());
        cfg.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), cfg);
    }

    #[test]
    fn unknown_keys_name_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[user]\nlogn = \"typo\"\n").unwrap();
        let err = format!("{:#}", Config::load(&path).unwrap_err());
        assert!(err.contains("config.toml") && err.contains("logn"), "{err}");
    }

    #[test]
    fn builds_section_parses_sizes_and_defaults() {
        let cfg: Config = toml::from_str("").unwrap();
        let l = cfg.builds.limits(32).unwrap();
        assert_eq!(l.max_concurrent, 4);
        assert_eq!(l.min_free_mem, 2 << 30);
        assert_eq!(cfg.builds.stop_grace(), std::time::Duration::from_secs(30));

        let cfg: Config = toml::from_str(
            "[builds]\nmax_concurrent = 3\nmax_load_factor = 1.5\nmin_free_mem = \"512MiB\"\nstop_grace_secs = 2\n",
        )
        .unwrap();
        let l = cfg.builds.limits(32).unwrap();
        assert_eq!(l.max_concurrent, 3);
        assert!((l.max_load_factor - 1.5).abs() < f64::EPSILON);
        assert_eq!(l.min_free_mem, 512 << 20);
        assert_eq!(cfg.builds.stop_grace(), std::time::Duration::from_secs(2));

        for bad in [
            "[builds]\nmin_free_mem = \"lots\"\n",
            "[builds]\nmax_concurrent = 0\n",
            "[builds]\nmax_load_factor = 0.0\n",
            "[builds]\nstop_grace_secs = 3601\n",
            "[builds]\nstop_grace_secs = 9223372036854775807\n",
        ] {
            let cfg: Config = toml::from_str(bad).unwrap();
            assert!(cfg.builds.limits(8).is_err(), "{bad}");
        }
    }

    #[test]
    fn stop_grace_is_capped_at_an_hour() {
        let cfg: Config = toml::from_str("[builds]\nstop_grace_secs = 3600\n").unwrap();
        assert!(cfg.builds.limits(8).is_ok());
        let cfg: Config = toml::from_str("[builds]\nstop_grace_secs = 3601\n").unwrap();
        let err = cfg.builds.limits(8).unwrap_err();
        assert!(err.to_string().contains("stop_grace_secs"), "{err}");
    }

    #[test]
    fn agents_section_defaults_and_clamps() {
        let cfg: Config = toml::from_str("").unwrap();
        assert_eq!(cfg.agents.max_review(), 2);
        assert!(cfg.agents.programs.is_empty());
        assert!(!cfg.agents.claude_user_settings);
        let cfg: Config = toml::from_str("[agents]\nclaude_user_settings = true\n").unwrap();
        assert!(cfg.agents.claude_user_settings);
        let cfg: Config =
            toml::from_str("[agents]\nmax_review = 0\nclaude = \"/opt/claude/bin/claude\"\n")
                .unwrap();
        assert_eq!(cfg.agents.max_review(), 1);
        assert_eq!(
            cfg.agents.programs["claude"],
            Path::new("/opt/claude/bin/claude")
        );
        let cfg: Config = toml::from_str("[agents]\nmax_review = 99\n").unwrap();
        assert_eq!(cfg.agents.max_review(), 16);
        let e = toml::from_str::<Config>("[agents]\nmax_reviews = 3\n").unwrap_err();
        assert!(e.to_string().contains("unknown field `max_reviews`"), "{e}");
    }

    #[test]
    fn any_agent_of_the_catalog_has_a_program_in_both_formats() {
        let mut cfg = Config::default();
        for a in agents::CATALOG {
            let program = PathBuf::from(format!("/opt/{}", a.name));
            cfg.agents.programs.insert(a.name.to_owned(), program);
        }
        cfg.agents.limits.insert("claude".into(), 2);
        let ron = to_ron(&cfg).unwrap();
        assert!(ron.contains("gemini: \"/opt/gemini\""), "{ron}");
        let dir = tempfile::tempdir().unwrap();
        for file in ["config.ron", "config.toml"] {
            let path = dir.path().join(file);
            cfg.save(&path).unwrap();
            assert_eq!(Config::load(&path).unwrap(), cfg, "{file}");
        }
        for ron in [
            "(agents: (codex: Some(\"/c\")))",
            "(agents: (codex: \"/c\"))",
        ] {
            let path = dir.path().join("config.ron");
            std::fs::write(&path, format!("#![enable(implicit_some)]\n{ron}")).unwrap();
            let read = Config::load(&path).unwrap();
            assert_eq!(read.agents.programs["codex"], Path::new("/c"));
        }
    }

    #[test]
    fn terminal_command_is_the_global_terminal_setting() {
        let cfg: Config = toml::from_str("").unwrap();
        assert!(cfg.settings_layer().is_empty());
        let cfg: Config = toml::from_str("[terminal]\ncommand = \"/opt/My Term/kitty\"\n").unwrap();
        let layer = cfg.settings_layer();
        let value = layer["apps.terminal"].as_str().unwrap();
        assert_eq!(
            vett_core::settings::split_command(value).unwrap(),
            ["/opt/My Term/kitty"]
        );
    }

    #[test]
    fn terminal_section() {
        let cfg: Config = toml::from_str("").unwrap();
        assert_eq!(cfg.terminal.command, None);
        let cfg: Config = toml::from_str("[terminal]\ncommand = \"kitty\"\n").unwrap();
        assert_eq!(cfg.terminal.command.as_deref(), Some("kitty"));
        assert!(toml::from_str::<Config>("[terminal]\nprogram = \"kitty\"\n").is_err());
    }

    #[test]
    fn priority_field_is_read_per_repo() {
        let cfg: Config =
            toml::from_str("[projects.\"o/a\"]\npriority_field = \"Urgency\"\n").unwrap();
        let fields = cfg.priority_fields().unwrap();
        assert_eq!(fields[&"o/a".parse::<RepoSlug>().unwrap()], "Urgency");
    }

    #[test]
    fn projects_section_configures_boards_by_number_or_title() {
        let cfg: Config = toml::from_str("").unwrap();
        assert!(cfg.board_prefs().unwrap().is_empty());
        let cfg: Config = toml::from_str(
            "[projects.\"acme/widget\"]\nboard = 3\n[projects.\"acme/gadget\"]\nboard = \"Roadmap\"\n[projects.\"acme/other\"]\n",
        )
        .unwrap();
        let prefs = cfg.board_prefs().unwrap();
        assert_eq!(prefs.len(), 2);
        assert_eq!(
            prefs[&"acme/widget".parse::<RepoSlug>().unwrap()],
            BoardRef::Number(3)
        );
        assert_eq!(
            prefs[&"acme/gadget".parse::<RepoSlug>().unwrap()],
            BoardRef::Title("Roadmap".into())
        );
        assert!(toml::from_str::<Config>("[projects.\"a/b\"]\nbord = 3\n").is_err());

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[projects.widget]\nboard = 3\n").unwrap();
        let err = format!("{:#}", Config::load(&path).unwrap_err());
        assert!(
            err.contains("owner/name") && err.contains("config.toml"),
            "{err}"
        );
        cfg.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), cfg);
    }

    #[test]
    fn invalid_builds_config_fails_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[builds]\nmin_free_mem = \"2 gigs\"\n").unwrap();
        let err = Config::load(&path).unwrap_err();
        assert!(format!("{err:#}").contains("min_free_mem"), "{err:#}");
    }

    #[test]
    fn config_toml_is_migrated_once_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(dir.path());
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let toml = r#"# mine
[user]
login = "octocat"
[builds]
max_concurrent = 3
default_remote = "box"
[remote.box]
host = "b@box"
root = "/var/tmp/b"
excludes = ["target/"]
[projects."o/r"]
board = "Roadmap"
priority_field = "Urgency"
[projects."o/n"]
board = 3
[agents.limits]
claude = 2
"#;
        std::fs::write(paths.config_file(), toml).unwrap();
        let before = Config::load_user(&paths).unwrap();
        assert_eq!(file(&paths).unwrap(), paths.config_file());

        let backup = migrate(&paths).unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(backup).unwrap(), toml);
        assert!(!paths.config_file().exists());
        assert_eq!(file(&paths).unwrap(), paths.config_dir.join("config.ron"));
        assert_eq!(Config::load_user(&paths).unwrap(), before);
        assert_eq!(migrate(&paths).unwrap(), None);

        // A later config.toml does not replace what is there.
        std::fs::write(paths.config_file(), "[user]\nlogin = \"x\"\n").unwrap();
        assert_eq!(migrate(&paths).unwrap(), None);
        assert_eq!(Config::load_user(&paths).unwrap(), before);
    }

    #[test]
    fn an_invalid_config_toml_is_not_migrated() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(dir.path());
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(paths.config_file(), "[user]\nlogn = 1\n").unwrap();
        assert!(migrate(&paths).is_err());
        assert!(paths.config_file().exists());
        assert!(!paths.config_dir.join("config.ron").exists());
    }

    #[test]
    fn the_scaffolded_config_ron_is_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(dir.path());
        vett_host::files::scaffold(&paths).unwrap();
        assert_eq!(Config::load_user(&paths).unwrap(), Config::default());
    }

    fn load_text(text: &str) -> anyhow::Result<Config> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, text).unwrap();
        Config::load(&path)
    }

    #[test]
    fn remotes_parse_with_defaults_and_round_trip() {
        let cfg = load_text(
            r#"
[builds]
default_remote = "buildbox"

[remote.buildbox]
host = "builder@buildbox"
root = "/var/tmp/vett-builds"
max_concurrent = 4
use_mise = true
excludes = ["target/"]

[remote.spare]
kind = "ssh"
host = "spare"
root = "/srv/builds"
fallback_local = true

[projects."octo/widget".builds]
default_remote = "spare"
"#,
        )
        .unwrap();
        let bb = &cfg.remote["buildbox"];
        assert_eq!(
            (bb.max_concurrent, bb.use_mise, bb.fallback_local),
            (4, true, false)
        );
        assert_eq!(cfg.remote["spare"].max_concurrent, 1);
        assert_eq!(
            cfg.default_remote(Some("octo/widget")).as_deref(),
            Some("spare")
        );
        assert_eq!(
            cfg.default_remote(Some("octo/other")).as_deref(),
            Some("buildbox")
        );
        assert_eq!(cfg.default_remote(None).as_deref(), Some("buildbox"));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        cfg.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), cfg);
    }

    #[test]
    fn bad_remotes_fail_load() {
        let ok = "host = \"h\"\nroot = \"/srv/b\"\n";
        for (text, needle) in [
            (format!("[remote.\"bad name\"]\n{ok}"), "bad name"),
            (
                format!("[remote.b]\nkind = \"docker\"\n{ok}"),
                "unknown kind",
            ),
            (
                format!("[remote.b]\n{ok}max_concurrent = 0\n"),
                "max_concurrent",
            ),
            (
                "[remote.b]\nhost = \"h\"\nroot = \"/\"\n".to_string(),
                "root",
            ),
            (
                "[remote.b]\nhost = \"h\"\nroot = \"rel\"\n".to_string(),
                "root",
            ),
            (
                "[remote.b]\nhost = \"-oProxyCommand=x\"\nroot = \"/srv\"\n".to_string(),
                "host",
            ),
            (
                format!("[remote.b]\n{ok}excludes = [\"../x\"]\n"),
                "exclude",
            ),
            (format!("[remote.b]\n{ok}password = \"x\"\n"), "password"),
            ("[builds]\ndefault_remote = \"nope\"\n".to_string(), "nope"),
            (
                "[projects.\"o/r\".builds]\ndefault_remote = \"nope\"\n".to_string(),
                "nope",
            ),
        ] {
            let err = load_text(&text).unwrap_err();
            assert!(format!("{err:#}").contains(needle), "{text}: {err:#}");
        }
    }
}
