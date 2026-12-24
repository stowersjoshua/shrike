//! Links about which the user is asked.

use super::*;

/// Somebody has moved the other task, so that Wrike would move one of them.
#[test]
fn cap_undo__links_that_would_move_a_task_ask_first() {
    for how in [Resolution::Discard, Resolution::UseMine] {
        let (mut run, ids) = at_rest();
        let receipt = delete(&mut run, &[&ids.sand]);
        run.pass(60);
        let day = date(2026, 3, 2);
        run.sim.outside().set_dates(&ids.paint, Dates::span(day, day)).unwrap();
        assert!(run.undo(receipt.undo));
        run.pass(180);
        assert_eq!(start_of(&run, &ids.paint), day);
        assert_eq!(in_wrike(&run), [second(&ids)]);
        let [item] = run.attention().try_into().unwrap();
        assert!(matches!(&item.edit, Edit::AddLink { lag: 480, .. }), "{item:?}");
        let Problem::Rejected { message } = &item.problem else { panic!("{item:?}") };
        assert!(message.contains("move “Paint the hull”"), "{message}");
        assert!(run.resolve(item.id, how));
        run.pass(180);
        assert!(run.attention().is_empty() && run.pending() == 0);
        if how == Resolution::Discard {
            assert_eq!(start_of(&run, &ids.paint), day);
            assert_eq!(in_wrike(&run), [second(&ids)]);
        } else {
            assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 3), "the user said so");
            assert_eq!(in_wrike(&run), [first(&ids), second(&ids)]);
        }
    }
}

/// Refusals show up like those of a link that the user has just made.
#[test]
fn cap_undo__links_that_wrike_refuses_are_shown_to_the_user() {
    let (mut run, ids) = at_rest();
    let receipt = delete(&mut run, &[&ids.sand]);
    run.pass(60);
    run.disturb = Some(Box::new(|request| {
        makes_link(request).then_some(Fault::ServerError { code: 403, applied: false })
    }));
    assert!(run.undo(receipt.undo));
    run.pass(180);
    let [item] = run.attention().try_into().unwrap();
    assert!(matches!(&item.problem, Problem::Rejected { message } if message.contains("refused")));
    run.disturb = None;
    assert!(run.resolve(item.id, Resolution::UseMine));
    run.pass(180);
    assert_eq!(in_wrike(&run), [first(&ids), second(&ids)]);
    assert!(run.attention().is_empty() && run.pending() == 0);
}

/// Wrike no longer names the link, and never says what became of it.
#[test]
fn cap_undo__links_in_doubt_do_not_stop_a_deletion_forever() {
    let (mut run, ids) = at_rest();
    let link = run.view().remote_id(store::Entity::Link(links_of(&run, &ids.sand)[0].0));
    run.disturb = Some(Box::new(|request| {
        matches!(request, Request::GetDependencies { .. })
            .then_some(Fault::ServerError { code: 500, applied: false })
    }));
    run.sim.outside().unlink(&link.unwrap().unwrap()).unwrap();
    run.open(&ids.sand);
    run.pass(20);
    delete(&mut run, &[&ids.sand]);
    run.pass(2 * 3600);
    assert!(run.sim.world().task(&ids.sand).unwrap().scope.unwrap().is_deleted());
    assert!(run.attention().is_empty() && run.pending() == 0);
}

/// Every request counts, and none of them would say anything new.
#[test]
fn cap_undo__links_in_doubt_do_not_make_the_engine_read_a_task_over_and_over() {
    let (mut run, ids) = at_rest();
    let link = run.view().remote_id(store::Entity::Link(links_of(&run, &ids.sand)[0].0));
    run.disturb = Some(Box::new(|request| {
        matches!(request, Request::GetDependencies { .. })
            .then_some(Fault::ServerError { code: 500, applied: false })
    }));
    run.sim.outside().unlink(&link.unwrap().unwrap()).unwrap();
    run.open(&ids.sand);
    run.pass(20);
    delete(&mut run, &[&ids.sand]);
    run.sent.clear();
    run.pass(300);
    assert_eq!(run.pending(), 1, "nobody knows yet whether the link is there");
    let reads = count(&run, |request| matches!(request, Request::GetTasks { .. }));
    assert!(reads < 10, "{reads} reads in five minutes");
}

/// Wrike is about to move the other task along with one that the user has just moved.
#[test]
fn cap_undo__links_wait_until_moved_tasks_are_at_rest() {
    let (mut run, ids) = at_rest();
    let day = date(2026, 3, 5);
    run.sim.outside().set_dates(&ids.buy_paint, Dates::span(day, day)).unwrap();
    run.sim.outside().link(&ids.buy_paint, &ids.launch).unwrap();
    run.open(&ids.buy_paint);
    run.pass(1200);
    let receipt = delete(&mut run, &[&ids.buy_paint]);
    run.pass(60);
    run.sim.quirks().cascade_delay = std::time::Duration::from_secs(12);
    let calendar = run.view().catalog().unwrap().calendar.clone();
    let schedule = run.task(&ids.paint).unwrap().schedule;
    run.submit(Edit::SetSchedule(run.id(&ids.paint), calendar.move_by(schedule, -1)));
    run.pass(1);
    assert!(run.undo(receipt.undo));
    run.pass(300);
    assert_eq!(start_of(&run, &ids.launch), day, "before the end of the task that came back");
    assert_eq!(in_wrike(&run).len(), 2, "so the user has to decide");
    assert_eq!(run.attention().len(), 1);
}

/// Nobody has read which links the task still had when the colleague deleted it.
#[test]
fn cap_undo__links_are_a_question_if_a_colleague_deleted_the_task_first() {
    for is_known in [false, true] {
        let (mut run, ids) = at_rest();
        run.offline = true;
        run.sim.outside().delete_task(&ids.sand).unwrap();
        let receipt = delete(&mut run, &[&ids.sand]);
        run.offline = false;
        run.step(Input::Network(true));
        run.pass(if is_known { 1200 } else { 60 });
        assert_eq!(run.pending(), 0);
        assert!(run.undo(receipt.undo));
        run.pass(180);
        assert_eq!(in_wrike(&run), [second(&ids)], "not without the user");
        let [item] = run.attention().try_into().unwrap();
        assert!(matches!(&item.edit, Edit::AddLink { lag: 480, .. }), "{item:?}");
        let Problem::Rejected { message } = &item.problem else { panic!("{item:?}") };
        assert!(message.contains("it is not certain that nobody else has removed it"), "{message}");
        assert!(run.resolve(item.id, Resolution::UseMine));
        run.pass(180);
        assert_eq!(in_wrike(&run), [first(&ids), second(&ids)]);
        assert!(run.attention().is_empty() && run.pending() == 0);
        nothing_moved(&run, &ids);
    }
}

/// A folder that comes back brings along what was deleted in it before, but not the links.
#[test]
fn cap_undo__links_are_a_question_if_the_task_came_back_with_its_folder() {
    let (mut run, ids) = at_rest();
    let folder = run.sim.outside().create_folder(&ids.boatyard, "Rigging").unwrap();
    run.step(Input::SyncNow);
    run.pass(1200);
    let [folder, old] =
        [&folder, &ids.boatyard].map(|id| run.view().folder_by_remote(id).unwrap().unwrap());
    let launch = run.id(&ids.launch);
    run.try_submit_all(vec![Edit::AddFolder(launch, folder), Edit::RemoveFolder(launch, old)])
        .unwrap();
    run.pass(60);
    let task = delete(&mut run, &[&ids.launch]);
    run.pass(60);
    let folder = run.submit(Edit::DeleteFolder(folder));
    run.pass(180);
    assert!(run.undo(folder.undo));
    run.pass(1200);
    assert!(run.view().task(launch).unwrap().is_some(), "it is back");
    assert!(run.undo(task.undo));
    run.pass(180);
    assert_eq!(in_wrike(&run), [first(&ids)]);
    let [item] = run.attention().try_into().unwrap();
    assert!(matches!(item.edit, Edit::AddLink { .. }), "{item:?}");
    assert!(run.resolve(item.id, Resolution::UseMine));
    run.pass(180);
    assert_eq!(in_wrike(&run), [first(&ids), second(&ids)]);
    assert!(run.attention().is_empty() && run.pending() == 0);
}

/// The request never reached Wrike, so it has cut nothing. While the application is offline, the user
/// takes the deletion back and a colleague removes the link.
#[test]
fn cap_undo__links_of_a_deletion_that_never_arrived_stay_as_they_are_in_wrike() {
    for is_removed in [false, true] {
        let (mut run, ids) = at_rest();
        run.disturb = Some(Box::new(|request| {
            matches!(request, Request::DeleteTask { .. }).then_some(Fault::RequestLost)
        }));
        let receipt = delete(&mut run, &[&ids.sand]);
        while count(&run, |request| matches!(request, Request::DeleteTask { .. })) == 0 {
            run.pass_for(SignedDuration::from_millis(100));
        }
        run.offline = true;
        run.disturb = None;
        run.pass(60);
        assert!(run.undo(receipt.undo));
        run.pass(3600);
        if is_removed {
            run.sim.outside().unlink(&ids.sand_then_paint).unwrap();
        }
        run.offline = false;
        run.step(Input::Network(true));
        run.pass(600);
        assert_eq!(count(&run, makes_link), 0);
        assert_eq!(in_wrike(&run).len(), if is_removed { 1 } else { 2 });
        assert_eq!(links_of(&run, &ids.paint).len(), if is_removed { 1 } else { 2 });
        assert!(run.attention().is_empty() && run.pending() == 0, "{:?}", run.attention());
        run.check();
    }
}

/// A colleague restores a subtask that the user has deleted, and removes the link that Wrike brought
/// back. That the user once restored the parent task has nothing to do with it.
#[test]
fn cap_undo__links_are_a_question_although_the_parent_task_was_restored_before() {
    for with_parent in [false, true] {
        let (mut run, ids) = at_rest();
        let days = Dates::span(date(2026, 3, 2), date(2026, 3, 3));
        run.sim.outside().set_dates(&ids.buy_paint, days).unwrap();
        run.sim.outside().link(&ids.buy_paint, &ids.launch).unwrap();
        run.open(&ids.buy_paint);
        run.pass(1200);
        if with_parent {
            let parent = delete(&mut run, &[&ids.paint]);
            run.pass(60);
            assert!(run.undo(parent.undo));
            run.pass(1200);
            agree(&mut run, 1);
        }
        let own = delete(&mut run, &[&ids.buy_paint]);
        run.pass(60);
        run.sim.quirks().restore_brings_relations = true;
        run.sim.outside().restore_task(&ids.buy_paint).unwrap();
        run.pass(1200);
        let is_its = |link: &wire::Dependency| link.predecessor_id.as_ref() == Some(&ids.buy_paint);
        let link =
            run.sim.world().dependencies().iter().find(|link| is_its(link)).unwrap().id.clone();
        run.sim.outside().unlink(&link).unwrap();
        run.pass(1200);
        run.sent.clear();
        assert!(run.undo(own.undo));
        run.pass(600);
        assert_eq!(count(&run, makes_link), 0, "{with_parent}");
        assert_eq!(questions(&run).len(), 1, "{with_parent}");
    }
}

/// The question was only whether the link is still wanted. By the time of the answer, a colleague has
/// moved a task, so that the link would move it back.
#[test]
fn cap_undo__links_ask_again_if_the_answer_did_not_know_that_a_task_moves() {
    let (mut run, ids) = at_rest();
    run.offline = true;
    run.sim.outside().delete_task(&ids.sand).unwrap();
    let receipt = delete(&mut run, &[&ids.sand]);
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(60);
    assert!(run.undo(receipt.undo));
    run.pass(180);
    let [text] = questions(&run).try_into().unwrap();
    assert!(!text.contains("would move"), "{text}");
    let day = date(2026, 3, 2);
    run.sim.outside().set_dates(&ids.paint, Dates::span(day, day)).unwrap();
    run.pass(1200);
    let [item] = run.attention().try_into().unwrap();
    assert!(run.resolve(item.id, Resolution::UseMine));
    run.pass(600);
    assert_eq!(start_of(&run, &ids.paint), day);
    let [text] = questions(&run).try_into().unwrap();
    assert!(text.contains("would move “Paint the hull”"), "{text}");
    assert!(!text.contains("somebody else"), "that is answered: {text}");
    agree(&mut run, 1);
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 3), "the user said so");
}

/// Both tasks are deleted. The user takes back one deletion, and a colleague restores the other task.
#[test]
fn cap_undo__links_are_a_question_if_a_colleague_restores_the_other_task() {
    for by_user in [0, 1] {
        let (mut run, ids) = at_rest();
        let tasks = [&ids.sand, &ids.paint];
        let receipts = tasks.map(|task| {
            let receipt = delete(&mut run, &[task]);
            run.pass(60);
            receipt
        });
        assert!(run.undo(receipts[by_user].undo));
        run.pass(300);
        let before = questions(&run);
        assert!(before.is_empty(), "{before:?}");
        run.sim.outside().restore_task(tasks[1 - by_user]).unwrap();
        run.pass(3 * 3600);
        assert_eq!(count(&run, makes_link), by_user, "only the one that is no question");
        let texts = questions(&run);
        assert!(texts.iter().any(|text| text.contains("from “Sand the hull” to “Paint the hull”")));
        assert_eq!(texts.len(), 1, "{texts:?}");
        agree(&mut run, 1);
        assert!(in_wrike(&run).contains(&first(&ids)));
        run.check();
    }
}

/// A colleague has put the second task before the first one, in spite of the link.
#[test]
fn cap_undo__links_that_never_fitted_are_not_blamed_on_a_change() {
    let (mut run, ids) = at_rest();
    let day = date(2026, 3, 2);
    run.sim.outside().set_dates(&ids.paint, Dates::span(day, day)).unwrap();
    run.pass(1200);
    let receipt = delete(&mut run, &[&ids.sand]);
    run.pass(60);
    assert!(run.undo(receipt.undo));
    run.pass(300);
    let expected = "The link from “Sand the hull” to “Paint the hull” was not made again with its \
        task: Wrike would move “Paint the hull” to make it fit. Try again if you want it back, or \
        discard it.";
    assert_eq!(questions(&run), [expected]);
}

/// Two questions about one task name the other task of each link.
#[test]
fn cap_undo__links_in_doubt_can_be_told_apart() {
    let (mut run, ids) = at_rest();
    run.offline = true;
    run.sim.outside().delete_task(&ids.paint).unwrap();
    let receipt = delete(&mut run, &[&ids.paint]);
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(60);
    assert!(run.undo(receipt.undo));
    run.pass(300);
    let texts = questions(&run);
    for name in ["from “Sand the hull” to “Paint the hull”", "from “Paint the hull” to “Launch”"]
    {
        assert_eq!(texts.iter().filter(|text| text.contains(name)).count(), 1, "{texts:?}");
    }
}

/// The task is back, and before the application sees whether its links are as well, it is offline for
/// an hour. Meanwhile a colleague removes the link that Wrike brought back, or makes one and removes
/// it.
#[test]
fn cap_undo__links_are_a_question_if_nobody_could_look_for_long() {
    for brings_back in [false, true] {
        let (mut run, ids) = at_rest();
        run.sim.quirks().restore_brings_relations = brings_back;
        let receipt = delete(&mut run, &[&ids.sand]);
        run.pass(60);
        run.sent.clear();
        assert!(run.undo(receipt.undo));
        let restores = |edit: &store::Intent| {
            matches!(edit.edit, Edit::RestoreTask(_)) && edit.state.is_live()
        };
        while run.edits().iter().any(restores) {
            run.pass_for(SignedDuration::from_millis(50));
        }
        run.offline = true;
        run.pass(3600);
        if !brings_back {
            run.sim.outside().link(&ids.sand, &ids.paint).unwrap();
        }
        let is_its = |link: &wire::Dependency| link.predecessor_id.as_ref() == Some(&ids.sand);
        let link =
            run.sim.world().dependencies().iter().find(|link| is_its(link)).unwrap().id.clone();
        run.sim.outside().unlink(&link).unwrap();
        run.offline = false;
        run.step(Input::Network(true));
        run.pass(600);
        assert_eq!(count(&run, makes_link), 0, "{brings_back}");
        assert_eq!(questions(&run).len(), 1, "{brings_back}");
    }
}

/// Deletes a task, undoes that, and stops when Wrike has said that the task is back.
fn back_without_its_links() -> (Run, SmallWorld) {
    let (mut run, ids) = at_rest();
    let receipt = delete(&mut run, &[&ids.sand]);
    run.pass(60);
    run.sent.clear();
    assert!(run.undo(receipt.undo));
    let restores =
        |edit: &store::Intent| matches!(edit.edit, Edit::RestoreTask(_)) && edit.state.is_live();
    while run.edits().iter().any(restores) {
        run.pass_for(SignedDuration::from_millis(50));
    }
    assert_eq!(count(&run, makes_link), 0);
    (run, ids)
}

/// Hours after the restore the clock says that it is earlier than that. Somebody has set it, while the
/// application was running or closed. Meanwhile a colleague has made the link and removed it.
#[test]
fn cap_undo__links_are_a_question_after_hours_although_the_clock_was_set_back() {
    for is_closed in [false, true] {
        let (mut run, ids) = back_without_its_links();
        run.offline = true;
        run.pass(3 * 3600);
        let link = run.sim.outside().link(&ids.sand, &ids.paint).unwrap();
        run.sim.outside().unlink(&link).unwrap();
        let back = SignedDuration::from_hours(-33);
        if is_closed {
            run.clock_ahead = back;
            run.crash();
        } else {
            run.set_clock(back);
        }
        run.offline = false;
        run.step(Input::Network(true));
        run.pass(600);
        assert_eq!(count(&run, makes_link), 0, "{is_closed}");
        assert_eq!(questions(&run).len(), 1, "{is_closed}");
    }
}

/// The clock is set right after the restore. That is no reason to ask.
#[test]
fn cap_undo__links_need_no_question_because_the_clock_was_set() {
    for minutes in [-90, 90] {
        let (mut run, ids) = back_without_its_links();
        run.set_clock(SignedDuration::from_mins(minutes));
        run.pass(180);
        assert!(run.attention().is_empty(), "{minutes}: {:?}", questions(&run));
        assert_eq!(in_wrike(&run), [first(&ids), second(&ids)], "{minutes}");
    }
}

/// Wrike's answer to the restore names the link. A moment later a colleague removes it.
#[test]
fn cap_undo__links_that_wrike_brought_back_and_somebody_removed_are_a_question() {
    let (mut run, ids) = at_rest();
    run.sim.quirks().restore_brings_relations = true;
    let receipt = delete(&mut run, &[&ids.sand]);
    run.pass(60);
    run.sent.clear();
    assert!(run.undo(receipt.undo));
    let is_its = |link: &wire::Dependency| link.predecessor_id.as_ref() == Some(&ids.sand);
    let find =
        |run: &Run| run.sim.world().dependencies().iter().find(|l| is_its(l)).map(|l| l.id.clone());
    while find(&run).is_none() {
        run.pass_for(SignedDuration::from_millis(50));
    }
    let link = find(&run).unwrap();
    run.sim.outside().unlink(&link).unwrap();
    run.pass(600);
    assert_eq!(count(&run, makes_link), 0);
    assert_eq!(questions(&run).len(), 1);
}

/// Wrike deletes the task but answers with an error, and a colleague restores it before anybody
/// looks. Then there is a question about the deletion. The user takes it back, or first lets it go
/// once more, when there is no link to cut any more.
#[test]
fn cap_undo__links_are_a_question_if_the_deletion_arrived_in_spite_of_an_error() {
    for is_repeated in [false, true] {
        let (mut run, ids) = at_rest();
        run.disturb = Some(Box::new(|request| {
            let fault = Fault::ServerError { code: 500, applied: true };
            matches!(request, Request::DeleteTask { .. }).then_some(fault)
        }));
        let receipt = delete(&mut run, &[&ids.sand]);
        while !run.sent.iter().any(|sent| matches!(sent.request, Request::DeleteTask { .. })) {
            run.pass_for(SignedDuration::from_millis(50));
        }
        assert!(run.sim.world().task(&ids.sand).unwrap().scope.unwrap().is_deleted());
        run.sim.outside().restore_task(&ids.sand).unwrap();
        run.disturb = None;
        run.pass(600);
        let asked = run.attention();
        assert_eq!(asked.len(), 1);
        if is_repeated {
            assert!(run.resolve(asked[0].id, Resolution::UseMine));
            run.pass(60);
            assert!(run.sim.world().task(&ids.sand).unwrap().scope.unwrap().is_deleted());
        }
        assert!(run.undo(receipt.undo));
        run.pass(600);
        assert_eq!(count(&run, makes_link), 0);
        assert_eq!(questions(&run).len(), 1, "{:#?}", run.edits());
    }
}

/// The deletion never arrives and is taken back, and the user changes the link. Meanwhile a colleague
/// has removed it. What the user has changed is not thrown away without a word.
#[test]
fn cap_undo__links_that_the_user_changed_since_are_a_question_if_they_are_gone() {
    let (mut run, ids) = at_rest();
    run.disturb = Some(Box::new(|request| {
        matches!(request, Request::DeleteTask { .. }).then_some(Fault::RequestLost)
    }));
    let link = links_of(&run, &ids.sand)[0].0;
    let receipt = delete(&mut run, &[&ids.sand]);
    while !run.sent.iter().any(|sent| matches!(sent.request, Request::DeleteTask { .. })) {
        run.pass_for(SignedDuration::from_millis(100));
    }
    run.offline = true;
    run.disturb = None;
    run.pass(60);
    assert!(run.undo(receipt.undo));
    run.submit(Edit::ChangeLink { link, kind: LinkKind::StartToStart, lag: 960 });
    run.sim.outside().unlink(&ids.sand_then_paint).unwrap();
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(900);
    assert_eq!(questions(&run).len(), 1);
    assert_eq!(in_wrike(&run), [second(&ids)], "not without the user");
}

/// The user takes a deletion back and makes it again before Wrike has heard of that. Later a colleague
/// restores the task. Nobody has asked for the links then.
#[test]
fn cap_undo__links_that_nobody_wants_back_any_more_are_no_question() {
    let (mut run, ids) = at_rest();
    let receipt = delete(&mut run, &[&ids.sand]);
    run.pass(60);
    run.offline = true;
    let undone = take_back(&mut run, &receipt);
    take_back(&mut run, &undone);
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(60);
    run.sim.outside().restore_task(&ids.sand).unwrap();
    run.pass(1800);
    assert!(run.attention().is_empty(), "{:?}", run.attention());
    assert_eq!(in_wrike(&run), [second(&ids)]);

    // But they come back if the user changes their mind once more.
    let (mut run, ids) = at_rest();
    let receipt = delete(&mut run, &[&ids.sand]);
    run.pass(60);
    run.offline = true;
    let undone = take_back(&mut run, &receipt);
    let again = take_back(&mut run, &undone);
    take_back(&mut run, &again);
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(180);
    assert!(run.attention().is_empty(), "{:?}", run.attention());
    assert_eq!(in_wrike(&run), [first(&ids), second(&ids)]);
}

fn until_nothing_is_live(run: &mut Run, is_it: impl Fn(&Edit) -> bool) {
    while run.edits().iter().any(|edit| is_it(&edit.edit) && edit.state.is_live()) {
        run.pass_for(SignedDuration::from_millis(50));
    }
}

/// Whether the application has asked Wrike to link the first two tasks.
fn made_first(run: &Run, ids: &SmallWorld) -> bool {
    in_wrike(run).iter().any(|link| link.0 == ids.sand && link.1 == ids.paint)
}

/// There is a question whether a link is still wanted, because both tasks were there for an hour that
/// nobody saw, and in it a colleague has linked the tasks and removed that again. The user does not
/// answer, but deletes one task and takes that back, and then the other one.
#[test]
fn cap_undo__links_stay_a_question_if_both_tasks_are_deleted_in_turn() {
    let (mut run, ids) = at_rest();
    let receipt = delete(&mut run, &[&ids.sand]);
    run.pass(60);
    assert!(run.undo(receipt.undo));
    until_nothing_is_live(&mut run, |edit| matches!(edit, Edit::RestoreTask(_)));
    run.offline = true;
    run.pass(3600);
    let link = run.sim.outside().link(&ids.sand, &ids.paint).unwrap();
    run.sim.outside().unlink(&link).unwrap();
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(600);
    assert_eq!(questions(&run).len(), 1);
    assert!(!made_first(&run, &ids));
    for (task, name) in [(&ids.paint, "the second task"), (&ids.sand, "the first task")] {
        let receipt = delete(&mut run, &[task]);
        run.pass(60);
        assert!(run.undo(receipt.undo));
        run.pass(180);
        assert!(!made_first(&run, &ids), "made without an answer after {name}");
        assert_eq!(questions(&run).len(), 1, "after {name}");
    }
}

/// The deletion of the second task cannot leave for a while, because Wrike does not show one of its
/// links. Meanwhile the first task is back, so that both are there in Wrike, and a colleague links them
/// and removes that again.
#[test]
fn cap_undo__links_are_a_question_if_a_deletion_left_late_and_both_tasks_were_there() {
    let (mut run, ids) = at_rest();
    let first = delete(&mut run, &[&ids.sand]);
    run.pass(60);
    let other = links_of(&run, &ids.launch)[0].0;
    let other = run.view().remote_id(store::Entity::Link(other)).unwrap().unwrap();
    run.disturb = Some(Box::new(|request| {
        matches!(request, Request::GetDependencies { .. })
            .then_some(Fault::ServerError { code: 500, applied: false })
    }));
    run.sim.outside().unlink(&other).unwrap();
    run.open(&ids.paint);
    run.pass(20);
    let second = delete(&mut run, &[&ids.paint]);
    run.pass(5);
    assert!(run.undo(first.undo));
    run.pass(900);
    let is_there =
        |run: &Run, id: &Id| !run.sim.world().task(id).unwrap().scope.unwrap().is_deleted();
    assert!(is_there(&run, &ids.sand) && is_there(&run, &ids.paint), "both are there");
    let link = run.sim.outside().link(&ids.sand, &ids.paint).unwrap();
    run.sim.outside().unlink(&link).unwrap();
    let mut waited = 900;
    while is_there(&run, &ids.paint) {
        run.pass(60);
        waited += 60;
        assert!(waited < 3 * 3600, "never deleted");
    }
    run.disturb = None;
    run.pass(60);
    assert!(run.undo(second.undo));
    run.pass(300);
    assert!(!made_first(&run, &ids), "made without a question, both were there for {waited} s");
    assert!(questions(&run).iter().any(|text| text.contains("from “Sand the hull”")));
}
