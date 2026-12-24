//! Tells the user on the desktop what others did that concerns them, wherever they are.
//!
//! The backend knows what is new and gives everything out once
//! (`docs/adr/2026-12-21-news-is-noticed-in-the-store.md`). Here it becomes notifications, and
//! those go away when the user has seen the task.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use gtk::prelude::*;
use gtk::{gio, glib};
use model::{
    AttachmentId, AttentionItem, Backend, BackendError, Catalog, DownloadProgress, EditBatch,
    EditId, Event, FileUse, FolderCounts, FolderId, InBin, NewVersion, News, NewsKind, Receipt,
    Reply, Resolution, Scope, SearchHit, SearchQuery, Snapshot, SnapshotId, SyncStatus, TakenBy,
    TaskDetail, TaskId, TaskPatch, TaskSet, UndoToken,
};
use serde::{Deserialize, Serialize};
use ui_kit::format::count;

use crate::{APP_ID, Window};

/// The actions of the application that a click starts.
pub const SHOW_TASK: &str = "show-task";
pub const SHOW_MY_WORK: &str = "show-my-work";
pub const SHOW_WINDOW: &str = "show-window";

/// A sync stores page after page. When nothing more has come for this long, it is told together.
const QUIET: Duration = Duration::from_secs(2);
/// But nobody waits longer than this.
const LONGEST: Duration = Duration::from_secs(10);
/// How many tasks a summary names.
const NAMED: usize = 4;
/// Comments can be long, and no desktop shows more.
const EXCERPT: usize = 240;
/// Without an answer after this time, the service for notifications is not there.
const PATIENCE_MS: i32 = 2000;

const SERVICE: &str = "org.freedesktop.Notifications";
const SERVICE_PATH: &str = "/org/freedesktop/Notifications";

/// What the user wants to be told.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Switches {
    pub assignments: bool,
    pub mentions: bool,
}

impl Default for Switches {
    fn default() -> Self {
        Self { assignments: true, mentions: true }
    }
}

impl Switches {
    const KEY: &str = "notifications";

    pub async fn load(backend: &Arc<dyn Backend>) -> Self {
        let text = match backend.load_local(Self::KEY.to_owned()).await {
            Ok(text) => text,
            Err(error) => {
                tracing::warn!(%error, "could not load what to notify about");
                None
            }
        };
        text.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
    }

    pub async fn save(self, backend: &Arc<dyn Backend>) -> Result<(), BackendError> {
        let text = serde_json::to_string(&self);
        let text = text.map_err(|error| BackendError::Storage(error.to_string()))?;
        backend.save_local(Self::KEY.to_owned(), text).await
    }

    fn wants(self, news: &News) -> bool {
        match news.what {
            NewsKind::Assigned => self.assignments,
            NewsKind::Mentioned { .. } => self.mentions,
        }
    }
}

/// Shows notifications for one window at a time. Clones share it.
#[derive(Clone)]
pub struct Notifier(Rc<Inner>);

struct Inner {
    app: adw::Application,
    /// What is on the desktop: the name of each notification, and the tasks in it that the user
    /// has not opened since.
    shown: RefCell<Vec<(String, BTreeSet<TaskId>)>>,
    names: Cell<u64>,
    /// The task that the window shows.
    open_task: Cell<Option<TaskId>>,
    work: RefCell<Vec<glib::JoinHandle<()>>>,
    /// What allows a window to come to the front, from the last click on a notification.
    token: Rc<RefCell<Option<String>>>,
    tokens: RefCell<Option<gio::SignalSubscription>>,
}

impl Notifier {
    pub fn new(app: &adw::Application) -> Self {
        Self(Rc::new(Inner {
            app: app.clone(),
            shown: RefCell::default(),
            names: Cell::new(0),
            open_task: Cell::new(None),
            work: RefCell::default(),
            token: Rc::default(),
            tokens: RefCell::default(),
        }))
    }

    /// The backend for a window, which from now on is watched for the task that it shows.
    pub fn watch(&self, backend: Arc<dyn Backend>) -> (Arc<dyn Backend>, Receiver<Option<TaskId>>) {
        let (sender, opened) = async_channel::unbounded();
        (Arc::new(Watched { backend, opened: sender }), opened)
    }

    /// Tells what is new until [`Self::stop`]. `opened` comes from [`Self::watch`].
    pub fn start(
        &self,
        window: &Window,
        backend: Arc<dyn Backend>,
        opened: Receiver<Option<TaskId>>,
    ) {
        self.stop();
        self.listen_for_tokens();
        let weak = Rc::downgrade(&self.0);
        window.window().connect_is_active_notify(move |window| {
            // The task was open already, but only now the user looks at it.
            if let Some(this) = weak.upgrade().filter(|_| window.is_active()) {
                Self(this).seen();
            }
        });
        let this = self.clone();
        let seeing = glib::spawn_future_local(async move {
            while let Ok(task) = opened.recv().await {
                tracing::debug!(task = ?task.map(|task| task.0), "in view");
                this.0.open_task.set(task);
                this.seen();
            }
        });
        let (this, window) = (self.clone(), window.window().downgrade());
        let telling = glib::spawn_future_local(async move {
            let events = backend.subscribe();
            // At first, because the last run may have left something that it could not tell any
            // more. A sync starts at the same time, so that waits for quiet too.
            while is_quiet(&events).await {
                this.tell(&window, &backend).await;
                if !something_changed(&events).await {
                    break;
                }
            }
        });
        self.0.work.borrow_mut().extend([seeing, telling]);
    }

    /// Takes everything back. A click could not do anything any more, or would show a task of
    /// another account.
    pub fn stop(&self) {
        self.0.work.take().iter().for_each(glib::JoinHandle::abort);
        self.0.open_task.set(None);
        for (name, _) in self.0.shown.take() {
            self.0.app.withdraw_notification(&name);
        }
    }

    /// Takes everything back before the program ends, and waits until the desktop has heard of it.
    pub async fn end(&self) {
        // GLib can only take back what has a number, and that comes with the desktop's answer. The
        // answer to a later question comes after it.
        if !self.0.shown.borrow().is_empty() {
            let _answered = self.ask(SERVICE, SERVICE_PATH, "GetCapabilities", None).await;
        }
        self.stop();
        if let Some(bus) = self.0.app.dbus_connection()
            && let Err(error) = bus.flush_future().await
        {
            tracing::debug!(%error, "the session bus is gone");
        }
    }

    /// After a click on a notification the desktop allows the window to come to the front. Only
    /// for such a click: the token may come from the notification of another program.
    pub fn let_to_front(&self, window: Option<&adw::ApplicationWindow>) {
        if let (Some(token), Some(window)) = (self.0.token.take(), window) {
            tracing::debug!("the desktop lets the window come to the front");
            window.set_startup_id(&token);
        }
    }

    /// The user sees the open task, so nobody has to tell them about it any more.
    fn seen(&self) {
        let Some(task) = self.0.open_task.get() else { return };
        self.0.shown.borrow_mut().retain_mut(|(name, tasks)| {
            if tasks.remove(&task) && tasks.is_empty() {
                self.0.app.withdraw_notification(name);
            }
            !tasks.is_empty()
        });
    }

    async fn tell(
        &self,
        window: &glib::WeakRef<adw::ApplicationWindow>,
        backend: &Arc<dyn Backend>,
    ) {
        // While the program is ending there is nobody to click. What is not taken stays for the
        // next start.
        if !window.upgrade().is_some_and(|window| window.is_visible()) {
            return;
        }
        let mut news = match backend.take_news().await {
            Ok(news) => news,
            Err(error) => return tracing::warn!(%error, "could not ask for news"),
        };
        if news.is_empty() {
            return;
        }
        let switches = Switches::load(backend).await;
        let in_view = window.upgrade().filter(|window| window.is_active());
        let in_view = in_view.and_then(|_| self.0.open_task.get());
        news.retain(|news| switches.wants(news) && Some(news.task) != in_view);
        let Some(message) = Message::new(&news, &backend.catalog()) else { return };
        let is_markup = self.body_is_markup().await;
        self.show(&message, is_markup);
        tracing::debug!(count = news.len(), "told what is new");
    }

    fn show(&self, message: &Message, is_markup: bool) {
        let notification = gio::Notification::new(&message.title);
        let body = match is_markup {
            true => glib::markup_escape_text(&message.body),
            false => message.body.as_str().into(),
        };
        notification.set_body(Some(&body));
        notification.set_icon(&gio::ThemedIcon::new(APP_ID));
        match message.click {
            Click::Task(id) => notification.set_default_action_and_target_value(
                &format!("app.{SHOW_TASK}"),
                Some(&id.0.to_variant()),
            ),
            Click::MyWork => notification.set_default_action(&format!("app.{SHOW_MY_WORK}")),
            Click::Window => notification.set_default_action(&format!("app.{SHOW_WINDOW}")),
        }
        // A name of its own, because a second one with the same name replaces the first.
        self.0.names.set(self.0.names.get() + 1);
        let name = format!("news-{}", self.0.names.get());
        self.0.app.send_notification(Some(&name), &notification);
        self.0.shown.borrow_mut().push((name, message.tasks.clone()));
    }

    /// Whether the desktop reads the text as markup. GLib passes it on as it is, to GNOME's own
    /// service, which takes plain text, or else to the one of all other desktops, which says what
    /// it does.
    async fn body_is_markup(&self) -> bool {
        let gnome = ("org.gtk.Notifications",).to_variant();
        let (name, path) = ("org.freedesktop.DBus", "/org/freedesktop/DBus");
        let owned = self.ask(name, path, "NameHasOwner", Some(&gnome)).await;
        if owned.and_then(|answer| answer.get::<(bool,)>()) == Some((true,)) {
            return false;
        }
        let abilities = self.ask(SERVICE, SERVICE_PATH, "GetCapabilities", None).await;
        let abilities = abilities.and_then(|answer| answer.get::<(Vec<String>,)>());
        abilities.is_some_and(|(all,)| all.iter().any(|ability| ability == "body-markup"))
    }

    /// Calls a method of a service on the session bus. `None` if there is no answer.
    async fn ask(
        &self,
        name: &str,
        path: &str,
        method: &str,
        about: Option<&glib::Variant>,
    ) -> Option<glib::Variant> {
        let bus = self.0.app.dbus_connection()?;
        let flags = gio::DBusCallFlags::NONE;
        bus.call_future(Some(name), path, name, method, about, None, flags, PATIENCE_MS).await.ok()
    }

    /// Wayland lets a window come to the front only with a token, which the service sends just
    /// before it says that the user clicked. GLib does not pass it on.
    fn listen_for_tokens(&self) {
        let Some(bus) = self.0.app.dbus_connection() else { return };
        self.0.tokens.borrow_mut().get_or_insert_with(|| {
            let token = self.0.token.clone();
            bus.subscribe_to_signal(
                Some(SERVICE),
                Some(SERVICE),
                Some("ActivationToken"),
                Some(SERVICE_PATH),
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    token.replace(signal.parameters.get::<(u32, String)>().map(|(_, token)| token));
                },
            )
        });
    }
}

/// Waits until data has changed. False at the end.
async fn something_changed(events: &Receiver<Event>) -> bool {
    loop {
        match events.recv().await {
            Ok(Event::Changed(_)) => return true,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
}

/// Waits until nothing has changed for a moment. False at the end.
async fn is_quiet(events: &Receiver<Event>) -> bool {
    let end = Instant::now() + LONGEST;
    let mut quiet = Instant::now() + QUIET;
    loop {
        let wait = quiet.min(end).saturating_duration_since(Instant::now());
        match glib::future_with_timeout(wait, events.recv()).await {
            Ok(Ok(Event::Changed(_))) => quiet = Instant::now() + QUIET,
            Ok(Ok(_)) => {}
            Ok(Err(_)) => return false,
            Err(_) => return true,
        }
    }
}

/// What a click opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Click {
    Task(TaskId),
    MyWork,
    Window,
}

/// One notification, in plain text.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Message {
    title: String,
    body: String,
    click: Click,
    tasks: BTreeSet<TaskId>,
}

impl Message {
    /// Everything in one, or `None` if there is nothing.
    fn new(news: &[News], catalog: &Catalog) -> Option<Self> {
        let first = news.first()?;
        let tasks: BTreeSet<TaskId> = news.iter().map(|news| news.task).collect();
        if let [news] = news {
            let task = one_line(&news.task_title);
            let (title, body) = match &news.what {
                NewsKind::Assigned => ("Assigned to you".to_owned(), task),
                NewsKind::Mentioned { by, text } => {
                    let by = by.and_then(|by| catalog.contacts.get(&by));
                    let by = by.map(|by| one_line(&by.name)).filter(|name| !name.is_empty());
                    let title = match by {
                        Some(name) => format!("{name} mentioned you"),
                        None => "You were mentioned".to_owned(),
                    };
                    let text = shortened(&one_line(text));
                    (title, if text.is_empty() { task } else { format!("{task}\n{text}") })
                }
            };
            return Some(Self { title, body, click: Click::Task(news.task), tasks });
        }
        let assigned = news.iter().filter(|news| news.what == NewsKind::Assigned).count();
        let title = match (assigned, news.len() - assigned) {
            (n, 0) => count(n, "new assignment"),
            (0, n) => count(n, "mention"),
            (a, m) => format!("{} and {}", count(a, "new assignment"), count(m, "mention")),
        };
        let mut lines: Vec<String> = Vec::new();
        let mut named = BTreeSet::new();
        for news in news.iter().filter(|news| named.insert(news.task)).take(NAMED) {
            lines.push(one_line(&news.task_title));
        }
        if tasks.len() > NAMED {
            lines.push(format!("and {} more", tasks.len() - NAMED));
        }
        let click = match (tasks.len(), news.len() - assigned) {
            (1, _) => Click::Task(first.task),
            (_, 0) => Click::MyWork,
            _ => Click::Window,
        };
        Some(Self { title, body: lines.join("\n"), click, tasks })
    }
}

/// Without line breaks, and without characters that D-Bus refuses.
fn one_line(text: &str) -> String {
    let words: Vec<_> = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect();
    words.join(" ")
}

fn shortened(text: &str) -> String {
    match text.char_indices().nth(EXCERPT) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_owned(),
    }
}

/// Passes everything on, and says which task the window shows.
struct Watched {
    backend: Arc<dyn Backend>,
    opened: Sender<Option<TaskId>>,
}

macro_rules! pass_on {
    ($(fn $name:ident($($argument:ident: $type:ty),*) $(-> $out:ty)?;)*) => {
        impl Backend for Watched {
            $(fn $name(&self, $($argument: $type),*) $(-> $out)? {
                self.backend.$name($($argument),*)
            })*

            fn set_viewing(&self, scope: Option<Scope>, task: Option<TaskId>) {
                // It has no limit, so this fails only when nobody listens any more.
                let _told = self.opened.try_send(task);
                self.backend.set_viewing(scope, task);
            }
        }
    };
}

pass_on! {
    fn catalog() -> Arc<Catalog>;
    fn tasks(scope: Scope) -> Reply<TaskSet>;
    fn patch(scope: Scope, ids: Vec<TaskId>) -> Reply<TaskPatch>;
    fn folder_counts() -> Reply<FolderCounts>;
    fn detail(task: TaskId) -> Reply<TaskDetail>;
    fn search(query: SearchQuery) -> Reply<Vec<SearchHit>>;
    fn submit(batch: EditBatch) -> Reply<Receipt>;
    fn undo(token: UndoToken) -> Reply<Receipt>;
    fn attention() -> Reply<Vec<AttentionItem>>;
    fn resolve(edit: EditId, how: Resolution) -> Reply<()>;
    fn take_news() -> Reply<Vec<News>>;
    fn sync_now();
    fn set_synced(spaces: Vec<FolderId>) -> Reply<()>;
    fn attachment_file(attachment: AttachmentId) -> Reply<PathBuf>;
    fn attachment_preview(attachment: AttachmentId) -> Reply<PathBuf>;
    fn pictures(task: TaskId, addresses: Vec<String>) -> Reply<Vec<Result<AttachmentId, BackendError>>>;
    fn attachment_progress(attachment: AttachmentId) -> Receiver<DownloadProgress>;
    fn file_use() -> Reply<FileUse>;
    fn set_file_limit(bytes: u64) -> Reply<FileUse>;
    fn forget_files() -> Reply<FileUse>;
    fn keep_file(name: String, bytes: Vec<u8>) -> Reply<PathBuf>;
    fn newer_version(than: String) -> Reply<NewVersion>;
    fn snapshots() -> Reply<Vec<Snapshot>>;
    fn take_snapshot(label: String, by: TakenBy) -> Reply<Snapshot>;
    fn delete_snapshot(id: SnapshotId) -> Reply<()>;
    fn open_snapshot(id: SnapshotId) -> Reply<Arc<dyn Backend>>;
    fn unread(tasks: Vec<TaskId>) -> Reply<Vec<TaskId>>;
    fn in_bin(tasks: Vec<TaskId>, folders: Vec<FolderId>) -> Reply<InBin>;
    fn was_synced() -> Reply<bool>;
    fn load_local(key: String) -> Reply<Option<String>>;
    fn save_local(key: String, value: String) -> Reply<()>;
    fn sync_status() -> SyncStatus;
    fn subscribe() -> Receiver<Event>;
}

#[cfg(test)]
mod tests {
    use demo::DemoBackend;
    use demo::known::people::INES;

    use super::*;

    fn assigned(task: i64, title: &str) -> News {
        News { task: TaskId(task), task_title: title.to_owned(), what: NewsKind::Assigned }
    }

    fn mentioned(task: i64, title: &str, text: &str) -> News {
        let what = NewsKind::Mentioned { by: Some(INES), text: text.to_owned() };
        News { what, ..assigned(task, title) }
    }

    fn message(news: &[News]) -> Option<Message> {
        Message::new(news, &DemoBackend::new().catalog())
    }

    #[test]
    fn one_piece_of_news_says_what_happened_and_opens_its_task() {
        assert_eq!(message(&[]), None);
        let news = message(&[assigned(1, "Sand\n the <b>hull</b>")]).unwrap();
        assert_eq!(news.title, "Assigned to you");
        assert_eq!(news.body, "Sand the <b>hull</b>", "nothing is taken for markup here");
        assert_eq!(news.click, Click::Task(TaskId(1)));

        let news = message(&[mentioned(2, "Launch", "@You\0 when?")]).unwrap();
        let ines = &DemoBackend::new().catalog().contacts[&INES].name;
        assert_eq!(news.title, format!("{ines} mentioned you"));
        assert_eq!(news.body, "Launch\n@You when?");

        let what = NewsKind::Mentioned { by: None, text: "é".repeat(1000) };
        let news = message(&[News { what, ..assigned(2, "Launch") }]).unwrap();
        assert_eq!(news.title, "You were mentioned");
        assert_eq!(news.body, format!("Launch\n{}…", "é".repeat(EXCERPT)));
    }

    #[test]
    fn several_pieces_of_news_are_one_summary() {
        let all: Vec<_> = (1..=6).map(|n| assigned(n, &format!("Task {n}"))).collect();
        let news = message(&all).unwrap();
        assert_eq!(news.title, "6 new assignments");
        assert_eq!(news.body, "Task 1\nTask 2\nTask 3\nTask 4\nand 2 more");
        assert_eq!((news.click, news.tasks.len()), (Click::MyWork, 6));

        let news = message(&[mentioned(1, "A", ""), assigned(2, "B"), mentioned(1, "A", "")]);
        let news = news.unwrap();
        assert_eq!(news.title, "1 new assignment and 2 mentions");
        assert_eq!((news.body.as_str(), news.click), ("A\nB", Click::Window));

        let news = message(&[assigned(1, "A"), mentioned(1, "A", "")]).unwrap();
        assert_eq!((news.body.as_str(), news.click), ("A", Click::Task(TaskId(1))));
    }

    #[test]
    fn what_to_tell_is_on_until_it_is_switched_off() {
        let read = |text| serde_json::from_str::<Switches>(text).unwrap();
        assert_eq!(read("{}"), Switches { assignments: true, mentions: true });
        let only = read(r#"{"assignments":false}"#);
        assert!(!only.wants(&assigned(1, "A")) && only.wants(&mentioned(1, "A", "")));
        let only = read(r#"{"mentions":false}"#);
        assert!(only.wants(&assigned(1, "A")) && !only.wants(&mentioned(1, "A", "")));
    }
}
