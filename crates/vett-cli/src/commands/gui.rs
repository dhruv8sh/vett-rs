use std::fs::{self, OpenOptions};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::time::Duration;

use tokio::process::Command;
use vett_api::{ErrorBody, ErrorCode, StatusDto, routes};

use super::CmdResult;
use super::update::detect::{self, Install};
use super::update::{RELEASE_REPO, io_error, run_cmd};
use crate::build_info::BuildInfo;
use crate::cli::{GuiArgs, LaunchUiArgs};
use crate::ctx::Ctx;

/// How long to watch a freshly spawned `vett-gui` process for an immediate crash (e.g.
/// missing display server or shared graphics library).
const STARTUP_WATCH: Duration = Duration::from_millis(600);
const STARTUP_POLL: Duration = Duration::from_millis(25);

/// `vett gui`: starts the daemon if needed, then opens `vett-gui` and returns. The desktop UI
/// is its own binary so vett does not link a windowing stack.
pub async fn run(ctx: &Ctx, args: GuiArgs) -> CmdResult {
    if args.uninstall {
        return uninstall_gui(ctx.json, &detect_install()).await;
    }
    if args.install {
        return ensure_installed(ctx.json, &detect_install()).await;
    }
    if ctx.json {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "`vett gui` opens a window and has no --json output",
        ));
    }
    ctx.client.get::<StatusDto>(routes::STATUS).await?;

    let install = detect_install();
    let build = BuildInfo::current();

    let program = if let Some(path) = find(&install) {
        path
    } else if should_prompt(ctx.json) && ask_to_install(&install, &build) {
        install_gui(ctx.json, &install, &build).await?
    } else {
        return Err(
            ErrorBody::new(ErrorCode::Usage, "vett-gui is not installed")
                .with_hint(install_hint(&install, &build)),
        );
    };

    // Replace an older daemon before spawning `vett-gui`. The check only stops it, and the GUI
    // can start one only when `vett` is beside it, so the second request starts the new one.
    crate::version::check(ctx).await;
    ctx.client.get::<StatusDto>(routes::STATUS).await?;

    let launch = launch_args(&args.launch);
    if args.launch.script.is_some() {
        // A script run is a test: wait for it and report its exit status.
        let status = StdCommand::new(&program)
            .args(&launch)
            .status()
            .map_err(|e| ErrorBody::internal(format!("cannot run {}: {e}", program.display())))?;
        if !status.success() {
            return Err(ErrorBody::new(
                ErrorCode::Invalid,
                format!("GUI script exited with {status}"),
            ));
        }
        return Ok(());
    }
    spawn_gui(&program, &launch, &ctx.paths.log_dir()).await
}

/// `--open`, `--script` and `--trace-out`, passed through to `vett-gui`.
fn launch_args(args: &LaunchUiArgs) -> Vec<std::ffi::OsString> {
    let mut out = Vec::new();
    if let Some(open) = &args.open {
        out.extend(["--open".into(), open.into()]);
    }
    if let Some(script) = &args.script {
        out.extend(["--script".into(), script.clone().into_os_string()]);
    }
    if let Some(trace_out) = &args.trace_out {
        out.extend(["--trace-out".into(), trace_out.clone().into_os_string()]);
    }
    out
}

/// `vett gui --install`: needs no daemon, and does nothing if `vett-gui` is already there.
async fn ensure_installed(json: bool, install: &Install) -> CmdResult {
    let found = find(install);
    let already_present = found.is_some();
    let path = match found {
        Some(path) => path,
        None => install_gui(json, install, &BuildInfo::current()).await?,
    };
    if json {
        crate::output::print_json(&serde_json::json!({
            "installed": path.display().to_string(),
            "already_present": already_present,
        }));
    } else if already_present {
        out!("vett-gui is already installed ({})", path.display());
    } else {
        out!("installed vett-gui ({})", path.display());
    }
    Ok(())
}

pub(crate) fn detect_install() -> Install {
    let Ok(exe) = std::env::current_exe() else {
        return Install::Release {
            exe: PathBuf::from("vett"),
        };
    };
    detect::detect(&detect::gather(&exe))
}

/// Locates `vett-gui` beside this binary, on PATH, or (when running directly from `target/`)
/// across `target/` profiles of that local checkout.
pub(crate) fn find(install: &Install) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    let on_path = which::which("vett-gui").ok();
    find_with(install, exe.as_deref(), on_path)
}

fn find_with(
    install: &Install,
    current_exe: Option<&Path>,
    on_path: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(exe) = current_exe {
        let beside = exe.with_file_name("vett-gui");
        if beside.is_file() {
            return Some(beside);
        }
    }
    // `install` has symlinks resolved: a release install puts vett-gui beside the real binary.
    if let Install::Release { exe } = install {
        let beside = exe.with_file_name("vett-gui");
        if beside.is_file() {
            return Some(beside);
        }
    }
    if let Some(path) = on_path {
        return Some(path);
    }
    if let Install::Source {
        repo,
        exe,
        cargo_root: None,
    } = install
    {
        for profile in source_profiles(exe) {
            let candidate = repo.join("target").join(profile).join("vett-gui");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn source_profiles(exe: &Path) -> [&'static str; 3] {
    match exe
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
    {
        Some("dist") => ["dist", "release", "debug"],
        Some("release") => ["release", "debug", "dist"],
        _ => ["debug", "release", "dist"],
    }
}

pub(crate) fn can_fix_missing_gui(install: &Install, build: &BuildInfo) -> bool {
    can_fix_missing_gui_with(install, build, which::which("cargo").is_ok())
}

fn can_fix_missing_gui_with(install: &Install, build: &BuildInfo, has_cargo: bool) -> bool {
    match install {
        Install::Source { .. } => has_cargo,
        Install::Release { .. } => build.channel.is_released() && has_cargo,
        Install::Package { .. } => false,
    }
}

pub(crate) fn install_hint(install: &Install, build: &BuildInfo) -> String {
    install_hint_with(install, build, which::which("cargo").is_ok())
}

fn install_hint_with(install: &Install, build: &BuildInfo, has_cargo: bool) -> String {
    match install {
        Install::Source {
            repo,
            cargo_root: Some(_),
            ..
        } => format!(
            "run `vett gui --install` or `cargo install --locked --path {}/crates/vett-gui`",
            repo.display()
        ),
        Install::Source { repo, .. } => format!(
            "run `vett gui --install` or `cargo build -p vett-gui` in {}",
            repo.display()
        ),
        Install::Release { .. } if build.channel.is_released() && has_cargo => {
            "run `vett gui --install`".to_string()
        }
        Install::Release { .. } if build.channel.is_released() => {
            "prebuilt vett-gui binaries are not published yet; install Rust (https://rustup.rs) and run `vett gui --install`".to_string()
        }
        Install::Release { .. } => format!(
            "this is a {} build ({}) with no matching release tag; build from source with `cargo build -p vett-gui` or run `vett update` to switch to a release",
            build.channel.as_str(),
            build.summary()
        ),
        Install::Package { manager, .. } => format!(
            "install `vett-gui` via {manager}, or build with `cargo install --locked --git https://github.com/{RELEASE_REPO} --tag v{} vett-gui`",
            build.version
        ),
    }
}

fn should_prompt(json: bool) -> bool {
    !json
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && std::io::stderr().is_terminal()
}

fn ask_to_install(install: &Install, build: &BuildInfo) -> bool {
    if !can_fix_missing_gui(install, build) {
        return false;
    }
    let prompt = match install {
        Install::Source {
            cargo_root: Some(_),
            ..
        } => "vett-gui is not installed. Build and install it from your checkout now?",
        Install::Source { .. } => {
            "vett-gui is not built yet. Build it with `cargo build -p vett-gui` now?"
        }
        Install::Release { .. } => {
            "vett-gui is not installed. Build and install it from the matching release tag with `cargo` now?"
        }
        Install::Package { .. } => return false,
    };
    dialoguer::Confirm::new()
        .with_prompt(prompt)
        .default(true)
        .interact_opt()
        .ok()
        .flatten()
        .unwrap_or(false)
}

/// Installs `vett-gui` using the same method `vett` itself was installed.
pub(crate) async fn install_gui(
    json: bool,
    install: &Install,
    build: &BuildInfo,
) -> Result<PathBuf, ErrorBody> {
    match install {
        Install::Source {
            repo,
            exe,
            cargo_root,
        } => install_from_source(json, repo, exe, cargo_root.as_deref(), build).await,
        Install::Release { exe } => {
            install_from_release(json, Path::new("cargo"), exe, build).await
        }
        Install::Package { manager, .. } => Err(ErrorBody::new(
            ErrorCode::Refused,
            format!("this vett is managed by {manager}; install vett-gui the same way"),
        )
        .with_hint(install_hint(install, build))),
    }
}

async fn install_from_source(
    json: bool,
    repo: &Path,
    exe: &Path,
    cargo_root: Option<&Path>,
    build: &BuildInfo,
) -> Result<PathBuf, ErrorBody> {
    if let Some(built_sha) = &build.sha
        && let Some(head_sha) = git_short_head(repo)
        && built_sha != &head_sha
    {
        eprintln!(
            "vett: warning: this vett was built at {built_sha}, while {} is at {head_sha}",
            repo.display()
        );
    }

    if let Some(root) = cargo_root {
        let mut cmd = Command::new("cargo");
        cmd.arg("install")
            .arg("--locked")
            .arg("--path")
            .arg(repo.join("crates/vett-gui"))
            .arg("--root")
            .arg(root);
        run_cargo(json, cmd, "installing vett-gui from source").await?;
        let bin = root.join("bin").join("vett-gui");
        if bin.is_file() {
            return Ok(bin);
        }
        return which::which("vett-gui").map_err(|_| {
            ErrorBody::internal("cargo install finished, but vett-gui was not found")
        });
    }

    let profile = source_profiles(exe)[0];
    let mut cmd = Command::new("cargo");
    cmd.current_dir(repo)
        .args(["build", "--locked", "-p", "vett-gui"]);
    match profile {
        "dist" => {
            cmd.args(["--profile", "dist"]);
        }
        "release" => {
            cmd.arg("--release");
        }
        _ => {}
    }
    run_cargo(json, cmd, "building vett-gui").await?;
    let bin = repo.join("target").join(profile).join("vett-gui");
    if bin.is_file() {
        return Ok(bin);
    }
    Err(ErrorBody::internal(format!(
        "cargo build finished, but {} was not created",
        bin.display()
    )))
}

/// Builds `vett-gui` from the release tag into the root `exe` is in (`<root>/bin/vett`), so it
/// lands beside `vett`, where [`find`] and `--uninstall` look. An `exe` outside a `bin`
/// directory has no such root: cargo's default one is used.
async fn install_from_release(
    json: bool,
    cargo: &Path,
    exe: &Path,
    build: &BuildInfo,
) -> Result<PathBuf, ErrorBody> {
    if !build.channel.is_released() {
        return Err(ErrorBody::new(
            ErrorCode::Refused,
            format!(
                "cannot install a release build of vett-gui for a {} build ({})",
                build.channel.as_str(),
                build.summary()
            ),
        )
        .with_hint(install_hint(
            &Install::Release {
                exe: exe.to_path_buf(),
            },
            build,
        )));
    }

    let tag = format!("v{}", build.version);
    let url = format!("https://github.com/{RELEASE_REPO}");
    let root = detect::cargo_root(exe);
    let mut cmd = Command::new(cargo);
    cmd.args([
        "install", "--locked", "--git", &url, "--tag", &tag, "vett-gui",
    ]);
    if let Some(root) = root {
        cmd.arg("--root").arg(root);
    }
    run_cargo(json, cmd, &format!("installing vett-gui {tag} from git")).await?;

    let bin = match root {
        Some(root) => Some(root.join("bin/vett-gui")),
        None => default_cargo_bin("vett-gui"),
    };
    if let Some(bin) = bin.filter(|p| p.is_file()) {
        if root.is_none() && which::which("vett-gui").is_err() {
            eprintln!(
                "vett: warning: {} is not on PATH; add its directory so `vett gui` finds it",
                bin.display()
            );
        }
        return Ok(bin);
    }
    which::which("vett-gui")
        .map_err(|_| ErrorBody::internal("cargo install finished, but vett-gui was not found"))
}

fn default_cargo_bin(name: &str) -> Option<PathBuf> {
    if let Some(cargo_home) = std::env::var_os("CARGO_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(cargo_home).join("bin").join(name));
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|h| PathBuf::from(h).join(".cargo/bin").join(name))
}

#[derive(Debug, PartialEq, Eq)]
enum UninstallTarget {
    Cargo { root: PathBuf, bin: PathBuf },
    File(PathBuf),
    Refuse { path: PathBuf, hint: String },
    Missing,
}

async fn uninstall_gui(json: bool, install: &Install) -> CmdResult {
    let exe = std::env::current_exe().ok();
    let on_path = which::which("vett-gui").ok();
    let target = resolve_uninstall(
        install,
        exe.as_deref(),
        on_path.as_deref(),
        Path::is_file,
        is_system_managed_gui,
        is_cargo_installed_gui,
    );
    uninstall_target(json, Path::new("cargo"), target).await
}

async fn uninstall_target(json: bool, cargo: &Path, target: UninstallTarget) -> CmdResult {
    match target {
        UninstallTarget::Missing => {
            if json {
                crate::output::print_json(&serde_json::json!({
                    "uninstalled": false,
                    "path": serde_json::Value::Null,
                }));
            } else {
                out!("vett-gui is not installed");
            }
            Ok(())
        }
        UninstallTarget::Refuse { path, hint } => Err(ErrorBody::new(
            ErrorCode::Refused,
            format!(
                "vett-gui at {} is not managed by this vett; refusing to remove it",
                path.display()
            ),
        )
        .with_hint(hint)),
        UninstallTarget::Cargo { root, bin } => {
            let mut cmd = Command::new(cargo);
            cmd.args(["uninstall", "vett-gui", "--root"]).arg(&root);
            run_cargo(json, cmd, "uninstalling vett-gui").await?;
            if bin.exists() {
                fs::remove_file(&bin).map_err(|e| io_error("cannot remove", &bin, &e))?;
            }
            report_uninstalled(json, &bin);
            Ok(())
        }
        UninstallTarget::File(path) => {
            fs::remove_file(&path).map_err(|e| io_error("cannot remove", &path, &e))?;
            report_uninstalled(json, &path);
            Ok(())
        }
    }
}

fn resolve_uninstall(
    install: &Install,
    current_exe: Option<&Path>,
    on_path: Option<&Path>,
    exists: impl Fn(&Path) -> bool,
    system_managed: impl Fn(&Path) -> bool,
    cargo_owned: impl Fn(&Path) -> bool,
) -> UninstallTarget {
    match install {
        Install::Package { manager, .. } => {
            let candidate = current_exe
                .map(|e| e.with_file_name("vett-gui"))
                .filter(|p| exists(p))
                .or_else(|| on_path.filter(|p| exists(p)).map(Path::to_path_buf));
            match candidate {
                Some(path) => UninstallTarget::Refuse {
                    path,
                    hint: format!("remove `vett-gui` using {manager}"),
                },
                None => UninstallTarget::Missing,
            }
        }
        Install::Source {
            repo,
            exe,
            cargo_root,
        } => {
            let owned = match cargo_root {
                Some(root) => vec![root.join("bin").join("vett-gui")],
                None => vec![
                    repo.join("target")
                        .join(source_profiles(exe)[0])
                        .join("vett-gui"),
                    exe.with_file_name("vett-gui"),
                ],
            };
            owned_or_refuse(
                current_exe,
                owned,
                on_path,
                &exists,
                &system_managed,
                &cargo_owned,
            )
        }
        // `exe` has symlinks resolved: a release install puts vett-gui beside the real binary.
        Install::Release { exe } => owned_or_refuse(
            current_exe,
            vec![exe.with_file_name("vett-gui")],
            on_path,
            &exists,
            &system_managed,
            &cargo_owned,
        ),
    }
}

/// The first `vett-gui` this vett owns, looked up the way `find_with` does: beside the
/// `vett` that ran (unresolved on macOS, where `current_exe` keeps symlinks) first, then
/// where this install kind puts it. Anything else on PATH is refused.
fn owned_or_refuse(
    current_exe: Option<&Path>,
    owned: Vec<PathBuf>,
    on_path: Option<&Path>,
    exists: &impl Fn(&Path) -> bool,
    system_managed: &impl Fn(&Path) -> bool,
    cargo_owned: &impl Fn(&Path) -> bool,
) -> UninstallTarget {
    let found = current_exe
        .map(|e| e.with_file_name("vett-gui"))
        .into_iter()
        .chain(owned)
        .find(|p| exists(p));
    match found {
        Some(path) => owned_target(path, system_managed, cargo_owned),
        None => unowned_or_missing(on_path, exists, system_managed, cargo_owned),
    }
}

/// How to remove a `vett-gui` this vett owns: never one a package manager put there, through
/// `cargo uninstall` when cargo recorded it, otherwise as a plain file (copied there by hand,
/// or a `cargo build` output).
fn owned_target(
    path: PathBuf,
    system_managed: &impl Fn(&Path) -> bool,
    cargo_owned: &impl Fn(&Path) -> bool,
) -> UninstallTarget {
    if system_managed(&path) {
        return UninstallTarget::Refuse {
            path,
            hint: "remove system-managed `vett-gui` with your package manager".into(),
        };
    }
    if cargo_owned(&path)
        && let Some(root) = detect::cargo_root(&path)
    {
        return UninstallTarget::Cargo {
            root: root.to_path_buf(),
            bin: path,
        };
    }
    UninstallTarget::File(path)
}

fn unowned_or_missing(
    on_path: Option<&Path>,
    exists: &impl Fn(&Path) -> bool,
    system_managed: &impl Fn(&Path) -> bool,
    cargo_owned: &impl Fn(&Path) -> bool,
) -> UninstallTarget {
    let Some(path) = on_path.filter(|p| exists(p)) else {
        return UninstallTarget::Missing;
    };
    let hint = if system_managed(path) {
        "remove `vett-gui` with its system package manager".to_string()
    } else if cargo_owned(path) {
        "run `cargo uninstall vett-gui`".to_string()
    } else {
        format!(
            "remove {} manually if you installed it yourself",
            path.display()
        )
    };
    UninstallTarget::Refuse {
        path: path.to_path_buf(),
        hint,
    }
}

/// Whether a package manager put `path` there: Homebrew, or anything under `/usr` except
/// `/usr/local`, which is for files installed by hand. Symlinks are followed, as Homebrew on
/// Intel macOS links `/usr/local/bin` into its Cellar.
fn is_system_managed_gui(path: &Path) -> bool {
    let managed = |p: &Path| {
        detect::is_homebrew(p) || (p.starts_with("/usr") && !p.starts_with("/usr/local"))
    };
    managed(path) || fs::canonicalize(path).is_ok_and(|real| managed(&real))
}

fn is_cargo_installed_gui(bin: &Path) -> bool {
    let Some(root) = detect::cargo_root(bin) else {
        return false;
    };
    let Ok(text) = fs::read_to_string(root.join(".crates2.json")) else {
        return false;
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    v.get("installs")
        .and_then(|i| i.as_object())
        .is_some_and(|map| map.keys().any(|k| k.starts_with("vett-gui ")))
}

fn report_uninstalled(json: bool, path: &Path) {
    if json {
        crate::output::print_json(&serde_json::json!({
            "uninstalled": true,
            "path": path.display().to_string(),
        }));
    } else {
        out!("removed vett-gui ({})", path.display());
    }
}

async fn run_cargo(json: bool, mut cmd: Command, what: &str) -> Result<(), ErrorBody> {
    if !json {
        eprintln!("vett: {what}...");
        let status = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status()
            .await
            .map_err(|e| cargo_spawn_err(what, &e))?;
        if status.success() {
            return Ok(());
        }
        return Err(ErrorBody::new(
            ErrorCode::Unavailable,
            format!("{what} failed ({status})"),
        ));
    }
    run_cmd(cmd, what).await
}

fn cargo_spawn_err(what: &str, e: &std::io::Error) -> ErrorBody {
    if e.kind() == std::io::ErrorKind::NotFound {
        ErrorBody::new(
            ErrorCode::DependencyMissing,
            format!("{what}: `cargo` is not installed"),
        )
        .with_hint("install the Rust toolchain from https://rustup.rs")
    } else {
        ErrorBody::internal(format!("{what}: {e}"))
    }
}

pub(crate) fn git_short_head(repo: &Path) -> Option<String> {
    let out = StdCommand::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

async fn spawn_gui(program: &Path, args: &[std::ffi::OsString], log_dir: &Path) -> CmdResult {
    let log_path = log_dir.join("gui.log");
    let stderr = match fs::create_dir_all(log_dir).and_then(|()| {
        OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&log_path)
    }) {
        Ok(file) => Stdio::from(file),
        Err(_) => Stdio::null(),
    };

    let mut child = StdCommand::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()
        .map_err(|e| ErrorBody::internal(format!("cannot start {}: {e}", program.display())))?;

    let deadline = tokio::time::Instant::now() + STARTUP_WATCH;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            if !status.success() {
                let tail = fs::read_to_string(&log_path)
                    .ok()
                    .map(|s| {
                        let lines: Vec<&str> = s.lines().rev().take(8).collect();
                        lines.into_iter().rev().collect::<Vec<_>>().join("\n")
                    })
                    .filter(|s| !s.is_empty());
                let msg = match tail {
                    Some(t) => format!("vett-gui exited immediately ({status}):\n{t}"),
                    None => format!("vett-gui exited immediately ({status})"),
                };
                return Err(ErrorBody::internal(msg)
                    .with_hint("check display/OpenGL setup or run `vett doctor`"));
            }
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(STARTUP_POLL).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build_info::BuildInfo;

    #[test]
    fn source_profile_order_matches_executable_location() {
        assert_eq!(
            source_profiles(Path::new("/repo/target/release/vett"))[0],
            "release"
        );
        assert_eq!(
            source_profiles(Path::new("/repo/target/dist/vett"))[0],
            "dist"
        );
        assert_eq!(
            source_profiles(Path::new("/repo/target/debug/vett"))[0],
            "debug"
        );
    }

    #[test]
    fn beta_release_hint_warns_about_missing_release_tag() {
        let beta = BuildInfo::from_parts(
            "0.4.1",
            None,
            Some("feat/x".into()),
            Some("abc".into()),
            false,
        );
        let hint = install_hint_with(
            &Install::Release {
                exe: "/usr/local/bin/vett".into(),
            },
            &beta,
            true,
        );
        assert!(hint.contains("beta"), "{hint}");
        assert!(hint.contains("cargo build -p vett-gui"), "{hint}");
    }

    #[test]
    fn release_fixability_requires_cargo_and_release_channel() {
        let rel = BuildInfo::from_parts(
            "0.4.1",
            Some("v0.4.1".into()),
            None,
            Some("abc".into()),
            false,
        );
        let beta = BuildInfo::from_parts(
            "0.4.1",
            None,
            Some("feat/x".into()),
            Some("abc".into()),
            false,
        );
        let inst = Install::Release {
            exe: "/home/me/.local/bin/vett".into(),
        };
        assert!(can_fix_missing_gui_with(&inst, &rel, true));
        assert!(!can_fix_missing_gui_with(&inst, &rel, false));
        assert!(!can_fix_missing_gui_with(&inst, &beta, true));
        let hint_no_cargo = install_hint_with(&inst, &rel, false);
        assert!(
            hint_no_cargo.contains("not published yet"),
            "{hint_no_cargo}"
        );
        assert!(hint_no_cargo.contains("rustup.rs"), "{hint_no_cargo}");
        // A bare `cargo install` would put vett-gui where `--uninstall` does not own it.
        assert!(!hint_no_cargo.contains("cargo install"), "{hint_no_cargo}");
        let hint_cargo = install_hint_with(&inst, &rel, true);
        assert!(hint_cargo.contains("vett gui --install"), "{hint_cargo}");
    }

    #[test]
    fn system_managed_gui_detects_usr_and_homebrew_paths() {
        assert!(is_system_managed_gui(Path::new("/usr/bin/vett-gui")));
        assert!(is_system_managed_gui(Path::new(
            "/opt/homebrew/bin/vett-gui"
        )));
        assert!(!is_system_managed_gui(Path::new(
            "/home/me/.local/bin/vett-gui"
        )));
    }

    #[test]
    fn cargo_root_install_does_not_pick_target_build_cache() {
        let dir = tempfile::tempdir().unwrap();
        let target_gui = dir.path().join("target/release/vett-gui");
        std::fs::create_dir_all(target_gui.parent().unwrap()).unwrap();
        std::fs::write(&target_gui, "").unwrap();

        let cargo_installed = Install::Source {
            repo: dir.path().to_path_buf(),
            exe: dir.path().join("cargo/bin/vett"),
            cargo_root: Some(dir.path().join("cargo")),
        };
        assert_eq!(find_with(&cargo_installed, None, None), None);

        let local_target = Install::Source {
            repo: dir.path().to_path_buf(),
            exe: dir.path().join("target/debug/vett"),
            cargo_root: None,
        };
        assert_eq!(find_with(&local_target, None, None), Some(target_gui));
    }

    #[test]
    fn uninstall_refuses_unowned_or_system_paths_and_targets_owned_only() {
        let source_target = Install::Source {
            repo: "/src/vett-rs".into(),
            exe: "/src/vett-rs/target/debug/vett".into(),
            cargo_root: None,
        };
        // Running from target/debug/vett must NOT delete ~/.cargo/bin/vett-gui on PATH.
        let t = resolve_uninstall(
            &source_target,
            Some(Path::new("/src/vett-rs/target/debug/vett")),
            Some(Path::new("/home/me/.cargo/bin/vett-gui")),
            |p| p == Path::new("/home/me/.cargo/bin/vett-gui"),
            is_system_managed_gui,
            |p| p == Path::new("/home/me/.cargo/bin/vett-gui"),
        );
        assert!(
            matches!(
                t,
                UninstallTarget::Refuse { ref path, ref hint }
                    if path == Path::new("/home/me/.cargo/bin/vett-gui") && hint.contains("cargo uninstall")
            ),
            "{t:?}"
        );

        // Release install must NOT delete /usr/bin/vett-gui on PATH.
        let rel = Install::Release {
            exe: "/home/me/.local/bin/vett".into(),
        };
        let t = resolve_uninstall(
            &rel,
            Some(Path::new("/home/me/.local/bin/vett")),
            Some(Path::new("/usr/bin/vett-gui")),
            |p| p == Path::new("/usr/bin/vett-gui"),
            is_system_managed_gui,
            |_| false,
        );
        assert!(matches!(t, UninstallTarget::Refuse { .. }), "{t:?}");

        // Release install must NOT delete an unrelated ~/.cargo/bin/vett-gui on PATH.
        let t = resolve_uninstall(
            &rel,
            Some(Path::new("/home/me/.local/bin/vett")),
            Some(Path::new("/home/me/.cargo/bin/vett-gui")),
            |p| p == Path::new("/home/me/.cargo/bin/vett-gui"),
            is_system_managed_gui,
            |_| true,
        );
        assert!(matches!(t, UninstallTarget::Refuse { .. }), "{t:?}");

        // Release install DOES delete ~/.local/bin/vett-gui beside exe.
        let t = resolve_uninstall(
            &rel,
            Some(Path::new("/home/me/.local/bin/vett")),
            Some(Path::new("/home/me/.local/bin/vett-gui")),
            |p| p == Path::new("/home/me/.local/bin/vett-gui"),
            is_system_managed_gui,
            |_| false,
        );
        assert_eq!(
            t,
            UninstallTarget::File(PathBuf::from("/home/me/.local/bin/vett-gui"))
        );

        // Cargo-root install runs cargo uninstall on its root.
        let cargo_inst = Install::Source {
            repo: "/src/vett-rs".into(),
            exe: "/home/me/.cargo/bin/vett".into(),
            cargo_root: Some("/home/me/.cargo".into()),
        };
        let t = resolve_uninstall(
            &cargo_inst,
            Some(Path::new("/home/me/.cargo/bin/vett")),
            Some(Path::new("/home/me/.cargo/bin/vett-gui")),
            |p| p == Path::new("/home/me/.cargo/bin/vett-gui"),
            is_system_managed_gui,
            |_| true,
        );
        assert_eq!(
            t,
            UninstallTarget::Cargo {
                root: PathBuf::from("/home/me/.cargo"),
                bin: PathBuf::from("/home/me/.cargo/bin/vett-gui"),
            }
        );
    }

    #[test]
    fn uninstall_finds_what_vett_gui_launches_and_asks_cargo_only_for_its_own() {
        // macOS keeps the symlink in `current_exe`: `~/bin/vett -> ~/Downloads/vett/vett`
        // launches `~/bin/vett-gui`, so uninstall removes that one too.
        let rel = Install::Release {
            exe: "/home/me/Downloads/vett/vett".into(),
        };
        let gui = Path::new("/home/me/bin/vett-gui");
        let t = resolve_uninstall(
            &rel,
            Some(Path::new("/home/me/bin/vett")),
            Some(gui),
            |p| p == gui,
            is_system_managed_gui,
            |_| false,
        );
        assert_eq!(t, UninstallTarget::File(gui.to_path_buf()));

        // ...but never a system-managed one beside it.
        let t = resolve_uninstall(
            &rel,
            Some(Path::new("/usr/bin/vett")),
            None,
            |p| p == Path::new("/usr/bin/vett-gui"),
            is_system_managed_gui,
            |_| false,
        );
        assert!(matches!(t, UninstallTarget::Refuse { .. }), "{t:?}");

        // A vett-gui copied into the cargo root by hand is not cargo's to uninstall.
        let cargo_inst = Install::Source {
            repo: "/src/vett-rs".into(),
            exe: "/home/me/.cargo/bin/vett".into(),
            cargo_root: Some("/home/me/.cargo".into()),
        };
        let copied = Path::new("/home/me/.cargo/bin/vett-gui");
        let t = resolve_uninstall(
            &cargo_inst,
            Some(Path::new("/home/me/.cargo/bin/vett")),
            Some(copied),
            |p| p == copied,
            is_system_managed_gui,
            |_| false,
        );
        assert_eq!(t, UninstallTarget::File(copied.to_path_buf()));
    }

    #[test]
    fn usr_local_is_not_system_managed_unless_homebrew_links_it() {
        for managed in [
            "/usr/bin/vett-gui",
            "/opt/homebrew/bin/vett-gui",
            "/home/linuxbrew/.linuxbrew/bin/vett-gui",
            "/usr/local/Cellar/vett/0.4.1/bin/vett-gui",
        ] {
            assert!(is_system_managed_gui(Path::new(managed)), "{managed}");
        }
        for unmanaged in ["/usr/local/bin/vett-gui", "/home/me/.local/bin/vett-gui"] {
            assert!(!is_system_managed_gui(Path::new(unmanaged)), "{unmanaged}");
        }

        let dir = tempfile::tempdir().unwrap();
        let cellar = dir.path().join("Cellar/vett/0.4.1/bin");
        fs::create_dir_all(&cellar).unwrap();
        fs::write(cellar.join("vett-gui"), "").unwrap();
        let link = dir.path().join("vett-gui");
        std::os::unix::fs::symlink(cellar.join("vett-gui"), &link).unwrap();
        assert!(is_system_managed_gui(&link));

        // A release unpacked into /usr/local/bin can be uninstalled.
        let gui = Path::new("/usr/local/bin/vett-gui");
        let target = resolve_uninstall(
            &Install::Release {
                exe: "/usr/local/bin/vett".into(),
            },
            None,
            Some(gui),
            |p| p == gui,
            is_system_managed_gui,
            |_| false,
        );
        assert_eq!(target, UninstallTarget::File(gui.to_path_buf()));
    }

    /// A `cargo` that, like the real one, installs into `--root` (else a directory that is not
    /// on PATH) and records it in `.crates2.json`.
    fn stub_cargo(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let cargo = dir.join("cargo");
        let script = format!(
            r#"#!/bin/sh
cmd=$1
root="{}/default-root"
while [ $# -gt 0 ]; do
  [ "$1" = --root ] && root=$2
  shift
done
case $cmd in
  install)
    mkdir -p "$root/bin"
    echo gui > "$root/bin/vett-gui"
    echo '{{"installs":{{"vett-gui 0.4.1 (git+https://example.invalid)":{{}}}}}}' > "$root/.crates2.json"
    ;;
  uninstall)
    rm "$root/bin/vett-gui" && echo '{{"installs":{{}}}}' > "$root/.crates2.json"
    ;;
esac
"#,
            dir.display()
        );
        fs::write(&cargo, script).unwrap();
        fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755)).unwrap();
        cargo
    }

    #[tokio::test]
    async fn a_release_install_is_found_and_uninstalled_again() {
        let dir = tempfile::tempdir().unwrap();
        let cargo = stub_cargo(dir.path());
        let root = dir.path().join(".local");
        fs::create_dir_all(root.join("bin")).unwrap();
        let exe = root.join("bin/vett");
        fs::write(&exe, "").unwrap();
        let install = Install::Release { exe: exe.clone() };
        let build = BuildInfo::from_parts("0.4.1", Some("v0.4.1".into()), None, None, false);

        let bin = install_from_release(true, &cargo, &exe, &build)
            .await
            .unwrap();
        assert_eq!(bin, root.join("bin/vett-gui"));
        // Found with neither PATH nor the unresolved path of the running binary pointing at it.
        let symlinked = dir.path().join("elsewhere/vett");
        assert_eq!(
            find_with(&install, Some(&symlinked), None),
            Some(bin.clone())
        );

        let target = resolve_uninstall(
            &install,
            Some(&exe),
            None,
            Path::is_file,
            is_system_managed_gui,
            is_cargo_installed_gui,
        );
        assert_eq!(
            target,
            UninstallTarget::Cargo {
                root: root.clone(),
                bin: bin.clone()
            }
        );
        uninstall_target(true, &cargo, target).await.unwrap();
        assert!(!bin.exists());
        assert!(!is_cargo_installed_gui(&bin), "cargo still lists vett-gui");
    }
}
