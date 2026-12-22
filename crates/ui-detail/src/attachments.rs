//! Files on the task: open, save, and add them by choosing, dropping or pasting.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use model::{
    Attachment, AttachmentId, BackendError, Edit, EditBatch, SyncState, TaskDetail, TaskId,
};
use ui_kit::{Saving, format, icon_button};

use crate::cx::Cx;
use crate::parts::{Section, Shown, Trouble, arrange, link_button, note};
use crate::properties::contact;
use crate::value::file_size;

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
    shown: Shown<String>,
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
            about.extend(file.size.map(file_size));
            if file.version > 1 {
                about.push(format!("version {}", file.version));
            }
            about.extend(author);
            about.push(format::ago(file.created, now));
            let about = about.join(" · ");
            if row.shown.set(about.clone()) {
                row.about.set_text(&about);
                row.about.set_tooltip_text(Some(&about));
            }
            row.save.set_visible(file.sync == SyncState::Synced);
            if is_picture(file) && !row.has_picture.replace(true) {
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
            .icon_name(icon(file))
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
        let save = icon_button("document-save-symbolic", &format!("Save {} as…", file.name));
        let root = gtk::Box::builder().spacing(6).css_classes(["detail-row", "file"]).build();
        root.append(&icon);
        root.append(&text);
        root.append(&save);
        let id = file.id;
        let weak = Rc::downgrade(self);
        open.connect_clicked(move |button| {
            if let Some(this) = weak.upgrade() {
                let window = button.root().and_downcast::<gtk::Window>();
                glib::spawn_future_local(async move {
                    let result = this.open(id, window).await;
                    this.answer(id, result);
                });
            }
        });
        let weak = Rc::downgrade(self);
        let name = file.name.clone();
        save.connect_clicked(move |button| {
            if let Some(this) = weak.upgrade() {
                let window = button.root().and_downcast::<gtk::Window>();
                let name = name.clone();
                glib::spawn_future_local(async move {
                    let result = this.save(id, &name, window).await;
                    this.answer(id, result);
                });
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

    /// The local copy. Shows that it is being downloaded.
    async fn file(&self, id: AttachmentId) -> Result<gio::File, String> {
        if let Some(row) = self.rows.borrow().get(&id) {
            row.trouble.set(None);
            row.open.set_sensitive(false);
            row.about.set_text("Getting the file…");
            row.shown.forget();
        }
        let path = self.cx.backend().attachment_file(id).await;
        path.map(gio::File::for_path).map_err(|error| format!("Could not get the file: {error}"))
    }

    fn answer(self: &Rc<Self>, id: AttachmentId, result: Result<(), String>) {
        if let Some(row) = self.rows.borrow().get(&id) {
            row.open.set_sensitive(true);
            row.trouble.set(result.err().as_deref());
        }
        if let Some(detail) = self.cx.detail() {
            self.update(&detail);
        }
    }

    async fn open(&self, id: AttachmentId, window: Option<gtk::Window>) -> Result<(), String> {
        let file = self.file(id).await?;
        let opened = gtk::FileLauncher::new(Some(&file)).launch_future(window.as_ref()).await;
        match opened {
            Err(error) if !given_up(&error) => {
                Err(format!("No application could open it: {}", error.message()))
            }
            _ => Ok(()),
        }
    }

    async fn save(
        &self,
        id: AttachmentId,
        name: &str,
        window: Option<gtk::Window>,
    ) -> Result<(), String> {
        let dialog = gtk::FileDialog::builder().initial_name(name).build();
        let target = match dialog.save_future(window.as_ref()).await {
            Ok(target) => target,
            Err(error) if given_up(&error) => return Ok(()),
            Err(error) => return Err(error.message().to_owned()),
        };
        let file = self.file(id).await?;
        let (copied, _) =
            file.copy_future(&target, gio::FileCopyFlags::OVERWRITE, glib::Priority::DEFAULT);
        copied.await.map_err(|error| format!("Could not save it: {}", error.message()))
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
                Err(error) if given_up(&error) => {}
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

/// Closing a dialog is not an error.
fn given_up(error: &glib::Error) -> bool {
    error.kind::<gtk::DialogError>().is_some_and(|kind| kind != gtk::DialogError::Failed)
}

fn is_picture(file: &Attachment) -> bool {
    icon(file) == "image-x-generic-symbolic"
}

fn icon(file: &Attachment) -> &'static str {
    let ending = file.name.rsplit_once('.').map(|(_, ending)| ending.to_lowercase());
    let kind = file.content_type.as_deref().unwrap_or_default();
    match ending.as_deref() {
        Some("zip" | "7z" | "tar" | "gz" | "xz" | "rar") => "package-x-generic-symbolic",
        Some("xlsx" | "xls" | "ods" | "csv") => "x-office-spreadsheet-symbolic",
        Some("pptx" | "ppt" | "odp") => "x-office-presentation-symbolic",
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "svg") => "image-x-generic-symbolic",
        _ if kind.starts_with("image/") => "image-x-generic-symbolic",
        _ if kind.starts_with("video/") => "video-x-generic-symbolic",
        _ if kind.starts_with("audio/") => "audio-x-generic-symbolic",
        _ => "x-office-document-symbolic",
    }
}
