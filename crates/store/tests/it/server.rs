//! What Wrike's answers do, in whatever order they arrive.

use crate::support::{World, at, comment, day, folder, folders, from, link, planned, task};
use api::{Id, wire};
use jiff::SignedDuration;
use model::{Edit, FieldValue, Schedule, Scope, StatusGroup, TaskId};
use serde_json::json;
use store::{Applied, Confirmed, Entity};

fn titled(id: &str, title: &str, second: i64) -> wire::Task {
    wire::Task { title: Some(title.into()), ..task(id, second) }
}

#[test]
fn an_answer_from_before_our_own_write_is_not_believed() {
    let mut w = World::with_tasks(1);
    w.rename("T1", "Oak");
    let slow = w.store.next_request();
    w.push_task(&titled("T1", "Oak", 20));

    // The clock of Wrike has whole seconds, so the time alone would not show that it is older.
    let old = titled("T1", "Task T1", 20);
    let (applied, changes) = w.store.write(|tx| tx.apply_task(&old, slow)).unwrap();
    assert_eq!(applied, Applied::Refetch);
    assert!(changes.is_empty());
    assert_eq!(w.title("T1"), "Oak");
    assert_eq!(w.store.view().to_refetch().unwrap(), [(w.id("T1"), Id::from("T1"))]);

    w.fetch(&titled("T1", "Elm", 21));
    assert_eq!(w.title("T1"), "Elm");
    assert!(w.store.view().to_refetch().unwrap().is_empty());
    w.check();
}

#[test]
fn answers_that_overtake_each_other_do_not_go_back_in_time() {
    let mut w = World::with_tasks(1);
    let first = w.store.next_request();
    let second = w.store.next_request();
    let new = w.store.write(|tx| tx.apply_task(&titled("T1", "New", 30), second)).unwrap();
    assert_eq!(new.0, Applied::Stored);
    let old = w.store.write(|tx| tx.apply_task(&titled("T1", "Old", 20), first)).unwrap();
    assert_eq!(old.0, Applied::Older);
    assert!(old.1.is_empty());
    assert_eq!(w.title("T1"), "New");
}

#[test]
fn an_answer_with_few_fields_keeps_the_others() {
    let mut w = World::new();
    let mut full = titled("T1", "Oak", 10);
    full.description = Some("Long text".into());
    full.responsible_ids = Some(vec!["BEN".into()]);
    w.fetch(&full);
    w.fetch(&from(json!({"id": "T1", "title": "Elm", "updatedDate": at(20).to_string()})));
    let detail = w.store.view().detail(w.id("T1")).unwrap().unwrap();
    assert_eq!(detail.task.title, "Elm");
    assert_eq!((detail.description.as_str(), detail.task.assignees.len()), ("Long text", 1));
    w.check();
}

#[test]
fn a_task_disappears_only_after_a_second_look() {
    let mut w = World::with_tasks(2);
    let id = w.id("T1");
    let start = w.now;
    let mut look = |minutes| {
        let now = start + SignedDuration::from_mins(minutes);
        w.store.write(|tx| tx.report_missing(id, now)).unwrap()
    };
    assert!(!look(0).0);
    assert!(!look(9).0);
    let (gone, changes) = look(10);
    assert!(gone);
    assert_eq!(changes.tasks.tasks, [id]);
    assert!(w.see(id).is_none());

    // If it turns up again, it is the same task.
    w.fetch(&task("T1", 30));
    assert_eq!(w.id("T1"), id);
    assert!(w.see(id).is_some());
    w.check();
}

#[test]
fn a_task_that_shows_up_in_between_is_not_a_suspect_any_more() {
    let mut w = World::with_tasks(1);
    let (id, now) = (w.id("T1"), w.now);
    w.store.write(|tx| tx.report_missing(id, now)).unwrap();
    assert_eq!(w.store.view().suspects().unwrap().len(), 1);
    w.fetch(&task("T1", 20));
    assert!(w.store.view().suspects().unwrap().is_empty());
    let later = now + SignedDuration::from_hours(1);
    assert!(!w.store.write(|tx| tx.report_missing(id, later)).unwrap().0);
    assert!(w.see(id).is_some());
}

#[test]
fn tasks_outside_the_synced_spaces_can_go_but_not_with_edits() {
    let mut w = World::with_tasks(2);
    let home = w.folder("HOME");
    w.store.write(|tx| tx.set_synced(&[home])).unwrap();
    let id = w.id("T1");
    assert!(!w.store.write(|tx| tx.remove_outside(id)).unwrap().0, "it is still in the space");

    w.fetch(&wire::Task { parent_ids: Some(vec!["AWAY".into()]), ..task("T1", 20) });
    w.rename("T1", "Mine");
    assert!(!w.store.write(|tx| tx.remove_outside(id)).unwrap().0, "it has an edit");
    w.push_task(&wire::Task { parent_ids: Some(vec!["AWAY".into()]), ..titled("T1", "Mine", 30) });
    assert!(w.store.write(|tx| tx.remove_outside(id)).unwrap().0);
    assert!(w.see(id).is_none());
    w.check();
}

#[test]
fn a_scan_finds_what_is_new_changed_or_missing() {
    let mut w = World::with_tasks(3);
    let created = w.store.view().task_by_remote(&"T3".into()).unwrap().unwrap();
    let yard = w.folder("YARD");
    let brief = |id: &str, second| wire::Task {
        id: id.into(),
        updated_date: Some(at(second)),
        ..Default::default()
    };
    let listed = [brief("T1", 10), brief("T2", 11), brief("T9", 5)];
    assert_eq!(w.store.view().outdated(&listed).unwrap(), [Id::from("T2"), Id::from("T9")]);
    let listed = listed.into_iter().map(|task| task.id).collect();
    let (missing, changes) = w.store.write(|tx| tx.not_listed(Some(yard), &listed)).unwrap();
    assert_eq!(missing, [Id::from("T3")]);
    assert!(changes.is_empty(), "a scan proves nothing by itself");

    // The user moved it away, and Wrike does not know yet.
    w.edit(Edit::RemoveFolder(created, yard));
    for folder in [Some(yard), None] {
        let (missing, _) = w.store.write(|tx| tx.not_listed(folder, &listed)).unwrap();
        assert_eq!(missing, []);
    }
}

/// The account's root folder is no folder of ours. A list of it is compared with everything.
#[test]
fn a_scan_of_everything_covers_tasks_without_a_folder() {
    let mut w = World::with_tasks(1);
    let outside = |id: &str| wire::Task { parent_ids: Some(vec!["ROOT".into()]), ..task(id, 10) };
    w.fetch(&outside("T2"));
    w.fetch(&outside("T3"));
    let asked = w.store.next_request();
    w.store.write(|tx| tx.apply_links(&[link("L1", "T2", "T3")], asked)).unwrap();
    let listed = [Id::from("T1"), Id::from("T3")].into();
    let (missing, _) = w.store.write(|tx| tx.not_listed(None, &listed)).unwrap();
    assert_eq!(missing, [Id::from("T2")]);
    assert_eq!(w.store.view().known_links(None).unwrap(), [Id::from("L1")]);
    let yard = w.folder("YARD");
    assert_eq!(w.store.view().known_links(Some(yard)).unwrap(), []);
}

#[test]
fn a_scan_of_link_ids_finds_links_made_elsewhere() {
    let mut w = World::with_tasks(3);
    let named = |id: &str, links: &[&str]| wire::Task {
        id: id.into(),
        dependency_ids: Some(links.iter().map(|l| Id::from(*l)).collect()),
        ..Default::default()
    };
    let asked = w.store.next_request();
    let scan = [named("T1", &["L1"]), named("T2", &["L1"]), named("T3", &[])];
    w.store.write(|tx| tx.apply_link_scan(&scan, asked)).unwrap();
    assert_eq!(w.store.view().links_to_fetch().unwrap(), [Id::from("L1")]);

    let asked = w.store.next_request();
    let (_, changes) =
        w.store.write(|tx| tx.apply_links(&[link("L1", "T1", "T2")], asked)).unwrap();
    assert_eq!(changes.tasks.tasks, [w.id("T1"), w.id("T2")]);
    assert!(w.store.view().links_to_fetch().unwrap().is_empty());

    // Scanning the same again changes nothing, and a page about other tasks proves nothing.
    let asked = w.store.next_request();
    let (_, changes) = w.store.write(|tx| tx.apply_link_scan(&scan, asked)).unwrap();
    assert!(changes.is_empty());
    let (_, changes) = w.store.write(|tx| tx.apply_link_scan(&scan[2..], asked)).unwrap();
    assert!(changes.is_empty());

    // One of its tasks no longer names it.
    let asked = w.store.next_request();
    let scan = [named("T1", &[]), named("T2", &[])];
    let (_, changes) = w.store.write(|tx| tx.apply_link_scan(&scan, asked)).unwrap();
    assert_eq!(changes.tasks.tasks, [w.id("T1"), w.id("T2")]);
    assert!(w.store.view().detail(w.id("T1")).unwrap().unwrap().links.is_empty());
    w.check();
}

#[test]
fn a_scan_that_left_before_our_own_link_does_not_remove_it() {
    let mut w = World::new();
    for id in ["T1", "T2"] {
        let dates = Some(planned(day(3, 2), day(3, 4)));
        w.fetch(&wire::Task { dates, ..task(id, 10) });
    }
    let slow = w.store.next_request();
    w.edit(Edit::AddLink {
        predecessor: w.id("T1"),
        successor: w.id("T2"),
        kind: model::LinkKind::FinishToStart,
        lag: 0,
    });
    let id = w.only().id;
    w.send(id);
    w.confirm(id, Confirmed::Link(&link("L1", "T1", "T2")));
    let scan = wire::Task { id: "T1".into(), dependency_ids: Some(vec![]), ..Default::default() };
    let (_, changes) = w.store.write(|tx| tx.apply_link_scan(&[scan], slow)).unwrap();
    assert!(changes.is_empty());
    assert_eq!(w.store.view().detail(w.id("T1")).unwrap().unwrap().links.len(), 1);
}

/// Right after a write, Wrike may still answer with what was before. Until that is clear, moving the
/// first task counts as moving the second one.
#[test]
fn our_own_link_that_a_list_does_not_show_is_asked_for() {
    let mut w = World::new();
    let dates = Some(planned(day(3, 2), day(3, 4)));
    for id in ["T1", "T2"] {
        w.fetch(&wire::Task { dates: dates.clone(), ..task(id, 10) });
    }
    let (one, two) = (w.id("T1"), w.id("T2"));
    let kind = model::LinkKind::FinishToStart;
    w.edit(Edit::AddLink { predecessor: one, successor: two, kind, lag: 0 });
    let id = w.only().id;
    w.send(id);
    let made = link("L1", "T1", "T2");
    w.confirm(id, Confirmed::Link(&made));
    let shown = |second| wire::Task { dates: dates.clone(), ..task("T1", second) };
    w.fetch(&wire::Task { dependency_ids: Some(vec![]), ..shown(20) });
    assert_eq!(w.store.view().links_to_fetch().unwrap(), ["L1".into()]);
    assert_eq!(w.store.view().successors(one).unwrap(), [two]);

    let asked = w.store.next_request();
    w.store.write(|tx| tx.apply_links(&[made], asked)).unwrap();
    assert_eq!(w.store.view().detail(one).unwrap().unwrap().links.len(), 1);
    w.fetch(&wire::Task { dependency_ids: Some(vec![]), ..shown(30) });
    let asked = w.store.next_request();
    w.store.write(|tx| tx.links_gone(&["L1".into()], asked)).unwrap();
    assert!(w.store.view().links_to_fetch().unwrap().is_empty());
    assert!(w.store.view().successors(one).unwrap().is_empty());
}

#[test]
fn links_wait_until_both_of_their_tasks_are_here() {
    let mut w = World::with_tasks(1);
    let asked = w.store.next_request();
    let (_, changes) =
        w.store.write(|tx| tx.apply_links(&[link("L1", "T1", "T2")], asked)).unwrap();
    assert!(changes.is_empty());
    let changes = w.fetch(&wire::Task { dependency_ids: None, ..task("T2", 10) });
    assert_eq!(changes.tasks.tasks, [w.id("T1"), w.id("T2")]);
    let set = w.store.view().tasks(Scope::Folder(w.folder("YARD"))).unwrap();
    assert_eq!(set.links.len(), 1);
    w.check();
}

#[test]
fn reference_data_may_arrive_after_the_tasks_that_use_it() {
    let mut w = World::new();
    let mut early = task("T1", 10);
    early.custom_fields =
        Some(vec![wire::CustomFieldValue { id: "LATE".into(), value: Some("12.5".into()) }]);
    early.custom_status_id = Some("WAITING".into());
    w.fetch(&early);
    let shown = w.show("T1");
    let raw: Vec<_> = shown.fields.values().collect();
    assert_eq!(raw, [&FieldValue::Raw("12.5".into())], "as it is, until the type is known");
    assert_eq!(
        w.store.view().catalog().unwrap().status_group(shown.status),
        StatusGroup::Active,
        "a stand-in until the workflow is known"
    );

    let (_, changes) = w
        .store
        .write(|tx| {
            tx.apply_fields(&[
                from(json!({"id": "SIZE", "title": "Size", "type": "Numeric"})),
                from(json!({"id": "LATE", "title": "Late", "type": "Numeric"})),
            ])?;
            tx.apply_workflows(&[from(json!({"id": "FLOW", "name": "Work", "customStatuses": [
                {"id": "NEW", "name": "New", "group": "Active"},
                {"id": "WAITING", "name": "Waiting", "group": "Deferred"},
            ]}))])
        })
        .unwrap();
    assert!(changes.catalog);
    let shown = w.show("T1");
    assert_eq!(shown.fields[&w.field("Late")], FieldValue::Number("12.5".into()));
    assert_eq!(shown.status, w.status("Waiting"));
    w.check();
}

#[test]
fn moving_a_folder_moves_its_tasks_between_scopes() {
    let mut w = World::new();
    w.fetch(&wire::Task { parent_ids: Some(vec!["SHED".into()]), ..task("T1", 10) });
    let mut sub = task("T2", 10);
    (sub.parent_ids, sub.super_task_ids) = (Some(vec![]), Some(vec!["T1".into()]));
    w.fetch(&sub);
    let count = |w: &World, id: &str| {
        w.store.view().tasks(Scope::Folder(w.folder(id))).unwrap().tasks.len()
    };
    assert_eq!((count(&w, "HOME"), count(&w, "YARD"), count(&w, "ATTIC")), (2, 2, 0));

    // The answer names only parents. Children come from a full list.
    let mut all = folders();
    all[1] = folder("YARD", &["HOME"], &[]);
    all[2] = folder("SHED", &["ATTIC"], &[]);
    all[3] = folder("ATTIC", &["HOME"], &["SHED"]);
    let asked = w.store.next_request();
    let (_, changes) = w.store.write(|tx| tx.apply_folders(&all, true, asked)).unwrap();
    assert!(changes.catalog);
    assert_eq!(changes.tasks.tasks, [w.id("T1"), w.id("T2")]);
    assert_eq!((count(&w, "HOME"), count(&w, "YARD"), count(&w, "ATTIC")), (2, 0, 2));
    w.check();

    // A folder that is not in a full list any more is gone, and its tasks are in no scope.
    all.remove(2);
    all[2] = folder("ATTIC", &["HOME"], &[]);
    let asked = w.store.next_request();
    w.store.write(|tx| tx.apply_folders(&all, true, asked)).unwrap();
    assert_eq!(count(&w, "HOME"), 0);
    w.check();
}

#[test]
fn comments_that_are_no_longer_listed_are_gone() {
    let mut w = World::with_tasks(1);
    let id = w.id("T1");
    let detail = |w: &World| w.store.view().detail(id).unwrap().unwrap();
    assert!(!detail(&w).complete, "nothing but the task was loaded");
    let mut answer = comment("C2", "T1", "Second", 20);
    answer.root_comment_id = Some("C1".into());
    let mut all = vec![comment("C1", "T1", "First", 10), answer];
    let asked = w.store.next_request();
    let (_, changes) = w
        .store
        .write(|tx| {
            tx.apply_task_comments(id, &all, asked)?;
            tx.apply_task_attachments(id, &[], asked)?;
            tx.apply_task_approvals(id, &[])
        })
        .unwrap();
    assert_eq!(changes.tasks.tasks, [id]);
    let shown = detail(&w);
    assert!(shown.complete);
    assert_eq!((shown.comments.len(), shown.task.comment_count), (2, 2));
    assert_eq!(shown.comments[1].reply_to, Some(shown.comments[0].id));
    let kept = shown.comments[0].id;

    all.pop();
    all[0].text = Some("First, changed".into());
    let asked = w.store.next_request();
    w.store.write(|tx| tx.apply_task_comments(id, &all, asked)).unwrap();
    let shown = detail(&w);
    assert_eq!((shown.comments.len(), shown.task.comment_count), (1, 1));
    let first = &shown.comments[0];
    assert_eq!((first.id, first.markup.as_str(), first.edited), (kept, "First, changed", true));
    w.check();
}

#[test]
fn every_part_of_a_task_is_understood() {
    let mut w = World::with_tasks(1);
    let mut full = task("T2", 40);
    full.dates = Some(planned(day(3, 2), day(3, 4)));
    full.importance = Some("High".into());
    full.responsible_ids = Some(vec!["CAT".into(), "BEN".into()]);
    full.follower_ids = Some(vec!["ADA".into()]);
    full.super_task_ids = Some(vec!["T1".into()]);
    full.custom_fields = Some(vec![
        wire::CustomFieldValue { id: "WOOD".into(), value: Some("[\"Oak\",\"Elm\"]".into()) },
        wire::CustomFieldValue { id: "NOTE".into(), value: Some("dry".into()) },
        wire::CustomFieldValue { id: "SIZE".into(), value: Some(String::new()) },
    ]);
    full.attachment_count = Some(2);
    w.fetch(&full);
    let shown = w.show("T2");
    assert_eq!(
        shown.schedule,
        Schedule::Planned {
            start: day(3, 2),
            due: day(3, 4),
            duration: 960,
            work_on_weekends: false
        }
    );
    assert_eq!(shown.importance, model::Importance::High);
    assert_eq!(shown.assignees, [w.person("Cat"), w.person("Ben")]);
    assert_eq!(shown.parents, [w.id("T1")]);
    assert_eq!(shown.fields.len(), 2, "an empty value is no value");
    assert_eq!(shown.attachment_count, 2);
    assert_eq!(shown.updated, at(40));
    assert_eq!(shown.author, Some(w.person("Ada")));
    assert_eq!(shown.permalink.as_deref(), Some("https://example.com/T2"));
    let above = w.store.view().detail(w.id("T1")).unwrap().unwrap();
    assert_eq!(above.subtasks.iter().map(|t| t.id).collect::<Vec<_>>(), [w.id("T2")]);
    w.check();
}

#[test]
fn local_ids_never_change_and_are_never_used_again() {
    let mut w = World::with_tasks(3);
    let ids: Vec<TaskId> = ["T1", "T2", "T3"].map(|t| w.id(t)).to_vec();
    let created = {
        let folder = w.folder("YARD");
        w.edit(Edit::CreateTask(model::NewTask {
            title: "New".into(),
            folder: Some(folder),
            parent: None,
            status: None,
            schedule: Schedule::UNSCHEDULED,
            assignees: vec![],
            importance: model::Importance::Normal,
            description: String::new(),
            place: None,
        }))
        .created[0]
    };
    w.push_task(&titled("T9", "New", 20));
    let mut w = w.reopen();
    assert_eq!(["T1", "T2", "T3"].map(|t| w.id(t)).to_vec(), ids);
    assert_eq!(w.id("T9"), created);
    assert_eq!(w.store.view().remote_id(Entity::Task(created)).unwrap(), Some("T9".into()));
    w.fetch(&task("T10", 30));
    assert!(w.id("T10") > created);
}

#[test]
fn a_failed_write_leaves_nothing_behind() {
    let mut w = World::with_tasks(1);
    let before = w.store.view().generation().unwrap();
    let asked = w.store.next_request();
    let result = w.store.write(|tx| {
        tx.apply_task(&titled("T1", "Oak", 20), asked)?;
        tx.apply_task(&task("T5", 20), asked)?;
        Err::<(), _>(store::StoreError::NotFound)
    });
    assert!(result.is_err());
    assert_eq!(w.title("T1"), "Task T1");
    assert_eq!(w.store.view().task_by_remote(&"T5".into()).unwrap(), None);
    assert_eq!(w.store.view().generation().unwrap(), before);
    // Ids given out during the failed write must not be remembered.
    w.fetch(&task("T5", 20));
    assert_eq!(w.title("T5"), "Task T5");
    w.check();
}

#[test]
fn how_far_a_feed_was_read_is_stored_with_its_rows() {
    let mut w = World::new();
    let asked = w.store.next_request();
    let page = [task("T1", 10), task("T2", 11)];
    w.store
        .write(|tx| {
            for task in &page {
                tx.apply_task(task, asked)?;
            }
            tx.set_feed("changes/HOME", "11")
        })
        .unwrap();
    let w = w.reopen();
    assert_eq!(w.store.view().feed("changes/HOME").unwrap().as_deref(), Some("11"));
    assert_eq!(w.store.view().feed("other").unwrap(), None);
}

#[test]
fn a_late_confirmation_does_not_bring_back_an_older_state() {
    let mut w = World::with_tasks(1);
    w.rename("T1", "Oak");
    let edit = w.only().id;
    w.send(edit);
    w.rename("T1", "Ash");
    // Someone changes the task right after our request, and a list shows that first.
    w.fetch(&titled("T1", "Elm", 30));
    w.confirm(edit, Confirmed::Task(&titled("T1", "Oak", 20)));
    let known = w.store.view().server_task(w.id("T1")).unwrap().unwrap();
    assert_eq!((known.title.as_str(), known.updated), ("Elm", at(30)));
    assert_eq!(w.title("T1"), "Ash");
    // The user has not seen "Elm", so the next edit must not replace it unasked.
    let next = w.only();
    assert_eq!(next.expected, store::Value::Text("Oak".into()));
    assert_eq!(w.store.view().current_value(next.id).unwrap(), store::Value::Text("Elm".into()));
    assert_eq!(w.store.view().to_refetch().unwrap(), [(w.id("T1"), Id::from("T1"))]);
    w.edit(Edit::SetTitle(w.id("T1"), "Elm".into()));
    assert!(w.unsettled().is_empty());
    w.check();
}

#[test]
fn an_answer_from_before_a_task_was_removed_does_not_bring_it_back() {
    let mut w = World::with_tasks(1);
    let home = w.folder("HOME");
    w.store.write(|tx| tx.set_synced(&[home])).unwrap();
    let id = w.id("T1");
    let slow = w.store.next_request();
    w.fetch(&wire::Task { parent_ids: Some(vec!["AWAY".into()]), ..task("T1", 20) });
    assert!(w.store.write(|tx| tx.remove_outside(id)).unwrap().0);
    w.store.write(|tx| tx.apply_task(&task("T1", 10), slow)).unwrap();
    assert!(w.see(id).is_none());
    w.check();
}

#[test]
fn tasks_do_not_stay_in_the_root_folder_when_it_becomes_known() {
    let mut w = World::new();
    w.fetch(&wire::Task { parent_ids: Some(vec!["TOP".into()]), ..task("T1", 10) });
    assert_eq!(w.show("T1").folders.len(), 1);
    w.store
        .write(|tx| tx.apply_account(&from(json!({"id": "ACC", "rootFolderId": "TOP"}))))
        .unwrap();
    assert!(w.show("T1").folders.is_empty());
    w.check();
}

#[test]
fn a_new_task_gets_its_status_when_the_workflows_arrive() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store::Store::open(dir.path()).unwrap();
    let asked = store.next_request();
    store.write(|tx| tx.apply_folders(&folders(), true, asked)).unwrap();
    let folder = store.view().folder_by_remote(&"YARD".into()).unwrap();
    let new = model::NewTask {
        title: "New".into(),
        folder,
        parent: None,
        status: None,
        schedule: Schedule::UNSCHEDULED,
        assignees: vec![],
        importance: model::Importance::Normal,
        description: String::new(),
        place: None,
    };
    let batch = model::EditBatch::one("New", Edit::CreateTask(new));
    store.submit(&batch, at(1)).unwrap();
    store
        .write(|tx| {
            tx.apply_workflows(&[from(json!({"id": "FLOW", "name": "Work", "customStatuses": [
                {"id": "NEW", "name": "New", "group": "Active"},
            ]}))])
        })
        .unwrap();
    assert_eq!(store.verify().unwrap(), Vec::<String>::new());
}

#[test]
fn a_huge_duration_does_not_stop_the_sync() {
    let mut w = World::new();
    w.store
        .write(|tx| {
            tx.apply_fields(&[from(json!({"id": "TIME", "title": "Time", "type": "Duration"}))])
        })
        .unwrap();
    let text = format!("{}:00", i64::MAX);
    let mut told = task("T1", 10);
    told.custom_fields =
        Some(vec![wire::CustomFieldValue { id: "TIME".into(), value: Some(text.clone()) }]);
    w.fetch(&told);
    assert_eq!(w.show("T1").fields[&w.field("Time")], FieldValue::Raw(text));
}
