//! The panel beside the graph: all there is to one step, to change or to read.

use eframe::egui::{self, RichText, Ui};
use vett_api::workflow::{
    AgentOptionDto, AssignmentDto, GraphDto, LiveDto, MAX_ROUNDS, NodeKind, NodeRunDto, NodeState,
    RedoDto, WorkflowNodeDto, WorkflowOptionsDto, before,
};

use super::graph;
use crate::components::{self as c, Tone, space};
use crate::icons::Icon;
use crate::theme;

/// What the person wants beyond the fields themselves.
#[derive(Debug, Clone, PartialEq)]
pub enum Wants {
    Remove(usize),
    Pass(String),
    Retry(String, Option<String>),
    Skip(String),
    /// To see the agent's session.
    Session(String),
}

/// An id as it is typed: the steps that need it are told once it is whole.
#[derive(Debug, Clone, Default)]
pub struct IdField {
    of: Option<usize>,
    text: String,
    wrong: Option<String>,
}

const KINDS: [NodeKind; 3] = [NodeKind::Agent, NodeKind::Check, NodeKind::Approval];
/// What a menu calls an option that is not set.
const UNSET: &str = "project's setting";

fn dim(ui: &mut Ui, text: impl Into<String>) {
    let text = RichText::new(text).size(12.5).color(theme::text3());
    ui.add(egui::Label::new(text).wrap());
}

fn plain(ui: &mut Ui, text: impl Into<String>) {
    let text = RichText::new(text).size(13.0).color(theme::text2());
    ui.add(egui::Label::new(text).wrap());
}

/// Lines of a text field as a list: none for an empty one. Blank ones go when it is saved.
fn lines(ui: &mut Ui, id: &str, list: &mut Vec<String>) {
    let mut text = list.join("\n");
    if area(ui, id, &mut text, 2) {
        *list = if text.is_empty() {
            Vec::new()
        } else {
            text.split('\n').map(str::to_owned).collect()
        };
    }
}

/// A field of several lines, as tall as its text; whether it changed.
pub fn area(ui: &mut Ui, id: &str, text: &mut String, rows: usize) -> bool {
    egui::Frame::new()
        .fill(theme::bg1())
        .stroke(egui::Stroke::new(1.0, theme::line_hi()))
        .corner_radius(theme::R_WIDGET)
        .inner_margin(egui::Margin::symmetric(10, 7))
        .show(ui, |ui| {
            let edit = egui::TextEdit::multiline(text)
                .id_salt(id)
                .frame(egui::Frame::NONE)
                .desired_rows(rows)
                .desired_width(f32::INFINITY);
            ui.add(edit).changed()
        })
        .inner
}

pub fn entry(ui: &mut Ui, label: &str, checked: bool, enabled: bool) -> bool {
    let color = if enabled {
        theme::text()
    } else {
        theme::text3()
    };
    let entry = c::MenuEntry {
        label,
        color,
        checked: Some(checked),
    };
    ui.add_enabled(enabled, entry).clicked()
}

/// A menu of `known`, with what is set even when it is not among them.
fn pick(ui: &mut Ui, id: &str, value: &mut Option<String>, known: &[String]) -> bool {
    let was = value.clone();
    let shown = value.clone().unwrap_or_else(|| UNSET.to_owned());
    let width = ui.available_width();
    c::select(id, &shown, width).show_ui(ui, |ui| {
        if entry(ui, UNSET, value.is_none(), true) {
            *value = None;
        }
        let other = was.iter().filter(|w| !known.contains(w));
        for k in known.iter().chain(other) {
            if entry(ui, k, was.as_ref() == Some(k), true) {
                *value = Some(k.clone());
            }
        }
    });
    *value != was
}

/// The agent, model, effort and profile of a step. `verifier`: only agents that can be one.
fn assignment(
    ui: &mut Ui,
    id: &str,
    a: &mut AssignmentDto,
    options: &WorkflowOptionsDto,
    verifier: bool,
) {
    let was = a.agent.clone();
    let shown = was.clone().unwrap_or_else(|| UNSET.to_owned());
    c::field(ui, "Agent", false, |ui| {
        let width = ui.available_width();
        c::select((id, "agent"), &shown, width).show_ui(ui, |ui| {
            if entry(ui, UNSET, was.is_none(), true) {
                a.agent = None;
            }
            for o in &options.agents {
                let fit = o.can_verify || !verifier;
                let label = match (o.installed, fit) {
                    (false, _) => format!("{} (not installed)", o.name),
                    (_, false) => format!("{} (cannot verify)", o.name),
                    _ => o.name.clone(),
                };
                let on = was.as_ref() == Some(&o.name);
                if entry(ui, &label, on, o.installed && fit) {
                    a.agent = Some(o.name.clone());
                }
            }
        });
    });
    let mut other = a.agent != was;
    if other {
        // Another agent knows neither.
        (a.model, a.effort) = (None, None);
    }
    let of = |name: &Option<String>| {
        options
            .agents
            .iter()
            .find(|o| Some(&o.name) == name.as_ref())
    };
    let empty = AgentOptionDto::default();
    let known = of(&a.agent).unwrap_or(&empty);
    c::field(ui, "Model", false, |ui| {
        ui.horizontal(|ui| {
            let mut text = a.model.clone().unwrap_or_default();
            let menu = c::Button::new("Known").small().opens();
            let room = if known.models.is_empty() {
                0.0
            } else {
                menu.width(ui) + space::SM
            };
            let width = ui.available_width() - room;
            if c::text_field(ui, &mut text, UNSET, false, width).changed() {
                a.model = Some(text).filter(|t| !t.trim().is_empty());
                other = true;
            }
            if !known.models.is_empty() {
                let button = ui.add(menu);
                egui::Popup::menu(&button).show(|ui| {
                    for m in &known.models {
                        if entry(ui, m, a.model.as_ref() == Some(m), true) {
                            a.model = Some(m.clone());
                            other = true;
                        }
                    }
                });
            }
        });
    });
    c::field(ui, "Effort", false, |ui| {
        other |= pick(ui, &format!("{id}-effort"), &mut a.effort, &known.efforts);
    });
    c::field(ui, "Profile", false, |ui| {
        other |= pick(
            ui,
            &format!("{id}-profile"),
            &mut a.profile,
            &options.profiles,
        );
    });
    if other {
        // It was about what the person just changed.
        a.why = None;
    }
    why(ui, a);
}

fn why(ui: &mut Ui, a: &AssignmentDto) {
    if let Some(why) = a.why.as_ref().filter(|w| !w.trim().is_empty()) {
        dim(ui, format!("Why: {why}"));
        ui.add_space(space::MD);
    }
}

/// Makes the step another kind, without what only the old one has.
fn turn(n: &mut WorkflowNodeDto, kind: NodeKind) {
    n.kind = kind;
    if kind != NodeKind::Agent {
        (n.run_by, n.verify_by, n.writes) = (None, None, false);
        n.paths.clear();
    }
    if kind == NodeKind::Approval {
        n.redo = None;
    }
    n.command = (kind == NodeKind::Check).then(String::new);
}

/// Gives step `i` another id, also where others need it.
pub fn rename(graph: &mut GraphDto, i: usize, to: &str) -> Result<(), String> {
    let to = to.trim();
    if to.is_empty() {
        return Err("an id cannot be empty".to_owned());
    }
    let taken = |(j, n): (usize, &WorkflowNodeDto)| j != i && n.id == to;
    if graph.nodes.iter().enumerate().any(taken) {
        return Err(format!("another step is called `{to}`"));
    }
    let was = std::mem::replace(&mut graph.nodes[i].id, to.to_owned());
    // Of two steps with one id, the others need the first.
    if !graph.nodes.iter().any(|n| n.id == was) {
        let needs = graph.nodes.iter_mut().flat_map(|n| &mut n.needs);
        for need in needs.filter(|need| **need == was) {
            to.clone_into(need);
        }
        let loops = graph.nodes.iter_mut().filter_map(|n| n.redo.as_mut());
        for redo in loops.filter(|redo| redo.step == was) {
            to.clone_into(&mut redo.step);
        }
    }
    Ok(())
}

impl IdField {
    /// Gives the step what was typed for it, when the keyboard did not leave the field yet.
    pub fn commit(&mut self, graph: &mut GraphDto) {
        if let Some(i) = self.of.filter(|i| *i < graph.nodes.len()) {
            self.wrong = rename(graph, i, &self.text).err();
            self.text.clone_from(&graph.nodes[i].id);
        }
    }
}

fn id_field(ui: &mut Ui, field: &mut IdField, graph: &mut GraphDto, i: usize) {
    if field.of != Some(i) {
        field.commit(graph);
        *field = IdField {
            of: Some(i),
            text: graph.nodes[i].id.clone(),
            wrong: None,
        };
    }
    c::field(ui, "Id", true, |ui| {
        let width = ui.available_width();
        let r = c::text_field(
            ui,
            &mut field.text,
            "letters, digits, - and _",
            false,
            width,
        );
        if r.lost_focus() {
            field.commit(graph);
        }
        if let Some(wrong) = &field.wrong {
            ui.label(RichText::new(wrong).size(12.5).color(theme::red()));
        }
    });
}

/// The fields of step `i`, which may be changed.
#[allow(clippy::too_many_lines, reason = "one field after another")]
pub fn edit(
    ui: &mut Ui,
    graph: &mut GraphDto,
    i: usize,
    id: &mut IdField,
    options: &WorkflowOptionsDto,
    problems: &[(Option<String>, String)],
) -> Option<Wants> {
    let mut wants = None;
    let mine = graph.nodes[i].id.clone();
    for (_, why) in problems.iter().filter(|(of, _)| of.as_ref() == Some(&mine)) {
        c::alert(ui, Tone::Danger, why);
        ui.add_space(space::SM);
    }
    // Before the rest: it may change what others need.
    c::field(ui, "Title", true, |ui| {
        let width = ui.available_width();
        c::text_field(ui, &mut graph.nodes[i].title, "What it is", false, width);
    });
    id_field(ui, id, graph, i);
    let kind = graph.nodes[i].kind;
    c::field(ui, "Kind", false, |ui| {
        ui.horizontal_wrapped(|ui| {
            for k in KINDS {
                let button = c::Button::new(graph::kind(k).0).small().selected(k == kind);
                if ui.add(button).clicked() && k != kind {
                    turn(&mut graph.nodes[i], k);
                }
            }
        });
    });
    let kind = graph.nodes[i].kind;
    let goal = match kind {
        NodeKind::Agent => "Goal",
        NodeKind::Check => "Note",
        NodeKind::Approval => "Question",
    };
    c::field(ui, goal, kind == NodeKind::Agent, |ui| {
        area(ui, "goal", &mut graph.nodes[i].goal, 3);
    });
    needs(ui, graph, i);
    redo(ui, graph, i);

    let n = &mut graph.nodes[i];
    match kind {
        NodeKind::Check => {
            c::field(ui, "Command", true, |ui| {
                let width = ui.available_width();
                let command = n.command.get_or_insert_default();
                c::text_field(ui, command, "cargo test", false, width);
            });
            ui.add(c::Checkbox::new(&mut n.waits, "Only waits, as for CI"))
                .on_hover_text("It takes no place in the build queue");
            ui.add_space(space::SM);
        }
        NodeKind::Agent => {
            c::field(ui, "Done when", false, |ui| {
                lines(ui, "done", &mut n.done_when);
                dim(ui, "One condition per line.");
            });
            ui.add(c::Checkbox::new(&mut n.writes, "Changes files"));
            if n.writes {
                n.redo = None;
            }
            ui.add_space(space::SM);
            if n.writes {
                c::field(ui, "Files", false, |ui| {
                    lines(ui, "paths", &mut n.paths);
                    dim(ui, "One pattern per line, such as src/**.");
                });
            }
            c::section_title(ui, "Done by", None);
            ui.add_space(space::SM);
            let mut by = n.run_by.clone().unwrap_or_default();
            assignment(ui, "run", &mut by, options, false);
            n.run_by = Some(by).filter(|by| *by != AssignmentDto::default());

            let mut verified = n.verify_by.is_some();
            let check = c::Checkbox::new(&mut verified, "Verified by another session");
            if ui.add(check).changed() {
                n.verify_by = verified.then(AssignmentDto::default);
            }
            ui.add_space(space::SM);
            if let Some(by) = &mut n.verify_by {
                assignment(ui, "verify", by, options, true);
            }
        }
        NodeKind::Approval => {}
    }
    ui.add_space(space::SM);
    let remove = c::Button::new("Remove step").variant(c::Variant::Danger);
    if ui.add(remove).clicked() {
        wants = Some(Wants::Remove(i));
    }
    wants
}

/// What must have passed before: also a way to connect steps without the mouse.
fn needs(ui: &mut Ui, graph: &mut GraphDto, i: usize) {
    let title = |graph: &GraphDto, id: &str| {
        let n = graph.nodes.iter().find(|n| n.id == id);
        n.map_or_else(|| id.to_owned(), |n| n.title.clone())
    };
    let mut drop = None;
    c::field(ui, "After", false, |ui| {
        for (at, need) in graph.nodes[i].needs.iter().enumerate() {
            ui.push_id(at, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .add(c::IconButton::new(Icon::Close, "Disconnect"))
                        .clicked()
                    {
                        drop = Some(at);
                    }
                    plain(ui, title(graph, need));
                });
            });
        }
        let has = &graph.nodes[i].needs;
        let free = |(j, n): &(usize, &WorkflowNodeDto)| *j != i && !has.contains(&n.id);
        let others = graph.nodes.iter().enumerate().filter(free);
        let others: Vec<String> = others.map(|(_, n)| n.id.clone()).collect();
        if !others.is_empty() {
            let button = ui.add(c::Button::new("Add a step before it").small().opens());
            egui::Popup::menu(&button).show(|ui| {
                for id in others {
                    if entry(ui, &title(graph, &id), false, true) {
                        graph.nodes[i].needs.push(id);
                    }
                }
            });
        }
    });
    if let Some(at) = drop {
        graph.nodes[i].needs.remove(at);
    }
}

/// What happens when step `i` finds problems: a loop back to a step before it.
fn redo(ui: &mut Ui, graph: &mut GraphDto, i: usize) {
    const ASK: &str = "stop there";
    let n = &graph.nodes[i];
    if n.kind == NodeKind::Approval || n.writes {
        return;
    }
    let earlier = before(graph, &n.id);
    let agents =
        graph.nodes.iter().enumerate().filter(|(j, o)| {
            *j != i && o.kind == NodeKind::Agent && earlier.contains(o.id.as_str())
        });
    let agents: Vec<(String, String)> = agents
        .map(|(_, o)| (o.id.clone(), o.title.clone()))
        .collect();
    let now = n.redo.clone();
    if agents.is_empty() && now.is_none() {
        return;
    }
    let mut new = now.clone();
    c::field(ui, "When it finds problems", false, |ui| {
        let shown = now.as_ref().map_or_else(
            || ASK.to_owned(),
            |r| {
                let to = agents.iter().find(|(id, _)| *id == r.step);
                format!("go back to {}", to.map_or(&r.step, |(_, title)| title))
            },
        );
        let width = ui.available_width();
        c::select("redo", &shown, width).show_ui(ui, |ui| {
            if entry(ui, ASK, now.is_none(), true) {
                new = None;
            }
            for (id, title) in &agents {
                let on = now.as_ref().is_some_and(|r| r.step == *id);
                if entry(ui, &format!("go back to {title}"), on, true) {
                    new = Some(RedoDto {
                        step: id.clone(),
                        times: now.as_ref().map_or(3, |r| r.times),
                    });
                }
            }
        });
        if let Some(redo) = &mut new {
            ui.add_space(space::XS);
            ui.horizontal(|ui| {
                dim(ui, "at most");
                for times in 1..=MAX_ROUNDS {
                    let label = format!("{times}×");
                    let button = c::Button::new(&label).small().selected(times == redo.times);
                    if ui.add(button).clicked() {
                        redo.times = times;
                    }
                }
            });
            dim(
                ui,
                "That step and all after it run again, with what was found. Then it asks you.",
            );
        }
    });
    graph.nodes[i].redo = new;
}

fn goes_back(redo: &RedoDto, rounds: u32) -> String {
    let RedoDto { step, times } = redo;
    format!("The work goes back to `{step}`: {rounds} of {times} times so far.")
}

/// Leads to the session of a step at work.
fn look_on(ui: &mut Ui, n: &WorkflowNodeDto, run: &NodeRunDto) -> Option<Wants> {
    let verifies = run.state == NodeState::Verifying;
    let session = run.attempts.last().and_then(|a| {
        let of = if verifies {
            &a.verifier_session
        } else {
            &a.session
        };
        of.as_ref()
    });
    let mut wants = None;
    if let Some(session) = session {
        let label = if verifies {
            "Show its verifier's session"
        } else if n.kind == NodeKind::Check {
            "Show its output"
        } else {
            "Show its session"
        };
        let show = c::Button::primary(label).icon(Icon::Terminal);
        if ui.add(show).clicked() {
            wants = Some(Wants::Session(session.clone()));
        }
        ui.add_space(space::SM);
    }
    wants
}

/// A step that cannot be changed, and how it is doing. `acts`: the run still takes actions.
pub fn read(
    ui: &mut Ui,
    n: &WorkflowNodeDto,
    run: &NodeRunDto,
    live: Option<&LiveDto>,
    note: &mut String,
    acts: bool,
) -> Option<Wants> {
    let mut wants = None;
    ui.label(
        RichText::new(&n.title)
            .font(egui::FontId::new(15.0, theme::bold()))
            .color(theme::text()),
    );
    ui.add_space(space::SM);
    let (word, tone, _) = graph::told_state(run.state, run.by_hand);
    ui.horizontal(|ui| {
        ui.add(c::Badge::new(graph::kind(n.kind).0, Tone::Neutral));
        ui.add(c::Badge::new(word, tone).dot());
    });
    ui.add_space(space::SM);
    if let Some(reason) = &run.reason {
        let tone = if tone == Tone::Neutral {
            Tone::Info
        } else {
            tone
        };
        c::alert(ui, tone, reason);
        ui.add_space(space::SM);
    }
    let at_work = graph::runs(run.state);
    if let Some(live) = live.filter(|_| at_work) {
        doing(ui, live);
    }
    if at_work {
        wants = look_on(ui, n, run);
    }
    if acts && matches!(run.state, NodeState::Waiting | NodeState::Failed) {
        wants = answer(ui, n, note).or(wants);
        ui.add_space(space::MD);
    }

    let mut section = |title: &str, body: &dyn Fn(&mut Ui)| {
        c::section_title(ui, title, None);
        ui.add_space(space::XS);
        body(ui);
        ui.add_space(space::MD);
    };
    if !run.attempts.is_empty() {
        section("Attempts", &|ui| attempts(ui, run));
    }
    if !n.goal.trim().is_empty() {
        section("Goal", &|ui| plain(ui, &n.goal));
    }
    if let Some(command) = &n.command {
        section("Command", &|ui| {
            ui.add(egui::Label::new(RichText::new(command).monospace()).wrap());
        });
    }
    if let Some(redo) = &n.redo {
        section("When it finds problems", &|ui| {
            plain(ui, goes_back(redo, run.rounds));
        });
    }
    if !n.done_when.is_empty() {
        section("Done when", &|ui| {
            for d in &n.done_when {
                plain(ui, format!("• {d}"));
            }
        });
    }
    if n.kind == NodeKind::Agent {
        section("Done by", &|ui| {
            plain(ui, graph::assigned(n.run_by.as_ref()));
            if let Some(by) = &n.run_by {
                why(ui, by);
            }
        });
        section("Verified by", &|ui| match &n.verify_by {
            Some(by) => {
                plain(ui, graph::assigned(Some(by)));
                why(ui, by);
            }
            None => dim(ui, "nobody"),
        });
    }
    if !n.paths.is_empty() {
        section("Files", &|ui| plain(ui, n.paths.join("\n")));
    }
    wants
}

/// What a step that waits for a person can be told.
fn answer(ui: &mut Ui, n: &WorkflowNodeDto, note: &mut String) -> Option<Wants> {
    let mut wants = None;
    let approval = n.kind == NodeKind::Approval;
    if !approval {
        c::field(ui, "Note for the next try", false, |ui| {
            area(ui, "note", note, 2);
        });
    }
    ui.horizontal_wrapped(|ui| {
        let pass = if approval { "Approve step" } else { "Pass" };
        let pass = c::Button::new(pass).icon(Icon::Check);
        if !approval
            && ui
                .add(c::Button::primary("Retry").icon(Icon::Refresh))
                .clicked()
        {
            let note = std::mem::take(note);
            let note = Some(note.trim().to_owned()).filter(|t| !t.is_empty());
            wants = Some(Wants::Retry(n.id.clone(), note));
        }
        if ui
            .add(pass)
            .on_hover_text("Go on as if it passed")
            .clicked()
        {
            wants = Some(Wants::Pass(n.id.clone()));
        }
        // What comes after an approval runs when it is skipped: that would be a yes.
        if !approval && ui.add(c::Button::new("Skip")).clicked() {
            wants = Some(Wants::Skip(n.id.clone()));
        }
    });
    wants
}

fn doing(ui: &mut Ui, live: &LiveDto) {
    dim(ui, format!("At it for {}", live.elapsed()));
    if let Some(latest) = &live.latest {
        ui.add(egui::Label::new(RichText::new(latest).monospace().size(12.5)).wrap());
    }
    ui.add_space(space::SM);
}

fn attempts(ui: &mut Ui, run: &NodeRunDto) {
    for (i, a) in run.attempts.iter().enumerate().rev() {
        egui::Frame::new()
            .fill(theme::bg1())
            .corner_radius(theme::R_WIDGET)
            .inner_margin(10.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let cost = a
                    .cost_usd
                    .map(|c| format!(" · ${c:.2}"))
                    .unwrap_or_default();
                dim(ui, format!("Attempt {}{cost}", i + 1));
                if !a.summary.trim().is_empty() {
                    plain(ui, a.summary.trim());
                }
                for f in &a.findings {
                    let text = RichText::new(format!("✗ {f}")).size(13.0);
                    ui.add(egui::Label::new(text.color(theme::red())).wrap());
                }
            });
        ui.add_space(space::XS);
    }
}
