//! What the cells say.

use model::query::{Context, field_text};
use model::{
    Catalog, Color, Contact, ContactId, Field, FieldKind, FieldValue, Property, Schedule,
    StatusGroup, SyncState, Task, TaskId,
};
use ui_kit::{format, importance_text, places};

/// The content of one cell, ready to draw.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Cell {
    #[default]
    Empty,
    Text(String, Tone),
    /// A colored mark with its name.
    Marked(Color, String),
    People(Vec<Contact>, String),
    Checked(bool),
    Milestone,
    /// A folder and where it is.
    Place(String, String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Normal,
    Dim,
    Late,
    Today,
}

impl Cell {
    fn dim(text: String) -> Self {
        if text.is_empty() { Self::Empty } else { Self::Text(text, Tone::Dim) }
    }

    fn text(text: String) -> Self {
        if text.is_empty() { Self::Empty } else { Self::Text(text, Tone::Normal) }
    }

    /// For copying, screen readers and tooltips.
    pub fn plain(&self) -> String {
        match self {
            Self::Empty => String::new(),
            Self::Text(text, _) | Self::Marked(_, text) | Self::People(_, text) => text.clone(),
            Self::Checked(on) => if *on { "Yes" } else { "No" }.to_owned(),
            Self::Milestone => "Milestone".to_owned(),
            Self::Place(title, path) if path.is_empty() => title.clone(),
            Self::Place(title, path) => format!("{path} / {title}"),
        }
    }
}

/// What a line shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Content {
    pub kind: Kind,
    pub title: String,
    /// One for each column, the title included, which is left empty here.
    pub cells: Vec<Cell>,
    /// Which cells can be changed. Those show it when the pointer is on them.
    pub editable: Vec<bool>,
    pub depth: usize,
    /// Whether what is below is open, if there is anything.
    pub open: Option<bool>,
    pub selected: bool,
    pub sync: SyncState,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Kind {
    #[default]
    Nothing,
    Task {
        id: TaskId,
        /// Completed or canceled, or shown only because of its subtasks.
        quiet: bool,
        recurring: bool,
    },
    Heading {
        color: Option<Color>,
        count: usize,
        tone: Tone,
    },
    Add {
        /// The title is what the user typed here before, and not the invitation to type.
        draft: bool,
    },
}

pub fn cell(task: &Task, property: Property, tasks: &[Task], cx: &Context) -> Cell {
    let catalog = cx.catalog;
    let date = |date: Option<jiff::civil::Date>, tone| {
        date.map_or(Cell::Empty, |date| Cell::Text(format::short_date(date, cx.today), tone))
    };
    let moment = |at: jiff::Timestamp| date(Some(cx.zone.to_datetime(at).date()), Tone::Dim);
    match property {
        Property::Title => Cell::Empty,
        Property::Status => match catalog.statuses.get(&task.status) {
            Some(status) => Cell::Marked(status.color, status.name.clone()),
            None => Cell::Marked(Color::NEUTRAL, "Unknown status".to_owned()),
        },
        Property::Assignees => people(&task.assignees, catalog),
        Property::Start => date(task.schedule.start(), Tone::Normal),
        Property::Due => {
            let active = catalog.status_group(task.status) == StatusGroup::Active;
            let due = task.schedule.due();
            let tone = match due {
                Some(due) if active && due < cx.today => Tone::Late,
                Some(due) if active && due == cx.today => Tone::Today,
                _ => Tone::Normal,
            };
            date(due, tone)
        }
        Property::Duration => match task.schedule {
            Schedule::Milestone { .. } => Cell::Milestone,
            schedule => {
                Cell::text(schedule.duration().map(format::days_number).unwrap_or_default())
            }
        },
        Property::Importance => {
            let tone = match task.importance {
                model::Importance::Normal => Tone::Dim,
                _ => Tone::Normal,
            };
            Cell::Text(importance_text(task.importance).to_owned(), tone)
        }
        Property::Folders => folders(task, tasks, catalog),
        Property::Author => people(task.author.as_slice(), catalog),
        Property::Created => moment(task.created),
        Property::Updated => moment(task.updated),
        Property::Completed => task.completed.map_or(Cell::Empty, moment),
        Property::Field(id) => match task.fields.get(&id) {
            Some(value) => field(value, catalog.fields.get(&id), cx),
            None => Cell::Empty,
        },
    }
}

fn people(ids: &[ContactId], catalog: &Catalog) -> Cell {
    let people: Vec<Contact> =
        ids.iter().filter_map(|id| catalog.contacts.get(id)).cloned().collect();
    if people.is_empty() {
        return Cell::Empty;
    }
    let names: Vec<_> = people.iter().map(|person| person.name.as_str()).collect();
    let names = names.join(", ");
    Cell::People(people, names)
}

fn folders(task: &Task, tasks: &[Task], catalog: &Catalog) -> Cell {
    let titles: Vec<_> =
        task.folders.iter().filter_map(|id| catalog.folders.get(id)).map(|f| &f.title).collect();
    match (titles.as_slice(), task.folders.first()) {
        ([one], Some(id)) => Cell::Place((*one).clone(), places::location(catalog, *id)),
        ([], _) => {
            // A subtask is where its parent is, which is not always loaded.
            let parent = tasks.iter().find(|other| task.parents.contains(&other.id));
            parent.map_or(Cell::Empty, |parent| {
                Cell::Place(parent.title.clone(), path(parent, catalog))
            })
        }
        (several, _) => {
            let titles: Vec<_> = several.iter().map(|title| title.as_str()).collect();
            Cell::Place(titles.join(", "), String::new())
        }
    }
}

/// The folder that holds a task, with everything above it: "Field Robotics / Harbor Drone".
pub fn path(task: &Task, catalog: &Catalog) -> String {
    let Some(folder) = task.folders.first() else { return String::new() };
    let title = catalog.folders.get(folder).map(|folder| folder.title.as_str());
    let above = places::location(catalog, *folder);
    [above.as_str(), title.unwrap_or_default()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" / ")
}

fn field(value: &FieldValue, field: Option<&Field>, cx: &Context) -> Cell {
    let kind = field.map(|field| &field.kind);
    match (value, kind) {
        (FieldValue::Date(date), _) => Cell::text(format::short_date(*date, cx.today)),
        (FieldValue::Checkbox(on), _) => Cell::Checked(*on),
        (FieldValue::Contacts(ids), _) => people(ids, cx.catalog),
        (FieldValue::Choice(choice), Some(FieldKind::Dropdown { options, .. })) => {
            let color = options.iter().find(|option| option.value == *choice).and_then(|o| o.color);
            match color {
                Some(color) => Cell::Marked(color, choice.clone()),
                None => Cell::text(choice.clone()),
            }
        }
        (FieldValue::Number(number), Some(kind)) => Cell::text(number_text(number, kind)),
        // Something we could not read. It is shown, but not as if it were an ordinary value.
        (FieldValue::Raw(text), _) => Cell::dim(text.clone()),
        (value, _) => Cell::text(field_text(value, cx).into_owned()),
    }
}

/// A number the way its field wants it. Text that is no number stays as it is.
fn number_text(number: &str, kind: &FieldKind) -> String {
    let Some(value) = number.trim().parse::<f64>().ok().filter(|value| value.is_finite()) else {
        return number.to_owned();
    };
    match kind {
        FieldKind::Number { decimals, thousands } => decimal(value, *decimals, *thousands),
        FieldKind::Percentage { decimals } => format!("{} %", decimal(value, *decimals, false)),
        FieldKind::Currency { code, decimals } => {
            format!("{} {code}", decimal(value, *decimals, true))
        }
        _ => number.to_owned(),
    }
}

fn decimal(value: f64, decimals: u8, thousands: bool) -> String {
    let text = format!("{:.*}", usize::from(decimals), value.abs());
    let (whole, rest) = text.split_once('.').map_or((text.as_str(), None), |(a, b)| (a, Some(b)));
    let mut out = String::new();
    if value < 0.0 && text.bytes().any(|digit| (b'1'..=b'9').contains(&digit)) {
        out.push('−');
    }
    for (at, digit) in whole.chars().enumerate() {
        if thousands && at > 0 && (whole.len() - at) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    if let Some(rest) = rest {
        out.push('.');
        out.push_str(rest);
    }
    out
}

/// Whether the user can change this property from the table.
pub fn is_editable(property: Property, catalog: &Catalog) -> bool {
    match property {
        Property::Title
        | Property::Status
        | Property::Assignees
        | Property::Start
        | Property::Due
        | Property::Duration
        | Property::Importance
        | Property::Folders => true,
        Property::Author | Property::Created | Property::Updated | Property::Completed => false,
        Property::Field(id) => catalog
            .fields
            .get(&id)
            .is_some_and(|field| !field.read_only && field.kind != FieldKind::Other),
    }
}

/// Address of a cell in test scripts: `status:Airframe`.
pub fn part_kind(property: Property) -> &'static str {
    match property {
        Property::Title => "title",
        Property::Status => "status",
        Property::Assignees => "assignee",
        Property::Start => "start",
        Property::Due => "due",
        Property::Duration => "days",
        Property::Importance => "importance",
        Property::Folders => "location",
        Property::Author => "author",
        Property::Created => "created",
        Property::Updated => "changed",
        Property::Completed => "completed",
        Property::Field(_) => "field",
    }
}
