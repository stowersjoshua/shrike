//! What ends up in the log, and what must not. In a process of its own, because a process has only
//! one log.

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use jiff::Timestamp;
use model::{Backend, Edit};
use sim::Fault;
use store::{Store, StoreError};

use super::standin::StandIn;
use super::{Bench, find, is_failed, ready, submit, until, wait};
use crate::account::start_with;
use crate::engine::{Engine, Input, Maker, Step};
use crate::start_logging;

/// Panics once, with something private in the text.
struct Talkative(StandIn);

static IS_BROKEN: AtomicBool = AtomicBool::new(true);

impl Engine for Talkative {
    fn step(
        &mut self,
        store: &mut Store,
        now: Timestamp,
        input: Input,
    ) -> Result<Step, StoreError> {
        let breaks = matches!(input, Input::Edited) && IS_BROKEN.swap(false, Ordering::Relaxed);
        assert!(!breaks, "cannot handle the task Launch the dinghy");
        self.0.step(store, now, input)
    }
}

#[test]
#[ignore = "started by the test below"]
fn an_eventful_session() {
    let Some(dir) = std::env::var_os("RUNTIME_LOG_TEST_DIR") else { return };
    start_logging(&crate::Settings::in_dir(dir.as_ref())).unwrap();
    let bench = Bench::new();
    let maker = || Maker::new(|| Talkative(StandIn::new()));
    let (accounts, backend) = ready(wait(start_with(bench.settings(), maker)).unwrap());
    until(&backend, "synced", || backend.sync_status().last_success.is_some());
    let task = find(&backend, "Buy paint").unwrap();
    submit(&backend, Edit::SetTitle(task, "Launch the dinghy".into()));
    until(&backend, "failed", || is_failed(&backend).is_some());
    backend.sync_now();
    until(&backend, "sent", || backend.unsent() == 0);
    bench.sim().faults().next(Fault::Unauthorized);
    until(&backend, "signed out", || backend.sync_status().phase == model::SyncPhase::NeedsSignIn);
    wait(accounts.sign_out()).unwrap();
}

#[test]
fn the_log_tells_what_happened_and_nothing_private() {
    let dir = tempfile::tempdir().unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "tests::log::an_eventful_session"])
        .env("RUNTIME_LOG_TEST_DIR", dir.path())
        .output()
        .unwrap();
    assert!(status.status.success(), "{}", String::from_utf8_lossy(&status.stdout));
    let log = std::fs::read_to_string(dir.path().join("state/wrike-client.log")).unwrap();
    for expected in ["something is broken", "log.rs", "syncing failed", "request refused"] {
        assert!(log.contains(expected), "{expected:?} is missing in\n{log}");
    }
    let private = ["sim-token", "dinghy", "paint", "Boatyard", "Robin", "Vale", "Bearer"];
    for text in private {
        assert!(!log.to_lowercase().contains(&text.to_lowercase()), "{text:?} is in\n{log}");
    }
}
