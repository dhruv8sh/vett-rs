//! The RON files of `<config>`: `vett.ron` (what loads, and where the rest is),
//! `keymaps.ron`, `theme.ron`, `mobile.ron`, and each package's `package.ron` and `config.ron`.
//!
//! vett creates the ones that are missing and never rewrites what a person wrote: the only
//! edits are adding or removing a package entry in `vett.ron`, and adding a new package's
//! section to `keymaps.ron`, both of which leave everything else byte for byte.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use vett_engine::Caps;
use vett_paths::Paths;
use vett_sdk::protocol::{Command, Param};

use crate::bindings::KeyFile;
use crate::reference::{self, Own, Place, Target};
use crate::ron_edit;

/// A config file that cannot be read or used; the message names it.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{}: {message}", path.display())]
pub struct FileError {
    pub path: PathBuf,
    pub message: String,
}

impl FileError {
    pub(crate) fn new(path: &Path, message: impl std::fmt::Display) -> Self {
        Self {
            path: path.to_path_buf(),
            message: message.to_string(),
        }
    }
}

/// The RON dialect of every vett file: `Some(x)` may be written `x`.
pub fn ron_options() -> ron::Options {
    ron::Options::default().with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
}

pub fn parse<T: DeserializeOwned>(path: &Path, text: &str) -> Result<T, FileError> {
    ron_options()
        .from_str(text)
        .map_err(|e| FileError::new(path, e))
}

/// `None` when the file does not exist.
fn read_optional(path: &Path) -> Result<Option<String>, FileError> {
    match fs::read_to_string(path) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(FileError::new(path, e)),
    }
}

/// Writes through a temporary file and rename, so a reader never sees half a file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), FileError> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let err = |e: io::Error| FileError::new(path, e);
    let dir = path
        .parent()
        .ok_or_else(|| FileError::new(path, "has no parent directory"))?;
    fs::create_dir_all(dir).map_err(err)?;
    let tmp = dir.join(format!(
        ".{}.{}.{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let done = fs::File::create(&tmp)
        .and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()))
        .and_then(|()| fs::rename(&tmp, path));
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done.map_err(err)
}

/// Creates `path` with `text` unless something is already there.
fn create_missing(path: &Path, text: &str) -> Result<bool, FileError> {
    let err = |e: io::Error| FileError::new(path, e);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(err)?;
    }
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut f) => f.write_all(text.as_bytes()).map(|()| true).map_err(err),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(err(e)),
    }
}

/// `vett.ron`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RootConfig {
    pub keymaps: String,
    pub config: String,
    pub theme: String,
    pub mobile: String,
    /// Where `vett package` gets packages by name: `owner/name` on GitHub, or a directory.
    pub registry: String,
    pub packages: Vec<PackageEntry>,
    /// Which tab each page shows in, in the bar's order; without it, one tab per package.
    pub tabs: Option<Vec<TabEntry>>,
}

/// A tab of `vett.ron` or `mobile.ron`: one page, or a named tab of several.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    untagged,
    expecting = "a tab is \"page:PACKAGE:PAGE\" or (title: \"…\", key: \"…\", pages: [\"page:PACKAGE:PAGE\", …])"
)]
pub enum TabEntry {
    /// `page:PACKAGE:PAGE`.
    Page(String),
    Tab(TabGroup),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TabGroup {
    pub title: String,
    /// Its shortcut, pressed with `ctrl`.
    #[serde(default)]
    pub key: Option<String>,
    /// Only `mobile.ron` has it.
    #[serde(skip)]
    pub icon: Option<String>,
    pub pages: Vec<String>,
}

/// `mobile.ron`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MobileConfig {
    /// The phone app's tabs, in order; without it, those of `vett.ron`.
    #[serde(deserialize_with = "mobile_tabs")]
    pub tabs: Option<Vec<TabEntry>>,
}

/// A [`TabEntry`] as `mobile.ron` writes it: an icon in place of a key.
#[derive(Deserialize)]
#[serde(
    untagged,
    expecting = "a tab is \"page:PACKAGE:PAGE\" or (title: \"…\", icon: \"…\", pages: [\"page:PACKAGE:PAGE\", …]); a phone has no keys"
)]
enum MobileTab {
    Page(String),
    Tab(MobileGroup),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MobileGroup {
    title: String,
    #[serde(default)]
    icon: Option<String>,
    pages: Vec<String>,
}

impl From<MobileTab> for TabEntry {
    fn from(tab: MobileTab) -> Self {
        match tab {
            MobileTab::Page(page) => Self::Page(page),
            MobileTab::Tab(MobileGroup { title, icon, pages }) => Self::Tab(TabGroup {
                title,
                key: None,
                icon,
                pages,
            }),
        }
    }
}

fn mobile_tabs<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<TabEntry>>, D::Error> {
    let tabs = Option::<Vec<MobileTab>>::deserialize(d)?;
    Ok(tabs.map(|tabs| tabs.into_iter().map(TabEntry::from).collect()))
}

impl MobileConfig {
    /// Without a file, no tabs.
    pub fn load(path: &Path) -> Result<Self, FileError> {
        match read_optional(path)? {
            Some(text) => parse(path, &text),
            None => Ok(Self::default()),
        }
    }
}

impl Default for RootConfig {
    fn default() -> Self {
        Self {
            keymaps: "keymaps.ron".into(),
            config: "config.ron".into(),
            theme: "theme.ron".into(),
            mobile: "mobile.ron".into(),
            registry: crate::registry::DEFAULT_REGISTRY.into(),
            packages: Vec::new(),
            tabs: None,
        }
    }
}

fn yes() -> bool {
    true
}

/// A package `vett.ron` loads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageEntry {
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Projects (name, root path or `owner/name`) it applies to; empty means all.
    #[serde(default)]
    pub projects: Vec<String>,
}

impl RootConfig {
    /// Defaults without a file.
    pub fn load(paths: &Paths) -> Result<Self, FileError> {
        let path = paths.root_config_file();
        let root: Self = match read_optional(&path)? {
            Some(text) => parse(&path, &text)?,
            None => return Ok(Self::default()),
        };
        let mut seen = std::collections::HashSet::new();
        for p in &root.packages {
            check_name(&p.name).map_err(|e| FileError::new(&path, e))?;
            if !seen.insert(&p.name) {
                return Err(FileError::new(
                    &path,
                    format!("package `{}` is listed twice", p.name),
                ));
            }
        }
        Ok(root)
    }

    pub fn keymaps_path(&self, paths: &Paths) -> PathBuf {
        resolve(&paths.config_dir, &self.keymaps)
    }

    pub fn config_path(&self, paths: &Paths) -> PathBuf {
        resolve(&paths.config_dir, &self.config)
    }

    pub fn theme_path(&self, paths: &Paths) -> PathBuf {
        resolve(&paths.config_dir, &self.theme)
    }

    pub fn mobile_path(&self, paths: &Paths) -> PathBuf {
        resolve(&paths.config_dir, &self.mobile)
    }
}

/// `~` expanded.
pub fn expand_home(value: &str) -> PathBuf {
    match (value.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => Path::new(&home).join(rest),
        _ => PathBuf::from(value),
    }
}

/// A path from `vett.ron`: absolute, `~/`, or relative to the config directory.
fn resolve(config_dir: &Path, value: &str) -> PathBuf {
    config_dir.join(expand_home(value))
}

/// Package names are directory names and the left half of `package.function`.
pub fn check_name(name: &str) -> Result<(), String> {
    let mut chars = name.chars();
    let ok = chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
        && name.len() <= 64;
    if ok {
        Ok(())
    } else {
        Err(format!(
            "invalid package name `{name}`: use lowercase letters, digits, `-` and `_`, \
             starting with a letter"
        ))
    }
}

/// `packages/<name>/package.ron`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    /// The executable, relative to the package directory.
    pub binary: String,
    /// Capability names (`forge_read`, `exec`, ...): what it may ask vett to do.
    #[serde(default)]
    pub permissions: Vec<String>,
    /// Functions other packages may call as `<name>.<function>`.
    #[serde(default)]
    pub exports: Vec<String>,
    /// Overrides how long one request may take (seconds).
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    /// Programs it may run through `exec.run` (needs the `exec` permission): a bare name
    /// matches by name, a path must be written exactly.
    #[serde(default)]
    pub exec: Vec<String>,
    /// Method plugins vett starts for it (needs the `plugin` permission); their methods
    /// become `plugin.<name>.<method>` primitives.
    #[serde(default)]
    pub plugins: Vec<MethodPlugin>,
    /// The actions it exports: what keys and other packages may use, known without running
    /// it. Checked against what the binary declares.
    #[serde(default)]
    pub actions: Vec<ActionEntry>,
    /// Its pages, in the order its tab shows them. Without any, every page the binary
    /// declares.
    #[serde(default)]
    pub pages: Vec<PageEntry>,
    /// Packages whose pages it adds to and whose functions it calls. Says nothing about
    /// the order they start in, so two may depend on each other.
    #[serde(default)]
    pub depends: Vec<String>,
    /// Its actions on their pages.
    #[serde(default)]
    pub adds: Vec<AddEntry>,
}

/// An action a package adds to a page of another one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddEntry {
    /// `page:package:page`.
    pub to: String,
    /// One of the package's own: `page:name`, or just the name.
    pub action: String,
    pub key: String,
    /// As in `keymaps.ron`, placeholders and all.
    #[serde(default)]
    pub params: serde_json::Map<String, Value>,
}

impl AddEntry {
    /// Whether it means the action listed as `id`.
    pub(crate) fn means(&self, id: &str) -> bool {
        self.action == id || id.split_once(':').is_some_and(|(_, n)| n == self.action)
    }

    /// As the person reads it before approving.
    pub(crate) fn describe(&self) -> String {
        let mut out = format!("`{}` on {}, key {}", self.action, self.to, self.key);
        if !self.params.is_empty() {
            out.push_str(", with ");
            out.push_str(&Value::Object(self.params.clone()).to_string());
        }
        out
    }
}

/// A page in `package.ron`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageEntry {
    pub id: String,
    /// Its name among the pages of a tab.
    pub title: String,
    /// Which of the package's pages it shares a tab with where `vett.ron` does not say:
    /// those with the same word here.
    #[serde(default)]
    pub tab: Option<String>,
}

/// An exported action in `package.ron`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionEntry {
    /// `page:name`; earlier, `context:name`.
    pub id: String,
    #[serde(default)]
    pub params: Vec<Param>,
    #[serde(default)]
    pub accepts: Vec<String>,
}

/// A program speaking the method-plugin protocol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MethodPlugin {
    pub name: String,
    /// The program and its arguments, run directly. A relative path with a `/` is inside
    /// the package directory.
    pub command: Vec<String>,
    /// Variables passed through from vett's environment when set.
    #[serde(default)]
    pub env: Vec<String>,
}

impl MethodPlugin {
    /// The program's file when it lives in the package directory.
    pub fn local_program(&self, dir: &Path) -> Option<PathBuf> {
        let program = self.command.first()?;
        (program.contains('/') && Path::new(program).is_relative()).then(|| dir.join(program))
    }

    /// `name: command line`, with the variables it is given.
    pub fn describe(&self) -> String {
        let mut out = format!("{}: {}", self.name, self.command.join(" "));
        if !self.env.is_empty() {
            let _ = write!(out, " (env: {})", self.env.join(", "));
        }
        out
    }

    fn check(&self) -> Result<(), String> {
        let name = &self.name;
        let mut chars = name.chars();
        if !(chars.next().is_some_and(|c| c.is_ascii_lowercase())
            && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
        {
            return Err(format!("plugin name `{name}` must be `[a-z][a-z0-9_]*`"));
        }
        let program = self
            .command
            .first()
            .filter(|p| !p.is_empty())
            .ok_or_else(|| format!("plugin `{name}` has an empty command"))?;
        // Only a program the package ships has a checksum to confirm. `sh -c …` would run
        // code nobody checked.
        let inside = Path::new(program)
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
        if !program.contains('/') || !inside {
            return Err(format!(
                "plugin `{name}`: `{program}` must be a program in the package, as ./path"
            ));
        }
        Ok(())
    }
}

pub const MANIFEST_FILE: &str = "package.ron";
pub const PACKAGE_CONFIG_FILE: &str = "config.ron";

impl Manifest {
    /// Reads and checks `dir/package.ron`; its `name` must be `name` when given.
    pub fn load(dir: &Path, name: Option<&str>) -> Result<Self, FileError> {
        let path = dir.join(MANIFEST_FILE);
        let text = read_optional(&path)?.ok_or_else(|| FileError::new(&path, "not found"))?;
        let m: Self = parse(&path, &text)?;
        let bad = |e: String| FileError::new(&path, e);
        check_name(&m.name).map_err(bad)?;
        if reference::RESERVED.contains(&m.name.as_str()) {
            return Err(bad(format!(
                "the name `{}` is reserved: keymaps.ron uses it for something else",
                m.name
            )));
        }
        if let Some(want) = name
            && m.name != want
        {
            return Err(bad(format!("names itself `{}`, not `{want}`", m.name)));
        }
        let binary = Path::new(&m.binary);
        if m.binary.is_empty()
            || !binary
                .components()
                .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
        {
            return Err(bad(format!(
                "binary `{}` must be a path inside the package directory",
                m.binary
            )));
        }
        let caps = m.caps().map_err(bad)?;
        if !m.exec.is_empty() && !caps.contains(Caps::EXEC) {
            return Err(bad(
                "`exec` lists programs without the `exec` permission".into()
            ));
        }
        if m.exec.iter().any(String::is_empty) {
            return Err(bad("`exec` has an empty program name".into()));
        }
        if !m.plugins.is_empty() && !caps.contains(Caps::PLUGIN) {
            return Err(bad("`plugins` needs the `plugin` permission".into()));
        }
        let mut names = std::collections::HashSet::new();
        for p in &m.plugins {
            p.check().map_err(bad)?;
            if !names.insert(&p.name) {
                return Err(bad(format!("plugin `{}` is declared twice", p.name)));
            }
        }
        let mut pages = std::collections::HashSet::new();
        for p in &m.pages {
            check_name(&p.id).map_err(|_| {
                bad(format!(
                    "page `{}` must be lowercase letters, digits, `-` and `_`",
                    p.id
                ))
            })?;
            if !pages.insert(&p.id) {
                return Err(bad(format!("page `{}` is listed twice", p.id)));
            }
        }
        let mut ids = std::collections::HashSet::new();
        for a in &m.actions {
            if !a
                .id
                .split_once(':')
                .is_some_and(|(c, n)| !c.is_empty() && !n.is_empty())
            {
                return Err(bad(format!("action `{}` must be `page:name`", a.id)));
            }
            if !ids.insert(&a.id) {
                return Err(bad(format!("action `{}` is listed twice", a.id)));
            }
            for p in &a.params {
                if let Some(d) = &p.default {
                    crate::bindings::typed(p, d.clone(), false)
                        .map_err(|e| bad(format!("action `{}`: default: {e}", a.id)))?;
                }
            }
        }
        m.check_adds().map_err(bad)?;
        if m.timeout_secs == Some(0) {
            return Err(bad("timeout_secs must be at least 1".into()));
        }
        Ok(m)
    }

    fn check_adds(&self) -> Result<(), String> {
        if let Some(d) = self.depends.iter().find(|d| check_name(d).is_err()) {
            return Err(format!("`depends`: `{d}` is not a package's name"));
        }
        if self.depends.contains(&self.name) {
            return Err("`depends` names the package itself".into());
        }
        for a in &self.adds {
            let what = format!("adds `{}` to `{}`", a.action, a.to);
            let Some(Place::Page { package, .. }) = reference::place(&a.to) else {
                return Err(format!("{what}: `to` must be `page:package:page`"));
            };
            if !self.depends.iter().any(|d| d == package) {
                return Err(format!("{what}, but `{package}` is not in `depends`"));
            }
            if a.key.is_empty() {
                return Err(format!("{what} without a key"));
            }
            match self.actions.iter().filter(|e| a.means(&e.id)).count() {
                1 => {}
                0 => return Err(format!("{what}, which is not in `actions`")),
                _ => return Err(format!("{what}: several pages have it, write `page:name`")),
            }
        }
        Ok(())
    }

    pub fn caps(&self) -> Result<Caps, String> {
        Caps::parse_all(&self.permissions).map_err(|e| e.to_string())
    }
}

/// The package's `config.ron` as JSON; `null` without one.
pub fn package_config(dir: &Path) -> Result<Value, FileError> {
    let path = dir.join(PACKAGE_CONFIG_FILE);
    match read_optional(&path)? {
        Some(text) => parse(&path, &text),
        None => Ok(Value::Null),
    }
}

pub(crate) const BUILTINS: &[(&str, &[&str])] = &[
    ("up", &["k", "up"]),
    ("down", &["j", "down"]),
    ("top", &["g", "home"]),
    ("bottom", &["G", "end"]),
    ("page_up", &["pageup", "ctrl+u"]),
    ("page_down", &["pagedown", "ctrl+d"]),
    ("toggle_select", &["space"]),
    ("select_all", &["ctrl+a"]),
    ("select_none", &["esc"]),
    ("focus_query", &["/"]),
];

/// The shell's own keys.
pub(crate) const GLOBAL: &[(&str, &[&str])] = &[
    ("next_page", &["]"]),
    ("prev_page", &["["]),
    ("focus_projects", &["P", "F"]),
    ("diagnostics", &["D"]),
    ("refresh", &["r", "f5"]),
    ("help", &["?"]),
    ("quit", &["q", "ctrl+c", "ctrl+q"]),
];

fn quoted(s: &str) -> String {
    ron::to_string(&s).unwrap_or_else(|_| "\"\"".into())
}

/// `"key": "action",` lines.
fn lines(bindings: &[(String, String)]) -> String {
    bindings.iter().fold(String::new(), |mut s, (key, action)| {
        let _ = writeln!(s, "        {}: {},", quoted(key), quoted(action));
        s
    })
}

fn default_keymaps_text() -> String {
    let global: Vec<(String, String)> = [(Own::List as fn(_) -> _, BUILTINS), (Own::Shell, GLOBAL)]
        .into_iter()
        .flat_map(|(own, table)| {
            table.iter().flat_map(move |(name, keys)| {
                keys.iter()
                    .map(move |k| ((*k).to_owned(), reference::name(own(name))))
            })
        })
        .collect();
    format!(
        "// vett key bindings: what each key runs, by where it is pressed (\"global\", or a\n\
         // \"page:package:page\"). A value is \"action:package:page:action\", a page to go\n\
         // to (\"page:package:page\" or (go: \"…\", query: \"…\")), or\n\
         // (action: \"…\", params: {{\"name\": \"{{row.field}}\"}}); \"none\" unbinds a key.\n\
         // Edit freely: vett never changes a line you have here, and an action you do not\n\
         // mention keeps its default keys.\n\
         {{\n    \"global\": {{\n{}    }},\n}}\n",
        lines(&global)
    )
}

/// The groups of `package`'s default keys.
fn package_groups(package: &str, commands: &[Command]) -> String {
    let mut groups: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for c in commands {
        let place = match c.context() {
            "detail" => format!("pane:{package}:{}:detail", c.tab),
            _ => format!("page:{package}:{}", c.tab),
        };
        let group = groups.entry(place).or_default();
        for key in &c.keys {
            if !group.iter().any(|(k, _)| k == key) {
                group.push((
                    key.clone(),
                    format!("action:{package}:{}:{}", c.tab, c.name),
                ));
            }
        }
    }
    groups
        .into_iter()
        .filter(|(_, bindings)| !bindings.is_empty())
        .fold(String::new(), |mut s, (place, bindings)| {
            let _ = writeln!(s, "    {}: {{\n{}    }},", quoted(&place), lines(&bindings));
            s
        })
}

/// Adds `package`'s default keys, unless the file speaks of the package already or is
/// missing (the next scaffold creates it). Everything else stays as it is.
pub fn add_package_keys(path: &Path, package: &str, commands: &[Command]) -> Result<(), FileError> {
    let Some(text) = read_optional(path)? else {
        return Ok(());
    };
    let keys = KeyFile::parse(&text).map_err(|e| FileError::new(path, e))?;
    let ours = |name: &str| name == package || reference::parts(package).any(|p| p == name);
    let mentioned = keys.groups.iter().any(|(group, entries)| {
        reference::place(group).and_then(Place::package).is_some_and(ours)
            || entries.iter().any(|(_, b)| {
                matches!(reference::target(&b.action), Ok(Target::Action { package: p, .. }) if ours(p))
            })
    });
    let groups = package_groups(package, commands);
    if mentioned || groups.is_empty() {
        return Ok(());
    }
    let edited = ron_edit::append_root(&text, &groups)
        .ok_or_else(|| FileError::new(path, "cannot find where to add the package's keys"))?;
    KeyFile::parse(&edited).map_err(|e| FileError::new(path, e))?;
    write_atomic(path, edited.as_bytes())
}

/// Whether `text` is a `keymaps.ron` from before keys were bound to actions.
fn is_earlier_keymap(text: &str) -> bool {
    #[derive(Deserialize)]
    #[serde(default, deny_unknown_fields)]
    struct Earlier {
        builtins: Value,
        global: Value,
        packages: Value,
    }
    impl Default for Earlier {
        fn default() -> Self {
            Self {
                builtins: Value::Null,
                global: Value::Null,
                packages: Value::Null,
            }
        }
    }
    ron_options().from_str::<Earlier>(text).is_ok_and(|e| {
        [e.builtins, e.global, e.packages]
            .iter()
            .any(Value::is_object)
    })
}

/// What `keymaps.ron` says; empty without one.
pub fn keymaps(path: &Path) -> Result<KeyFile, FileError> {
    match read_optional(path)? {
        Some(text) => KeyFile::parse(&text).map_err(|e| {
            if is_earlier_keymap(&text) {
                let e = "this is vett's earlier format, which bound keys by name; the default \
                         keys are used. To start from today's, move it away and restart the \
                         daemon: vett writes a new one";
                return FileError::new(path, e);
            }
            FileError::new(path, e)
        }),
        None => Ok(KeyFile::default()),
    }
}

/// `theme.ron` as JSON; `null` without one.
pub fn theme(path: &Path) -> Result<Value, FileError> {
    match read_optional(path)? {
        Some(text) => parse(path, &text),
        None => Ok(Value::Null),
    }
}

const ROOT_TEXT: &str = "\
// What vett loads. Paths are relative to this directory.
(
    keymaps: \"keymaps.ron\",
    config: \"config.ron\",
    theme: \"theme.ron\",
    mobile: \"mobile.ron\",
    // (name: \"github\", enabled: true, projects: [\"owner/name\"])
    packages: [
    ],
    // Which tab each page shows in; without it, one tab per package.
    // tabs: [
    //     \"page:github:prs\",
    //     (title: \"Work\", key: \"w\", pages: [\"page:tasks:tasks\", \"page:git:worktrees\"]),
    // ],
)
";

const THEME_TEXT: &str = "\
// vett's look. `appearance` is \"system\", \"light\" or \"dark\"; `colors` overrides named
// colours, e.g. { \"accent\": \"#5f87ff\" }.
(
    appearance: \"system\",
    colors: {},
)
";

const MOBILE_TEXT: &str = "\
// The phone app's tabs, in order. Without `tabs`, those of vett.ron that have pages for a
// phone.
(
    // tabs: [
    //     \"page:github:prs\",
    //     (title: \"Work\", icon: \"tasks\", pages: [\"page:tasks:tasks\", \"page:git:worktrees\"]),
    // ],
)
";

const CONFIG_TEXT: &str = "\
// vett settings, e.g.
// user: (login: \"octocat\"),
// terminal: (command: \"kitty\"),
(
)
";

/// Creates whichever of `vett.ron`, `keymaps.ron`, `theme.ron`, `mobile.ron` and `config.ron`
/// are missing.
/// `config.ron` is left alone while a `config.toml` still waits to be migrated.
pub fn scaffold(paths: &Paths) -> Result<(), FileError> {
    create_missing(&paths.root_config_file(), ROOT_TEXT)?;
    let root = RootConfig::load(paths)?;
    create_missing(&root.keymaps_path(paths), &default_keymaps_text())?;
    create_missing(&root.theme_path(paths), THEME_TEXT)?;
    create_missing(&root.mobile_path(paths), MOBILE_TEXT)?;
    if !paths.config_file().exists() {
        create_missing(&root.config_path(paths), CONFIG_TEXT)?;
    }
    fs::create_dir_all(paths.packages_dir()).map_err(|e| FileError::new(&paths.packages_dir(), e))
}

/// Adds or replaces nothing: appends `entry` to `vett.ron` unless the package is listed.
pub fn add_entry(paths: &Paths, entry: &PackageEntry) -> Result<bool, FileError> {
    let path = paths.root_config_file();
    create_missing(&path, ROOT_TEXT)?;
    if RootConfig::load(paths)?
        .packages
        .iter()
        .any(|p| p.name == entry.name)
    {
        return Ok(false);
    }
    let text = read_optional(&path)?.unwrap_or_default();
    let mut line = format!("(name: {}, enabled: {}", quoted(&entry.name), entry.enabled);
    if !entry.projects.is_empty() {
        let projects: Vec<String> = entry.projects.iter().map(|p| quoted(p)).collect();
        let _ = write!(line, ", projects: [{}]", projects.join(", "));
    }
    line.push(')');
    let edited = ron_edit::append(&text, "packages", ('[', ']'), &line)
        .ok_or_else(|| FileError::new(&path, "cannot find where to add the package"))?;
    parse::<RootConfig>(&path, &edited)?;
    write_atomic(&path, edited.as_bytes())?;
    Ok(true)
}

/// Removes the package's entry from `vett.ron`; `false` when it had none.
pub fn remove_entry(paths: &Paths, name: &str) -> Result<bool, FileError> {
    let path = paths.root_config_file();
    let before = RootConfig::load(paths)?;
    if !before.packages.iter().any(|p| p.name == name) {
        return Ok(false);
    }
    let text = read_optional(&path)?.unwrap_or_default();
    let edited = ron_edit::remove(&text, "packages", |element| {
        parse::<PackageEntry>(&path, element).is_ok_and(|e| e.name == name)
    })
    .ok_or_else(|| FileError::new(&path, "cannot find the package list"))?;
    let after: RootConfig = parse(&path, &edited)?;
    if after.packages.iter().any(|p| p.name == name) {
        return Err(FileError::new(
            &path,
            format!("cannot remove `{name}` automatically; delete its entry by hand"),
        ));
    }
    write_atomic(&path, edited.as_bytes())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> (tempfile::TempDir, Paths) {
        let d = tempfile::tempdir().unwrap();
        let p = Paths::from_home(d.path());
        (d, p)
    }

    fn command(tab: &str, name: &str, keys: &[&str]) -> Command {
        Command {
            tab: tab.into(),
            name: name.into(),
            keys: keys.iter().map(|k| (*k).to_owned()).collect(),
            short: name.into(),
            help: name.into(),
            on_item: false,
            ..Command::default()
        }
    }

    fn resolve(path: &Path) -> crate::bindings::Resolved {
        crate::bindings::Catalog::default().resolve(&keymaps(path).unwrap())
    }

    #[test]
    fn scaffolds_once_and_never_overwrites() {
        let (_d, paths) = home();
        scaffold(&paths).unwrap();
        let root = RootConfig::load(&paths).unwrap();
        assert_eq!(root, RootConfig::default());
        let path = root.keymaps_path(&paths);
        let keys = resolve(&path);
        assert_eq!(keys.problems, Vec::<String>::new());
        assert_eq!(keys.builtins["down"], ["j", "down"]);
        assert_eq!(keys.global["quit"], ["q", "ctrl+c", "ctrl+q"]);
        assert_eq!(
            theme(&root.theme_path(&paths)).unwrap()["appearance"],
            "system"
        );
        fs::write(&path, "{\"global\": {\"n\": \"vett:list:down\"}}").unwrap();
        scaffold(&paths).unwrap();
        let keys = resolve(&path);
        assert_eq!(keys.builtins["down"], ["n"]);
        assert_eq!(keys.builtins["up"], ["k", "up"], "left out: the default");
    }

    #[test]
    fn a_new_package_gets_its_groups_once() {
        let (_d, paths) = home();
        scaffold(&paths).unwrap();
        let path = RootConfig::default().keymaps_path(&paths);
        add_package_keys(&path, "a", &[command("t", "go", &["x"])]).unwrap();
        add_package_keys(&path, "b", &[command("u", "go", &[])]).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let edited = text.replace(
            "\"x\": \"action:a:t:go\"",
            "\"y\": \"action:a:t:go\" /* mine */",
        );
        assert_ne!(edited, text);
        fs::write(&path, &edited).unwrap();
        add_package_keys(
            &path,
            "a",
            &[command("t", "go", &["x"]), command("t", "new", &["n"])],
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), edited);
    }

    #[test]
    fn a_package_bound_in_the_new_spelling_is_mentioned() {
        let (_d, paths) = home();
        let path = RootConfig::default().keymaps_path(&paths);
        for text in [
            r#"{"page:a:t": {"y": "none"}}"#,
            r#"{"global": {"y": "action:a:t:go"}}"#,
        ] {
            write_atomic(&path, text.as_bytes()).unwrap();
            add_package_keys(&path, "a", &[command("t", "go", &["x"])]).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn a_package_cannot_take_a_reserved_name() {
        let d = tempfile::tempdir().unwrap();
        for name in ["page", "pane", "action", "shell", "vett", "global"] {
            let text = format!(r#"(name: "{name}", version: "1", binary: "a")"#);
            fs::write(d.path().join(MANIFEST_FILE), text).unwrap();
            let e = Manifest::load(d.path(), None).unwrap_err().to_string();
            assert!(e.contains("reserved"), "{name}: {e}");
        }
    }

    #[test]
    fn entries_are_added_and_removed_in_place() {
        let (_d, paths) = home();
        scaffold(&paths).unwrap();
        for name in ["a", "b"] {
            let entry = PackageEntry {
                name: name.into(),
                enabled: true,
                projects: vec!["o/r".into()],
            };
            assert!(add_entry(&paths, &entry).unwrap());
            assert!(!add_entry(&paths, &entry).unwrap());
        }
        assert!(remove_entry(&paths, "a").unwrap());
        assert!(!remove_entry(&paths, "a").unwrap());
        let root = RootConfig::load(&paths).unwrap();
        assert_eq!(root.packages.len(), 1);
        assert_eq!(root.packages[0].name, "b");
        let text = fs::read_to_string(paths.root_config_file()).unwrap();
        assert!(text.contains("// What vett loads"), "{text}");
    }

    #[test]
    fn manifests_are_checked_and_package_config_is_json() {
        let d = tempfile::tempdir().unwrap();
        let write = |text: &str| fs::write(d.path().join(MANIFEST_FILE), text).unwrap();
        write(r#"(name: "a", version: "1", binary: "a", permissions: ["exec", "ui"])"#);
        let m = Manifest::load(d.path(), Some("a")).unwrap();
        assert_eq!(m.caps().unwrap(), Caps::EXEC | Caps::UI);
        assert!(Manifest::load(d.path(), Some("b")).is_err());
        for bad in [
            r#"(name: "A", version: "1", binary: "a")"#,
            r#"(name: "a", version: "1", binary: "../a")"#,
            r#"(name: "a", version: "1", binary: "/bin/sh")"#,
            r#"(name: "a", version: "1", binary: "a", permissions: ["root"])"#,
            r#"(name: "a", version: "1", binary: "a", extra: 1)"#,
        ] {
            write(bad);
            assert!(Manifest::load(d.path(), None).is_err(), "{bad}");
        }
        assert_eq!(package_config(d.path()).unwrap(), Value::Null);
        fs::write(
            d.path().join(PACKAGE_CONFIG_FILE),
            r#"(a: 1, b: [true, "x"], c: Some(2), d: {"k": ()})"#,
        )
        .unwrap();
        assert_eq!(
            package_config(d.path()).unwrap(),
            serde_json::json!({"a": 1, "b": [true, "x"], "c": 2, "d": {"k": null}})
        );
    }

    #[test]
    fn mistakes_in_vett_ron_say_what_and_where() {
        let (_d, paths) = home();
        for (text, wanted) in [
            ("(tabs: [", "Unexpected end"),
            ("(tab: [])", "tab"),
            (r#"(tabs: "page:a:b")"#, "1:7-1:8: Expected opening `[`"),
            (
                r#"(tabs: [(title: "T")])"#,
                "\"page:PACKAGE:PAGE\" or (title:",
            ),
            (
                r#"(tabs: [(title: "T", pages: [], color: 1)])"#,
                "\"page:PACKAGE:PAGE\" or (title:",
            ),
            ("(tabs: [3])", "\"page:PACKAGE:PAGE\" or (title:"),
            (
                r#"(packages: [(name: "a"), (name: "a")])"#,
                "`a` is listed twice",
            ),
        ] {
            write_atomic(&paths.root_config_file(), text.as_bytes()).unwrap();
            let e = RootConfig::load(&paths).unwrap_err().to_string();
            assert!(e.contains("vett.ron") && e.contains(wanted), "{text}: {e}");
        }
        for (text, tabs) in [("()", None), ("(tabs: [])", Some(0))] {
            write_atomic(&paths.root_config_file(), text.as_bytes()).unwrap();
            let root = RootConfig::load(&paths).unwrap();
            assert_eq!(root.tabs.map(|t| t.len()), tabs, "{text}");
        }
    }

    #[test]
    fn the_mobile_ron_vett_writes_works_as_it_is_and_uncommented() {
        let (_d, paths) = home();
        scaffold(&paths).unwrap();
        let path = RootConfig::load(&paths).unwrap().mobile_path(&paths);
        assert_eq!(MobileConfig::load(&path).unwrap().tabs, None);
        let text = fs::read_to_string(&path).unwrap();
        let edited = text.replace("    // ", "    ");
        fs::write(&path, &edited).unwrap();
        scaffold(&paths).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), edited, "overwritten");
        let tabs = MobileConfig::load(&path).unwrap().tabs.unwrap();
        assert_eq!(tabs[0], TabEntry::Page("page:github:prs".into()));
        let TabEntry::Tab(work) = &tabs[1] else {
            panic!("{tabs:?}")
        };
        assert_eq!(
            (work.title.as_str(), work.icon.as_deref(), work.pages.len()),
            ("Work", Some("tasks"), 2)
        );
        fs::remove_file(&path).unwrap();
        assert_eq!(MobileConfig::load(&path).unwrap(), MobileConfig::default());
    }

    #[test]
    fn mobile_ron_is_found_through_vett_ron() {
        let (_d, paths) = home();
        let text = r#"(mobile: "phone/tabs.ron")"#;
        write_atomic(&paths.root_config_file(), text.as_bytes()).unwrap();
        scaffold(&paths).unwrap();
        assert!(paths.config_dir.join("phone/tabs.ron").exists());
        assert!(!paths.config_dir.join("mobile.ron").exists());
    }

    #[test]
    fn mistakes_in_mobile_ron_say_what_and_where() {
        let (_d, paths) = home();
        let path = RootConfig::default().mobile_path(&paths);
        let form = "\"page:PACKAGE:PAGE\" or (title: \"…\", icon:";
        for (text, wanted) in [
            ("(tabs: [", "Unexpected end"),
            ("(tab: [])", "tab"),
            (r#"(tabs: "page:a:b")"#, "1:7-1:8: Expected opening `[`"),
            (r#"(tabs: [(title: "T")])"#, form),
            (r#"(tabs: [(title: "T", key: "t", pages: [])])"#, form),
            ("(tabs: [3])", form),
        ] {
            write_atomic(&path, text.as_bytes()).unwrap();
            let e = MobileConfig::load(&path).unwrap_err().to_string();
            assert!(
                e.contains("mobile.ron") && e.contains(wanted),
                "{text}: {e}"
            );
        }
        // And only there.
        let text = r#"(tabs: [(title: "T", icon: "i", pages: [])])"#;
        write_atomic(&path, text.as_bytes()).unwrap();
        MobileConfig::load(&path).unwrap();
        write_atomic(&paths.root_config_file(), text.as_bytes()).unwrap();
        RootConfig::load(&paths).unwrap_err();
    }

    #[test]
    fn a_keymap_that_cannot_be_read_says_how_it_should_look() {
        let (_d, paths) = home();
        let path = RootConfig::default().keymaps_path(&paths);
        for text in ["", "[1]", "{ \"global\": ", "{ \"global\": [] }"] {
            write_atomic(&path, text.as_bytes()).unwrap();
            let e = keymaps(&path).unwrap_err().to_string();
            assert!(e.contains("keymaps.ron"), "{text}: {e}");
            assert!(e.contains("\"action:package:page:action\""), "{text}: {e}");
        }
        // What vett itself wrote before keys were bound to actions.
        for text in [
            "// mine\n(\n    builtins: { \"down\": [\"j\"] },\n    global: {},\n    packages: {},\n)",
            "(global: { \"quit\": [\"q\"] })",
        ] {
            write_atomic(&path, text.as_bytes()).unwrap();
            let e = keymaps(&path).unwrap_err().to_string();
            assert!(e.contains("earlier format"), "{text}: {e}");
            assert!(e.contains("move it away"), "{text}: {e}");
        }
    }

    #[test]
    fn a_package_adds_only_its_own_actions_to_pages_it_depends_on() {
        let dir = tempfile::tempdir().unwrap();
        let load = |more: &str| {
            let text = format!(
                r#"(name: "tasks", version: "1", binary: "bin", actions: [
                    (id: "tasks:new"), (id: "a:twice"), (id: "b:twice")], {more})"#
            );
            fs::write(dir.path().join(MANIFEST_FILE), text).unwrap();
            Manifest::load(dir.path(), None).map_err(|e| e.to_string())
        };
        let adds = |to: &str, action: &str, key: &str| {
            format!(
                r#"depends: ["github"], adds: [(to: "{to}", action: "{action}", key: "{key}")]"#
            )
        };
        let good = load(&adds("page:github:prs", "new", "T")).unwrap();
        assert_eq!(good.adds[0].describe(), "`new` on page:github:prs, key T");
        load(&adds("page:github:prs", "b:twice", "T")).unwrap();
        for (more, why) in [
            (adds("page:git:worktrees", "new", "T"), "not in `depends`"),
            (
                adds("github:prs", "new", "T"),
                "must be `page:package:page`",
            ),
            (adds("page:github:prs", "gone", "T"), "not in `actions`"),
            (adds("page:github:prs", "twice", "T"), "several pages"),
            (adds("page:github:prs", "new", ""), "without a key"),
            (r#"depends: ["tasks"]"#.into(), "itself"),
            (r#"depends: ["No"]"#.into(), "not a package's name"),
        ] {
            let e = load(&more).unwrap_err();
            assert!(e.contains(why), "{more}: {e}");
        }
    }
}
