//! Text views: a mark is drawn over the text. A tag would have been a part of the buffer, where
//! an editor reads its formatting from.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use gtk::graphene::{Point, Rect};
use gtk::prelude::*;
use gtk::{glib, gsk};
use model::NO_TEXT;

use super::checker::{Field, Inner, LONGEST_WORD};
use super::{SpellChecker, Spelling};
use crate::Palette;

type Read = Box<dyn Fn(&gtk::TextIter, &gtk::TextIter) -> String>;
type Correct = Box<dyn Fn(gtk::TextIter, gtk::TextIter, &str)>;

/// How a text view differs from a plain one.
pub struct SpelledView {
    /// The text between two places, with [`NO_TEXT`] for each character not to look at.
    pub read: Read,
    /// Puts a word in the place of another one, as one step to undo.
    pub correct: Correct,
}

impl std::fmt::Debug for SpelledView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SpelledView")
    }
}

impl Default for SpelledView {
    fn default() -> Self {
        Self {
            read: Box::new(|from, to| from.buffer().slice(from, to, true).to_string()),
            correct: Box::new(|mut from, mut to, text| {
                let buffer = from.buffer();
                buffer.begin_user_action();
                buffer.delete(&mut from, &mut to);
                buffer.insert(&mut from, text);
                buffer.end_user_action();
            }),
        }
    }
}

struct View {
    view: glib::WeakRef<gtk::TextView>,
    how: SpelledView,
}

/// Which marks were drawn. A view that is as high as its text is drawn once and then moved by
/// what scrolls it, so it does not notice when other marks come in sight.
#[derive(Default)]
pub(super) struct Drawn {
    /// Upper and lower end, in coordinates of the view.
    range: Cell<(f32, f32)>,
    /// What moves the view. Weak, because whatever scrolls the view also owns it.
    scrolling: RefCell<Option<(glib::WeakRef<gtk::Adjustment>, glib::SignalHandlerId)>>,
}

impl Drop for Drawn {
    fn drop(&mut self) {
        self.let_go();
    }
}

impl Drawn {
    /// Redraws the view when it is scrolled further than the marks go.
    fn follow(&self, checker: &Rc<Inner>, scroller: Option<gtk::ScrolledWindow>) {
        let scrolling = scroller.map(|scroller| scroller.vadjustment());
        let known = self.scrolling.borrow().as_ref().and_then(|(known, _)| known.upgrade());
        if known == scrolling {
            return;
        }
        self.let_go();
        let Some(scrolling) = scrolling else { return };
        let weak = Rc::downgrade(checker);
        let handler = scrolling.connect_value_changed(move |_| {
            let Some(this) = weak.upgrade() else { return };
            let Some(view) = this.field.widget() else { return };
            let (start, end) = this.drawn.range.get();
            if in_sight(&view).is_some_and(|(top, bottom)| top < start || bottom > end) {
                view.queue_draw();
            }
        });
        self.scrolling.replace(Some((scrolling.downgrade(), handler)));
    }

    fn let_go(&self) {
        if let Some((old, handler)) = self.scrolling.take()
            && let Some(old) = old.upgrade()
        {
            old.disconnect(handler);
        }
    }
}

fn scroller_of(view: &gtk::Widget) -> Option<gtk::ScrolledWindow> {
    view.ancestor(gtk::ScrolledWindow::static_type()).and_downcast()
}

/// The part of the view that can be seen, from top to bottom.
fn in_sight(view: &gtk::Widget) -> Option<(f32, f32)> {
    let (top, bottom) = (0.0, view.height() as f32);
    let Some(scroller) = scroller_of(view) else { return Some((top, bottom)) };
    let area = scroller.compute_bounds(view)?;
    Some((area.y().clamp(top, bottom), (area.y() + area.height()).clamp(top, bottom)))
}

impl SpellChecker {
    /// Checks a text view for as long as it exists. The view has to call [`Self::draw`]. Connect
    /// this before anything that changes the text while it is being changed.
    pub fn for_view(view: &impl IsA<gtk::TextView>, spelling: &Spelling, how: SpelledView) -> Self {
        let view = view.upcast_ref::<gtk::TextView>();
        let field = View { view: view.downgrade(), how };
        let this = Self::new(spelling, view.upcast_ref(), field);
        let buffer = view.buffer();
        let weak = Rc::downgrade(&this.0);
        // After the text is in, because somebody may have refused it.
        let inserted =
            glib::closure_local!(move |_: &gtk::TextBuffer,
                                       end: &gtk::TextIter,
                                       text: &str,
                                       _: i32| {
                if let Some(this) = weak.upgrade() {
                    let count = i32::try_from(text.chars().count()).unwrap_or(i32::MAX);
                    this.changed(end.offset() - count, 0, text);
                }
            });
        buffer.connect_closure("insert-text", true, inserted);
        let weak = Rc::downgrade(&this.0);
        let anchored =
            glib::closure_local!(move |_: &gtk::TextBuffer,
                                       end: &gtk::TextIter,
                                       _: &gtk::TextChildAnchor| {
                if let Some(this) = weak.upgrade() {
                    this.changed(end.offset() - 1, 0, &NO_TEXT.to_string());
                }
            });
        buffer.connect_closure("insert-child-anchor", true, anchored);
        let weak = Rc::downgrade(&this.0);
        buffer.connect_delete_range(move |_, start, end| {
            if let Some(this) = weak.upgrade() {
                this.changed(start.offset(), end.offset() - start.offset(), "");
            }
        });
        let weak = Rc::downgrade(&this.0);
        buffer.connect_cursor_position_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                this.cursor_moved();
            }
        });
        this
    }

    /// Draws the marks, for the layer above the text.
    pub fn draw(&self, view: &impl IsA<gtk::TextView>, snapshot: &gtk::Snapshot) {
        let shown = self.0.shown.borrow();
        if shown.is_empty() {
            return;
        }
        let view = view.upcast_ref::<gtk::TextView>();
        let widget = view.upcast_ref::<gtk::Widget>();
        self.0.drawn.follow(&self.0, scroller_of(widget));
        // Finding a place takes long enough to be noticed with thousands of them, so only what is
        // in sight and as much again on both sides.
        let (top, bottom) = in_sight(widget).unwrap_or((0.0, widget.height() as f32));
        let (top, bottom) = (top * 2.0 - bottom, bottom * 2.0 - top);
        self.0.drawn.range.set((top.max(0.0), bottom.min(widget.height() as f32)));
        let in_text =
            |y: f32| view.window_to_buffer_coords(gtk::TextWindowType::Widget, 0, y as i32).1;
        let first = view.line_at_y(in_text(top)).0.offset();
        let mut last = view.line_at_y(in_text(bottom)).0;
        last.forward_line();
        let last = if last.is_end() { i32::MAX } else { last.offset() };

        let color = Palette::current().error;
        let metrics = view.pango_context().metrics(None, None);
        let below = metrics.descent() as f32 / metrics.height().max(1) as f32;
        let from = shown.partition_point(|word| word.end < first);
        for word in shown.iter().skip(from).take_while(|word| word.start <= last) {
            for area in areas(view, word) {
                // As large and as far below the letters as GTK's own in an entry.
                let size = (area.height() * 0.085).max(1.5);
                let line = area.y() + area.height() * (1.0 - below) + size;
                let line = line.min(area.y() + area.height() - size);
                dots(snapshot, Rect::new(area.x(), line, area.width(), size), color);
            }
        }
    }
}

fn dots(snapshot: &gtk::Snapshot, line: Rect, color: gtk::gdk::RGBA) {
    let size = line.height();
    let dot = Rect::new(line.x(), line.y(), size, size);
    snapshot.push_repeat(&line, Some(&Rect::new(line.x(), line.y(), size * 1.5, size)));
    snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(dot, size / 2.0));
    snapshot.append_color(&color, &dot);
    snapshot.pop();
    snapshot.pop();
}

/// Where a word is, in coordinates of the text. A long one can be broken into several lines.
fn areas(view: &gtk::TextView, word: &Range<i32>) -> Vec<Rect> {
    let buffer = view.buffer();
    let place = |at: i32| view.iter_location(&buffer.iter_at_offset(at));
    let join = |first: gtk::gdk::Rectangle, last: gtk::gdk::Rectangle| {
        let both = first.union(&last);
        Rect::new(both.x() as f32, both.y() as f32, both.width() as f32, both.height() as f32)
    };
    let (first, last) = (place(word.start), place(word.end - 1));
    if first.y() == last.y() {
        return vec![join(first, last)];
    }
    let mut areas = Vec::new();
    let (mut from, mut to) = (first, first);
    for at in word.start + 1..word.end {
        let next = place(at);
        if next.y() != from.y() {
            areas.push(join(from, to));
            from = next;
        }
        to = next;
    }
    areas.push(join(from, to));
    areas
}

impl Field for View {
    fn widget(&self) -> Option<gtk::Widget> {
        self.view.upgrade().map(|view| view.upcast())
    }

    fn length(&self) -> i32 {
        self.view.upgrade().map_or(0, |view| view.buffer().char_count())
    }

    fn cursor(&self) -> i32 {
        self.view.upgrade().map_or(0, |view| view.buffer().cursor_position())
    }

    fn is_editable(&self) -> bool {
        self.view.upgrade().is_some_and(|view| view.is_editable())
    }

    fn read(&self, place: &Range<i32>) -> String {
        let Some(view) = self.view.upgrade() else { return String::new() };
        let buffer = view.buffer();
        (self.how.read)(&buffer.iter_at_offset(place.start), &buffer.iter_at_offset(place.end))
    }

    fn widen(&self, place: Range<i32>) -> Range<i32> {
        let Some(view) = self.view.upgrade() else { return place };
        let buffer = view.buffer();
        let (mut from, mut to) =
            (buffer.iter_at_offset(place.start), buffer.iter_at_offset(place.end));
        for _ in 0..LONGEST_WORD {
            let mut before = from;
            if !before.backward_char() || before.char().is_whitespace() {
                break;
            }
            from = before;
        }
        for _ in 0..LONGEST_WORD {
            if to.is_end() || to.char().is_whitespace() {
                break;
            }
            to.forward_char();
        }
        from.offset()..to.offset()
    }

    fn areas(&self, place: &Range<i32>) -> Vec<Rect> {
        let Some(view) = self.view.upgrade() else { return Vec::new() };
        let to_widget = |area: Rect| {
            let (x, y) = (area.x() as i32, area.y() as i32);
            let (x, y) = view.buffer_to_window_coords(gtk::TextWindowType::Widget, x, y);
            Rect::new(x as f32, y as f32, area.width(), area.height())
        };
        areas(&view, place).into_iter().map(to_widget).collect()
    }

    fn find(&self, words: &[Range<i32>], point: &Point) -> Option<Range<i32>> {
        let view = self.view.upgrade()?;
        let (x, y) = (point.x() as i32, point.y() as i32);
        let (x, y) = view.window_to_buffer_coords(gtk::TextWindowType::Widget, x, y);
        let at = view.iter_at_location(x, y)?.offset();
        let word = words.iter().find(|word| word.start <= at && at <= word.end)?;
        self.areas(word).iter().any(|area| area.contains_point(point)).then(|| word.clone())
    }

    /// The view asks for them when it draws itself.
    fn show(&self, _: &[Range<i32>]) {
        if let Some(view) = self.view.upgrade() {
            view.queue_draw();
        }
    }

    fn replace(&self, place: &Range<i32>, text: &str) {
        if let Some(view) = self.view.upgrade() {
            let buffer = view.buffer();
            let at = |place| buffer.iter_at_offset(place);
            (self.how.correct)(at(place.start), at(place.end), text);
        }
    }

    fn focus(&self) {
        if let Some(view) = self.view.upgrade() {
            view.grab_focus();
        }
    }
}
