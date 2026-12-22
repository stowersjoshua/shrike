//! How a test of the sync engine uses the simulator: a small world with named items, one request
//! at a time, a clock that only the test moves, and the server's log as the judge.

#![expect(clippy::panic, reason = "an unexpected answer is a failed test")]

use std::time::Duration;

use api::request::{
    Dates, FolderScope, MetadataChange, MetadataFilter, NewTask, TaskChange, TaskListField,
    TaskQuery, TaskScope, TaskSort,
};
use api::{Id, InstantRange, NetError, Reply, Request, wire};
use jiff::Timestamp;
use jiff::civil::date;
use sim::{Entity, Fault, Sim, What};

const SECOND: Duration = Duration::from_secs(1);

fn tasks(reply: Reply) -> Vec<wire::Task> {
    let Reply::Tasks(page) = reply else { panic!("expected tasks, got {reply:?}") };
    page.items
}

/// What a client asks for to learn what is new.
fn delta(since: Timestamp) -> Request {
    let query = TaskQuery {
        updated_date: Some(InstantRange::since(since)),
        sub_tasks: true,
        sort_field: Some(TaskSort::UpdatedDate),
        page_size: Some(1000),
        fields: vec![TaskListField::DependencyIds],
        ..Default::default()
    };
    Request::ListTasks { scope: TaskScope::Account, query }
}

fn titles(tasks: &[wire::Task]) -> Vec<&str> {
    tasks.iter().filter_map(|task| task.title.as_deref()).collect()
}

fn create(folder: &Id, title: &str, mid: &str) -> Request {
    let mark = MetadataChange { key: "mid".into(), value: Some(mid.into()) };
    let task = NewTask { title: title.into(), metadata: vec![mark], ..Default::default() };
    Request::CreateTask { folder: folder.clone(), task }
}

fn find(mid: &str) -> Request {
    let metadata = Some(MetadataFilter { key: "mid".into(), value: Some(mid.into()) });
    let query = TaskQuery { metadata, page_size: Some(10), ..Default::default() };
    Request::ListTasks { scope: TaskScope::Account, query }
}

#[test]
fn a_create_whose_answer_is_lost_is_found_instead_of_sent_again() {
    let (mut wrike, ids) = Sim::small();
    wrike.faults().next_write(Fault::AnswerLost);

    let answer = wrike.handle(&create(&ids.dinghy, "Buy varnish", "7f3a"));
    assert!(answer.unwrap_err().outcome_unknown());

    // The client asks before it tries again, and learns that it need not.
    let found = tasks(wrike.handle(&find("7f3a")).unwrap());
    assert_eq!(titles(&found), ["Buy varnish"]);
    assert_eq!(wrike.log().created(Entity::Task), [&found[0].id]);
}

#[test]
fn a_create_that_never_arrived_leaves_nothing_behind() {
    let (mut wrike, ids) = Sim::small();
    wrike.faults().next(Fault::NotSent);

    let answer = wrike.handle(&create(&ids.dinghy, "Buy varnish", "7f3a"));
    assert!(matches!(answer, Err(NetError::NotSent { .. })));
    assert!(tasks(wrike.handle(&find("7f3a")).unwrap()).is_empty());
    assert!(wrike.log().effects().is_empty());

    // So it is safe to send it again.
    wrike.handle(&create(&ids.dinghy, "Buy varnish", "7f3a")).unwrap();
    assert_eq!(wrike.log().created(Entity::Task).len(), 1);
}

#[test]
fn a_late_write_shows_up_after_the_client_looked() {
    let (mut wrike, ids) = Sim::small();
    wrike.faults().next_write(Fault::AppliedLate(10 * SECOND));

    assert!(wrike.handle(&create(&ids.dinghy, "Buy varnish", "7f3a")).is_err());
    assert!(tasks(wrike.handle(&find("7f3a")).unwrap()).is_empty());
    assert!(!wrike.is_settled());

    wrike.advance(30 * SECOND);
    assert_eq!(tasks(wrike.handle(&find("7f3a")).unwrap()).len(), 1);
    assert!(wrike.is_settled());
}

#[test]
fn moving_a_task_moves_what_depends_on_it() {
    let (mut wrike, ids) = Sim::small();
    let since = wrike.now();

    // Sanding was planned for Monday and Tuesday. It starts a day late.
    let dates = Some(Dates::span(date(2026, 3, 3), date(2026, 3, 4)));
    let change = TaskChange { dates, ..Default::default() };
    let answer = wrike.handle(&Request::UpdateTask { id: ids.sand.clone(), change }).unwrap();
    // The answer says nothing about the other task ...
    assert_eq!(titles(&tasks(answer)), ["Sand the hull"]);

    // ... but the delta does. The milestone stays where it is.
    let changed = tasks(wrike.handle(&delta(since)).unwrap());
    assert_eq!(titles(&changed), ["Sand the hull", "Paint the hull"]);
    let paint = changed[1].dates.clone().unwrap();
    assert_eq!(paint.start, Some(date(2026, 3, 5).at(9, 0, 0, 0)));
    assert_eq!(paint.due, Some(date(2026, 3, 6).at(17, 0, 0, 0)));
    let what: Vec<_> = wrike.log().effects().iter().map(|effect| effect.what).collect();
    assert_eq!(what, [What::Changed, What::Rescheduled]);
}

#[test]
fn someone_else_changes_the_same_title() {
    let (mut wrike, ids) = Sim::small();
    wrike.advance(60 * SECOND);
    wrike.outside().set_title(&ids.paint, "Paint it red").unwrap();
    let their_change = wrike.now();

    // The client reads before it writes, and sees the conflict.
    let read = Request::GetTasks { ids: vec![ids.paint.clone()], fields: vec![] };
    let paint = tasks(wrike.handle(&read).unwrap()).remove(0);
    assert_eq!(paint.title.as_deref(), Some("Paint it red"));
    assert_eq!(paint.updated_date, Some(their_change));

    // If the user insists, both values are in the log, in the order the server got them.
    let title = Some("Paint it blue".into());
    let change = TaskChange { title, ..Default::default() };
    wrike.handle(&Request::UpdateTask { id: ids.paint.clone(), change }).unwrap();
    assert_eq!(wrike.log().values(&ids.paint, "title"), ["Paint it red", "Paint it blue"]);
}

#[test]
fn a_link_made_elsewhere_is_invisible_to_the_delta() {
    let (mut wrike, ids) = Sim::small();
    let start = Dates::span(date(2026, 3, 9), date(2026, 3, 9));
    wrike.outside().set_dates(&ids.beans, start).unwrap();
    wrike.advance(60 * SECOND);
    let since = wrike.now();

    let link = wrike.outside().link(&ids.paint, &ids.beans).unwrap();
    assert!(tasks(wrike.handle(&delta(since)).unwrap()).is_empty());

    // Only a scan of everything finds it.
    let all = tasks(wrike.handle(&delta(Timestamp::UNIX_EPOCH)).unwrap());
    let beans = all.iter().find(|task| task.id == ids.beans).unwrap();
    assert_eq!(beans.dependency_ids.as_deref(), Some(&[link][..]));
}

#[test]
fn a_deleted_task_moves_to_the_recycle_bin() {
    let (mut wrike, ids) = Sim::small();
    wrike.advance(60 * SECOND);
    let since = wrike.now();
    wrike.outside().delete_task(&ids.sand).unwrap();

    assert!(tasks(wrike.handle(&delta(since)).unwrap()).is_empty());
    let Request::ListTasks { query, .. } = delta(since) else { panic!("it is a list") };
    let id = wrike.world().recycle_bin().clone();
    let scope = TaskScope::Folder { id, descendants: true };
    let deleted = tasks(wrike.handle(&Request::ListTasks { scope, query }).unwrap());
    assert_eq!(titles(&deleted), ["Sand the hull"]);
    assert_eq!(deleted[0].scope, Some(wire::ItemScope::RbTask));

    // By id it is still there, without its links.
    let read = Request::GetTasks { ids: vec![ids.sand.clone()], fields: vec![] };
    let sand = tasks(wrike.handle(&read).unwrap()).remove(0);
    assert_eq!(sand.scope, Some(wire::ItemScope::RbTask));
    assert_eq!(sand.dependency_ids, Some(vec![]));

    // Erased, it takes a whole list of ids down with it.
    wrike.outside().erase_task(&ids.sand).unwrap();
    let read = Request::GetTasks { ids: vec![ids.paint.clone(), ids.sand.clone()], fields: vec![] };
    assert!(matches!(wrike.handle(&read), Err(NetError::Status { code: 404, .. })));
}

#[test]
fn the_folder_tree_leads_to_the_tasks() {
    let (mut wrike, ids) = Sim::small();
    let list = Request::ListFolders { scope: FolderScope::Account, query: Default::default() };
    let Reply::FolderTree(tree) = wrike.handle(&list).unwrap() else { panic!("expected a tree") };
    let boatyard = tree.iter().find(|node| node.id == ids.boatyard).unwrap();
    assert_eq!(boatyard.child_ids, Some(vec![ids.dinghy, ids.ideas]));
}
