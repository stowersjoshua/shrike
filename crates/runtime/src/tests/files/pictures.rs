//! Pictures in descriptions.

use std::cell::Cell;
use std::time::{Duration, Instant};

use api::Request;
use model::{Backend, BackendError};
use sim::{Call, Fault, attachment_number};

use crate::LocalBackend;
use crate::tests::until;

use super::{Bench, attach, named, notes, open_sand, wait, wait_for_files};

fn asked(bench: &Bench) -> usize {
    let sim = bench.sim();
    let is_it =
        |call: &Call| matches!(call, Call::Client(Request::ConvertAttachmentNumbers { .. }));
    sim.log().entries().iter().filter(|entry| is_it(&entry.call)).count()
}

fn address(number: u32) -> String {
    format!("https://storage-eu.www.wrike.com/filemeta/thumb800/F{number}.A7")
}

/// A fault is for the next request, which must not be one that the test does not mean.
fn wait_for_quiet(bench: &Bench, backend: &LocalBackend) {
    let last = Cell::new((bench.sim().requests(), Instant::now()));
    until(backend, "nothing else is asked for", || {
        let requests = bench.sim().requests();
        if requests != last.get().0 {
            last.set((requests, Instant::now()));
        }
        last.get().1.elapsed() > Duration::from_millis(500)
    });
}

#[test]
fn cap_task_detail__pictures_are_files_of_the_task_also_offline_after_a_restart() {
    let mut bench = Bench::new();
    let number = attachment_number(&attach(&bench, "tides.png", 1000)).unwrap();
    let (accounts, backend) = bench.synced();
    let task = open_sand(&backend, &bench);
    let file = named(&backend, task, "tides.png");
    let addresses = vec![
        address(number),
        "https://example.com/tides.png".to_owned(),
        format!("//storage.www.wrike.com/filemeta/thumb800/F{number}.A7/tides.png"),
        format!("/attachments/{number}/tides.png"),
        // No attachment has this number.
        address(2_000_000_000),
        // No list may have this one.
        address(4_000_000_000),
    ];
    let none = Err(BackendError::NotFound);
    let expected = [Ok(file), none.clone(), Ok(file), Ok(file), none.clone(), none];
    let ask = |backend: &LocalBackend| wait(backend.pictures(task, addresses.clone())).unwrap();
    assert_eq!(ask(&backend), expected);
    assert_eq!(asked(&bench), 1, "one request for all of them");
    assert_eq!(ask(&backend), expected);
    assert_eq!(asked(&bench), 1, "the answer is kept, also about the unknown one");
    // With the notes, which are smaller, it was fetched ahead.
    wait_for_files(&bench, 2);
    wait(accounts.close()).unwrap();
    drop((accounts, backend));

    bench.disconnect();
    let (_accounts, backend) = bench.start();
    let offline = Err(BackendError::Offline);
    let expected = [&expected[..4], &[offline], &expected[5..]].concat();
    assert_eq!(ask(&backend), expected, "what is known does not depend on what is not");
    wait(backend.attachment_file(file)).unwrap();
}

#[test]
fn cap_task_detail__pictures_of_another_task_are_not_shown() {
    let bench = Bench::new();
    let (other, title) = {
        let sim = bench.sim();
        let world = sim.world();
        let mut tasks = world.tasks().into_iter().filter(|task| task.id != bench.ids.sand);
        let task = tasks.next().unwrap();
        (task.id, task.title.unwrap())
    };
    let file = bench.sim().outside().attach(&other, "plan.png", 1000).unwrap();
    let (_accounts, backend) = bench.synced();
    let (task, _) = notes(&backend, &bench);
    let address = vec![address(attachment_number(&file).unwrap())];
    assert_eq!(
        wait(backend.pictures(task, address)).unwrap(),
        [Err(BackendError::NotFound)],
        "it is on {title}"
    );
}

#[test]
fn a_failure_to_ask_about_a_picture_is_told_and_not_kept() {
    let mut bench = Bench::new();
    let number = attachment_number(&attach(&bench, "tides.png", 1000)).unwrap();
    let (_accounts, backend) = bench.synced();
    let task = open_sand(&backend, &bench);
    let file = named(&backend, task, "tides.png");
    let ask = || wait(backend.pictures(task, vec![address(number)])).unwrap();
    let sim = bench.disconnect();
    assert_eq!(ask(), [Err(BackendError::Offline)]);
    bench.reconnect(sim);
    wait_for_quiet(&bench, &backend);
    bench.sim().faults().next(Fault::TooManyRequests { retry_after: None });
    assert!(matches!(ask()[..], [Err(BackendError::Invalid(_))]), "nor what Wrike put off");
    assert_eq!(ask(), [Ok(file)]);
}

#[test]
fn a_picture_that_is_known_does_not_wait_for_a_new_one() {
    let bench = Bench::new();
    let [old, new] = ["old.png", "new.png"]
        .map(|name| address(attachment_number(&attach(&bench, name, 1000)).unwrap()));
    let (_accounts, backend) = bench.synced();
    let task = open_sand(&backend, &bench);
    let file = named(&backend, task, "old.png");
    assert_eq!(wait(backend.pictures(task, vec![old.clone()])).unwrap(), [Ok(file)]);
    wait_for_quiet(&bench, &backend);
    bench.sim().faults().next(Fault::Slow(Duration::from_secs(6)));
    let start = Instant::now();
    let found = wait(backend.pictures(task, vec![new.clone(), old])).unwrap();
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    assert_eq!(found, [Err(BackendError::Offline), Ok(file)]);
    assert!(matches!(wait(backend.pictures(task, vec![new])).unwrap()[..], [Ok(_)]));
}
