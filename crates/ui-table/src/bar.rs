//! The controls above the table: chips in the filter bar, and the bar for many tasks.

use std::rc::{Rc, Weak};

use gtk::gdk;
use gtk::prelude::*;
use model::Property;
use ui_kit::{Chip, ViewContext, chip_button, describe, format, icon_button, property_text};

use crate::pick;
use crate::saved::SavedViews;
use crate::view::TableView;

/// The chips at the end of the filter bar.
#[derive(Debug)]
pub struct Tools {
    pub saved: SavedViews,
    group: Chip,
    columns: gtk::Button,
    views: gtk::Button,
    /// How much there is to do, in My Work.
    count: gtk::Label,
    my_work: bool,
}

impl Tools {
    pub fn new(view: &Weak<TableView>, cx: &ViewContext, my_work: bool) -> Self {
        let call = |run: fn(&Tools, &Rc<TableView>)| {
            let view = view.clone();
            move || {
                if let Some(view) = view.upgrade() {
                    run(&view.tools, &view);
                }
            }
        };
        let open_groups = call(Self::open_groups);
        let group = Chip::new("Group by", "none").on_click(move |_| open_groups());
        group.widget().set_widget_name("group-by");
        let columns = chip_button("Columns");
        columns.set_widget_name("columns");
        let open = call(Self::open_columns);
        columns.connect_clicked(move |_| open());
        let views = chip_button("Views");
        views.set_widget_name("saved-views");
        views.set_tooltip_text(Some("Saved views"));
        let open = call(Self::open_saved);
        views.connect_clicked(move |_| open());
        let count = gtk::Label::builder().css_classes(["my-work-count"]).build();
        Self { saved: SavedViews::new(cx.clone()), group, columns, views, count, my_work }
    }

    pub fn widgets(&self) -> Vec<gtk::Widget> {
        if self.my_work {
            return vec![self.count.clone().upcast()];
        }
        vec![
            self.group.widget().clone(),
            self.columns.clone().upcast(),
            self.views.clone().upcast(),
        ]
    }

    pub fn show(&self, view: &TableView) {
        if self.my_work {
            self.count.set_text(&format!("{} active", view.active_count()));
            return;
        }
        let catalog = view.cx.data.catalog();
        let group = view.cx.options.get().group;
        let name = group.map_or("none".to_owned(), |property| property_text(property, &catalog));
        self.group.set("Group by", &name);
    }

    pub fn open_groups(&self, view: &Rc<TableView>) {
        open(view, &view.group_picker(), self.group.widget());
    }

    pub fn open_columns(&self, view: &Rc<TableView>) {
        open(view, &view.column_picker(), self.columns.upcast_ref());
    }

    pub fn open_saved(&self, view: &Rc<TableView>) {
        open(view, &self.saved.popover(), self.views.upcast_ref());
    }
}

/// Opens a popover below a chip. Without the chip, in a narrow window, at the top.
fn open(view: &Rc<TableView>, popover: &gtk::Popover, chip: &gtk::Widget) {
    if chip.is_mapped() {
        ui_kit::pop_at(popover, chip, None);
        view.focus_after(popover);
    } else {
        view.pop(popover, view.grid.upcast_ref(), gdk::Rectangle::new(8, 0, 1, 1));
    }
}

/// Appears over the column names when several tasks are selected.
#[derive(Debug)]
pub struct Bulk {
    root: gtk::ScrolledWindow,
    count: gtk::Label,
}

impl Bulk {
    pub fn new(view: &Weak<TableView>) -> Self {
        let content = gtk::Box::builder().spacing(2).css_classes(["bulk-bar"]).build();
        content.set_widget_name("bulk-bar");
        let count = gtk::Label::builder().css_classes(["count"]).build();
        let clear = icon_button("window-close-symbolic", "Clear the selection");
        on_click(&clear, view, |view, _| {
            view.clear_picked();
            view.grid.grab_focus();
        });
        content.append(&clear);
        content.append(&count);
        let flat = |label: &str, name: &str| {
            let button = gtk::Button::builder().label(label).css_classes(["flat"]).build();
            button.set_valign(gtk::Align::Center);
            button.set_widget_name(name);
            button
        };
        for (label, name, property) in [
            ("Status", "bulk-status", Property::Status),
            ("Assignee", "bulk-assignee", Property::Assignees),
            ("Due", "bulk-due", Property::Due),
            ("Importance", "bulk-importance", Property::Importance),
            ("Location", "bulk-location", Property::Folders),
        ] {
            let button = flat(label, name);
            on_click(&button, view, move |view, button| {
                let popover = pick::property(property, view.subjects(), &view.cx);
                if let Some(popover) = popover {
                    view.pop(&popover, button, area(button));
                }
            });
            content.append(&button);
            if property == Property::Due {
                let button = flat("Move dates", "bulk-move");
                on_click(&button, view, |view, button| view.shift_dates(button, area(button)));
                content.append(&button);
            }
        }
        let delete = icon_button("user-trash-symbolic", "Delete");
        on_click(&delete, view, |view, _| view.delete());
        content.append(&delete);
        let root = gtk::ScrolledWindow::builder()
            .child(&content)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hscrollbar_policy(gtk::PolicyType::External)
            .valign(gtk::Align::Start)
            .visible(false)
            .build();
        describe::set_label(&root, "Change the selected tasks");
        Self { root, count }
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    /// Shown for more than one task, and for one that was picked on purpose.
    pub fn show(&self, picked: usize, height: i32) {
        self.count.set_text(&format!("{} selected", format::count(picked, "task")));
        self.root.set_height_request(height);
        self.root.set_visible(picked > 0);
    }
}

fn area(button: &gtk::Widget) -> gdk::Rectangle {
    gdk::Rectangle::new(0, 0, button.width(), button.height())
}

fn on_click(
    button: &gtk::Button,
    view: &Weak<TableView>,
    run: impl Fn(&Rc<TableView>, &gtk::Widget) + 'static,
) {
    let view = view.clone();
    button.connect_clicked(move |button| {
        if let Some(view) = view.upgrade() {
            run(&view, button.upcast_ref());
        }
    });
}

impl TableView {
    pub fn show_bulk(&self) {
        let picked = if self.picked.get() { self.cx.selection.len() } else { 0 };
        // Over the column names, or in My Work over the first heading.
        let heights = self.grid.heights();
        let height = if self.is_my_work() { heights.heading } else { heights.row.max(30) };
        self.bulk.show(picked, height);
    }
}
