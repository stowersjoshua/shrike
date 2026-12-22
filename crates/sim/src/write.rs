use std::collections::{HashMap, HashSet, VecDeque};

use api::request::{
    BulkTaskChange, CommentTarget, CommentText, CustomFieldChange, Dates, DependencyChange, Item,
    MetadataChange, NewDependency, NewTask, NewTimelog, OtherEnd, TaskChange, TaskWriteField,
    TimelogChange, UploadTarget,
};
use api::wire::{self, CustomFieldType as FieldType, DatesType, ItemScope, RelationType};
use api::{DateOrTime, ErrorCode, Id, NetError, Page, Reply, Request};
use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use serde_json::Value;

use crate::calendar::{Edge, LAST_YEAR, at_closing, at_opening};
use crate::log::{self, Effect, Entity, What};
use crate::quirks::LastParent;
use crate::read::{check_id_list, subtasks_of};
use crate::world::{
    Access, AttachmentRow, Binned, Kind, TaskRow, World, add, forbidden, gone, invalid,
    not_allowed, refuse,
};
use crate::{Quirks, text};

/// The room between two neighbours in the manual order.
const RANK_STEP: u64 = 1 << 32;

/// Carries out one request or action, and remembers what it touched.
///
/// Everything is checked before anything is changed, so a refused request has no effect.
pub(crate) struct Writer<'a> {
    pub world: &'a mut World,
    pub quirks: &'a Quirks,
    /// In whole seconds.
    pub now: Timestamp,
    pub actor: Id,
    /// Whether the actor may change everything.
    pub may_all: bool,
    touched: Vec<(Entity, Id, Option<Value>)>,
    seen: HashSet<(Entity, Id)>,
    rescheduled: HashSet<Id>,
    old_tasks: Vec<(Id, Option<TaskRow>)>,
}

/// What a [`Writer`] did.
pub(crate) struct Done {
    pub effects: Vec<Effect>,
    /// The touched tasks as they were before.
    pub old_tasks: Vec<(Id, Option<TaskRow>)>,
}

type Outcome<T = ()> = Result<T, NetError>;

/// A checked change of one task that has not happened yet.
struct Plan {
    row: TaskRow,
    before: Option<Id>,
    after: Option<Id>,
    /// It lost its last home and goes to the recycle bin.
    to_bin: bool,
}

impl<'a> Writer<'a> {
    pub fn new(world: &'a mut World, quirks: &'a Quirks, now: Timestamp, actor: Id) -> Self {
        Self {
            world,
            quirks,
            now: crate::build::whole(now),
            actor,
            may_all: false,
            touched: Vec::new(),
            seen: HashSet::new(),
            rescheduled: HashSet::new(),
            old_tasks: Vec::new(),
        }
    }

    pub fn finish(self, no: u64, by_client: bool) -> Done {
        let mut effects = Vec::new();
        for (entity, id, before) in self.touched {
            let after = self.world.snapshot(entity, &id);
            let is_deleted = |item: &Value| {
                item.get("scope")
                    .and_then(Value::as_str)
                    .is_some_and(|scope| scope.starts_with('R'))
            };
            let deleted = |item: &Option<Value>| item.as_ref().is_some_and(is_deleted);
            let has_bin = matches!(entity, Entity::Task | Entity::Folder);
            let what = match (&before, &after) {
                (None, None) => continue,
                (None, Some(_)) => What::Created,
                (Some(_), None) if has_bin => What::Erased,
                (Some(_), None) => What::Deleted,
                _ if deleted(&after) && !deleted(&before) => What::Deleted,
                _ if deleted(&before) && !deleted(&after) => What::Restored,
                _ if self.rescheduled.contains(&id) => What::Rescheduled,
                _ => What::Changed,
            };
            let changes = log::changes(before.as_ref(), after.as_ref());
            if what == What::Changed && changes.is_empty() {
                continue;
            }
            effects.push(Effect { no, by_client, at: self.now, entity, id, what, changes });
        }
        Done { effects, old_tasks: self.old_tasks }
    }

    /// `body` is the content of the file for an upload.
    pub fn apply(&mut self, request: &Request, body: Option<Vec<u8>>) -> Outcome<Reply> {
        let last_number = self.world.last_number;
        let result = self.dispatch(request, body);
        if result.is_err() && self.touched.is_empty() {
            self.world.last_number = last_number;
        }
        result
    }

    fn dispatch(&mut self, request: &Request, body: Option<Vec<u8>>) -> Outcome<Reply> {
        match request {
            Request::CreateTask { folder, task } => self.create_task(folder, task),
            Request::UpdateTask { id, change } => self.update_task(id, change),
            Request::UpdateTasks { ids, change } => self.update_tasks(ids, change),
            Request::DeleteTask { id } => self.delete_task(id),
            Request::CreateDependency { of, dependency } => self.create_dependency(of, dependency),
            Request::UpdateDependency { id, change } => self.update_dependency(id, change),
            Request::DeleteDependency { id } => self.delete_dependency(id),
            Request::CreateComment { on, comment } => self.create_comment(on, comment),
            Request::UpdateComment { id, comment } => self.update_comment(id, comment),
            Request::DeleteComment { id } => self.delete_comment(id),
            Request::UploadAttachment { to, file_name, .. } => {
                self.create_attachment(to, file_name, body.unwrap_or_default())
            }
            Request::DeleteAttachment { id } => self.delete_attachment(id),
            Request::CreateTimelog { task, timelog } => self.create_timelog(task, timelog),
            Request::UpdateTimelog { id, change } => self.update_timelog(id, change),
            Request::DeleteTimelog { id } => self.delete_timelog(id),
            _ => Err(refuse(404, ErrorCode::MethodNotFound, "Method not found")),
        }
    }

    /// Must be called before an item changes, or the log will not show the change.
    pub fn touch(&mut self, entity: Entity, id: &Id) {
        if self.seen.insert((entity, id.clone())) {
            self.touched.push((entity, id.clone(), self.world.snapshot(entity, id)));
            if entity == Entity::Task {
                self.old_tasks.push((id.clone(), self.world.tasks.get(id).cloned()));
            }
        }
    }

    /// Changes a task and moves its `updatedDate` if asked.
    pub fn edit(&mut self, id: &Id, bump: bool, change: impl FnOnce(&mut TaskRow)) {
        self.touch(Entity::Task, id);
        let now = self.now;
        if let Some(row) = self.world.tasks.get_mut(id) {
            change(row);
            if bump {
                row.updated = now;
            }
        }
    }
}

/// Permissions and checks.
impl Writer<'_> {
    fn check(&self, kind: Kind, id: &Id) -> Outcome {
        check_id_list(std::slice::from_ref(id))?;
        self.world.check(kind, id, self.quirks)
    }

    fn allow(&self, access: Access, kind: Kind) -> Outcome {
        match access {
            _ if self.may_all => Ok(()),
            Access::Full => Ok(()),
            Access::Read => Err(not_allowed("You are not allowed to change this")),
            Access::None if self.quirks.no_access_looks_gone => Err(gone(kind, self.quirks)),
            Access::None => Err(forbidden()),
        }
    }

    /// The task, if the actor may change it. Tasks in the recycle bin are refused unless `deleted`.
    fn writable_task(&self, id: &Id, deleted: bool) -> Outcome<&TaskRow> {
        self.check(Kind::Task, id)?;
        let row = self.world.tasks.get(id).ok_or_else(|| gone(Kind::Task, self.quirks))?;
        self.allow(self.world.task_access(row), Kind::Task)?;
        if row.bin.is_some() && !deleted && !self.quirks.deleted_task_editable {
            return Err(not_allowed("The task is in the Recycle Bin"));
        }
        Ok(row)
    }

    /// A task that can get new relations. Deleted ones cannot, even if they can be edited.
    fn check_live(&self, id: &Id) -> Outcome {
        if self.writable_task(id, false)?.bin.is_some() {
            return Err(not_allowed("The task is in the Recycle Bin"));
        }
        Ok(())
    }

    /// A folder that may be changed or may get something new in it.
    fn check_folder(&self, id: &Id, root_too: bool) -> Outcome {
        self.check(Kind::Folder, id)?;
        let row = self.world.folders.get(id).ok_or_else(|| gone(Kind::Folder, self.quirks))?;
        match row.scope {
            ItemScope::WsRoot if root_too => {}
            ItemScope::WsFolder => {}
            _ => return Err(invalid("This folder cannot be used here")),
        }
        self.allow(self.world.folder_access(id), Kind::Folder)
    }

    fn check_item(&self, item: &Item) -> Outcome {
        match item {
            Item::Task(id) => self.writable_task(id, false).map(|_| ()),
            Item::Folder(id) => self.check_folder(id, false),
        }
    }

    fn check_person(&self, id: &Id) -> Outcome {
        self.check(Kind::Contact, id)?;
        let is_person = self.world.contacts.get(id).is_some_and(|contact| {
            contact.kind != Some(wire::ContactType::Group) && contact.deleted != Some(true)
        });
        if is_person { Ok(()) } else { Err(invalid("This contact cannot be used here")) }
    }

    fn check_metadata(&self, changes: &[MetadataChange]) -> Outcome {
        if changes.len() > 100 {
            return Err(invalid("At most 100 metadata entries are allowed"));
        }
        for change in changes {
            let is_allowed =
                |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-';
            let key = &change.key;
            if key.is_empty() || key.len() >= 50 || !key.bytes().all(is_allowed) {
                return Err(invalid("The key of a metadata entry is not allowed"));
            }
            if change.value.as_ref().is_some_and(|value| value.chars().count() >= 1000) {
                return Err(invalid("The value of a metadata entry is too long"));
            }
        }
        Ok(())
    }

    fn check_custom_fields(&self, changes: &[CustomFieldChange]) -> Outcome {
        if changes.len() > 100 {
            return Err(invalid("At most 100 custom fields are allowed"));
        }
        for change in changes {
            self.check(Kind::CustomField, &change.id)?;
            let Some(field) = self.world.custom_fields.get(&change.id) else { continue };
            let settings = field.settings.as_ref();
            if settings.and_then(|settings| settings.read_only) == Some(true) {
                return Err(invalid("This custom field cannot be written"));
            }
            let Some(value) = &change.value else { continue };
            if value.chars().count() > 4000 || value.contains('\0') || value.starts_with('\u{11}') {
                return Err(invalid("The value of a custom field is not allowed"));
            }
            if self.quirks.field_values_are_checked && !value.is_empty() && !fits(field, value) {
                return Err(invalid("The value does not fit the type of the custom field"));
            }
        }
        Ok(())
    }
}

/// Whether a text is a value of the field's type.
fn fits(field: &wire::CustomField, value: &str) -> bool {
    let options = field.settings.as_ref().and_then(|settings| settings.values.as_ref());
    let known = |value: &str| options.is_none_or(|all| all.iter().any(|option| option == value));
    match field.kind {
        Some(FieldType::DropDown) => known(value),
        Some(FieldType::Multiple) => serde_json::from_str::<Vec<String>>(value)
            .is_ok_and(|values| values.iter().all(|value| known(value))),
        Some(FieldType::Numeric | FieldType::Currency | FieldType::Percentage) => {
            value.parse::<f64>().is_ok_and(f64::is_finite)
        }
        Some(FieldType::Date) => value.parse::<Date>().is_ok(),
        Some(FieldType::Duration) => value.split_once(':').is_some_and(|(hours, minutes)| {
            hours.parse::<u32>().is_ok() && minutes.parse::<u32>().is_ok_and(|minutes| minutes < 60)
        }),
        Some(FieldType::Checkbox) => value == "true" || value == "false",
        _ => true,
    }
}

/// Tasks.
impl Writer<'_> {
    fn create_task(&mut self, folder: &Id, task: &NewTask) -> Outcome<Reply> {
        self.check_folder(folder, true)?;
        if task.title.trim().is_empty() {
            return Err(refuse(400, ErrorCode::ParameterRequired, "Parameter 'title' is required"));
        }
        let (actor, now) = (self.actor.clone(), self.now);
        let mut row = self.world.new_task(&task.title, &actor, now);
        if let Some(status) = self.world.first_status(folder) {
            self.world.set_status(&mut row, &status, now);
        }
        row.rank = self.world.top_rank() + RANK_STEP;
        row.shared =
            self.world.folders.get(folder).map(|row| row.shared.clone()).unwrap_or_default();
        add(&mut row.shared, &actor);
        let is_pure_subtask = *folder == self.world.root && !task.super_tasks.is_empty();
        if !is_pure_subtask || self.quirks.pure_subtask_lists_root {
            row.parents.push(folder.clone());
        }
        let change = TaskChange {
            description: task.description.clone(),
            importance: task.importance.clone(),
            custom_status: task.custom_status.clone(),
            dates: task.dates.clone(),
            add_parents: task.parents.clone(),
            add_super_tasks: task.super_tasks.clone(),
            add_responsibles: task.responsibles.clone(),
            add_followers: task.followers.clone(),
            priority_before: task.priority_before.clone(),
            priority_after: task.priority_after.clone(),
            metadata: task.metadata.clone(),
            custom_fields: task.custom_fields.clone(),
            convert_to_custom_item_type: task.custom_item_type_id.clone(),
            ..Default::default()
        };
        let plan = self.plan(row, &change)?;
        let id = plan.row.id.clone();
        self.commit(plan);
        Ok(self.changed_tasks(&[id], &task.fields))
    }

    fn update_task(&mut self, id: &Id, change: &TaskChange) -> Outcome<Reply> {
        let restore = change.restore == Some(true);
        let row = self.writable_task(id, restore)?;
        let restored = restore && row.bin.is_some();
        let row = if restored { self.restored(row) } else { row.clone() };
        let plan = self.plan(row, change)?;
        if restored {
            self.bring_back_subtasks(id);
        }
        let old = self.world.tasks.get(id).and_then(|row| row.bin.clone());
        self.commit(plan);
        if let Some(old) = old.filter(|_| restored) {
            self.bring_back_links(&old.dependencies);
        }
        Ok(self.changed_tasks(std::slice::from_ref(id), &change.fields))
    }

    fn update_tasks(&mut self, ids: &[Id], change: &BulkTaskChange) -> Outcome<Reply> {
        check_id_list(ids)?;
        if ids.len() > api::request::MAX_IDS_PER_UPDATE {
            return Err(invalid("At most 100 tasks can be changed at once"));
        }
        let change = TaskChange {
            description: change.description.clone(),
            custom_status: change.custom_status.clone(),
            add_parents: change.add_parents.clone(),
            remove_parents: change.remove_parents.clone(),
            add_responsibles: change.add_responsibles.clone(),
            remove_responsibles: change.remove_responsibles.clone(),
            custom_fields: change.custom_fields.clone(),
            convert_to_custom_item_type: change.convert_to_custom_item_type.clone(),
            ..Default::default()
        };
        let mut unique = Vec::new();
        for id in ids {
            add(&mut unique, id);
        }
        let mut plans = Vec::new();
        let mut problem = None;
        for id in &unique {
            match self.writable_task(id, false).cloned().and_then(|row| self.plan(row, &change)) {
                Ok(plan) => plans.push(plan),
                Err(error) if self.quirks.bulk_is_atomic => return Err(error),
                Err(error) => problem = Some(error),
            }
        }
        for plan in plans {
            self.commit(plan);
        }
        match problem {
            Some(error) => Err(error),
            None => Ok(self.changed_tasks(&unique, &[])),
        }
    }

    /// The answer to a change: the full items.
    fn changed_tasks(&self, ids: &[Id], fields: &[TaskWriteField]) -> Reply {
        let rows = ids.iter().filter_map(|id| self.world.tasks.get(id));
        let tasks = rows.map(|row| {
            let mut task = self.world.full_task(row, &[]);
            let all = self.world.full_task(row, api::request::TaskField::ALL);
            for field in fields {
                match field {
                    TaskWriteField::CustomItemTypeId => {
                        task.custom_item_type_id = all.custom_item_type_id.clone();
                    }
                    TaskWriteField::BillingType => task.billing_type = all.billing_type.clone(),
                    TaskWriteField::WorkScheduleId => {
                        task.work_schedule_id = all.work_schedule_id.clone();
                    }
                    TaskWriteField::EffortAllocation => {
                        task.effort_allocation = all.effort_allocation.clone();
                    }
                    TaskWriteField::ResponsiblePlaceholderIds => {
                        task.responsible_placeholder_ids = all.responsible_placeholder_ids.clone();
                    }
                }
            }
            task
        });
        Reply::Tasks(Page::whole(tasks.collect()))
    }

    /// Checks a change and works out the result, without touching the world.
    fn plan(&self, mut row: TaskRow, change: &TaskChange) -> Outcome<Plan> {
        if let Some(title) = &change.title {
            if title.trim().is_empty() {
                return Err(invalid("The title is empty"));
            }
            row.title.clone_from(title);
        }
        if let Some(description) = &change.description {
            row.description = if self.quirks.rewrites_html {
                text::rewritten(description)
            } else {
                description.clone()
            };
        }
        if let Some(importance) = &change.importance {
            if matches!(importance, wire::Importance::Unknown(_)) {
                return Err(invalid("Parameter 'importance' is invalid"));
            }
            row.importance = importance.clone();
        }
        if let Some(status) = &change.custom_status {
            self.check(Kind::Status, status)?;
            let workflow = |id: &Id| self.world.statuses.get(id).map(|(_, workflow)| workflow);
            if self.quirks.foreign_status_refused && workflow(status) != workflow(&row.status) {
                return Err(invalid("The status belongs to another workflow"));
            }
            self.world.set_status(&mut row, status, self.now);
        }
        let to_bin = self.plan_relations(&mut row, change)?;
        self.check_metadata(&change.metadata)?;
        for entry in &change.metadata {
            row.metadata.retain(|known| known.key != entry.key);
            if entry.value.is_some() {
                row.metadata
                    .push(wire::Metadata { key: entry.key.clone(), value: entry.value.clone() });
            }
        }
        self.check_custom_fields(&change.custom_fields)?;
        for field in &change.custom_fields {
            let known = row.custom_fields.iter_mut().find(|known| known.id == field.id);
            match (known, &field.value) {
                (Some(known), Some(_)) => known.value.clone_from(&field.value),
                (None, Some(_)) => row.custom_fields.push(wire::CustomFieldValue {
                    id: field.id.clone(),
                    value: field.value.clone(),
                }),
                (_, None) => row.custom_fields.retain(|known| known.id != field.id),
            }
        }
        if let Some(id) = &change.convert_to_custom_item_type {
            self.check(Kind::ItemType, id)?;
            let kind = self.world.item_types.get(id).and_then(|row| row.related_type.as_ref());
            if kind != Some(&wire::RelatedType::Task) {
                return Err(invalid("This item type is not for tasks"));
            }
            row.item_type = Some(id.clone());
        }
        // Last, because the working days can depend on the people.
        if let Some(dates) = &change.dates {
            row.dates = self.resolve_dates(&row, dates)?;
        }
        if change.priority_before.is_some() && change.priority_after.is_some() {
            return Err(invalid("Give either 'priorityBefore' or 'priorityAfter'"));
        }
        for anchor in change.priority_before.iter().chain(&change.priority_after) {
            self.check(Kind::Task, anchor)?;
            if *anchor == row.id {
                return Err(invalid("A task cannot be placed next to itself"));
            }
        }
        let (before, after) = (change.priority_before.clone(), change.priority_after.clone());
        Ok(Plan { row, before, after, to_bin })
    }

    /// Folders, parent tasks and people. Returns whether the task loses its last home and has to
    /// go to the recycle bin.
    fn plan_relations(&self, row: &mut TaskRow, change: &TaskChange) -> Outcome<bool> {
        for id in &change.add_parents {
            self.check_folder(id, true)?;
        }
        for id in &change.remove_parents {
            self.check(Kind::Folder, id)?;
            if *id == self.world.bin {
                return Err(invalid("The Recycle Bin cannot be used here"));
            }
        }
        let moves = [
            &change.add_parents,
            &change.remove_parents,
            &change.add_super_tasks,
            &change.remove_super_tasks,
        ];
        if row.bin.is_some() && moves.iter().any(|ids| !ids.is_empty()) {
            return Err(not_allowed("The task is in the Recycle Bin"));
        }
        for id in &change.add_super_tasks {
            self.check_live(id)?;
            if *id == row.id || subtasks_of(self.world, &row.id).contains(id) {
                return Err(invalid("A task cannot be its own subtask"));
            }
        }
        for id in &change.remove_super_tasks {
            self.check(Kind::Task, id)?;
        }
        for id in change.add_responsibles.iter().chain(&change.add_followers) {
            self.check_person(id)?;
        }
        for id in &change.remove_responsibles {
            self.check(Kind::Contact, id)?;
        }

        let apply = |ids: &mut Vec<Id>, more: &[Id], less: &[Id]| {
            ids.retain(|id| !less.contains(id) || more.contains(id));
            more.iter().for_each(|id| add(ids, id));
        };
        apply(&mut row.parents, &change.add_parents, &change.remove_parents);
        apply(&mut row.supers, &change.add_super_tasks, &change.remove_super_tasks);
        apply(&mut row.responsibles, &change.add_responsibles, &change.remove_responsibles);
        apply(&mut row.followers, &change.add_followers, &[]);
        match change.follow {
            Some(true) => add(&mut row.followers, &self.actor),
            Some(false) if self.quirks.unfollow_works => {
                row.followers.retain(|id| *id != self.actor);
            }
            _ => {}
        }
        if !row.parents.is_empty() || !row.supers.is_empty() {
            return Ok(false);
        }
        match self.quirks.last_parent {
            LastParent::ToRoot => row.parents.push(self.world.root.clone()),
            LastParent::Refused => return Err(invalid("A task needs at least one parent")),
            LastParent::ToBin => {
                // It is binned right after, and restoring it leads there.
                row.parents.push(self.world.root.clone());
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Fills in what was not sent, by the documented rules and with their traps.
    fn resolve_dates(&self, row: &TaskRow, sent: &Dates) -> Outcome<wire::TaskDates> {
        let start = sent.start.map(|start| match start {
            DateOrTime::Date(date) => at_opening(date),
            DateOrTime::Time(time) => time,
        });
        let due = sent.due.map(|due| match due {
            DateOrTime::Date(date) => at_closing(date),
            DateOrTime::Time(time) => time,
        });
        let in_range = |at: &DateTime| (1970..=LAST_YEAR).contains(&at.year());
        if !start.iter().chain(&due).all(in_range) {
            return Err(invalid("Dates must be between 1970 and 2100"));
        }
        if sent.duration.is_some_and(|duration| !(0..1_800_000).contains(&duration)) {
            return Err(invalid("The duration is out of range"));
        }
        let kind = sent.kind.as_ref();
        if matches!(kind, Some(DatesType::Unknown(_))) {
            return Err(invalid("The type of the dates is unknown"));
        }
        let backlog = wire::TaskDates {
            kind: Some(DatesType::Backlog),
            duration: sent.duration,
            ..Default::default()
        };
        let is_milestone = kind == Some(&DatesType::Milestone);
        match (start, due, sent.duration) {
            (None, None, _) if kind == Some(&DatesType::Backlog) => Ok(backlog),
            _ if kind == Some(&DatesType::Backlog) => {
                Err(invalid("A task without dates cannot have a start or due date"))
            }
            // The documented trap: a duration alone clears the dates.
            (None, None, Some(_)) if !is_milestone => Ok(backlog),
            (None, None, _) => Err(invalid("The dates are incomplete")),
            // The other one: a due date alone makes a milestone, whatever the type says.
            (None, Some(due), None) => Ok(wire::TaskDates {
                kind: Some(DatesType::Milestone),
                due: Some(due),
                ..Default::default()
            }),
            (None, Some(_), Some(_)) => Err(invalid("A duration needs a start date")),
            (Some(_), _, _) if is_milestone => Err(invalid("A milestone has no start date")),
            (Some(_), None, None) => Err(invalid("A start date needs a due date or a duration")),
            (Some(start), due, duration) => {
                let mut dates = wire::TaskDates {
                    kind: Some(DatesType::Planned),
                    start: Some(start),
                    work_on_weekends: sent.work_on_weekends,
                    ..Default::default()
                };
                let calendar = self
                    .world
                    .calendar(Some(&TaskRow { dates: dates.clone(), ..row.clone() }), self.quirks);
                let by_duration =
                    duration.filter(|_| due.is_none() || !self.quirks.due_beats_duration);
                let due = match (by_duration, due) {
                    (Some(0), None) => return Err(invalid("The duration must be at least 1")),
                    (Some(minutes), _) => calendar
                        .finish(start, minutes * 60)
                        .ok_or_else(|| invalid("Dates must be between 1970 and 2100"))?,
                    (None, due) => due.unwrap_or(start),
                };
                if due < start {
                    return Err(invalid("The due date is before the start date"));
                }
                dates.due = Some(due);
                dates.duration = Some(calendar.between(start, due) / 60);
                Ok(dates)
            }
        }
    }

    fn commit(&mut self, plan: Plan) {
        let Plan { mut row, before, after, to_bin } = plan;
        let id = row.id.clone();
        let old = self.world.tasks.get(&id).cloned();
        let is_same = old.as_ref() == Some(&row) && before.is_none() && after.is_none();
        if is_same && !self.quirks.unchanged_write_bumps {
            return;
        }
        self.touch(Entity::Task, &id);
        row.updated = self.now;
        let dates = row.dates.clone();
        match &old {
            None => {
                for id in &row.supers {
                    self.touch(Entity::Task, id);
                }
                self.world.add_task(row);
            }
            Some(old) => {
                let supers = row.supers.clone();
                for gone in old.supers.iter().filter(|id| !supers.contains(id)) {
                    self.edit(gone, false, |above| above.subs.retain(|sub| *sub != id));
                }
                for new in supers.iter().filter(|id| !old.supers.contains(id)) {
                    self.edit(new, false, |above| add(&mut above.subs, &id));
                }
                if let Some(place) = self.world.tasks.get_mut(&id) {
                    *place = row;
                }
            }
        }
        if let Some(anchor) = before.as_ref().or(after.as_ref()) {
            self.place(&id, anchor, before.is_some());
        }
        if let Some(old) = old
            && old.dates != dates
        {
            self.cascade(&id, &old.dates);
        }
        if to_bin {
            self.bin_tasks(&id);
        }
    }

    /// Gives a task a place directly before (higher) or after (lower) another one.
    fn place(&mut self, id: &Id, anchor: &Id, before: bool) {
        // The second round has room, because all ranks are new.
        for _ in 0..2 {
            let Some(rank) = self.world.tasks.get(anchor).map(|row| row.rank) else { return };
            let others = self.world.tasks.iter().filter(|row| row.id != *id).map(|row| row.rank);
            let (low, high) = if before {
                let above = others.filter(|other| *other > rank).min();
                (rank, above.unwrap_or(rank.saturating_add(2 * RANK_STEP)))
            } else {
                let below = others.filter(|other| *other < rank).max();
                (below.unwrap_or(rank.saturating_sub(2 * RANK_STEP)), rank)
            };
            if high - low >= 2 {
                if let Some(row) = self.world.tasks.get_mut(id) {
                    row.rank = low + (high - low) / 2;
                }
                if self.quirks.reorder_renumbers {
                    self.renumber();
                }
                return;
            }
            self.renumber();
        }
    }

    /// New ranks for everything, in the same order. Not in the log, because it means nothing to
    /// the user.
    fn renumber(&mut self) {
        let mut rows: Vec<_> = self.world.tasks.iter_mut().collect();
        rows.sort_by_key(|row| row.rank);
        for (row, place) in rows.into_iter().zip(1u64..) {
            row.rank = (1 << 60) + place * RANK_STEP + 1;
        }
    }
}

/// Moving what depends on a moved task.
impl Writer<'_> {
    /// Moves everything after a task by as much working time as the task itself moved. Each task
    /// moves once, also if several paths lead to it.
    fn cascade(&mut self, first: &Id, old: &wire::TaskDates) {
        let mut waiting: HashMap<Id, usize> = HashMap::new();
        let mut open = vec![first.clone()];
        while let Some(id) = open.pop() {
            for (_, successor) in self.links_after(&id) {
                let count = waiting.entry(successor.clone()).or_default();
                *count += 1;
                if *count == 1 {
                    open.push(successor);
                }
            }
        }
        let mut shifts: HashMap<Id, i64> = HashMap::new();
        let mut ready = VecDeque::from([(first.clone(), old.clone())]);
        while let Some((id, old)) = ready.pop_front() {
            let Some(row) = self.world.tasks.get(&id) else { continue };
            let calendar = self.world.calendar(Some(row), self.quirks);
            let new = row.dates.clone();
            for (relation, successor) in self.links_after(&id) {
                let anchor = |dates: &wire::TaskDates| match relation {
                    RelationType::StartToStart | RelationType::StartToFinish => dates.start,
                    _ => dates.due,
                };
                let shift = match (anchor(&old), anchor(&new)) {
                    (Some(old), Some(new)) => calendar.between(old, new),
                    _ => 0,
                };
                // The longest way wins, the first one if two are equally long. This also takes a
                // task back to where it was when the first one goes back.
                let longest = shifts.entry(successor.clone()).or_default();
                if shift.abs() > longest.abs() {
                    *longest = shift;
                }
                let left = waiting.entry(successor.clone()).or_default();
                *left = left.saturating_sub(1);
                if *left == 0 {
                    let shift = shifts.get(&successor).copied().unwrap_or_default();
                    let Some(row) = self.world.tasks.get(&successor) else { continue };
                    let before = row.dates.clone();
                    self.shift(&successor, shift);
                    ready.push_back((successor, before));
                }
            }
        }
    }

    /// The tasks that directly wait for this one, in order of the links' creation.
    fn links_after(&self, id: &Id) -> Vec<(RelationType, Id)> {
        let row = self.world.tasks.get(id);
        row.into_iter()
            .flat_map(|row| &row.dependencies)
            .filter_map(|link| self.world.dependencies.get(link))
            .filter(|link| link.predecessor_id.as_ref() == Some(id))
            .filter_map(|link| Some((link.relation_type.clone()?, link.successor_id.clone()?)))
            .collect()
    }

    /// Moves one task by working time. It keeps its duration.
    fn shift(&mut self, id: &Id, by: i64) {
        let Some(row) = self.world.tasks.get(id).filter(|_| by != 0) else { return };
        if row.completed.is_some() && !self.quirks.completed_tasks_follow {
            return;
        }
        let calendar = self.world.calendar(Some(row), self.quirks);
        let mut dates = row.dates.clone();
        let moved = match (&row.dates.kind, row.dates.start, row.dates.due) {
            (Some(DatesType::Planned), Some(start), Some(due)) => {
                let work = calendar.between(start, due);
                calendar.shift(start, by, Edge::Start).and_then(|new_start| {
                    dates.start = Some(new_start);
                    // Without working time in it, for example on a Sunday, keep the plain length.
                    dates.due = if work == 0 {
                        new_start.checked_add(due.duration_since(start)).ok()
                    } else {
                        calendar.finish(new_start, work)
                    };
                    dates.due
                })
            }
            (Some(DatesType::Milestone), _, Some(due)) if self.quirks.milestones_follow => {
                dates.due = calendar.shift(due, by, Edge::End);
                dates.due
            }
            _ => None,
        };
        if moved.is_some() {
            self.rescheduled.insert(id.clone());
            self.edit(id, true, |row| row.dates = dates);
        }
    }

    /// Moves the later task of a link if its dates do not fit.
    fn make_fit(&mut self, link: &Id) {
        let Some(link) = self.world.dependencies.get(link).cloned() else { return };
        let end = |id: &Option<Id>| id.as_ref().and_then(|id| self.world.tasks.get(id));
        let (Some(first), Some(second)) = (end(&link.predecessor_id), end(&link.successor_id))
        else {
            return;
        };
        let (from, to, edge) = match link.relation_type {
            Some(RelationType::StartToStart) => {
                (first.dates.start, second.dates.start, Edge::Start)
            }
            Some(RelationType::FinishToFinish) => (first.dates.due, second.dates.due, Edge::End),
            Some(RelationType::StartToFinish) => (first.dates.start, second.dates.due, Edge::End),
            _ => (first.dates.due, second.dates.start, Edge::Start),
        };
        let (Some(from), Some(to)) = (from, to) else { return };
        let calendar = self.world.calendar(Some(second), self.quirks);
        let lag = link.lag_time.unwrap_or_default() * 60;
        let Some(earliest) = calendar.shift(from, lag, edge) else { return };
        let missing = calendar.between(to, earliest);
        if missing > 0 {
            let (id, old) = (second.id.clone(), second.dates.clone());
            self.shift(&id, missing);
            self.cascade(&id, &old);
        }
    }
}

/// Recycle bin.
impl Writer<'_> {
    fn delete_task(&mut self, id: &Id) -> Outcome<Reply> {
        let row = self.writable_task(id, true)?;
        if row.bin.is_none() {
            self.bin_tasks(id);
        } else if self.quirks.second_delete_refused {
            return Err(not_allowed("The task is in the Recycle Bin"));
        }
        Ok(self.changed_tasks(std::slice::from_ref(id), &[]))
    }

    /// Moves a task to the recycle bin with the subtasks that have no other home.
    fn bin_tasks(&mut self, top: &Id) {
        let root = self.world.root.clone();
        let mut going = vec![top.clone()];
        let mut next = 0;
        while let Some(id) = going.get(next).cloned() {
            next += 1;
            for sub in self.world.tasks.get(&id).map(|row| row.subs.clone()).unwrap_or_default() {
                let goes = self.quirks.delete_takes_subtasks
                    && self.world.tasks.get(&sub).is_some_and(|row| {
                        row.parents.iter().all(|id| *id == root)
                            && row.supers.iter().all(|id| going.contains(id))
                    });
                if goes {
                    add(&mut going, &sub);
                }
            }
        }
        self.bin_these(&going, |id| id == top);
        let bin = self.world.bin.clone();
        let supers = self.world.tasks.get(top).map(|row| row.supers.clone()).unwrap_or_default();
        for above in &supers {
            self.edit(above, false, |above| above.subs.retain(|sub| sub != top));
        }
        self.edit(top, true, |row| {
            row.parents = vec![bin];
            row.supers.clear();
        });
    }

    /// Marks tasks as deleted, cuts their links and finds a home for subtasks that stay.
    pub fn bin_these(&mut self, going: &[Id], bump: impl Fn(&Id) -> bool) {
        let set: HashSet<&Id> = going.iter().collect();
        for id in going {
            let Some(row) = self.world.tasks.get(id).cloned() else { continue };
            let links: Vec<_> = row.dependencies.iter().filter_map(|id| self.cut(id)).collect();
            let bump = bump(id) || self.quirks.delete_bumps_descendants;
            let root = self.world.root.clone();
            self.edit(id, bump, |place| {
                place.parents.retain(|id| *id != root);
                place.bin = Some(Binned {
                    parents: row.parents.clone(),
                    supers: row.supers.clone(),
                    dependencies: links,
                });
            });
            for sub in row.subs.iter().filter(|sub| !set.contains(sub)) {
                self.edit(id, false, |place| place.subs.retain(|other| other != sub));
                self.edit(sub, false, |place| place.supers.retain(|other| other != id));
                self.give_home(sub);
            }
        }
    }

    /// A task without any parent moves to the root folder.
    pub fn give_home(&mut self, id: &Id) {
        let is_homeless = |row: &TaskRow| row.parents.is_empty() && row.supers.is_empty();
        if self.world.tasks.get(id).is_some_and(is_homeless) {
            let root = self.world.root.clone();
            self.edit(id, false, |row| row.parents.push(root));
        }
    }

    /// Removes a link and returns it. Both tasks keep their `updatedDate`.
    fn cut(&mut self, link: &Id) -> Option<wire::Dependency> {
        self.touch(Entity::Dependency, link);
        let ends = self.world.dependencies.get(link)?.clone();
        for end in [&ends.predecessor_id, &ends.successor_id].into_iter().flatten() {
            if self.world.tasks.contains(end) {
                self.touch(Entity::Task, end);
            }
        }
        self.world.remove_dependency(link)
    }

    fn is_live_folder(&self, id: &Id) -> bool {
        self.world.folders.get(id).is_some_and(|row| !row.is_deleted())
    }

    fn is_live_task(&self, id: &Id) -> bool {
        self.world.tasks.get(id).is_some_and(|row| row.bin.is_none())
    }

    /// The task as it will be outside the recycle bin.
    fn restored(&self, row: &TaskRow) -> TaskRow {
        let mut row = row.clone();
        let old = row.bin.take().unwrap_or_default();
        row.parents = old.parents.into_iter().filter(|id| self.is_live_folder(id)).collect();
        row.supers = if self.quirks.restore_brings_relations {
            old.supers.into_iter().filter(|id| self.is_live_task(id)).collect()
        } else {
            Vec::new()
        };
        if row.parents.is_empty() && row.supers.is_empty() {
            row.parents.push(self.world.root.clone());
        }
        row
    }

    /// Restores the subtasks that were deleted together with a task.
    fn bring_back_subtasks(&mut self, top: &Id) {
        let subtasks = subtasks_of(self.world, top);
        let mut links = Vec::new();
        for id in &subtasks {
            let old = self.world.tasks.get(id).and_then(|row| row.bin.clone());
            links.extend(old.into_iter().flat_map(|old| old.dependencies));
            self.bring_back(id);
        }
        for id in &subtasks {
            let row = self.world.tasks.get(id).cloned();
            let mut supers = row.map(|row| row.supers).unwrap_or_default();
            supers.retain(|id| id != top && !self.is_live_task(id));
            for above in &supers {
                self.edit(id, false, |row| row.supers.retain(|other| other != above));
                self.edit(above, false, |row| row.subs.retain(|other| other != id));
            }
        }
        self.bring_back_links(&links);
    }

    /// Undoes the deletion of a task that went with another item.
    fn bring_back(&mut self, id: &Id) {
        // Its own folder may still be in the recycle bin.
        let old = self.world.tasks.get(id).and_then(|row| row.bin.clone()).unwrap_or_default();
        let parents = old.parents.into_iter().filter(|id| self.is_live_folder(id)).collect();
        let bump = self.quirks.delete_bumps_descendants;
        self.edit(id, bump, |row| {
            row.bin = None;
            row.parents = parents;
        });
    }

    pub fn bring_back_links(&mut self, links: &[wire::Dependency]) {
        if !self.quirks.restore_brings_relations {
            return;
        }
        for link in links {
            let ends: Vec<&Id> =
                [&link.predecessor_id, &link.successor_id].into_iter().flatten().collect();
            let fits = ends.iter().all(|id| self.is_live_task(id))
                && !self.world.dependencies.contains(&link.id)
                && self.check_link(ends[0], ends[1], None).is_ok();
            if fits {
                self.touch(Entity::Dependency, &link.id);
                ends.iter().for_each(|id| self.touch(Entity::Task, id));
                self.world.add_dependency(link.clone());
            }
        }
    }
}

/// Folders. Requests cannot change them yet, but other users can.
impl Writer<'_> {
    pub fn edit_folder(
        &mut self,
        id: &Id,
        bump: bool,
        change: impl FnOnce(&mut crate::world::FolderRow),
    ) {
        self.touch(Entity::Folder, id);
        let now = self.now;
        if let Some(row) = self.world.folders.get_mut(id) {
            change(row);
            if bump {
                row.updated = now;
            }
        }
    }

    pub fn create_folder(&mut self, parent: &Id, title: &str, is_project: bool) -> Outcome<Id> {
        self.check_folder(parent, true)?;
        let now = self.now;
        let mut row = self.world.new_folder(title, std::slice::from_ref(parent), now);
        if is_project {
            row.project = Some(wire::Project {
                author_id: Some(self.actor.clone()),
                owner_ids: Some(vec![self.actor.clone()]),
                status: Some(wire::ProjectStatus::Green),
                created_date: Some(now),
                ..Default::default()
            });
        }
        let id = row.id.clone();
        self.touch(Entity::Folder, &id);
        self.touch(Entity::Folder, parent);
        self.world.add_folder(row);
        Ok(id)
    }

    pub fn rename_folder(&mut self, id: &Id, title: &str) -> Outcome {
        self.check_folder(id, false)?;
        self.edit_folder(id, true, |row| row.title = title.into());
        if let Some(space) = self.world.spaces.get_mut(id) {
            space.title = Some(title.into());
        }
        Ok(())
    }

    pub fn move_folder(&mut self, id: &Id, to: &Id) -> Outcome {
        self.check_folder(id, false)?;
        self.check_folder(to, true)?;
        if self.folders_below(id).contains(to) {
            return Err(invalid("A folder cannot be in itself"));
        }
        self.set_parents(id, vec![to.clone()]);
        self.edit_folder(id, true, |_| {});
        if self.quirks.folder_move_bumps_tasks {
            let folders = self.folders_below(id);
            let inside = |row: &&TaskRow| row.parents.iter().any(|id| folders.contains(id));
            let tasks: Vec<Id> =
                self.world.tasks.iter().filter(inside).map(|row| row.id.clone()).collect();
            for task in &tasks {
                self.edit(task, true, |_| {});
            }
        }
        Ok(())
    }

    /// The folder and everything below it.
    fn folders_below(&self, id: &Id) -> Vec<Id> {
        let mut found = vec![id.clone()];
        let mut next = 0;
        while let Some(row) = found.get(next).map(|id| self.world.folders.get(id)) {
            next += 1;
            for child in row.into_iter().flat_map(|row| &row.children) {
                add(&mut found, child);
            }
        }
        found
    }

    fn set_parents(&mut self, id: &Id, parents: Vec<Id>) {
        let old = self.world.folders.get(id).map(|row| row.parents.clone()).unwrap_or_default();
        for parent in old.iter().filter(|id| !parents.contains(id)) {
            self.edit_folder(parent, false, |row| row.children.retain(|child| child != id));
        }
        for parent in parents.iter().filter(|id| !old.contains(id)) {
            self.edit_folder(parent, false, |row| add(&mut row.children, id));
        }
        self.edit_folder(id, false, |row| row.parents = parents);
    }

    /// Moves a folder to the recycle bin with everything in it that has no other parent.
    pub fn delete_folder(&mut self, top: &Id) -> Outcome {
        self.check_folder(top, false)?;
        let mut folders = vec![top.clone()];
        let mut next = 0;
        while let Some(id) = folders.get(next).cloned() {
            next += 1;
            let children = self.world.folders.get(&id).map(|row| row.children.clone());
            for child in children.unwrap_or_default() {
                let row = self.world.folders.get(&child);
                if row.is_some_and(|row| row.parents.iter().all(|id| folders.contains(id))) {
                    add(&mut folders, &child);
                }
            }
        }
        let inside: HashSet<&Id> = folders.iter().collect();
        let mut going: Vec<Id> = Vec::new();
        let mut set: HashSet<Id> = HashSet::new();
        loop {
            // Another round, because a parent task can come after its subtask.
            let before = going.len();
            for row in self.world.tasks.iter().filter(|row| row.bin.is_none()) {
                // The root folder is no home for a subtask, even if it is listed there.
                let is_home = |id: &Id| {
                    !inside.contains(id) && (row.supers.is_empty() || *id != self.world.root)
                };
                let has_home = row.parents.iter().any(is_home)
                    || row.supers.iter().any(|id| !set.contains(id));
                if !has_home && set.insert(row.id.clone()) {
                    going.push(row.id.clone());
                }
            }
            if going.len() == before {
                break;
            }
        }
        let staying: Vec<Id> = self
            .world
            .tasks
            .iter()
            .filter(|row| row.bin.is_none() && !set.contains(&row.id))
            .filter(|row| row.parents.iter().any(|id| inside.contains(id)))
            .map(|row| row.id.clone())
            .collect();
        for id in &staying {
            self.edit(id, false, |row| row.parents.retain(|id| !inside.contains(id)));
        }
        self.bin_these(&going, |_| false);
        for id in &folders {
            let children = self.world.folders.get(id).map(|row| row.children.clone());
            for child in children.unwrap_or_default() {
                if !inside.contains(&child) {
                    let row = self.world.folders.get(&child);
                    let parents = row.map(|row| row.parents.clone()).unwrap_or_default();
                    self.set_parents(&child, parents.into_iter().filter(|p| p != id).collect());
                }
            }
            let bump = id == top || self.quirks.delete_bumps_descendants;
            self.edit_folder(id, bump, |row| {
                row.scope = ItemScope::RbFolder;
                row.old_parents.clone_from(&row.parents);
            });
        }
        self.set_parents(top, vec![self.world.bin.clone()]);
        Ok(())
    }

    /// Brings back a folder that was deleted itself, not with its parent, and what went with it.
    pub fn restore_folder(&mut self, top: &Id) -> Outcome {
        self.check(Kind::Folder, top)?;
        let bin = self.world.bin.clone();
        let row = self.world.folders.get(top);
        let Some(row) = row.filter(|row| row.parents.contains(&bin)) else {
            return Err(invalid("The folder is not in the Recycle Bin"));
        };
        let mut parents = row.old_parents.clone();
        parents.retain(|id| self.is_live_folder(id));
        if parents.is_empty() {
            parents.push(self.world.root.clone());
        }
        self.set_parents(top, parents);
        let folders = self.folders_below(top);
        for id in &folders {
            let bump = id == top || self.quirks.delete_bumps_descendants;
            self.edit_folder(id, bump, |row| {
                row.scope = ItemScope::WsFolder;
                row.old_parents.clear();
            });
        }
        let inside =
            |row: &&TaskRow| row.bin.is_some() && row.parents.iter().any(|id| folders.contains(id));
        let tasks: Vec<Id> =
            self.world.tasks.iter().filter(inside).map(|row| row.id.clone()).collect();
        let mut links = Vec::new();
        for id in &tasks {
            let old = self.world.tasks.get(id).and_then(|row| row.bin.clone());
            links.extend(old.into_iter().flat_map(|old| old.dependencies));
            self.bring_back(id);
        }
        for id in &tasks {
            self.bring_back_subtasks(id);
        }
        self.bring_back_links(&links);
        Ok(())
    }

    /// Removes a task and its own subtasks for good, as when the recycle bin is emptied.
    pub fn erase_task(&mut self, id: &Id) -> Outcome {
        self.check(Kind::Task, id)?;
        if self.is_live_task(id) {
            self.bin_tasks(id);
        }
        let mut going = vec![id.clone()];
        going.extend(subtasks_of(self.world, id));
        for id in &going {
            self.touch(Entity::Task, id);
            let supers = self.world.tasks.get(id).map(|row| row.supers.clone());
            for above in supers.unwrap_or_default() {
                self.edit(&above, false, |row| row.subs.retain(|sub| sub != id));
            }
            self.world.tasks.remove(id);
            let belongs = |task: &Option<Id>| task.as_ref() == Some(id);
            let comments = self.world.comments.iter().filter(|row| belongs(&row.task_id));
            let comments: Vec<Id> = comments.map(|row| row.id.clone()).collect();
            let files = self.world.attachments.iter().filter(|row| belongs(&row.wire.task_id));
            let files: Vec<Id> = files.map(|row| row.wire.id.clone()).collect();
            let times = self.world.timelogs.iter().filter(|row| belongs(&row.task_id));
            let times: Vec<Id> = times.map(|row| row.id.clone()).collect();
            let approvals = self.world.approvals.iter().filter(|row| belongs(&row.task_id));
            let approvals: Vec<Id> = approvals.map(|row| row.id.clone()).collect();
            for id in comments {
                self.touch(Entity::Comment, &id);
                self.world.comments.remove(&id);
            }
            for id in files {
                self.touch(Entity::Attachment, &id);
                self.world.attachments.remove(&id);
            }
            for id in times {
                self.touch(Entity::Timelog, &id);
                self.world.timelogs.remove(&id);
            }
            for id in approvals {
                self.world.approvals.remove(&id);
            }
        }
        Ok(())
    }

    pub fn set_access(&mut self, folder: &Id, access: Option<Access>) -> Outcome {
        self.check_folder(folder, false)?;
        if let Some(row) = self.world.folders.get_mut(folder) {
            row.access = access;
        }
        self.world.restricted = self.world.folders.iter().any(|row| row.access.is_some());
        Ok(())
    }
}

/// Links.
impl Writer<'_> {
    fn create_dependency(&mut self, of: &Item, new: &NewDependency) -> Outcome<Reply> {
        let (OtherEnd::Predecessor(other) | OtherEnd::Successor(other)) = &new.other;
        let (Item::Task(this) | Item::Folder(this)) = of;
        self.check_item(of)?;
        let other_item = match of {
            Item::Task(_) => Item::Task(other.clone()),
            Item::Folder(_) => Item::Folder(other.clone()),
        };
        self.check_item(&other_item)?;
        if let (Item::Task(this), Item::Task(other)) = (of, &other_item) {
            self.check_live(this)?;
            self.check_live(other)?;
        }
        let (first, second) = match &new.other {
            OtherEnd::Predecessor(_) => (other, this),
            OtherEnd::Successor(_) => (this, other),
        };
        self.check_link(first, second, Some(&new.relation_type))?;
        let id = self.world.new_id(Kind::Dependency).0;
        self.touch(Entity::Dependency, &id);
        for end in [first, second] {
            if self.world.tasks.contains(end) {
                // Creating a link does not change `updatedDate`, so the task delta cannot show it.
                self.touch(Entity::Task, end);
            }
        }
        self.world.add_dependency(wire::Dependency {
            id: id.clone(),
            predecessor_id: Some(first.clone()),
            successor_id: Some(second.clone()),
            relation_type: Some(new.relation_type.clone()),
            lag_time: Some(self.stored_lag(first, new.lag_time)),
        });
        if self.quirks.link_moves_successor {
            self.make_fit(&id);
        }
        Ok(Reply::Dependencies(self.world.dependencies.get(&id).cloned().into_iter().collect()))
    }

    /// Projects keep whole days, rounded away from zero.
    fn stored_lag(&self, end: &Id, lag: i64) -> i64 {
        if self.world.tasks.contains(end) {
            return lag;
        }
        let days = lag.unsigned_abs().div_ceil(480);
        lag.signum() * i64::try_from(days).unwrap_or_default() * 480
    }

    /// Whether two tasks or two projects can be linked. Without a relation, as when an old link
    /// comes back, the dates are not looked at.
    fn check_link(&self, first: &Id, second: &Id, relation: Option<&RelationType>) -> Outcome {
        let refused = |text: &str| Err(refuse(400, ErrorCode::InvalidRequest, text));
        if first == second {
            return refused("An item cannot depend on itself");
        }
        let is_project =
            |id: &Id| self.world.folders.get(id).is_some_and(|row| row.project.is_some());
        let is_task = |id: &Id| self.world.tasks.contains(id);
        if !(is_task(first) && is_task(second) || is_project(first) && is_project(second)) {
            return refused("Both ends must be tasks, or both projects");
        }
        let joins = |link: &wire::Dependency| {
            let ends = (link.predecessor_id.as_ref(), link.successor_id.as_ref());
            ends == (Some(first), Some(second)) || ends == (Some(second), Some(first))
        };
        if self.world.dependencies.iter().any(joins) {
            return refused("The dependency already exists");
        }
        if self.leads_to(second, first) {
            return refused("The dependency would close a circle");
        }
        match relation {
            Some(relation) => self.check_relation(first, second, relation),
            None => Ok(()),
        }
    }

    fn check_relation(&self, first: &Id, second: &Id, relation: &RelationType) -> Outcome {
        let kind = |id: &Id| self.world.tasks.get(id).and_then(|row| row.dates.kind.clone());
        let is_planned = |id: &Id| kind(id) == Some(DatesType::Planned);
        let is_scheduled = |id: &Id| is_planned(id) || kind(id) == Some(DatesType::Milestone);
        let fits = match relation {
            RelationType::Unknown(_) => return Err(invalid("The relation type is unknown")),
            _ if !self.world.tasks.contains(first) => true,
            RelationType::FinishToStart => is_scheduled(first) && is_planned(second),
            RelationType::StartToStart => is_planned(first) && is_planned(second),
            RelationType::FinishToFinish => is_scheduled(first) && is_scheduled(second),
            RelationType::StartToFinish => is_planned(first) && is_scheduled(second),
        };
        if fits {
            Ok(())
        } else {
            Err(refuse(400, ErrorCode::InvalidRequest, "The tasks' dates do not fit the relation"))
        }
    }

    /// Whether `to` waits, directly or not, for `from`.
    fn leads_to(&self, from: &Id, to: &Id) -> bool {
        let mut seen = HashSet::from([from.clone()]);
        let mut open = vec![from.clone()];
        while let Some(id) = open.pop() {
            if id == *to {
                return true;
            }
            let after: Vec<Id> = if self.world.tasks.contains(&id) {
                self.links_after(&id).into_iter().map(|(_, id)| id).collect()
            } else {
                let links = self.world.dependencies.iter();
                links
                    .filter(|link| link.predecessor_id.as_ref() == Some(&id))
                    .filter_map(|link| link.successor_id.clone())
                    .collect()
            };
            open.extend(after.into_iter().filter(|id| seen.insert(id.clone())));
        }
        false
    }

    /// The link, if the actor may change both ends.
    fn writable_link(&self, id: &Id) -> Outcome<wire::Dependency> {
        self.check(Kind::Dependency, id)?;
        let link = self.world.dependencies.get(id).cloned();
        let link = link.ok_or_else(|| gone(Kind::Dependency, self.quirks))?;
        for end in [&link.predecessor_id, &link.successor_id].into_iter().flatten() {
            let is_task = self.world.tasks.contains(end);
            let end = end.clone();
            self.check_item(&if is_task { Item::Task(end) } else { Item::Folder(end) })?;
        }
        Ok(link)
    }

    fn update_dependency(&mut self, id: &Id, change: &DependencyChange) -> Outcome<Reply> {
        let link = self.writable_link(id)?;
        let (Some(first), Some(second)) = (&link.predecessor_id, &link.successor_id) else {
            return Err(gone(Kind::Dependency, self.quirks));
        };
        self.check_relation(first, second, &change.relation_type)?;
        let lag = change.lag_time.map(|lag| self.stored_lag(first, lag));
        self.touch(Entity::Dependency, id);
        if let Some(link) = self.world.dependencies.get_mut(id) {
            link.relation_type = Some(change.relation_type.clone());
            link.lag_time = lag.or(link.lag_time);
        }
        if self.quirks.link_moves_successor {
            self.make_fit(id);
        }
        Ok(Reply::Dependencies(self.world.dependencies.get(id).cloned().into_iter().collect()))
    }

    fn delete_dependency(&mut self, id: &Id) -> Outcome<Reply> {
        let link = self.writable_link(id)?;
        self.cut(id);
        if self.quirks.unlink_bumps_tasks {
            for end in [&link.predecessor_id, &link.successor_id].into_iter().flatten() {
                self.edit(end, true, |_| {});
            }
        }
        Ok(Reply::Deleted)
    }
}

/// Comments, files and time entries.
impl Writer<'_> {
    fn bump_item(&mut self, task: Option<&Id>, folder: Option<&Id>) {
        if let Some(id) = task {
            self.edit(id, true, |_| {});
        }
        if let Some(id) = folder {
            self.edit_folder(id, true, |_| {});
        }
    }

    fn stored_text(&self, comment: &CommentText) -> Outcome<String> {
        if comment.text.trim().is_empty() {
            return Err(refuse(400, ErrorCode::ParameterRequired, "Parameter 'text' is required"));
        }
        let is_plain = comment.plain_text == Some(true);
        Ok(if is_plain { text::escaped(&comment.text) } else { comment.text.clone() })
    }

    fn comment_reply(&self, id: &Id) -> Reply {
        let mut comment = self.world.comments.get(id).cloned();
        if let Some(comment) = &mut comment {
            comment.kind = None;
        }
        Reply::Comments(comment.into_iter().collect())
    }

    fn create_comment(&mut self, on: &CommentTarget, comment: &CommentText) -> Outcome<Reply> {
        let (item, root) = match on {
            CommentTarget::Task(id) => (Item::Task(id.clone()), None),
            CommentTarget::Folder(id) => (Item::Folder(id.clone()), None),
            CommentTarget::Comment(id) => {
                self.check(Kind::Comment, id)?;
                let row = self.world.comments.get(id);
                let row = row.ok_or_else(|| gone(Kind::Comment, self.quirks))?;
                let task = row.task_id.clone().map(Item::Task);
                let item = task.or(row.folder_id.clone().map(Item::Folder));
                let item = item.ok_or_else(|| gone(Kind::Comment, self.quirks))?;
                // A reply to a reply belongs to the same thread.
                (item, Some(row.root_comment_id.clone().unwrap_or_else(|| id.clone())))
            }
        };
        self.check_item(&item)?;
        let text = self.stored_text(comment)?;
        let (task_id, folder_id) = match item {
            Item::Task(id) => (Some(id), None),
            Item::Folder(id) => (None, Some(id)),
        };
        let id = self.world.new_id(Kind::Comment).0;
        self.touch(Entity::Comment, &id);
        self.world.comments.insert(wire::Comment {
            id: id.clone(),
            author_id: Some(self.actor.clone()),
            text: Some(text),
            created_date: Some(self.now),
            updated_date: Some(self.now),
            task_id: task_id.clone(),
            folder_id: folder_id.clone(),
            root_comment_id: root,
            kind: Some(wire::CommentType::Regular),
            ..Default::default()
        });
        if self.quirks.comment_bumps_item {
            self.bump_item(task_id.as_ref(), folder_id.as_ref());
        }
        Ok(self.comment_reply(&id))
    }

    fn writable_comment(&self, id: &Id) -> Outcome<&wire::Comment> {
        self.check(Kind::Comment, id)?;
        let row = self.world.comments.get(id).ok_or_else(|| gone(Kind::Comment, self.quirks))?;
        let item = row.task_id.clone().map(Item::Task).or(row.folder_id.clone().map(Item::Folder));
        item.map_or(Ok(()), |item| self.check_item(&item))?;
        if row.author_id.as_ref() != Some(&self.actor) {
            return Err(not_allowed("Only the author can change a comment"));
        }
        Ok(row)
    }

    fn update_comment(&mut self, id: &Id, comment: &CommentText) -> Outcome<Reply> {
        let row = self.writable_comment(id)?;
        let written = row.created_date.unwrap_or(self.now).as_second();
        if self.now.as_second() - written > 5 * 60 {
            return Err(not_allowed("A comment can be changed only for 5 minutes"));
        }
        let text = self.stored_text(comment)?;
        self.touch(Entity::Comment, id);
        if let Some(row) = self.world.comments.get_mut(id) {
            // The dates stay as they are, so nobody can notice the edit without reading the text.
            row.text = Some(text);
        }
        Ok(self.comment_reply(id))
    }

    /// Replies go with the comment.
    fn delete_comment(&mut self, id: &Id) -> Outcome<Reply> {
        self.writable_comment(id)?;
        let replies = self.world.comments.iter();
        let replies = replies.filter(|row| row.root_comment_id.as_ref() == Some(id));
        let mut going: Vec<Id> = replies.map(|row| row.id.clone()).collect();
        going.push(id.clone());
        for id in &going {
            self.touch(Entity::Comment, id);
            self.world.comments.remove(id);
        }
        Ok(Reply::Deleted)
    }

    fn create_attachment(
        &mut self,
        to: &UploadTarget,
        name: &str,
        bytes: Vec<u8>,
    ) -> Outcome<Reply> {
        let old = match to {
            UploadTarget::Attachment(id) => {
                self.check(Kind::Attachment, id)?;
                self.world.attachments.get(id).map(|row| row.wire.clone())
            }
            _ => None,
        };
        let (task_id, folder_id) = match to {
            UploadTarget::Task(id) => (Some(id.clone()), None),
            UploadTarget::Folder(id) => (None, Some(id.clone())),
            UploadTarget::Attachment(_) => {
                old.clone().map(|old| (old.task_id, old.folder_id)).unwrap_or_default()
            }
        };
        let item = task_id.clone().map(Item::Task).or(folder_id.clone().map(Item::Folder));
        item.map_or(Ok(()), |item| self.check_item(&item))?;
        if name.trim().is_empty() {
            return Err(refuse(400, ErrorCode::ParameterRequired, "The file has no name"));
        }
        let (actor, now) = (self.actor.clone(), self.now);
        let mut file = self.world.new_attachment(name, &actor, &bytes, now);
        (file.task_id, file.folder_id) = (task_id.clone(), folder_id.clone());
        let id = file.id.clone();
        if let Some(origin) = old.and_then(|old| old.origin_version_id) {
            let versions = self.versions(&origin);
            let newest = versions.iter().filter_map(|id| self.world.attachments.get(id));
            file.version = newest.filter_map(|row| row.wire.version).max().map(|last| last + 1);
            file.origin_version_id = Some(origin);
            for version in versions {
                self.touch(Entity::Attachment, &version);
                if let Some(row) = self.world.attachments.get_mut(&version) {
                    row.wire.current_attachment_id = Some(id.clone());
                }
            }
        } else {
            self.count_file(&task_id, &folder_id, 1);
        }
        self.touch(Entity::Attachment, &id);
        self.world.attachments.insert(AttachmentRow { wire: file.clone(), bytes });
        if self.quirks.attachment_bumps_item {
            self.bump_item(task_id.as_ref(), folder_id.as_ref());
        }
        Ok(Reply::Attachments(vec![file]))
    }

    /// All versions of one file, oldest first.
    fn versions(&self, origin: &Id) -> Vec<Id> {
        let rows = self.world.attachments.iter();
        rows.filter(|row| row.wire.origin_version_id.as_ref() == Some(origin))
            .map(|row| row.wire.id.clone())
            .collect()
    }

    fn count_file(&mut self, task: &Option<Id>, folder: &Option<Id>, by: i32) {
        let count = |count: &mut u32| *count = count.saturating_add_signed(by);
        if let Some(id) = task {
            self.edit(id, false, |row| count(&mut row.attachments));
        }
        if let Some(id) = folder {
            self.edit_folder(id, false, |row| count(&mut row.attachments));
        }
    }

    /// Deletes one version. If it was the newest, the one before takes its place.
    fn delete_attachment(&mut self, id: &Id) -> Outcome<Reply> {
        self.check(Kind::Attachment, id)?;
        let row = self.world.attachments.get(id).map(|row| row.wire.clone());
        let row = row.ok_or_else(|| gone(Kind::Attachment, self.quirks))?;
        let item = row.task_id.clone().map(Item::Task).or(row.folder_id.clone().map(Item::Folder));
        item.map_or(Ok(()), |item| self.check_item(&item))?;
        self.touch(Entity::Attachment, id);
        self.world.attachments.remove(id);
        let left = row.origin_version_id.map(|origin| self.versions(&origin)).unwrap_or_default();
        match left.last() {
            Some(newest) if row.current_attachment_id.is_none() => {
                for version in &left {
                    self.touch(Entity::Attachment, version);
                    if let Some(row) = self.world.attachments.get_mut(version) {
                        row.wire.current_attachment_id =
                            (version != newest).then(|| newest.clone());
                    }
                }
            }
            Some(_) => {}
            None => self.count_file(&row.task_id, &row.folder_id, -1),
        }
        if self.quirks.attachment_bumps_item {
            self.bump_item(row.task_id.as_ref(), row.folder_id.as_ref());
        }
        Ok(Reply::Deleted)
    }

    fn check_time(
        &self,
        hours: Option<f64>,
        comment: Option<&str>,
        category: Option<&Id>,
    ) -> Outcome {
        if hours.is_some_and(|hours| !(0.0..=24.0).contains(&hours)) {
            return Err(invalid("The hours must be between 0 and 24"));
        }
        if comment == Some("") && !self.quirks.empty_time_comment_allowed {
            return Err(refuse(400, ErrorCode::ParameterRequired, "The comment is empty"));
        }
        category.map_or(Ok(()), |id| self.check(Kind::TimelogCategory, id))
    }

    fn timelog_reply(&self, id: &Id) -> Reply {
        let mut entry = self.world.timelogs.get(id).cloned();
        if let Some(entry) = &mut entry {
            (entry.approval_status, entry.lock_status) = (None, None);
            (entry.export_status, entry.billing_type) = (None, None);
        }
        Reply::Timelogs(Page::whole(entry.into_iter().collect()))
    }

    fn create_timelog(&mut self, task: &Id, new: &NewTimelog) -> Outcome<Reply> {
        self.writable_task(task, false)?;
        self.check_time(Some(new.hours), Some(&new.comment), new.category_id.as_ref())?;
        let id = self.world.new_id(Kind::Timelog).0;
        self.touch(Entity::Timelog, &id);
        let is_plain = new.plain_text == Some(true);
        self.world.timelogs.insert(wire::Timelog {
            id: id.clone(),
            task_id: Some(task.clone()),
            user_id: Some(self.actor.clone()),
            category_id: new.category_id.clone(),
            hours: Some(new.hours),
            tracked_date: Some(new.tracked_date),
            comment: Some(if is_plain { text::escaped(&new.comment) } else { new.comment.clone() }),
            created_date: Some(self.now),
            updated_date: Some(self.now),
            billing_type: Some(wire::BillingType::NonBillable),
            approval_status: Some(wire::TimelogApprovalStatus::NotSubmitted),
            lock_status: Some(wire::LockStatus::Unlocked),
            export_status: Some(wire::ExportStatus::NotExported),
            finance: None,
        });
        Ok(self.timelog_reply(&id))
    }

    fn check_own_time(&self, id: &Id) -> Outcome {
        self.check(Kind::Timelog, id)?;
        let row = self.world.timelogs.get(id).ok_or_else(|| gone(Kind::Timelog, self.quirks))?;
        if row.lock_status == Some(wire::LockStatus::Locked) {
            return Err(not_allowed("The time entry is locked"));
        }
        if row.user_id.as_ref() != Some(&self.actor) {
            return Err(not_allowed("The time entry belongs to someone else"));
        }
        Ok(())
    }

    fn update_timelog(&mut self, id: &Id, change: &TimelogChange) -> Outcome<Reply> {
        self.check_own_time(id)?;
        self.check_time(change.hours, change.comment.as_deref(), change.category_id.as_ref())?;
        self.touch(Entity::Timelog, id);
        let now = self.now;
        if let Some(row) = self.world.timelogs.get_mut(id) {
            let is_plain = change.plain_text == Some(true);
            let comment = change.comment.as_deref();
            row.comment = comment
                .map(|text| if is_plain { text::escaped(text) } else { text.to_owned() })
                .or(row.comment.take());
            row.hours = change.hours.or(row.hours);
            row.tracked_date = change.tracked_date.or(row.tracked_date);
            row.category_id = change.category_id.clone().or(row.category_id.take());
            row.updated_date = Some(now);
        }
        Ok(self.timelog_reply(id))
    }

    fn delete_timelog(&mut self, id: &Id) -> Outcome<Reply> {
        self.check_own_time(id)?;
        self.touch(Entity::Timelog, id);
        self.world.timelogs.remove(id);
        Ok(Reply::Deleted)
    }
}
