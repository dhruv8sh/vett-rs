use std::path::PathBuf;

use uuid::Uuid;
use vett_core::build::{
    Admission, BuildJob, BuildLimits, BuildOutcome, BuildPriority, BuildState, BuildTarget,
    LoadSnapshot, next_admission, queue_order, validate_artifact_path, validate_remote_name,
};
use vett_core::error::CoreError;
use vett_core::ids::BuildJobId;
use vett_testkit::builders::ts;

const GIB: u64 = 1024 * 1024 * 1024;

fn job(n: u128, priority: BuildPriority, queued: &str) -> BuildJob {
    BuildJob {
        id: BuildJobId(Uuid::from_u128(n)),
        project: None,
        task: None,
        command: format!("make {n}"),
        cwd: PathBuf::from("/src/widget"),
        priority,
        state: BuildState::Queued,
        requested_by: "octocat".into(),
        queued_at: ts(queued),
        started_at: None,
        finished_at: None,
        exit_code: None,
        reason: None,
        log: PathBuf::from(format!("/logs/{n}.log")),
        target: BuildTarget::Local,
        remote_source: None,
        fallback: None,
    }
}

fn idle_machine() -> LoadSnapshot {
    LoadSnapshot {
        cpus: 16,
        load1: 1.0,
        free_mem: 32 * GIB,
    }
}

fn limits(max: usize) -> BuildLimits {
    BuildLimits {
        max_concurrent: max,
        max_load_factor: 0.8,
        min_free_mem: 2 * GIB,
    }
}

#[test]
fn default_limits_scale_with_cpus() {
    assert_eq!(BuildLimits::for_cpus(4).max_concurrent, 1);
    assert_eq!(BuildLimits::for_cpus(16).max_concurrent, 2);
    assert_eq!(BuildLimits::for_cpus(64).max_concurrent, 8);
    assert_eq!(BuildLimits::for_cpus(0).max_concurrent, 1);
    let l = BuildLimits::for_cpus(8);
    assert!((l.max_load_factor - 0.8).abs() < f64::EPSILON);
    assert_eq!(l.min_free_mem, 2 * GIB);
}

#[test]
fn priority_then_fifo() {
    let mut jobs = vec![
        job(1, BuildPriority::Background, "2026-11-26T12:00:00Z"),
        job(2, BuildPriority::Workflow, "2026-11-26T12:00:02Z"),
        job(3, BuildPriority::Interactive, "2026-11-26T12:00:03Z"),
        job(4, BuildPriority::Workflow, "2026-11-26T12:00:01Z"),
    ];
    queue_order(&mut jobs);
    let order: Vec<u128> = jobs.iter().map(|j| j.id.0.as_u128()).collect();
    assert_eq!(order, vec![3, 4, 2, 1]);
}

#[test]
fn admits_the_head_of_the_queue() {
    let queued = vec![
        job(1, BuildPriority::Background, "2026-11-26T12:00:00Z"),
        job(2, BuildPriority::Interactive, "2026-11-26T12:00:05Z"),
    ];
    assert_eq!(
        next_admission(&queued, 0, &limits(1), &idle_machine()),
        Admission::Start(BuildJobId(Uuid::from_u128(2)))
    );
    assert_eq!(
        next_admission(&[], 0, &limits(1), &idle_machine()),
        Admission::Idle
    );
}

#[test]
fn full_slots_wait_with_a_reason() {
    let queued = vec![job(1, BuildPriority::Interactive, "2026-11-26T12:00:00Z")];
    let Admission::Wait(reason) = next_admission(&queued, 2, &limits(2), &idle_machine()) else {
        panic!("expected to wait")
    };
    assert_eq!(reason, "all 2 build slots are busy");
}

#[test]
fn load_guard_applies_only_while_something_runs() {
    let queued = vec![job(1, BuildPriority::Interactive, "2026-11-26T12:00:00Z")];
    let busy = LoadSnapshot {
        cpus: 10,
        load1: 9.5,
        free_mem: 32 * GIB,
    };
    let Admission::Wait(reason) = next_admission(&queued, 1, &limits(4), &busy) else {
        panic!("expected to wait")
    };
    assert_eq!(reason, "system load 9.5 is above 8.0 (0.8 x 10 CPUs)");
    assert!(matches!(
        next_admission(&queued, 0, &limits(4), &busy),
        Admission::Start(_)
    ));

    let low_mem = LoadSnapshot {
        cpus: 10,
        load1: 0.5,
        free_mem: GIB / 2,
    };
    let Admission::Wait(reason) = next_admission(&queued, 1, &limits(4), &low_mem) else {
        panic!("expected to wait")
    };
    assert_eq!(reason, "only 0.5 GiB of memory free, need 2.0 GiB");
    assert!(matches!(
        next_admission(&queued, 0, &limits(4), &low_mem),
        Admission::Start(_)
    ));
}

#[test]
fn names_round_trip() {
    for p in [
        BuildPriority::Interactive,
        BuildPriority::Workflow,
        BuildPriority::Background,
    ] {
        assert_eq!(BuildPriority::parse(p.as_str()), Some(p));
        assert_eq!(
            serde_json::to_string(&p).unwrap(),
            format!("\"{}\"", p.as_str())
        );
    }
    for s in [
        BuildState::Queued,
        BuildState::Running,
        BuildState::Succeeded,
        BuildState::Failed,
        BuildState::Cancelled,
    ] {
        assert_eq!(BuildState::parse(s.as_str()), Some(s));
        assert_eq!(
            s.is_finished(),
            !matches!(s, BuildState::Queued | BuildState::Running)
        );
    }
}

#[test]
fn transition_matrix() {
    use BuildState::{Cancelled, Failed, Queued, Running, Succeeded};
    let all = [Queued, Running, Succeeded, Failed, Cancelled];
    let allowed = [
        (Queued, Running),
        (Queued, Cancelled),
        (Queued, Failed),
        (Running, Succeeded),
        (Running, Failed),
        (Running, Cancelled),
    ];
    for from in all {
        for to in all {
            assert_eq!(
                from.can_move_to(to),
                allowed.contains(&(from, to)),
                "{from:?} -> {to:?}"
            );
        }
    }
}

#[test]
fn lifecycle_methods_set_fields() {
    let mut j = job(1, BuildPriority::Workflow, "2026-11-26T12:00:00Z");
    j.start(ts("2026-11-26T12:00:01Z")).unwrap();
    assert_eq!(j.state, BuildState::Running);
    assert_eq!(j.started_at, Some(ts("2026-11-26T12:00:01Z")));
    j.finish(ts("2026-11-26T12:00:02Z"), &BuildOutcome::Exited(0))
        .unwrap();
    assert_eq!(j.state, BuildState::Succeeded);
    assert_eq!(j.exit_code, Some(0));
    assert_eq!(j.finished_at, Some(ts("2026-11-26T12:00:02Z")));

    let mut j = job(2, BuildPriority::Workflow, "2026-11-26T12:00:00Z");
    j.start(ts("2026-11-26T12:00:01Z")).unwrap();
    j.finish(ts("2026-11-26T12:00:02Z"), &BuildOutcome::Exited(2))
        .unwrap();
    assert_eq!((j.state, j.exit_code), (BuildState::Failed, Some(2)));

    let mut j = job(3, BuildPriority::Workflow, "2026-11-26T12:00:00Z");
    j.start(ts("2026-11-26T12:00:01Z")).unwrap();
    j.finish(ts("2026-11-26T12:00:02Z"), &BuildOutcome::Signalled(9))
        .unwrap();
    assert_eq!((j.state, j.exit_code), (BuildState::Failed, None));
    assert_eq!(j.reason.as_deref(), Some("killed by signal 9"));

    let mut j = job(4, BuildPriority::Workflow, "2026-11-26T12:00:00Z");
    j.start(ts("2026-11-26T12:00:01Z")).unwrap();
    j.finish(
        ts("2026-11-26T12:00:02Z"),
        &BuildOutcome::Error("boom".into()),
    )
    .unwrap();
    assert_eq!(j.state, BuildState::Failed);
    assert_eq!(j.reason.as_deref(), Some("boom"));

    let mut j = job(5, BuildPriority::Workflow, "2026-11-26T12:00:00Z");
    j.fail(ts("2026-11-26T12:00:01Z"), "no sh".into()).unwrap();
    assert_eq!(j.state, BuildState::Failed);
    assert_eq!(j.reason.as_deref(), Some("no sh"));
    assert_eq!(j.finished_at, Some(ts("2026-11-26T12:00:01Z")));

    let mut j = job(6, BuildPriority::Workflow, "2026-11-26T12:00:00Z");
    j.cancel(ts("2026-11-26T12:00:01Z"), Some("daemon restarted".into()))
        .unwrap();
    assert_eq!(j.state, BuildState::Cancelled);
    assert_eq!(j.reason.as_deref(), Some("daemon restarted"));
}

#[test]
fn refused_moves_leave_the_job_unchanged() {
    let at = ts("2026-11-26T13:00:00Z");
    let mut queued = job(1, BuildPriority::Interactive, "2026-11-26T12:00:00Z");
    let before = queued.clone();
    assert!(queued.finish(at, &BuildOutcome::Exited(0)).is_err());
    assert_eq!(queued, before);

    let mut done = job(2, BuildPriority::Interactive, "2026-11-26T12:00:00Z");
    done.start(at).unwrap();
    done.finish(at, &BuildOutcome::Exited(0)).unwrap();
    let before = done.clone();
    assert!(matches!(
        done.start(at),
        Err(CoreError::InvalidTransition { .. })
    ));
    assert!(done.fail(at, "x".into()).is_err());
    assert!(done.cancel(at, None).is_err());
    assert_eq!(done, before);

    let mut running = job(3, BuildPriority::Interactive, "2026-11-26T12:00:00Z");
    running.start(at).unwrap();
    let before = running.clone();
    assert!(running.start(at).is_err());
    assert_eq!(running, before);
}

#[test]
fn cancelled_outcome_keeps_the_requested_reason_or_says_cancelled() {
    let at = ts("2026-11-26T13:00:00Z");
    let mut j = job(1, BuildPriority::Interactive, "2026-11-26T12:00:00Z");
    j.start(at).unwrap();
    j.finish(at, &BuildOutcome::Cancelled).unwrap();
    assert_eq!(j.state, BuildState::Cancelled);
    assert_eq!(j.reason.as_deref(), Some("cancelled"));

    let mut j = job(2, BuildPriority::Interactive, "2026-11-26T12:00:00Z");
    j.start(at).unwrap();
    j.reason = Some("interrupted".into());
    j.finish(at, &BuildOutcome::Cancelled).unwrap();
    assert_eq!(j.reason.as_deref(), Some("interrupted"));

    // A cancel request that lost the race against a normal exit leaves no stale reason.
    let mut j = job(3, BuildPriority::Interactive, "2026-11-26T12:00:00Z");
    j.start(at).unwrap();
    j.reason = Some("interrupted".into());
    j.finish(at, &BuildOutcome::Exited(0)).unwrap();
    assert_eq!((j.state, j.reason), (BuildState::Succeeded, None));
}

#[test]
fn targets_round_trip_as_text() {
    let remote = BuildTarget::Remote {
        host: "buildbox".into(),
    };
    assert_eq!(BuildTarget::Local.to_string(), "local");
    assert_eq!(remote.to_string(), "remote:buildbox");
    assert_eq!(BuildTarget::parse("local"), Some(BuildTarget::Local));
    assert_eq!(BuildTarget::parse("remote:buildbox"), Some(remote.clone()));
    for bad in ["", "remote", "remote:", "remote:bad host", "elsewhere"] {
        assert_eq!(BuildTarget::parse(bad), None, "{bad:?}");
    }
    assert_eq!(remote.host(), Some("buildbox"));
    assert_eq!(BuildTarget::Local.host(), None);
    let json = serde_json::to_value(&remote).unwrap();
    assert_eq!(json, serde_json::json!("remote:buildbox"));
    assert_eq!(serde_json::from_value::<BuildTarget>(json).unwrap(), remote);
    assert!(serde_json::from_value::<BuildTarget>(serde_json::json!("remote:")).is_err());
}

#[test]
fn remote_names_are_ascii_identifiers() {
    for good in ["buildbox", "box-2", "a_b", "X"] {
        assert!(validate_remote_name(good).is_ok(), "{good}");
    }
    for bad in ["", "two words", "box.local", "ünï", "a/b", &"x".repeat(65)] {
        assert!(validate_remote_name(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn a_remote_job_says_where_it_ran() {
    let mut j = job(1, BuildPriority::Interactive, "2026-11-26T12:00:00Z");
    assert_eq!(j.ran_on(), BuildTarget::Local);
    j.target = BuildTarget::Remote {
        host: "buildbox".into(),
    };
    assert_eq!(j.ran_on(), j.target);
    j.fallback = Some("buildbox unreachable; ran locally".into());
    assert_eq!(j.ran_on(), BuildTarget::Local);
}

#[test]
fn artifact_paths_stay_inside_the_source_tree() {
    for good in ["target/release/app", "dist", "a/b/c.txt", "./out"] {
        assert!(validate_artifact_path(good).is_ok(), "{good}");
    }
    assert_eq!(
        validate_artifact_path("./out/x").unwrap(),
        PathBuf::from("out/x")
    );
    for bad in [
        "",
        ".",
        "/etc/passwd",
        "../x",
        "a/../../x",
        "a/..",
        "a\0b",
        "~/x",
    ] {
        assert!(validate_artifact_path(bad).is_err(), "{bad:?}");
    }
}
