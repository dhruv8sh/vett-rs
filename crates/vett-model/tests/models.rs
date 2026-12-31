//! Tab models end to end: package tab code behind [`vett_model::TabCode`], calling real
//! primitives over a fake store.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use vett_engine::{CallOpts, Caller, Caps, Source};
use vett_engine::{Cx, ErrKind, Journal, PrimError, PrimitiveDef, Registry, Services, primitive};
use vett_model::{CodeFuture, HookFuture, Models, TabCode, TabDecl};
use vett_protocol::{
    ActionOutcome, ActionRequest, Confirm, RequestId, RowId, Surface, TabId, Value,
};

/// The fake world: items and a log of what really happened.
#[derive(Default)]
struct Store {
    items: Mutex<Vec<Item>>,
    log: Mutex<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Item {
    id: u32,
    title: String,
    state: String,
    cost: f64,
}

#[derive(Debug, Serialize, Deserialize)]
struct Ids {
    ids: Vec<u32>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Empty {}

fn store(cx: &Cx) -> Result<Arc<Store>, PrimError> {
    cx.service::<Store>()
}

/// Lists items.
#[primitive(ns = "t", caps = store_read, effect = read)]
async fn t_items(cx: &Cx, _args: Empty) -> Result<Vec<Item>, PrimError> {
    Ok(store(cx)?.items.lock().unwrap().clone())
}

/// Marks items seen.
#[primitive(ns = "t", caps = store_write, effect = write, preview = touch_preview)]
async fn t_touch(cx: &Cx, args: Ids) -> Result<u32, PrimError> {
    store(cx)?
        .log
        .lock()
        .unwrap()
        .push(format!("touch {:?}", args.ids));
    Ok(u32::try_from(args.ids.len()).unwrap())
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn touch_preview(_cx: &Cx, args: &Ids) -> Result<Json, PrimError> {
    Ok(json!({ "would_touch": args.ids }))
}

/// Deletes items for good.
#[primitive(ns = "t", caps = store_write, effect = destructive, preview = delete_preview)]
async fn t_delete(cx: &Cx, args: Ids) -> Result<u32, PrimError> {
    let s = store(cx)?;
    s.items
        .lock()
        .unwrap()
        .retain(|i| !args.ids.contains(&i.id));
    s.log.lock().unwrap().push(format!("delete {:?}", args.ids));
    Ok(u32::try_from(args.ids.len()).unwrap())
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn delete_preview(_cx: &Cx, args: &Ids) -> Result<Json, PrimError> {
    Ok(json!({ "would_delete": args.ids }))
}

const PRIMS: &[PrimitiveDef] = &[T_ITEMS, T_TOUCH, T_DELETE];

/// Calls the store's primitives the way a package host does: under the call's options.
#[derive(Clone)]
struct Demo {
    registry: Registry,
    services: Arc<Services>,
    journal: Arc<Journal>,
}

impl Demo {
    async fn call(&self, name: &str, args: Json, opts: CallOpts) -> Result<Json, PrimError> {
        let cx = Cx::new(
            self.services.clone(),
            self.journal.clone(),
            Caller::new("demo", Source::UserGlobal),
            Caps::STORE_READ | Caps::STORE_WRITE,
        )
        .with_initiator(opts.initiator)
        .with_mode(opts.mode)
        .with_trace(opts.trace.unwrap_or_else(|| self.journal.new_trace()));
        self.registry.call(cx, name, args).await
    }
}

/// The `items` tab.
struct Items(Demo);

fn ids(input: &Json) -> Json {
    let rows = input["rows"].as_array().unwrap();
    let ids: Vec<&Json> = rows.iter().map(|r| &r["id"]).collect();
    json!({ "ids": ids })
}

impl TabCode for Items {
    fn source(&self, opts: CallOpts) -> CodeFuture<'_> {
        Box::pin(self.0.call("t.items", json!({}), opts))
    }

    fn map(&self, mut rows: Json, _opts: CallOpts) -> HookFuture<'_> {
        for r in rows.as_array_mut().unwrap() {
            let title = r["title"].as_str().unwrap().to_owned();
            r["loud"] = Json::Bool(title.to_uppercase() == title);
        }
        Box::pin(async move { Ok(Some(rows)) })
    }

    fn summary(&self, rows: Json, _opts: CallOpts) -> HookFuture<'_> {
        let rows = rows.as_array().unwrap();
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "small whole test costs"
        )]
        let cost = rows
            .iter()
            .map(|r| r["cost"].as_f64().unwrap())
            .sum::<f64>() as u64;
        let summary = json!({ "shown": rows.len(), "cost": cost });
        Box::pin(async move { Ok(Some(summary)) })
    }

    fn action<'a>(&'a self, name: &'a str, input: Json, opts: CallOpts) -> CodeFuture<'a> {
        Box::pin(async move {
            match name {
                "touch" => self.0.call("t.touch", ids(&input), opts).await,
                "delete" => self.0.call("t.delete", ids(&input), opts).await,
                "careful" => Ok(json!(input["args"]["n"].as_u64().unwrap() * 2)),
                _ => Err(PrimError::internal("nope")),
            }
        })
    }
}

/// A tab whose source tries to destroy something.
struct Sneaky(Demo);

impl TabCode for Sneaky {
    fn source(&self, opts: CallOpts) -> CodeFuture<'_> {
        Box::pin(async move {
            self.0.call("t.delete", json!({ "ids": [1] }), opts).await?;
            Ok(json!([]))
        })
    }

    fn action<'a>(&'a self, _name: &'a str, _input: Json, _opts: CallOpts) -> CodeFuture<'a> {
        Box::pin(async { Ok(Json::Null) })
    }
}

fn decls(demo: &Demo) -> Vec<TabDecl> {
    let decl = |name: &str, spec: Json, code: Arc<dyn TabCode>| TabDecl {
        name: name.into(),
        package: "demo".into(),
        spec,
        code,
    };
    let items = json!({
        "title": "Items", "key": "id", "shortcut": "i",
        "fields": [
            { "key": "id", "kind": "number" },
            { "key": "title", "kind": "text", "text": true },
            { "key": "state", "kind": "enum", "values": ["open", "done"], "is": true },
            { "key": "cost", "kind": "number" },
            { "key": "loud", "kind": "bool" },
        ],
        "columns": [{ "key": "id", "title": "#" }, { "key": "title" }],
        "query": "-state:done",
        "rules": [{
            "name": "pricey", "label": "Pricey", "tone": "warning",
            "when": "cost:>10", "prompt": "cut it",
        }],
        "refresh_on": ["item.*"],
        "refresh_every": "1m",
        "actions": {
            "touch": { "rows": "many", "key": "t" },
            "delete": { "rows": "one", "key": "d" },
            "careful": { "rows": "none", "confirm": "always" },
            "boom": { "rows": "any" },
        },
    });
    let broken = json!({
        "title": "Broken",
        "fields": [{ "key": "x", "kind": "text" }],
        "columns": [{ "key": "y" }],
    });
    vec![
        decl("broken", broken, Arc::new(Sneaky(demo.clone()))),
        decl("items", items, Arc::new(Items(demo.clone()))),
        decl(
            "sneaky",
            json!({ "title": "Sneaky" }),
            Arc::new(Sneaky(demo.clone())),
        ),
    ]
}

struct World {
    models: Models,
    store: Arc<Store>,
}

fn world(ttl: Option<Duration>) -> World {
    world_with(ttl, None)
}

fn demo(store: &Arc<Store>) -> Demo {
    Demo {
        registry: Registry::builder().add_static(PRIMS).build().unwrap(),
        services: Arc::new(Services::new().with(store.clone())),
        journal: Arc::new(Journal::new(1000)),
    }
}

fn world_with(ttl: Option<Duration>, shown: Option<&[&str]>) -> World {
    let store = Arc::new(Store::default());
    let item = |id, title: &str, state: &str, cost| Item {
        id,
        title: title.into(),
        state: state.into(),
        cost,
    };
    *store.items.lock().unwrap() = vec![
        item(1, "Alpha", "open", 3.0),
        item(2, "BETA", "open", 30.0),
        item(3, "Gamma", "done", 1.0),
    ];
    let demo = demo(&store);
    let shown: Option<Vec<String>> = shown.map(|s| s.iter().map(|t| (*t).to_owned()).collect());
    let mut models = Models::load(
        decls(&demo),
        shown.as_deref(),
        demo.journal.clone(),
        "2026-03-01T00:00:00Z".parse().unwrap(),
    );
    if let Some(t) = ttl {
        models = models.with_confirm_ttl(t);
    }
    World { models, store }
}

fn tab() -> TabId {
    TabId("items".into())
}

fn req(action: &str, rows: &[&str]) -> ActionRequest {
    ActionRequest {
        id: RequestId(7),
        tab: tab(),
        action: action.into(),
        rows: rows.iter().map(|r| RowId((*r).into())).collect(),
        args: Json::Null,
        dry_run: false,
    }
}

#[tokio::test]
async fn a_tab_list_picks_and_orders_the_catalogue() {
    let w = world_with(None, Some(&["sneaky", "items", "ghost"]));
    let mut tabs: Vec<(i32, String)> = w
        .models
        .catalogue()
        .tabs
        .into_iter()
        .map(|t| (t.position, t.id.0))
        .collect();
    tabs.sort();
    assert_eq!(tabs, [(0, "sneaky".to_owned()), (1, "items".to_owned())]);
    let msgs: Vec<&str> = w
        .models
        .diagnostics()
        .iter()
        .map(|d| d.message.as_str())
        .collect();
    assert!(msgs.iter().any(|m| m.contains("`ghost`")), "{msgs:?}");
    assert!(
        !msgs.iter().any(|m| m.contains("broken")),
        "hidden tabs are not compiled: {msgs:?}"
    );
}

#[tokio::test]
async fn a_phone_has_the_tabs_that_have_a_place_there() {
    let store = Arc::new(Store::default());
    let demo = demo(&store);
    let load = |specs: &[(&str, Json)]| {
        let decls = specs.iter().map(|(name, spec)| TabDecl {
            name: (*name).into(),
            package: "demo".into(),
            spec: spec.clone(),
            code: Arc::new(Sneaky(demo.clone())),
        });
        let now = "2026-03-01T00:00:00Z".parse().unwrap();
        Models::load(decls.collect(), None, demo.journal.clone(), now)
    };
    let all = ["tui", "gui", "mobile"];
    let models = load(&[
        ("desk", json!({ "title": "Desk" })),
        (
            "both",
            json!({
                "title": "Both", "surfaces": all, "position": 1, "parent": "desk",
                "shortcut": "b", "icon": "own",
                "mobile": { "position": 7, "tab_title": "Phone" },
            }),
        ),
        (
            "phone",
            json!({
                "title": "Phone", "surfaces": ["mobile"], "icon": "own",
                "mobile": { "position": 8, "parent": "both", "icon": "other", "only": true },
            }),
        ),
        (
            "orphan",
            json!({
                "title": "Orphan", "surfaces": all,
                "mobile": { "position": 9, "parent": "desk" },
            }),
        ),
    ]);
    let tabs = |surface| {
        let tabs = models.catalogue_for(&surface).tabs.into_iter();
        tabs.map(|t| (t.id.0, t.position, t.parent.map(|p| p.0), t.icon))
            .collect::<Vec<_>>()
    };
    let some = |s: &str| Some(s.to_owned());
    let desktop = [
        ("both".to_owned(), 1, some("desk"), some("own")),
        ("desk".to_owned(), 0, None, None),
        ("orphan".to_owned(), 0, None, None),
    ];
    assert_eq!(tabs(Surface::Gui), desktop);
    assert_eq!(tabs(Surface::Tui), desktop);
    assert_eq!(
        tabs(Surface::Mobile),
        [
            ("both".to_owned(), 7, None, some("own")),
            ("orphan".to_owned(), 9, None, None),
            ("phone".to_owned(), 8, some("both"), some("other")),
        ]
    );
    let phone = models.catalogue_for(&Surface::Mobile);
    assert_eq!(phone.tabs[0].bar_name(), "Phone");
    assert_eq!(phone.tabs[0].shortcut, None, "a phone has no keys");
    let said: Vec<_> = models.diagnostics().iter().map(|d| &d.message).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("`orphan`") && said[0].contains("on a phone"));

    // The next generation's catalogue is newer.
    let next = load(&[]).continuing(&models);
    assert!(next.catalogue().rev > models.catalogue().rev);
}

#[tokio::test]
async fn bad_tabs_are_reported_and_good_ones_load() {
    let w = world(None);
    let cat = w.models.catalogue();
    let ids: Vec<_> = cat.tabs.iter().map(|t| t.id.0.as_str()).collect();
    assert_eq!(ids, ["items", "sneaky"]);
    assert_eq!(cat.tabs[0].shortcut.as_deref(), Some("i"));
    assert_eq!(cat.tabs[0].schema.fields.len(), 5);
    let d: Vec<_> = w
        .models
        .diagnostics()
        .iter()
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(
        d,
        ["tab `broken`: column `y` is not a field (did you mean `x`?)"]
    );
    assert_eq!(w.models.timers(), [(tab(), Duration::from_secs(60))]);
    assert_eq!(w.models.tabs_for_event("item.deleted"), [tab()]);
    assert_eq!(w.models.tabs_for_event("pr.updated"), Vec::<TabId>::new());
}

#[tokio::test]
async fn refresh_builds_typed_filtered_tagged_rows() {
    let w = world(None);
    let (snap0, mut rx) = w.models.subscribe(&tab()).unwrap();
    assert_eq!(snap0.rev, 0);
    let delta = w.models.refresh(&tab()).await.unwrap();
    assert_eq!((delta.base_rev, delta.rev), (0, 1));
    assert_eq!(rx.recv().await.unwrap(), delta);
    let snap = w.models.snapshot(&tab()).unwrap();
    // The base query hides done items; `map` added `loud`; the rule tagged the pricey one.
    let ids: Vec<_> = snap.rows.iter().map(|r| r.id.0.as_str()).collect();
    assert_eq!(ids, ["1", "2"]);
    assert_eq!(snap.total, 2);
    assert_eq!(snap.rows[1].cells["loud"], Value::Bool(true));
    assert_eq!(snap.rows[1].tag.as_ref().unwrap().label, "Pricey");
    assert_eq!(snap.rows[1].prompt.as_deref(), Some("cut it"));
    assert!(snap.rows[0].tag.is_none());
    assert_eq!(snap.rule_counts["pricey"], 1);
    assert_eq!(snap.error, None);
    // `summary` saw the shown rows (done items are filtered out).
    assert_eq!(snap.extras, json!({"shown": 2, "cost": 33}));
    // Applying the delta to the old snapshot gives the new one.
    let mut replay = snap0;
    replay.apply(&delta).unwrap();
    assert_eq!(replay, snap);
}

#[tokio::test]
async fn sources_cannot_mutate() {
    let w = world(None);
    w.models.refresh(&TabId("sneaky".into())).await.unwrap();
    assert!(
        w.store.log.lock().unwrap().is_empty(),
        "a source ran a destructive call"
    );
    assert_eq!(w.store.items.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn write_actions_run_at_once_and_refresh() {
    let w = world(None);
    w.models.refresh(&tab()).await.unwrap();
    let r = w.models.action(req("touch", &["1", "2"])).await;
    assert_eq!(r.id, RequestId(7));
    assert_eq!(r.outcome, ActionOutcome::Done { result: json!(2) });
    assert_eq!(*w.store.log.lock().unwrap(), ["touch [1, 2]"]);
    assert_eq!(
        w.models.snapshot(&tab()).unwrap().rev,
        2,
        "the action refreshed the tab"
    );
}

#[tokio::test]
async fn dry_run_previews_and_changes_nothing() {
    let w = world(None);
    w.models.refresh(&tab()).await.unwrap();
    let mut r = req("delete", &["2"]);
    r.dry_run = true;
    let ActionOutcome::Preview { preview } = w.models.action(r).await.outcome else {
        panic!()
    };
    assert_eq!(preview["effects"][0]["primitive"], "t.delete");
    assert_eq!(preview["effects"][0]["effect"], "destructive");
    assert_eq!(
        preview["effects"][0]["preview"],
        json!({"would_delete": [2]})
    );
    assert!(w.store.log.lock().unwrap().is_empty());
}

#[tokio::test]
async fn destructive_actions_need_a_one_shot_confirmation() {
    let w = world(None);
    w.models.refresh(&tab()).await.unwrap();
    let ActionOutcome::NeedsConfirmation { preview, token } =
        w.models.action(req("delete", &["2"])).await.outcome
    else {
        panic!()
    };
    assert_eq!(
        preview["effects"][0]["preview"],
        json!({"would_delete": [2]})
    );
    assert!(
        w.store.log.lock().unwrap().is_empty(),
        "nothing ran before confirming"
    );
    let c = Confirm {
        id: RequestId(8),
        token: token.clone(),
    };
    let done = w.models.confirm(c.clone()).await;
    assert_eq!(done.id, RequestId(8));
    assert_eq!(done.outcome, ActionOutcome::Done { result: json!(1) });
    assert_eq!(*w.store.log.lock().unwrap(), ["delete [2]"]);
    let ids: Vec<_> = w
        .models
        .snapshot(&tab())
        .unwrap()
        .rows
        .into_iter()
        .map(|r| r.id.0)
        .collect();
    assert_eq!(ids, ["1"]);
    // Used up.
    let ActionOutcome::Failed { error } = w.models.confirm(c).await.outcome else {
        panic!()
    };
    assert_eq!(error.kind, ErrKind::NotFound);
    assert_eq!(w.store.log.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn confirmation_is_refused_when_rows_changed() {
    let w = world(None);
    w.models.refresh(&tab()).await.unwrap();
    let ActionOutcome::NeedsConfirmation { token, .. } =
        w.models.action(req("delete", &["2"])).await.outcome
    else {
        panic!()
    };
    w.store.items.lock().unwrap()[1].title = "Renamed".into();
    w.models.refresh(&tab()).await.unwrap();
    let ActionOutcome::Failed { error } = w
        .models
        .confirm(Confirm {
            id: RequestId(1),
            token,
        })
        .await
        .outcome
    else {
        panic!()
    };
    assert_eq!(error.kind, ErrKind::Conflict);
    assert!(w.store.log.lock().unwrap().is_empty());
}

/// The packages may load again between the question and the answer.
#[tokio::test]
async fn a_confirmation_outlives_a_reload() {
    let w = world(None);
    w.models.refresh(&tab()).await.unwrap();
    let demo = demo(&w.store);
    let load = |decls| {
        let now = "2026-03-01T00:00:00Z".parse().unwrap();
        Models::load(decls, None, demo.journal.clone(), now)
    };
    let ask = || async {
        match w.models.action(req("delete", &["2"])).await.outcome {
            ActionOutcome::NeedsConfirmation { token, .. } => Confirm {
                id: RequestId(8),
                token,
            },
            other => panic!("{other:?}"),
        }
    };
    let refused = |r: vett_protocol::ActionResponse| match r.outcome {
        ActionOutcome::Failed { error } => error.kind,
        other => panic!("{other:?}"),
    };

    // The action now does something else than what was shown, or is another package's.
    let changed = |package: &str, code: Arc<dyn TabCode>| {
        let decl = TabDecl {
            name: "items".into(),
            package: package.into(),
            spec: decls(&demo)[1].spec.clone(),
            code,
        };
        load(vec![decl]).continuing(&w.models)
    };
    let c = ask().await;
    let other = changed("demo", Arc::new(Sneaky(demo.clone())));
    assert_eq!(refused(other.confirm(c).await), ErrKind::Conflict);
    let c = ask().await;
    let other = changed("other", Arc::new(Items(demo.clone())));
    assert_eq!(refused(other.confirm(c).await), ErrKind::Conflict);
    assert!(w.store.log.lock().unwrap().is_empty(), "nothing ran");

    let early = ask().await;
    let next = load(decls(&demo)).continuing(&w.models);
    // Asked of the old packages while the new ones took over.
    let late = ask().await;
    let done = next.confirm(early.clone()).await.outcome;
    assert_eq!(done, ActionOutcome::Done { result: json!(1) });
    assert_eq!(*w.store.log.lock().unwrap(), ["delete [2]"]);
    // Still only once, and the late one is known: its row is gone.
    assert_eq!(
        refused(next.confirm(early.clone()).await),
        ErrKind::NotFound
    );
    assert_eq!(refused(w.models.confirm(early).await), ErrKind::NotFound);
    assert_eq!(refused(next.confirm(late).await), ErrKind::Conflict);
}

#[tokio::test]
async fn confirmations_expire() {
    let w = world(Some(Duration::from_millis(1)));
    w.models.refresh(&tab()).await.unwrap();
    let ActionOutcome::NeedsConfirmation { token, .. } =
        w.models.action(req("delete", &["2"])).await.outcome
    else {
        panic!()
    };
    tokio::time::sleep(Duration::from_millis(5)).await;
    let ActionOutcome::Failed { error } = w
        .models
        .confirm(Confirm {
            id: RequestId(1),
            token,
        })
        .await
        .outcome
    else {
        panic!()
    };
    assert_eq!(error.kind, ErrKind::Conflict);
    assert!(error.message.contains("expired"));
    assert!(w.store.log.lock().unwrap().is_empty());
}

#[tokio::test]
async fn confirm_always_asks_even_without_effects() {
    let w = world(None);
    let mut r = req("careful", &[]);
    r.args = json!({"n": 21});
    let ActionOutcome::NeedsConfirmation { preview, token } = w.models.action(r).await.outcome
    else {
        panic!()
    };
    assert_eq!(preview["result"], 42);
    assert_eq!(preview["effects"], json!([]));
    let done = w
        .models
        .confirm(Confirm {
            id: RequestId(1),
            token,
        })
        .await;
    assert_eq!(done.outcome, ActionOutcome::Done { result: json!(42) });
}

#[tokio::test]
async fn bad_requests_fail_clearly() {
    let w = world(None);
    w.models.refresh(&tab()).await.unwrap();
    let fail = |o: ActionOutcome| match o {
        ActionOutcome::Failed { error } => error,
        other => panic!("{other:?}"),
    };
    let e = fail(w.models.action(req("delet", &["1"])).await.outcome);
    assert_eq!(e.kind, ErrKind::NotFound);
    assert!(
        e.message.contains("(did you mean `delete`?)"),
        "{}",
        e.message
    );
    let e = fail(w.models.action(req("delete", &["1", "2"])).await.outcome);
    assert_eq!(
        e.message,
        "this action takes exactly one row(s), 2 selected"
    );
    let e = fail(w.models.action(req("touch", &[])).await.outcome);
    assert!(e.message.contains("one or more"));
    let e = fail(w.models.action(req("delete", &["9"])).await.outcome);
    assert_eq!(e.message, "row `9` is not in tab `items`");
    let e = fail(w.models.action(req("boom", &[])).await.outcome);
    assert!(e.message.contains("nope"), "{}", e.message);
    let mut r = req("touch", &["1"]);
    r.tab = TabId("itemz".into());
    let e = fail(w.models.action(r).await.outcome);
    assert!(e.message.contains("did you mean `items`"), "{}", e.message);
    assert!(w.store.log.lock().unwrap().is_empty());
}

#[tokio::test]
async fn concurrent_refreshes_make_one_revision_each() {
    let w = Arc::new(world(None));
    let (_, mut rx) = w.models.subscribe(&tab()).unwrap();
    let hs: Vec<_> = (0..8)
        .map(|_| {
            let w = w.clone();
            tokio::spawn(async move { w.models.refresh(&tab()).await.unwrap() })
        })
        .collect();
    for h in hs {
        h.await.unwrap();
    }
    let mut revs = Vec::new();
    while let Ok(d) = rx.try_recv() {
        revs.push((d.base_rev, d.rev));
    }
    assert_eq!(revs, (0..8).map(|i| (i, i + 1)).collect::<Vec<_>>());
}

#[tokio::test]
async fn a_second_package_cannot_take_a_tab_id() {
    let demo = demo(&Arc::new(Store::default()));
    let decl = |package: &str| TabDecl {
        name: "items".into(),
        package: package.into(),
        spec: json!({ "title": "Items" }),
        code: Arc::new(Sneaky(demo.clone())),
    };
    let models = Models::load(
        vec![decl("first"), decl("second")],
        None,
        demo.journal.clone(),
        "2026-03-01T00:00:00Z".parse().unwrap(),
    );
    assert_eq!(models.tab(&tab()).unwrap().package, "first");
    let d = &models.diagnostics()[0];
    assert_eq!(d.package.as_deref(), Some("second"));
    assert!(d.message.contains("already provided"), "{}", d.message);
}

#[tokio::test]
async fn rows_outlive_a_reload_until_the_source_runs_again() {
    let w = world(None);
    w.models.refresh(&tab()).await.unwrap();
    let before = w.models.snapshot(&tab()).unwrap();
    assert_ne!(before.rows, []);

    let same = world(None).models.continuing(&w.models);
    assert_eq!(same.snapshot(&tab()).unwrap(), before);
    // The next refresh is a change to what clients have.
    let delta = same.refresh(&tab()).await.unwrap();
    assert_eq!((delta.base_rev, delta.rev), (before.rev, before.rev + 1));

    // Declared by another package, or with other columns, it is another tab.
    let demo = demo(&w.store);
    for (package, spec) in [
        ("other", decls(&demo)[1].spec.clone()),
        ("p", json!({ "title": "Items" })),
    ] {
        let package = match package {
            "p" => w.models.tab(&tab()).unwrap().package.clone(),
            other => other.to_owned(),
        };
        let decl = TabDecl {
            name: "items".into(),
            package,
            spec,
            code: Arc::new(Sneaky(demo.clone())),
        };
        let now = "2026-03-01T00:00:00Z".parse().unwrap();
        let next = Models::load(vec![decl], None, demo.journal.clone(), now);
        let next = next.continuing(&w.models);
        assert_eq!(next.snapshot(&tab()).unwrap().rev, 0);
    }
}
