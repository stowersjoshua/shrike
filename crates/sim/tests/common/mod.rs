//! Short names for requests, and random ones.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]
#![expect(clippy::panic, reason = "an unexpected answer is a failed test")]
#![allow(dead_code, clippy::allow_attributes, reason = "not every test file uses everything")]

use std::path::PathBuf;

use api::request::*;
use api::wire::{self, RelationType};
use api::{Id, InstantRange, NetError, Reply, Request};
use jiff::Timestamp;
use jiff::civil::date;
use sim::{Rng, Sim};

pub fn tasks(reply: Reply) -> Vec<wire::Task> {
    let Reply::Tasks(page) = reply else { panic!("expected tasks, got {reply:?}") };
    page.items
}

pub fn task(sim: &Sim, id: &Id) -> wire::Task {
    sim.world().task(id).unwrap()
}

pub fn code(result: Result<Reply, NetError>) -> u16 {
    match result {
        Err(NetError::Status { code, .. }) => code,
        other => panic!("expected an error with a code, got {other:?}"),
    }
}

pub fn update(id: &Id, change: TaskChange) -> Request {
    Request::UpdateTask { id: id.clone(), change }
}

pub fn dates(id: &Id, dates: Dates) -> Request {
    update(id, TaskChange { dates: Some(dates), ..Default::default() })
}

pub fn retitle(id: &Id, title: &str) -> Request {
    update(id, TaskChange { title: Some(title.into()), ..Default::default() })
}

pub fn get(ids: &[&Id]) -> Request {
    Request::GetTasks { ids: ids.iter().copied().cloned().collect(), fields: vec![] }
}

/// All tasks, subtasks included, oldest change first.
pub fn all_tasks() -> TaskQuery {
    TaskQuery {
        sub_tasks: true,
        sort_field: Some(TaskSort::UpdatedDate),
        sort_order: Some(SortOrder::Ascending),
        page_size: Some(1000),
        ..Default::default()
    }
}

pub fn list(query: TaskQuery) -> Request {
    Request::ListTasks { scope: TaskScope::Account, query }
}

/// The full pull that `docs/research/sync-engine.md` describes: pages by `updatedDate`, tokens
/// only within one second. Returns the ids in order of arrival, without repetitions.
pub fn walk(sim: &mut Sim, fields: &[TaskListField]) -> Vec<Id> {
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut since = Timestamp::UNIX_EPOCH;
    let mut token = None;
    loop {
        let query = TaskQuery {
            updated_date: Some(InstantRange::since(since)),
            next_page_token: token.take(),
            fields: fields.to_vec(),
            ..all_tasks()
        };
        let Reply::Tasks(page) = sim.handle(&list(query)).unwrap() else { panic!("no tasks") };
        let last = page.items.last().and_then(|task| task.updated_date);
        found.extend(
            page.items.into_iter().map(|task| task.id).filter(|id| seen.insert(id.clone())),
        );
        let Some(next) = page.next_page_token else { return found };
        let last = last.unwrap();
        if last == since { token = Some(next) } else { since = last }
    }
}

/// Any request, sensible or not, about the items of this world.
pub fn random_request(rng: &mut Rng, sim: &Sim) -> Request {
    let world = sim.world();
    let all = world.tasks();
    let folders = world.folders();
    let mut task = || match rng.below(25) {
        0 => Id::from("nonsense"),
        1 => Id::from("IEASIMULKQ999999"),
        _ => rng.pick(&all).map(|task| task.id.clone()).unwrap_or_default(),
    };
    let (one, two, three) = (task(), task(), task());
    let mut folder = || rng.pick(&folders).map(|folder| folder.id.clone()).unwrap_or_default();
    let (here, there) = (folder(), folder());
    let people = world.contacts();
    let person = rng.pick(&people).map(|person| person.id.clone()).unwrap_or_default();
    let fields = world.custom_fields();
    let field = rng.pick(&fields).map(|field| field.id.clone()).unwrap_or_default();
    let links = world.dependencies();
    let link = rng.pick(&links).map(|link| link.id.clone()).unwrap_or_else(|| "nonsense".into());
    let comments = world.comments();
    let comment =
        rng.pick(&comments).map(|row| row.id.clone()).unwrap_or_else(|| "nonsense".into());
    let statuses: Vec<Id> = world
        .workflows()
        .into_iter()
        .flat_map(|workflow| workflow.custom_statuses.unwrap_or_default())
        .map(|status| status.id)
        .collect();
    let status = rng.pick(&statuses).cloned();
    let day = |rng: &mut Rng| date(2026, 3, 1 + rng.below(28) as i8);
    let word = format!("Word {}", rng.below(1000));
    match rng.below(30) {
        0 => retitle(&one, if rng.chance(0.1) { "" } else { &word }),
        1 => update(&one, TaskChange { custom_status: status, ..Default::default() }),
        2 | 3 => {
            let (start, due) = (day(rng), day(rng));
            dates(&one, Dates::span(start, due).with_work_on_weekends(rng.chance(0.2)))
        }
        4 => dates(&one, Dates::length(day(rng), rng.below(5000) as i64)),
        5 => dates(&one, Dates::milestone(day(rng))),
        6 => dates(&one, Dates { duration: Some(480), ..Default::default() }),
        7 => {
            let task = NewTask {
                title: word,
                parents: if rng.chance(0.2) { vec![there] } else { vec![] },
                super_tasks: if rng.chance(0.3) { vec![one] } else { vec![] },
                dates: rng.chance(0.5).then(|| Dates::span(date(2026, 3, 3), date(2026, 3, 5))),
                priority_after: rng.chance(0.2).then_some(two),
                ..Default::default()
            };
            let folder = if rng.chance(0.3) { world.root_folder().clone() } else { here };
            Request::CreateTask { folder, task }
        }
        8 => Request::DeleteTask { id: one },
        9 => update(&one, TaskChange { restore: Some(true), ..Default::default() }),
        10 => update(
            &one,
            TaskChange {
                add_parents: if rng.chance(0.5) { vec![there] } else { vec![] },
                remove_parents: world
                    .task(&one)
                    .and_then(|task| task.parent_ids)
                    .unwrap_or_default(),
                ..Default::default()
            },
        ),
        11 => update(&one, TaskChange { add_super_tasks: vec![two], ..Default::default() }),
        12 => {
            let supers = world.task(&one).and_then(|task| task.super_task_ids).unwrap_or_default();
            update(&one, TaskChange { remove_super_tasks: supers, ..Default::default() })
        }
        13 => update(&one, TaskChange { add_responsibles: vec![person], ..Default::default() }),
        14 => {
            let value = CustomFieldChange::text(field, word);
            update(&one, TaskChange { custom_fields: vec![value], ..Default::default() })
        }
        15 => update(&one, TaskChange { priority_before: Some(two), ..Default::default() }),
        16 => {
            let change = BulkTaskChange { custom_status: status, ..Default::default() };
            Request::UpdateTasks { ids: vec![one, two, three], change }
        }
        17 | 18 => Request::CreateDependency {
            of: Item::Task(one),
            dependency: NewDependency {
                other: OtherEnd::Successor(two),
                relation_type: rng.pick(RelationType::KNOWN).unwrap().clone(),
                lag_time: rng.below(3) as i64 * 480 - 480,
            },
        },
        19 => Request::DeleteDependency { id: link },
        20 => Request::UpdateDependency {
            id: link,
            change: DependencyChange {
                relation_type: RelationType::FinishToStart,
                lag_time: Some(960),
            },
        },
        21 => Request::CreateComment {
            on: if rng.chance(0.5) {
                CommentTarget::Task(one)
            } else {
                CommentTarget::Comment(comment)
            },
            comment: CommentText { text: word, plain_text: None },
        },
        22 => Request::DeleteComment { id: comment },
        23 => {
            let source = PathBuf::from("any");
            Request::UploadAttachment { to: UploadTarget::Task(one), file_name: word, source }
        }
        24 => Request::GetTasks { ids: vec![one, two, three], fields: vec![] },
        25 => {
            let title = if rng.chance(0.1) { String::new() } else { word };
            let metadata = vec![MetadataChange { key: "mark".into(), value: Some("1".into()) }];
            Request::CreateFolder { parent: here, folder: NewFolder { title, metadata } }
        }
        26 => {
            let change = FolderChange { title: Some(word), restore: None };
            Request::UpdateFolder { id: here, change }
        }
        27 => {
            let change = FolderChange { title: None, restore: Some(true) };
            Request::UpdateFolder { id: here, change }
        }
        28 => Request::DeleteFolder { id: here },
        _ => {
            let query = TaskQuery { page_size: Some(20), sub_tasks: true, ..Default::default() };
            Request::ListTasks { scope: TaskScope::Folder { id: here, descendants: true }, query }
        }
    }
}

/// Files that exist only here.
#[derive(Debug, Default)]
pub struct Memory(pub std::collections::BTreeMap<PathBuf, Vec<u8>>);

impl sim::Files for Memory {
    fn read(&mut self, path: &std::path::Path) -> std::io::Result<Vec<u8>> {
        Ok(self.0.get(path).cloned().unwrap_or_else(|| b"content".to_vec()))
    }

    fn save(&mut self, path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
        self.0.insert(path.to_owned(), bytes.to_vec());
        Ok(())
    }
}
