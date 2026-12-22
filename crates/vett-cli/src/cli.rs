use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser)]
#[command(
    name = "vett",
    version,
    about = "Orchestrate agentic development and review",
    after_help = "Run `vett` without a command in a terminal to open the terminal UI (`vett tui`)."
)]
pub struct Cli {
    /// Print one machine-readable JSON document on stdout
    #[arg(long, global = true)]
    pub json: bool,
    /// None: bare `vett` (the TUI on a terminal, else the missing-subcommand error).
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the background daemon, or control it
    Daemon(DaemonArgs),
    /// Stop the running background daemon (`vett daemon stop`)
    Stop,
    /// Show daemon status
    Status,
    /// List profiles and personas, and choose default profiles
    Profile {
        #[command(subcommand)]
        command: ProfileCommand,
    },
    /// Manage registered projects
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    /// List pull requests, issues or worktrees across projects
    List(ListArgs),
    /// List available interactive launchers (`claude`, `codex`, `vscode-claude`, `vscode-codex`, ...)
    Launcher {
        #[command(subcommand)]
        command: LauncherCommand,
    },
    /// First-run setup: check tools, record your GitHub login, register this repo
    Setup(SetupArgs),
    /// Diagnose vett installation, build channel, daemon, desktop UI, and tools
    ///
    /// Exits with status 1 when an error is found or a fix fails, so scripts can check
    /// the result without parsing `--json` output.
    Doctor(DoctorArgs),
    /// Create and manage tasks (one branch and worktree each)
    Task {
        #[command(subcommand)]
        command: TaskCommand,
    },
    /// Show which agents run in which worktrees; open, launch into and prune them
    Worktree {
        #[command(subcommand)]
        command: WorktreeCommand,
    },
    /// Clean up local branches safely
    Branch {
        #[command(subcommand)]
        command: BranchCommand,
    },
    /// Run builds through the machine-wide build queue
    Build {
        #[command(subcommand)]
        command: BuildCommand,
    },
    /// Install, approve and manage package executables
    #[command(after_help = PACKAGE_HELP)]
    Package {
        #[command(subcommand)]
        command: PackageCommand,
    },
    /// Show and change settings (global, or a project's with --project)
    #[command(after_help = CONFIG_HELP)]
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Review pull requests with an agent, then edit and post the drafts
    Review {
        #[command(subcommand)]
        command: ReviewCommand,
    },
    /// Open pull requests for tasks (an agent drafts the title and body)
    Pr {
        #[command(subcommand)]
        command: PrCommand,
    },
    /// Open issues (an agent drafts them from a rough description or a review comment)
    Issue {
        #[command(subcommand)]
        command: IssueCommand,
    },
    /// Create, close and roll milestones (versions like v0.5.0 with `milestones.semver`)
    #[command(after_help = crate::commands::milestone::MILESTONE_HELP)]
    Milestone {
        #[command(subcommand)]
        command: crate::commands::milestone::MilestoneCommand,
    },
    /// Create and list repository labels
    Label {
        #[command(subcommand)]
        command: LabelCommand,
    },
    /// What agent calls cost: totals since a time, by project, action, day or model
    Cost(CostArgs),
    /// GitHub API usage: the REST and GraphQL budgets vett and its agents share
    Gh {
        #[command(subcommand)]
        command: GhCommand,
    },
    /// Desktop notifications (sent by the daemon per `notifications.*`)
    Notify {
        #[command(subcommand)]
        command: NotifyCommand,
    },
    /// Update vett to the newest release (or `--to` a tag), or `--rollback` to the previous one
    #[command(after_help = crate::commands::update::UPDATE_HELP)]
    Update(UpdateArgs),
    /// Open the terminal UI (needs a terminal; starts the daemon if needed)
    Tui,
    /// Open the desktop UI (`vett-gui`, installed beside vett or on PATH)
    Gui(GuiArgs),
    /// Review a project's `.vett/` Luau packages and trust them with capabilities
    #[command(after_help = TRUST_HELP)]
    Trust(TrustArgs),
    /// Run a Luau package command in the daemon
    #[command(after_help = RUN_HELP)]
    Run(RunArgs),
    /// Check, list, reload and test Luau packages
    Lua {
        #[command(subcommand)]
        command: LuaCommand,
    },
    /// The scripting API: type declarations for every primitive
    Api {
        #[command(subcommand)]
        command: ApiCommand,
    },
    /// Show the journal of mutating calls and previews that scripts made
    Journal(JournalArgs),
    /// Print a shell completion script, e.g. `vett completions fish | source`
    #[command(after_help = COMPLETIONS_HELP)]
    Completions {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
    /// Stream daemon events as JSON lines
    #[command(hide = true)]
    Events {
        /// Replay events after this sequence number first (default: only new events)
        #[arg(long)]
        after: Option<u64>,
        /// Only these kinds: `build.failed`, or `build` for every `build.*`; repeatable
        #[arg(long = "kind", value_name = "KIND")]
        kinds: Vec<String>,
    },
}

pub const COMPLETIONS_HELP: &str = "\
Install, for example:
  bash: vett completions bash > ~/.local/share/bash-completion/completions/vett
  zsh:  vett completions zsh > \"${fpath[1]}/_vett\"
  fish: vett completions fish > ~/.config/fish/completions/vett.fish";

pub const CONFIG_HELP: &str = "\
Each setting resolves project, then global, then the system default; `list` shows where each
value comes from. Values are typed: `true`/`false`, numbers, words, commands (split like a shell
would, never run by one) and file lists (`a.md,b.md` or a JSON list; in a project, paths in its
clone). `terminal: (command: ...)` in config.ron is the global apps.terminal.";

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Every setting with its value and where it comes from
    List {
        /// A project (name, id, root or owner/name); default: the global settings
        #[arg(long)]
        project: Option<String>,
    },
    /// One setting
    Get {
        key: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Set a setting (globally, or for --project)
    Set {
        key: String,
        /// The value (a JSON value is taken as is)
        #[arg(allow_hyphen_values = true)]
        value: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Remove a setting from a scope: it inherits again
    Unset {
        key: String,
        #[arg(long)]
        project: Option<String>,
    },
}

#[derive(Debug, Args)]
pub struct CostArgs {
    /// From when: today (local midnight), 24h, 7d, 30d, or a date like 2026-11-01
    #[arg(long, default_value = "today", value_name = "WHEN")]
    pub since: String,
    /// Only this project (name, id, root or owner/repo); repeatable
    #[arg(long, value_name = "PROJECT")]
    pub project: Vec<String>,
    /// Group the totals by
    #[arg(long, value_enum, default_value_t = CostByArg::Action)]
    pub by: CostByArg,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CostByArg {
    Project,
    Action,
    Day,
    Model,
}

impl CostByArg {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Action => "action",
            Self::Day => "day",
            Self::Model => "model",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum GhCommand {
    /// Remaining REST and GraphQL budget, reset times, and which API reads go through
    Limits {
        /// Ask GitHub now instead of using a reading up to a minute old
        #[arg(long)]
        fresh: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum NotifyCommand {
    /// Send one test notification through the daemon (whatever the settings say)
    Test,
}

#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Attempt to fix detected issues (install `vett-gui`, restart mismatched daemon, install tools)
    #[arg(long)]
    pub fix: bool,
    /// Answer yes to confirmation prompts when fixing issues (needed to fix without a terminal)
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Debug, Args)]
pub struct GuiArgs {
    /// Install `vett-gui` if missing, without prompting or opening it
    #[arg(long, conflicts_with = "uninstall")]
    pub install: bool,
    /// Uninstall `vett-gui`
    #[arg(long, conflicts_with = "install")]
    pub uninstall: bool,
}

#[derive(Debug, Args)]
#[allow(clippy::struct_excessive_bools)] // independent command-line flags
pub struct UpdateArgs {
    /// Only report whether a newer release is out, and how this vett would be updated
    #[arg(long, conflicts_with_all = ["rollback", "yes", "to"])]
    pub check: bool,
    /// Update without showing the release notes and asking first
    #[arg(long, short = 'y')]
    pub yes: bool,
    /// Update to this release tag (e.g. `v0.4.1`), also an older one
    #[arg(long, value_name = "TAG", conflicts_with = "rollback")]
    pub to: Option<String>,
    /// Restore the version the last update replaced
    #[arg(long)]
    pub rollback: bool,
    /// Started by the daemon under `updates.auto = install`: never asks, never downgrades
    #[arg(long, hide = true)]
    pub auto: bool,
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
    /// Stop the running daemon and start a new one (e.g. after installing a new vett)
    Restart {
        /// Stop the running daemon even when this vett could not start a new one (e.g. the
        /// database is from a newer vett)
        #[arg(long)]
        force: bool,
    },
    /// Print the end of the daemon's log
    Logs {
        /// How many lines from the end
        #[arg(long, short = 'n', default_value_t = 50)]
        lines: usize,
        /// Keep printing new lines until Ctrl-C
        #[arg(long, short = 'f', conflicts_with = "path")]
        follow: bool,
        /// Only print where the log file is
        #[arg(long)]
        path: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum ProfileCommand {
    /// List the profiles and personas of a project, and its default profiles
    List {
        /// Project (name, id or root path; default: the current directory's project)
        #[arg(long)]
        project: Option<String>,
    },
    /// Show one profile
    Show {
        /// The profile's name
        name: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Set (or with --forget, clear) the default profile for a kind of work
    Default {
        /// The kind of work
        #[arg(value_parser = clap::builder::PossibleValuesParser::new(["task", "review", "build"]))]
        kind: String,
        /// The profile (not with --forget)
        #[arg(required_unless_present = "forget", conflicts_with = "forget")]
        name: Option<String>,
        /// For every project (the user's default) instead of this one
        #[arg(long, conflicts_with = "project")]
        global: bool,
        /// Clear the default of this scope: it inherits again
        #[arg(long)]
        forget: bool,
        /// Project (name, id or root path; default: the current directory's project)
        #[arg(long)]
        project: Option<String>,
    },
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
    /// Pull requests, with their GitHub Projects board Status (STATUS, `-` on no board)
    Prs,
    /// Issues, with their GitHub Projects board Status (STATUS, `-` on no board)
    Issues,
    Worktrees,
    /// Your pull requests, with their board Status
    MyPrs,
    /// Issues assigned to you, with their board Status
    MyIssues,
    /// Milestones (open and closed) of the registered repositories
    Milestones,
    /// Labels of the registered repositories
    Labels,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    pub what: ListWhat,
    /// Closed and merged items instead of open ones
    #[arg(long)]
    pub closed: bool,
    /// Only the project containing the current directory
    #[arg(long, conflicts_with = "project")]
    pub current: bool,
    /// Only this project (name, id, root or owner/name); repeatable
    #[arg(long, value_name = "PROJECT")]
    pub project: Vec<String>,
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
pub enum WorktreeCommand {
    /// List every worktree of the registered projects and the Claude Code sessions in it
    List {
        /// Only worktrees without an agent
        #[arg(long)]
        idle: bool,
        /// Only worktrees suggested for removal (clean, pushed/up-to-date, merged/done, idle)
        #[arg(long)]
        suggested: bool,
        /// Only the project containing the current directory
        #[arg(long, conflicts_with = "project")]
        current: bool,
        /// Only this project (name, id, root or owner/name); repeatable
        #[arg(long, value_name = "PROJECT")]
        project: Vec<String>,
    },
    /// Open a terminal with your shell in a worktree
    Open {
        /// A worktree path, or a task slug
        target: String,
    },
    /// Open an agent/IDE launcher in a worktree (a task's worktree goes through `task launch`)
    Launch {
        /// A worktree path, or a task slug
        target: String,
        /// Launcher to open (`claude`, `codex`, `vscode-claude`, `vscode-codex`, ...)
        #[arg(long, value_name = "LAUNCHER")]
        via: Option<String>,
        /// Do not ask to launch; refuse when an agent already runs there
        #[arg(long)]
        yes: bool,
    },
    /// Show the disk each worktree uses, build output (`target/`) included
    Du {
        /// Only the project containing the current directory
        #[arg(long, conflicts_with = "project")]
        current: bool,
        /// Only this project (name, id, root or owner/name); repeatable
        #[arg(long, value_name = "PROJECT")]
        project: Vec<String>,
    },
    /// Apply the cleanup policy (`worktree.gc.*` settings): remove worktrees of old done or
    /// abandoned tasks and delete old build output. Worktrees with local changes, unpushed
    /// commits or a running agent are never removed
    Gc {
        /// Only list what would be done and why
        #[arg(long)]
        dry_run: bool,
        /// Do not ask first
        #[arg(long)]
        yes: bool,
        /// Only the project containing the current directory
        #[arg(long)]
        current: bool,
    },
    /// Remove idle non-task and finished-task worktrees (branches are kept unless --delete-branch; active tasks stay)
    Prune {
        /// Also remove worktrees with uncommitted changes
        #[arg(long)]
        force: bool,
        /// Only remove worktrees suggested for removal (clean, pushed/up-to-date, merged/done, idle)
        #[arg(long, conflicts_with = "force")]
        suggested: bool,
        /// Also delete each removed worktree's local branch (when safe)
        #[arg(long, requires = "suggested")]
        delete_branch: bool,
        /// Do not ask before removing
        #[arg(long)]
        yes: bool,
        /// Only list what would be removed
        #[arg(long)]
        dry_run: bool,
        /// Only the project containing the current directory
        #[arg(long)]
        current: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum BranchCommand {
    /// Delete local `vett/*` branches that are safe to delete: their pull request merged or
    /// closed, no commits beyond the default branch, or every commit on a remote. Linked
    /// tasks move to `done` (merged) or `abandoned`
    Prune {
        /// Consider every local branch, not only `vett/*` ones (never the default one)
        #[arg(long)]
        all: bool,
        /// Also delete branches with unpushed commits and no pull request, and branches
        /// checked out in a worktree without an agent (removing that worktree)
        #[arg(long)]
        force: bool,
        /// Do not ask before deleting
        #[arg(long)]
        yes: bool,
        /// Only list what would be deleted and what is kept
        #[arg(long)]
        dry_run: bool,
        /// Only the project containing the current directory
        #[arg(long)]
        current: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum TaskCommand {
    /// Create a task: a branch `vett/<slug>` and a worktree for it
    New(Box<TaskNewArgs>),
    /// List tasks, most urgent first, then most recently updated
    List {
        /// Only this project (name, id, root or owner/name); repeatable
        #[arg(long, value_name = "PROJECT")]
        project: Vec<String>,
        /// Order: by priority (then most recently updated), or oldest first
        #[arg(long, value_enum, default_value_t = TaskSortArg::Priority)]
        sort: TaskSortArg,
    },
    /// Set a task's priority
    Priority {
        /// Task slug or id
        task: String,
        #[arg(value_enum)]
        priority: PriorityArg,
        #[arg(long)]
        project: Option<String>,
    },
    /// Set a task's status. `vett pr create` moves it to `in_review`, and the daemon moves it
    /// to `done` once its pull request merged; this is for the rest (abandoning is `vett task
    /// abandon`)
    Status {
        /// Task slug or id
        task: String,
        #[arg(value_enum)]
        status: TaskStatusArg,
        #[arg(long)]
        project: Option<String>,
    },
    /// Move tasks along from their pull requests now: open → `in_review`, merged → `done` (the
    /// daemon also does this every 5 minutes)
    Sync {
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
    /// Print a task's worktree path, e.g. `cd (vett task path fix-login)`
    Path {
        /// Task slug or id
        task: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Open an interactive Claude Code session for a task in a new terminal window
    #[command(after_help = LAUNCH_HELP)]
    Launch(Box<TaskLaunchArgs>),
    /// Remove the worktrees abandoned (and, with --done, done) tasks left behind (branches are kept)
    Prune {
        /// Only this project (name or id)
        #[arg(long)]
        project: Option<String>,
        /// Also remove the worktrees of done tasks
        #[arg(long)]
        done: bool,
        /// Also remove worktrees with local changes (they are lost)
        #[arg(long)]
        force: bool,
        /// Only list what would be removed
        #[arg(long)]
        dry_run: bool,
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
    /// Delete a task and remove its worktree
    Delete {
        /// Task slug or id
        task: String,
        #[arg(long)]
        project: Option<String>,
        /// Keep the task's worktree on disk
        #[arg(long)]
        keep_worktree: bool,
        /// Also delete the task's local branch
        #[arg(long)]
        delete_branch: bool,
        /// Remove the worktree even if it has local changes (they are lost)
        #[arg(long)]
        force: bool,
    },
}

#[derive(Debug, Args)]
pub struct TaskNewArgs {
    /// What the task is, e.g. "Fix login" (default with --from-issue: the issue's title;
    /// with --pr: the pull request's)
    #[arg(required_unless_present_any = ["from_issue", "pr"])]
    pub name: Option<String>,
    /// The issue of the project's repository the task is for, `N` or `#N`: the pull request
    /// closes it, and its sessions start with its title, labels, body and comments
    #[arg(long, value_name = "N")]
    pub from_issue: Option<String>,
    /// Work on open pull request N (of the project's repository) on its own branch: the
    /// worktree checks out the pull request's head branch, `git push` there updates the pull
    /// request, and the task follows it. Its base is the pull request's
    #[arg(long, value_name = "N", conflicts_with_all = ["base", "issue", "from_issue"])]
    pub pr: Option<String>,
    /// Project name or id (default: the project containing the current directory)
    #[arg(long)]
    pub project: Option<String>,
    #[arg(long, value_enum, default_value_t = TaskKindArg::Dev)]
    pub kind: TaskKindArg,
    #[arg(long, value_enum, default_value_t = PriorityArg::Normal)]
    pub priority: PriorityArg,
    /// Branch, tag or commit to start from (default: the project's default branch). `auto`
    /// asks the agent to pick one and shows its pick (accept it with --yes)
    #[arg(long)]
    pub base: Option<String>,
    /// With --base auto: the issue the task is for, `owner/repo#N` or `N` (this project's
    /// repository); its milestone and linked pull requests inform the pick
    #[arg(long, value_name = "ISSUE")]
    pub issue: Option<String>,
    /// Paths (globs) this task is expected to change; repeatable
    #[arg(long = "owns", value_name = "GLOB")]
    pub owns: Vec<String>,
    /// Then open a Claude Code session for it (see `vett task launch --help`)
    #[arg(long)]
    pub launch: bool,
    #[command(flatten)]
    pub launch_opts: LaunchArgs,
    /// With --base auto: ask the agent even past `cost.daily_cap_usd` (otherwise refused with exit 4)
    #[arg(long)]
    pub force_over_cap: bool,
}

pub const LAUNCH_HELP: &str = "\
Opens an interactive session for the task using --via LAUNCHER (default: `agent.launch.launcher`,
initially `claude`). Built-in launchers: `claude`, `codex` (terminal CLIs), `vscode-claude`, and
`vscode-codex` (VS Code + extension chat window, prompt copied to clipboard). See `vett launcher list`.

Files become `@path` references in the prompt; terminal CLI launchers also pass `--add-dir` for
files outside the worktree. The project's context.launch files are attached too (--no-context leaves
them out). Without -p or --prompt-file, a terminal opens the editor (apps.editor, $VISUAL, $EDITOR).

Mode, effort and model default to the project's agent.launch.* settings (`vett config list`).
The terminal is the apps.terminal setting (`terminal: (command: ...)` in config.ron),
else $TERMINAL, else the first found of kitty, alacritty, foot, wezterm, ghostty, konsole,
gnome-terminal, xterm. VS Code launchers use `apps.vscode` (default `code`).

--mode bypassPermissions lets a terminal CLI agent run any command without asking: on a terminal
you must type `yes`; without one, --i-understand-bypass is required (--yes is not enough).";

#[derive(Debug, Subcommand)]
pub enum LauncherCommand {
    /// List registered launchers and whether their dependencies are available here
    List,
}

#[derive(Debug, Args)]
pub struct TaskLaunchArgs {
    /// Task slug or id
    pub task: String,
    #[arg(long)]
    pub project: Option<String>,
    #[command(flatten)]
    pub opts: LaunchArgs,
}

#[derive(Debug, Args, Default, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct LaunchArgs {
    /// The prompt; may contain `@path` references
    #[arg(short = 'p', long, value_name = "TEXT", conflicts_with = "prompt_file")]
    pub prompt: Option<String>,
    /// Read the prompt from FILE
    #[arg(long, value_name = "FILE")]
    pub prompt_file: Option<PathBuf>,
    /// Put this file or directory in context as an `@` reference; repeatable
    #[arg(long = "file", value_name = "PATH")]
    pub files: Vec<PathBuf>,
    /// Permission mode
    #[arg(long, value_name = "MODE", value_parser = clap::builder::PossibleValuesParser::new(MODES))]
    pub mode: Option<String>,
    /// Effort level (default: the project's `agent.launch.effort`; with `task new --base
    /// auto`, also the base pick's)
    #[arg(long, value_name = "LEVEL", value_parser = clap::builder::PossibleValuesParser::new(EFFORTS))]
    pub effort: Option<String>,
    /// The model, e.g. `opus` (default: the project's `agent.launch.model`)
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,
    /// The agent (`claude` or `codex`)
    #[arg(long, value_name = "AGENT", value_parser = clap::builder::PossibleValuesParser::new(["claude", "codex"]))]
    pub agent: Option<String>,
    /// Launcher front-end (`claude`, `codex`, `vscode-claude`, `vscode-codex`, ...)
    #[arg(long, value_name = "LAUNCHER")]
    pub via: Option<String>,
    /// Open VS Code at the project's main checkout instead of the task worktree (prompt points agent to worktree)
    #[arg(long)]
    pub at_root: bool,
    /// Attach none of the project's `context.launch` files
    #[arg(long)]
    pub no_context: bool,
    /// Do not ask before launching (bypassPermissions still asks on a terminal)
    #[arg(long)]
    pub yes: bool,
    /// Allow --mode bypassPermissions without typing `yes`
    #[arg(long)]
    pub i_understand_bypass: bool,
    /// Profile, persona and context (`--mode`, `--effort` and `--model` also apply)
    #[command(flatten)]
    pub selection: crate::commands::SelectionArgs,
}

/// Permission modes, as `claude --permission-mode` names them (`default` passes none).
pub const MODES: [&str; 6] = [
    "plan",
    "default",
    "acceptEdits",
    "auto",
    "dontAsk",
    "bypassPermissions",
];
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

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

/// A task's priority, or a review's place in the agent queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PriorityArg {
    Urgent,
    High,
    Normal,
    Low,
}

impl PriorityArg {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Urgent => "urgent",
            Self::High => "high",
            Self::Normal => "normal",
            Self::Low => "low",
        }
    }
}

/// The statuses `vett task status` sets: forward along `claimed` → `in_progress` →
/// `in_review` → `done`, or `blocked`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TaskStatusArg {
    Claimed,
    #[value(name = "in_progress", alias = "in-progress")]
    InProgress,
    #[value(name = "in_review", alias = "in-review")]
    InReview,
    Done,
    Blocked,
}

impl TaskStatusArg {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claimed => "claimed",
            Self::InProgress => "in_progress",
            Self::InReview => "in_review",
            Self::Done => "done",
            Self::Blocked => "blocked",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TaskSortArg {
    /// Most urgent first, then most recently updated
    Priority,
    /// Oldest first
    Created,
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
            "vett",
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
        let Some(Command::List(args)) = cli.command else {
            panic!("expected list")
        };
        assert!(matches!(args.what, ListWhat::MyPrs));
        assert!(args.closed && args.current);
        assert_eq!(args.limit, 5);
    }

    #[test]
    fn json_flag_is_global() {
        assert!(
            Cli::try_parse_from(["vett", "status", "--json"])
                .unwrap()
                .json
        );
    }

    #[test]
    fn rejects_zero_limit() {
        assert!(Cli::try_parse_from(["vett", "list", "prs", "--limit", "0"]).is_err());
    }

    #[test]
    fn parses_task_new_with_repeated_owns() {
        let cli = Cli::try_parse_from([
            "vett",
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
        let Some(Command::Task {
            command: super::TaskCommand::New(args),
        }) = cli.command
        else {
            panic!("expected task new")
        };
        assert_eq!(args.name.as_deref(), Some("Fix login"));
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
        /// Only this project (name, id, root path or owner/repo)
        #[arg(long)]
        project: Option<String>,
    },
    /// Print a build's output
    Log {
        /// Build id, or a unique prefix or suffix of at least 4 characters (the 8-character short id works)
        build: String,
        /// Keep printing until the build ends
        #[arg(long, short = 'f')]
        follow: bool,
    },
    /// Follow a build until it ends, exiting like `build run` (Ctrl-C stops waiting only)
    Wait {
        /// Build id, or a unique prefix or suffix of at least 4 characters (the 8-character short id works)
        build: String,
    },
    /// Queue a build again: same command, directory, task, priority and target
    Rerun {
        /// Build id, or a unique prefix or suffix of at least 4 characters (the 8-character short id works)
        build: String,
        /// Queue the build and return without waiting
        #[arg(long)]
        detach: bool,
    },
    /// Cancel a queued or running build
    Cancel {
        /// Build id, or a unique prefix or suffix of at least 4 characters (the 8-character short id works)
        build: String,
    },
    /// Copy files from a remote build's source tree after it succeeded
    Fetch {
        /// Build id, or a unique prefix or suffix of at least 4 characters (the 8-character short id works)
        build: String,
        /// Existing local directory to copy into; each path keeps its layout below it
        #[arg(long, short = 'd')]
        destination: std::path::PathBuf,
        /// Files or directories, relative to the build's source tree
        #[arg(required = true, num_args = 1..)]
        paths: Vec<String>,
    },
}

#[derive(Debug, Args)]
pub struct BuildRunArgs {
    /// Default: workflow inside an agent session (`VETT_SESSION_ID` set), else interactive
    #[arg(long, value_enum)]
    pub priority: Option<BuildPriorityArg>,
    /// Queue the build and return without waiting
    #[arg(long)]
    pub detach: bool,
    /// Run on this `remote` entry of the daemon's config.ron
    #[arg(long, value_name = "NAME", conflicts_with = "local")]
    pub remote: Option<String>,
    /// Run locally even when the project builds on a remote by default
    #[arg(long)]
    pub local: bool,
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

const REVIEW_KEY_HELP: &str = "Review id, or a unique prefix or suffix of at least 4 characters (the 8-character short id works)";

const REVIEW_KEYS_HELP: &str = "Review ids, or unique prefixes or suffixes of at least 4 characters (the 8-character short ids work); several are posted one after another";

const POST_AFTER_HELP: &str = "\
Several reviews (several ids, or --all) are previewed together, confirmed once and posted one
after another; a failure skips that review and the rest are still posted. Ctrl-C stops before
the next post (never during one).

Exit code with several reviews: 0 when all were posted; else 7 if any may already be posted
(ambiguous) or GitHub was unavailable; else the code of the first other error (e.g. 1, 5, 6);
else 4 (stale or refused). 130 after Ctrl-C. With --json: one document
{\"results\": [{\"id\", \"pr\", \"outcome\", \"url\"?, \"error\"?}]}, outcome one of posted, stale,
refused, ambiguous, error.";

#[derive(Debug, Subcommand)]
pub enum ReviewCommand {
    /// List pull requests that ask for your review
    Requests {
        /// Only this project (name, id, root path or owner/repo); repeatable
        #[arg(long, value_name = "PROJECT")]
        project: Vec<String>,
    },
    /// Start agent reviews of pull requests (each one produces a draft you can edit and post)
    Start(ReviewStartArgs),
    /// Check out a pull request's head in a new worktree to review it by hand: a `review`
    /// task tracking the PR, settled when it merges and removed by `vett worktree prune`
    /// (or `vett task abandon --remove-worktree`)
    Checkout {
        /// `N` (in --project, or the project of the current directory) or `owner/repo#N`
        #[arg(value_name = "PR")]
        pr: String,
        /// Project (name, id, root path or owner/repo); default: the current directory's project
        #[arg(long)]
        project: Option<String>,
    },
    /// List reviews, newest first
    List {
        /// Only these states, comma-separated: queued, running, drafted, posted, failed, cancelled
        #[arg(long, value_delimiter = ',')]
        state: Vec<String>,
        /// Maximum number of reviews
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u32).range(1..=500))]
        limit: u32,
        /// Only this project (name, id, root path or owner/repo); repeatable
        #[arg(long, value_name = "PROJECT")]
        project: Vec<String>,
    },
    /// Show a review and its draft
    Show {
        #[arg(help = REVIEW_KEY_HELP)]
        review: String,
    },
    /// Edit a draft as TOML in $VISUAL, $EDITOR or vi
    Edit {
        #[arg(help = REVIEW_KEY_HELP)]
        review: String,
    },
    /// Post drafted reviews to GitHub (asks first, once for all of them)
    #[command(after_help = POST_AFTER_HELP)]
    Post {
        #[arg(
            value_name = "REVIEW",
            help = REVIEW_KEYS_HELP,
            required_unless_present = "all",
            conflicts_with = "all"
        )]
        review: Vec<String>,
        /// Every drafted review
        #[arg(long)]
        all: bool,
        /// With --all: only this project (name, id, root path or owner/repo)
        #[arg(long, requires = "all")]
        project: Option<String>,
        /// Post without asking (required when there is no terminal)
        #[arg(long)]
        yes: bool,
        /// Post even if the pull request head moved since the draft
        #[arg(long)]
        allow_stale: bool,
    },
    /// Cancel a queued or running review, or discard a draft
    Cancel {
        #[arg(help = REVIEW_KEY_HELP)]
        review: String,
    },
    /// Remove ended reviews (drafted, posted, failed or cancelled) from the list, with their
    /// logs; a drafted review's draft is discarded, nothing is posted
    Delete {
        /// Reviews to delete (ids, or their last 8 characters); queued or running ones must
        /// be cancelled first
        #[arg(required = true)]
        reviews: Vec<String>,
    },
    /// Open a review's pull request in the browser (`apps.browser`)
    Open {
        #[arg(help = REVIEW_KEY_HELP)]
        review: String,
        /// Only print the URL
        #[arg(long)]
        print: bool,
    },
    /// Start a failed or cancelled review again: same pull request, effort, model and priority
    Retry {
        #[arg(help = REVIEW_KEY_HELP)]
        review: String,
        /// Run the agent even past `cost.daily_cap_usd` (otherwise refused with exit 4)
        #[arg(long)]
        force_over_cap: bool,
        /// Split the diff among up to N agents (1-8) when it is too large for one (default: the run's; for a run too large for one agent, asks whether to use as many as it takes)
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=8))]
        agents: Option<u32>,
    },
    /// Print a review's agent output
    Log {
        #[arg(help = REVIEW_KEY_HELP)]
        review: String,
        /// Keep printing until the review ends
        #[arg(long, short = 'f')]
        follow: bool,
    },
    /// Show or set the review guide (a .md file that steers the agent) of a project
    Guide(ReviewGuideArgs),
}

#[derive(Debug, Args)]
pub struct ReviewGuideArgs {
    /// Project (name, id, root path or owner/repo); default: the current directory's project
    #[arg(long, global = true)]
    pub project: Option<String>,
    #[command(subcommand)]
    pub action: Option<GuideAction>,
}

#[derive(Debug, Subcommand)]
pub enum GuideAction {
    /// Always use this guide for reviews in the project
    Set {
        /// A .md file in the project's clone, read as it is on disk there (relative to the project root; typed inside the project, relative to the current directory)
        path: String,
    },
    /// Never use a guide in the project, and do not ask again
    Never,
    /// Forget the remembered choice: `vett review start` asks again
    Forget,
}

#[derive(Debug, Args)]
pub struct ReviewStartArgs {
    /// Pull requests: `N` (in --project, or the project of the current directory) or `owner/repo#N`
    #[arg(
        value_name = "PR",
        conflicts_with = "pending",
        required_unless_present = "pending"
    )]
    pub prs: Vec<String>,
    /// Every pull request that asks for your review
    #[arg(long)]
    pub pending: bool,
    /// With --pending: only pull requests not updated for this long (e.g. 30m, 4h, 2d)
    #[arg(long, value_parser = parse_duration_secs, value_name = "AGE")]
    pub older_than: Option<u64>,
    /// How thorough the review is (default: each project's `agent.review.effort`, medium)
    #[arg(long, value_enum)]
    pub effort: Option<EffortArg>,
    /// The model, e.g. `opus` (default: each project's `agent.review.model`)
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,
    /// The agent (only `claude`)
    #[arg(long, value_name = "AGENT", value_parser = clap::builder::PossibleValuesParser::new(["claude"]))]
    pub agent: Option<String>,
    /// Project (name, id, root path or owner/repo); default for `N`: the current directory's project
    #[arg(long)]
    pub project: Option<String>,
    /// Review guide for every project started: a .md file in each project's clone, read as it is on disk there (relative to each project root; typed inside a project, relative to the current directory there)
    #[arg(long, value_name = "PATH", conflicts_with = "no_guide")]
    pub guide: Option<String>,
    /// Use no review guide, even a remembered one
    #[arg(long)]
    pub no_guide: bool,
    /// Place in the agent queue (default: high for named pull requests, normal with --pending)
    #[arg(long, value_enum)]
    pub priority: Option<PriorityArg>,
    /// Run the agent even past `cost.daily_cap_usd` (otherwise refused with exit 4)
    #[arg(long)]
    pub force_over_cap: bool,
    /// Let each review split a diff too large for one agent among up to N agents (1-8), each reviewing part of the files side by side (default 1: such a review fails, saying how many it takes)
    #[arg(long, value_name = "N", conflicts_with = "pending", value_parser = clap::value_parser!(u32).range(1..=8))]
    pub agents: Option<u32>,
    /// Profile, persona and context (`--effort` and `--model` also apply)
    #[command(flatten)]
    pub selection: crate::commands::SelectionArgs,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum EffortArg {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl EffortArg {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }
}

/// `30m`, `4h`, `2d`, `1w` or `90s`: a whole number and a unit, as seconds.
pub fn parse_duration_secs(text: &str) -> Result<u64, String> {
    let text = text.trim();
    let split = text
        .find(|c: char| !c.is_ascii_digit())
        .ok_or_else(|| format!("`{text}` needs a unit: s, m, h, d or w (e.g. 4h)"))?;
    let (digits, unit) = text.split_at(split);
    let n: u64 = digits
        .parse()
        .map_err(|_| format!("`{text}` is not a duration like 30m, 4h or 2d"))?;
    let per = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        "w" => 604_800,
        _ => {
            return Err(format!(
                "unknown unit `{unit}` in `{text}`: use s, m, h, d or w"
            ));
        }
    };
    n.checked_mul(per)
        .ok_or_else(|| format!("`{text}` is too long"))
}

#[cfg(test)]
mod review_tests {
    use clap::Parser;

    use super::{Cli, Command, ReviewCommand, parse_duration_secs};

    #[test]
    fn parses_durations() {
        assert_eq!(parse_duration_secs("30m"), Ok(1800));
        assert_eq!(parse_duration_secs("4h"), Ok(14_400));
        assert_eq!(parse_duration_secs("2d"), Ok(172_800));
        assert_eq!(parse_duration_secs("90s"), Ok(90));
        assert!(parse_duration_secs("4").is_err());
        assert!(parse_duration_secs("h").is_err());
        assert!(parse_duration_secs("4x").is_err());
        assert!(parse_duration_secs("-4h").is_err());
        assert!(parse_duration_secs("99999999999999999999d").is_err());
    }

    #[test]
    fn start_needs_prs_or_pending_but_not_both() {
        assert!(Cli::try_parse_from(["vett", "review", "start"]).is_err());
        assert!(Cli::try_parse_from(["vett", "review", "start", "5", "--pending"]).is_err());
        let cli = Cli::try_parse_from([
            "vett",
            "review",
            "start",
            "--pending",
            "--older-than",
            "4h",
            "--effort",
            "high",
        ])
        .unwrap();
        let Some(Command::Review {
            command: ReviewCommand::Start(args),
        }) = cli.command
        else {
            panic!("expected review start")
        };
        assert_eq!(args.older_than, Some(14_400));
        assert!(args.pending);
    }
}

#[derive(Debug, Subcommand)]
pub enum PrCommand {
    /// Push a task's branch (never forced) and open its pull request
    #[command(after_help = AUTHOR_HELP)]
    Create(PrCreateArgs),
    /// Open a pull request in the browser (`apps.browser`)
    Open(ItemOpenArgs),
    /// Mark a pull request ready for review
    Ready(ItemRefArgs),
    /// Turn a pull request back into a draft
    Draft(ItemRefArgs),
    /// Merge a pull request (refused while a draft, conflicting, or checks fail or are
    /// pending), move its task to done, and offer to remove the task's worktree
    Merge(PrMergeArgs),
    /// Add or remove existing labels of a pull request
    Label(ItemLabelArgs),
    /// Put a pull request in an open milestone, or take it out with --none
    Milestone(ItemMilestoneArgs),
    /// Set a pull request's Status on the project's board (`[projects."owner/name"] board`)
    Status(ItemStatusArgs),
}

#[derive(Debug, Args)]
#[allow(clippy::struct_excessive_bools)]
pub struct PrMergeArgs {
    /// `N` (in --project, or the project of the current directory), `owner/repo#N`, or a
    /// task (slug or id) whose pull request to merge
    #[arg(value_name = "PR|TASK")]
    pub target: String,
    /// Project (name, id, root path or owner/repo) for a bare `N` or a task
    #[arg(long)]
    pub project: Option<String>,
    /// Merge with a merge commit (the default when the repository allows it)
    #[arg(long, group = "method")]
    pub merge: bool,
    /// Squash and merge
    #[arg(long, group = "method")]
    pub squash: bool,
    /// Rebase and merge
    #[arg(long, group = "method")]
    pub rebase: bool,
    /// Merge although a check is blocked (draft, conflicts, failing or pending checks,
    /// reviews, unresolved threads, an unmerged stack base, an issue with open blockers);
    /// recorded on the merge event
    #[arg(long)]
    pub force: bool,
    /// Only check the pull request and the issues it closes, and report; merge nothing
    #[arg(long)]
    pub dry_run: bool,
    /// Also merge the open pull requests below it in its stack, bottom-up, retargeting each
    /// onto the branch the one below merged into
    #[arg(long)]
    pub stack: bool,
    /// Then remove the task's worktree without asking
    #[arg(long, conflicts_with = "keep_worktree")]
    pub remove_worktree: bool,
    /// Keep the task's worktree without asking
    #[arg(long)]
    pub keep_worktree: bool,
    /// With the worktree, also delete the task's local branch
    #[arg(long)]
    pub delete_branch: bool,
}

#[derive(Debug, Args)]
pub struct ItemRefArgs {
    /// `N` (in --project, or the project of the current directory) or `owner/repo#N`
    #[arg(value_name = "NUMBER")]
    pub item: String,
    /// Project (name, id, root path or owner/repo) for a bare `N`
    #[arg(long)]
    pub project: Option<String>,
}

#[derive(Debug, Args)]
pub struct ItemOpenArgs {
    #[command(flatten)]
    pub item: ItemRefArgs,
    /// Only print the URL
    #[arg(long)]
    pub print: bool,
}

#[derive(Debug, Args)]
pub struct ItemLabelArgs {
    #[command(flatten)]
    pub item: ItemRefArgs,
    /// Label to add (it must exist); repeatable
    #[arg(long, value_name = "LABEL")]
    pub add: Vec<String>,
    /// Label to remove; repeatable
    #[arg(long, value_name = "LABEL")]
    pub remove: Vec<String>,
}

#[derive(Debug, Args)]
pub struct ItemMilestoneArgs {
    #[command(flatten)]
    pub item: ItemRefArgs,
    /// Title of an open milestone
    #[arg(required_unless_present = "none", conflicts_with = "none")]
    pub milestone: Option<String>,
    /// Take it out of its milestone
    #[arg(long)]
    pub none: bool,
}

#[derive(Debug, Subcommand)]
pub enum IssueCommand {
    /// Open an issue; its milestone, labels and board status must exist
    #[command(after_help = AUTHOR_HELP)]
    Create(Box<IssueCreateArgs>),
    /// Open an issue in the browser (`apps.browser`)
    Open(ItemOpenArgs),
    /// Add or remove existing labels of an issue
    Label(ItemLabelArgs),
    /// Put an issue in an open milestone, or take it out with --none
    Milestone(ItemMilestoneArgs),
    /// Make an issue a sub-issue of another, or of none with --none
    Parent(IssueParentArgs),
    /// Mark an issue as blocked by another, or no longer with --unblock
    Block(IssueBlockArgs),
    /// Set an issue's Status on the project's board (`[projects."owner/name"] board`)
    Status(ItemStatusArgs),
    /// The dependency graph across issues (parents and blockers), as a tree, dot, Mermaid
    /// or JSON, or drawn to a file with --diagram
    #[command(after_help = GRAPH_HELP)]
    Graph(IssueGraphArgs),
    /// Open issues you can start now: nothing open blocks them and they have no open
    /// sub-issues
    Ready(IssueReadyArgs),
    /// Split the open issues among developers: waves that can run in parallel, and one
    /// lane per developer with few hand-offs
    #[command(after_help = PLAN_HELP)]
    Plan(IssuePlanArgs),
}

const GRAPH_HELP: &str = "\
By default the graph shows open issues of every registered project, and closed issues only
while they block an open one. Blockers outside the filters are shown dashed.

Examples:
  vett issue graph --current --milestone v0.5.0
  vett issue graph --root 44 --format mermaid
  vett issue graph --label bug --diagram graph.svg   (needs Graphviz `dot`)
  vett issue graph --milestone v0.5.0 --diagram graph.md";

const PLAN_HELP: &str = "\
Sizes come from `size:N`, `size:S|M|L|XL`, `estimate:N` or `points:N` labels (1 otherwise).
Issues already assigned to a named developer stay in that developer's lane.

Examples:
  vett issue plan --current --milestone v0.5.0 --devs 3
  vett issue plan --devs alice,bob --diagram plan.md";

/// Which issues the graph, ready list and plan cover. Filters combine.
#[derive(Debug, Args)]
pub struct IssueGraphFilterArgs {
    /// Only the project containing the current directory
    #[arg(long, conflicts_with = "project")]
    pub current: bool,
    /// Only this project (name, id, root or owner/name); repeatable
    #[arg(long, value_name = "PROJECT")]
    pub project: Vec<String>,
    /// Only issues in this milestone
    #[arg(long)]
    pub milestone: Option<String>,
    /// Only issues with this label; repeatable (all must match)
    #[arg(long = "label", value_name = "LABEL")]
    pub labels: Vec<String>,
    /// Issues by state (default: open, and closed ones that block an open one)
    #[arg(long, value_enum)]
    pub state: Option<GraphStateArg>,
    /// Only issues assigned to this login (`@me` for you)
    #[arg(long)]
    pub assignee: Option<String>,
    /// Only issues opened by this login (`@me` for you)
    #[arg(long)]
    pub author: Option<String>,
    /// Only issues in this board Status, e.g. `Todo`
    #[arg(long)]
    pub status: Option<String>,
    /// Only this issue's sub-tree and what blocks or depends on it (`N` or `owner/name#N`)
    #[arg(long, value_name = "ISSUE")]
    pub root: Option<String>,
    /// Only issues whose title contains this text (or `#N`)
    #[arg(long, short = 'q')]
    pub query: Option<String>,
    /// Fetch from GitHub now instead of reusing the last two minutes' fetch
    #[arg(long)]
    pub refresh: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum GraphStateArg {
    Open,
    Closed,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum GraphFormat {
    Tree,
    Dot,
    Mermaid,
    Json,
}

#[derive(Debug, Args)]
pub struct IssueGraphArgs {
    #[command(flatten)]
    pub filter: IssueGraphFilterArgs,
    /// Output format
    #[arg(long, value_enum, default_value_t = GraphFormat::Tree)]
    pub format: GraphFormat,
    /// Draw it to FILE: `.svg`/`.png`/`.pdf` (Graphviz), `.dot`/`.gv`, `.mmd` (Mermaid), or
    /// `.md` (Mermaid in Markdown)
    #[arg(long, value_name = "FILE")]
    pub diagram: Option<PathBuf>,
    /// Comment the graph (Mermaid) on this issue or pull request (`N` or `owner/name#N`),
    /// after showing it and asking
    #[arg(long, value_name = "ISSUE")]
    pub post: Option<String>,
    /// Do not ask before posting
    #[arg(long)]
    pub yes: bool,
}

#[derive(Debug, Args)]
pub struct IssueReadyArgs {
    #[command(flatten)]
    pub filter: IssueGraphFilterArgs,
}

#[derive(Debug, Args)]
pub struct IssuePlanArgs {
    #[command(flatten)]
    pub filter: IssueGraphFilterArgs,
    /// How many developers, or their comma-separated logins
    #[arg(long, default_value = "1", value_name = "N|LOGINS")]
    pub devs: String,
    /// Output format
    #[arg(long, value_enum, default_value_t = GraphFormat::Tree)]
    pub format: GraphFormat,
    /// Draw the swimlanes to FILE (as for `vett issue graph --diagram`)
    #[arg(long, value_name = "FILE")]
    pub diagram: Option<PathBuf>,
    /// Comment the plan on this issue or pull request (`N` or `owner/name#N`), after
    /// showing it and asking
    #[arg(long, value_name = "ISSUE")]
    pub post: Option<String>,
    /// Re-plan from a previous plan (`--format json` output, or `--save`'s file): its issues
    /// stay in their lanes where balance allows, and what changed is listed
    #[arg(long, value_name = "PLAN.json")]
    pub since: Option<PathBuf>,
    /// Also write the plan as JSON to FILE, for a later `--since`
    #[arg(long, value_name = "PLAN.json")]
    pub save: Option<PathBuf>,
    /// Assign each unassigned issue on GitHub to its lane's developer (needs --devs with
    /// logins), after listing them and asking
    #[arg(long)]
    pub assign: bool,
    /// Do not ask before posting or assigning
    #[arg(long)]
    pub yes: bool,
}

#[derive(Debug, Args)]
pub struct ItemStatusArgs {
    #[command(flatten)]
    pub item: ItemRefArgs,
    /// One of the board's Status options, e.g. `In Progress`
    pub status: String,
}

#[derive(Debug, Args)]
pub struct IssueParentArgs {
    #[command(flatten)]
    pub item: ItemRefArgs,
    /// The parent issue's number (same repository)
    #[arg(
        value_name = "PARENT",
        required_unless_present = "none",
        conflicts_with = "none"
    )]
    pub parent: Option<u64>,
    /// Unlink it from its parent
    #[arg(long)]
    pub none: bool,
}

#[derive(Debug, Args)]
pub struct IssueBlockArgs {
    #[command(flatten)]
    pub item: ItemRefArgs,
    /// The blocking issue's number (same repository)
    #[arg(long, value_name = "N")]
    pub by: u64,
    /// Remove the dependency instead
    #[arg(long)]
    pub unblock: bool,
}

#[derive(Debug, Subcommand)]
pub enum LabelCommand {
    /// Create a label in a project's repository
    Create(LabelCreateArgs),
    /// List the labels of the registered repositories (as `vett list labels`)
    List(LabelListArgs),
}

#[derive(Debug, Args)]
pub struct LabelCreateArgs {
    pub name: String,
    /// Six hex digits, `#` optional (default: GitHub picks one)
    #[arg(long)]
    pub color: Option<String>,
    #[arg(long, default_value = "")]
    pub description: String,
    /// Project (name, id, root or owner/name); default: the current directory's
    #[arg(long)]
    pub project: Option<String>,
}

#[derive(Debug, Args)]
pub struct LabelListArgs {
    /// Only the project containing the current directory
    #[arg(long, conflicts_with = "project")]
    pub current: bool,
    /// Only this project (name, id, root or owner/name); repeatable
    #[arg(long, value_name = "PROJECT")]
    pub project: Vec<String>,
}

#[cfg(test)]
mod link_tests {
    use clap::Parser;

    use super::{Cli, Command, IssueCommand, LabelCommand, PrCommand};

    fn parse(args: &[&str]) -> Command {
        Cli::try_parse_from(args).unwrap().command.unwrap()
    }

    #[test]
    fn label_create_and_list() {
        let Command::Label {
            command: LabelCommand::Create(a),
        } = parse(&[
            "vett",
            "label",
            "create",
            "epic",
            "--color",
            "a2eeef",
            "--description",
            "Big",
        ])
        else {
            panic!("expected label create")
        };
        assert_eq!(
            (a.name.as_str(), a.color.as_deref(), a.description.as_str()),
            ("epic", Some("a2eeef"), "Big")
        );
        assert!(matches!(
            parse(&["vett", "label", "list", "--project", "widget"]),
            Command::Label {
                command: LabelCommand::List(_)
            }
        ));
    }

    #[test]
    fn issue_parent_needs_a_parent_or_none() {
        assert!(Cli::try_parse_from(["vett", "issue", "parent", "12"]).is_err());
        assert!(Cli::try_parse_from(["vett", "issue", "parent", "12", "7", "--none"]).is_err());
        let Command::Issue {
            command: IssueCommand::Parent(a),
        } = parse(&["vett", "issue", "parent", "12", "7"])
        else {
            panic!("expected issue parent")
        };
        assert_eq!((a.item.item.as_str(), a.parent), ("12", Some(7)));
        let Command::Issue {
            command: IssueCommand::Parent(a),
        } = parse(&["vett", "issue", "parent", "acme/widget#12", "--none"])
        else {
            panic!("expected issue parent")
        };
        assert!(a.none && a.parent.is_none());
    }

    #[test]
    fn issue_block_and_unblock() {
        assert!(Cli::try_parse_from(["vett", "issue", "block", "12"]).is_err());
        let Command::Issue {
            command: IssueCommand::Block(a),
        } = parse(&["vett", "issue", "block", "12", "--by", "9", "--unblock"])
        else {
            panic!("expected issue block")
        };
        assert_eq!((a.by, a.unblock), (9, true));
    }

    #[test]
    fn issue_create_links_and_status_commands() {
        let Command::Issue {
            command: IssueCommand::Create(a),
        } = parse(&[
            "vett",
            "issue",
            "create",
            "--title",
            "T",
            "--parent",
            "7",
            "--blocked-by",
            "9",
            "--blocked-by",
            "10",
        ])
        else {
            panic!("expected issue create")
        };
        assert_eq!((a.parent, a.blocked_by), (Some(7), vec![9, 10]));
        let Command::Issue {
            command: IssueCommand::Status(a),
        } = parse(&["vett", "issue", "status", "12", "Ready"])
        else {
            panic!("expected issue status")
        };
        assert_eq!(a.status, "Ready");
        assert!(matches!(
            parse(&["vett", "pr", "status", "40", "In Review"]),
            Command::Pr {
                command: PrCommand::Status(_)
            }
        ));
    }

    #[test]
    fn pr_merge_takes_one_method_and_one_worktree_choice() {
        let Command::Pr {
            command: PrCommand::Merge(a),
        } = parse(&[
            "vett",
            "pr",
            "merge",
            "fix-login",
            "--squash",
            "--remove-worktree",
            "--delete-branch",
        ])
        else {
            panic!("not pr merge");
        };
        assert_eq!(a.target, "fix-login");
        assert!(a.squash && !a.merge && !a.rebase);
        assert!(a.remove_worktree && a.delete_branch && !a.force);
        assert!(Cli::try_parse_from(["vett", "pr", "merge", "7", "--squash", "--rebase"]).is_err());
        assert!(
            Cli::try_parse_from([
                "vett",
                "pr",
                "merge",
                "7",
                "--remove-worktree",
                "--keep-worktree"
            ])
            .is_err()
        );
        assert!(Cli::try_parse_from(["vett", "pr", "merge"]).is_err());

        let Command::Pr {
            command: PrCommand::Merge(a),
        } = parse(&[
            "vett",
            "pr",
            "merge",
            "7",
            "--dry-run",
            "--stack",
            "--force",
        ])
        else {
            panic!("not pr merge");
        };
        assert!(a.dry_run && a.stack && a.force);
    }

    #[test]
    fn task_new_pr_needs_no_name_and_no_base() {
        let Command::Task {
            command: super::TaskCommand::New(a),
        } = parse(&["vett", "task", "new", "--pr", "21"])
        else {
            panic!("not task new");
        };
        assert_eq!(a.pr.as_deref(), Some("21"));
        assert_eq!(a.name, None);
        assert!(
            Cli::try_parse_from(["vett", "task", "new", "--pr", "21", "--base", "main"]).is_err()
        );
        assert!(Cli::try_parse_from(["vett", "task", "new"]).is_err());
        assert!(
            Cli::try_parse_from(["vett", "task", "new", "--pr", "21", "--from-issue", "42"])
                .is_err()
        );
    }
}

pub const AUTHOR_HELP: &str = "\
The agent (the project's agent.pr_issue.* settings) writes what --title and --body-file leave
out. On a terminal the draft opens in your editor (first line: the title) and vett asks before
creating anything; elsewhere pass --yes.";

/// The agent that drafts the text.
#[derive(Debug, Args, Default, Clone, PartialEq, Eq)]
pub struct AuthorArgs {
    /// The agent: `claude` or `codex`
    #[arg(long, value_name = "AGENT", value_parser = clap::builder::PossibleValuesParser::new(["claude", "codex"]))]
    pub agent: Option<String>,
    /// The model (default: the project's `agent.pr_issue.model`)
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,
    /// Effort level (default: the project's `agent.pr_issue.effort`)
    #[arg(long, value_name = "LEVEL", value_parser = clap::builder::PossibleValuesParser::new(EFFORTS))]
    pub effort: Option<String>,
    /// Do not open the editor or ask; copy the linked issue's milestone and labels
    #[arg(long)]
    pub yes: bool,
    /// Run the agent even past `cost.daily_cap_usd` (otherwise refused with exit 4)
    #[arg(long)]
    pub force_over_cap: bool,
}

#[derive(Debug, Args)]
pub struct PrCreateArgs {
    /// The task (slug, id or branch)
    pub task: String,
    /// Project of the task (name, id, root or owner/name)
    #[arg(long)]
    pub project: Option<String>,
    /// Open it as a draft
    #[arg(long)]
    pub draft: bool,
    /// The base branch (default: the task's)
    #[arg(long)]
    pub base: Option<String>,
    #[arg(long)]
    pub title: Option<String>,
    /// Read the body from FILE
    #[arg(long, value_name = "FILE")]
    pub body_file: Option<PathBuf>,
    #[command(flatten)]
    pub author: AuthorArgs,
}

#[derive(Debug, Args)]
pub struct IssueCreateArgs {
    /// Project (name, id, root or owner/name); default: the current directory's
    #[arg(long)]
    pub project: Option<String>,
    #[arg(long)]
    pub title: Option<String>,
    /// Read the body from FILE
    #[arg(long, value_name = "FILE")]
    pub body_file: Option<PathBuf>,
    /// An existing milestone (title)
    #[arg(long)]
    pub milestone: Option<String>,
    /// An existing label; repeatable
    #[arg(long = "label", value_name = "LABEL")]
    pub labels: Vec<String>,
    /// The Status on the project's board (`[projects."owner/name"] board`)
    #[arg(long)]
    pub status: Option<String>,
    /// Make it a sub-issue of issue N (same repository)
    #[arg(long, value_name = "N")]
    pub parent: Option<u64>,
    /// Mark it blocked by issue N (same repository); repeatable
    #[arg(long, value_name = "N")]
    pub blocked_by: Vec<u64>,
    /// Draft it from a review's comment (with --comment)
    #[arg(long, value_name = "RUN", requires = "comment")]
    pub from_review: Option<String>,
    /// The comment's number, as `vett review show` lists it
    #[arg(long, value_name = "N", requires = "from_review")]
    pub comment: Option<usize>,
    /// A rough description for the agent to write up
    #[arg(short = 'p', long = "prompt", value_name = "TEXT")]
    pub description: Option<String>,
    #[command(flatten)]
    pub author: AuthorArgs,
}

pub const PACKAGE_HELP: &str = "\
Packages are programs that add tabs and functions to vett. They live in
<config>/packages/<name>/ and load when vett.ron lists them and you have approved them.

A package is NOT sandboxed: it runs as you and can do anything you can. Its permissions only
limit what it may ask vett to do. A changed binary, or new permissions, must be approved
again with `vett package trust`.

Examples:
  vett package add ./reviews --binary target/release/vett-reviews
  vett package list
  vett package trust reviews
  vett package remove reviews --purge";

#[derive(Debug, Subcommand)]
pub enum PackageCommand {
    /// Installed packages and their state
    List,
    /// Install the package in a directory holding package.ron, then ask to approve it
    Add {
        dir: PathBuf,
        /// The built executable, when it is not beside package.ron
        #[arg(long, value_name = "PATH")]
        binary: Option<PathBuf>,
        /// Limit it to this project: name, root path or owner/name (repeatable)
        #[arg(long, value_name = "PROJECT")]
        project: Vec<String>,
        /// Install over an already installed package (its config.ron is kept)
        #[arg(long)]
        replace: bool,
        /// Approve without asking (the summary is still printed)
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Unlist a package and forget its approval
    Remove {
        name: String,
        /// Also delete its directory, including its config.ron
        #[arg(long)]
        purge: bool,
    },
    /// Approve the package's current binary and permissions
    Trust {
        name: String,
        /// Approve without asking (the summary is still printed)
        #[arg(long, short = 'y')]
        yes: bool,
        /// Withdraw the approval instead: the package stops
        #[arg(long, conflicts_with = "yes")]
        revoke: bool,
    },
    /// Make the daemon read vett.ron, manifests and approvals again
    Reload,
}

pub const TRUST_HELP: &str = "\
Project packages live in <repo>/.vett/lua/<package>/init.luau. They load only after you trust
the project, and only while .vett/ is byte-for-byte what you trusted: any change withdraws
trust until you run `vett trust` again. Untrusted code is never given primitives: showing a
project only reads what its packages declare.

Capabilities: forge_read, forge_write, vcs_read, vcs_write, store_read, store_write, fs_read,
fs_write, agent, build, exec, plugin, ui; groups: read, write, all. Trusted projects always
get read-only access; --grant adds to it.

Examples:
  vett trust                                  show this repo's packages and trust status
  vett trust --grant exec,fs_write --allow-exec make
  vett trust --grant none --yes               trust read-only, without asking
  vett trust --revoke
  vett trust --list";

pub const RUN_HELP: &str = "\
Without --dry-run, the daemon previews the command first. If it would make destructive
changes, they are shown and you are asked to confirm (on a terminal; elsewhere the command
is refused). --yes runs unattended instead: nobody confirms, so destructive calls run only
when the package lists them under `confirm_free`, and fail otherwise.

--arg values are typed: true/false, null, numbers, JSON starting with { [ or \" (so
--arg 'id=\"42\"' is the string 42); anything else is a string. --arg overrides keys from
--args-json.";

#[derive(Debug, Args)]
pub struct TrustArgs {
    /// The project (default: the repository of the current directory)
    pub path: Option<PathBuf>,
    /// Trust the tree as it is now, granting these capabilities (comma-separated; `none` for read-only)
    #[arg(long, value_name = "CAPS", conflicts_with_all = ["revoke", "list"])]
    pub grant: Option<String>,
    /// Trust the tree, and let `vett.exec` run this program (repeatable)
    #[arg(long = "allow-exec", value_name = "PROGRAM", conflicts_with_all = ["revoke", "list"])]
    pub allow_exec: Vec<String>,
    /// Forget the project's trust: its packages stop loading
    #[arg(long, conflicts_with = "list")]
    pub revoke: bool,
    /// List every trusted project
    #[arg(long, conflicts_with = "path")]
    pub list: bool,
    /// Trust without asking (the summary is still printed)
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// The command, as `vett lua list` shows it
    pub command: String,
    /// An argument as key=value (repeatable; values are typed, see below)
    #[arg(long, value_name = "KEY=VALUE")]
    pub arg: Vec<String>,
    /// Arguments as one JSON object
    #[arg(long = "args-json", value_name = "JSON")]
    pub args_json: Option<String>,
    /// Only preview: show what it would change, change nothing
    #[arg(long, conflicts_with = "yes")]
    pub dry_run: bool,
    /// Run unattended, without confirming: destructive calls need the package's `confirm_free`
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Debug, Subcommand)]
pub enum LuaCommand {
    /// Check packages: local package directories, or (without paths) what the daemon loaded
    ///
    /// Exits with status 1 when there are errors.
    Check {
        /// Package directories, or directories of packages
        paths: Vec<PathBuf>,
    },
    /// Loaded packages: layer, granted capabilities, tabs, commands and views
    List,
    /// Reload every package in the daemon (and read trust again)
    Reload,
    /// Write vett's first-party packages into your package directory (<config>/lua)
    ///
    /// Files you have not edited are replaced by this vett's versions; your edits are kept
    /// and listed. Writes the root file (init.luau, which packages load and which tabs
    /// show) only if there is none. Run `vett lua reload` afterwards for a running daemon.
    Sync {
        /// Show what would change; write nothing
        #[arg(long)]
        dry_run: bool,
        /// Replace these packages' files even where you edited them
        #[arg(long, value_name = "PACKAGE", num_args = 1..)]
        force: Vec<String>,
    },
    /// Run `*_test.luau` files with the `vett.test` harness and fake primitives
    ///
    /// No daemon is used: every primitive is a fake the test sets with
    /// `vett.test.fake(name, fn_or_value)`. Exits with status 1 when a case fails.
    #[command(after_help = LUA_TEST_HELP)]
    Test {
        /// Package directories, or directories of packages (default: this repo's .vett/lua, else .)
        paths: Vec<PathBuf>,
    },
}

pub const LUA_TEST_HELP: &str = "\
In a test file, vett.test has:
  case(name, fn)                 a test case; cases run in order
  fake(primitive, fn_or_value)   what a primitive returns (top level: every case; in a case: that case)
  calls(primitive)               the arguments of each live call in this case
  eq(got, want[, msg])           deep equality, failing with a diff; ok(v[, msg])
  call(fn, args[, opts])         call a package function (`pkg.name`)
  run(command, args[, opts])     run a command; opts: { dry_run = true, unattended = true }
  call_export(kind, name, path, args[, opts]), export(kind, name), emit(kind, payload)
  journal(), logs()              mutating calls and previews in this case; vett.log lines

Example (tools/list_test.luau):
  vett.test.fake(\"pr.list\", function(args) return { items = {} } end)
  vett.test.case(\"empty\", function()
    vett.test.eq(vett.test.run(\"open_prs\", {}), { count = 0 })
    vett.test.eq(#vett.test.calls(\"pr.list\"), 1)
  end)";

#[derive(Debug, Subcommand)]
pub enum ApiCommand {
    /// Write the Luau declarations (`vett.d.luau`) of every primitive
    Stubs {
        /// Write to this file (default: stdout)
        #[arg(long, short = 'o', value_name = "FILE")]
        output: Option<PathBuf>,
    },
}

#[derive(Debug, Args)]
pub struct JournalArgs {
    /// Only entries after this sequence number
    #[arg(long, default_value_t = 0)]
    pub after: u64,
    /// At most this many (newest kept; default 200)
    #[arg(long)]
    pub limit: Option<u32>,
    /// Keep printing new entries (checks every second; JSON lines with --json)
    #[arg(long)]
    pub follow: bool,
}
