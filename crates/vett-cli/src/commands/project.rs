use vett_api::{ProjectDto, RegisterProjectReq, routes};

use super::{CmdResult, cwd};
use crate::cli::ProjectCommand;
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, command: ProjectCommand) -> CmdResult {
    match command {
        ProjectCommand::Add { path } => {
            let base = cwd()?;
            let path = std::path::absolute(base.join(path.unwrap_or_default()))
                .map_err(|e| vett_api::ErrorBody::internal(e.to_string()))?;
            let project: ProjectDto = ctx
                .client
                .post(
                    routes::PROJECTS,
                    &RegisterProjectReq {
                        path: path.display().to_string(),
                    },
                )
                .await?;
            if ctx.json {
                output::print_json(&project);
            } else if project.repo.is_empty() {
                out!("Registered {} (local) at {}", project.name, project.root);
            } else {
                out!(
                    "Registered {} ({}) at {}",
                    project.name,
                    project.repo,
                    project.root
                );
            }
        }
        ProjectCommand::List => {
            let projects: Vec<ProjectDto> = ctx.client.get(routes::PROJECTS).await?;
            output::projects(ctx.json, &projects);
        }
        ProjectCommand::Remove { project } => {
            let removed: ProjectDto = ctx.client.delete(&routes::project(&project)).await?;
            if ctx.json {
                output::print_json(&removed);
            } else if removed.repo.is_empty() {
                out!("Removed {} (local)", removed.name);
            } else {
                out!("Removed {} ({})", removed.name, removed.repo);
            }
        }
    }
    Ok(())
}
