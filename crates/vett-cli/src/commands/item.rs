//! Small edits of one pull request or issue on GitHub: draft/ready, labels, milestone.

use vett_api::{ErrorBody, ErrorCode, ItemChangeDto, ItemKindDto, ItemUpdateDto};

use super::CmdResult;
use crate::cli::{ItemLabelArgs, ItemMilestoneArgs, ItemOpenArgs, ItemRefArgs};
use crate::ctx::Ctx;
use crate::output;
use crate::review_fmt::parse_pr_ref;

/// `owner/repo` and number of `N` (in `--project`, else the current directory's project) or
/// `owner/repo#N`.
async fn resolve(
    ctx: &Ctx,
    item: &ItemRefArgs,
    kind: ItemKindDto,
) -> Result<(String, u64), ErrorBody> {
    let noun = match kind {
        ItemKindDto::Pr => "a pull request",
        ItemKindDto::Issue => "an issue",
    };
    let parsed = parse_pr_ref(&item.item).map_err(|_| {
        ErrorBody::new(
            ErrorCode::Usage,
            format!(
                "`{}` is not an {noun}: use `N` or `owner/repo#N`",
                item.item
            )
            .replace("an pull", "a pull"),
        )
    })?;
    let repo = match (parsed.repo, &item.project) {
        (Some(repo), _) => repo,
        (None, Some(project)) => super::review::find_project(ctx, project).await?.repo,
        (None, None) => {
            let id = super::review::current_project(ctx).await?;
            super::review::find_project(ctx, &id).await?.repo
        }
    };
    Ok((repo, parsed.number))
}

fn report(ctx: &Ctx, update: &ItemUpdateDto) {
    if ctx.json {
        output::print_json(update);
        return;
    }
    let what = match &update.change {
        ItemChangeDto::Draft { draft: true } => "is now a draft".to_string(),
        ItemChangeDto::Draft { draft: false } => "is ready for review".to_string(),
        ItemChangeDto::Milestone { milestone: Some(m) } => format!("is in milestone {m}"),
        ItemChangeDto::Milestone { milestone: None } => "is in no milestone".to_string(),
        ItemChangeDto::Labels { add, remove, .. } => {
            let parts: Vec<String> = add
                .iter()
                .map(|l| format!("+{l}"))
                .chain(remove.iter().map(|l| format!("-{l}")))
                .collect();
            format!("labels {}", parts.join(" "))
        }
    };
    out!("{}#{} {what}", update.repo, update.number);
}

/// `vett pr ready` (`draft == false`) and `vett pr draft`.
pub async fn set_draft(ctx: &Ctx, item: ItemRefArgs, draft: bool) -> CmdResult {
    let (repo, number) = resolve(ctx, &item, ItemKindDto::Pr).await?;
    let update = ctx.client.set_pr_draft(&repo, number, draft).await?;
    report(ctx, &update);
    Ok(())
}

pub async fn labels(ctx: &Ctx, kind: ItemKindDto, args: ItemLabelArgs) -> CmdResult {
    if args.add.is_empty() && args.remove.is_empty() {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "nothing to change: pass --add or --remove",
        ));
    }
    let (repo, number) = resolve(ctx, &args.item, kind).await?;
    let update = ctx
        .client
        .edit_labels(&repo, kind, number, &args.add, &args.remove)
        .await?;
    report(ctx, &update);
    Ok(())
}

pub async fn milestone(ctx: &Ctx, kind: ItemKindDto, args: ItemMilestoneArgs) -> CmdResult {
    let (repo, number) = resolve(ctx, &args.item, kind).await?;
    let update = ctx
        .client
        .set_milestone(&repo, kind, number, args.milestone.as_deref())
        .await?;
    report(ctx, &update);
    Ok(())
}

/// `vett pr open` and `vett issue open`.
pub async fn open(ctx: &Ctx, kind: ItemKindDto, args: ItemOpenArgs) -> CmdResult {
    let (repo, number) = resolve(ctx, &args.item, kind).await?;
    let path = match kind {
        ItemKindDto::Pr => "pull",
        ItemKindDto::Issue => "issues",
    };
    let url = format!("https://github.com/{repo}/{path}/{number}");
    // The settings of the item's project (`apps.browser` may be set per project).
    let project = args.item.project.clone().unwrap_or_else(|| repo.clone());
    open_or_print(ctx, Some(&project), &url, args.print).await
}

/// Opens `url` with `apps.browser` (of `project`, else the global setting) unless `print`;
/// always reports it.
pub async fn open_or_print(ctx: &Ctx, project: Option<&str>, url: &str, print: bool) -> CmdResult {
    let opened = if print {
        false
    } else {
        let settings = super::apps::settings(ctx, project).await;
        super::apps::open_url(settings.as_ref(), url)
            .map_err(|e| ErrorBody::internal(e).with_hint("set apps.browser, or use --print"))?;
        true
    };
    if ctx.json {
        output::print_json(&serde_json::json!({ "url": url, "opened": opened }));
    } else if opened {
        out!("Opened {url}");
    } else {
        out!("{url}");
    }
    Ok(())
}
