//! What a view can rely on when it runs against the demo.
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
#![expect(clippy::unwrap_used, reason = "helpers outside test functions fail the test, too")]

mod support;

use std::time::Duration;

use demo::known::{fields, folders, people, statuses, tasks};
use demo::{Clock, DataSet, DemoBackend, Options, Script, Sending};
use model::{
    Backend, BackendError, Edit, EditBatch, Event, FieldValue, FileUse, Importance, LinkKind,
    NewTask, NewsKind, Problem, Resolution, Schedule, Scope, SearchQuery, SearchTarget, Side,
    SyncPhase, SyncState, Task, TaskId, TaskSet,
};
use support::{drain, wait};

const HARBOR: Scope = Scope::Folder(folders::HARBOR_DRONE);

fn with(sending: Sending) -> DemoBackend {
    let clock = Clock::fixed();
    DemoBackend::with(DataSet::new(&clock), clock, Options { sending, ..Options::default() })
}

fn one(edit: Edit) -> EditBatch {
    EditBatch::one("Test", edit)
}

fn task(backend: &DemoBackend, id: TaskId) -> Task {
    wait(backend.detail(id)).unwrap().task
}

fn ids(set: &TaskSet) -> Vec<TaskId> {
    set.tasks.iter().map(|task| task.id).collect()
}

fn new_task(title: &str) -> NewTask {
    NewTask {
        title: title.to_owned(),
        folder: Some(folders::HARBOR_DRONE),
        parent: None,
        status: None,
        schedule: Schedule::UNSCHEDULED,
        assignees: vec![people::RAVI],
        importance: Importance::Normal,
        description: String::new(),
        place: None,
    }
}

#[test]
fn scopes_include_subfolders_subtasks_and_survive_cycles() {
    let backend = DemoBackend::new();
    let count = |folder| wait(backend.tasks(Scope::Folder(folder))).unwrap().tasks.len();
    // The numbers next to the projects in the mockups.
    assert_eq!(count(folders::HARBOR_DRONE), 20);
    assert_eq!(count(folders::ESTUARY_MAPPER), 64);
    assert_eq!(count(folders::EMPTY), 0);
    assert_eq!(count(folders::SHARED_TOOLING), count(folders::RELEASE_ENGINEERING));
    assert!(count(folders::FIELD_ROBOTICS) > 84);

    let gone = wait(backend.tasks(Scope::Folder(model::FolderId(12_345))));
    assert_eq!(gone, Err(BackendError::NotFound));
}

#[test]
fn my_work_has_something_in_every_group() {
    let backend = DemoBackend::new();
    let mine = wait(backend.tasks(Scope::MyWork)).unwrap();
    let today = backend.clock().today();
    let due: Vec<_> = mine.tasks.iter().map(|task| task.schedule.due()).collect();
    let days = |due: &Option<jiff::civil::Date>| due.map(|d| (d - today).get_days());
    let count = |test: fn(i32) -> bool| due.iter().filter_map(days).filter(|d| test(*d)).count();
    assert!(count(|d| d < 0) >= 2, "overdue");
    assert!(count(|d| d == 0) >= 2, "today");
    assert!(count(|d| (1..=6).contains(&d)) >= 2, "this week");
    assert!(count(|d| d > 6) >= 2, "later");
    assert!(due.iter().filter(|due| due.is_none()).count() >= 2, "no date");
    assert!(mine.tasks.iter().all(|task| task.assignees.contains(&people::RAVI)));
    assert!(mine.tasks.iter().all(|task| task.completed.is_none()));
}

#[test]
fn starts_with_pending_and_troubled_edits() {
    let backend = DemoBackend::new();
    assert_eq!(backend.sync_status().pending, 2);
    let pending = task(&backend, tasks::CHART_PACKS);
    assert_eq!((pending.status, pending.sync), (statuses::BLOCKED, SyncState::Pending));

    let attention = wait(backend.attention()).unwrap();
    let expected = [tasks::CONFLICT, tasks::REJECTED, tasks::MAYBE_SENT, tasks::GONE];
    assert_eq!(attention.iter().map(|item| item.task).collect::<Vec<_>>(), expected.map(Some));
    assert!(attention.iter().all(|item| !item.task_title.is_empty()));
    for id in [tasks::CONFLICT, tasks::REJECTED, tasks::MAYBE_SENT] {
        assert_eq!(task(&backend, id).sync, SyncState::NeedsAttention);
    }
    // A refused value gives way, a comment that may be lost does not.
    assert_ne!(task(&backend, tasks::REJECTED).status, statuses::DONE);
    let detail = wait(backend.detail(tasks::MAYBE_SENT)).unwrap();
    assert_eq!(detail.comments.last().map(|c| c.sync), Some(SyncState::NeedsAttention));
    assert_eq!(wait(backend.detail(tasks::GONE)), Err(BackendError::NotFound));
}

#[test]
fn an_edit_is_visible_at_once_and_announced_once() {
    let backend = DemoBackend::new();
    let events = backend.subscribe();
    let before = wait(backend.tasks(HARBOR)).unwrap().generation;
    let id = tasks::WATER_INGRESS_TEST;
    let edit = Edit::SetStatus(id, statuses::DONE);
    wait(backend.submit(one(edit))).unwrap();

    let now = task(&backend, id);
    assert_eq!((now.status, now.sync), (statuses::DONE, SyncState::Synced));
    assert_eq!(now.completed, Some(backend.clock().now().timestamp()));
    let events = drain(&events);
    let [Event::Changed(changes)] = &events[..] else { panic!("{events:?}") };
    assert_eq!(changes.tasks, [id]);
    assert!(changes.generation > before);

    let patch = wait(backend.patch(HARBOR, vec![id, tasks::OVERDUE])).unwrap();
    assert_eq!(patch.present, [now]);
    assert_eq!(patch.absent, [tasks::OVERDUE]);
    assert_eq!(patch.links.len(), 2);
}

/// Every edit of a value or a list, on a task where it changes something.
fn all_kinds() -> Vec<Edit> {
    let id = tasks::SHORELINE_DRIFT;
    vec![
        Edit::SetTitle(id, "Drift model".to_owned()),
        Edit::SetStatus(id, statuses::DONE),
        Edit::SetImportance(id, Importance::High),
        Edit::SetSchedule(id, Schedule::UNSCHEDULED),
        Edit::SetField(id, fields::MASS, Some(FieldValue::Number("12".to_owned()))),
        Edit::SetField(id, fields::SUBSYSTEM, None),
        Edit::SetDescription(id, "New".to_owned()),
        Edit::AddAssignee(id, people::MARA),
        Edit::RemoveAssignee(id, people::RAVI),
        Edit::AddFolder(id, folders::TELEMETRY),
        Edit::RemoveFolder(id, folders::HARBOR_DRONE),
        Edit::AddParent(id, tasks::AIRFRAME),
        Edit::RemoveParent(id, tasks::NAVIGATION),
        Edit::MoveNextTo { task: id, anchor: tasks::AIRFRAME, side: Side::Above },
        Edit::AddLink {
            predecessor: id,
            successor: tasks::CHART_PACKS,
            kind: LinkKind::StartToFinish,
            lag: -480,
        },
        Edit::ChangeLink { link: model::LinkId(5), kind: LinkKind::StartToStart, lag: 960 },
        Edit::RemoveLink(model::LinkId(4)),
        Edit::AddComment { task: id, markup: "Hello".to_owned(), reply_to: None },
        Edit::ChangeComment { comment: model::CommentId(2), markup: "Changed".to_owned() },
        Edit::DeleteComment(model::CommentId(3)),
        Edit::AddAttachment { task: id, path: "/tmp/plan.txt".into() },
        Edit::DeleteTask(id),
    ]
}

/// The task and its surroundings, without what is allowed to differ after an undo.
fn snapshot(backend: &DemoBackend) -> (TaskSet, Option<model::TaskDetail>) {
    let mut set = wait(backend.tasks(Scope::Folder(folders::FIELD_ROBOTICS))).unwrap();
    set.generation = 0;
    let mut detail = wait(backend.detail(tasks::SHORELINE_DRIFT)).ok();
    let related = detail.iter_mut().flat_map(|detail| {
        let others = detail.links.iter_mut().map(|(_, task)| task);
        let others = others.chain(&mut detail.parents).chain(&mut detail.subtasks);
        others.chain([&mut detail.task])
    });
    for task in set.tasks.iter_mut().chain(related) {
        task.updated = task.created;
        task.completed = None;
        task.sync = SyncState::Synced;
    }
    (set, detail)
}

#[test]
fn cap_undo__unsent_and_sent_edits_of_every_kind_can_be_undone_and_redone() {
    for sending in [Sending::OnRequest, Sending::AtOnce] {
        for edit in all_kinds() {
            let backend = with(sending);
            let before = snapshot(&backend);
            let pending = backend.sync_status().pending;
            let done = wait(backend.submit(one(edit.clone()))).unwrap();
            let after = snapshot(&backend);
            assert_ne!(before, after, "{edit:?} did nothing");

            let undone = wait(backend.undo(done.undo)).unwrap();
            assert_eq!(snapshot(&backend), before, "undo of {edit:?}, {sending:?}");
            assert_eq!(backend.sync_status().pending, pending, "nothing is left to send");

            let redone = wait(backend.undo(undone.undo)).unwrap();
            assert_eq!(snapshot(&backend), after, "redo of {edit:?}, {sending:?}");
            wait(backend.undo(redone.undo)).unwrap();
            assert_eq!(snapshot(&backend), before, "second undo of {edit:?}, {sending:?}");
            assert_eq!(wait(backend.undo(done.undo)), Err(BackendError::NotFound));
        }
    }
}

#[test]
fn cap_undo__batch_reverts_all_tasks_together() {
    let backend = with(Sending::OnRequest);
    let set = wait(backend.tasks(Scope::Folder(folders::ESTUARY_MAPPER))).unwrap();
    let edits = ids(&set).into_iter().map(|id| Edit::SetStatus(id, statuses::ON_HOLD)).collect();
    let batch = EditBatch { label: "Set status".to_owned(), edits };
    let events = backend.subscribe();
    let receipt = wait(backend.submit(batch)).unwrap();
    // Half of the batch has reached Wrike by the time the user changes their mind.
    backend.sync_now();
    wait(backend.undo(receipt.undo)).unwrap();
    let after = wait(backend.tasks(Scope::Folder(folders::ESTUARY_MAPPER))).unwrap();
    let statuses = |set: &TaskSet| set.tasks.iter().map(|task| task.status).collect::<Vec<_>>();
    assert_eq!(statuses(&after), statuses(&set));
    let changes = drain(&events).into_iter().filter(|event| matches!(event, Event::Changed(_)));
    assert_eq!(changes.count(), 3, "submit, sync and undo are announced once each");
}

#[test]
fn a_batch_is_accepted_as_a_whole_or_not_at_all() {
    let backend = DemoBackend::new();
    let events = backend.subscribe();
    let before = snapshot(&backend);
    let edits = vec![
        Edit::SetImportance(tasks::SHORELINE_DRIFT, Importance::High),
        Edit::SetTitle(tasks::NAVIGATION, "  ".to_owned()),
    ];
    let result = wait(backend.submit(EditBatch { label: "Test".to_owned(), edits }));
    assert!(matches!(result, Err(BackendError::Invalid(_))), "{result:?}");
    assert_eq!(snapshot(&backend), before);
    assert_eq!(drain(&events), []);
}

#[test]
fn senseless_edits_are_refused_with_a_reason() {
    let id = tasks::NAVIGATION;
    let link = |predecessor, successor| Edit::AddLink {
        predecessor,
        successor,
        kind: LinkKind::FinishToStart,
        lag: 0,
    };
    let invalid = [
        Edit::CreateTask(new_task(" ")),
        Edit::CreateTask(NewTask { folder: None, ..new_task("Nowhere") }),
        Edit::AddAssignee(id, people::FORMER),
        Edit::SetField(id, fields::RISK_SCORE, None),
        Edit::AddParent(id, tasks::DEPTH_FILTER),
        Edit::AddParent(id, id),
        link(id, id),
        link(tasks::SHORELINE_DRIFT, tasks::SONAR_DRIVER),
        link(tasks::SONAR_DRIVER, tasks::SHORELINE_DRIFT),
        Edit::AddComment { task: id, markup: "\n".to_owned(), reply_to: None },
    ];
    let backend = DemoBackend::new();
    for edit in invalid {
        let result = wait(backend.submit(one(edit.clone())));
        assert!(matches!(result, Err(BackendError::Invalid(_))), "{edit:?}: {result:?}");
    }
    let missing = [
        Edit::SetTitle(TaskId(7), "Hello".to_owned()),
        Edit::SetTitle(tasks::GONE, "Hello".to_owned()),
        Edit::RemoveLink(model::LinkId(7_777)),
        Edit::DeleteComment(model::CommentId(7_777)),
    ];
    for edit in missing {
        assert_eq!(wait(backend.submit(one(edit))), Err(BackendError::NotFound));
    }
}

#[test]
fn a_new_task_is_usable_before_it_is_sent() {
    let backend = with(Sending::OnRequest);
    let receipt = wait(backend.submit(one(Edit::CreateTask(new_task("Buy flares"))))).unwrap();
    let [id] = receipt.created[..] else { panic!("{receipt:?}") };
    let made = task(&backend, id);
    assert_eq!((made.status, made.author), (statuses::BACKLOG, Some(people::RAVI)));
    assert_eq!((made.sync, &made.permalink), (SyncState::Pending, &None));
    let set = wait(backend.tasks(HARBOR)).unwrap();
    assert_eq!(set.tasks.iter().map(|task| &task.rank).max(), Some(&made.rank), "on top");

    wait(backend.submit(one(Edit::SetImportance(id, Importance::High)))).unwrap();
    backend.sync_now();
    let sent = task(&backend, id);
    assert_eq!((sent.importance, sent.sync), (Importance::High, SyncState::Synced));
    assert!(sent.permalink.is_some());

    // The first undo reverses the importance's batch only if asked; the create undoes everything.
    wait(backend.undo(receipt.undo)).unwrap();
    assert_eq!(wait(backend.detail(id)), Err(BackendError::NotFound));
}

#[test]
fn deleting_a_task_takes_its_subtasks_but_not_shared_ones() {
    let backend = DemoBackend::new();
    let estuary = Scope::Folder(folders::ESTUARY_MAPPER);
    let events = backend.subscribe();
    // The sonar stack shares one subtask with the mapping software.
    wait(backend.submit(one(Edit::DeleteTask(TaskId(219))))).unwrap();
    let left = ids(&wait(backend.tasks(estuary)).unwrap());
    assert!(!left.contains(&tasks::MANY_ATTACHMENTS));
    assert!(left.contains(&tasks::TWO_PARENTS));
    let events = drain(&events);
    let Some(Event::Changed(changes)) = events.first() else { panic!("{events:?}") };
    assert!(changes.tasks.contains(&tasks::MARKUP_IN_TITLE), "subtasks change, too");
}

#[test]
fn a_refused_edit_returns_and_can_be_tried_again() {
    let backend = DemoBackend::new();
    let events = backend.subscribe();
    let id = tasks::WATER_INGRESS_TEST;
    let old = task(&backend, id).status;
    backend.refuse_next("Only the project owner may finish this task.");
    wait(backend.submit(one(Edit::SetStatus(id, statuses::DONE)))).unwrap();

    let now = task(&backend, id);
    assert_eq!((now.status, now.sync), (old, SyncState::NeedsAttention));
    assert!(drain(&events).contains(&Event::Attention(5)));
    let item = wait(backend.attention()).unwrap().pop().unwrap();
    assert_eq!(item.edit, Edit::SetStatus(id, statuses::DONE));
    assert!(matches!(item.problem, Problem::Rejected { message } if message.contains("owner")));

    wait(backend.resolve(item.id, Resolution::UseMine)).unwrap();
    let now = task(&backend, id);
    assert_eq!((now.status, now.sync), (statuses::DONE, SyncState::Synced));
    assert_eq!(wait(backend.resolve(item.id, Resolution::UseMine)), Err(BackendError::NotFound));
}

#[test]
fn a_rule_refuses_matching_edits_only() {
    let backend = DemoBackend::new();
    backend.refuse_when(|edit| {
        matches!(edit, Edit::SetSchedule(..)).then(|| "The dates are locked.".to_owned())
    });
    let id = tasks::DEPTH_FILTER;
    wait(backend.submit(one(Edit::SetSchedule(id, Schedule::UNSCHEDULED)))).unwrap();
    wait(backend.submit(one(Edit::SetImportance(id, Importance::Low)))).unwrap();
    let now = task(&backend, id);
    assert!(now.schedule.due().is_some());
    assert_eq!(now.importance, Importance::Low);
}

#[test]
fn a_colleague_changing_the_same_value_is_a_conflict_and_another_value_is_not() {
    for how in [Resolution::UseMine, Resolution::Discard] {
        let backend = with(Sending::OnRequest);
        let id = tasks::SONAR_DRIVER;
        let mine = Edit::SetTitle(id, "Mine".to_owned());
        wait(backend.submit(one(mine))).unwrap();
        wait(backend.submit(one(Edit::SetImportance(id, Importance::High)))).unwrap();
        let theirs = Edit::SetTitle(id, "Theirs".to_owned());
        backend.colleague(people::INES, &theirs).unwrap();
        backend.colleague(people::INES, &Edit::AddAssignee(id, people::MARA)).unwrap();
        let now = task(&backend, id);
        assert_eq!(now.title, "Mine", "an unsent edit stays on top");
        assert_eq!(now.assignees, [people::INES, people::MARA]);

        backend.sync_now();
        let now = task(&backend, id);
        assert_eq!((now.title.as_str(), now.importance), ("Theirs", Importance::High));
        let item = wait(backend.attention()).unwrap().pop().unwrap();
        let problem = Problem::Conflict { mine: "Mine".into(), theirs: "Theirs".into() };
        assert_eq!(item.problem, problem);

        wait(backend.resolve(item.id, how)).unwrap();
        backend.sync_now();
        let now = task(&backend, id);
        let expected = if how == Resolution::UseMine { "Mine" } else { "Theirs" };
        assert_eq!((now.title.as_str(), now.sync), (expected, SyncState::Synced));
    }
}

#[test]
fn my_own_edits_never_conflict_with_each_other() {
    let backend = with(Sending::OnRequest);
    let id = tasks::SONAR_DRIVER;
    let set =
        |title: &str| wait(backend.submit(one(Edit::SetTitle(id, title.to_owned())))).unwrap();
    let first = set("One");
    set("Two");
    // The second edit was made on top of the first, which now disappears.
    wait(backend.undo(first.undo)).unwrap();
    set("Three");
    backend.sync_now();
    assert_eq!(task(&backend, id).title, "Three");
    assert_eq!(wait(backend.attention()).unwrap().len(), 4, "only those from the start");
}

#[test]
fn editing_a_task_a_colleague_deleted_can_bring_it_back() {
    let backend = with(Sending::OnRequest);
    let id = tasks::HARBOR_TRIAL;
    wait(backend.submit(one(Edit::SetImportance(id, Importance::High)))).unwrap();
    backend.colleague(people::INES, &Edit::DeleteTask(id)).unwrap();
    backend.sync_now();
    let item = wait(backend.attention()).unwrap().pop().unwrap();
    assert_eq!((item.task, item.problem), (Some(id), Problem::TaskGone));
    wait(backend.resolve(item.id, Resolution::UseMine)).unwrap();
    backend.sync_now();
    assert_eq!(task(&backend, id).importance, Importance::High);
}

#[test]
fn every_troubled_edit_of_the_data_set_can_be_resolved() {
    for how in [Resolution::UseMine, Resolution::Discard] {
        let backend = DemoBackend::new();
        for item in wait(backend.attention()).unwrap() {
            wait(backend.resolve(item.id, how)).unwrap();
        }
        assert_eq!(wait(backend.attention()).unwrap(), []);
        let comments = wait(backend.detail(tasks::MAYBE_SENT)).unwrap().comments;
        assert_eq!(comments.len(), usize::from(how == Resolution::UseMine));
    }
}

#[test]
fn edits_wait_while_offline() {
    let backend = DemoBackend::new();
    let events = backend.subscribe();
    backend.set_phase(SyncPhase::Offline);
    let id = tasks::WATER_INGRESS_TEST;
    wait(backend.submit(one(Edit::SetImportance(id, Importance::High)))).unwrap();
    backend.sync_now();
    assert_eq!(task(&backend, id).sync, SyncState::Pending);
    assert_eq!(backend.sync_status().pending, 3);
    let file = wait(backend.detail(tasks::HULL_TOLERANCES)).unwrap().attachments[0].id;
    assert_eq!(wait(backend.attachment_file(file)), Err(BackendError::Offline));

    backend.set_phase(SyncPhase::Idle);
    assert_eq!(task(&backend, id).sync, SyncState::Synced);
    let told = drain(&events).into_iter().filter_map(|event| match event {
        Event::Sync(status) => Some(status.pending),
        _ => None,
    });
    assert_eq!(told.collect::<Vec<_>>(), [2, 3, 3, 3, 2]);

    backend.send_now();
    assert_eq!(backend.sync_status().pending, 0);
    assert_eq!(task(&backend, tasks::CHART_PACKS).sync, SyncState::Synced);
}

#[test]
fn a_busy_morning_reaches_every_subscriber() {
    let backend = DemoBackend::new();
    let (first, second) = (backend.subscribe(), backend.subscribe());
    backend.play_now(&Script::busy_morning()).unwrap();
    let events = drain(&first);
    assert_eq!(events.len(), 7);
    assert_eq!(events, drain(&second));
    assert!(task(&backend, tasks::WATER_INGRESS_TEST).assignees.contains(&people::RAVI));
    let comments = wait(backend.detail(tasks::SHORELINE_DRIFT)).unwrap().comments;
    assert_eq!(comments.last().and_then(|comment| comment.author), Some(people::INES));
}

#[test]
fn colleagues_make_news_and_the_user_does_not() {
    let backend = DemoBackend::new();
    let news = || wait(backend.take_news()).unwrap();
    assert_eq!(news(), [], "what the data set starts with is no news");
    backend.play_now(&Script::busy_morning()).unwrap();
    let [mention, assignment] = &news()[..] else { panic!("a mention and an assignment") };
    assert_eq!(mention.task, tasks::SHORELINE_DRIFT);
    let what = NewsKind::Mentioned {
        by: Some(people::INES),
        text: "@Ravi Venn the harbor mouth looks right now. Thank you!".to_owned(),
    };
    assert_eq!(mention.what, what);
    assert_eq!(assignment.task, tasks::WATER_INGRESS_TEST);
    assert_eq!(assignment.what, NewsKind::Assigned);
    assert_eq!(assignment.task_title, task(&backend, tasks::WATER_INGRESS_TEST).title);
    assert_eq!(news(), [], "given out once");

    // Assigned already, taken away before anybody was told, and not about the user.
    let edit = |edit| backend.colleague(people::MARA, &edit).unwrap();
    edit(Edit::AddAssignee(tasks::WATER_INGRESS_TEST, people::RAVI));
    edit(Edit::AddAssignee(tasks::NAVIGATION, people::RAVI));
    edit(Edit::RemoveAssignee(tasks::NAVIGATION, people::RAVI));
    edit(Edit::AddAssignee(tasks::NAVIGATION, people::INES));
    let markup = "Ravi Venn, no mention".to_owned();
    edit(Edit::AddComment { task: tasks::NAVIGATION, markup, reply_to: None });
    assert_eq!(news(), []);
}

#[test]
fn delayed_answers_and_confirmations_arrive_in_order() {
    let clock = Clock::fixed();
    let options = Options {
        latency: Duration::from_millis(20),
        sending: Sending::After(Duration::from_millis(40)),
    };
    let backend = DemoBackend::with(DataSet::new(&clock), clock, options);
    let events = backend.subscribe();
    let id = tasks::WATER_INGRESS_TEST;
    // Nobody waits for the first reply; the edit must happen all the same.
    drop(backend.submit(one(Edit::SetImportance(id, Importance::High))));
    let seen = wait(backend.detail(id)).unwrap().task;
    assert_eq!((seen.importance, seen.sync), (Importance::High, SyncState::Pending));
    let mut pending = Vec::new();
    while pending.len() < 2 {
        if let Event::Sync(status) = events.recv_blocking().unwrap() {
            pending.push(status.pending);
        }
    }
    assert_eq!(pending, [3, 2]);
    assert_eq!(task(&backend, id).sync, SyncState::Synced);
}

#[test]
fn a_script_plays_in_the_background() {
    let backend = DemoBackend::new();
    let events = backend.subscribe();
    let edit = Edit::SetTitle(tasks::NAVIGATION, "Navigation and charts".to_owned());
    let wait_a_little = Duration::from_millis(5);
    backend
        .play(Script::new().then(wait_a_little, demo::Step::Colleague(people::MARA, edit.clone())));
    let Ok(Event::Changed(changes)) = events.recv_blocking() else { panic!("no change") };
    assert_eq!(changes.tasks, [tasks::NAVIGATION]);
}

#[test]
fn threads_can_share_one_backend() {
    let backend = with(Sending::OnRequest);
    let set = ids(&wait(backend.tasks(Scope::Folder(folders::ESTUARY_MAPPER))).unwrap());
    let before = backend.sync_status().pending;
    std::thread::scope(|scope| {
        for part in set.chunks(16) {
            let backend = backend.clone();
            scope.spawn(move || {
                for id in part {
                    let title = format!("Task {}", id.0);
                    wait(backend.submit(one(Edit::SetTitle(*id, title)))).unwrap();
                    backend.sync_now();
                    wait(backend.tasks(Scope::MyWork)).unwrap();
                }
            });
        }
    });
    assert!(set.iter().all(|id| task(&backend, *id).title == format!("Task {}", id.0)));
    assert_eq!(backend.sync_status().pending, before);
}

#[test]
fn search_finds_titles_first_and_text_on_request() {
    let backend = DemoBackend::new();
    let search = |text: &str, full_text| {
        let query = SearchQuery { text: text.to_owned(), limit: 20, full_text };
        wait(backend.search(query)).unwrap()
    };
    let titles: Vec<String> = search("drift", false).into_iter().map(|hit| hit.title).collect();
    assert_eq!(titles, ["Drift logger battery swap", "Shoreline drift model"]);
    let hits = search("harbor drone", false);
    assert_eq!(hits[0].target, SearchTarget::Folder(folders::HARBOR_DRONE));
    assert_eq!(hits[0].location, "Field Robotics / Programs");

    let hits = search("harbor mouth", true);
    let comment = hits.iter().find(|hit| matches!(hit.target, SearchTarget::Comment(..))).unwrap();
    assert_eq!(comment.location, "Field Robotics / Programs / Harbor Drone");
    assert!(comment.excerpt.as_ref().is_some_and(|text| text.contains("harbor mouth")));
    assert!(search("checkbox", true).is_empty(), "markup is not text");
    assert!(search("  ", true).is_empty());
    assert_eq!(search("e", true).len(), 20);
}

#[test]
fn attachments_open_as_files() {
    let backend = DemoBackend::new();
    let files = wait(backend.detail(tasks::MANY_ATTACHMENTS)).unwrap().attachments;
    let mut paths = Vec::new();
    for file in &files {
        let path = wait(backend.attachment_file(file.id)).unwrap();
        assert_eq!(path.file_name().unwrap().to_str().unwrap(), file.name);
        assert!(std::fs::metadata(&path).unwrap().len() > 0);
        paths.push(path);
    }
    drop(backend);
    assert!(paths.iter().all(|path| !path.exists()), "removed with the backend");

    let backend = DemoBackend::new();
    let path = std::path::PathBuf::from("/somewhere/photo.jpg");
    let edit = Edit::AddAttachment { task: tasks::NAVIGATION, path: path.clone() };
    wait(backend.submit(one(edit))).unwrap();
    let detail = wait(backend.detail(tasks::NAVIGATION)).unwrap();
    assert_eq!(
        (detail.attachments[0].name.as_str(), detail.task.attachment_count),
        ("photo.jpg", 1)
    );
    assert_eq!(wait(backend.attachment_file(detail.attachments[0].id)), Ok(path));
}

#[test]
fn local_state_and_synced_spaces_are_kept() {
    let backend = DemoBackend::new();
    let events = backend.subscribe();
    assert_eq!(wait(backend.load_local("stars".to_owned())), Ok(None));
    wait(backend.save_local("stars".to_owned(), "[11]".to_owned())).unwrap();
    assert_eq!(wait(backend.load_local("stars".to_owned())), Ok(Some("[11]".to_owned())));

    wait(backend.set_synced(vec![folders::PERSONAL])).unwrap();
    assert_eq!(backend.catalog().synced, [folders::PERSONAL]);
    assert_eq!(drain(&events), [Event::CatalogChanged]);
    let project = wait(backend.set_synced(vec![folders::HARBOR_DRONE]));
    assert_eq!(project, Err(BackendError::NotFound));

    backend.set_viewing(Some(HARBOR), Some(tasks::NAVIGATION));
    assert_eq!(backend.viewing(), (Some(HARBOR), Some(tasks::NAVIGATION)));
}

#[test]
fn cap_instant_views__offline_large_folder_is_ready_in_time() {
    let clock = Clock::fixed();
    let data = DataSet::with_generated(&clock, 5_000);
    let backend = DemoBackend::with(data, clock, Options::default());
    backend.set_phase(SyncPhase::Offline);
    let start = std::time::Instant::now();
    let set = wait(backend.tasks(Scope::Folder(folders::GENERATED))).unwrap();
    let took = start.elapsed();
    assert_eq!(set.tasks.len(), 5_000);
    assert!(took < Duration::from_millis(100), "{took:?}");
}

#[test]
fn the_interactive_plan_surrounds_today() {
    let backend = DemoBackend::interactive();
    let today = Clock::system().today();
    let due = task(&backend, tasks::DUE_TODAY).schedule.due().unwrap();
    assert!((today - due).get_days().abs() <= 7, "{due} is not near {today}");
    let id = tasks::WATER_INGRESS_TEST;
    wait(backend.submit(one(Edit::SetImportance(id, Importance::High)))).unwrap();
    assert_eq!(task(&backend, id).sync, SyncState::Pending, "confirmed a moment later");
}

#[test]
fn files_take_space_until_they_are_forgotten() {
    let backend = DemoBackend::new();
    let files = wait(backend.detail(tasks::MANY_ATTACHMENTS)).unwrap().attachments;
    assert_eq!(wait(backend.file_use()).unwrap().bytes, 0);
    let limit = wait(backend.file_use()).unwrap().limit;
    let paths: Vec<_> =
        files[..2].iter().map(|file| wait(backend.attachment_file(file.id)).unwrap()).collect();
    let used = FileUse { files: 2, bytes: 18_204 + 17_950, limit };
    assert_eq!(wait(backend.file_use()), Ok(used));
    assert_eq!(wait(backend.set_file_limit(50_000)), Ok(FileUse { limit: 50_000, ..used }));
    let nothing = FileUse { files: 0, bytes: 0, limit: 50_000 };
    assert_eq!(wait(backend.forget_files()), Ok(nothing));
    assert!(paths.iter().all(|path| !path.exists()));
    assert_eq!(wait(backend.attachment_file(files[0].id)).as_ref(), Ok(&paths[0]), "it comes back");
}

#[test]
fn a_large_download_tells_how_far_it_is_and_can_be_given_up() {
    let backend = DemoBackend::interactive_with(Duration::from_millis(1));
    let files = wait(backend.detail(tasks::MANY_ATTACHMENTS)).unwrap().attachments;
    let find = |name: &str| files.iter().find(|file| file.name == name).unwrap();
    let small = find("notes.txt");
    let reply = backend.attachment_file(small.id);
    assert!(
        backend.attachment_progress(small.id).recv_blocking().is_err(),
        "there is nothing to see"
    );
    assert!(wait(reply).unwrap().is_file());

    let photo = find("winch.jpg");
    let reply = backend.attachment_file(photo.id);
    let progress = backend.attachment_progress(photo.id);
    let mut seen = Vec::new();
    while let Ok(now) = progress.recv_blocking() {
        assert_eq!(now.total, photo.size);
        seen.push(now.done);
    }
    assert!(seen.len() > 2 && seen.is_sorted(), "{seen:?}");
    assert!(wait(reply).unwrap().is_file());

    let raw = find("raw-casts.tar.zst");
    let reply = backend.attachment_file(raw.id);
    let progress = backend.attachment_progress(raw.id);
    assert!(progress.recv_blocking().is_ok());
    drop(reply);
    while progress.recv_blocking().is_ok() {}
    assert_eq!(wait(backend.file_use()).unwrap().files, 2, "it did not arrive");
}
