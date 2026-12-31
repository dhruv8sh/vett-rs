//! The user's apps (`apps.*` settings) as this process runs them: commands split into words,
//! never through a shell. The settings come from the daemon; when it cannot answer, each app
//! falls back to its system default.

use std::path::Path;
use std::process::{Command as Process, Stdio};

use vett_api::{ErrorBody, SettingDto, SettingsDto};

use crate::ctx::Ctx;

/// The settings of `project` (a name, id, root or `owner/name`), or the global ones.
pub async fn settings(ctx: &Ctx, project: Option<&str>) -> Option<SettingsDto> {
    ctx.client.settings(project).await.ok()
}

/// A text setting, `None` when unset or unavailable.
pub fn text(settings: Option<&SettingsDto>, key: &str) -> Option<String> {
    settings
        .and_then(|s| s.get(key))
        .and_then(|s| s.as_text())
        .map(str::to_string)
}

/// A flag, `default` when unavailable.
pub fn flag(settings: Option<&SettingsDto>, key: &str, default: bool) -> bool {
    settings
        .and_then(|s| s.get(key))
        .and_then(SettingDto::as_bool)
        .unwrap_or(default)
}

/// The shell for a terminal: `apps.shell`, else `$SHELL`, else the account's.
pub fn shell(settings: Option<&SettingsDto>) -> Result<Vec<std::ffi::OsString>, ErrorBody> {
    vett_launch::apps::shell_here(text(settings, "apps.shell").as_deref())
        .map_err(|e| ErrorBody::new(vett_api::ErrorCode::Invalid, e))
}

/// The editor command: `apps.editor`, else `$VISUAL`, `$EDITOR`, `vi`.
pub fn editor(settings: Option<&SettingsDto>) -> String {
    vett_launch::apps::editor_here(text(settings, "apps.editor").as_deref())
}

/// Whether an editor was chosen (the setting, `$VISUAL` or `$EDITOR`), not just `vi`.
pub fn editor_chosen(settings: Option<&SettingsDto>) -> bool {
    text(settings, "apps.editor").is_some()
        || ["VISUAL", "EDITOR"]
            .iter()
            .filter_map(|v| std::env::var(v).ok())
            .any(|v| !v.trim().is_empty())
}

/// Runs `editor` on `path` and waits.
pub fn run_editor(editor: &str, path: &Path) -> Result<(), ErrorBody> {
    let hint = "set apps.editor (`vett config set apps.editor \"code -w\"`), $VISUAL or $EDITOR";
    let argv = vett_launch::apps::editor_argv(editor, path)
        .map_err(|e| ErrorBody::internal(e).with_hint(hint))?;
    let status = Process::new(&argv[0])
        .args(&argv[1..])
        .status()
        .map_err(|e| {
            ErrorBody::internal(format!("cannot run the editor `{editor}`: {e}")).with_hint(hint)
        })?;
    if status.success() {
        Ok(())
    } else {
        Err(ErrorBody::internal(format!(
            "the editor `{editor}` failed ({status}); nothing was saved"
        ))
        .with_hint(hint))
    }
}

/// Opens `url` with `apps.browser` (the system opener when unset), detached and quiet.
pub fn open_url(settings: Option<&SettingsDto>, url: &str) -> Result<(), String> {
    let argv = vett_launch::apps::browser_argv(text(settings, "apps.browser").as_deref(), url)?;
    Process::new(&argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|e| format!("cannot open {url}: {e}"))
}
