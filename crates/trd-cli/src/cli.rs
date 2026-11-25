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
}
