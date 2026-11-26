use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser)]
#[command(
    name = "trd",
    version,
    about = "Orchestrate agentic development and review"
)]
pub struct Cli {
    /// Print one machine-readable JSON document on stdout
    #[arg(long, global = true)]
    pub json: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the background daemon, or control it
    Daemon(DaemonArgs),
    /// Show daemon status
    Status,
    /// Manage registered projects
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    /// List pull requests, issues or worktrees across projects
    List(ListArgs),
    /// First-run setup: check tools, record your GitHub login, register this repo
    Setup(SetupArgs),
    /// Create and manage tasks (one branch and worktree each)
    Task {
        #[command(subcommand)]
        command: TaskCommand,
    },
    /// Run builds through the machine-wide build queue
    Build {
        #[command(subcommand)]
        command: BuildCommand,
    },
    /// Stream daemon events as JSON lines
    #[command(hide = true)]
    Events {
        /// Replay events after this sequence number first (default: only new events)
        #[arg(long)]
        after: Option<u64>,
    },
}

#[derive(Debug, Args)]
pub struct DaemonArgs {
    #[command(subcommand)]
    pub command: Option<DaemonCommand>,
    /// Make sure a daemon is running in the background, then return
    #[arg(long)]
    pub detach: bool,
}

#[derive(Debug, Subcommand)]
pub enum DaemonCommand {
    /// Stop the running daemon
    Stop,
}

#[derive(Debug, Subcommand)]
pub enum ProjectCommand {
    /// Register the repository containing PATH (default: current directory)
    Add { path: Option<PathBuf> },
    /// List registered projects
    List,
    /// Unregister a project by name or id
    Remove { project: String },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ListWhat {
    Prs,
    Issues,
    Worktrees,
    MyPrs,
    MyIssues,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    pub what: ListWhat,
    /// Closed and merged items instead of open ones
    #[arg(long)]
    pub closed: bool,
    /// Only the project containing the current directory
    #[arg(long)]
    pub current: bool,
    /// Maximum number of items
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=500))]
    pub limit: u32,
}

#[derive(Debug, Args)]
pub struct SetupArgs {
    /// Accept all defaults without prompting
    #[arg(long)]
    pub yes: bool,
}

#[derive(Debug, Subcommand)]
pub enum TaskCommand {
    /// Create a task: a branch `trd/<slug>` and a worktree for it
    New(TaskNewArgs),
    /// List tasks
    List {
        /// Only this project (name or id)
        #[arg(long)]
        project: Option<String>,
    },
    /// Show one task
    Show {
        /// Task slug or id
        task: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Mark a task abandoned (its branch is kept)
    Abandon {
        /// Task slug or id
        task: String,
        #[arg(long)]
        project: Option<String>,
        /// Also remove the task's worktree
        #[arg(long)]
        remove_worktree: bool,
        /// Remove the worktree even if it has local changes (they are lost)
        #[arg(long, requires = "remove_worktree")]
        force: bool,
    },
}

#[derive(Debug, Args)]
pub struct TaskNewArgs {
    /// What the task is, e.g. "Fix login"
    pub name: String,
    /// Project name or id (default: the project containing the current directory)
    #[arg(long)]
    pub project: Option<String>,
    #[arg(long, value_enum, default_value_t = TaskKindArg::Dev)]
    pub kind: TaskKindArg,
    /// Branch, tag or commit to start from (default: the project's default branch)
    #[arg(long)]
    pub base: Option<String>,
    /// Paths (globs) this task is expected to change; repeatable
    #[arg(long = "owns", value_name = "GLOB")]
    pub owns: Vec<String>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum TaskKindArg {
    Dev,
    Review,
    Triage,
    Custom,
}

impl TaskKindArg {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Review => "review",
            Self::Triage => "triage",
            Self::Custom => "custom",
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory, Parser};

    use super::{Cli, Command, ListWhat};

    #[test]
    fn clap_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_list_with_flags() {
        let cli = Cli::try_parse_from([
            "trd",
            "--json",
            "list",
            "my-prs",
            "--closed",
            "--current",
            "--limit",
            "5",
        ])
        .unwrap();
        assert!(cli.json);
        let Command::List(args) = cli.command else {
            panic!("expected list")
        };
        assert!(matches!(args.what, ListWhat::MyPrs));
        assert!(args.closed && args.current);
        assert_eq!(args.limit, 5);
    }

    #[test]
    fn json_flag_is_global() {
        assert!(
            Cli::try_parse_from(["trd", "status", "--json"])
                .unwrap()
                .json
        );
    }

    #[test]
    fn rejects_zero_limit() {
        assert!(Cli::try_parse_from(["trd", "list", "prs", "--limit", "0"]).is_err());
    }

    #[test]
    fn parses_task_new_with_repeated_owns() {
        let cli = Cli::try_parse_from([
            "trd",
            "task",
            "new",
            "Fix login",
            "--owns",
            "src/**",
            "--owns",
            "Cargo.toml",
            "--kind",
            "review",
        ])
        .unwrap();
        let Command::Task {
            command: super::TaskCommand::New(args),
        } = cli.command
        else {
            panic!("expected task new")
        };
        assert_eq!(args.name, "Fix login");
        assert_eq!(args.owns, vec!["src/**", "Cargo.toml"]);
        assert!(matches!(args.kind, super::TaskKindArg::Review));
    }
}

#[derive(Debug, Subcommand)]
pub enum BuildCommand {
    /// Queue a build in the current directory and stream its output until it ends
    Run(BuildRunArgs),
    /// List queued and running builds
    List {
        /// Recent finished builds too
        #[arg(long)]
        all: bool,
    },
    /// Print a build's output
    Log {
        /// Build id, or a unique prefix or suffix of at least 4 characters (the 8-character short id works)
        build: String,
        /// Keep printing until the build ends
        #[arg(long, short = 'f')]
        follow: bool,
    },
    /// Cancel a queued or running build
    Cancel {
        /// Build id, or a unique prefix or suffix of at least 4 characters (the 8-character short id works)
        build: String,
    },
}

#[derive(Debug, Args)]
pub struct BuildRunArgs {
    /// Default: workflow inside an agent session (`TRD_SESSION_ID` set), else interactive
    #[arg(long, value_enum)]
    pub priority: Option<BuildPriorityArg>,
    /// Queue the build and return without waiting
    #[arg(long)]
    pub detach: bool,
    /// The command; a single argument is run as a shell command line
    #[arg(last = true, required = true, num_args = 1..)]
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum BuildPriorityArg {
    Interactive,
    Workflow,
    Background,
}

impl BuildPriorityArg {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Interactive => "interactive",
            Self::Workflow => "workflow",
            Self::Background => "background",
        }
    }
}
