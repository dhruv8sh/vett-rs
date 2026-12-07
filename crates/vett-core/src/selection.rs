//! Profiles, personas and context: what a piece of agent work runs as. Pure.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::review::{first_hidden, is_hidden_char};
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
        if let Some((c, line)) = first_hidden(text) {
            return Err(format!(
                "the profile contains a hidden character (U+{:04X}) on line {line}",
                u32::from(c)
            ));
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "profile", rename_all = "snake_case")]
pub enum ContextOrigin {
    Mention,
    Flag,
    Profile(ProfileName),
    Default,
    Automatic,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContextItem {
    File { path: String, origin: ContextOrigin },
    Generated { label: String, text: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectionRequest {
    pub profile: Option<ProfileName>,
    pub persona: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub context: Vec<String>,
    pub no_context_defaults: bool,
    pub on_fail: Option<OnFail>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuiltinDefaults {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub context: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedSelection {
    pub kind: WorkKind,
    pub profile: Option<(ProfileName, Origin)>,
    pub persona: Option<PersonaRef>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub context: Vec<ContextItem>,
    pub on_fail: OnFail,
    pub rebuild_after_fix: bool,
    pub effort_explicit: bool,
}

impl ResolvedSelection {
    /// Puts the `@` mentions of a prompt first in the context, as [`ContextOrigin::Mention`]
    /// items, in order. A file of the same path further down is dropped: the prompt already
    /// carries it.
    #[must_use]
    pub fn with_mentions(mut self, mentions: &[String]) -> Self {
        let clean = |p: &str| {
            let mut p = p;
            while let Some(rest) = p.strip_prefix("./") {
                p = rest;
            }
            p.to_string()
        };
        let mut first: Vec<ContextItem> = Vec::new();
        for mention in mentions {
            let path = clean(mention);
            let seen = first
                .iter()
                .any(|i| matches!(i, ContextItem::File { path: p, .. } if *p == path));
            if !path.is_empty() && !seen {
                first.push(ContextItem::File {
                    path,
                    origin: ContextOrigin::Mention,
                });
            }
        }
        self.context.retain(|item| match item {
            ContextItem::File { path, .. } => !first
                .iter()
                .any(|f| matches!(f, ContextItem::File { path: p, .. } if p == path)),
            ContextItem::Generated { .. } => true,
        });
        first.append(&mut self.context);
        self.context = first;
        self
    }
}

/// Resolves a selection: flags, then the chosen profile, the project default and the user
/// default (first level that sets a field wins), then the built-in defaults. Context is the
/// union of flags, profiles and built-ins, de-duplicated by path in that order.
pub fn resolve(
    kind: WorkKind,
    req: &SelectionRequest,
    chosen: Option<&Profile>,
    project_default: Option<&Profile>,
    user_default: Option<&Profile>,
    builtin: &BuiltinDefaults,
) -> ResolvedSelection {
    let levels: Vec<&Profile> = [chosen, project_default, user_default]
        .into_iter()
        .flatten()
        .collect();
    let pick = |f: fn(&Profile) -> Option<String>| levels.iter().find_map(|p| f(p));
    let effort_from_levels = req.effort.clone().or_else(|| pick(|p| p.effort.clone()));
    let effort_explicit = effort_from_levels.is_some();
    let mut context: Vec<ContextItem> = Vec::new();
    let mut push = |path: &str, origin: ContextOrigin| {
        if !context
            .iter()
            .any(|i| matches!(i, ContextItem::File { path: p, .. } if p == path))
        {
            context.push(ContextItem::File {
                path: path.to_string(),
                origin,
            });
        }
    };
    for p in &req.context {
        push(p, ContextOrigin::Flag);
    }
    if !req.no_context_defaults {
        for p in &levels {
            for c in &p.context {
                push(c, ContextOrigin::Profile(p.name.clone()));
            }
        }
        for c in &builtin.context {
            push(c, ContextOrigin::Default);
        }
    }
    ResolvedSelection {
        kind,
        profile: levels.first().map(|p| (p.name.clone(), p.origin)),
        persona: req
            .persona
            .clone()
            .map(|path| PersonaRef { origin: None, path })
            .or_else(|| levels.iter().find_map(|p| p.persona.clone())),
        model: req
            .model
            .clone()
            .or_else(|| pick(|p| p.model.clone()))
            .or_else(|| builtin.model.clone()),
        effort: effort_from_levels.or_else(|| builtin.effort.clone()),
        permission_mode: match kind {
            WorkKind::Review => None,
            _ => req
                .permission_mode
                .clone()
                .or_else(|| pick(|p| p.permission_mode.clone()))
                .or_else(|| builtin.permission_mode.clone()),
        },
        context,
        on_fail: req
            .on_fail
            .or_else(|| levels.iter().find_map(|p| p.build.on_fail))
            .unwrap_or(OnFail::Explain),
        rebuild_after_fix: levels
            .iter()
            .find_map(|p| p.build.rebuild_after_fix)
            .unwrap_or(false),
        effort_explicit,
    }
}
