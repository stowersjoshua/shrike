//! A small engine that is just good enough to test everything around it over real HTTP. It asks for
//! everything again and again, one request at a time, and sends titles, new tasks and files.
//!
//! It is not a sketch of the real engine: no budget, no delta, no conflicts.

use std::collections::VecDeque;

use api::request::{
    ContactQuery, FolderQuery, FolderScope, Item, MetadataChange, MetadataFilter, NewTask,
    RecentCommentQuery, SpaceQuery, TaskChange, TaskListField, TaskQuery, TaskScope, UploadTarget,
};
use api::{InstantRange, NetError, Reply, Request, wire};
use jiff::{SignedDuration, Timestamp};
use model::{Edit, EditId, SyncPhase, TaskId};
use store::{
    ChangeSet, Confirmed, Intent, IntentState, MARK_KEY, RequestNo, Store, StoreError, Trouble, Tx,
};

use crate::engine::{Engine, Input, Step};

const PAUSE: SignedDuration = SignedDuration::from_millis(100);

#[derive(Clone, Debug)]
enum Job {
    Reference(Box<Request>),
    Tasks,
    Comments(TaskId),
    Attachments(TaskId),
    Approvals(TaskId),
    Send(EditId),
    /// The answer to sending it was lost.
    Look(Box<Intent>),
}

#[derive(Debug)]
pub(super) struct StandIn {
    jobs: VecDeque<Job>,
    flying: Option<(RequestNo, Job)>,
    viewing: Option<TaskId>,
    phase: SyncPhase,
    last_success: Option<Timestamp>,
    next_round: Option<Timestamp>,
    changes: Vec<ChangeSet>,
}

impl StandIn {
    pub(super) fn new() -> Self {
        Self {
            jobs: VecDeque::new(),
            flying: None,
            viewing: None,
            phase: SyncPhase::Syncing { done: 0, total: None },
            last_success: None,
            next_round: None,
            changes: Vec::new(),
        }
    }

    fn write(
        &mut self,
        store: &mut Store,
        f: impl FnOnce(&mut Tx<'_>) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let ((), changes) = store.write(f)?;
        self.changes.push(changes);
        Ok(())
    }

    fn new_round(&mut self) {
        let since = Some("2000-01-01T00:00:00Z".parse().unwrap());
        let updated_date = Some(InstantRange { start: since, ..InstantRange::default() });
        let query = FolderQuery { updated_date, ..FolderQuery::default() };
        self.jobs = [
            Request::GetAccount { fields: Vec::new() },
            Request::ListContacts(ContactQuery::default()),
            Request::ListContacts(ContactQuery { me: true, ..ContactQuery::default() }),
            Request::ListWorkflows { space: None },
            Request::ListCustomFields { space: None },
            Request::ListSpaces(SpaceQuery::default()),
            Request::ListFolders { scope: FolderScope::Account, query },
        ]
        .map(|request| Job::Reference(Box::new(request)))
        .into();
        self.jobs.push_back(Job::Tasks);
        let comments = Request::ListRecentComments(RecentCommentQuery::default());
        self.jobs.push_back(Job::Reference(Box::new(comments)));
        if let Some(task) = self.viewing {
            self.jobs.extend([Job::Comments(task), Job::Attachments(task), Job::Approvals(task)]);
        }
    }

    /// The next request, if none is on its way.
    fn next(
        &mut self,
        store: &mut Store,
        now: Timestamp,
    ) -> Result<Option<(RequestNo, Request)>, StoreError> {
        if self.flying.is_some() || self.phase == SyncPhase::NeedsSignIn {
            return Ok(None);
        }
        if self.next_round.is_some_and(|at| at <= now) {
            self.next_round = None;
            self.new_round();
        }
        let uncertain =
            store.view().unsettled()?.into_iter().find(|i| i.state == IntentState::Uncertain);
        let job = match uncertain {
            Some(intent) if self.phase != SyncPhase::Offline => Job::Look(Box::new(intent)),
            _ => match store.view().sendable(now)?.first() {
                Some(intent) if self.phase != SyncPhase::Offline => Job::Send(intent.id),
                _ => match self.jobs.pop_front() {
                    Some(job) => job,
                    None => return Ok(None),
                },
            },
        };
        let request = match &job {
            Job::Reference(request) => Some(Request::clone(request)),
            Job::Tasks => Some(list(None)),
            Job::Comments(task) => of(store, *task)?.map(|of| Request::ListComments {
                of,
                query: api::request::CommentQuery::default(),
            }),
            Job::Attachments(task) => {
                of(store, *task)?.map(|of| Request::ListAttachments { of, versions: false })
            }
            Job::Approvals(task) => of(store, *task)?.map(|of| Request::ListApprovals { of }),
            Job::Send(edit) => {
                let intent = store.view().intent(*edit)?;
                let request = sending(store, &intent)?;
                let edit = *edit;
                if request.is_some() {
                    self.write(store, |tx| tx.mark_sending(&[edit]))?;
                } else {
                    let trouble = Trouble::Rejected("not known here".to_owned());
                    self.write(store, |tx| tx.set_aside(&[edit], &trouble))?;
                }
                request
            }
            Job::Look(intent) => match &intent.edit {
                Edit::CreateTask(_) => Some(list(Some(&intent.mark))),
                Edit::AddAttachment { task, .. } => {
                    of(store, *task)?.map(|of| Request::ListAttachments { of, versions: false })
                }
                _ => Some(list(None)),
            },
        };
        let Some(request) = request else { return self.next(store, now) };
        let no = store.next_request();
        self.flying = Some((no, job));
        Ok(Some((no, request)))
    }

    fn answer(
        &mut self,
        store: &mut Store,
        now: Timestamp,
        no: RequestNo,
        result: Result<Reply, NetError>,
    ) -> Result<(), StoreError> {
        let Some((expected, job)) = self.flying.take() else { return Ok(()) };
        assert_eq!(expected, no, "answers must belong to a request of this engine");
        let reply = match result {
            Ok(reply) => reply,
            Err(error) => {
                if let Job::Send(edit) = job {
                    self.write(store, |tx| match &error {
                        NetError::Ambiguous { .. } | NetError::Status { code: 500.., .. } => {
                            tx.mark_uncertain(&[edit])
                        }
                        NetError::NotSent { .. } | NetError::Status { code: 401 | 429, .. } => {
                            tx.requeue(&[edit], None, false)
                        }
                        _ => tx.set_aside(&[edit], &Trouble::Rejected(error.to_string())),
                    })?;
                }
                self.phase = match error {
                    NetError::Status { code: 401, .. } => SyncPhase::NeedsSignIn,
                    NetError::Status { code: 429, .. } => SyncPhase::Throttled,
                    NetError::Status { .. } | NetError::Invalid { .. } => {
                        SyncPhase::Failed { message: error.to_string() }
                    }
                    NetError::NotSent { .. } | NetError::Ambiguous { .. } => SyncPhase::Offline,
                };
                self.jobs.clear();
                self.next_round = Some(now + PAUSE);
                return Ok(());
            }
        };
        if self.phase != SyncPhase::Idle {
            self.phase = SyncPhase::Syncing { done: 0, total: None };
        }
        match job {
            Job::Send(edit) => self.write(store, |tx| confirm(tx, edit, &reply))?,
            Job::Look(intent) => self.write(store, |tx| look(tx, &intent, &reply, no))?,
            Job::Comments(task) => self.write(store, |tx| match &reply {
                Reply::Comments(comments) => tx.apply_task_comments(task, comments, no),
                _ => Ok(()),
            })?,
            Job::Attachments(task) => self.write(store, |tx| match &reply {
                Reply::Attachments(files) => tx.apply_task_attachments(task, files, no),
                _ => Ok(()),
            })?,
            Job::Approvals(task) => self.write(store, |tx| match &reply {
                Reply::Approvals(page) => tx.apply_task_approvals(task, &page.items),
                _ => Ok(()),
            })?,
            Job::Reference(_) if let Reply::Spaces(spaces) = &reply => {
                for space in spaces {
                    let request = Request::ListWorkflows { space: Some(space.id.clone()) };
                    self.jobs.push_front(Job::Reference(Box::new(request)));
                }
                self.write(store, |tx| tx.apply_spaces(spaces))?;
            }
            Job::Reference(_) | Job::Tasks => self.write(store, |tx| apply(tx, &reply, no))?,
        }
        if self.jobs.is_empty() && self.next_round.is_none() {
            self.next_round = Some(now + PAUSE);
            self.phase = SyncPhase::Idle;
            self.last_success = Some(now);
        }
        Ok(())
    }
}

impl Engine for StandIn {
    fn step(
        &mut self,
        store: &mut Store,
        now: Timestamp,
        input: Input,
    ) -> Result<Step, StoreError> {
        match input {
            Input::Answer(no, result) => self.answer(store, now, no, *result)?,
            Input::Viewing(_, task) => {
                self.viewing = task;
                if let Some(task) = task {
                    self.jobs.push_front(Job::Attachments(task));
                    self.jobs.push_front(Job::Comments(task));
                }
            }
            Input::Start | Input::SyncNow | Input::Awake => self.next_round = Some(now),
            Input::Wake | Input::Edited | Input::Asleep | Input::Network(_) => {}
        }
        let send = self.next(store, now)?.into_iter().collect();
        Ok(Step {
            send,
            changes: std::mem::take(&mut self.changes),
            wake_at: self.next_round,
            phase: self.phase.clone(),
            last_success: self.last_success,
        })
    }
}

fn of(store: &Store, task: TaskId) -> Result<Option<Item>, StoreError> {
    Ok(store.view().remote_id(store::Entity::Task(task))?.map(Item::Task))
}

pub(super) fn list(mark: Option<&str>) -> Request {
    let metadata =
        mark.map(|mark| MetadataFilter { key: MARK_KEY.to_owned(), value: Some(mark.to_owned()) });
    let query = TaskQuery {
        metadata,
        sub_tasks: true,
        page_size: Some(1000),
        fields: vec![
            TaskListField::AuthorIds,
            TaskListField::ResponsibleIds,
            TaskListField::FollowerIds,
            TaskListField::ParentIds,
            TaskListField::SuperTaskIds,
            TaskListField::DependencyIds,
            TaskListField::Description,
            TaskListField::CustomFields,
            TaskListField::Metadata,
            TaskListField::AttachmentCount,
            TaskListField::Recurrent,
        ],
        ..TaskQuery::default()
    };
    Request::ListTasks { scope: TaskScope::Account, query }
}

fn sending(store: &Store, intent: &Intent) -> Result<Option<Request>, StoreError> {
    let view = store.view();
    let remote = |task| view.remote_id(store::Entity::Task(task));
    Ok(match &intent.edit {
        Edit::SetTitle(task, title) => remote(*task)?.map(|id| Request::UpdateTask {
            id,
            change: TaskChange { title: Some(title.clone()), ..TaskChange::default() },
        }),
        Edit::CreateTask(new) => {
            let folder = match new.folder {
                Some(folder) => view.remote_folder(folder)?,
                None => view.root_folder()?,
            };
            let mark =
                MetadataChange { key: MARK_KEY.to_owned(), value: Some(intent.mark.clone()) };
            let task = NewTask {
                title: new.title.clone(),
                metadata: vec![mark],
                super_tasks: new.parent.map(remote).transpose()?.flatten().into_iter().collect(),
                ..NewTask::default()
            };
            folder.map(|folder| Request::CreateTask { folder, task })
        }
        Edit::AddAttachment { task, path } => remote(*task)?.map(|id| Request::UploadAttachment {
            to: UploadTarget::Task(id),
            file_name: path.file_name().unwrap().to_str().unwrap().to_owned(),
            source: path.clone(),
        }),
        _ => None,
    })
}

fn confirm(tx: &mut Tx<'_>, edit: EditId, reply: &Reply) -> Result<(), StoreError> {
    match reply {
        Reply::Tasks(page) => tx.acknowledge(&[edit], &Confirmed::Task(&page.items[0])),
        Reply::Attachments(files) => tx.acknowledge(&[edit], &Confirmed::Attachment(&files[0])),
        other => panic!("not an answer to an edit: {other:?}"),
    }
}

fn look(tx: &mut Tx<'_>, intent: &Intent, reply: &Reply, no: RequestNo) -> Result<(), StoreError> {
    let edit = intent.id;
    match (&intent.edit, reply) {
        (Edit::AddAttachment { path, .. }, Reply::Attachments(files)) => {
            let name = path.file_name().unwrap().to_str();
            match files.iter().find(|file| file.name.as_deref() == name) {
                Some(file) => tx.acknowledge(&[edit], &Confirmed::Attachment(file)),
                None => tx.requeue(&[edit], None, true),
            }
        }
        (Edit::SetTitle(task, title), Reply::Tasks(page)) => {
            let id = tx.view()?.remote_id(store::Entity::Task(*task))?;
            let has = |found: &wire::Task| {
                Some(&found.id) == id.as_ref() && found.title.as_ref() == Some(title)
            };
            match page.items.iter().find(|found| has(found)) {
                Some(task) => tx.acknowledge(&[edit], &Confirmed::Task(task)),
                None => tx.requeue(&[edit], None, true),
            }
        }
        (_, Reply::Tasks(page)) => match page.items.first() {
            // The store recognizes the mark.
            Some(task) => tx.apply_task(task, no).map(drop),
            None => tx.requeue(&[edit], None, true),
        },
        other => panic!("cannot look for it: {other:?}"),
    }
}

/// Takes in reference data and tasks. Also fills a store without any HTTP.
pub(super) fn apply(tx: &mut Tx<'_>, reply: &Reply, no: RequestNo) -> Result<(), StoreError> {
    match reply {
        Reply::Account(account) => tx.apply_account(account),
        Reply::Contacts(contacts) => tx.apply_contacts(contacts),
        Reply::Workflows(workflows) => tx.apply_workflows(workflows),
        Reply::CustomFields(fields) => tx.apply_fields(fields),
        Reply::Spaces(spaces) => tx.apply_spaces(spaces),
        Reply::Folders(page) => tx.apply_folders(&page.items, true),
        Reply::Tasks(page) => page.items.iter().try_for_each(|t| tx.apply_task(t, no).map(drop)),
        Reply::Comments(comments) => tx.apply_comments(comments, no),
        _ => Ok(()),
    }
}
