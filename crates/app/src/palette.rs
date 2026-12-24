//! The command palette: go anywhere and do anything by typing.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use model::search::{self, Candidate, Pattern};
use model::{SearchHit, SearchQuery, SearchTarget};
use ui_kit::{Command, LiveData, Mark, Row, SearchList, Signal, Subscription, places};

use crate::commands::Registry;
use crate::local::{Item, Local};

/// What the palette looks through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Tasks, folders and commands.
    Everything,
    /// Only what was open lately, for Ctrl+E.
    Recent,
    /// Descriptions and comments too.
    FullText,
}

#[derive(Clone, Debug)]
enum Entry {
    Open(Item),
    Run(Command),
    /// Switches to [`Mode::FullText`] with the same words.
    SearchText,
}

#[derive(Clone, Debug)]
pub struct CommandPalette {
    inner: Rc<Inner>,
}

#[derive(Debug)]
struct Inner {
    root: gtk::Overlay,
    list: SearchList,
    data: LiveData,
    local: Local,
    registry: Registry,
    mode: Cell<Mode>,
    shown: RefCell<Vec<Entry>>,
    hits: RefCell<Vec<SearchHit>>,
    /// Counts the queries; an answer to an old one is ignored.
    query: Cell<u64>,
    before: RefCell<Option<glib::WeakRef<gtk::Widget>>>,
    open: Signal<Item>,
}

/// Most tasks to ask the backend for, folders to consider, and rows to show.
const TASKS: usize = 30;
const FOLDERS: usize = 20;
const OFFERS: usize = 60;
const TASK_ICON: &str = "object-select-symbolic";

impl CommandPalette {
    pub fn new(data: &LiveData, local: &Local, registry: &Registry) -> Self {
        let list = SearchList::new("Go to a task or folder, or type a command", 380);
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["palette-card"])
            .valign(gtk::Align::Start)
            .overflow(gtk::Overflow::Hidden)
            .build();
        card.append(list.widget());
        let clamp = adw::Clamp::builder()
            .child(&card)
            .maximum_size(660)
            .tightening_threshold(600)
            .valign(gtk::Align::Start)
            .css_classes(["palette-position"])
            .build();
        let shade = gtk::Box::builder().css_classes(["palette-shade"]).build();
        let root = gtk::Overlay::builder().child(&shade).visible(false).build();
        root.add_overlay(&clamp);
        root.set_widget_name("palette");
        list.entry().set_widget_name("palette-entry");

        let inner = Rc::new(Inner {
            root,
            list,
            data: data.clone(),
            local: local.clone(),
            registry: registry.clone(),
            mode: Cell::new(Mode::Everything),
            shown: RefCell::default(),
            hits: RefCell::default(),
            query: Cell::new(0),
            before: RefCell::default(),
            open: Signal::new(),
        });
        inner.connect(&shade);
        Self { inner }
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.inner.root.upcast_ref()
    }

    /// A task or folder was chosen.
    pub fn on_open(&self, f: impl Fn(Item) + 'static) -> Subscription {
        self.inner.open.connect(move |item| f(*item))
    }

    pub fn show(&self, mode: Mode) {
        self.inner.show(mode);
    }
}

impl Inner {
    fn connect(self: &Rc<Self>, shade: &gtk::Box) {
        let weak = Rc::downgrade(self);
        self.list
            .on_query({
                let weak = weak.clone();
                move |query| {
                    if let Some(this) = weak.upgrade() {
                        this.search(query);
                    }
                }
            })
            .tie(&self.root);
        self.list
            .on_activate({
                let weak = weak.clone();
                move |at| {
                    if let Some(this) = weak.upgrade() {
                        this.activate(at);
                    }
                }
            })
            .tie(&self.root);
        let click = gtk::GestureClick::new();
        click.connect_pressed({
            let weak = weak.clone();
            move |_, _, _, _| {
                if let Some(this) = weak.upgrade() {
                    this.close();
                }
            }
        });
        shade.add_controller(click);
        self.root.connect_root_notify({
            let weak = weak.clone();
            move |root| {
                let window = root.root().and_downcast::<gtk::Window>();
                if let (Some(this), Some(window)) = (weak.upgrade(), window) {
                    this.keep_focus(&window);
                }
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(this) = weak.upgrade() else { return glib::Propagation::Proceed };
            match key {
                gdk::Key::Escape => {
                    this.close();
                    glib::Propagation::Stop
                }
                // The focus stays in the entry while the palette is open.
                gdk::Key::Tab | gdk::Key::ISO_Left_Tab => glib::Propagation::Stop,
                _ => glib::Propagation::Proceed,
            }
        });
        self.root.add_controller(keys);
    }

    /// A layout that changes below the palette moves the focus, a moment after a task was opened for
    /// example. Without the focus in the entry, the letters typed there would be commands.
    fn keep_focus(self: &Rc<Self>, window: &gtk::Window) {
        let weak = Rc::downgrade(self);
        let take_back = move || {
            if let Some(this) = weak.upgrade()
                && this.has_lost_focus()
            {
                this.list.entry().grab_focus_without_selecting();
            }
        };
        // While the layout changes, the entry can be hidden for a frame and cannot have the focus.
        self.list.entry().connect_map({
            let take_back = take_back.clone();
            move |_| take_back()
        });
        window.connect_focus_widget_notify(move |_| take_back());

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |keys, key, _, _| {
            let Some(this) = weak.upgrade().filter(|this| this.has_lost_focus()) else {
                return glib::Propagation::Proceed;
            };
            if key == gdk::Key::Escape {
                this.close();
            } else {
                keys.forward(this.list.entry());
            }
            glib::Propagation::Stop
        });
        window.add_controller(keys);
    }

    /// Whether the palette is open and the focus is neither in it nor in a dialog above it.
    fn has_lost_focus(&self) -> bool {
        let Some(root) = self.root.root().filter(|_| self.root.is_visible()) else { return false };
        root.focus().is_none_or(|focus| {
            !focus.is_ancestor(&self.root) && focus.ancestor(adw::Dialog::static_type()).is_none()
        })
    }

    fn show(self: &Rc<Self>, mode: Mode) {
        if !self.root.is_visible() {
            let focus = self.root.root().and_then(|root| root.focus());
            self.before.replace(focus.map(|widget| widget.downgrade()));
        }
        self.registry.refresh();
        self.mode.set(mode);
        self.list.entry().set_placeholder_text(Some(match mode {
            Mode::Everything => "Go to a task or folder, or type a command",
            Mode::Recent => "Recent items",
            Mode::FullText => "Search titles, descriptions and comments",
        }));
        self.root.set_visible(true);
        self.list.entry().grab_focus();
        if self.list.entry().text().is_empty() {
            self.search("");
        } else {
            // This also searches.
            self.list.entry().set_text("");
        }
    }

    fn close(&self) {
        self.root.set_visible(false);
        self.query.set(self.query.get() + 1);
        let before = self.before.take().and_then(|widget| widget.upgrade());
        match before.filter(WidgetExt::is_mapped) {
            Some(widget) => {
                widget.grab_focus();
            }
            None => self.root.activate_action("win.focus-view", None).unwrap_or_default(),
        }
    }

    fn activate(self: &Rc<Self>, at: usize) {
        let entry = self.shown.borrow().get(at).cloned();
        match entry {
            Some(Entry::Open(item)) => {
                self.close();
                self.open.emit(&item);
            }
            Some(Entry::Run(command)) => {
                // Commands act on what had the focus before.
                self.close();
                command.run();
            }
            Some(Entry::SearchText) => {
                let text = self.list.entry().text();
                self.show(Mode::FullText);
                self.list.entry().set_text(&text);
                self.list.entry().set_position(-1);
            }
            None => {}
        }
    }

    /// Shows folders and commands at once, and tasks when the backend answers.
    fn search(self: &Rc<Self>, query: &str) {
        let number = self.query.get() + 1;
        self.query.set(number);
        let query = query.trim().to_owned();
        if query.is_empty() || self.mode.get() == Mode::Recent {
            self.hits.borrow_mut().clear();
            self.fill(&query);
            return;
        }
        let full_text = self.mode.get() == Mode::FullText;
        let reply = self.data.backend().search(SearchQuery {
            text: query.clone(),
            limit: TASKS,
            full_text,
        });
        let this = self.clone();
        glib::spawn_future_local(async move {
            let hits = reply.await;
            if this.query.get() != number {
                return;
            }
            match hits {
                Ok(hits) => {
                    this.hits.replace(hits);
                }
                Err(error) => {
                    tracing::warn!(%error, "search failed");
                    this.hits.borrow_mut().clear();
                }
            }
            this.fill(&query);
        });
    }

    fn fill(&self, query: &str) {
        let mode = self.mode.get();
        let mut found = self.recent_items(query);
        if mode != Mode::Recent {
            found.extend(self.hits.borrow().iter().map(from_hit));
        }
        if mode == Mode::Everything {
            found.extend(self.folders(query));
            found.extend(self.commands(query));
        }
        let mut seen = HashSet::new();
        found.retain(|offer| match offer.entry {
            Entry::Open(item) => seen.insert(item),
            Entry::Run(_) | Entry::SearchText => true,
        });
        let candidates =
            found.iter().map(|offer| Candidate { title: &offer.text, recent: offer.recent });
        let mut order = search::rank(query, candidates, OFFERS);
        // The backend also finds words that the titles do not show.
        let by_title: HashSet<usize> = order.iter().copied().collect();
        order.extend((0..found.len()).filter(|at| found[*at].is_hit && !by_title.contains(at)));

        let mut found: Vec<Option<Offer>> = found.into_iter().map(Some).collect();
        let (mut rows, mut entries): (Vec<_>, Vec<_>) = order
            .into_iter()
            .filter_map(|at| found[at].take())
            .map(|offer| (offer.row, offer.entry))
            .unzip();
        if mode == Mode::Everything && !query.is_empty() {
            rows.push(Row {
                mark: Mark::Icon("system-search-symbolic"),
                title: format!("Search descriptions and comments for “{query}”"),
                keys: self.registry.keys("search-everything").unwrap_or_default().into(),
                ..Row::default()
            });
            entries.push(Entry::SearchText);
        }
        self.shown.replace(entries);
        self.list.set_rows(rows);
    }

    fn recent_items(&self, query: &str) -> Vec<Offer> {
        let catalog = self.data.catalog();
        let few = query.is_empty() && self.mode.get() != Mode::Recent;
        let limit = if few { 6 } else { usize::MAX };
        let visits = self.local.recent(&catalog).into_iter().take(limit).enumerate();
        visits
            .map(|(at, visit)| {
                let icon = match visit.item {
                    Item::Folder(id) => catalog
                        .folders
                        .get(&id)
                        .map_or("folder-symbolic", |f| places::icon(&f.kind)),
                    Item::Task(_) => TASK_ICON,
                };
                let row = Row {
                    mark: Mark::Icon(icon),
                    title: visit.title,
                    detail: visit.location,
                    ..Row::default()
                };
                Offer { recent: Some(at), ..Offer::new(row, Entry::Open(visit.item)) }
            })
            .collect()
    }

    fn folders(&self, query: &str) -> Vec<Offer> {
        if query.is_empty() {
            return Vec::new();
        }
        let catalog = self.data.catalog();
        let folders: Vec<_> = catalog.folders.values().collect();
        let titles = folders.iter().map(|f| Candidate { title: &f.title, recent: None });
        search::rank(query, titles, FOLDERS)
            .into_iter()
            .map(|at| {
                let folder = folders[at];
                let row = Row {
                    mark: Mark::Icon(places::icon(&folder.kind)),
                    title: folder.title.clone(),
                    detail: places::location(&catalog, folder.id),
                    ..Row::default()
                };
                Offer::new(row, Entry::Open(Item::Folder(folder.id)))
            })
            .collect()
    }

    fn commands(&self, query: &str) -> Vec<Offer> {
        let mut pattern = Pattern::new(query);
        // Opening the palette from the palette would do nothing.
        let commands = self.registry.available().into_iter().filter(|c| c.id != "palette");
        commands
            .map(|command| {
                let row = Row {
                    mark: Mark::Icon("command-symbolic"),
                    title: command.title.clone(),
                    detail: "Command".into(),
                    keys: command.keys.first().copied().unwrap_or_default().into(),
                    ..Row::default()
                };
                let text = match pattern.find(&command.title) {
                    Some(_) => command.title.clone(),
                    None => format!("{} {}", command.title, command.also),
                };
                Offer { text, ..Offer::new(row, Entry::Run(command)) }
            })
            .collect()
    }
}

/// A row before it is ranked.
struct Offer {
    /// What the query is compared with.
    text: String,
    recent: Option<usize>,
    /// Found by the backend.
    is_hit: bool,
    row: Row,
    entry: Entry,
}

impl Offer {
    fn new(row: Row, entry: Entry) -> Self {
        Self { text: row.title.clone(), recent: None, is_hit: false, row, entry }
    }
}

fn from_hit(hit: &SearchHit) -> Offer {
    let (item, icon) = match hit.target {
        SearchTarget::Task(id) => (Item::Task(id), TASK_ICON),
        SearchTarget::Folder(id) => (Item::Folder(id), "folder-symbolic"),
        SearchTarget::Comment(id, _) => (Item::Task(id), "chat-symbolic"),
        SearchTarget::Attachment(id, _) => (Item::Task(id), "mail-attachment-symbolic"),
    };
    let row = Row {
        mark: Mark::Icon(icon),
        title: hit.title.clone(),
        detail: hit.excerpt.clone().unwrap_or_else(|| hit.location.clone()),
        ..Row::default()
    };
    Offer { is_hit: true, ..Offer::new(row, Entry::Open(item)) }
}
