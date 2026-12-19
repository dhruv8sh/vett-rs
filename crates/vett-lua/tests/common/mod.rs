//! Test primitives, package-writing helpers and host builders shared by the integration
//! tests.
#![allow(dead_code, reason = "each test binary uses a subset")]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use vett_engine::{Cx, LuauType, PrimError, PrimitiveDef, Registry, Services, primitive};
use vett_lua::{Host, HostBuilder, Limits};

/// Counts destructive calls that really ran.
#[derive(Default)]
pub struct Counter(pub AtomicU32);

impl Counter {
    pub fn get(&self) -> u32 {
        self.0.load(Ordering::SeqCst)
    }
}

#[derive(Debug, Serialize, Deserialize, LuauType)]
pub struct Who {
    package: String,
    initiator: String,
    mode: String,
    depth: u32,
    grant: Vec<String>,
    timeout_ms: u32,
}

fn name_of<T: Serialize>(v: T) -> String {
    serde_json::to_value(v)
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
}

/// Reports the call context.
#[primitive(ns = "t", caps = none, effect = read)]
async fn t_whoami(cx: &Cx) -> Result<Who, PrimError> {
    Ok(Who {
        package: cx.caller().package.to_string(),
        initiator: name_of(cx.initiator()),
        mode: name_of(cx.mode()),
        depth: u32::from(cx.depth()),
        grant: cx.grant().names().map(str::to_owned).collect(),
        timeout_ms: cx
            .timeout()
            .map_or(0, |t| u32::try_from(t.as_millis()).unwrap_or(u32::MAX)),
    })
}

#[derive(Debug, Serialize, Deserialize, LuauType)]
pub struct Ms {
    ms: u32,
}

/// Sleeps.
#[primitive(ns = "t", caps = none, effect = read)]
async fn t_sleep(_cx: &Cx, args: Ms) -> Result<bool, PrimError> {
    tokio::time::sleep(Duration::from_millis(u64::from(args.ms))).await;
    Ok(true)
}

#[derive(Debug, Serialize, Deserialize, LuauType)]
pub struct Note {
    text: String,
}

/// Writes a note.
#[primitive(ns = "t", caps = store_write, effect = write, preview = write_preview)]
async fn t_write(_cx: &Cx, args: Note) -> Result<String, PrimError> {
    Ok(format!("wrote {}", args.text))
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn write_preview(_cx: &Cx, args: &Note) -> Result<serde_json::Value, PrimError> {
    Ok(serde_json::json!({ "would_write": args.text }))
}

#[derive(Debug, Serialize, Deserialize, LuauType)]
pub struct Wipe {
    path: String,
}

/// Removes something for good.
#[primitive(ns = "t", caps = fs_write, effect = destructive, preview = wipe_preview)]
async fn t_wipe(cx: &Cx, args: Wipe) -> Result<String, PrimError> {
    cx.service::<Counter>()?.0.fetch_add(1, Ordering::SeqCst);
    Ok(format!("wiped {}", args.path))
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn wipe_preview(_cx: &Cx, args: &Wipe) -> Result<serde_json::Value, PrimError> {
    Ok(serde_json::json!({ "remove": args.path }))
}

/// Needs exec.
#[primitive(ns = "t", caps = exec, effect = read)]
async fn t_exec(_cx: &Cx) -> Result<String, PrimError> {
    Ok("ran".into())
}

pub const PRIMS: &[PrimitiveDef] = &[T_WHOAMI, T_SLEEP, T_WRITE, T_WIPE, T_EXEC];

pub fn registry() -> Registry {
    Registry::builder().add_static(PRIMS).build().unwrap()
}

/// `return vett.package{ name = "<name>", version = "1.0.0", <extra> }`
pub fn man(name: &str, extra: &str) -> String {
    format!("return vett.package{{ name = \"{name}\", version = \"1.0.0\", {extra} }}")
}

/// Writes `<root>/<name>/<file>` for each file.
pub fn write_pkg(root: &Path, name: &str, files: &[(&str, &str)]) {
    for (file, src) in files {
        let p = root.join(name).join(file);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, src).unwrap();
    }
}

/// A package whose `init.luau` runs `body` and then declares itself with `extra`.
pub fn simple_pkg(root: &Path, name: &str, body: &str, extra: &str) {
    write_pkg(
        root,
        name,
        &[("init.luau", &format!("{body}\n{}", man(name, extra)))],
    );
}

pub fn builder() -> (HostBuilder, Arc<Counter>) {
    let counter = Arc::new(Counter::default());
    let services = Arc::new(Services::new().with(counter.clone()));
    (Host::builder(registry()).services(services), counter)
}

/// Writes `<dir>/init.luau` listing every package directory (sorted), unless the test
/// wrote one.
pub fn root_all(dir: &Path) {
    let root = dir.join(vett_lua::ROOT_FILE);
    if root.exists() {
        return;
    }
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().join("init.luau").exists())
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(root, vett_lua::RootConfig::default_source(&names)).unwrap();
}

pub async fn user_host(dir: &Path) -> Host {
    root_all(dir);
    builder().0.user_dir(dir).build().await
}

pub async fn user_host_with(dir: &Path, limits: Limits) -> Host {
    root_all(dir);
    builder().0.limits(limits).user_dir(dir).build().await
}

/// Asserts no diagnostics, printing them otherwise.
pub fn assert_clean(h: &Host) {
    let d = h.diagnostics();
    assert!(d.is_empty(), "unexpected diagnostics: {d:#?}");
}

#[test]
fn primitives_are_sound() {
    vett_engine::testing::assert_sound(PRIMS);
}

/// [`root_all`], then `dir` (for `HostBuilder::user_dir`).
pub fn rooted(dir: &Path) -> std::path::PathBuf {
    root_all(dir);
    dir.to_path_buf()
}
