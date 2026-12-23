//! A text view that draws bullets, numbers and check boxes beside its lines.
//!
//! The marks are not part of the text, so they cannot be selected, copied or half deleted.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use markup::{Line, LineKind};
use ui_kit::{Palette, SpellChecker, paint};

/// Space left of plain lines.
pub(crate) const EDGE: i32 = 8;
/// Space for one level of a list.
pub(crate) const INDENT: i32 = 22;
const BOX: f32 = 14.0;

#[derive(Clone)]
struct History(Rc<dyn Fn(bool)>);

impl fmt::Debug for History {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("History")
    }
}

mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub struct RichView {
        /// One for each line of the buffer.
        pub(super) lines: RefCell<Vec<Line>>,
        /// The numbers of items in ordered lists, for the same lines.
        pub(super) numbers: RefCell<Vec<i32>>,
        /// Undoes, or redoes if `true`, for a buffer that does not remember its own changes.
        pub(super) history: RefCell<Option<History>>,
        pub(super) spelling: RefCell<Option<SpellChecker>>,
        width: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RichView {
        const NAME: &'static str = "DetailRichView";
        type Type = super::RichView;
        type ParentType = gtk::TextView;

        /// Ctrl+Z reaches a text field as these actions, because the window sees the key first.
        /// GTK's own only know the history of the buffer.
        fn class_init(class: &mut Self::Class) {
            class.install_action("text.undo", None, |view, _, _| view.go_back(false));
            class.install_action("text.redo", None, |view, _, _| view.go_back(true));
        }
    }

    impl ObjectImpl for RichView {}

    impl WidgetImpl for RichView {
        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.parent_size_allocate(width, height, baseline);
            // Text is wrapped for the new width only now, so the height that was asked for before
            // can be wrong. A view inside a scroller hides that, but this one has none.
            if self.width.replace(width) != width {
                let view = self.obj().downgrade();
                glib::idle_add_local_once(move || {
                    if let Some(view) = view.upgrade() {
                        view.queue_resize();
                    }
                });
            }
        }
    }

    impl TextViewImpl for RichView {
        fn snapshot_layer(&self, layer: gtk::TextViewLayer, snapshot: gtk::Snapshot) {
            // Not below the text: that comes first, when lines that have just changed have no
            // place yet.
            if layer == gtk::TextViewLayer::AboveText {
                self.draw_marks(&snapshot);
                if let Some(spelling) = &*self.spelling.borrow() {
                    spelling.draw(&*self.obj(), &snapshot);
                }
            }
            self.parent_snapshot_layer(layer, snapshot);
        }
    }

    impl RichView {
        fn draw_marks(&self, snapshot: &gtk::Snapshot) {
            let view = self.obj();
            let palette = Palette::current();
            let lines = self.lines.borrow();
            let numbers = self.numbers.borrow();
            let visible = view.visible_rect();
            let first = view.line_at_y(visible.y()).0.line().max(0) as usize;
            for (index, line) in lines.iter().enumerate().skip(first) {
                let Some(iter) = view.buffer().iter_at_line(index as i32) else { break };
                let (y, height) = view.line_yrange(&iter);
                if y > visible.y() + visible.height() {
                    break;
                }
                let start = view.iter_location(&iter);
                let (left, middle) =
                    (left_margin(line) as f32, start.y() as f32 + start.height() as f32 / 2.0);
                if line.check.is_some() {
                    let ticked = line.check.as_ref().is_some_and(|check| check.checked);
                    draw_box(snapshot, left - INDENT as f32 + 1.0, middle, ticked, &palette);
                    continue;
                }
                match &line.kind {
                    LineKind::Item { ordered, .. } => {
                        let text = match numbers.get(index) {
                            Some(number) if *ordered => format!("{number}."),
                            _ => "•".to_owned(),
                        };
                        let layout = view.create_pango_layout(Some(&text));
                        let (width, height) = layout.pixel_size();
                        let x = left - 7.0 - width as f32;
                        snapshot.save();
                        snapshot.translate(&graphene::Point::new(x, middle - height as f32 / 2.0));
                        snapshot.append_layout(&layout, &palette.dim);
                        snapshot.restore();
                    }
                    LineKind::Quote { .. } => {
                        let bar = graphene::Rect::new(EDGE as f32, y as f32, 3.0, height as f32);
                        paint::fill(snapshot, bar, 0.0, palette.faint);
                    }
                    _ => {}
                }
            }
        }
    }

    fn draw_box(snapshot: &gtk::Snapshot, x: f32, middle: f32, ticked: bool, colors: &Palette) {
        let rect = graphene::Rect::new(x, (middle - BOX / 2.0).round(), BOX, BOX);
        if !ticked {
            paint::outline(snapshot, rect, 4.0, 1.5, colors.dim);
            return;
        }
        paint::fill(snapshot, rect, 4.0, colors.accent_mark_bg);
        let path = gsk::PathBuilder::new();
        path.move_to(rect.x() + 3.4, rect.y() + 7.4);
        path.line_to(rect.x() + 6.0, rect.y() + 10.0);
        path.line_to(rect.x() + 10.8, rect.y() + 4.4);
        snapshot.append_stroke(&path.to_path(), &gsk::Stroke::new(1.8), &colors.accent_fg);
    }
}

glib::wrapper! {
    pub struct RichView(ObjectSubclass<imp::RichView>)
        @extends gtk::TextView, gtk::Widget,
        @implements gtk::Accessible, gtk::AccessibleText, gtk::Buildable, gtk::ConstraintTarget,
            gtk::Scrollable;
}

/// Where the text of a line starts.
pub(crate) fn left_margin(line: &Line) -> i32 {
    match &line.kind {
        LineKind::Item { depth, .. } => EDGE + INDENT * (*depth as i32 + 1),
        _ if line.check.is_some() => EDGE + INDENT,
        LineKind::Quote { .. } => EDGE + 14,
        LineKind::Code => EDGE + 6,
        _ => EDGE,
    }
}

impl RichView {
    /// Replaces the history of the buffer.
    pub(crate) fn set_history(&self, step: impl Fn(bool) + 'static) {
        self.buffer().set_enable_undo(false);
        self.imp().history.replace(Some(History(Rc::new(step))));
        // The view turned them off, because the buffer has nothing to undo.
        self.action_set_enabled("text.undo", true);
        self.action_set_enabled("text.redo", true);
    }

    fn go_back(&self, redo: bool) {
        let step = self.imp().history.borrow().clone();
        match step {
            Some(History(step)) => step(redo),
            None if redo => self.buffer().redo(),
            None => self.buffer().undo(),
        }
    }

    pub(crate) fn new() -> Self {
        glib::Object::builder()
            .property("wrap-mode", gtk::WrapMode::WordChar)
            .property("accepts-tab", false)
            .property("left-margin", EDGE)
            .property("right-margin", EDGE)
            .property("top-margin", 6)
            .property("bottom-margin", 6)
            .build()
    }

    /// Its marks are drawn from now on.
    pub(crate) fn set_spelling(&self, checker: SpellChecker) {
        self.imp().spelling.replace(Some(checker));
    }

    /// Changes the whole text by code, and keeps the marks of what stays the same.
    pub(crate) fn replace_all(&self, fill: impl FnOnce()) {
        let checker = self.imp().spelling.borrow().clone();
        match checker {
            Some(checker) => checker.replace_all(fill),
            None => fill(),
        }
    }

    /// What these lines or characters are has changed, but not the text.
    pub(crate) fn check_again(&self, from: &gtk::TextIter, to: &gtk::TextIter) {
        if let Some(checker) = &*self.imp().spelling.borrow() {
            checker.look_again(from.offset()..to.offset());
        }
    }

    pub(crate) fn lines(&self) -> Vec<Line> {
        self.imp().lines.borrow().clone()
    }

    pub(crate) fn line(&self, at: usize) -> Line {
        self.imp().lines.borrow().get(at).cloned().unwrap_or_default()
    }

    /// Changes the list of lines. The text has to be changed to match.
    pub(crate) fn change_lines(&self, change: impl FnOnce(&mut Vec<Line>)) {
        {
            let mut lines = self.imp().lines.borrow_mut();
            change(&mut lines);
            self.imp().numbers.replace(numbers(&lines));
        }
        self.queue_draw();
    }

    /// The line whose check box is at this point of the widget.
    pub(crate) fn box_at(&self, x: f64, y: f64) -> Option<usize> {
        let (x, y) = self.window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
        let (iter, top) = self.line_at_y(y);
        let (_, height) = self.line_yrange(&iter);
        if y > top + height {
            return None;
        }
        let at = usize::try_from(iter.line()).ok()?;
        let line = self.line(at);
        let left = left_margin(&line);
        (line.check.is_some() && x >= left - INDENT - 3 && x < left - 2).then_some(at)
    }

    /// Where the cursor is, in coordinates of the widget.
    pub(crate) fn cursor_rect(&self) -> gdk::Rectangle {
        let buffer = self.buffer();
        let at = self.iter_location(&buffer.iter_at_mark(&buffer.get_insert()));
        let (x, y) = self.buffer_to_window_coords(gtk::TextWindowType::Widget, at.x(), at.y());
        gdk::Rectangle::new(x, y, 1, at.height())
    }
}

/// Counts the items of ordered lists. Other lines get 0.
fn numbers(lines: &[Line]) -> Vec<i32> {
    // The next number for each open list, and what the list is.
    let mut open: Vec<(i32, bool, markup::Attrs)> = Vec::new();
    lines
        .iter()
        .map(|line| {
            let LineKind::Item { depth, ordered, list_attrs, .. } = &line.kind else {
                open.clear();
                return 0;
            };
            let depth = (*depth).min(open.len());
            open.truncate(depth + 1);
            let goes_on = !line.restart
                && open.get(depth).is_some_and(|(_, o, attrs)| o == ordered && attrs == list_attrs);
            if !goes_on {
                open.truncate(depth);
                let first = list_attrs.get("start").and_then(|s| s.trim().parse().ok());
                open.push((first.unwrap_or(1), *ordered, list_attrs.clone()));
            }
            let Some((next, ..)) = open.last_mut() else { return 0 };
            let number = *next;
            *next = next.saturating_add(1);
            if *ordered { number } else { 0 }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use markup::{Document, RichText};

    use super::numbers;

    #[test]
    fn items_are_numbered_per_list() {
        let source = "<ol><li>a<ol><li>b</li><li>c</li></ol></li><li>d</li></ol>text\
                      <ul><li>e</li></ul><ol start=\"4\"><li>f</li><li>g</li></ol>";
        let rich = RichText::from(&Document::parse(source));
        assert_eq!(numbers(&rich.lines), [1, 1, 2, 2, 0, 0, 4, 5]);
    }
}
