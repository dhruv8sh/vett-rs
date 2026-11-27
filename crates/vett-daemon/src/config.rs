use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use serde::{Deserialize, Serialize};
use vett_core::forge::BoardRef;
use vett_core::project::RepoSlug;
use vett_core::services::boards::BoardPrefs;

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
    /// Per repository (`"owner/name"`) settings.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub projects: BTreeMap<String, RepoConfig>,
}

/// `[projects."owner/name"]`: settings of one GitHub repository.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RepoConfig {
    /// The GitHub Projects board (its number, or its title) whose Status to show when an
    /// issue or PR is on several projects. Default: the first project that has a Status.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub board: Option<BoardRef>,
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
        layer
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
}

impl Default for BuildsConfig {
    fn default() -> Self {
        Self {
            max_concurrent: None,
            max_load_factor: 0.8,
            min_free_mem: "2GiB".to_string(),
            stop_grace_secs: 30,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentsConfig {
    /// How many agent reviews run at once (default 2; clamped to 1..=16).
    pub max_review: usize,
    /// The Claude Code binary (a path, or a name looked up on `PATH`). Default: `claude`
    /// on the daemon's `PATH`, looked up when a review starts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claude: Option<PathBuf>,
    /// Whether review agents load your own Claude Code settings (`~/.claude/settings.json`).
    /// Default false: reviews then load no settings file at all, because your allow rules
    /// (e.g. a bare `Read`, or `additionalDirectories`) would let an agent that a pull
    /// request prompt-injects read files outside the checkout, such as credentials, and put
    /// them in a draft. Set it to true only if Claude Code needs that file to run at all,
    /// e.g. its `env` or `apiKeyHelper` for Bedrock or Vertex; login credentials (OAuth,
    /// keychain, `ANTHROPIC_API_KEY`) work without it. Settings from the pull request's
    /// checkout are never loaded either way.
    pub claude_user_settings: bool,
}

impl Default for AgentsConfig {
    fn default() -> Self {
        Self {
            max_review: 2,
            claude: None,
            claude_user_settings: false,
        }
    }
}

impl AgentsConfig {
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

impl Config {
    /// A missing file yields the defaults. Unknown keys are an error naming the file.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let cfg: Self = toml::from_str(&text)
                    .with_context(|| format!("invalid config file {}", path.display()))?;
                // The CPU count does not matter for validation.
                cfg.builds
                    .limits(1)
                    .with_context(|| format!("invalid config file {}", path.display()))?;
                cfg.board_prefs()
                    .with_context(|| format!("invalid config file {}", path.display()))?;
                Ok(cfg)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    /// Writes atomically (temp file + rename).
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let dir = path
            .parent()
            .context("config path has no parent directory")?;
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, toml::to_string_pretty(self)?)
            .with_context(|| format!("cannot write {}", tmp.display()))?;
        std::fs::rename(&tmp, path)
            .with_context(|| format!("cannot replace {}", path.display()))?;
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
        assert_eq!(cfg.agents.claude, None);
        assert!(!cfg.agents.claude_user_settings);
        let cfg: Config = toml::from_str("[agents]\nclaude_user_settings = true\n").unwrap();
        assert!(cfg.agents.claude_user_settings);
        let cfg: Config =
            toml::from_str("[agents]\nmax_review = 0\nclaude = \"/opt/claude/bin/claude\"\n")
                .unwrap();
        assert_eq!(cfg.agents.max_review(), 1);
        assert_eq!(
            cfg.agents.claude.as_deref(),
            Some(Path::new("/opt/claude/bin/claude"))
        );
        let cfg: Config = toml::from_str("[agents]\nmax_review = 99\n").unwrap();
        assert_eq!(cfg.agents.max_review(), 16);
        assert!(toml::from_str::<Config>("[agents]\nmax_reviews = 3\n").is_err());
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
}
