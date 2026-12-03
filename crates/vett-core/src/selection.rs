//! Profiles, personas and context: what a piece of agent work runs as. Pure.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::review::is_hidden_char;
use crate::settings::{EFFORTS, PERMISSION_MODES};

pub const MAX_SELECTION_FILE_BYTES: u64 = crate::review::MAX_GUIDE_BYTES;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkKind {
    Task,
    Review,
    Build,
}

impl WorkKind {
    pub const ALL: [WorkKind; 3] = [Self::Task, Self::Review, Self::Build];
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Review => "review",
            Self::Build => "build",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Project,
    User,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProfileName(String);

impl FromStr for ProfileName {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let ok = !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            && !s.chars().any(is_hidden_char)
            && s != "."
            && s != "..";
        if ok {
            Ok(Self(s.to_string()))
        } else {
            Err(format!(
                "`{s}` is not a valid name (letters, digits, `.`, `_`, `-`)"
            ))
        }
    }
}
impl TryFrom<String> for ProfileName {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        s.parse()
    }
}
impl From<ProfileName> for String {
    fn from(n: ProfileName) -> String {
        n.0
    }
}
impl fmt::Display for ProfileName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl ProfileName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A persona file: `path` relative to its origin's root (`/`-separated), or a bare name
/// resolved by the adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonaRef {
    pub origin: Option<Origin>,
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnFail {
    Explain,
    Fix,
    Off,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildPolicy {
    pub on_fail: Option<OnFail>,
    pub rebuild_after_fix: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub name: ProfileName,
    pub origin: Origin,
    pub persona: Option<PersonaRef>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub context: Vec<String>,
    pub build: BuildPolicy,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    persona: Option<String>,
    agent: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    permission_mode: Option<String>,
    #[serde(default)]
    context: Vec<String>,
    #[serde(default)]
    build: WireBuild,
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct WireBuild {
    on_fail: Option<OnFail>,
    rebuild_after_fix: Option<bool>,
}

impl Profile {
    pub fn parse(name: ProfileName, origin: Origin, text: &str) -> Result<Profile, String> {
        if text.chars().any(is_hidden_char) {
            return Err("the profile contains hidden characters".into());
        }
        let w: Wire = toml::from_str(text).map_err(|e| e.to_string())?;
        if let Some(agent) = w.agent {
            return Err(format!(
                "`agent` is not supported (native agents are not available); use \
                 persona = \".claude/agents/{agent}.md\""
            ));
        }
        if let Some(e) = &w.effort {
            one_of("effort", e, EFFORTS)?;
        }
        if let Some(m) = &w.permission_mode {
            one_of("permission_mode", m, PERMISSION_MODES)?;
        }
        Ok(Profile {
            name,
            origin,
            persona: w.persona.map(|path| PersonaRef { origin: None, path }),
            model: w.model.filter(|m| !m.is_empty()),
            effort: w.effort,
            permission_mode: w.permission_mode,
            context: w.context,
            build: BuildPolicy {
                on_fail: w.build.on_fail,
                rebuild_after_fix: w.build.rebuild_after_fix,
            },
        })
    }
}

fn one_of(key: &str, v: &str, allowed: &[&str]) -> Result<(), String> {
    if allowed.contains(&v) {
        Ok(())
    } else {
        Err(format!(
            "{key} = \"{v}\": expected one of {}",
            allowed.join(", ")
        ))
    }
}

/// The body of a Markdown file without its YAML frontmatter. Text that does not start with
/// `---` is returned whole; a block that never closes is an error.
pub fn split_frontmatter(text: &str) -> Result<&str, String> {
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    if !(body.starts_with("---\n") || body.starts_with("---\r\n")) {
        return Ok(text);
    }
    let stripped = crate::review::strip_frontmatter(text);
    if std::ptr::eq(stripped, text) {
        Err("the frontmatter block (`---`) is never closed".into())
    } else {
        Ok(stripped)
    }
}
