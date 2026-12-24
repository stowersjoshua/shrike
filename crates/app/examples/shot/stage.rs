//! What a scene needs around the window: an account, a first sync, and the pages that come before
//! there is anything to show.

use std::future::{pending, ready};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use app::{Account, Person, Trouble};
use demo::{Clock, DataSet, DemoBackend};
use gtk::{gdk, glib};
use model::{
    AttachmentId, AttentionItem, Backend, Catalog, Dictionaries, DownloadProgress, Edit, EditBatch,
    EditId, Event, FileUse, FolderCounts, FolderId, FolderKind, Importance, InBin, NewTask,
    NewVersion, NoDictionary, Problem, Receipt, Reply, Resolution, Schedule, Scope, SearchHit,
    SearchQuery, Snapshot, SnapshotId, SyncPhase, SyncStatus, TakenBy, TaskDetail, TaskId,
    TaskPatch, TaskSet, UndoToken,
};
use runtime::{AccountError, Later};

/// How far the first sync is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FirstSync {
    /// Not even the spaces are known.
    Nothing,
    /// The spaces are known. Tasks are only in these folders, or in `my-work`.
    Only(Vec<String>),
}

/// The demo with something added that it does not have itself.
pub struct Staged {
    pub demo: DemoBackend,
    pub first_sync: Option<FirstSync>,
    /// Nobody knows whether a new task arrived.
    pub is_uncertain: bool,
    /// How far every download is. They never go on.
    pub download: Option<DownloadProgress>,
    /// Keeps them from ending.
    pub downloads: Mutex<Vec<async_channel::Sender<DownloadProgress>>>,
    pub has_no_dictionary: bool,
}

impl Staged {
    fn is_empty(&self, scope: Scope) -> bool {
        match (&self.first_sync, scope) {
            (None, _) => false,
            (Some(FirstSync::Nothing), _) => true,
            (Some(FirstSync::Only(there)), Scope::MyWork) => !there.iter().any(|n| n == "my-work"),
            (Some(FirstSync::Only(there)), Scope::Folder(id)) => {
                let catalog = self.demo.catalog();
                !catalog.folders.get(&id).is_some_and(|folder| there.contains(&folder.title))
            }
        }
    }

    fn status(&self, mut status: SyncStatus) -> SyncStatus {
        if self.first_sync.is_some() {
            status.last_success = None;
        }
        status
    }
}

fn new_task(title: String) -> NewTask {
    NewTask {
        title,
        folder: None,
        parent: None,
        status: None,
        schedule: Schedule::Backlog { duration: None },
        assignees: Vec::new(),
        importance: Importance::Normal,
        description: String::new(),
        place: None,
    }
}

impl Backend for Staged {
    fn catalog(&self) -> Arc<Catalog> {
        match self.first_sync {
            Some(FirstSync::Nothing) => Arc::default(),
            _ => self.demo.catalog(),
        }
    }

    fn tasks(&self, scope: Scope) -> Reply<TaskSet> {
        if self.is_empty(scope) {
            return Box::pin(ready(Ok(TaskSet::default())));
        }
        self.demo.tasks(scope)
    }

    fn patch(&self, scope: Scope, ids: Vec<TaskId>) -> Reply<TaskPatch> {
        self.demo.patch(scope, ids)
    }

    fn folder_counts(&self) -> Reply<FolderCounts> {
        let known = self.demo.catalog().folders.keys().copied().collect::<Vec<_>>();
        let empty: Vec<_> =
            known.into_iter().filter(|id| self.is_empty(Scope::Folder(*id))).collect();
        let counts = self.demo.folder_counts();
        Box::pin(async move {
            let mut counts = counts.await?;
            counts.retain(|folder, _| !empty.contains(folder));
            Ok(counts)
        })
    }

    fn detail(&self, task: TaskId) -> Reply<TaskDetail> {
        self.demo.detail(task)
    }

    fn search(&self, query: SearchQuery) -> Reply<Vec<SearchHit>> {
        self.demo.search(query)
    }

    fn submit(&self, batch: EditBatch) -> Reply<Receipt> {
        self.demo.submit(batch)
    }

    fn undo(&self, token: UndoToken) -> Reply<Receipt> {
        self.demo.undo(token)
    }

    fn attention(&self) -> Reply<Vec<AttentionItem>> {
        let (items, is_uncertain) = (self.demo.attention(), self.is_uncertain);
        Box::pin(async move {
            let mut items = items.await?;
            if is_uncertain {
                let title = "Order spare rotor blades".to_owned();
                items.insert(
                    0,
                    AttentionItem {
                        id: EditId(9_000),
                        task: None,
                        task_title: title.clone(),
                        edit: Edit::CreateTask(new_task(title)),
                        problem: Problem::MaybeSent,
                    },
                );
            }
            Ok(items)
        })
    }

    fn resolve(&self, edit: EditId, how: Resolution) -> Reply<()> {
        self.demo.resolve(edit, how)
    }

    fn set_viewing(&self, scope: Option<Scope>, task: Option<TaskId>) {
        self.demo.set_viewing(scope, task);
    }

    fn sync_now(&self) {
        self.demo.sync_now();
    }

    fn set_synced(&self, spaces: Vec<FolderId>) -> Reply<()> {
        self.demo.set_synced(spaces)
    }

    fn attachment_file(&self, attachment: AttachmentId) -> Reply<PathBuf> {
        if self.download.is_some() {
            return Box::pin(pending());
        }
        self.demo.attachment_file(attachment)
    }

    fn attachment_progress(
        &self,
        attachment: AttachmentId,
    ) -> async_channel::Receiver<DownloadProgress> {
        let Some(now) = self.download else {
            return self.demo.attachment_progress(attachment);
        };
        let (sender, receiver) = async_channel::bounded(1);
        let _ = sender.try_send(now);
        if let Ok(mut downloads) = self.downloads.lock() {
            downloads.push(sender);
        }
        receiver
    }

    fn file_use(&self) -> Reply<FileUse> {
        self.demo.file_use()
    }

    fn set_file_limit(&self, bytes: u64) -> Reply<FileUse> {
        self.demo.set_file_limit(bytes)
    }

    fn forget_files(&self) -> Reply<FileUse> {
        self.demo.forget_files()
    }

    fn attachment_preview(&self, attachment: AttachmentId) -> Reply<PathBuf> {
        self.demo.attachment_preview(attachment)
    }

    fn pictures(
        &self,
        task: TaskId,
        addresses: Vec<String>,
    ) -> Reply<Vec<Result<AttachmentId, model::BackendError>>> {
        self.demo.pictures(task, addresses)
    }

    fn keep_file(&self, name: String, bytes: Vec<u8>) -> Reply<PathBuf> {
        self.demo.keep_file(name, bytes)
    }

    fn newer_version(&self, than: String) -> Reply<NewVersion> {
        self.demo.newer_version(than)
    }

    fn misspelled(&self, text: String) -> Reply<Vec<Range<usize>>> {
        if self.has_no_dictionary {
            return Box::pin(ready(Ok(Vec::new())));
        }
        self.demo.misspelled(text)
    }

    fn corrections(&self, word: String) -> Reply<Vec<String>> {
        self.demo.corrections(word)
    }

    fn learn_word(&self, word: String) -> Reply<()> {
        self.demo.learn_word(word)
    }

    fn dictionaries(&self) -> Reply<Dictionaries> {
        if !self.has_no_dictionary {
            return self.demo.dictionaries();
        }
        let missing = NoDictionary {
            language: "en_US".to_owned(),
            package: Some("hunspell-en-US".to_owned()),
            problem: None,
        };
        Box::pin(ready(Ok(Dictionaries { in_use: Vec::new(), missing: vec![missing] })))
    }

    fn snapshots(&self) -> Reply<Vec<Snapshot>> {
        self.demo.snapshots()
    }

    fn take_snapshot(&self, label: String, by: TakenBy) -> Reply<Snapshot> {
        self.demo.take_snapshot(label, by)
    }

    fn delete_snapshot(&self, id: SnapshotId) -> Reply<()> {
        self.demo.delete_snapshot(id)
    }

    fn open_snapshot(&self, id: SnapshotId) -> Reply<Arc<dyn Backend>> {
        self.demo.open_snapshot(id)
    }

    fn unread(&self, tasks: Vec<TaskId>) -> Reply<Vec<TaskId>> {
        self.demo.unread(tasks)
    }

    fn in_bin(&self, tasks: Vec<TaskId>, folders: Vec<FolderId>) -> Reply<InBin> {
        self.demo.in_bin(tasks, folders)
    }

    fn load_local(&self, key: String) -> Reply<Option<String>> {
        self.demo.load_local(key)
    }

    fn save_local(&self, key: String, value: String) -> Reply<()> {
        self.demo.save_local(key, value)
    }

    fn sync_status(&self) -> SyncStatus {
        self.status(self.demo.sync_status())
    }

    fn subscribe(&self) -> async_channel::Receiver<Event> {
        let events = self.demo.subscribe();
        if self.first_sync.is_none() {
            return events;
        }
        let (sender, receiver) = async_channel::unbounded();
        // The window subscribes on the main thread, where this may run too.
        glib::spawn_future_local(async move {
            while let Ok(mut event) = events.recv().await {
                if let Event::Sync(status) = &mut event {
                    status.last_success = None;
                }
                if sender.send(event).await.is_err() {
                    break;
                }
            }
        });
        receiver
    }
}

/// An account that answers what the scene wants.
pub struct StandIn {
    pub person: Option<Person>,
    pub unsent: usize,
    /// How many copies of old data there are.
    pub kept: usize,
    pub answer: String,
    pub backend: Arc<dyn Backend>,
}

/// The invented user of the demo.
pub fn person() -> Person {
    Person {
        name: "Mara Okafor".to_owned(),
        company: "Tidewater Robotics".to_owned(),
        host: "app-eu.wrike.com".to_owned(),
    }
}

/// By the words of a scene: `answer refused`.
fn problem(answer: &str, host: String) -> Result<AccountError> {
    Ok(match answer {
        "refused" => AccountError::Refused { host },
        "address" => AccountError::Address,
        "token" => AccountError::Token,
        "unreachable" => AccountError::Unreachable { host },
        "not-wrike" => AccountError::NotWrike { host },
        "unavailable" => AccountError::Unavailable,
        "other" => AccountError::OtherAccount { current: person().to_string() },
        "no-keyring" => AccountError::NoKeyring,
        "locked" => AccountError::KeyringLocked,
        "keyring" => AccountError::Keyring("it closed the connection".to_owned()),
        "silent" => AccountError::KeyringSilent,
        "disk-full" => AccountError::DiskFull("No space left on device (os error 28)".to_owned()),
        "damaged" => {
            AccountError::Damaged("the database failed: file is not a database".to_owned())
        }
        "newer" => AccountError::Newer(
            "the local data was written by a newer version (format 9, this version knows 4)"
                .to_owned(),
        ),
        "missing" => AccountError::Missing,
        "not-allowed" => AccountError::NotAllowed("Permission denied (os error 13)".to_owned()),
        "no-home" => AccountError::NoHome,
        "broken" => AccountError::Storage("the database failed: database is locked".to_owned()),
        other => bail!("{other} is not a problem"),
    })
}

impl Account for StandIn {
    fn person(&self) -> Option<Person> {
        self.person.clone()
    }

    fn connect(&self, address: String, _token: String) -> Later<Arc<dyn Backend>> {
        match self.answer.as_str() {
            "never" => Box::pin(pending()),
            "ok" => Box::pin(ready(Ok(self.backend.clone()))),
            answer => {
                let error = problem(answer, address);
                let error = error.unwrap_or_else(|e| AccountError::Storage(e.to_string()));
                Box::pin(ready(Err(error)))
            }
        }
    }

    fn unsent(&self) -> usize {
        self.unsent
    }

    fn sign_out(&self) -> Later<()> {
        match self.answer.as_str() {
            "never" => Box::pin(pending()),
            "ok" => Box::pin(ready(Ok(()))),
            _ => Box::pin(ready(Err(AccountError::KeyringLocked))),
        }
    }

    fn kept_aside(&self) -> Later<Vec<PathBuf>> {
        let aside = data_folder().join("set-aside");
        let places = (1..=self.kept).map(|number| aside.join(format!("2026-05-12-{number}")));
        Box::pin(ready(Ok(places.collect())))
    }

    fn close(&self) -> Later<()> {
        Box::pin(ready(Ok(())))
    }
}

/// A window other than the main one, and what it needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    pub name: String,
}

fn data_folder() -> PathBuf {
    glib::user_data_dir().join("shrike")
}

pub fn open(
    page: &Page,
    application: &adw::Application,
    account: Rc<dyn Account>,
) -> Result<adw::ApplicationWindow> {
    Ok(match page.name.as_str() {
        "sign-in" => app::sign_in_window(application, &account, |_| {}),
        "running" => app::already_running(application, || {}),
        "slow" => app::patience(application),
        name => {
            let error = problem(name, String::new()).context("which window?")?;
            app::trouble_window(
                application,
                Trouble {
                    error,
                    folder: data_folder(),
                    free: None,
                    again: Rc::new(|| {}),
                    set_aside: Rc::new(|| Box::pin(pending())),
                    sign_out: Rc::new(|| Box::pin(pending())),
                    moved: Rc::new(|_| {}),
                },
            )
        }
    })
}

/// The bars that lie on top of the content come with every movement and fade away later. GTK does
/// that with the opacity of the widget, also after the last step of a scene, so only a rule that
/// always holds gives the same picture each time.
pub fn hide_scroll_bars() -> Result<()> {
    let display = gdk::Display::default().context("no display")?;
    let provider = gtk::CssProvider::new();
    provider.load_from_string("scrollbar.overlay-indicator { opacity: 0; }");
    let priority = gtk::STYLE_PROVIDER_PRIORITY_USER + 1;
    gtk::style_context_add_provider_for_display(&display, &provider, priority);
    Ok(())
}

/// The demo, with one space turned into a folder that is in no space.
pub fn demo(outside: Option<&str>) -> Result<DemoBackend> {
    let Some(title) = outside else { return Ok(DemoBackend::new()) };
    let clock = Clock::fixed();
    let mut data = DataSet::new(&clock);
    let catalog = &mut data.catalog;
    let folder = catalog.folders.values_mut().find(|folder| folder.title == title);
    let folder = folder.with_context(|| format!("no space is called {title}"))?;
    folder.kind = FolderKind::Folder;
    catalog.spaces.retain(|space| *space != folder.id);
    catalog.synced.retain(|space| *space != folder.id);
    Ok(DemoBackend::with(data, clock, demo::Options::default()))
}

/// Starts as the scene wants it, before the window subscribes.
pub fn prepare(demo: &DemoBackend, first_sync: Option<&FirstSync>) {
    if let Some(first_sync) = first_sync {
        let done = if *first_sync == FirstSync::Nothing { 0 } else { 1_240 };
        demo.set_phase(SyncPhase::Syncing { done, total: None });
    }
}

/// The window of a scene.
pub enum Shown {
    Main(Box<app::Window>),
    Page(adw::ApplicationWindow),
}

impl Shown {
    pub fn window(&self) -> &adw::ApplicationWindow {
        match self {
            Self::Main(window) => window.window(),
            Self::Page(window) => window,
        }
    }

    pub fn main(&self) -> Result<&app::Window> {
        match self {
            Self::Main(window) => Ok(window),
            Self::Page(_) => bail!("this scene has no main window"),
        }
    }
}
