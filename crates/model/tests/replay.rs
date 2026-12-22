//! What edits do to a task.
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

#[expect(dead_code, reason = "uses only a part of the shared test data")]
mod common;

use common::*;
use jiff::Timestamp;
use jiff::civil::date;
use model::calendar::add_days;
use model::limits::{self, LONGEST, LONGEST_DAYS, Limit};
use model::replay::{self, Context, Effect, Inverse};
use model::{
    BackendError, Catalog, ContactId, Edit, FieldValue, FolderId, Importance, Link, LinkId,
    LinkKind, NewTask, Schedule, Side, SyncState, TaskId, WorkCalendar,
};
use proptest::prelude::*;

const LATER: Timestamp = Timestamp::constant(1_900_000_000, 0);

fn cx(catalog: &Catalog) -> Context<'_> {
    Context { catalog, at: LATER, rank: None }
}

fn new_task() -> NewTask {
    NewTask {
        title: "Tune the sonar".to_owned(),
        folder: Some(FolderId(3)),
        parent: None,
        status: None,
        schedule: Schedule::UNSCHEDULED,
        assignees: vec![ME, ME],
        importance: Importance::High,
        description: String::new(),
        place: None,
    }
}

#[test]
fn an_edit_for_another_task_does_nothing() {
    let catalog = catalog();
    let mut row = task(1);
    let edit = Edit::SetTitle(TaskId(2), "x".to_owned());
    assert_eq!(replay::apply(&mut row, &edit, &cx(&catalog)), Effect::Unchanged);
    assert_eq!(row, task(1));
}

#[test]
fn setting_the_same_value_does_not_touch_the_task() {
    let catalog = catalog();
    let mut row = task(1);
    for edit in [
        Edit::SetTitle(row.id, row.title.clone()),
        Edit::SetStatus(row.id, row.status),
        Edit::AddFolder(row.id, FolderId(2)),
        Edit::RemoveAssignee(row.id, ME),
        Edit::SetField(row.id, COST, None),
        Edit::AddParent(row.id, row.id),
    ] {
        assert_eq!(replay::apply(&mut row, &edit, &cx(&catalog)), Effect::Unchanged, "{edit:?}");
    }
    assert_eq!(row, task(1));
}

#[test]
fn completion_time_follows_the_status() {
    let catalog = catalog();
    let mut row = task(1);
    replay::apply(&mut row, &Edit::SetStatus(TaskId(1), DONE), &cx(&catalog));
    assert_eq!(row.completed, Some(LATER));
    replay::apply(&mut row, &Edit::SetStatus(TaskId(1), NEW), &cx(&catalog));
    assert_eq!(row.completed, None);
}

#[test]
fn blank_values_clear_a_field() {
    let catalog = catalog();
    let mut row = task(1);
    let set = |text: &str| Edit::SetField(TaskId(1), COST, Some(FieldValue::Number(text.into())));
    replay::apply(&mut row, &set("12"), &cx(&catalog));
    assert_eq!(row.fields.len(), 1);
    assert_eq!(replay::apply(&mut row, &set(""), &cx(&catalog)), Effect::Changed);
    assert!(row.fields.is_empty());
}

#[test]
fn a_new_task_gets_what_its_place_implies() {
    let catalog = catalog();
    let created = replay::create(TaskId(9), &new_task(), None, &cx(&catalog));
    assert_eq!(created.status, NEW, "the workflow comes from the space above");
    assert_eq!(created.assignees, [ME]);
    assert_eq!(created.folders, [FolderId(3)]);
    assert_eq!(created.author, Some(ME));
    assert_eq!(created.sync, SyncState::Pending);

    let mut parent = task(1);
    parent.status = FOREIGN;
    let subtask = NewTask { folder: None, parent: Some(parent.id), ..new_task() };
    let created = replay::create(TaskId(9), &subtask, Some(&parent), &cx(&catalog));
    assert_eq!(created.status, FOREIGN);
    assert_eq!(created.parents, [parent.id]);
}

#[test]
fn senseless_edits_are_refused() {
    let id = TaskId(1);
    let day = TODAY.at(9, 0, 0, 0);
    let backwards = Schedule::Planned {
        start: day,
        due: TODAY.at(8, 0, 0, 0),
        duration: 0,
        work_on_weekends: false,
    };
    for edit in [
        Edit::SetTitle(id, "  ".to_owned()),
        Edit::SetSchedule(id, backwards),
        Edit::SetSchedule(id, Schedule::Backlog { duration: Some(-1) }),
        Edit::AddParent(id, id),
        Edit::CreateTask(NewTask { folder: None, ..new_task() }),
        Edit::SetField(id, COST, Some(FieldValue::Raw("?".to_owned()))),
    ] {
        assert!(replay::check(&edit).is_err(), "{edit:?}");
    }
    assert_eq!(replay::check(&Edit::CreateTask(new_task())), Ok(()));
}

#[test]
fn dates_and_durations_that_wrike_refuses_are_told_apart() {
    let calendar = WorkCalendar::default();
    let plan = |first, last| calendar.plan(first, last, false);
    let last = date(2099, 12, 31);
    // 750 weeks of five days are one day too many.
    let monday = date(2027, 1, 4);
    let weeks = |count: i64| plan(monday, add_days(monday, count * 7 - 3));
    for (schedule, limit) in [
        (Schedule::UNSCHEDULED, None),
        (plan(date(2099, 12, 1), last), None),
        (plan(date(1970, 1, 1), date(1970, 1, 2)), None),
        (weeks(749), None),
        (Schedule::Backlog { duration: Some(LONGEST) }, None),
        (plan(last, date(2100, 1, 1)), Some(Limit::Last)),
        (Schedule::Milestone { due: date(2100, 1, 1).at(17, 0, 0, 0) }, Some(Limit::Last)),
        (plan(date(1969, 12, 31), date(1970, 1, 2)), Some(Limit::First)),
        (plan(monday, last), Some(Limit::Longest)),
        (weeks(750), Some(Limit::Longest)),
        (Schedule::Backlog { duration: Some(LONGEST + 1) }, Some(Limit::Longest)),
    ] {
        assert_eq!(limits::passed(&schedule), limit, "{schedule:?}");
        let checked = replay::check(&Edit::SetSchedule(TaskId(1), schedule));
        let reason = limit.map(|limit| BackendError::Invalid(format!("{limit}.")));
        assert_eq!(checked.err(), reason, "{schedule:?}");
    }
    assert_eq!(LONGEST_DAYS, 3_749, "the text names it");
}

#[test]
fn links_can_be_added_changed_and_removed() {
    let mut links = Vec::new();
    let add = Edit::AddLink {
        predecessor: TaskId(1),
        successor: TaskId(2),
        kind: LinkKind::FinishToStart,
        lag: 0,
    };
    assert!(replay::apply_to_links(&mut links, &add, LinkId(7)));
    assert!(!replay::apply_to_links(&mut links, &add, LinkId(8)), "already linked");
    let change = Edit::ChangeLink { link: LinkId(7), kind: LinkKind::StartToStart, lag: 480 };
    assert!(replay::apply_to_links(&mut links, &change, LinkId(8)));
    assert_eq!((links[0].kind, links[0].lag), (LinkKind::StartToStart, 480));
    assert!(replay::apply_to_links(&mut links, &Edit::RemoveLink(LinkId(7)), LinkId(8)));
    assert!(links.is_empty());
}

#[test]
fn cap_gantt_edit__link_that_forms_a_cycle_is_refused() {
    let link = |id, from, to| Link {
        id: LinkId(id),
        predecessor: TaskId(from),
        successor: TaskId(to),
        kind: LinkKind::FinishToStart,
        lag: 0,
    };
    let links = [link(1, 1, 2), link(2, 2, 3), link(3, 1, 3)];
    let planned = |id| {
        let mut task = task(id);
        task.schedule = WorkCalendar::default().plan(TODAY, TODAY, false);
        task
    };
    let kind = LinkKind::FinishToStart;
    assert!(replay::check_link(&links, &planned(3), &planned(1), kind).is_err());
    assert!(replay::check_link(&links, &planned(1), &planned(1), kind).is_err());
    assert!(replay::check_link(&links, &planned(1), &planned(2), kind).is_err(), "exists");
    assert!(replay::check_link(&links, &planned(3), &planned(4), kind).is_ok());
    assert!(replay::check_link(&links, &planned(3), &task(4), kind).is_err(), "no dates");
}

fn any_edit() -> impl Strategy<Value = Edit> {
    let id = TaskId(20);
    let person = (1_i64..6).prop_map(ContactId);
    let folder = (1_i64..4).prop_map(FolderId);
    let parent = (1_i64..30).prop_map(TaskId);
    let status = prop::sample::select(vec![NEW, DOING, DONE, CANCELED, FOREIGN]);
    let choice = prop::option::of(prop::sample::select(vec!["Hull", "Sensors", ""]));
    prop_oneof![
        "[a-c]{0,2}".prop_map(move |title| Edit::SetTitle(id, title)),
        status.prop_map(move |status| Edit::SetStatus(id, status)),
        (0_i64..9)
            .prop_map(move |n| Edit::SetSchedule(id, Schedule::Backlog { duration: Some(n) })),
        choice.prop_map(move |c| {
            Edit::SetField(id, TEAM, c.map(|c| FieldValue::Choice(c.to_owned())))
        }),
        person.clone().prop_map(move |p| Edit::AddAssignee(id, p)),
        person.prop_map(move |p| Edit::RemoveAssignee(id, p)),
        folder.clone().prop_map(move |f| Edit::AddFolder(id, f)),
        folder.prop_map(move |f| Edit::RemoveFolder(id, f)),
        parent.clone().prop_map(move |p| Edit::AddParent(id, p)),
        parent.prop_map(move |p| Edit::RemoveParent(id, p)),
    ]
}

proptest! {
    #[test]
    fn cap_undo__sent_edits_are_reversed_by_inverse_edits(
        seed in any::<u64>(),
        edits in prop::collection::vec(any_edit(), 0..12),
    ) {
        let catalog = catalog();
        let before = tasks(20, seed).pop().unwrap();
        let mut row = before.clone();
        let mut undo = Vec::new();
        for edit in &edits {
            let inverse = replay::inverse(&row, edit);
            let effect = replay::apply(&mut row, edit, &cx(&catalog));
            match inverse {
                Inverse::Edit(back) => undo.push(back),
                Inverse::Nothing => prop_assert_eq!(effect, Effect::Unchanged),
                Inverse::Unknown => prop_assert!(false, "no inverse for {:?}", edit),
            }
        }
        for edit in undo.iter().rev() {
            replay::apply(&mut row, edit, &cx(&catalog));
        }
        // A removed member comes back at the end of the list, and times are not restored.
        row.assignees.sort_unstable();
        row.folders.sort_unstable();
        row.parents.sort_unstable();
        row.updated = before.updated;
        row.completed = before.completed;
        let mut expected = before;
        expected.assignees.sort_unstable();
        expected.folders.sort_unstable();
        expected.parents.sort_unstable();
        expected.parents.dedup();
        row.parents.dedup();
        prop_assert_eq!(row, expected);
    }

    #[test]
    fn a_moved_task_lands_directly_next_to_its_anchor(
        ranks in prop::collection::btree_set("[0-9a-f]{6}", 2..20),
        moves in prop::collection::vec((any::<prop::sample::Index>(), any::<bool>()), 1..60),
    ) {
        let mut order: Vec<String> = ranks.into_iter().rev().collect();
        for (anchor, above) in moves {
            let at = anchor.index(order.len());
            let side = if above { Side::Above } else { Side::Below };
            let new = replay::rank_next_to(&order[at], side, order.iter().map(String::as_str));
            order.insert(if above { at } else { at + 1 }, new);
            prop_assert!(order.is_sorted_by(|a, b| a > b), "{:?}", order);
        }
    }
}
