//! The list on the left: pages, stars and the tree of spaces.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use model::{Catalog, FolderId};
use ui_kit::{LiveData, OpenCounts, Signal, Subscription, places};

use crate::history::Page;
use crate::local::Item;

mod menu;
mod rows;

use rows::{RowWidgets, factory, mark};

/// One row. The tree below a folder is made when the row is first shown.
#[derive(Clone, Debug, PartialEq)]
enum Node {
    Page {
        page: Page,
        title: &'static str,
        icon: &'static str,
        count: usize,
    },
    Heading(&'static str),
    Star {
        item: Item,
        title: String,
    },
    Hint(&'static str),
    /// The path from the space down to the folder itself. A folder with two parents has two rows.
    Folder {
        path: Vec<FolderId>,
    },
}

/// What a click on a row asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Page(Page),
    Item(Item),
}

/// What the menu of a row can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Makes one below this place.
    NewFolder,
    Rename,
    Delete,
    Star,
    OpenInWrike,
    CopyLink,
}

#[derive(Clone, Debug)]
pub struct Sidebar {
    inner: Rc<Inner>,
}

#[derive(Debug)]
struct Inner {
    root: gtk::ScrolledWindow,
    list: gtk::ListView,
    store: gio::ListStore,
    tree: gtk::TreeListModel,
    catalog: Rc<RefCell<Arc<Catalog>>>,
    rows: RefCell<Vec<RowWidgets>>,
    current: Cell<Option<Page>>,
    starred: RefCell<Vec<Item>>,
    counts: Rc<OpenCounts>,
    open: Signal<Target>,
    action: Signal<(Item, Action)>,
}

impl Sidebar {
    pub fn new(data: &LiveData) -> Self {
        let catalog = Rc::new(RefCell::new(data.catalog()));
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let tree = gtk::TreeListModel::new(store.clone(), false, false, {
            let catalog = catalog.clone();
            move |item| children(&catalog.borrow(), item)
        });
        let list = gtk::ListView::builder()
            .model(&gtk::NoSelection::new(Some(tree.clone())))
            .single_click_activate(true)
            .css_classes(["navigation-list"])
            .build();
        list.set_widget_name("sidebar-list");
        ui_kit::describe::set_label(&list, "Places");
        let root = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        let inner = Rc::new(Inner {
            root,
            list,
            store,
            tree,
            catalog,
            rows: RefCell::default(),
            current: Cell::new(None),
            starred: RefCell::default(),
            counts: OpenCounts::new(data),
            open: Signal::new(),
            action: Signal::new(),
        });
        inner.list.set_factory(Some(&factory(&inner)));
        let weak = Rc::downgrade(&inner);
        inner.list.connect_activate(move |_, at| {
            let Some(this) = weak.upgrade() else { return };
            let node = this.tree.row(at).as_ref().and_then(node_of);
            if let Some(target) = node.as_ref().and_then(target_of) {
                this.open.emit(&target);
            }
        });
        inner.connect_keys();
        inner.connect_menu();
        let weak = Rc::downgrade(&inner);
        inner
            .counts
            .on_change(move || {
                if let Some(this) = weak.upgrade() {
                    this.show_counts();
                }
            })
            .tie(&inner.root);
        Self { inner }
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.inner.root.upcast_ref()
    }

    /// Puts the focus on the page that is shown, or on the first row.
    pub fn focus(&self) {
        let tree = &self.inner.tree;
        let current = (0..tree.n_items()).find(|at| {
            let node = tree.row(*at).as_ref().and_then(node_of);
            node.is_some_and(|node| self.inner.is_current(&node))
        });
        self.inner.list.grab_focus();
        self.inner.list.scroll_to(current.unwrap_or(0), gtk::ListScrollFlags::FOCUS, None);
    }

    /// Puts the focus on the row of this folder, if there is one.
    pub fn focus_on(&self, folder: FolderId) {
        let is_it = |node: &Node| match node {
            Node::Star { item, .. } => *item == Item::Folder(folder),
            Node::Folder { path } => path.last() == Some(&folder),
            _ => false,
        };
        self.inner.focus_row(is_it);
    }

    /// The folder whose row has the focus.
    pub fn focused_folder(&self) -> Option<FolderId> {
        let node = self.inner.focused_row()?.node.borrow().clone()?;
        match target_of(&node)? {
            Target::Item(Item::Folder(id)) => Some(id),
            _ => None,
        }
    }

    /// A row was chosen.
    pub fn on_open(&self, f: impl Fn(Target) + 'static) -> Subscription {
        self.inner.open.connect(move |target| f(*target))
    }

    /// Something was chosen in the menu of a folder or star.
    pub fn on_action(&self, f: impl Fn(Item, Action) + 'static) -> Subscription {
        self.inner.action.connect(move |(item, action)| f(*item, *action))
    }

    /// Marks the row of the page that is shown.
    pub fn set_current(&self, page: Page) {
        self.inner.current.set(Some(page));
        self.inner.mark_current();
    }

    /// Shows new stars and counts. Rows that stay the same are not touched.
    pub fn update(&self, stars: Vec<(Item, String)>, my_work: usize, pending: usize) {
        let inner = &self.inner;
        inner.starred.replace(stars.iter().map(|(item, _)| *item).collect());
        let mut nodes = vec![
            Node::Page {
                page: Page::MyWork,
                title: "My Work",
                icon: "my-work-symbolic",
                count: my_work,
            },
            Node::Page { page: Page::Recent, title: "Recent", icon: "recent-symbolic", count: 0 },
            Node::Page {
                page: Page::Pending,
                title: "Pending edits",
                icon: "pending-symbolic",
                count: pending,
            },
            Node::Heading("Starred"),
        ];
        if stars.is_empty() {
            nodes.push(Node::Hint("Ctrl+D stars a folder, only here"));
        }
        nodes.extend(stars.into_iter().map(|(item, title)| Node::Star { item, title }));
        nodes.push(Node::Heading("Spaces"));
        let (spaces, outside) = {
            let catalog = inner.catalog.borrow();
            (catalog.spaces.clone(), catalog.outside())
        };
        if spaces.is_empty() {
            nodes.push(Node::Hint("They appear with the first sync"));
        }
        nodes.extend(spaces.into_iter().map(|space| Node::Folder { path: vec![space] }));
        if !outside.is_empty() {
            nodes.push(Node::Heading("Other folders"));
        }
        nodes.extend(outside.into_iter().map(|folder| Node::Folder { path: vec![folder] }));
        inner.show(&nodes);
        inner.mark_current();
    }

    /// Folders were added, renamed or moved.
    pub fn set_catalog(&self, catalog: Arc<Catalog>) {
        let expanded = self.expanded();
        let focused = self.inner.focused_row().and_then(|row| row.node.borrow().clone());
        self.inner.catalog.replace(catalog);
        let nodes: Vec<_> = (0..self.inner.store.n_items())
            .filter_map(|at| self.inner.store.item(at))
            .filter_map(|item| boxed(&item))
            .collect();
        // Rows below a folder were made from the old catalog.
        self.inner.store.remove_all();
        self.inner.show(&nodes);
        self.expand(&expanded);
        // The row that had the focus is a new one now, or it is gone and the one above it is next.
        let Some(node) = focused else { return };
        if self.inner.focus_row(|other| *other == node) {
            return;
        }
        let Node::Folder { path } = node else { return self.focus() };
        let above = (1..path.len()).rev().map(|length| &path[..length]);
        let is_found = |path: &[FolderId]| {
            self.inner.focus_row(|other| matches!(other, Node::Folder { path: p } if p == path))
        };
        if !above.into_iter().any(is_found) {
            self.focus();
        }
    }

    /// The paths that are open now, to save them.
    pub fn expanded(&self) -> Vec<Vec<FolderId>> {
        let tree = &self.inner.tree;
        (0..tree.n_items())
            .filter_map(|at| tree.row(at))
            .filter(gtk::TreeListRow::is_expanded)
            .filter_map(|row| match node_of(&row) {
                Some(Node::Folder { path }) => Some(path),
                _ => None,
            })
            .collect()
    }

    pub fn expand(&self, paths: &[Vec<FolderId>]) {
        // The model grows while rows are opened; children always come after their parent.
        let tree = &self.inner.tree;
        let mut at = 0;
        while let Some(row) = tree.row(at) {
            if let Some(Node::Folder { path }) = node_of(&row)
                && paths.contains(&path)
            {
                row.set_expanded(true);
            }
            at += 1;
        }
    }

    /// Opens the tree down to a folder.
    pub fn reveal(&self, folder: FolderId) {
        let catalog = self.inner.catalog.borrow().clone();
        let above = places::ancestors(&catalog, folder);
        let paths: Vec<_> = (1..=above.len()).map(|n| above[..n].to_vec()).collect();
        self.expand(&paths);
    }
}

impl Inner {
    /// Right opens a folder. Left closes it, or goes to the folder above.
    fn connect_keys(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(this) = weak.upgrade() else { return glib::Propagation::Proceed };
            let open = match key {
                gdk::Key::Right | gdk::Key::KP_Right => true,
                gdk::Key::Left | gdk::Key::KP_Left => false,
                _ => return glib::Propagation::Proceed,
            };
            let Some(row) = this.focused() else { return glib::Propagation::Proceed };
            if open || row.is_expanded() {
                row.set_expanded(open);
            } else if let Some(above) = row.parent() {
                this.list.scroll_to(above.position(), gtk::ListScrollFlags::FOCUS, None);
            }
            glib::Propagation::Stop
        });
        self.list.add_controller(keys);
    }

    /// Returns whether there is such a row.
    fn focus_row(&self, is_it: impl Fn(&Node) -> bool) -> bool {
        let found = (0..self.tree.n_items())
            .find(|at| self.tree.row(*at).as_ref().and_then(node_of).is_some_and(|n| is_it(&n)));
        let Some(at) = found else { return false };
        self.list.grab_focus();
        self.list.scroll_to(at, gtk::ListScrollFlags::FOCUS, None);
        true
    }

    fn focused_row(&self) -> Option<RowWidgets> {
        let focus = self.list.root()?.focus()?;
        // It is on the arrow of a row after a click there.
        let has_it = |row: &&RowWidgets| row.root.is_ancestor(&focus) || row.root == focus;
        self.rows.borrow().iter().find(has_it).cloned()
    }

    fn focused(&self) -> Option<gtk::TreeListRow> {
        self.focused_row()?.root.list_row()
    }

    /// Replaces only the rows that differ, so that open folders and the focus stay.
    fn show(&self, nodes: &[Node]) {
        let old: Vec<_> = (0..self.store.n_items())
            .filter_map(|at| self.store.item(at))
            .filter_map(|item| boxed(&item))
            .collect();
        let same_start = old.iter().zip(nodes).take_while(|(old, new)| old == new).count();
        let same_end = old[same_start..]
            .iter()
            .rev()
            .zip(nodes[same_start..].iter().rev())
            .take_while(|(old, new)| old == new)
            .count();
        let new: Vec<_> = nodes[same_start..nodes.len() - same_end]
            .iter()
            .cloned()
            .map(glib::BoxedAnyObject::new)
            .collect();
        let removed = old.len() - same_end - same_start;
        if removed > 0 || !new.is_empty() {
            self.store.splice(same_start as u32, removed as u32, &new);
        }
    }

    /// Changes only the numbers, so that open folders, the focus and the scroll position stay.
    fn show_counts(&self) {
        for row in self.rows.borrow().iter() {
            if let Some(node @ Node::Folder { .. }) = row.node.borrow().as_ref() {
                row.show_count(self.count_of(node), &row.title.text());
            }
        }
    }

    fn count_of(&self, node: &Node) -> usize {
        match node {
            Node::Page { count, .. } => *count,
            Node::Folder { path } => path.last().map_or(0, |id| self.counts.of(*id)),
            _ => 0,
        }
    }

    fn is_current(&self, node: &Node) -> bool {
        let Some(current) = self.current.get() else { return false };
        match (node, current) {
            (Node::Page { page, .. }, current) => *page == current,
            (Node::Star { item: Item::Folder(id), .. }, Page::Folder(current, _)) => *id == current,
            // A starred folder is marked under Starred only; two marks would look like two places.
            (Node::Folder { path }, Page::Folder(current, _)) => {
                path.last() == Some(&current)
                    && !self.starred.borrow().contains(&Item::Folder(current))
            }
            _ => false,
        }
    }

    fn mark_current(&self) {
        for row in self.rows.borrow().iter() {
            let current = row.node.borrow().as_ref().is_some_and(|node| self.is_current(node));
            mark(&row.root, current);
        }
    }
}

fn boxed(item: &glib::Object) -> Option<Node> {
    item.downcast_ref::<glib::BoxedAnyObject>().map(|boxed| boxed.borrow::<Node>().clone())
}

fn node_of(row: &gtk::TreeListRow) -> Option<Node> {
    boxed(&row.item()?)
}

fn target_of(node: &Node) -> Option<Target> {
    match node {
        Node::Page { page, .. } => Some(Target::Page(*page)),
        Node::Star { item, .. } => Some(Target::Item(*item)),
        Node::Folder { path } => path.last().map(|id| Target::Item(Item::Folder(*id))),
        Node::Heading(_) | Node::Hint(_) => None,
    }
}

fn children(catalog: &Catalog, item: &glib::Object) -> Option<gio::ListModel> {
    let Some(Node::Folder { path }) = boxed(item) else { return None };
    let children = places::children(catalog, *path.last()?, &path);
    if children.is_empty() {
        return None;
    }
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    let nodes: Vec<_> = children
        .into_iter()
        .map(|child| {
            let path = path.iter().copied().chain([child.id]).collect();
            glib::BoxedAnyObject::new(Node::Folder { path })
        })
        .collect();
    store.extend_from_slice(&nodes);
    Some(store.upcast())
}
