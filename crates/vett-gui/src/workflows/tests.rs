//! The view over a daemon that is played by the test.

use std::sync::mpsc::Sender;

use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, pos2};
use tokio::sync::mpsc::UnboundedReceiver;
use vett_api::workflow::{
    AgentOptionDto, AssignmentDto, AttemptDto, NodeKind, NodeRunDto, NodeState, RedoDto,
};

use super::*;

struct Window {
    view: Workflows,
    ctx: egui::Context,
    asked: UnboundedReceiver<Ask>,
    daemon: Sender<Told>,
    time: f64,
    /// The texts last drawn that are not cut away, topmost first.
    at: Vec<(String, Pos2)>,
}

fn step(id: &str, needs: &[&str]) -> WorkflowNodeDto {
    WorkflowNodeDto {
        id: id.into(),
        title: format!("Do {id}"),
        goal: "do it".into(),
        needs: needs.iter().map(|n| (*n).to_owned()).collect(),
        ..WorkflowNodeDto::default()
    }
}

/// `plan`, then `api` and `ui` side by side, then `join`.
fn diamond() -> GraphDto {
    let mut api = step("api", &["plan"]);
    api.run_by = Some(AssignmentDto {
        agent: Some("claude".into()),
        model: Some("opus".into()),
        effort: Some("high".into()),
        why: Some("it touches the core".into()),
        ..AssignmentDto::default()
    });
    api.verify_by = Some(AssignmentDto {
        model: Some("sonnet".into()),
        ..AssignmentDto::default()
    });
    let nodes = vec![
        step("plan", &[]),
        api,
        step("ui", &["plan"]),
        step("join", &["api", "ui"]),
    ];
    GraphDto { nodes }
}

fn saved(id: &str, name: &str) -> WorkflowDto {
    WorkflowDto {
        id: id.into(),
        name: name.into(),
        description: String::new(),
        graph: diamond(),
        updated_at: "2026-12-27T10:00:00Z".into(),
    }
}

fn run(state: RunState) -> WorkflowRunDto {
    WorkflowRunDto {
        id: "r1".into(),
        task: "fix-login".into(),
        project: "widget".into(),
        workflow: None,
        state,
        graph: diamond(),
        nodes: BTreeMap::new(),
        why: Some("the two halves do not touch".into()),
        reason: None,
        cost_usd: 0.5,
        cost_cap_usd: None,
        held: false,
        created_at: "2026-12-27T10:00:00Z".into(),
        updated_at: "2026-12-27T10:00:00Z".into(),
    }
}

fn task() -> TaskDto {
    let task = serde_json::json!({
        "id": "t1", "project": "widget", "project_id": "p", "name": "Fix login",
        "slug": "fix-login", "kind": "dev", "branch": "fix/login", "base": "main",
        "worktree": "/w", "owned_paths": [], "status": "in_progress",
        "created_at": "", "updated_at": "",
    });
    serde_json::from_value(task).unwrap()
}

fn options() -> WorkflowOptionsDto {
    let agent = |name: &str, model: &str, can_verify| AgentOptionDto {
        name: name.into(),
        title: name.into(),
        installed: true,
        models: vec![model.into()],
        efforts: vec!["low".into(), "high".into()],
        can_verify,
    };
    WorkflowOptionsDto {
        agents: vec![agent("claude", "opus", true), agent("codex", "gpt", false)],
        profiles: vec!["fast".into()],
    }
}

impl Window {
    /// With one task, one saved workflow and `runs`.
    fn new(runs: Vec<WorkflowRunDto>) -> Self {
        let (asks, asked) = tokio::sync::mpsc::unbounded_channel();
        let (daemon, told) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let view = Workflows {
            desk: Some(Desk { asks, told }),
            open: true,
            ..Workflows::default()
        };
        let mut w = Window {
            view,
            ctx,
            asked,
            daemon,
            time: 0.0,
            at: Vec::new(),
        };
        w.tell(Told::Workflows(vec![saved("w1", "Careful")]));
        w.tell(Told::Tasks(vec![task()]));
        w.tell(Told::Runs(runs));
        w
    }

    fn tell(&mut self, t: Told) {
        self.daemon.send(t).unwrap();
        self.draw(Vec::new());
        self.draw(Vec::new());
    }

    fn draw(&mut self, events: Vec<Event>) {
        self.time += 0.1;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1100.0, 2200.0))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let view = &mut self.view;
        let mut o = self.ctx.run_ui(input, |ui| {
            view.pump();
            egui::CentralPanel::default().show(ui, |ui| view.show(ui));
            let ctx = ui.ctx().clone();
            view.question(&ctx);
        });
        o.textures_delta.clear();
        self.at.clear();
        let shapes = o.shapes.into_iter();
        let mut left: Vec<_> = shapes.map(|s| (s.clip_rect, s.shape)).collect();
        while let Some((clip, s)) = left.pop() {
            match s {
                egui::Shape::Text(t) => {
                    let middle = t.visual_bounding_rect().center();
                    if clip.contains(middle) {
                        self.at.push((t.galley.text().to_owned(), middle));
                    }
                }
                egui::Shape::Vec(v) => left.extend(v.into_iter().map(|s| (clip, s))),
                _ => {}
            }
        }
    }

    fn has(&self, text: &str) -> bool {
        self.at.iter().any(|(t, _)| t.contains(text))
    }

    fn find(&self, text: &str) -> Pos2 {
        let found = self.at.iter().find(|(t, _)| t == text);
        found
            .unwrap_or_else(|| panic!("no `{text}` in {:?}", self.at))
            .1
    }

    fn button(at: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    fn click_at(&mut self, at: Pos2) {
        self.draw(vec![Event::PointerMoved(at)]);
        self.draw(vec![Self::button(at, true)]);
        self.draw(vec![Self::button(at, false)]);
        // Menus and dialogs take a frame to find their place.
        self.draw(Vec::new());
        self.draw(Vec::new());
    }

    fn click(&mut self, text: &str) {
        self.click_at(self.find(text));
    }

    fn drag(&mut self, from: Pos2, to: Pos2) {
        self.draw(vec![Event::PointerMoved(from)]);
        self.draw(vec![Self::button(from, true)]);
        self.draw(vec![Event::PointerMoved(from + (to - from) / 2.0)]);
        self.draw(vec![Event::PointerMoved(to)]);
        self.draw(vec![Self::button(to, false)]);
        self.draw(Vec::new());
    }

    /// Puts `text` in place of what the field that shows `was` has.
    fn retype(&mut self, was: &str, text: &str) {
        // The card has the same words, to the left of the field.
        let fields = self.at.iter().filter(|(t, _)| t == was).map(|(_, at)| *at);
        let field = fields.max_by(|a, b| a.x.total_cmp(&b.x));
        self.click_at(field.unwrap_or_else(|| panic!("no `{was}` in {:?}", self.at)));
        let all = Event::Key {
            key: Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        };
        let input = vec![Event::ModifiersChanged(Modifiers::COMMAND), all];
        self.draw(input);
        self.draw(vec![Event::Text(text.into())]);
        self.draw(Vec::new());
    }

    /// What the daemon was asked since, without what is only read.
    fn asked(&mut self) -> Vec<Ask> {
        let all = std::iter::from_fn(|| self.asked.try_recv().ok());
        all.filter(|a| !matches!(a, Ask::Refresh | Ask::Options(_)))
            .collect()
    }

    fn graph(&self) -> &GraphDto {
        &self.view.editor.as_ref().unwrap().now.graph
    }
}

#[test]
fn cards_stand_in_columns_unless_they_were_put_somewhere() {
    let mut g = diamond();
    let p = graph::places(&g);
    assert!(p[0].x < p[1].x && p[1].x < p[3].x);
    assert!((p[1].x - p[2].x).abs() < 0.1 && p[1].y < p[2].y, "{p:?}");
    g.nodes[1].at = Some((-5.0, 900.0));
    assert_eq!(graph::places(&g)[1], pos2(-5.0, 900.0));
}

#[test]
fn a_graph_that_cannot_run_is_still_drawn_each_step_in_its_own_place() {
    let mut circle = GraphDto {
        nodes: vec![
            step("a", &[]),
            step("b", &["a", "c"]),
            step("c", &["b"]),
            step("d", &["d"]),
            // The same id twice, and a need that is not there.
            step("a", &["nowhere"]),
        ],
    };
    let mut p = graph::places(&circle);
    p.sort_by(|a, b| (a.x, a.y).partial_cmp(&(b.x, b.y)).unwrap());
    p.dedup();
    assert_eq!(p.len(), 5, "{p:?}");
    // An agent's run may have one too.
    circle.nodes[0].at = Some((f32::NAN, 0.0));
    let mut r = run(RunState::Draft);
    r.graph = circle;
    let mut w = Window::new(vec![r]);
    w.click("Fix login");
    assert!(w.has("wait for each other") && w.has("Do d"), "{:?}", w.at);
    w.click("Approve and run");
    assert_eq!(w.asked(), []);
}

#[test]
fn a_card_says_who_does_it_who_verifies_and_how_it_goes() {
    let mut r = run(RunState::Running);
    let states = [
        ("plan", NodeState::Passed),
        ("api", NodeState::Verifying),
        ("ui", NodeState::Running),
    ];
    for (id, state) in states {
        let node = NodeRunDto {
            state,
            ..NodeRunDto::default()
        };
        r.nodes.insert(id.into(), node);
    }
    let mut w = Window::new(vec![r]);
    w.click("Fix login");
    for text in [
        "claude · opus · high",
        "verified by sonnet",
        "Passed",
        "Verifying",
        "Running",
        "Pending",
        "the two halves do not touch",
        "$0.50",
    ] {
        assert!(w.has(text), "no `{text}` in {:?}", w.at);
    }
}

#[test]
fn a_workflow_is_changed_and_saved() {
    let mut w = Window::new(vec![]);
    w.click("Careful");
    w.click("Do ui");
    w.retype("Do ui", "Do the page");
    assert!(w.has("Unsaved changes"));
    // Its id changes where others need it, also when Save is what leaves the field.
    w.retype("ui", "page");
    w.click("Save");
    let asked = w.asked();
    let [Ask::Save(Some(id), sent)] = &asked[..] else {
        panic!("{asked:?}")
    };
    assert_eq!((id.as_str(), sent.name.as_str()), ("w1", "Careful"));
    assert_eq!(sent.graph.nodes[2].title, "Do the page");
    assert_eq!(sent.graph.nodes[2].id, "page");
    assert_eq!(sent.graph.nodes[3].needs, ["api", "page"]);
    let now = WorkflowDto {
        graph: sent.graph.clone(),
        ..saved("w1", "Careful")
    };
    w.tell(Told::Done(Done::Saved(now)));
    assert!(!w.has("Unsaved changes") && w.has("Saved `Careful`."));
}

#[test]
fn steps_are_added_connected_moved_and_removed_with_the_mouse() {
    let mut w = Window::new(vec![]);
    w.click("New");
    w.click("Start empty");
    assert!(w.has("the workflow has no steps"));
    w.click("Add step");
    // Without a goal it cannot be saved, and says so at the step.
    assert!(w.has("the agent has no goal"));
    w.click("Save");
    assert_eq!(w.asked(), []);
    w.click("Add step");
    let g = w.graph();
    assert_eq!(
        g.nodes[1].needs,
        [g.nodes[0].id.clone()],
        "after the chosen"
    );

    w.view.arrive(Go::Edit(
        Of::Saved("w1".into()),
        content(&saved("w1", "Careful")),
    ));
    w.draw(Vec::new());
    w.draw(Vec::new());
    // The line between two cards has its cut in the middle, where a port is not.
    let zoom = (w.find("Do ui").y - w.find("Do api").y) / 126.0;
    let (plan, ui) = (w.find("Do plan"), w.find("Do ui"));
    let port = |title: Pos2, w: &Window| {
        let i = w.at.iter().filter(|(t, _)| t.starts_with("Do ")).count();
        assert_eq!(i, 4);
        let left = title.x - half(w, title) - 34.0 * zoom;
        pos2(left + 232.0 * zoom, title.y + (46.0 - 19.5) * zoom)
    };
    let (from, to) = (port(plan, &w), port(w.find("Do join"), &w));
    // `join` gets a line of `plan` too.
    w.drag(from, to - vec2(120.0 * zoom, 0.0));
    assert_eq!(w.graph().nodes[3].needs, ["api", "ui", "plan"]);
    let a = port(w.find("Do plan"), &w);
    let b = port(w.find("Do ui"), &w) - vec2(232.0 * zoom, 0.0);
    w.click_at(a + (b - a) / 2.0);
    assert_eq!(w.graph().nodes[2].needs, [""; 0]);

    let was = w.find("Do api");
    w.drag(was, was + vec2(30.0, -40.0));
    let (at, now) = (w.graph().nodes[1].at, w.find("Do api"));
    assert!(
        at.is_some() && now.y < was.y - 20.0,
        "{at:?} {now:?} {ui:?}"
    );
    w.click("Tidy up");
    assert_eq!(w.graph().nodes[1].at, None);

    w.click("Do api");
    w.click("Remove step");
    let join = w.graph().nodes.iter().find(|n| n.id == "join").unwrap();
    assert_eq!(join.needs, ["ui", "plan"], "what it needed, once");
}

/// Half the width of the title drawn around `at`.
fn half(w: &Window, at: Pos2) -> f32 {
    let (text, _) = w.at.iter().find(|(_, p)| *p == at).unwrap();
    let title = text.clone();
    let zoom = (w.find("Do ui").y - w.find("Do api").y) / 126.0;
    let font = egui::FontId::new(13.5 * zoom, theme::bold());
    let g = w
        .ctx
        .fonts_mut(|f| f.layout_no_wrap(title, font, theme::text()));
    g.size().x / 2.0
}

#[test]
fn changes_are_not_lost_without_asking() {
    let mut w = Window::new(vec![]);
    w.click("Careful");
    w.click("Do plan");
    w.retype("Do plan", "Think");
    w.click("Fix login");
    assert!(w.has("Discard your changes?"));
    w.click("Go back");
    assert_eq!(w.graph().nodes[0].title, "Think");
    // What the daemon has does not take their place either.
    w.tell(Told::Workflows(vec![saved("w1", "Careful")]));
    assert_eq!(w.graph().nodes[0].title, "Think");
    w.click("Fix login");
    w.click("Discard changes");
    assert!(w.has("Suggest a workflow"));
}

#[test]
fn a_run_calls_when_it_waits_for_the_person() {
    for (state, calls) in [
        (RunState::Planning, false),
        (RunState::Draft, true),
        (RunState::Running, false),
        (RunState::Waiting, true),
        (RunState::Done, false),
    ] {
        let w = Window::new(vec![run(state)]);
        assert_eq!(w.view.calls(), calls, "{state:?}");
    }
}

#[test]
fn the_window_stays_until_changes_are_saved_or_given_up() {
    let close = |w: &mut Window| {
        let mut input = egui::RawInput::default();
        let root = input.viewports.entry(egui::ViewportId::ROOT).or_default();
        root.events.push(egui::ViewportEvent::Close);
        let (ctx, view) = (w.ctx.clone(), &mut w.view);
        let mut held = false;
        let mut o = ctx.run_ui(input, |ui| held |= view.holds_window(ui.ctx()));
        o.textures_delta.clear();
        w.draw(Vec::new());
        w.draw(Vec::new());
        held
    };
    let mut w = Window::new(vec![]);
    w.click("Careful");
    assert!(!close(&mut w));
    w.click("Do plan");
    w.retype("Do plan", "Think");
    assert!(close(&mut w) && w.has("Close the window?"));
    w.click("Discard and close");
    assert!(!close(&mut w));
}

#[test]
fn a_workflow_is_copied_and_deleted_once_it_is_sure() {
    let mut w = Window::new(vec![]);
    w.click("Careful");
    w.click("Delete");
    assert_eq!(w.asked(), []);
    w.click("Delete workflow");
    assert_eq!(w.asked(), [Ask::Delete("w1".into())]);
    w.tell(Told::Refused("it is in use".into()));
    assert!(w.has("it is in use"));
    w.click("Duplicate");
    w.click("Save");
    let asked = w.asked();
    assert!(matches!(&asked[..], [Ask::Save(None, w)] if w.name == "Careful copy"));
    w.tell(Told::Done(Done::Saved(saved("w2", "Careful copy"))));
    let of = &w.view.editor.as_ref().unwrap().of;
    assert!(matches!(of, Of::Saved(id) if id == "w2"));
    w.click("Delete");
    w.click("Delete workflow");
    w.tell(Told::Done(Done::Deleted("w2".into())));
    assert!(w.has("Pick a task or a workflow") && !w.has("Careful copy`?"));
}

#[test]
fn a_suggestion_is_made_changed_and_approved() {
    let mut w = Window::new(vec![]);
    w.click("Fix login");
    w.view.wish = "keep it small".into();
    w.click("Suggest");
    let req = NewRunReq {
        wish: Some("keep it small".into()),
        ..NewRunReq::default()
    };
    assert_eq!(w.asked(), [Ask::New("t1".into(), req)]);
    let mut planning = run(RunState::Planning);
    planning.graph = GraphDto::default();
    w.tell(Told::Done(Done::Run(Box::new(planning))));
    assert!(w.has("suggests its steps"));
    assert!(!w.view.calls());

    w.tell(Told::Runs(vec![run(RunState::Draft)]));
    assert!(w.view.calls(), "it waits for the person");
    w.tell(Told::Options("widget".into(), options()));
    w.click("Do api");
    assert!(w.has("Why: it touches the core"));
    // Another agent knows neither the model nor the effort, and the reason was the other's.
    w.click("claude");
    w.click("codex");
    let by = w.graph().nodes[1].run_by.clone().unwrap();
    let codex = AssignmentDto {
        agent: Some("codex".into()),
        ..AssignmentDto::default()
    };
    assert_eq!(by, codex);
    w.click("Known");
    w.click("gpt");
    let by = w.graph().nodes[1].run_by.clone().unwrap();
    assert_eq!(by.model.as_deref(), Some("gpt"));

    w.view.cap = "lots".into();
    w.click("Approve and run");
    assert_eq!(w.asked(), []);
    w.view.cap = "2.5".into();
    w.draw(Vec::new());
    w.click("Approve and run");
    let asked = w.asked();
    let [
        Ask::Approve {
            run: id,
            graph: Some(g),
            cost_cap_usd,
        },
    ] = &asked[..]
    else {
        panic!("{asked:?}")
    };
    assert_eq!((id.as_str(), *cost_cap_usd), ("r1", Some(2.5)));
    assert_eq!(g.nodes[1].run_by, Some(by));
    // Heard of before the answer: nothing was lost.
    let mut now = run(RunState::Running);
    now.graph = g.clone();
    w.tell(Told::Runs(vec![now.clone()]));
    w.tell(Told::Done(Done::Run(Box::new(now))));
    assert!(w.view.refused.is_none() && w.has("codex · gpt"));
}

#[test]
fn a_saved_workflow_is_used_and_a_draft_becomes_one() {
    let mut w = Window::new(vec![]);
    w.click("Fix login");
    w.click("Use");
    let req = NewRunReq {
        workflow: Some("w1".into()),
        ..NewRunReq::default()
    };
    assert_eq!(w.asked(), [Ask::New("t1".into(), req)]);
    w.tell(Told::Done(Done::Run(Box::new(run(RunState::Draft)))));
    w.click("Save as a workflow…");
    w.click("Save workflow");
    let asked = w.asked();
    assert!(matches!(&asked[..], [Ask::Save(None, w)] if w.name == "fix-login"));
    w.tell(Told::Done(Done::Saved(saved("w2", "fix-login"))));
    assert!(w.has("Approve and run"), "still at the draft");
}

#[test]
fn a_step_that_waits_is_answered() {
    let mut r = run(RunState::Waiting);
    let failed = NodeRunDto {
        state: NodeState::Waiting,
        attempts: vec![AttemptDto {
            summary: "changed the parser".into(),
            findings: vec!["the test still fails".into()],
            cost_usd: Some(0.25),
            ..AttemptDto::default()
        }],
        reason: Some("it failed twice".into()),
        rounds: 0,
        by_hand: false,
    };
    r.nodes.insert("api".into(), failed);
    let mut w = Window::new(vec![r.clone()]);
    w.click("Fix login");
    w.click("Do api");
    for text in [
        "it failed twice",
        "changed the parser",
        "the test still fails",
        "Attempt 1 · $0.25",
    ] {
        assert!(w.has(text), "no `{text}`");
    }
    w.view.note = " use the old one ".into();
    w.click("Retry");
    let node = || "api".to_owned();
    let retry = RunActionReq::RetryNode {
        node: node(),
        note: Some("use the old one".into()),
    };
    assert_eq!(w.asked(), [Ask::Act("r1".into(), retry)]);
    // One thing at a time.
    assert!(!w.has("Retry"));
    for (label, action) in [
        ("Pass", RunActionReq::PassNode { node: node() }),
        ("Skip", RunActionReq::SkipNode { node: node() }),
    ] {
        w.tell(Told::Done(Done::Run(Box::new(r.clone()))));
        w.click(label);
        assert_eq!(w.asked(), [Ask::Act("r1".into(), action)]);
    }
    w.tell(Told::Done(Done::Run(Box::new(r.clone()))));
    w.click("Cancel run");
    assert_eq!(w.asked(), []);
    w.click("Stop the run");
    assert_eq!(w.asked(), [Ask::Act("r1".into(), RunActionReq::Cancel)]);
    // An approval is given, not tried again.
    r.graph.nodes[1] = WorkflowNodeDto {
        kind: NodeKind::Approval,
        run_by: None,
        verify_by: None,
        ..r.graph.nodes[1].clone()
    };
    w.tell(Told::Done(Done::Run(Box::new(r))));
    assert!(w.has("Approve step") && !w.has("Retry"));
}

#[test]
fn an_agent_makes_a_workflow_from_a_prompt_alone() {
    let found = || SuggestionDto {
        name: "Fix bugs".into(),
        why: "Short.".into(),
        graph: diamond(),
        cost_usd: None,
    };
    let mut w = Window::new(vec![]);
    w.click("New");
    w.click("Make workflow");
    assert_eq!(w.asked(), [], "it needs a prompt");
    w.view.idea = " fix bugs ".into();
    w.click("any project");
    w.click("widget");
    w.click("Make workflow");
    let req = SuggestReq {
        prompt: "fix bugs".into(),
        project: Some("widget".into()),
        ..SuggestReq::default()
    };
    assert_eq!(w.asked(), [Ask::Suggest(req)]);
    w.click("Stop");
    assert_eq!(w.asked(), [Ask::StopSuggesting]);
    w.click("Make workflow");
    w.asked();
    w.tell(Told::NotSuggested("not logged in".into()));
    assert!(w.has("not logged in") && w.view.idea.contains("fix bugs"));

    // It goes on while the person looks elsewhere, and is there when they come back.
    w.click("Make workflow");
    w.click("Careful");
    w.tell(Told::Suggested(found()));
    assert_eq!(w.view.editor.as_ref().unwrap().now.name, "Careful");
    w.click("Suggestion");
    assert!(w.has("Fix bugs") && w.has("Unsaved changes") && !w.has("Suggestion"));
    w.click("Save");
    assert!(matches!(&w.asked()[..], [.., Ask::Save(None, w)] if w.name == "Fix bugs"));
}

/// `diamond` with one more step.
fn better() -> SuggestionDto {
    let mut graph = diamond();
    graph.nodes.push(step("secure", &["join"]));
    SuggestionDto {
        name: "Other".into(),
        why: "Added a security review.".into(),
        graph,
        cost_usd: None,
    }
}

#[test]
fn an_agent_improves_what_it_suggested_again_and_again() {
    let mut w = Window::new(vec![]);
    w.click("New");
    w.view.idea = "fix bugs".into();
    w.click("Make workflow");
    w.tell(Told::Suggested(SuggestionDto {
        name: "Fix bugs".into(),
        why: "Short.".into(),
        graph: diamond(),
        cost_usd: None,
    }));
    w.asked();
    w.click("Improve");
    assert_eq!(w.asked(), [], "it needs a prompt");
    let say = |w: &mut Window, text: &str| {
        w.view.editor.as_mut().unwrap().improve.text = text.into();
        w.draw(Vec::new());
        w.click("Improve");
    };
    say(&mut w, " add security ");
    let req = |prompt: &str, graph, earlier: &[&str]| SuggestReq {
        prompt: prompt.into(),
        graph: Some(graph),
        earlier: earlier.iter().map(|e| (*e).to_owned()).collect(),
        ..SuggestReq::default()
    };
    let first = req("add security", diamond(), &["fix bugs"]);
    assert_eq!(w.asked(), [Ask::Suggest(first)]);
    w.tell(Told::Suggested(better()));
    assert!(w.has("Added a security review.") && w.has("Do secure"));
    assert_eq!(w.view.editor.as_ref().unwrap().now.name, "Fix bugs");

    say(&mut w, "and docs");
    let second = req("and docs", better().graph, &["fix bugs", "add security"]);
    assert_eq!(w.asked(), [Ask::Suggest(second)]);
    w.tell(Told::NotSuggested("not logged in".into()));
    let e = &w.view.editor.as_ref().unwrap();
    assert_eq!(
        (&e.improve.text[..], &e.now.graph),
        ("and docs", &better().graph)
    );

    w.click("Undo improvement");
    assert_eq!(w.graph(), &diamond());
    assert_eq!(w.view.editor.as_ref().unwrap().improve.text, "add security");
}

#[test]
fn a_draft_is_improved_with_its_task_and_leaving_stops_it() {
    let mut w = Window::new(vec![run(RunState::Draft)]);
    w.click("Fix login");
    w.asked();
    let say = |w: &mut Window| {
        w.view.editor.as_mut().unwrap().improve.text = "add security".into();
        w.draw(Vec::new());
        w.click("Improve");
    };
    say(&mut w);
    assert!(matches!(&w.asked()[..], [Ask::Suggest(r)]
        if r.task.as_deref() == Some("fix-login") && r.project.as_deref() == Some("widget")));
    w.click("Approve and run");
    assert_eq!(w.asked(), [], "not while the agent changes it");
    w.click("Careful");
    w.click("Go back");
    assert!(w.view.improving());
    w.click("Careful");
    w.click("Stop and leave");
    assert!(w.asked().contains(&Ask::StopSuggesting));
    w.tell(Told::Suggested(better()));
    assert_eq!(w.graph(), &diamond(), "too late, and for another one");

    // Started by someone else meanwhile.
    w.click("Fix login");
    say(&mut w);
    w.asked();
    w.tell(Told::Runs(vec![run(RunState::Running)]));
    assert_eq!(w.asked(), [Ask::StopSuggesting]);
}

#[test]
fn a_new_workflow_for_a_task_heeds_a_prompt() {
    let mut w = Window::new(vec![]);
    w.click("New");
    w.click("Suggest for this task");
    assert_eq!(w.asked(), [], "it needs a task");
    w.click("choose a task");
    w.click("Fix login · widget");
    w.view.wish = "small".into();
    w.click("Suggest for this task");
    assert_eq!(w.asked(), [Ask::New("t1".into(), wished("small"))]);
}

#[test]
fn a_loop_is_drawn_made_and_kept_right() {
    let mut w = Window::new(vec![]);
    w.click("Careful");
    w.click("Do join");
    w.click("stop there");
    w.click("go back to Do api");
    w.click("2×");
    let redo = |step: &str| {
        Some(RedoDto {
            step: step.into(),
            times: 2,
        })
    };
    assert_eq!(w.graph().nodes[3].redo, redo("api"));
    assert!(w.has("up to 2×") && w.has("sends work back"));
    assert_eq!(validate(w.graph()), []);
    // Any step before it will do, also far back.
    w.click("go back to Do api");
    w.click("go back to Do plan");
    assert_eq!(w.graph().nodes[3].redo, redo("plan"));
    let mut g = w.graph().clone();
    side::rename(&mut g, 0, "first").unwrap();
    assert_eq!(g.nodes[3].redo, redo("first"));
    remove(&mut g, 0);
    assert_eq!(g.nodes[2].redo, None);
    w.click("Changes files");
    assert_eq!(w.graph().nodes[3].redo, None);
}

#[test]
fn a_run_that_stopped_at_its_cap_goes_on() {
    let mut r = run(RunState::Waiting);
    r.cost_cap_usd = Some(0.5);
    let mut w = Window::new(vec![r.clone()]);
    w.click("Fix login");
    assert!(!w.has("Go on"), "a step waits, not the run");
    r.held = true;
    w.tell(Told::Runs(vec![r]));
    assert!(w.has("Go on without a cap"));
    w.view.cap = "0.5".into();
    w.draw(Vec::new());
    assert!(w.has("$0.50 is spent already"));
    w.click("Go on");
    assert_eq!(w.asked(), []);
    w.view.cap = "3".into();
    w.draw(Vec::new());
    w.click("Go on");
    let more = Ask::Approve {
        run: "r1".into(),
        graph: None,
        cost_cap_usd: Some(3.0),
    };
    assert_eq!(w.asked(), [more]);
}

#[test]
fn a_long_graph_stays_readable_and_the_chosen_step_in_view() {
    let ids = ["a", "b", "c", "d", "e", "f"];
    let mut long = saved("w1", "Long");
    long.graph.nodes = (0..ids.len())
        .map(|i| step(ids[i], &ids[i.saturating_sub(1)..i]))
        .collect();
    let mut w = Window::new(vec![]);
    w.tell(Told::Workflows(vec![long]));
    w.click("Long");
    assert!(
        w.has("80%") && w.has("Do a") && !w.has("Do f"),
        "{:?}",
        w.at
    );
    // Its panel takes the room where the step was.
    w.click("Do c");
    let (card, panel) = (w.find("Do c"), w.find("Title"));
    assert!(card.x + 100.0 < panel.x, "{card:?} {panel:?}");
    w.click("Show all");
    assert!(w.has("Do a") && w.has("Do f") && !w.has("80%"));
}

#[test]
fn fields_in_a_row_do_not_touch_what_is_next() {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let mut gap = 0.0;
    let mut o = ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.horizontal(|ui| {
            let left = ui.cursor().left();
            c::text_field(ui, &mut String::new(), "", false, 100.0);
            gap = ui.cursor().left() - left - 100.0;
        });
    });
    o.textures_delta.clear();
    assert!(gap > 3.0, "{gap}");
}

#[test]
fn agents_that_cannot_be_read_are_said() {
    let mut w = Window::new(vec![]);
    w.click("Careful");
    assert!(!w.has("could not be read"));
    w.tell(Told::NoOptions("no such route".into()));
    assert!(w.has("could not be read: no such route"));
    w.click("Read them again");
    w.tell(Told::Options(String::new(), options()));
    assert!(!w.has("could not be read"));
}

#[test]
fn the_session_of_a_step_at_work_is_shown() {
    let mut r = run(RunState::Running);
    let mut node = NodeRunDto {
        state: NodeState::Running,
        ..NodeRunDto::default()
    };
    node.attempts = ["old", "new"]
        .map(|s| AttemptDto {
            session: Some(s.into()),
            ..AttemptDto::default()
        })
        .to_vec();
    r.nodes.insert("plan".into(), node);
    let mut w = Window::new(vec![r.clone()]);
    w.click("Fix login");
    w.click("Do plan");
    w.click("Show its session");
    assert_eq!(w.view.take_session().as_deref(), Some("new"));
    let node = r.nodes.get_mut("plan").unwrap();
    node.state = NodeState::Verifying;
    node.attempts[1].verifier_session = Some("judge".into());
    w.tell(Told::Runs(vec![r.clone()]));
    w.click("Show its verifier's session");
    assert_eq!(w.view.take_session().as_deref(), Some("judge"));
    r.nodes.get_mut("plan").unwrap().state = NodeState::Passed;
    w.tell(Told::Runs(vec![r]));
    assert!(!w.has("Show its"), "it is over");
}

#[test]
fn the_output_of_a_command_at_work_is_shown() {
    let mut r = waits_to_push();
    let api = r.nodes.get_mut("api").unwrap();
    api.state = NodeState::Passed;
    let mut node = NodeRunDto {
        state: NodeState::Running,
        ..NodeRunDto::default()
    };
    node.attempts = vec![AttemptDto {
        session: Some("output".into()),
        ..AttemptDto::default()
    }];
    r.state = RunState::Running;
    r.nodes.insert("join".into(), node);
    let mut w = Window::new(vec![r]);
    w.click("Fix login");
    w.click("Do join");
    w.click("Show its output");
    assert_eq!(w.view.take_session().as_deref(), Some("output"));
}

#[test]
fn a_daemon_without_workflows_is_said_and_asked_again() {
    let (asks, mut asked) = tokio::sync::mpsc::unbounded_channel();
    let (daemon, told) = std::sync::mpsc::channel();
    let mut w = Window::new(vec![]);
    w.view = Workflows {
        desk: Some(Desk { asks, told }),
        open: true,
        ..Workflows::default()
    };
    daemon.send(Told::Away("too old".into())).unwrap();
    w.draw(Vec::new());
    w.draw(Vec::new());
    assert!(w.has("too old"));
    w.click("Try again");
    assert_eq!(asked.try_recv(), Ok(Ask::Refresh));
}

#[test]
fn an_id_of_another_step_is_refused() {
    let mut g = diamond();
    assert!(side::rename(&mut g, 0, "api").unwrap_err().contains("api"));
    assert!(side::rename(&mut g, 0, " ").is_err());
    side::rename(&mut g, 0, "think").unwrap();
    assert_eq!(g.nodes[1].needs, ["think"]);
}

/// The thread over a daemon that answers every route as one from before workflows does.
#[test]
fn an_older_daemon_is_told_from_one_that_is_away() {
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    // The client refuses a socket that others could have put there.
    let own = std::fs::Permissions::from_mode(0o700);
    std::fs::set_permissions(dir.path(), own).unwrap();
    let socket = dir.path().join("s");
    let wait = |desk: &Desk| {
        let limit = std::time::Duration::from_secs(20);
        loop {
            if let Told::Away(why) = desk.told.recv_timeout(limit).unwrap() {
                return why;
            }
        }
    };
    let desk = Desk::open(Client::new(&socket), egui::Context::default()).unwrap();
    desk.asks.send(Ask::Refresh).unwrap();
    let why = wait(&desk);
    assert!(!why.contains("older"), "{why}");
    assert!(why.contains("cannot reach the vett daemon"), "{why}");

    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    std::thread::spawn(move || {
        for mut s in listener.incoming().flatten() {
            let _ = s.read(&mut [0; 4096]);
            let body = r#"{"error":{"code":"not_found","message":"no such endpoint: GET /x"}}"#;
            let _ = write!(
                s,
                "HTTP/1.1 404 Not Found\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    desk.asks.send(Ask::Refresh).unwrap();
    let start = std::time::Instant::now();
    // Words of when it was away may still come first.
    while !wait(&desk).contains("has no workflows") {
        assert!(start.elapsed().as_secs() < 20);
    }
}

fn waits_to_push() -> WorkflowRunDto {
    let mut r = run(RunState::Waiting);
    r.graph.nodes[1] = WorkflowNodeDto {
        kind: NodeKind::Approval,
        title: "Push and open a PR".into(),
        goal: "Push the branch and open a pull request".into(),
        ..step("api", &["plan"])
    };
    r.graph.nodes[3] = WorkflowNodeDto {
        kind: NodeKind::Check,
        command: Some("vett pr create fix/login --yes".into()),
        ..step("join", &["api", "ui"])
    };
    let plan = NodeRunDto {
        state: NodeState::Passed,
        attempts: vec![AttemptDto {
            summary: "kept the session".into(),
            ..AttemptDto::default()
        }],
        ..NodeRunDto::default()
    };
    let waits = NodeRunDto {
        state: NodeState::Waiting,
        ..NodeRunDto::default()
    };
    r.nodes = [("plan".into(), plan), ("api".into(), waits)].into();
    r
}

/// The texts of the popup in a window 800 points high, each with the part of it in view.
fn popup(w: &mut Window) -> Vec<(String, Rect)> {
    let ctx = w.ctx.clone();
    let mut texts = Vec::new();
    for _ in 0..4 {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0))),
            ..egui::RawInput::default()
        };
        let out = ctx.run_ui(input, |ui| w.view.question(ui.ctx()));
        let shown = out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some((
                t.galley.text().to_owned(),
                t.visual_bounding_rect().intersect(s.clip_rect),
            )),
            _ => None,
        });
        texts = shown.collect();
    }
    texts
}

#[test]
fn a_popup_with_long_scripts_and_reports_keeps_its_buttons_in_view() {
    let mut r = waits_to_push();
    let script: Vec<String> = (0..90).map(|i| format!("echo line-{i}")).collect();
    r.graph.nodes[3].command = Some(script.join("\n"));
    let report = "a long report\n".repeat(120);
    r.nodes.get_mut("plan").unwrap().attempts[0].summary = report;
    let mut w = Window::new(vec![r]);
    let shown = popup(&mut w);
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0));
    for text in [
        "Push and open a PR",
        "Approve",
        "Later",
        "Show workflow",
        "Do join (90 lines)",
    ] {
        let (_, at) = shown.iter().find(|t| t.0 == text).expect(text);
        assert!(
            at.is_positive() && screen.contains_rect(*at),
            "{text}: {at:?}"
        );
    }
    assert!(
        !shown.iter().any(|t| t.0.contains("line-7")),
        "it is folded"
    );
}

#[test]
fn an_approval_is_asked_for_in_a_popup_over_any_page() {
    let r = waits_to_push();
    let mut w = Window::new(vec![r.clone()]);
    let frame = |w: &mut Window| {
        popup(w)
            .into_iter()
            .map(|t| t.0)
            .collect::<Vec<_>>()
            .join("|")
    };
    assert!(w.view.asks(), "it takes the keys");
    let shown = frame(&mut w);
    for text in [
        "Push the branch and open a pull request",
        "Fix login · widget",
        "Then vett runs",
        "vett pr create fix/login --yes",
        "kept the session",
        "Approve",
        "Later",
    ] {
        assert!(shown.contains(text), "no `{text}` in {shown}");
    }
    let step = ("r1".to_owned(), "api".to_owned());
    w.view.later.insert(step.clone());
    assert!(
        !w.view.asks() && w.view.calls(),
        "later, the tab still says so"
    );
    // Asked again after a loop, it is shown again.
    let mut again = r.clone();
    again.nodes.get_mut("api").unwrap().state = NodeState::Pending;
    w.tell(Told::Runs(vec![again]));
    assert!(!w.view.later.contains(&step));
    w.tell(Told::Runs(vec![r]));
    assert!(w.view.asks());
}

#[test]
fn a_card_shows_what_its_step_is_doing() {
    let mut r = run(RunState::Running);
    let at = |state| NodeRunDto {
        state,
        ..NodeRunDto::default()
    };
    r.nodes.insert("plan".into(), at(NodeState::Passed));
    r.nodes.insert("api".into(), at(NodeState::Running));
    let mut w = Window::new(vec![r.clone()]);
    w.click("Fix login");
    let live = vett_api::workflow::LiveDto {
        seconds: 185,
        latest: Some("> Bash make".into()),
    };
    let progress = serde_json::json!({
        "run": "r1", "task": "fix-login", "task_id": "t1", "project": "widget",
        "state": "running", "held": false, "cost_usd": 0.5, "done": 1,
        "steps": [{"id": "api", "title": "Do api", "kind": "agent", "state": "running",
            "live": live}],
    });
    w.tell(Told::Progress(vec![
        serde_json::from_value(progress).unwrap(),
    ]));
    for text in ["> Bash make", "3m 05s", "1/4"] {
        assert!(w.has(text), "no `{text}`");
    }
}

#[test]
fn a_step_a_person_let_pass_is_told_from_one_that_passed() {
    let mut r = run(RunState::Running);
    let by_hand = NodeRunDto {
        state: NodeState::Passed,
        by_hand: true,
        ..NodeRunDto::default()
    };
    r.nodes.insert("plan".into(), by_hand);
    let mut w = Window::new(vec![r]);
    w.click("Fix login");
    assert!(w.has("Passed by you"));
}
