//! The pictures in a description. They are files of the task, and come like those.
//!
//! The rules are in `docs/adr/2026-12-23-pictures-are-files-of-the-task.md`.

mod fitted;
mod retry;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::time::Instant;

use adw::prelude::*;
use gtk::{gio, glib, pango};
use markup::Image;
use model::{AttachmentId, BackendError, SyncPhase, TaskDetail, TaskId};
use ui_kit::{FilesToShow, Picture, Subscription, describe, file_trouble, read_picture};

use self::fitted::Fitted;
use self::retry::Retry;
use crate::cx::Cx;

/// A larger file is only fetched when the user opens it. Until then there is a small picture of it.
const LARGEST: u64 = 2_000_000;
/// More pixels than this in a row have no space in the pane, also on a fine screen.
const WIDEST: i32 = 1600;
/// A picture of a whole web page would push the rest of the task away. A click shows all of it.
const TALLEST: i32 = 600;
const TALLEST_IN_EDITOR: i32 = 240;
/// Pictures that are fetched and read at the same time. Wrike does not like more, and a large one
/// takes a lot of memory while it is read.
const AT_ONCE: usize = 2;

/// What a picture is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Use {
    /// A click opens it.
    Read,
    /// It does nothing, for a place that is about to go.
    Look,
    /// It does nothing, and has a fixed size, not wider than this. The place gives every child the
    /// least it asks for.
    Edit(i32),
}

/// The pictures of one task. Each is read once, however often the description is laid out again.
pub(crate) struct Pictures {
    this: Weak<Self>,
    cx: Rc<Cx>,
    task: TaskId,
    /// By their addresses.
    read: RefCell<HashMap<String, (AttachmentId, Picture)>>,
    /// Where one is missing. Those whose widget is gone are left out later.
    places: RefCell<Vec<Place>>,
    /// The files of the task when the backend was asked last.
    files: RefCell<Vec<AttachmentId>>,
    /// Asks once for all places that come at the same time.
    is_asking: Cell<bool>,
    /// Something came up while it was asking.
    is_outdated: Cell<bool>,
    /// The next news from the sync after some time tries again.
    retry: Retry,
    /// Those that are next, when a job ends.
    queue: RefCell<VecDeque<(String, AttachmentId)>>,
    /// What gets the pictures now, by their addresses, and under no address what asks for the files.
    jobs: RefCell<HashMap<String, glib::JoinHandle<()>>>,
    sync: RefCell<Option<Subscription>>,
}

struct Place {
    root: glib::WeakRef<adw::Bin>,
    image: Image,
    used: Use,
}

impl Drop for Pictures {
    fn drop(&mut self) {
        for job in self.jobs.take().into_values() {
            job.abort();
        }
    }
}

impl Pictures {
    pub(crate) fn new(cx: &Rc<Cx>, task: TaskId) -> Rc<Self> {
        let this = Rc::new_cyclic(|this: &Weak<Self>| Self {
            this: this.clone(),
            cx: cx.clone(),
            task,
            read: RefCell::default(),
            places: RefCell::default(),
            files: RefCell::default(),
            is_asking: Cell::default(),
            is_outdated: Cell::default(),
            retry: Retry::new(is_connected(cx)),
            queue: RefCell::default(),
            jobs: RefCell::default(),
            sync: RefCell::default(),
        });
        let weak = this.this.clone();
        let sync = cx.data().on_sync(move || {
            let Some(this) = weak.upgrade() else { return };
            let is_time = this.retry.is_time(is_connected(&this.cx), Instant::now());
            if is_time && !this.places.borrow().is_empty() {
                this.ask();
            }
        });
        this.sync.replace(Some(sync));
        this
    }

    pub(crate) fn task(&self) -> TaskId {
        self.task
    }

    /// The task was read again. A picture can be among its files only now.
    pub(crate) fn update(&self, detail: &TaskDetail) {
        let files: Vec<_> = detail.attachments.iter().map(|file| file.id).collect();
        if self.files.replace(files.clone()) != files && !self.places.borrow().is_empty() {
            self.ask();
        }
    }

    fn fail(&self, address: &str, error: &BackendError) {
        self.retry.failed(Instant::now());
        self.explain(address, &why(error));
    }

    /// The place of a picture: the picture itself, or a mark until it is there.
    pub(crate) fn widget(&self, image: &Image, used: Use) -> gtk::Widget {
        let root = adw::Bin::builder().halign(gtk::Align::Start).build();
        let place = Place { root: root.downgrade(), image: image.clone(), used };
        if !self.fill(&place) {
            root.set_child(Some(&mark(image, "This picture is not here yet")));
            self.places.borrow_mut().push(place);
            self.ask();
        }
        root.upcast()
    }

    /// Asks which files the missing pictures are, and gets those.
    fn ask(&self) {
        if self.is_asking.replace(true) {
            self.is_outdated.set(true);
            return;
        }
        let weak = self.this.clone();
        let backend = self.cx.backend().clone();
        let task = self.task;
        // Later, when the whole description is laid out.
        let job = glib::spawn_future_local(async move {
            let Some(this) = weak.upgrade() else { return };
            this.is_outdated.set(false);
            this.retry.begin();
            let addresses = this.missing();
            drop(this);
            let found = backend.pictures(task, addresses.clone()).await;
            let Some(this) = weak.upgrade() else { return };
            this.is_asking.set(false);
            match found {
                Ok(files) => {
                    for (address, file) in addresses.into_iter().zip(files) {
                        match file {
                            Ok(file) => this.want(address, file),
                            Err(BackendError::NotFound) => this.explain(&address, NOT_A_FILE),
                            Err(error) => this.fail(&address, &error),
                        }
                    }
                }
                Err(error) => {
                    addresses.iter().for_each(|address| this.fail(address, &error));
                }
            }
            if this.is_outdated.get() {
                this.ask();
            }
        });
        self.jobs.borrow_mut().insert(String::new(), job);
    }

    /// The addresses of pictures that are missing on screen.
    fn missing(&self) -> Vec<String> {
        let mut places = self.places.borrow_mut();
        places.retain(|place| place.root.upgrade().is_some());
        let addresses: BTreeSet<_> = places.iter().map(|place| place.image.src.clone()).collect();
        addresses.into_iter().collect()
    }

    fn want(&self, address: String, file: AttachmentId) {
        let is_coming = self.read.borrow().contains_key(&address)
            || self.jobs.borrow().contains_key(&address)
            || self.queue.borrow().iter().any(|(waiting, _)| *waiting == address);
        if !is_coming {
            self.queue.borrow_mut().push_back((address, file));
            self.go_on();
        }
    }

    /// Gets the next ones, if there are any and not too many are on their way.
    fn go_on(&self) {
        while self.jobs.borrow().keys().filter(|address| !address.is_empty()).count() < AT_ONCE {
            let Some((address, file)) = self.queue.borrow_mut().pop_front() else { return };
            self.get(address, file);
        }
    }

    fn get(&self, address: String, file: AttachmentId) {
        let key = address.clone();
        let weak = self.this.clone();
        let backend = self.cx.backend().clone();
        let is_large = self.cx.detail().is_some_and(|detail| {
            let size = detail.attachments.iter().find(|a| a.id == file).and_then(|a| a.size);
            size.is_some_and(|size| size > LARGEST)
        });
        let job = glib::spawn_future_local(async move {
            let path = match is_large {
                true => backend.attachment_preview(file).await,
                false => backend.attachment_file(file).await,
            };
            let read = match path {
                Ok(path) => {
                    Ok(gio::spawn_blocking(move || read_picture(&path, Some(WIDEST))).await)
                }
                Err(error) => Err(error),
            };
            let Some(this) = weak.upgrade() else { return };
            this.jobs.borrow_mut().remove(&address);
            match read {
                Ok(Ok(Ok(picture))) => this.show(address, file, picture),
                Ok(Ok(Err(trouble))) => this.explain(&address, &trouble.text()),
                // The decoder gave up in the middle.
                Ok(Err(_)) => this.explain(&address, "This picture is damaged."),
                Err(BackendError::NotFound) if is_large => this.explain(&address, TOO_LARGE),
                Err(BackendError::NotFound) => {
                    this.explain(&address, &why(&BackendError::NotFound));
                }
                Err(error) => this.fail(&address, &error),
            }
            this.go_on();
        });
        self.jobs.borrow_mut().insert(key, job);
    }

    fn show(&self, address: String, file: AttachmentId, picture: Picture) {
        self.retry.succeeded();
        self.read.borrow_mut().insert(address, (file, picture));
        let places = self.places.take();
        let missing = places.into_iter().filter(|place| !self.fill(place)).collect::<Vec<_>>();
        self.places.borrow_mut().extend(missing);
    }

    /// Says in the places of a picture why it is not there.
    fn explain(&self, address: &str, why: &str) {
        for place in self.places.borrow().iter().filter(|place| place.image.src == address) {
            if let Some(root) = place.root.upgrade() {
                root.set_child(Some(&mark(&place.image, why)));
            }
        }
    }

    /// Puts the picture in its place, if it was read.
    fn fill(&self, place: &Place) -> bool {
        let Some(root) = place.root.upgrade() else { return true };
        let read = self.read.borrow();
        let Some((file, picture)) = read.get(&place.image.src) else { return false };
        let width = place.image.attrs.get("width").and_then(|width| width.trim().parse().ok());
        let is_edited = matches!(place.used, Use::Edit(_));
        let tallest = if is_edited { TALLEST_IN_EDITOR } else { TALLEST };
        let fitted = Fitted::new(picture, width, tallest);
        let name = self.name(&place.image, *file);
        if let Use::Edit(widest) = place.used {
            fitted.set_widest(widest);
        }
        if place.used != Use::Read {
            describe::set_label(&fitted, &name);
            root.set_child(Some(&fitted));
            return true;
        }
        let button =
            gtk::Button::builder().child(&fitted).css_classes(["flat", "detail-in-text"]).build();
        button.set_widget_name("detail-picture");
        describe::set_label(&button, &format!("Open {name}"));
        let (weak, file) = (self.this.clone(), *file);
        button.connect_clicked(move |button| {
            if let Some(this) = weak.upgrade() {
                this.open(file, button);
            }
        });
        root.set_child(Some(&button));
        true
    }

    /// What the text calls it, or the name of the file.
    fn name(&self, image: &Image, file: AttachmentId) -> String {
        if !image.alt().is_empty() {
            return image.alt().to_owned();
        }
        let detail = self.cx.detail();
        let mut files = detail.iter().flat_map(|detail| &detail.attachments);
        files.find(|a| a.id == file).map_or_else(|| "Picture".to_owned(), |a| a.name.clone())
    }

    /// Shows it over the window, with the other files of the task beside it.
    fn open(&self, file: AttachmentId, button: &gtk::Button) {
        let Some(detail) = self.cx.detail().filter(|detail| detail.task.id == self.task) else {
            return;
        };
        let button = button.downgrade();
        self.cx.view.navigate.show_files(FilesToShow {
            task: self.task,
            files: detail.attachments.clone(),
            first: file,
            closed: Rc::new(move |_| {
                if let Some(button) = button.upgrade() {
                    button.grab_focus();
                }
            }),
        });
    }
}

fn is_connected(cx: &Cx) -> bool {
    matches!(cx.data().sync().phase, SyncPhase::Idle | SyncPhase::Syncing { .. })
}

const TOO_LARGE: &str = "This picture is large. Open it in the list of attachments.";

const NOT_A_FILE: &str =
    "This picture is not a file of the task. Open the task in Wrike to see it.";

fn why(error: &BackendError) -> String {
    let (title, text) = file_trouble(error);
    format!("{title}. {text}")
}

/// What is in the place of a picture that is not there. Its address can point anywhere, and asking
/// for it would tell its owner who reads the task.
pub(crate) fn mark(image: &Image, why: &str) -> gtk::Widget {
    let name = if image.alt().is_empty() { "Picture" } else { image.alt() };
    let line = gtk::Box::builder().spacing(6).css_classes(["detail-picture"]).build();
    line.append(&gtk::Image::from_icon_name("image-x-generic-symbolic"));
    line.append(&gtk::Label::builder().label(name).ellipsize(pango::EllipsizeMode::End).build());
    line.set_halign(gtk::Align::Start);
    line.set_tooltip_text(Some(why));
    line.upcast()
}
