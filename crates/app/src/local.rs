//! Small state that stays on this computer: stars, recent items, preferences, the last page.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use gtk::glib;
use model::{Backend, Catalog, FolderId, Scope, TaskId, ViewSettings};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use ui_kit::{Preferences, Saving, Signal, Subscription, ViewKind, places};

use crate::history::Page;

const STARS: &str = "stars";
const RECENT: &str = "recent";
const PREFERENCES: &str = "preferences";
const SESSION: &str = "session";
const RECENT_LIMIT: usize = 40;

/// Something that can be starred or visited.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Item {
    Folder(FolderId),
    Task(TaskId),
}

/// An [`Item`] with the name it had, because a task is not always loaded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Visit {
    pub item: Item,
    pub title: String,
    #[serde(default)]
    pub location: String,
}

/// What to show again after a restart.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub page: Option<Page>,
    pub size: Option<(i32, i32)>,
    pub maximized: bool,
    pub sidebar_hidden: bool,
    /// The width of the detail pane if the user chose one, in units that grow with the text.
    pub detail_width: Option<f64>,
    /// The view last used for each folder.
    pub views: Vec<(FolderId, ViewKind)>,
    /// Open folders in the sidebar, each as the path from its space.
    pub expanded: Vec<Vec<FolderId>>,
}

/// Loads and saves local state through the backend. Clones share it.
#[derive(Clone)]
pub struct Local {
    inner: Rc<Inner>,
}

struct Inner {
    backend: Arc<dyn Backend>,
    stars: RefCell<Vec<Item>>,
    recent: RefCell<VecDeque<Visit>>,
    session: RefCell<Session>,
    settings: RefCell<HashMap<Scope, ViewSettings>>,
    changed: Signal<()>,
    saving_session: Cell<bool>,
}

impl Local {
    pub fn new(backend: Arc<dyn Backend>) -> Self {
        Self {
            inner: Rc::new(Inner {
                backend,
                stars: RefCell::default(),
                recent: RefCell::default(),
                session: RefCell::default(),
                settings: RefCell::default(),
                changed: Signal::new(),
                saving_session: Cell::new(false),
            }),
        }
    }

    /// Reads everything needed to show the window, and returns the preferences.
    pub async fn load(&self) -> Preferences {
        // Start all reads before waiting for the first.
        let stars = self.read(STARS);
        let recent = self.read(RECENT);
        let session = self.read(SESSION);
        let preferences = self.read(PREFERENCES);
        self.inner.stars.replace(stars.await.unwrap_or_default());
        self.inner.recent.replace(recent.await.unwrap_or_default());
        self.inner.session.replace(session.await.unwrap_or_default());
        self.inner.changed.emit(&());
        preferences.await.unwrap_or_default()
    }

    /// `None` if there is nothing, or nothing that this version understands.
    fn read<T: DeserializeOwned>(&self, key: &str) -> impl Future<Output = Option<T>> + use<T> {
        let reply = self.inner.backend.load_local(key.to_owned());
        let key = key.to_owned();
        async move {
            match reply.await {
                Ok(text) => match serde_json::from_str(&text?) {
                    Ok(value) => Some(value),
                    Err(error) => {
                        tracing::warn!(key, %error, "local state is not readable, using defaults");
                        None
                    }
                },
                Err(error) => {
                    tracing::warn!(key, %error, "could not load local state");
                    None
                }
            }
        }
    }

    fn write(&self, key: &str, value: &impl Serialize) {
        let Ok(text) = serde_json::to_string(value) else { return };
        let reply = self.inner.backend.save_local(key.to_owned(), text);
        let key = key.to_owned();
        let saving = Saving::begin();
        glib::spawn_future_local(async move {
            // Not worth keeping the window open for: it is only where things were.
            if let Err(error) = reply.await {
                tracing::warn!(key, %error, "could not save local state");
            }
            saving.done();
        });
    }

    pub fn save_preferences(&self, preferences: &Preferences) {
        self.write(PREFERENCES, preferences);
    }

    pub fn stars(&self) -> Vec<Item> {
        self.inner.stars.borrow().clone()
    }

    pub fn is_starred(&self, item: Item) -> bool {
        self.inner.stars.borrow().contains(&item)
    }

    /// Returns whether the item is starred now.
    pub fn toggle_star(&self, item: Item) -> bool {
        let starred = {
            let mut stars = self.inner.stars.borrow_mut();
            match stars.iter().position(|other| *other == item) {
                Some(at) => {
                    stars.remove(at);
                    false
                }
                None => {
                    stars.push(item);
                    true
                }
            }
        };
        self.write(STARS, &self.stars());
        self.inner.changed.emit(&());
        starred
    }

    /// Latest first. Folders have the name and the place that they have now, and those that are
    /// gone are left out.
    pub fn recent(&self, catalog: &Catalog) -> Vec<Visit> {
        let as_it_is = |visit: &Visit| match visit.item {
            Item::Folder(id) => catalog.folders.get(&id).map(|folder| Visit {
                item: visit.item,
                title: folder.title.clone(),
                location: places::location(catalog, id),
            }),
            Item::Task(_) => Some(visit.clone()),
        };
        self.inner.recent.borrow().iter().filter_map(as_it_is).collect()
    }

    pub fn visited(&self, visit: Visit) {
        {
            let mut recent = self.inner.recent.borrow_mut();
            if recent.front() == Some(&visit) {
                return;
            }
            recent.retain(|other| other.item != visit.item);
            recent.push_front(visit);
            recent.truncate(RECENT_LIMIT);
        }
        self.write(RECENT, &*self.inner.recent.borrow());
        self.inner.changed.emit(&());
    }

    pub fn session(&self) -> Session {
        self.inner.session.borrow().clone()
    }

    /// Changes the session, and saves it a moment later: resizing changes it all the time.
    pub fn update_session(&self, change: impl FnOnce(&mut Session)) {
        change(&mut self.inner.session.borrow_mut());
        if self.inner.saving_session.replace(true) {
            return;
        }
        let this = self.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(500), move || {
            this.save_session();
        });
    }

    pub fn save_session(&self) {
        self.inner.saving_session.set(false);
        self.write(SESSION, &self.session());
    }

    pub fn last_view(&self, folder: FolderId) -> Option<ViewKind> {
        let session = self.inner.session.borrow();
        let found = session.views.iter().find(|(id, _)| *id == folder);
        found.map(|(_, kind)| *kind)
    }

    pub fn remember_view(&self, folder: FolderId, kind: ViewKind) {
        self.update_session(|session| {
            session.views.retain(|(id, _)| *id != folder);
            session.views.insert(0, (folder, kind));
            session.views.truncate(200);
        });
    }

    /// The saved options of a scope, if they were loaded before.
    pub fn known_settings(&self, scope: Scope) -> Option<ViewSettings> {
        self.inner.settings.borrow().get(&scope).cloned()
    }

    pub async fn settings(&self, scope: Scope) -> Option<ViewSettings> {
        let settings: ViewSettings = self.read(&settings_key(scope)).await?;
        self.inner.settings.borrow_mut().insert(scope, settings.clone());
        Some(settings)
    }

    pub fn save_settings(&self, scope: Scope, settings: &ViewSettings) {
        self.inner.settings.borrow_mut().insert(scope, settings.clone());
        self.write(&settings_key(scope), settings);
    }

    /// Stars or recent items changed.
    pub fn on_change(&self, f: impl Fn() + 'static) -> Subscription {
        self.inner.changed.connect(move |()| f())
    }
}

impl std::fmt::Debug for Local {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Local").field("stars", &self.inner.stars).finish_non_exhaustive()
    }
}

fn settings_key(scope: Scope) -> String {
    match scope {
        Scope::MyWork => "options/my-work".into(),
        Scope::Folder(id) => format!("options/{}", id.0),
    }
}

#[cfg(test)]
#[expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
mod tests {
    use demo::DemoBackend;
    use demo::known::folders::{EMPTY, HARBOR_DRONE};

    use super::*;

    /// Runs like the application does: writes finish on the main loop.
    #[expect(clippy::disallowed_methods, reason = "a test has no window that could freeze")]
    fn run<T>(future: impl Future<Output = T>) -> T {
        let context = glib::MainContext::new();
        let result = context.with_thread_default(|| {
            let result = context.block_on(future);
            while context.iteration(false) {}
            result
        });
        result.unwrap_or_else(|error| panic!("the main loop is in use: {error}"))
    }

    #[test]
    fn cap_navigation__stars_survive_a_restart() {
        let backend: Arc<dyn Backend> = Arc::new(DemoBackend::new());
        run(async {
            let first = Local::new(backend.clone());
            first.load().await;
            assert!(first.toggle_star(Item::Folder(HARBOR_DRONE)));
            assert!(first.toggle_star(Item::Folder(EMPTY)));
            assert!(!first.toggle_star(Item::Folder(EMPTY)));
        });
        let second = Local::new(backend);
        run(second.load());
        assert_eq!(second.stars(), [Item::Folder(HARBOR_DRONE)]);
    }

    #[test]
    fn unreadable_state_is_ignored() {
        let backend: Arc<dyn Backend> = Arc::new(DemoBackend::new());
        let saved = run(backend.save_local(STARS.into(), "{broken".into()));
        assert!(saved.is_ok());
        let local = Local::new(backend);
        assert_eq!(run(local.load()), Preferences::default());
        assert!(local.stars().is_empty());
    }
}
