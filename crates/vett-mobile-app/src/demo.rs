//! Canned daemon replies, until the remote transport exists (plan milestone 2).

use vett_api::{ProjectDto, TaskDto};

pub fn projects() -> Vec<ProjectDto> {
    ["vett-rs", "website"]
        .into_iter()
        .map(|name| ProjectDto {
            id: name.to_string(),
            name: name.to_string(),
            root: format!("/home/dev/{name}"),
            repo: format!("demo/{name}"),
            default_branch: "main".to_string(),
            registered_at: "2026-12-01T00:00:00Z".to_string(),
        })
        .collect()
}

pub fn tasks() -> Vec<TaskDto> {
    [
        (
            "vett-rs",
            "Android client",
            "in_progress",
            "high",
            Some(160),
        ),
        (
            "vett-rs",
            "Remote listener with pairing",
            "planned",
            "urgent",
            None,
        ),
        (
            "vett-rs",
            "Desktop egui client",
            "in_review",
            "normal",
            Some(158),
        ),
        ("vett-rs", "Worktree GC", "done", "low", Some(140)),
        ("website", "Docs for pairing", "planned", "normal", None),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (project, name, status, priority, pr))| TaskDto {
        id: format!("t{i}"),
        project: project.to_string(),
        project_id: project.to_string(),
        repo: format!("demo/{project}"),
        name: name.to_string(),
        slug: name.to_lowercase().replace(' ', "-"),
        kind: "dev".to_string(),
        owner: None,
        branch: format!("vett/t{i}"),
        base: "main".to_string(),
        worktree: String::new(),
        owned_paths: Vec::new(),
        status: status.to_string(),
        pr_number: pr,
        issue: None,
        priority: priority.to_string(),
        created_at: "2026-12-10T00:00:00Z".to_string(),
        updated_at: format!("2026-12-13T0{i}:00:00Z"),
    })
    .collect()
}
