//! Signing in, signing out and closing while something else goes on or goes wrong.

use std::fs;
use std::io::{BufRead, BufReader};
use std::process::{Command as Process, Stdio};
use std::time::{Duration, Instant};

use model::{Backend, Edit, SyncPhase};
use sim::Fault;

use super::accounts::{Office, TOKEN};
use super::{
    Bench, PATIENCE, engine, eventually, find, is_failed, pause, ready, submit, until, wait,
};
use crate::account::start_with;
use crate::settings::Bus;
use crate::writer::Command;
use crate::{AccountError, LocalBackend, Settings, Start};

/// An edit that Wrike does not get.
fn keep_an_edit(office: &Office, backend: &LocalBackend) {
    let task = find(backend, "Buy paint").unwrap();
    office.server.sim().faults().rates(sim::Rates { not_sent: 1.0, ..sim::Rates::default() });
    submit(backend, Edit::SetTitle(task, "Buy tar".into()));
}

#[test]
fn quitting_instead_of_unlocking_the_keyring_does_not_sign_out() {
    let office = Office::new();
    let (accounts, backend) = office.signed_in();
    keep_an_edit(&office, &backend);
    office.keyring.hesitate();
    let leaving = accounts.sign_out();
    eventually("the keyring asks for the password", || office.keyring.prompts() > 0);
    wait(accounts.close()).unwrap();
    drop((leaving, accounts, backend));

    office.keyring.react(false);
    let (_accounts, backend) = ready(office.start());
    assert!(find(&backend, "Buy tar").is_some(), "the token is still there, so is the edit");
    assert_eq!(office.keyring.secrets(), [TOKEN]);
}

#[test]
fn signing_out_too_late_does_not_touch_the_data_of_the_next_process() {
    let office = Office::new();
    let (first, backend) = office.signed_in();
    keep_an_edit(&office, &backend);
    office.keyring.hesitate();
    let leaving = first.sign_out();
    eventually("the keyring asks for the password", || office.keyring.prompts() > 0);
    wait(first.close()).unwrap();

    let (second, backend) = ready(office.start());
    office.keyring.react(true);
    assert!(wait(leaving).is_err(), "it was too late");
    assert!(find(&backend, "Buy tar").is_some());
    assert_eq!(office.accounts_on_disk(), 1);
    wait(second.close()).unwrap();
    drop((second, backend));
    let (_accounts, backend) = ready(office.start());
    assert!(find(&backend, "Buy tar").is_some());
}

#[test]
fn after_closing_nobody_is_told_that_signing_out_worked() {
    let office = Office::new();
    let (accounts, _backend) = office.signed_in();
    wait(accounts.close()).unwrap();
    assert!(wait(accounts.sign_out()).is_err());
    assert_eq!(office.keyring.secrets(), [TOKEN]);
    assert_eq!(office.accounts_on_disk(), 1);
}

#[test]
fn a_download_does_not_go_on_after_signing_out() {
    let bench = Bench::new();
    let (accounts, backend) = bench.synced();
    let (_, file) = super::files::notes(&backend, &bench);
    wait(accounts.close()).unwrap();
    drop((accounts, backend));
    // It may have been fetched ahead, unless closing was sooner.
    let cache = bench.dir.path().join("cache");
    if cache.exists() {
        fs::remove_dir_all(cache).unwrap();
    }

    // The name is not known yet, so it is asked first. That takes long enough to sign out.
    let (accounts, backend) = bench.synced();
    bench.sim().faults().next(Fault::Unauthorized);
    until(&backend, "nothing else is asked", || {
        backend.sync_status().phase == SyncPhase::NeedsSignIn
    });
    // Others may have left together with the one that was refused.
    pause(200);
    let asked = bench.sim().requests();
    bench.sim().faults().next(Fault::Slow(Duration::from_millis(700)));
    let answer = backend.attachment_file(file);
    eventually("the name is asked", || bench.sim().requests() > asked);
    wait(accounts.sign_out()).unwrap();
    assert!(wait(answer).is_err());
    pause(1000);
    assert_eq!(bench.sim().requests(), asked + 1, "nothing is asked after signing out");
    let left = |name: &str| fs::read_dir(bench.dir.path().join(name)).map_or(0, Iterator::count);
    assert_eq!((left("cache"), left("data")), (0, 1), "only the lock is left");
}

#[test]
fn pasted_files_do_not_come_back_after_signing_out() {
    let bench = Bench::new();
    let (accounts, backend) = bench.synced();
    let content = vec![7; 1 << 20];
    let answers: Vec<_> =
        (0..64).map(|_| backend.keep_file("Pasted.png".into(), content.clone())).collect();
    wait(accounts.sign_out()).unwrap();
    for answer in answers {
        let _ = wait(answer);
    }
    pause(200);
    let left = fs::read_dir(bench.dir.path().join("data")).unwrap().count();
    assert_eq!(left, 1, "only the lock is left");
}

#[test]
fn a_late_answer_of_the_keyring_does_not_hide_that_syncing_works() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    // Somebody typed a new token while the keyring was still asking for its password.
    for late in [AccountError::KeyringLocked, AccountError::TokenMissing] {
        backend.command(Command::Unconnected(late));
        bench.sim().outside().set_title(&bench.ids.sand, "Sand it twice").unwrap();
        backend.sync_now();
        until(&backend, "synced", || find(&backend, "Sand it twice").is_some());
        assert_eq!(is_failed(&backend), None);
        assert_ne!(backend.sync_status().phase, SyncPhase::NeedsSignIn);
        bench.sim().outside().set_title(&bench.ids.sand, "Sand it").unwrap();
        backend.sync_now();
        until(&backend, "synced", || find(&backend, "Sand it").is_some());
    }
}

#[test]
fn a_token_that_belongs_to_no_account_does_not_stay_in_the_keyring() {
    let office = Office::new();
    let (accounts, backend) = office.signed_in();
    let place = office.account_dir();
    wait(accounts.sign_out()).unwrap();
    drop(backend);
    // The token is stored, and then the disk fails.
    fs::write(&place, "").unwrap();
    assert!(matches!(office.connect(&accounts, TOKEN), Err(AccountError::Storage(_))));
    assert_eq!(accounts.account(), None);
    eventually("the token is removed", || office.keyring.secrets().is_empty());
}

#[test]
fn of_many_starts_at_the_same_time_one_wins() {
    let bench = Bench::new();
    let (accounts, backend) = bench.synced();
    wait(accounts.close()).unwrap();
    drop((accounts, backend));
    for _ in 0..5 {
        let starts: Vec<_> = (0..8).map(|_| start_with(bench.settings(), engine)).collect();
        let starts: Vec<_> = starts.into_iter().map(|start| wait(start).unwrap()).collect();
        let won: Vec<_> =
            starts.into_iter().filter(|start| !matches!(start, Start::AlreadyRunning)).collect();
        assert_eq!(won.len(), 1);
        for start in won {
            wait(ready(start).0.close()).unwrap();
        }
    }
}

const DIR: &str = "RUNTIME_KILL_TEST_DIR";

/// Signs in or out, whichever is possible, for a test that kills it.
#[test]
#[ignore = "started by the test below"]
fn the_process_that_signs_in_or_out() {
    let Some(dir) = std::env::var_os(DIR) else { return };
    let [bus, url] = ["BUS", "SERVER"].map(|name| std::env::var(name).unwrap());
    let settings =
        Settings::in_dir(dir.as_ref()).with_buses(Bus::At(bus), Bus::None).with_loopback();
    let start = wait(start_with(settings, engine)).unwrap();
    println!("\ngo");
    match start {
        Start::SignedOut(accounts) => drop(wait(accounts.connect(url, TOKEN.into())).unwrap()),
        Start::Ready(accounts, _) => wait(accounts.sign_out()).unwrap(),
        Start::AlreadyRunning => panic!("nobody else is there"),
    }
    println!("\ndone");
}

/// Whenever the process dies, there is an account with its token and its data, or neither.
#[test]
fn an_account_is_there_as_a_whole_or_not_at_all_whenever_the_process_is_killed() {
    let office = Office::new();
    let (mut signed_in, mut finished) = (0, 0);
    for round in 0..40_u64 {
        let mut child = Process::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "--nocapture"])
            .arg("tests::leaving::the_process_that_signs_in_or_out")
            .env(DIR, office.dir.path())
            .env("BUS", &office.bus.address)
            .env("SERVER", office.server.url())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        assert!(lines.any(|line| line.unwrap() == "go"), "it did not start in round {round}");
        pause(round / 2);
        child.kill().unwrap();
        child.wait().unwrap();
        finished += usize::from(lines.any(|line| line.is_ok_and(|line| line == "done")));

        match office.start() {
            Start::Ready(accounts, backend) => {
                signed_in += 1;
                eventually("the token is found", || {
                    let phase = backend.sync_status().phase;
                    phase == SyncPhase::Idle || phase == SyncPhase::NeedsSignIn
                });
                if backend.sync_status().phase == SyncPhase::NeedsSignIn {
                    assert!(office.keyring.secrets().is_empty(), "round {round}");
                }
                wait(accounts.close()).unwrap();
            }
            Start::SignedOut(accounts) => {
                let end = Instant::now() + PATIENCE;
                while office.keyring.secrets().len() + office.accounts_on_disk() > 0 {
                    let left = || fs::read_dir(office.account_dir()).unwrap().collect::<Vec<_>>();
                    assert!(Instant::now() < end, "round {round}: {:?}", left());
                    pause(5);
                }
                wait(accounts.close()).unwrap();
            }
            Start::AlreadyRunning => panic!("the lock outlived its process"),
        }
    }
    println!("{signed_in} times signed in, {finished} times finished");
}
