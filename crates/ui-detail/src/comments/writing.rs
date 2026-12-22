//! Replies, and changes to what was sent. Nothing typed here gets lost.

use super::*;

impl Inner {
    /// Hands the new comment to the drafts.
    pub(super) fn keep(&self, task: TaskId) {
        let markup = self.composer.editor().markup();
        self.cx.drafts.change(task, |drafts| drafts.comment = markup);
    }

    /// Moves half-written replies to comments that are gone, and changes of them, into the field
    /// for a new comment. Nobody could reach them anymore.
    pub(super) fn rescue(&self, detail: &TaskDetail) {
        let task = detail.task.id;
        if self.task.get() != Some(task) || !detail.complete {
            return;
        }
        let gone = |id: &CommentId| !detail.comments.iter().any(|comment| comment.id == *id);
        let mut focus = false;
        for open in [&self.replying, &self.changing] {
            let lost: Vec<_> = open.borrow_mut().extract_if(|id, _| gone(id)).collect();
            for (_, composer) in lost {
                composer.editor().flush();
                focus |= composer.editor().view().is_focus();
            }
        }
        let drafts = self.cx.drafts.get(task);
        let written = drafts.replies.iter().chain(&drafts.changes);
        let lost: Vec<_> = written.filter(|(id, _)| gone(id)).map(|(_, text)| text).collect();
        if lost.is_empty() {
            return;
        }
        let whole = lost.iter().fold(self.composer.editor().markup(), |all, text| join(&all, text));
        self.composer.set_markup(&whole);
        self.keep(task);
        self.cx.drafts.change(task, |drafts| {
            drafts.replies.retain(|id, _| !gone(id));
            drafts.changes.retain(|id, _| !gone(id));
        });
        if focus {
            self.composer.focus();
        }
    }

    pub(super) fn open_reply(self: &Rc<Self>, id: CommentId) {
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
    pub(super) fn close_reply(self: &Rc<Self>, task: TaskId, id: CommentId, sent: Option<&str>) {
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

    pub(super) fn open_change(self: &Rc<Self>, id: CommentId, markup: &str) {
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
                    let edit = Edit::ChangeComment { comment: id, markup: markup.clone() };
                    let stored = send(&cx, "Comment changed", edit).await;
                    if stored && let Some(this) = weak.upgrade() {
                        this.close_change(task, id, Some(&markup));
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
                this.close_change(task, id, None);
            }
        });
        self.changing.borrow_mut().insert(id, composer);
    }

    /// Closes the field and forgets its draft. With `sent`, only if nothing was added since.
    pub(super) fn close_change(self: &Rc<Self>, task: TaskId, id: CommentId, sent: Option<&str>) {
        let here = self.cx.task() == Some(task);
        let open = self.changing.borrow().get(&id).cloned();
        if here
            && let (Some(composer), Some(sent)) = (open, sent)
            && composer.editor().markup() != sent
        {
            return;
        }
        self.cx.drafts.change(task, |drafts| {
            if sent.is_none_or(|sent| drafts.changes.get(&id).is_some_and(|draft| draft == sent)) {
                drafts.changes.remove(&id);
            }
        });
        if !here {
            return;
        }
        let gone = self.changing.borrow_mut().remove(&id);
        if let Some(composer) = gone
            && let Some(row) = composer.widget().parent().and_downcast::<gtk::Box>()
        {
            // Later, because one of its buttons may be running this.
            glib::idle_add_local_once(move || row.remove(composer.widget()));
        }
        if let Some(detail) = self.cx.detail() {
            self.update(&detail);
        }
    }
}
