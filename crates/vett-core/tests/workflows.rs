//! Running tasks through workflows, with agents and commands the test ends.

use std::sync::Arc;

use serde_json::{Value, json};
use vett_core::event::EventKind;
use vett_core::ports::{Store, TaskStore, WorkflowStore};
use vett_core::services::ci::CiService;
use vett_core::services::costs::CostService;
use vett_core::services::events::EventLog;
use vett_core::services::selection::SelectionService;
use vett_core::services::settings::SettingsService;
use vett_core::services::tasks::TaskService;
use vett_core::services::workflows::{Deps, NewRun, Next, Wish, WorkflowService};
use vett_core::settings::Scope;
use vett_core::task::Task;
use vett_core::workflow::schedule::Action;
use vett_core::workflow::step::{Role, Step};
use vett_core::workflow::{
    Assignment, Attempt, Graph, Node, NodeKind, NodeState, Redo, RunState, WorkflowRun,
};
use vett_testkit::builders::{project, task, task_run, workflow_run};
use vett_testkit::fakes::{
    FakeChecks, FakeForge, FakeSelectionFiles, FakeSteps, FakeVcs, FixedClock, MemStore,
    RecordingPublisher, SeqIds,
};

const ROOT: &str = "/src/widget";

struct H {
    service: Arc<WorkflowService>,
    store: Arc<MemStore>,
    steps: Arc<FakeSteps>,
    checks: Arc<FakeChecks>,
    forge: Arc<FakeForge>,
    vcs: Arc<FakeVcs>,
    events: Arc<RecordingPublisher>,
    settings: Arc<SettingsService>,
    task: Task,
}

fn drive(jobs: Vec<Next>) {
    for Next(job) in jobs {
        tokio::spawn(async move { drive(job.await) });
    }
}

/// Lets everything run until only the test can go on.
async fn rest() {
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
}

async fn harness() -> H {
    let store = Arc::new(MemStore::default());
    let widget = project(1, "widget", ROOT, "acme/widget");
    store.insert_project(&widget).await.unwrap();
    let mut task = task(1, &widget, "fix-login");
    task.issue = Some(4);
    task.pr_number = Some(9);
    store.insert_task(&task).await.unwrap();
    let files = Arc::new(FakeSelectionFiles::default());
    let forge = Arc::new(FakeForge::default());
    let vcs = Arc::new(FakeVcs::default());
    vcs.add_branch(ROOT, &task.branch);
    let clock = Arc::new(FixedClock::default());
    let ids = Arc::new(SeqIds::default());
    let publisher = Arc::new(RecordingPublisher::default());
    let events = Arc::new(EventLog::new(
        store.clone(),
        clock.clone(),
        publisher.clone(),
    ));
    let settings = Arc::new(SettingsService::new(store.clone(), files.clone()));
    let selection = SelectionService::new(files, settings.clone(), store.clone());
    let steps = Arc::new(FakeSteps::default());
    let checks = Arc::new(FakeChecks::default());
    let service = WorkflowService::new(Deps {
        store: store.clone(),
        projects: store.clone(),
        tasks: Arc::new(TaskService::new(
            store.clone(),
            store.clone(),
            vcs.clone(),
            forge.clone(),
            clock.clone(),
            ids.clone(),
            events.clone(),
            "/worktrees".into(),
        )),
        steps: steps.clone(),
        checks: checks.clone(),
        ci: Arc::new(CiService::new(store.clone(), forge.clone(), clock.clone())),
        forge: forge.clone(),
        vcs: vcs.clone(),
        settings: settings.clone(),
        selection: Arc::new(selection),
        costs: Arc::new(CostService::new(
            store.clone(),
            store.clone(),
            store.clone(),
            settings.clone(),
            clock.clone(),
            events.clone(),
            jiff::tz::TimeZone::UTC,
        )),
        events,
        clock,
        ids,
    });
    H {
        service,
        store,
        steps,
        checks,
        forge,
        vcs,
        events: publisher,
        settings,
        task,
    }
}

impl H {
    async fn create(&self, new: NewRun) -> WorkflowRun {
        let (run, jobs) = self.service.create(&self.task, new).await.unwrap();
        drive(jobs);
        rest().await;
        run
    }

    async fn approved(&self, nodes: Vec<Node>, cost_cap_usd: Option<f64>) -> WorkflowRun {
        let graph = Some(Graph { nodes });
        let new = NewRun {
            graph,
            ..NewRun::default()
        };
        let run = self.create(new).await;
        self.act(
            &run,
            Action::Approve {
                graph: None,
                cost_cap_usd,
            },
        )
        .await
    }

    async fn act(&self, run: &WorkflowRun, action: Action) -> WorkflowRun {
        let (_, jobs) = self.service.act(run.id, action).await.unwrap();
        drive(jobs);
        rest().await;
        self.run(run).await
    }

    async fn run(&self, run: &WorkflowRun) -> WorkflowRun {
        self.service.run(run.id).await.unwrap()
    }

    async fn end(&self, title: &str, answer: Value, usd: Option<f64>) {
        self.steps.end(title, Ok(answer), usd);
        rest().await;
    }

    async fn set(&self, key: &str, value: Value) {
        self.settings.set(Scope::Global, key, value).await.unwrap();
    }

    fn last(&self) -> Step {
        self.steps.started().pop().unwrap().1
    }
}

fn node(id: &str, needs: &[&str]) -> Node {
    Node {
        id: id.into(),
        title: format!("Step {id}"),
        goal: format!("do {id}"),
        needs: needs.iter().map(|n| (*n).to_owned()).collect(),
        ..Node::default()
    }
}

fn writer(id: &str, needs: &[&str]) -> Node {
    let by = |agent: &str, model: Option<&str>| {
        Some(Assignment {
            agent: Some(agent.into()),
            model: model.map(Into::into),
            effort: Some("high".into()),
            ..Assignment::default()
        })
    };
    Node {
        writes: true,
        run_by: by("codex", None),
        verify_by: by("claude", Some("opus")),
        ..node(id, needs)
    }
}

fn done(summary: &str) -> Value {
    json!({"status": "done", "summary": summary, "question": null})
}

#[tokio::test]
async fn a_run_goes_from_step_to_step_with_a_verifier_of_its_own() {
    let h = harness().await;
    let check = Node {
        kind: NodeKind::Check,
        command: Some("make test".into()),
        goal: String::new(),
        ..node("c", &["w"])
    };
    let run = h
        .approved(vec![node("look", &[]), writer("w", &["look"]), check], None)
        .await;
    assert_eq!(run.nodes["look"].attempts[0].session.as_deref(), Some("s1"));
    let look = h.last();
    assert_eq!(look.role, Role::Author { writes: false });
    assert_eq!(look.title, "fix-login: Step look");
    assert!(look.prompt.contains("vett task `fix-login`"));
    h.end("look", done("It is in a.rs"), Some(0.1)).await;

    let author = h.last();
    assert!(author.prompt.contains("It is in a.rs"));
    assert_eq!(author.agent, "codex");
    assert_eq!(author.permission_mode.as_deref(), Some("acceptEdits"));
    *h.vcs.snapshot.lock().unwrap() = Some("b2".into());
    h.end("Step w", done("I surely fixed it"), None).await;

    let verifier = h.last();
    assert_eq!(
        (verifier.role, verifier.agent.as_str()),
        (Role::Verifier, "claude")
    );
    assert_eq!(verifier.model.as_deref(), Some("opus"));
    assert!(verifier.prompt.contains("diff a1..b2"));
    assert!(!verifier.prompt.contains("surely"), "not the author's word");
    h.end(
        "verify",
        json!({"approved": false, "findings": ["no test"]}),
        Some(0.2),
    )
    .await;

    let again = h.last();
    assert!(again.prompt.contains("- no test") && again.prompt.contains("surely"));
    h.end("Step w", done("Tested"), None).await;
    // Still against how it was before the first attempt.
    assert!(h.last().prompt.contains("diff a1..b2"));
    h.end(
        "verify",
        json!({"approved": true, "findings": []}),
        Some(0.3),
    )
    .await;
    let attempts = h.run(&run).await.nodes["c"].attempts.clone();
    let shows = attempts.last().unwrap().session.as_deref();
    assert_eq!(shows, Some("shows make test"), "a person can look on");
    h.checks.end("make test", Ok("all passed"));
    rest().await;

    let run = h.run(&run).await;
    assert_eq!(run.state, RunState::Done);
    assert!((run.cost_usd - 0.6).abs() < 1e-9);
    assert!(
        run.reason.unwrap().contains("not fully known"),
        "codex names no price"
    );
    let sessions: Vec<_> = run.nodes["w"].attempts.iter().map(|a| &a.session).collect();
    assert_eq!(sessions, [&Some("s2".into()), &Some("s4".to_owned())]);
    let changed = h.events.events().into_iter();
    let changed = changed.filter(|e| e.kind == EventKind::WorkflowRunChanged);
    let changed: Vec<_> = changed.collect();
    assert!(changed.len() > 8);
    assert_eq!(changed[0].payload, json!({"run": run.id}));
}

#[tokio::test]
async fn a_review_sends_the_work_back_with_what_it_found() {
    let h = harness().await;
    let review = Node {
        redo: Some(Redo {
            step: "w".into(),
            times: 2,
        }),
        ..node("look", &["w"])
    };
    let write = Node {
        verify_by: None,
        ..writer("w", &[])
    };
    let run = h.approved(vec![write, review], None).await;
    h.end("Step w", done("Wrote it"), Some(0.1)).await;
    let reviewer = h.last();
    assert_eq!(reviewer.role, Role::Author { writes: false });
    assert!(reviewer.schema.to_string().contains("findings"));
    assert!(reviewer.prompt.contains("What was changed so far"));
    let mut bad = done("Read it");
    bad["findings"] = json!(["a.rs:1 leaks"]);
    h.end("Step look", bad, Some(0.1)).await;
    let author = h.last();
    assert!(author.title.ends_with("Step w"));
    assert!(author.prompt.contains("- Step look: a.rs:1 leaks"));
    h.end("Step w", done("Fixed it"), Some(0.1)).await;
    assert!(h.last().prompt.contains("It found:\n- a.rs:1 leaks"));
    h.end("Step look", done("All right"), Some(0.1)).await;
    let run = h.run(&run).await;
    assert_eq!((run.state, run.nodes["look"].rounds), (RunState::Done, 1));
}

#[tokio::test]
async fn a_workflow_is_suggested_without_a_task() {
    let h = harness().await;
    let ask = |project, prompt: &'static str| {
        let wish = Wish {
            project,
            prompt: prompt.into(),
            ..Wish::default()
        };
        let (service, (waits, gone)) = (h.service.clone(), futures::channel::oneshot::channel());
        let gone = Box::pin(async move {
            let _: Result<(), _> = gone.await;
        });
        let asked = async move { service.suggest(wish, gone).await };
        (waits, tokio::spawn(asked))
    };
    let (_waits, none) = ask(None, " ");
    assert!(none.await.unwrap().is_err());

    let (_waits, asked) = ask(None, "fix bugs");
    rest().await;
    let step = h.last();
    assert_eq!((step.role, step.cwd), (Role::Planner, "".into()));
    assert!(step.prompt.contains("fix bugs") && step.task.is_empty());
    h.end("plan a", plan("gpt"), Some(0.1)).await;
    assert!(h.last().prompt.contains("no model `gpt`"));
    h.end("plan a", plan("opus"), Some(0.1)).await;
    let found = asked.await.unwrap().unwrap();
    assert_eq!(found.plan.graph.nodes.len(), 1);
    assert!((found.cost_usd.unwrap() - 0.2).abs() < 1e-9);
    assert_eq!(
        h.service.workflows().await.unwrap(),
        [],
        "a person saves it"
    );

    // Its project is read; and who stops waiting stops the agent.
    let (waits, asked) = ask(Some(h.task.project), "fix bugs");
    rest().await;
    assert_eq!(h.last().cwd, std::path::Path::new(ROOT));
    drop(waits);
    rest().await;
    assert_eq!(h.steps.running(), []);
    assert!(asked.await.unwrap().is_err());
}

#[tokio::test]
async fn a_workflow_is_improved_with_what_is_known_of_its_task() {
    let h = harness().await;
    let mut mine = node("mine", &[]);
    mine.at = Some((1.0, 2.0));
    let wish = Wish {
        task: Some(h.task.clone()),
        prompt: "add a review".into(),
        now: Some(Graph { nodes: vec![mine] }),
        ..Wish::default()
    };
    let service = h.service.clone();
    let never = Box::pin(futures::future::pending());
    let asked = tokio::spawn(async move { service.suggest(wish, never).await });
    rest().await;
    let step = h.last();
    assert_eq!((&step.task, &step.cwd), (&h.task.slug, &h.task.worktree));
    for part in ["add a review", "Step mine", "task_title"] {
        assert!(step.prompt.contains(part), "{part}");
    }
    assert!(!step.prompt.contains("\"at\""));
    h.end(": plan", plan("opus"), Some(0.1)).await;
    assert!(asked.await.unwrap().is_ok());
}

#[tokio::test]
async fn questions_failures_and_the_cap_wait_for_a_person() {
    let h = harness().await;
    let run = h.approved(vec![writer("w", &[])], Some(1.0)).await;
    let ask = json!({"status": "blocked", "summary": "", "question": "Which one?"});
    h.end("Step w", ask, Some(0.4)).await;
    let now = h.run(&run).await;
    assert_eq!(now.state, RunState::Waiting);
    assert_eq!(now.nodes["w"].reason.as_deref(), Some("Which one?"));
    let retry = |note: &str| Action::Retry {
        node: "w".into(),
        note: Some(note.into()),
    };
    h.act(&run, retry("The first")).await;
    assert!(h.last().prompt.contains("The first"));
    h.steps
        .end("Step w", Err("codex failed: no login".into()), None);
    rest().await;
    let now = h.run(&run).await;
    assert_eq!(
        now.nodes["w"].reason.as_deref(),
        Some("codex failed: no login")
    );

    h.act(&run, retry("Logged in")).await;
    h.end("Step w", done("ok"), Some(0.7)).await;
    let now = h.run(&run).await;
    assert_eq!(now.state, RunState::Waiting);
    assert_eq!(h.steps.running(), [], "no verifier past the cap");
    let raise = Action::Approve {
        graph: None,
        cost_cap_usd: None,
    };
    h.act(&run, raise).await;
    assert_eq!(h.last().role, Role::Verifier);
}

#[tokio::test]
async fn cancelling_stops_what_runs() {
    let h = harness().await;
    let run = h.approved(vec![node("a", &[]), node("b", &[])], None).await;
    assert_eq!(h.steps.running().len(), 2);
    let now = h.act(&run, Action::Cancel).await;
    assert_eq!(h.steps.running(), []);
    assert_eq!(now.state, RunState::Cancelled);
    assert_eq!(
        now.nodes["a"].reason.as_deref(),
        Some("cancelled while it ran")
    );
    // The task is free again.
    h.approved(vec![node("a", &[])], None).await;
}

#[tokio::test]
async fn a_task_has_one_run_at_work_and_agents_that_exist() {
    let h = harness().await;
    h.approved(vec![node("a", &[])], None).await;
    let approve = |run: WorkflowRun| {
        let service = h.service.clone();
        let action = Action::Approve {
            graph: None,
            cost_cap_usd: None,
        };
        async move { service.act(run.id, action).await.map(|_| ()) }
    };
    let draft = |nodes| NewRun {
        graph: Some(Graph { nodes }),
        ..NewRun::default()
    };
    let other = h.create(draft(vec![node("a", &[])])).await;
    let e = approve(other).await.unwrap_err();
    assert!(e.to_string().contains("not finished"), "{e}");
    let mut by_codex = writer("w", &[]);
    by_codex.verify_by.clone_from(&by_codex.run_by);
    let other = h.create(draft(vec![by_codex])).await;
    let e = approve(other).await.unwrap_err();
    assert!(e.to_string().contains("cannot verify"), "{e}");
}

#[tokio::test]
async fn plan_mode_is_kept_and_no_more_permission_is_taken() {
    let h = harness().await;
    h.set("agent.launch.permission_mode", json!("plan")).await;
    let run = h.approved(vec![writer("w", &[])], None).await;
    let now = h.run(&run).await;
    assert_eq!(h.steps.started(), []);
    assert!(
        now.nodes["w"]
            .reason
            .as_ref()
            .unwrap()
            .contains("plan mode")
    );
    h.set("agent.launch.permission_mode", json!("auto")).await;
    h.act(
        &run,
        Action::Retry {
            node: "w".into(),
            note: None,
        },
    )
    .await;
    assert_eq!(h.last().permission_mode.as_deref(), Some("auto"));
}

#[tokio::test]
async fn a_restart_hands_runs_to_a_person_and_runs_nothing() {
    let h = harness().await;
    let p = project(1, "widget", ROOT, "acme/widget");
    let nodes = vec![node("a", &[]), node("b", &["a"])];
    let mut left = task_run(1, &h.task, &p, Graph { nodes });
    left.state = RunState::Running;
    left.node_mut("a").state = NodeState::Running;
    left.node_mut("a").attempts.push(Attempt::default());
    let mut planning = task_run(2, &h.task, &p, Graph::default());
    planning.state = RunState::Planning;
    let draft = task_run(3, &h.task, &p, left.graph.clone());
    for run in [&left, &planning, &draft] {
        h.store.save_run(run).await.unwrap();
    }
    assert_eq!(h.service.recover().await.unwrap(), 2);
    assert_eq!(h.service.recover().await.unwrap(), 0);
    rest().await;
    assert_eq!(h.steps.started(), []);
    let now = h.run(&left).await;
    assert_eq!(now.state, RunState::Waiting);
    assert!(now.reason.unwrap().contains("daemon stopped"));
    assert_eq!(h.run(&planning).await.state, RunState::Failed);
    let retry = Action::Retry {
        node: "a".into(),
        note: None,
    };
    h.act(&left, retry).await;
    assert_eq!(h.steps.running().len(), 1);
}

fn plan(model: &str) -> Value {
    let by = json!({"agent": "claude", "model": model, "effort": "high", "profile": null,
        "why": "it is hard"});
    json!({"why": "It is small.", "nodes": [{
        "id": "fix", "title": "Fix it", "kind": "agent", "goal": "fix it", "needs": [],
        "run_by": by, "verify_by": by, "writes": true, "paths": [], "command": null,
        "done_when": [],
    }]})
}

#[tokio::test]
async fn a_plan_heeds_all_that_is_known_of_the_task() {
    let h = harness().await;
    h.forge.add_issue_comment(
        "acme/widget",
        4,
        vett_core::forge::IssueComment {
            author: "ana".into(),
            body: "It fails on Safari".into(),
        },
    );
    h.forge.add_item(vett_testkit::builders::forge_item(
        "acme/widget",
        vett_core::forge::ItemKind::Issue,
        4,
        "2026-12-01T00:00:00Z",
    ));
    let mut ci = workflow_run("acme/widget", 7, "2026-12-01T00:00:00Z");
    ci.branch = Some(h.task.branch.clone());
    ci.conclusion = Some("failure".into());
    h.forge.add_run(ci);
    h.forge.set_jobs(
        "acme/widget",
        7,
        vec![vett_core::ci::Job {
            id: 70,
            name: "tests".into(),
            status: "completed".into(),
            conclusion: Some("failure".into()),
            started_at: None,
            completed_at: None,
            url: String::new(),
            steps: Vec::new(),
        }],
    );
    let log = format!("{}\nassertion failed: left", "noise\n".repeat(3000));
    h.forge.set_job_log("acme/widget", 70, &log);
    let p = project(1, "widget", ROOT, "acme/widget");
    let nodes = vec![node("a", &[])];
    let mut earlier = task_run(100, &h.task, &p, Graph { nodes });
    earlier.state = RunState::Done;
    earlier.node_mut("a").state = NodeState::Skipped;
    earlier.node_mut("a").note = Some("not needed after all".into());
    h.store.save_run(&earlier).await.unwrap();

    let wish = Some("Keep it small".into());
    let run = h
        .create(NewRun {
            wish,
            ..NewRun::default()
        })
        .await;
    assert_eq!(run.state, RunState::Planning);
    let step = h.last();
    assert_eq!(step.role, Role::Planner);
    for part in [
        "It fails on Safari",
        "assertion failed: left",
        "not needed after all",
        "Keep it small",
        "nothing yet",
    ] {
        assert!(step.prompt.contains(part), "{part}");
    }
    // There is no such pull request: that is said, and planning goes on.
    assert!(step.prompt.contains("could not be read"));
    assert!(step.prompt.len() < 40_000, "{}", step.prompt.len());

    h.end("plan", plan("gpt"), Some(0.1)).await;
    assert!(
        h.last().prompt.contains("no model `gpt`"),
        "told what was wrong"
    );
    h.end("plan", plan("opus"), Some(0.1)).await;
    let run = h.run(&run).await;
    assert_eq!(run.state, RunState::Draft);
    assert_eq!(run.why.as_deref(), Some("It is small."));
    assert_eq!(
        run.graph.nodes[0].run_by.as_ref().unwrap().model.as_deref(),
        Some("opus")
    );
    assert!((run.cost_usd - 0.2).abs() < 1e-9);
}

#[tokio::test]
async fn a_plan_that_cannot_be_used_twice_fails_with_the_reason() {
    let h = harness().await;
    h.forge
        .set_feedback("acme/widget", 9, vett_core::forge::PrFeedback::default());
    let run = h.create(NewRun::default()).await;
    h.end("plan", json!({"why": "", "nodes": []}), None).await;
    h.end("plan", json!({"why": "", "nodes": []}), None).await;
    let run = h.run(&run).await;
    assert_eq!(run.state, RunState::Failed);
    assert!(run.reason.unwrap().contains("no steps"));

    let run = h.create(NewRun::default()).await;
    h.steps.end("plan", Err("not logged in".into()), None);
    rest().await;
    assert_eq!(h.run(&run).await.state, RunState::Failed);
    assert_eq!(h.steps.started().len(), 3, "asking again would not help");

    let run = h.create(NewRun::default()).await;
    assert_eq!(h.act(&run, Action::Cancel).await.state, RunState::Cancelled);
    assert_eq!(h.steps.running(), []);
}

#[tokio::test]
async fn workflows_are_saved_by_name_and_used_as_a_copy() {
    let h = harness().await;
    let graph = |id: &str| Graph {
        nodes: vec![node(id, &[])],
    };
    let save = |id, name: &'static str, graph| {
        let service = h.service.clone();
        async move { service.save(id, name, String::new(), graph).await }
    };
    let saved = save(None, " fix ", graph("a")).await.unwrap();
    assert_eq!(saved.name, "fix");
    assert!(save(None, "fix", graph("a")).await.is_err());
    assert!(save(None, "", graph("a")).await.is_err());
    assert!(save(None, "empty", Graph::default()).await.is_err());
    let from = NewRun {
        workflow: Some(saved.id),
        ..NewRun::default()
    };
    let run = h.create(from.clone()).await;
    assert_eq!(run.state, RunState::Draft);
    save(Some(saved.id), "fix", graph("b")).await.unwrap();
    assert_eq!(h.run(&run).await.graph, graph("a"));
    h.service.delete(saved.id).await.unwrap();
    assert!(h.service.create(&h.task, from).await.is_err());
}

#[tokio::test]
async fn it_is_told_when_a_person_is_needed_and_what_runs_meanwhile() {
    let h = harness().await;
    let check = Node {
        kind: NodeKind::Check,
        command: Some("make test".into()),
        ..node("c", &["look"])
    };
    let push = Node {
        kind: NodeKind::Approval,
        goal: "Push the branch and open a pull request".into(),
        ..node("ok", &["c"])
    };
    let told = || {
        let all = h.events.events().into_iter();
        let all = all.filter(|e| e.kind == EventKind::WorkflowRunSettled);
        all.map(|e| (e.payload["state"].clone(), e.payload["says"].clone()))
            .collect::<Vec<_>>()
    };
    let run = h.approved(vec![node("look", &[]), check, push], None).await;
    let before = told().len();
    let doing = h.service.doing(run.id).await;
    assert_eq!(doing["look"].latest.as_deref(), Some("> Bash make in s1"));
    assert_eq!(doing.len(), 1);
    h.end("look", done("Seen"), Some(0.1)).await;
    let doing = h.service.doing(run.id).await;
    assert!(doing["c"].latest.as_ref().unwrap().contains("test 3 of 7"));
    assert_eq!(told().len(), before, "it needs nobody");
    h.checks.end("make test", Ok("fine"));
    rest().await;
    let ask = json!("Push the branch and open a pull request");
    assert_eq!(told()[before..], [(json!("waiting"), ask)]);
    assert!(h.service.doing(run.id).await.is_empty());
    h.act(&run, Action::Pass("ok".into())).await;
    assert_eq!(told().len(), before + 2);
    assert_eq!(told()[before + 1].0, "done");
}
