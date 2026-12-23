//! Writes rich text and mentions. The rules of the markup are in the `markup` crate; this keeps a
//! text buffer and a [`RichText`] in step.
//!
//! The buffer holds the text. Its tags hold the styles: each character has at most one tag for its
//! style and one for a mention. What a line is (a heading, an item) is kept in the [`RichView`],
//! because an empty line has no character that could carry a tag.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, glib};
use markup::{Content, Document, Line, RichText, Style};
use ui_kit::{LiveData, Palette, Preedit, Signal, Subscription, describe};

use self::history::{State, Step};
use self::shape::Look;
pub(crate) use self::shape::Shape;
pub(crate) use self::style::Format;
use crate::parts::all_text;
use crate::pictures::Pictures;
use crate::rich_view::RichView;

mod content;
mod history;
mod input;
mod mention;
mod shape;
mod spelling;
mod style;

/// The place of something that is not text.
const OBJECT: char = '\u{fffc}';

/// A pause this long while typing saves a draft and ends what one Ctrl+Z takes back.
const PAUSE: Duration = Duration::from_millis(300);

/// Typing without a pause is reported after this long, so that a crash costs a few words at most.
const LONGEST: Duration = Duration::from_secs(2);

/// How many steps can be taken back.
const STEPS: usize = 200;

/// How large headings are, from level 1.
pub(crate) const HEADINGS: [f64; 6] = [1.35, 1.22, 1.12, 1.05, 1.0, 1.0];

#[derive(Default)]
struct Tags {
    styles: Vec<(Style, gtk::TextTag)>,
    looks: Vec<(Look, gtk::TextTag)>,
    /// One tag for each mention and picture.
    objects: HashMap<gtk::TextTag, Content>,
}

/// Called with a picture or files from the clipboard. `true` if they were taken.
type PasteFiles = Rc<dyn Fn(&gdk::Clipboard) -> bool>;

#[derive(Clone)]
pub(crate) struct Editor(Rc<Inner>);

struct Inner {
    this: Weak<Inner>,
    view: RichView,
    preedit: Preedit,
    data: LiveData,
    /// Comments take only text and mentions.
    styled: bool,
    tags: RefCell<Tags>,
    /// Set while the code, not the user, changes the text.
    filling: Cell<bool>,
    /// The style chosen for what is typed next.
    next: RefCell<Option<Style>>,
    typing: Cell<bool>,
    /// Lines before an insertion, and where it starts.
    inserting: Cell<Option<(i32, i32, bool)>>,
    /// The line of a deletion, and whether another one was joined to it.
    touched: Cell<Option<(i32, bool)>>,
    undo: RefCell<Vec<State>>,
    redo: RefCell<Vec<State>>,
    /// The kind of change that one step takes back as a whole.
    burst: Cell<Option<Step>>,
    count: Cell<u64>,
    /// Since when there are changes that nobody was told to save.
    unsaved: Cell<Option<Instant>>,
    copied: RefCell<Option<(String, RichText)>>,
    pictures: RefCell<Option<Rc<Pictures>>>,
    paste_files: RefCell<Option<PasteFiles>>,
    changed: Signal<()>,
    paused: Signal<()>,
    moved: Signal<()>,
}

impl Editor {
    /// `styled` allows formatting; without it there is only text with mentions.
    pub(crate) fn new(data: &LiveData, label: &str, id: &str, styled: bool) -> Self {
        let view = RichView::new();
        view.set_widget_name(id);
        view.add_css_class("detail-text");
        describe::set_label(&view, label);
        let this = Self(Rc::new_cyclic(|this| Inner {
            this: this.clone(),
            preedit: Preedit::of(&view),
            view,
            data: data.clone(),
            styled,
            tags: RefCell::default(),
            filling: Cell::new(false),
            next: RefCell::default(),
            typing: Cell::new(false),
            inserting: Cell::new(None),
            touched: Cell::new(None),
            undo: RefCell::default(),
            redo: RefCell::default(),
            burst: Cell::new(None),
            count: Cell::new(0),
            unsaved: Cell::new(None),
            copied: RefCell::default(),
            pictures: RefCell::default(),
            paste_files: RefCell::default(),
            changed: Signal::new(),
            paused: Signal::new(),
            moved: Signal::new(),
        }));
        this.0.view.change_lines(|lines| lines.push(Line::default()));
        // Only knows text; see `Inner::remember`.
        let weak = Rc::downgrade(&this.0);
        this.0.view.set_history(move |redo| {
            if let Some(this) = weak.upgrade() {
                this.step(redo);
            }
        });
        // First, so that it sees each change before something here changes more.
        this.0.connect_spelling();
        this.0.connect_buffer();
        this.0.connect_input();
        this.0.connect_clipboard();
        follow_cursor(this.0.view.upcast_ref());
        let weak = Rc::downgrade(&this.0);
        Palette::on_change(move || {
            if let Some(this) = weak.upgrade() {
                this.color_tags();
            }
        })
        .tie(&this.0.view);
        this
    }

    pub(crate) fn view(&self) -> &gtk::TextView {
        self.0.view.upcast_ref()
    }

    /// Whether an input method is in the middle of a word, so that the next key is for it.
    pub(crate) fn is_composing(&self) -> bool {
        self.0.preedit.is_active()
    }

    pub(crate) fn is_empty(&self) -> bool {
        all_text(&self.0.view.buffer()).trim().is_empty() && self.0.objects() == 0
    }

    pub(crate) fn length(&self) -> usize {
        usize::try_from(self.0.view.buffer().char_count()).unwrap_or_default()
    }

    pub(crate) fn document(&self) -> Document {
        let buffer = self.0.view.buffer();
        let (start, end) = buffer.bounds();
        self.0.read(&start, &end).to_document()
    }

    /// What was written, in Wrike's markup. Nothing but white space gives an empty text.
    pub(crate) fn markup(&self) -> String {
        if self.is_empty() { String::new() } else { self.document().to_html() }
    }

    /// Where the pictures in the text come from. Set it before the text.
    pub(crate) fn set_pictures(&self, pictures: &Rc<Pictures>) {
        self.0.pictures.replace(Some(pictures.clone()));
    }

    /// Starts with another text. It cannot be taken back with Ctrl+Z.
    pub(crate) fn set_markup(&self, markup: &str) {
        self.0.fill(&RichText::from(&Document::parse(markup)), 0);
        let buffer = self.0.view.buffer();
        buffer.place_cursor(&buffer.end_iter());
        self.0.undo.borrow_mut().clear();
        self.0.redo.borrow_mut().clear();
        self.0.burst.set(None);
        self.0.unsaved.set(None);
        self.0.changed.emit(&());
    }

    /// Something else is in the field now.
    pub(crate) fn on_change(&self, f: impl Fn() + 'static) -> Subscription {
        self.0.changed.connect(move |()| f())
    }

    /// The user stopped for a moment: time to save a draft.
    pub(crate) fn on_pause(&self, f: impl Fn() + 'static) -> Subscription {
        self.0.paused.connect(move |()| f())
    }

    /// Reports the last change now instead of at the next pause.
    pub(crate) fn flush(&self) {
        if self.0.unsaved.take().is_some() {
            self.0.paused.emit(&());
        }
    }

    /// The cursor is somewhere else, so other buttons are pressed in.
    pub(crate) fn on_move(&self, f: impl Fn() + 'static) -> Subscription {
        self.0.moved.connect(move |()| f())
    }

    pub(crate) fn on_paste_files(&self, f: impl Fn(&gdk::Clipboard) -> bool + 'static) {
        self.0.paste_files.replace(Some(Rc::new(f)));
    }

    pub(crate) fn style(&self) -> Style {
        self.0.current_style()
    }

    pub(crate) fn shape(&self) -> Option<Shape> {
        Shape::of(&self.0.view.line(self.0.cursor_line()))
    }

    pub(crate) fn toggle(&self, format: Format) {
        self.0.toggle(format);
    }

    pub(crate) fn set_shape(&self, shape: Shape) {
        self.0.set_shape(shape);
    }

    /// Opens the list of people at the cursor.
    pub(crate) fn mention(&self) {
        self.0.view.grab_focus();
        self.0.choose_mention(false);
    }

    /// The address of the link around the cursor or in the selection.
    pub(crate) fn link(&self) -> Option<String> {
        self.0.link_range().and_then(|(_, _, link)| link).map(|link| link.href().to_owned())
    }

    /// Links the selection, the link around the cursor, or new text. An empty address takes the
    /// link away. The error is for the user.
    pub(crate) fn set_link(&self, address: &str) -> Result<(), String> {
        self.0.set_link(address)
    }
}

fn before(at: &gtk::TextIter) -> Option<char> {
    let mut before = *at;
    before.backward_char().then(|| before.char())
}

fn after(at: &gtk::TextIter) -> Option<char> {
    (!at.ends_line()).then(|| at.char())
}

impl Inner {
    fn buffer(&self) -> gtk::TextBuffer {
        self.view.buffer()
    }

    fn cursor(&self) -> gtk::TextIter {
        self.buffer().iter_at_mark(&self.buffer().get_insert())
    }

    fn cursor_line(&self) -> usize {
        usize::try_from(self.cursor().line()).unwrap_or_default()
    }

    fn tell(&self) {
        let since = self.unsaved.get().unwrap_or_else(Instant::now);
        self.unsaved.set(Some(since));
        self.changed.emit(&());
        self.moved.emit(&());
        if since.elapsed() > LONGEST && self.unsaved.take().is_some() {
            self.paused.emit(&());
        }
        let count = self.count.get() + 1;
        self.count.set(count);
        let weak = self.this.clone();
        glib::timeout_add_local_once(PAUSE, move || {
            if let Some(this) = weak.upgrade()
                && this.count.get() == count
            {
                this.burst.set(None);
                if this.unsaved.take().is_some() {
                    this.paused.emit(&());
                }
            }
        });
    }
}

/// A growing text field inside a scrolled pane does not scroll by itself. This keeps the cursor
/// on screen.
pub(crate) fn follow_cursor(view: &gtk::TextView) {
    let weak = view.downgrade();
    view.buffer().connect_cursor_position_notify(move |_| {
        if let Some(view) = weak.upgrade() {
            show_cursor(&view);
        }
    });
}

/// Scrolls the pane to the cursor, if the user is typing in this field.
pub(crate) fn show_cursor(view: &gtk::TextView) {
    if !view.has_focus() {
        return;
    }
    // Sizes change between this frame and the next one.
    let first = Cell::new(true);
    view.add_tick_callback(move |view, _| {
        if first.take() {
            return glib::ControlFlow::Continue;
        }
        scroll_to_cursor(view);
        glib::ControlFlow::Break
    });
}

fn scroll_to_cursor(view: &gtk::TextView) {
    let Some(scroller) =
        view.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>()
    else {
        return;
    };
    let at = view.iter_location(&view.buffer().iter_at_mark(&view.buffer().get_insert()));
    let (_, y) = view.buffer_to_window_coords(gtk::TextWindowType::Widget, at.x(), at.y());
    let place = gtk::graphene::Point::new(0.0, y as f32);
    let Some(place) = view.compute_point(&scroller, &place) else { return };
    let adjustment = scroller.vadjustment();
    let (top, height) = (f64::from(place.y()), f64::from(at.height()));
    let missing = top + height + 12.0 - adjustment.page_size();
    if missing > 0.0 {
        adjustment.set_value(adjustment.value() + missing);
    } else if top < 4.0 {
        adjustment.set_value(adjustment.value() + top - 4.0);
    }
}
