//! Review guides on the command line: `vett review guide ...`, and choosing a guide per
//! project when `vett review start` runs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use vett_api::{
    ErrorBody, GuideChoiceDto, GuideSelectionDto, ProjectDto, ReviewGuidesDto, ReviewRequestDto,
    routes,
};

use super::CmdResult;
use crate::cli::{GuideAction, ReviewGuideArgs};
use crate::ctx::Ctx;
use crate::output;

/// What `--guide` / `--no-guide` said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuideFlag {
    Unset,
    Path(String),
    NoGuide,
}

/// What `vett review start` does about one project's guide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuideStep {
    /// Nothing: the daemon's default applies (or the flag decided).
    Nothing,
    /// The remembered guide is used; say so.
    Remembered(String),
    /// Ask which guide to use, then whether to always use it.
    Pick,
    /// `--guide` with nothing remembered: ask whether to always use it.
    AskAlways(String),
}

/// Decides, without I/O, what to do for one project. `interactive`: a person can answer.
pub fn guide_step(flag: &GuideFlag, info: &ReviewGuidesDto, interactive: bool) -> GuideStep {
    match (flag, &info.remembered) {
        (GuideFlag::Path(path), None) if interactive => GuideStep::AskAlways(path.clone()),
        (GuideFlag::Unset, Some(GuideChoiceDto::Always { path })) => {
            GuideStep::Remembered(path.clone())
        }
        (GuideFlag::Unset, None) if interactive && !info.candidates.is_empty() => GuideStep::Pick,
        // --no-guide, --guide without asking, a remembered `never`, nothing to pick from.
        _ => GuideStep::Nothing,
    }
}

/// A guide path the user typed, for the project at `root`, as the daemon takes it: an
/// absolute path as is; a relative one relative to the project root, except that one typed
/// from inside the project (`cwd` under `root`) is rebased from there onto the root. A path
/// that so leaves the project comes back absolute, for the daemon to reject.
pub fn rebase(typed: &str, cwd: &Path, root: &Path) -> String {
    use std::path::Component;
    let given = Path::new(typed);
    let Ok(sub) = cwd.strip_prefix(root) else {
        return typed.to_string();
    };
    if given.is_absolute() {
        return typed.to_string();
    }
    let mut parts: Vec<&std::ffi::OsStr> = Vec::new();
    for c in sub.components().chain(given.components()) {
        match c {
            Component::Normal(p) => parts.push(p),
            // A guard would pop as a side effect and fall through to `_` when it succeeds.
            #[allow(clippy::collapsible_match)]
            Component::ParentDir => {
                if parts.pop().is_none() {
                    // Leaves the project: let the daemon say so.
                    return std::path::absolute(cwd.join(given))
                        .map_or_else(|_| typed.to_string(), |p| normalized(&p));
                }
            }
            _ => {}
        }
    }
    parts.iter().collect::<PathBuf>().display().to_string()
}

/// `path` with `.` and `..` resolved lexically.
fn normalized(path: &Path) -> String {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out.display().to_string()
}

/// The registered project the current directory is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Here {
    pub project_id: String,
    pub root: PathBuf,
    pub cwd: PathBuf,
}

impl Here {
    /// The registered project containing the current directory (the innermost), if any.
    pub async fn locate(ctx: &Ctx) -> Result<Option<Self>, ErrorBody> {
        let cwd = super::cwd()?;
        let cwd = std::fs::canonicalize(&cwd).unwrap_or(cwd);
        let projects: Vec<ProjectDto> = ctx.client.get(routes::PROJECTS).await?;
        Ok(projects
            .into_iter()
            .map(|p| {
                let root = PathBuf::from(&p.root);
                (p.id, std::fs::canonicalize(&root).unwrap_or(root))
            })
            .filter(|(_, root)| cwd.starts_with(root))
            .max_by_key(|(_, root)| root.components().count())
            .map(|(project_id, root)| Self {
                project_id,
                root,
                cwd,
            }))
    }

    /// `typed` for `project_id`: rebased when that is this project, else as typed.
    pub fn guide_path(&self, project_id: &str, typed: &str) -> String {
        if project_id == self.project_id {
            rebase(typed, &self.cwd, &self.root)
        } else {
            typed.to_string()
        }
    }
}

/// `typed` for `project_id`, rebased when the current directory is inside that project.
pub fn guide_path(here: Option<&Here>, project_id: &str, typed: &str) -> String {
    here.map_or_else(|| typed.to_string(), |h| h.guide_path(project_id, typed))
}

pub fn flag(guide: Option<&str>, no_guide: bool) -> GuideFlag {
    match (guide, no_guide) {
        (_, true) => GuideFlag::NoGuide,
        (Some(path), false) => GuideFlag::Path(path.to_string()),
        (None, false) => GuideFlag::Unset,
    }
}

/// `owner/repo`-style selectors of the projects a pending start would review: those with a
/// non-draft request last updated at least `older_than` seconds ago.
pub fn pending_projects(
    requests: &[ReviewRequestDto],
    older_than: Option<u64>,
    now_secs: i64,
) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for r in requests {
        let old_enough = older_than.is_none_or(|age| {
            r.updated_at.parse::<jiff::Timestamp>().map_or(true, |t| {
                now_secs - t.as_second() >= i64::try_from(age).unwrap_or(i64::MAX)
            })
        });
        if !r.is_draft && old_enough && !ids.contains(&r.project_id) {
            ids.push(r.project_id.clone());
        }
    }
    ids
}

/// Per-project guide selections for a start, after asking where needed. `projects` are
/// selectors as the request names them; each distinct project is handled once.
/// `here`: the project the current directory is in, against which typed paths are rebased.
pub async fn choose(
    ctx: &Ctx,
    projects: &[String],
    flag: &GuideFlag,
    interactive: bool,
    here: Option<&Here>,
) -> Result<BTreeMap<String, GuideSelectionDto>, ErrorBody> {
    let mut chosen = BTreeMap::new();
    let mut seen = Vec::new();
    for selector in projects {
        let info = ctx.client.review_guides(selector).await?;
        if seen.contains(&info.project_id) {
            continue;
        }
        seen.push(info.project_id.clone());
        let flag = match flag {
            GuideFlag::Path(typed) => GuideFlag::Path(guide_path(here, &info.project_id, typed)),
            other => other.clone(),
        };
        match guide_step(&flag, &info, interactive) {
            GuideStep::Nothing => {}
            GuideStep::Remembered(path) => eprintln!(
                "using review guide {path} for {} (remembered; change with vett review guide)",
                info.project
            ),
            GuideStep::AskAlways(path) => {
                if confirm(&format!(
                    "Always use {path} for reviews in {}?",
                    info.project
                )) {
                    remember(ctx, &info, GuideChoiceDto::Always { path }).await?;
                }
            }
            GuideStep::Pick => {
                // Esc: no guide this time, and nothing to remember.
                let Some(selection) = pick(&info, here)? else {
                    chosen.insert(info.project_id.clone(), GuideSelectionDto::None);
                    continue;
                };
                let (question, choice) = match &selection {
                    GuideSelectionDto::Path(path) => (
                        format!("Always use {path} for reviews in {}?", info.project),
                        GuideChoiceDto::Always { path: path.clone() },
                    ),
                    _ => (
                        format!("Never ask again for {}?", info.project),
                        GuideChoiceDto::Never,
                    ),
                };
                if confirm(&question) {
                    remember(ctx, &info, choice).await?;
                }
                chosen.insert(info.project_id.clone(), selection);
            }
        }
    }
    Ok(chosen)
}

async fn remember(ctx: &Ctx, info: &ReviewGuidesDto, choice: GuideChoiceDto) -> CmdResult {
    let saved = ctx
        .client
        .set_review_guide(&info.project_id, &choice)
        .await?;
    eprintln!("{}", remembered_line(&saved));
    Ok(())
}

fn confirm(question: &str) -> bool {
    dialoguer::Confirm::new()
        .with_prompt(question)
        .default(false)
        .interact_opt()
        .ok()
        .flatten()
        .unwrap_or(false)
}

/// Asks which guide to use: a candidate, none, or another path; `None` on Esc.
fn pick(
    info: &ReviewGuidesDto,
    here: Option<&Here>,
) -> Result<Option<GuideSelectionDto>, ErrorBody> {
    let mut items: Vec<String> = info
        .candidates
        .iter()
        .map(|c| format!("{} ({})", c.path, size(c.size)))
        .collect();
    items.push("none".to_string());
    items.push("other path…".to_string());
    let picked = dialoguer::Select::new()
        .with_prompt(format!("Review guide for {}", info.project))
        .items(&items)
        .default(0)
        .interact_opt()
        .map_err(|e| ErrorBody::internal(format!("cannot ask for a review guide: {e}")))?;
    let n = info.candidates.len();
    Ok(Some(match picked {
        None => return Ok(None),
        Some(i) if i < n => GuideSelectionDto::Path(info.candidates[i].path.clone()),
        Some(i) if i == n + 1 => {
            let path: String = dialoguer::Input::new()
                .with_prompt(format!(
                    "Path to the guide (relative to {})",
                    match here {
                        Some(h) if h.project_id == info.project_id => "the current directory",
                        _ => "the project root",
                    }
                ))
                .interact_text()
                .map_err(|e| ErrorBody::internal(format!("cannot ask for a path: {e}")))?;
            GuideSelectionDto::Path(guide_path(here, &info.project_id, path.trim()))
        }
        Some(_) => GuideSelectionDto::None,
    }))
}

/// `12.3 KiB`, or bytes below 1 KiB.
pub fn size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        #[allow(clippy::cast_precision_loss)]
        let kib = bytes as f64 / 1024.0;
        format!("{kib:.1} KiB")
    }
}

fn remembered_line(info: &ReviewGuidesDto) -> String {
    match &info.remembered {
        Some(GuideChoiceDto::Always { path }) => {
            format!(
                "Reviews in {} will always use the guide {path}.",
                info.project
            )
        }
        Some(GuideChoiceDto::Never) => format!(
            "Reviews in {} use no guide, and vett will not ask again.",
            info.project
        ),
        None => format!(
            "Nothing is remembered for {}: `vett review start` will ask.",
            info.project
        ),
    }
}

/// `vett review guide` without `--json`.
pub fn render_guides(info: &ReviewGuidesDto) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(out, "Review guides of {}:", info.project);
    if info.candidates.is_empty() {
        let _ = writeln!(
            out,
            "  none found (.claude/agents/*review*.md, .vett/prompts/review.md)"
        );
    }
    for c in &info.candidates {
        let _ = writeln!(out, "  {}  ({})", c.path, size(c.size));
    }
    let remembered = match &info.remembered {
        Some(GuideChoiceDto::Always { path }) => format!("always {path}"),
        Some(GuideChoiceDto::Never) => "never (no guide, do not ask)".to_string(),
        None => "nothing (vett review start asks)".to_string(),
    };
    let _ = writeln!(out, "Remembered: {remembered}");
    out
}

pub async fn run(ctx: &Ctx, args: ReviewGuideArgs) -> CmdResult {
    let project = match args.project {
        Some(p) => p,
        None => super::review::current_project(ctx).await?,
    };
    let show = matches!(args.action, None | Some(GuideAction::Forget));
    let info = match args.action {
        None => ctx.client.review_guides(&project).await?,
        Some(GuideAction::Set { path }) => {
            let path = if Path::new(&path).is_absolute() {
                path
            } else {
                let id = ctx.client.review_guides(&project).await?.project_id;
                guide_path(Here::locate(ctx).await?.as_ref(), &id, &path)
            };
            ctx.client
                .set_review_guide(&project, &GuideChoiceDto::Always { path })
                .await?
        }
        Some(GuideAction::Never) => {
            ctx.client
                .set_review_guide(&project, &GuideChoiceDto::Never)
                .await?
        }
        Some(GuideAction::Forget) => ctx.client.forget_review_guide(&project).await?,
    };
    if ctx.json {
        // One DTO on stdout; its `warnings` are in it.
        output::print_json(&info);
        return Ok(());
    }
    for w in &info.warnings {
        eprintln!("warning: {w}");
    }
    if show {
        output::emit_raw(&render_guides(&info));
    } else {
        out!("{}", remembered_line(&info));
    }
    Ok(())
}

/// Whether a start may ask about guides: a person can answer (all three streams are
/// terminals) and `--json` did not ask for no prompts.
pub fn interactive(json: bool) -> bool {
    use std::io::IsTerminal;
    !json
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && std::io::stderr().is_terminal()
}

#[cfg(test)]
mod tests {
    use vett_api::GuideCandidateDto;

    use super::*;

    fn info(remembered: Option<GuideChoiceDto>, candidates: usize) -> ReviewGuidesDto {
        ReviewGuidesDto {
            project: "widget".into(),
            project_id: "p1".into(),
            candidates: (0..candidates)
                .map(|i| GuideCandidateDto {
                    path: format!(".claude/agents/review-{i}.md"),
                    size: 10,
                })
                .collect(),
            remembered,
            warnings: Vec::new(),
        }
    }

    #[allow(clippy::unnecessary_wraps)]
    fn always(p: &str) -> Option<GuideChoiceDto> {
        Some(GuideChoiceDto::Always { path: p.into() })
    }

    #[test]
    fn remembered_choices_are_used_without_asking() {
        let unset = GuideFlag::Unset;
        assert_eq!(
            guide_step(&unset, &info(always("g.md"), 2), true),
            GuideStep::Remembered("g.md".into())
        );
        assert_eq!(
            guide_step(&unset, &info(always("g.md"), 2), false),
            GuideStep::Remembered("g.md".into())
        );
        assert_eq!(
            guide_step(&unset, &info(Some(GuideChoiceDto::Never), 2), true),
            GuideStep::Nothing
        );
    }

    #[test]
    fn asks_only_on_a_terminal_with_candidates_and_nothing_remembered() {
        let unset = GuideFlag::Unset;
        assert_eq!(guide_step(&unset, &info(None, 1), true), GuideStep::Pick);
        assert_eq!(
            guide_step(&unset, &info(None, 1), false),
            GuideStep::Nothing
        );
        assert_eq!(guide_step(&unset, &info(None, 0), true), GuideStep::Nothing);
    }

    #[test]
    fn flags_decide_and_an_explicit_guide_asks_to_remember_it() {
        let path = GuideFlag::Path("x.md".into());
        assert_eq!(
            guide_step(&path, &info(None, 0), true),
            GuideStep::AskAlways("x.md".into())
        );
        assert_eq!(guide_step(&path, &info(None, 0), false), GuideStep::Nothing);
        assert_eq!(
            guide_step(&path, &info(always("g.md"), 0), true),
            GuideStep::Nothing
        );
        let none = GuideFlag::NoGuide;
        assert_eq!(guide_step(&none, &info(None, 3), true), GuideStep::Nothing);
        assert_eq!(
            guide_step(&none, &info(always("g.md"), 3), true),
            GuideStep::Nothing
        );
    }

    #[test]
    fn typed_paths_are_relative_to_the_project_root_unless_absolute() {
        let root = Path::new("/r/widget");
        // At the root, or outside the project: as typed, relative to the root.
        assert_eq!(rebase("g.md", Path::new("/r/widget"), root), "g.md");
        assert_eq!(rebase("a/g.md", Path::new("/elsewhere"), root), "a/g.md");
        assert_eq!(rebase("a/g.md", Path::new("/r/widgets"), root), "a/g.md");
        // From a subdirectory: rebased onto the root, `.` and `..` resolved.
        assert_eq!(
            rebase("../.claude/agents/r.md", Path::new("/r/widget/src"), root),
            ".claude/agents/r.md"
        );
        assert_eq!(
            rebase("./x/../g.md", Path::new("/r/widget/src/deep"), root),
            "src/deep/g.md"
        );
        // Leaving the project: absolute, so the daemon rejects it as outside.
        assert_eq!(
            rebase("../../o.md", Path::new("/r/widget/src"), root),
            "/r/o.md"
        );
        // Absolute stays absolute.
        assert_eq!(
            rebase("/abs/g.md", Path::new("/r/widget/src"), root),
            "/abs/g.md"
        );
    }

    #[test]
    fn here_rebases_only_for_its_own_project() {
        let here = Here {
            project_id: "p1".into(),
            root: "/r/widget".into(),
            cwd: "/r/widget/src".into(),
        };
        assert_eq!(here.guide_path("p1", "../g.md"), "g.md");
        assert_eq!(here.guide_path("p2", "../g.md"), "../g.md");
        let none: Option<&Here> = None;
        assert_eq!(guide_path(none, "p1", "../g.md"), "../g.md");
    }

    #[test]
    fn pending_projects_are_the_distinct_old_enough_non_draft_ones() {
        let req = |project: &str, updated: &str, draft: bool| -> ReviewRequestDto {
            serde_json::from_value(serde_json::json!({
                "project": project, "project_id": project, "repo": "a/b", "number": 1,
                "title": "t", "author": "a", "url": "u", "base_ref": "main", "head_ref": "h",
                "head_sha": "s", "updated_at": updated, "is_draft": draft, "review": null
            }))
            .unwrap()
        };
        let now = "2026-11-26T12:00:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_second();
        let reqs = vec![
            req("a", "2026-11-26T08:00:00Z", false),
            req("a", "2026-11-26T11:59:00Z", false),
            req("b", "2026-11-26T11:59:00Z", false),
            req("c", "2026-11-20T00:00:00Z", true),
        ];
        assert_eq!(pending_projects(&reqs, None, now), vec!["a", "b"]);
        assert_eq!(pending_projects(&reqs, Some(3600), now), vec!["a"]);
    }

    #[test]
    fn guides_render_with_sizes_and_the_remembered_choice() {
        let mut i = info(always(".claude/agents/review-0.md"), 1);
        i.candidates[0].size = 73 * 1024;
        let text = render_guides(&i);
        assert!(
            text.contains(".claude/agents/review-0.md  (73.0 KiB)"),
            "{text}"
        );
        assert!(
            text.contains("Remembered: always .claude/agents/review-0.md"),
            "{text}"
        );
        let text = render_guides(&info(None, 0));
        assert!(text.contains("none found"), "{text}");
        assert!(text.contains("vett review start asks"), "{text}");
        assert_eq!(size(512), "512 B");
    }
}
