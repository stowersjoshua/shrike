use std::time::Duration;

use jiff::civil::Date;
use model::{Edit, LinkKind, Schedule, TaskId, TaskPatch};
use proptest::prelude::*;
use timeline::{
    Change, Command, Cursor, End, Hit, Input, Interaction, LinkRefusal, Point, Preview, Reaction,
    Role, check_link, nudge,
};

use crate::fixture::{
    ACTIVE, CANCELED, DEFERRED, DONE, Screen, TaskExt, day, harbor_drone, link, milestone, plan,
    planned, task,
};

const FS: LinkKind = LinkKind::FinishToStart;

/// Survey, Report and a review milestone in a chain, one task before it, one unscheduled and one
/// that is done.
fn screen() -> Screen {
    let tasks = vec![
        task(1, "Survey", planned((1, 11), (1, 13))),
        task(2, "Report", planned((1, 14), (1, 15))),
        task(3, "Review", milestone(1, 19)),
        task(4, "Permit", planned((1, 5), (1, 6))),
        task(5, "Notes", Schedule::UNSCHEDULED),
        task(6, "Archive", planned((1, 18), (1, 19))).status(DONE),
    ];
    let links = vec![
        link(1, 1, 2, FS, 0),
        link(2, 2, 3, LinkKind::FinishToFinish, 0),
        link(3, 4, 1, FS, 0),
        link(4, 2, 6, FS, 0),
    ];
    Screen::new(plan(tasks, links))
}

/// A pointer with a held button, driven like a widget would.
struct Pointer {
    interaction: Interaction,
    at: Point,
    shift: bool,
}

impl Pointer {
    fn press(screen: &Screen, at: Point) -> Self {
        let mut interaction = Interaction::new();
        interaction.handle(&screen.stage(), Input::Motion { at, shift: false });
        interaction.handle(&screen.stage(), Input::Press { at, shift: false });
        Self { interaction, at, shift: false }
    }

    fn shift(mut self) -> Self {
        self.shift = true;
        self
    }

    fn to(mut self, screen: &mut Screen, at: Point) -> Self {
        self.at = at;
        self.interaction.handle(&screen.stage(), Input::Motion { at, shift: self.shift });
        screen.draw(self.interaction.preview());
        self
    }

    fn days(self, screen: &mut Screen, days: f64) -> Self {
        let x = self.at.x + days * screen.scale.pixels_per_day();
        let at = Point { x, ..self.at };
        self.to(screen, at)
    }

    fn preview(&self) -> &Preview {
        self.interaction.preview().unwrap()
    }

    fn release(mut self, screen: &Screen) -> Reaction {
        let release = Input::Release { at: self.at, shift: self.shift };
        self.interaction.handle(&screen.stage(), release)
    }
}

fn dates(schedule: &Schedule) -> (Date, Date) {
    schedule.span().unwrap()
}

fn preview_dates(preview: &Preview, id: i64) -> Option<(Date, Date)> {
    preview.schedule(TaskId(id)).map(dates)
}

fn edited(reaction: &Reaction) -> Vec<(i64, Date, Date)> {
    let edits = reaction.edits.iter().flat_map(|b| &b.edits);
    edits
        .map(|edit| match edit {
            Edit::SetSchedule(id, schedule) => (id.0, dates(schedule).0, dates(schedule).1),
            other => panic!("unexpected {other:?}"),
        })
        .collect()
}

#[test]
fn cap_gantt_edit__move_snaps_to_working_days_and_keeps_the_duration() {
    let mut screen = screen();
    let start = screen.at(1, day(1, 12));
    // Four days later is a Friday: three working days end on Tuesday.
    let pointer = Pointer::press(&screen, start).days(&mut screen, 4.1);
    assert_eq!(pointer.interaction.cursor(), Cursor::Grabbing);
    assert_eq!(preview_dates(pointer.preview(), 1), Some((day(1, 15), day(1, 19))));
    // Five days later is a Saturday, which becomes Monday.
    let pointer = pointer.days(&mut screen, 1.0);
    assert_eq!(preview_dates(pointer.preview(), 1), Some((day(1, 18), day(1, 20))));
    let bar = screen.scene.bars.iter().find(|b| b.task() == Some(TaskId(1))).unwrap();
    assert!(bar.preview);
    assert_eq!(bar.rect.x, screen.scale.x_of(f64::from(timeline::day_number(day(1, 18)))));

    let reaction = pointer.release(&screen);
    assert_eq!(edited(&reaction), [(1, day(1, 18), day(1, 20))]);
    assert_eq!(reaction.edits.unwrap().label, "Move “Survey”");
}

#[test]
fn cap_gantt_edit__move_back_from_a_monday_snaps_to_friday() {
    // The 18th is a Monday.
    let tasks = vec![task(1, "Survey", planned((1, 18), (1, 19))), task(2, "Go", milestone(1, 18))];
    let mut screen = Screen::new(plan(tasks, Vec::new()));
    for days in [-1.0, -2.0, -3.0] {
        let at = screen.at(1, day(1, 18));
        let pointer = Pointer::press(&screen, at).days(&mut screen, days);
        assert_eq!(edited(&pointer.release(&screen)), [(1, day(1, 15), day(1, 18))]);
        screen.draw(None);
        let at = screen.at(2, day(1, 18));
        let pointer = Pointer::press(&screen, at).days(&mut screen, days);
        assert_eq!(edited(&pointer.release(&screen)), [(2, day(1, 15), day(1, 15))]);
        screen.draw(None);
    }
}

#[test]
fn cap_gantt_edit__resize_snaps_in_the_direction_of_the_drag() {
    let tasks = vec![task(1, "Survey", planned((1, 11), (1, 18)))];
    let mut screen = Screen::new(plan(tasks, Vec::new()));
    let bar = screen.scene.bars[0].rect;
    let grab = |x: f64| Point { x, y: bar.middle() };
    let due = Pointer::press(&screen, grab(bar.right() - 2.0)).days(&mut screen, -1.0);
    assert_eq!(edited(&due.release(&screen)), [(1, day(1, 11), day(1, 15))]);
    screen.draw(None);
    let start = Pointer::press(&screen, grab(bar.x + 2.0)).days(&mut screen, -1.0);
    assert_eq!(edited(&start.release(&screen)), [(1, day(1, 8), day(1, 18))]);
}

#[test]
fn the_conflict_mark_follows_the_dates_of_the_drag() {
    // The report starts after the survey, and a milestone never moves by itself.
    let mut screen = screen();
    let conflicts = |screen: &Screen| -> Vec<i64> {
        screen.scene.links.iter().filter(|l| l.conflict).map(|l| l.link.0).collect()
    };
    assert_eq!(conflicts(&screen), [0; 0]);
    let at = screen.at(2, day(1, 14));
    let pointer = Pointer::press(&screen, at).days(&mut screen, 7.0);
    assert_eq!(conflicts(&screen), [2]);
    // Moved before its predecessor instead.
    let pointer = pointer.days(&mut screen, -14.0);
    assert_eq!(conflicts(&screen), [1]);
    // The estimate of a dependent keeps its link intact.
    screen.draw(None);
    drop(pointer);
    let at = screen.at(1, day(1, 12));
    Pointer::press(&screen, at).days(&mut screen, 1.0);
    assert_eq!(conflicts(&screen), [0; 0]);
}

#[test]
fn cap_gantt_edit__server_dates_dependents_are_estimated_but_never_sent() {
    let mut screen = screen();
    let at = screen.at(1, day(1, 12));
    let pointer = Pointer::press(&screen, at).days(&mut screen, 1.0);
    let preview = pointer.preview();
    assert_eq!(preview.may_move(), [TaskId(2)]);
    let report = preview.change_of(TaskId(2)).unwrap();
    assert_eq!((dates(&report.to), report.role), ((day(1, 15), day(1, 18)), Role::Estimate));
    // The milestone stays, and the completed task does not move.
    assert_eq!(preview_dates(preview, 3), None);
    assert_eq!(preview_dates(preview, 6), None);
    assert_eq!(edited(&pointer.release(&screen)), [(1, day(1, 12), day(1, 14))]);

    // Back to Friday: the dependent may follow, but nothing forces it to.
    screen.draw(None);
    let pointer = Pointer::press(&screen, at).days(&mut screen, -3.0);
    assert_eq!(pointer.preview().may_move(), [TaskId(2)]);
    assert_eq!(preview_dates(pointer.preview(), 2), None);
}

#[test]
fn a_drag_that_ends_where_it_began_changes_nothing() {
    let mut screen = screen();
    let at = screen.at(1, day(1, 12));
    let pointer = Pointer::press(&screen, at).days(&mut screen, 3.0).days(&mut screen, -3.0);
    let reaction = pointer.release(&screen);
    assert_eq!(reaction.edits, None);
    assert!(reaction.canceled);
}

#[test]
fn a_click_is_not_a_drag() {
    let mut screen = screen();
    let at = screen.at(1, day(1, 12));
    let pointer = Pointer::press(&screen, at).days(&mut screen, 0.2);
    assert!(!pointer.interaction.is_dragging());
    let reaction = pointer.release(&screen);
    assert!(matches!(reaction.clicked, Some(Hit::Bar { .. })));
    assert_eq!(reaction.edits, None);
}

#[test]
fn cap_gantt_edit__cancel_with_escape_changes_nothing() {
    let mut screen = screen();
    let at = screen.at(1, day(1, 12));
    let mut pointer = Pointer::press(&screen, at).days(&mut screen, 4.0);
    let reaction = pointer.interaction.handle(&screen.stage(), Input::Escape);
    assert!(reaction.canceled && reaction.redraw);
    assert_eq!(pointer.interaction.preview(), None);
    // The button is still down: moving on must not start again.
    let mut pointer = pointer.days(&mut screen, 2.0);
    assert_eq!(pointer.interaction.preview(), None);
    // A new press works even if the release got lost with the grab.
    let lost = pointer.interaction.clone();
    pointer.interaction.handle(&screen.stage(), Input::Press { at, shift: false });
    pointer.at = at;
    let mut pointer = pointer.days(&mut screen, 2.0);
    assert!(pointer.interaction.is_dragging());
    pointer.interaction = lost;
    let reaction = pointer.release(&screen);
    assert_eq!((reaction.edits, reaction.clicked), (None, None));
}

#[test]
fn cap_gantt_edit__resize_changes_one_end() {
    let mut screen = screen();
    let edge = |screen: &Screen, finish: bool| {
        let bar = screen.scene.bars.iter().find(|b| b.task() == Some(TaskId(1))).unwrap();
        let x = if finish { bar.rect.right() - 2.0 } else { bar.rect.x + 2.0 };
        Point { x, y: bar.rect.middle() }
    };
    let pointer = Pointer::press(&screen, edge(&screen, true)).days(&mut screen, 1.0);
    assert_eq!(pointer.interaction.cursor(), Cursor::Resize);
    let reaction = pointer.release(&screen);
    assert_eq!(edited(&reaction), [(1, day(1, 11), day(1, 14))]);
    let batch = reaction.edits.unwrap();
    assert_eq!(batch.label, "Change due date of “Survey”");
    let Edit::SetSchedule(_, schedule) = batch.edits[0] else { panic!() };
    assert_eq!(schedule.duration(), Some(4 * 480));

    screen.draw(None);
    let pointer = Pointer::press(&screen, edge(&screen, false)).days(&mut screen, 9.0);
    assert_eq!(edited(&pointer.release(&screen)), [(1, day(1, 13), day(1, 13))]);
}

proptest! {
    #[test]
    fn cap_gantt_edit__resize_never_crosses(
        start in 1..=20i8,
        length in 0..=8i8,
        finish in any::<bool>(),
        path in prop::collection::vec(-40.0..40.0, 1..6),
    ) {
        let schedule = planned((1, start), (1, start + length));
        let mut screen = Screen::new(plan(vec![task(1, "Survey", schedule)], Vec::new()));
        screen.scale = screen.scale.zoom_to(30.0, 0.0).scroll_by(-200.0);
        screen.draw(None);
        let bar = screen.scene.bars.iter().find(|b| b.task().is_some()).unwrap();
        let x = if finish { bar.rect.right() - 1.0 } else { bar.rect.x + 1.0 };
        let mut pointer = Pointer::press(&screen, Point { x, y: bar.rect.middle() });
        let (first, last) = dates(&schedule);
        for days in path {
            pointer = pointer.days(&mut screen, days);
            let Some(preview) = pointer.interaction.preview() else { continue };
            let (a, b) = preview_dates(preview, 1).unwrap_or((first, last));
            prop_assert!(a <= b);
            let kept = if finish { a == first } else { b == last };
            prop_assert!(kept);
        }
    }
}

#[test]
fn dragging_across_an_empty_row_schedules_the_task() {
    let mut screen = screen();
    // From right to left, from a Tuesday back to a Saturday.
    let (from, to) = (screen.at(5, day(1, 19)), screen.at(5, day(1, 16)));
    let pointer = Pointer::press(&screen, from).to(&mut screen, to);
    assert_eq!(pointer.preview().change, Change::Schedule);
    let reaction = pointer.release(&screen);
    assert_eq!(edited(&reaction), [(5, day(1, 18), day(1, 19))]);
    assert_eq!(reaction.edits.unwrap().label, "Schedule “Notes”");

    // The empty part of a row that has a bar does nothing.
    screen.draw(None);
    let (from, to) = (screen.at(1, day(1, 25)), screen.at(1, day(1, 27)));
    let reaction = Pointer::press(&screen, from).to(&mut screen, to).release(&screen);
    assert_eq!((reaction.edits, reaction.clicked), (None, None));
}

#[test]
fn shift_moves_the_whole_active_chain_and_keeps_its_gaps() {
    let mut screen = screen();
    let at = screen.at(1, day(1, 12));
    let pointer = Pointer::press(&screen, at).shift().days(&mut screen, 7.0);
    assert_eq!(pointer.preview().change, Change::Chain);
    let reaction = pointer.release(&screen);
    // Five working days for all: the milestone and the task before it too, but not the done one.
    // Predecessors are sent first.
    assert_eq!(
        edited(&reaction),
        [
            (4, day(1, 12), day(1, 13)),
            (1, day(1, 18), day(1, 20)),
            (2, day(1, 21), day(1, 22)),
            (3, day(1, 26), day(1, 26)),
        ]
    );
    assert_eq!(reaction.edits.unwrap().label, "Move 4 tasks");
}

fn drag_link(screen: &mut Screen, from: i64, end: End, to: Point) -> Pointer {
    let bar = screen.scene.bars.iter().find(|b| b.task() == Some(TaskId(from))).unwrap();
    let handle = bar.handles[usize::from(end == End::Finish)].unwrap();
    Pointer::press(screen, handle).to(screen, to)
}

#[test]
fn cap_gantt_edit__link_kind_follows_the_two_ends() {
    let tasks = vec![
        task(1, "Survey", planned((1, 6), (1, 13))),
        task(2, "Report", planned((1, 18), (1, 26))),
        task(3, "Review", milestone(1, 29)),
    ];
    let mut screen = Screen::new(plan(tasks, Vec::new()));
    let (first, last) = (day(1, 19), day(1, 25));
    let cases = [
        (End::Finish, 2, first, LinkKind::FinishToStart),
        (End::Start, 2, first, LinkKind::StartToStart),
        // The right half and the edge of the bar are still the bar, not its finish.
        (End::Finish, 2, last, LinkKind::FinishToStart),
        (End::Start, 2, last, LinkKind::StartToStart),
        // A milestone has only one end, wherever the pointer is.
        (End::Finish, 3, day(1, 29), LinkKind::FinishToFinish),
    ];
    let on_bars = cases.map(|(end, to, on, kind)| (end, to, screen.at(to, on), kind));
    let bar = screen.scene.bars.iter().find(|b| b.task() == Some(TaskId(2))).unwrap();
    let edge = Point { x: bar.rect.right() - 1.0, y: bar.rect.middle() };
    let [start, finish] = bar.handles.map(Option::unwrap);
    let on_ends = [
        (End::Finish, 2, edge, LinkKind::FinishToStart),
        (End::Finish, 2, start, LinkKind::FinishToStart),
        (End::Finish, 2, finish, LinkKind::FinishToFinish),
        (End::Start, 2, finish, LinkKind::StartToFinish),
    ];
    for (end, to, target, kind) in on_bars.into_iter().chain(on_ends) {
        let pointer = drag_link(&mut screen, 1, end, target);
        assert_eq!(pointer.interaction.cursor(), Cursor::Crosshair);
        let batch = pointer.release(&screen).edits.unwrap();
        let (predecessor, successor) = (TaskId(1), TaskId(to));
        assert_eq!(batch.edits, [Edit::AddLink { predecessor, successor, kind, lag: 0 }]);
    }
}

#[test]
fn cap_gantt_edit__link_that_forms_a_cycle_is_refused() {
    let mut screen = screen();
    let target = screen.at(4, day(1, 5));
    let pointer = drag_link(&mut screen, 2, End::Finish, target);
    assert_eq!(pointer.interaction.cursor(), Cursor::NotAllowed);
    let reaction = pointer.release(&screen);
    assert_eq!(reaction.edits, None);
    let refusal = reaction.refused.unwrap();
    assert_eq!(refusal, LinkRefusal::Cycle { predecessor: TaskId(2), successor: TaskId(4) });
    assert_eq!(
        refusal.message(&screen.plan),
        "“Report” already waits for “Permit”. Remove a link between them first."
    );
}

#[test]
fn links_that_wrike_forbids_are_refused_with_a_reason() {
    let dates = planned((1, 4), (1, 8));
    let tasks = vec![
        task(1, "Active", dates),
        task(2, "Milestone", milestone(1, 12)),
        task(3, "Unscheduled", Schedule::UNSCHEDULED),
        task(4, "Done", dates).status(DONE),
        task(5, "Dropped", dates).status(CANCELED),
        task(6, "On hold", dates).status(DEFERRED),
        task(7, "Other", dates).status(ACTIVE),
    ];
    let plan = plan(tasks, vec![link(1, 1, 7, FS, 0)]);
    let check = |a, b, kind| check_link(&plan, TaskId(a), TaskId(b), kind).err();
    use LinkKind::{FinishToFinish as FF, StartToFinish as SF, StartToStart as SS};
    use LinkRefusal as R;

    // The table of docs/research/wrike-api.md, section 8.
    assert_eq!(check(2, 7, FS), None);
    assert_eq!(check(2, 7, FF), None);
    assert_eq!(check(2, 7, SS), Some(R::MilestoneStart(TaskId(2))));
    assert_eq!(check(2, 7, SF), Some(R::MilestoneStart(TaskId(2))));
    assert_eq!(check(1, 2, FF), None);
    assert_eq!(check(1, 2, SF), None);
    assert_eq!(check(1, 2, FS), Some(R::MilestoneStart(TaskId(2))));
    assert_eq!(check(1, 2, SS), Some(R::MilestoneStart(TaskId(2))));
    for kind in [FS, SS, FF, SF] {
        assert_eq!(check(1, 3, kind), Some(R::Unscheduled(TaskId(3))));
        assert_eq!(check(3, 1, kind), Some(R::Unscheduled(TaskId(3))));
    }
    assert_eq!(check(4, 1, FS), None);
    assert_eq!(check(1, 4, FS), Some(R::CompletedSuccessor(TaskId(4))));
    assert_eq!(check(5, 1, FS), Some(R::Inactive(TaskId(5))));
    assert_eq!(check(1, 6, FS), Some(R::Inactive(TaskId(6))));
    assert_eq!(check(1, 1, FS), Some(R::SameTask));
    assert_eq!(check(1, 7, SS), Some(R::AlreadyLinked));
    assert_eq!(check(1, 99, FS), Some(R::Gone));
}

#[test]
fn a_link_dropped_on_nothing_is_forgotten_and_on_an_unscheduled_row_explained() {
    let mut screen = screen();
    let nowhere = screen.at(1, day(1, 25));
    let reaction = drag_link(&mut screen, 2, End::Finish, nowhere).release(&screen);
    assert_eq!((reaction.edits, reaction.refused), (None, None));
    assert!(reaction.canceled);

    let row = screen.at(5, day(1, 25));
    let reaction = drag_link(&mut screen, 2, End::Finish, row).release(&screen);
    assert_eq!(reaction.refused, Some(LinkRefusal::Unscheduled(TaskId(5))));
}

#[test]
fn dragging_near_a_side_scrolls_and_the_bar_follows_the_pointer() {
    let mut screen = screen();
    let at = screen.at(1, day(1, 12));
    let mut pointer = Pointer::press(&screen, at);
    assert_eq!(pointer.interaction.scroll(&screen.stage(), Duration::from_millis(16)), None);
    pointer = pointer.to(&mut screen, Point { x: 795.0, y: at.y });
    let before = preview_dates(pointer.preview(), 1).unwrap().0;
    for _ in 0..60 {
        let step = pointer.interaction.scroll(&screen.stage(), Duration::from_millis(16));
        let step = step.unwrap();
        assert!(step.x > 0.0 && step.y == 0.0);
        screen.scale = screen.scale.scroll_by(step.x);
        pointer.interaction.handle(&screen.stage(), Input::Refresh);
        screen.draw(pointer.interaction.preview());
    }
    let after = preview_dates(pointer.preview(), 1).unwrap().0;
    assert!(after > before);
    // The pointer still holds the bar near the day it grabbed, give or take a weekend.
    let bar = screen.scene.bars.iter().find(|b| b.task() == Some(TaskId(1))).unwrap();
    assert!((bar.rect.x - 795.0).abs() < 5.0 * 16.0);
    // In the middle of the view it stops.
    let middle = Point { x: 400.0, y: at.y };
    let pointer = pointer.to(&mut screen, middle);
    assert_eq!(pointer.interaction.scroll(&screen.stage(), Duration::from_millis(16)), None);
}

#[test]
fn a_link_drag_scrolls_to_rows_out_of_view_and_stops_at_the_end() {
    let tasks = (1..=40).map(|id| task(id, "Survey", planned((1, 11), (1, 13)))).collect();
    let mut screen = Screen::new(plan(tasks, Vec::new()));
    let mut pointer = drag_link(&mut screen, 1, End::Finish, Point { x: 300.0, y: 399.0 });
    while let Some(step) = pointer.interaction.scroll(&screen.stage(), Duration::from_millis(50)) {
        assert!(step.y > 0.0);
        screen.view.scroll += step.y;
        pointer.interaction.handle(&screen.stage(), Input::Refresh);
        screen.draw(pointer.interaction.preview());
    }
    assert_eq!(screen.view.scroll, screen.rows.len() as f64 * 28.0 - 400.0);
    // The line still starts at the first task, now above the view.
    let line = pointer.preview().link.unwrap().line;
    assert!(line[0].y < 0.0);
    let target = screen.at(40, day(1, 11));
    let batch = pointer.to(&mut screen, target).release(&screen).edits.unwrap();
    assert!(matches!(batch.edits[0], Edit::AddLink { successor: TaskId(40), .. }));
}

#[test]
fn a_sync_during_a_drag_is_respected() {
    let mut screen = screen();
    let at = screen.at(1, day(1, 12));
    let mut pointer = Pointer::press(&screen, at).days(&mut screen, 1.0);
    // A colleague moves the task a week later: the drag applies to the new dates.
    let moved = task(1, "Survey", planned((1, 18), (1, 20)));
    let patch = TaskPatch { generation: 2, present: vec![moved], ..TaskPatch::default() };
    screen.plan.apply(patch);
    pointer.interaction.handle(&screen.stage(), Input::Refresh);
    assert_eq!(preview_dates(pointer.preview(), 1), Some((day(1, 19), day(1, 21))));
    // Then it is deleted.
    let gone = TaskPatch { generation: 3, absent: vec![TaskId(1)], ..TaskPatch::default() };
    screen.plan.apply(gone);
    let reaction = pointer.interaction.handle(&screen.stage(), Input::Refresh);
    assert!(reaction.canceled);
    assert_eq!(pointer.release(&screen).edits, None);
}

#[test]
fn hovering_reports_changes_and_picks_the_cursor() {
    let screen = screen();
    let mut interaction = Interaction::new();
    let motion = |at| Input::Motion { at, shift: false };
    let bar = screen.at(1, day(1, 12));
    assert!(interaction.handle(&screen.stage(), motion(bar)).redraw);
    assert_eq!(interaction.cursor(), Cursor::Grab);
    assert!(!interaction.handle(&screen.stage(), motion(bar)).redraw);
    assert!(interaction.handle(&screen.stage(), Input::Leave).redraw);
    assert_eq!((interaction.hover(), interaction.cursor()), (None, Cursor::Default));
}

#[test]
fn cap_gantt_edit__keyboard_moves_by_working_days() {
    let set = harbor_drone();
    let plan = plan(set.tasks, set.links);
    let result = |id, command| {
        let preview = nudge(&plan, TaskId(id), command)?;
        let batch = preview.batch(&plan)?;
        assert_eq!(batch.edits.len(), 1);
        preview_dates(&preview, id)
    };
    // From Monday to Friday, one day on: Tuesday to Monday.
    assert_eq!(result(1, Command::Move(1)), Some((day(1, 5), day(1, 11))));
    assert_eq!(result(1, Command::Move(-1)), Some((day(1, 1), day(1, 7))));
    assert_eq!(result(1, Command::Due(1)), Some((day(1, 4), day(1, 11))));
    assert_eq!(result(1, Command::Due(-9)), Some((day(1, 4), day(1, 4))));
    // A milestone on a Friday.
    assert_eq!(result(3, Command::Move(1)), Some((day(2, 1), day(2, 1))));
    assert_eq!(result(3, Command::Due(1)), Some((day(2, 1), day(2, 1))));
    assert_eq!(result(1, Command::Move(0)), None);
    assert_eq!(result(7, Command::Move(1)), None);

    let chain = nudge(&plan, TaskId(1), Command::Chain(2)).unwrap();
    let moved: Vec<i64> = chain.changes().iter().map(|c| c.task.0).collect();
    assert_eq!(moved, [1, 2, 3]);
}

#[test]
fn estimates_follow_every_kind_of_link() {
    // The second task runs from Thursday 14 to Friday 15 and the first from Monday to Wednesday.
    let estimate = |kind, lag, days| {
        let tasks = vec![
            task(1, "Survey", planned((1, 11), (1, 13))),
            task(2, "Report", planned((1, 14), (1, 15))),
        ];
        let plan = plan(tasks, vec![link(1, 1, 2, kind, lag)]);
        let preview = nudge(&plan, TaskId(1), Command::Move(days)).unwrap();
        preview_dates(&preview, 2).map(|d| d.0)
    };
    assert_eq!(estimate(FS, 0, 1), Some(day(1, 15)));
    assert_eq!(estimate(FS, -1, 1), None);
    assert_eq!(estimate(LinkKind::StartToStart, 0, 3), None);
    assert_eq!(estimate(LinkKind::StartToStart, 0, 5), Some(day(1, 18)));
    assert_eq!(estimate(LinkKind::FinishToFinish, 0, 2), None);
    assert_eq!(estimate(LinkKind::FinishToFinish, 0, 3), Some(day(1, 15)));
    assert_eq!(estimate(LinkKind::StartToFinish, 0, 5), None);
    assert_eq!(estimate(LinkKind::StartToFinish, 0, 6), Some(day(1, 15)));
}

#[test]
fn a_circle_of_links_does_not_hang_the_preview() {
    let tasks = (1..=3).map(|id| task(id, "Loop", planned((1, 11), (1, 13)))).collect();
    let links = vec![link(1, 1, 2, FS, 0), link(2, 2, 3, FS, 0), link(3, 3, 1, FS, 0)];
    let plan = plan(tasks, links);
    let preview = nudge(&plan, TaskId(1), Command::Move(1)).unwrap();
    assert_eq!(preview.may_move(), [TaskId(2), TaskId(3)]);
    assert_eq!(nudge(&plan, TaskId(1), Command::Chain(1)).unwrap().changes().len(), 3);
}

/// Days that all count as working days, given as month and day, both included.
fn with_weekends(start: (i8, i8), due: (i8, i8)) -> Schedule {
    let (start, due) = (day(start.0, start.1), day(due.0, due.1));
    let days = timeline::day_number(due) - timeline::day_number(start) + 1;
    Schedule::Planned {
        start: start.at(9, 0, 0, 0),
        due: due.at(17, 0, 0, 0),
        duration: i64::from(days) * 480,
        work_on_weekends: true,
    }
}

/// Monday to Friday, then a weekend of work, then a Monday.
fn over_a_weekend() -> Screen {
    let tasks = vec![
        task(1, "Prepare", planned((1, 11), (1, 15))),
        task(2, "Dive", with_weekends((1, 16), (1, 17))),
        task(3, "Report", planned((1, 18), (1, 18))),
    ];
    Screen::new(plan(tasks, vec![link(1, 1, 2, FS, 0), link(2, 2, 3, FS, 0)]))
}

#[test]
fn weekend_work_waits_for_a_task_that_reaches_into_the_weekend() {
    let screen = over_a_weekend();
    assert!(screen.rows.lines().iter().all(|line| !line.conflict));

    // Prepare now ends on Monday. Dive may work on Tuesday and Wednesday, Report on Thursday.
    let preview = nudge(&screen.plan, TaskId(1), Command::Move(1)).unwrap();
    let days = |id| preview.schedule(TaskId(id)).and_then(Schedule::span).unwrap();
    assert_eq!(days(2), (day(1, 19), day(1, 20)));
    assert_eq!(days(3), (day(1, 21), day(1, 21)));

    // Both work on Saturday, so one cannot start then and wait for the other.
    let tasks = vec![
        task(1, "Dive", with_weekends((1, 16), (1, 17))),
        task(2, "Sort samples", with_weekends((1, 16), (1, 18))),
    ];
    let screen = Screen::new(plan(tasks, vec![link(1, 1, 2, FS, 0)]));
    assert!(screen.rows.lines()[0].conflict);
}

#[test]
fn a_chain_with_weekend_work_keeps_its_order() {
    let screen = over_a_weekend();
    let moved = |days| {
        let preview = nudge(&screen.plan, TaskId(1), Command::Chain(days)).unwrap();
        assert!(!preview.conflict(model::LinkId(1)).unwrap(), "{days} days");
        (preview.schedule(TaskId(2)).and_then(Schedule::span).unwrap(), preview)
    };
    for (days, weekend) in [(5, (day(1, 23), day(1, 24))), (-5, (day(1, 9), day(1, 10)))] {
        let (span, preview) = moved(days);
        assert_eq!(span, weekend, "a week away is a weekend again");
        assert!(!preview.conflict(model::LinkId(2)).unwrap());
    }
    for days in [1, 2, 3, 4, 6, -1, -2, -3, -4] {
        moved(days);
    }
}
