//! The board itself: holds the parts together and reacts to changes.

use std::cell::{Cell, RefCell};
use std::collections::{HashSet, VecDeque};
use std::rc::{Rc, Weak};
use std::time::Instant;

use adw::prelude::*;
use gtk::{accessible, gdk, glib};
use model::query::Context;
use model::{Edit, Filter, Problem, Property, Scope, TaskId};
use serde::Deserialize;
use ui_kit::{
    Command, Load, Notice, Position, View, ViewContext, ViewKind, describe, load_failed,
    nothing_to_show, why_missing,
};

use crate::cell::Shared;
use crate::chips::Chips;
use crate::drag::Drag;
use crate::facts::Source;
use crate::holder::Holder;
use crate::layer::DragLayer;
use crate::measure::{Measurer, Metrics};
use crate::memory::Memory;
use crate::page::{Page, Place, Press, Scrolled, Shape};
use crate::plan::{self, Plan};
use crate::{change, drag, keys};

pub struct Board {
    pub this: Weak<Self>,
    pub shared: Rc<Shared>,
    /// Has the keyboard focus, whichever card the cursor is on.
    pub root: gtk::Overlay,
    pub layer: DragLayer,
    pub chips: Chips,
    notice: Notice,
    holder: Holder,
    page: RefCell<Option<Rc<Page>>>,
    plan: RefCell<Option<Rc<Plan>>>,
    /// `None` until it was loaded.
    pub memory: RefCell<Option<Memory>>,
    scope: Cell<Option<Scope>>,
    visible: Cell<bool>,
    pub stale: Cell<bool>,
    /// A task to scroll to as soon as it has a card.
    pub follow: Cell<Option<TaskId>>,
    /// The card the cursor was on last, to go on from there if it is gone.
    pub last: Cell<(Place, usize)>,
    /// The focus came before there were any cards.
    pub needs_cursor: Cell<bool>,
    /// Where extending the selection began.
    pub pivot: Cell<Option<TaskId>>,
    /// The pointer moves the cursor, so the card is in view already.
    pub pointing: Cell<bool>,
    pub drag: RefCell<Option<Drag>>,
    /// Tasks moved on this board, to tell when Wrike refuses one.
    pub moved: RefCell<HashSet<TaskId>>,
    /// Whether a move was submitted that the board does not show yet.
    pub unsettled: Cell<bool>,
    /// Steps of the keyboard that came before that.
    pub waiting: RefCell<VecDeque<fn(&Self)>>,
    /// What the notice says, to announce it only once.
    told: RefCell<String>,
    /// How far each folder was scrolled when it was left, the last one at the end.
    scrolled: RefCell<Vec<(Scope, Position, Scrolled)>>,
    restoring: RefCell<Option<Scrolled>>,
    pub measuring: Cell<bool>,
}

/// As many places to go back to as anyone will.
const MAX_SCROLLED: usize = 100;

/// [`View`] needs `self`, and the board needs counted references to itself.
struct Handle(Rc<Board>);

pub fn new(context: ViewContext) -> Rc<dyn View> {
    static STYLE: std::sync::Once = std::sync::Once::new();
    STYLE.call_once(|| ui_kit::add_style(include_str!("style.css")));

    let holder = Holder::default();
    holder.set_vexpand(true);
    holder.set_hexpand(true);
    let notice = Notice::new();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(notice.widget());
    content.append(&holder);
    let layer = DragLayer::default();
    let root = gtk::Overlay::builder()
        .child(&content)
        .focusable(true)
        .overflow(gtk::Overflow::Hidden)
        .accessible_role(gtk::AccessibleRole::ListBox)
        .css_classes(["view-area", "board"])
        .build();
    root.add_overlay(&layer);
    root.set_widget_name(ViewKind::Board.id());
    root.update_property(&[accessible::Property::MultiSelectable(true)]);
    describe::set_label(&root, "Board");

    let shared = Rc::new(Shared {
        source: Source::new(&context.data),
        context,
        measurer: Measurer::default(),
        text: ui_kit::paint::TextCache::default(),
        cursor: RefCell::default(),
        focused: Cell::new(false),
        away: RefCell::default(),
    });
    let board = Rc::new_cyclic(|this| Board {
        this: this.clone(),
        chips: Chips::new(this, &shared.context.options),
        shared,
        root,
        layer,
        notice,
        holder,
        page: RefCell::default(),
        plan: RefCell::default(),
        memory: RefCell::default(),
        scope: Cell::new(None),
        visible: Cell::new(false),
        stale: Cell::new(true),
        follow: Cell::new(None),
        last: Cell::default(),
        needs_cursor: Cell::new(false),
        pivot: Cell::new(None),
        pointing: Cell::new(false),
        drag: RefCell::default(),
        moved: RefCell::default(),
        unsettled: Cell::new(false),
        waiting: RefCell::default(),
        told: RefCell::default(),
        scrolled: RefCell::default(),
        restoring: RefCell::default(),
        measuring: Cell::new(false),
    });
    board.listen();
    drag::install(&board);
    keys::install(&board);
    Rc::new(Handle(board))
}

impl Board {
    fn listen(self: &Rc<Self>) {
        let context = &self.shared.context;
        let changed = self.call(Self::changed);
        let on_tasks = changed.clone();
        context.data.on_tasks(move |_| on_tasks()).tie(&self.root);
        context.data.on_catalog(changed.clone()).tie(&self.root);
        context.options.on_change(changed.clone()).tie(&self.root);
        context.prefs.on_change(changed.clone()).tie(&self.root);
        // Fonts and sizes may be others now. Not at once: styles are still being worked out.
        self.layer
            .on_style({
                let settled = self.call(|board| {
                    board.shared.text.clear();
                    board.changed();
                });
                move || {
                    let settled = settled.clone();
                    glib::idle_add_local_full(glib::Priority::HIGH, move || {
                        settled();
                        glib::ControlFlow::Break
                    });
                }
            })
            .tie(&self.root);
        context.selection.on_change(self.call(Self::selection_changed)).tie(&self.root);
        context.data.on_sync(self.call(Self::check_moves)).tie(&self.root);

        let focus = gtk::EventControllerFocus::new();
        let weak = self.this.clone();
        focus.connect_is_focus_notify(move |focus| {
            if let Some(board) = weak.upgrade() {
                board.shared.focused.set(focus.is_focus());
                if focus.is_focus() && !board.pointing.get() {
                    board.start_cursor();
                }
                if !focus.is_focus() {
                    // Something else has the keyboard, perhaps a dialog on top of the board, and
                    // Escape would no longer reach the drag.
                    board.cancel_drag();
                }
                board.update_looks();
            }
        });
        self.root.add_controller(focus);
    }

    /// Something to call later that does nothing once the board is gone.
    pub fn call(&self, f: impl Fn(&Self) + 'static) -> impl Fn() + Clone + 'static {
        let (weak, f) = (self.this.clone(), Rc::new(f));
        move || {
            if let Some(board) = weak.upgrade() {
                f(&board);
            }
        }
    }

    pub fn page(&self) -> Option<Rc<Page>> {
        self.page.borrow().clone()
    }

    pub fn plan(&self) -> Option<Rc<Plan>> {
        self.plan.borrow().clone()
    }

    pub fn changed(&self) {
        self.stale.set(true);
        self.check_drag();
        self.update();
    }

    /// Brings the board up to date, unless it is hidden or a drag needs it to hold still.
    pub fn update(&self) {
        let dragging = self.drag.borrow().as_ref().is_some_and(|drag| !drag.dropped);
        if !self.visible.get() || dragging || !self.stale.get() {
            return;
        }
        let data = &self.shared.context.data;
        match data.load() {
            // Local reads are fast; a spinner would only flash.
            Load::Loading => return,
            Load::Failed(error) => {
                self.stale.set(false);
                self.show_instead(&load_failed(data, &error));
                return;
            }
            Load::Ready => {}
        }
        let Some(memory) = self.memory.borrow().clone() else { return };
        self.stale.set(false);
        self.finish_drop();

        let started = Instant::now();
        let shared = &self.shared;
        let (tasks, catalog, now) = (data.tasks(), data.catalog(), data.clock().now());
        let cx = Context {
            catalog: &catalog,
            today: now.date(),
            zone: now.time_zone(),
            first_weekday: ui_kit::first_weekday(),
        };
        let settings = shared.context.options.get();
        let folder = match self.scope.get() {
            Some(Scope::Folder(id)) => Some(id),
            _ => None,
        };
        let plan = Rc::new(plan::plan(&tasks.tasks, &settings, memory.lanes, folder, &cx));
        self.chips.update(&plan, &settings, &catalog);
        self.plan.replace(Some(plan.clone()));
        let is_filtered = !tasks.tasks.is_empty() && settings.filter != Filter::default();
        // Columns without cards would say that there are no tasks.
        let is_missing = tasks.tasks.is_empty() && why_missing(data).is_some();
        if plan.matches == 0 && (is_filtered || is_missing) {
            self.show_instead(&nothing_to_show(&shared.context, ViewKind::Board));
            return;
        }

        shared.source.update(plan.by, plan::subtasks(&tasks.tasks, &cx));
        let metrics = Metrics::new(&self.root, shared.context.prefs.get().density);
        let resized = shared.measurer.set_metrics(metrics);
        let shape = Shape::new(&plan, &memory);
        let old = self.page().filter(|page| !resized && page.shape == shape);
        let page = old.unwrap_or_else(|| self.build(shape, &plan));
        page.update(&plan, &tasks.tasks, shared, &cx);
        if let Some(to) = self.restoring.take() {
            page.scroll_to(&to);
        }
        self.cursor_after_update(&page);
        self.find_start();
        self.reveal_followed();
        self.measure_later();
        self.settled();
        let spent = started.elapsed();
        tracing::debug!(?spent, tasks = tasks.tasks.len(), "board updated");
    }

    fn build(&self, shape: Shape, plan: &Plan) -> Rc<Page> {
        if let Some(old) = self.page.take()
            && self.restoring.borrow().is_none()
        {
            // The same folder, so stay where the user is.
            self.restoring.replace(Some(old.scrolled()));
        }
        let weak = self.this.clone();
        let catalog = self.shared.context.data.catalog();
        let page = Rc::new(Page::new(shape, &self.shared, &catalog, move |press| {
            if let Some(board) = weak.upgrade() {
                board.press(press);
            }
        }));
        for (at, column) in plan.columns.iter().enumerate() {
            let draft = change::draft(plan.by, &column.label.key, plan.workflow, &catalog);
            page.show_add(at, draft.is_some());
        }
        self.holder.set_child(Some(&page.root));
        self.page.replace(Some(page.clone()));
        page
    }

    fn show_instead(&self, page: &adw::StatusPage) {
        self.page.replace(None);
        self.holder.set_child(Some(page));
    }

    fn press(&self, press: Press) {
        let Some(plan) = self.plan() else { return };
        match press {
            Press::Add(key) => {
                let context = &self.shared.context;
                let catalog = context.data.catalog();
                if let Some(draft) = change::draft(plan.by, &key, plan.workflow, &catalog) {
                    context.navigate.new_task(draft);
                }
            }
            Press::Toggle(part, key) => {
                let by = match part {
                    crate::memory::Part::Column => Some(plan.by),
                    crate::memory::Part::Lane => plan.lanes_by,
                };
                if let Some(by) = by {
                    self.remember(|memory| {
                        memory.toggle(part, by, &key);
                    });
                }
                // The button that was pressed is gone.
                self.root.grab_focus();
            }
        }
    }

    /// Changes what is kept per folder, and shows it.
    pub fn remember(&self, change: impl FnOnce(&mut Memory)) {
        let Some(scope) = self.scope.get() else { return };
        if let Some(memory) = self.memory.borrow_mut().as_mut() {
            change(memory);
            memory.save(self.shared.context.data.backend(), scope);
        }
        self.changed();
    }

    fn arrange(&self, arrangement: &serde_json::Value) {
        match Memory::deserialize(arrangement) {
            Ok(saved) => {
                // Also if the memory of this folder is still being read.
                self.memory.borrow_mut().get_or_insert_default();
                self.remember(|memory| *memory = saved);
            }
            Err(error) => tracing::warn!(%error, "a saved view has an unreadable board"),
        }
    }

    fn set_scope(&self, scope: Scope) {
        if self.scope.replace(Some(scope)) == Some(scope) {
            return;
        }
        self.cancel_drag();
        self.stale.set(true);
        self.memory.replace(None);
        self.page.replace(None);
        self.plan.replace(None);
        self.holder.set_child(None::<&gtk::Widget>);
        self.restoring.replace(None);
        self.shared.cursor.replace(None);
        self.follow.set(None);
        self.last.set(Default::default());
        self.needs_cursor.set(self.shared.focused.get());
        self.moved.borrow_mut().clear();
        self.unsettled.set(false);
        self.waiting.borrow_mut().clear();
        self.shared.measurer.forget_many();
        self.hide_notice();
        let (weak, backend) = (self.this.clone(), self.shared.context.data.backend().clone());
        glib::spawn_future_local(async move {
            let memory = Memory::load(&backend, scope).await;
            if let Some(board) = weak.upgrade()
                && board.scope.get() == Some(scope)
                && board.memory.borrow().is_none()
            {
                board.memory.replace(Some(memory));
                board.changed();
            }
        });
    }

    pub fn announce(&self, text: &str) {
        ui_kit::announce(&self.root, text);
    }

    /// Says so when Wrike refused a move. The card is back by then: the data no longer has it.
    fn check_moves(&self) {
        let data = &self.shared.context.data;
        if self.moved.borrow().is_empty() || data.attention() == 0 {
            self.hide_notice();
            return;
        }
        let (weak, reply) = (self.this.clone(), data.backend().attention());
        glib::spawn_future_local(async move {
            let Ok(problems) = reply.await else { return };
            let Some(board) = weak.upgrade() else { return };
            let moved = board.moved.borrow().clone();
            let refused: Vec<(String, String)> = problems
                .into_iter()
                .filter(|item| is_move(&item.edit))
                .filter(|item| item.task.is_some_and(|task| moved.contains(&task)))
                .filter_map(|item| match item.problem {
                    Problem::Rejected { message } => Some((item.task_title, message)),
                    _ => None,
                })
                .collect();
            let text = match refused.as_slice() {
                [] => return board.hide_notice(),
                [(title, reason)] => format!("“{title}” is back where it was. {reason}"),
                [.., (_, reason)] => {
                    format!("{} cards are back where they were. {reason}", refused.len())
                }
            };
            board.notice.show(&text, Some(("Review", "win.view-pending")));
            // Every sync comes by here, and the notice stays until the problem is solved.
            if board.told.replace(text.clone()) != text {
                board.announce(&text);
            }
        });
    }

    fn hide_notice(&self) {
        self.told.take();
        self.notice.hide();
    }
}

fn is_move(edit: &Edit) -> bool {
    matches!(
        edit,
        Edit::SetStatus(..)
            | Edit::SetImportance(..)
            | Edit::SetField(..)
            | Edit::AddAssignee(..)
            | Edit::RemoveAssignee(..)
            | Edit::MoveNextTo { .. }
    )
}

impl View for Handle {
    fn kind(&self) -> ViewKind {
        ViewKind::Board
    }

    fn widget(&self) -> gtk::Widget {
        self.0.root.clone().upcast()
    }

    fn set_scope(&self, scope: Scope) {
        self.0.set_scope(scope);
    }

    fn set_visible(&self, visible: bool) {
        self.0.visible.set(visible);
        if visible {
            self.0.update();
            self.0.reveal_followed();
        } else {
            self.0.cancel_drag();
        }
    }

    fn focus(&self) {
        self.0.root.grab_focus();
        self.0.start_cursor();
    }

    fn toolbar(&self) -> Vec<gtk::Widget> {
        self.0.chips.widgets()
    }

    fn arrangement(&self) -> Option<serde_json::Value> {
        serde_json::to_value(self.0.memory.borrow().as_ref()?).ok()
    }

    fn arrange(&self, arrangement: &serde_json::Value) {
        self.0.arrange(arrangement);
    }

    fn commands(&self) -> Vec<Command> {
        keys::commands(&self.0)
    }

    fn anchor(&self, task: TaskId, property: Property) -> Option<(gtk::Widget, gdk::Rectangle)> {
        let board = &self.0;
        let page = board.page()?;
        let key = board.shared.cursor.borrow().as_ref().map(|(_, key)| key.clone());
        let (place, index) = page.find(task, key.as_ref())?;
        let root = board.root.upcast_ref::<gtk::Widget>();
        let bounds = page.card_bounds(root, place, index)?;
        let value = page.cell(place)?.card(task).and_then(|card| card.place_of(property));
        let bounds = value.map_or(bounds, |value| value.offset_r(bounds.x(), bounds.y()));
        // Scrolling moves the widgets only in the next frame, so add the way they will go.
        let at = |page: &Page| {
            (page.sideways().value(), page.upright(place).map_or(0.0, |up| up.value()))
        };
        let before = at(&page);
        page.reveal(place, index);
        let after = at(&page);
        let bounds = bounds.offset_r((before.0 - after.0) as f32, (before.1 - after.1) as f32);
        let seen = page.root.compute_bounds(root)?.intersection(&bounds)?;
        let rectangle = gdk::Rectangle::new(
            seen.x() as i32,
            seen.y() as i32,
            seen.width() as i32,
            seen.height() as i32,
        );
        Some((root.clone(), rectangle))
    }

    fn position(&self) -> Position {
        let board = &self.0;
        let (Some(scope), Some(page)) = (board.scope.get(), board.page()) else {
            return Position::default();
        };
        let scrolled = page.scrolled();
        // One number cannot say how far every column is scrolled, so that is kept here. It only
        // has to differ from zero, which stands for "never been here".
        let y = scrolled.y.values().copied().fold(0.0, f64::max);
        let position = Position { x: scrolled.x, y };
        let mut kept = board.scrolled.borrow_mut();
        kept.retain(|(of, at, _)| (*of, *at) != (scope, position));
        if kept.len() == MAX_SCROLLED {
            kept.remove(0);
        }
        kept.push((scope, position, scrolled));
        position
    }

    fn restore(&self, position: Position) {
        let board = &self.0;
        let kept = board.scrolled.borrow();
        let kept =
            kept.iter().find(|(of, at, _)| (Some(*of), *at) == (board.scope.get(), position));
        let kept = kept.map(|(.., scrolled)| scrolled.clone());
        let to = kept.unwrap_or(Scrolled { x: position.x, ..Scrolled::default() });
        match board.page().filter(|_| !board.stale.get()) {
            Some(page) => page.scroll_to(&to),
            None => {
                board.restoring.replace(Some(to));
            }
        }
    }
}
