//! Puts the sections together, and loads one task after the other into them.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use model::{BackendError, SyncPhase, SyncState, Task, TaskDetail, TaskId};
use ui_kit::{Command, CommandGroup, DetailView, ViewContext, empty_state, format};

use crate::approvals::Approvals;
use crate::attachments::Attachments;
use crate::comments::Comments;
use crate::custom::CustomFields;
use crate::cx::Cx;
use crate::description::Description;
use crate::links::Links;
use crate::parts::{Shown, Trouble, note};
use crate::problems::{Place, Problems};
use crate::properties::{Properties, contact};
use crate::subtasks::Subtasks;
use crate::title::Title;

/// Tasks that show at once when the user goes back to them.
const RECENT: usize = 24;

pub(crate) struct Pane {
    cx: Rc<Cx>,
    root: gtk::ScrolledWindow,
    /// The sections, or a page that says why there are none.
    stack: gtk::Stack,
    nothing: adw::Bin,
    /// "Bug · repeats · 2 edits waiting"
    kind: gtk::Label,
    top_problems: gtk::Box,
    title: Title,
    properties: Properties,
    fields: CustomFields,
    links: Links,
    description: Description,
    subtasks: Subtasks,
    attachments: Rc<Attachments>,
    approvals: Approvals,
    comments: Comments,
    trouble: Trouble,
    footer: gtk::Label,
    problems: Problems,
    shown: Shown<Shape>,
    /// Only what a list knows is on screen; the rest is being read.
    partial: Cell<bool>,
    loading: Cell<bool>,
    again: Cell<bool>,
    recent: RefCell<VecDeque<Rc<TaskDetail>>>,
    ready: RefCell<Option<Rc<dyn Fn()>>>,
}

/// What the line above the title and the one at the end say.
type Shape = (String, String, String);

impl Pane {
    pub(crate) fn new(context: ViewContext) -> Rc<Self> {
        let cx = Cx::new(context);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["detail", "sections"])
            .build();
        let kind = note("");
        kind.set_widget_name("detail-kind");
        let top_problems = gtk::Box::new(gtk::Orientation::Vertical, 6);
        top_problems.set_visible(false);
        let attachments = Attachments::new(&cx);
        let footer = note("");
        footer.set_selectable(true);
        footer.add_css_class("detail-footer");
        let open = gtk::Button::builder()
            .label("Open in Wrike")
            .action_name("win.open-in-wrike")
            .halign(gtk::Align::Start)
            .css_classes(["flat", "detail-more"])
            .build();
        // A pane that fills a narrow window still has lines of a readable length.
        let clamp = adw::Clamp::builder().maximum_size(860).child(&content).build();
        let nothing = adw::Bin::new();
        let stack = gtk::Stack::builder().vhomogeneous(false).build();
        stack.add_child(&clamp);
        stack.add_child(&nothing);
        stack.set_visible_child(&nothing);
        let root = gtk::ScrolledWindow::builder()
            .child(&stack)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        root.set_widget_name("detail-pane");
        let toasts = cx.view.edits.toasts().clone();
        let spelling = cx.view.data.spelling();
        spelling.on_problem(move |problem| toasts.error(problem)).tie(&root);
        let comments = Comments::new(&cx, &attachments);
        let this = Rc::new(Self {
            root,
            stack,
            nothing,
            kind,
            top_problems,
            title: Title::new(&cx),
            properties: Properties::new(&cx),
            fields: CustomFields::new(&cx),
            links: Links::new(&cx),
            description: Description::new(&cx),
            subtasks: Subtasks::new(&cx),
            approvals: Approvals::new(&cx),
            attachments,
            comments,
            trouble: Trouble::new(),
            footer,
            problems: Problems::new(&cx),
            shown: Shown::new(),
            partial: Cell::new(false),
            ready: RefCell::default(),
            loading: Cell::new(false),
            again: Cell::new(false),
            recent: RefCell::default(),
            cx,
        });
        for widget in [
            this.kind.upcast_ref::<gtk::Widget>(),
            this.title.widget(),
            this.top_problems.upcast_ref(),
            this.trouble.widget(),
            this.properties.widget(),
            this.fields.widget(),
            this.description.widget(),
            this.subtasks.widget(),
            this.links.widget(),
            this.attachments.widget(),
            this.approvals.widget(),
            this.comments.widget(),
            this.footer.upcast_ref(),
            open.upcast_ref(),
        ] {
            content.append(widget);
        }
        this.attachments.accept_drops(&this.root);
        this.follow();
        this
    }

    fn follow(self: &Rc<Self>) {
        let data = self.cx.data();
        let weak = Rc::downgrade(self);
        data.on_any_task(move |ids| {
            if let Some(this) = weak.upgrade()
                && let Some(task) = this.cx.task()
                && (ids.is_empty() || ids.contains(&task) || this.shows_any(ids))
            {
                this.load();
            }
        })
        .tie(&self.root);
        let weak = Rc::downgrade(self);
        data.on_catalog(move || {
            if let Some(this) = weak.upgrade()
                && let Some(detail) = this.cx.detail()
            {
                this.show(&detail);
            }
        })
        .tie(&self.root);
        // The number of problems, and "offline" next to what is not loaded.
        let weak = Rc::downgrade(self);
        data.on_sync(move || {
            if let Some(this) = weak.upgrade() {
                this.show_problems();
                if let Some(detail) = this.cx.detail().filter(|detail| !detail.complete) {
                    this.show(&detail);
                }
            }
        })
        .tie(&self.root);
        let weak = Rc::downgrade(self);
        self.cx
            .drafts
            .on_trouble(move |text| {
                if let Some(this) = weak.upgrade() {
                    this.trouble.set(text);
                }
            })
            .tie(&self.root);
        let weak = Rc::downgrade(self);
        self.root.connect_unmap(move |_| {
            if let Some(this) = weak.upgrade() {
                this.keep_drafts();
            }
        });
    }

    /// Whether one of these is a subtask, a parent or a linked task on screen.
    fn shows_any(&self, ids: &[TaskId]) -> bool {
        self.cx.detail().is_some_and(|detail| {
            let links = detail.links.iter().map(|(_, task)| task);
            detail.subtasks.iter().chain(&detail.parents).chain(links).any(|t| ids.contains(&t.id))
        })
    }

    /// Hands everything half-written to the drafts and saves them.
    fn keep_drafts(&self) {
        self.title.flush();
        self.description.flush();
        self.comments.flush();
        self.cx.drafts.save();
    }

    fn set_task(self: &Rc<Self>, task: Option<TaskId>) {
        if self.cx.task() == task {
            return;
        }
        self.title.leave();
        self.description.leave();
        self.comments.leave();
        self.subtasks.leave();
        self.cx.drafts.save();
        self.cx.set_task(task);
        self.problems.forget();
        for (_, place) in self.places() {
            place.set_visible(false);
        }
        self.root.vadjustment().set_value(0.0);
        let Some(task) = task else {
            self.nothing.set_child(gtk::Widget::NONE);
            self.stack.set_visible_child(&self.nothing);
            return;
        };
        let known = self.recent.borrow().iter().find(|detail| detail.task.id == task).cloned();
        self.partial.set(known.is_none());
        if let Some(detail) = known.or_else(|| self.cx.data().task(task).map(partial)) {
            self.cx.set_detail(detail.clone());
            self.show(&detail);
        }
        self.load();
        let this = self.clone();
        glib::spawn_future_local(async move {
            let drafts = this.cx.drafts.read(task).await;
            if this.cx.task() == Some(task) {
                this.subtasks.set_draft(&drafts.subtask);
                this.comments.set_drafts(task, &drafts);
                this.description.set_draft(drafts.description);
            }
        });
    }

    /// Reads the task again. Requests that come meanwhile become one more round at the end.
    fn load(self: &Rc<Self>) {
        self.again.set(true);
        if self.loading.replace(true) {
            return;
        }
        let this = self.clone();
        glib::spawn_future_local(async move {
            while this.again.take() {
                let Some(task) = this.cx.task() else { break };
                let reply = this.cx.backend().detail(task).await;
                if this.cx.task() != Some(task) {
                    this.again.set(true);
                    continue;
                }
                match reply {
                    Ok(detail) => {
                        let detail = Rc::new(detail);
                        this.remember(detail.clone());
                        this.cx.set_detail(detail.clone());
                        let was_partial = this.partial.replace(false);
                        this.show(&detail);
                        let ready = this.ready.borrow().clone();
                        if let Some(ready) = ready.filter(|_| was_partial) {
                            ready();
                        }
                        this.show_problems();
                    }
                    Err(error) => {
                        this.description.flush();
                        this.comments.flush();
                        let drafts = this.cx.drafts.read(task).await;
                        if this.cx.task() == Some(task) {
                            this.show_error(&error, drafts.plain_text());
                        }
                    }
                }
            }
            this.loading.set(false);
        });
    }

    fn remember(&self, detail: Rc<TaskDetail>) {
        let mut recent = self.recent.borrow_mut();
        recent.retain(|old| old.task.id != detail.task.id);
        recent.push_front(detail);
        recent.truncate(RECENT);
    }

    /// `written` is what was typed for this task and not sent.
    fn show_error(self: &Rc<Self>, error: &BackendError, written: String) {
        let page = match error {
            BackendError::NotFound => {
                let mut why =
                    "It was deleted, or it was moved to a place that you cannot see.".to_owned();
                if !written.is_empty() {
                    why.push_str(" What you were writing here is kept.");
                }
                let page = empty_state("user-trash-symbolic", "This task is gone", &why);
                if !written.is_empty() {
                    let clipboard = self.root.clipboard();
                    ui_kit::add_way_out(&page, "Copy what you wrote", move || {
                        clipboard.set_text(&written);
                    });
                }
                page
            }
            error => {
                let page = empty_state(
                    "dialog-error-symbolic",
                    "Could not show this task",
                    &error.to_string(),
                );
                let weak = Rc::downgrade(self);
                ui_kit::add_way_out(&page, "Try again", move || {
                    if let Some(this) = weak.upgrade() {
                        this.load();
                    }
                });
                page
            }
        };
        self.nothing.set_child(Some(&page));
        self.stack.set_visible_child(&self.nothing);
    }

    fn show(&self, detail: &TaskDetail) {
        self.title.update(&detail.task);
        self.properties.update(detail);
        self.fields.update(detail);
        let partial = self.partial.get();
        for section in [
            self.description.widget(),
            self.subtasks.widget(),
            self.links.widget(),
            self.attachments.widget(),
            self.comments.widget(),
        ] {
            section.set_visible(!partial);
        }
        if partial {
            self.approvals.widget().set_visible(false);
        } else {
            self.description.update(detail);
            self.subtasks.update(detail);
            self.links.update(detail);
            self.attachments.update(detail);
            self.approvals.update(detail);
            self.comments.update(detail);
        }
        let (kind, about, full) = self.about(detail);
        if self.shown.set((kind.clone(), about.clone(), full.clone())) {
            self.kind.set_text(&kind);
            self.kind.set_visible(!kind.is_empty());
            self.footer.set_text(&about);
            self.footer.set_tooltip_text(Some(&full));
        }
        if let Some(sections) = self.stack.first_child() {
            self.stack.set_visible_child(&sections);
        }
    }

    fn about(&self, detail: &TaskDetail) -> Shape {
        let task = &detail.task;
        let catalog = self.cx.catalog();
        let mut kind = Vec::new();
        kind.extend(
            task.item_type.and_then(|id| catalog.item_types.get(&id)).map(|t| t.title.clone()),
        );
        if task.recurring {
            kind.push("Repeats".to_owned());
        }
        if task.sync == SyncState::Pending {
            let offline = self.cx.data().sync().phase == SyncPhase::Offline;
            kind.push(if offline { "Will be sent when online" } else { "Sending…" }.to_owned());
        }

        let now = self.cx.now();
        let zone = self.cx.data().clock().now().time_zone().clone();
        let full = |time: jiff::Timestamp| {
            let time = time.to_zoned_datetime(zone.clone());
            format!("{}, {}", format::long_date(time.date()), time.strftime("%H:%M"))
        };
        let author = task.author.map(|id| contact(&catalog, id).name);
        let by = author.map(|name| format!(" by {name}")).unwrap_or_default();
        let mut about = vec![
            format!("Created {}{by}", format::ago(task.created, now)),
            format!("Updated {}", format::ago(task.updated, now)),
        ];
        let mut times = vec![
            format!("Created {}", full(task.created)),
            format!("Updated {}", full(task.updated)),
        ];
        if let Some(completed) = task.completed {
            about.push(format!("Completed {}", format::ago(completed, now)));
            times.push(format!("Completed {}", full(completed)));
        }
        if !detail.followers.is_empty() {
            let names: Vec<_> =
                detail.followers.iter().map(|id| contact(&catalog, *id).name).collect();
            about.push(format!("Followed by {}", names.join(", ")));
        }
        (kind.join(" · "), about.join("\n"), times.join("\n"))
    }

    /// Every part that can explain a problem, with the box for it.
    fn places(&self) -> Vec<(Place, gtk::Box)> {
        let mut places = vec![
            (Place::Title, self.title.problems().clone()),
            (Place::Status, self.properties.status_problems().clone()),
            (Place::Assignees, self.properties.assignee_problems().clone()),
            (Place::Dates, self.properties.date_problems().clone()),
            (Place::Importance, self.properties.importance_problems().clone()),
            (Place::Folders, self.properties.folder_problems().clone()),
            (Place::Parents, self.properties.parent_problems().clone()),
            (Place::Description, self.description.problems().clone()),
            (Place::Links, self.links.problems().clone()),
            (Place::Attachments, self.attachments.problems().clone()),
            (Place::Comments, self.comments.problems().clone()),
            (Place::Top, self.top_problems.clone()),
        ];
        places
            .extend(self.fields.all_problems().into_iter().map(|(id, at)| (Place::Field(id), at)));
        places
    }

    fn show_problems(self: &Rc<Self>) {
        let Some(task) = self.cx.task() else { return };
        let this = self.clone();
        glib::spawn_future_local(async move {
            let items = match this.cx.backend().attention().await {
                Ok(items) => items,
                Err(error) => {
                    tracing::warn!(%error, "could not read the edits that need a decision");
                    return;
                }
            };
            if let Some(detail) = this.cx.detail().filter(|detail| detail.task.id == task) {
                this.problems.show(&detail, items, &this.places());
            }
        });
    }
}

/// What a list already knows of a task, to show at once while the rest is read.
fn partial(task: Task) -> Rc<TaskDetail> {
    Rc::new(TaskDetail {
        task,
        description: String::new(),
        subtasks: Vec::new(),
        parents: Vec::new(),
        links: Vec::new(),
        followers: Vec::new(),
        comments: Vec::new(),
        attachments: Vec::new(),
        approvals: Vec::new(),
        complete: false,
    })
}

/// Starting work needs a counted reference to the pane.
struct Handle(Rc<Pane>);

pub(crate) fn new(context: ViewContext) -> Rc<dyn DetailView> {
    Rc::new(Handle(Pane::new(context)))
}

impl DetailView for Handle {
    fn widget(&self) -> gtk::Widget {
        self.0.root.clone().upcast()
    }

    fn set_task(&self, task: Option<TaskId>) {
        self.0.set_task(task);
    }

    fn focus(&self) {
        self.0.properties.focus();
    }

    fn on_ready(&self, f: Box<dyn Fn()>) {
        self.0.ready.replace(Some(f.into()));
    }

    fn commands(&self) -> Vec<Command> {
        let command = |id, title: &str, run: fn(&Pane)| {
            let weak = Rc::downgrade(&self.0);
            let run = move || {
                if let Some(pane) = weak.upgrade() {
                    run(&pane);
                }
            };
            let weak = Rc::downgrade(&self.0);
            Command::new(id, title, CommandGroup::Tasks, run).when(move || {
                weak.upgrade().is_some_and(|pane| pane.cx.detail().is_some() && !pane.partial.get())
            })
        };
        vec![
            command("comment", "Write a comment", |p| p.comments.write())
                .keys(&["c"])
                .also("reply discuss"),
            command("edit-title", "Rename the task", |p| p.title.edit())
                .keys(&["F2"])
                .also("title"),
            command("edit-description", "Edit the description", |p| p.description.edit())
                .keys(&["e"])
                .also("notes text"),
            command("add-subtask", "Add a subtask", |p| p.subtasks.add()).keys(&["plus"]),
            command("add-link", "Link to another task", |p| p.links.add())
                .also("dependency predecessor successor blocks waits"),
            command("attach-file", "Attach files", |p| p.attachments.choose()).also("upload"),
            command("add-folder", "Add the task to a folder", |p| p.properties.add_folder())
                .also("place project move"),
            command("add-parent", "Make this a subtask of…", |p| p.properties.add_parent())
                .also("parent"),
        ]
    }
}
