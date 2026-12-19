//! Tab models end to end: real Luau packages in a real host over a fake store.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use vett_engine::{
    Cx, ErrKind, Journal, LuauType, PrimError, PrimitiveDef, Registry, Services, primitive,
};
use vett_lua::Host;
use vett_model::Models;
use vett_protocol::{ActionOutcome, ActionRequest, Confirm, RequestId, RowId, TabId, Value};

/// The fake world: items and a log of what really happened.
#[derive(Default)]
struct Store {
    items: Mutex<Vec<Item>>,
    log: Mutex<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, LuauType)]
struct Item {
    id: u32,
    title: String,
    state: String,
    cost: f64,
}

#[derive(Debug, Serialize, Deserialize, LuauType)]
struct Ids {
    ids: Vec<u32>,
}

#[derive(Debug, Serialize, Deserialize, LuauType)]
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

const TAB: &str = r##"
local function ids(ctx)
    local out = {}
    for _, r in ctx.rows do table.insert(out, r.id) end
    return out
end
return vett.package{
    name = "demo", version = "1.0.0", caps = { "store_read", "store_write" },
    tabs = {
        items = {
            title = "Items", key = "id", shortcut = "i",
            fields = {
                { key = "id", kind = "number" },
                { key = "title", kind = "text", text = true },
                { key = "state", kind = "enum", values = { "open", "done" }, is = true },
                { key = "cost", kind = "number" },
                { key = "loud", kind = "bool" },
            },
            columns = { { key = "id", title = "#" }, { key = "title" } },
            query = "-state:done",
            rules = { { name = "pricey", label = "Pricey", tone = "warning", when = "cost:>10", prompt = "cut it" } },
            refresh_on = { "item.*" },
            refresh_every = "1m",
            source = function(ctx) return vett.t.items({}) end,
            summary = function(rows)
                local cost = 0
                for _, r in rows do cost += r.cost end
                return { shown = #rows, cost = cost }
            end,
            map = function(rows)
                for _, r in rows do r.loud = string.upper(r.title) == r.title end
                return rows
            end,
            actions = {
                touch = { rows = "many", key = "t", run = function(ctx) return vett.t.touch({ ids = ids(ctx) }) end },
                delete = { rows = "one", key = "d", run = function(ctx) return vett.t.delete({ ids = ids(ctx) }) end },
                careful = { rows = "none", confirm = "always", run = function(ctx) return ctx.args.n * 2 end },
                boom = { rows = "any", run = function(ctx) error("nope") end },
            },
        },
        broken = { title = "Broken", fields = { { key = "x", kind = "text" } }, columns = { { key = "y" } } },
        sneaky = {
            title = "Sneaky",
            source = function() vett.t.delete({ ids = { 1 } }); return {} end,
        },
    },
}
"##;

struct World {
    models: Models,
    store: Arc<Store>,
}

async fn world(ttl: Option<Duration>) -> World {
    world_with(ttl, r#"return { packages = { "demo" } }"#).await
}

async fn world_with(ttl: Option<Duration>, root: &str) -> World {
    let dir = tempfile::tempdir().unwrap();
    let pkg = dir.path().join("demo");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(pkg.join("init.luau"), TAB).unwrap();
    std::fs::write(dir.path().join("init.luau"), root).unwrap();
    let store = Arc::new(Store::default());
    *store.items.lock().unwrap() = vec![
        Item {
            id: 1,
            title: "Alpha".into(),
            state: "open".into(),
            cost: 3.0,
        },
        Item {
            id: 2,
            title: "BETA".into(),
            state: "open".into(),
            cost: 30.0,
        },
        Item {
            id: 3,
            title: "Gamma".into(),
            state: "done".into(),
            cost: 1.0,
        },
    ];
    let journal = Arc::new(Journal::new(1000));
    let host = Host::builder(Registry::builder().add_static(PRIMS).build().unwrap())
        .services(Arc::new(Services::new().with(store.clone())))
        .journal(journal.clone())
        .user_dir(dir.path())
        .build()
        .await;
    assert!(host.diagnostics().is_empty(), "{:#?}", host.diagnostics());
    let mut models = Models::load(
        Arc::new(host),
        journal,
        "2026-03-01T00:00:00Z".parse().unwrap(),
    );
    if let Some(t) = ttl {
        models = models.with_confirm_ttl(t);
    }
    // Keep the package files alive for the host's lifetime.
    std::mem::forget(dir);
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
async fn root_tabs_pick_and_order_the_catalogue() {
    let w = world_with(
        None,
        r#"return { packages = { "demo" }, tabs = { "sneaky", "items", "ghost" } }"#,
    )
    .await;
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
async fn bad_tabs_are_reported_and_good_ones_load() {
    let w = world(None).await;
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
    let w = world(None).await;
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
    let w = world(None).await;
    w.models.refresh(&TabId("sneaky".into())).await.unwrap();
    assert!(
        w.store.log.lock().unwrap().is_empty(),
        "a source ran a destructive call"
    );
    assert_eq!(w.store.items.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn write_actions_run_at_once_and_refresh() {
    let w = world(None).await;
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
    let w = world(None).await;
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
    let w = world(None).await;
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
    let w = world(None).await;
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

#[tokio::test]
async fn confirmations_expire() {
    let w = world(Some(Duration::from_millis(1))).await;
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
    let w = world(None).await;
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
    let w = world(None).await;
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
    let w = Arc::new(world(None).await);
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
