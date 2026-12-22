//! Shows a document block by block, for reading.

use std::cell::Cell;
use std::rc::Rc;

use gtk::pango;
use gtk::prelude::*;
use markup::{Block, Check, Content, Document, Image, Inline, List, ListItem, Paragraph, Table};
use ui_kit::describe;

use crate::editor::HEADINGS;

/// Tables with more columns than this scroll sideways instead of getting too narrow.
const FITTING_COLUMNS: usize = 4;

/// Called with the position of a check box among all of the document, and what it is now.
pub(crate) type OnCheck = Rc<dyn Fn(usize, bool)>;

struct Renderer {
    on_check: Option<OnCheck>,
    checks: Cell<usize>,
}

/// `on_check` makes the check boxes work; they count as [`markup::set_checkbox`] does.
pub(crate) fn document(document: &Document, on_check: Option<OnCheck>) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.add_css_class("detail-document");
    Renderer { on_check, checks: Cell::new(0) }.blocks(&root, &document.blocks);
    root
}

/// One block that the editor shows but does not edit.
pub(crate) fn block(block: &Block) -> gtk::Widget {
    let root = document(&Document { blocks: vec![block.clone()] }, None);
    root.add_css_class("detail-object");
    root.upcast()
}

/// A picture between words.
pub(crate) fn object(content: &Content) -> gtk::Widget {
    match content {
        Content::Image(image) => picture(image),
        content => {
            let inline = Inline::new(content.clone(), markup::Style::default());
            text(&markup::to_pango(&[inline])).upcast()
        }
    }
}

/// Text that can be selected. The markup comes from [`markup::to_pango`], which escapes it.
fn text(pango: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(pango)
        .use_markup(true)
        .selectable(true)
        .xalign(0.0)
        .halign(gtk::Align::Fill)
        .hexpand(true)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .width_chars(1)
        .build()
}

/// Pictures are not downloaded: the address can point anywhere, and asking for it tells its owner
/// who reads the task.
fn picture(image: &Image) -> gtk::Widget {
    let name = if image.alt().is_empty() { "Picture" } else { image.alt() };
    let line = gtk::Box::builder().spacing(6).css_classes(["detail-picture"]).build();
    line.append(&gtk::Image::from_icon_name("image-x-generic-symbolic"));
    line.append(&gtk::Label::builder().label(name).ellipsize(pango::EllipsizeMode::End).build());
    line.set_halign(gtk::Align::Start);
    line.set_tooltip_text(Some("Pictures in the text are shown in Wrike"));
    line.upcast()
}

impl Renderer {
    fn blocks(&self, root: &gtk::Box, blocks: &[Block]) {
        // Lines of loose text are one label, so that they can be selected together.
        let mut loose: Vec<String> = Vec::new();
        let flush = |loose: &mut Vec<String>| {
            if !loose.is_empty() {
                root.append(&text(&loose.join("\n")));
                loose.clear();
            }
        };
        for block in blocks {
            if let Block::Paragraph(Paragraph { check: None, element: None, content }) = block {
                loose.push(markup::to_pango(content));
                continue;
            }
            flush(&mut loose);
            if let Some(widget) = self.block(block) {
                root.append(&widget);
            }
        }
        flush(&mut loose);
    }

    fn block(&self, block: &Block) -> Option<gtk::Widget> {
        Some(match block {
            Block::Paragraph(paragraph) => match &paragraph.check {
                Some(check) => self.check(check, &paragraph.content),
                // A picture on a line of its own.
                None if matches!(
                    paragraph.content.as_slice(),
                    [Inline { content: Content::Image(_), .. }]
                ) =>
                {
                    object(&paragraph.content[0].content)
                }
                None => {
                    let label = text(&markup::to_pango(&paragraph.content));
                    label.add_css_class("detail-paragraph");
                    label.upcast()
                }
            },
            Block::Heading { level, content, .. } => {
                let level = usize::from(*level).saturating_sub(1).min(HEADINGS.len() - 1);
                let percent = (HEADINGS[level] * 100.0).round();
                let pango = markup::to_pango(content);
                let label =
                    text(&format!("<span weight=\"bold\" size=\"{percent}%\">{pango}</span>"));
                label.add_css_class("detail-subheading");
                label.set_accessible_role(gtk::AccessibleRole::Heading);
                label.upcast()
            }
            Block::List(list) => self.list(list).upcast(),
            Block::Quote { blocks, .. } => {
                let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
                root.add_css_class("detail-quote");
                self.blocks(&root, blocks);
                root.upcast()
            }
            Block::Code(code) => {
                let inline = [Inline::text(code.as_str())];
                let label = text(&format!("<tt>{}</tt>", markup::to_pango(&inline)));
                label.add_css_class("detail-code");
                label.upcast()
            }
            Block::Table(table) => self.table(table),
            Block::Image(image) => picture(image),
            Block::Divider => gtk::Separator::new(gtk::Orientation::Horizontal).upcast(),
            Block::Opaque(opaque) if opaque.text().trim().is_empty() => return None,
            Block::Opaque(opaque) => {
                text(&markup::to_pango(&[Inline::text(opaque.text())])).upcast()
            }
        })
    }

    fn check(&self, check: &Check, content: &[Inline]) -> gtk::Widget {
        let index = self.checks.replace(self.checks.get() + 1);
        let line = gtk::Box::builder().spacing(6).build();
        let tick = gtk::CheckButton::builder()
            .active(check.checked)
            .valign(gtk::Align::Start)
            .css_classes(["detail-check"])
            .build();
        let name = plain(content);
        describe::set_label(&tick, if name.is_empty() { "Item without text" } else { &name });
        match self.on_check.clone() {
            Some(on_check) => {
                tick.connect_toggled(move |tick| on_check(index, tick.is_active()));
            }
            None => tick.set_sensitive(false),
        }
        line.append(&tick);
        let label = text(&markup::to_pango(content));
        if check.checked {
            label.add_css_class("dimmed");
        }
        line.append(&label);
        line.upcast()
    }

    fn list(&self, list: &List) -> gtk::Box {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.set_accessible_role(gtk::AccessibleRole::List);
        root.add_css_class("detail-list");
        let mut number = list.first_number();
        for item in &list.items {
            root.append(&self.item(list, item, number));
            number = number.saturating_add(1);
        }
        root
    }

    fn item(&self, list: &List, item: &ListItem, number: i32) -> gtk::Widget {
        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .accessible_role(gtk::AccessibleRole::ListItem)
            .hexpand(true)
            .build();
        self.blocks(&body, &item.blocks);
        let checked = item
            .blocks
            .iter()
            .any(|block| matches!(block, Block::Paragraph(p) if p.check.is_some()));
        if checked {
            // The box is the bullet, so what is below it needs an indent of its own.
            let mut child = body.first_child();
            while let Some(widget) = child {
                if widget.has_css_class("detail-list") {
                    widget.add_css_class("under");
                }
                child = widget.next_sibling();
            }
            return body.upcast();
        }
        let bullet = if list.ordered { format!("{number}.") } else { "•".to_owned() };
        let line = gtk::Box::builder().spacing(7).build();
        line.append(
            &gtk::Label::builder()
                .label(bullet)
                .valign(gtk::Align::Start)
                .xalign(1.0)
                .width_chars(2)
                .css_classes(["dimmed"])
                .build(),
        );
        line.append(&body);
        line.upcast()
    }

    fn table(&self, table: &Table) -> gtk::Widget {
        let grid =
            gtk::Grid::builder().css_classes(["detail-table"]).valign(gtk::Align::Start).build();
        let columns = table.rows.iter().map(|row| row.cells.len()).max().unwrap_or_default();
        let fits = columns <= FITTING_COLUMNS;
        for (y, row) in (0..).zip(&table.rows) {
            for (x, cell) in (0..).zip(&row.cells) {
                let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
                self.blocks(&content, &cell.blocks);
                content.add_css_class("cell");
                if cell.header {
                    content.add_css_class("heading");
                }
                if !fits {
                    content.set_size_request(96, -1);
                }
                content.set_hexpand(true);
                grid.attach(&content, x, y, 1, 1);
            }
        }
        if fits {
            return grid.upcast();
        }
        gtk::ScrolledWindow::builder()
            .child(&grid)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .css_classes(["detail-table-scroller"])
            .build()
            .upcast()
    }
}

fn plain(content: &[Inline]) -> String {
    let paragraph = Paragraph { content: content.to_vec(), ..Paragraph::default() };
    Document { blocks: vec![Block::Paragraph(paragraph)] }.preview(200)
}
