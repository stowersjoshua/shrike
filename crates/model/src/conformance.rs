//! Checks that a [`Backend`] does what the trait promises.
//!
//! `demo::DemoBackend` and `runtime::LocalBackend` have to behave the same, so both run this:
//!
//! ```ignore
//! mod conformance {
//!     model::conformance_tests!(|| std::sync::Arc::new(DemoBackend::new()));
//! }
//! ```
//!
//! Each check gets a new backend. The backend needs a signed-in user, and two folders in which
//! new tasks show up, neither inside the other, whose workflow has an active and a completed
//! status. Checks create their own tasks, so other data does not disturb them. Nothing here needs
//! a server: a backend without a network must pass too.
//!
//! A failed check panics and says which promise was broken.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use jiff::Timestamp;
use jiff::civil::date;
use jiff::tz::TimeZone;

use crate::replay::{self, Effect};
use crate::{
    Backend, BackendError, Changes, Edit, EditBatch, Event, FieldId, FieldKind, FieldValue,
    FolderId, Importance, Link, LinkKind, NewTask, Receipt, Schedule, Scope, SearchQuery,
    SearchTarget, Side, Sort, StatusGroup, StatusId, SyncState, Task, TaskDetail, TaskId, TaskSet,
    query,
};

/// Makes one test per check. Takes an expression that is called without arguments and returns an
/// `Arc` of a new backend.
#[macro_export]
macro_rules! conformance_tests {
    ($make:expr) => {
        $crate::conformance_tests! { @each $make;
            created_tasks_are_in_their_views,
            edits_show_at_once,
            a_batch_is_accepted_as_a_whole_or_not_at_all,
            senseless_edits_are_refused,
            changes_are_announced_to_every_subscriber,
            patches_lead_to_the_same_set_as_reading_everything,
            deleted_tasks_leave_every_view,
            my_work_holds_active_tasks_of_the_user,
            the_manual_order_follows_moves,
            links_are_in_sets_and_details,
            comments_are_in_the_detail,
            undo_reverts_a_whole_batch,
            undo_keeps_later_edits,
            undoing_an_undo_brings_the_edit_back,
            titles_are_searchable,
            local_values_are_kept,
            synced_spaces_can_be_chosen,
        }
    };
    (@each $make:expr; $($check:ident,)*) => {
        $(
            #[test]
            fn $check() {
                $crate::conformance::$check(($make)());
            }
        )*
    };
}

/// Local data has to answer much sooner; this only turns a hang into a failure.
const PATIENCE: Duration = Duration::from_secs(5);

pub fn created_tasks_are_in_their_views(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let first = probe.new_task("First");
    let second =
        NewTask { assignees: probe.me().into_iter().collect(), ..probe.new_task("Second") };
    let receipt = probe.submit(vec![Edit::CreateTask(first), Edit::CreateTask(second)]);
    let [first, second] = receipt.created[..] else {
        panic!("the receipt must name both created tasks, but has {:?}", receipt.created);
    };
    let sub = probe.create(NewTask { folder: None, parent: Some(first), ..probe.new_task("Sub") });

    let set = probe.tasks(Scope::Folder(probe.folder));
    let titles = [(first, "First"), (second, "Second"), (sub, "Sub")];
    for (id, title) in titles {
        assert_eq!(find(&set, id).title, title, "ids in the receipt follow the order of the edits");
    }
    assert_eq!(find(&set, sub).parents, [first]);
    let task = find(&set, second);
    assert_eq!(task.folders, [probe.folder]);
    assert_eq!(task.assignees, Vec::from_iter(probe.me()));
    assert_eq!(
        probe.backend.catalog().status_group(task.status),
        StatusGroup::Active,
        "a task created without a status starts with an active one"
    );

    for space in probe.above(probe.folder) {
        let set = probe.tasks(Scope::Folder(space));
        assert!(has(&set, first) && has(&set, sub), "a folder shows what is in its subfolders");
    }
    assert!(!has(&probe.tasks(Scope::Folder(probe.other)), first));

    let detail = probe.detail(first);
    assert_eq!(detail.task.title, "First");
    assert_eq!(detail.subtasks.iter().map(|t| t.id).collect::<Vec<_>>(), [sub]);
    assert_eq!(probe.detail(sub).parents.iter().map(|t| t.id).collect::<Vec<_>>(), [first]);
}

/// Every kind of edit has the effect that [`replay::apply`] describes.
pub fn edits_show_at_once(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let parent = probe.create(probe.new_task("Parent"));
    let id = probe.create(probe.new_task("Task"));
    let catalog = probe.backend.catalog();
    let person = catalog.contacts.values().filter(|c| c.active).map(|c| c.id).min();
    let start = date(2027, 3, 1);
    let mut edits = vec![
        Edit::SetTitle(id, "New title".to_owned()),
        Edit::SetImportance(id, Importance::High),
        Edit::SetSchedule(id, catalog.calendar.plan(start, date(2027, 3, 4), false)),
        Edit::SetSchedule(id, Schedule::Milestone { due: start.at(17, 0, 0, 0) }),
        Edit::SetSchedule(id, Schedule::Backlog { duration: Some(480) }),
        Edit::SetStatus(id, probe.done),
        Edit::SetStatus(id, probe.active),
        Edit::AddFolder(id, probe.other),
        Edit::RemoveFolder(id, probe.other),
        Edit::AddParent(id, parent),
        Edit::RemoveParent(id, parent),
    ];
    if let Some(person) = person {
        edits.extend([Edit::AddAssignee(id, person), Edit::RemoveAssignee(id, person)]);
    }
    if let Some(field) = probe.text_field() {
        let value = FieldValue::Text("Some text".to_owned());
        edits.extend([Edit::SetField(id, field, Some(value)), Edit::SetField(id, field, None)]);
    }
    let mut expected = probe.task(id);
    for edit in edits {
        let cx = replay::Context { catalog: &catalog, at: Timestamp::UNIX_EPOCH, rank: None };
        let effect = replay::apply(&mut expected, &edit, &cx);
        assert_eq!(effect, Effect::Changed, "the check itself should change something: {edit:?}");
        probe.submit(vec![edit.clone()]);
        let shown = probe.task(id);
        assert_eq!(comparable(&shown), comparable(&expected), "after {edit:?}");
        assert_ne!(shown.sync, SyncState::NeedsAttention, "after {edit:?}");
        assert_eq!(comparable(&probe.detail(id).task), comparable(&expected), "after {edit:?}");
    }

    probe.submit(vec![Edit::SetDescription(id, "Some <b>text</b>".to_owned())]);
    assert_eq!(probe.detail(id).description, "Some <b>text</b>");
}

pub fn a_batch_is_accepted_as_a_whole_or_not_at_all(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let id = probe.create(probe.new_task("Before"));
    let before = ids(&probe.tasks(Scope::Folder(probe.folder)));
    let batch = EditBatch {
        label: "Fail".to_owned(),
        edits: vec![
            Edit::SetTitle(id, "After".to_owned()),
            Edit::CreateTask(probe.new_task("Extra")),
            Edit::SetTitle(id, String::new()),
        ],
    };
    let answer = wait(probe.backend.submit(batch));
    assert!(matches!(answer, Err(BackendError::Invalid(_))), "an empty title: {answer:?}");
    assert_eq!(probe.task(id).title, "Before", "an edit of a refused batch was applied");
    let after = ids(&probe.tasks(Scope::Folder(probe.folder)));
    assert_eq!(after, before, "a refused batch created a task");
}

/// What [`replay::check`] refuses is refused, and so are edits of tasks that do not exist.
pub fn senseless_edits_are_refused(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let id = probe.create(probe.new_task("Task"));
    let backwards = Schedule::Planned {
        start: date(2027, 3, 2).at(9, 0, 0, 0),
        due: date(2027, 3, 1).at(17, 0, 0, 0),
        duration: 480,
        work_on_weekends: false,
    };
    let edits = [
        Edit::SetTitle(id, "  ".to_owned()),
        Edit::SetSchedule(id, backwards),
        Edit::AddParent(id, id),
        Edit::MoveNextTo { task: id, anchor: id, side: Side::Above },
        Edit::AddComment { task: id, markup: String::new(), reply_to: None },
        Edit::CreateTask(NewTask { folder: None, ..probe.new_task("Nowhere") }),
        Edit::CreateTask(probe.new_task("")),
        Edit::AddLink { predecessor: id, successor: id, kind: LinkKind::FinishToStart, lag: 0 },
    ];
    let before = probe.task(id);
    for edit in edits {
        assert!(replay::check(&edit).is_err(), "the check itself should be refused: {edit:?}");
        let answer = wait(probe.backend.submit(EditBatch::one("Refuse", edit.clone())));
        assert!(matches!(answer, Err(BackendError::Invalid(_))), "{edit:?} gave {answer:?}");
    }
    assert_eq!(probe.task(id), before);

    let nobody = TaskId(i64::MAX);
    let edit = Edit::SetTitle(nobody, "Title".to_owned());
    let answer = wait(probe.backend.submit(EditBatch::one("Rename", edit)));
    assert_eq!(answer.err(), Some(BackendError::NotFound), "an edit of an unknown task");
    let answer = wait(probe.backend.detail(nobody));
    assert_eq!(answer.err(), Some(BackendError::NotFound), "the detail of an unknown task");
}

pub fn changes_are_announced_to_every_subscriber(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let id = probe.create(probe.new_task("Task"));
    let before = probe.tasks(Scope::Folder(probe.folder)).generation;
    let gone = probe.backend.subscribe();
    let subscribers = [probe.backend.subscribe(), probe.backend.subscribe()];
    drop(gone);

    probe.submit(vec![Edit::SetTitle(id, "New".to_owned())]);
    for events in &subscribers {
        let changes = wait_for_change(events, id);
        assert!(changes.generation > before, "a change must have a higher generation");
        assert!(!changes.reset || changes.tasks.is_empty(), "with a reset, `tasks` is empty");
        let now = probe.tasks(Scope::Folder(probe.folder)).generation;
        assert!(now >= changes.generation, "data read after an event must include the change");
    }

    let receipt = probe.submit(vec![Edit::CreateTask(probe.new_task("Another"))]);
    for events in &subscribers {
        wait_for_change(events, receipt.created[0]);
    }
}

/// A view that only ever patches its set sees what a view that reads everything sees.
pub fn patches_lead_to_the_same_set_as_reading_everything(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let scopes = [Scope::Folder(probe.folder), Scope::Folder(probe.other), Scope::MyWork];
    let me = probe.me();
    let mut sets = scopes.map(|scope| probe.tasks(scope));
    let mut step = |touched: Vec<TaskId>, what: &str| {
        for (scope, set) in scopes.iter().zip(&mut sets) {
            let patch = ok(wait(probe.backend.patch(*scope, touched.clone())), "patch");
            let answered: BTreeSet<TaskId> =
                patch.present.iter().map(|t| t.id).chain(patch.absent.iter().copied()).collect();
            let asked: BTreeSet<TaskId> = touched.iter().copied().collect();
            assert_eq!(answered, asked, "a patch answers for exactly the tasks asked: {what}");
            set.apply(patch);
            let fresh = probe.tasks(*scope);
            assert_eq!(by_id(set), by_id(&fresh), "tasks of {scope:?} after {what}");
            assert_eq!(links_by_id(set), links_by_id(&fresh), "links of {scope:?} after {what}");
        }
    };

    let assignees: Vec<_> = me.into_iter().collect();
    let a = probe.create(NewTask { assignees, ..probe.planned("A") });
    let b = probe.create(probe.planned("B"));
    let c = probe.create(NewTask { folder: None, parent: Some(a), ..probe.planned("C") });
    step(vec![a, b, c], "creating");
    probe.submit(vec![finish_to_start(a, b)]);
    step(vec![a, b], "linking");
    probe.submit(vec![Edit::SetStatus(a, probe.done)]);
    step(vec![a], "completing");
    probe.submit(vec![Edit::AddFolder(b, probe.other), Edit::RemoveFolder(b, probe.folder)]);
    step(vec![b], "moving");
    probe.submit(vec![Edit::DeleteTask(a)]);
    step(vec![a, b, c], "deleting");
}

pub fn deleted_tasks_leave_every_view(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let assignees: Vec<_> = probe.me().into_iter().collect();
    let id = probe.create(NewTask { assignees, ..probe.new_task("Short-lived heron") });
    assert!(has(&probe.tasks(Scope::MyWork), id));
    probe.submit(vec![Edit::DeleteTask(id)]);
    let gone = |when: &str| {
        for scope in [Scope::Folder(probe.folder), Scope::MyWork] {
            assert!(!has(&probe.tasks(scope), id), "still in {scope:?} {when}");
            let patch = ok(wait(probe.backend.patch(scope, vec![id])), "patch");
            assert_eq!(patch.absent, [id], "a patch must say that the task is gone");
        }
        assert!(!probe.finds("heron", id), "still found by search {when}");
    };
    gone("after deleting it");

    probe.submit(vec![Edit::RestoreTask(id)]);
    assert_eq!(probe.task(id).title, "Short-lived heron", "after restoring it");
}

pub fn my_work_holds_active_tasks_of_the_user(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let Some(me) = probe.me() else { panic!("the backend needs a signed-in user") };
    let id = probe.create(probe.new_task("Mine"));
    let listed = || has(&probe.tasks(Scope::MyWork), id);
    assert!(!listed(), "nobody is assigned");
    probe.submit(vec![Edit::AddAssignee(id, me)]);
    assert!(listed(), "active and assigned to the user");
    probe.submit(vec![Edit::SetStatus(id, probe.done)]);
    assert!(!listed(), "completed");
    probe.submit(vec![Edit::SetStatus(id, probe.active)]);
    assert!(listed(), "active again");
    probe.submit(vec![Edit::RemoveAssignee(id, me)]);
    assert!(!listed(), "no longer assigned");

    let catalog = probe.backend.catalog();
    for task in probe.tasks(Scope::MyWork).tasks {
        assert!(task.assignees.contains(&me), "{} is not the user's", task.title);
        assert_eq!(catalog.status_group(task.status), StatusGroup::Active, "{}", task.title);
    }
}

pub fn the_manual_order_follows_moves(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let [a, b, c] = ["A", "B", "C"].map(|title| probe.create(probe.new_task(title)));
    let catalog = probe.backend.catalog();
    let place = |id: TaskId| {
        let set = probe.tasks(Scope::Folder(probe.folder));
        let (today, first_weekday) = (date(2027, 3, 1), jiff::civil::Weekday::Monday);
        let cx = query::Context { catalog: &catalog, today, zone: &TimeZone::UTC, first_weekday };
        let mut order: Vec<usize> = (0..set.tasks.len()).collect();
        query::sort(&set.tasks, &mut order, Sort::Manual, &cx);
        order.iter().position(|&i| set.tasks[i].id == id)
    };
    for (task, anchor, side) in
        [(c, a, Side::Above), (c, a, Side::Below), (b, a, Side::Below), (a, c, Side::Below)]
    {
        probe.submit(vec![Edit::MoveNextTo { task, anchor, side }]);
        let (Some(task), Some(anchor)) = (place(task), place(anchor)) else {
            panic!("a moved task is gone");
        };
        match side {
            Side::Above => assert_eq!(task + 1, anchor, "directly above its anchor"),
            Side::Below => assert_eq!(anchor + 1, task, "directly below its anchor"),
        }
    }
}

pub fn links_are_in_sets_and_details(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let a = probe.create(probe.planned("A"));
    // In another folder, because a set has all links with at least one end in it.
    let b = probe.create(NewTask { folder: Some(probe.other), ..probe.planned("B") });
    probe.submit(vec![finish_to_start(a, b)]);

    let link_in = |folder| -> Option<Link> {
        let links = probe.tasks(Scope::Folder(folder)).links;
        links.into_iter().find(|l| (l.predecessor, l.successor) == (a, b))
    };
    let Some(link) = link_in(probe.folder) else { panic!("no link where the predecessor is") };
    assert_eq!((link.kind, link.lag), (LinkKind::FinishToStart, 0));
    assert_eq!(link_in(probe.other), Some(link), "where the successor is");
    for (task, other) in [(a, b), (b, a)] {
        let links = probe.detail(task).links;
        let ends: Vec<_> = links.iter().map(|(link, task)| (*link, task.id)).collect();
        assert_eq!(ends, [(link, other)], "the detail has the link and the other task");
    }

    let change = Edit::ChangeLink { link: link.id, kind: LinkKind::StartToStart, lag: 960 };
    probe.submit(vec![change]);
    let changed = Link { kind: LinkKind::StartToStart, lag: 960, ..link };
    assert_eq!(link_in(probe.folder), Some(changed));
    probe.submit(vec![Edit::RemoveLink(link.id)]);
    assert_eq!(link_in(probe.folder), None);
    assert!(probe.detail(b).links.is_empty());
}

pub fn comments_are_in_the_detail(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let id = probe.create(probe.new_task("Task"));
    let add = |markup: &str, reply_to| {
        probe.submit(vec![Edit::AddComment { task: id, markup: markup.to_owned(), reply_to }]);
    };
    let texts =
        || -> Vec<String> { probe.detail(id).comments.into_iter().map(|c| c.markup).collect() };
    add("First", None);
    let [first] = &probe.detail(id).comments[..] else { panic!("one comment was added") };
    assert_eq!(first.author, probe.me());
    let first = first.id;
    add("Second", Some(first));
    assert_eq!(texts(), ["First", "Second"], "oldest first");
    assert_eq!(probe.detail(id).comments[1].reply_to, Some(first));

    probe.submit(vec![Edit::ChangeComment { comment: first, markup: "Changed".to_owned() }]);
    assert_eq!(texts(), ["Changed", "Second"]);
    let second = probe.detail(id).comments[1].id;
    probe.submit(vec![Edit::DeleteComment(second)]);
    assert_eq!(texts(), ["Changed"]);
}

pub fn undo_reverts_a_whole_batch(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let a = probe.create(probe.planned("A"));
    let b = probe.create(probe.planned("B"));
    let before = [probe.task(a), probe.task(b)];
    let receipt = probe.submit(vec![
        Edit::SetTitle(a, "New".to_owned()),
        Edit::SetTitle(a, "Newer".to_owned()),
        Edit::SetStatus(b, probe.done),
        Edit::SetSchedule(b, Schedule::UNSCHEDULED),
        Edit::DeleteTask(a),
        Edit::CreateTask(probe.new_task("C")),
    ]);
    ok(wait(probe.backend.undo(receipt.undo)), "undo");
    for before in before {
        assert_eq!(comparable(&probe.task(before.id)), comparable(&before));
    }
    let set = probe.tasks(Scope::Folder(probe.folder));
    assert!(!has(&set, receipt.created[0]), "a task created by the batch is still there");
}

pub fn undo_keeps_later_edits(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let id = probe.create(probe.new_task("Before"));
    let receipt = probe.submit(vec![Edit::SetTitle(id, "After".to_owned())]);
    probe.submit(vec![Edit::SetImportance(id, Importance::High)]);
    let later = probe.create(probe.new_task("Later"));
    ok(wait(probe.backend.undo(receipt.undo)), "undo");
    let task = probe.task(id);
    assert_eq!(task.title, "Before");
    assert_eq!(task.importance, Importance::High, "a later edit of another field is lost");
    assert_eq!(probe.task(later).title, "Later", "a later task is lost");
}

pub fn undoing_an_undo_brings_the_edit_back(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let id = probe.create(probe.new_task("Before"));
    let mut receipt = probe.submit(vec![Edit::SetTitle(id, "After".to_owned())]);
    for expected in ["Before", "After", "Before"] {
        receipt = ok(wait(probe.backend.undo(receipt.undo)), "undo");
        assert_eq!(probe.task(id).title, expected);
    }
}

pub fn titles_are_searchable(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let id = probe.create(probe.new_task("Calibrate the zanzibar gyroscope"));
    assert!(probe.finds("zanzibar", id));
    assert!(probe.finds("GYROSCOPE zanz", id), "case, order and unfinished words do not matter");
    assert!(!probe.finds("zanzibar submarine", id), "every word must match");

    probe.create(probe.new_task("Another zanzibar"));
    let query = SearchQuery { text: "zanzibar".to_owned(), limit: 1, full_text: false };
    assert_eq!(ok(wait(probe.backend.search(query)), "search").len(), 1, "the limit");

    probe.submit(vec![Edit::SetTitle(id, "Something else".to_owned())]);
    assert!(!probe.finds("zanzibar", id), "found by its old title");
}

pub fn local_values_are_kept(backend: Arc<dyn Backend>) {
    let load = |key: &str| ok(wait(backend.load_local(key.to_owned())), "load_local");
    let save = |key: &str, value: &str| {
        ok(wait(backend.save_local(key.to_owned(), value.to_owned())), "save_local");
    };
    assert_eq!(load("conformance/a"), None);
    save("conformance/a", "[1]");
    save("conformance/b", "{}");
    save("conformance/a", "[2]");
    assert_eq!(load("conformance/a").as_deref(), Some("[2]"));
    assert_eq!(load("conformance/b").as_deref(), Some("{}"));
}

pub fn synced_spaces_can_be_chosen(backend: Arc<dyn Backend>) {
    let Some(space) = backend.catalog().spaces.first().copied() else {
        panic!("the backend needs at least one space");
    };
    ok(wait(backend.set_synced(vec![space])), "set_synced");
    assert_eq!(backend.catalog().synced, [space]);
}

/// A backend with what the checks need to know about it.
struct Probe {
    backend: Arc<dyn Backend>,
    folder: FolderId,
    other: FolderId,
    active: StatusId,
    done: StatusId,
}

impl Probe {
    fn new(backend: Arc<dyn Backend>) -> Self {
        let catalog = backend.catalog();
        let mut folders: Vec<FolderId> = catalog.folders.keys().copied().collect();
        folders.sort_unstable();
        // Folders of unsynced spaces may be known without holding any tasks.
        let synced: BTreeSet<FolderId> =
            catalog.synced.iter().flat_map(|space| catalog.folders_under(*space)).collect();
        if !synced.is_empty() {
            folders.retain(|id| synced.contains(id));
        }
        let pick = |workflow, group| {
            let workflow = catalog.workflows.get(&workflow)?;
            let mut statuses = workflow.statuses.iter().filter_map(|id| catalog.statuses.get(id));
            statuses.find(|s| s.group == group && !s.hidden).map(|s| s.id)
        };
        let found = folders.iter().find_map(|&folder| {
            let workflow = catalog.workflow_of(folder)?;
            let active = pick(workflow, StatusGroup::Active)?;
            let done = pick(workflow, StatusGroup::Completed)?;
            let below = catalog.folders_under(folder);
            let other = folders.iter().copied().find(|other| {
                !below.contains(other) && !catalog.folders_under(*other).contains(&folder)
            })?;
            Some((folder, other, active, done))
        });
        let Some((folder, other, active, done)) = found else {
            panic!("the backend needs two separate folders and a workflow with a completed status");
        };
        Self { backend, folder, other, active, done }
    }

    fn me(&self) -> Option<crate::ContactId> {
        self.backend.catalog().me
    }

    fn new_task(&self, title: &str) -> NewTask {
        NewTask {
            title: title.to_owned(),
            folder: Some(self.folder),
            parent: None,
            status: None,
            schedule: Schedule::UNSCHEDULED,
            assignees: Vec::new(),
            importance: Importance::Normal,
            description: String::new(),
        }
    }

    /// With dates, because only those can be linked.
    fn planned(&self, title: &str) -> NewTask {
        let calendar = &self.backend.catalog().calendar;
        let schedule = calendar.plan(date(2027, 3, 1), date(2027, 3, 3), false);
        NewTask { schedule, ..self.new_task(title) }
    }

    fn submit(&self, edits: Vec<Edit>) -> Receipt {
        let what = format!("{edits:?}");
        ok(wait(self.backend.submit(EditBatch { label: "Check".to_owned(), edits })), &what)
    }

    fn create(&self, new: NewTask) -> TaskId {
        let receipt = self.submit(vec![Edit::CreateTask(new)]);
        let [id] = receipt.created[..] else {
            panic!("the receipt must name the created task, but has {:?}", receipt.created);
        };
        id
    }

    fn tasks(&self, scope: Scope) -> TaskSet {
        ok(wait(self.backend.tasks(scope)), "tasks")
    }

    fn task(&self, id: TaskId) -> Task {
        find(&self.tasks(Scope::Folder(self.folder)), id).clone()
    }

    fn detail(&self, id: TaskId) -> TaskDetail {
        ok(wait(self.backend.detail(id)), "detail")
    }

    fn finds(&self, text: &str, id: TaskId) -> bool {
        let query = SearchQuery { text: text.to_owned(), limit: 1_000, full_text: false };
        let hits = ok(wait(self.backend.search(query)), "search");
        hits.iter().any(|hit| hit.target == SearchTarget::Task(id))
    }

    fn text_field(&self) -> Option<FieldId> {
        let catalog = self.backend.catalog();
        let fields = catalog.fields.values().filter(|f| !f.read_only && f.kind == FieldKind::Text);
        fields.map(|f| f.id).min()
    }

    /// All folders that contain this one.
    fn above(&self, folder: FolderId) -> Vec<FolderId> {
        let catalog = self.backend.catalog();
        let holds = |id: &FolderId| *id != folder && catalog.folders_under(*id).contains(&folder);
        catalog.folders.keys().copied().filter(holds).collect()
    }
}

fn finish_to_start(predecessor: TaskId, successor: TaskId) -> Edit {
    Edit::AddLink { predecessor, successor, kind: LinkKind::FinishToStart, lag: 0 }
}

/// Without what a backend may set as it likes: the clock, the server and the sync state.
fn comparable(task: &Task) -> Task {
    let mut task = task.clone();
    task.updated = Timestamp::UNIX_EPOCH;
    task.completed = task.completed.map(|_| Timestamp::UNIX_EPOCH);
    task.sync = SyncState::Synced;
    task.permalink = None;
    task.rank.clear();
    task.assignees.sort_unstable();
    task.folders.sort_unstable();
    task.parents.sort_unstable();
    task
}

fn find(set: &TaskSet, id: TaskId) -> &Task {
    match set.tasks.iter().find(|task| task.id == id) {
        Some(task) => task,
        None => panic!("{id:?} is not in the set"),
    }
}

fn has(set: &TaskSet, id: TaskId) -> bool {
    set.tasks.iter().any(|task| task.id == id)
}

fn ids(set: &TaskSet) -> BTreeSet<TaskId> {
    set.tasks.iter().map(|task| task.id).collect()
}

fn by_id(set: &TaskSet) -> BTreeMap<TaskId, Task> {
    let map: BTreeMap<_, _> = set.tasks.iter().map(|t| (t.id, comparable(t))).collect();
    assert_eq!(map.len(), set.tasks.len(), "a set has every task once");
    map
}

fn links_by_id(set: &TaskSet) -> BTreeMap<crate::LinkId, Link> {
    let map: BTreeMap<_, _> = set.links.iter().map(|link| (link.id, *link)).collect();
    assert_eq!(map.len(), set.links.len(), "a set has every link once");
    map
}

fn wait_for_change(events: &async_channel::Receiver<Event>, id: TaskId) -> Changes {
    loop {
        match wait(events.recv()) {
            Ok(Event::Changed(changes)) if changes.reset || changes.tasks.contains(&id) => {
                return changes;
            }
            Ok(_) => {}
            Err(_) => panic!("the backend closed the channel of a subscriber"),
        }
    }
}

fn ok<T>(answer: Result<T, BackendError>, what: &str) -> T {
    match answer {
        Ok(value) => value,
        Err(error) => panic!("{what} failed: {error}"),
    }
}

/// Runs a future on this thread, like GTK's main context would, but not for ever.
fn wait<T>(future: impl Future<Output = T>) -> T {
    struct Unpark(Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let deadline = Instant::now() + PATIENCE;
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut TaskContext::from_waker(&waker)) {
            return value;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "no answer within {PATIENCE:?}");
        thread::park_timeout(left);
    }
}
