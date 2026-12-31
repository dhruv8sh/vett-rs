//! The user's apps (the `apps.*` settings): an editor, a browser and a terminal. A setting is
//! a command split into words like a shell would (quotes, backslashes) but never run by a
//! shell; the file or URL is one more word. Unset, each falls back to its system default,
//! resolved here from this process's environment.

use std::ffi::OsString;
use std::path::Path;

/// Words of `command` (`None` for an empty or badly quoted command).
fn words(command: &str) -> Option<Vec<String>> {
    shlex::split(command).filter(|w| !w.is_empty())
}

fn non_empty(v: Option<&str>) -> Option<&str> {
    v.map(str::trim).filter(|s| !s.is_empty())
}

/// The editor command: the setting, else `$VISUAL`, else `$EDITOR`, else `vi`.
pub fn editor_command(setting: Option<&str>, visual: Option<&str>, editor: Option<&str>) -> String {
    non_empty(setting)
        .or(non_empty(visual))
        .or(non_empty(editor))
        .unwrap_or("vi")
        .to_string()
}

/// [`editor_command`] with this process's `$VISUAL` and `$EDITOR`.
pub fn editor_here(setting: Option<&str>) -> String {
    let visual = std::env::var("VISUAL").ok();
    let editor = std::env::var("EDITOR").ok();
    editor_command(setting, visual.as_deref(), editor.as_deref())
}

/// The argv that edits `file` with `command`.
pub fn editor_argv(command: &str, file: &Path) -> Result<Vec<OsString>, String> {
    let mut argv: Vec<OsString> = words(command)
        .ok_or_else(|| format!("the editor command `{command}` is empty or badly quoted"))?
        .into_iter()
        .map(OsString::from)
        .collect();
    argv.push(file.as_os_str().to_owned());
    Ok(argv)
}

/// The system's URL opener: `open` on macOS, else `xdg-open`.
pub fn default_browser() -> &'static str {
    if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    }
}

/// The argv that opens `url` with the browser setting (the system opener when unset).
pub fn browser_argv(setting: Option<&str>, url: &str) -> Result<Vec<OsString>, String> {
    let command = non_empty(setting).unwrap_or(default_browser());
    let mut argv: Vec<OsString> = words(command)
        .ok_or_else(|| format!("the browser command `{command}` is empty or badly quoted"))?
        .into_iter()
        .map(OsString::from)
        .collect();
    argv.push(url.into());
    Ok(argv)
}

/// The terminal program of the setting (its first word), for
/// [`crate::terminal::choose_here`]. `None` when unset: `$TERMINAL`, then detection.
pub fn terminal_program(setting: Option<&str>) -> Option<String> {
    non_empty(setting).and_then(words).map(|mut w| w.remove(0))
}

/// The shell and its arguments: `setting` (`apps.shell`), else the session's `$SHELL`, else the
/// login shell of the account, else `/bin/sh`.
pub fn shell_argv(
    setting: Option<&str>,
    env: Option<OsString>,
    login: impl FnOnce() -> Option<OsString>,
) -> Result<Vec<OsString>, String> {
    if let Some(command) = non_empty(setting) {
        let words = words(command)
            .ok_or_else(|| format!("the shell command `{command}` is empty or badly quoted"))?;
        return Ok(words.into_iter().map(OsString::from).collect());
    }
    let shell = env
        .filter(|s| !s.is_empty())
        .or_else(login)
        .filter(|s| !s.is_empty());
    Ok(vec![shell.unwrap_or_else(|| "/bin/sh".into())])
}

/// [`shell_argv`] of this session.
pub fn shell_here(setting: Option<&str>) -> Result<Vec<OsString>, String> {
    shell_argv(setting, std::env::var_os("SHELL"), || {
        let me = nix::unistd::User::from_uid(nix::unistd::Uid::current());
        me.ok().flatten().map(|u| u.shell.into_os_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strs(v: &[OsString]) -> Vec<&str> {
        v.iter().map(|s| s.to_str().unwrap()).collect()
    }

    #[test]
    fn the_shell_is_the_settings_then_the_sessions_then_the_accounts() {
        let of = |setting, env: Option<&str>, login: Option<&str>| {
            shell_argv(setting, env.map(Into::into), || login.map(Into::into))
        };
        let (env, login) = (Some("/bin/zsh"), Some("/bin/bash"));
        assert_eq!(of(Some("fish -l"), env, login).unwrap(), ["fish", "-l"]);
        assert_eq!(of(Some(" "), env, login).unwrap(), ["/bin/zsh"]);
        assert_eq!(of(None, Some(""), login).unwrap(), ["/bin/bash"]);
        assert_eq!(of(None, None, None).unwrap(), ["/bin/sh"]);
        assert!(of(Some("'fish"), env, login).is_err());
        assert!(!shell_here(None).unwrap()[0].is_empty());
    }

    #[test]
    fn the_editor_falls_back_to_visual_then_editor_then_vi() {
        assert_eq!(
            editor_command(Some("code -w"), Some("v"), Some("e")),
            "code -w"
        );
        assert_eq!(editor_command(Some(" "), Some("v"), Some("e")), "v");
        assert_eq!(editor_command(None, Some(""), Some("e")), "e");
        assert_eq!(editor_command(None, None, None), "vi");
    }

    #[test]
    fn commands_split_like_a_shell_without_one() {
        let argv = editor_argv("'/opt/My Editor/ed' --wait", Path::new("/t/a b.md")).unwrap();
        assert_eq!(strs(&argv), ["/opt/My Editor/ed", "--wait", "/t/a b.md"]);
        let argv = editor_argv("vim; rm -rf ~", Path::new("f")).unwrap();
        assert_eq!(
            strs(&argv),
            ["vim;", "rm", "-rf", "~", "f"],
            "no shell runs it"
        );
        assert!(editor_argv("'unclosed", Path::new("f")).is_err());
        let argv = browser_argv(Some("firefox --new-tab"), "https://x/1?a=b&c").unwrap();
        assert_eq!(strs(&argv), ["firefox", "--new-tab", "https://x/1?a=b&c"]);
        let argv = browser_argv(None, "u").unwrap();
        assert_eq!(strs(&argv), [default_browser(), "u"]);
    }

    #[test]
    fn the_terminal_is_the_first_word() {
        assert_eq!(
            terminal_program(Some("'/opt/My Term/kitty'")).as_deref(),
            Some("/opt/My Term/kitty")
        );
        assert_eq!(terminal_program(Some("foot -a x")).as_deref(), Some("foot"));
        assert_eq!(terminal_program(Some("")), None);
        assert_eq!(terminal_program(None), None);
    }
}
