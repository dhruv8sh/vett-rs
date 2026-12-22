//! `vett update`: updates vett the way it was installed ([`detect`]): a release binary is
//! replaced by the release archive for this target (checksum verified), a source checkout
//! is rebuilt from the tag in a separate worktree, a package manager's install only gets the
//! command to run. The replaced binary is kept for `--rollback`; the daemon restarts on the
//! new one once idle.

pub(crate) mod detect;
mod swap;

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use semver::Version;
use tokio::process::Command;
use vett_api::{
    ErrorBody, ErrorCode, UpdateCheckDto, UpdateInstalledDto, UpdateInstalledReq, VERSION, routes,
};
use vett_client::ClientError;

use self::detect::Install;
use self::swap::Kept;
use super::CmdResult;
use crate::cli::UpdateArgs;
use crate::ctx::Ctx;
use crate::output;

/// The repository vett is released from (as `vett_core::update::RELEASE_REPO`).
pub(crate) const RELEASE_REPO: &str = "dhruv8sh/vett-rs";
/// The release notes shown before an update, at most this many lines.
const NOTES_LINES: usize = 40;
/// Reading the release notes must not hold up the update for long.
const NOTES_TIMEOUT: Duration = Duration::from_secs(15);
/// Variables that would make git work on another repository than the one given.
const GIT_REPO_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
];

pub const UPDATE_HELP: &str = "\
How vett updates depends on how it was installed:
  release binary   the release archive for this machine is downloaded, its checksum checked,
                   and the binary replaced in one step
  source checkout  the tag is fetched, built with --locked in a separate worktree (your own
                   checkout and changes are never touched), then installed
  package manager  nothing is changed; vett says which command updates it

The replaced binary is kept: `vett update --rollback` restores it. The daemon restarts on the
new binary once no builds, reviews or agent calls are running.

Settings: updates.check, updates.auto (off | notify | install), updates.check_hours,
updates.prereleases, notifications.update.";

pub async fn run(ctx: &Ctx, args: UpdateArgs) -> CmdResult {
    let exe = std::env::current_exe()
        .map_err(|e| ErrorBody::internal(format!("cannot locate the vett binary: {e}")))?;
    let install = detect::detect(&detect::gather(&exe));
    let dir = ctx.paths.data_dir.join("update");
    if args.check {
        return check(ctx, &install).await;
    }
    if args.rollback {
        return rollback(ctx, &install, &dir, args.yes).await;
    }
    update(ctx, &args, &install, &dir).await
}

fn current() -> Version {
    Version::parse(VERSION).unwrap_or_else(|_| Version::new(0, 0, 0))
}

/// `v1.2.3` from `1.2.3` or `v1.2.3`, with its version.
fn parse_tag(tag: &str) -> Result<(String, Version), ErrorBody> {
    let bare = tag.trim().trim_start_matches('v');
    let version = Version::parse(bare).map_err(|_| {
        ErrorBody::new(ErrorCode::Usage, format!("`{tag}` is not a release tag"))
            .with_hint("release tags look like v0.4.1")
    })?;
    Ok((format!("v{version}"), version))
}

fn notes_url(tag: &str) -> String {
    format!("https://github.com/{RELEASE_REPO}/releases/tag/{tag}")
}

/// What to tell a package manager's user.
fn package_body(manager: &str, command: &str) -> ErrorBody {
    ErrorBody::new(
        ErrorCode::Refused,
        format!("this vett is installed by {manager}; it updates vett, not `vett update`"),
    )
    .with_hint(format!("run: {command}"))
}

/// `vett update --check`.
async fn check(ctx: &Ctx, install: &Install) -> CmdResult {
    let dto: UpdateCheckDto = ctx.client.post_empty(routes::UPDATE_CHECK).await?;
    if ctx.json {
        output::print_json(&serde_json::json!({
            "current": dto.current,
            "available": dto.available,
            "auto": dto.auto,
            "checks": dto.checks,
            "install": install.describe(),
        }));
        return Ok(());
    }
    out!("running   vett {VERSION} ({})", install.describe());
    if dto.current != VERSION {
        out!("daemon    vett {}", dto.current);
    }
    match &dto.available {
        Some(a) => {
            out!("latest    vett {} — {}", a.latest, a.notes_url);
            match install {
                Install::Package { command, .. } => out!("update    {command}"),
                _ => out!("update    `vett update`"),
            }
        }
        None => out!("latest    up to date"),
    }
    out!(
        "settings  updates.check {}, updates.auto {}",
        if dto.checks { "on" } else { "off" },
        dto.auto
    );
    Ok(())
}

/// `vett update [--to TAG] [--yes]`.
async fn update(ctx: &Ctx, args: &UpdateArgs, install: &Install, dir: &Path) -> CmdResult {
    let current = current();
    let latest = if args.to.is_none() {
        let dto: UpdateCheckDto = ctx.client.post_empty(routes::UPDATE_CHECK).await?;
        dto.available.map(|a| a.tag)
    } else {
        None
    };
    let Some(wanted) = args.to.clone().or(latest) else {
        say(ctx, &format!("vett {VERSION} is up to date"));
        finish(ctx, "up_to_date", None, install);
        return Ok(());
    };
    let (tag, target) = parse_tag(&wanted)?;
    if target == current {
        say(ctx, &format!("vett {VERSION} is already running"));
        finish(ctx, "up_to_date", None, install);
        return Ok(());
    }
    // Never a downgrade unless `--to` asked for it. Without `--to` the release comes from
    // the daemon, which compares with its own version, not this binary's.
    if target < current && args.to.is_none() {
        say(ctx, &format!("vett {VERSION} is up to date"));
        finish(ctx, "up_to_date", None, install);
        return Ok(());
    }
    if target < current && args.auto {
        say(ctx, &format!("not downgrading vett {VERSION} to {target}"));
        return Ok(());
    }
    if let Install::Package { manager, command } = install {
        if args.auto {
            eprintln!("vett: {manager} manages this vett; update it with: {command}");
            return Ok(());
        }
        return Err(package_body(manager, command));
    }
    if !(args.yes || args.auto) {
        show_notes(&tag).await;
        confirm(&format!(
            "Update vett {VERSION} to {target}{}?",
            if target < current {
                " (a downgrade)"
            } else {
                ""
            }
        ))?;
    }
    std::fs::create_dir_all(dir).map_err(|e| io_error("cannot create", dir, &e))?;
    let _lock = lock(dir)?;
    let exe = match install {
        Install::Release { exe } => {
            release_update(&tag, exe, dir).await?;
            exe.clone()
        }
        Install::Source {
            repo,
            exe,
            cargo_root,
        } => source_update(&tag, repo, exe, cargo_root.as_deref(), dir).await?,
        Install::Package { .. } => unreachable!("handled above"),
    };
    say(
        ctx,
        &format!("vett {target} is installed at {}", exe.display()),
    );
    let restart = report(
        ctx,
        UpdateInstalledReq {
            from: VERSION.to_string(),
            to: target.to_string(),
            rolled_back: false,
        },
    )
    .await;
    finish(
        ctx,
        "updated",
        Some((&target.to_string(), restart)),
        install,
    );
    Ok(())
}

/// `vett update --rollback`.
async fn rollback(ctx: &Ctx, install: &Install, dir: &Path, yes: bool) -> CmdResult {
    if let Install::Package { manager, command } = install {
        return Err(package_body(manager, command));
    }
    let kept = Kept::in_dir(dir);
    let Some(prev) = kept.read() else {
        return Err(ErrorBody::new(
            ErrorCode::NotFound,
            "no previous version is kept to roll back to",
        )
        .with_hint("`vett update` keeps the version it replaces"));
    };
    let exe = match install {
        Install::Release { exe } | Install::Source { exe, .. } => exe.clone(),
        Install::Package { .. } => unreachable!("handled above"),
    };
    if prev.exe != exe {
        eprintln!(
            "vett: the kept version was installed at {}; restoring it at {}",
            prev.exe.display(),
            exe.display()
        );
    }
    if !yes {
        confirm(&format!("Roll vett {VERSION} back to {}?", prev.version))?;
    }
    let _lock = lock(dir)?;
    let restored = swap::rollback(&exe, VERSION, &kept)
        .map_err(|e| ErrorBody::internal(format!("rolling back failed, nothing changed: {e}")))?;
    let packages = swap::kept_packages(&kept);
    if packages.is_dir() {
        install_packages(&packages, &exe, &kept);
    }
    say(
        ctx,
        &format!("vett {restored} is restored at {}", exe.display()),
    );
    let restart = report(
        ctx,
        UpdateInstalledReq {
            from: VERSION.to_string(),
            to: restored.clone(),
            rolled_back: true,
        },
    )
    .await;
    finish(ctx, "rolled_back", Some((&restored, restart)), install);
    Ok(())
}

/// A line for people (to stderr under `--json`, so stdout stays one JSON document).
fn say(ctx: &Ctx, line: &str) {
    if ctx.json {
        eprintln!("vett: {line}");
    } else {
        out!("{line}");
    }
}

/// The outcome: what the daemon does about it, or (`--json`) all of it as one document.
fn finish(ctx: &Ctx, outcome: &str, done: Option<(&String, Restart)>, install: &Install) {
    if !ctx.json {
        if let Some((_, restart)) = &done {
            out!("{}", restart.line());
        }
        return;
    }
    let (to, restart) = match done {
        Some((to, r)) => (Some(to.clone()), Some(r.json())),
        None => (None, None),
    };
    output::print_json(&serde_json::json!({
        "outcome": outcome,
        "from": VERSION,
        "to": to,
        "install": install.describe(),
        "restart": restart,
    }));
}

fn confirm(question: &str) -> Result<(), ErrorBody> {
    if !std::io::stdin().is_terminal() {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "not asking without a terminal: nothing was changed",
        )
        .with_hint("pass --yes to update without asking"));
    }
    let yes = dialoguer::Confirm::new()
        .with_prompt(question)
        .default(true)
        .interact_opt()
        .ok()
        .flatten()
        .unwrap_or(false);
    if yes {
        Ok(())
    } else {
        Err(ErrorBody::new(ErrorCode::Refused, "nothing was changed"))
    }
}

/// One update at a time (the daemon may start one under `updates.auto = install`).
fn lock(dir: &Path) -> Result<vett_daemon::lock::InstanceLock, ErrorBody> {
    vett_daemon::lock::InstanceLock::acquire(&dir.join("update.lock")).map_err(|e| {
        ErrorBody::new(
            ErrorCode::Conflict,
            format!("another vett update is running: {e}"),
        )
    })
}

pub(crate) fn io_error(what: &str, path: &Path, e: &std::io::Error) -> ErrorBody {
    ErrorBody::internal(format!("{what} {}: {e}", path.display()))
}

/// The release notes of `tag` (through `gh`, when it is installed), then where to read them.
async fn show_notes(tag: &str) {
    let notes = async {
        let gh = which::which("gh").ok()?;
        let out = tokio::time::timeout(
            NOTES_TIMEOUT,
            Command::new(gh)
                .args(["release", "view", tag, "-R", RELEASE_REPO])
                .args(["--json", "body", "--jq", ".body"])
                .stdin(Stdio::null())
                .output(),
        )
        .await
        .ok()?
        .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
    }
    .await;
    eprintln!("Release notes of {tag}:");
    if let Some(notes) = notes {
        let lines: Vec<&str> = notes.lines().collect();
        for line in lines.iter().take(NOTES_LINES) {
            eprintln!("  {line}");
        }
        if lines.len() > NOTES_LINES {
            eprintln!("  …");
        }
    }
    eprintln!("  {}", notes_url(tag));
}

/// Runs `cmd`, failing with what it printed.
pub(crate) async fn run_cmd(mut cmd: Command, what: &str) -> Result<(), ErrorBody> {
    let out = cmd
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| missing(what, &e))?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let tail: Vec<&str> = stderr.lines().rev().take(15).collect();
    let tail: Vec<&str> = tail.into_iter().rev().collect();
    Err(ErrorBody::new(
        ErrorCode::Unavailable,
        format!("{what} failed ({}): {}", out.status, tail.join("\n")),
    )
    .with_hint("the installed vett was left as it was"))
}

fn missing(what: &str, e: &std::io::Error) -> ErrorBody {
    if e.kind() == std::io::ErrorKind::NotFound {
        ErrorBody::new(
            ErrorCode::DependencyMissing,
            format!("{what}: the program is not installed"),
        )
    } else {
        ErrorBody::internal(format!("{what}: {e}"))
    }
}

/// The release archive target of this machine (as cargo-dist names them).
fn release_target() -> Option<&'static str> {
    match (std::env::consts::ARCH, std::env::consts::OS) {
        ("x86_64", "linux") => Some("x86_64-unknown-linux-musl"),
        ("aarch64", "linux") => Some("aarch64-unknown-linux-musl"),
        ("x86_64", "macos") => Some("x86_64-apple-darwin"),
        ("aarch64", "macos") => Some("aarch64-apple-darwin"),
        _ => None,
    }
}

async fn download(url: &str, to: &Path) -> Result<(), ErrorBody> {
    let mut cmd = Command::new("curl");
    cmd.args([
        "--proto",
        "=https",
        "--tlsv1.2",
        "-fsSL",
        "--retry",
        "2",
        "-o",
    ])
    .arg(to)
    .arg(url);
    run_cmd(cmd, &format!("downloading {url}")).await
}

/// Checks that the binary at `path` runs and reports `version`.
async fn verify_binary(path: &Path, version: &str) -> Result<(), ErrorBody> {
    let out = Command::new(path)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| ErrorBody::internal(format!("cannot run {}: {e}", path.display())))?;
    let printed = String::from_utf8_lossy(&out.stdout);
    if out.status.success() && printed.split_whitespace().any(|w| w == version) {
        return Ok(());
    }
    Err(ErrorBody::internal(format!(
        "the new binary {} reports `{}`, not vett {version}; the installed vett was left as it was",
        path.display(),
        printed.trim()
    )))
}

/// The file named `vett` under `dir` (an unpacked archive), at most a few levels down.
fn find_binary(dir: &Path, depth: usize) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        let kind = entry.file_type().ok()?;
        if kind.is_file() && entry.file_name() == "vett" {
            return Some(path);
        }
        if kind.is_dir()
            && depth > 0
            && let Some(found) = find_binary(&path, depth - 1)
        {
            return Some(found);
        }
    }
    None
}

/// Replaces the release binary `exe` with the archive of `tag` for this machine.
async fn release_update(tag: &str, exe: &Path, dir: &Path) -> Result<(), ErrorBody> {
    let target = release_target().ok_or_else(|| {
        ErrorBody::new(
            ErrorCode::Refused,
            format!(
                "vett publishes no release binary for {}-{}",
                std::env::consts::ARCH,
                std::env::consts::OS
            ),
        )
    })?;
    let version = tag.trim_start_matches('v');
    let work = tempfile::Builder::new()
        .prefix("download-")
        .tempdir_in(dir)
        .map_err(|e| io_error("cannot create a download directory in", dir, &e))?;
    let name = format!("vett-rs-{target}.tar.xz");
    let base = format!("https://github.com/{RELEASE_REPO}/releases/download/{tag}");
    let archive = work.path().join(&name);
    let sums = work.path().join(format!("{name}.sha256"));
    eprintln!("vett: downloading {base}/{name}");
    // A tag is pushed before its release files are uploaded (minutes later).
    let uploading = |e: ErrorBody| {
        e.with_hint(
            "a new release's files may still be uploading: try again in a few minutes; \
             the installed vett was left as it was",
        )
    };
    download(&format!("{base}/{name}"), &archive)
        .await
        .map_err(uploading)?;
    download(&format!("{base}/{name}.sha256"), &sums)
        .await
        .map_err(uploading)?;
    let want = std::fs::read_to_string(&sums)
        .ok()
        .as_deref()
        .and_then(swap::parse_sha256)
        .ok_or_else(|| ErrorBody::internal(format!("{name}.sha256 holds no checksum")))?;
    let got = swap::sha256_file(&archive).map_err(|e| io_error("cannot read", &archive, &e))?;
    if got != want {
        return Err(ErrorBody::new(
            ErrorCode::Invalid,
            format!("the checksum of {name} does not match: expected {want}, got {got}"),
        )
        .with_hint("the installed vett was left as it was; try again later"));
    }
    let unpacked = work.path().join("unpacked");
    std::fs::create_dir_all(&unpacked).map_err(|e| io_error("cannot create", &unpacked, &e))?;
    let mut tar = Command::new("tar");
    tar.arg("-xJf").arg(&archive).arg("-C").arg(&unpacked);
    run_cmd(tar, &format!("unpacking {name}")).await?;
    let new = find_binary(&unpacked, 3)
        .ok_or_else(|| ErrorBody::internal(format!("{name} holds no `vett` binary")))?;
    verify_binary(&new, version).await?;
    let kept = Kept::in_dir(dir);
    swap::install(&new, exe, VERSION, &kept).map_err(|e| {
        ErrorBody::internal(format!(
            "cannot replace {}: {e}; the installed vett was left as it was",
            exe.display()
        ))
    })?;
    install_packages(new.parent().unwrap_or(&unpacked), exe, &kept);
    Ok(())
}

/// The package binaries that came with the new vett. vett itself is replaced already, so a
/// failure only warns.
fn install_packages(from: &Path, exe: &Path, kept: &Kept) {
    if let Err(e) = swap::install_packages(from, exe, kept) {
        eprintln!("vett: could not install the first-party packages beside it: {e}");
    }
}

fn git(repo: &Path) -> Command {
    let mut cmd = Command::new("git");
    for var in GIT_REPO_ENV {
        cmd.env_remove(var);
    }
    cmd.env("GIT_TERMINAL_PROMPT", "0").arg("-C").arg(repo);
    cmd
}

/// Removes the build worktree however the update ends.
struct Worktree<'a> {
    repo: &'a Path,
    path: PathBuf,
}

impl Drop for Worktree<'_> {
    fn drop(&mut self) {
        let _ = std::process::Command::new("git")
            .arg("-C")
            .arg(self.repo)
            .args(["worktree", "remove", "--force"])
            .arg(&self.path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Builds `tag` of the clone at `repo` in a worktree of its own and installs it. Returns
/// where the new binary is.
async fn source_update(
    tag: &str,
    repo: &Path,
    exe: &Path,
    cargo_root: Option<&Path>,
    dir: &Path,
) -> Result<PathBuf, ErrorBody> {
    let version = tag.trim_start_matches('v');
    eprintln!("vett: fetching tags in {}", repo.display());
    let mut fetch = git(repo);
    fetch.args(["fetch", "--tags", "--quiet"]);
    run_cmd(fetch, "git fetch --tags").await?;
    let mut verify = git(repo);
    verify.args(["rev-parse", "--verify", "--quiet"]);
    verify.arg(format!("refs/tags/{tag}^{{commit}}"));
    run_cmd(verify, &format!("finding the tag {tag}"))
        .await
        .map_err(|_| {
            ErrorBody::new(
                ErrorCode::NotFound,
                format!("{} has no tag {tag}", repo.display()),
            )
        })?;
    let path = dir.join(format!("src-{tag}"));
    let worktree = Worktree { repo, path };
    // A worktree left behind by an interrupted update.
    drop(Worktree {
        repo,
        path: worktree.path.clone(),
    });
    let mut prune = git(repo);
    prune.args(["worktree", "prune"]);
    run_cmd(prune, "git worktree prune").await?;
    let mut add = git(repo);
    add.args(["worktree", "add", "--detach", "--quiet"])
        .arg(&worktree.path)
        .arg(tag);
    run_cmd(add, &format!("checking out {tag}")).await?;

    let kept = Kept::in_dir(dir);
    if let Some(root) = cargo_root {
        eprintln!("vett: building and installing {tag} with cargo install (this takes a while)");
        let staged =
            swap::stage(exe, VERSION, &kept).map_err(|e| io_error("cannot keep", exe, &e))?;
        let mut cargo = Command::new("cargo");
        // cargo replaces the package binaries with vett's own.
        if let Err(e) = swap::keep_packages(exe, &kept) {
            eprintln!("vett: could not keep the replaced packages for --rollback: {e}");
        }
        cargo
            .args(["install", "--locked", "--force", "--path"])
            .arg(worktree.path.join("crates/vett-cli"))
            .arg("--root")
            .arg(root)
            .env("CARGO_TARGET_DIR", dir.join("target"));
        run_cmd(cargo, &format!("cargo install of {tag}")).await?;
        // Replaced: what it replaced becomes the rollback point. A failed install never
        // gets here, so the previous rollback point stays.
        staged.commit_or_warn(&kept);
        let installed = root.join("bin/vett");
        verify_binary(&installed, version).await?;
        return Ok(installed);
    }
    eprintln!("vett: building {tag} (this takes a while)");
    let mut cargo = Command::new("cargo");
    cargo
        .args(["build", "--release", "--locked", "-p", "vett-rs"])
        .current_dir(&worktree.path)
        .env("CARGO_TARGET_DIR", dir.join("target"));
    run_cmd(cargo, &format!("building {tag}")).await?;
    let new = dir.join("target/release/vett");
    verify_binary(&new, version).await?;
    swap::install(&new, exe, VERSION, &kept).map_err(|e| {
        ErrorBody::internal(format!(
            "cannot replace {}: {e}; the installed vett was left as it was",
            exe.display()
        ))
    })?;
    install_packages(new.parent().unwrap_or(dir), exe, &kept);
    Ok(exe.to_path_buf())
}

/// What the daemon does about the new binary.
enum Restart {
    Now,
    /// The installed vett is older than the daemon, which keeps running.
    Manual,
    Waiting(String),
    NotRunning,
    Unknown(String),
}

impl Restart {
    fn line(&self) -> String {
        match self {
            Self::Now => "the daemon restarts on it now".to_string(),
            Self::Manual => "the daemon keeps running the newer vett: an older one may not open \
                             its database; `vett daemon restart` switches if it can"
                .to_string(),
            Self::Waiting(what) => {
                format!("the daemon restarts on it once idle (waiting for {what})")
            }
            Self::NotRunning => {
                "the daemon is not running; the next vett command starts the new one".to_string()
            }
            Self::Unknown(e) => format!(
                "could not tell the daemon ({e}); `vett daemon restart` restarts it on the new vett"
            ),
        }
    }

    fn json(&self) -> serde_json::Value {
        match self {
            Self::Now => serde_json::json!({"state": "now"}),
            Self::Manual => serde_json::json!({"state": "manual"}),
            Self::Waiting(w) => serde_json::json!({"state": "waiting", "waiting_for": w}),
            Self::NotRunning => serde_json::json!({"state": "not_running"}),
            Self::Unknown(e) => serde_json::json!({"state": "unknown", "error": e}),
        }
    }
}

/// Tells the daemon (never starting one: this process is the old binary).
async fn report(ctx: &Ctx, req: UpdateInstalledReq) -> Restart {
    match ctx
        .plain_client
        .post::<_, UpdateInstalledDto>(routes::UPDATE_INSTALLED, &req)
        .await
    {
        Ok(dto) if dto.manual => Restart::Manual,
        Ok(dto) if dto.restarting_now => Restart::Now,
        Ok(dto) => Restart::Waiting(dto.waiting_for),
        Err(ClientError::DaemonUnavailable { .. }) => Restart::NotRunning,
        Err(e) => Restart::Unknown(e.body().message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_normalised() {
        assert_eq!(parse_tag("0.4.1").unwrap().0, "v0.4.1");
        assert_eq!(parse_tag("v0.5.0-rc.1").unwrap().0, "v0.5.0-rc.1");
        assert_eq!(parse_tag("main").unwrap_err().code, ErrorCode::Usage);
    }

    #[test]
    fn this_machine_has_a_release_target() {
        if cfg!(all(
            any(target_os = "linux", target_os = "macos"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )) {
            assert!(release_target().is_some());
        }
    }

    #[test]
    fn the_binary_is_found_in_the_unpacked_archive() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("vett-rs-x86_64-unknown-linux-musl");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("README.md"), "").unwrap();
        std::fs::write(nested.join("vett"), "").unwrap();
        assert_eq!(find_binary(dir.path(), 3), Some(nested.join("vett")));
        assert_eq!(find_binary(&nested.join("missing"), 3), None);
    }
}
