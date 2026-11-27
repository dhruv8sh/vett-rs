use std::path::Path;

use vett_core::build::{BuildOutcome, LoadSnapshot};
use vett_core::error::PortError;
use vett_core::ports::{BuildRunner, SystemLoad};
use vett_testkit::fakes::{FakeLoad, FakeRunner};

#[tokio::test]
async fn fake_runner_is_driven_by_the_test() {
    let runner = FakeRunner::default();
    let a = runner
        .start("make a", Path::new("/w"), Path::new("/l"))
        .await
        .unwrap();
    let b = runner
        .start("make b", Path::new("/w"), Path::new("/l"))
        .await
        .unwrap();
    assert_eq!(runner.started(), vec!["make a", "make b"]);

    runner.finish("make a", BuildOutcome::Exited(2));
    assert_eq!(a.done.await, BuildOutcome::Exited(2));
    (b.cancel)();
    assert_eq!(b.done.await, BuildOutcome::Cancelled);

    runner.fail_next_start(PortError::internal("no sh"));
    assert!(
        runner
            .start("make c", Path::new("/w"), Path::new("/l"))
            .await
            .is_err()
    );
    assert_eq!(runner.started().len(), 2, "a failed start is not recorded");
}

#[test]
fn fake_load_is_settable() {
    let load = FakeLoad::idle();
    assert_eq!(load.snapshot().cpus, 16);
    load.set(LoadSnapshot {
        cpus: 2,
        load1: 5.0,
        free_mem: 1,
    });
    assert_eq!(load.snapshot().cpus, 2);
}
