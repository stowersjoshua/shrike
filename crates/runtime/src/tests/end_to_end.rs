//! The whole way from the interface to Wrike and back, over HTTP.
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

use std::time::Duration;

use model::{Backend, Edit, Importance, SyncPhase, SyncState};
use sim::{Fault, Rates};

use super::{Bench, find, folder, new_task, submit, titles, until, wait};

#[test]
fn cap_sync__delta_first_sync_and_a_colleagues_edit_arrive() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let on_server = bench.sim().world().task(&bench.ids.sand).unwrap().title.unwrap();
    let sand = find(&backend, &on_server).expect("the first sync brings all tasks");
    assert!(!titles(&backend, folder(&backend, "Boatyard")).is_empty());

    bench.sim().outside().set_title(&bench.ids.sand, "Sand it twice").unwrap();
    backend.sync_now();
    until(&backend, "the new title", || find(&backend, "Sand it twice") == Some(sand));
}

#[test]
fn cap_offline_edits__no_duplicates_every_edit_reaches_wrike_once() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    // Many requests go wrong, but not so many that the pauses in between make this test long.
    let lost = 0.05;
    let rates =
        Rates { request_lost: lost, answer_lost: lost, server_error: lost, ..Rates::default() };
    bench.sim().faults().rates(rates);
    let boatyard = folder(&backend, "Boatyard");
    for number in 0..8 {
        submit(&backend, new_task(boatyard, &format!("Rope {number}")));
    }
    until(&backend, "all sent", || backend.unsent() == 0);
    bench.sim().faults().stop();
    let sim = bench.sim();
    let mut on_server: Vec<_> = sim.world().tasks().into_iter().filter_map(|t| t.title).collect();
    on_server.retain(|title| title.starts_with("Rope"));
    on_server.sort();
    let expected: Vec<_> = (0..8).map(|number| format!("Rope {number}")).collect();
    assert_eq!(on_server, expected);
}

#[test]
fn cap_sync__offline_edits_wait_for_the_network() {
    let mut bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let sim = bench.disconnect();
    until(&backend, "offline", || backend.sync_status().phase == SyncPhase::Offline);

    let task = find(&backend, "Buy paint").unwrap();
    submit(&backend, Edit::SetTitle(task, "Buy blue paint".into()));
    assert_eq!(find(&backend, "Buy blue paint"), Some(task), "it shows without a network");
    assert_eq!((backend.unsent(), backend.sync_status().pending), (1, 1));

    bench.reconnect(sim);
    until(&backend, "sent", || backend.unsent() == 0);
    let on_server = bench.sim().world().task(&bench.ids.buy_paint).unwrap();
    assert_eq!(on_server.title.as_deref(), Some("Buy blue paint"));
    until(&backend, "synced", || backend.sync_status().phase == SyncPhase::Idle);
}

#[test]
fn cap_create_task__offline_a_new_task_and_its_edits_arrive_as_one() {
    let mut bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let sim = bench.disconnect();
    until(&backend, "offline", || backend.sync_status().phase == SyncPhase::Offline);

    let boatyard = folder(&backend, "Boatyard");
    submit(&backend, new_task(boatyard, "Mast"));
    let task = find(&backend, "Mast").expect("it shows without a network");
    submit(&backend, Edit::SetTitle(task, "New mast".into()));
    submit(&backend, Edit::SetImportance(task, Importance::High));
    assert_eq!(find(&backend, "New mast"), Some(task));

    bench.reconnect(sim);
    until(&backend, "sent", || backend.unsent() == 0);
    let there = bench.sim().world().tasks();
    let there: Vec<_> = there.iter().filter(|t| t.title.as_deref() == Some("New mast")).collect();
    let [mast] = there[..] else { panic!("one task: {there:?}") };
    assert_eq!(mast.importance, Some(api::wire::Importance::High));
    let there = bench.sim().world().tasks();
    assert!(there.iter().all(|t| t.title.as_deref() != Some("Mast")), "and no other");
    assert_eq!(find(&backend, "New mast"), Some(task), "it is still the same one here");
}

#[test]
fn cap_offline_edits__restart_in_the_middle_of_a_request() {
    let bench = Bench::new();
    let (accounts, backend) = bench.synced();
    // Wrike creates the task, but the application is gone before it hears so.
    bench.sim().faults().next_write(Fault::Slow(Duration::from_secs(3)));
    let boatyard = folder(&backend, "Boatyard");
    submit(&backend, new_task(boatyard, "Mast"));
    let count = || {
        let sim = bench.sim();
        sim.world().tasks().iter().filter(|t| t.title.as_deref() == Some("Mast")).count()
    };
    until(&backend, "it arrived", || count() == 1);
    wait(accounts.close()).unwrap();
    drop((accounts, backend));

    let (_accounts, backend) = bench.start();
    let mast = find(&backend, "Mast").expect("it is there from the first moment");
    until(&backend, "it is recognized", || backend.unsent() == 0);
    assert_eq!(count(), 1, "it was not created again");
    let set = wait(backend.tasks(model::Scope::Folder(boatyard))).unwrap();
    assert_eq!(set.tasks.iter().find(|task| task.id == mast).unwrap().sync, SyncState::Synced);
}

#[test]
fn only_the_chosen_spaces_are_kept() {
    let bench = Bench::new();
    let (accounts, backend) = bench.synced();
    let [boatyard, garden] = ["Boatyard", "Garden"].map(|title| folder(&backend, title));
    assert!(!titles(&backend, garden).is_empty());
    wait(backend.set_synced(vec![boatyard])).unwrap();
    until(&backend, "the other one is gone", || titles(&backend, garden).is_empty());
    wait(accounts.close()).unwrap();
    drop((accounts, backend));

    let (_accounts, backend) = bench.synced();
    assert_eq!(backend.catalog().synced, [boatyard]);
    wait(backend.set_synced(vec![boatyard, garden])).unwrap();
    until(&backend, "it is back", || !titles(&backend, garden).is_empty());
}

#[test]
fn an_expired_token_stops_syncing_until_there_is_a_new_one() {
    let bench = Bench::new();
    let (accounts, backend) = bench.synced();
    bench.sim().faults().next(Fault::Unauthorized);
    let is_signed_out = || backend.sync_status().phase == SyncPhase::NeedsSignIn;
    until(&backend, "signed out", is_signed_out);

    let task = find(&backend, "Buy paint").unwrap();
    submit(&backend, Edit::SetTitle(task, "Buy tar".into()));
    let asked = bench.sim().requests();
    backend.sync_now();
    std::thread::park_timeout(Duration::from_millis(300));
    assert!(is_signed_out());
    assert_eq!(bench.sim().requests(), asked, "nothing is sent with a token that was refused");
    assert_eq!(backend.unsent(), 1, "the edit is kept");

    let address = format!("http://127.0.0.1:{}", bench.port);
    let same = wait(accounts.connect(address, "sim-token".into())).unwrap();
    until(&backend, "sent", || backend.unsent() == 0);
    assert_eq!(same.sync_status().phase, backend.sync_status().phase);
    let on_server = bench.sim().world().task(&bench.ids.buy_paint).unwrap();
    assert_eq!(on_server.title.as_deref(), Some("Buy tar"));
}
