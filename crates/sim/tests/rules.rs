//! Wrike's rules one by one: first the documented and observed ones, then every switch in
//! [`Quirks`] both ways. Section numbers refer to `docs/research/wrike-api.md`.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]
#![expect(clippy::panic, reason = "an unexpected answer is a failed test")]

mod common;

use std::path::PathBuf;
use std::time::Duration;

use api::request::*;
use api::wire::{self, DatesType, ItemScope, RelationType, StatusGroup, TaskDates};
use api::{DateRange, Id, InstantRange, NetError, Reply, Request};
use common::*;
use jiff::ToSpan;
use jiff::civil::{DateTime, date};
use sim::{Access, Entity, Fault, Gone, LastParent, Quirks, RateLimit, Sim, SmallWorld, What};

const SECOND: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_secs(60);

/// The small world with one behavior changed.
fn small(change: impl FnOnce(&mut Quirks)) -> (Sim, SmallWorld) {
    let (mut sim, ids) = Sim::small();
    change(sim.quirks());
    sim.advance(MINUTE);
    (sim, ids)
}

/// Runs a check with a switch off and on.
fn both(set: fn(&mut Quirks, bool), check: impl Fn(Sim, SmallWorld, bool)) {
    for on in [false, true] {
        let (sim, ids) = small(|quirks| set(quirks, on));
        check(sim, ids, on);
    }
}

fn day(number: i8) -> jiff::civil::Date {
    date(2026, 3, number)
}

fn morning(number: i8) -> DateTime {
    day(number).at(9, 0, 0, 0)
}

fn evening(number: i8) -> DateTime {
    day(number).at(17, 0, 0, 0)
}

fn planned(start: DateTime, due: DateTime, duration: i64) -> TaskDates {
    TaskDates {
        kind: Some(DatesType::Planned),
        start: Some(start),
        due: Some(due),
        duration: Some(duration),
        work_on_weekends: None,
    }
}

fn milestone(due: DateTime) -> TaskDates {
    TaskDates { kind: Some(DatesType::Milestone), due: Some(due), ..Default::default() }
}

fn backlog(duration: Option<i64>) -> TaskDates {
    TaskDates { kind: Some(DatesType::Backlog), duration, ..Default::default() }
}

fn dates_of(sim: &Sim, id: &Id) -> TaskDates {
    task(sim, id).dates.unwrap()
}

/// Whether `updatedDate` is the present.
fn is_fresh(sim: &Sim, id: &Id) -> bool {
    task(sim, id).updated_date == Some(sim.now())
}

fn is_deleted(sim: &Sim, id: &Id) -> bool {
    task(sim, id).scope == Some(ItemScope::RbTask)
}

fn ids_of(tasks: &[wire::Task]) -> Vec<&Id> {
    tasks.iter().map(|task| &task.id).collect()
}

fn link_after(first: &Id, second: &Id) -> Request {
    let other = OtherEnd::Successor(second.clone());
    let relation_type = RelationType::FinishToStart;
    let dependency = NewDependency { other, relation_type, lag_time: 0 };
    Request::CreateDependency { of: Item::Task(first.clone()), dependency }
}

fn in_folder(id: &Id, descendants: bool, sub_tasks: bool) -> Request {
    let query = TaskQuery { sub_tasks, ..all_tasks() };
    Request::ListTasks { scope: TaskScope::Folder { id: id.clone(), descendants }, query }
}

fn comment_on(task: &Id, text: &str) -> Request {
    let comment = CommentText { text: text.into(), plain_text: None };
    Request::CreateComment { on: CommentTarget::Task(task.clone()), comment }
}

fn comments(reply: Reply) -> Vec<wire::Comment> {
    let Reply::Comments(comments) = reply else { panic!("expected comments, got {reply:?}") };
    comments
}

fn upload(sim: &mut Sim, to: UploadTarget) -> Result<wire::Attachment, NetError> {
    let request = Request::UploadAttachment { to, file_name: "a.txt".into(), source: "a".into() };
    match sim.exchange(&request, &mut Memory::default()).result? {
        Reply::Attachments(mut files) => Ok(files.remove(0)),
        other => panic!("expected a file, got {other:?}"),
    }
}

// Dates (section 8).

#[test]
fn dates_are_completed_as_documented_with_their_traps() {
    let sent =
        |kind, start, due, duration| Dates { kind, start, due, duration, work_on_weekends: None };
    let friday = Some(day(6).into());
    let monday = Some(day(9).into());
    let good = [
        // Days begin at 9:00 and end at 17:00, and a weekend is not work.
        (Dates::span(day(6), day(9)), planned(morning(6), evening(9), 960)),
        (Dates::span(day(4), day(4)), planned(morning(4), evening(4), 480)),
        (Dates::length(day(6), 960), planned(morning(6), evening(9), 960)),
        (Dates::length(day(6), 30), planned(morning(6), day(6).at(9, 30, 0, 0), 30)),
        // Times count exactly.
        (
            Dates::span(day(2).at(13, 0, 0, 0), day(3).at(13, 0, 0, 0)),
            planned(day(2).at(13, 0, 0, 0), day(3).at(13, 0, 0, 0), 480),
        ),
        (Dates::milestone(day(6)), milestone(evening(6))),
        (Dates::backlog(None), backlog(None)),
        (Dates::backlog(Some(960)), backlog(Some(960))),
        // Traps: a duration alone clears the dates, and a due date alone makes a milestone.
        (sent(None, None, None, Some(480)), backlog(Some(480))),
        (sent(Some(DatesType::Planned), None, monday, None), milestone(evening(9))),
    ];
    for (dates_sent, expected) in good {
        let (mut sim, ids) = Sim::small();
        sim.handle(&dates(&ids.sand, dates_sent.clone())).unwrap();
        assert_eq!(dates_of(&sim, &ids.sand), expected, "{dates_sent:?}");
    }
    let bad = [
        sent(None, None, None, None),
        sent(None, friday, None, None),
        sent(None, monday, friday, None),
        sent(None, None, friday, Some(480)),
        sent(None, friday, None, Some(-1)),
        sent(Some(DatesType::Milestone), friday, friday, None),
        sent(Some(DatesType::Backlog), friday, friday, None),
        Dates::milestone(date(1969, 12, 31)),
        Dates::milestone(date(2101, 1, 1)),
    ];
    for dates_sent in bad {
        let (mut sim, ids) = Sim::small();
        assert_eq!(code(sim.handle(&dates(&ids.sand, dates_sent.clone()))), 400, "{dates_sent:?}");
        assert!(sim.log().effects().is_empty());
    }
}

#[test]
fn quirk_due_beats_duration() {
    both(
        |quirks, on| quirks.due_beats_duration = on,
        |mut sim, ids, on| {
            let sent = Dates { duration: Some(480), ..Dates::span(day(2), day(4)) };
            sim.handle(&dates(&ids.oar_rack, sent)).unwrap();
            let expected = if on { (evening(4), 1440) } else { (evening(2), 480) };
            assert_eq!(dates_of(&sim, &ids.oar_rack), planned(morning(2), expected.0, expected.1));
        },
    );
}

#[test]
fn quirk_weekend_work_counts() {
    both(
        |quirks, on| quirks.weekend_work_counts = on,
        |mut sim, ids, on| {
            let sent = Dates::span(day(6), day(9)).with_work_on_weekends(true);
            sim.handle(&dates(&ids.oar_rack, sent)).unwrap();
            let expected = if on { 4 * 480 } else { 2 * 480 };
            assert_eq!(dates_of(&sim, &ids.oar_rack).duration, Some(expected));
        },
    );
}

/// A generated world, a person with days off, and the first of those days.
fn person_with_days_off(sim: &mut Sim) -> (Id, wire::UserExclusion) {
    let all = Request::ListUserExclusions(UserExclusionQuery::default());
    let Reply::UserExclusions(rows) = sim.handle(&all).unwrap() else { panic!("no exclusions") };
    let is_away = |row: &wire::UserExclusion| row.is_work_days == Some(false);
    let row = rows.into_iter().find(is_away).unwrap();
    (row.user_id.clone().unwrap(), row)
}

#[test]
fn quirks_of_personal_schedules() {
    for (applies, end_included) in [(false, true), (true, true), (true, false)] {
        let mut sim = Sim::generated(3, 300);
        sim.quirks().assignee_schedule_applies = applies;
        sim.quirks().exclusion_end_included = end_included;
        let (person, away) = person_with_days_off(&mut sim);
        let (first, last) = (away.from_date.unwrap(), away.to_date.unwrap());
        // One minute of work from the first day off ends on the first day that is worked.
        let task = NewTask {
            title: "Work".into(),
            responsibles: vec![person],
            dates: Some(Dates::length(first, 1)),
            ..Default::default()
        };
        let folder = sim.world().root_folder().clone();
        let made = tasks(sim.handle(&Request::CreateTask { folder, task }).unwrap()).remove(0);
        let due = made.dates.unwrap().due.unwrap().date();
        match (applies, end_included) {
            (true, true) => assert!(due > last, "{due} is in {first} to {last}"),
            (true, false) => assert!(due >= last && (first == last || due > first)),
            (false, _) => assert!(due <= first.saturating_add(3.days())),
        }
    }
}

// Links (sections 9 and 22).

#[test]
fn links_are_checked() {
    let (mut sim, ids) = Sim::small();
    let refused = [
        link_after(&ids.sand, &ids.sand),
        link_after(&ids.sand, &ids.paint),
        // The other way round would be a circle, here over two links.
        link_after(&ids.paint, &ids.sand),
        link_after(&ids.launch, &ids.sand),
        // Without dates, or with a milestone, nothing can start after the end of something.
        link_after(&ids.sand, &ids.beans),
        link_after(&ids.sand, &ids.launch),
        link_after(&ids.sand, &ids.old_plan),
    ];
    for request in refused {
        assert!(matches!(code(sim.handle(&request)), 400 | 403), "{request:?}");
    }
    assert!(sim.log().effects().is_empty());
}

#[test]
fn quirk_link_moves_successor() {
    both(
        |quirks, on| quirks.link_moves_successor = on,
        |mut sim, ids, on| {
            sim.outside().set_dates(&ids.oar_rack, Dates::span(day(3), day(3))).unwrap();
            sim.advance(MINUTE);
            // Painting ends on Thursday, so the rack could start on Friday.
            sim.handle(&link_after(&ids.paint, &ids.oar_rack)).unwrap();
            let expected = if on { 6 } else { 3 };
            assert_eq!(
                dates_of(&sim, &ids.oar_rack),
                planned(morning(expected), evening(expected), 480)
            );
            assert_eq!(is_fresh(&sim, &ids.oar_rack), on);
            assert!(!is_fresh(&sim, &ids.paint));

            // The same for a new lag.
            let change = DependencyChange {
                relation_type: RelationType::FinishToStart,
                lag_time: Some(960),
            };
            let id = ids.sand_then_paint.clone();
            sim.handle(&Request::UpdateDependency { id, change }).unwrap();
            let start = if on { morning(6) } else { morning(4) };
            assert_eq!(dates_of(&sim, &ids.paint).start, Some(start));
        },
    );
}

#[test]
fn quirk_unlink_bumps_tasks() {
    both(
        |quirks, on| quirks.unlink_bumps_tasks = on,
        |mut sim, ids, on| {
            let id = ids.sand_then_paint.clone();
            assert_eq!(sim.handle(&Request::DeleteDependency { id }), Ok(Reply::Deleted));
            assert_eq!(task(&sim, &ids.sand).dependency_ids, Some(vec![]));
            assert_eq!(is_fresh(&sim, &ids.sand), on);
            assert_eq!(is_fresh(&sim, &ids.paint), on);
        },
    );
}

#[test]
fn quirk_milestones_follow() {
    both(
        |quirks, on| quirks.milestones_follow = on,
        |mut sim, ids, on| {
            // Friday 6 plus one working day is Monday 9.
            sim.handle(&dates(&ids.paint, Dates::span(day(5), day(6)))).unwrap();
            let expected = if on { evening(9) } else { evening(6) };
            assert_eq!(dates_of(&sim, &ids.launch), milestone(expected));
            assert_eq!(is_fresh(&sim, &ids.launch), on);
        },
    );
}

#[test]
fn quirk_completed_tasks_follow() {
    both(
        |quirks, on| quirks.completed_tasks_follow = on,
        |mut sim, ids, on| {
            sim.outside().set_status(&ids.paint, &ids.done).unwrap();
            sim.handle(&dates(&ids.sand, Dates::span(day(3), day(4)))).unwrap();
            let expected = if on { morning(5) } else { morning(4) };
            assert_eq!(dates_of(&sim, &ids.paint).start, Some(expected));
        },
    );
}

// Reading by id (sections 3 and 4).

#[test]
fn one_bad_id_fails_the_whole_read() {
    let (mut sim, ids) = Sim::small();
    let good = tasks(sim.handle(&get(&[&ids.sand, &ids.paint, &ids.sand])).unwrap());
    assert_eq!(good.len(), 2);
    // Malformed, and the id of another kind.
    assert_eq!(code(sim.handle(&get(&[&ids.sand, &"nonsense".into()]))), 400);
    assert_eq!(code(sim.handle(&get(&[&ids.sand, &ids.dinghy]))), 400);
    // Deleted is fine, erased is not.
    sim.outside().delete_task(&ids.paint).unwrap();
    assert!(sim.handle(&get(&[&ids.sand, &ids.paint])).is_ok());
    sim.outside().erase_task(&ids.paint).unwrap();
    for (gone, expected) in
        [(Gone::NotFound, 404), (Gone::InvalidRequest, 400), (Gone::Forbidden, 403)]
    {
        sim.quirks().gone = gone;
        assert_eq!(code(sim.handle(&get(&[&ids.sand, &ids.paint]))), expected);
    }
    assert!(matches!(sim.handle(&get(&[])), Err(NetError::Invalid { .. })));
}

#[test]
fn too_many_ids_get_a_page_from_a_proxy() {
    let (mut sim, ids) = Sim::small();
    assert!(sim.handle(&get(&[&ids.sand; 500])).is_ok());
    let answer = sim.handle(&get(&[&ids.sand; 501]));
    assert!(matches!(answer, Err(NetError::Status { code: 400, error: None, .. })));
    let change = BulkTaskChange { custom_status: Some(ids.done.clone()), ..Default::default() };
    let bulk =
        |count| Request::UpdateTasks { ids: vec![ids.sand.clone(); count], change: change.clone() };
    assert_eq!(code(sim.handle(&bulk(101))), 400);
    assert!(sim.handle(&bulk(100)).is_ok());
}

// Lists (sections 5 to 7).

#[test]
fn subtasks_are_left_out_silently() {
    let (mut sim, ids) = Sim::small();
    let plain = list(TaskQuery { sub_tasks: false, ..all_tasks() });
    let without = tasks(sim.handle(&plain).unwrap());
    let with = tasks(sim.handle(&list(all_tasks())).unwrap());
    assert!(!ids_of(&without).contains(&&ids.buy_paint));
    assert!(ids_of(&with).contains(&&ids.buy_paint));
    // Below a folder, a subtask counts through its parent task.
    let below = tasks(sim.handle(&in_folder(&ids.dinghy, true, true)).unwrap());
    assert!(ids_of(&below).contains(&&ids.buy_paint));
    // The recycle bin is a folder of its own.
    assert!(!ids_of(&with).contains(&&ids.old_plan));
}

#[test]
fn quirk_subtasks_in_folder_need_asking() {
    both(
        |quirks, on| quirks.subtasks_in_folder_need_asking = on,
        |mut sim, ids, on| {
            // Now it is a subtask and also directly in the folder.
            let add = vec![ids.dinghy.clone()];
            let change = TaskChange { add_parents: add, ..Default::default() };
            sim.outside().request(&update(&ids.buy_paint, change)).unwrap();
            let found = tasks(sim.handle(&in_folder(&ids.dinghy, false, false)).unwrap());
            assert_eq!(ids_of(&found).contains(&&ids.buy_paint), !on);
        },
    );
}

#[test]
fn descendants_reach_into_folders_below() {
    let (mut sim, ids) = Sim::small();
    let direct = tasks(sim.handle(&in_folder(&ids.boatyard, false, true)).unwrap());
    let below = tasks(sim.handle(&in_folder(&ids.boatyard, true, true)).unwrap());
    assert!(direct.is_empty());
    // One that is in two folders comes once.
    assert_eq!(below.len(), 5);
}

#[test]
fn filters_and_order() {
    let (mut sim, ids) = Sim::small();
    let mut find = |query: TaskQuery| -> Vec<String> {
        let found = tasks(sim.handle(&list(query)).unwrap());
        found.into_iter().map(|task| task.title.unwrap()).collect()
    };
    let titles = |sort_order| TaskQuery {
        title: Some("HULL".into()),
        sort_field: Some(TaskSort::Title),
        sort_order: Some(sort_order),
        ..Default::default()
    };
    assert_eq!(find(titles(SortOrder::Ascending)), ["Paint the hull", "Sand the hull"]);
    assert_eq!(find(titles(SortOrder::Descending)), ["Sand the hull", "Paint the hull"]);
    let mine = TaskQuery { responsibles: vec![ids.me.clone()], ..Default::default() };
    assert_eq!(find(mine), ["Paint the hull"]);
    let done = TaskQuery { status: vec![StatusGroup::Completed], ..Default::default() };
    assert!(find(done).is_empty());
    let to_do = TaskQuery { custom_statuses: vec![ids.new.clone()], ..Default::default() };
    assert_eq!(find(to_do), ["Plant beans"]);
}

#[test]
fn a_page_token_is_an_offset_into_a_living_list_and_expires() {
    let query = |token: Option<String>| {
        list(TaskQuery { page_size: Some(2), next_page_token: token, ..all_tasks() })
    };
    let (mut sim, ids) = Sim::small();
    let Reply::Tasks(first) = sim.handle(&query(None)).unwrap() else { panic!("no tasks") };
    assert_eq!(ids_of(&first.items), [&ids.sand, &ids.paint]);

    // Something on the first page goes, everything moves up, and one is never seen.
    sim.outside().delete_task(&ids.sand).unwrap();
    let second = tasks(sim.handle(&query(first.next_page_token.clone())).unwrap());
    assert_eq!(ids_of(&second), [&ids.launch, &ids.oar_rack]);

    sim.advance(Duration::from_secs(3599));
    assert!(sim.handle(&query(first.next_page_token.clone())).is_ok());
    sim.advance(SECOND);
    assert_eq!(code(sim.handle(&query(first.next_page_token))), 400);
    assert_eq!(code(sim.handle(&query(Some("nonsense".into())))), 400);
    for size in [0, 1001] {
        let request = list(TaskQuery { page_size: Some(size), ..all_tasks() });
        assert_eq!(code(sim.handle(&request)), 400);
    }
}

#[test]
fn quirk_token_without_page_size() {
    for on in [false, true] {
        let mut sim = Sim::generated(1, 1500);
        sim.quirks().token_without_page_size = on;
        let request = list(TaskQuery { page_size: None, ..all_tasks() });
        let Reply::Tasks(page) = sim.handle(&request).unwrap() else { panic!("no tasks") };
        assert_eq!(page.items.len(), 1000);
        assert_eq!(page.next_page_token.is_some(), on);
    }
}

#[test]
fn quirk_unsorted_tasks_newest_first() {
    both(
        |quirks, on| quirks.unsorted_tasks_newest_first = on,
        |mut sim, ids, on| {
            sim.outside().set_title(&ids.paint, "Newest").unwrap();
            let request = list(TaskQuery { page_size: Some(1), ..Default::default() });
            let found = tasks(sim.handle(&request).unwrap());
            assert_eq!(found[0].id, if on { ids.paint } else { ids.sand });
        },
    );
}

#[test]
fn dates_in_filters_are_whole_seconds_with_an_open_end() {
    let (mut sim, ids) = Sim::small();
    sim.advance(Duration::from_millis(60_700));
    sim.outside().set_title(&ids.beans, "Plant peas").unwrap();
    let at = task(&sim, &ids.beans).updated_date.unwrap();
    assert_eq!(at.subsec_nanosecond(), 0);
    let mut count = |start, end| {
        let updated_date = Some(InstantRange { start, end });
        tasks(sim.handle(&list(TaskQuery { updated_date, ..all_tasks() })).unwrap()).len()
    };
    assert_eq!(count(Some(at), None), 1);
    assert_eq!(count(Some(at), Some(at)), 0);
    assert_eq!(count(Some(at), Some(at + 1.second())), 1);
    assert_eq!(count(Some(at + 1.second()), None), 0);
}

fn folder_list(sim: &mut Sim, scope: FolderScope) -> Vec<wire::Folder> {
    let updated_date = Some(InstantRange::since(jiff::Timestamp::UNIX_EPOCH));
    let query = FolderQuery { updated_date, ..Default::default() };
    match sim.handle(&Request::ListFolders { scope, query }).unwrap() {
        Reply::Folders(page) => page.items,
        other => panic!("expected folders, got {other:?}"),
    }
}

#[test]
fn quirk_subtree_lists_itself() {
    both(
        |quirks, on| quirks.subtree_lists_itself = on,
        |mut sim, ids, on| {
            let found = folder_list(&mut sim, FolderScope::Folder(ids.boatyard.clone()));
            assert_eq!(found.iter().any(|row| row.id == ids.boatyard), on);
            assert_eq!(found.len(), if on { 3 } else { 2 });
        },
    );
}

#[test]
fn quirk_color_in_full_folders() {
    for on in [false, true] {
        let mut sim = Sim::generated(2, 300);
        sim.quirks().color_in_full_folders = on;
        let found = folder_list(&mut sim, FolderScope::Account);
        assert_eq!(found.iter().any(|row| row.color.is_some()), on);
    }
}

#[test]
fn quirk_contacts_include_deleted() {
    for on in [false, true] {
        let mut sim = Sim::generated(2, 1000);
        sim.quirks().contacts_include_deleted = on;
        let Reply::Contacts(found) =
            sim.handle(&Request::ListContacts(Default::default())).unwrap()
        else {
            panic!("no contacts")
        };
        assert_eq!(found.iter().any(|row| row.deleted == Some(true)), on);
    }
}

#[test]
fn quirk_schedules_readable() {
    both(
        |quirks, on| quirks.schedules_readable = on,
        |mut sim, _, on| {
            let answer = sim.handle(&Request::ListWorkSchedules { with_users: true });
            if on { assert!(answer.is_ok()) } else { assert_eq!(code(answer), 403) }
        },
    );
}

#[test]
fn quirk_list_delay() {
    let (mut sim, ids) = small(|quirks| quirks.list_delay = 5 * SECOND);
    sim.handle(&retitle(&ids.sand, "Later")).unwrap();
    let find = list(TaskQuery { title: Some("Later".into()), ..Default::default() });
    assert_eq!(tasks(sim.handle(&get(&[&ids.sand])).unwrap())[0].title.as_deref(), Some("Later"));
    assert!(tasks(sim.handle(&find).unwrap()).is_empty());
    sim.advance(5 * SECOND);
    assert_eq!(tasks(sim.handle(&find).unwrap()).len(), 1);
}

#[test]
fn quirk_read_delay() {
    let (mut sim, ids) = small(|quirks| quirks.read_delay = 5 * SECOND);
    let title = |answer| tasks(answer).remove(0).title;
    let old = title(sim.handle(&get(&[&ids.sand])).unwrap());
    let changed = sim.handle(&retitle(&ids.sand, "Later")).unwrap();
    assert_eq!(title(changed).as_deref(), Some("Later"), "the answer itself is right");
    let task = NewTask { title: "Fresh".into(), ..Default::default() };
    let made = sim.handle(&Request::CreateTask { folder: ids.ideas, task }).unwrap();
    let new = tasks(made).remove(0).id;
    assert_eq!(title(sim.handle(&get(&[&ids.sand])).unwrap()), old);
    assert_eq!(code(sim.handle(&get(&[&ids.sand, &new]))), 404);
    sim.advance(5 * SECOND);
    assert!(sim.is_settled());
    assert_eq!(title(sim.handle(&get(&[&ids.sand])).unwrap()).as_deref(), Some("Later"));
    assert!(sim.handle(&get(&[&new])).is_ok());
}

/// The tasks after a moved one follow later, and by as much as if they had followed at once.
#[test]
fn quirk_cascade_delay() {
    let (mut now, ids) = small(|_| {});
    let (mut later, _) = small(|quirks| quirks.cascade_delay = 5 * SECOND);
    let dates = |sim: &Sim| sim.world().task(&ids.paint).unwrap().dates.unwrap();
    let before = dates(&later);
    for day in [9, 11] {
        let new = Dates::span(date(2026, 3, day), date(2026, 3, day + 1));
        let change = TaskChange { dates: Some(new), ..Default::default() };
        let request = Request::UpdateTask { id: ids.sand.clone(), change };
        now.handle(&request).unwrap();
        later.handle(&request).unwrap();
    }
    assert_eq!(dates(&later), before);
    assert!(!later.is_settled());
    later.advance(5 * SECOND);
    assert!(later.is_settled());
    assert_ne!(dates(&later), before);
    assert_eq!(dates(&later), dates(&now));
}

#[test]
fn quirk_rate_limit() {
    let limit = RateLimit { requests: 3, per: MINUTE };
    let (mut sim, ids) = small(|quirks| quirks.rate_limit = Some(limit));
    for _ in 0..3 {
        sim.handle(&get(&[&ids.sand])).unwrap();
    }
    assert_eq!(code(sim.handle(&retitle(&ids.sand, "New"))), 429);
    assert!(sim.log().effects().is_empty());
    sim.advance(MINUTE);
    assert!(sim.handle(&retitle(&ids.sand, "New")).is_ok());
}

#[test]
fn a_fault_can_hide_one_write_from_lists() {
    let (mut sim, ids) = Sim::small();
    sim.faults().next(Fault::HiddenFromLists(5 * SECOND));
    let task = NewTask { title: "Fresh".into(), ..Default::default() };
    let made = sim.handle(&Request::CreateTask { folder: ids.ideas, task }).unwrap();
    let id = tasks(made).remove(0).id;
    let count = |sim: &mut Sim| {
        let found = tasks(sim.handle(&list(all_tasks())).unwrap());
        found.iter().filter(|task| task.id == id).count()
    };
    assert_eq!(count(&mut sim), 0);
    assert!(!sim.is_settled());
    sim.advance(5 * SECOND);
    assert_eq!(count(&mut sim), 1);
}

// Permissions.

#[test]
fn folders_can_be_read_only_or_hidden() {
    both(
        |quirks, on| quirks.no_access_looks_gone = on,
        |mut sim, ids, looks_gone| {
            sim.outside().set_access(&ids.garden, Some(Access::Read)).unwrap();
            assert!(sim.handle(&get(&[&ids.beans])).is_ok());
            assert_eq!(code(sim.handle(&retitle(&ids.beans, "Mine"))), 403);

            sim.outside().set_access(&ids.garden, Some(Access::None)).unwrap();
            let expected = if looks_gone { 404 } else { 403 };
            assert_eq!(code(sim.handle(&get(&[&ids.beans]))), expected);
            assert_eq!(code(sim.handle(&retitle(&ids.beans, "Mine"))), expected);
            let found = tasks(sim.handle(&list(all_tasks())).unwrap());
            assert!(!ids_of(&found).contains(&&ids.beans));
            // Another folder that the user can see is enough.
            sim.outside().move_task(&ids.beans, &ids.ideas).unwrap();
            assert!(sim.handle(&retitle(&ids.beans, "Mine")).is_ok());
        },
    );
}

// Changing tasks (sections 6, 10 and 13).

#[test]
fn a_new_task_gets_the_first_status_of_its_folder() {
    let (mut sim, ids) = Sim::small();
    let mut status_in = |folder: &Id| {
        let task = NewTask { title: "New".into(), ..Default::default() };
        let made = sim.handle(&Request::CreateTask { folder: folder.clone(), task }).unwrap();
        tasks(made).remove(0).custom_status_id.unwrap()
    };
    assert_eq!(status_in(&ids.ideas), ids.to_do);
    assert_eq!(status_in(&ids.garden), ids.new);
    let task = NewTask { title: " ".into(), ..Default::default() };
    assert_eq!(code(sim.handle(&Request::CreateTask { folder: ids.ideas, task })), 400);
}

#[test]
fn completing_a_task_sets_its_date_and_reopening_clears_it() {
    let (mut sim, ids) = Sim::small();
    sim.advance(MINUTE);
    let set = |status: &Id| {
        let custom_status = Some(status.clone());
        update(&ids.sand, TaskChange { custom_status, ..Default::default() })
    };
    sim.handle(&set(&ids.done)).unwrap();
    let done = task(&sim, &ids.sand);
    assert_eq!(done.status, Some(StatusGroup::Completed));
    assert_eq!(done.completed_date, Some(sim.now()));
    sim.handle(&set(&ids.doing)).unwrap();
    assert_eq!(task(&sim, &ids.sand).completed_date, None);
}

#[test]
fn metadata_and_custom_fields_change_one_by_one() {
    let (mut sim, ids) = Sim::small();
    let field = |field: CustomFieldChange| {
        update(&ids.paint, TaskChange { custom_fields: vec![field], ..Default::default() })
    };
    sim.handle(&field(CustomFieldChange::text(ids.remarks.clone(), "two coats"))).unwrap();
    assert_eq!(task(&sim, &ids.paint).custom_fields.unwrap().len(), 2);
    sim.handle(&field(CustomFieldChange::clear(ids.stage.clone()))).unwrap();
    let left = task(&sim, &ids.paint).custom_fields.unwrap();
    assert_eq!((left.len(), left[0].value.as_deref()), (1, Some("two coats")));
    let long = CustomFieldChange::text(ids.remarks.clone(), "x".repeat(4001));
    assert_eq!(code(sim.handle(&field(long))), 400);

    let entry = |key: &str, value: Option<&str>| {
        let entry = MetadataChange { key: key.into(), value: value.map(Into::into) };
        update(&ids.sand, TaskChange { metadata: vec![entry], ..Default::default() })
    };
    sim.handle(&entry("a", Some("1"))).unwrap();
    sim.handle(&entry("a", Some("2"))).unwrap();
    let metadata = task(&sim, &ids.sand).metadata.unwrap();
    assert_eq!((metadata.len(), metadata[0].value.as_deref()), (1, Some("2")));
    sim.handle(&entry("a", None)).unwrap();
    assert_eq!(task(&sim, &ids.sand).metadata, Some(vec![]));
    assert_eq!(code(sim.handle(&entry("not allowed", Some("1")))), 400);
    assert_eq!(code(sim.handle(&entry("a", Some(&"x".repeat(1000))))), 400);
}

#[test]
fn quirk_reorder_renumbers() {
    both(
        |quirks, on| quirks.reorder_renumbers = on,
        |mut sim, ids, on| {
            let priority = |sim: &Sim, id: &Id| task(sim, id).priority.unwrap();
            let before = priority(&sim, &ids.sand);
            let priority_after = Some(ids.paint.clone());
            let change = TaskChange { priority_after, ..Default::default() };
            sim.handle(&update(&ids.beans, change)).unwrap();
            assert!(priority(&sim, &ids.sand) < priority(&sim, &ids.beans));
            assert!(priority(&sim, &ids.beans) < priority(&sim, &ids.paint));
            assert_eq!(priority(&sim, &ids.sand) != before, on);
            // The neighbors' new texts are invisible to a delta.
            assert!(!is_fresh(&sim, &ids.sand) && !is_fresh(&sim, &ids.paint));
        },
    );
}

#[test]
fn placing_never_runs_out_of_room() {
    let (mut sim, ids) = Sim::small();
    let priority = |sim: &Sim, id: &Id| task(sim, id).priority.unwrap();
    for round in 0..100 {
        let (one, other) =
            if round % 2 == 0 { (&ids.beans, &ids.oar_rack) } else { (&ids.oar_rack, &ids.beans) };
        let change = TaskChange { priority_after: Some(ids.paint.clone()), ..Default::default() };
        sim.handle(&update(one, change)).unwrap();
        assert!(priority(&sim, one) < priority(&sim, &ids.paint));
        assert!(round == 0 || priority(&sim, one) > priority(&sim, other));
    }
}

#[test]
fn quirk_unfollow_works() {
    both(
        |quirks, on| quirks.unfollow_works = on,
        |mut sim, ids, on| {
            let mut follow = |follow| {
                let change = TaskChange { follow: Some(follow), ..Default::default() };
                let made = sim.handle(&update(&ids.beans, change)).unwrap();
                tasks(made)[0].followed_by_me.unwrap()
            };
            assert!(follow(true));
            assert_eq!(follow(false), !on);
        },
    );
}

#[test]
fn quirk_foreign_status_refused() {
    both(
        |quirks, on| quirks.foreign_status_refused = on,
        |mut sim, ids, on| {
            // The status belongs to the account, the task to the Boatyard.
            let custom_status = Some(ids.completed.clone());
            let change = TaskChange { custom_status, ..Default::default() };
            assert_eq!(sim.handle(&update(&ids.sand, change)).is_err(), on);
        },
    );
}

#[test]
fn quirk_bulk_is_atomic() {
    both(
        |quirks, on| quirks.bulk_is_atomic = on,
        |mut sim, ids, on| {
            let change =
                BulkTaskChange { custom_status: Some(ids.done.clone()), ..Default::default() };
            let all = vec![ids.sand.clone(), ids.old_plan.clone(), ids.paint.clone()];
            assert_eq!(code(sim.handle(&Request::UpdateTasks { ids: all, change })), 403);
            for id in [&ids.sand, &ids.paint] {
                assert_eq!(task(&sim, id).custom_status_id == Some(ids.done.clone()), !on);
            }
        },
    );
}

#[test]
fn quirk_pure_subtask_lists_root() {
    both(
        |quirks, on| quirks.pure_subtask_lists_root = on,
        |mut sim, ids, on| {
            let super_tasks = vec![ids.sand.clone()];
            let task = NewTask { title: "Sweep".into(), super_tasks, ..Default::default() };
            let folder = sim.world().root_folder().clone();
            let made = sim.handle(&Request::CreateTask { folder: folder.clone(), task }).unwrap();
            let made = tasks(made).remove(0);
            assert_eq!(made.parent_ids, Some(if on { vec![folder] } else { vec![] }));
            assert_eq!(made.super_task_ids, Some(vec![ids.sand.clone()]));
            assert_eq!(common::task(&sim, &ids.sand).sub_task_ids, Some(vec![made.id]));
        },
    );
}

#[test]
fn quirk_unchanged_write_bumps() {
    both(
        |quirks, on| quirks.unchanged_write_bumps = on,
        |mut sim, ids, on| {
            sim.handle(&retitle(&ids.sand, "Sand the hull")).unwrap();
            assert_eq!(is_fresh(&sim, &ids.sand), on);
        },
    );
}

#[test]
fn quirk_rewrites_html() {
    both(
        |quirks, on| quirks.rewrites_html = on,
        |mut sim, ids, on| {
            let sent = r#"<strong>Now</strong><br>or <a href="x">it's</a> never"#;
            let change = TaskChange { description: Some(sent.into()), ..Default::default() };
            let made = tasks(sim.handle(&update(&ids.sand, change)).unwrap()).remove(0);
            let written = r#"<b>Now</b><br />or <a href="x">it&#39;s</a> never"#;
            assert_eq!(made.description.as_deref(), Some(if on { written } else { sent }));
            assert_eq!(made.brief_description.as_deref(), Some("Now or it's never"));
        },
    );
}

#[test]
fn quirk_field_values_are_checked() {
    both(
        |quirks, on| quirks.field_values_are_checked = on,
        |mut sim, ids, on| {
            let mut set = |value| {
                let custom_fields = vec![CustomFieldChange::text(ids.stage.clone(), value)];
                sim.handle(&update(&ids.sand, TaskChange { custom_fields, ..Default::default() }))
            };
            assert!(set("Checked").is_ok());
            assert_eq!(set("Not an option").is_err(), on);
        },
    );
}

#[test]
fn a_task_cannot_be_below_itself() {
    let (mut sim, ids) = Sim::small();
    for below in [&ids.paint, &ids.buy_paint] {
        let change = TaskChange { add_super_tasks: vec![below.clone()], ..Default::default() };
        assert_eq!(code(sim.handle(&update(&ids.paint, change))), 400);
    }
}

#[test]
fn quirk_last_parent() {
    for rule in [LastParent::ToRoot, LastParent::Refused, LastParent::ToBin] {
        let (mut sim, ids) = small(|quirks| quirks.last_parent = rule);
        let change = TaskChange { remove_parents: vec![ids.garden.clone()], ..Default::default() };
        let answer = sim.handle(&update(&ids.beans, change));
        let root = sim.world().root_folder().clone();
        match rule {
            LastParent::ToRoot => {
                assert_eq!(task(&sim, &ids.beans).parent_ids, Some(vec![root]));
            }
            LastParent::Refused => {
                assert_eq!(code(answer), 400);
                assert_eq!(task(&sim, &ids.beans).parent_ids, Some(vec![ids.garden]));
            }
            LastParent::ToBin => assert!(is_deleted(&sim, &ids.beans)),
        }
    }
}

// The recycle bin (section 11).

#[test]
fn quirk_delete_takes_subtasks() {
    both(
        |quirks, on| quirks.delete_takes_subtasks = on,
        |mut sim, ids, on| {
            let answer = sim.handle(&Request::DeleteTask { id: ids.paint.clone() }).unwrap();
            assert_eq!(tasks(answer)[0].scope, Some(ItemScope::RbTask));
            assert_eq!(is_deleted(&sim, &ids.buy_paint), on);
            if !on {
                let root = sim.world().root_folder().clone();
                assert_eq!(task(&sim, &ids.buy_paint).parent_ids, Some(vec![root]));
                assert_eq!(task(&sim, &ids.buy_paint).super_task_ids, Some(vec![]));
            }
            // Its links are gone, without a trace on the task that stays.
            assert_eq!(task(&sim, &ids.sand).dependency_ids, Some(vec![]));
            assert!(!is_fresh(&sim, &ids.sand));
        },
    );
}

#[test]
fn a_subtask_with_another_home_stays() {
    let (mut sim, ids) = Sim::small();
    let change = TaskChange { add_parents: vec![ids.ideas.clone()], ..Default::default() };
    sim.outside().request(&update(&ids.buy_paint, change)).unwrap();
    sim.handle(&Request::DeleteTask { id: ids.paint }).unwrap();
    assert!(!is_deleted(&sim, &ids.buy_paint));
    assert_eq!(task(&sim, &ids.buy_paint).parent_ids, Some(vec![ids.ideas]));
}

#[test]
fn quirk_delete_bumps_descendants() {
    both(
        |quirks, on| quirks.delete_bumps_descendants = on,
        |mut sim, ids, on| {
            sim.handle(&Request::DeleteTask { id: ids.paint.clone() }).unwrap();
            assert!(is_fresh(&sim, &ids.paint));
            assert_eq!(is_fresh(&sim, &ids.buy_paint), on);
        },
    );
}

#[test]
fn quirk_restore_brings_relations() {
    both(
        |quirks, on| quirks.restore_brings_relations = on,
        |mut sim, ids, on| {
            let restore = |id| update(id, TaskChange { restore: Some(true), ..Default::default() });
            sim.outside().delete_task(&ids.paint).unwrap();
            sim.handle(&restore(&ids.paint)).unwrap();
            let paint = task(&sim, &ids.paint);
            assert_eq!(paint.scope, Some(ItemScope::WsTask));
            assert_eq!(paint.parent_ids, Some(vec![ids.dinghy.clone()]));
            // What went with it comes back with it.
            assert_eq!(paint.sub_task_ids, Some(vec![ids.buy_paint.clone()]));
            assert!(!is_deleted(&sim, &ids.buy_paint));
            assert_eq!(paint.dependency_ids.unwrap().len(), if on { 2 } else { 0 });

            sim.outside().delete_task(&ids.buy_paint).unwrap();
            sim.handle(&restore(&ids.buy_paint)).unwrap();
            let supers = task(&sim, &ids.buy_paint).super_task_ids.unwrap();
            assert_eq!(supers, if on { vec![ids.paint.clone()] } else { vec![] });
        },
    );
}

#[test]
fn quirk_second_delete_refused() {
    both(
        |quirks, on| quirks.second_delete_refused = on,
        |mut sim, ids, on| {
            let answer = sim.handle(&Request::DeleteTask { id: ids.old_plan.clone() });
            assert_eq!(answer.is_err(), on);
            assert!(sim.log().effects().is_empty());
        },
    );
}

#[test]
fn quirk_deleted_task_editable() {
    both(
        |quirks, on| quirks.deleted_task_editable = on,
        |mut sim, ids, on| {
            assert_eq!(sim.handle(&retitle(&ids.old_plan, "Older plan")).is_ok(), on);
            assert!(is_deleted(&sim, &ids.old_plan));
        },
    );
}

#[test]
fn a_folder_takes_its_content_to_the_recycle_bin_and_back() {
    let (mut sim, ids) = Sim::small();
    sim.outside().delete_folder(&ids.dinghy).unwrap();
    for id in [&ids.sand, &ids.paint, &ids.buy_paint, &ids.launch] {
        assert!(is_deleted(&sim, id));
    }
    // This one is also in another folder.
    assert_eq!(task(&sim, &ids.oar_rack).parent_ids, Some(vec![ids.ideas.clone()]));
    let what: Vec<_> = sim
        .log()
        .effects()
        .iter()
        .filter(|row| row.entity == Entity::Folder)
        .filter(|row| row.id == ids.dinghy)
        .map(|row| row.what)
        .collect();
    assert_eq!(what, [What::Deleted]);

    sim.outside().restore_folder(&ids.dinghy).unwrap();
    for id in [&ids.sand, &ids.paint, &ids.buy_paint, &ids.launch] {
        assert!(!is_deleted(&sim, id));
    }
}

#[test]
fn quirk_folder_move_bumps_tasks() {
    both(
        |quirks, on| quirks.folder_move_bumps_tasks = on,
        |mut sim, ids, on| {
            sim.outside().move_folder(&ids.dinghy, &ids.garden).unwrap();
            assert_eq!(sim.world().folder(&ids.dinghy).unwrap().parent_ids, Some(vec![ids.garden]));
            assert_eq!(is_fresh(&sim, &ids.sand), on);
        },
    );
}

// Comments (section 12).

#[test]
fn only_a_fresh_comment_of_ones_own_can_change() {
    let (mut sim, ids) = Sim::small();
    let made = comments(sim.handle(&comment_on(&ids.sand, "Frist")).unwrap()).remove(0);
    let change = |id: &Id, text: &str| {
        let comment = CommentText { text: text.into(), plain_text: None };
        Request::UpdateComment { id: id.clone(), comment }
    };
    sim.advance(5 * MINUTE);
    let changed = comments(sim.handle(&change(&made.id, "First")).unwrap()).remove(0);
    // Nothing but the text tells of the change.
    assert_eq!(changed.updated_date, made.updated_date);
    sim.advance(SECOND);
    assert_eq!(code(sim.handle(&change(&made.id, "Late"))), 403);

    let theirs = sim.outside().comment(&ids.sand, "Hello").unwrap();
    assert_eq!(code(sim.handle(&change(&theirs, "Bye"))), 403);
    assert_eq!(code(sim.handle(&Request::DeleteComment { id: theirs })), 403);
    assert_eq!(sim.handle(&Request::DeleteComment { id: made.id }), Ok(Reply::Deleted));
}

#[test]
fn recent_comments_reach_back_seven_days() {
    let (mut sim, _) = Sim::small();
    let mut recent = |days: i64| {
        let created_date = Some(InstantRange::since(sim.now() - (24 * days).hours()));
        let query = RecentCommentQuery { created_date, ..Default::default() };
        sim.handle(&Request::ListRecentComments(query))
    };
    assert_eq!(comments(recent(2).unwrap()).len(), 0);
    assert_eq!(comments(recent(7).unwrap()).len(), 2);
    assert_eq!(code(recent(8)), 400);
    let all = Request::ListRecentComments(RecentCommentQuery::default());
    assert_eq!(comments(sim.handle(&all).unwrap()).len(), 2);
}

#[test]
fn quirk_replies_in_item_comments() {
    both(
        |quirks, on| quirks.replies_in_item_comments = on,
        |mut sim, ids, on| {
            let first = comments(sim.handle(&comment_on(&ids.paint, "Which red?")).unwrap());
            let reply = Request::CreateComment {
                on: CommentTarget::Comment(first[0].id.clone()),
                comment: CommentText { text: "a < b".into(), plain_text: Some(true) },
            };
            let reply = comments(sim.handle(&reply).unwrap()).remove(0);
            assert_eq!(reply.text.as_deref(), Some("a &lt; b"));
            let of = Item::Task(ids.paint.clone());
            let all = Request::ListComments { of, query: Default::default() };
            assert_eq!(comments(sim.handle(&all).unwrap()).len(), if on { 2 } else { 1 });
            let replies = Request::ListReplies { comment: first[0].id.clone() };
            assert_eq!(comments(sim.handle(&replies).unwrap())[0].id, reply.id);
        },
    );
}

#[test]
fn quirk_comment_bumps_item() {
    both(
        |quirks, on| quirks.comment_bumps_item = on,
        |mut sim, ids, on| {
            sim.handle(&comment_on(&ids.sand, "Hello")).unwrap();
            assert_eq!(is_fresh(&sim, &ids.sand), on);
        },
    );
}

// Files (section 14).

#[test]
fn a_new_version_has_its_own_id() {
    let (mut sim, ids) = Sim::small();
    let made = upload(&mut sim, UploadTarget::Attachment(ids.notes.clone())).unwrap();
    assert_ne!(made.id, ids.notes);
    let of = Item::Task(ids.sand.clone());
    let mut listed = |versions| {
        let answer = sim.handle(&Request::ListAttachments { of: of.clone(), versions }).unwrap();
        let Reply::Attachments(files) = answer else { panic!("no files") };
        files.into_iter().map(|file| file.id).collect::<Vec<_>>()
    };
    assert_eq!(listed(false), std::slice::from_ref(&made.id));
    assert_eq!(listed(true), [ids.notes.clone(), made.id.clone()]);
    // Without the newest, the one before counts again.
    assert_eq!(sim.handle(&Request::DeleteAttachment { id: made.id }), Ok(Reply::Deleted));
    let of = Item::Task(ids.sand);
    let answer = sim.handle(&Request::ListAttachments { of, versions: false }).unwrap();
    let Reply::Attachments(files) = answer else { panic!("no files") };
    assert_eq!(files[0].id, ids.notes);
}

#[test]
fn a_file_comes_back_as_it_was_and_the_window_is_31_days() {
    let (mut sim, ids) = Sim::small();
    let mut files = Memory::default();
    let save_to = PathBuf::from("copy");
    let download = Request::DownloadAttachment { id: ids.notes.clone(), save_to: save_to.clone() };
    assert_eq!(sim.exchange(&download, &mut files).result, Ok(Reply::Saved { size: 25 }));
    assert_eq!(files.0[&save_to], b"Two sheets of each grit.\n");

    let mut recent = |days: i64| {
        let created = InstantRange::since(sim.now() - (24 * days).hours());
        sim.handle(&Request::ListRecentAttachments { created, versions: true })
    };
    assert!(recent(30).is_ok());
    assert_eq!(code(recent(31)), 400);
}

#[test]
fn quirk_attachment_bumps_item() {
    both(
        |quirks, on| quirks.attachment_bumps_item = on,
        |mut sim, ids, on| {
            upload(&mut sim, UploadTarget::Task(ids.sand.clone())).unwrap();
            assert_eq!(is_fresh(&sim, &ids.sand), on);
            sim.advance(MINUTE);
            sim.handle(&Request::DeleteAttachment { id: ids.notes.clone() }).unwrap();
            assert_eq!(is_fresh(&sim, &ids.sand), on);
        },
    );
}

// Time (section 15).

#[test]
fn quirk_empty_time_comment_allowed() {
    both(
        |quirks, on| quirks.empty_time_comment_allowed = on,
        |mut sim, ids, on| {
            let mut track = |comment: &str, hours| {
                let timelog = NewTimelog {
                    comment: comment.into(),
                    hours,
                    tracked_date: day(2),
                    category_id: None,
                    plain_text: None,
                };
                sim.handle(&Request::CreateTimelog { task: ids.sand.clone(), timelog })
            };
            assert_eq!(track("", 1.5).is_ok(), on);
            assert!(track("Sanding", 24.0).is_ok());
            assert_eq!(code(track("Sanding", 24.5)), 400);
        },
    );
}

#[test]
fn schedule_exceptions_are_found_by_date() {
    let mut sim = Sim::generated(3, 300);
    let (person, away) = person_with_days_off(&mut sim);
    let mut find = |day| {
        let range = DateRange { start: Some(day), end: Some(day), ..Default::default() };
        let query = UserExclusionQuery { date_range: Some(range), user_ids: vec![person.clone()] };
        match sim.handle(&Request::ListUserExclusions(query)).unwrap() {
            Reply::UserExclusions(rows) => rows.iter().any(|row| row.id == away.id),
            other => panic!("expected exclusions, got {other:?}"),
        }
    };
    let (first, last) = (away.from_date.unwrap(), away.to_date.unwrap());
    assert!(find(first) && find(last));
    assert!(!find(first.yesterday().unwrap()) && !find(last.tomorrow().unwrap()));
}
