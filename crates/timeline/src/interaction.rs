//! The pointer: hovering, dragging, linking and scrolling at the edges.

use std::collections::HashSet;
use std::time::Duration;

use model::{EditBatch, LinkKind, Schedule, TaskId};

use crate::moves::{self, PendingLink};
use crate::{
    End, Hit, LinkRefusal, Metrics, Plan, Point, Preview, RowId, Rows, Scale, Scene, Span,
    Viewport, check_link, date_of, hit_test, link_kind,
};

/// Everything the pointer acts on. Pass the current state with each input; plans may be patched
/// and views scrolled in the middle of a drag.
#[derive(Clone, Copy, Debug)]
pub struct Stage<'a> {
    pub plan: &'a Plan,
    pub rows: &'a Rows,
    pub scale: Scale,
    pub view: Viewport,
    pub metrics: &'a Metrics,
    /// What is on screen now.
    pub scene: &'a Scene,
    /// Dragging one of these moves all of them. Only read when a drag begins.
    pub selected: &'a HashSet<TaskId>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    Motion {
        at: Point,
        /// Shift is held: a move takes the whole chain along. It may change during the drag.
        shift: bool,
    },
    /// The primary button.
    Press {
        at: Point,
        shift: bool,
    },
    Release {
        at: Point,
        shift: bool,
    },
    /// The pointer left the timeline.
    Leave,
    Escape,
    /// The plan or the view changed below a resting pointer.
    Refresh,
}

/// What the widget has to do after an input.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reaction {
    /// The hover, the preview or both changed.
    pub redraw: bool,
    /// Submit this.
    pub edits: Option<EditBatch>,
    /// The preview that led to `edits`, to announce it.
    pub done: Option<Preview>,
    /// Tell the user why nothing happened.
    pub refused: Option<LinkRefusal>,
    /// The button was pressed and released without dragging: select or open this.
    pub clicked: Option<Hit>,
    /// A drag ended without a change.
    pub canceled: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Cursor {
    #[default]
    Default,
    Pointer,
    Grab,
    Grabbing,
    Resize,
    Crosshair,
    NotAllowed,
}

impl Cursor {
    /// The name in the CSS and GTK cursor sets.
    pub fn name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Pointer => "pointer",
            Self::Grab => "grab",
            Self::Grabbing => "grabbing",
            Self::Resize => "ew-resize",
            Self::Crosshair => "crosshair",
            Self::NotAllowed => "not-allowed",
        }
    }
}

/// Pixels to scroll by now.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scroll {
    pub x: f64,
    pub y: f64,
}

/// Fastest scrolling at the edges, in pixels per second.
const SCROLL_SPEED: f64 = 1_200.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    Move(TaskId),
    Resize(TaskId, End),
    Schedule(TaskId),
    /// The row says which one of several bars of the task the line starts at.
    Link(TaskId, End, RowId),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum State {
    #[default]
    Idle,
    Pressed {
        at: Point,
        /// The date that was grabbed. Dates and not pixels, because the view can scroll.
        day: f64,
        hit: Hit,
    },
    Dragging {
        drag: Drag,
        day: f64,
    },
    /// The button is still down after Escape, or it was pressed on something that cannot move.
    Spent,
}

/// Turns pointer input into previews and edits. Holds no dates of its own: every preview is
/// worked out again from the current plan.
#[derive(Clone, Debug, Default)]
pub struct Interaction {
    state: State,
    pointer: Option<(Point, bool)>,
    hover: Option<Hit>,
    preview: Option<Preview>,
    /// What moves with the dragged bar. Stays the same until the button is released, even if the
    /// selection changes.
    group: Vec<TaskId>,
}

impl Interaction {
    pub fn new() -> Self {
        Self::default()
    }

    /// What the pointer rests on. `None` during a drag.
    pub fn hover(&self) -> Option<Hit> {
        self.hover
    }

    /// Pass this to [`crate::layout`] to draw the drag.
    pub fn preview(&self) -> Option<&Preview> {
        self.preview.as_ref()
    }

    pub fn is_dragging(&self) -> bool {
        matches!(self.state, State::Dragging { .. })
    }

    pub fn cursor(&self) -> Cursor {
        if let State::Dragging { drag, .. } = self.state {
            let refused = self
                .preview
                .as_ref()
                .and_then(|p| p.link)
                .is_some_and(|l| matches!(l.verdict, Some(Err(_))));
            return match drag {
                Drag::Move(_) => Cursor::Grabbing,
                Drag::Resize(..) => Cursor::Resize,
                Drag::Link(..) if refused => Cursor::NotAllowed,
                Drag::Schedule(_) | Drag::Link(..) => Cursor::Crosshair,
            };
        }
        match self.hover {
            Some(Hit::Handle { .. }) => Cursor::Crosshair,
            Some(Hit::Edge { .. }) => Cursor::Resize,
            Some(Hit::Bar { item: crate::Item::Task(_), .. }) => Cursor::Grab,
            Some(Hit::Bar { .. } | Hit::Link(_) | Hit::Signpost { .. }) => Cursor::Pointer,
            Some(Hit::Row(_) | Hit::Empty) | None => Cursor::Default,
        }
    }

    pub fn handle(&mut self, stage: &Stage<'_>, input: Input) -> Reaction {
        match input {
            Input::Motion { at, shift } => {
                self.pointer = Some((at, shift));
                self.follow(stage)
            }
            Input::Refresh => self.follow(stage),
            Input::Press { at, shift } => {
                self.pointer = Some((at, shift));
                // Also after a drag was canceled and its release never came.
                if !self.is_dragging() {
                    let hit = stage.hit(at);
                    self.state = State::Pressed { at, day: stage.scale.day_at(at.x), hit };
                }
                Reaction::default()
            }
            Input::Release { at, shift } => {
                self.pointer = Some((at, shift));
                self.release(stage)
            }
            Input::Escape => match self.state {
                State::Idle | State::Spent => Reaction::default(),
                State::Pressed { .. } | State::Dragging { .. } => self.cancel(State::Spent),
            },
            Input::Leave => {
                if self.state != State::Idle {
                    return Reaction::default(); // A drag may leave the window and come back.
                }
                self.pointer = None;
                Reaction { redraw: self.hover.take().is_some(), ..Reaction::default() }
            }
        }
    }

    /// Call for each frame during a drag. Scroll by the result, lay out again and send
    /// [`Input::Refresh`]. The speed grows with the distance past the inner edge.
    pub fn scroll(&self, stage: &Stage<'_>, elapsed: Duration) -> Option<Scroll> {
        let State::Dragging { drag, .. } = self.state else { return None };
        let (at, _) = self.pointer?;
        let speed = |at: f64, size: f64| {
            let edge = stage.metrics.scroll_edge.min(size / 4.0).max(1.0);
            let past = if at < edge { at - edge } else { (at - (size - edge)).max(0.0) };
            (past / edge).clamp(-1.0, 1.0) * SCROLL_SPEED * elapsed.as_secs_f64().min(0.1)
        };
        let mut scroll = Scroll { x: speed(at.x, stage.view.width), y: 0.0 };
        // Moving a bar stays in its row; only a link can go to a row out of view.
        if matches!(drag, Drag::Link(..)) {
            let all = stage.rows.len() as f64 * stage.metrics.row_height;
            let lowest = (all - stage.view.height).max(0.0);
            let target = stage.view.scroll + speed(at.y, stage.view.height);
            scroll.y = target.clamp(0.0, lowest) - stage.view.scroll.clamp(0.0, lowest);
        }
        (scroll != Scroll::default()).then_some(scroll)
    }

    fn follow(&mut self, stage: &Stage<'_>) -> Reaction {
        let Some((at, shift)) = self.pointer else { return Reaction::default() };
        if let State::Pressed { at: from, day, hit } = self.state {
            if (at.x - from.x).hypot(at.y - from.y) < stage.metrics.drag_threshold {
                return Reaction::default();
            }
            self.group.clear();
            self.state = match stage.drag(hit) {
                Some(drag) => {
                    if let Drag::Move(task) = drag
                        && stage.selected.contains(&task)
                    {
                        self.group.extend(stage.selected);
                        self.group.sort_unstable();
                    }
                    State::Dragging { drag, day }
                }
                None => State::Spent,
            };
            self.hover = None;
        }
        match self.state {
            State::Dragging { drag, day } => match stage.preview(drag, &self.group, day, at, shift)
            {
                Some(preview) => {
                    let redraw = self.preview.as_ref() != Some(&preview);
                    self.preview = Some(preview);
                    Reaction { redraw, ..Reaction::default() }
                }
                // A sync removed the task or its dates.
                None => self.cancel(State::Spent),
            },
            State::Idle => {
                let hover = Some(stage.hit(at));
                let redraw = self.hover != hover;
                self.hover = hover;
                Reaction { redraw, ..Reaction::default() }
            }
            State::Pressed { .. } | State::Spent => Reaction::default(),
        }
    }

    fn release(&mut self, stage: &Stage<'_>) -> Reaction {
        let mut reaction = self.follow(stage);
        let state = std::mem::take(&mut self.state);
        match state {
            State::Pressed { hit, .. } => reaction.clicked = Some(hit),
            State::Dragging { .. } => {
                if let Some(preview) = self.preview.take() {
                    reaction.edits = preview.batch(stage.plan);
                    reaction.refused = preview.link.and_then(|l| l.verdict?.err());
                    reaction.canceled = reaction.edits.is_none();
                    reaction.done = reaction.edits.is_some().then_some(preview);
                }
                reaction.redraw = true;
            }
            State::Idle | State::Spent => {}
        }
        reaction
    }

    fn cancel(&mut self, next: State) -> Reaction {
        let dragging = self.is_dragging();
        self.state = next;
        self.preview = None;
        Reaction { redraw: dragging, canceled: dragging, ..Reaction::default() }
    }
}

impl Stage<'_> {
    fn hit(&self, at: Point) -> Hit {
        hit_test(self.scene, self.rows, self.view, self.metrics, at)
    }

    /// What dragging from here does. `None` if it cannot be dragged.
    fn drag(&self, hit: Hit) -> Option<Drag> {
        match hit {
            Hit::Handle { row, task, end } => Some(Drag::Link(task, end, self.rows.get(row)?.id)),
            Hit::Edge { task, end, .. } => Some(Drag::Resize(task, end)),
            Hit::Bar { item: crate::Item::Task(task), .. } => Some(Drag::Move(task)),
            Hit::Row(row) => {
                let task = self.rows.get(row)?.task()?;
                let unscheduled =
                    matches!(self.plan.task(task)?.schedule, Schedule::Backlog { .. });
                unscheduled.then_some(Drag::Schedule(task))
            }
            Hit::Bar { .. } | Hit::Link(_) | Hit::Signpost { .. } | Hit::Empty => None,
        }
    }

    fn preview(
        &self,
        drag: Drag,
        group: &[TaskId],
        grabbed: f64,
        at: Point,
        shift: bool,
    ) -> Option<Preview> {
        let pointer = self.scale.day_at(at.x);
        let moved = (pointer - grabbed).round() as i32;
        match drag {
            Drag::Move(task) => moves::drag_by(self.plan, task, group, moved, shift),
            Drag::Resize(task, end) => {
                let schedule = self.plan.task(task)?.schedule;
                let Some(Span::Bar(days)) = Span::of(&schedule) else { return None };
                let from = if end == End::Start { days.start } else { days.end - 1 };
                let to = date_of(from.saturating_add(moved));
                let to = self.plan.calendar().snap(&schedule, date_of(from), to);
                moves::resize(self.plan, task, end, to)
            }
            Drag::Schedule(task) => {
                let Schedule::Backlog { .. } = self.plan.task(task)?.schedule else { return None };
                let day = |at: f64| date_of(at.floor() as i32);
                moves::schedule(self.plan, task, day(grabbed), day(pointer))
            }
            Drag::Link(task, end, id) => {
                let row = self.rows.position(id)?;
                let bar = self.scene.bars.iter().find(|b| b.row == row);
                let handle = bar.and_then(|b| b.handles[usize::from(end == End::Finish)]);
                let span = Span::of(&self.plan.task(task)?.schedule);
                // Scrolled out of view: keep the line attached to where the bar is.
                let from = handle.unwrap_or_else(|| {
                    let day = span.map(Span::days).map_or(grabbed, |d| {
                        f64::from(if end == End::Start { d.start } else { d.end })
                    });
                    let y = (row as f64 + 0.5) * self.metrics.row_height - self.view.scroll;
                    Point { x: self.scale.x_of(day), y }
                });
                Some(Preview::linking(task, self.pending_link(task, end, from, at)))
            }
        }
    }

    fn pending_link(&self, task: TaskId, end: End, from: Point, at: Point) -> PendingLink {
        let hit = self.hit(at);
        let mut link = PendingLink { end, line: [from, at], target: None, verdict: None };
        let other = match hit {
            // Only the dot beside a bar means its end. Anywhere on the bar means "this comes
            // next", which is what nearly every link says.
            Hit::Handle { task, end, .. } => Some((task, end)),
            Hit::Edge { task, .. } | Hit::Bar { item: crate::Item::Task(task), .. } => {
                Some((task, End::Start))
            }
            // Explain why an unscheduled task cannot be linked, but let go quietly elsewhere.
            Hit::Row(row) => {
                let task = self.rows.get(row).and_then(crate::Row::task);
                task.filter(|t| self.plan.task(*t).is_some_and(|t| t.schedule.span().is_none()))
                    .map(|task| (task, End::Start))
            }
            Hit::Bar { .. } | Hit::Link(_) | Hit::Signpost { .. } | Hit::Empty => None,
        };
        let Some((other, mut other_end)) = other.filter(|o| o.0 != task) else { return link };
        if self.plan.task(other).is_some_and(|t| t.schedule.is_milestone()) {
            other_end = End::Finish; // The only end it has.
        }
        let kind: LinkKind = link_kind(end, other_end);
        link.target = Some((other, other_end));
        link.verdict = Some(check_link(self.plan, task, other, kind).map(|()| kind));
        link
    }
}
