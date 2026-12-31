use std::path::PathBuf;

use vett_core::error::{PortError, PortErrorKind};
use vett_core::ports::{Forge, ReviewAgent};
use vett_core::review::{Effort, PostReview, ReviewDraft, ReviewOutcome, ReviewSpec, Verdict};
use vett_testkit::builders::{review_request, slug};
use vett_testkit::fakes::{FakeForge, FakeReviewAgent};

fn spec(url: &str) -> ReviewSpec {
    ReviewSpec {
        agent: "claude".into(),
        model: None,
        max_comments: 30,
        cwd: PathBuf::from("/wt"),
        input: PathBuf::from("/input"),
        base_rev: "refs/vett/base/main".into(),
        head_rev: "abc".into(),
        pr_title: "t".into(),
        pr_url: url.into(),
        effort: Effort::Low,
        log: PathBuf::from("/l"),
        guide: None,
        persona: None,
        context: Vec::new(),
        agents: 1,
    }
}

#[tokio::test]
async fn fake_review_agent_is_driven_by_the_test() {
    let agent = FakeReviewAgent::default();
    let a = agent.start(&spec("u/1")).await.unwrap();
    let b = agent.start(&spec("u/2")).await.unwrap();
    assert_eq!(agent.running(), vec!["u/1", "u/2"]);
    let draft = ReviewDraft {
        verdict: Verdict::Approve,
        summary: "ok".into(),
        comments: Vec::new(),
    };
    agent.finish("u/1", ReviewOutcome::Drafted(draft.clone()));
    assert_eq!(a.done.await, ReviewOutcome::Drafted(draft));
    (b.cancel)();
    assert_eq!(b.done.await, ReviewOutcome::Cancelled);

    agent.fail_next_start(PortError::internal("no claude"));
    assert!(agent.start(&spec("u/3")).await.is_err());
    assert_eq!(agent.started().len(), 2, "a failed start is not recorded");
}

#[tokio::test]
async fn fake_forge_serves_review_requests_and_records_posts() {
    let forge = FakeForge::with_user("me");
    let widget = slug("acme/widget");
    forge.add_review_request(review_request("acme/widget", 7, "2026-11-26T10:00:00Z"));
    forge.add_review_request(review_request("acme/gadget", 8, "2026-11-26T10:00:00Z"));
    let requests = forge.review_requests(&widget).await.unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(forge.pr_head(&widget, 7).await.unwrap(), "head-7");
    forge.set_pr_head("acme/widget", 7, "moved");
    assert_eq!(forge.pr_head(&widget, 7).await.unwrap(), "moved");
    assert_eq!(
        forge.pr_head(&widget, 9).await.unwrap_err().kind,
        PortErrorKind::NotFound
    );

    let review = PostReview {
        commit_id: "head-7".into(),
        event: Verdict::Comment,
        body: "hi".into(),
        comments: Vec::new(),
    };
    forge.fail_next_post(PortError::internal("boom"));
    assert!(forge.post_review(&widget, 7, &review).await.is_err());
    let url = forge.post_review(&widget, 7, &review).await.unwrap();
    assert!(url.starts_with("https://github.com/acme/widget/pull/7"));
    assert_eq!(forge.posted(), vec![(widget, 7, review)]);
}
