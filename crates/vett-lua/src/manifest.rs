//! The package manifest: the table `init.luau` returns through `vett.package{...}`, checked
//! into a typed [`Manifest`]. Every problem is reported at once, with suggestions.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use mlua::{Function, Table, Value};
use serde::Serialize;
use vett_engine::{Caps, Effect, Registry};

use crate::util::{is_ident, is_ident_dash, is_view_name};
use vett_engine::suggest::{hint, suggest};

/// Keys a manifest may have.
pub const KEYS: &[&str] = &[
    "name",
    "version",
    "description",
    "caps",
    "confirm_free",
    "overrides",
    "plugins",
    "tabs",
    "commands",
    "views",
    "fns",
    "hooks",
];

/// What a package may declare it replaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OverrideKind {
    /// A whole package of the same name.
    Package,
    Tab,
    Command,
    View,
    /// A function, by its full name (`pkg.name`).
    Fn,
}

impl OverrideKind {
    pub const ALL: [OverrideKind; 5] = [
        OverrideKind::Package,
        OverrideKind::Tab,
        OverrideKind::Command,
        OverrideKind::View,
        OverrideKind::Fn,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            OverrideKind::Package => "package",
            OverrideKind::Tab => "tab",
            OverrideKind::Command => "command",
            OverrideKind::View => "view",
            OverrideKind::Fn => "fn",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// A named thing a package defines: `tab:prs`, `fn:git.status`, `package:prs`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct Symbol {
    pub kind: OverrideKind,
    pub name: String,
}

impl Symbol {
    pub fn new(kind: OverrideKind, name: impl Into<String>) -> Self {
        Symbol {
            kind,
            name: name.into(),
        }
    }
}

impl fmt::Display for Symbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.kind.as_str(), self.name)
    }
}

/// An out-of-process plugin the package starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PluginSpec {
    /// Program and arguments; no shell.
    pub cmd: Vec<String>,
}

/// A checked manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Manifest {
    pub name: String,
    pub version: semver::Version,
    pub description: Option<String>,
    /// What the package asks for (before source ceilings and trust).
    pub caps: Caps,
    /// Destructive primitives this package may run without a person.
    pub confirm_free: Vec<String>,
    pub overrides: Vec<Symbol>,
    pub plugins: BTreeMap<String, PluginSpec>,
    pub tabs: Vec<String>,
    pub commands: Vec<String>,
    pub views: Vec<String>,
}

impl Manifest {
    /// `confirm_free` in the shape `Cx` wants.
    pub fn confirm_free_names(&self) -> Arc<[Arc<str>]> {
        self.confirm_free
            .iter()
            .map(|s| Arc::from(s.as_str()))
            .collect()
    }

    /// The symbols the manifest's exports define (tabs, commands, views).
    pub fn export_symbols(&self) -> impl Iterator<Item = Symbol> + '_ {
        fn syms(kind: OverrideKind, v: &[String]) -> impl Iterator<Item = Symbol> + '_ {
            v.iter().map(move |n| Symbol::new(kind, n.clone()))
        }
        syms(OverrideKind::Tab, &self.tabs)
            .chain(syms(OverrideKind::Command, &self.commands))
            .chain(syms(OverrideKind::View, &self.views))
    }
}

/// One problem in a manifest.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    #[error("missing required field `{0}`")]
    Missing(&'static str),
    #[error("`{field}` must be {expected}, got {got}")]
    Type {
        field: String,
        expected: &'static str,
        got: String,
    },
    #[error("unknown field `{name}`{hint}", hint = hint(*.suggestion))]
    UnknownKey {
        name: String,
        suggestion: Option<&'static str>,
    },
    #[error("invalid {what} `{name}`: use `{rule}`")]
    BadName {
        what: &'static str,
        name: String,
        rule: &'static str,
    },
    #[error("package name `{name}` must match its directory `{dir}`")]
    NameMismatch { name: String, dir: String },
    #[error("`version` `{0}` is not a semantic version (like 1.2.0): {1}")]
    Version(String, String),
    #[error("`caps`: {0}")]
    Cap(String),
    #[error("`confirm_free`: no primitive `{name}`{hint}", hint = hint(.suggestion.as_deref()))]
    UnknownPrimitive {
        name: String,
        suggestion: Option<String>,
    },
    #[error(
        "`confirm_free`: `{name}` is {effect}, not destructive; only destructive primitives need confirmation"
    )]
    NotDestructive { name: String, effect: Effect },
    #[error(
        "`overrides`: `{0}` must look like `kind:name` (kinds: package, tab, command, view, fn)"
    )]
    OverrideShape(String),
    #[error("`overrides`: unknown kind `{kind}`{hint}", hint = hint(*.suggestion))]
    OverrideKind {
        kind: String,
        suggestion: Option<&'static str>,
    },
    #[error("`plugins.{0}`: `cmd` must be a non-empty list of non-empty strings")]
    PluginCmd(String),
    #[error("`plugins.{name}`: unknown field `{key}`")]
    PluginKey { name: String, key: String },
    #[error("`plugins` needs the `plugin` capability in `caps`")]
    PluginCap,
    #[error("`{0}` lists `{1}` twice")]
    Duplicate(&'static str, String),
}

/// Every problem found in a manifest, in field order.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub struct ManifestErrors(pub Vec<ManifestError>);

impl fmt::Display for ManifestErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid package manifest: ")?;
        for (i, e) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str("; ")?;
            }
            write!(f, "{e}")?;
        }
        Ok(())
    }
}

/// A parsed manifest plus the functions and hooks it declares inline.
pub(crate) struct Parsed {
    pub manifest: Manifest,
    pub fns: Vec<(String, Function)>,
    pub hooks: Vec<(String, Function)>,
}

impl fmt::Debug for Parsed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Parsed")
            .field("manifest", &self.manifest)
            .field("fns", &self.fns.iter().map(|f| &f.0).collect::<Vec<_>>())
            .field(
                "hooks",
                &self.hooks.iter().map(|h| &h.0).collect::<Vec<_>>(),
            )
            .finish()
    }
}

/// The Luau name of a value's type (integers are numbers to scripts).
fn type_name(v: &Value) -> String {
    match v {
        Value::Integer(_) | Value::Number(_) => "number".to_owned(),
        other => other.type_name().to_owned(),
    }
}

struct Checker<'a> {
    errs: Vec<ManifestError>,
    registry: &'a Registry,
}

impl Checker<'_> {
    fn ty(&mut self, field: impl Into<String>, expected: &'static str, got: &Value) {
        self.errs.push(ManifestError::Type {
            field: field.into(),
            expected,
            got: type_name(got),
        });
    }

    fn string(&mut self, field: &'static str, v: Value) -> Option<String> {
        match v {
            Value::String(s) => Some(s.to_string_lossy()),
            other => {
                self.ty(field, "a string", &other);
                None
            }
        }
    }

    /// A Luau array of strings, without duplicates.
    fn string_list(&mut self, field: &'static str, v: Value) -> Vec<String> {
        let Value::Table(t) = v else {
            self.ty(field, "a list of strings", &v);
            return Vec::new();
        };
        let mut out: Vec<String> = Vec::new();
        let mut count = 0usize;
        for pair in t.pairs::<Value, Value>() {
            let Ok((k, v)) = pair else { continue };
            count += 1;
            if !matches!(k, Value::Integer(_) | Value::Number(_)) {
                self.ty(field, "a list of strings", &Value::Table(t.clone()));
                return Vec::new();
            }
            match v {
                Value::String(s) => {
                    let s = s.to_string_lossy();
                    if out.contains(&s) {
                        self.errs.push(ManifestError::Duplicate(field, s));
                    } else {
                        out.push(s);
                    }
                }
                other => self.ty(format!("{field}[{count}]"), "a string", &other),
            }
        }
        if count != t.raw_len() {
            self.ty(field, "a list of strings", &Value::Table(t));
            return Vec::new();
        }
        out
    }

    /// A table keyed by names; returns `(name, value)` sorted by name.
    fn named(
        &mut self,
        field: &'static str,
        v: Value,
        valid: fn(&str) -> bool,
        rule: &'static str,
    ) -> Vec<(String, Value)> {
        let Value::Table(t) = v else {
            self.ty(field, "a table of named entries", &v);
            return Vec::new();
        };
        let mut out = Vec::new();
        for pair in t.pairs::<Value, Value>() {
            let Ok((k, v)) = pair else { continue };
            let Value::String(k) = k else {
                self.ty(format!("{field} key"), "a string", &k);
                continue;
            };
            let k = k.to_string_lossy();
            if valid(&k) {
                out.push((k, v));
            } else {
                self.errs.push(ManifestError::BadName {
                    what: field,
                    name: k,
                    rule,
                });
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    fn confirm_free(&mut self, names: Vec<String>) -> Vec<String> {
        let mut ok = Vec::new();
        for n in names {
            match self.registry.get(&n) {
                None => self.errs.push(ManifestError::UnknownPrimitive {
                    suggestion: self.registry.suggest(&n).map(str::to_owned),
                    name: n,
                }),
                Some(e) if e.effect() != Effect::Destructive => {
                    self.errs.push(ManifestError::NotDestructive {
                        name: n,
                        effect: e.effect(),
                    });
                }
                Some(_) => ok.push(n),
            }
        }
        ok
    }

    fn overrides(&mut self, names: Vec<String>) -> Vec<Symbol> {
        let mut out = Vec::new();
        for n in names {
            let Some((kind, name)) = n.split_once(':').filter(|(_, b)| !b.is_empty()) else {
                self.errs.push(ManifestError::OverrideShape(n));
                continue;
            };
            match OverrideKind::parse(kind) {
                Some(k) => out.push(Symbol::new(k, name)),
                None => self.errs.push(ManifestError::OverrideKind {
                    suggestion: suggest(kind, OverrideKind::ALL.map(OverrideKind::as_str)),
                    kind: kind.to_owned(),
                }),
            }
        }
        out
    }

    fn plugins(&mut self, v: Value) -> BTreeMap<String, PluginSpec> {
        let mut out = BTreeMap::new();
        for (name, spec) in self.named("plugins", v, is_ident, "[a-z_][a-z0-9_]*") {
            let Value::Table(t) = spec else {
                self.ty(
                    format!("plugins.{name}"),
                    "a table like { cmd = {...} }",
                    &spec,
                );
                continue;
            };
            let mut cmd = None;
            for pair in t.pairs::<Value, Value>() {
                let Ok((k, v)) = pair else { continue };
                match k {
                    Value::String(k) if k == "cmd" => {
                        let before = self.errs.len();
                        let list = self.string_list("plugins.cmd", v);
                        if self.errs.len() > before
                            || list.is_empty()
                            || list.iter().any(String::is_empty)
                        {
                            self.errs.truncate(before);
                            self.errs.push(ManifestError::PluginCmd(name.clone()));
                        } else {
                            cmd = Some(list);
                        }
                    }
                    other => self.errs.push(ManifestError::PluginKey {
                        name: name.clone(),
                        key: match other {
                            Value::String(s) => s.to_string_lossy(),
                            o => type_name(&o),
                        },
                    }),
                }
            }
            match cmd {
                Some(cmd) => {
                    out.insert(name, PluginSpec { cmd });
                }
                None => {
                    if !self
                        .errs
                        .iter()
                        .any(|e| matches!(e, ManifestError::PluginCmd(n) if *n == name))
                    {
                        self.errs.push(ManifestError::PluginCmd(name));
                    }
                }
            }
        }
        out
    }

    fn functions(
        &mut self,
        field: &'static str,
        entries: Vec<(String, Value)>,
    ) -> Vec<(String, Function)> {
        let mut out = Vec::new();
        for (name, v) in entries {
            match v {
                Value::Function(f) => out.push((name, f)),
                Value::Table(t) if field == "hooks" => {
                    for (i, v) in t.sequence_values::<Value>().enumerate() {
                        match v {
                            Ok(Value::Function(f)) => out.push((name.clone(), f)),
                            Ok(o) => self.ty(format!("hooks.{name}[{}]", i + 1), "a function", &o),
                            Err(_) => {}
                        }
                    }
                }
                other => self.ty(
                    format!("{field}.{name}"),
                    if field == "hooks" {
                        "a function or a list of functions"
                    } else {
                        "a function"
                    },
                    &other,
                ),
            }
        }
        out
    }
}

pub(crate) fn is_hook_kind(s: &str) -> bool {
    let mut c = s.chars();
    s.len() <= 128
        && c.next().is_some_and(|f| f.is_ascii_lowercase())
        && c.all(|ch| {
            ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '_' | '.' | ':' | '-')
        })
}

fn required<T>(
    c: &mut Checker<'_>,
    field: &'static str,
    v: Option<Value>,
    check: impl FnOnce(&mut Checker<'_>, String) -> Option<T>,
) -> Option<T> {
    match v {
        None => {
            c.errs.push(ManifestError::Missing(field));
            None
        }
        Some(v) => c.string(field, v).and_then(|s| check(c, s)),
    }
}

fn check_name(c: &mut Checker<'_>, name: String, dir: &str) -> Option<String> {
    if !is_ident_dash(&name) {
        c.errs.push(ManifestError::BadName {
            what: "package name",
            name,
            rule: "[a-z][a-z0-9_-]*",
        });
        None
    } else if name != dir {
        c.errs.push(ManifestError::NameMismatch {
            name,
            dir: dir.to_owned(),
        });
        None
    } else {
        Some(name)
    }
}

fn check_version(c: &mut Checker<'_>, s: String) -> Option<semver::Version> {
    match semver::Version::parse(&s) {
        Ok(v) => Some(v),
        Err(e) => {
            c.errs.push(ManifestError::Version(s, e.to_string()));
            None
        }
    }
}

/// Splits the manifest into known fields, reporting unknown keys.
fn fields(c: &mut Checker<'_>, table: &Table) -> BTreeMap<&'static str, Value> {
    let mut fields = BTreeMap::new();
    for pair in table.pairs::<Value, Value>() {
        let Ok((key, value)) = pair else { continue };
        match &key {
            Value::String(s) => {
                let s = s.to_string_lossy();
                match KEYS.iter().find(|k| **k == s) {
                    Some(k) => {
                        fields.insert(*k, value);
                    }
                    None => c.errs.push(ManifestError::UnknownKey {
                        suggestion: suggest(&s, KEYS.iter().copied()),
                        name: s,
                    }),
                }
            }
            other => c.ty("manifest key", "a string", other),
        }
    }
    fields
}

/// Checks a manifest table. `dir` is the package directory name, which `name` must match.
pub(crate) fn parse(
    table: &Table,
    dir: &str,
    registry: &Registry,
) -> Result<Parsed, ManifestErrors> {
    let mut c = Checker {
        errs: Vec::new(),
        registry,
    };
    let mut fields = fields(&mut c, table);
    let mut take = |k| fields.remove(k);

    let name = required(&mut c, "name", take("name"), |c, n| check_name(c, n, dir));
    let version = required(&mut c, "version", take("version"), check_version);
    let description = take("description").and_then(|v| c.string("description", v));
    let caps = take("caps").map_or(Caps::empty(), |v| {
        let names = c.string_list("caps", v);
        Caps::parse_all(&names).unwrap_or_else(|e| {
            c.errs.push(ManifestError::Cap(e.to_string()));
            Caps::empty()
        })
    });
    let confirm_free = take("confirm_free").map_or_else(Vec::new, |v| {
        let names = c.string_list("confirm_free", v);
        c.confirm_free(names)
    });
    let overrides = take("overrides").map_or_else(Vec::new, |v| {
        let names = c.string_list("overrides", v);
        c.overrides(names)
    });
    let plugins_value = take("plugins");
    let declares_plugins = matches!(&plugins_value, Some(Value::Table(t)) if t.pairs::<Value, Value>().next().is_some());
    let plugins = plugins_value.map_or_else(BTreeMap::new, |v| c.plugins(v));
    if declares_plugins && !caps.contains(Caps::PLUGIN) {
        c.errs.push(ManifestError::PluginCap);
    }
    let mut names = |c: &mut Checker, k: &'static str| -> Vec<String> {
        take(k).map_or_else(Vec::new, |v| {
            let (check, rule): (fn(&str) -> bool, &'static str) = if k == "views" {
                (is_view_name, "<tab>.<surface>, each part [a-z][a-z0-9_-]*")
            } else {
                (is_ident_dash, "[a-z][a-z0-9_-]*")
            };
            c.named(k, v, check, rule)
                .into_iter()
                .map(|(n, _)| n)
                .collect()
        })
    };
    let tabs = names(&mut c, "tabs");
    let commands = names(&mut c, "commands");
    let views = names(&mut c, "views");
    let fns = take("fns").map_or_else(Vec::new, |v| {
        let entries = c.named("fns", v, is_ident, "[a-z_][a-z0-9_]*");
        c.functions("fns", entries)
    });
    let hooks = take("hooks").map_or_else(Vec::new, |v| {
        let entries = c.named("hooks", v, is_hook_kind, "[a-z][a-z0-9_.:-]*");
        c.functions("hooks", entries)
    });

    match (name, version) {
        (Some(name), Some(version)) if c.errs.is_empty() => Ok(Parsed {
            manifest: Manifest {
                name,
                version,
                description,
                caps,
                confirm_free,
                overrides,
                plugins,
                tabs,
                commands,
                views,
            },
            fns,
            hooks,
        }),
        _ => Err(ManifestErrors(c.errs)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mlua::Lua;
    use vett_engine::{Cx, PrimError, PrimitiveDef, primitive};

    /// Removes a thing.
    #[primitive(ns = "t", caps = fs_write, effect = destructive, preview = rm_preview)]
    async fn t_rm(_cx: &Cx, _a: Target) -> Result<(), PrimError> {
        Ok(())
    }
    #[derive(serde::Deserialize, serde::Serialize, vett_engine::LuauType)]
    struct Target {
        path: String,
    }
    #[allow(clippy::unused_async, reason = "previews are async by contract")]
    async fn rm_preview(_cx: &Cx, _a: &Target) -> Result<serde_json::Value, PrimError> {
        Ok(serde_json::Value::Null)
    }
    /// Reads a thing.
    #[primitive(ns = "t", caps = none, effect = read)]
    async fn t_get(_cx: &Cx) -> Result<(), PrimError> {
        Ok(())
    }
    const PRIMS: &[PrimitiveDef] = &[T_RM, T_GET];

    fn check(src: &str) -> Result<Parsed, ManifestErrors> {
        let lua = Lua::new();
        let reg = Registry::builder().add_static(PRIMS).build().unwrap();
        let t: Table = lua.load(src).eval().unwrap();
        parse(&t, "demo", &reg)
    }

    fn errs(src: &str) -> String {
        check(src).unwrap_err().to_string()
    }

    #[test]
    fn a_full_manifest_parses() {
        let p = check(
            r#"return {
                name = "demo", version = "1.2.3-beta.1", description = "d",
                caps = { "read", "exec", "plugin" },
                confirm_free = { "t.rm" },
                overrides = { "tab:prs", "fn:git.status", "package:demo" },
                plugins = { jira = { cmd = { "vett-jira", "--stdio" } } },
                tabs = { prs = {}, ["my-tab"] = function() end },
                commands = { go = {} }, views = { v = {} },
                fns = { hello = function() end },
                hooks = { ["pr.opened"] = function() end, tick = { function() end, function() end } },
            }"#,
        )
        .unwrap();
        let m = &p.manifest;
        assert_eq!(m.name, "demo");
        assert_eq!(m.version, semver::Version::parse("1.2.3-beta.1").unwrap());
        assert!(
            m.caps
                .contains(Caps::EXEC | Caps::FORGE_READ | Caps::PLUGIN)
        );
        assert_eq!(m.confirm_free, ["t.rm"]);
        assert_eq!(
            m.overrides
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            ["tab:prs", "fn:git.status", "package:demo"]
        );
        assert_eq!(m.plugins["jira"].cmd, ["vett-jira", "--stdio"]);
        assert_eq!(m.tabs, ["my-tab", "prs"]);
        assert_eq!(m.commands, ["go"]);
        assert_eq!(m.views, ["v"]);
        assert_eq!(p.fns.len(), 1);
        assert_eq!(p.hooks.len(), 3);
        assert_eq!(
            m.export_symbols()
                .map(|s| s.to_string())
                .collect::<Vec<_>>(),
            ["tab:my-tab", "tab:prs", "command:go", "view:v"]
        );
        assert_eq!(&*m.confirm_free_names()[0], "t.rm");
    }

    #[test]
    fn minimal_manifest() {
        let p = check(r#"return { name = "demo", version = "0.1.0" }"#).unwrap();
        assert_eq!(p.manifest.caps, Caps::empty());
        assert!(p.manifest.plugins.is_empty());
    }

    #[test]
    fn required_fields() {
        let e = errs("return {}");
        assert!(e.contains("missing required field `name`"), "{e}");
        assert!(e.contains("missing required field `version`"), "{e}");
    }

    #[test]
    fn name_rules() {
        assert!(
            errs(r#"return { name = "Demo", version = "1.0.0" }"#)
                .contains("invalid package name `Demo`")
        );
        assert!(errs(r#"return { name = "9x", version = "1.0.0" }"#).contains("[a-z][a-z0-9_-]*"));
        assert!(
            errs(r#"return { name = 5, version = "1.0.0" }"#)
                .contains("`name` must be a string, got number")
        );
        assert!(
            errs(r#"return { name = "other", version = "1.0.0" }"#)
                .contains("package name `other` must match its directory `demo`")
        );
    }

    #[test]
    fn version_must_be_semver() {
        let e = errs(r#"return { name = "demo", version = "1.0" }"#);
        assert!(
            e.contains("`version` `1.0` is not a semantic version"),
            "{e}"
        );
    }

    #[test]
    fn caps_suggest() {
        let e = errs(r#"return { name = "demo", version = "1.0.0", caps = { "exce" } }"#);
        assert!(
            e.contains("unknown capability `exce` (did you mean `exec`?)"),
            "{e}"
        );
        let e = errs(r#"return { name = "demo", version = "1.0.0", caps = "exec" }"#);
        assert!(
            e.contains("`caps` must be a list of strings, got string"),
            "{e}"
        );
        let e = errs(r#"return { name = "demo", version = "1.0.0", caps = { x = "exec" } }"#);
        assert!(e.contains("`caps` must be a list of strings"), "{e}");
        let e = errs(r#"return { name = "demo", version = "1.0.0", caps = { "exec", "exec" } }"#);
        assert!(e.contains("`caps` lists `exec` twice"), "{e}");
    }

    #[test]
    fn confirm_free_must_name_destructive_primitives() {
        let e = errs(r#"return { name = "demo", version = "1.0.0", confirm_free = { "t.rn" } }"#);
        assert!(
            e.contains("no primitive `t.rn` (did you mean `t.rm`?)"),
            "{e}"
        );
        let e = errs(r#"return { name = "demo", version = "1.0.0", confirm_free = { "t.get" } }"#);
        assert!(e.contains("`t.get` is read, not destructive"), "{e}");
    }

    #[test]
    fn unknown_keys_suggest() {
        let e = errs(r#"return { name = "demo", version = "1.0.0", tab = {} }"#);
        assert!(
            e.contains("unknown field `tab` (did you mean `tabs`?)"),
            "{e}"
        );
        let e = errs(r#"return { name = "demo", version = "1.0.0", zzzzzzzz = 1 }"#);
        assert!(
            e.contains("unknown field `zzzzzzzz`") && !e.contains("did you mean"),
            "{e}"
        );
        let e = errs(r#"return { name = "demo", version = "1.0.0", [1] = 2 }"#);
        assert!(e.contains("manifest key"), "{e}");
    }

    #[test]
    fn overrides_shape_and_kind() {
        let e = errs(r#"return { name = "demo", version = "1.0.0", overrides = { "prs" } }"#);
        assert!(e.contains("`prs` must look like `kind:name`"), "{e}");
        let e = errs(r#"return { name = "demo", version = "1.0.0", overrides = { "tabs:prs" } }"#);
        assert!(
            e.contains("unknown kind `tabs` (did you mean `tab`?)"),
            "{e}"
        );
        let e = errs(r#"return { name = "demo", version = "1.0.0", overrides = { "tab:" } }"#);
        assert!(e.contains("must look like"), "{e}");
    }

    #[test]
    fn plugins_need_cmd_and_cap() {
        let e =
            errs(r#"return { name = "demo", version = "1.0.0", plugins = { j = { cmd = {} } } }"#);
        assert!(
            e.contains("`plugins.j`: `cmd` must be a non-empty list"),
            "{e}"
        );
        assert!(e.contains("needs the `plugin` capability"), "{e}");
        let e = errs(
            r#"return { name = "demo", version = "1.0.0", caps = {"plugin"}, plugins = { j = { cmd = {"x"}, env = {} } } }"#,
        );
        assert!(e.contains("`plugins.j`: unknown field `env`"), "{e}");
        let e = errs(
            r#"return { name = "demo", version = "1.0.0", caps = {"plugin"}, plugins = { j = {} } }"#,
        );
        assert!(e.contains("`plugins.j`: `cmd`"), "{e}");
        let e = errs(
            r#"return { name = "demo", version = "1.0.0", caps = {"plugin"}, plugins = { ["J-x"] = { cmd = {"x"} } } }"#,
        );
        assert!(e.contains("invalid plugins `J-x`"), "{e}");
    }

    #[test]
    fn exports_and_functions_are_typed() {
        let e = errs(r#"return { name = "demo", version = "1.0.0", tabs = { Bad = {} } }"#);
        assert!(e.contains("invalid tabs `Bad`"), "{e}");
        let e = errs(r#"return { name = "demo", version = "1.0.0", fns = { x = 1 } }"#);
        assert!(e.contains("`fns.x` must be a function, got number"), "{e}");
        let e = errs(r#"return { name = "demo", version = "1.0.0", hooks = { tick = { 1 } } }"#);
        assert!(e.contains("`hooks.tick[1]` must be a function"), "{e}");
        let e = errs(
            r#"return { name = "demo", version = "1.0.0", hooks = { [""] = function() end } }"#,
        );
        assert!(e.contains("invalid hooks"), "{e}");
    }

    #[test]
    fn all_errors_are_reported_together() {
        let e = check(r#"return { name = "X", version = "x", caps = {"nope"}, bogus = 1 }"#)
            .unwrap_err();
        assert_eq!(e.0.len(), 4, "{e}");
    }

    #[test]
    fn hook_kinds() {
        assert!(is_hook_kind("pr.opened"));
        assert!(is_hook_kind("build:done"));
        assert!(!is_hook_kind(""));
        assert!(!is_hook_kind("Pr"));
    }
}
