//! Changing an issue's or pull request's milestone (`m`) or labels (`L`) from any view that
//! lists them. Both load the repo's existing options first, then ask with the exact change
//! before anything is sent to GitHub. Only existing milestones and labels are offered.
//! Issues also take a sub-issue parent (`P`) and blockers (`B`), typed as issue numbers.

use crossterm::event::{KeyCode, KeyEvent};
use vett_api::{
    ErrorBody, ItemChangeDto, ItemKindDto, ItemUpdateDto, LabelDto, MilestoneDto, MilestoneStateDto,
};

use crate::app::{Action, App, Modal, nav_of};
use crate::effect::{Effect, ItemRef};
use crate::msg::describe;
use crate::views;
use crate::widgets::modal::hex_color;
use crate::widgets::{
    ChecklistItem, ChecklistPicker, ConfirmDialog, InputDialog, InputKey, Picker, TextField,
};

pub const KEYS: &[(&str, &str)] = &[
    (
        "m",
        "set the milestone of the highlighted item (asks first)",
    ),
    (
        "L",
        "add / remove labels of the highlighted item (asks first)",
    ),
    (
        "P",
        "set the sub-issue parent of the highlighted issue (asks first)",
    ),
    (
        "B",
        "add / remove blockers of the highlighted issue (asks first)",
    ),
];

/// Which link of an issue a [`Modal::LinkInput`] edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Parent,
    Blockers,
}

/// `P`: asks for the issue's parent, filled in with the current one.
pub fn pick_parent(app: &mut App, item: Option<ItemRef>) -> Vec<Effect> {
    open_link_input(app, item, Link::Parent)
}

/// `B`: asks for the issue's blockers, filled in with the current ones.
pub fn pick_blockers(app: &mut App, item: Option<ItemRef>) -> Vec<Effect> {
    open_link_input(app, item, Link::Blockers)
}

fn open_link_input(app: &mut App, item: Option<ItemRef>, link: Link) -> Vec<Effect> {
    let Some(item) = item else {
        app.info("nothing selected");
        return Vec::new();
    };
    if item.kind != ItemKindDto::Issue {
        app.info("only issues have a parent and blockers");
        return Vec::new();
    }
    let (title, label, hint, value) = match link {
        Link::Parent => (
            format!("Parent of {}", item.label()),
            "parent",
            "an issue number; empty: none",
            item.parent.map(|p| p.to_string()).unwrap_or_default(),
        ),
        Link::Blockers => (
            format!("Blockers of {}", item.label()),
            "blocked by",
            "issue numbers, e.g. 9 10; empty: none",
            item.blocked_by
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(" "),
        ),
    };
    let field = TextField::new(label).with_value(value).with_hint(hint);
    let dialog = InputDialog::new(title, vec![field]).with_submit("next");
    app.modal = Some(Modal::LinkInput { dialog, item, link });
    Vec::new()
}

/// Carries out a confirmed or picked milestone, label, parent or blocker [`Action`].
pub fn perform(app: &mut App, action: Action) -> Vec<Effect> {
    match action {
        Action::ConfirmMilestone { item, milestone } => confirm_milestone(app, item, milestone),
        Action::SetMilestone { item, milestone } => {
            app.info(format!("setting the milestone of {}…", item.label()));
            vec![Effect::SetMilestone { item, milestone }]
        }
        Action::EditLabels { item, add, remove } => {
            app.info(format!("changing the labels of {}…", item.label()));
            vec![Effect::EditLabels { item, add, remove }]
        }
        Action::SetParent { item, parent } => {
            app.info(format!("setting the parent of {}…", item.label()));
            vec![Effect::SetParent { item, parent }]
        }
        Action::EditBlockers { item, add, remove } => {
            app.info(format!("changing the blockers of {}…", item.label()));
            let blocked = add.into_iter().map(|by| (by, true));
            let unblocked = remove.into_iter().map(|by| (by, false));
            blocked
                .chain(unblocked)
                .map(|(by, blocked)| Effect::SetBlockedBy {
                    item: item.clone(),
                    by,
                    blocked,
                })
                .collect()
        }
        Action::PickParent(item) => pick_parent(app, Some(item)),
        Action::PickBlockers(item) => pick_blockers(app, Some(item)),
        _ => Vec::new(),
    }
}

/// Issue numbers separated by spaces or commas, `#` optional. Not `own`: an issue cannot
/// link to itself.
pub fn parse_issue_numbers(text: &str, own: u64) -> Result<Vec<u64>, String> {
    let mut numbers = Vec::new();
    for word in text.split([' ', ',']).filter(|w| !w.is_empty()) {
        let n: u64 = word
            .trim_start_matches('#')
            .parse()
            .map_err(|_| format!("not an issue number: {word}"))?;
        if n == own {
            return Err(format!("#{n} is this issue"));
        }
        if !numbers.contains(&n) {
            numbers.push(n);
        }
    }
    Ok(numbers)
}

/// The parent change as the confirm dialog states it.
pub fn parent_line(item: &ItemRef, parent: Option<u64>) -> String {
    let show = |p: Option<u64>| p.map_or("none".to_string(), |p| format!("#{p}"));
    let from = item.parent.map_or(String::new(), |p| format!(" #{p}"));
    format!("{}: parent{from} → {}", item.label(), show(parent))
}

/// The blocker change as the confirm dialog states it: `blocked by +#11 −#9`.
pub fn blockers_line(item: &ItemRef, add: &[u64], remove: &[u64]) -> String {
    let parts: Vec<String> = add
        .iter()
        .map(|n| format!("+#{n}"))
        .chain(remove.iter().map(|n| format!("−#{n}")))
        .collect();
    format!("{}: blocked by {}", item.label(), parts.join(" "))
}

/// Keys of the open parent or blockers prompt: `enter` asks, unless nothing changes.
pub fn link_input_key(
    app: &mut App,
    mut dialog: InputDialog,
    item: ItemRef,
    link: Link,
    key: KeyEvent,
) -> Vec<Effect> {
    match dialog.key(key) {
        InputKey::Cancel => return Vec::new(),
        InputKey::Handled => {}
        InputKey::Submit => match parse_issue_numbers(dialog.value(0), item.number) {
            Err(e) => dialog.error = Some(e),
            Ok(numbers) => match link {
                Link::Parent if numbers.len() > 1 => {
                    dialog.error = Some("an issue has one parent".into());
                }
                Link::Parent => {
                    let parent = numbers.first().copied();
                    if parent == item.parent {
                        app.info(format!("{}: parent unchanged", item.label()));
                        return Vec::new();
                    }
                    let dialog = ConfirmDialog::new(
                        "Change the parent on GitHub?",
                        vec![parent_line(&item, parent)],
                    );
                    app.confirm(dialog, Action::SetParent { item, parent });
                    return Vec::new();
                }
                Link::Blockers => {
                    let add: Vec<u64> = numbers
                        .iter()
                        .filter(|n| !item.blocked_by.contains(n))
                        .copied()
                        .collect();
                    let remove: Vec<u64> = item
                        .blocked_by
                        .iter()
                        .filter(|n| !numbers.contains(n))
                        .copied()
                        .collect();
                    if add.is_empty() && remove.is_empty() {
                        app.info(format!("{}: blockers unchanged", item.label()));
                        return Vec::new();
                    }
                    let dialog = ConfirmDialog::new(
                        "Change the blockers on GitHub?",
                        vec![blockers_line(&item, &add, &remove)],
                    );
                    app.confirm(dialog, Action::EditBlockers { item, add, remove });
                    return Vec::new();
                }
            },
        },
    }
    app.modal = Some(Modal::LinkInput { dialog, item, link });
    Vec::new()
}

/// `m`: loads the repo's milestones, then opens the picker.
pub fn pick_milestone(app: &mut App, item: Option<ItemRef>) -> Vec<Effect> {
    let Some(item) = item else {
        app.info("nothing selected");
        return Vec::new();
    };
    app.info(format!("loading the milestones of {}…", item.repo));
    vec![Effect::LoadMilestoneChoices { item }]
}

/// `L`: loads the repo's labels, then opens the picker.
pub fn pick_labels(app: &mut App, item: Option<ItemRef>) -> Vec<Effect> {
    let Some(item) = item else {
        app.info("nothing selected");
        return Vec::new();
    };
    app.info(format!("loading the labels of {}…", item.repo));
    vec![Effect::LoadLabelChoices { item }]
}

/// The repo's milestones arrived: offer its open ones, then "none".
pub fn on_milestone_choices(
    app: &mut App,
    item: &ItemRef,
    result: Result<Vec<MilestoneDto>, ErrorBody>,
) -> Vec<Effect> {
    let milestones = match result {
        Ok(m) => m,
        Err(e) => {
            app.error(format!("cannot load milestones: {}", describe(&e)));
            return Vec::new();
        }
    };
    if app.modal.is_some() {
        return Vec::new();
    }
    let open: Vec<&MilestoneDto> = milestones
        .iter()
        .filter(|m| m.state == MilestoneStateDto::Open)
        .collect();
    let mut options: Vec<String> = open
        .iter()
        .map(|m| match &m.due_on {
            Some(due) => format!("{}  (due {})", m.title, due.get(..10).unwrap_or(due)),
            None => m.title.clone(),
        })
        .collect();
    let mut actions: Vec<Action> = open
        .iter()
        .map(|m| Action::ConfirmMilestone {
            item: item.clone(),
            milestone: Some(m.title.clone()),
        })
        .collect();
    options.push("none (remove the milestone)".to_string());
    actions.push(Action::ConfirmMilestone {
        item: item.clone(),
        milestone: None,
    });
    let cursor = item
        .milestone
        .as_ref()
        .and_then(|cur| open.iter().position(|m| &m.title == cur))
        .unwrap_or(0);
    let picker = Picker::new(format!("Milestone of {}", item.label()), options).with_cursor(cursor);
    app.pick(picker, actions);
    Vec::new()
}

/// The milestone change as the confirm dialog states it.
pub fn milestone_line(item: &ItemRef, milestone: Option<&str>) -> String {
    let from = item
        .milestone
        .as_deref()
        .map_or(String::new(), |m| format!(" {m}"));
    format!(
        "{}: milestone{from} → {}",
        item.label(),
        milestone.unwrap_or("none")
    )
}

/// A milestone was picked: ask, unless nothing changes.
pub fn confirm_milestone(app: &mut App, item: ItemRef, milestone: Option<String>) -> Vec<Effect> {
    if item.milestone == milestone {
        app.info(format!("{}: milestone unchanged", item.label()));
        return Vec::new();
    }
    let dialog = ConfirmDialog::new(
        "Change the milestone on GitHub?",
        vec![milestone_line(&item, milestone.as_deref())],
    );
    app.confirm(dialog, Action::SetMilestone { item, milestone });
    Vec::new()
}

/// The repo's labels arrived: open the checklist with the item's labels checked.
pub fn on_label_choices(
    app: &mut App,
    item: ItemRef,
    result: Result<Vec<LabelDto>, ErrorBody>,
) -> Vec<Effect> {
    let labels = match result {
        Ok(l) => l,
        Err(e) => {
            app.error(format!("cannot load labels: {}", describe(&e)));
            return Vec::new();
        }
    };
    if app.modal.is_some() {
        return Vec::new();
    }
    if labels.is_empty() {
        app.info(format!("{} has no labels", item.repo));
        return Vec::new();
    }
    let items = labels
        .into_iter()
        .map(|l| ChecklistItem {
            swatch: hex_color(&l.color),
            text: l.name.clone(),
            key: l.name,
            detail: l.description,
        })
        .collect();
    let picker = ChecklistPicker::new(
        format!("Labels of {}", item.label()),
        items,
        item.labels.iter().map(String::as_str),
    );
    app.modal = Some(Modal::LabelPicker { item, picker });
    Vec::new()
}

/// Labels to add and to remove to go from `item`'s labels to `checked`.
pub fn label_diff(item: &ItemRef, checked: &[String]) -> (Vec<String>, Vec<String>) {
    let add = checked
        .iter()
        .filter(|l| !item.labels.contains(l))
        .cloned()
        .collect();
    let remove = item
        .labels
        .iter()
        .filter(|l| !checked.contains(l))
        .cloned()
        .collect();
    (add, remove)
}

/// The label change as the confirm dialog states it: `+added −removed`.
pub fn labels_line(item: &ItemRef, add: &[String], remove: &[String]) -> String {
    let parts: Vec<String> = add
        .iter()
        .map(|l| format!("+{l}"))
        .chain(remove.iter().map(|l| format!("−{l}")))
        .collect();
    format!("{}: labels {}", item.label(), parts.join(" "))
}

/// Keys of the open label checklist.
pub fn label_picker_key(
    app: &mut App,
    item: ItemRef,
    mut picker: ChecklistPicker,
    key: KeyEvent,
) -> Vec<Effect> {
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => Vec::new(),
        KeyCode::Enter => {
            let (add, remove) = label_diff(&item, &picker.checked());
            if add.is_empty() && remove.is_empty() {
                app.info(format!("{}: labels unchanged", item.label()));
                return Vec::new();
            }
            let dialog = ConfirmDialog::new(
                "Change the labels on GitHub?",
                vec![labels_line(&item, &add, &remove)],
            );
            app.confirm(dialog, Action::EditLabels { item, add, remove });
            Vec::new()
        }
        KeyCode::Char(' ') => {
            picker.toggle();
            app.modal = Some(Modal::LabelPicker { item, picker });
            Vec::new()
        }
        _ => {
            if let Some(nav) = nav_of(key) {
                picker.nav(nav);
            }
            app.modal = Some(Modal::LabelPicker { item, picker });
            Vec::new()
        }
    }
}

/// GitHub took the change: say so and refetch what shows it.
pub fn on_updated(app: &mut App, update: &ItemUpdateDto) -> Vec<Effect> {
    let what = match &update.change {
        ItemChangeDto::Milestone { milestone } => {
            format!("milestone → {}", milestone.as_deref().unwrap_or("none"))
        }
        ItemChangeDto::Draft { draft } => {
            if *draft { "draft" } else { "ready for review" }.to_string()
        }
        ItemChangeDto::Labels { add, remove, .. } => {
            let parts: Vec<String> = add
                .iter()
                .map(|l| format!("+{l}"))
                .chain(remove.iter().map(|l| format!("−{l}")))
                .collect();
            format!("labels {}", parts.join(" "))
        }
        ItemChangeDto::Parent { parent } => match parent {
            Some(p) => format!("sub-issue of #{p}"),
            None => "no parent".to_string(),
        },
        ItemChangeDto::BlockedBy { by, blocked: true } => format!("blocked by #{by}"),
        ItemChangeDto::BlockedBy { by, blocked: false } => format!("no longer blocked by #{by}"),
        ItemChangeDto::Status { board, status } => format!("{board}: {status}"),
        ItemChangeDto::Assignees { add } => format!("assigned {}", add.join(", ")),
    };
    app.info(format!("{}#{}: {what}", update.repo, update.number));
    views::milestones::mark_items_stale(app);
    app.refresh.invalidate(crate::msg::Resource::IssueGraph);
    let shown = views::shown(app.view).to_vec();
    app.request(&shown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::update;
    use crate::msg::{Done, Loaded, Msg, Resource};
    use crate::testutil::*;
    use crate::widgets::Picker;

    /// On the PRs view, cursor on `o/a#1` (milestone v2.1, labels bug).
    fn on_prs() -> App {
        let mut app = app();
        update(&mut app, key('3'));
        update(&mut app, Msg::Loaded(Loaded::MyPrs(my_prs())));
        app
    }

    fn pr1() -> ItemRef {
        ItemRef {
            repo: "o/a".into(),
            kind: ItemKindDto::Pr,
            number: 1,
            milestone: Some("v2.1".into()),
            labels: vec!["bug".into()],
            parent: None,
            blocked_by: Vec::new(),
        }
    }

    fn label_picker(app: &App) -> &ChecklistPicker {
        match &app.modal {
            Some(Modal::LabelPicker { picker, .. }) => picker,
            other => panic!("no label picker: {other:?}"),
        }
    }

    fn open_labels(app: &mut App) {
        let fx = update(app, key('L'));
        assert_eq!(fx, vec![Effect::LoadLabelChoices { item: pr1() }]);
        update(
            app,
            Msg::LabelChoices {
                item: pr1(),
                result: Ok(labels()),
            },
        );
    }

    #[test]
    fn the_label_picker_pre_checks_the_current_labels() {
        let mut app = on_prs();
        open_labels(&mut app);
        let picker = label_picker(&app);
        assert_eq!(picker.checked(), ["bug"]);
        assert_eq!(picker.items.len(), 3);
    }

    #[test]
    fn confirming_labels_lists_the_exact_diff_and_y_sends_one_edit() {
        let mut app = on_prs();
        open_labels(&mut app);
        update(&mut app, code(KeyCode::Char(' '))); // uncheck bug
        update(&mut app, key('j'));
        update(&mut app, key('j'));
        update(&mut app, code(KeyCode::Char(' '))); // check wip
        assert_eq!(update(&mut app, code(KeyCode::Enter)), vec![]);
        match &app.modal {
            Some(Modal::Confirm { dialog, .. }) => {
                assert_eq!(dialog.lines, ["o/a#1: labels +wip −bug"]);
            }
            other => panic!("no confirm: {other:?}"),
        }
        let fx = update(&mut app, key('y'));
        let edits: Vec<&Effect> = fx
            .iter()
            .filter(|e| matches!(e, Effect::EditLabels { .. } | Effect::SetMilestone { .. }))
            .collect();
        assert_eq!(
            edits,
            [&Effect::EditLabels {
                item: pr1(),
                add: vec!["wip".into()],
                remove: vec!["bug".into()],
            }]
        );
        assert_eq!(app.modal, None);
    }

    #[test]
    fn unchanged_labels_ask_nothing_and_esc_cancels() {
        let mut app = on_prs();
        open_labels(&mut app);
        assert_eq!(update(&mut app, code(KeyCode::Enter)), vec![]);
        assert_eq!(app.modal, None);
        assert!(app.status.as_ref().unwrap().text.contains("unchanged"));
        open_labels(&mut app);
        update(&mut app, code(KeyCode::Char(' ')));
        assert_eq!(update(&mut app, code(KeyCode::Esc)), vec![]);
        assert_eq!(app.modal, None);
    }

    fn open_milestones(app: &mut App) -> Picker {
        let fx = update(app, key('m'));
        assert_eq!(fx, vec![Effect::LoadMilestoneChoices { item: pr1() }]);
        update(
            app,
            Msg::MilestoneChoices {
                item: pr1(),
                result: Ok(milestones().items),
            },
        );
        match &app.modal {
            Some(Modal::Picker { picker, .. }) => picker.clone(),
            other => panic!("no picker: {other:?}"),
        }
    }

    #[test]
    fn the_milestone_picker_offers_open_milestones_and_none() {
        let mut app = on_prs();
        let picker = open_milestones(&mut app);
        assert_eq!(picker.options.len(), 3, "{:?}", picker.options);
        assert!(picker.options[0].starts_with("v2.1"));
        assert!(picker.options[1].starts_with("v2.2"));
        assert!(picker.options[2].starts_with("none"));
        assert_eq!(picker.chosen(), Some(0), "starts on the current milestone");
    }

    #[test]
    fn none_removes_the_milestone_after_confirming() {
        let mut app = on_prs();
        open_milestones(&mut app);
        update(&mut app, key('G'));
        update(&mut app, code(KeyCode::Enter));
        match &app.modal {
            Some(Modal::Confirm { dialog, .. }) => {
                assert_eq!(dialog.lines, ["o/a#1: milestone v2.1 → none"]);
            }
            other => panic!("no confirm: {other:?}"),
        }
        let fx = update(&mut app, key('y'));
        assert!(
            fx.contains(&Effect::SetMilestone {
                item: pr1(),
                milestone: None
            }),
            "{fx:?}"
        );
    }

    #[test]
    fn picking_another_milestone_and_the_current_one() {
        let mut app = on_prs();
        open_milestones(&mut app);
        update(&mut app, key('j'));
        update(&mut app, code(KeyCode::Enter));
        match &app.modal {
            Some(Modal::Confirm { dialog, .. }) => {
                assert_eq!(dialog.lines, ["o/a#1: milestone v2.1 → v2.2"]);
            }
            other => panic!("no confirm: {other:?}"),
        }
        // `n` sends nothing.
        let fx = update(&mut app, key('n'));
        assert!(!fx.iter().any(|e| matches!(e, Effect::SetMilestone { .. })));
        open_milestones(&mut app);
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(app.modal, None, "the current milestone: nothing to ask");
    }

    #[test]
    fn a_milestone_line_without_a_current_milestone() {
        let mut item = pr1();
        item.milestone = None;
        item.number = 1613;
        assert_eq!(
            milestone_line(&item, Some("v2.1")),
            "o/a#1613: milestone → v2.1"
        );
    }

    #[test]
    fn load_failures_are_reported() {
        let mut app = on_prs();
        update(
            &mut app,
            Msg::LabelChoices {
                item: pr1(),
                result: Err(ErrorBody::new(vett_api::ErrorCode::Auth, "not logged in")),
            },
        );
        assert_eq!(app.modal, None);
        assert!(app.status.as_ref().unwrap().error);
    }

    #[test]
    fn an_update_refetches_the_view() {
        let mut app = on_prs();
        let fx = update(
            &mut app,
            Msg::Done(Done::ItemUpdated(Box::new(ItemUpdateDto {
                repo: "o/a".into(),
                kind: ItemKindDto::Pr,
                number: 1,
                change: ItemChangeDto::Labels {
                    add: vec!["wip".into()],
                    remove: vec![],
                    labels: vec!["wip".into()],
                },
            }))),
        );
        assert!(fx.contains(&Effect::Fetch(Resource::MyPrs)), "{fx:?}");
        assert!(app.status.as_ref().unwrap().text.contains("+wip"));
    }

    #[test]
    fn renders_the_label_picker_with_swatches_and_descriptions() {
        let mut app = on_prs();
        open_labels(&mut app);
        let screen = render(&app, 100, 24);
        assert!(screen.contains("Labels of o/a#1"), "{screen}");
        assert!(
            screen.contains("[x] ██ bug  Something is broken"),
            "{screen}"
        );
        assert!(screen.contains("[ ] ██ wip  Work in progress"), "{screen}");
        assert!(screen.contains("space toggle"));
        let buffer = render_buffer(&app, 100, 24);
        let swatches = find_symbol(&buffer, "█");
        assert!(
            swatches
                .iter()
                .any(|(_, _, fg)| *fg == ratatui::style::Color::Rgb(0xd7, 0x3a, 0x4a)),
            "{swatches:?}"
        );
    }
}
