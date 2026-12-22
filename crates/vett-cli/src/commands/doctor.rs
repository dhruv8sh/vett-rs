//! `vett doctor`: diagnoses the local installation, build channel (`release` / `main` /
//! `beta`), daemon state, desktop UI (`vett-gui`), config, and external tools, and can fix
//! missing pieces with `--fix`.

use std::io::IsTerminal;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde::Serialize;
use tokio::process::Command;
use vett_api::{ErrorBody, StatusDto, VERSION, routes};
use vett_paths::MAX_SOCKET_PATH;

use super::CmdResult;
use super::gui;
use super::update::detect::Install;
use crate::build_info::{BuildInfo, Channel};
use crate::cli::DoctorArgs;
use crate::ctx::Ctx;
use crate::output;
use crate::version::{self, StopOutcome, VersionAction, WarnReason};

const TOOL_CHECK_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorIssue {
    pub id: String,
    pub severity: Severity,
    pub message: String,
    pub fixable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolStatus {
    pub name: &'static str,
    pub required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub install_url: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct DaemonHealth {
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub matches_cli: bool,
    /// What to do about a mismatch: only a daemon to `Restart` may be stopped.
    #[serde(skip)]
    pub action: VersionAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GuiHealth {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub display_available: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PathsHealth {
    pub config_dir: String,
    pub data_dir: String,
    pub runtime_dir: String,
    pub socket_len: usize,
    pub max_socket_len: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConfigHealth {
    pub exists: bool,
    pub valid: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub remote_use_mise: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub build: BuildInfo,
    pub install: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_head: Option<String>,
    pub paths: PathsHealth,
    pub config: ConfigHealth,
    pub daemon: DaemonHealth,
    pub gui: GuiHealth,
    pub tools: Vec<ToolStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gh_authenticated: Option<bool>,
    pub issues: Vec<DoctorIssue>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fixes_applied: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fix_errors: Vec<String>,
}

pub async fn run(ctx: &Ctx, args: DoctorArgs) -> CmdResult {
    let interactive = is_interactive(ctx.json);
    let mut report = gather(ctx, interactive).await;

    if args.fix {
        if !interactive && !args.yes && report.issues.iter().any(|i| i.fixable) {
            // Nothing can be confirmed here, so nothing would be fixed.
            report.fix_errors.push(
                "cannot ask for confirmation (no terminal, or `--json`): rerun with `--yes` to apply fixes"
                    .into(),
            );
        } else {
            apply_fixes(ctx, &mut report, args.yes, interactive).await;
        }
        // Re-evaluate after fixes so the final report reflects current state.
        let fixes_applied = std::mem::take(&mut report.fixes_applied);
        let fix_errors = std::mem::take(&mut report.fix_errors);
        report = gather(ctx, interactive).await;
        report.fixes_applied = fixes_applied;
        report.fix_errors = fix_errors;
    }
    // Scripts and CI can tell a broken install apart without parsing the report.
    if !report.ok || !report.fix_errors.is_empty() {
        output::set_exit_code(1);
    }

    if ctx.json {
        output::print_json(&report);
        return Ok(());
    }

    print_human(&report, args.fix);
    Ok(())
}

/// `interactive`: whether fixes that need a terminal (`gh auth login`, package installs
/// through `sudo`) can run, which decides whether their issues are `fixable`.
async fn gather(ctx: &Ctx, interactive: bool) -> DoctorReport {
    let build = BuildInfo::current();
    let install = gui::detect_install();
    let repo_head = match &install {
        Install::Source { repo, .. } => gui::git_short_head(repo),
        _ => None,
    };

    let socket = ctx.paths.socket();
    let paths = PathsHealth {
        config_dir: ctx.paths.config_dir.display().to_string(),
        data_dir: ctx.paths.data_dir.display().to_string(),
        runtime_dir: ctx.paths.runtime_dir.display().to_string(),
        socket_len: socket.as_os_str().len(),
        max_socket_len: MAX_SOCKET_PATH,
    };

    let config = match vett_daemon::config::file(&ctx.paths) {
        Ok(path) => check_config(&path),
        // An invalid vett.ron: report it as the config's problem.
        Err(_) => check_config(&ctx.paths.root_config_file()),
    };
    let daemon = check_daemon(ctx).await;
    let gui_health = check_gui(&install);

    let tools = probe_tools(|name| which::which(name).ok().map(|p| p.display().to_string()));
    let gh_present = tools.iter().any(|t| t.name == "gh" && t.path.is_some());
    let gh_authenticated = if gh_present {
        Some(check_gh_auth().await)
    } else {
        None
    };

    let mut issues = collect_issues(
        &build,
        &install,
        repo_head.as_deref(),
        &paths,
        &config,
        &daemon,
        &gui_health,
        &tools,
        gh_authenticated,
        interactive,
    );
    issues.extend(package_issues(&ctx.paths.lua_dir()));
    let ok = !issues.iter().any(|i| i.severity == Severity::Error);

    DoctorReport {
        ok,
        build,
        install: install.describe(),
        repo_head,
        paths,
        config,
        daemon,
        gui: gui_health,
        tools,
        gh_authenticated,
        issues,
        fixes_applied: Vec::new(),
        fix_errors: Vec::new(),
    }
}

/// The user's package directory against this binary's first-party packages.
fn package_issues(dir: &Path) -> Vec<DoctorIssue> {
    let issue = |id: &str, severity, message: String, hint: &str| DoctorIssue {
        id: id.to_owned(),
        severity,
        message,
        fixable: false,
        hint: Some(hint.to_owned()),
    };
    let st = match vett_packages::status(dir) {
        Ok(st) => st,
        Err(e) => {
            return vec![issue(
                "packages.unreadable",
                Severity::Warning,
                format!("cannot read packages: {e}"),
                "check the directory's permissions",
            )];
        }
    };
    if !st.has_root {
        return vec![issue(
            "packages.no_root",
            Severity::Warning,
            format!(
                "no packages: {} has no init.luau, so no tabs load",
                dir.display()
            ),
            "run `vett lua sync`",
        )];
    }
    let mut out = Vec::new();
    let (kept, stale): (Vec<_>, Vec<_>) = st.pending.iter().partition(|a| {
        matches!(
            a,
            vett_packages::Action::KeptEdit(_) | vett_packages::Action::KeptRemoved(_)
        )
    });
    if !stale.is_empty() {
        out.push(issue(
            "packages.outdated",
            Severity::Warning,
            format!(
                "{} first-party package file(s) differ from this vett's (last synced by {})",
                stale.len(),
                st.synced_version.as_deref().unwrap_or("nothing")
            ),
            "run `vett lua sync`",
        ));
    }
    for k in kept {
        out.push(issue(
            "packages.edited",
            Severity::Info,
            k.to_string(),
            "your edit is kept; `vett lua sync --force <package>` replaces it",
        ));
    }
    for n in &st.not_listed {
        out.push(issue(
            "packages.not_listed",
            Severity::Info,
            format!("first-party package `{n}` is not in packages in init.luau"),
            "add it to `packages` to load it, or to `exclude` to silence this",
        ));
    }
    out
}

fn check_config(path: &Path) -> ConfigHealth {
    if !path.exists() {
        return ConfigHealth {
            exists: false,
            valid: true,
            error: None,
            remote_use_mise: false,
        };
    }
    match vett_daemon::config::Config::load(path) {
        Ok(cfg) => {
            let remote_use_mise = cfg.remote.values().any(|r| r.use_mise);
            let error = cfg.check_remotes().err().map(|e| e.to_string());
            ConfigHealth {
                exists: true,
                valid: error.is_none(),
                error,
                remote_use_mise,
            }
        }
        Err(e) => ConfigHealth {
            exists: true,
            valid: false,
            error: Some(e.to_string()),
            remote_use_mise: false,
        },
    }
}

async fn check_daemon(ctx: &Ctx) -> DaemonHealth {
    let startup_error = std::fs::read_to_string(ctx.paths.startup_error_file())
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    match ctx.plain_client.get::<StatusDto>(routes::STATUS).await {
        Ok(status) => {
            let same_build = vett_api::build::same_build(
                vett_api::build::fingerprint(),
                ctx.plain_client.daemon_build().as_deref(),
            );
            let matches_cli = status.version == VERSION && same_build;
            let busy = status.builds_running + status.builds_queued > 0;
            let action = version::decide(
                &ctx.plain_client.daemon_version(),
                VERSION,
                busy,
                same_build,
            );
            DaemonHealth {
                running: true,
                version: Some(status.version),
                matches_cli,
                action,
                startup_error,
            }
        }
        Err(_) => DaemonHealth {
            running: false,
            version: None,
            matches_cli: true,
            action: VersionAction::Nothing,
            startup_error,
        },
    }
}

fn check_gui(install: &Install) -> GuiHealth {
    let path = gui::find(install).map(|p| p.display().to_string());
    let display_available = has_display();
    GuiHealth {
        path,
        display_available,
    }
}

fn has_display() -> bool {
    if cfg!(target_os = "linux") {
        std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
    } else {
        true
    }
}

fn probe_tools(lookup: impl Fn(&str) -> Option<String>) -> Vec<ToolStatus> {
    const SPEC: [(&str, bool, &str); 5] = [
        ("git", true, "https://git-scm.com/downloads"),
        ("gh", false, "https://cli.github.com"),
        ("claude", false, "https://claude.com/claude-code"),
        ("codex", false, "https://github.com/openai/codex"),
        ("mise", false, "https://mise.jdx.dev"),
    ];
    SPEC.iter()
        .map(|&(name, required, install_url)| ToolStatus {
            name,
            required,
            path: lookup(name),
            install_url,
        })
        .collect()
}

async fn check_gh_auth() -> bool {
    let Ok(out) = tokio::time::timeout(
        TOOL_CHECK_TIMEOUT,
        Command::new("gh")
            .args(["auth", "status"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // A probe that times out (keyring or network prompt) must not outlive doctor.
            .kill_on_drop(true)
            .status(),
    )
    .await
    else {
        return false;
    };
    out.is_ok_and(|s| s.success())
}

#[allow(clippy::too_many_arguments)]
fn collect_issues(
    build: &BuildInfo,
    install: &Install,
    repo_head: Option<&str>,
    paths: &PathsHealth,
    config: &ConfigHealth,
    daemon: &DaemonHealth,
    gui_health: &GuiHealth,
    tools: &[ToolStatus],
    gh_authenticated: Option<bool>,
    interactive: bool,
) -> Vec<DoctorIssue> {
    let mut issues = Vec::new();
    collect_build_issues(&mut issues, build, install, repo_head);
    collect_runtime_issues(
        &mut issues,
        build,
        install,
        paths,
        config,
        daemon,
        gui_health,
    );
    collect_tool_issues(&mut issues, config, tools, gh_authenticated, interactive);
    issues
}

fn collect_build_issues(
    issues: &mut Vec<DoctorIssue>,
    build: &BuildInfo,
    install: &Install,
    repo_head: Option<&str>,
) {
    if build.channel == Channel::Beta {
        let mut msg = format!("running a beta build ({})", build.summary());
        if build.dirty {
            msg.push_str(" with uncommitted changes");
        }
        issues.push(DoctorIssue {
            id: "build.channel".to_string(),
            severity: Severity::Info,
            message: msg,
            fixable: false,
            hint: Some("run `vett update` or checkout a release tag for stable releases".into()),
        });
    } else if build.channel == Channel::Main {
        issues.push(DoctorIssue {
            id: "build.channel".to_string(),
            severity: Severity::Info,
            message: format!("running from `main` branch ({})", build.summary()),
            fixable: false,
            hint: None,
        });
    }

    if let (Install::Source { repo, .. }, Some(built), Some(head)) =
        (install, build.sha.as_deref(), repo_head)
        && built != head
    {
        issues.push(DoctorIssue {
            id: "build.source_drift".to_string(),
            severity: Severity::Info,
            message: format!(
                "installed CLI was built at {built}, but {} is now at {head}",
                repo.display()
            ),
            fixable: false,
            hint: Some("rebuild with `cargo install-cli` or `cargo build`".into()),
        });
    }
}

fn collect_runtime_issues(
    issues: &mut Vec<DoctorIssue>,
    build: &BuildInfo,
    install: &Install,
    paths: &PathsHealth,
    config: &ConfigHealth,
    daemon: &DaemonHealth,
    gui_health: &GuiHealth,
) {
    if !config.valid {
        issues.push(DoctorIssue {
            id: "config.invalid".to_string(),
            severity: Severity::Error,
            message: format!(
                "config error: {}",
                config.error.as_deref().unwrap_or("invalid config file")
            ),
            fixable: false,
            hint: Some(format!("fix {}", paths.config_dir)),
        });
    }

    if paths.socket_len > paths.max_socket_len {
        issues.push(DoctorIssue {
            id: "paths.socket_len".to_string(),
            severity: Severity::Error,
            message: format!(
                "socket path is {} bytes (limit {})",
                paths.socket_len, paths.max_socket_len
            ),
            fixable: false,
            hint: Some("set VETT_RUNTIME_DIR to a shorter directory".into()),
        });
    }

    if let Some(err) = &daemon.startup_error {
        issues.push(DoctorIssue {
            id: "daemon.startup_error".to_string(),
            severity: Severity::Warning,
            message: format!("last daemon startup reported an error: {err}"),
            fixable: false,
            hint: Some("run `vett daemon logs` for details".into()),
        });
    }

    if daemon.running && !daemon.matches_cli {
        issues.push(DoctorIssue {
            id: "daemon.mismatch".to_string(),
            severity: Severity::Warning,
            message: format!(
                "running daemon ({}) does not match this CLI ({VERSION})",
                daemon.version.as_deref().unwrap_or("unknown")
            ),
            fixable: daemon.action == VersionAction::Restart,
            hint: Some(mismatch_hint(daemon.action).into()),
        });
    }

    if gui_health.path.is_none() {
        let fixable = gui::can_fix_missing_gui(install, build);
        issues.push(DoctorIssue {
            id: "gui.missing".to_string(),
            severity: Severity::Warning,
            message: "vett-gui is not installed".to_string(),
            fixable,
            hint: Some(gui::install_hint(install, build)),
        });
    } else if !gui_health.display_available {
        issues.push(DoctorIssue {
            id: "gui.no_display".to_string(),
            severity: Severity::Info,
            message: "no DISPLAY or WAYLAND_DISPLAY set; `vett gui` requires a graphical session"
                .to_string(),
            fixable: false,
            hint: Some("use `vett tui` over SSH/headless sessions".into()),
        });
    }
}

fn mismatch_hint(action: VersionAction) -> &'static str {
    match action {
        // An older vett must not stop a daemon whose database it cannot read.
        VersionAction::Warn(WarnReason::Newer) => {
            "this vett is older than the daemon; upgrade it with `vett update`"
        }
        VersionAction::Warn(WarnReason::Unparsable) => {
            "cannot tell which of the two is newer; use the vett that started the daemon"
        }
        VersionAction::Warn(WarnReason::Busy | WarnReason::DifferentBuild) => {
            "builds are queued or running; run `vett doctor --fix` once they finish"
        }
        VersionAction::Restart | VersionAction::Nothing => {
            "run `vett daemon restart` or `vett doctor --fix`"
        }
    }
}

fn collect_tool_issues(
    issues: &mut Vec<DoctorIssue>,
    config: &ConfigHealth,
    tools: &[ToolStatus],
    gh_authenticated: Option<bool>,
    interactive: bool,
) {
    for tool in tools {
        if tool.path.is_some() {
            continue;
        }
        let (severity, msg) = if tool.required {
            (
                Severity::Error,
                format!("required tool `{}` is not installed", tool.name),
            )
        } else if tool.name == "gh" {
            (
                Severity::Warning,
                "`gh` is not installed (required for GitHub PRs, issues, and reviews)".to_string(),
            )
        } else if tool.name == "mise" && config.remote_use_mise {
            (
                Severity::Info,
                "`mise` is not installed locally (configured for remote SSH builds via `use_mise = true`)"
                    .to_string(),
            )
        } else {
            continue;
        };
        issues.push(DoctorIssue {
            id: format!("tool.{}", tool.name),
            severity,
            message: msg,
            // `apply_fixes` installs only these, and only from a terminal (`sudo` may prompt).
            fixable: interactive && installs_tool(tool) && package_install_cmd(tool.name).is_some(),
            hint: package_install_cmd(tool.name)
                .map(|(prog, args)| {
                    format!(
                        "run `{prog} {}` or see {}",
                        args.join(" "),
                        tool.install_url
                    )
                })
                .or_else(|| Some(format!("install from {}", tool.install_url))),
        });
    }

    if gh_authenticated == Some(false) {
        issues.push(DoctorIssue {
            id: "gh.auth".to_string(),
            severity: Severity::Warning,
            message: "`gh` is not authenticated".to_string(),
            // `gh auth login` is interactive.
            fixable: interactive,
            hint: Some(if interactive {
                "run `gh auth login` or `vett doctor --fix`".into()
            } else {
                "run `gh auth login` in a terminal".into()
            }),
        });
    }
}

async fn apply_fixes(ctx: &Ctx, report: &mut DoctorReport, yes: bool, interactive: bool) {
    let install = gui::detect_install();

    if report.daemon.action == VersionAction::Restart
        && confirm_fix("Restart the mismatched daemon now?", yes, interactive)
        // Another daemon may have started while the prompt was open.
        && check_daemon(ctx).await.action == VersionAction::Restart
    {
        match version::stop_idle(ctx, &ctx.plain_client).await {
            StopOutcome::Stopped => report
                .fixes_applied
                .push("stopped mismatched daemon (next command starts matching build)".into()),
            StopOutcome::StillRunning => report.fix_errors.push(
                "asked the daemon to stop, but it is still running; stop it with `vett daemon stop`"
                    .into(),
            ),
            StopOutcome::Busy => report
                .fix_errors
                .push("daemon is busy; restart later with `vett daemon restart`".into()),
            StopOutcome::CannotReplace(e) => report.fix_errors.push(format!(
                "left the daemon running: this vett could not start one: {}",
                e.message
            )),
            StopOutcome::Failed(e) => report
                .fix_errors
                .push(format!("cannot stop the daemon: {}", e.message)),
        }
    }

    if report.gui.path.is_none()
        && report
            .issues
            .iter()
            .any(|i| i.id == "gui.missing" && i.fixable)
        && confirm_fix("Install `vett-gui` now?", yes, interactive)
    {
        match gui::install_gui(ctx.json, &install, &report.build).await {
            Ok(installed) => {
                report
                    .fixes_applied
                    .push(format!("installed vett-gui to {}", installed.display()));
            }
            Err(e) => {
                report.fix_errors.push(format!("vett-gui: {}", e.message));
            }
        }
    }

    if interactive {
        for tool in &report.tools {
            if tool.path.is_some() || !installs_tool(tool) {
                continue;
            }
            let Some((prog, args)) = package_install_cmd(tool.name) else {
                continue;
            };
            let display = format!("{prog} {}", args.join(" "));
            if confirm_fix(
                &format!("Install `{}` using `{display}`?", tool.name),
                yes,
                interactive,
            ) {
                match run_fix_cmd(ctx.json, prog, &args, &display).await {
                    Ok(()) => report
                        .fixes_applied
                        .push(format!("installed {}", tool.name)),
                    Err(e) => report
                        .fix_errors
                        .push(format!("{}: {}", tool.name, e.message)),
                }
            }
        }

        if report.gh_authenticated == Some(false)
            && confirm_fix(
                "Authenticate GitHub CLI with `gh auth login` now?",
                yes,
                interactive,
            )
        {
            match Command::new("gh").args(["auth", "login"]).status().await {
                Ok(status) if status.success() => {
                    report
                        .fixes_applied
                        .push("authenticated `gh` CLI".to_string());
                }
                Ok(status) => {
                    report
                        .fix_errors
                        .push(format!("`gh auth login` exited with {status}"));
                }
                Err(e) => {
                    report
                        .fix_errors
                        .push(format!("cannot start `gh auth login`: {e}"));
                }
            }
        }
    }
}

/// The missing tools `--fix` installs: required ones and `gh`.
fn installs_tool(tool: &ToolStatus) -> bool {
    tool.required || tool.name == "gh"
}

fn confirm_fix(prompt: &str, yes: bool, interactive: bool) -> bool {
    if yes {
        return true;
    }
    if !interactive {
        return false;
    }
    dialoguer::Confirm::new()
        .with_prompt(prompt)
        .default(true)
        .interact_opt()
        .ok()
        .flatten()
        .unwrap_or(false)
}

fn is_interactive(json: bool) -> bool {
    !json
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && std::io::stderr().is_terminal()
}

fn package_install_cmd(tool: &'static str) -> Option<(&'static str, Vec<&'static str>)> {
    if which::which("brew").is_ok() {
        return Some(("brew", vec!["install", tool]));
    }
    if which::which("pacman").is_ok() {
        let pkg = match tool {
            "gh" => "github-cli",
            other => other,
        };
        return Some(("sudo", vec!["pacman", "-S", "--needed", pkg]));
    }
    if which::which("apt-get").is_ok() && matches!(tool, "git" | "gh") {
        return Some(("sudo", vec!["apt-get", "install", "-y", tool]));
    }
    if which::which("dnf").is_ok() && matches!(tool, "git" | "gh") {
        return Some(("sudo", vec!["dnf", "install", "-y", tool]));
    }
    None
}

async fn run_fix_cmd(
    json: bool,
    program: &str,
    args: &[&str],
    display: &str,
) -> Result<(), ErrorBody> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    if !json {
        eprintln!("vett: running `{display}`...");
        let status = cmd
            .status()
            .await
            .map_err(|e| ErrorBody::internal(format!("cannot run `{display}`: {e}")))?;
        if status.success() {
            return Ok(());
        }
        return Err(ErrorBody::internal(format!(
            "`{display}` exited with {status}"
        )));
    }
    super::update::run_cmd(cmd, display).await
}

fn print_human(r: &DoctorReport, fixed: bool) {
    output::emit_raw(&render_human(r, fixed, crate::style::color()));
}

fn render_human(r: &DoctorReport, fixed: bool, color: bool) -> String {
    use std::fmt::Write as _;

    use comfy_table::Color;

    use crate::style::{bold, paint};

    let ok = paint("✓", Color::Green, color);
    let warn = paint("!", Color::Yellow, color);
    let err = paint("✗", Color::Red, color);
    let dim = paint("-", Color::DarkGrey, color);

    let mut s = String::new();
    let _ = writeln!(s, "{}", bold("Build & Channel", color));
    let _ = writeln!(s, "  {ok} vett       {}", r.build.summary());
    let _ = writeln!(s, "  {ok} install    {}", r.install);
    // Shown exactly when `collect_build_issues` reports drift (both SHAs known and different).
    if let Some(head) = &r.repo_head
        && r.issues.iter().any(|i| i.id == "build.source_drift")
    {
        let _ = writeln!(
            s,
            "  {warn} checkout   repo HEAD is {head} (differs from built binary)"
        );
    }

    let _ = writeln!(s);
    let _ = writeln!(s, "{}", bold("Daemon & Paths", color));
    if r.daemon.running {
        let v = r.daemon.version.as_deref().unwrap_or("unknown");
        if r.daemon.matches_cli {
            let _ = writeln!(s, "  {ok} daemon     running (vett {v})");
        } else {
            let _ = writeln!(
                s,
                "  {warn} daemon     running (vett {v}; differs from CLI {})",
                r.build.version
            );
        }
    } else {
        let _ = writeln!(s, "  {dim} daemon     not running (starts on next command)");
    }
    if r.config.valid {
        let state = if r.config.exists {
            "valid"
        } else {
            "default (no config file)"
        };
        let _ = writeln!(s, "  {ok} config     {state}");
    } else {
        let _ = writeln!(
            s,
            "  {err} config     {}",
            r.config.error.as_deref().unwrap_or("invalid")
        );
    }
    let sock_mark = if r.paths.socket_len <= r.paths.max_socket_len {
        &ok
    } else {
        &err
    };
    let _ = writeln!(
        s,
        "  {sock_mark} socket     {} / {} bytes",
        r.paths.socket_len, r.paths.max_socket_len
    );

    let _ = writeln!(s);
    let _ = writeln!(s, "{}", bold("Desktop UI", color));
    if let Some(path) = &r.gui.path {
        let _ = writeln!(s, "  {ok} vett-gui   {path}");
        if !r.gui.display_available {
            let _ = writeln!(
                s,
                "  {warn} display    no DISPLAY/WAYLAND_DISPLAY (GUI needs a graphical session)"
            );
        }
    } else {
        let _ = writeln!(s, "  {warn} vett-gui   not installed");
    }

    let _ = writeln!(s);
    render_tools(&mut s, r, color, &ok, &warn, &err, &dim);
    render_fixes_and_summary(&mut s, r, fixed, color, &ok, &warn, &err, &dim);
    s
}

fn render_tools(
    s: &mut String,
    r: &DoctorReport,
    color: bool,
    ok: &str,
    warn: &str,
    err: &str,
    dim: &str,
) {
    use std::fmt::Write as _;

    let _ = writeln!(s, "{}", crate::style::bold("Tools", color));
    for t in &r.tools {
        match &t.path {
            Some(p) => {
                let _ = writeln!(s, "  {ok} {:<10} {p}", t.name);
            }
            None if t.required => {
                let _ = writeln!(s, "  {err} {:<10} missing (required)", t.name);
            }
            None => {
                let _ = writeln!(s, "  {dim} {:<10} missing (optional)", t.name);
            }
        }
    }
    if let Some(authed) = r.gh_authenticated {
        if authed {
            let _ = writeln!(s, "  {ok} {:<10} authenticated", "gh auth");
        } else {
            let _ = writeln!(
                s,
                "  {warn} {:<10} not authenticated (`gh auth login`)",
                "gh auth"
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_fixes_and_summary(
    s: &mut String,
    r: &DoctorReport,
    fixed: bool,
    color: bool,
    ok: &str,
    warn: &str,
    err: &str,
    dim: &str,
) {
    use std::fmt::Write as _;

    use comfy_table::Color;

    use crate::style::{bold, paint};

    if !r.fixes_applied.is_empty() {
        let _ = writeln!(s);
        let _ = writeln!(s, "{}", bold("Applied fixes", color));
        for fix in &r.fixes_applied {
            let _ = writeln!(s, "  {ok} {fix}");
        }
    }
    if !r.fix_errors.is_empty() {
        let _ = writeln!(s);
        let _ = writeln!(s, "{}", bold("Fix errors", color));
        for e in &r.fix_errors {
            let _ = writeln!(s, "  {err} {e}");
        }
    }

    let actionable: Vec<&DoctorIssue> = r
        .issues
        .iter()
        .filter(|i| i.severity != Severity::Info)
        .collect();
    let _ = writeln!(s);
    if actionable.is_empty() {
        let _ = writeln!(
            s,
            "{}",
            paint("Doctor summary: no issues found.", Color::Green, color)
        );
    } else {
        let _ = writeln!(s, "Doctor summary: {} issue(s) found:", actionable.len());
        for issue in &actionable {
            let mark = match issue.severity {
                Severity::Error => err,
                Severity::Warning => warn,
                Severity::Info => dim,
            };
            let _ = writeln!(s, "  {mark} {}", issue.message);
            if let Some(hint) = &issue.hint {
                let _ = writeln!(s, "    hint: {hint}");
            }
        }
        if !fixed && actionable.iter().any(|i| i.fixable) {
            let _ = writeln!(s, "Run `vett doctor --fix` to resolve fixable items.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_paths() -> PathsHealth {
        PathsHealth {
            config_dir: "/tmp/c".into(),
            data_dir: "/tmp/d".into(),
            runtime_dir: "/tmp/r".into(),
            socket_len: 20,
            max_socket_len: 100,
        }
    }

    #[test]
    fn beta_build_and_missing_gui_surface_expected_issues() {
        let build = BuildInfo::from_parts(
            "0.4.0",
            None,
            Some("feat/doctor".into()),
            Some("abc123".into()),
            false,
        );
        let install = Install::Release {
            exe: "/home/u/.local/bin/vett".into(),
        };
        let config = ConfigHealth {
            exists: false,
            valid: true,
            error: None,
            remote_use_mise: false,
        };
        let daemon = DaemonHealth {
            running: false,
            version: None,
            matches_cli: true,
            action: VersionAction::Nothing,
            startup_error: None,
        };
        let gui = GuiHealth {
            path: None,
            display_available: true,
        };
        let tools = probe_tools(|name| (name == "git").then(|| "/usr/bin/git".into()));
        let issues = collect_issues(
            &build,
            &install,
            None,
            &base_paths(),
            &config,
            &daemon,
            &gui,
            &tools,
            None,
            true,
        );
        assert!(
            issues
                .iter()
                .any(|i| i.id == "build.channel" && i.severity == Severity::Info)
        );
        let gui_issue = issues.iter().find(|i| i.id == "gui.missing").unwrap();
        assert!(
            !gui_issue.fixable,
            "beta release build should not auto-download release gui"
        );
        assert!(
            issues
                .iter()
                .any(|i| i.id == "tool.gh" && i.severity == Severity::Warning)
        );
        assert!(!issues.iter().any(|i| i.id == "tool.mise"));
    }

    #[test]
    fn release_build_marks_missing_gui_fixable_and_missing_git_error() {
        let build = BuildInfo::from_parts(
            "0.4.0",
            Some("v0.4.0".into()),
            None,
            Some("abc123".into()),
            false,
        );
        let install = Install::Release {
            exe: "/home/u/.local/bin/vett".into(),
        };
        let config = ConfigHealth {
            exists: true,
            valid: true,
            error: None,
            remote_use_mise: true,
        };
        let daemon = DaemonHealth {
            running: true,
            version: Some("0.3.9".into()),
            matches_cli: false,
            action: VersionAction::Restart,
            startup_error: None,
        };
        let gui = GuiHealth {
            path: None,
            display_available: true,
        };
        let tools = probe_tools(|_| None);
        let issues = collect_issues(
            &build,
            &install,
            None,
            &base_paths(),
            &config,
            &daemon,
            &gui,
            &tools,
            None,
            true,
        );
        assert!(issues.iter().any(|i| i.id == "gui.missing" && i.fixable));
        assert!(
            issues
                .iter()
                .any(|i| i.id == "daemon.mismatch" && i.fixable)
        );
        assert!(
            issues
                .iter()
                .any(|i| i.id == "tool.git" && i.severity == Severity::Error)
        );
        assert!(
            issues
                .iter()
                .any(|i| i.id == "tool.mise" && i.severity == Severity::Info)
        );
    }

    #[test]
    fn terminal_only_fixes_are_fixable_only_in_a_terminal() {
        let config = ConfigHealth {
            exists: true,
            valid: true,
            error: None,
            remote_use_mise: true,
        };
        // Pretend every package manager command exists, so only the rule decides.
        let tools = probe_tools(|_| None);
        let fixable = |interactive: bool| {
            let mut issues = Vec::new();
            collect_tool_issues(&mut issues, &config, &tools, Some(false), interactive);
            issues
                .into_iter()
                .map(|i| (i.id, i.fixable, i.hint))
                .collect::<Vec<_>>()
        };

        for (id, fixable, hint) in fixable(false) {
            assert!(!fixable, "{id} is fixable without a terminal");
            if id == "gh.auth" {
                assert_eq!(hint.as_deref(), Some("run `gh auth login` in a terminal"));
            }
        }
        let interactive = fixable(true);
        assert!(interactive.iter().any(|(id, f, _)| id == "gh.auth" && *f));
        // `--fix` never installs `mise`, so it is never offered as fixable.
        assert!(
            interactive
                .iter()
                .any(|(id, f, _)| id == "tool.mise" && !*f)
        );
        if package_install_cmd("git").is_some() {
            assert!(interactive.iter().any(|(id, f, _)| id == "tool.git" && *f));
        }
    }

    #[test]
    fn checkout_line_appears_only_with_a_source_drift_issue() {
        let build = BuildInfo::from_parts("0.4.1", None, Some("main".into()), None, false);
        let install = Install::Source {
            repo: "/src/vett-rs".into(),
            exe: "/src/vett-rs/target/debug/vett".into(),
            cargo_root: None,
        };
        let mut report = report_with(build, Some("abc123".into()));
        // Built without git: no SHA to compare, so no drift issue and no drift line.
        let mut issues = Vec::new();
        collect_build_issues(&mut issues, &report.build, &install, Some("abc123"));
        assert!(!issues.iter().any(|i| i.id == "build.source_drift"));
        report.issues = issues;
        assert!(!render_human(&report, false, false).contains("differs from built binary"));

        report.build = BuildInfo::from_parts(
            "0.4.1",
            None,
            Some("main".into()),
            Some("def456".into()),
            false,
        );
        let mut issues = Vec::new();
        collect_build_issues(&mut issues, &report.build, &install, Some("abc123"));
        assert!(issues.iter().any(|i| i.id == "build.source_drift"));
        report.issues = issues;
        assert!(
            render_human(&report, false, false)
                .contains("repo HEAD is abc123 (differs from built binary)")
        );
    }

    fn report_with(build: BuildInfo, repo_head: Option<String>) -> DoctorReport {
        DoctorReport {
            ok: true,
            build,
            install: "source checkout".into(),
            repo_head,
            paths: base_paths(),
            config: ConfigHealth {
                exists: false,
                valid: true,
                error: None,
                remote_use_mise: false,
            },
            daemon: DaemonHealth {
                running: false,
                version: None,
                matches_cli: true,
                action: VersionAction::Nothing,
                startup_error: None,
            },
            gui: GuiHealth {
                path: None,
                display_available: true,
            },
            tools: Vec::new(),
            gh_authenticated: None,
            issues: Vec::new(),
            fixes_applied: Vec::new(),
            fix_errors: Vec::new(),
        }
    }

    #[test]
    fn render_human_paints_only_when_color_is_enabled() {
        let report = DoctorReport {
            ok: true,
            build: BuildInfo::from_parts("0.4.0", Some("v0.4.0".into()), None, None, false),
            install: "release binary (/usr/local/bin/vett)".into(),
            repo_head: None,
            paths: base_paths(),
            config: ConfigHealth {
                exists: false,
                valid: true,
                error: None,
                remote_use_mise: false,
            },
            daemon: DaemonHealth {
                running: false,
                version: None,
                matches_cli: true,
                action: VersionAction::Nothing,
                startup_error: None,
            },
            gui: GuiHealth {
                path: Some("/usr/local/bin/vett-gui".into()),
                display_available: true,
            },
            tools: probe_tools(|_| Some("/usr/bin/tool".into())),
            gh_authenticated: Some(true),
            issues: Vec::new(),
            fixes_applied: Vec::new(),
            fix_errors: Vec::new(),
        };
        let plain = render_human(&report, false, false);
        let colored = render_human(&report, false, true);
        assert!(!plain.contains('\u{1b}'));
        assert!(colored.contains("\u{1b}[32m✓\u{1b}[0m"));
        assert!(colored.contains("\u{1b}[1mTools\u{1b}[0m"));
    }
}
