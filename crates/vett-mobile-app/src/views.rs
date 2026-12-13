//! One function per view and per detail screen, in the TUI's order.

use eframe::egui::{self, RichText};
use vett_api::{BuildDto, MilestoneDto, PullRequestDto, ReviewDto, TaskDto, WorktreeRowDto};
use vett_mobile::badges::{self, Badge, Tone};
use vett_mobile::{Dashboard, Msg, Screen, View};

use crate::theme;
use crate::widgets::{self, card, chip, empty, field, panel, pill, pills, section, title};

pub fn show(ui: &mut egui::Ui, d: &Dashboard, msgs: &mut Vec<Msg>) {
    match d.screen().cloned() {
        Some(Screen::Task { id }) => detail(ui, d.task(&id), task_detail),
        Some(Screen::Pr { repo, number }) => detail(ui, d.pr(&repo, number), pr_detail),
        Some(Screen::Review { id }) => detail(ui, d.review(&id), review_detail),
        Some(Screen::Build { id }) => detail(ui, d.build(&id), build_detail),
        Some(Screen::Milestone { repo, number }) => {
            detail(ui, d.milestone(&repo, number), milestone_detail);
        }
        None => {
            ui.add_space(4.0);
            ui.heading(d.view().title());
            ui.add_space(8.0);
            match d.view() {
                View::Dashboard => dashboard(ui, d, msgs),
                View::Reviews => reviews(ui, d, msgs),
                View::Prs => prs(ui, d, msgs),
                View::Builds => builds(ui, d, msgs),
                View::Tasks => tasks(ui, d, msgs),
                View::Milestones => milestones(ui, d, msgs),
                View::Worktrees => worktrees(ui, d),
                View::Settings => settings(ui, d),
            }
            ui.add_space(20.0);
        }
    }
}

fn detail<T>(ui: &mut egui::Ui, item: Option<&T>, body: fn(&mut egui::Ui, &T)) {
    match item {
        Some(item) => body(ui, item),
        None => empty(ui, "📭", "This is gone."),
    }
}

// --- Dashboard ---

fn dashboard(ui: &mut egui::Ui, d: &Dashboard, msgs: &mut Vec<Msg>) {
    let s = d.summary();
    let tiles = [
        (
            s.drafted_reviews,
            "drafts to post",
            Tone::Waiting,
            View::Reviews,
        ),
        (
            s.prs_needing_attention,
            "PRs need you",
            Tone::Bad,
            View::Prs,
        ),
        (
            s.running_reviews,
            "reviews running",
            Tone::Quiet,
            View::Reviews,
        ),
        (s.active_tasks, "active tasks", Tone::Quiet, View::Tasks),
        (
            s.running_builds,
            "builds running",
            Tone::Quiet,
            View::Builds,
        ),
        (s.failed_builds, "builds failed", Tone::Bad, View::Builds),
    ];
    for row in tiles.chunks(2) {
        ui.columns(2, |cols| {
            for (col, (n, label, tone, view)) in cols.iter_mut().zip(row) {
                let color = if *n == 0 || *tone == Tone::Quiet {
                    theme::TEXT
                } else {
                    theme::tone(*tone)
                };
                if card(col, |ui| {
                    ui.label(
                        RichText::new(n.to_string())
                            .size(32.0)
                            .strong()
                            .color(color),
                    );
                    ui.label(RichText::new(*label).small().color(theme::WEAK));
                }) {
                    msgs.push(Msg::Show(*view));
                }
            }
        });
    }

    let drafted: Vec<&ReviewDto> = d
        .reviews()
        .into_iter()
        .filter(|r| r.state == "drafted")
        .collect();
    let attention: Vec<&PullRequestDto> =
        d.prs().into_iter().take(s.prs_needing_attention).collect();
    if !drafted.is_empty() || !attention.is_empty() {
        section(ui, "Needs you");
        for r in drafted {
            if review_row(ui, r) {
                msgs.push(Msg::Open(Screen::Review { id: r.id.clone() }));
            }
        }
        for pr in attention {
            if pr_row(ui, pr) {
                msgs.push(Msg::Open(Screen::Pr {
                    repo: pr.repo.clone(),
                    number: pr.number,
                }));
            }
        }
    }

    if let Some(st) = d.status() {
        section(ui, "Daemon");
        panel(ui, |ui| {
            field(ui, "Version", &st.version);
            field(ui, "Up", &widgets::duration(st.uptime_secs));
            field(ui, "Projects", &st.projects.to_string());
            field(
                ui,
                "Builds",
                &format!(
                    "{} running · {} queued",
                    st.builds_running, st.builds_queued
                ),
            );
            field(
                ui,
                "Reviews",
                &format!(
                    "{} running · {} queued",
                    st.reviews_running, st.reviews_queued
                ),
            );
        });
    }
}

// --- Reviews ---

fn reviews(ui: &mut egui::Ui, d: &Dashboard, msgs: &mut Vec<Msg>) {
    let list = d.reviews();
    if list.is_empty() {
        return empty(ui, "🔍", "No reviews for this project.");
    }
    for r in list {
        if review_row(ui, r) {
            msgs.push(Msg::Open(Screen::Review { id: r.id.clone() }));
        }
    }
}

fn review_row(ui: &mut egui::Ui, r: &ReviewDto) -> bool {
    card(ui, |ui| {
        title(ui, &format!("#{} {}", r.number, r.title));
        pills(ui, |ui| {
            pill(ui, &badges::review_state(&r.state));
            if let Some(draft) = &r.draft {
                pill(ui, &verdict(&draft.verdict));
                if !draft.comments.is_empty() {
                    chip(ui, &format!("{} comments", draft.comments.len()));
                }
            }
            chip(ui, &r.author);
            chip(ui, &widgets::when(&r.queued_at));
        });
    })
}

fn verdict(v: &str) -> Badge {
    match v {
        "approve" => Badge {
            text: "approve".into(),
            tone: Tone::Good,
        },
        "request_changes" => Badge {
            text: "request changes".into(),
            tone: Tone::Bad,
        },
        other => Badge {
            text: other.into(),
            tone: Tone::Quiet,
        },
    }
}

fn review_detail(ui: &mut egui::Ui, r: &ReviewDto) {
    hero(ui, &format!("#{} {}", r.number, r.title), |ui| {
        pill(ui, &badges::review_state(&r.state));
        chip(ui, &r.effort);
        if let Some(m) = &r.model {
            chip(ui, m);
        }
    });
    if let Some(reason) = &r.reason {
        notice(ui, theme::BAD, reason);
    }
    if let Some(draft) = &r.draft {
        section(ui, "Draft");
        panel(ui, |ui| {
            pill(ui, &verdict(&draft.verdict));
            ui.add_space(6.0);
            ui.add(egui::Label::new(&draft.summary).wrap());
        });
        if !draft.comments.is_empty() {
            section(ui, &format!("{} comments", draft.comments.len()));
            for c in &draft.comments {
                panel(ui, |ui| {
                    pills(ui, |ui| {
                        pill(ui, &severity(&c.severity));
                        ui.label(
                            RichText::new(format!("{}:{}", c.path, c.line))
                                .monospace()
                                .color(theme::WEAK),
                        );
                    });
                    ui.add(egui::Label::new(&c.body).wrap());
                });
            }
        }
    }
    section(ui, "Run");
    panel(ui, |ui| {
        field(ui, "Author", &r.author);
        field(ui, "Head", r.head_sha.get(..10).unwrap_or(&r.head_sha));
        field(ui, "Queued", &widgets::when(&r.queued_at));
        if let Some(t) = &r.finished_at {
            field(ui, "Finished", &widgets::when(t));
        }
        if let Some(cost) = r.cost_usd {
            field(ui, "Cost", &format!("${cost:.2}"));
        }
        ui.add_space(4.0);
        ui.hyperlink_to("Open on GitHub ↗", &r.url);
    });
}

fn severity(s: &str) -> Badge {
    let tone = match s {
        "blocker" | "major" => Tone::Bad,
        "minor" => Tone::Waiting,
        _ => Tone::Quiet,
    };
    Badge {
        text: s.into(),
        tone,
    }
}

// --- PRs ---

fn prs(ui: &mut egui::Ui, d: &Dashboard, msgs: &mut Vec<Msg>) {
    let list = d.prs();
    if list.is_empty() {
        return empty(ui, "🔀", "No open pull requests.");
    }
    for pr in list {
        if pr_row(ui, pr) {
            msgs.push(Msg::Open(Screen::Pr {
                repo: pr.repo.clone(),
                number: pr.number,
            }));
        }
    }
}

fn pr_row(ui: &mut egui::Ui, pr: &PullRequestDto) -> bool {
    card(ui, |ui| {
        title(ui, &format!("#{} {}", pr.number, pr.title));
        pills(ui, |ui| {
            pr_badges(ui, pr);
            chip(ui, &pr.author);
        });
    })
}

fn pr_badges(ui: &mut egui::Ui, pr: &PullRequestDto) {
    if pr.draft {
        pill(
            ui,
            &Badge {
                text: "draft".into(),
                tone: Tone::Quiet,
            },
        );
    }
    if let Some(b) = badges::ci(pr.ci_status.as_ref()) {
        pill(ui, &b);
    }
    if let Some(b) = badges::review(pr.review_status.as_ref()) {
        pill(ui, &b);
    }
    if pr.mergeable == "conflicting" {
        pill(
            ui,
            &Badge {
                text: "conflict".into(),
                tone: Tone::Bad,
            },
        );
    }
}

fn pr_detail(ui: &mut egui::Ui, pr: &PullRequestDto) {
    hero(ui, &format!("#{} {}", pr.number, pr.title), |ui| {
        pr_badges(ui, pr);
    });
    if let Some(ci) = &pr.ci_status
        && !ci.failed.is_empty()
    {
        section(ui, "Failing checks");
        for check in &ci.failed {
            panel(ui, |ui| {
                ui.label(RichText::new(&check.name).strong().color(theme::BAD));
                if !check.detail.is_empty() {
                    ui.add(
                        egui::Label::new(RichText::new(&check.detail).small().color(theme::WEAK))
                            .wrap(),
                    );
                }
            });
        }
    }
    section(ui, "Details");
    panel(ui, |ui| {
        field(ui, "Author", &pr.author);
        field(ui, "Branch", &format!("{} ➡ {}", pr.head_ref, pr.base_ref));
        if let Some(m) = &pr.milestone {
            field(ui, "Milestone", m);
        }
        if let Some(n) = pr.unresolved_threads {
            field(ui, "Unresolved threads", &n.to_string());
        }
        field(ui, "Updated", &widgets::when(&pr.updated_at));
        if !pr.labels.is_empty() {
            pills(ui, |ui| pr.labels.iter().for_each(|l| chip(ui, l)));
        }
        ui.add_space(4.0);
        ui.hyperlink_to("Open on GitHub ↗", &pr.url);
    });
}

// --- Builds ---

fn builds(ui: &mut egui::Ui, d: &Dashboard, msgs: &mut Vec<Msg>) {
    let list = d.builds();
    if list.is_empty() {
        return empty(ui, "🔨", "No builds.");
    }
    for b in list {
        if card(ui, |ui| {
            ui.label(RichText::new(&b.command).monospace().strong());
            pills(ui, |ui| {
                pill(ui, &badges::build_state(&b.state));
                if let Some(code) = b.exit_code {
                    chip(ui, &format!("exit {code}"));
                }
                chip(ui, &b.ran_on);
                chip(ui, &widgets::when(&b.queued_at));
            });
        }) {
            msgs.push(Msg::Open(Screen::Build { id: b.id.clone() }));
        }
    }
}

fn build_detail(ui: &mut egui::Ui, b: &BuildDto) {
    hero(ui, &b.command, |ui| {
        pill(ui, &badges::build_state(&b.state));
        chip(ui, &b.short_id);
    });
    if let Some(w) = &b.waiting {
        notice(ui, theme::WAIT, w);
    }
    if let Some(r) = &b.reason {
        notice(ui, theme::BAD, r);
    }
    section(ui, "Run");
    panel(ui, |ui| {
        field(ui, "Directory", &widgets::path_tail(&b.cwd, 2));
        field(ui, "Ran on", &b.ran_on);
        field(ui, "Priority", &b.priority);
        field(ui, "Requested by", &b.requested_by);
        field(ui, "Queued", &widgets::when(&b.queued_at));
        if let Some(t) = &b.finished_at {
            field(ui, "Finished", &widgets::when(t));
        }
        if let Some(code) = b.exit_code {
            field(ui, "Exit code", &code.to_string());
        }
    });
}

// --- Tasks ---

fn tasks(ui: &mut egui::Ui, d: &Dashboard, msgs: &mut Vec<Msg>) {
    let list = d.tasks();
    if list.is_empty() {
        return empty(ui, "📋", "No tasks.");
    }
    for t in list {
        if card(ui, |ui| {
            title(ui, &t.name);
            pills(ui, |ui| {
                pill(ui, &badges::task_status(&t.status));
                pill(ui, &priority(&t.priority));
                if let Some(pr) = t.pr_number {
                    chip(ui, &format!("#{pr}"));
                }
                chip(ui, &t.branch);
            });
        }) {
            msgs.push(Msg::Open(Screen::Task { id: t.id.clone() }));
        }
    }
}

fn priority(p: &str) -> Badge {
    let tone = match p {
        "urgent" => Tone::Bad,
        "high" => Tone::Waiting,
        _ => Tone::Quiet,
    };
    Badge {
        text: p.into(),
        tone,
    }
}

fn task_detail(ui: &mut egui::Ui, t: &TaskDto) {
    hero(ui, &t.name, |ui| {
        pill(ui, &badges::task_status(&t.status));
        pill(ui, &priority(&t.priority));
        chip(ui, &t.kind);
    });
    section(ui, "Details");
    panel(ui, |ui| {
        field(ui, "Branch", &t.branch);
        field(ui, "Base", &t.base);
        if let Some(pr) = t.pr_number {
            field(ui, "Pull request", &format!("#{pr}"));
        }
        if let Some(issue) = t.issue {
            field(ui, "Issue", &format!("#{issue}"));
        }
        if let Some(owner) = &t.owner {
            field(ui, "Owner", owner);
        }
        field(ui, "Worktree", &widgets::path_tail(&t.worktree, 2));
        field(ui, "Updated", &widgets::when(&t.updated_at));
    });
    if !t.owned_paths.is_empty() {
        section(ui, "Owns");
        panel(ui, |ui| {
            for p in &t.owned_paths {
                ui.label(RichText::new(p).monospace());
            }
        });
    }
}

// --- Milestones ---

fn milestones(ui: &mut egui::Ui, d: &Dashboard, msgs: &mut Vec<Msg>) {
    let list = d.milestones();
    if list.is_empty() {
        return empty(ui, "🏁", "No open milestones.");
    }
    for m in list {
        if card(ui, |ui| milestone_body(ui, m)) {
            msgs.push(Msg::Open(Screen::Milestone {
                repo: m.repo.clone(),
                number: m.number,
            }));
        }
    }
}

fn milestone_body(ui: &mut egui::Ui, m: &MilestoneDto) {
    ui.horizontal(|ui| {
        title(ui, &m.title);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(format!("{}%", m.percent_complete))
                    .strong()
                    .color(theme::ACCENT),
            );
        });
    });
    ui.add(
        egui::ProgressBar::new(f32::from(m.percent_complete) / 100.0)
            .desired_height(6.0)
            .fill(theme::ACCENT),
    );
    pills(ui, |ui| {
        chip(
            ui,
            &format!("{} open · {} closed", m.open_issues, m.closed_issues),
        );
        if let Some(due) = &m.due_on {
            chip(ui, &format!("due {}", due.get(..10).unwrap_or(due)));
        }
        if let Some(n) = m.open_high_priority.filter(|n| *n > 0) {
            pill(
                ui,
                &Badge {
                    text: format!("{n} P0/P1"),
                    tone: Tone::Bad,
                },
            );
        }
    });
}

fn milestone_detail(ui: &mut egui::Ui, m: &MilestoneDto) {
    panel(ui, |ui| milestone_body(ui, m));
    if !m.description.is_empty() {
        section(ui, "Description");
        panel(ui, |ui| {
            ui.add(egui::Label::new(&m.description).wrap());
        });
    }
    ui.hyperlink_to("Open on GitHub ↗", &m.url);
}

// --- Worktrees ---

fn worktrees(ui: &mut egui::Ui, d: &Dashboard) {
    let list = d.worktrees();
    if list.is_empty() {
        return empty(ui, "🌳", "No worktrees.");
    }
    for w in list {
        panel(ui, |ui| worktree_body(ui, w));
    }
}

fn worktree_body(ui: &mut egui::Ui, w: &WorktreeRowDto) {
    title(ui, w.branch.as_deref().unwrap_or("(detached)"));
    ui.label(
        RichText::new(widgets::path_tail(&w.path, 2))
            .small()
            .monospace()
            .color(theme::WEAK),
    );
    pills(ui, |ui| {
        chip(ui, &w.kind);
        if let Some(agents) = w.agents.as_ref().filter(|a| !a.is_empty()) {
            pill(
                ui,
                &Badge {
                    text: format!("{} agent(s)", agents.len()),
                    tone: Tone::Good,
                },
            );
        }
        if w.dirty == Some(true) {
            pill(
                ui,
                &Badge {
                    text: "dirty".into(),
                    tone: Tone::Waiting,
                },
            );
        }
        if let Some(n) = w.unpushed.filter(|n| *n > 0) {
            pill(
                ui,
                &Badge {
                    text: format!("{n} unpushed"),
                    tone: Tone::Waiting,
                },
            );
        }
        if w.missing {
            pill(
                ui,
                &Badge {
                    text: "missing".into(),
                    tone: Tone::Bad,
                },
            );
        }
        if let Some(s) = &w.suggestion {
            pill(
                ui,
                &Badge {
                    text: s.replace('_', " "),
                    tone: Tone::Quiet,
                },
            );
        }
        if let Some(pr) = w.pr_number {
            chip(ui, &format!("#{pr}"));
        }
    });
}

// --- Settings ---

fn settings(ui: &mut egui::Ui, d: &Dashboard) {
    let Some(s) = d.settings() else {
        return empty(ui, "⚙", "Settings not loaded.");
    };
    let mut section_name = "";
    for setting in &s.settings {
        if setting.section != section_name {
            section_name = &setting.section;
            section(ui, section_name);
        }
        panel(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&setting.key).monospace().strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    chip(ui, &setting.source);
                });
            });
            let value = match &setting.value {
                serde_json::Value::Null => {
                    setting.default_hint.clone().unwrap_or_else(|| "—".into())
                }
                serde_json::Value::String(s) if s.is_empty() => "(default)".into(),
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            ui.label(RichText::new(value).color(theme::ACCENT));
            ui.add(
                egui::Label::new(
                    RichText::new(&setting.description)
                        .small()
                        .color(theme::WEAK),
                )
                .wrap(),
            );
        });
    }
}

// --- Shared ---

fn hero(ui: &mut egui::Ui, text: &str, badges: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(4.0);
    ui.add(egui::Label::new(RichText::new(text).size(22.0).strong()).wrap());
    ui.add_space(4.0);
    pills(ui, badges);
    ui.add_space(8.0);
}

fn notice(ui: &mut egui::Ui, color: egui::Color32, text: &str) {
    egui::Frame::new()
        .fill(theme::tint(color, 30))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
        });
    ui.add_space(6.0);
}
