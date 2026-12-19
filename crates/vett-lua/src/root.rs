//! The root file of the user's package directory, `<config>/lua/init.luau`: which packages
//! load and which tabs show.
//!
//! ```lua
//! return {
//!   packages = { "dashboard", "prs", "my-thing" }, -- user packages to load, in order
//!   exclude  = { "some-project-pkg" },             -- packages of any layer not to load
//!   tabs     = { "dashboard", "prs" },             -- optional: tabs to show, in order
//! }
//! ```
//!
//! The file is data: it runs with no standard library and a short time budget, and must
//! return a table with only these keys, each a list of strings.

use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use mlua::{Lua, LuaOptions, StdLib, Value, VmState};

use crate::diag::{DiagKind, Diagnostic};

/// The root file's name.
pub const ROOT_FILE: &str = "init.luau";

/// The package name diagnostics about the root file carry.
pub const ROOT_DIAG: &str = "init.luau";

const BUDGET: Duration = Duration::from_millis(200);
const MEMORY: usize = 4 << 20;

/// What the root file says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RootConfig {
    /// User-layer packages to load, in load order.
    pub packages: Vec<String>,
    /// Packages of any layer that do not load.
    pub exclude: Vec<String>,
    /// Tab ids to show, in order; `None` shows every tab.
    pub tabs: Option<Vec<String>>,
}

impl RootConfig {
    /// Reads `<dir>/init.luau`. `Ok(None)` when it does not exist.
    ///
    /// # Errors
    /// One diagnostic per problem: unreadable, does not run, or the wrong shape.
    pub fn load(dir: &Path) -> Result<Option<RootConfig>, Vec<Diagnostic>> {
        let path = dir.join(ROOT_FILE);
        match std::fs::read_to_string(&path) {
            Ok(src) => Self::parse(&src).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(vec![err(format!("cannot read {}: {e}", path.display()))]),
        }
    }

    /// Runs `src` and checks what it returns.
    ///
    /// # Errors
    /// See [`RootConfig::load`].
    pub fn parse(src: &str) -> Result<RootConfig, Vec<Diagnostic>> {
        let lua = Lua::new_with(StdLib::NONE, LuaOptions::default())
            .map_err(|e| vec![Diagnostic::from_lua(ROOT_DIAG, &e, DiagKind::Runtime)])?;
        let _ = lua.set_memory_limit(MEMORY);
        let deadline = Instant::now() + BUDGET;
        lua.set_interrupt(move |_| {
            if Instant::now() > deadline {
                Err(mlua::Error::runtime("init.luau ran too long"))
            } else {
                Ok(VmState::Continue)
            }
        });
        let value: Value = lua
            .load(src)
            .set_name(format!("@{ROOT_DIAG}"))
            .eval()
            .map_err(|e| vec![Diagnostic::from_lua(ROOT_DIAG, &e, DiagKind::Runtime)])?;
        let Value::Table(t) = value else {
            return Err(vec![err(format!(
                "must return a table, not {}",
                value.type_name()
            ))]);
        };
        let mut errs = Vec::new();
        let mut cfg = RootConfig::default();
        let mut seen_packages = false;
        for pair in t.pairs::<Value, Value>() {
            let (k, v) = match pair {
                Ok(p) => p,
                Err(e) => {
                    errs.push(err(e.to_string()));
                    continue;
                }
            };
            let key = match &k {
                Value::String(s) => s.to_string_lossy(),
                other => {
                    errs.push(err(format!("unknown key of type {}", other.type_name())));
                    continue;
                }
            };
            let list = match strings(&key, &v) {
                Ok(l) => l,
                Err(e) => {
                    errs.push(e);
                    continue;
                }
            };
            match key.as_str() {
                "packages" => {
                    seen_packages = true;
                    cfg.packages = list;
                }
                "exclude" => cfg.exclude = list,
                "tabs" => cfg.tabs = Some(list),
                other => errs.push(err(format!(
                    "unknown key `{other}` (keys: packages, exclude, tabs)"
                ))),
            }
        }
        if !seen_packages && errs.is_empty() {
            errs.push(err(
                "`packages` is required: the packages to load, in order",
            ));
        }
        for p in &cfg.packages {
            if cfg.exclude.contains(p) {
                errs.push(err(format!("`{p}` is in both `packages` and `exclude`")));
            }
        }
        if errs.is_empty() { Ok(cfg) } else { Err(errs) }
    }

    /// The default root file: every package of `names`, every tab.
    pub fn default_source(names: &[String]) -> String {
        let mut s = String::from(
            "-- Which packages load, in order, and which tabs show.\n\
             -- packages: packages in this directory to load\n\
             -- exclude:  packages (of any project too) not to load\n\
             -- tabs:     tab ids to show, in order (leave out to show all)\n\
             return {\n    packages = {\n",
        );
        for n in names {
            let _ = writeln!(s, "        {n:?},");
        }
        s.push_str("    },\n    exclude = {},\n}\n");
        s
    }
}

/// Writes `<dir>/init.luau` listing every package directory in `dir` (sorted), unless it
/// exists; returns `dir`. For tests and scripts that lay packages out by hand.
///
/// # Panics
/// If the directory cannot be read or written.
pub fn rooted(dir: &Path) -> std::path::PathBuf {
    let root = dir.join(ROOT_FILE);
    if !root.exists() {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.path().join(ROOT_FILE).exists())
                    .filter_map(|e| e.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        std::fs::create_dir_all(dir).expect("create package directory");
        std::fs::write(&root, RootConfig::default_source(&names)).expect("write init.luau");
    }
    dir.to_path_buf()
}

fn err(msg: impl Into<String>) -> Diagnostic {
    Diagnostic::error(DiagKind::Manifest, ROOT_DIAG, msg).in_file(ROOT_FILE)
}

fn strings(key: &str, v: &Value) -> Result<Vec<String>, Diagnostic> {
    let Value::Table(t) = v else {
        return Err(err(format!(
            "`{key}` must be a list of strings, not {}",
            v.type_name()
        )));
    };
    let mut out = Vec::new();
    for (i, item) in t.clone().sequence_values::<Value>().enumerate() {
        match item {
            Ok(Value::String(s)) => out.push(s.to_string_lossy()),
            Ok(other) => {
                return Err(err(format!(
                    "`{key}[{}]` must be a string, not {}",
                    i + 1,
                    other.type_name()
                )));
            }
            Err(e) => return Err(err(e.to_string())),
        }
    }
    if out.len() != t.pairs::<Value, Value>().count() {
        return Err(err(format!("`{key}` must be a list, not a map")));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msgs(r: Result<RootConfig, Vec<Diagnostic>>) -> Vec<String> {
        r.unwrap_err().into_iter().map(|d| d.message).collect()
    }

    #[test]
    fn parses_all_keys() {
        let c =
            RootConfig::parse(r#"return { packages = {"a","b"}, exclude = {"x"}, tabs = {"b"} }"#)
                .unwrap();
        assert_eq!(c.packages, ["a", "b"]);
        assert_eq!(c.exclude, ["x"]);
        assert_eq!(c.tabs.as_deref(), Some(&["b".to_owned()][..]));
    }

    #[test]
    fn tabs_default_to_none() {
        let c = RootConfig::parse(r"return { packages = {} }").unwrap();
        assert_eq!(c.tabs, None);
    }

    #[test]
    fn rejects_unknown_keys_and_shapes() {
        let m = msgs(RootConfig::parse(r"return { packages = {}, tab = {} }"));
        assert!(m[0].contains("unknown key `tab`"), "{m:?}");
        let m = msgs(RootConfig::parse(r#"return { packages = "a" }"#));
        assert!(m[0].contains("list of strings"), "{m:?}");
        let m = msgs(RootConfig::parse(r"return { packages = { 1 } }"));
        assert!(m[0].contains("must be a string"), "{m:?}");
        let m = msgs(RootConfig::parse(r#"return { packages = { a = "b" } }"#));
        assert!(m[0].contains("not a map"), "{m:?}");
        let m = msgs(RootConfig::parse("return 1"));
        assert!(m[0].contains("must return a table"), "{m:?}");
    }

    #[test]
    fn packages_is_required() {
        let m = msgs(RootConfig::parse("return { tabs = {} }"));
        assert!(m[0].contains("`packages` is required"), "{m:?}");
    }

    #[test]
    fn package_in_both_lists_is_an_error() {
        let m = msgs(RootConfig::parse(
            r#"return { packages = {"a"}, exclude = {"a"} }"#,
        ));
        assert!(m[0].contains("both"), "{m:?}");
    }

    #[test]
    fn no_stdlib_and_bounded_time() {
        assert!(RootConfig::parse("os.exit() return {packages={}}").is_err());
        assert!(RootConfig::parse("while true do end").is_err());
    }

    #[test]
    fn default_source_round_trips() {
        let names = vec!["a".to_owned(), "b".to_owned()];
        let c = RootConfig::parse(&RootConfig::default_source(&names)).unwrap();
        assert_eq!(c.packages, names);
        assert_eq!(c.tabs, None);
    }

    #[test]
    fn missing_file_is_none() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(RootConfig::load(d.path()).unwrap(), None);
    }
}
