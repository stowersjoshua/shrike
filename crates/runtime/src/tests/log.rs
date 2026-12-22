//! What ends up in the log, and what must not. In a process of its own, because a process has only
//! one log.

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use model::{Backend, Edit};
use sim::Fault;
use store::{Store, StoreError};
use sync::Moment;

use super::{Bench, find, is_failed, ready, submit, until, wait};
use crate::account::start_with;
use crate::engine::{Engine, Input, Maker, Step, Syncing};
use crate::start_logging;

/// Panics once, with something private in the text.
struct Talkative(Syncing);

static IS_BROKEN: AtomicBool = AtomicBool::new(true);

impl Engine for Talkative {
    fn step(&mut self, store: &mut Store, now: Moment, input: Input) -> Result<Step, StoreError> {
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
    let maker = || Maker::new(|| Talkative(Syncing::new()));
    let (accounts, backend) = ready(wait(start_with(bench.settings(), maker)).unwrap());
    until(&backend, "synced", || backend.sync_status().last_success.is_some());
    let task = find(&backend, "Buy paint").unwrap();
    submit(&backend, Edit::SetTitle(task, "Launch the dinghy".into()));
    until(&backend, "failed", || is_failed(&backend).is_some());
    backend.sync_now();
    until(&backend, "sent", || backend.unsent() == 0);
    bench.sim().faults().next(Fault::Unauthorized);
    // The round may be over already, and then nothing would be asked for a while.
    backend.sync_now();
    until(&backend, "signed out", || backend.sync_status().phase == model::SyncPhase::NeedsSignIn);
    wait(accounts.sign_out()).unwrap();
    let limits = std::fs::read_to_string("/proc/self/limits").unwrap();
    let cores = limits.lines().find(|line| line.starts_with("Max core file size")).unwrap();
    assert_eq!(cores.split_whitespace().nth(4), Some("0"), "a core dump has the token: {cores}");
}

#[test]
fn describing_the_backend_for_developers_tells_nothing_private() {
    let bench = Bench::new();
    let (accounts, backend) = bench.synced();
    let text = format!("{:?}", crate::Start::Ready(accounts, backend));
    assert!(text.contains("Idle"), "the status is useful: {text}");
    for private in ["Boatyard", "Robin", "sim-token"] {
        assert!(!text.contains(private), "{private:?} is in {text}");
    }
}

#[test]
fn the_log_tells_what_happened_and_nothing_private() {
    let dir = tempfile::tempdir().unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "tests::log::an_eventful_session"])
        .env("RUNTIME_LOG_TEST_DIR", dir.path())
        .env_remove("RUST_BACKTRACE")
        .env_remove("RUST_LOG")
        .output()
        .unwrap();
    assert!(status.status.success(), "{}", String::from_utf8_lossy(&status.stdout));
    let log = std::fs::read_to_string(dir.path().join("state/shrike.log")).unwrap();
    for expected in ["something is broken", "log.rs", "syncing failed", "request refused"] {
        assert!(log.contains(expected), "{expected:?} is missing in\n{log}");
    }
    // The desktop keeps what applications write there, in the journal of the system.
    let terminal = String::from_utf8_lossy(&status.stderr);
    assert!(terminal.contains("something is broken"), "{terminal}");
    let private = ["sim-token", "dinghy", "paint", "Boatyard", "Robin", "Vale", "Bearer"];
    for text in private {
        for place in [&*log, &*terminal] {
            let has = place.to_lowercase().contains(&text.to_lowercase());
            assert!(!has, "{text:?} is in\n{place}");
        }
    }
}
