//! What the view asks of its grid.

use std::ops::Range;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};

use super::*;

impl Grid {
    pub fn new(my_work: bool, row_height: i32) -> Self {
        let this: Self = glib::Object::builder()
            .property("focusable", true)
            .property("has-tooltip", true)
            .property("overflow", gtk::Overflow::Hidden)
            .build();
        this.imp().my_work.set(my_work);
        this.imp().row_height.set(row_height);
        if !my_work {
            let header = Header::new(this.imp().texts.clone());
            header.set_parent(&this);
            this.imp().header.replace(Some(header));
        }
        this
    }

    pub fn set_source(&self, source: Weak<dyn Source>) {
        self.imp().source.replace(Some(source));
    }

    pub fn header(&self) -> Option<Header> {
        self.imp().header.borrow().clone()
    }

    pub fn set_row_height(&self, height: i32) {
        self.imp().row_height.set(height);
        self.imp().refresh(true);
    }

    pub fn lines(&self) -> Rc<Lines> {
        self.imp().lines.borrow().clone()
    }

    pub fn layout(&self) -> Rc<Layout> {
        self.imp().layout.borrow().clone()
    }

    pub fn heights(&self) -> Heights {
        self.imp().heights.get()
    }

    /// Shows other lines, scrolled to `y` if that is given.
    pub fn set_lines(&self, lines: Rc<Lines>, y: Option<f64>) {
        self.imp().set_lines(lines, y);
    }

    /// Asks again what the lines on screen say, and with `columns` also for the layout.
    pub fn refresh(&self, columns: bool) {
        self.imp().refresh(columns);
    }

    /// Whether the user points or types. The ring around the cell is only for the keyboard.
    pub fn set_by_key(&self, on: bool) {
        // GTK takes the focus for a pointer's when a widget handles the arrow keys itself, and
        // would then hide it in the place the user goes to next. It decides right after this
        // key, so this has to come later.
        if on && let Some(window) = self.root().and_downcast::<gtk::Window>() {
            glib::idle_add_local_once(move || window.set_focus_visible(true));
        }
        if self.imp().by_key.replace(on) != on {
            self.imp().show_cursor();
        }
    }

    pub fn set_cursor_line(&self, cursor: Option<(usize, Focus)>) {
        self.imp().cursor.set(cursor);
        self.imp().show_cursor();
    }

    /// How large the user wants text to be; 1.0 is the usual size.
    pub fn text_scale(&self) -> f64 {
        let dpi = self.settings().gtk_xft_dpi();
        // Not every desktop says so; it is negative then.
        if dpi > 0 { f64::from(dpi) / (96.0 * 1024.0) } else { 1.0 }
    }

    pub fn scrolled(&self) -> (i32, i32) {
        self.imp().scrolled()
    }

    pub fn scroll_to(&self, y: f64) {
        self.imp().want(y);
    }

    /// Scrolls just enough to see a line.
    pub fn reveal(&self, line: usize) {
        self.imp().reveal(line);
    }

    /// Scrolls sideways just enough to see a column.
    pub fn reveal_column(&self, column: usize) {
        let layout = self.layout();
        let Some(place) = layout.places.get(column).filter(|_| column > 0) else { return };
        let Some(adjustment) = self.hadjustment() else { return };
        let (from, to) = (place.x - layout.pinned(), place.x + place.width - self.width());
        let now = adjustment.value();
        adjustment.set_value(now.min(f64::from(from)).max(f64::from(to)));
    }

    /// Height of the part that scrolls.
    pub fn page(&self) -> i32 {
        (self.height() - self.imp().top()).max(0)
    }

    /// The lines on screen, those that are cut off included.
    pub fn visible(&self) -> Range<usize> {
        let (lines, heights) = (self.lines(), self.heights());
        let y = self.scrolled().1;
        lines.at(y, heights)..lines.len().min(lines.at(y + self.page() - 1, heights) + 1)
    }

    pub fn row(&self, line: usize) -> Option<Row> {
        self.imp().row(line)
    }

    /// Where a cell is, which may be outside of what is visible.
    pub fn cell_area(&self, line: usize, zone: Zone) -> gdk::Rectangle {
        let (lines, heights, layout) = (self.lines(), self.heights(), self.layout());
        let (x, y) = self.scrolled();
        let top = self.imp().top() + lines.top(line, heights) - y;
        let height = lines.line_height(line, heights);
        let (left, width) = match zone {
            Zone::Cell(column) => layout.span(column, x).unwrap_or((layout.left, 0)),
            Zone::Box | Zone::Arrow => (layout.left, layout.places.first().map_or(0, |p| p.x)),
            Zone::Blank => (layout.left, layout.right - layout.left),
        };
        gdk::Rectangle::new(left, top, width, height)
    }

    /// Puts a widget over a cell. It scrolls with the row until it is taken away.
    pub fn set_editor(&self, editor: Option<(&gtk::Widget, usize, usize)>) {
        let imp = self.imp();
        let new = editor.map(|(widget, line, column)| {
            if widget.parent().is_none() {
                // Below the floating heading and the header, above all rows.
                let above = imp.header.borrow().clone();
                widget.insert_before(self, above.as_ref());
            }
            Editor { widget: widget.clone(), line, column }
        });
        let old = imp.editor().replace(new.clone());
        if let Some(old) = old
            && new.is_none_or(|new| new.widget != old.widget)
        {
            old.widget.unparent();
        }
        self.queue_allocate();
    }

    pub(super) fn connect_input(&self) {
        let click = gtk::GestureClick::builder().button(0).build();
        let weak = self.downgrade();
        click.connect_pressed(move |gesture, count, x, y| {
            let Some(this) = weak.upgrade() else { return };
            let (x, y) = (x as i32, y as i32);
            if y < this.imp().top() {
                return;
            }
            let hit = this.imp().hit(x, y);
            let press = Press {
                line: hit.map(|(line, _)| line),
                zone: hit.map_or(Zone::Blank, |(_, zone)| zone),
                count,
                button: gesture.current_button(),
                state: gesture.current_event_state(),
                x,
                y,
            };
            if let Some(source) = this.imp().source() {
                source.pressed(press);
            }
        });
        self.add_controller(click);

        let motion = gtk::EventControllerMotion::new();
        let weak = self.downgrade();
        let moved = move |_: &gtk::EventControllerMotion, x, y| {
            if let Some(this) = weak.upgrade() {
                this.imp().set_pointer(Some((x, y)));
            }
        };
        motion.connect_enter(moved.clone());
        motion.connect_motion(moved);
        let weak = self.downgrade();
        motion.connect_leave(move |_| {
            if let Some(this) = weak.upgrade() {
                this.imp().set_pointer(None);
            }
        });
        self.add_controller(motion);

        self.connect_has_focus_notify(|this| {
            let window = this.root().and_downcast::<gtk::Window>();
            if window.is_some_and(|window| window.gets_focus_visible()) {
                this.imp().by_key.set(true);
            }
            this.imp().show_cursor();
            if let Some(source) = this.imp().source() {
                source.focused(this.has_focus());
            }
        });
    }
}
