//! Fixtures and helpers for unit and rendering tests.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use vett_api::{
    BuildDto, BuildLogDto, DraftCommentDto, ErrorCode, EventDto, ListDto, PullRequestDto,
    ReviewDraftDto, ReviewDto, ReviewRefDto, ReviewRequestDto, SettingDto, SettingsDto, StatusDto,
    TaskDto, WarningDto,
};

use crate::app::{App, update};
use crate::effect::Effect;
use crate::msg::{Loaded, Msg};
use crate::ui;

pub const WALL: &str = "2026-11-26T12:00:00Z";

/// An app whose first fetches all answered with the fixtures below, on the dashboard.
pub fn app() -> App {
    let mut app = app_fresh();
    app.init();
    for loaded in [
        Loaded::Status(status()),
        Loaded::Builds(builds()),
        Loaded::Reviews(reviews()),
        Loaded::Tasks(tasks()),
    ] {
        update(&mut app, Msg::Loaded(loaded));
    }
    app
}

/// An app before anything was fetched.
pub fn app_fresh() -> App {
    let mut app = App::new(Instant::now(), WALL.parse().unwrap());
    // Tests must never write capture bundles into the real user directory.
    app.captures_dir = Some(test_captures_dir());
    app
}

/// A per-process scratch directory for capture bundles written by tests.
pub fn test_captures_dir() -> std::path::PathBuf {
    static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    DIR.get_or_init(|| tempfile::tempdir().expect("temp dir"))
        .path()
        .join("captures")
}

pub fn key(c: char) -> Msg {
    code(KeyCode::Char(c))
}

pub fn code(code: KeyCode) -> Msg {
    Msg::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

pub fn ctrl(c: char) -> Msg {
    Msg::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
}

/// A mouse event at `(x, y)` arriving `at`.
pub fn mouse_at(kind: MouseEventKind, x: u16, y: u16, at: Instant) -> Msg {
    Msg::Mouse {
        event: MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        },
        at,
    }
}

/// A left click at `(x, y)`, now.
pub fn click(x: u16, y: u16) -> Msg {
    mouse_at(
        MouseEventKind::Down(MouseButton::Left),
        x,
        y,
        Instant::now(),
    )
}

/// The pointer moving to `(x, y)` with no button down.
pub fn pointer(x: u16, y: u16) -> Msg {
    mouse_at(MouseEventKind::Moved, x, y, Instant::now())
}

pub fn wheel_down(x: u16, y: u16) -> Msg {
    mouse_at(MouseEventKind::ScrollDown, x, y, Instant::now())
}

pub fn wheel_up(x: u16, y: u16) -> Msg {
    mouse_at(MouseEventKind::ScrollUp, x, y, Instant::now())
}

/// The screen line `y` as text.
pub fn line_text(buffer: &ratatui::buffer::Buffer, y: u16) -> String {
    (0..buffer.area.width)
        .map(|x| buffer[(x, y)].symbol())
        .collect()
}

/// Where `text` first shows on screen (its first cell), top to bottom.
pub fn find_text(buffer: &ratatui::buffer::Buffer, text: &str) -> Option<(u16, u16)> {
    (0..buffer.area.height).find_map(|y| {
        let cells: Vec<&str> = (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol())
            .collect();
        let wanted: Vec<String> = text.chars().map(String::from).collect();
        cells
            .windows(wanted.len())
            .position(|w| w.iter().zip(&wanted).all(|(a, b)| a == b))
            .map(|x| (u16::try_from(x).unwrap(), y))
    })
}

/// The foreground colour where `text` first shows on screen.
pub fn fg_of(buffer: &ratatui::buffer::Buffer, text: &str) -> ratatui::style::Color {
    let (x, y) = find_text(buffer, text).unwrap_or_else(|| panic!("{text} not on screen"));
    buffer[(x, y)].fg
}

/// Types `text` key by key.
pub fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        update(app, key(c));
    }
}

/// Advances the app's clock by `by`.
pub fn tick(app: &mut App, by: Duration) -> Vec<Effect> {
    let now = app.now + by;
    let wall = app.wall;
    update(app, Msg::Tick { now, wall })
}

/// The screen's cells.
pub fn render_buffer(app: &App, width: u16, height: u16) -> ratatui::buffer::Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| ui::draw(app, f)).unwrap();
    terminal.backend().buffer().clone()
}

/// Every cell showing `symbol`, as `(x, y, fg)`.
pub fn find_symbol(
    buffer: &ratatui::buffer::Buffer,
    symbol: &str,
) -> Vec<(u16, u16, ratatui::style::Color)> {
    let mut found = Vec::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            if buffer[(x, y)].symbol() == symbol {
                found.push((x, y, buffer[(x, y)].fg));
            }
        }
    }
    found
}

/// The screen as text, one line per row.
pub fn render(app: &App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| ui::draw(app, f)).unwrap();
    let buffer = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            out.push_str(buffer[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

pub fn status() -> StatusDto {
    StatusDto {
        version: "0.2.0".into(),
        pid: 42,
        started_at: "2026-11-26T10:00:00Z".into(),
        uptime_secs: 7200,
        projects: 1,
        socket: "/run/vett.sock".into(),
        builds_running: 1,
        builds_queued: 1,
        reviews_running: 1,
        reviews_queued: 0,
        review_queue: Vec::new(),
        reviews_drafted: 1,
        keep_awake: vett_api::KeepAwakeDto::default(),
        remotes: Vec::new(),
        recovered: vett_api::RecoveredDto::default(),
        github: None,
        update: None,
        restart_pending: false,
    }
}

pub fn build(short: &str, state: &str) -> BuildDto {
    BuildDto {
        id: format!("build-{short}"),
        short_id: short.into(),
        project: Some("vett".into()),
        task: None,
        command: "cargo test".into(),
        cwd: "/src/trd".into(),
        priority: "interactive".into(),
        state: state.into(),
        requested_by: "cli".into(),
        queued_at: "2026-11-26T11:50:00Z".into(),
        started_at: None,
        finished_at: None,
        exit_code: None,
        reason: None,
        log: format!("/logs/{short}.log"),
        waiting: None,
        target: "local".into(),
        ran_on: "local".into(),
        fallback: None,
    }
}

/// Newest first, as the daemon lists them: a finished build, a queued one, a running one.
pub fn builds() -> Vec<BuildDto> {
    let mut failed = build("fin00003", "failed");
    failed.exit_code = Some(2);
    failed.finished_at = Some("2026-11-26T11:58:00Z".into());
    let mut queued = build("que00002", "queued");
    queued.queued_at = "2026-11-26T11:55:00Z".into();
    queued.waiting = Some("waiting for a slot".into());
    vec![failed, queued, build("run00001", "running")]
}

pub fn log_chunk(offset: u64, data: &str, finished: bool) -> BuildLogDto {
    BuildLogDto {
        offset,
        next_offset: offset + data.len() as u64,
        data: data.into(),
        finished,
        state: if finished { "succeeded" } else { "running" }.into(),
    }
}

pub fn review(short: &str, state: &str, repo: &str, number: u64) -> ReviewDto {
    ReviewDto {
        id: format!("review-{short}"),
        short_id: short.into(),
        project: "vett".into(),
        project_id: "p1".into(),
        repo: repo.into(),
        number,
        title: format!("PR {number}"),
        author: "alice".into(),
        url: format!("https://github.com/{repo}/pull/{number}"),
        base_ref: "main".into(),
        head_sha: "abc".into(),
        effort: "medium".into(),
        state: state.into(),
        reason: None,
        queued_at: "2026-11-26T11:00:00Z".into(),
        started_at: None,
        finished_at: None,
        posted_at: None,
        log: String::new(),
        draft: None,
        guide: None,
        model: None,
        priority: "normal".into(),
        cost_usd: None,
        agents: 1,
        too_large: None,
        interruptions: 0,
    }
}

pub fn comment(
    path: &str,
    line: u32,
    severity: &str,
    body: &str,
    included: bool,
) -> DraftCommentDto {
    DraftCommentDto {
        path: path.into(),
        line,
        side: "right".into(),
        body: body.into(),
        severity: severity.into(),
        included,
    }
}

/// The draft of `rev00001`: request changes, two comments (the second excluded).
pub fn draft() -> ReviewDraftDto {
    ReviewDraftDto {
        verdict: "request_changes".into(),
        summary: "Two problems.\nSee inline.".into(),
        comments: vec![
            comment(
                "src/lib.rs",
                3,
                "major",
                "This panics on empty input.",
                true,
            ),
            comment("src/main.rs", 9, "nit", "Typo in a name.", false),
        ],
    }
}

pub fn reviews() -> Vec<ReviewDto> {
    let mut drafted = review("rev00001", "drafted", "o/b", 7);
    drafted.draft = Some(draft());
    vec![
        drafted,
        review("rev00002", "running", "o/a", 3),
        review("rev00003", "posted", "o/a", 1),
    ]
}

pub fn task(slug: &str, status: &str) -> TaskDto {
    TaskDto {
        id: format!("task-{slug}"),
        project: "vett".into(),
        project_id: "p1".into(),
        repo: "o/a".into(),
        name: slug.into(),
        slug: slug.into(),
        kind: "dev".into(),
        owner: None,
        pr_number: None,
        issue: None,
        branch: format!("vett/{slug}"),
        base: "main".into(),
        worktree: format!("/wt/{slug}"),
        owned_paths: vec![],
        status: status.into(),
        priority: "normal".into(),
        created_at: "2026-11-26T10:00:00Z".into(),
        updated_at: "2026-11-26T10:00:00Z".into(),
    }
}

pub fn tasks() -> Vec<TaskDto> {
    // Both normal: the more recently updated one is listed first.
    let mut fix = task("fix-login", "in_progress");
    fix.updated_at = "2026-11-26T11:00:00Z".into();
    vec![fix, task("docs", "planned")]
}

pub fn agent(pid: u32, started: &str, vett_task: Option<&str>) -> vett_api::AgentDto {
    vett_api::AgentDto {
        pid,
        started: started.into(),
        vett_task: vett_task.map(Into::into),
        launcher: "claude".into(),
        status: None,
    }
}

/// The main checkout (one session, 3 h old), the worktree of `fix-login` (dirty, one session
/// vett launched, 12 min old), the worktree of `docs` (idle) and one of no task (idle).
pub fn worktree_map() -> vett_api::WorktreeMapDto {
    let row = |path: &str, branch: &str, kind: &str, task: Option<&str>, agents| {
        vett_api::WorktreeRowDto {
            project: "vett".into(),
            path: path.into(),
            branch: Some(branch.into()),
            head: "abcdef0123456789".into(),
            detached: false,
            kind: kind.into(),
            task: task.map(Into::into),
            dirty: Some(false),
            missing: false,
            agents: Some(agents),
            suggestion: None,
            suggestion_reason: None,
            pr_number: None,
            pr_state: None,
            task_status: None,
            unpushed: None,
        }
    };
    let mut fix = row(
        "/wt/fix-login",
        "vett/fix-login",
        "task",
        Some("fix-login"),
        vec![agent(11, "2026-11-26T11:48:00Z", Some("fix-login"))],
    );
    fix.dirty = Some(true);
    vett_api::WorktreeMapDto {
        quick: false,
        items: vec![
            row(
                "/repo",
                "main",
                "main",
                None,
                vec![agent(10, "2026-11-26T09:00:00Z", None)],
            ),
            fix,
            row("/wt/docs", "vett/docs", "task", Some("docs"), vec![]),
            row("/wt/scratch", "scratch", "other", None, vec![]),
        ],
        warnings: vec![],
        agents_error: None,
    }
}

pub fn my_prs() -> ListDto<PullRequestDto> {
    ListDto {
        items: vec![PullRequestDto {
            repo: "o/a".into(),
            number: 1,
            title: "Add a thing".into(),
            author: "me".into(),
            state: vett_api::ItemStateDto::Open,
            draft: false,
            url: "https://github.com/o/a/pull/1".into(),
            head_ref: "add-thing".into(),
            base_ref: "main".into(),
            milestone: Some("v2.1".into()),
            labels: vec!["bug".into()],
            updated_at: "2026-11-26T11:00:00Z".into(),
            board_status: Some(board("In Review", "PURPLE")),
            review_status: Some(vett_api::ReviewStatusDto {
                status: "approved".into(),
                comments: 2,
                changes_requested_by: Vec::new(),
                approved_by: vec!["carol".into()],
                pending_from: Vec::new(),
            }),
            mergeable: "mergeable".into(),
            ci_status: None,
            unresolved_threads: Some(2),
        }],
        warnings: vec![],
    }
}

/// A board Status on the `Roadmap` project.
pub fn board(name: &str, color: &str) -> vett_api::BoardStatusDto {
    vett_api::BoardStatusDto {
        project: "Roadmap".into(),
        name: name.into(),
        color: color.into(),
    }
}

/// A warning that the board Status of `repo` could not be fetched.
pub fn board_warning(repo: &str) -> WarningDto {
    WarningDto {
        repo: repo.into(),
        code: ErrorCode::Internal,
        message: "board status unavailable: gh failed: INSUFFICIENT_SCOPES".into(),
        hint: Some("run `gh auth refresh -s project`".into()),
        board: true,
    }
}

pub fn request(repo: &str, number: u64, title: &str) -> ReviewRequestDto {
    ReviewRequestDto {
        project: "vett".into(),
        project_id: "p1".into(),
        repo: repo.into(),
        number,
        title: title.into(),
        author: "bob".into(),
        url: format!("https://github.com/{repo}/pull/{number}"),
        base_ref: "main".into(),
        head_ref: "fix".into(),
        head_sha: "abc".into(),
        updated_at: "2026-11-25T12:00:00Z".into(),
        is_draft: false,
        milestone: None,
        labels: vec![],
        review: None,
        board_status: None,
        review_status: None,
        mergeable: "unknown".into(),
        ci_status: None,
    }
}

pub fn requests() -> ListDto<ReviewRequestDto> {
    let mut first = request("o/b", 7, "Fix the bug");
    first.review = Some(ReviewRefDto {
        id: "review-rev00001".into(),
        short_id: "rev00001".into(),
        state: "drafted".into(),
    });
    first.board_status = Some(board("Backlog", "GREEN"));
    first.review_status = Some(vett_api::ReviewStatusDto {
        status: "changes_requested".into(),
        comments: 0,
        changes_requested_by: vec!["bob".into()],
        approved_by: Vec::new(),
        pending_from: Vec::new(),
    });
    ListDto {
        items: vec![first, request("o/b", 8, "Another one")],
        warnings: vec![WarningDto {
            repo: "o/c".into(),
            code: ErrorCode::Unavailable,
            message: "gh failed".into(),
            hint: None,
            board: false,
        }],
    }
}

pub fn event(seq: u64, kind: &str) -> EventDto {
    EventDto {
        seq,
        at: "2026-11-26T11:59:00Z".into(),
        kind: kind.into(),
        project: Some("vett".into()),
        payload: serde_json::json!({}),
    }
}

pub fn milestone(
    repo: &str,
    number: u64,
    title: &str,
    open: u64,
    closed: u64,
) -> vett_api::MilestoneDto {
    let total = open + closed;
    vett_api::MilestoneDto {
        repo: repo.into(),
        number,
        title: title.into(),
        description: String::new(),
        state: vett_api::MilestoneStateDto::Open,
        due_on: Some("2026-12-15T08:00:00Z".into()),
        open_issues: open,
        closed_issues: closed,
        percent_complete: (closed * 100)
            .checked_div(total)
            .map_or(0, |p| u8::try_from(p).unwrap()),
        url: format!("https://github.com/{repo}/milestone/{number}"),
        open_high_priority: None,
    }
}

/// `o/a`: v2.1 (open, 25%), v2.2 (open), v1.0 (closed).
pub fn milestones() -> ListDto<vett_api::MilestoneDto> {
    let mut old = milestone("o/a", 1, "v1.0", 0, 4);
    old.state = vett_api::MilestoneStateDto::Closed;
    old.due_on = None;
    ListDto {
        items: vec![
            milestone("o/a", 3, "v2.1", 3, 1),
            milestone("o/a", 4, "v2.2", 0, 0),
            old,
        ],
        warnings: vec![],
    }
}

/// The items of `o/a` milestone 3: issue #1613 (labels wip, `In Progress` on the board) and
/// closed issue #9 (on no board).
pub fn milestone_items() -> Vec<vett_api::ForgeItemDto> {
    let item = |kind, number: u64, title: &str, state, labels: &[&str]| vett_api::ForgeItemDto {
        repo: "o/a".into(),
        kind,
        number,
        title: title.into(),
        author: "carol".into(),
        state,
        url: format!("https://github.com/o/a/issues/{number}"),
        milestone: Some("v2.1".into()),
        labels: labels.iter().map(ToString::to_string).collect(),
        updated_at: "2026-11-26T11:00:00Z".into(),
        body: String::new(),
        linked_prs: Vec::new(),
        board_status: None,
        parent: None,
        blocked_by: Vec::new(),
    };
    let mut issue = item(
        vett_api::ItemKindDto::Issue,
        1613,
        "Crash on start",
        vett_api::ItemStateDto::Open,
        &["wip"],
    );
    issue.board_status = Some(board("In Progress", "YELLOW"));
    vec![
        issue,
        item(
            vett_api::ItemKindDto::Issue,
            9,
            "Fix the typo",
            vett_api::ItemStateDto::Closed,
            &[],
        ),
    ]
}

/// `items` as the milestone items route returns them, without warnings.
pub fn items_list(items: Vec<vett_api::ForgeItemDto>) -> ListDto<vett_api::ForgeItemDto> {
    ListDto {
        items,
        warnings: vec![],
    }
}

/// Labels of `o/a`.
pub fn labels() -> Vec<vett_api::LabelDto> {
    let label = |name: &str, color: &str, description: &str| vett_api::LabelDto {
        repo: "o/a".into(),
        name: name.into(),
        color: color.into(),
        description: description.into(),
    };
    vec![
        label("bug", "d73a4a", "Something is broken"),
        label("docs", "0075ca", ""),
        label("wip", "fbca04", "Work in progress"),
    ]
}

/// One setting as the daemon reports it.
pub fn setting_dto(key: &str, section: &str, kind: &str, value: serde_json::Value) -> SettingDto {
    SettingDto {
        key: key.into(),
        section: section.into(),
        kind: kind.into(),
        value: value.clone(),
        source: "system".into(),
        from_config: false,
        inherited: value.clone(),
        inherited_source: "system".into(),
        default: value,
        default_hint: None,
        choices: if kind == "enum" {
            ["", "low", "medium", "high", "xhigh", "max"]
                .map(String::from)
                .to_vec()
        } else {
            Vec::new()
        },
        min: None,
        max: None,
        description: format!("about {key}"),
    }
}

/// Settings of every type, at their defaults; `project` (`id`, `name`, `root`) for a
/// project's scope.
pub fn settings_dto(project: Option<(&str, &str, &str)>) -> SettingsDto {
    use serde_json::json;
    let mut editor = setting_dto("apps.editor", "apps", "command", serde_json::Value::Null);
    editor.default_hint = Some("$VISUAL, $EDITOR, vi".into());
    SettingsDto {
        scope: project.map_or("global", |p| p.1).into(),
        project_id: project.map(|p| p.0.into()),
        project_root: project.map(|p| p.2.into()),
        settings: vec![
            setting_dto("context.review", "context", "files", json!([])),
            setting_dto("context.launch", "context", "files", json!([])),
            setting_dto("agent.review.effort", "agents", "enum", json!("medium")),
            setting_dto("agent.review.model", "agents", "text", json!("")),
            setting_dto("agent.launch.effort", "agents", "enum", json!("")),
            setting_dto("agent.launch.model", "agents", "text", json!("")),
            setting_dto(
                "agent.launch.permission_mode",
                "agents",
                "enum",
                json!("default"),
            ),
            editor,
            setting_dto("apps.browser", "apps", "command", serde_json::Value::Null),
            setting_dto(
                "open_in_browser.after_review_post",
                "toggles",
                "bool",
                json!(false),
            ),
            setting_dto("confirm.bulk", "toggles", "bool", json!(true)),
            setting_dto("refresh.forge_secs", "toggles", "int", json!(30)),
            setting_dto("refresh.reviews_secs", "toggles", "int", json!(10)),
            {
                let mut awake =
                    setting_dto("power.keep_awake", "toggles", "enum", json!("while_busy"));
                awake.choices = ["off", "while_busy", "always"].map(String::from).to_vec();
                awake
            },
            setting_dto("review.max_comments", "reviews", "int", json!(30)),
            setting_dto(
                "notifications.enabled",
                "notifications",
                "bool",
                json!(false),
            ),
            setting_dto(
                "notifications.review_drafted",
                "notifications",
                "bool",
                json!(true),
            ),
            setting_dto(
                "notifications.poll_secs",
                "notifications",
                "int",
                json!(300),
            ),
        ],
        problems: Vec::new(),
    }
}

/// `dto` with `key` set to `value` in its own scope.
pub fn with_setting(mut dto: SettingsDto, key: &str, value: serde_json::Value) -> SettingsDto {
    let own = if dto.project_id.is_some() {
        "project"
    } else {
        "global"
    };
    let s = dto.settings.iter_mut().find(|s| s.key == key).unwrap();
    s.value = value;
    s.source = own.into();
    dto
}

/// A profile or persona entry of a selection catalog.
pub fn selection_entry(name: &str, origin: &str) -> vett_api::SelectionEntryDto {
    vett_api::SelectionEntryDto {
        name: name.into(),
        origin: origin.into(),
        path: format!("/{origin}/{name}.toml"),
        shadowed: false,
        error: None,
    }
}

/// Profiles `fast` (project), a shadowed `fast` (user, hidden), `broken` (user, with an
/// error); persona `terse` (user).
pub fn selection_catalog() -> vett_api::SelectionCatalogDto {
    let mut shadowed = selection_entry("fast", "user");
    shadowed.shadowed = true;
    let mut broken = selection_entry("broken", "user");
    broken.error = Some("bad toml".into());
    vett_api::SelectionCatalogDto {
        profiles: vec![selection_entry("fast", "project"), shadowed, broken],
        personas: vec![selection_entry("terse", "user")],
        defaults: std::collections::BTreeMap::new(),
    }
}

/// A resolved selection with these `(path, origin)` context items.
pub fn resolved(context: &[(&str, &str)]) -> vett_api::ResolvedSelectionDto {
    vett_api::ResolvedSelectionDto {
        profile: None,
        profile_origin: None,
        persona: None,
        model: None,
        effort: None,
        permission_mode: None,
        context: context
            .iter()
            .map(|(path, origin)| vett_api::ContextItemDto {
                path: (*path).into(),
                origin: (*origin).into(),
            })
            .collect(),
        on_fail: "off".into(),
        rebuild_after_fix: false,
    }
}

pub fn board_views() -> ListDto<vett_api::BoardViewsDto> {
    use vett_api::{BoardViewsDto, ProjectViewDto};
    ListDto {
        items: vec![BoardViewsDto {
            repo: "o/a".into(),
            board: 7,
            title: "Roadmap".into(),
            views: vec![
                ProjectViewDto {
                    number: 1,
                    name: "Bugs".into(),
                    filter: Some("label:bug".into()),
                },
                ProjectViewDto {
                    number: 2,
                    name: "Backlog".into(),
                    filter: None,
                },
            ],
        }],
        warnings: vec![],
    }
}

pub fn view_items() -> vett_api::ViewItemsDto {
    use vett_api::{BoardStatusDto, ItemStateDto, ViewItemDto, ViewItemsDto};
    ViewItemsDto {
        items: vec![
            ViewItemDto {
                repo: "o/a".into(),
                number: 1613,
                title: "Crash on start".into(),
                url: "https://github.com/o/a/issues/1613".into(),
                state: ItemStateDto::Open,
                milestone: Some("v2.1".into()),
                labels: vec!["bug".into()],
                who: "ann +1".into(),
                status: Some(board("In Progress", "YELLOW")),
                priority: Some(BoardStatusDto {
                    project: "Roadmap".into(),
                    name: "P1".into(),
                    color: "RED".into(),
                }),
                linked_prs: vec![30, 31],
                parent: None,
                blocked_by: Vec::new(),
            },
            ViewItemDto {
                repo: "o/a".into(),
                number: 9,
                title: "Fix the typo".into(),
                url: "https://github.com/o/a/issues/9".into(),
                state: ItemStateDto::Open,
                milestone: None,
                labels: vec![],
                who: "rep".into(),
                status: None,
                priority: None,
                linked_prs: vec![],
                parent: None,
                blocked_by: Vec::new(),
            },
        ],
    }
}
