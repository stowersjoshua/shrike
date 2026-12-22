//! How a row of the sidebar is made and filled.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use model::FolderKind;
use ui_kit::places;

use super::{Inner, Node, node_of, target_of};

#[derive(Clone, Debug)]
pub(super) struct RowWidgets {
    pub(super) item: gtk::ListItem,
    pub(super) root: gtk::TreeExpander,
    pub(super) icon: gtk::Image,
    pub(super) title: gtk::Label,
    pub(super) count: gtk::Label,
    pub(super) node: Rc<RefCell<Option<Node>>>,
}

impl RowWidgets {
    /// Shows a number, or nothing instead of a zero.
    pub(super) fn show_count(&self, count: usize, title: &str) {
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

pub(super) fn mark(row: &gtk::TreeExpander, current: bool) {
    if current {
        row.add_css_class("current");
    } else {
        row.remove_css_class("current");
    }
}

pub(super) fn factory(inner: &Rc<Inner>) -> gtk::SignalListItemFactory {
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
