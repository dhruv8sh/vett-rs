//! Golden tests: the text renderings of the issue graph and plan are stable. Run with
//! `UPDATE_GOLDEN=1` to rewrite the files after an intended change.

use std::path::PathBuf;

use vett_api::{
    BoardStatusDto, GraphNodeDto, HandoffDto, IssueGraphDto, IssueGraphParams, IssuePlanDto,
    ItemStateDto, LaneDto, NodeStatusDto, PlanItemDto, graph_dot, graph_mermaid, graph_tree,
    plan_dot, plan_mermaid, plan_tree,
};

fn golden(name: &str, actual: &str) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("missing {}; run with UPDATE_GOLDEN=1", path.display()));
    assert_eq!(
        actual, expected,
        "{name} changed; run with UPDATE_GOLDEN=1 if intended"
    );
}

fn node(n: u64, title: &str, status: NodeStatusDto) -> GraphNodeDto {
    GraphNodeDto {
        key: format!("acme/widget#{n}"),
        repo: "acme/widget".into(),
        number: n,
        title: title.into(),
        state: if status == NodeStatusDto::Done {
            ItemStateDto::Closed
        } else {
            ItemStateDto::Open
        },
        status,
        url: format!("https://github.com/acme/widget/issues/{n}"),
        author: "ann".into(),
        assignees: Vec::new(),
        labels: Vec::new(),
        milestone: Some("v1".into()),
        board_status: None,
        parent: None,
        blocked_by: Vec::new(),
        closing_prs: Vec::new(),
        size: 1,
        context: false,
    }
}

/// Epic #1 with sub-issues #2 and #3; #3 blocked by #2; #4 blocked by closed #5 and open
/// context #6 (another milestone); a title with quotes and `<html>`.
fn graph() -> IssueGraphDto {
    let k = |n: u64| format!("acme/widget#{n}");
    IssueGraphDto {
        nodes: vec![
            node(1, "Epic: \"parser\" <rewrite>", NodeStatusDto::Epic),
            GraphNodeDto {
                parent: Some(k(1)),
                board_status: Some(BoardStatusDto {
                    project: "Board".into(),
                    name: "In Progress".into(),
                    color: "YELLOW".into(),
                }),
                ..node(2, "Lexer", NodeStatusDto::InProgress)
            },
            GraphNodeDto {
                parent: Some(k(1)),
                blocked_by: vec![k(2)],
                ..node(3, "Grammar", NodeStatusDto::Blocked)
            },
            GraphNodeDto {
                blocked_by: vec![k(5), k(6)],
                ..node(
                    4,
                    "Docs for a very long title that goes on and on past the limit",
                    NodeStatusDto::Blocked,
                )
            },
            node(5, "Old fix", NodeStatusDto::Done),
            GraphNodeDto {
                context: true,
                milestone: Some("v2".into()),
                ..node(6, "Site", NodeStatusDto::Ready)
            },
        ],
        ready: vec![k(6)],
        blocked: Vec::new(),
        critical_paths: Vec::new(),
        cycles: Vec::new(),
        warnings: Vec::new(),
    }
}

fn plan() -> IssuePlanDto {
    let k = |n: u64| format!("acme/widget#{n}");
    let item = |n: u64, wave, lane, blocked_by: Vec<String>| PlanItemDto {
        key: k(n),
        title: format!("Issue {n}"),
        url: format!("https://github.com/acme/widget/issues/{n}"),
        status: if blocked_by.is_empty() {
            NodeStatusDto::Ready
        } else {
            NodeStatusDto::Blocked
        },
        wave,
        lane,
        size: 1,
        pinned: false,
        kept: false,
        blocked_by,
        waiting_on: Vec::new(),
    };
    IssuePlanDto {
        lanes: vec![
            LaneDto {
                name: "alice".into(),
                load: 2,
            },
            LaneDto {
                name: "lane 2".into(),
                load: 2,
            },
        ],
        waves: 2,
        items: vec![
            item(1, 0, 0, vec![]),
            item(2, 1, 0, vec![k(1)]),
            item(3, 0, 1, vec![]),
            PlanItemDto {
                waiting_on: vec![k(9)],
                ..item(4, 1, 1, vec![k(1)])
            },
        ],
        handoffs: vec![HandoffDto {
            from: k(1),
            to: k(4),
            from_lane: 0,
            to_lane: 1,
        }],
        cycles: Vec::new(),
        warnings: Vec::new(),
    }
}

#[test]
fn graph_tree_is_stable() {
    golden("graph.tree.txt", &graph_tree(&graph()));
}

#[test]
fn graph_dot_is_stable() {
    golden("graph.dot", &graph_dot(&graph()));
}

#[test]
fn graph_mermaid_is_stable() {
    golden("graph.mmd", &graph_mermaid(&graph()));
}

#[test]
fn plan_renderings_are_stable() {
    golden("plan.tree.txt", &plan_tree(&plan()));
    golden("plan.dot", &plan_dot(&plan()));
    golden("plan.mmd", &plan_mermaid(&plan()));
}

#[test]
fn keys_from_several_repositories_stay_long() {
    let mut g = graph();
    g.nodes[5].key = "acme/site#6".into();
    g.nodes[5].repo = "acme/site".into();
    g.nodes[3].blocked_by[1] = "acme/site#6".into();
    let tree = graph_tree(&g);
    assert!(tree.starts_with("acme/site\n"), "{tree}");
    assert!(tree.contains("acme/widget#4"), "{tree}");
    assert!(graph_mermaid(&g).contains("i_acme_site_6 --> i_acme_widget_4"));
}

#[test]
fn graph_params_round_trip_as_a_query() {
    let p = IssueGraphParams {
        milestone: Some("v1".into()),
        labels: Some("bug,ui".into()),
        root: Some("acme/widget#4".into()),
        refresh: true,
        ..IssueGraphParams::default()
    };
    let q = serde_urlencoded::to_string(&p).unwrap();
    assert_eq!(
        serde_urlencoded::from_str::<IssueGraphParams>(&q).unwrap(),
        p
    );
    assert_eq!(
        serde_urlencoded::to_string(IssueGraphParams::default()).unwrap(),
        "scope=all"
    );
}
