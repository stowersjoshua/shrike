//! Text for labels, drag tooltips and assistive technology.

use jiff::civil::Date;
use model::{Link, LinkKind, MINUTES_PER_DAY, Schedule, TaskId};

use crate::lag::spoken_lag;
use crate::{Change, Plan, Preview, Role, Rows};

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

/// For narrow places: "Jan 28", or "12/28/25" where the year is in doubt.
pub fn cell_date(date: Date, today: Date) -> String {
    let near = (crate::day_number(date) - crate::day_number(today)).abs() < 180;
    date.strftime(if near { "%b %-d" } else { "%-m/%-d/%y" }).to_string()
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

/// The tasks before and after a task by name, such as "Waits for Survey and Permit. Followed by
/// Print". Empty if it has no links.
pub fn describe_links(plan: &Plan, task: TaskId) -> String {
    let Some(at) = plan.position(task) else { return String::new() };
    let title = |other: u32| plan.at(other).title.as_str();
    let mut parts = Vec::new();
    let before = plan.graph.predecessors(at).map(|(_, other)| title(other));
    parts.extend(list(before).map(|names| format!("Waits for {names}")));
    let after = plan.graph.successors(at).map(|(_, other)| title(other));
    parts.extend(list(after).map(|names| format!("Followed by {names}")));
    parts.join(". ")
}

/// The first few names and how many there are beside them.
fn list<'a>(names: impl Iterator<Item = &'a str>) -> Option<String> {
    const MOST: usize = 4;
    let names: Vec<&str> = names.collect();
    if names.len() > MOST {
        let more = names.len() - MOST + 1;
        return Some(format!("{} and {more} more", names[..MOST - 1].join(", ")));
    }
    let (last, first) = names.split_last()?;
    let first = first.join(", ");
    Some(if first.is_empty() { (*last).into() } else { format!("{first} and {last}") })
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
        lag if lag > 0 => format!(", {} later", spoken_lag(lag)),
        lag => format!(", {} earlier", spoken_lag(lag)),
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
    let mut lines = Vec::new();
    let several = preview.selected() > 1;
    if several {
        lines.push(several_text(preview));
    }
    lines.push(first);
    if !several {
        lines.extend(shift_text(preview, change.from.span(), change.to.span()));
    }
    lines.extend(others(preview, "moves too", "move too"));
    lines.extend(squeezed(plan, preview));
    if preview.without_dates > 0 {
        let stay = count(preview.without_dates, "task has no dates", "tasks have no dates");
        lines.push(format!(
            "{stay} and {}",
            if preview.without_dates == 1 { "stays" } else { "stay" }
        ));
    }
    if preview.holds_start {
        lines.push(if several {
            "Some start later than their links need: Wrike will hold them".into()
        } else {
            "Later than its links need: Wrike will hold this start".into()
        });
    }
    lines.extend(stop_text(plan, preview));
    lines
}

/// "3 tasks, 2 working days later".
fn several_text(preview: &Preview) -> String {
    let tasks = count(preview.selected(), "task", "tasks");
    match shift_by(preview.days) {
        Some(shift) => format!("{tasks}, {shift}"),
        None => tasks,
    }
}

fn shift_by(days: i64) -> Option<String> {
    let text = count(days.unsigned_abs() as usize, "working day", "working days");
    match days {
        0 => None,
        1.. => Some(format!("{text} later")),
        _ => Some(format!("{text} earlier")),
    }
}

/// What several tasks did, such as "Moved 3 tasks 2 working days later". `None` for one task.
pub fn moved_text(preview: &Preview) -> Option<String> {
    let tasks = Some(preview.selected()).filter(|tasks| *tasks > 1)?;
    let shift = shift_by(preview.days).map_or_else(String::new, |shift| format!(" {shift}"));
    Some(format!("Moved {tasks} tasks{shift}"))
}

/// Says what mixing weekend work and other work does to the gaps between moved tasks.
fn squeezed(plan: &Plan, preview: &Preview) -> Vec<String> {
    let mut lines = Vec::new();
    let mut pushed = preview.own().filter(|c| c.extra > 0);
    match (pushed.next(), pushed.count()) {
        (None, _) => {}
        (Some(first), 0) => {
            let days = count(first.extra as usize, "day", "days");
            lines.push(format!("{} moves {days} further to stay in order", name(plan, first.task)));
        }
        (Some(_), more) => lines.push(format!("{} tasks move further to stay in order", more + 1)),
    }
    match preview.rooms() {
        [] => {}
        [room] => {
            let link = plan.link(room.link);
            let ends = link.map_or_else(String::new, |link| {
                format!(" from {} to {}", name(plan, link.predecessor), name(plan, link.successor))
            });
            let (before, after) = (duration(room.before), duration(room.after));
            lines.push(format!("Room{ends}: {after}, was {before}"));
        }
        more => lines.push(format!("Room between tasks changes at {} links", more.len())),
    }
    lines
}

fn name(plan: &Plan, task: TaskId) -> String {
    plan.task(task).map_or_else(|| "A task".into(), |task| format!("“{}”", task.title))
}

/// Why a change does not go further. `None` if nothing stops it.
pub fn stop_text(plan: &Plan, preview: &Preview) -> Option<String> {
    let stop = preview.stopped?;
    let limit = stop.limit;
    Some(if stop.task == preview.task {
        limit.to_string()
    } else {
        format!("{} can go no further: {limit}", name(plan, stop.task))
    })
}

/// Says that some of the moved tasks have no row. `None` if all have one.
pub fn hidden_text(preview: &Preview, rows: &Rows) -> Option<String> {
    match preview.hidden(rows) {
        0 => None,
        1 => Some("1 of them is hidden in the list".into()),
        hidden => Some(format!("{hidden} of them are hidden in the list")),
    }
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
    let dates = spoken_dates(&change.to, today);
    let mut parts = match moved_text(preview) {
        Some(moved) => vec![moved, format!("{title} to {dates}")],
        None => vec![title.into(), dates],
    };
    parts.extend(others(preview, "moved", "moved"));
    let said = parts.join(", ");
    match stop_text(plan, preview) {
        Some(stop) => format!("{said}. {stop}"),
        None => said,
    }
}
