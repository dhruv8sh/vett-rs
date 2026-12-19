//! `vett lua test`: runs `*_test.luau` files against the packages, with fake primitives.
//!
//! Each test file gets a fresh [`Host`] holding every package under test (first-party layer:
//! each gets the caps it declares) over a registry where every daemon primitive answers from
//! a fake. The test file itself runs in its own sandboxed VM with `vett.test`:
//!
//! - `case(name, fn)`: a test case; cases run in order after the file loads.
//! - `fake(primitive, fn_or_value)`: what a primitive returns. Fakes set at the top of the
//!   file hold for every case; one set inside a case lasts until the case ends.
//! - `calls(primitive)`: the arguments of each live call in this case.
//! - `eq(got, want[, msg])`: deep equality, failing with a readable diff; `ok(v[, msg])`.
//! - `call(fn, args[, opts])`, `run(command, args[, opts])`,
//!   `call_export(kind, name, path, args[, opts])`, `emit(kind, payload)`,
//!   `export(kind, name)`: drive the packages. `opts`: `{ dry_run = bool, unattended = bool }`.
//! - `journal()`: mutating calls and previews in this case; `logs()`: `vett.log` lines.
//!
//! `vett.err(e)` turns a caught primitive error into `{ kind, message, ... }`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use mlua::{Function, Lua, LuaOptions, LuaSerdeExt, StdLib, Table, Value};
use serde::Serialize;
use serde_json::Value as J;
use vett_api::ErrorBody;
use vett_engine::lua::{error_info_fn, into_lua_err, prim_error};
use vett_engine::{Initiator, Journal, Mode, PrimError};
use vett_lua::{CallOpts, ExportKind, Host};

use super::fakes::{self, Fake, Fakes};
use crate::ctx::Ctx;
use crate::output;
use crate::style;

/// The most diff lines `eq` shows.
const MAX_DIFF_LINES: usize = 20;

/// A Luau value as JSON data; functions and other non-data values are left out.
pub fn to_json(lua: &Lua, v: Value) -> Result<J, String> {
    lua.from_value_with::<J>(
        v,
        mlua::serde::DeserializeOptions::new().deny_unsupported_types(false),
    )
    .map_err(|e| format!("a value that is not data: {e}"))
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CaseReport {
    pub name: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileReport {
    pub file: String,
    pub package: String,
    /// Why the file could not run at all (it did not load, or a package failed to).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub cases: Vec<CaseReport>,
}

impl FileReport {
    fn failed(&self) -> usize {
        usize::from(self.error.is_some()) + self.cases.iter().filter(|c| !c.ok).count()
    }
}

#[derive(Debug, Serialize)]
pub struct TestReport {
    pub passed: usize,
    pub failed: usize,
    pub files: Vec<FileReport>,
}

pub async fn run(ctx: &Ctx, paths: &[PathBuf]) -> super::CmdResult {
    let paths = if paths.is_empty() {
        vec![default_path()?]
    } else {
        paths.to_vec()
    };
    let dirs = super::all_package_dirs(&paths)?;
    let report = run_dirs(&dirs).await?;
    print(ctx.json, &report);
    if report.failed > 0 {
        output::set_exit_code(1);
    }
    Ok(())
}

/// `.vett/lua` of the current repository when it exists, else the current directory.
fn default_path() -> Result<PathBuf, ErrorBody> {
    let root = crate::commands::trust::repo_root(&crate::commands::cwd()?);
    let project = root.join(".vett/lua");
    Ok(if project.is_dir() {
        project
    } else {
        crate::commands::cwd()?
    })
}

/// Every `*_test.luau` under `dir`, sorted, as (absolute, package-relative) paths.
fn test_files(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let mut stack = vec![(dir.to_owned(), String::new())];
    while let Some((d, prefix)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let Ok(ft) = ent.file_type() else { continue };
            if ft.is_dir() {
                stack.push((ent.path(), rel));
            } else if ft.is_file() && super::is_test_file(&rel) {
                out.push((ent.path(), rel));
            }
        }
    }
    out.sort();
    out
}

pub async fn run_dirs(dirs: &[PathBuf]) -> Result<TestReport, ErrorBody> {
    let mut files = Vec::new();
    for dir in dirs {
        let package = super::dir_name(dir);
        for (path, rel) in test_files(dir) {
            files.push(run_file(dirs, &path, &package, &rel).await?);
        }
    }
    let failed = files.iter().map(FileReport::failed).sum();
    let passed = files
        .iter()
        .map(|f| f.cases.iter().filter(|c| c.ok).count())
        .sum();
    Ok(TestReport {
        passed,
        failed,
        files,
    })
}

/// Shared by the `vett.test` functions of one file.
struct Harness {
    host: Host,
    fakes: Arc<Fakes>,
    journal: Arc<Journal>,
    registry: vett_engine::Registry,
    /// Journal entries up to this sequence number belong to earlier cases.
    journal_from: std::sync::atomic::AtomicU64,
}

async fn run_file(
    dirs: &[PathBuf],
    path: &Path,
    package: &str,
    rel: &str,
) -> Result<FileReport, ErrorBody> {
    let file = format!("{package}/{rel}");
    let mut report = FileReport {
        file: file.clone(),
        package: package.to_owned(),
        error: None,
        cases: Vec::new(),
    };
    let lua = Lua::new_with(StdLib::ALL_SAFE, LuaOptions::default())
        .map_err(|e| ErrorBody::internal(format!("cannot start Luau: {e}")))?;
    let fakes = Arc::new(Fakes::for_tests(&lua));
    let journal = Arc::new(Journal::new(4096));
    let registry = fakes::registry()?;
    let pkgs = dirs
        .iter()
        .map(|d| super::embed(d))
        .collect::<Result<Vec<_>, _>>()?;
    let host = Host::builder(registry.clone())
        .services(fakes::services(&fakes))
        .journal(journal.clone())
        .embedded(pkgs)
        .build()
        .await;
    let load_errors: Vec<String> = host
        .diagnostics()
        .iter()
        .filter(|d| d.severity == vett_lua::Severity::Error)
        .map(ToString::to_string)
        .collect();
    if !load_errors.is_empty() {
        report.error = Some(format!(
            "packages did not load:\n{}",
            load_errors.join("\n")
        ));
        return Ok(report);
    }
    let h = Arc::new(Harness {
        host,
        fakes,
        journal,
        registry,
        journal_from: std::sync::atomic::AtomicU64::new(0),
    });
    let cases = match setup(&lua, &h).map(|cases| (cases, std::fs::read_to_string(path))) {
        Ok((cases, Ok(src))) => {
            let loaded = lua
                .load(src)
                .set_name(format!("@{file}"))
                .exec_async()
                .await;
            if let Err(e) = loaded {
                report.error = Some(format_error(&e));
                return Ok(report);
            }
            cases
        }
        Ok((_, Err(e))) => {
            report.error = Some(format!("cannot read {}: {e}", path.display()));
            return Ok(report);
        }
        Err(e) => return Err(ErrorBody::internal(format!("cannot set up vett.test: {e}"))),
    };
    let list: Vec<(String, Function)> = cases
        .sequence_values::<Table>()
        .filter_map(Result::ok)
        .filter_map(|t| Some((t.get::<String>(1).ok()?, t.get::<Function>(2).ok()?)))
        .collect();
    for (name, f) in list {
        let saved = h.fakes.snapshot();
        h.fakes.restore(saved.clone());
        h.journal_from.store(
            h.journal.since(0).last().map_or(0, |e| e.seq),
            std::sync::atomic::Ordering::Relaxed,
        );
        let res = f.call_async::<()>(()).await;
        h.fakes.restore(saved);
        report.cases.push(CaseReport {
            name,
            ok: res.is_ok(),
            error: res.err().map(|e| format_error(&e)),
        });
    }
    Ok(report)
}

/// The innermost message of a Luau error, without the traceback.
pub fn format_error(e: &mlua::Error) -> String {
    if let Some(p) = prim_error(e) {
        return format!("{}: {}", p.kind.as_str(), p.message);
    }
    let text = match e {
        mlua::Error::CallbackError { cause, .. } | mlua::Error::WithContext { cause, .. } => {
            return format_error(cause);
        }
        mlua::Error::RuntimeError(s) | mlua::Error::SyntaxError { message: s, .. } => s.clone(),
        other => other.to_string(),
    };
    text.split("\nstack traceback")
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned()
}

fn lua_err(e: impl std::fmt::Display) -> mlua::Error {
    mlua::Error::runtime(e.to_string())
}

/// Call options from a Luau `{ dry_run, unattended }` table.
fn opts(t: Option<&Table>) -> CallOpts {
    let flag = |k: &str| t.and_then(|t| t.get::<Option<bool>>(k).ok().flatten()) == Some(true);
    CallOpts {
        initiator: if flag("unattended") {
            Initiator::Unattended
        } else {
            Initiator::Person
        },
        mode: if flag("dry_run") {
            Mode::DryRun
        } else {
            Mode::Live
        },
        trace: None,
    }
}

fn export_kind(k: &str) -> mlua::Result<ExportKind> {
    match k {
        "tab" | "tabs" => Ok(ExportKind::Tab),
        "command" | "commands" => Ok(ExportKind::Command),
        "view" | "views" => Ok(ExportKind::View),
        other => Err(lua_err(format!(
            "unknown export kind `{other}`: use tab, command or view"
        ))),
    }
}

fn args_json(lua: &Lua, v: Value) -> mlua::Result<J> {
    to_json(lua, v).map_err(lua_err)
}

fn host_result(lua: &Lua, r: Result<J, PrimError>) -> mlua::Result<Value> {
    let v = r.map_err(into_lua_err)?;
    lua.to_value(&v)
}

const PRELUDE: &str = r#"
local test, diff = ...
function test.eq(got, want, msg)
    local d = diff(got, want)
    if d then
        error((msg and (msg .. "\n") or "") .. d, 2)
    end
end
function test.ok(v, msg)
    if not v then
        error(msg or ("expected a truthy value, got " .. tostring(v)), 2)
    end
end
"#;

/// Installs `vett` (with `test` and `err`) in the test VM. Returns the case list.
fn setup(lua: &Lua, h: &Arc<Harness>) -> mlua::Result<Table> {
    let test = lua.create_table()?;
    let cases = lua.create_table()?;

    let list = cases.clone();
    test.set(
        "case",
        lua.create_function(move |lua, (name, f): (String, Function)| {
            let entry = lua.create_sequence_from([Value::String(lua.create_string(&name)?)])?;
            entry.push(f)?;
            list.push(entry)
        })?,
    )?;

    let hh = h.clone();
    test.set(
        "fake",
        lua.create_function(move |lua, (name, v): (String, Value)| {
            if hh.registry.get(&name).is_none() {
                let hint = vett_engine::suggest::hint(hh.registry.suggest(&name));
                return Err(lua_err(format!("no primitive `{name}`{hint}")));
            }
            let fake = match v {
                Value::Function(f) => Fake::Fn(f),
                other => Fake::Value(args_json(lua, other)?),
            };
            hh.fakes.set(&name, fake);
            Ok(())
        })?,
    )?;

    let hh = h.clone();
    test.set(
        "calls",
        lua.create_function(move |lua, name: String| lua.to_value(&hh.fakes.calls(&name)))?,
    )?;

    test.set(
        "_diff",
        lua.create_function(|lua, (got, want): (Value, Value)| {
            let (g, w) = (args_json(lua, got)?, args_json(lua, want)?);
            Ok(diff(&g, &w))
        })?,
    )?;

    install_drivers(lua, &test, h)?;
    let diff_fn: Function = test.get("_diff")?;
    test.raw_remove("_diff")?;
    lua.load(PRELUDE)
        .set_name("=vett.test")
        .call::<()>((test.clone(), diff_fn))?;
    test.set_readonly(true);

    let vett = lua.create_table()?;
    vett.set("test", test)?;
    vett.set("err", error_info_fn(lua)?)?;
    vett.set_readonly(true);
    lua.globals().set("vett", vett)?;
    // stdout is the report's: test output goes to stderr.
    lua.globals().set(
        "print",
        lua.create_function(|_, args: mlua::Variadic<Value>| {
            let parts: Vec<String> = args
                .iter()
                .map(|v| v.to_string().unwrap_or_else(|_| v.type_name().to_owned()))
                .collect();
            eprintln!("{}", parts.join("\t"));
            Ok(())
        })?,
    )?;
    lua.sandbox(true)?;
    Ok(cases)
}

/// `vett.test.call`, `run`, `call_export`, `export`, `emit`, `journal` and `logs`.
fn install_drivers(lua: &Lua, test: &Table, h: &Arc<Harness>) -> mlua::Result<()> {
    let hh = h.clone();
    test.set(
        "call",
        lua.create_async_function(
            move |lua, (name, args, o): (String, Value, Option<Table>)| {
                let hh = hh.clone();
                async move {
                    let args = args_json(&lua, args)?;
                    let r = hh.host.call_fn(&name, args, opts(o.as_ref())).await;
                    host_result(&lua, r)
                }
            },
        )?,
    )?;

    let hh = h.clone();
    test.set(
        "run",
        lua.create_async_function(
            move |lua, (name, args, o): (String, Value, Option<Table>)| {
                let hh = hh.clone();
                async move {
                    let args = args_json(&lua, args)?;
                    let r = hh
                        .host
                        .call_export(ExportKind::Command, &name, "run", args, opts(o.as_ref()))
                        .await;
                    host_result(&lua, r)
                }
            },
        )?,
    )?;

    let hh = h.clone();
    test.set(
        "call_export",
        lua.create_async_function(
            move |lua, (kind, name, path, args, o): (String, String, String, Value, Option<Table>)| {
                let hh = hh.clone();
                async move {
                    let kind = export_kind(&kind)?;
                    let args = args_json(&lua, args)?;
                    let r = hh
                        .host
                        .call_export(kind, &name, &path, args, opts(o.as_ref()))
                        .await;
                    host_result(&lua, r)
                }
            },
        )?,
    )?;

    let hh = h.clone();
    test.set(
        "export",
        lua.create_function(move |lua, (kind, name): (String, String)| {
            host_result(lua, hh.host.export_json(export_kind(&kind)?, &name))
        })?,
    )?;

    let hh = h.clone();
    test.set(
        "emit",
        lua.create_async_function(move |lua, (kind, payload): (String, Value)| {
            let hh = hh.clone();
            async move {
                let payload = args_json(&lua, payload)?;
                let out: Vec<J> = hh
                    .host
                    .emit(&kind, payload)
                    .await
                    .iter()
                    .map(vett_lua::HookOutcome::to_json)
                    .collect();
                lua.to_value(&out)
            }
        })?,
    )?;

    let hh = h.clone();
    test.set(
        "journal",
        lua.create_function(move |lua, ()| {
            let from = hh.journal_from.load(std::sync::atomic::Ordering::Relaxed);
            lua.to_value(&hh.journal.since(from))
        })?,
    )?;

    let hh = h.clone();
    test.set(
        "logs",
        lua.create_function(move |lua, ()| {
            let lines: Vec<J> = hh
                .host
                .logs()
                .into_iter()
                .map(|l| serde_json::json!({"package": l.package, "level": l.level, "message": l.message}))
                .collect();
            lua.to_value(&lines)
        })?,
    )?;

    Ok(())
}

/// `None` when `got` and `want` are the same data, else one line per difference (at most
/// [`MAX_DIFF_LINES`]). Numbers compare by value; an empty table is both `{}` and `[]`.
pub fn diff(got: &J, want: &J) -> Option<String> {
    let mut lines = Vec::new();
    walk("", got, want, &mut lines);
    if lines.is_empty() {
        return None;
    }
    let more = lines.len().saturating_sub(MAX_DIFF_LINES);
    lines.truncate(MAX_DIFF_LINES);
    if more > 0 {
        lines.push(format!("... and {more} more difference(s)"));
    }
    Some(format!("not equal:\n  {}", lines.join("\n  ")))
}

fn show(v: &J) -> String {
    let s = v.to_string();
    output::truncate(&s, 80)
}

fn is_empty_table(v: &J) -> bool {
    matches!(v, J::Array(a) if a.is_empty()) || matches!(v, J::Object(o) if o.is_empty())
}

fn walk(at: &str, got: &J, want: &J, out: &mut Vec<String>) {
    let here = if at.is_empty() { "(root)" } else { at };
    match (got, want) {
        (J::Number(a), J::Number(b)) => {
            if a.as_f64() != b.as_f64() {
                out.push(format!("at {here}: want {b}, got {a}"));
            }
        }
        (J::Object(a), J::Object(b)) => {
            let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
            keys.sort();
            keys.dedup();
            for k in keys {
                let path = format!("{at}.{k}");
                match (a.get(k), b.get(k)) {
                    (Some(x), Some(y)) => walk(&path, x, y, out),
                    (None, Some(y)) => out.push(format!("at {path}: missing, want {}", show(y))),
                    (Some(x), None) => out.push(format!("at {path}: unexpected {}", show(x))),
                    (None, None) => {}
                }
            }
        }
        (J::Array(a), J::Array(b)) => {
            if a.len() != b.len() {
                out.push(format!(
                    "at {here}: want {} item(s), got {}",
                    b.len(),
                    a.len()
                ));
            }
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                // Luau is 1-based: so are the paths.
                walk(&format!("{at}[{}]", i + 1), x, y, out);
            }
        }
        (a, b) if is_empty_table(a) && is_empty_table(b) => {}
        (a, b) => {
            if a != b {
                out.push(format!("at {here}: want {}, got {}", show(b), show(a)));
            }
        }
    }
}

fn print(json: bool, r: &TestReport) {
    if json {
        return output::print_json(r);
    }
    let color = style::color();
    let pass = style::paint("✔", comfy_table::Color::Green, color);
    let fail = style::paint("✘", comfy_table::Color::Red, color);
    if r.files.is_empty() {
        out!("No *_test.luau files found.");
        return;
    }
    for f in &r.files {
        out!("{}", style::bold(&f.file, color));
        if let Some(e) = &f.error {
            out!("  {fail} {}", indent(e, 4));
        }
        for c in &f.cases {
            if c.ok {
                out!("  {pass} {}", c.name);
            } else {
                out!("  {fail} {}", c.name);
                if let Some(e) = &c.error {
                    out!("      {}", indent(e, 6));
                }
            }
        }
    }
    out!("{} passed, {} failed", r.passed, r.failed);
}

fn indent(text: &str, n: usize) -> String {
    let pad = " ".repeat(n);
    text.lines().collect::<Vec<_>>().join(&format!("\n{pad}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn equal_data_has_no_diff() {
        assert_eq!(diff(&json!({"a": [1, 2]}), &json!({"a": [1.0, 2]})), None);
        assert_eq!(diff(&json!({}), &json!([])), None);
    }

    #[test]
    fn diff_names_paths_one_based() {
        let d = diff(
            &json!({"rows": [{"t": "a"}, {"t": "b"}], "extra": 1}),
            &json!({"rows": [{"t": "a"}, {"t": "c"}], "n": 2}),
        )
        .unwrap();
        assert!(d.contains(r#"at .rows[2].t: want "c", got "b""#), "{d}");
        assert!(d.contains("at .n: missing, want 2"), "{d}");
        assert!(d.contains("at .extra: unexpected 1"), "{d}");
    }

    #[test]
    fn diff_reports_lengths_and_root_values() {
        let d = diff(&json!([1]), &json!([1, 2])).unwrap();
        assert!(d.contains("at (root): want 2 item(s), got 1"), "{d}");
        let d = diff(&json!("x"), &json!(true)).unwrap();
        assert!(d.contains(r#"at (root): want true, got "x""#), "{d}");
    }

    #[test]
    fn diff_is_capped() {
        let got: Vec<i32> = (0..50).collect();
        let want: Vec<i32> = (100..150).collect();
        let d = diff(&json!(got), &json!(want)).unwrap();
        assert!(d.contains("... and 30 more difference(s)"), "{d}");
    }

    #[test]
    fn errors_lose_their_traceback() {
        let e = mlua::Error::runtime("x.luau:3: boom\nstack traceback:\n  [C]: in ?");
        assert_eq!(format_error(&e), "x.luau:3: boom");
        let e = into_lua_err(PrimError::not_found("no fn `a.b`"));
        assert_eq!(format_error(&e), "not_found: no fn `a.b`");
    }
}
