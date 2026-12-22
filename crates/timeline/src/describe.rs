//! Text for labels, drag tooltips and assistive technology.

use jiff::civil::Date;
use model::{Link, LinkKind, MINUTES_PER_DAY, Schedule, TaskId};

use crate::{Change, Plan, Preview, Role};

/// Dates in a short form, such as "Jan 14 → Jan 28". The year is added where it is not this year.
pub fn dates(schedule: &Schedule, today: Date) -> String {
    let short = |date: Date| {
        date.strftime(if date.year() == today.year() { "%b %-d" } else { "%b %-d, %Y" }).to_string()
    };
    match schedule.span() {
        None => "No dates".into(),
        Some((first, last)) if first == last => short(last),
        Some((first, last)) => format!("{} → {}", short(first), short(last)),
    }
}

/// Dates to be read aloud, such as "March 3 to 7".
fn spoken_dates(schedule: &Schedule, today: Date) -> String {
    let Some((first, last)) = schedule.span() else { return "no dates".into() };
    // The year comes once, at the end, and only if it is not this one.
    let this_year = first.year() == today.year() && last.year() == today.year();
    let day = |date: Date| date.strftime("%B %-d").to_string();
    let days = if first == last {
        day(last)
    } else if (first.year(), first.month()) == (last.year(), last.month()) {
        format!("{} to {}", day(first), last.day())
    } else if first.year() == last.year() {
        format!("{} to {}", day(first), day(last))
    } else {
        format!("{}, {} to {}", day(first), first.year(), day(last))
    };
    if this_year { days } else { format!("{days}, {}", last.year()) }
}

/// Working minutes as days, such as "11 days" or "0.5 days".
pub fn duration(minutes: i64) -> String {
    let hundredths = (minutes.max(0) * 100 + MINUTES_PER_DAY / 2) / MINUTES_PER_DAY;
    let number = format!("{}.{:02}", hundredths / 100, hundredths % 100);
    let number = number.trim_end_matches('0').trim_end_matches('.');
    format!("{number} {}", if hundredths == 100 { "day" } else { "days" })
}

fn count(number: usize, one: &str, many: &str) -> String {
    format!("{number} {}", if number == 1 { one } else { many })
}

/// The text beside a bar: who does it, or the title of a milestone. May be empty.
pub fn bar_label(plan: &Plan, task: TaskId) -> String {
    let Some(task) = plan.task(task) else { return String::new() };
    if task.schedule.is_milestone() {
        return task.title.clone();
    }
    let name = |id| plan.catalog().contacts.get(id).map(|c| c.name.as_str());
    let mut names = task.assignees.iter().filter_map(name);
    let Some(first) = names.next() else { return String::new() };
    let first = first.split_whitespace().next().unwrap_or(first);
    match names.count() {
        0 => first.into(),
        more => format!("{first} +{more}"),
    }
}

/// A bar for assistive technology, such as
/// "Design review, March 3 to 7, 5 days, In Review, waits for 1 task, 2 dependents".
pub fn describe_task(plan: &Plan, task: TaskId, today: Date) -> String {
    let Some(at) = plan.position(task) else { return String::new() };
    let task = plan.at(at);
    let mut parts = vec![task.title.clone()];
    if task.schedule.is_milestone() {
        parts.push("milestone".into());
    }
    parts.push(spoken_dates(&task.schedule, today));
    parts.extend(task.schedule.duration().map(duration));
    parts.extend(plan.catalog().statuses.get(&task.status).map(|s| s.name.clone()));
    let before = plan.graph.predecessors(at).count();
    if before > 0 {
        parts.push(format!("waits for {}", count(before, "task", "tasks")));
    }
    let after = plan.graph.successors(at).count();
    if after > 0 {
        parts.push(count(after, "dependent", "dependents"));
    }
    parts.join(", ")
}

/// A link in words, such as "“Survey” to “Report”, finish to start, 2 days later".
pub fn describe_link(plan: &Plan, link: &Link) -> String {
    let title = |id| plan.task(id).map_or("a task outside this view", |t| &t.title);
    let kind = match link.kind {
        LinkKind::FinishToStart => "finish to start",
        LinkKind::StartToStart => "start to start",
        LinkKind::FinishToFinish => "finish to finish",
        LinkKind::StartToFinish => "start to finish",
    };
    let lag = match link.lag {
        0 => String::new(),
        lag if lag > 0 => format!(", {} later", duration(lag)),
        lag => format!(", {} earlier", duration(-lag)),
    };
    format!("“{}” to “{}”, {kind}{lag}", title(link.predecessor), title(link.successor))
}

/// Lines to show beside the pointer during a drag. Dates of other tasks are marked as uncertain,
/// because Wrike decides them.
pub fn tooltip(plan: &Plan, preview: &Preview, today: Date) -> Vec<String> {
    if let Some(link) = preview.link {
        let title = |id| plan.task(id).map_or_else(String::new, |t| t.title.clone());
        return match (link.target, link.verdict) {
            (_, Some(Err(refusal))) => vec![refusal.message(plan)],
            (Some((other, _)), Some(Ok(kind))) => {
                let kind = match kind {
                    LinkKind::FinishToStart => "Starts after this finishes",
                    LinkKind::StartToStart => "Starts after this starts",
                    LinkKind::FinishToFinish => "Finishes after this finishes",
                    LinkKind::StartToFinish => "Finishes after this starts",
                };
                vec![title(other), kind.into()]
            }
            _ => vec!["Drop on a task to link it".into()],
        };
    }
    let Some(change) = preview.change_of(preview.task) else { return Vec::new() };
    let mut first = dates(&change.to, today);
    if let Some(minutes) = change.to.duration() {
        first = format!("{first} · {}", duration(minutes));
    }
    let mut lines = vec![first];
    lines.extend(shift_text(preview, change.from.span(), change.to.span()));
    lines.extend(others(preview, "moves too", "move too"));
    if preview.holds_start {
        lines.push("Later than its links need: Wrike will hold this start".into());
    }
    lines
}

fn shift_text(
    preview: &Preview,
    from: Option<(Date, Date)>,
    to: Option<(Date, Date)>,
) -> Option<String> {
    let (from, to) = (from?, to?);
    let (from, to) = match preview.change {
        Change::Due => (from.1, to.1),
        _ => (from.0, to.0),
    };
    let days = crate::day_number(to) - crate::day_number(from);
    let text = count(days.unsigned_abs() as usize, "calendar day", "calendar days");
    match days {
        0 => None,
        1.. => Some(format!("{text} later")),
        _ => Some(format!("{text} earlier")),
    }
}

fn others(preview: &Preview, one: &str, many: &str) -> Option<String> {
    let chain = preview.changes().iter().filter(|c| c.role == Role::Chain).count();
    match (chain, preview.may_move().len()) {
        (0, 0) => None,
        (0, may) => Some(format!("{} may move", count(may, "dependent", "dependents"))),
        (1, _) => Some(format!("1 linked task {one}")),
        (chain, _) => Some(format!("{chain} linked tasks {many}")),
    }
}

/// What to announce after a change, such as "Design review, March 3 to 7, 2 dependents may move".
pub fn announce(plan: &Plan, preview: &Preview, today: Date) -> String {
    let title = plan.task(preview.task).map_or("", |t| &t.title);
    if let Some(link) = preview.link {
        return match (link.target, link.verdict) {
            (_, Some(Err(refusal))) => refusal.message(plan),
            (Some((other, _)), Some(Ok(_))) => {
                let other = plan.task(other).map_or("", |t| &t.title);
                format!("Linked {title} to {other}")
            }
            _ => "No link created".into(),
        };
    }
    let Some(change) = preview.change_of(preview.task) else { return title.into() };
    let mut parts = vec![title.into(), spoken_dates(&change.to, today)];
    parts.extend(others(preview, "moved", "moved"));
    parts.join(", ")
}
