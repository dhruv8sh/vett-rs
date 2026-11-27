//! Opening a command in a new terminal window.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::Serialize;

/// Terminals vett knows how to open a window in, tried in this order when nothing is
/// configured.
pub const KNOWN: [Kind; 8] = [
    Kind::Kitty,
    Kind::Alacritty,
    Kind::Foot,
    Kind::Wezterm,
    Kind::Ghostty,
    Kind::Konsole,
    Kind::GnomeTerminal,
    Kind::Xterm,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Kitty,
    Alacritty,
    Foot,
    Wezterm,
    Ghostty,
    Konsole,
    GnomeTerminal,
    Xterm,
}

impl Kind {
    /// The program name (also how a configured command is recognized).
    pub fn name(self) -> &'static str {
        match self {
            Self::Kitty => "kitty",
            Self::Alacritty => "alacritty",
            Self::Foot => "foot",
            Self::Wezterm => "wezterm",
            Self::Ghostty => "ghostty",
            Self::Konsole => "konsole",
            Self::GnomeTerminal => "gnome-terminal",
            Self::Xterm => "xterm",
        }
    }

    /// The kind of the program at `program`, by its file name.
    pub fn of(program: &Path) -> Option<Self> {
        let name = program.file_name()?.to_str()?;
        KNOWN.into_iter().find(|k| k.name() == name)
    }

    /// Whether the terminal cannot be told a working directory, so the command runs through
    /// a launcher script that changes into it first.
    pub fn needs_script(self) -> bool {
        self == Self::Xterm
    }

    /// The terminal's argv (without the program) to open a window titled `title` in `dir`
    /// running `cmd` (its program then arguments, each one argument, never re-split).
    pub fn args(self, dir: &Path, title: &str, cmd: &[OsString]) -> Vec<OsString> {
        let d = dir.as_os_str().to_owned();
        let mut a: Vec<OsString> = match self {
            Self::Kitty => vec![
                "--title".into(),
                title.into(),
                "--directory".into(),
                d,
                "--".into(),
            ],
            Self::Alacritty => vec![
                "--title".into(),
                title.into(),
                "--working-directory".into(),
                d,
                "-e".into(),
            ],
            Self::Foot => vec!["--title".into(), title.into(), "-D".into(), d],
            Self::Wezterm => vec!["start".into(), "--cwd".into(), d, "--".into()],
            Self::Ghostty => vec![
                format!("--title={title}").into(),
                prefixed("--working-directory=", dir),
                "-e".into(),
            ],
            Self::Konsole => vec![
                "-p".into(),
                format!("tabtitle={title}").into(),
                "--workdir".into(),
                d,
                "-e".into(),
            ],
            Self::GnomeTerminal => vec![
                format!("--title={title}").into(),
                prefixed("--working-directory=", dir),
                "--".into(),
            ],
            Self::Xterm => vec!["-T".into(), title.into(), "-e".into()],
        };
        a.extend(cmd.iter().cloned());
        a
    }
}

fn prefixed(flag: &str, path: &Path) -> OsString {
    let mut s = OsString::from(flag);
    s.push(path.as_os_str());
    s
}

/// The terminal to open windows with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Terminal {
    pub kind: Kind,
    /// What is executed (a name looked up on `PATH`, or a path).
    pub program: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TerminalError {
    #[error("unknown terminal `{0}`")]
    Unknown(String),
    #[error("no terminal found (looked for {})", known_names())]
    NoneFound,
}

impl TerminalError {
    pub fn hint(&self) -> String {
        format!(
            "set apps.terminal (`vett config set apps.terminal kitty`), `command` under \
             `[terminal]` in the vett config file, or $TERMINAL, to one of: {}",
            known_names()
        )
    }
}

fn known_names() -> String {
    KNOWN.map(Kind::name).join(", ")
}

/// Picks the terminal: the configured command, else `$TERMINAL`, else the first of
/// [`KNOWN`] that `found` finds on `PATH`. A configured or `$TERMINAL` program vett does not
/// know is an error (it would not know how to pass the directory and command).
pub fn choose(
    configured: Option<&str>,
    env_terminal: Option<&str>,
    found: impl Fn(&str) -> Option<PathBuf>,
) -> Result<Terminal, TerminalError> {
    if let Some(wanted) = [configured, env_terminal]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|s| !s.is_empty())
    {
        let program = PathBuf::from(wanted);
        return Kind::of(&program)
            .map(|kind| Terminal { kind, program })
            .ok_or_else(|| TerminalError::Unknown(wanted.to_string()));
    }
    KNOWN
        .into_iter()
        .find_map(|k| {
            found(k.name()).map(|program| Terminal {
                kind: k,
                program: if program.as_os_str().is_empty() {
                    PathBuf::from(k.name())
                } else {
                    program
                },
            })
        })
        .ok_or(TerminalError::NoneFound)
}

/// [`choose`] with the real `$TERMINAL` and `PATH`.
pub fn choose_here(configured: Option<&str>) -> Result<Terminal, TerminalError> {
    let env = std::env::var("TERMINAL").ok();
    choose(configured, env.as_deref(), |name| which::which(name).ok())
}

/// `s` quoted for a POSIX shell (single quotes).
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd() -> Vec<OsString> {
        vec![
            "claude".into(),
            "--".into(),
            "it's \"$(rm -rf /)\"; x".into(),
        ]
    }

    fn strs(v: &[OsString]) -> Vec<&str> {
        v.iter().map(|s| s.to_str().unwrap()).collect()
    }

    #[test]
    fn argv_per_terminal_keeps_each_argument_whole() {
        let dir = Path::new("/wt/my task");
        let hostile = "it's \"$(rm -rf /)\"; x";
        let cases: [(Kind, &[&str]); 8] = [
            (
                Kind::Kitty,
                &[
                    "--title",
                    "vett: t",
                    "--directory",
                    "/wt/my task",
                    "--",
                    "claude",
                ],
            ),
            (
                Kind::Alacritty,
                &[
                    "--title",
                    "vett: t",
                    "--working-directory",
                    "/wt/my task",
                    "-e",
                    "claude",
                ],
            ),
            (
                Kind::Foot,
                &["--title", "vett: t", "-D", "/wt/my task", "claude"],
            ),
            (
                Kind::Wezterm,
                &["start", "--cwd", "/wt/my task", "--", "claude"],
            ),
            (
                Kind::Ghostty,
                &[
                    "--title=vett: t",
                    "--working-directory=/wt/my task",
                    "-e",
                    "claude",
                ],
            ),
            (
                Kind::Konsole,
                &[
                    "-p",
                    "tabtitle=vett: t",
                    "--workdir",
                    "/wt/my task",
                    "-e",
                    "claude",
                ],
            ),
            (
                Kind::GnomeTerminal,
                &[
                    "--title=vett: t",
                    "--working-directory=/wt/my task",
                    "--",
                    "claude",
                ],
            ),
            (Kind::Xterm, &["-T", "vett: t", "-e", "claude"]),
        ];
        for (kind, prefix) in cases {
            let args = kind.args(dir, "vett: t", &cmd());
            let args = strs(&args);
            assert_eq!(&args[..prefix.len()], prefix, "{kind:?}");
            assert_eq!(args[prefix.len()..], ["--", hostile], "{kind:?}");
        }
    }

    #[test]
    fn choosing_a_terminal() {
        let none = |_: &str| None;
        let t = choose(Some("/opt/bin/kitty"), Some("xterm"), none).unwrap();
        assert_eq!(t.kind, Kind::Kitty);
        assert_eq!(t.program, PathBuf::from("/opt/bin/kitty"));
        assert_eq!(choose(None, Some("foot"), none).unwrap().kind, Kind::Foot);
        assert_eq!(
            choose(Some("  "), Some("foot"), none).unwrap().kind,
            Kind::Foot
        );
        assert_eq!(
            choose(Some("st"), None, none),
            Err(TerminalError::Unknown("st".into()))
        );
        assert_eq!(choose(None, None, none), Err(TerminalError::NoneFound));
        let found =
            |n: &str| (n == "konsole" || n == "xterm").then(|| PathBuf::from("/usr/bin").join(n));
        let t = choose(None, None, found).unwrap();
        assert_eq!(t.kind, Kind::Konsole);
        assert_eq!(t.program, PathBuf::from("/usr/bin/konsole"));
        assert!(TerminalError::NoneFound.hint().contains("[terminal]"));
    }

    #[test]
    fn shell_quoting() {
        assert_eq!(sh_quote("a b"), "'a b'");
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
    }
}
