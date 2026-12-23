//! Files on the task: open, save, and add them by choosing, dropping or pasting.
//!
//! Pictures and texts are shown over the window, by [`ui_kit::Navigate::show_files`]. The others go
//! to the program that the desktop has for them, once they are here.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use model::{
    Attachment, AttachmentId, BackendError, DownloadProgress, Edit, EditBatch, SyncState,
    TaskDetail, TaskId,
};
use ui_kit::{
    FileKind, FilesToShow, Saving, ask_where_to_save, describe, download, file_icon, file_kind,
    file_trouble, format, icon_button, is_given_up, is_shown_inside, open_outside, progress_text,
    save_copy, show_progress,
};

use crate::cx::Cx;
use crate::parts::{Section, Shown, Trouble, arrange, link_button, note};
use crate::properties::contact;

/// Kinds of pictures that a clipboard may hold, best first, and their file endings.
const PICTURES: [(&str, &str); 4] =
    [("image/png", "png"), ("image/jpeg", "jpg"), ("image/webp", "webp"), ("image/gif", "gif")];

/// As tall as the two lines of text beside it.
const PICTURE_SIZE: i32 = 34;

pub(crate) struct Attachments {
    cx: Rc<Cx>,
    section: Section,
    list: gtk::Box,
    empty: gtk::Label,
    trouble: Trouble,
    rows: RefCell<HashMap<AttachmentId, Row>>,
    /// They go on when another task is shown, because the user asked for these files.
    downloads: RefCell<HashMap<AttachmentId, Download>>,
}

struct Download {
    /// What to say about it, once it takes long enough to say anything.
    shown: Option<Option<DownloadProgress>>,
    /// Ending it gives the download up.
    job: glib::JoinHandle<()>,
}

/// What to do with a file that is here.
enum Act {
    Open,
    Save(gio::File),
}

struct Row {
    root: gtk::Box,
    /// What kind of file it is, or a small picture of it.
    icon: gtk::Image,
    has_picture: Rc<Cell<bool>>,
    about: gtk::Label,
    trouble: Trouble,
    open: gtk::Button,
    save: gtk::Button,
    /// How far a download is, and the way to give it up. Hidden while there is none.
    bar: gtk::ProgressBar,
    cancel: gtk::Button,
    shown: Shown<String>,
}

impl Row {
    /// What is known about the file, or how far it is while it is on its way.
    fn show(&self, about: &str, can_save: bool, download: Option<Option<DownloadProgress>>) {
        let text = download.map_or_else(|| about.to_owned(), progress_text);
        if self.shown.set(text.clone()) {
            self.about.set_text(&text);
            self.about.set_tooltip_text(Some(&text));
        }
        if let Some(progress) = download {
            show_progress(&self.bar, progress);
        }
        self.bar.set_visible(download.is_some());
        if download.is_none() && self.cancel.has_focus() {
            self.open.grab_focus();
        }
        self.cancel.set_visible(download.is_some());
        self.save.set_visible(can_save && download.is_none());
    }
}

impl Attachments {
    pub(crate) fn new(cx: &Rc<Cx>) -> Rc<Self> {
        let section = Section::new("Attachments", "detail-attachments");
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let empty = note("");
        let trouble = Trouble::new();
        section.body().append(&list);
        section.body().append(&empty);
        section.body().append(trouble.widget());
        let add = section.action("list-add-symbolic", "Attach files", "detail-attach");
        let this = Rc::new(Self {
            cx: cx.clone(),
            section,
            list,
            empty,
            trouble,
            rows: RefCell::default(),
            downloads: RefCell::default(),
        });
        let weak = Rc::downgrade(&this);
        add.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.choose();
            }
        });
        this
    }

    pub(crate) fn widget(&self) -> &gtk::Widget {
        self.section.widget()
    }

    pub(crate) fn problems(&self) -> &gtk::Box {
        self.section.problems()
    }

    pub(crate) fn update(self: &Rc<Self>, detail: &TaskDetail) {
        let catalog = self.cx.catalog();
        let now = self.cx.now();
        let mut wanted = Vec::new();
        for file in &detail.attachments {
            if !self.rows.borrow().contains_key(&file.id) {
                let row = self.row(file);
                self.rows.borrow_mut().insert(file.id, row);
            }
            let rows = self.rows.borrow();
            let Some(row) = rows.get(&file.id) else { continue };
            let author = file.author.map(|id| contact(&catalog, id).name);
            let mut about: Vec<String> = Vec::new();
            match file.sync {
                SyncState::Pending => about.push("Uploading…".to_owned()),
                SyncState::NeedsAttention => about.push("Not uploaded: see below".to_owned()),
                SyncState::Synced => {}
            }
            about.extend(file.size.map(format::file_size));
            if file.version > 1 {
                about.push(format!("version {}", file.version));
            }
            about.extend(author);
            about.push(format::ago(file.created, now));
            let about = about.join(" · ");
            let download = self.downloads.borrow().get(&file.id).and_then(|d| d.shown);
            row.show(&about, file.sync == SyncState::Synced, download);
            if file_kind(file) == FileKind::Picture && !row.has_picture.replace(true) {
                self.show_picture(file.id, row);
            }
            wanted.push(row.root.clone().upcast());
        }
        arrange(&self.list, &wanted);
        let known = |id: &AttachmentId| detail.attachments.iter().any(|file| file.id == *id);
        self.rows.borrow_mut().retain(|id, _| known(id));
        self.section.set_count(&match detail.attachments.len() {
            0 => String::new(),
            count => count.to_string(),
        });
        self.empty.set_visible(detail.attachments.is_empty() || !detail.complete);
        self.empty.set_text(match detail.complete {
            true => "Drop files here or paste a picture",
            false => crate::comments::not_loaded(&self.cx),
        });
    }

    fn row(self: &Rc<Self>, file: &Attachment) -> Row {
        let icon = gtk::Image::builder()
            .icon_name(file_icon(file))
            .valign(gtk::Align::Center)
            .css_classes(["dim-icon"])
            .build();
        let open = link_button(&file.name);
        open.set_tooltip_text(Some(&format!("Open {}", file.name)));
        // The end of a file name says what it is.
        if let Some(label) = open.child().and_downcast::<gtk::Label>() {
            label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        }
        let about = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["dimmed", "caption", "detail-file-about"])
            .build();
        let trouble = Trouble::new();
        let text =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).build();
        text.append(&open);
        text.append(&about);
        text.append(trouble.widget());
        let bar = gtk::ProgressBar::builder()
            .valign(gtk::Align::End)
            .can_target(false)
            .visible(false)
            .css_classes(["detail-download"])
            .build();
        describe::set_label(&bar, &format!("Download of {}", file.name));
        // Over the space below the text, so that the rows stay where they are.
        let text = gtk::Overlay::builder().child(&text).hexpand(true).build();
        text.add_overlay(&bar);
        let save = icon_button("document-save-symbolic", &format!("Save {} as…", file.name));
        let cancel =
            icon_button("process-stop-symbolic", &format!("Cancel the download of {}", file.name));
        cancel.set_visible(false);
        let root = gtk::Box::builder().spacing(6).css_classes(["detail-row", "file"]).build();
        root.append(&icon);
        root.append(&text);
        root.append(&save);
        root.append(&cancel);
        let id = file.id;
        let weak = Rc::downgrade(self);
        open.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.open(id);
            }
        });
        let weak = Rc::downgrade(self);
        let name = file.name.clone();
        save.connect_clicked(move |button| {
            let Some(this) = weak.upgrade() else { return };
            let window = button.root().and_downcast::<gtk::Window>();
            let name = name.clone();
            glib::spawn_future_local(async move {
                match ask_where_to_save(&name, window).await {
                    Ok(Some(target)) => this.get(id, Act::Save(target)),
                    Ok(None) => {}
                    Err(why) => this.say(id, Some(&why)),
                }
            });
        });
        let weak = Rc::downgrade(self);
        cancel.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.cancel(id);
            }
        });
        Row {
            root,
            icon,
            has_picture: Rc::default(),
            about,
            trouble,
            open,
            save,
            bar,
            cancel,
            shown: Shown::new(),
        }
    }

    /// Puts a small picture in place of the icon. Without one, or without a network, the icon stays
    /// and the next change tries again.
    fn show_picture(&self, id: AttachmentId, row: &Row) {
        let reply = self.cx.backend().attachment_preview(id);
        let (icon, has_picture) = (row.icon.downgrade(), row.has_picture.clone());
        glib::spawn_future_local(async move {
            let picture = match reply.await {
                // Decoding takes too long for the main thread.
                Ok(path) => gio::spawn_blocking(move || gdk::Texture::from_filename(path)).await,
                Err(error) => {
                    has_picture.set(error == BackendError::NotFound);
                    return;
                }
            };
            if let (Ok(Ok(picture)), Some(icon)) = (picture, icon.upgrade()) {
                icon.set_paintable(Some(&picture));
                icon.set_pixel_size(PICTURE_SIZE);
                icon.add_css_class("detail-picture");
                icon.remove_css_class("dim-icon");
            }
        });
    }

    /// Shows the file over the window, or gets it for another program.
    fn open(self: &Rc<Self>, id: AttachmentId) {
        let detail = self.cx.detail();
        let Some(detail) = detail else { return };
        let Some(file) = detail.attachments.iter().find(|file| file.id == id) else { return };
        if !is_shown_inside(file) {
            return self.get(id, Act::Open);
        }
        self.say(id, None);
        let weak = Rc::downgrade(self);
        self.cx.view.navigate.show_files(FilesToShow {
            task: detail.task.id,
            files: detail.attachments.clone(),
            first: id,
            closed: Rc::new(move |last| {
                let Some(this) = weak.upgrade() else { return };
                let rows = this.rows.borrow();
                let button = rows.get(&last).or(rows.get(&id)).map(|row| row.open.clone());
                drop(rows);
                if let Some(button) = button {
                    button.grab_focus();
                }
            }),
        });
    }

    /// Gets a file and does something with it. Asking twice does it once.
    fn get(self: &Rc<Self>, id: AttachmentId, act: Act) {
        if self.downloads.borrow().contains_key(&id) {
            return;
        }
        self.say(id, None);
        let this = self.clone();
        let job = glib::spawn_future_local(async move {
            let show = |progress| this.show_download(id, progress);
            let path = download(this.cx.backend(), id, show).await;
            // From here on there is nothing to give up.
            this.downloads.borrow_mut().remove(&id);
            this.refresh();
            let done = match (path, act) {
                (Ok(path), Act::Open) => {
                    let window = this.section.widget().root().and_downcast();
                    open_outside(path, window).await
                }
                (Ok(path), Act::Save(target)) => save_copy(path, &target).await,
                (Err(error), _) => {
                    let (title, text) = file_trouble(&error);
                    Err(format!("{title}. {text}"))
                }
            };
            this.say(id, done.err().as_deref());
        });
        self.downloads.borrow_mut().insert(id, Download { shown: None, job });
    }

    fn show_download(&self, id: AttachmentId, progress: Option<DownloadProgress>) {
        if let Some(download) = self.downloads.borrow_mut().get_mut(&id) {
            download.shown = Some(progress);
        }
        if let Some(row) = self.rows.borrow().get(&id) {
            row.show("", false, Some(progress));
        }
    }

    fn cancel(self: &Rc<Self>, id: AttachmentId) {
        let download = self.downloads.borrow_mut().remove(&id);
        if let Some(download) = download {
            download.job.abort();
        }
        self.refresh();
    }

    /// What went wrong with a file, below it.
    fn say(&self, id: AttachmentId, trouble: Option<&str>) {
        if let Some(row) = self.rows.borrow().get(&id) {
            row.trouble.set(trouble);
        }
    }

    fn refresh(self: &Rc<Self>) {
        if let Some(detail) = self.cx.detail() {
            self.update(&detail);
        }
    }

    /// Asks for files to attach.
    pub(crate) fn choose(self: &Rc<Self>) {
        let Some(task) = self.cx.task() else { return };
        let window = self.section.widget().root().and_downcast::<gtk::Window>();
        let this = self.clone();
        glib::spawn_future_local(async move {
            let dialog = gtk::FileDialog::builder().title("Attach files").build();
            match dialog.open_multiple_future(window.as_ref()).await {
                Ok(files) => {
                    let files: Vec<_> = files.iter::<gio::File>().flatten().collect();
                    this.add(task, &files);
                }
                Err(error) if is_given_up(&error) => {}
                Err(error) => this.trouble.set(Some(error.message())),
            }
        });
    }

    /// Attaches files by their paths; the backend reads and uploads them.
    pub(crate) fn add(&self, task: TaskId, files: &[gio::File]) {
        let paths: Vec<_> = files.iter().filter_map(gio::File::path).collect();
        self.trouble.set(
            (paths.len() < files.len())
                .then_some("Only files on this computer can be attached. Save them here first."),
        );
        self.attach(task, paths);
    }

    fn attach(&self, task: TaskId, paths: Vec<PathBuf>) {
        let done = match paths.as_slice() {
            [] => return,
            [path] => {
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                format!("Attached {name}")
            }
            paths => format!("Attached {} files", paths.len()),
        };
        let edits = paths.into_iter().map(|path| Edit::AddAttachment { task, path }).collect();
        self.cx.view.edits.submit(done.clone(), EditBatch { label: done, edits });
    }

    /// Takes files or a picture from the clipboard. `false` if there are none.
    pub(crate) fn paste(self: &Rc<Self>, clipboard: &gdk::Clipboard) -> bool {
        let Some(task) = self.cx.task() else { return false };
        let formats = clipboard.formats();
        if formats.contains_type(gdk::FileList::static_type()) {
            let (this, clipboard) = (self.clone(), clipboard.clone());
            glib::spawn_future_local(async move {
                let value = clipboard
                    .read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT)
                    .await;
                match value.map(|value| value.get::<gdk::FileList>()) {
                    Ok(Ok(files)) => this.add(task, &files.files()),
                    _ => this.trouble.set(Some("Could not read the files from the clipboard.")),
                }
            });
            return true;
        }
        // Text copied from an office program often comes with a picture of itself.
        let text = formats.contain_mime_type("text/plain")
            || formats.contain_mime_type("text/plain;charset=utf-8");
        let picture = PICTURES.iter().find(|(kind, _)| formats.contain_mime_type(kind));
        let Some((kind, ending)) = picture.filter(|_| !text) else { return false };
        let (this, clipboard) = (self.clone(), clipboard.clone());
        let saving = Saving::begin();
        glib::spawn_future_local(async move {
            match keep_picture(&this.cx, &clipboard, kind, ending).await {
                Ok(path) => {
                    this.trouble.set(None);
                    this.attach(task, vec![path]);
                }
                Err(error) => {
                    this.trouble.set(Some(&format!("Could not take the picture: {error}")));
                }
            }
            saving.done();
        });
        true
    }

    /// Lets files be dropped anywhere on `target`.
    pub(crate) fn accept_drops(self: &Rc<Self>, target: &impl IsA<gtk::Widget>) {
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        let weak = Rc::downgrade(self);
        drop.connect_drop(move |_, value, _, _| {
            let Some(this) = weak.upgrade() else { return false };
            match (this.cx.task(), value.get::<gdk::FileList>()) {
                (Some(task), Ok(files)) => {
                    this.add(task, &files.files());
                    true
                }
                _ => false,
            }
        });
        target.add_controller(drop);
    }
}

/// Hands a picture from the clipboard to the backend, which keeps it until it is uploaded.
async fn keep_picture(
    cx: &Cx,
    clipboard: &gdk::Clipboard,
    kind: &str,
    ending: &str,
) -> Result<PathBuf, String> {
    let read = async {
        let (from, _) = clipboard.read_future(&[kind], glib::Priority::DEFAULT).await?;
        let to = gio::MemoryOutputStream::new_resizable();
        let flags =
            gio::OutputStreamSpliceFlags::CLOSE_SOURCE | gio::OutputStreamSpliceFlags::CLOSE_TARGET;
        to.splice_future(&from, flags, glib::Priority::DEFAULT).await?;
        Ok(to.steal_as_bytes())
    };
    let bytes = read.await.map_err(|error: glib::Error| error.message().to_owned())?;
    let time = cx.data().clock().now().strftime("%Y-%m-%d %H.%M.%S").to_string();
    let name = format!("Picture {time}.{ending}");
    cx.backend().keep_file(name, bytes.to_vec()).await.map_err(|error| error.to_string())
}
