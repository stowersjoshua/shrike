//! Which columns there are, how wide they are, and where they end up on screen.

use model::{Catalog, FieldId, FieldKind, FolderId, Property, ViewSettings};
use ui_kit::property_text;

/// More would make every row slow to read, and slow to draw.
const MOST_BY_DEFAULT: usize = 9;
/// Columns can be made this narrow, but not lost.
pub const NARROWEST: u16 = 44;
/// In a narrow window the title gives way until it has this width; then the rest scrolls.
const SHORTEST_TITLE: i32 = 260;
/// Space for the box at the start of a row.
pub const GUTTER: i32 = 30;
/// Space for the arrow of a task with subtasks, and what each level is indented by.
pub const INDENT: i32 = 16;

/// Properties every task has, in the order of the column menu.
const COMMON: [Property; 12] = [
    Property::Title,
    Property::Status,
    Property::Assignees,
    Property::Start,
    Property::Due,
    Property::Duration,
    Property::Importance,
    Property::Folders,
    Property::Author,
    Property::Created,
    Property::Updated,
    Property::Completed,
];

pub type Columns = Vec<(Property, u16)>;

/// Everything that can be a column in this folder.
pub fn available(catalog: &Catalog, folder: Option<FolderId>) -> Vec<Property> {
    let fields = fields(catalog, folder).into_iter().map(Property::Field);
    COMMON.into_iter().chain(fields).collect()
}

fn fields(catalog: &Catalog, folder: Option<FolderId>) -> Vec<FieldId> {
    let folder = folder.and_then(|id| catalog.folders.get(&id));
    let columns = folder.map(|folder| folder.columns.clone()).unwrap_or_default();
    columns.into_iter().filter(|id| catalog.fields.contains_key(id)).collect()
}

pub fn default_width(property: Property, catalog: &Catalog) -> u16 {
    match property {
        Property::Title => 380,
        Property::Status => 130,
        Property::Assignees => 150,
        Property::Folders => 180,
        Property::Author => 140,
        Property::Duration => 70,
        // "Nov 30, 2026" has to fit.
        Property::Start | Property::Due => 104,
        Property::Importance | Property::Created | Property::Updated | Property::Completed => 100,
        Property::Field(id) => match catalog.fields.get(&id).map(|field| &field.kind) {
            Some(FieldKind::Contacts | FieldKind::Text) => 150,
            Some(FieldKind::MultiSelect { .. }) => 140,
            Some(FieldKind::Currency { .. }) => 125,
            _ => 110,
        },
    }
}

/// The columns to show. Until the user chooses, these are the usual ones and the folder's fields.
pub fn shown(settings: &ViewSettings, catalog: &Catalog, folder: Option<FolderId>) -> Columns {
    if settings.columns != ViewSettings::default().columns {
        return title_first(settings.columns.clone(), catalog);
    }
    let wide = |(property, _): &(Property, u16)| (*property, default_width(*property, catalog));
    let mut columns: Columns = settings.columns.iter().map(wide).collect();
    let after_due = columns.iter().position(|(property, _)| *property == Property::Due);
    let days = (Property::Duration, default_width(Property::Duration, catalog));
    columns.insert(after_due.map_or(columns.len(), |at| at + 1), days);
    for id in fields(catalog, folder) {
        if columns.len() < MOST_BY_DEFAULT {
            let property = Property::Field(id);
            columns.push((property, default_width(property, catalog)));
        }
    }
    title_first(columns, catalog)
}

/// The columns as the user arranged them, ready to be stored.
pub fn chosen(columns: Columns, catalog: &Catalog) -> Columns {
    let mut columns = title_first(columns, catalog);
    if columns == ViewSettings::default().columns {
        // The default stands for "not chosen yet". Hiding everything else must not look like it.
        columns[0].1 += 1;
    }
    columns
}

/// A row without its title cannot be told from another, so that column is always there.
fn title_first(mut columns: Columns, catalog: &Catalog) -> Columns {
    let known = columns.iter().position(|(property, _)| *property == Property::Title);
    let title = match known {
        Some(at) => columns.remove(at),
        None => (Property::Title, default_width(Property::Title, catalog)),
    };
    columns.retain(|(property, _)| *property != Property::Title);
    columns.insert(0, title);
    columns
}

/// Moves a column before the one at `to`, counted with the column still in its old place.
pub fn moved(mut columns: Columns, from: usize, to: usize) -> Columns {
    // The title stays in front.
    if from == 0 || from >= columns.len() {
        return columns;
    }
    let to = to.clamp(1, columns.len());
    let column = columns.remove(from);
    columns.insert(if to > from { to - 1 } else { to }, column);
    columns
}

/// Where a column is, before scrolling sideways.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub property: Property,
    pub name: String,
    pub x: i32,
    pub width: i32,
}

/// The columns on screen. The title keeps its place when the others scroll sideways.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    /// Where rows begin and end.
    pub left: i32,
    pub right: i32,
    /// Before the title, for the arrow that opens subtasks.
    pub slot: i32,
    /// Always at least the title, once there is a view.
    pub places: Vec<Place>,
}

impl Layout {
    /// Everything left of this does not scroll sideways.
    pub fn pinned(&self) -> i32 {
        self.places.first().map_or(0, |title| title.x + title.width)
    }

    /// Where a column is after scrolling sideways by `scroll`.
    pub fn span(&self, column: usize, scroll: i32) -> Option<(i32, i32)> {
        let place = self.places.get(column)?;
        Some((if column == 0 { place.x } else { place.x - scroll }, place.width))
    }

    /// The column at a distance from the left edge of the screen.
    pub fn column_at(&self, x: i32, scroll: i32) -> Option<usize> {
        let mut columns = 0..self.places.len();
        columns.find(|column| {
            self.span(*column, scroll).is_some_and(|(left, width)| x >= left && x < left + width)
        })
    }

    /// The table: as wide as its columns. The title gives way first. `scale` is the size of the
    /// text, 1.0 for the usual one; columns grow with it.
    pub fn table(columns: &Columns, catalog: &Catalog, width: i32, scale: f64) -> Self {
        let scaled = |width: u16| (f64::from(width) * scale).round() as i32;
        let others: i32 = columns.iter().skip(1).map(|(_, width)| scaled(*width)).sum();
        let wanted = columns.first().map_or(0, |(_, width)| scaled(*width));
        let title = wanted.min((width - GUTTER - others).max(SHORTEST_TITLE));
        let mut x = GUTTER;
        let places = columns.iter().enumerate().map(|(at, (property, wide))| {
            let wide = if at == 0 { title } else { scaled(*wide) };
            let name = property_text(*property, catalog);
            let place = Place { property: *property, name, x, width: wide };
            x += wide;
            place
        });
        let places = places.collect();
        Self { left: 0, right: x.max(width), slot: INDENT, places }
    }

    /// My Work: a centered column that is comfortable to read, with less in a narrow window.
    pub fn my_work(catalog: &Catalog, width: i32, scale: f64) -> Self {
        let scaled = |width: i32| (f64::from(width) * scale).round() as i32;
        let inner = (width - 24).min(scaled(1024));
        let left = (width - inner) / 2;
        let mut others = vec![(Property::Due, scaled(104))];
        if inner >= scaled(720) {
            others.insert(0, (Property::Folders, (inner / 3).min(scaled(320))));
        }
        if inner >= scaled(420) {
            others.insert(0, (Property::Status, scaled(130)));
        }
        let title = inner - GUTTER - others.iter().map(|(_, width)| width).sum::<i32>();
        let mut x = left + GUTTER;
        let places =
            std::iter::once((Property::Title, title)).chain(others).map(|(property, width)| {
                let name = property_text(property, catalog);
                let place = Place { property, name, x, width };
                x += width;
                place
            });
        let places = places.collect();
        Self { left, right: left + inner, slot: 8, places }
    }
}
