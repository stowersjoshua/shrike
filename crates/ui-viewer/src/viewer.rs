//! Goes through the files, and gets and shows one at a time.

mod keys;

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib, pango};
use model::{Attachment, DownloadProgress, SyncState, TaskId};
use ui_kit::{
    Command, FileKind, FilesToShow, LiveData, Signal, Subscription, Toasts, ask_where_to_save,
    describe, download, file_kind, file_trouble, format, icon_button, is_shown_inside,
    open_outside, patiently, save_copy,
};

use self::keys::shortcuts;
use crate::canvas::{Canvas, percent};
use crate::pages::{self, Page, Progress};
use crate::read::{self, NotShown, Picture};

/// Lines are not longer than this, in units that grow with the text size, because the eye loses
/// its place in longer ones. Tables and logs still have space for about 120 characters.
const TEXT_WIDTH: i32 = 1000;

/// A layer for the whole window that shows files. Clones refer to the same one.
#[derive(Clone)]
pub struct Viewer {
    inner: Rc<Inner>,
}

impl std::fmt::Debug for Viewer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Viewer").field("is_open", &self.is_open()).finish_non_exhaustive()
    }
}

enum Content {
    Picture(Picture),
    Text(String),
}

/// What to do with a file apart from showing it.
enum Act {
    Open,
    Save(gio::File),
}

/// What is in the middle now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Empty,
    /// It says how far a download is.
    Waiting,
    /// Why the file is not here.
    Missing,
    /// The file, or a page about it.
    Done,
}

struct Inner {
    data: LiveData,
    root: adw::ToolbarView,
    name: gtk::Label,
    about: gtk::Label,
    save: gtk::Button,
    open: gtk::Button,
    bar: gtk::CenterBox,
    walk: gtk::Box,
    back: gtk::Button,
    next: gtk::Button,
    position: gtk::Label,
    zoom: gtk::Box,
    scale: gtk::Button,
    /// Holds the file or a page. It has the focus while there is neither.
    place: adw::Bin,
    canvas: Canvas,
    picture: gtk::ScrolledWindow,
    toasts: Toasts,
    files: RefCell<Option<FilesToShow>>,
    at: Cell<usize>,
    stage: Cell<Stage>,
    /// Getting and reading the file. Ending it gives the download up.
    job: RefCell<Option<glib::JoinHandle<()>>>,
    progress: RefCell<Option<Progress>>,
    toggled: Signal<bool>,
    commands: OnceCell<Vec<Command>>,
}

impl Viewer {
    pub fn new(data: &LiveData) -> Self {
        crate::style();
        let inner = Inner::new(data);
        inner.connect();
        Self { inner }
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.inner.root.upcast_ref()
    }

    pub fn is_open(&self) -> bool {
        self.inner.files.borrow().is_some()
    }

    /// Covers the window with the first of these files.
    pub fn show(&self, files: FilesToShow) {
        let at = files.files.iter().position(|file| file.id == files.first);
        let Some(at) = at else { return };
        self.inner.files.replace(Some(files));
        self.inner.at.set(at);
        self.inner.root.set_visible(true);
        // From below, so that nothing there keeps the focus.
        self.inner.place.set_child(gtk::Widget::NONE);
        self.inner.place.grab_focus();
        self.inner.load();
        self.inner.toggled.emit(&true);
    }

    /// Uncovers the window, and gives a download up.
    pub fn close(&self) {
        self.inner.close();
    }

    /// It covers the window now, or no longer does.
    pub fn on_toggle(&self, f: impl Fn(bool) + 'static) -> Subscription {
        self.inner.toggled.connect(move |is_open| f(*is_open))
    }

    /// For the shortcuts window. The keys already work.
    pub fn commands(&self) -> Vec<Command> {
        self.inner.commands.get().cloned().unwrap_or_default()
    }
}

impl Inner {
    fn new(data: &LiveData) -> Rc<Self> {
        let label = |class: &str| {
            gtk::Label::builder()
                .ellipsize(pango::EllipsizeMode::Middle)
                .css_classes([class])
                .build()
        };
        let (name, about) = (label("viewer-name"), label("dimmed"));
        name.set_widget_name("viewer-name");
        about.set_widget_name("viewer-about");
        about.add_css_class("caption");
        let title = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::Center)
            .build();
        title.append(&name);
        title.append(&about);
        let button = |icon: &str, label: &str, name: &str| {
            let button = icon_button(icon, label);
            button.set_widget_name(name);
            button
        };
        let close = button("window-close-symbolic", "Close the file", "viewer-close");
        let save = button("document-save-symbolic", "Save as…", "viewer-save");
        let open =
            button("adw-external-link-symbolic", "Open with another application", "viewer-open");
        // In the corner, people expect to close the picture and not the whole application.
        let header = adw::HeaderBar::builder()
            .title_widget(&title)
            .show_start_title_buttons(false)
            .show_end_title_buttons(false)
            .build();
        header.add_css_class("main");
        [&close, &open, &save].into_iter().for_each(|button| header.pack_end(button));

        let back = button("go-previous-symbolic", "Previous file", "viewer-back");
        let next = button("go-next-symbolic", "Next file", "viewer-next");
        let position = gtk::Label::builder().css_classes(["viewer-position", "numeric"]).build();
        position.set_widget_name("viewer-position");
        let walk = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        walk.append(&back);
        walk.append(&position);
        walk.append(&next);
        let zoom = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let smaller = button("zoom-out-symbolic", "Smaller", "viewer-smaller");
        let larger = button("zoom-in-symbolic", "Larger", "viewer-larger");
        let scale = gtk::Button::builder().css_classes(["flat", "numeric", "viewer-scale"]).build();
        scale.set_widget_name("viewer-scale");
        scale.set_tooltip_text(Some("Switch between all of it and its real size"));
        zoom.append(&smaller);
        zoom.append(&scale);
        zoom.append(&larger);
        let bar = gtk::CenterBox::builder().css_classes(["viewer-bar"]).build();
        bar.set_center_widget(Some(&walk));
        bar.set_end_widget(Some(&zoom));

        let place =
            adw::Bin::builder().focusable(true).vexpand(true).css_classes(["viewer-place"]).build();
        place.set_widget_name("viewer-place");
        let overlay = adw::ToastOverlay::new();
        overlay.set_child(Some(&place));
        let root = adw::ToolbarView::builder()
            .content(&overlay)
            .css_classes(["viewer"])
            .visible(false)
            .build();
        root.set_widget_name("viewer");
        root.add_top_bar(&header);
        root.add_bottom_bar(&bar);
        let canvas = Canvas::new();
        let picture = gtk::ScrolledWindow::builder().child(&canvas).build();
        let this = Rc::new(Self {
            data: data.clone(),
            root,
            name,
            about,
            save,
            open,
            bar,
            walk,
            back,
            next,
            position,
            zoom,
            scale,
            place,
            canvas,
            picture,
            toasts: Toasts::new(&overlay),
            files: RefCell::default(),
            at: Cell::new(0),
            stage: Cell::default(),
            job: RefCell::default(),
            progress: RefCell::default(),
            toggled: Signal::new(),
            commands: OnceCell::new(),
        });
        for (button, run) in [
            (&close, Self::close as fn(&Self)),
            (&smaller, |s| s.canvas.zoom_out()),
            (&larger, |s| s.canvas.zoom_in()),
            (&this.scale, |s| s.canvas.toggle_zoom(None)),
        ] {
            button.connect_clicked(this.call(move |s| run(s)));
        }
        this.back.connect_clicked(this.call(|s| s.step(-1)));
        this.next.connect_clicked(this.call(|s| s.step(1)));
        this.open.connect_clicked(this.call(|s| s.act(Act::Open)));
        this.save.connect_clicked(this.call(|s| s.save_as()));
        this
    }

    /// A callback for a button that does nothing after the window is gone.
    fn call(self: &Rc<Self>, f: impl Fn(&Rc<Self>) + 'static) -> impl Fn(&gtk::Button) + 'static {
        let weak = Rc::downgrade(self);
        move |_| {
            if let Some(this) = weak.upgrade() {
                f(&this);
            }
        }
    }

    fn connect(self: &Rc<Self>) {
        let commands = self.commands();
        self.root.add_controller(shortcuts(&commands));
        // Set only here, so there is no older value it could collide with.
        let _first = self.commands.set(commands);

        let weak = Rc::downgrade(self);
        self.canvas
            .on_zoom(move || {
                if let Some(this) = weak.upgrade() {
                    let scale = percent(this.canvas.scale());
                    this.scale.set_label(&scale);
                    describe::set_label(
                        &this.scale,
                        &format!("{scale}, change to fit or real size"),
                    );
                }
            })
            .tie(&self.root);
        let weak = Rc::downgrade(self);
        self.data
            .on_any_task(move |ids| {
                if let Some(this) = weak.upgrade()
                    && let Some(task) = this.files.borrow().as_ref().map(|files| files.task)
                    && (ids.is_empty() || ids.contains(&task))
                {
                    this.renew(task);
                }
            })
            .tie(&self.root);
        let weak = Rc::downgrade(self);
        self.root.connect_destroy(move |_| {
            if let Some(this) = weak.upgrade() {
                this.stop();
            }
        });
    }

    fn shows_picture(&self) -> bool {
        self.place.child().as_ref() == Some(self.picture.upcast_ref())
    }

    fn file(&self) -> Option<Attachment> {
        self.files.borrow().as_ref()?.files.get(self.at.get()).cloned()
    }

    fn window(&self) -> Option<gtk::Window> {
        self.root.root().and_downcast()
    }

    fn close(&self) {
        let Some(files) = self.files.take() else { return };
        self.stop();
        let last = files.files.get(self.at.get()).map_or(files.first, |file| file.id);
        // The window first, because only what can be seen takes the focus.
        self.toggled.emit(&false);
        (files.closed)(last);
        self.root.set_visible(false);
        self.place.set_child(gtk::Widget::NONE);
        self.canvas.show(None);
        let is_lost = |window: &gtk::Window| {
            let focus = GtkWindowExt::focus(window);
            focus.is_none_or(|focus| focus.is_ancestor(&self.root) || !focus.is_mapped())
        };
        if self.window().is_some_and(|window| is_lost(&window)) {
            // The file has no row any more. Views and tests without the application have no such
            // action, and nothing to go to.
            self.root.activate_action("win.focus-view", None).unwrap_or_default();
        }
    }

    fn step(self: &Rc<Self>, by: isize) {
        let count = self.files.borrow().as_ref().map_or(0, |files| files.files.len());
        if let Some(to) = self.at.get().checked_add_signed(by).filter(|to| *to < count) {
            self.at.set(to);
            self.load();
        }
    }

    /// Takes over files that were added or removed meanwhile. The one on screen stays.
    fn renew(self: &Rc<Self>, task: TaskId) {
        let reply = self.data.backend().detail(task);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let (Ok(detail), Some(this)) = (reply.await, weak.upgrade()) else { return };
            let Some(shown) = this.file() else { return };
            let is_known = |id| {
                let files = this.files.borrow();
                files.as_ref().is_some_and(|files| files.files.iter().any(|file| file.id == id))
            };
            let mut new = detail.attachments;
            let place = new.iter().position(|file| file.id == shown.id).or_else(|| {
                // An upload is over, and Wrike gave the file an id.
                new.iter().position(|file| file.name == shown.name && !is_known(file.id))
            });
            let at = place.unwrap_or_else(|| {
                let at = this.at.get().min(new.len());
                new.insert(at, shown);
                at
            });
            if let Some(files) = this.files.borrow_mut().as_mut().filter(|f| f.task == task) {
                files.files = new;
                this.at.set(at);
            } else {
                return;
            }
            this.show_position();
        });
    }

    fn stop(&self) {
        if let Some(job) = self.job.take() {
            job.abort();
        }
        self.progress.take();
    }

    /// Gets the file and shows it, or the page about it.
    fn load(self: &Rc<Self>) {
        self.stop();
        let Some(file) = self.file() else { return };
        self.name.set_text(&file.name);
        self.name.set_tooltip_text(Some(&file.name));
        self.set_about(&file, None);
        self.save.set_visible(file.sync == SyncState::Synced);
        self.show_position();
        let kind = file_kind(&file);
        let inside = is_shown_inside(&file);
        self.open.set_visible(inside);
        ui_kit::announce(&self.root, &format!("{}, {}", file.name, self.position.text()));
        if !inside {
            let why = (kind == FileKind::Text).then(|| NotShown::TooMuchText.text());
            return self.put_elsewhere(&file, why.as_deref());
        }
        self.put(gtk::Widget::NONE, self.place.upcast_ref(), Stage::Empty);
        let this = self.clone();
        self.job.replace(Some(glib::spawn_future_local(async move {
            let Some(path) = this.get(&file).await else { return };
            let work = gio::spawn_blocking(move || match kind {
                FileKind::Picture => read::picture(&path).map(Content::Picture),
                _ => read::text(&path).map(Content::Text),
            });
            let slow = || {
                this.put(Some(&pages::reading()), this.place.upcast_ref(), Stage::Waiting);
            };
            // A decoder that gives up in the middle is no reason to end the application.
            let content = patiently(work, slow).await.unwrap_or(Err(NotShown::Damaged));
            this.progress.take();
            match content {
                Ok(Content::Picture(picture)) => this.put_picture(&file, picture),
                Ok(Content::Text(text)) => this.put_text(&file, text),
                Err(why) => {
                    this.open.set_visible(false);
                    this.put_elsewhere(&file, Some(&why.text()));
                }
            }
        })));
    }

    /// The local copy. Says how far the download is if it takes a while, and what went wrong.
    async fn get(self: &Rc<Self>, file: &Attachment) -> Option<std::path::PathBuf> {
        let show = |progress| self.show_progress(file, progress);
        match download(self.data.backend(), file.id, show).await {
            Ok(path) => Some(path),
            Err(error) => {
                let (title, text) = file_trouble(&error);
                let page = pages::trouble(title, &text);
                let is_inside = is_shown_inside(file);
                page.button.connect_clicked(self.call(move |s| match is_inside {
                    true => s.load(),
                    // The button before this one said "Open".
                    false => s.act(Act::Open),
                }));
                self.progress.take();
                self.put_page(&page, Stage::Missing);
                ui_kit::announce(&self.root, &format!("{title}. {text}"));
                None
            }
        }
    }

    fn show_progress(self: &Rc<Self>, file: &Attachment, now: Option<DownloadProgress>) {
        if let Some(progress) = self.progress.borrow().as_ref() {
            return progress.set(now);
        }
        let progress = Progress::new(file);
        progress.set(now);
        progress.cancel.connect_clicked(self.call(|s| s.cancel()));
        self.put(Some(&progress.root), progress.cancel.upcast_ref(), Stage::Waiting);
        self.progress.replace(Some(progress));
    }

    fn cancel(self: &Rc<Self>) {
        self.stop();
        let Some(file) = self.file() else { return };
        if !is_shown_inside(&file) {
            return self.load();
        }
        let page = pages::canceled(&file);
        page.button.connect_clicked(self.call(|s| s.load()));
        self.put_page(&page, Stage::Missing);
    }

    fn put_picture(&self, file: &Attachment, picture: Picture) {
        describe::set_label(&self.canvas, &file.name);
        self.canvas.show(Some(picture));
        if let Some((width, height)) = self.canvas.pixels() {
            self.set_about(file, Some(&format!("{width} × {height}")));
        }
        self.put(Some(self.picture.upcast_ref()), self.canvas.upcast_ref(), Stage::Done);
    }

    fn put_text(&self, file: &Attachment, text: String) {
        let view = gtk::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .wrap_mode(gtk::WrapMode::WordChar)
            .css_classes(["viewer-text", "monospace"])
            .build();
        view.set_widget_name("viewer-text");
        describe::set_label(&view, &file.name);
        // Only now that it has its width: before that, GTK would wrap every line to nearly nothing,
        // which takes seconds for a table with long lines.
        view.add_tick_callback(move |view, _| {
            if view.width() == 0 {
                return glib::ControlFlow::Continue;
            }
            let buffer = view.buffer();
            buffer.set_text(&text);
            buffer.place_cursor(&buffer.start_iter());
            glib::ControlFlow::Break
        });
        let clamp = adw::ClampScrollable::builder()
            .child(&view)
            .maximum_size(TEXT_WIDTH)
            .tightening_threshold(TEXT_WIDTH)
            .unit(adw::LengthUnit::Sp)
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .child(&clamp)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        self.put(Some(scroller.upcast_ref()), view.upcast_ref(), Stage::Done);
    }

    fn put_elsewhere(self: &Rc<Self>, file: &Attachment, why: Option<&str>) {
        let page = pages::elsewhere(file, why);
        page.button.connect_clicked(self.call(|s| s.act(Act::Open)));
        self.put_page(&page, Stage::Done);
    }

    fn put_page(&self, page: &Page, stage: Stage) {
        self.put(Some(&page.root), page.button.upcast_ref(), stage);
    }

    /// Shows this in the middle. The focus goes to `focus`, unless it is on a button of the bars,
    /// where the user may press it again.
    fn put(&self, content: Option<&gtk::Widget>, focus: &gtk::Widget, stage: Stage) {
        let place: &gtk::Widget = self.place.upcast_ref();
        let now = self.root.root().and_then(|root| root.focus());
        let is_in_bars = now.is_some_and(|now| {
            now.is_ancestor(&self.root) && now != *place && !now.is_ancestor(place)
        });
        self.stage.set(stage);
        self.place.set_child(content);
        self.show_bar();
        if !is_in_bars {
            focus.grab_focus();
        }
    }

    /// "240 kB", and with what is known only of an open file "480 × 300 · 240 kB".
    fn set_about(&self, file: &Attachment, more: Option<&str>) {
        let size = file.size.map(format::file_size);
        let about: Vec<_> = more.into_iter().chain(size.as_deref()).collect();
        self.about.set_text(&about.join(" · "));
        self.about.set_visible(!about.is_empty());
    }

    fn show_position(&self) {
        let (at, count) =
            (self.at.get(), self.files.borrow().as_ref().map_or(0, |files| files.files.len()));
        self.position.set_text(&format!("{} of {count}", at + 1));
        self.walk.set_visible(count > 1);
        self.show_bar();
        for (button, is_possible) in [(&self.back, at > 0), (&self.next, at + 1 < count)] {
            // A button that is switched off would lose the focus to nobody.
            if !is_possible && button.has_focus() {
                self.place.grab_focus();
            }
            button.set_sensitive(is_possible);
        }
    }

    /// Without another file and without a picture, the bar would be empty.
    fn show_bar(&self) {
        self.zoom.set_visible(self.shows_picture());
        self.bar.set_visible(self.walk.get_visible() || self.zoom.get_visible());
    }

    fn save_as(self: &Rc<Self>) {
        let Some(file) = self.file().filter(|file| file.sync == SyncState::Synced) else { return };
        let this = self.clone();
        glib::spawn_future_local(async move {
            match ask_where_to_save(&file.name, this.window()).await {
                Ok(Some(target)) if this.file().is_some_and(|now| now.id == file.id) => {
                    this.act(Act::Save(target));
                }
                Ok(_) => {}
                Err(why) => this.toasts.error(&why),
            }
        });
    }

    /// Gets the file if it is no longer here, and hands it on.
    fn act(self: &Rc<Self>, act: Act) {
        let Some(file) = self.file() else { return };
        self.stop();
        let this = self.clone();
        self.job.replace(Some(glib::spawn_future_local(async move {
            let Some(path) = this.get(&file).await else { return };
            let is_shown = this.stage.get() == Stage::Done;
            let that = this.clone();
            // Not a part of this job: going on to the next file does not take it back.
            glib::spawn_future_local(async move {
                let done = match act {
                    Act::Open => open_outside(path, that.window()).await,
                    Act::Save(target) => save_copy(path, &target).await.map(|()| {
                        that.toasts.info(&format!("Saved {}", file.name));
                    }),
                };
                if let Err(why) = done {
                    that.toasts.error(&why);
                }
            });
            if !is_shown {
                this.load();
            }
        })));
    }
}
