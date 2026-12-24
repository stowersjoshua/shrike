//! Turns what an agent wants to do with tasks into edits.

use jiff::civil::Date;
use model::calendar::DAY_END;
use model::dates_input::read_duration;
use model::fields_input::{parse_clock_time, parse_number};
use model::{
    ContactId, Edit, Field, FieldKind, FieldOption, FieldValue, Importance, MINUTES_PER_DAY,
    NewTask, Schedule, Side, StatusId, TaskId, WorkCalendar, WorkflowId, limits,
};
use serde_json::{Value, json};

use super::Said;
use super::args::{Args, Named, find};
use super::draft::Draft;
use super::query::{day, read_day, read_people};
use super::show::{IMPORTANCE, hidden, read_field, read_folder, read_word};
use super::sight::Sight;
use super::text::{append, is_same, read_text};
use crate::book;

/// Tasks in one call. More could not be looked at by the user who is asked.
pub(super) const MOST: usize = 100;

pub(super) async fn create(draft: &mut Draft<'_>, mut args: Args) -> Said<()> {
    let tasks = args.needed_objects("tasks", MOST)?;
    args.done()?;
    let mut all = Vec::new();
    for (nth, task) in tasks.into_iter().enumerate() {
        all.push((nth, create_one(draft, task).await?));
    }
    // Each one goes to the top, or right below another task. So the last one has to come first,
    // for all of them to stand in the order in which they were given.
    let is_above = |new: &NewTask| matches!(new.place, Some((_, Side::Above)));
    let (above, mut others): (Vec<_>, Vec<_>) = all.into_iter().partition(|(_, t)| is_above(t));
    others.reverse();
    for (nth, new) in others.into_iter().chain(above) {
        draft.known.order.push(nth);
        draft.push(Edit::CreateTask(new))?;
    }
    Ok(())
}

async fn create_one(draft: &mut Draft<'_>, mut args: Args) -> Said<NewTask> {
    let sight = draft.sight;
    let title = args.needed_text("title")?.trim().to_owned();
    let folder = args.take("folder").map(|folder| read_folder(sight, &folder)).transpose()?;
    let parent = args.id("parent")?.map(TaskId);
    if let Some(parent) = parent {
        draft.load(&[parent]).await?;
    }
    let workflow = match (folder, parent) {
        (Some(folder), _) => sight.catalog.workflow_of(folder),
        (None, Some(parent)) => workflow_of(sight, draft.task(parent)?.status),
        (None, None) => return Err(format!("“{title}” needs a folder or a parent.")),
    };
    let status = args.take("status").map(|status| read_status(sight, workflow, &status));
    let schedule = read_schedule(sight, &mut args, Schedule::UNSCHEDULED)?;
    let assignees = read_people(sight, &args.list("assignees")?)?;
    assignees.iter().try_for_each(|id| can_assign(sight, *id))?;
    let importance = read_importance(&mut args)?.unwrap_or(Importance::Normal);
    let description = args.text("description")?.unwrap_or_default();
    let description = read_text(&sight.catalog, &description, "")?;
    let place = read_place(draft, &mut args).await?;
    args.done()?;
    Ok(NewTask {
        title,
        folder,
        parent,
        status: status.transpose()?,
        schedule,
        assignees,
        importance,
        description,
        place,
    })
}

pub(super) async fn update(draft: &mut Draft<'_>, mut args: Args) -> Said<()> {
    let mut tasks = args.needed_objects("tasks", MOST)?;
    args.done()?;
    let mut ids = Vec::new();
    for task in &mut tasks {
        ids.push(TaskId(task.needed_id("id")?));
    }
    draft.load(&ids).await?;
    for (id, task) in ids.into_iter().zip(tasks) {
        update_one(draft, id, task).await.map_err(|why| format!("Task {}: {why}", id.0))?;
    }
    Ok(())
}

async fn update_one(draft: &mut Draft<'_>, id: TaskId, mut args: Args) -> Said<()> {
    let sight = draft.sight;
    if let Some(title) = args.text("title")? {
        draft.push(Edit::SetTitle(id, title.trim().to_owned()))?;
    }
    if let Some(status) = args.take("status") {
        let now = draft.task(id)?.status;
        let status = read_status(sight, workflow_of(sight, now), &status)?;
        draft.push(Edit::SetStatus(id, status))?;
    }
    let before = draft.task(id)?.schedule;
    let after = read_schedule(sight, &mut args, before)?;
    if after != before {
        draft.push(Edit::SetSchedule(id, after))?;
    }
    if let Some(importance) = read_importance(&mut args)? {
        draft.push(Edit::SetImportance(id, importance))?;
    }
    for person in read_people(sight, &args.list("assign")?)? {
        can_assign(sight, person)?;
        draft.push(Edit::AddAssignee(id, person))?;
    }
    for person in read_people(sight, &args.list("unassign")?)? {
        draft.push(Edit::RemoveAssignee(id, person))?;
    }
    if let Some(mut fields) = args.object("fields")? {
        for (name, value) in fields.rest() {
            let edit = read_field_edit(draft, id, &name, &value)?;
            draft.push(edit)?;
        }
    }
    places(draft, id, &mut args).await?;
    description(draft, id, &mut args).await?;
    args.done()
}

async fn places(draft: &mut Draft<'_>, id: TaskId, args: &mut Args) -> Said<()> {
    let sight = draft.sight;
    for folder in args.list("add_to_folders")? {
        draft.push(Edit::AddFolder(id, read_folder(sight, &folder)?))?;
    }
    for parent in args.ids("add_parents")? {
        draft.load(&[TaskId(parent)]).await?;
        draft.push(Edit::AddParent(id, TaskId(parent)))?;
    }
    for folder in args.list("remove_from_folders")? {
        draft.push(Edit::RemoveFolder(id, read_folder(sight, &folder)?))?;
    }
    for parent in args.ids("remove_parents")? {
        draft.load(&[TaskId(parent)]).await?;
        draft.push(Edit::RemoveParent(id, TaskId(parent)))?;
    }
    let had_place = |task: &model::Task| !task.folders.is_empty() || !task.parents.is_empty();
    let before = draft.known.tasks.get(&id).is_some_and(had_place);
    if before && !had_place(draft.task(id)?) {
        return Err("A task needs a folder or a parent. Add the new one as well.".to_owned());
    }
    if let Some((anchor, side)) = read_place(draft, args).await? {
        draft.push(Edit::MoveNextTo { task: id, anchor, side })?;
    }
    Ok(())
}

async fn description(draft: &mut Draft<'_>, id: TaskId, args: &mut Args) -> Said<()> {
    let new = args.text("description")?;
    let more = args.text("append_to_description")?;
    let version = args.text("description_version")?;
    if new.is_none() && more.is_none() {
        return Ok(());
    }
    let sight = draft.sight;
    if !sight.access().descriptions {
        return Err(hidden("descriptions"));
    }
    if sight.backend().sync_status().last_success.is_none() {
        // An empty one may only be one that is not here yet. That can also be so for a while
        // after this. Then the sync finds the other one before it sends, and asks the user.
        return Err("Shrike does not have all descriptions yet. Wait until its first \
                    synchronization is over."
            .to_owned());
    }
    let before = draft.description(id).await?;
    let mut text = before.clone();
    if let Some(new) = new {
        // Whoever has not read it would delete what is there without knowing.
        if !before.is_empty() && version.as_deref() != Some(&book::version(&before)) {
            return Err("Its description was changed, or you have not read it. Read it with \
                        get_tasks in the format html, put your changes into that text, and give \
                        the description_version that you read."
                .to_owned());
        }
        text = read_text(&sight.catalog, &new, &before)?;
    }
    if let Some(more) = more {
        text = append(&text, &read_text(&sight.catalog, &more, "")?);
    }
    if is_same(&text, &before) {
        return Ok(());
    }
    draft.push(Edit::SetDescription(id, text))
}

fn workflow_of(sight: &Sight, status: StatusId) -> Option<WorkflowId> {
    sight.catalog.statuses.get(&status).map(|status| status.workflow)
}

fn read_status(sight: &Sight, workflow: Option<WorkflowId>, value: &Value) -> Said<StatusId> {
    let workflow = workflow.and_then(|id| sight.catalog.workflows.get(&id));
    let Some(workflow) = workflow else {
        return Err("Shrike does not know which statuses it can have.".to_owned());
    };
    let statuses = || workflow.statuses.iter().filter_map(|id| sight.catalog.statuses.get(id));
    let offered: Vec<Named<'_>> = statuses()
        .filter(|status| !status.hidden)
        .map(|status| Named { id: status.id.0, name: &status.name })
        .collect();
    find("status", value, &offered).map(StatusId).map_err(|_| {
        let names: Vec<&str> = offered.iter().map(|status| status.name).collect();
        format!("The status cannot be {value}. Here it can be {}.", names.join(", "))
    })
}

fn can_assign(sight: &Sight, id: ContactId) -> Said<()> {
    match sight.catalog.contacts.get(&id) {
        Some(person) if person.active => Ok(()),
        Some(person) => Err(format!("{} has left and cannot be assigned.", person.name)),
        None => Err("This person does not exist.".to_owned()),
    }
}

fn read_importance(args: &mut Args) -> Said<Option<Importance>> {
    let text = args.text("importance")?;
    text.map(|text| read_word("importance", &text, &IMPORTANCE)).transpose()
}

async fn read_place(draft: &mut Draft<'_>, args: &mut Args) -> Said<Option<(TaskId, Side)>> {
    let Some(mut place) = args.object("place")? else { return Ok(None) };
    let (above, below) = (place.id("above")?, place.id("below")?);
    place.done()?;
    let (anchor, side) = match (above, below) {
        (Some(anchor), None) => (TaskId(anchor), Side::Above),
        (None, Some(anchor)) => (TaskId(anchor), Side::Below),
        _ => return Err("place needs above or below, with the id of another task.".to_owned()),
    };
    draft.load(&[anchor]).await?;
    Ok(Some((anchor, side)))
}

/// The dates after what was asked for. The calendar decides about days off, as in the views.
fn read_schedule(sight: &Sight, args: &mut Args, before: Schedule) -> Said<Schedule> {
    let calendar = &sight.catalog.calendar;
    let no_dates = args.flag("unschedule")?.unwrap_or(false);
    let milestone = read_day(sight, args, "milestone")?;
    let start = read_day(sight, args, "start")?;
    let due = read_day(sight, args, "due")?;
    let weekends = args.flag("work_on_weekends")?;
    let duration = args.text("duration")?;
    let duration = duration
        .map(|text| read_duration(&text).map_err(|error| format!("duration “{text}”: {error}")));
    let duration = duration.transpose()?;
    let others = start.is_some() || due.is_some() || weekends.is_some() || duration.is_some();
    if (no_dates || milestone.is_some()) && (others || no_dates && milestone.is_some()) {
        return Err("unschedule and milestone cannot be combined with other dates.".to_owned());
    }
    if start.is_some() && due.is_some() && duration.is_some() {
        return Err("Give two of start, due and duration, and the third follows.".to_owned());
    }
    let on = weekends.unwrap_or(matches!(before, Schedule::Planned { work_on_weekends: true, .. }));
    // First, because it decides which days the dates can be.
    let counted = calendar.set_work_on_weekends(before, on);
    let mut after = match (start, due) {
        _ if no_dates => Schedule::Backlog { duration: before.duration() },
        (None, None) => match milestone {
            Some(day) if before.is_milestone() => calendar.move_to(before, day),
            Some(day) => Schedule::Milestone { due: day.to_datetime(DAY_END) },
            None => counted,
        },
        (Some(start), Some(due)) if start > due => {
            return Err("The start must not be after the due date.".to_owned());
        }
        (Some(start), Some(due)) => calendar.plan(start, due, on),
        (Some(start), None) => match counted {
            _ if duration.is_some() => calendar.plan(start, start, on),
            Schedule::Planned { .. } => calendar.set_start(counted, Some(start)),
            Schedule::Milestone { due } => calendar.plan(start, due.date().max(start), on),
            Schedule::Backlog { duration } => {
                let one_day = calendar.plan(start, start, on);
                let estimate = duration.filter(|minutes| *minutes > 0);
                estimate.map_or(one_day, |minutes| calendar.set_duration(one_day, minutes))
            }
        },
        (None, Some(due)) => match (duration, counted) {
            (Some(minutes), _) => return within_limits(ending(calendar, due, minutes, on), before),
            (None, Schedule::Backlog { duration }) => {
                ending(calendar, due, duration.unwrap_or_default(), on)
            }
            (None, _) => calendar.set_due(counted, Some(due)),
        },
    };
    if let Some(minutes) = duration {
        if after.is_milestone() {
            return Err("A milestone has no duration. Give it a start and a due date.".to_owned());
        }
        after = calendar.set_duration(after, minutes);
    }
    within_limits(after, before)
}

/// A task of this length that is due on a day. One without a length takes a day, as in the views.
fn ending(calendar: &WorkCalendar, due: Date, minutes: i64, on_weekends: bool) -> Schedule {
    let days = calendar.days(on_weekends);
    let due = days.on_or_after(due).to_datetime(DAY_END);
    let duration = if minutes > 0 { minutes } else { MINUTES_PER_DAY };
    let start = days.advance(due, -duration);
    Schedule::Planned { start, due, duration, work_on_weekends: on_weekends }
}

fn within_limits(after: Schedule, before: Schedule) -> Said<Schedule> {
    match limits::passed(&after) {
        // Nobody has to correct what was wrong already.
        Some(limit) if after != before => Err(format!("{limit}.")),
        _ => Ok(after),
    }
}

fn read_field_edit(draft: &Draft<'_>, id: TaskId, name: &str, value: &Value) -> Said<Edit> {
    let sight = draft.sight;
    let field = read_field(sight, &json!(name))?;
    let known = sight.field(field).ok_or_else(|| hidden("custom fields"))?;
    if known.read_only || known.kind == FieldKind::Other {
        return Err(format!("{name} can only be changed in Wrike."));
    }
    if let Some(FieldValue::Raw(_)) = draft.task(id)?.fields.get(&field) {
        return Err(format!("{name} has a value here that can only be changed in Wrike."));
    }
    let now = draft.task(id)?.fields.get(&field);
    let value = read_value(sight, known, now, value).map_err(|why| format!("{name}: {why}"))?;
    Ok(Edit::SetField(id, field, value))
}

/// `None` clears the field. `now` is what the task has there: it may stay, also if nobody could
/// choose it any more.
fn read_value(
    sight: &Sight,
    field: &Field,
    now: Option<&FieldValue>,
    value: &Value,
) -> Said<Option<FieldValue>> {
    if value.is_null() {
        return Ok(None);
    }
    let text = || value.as_str().ok_or_else(|| "This has to be text.".to_owned());
    Ok(Some(match &field.kind {
        FieldKind::Text => FieldValue::Text(text()?.to_owned()),
        FieldKind::Number { .. } | FieldKind::Percentage { .. } | FieldKind::Currency { .. } => {
            let text = match value {
                Value::Number(number) => number.to_string(),
                _ => text()?.to_owned(),
            };
            FieldValue::Number(parse_number(&text).map_err(|error| error.to_string())?)
        }
        FieldKind::Date => FieldValue::Date(day(sight, "the date", text()?)?),
        FieldKind::Duration => {
            let minutes = parse_clock_time(text()?).map_err(|error| error.to_string())?;
            if minutes < 0 {
                return Err("The time must not be negative.".to_owned());
            }
            FieldValue::Duration(minutes)
        }
        FieldKind::Checkbox => match value.as_bool() {
            Some(is_set) => FieldValue::Checkbox(is_set),
            None => return Err("This has to be true or false.".to_owned()),
        },
        FieldKind::Dropdown { options, allow_other } => {
            let text = text()?;
            match option(options, text) {
                Err(_) if *allow_other => FieldValue::Choice(text.to_owned()),
                other => FieldValue::Choice(other?),
            }
        }
        FieldKind::MultiSelect { options } => {
            let values = value.as_array().ok_or("This has to be a list of texts.")?;
            let mut chosen: Vec<String> = Vec::new();
            for value in values {
                let text = value.as_str().unwrap_or_default();
                let one = match now {
                    Some(FieldValue::Choices(now)) if now.iter().any(|one| one == text) => {
                        text.to_owned()
                    }
                    _ => option(options, text)?,
                };
                if !chosen.contains(&one) {
                    chosen.push(one);
                }
            }
            FieldValue::Choices(chosen)
        }
        FieldKind::Contacts => {
            let people = value.as_array().ok_or("This has to be a list of people.")?;
            let people = read_people(sight, people)?;
            let is_new = |id: &&ContactId| match now {
                Some(FieldValue::Contacts(now)) => !now.contains(id),
                _ => true,
            };
            people.iter().filter(is_new).try_for_each(|id| can_assign(sight, *id))?;
            FieldValue::Contacts(people)
        }
        FieldKind::Other => return Err("This can only be changed in Wrike.".to_owned()),
    }))
}

fn option(options: &[FieldOption], text: &str) -> Said<String> {
    let same = |option: &&FieldOption| option.value.to_lowercase() == text.trim().to_lowercase();
    let exact = options.iter().find(|option| option.value == text);
    let found = exact.or_else(|| options.iter().find(same));
    found.map(|option| option.value.clone()).ok_or_else(|| {
        let names: Vec<&str> = options.iter().map(|option| option.value.as_str()).collect();
        format!("“{text}” is no option. There are {}.", names.join(", "))
    })
}
