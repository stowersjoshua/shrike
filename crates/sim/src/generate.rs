use api::Id;
use api::wire::{self, CustomFieldType as FieldType, DatesType, StatusGroup, WeekDay};
use jiff::civil::{Date, DateTime};
use jiff::{Span, Timestamp};

use crate::build::{FIELD_TYPES, MATERIALS, STAGES, days_before, seconds_before, utc_date};
use crate::calendar::{Calendar, at_opening};
use crate::world::{AttachmentRow, Binned, ExclusionRow, Kind, TaskRow, World, add};
use crate::{Quirks, Rng, START};

/// What kind of world to invent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldSpec {
    pub seed: u64,
    /// All tasks, with subtasks and the deleted ones. The rest grows with it.
    pub tasks: usize,
    /// The present: most dates are some weeks around it, and nothing was changed after it.
    pub start: Timestamp,
}

impl WorldSpec {
    /// Starts at [`START`](crate::START).
    pub fn new(seed: u64, tasks: usize) -> Self {
        Self { seed, tasks, start: START }
    }
}

const FIRST_NAMES: [&str; 12] =
    ["Robin", "Kim", "Sascha", "Noor", "Jules", "Mika", "Toni", "Remy", "Ash", "Lou", "Ira", "Bo"];
const LAST_NAMES: [&str; 10] =
    ["Vale", "Marsh", "Holm", "Quill", "Reed", "Thorn", "Birch", "Lark", "Stone", "Wells"];
const SPACES: [&str; 8] = [
    "Boatyard",
    "Garden",
    "Workshop",
    "Orchard",
    "Observatory",
    "Bakery",
    "Lighthouse",
    "Print room",
];
const THEMES: [&str; 12] = [
    "Greenhouse",
    "Rowing boat",
    "Clock tower",
    "Bird hide",
    "Stone oven",
    "Telescope mount",
    "Kite festival",
    "Harbour map",
    "Cider press",
    "Wooden bridge",
    "Reading corner",
    "Bee hives",
];
const STAGES_OF_WORK: [&str; 6] =
    ["Plans", "First build", "Repairs", "Opening", "Upkeep", "Trials"];
const VERBS: [&str; 14] = [
    "Measure",
    "Sand",
    "Paint",
    "Order",
    "Sketch",
    "Assemble",
    "Check",
    "Clean",
    "Repair",
    "Label",
    "Carry",
    "Polish",
    "Test",
    "Photograph",
];
const THINGS: [&str; 16] = [
    "the hull",
    "the oak bench",
    "the window frames",
    "the brass fittings",
    "the signs",
    "the roof tiles",
    "the canvas",
    "the shelves",
    "the rope ladder",
    "the seed trays",
    "the lamp housing",
    "the gate",
    "the water tank",
    "the tool rack",
    "the map case",
    "the stove",
];
const REMARKS: [&str; 6] = [
    "Looks good.",
    "Can this wait until <b>Thursday</b>?",
    "The delivery is late.",
    "I moved the tools to the shed.",
    "Two pieces are missing.",
    "Done, please have a look.",
];

/// The smallest PNG there is: one grey pixel.
const PIXEL: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0, 0, 0,
    1, 0, 0, 0, 1, 8, 0, 0, 0, 0, 0x3A, 0x7E, 0x9B, 0x55, 0, 0, 0, 10, b'I', b'D', b'A', b'T',
    0x78, 0x9C, 0x63, 0x68, 0, 0, 0, 0x82, 0, 0x81, 0x77, 0xCD, 0x72, 0xB6, 0, 0, 0, 0, b'I', b'E',
    b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
];

/// From this size on, many tasks share one second of `updatedDate`, as after an import.
const IMPORT_FROM: usize = 3000;
/// More than one full page.
const IMPORTED: usize = 1200;

struct Generator {
    world: World,
    rng: Rng,
    today: Date,
    office: Calendar,
    people: Vec<Id>,
    fields: Vec<(Id, FieldType)>,
    projects: Vec<Id>,
    categories: Vec<Id>,
    item_type: Id,
}

impl World {
    /// Invents a world. The same description always gives the same one.
    ///
    /// It has several spaces with and without their own workflow, folders with two parents,
    /// projects, custom fields of every type, tasks with subtasks, links and all kinds of dates,
    /// comments, files with versions, time entries, approvals, work schedules with holidays, and
    /// some of each in the recycle bin. With 3000 tasks and more, over a full page of them share
    /// one `updatedDate`.
    pub fn generate(spec: &WorldSpec) -> Self {
        let world = Self::base(spec.start, (FIRST_NAMES[0], LAST_NAMES[0]));
        let office = world.calendar(None, &Quirks::default());
        let people = vec![world.me.clone()];
        let mut generator = Generator {
            today: utc_date(spec.start),
            office,
            rng: Rng::stream(spec.seed, 0x3E),
            people,
            fields: Vec::new(),
            projects: Vec::new(),
            categories: Vec::new(),
            item_type: Id::default(),
            world,
        };
        generator.reference_data(spec.tasks);
        generator.folders(spec.tasks);
        generator.tasks(spec.tasks);
        generator.world
    }
}

impl Generator {
    /// People, fields, schedules: what tasks refer to.
    fn reference_data(&mut self, tasks: usize) {
        let more = (5 + tasks / 500).min(FIRST_NAMES.len() * LAST_NAMES.len() - 1);
        for n in 1..=more {
            let (first, last) =
                (n % FIRST_NAMES.len(), (n + n / FIRST_NAMES.len()) % LAST_NAMES.len());
            self.people.push(self.world.add_person(FIRST_NAMES[first], LAST_NAMES[last]));
        }
        let team = self.people[..3].to_vec();
        self.world.add_group("Carpenters", &team);
        let former = self.world.add_person("Alex", "Former");
        if let Some(contact) = self.world.contacts.get_mut(&former) {
            contact.deleted = Some(true);
        }
        for (kind, title) in FIELD_TYPES {
            let id = self.world.add_custom_field(title, kind.clone(), None);
            self.fields.push((id, kind));
        }
        for name in ["Handwork", "Planning", "Travel"] {
            let id = self.world.add_category(name);
            self.categories.push(id);
        }
        self.item_type = self.world.new_id(Kind::ItemType).0;
        self.world.item_types.insert(wire::CustomItemType {
            id: self.item_type.clone(),
            title: Some("Inspection".into()),
            description: Some("Somebody has to look at it".into()),
            related_type: Some(wire::RelatedType::Task),
            icon: Some(wire::ItemTypeIcon { symbol: Some("eye".into()) }),
            custom_field_ids: Some(self.fields.iter().take(1).map(|(id, _)| id.clone()).collect()),
            is_deleted: Some(false),
            ..Default::default()
        });

        let office = self.world.schedules.iter().next().map(|row| row.id.clone());
        let weekend_crew = [
            WeekDay::Wednesday,
            WeekDay::Thursday,
            WeekDay::Friday,
            WeekDay::Saturday,
            WeekDay::Sunday,
        ];
        let worker = self.people[1].clone();
        self.world.add_schedule(
            "Weekend crew",
            wire::ScheduleType::Custom,
            &weekend_crew,
            std::slice::from_ref(&worker),
        );
        let holiday = self.day(24);
        let id = self.world.new_id(Kind::Exclusion).0;
        self.world.exclusions.insert(ExclusionRow {
            schedule: office.unwrap_or_default(),
            wire: wire::ScheduleExclusion {
                id,
                from_date: Some(holiday),
                to_date: Some(holiday),
                is_work_days: Some(false),
                exclusion_type: Some(wire::ScheduleExclusionType::PublicHolidays),
            },
        });
        let id = self.world.new_id(Kind::Exclusion).0;
        self.world.user_exclusions.insert(wire::UserExclusion {
            id,
            user_id: Some(worker),
            from_date: Some(self.day(7)),
            to_date: Some(self.day(11)),
            is_work_days: Some(false),
            exclusion_type: Some(wire::UserExclusionType::VacationPto),
        });
        self.office = self.world.calendar(None, &Quirks::default());
    }

    fn day(&self, after_today: i64) -> Date {
        self.today.checked_add(Span::new().days(after_today)).unwrap_or(self.today)
    }

    fn folders(&mut self, tasks: usize) {
        let spaces = (2 + tasks / 4000).min(SPACES.len());
        let long_ago = days_before(self.world.start, 380);
        let mut places = Vec::new();
        for (n, title) in SPACES.iter().enumerate().take(spaces) {
            let members = self.people.clone();
            let space = self.world.add_space(title, &members, long_ago);
            // Every second space uses the workflow of the account.
            if n % 2 == 0 {
                let statuses = [
                    ("Idea", "Gray", StatusGroup::Active),
                    ("In hand", "Orange", StatusGroup::Active),
                    ("To check", "Purple", StatusGroup::Active),
                    ("Finished", "Green", StatusGroup::Completed),
                    ("Dropped", "Brown", StatusGroup::Cancelled),
                ];
                self.world.add_statuses(Some(&space), &format!("{title} work"), &statuses);
                self.world.add_custom_field("Shelf", FieldType::Text, Some(&space));
            }
            for stage in STAGES_OF_WORK.iter().take(3 + n % 3) {
                let mut row = self.world.new_folder(stage, std::slice::from_ref(&space), long_ago);
                row.color = Some("Blue2".into());
                places.push(row.id.clone());
                self.world.add_folder(row);
            }
            places.push(space);
        }
        for n in 0..(tasks / 25).max(1) {
            let theme = THEMES[n % THEMES.len()];
            let title = format!("{theme} {}", n / THEMES.len() + 1);
            // Mostly in a folder, sometimes in another project.
            let inside_project = !self.projects.is_empty() && self.rng.chance(0.15);
            let choice = if inside_project { &self.projects } else { &places };
            let mut parents: Vec<Id> = self.rng.pick(choice).cloned().into_iter().collect();
            if self.rng.chance(0.08) {
                parents.extend(self.rng.pick(&places).cloned());
                parents.dedup();
            }
            let created = days_before(self.world.start, 200 + self.rng.below(150) as i64);
            let mut row = self.world.new_folder(&title, &parents, created);
            row.updated =
                seconds_before(self.world.start, 3600 + self.rng.below(150 * 86_400) as i64);
            row.description = format!("Everything about the {}.", theme.to_lowercase());
            let first = self.rng.below(200) as i64 - 130;
            let owner = self.rng.pick(&self.people).cloned();
            row.project = Some(wire::Project {
                author_id: Some(self.world.me.clone()),
                owner_ids: Some(owner.into_iter().collect()),
                status: self.rng.pick(&wire::ProjectStatus::KNOWN[..5]).cloned(),
                start_date: Some(self.day(first)),
                end_date: Some(self.day(first + 60)),
                created_date: Some(created),
                ..Default::default()
            });
            self.projects.push(row.id.clone());
            self.world.add_folder(row);
        }
        let bin = self.world.bin.clone();
        let mut old = self.world.new_folder("Abandoned plans", &[bin], long_ago);
        old.scope = wire::ItemScope::RbFolder;
        old.old_parents = places.into_iter().take(1).collect();
        self.world.add_folder(old);
    }

    fn tasks(&mut self, count: usize) {
        let import = count / 2;
        let imported_at = days_before(self.world.start, 40);
        let mut project = Id::default();
        // The tasks of the current project that others can refer to.
        let mut siblings: Vec<Id> = Vec::new();
        let mut last_planned: Option<(Id, DateTime)> = None;
        for n in 0..count {
            // Tasks of one project follow each other, so links stay inside it.
            let next = &self.projects[n * self.projects.len() / count];
            if *next != project {
                project = next.clone();
                siblings.clear();
                last_planned = None;
            }
            let title = format!("{} {}", self.word(&VERBS), self.word(&THINGS));
            let created = days_before(self.world.start, 1 + self.rng.below(200) as i64);
            let author = self.rng.pick(&self.people).cloned().unwrap_or_default();
            let mut row = self.world.new_task(&title, &author, created);
            let age = self.world.start.as_second() - row.created.as_second();
            row.updated =
                seconds_before(self.world.start, 60 + self.rng.below(age as usize - 60) as i64);
            if count >= IMPORT_FROM && (import..import + IMPORTED).contains(&n) {
                row.updated = imported_at;
                row.created = row.created.min(imported_at);
            }
            row.rank = (1 << 60) + ((n as u64 + 1) << 32);
            self.details(&mut row, &project);

            if self.rng.chance(0.02) {
                let old = Binned { parents: vec![project.clone()], ..Default::default() };
                row.parents = vec![self.world.bin.clone()];
                row.bin = Some(old);
                self.world.add_task(row);
                continue;
            }
            self.homes(&mut row, &project, &siblings);
            let after = last_planned.clone().filter(|_| self.rng.chance(0.45));
            self.dates(&mut row, after.as_ref().map(|(_, due)| *due));
            self.progress(&mut row, &project);
            let id = row.id.clone();
            let (kind, due) = (row.dates.kind.clone(), row.dates.due);
            let has_files = self.extras(&mut row);
            self.world.add_task(row);
            for file in has_files {
                self.world.attachments.insert(file);
            }
            if let (Some(DatesType::Planned), Some(due)) = (kind, due) {
                if let Some((before, _)) = after {
                    self.world.link(&before, &id);
                }
                last_planned = Some((id.clone(), due));
            }
            siblings.push(id);
        }
    }

    fn word(&mut self, words: &[&'static str]) -> &'static str {
        self.rng.pick(words).copied().unwrap_or_default()
    }

    /// Everything that does not depend on other tasks.
    fn details(&mut self, row: &mut TaskRow, project: &Id) {
        if self.rng.chance(0.4) {
            row.description = format!(
                "<b>Before you start</b><ul><li>{} {}</li><li>Tell the others</li></ul>Then go on.",
                self.word(&VERBS),
                self.word(&THINGS),
            );
        }
        row.importance = match self.rng.below(10) {
            0 => wire::Importance::High,
            1 => wire::Importance::Low,
            _ => wire::Importance::Normal,
        };
        for _ in 0..self.rng.below(3) {
            let person = self.rng.pick(&self.people).cloned();
            person.iter().for_each(|person| add(&mut row.responsibles, person));
        }
        for person in &row.responsibles {
            add(&mut row.followers, person);
        }
        row.shared = self.people.iter().take(4).cloned().collect();
        if let Some(status) = self.world.first_status(project) {
            self.world.set_status(row, &status, row.created);
        }
        if self.rng.chance(0.03) {
            row.item_type = Some(self.item_type.clone());
        }
        row.recurrent = self.rng.chance(0.02);
        for (id, kind) in self.fields.clone() {
            if self.rng.chance(0.15) {
                let value = self.value(&kind);
                row.custom_fields.push(wire::CustomFieldValue { id, value: Some(value) });
            }
        }
    }

    /// In the formats that were seen live, or the most likely one.
    fn value(&mut self, kind: &FieldType) -> String {
        let number = self.rng.below(2000);
        match kind {
            FieldType::Text => "Ask <strong>first</strong> &amp; then cut".into(),
            FieldType::DropDown => self.word(&STAGES).into(),
            FieldType::Multiple => {
                let (first, second) = (self.word(&MATERIALS), self.word(&MATERIALS));
                let choices = if first == second { vec![first] } else { vec![first, second] };
                serde_json::Value::from(choices).to_string()
            }
            // An empty text also means "not set".
            FieldType::Numeric if number < 100 => String::new(),
            FieldType::Numeric | FieldType::Currency => format!("{}.5", number),
            FieldType::Percentage => format!("{}", number % 101),
            FieldType::Date | FieldType::CalculatedDate => self.day(number as i64 % 90).to_string(),
            FieldType::Duration | FieldType::CalculatedNumeric => {
                format!("{}:{:02}", number / 4, number % 4 * 15)
            }
            FieldType::Checkbox => number.is_multiple_of(2).to_string(),
            FieldType::Contacts => self
                .people
                .iter()
                .take(1 + number % 2)
                .map(Id::as_str)
                .collect::<Vec<_>>()
                .join(", "),
            _ => String::new(),
        }
    }

    /// Folders and parent tasks.
    fn homes(&mut self, row: &mut TaskRow, project: &Id, siblings: &[Id]) {
        let near = &siblings[siblings.len().saturating_sub(6)..];
        if let Some(above) = self.rng.pick(near).cloned().filter(|_| self.rng.chance(0.25)) {
            row.supers.push(above);
            // Now and then a second parent task.
            if let Some(above) = self.rng.pick(near).filter(|_| self.rng.chance(0.1)) {
                add(&mut row.supers, above);
            }
            // Most subtasks are only that.
            if self.rng.chance(0.85) {
                return;
            }
        }
        row.parents.push(project.clone());
        if self.rng.chance(0.08) {
            let other = self.rng.pick(&self.projects).cloned();
            other.iter().for_each(|other| add(&mut row.parents, other));
        }
    }

    /// `after` is the end of the task that this one waits for.
    fn dates(&mut self, row: &mut TaskRow, after: Option<DateTime>) {
        let kind = self.rng.below(100);
        let weekends = self.rng.chance(0.03);
        let first = match after {
            Some(due) => due.date().tomorrow().unwrap_or(self.today),
            None => {
                let distance = self.rng.below(160) as i64 - 80;
                self.day(distance)
            }
        };
        let mut calendar = self.office.clone();
        calendar.weekends = weekends;
        let mut first = first;
        while !calendar.is_working_day(first) {
            first = first.tomorrow().unwrap_or(first);
        }
        if after.is_none() && kind < 35 {
            // Not scheduled, sometimes with an estimate.
            row.dates.duration = (kind < 8).then_some(960);
        } else if after.is_none() && kind < 43 {
            row.dates = wire::TaskDates {
                kind: Some(DatesType::Milestone),
                due: Some(crate::calendar::at_closing(first)),
                ..Default::default()
            };
        } else {
            let start = at_opening(first);
            // Whole days mostly, else some hours.
            let minutes = if self.rng.chance(0.9) {
                480 * (1 + self.rng.below(8) as i64)
            } else {
                60 * (1 + self.rng.below(30) as i64)
            };
            row.dates = wire::TaskDates {
                kind: Some(DatesType::Planned),
                duration: Some(minutes),
                start: Some(start),
                due: calendar.finish(start, minutes * 60),
                work_on_weekends: weekends.then_some(true),
            };
        }
    }

    /// Past tasks are mostly done, current ones are at any stage.
    fn progress(&mut self, row: &mut TaskRow, project: &Id) {
        let is_past = row.dates.due.is_some_and(|due| due.date() < self.today);
        let is_done = self.rng.chance(if is_past { 0.8 } else { 0.05 });
        let statuses = self.world.workflow_for(project);
        let statuses = statuses.and_then(|row| row.wire.custom_statuses.clone());
        let wanted =
            |status: &wire::CustomStatus| (status.group == Some(StatusGroup::Completed)) == is_done;
        let statuses: Vec<_> = statuses.unwrap_or_default().into_iter().filter(wanted).collect();
        if let Some(status) = self.rng.pick(&statuses) {
            self.world.set_status(row, &status.id, row.updated);
        }
    }

    /// Comments, files, time entries and approvals. Returns the files, because they are counted in
    /// the task first.
    fn extras(&mut self, row: &mut TaskRow) -> Vec<AttachmentRow> {
        let start = self.world.start;
        let when = |rng: &mut Rng| {
            let age = start.as_second() - row.created.as_second();
            seconds_before(start, 60 + rng.below(age as usize - 60) as i64)
        };
        if self.rng.chance(0.2) {
            let mut root = None;
            let mut at = when(&mut self.rng);
            for _ in 0..1 + self.rng.below(4) {
                let id = self.world.new_id(Kind::Comment).0;
                let is_reply = root.is_some() && self.rng.chance(0.3);
                let is_email = self.rng.chance(0.05);
                let kind =
                    if is_email { wire::CommentType::Email } else { wire::CommentType::Regular };
                let text = self.word(&REMARKS);
                self.world.comments.insert(wire::Comment {
                    id: id.clone(),
                    author_id: self.rng.pick(&self.people).cloned(),
                    text: Some(text.into()),
                    created_date: Some(at),
                    updated_date: Some(at),
                    task_id: Some(row.id.clone()),
                    root_comment_id: root.clone().filter(|_| is_reply),
                    kind: Some(kind),
                    ..Default::default()
                });
                root = root.or(Some(id));
                at = seconds_before(at, -60).min(start);
            }
        }
        if self.rng.chance(0.12) {
            let id = self.world.new_id(Kind::Timelog).0;
            let at = when(&mut self.rng);
            self.world.timelogs.insert(wire::Timelog {
                id,
                task_id: Some(row.id.clone()),
                user_id: self.rng.pick(&self.people).cloned(),
                category_id: self.rng.pick(&self.categories).cloned(),
                hours: Some(0.5 * (1 + self.rng.below(15)) as f64),
                tracked_date: Some(utc_date(at)),
                comment: Some("As planned".into()),
                created_date: Some(at),
                updated_date: Some(at),
                billing_type: Some(wire::BillingType::NonBillable),
                approval_status: Some(wire::TimelogApprovalStatus::NotSubmitted),
                lock_status: Some(if self.rng.chance(0.1) {
                    wire::LockStatus::Locked
                } else {
                    wire::LockStatus::Unlocked
                }),
                export_status: Some(wire::ExportStatus::NotExported),
                finance: None,
            });
        }
        if self.rng.chance(0.02) {
            let id = self.world.new_id(Kind::Approval).0;
            let approver = self.rng.pick(&self.people).cloned();
            let status = if self.rng.chance(0.5) {
                wire::ApprovalStatus::Pending
            } else {
                wire::ApprovalStatus::Approved
            };
            self.world.approvals.insert(wire::Approval {
                id,
                task_id: Some(row.id.clone()),
                author_id: row.authors.first().cloned(),
                title: Some(row.title.clone()),
                description: Some("Please have a look.".into()),
                kind: Some(wire::ApprovalType::Regular),
                finished: Some(status != wire::ApprovalStatus::Pending),
                decisions: Some(vec![wire::ApprovalDecision {
                    approver_id: approver,
                    status: Some(status.clone()),
                    updated_date: Some(row.updated),
                    ..Default::default()
                }]),
                status: Some(status),
                updated_date: Some(row.updated),
                attachment_ids: Some(vec![]),
                ..Default::default()
            });
        }
        let mut files = Vec::new();
        if self.rng.chance(0.06) {
            let author = self.rng.pick(&self.people).cloned().unwrap_or_default();
            let at = when(&mut self.rng);
            let text = b"Length;Width\n120;40\n";
            let (name, bytes): (_, &[u8]) =
                if self.rng.chance(0.5) { ("sketch.png", PIXEL) } else { ("sizes.csv", text) };
            let mut file = self.world.new_attachment(name, &author, bytes, at);
            file.task_id = Some(row.id.clone());
            row.attachments = 1;
            if self.rng.chance(0.3) {
                let mut newer = self.world.new_attachment(name, &author, bytes, start);
                newer.task_id = Some(row.id.clone());
                newer.version = Some(2);
                newer.origin_version_id = Some(file.id.clone());
                file.current_attachment_id = Some(newer.id.clone());
                files.push(AttachmentRow { wire: newer, bytes: bytes.to_vec() });
            }
            files.insert(0, AttachmentRow { wire: file, bytes: bytes.to_vec() });
        }
        files
    }
}
