//! Linked tasks that move together, are put back and are tried again, while a colleague moves some
//! of them and puts things back to what they were.

use std::time::Duration;

use api::Id;
use api::request::{Dates, TaskChange};
use api::{Request, wire};
use model::{Edit, LinkKind, Schedule, Task, TaskId};
use sim::{Quirks, Rates, Rng, Sim, What};
use sync::{Activity, Input};

use crate::record::{Record, every_task};
use crate::scenario::Scenario;

impl Scenario {
    /// Everything can go wrong here as well, and some tasks are in no space.
    pub fn linked(seed: u64) -> Self {
        let mut quirks = Quirks::random(seed);
        // Wrike moved the tasks after a moved one in the same second whenever that was measured. It
        // promises nothing, so it may also take its time here.
        let seconds = [0, 0, 0, 1, 5, 15][Rng::stream(seed, 4).below(6)];
        quirks.cascade_delay = Duration::from_secs(seconds);
        let mut scenario = Self::with(seed, quirks, Sim::scattered).with_trouble();
        scenario.record = Some(Record::default());
        scenario
    }

    pub fn play_linked(&mut self, seed: u64) {
        let mut rng = Rng::stream(seed, 3);
        self.run.sim.faults().rates(Rates::evenly([0.0, 0.02, 0.1, 0.25][rng.below(4)]));
        let is_calm = rng.chance(0.3);
        self.run.pass(120);
        for _ in 0..20 + rng.below(50) {
            self.heal();
            if !is_calm {
                self.go_wrong(&mut rng);
            }
            self.act_on_deletions();
            match rng.below(100) {
                0..12 => self.link_two(&mut rng),
                12..40 => self.move_together(&mut rng),
                40..48 => self.undo(),
                48..60 => self.decide(),
                60..75 => self.colleague_interferes(&mut rng),
                _ => self.act(),
            }
            self.run.pass([0, 0, 1, 2, 5, 30, 90, 700][rng.below(8)]);
        }
        self.bring_most_back();
        self.run.step(Input::Activity(Activity::Active));
    }

    fn link_two(&mut self, rng: &mut Rng) {
        let tasks = planned(every_task(&self.run));
        let (Some(first), Some(second)) = (rng.pick(&tasks), rng.pick(&tasks)) else { return };
        let kind = [LinkKind::FinishToStart, LinkKind::StartToStart][rng.below(2)];
        let link = Edit::AddLink { predecessor: first.id, successor: second.id, kind, lag: 0 };
        // A circle is refused at once.
        if let Ok(receipt) = self.as_user(|own| own.run.try_submit(link)) {
            self.typed.undo.push(receipt.undo);
        }
    }

    /// The user selects tasks that hang together and moves them by some working days, as the chart
    /// does it. The order in which a view lists them means nothing.
    fn move_together(&mut self, rng: &mut Rng) {
        let tasks = planned(every_task(&self.run));
        let Some(first) = rng.pick(&tasks) else { return };
        let mut chosen = self.linked_with(first.id);
        rng.shuffle(&mut chosen);
        if rng.chance(0.4) {
            chosen.truncate(1 + rng.below(chosen.len()));
        }
        let by = [-4, -2, -1, 1, 2, 5][rng.below(6)];
        let calendar = self.run.view().catalog().unwrap().calendar.clone();
        let moves = tasks.iter().filter(|task| chosen.contains(&task.id));
        let mut moves: Vec<_> = moves
            .map(|task| Edit::SetSchedule(task.id, calendar.move_by(task.schedule, by)))
            .collect();
        rng.shuffle(&mut moves);
        if let Ok(receipt) = self.as_user(|own| own.run.try_submit_all(moves)) {
            self.typed.undo.push(receipt.undo);
            if rng.chance(0.35) {
                self.run.pass([0, 1, 2, 4, 20, 120][rng.below(6)]);
                self.undo();
            }
        }
    }

    /// Up to eight tasks that hang together, in both directions.
    pub fn linked_with(&self, first: TaskId) -> Vec<TaskId> {
        let view = self.run.view();
        let mut found = vec![first];
        let mut next = 0;
        while let Some(task) = found.get(next).copied().filter(|_| found.len() < 8) {
            next += 1;
            for (link, _) in view.detail(task).unwrap().into_iter().flat_map(|own| own.links) {
                for end in [link.predecessor, link.successor] {
                    if !found.contains(&end) {
                        found.push(end);
                    }
                }
            }
        }
        found
    }

    /// Somebody changes what the user is working on, or puts it back to what it was.
    fn colleague_interferes(&mut self, rng: &mut Rng) {
        let edits = self.run.edits();
        let recent: Vec<TaskId> = edits
            .iter()
            .rev()
            .take(12)
            .filter_map(|edit| match edit.edit {
                Edit::SetSchedule(task, _)
                | Edit::SetTitle(task, _)
                | Edit::SetDescription(task, _)
                | Edit::DeleteTask(task) => Some(task),
                _ => None,
            })
            .collect();
        let Some(task) = rng.pick(&recent) else { return };
        let id = self.run.view().remote_id(store::Entity::Task(*task)).unwrap();
        let Some(id) = id else { return };
        let word = format!("Of a colleague {}", rng.below(10_000));
        // What is refused is no change.
        let _ = match rng.below(6) {
            0 | 1 => {
                let day = jiff::civil::date(2026, 3, 2 + rng.below(20) as i8);
                let last = day.checked_add(jiff::Span::new().days(rng.below(4) as i64)).unwrap();
                self.run.sim.outside().set_dates(&id, Dates::span(day, last))
            }
            2 => self.change(&id, TaskChange { description: Some(word), ..Default::default() }),
            3 => self.run.sim.outside().restore_task(&id),
            _ => self.put_back(&id, rng),
        };
    }

    /// Gives a task the value that it had before the last change of its title, dates or
    /// description.
    fn put_back(&mut self, id: &Id, rng: &mut Rng) -> Result<(), api::NetError> {
        let field = ["title", "dates", "description"][rng.below(3)];
        let effects = self.run.sim.log().effects().iter();
        let last = effects
            .filter(|effect| effect.id == *id && effect.what == What::Changed)
            .flat_map(|effect| &effect.changes)
            .rfind(|change| change.field == field);
        let Some(before) = last.map(|change| change.from.clone()) else { return Ok(()) };
        let text = || before.as_str().unwrap_or_default().to_owned();
        let change = match field {
            "title" => TaskChange { title: Some(text()), ..Default::default() },
            "description" => TaskChange { description: Some(text()), ..Default::default() },
            _ => {
                let dates: wire::TaskDates = serde_json::from_value(before).unwrap_or_default();
                let (Some(start), Some(due)) = (dates.start, dates.due) else { return Ok(()) };
                TaskChange { dates: Some(Dates::span(start, due)), ..Default::default() }
            }
        };
        self.change(id, change)
    }

    fn change(&mut self, id: &Id, change: TaskChange) -> Result<(), api::NetError> {
        let request = Request::UpdateTask { id: id.clone(), change };
        self.run.sim.outside().request(&request).map(|_| ())
    }
}

/// Those with a start and an end.
fn planned(tasks: Vec<Task>) -> Vec<Task> {
    tasks.into_iter().filter(|task| matches!(task.schedule, Schedule::Planned { .. })).collect()
}
