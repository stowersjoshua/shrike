//! The list on the left: pages, stars and the tree of spaces.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use model::{Catalog, FolderId, FolderKind};
use ui_kit::{LiveData, OpenCounts, Signal, Subscription, places};

use crate::history::Page;
use crate::local::Item;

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

#[derive(Clone, Debug)]
struct RowWidgets {
    item: gtk::ListItem,
    root: gtk::TreeExpander,
    icon: gtk::Image,
    title: gtk::Label,
    count: gtk::Label,
    node: Rc<RefCell<Option<Node>>>,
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
        let spaces = inner.catalog.borrow().spaces.clone();
        if spaces.is_empty() {
            nodes.push(Node::Hint("They appear with the first sync"));
        }
        nodes.extend(spaces.into_iter().map(|space| Node::Folder { path: vec![space] }));
        inner.show(&nodes);
        inner.mark_current();
    }

    /// Folders were added, renamed or moved.
    pub fn set_catalog(&self, catalog: Arc<Catalog>) {
        let expanded = self.expanded();
        self.inner.catalog.replace(catalog);
        let nodes: Vec<_> = (0..self.inner.store.n_items())
            .filter_map(|at| self.inner.store.item(at))
            .filter_map(|item| boxed(&item))
            .collect();
        // Rows below a folder were made from the old catalog.
        self.inner.store.remove_all();
        self.inner.show(&nodes);
        self.expand(&expanded);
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

    /// A menu on a right click, a long press, the Menu key and Shift+F10.
    fn connect_menu(self: &Rc<Self>) {
        let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |gesture, _, x, y| {
            if weak.upgrade().is_some_and(|this| this.menu_at(x, y)) {
                gesture.set_state(gtk::EventSequenceState::Claimed);
            }
        });
        self.list.add_controller(click);
        let hold = gtk::GestureLongPress::builder().touch_only(true).build();
        let weak = Rc::downgrade(self);
        hold.connect_pressed(move |gesture, x, y| {
            if weak.upgrade().is_some_and(|this| this.menu_at(x, y)) {
                gesture.set_state(gtk::EventSequenceState::Claimed);
            }
        });
        self.list.add_controller(hold);
        let keys = gtk::ShortcutController::new();
        let weak = Rc::downgrade(self);
        let open = gtk::CallbackAction::new(move |_, _| {
            let opened = weak.upgrade().and_then(|this| {
                let row = this.focused_row()?;
                this.show_menu(&row, None)
            });
            if opened.is_some() { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        let trigger = gtk::ShortcutTrigger::parse_string("Menu|<Shift>F10");
        keys.add_shortcut(gtk::Shortcut::new(trigger, Some(open)));
        self.list.add_controller(keys);
    }

    fn menu_at(&self, x: f64, y: f64) -> bool {
        let row = self.list.pick(x, y, gtk::PickFlags::DEFAULT).and_then(|hit| {
            // The padding around a row belongs to the list's own widget for it.
            let rows = self.rows.borrow();
            let row = rows.iter().find(|row| {
                hit == row.root
                    || hit.is_ancestor(&row.root)
                    || (hit != self.list && row.root.is_ancestor(&hit))
            });
            row.cloned()
        });
        let at = gdk::Rectangle::new(x as i32, y as i32, 1, 1);
        row.and_then(|row| self.show_menu(&row, Some(at))).is_some()
    }

    /// `None` if the row has no menu, such as a heading.
    fn show_menu(&self, row: &RowWidgets, at: Option<gdk::Rectangle>) -> Option<()> {
        let node = row.node.borrow().clone()?;
        let Target::Item(item) = target_of(&node)? else { return None };
        let at = match at {
            Some(at) => at,
            None => {
                let below = gtk::graphene::Point::new(24.0, row.root.height() as f32);
                let below = row.root.compute_point(&self.list, &below)?;
                gdk::Rectangle::new(below.x() as i32, below.y() as i32, 1, 1)
            }
        };
        let star = if self.starred.borrow().contains(&item) { "Unstar" } else { "Star" };
        let entries = [
            ("star", star, Action::Star),
            ("open-in-wrike", "Open in Wrike", Action::OpenInWrike),
            ("copy-link", "Copy link", Action::CopyLink),
        ];
        let (menu, actions) = (gio::Menu::new(), gio::SimpleActionGroup::new());
        for (id, title, action) in entries {
            menu.append(Some(title), Some(&format!("place.{id}")));
            let entry = gio::SimpleAction::new(id, None);
            let chosen = self.action.clone();
            entry.connect_activate(move |_, _| chosen.emit(&(item, action)));
            actions.add_action(&entry);
        }
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_has_arrow(false);
        popover.insert_action_group("place", Some(&actions));
        ui_kit::pop_at(popover.upcast_ref(), &self.list, Some(at));
        Some(())
    }

    fn focused_row(&self) -> Option<RowWidgets> {
        let focus = self.list.root()?.focus()?;
        self.rows.borrow().iter().find(|row| row.root.is_ancestor(&focus)).cloned()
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

impl RowWidgets {
    /// Shows a number, or nothing instead of a zero.
    fn show_count(&self, count: usize, title: &str) {
        self.count.set_text(&count.to_string());
        self.count.set_visible(count > 0);
        let label = match (&*self.node.borrow(), count) {
            (Some(Node::Folder { .. }), 1) => format!("{title}, 1 open task"),
            (Some(Node::Folder { .. }), 2..) => format!("{title}, {count} open tasks"),
            _ => title.to_owned(),
        };
        self.item.set_accessible_label(&label);
    }
}

fn mark(row: &gtk::TreeExpander, current: bool) {
    if current {
        row.add_css_class("current");
    } else {
        row.remove_css_class("current");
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

fn factory(inner: &Rc<Inner>) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup({
        let weak = Rc::downgrade(inner);
        move |_, item| {
            let (Some(item), Some(this)) = (item.downcast_ref::<gtk::ListItem>(), weak.upgrade())
            else {
                return;
            };
            let icon = gtk::Image::builder().css_classes(["dim-icon"]).build();
            let title = gtk::Label::builder()
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            let count = gtk::Label::builder().css_classes(["count"]).build();
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            content.append(&icon);
            content.append(&title);
            content.append(&count);
            let root = gtk::TreeExpander::builder()
                .child(&content)
                .indent_for_icon(false)
                .css_classes(["place"])
                .build();
            item.set_child(Some(&root));
            this.rows.borrow_mut().push(RowWidgets {
                item: item.clone(),
                root,
                icon,
                title,
                count,
                node: Rc::default(),
            });
        }
    });
    factory.connect_teardown({
        let weak = Rc::downgrade(inner);
        move |_, item| {
            let child = item.downcast_ref::<gtk::ListItem>().and_then(ListItemExt::child);
            if let Some(this) = weak.upgrade() {
                this.rows.borrow_mut().retain(|r| Some(r.root.upcast_ref()) != child.as_ref());
            }
        }
    });
    factory.connect_bind({
        let weak = Rc::downgrade(inner);
        move |_, item| {
            let (Some(item), Some(this)) = (item.downcast_ref::<gtk::ListItem>(), weak.upgrade())
            else {
                return;
            };
            let Some(row) = item.item().and_downcast::<gtk::TreeListRow>() else { return };
            let Some(node) = node_of(&row) else { return };
            let child = item.child();
            let rows = this.rows.borrow();
            let found = rows.iter().find(|r| Some(r.root.upcast_ref()) == child.as_ref());
            let Some(widgets) = found.cloned() else { return };
            drop(rows);
            this.bind(item, &row, &widgets, node);
        }
    });
    factory
}

impl Inner {
    fn bind(&self, item: &gtk::ListItem, row: &gtk::TreeListRow, widgets: &RowWidgets, node: Node) {
        let mut icon = None;
        let title = match &node {
            Node::Page { title, icon: name, .. } => {
                icon = Some(*name);
                (*title).to_owned()
            }
            Node::Heading(title) | Node::Hint(title) => (*title).to_owned(),
            Node::Star { title, .. } => {
                icon = Some("star-symbolic");
                title.clone()
            }
            Node::Folder { path } => {
                let catalog = self.catalog.borrow();
                let folder = path.last().and_then(|id| catalog.folders.get(id));
                if !row.is_expandable() {
                    let kind = folder.map_or(&FolderKind::Folder, |folder| &folder.kind);
                    icon = Some(places::icon(kind));
                }
                folder.map(|folder| folder.title.clone()).unwrap_or_default()
            }
        };
        let is_folder = matches!(node, Node::Folder { .. });
        widgets.root.set_list_row(is_folder.then_some(row));
        widgets.icon.set_icon_name(icon);
        widgets.icon.set_visible(icon.is_some());
        widgets.title.set_text(&title);
        let active = target_of(&node).is_some();
        item.set_activatable(active);
        item.set_focusable(active);
        for (class, on) in [
            ("heading-row", matches!(node, Node::Heading(_))),
            ("hint-row", matches!(node, Node::Hint(_))),
        ] {
            if on {
                widgets.root.add_css_class(class);
            } else {
                widgets.root.remove_css_class(class);
            }
        }
        // Never ask for `parent()` while binding: GTK has not taken its reference to the row yet,
        // so ours would be the only one, and letting go of it would destroy the row.
        mark(&widgets.root, self.is_current(&node));
        let count = self.count_of(&node);
        widgets.node.replace(Some(node));
        widgets.show_count(count, &title);
    }
}
