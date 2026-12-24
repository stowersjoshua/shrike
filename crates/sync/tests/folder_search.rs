//! New folders whose answers were lost are looked for together, and what is read about folders is read
//! only as often as needed.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

mod common;

use std::time::Duration;

use api::request::TaskScope;
use api::wire;
use api::{Id, Request};
use common::{Run, count, new_task_in};
use jiff::Timestamp;
use model::{Edit, FolderId, NewFolder, Problem, Resolution};
use sim::{Entity, Fault, SmallWorld};
use sync::{Input, Priority};

const BROKEN: Fault = Fault::ServerError { code: 500, applied: false };
const NOT_FOUND: Fault = Fault::ServerError { code: 404, applied: false };

fn world(page_size: u32) -> (Run, SmallWorld) {
    let (sim, ids) = sim::Sim::small();
    let mut options = sync::Options::new(1);
    options.page_size = page_size;
    let mut run = Run::new(sim, options);
    run.pass(300);
    run.sent.clear();
    (run, ids)
}

fn lid(run: &Run, remote: &Id) -> FolderId {
    run.view().folder_by_remote(remote).unwrap().unwrap()
}

fn make(run: &mut Run, parent: FolderId, title: &str) -> FolderId {
    run.submit(Edit::CreateFolder(NewFolder { title: title.into(), parent })).folders[0]
}

fn folders_with(run: &Run, title: &str) -> Vec<wire::Folder> {
    let mut folders = run.sim.world().folders();
    folders.retain(|folder| folder.title.as_deref() == Some(title));
    folders
}

fn is_new_folder(request: &Request) -> bool {
    matches!(request, Request::CreateFolder { .. })
}

fn is_whole_list(request: &Request) -> bool {
    let year_2000 = Timestamp::from_second(946_684_800).ok();
    matches!(request, Request::ListFolders { query, .. }
        if query.updated_date.as_ref().and_then(|range| range.start) == year_2000)
}

fn is_folder_list(request: &Request) -> bool {
    matches!(request, Request::ListFolders { .. })
}

fn questions(run: &Run) -> Vec<String> {
    let text = |problem| match problem {
        Problem::Rejected { message } => message,
        other => format!("{other:?}"),
    };
    run.attention().into_iter().map(|item| text(item.problem)).collect()
}

fn done(run: &mut Run) {
    assert_eq!(questions(run), Vec::<String>::new());
    assert_eq!(run.pending(), 0);
    run.settle();
    run.check();
}

/// The search for another folder fails at the moment. That says nothing about this one, which must be
/// looked for before it is sent again.
#[test]
fn trying_again_looks_first_although_the_search_for_another_one_fails() {
    let (mut run, ids) = world(100);
    let parent = lid(&run, &ids.boatyard);
    run.disturb = Some(Box::new(|request| is_folder_list(request).then_some(BROKEN)));
    run.sim.faults().next_write(Fault::AnswerLost);
    make(&mut run, parent, "Rigging");
    run.pass_until(3 * 3600, |run| run.attention().len() == 1);
    let [first] = run.attention().try_into().unwrap();
    run.sim.faults().next_write(Fault::AnswerLost);
    make(&mut run, parent, "Sails");
    run.pass(60);
    assert_eq!(run.attention().len(), 1, "only the first one");
    run.disturb = None;
    assert!(run.resolve(first.id, Resolution::UseMine));
    run.pass(400);
    assert_eq!(folders_with(&run, "Rigging").len(), 1, "made twice");
    assert_eq!(count(&run, is_new_folder), 2);
    done(&mut run);
}

/// Neither the list nor a look by id tells whose folder it is.
#[test]
fn a_folder_that_is_listed_but_not_shown_by_id_is_not_made_twice() {
    let (mut run, ids) = world(100);
    run.sim.quirks().folder_lists_tell_metadata = false;
    run.disturb = Some(Box::new(|r| matches!(r, Request::GetFolders { .. }).then_some(NOT_FOUND)));
    run.sim.faults().next_write(Fault::AnswerLost);
    let parent = lid(&run, &ids.boatyard);
    make(&mut run, parent, "Rigging");
    run.pass(600);
    assert_eq!(folders_with(&run, "Rigging").len(), 1, "made twice, {:?}", questions(&run));
    assert_eq!(run.attention().len(), 1, "the user decides");
}

/// The same with a second folder that could be ours as well and can be read.
#[test]
fn a_folder_that_is_listed_but_not_shown_by_id_next_to_another_one() {
    let (mut run, ids) = world(100);
    run.sim.quirks().folder_lists_tell_metadata = false;
    run.sim.faults().next_write(Fault::AnswerLost);
    let parent = lid(&run, &ids.boatyard);
    make(&mut run, parent, "Rigging");
    let made = run.sim.log().created(Entity::Folder)[0].clone();
    run.disturb = Some(Box::new(move |r| {
        matches!(r, Request::GetFolders { ids, .. } if ids.contains(&made)).then_some(NOT_FOUND)
    }));
    run.sim.outside().create_folder(&ids.garden, "Theirs").unwrap();
    run.pass(600);
    assert_eq!(folders_with(&run, "Rigging").len(), 1, "made twice, {:?}", questions(&run));
}

/// Nobody has looked for the second one for half an hour yet.
#[test]
fn a_folder_that_was_lost_just_now_is_not_given_up_with_an_old_one() {
    let (mut run, ids) = world(100);
    let parent = lid(&run, &ids.boatyard);
    run.disturb = Some(Box::new(|request| is_folder_list(request).then_some(BROKEN)));
    run.sim.faults().next_write(Fault::AnswerLost);
    make(&mut run, parent, "Rigging");
    run.pass(29 * 60);
    assert_eq!(run.attention().len(), 0);
    run.sim.faults().next_write(Fault::AnswerLost);
    make(&mut run, parent, "Sails");
    run.pass_until(3600, |run| !run.attention().is_empty());
    assert_eq!(run.attention().len(), 1, "{:?}", questions(&run));
}

/// A search that got stuck ends when all its edits are up to the user.
#[test]
fn an_old_search_that_is_stuck_does_not_keep_a_new_one_from_starting() {
    let (mut run, ids) = world(100);
    run.sim.quirks().folder_lists_tell_metadata = false;
    let parent = lid(&run, &ids.boatyard);
    run.sim.faults().next_write(Fault::AnswerLost);
    make(&mut run, parent, "Rigging");
    let made = run.sim.log().created(Entity::Folder)[0].clone();
    run.disturb = Some(Box::new(move |r| {
        matches!(r, Request::GetFolders { ids, .. } if ids.contains(&made)).then_some(BROKEN)
    }));
    run.pass_until(3 * 3600, |run| run.attention().len() == 1);
    // The folder that cannot be read is too old by then to be the next one.
    run.pass(25 * 3600);
    run.sim.faults().next_write(Fault::AnswerLost);
    make(&mut run, parent, "Sails");
    run.pass(2 * 3600);
    assert_eq!(folders_with(&run, "Sails").len(), 1);
    assert_eq!(run.pending(), 0, "it still waits");
    assert_eq!(run.attention().len(), 1, "{:?}", questions(&run));
}

/// Two folders with the same name in the same place. A folder without marks can be from both.
#[test]
fn twins_without_marks_arrive_once_each() {
    for faults in [
        [Fault::AnswerLost, Fault::RequestLost],
        [Fault::RequestLost, Fault::AnswerLost],
        [Fault::AnswerLost, Fault::AnswerLost],
        [Fault::RequestLost, Fault::RequestLost],
    ] {
        for page_size in [2, 100] {
            let (mut run, ids) = world(page_size);
            run.sim.quirks().folder_lists_tell_metadata = false;
            let parent = lid(&run, &ids.boatyard);
            for fault in faults {
                run.sim.faults().next_write(fault);
                make(&mut run, parent, "Rigging");
            }
            run.pass(400);
            let lost = faults.iter().filter(|fault| **fault == Fault::RequestLost).count();
            assert_eq!(folders_with(&run, "Rigging").len(), 2, "{faults:?}");
            assert_eq!(count(&run, is_new_folder), 2 + lost, "{faults:?}");
            done(&mut run);
        }
    }
}

/// The second one is lost at any time of the search for the first one, and with `crashes` the
/// application ends a little later.
fn staggered(crashes: bool) {
    for tells_marks in [true, false] {
        for wait in [0, 1, 2, 3, 5, 8, 19, 21, 40, 58, 61, 64, 70] {
            let (mut run, ids) = world(2);
            run.sim.quirks().folder_lists_tell_metadata = tells_marks;
            run.sim.quirks().list_delay = Duration::from_secs(10);
            let parent = lid(&run, &ids.boatyard);
            run.sim.faults().next_write(Fault::RequestLost);
            make(&mut run, parent, "Rigging");
            run.pass(wait);
            // Also the second attempt of the first one, if it leaves now.
            run.sim.faults().next_write(Fault::AnswerLost);
            let folder = make(&mut run, parent, "Sails");
            run.submit(new_task_in(folder, "Sew the jib"));
            run.pass(wait % 7);
            if crashes {
                run.crash();
            }
            run.pass(500);
            let what = format!("{wait} s, {tells_marks}, {crashes}");
            assert_eq!(folders_with(&run, "Rigging").len(), 1, "{what}");
            assert_eq!(folders_with(&run, "Sails").len(), 1, "{what}");
            assert_eq!(count(&run, is_new_folder), 3, "{what}");
            done(&mut run);
        }
    }
}

#[test]
fn a_second_one_that_is_lost_during_the_search_arrives_once() {
    staggered(false);
}

#[test]
fn a_second_one_that_is_lost_during_the_search_arrives_once_after_a_crash() {
    staggered(true);
}

/// Wrike refuses the token of a later page a few times.
#[test]
fn a_refused_page_token_starts_the_search_again() {
    let (mut run, ids) = world(2);
    let left = std::cell::Cell::new(3);
    run.disturb = Some(Box::new(move |request| {
        let has_token = matches!(request, Request::ListFolders { query, .. }
            if query.next_page_token.is_some());
        let refuses = has_token && left.get() > 0;
        left.set(left.get() - i32::from(refuses));
        refuses.then_some(Fault::ServerError { code: 400, applied: false })
    }));
    let parent = lid(&run, &ids.boatyard);
    for (title, fault) in [("Rigging", Fault::AnswerLost), ("Sails", Fault::RequestLost)] {
        run.sim.faults().next_write(fault);
        make(&mut run, parent, title);
    }
    run.pass(500);
    assert_eq!(count(&run, is_new_folder), 3);
    assert_eq!(folders_with(&run, "Rigging").len(), 1);
    assert_eq!(folders_with(&run, "Sails").len(), 1);
    done(&mut run);
}

/// One of the edits is taken back or given up while the search is on its way.
#[test]
fn undoing_one_during_the_search_does_not_harm_the_other() {
    for wait in [0, 1, 2, 4, 21, 61] {
        let (mut run, ids) = world(2);
        let parent = lid(&run, &ids.boatyard);
        run.sim.faults().next_write(Fault::AnswerLost);
        let folder = NewFolder { title: "Rigging".into(), parent };
        let first = run.submit(Edit::CreateFolder(folder));
        run.sim.faults().next_write(Fault::RequestLost);
        make(&mut run, parent, "Sails");
        run.pass(wait);
        assert!(run.undo(first.undo));
        run.pass(500);
        let live = |folder: &wire::Folder| folder.scope == Some(wire::ItemScope::WsFolder);
        assert_eq!(folders_with(&run, "Rigging").iter().filter(|f| live(f)).count(), 0);
        assert_eq!(folders_with(&run, "Sails").len(), 1, "after {wait} s");
        done(&mut run);
    }
}

/// While the user's deletion waits, a colleague deletes the folder and brings it back with a task.
/// Then the user gives the deletion up. `pause` is between the two steps of the colleague.
#[test]
fn a_folder_that_came_back_is_read_although_its_deletion_waited() {
    for pause in [0, 5, 90, 300] {
        for crashes in [false, true] {
            let (mut run, ids) = world(100);
            let target = run.sim.outside().create_folder(&ids.boatyard, "Rigging").unwrap();
            run.pass(300);
            let folder = lid(&run, &target);
            run.offline = true;
            run.submit(Edit::DeleteFolder(folder));
            let task = run.sim.outside().create_task(&target, "Sew the jib").unwrap();
            run.offline = false;
            run.step(Input::Network(true));
            run.pass_until(300, |run| run.attention().len() == 1);
            run.sim.outside().delete_folder(&target).unwrap();
            run.pass(pause);
            run.sim.outside().restore_folder(&target).unwrap();
            run.pass(10);
            if crashes {
                run.crash();
            }
            let what = format!("{pause} s, {crashes}");
            if let [item] = &run.attention()[..] {
                let id = item.id;
                assert!(run.resolve(id, Resolution::Discard), "{what}");
            }
            run.pass(400);
            assert!(run.view().catalog().unwrap().folders.contains_key(&folder), "{what}");
            assert!(run.task(&task).is_some(), "the task is missing, {what}");
        }
    }
}

/// Undo brings a deleted folder back while the list of all folders is being read, and the
/// application ends right after that. The wish to read everything again must survive.
#[test]
fn an_undone_deletion_is_read_also_after_a_crash() {
    for wait in 0..6 {
        let (mut run, ids) = world(1);
        let target = run.sim.outside().create_folder(&ids.boatyard, "Rigging").unwrap();
        run.pass(300);
        let folder = lid(&run, &target);
        let deletion = run.submit(Edit::DeleteFolder(folder));
        run.pass(60);
        run.step(Input::SyncNow);
        run.pass(wait);
        assert!(run.undo(deletion.undo));
        run.pass_until(60, |run| run.pending() == 0);
        run.sent.clear();
        run.crash();
        run.pass(120);
        assert!(count(&run, is_whole_list) > 0, "after {wait} s");
        assert!(run.view().catalog().unwrap().folders.contains_key(&folder));
        done(&mut run);
    }
}

/// Folders are lost one after the other, so the next search waits for more of them.
#[test]
fn searches_begin_at_least_20_seconds_apart() {
    let (mut run, ids) = world(100);
    let parent = lid(&run, &ids.boatyard);
    for title in ["Rigging", "Sails", "Ropes", "Anchors"] {
        // This answer comes at once, other than one that never comes.
        run.sim.faults().next_write(BROKEN);
        make(&mut run, parent, title);
        run.pass(4);
    }
    run.pass(300);
    let searches = run
        .sent
        .iter()
        .filter(|sent| sent.priority == Priority::Write && is_whole_list(&sent.request));
    let times: Vec<Timestamp> = searches.map(|sent| sent.at).collect();
    assert!(times.len() >= 2);
    for pair in times.windows(2) {
        let pause = pair[1].duration_since(pair[0]);
        assert!(pause.as_secs() >= 20, "{pause:?}");
    }
    done(&mut run);
}

/// The user moves the only task of a folder into a new one and deletes the old one. Wrike refuses the
/// new one, so the deletion waits. Returns the old folder and its task.
fn deletion_that_waits(run: &mut Run, ids: &SmallWorld, deletes: bool) -> (Id, Id) {
    let target = run.sim.outside().create_folder(&ids.boatyard, "Rigging").unwrap();
    let jib = run.sim.outside().create_task(&target, "Sew the jib").unwrap();
    run.pass(300);
    if deletes {
        let (task, from, parent) = (run.id(&jib), lid(run, &target), lid(run, &ids.garden));
        run.offline = true;
        let new = NewFolder { title: "Spring".into(), parent };
        let edits = vec![
            Edit::CreateFolder(new),
            Edit::RemoveFolder(task, from),
            Edit::AddFolder(task, FolderId::in_batch(0)),
        ];
        run.try_submit_all(edits).unwrap();
        run.submit(Edit::DeleteFolder(from));
        run.sim.outside().set_access(&ids.garden, Some(sim::Access::Read)).unwrap();
        run.offline = false;
        run.step(Input::Network(true));
        run.pass_until(60, |run| run.attention().len() == 1);
        assert!(!run.view().catalog().unwrap().folders.contains_key(&from));
    }
    run.pass(60);
    (target, jib)
}

/// The user has deleted it, but Wrike does not know that yet.
#[test]
fn a_folder_whose_deletion_waits_is_not_new() {
    let (mut run, ids) = world(100);
    let (target, _) = deletion_that_waits(&mut run, &ids, true);
    run.sent.clear();
    for number in 0..5 {
        // Every change brings the row of the folder again.
        run.sim.outside().rename_folder(&target, &format!("Rigging {number}")).unwrap();
        run.pass(120);
    }
    let scans = count(&run, |request| {
        matches!(request, Request::ListTasks { scope: TaskScope::Folder { id, .. }, .. }
            if *id == target)
    });
    let readings = count(&run, is_whole_list);
    assert!(scans == 0 && readings <= 1, "{scans} scans, {readings} readings of all folders");
}

/// While a deletion waits, a colleague deletes the folder with its task and brings both back.
fn comes_back(deletes: bool) {
    for wait in [0, 25, 50, 75, 100] {
        for pause in [0, 10, 70, 130, 200, 300] {
            let (mut run, ids) = world(100);
            let (target, jib) = deletion_that_waits(&mut run, &ids, deletes);
            run.pass(wait);
            run.sim.outside().delete_folder(&target).unwrap();
            run.pass(pause);
            run.sim.outside().restore_folder(&target).unwrap();
            run.pass(330);
            let task = run.view().task_by_remote(&jib).unwrap().unwrap();
            let is_here = run.view().server_task(task).unwrap().is_some();
            assert!(is_here, "the task is missing after {wait} and {pause} s");
            assert!(run.view().is_folder_here(lid(&run, &target)).unwrap());
        }
    }
}

#[test]
fn what_comes_back_during_a_waiting_deletion_is_read() {
    comes_back(true);
}

#[test]
fn what_comes_back_without_a_deletion_is_read() {
    comes_back(false);
}

/// A folder of a colleague makes us read all folders at once. While that takes
/// its time, tasks name a folder that the user may not see, which can wait for ten minutes.
#[test]
fn a_finished_list_settles_an_urgent_wish_although_others_came_since() {
    let (mut run, ids) = world(1);
    let hidden = run.sim.outside().create_folder(&ids.boatyard, "Secret").unwrap();
    let task = run.sim.outside().create_task(&ids.boatyard, "Sew the jib").unwrap();
    run.sim.outside().set_access(&hidden, Some(sim::Access::None)).unwrap();
    let change = api::request::TaskChange { add_parents: vec![hidden], ..Default::default() };
    let request = Request::UpdateTask { id: task.clone(), change };
    run.sim.outside().request(&request).unwrap();
    // Then changes are asked for every 15 seconds, and so while the list is being read.
    run.view_folder(&ids.boatyard);
    run.pass(1300);
    run.disturb = Some(Box::new(|request| {
        is_whole_list(request).then_some(Fault::Slow(Duration::from_secs(4)))
    }));
    run.sent.clear();
    run.sim.outside().create_folder(&ids.boatyard, "Theirs").unwrap();
    for number in 0..150 {
        run.sim.outside().set_title(&task, &format!("Sew the jib {number}")).unwrap();
        run.pass(4);
    }
    let first = |request: &Request| {
        is_whole_list(request)
            && matches!(request, Request::ListFolders { query, .. }
                if query.next_page_token.is_none())
    };
    let readings = count(&run, first);
    assert!((1..=3).contains(&readings), "{readings} readings of all folders");
}

/// While all folders are being read, one is shared again that was on an earlier page and that no check
/// for changes names. Another one is made that leads to the next reading. That wish must outlast the
/// first reading and a restart.
#[test]
fn a_wish_from_during_a_reading_is_kept_also_over_a_restart() {
    let is_shown = |run: &Run, id: &Id| {
        let folder = run.view().folder_by_remote(id).unwrap();
        folder.is_some_and(|id| run.view().catalog().unwrap().folders.contains_key(&id))
    };
    for crash_after in [None, Some(0), Some(20), Some(60), Some(100)] {
        let (mut run, ids) = world(1);
        let secret = ids.dinghy.clone();
        run.sim.outside().set_access(&secret, Some(sim::Access::None)).unwrap();
        run.pass(60);
        run.step(Input::SyncNow);
        run.pass(120);
        assert!(!is_shown(&run, &secret));
        run.view_folder(&ids.boatyard);
        run.disturb = Some(Box::new(|request| {
            is_whole_list(request).then_some(Fault::Slow(Duration::from_secs(20)))
        }));
        run.sent.clear();
        run.sim.outside().create_folder(&ids.boatyard, "First").unwrap();
        let pages = |run: &Run| count(run, is_whole_list);
        run.pass_until(200, |run| pages(run) > 0);
        let all = run.sim.world().folders().len();
        run.pass_until(400, |run| pages(run) + 4 > all);
        run.sim.outside().set_access(&secret, None).unwrap();
        run.sim.outside().create_folder(&ids.boatyard, "Second").unwrap();
        run.pass_until(70, |run| {
            let catalog = run.view().catalog().unwrap();
            catalog.folders.values().any(|folder| folder.title == "Second")
        });
        if let Some(more) = crash_after {
            run.pass(more);
            run.crash();
        }
        run.pass(600);
        assert!(is_shown(&run, &secret), "{crash_after:?}");
    }
}
