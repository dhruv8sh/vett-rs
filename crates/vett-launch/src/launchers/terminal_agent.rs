//! Any agent's CLI in a new terminal window. An agent only says which arguments it takes.

use std::ffi::OsString;
use std::path::Path;

use crate::launcher::{
    LaunchEnv, LaunchError, LaunchInput, LaunchStep, Launcher, LauncherCapabilities,
    LauncherSource, PreparedLaunch, PromptDelivery,
};
use crate::terminal::{Terminal, TerminalError};
use crate::{MAX_PROMPT_BYTES, Plan, PromptTooLong, TASK_VAR, build_plan};

/// The arguments of an agent's command line, and what the person should know about them.
#[derive(Debug, Default)]
pub struct AgentArgs {
    pub args: Vec<OsString>,
    pub warnings: Vec<String>,
    /// Put in the agent's input once it takes any; see [`Plan::paste`].
    pub paste: Option<String>,
}

/// An agent's whole command line.
pub(crate) struct AgentCommand {
    pub argv: Vec<OsString>,
    pub warnings: Vec<String>,
    pub paste: Option<String>,
}

impl AgentArgs {
    pub fn arg(&mut self, arg: impl Into<OsString>) {
        self.args.push(arg.into());
    }

    /// `name value`, when there is a value.
    pub fn option(&mut self, name: &str, value: Option<&(impl Into<OsString> + Clone)>) {
        if let Some(value) = value {
            self.arg(name);
            self.arg(value.clone());
        }
    }

    /// `name DIR` for every directory outside the worktree the attached files are in.
    pub fn dirs(&mut self, name: &str, input: &LaunchInput) {
        let mut dirs: Vec<&Path> = Vec::new();
        for dir in input.attached.iter().filter_map(|a| a.add_dir.as_deref()) {
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
        for dir in dirs {
            self.arg(name);
            self.arg(dir);
        }
    }

    /// The prompt of an agent without an option that fills in its input but does not send it.
    pub fn paste(&mut self, prompt: String) {
        self.paste = Some(prompt).filter(|p| !p.is_empty());
    }
}

/// The launcher of one agent's CLI. Its id is the agent's name.
pub struct TerminalAgent {
    /// The agent's name in vett's catalog of agents.
    pub agent: &'static str,
    pub description: &'static str,
    /// How to get it, e.g. "install Claude Code".
    pub install: &'static str,
    pub capabilities: LauncherCapabilities,
    /// The arguments of an interactive session, and its prompt: filled in, never sent.
    pub args: fn(&LaunchInput) -> AgentArgs,
}

impl TerminalAgent {
    /// The agent's command, and warnings about what it does not do as asked.
    pub(crate) fn command(&self, input: &LaunchInput) -> AgentCommand {
        let built = (self.args)(input);
        let mut argv = vec![input.env.program(self.agent).into_os_string()];
        argv.extend(built.args);
        let mut warnings = built.warnings;
        let ignored = input.ignored(&self.capabilities);
        if !ignored.is_empty() {
            warnings.push(format!("{} ignores {}", self.agent, ignored.join(", ")));
        }
        AgentCommand {
            argv,
            warnings,
            paste: built.paste,
        }
    }

    /// The window running the agent, and the warnings. No shell is involved: every argument
    /// reaches the program as is.
    pub(crate) fn plan(
        &self,
        input: &LaunchInput,
        terminal: &Terminal,
    ) -> Result<(Plan, Vec<String>), PromptTooLong> {
        let size = input.noted_prompt().len();
        if size > MAX_PROMPT_BYTES {
            return Err(PromptTooLong { size });
        }
        let command = self.command(input);
        let agent = command.argv;
        // `env` sets VETT_TASK so the daemon can tell which task a session belongs to.
        let mut tagged: Vec<OsString> =
            vec!["env".into(), format!("{TASK_VAR}={}", input.task).into()];
        tagged.extend(agent.iter().cloned());
        let mut plan = build_plan(&input.worktree, &input.title(), &tagged, agent, terminal);
        plan.paste = command.paste;
        Ok((plan, command.warnings))
    }
}

impl Launcher for TerminalAgent {
    fn id(&self) -> &str {
        self.agent
    }

    fn agent(&self) -> &str {
        self.agent
    }

    fn description(&self) -> &str {
        self.description
    }

    fn source(&self) -> LauncherSource {
        LauncherSource::Builtin
    }

    fn capabilities(&self) -> &LauncherCapabilities {
        &self.capabilities
    }

    fn availability(&self, env: &LaunchEnv) -> Result<(), String> {
        check_program(&env.program(self.agent))?;
        if let Some(err) = &env.terminal_error {
            return Err(err.to_string());
        }
        if env.terminal.is_none() {
            return Err("no terminal configured or found on PATH".to_string());
        }
        Ok(())
    }

    fn prepare(&self, input: &LaunchInput) -> Result<PreparedLaunch, LaunchError> {
        let env = &input.env;
        // Otherwise the window would open and close at once.
        check_program(&env.program(self.agent)).map_err(|msg| LaunchError::DependencyMissing {
            message: format!("cannot launch {}: {msg}", self.agent),
            hint: Some(format!(
                "{} or set `agents: ({}: ...)` in vett's config.ron",
                self.install, self.agent
            )),
        })?;
        let terminal = env.terminal.as_ref().ok_or_else(|| {
            let why = env.terminal_error.clone();
            LaunchError::Terminal(why.unwrap_or(TerminalError::NoneFound))
        })?;
        let (plan, warnings) = self.plan(input, terminal)?;
        let text = |argv: &[OsString]| -> Vec<String> {
            let words = argv.iter().map(|a| a.to_string_lossy().into_owned());
            words.collect()
        };
        Ok(PreparedLaunch {
            launcher: self.agent.to_string(),
            target: terminal.kind.name().to_string(),
            prompt_delivery: if input.full_prompt().is_empty() && plan.paste.is_none() {
                PromptDelivery::None
            } else {
                self.capabilities.prompt_delivery
            },
            commands: vec![plan.window()],
            warnings,
            agent_argv: text(&plan.agent),
            steps: vec![LaunchStep::SpawnTerminal(plan)],
        })
    }
}

pub(crate) fn check_program(program: &Path) -> Result<(), String> {
    if program.components().count() > 1 {
        if program.is_file() {
            return Ok(());
        }
        return Err(format!("`{}` does not exist", program.display()));
    }
    which::which(program)
        .map(|_| ())
        .map_err(|_| format!("`{}` not found on PATH", program.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Mode;
    use crate::terminal::Kind;

    /// What adding an agent takes here: this, and a line in `default_registry`.
    const ACME: TerminalAgent = TerminalAgent {
        agent: "acme",
        description: "Acme in a new terminal window",
        install: "install Acme",
        capabilities: LauncherCapabilities {
            supports_mode: false,
            supports_effort: false,
            ..LauncherCapabilities::TERMINAL
        },
        args: |input| {
            let mut a = AgentArgs::default();
            a.option("-m", input.model.as_ref());
            a.paste(input.noted_prompt());
            a
        },
    };

    #[test]
    fn another_agent_only_says_its_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("acme");
        let mut input = LaunchInput {
            task: "fix-login".into(),
            worktree: "/wt/fix-login".into(),
            prompt: "hello".into(),
            mode: Mode::Plan,
            effort: Some("high".into()),
            model: Some("big".into()),
            env: LaunchEnv {
                programs: [("acme".to_owned(), program.clone())].into(),
                ..LaunchEnv::default()
            },
            ..LaunchInput::default()
        };
        // A window that closes at once is no launch.
        let missing = ACME.prepare(&input).unwrap_err();
        assert!(missing.to_string().contains("does not exist"), "{missing}");
        let hint = missing.hint().unwrap();
        assert_eq!(
            hint,
            "install Acme or set `agents: (acme: ...)` in vett's config.ron"
        );
        std::fs::write(&program, "").unwrap();
        assert!(matches!(
            ACME.prepare(&input),
            Err(LaunchError::Terminal(_))
        ));
        input.env.terminal = Some(Terminal {
            kind: Kind::Kitty,
            program: "kitty".into(),
        });
        let done = ACME.prepare(&input).unwrap();
        assert_eq!(
            (done.launcher.as_str(), done.target.as_str()),
            ("acme", "kitty")
        );
        let program = program.to_str().unwrap();
        assert_eq!(done.agent_argv, [program, "-m", "big"]);
        let [LaunchStep::SpawnTerminal(plan)] = &done.steps[..] else {
            panic!("no window")
        };
        assert_eq!(plan.paste.as_deref(), Some("hello"));
        assert_eq!(done.warnings, ["acme ignores mode=plan, effort=high"]);
    }
}
