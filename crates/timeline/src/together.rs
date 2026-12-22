//! Moving several tasks as one: all by the same number of working days, in the same order.
//!
//! Tasks that are worked on at weekends have seven days in their week and the others five. The
//! same shift can therefore push the end of one into the start of the next. Where that happens,
//! the later task moves on until their link holds and their order is the old one again
//! (`docs/adr/2026-12-21-several-tasks-move-as-one.md`).

use jiff::civil::Date;
use model::calendar::{add_days, days_between};
use model::limits::{Limit, passed};
use model::{LinkId, MINUTES_PER_DAY, Schedule};

use crate::moves::contradicts;
use crate::range::{Stop, room};
use crate::work::{WorkLine, move_by, step};
use crate::{Plan, Role, TaskChange};

/// The working time between two linked tasks that move together, if the move changes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoomChange {
    pub link: LinkId,
    /// How many working minutes later the predecessor could be. Never negative.
    pub before: i64,
    /// Negative if the link is contradicted.
    pub after: i64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Moved {
    pub changes: Vec<TaskChange>,
    /// Working days, as far as the dates that Wrike accepts allow.
    pub days: i64,
    pub stopped: Option<Stop>,
    /// Sorted by link.
    pub rooms: Vec<RoomChange>,
}

impl Moved {
    pub fn one(change: TaskChange, stopped: Option<Stop>) -> Self {
        Self { changes: vec![change], stopped, ..Self::default() }
    }
}

/// More passes than any real plan needs. Links in a circle could go on forever.
const MOST_PASSES: usize = 100;
const NONE: u32 = u32::MAX;

/// Two members with a link between them. The numbers are places in the list of members.
struct Bond {
    link: u32,
    from: u32,
    to: u32,
}

pub(crate) struct Group<'a> {
    plan: &'a Plan,
    line: WorkLine<'a>,
    /// Positions in the plan. The dragged task comes first.
    members: &'a [(u32, Role)],
    bonds: Vec<Bond>,
    /// Some member uses days that others do not. Without one, the same shift keeps all gaps.
    mixed: bool,
}

/// New dates for the members, and how many own working days each moves beyond the common shift.
struct Attempt {
    to: Vec<Schedule>,
    extra: Vec<i64>,
    repaired: bool,
}

/// Moves tasks by working days. `dragged` are the dates the pointer gives the first member, which
/// can rest on a weekend that the others pass.
pub(crate) fn move_all(
    plan: &Plan,
    members: &[(u32, Role)],
    days: i64,
    dragged: Option<Schedule>,
) -> Moved {
    let group = Group::new(plan, members);
    let (back, on) = group.room();
    let mut reached = days.clamp(-back, on);
    let mut attempt = group.attempt(reached, dragged.filter(|_| reached == days));
    let outside = group.outside(&attempt);
    if outside.is_some() {
        // Staying behind the others took a task beyond the limit. Nobody moves further then.
        let (mut fits, mut too_far) = (0, reached);
        while (too_far - fits).abs() > 1 {
            let middle = fits + (too_far - fits) / 2;
            if group.outside(&group.attempt(middle, None)).is_some() {
                too_far = middle;
            } else {
                fits = middle;
            }
        }
        reached = fits;
        attempt = group.attempt(reached, None);
    }
    let forward = match dragged.and_then(|to| Some((to.span()?.0, group.from(0).span()?.0))) {
        Some((to, from)) if days == 0 => to > from,
        _ => days > 0,
    };
    let pulled = dragged.is_some_and(|to| to != group.from(0));
    let short = reached != days || (outside.is_some() && pulled);
    let stopped = short.then(|| {
        // Not always the limit ahead: a task can lie where Wrike accepts none, and be too far
        // from the first or last day that it does.
        let next = group.attempt(reached + if forward { 1 } else { -1 }, None);
        let ahead = if forward { Limit::Last } else { Limit::First };
        let (blocked, limit) = group.outside(&next).or(outside).unwrap_or((0, ahead));
        Stop { limit, task: plan.at(members[blocked].0).id }
    });
    let changes = members.iter().enumerate().map(|(i, (at, role))| TaskChange {
        task: plan.at(*at).id,
        from: group.from(i),
        to: attempt.to[i],
        role: *role,
        extra: attempt.extra[i],
    });
    Moved { changes: changes.collect(), days: reached, stopped, rooms: group.rooms(&attempt) }
}

impl<'a> Group<'a> {
    fn new(plan: &'a Plan, members: &'a [(u32, Role)]) -> Self {
        let calendar = plan.calendar();
        let mixed = members.iter().any(|(at, _)| {
            let schedule = plan.at(*at).schedule;
            let usual = calendar.days(false);
            works_on_weekends(&schedule)
                || schedule.span().is_some_and(|(first, _)| !usual.is_working(first))
        });
        let mut bonds = Vec::new();
        if members.len() > 1 {
            let mut place = vec![NONE; plan.tasks().len()];
            for (i, (at, _)) in members.iter().enumerate() {
                place[*at as usize] = i as u32;
            }
            for (from, (at, _)) in members.iter().enumerate() {
                let links = plan.graph.successors(*at).map(|(link, next)| Bond {
                    link,
                    from: from as u32,
                    to: place[next as usize],
                });
                bonds.extend(links.filter(|bond| bond.to != NONE));
            }
        }
        Self { plan, line: WorkLine::new(plan), members, bonds, mixed }
    }

    fn from(&self, member: usize) -> Schedule {
        self.plan.at(self.members[member].0).schedule
    }

    /// How many working days all of them can move back and on.
    fn room(&self) -> (i64, i64) {
        let days = self.plan.calendar().days(false);
        let rooms = (0..self.members.len()).filter_map(|i| room(&days, &self.from(i)));
        let least = |a: (i64, i64), b: (i64, i64)| (a.0.min(b.0), a.1.min(b.1));
        rooms.reduce(least).unwrap_or_default()
    }

    fn outside(&self, attempt: &Attempt) -> Option<(usize, Limit)> {
        let mut limits = attempt.to.iter().map(passed).enumerate();
        limits.find_map(|(i, limit)| Some((i, limit?)))
    }

    fn attempt(&self, days: i64, dragged: Option<Schedule>) -> Attempt {
        let to = (0..self.members.len()).map(|i| match dragged {
            Some(dragged) if i == 0 => dragged,
            _ => shift(self.plan, self.from(i), days),
        });
        let to = to.collect();
        let mut attempt = Attempt { to, extra: vec![0; self.members.len()], repaired: false };
        self.repair(&mut attempt);
        attempt
    }

    /// Moves tasks on until no link is contradicted that was not before, and nothing passed a
    /// linked task that it started before. Only ever later, so it ends at the least change; the
    /// old dates satisfy both, and so do the same dates some whole weeks away.
    fn repair(&self, attempt: &mut Attempt) {
        let broken = self.bonds.iter().any(|bond| self.missing(bond, &attempt.to) > 0);
        if !broken && !(self.mixed && !self.bonds.is_empty()) {
            return;
        }
        let plain = attempt.to.clone();
        // Predecessors first, so that a chain settles in one pass.
        let mut place = vec![0; self.plan.tasks().len()];
        let order = self.plan.graph.components(|_| true).order;
        order.iter().rev().enumerate().for_each(|(at, task)| place[*task as usize] = at);
        let mut bonds: Vec<&Bond> = self.bonds.iter().collect();
        bonds.sort_by_key(|bond| place[self.members[bond.to as usize].0 as usize]);
        let in_order = self.by_start();

        for _ in 0..MOST_PASSES {
            let mut changed = false;
            for bond in &bonds {
                let missing = self.missing(bond, &attempt.to);
                if missing > 0 {
                    let days = missing.saturating_add(MINUTES_PER_DAY - 1) / MINUTES_PER_DAY;
                    let to = &mut attempt.to[bond.to as usize];
                    let later = move_by(self.plan.calendar(), *to, days);
                    changed |= later != *to;
                    *to = later;
                }
            }
            changed |= self.keep_order(&in_order, &mut attempt.to);
            if !changed {
                break;
            }
            attempt.repaired = true;
        }
        for (i, (to, plain)) in attempt.to.iter().zip(&plain).enumerate() {
            if let (Some((to, _)), Some((plain, _))) = (to.span(), plain.span()) {
                let days = self.plan.calendar().days(works_on_weekends(&self.from(i)));
                attempt.extra[i] = if to > plain { days.count(plain, to) - 1 } else { 0 };
            }
        }
    }

    /// The working minutes by which the successor comes too early, if the link held before.
    fn missing(&self, bond: &Bond, to: &[Schedule]) -> i64 {
        let link = &self.plan.links()[bond.link as usize];
        let (from, next) = (bond.from as usize, bond.to as usize);
        let ends = [self.members[from].0, self.members[next].0];
        let broken = |before: &Schedule, after: &Schedule| {
            contradicts(self.plan, &self.line, link, [(ends[0], before), (ends[1], after)])
        };
        if !broken(&to[from], &to[next]) || broken(&self.from(from), &self.from(next)) {
            return 0;
        }
        self.line.slack(&to[from], &to[next], link).map_or(0, |slack| -slack)
    }

    /// The members by the day on which they start, each with a number for the tasks it is linked
    /// to, directly or not. Tasks without links between them have no order to keep.
    fn by_start(&self) -> Vec<(u32, Date, u32)> {
        let mut leader: Vec<u32> = (0..self.members.len() as u32).collect();
        fn find(leader: &mut [u32], mut at: u32) -> u32 {
            while leader[at as usize] != at {
                leader[at as usize] = leader[leader[at as usize] as usize];
                at = leader[at as usize];
            }
            at
        }
        for bond in &self.bonds {
            let (a, b) = (find(&mut leader, bond.from), find(&mut leader, bond.to));
            leader[a as usize] = b;
        }
        let starts = (0..self.members.len()).filter_map(|i| {
            let (first, _) = self.from(i).span()?;
            Some((find(&mut leader, i as u32), first, i as u32))
        });
        let mut starts: Vec<_> = starts.collect();
        starts.sort_unstable();
        starts
    }

    fn keep_order(&self, in_order: &[(u32, Date, u32)], to: &mut [Schedule]) -> bool {
        let mut changed = false;
        for linked in in_order.chunk_by(|a, b| a.0 == b.0) {
            // The latest new start of the tasks that started on an earlier day.
            let mut latest: Option<Date> = None;
            for day in linked.chunk_by(|a, b| a.1 == b.1) {
                let before = latest;
                for (_, _, member) in day {
                    let member = *member as usize;
                    let Some((mut first, _)) = to[member].span() else { continue };
                    if let Some(before) = before.filter(|before| first < *before) {
                        to[member] = self.plan.calendar().move_to(self.from(member), before);
                        changed = true;
                        first = to[member].span().map_or(first, |span| span.0);
                    }
                    latest = latest.max(Some(first));
                }
            }
        }
        changed
    }

    /// Measured in usual working days, because that is what the free space on the timeline
    /// stands for.
    fn rooms(&self, attempt: &Attempt) -> Vec<RoomChange> {
        if !self.mixed && !attempt.repaired {
            return Vec::new();
        }
        let room = |bond: &Bond, from: &Schedule, to: &Schedule| {
            let link = &self.plan.links()[bond.link as usize];
            Some(self.line.interval(from)?.slack(self.line.interval(to)?, link))
        };
        let rooms = self.bonds.iter().filter_map(|bond| {
            let (from, to) = (bond.from as usize, bond.to as usize);
            let active = [from, to].iter().all(|i| self.plan.is_active(self.members[*i].0));
            let before = room(bond, &self.from(from), &self.from(to))?;
            let after = room(bond, &attempt.to[from], &attempt.to[to])?;
            let link = self.plan.links()[bond.link as usize].id;
            (active && before >= 0 && before != after).then_some(RoomChange { link, before, after })
        });
        let mut rooms: Vec<RoomChange> = rooms.collect();
        rooms.sort_unstable_by_key(|room| room.link);
        rooms
    }
}

fn works_on_weekends(schedule: &Schedule) -> bool {
    matches!(schedule, Schedule::Planned { work_on_weekends: true, .. })
}

/// Moves one of several tasks. A week has seven days for a task that is worked on at weekends and
/// five for the others, so all of them move by the usual working days: its days off have to pass
/// for it too, or it would fall behind the tasks around it. A Saturday stays the day after Friday
/// as long as that is no later than what follows the weekend.
pub(crate) fn shift(plan: &Plan, schedule: Schedule, working_days: i64) -> Schedule {
    let calendar = plan.calendar();
    let Some((first, _)) = schedule.span().filter(|_| working_days != 0) else { return schedule };
    let base = calendar.days(false).on_or_before(first);
    let day = if works_on_weekends(&schedule) && base < first {
        let after = days_between(base, first);
        let next =
            if working_days == -1 { base } else { step(calendar, false, base, working_days + 1) };
        add_days(step(calendar, false, base, working_days), after).min(next)
    } else {
        step(calendar, false, first, working_days)
    };
    calendar.move_to(schedule, day)
}
