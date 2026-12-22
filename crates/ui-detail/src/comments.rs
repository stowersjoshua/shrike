//! The discussion: threads with replies, and the field to write in.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use markup::Document;
use model::{Comment, CommentId, Contact, Edit, EditBatch, SyncState, TaskDetail, TaskId};
use ui_kit::{Avatars, format, icon_button};

use crate::attachments::Attachments;
use crate::composer::{Composer, Purpose};
use crate::cx::Cx;
use crate::drafts::TaskDrafts;
use crate::editor::show_cursor;
use crate::parts::{Section, Shown, arrange, clear, note};
use crate::properties::contact;
use crate::render;

/// Older threads are shown on request, so that a task with hundreds of them opens as fast.
const THREADS: usize = 20;
/// Wrike takes changes to a comment only this long after it was written.
const CHANGE_WITHIN: i64 = 5 * 60;

pub(crate) struct Comments(Rc<Inner>);

struct Inner {
    cx: Rc<Cx>,
    section: Section,
    earlier: gtk::Button,
    list: gtk::Box,
    empty: gtk::Label,
    composer: Composer,
    task: Cell<Option<TaskId>>,
    all: Cell<bool>,
    threads: RefCell<HashMap<CommentId, Thread>>,
    rows: RefCell<HashMap<CommentId, Row>>,
    /// Comments whose own text is being changed.
    changing: RefCell<HashMap<CommentId, Composer>>,
    replying: RefCell<HashMap<CommentId, Composer>>,
    /// How many comments there were when the user sent one that is not in the list yet.
    sent: Rc<Cell<Option<usize>>>,
}

/// The first comment, the replies, and the way to reply.
struct Thread {
    root: gtk::Box,
    reply: gtk::Button,
}

struct Row {
    root: gtk::Box,
    time: gtk::Label,
    actions: gtk::Box,
    change: gtk::Button,
    body: gtk::Box,
    state: gtk::Label,
    shown: Shown<(Option<Contact>, String)>,
}

impl Comments {
    pub(crate) fn new(cx: &Rc<Cx>, attachments: &Rc<Attachments>) -> Self {
        let section = Section::new("Comments", "detail-comments");
        let earlier = gtk::Button::builder()
            .css_classes(["flat", "detail-more"])
            .halign(gtk::Align::Start)
            .build();
        earlier.set_widget_name("detail-earlier-comments");
        let list = gtk::Box::new(gtk::Orientation::Vertical, 14);
        let empty = note("");
        let purpose = Purpose {
            placeholder: "Write a comment…",
            button: "Send",
            id: "detail-comment",
            closes: false,
        };
        let sent = Rc::new(Cell::new(None));
        let composer = Composer::new(cx.data(), purpose, {
            let (cx, sent) = (cx.clone(), sent.clone());
            move |markup| {
                let (cx, sent) = (cx.clone(), sent.clone());
                async move {
                    let Some(task) = cx.task() else { return false };
                    sent.set(cx.detail().map(|detail| detail.comments.len()));
                    let edit = Edit::AddComment { task, markup: markup.clone(), reply_to: None };
                    let stored = send(&cx, "Comment added", edit).await;
                    if stored {
                        cx.drafts.change(task, |drafts| {
                            if drafts.comment == markup {
                                drafts.comment.clear();
                            }
                        });
                    } else {
                        sent.set(None);
                    }
                    stored && cx.task() == Some(task)
                }
            }
        });
        let attach = icon_button("mail-attachment-symbolic", "Attach a file to the task");
        attach.connect_clicked({
            let attachments = Rc::downgrade(attachments);
            move |_| {
                if let Some(attachments) = attachments.upgrade() {
                    attachments.choose();
                }
            }
        });
        composer.add_button(&attach);
        for widget in [
            earlier.upcast_ref::<gtk::Widget>(),
            empty.upcast_ref(),
            list.upcast_ref(),
            composer.widget(),
        ] {
            section.body().append(widget);
        }
        let this = Rc::new(Inner {
            cx: cx.clone(),
            section,
            earlier,
            list,
            empty,
            composer,
            task: Cell::new(None),
            all: Cell::new(false),
            threads: RefCell::default(),
            rows: RefCell::default(),
            changing: RefCell::default(),
            replying: RefCell::default(),
            sent,
        });
        let weak = Rc::downgrade(&this);
        this.earlier.connect_clicked(move |_| {
            let Some(this) = weak.upgrade() else { return };
            this.all.set(true);
            if let Some(detail) = this.cx.detail() {
                this.update(&detail);
            }
        });
        let weak = Rc::downgrade(&this);
        this.composer
            .on_pause(move |markup| {
                if let Some(this) = weak.upgrade()
                    && let Some(task) = this.task.get()
                {
                    this.cx.drafts.change(task, |drafts| drafts.comment = markup);
                }
            })
            .tie(this.section.widget());
        let weak = Rc::downgrade(attachments);
        this.composer.editor().on_paste_files(move |clipboard| {
            weak.upgrade().is_some_and(|attachments| attachments.paste(clipboard))
        });
        Self(this)
    }

    pub(crate) fn widget(&self) -> &gtk::Widget {
        self.0.section.widget()
    }

    pub(crate) fn problems(&self) -> &gtk::Box {
        self.0.section.problems()
    }

    pub(crate) fn write(&self) {
        self.0.composer.focus();
    }

    /// Another task will be shown: hands what is written to the drafts and starts afresh.
    pub(crate) fn leave(&self) {
        self.flush();
        let this = &self.0;
        this.task.set(None);
        this.all.set(false);
        this.sent.set(None);
        this.replying.borrow_mut().clear();
        this.changing.borrow_mut().clear();
        this.threads.borrow_mut().clear();
        this.rows.borrow_mut().clear();
        clear(&this.list);
    }

    pub(crate) fn flush(&self) {
        let this = &self.0;
        let mut open = vec![this.composer.clone()];
        open.extend(this.replying.borrow().values().cloned());
        open.extend(this.changing.borrow().values().cloned());
        for composer in open {
            composer.editor().flush();
        }
    }

    /// Puts back what was half-written for this task.
    pub(crate) fn set_drafts(&self, task: TaskId, drafts: &TaskDrafts) {
        self.0.task.set(Some(task));
        self.0.composer.set_markup(&drafts.comment);
        if let Some(detail) = self.0.cx.detail() {
            self.0.update(&detail);
        }
    }

    pub(crate) fn update(&self, detail: &TaskDetail) {
        self.0.update(detail);
    }
}

async fn send(cx: &Cx, done: &str, edit: Edit) -> bool {
    let batch = EditBatch::one(done, edit);
    cx.view.edits.submit_and_wait(done.to_owned(), batch).await.is_some()
}

impl Inner {
    fn update(self: &Rc<Self>, detail: &TaskDetail) {
        let task = detail.task.id;
        let known = |id: &CommentId| detail.comments.iter().any(|comment| comment.id == *id);
        // A reply to a comment that is gone still is a comment.
        let first = |comment: &Comment| comment.reply_to.filter(known).unwrap_or(comment.id);
        let mut threads: Vec<(CommentId, Vec<&Comment>)> = Vec::new();
        for comment in &detail.comments {
            match threads.iter_mut().find(|(id, _)| *id == first(comment)) {
                Some((_, thread)) => thread.push(comment),
                None => threads.push((first(comment), vec![comment])),
            }
        }
        let hidden = if self.all.get() { 0 } else { threads.len().saturating_sub(THREADS) };
        let earlier: usize = threads[..hidden].iter().map(|(_, thread)| thread.len()).sum();
        self.earlier.set_visible(hidden > 0);
        self.earlier.set_label(&format!("Show {}", format::count(earlier, "earlier comment")));

        let drafts = self.cx.drafts.get(task);
        let mut widgets: Vec<gtk::Widget> = Vec::new();
        for (id, comments) in &threads[hidden..] {
            if !self.threads.borrow().contains_key(id) {
                let thread = self.thread(*id);
                self.threads.borrow_mut().insert(*id, thread);
            }
            let mut parts: Vec<gtk::Widget> =
                comments.iter().map(|comment| self.row(comment, comment.id == *id)).collect();
            if drafts.replies.contains_key(id) && !self.replying.borrow().contains_key(id) {
                self.open_reply(*id);
            }
            let threads = self.threads.borrow();
            let Some(thread) = threads.get(id) else { continue };
            match self.replying.borrow().get(id) {
                Some(composer) => parts.push(composer.widget().clone()),
                None => parts.push(thread.reply.clone().upcast()),
            }
            arrange(&thread.root, &parts);
            widgets.push(thread.root.clone().upcast());
        }
        arrange(&self.list, &widgets);
        self.list.set_visible(!widgets.is_empty());
        self.rows.borrow_mut().retain(|id, _| known(id));
        self.threads.borrow_mut().retain(|id, _| known(id));

        self.section.set_count(&match detail.comments.len() {
            0 => String::new(),
            count => count.to_string(),
        });
        self.empty.set_visible(detail.comments.is_empty() || !detail.complete);
        self.empty.set_text(match detail.complete {
            true => "No comments yet",
            false => not_loaded(&self.cx),
        });
        // The new comment pushes the field down that the user may go on typing in.
        if self.sent.get().is_some_and(|before| detail.comments.len() > before) {
            self.sent.set(None);
            show_cursor(self.composer.editor().view());
        }
    }

    fn thread(self: &Rc<Self>, id: CommentId) -> Thread {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .css_classes(["detail-thread"])
            .build();
        let reply = gtk::Button::builder()
            .label("Reply")
            .halign(gtk::Align::Start)
            .css_classes(["flat", "detail-reply"])
            .build();
        reply.set_widget_name(&format!("reply-{}", id.0));
        let weak = Rc::downgrade(self);
        reply.connect_clicked(move |_| {
            let Some(this) = weak.upgrade() else { return };
            this.open_reply(id);
            if let Some(detail) = this.cx.detail() {
                this.update(&detail);
            }
            if let Some(composer) = this.replying.borrow().get(&id) {
                composer.focus();
            }
        });
        Thread { root, reply }
    }

    fn open_reply(self: &Rc<Self>, id: CommentId) {
        let Some(task) = self.cx.task() else { return };
        let purpose = Purpose {
            placeholder: "Write a reply…",
            button: "Reply",
            id: "detail-reply",
            closes: true,
        };
        let weak = Rc::downgrade(self);
        let composer = Composer::new(self.cx.data(), purpose, {
            let cx = self.cx.clone();
            move |markup| {
                let (cx, weak) = (cx.clone(), weak.clone());
                async move {
                    let edit =
                        Edit::AddComment { task, markup: markup.clone(), reply_to: Some(id) };
                    let stored = send(&cx, "Reply added", edit).await;
                    if stored && let Some(this) = weak.upgrade() {
                        this.close_reply(task, id, Some(&markup));
                    }
                    stored
                }
            }
        });
        let draft = self.cx.drafts.get(task).replies.get(&id).cloned().unwrap_or_default();
        composer.set_markup(&draft);
        let drafts = self.cx.drafts.clone();
        composer
            .on_pause(move |markup| {
                drafts.change(task, |drafts| {
                    drafts.replies.insert(id, markup);
                });
            })
            .tie(composer.widget());
        let weak = Rc::downgrade(self);
        composer.on_cancel(move || {
            if let Some(this) = weak.upgrade() {
                this.close_reply(task, id, None);
            }
        });
        self.replying.borrow_mut().insert(id, composer);
    }

    /// Closes the field and forgets its draft. With `sent`, only if nothing was added since.
    fn close_reply(self: &Rc<Self>, task: TaskId, id: CommentId, sent: Option<&str>) {
        let open = self.replying.borrow().get(&id).cloned();
        let here = self.cx.task() == Some(task);
        if here
            && let (Some(composer), Some(sent)) = (&open, sent)
            && composer.editor().markup() != sent
        {
            return;
        }
        self.cx.drafts.change(task, |drafts| {
            if sent.is_none_or(|sent| drafts.replies.get(&id).is_some_and(|draft| draft == sent)) {
                drafts.replies.remove(&id);
            }
        });
        if !here {
            return;
        }
        self.replying.borrow_mut().remove(&id);
        if let Some(detail) = self.cx.detail() {
            self.update(&detail);
        }
        if let Some(thread) = self.threads.borrow().get(&id) {
            thread.reply.grab_focus();
        }
    }

    fn row(self: &Rc<Self>, comment: &Comment, first: bool) -> gtk::Widget {
        let id = comment.id;
        if !self.rows.borrow().contains_key(&id) {
            let row = self.new_row(id, first);
            self.rows.borrow_mut().insert(id, row);
        }
        let catalog = self.cx.catalog();
        let author = comment.author.map(|author| contact(&catalog, author));
        let now = self.cx.now();
        let mine = comment.author.is_some() && comment.author == catalog.me;
        // A comment that is still on its way is changed here, not in Wrike.
        let fresh = now.as_second() - comment.created.as_second() < CHANGE_WITHIN
            || comment.sync != SyncState::Synced;
        // Formatting that this field does not know must not get lost.
        let changeable = mine && fresh && Document::parse(&comment.markup).is_fully_editable();

        let drafts = self.cx.task().map(|task| self.cx.drafts.get(task)).unwrap_or_default();
        if drafts.changes.contains_key(&id) && !self.changing.borrow().contains_key(&id) {
            self.open_change(id, &comment.markup);
        }
        let changing = self.changing.borrow().get(&id).cloned();
        let rows = self.rows.borrow();
        let Some(row) = rows.get(&id) else { return gtk::Label::new(None).upcast() };
        row.time.set_text(&format::ago(comment.created, now));
        let full =
            comment.created.to_zoned_datetime(self.cx.data().clock().now().time_zone().clone());
        row.time.set_tooltip_text(Some(&format!(
            "{}, {}{}",
            format::long_date(full.date()),
            full.strftime("%H:%M"),
            if comment.edited { ", edited" } else { "" }
        )));
        row.actions.set_visible(mine && changing.is_none());
        row.change.set_visible(changeable);
        row.state.set_visible(comment.sync != SyncState::Synced);
        row.state.set_text(match comment.sync {
            SyncState::Pending => "Not sent yet",
            SyncState::NeedsAttention => "Not sent: see below",
            SyncState::Synced => "",
        });
        if row.shown.set((author.clone(), comment.markup.clone())) {
            clear(&row.body);
            let document = Document::parse(&comment.markup);
            row.body.append(&render::document(&document, None));
        }
        row.body.set_visible(changing.is_none());
        if let Some(composer) = changing
            && composer.widget().parent().is_none()
        {
            row.root.append(composer.widget());
        }
        row.root.clone().upcast()
    }

    fn new_row(self: &Rc<Self>, id: CommentId, first: bool) -> Row {
        let catalog = self.cx.catalog();
        let detail = self.cx.detail();
        let comment = detail.as_ref().and_then(|d| d.comments.iter().find(|c| c.id == id));
        let author = comment.and_then(|c| c.author).map(|author| contact(&catalog, author));
        let name = author.as_ref().map_or("Unknown person", |author| &author.name);

        let head = gtk::Box::builder().spacing(7).css_classes(["detail-comment-head"]).build();
        if let Some(author) = &author {
            head.append(&Avatars::for_contact(author));
        }
        head.append(
            &gtk::Label::builder()
                .label(name)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["heading"])
                .build(),
        );
        let time = gtk::Label::builder()
            .css_classes(["dimmed", "caption"])
            .xalign(0.0)
            .hexpand(true)
            .build();
        head.append(&time);
        let actions = gtk::Box::builder().css_classes(["detail-comment-actions"]).build();
        let change = icon_button("document-edit-symbolic", "Change this comment");
        let delete = icon_button("user-trash-symbolic", "Delete this comment");
        actions.append(&change);
        actions.append(&delete);
        head.append(&actions);
        let weak = Rc::downgrade(self);
        change.connect_clicked(move |_| {
            let Some(this) = weak.upgrade() else { return };
            let Some(detail) = this.cx.detail() else { return };
            let Some(comment) = detail.comments.iter().find(|comment| comment.id == id) else {
                return;
            };
            this.open_change(id, &comment.markup);
            this.update(&detail);
            if let Some(composer) = this.changing.borrow().get(&id) {
                composer.focus();
            }
        });
        let weak = Rc::downgrade(self);
        delete.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.cx.submit("Comment deleted", Edit::DeleteComment(id));
            }
        });

        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let state = note("");
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(3)
            .css_classes(["detail-comment"])
            .build();
        if !first {
            root.add_css_class("reply");
        }
        root.append(&head);
        root.append(&body);
        root.append(&state);
        Row { root, time, actions, change, body, state, shown: Shown::new() }
    }

    fn open_change(self: &Rc<Self>, id: CommentId, markup: &str) {
        let Some(task) = self.cx.task() else { return };
        let purpose = Purpose {
            placeholder: "Change the comment…",
            button: "Save",
            id: "detail-change-comment",
            closes: true,
        };
        let weak = Rc::downgrade(self);
        let composer = Composer::new(self.cx.data(), purpose, {
            let cx = self.cx.clone();
            move |markup| {
                let (cx, weak) = (cx.clone(), weak.clone());
                async move {
                    let edit = Edit::ChangeComment { comment: id, markup };
                    let stored = send(&cx, "Comment changed", edit).await;
                    if stored && let Some(this) = weak.upgrade() {
                        this.close_change(task, id);
                    }
                    // The field is gone or keeps its text.
                    false
                }
            }
        });
        let draft = self.cx.drafts.get(task).changes.get(&id).cloned();
        composer.set_markup(draft.as_deref().unwrap_or(markup));
        let drafts = self.cx.drafts.clone();
        composer
            .on_pause(move |markup| {
                drafts.change(task, |drafts| {
                    drafts.changes.insert(id, markup);
                });
            })
            .tie(composer.widget());
        let weak = Rc::downgrade(self);
        composer.on_cancel(move || {
            if let Some(this) = weak.upgrade() {
                this.close_change(task, id);
            }
        });
        self.changing.borrow_mut().insert(id, composer);
    }

    fn close_change(self: &Rc<Self>, task: TaskId, id: CommentId) {
        self.cx.drafts.change(task, |drafts| {
            drafts.changes.remove(&id);
        });
        let gone = self.changing.borrow_mut().remove(&id);
        if let Some(composer) = gone
            && let Some(row) = composer.widget().parent().and_downcast::<gtk::Box>()
        {
            // Later, because one of its buttons may be running this.
            glib::idle_add_local_once(move || row.remove(composer.widget()));
        }
        if self.cx.task() == Some(task)
            && let Some(detail) = self.cx.detail()
        {
            self.update(&detail);
        }
    }
}

/// Why the comments and files of a task are not here yet.
pub(crate) fn not_loaded(cx: &Cx) -> &'static str {
    match cx.data().sync().phase {
        model::SyncPhase::Offline => "Not loaded yet. They appear when you are online again.",
        model::SyncPhase::NeedsSignIn => "Not loaded yet. Sign in to Wrike to see them.",
        _ => "Loading from Wrike…",
    }
}
