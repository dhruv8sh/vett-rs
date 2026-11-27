use std::path::{Path, PathBuf};
use vett_core::project::RepoSlug;

use vett_core::error::{PortError, PortErrorKind};
use vett_core::ports::Vcs;
use vett_testkit::fakes::FakeVcs;

#[tokio::test]
async fn fake_vcs_tracks_branches_and_worktrees() {
    let vcs = FakeVcs::default();
    let root = Path::new("/src/widget");
    let wt = Path::new("/data/worktrees/widget/a");
    vcs.add_branch("/src/widget", "main");

    vcs.create_worktree(root, wt, "vett/a", "main")
        .await
        .unwrap();
    assert!(vcs.branch_exists(root, "vett/a").await.unwrap());
    assert_eq!(vcs.worktree_paths("/src/widget"), vec![PathBuf::from(wt)]);
    let listed = vcs.list_worktrees(root).await.unwrap();
    assert_eq!(listed[0].branch.as_deref(), Some("vett/a"));

    let again = vcs
        .create_worktree(root, wt, "vett/b", "main")
        .await
        .unwrap_err();
    assert_eq!(again.kind, PortErrorKind::Conflict);
    let taken = vcs
        .create_worktree(root, Path::new("/x"), "vett/a", "main")
        .await
        .unwrap_err();
    assert_eq!(taken.kind, PortErrorKind::Conflict);
    let no_base = vcs
        .create_worktree(root, Path::new("/y"), "vett/y", "nope")
        .await
        .unwrap_err();
    assert_eq!(no_base.kind, PortErrorKind::NotFound);

    vcs.set_dirty("/data/worktrees/widget/a");
    let dirty = vcs.remove_worktree(root, wt, false).await.unwrap_err();
    assert_eq!(dirty.kind, PortErrorKind::Conflict);
    vcs.remove_worktree(root, wt, true).await.unwrap();
    assert_eq!(vcs.worktree_paths("/src/widget"), Vec::<PathBuf>::new());
    vcs.delete_branch(root, "vett/a").await.unwrap();
    assert_eq!(vcs.branches("/src/widget"), vec!["main".to_string()]);

    vcs.fail_next_create(PortError::internal("disk full"));
    let err = vcs
        .create_worktree(root, Path::new("/z"), "vett/z", "main")
        .await
        .unwrap_err();
    assert_eq!(err.message, "disk full");
    vcs.create_worktree(root, Path::new("/z"), "vett/z", "main")
        .await
        .expect("the failure is one-shot");
}

#[tokio::test]
async fn fake_vcs_fetches_prs_and_adds_detached_worktrees() {
    let vcs = FakeVcs::default();
    let root = Path::new("/src/widget");
    let wt = Path::new("/data/reviews/1/wt");
    let id = vett_core::ids::ReviewId(uuid::Uuid::from_u128(1));
    assert_eq!(
        vcs.fetch_pr(root, &RepoSlug::new("acme", "widget"), id, 7, "main")
            .await
            .unwrap_err()
            .kind,
        PortErrorKind::NotFound
    );
    assert_eq!(
        vcs.fetch_pr(root, &RepoSlug::new("acme", "widget"), id, 7, "-x")
            .await
            .unwrap_err()
            .kind,
        PortErrorKind::Invalid
    );
    vcs.set_pr_head("/src/widget", 7, "abc123");
    let fetched = vcs
        .fetch_pr(root, &RepoSlug::new("acme", "widget"), id, 7, "main")
        .await
        .unwrap();
    assert_eq!(fetched.head, "abc123");
    assert_eq!(fetched.base, "base-of-abc123");
    assert_eq!(
        vcs.fetches().len(),
        2,
        "invalid bases are refused before fetching"
    );

    vcs.add_detached_worktree(root, wt, "abc123").await.unwrap();
    let entry = vcs.worktree("/src/widget", wt).unwrap();
    assert!(entry.detached);
    assert_eq!(entry.head, "abc123");
    assert_eq!(
        vcs.add_detached_worktree(root, wt, "abc123")
            .await
            .unwrap_err()
            .kind,
        PortErrorKind::Conflict
    );
    vcs.remove_worktree(root, wt, true).await.unwrap();
    assert_eq!(vcs.worktree_paths("/src/widget"), Vec::<PathBuf>::new());

    vcs.delete_refs(root, "refs/vett/review/x/").await.unwrap();
    assert!(vcs.delete_refs(root, "refs/heads/").await.is_err());
    vcs.remove_empty_dir(Path::new("/data/reviews/1"))
        .await
        .unwrap();
    assert_eq!(vcs.deleted_refs().len(), 1);
    assert_eq!(vcs.removed_dirs(), vec![PathBuf::from("/data/reviews/1")]);

    vcs.fail_next_detached(PortError::internal("disk full"));
    assert!(vcs.add_detached_worktree(root, wt, "abc123").await.is_err());
    assert_eq!(vcs.worktree_paths("/src/widget"), Vec::<PathBuf>::new());
}
