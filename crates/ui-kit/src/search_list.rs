//! An entry with a list below it: type to filter, arrows to move, Enter to choose.
//!
//! The pickers and the command palette are both made of this.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::{KeyHint, Mark, MarkSlot, Signal, Subscription, describe};

/// One line of the list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub mark: Mark,
    pub title: String,
    /// Shown dimmed at the end, such as a location.
    pub detail: String,
    /// GTK accelerator, or empty.
    pub keys: String,
    /// Shows a check mark, for pickers.
    pub checked: bool,
}

#[derive(Clone, Debug)]
pub struct SearchList {
    root: gtk::Box,
    entry: gtk::Text,
    list: gtk::ListView,
    scroller: gtk::ScrolledWindow,
    store: gio::ListStore,
    selection: gtk::SingleSelection,
    empty: gtk::Label,
    query: Signal<String>,
    activate: Signal<u32>,
}

struct RowWidgets {
    mark: MarkSlot,
    title: gtk::Label,
    detail: gtk::Label,
    keys: KeyHint,
    check: gtk::Image,
}

impl SearchList {
    /// `max_height` limits the list, not the entry.
    pub fn new(placeholder: &str, max_height: i32) -> Self {
        let entry = gtk::Text::builder().placeholder_text(placeholder).hexpand(true).build();
        describe::set_label(&entry, placeholder);
        let icon = gtk::Image::from_icon_name("system-search-symbolic");
        icon.add_css_class("dim-icon");
        let field = gtk::Box::builder().spacing(8).css_classes(["search-field"]).build();
        field.append(&icon);
        field.append(&entry);

        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::new(Some(store.clone()));
        let list = gtk::ListView::builder()
            .model(&selection)
            .factory(&factory())
            .single_click_activate(true)
            .css_classes(["search-results"])
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(max_height)
            .vexpand(true)
            .build();
        let empty = gtk::Label::builder()
            .label("Nothing found")
            .css_classes(["dimmed", "nothing-found"])
            .visible(false)
            .build();
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("search-list");
        root.append(&field);
        root.append(&scroller);
        root.append(&empty);

        let this = Self {
            root,
            entry,
            list,
            scroller,
            store,
            selection,
            empty,
            query: Signal::new(),
            activate: Signal::new(),
        };
        this.connect();
        this
    }

    fn connect(&self) {
        let query = self.query.clone();
        self.entry.connect_changed(move |entry| query.emit(&entry.text().into()));
        let activate = self.activate.clone();
        self.list.connect_activate(move |_, at| activate.emit(&at));

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (list, selection) = (self.list.downgrade(), self.selection.downgrade());
        let activate = self.activate.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            let (Some(list), Some(selection)) = (list.upgrade(), selection.upgrade()) else {
                return glib::Propagation::Proceed;
            };
            let step: i64 = match key {
                gdk::Key::Down | gdk::Key::KP_Down => 1,
                gdk::Key::Up | gdk::Key::KP_Up => -1,
                gdk::Key::Page_Down => 8,
                gdk::Key::Page_Up => -8,
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    if selection.selected() < selection.n_items() {
                        activate.emit(&selection.selected());
                    }
                    return glib::Propagation::Stop;
                }
                _ => return glib::Propagation::Proceed,
            };
            let count = i64::from(selection.n_items());
            if count > 0 {
                let to = (i64::from(selection.selected()) + step).clamp(0, count - 1);
                let to = u32::try_from(to).unwrap_or(0);
                list.scroll_to(to, gtk::ListScrollFlags::SELECT, None);
            }
            glib::Propagation::Stop
        });
        self.entry.add_controller(keys);
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    pub fn entry(&self) -> &gtk::Text {
        &self.entry
    }

    /// Replaces the rows and selects the first.
    pub fn set_rows(&self, rows: Vec<Row>) {
        self.replace(rows);
        if self.store.n_items() > 0 {
            self.selection.set_selected(0);
            self.scroller.vadjustment().set_value(0.0);
        }
    }

    /// Replaces the rows without moving the selection, for example after ticking one.
    pub fn update_rows(&self, rows: Vec<Row>) {
        let at = self.selection.selected();
        self.replace(rows);
        if at < self.store.n_items() {
            self.selection.set_selected(at);
        }
    }

    fn replace(&self, rows: Vec<Row>) {
        let items: Vec<_> = rows.into_iter().map(glib::BoxedAnyObject::new).collect();
        self.store.splice(0, self.store.n_items(), &items);
        self.empty.set_visible(items.is_empty());
        self.scroller.set_visible(!items.is_empty());
    }

    /// The text in the entry changed.
    pub fn on_query(&self, f: impl Fn(&str) + 'static) -> Subscription {
        self.query.connect(move |query| f(query))
    }

    /// The row at this index was chosen.
    pub fn on_activate(&self, f: impl Fn(usize) + 'static) -> Subscription {
        self.activate.connect(move |at| f(*at as usize))
    }
}

fn factory() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    // Widgets of each row, found again by the row's root widget.
    let rows: Rc<RefCell<Vec<(gtk::Box, RowWidgets)>>> = Rc::default();
    factory.connect_setup({
        let rows = rows.clone();
        move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
            let widgets = RowWidgets {
                mark: MarkSlot::new(),
                title: gtk::Label::builder()
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .build(),
                detail: gtk::Label::builder()
                    .xalign(1.0)
                    .hexpand(true)
                    .halign(gtk::Align::End)
                    .ellipsize(gtk::pango::EllipsizeMode::Middle)
                    .css_classes(["dimmed"])
                    .build(),
                keys: KeyHint::new(""),
                check: gtk::Image::from_icon_name("object-select-symbolic"),
            };
            let root = gtk::Box::builder().spacing(10).css_classes(["search-row"]).build();
            root.append(widgets.mark.widget());
            root.append(&widgets.title);
            root.append(&widgets.detail);
            root.append(widgets.keys.widget());
            root.append(&widgets.check);
            item.set_child(Some(&root));
            rows.borrow_mut().push((root, widgets));
        }
    });
    factory.connect_teardown({
        let rows = rows.clone();
        move |_, item| {
            let child = item.downcast_ref::<gtk::ListItem>().and_then(ListItemExt::child);
            rows.borrow_mut().retain(|(root, _)| Some(root.upcast_ref()) != child.as_ref());
        }
    });
    factory.connect_bind(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let Some(row) = item.item().and_downcast::<glib::BoxedAnyObject>() else { return };
        let (row, child) = (row.borrow::<Row>(), item.child());
        let rows = rows.borrow();
        let found = rows.iter().find(|(root, _)| Some(root.upcast_ref()) == child.as_ref());
        if let Some((_, widgets)) = found {
            widgets.mark.set(&row.mark);
            widgets.title.set_text(&row.title);
            widgets.detail.set_text(&row.detail);
            widgets.keys.set(&row.keys);
            widgets.check.set_visible(row.checked);
        }
        item.set_accessible_label(&row.title);
        item.set_accessible_description(&row.detail);
    });
    factory
}
