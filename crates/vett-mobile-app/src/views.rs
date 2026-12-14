//! One function per view and per detail screen, in the TUI's order.

use eframe::egui::{self, RichText};
use vett_api::{
    BuildDto, MilestoneDto, PullRequestDto, ReviewDto, SessionDto, TaskDto, WorktreeRowDto,
};
use vett_mobile::badges::{self, Badge, Tone};
use vett_mobile::{Action, Dashboard, Msg, Screen, View};

use crate::icons;
use crate::theme;
use crate::widgets::{
    self, Kind, button_row, card, chip, empty, field, icon_badge, panel, pill, pills, section,
    status_card, title,
};

pub fn show(ui: &mut egui::Ui, d: &Dashboard, msgs: &mut Vec<Msg>) {
    match d.screen().cloned() {
        Some(Screen::Task { id }) => detail(ui, d.task(&id), |ui, t| {
            task_detail(ui, t, &d.sessions_of(&id), msgs);
        }),
        Some(Screen::Pr { repo, number }) => {
            detail(ui, d.pr(&repo, number), |ui, pr| pr_detail(ui, pr, msgs));
        }
        Some(Screen::Launch { task_id }) => {
            detail(ui, d.task(&task_id), |ui, t| launch(ui, t, msgs));
        }
        Some(Screen::SessionLog { id }) => {
            let title = d.session(&id).map_or_else(
                || "agent session".to_string(),
                |s| format!("agent · {}", s.task),
            );
            log_view(ui, d, &title);
        }
        Some(Screen::Review { id }) => {
            detail(ui, d.review(&id), |ui, r| review_detail(ui, r, msgs));
        }
        Some(Screen::Build { id }) => detail(ui, d.build(&id), |ui, b| build_detail(ui, b, msgs)),
        Some(Screen::Milestone { repo, number }) => {
            detail(ui, d.milestone(&repo, number), milestone_detail);
        }
        Some(Screen::BuildLog { id }) => {
            let command = d.build(&id).map_or("build", |b| b.command.as_str());
            log_view(ui, d, command);
        }
        None => {
            ui.add_space(4.0);
            if d.view() != View::Dashboard {
                ui.heading(d.view().title());
                ui.add_space(8.0);
                if let Some(query) = widgets::search(ui, d.search()) {
                    msgs.push(Msg::Search(query));
                }
            }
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

fn detail<T>(ui: &mut egui::Ui, item: Option<&T>, body: impl FnOnce(&mut egui::Ui, &T)) {
    match item {
        Some(item) => body(ui, item),
        None => empty(ui, icons::EMPTY, "This is gone."),
    }
}

/// The icon of each view, for tiles and headings.
pub fn view_icon(view: View) -> &'static str {
    match view {
        View::Dashboard => icons::HOME,
        View::Reviews => icons::REVIEWS,
        View::Prs => icons::PRS,
        View::Builds => icons::BUILDS,
        View::Tasks => icons::TASKS,
        View::Milestones => icons::MILESTONES,
        View::Worktrees => icons::WORKTREES,
        View::Settings => icons::SETTINGS,
    }
}

// --- Dashboard ---

fn dashboard(ui: &mut egui::Ui, d: &Dashboard, msgs: &mut Vec<Msg>) {
    let s = d.summary();
    hero(ui, &s);

    stat_tiles(ui, &s, msgs);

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
        daemon_status(ui, st);
    }
}

fn stat_tiles(ui: &mut egui::Ui, s: &vett_mobile::Summary, msgs: &mut Vec<Msg>) {
    let tiles = [
        (
            s.drafted_reviews,
            "drafts to post",
            Tone::Waiting,
            View::Reviews,
            icons::REVIEWS,
        ),
        (
            s.prs_needing_attention,
            "PRs need you",
            Tone::Bad,
            View::Prs,
            icons::PRS,
        ),
        (
            s.running_reviews,
            "reviews running",
            Tone::Quiet,
            View::Reviews,
            icons::PULSE,
        ),
        (
            s.active_tasks,
            "active tasks",
            Tone::Quiet,
            View::Tasks,
            icons::TASKS,
        ),
        (
            s.running_builds,
            "builds running",
            Tone::Quiet,
            View::Builds,
            icons::BUILDS,
        ),
        (
            s.failed_builds,
            "builds failed",
            Tone::Bad,
            View::Builds,
            icons::WARN,
        ),
    ];
    for row in tiles.chunks(2) {
        ui.columns(2, |cols| {
            for (col, (n, label, tone, view, icon)) in cols.iter_mut().zip(row) {
                let color = if *n == 0 || *tone == Tone::Quiet {
                    theme::ACCENT
                } else {
                    theme::tone(*tone)
                };
                if card(col, |ui| {
                    ui.horizontal(|ui| {
                        icon_badge(ui, icon, color, 36.0);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(icons::INTO).color(theme::STROKE));
                        });
                    });
                    ui.add_space(6.0);
                    ui.label(RichText::new(n.to_string()).size(30.0).strong());
                    ui.label(RichText::new(*label).small().color(theme::WEAK));
                }) {
                    msgs.push(Msg::Show(*view));
                }
            }
        });
    }
}

fn daemon_status(ui: &mut egui::Ui, st: &vett_api::StatusDto) {
    section(ui, "Daemon");
    panel(ui, |ui| {
        ui.horizontal(|ui| {
            icon_badge(ui, icons::PULSE, theme::GOOD, 32.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(RichText::new(format!("vett {}", st.version)).strong());
                ui.label(
                    RichText::new(format!("up {}", widgets::duration(st.uptime_secs)))
                        .small()
                        .color(theme::WEAK),
                );
            });
        });
        ui.add_space(6.0);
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
        field(ui, "Projects", &st.projects.to_string());
    });
}

/// The banner at the top of the dashboard: one sentence on what needs you.
fn hero(ui: &mut egui::Ui, s: &vett_mobile::Summary) {
    let (headline, line) = match (s.drafted_reviews, s.prs_needing_attention) {
        (0, 0) => (
            "All clear".to_string(),
            "Nothing is waiting on you.".to_string(),
        ),
        (r, p) => {
            let mut parts = Vec::new();
            if r > 0 {
                parts.push(format!(
                    "{r} draft{} to post",
                    if r == 1 { "" } else { "s" }
                ));
            }
            if p > 0 {
                parts.push(format!(
                    "{p} PR{} to look at",
                    if p == 1 { "" } else { "s" }
                ));
            }
            ("Waiting on you".to_string(), parts.join(" · "))
        }
    };
    let response = egui::Frame::new()
        .fill(theme::tint(theme::ACCENT, 34))
        .stroke(egui::Stroke::new(1.0, theme::tint(theme::ACCENT, 70)))
        .corner_radius(egui::CornerRadius::same(20))
        .inner_margin(egui::Margin::symmetric(18, 18))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(headline).size(24.0).strong());
            ui.add_space(2.0);
            ui.label(RichText::new(line).color(theme::TEXT));
        })
        .response;
    // Decoration: the icon on a soft accent disc, inside the rounded corners.
    let r = response.rect;
    let center = egui::pos2(r.right() - 46.0, r.center().y);
    ui.painter()
        .circle_filled(center, 30.0, theme::tint(theme::ACCENT, 40));
    let icon = if s.drafted_reviews + s.prs_needing_attention == 0 {
        icons::ph::CONFETTI
    } else {
        icons::ph::BELL_RINGING
    };
    ui.painter().text(
        center,
        egui::Align2::CENTER_CENTER,
        icon,
        egui::FontId::proportional(28.0),
        theme::ACCENT,
    );
    ui.add_space(theme::GAP);
}

// --- Reviews ---

fn reviews(ui: &mut egui::Ui, d: &Dashboard, msgs: &mut Vec<Msg>) {
    let list = d.reviews();
    if list.is_empty() {
        return empty(ui, icons::REVIEWS, "No reviews for this project.");
    }
    for r in list {
        if review_row(ui, r) {
            msgs.push(Msg::Open(Screen::Review { id: r.id.clone() }));
        }
    }
}

fn review_row(ui: &mut egui::Ui, r: &ReviewDto) -> bool {
    let state = badges::review_state(&r.state);
    status_card(ui, Some(state.tone), |ui| {
        title(ui, &format!("#{} {}", r.number, r.title));
        pills(ui, |ui| {
            pill(ui, &state);
            if let Some(draft) = &r.draft {
                pill(ui, &verdict(&draft.verdict));
                if !draft.comments.is_empty() {
                    chip(ui, icons::COMMENTS, &draft.comments.len().to_string());
                }
            }
            chip(ui, icons::USER, &r.author);
            chip(ui, icons::WHEN, &widgets::when(&r.queued_at));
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

fn review_detail(ui: &mut egui::Ui, r: &ReviewDto, msgs: &mut Vec<Msg>) {
    hero_title(
        ui,
        icons::REVIEWS,
        &format!("#{} {}", r.number, r.title),
        |ui| {
            pill(ui, &badges::review_state(&r.state));
            chip(ui, icons::PRIORITY, &r.effort);
            if let Some(m) = &r.model {
                chip(ui, icons::MODEL, m);
            }
        },
    );
    if let Some(reason) = &r.reason {
        notice(ui, theme::BAD, icons::WARN, reason);
    }
    review_actions(ui, r, msgs);
    if let Some(draft) = &r.draft {
        section(ui, "Draft");
        let v = verdict(&draft.verdict);
        status_card(ui, Some(v.tone), |ui| {
            pills(ui, |ui| pill(ui, &v));
            ui.add_space(6.0);
            widgets::md(ui, &draft.summary);
        });
        if !draft.comments.is_empty() {
            section(ui, &format!("{} comments", draft.comments.len()));
            for c in &draft.comments {
                let sev = severity(&c.severity);
                status_card(ui, Some(sev.tone), |ui| {
                    pills(ui, |ui| {
                        pill(ui, &sev);
                        chip(
                            ui,
                            icons::FILE,
                            &format!("{}:{}", widgets::path_tail(&c.path, 1), c.line),
                        );
                    });
                    widgets::md(ui, &c.body);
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
    });
    github_link(ui, &r.url);
}

fn review_actions(ui: &mut egui::Ui, r: &ReviewDto, msgs: &mut Vec<Msg>) {
    let id = r.id.clone();
    match (r.state.as_str(), &r.draft) {
        ("drafted", Some(draft)) => {
            let tapped = button_row(
                ui,
                &[
                    (icons::ph::PAPER_PLANE_TILT, "Post", Kind::Primary),
                    (icons::ph::TRASH, "Discard", Kind::Danger),
                ],
            );
            match tapped {
                Some(0) => msgs.push(Msg::Ask(Action::PostReview {
                    id,
                    shown: draft.clone(),
                })),
                Some(_) => msgs.push(Msg::Ask(Action::CancelReview { id })),
                None => {}
            }
        }
        ("queued" | "running", _) => {
            if button_row(
                ui,
                &[(icons::ph::STOP_CIRCLE, "Cancel review", Kind::Danger)],
            )
            .is_some()
            {
                msgs.push(Msg::Ask(Action::CancelReview { id }));
            }
        }
        _ => return,
    }
    ui.add_space(6.0);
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
        return empty(ui, icons::PRS, "No open pull requests.");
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

fn pr_tone(pr: &PullRequestDto) -> Tone {
    let ci = badges::ci(pr.ci_status.as_ref()).map(|b| b.tone);
    if ci == Some(Tone::Bad) || pr.mergeable == "conflicting" {
        Tone::Bad
    } else if badges::review(pr.review_status.as_ref()).is_some_and(|b| b.tone == Tone::Bad) {
        Tone::Waiting
    } else if ci == Some(Tone::Good) {
        Tone::Good
    } else {
        Tone::Quiet
    }
}

fn pr_row(ui: &mut egui::Ui, pr: &PullRequestDto) -> bool {
    status_card(ui, Some(pr_tone(pr)), |ui| {
        title(ui, &format!("#{} {}", pr.number, pr.title));
        pills(ui, |ui| {
            pr_badges(ui, pr);
            chip(ui, icons::USER, &pr.author);
        });
    })
}

fn pr_badges(ui: &mut egui::Ui, pr: &PullRequestDto) {
    if pr.draft {
        chip(ui, icons::ph::PENCIL_SIMPLE, "draft");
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

fn pr_detail(ui: &mut egui::Ui, pr: &PullRequestDto, msgs: &mut Vec<Msg>) {
    hero_title(
        ui,
        icons::PRS,
        &format!("#{} {}", pr.number, pr.title),
        |ui| pr_badges(ui, pr),
    );
    if button_row(ui, &[(icons::AGENT, "Review on computer", Kind::Primary)]).is_some() {
        msgs.push(Msg::Ask(Action::StartReview {
            repo: pr.repo.clone(),
            number: pr.number,
        }));
    }
    if let Some(ci) = &pr.ci_status
        && !ci.failed.is_empty()
    {
        section(ui, "Failing checks");
        for check in &ci.failed {
            status_card(ui, Some(Tone::Bad), |ui| {
                ui.label(
                    RichText::new(format!("{} {}", icons::BAD, check.name))
                        .strong()
                        .color(theme::BAD),
                );
                if !check.detail.is_empty() {
                    ui.add(
                        egui::Label::new(
                            RichText::new(&check.detail)
                                .small()
                                .monospace()
                                .color(theme::WEAK),
                        )
                        .wrap(),
                    );
                }
            });
        }
    }
    section(ui, "Details");
    panel(ui, |ui| {
        pills(ui, |ui| {
            chip(ui, icons::BRANCH, &pr.head_ref);
            ui.label(RichText::new(icons::INTO).color(theme::WEAK));
            chip(ui, icons::BRANCH, &pr.base_ref);
        });
        ui.add_space(4.0);
        field(ui, "Author", &pr.author);
        if let Some(m) = &pr.milestone {
            field(ui, "Milestone", m);
        }
        if let Some(n) = pr.unresolved_threads {
            field(ui, "Unresolved threads", &n.to_string());
        }
        field(ui, "Updated", &widgets::when(&pr.updated_at));
        if !pr.labels.is_empty() {
            ui.add_space(4.0);
            pills(ui, |ui| {
                pr.labels.iter().for_each(|l| chip(ui, icons::LABEL, l));
            });
        }
    });
    github_link(ui, &pr.url);
}

// --- Builds ---

fn builds(ui: &mut egui::Ui, d: &Dashboard, msgs: &mut Vec<Msg>) {
    let list = d.builds();
    if list.is_empty() {
        return empty(ui, icons::BUILDS, "No builds.");
    }
    for b in list {
        let state = badges::build_state(&b.state);
        if status_card(ui, Some(state.tone), |ui| {
            ui.label(
                RichText::new(format!("{} {}", icons::ph::TERMINAL, b.command))
                    .monospace()
                    .strong(),
            );
            pills(ui, |ui| {
                pill(ui, &state);
                if let Some(code) = b.exit_code {
                    chip(ui, "", &format!("exit {code}"));
                }
                chip(ui, icons::MACHINE, &b.ran_on);
                chip(ui, icons::WHEN, &widgets::when(&b.queued_at));
            });
        }) {
            msgs.push(Msg::Open(Screen::Build { id: b.id.clone() }));
        }
    }
}

fn build_detail(ui: &mut egui::Ui, b: &BuildDto, msgs: &mut Vec<Msg>) {
    hero_title(ui, icons::BUILDS, &b.command, |ui| {
        pill(ui, &badges::build_state(&b.state));
        chip(ui, icons::COMMIT, &b.short_id);
    });
    if let Some(w) = &b.waiting {
        notice(ui, theme::WAIT, icons::WAIT, w);
    }
    if let Some(r) = &b.reason {
        notice(ui, theme::BAD, icons::WARN, r);
    }
    let running = matches!(b.state.as_str(), "queued" | "running");
    let second = if running {
        (icons::ph::STOP_CIRCLE, "Cancel", Kind::Danger)
    } else {
        (icons::REFRESH, "Run again", Kind::Plain)
    };
    match button_row(ui, &[(icons::ph::SCROLL, "Log", Kind::Primary), second]) {
        Some(0) => msgs.push(Msg::Open(Screen::BuildLog { id: b.id.clone() })),
        Some(_) if running => msgs.push(Msg::Ask(Action::CancelBuild { id: b.id.clone() })),
        Some(_) => msgs.push(Msg::Ask(Action::RerunBuild { id: b.id.clone() })),
        None => {}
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
        return empty(ui, icons::TASKS, "No tasks.");
    }
    for t in list {
        let status = badges::task_status(&t.status);
        if status_card(ui, Some(status.tone), |ui| {
            title(ui, &t.name);
            pills(ui, |ui| {
                pill(ui, &status);
                pill(ui, &priority(&t.priority));
                if let Some(pr) = t.pr_number {
                    chip(ui, icons::PRS, &format!("#{pr}"));
                }
                chip(ui, icons::BRANCH, t.branch.trim_start_matches("vett/"));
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

fn task_detail(ui: &mut egui::Ui, t: &TaskDto, sessions: &[&SessionDto], msgs: &mut Vec<Msg>) {
    hero_title(ui, icons::TASKS, &t.name, |ui| {
        pill(ui, &badges::task_status(&t.status));
        pill(ui, &priority(&t.priority));
        chip(ui, "", &t.kind);
    });
    if button_row(ui, &[(icons::AGENT, "Launch agent", Kind::Primary)]).is_some() {
        msgs.push(Msg::Open(Screen::Launch {
            task_id: t.id.clone(),
        }));
    }
    if !sessions.is_empty() {
        section(ui, "Background sessions");
        for s in sessions {
            if session_row(ui, s) {
                msgs.push(Msg::Open(Screen::SessionLog { id: s.id.clone() }));
            }
        }
    }
    section(ui, "Priority");
    segmented(ui, &vett_api::PRIORITIES, &t.priority, |p| {
        msgs.push(Msg::Ask(Action::SetTaskPriority {
            id: t.id.clone(),
            priority: p.to_string(),
        }));
    });
    section(ui, "Status");
    segmented(
        ui,
        &["in_progress", "in_review", "done", "blocked"],
        &t.status,
        |st| {
            msgs.push(Msg::Ask(Action::SetTaskStatus {
                id: t.id.clone(),
                status: st.to_string(),
            }));
        },
    );
    section(ui, "Details");
    panel(ui, |ui| {
        pills(ui, |ui| {
            chip(ui, icons::BRANCH, &t.branch);
            ui.label(RichText::new(icons::INTO).color(theme::WEAK));
            chip(ui, icons::BRANCH, &t.base);
        });
        ui.add_space(4.0);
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
                ui.label(RichText::new(format!("{} {p}", icons::FOLDER)).monospace());
            }
        });
    }
}

// --- Milestones ---

fn milestones(ui: &mut egui::Ui, d: &Dashboard, msgs: &mut Vec<Msg>) {
    let list = d.milestones();
    if list.is_empty() {
        return empty(ui, icons::MILESTONES, "No open milestones.");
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
        icon_badge(ui, icons::MILESTONES, theme::ACCENT, 32.0);
        title(ui, &m.title);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(format!("{}%", m.percent_complete))
                    .size(18.0)
                    .strong()
                    .color(theme::ACCENT),
            );
        });
    });
    ui.add_space(4.0);
    progress(ui, f32::from(m.percent_complete) / 100.0);
    ui.add_space(4.0);
    pills(ui, |ui| {
        chip(ui, icons::OK, &format!("{} closed", m.closed_issues));
        chip(ui, icons::ph::CIRCLE, &format!("{} open", m.open_issues));
        if let Some(due) = &m.due_on {
            chip(ui, icons::WHEN, due.get(..10).unwrap_or(due));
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

/// A rounded progress bar in the accent colour.
fn progress(ui: &mut egui::Ui, fraction: f32) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 4.0, theme::SURFACE_HI);
    let mut done = rect;
    done.set_width(rect.width() * fraction.clamp(0.0, 1.0));
    ui.painter().rect_filled(done, 4.0, theme::ACCENT);
}

fn milestone_detail(ui: &mut egui::Ui, m: &MilestoneDto) {
    panel(ui, |ui| milestone_body(ui, m));
    if !m.description.is_empty() {
        section(ui, "Description");
        panel(ui, |ui| {
            ui.add(egui::Label::new(&m.description).wrap());
        });
    }
    github_link(ui, &m.url);
}

// --- Worktrees ---

fn worktrees(ui: &mut egui::Ui, d: &Dashboard) {
    let list = d.worktrees();
    if list.is_empty() {
        return empty(ui, icons::WORKTREES, "No worktrees.");
    }
    for w in list {
        let busy = w.agents.as_ref().is_some_and(|a| !a.is_empty());
        let tone = if w.missing {
            Tone::Bad
        } else if busy {
            Tone::Good
        } else if w.dirty == Some(true) {
            Tone::Waiting
        } else {
            Tone::Quiet
        };
        status_card(ui, Some(tone), |ui| worktree_body(ui, w));
    }
}

fn worktree_body(ui: &mut egui::Ui, w: &WorktreeRowDto) {
    title(
        ui,
        &format!(
            "{} {}",
            icons::BRANCH,
            w.branch.as_deref().unwrap_or("(detached)")
        ),
    );
    ui.label(
        RichText::new(format!(
            "{} {}",
            icons::FOLDER,
            widgets::path_tail(&w.path, 2)
        ))
        .small()
        .monospace()
        .color(theme::WEAK),
    );
    pills(ui, |ui| {
        chip(ui, "", &w.kind);
        if let Some(agents) = w.agents.as_ref().filter(|a| !a.is_empty()) {
            chip(ui, icons::AGENT, &format!("{} running", agents.len()));
        }
        if w.dirty == Some(true) {
            pill(
                ui,
                &Badge {
                    text: "uncommitted".into(),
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
            chip(ui, icons::ph::BROOM, &s.replace('_', " "));
        }
        if let Some(pr) = w.pr_number {
            chip(ui, icons::PRS, &format!("#{pr}"));
        }
    });
}

// --- Settings ---

fn settings(ui: &mut egui::Ui, d: &Dashboard) {
    let Some(s) = d.settings() else {
        return empty(ui, icons::SETTINGS, "Settings not loaded.");
    };
    let q = d.search().trim().to_lowercase();
    let mut section_name = "";
    for setting in s.settings.iter().filter(|st| {
        q.is_empty() || st.key.contains(&q) || st.description.to_lowercase().contains(&q)
    }) {
        if setting.section != section_name {
            section_name = &setting.section;
            section(ui, section_name);
        }
        panel(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&setting.key).monospace().strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    chip(ui, "", &setting.source);
                });
            });
            let value = match &setting.value {
                serde_json::Value::Null => {
                    setting.default_hint.clone().unwrap_or_else(|| "—".into())
                }
                serde_json::Value::Bool(true) => format!("{} on", icons::ph::TOGGLE_RIGHT),
                serde_json::Value::Bool(false) => format!("{} off", icons::ph::TOGGLE_LEFT),
                serde_json::Value::String(s) if s.is_empty() => "(default)".into(),
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            ui.label(RichText::new(value).size(17.0).color(theme::ACCENT));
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

/// A row of choices with the current one highlighted; `pick` gets a new one.
fn segmented(ui: &mut egui::Ui, choices: &[&str], current: &str, mut pick: impl FnMut(&str)) {
    egui::Frame::new()
        .fill(theme::SURFACE)
        .stroke(egui::Stroke::new(1.0, theme::STROKE))
        .corner_radius(egui::CornerRadius::same(255))
        .inner_margin(egui::Margin::same(4))
        .show(ui, |ui| {
            ui.columns(choices.len(), |cols| {
                for (col, choice) in cols.iter_mut().zip(choices) {
                    let on = *choice == current;
                    let (fill, color) = if on {
                        (theme::ACCENT, theme::ON_ACCENT)
                    } else {
                        (egui::Color32::TRANSPARENT, theme::WEAK)
                    };
                    col.vertical_centered_justified(|ui| {
                        let text = RichText::new(choice.replace('_', " "))
                            .small()
                            .strong()
                            .color(color);
                        let tapped = ui
                            .add(
                                egui::Button::new(text)
                                    .fill(fill)
                                    .stroke(egui::Stroke::NONE)
                                    .corner_radius(egui::CornerRadius::same(255))
                                    .min_size(egui::vec2(0.0, 36.0)),
                            )
                            .clicked();
                        if tapped && !on {
                            pick(choice);
                        }
                    });
                }
            });
        });
    ui.add_space(4.0);
}

// --- Build log ---

fn session_row(ui: &mut egui::Ui, s: &SessionDto) -> bool {
    let (text, tone) = match (s.state.as_str(), s.exit_code) {
        ("running", _) => ("running".to_string(), Tone::Waiting),
        (_, Some(0)) => ("finished".to_string(), Tone::Good),
        (_, Some(code)) => (format!("exit {code}"), Tone::Bad),
        (state, None) => (state.to_string(), Tone::Bad),
    };
    status_card(ui, Some(tone), |ui| {
        pills(ui, |ui| {
            pill(ui, &Badge { text, tone });
            chip(ui, icons::WHEN, &widgets::when(&s.started_at));
            if let Some(device) = s.origin.strip_prefix("device:") {
                chip(ui, icons::USER, device);
            }
        });
    })
}

/// The launch sheet: what to ask, and whether it runs in a window on the computer or in
/// the background. The prompt is kept in egui's memory while the sheet is open.
fn launch(ui: &mut egui::Ui, t: &TaskDto, msgs: &mut Vec<Msg>) {
    hero_title(ui, icons::AGENT, &t.name, |ui| {
        chip(ui, icons::BRANCH, t.branch.trim_start_matches("vett/"));
    });
    let id = egui::Id::unique(("launch-prompt", &t.id));
    let mut prompt: String = ui.data_mut(|m| m.get_temp(id)).unwrap_or_default();
    section(ui, "What should the agent do?");
    ui.add(
        egui::TextEdit::multiline(&mut prompt)
            .hint_text("Describe the work (optional for a window)")
            .desired_rows(6)
            .desired_width(f32::INFINITY),
    );
    ui.data_mut(|m| m.insert_temp(id, prompt.clone()));
    ui.add_space(8.0);
    notice(
        ui,
        theme::WEAK,
        icons::MACHINE,
        "It runs on your computer with this task's profile. A window opens there to take over \
         later; a background run prints its answer here.",
    );
    let ask = |background: bool| {
        Msg::Ask(Action::LaunchAgent {
            task_id: t.id.clone(),
            prompt: prompt.trim().to_string(),
            background,
        })
    };
    match button_row(
        ui,
        &[
            (icons::ph::MONITOR, "Window", Kind::Plain),
            (icons::ph::TERMINAL_WINDOW, "Background", Kind::Primary),
        ],
    ) {
        Some(0) => msgs.push(ask(false)),
        Some(_) if prompt.trim().is_empty() => {
            notice(
                ui,
                theme::BAD,
                icons::WARN,
                "A background run needs a prompt.",
            );
        }
        Some(_) => msgs.push(ask(true)),
        None => {}
    }
}

fn log_view(ui: &mut egui::Ui, d: &Dashboard, command: &str) {
    hero_title(ui, icons::ph::SCROLL, command, |ui| match d.log() {
        Some(log) if log.finished => chip(ui, icons::OK, "finished"),
        _ => pill(
            ui,
            &Badge {
                text: "following".into(),
                tone: Tone::Waiting,
            },
        ),
    });
    let text = d.log().map_or("", |l| l.text.as_str());
    egui::Frame::new()
        .fill(egui::Color32::from_rgb(0x08, 0x0b, 0x10))
        .stroke(egui::Stroke::new(1.0, theme::STROKE))
        .corner_radius(egui::CornerRadius::same(theme::RADIUS))
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if text.is_empty() {
                ui.label(
                    RichText::new("waiting for output…")
                        .monospace()
                        .color(theme::WEAK),
                );
            } else {
                ui.add(egui::Label::new(RichText::new(text).monospace().size(12.5)).wrap());
            }
        });
    // Follow the end while it grows.
    if d.log().is_some_and(|l| !l.finished) {
        ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
    }
}

// --- Shared ---

fn hero_title(ui: &mut egui::Ui, icon: &str, text: &str, badges: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        icon_badge(ui, icon, theme::ACCENT, 40.0);
        ui.add(egui::Label::new(RichText::new(text).size(21.0).strong()).wrap());
    });
    ui.add_space(6.0);
    pills(ui, badges);
    ui.add_space(8.0);
}

fn notice(ui: &mut egui::Ui, color: egui::Color32, icon: &str, text: &str) {
    egui::Frame::new()
        .fill(theme::tint(color, 30))
        .corner_radius(egui::CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon).size(18.0).color(color));
                ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
            });
        });
    ui.add_space(6.0);
}

fn github_link(ui: &mut egui::Ui, url: &str) {
    ui.add_space(4.0);
    ui.hyperlink_to(
        RichText::new(format!("{} Open on GitHub", icons::OPEN)).color(theme::ACCENT),
        url,
    );
}
