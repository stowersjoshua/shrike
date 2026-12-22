//! Signing in and out. The keyring is our own, on a private bus.
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use model::{Backend, Edit, SyncPhase};
use sim::http::{Options, Server};
use sim::{Fault, Sim};
use tempfile::TempDir;

use super::buses::{FakeKeyring, PrivateBus, with_keyring};
use super::{
    Bench, PATIENCE, engine, eventually, find, folder, is_failed, pause, ready, submit, titles,
    until, wait,
};
use crate::account::start_with;
use crate::settings::Bus;
use crate::{AccountError, Accounts, LocalBackend, Settings, Start};

/// A server, a keyring and a computer without any account.
pub(super) struct Office {
    pub server: Server,
    pub bus: PrivateBus,
    pub keyring: FakeKeyring,
    pub dir: TempDir,
}

pub(super) const TOKEN: &str = "sim-token";

impl Office {
    pub fn new() -> Self {
        let mut sim = Sim::small().0;
        sim.quirks().rate_limit = None;
        let server = Server::start(sim, Options::default()).unwrap();
        let bus = PrivateBus::new();
        let keyring = FakeKeyring::start(&bus);
        Self { server, bus, keyring, dir: tempfile::tempdir().unwrap() }
    }

    pub fn settings(&self) -> Settings {
        with_keyring(&self.dir, &self.bus).with_loopback()
    }

    pub fn start(&self) -> Start {
        wait(start_with(self.settings(), engine)).unwrap()
    }

    pub fn signed_out(&self) -> Accounts {
        match self.start() {
            Start::SignedOut(accounts) => accounts,
            other => panic!("somebody is signed in: {other:?}"),
        }
    }

    pub fn connect(&self, accounts: &Accounts, token: &str) -> Result<LocalBackend, AccountError> {
        wait(accounts.connect(self.server.url(), token.to_owned()))
    }

    pub fn signed_in(&self) -> (Accounts, LocalBackend) {
        let accounts = self.signed_out();
        let backend = self.connect(&accounts, TOKEN).unwrap();
        until(&backend, "synced", || backend.sync_status().last_success.is_some());
        (accounts, backend)
    }

    pub fn account_dir(&self) -> PathBuf {
        let mut data = fs::read_dir(self.dir.path().join("data")).unwrap();
        data.find_map(|entry| Some(entry.unwrap().path()).filter(|path| path.is_dir())).unwrap()
    }

    pub fn accounts_on_disk(&self) -> usize {
        let data = fs::read_dir(self.dir.path().join("data")).unwrap();
        data.filter(|entry| entry.as_ref().unwrap().path().is_dir()).count()
    }
}

#[test]
fn a_token_is_kept_only_in_the_keyring_and_used_after_a_restart() {
    let office = Office::new();
    let (accounts, backend) = office.signed_in();
    // Copying often adds spaces.
    assert_eq!(office.keyring.secrets(), [TOKEN]);
    let account = accounts.account().unwrap();
    assert_eq!(account.user, "Robin Vale");
    assert_no_file_has(office.dir.path(), TOKEN);
    wait(accounts.close()).unwrap();
    drop((accounts, backend));

    let (accounts, backend) = ready(office.start());
    assert!(find(&backend, "Buy paint").is_some(), "at once, without the keyring or a network");
    until(&backend, "synced", || backend.sync_status().phase == SyncPhase::Idle);
    assert_eq!(accounts.account(), Some(account));
}

#[track_caller]
pub(super) fn assert_no_file_has(dir: &Path, text: &str) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "others can look at {}", path.display());
        if path.is_dir() {
            assert_no_file_has(&path, text);
        } else {
            let content = fs::read(&path).unwrap();
            let found = content.windows(text.len()).any(|part| part == text.as_bytes());
            assert!(!found, "{} has it", path.display());
        }
    }
}

#[test]
fn cap_sign_in__bad_token_or_address_says_what_to_do_and_stores_nothing() {
    let office = Office::new();
    let accounts = office.signed_out();
    let connect = |host: &str, token: &str| {
        wait(accounts.connect(host.to_owned(), token.to_owned())).unwrap_err()
    };
    let url = office.server.url();
    let host = url.trim_start_matches("http://").split(':').next().unwrap().to_owned();

    let refused = connect(&url, "another-token");
    assert_eq!(refused, AccountError::Refused { host: host.clone() });
    assert!(refused.to_string().contains("Copy the token again"), "{refused}");
    assert_eq!(connect(&url, "with\nline breaks"), AccountError::Token);

    assert_eq!(connect("wrike.example.com", TOKEN), AccountError::Address);
    let elsewhere = connect("http://www.wrike.com", TOKEN);
    assert_eq!(elsewhere, AccountError::Address, "a token never travels without encryption");

    // Nobody listens on this port.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let offline = connect(&format!("http://127.0.0.1:{port}"), TOKEN);
    assert_eq!(offline, AccountError::Unreachable { host });
    assert!(offline.to_string().contains("Check your network"), "{offline}");

    office.server.sim().faults().next(Fault::HtmlPage { code: 502, applied: false });
    assert_eq!(connect(&url, TOKEN), AccountError::Unavailable);

    assert_eq!(office.keyring.secrets(), Vec::<String>::new());
    assert_eq!(office.accounts_on_disk(), 0);
    assert_eq!(accounts.account(), None);
    office.connect(&accounts, TOKEN).unwrap();
}

#[test]
fn cap_sign_in__keyring_missing_or_locked_is_explained() {
    let office = Office::new();
    let accounts = office.signed_out();
    office.keyring.lock(false);
    assert_eq!(office.connect(&accounts, TOKEN).unwrap_err(), AccountError::KeyringLocked);
    assert_eq!(office.accounts_on_disk(), 0);
    // The user types the password this time.
    office.keyring.lock(true);
    let backend = office.connect(&accounts, TOKEN).unwrap();
    until(&backend, "synced", || backend.sync_status().last_success.is_some());
    wait(accounts.close()).unwrap();
    drop((accounts, backend));

    office.keyring.stop(&office.bus);
    let (accounts, backend) = ready(office.start());
    let is_told = |text: &str| {
        let phase = backend.sync_status().phase;
        matches!(phase, SyncPhase::Failed { message } if message.contains(text))
    };
    until(&backend, "the missing keyring is reported", || is_told("No keyring is running"));
    let task = find(&backend, "Buy paint").expect("the data is there without the keyring");
    submit(&backend, Edit::SetTitle(task, "Buy tar".into()));
    let [boatyard, garden] = ["Boatyard", "Garden"].map(|title| folder(&backend, title));
    assert!(!titles(&backend, garden).is_empty());
    wait(backend.set_synced(vec![boatyard])).unwrap();
    let error = office.connect(&accounts, TOKEN).unwrap_err();
    assert_eq!(error, AccountError::NoKeyring);
    assert!(error.to_string().contains("Start one"), "{error}");

    // Somebody starts one, and the user presses the button.
    let _keyring = FakeKeyring::start(&office.bus);
    backend.sync_now();
    until(&backend, "it has no token", || backend.sync_status().phase == SyncPhase::NeedsSignIn);
    office.connect(&accounts, TOKEN).unwrap();
    until(&backend, "sent", || backend.unsent() == 0);
    // Chosen while nothing could be synced.
    until(&backend, "the other space is gone", || titles(&backend, garden).is_empty());
    assert_eq!(backend.catalog().synced, [boatyard]);
}

/// An account whose keyring has little time to answer.
fn hasty(office: &Office) -> (Accounts, LocalBackend) {
    let settings =
        office.settings().with_patience(Duration::from_millis(300), Duration::from_millis(20));
    ready(wait(start_with(settings, engine)).unwrap())
}

fn signed_in_before(office: &Office) {
    let (accounts, _backend) = office.signed_in();
    wait(accounts.close()).unwrap();
}

#[test]
fn a_keyring_that_does_not_answer_is_asked_again_by_itself() {
    let office = Office::new();
    signed_in_before(&office);
    office.keyring.silence(true);
    let before = office.keyring.asked();
    let (_accounts, backend) = hasty(&office);
    until(&backend, "the silence is reported", || {
        is_failed(&backend).is_some_and(|message| message.contains("does not answer"))
    });
    eventually("it is asked again", || office.keyring.asked() >= before + 3);
    // It has only been slow to start. It is locked, so now it asks for the password.
    office.keyring.lock(true);
    office.keyring.silence(false);
    until(&backend, "synced", || backend.sync_status().phase == SyncPhase::Idle);
    assert_eq!(office.keyring.prompts(), 1);
}

#[test]
fn a_keyring_never_shows_its_prompt_again_by_itself() {
    let office = Office::new();
    signed_in_before(&office);
    office.keyring.hang_at_prompt();
    let before = office.keyring.asked();
    let (_accounts, backend) = hasty(&office);
    until(&backend, "it is asked again", || office.keyring.asked() >= before + 2);
    until(&backend, "it is locked", || {
        is_failed(&backend).is_some_and(|message| message.contains("is locked"))
    });
    pause(300);
    assert_eq!(office.keyring.prompts(), 1, "the user has seen it once");
    // That is different if the user wants to sync.
    backend.sync_now();
    eventually("the prompt is there again", || office.keyring.prompts() == 2);
}

#[test]
fn without_any_bus_there_is_no_keyring() {
    let office = Office::new();
    let settings = office.settings().with_buses(Bus::None, Bus::None);
    let Start::SignedOut(accounts) = wait(start_with(settings, engine)).unwrap() else {
        panic!("nobody has signed in")
    };
    assert_eq!(office.connect(&accounts, TOKEN).unwrap_err(), AccountError::NoKeyring);
}

#[test]
fn cap_sign_in__sign_out_removes_everything() {
    let office = Office::new();
    let (accounts, backend) = office.signed_in();
    let task = find(&backend, "Buy paint").unwrap();
    office.server.sim().faults().rates(sim::Rates { not_sent: 1.0, ..sim::Rates::default() });
    submit(&backend, Edit::SetTitle(task, "Buy tar".into()));
    assert_eq!(backend.unsent(), 1, "the user can be warned");

    // Without the keyring the token would stay behind, so nothing is removed.
    office.keyring.lock(false);
    assert_eq!(wait(accounts.sign_out()), Err(AccountError::KeyringLocked));
    assert_eq!(find(&backend, "Buy tar"), Some(task), "everything still works");
    assert_eq!(office.keyring.secrets(), [TOKEN]);

    office.keyring.lock(true);
    wait(accounts.sign_out()).unwrap();
    assert_eq!(office.keyring.secrets(), Vec::<String>::new());
    assert_eq!(office.accounts_on_disk(), 0);
    assert_eq!(fs::read_dir(office.dir.path().join("cache")).map_or(0, Iterator::count), 0);
    assert_eq!(accounts.account(), None);
    assert!(wait(backend.detail(task)).is_err());

    // Signing in again works without a restart, and starts from nothing.
    office.server.sim().faults().stop();
    let backend = office.connect(&accounts, TOKEN).unwrap();
    until(&backend, "synced", || backend.sync_status().last_success.is_some());
    assert!(find(&backend, "Buy paint").is_some());
}

#[test]
fn an_interrupted_sign_out_is_finished_at_the_next_start() {
    let office = Office::new();
    let (accounts, backend) = office.signed_in();
    wait(accounts.close()).unwrap();
    drop((accounts, backend));
    let account = office.account_dir();
    fs::write(account.join("signed-out"), "").unwrap();

    office.keyring.lock(false);
    let accounts = office.signed_out();
    assert_eq!(fs::read_dir(&account).unwrap().count(), 1, "only the reminder of the token");
    drop(accounts);
    office.keyring.lock(true);
    let _accounts = office.signed_out();
    let end = Instant::now() + PATIENCE;
    while office.accounts_on_disk() + office.keyring.secrets().len() > 0 {
        assert!(Instant::now() < end, "the token is still there");
        std::thread::yield_now();
    }
}

#[test]
fn signing_in_again_ends_an_unfinished_sign_out() {
    let office = Office::new();
    let (accounts, backend) = office.signed_in();
    wait(accounts.close()).unwrap();
    drop((accounts, backend));
    fs::write(office.account_dir().join("signed-out"), "").unwrap();
    // The token cannot be removed now, so the reminder stays.
    office.keyring.stop(&office.bus);
    let accounts = office.signed_out();
    let _keyring = FakeKeyring::start(&office.bus);
    let backend = office.connect(&accounts, TOKEN).unwrap();
    until(&backend, "synced", || backend.sync_status().last_success.is_some());
    let task = find(&backend, "Buy paint").unwrap();
    submit(&backend, Edit::SetTitle(task, "Buy tar".into()));
    wait(accounts.close()).unwrap();
    drop((accounts, backend));

    let (_accounts, backend) = ready(office.start());
    assert_eq!(find(&backend, "Buy tar"), Some(task), "the new data must not be removed");
}

#[test]
fn a_token_of_somebody_else_does_not_touch_the_data() {
    let office = Office::new();
    let (accounts, backend) = office.signed_in();
    wait(accounts.close()).unwrap();
    drop((accounts, backend));
    // As if the data came from somebody else with the same name, because every simulator has the
    // same user.
    let place = office.account_dir();
    let about = fs::read_to_string(place.join("account.json")).unwrap();
    let key = place.file_name().unwrap().to_str().unwrap().to_owned();
    fs::write(place.join("account.json"), about.replace(&key, "other")).unwrap();
    fs::rename(&place, place.with_file_name("other")).unwrap();

    let (accounts, backend) = ready(office.start());
    until(&backend, "no token", || backend.sync_status().phase == SyncPhase::NeedsSignIn);
    let error = office.connect(&accounts, TOKEN).unwrap_err();
    assert!(matches!(&error, AccountError::OtherAccount { .. }), "{error:?}");
    assert!(error.to_string().contains("Robin Vale"), "{error}");
    assert!(find(&backend, "Buy paint").is_some());
    assert_eq!(backend.sync_status().phase, SyncPhase::NeedsSignIn);
}

#[test]
fn a_second_start_is_told_apart() {
    let bench = Bench::new();
    let (accounts, backend) = bench.start();
    let second = wait(start_with(bench.settings(), engine)).unwrap();
    assert!(matches!(second, Start::AlreadyRunning), "{second:?}");
    wait(accounts.close()).unwrap();
    drop((accounts, backend));
    ready(wait(start_with(bench.settings(), engine)).unwrap());
}

#[test]
fn only_a_server_on_this_computer_can_be_the_simulator() {
    let dir = tempfile::tempdir().unwrap();
    for address in ["https://www.wrike.com", "http://192.0.2.1:80", "http://localhost:80", ""] {
        let settings = Settings::in_dir(dir.path()).with_simulator(address, TOKEN);
        assert!(settings.is_err(), "{address}");
    }
    let accounts = match wait(crate::start(Settings::in_dir(dir.path()))).unwrap() {
        Start::SignedOut(accounts) => accounts,
        other => panic!("{other:?}"),
    };
    let local = wait(accounts.connect("http://127.0.0.1:9".into(), TOKEN.into()));
    assert_eq!(local.unwrap_err(), AccountError::Address, "not without asking for it");
}
