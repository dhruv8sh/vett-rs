//! The Workflows view: the workflows people saved, and the ones their tasks go through. An
//! agent may suggest one for a task; a person changes it and approves it, and then sees it
//! run. The daemon does the work ([`desk`]); this shows it and asks.

mod desk;
mod graph;
mod side;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{self, Align, Id, Layout, RichText, Ui, vec2};
use vett_api::TaskDto;
use vett_api::workflow::{
    GraphDto, LiveDto, MAX_NODES, NewRunReq, NodeKind, NodeState, RunActionReq, RunProgressDto,
    RunState, SaveWorkflowReq, SuggestReq, SuggestionDto, WorkflowDto, WorkflowNodeDto,
    WorkflowOptionsDto, WorkflowRunDto, checks_after, validate,
};
use vett_client::Client;

use crate::components::{self as c, Tone, space};
use crate::icons::{self, Icon};
use crate::theme;
use desk::{Ask, Desk, Done, Told};
use graph::{Did, Look, View};
use side::{IdField, Wants};

const LIST_WIDE: f32 = 236.0;
const SIDE_WIDE: f32 = 316.0;

/// What the main area shows.
#[derive(Debug, Clone, PartialEq, Default)]
enum Page {
    #[default]
    Nothing,
    /// The ways to make a workflow.
    New,
    /// A saved workflow, or a new one, in the editor.
    Workflow,
    /// Starting a workflow for the task with this id.
    Task(String),
    Run(String),
}

/// What the editor changes.
#[derive(Debug, Clone, PartialEq)]
enum Of {
    New,
    Saved(String),
    /// The graph of a run that waits for its approval.
    Draft(String),
}

/// A graph being changed.
struct Editor {
    of: Of,
    now: SaveWorkflowReq,
    /// As the daemon has it; none for one it does not have.
    was: Option<SaveWorkflowReq>,
    id: IdField,
    improve: Improve,
}

/// Having an agent change the graph of the editor.
#[derive(Default)]
struct Improve {
    /// What is typed for it.
    text: String,
    /// What it was asked before, oldest first.
    earlier: Vec<String>,
    /// The project the workflow was suggested for.
    project: Option<String>,
    at_work: bool,
    /// What it said of its last answer, and the workflow before that.
    last: Option<(String, SaveWorkflowReq)>,
}

impl Editor {
    fn new(of: Of, now: SaveWorkflowReq) -> Self {
        let was = (of != Of::New).then(|| now.clone());
        let id = IdField::default();
        let improve = Improve::default();
        Self {
            of,
            now,
            was,
            id,
            improve,
        }
    }

    fn dirty(&self) -> bool {
        self.was.as_ref() != Some(&self.now)
    }

    /// What is sent: without the blank lines of someone still typing.
    fn finished(&mut self) -> SaveWorkflowReq {
        self.id.commit(&mut self.now.graph);
        let w = &mut self.now;
        w.name = w.name.trim().to_owned();
        for n in &mut w.graph.nodes {
            for list in [&mut n.paths, &mut n.done_when] {
                for line in list.iter_mut() {
                    *line = line.trim().to_owned();
                }
                list.retain(|line| !line.is_empty());
            }
        }
        w.clone()
    }
}

/// What the daemon is doing for the person.
#[derive(Debug, Clone, PartialEq)]
enum Doing {
    /// Saves what the editor had.
    Save(SaveWorkflowReq),
    /// Saves a draft as a workflow, which the editor does not go to.
    Copy,
    /// Starts the draft of the editor.
    Approve,
    Other,
}

/// What is asked before something is lost.
#[derive(Debug, Clone, PartialEq)]
enum Question {
    /// The changes, by going there.
    Leave(Go),
    CloseWindow,
    Delete {
        id: String,
        name: String,
    },
    Cancel(String),
    /// Under which name a draft is saved.
    Copy(String),
}

/// Where the person wants to go.
#[derive(Debug, Clone, PartialEq)]
enum Go {
    To(Page),
    /// The editor, with this one.
    Edit(Of, SaveWorkflowReq),
}

#[derive(Default)]
pub struct Workflows {
    desk: Option<Desk>,
    open: bool,
    saved: Option<Vec<WorkflowDto>>,
    runs: Option<Vec<WorkflowRunDto>>,
    tasks: Option<Vec<TaskDto>>,
    /// By project.
    options: BTreeMap<String, WorkflowOptionsDto>,
    /// Why those of what is shown are missing.
    no_options: Option<String>,
    /// Why nothing new is heard.
    away: Option<String>,
    refused: Option<String>,
    said: Option<String>,
    page: Page,
    editor: Option<Editor>,
    view: View,
    doing: Option<Doing>,
    question: Option<Question>,
    /// An agent makes a workflow from this prompt.
    suggesting: Option<SuggestReq>,
    /// What it made, and of what, until the person looks at it.
    suggested: Option<(SaveWorkflowReq, SuggestReq)>,
    /// The prompt for that, and the project it is about; none: any.
    idea: String,
    idea_project: Option<String>,
    /// The task a new workflow is for.
    for_task: Option<String>,
    /// What a person types for a run.
    wish: String,
    cap: String,
    note: String,
    /// An agent's session to show in the terminal.
    session: Option<String>,
    /// What the steps of runs at work are doing, by run and step; the planner's step is "".
    live: BTreeMap<String, BTreeMap<String, LiveDto>>,
    /// The approvals, by run and step, that the person will answer later.
    later: BTreeSet<(String, String)>,
}

fn words(s: RunState) -> (&'static str, Tone) {
    match s {
        RunState::Planning => ("Planning", Tone::Info),
        RunState::Draft => ("To approve", Tone::Warning),
        RunState::Running => ("Running", Tone::Info),
        RunState::Waiting => ("Waiting for you", Tone::Warning),
        RunState::Done => ("Done", Tone::Success),
        RunState::Failed => ("Failed", Tone::Danger),
        RunState::Cancelled => ("Cancelled", Tone::Neutral),
    }
}

fn over(s: RunState) -> bool {
    matches!(s, RunState::Done | RunState::Failed | RunState::Cancelled)
}

/// A cost cap as it is typed: none for nothing.
fn cap(text: &str) -> Result<Option<f64>, String> {
    let text = text.trim().trim_start_matches('$');
    if text.is_empty() {
        return Ok(None);
    }
    match text.parse::<f64>() {
        Ok(usd) if usd.is_finite() && usd > 0.0 => Ok(Some(usd)),
        _ => Err(format!("`{text}` is not an amount in dollars")),
    }
}

fn title(ui: &mut Ui, text: &str) {
    let font = egui::FontId::new(16.0, theme::bold());
    ui.label(RichText::new(text).font(font).color(theme::text()));
}

impl Workflows {
    /// Asks the daemon behind `client` from now on.
    pub fn follow(&mut self, ctx: &egui::Context, client: Client) {
        match Desk::open(client, ctx.clone()) {
            Ok(desk) => self.desk = Some(desk),
            Err(e) => self.away = Some(format!("cannot ask the daemon: {e}")),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn show_or_hide(&mut self) {
        self.open = !self.open;
        if self.open && self.away.is_some() {
            self.ask(Ask::Refresh);
        }
    }

    /// An ordinary page is shown. What was being changed stays as it is.
    pub fn leave(&mut self) {
        self.open = false;
    }

    /// Whether a run waits for the person.
    pub fn calls(&self) -> bool {
        let waits = |r: &WorkflowRunDto| matches!(r.state, RunState::Waiting | RunState::Draft);
        self.runs.iter().flatten().any(waits)
    }

    /// Whether it waits for an answer, which takes the keys.
    pub fn asks(&self) -> bool {
        self.question.is_some() || self.to_approve().is_some()
    }

    /// An agent's session the person wants to see.
    pub fn take_session(&mut self) -> Option<String> {
        self.session.take()
    }

    fn dirty(&self) -> bool {
        self.editor.as_ref().is_some_and(Editor::dirty)
    }

    /// Holds the window back while there are changes to lose; whether it did.
    pub fn holds_window(&mut self, ctx: &egui::Context) -> bool {
        if !ctx.input(|i| i.viewport().close_requested()) || !(self.dirty() || self.improving()) {
            return false;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        self.open = true;
        self.question = Some(Question::CloseWindow);
        true
    }

    fn ask(&self, ask: Ask) {
        if let Some(desk) = &self.desk {
            let _ = desk.asks.send(ask);
        }
    }

    /// Asks for something that changes things: one at a time.
    fn request(&mut self, doing: Doing, ask: Ask) {
        if self.doing.is_none() {
            (self.refused, self.said) = (None, None);
            self.doing = Some(doing);
            self.ask(ask);
        }
    }

    /// Takes what the daemon said since the last frame.
    pub fn pump(&mut self) {
        while let Some(told) = self.desk.as_ref().and_then(|d| d.told.try_recv().ok()) {
            match told {
                Told::Workflows(list) => {
                    self.away = None;
                    self.saved = Some(list);
                    self.follow_saved();
                }
                Told::Runs(list) => {
                    self.away = None;
                    self.runs = Some(list);
                    self.forget_answered();
                    self.follow_run();
                    self.want_options();
                }
                Told::Tasks(list) => self.tasks = Some(list),
                Told::Progress(list) => {
                    let of = |r: RunProgressDto| {
                        let steps = r.steps.into_iter().filter_map(|s| Some((s.id, s.live?)));
                        let planner = r.live.map(|l| (String::new(), l));
                        (r.run, steps.chain(planner).collect())
                    };
                    self.live = list.into_iter().map(of).collect();
                }
                Told::Options(project, o) => {
                    self.no_options = None;
                    self.options.insert(project, o);
                }
                Told::NoOptions(why) => self.no_options = Some(why),
                Told::Away(why) => self.away = Some(why),
                Told::Suggested(found) if self.improving() => self.improved(found),
                Told::Suggested(found) => {
                    // None: it was stopped just as it answered.
                    let Some(req) = self.suggesting.take() else {
                        continue;
                    };
                    let name = found.name.trim();
                    let name = if name.is_empty() {
                        "New workflow"
                    } else {
                        name
                    };
                    let made = SaveWorkflowReq {
                        name: name.to_owned(),
                        description: found.why,
                        graph: found.graph,
                    };
                    self.suggested = Some((made, req));
                    // Elsewhere the person is not interrupted.
                    if self.page == Page::New {
                        self.show_suggested();
                    }
                }
                Told::NotSuggested(why) => {
                    if let Some(e) = &mut self.editor {
                        e.improve.at_work = false;
                    }
                    self.suggesting = None;
                    self.refused = Some(why);
                }
                Told::Refused(why) => {
                    self.doing = None;
                    self.refused = Some(why);
                    // It may have been done in part, or be about something that changed.
                    self.ask(Ask::Refresh);
                }
                Told::Done(done) => self.done(done),
            }
        }
    }

    fn done(&mut self, done: Done) {
        let doing = self.doing.take();
        if doing == Some(Doing::Approve) {
            self.editor = None;
        }
        match done {
            Done::Saved(w) => {
                if let Some(Doing::Save(sent)) = doing
                    && let Some(e) = &mut self.editor
                {
                    // What was typed since is still to be saved.
                    e.of = Of::Saved(w.id.clone());
                    e.was = Some(sent);
                }
                self.said = Some(format!("Saved `{}`.", w.name));
                let list = self.saved.get_or_insert_default();
                match list.iter_mut().find(|o| o.id == w.id) {
                    Some(old) => *old = w,
                    None => list.push(w),
                }
            }
            Done::Deleted(id) => {
                if let Some(list) = &mut self.saved {
                    list.retain(|w| w.id != id);
                }
                if self.editor.as_ref().is_some_and(|e| e.of == Of::Saved(id)) {
                    self.arrive(Go::To(Page::Nothing));
                }
            }
            Done::Run(run) => {
                let id = run.id.clone();
                let list = self.runs.get_or_insert_default();
                let new = if let Some(old) = list.iter_mut().find(|r| r.id == id) {
                    *old = *run;
                    false
                } else {
                    list.insert(0, *run);
                    true
                };
                if new {
                    self.wish.clear();
                    self.arrive(Go::To(Page::Run(id)));
                } else {
                    self.follow_run();
                }
            }
        }
    }

    /// The steps that wait for an approval, as (run, place in its graph).
    fn approvals(&self) -> impl Iterator<Item = (&WorkflowRunDto, usize)> {
        let runs = self.runs.iter().flatten();
        let runs = runs.filter(|r| matches!(r.state, RunState::Running | RunState::Waiting));
        runs.flat_map(|r| {
            let nodes = r.graph.nodes.iter().enumerate();
            nodes
                .filter(|(_, n)| {
                    let waits = graph::state_of(&r.nodes, n) == NodeState::Waiting;
                    waits && n.kind == NodeKind::Approval
                })
                .map(move |(i, _)| (r, i))
        })
    }

    /// The approval to ask for now.
    fn to_approve(&self) -> Option<(&WorkflowRunDto, usize)> {
        let later = |r: &WorkflowRunDto, i: usize| {
            let step = (r.id.clone(), r.graph.nodes[i].id.clone());
            self.later.contains(&step)
        };
        self.approvals().find(|(r, i)| !later(r, *i))
    }

    /// One that is asked for again, after a loop, is shown again.
    fn forget_answered(&mut self) {
        let waits = self.approvals();
        let waits = waits.map(|(r, i)| (r.id.clone(), r.graph.nodes[i].id.clone()));
        let waits: BTreeSet<_> = waits.collect();
        self.later.retain(|step| waits.contains(step));
    }

    /// Asks for an approval, over whatever page is shown.
    fn approve(&mut self, ctx: &egui::Context) {
        let Some((run, i)) = self.to_approve() else {
            return;
        };
        let (run, n) = (run.clone(), run.graph.nodes[i].clone());
        let task = self.tasks.iter().flatten();
        let mut task = task.filter(|t| t.slug == run.task && t.project == run.project);
        let task = task.next().map_or(&run.task, |t| &t.name);
        let place = format!("{task} · {}", run.project);
        let mut later = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let (mut yes, mut show) = (false, false);
        egui::Modal::new(Id::unique("workflows-approval"))
            .frame(c::surface(None).inner_margin(egui::Margin::same(22)))
            .show(ctx, |ui| {
                ui.set_width(480.0);
                title(ui, n.title.trim());
                hint(ui, &place);
                ui.add_space(space::MD);
                // The buttons stay in view, whatever there is to read.
                let room = ui.ctx().content_rect().height() - 260.0;
                egui::ScrollArea::vertical()
                    .id_salt("workflows-approval-text")
                    .max_height(room.max(80.0))
                    .auto_shrink([false, true])
                    .show(ui, |ui| to_read(ui, &run, &n));
                if let Some(why) = &self.refused {
                    ui.add_space(space::SM);
                    c::alert(ui, Tone::Danger, why);
                }
                ui.add_space(space::LG);
                let row = vec2(ui.available_width(), 32.0);
                ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
                    let button = c::Button::primary("Approve").icon(Icon::Check);
                    yes = ui.add_enabled(self.doing.is_none(), button).clicked();
                    ui.add_space(space::SM);
                    later |= ui.add(c::Button::new("Later")).clicked();
                    ui.add_space(space::SM);
                    show = ui.add(c::Button::ghost("Show workflow")).clicked();
                });
            });
        if yes {
            let action = RunActionReq::PassNode { node: n.id };
            self.request(Doing::Other, Ask::Act(run.id, action));
        } else if later || show {
            self.later.insert((run.id.clone(), n.id));
            if show {
                self.open = true;
                self.go(Go::To(Page::Run(run.id)));
            }
        }
    }

    fn show_suggested(&mut self) {
        if let Some((w, req)) = self.suggested.take() {
            self.idea.clear();
            self.arrive(Go::Edit(Of::New, w));
            if let Some(e) = &mut self.editor {
                e.improve.earlier = vec![req.prompt];
                e.improve.project = req.project;
            }
        }
    }

    fn improving(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.improve.at_work)
    }

    fn stop_improving(&mut self) {
        if let Some(e) = self.editor.as_mut().filter(|e| e.improve.at_work) {
            e.improve.at_work = false;
            self.ask(Ask::StopSuggesting);
        }
    }

    /// Shows what the agent made of the editor's graph.
    fn improved(&mut self, found: SuggestionDto) {
        let Some(e) = &mut self.editor else { return };
        let was = e.now.clone();
        e.now.graph = found.graph;
        e.id = IdField::default();
        let i = &mut e.improve;
        i.at_work = false;
        i.earlier
            .push(std::mem::take(&mut i.text).trim().to_owned());
        i.last = Some((found.why, was));
        self.view = View::default();
    }

    /// Asks an agent to change the graph as the person says, and takes that back.
    fn improve(&mut self, ui: &mut Ui) {
        let task = match self.editor.as_ref().map(|e| &e.of) {
            Some(Of::Draft(id)) => self.run(id).map(|r| (r.task.clone(), r.project.clone())),
            _ => None,
        };
        let busy = self.suggesting.is_some() || self.doing.is_some();
        let Some(e) = &mut self.editor else { return };
        let i = &mut e.improve;
        if i.at_work {
            let mut stop = false;
            ui.horizontal(|ui| {
                ui.spinner();
                let text = "An agent improves it; this takes minutes. Its answer replaces what \
                            you change meanwhile.";
                ui.label(RichText::new(text).color(theme::text2()));
                stop = ui.add(c::Button::new("Stop").small()).clicked();
            });
            ui.add_space(space::SM);
            if stop {
                self.stop_improving();
            }
            return;
        }
        let (mut send, mut undo) = (false, false);
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 110.0).max(120.0);
            let hint = "Ask the agent to improve it, such as: add a security review";
            let typed = c::text_field(ui, &mut i.text, hint, false, width);
            let enter = typed.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let can = !busy && !i.text.trim().is_empty();
            let button = ui
                .add_enabled(can, c::Button::new("Improve").icon(Icon::Play))
                .on_disabled_hover_text(if busy {
                    "Something else is at work"
                } else {
                    "Say what to change"
                });
            send = can && (enter || button.clicked());
        });
        if let Some((why, _)) = &i.last {
            ui.horizontal(|ui| {
                undo = ui
                    .add(c::Button::ghost("Undo improvement").small())
                    .clicked();
                hint(ui, why);
            });
        }
        ui.add_space(space::SM);
        if undo && let Some((_, was)) = i.last.take() {
            // To be said better.
            i.text = i.earlier.pop().unwrap_or_default();
            e.now = was;
            e.id = IdField::default();
            self.view = View::default();
        } else if send {
            i.at_work = true;
            e.id.commit(&mut e.now.graph);
            let graph = Some(e.now.graph.clone()).filter(|g| !g.nodes.is_empty());
            let (task, project) = match task {
                Some((task, project)) => (Some(task), Some(project)),
                None => (None, i.project.clone()),
            };
            let req = SuggestReq {
                prompt: i.text.trim().to_owned(),
                project,
                task,
                graph,
                earlier: i.earlier.clone(),
            };
            self.refused = None;
            self.ask(Ask::Suggest(req));
        }
    }

    /// Shows the workflow of the editor as someone else saved it, unless it is being changed.
    fn follow_saved(&mut self) {
        let Some(e) = self
            .editor
            .as_mut()
            .filter(|e| !e.dirty() && !e.improve.at_work)
        else {
            return;
        };
        let Of::Saved(id) = &e.of else { return };
        let id = id.clone();
        let list = self.saved.iter().flatten();
        match list.into_iter().find(|w| w.id == id).map(content) {
            Some(now) if now != e.now => *e = Editor::new(Of::Saved(id), now),
            Some(_) => {}
            None => self.arrive(Go::To(Page::Nothing)),
        }
    }

    /// Gives the shown run its editor while it is a draft, and takes it away after.
    fn follow_run(&mut self) {
        let Page::Run(id) = &self.page else { return };
        let of = Of::Draft(id.clone());
        let run = self.runs.iter().flatten().find(|r| r.id == *id);
        let draft = run.filter(|r| r.state == RunState::Draft);
        let Some(graph) = draft.map(|r| r.graph.clone()) else {
            self.stop_improving();
            let lost = self.editor.take().is_some_and(|e| e.dirty());
            // What was approved has them.
            if lost && self.doing != Some(Doing::Approve) {
                self.refused = Some("This run is no longer a draft: your changes are gone.".into());
            }
            return;
        };
        let now = SaveWorkflowReq {
            name: String::new(),
            description: String::new(),
            graph,
        };
        match &mut self.editor {
            Some(e) if e.of == of && e.now == now => e.was = Some(now),
            Some(e) if e.of == of && (e.dirty() || e.improve.at_work) => {}
            _ => {
                // An agent just made it.
                self.view = View::default();
                self.editor = Some(Editor::new(of, now));
            }
        }
    }

    /// Goes there, or asks first when changes would be lost.
    fn go(&mut self, go: Go) {
        if self.dirty() || self.improving() {
            self.question = Some(Question::Leave(go));
        } else {
            self.arrive(go);
        }
    }

    fn arrive(&mut self, go: Go) {
        self.stop_improving();
        self.editor = None;
        self.view = View::default();
        self.note.clear();
        self.cap.clear();
        self.no_options = None;
        match go {
            Go::To(page) => {
                self.page = page;
                self.follow_run();
            }
            Go::Edit(of, now) => {
                self.page = Page::Workflow;
                self.editor = Some(Editor::new(of, now));
            }
        }
        self.want_options();
    }

    /// The project whose agents and profiles the steps shown can name; empty: any.
    fn project(&self) -> String {
        match &self.page {
            Page::Run(id) => self.run(id).map(|r| r.project.clone()),
            _ => None,
        }
        .unwrap_or_default()
    }

    fn want_options(&self) {
        let project = self.project();
        if self.editor.is_some() && !self.options.contains_key(&project) {
            self.ask(Ask::Options(project));
        }
    }

    fn run(&self, id: &str) -> Option<&WorkflowRunDto> {
        self.runs.iter().flatten().find(|r| r.id == id)
    }

    /// The runs of a task, newest first.
    fn runs_of<'a>(&'a self, t: &'a TaskDto) -> impl Iterator<Item = &'a WorkflowRunDto> {
        let runs = self.runs.iter().flatten();
        runs.filter(|r| r.task == t.slug && r.project == t.project)
    }

    /// Draws the view.
    pub fn show(&mut self, ui: &mut Ui) {
        if let Some(why) = &self.away {
            c::alert(ui, Tone::Warning, why);
            ui.add_space(space::XS);
            if ui.add(c::Button::new("Try again").small()).clicked() {
                self.ask(Ask::Refresh);
            }
            ui.add_space(space::SM);
        }
        if self.saved.is_none() && self.runs.is_none() {
            if self.away.is_none() {
                c::empty_state(ui, Icon::Workflow, "Loading", None, true);
            }
            return;
        }
        let none = egui::Frame::NONE;
        egui::Panel::left("workflows-list")
            .resizable(false)
            .show_separator_line(false)
            .exact_size(LIST_WIDE)
            .frame(none.inner_margin(egui::Margin {
                right: 14,
                ..egui::Margin::ZERO
            }))
            .show(ui, |ui| self.lists(ui));
        egui::CentralPanel::default()
            .frame(none)
            .show(ui, |ui| self.main(ui));
    }

    /// The tasks and the saved workflows.
    fn lists(&mut self, ui: &mut Ui) {
        let mut go = None;
        egui::ScrollArea::vertical()
            .id_salt("workflows-lists")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    c::section_title(ui, "Saved workflows", None);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(c::Button::ghost("New").small().icon(Icon::Plus))
                            .clicked()
                        {
                            go = Some(Go::To(Page::New));
                        }
                    });
                });
                if self.suggesting.is_some() || self.suggested.is_some() {
                    let state = if self.suggesting.is_some() {
                        ("At work", Tone::Info)
                    } else {
                        ("Ready", Tone::Warning)
                    };
                    let on = self.page == Page::New;
                    if item(ui, ("new", ""), "Suggestion", Some(state), on) && !on {
                        go = Some(Go::To(Page::New));
                    }
                }
                let shown = self.editor.as_ref().map(|e| &e.of);
                for w in self.saved.iter().flatten() {
                    let on = matches!(shown, Some(Of::Saved(id)) if *id == w.id);
                    if item(ui, ("saved", &w.id), &w.name, None, on) && !on {
                        go = Some(Go::Edit(Of::Saved(w.id.clone()), content(w)));
                    }
                }
                if self.saved.iter().flatten().next().is_none() {
                    ui.label(RichText::new("None yet.").color(theme::text3()));
                }
                ui.add_space(space::LG);
                c::section_title(ui, "Tasks", None);
                for t in self.shown_tasks() {
                    let latest = self.runs_of(t).next();
                    let on = match &self.page {
                        Page::Task(id) => *id == t.id,
                        Page::Run(id) => self.runs_of(t).any(|r| r.id == *id),
                        _ => false,
                    };
                    let count = latest.map(counted).unwrap_or_default();
                    let state = latest.map(|r| {
                        let (word, tone) = words(r.state);
                        let running = r.state == RunState::Running;
                        (if running { &count[..] } else { word }, tone)
                    });
                    if item(ui, ("task", &t.id), &t.name, state, on) {
                        // To what goes on, else to starting something.
                        let to = match latest.filter(|r| !over(r.state)) {
                            Some(r) => Page::Run(r.id.clone()),
                            None => Page::Task(t.id.clone()),
                        };
                        if to != self.page {
                            go = Some(Go::To(to));
                        }
                    }
                }
                if self.shown_tasks().next().is_none() {
                    ui.label(RichText::new("No open tasks.").color(theme::text3()));
                }
            });
        if let Some(go) = go {
            self.go(go);
        }
    }

    /// The tasks still worked on, and those with a run.
    fn shown_tasks(&self) -> impl Iterator<Item = &TaskDto> {
        let ended = |t: &TaskDto| matches!(t.status.as_str(), "done" | "abandoned");
        let tasks = self.tasks.iter().flatten();
        tasks.filter(move |t| !ended(t) || self.runs_of(t).next().is_some())
    }

    fn main(&mut self, ui: &mut Ui) {
        for (text, tone) in [(&self.refused, Tone::Danger), (&self.said, Tone::Success)] {
            if let Some(text) = text {
                c::alert(ui, tone, text);
                ui.add_space(space::SM);
            }
        }
        match self.page.clone() {
            Page::Nothing => c::empty_state(
                ui,
                Icon::Workflow,
                "Pick a task or a workflow",
                Some("An agent can suggest the steps for a task, or use one you saved."),
                false,
            ),
            Page::New => self.new_workflow(ui),
            Page::Workflow => self.workflow(ui),
            Page::Task(id) => self.start(ui, &id),
            Page::Run(id) => self.show_run(ui, &id),
        }
    }

    /// The three ways to make a workflow: by hand, by an agent from a prompt alone, and by an
    /// agent for a task.
    fn new_workflow(&mut self, ui: &mut Ui) {
        if self.suggested.is_some() {
            self.show_suggested();
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt("workflows-new")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                title(ui, "New workflow");
                ui.add_space(space::MD);
                c::panel(ui, Some("Make it yourself"), None, true, |ui| {
                    say(ui, "Start with an empty graph and add the steps.");
                    ui.add_space(space::SM);
                    if ui
                        .add(c::Button::new("Start empty").icon(Icon::Plus))
                        .clicked()
                    {
                        let w = SaveWorkflowReq {
                            name: "New workflow".to_owned(),
                            description: String::new(),
                            graph: GraphDto::default(),
                        };
                        self.arrive(Go::Edit(Of::New, w));
                    }
                });
                ui.add_space(space::MD);
                c::panel(ui, Some("From a prompt"), None, true, |ui| {
                    self.prompt_form(ui);
                });
                ui.add_space(space::MD);
                c::panel(ui, Some("For a task, with a prompt"), None, true, |ui| {
                    self.task_form(ui);
                });
            });
    }

    fn prompt_form(&mut self, ui: &mut Ui) {
        say(
            ui,
            "An agent makes a workflow to use again, for no task in particular. It considers \
             tests, self-reviews and loops that repeat until both are clean, and decides what \
             fits. You look at it before it is saved.",
        );
        ui.add_space(space::SM);
        c::field(ui, "Prompt", true, |ui| {
            side::area(ui, "idea", &mut self.idea, 3);
            hint(
                ui,
                "Such as: fix bugs, with a failing test first and a review at the end",
            );
        });
        let tasks = self.tasks.iter().flatten();
        let mut projects: Vec<String> = tasks.map(|t| t.project.clone()).collect();
        projects.sort();
        projects.dedup();
        c::field(ui, "Project", false, |ui| {
            const ANY: &str = "any project";
            let now = self.idea_project.clone();
            let width = ui.available_width().min(320.0);
            let shown = now.as_deref().unwrap_or(ANY);
            c::select("idea-project", shown, width).show_ui(ui, |ui| {
                if side::entry(ui, ANY, now.is_none(), true) {
                    self.idea_project = None;
                }
                for p in &projects {
                    if side::entry(ui, p, now.as_ref() == Some(p), true) {
                        self.idea_project = Some(p.clone());
                    }
                }
            });
            hint(
                ui,
                "It reads the project's code, and names its real test commands.",
            );
        });
        ui.horizontal(|ui| {
            if self.suggesting.is_some() {
                ui.spinner();
                ui.label(
                    RichText::new("An agent makes it; this takes minutes.").color(theme::text2()),
                );
                if ui.add(c::Button::new("Stop").small()).clicked() {
                    self.suggesting = None;
                    self.ask(Ask::StopSuggesting);
                }
                return;
            }
            let prompt = self.idea.trim().to_owned();
            let button = c::Button::primary("Make workflow").icon(Icon::Play);
            if ui.add_enabled(!prompt.is_empty(), button).clicked() {
                self.refused = None;
                let req = SuggestReq {
                    prompt,
                    project: self.idea_project.clone(),
                    ..SuggestReq::default()
                };
                self.suggesting = Some(req.clone());
                self.ask(Ask::Suggest(req));
            }
        });
    }

    fn task_form(&mut self, ui: &mut Ui) {
        say(
            ui,
            "An agent reads the task's issue, pull request, CI and earlier runs, and suggests \
             the steps for it.",
        );
        ui.add_space(space::SM);
        let tasks: Vec<(String, String)> = self
            .shown_tasks()
            .map(|t| (t.id.clone(), format!("{} · {}", t.name, t.project)))
            .collect();
        if tasks.is_empty() {
            ui.label(RichText::new("No open tasks.").color(theme::text3()));
            return;
        }
        let now = tasks
            .iter()
            .find(|(id, _)| self.for_task.as_ref() == Some(id));
        let now = now.cloned();
        c::field(ui, "Task", true, |ui| {
            let shown = now.as_ref().map_or("choose a task", |(_, name)| name);
            let width = ui.available_width().min(480.0);
            c::select("for-task", shown, width).show_ui(ui, |ui| {
                for (id, name) in &tasks {
                    let on = now.as_ref().is_some_and(|(now, _)| now == id);
                    if side::entry(ui, name, on, true) {
                        self.for_task = Some(id.clone());
                    }
                }
            });
        });
        c::field(ui, "Prompt", false, |ui| {
            side::area(ui, "task-wish", &mut self.wish, 3);
        });
        let button = c::Button::primary("Suggest for this task").icon(Icon::Play);
        let can = self.doing.is_none() && now.is_some();
        if ui.add_enabled(can, button).clicked()
            && let Some((id, _)) = now
        {
            let ask = Ask::New(id, wished(&self.wish));
            self.request(Doing::Other, ask);
        }
    }

    /// A saved workflow in the editor.
    fn workflow(&mut self, ui: &mut Ui) {
        let Some(e) = &mut self.editor else { return };
        let (mut save, mut twin, mut delete) = (false, false, false);
        let problems = validate(&e.now.graph);
        let busy = self.doing.is_some();
        ui.horizontal(|ui| {
            c::text_field(ui, &mut e.now.name, "Name", false, 220.0);
            let can = problems.is_empty() && !e.now.name.trim().is_empty() && e.dirty();
            let button = c::Button::primary("Save").icon(Icon::Check);
            save = ui
                .add_enabled(can && !busy, button)
                .on_disabled_hover_text(if problems.is_empty() {
                    "Nothing to save"
                } else {
                    "Fix what is marked first"
                })
                .clicked();
            if e.of != Of::New {
                twin = ui.add(c::Button::new("Duplicate")).clicked();
                let button = c::Button::new("Delete").variant(c::Variant::Danger);
                delete = ui.add_enabled(!busy, button).clicked();
            }
            if e.dirty() {
                ui.add(c::Badge::new("Unsaved changes", Tone::Warning));
            }
        });
        ui.add_space(space::XS);
        let width = ui.available_width();
        let hint = "What it is for";
        c::text_field(ui, &mut e.now.description, hint, false, width);
        ui.add_space(space::SM);
        self.editing(ui, &problems);

        let Some(e) = &mut self.editor else { return };
        if save {
            let w = e.finished();
            let id = match &e.of {
                Of::Saved(id) => Some(id.clone()),
                _ => None,
            };
            // The id just typed may be another's.
            if validate(&w.graph).is_empty() {
                self.request(Doing::Save(w.clone()), Ask::Save(id, w));
            }
        } else if twin {
            let mut w = e.now.clone();
            w.name = format!("{} copy", w.name.trim());
            self.go(Go::Edit(Of::New, w));
        } else if delete && let Of::Saved(id) = &e.of {
            self.question = Some(Question::Delete {
                id: id.clone(),
                name: e.now.name.clone(),
            });
        }
    }

    /// The graph that may be changed, and the panel of the chosen step.
    fn editing(&mut self, ui: &mut Ui, problems: &[(Option<String>, String)]) {
        self.improve(ui);
        let project = self.project();
        let Some(e) = &mut self.editor else { return };
        let empty = WorkflowOptionsDto::default();
        let options = self.options.get(&project).unwrap_or(&empty);
        let graph = &mut e.now.graph;
        for (_, why) in problems.iter().filter(|(of, _)| of.is_none()) {
            c::alert(ui, Tone::Warning, why);
            ui.add_space(space::XS);
        }
        let mut again = false;
        if let Some(why) = self.no_options.as_ref().filter(|_| {
            let known = self.options.contains_key(&project);
            !known
        }) {
            let text = format!(
                "The agents and profiles to choose from could not be read: {why}. Models can \
                 still be typed."
            );
            c::alert(ui, Tone::Warning, &text);
            ui.add_space(space::XS);
            again = ui.add(c::Button::new("Read them again").small()).clicked();
            ui.add_space(space::XS);
        }
        let mut wants = None;
        if let Some(i) = self.view.selected.filter(|i| *i < graph.nodes.len()) {
            wants = side_panel(ui, |ui| {
                side::edit(ui, graph, i, &mut e.id, options, problems)
            });
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                let area = ui.available_size();
                ui.horizontal(|ui| {
                    let add = c::Button::new("Add step").small().icon(Icon::Plus);
                    let room = graph.nodes.len() < MAX_NODES;
                    if ui.add_enabled(room, add).clicked() {
                        add_step(graph, &mut self.view);
                    }
                    let moved = graph.nodes.iter().any(|n| n.at.is_some());
                    let tidy = c::Button::ghost("Tidy up").small();
                    if ui.add_enabled(moved, tidy).clicked() {
                        graph.nodes.iter_mut().for_each(|n| n.at = None);
                        self.view.fit();
                    }
                    self.view.buttons(ui, area);
                });
                ui.add_space(space::XS);
                let look = Look {
                    graph,
                    states: None,
                    live: &BTreeMap::new(),
                    problems,
                    editable: true,
                };
                for did in graph::show(ui, &mut self.view, &look) {
                    apply(graph, &did);
                }
            });
        if let Some(Wants::Remove(i)) = wants {
            remove(graph, i);
            e.id = IdField::default();
            self.view.selected = None;
        }
        if again {
            self.want_options();
        }
    }

    /// Choosing what a task goes through.
    fn start(&mut self, ui: &mut Ui, id: &str) {
        let Some(t) = self.tasks.iter().flatten().find(|t| t.id == id).cloned() else {
            c::empty_state(ui, Icon::Tasks, "This task is gone", None, false);
            return;
        };
        let busy = self.doing.is_some();
        let (mut ask, mut go) = (None, None);
        egui::ScrollArea::vertical()
            .id_salt("workflows-start")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                title(ui, &t.name);
                let place = format!("{} · {}", t.project, t.branch);
                ui.label(RichText::new(place).color(theme::text3()));
                ui.add_space(space::MD);
                c::panel(ui, Some("Suggest a workflow"), None, true, |ui| {
                    let text = "An agent reads the task's issue, pull request, CI and earlier \
                                runs, and suggests the steps, with an agent, a model and an \
                                effort for each. It considers tests, reviews and loops, and \
                                decides what fits. Nothing runs before you approve it.";
                    let text = RichText::new(text).color(theme::text2());
                    ui.add(egui::Label::new(text).wrap());
                    ui.add_space(space::SM);
                    c::field(ui, "Prompt", false, |ui| {
                        side::area(ui, "wish", &mut self.wish, 2);
                    });
                    let button = c::Button::primary("Suggest").icon(Icon::Play);
                    if ui.add_enabled(!busy, button).clicked() {
                        ask = Some(wished(&self.wish));
                    }
                });
                ui.add_space(space::MD);
                c::panel(ui, Some("Use a saved workflow"), None, true, |ui| {
                    let saved = self.saved.as_deref().unwrap_or_default();
                    if saved.is_empty() {
                        ui.label(RichText::new("None saved yet.").color(theme::text3()));
                    }
                    for w in saved {
                        ui.push_id(&w.id, |ui| {
                            ui.horizontal(|ui| {
                                let button = c::Button::new("Use").small();
                                if ui.add_enabled(!busy, button).clicked() {
                                    ask = Some(NewRunReq {
                                        workflow: Some(w.id.clone()),
                                        ..NewRunReq::default()
                                    });
                                }
                                ui.label(RichText::new(&w.name).color(theme::text()));
                                let text = RichText::new(&w.description).color(theme::text3());
                                ui.add(egui::Label::new(text).truncate());
                            });
                        });
                    }
                });
                ui.add_space(space::MD);
                if self.runs_of(&t).next().is_some() {
                    c::section_title(ui, "Earlier runs", None);
                    for r in self.runs_of(&t) {
                        let steps = match r.graph.nodes.len() {
                            1 => "1 step".to_owned(),
                            n => format!("{n} steps"),
                        };
                        let day = r.created_at.get(..10).unwrap_or(&r.created_at);
                        let name = format!("{day} · {steps} · ${:.2}", r.cost_usd);
                        if item(ui, ("run", &r.id), &name, Some(words(r.state)), false) {
                            go = Some(Go::To(Page::Run(r.id.clone())));
                        }
                    }
                }
            });
        if let Some(req) = ask {
            self.request(Doing::Other, Ask::New(t.id, req));
        } else if let Some(go) = go {
            self.go(go);
        }
    }

    /// A task's run: planned, to approve, or at work.
    fn show_run(&mut self, ui: &mut Ui, id: &str) {
        let Some(run) = self.run(id).cloned() else {
            c::empty_state(ui, Icon::Workflow, "This run is gone", None, false);
            return;
        };
        self.run_header(ui, &run);
        let has = |t: &&String| !t.trim().is_empty();
        if let Some(why) = run.why.as_ref().filter(has) {
            let text = RichText::new(format!("Why these steps: {why}")).color(theme::text2());
            ui.add(egui::Label::new(text).wrap());
            ui.add_space(space::SM);
        }
        if let Some(reason) = run.reason.as_ref().filter(has) {
            c::alert(ui, words(run.state).1, reason);
            ui.add_space(space::SM);
        }
        match run.state {
            RunState::Planning => {
                let live = self.live.get(id).and_then(|of| of.get(""));
                let title = live.map_or("Planning".to_owned(), |l| {
                    format!("Planning · {}", l.elapsed())
                });
                let latest = live.and_then(|l| l.latest.as_deref());
                let text = latest.unwrap_or("An agent reads the task and suggests its steps.");
                c::empty_state(ui, Icon::Workflow, &title, Some(text), true);
            }
            RunState::Draft => self.draft(ui, &run),
            _ => self.at_work(ui, &run),
        }
    }

    fn run_header(&mut self, ui: &mut Ui, run: &WorkflowRunDto) {
        let task = self.tasks.iter().flatten();
        let task = task
            .into_iter()
            .find(|t| t.slug == run.task && t.project == run.project);
        let (name, task) = match task {
            Some(t) => (t.name.clone(), Some(t.id.clone())),
            None => (run.task.clone(), None),
        };
        let (word, tone) = words(run.state);
        let busy = self.doing.is_some();
        let mut go = None;
        ui.horizontal(|ui| {
            title(ui, &name);
            ui.add(c::Badge::new(word, tone).dot());
            if !matches!(run.state, RunState::Planning | RunState::Draft) {
                ui.label(RichText::new(counted(run)).color(theme::text3()))
                    .on_hover_text("Steps that are done");
            }
            let cost = match run.cost_cap_usd {
                Some(cap) => format!("${:.2} of ${cap:.2}", run.cost_usd),
                None => format!("${:.2}", run.cost_usd),
            };
            ui.label(RichText::new(cost).color(theme::text3()))
                .on_hover_text("What is known to have been spent");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if over(run.state) {
                    if let Some(task) = task
                        && ui.add(c::Button::new("Start another")).clicked()
                    {
                        go = Some(Go::To(Page::Task(task)));
                    }
                } else {
                    let cancel = c::Button::new("Cancel run").variant(c::Variant::Danger);
                    if ui.add_enabled(!busy, cancel).clicked() {
                        self.question = Some(Question::Cancel(run.id.clone()));
                    }
                }
            });
        });
        ui.add_space(space::SM);
        if let Some(go) = go {
            self.go(go);
        }
    }

    /// A graph to change and to approve.
    fn draft(&mut self, ui: &mut Ui, run: &WorkflowRunDto) {
        let Some(e) = &self.editor else { return };
        let problems = validate(&e.now.graph);
        let dirty = e.dirty();
        let limit = cap(&self.cap);
        let ready = self.doing.is_none() && problems.is_empty() && !e.improve.at_work;
        let (mut approve, mut save, mut undo) = (false, false, false);
        ui.horizontal(|ui| {
            let button = c::Button::primary("Approve and run").icon(Icon::Play);
            approve = ui
                .add_enabled(ready && limit.is_ok(), button)
                .on_disabled_hover_text("Fix what is marked first")
                .clicked();
            c::text_field(ui, &mut self.cap, "Cost cap, $", false, 110.0)
                .on_hover_text("It waits for you once it spent this. Empty: no cap.");
            let button = c::Button::new("Save as a workflow…");
            save = ui.add_enabled(ready, button).clicked();
            if dirty {
                undo = ui.add(c::Button::ghost("Undo changes")).clicked();
            }
        });
        if let Err(why) = &limit {
            ui.label(RichText::new(why).size(12.5).color(theme::red()));
        }
        ui.add_space(space::SM);
        self.editing(ui, &problems);

        let Some(e) = &mut self.editor else { return };
        if undo {
            self.arrive(Go::To(Page::Run(run.id.clone())));
        } else if approve {
            let graph = e.finished().graph;
            if validate(&graph).is_empty() {
                let ask = Ask::Approve {
                    run: run.id.clone(),
                    graph: e.dirty().then_some(graph),
                    cost_cap_usd: limit.unwrap_or_default(),
                };
                self.request(Doing::Approve, ask);
            }
        } else if save {
            self.question = Some(Question::Copy(run.task.clone()));
        }
    }

    /// Going on with a run that stopped at its cap or a restart.
    fn go_on(&mut self, ui: &mut Ui, run: &WorkflowRunDto) {
        let limit = cap(&self.cap).and_then(|limit| match limit {
            Some(usd) if usd <= run.cost_usd => {
                Err(format!("${:.2} is spent already", run.cost_usd))
            }
            limit => Ok(limit),
        });
        let mut go = false;
        ui.horizontal(|ui| {
            let label = if limit == Ok(None) {
                "Go on without a cap"
            } else {
                "Go on"
            };
            let button = c::Button::primary(label).icon(Icon::Play);
            let can = self.doing.is_none() && limit.is_ok();
            go = ui.add_enabled(can, button).clicked();
            c::text_field(ui, &mut self.cap, "New cost cap, $", false, 140.0)
                .on_hover_text("For all of the run, with what it spent so far. Empty: no cap.");
        });
        if let Err(why) = &limit {
            ui.label(RichText::new(why).size(12.5).color(theme::red()));
        }
        ui.add_space(space::SM);
        if go {
            let ask = Ask::Approve {
                run: run.id.clone(),
                graph: None,
                cost_cap_usd: limit.unwrap_or_default(),
            };
            self.request(Doing::Other, ask);
        }
    }

    /// A button for each step that waits for the person.
    fn waiting(&mut self, ui: &mut Ui, run: &WorkflowRunDto) {
        let waits = run.graph.nodes.iter().enumerate();
        let waits = waits.filter(|(_, n)| graph::state_of(&run.nodes, n) == NodeState::Waiting);
        let waits: Vec<_> = waits.collect();
        if waits.is_empty() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for (i, n) in waits {
                let approval = n.kind == NodeKind::Approval;
                let (word, icon) = if approval {
                    ("Approve", Icon::Check)
                } else {
                    ("Answer", Icon::User)
                };
                let label = format!("{word}: {}", n.title.trim());
                if !ui.add(c::Button::primary(&label).icon(icon)).clicked() {
                    continue;
                }
                if approval {
                    self.later.remove(&(run.id.clone(), n.id.clone()));
                } else {
                    self.view.selected = Some(i);
                }
            }
        });
        ui.add_space(space::SM);
    }

    /// The steps as they go, and the chosen one's panel.
    fn at_work(&mut self, ui: &mut Ui, run: &WorkflowRunDto) {
        if run.held {
            self.go_on(ui, run);
        }
        self.waiting(ui, run);
        let nothing = BTreeMap::new();
        let live = self.live.get(&run.id).unwrap_or(&nothing);
        let acts = !matches!(run.state, RunState::Done | RunState::Cancelled);
        let acts = acts && self.doing.is_none();
        let before = self.view.selected;
        let mut wants = None;
        if let Some(n) = before.and_then(|i| run.graph.nodes.get(i)) {
            let state = run.nodes.get(&n.id).cloned().unwrap_or_default();
            wants = side_panel(ui, |ui| {
                let live = live.get(&n.id);
                side::read(ui, n, &state, live, &mut self.note, acts)
            });
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                let area = ui.available_size();
                ui.horizontal(|ui| self.view.buttons(ui, area));
                ui.add_space(space::XS);
                let look = Look {
                    graph: &run.graph,
                    states: Some(&run.nodes),
                    live,
                    problems: &[],
                    editable: false,
                };
                graph::show(ui, &mut self.view, &look);
            });
        if self.view.selected != before {
            // It was for the other step.
            self.note.clear();
        }
        let action = match wants {
            Some(Wants::Pass(node)) => RunActionReq::PassNode { node },
            Some(Wants::Skip(node)) => RunActionReq::SkipNode { node },
            Some(Wants::Retry(node, text)) => RunActionReq::RetryNode { node, note: text },
            Some(Wants::Session(id)) => {
                self.session = Some(id);
                return;
            }
            Some(Wants::Remove(_)) | None => return,
        };
        self.request(Doing::Other, Ask::Act(run.id.clone(), action));
    }

    /// Asks before something is lost.
    pub fn question(&mut self, ctx: &egui::Context) {
        let improving = self.improving();
        if self.question.is_none() {
            self.approve(ctx);
        }
        let Some(q) = &mut self.question else { return };
        let (what, text, yes) = match q {
            Question::Leave(_) if improving => (
                "Stop the agent and leave?".to_owned(),
                "What it is improving is lost, with changes you did not save.",
                "Stop and leave",
            ),
            Question::Leave(_) => (
                "Discard your changes?".to_owned(),
                "They are not saved.",
                "Discard changes",
            ),
            Question::CloseWindow => (
                "Close the window?".to_owned(),
                "The changes to this workflow are not saved.",
                "Discard and close",
            ),
            Question::Delete { name, .. } => (
                format!("Delete `{name}`?"),
                "Runs that came from it stay as they are.",
                "Delete workflow",
            ),
            Question::Cancel(_) => (
                "Cancel this run?".to_owned(),
                "Its agents are stopped. What they changed in the worktree stays.",
                "Stop the run",
            ),
            Question::Copy(_) => (
                "Save as a workflow".to_owned(),
                "You can then use it for any task.",
                "Save workflow",
            ),
        };
        let key = |k| ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
        let mut no = key(egui::Key::Escape);
        let mut sure = false;
        egui::Modal::new(Id::unique("workflows-question"))
            .frame(c::surface(None).inner_margin(egui::Margin::same(22)))
            .show(ctx, |ui| {
                ui.set_width(420.0);
                title(ui, &what);
                ui.add_space(space::SM);
                ui.label(RichText::new(text).color(theme::text2()));
                let mut can = true;
                if let Question::Copy(name) = q {
                    ui.add_space(space::MD);
                    let width = ui.available_width();
                    c::text_field(ui, name, "Name", false, width);
                    can = !name.trim().is_empty();
                }
                ui.add_space(space::LG);
                let row = vec2(ui.available_width(), 32.0);
                ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
                    sure = ui.add_enabled(can, c::Button::primary(yes)).clicked();
                    ui.add_space(space::SM);
                    no |= ui.add(c::Button::new("Go back")).clicked();
                });
            });
        if !sure {
            if no {
                self.question = None;
            }
            return;
        }
        match self.question.take() {
            Some(Question::Leave(go)) => self.arrive(go),
            Some(Question::CloseWindow) => {
                self.arrive(Go::To(Page::Nothing));
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Some(Question::Delete { id, .. }) => self.request(Doing::Other, Ask::Delete(id)),
            Some(Question::Cancel(id)) => {
                self.request(Doing::Other, Ask::Act(id, RunActionReq::Cancel));
            }
            Some(Question::Copy(name)) => {
                if let Some(e) = &mut self.editor {
                    let mut w = e.finished();
                    name.trim().clone_into(&mut w.name);
                    if validate(&w.graph).is_empty() {
                        self.request(Doing::Copy, Ask::Save(None, w));
                    }
                }
            }
            None => {}
        }
    }

    /// Whether the daemon is doing something for the person.
    pub fn working(&self) -> bool {
        self.doing.is_some()
    }
}

/// The panel at the right, which scrolls.
fn side_panel<R>(ui: &mut Ui, body: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Panel::right("workflows-side")
        .resizable(false)
        .show_separator_line(false)
        .exact_size(SIDE_WIDE)
        .frame(egui::Frame::NONE.inner_margin(egui::Margin {
            left: 14,
            ..egui::Margin::ZERO
        }))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("workflows-side-scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_width(SIDE_WIDE - 26.0);
                    body(ui)
                })
                .inner
        })
        .inner
}

/// `2/5`: the steps that are done.
fn counted(run: &WorkflowRunDto) -> String {
    let nodes = &run.graph.nodes;
    let settled = |n: &&WorkflowNodeDto| {
        let state = graph::state_of(&run.nodes, n);
        matches!(state, NodeState::Passed | NodeState::Skipped)
    };
    format!("{}/{}", nodes.iter().filter(settled).count(), nodes.len())
}

/// What a person reads before they approve `n`.
fn to_read(ui: &mut Ui, run: &WorkflowRunDto, n: &WorkflowNodeDto) {
    let asks = match n.goal.trim() {
        "" => "The workflow goes on once you approve.",
        goal => goal,
    };
    let asks = RichText::new(asks).size(14.0).color(theme::text());
    ui.add(egui::Label::new(asks).wrap());
    then_runs(ui, run, n);
    so_far(ui, run, n);
}

/// The commands that run once `n` is approved, as they are: its text may leave them out.
/// Scripts are folded under the names of their steps.
fn then_runs(ui: &mut Ui, run: &WorkflowRunDto, n: &WorkflowNodeDto) {
    let checks = checks_after(&run.graph, &n.id);
    if checks.is_empty() {
        ui.add_space(space::SM);
        hint(
            ui,
            "vett runs no command after this: what it asks for is yours to do.",
        );
        return;
    }
    ui.add_space(space::MD);
    c::section_title(ui, "Then vett runs", None);
    for check in checks {
        let command = check.command.as_deref().unwrap_or_default().trim();
        let shown = RichText::new(command).monospace().size(12.5);
        let lines = command.lines().count();
        if lines < 2 {
            ui.add(egui::Label::new(shown).wrap());
            continue;
        }
        let name = format!("{} ({lines} lines)", check.title.trim());
        egui::CollapsingHeader::new(RichText::new(name).color(theme::text2()))
            .id_salt(("workflows-then", &check.id))
            .show(ui, |ui| ui.add(egui::Label::new(shown).wrap()));
    }
}

/// What the steps right before `n` said they did: what a person approves.
fn so_far(ui: &mut Ui, run: &WorkflowRunDto, n: &WorkflowNodeDto) {
    let said = run.graph.nodes.iter().filter(|o| n.needs.contains(&o.id));
    let said = said.filter_map(|o| {
        let last = run.nodes.get(&o.id)?.attempts.last()?;
        Some((o.title.trim(), last.summary.trim())).filter(|(_, s)| !s.is_empty())
    });
    for (title, summary) in said {
        ui.add_space(space::MD);
        c::section_title(ui, title, None);
        say(ui, summary);
    }
}

/// A plan for a task, heeding what the person typed.
fn wished(wish: &str) -> NewRunReq {
    let wish = wish.trim();
    NewRunReq {
        wish: (!wish.is_empty()).then(|| wish.to_owned()),
        ..NewRunReq::default()
    }
}

fn say(ui: &mut Ui, text: &str) {
    let text = RichText::new(text).color(theme::text2());
    ui.add(egui::Label::new(text).wrap());
}

fn hint(ui: &mut Ui, text: &str) {
    let text = RichText::new(text).size(12.5).color(theme::text3());
    ui.add(egui::Label::new(text).wrap());
}

/// A row of a list; whether it was clicked.
fn item(ui: &mut Ui, id: (&str, &str), name: &str, state: Option<(&str, Tone)>, on: bool) -> bool {
    let size = vec2(ui.available_width(), 32.0);
    let (_, rect) = ui.allocate_space(size);
    let resp = ui
        .interact(rect, Id::unique(("workflows", id)), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
    if on || resp.hovered() {
        let fill = if on { theme::bg3() } else { theme::bg2() };
        ui.painter().rect_filled(rect, theme::R_WIDGET, fill);
    }
    let mut room = rect.shrink2(vec2(10.0, 0.0));
    if let Some((word, tone)) = state {
        let wide = c::Badge::width(ui, word);
        let mut at = room;
        at.min.x = at.max.x - wide;
        ui.put(at, c::Badge::new(word, tone));
        room.max.x = at.min.x - space::SM;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(
        name.to_owned(),
        theme::ui_font(13.0),
        if on { theme::text() } else { theme::text2() },
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(room.width().max(1.0));
    let g = ui.painter().layout_job(job);
    let at = egui::pos2(room.left(), room.center().y - g.size().y / 2.0);
    ui.painter().galley(at, g, theme::text2());
    resp.on_hover_text(name).clicked()
}

fn content(w: &WorkflowDto) -> SaveWorkflowReq {
    SaveWorkflowReq {
        name: w.name.clone(),
        description: w.description.clone(),
        graph: w.graph.clone(),
    }
}

/// A new step, after the chosen one if there is one.
fn add_step(graph: &mut GraphDto, view: &mut View) {
    let free = |id: &String| graph.nodes.iter().all(|n| n.id != *id);
    let id = (1..=graph.nodes.len() + 1)
        .map(|i| format!("step-{i}"))
        .find(free);
    let after = view.selected.and_then(|i| graph.nodes.get(i));
    let needs = after.map(|n| n.id.clone()).into_iter().collect();
    graph.nodes.push(WorkflowNodeDto {
        id: id.unwrap_or_default(),
        title: "New step".to_owned(),
        needs,
        ..WorkflowNodeDto::default()
    });
    view.selected = Some(graph.nodes.len() - 1);
    view.fit();
}

/// Takes step `i` out: what came after it comes after what it needed.
fn remove(graph: &mut GraphDto, i: usize) {
    let gone = graph.nodes.remove(i);
    if graph.nodes.iter().any(|n| n.id == gone.id) {
        return;
    }
    for n in &mut graph.nodes {
        n.redo.take_if(|redo| redo.step == gone.id);
        let Some(at) = n.needs.iter().position(|need| *need == gone.id) else {
            continue;
        };
        n.needs.retain(|need| *need != gone.id);
        let new = gone.needs.iter().filter(|need| **need != n.id);
        let new: Vec<_> = new
            .filter(|need| !n.needs.contains(need))
            .cloned()
            .collect();
        let at = at.min(n.needs.len());
        n.needs.splice(at..at, new);
    }
}

fn apply(graph: &mut GraphDto, did: &Did) {
    match *did {
        Did::Move(i, at) => graph.nodes[i].at = Some(at),
        Did::Connect { from, to } => {
            let id = graph.nodes[from].id.clone();
            let needs = &mut graph.nodes[to].needs;
            if !needs.contains(&id) {
                needs.push(id);
            }
        }
        Did::Disconnect { from, to } => {
            let id = graph.nodes[from].id.clone();
            graph.nodes[to].needs.retain(|need| *need != id);
        }
    }
}

/// The view's place in the header.
pub fn header(ui: &mut Ui, working: bool) {
    let (r, _) = ui.allocate_exact_size(vec2(20.0, 20.0), egui::Sense::hover());
    icons::paint(ui.painter(), r, Icon::Workflow, theme::text2());
    ui.add_space(4.0);
    let font = egui::FontId::new(19.0, theme::bold());
    ui.label(RichText::new("Workflows").font(font).color(theme::text()));
    if working {
        ui.add_space(8.0);
        ui.spinner();
    }
}
