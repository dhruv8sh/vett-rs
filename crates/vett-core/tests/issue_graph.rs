use std::collections::BTreeSet;

use vett_core::forge::{BoardStatus, ItemState};
use vett_core::issue_graph::{
    Devs, GraphFilter, GraphIssue, IssueGraph, IssueKey, NodeStatus, Plan, StateSel,
    size_from_labels,
};
use vett_core::project::RepoSlug;

fn key(n: u64) -> IssueKey {
    IssueKey::new(RepoSlug::new("o", "r"), n)
}

fn issue(n: u64) -> GraphIssue {
    GraphIssue {
        author: "ann".into(),
        stub: false,
        ..GraphIssue::stub(
            key(n),
            format!("Issue {n}"),
            ItemState::Open,
            format!("https://github.com/o/r/issues/{n}"),
        )
    }
}

fn blocked(n: u64, by: &[u64]) -> GraphIssue {
    GraphIssue {
        blocked_by: by.iter().map(|b| key(*b)).collect(),
        ..issue(n)
    }
}

fn closed(mut i: GraphIssue) -> GraphIssue {
    i.state = ItemState::Closed;
    i
}

fn keys(ns: &[u64]) -> Vec<IssueKey> {
    ns.iter().map(|n| key(*n)).collect()
}

fn set(ns: &[u64]) -> BTreeSet<IssueKey> {
    ns.iter().map(|n| key(*n)).collect()
}

/// 1 ← 2 ← 3 (3 blocked by 2, blocked by 1); 4 independent; 5 blocked by closed 6;
/// 7 is an epic with sub-issues 8 (open) and 9 (closed); 10 closed and blocks nothing.
fn fixture() -> IssueGraph {
    IssueGraph::new([
        issue(1),
        blocked(2, &[1]),
        blocked(3, &[2]),
        issue(4),
        blocked(5, &[6]),
        closed(issue(6)),
        issue(7),
        GraphIssue {
            parent: Some(key(7)),
            ..issue(8)
        },
        GraphIssue {
            parent: Some(key(7)),
            ..closed(issue(9))
        },
        closed(issue(10)),
    ])
}

#[test]
fn ready_and_blocked() {
    let report = fixture().report(&GraphFilter::default());
    assert_eq!(report.ready, keys(&[1, 4, 5, 8]));
    let blocked: Vec<(IssueKey, Vec<IssueKey>)> =
        report.blocked.into_iter().map(|b| (b.key, b.by)).collect();
    assert_eq!(blocked, vec![(key(2), keys(&[1])), (key(3), keys(&[2]))]);
    assert_eq!(report.cycles, Vec::<Vec<IssueKey>>::new());
}

#[test]
fn default_state_hides_closed_issues_that_block_nothing_open() {
    let g = fixture();
    // 6 is closed but blocks open 5; 9 and 10 block nothing.
    assert_eq!(
        g.select(&GraphFilter::default()),
        set(&[1, 2, 3, 4, 5, 6, 7, 8])
    );
    let only = |state| GraphFilter {
        state: Some(state),
        ..GraphFilter::default()
    };
    assert_eq!(g.select(&only(StateSel::Closed)), set(&[6, 9, 10]));
    assert_eq!(g.select(&only(StateSel::Open)), set(&[1, 2, 3, 4, 5, 7, 8]));
    assert_eq!(g.select(&only(StateSel::All)).len(), 10);
}

#[test]
fn statuses() {
    let mut g = fixture();
    assert_eq!(g.status(&key(1)), NodeStatus::Ready);
    assert_eq!(g.status(&key(2)), NodeStatus::Blocked);
    assert_eq!(g.status(&key(6)), NodeStatus::Done);
    assert_eq!(g.status(&key(7)), NodeStatus::Epic);
    g = IssueGraph::new([GraphIssue {
        board_status: Some(BoardStatus {
            project: "Board".into(),
            name: "In Progress".into(),
            color: String::new(),
        }),
        ..issue(1)
    }]);
    assert_eq!(g.status(&key(1)), NodeStatus::InProgress);
}

#[test]
fn root_takes_the_sub_tree_and_everything_that_blocks_or_depends_on_it() {
    // 20 epic → 21, 22 (sub-issues); 22 blocked by 23, 23 blocked by 24; 25 blocked by 21;
    // 26 unrelated.
    let g = IssueGraph::new([
        issue(20),
        GraphIssue {
            parent: Some(key(20)),
            ..issue(21)
        },
        GraphIssue {
            parent: Some(key(20)),
            ..blocked(22, &[23])
        },
        blocked(23, &[24]),
        issue(24),
        blocked(25, &[21]),
        issue(26),
    ]);
    let filter = GraphFilter {
        root: Some(key(20)),
        ..GraphFilter::default()
    };
    assert_eq!(g.select(&filter), set(&[20, 21, 22, 23, 24, 25]));
    let leaf = GraphFilter {
        root: Some(key(23)),
        ..GraphFilter::default()
    };
    assert_eq!(g.select(&leaf), set(&[22, 23, 24]));
}

#[test]
fn attribute_filters_combine() {
    let g = IssueGraph::new([
        GraphIssue {
            milestone: Some("v1".into()),
            labels: vec!["bug".into(), "ui".into()],
            assignees: vec!["bob".into()],
            ..issue(1)
        },
        GraphIssue {
            milestone: Some("v1".into()),
            labels: vec!["bug".into()],
            title: "Fix the parser".into(),
            ..issue(2)
        },
        GraphIssue {
            milestone: Some("v2".into()),
            author: "zed".into(),
            ..issue(3)
        },
    ]);
    let f = |f: GraphFilter| g.select(&f);
    let milestone = GraphFilter {
        milestone: Some("V1".into()),
        ..GraphFilter::default()
    };
    assert_eq!(f(milestone.clone()), set(&[1, 2]));
    assert_eq!(
        f(GraphFilter {
            labels: vec!["bug".into(), "ui".into()],
            ..milestone.clone()
        }),
        set(&[1])
    );
    assert_eq!(
        f(GraphFilter {
            assignee: Some("BOB".into()),
            ..GraphFilter::default()
        }),
        set(&[1])
    );
    assert_eq!(
        f(GraphFilter {
            author: Some("zed".into()),
            ..GraphFilter::default()
        }),
        set(&[3])
    );
    assert_eq!(
        f(GraphFilter {
            query: Some("parser".into()),
            ..GraphFilter::default()
        }),
        set(&[2])
    );
    assert_eq!(
        f(GraphFilter {
            query: Some("#3".into()),
            ..GraphFilter::default()
        }),
        set(&[3])
    );
}

#[test]
fn context_nodes_are_open_blockers_outside_the_filter() {
    let g = IssueGraph::new([
        GraphIssue {
            milestone: Some("v1".into()),
            ..blocked(1, &[2])
        },
        issue(2),
    ]);
    let report = g.report(&GraphFilter {
        milestone: Some("v1".into()),
        ..GraphFilter::default()
    });
    let nodes: Vec<(u64, bool)> = report
        .nodes
        .iter()
        .map(|n| (n.issue.key.number, n.context))
        .collect();
    assert_eq!(nodes, vec![(1, false), (2, true)]);
    assert_eq!(report.ready, Vec::<IssueKey>::new());
}

#[test]
fn cycles_are_reported() {
    let g = IssueGraph::new([
        blocked(1, &[3]),
        blocked(2, &[1]),
        blocked(3, &[2]),
        blocked(4, &[4]),
        blocked(5, &[1]),
    ]);
    assert_eq!(g.cycles(), vec![keys(&[1, 2, 3]), keys(&[4])]);
    let report = g.report(&GraphFilter::default());
    assert_eq!(report.cycles.len(), 2);
    assert_eq!(report.critical_paths.len(), 0);
}

#[test]
fn critical_path_is_the_longest_chain_per_milestone() {
    let m = |i: GraphIssue, ms: &str| GraphIssue {
        milestone: Some(ms.into()),
        ..i
    };
    // v1: 1 → 2 → 4 and 1 → 3 → 4 → 5, plus 6 → 5; the longest is 1 → 2 → 4 → 5.
    // v2: 10 → 11.
    let g = IssueGraph::new([
        m(issue(1), "v1"),
        m(blocked(2, &[1]), "v1"),
        m(blocked(3, &[1]), "v1"),
        m(blocked(4, &[2, 3]), "v1"),
        m(blocked(5, &[4, 6]), "v1"),
        m(issue(6), "v1"),
        m(issue(10), "v2"),
        m(blocked(11, &[10]), "v2"),
    ]);
    let report = g.report(&GraphFilter::default());
    let paths: Vec<(Option<String>, Vec<IssueKey>)> = report
        .critical_paths
        .into_iter()
        .map(|c| (c.milestone, c.path))
        .collect();
    assert_eq!(
        paths,
        vec![
            (Some("v1".into()), keys(&[1, 2, 4, 5])),
            (Some("v2".into()), keys(&[10, 11])),
        ]
    );
}

#[test]
fn sizes_come_from_labels() {
    let s = |l: &[&str]| size_from_labels(&l.iter().map(ToString::to_string).collect::<Vec<_>>());
    assert_eq!(s(&[]), 1);
    assert_eq!(s(&["bug", "size:3"]), 3);
    assert_eq!(s(&["Size: L"]), 3);
    assert_eq!(s(&["estimate:5"]), 5);
    assert_eq!(s(&["size:0"]), 1);
    assert_eq!(s(&["size/XL"]), 5);
}

fn check_waves(g: &IssueGraph, plan: &Plan) {
    for item in &plan.items {
        for b in &g.get(&item.key).unwrap().blocked_by {
            if let Some(bi) = plan.items.iter().find(|i| i.key == *b) {
                assert!(
                    bi.wave < item.wave,
                    "{} is not after its blocker {}",
                    item.key,
                    b
                );
            }
        }
    }
}

fn spread(plan: &Plan) -> u32 {
    let loads: Vec<u32> = plan.lanes.iter().map(|l| l.load).collect();
    loads.iter().max().unwrap() - loads.iter().min().unwrap()
}

#[test]
fn plan_waves_follow_blockers_and_epics_are_left_out() {
    let g = fixture();
    let plan = g.plan(&GraphFilter::default(), &Devs::Count(2));
    check_waves(&g, &plan);
    let planned: BTreeSet<IssueKey> = plan.items.iter().map(|i| i.key.clone()).collect();
    assert_eq!(planned, set(&[1, 2, 3, 4, 5, 8]));
    assert_eq!(plan.waves, 3);
    let wave = |n| plan.items.iter().find(|i| i.key == key(n)).unwrap().wave;
    assert_eq!((wave(1), wave(2), wave(3), wave(4)), (0, 1, 2, 0));
}

#[test]
fn independent_chains_stay_whole_in_balanced_lanes() {
    // Three chains of two: 1 → 2, 3 → 4, 5 → 6, for three developers.
    let g = IssueGraph::new([
        issue(1),
        blocked(2, &[1]),
        issue(3),
        blocked(4, &[3]),
        issue(5),
        blocked(6, &[5]),
    ]);
    let plan = g.plan(&GraphFilter::default(), &Devs::Count(3));
    check_waves(&g, &plan);
    assert_eq!(plan.handoffs.len(), 0, "{:?}", plan.handoffs);
    assert_eq!(spread(&plan), 0);
}

#[test]
fn a_chain_too_long_for_one_lane_is_split_and_lanes_balance() {
    // 1 → 2 → 3 → 4, plus 5 and 6, for two developers: 3 + 3.
    let g = IssueGraph::new([
        issue(1),
        blocked(2, &[1]),
        blocked(3, &[2]),
        blocked(4, &[3]),
        issue(5),
        issue(6),
    ]);
    let plan = g.plan(&GraphFilter::default(), &Devs::Count(2));
    check_waves(&g, &plan);
    assert!(spread(&plan) <= 1);
    assert_eq!(plan.handoffs.len(), 1);
}

#[test]
fn many_independent_issues_balance_within_one_unit() {
    let g = IssueGraph::new((1..=11).map(issue));
    for devs in 1..=5 {
        let plan = g.plan(&GraphFilter::default(), &Devs::Count(devs));
        assert!(spread(&plan) <= 1, "{devs} devs");
        assert_eq!(plan.items.len(), 11);
    }
}

#[test]
fn sized_issues_balance_within_one_size_unit() {
    let sized = |n, s: &str| GraphIssue {
        labels: vec![format!("size:{s}")],
        ..issue(n)
    };
    let g = IssueGraph::new([
        sized(1, "3"),
        sized(2, "3"),
        sized(3, "2"),
        sized(4, "2"),
        sized(5, "1"),
        sized(6, "1"),
    ]);
    let plan = g.plan(&GraphFilter::default(), &Devs::Count(2));
    assert!(spread(&plan) <= 1);
    assert_eq!(plan.lanes.iter().map(|l| l.load).sum::<u32>(), 12);
}

#[test]
fn existing_assignees_keep_their_issues() {
    let mine = |i: GraphIssue, who: &str| GraphIssue {
        assignees: vec![who.into()],
        ..i
    };
    let g = IssueGraph::new([
        mine(issue(1), "bob"),
        mine(issue(2), "bob"),
        mine(issue(3), "bob"),
        issue(4),
        blocked(5, &[1]),
    ]);
    let plan = g.plan(
        &GraphFilter::default(),
        &Devs::Named(vec!["alice".into(), "bob".into()]),
    );
    let lane = |n| plan.items.iter().find(|i| i.key == key(n)).unwrap();
    assert!(lane(1).pinned && lane(1).lane == 1);
    assert_eq!((lane(2).lane, lane(3).lane), (1, 1));
    assert_eq!(lane(4).lane, 0);
    assert_eq!(plan.lanes[0].name, "alice");

    let counted = g.plan(&GraphFilter::default(), &Devs::Count(2));
    assert_eq!(counted.lanes[0].name, "bob");
    assert_eq!(counted.lanes[1].name, "lane 2");
}

#[test]
fn cycles_are_left_out_of_the_plan() {
    let g = IssueGraph::new([blocked(1, &[2]), blocked(2, &[1]), issue(3)]);
    let plan = g.plan(&GraphFilter::default(), &Devs::Count(1));
    assert_eq!(plan.items.len(), 1);
    assert_eq!(plan.cycles, vec![keys(&[1, 2])]);
}

#[test]
fn stubs_give_way_to_full_issues_and_unknown_edges_are_dropped() {
    let stub = GraphIssue::stub(key(1), "Stub".into(), ItemState::Closed, String::new());
    let g = IssueGraph::new([stub.clone(), issue(1), stub, blocked(2, &[99])]);
    assert!(!g.get(&key(1)).unwrap().stub);
    assert_eq!(g.get(&key(2)).unwrap().blocked_by, Vec::<IssueKey>::new());
}

#[test]
fn replanning_keeps_previous_lanes_and_places_new_issues() {
    use std::collections::BTreeMap;
    let g = IssueGraph::new((1..=6).map(issue));
    let devs = Devs::Named(vec!["alice".into(), "bob".into()]);
    let first = g.plan(&GraphFilter::default(), &devs);
    let lane_name = |p: &Plan, n: u64| {
        let item = p.items.iter().find(|i| i.key == key(n)).unwrap();
        p.lanes[item.lane].name.clone()
    };
    // Swap the lanes of the first plan: the new plan keeps them as given.
    let keep: BTreeMap<IssueKey, String> = (1..=6)
        .map(|n| {
            let other = if lane_name(&first, n) == "alice" {
                "bob"
            } else {
                "alice"
            };
            (key(n), other.to_string())
        })
        .collect();
    let g2 = IssueGraph::new((1..=8).map(issue));
    let second = g2.plan_keeping(&GraphFilter::default(), &devs, &keep);
    for n in 1..=6 {
        assert_eq!(lane_name(&second, n), keep[&key(n)], "#{n} kept");
        assert!(second.items.iter().find(|i| i.key == key(n)).unwrap().kept);
    }
    assert!(spread(&second) <= 1);
    // Unbalanced: everything was alice's; rebalancing moves some, new ones go to bob.
    let all_alice: BTreeMap<IssueKey, String> =
        (1..=6).map(|n| (key(n), "alice".to_string())).collect();
    let third = g2.plan_keeping(&GraphFilter::default(), &devs, &all_alice);
    assert!(spread(&third) <= 1);
    let kept = third.items.iter().filter(|i| i.kept).count();
    assert_eq!(kept, 4, "only what balance needs moves");
}
