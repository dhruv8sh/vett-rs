use std::fs::{self, OpenOptions};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::time::Duration;

use tokio::process::Command;
use vett_api::{ErrorBody, ErrorCode, StatusDto, VERSION, routes};

use super::CmdResult;
use super::update::detect::{self, Install};
use super::update::{RELEASE_REPO, download, find_binary_named, io_error, run_cmd, swap};
use crate::build_info::BuildInfo;
use crate::cli::GuiArgs;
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
    if ctx.json && !args.install {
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
    } else if args.install || (should_prompt(ctx.json) && ask_to_install(&install, &build)) {
        install_gui(
            ctx.json,
            &ctx.paths.data_dir.join("update"),
            &install,
            &build,
        )
        .await?
    } else {
        return Err(
            ErrorBody::new(ErrorCode::Usage, "vett-gui is not installed")
                .with_hint(install_hint(&install, &build)),
        );
    };

    if ctx.json && args.install {
        crate::output::print_json(&serde_json::json!({
            "installed": program.display().to_string(),
        }));
        return Ok(());
    }

    // Stop any older/mismatched daemon before spawning `vett-gui` so the desktop UI connects
    // to a matching daemon immediately.
    crate::version::check(ctx).await;

    spawn_gui(&program, &ctx.paths.log_dir()).await
}

pub(crate) fn detect_install() -> Install {
    let Ok(exe) = std::env::current_exe() else {
        return Install::Release {
            exe: PathBuf::from("vett"),
        };
    };
    detect::detect(&detect::gather(&exe))
}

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

pub(crate) fn install_hint(install: &Install, build: &BuildInfo) -> String {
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
        Install::Release { .. } if build.channel.is_released() => {
            "run `vett gui --install` or `vett doctor --fix`".to_string()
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
    let prompt = match install {
        Install::Source {
            cargo_root: Some(_),
            ..
        } => "vett-gui is not installed. Build and install it from your checkout now?",
        Install::Source { .. } => {
            "vett-gui is not built yet. Build it with `cargo build -p vett-gui` now?"
        }
        Install::Release { .. } if build.channel.is_released() => {
            "vett-gui is not installed. Download and install the matching release now?"
        }
        _ => return false,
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
    work_parent: &Path,
    install: &Install,
    build: &BuildInfo,
) -> Result<PathBuf, ErrorBody> {
    match install {
        Install::Source {
            repo,
            exe,
            cargo_root,
        } => install_from_source(json, repo, exe, cargo_root.as_deref(), build).await,
        Install::Release { exe } => install_from_release(json, work_parent, exe, build).await,
        Install::Package { manager, .. } => Err(ErrorBody::new(
            ErrorCode::Refused,
            format!("this vett is managed by {manager}; refusing to write vett-gui into system directories"),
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

async fn uninstall_gui(json: bool, install: &Install) -> CmdResult {
    let Some(path) = find(install) else {
        if json {
            crate::output::print_json(&serde_json::json!({
                "uninstalled": false,
                "path": serde_json::Value::Null,
            }));
        } else {
            out!("vett-gui is not installed");
        }
        return Ok(());
    };

    if let Install::Package { manager, .. } = install
        && is_system_managed_gui(&path)
    {
        return Err(ErrorBody::new(
            ErrorCode::Refused,
            format!(
                "vett-gui at {} is managed by {manager}; refusing to remove system files",
                path.display()
            ),
        )
        .with_hint(format!("remove `vett-gui` using {manager}")));
    }

    if let Install::Source {
        cargo_root: Some(root),
        ..
    } = install
        && path == root.join("bin").join("vett-gui")
    {
        let mut cmd = Command::new("cargo");
        cmd.args(["uninstall", "vett-gui", "--root"]).arg(root);
        // If cargo uninstall succeeds, we're done; if `.crates.toml` didn't track it, fall back
        // to removing the binary directly.
        if run_cargo(json, cmd, "uninstalling vett-gui").await.is_ok() && !path.exists() {
            report_uninstalled(json, &path);
            return Ok(());
        }
    }

    fs::remove_file(&path).map_err(|e| io_error("cannot remove", &path, &e))?;
    report_uninstalled(json, &path);
    Ok(())
}

fn is_system_managed_gui(path: &Path) -> bool {
    if let Ok(exe) = std::env::current_exe()
        && exe.parent() == path.parent()
    {
        return true;
    }
    path.starts_with("/usr/") || path.starts_with("/opt/homebrew/")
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

async fn install_from_release(
    json: bool,
    work_parent: &Path,
    exe: &Path,
    build: &BuildInfo,
) -> Result<PathBuf, ErrorBody> {
    if !build.channel.is_released() {
        return Err(ErrorBody::new(
            ErrorCode::Refused,
            format!(
                "cannot download a release binary of vett-gui for a {} build ({})",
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

    let target = gui_release_target().ok_or_else(|| {
        ErrorBody::new(
            ErrorCode::Refused,
            format!(
                "vett publishes no prebuilt vett-gui binary for {}-{}",
                std::env::consts::ARCH,
                std::env::consts::OS
            ),
        )
    })?;
    let tag = format!("v{}", build.version);
    let name = format!("vett-gui-{target}.tar.xz");
    let base = format!("https://github.com/{RELEASE_REPO}/releases/download/{tag}");

    fs::create_dir_all(work_parent).map_err(|e| io_error("cannot create", work_parent, &e))?;
    let work = tempfile::Builder::new()
        .prefix("gui-download-")
        .tempdir_in(work_parent)
        .map_err(|e| io_error("cannot create a download directory in", work_parent, &e))?;

    let archive = work.path().join(&name);
    let sums = work.path().join(format!("{name}.sha256"));
    if !json {
        eprintln!("vett: downloading {base}/{name}");
    }
    let fallback_hint = format!(
        "no prebuilt {name} may be published on {tag}; if `cargo` is installed, try `cargo install --locked --git https://github.com/{RELEASE_REPO} --tag {tag} vett-gui`"
    );
    download(&format!("{base}/{name}"), &archive)
        .await
        .map_err(|e| e.with_hint(fallback_hint.clone()))?;
    download(&format!("{base}/{name}.sha256"), &sums)
        .await
        .map_err(|e| e.with_hint(fallback_hint))?;

    let want = fs::read_to_string(&sums)
        .ok()
        .as_deref()
        .and_then(swap::parse_sha256)
        .ok_or_else(|| ErrorBody::internal(format!("{name}.sha256 holds no checksum")))?;
    let got = swap::sha256_file(&archive).map_err(|e| io_error("cannot read", &archive, &e))?;
    if got != want {
        return Err(ErrorBody::new(
            ErrorCode::Invalid,
            format!("the checksum of {name} does not match: expected {want}, got {got}"),
        ));
    }

    let unpacked = work.path().join("unpacked");
    fs::create_dir_all(&unpacked).map_err(|e| io_error("cannot create", &unpacked, &e))?;
    let mut tar = Command::new("tar");
    tar.arg("-xJf").arg(&archive).arg("-C").arg(&unpacked);
    run_cmd(tar, &format!("unpacking {name}")).await?;

    let bin = find_binary_named(&unpacked, "vett-gui", 3)
        .ok_or_else(|| ErrorBody::internal(format!("{name} holds no `vett-gui` binary")))?;

    let dest = install_destination(exe);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| io_error("cannot create", parent, &e))?;
    }
    swap::replace_atomically(&bin, &dest).map_err(|e| io_error("cannot install", &dest, &e))?;
    if !json {
        eprintln!("vett: installed vett-gui {VERSION} to {}", dest.display());
    }
    Ok(dest)
}

fn install_destination(exe: &Path) -> PathBuf {
    let beside = exe.with_file_name("vett-gui");
    if let Some(dir) = beside.parent()
        && is_dir_writable(dir)
    {
        return beside;
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".local/bin/vett-gui");
    }
    beside
}

fn is_dir_writable(dir: &Path) -> bool {
    tempfile::NamedTempFile::new_in(dir).is_ok()
}

/// Release archive target for `vett-gui` (uses `gnu` rather than `musl` on Linux because
/// `eframe` links dynamic windowing/OpenGL libraries).
pub(crate) fn gui_release_target() -> Option<&'static str> {
    match (std::env::consts::ARCH, std::env::consts::OS) {
        ("x86_64", "linux") => Some("x86_64-unknown-linux-gnu"),
        ("aarch64", "linux") => Some("aarch64-unknown-linux-gnu"),
        ("x86_64", "macos") => Some("x86_64-apple-darwin"),
        ("aarch64", "macos") => Some("aarch64-apple-darwin"),
        _ => None,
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

async fn spawn_gui(program: &Path, log_dir: &Path) -> CmdResult {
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
            "0.4.0",
            None,
            Some("feat/x".into()),
            Some("abc".into()),
            false,
        );
        let hint = install_hint(
            &Install::Release {
                exe: "/usr/local/bin/vett".into(),
            },
            &beta,
        );
        assert!(hint.contains("beta"), "{hint}");
        assert!(hint.contains("cargo build -p vett-gui"), "{hint}");
    }

    #[test]
    fn release_build_points_to_install_command() {
        let rel = BuildInfo::from_parts(
            "0.4.0",
            Some("v0.4.0".into()),
            None,
            Some("abc".into()),
            false,
        );
        let hint = install_hint(
            &Install::Release {
                exe: "/usr/local/bin/vett".into(),
            },
            &rel,
        );
        assert!(hint.contains("vett gui --install"), "{hint}");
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
}
