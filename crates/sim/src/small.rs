use api::Id;
use api::wire::{self, CustomFieldType, StatusGroup};
use jiff::civil::Date;

use crate::START;
use crate::build::{days_before, whole};
use crate::calendar::{at_closing, at_opening};
use crate::world::{AttachmentRow, Kind, TaskRow, World};

/// The ids of the items in [`World::small`].
///
/// ```text
/// Boatyard (space, own workflow: to_do, doing, done)
/// ├── Restore the dinghy (project)
/// │   ├── Sand the hull      Mon, March 2 to Tue, March 3, two comments, one file
/// │   ├── Paint the hull     Wed, March 4 to Thu, March 5, after sanding, assigned to `me`
/// │   │   └── Buy paint      subtask only, no dates
/// │   └── Launch             milestone on Fri, March 6, after painting
/// └── Ideas (folder)
///     └── Build an oar rack  no dates, also in the project
/// Garden (space, the account's workflow)
/// └── Plant beans            directly in the space
/// Recycle Bin
/// └── Old plan
/// ```
#[derive(Clone, Debug)]
pub struct SmallWorld {
    /// The token's own user, Robin Vale.
    pub me: Id,
    /// Kim Marsh, who acts in [`Sim::outside`](crate::Sim::outside).
    pub kim: Id,
    pub boatyard: Id,
    pub garden: Id,
    pub dinghy: Id,
    pub ideas: Id,
    pub sand: Id,
    pub paint: Id,
    pub buy_paint: Id,
    pub launch: Id,
    pub oar_rack: Id,
    pub beans: Id,
    pub old_plan: Id,
    /// `sand` before `paint`.
    pub sand_then_paint: Id,
    /// `paint` before `launch`.
    pub paint_then_launch: Id,
    /// Statuses of the Boatyard.
    pub to_do: Id,
    pub doing: Id,
    pub done: Id,
    /// Statuses of the account.
    pub new: Id,
    pub completed: Id,
    /// A text field of the account.
    pub remarks: Id,
    /// A drop-down field of the Boatyard with the options Idea, Ready, Under way and Checked.
    pub stage: Id,
    /// `notes.txt` on `sand`.
    pub notes: Id,
}

impl World {
    /// A few invented items for tests that people read. See [`SmallWorld`] for what is in it.
    ///
    /// It starts on Monday, March 2, 2026, at 08:00 UTC, and everything in it is older than a day.
    pub fn small() -> (Self, SmallWorld) {
        let mut world = Self::base(START, ("Robin", "Vale"));
        let me = world.me.clone();
        let kim = world.add_person("Kim", "Marsh");
        let people = [me.clone(), kim.clone()];
        let long_ago = days_before(START, 30);

        let boatyard = world.add_space("Boatyard", &people, long_ago);
        let statuses = world.add_statuses(
            Some(&boatyard),
            "Boat work",
            &[
                ("To do", "Blue", StatusGroup::Active),
                ("Doing", "Orange", StatusGroup::Active),
                ("Done", "Green", StatusGroup::Completed),
            ],
        );
        let garden = world.add_space("Garden", &people, long_ago);
        let remarks = world.add_custom_field("Remarks", CustomFieldType::Text, None);
        let stage = world.add_custom_field("Stage", CustomFieldType::DropDown, Some(&boatyard));

        let mut dinghy =
            world.new_folder("Restore the dinghy", std::slice::from_ref(&boatyard), long_ago);
        dinghy.project = Some(wire::Project {
            author_id: Some(me.clone()),
            owner_ids: Some(vec![me.clone()]),
            status: Some(wire::ProjectStatus::Green),
            start_date: Some(march(2)),
            end_date: Some(march(6)),
            created_date: Some(long_ago),
            ..Default::default()
        });
        let ideas = world.new_folder("Ideas", std::slice::from_ref(&boatyard), long_ago);
        let (dinghy_id, ideas_id) = (dinghy.id.clone(), ideas.id.clone());
        world.add_folder(dinghy);
        world.add_folder(ideas);

        let mut age = 20;
        let mut task = |world: &mut Self, title: &str, folder: Option<&Id>| {
            age -= 1;
            let mut row = world.new_task(title, &me, days_before(START, age));
            row.parents.extend(folder.cloned());
            row.rank = (1 << 60) + (u64::from(row.number) << 32);
            let status = world.first_status(folder.unwrap_or(&dinghy_id));
            if let Some(status) = status {
                world.set_status(&mut row, &status, START);
            }
            row
        };

        let mut sand = task(&mut world, "Sand the hull", Some(&dinghy_id));
        sand.description = "Start with the <b>bow</b>.<br>Wear a mask.".into();
        sand.dates = planned(march(2), march(3));
        sand.attachments = 1;
        let mut paint = task(&mut world, "Paint the hull", Some(&dinghy_id));
        paint.dates = planned(march(4), march(5));
        paint.responsibles = vec![me.clone()];
        paint.custom_fields =
            vec![wire::CustomFieldValue { id: stage.clone(), value: Some("Ready".into()) }];
        let mut buy_paint = task(&mut world, "Buy paint", None);
        buy_paint.supers = vec![paint.id.clone()];
        let mut launch = task(&mut world, "Launch", Some(&dinghy_id));
        launch.dates = wire::TaskDates {
            kind: Some(wire::DatesType::Milestone),
            due: Some(at_closing(march(6))),
            ..Default::default()
        };
        let mut oar_rack = task(&mut world, "Build an oar rack", Some(&ideas_id));
        oar_rack.parents.push(dinghy_id.clone());
        let beans = task(&mut world, "Plant beans", Some(&garden));
        let mut old_plan = task(&mut world, "Old plan", Some(&boatyard));
        old_plan.bin = Some(crate::world::Binned {
            parents: std::mem::replace(&mut old_plan.parents, vec![world.bin.clone()]),
            ..Default::default()
        });

        let ids: Vec<Id> = [sand, paint, buy_paint, launch, oar_rack, beans, old_plan]
            .into_iter()
            .map(|row: TaskRow| {
                let id = row.id.clone();
                world.add_task(row);
                id
            })
            .collect();
        let [sand, paint, buy_paint, launch, oar_rack, beans, old_plan] = array(ids);
        let sand_then_paint = world.link(&sand, &paint, wire::RelationType::FinishToStart);
        // Wrike does not let a milestone start after another task.
        let paint_then_launch = world.link(&paint, &launch, wire::RelationType::FinishToFinish);
        for (author, words) in [(&me, "Grit 80 first?"), (&kim, "Yes, then <b>120</b>.")] {
            let at = whole(days_before(START, 3));
            let id = world.new_id(Kind::Comment).0;
            world.comments.insert(wire::Comment {
                id,
                author_id: Some(author.clone()),
                text: Some(words.into()),
                created_date: Some(at),
                updated_date: Some(at),
                task_id: Some(sand.clone()),
                kind: Some(wire::CommentType::Regular),
                ..Default::default()
            });
        }
        let bytes = b"Two sheets of each grit.\n";
        let mut notes = world.new_attachment("notes.txt", &kim, bytes, days_before(START, 3));
        notes.task_id = Some(sand.clone());
        let notes_id = notes.id.clone();
        world.attachments.insert(AttachmentRow { wire: notes, bytes: bytes.to_vec() });
        world.add_category("Handwork");

        let status_named = |name: &str| {
            let mut all = world.workflows.iter().flat_map(|row| row.wire.custom_statuses.iter());
            all.find_map(|statuses| {
                statuses.iter().find(|status| status.name.as_deref() == Some(name))
            })
            .map(|status| status.id.clone())
            .unwrap_or_default()
        };
        let (new, completed) = (status_named("New"), status_named("Completed"));
        let [to_do, doing, done] = array(statuses);
        let names = SmallWorld {
            me,
            kim,
            boatyard,
            garden,
            dinghy: dinghy_id,
            ideas: ideas_id,
            sand,
            paint,
            buy_paint,
            launch,
            oar_rack,
            beans,
            old_plan,
            sand_then_paint,
            paint_then_launch,
            to_do,
            doing,
            done,
            new,
            completed,
            remarks,
            stage,
            notes: notes_id,
        };
        (world, names)
    }

    /// The second task starts when the first is finished.
    pub(crate) fn link(&mut self, first: &Id, second: &Id, kind: wire::RelationType) -> Id {
        let id = self.new_id(Kind::Dependency).0;
        self.add_dependency(wire::Dependency {
            id: id.clone(),
            predecessor_id: Some(first.clone()),
            successor_id: Some(second.clone()),
            relation_type: Some(kind),
            lag_time: Some(0),
        });
        id
    }

    pub(crate) fn add_category(&mut self, name: &str) -> Id {
        let id = self.new_id(Kind::TimelogCategory).0;
        let order = i64::try_from(self.categories.places()).ok();
        self.categories.insert(wire::TimelogCategory {
            id: id.clone(),
            name: Some(name.into()),
            order,
            hidden: Some(false),
        });
        id
    }
}

fn march(day: i8) -> Date {
    jiff::civil::date(2026, 3, day)
}

/// Whole days without a weekend in between.
fn planned(start: Date, due: Date) -> wire::TaskDates {
    let days = i64::from(due.day() - start.day()) + 1;
    wire::TaskDates {
        kind: Some(wire::DatesType::Planned),
        duration: Some(days * 480),
        start: Some(at_opening(start)),
        due: Some(at_closing(due)),
        work_on_weekends: None,
    }
}

/// The lists above have as many entries as they have names.
fn array<const N: usize>(ids: Vec<Id>) -> [Id; N] {
    let mut ids = ids.into_iter();
    std::array::from_fn(|_| ids.next().unwrap_or_default())
}
