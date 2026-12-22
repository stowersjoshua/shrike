//! What stands behind the filter bar: the property of the columns, lanes, and the sort order.

use std::cell::Cell;
use std::rc::Weak;

use gtk::prelude::*;
use model::{Catalog, Property, Scope, Sort, ViewSettings};
use ui_kit::{Chip, Choice, Mark, Pick, ViewOptions, picker, pop_at, property_text};

use crate::board::Board;
use crate::change::suits_columns;
use crate::plan::Plan;

pub struct Chips {
    group: Chip,
    lanes: Chip,
    sort: Chip,
    now: Cell<(Option<Property>, Option<Property>)>,
}

impl Chips {
    pub fn new(board: &Weak<Board>, options: &ViewOptions) -> Self {
        let click = |open: fn(&Board)| {
            let weak = board.clone();
            move |_: &gtk::Widget| {
                if let Some(board) = weak.upgrade() {
                    open(&board);
                }
            }
        };
        let options = options.clone();
        let sort = Chip::new("Sorted by", "").on_remove(move || {
            options.update(|settings| settings.sort = Sort::Manual);
        });
        sort.widget()
            .set_tooltip_text(Some("Cards can be put in order once the sorting is removed"));
        sort.widget().set_visible(false);
        Self {
            group: Chip::new("Group by", "status").on_click(click(choose_group)),
            lanes: Chip::new("Lanes", "off").on_click(click(choose_lanes)),
            sort,
            now: Cell::default(),
        }
    }

    pub fn widgets(&self) -> Vec<gtk::Widget> {
        [&self.sort, &self.group, &self.lanes].map(|chip| chip.widget().clone()).into()
    }

    pub fn update(&self, plan: &Plan, settings: &ViewSettings, catalog: &Catalog) {
        self.now.set((Some(plan.by), plan.lanes_by));
        self.group.set("Group by", &name(plan.by, catalog));
        let lanes = plan.lanes_by.map_or_else(|| "off".into(), |by| name(by, catalog));
        self.lanes.set("Lanes", &lanes);
        if let Sort::By { property, .. } = settings.sort {
            self.sort.set("Sorted by", &name(property, catalog));
        }
        self.sort.widget().set_visible(settings.sort != Sort::Manual);
    }
}

/// Inside a sentence. The names of fields are the user's own and stay as they are.
pub fn name(property: Property, catalog: &Catalog) -> String {
    let text = property_text(property, catalog);
    if matches!(property, Property::Field(_)) { text } else { text.to_lowercase() }
}

/// What the columns or lanes can stand for in this folder.
fn groupings(board: &Board) -> Vec<Property> {
    let data = &board.shared.context.data;
    let (catalog, tasks) = (data.catalog(), data.tasks());
    let mut fields: Vec<_> = match data.scope() {
        Some(Scope::Folder(id)) => {
            catalog.folders.get(&id).map(|folder| folder.columns.clone()).unwrap_or_default()
        }
        _ => Vec::new(),
    };
    fields.extend(tasks.tasks.iter().flat_map(|task| task.fields.keys().copied()));
    let mut fields: Vec<_> = fields
        .into_iter()
        .filter_map(|id| catalog.fields.get(&id))
        .filter(|field| suits_columns(&field.kind))
        .map(|field| (field.title.as_str(), field.id))
        .collect();
    fields.sort_unstable();
    fields.dedup();
    [Property::Status, Property::Assignees, Property::Importance]
        .into_iter()
        .chain(fields.into_iter().map(|(_, id)| Property::Field(id)))
        .collect()
}

pub fn choose_group(board: &Board) {
    let catalog = board.shared.context.data.catalog();
    let choices = groupings(board)
        .into_iter()
        .map(|by| Choice::new(by, Mark::None, property_text(by, &catalog)))
        .collect();
    let options = board.shared.context.options.clone();
    let now = board.chips.now.get().0;
    let popover =
        picker("Group by", choices, now.into_iter().collect(), Pick::One, move |picked| {
            if let Some(by) = picked.first() {
                let group = Some(*by).filter(|by| *by != Property::Status);
                options.update(|settings| settings.group = group);
            }
        });
    open(board, &popover, &board.chips.group);
}

pub fn choose_lanes(board: &Board) {
    let catalog = board.shared.context.data.catalog();
    let (by, now) = board.chips.now.get();
    let mut choices = vec![Choice::new(None, Mark::None, "Off")];
    choices.extend(
        groupings(board)
            .into_iter()
            .filter(|lanes| Some(*lanes) != by)
            .map(|lanes| Choice::new(Some(lanes), Mark::None, property_text(lanes, &catalog))),
    );
    let weak = board.this.clone();
    let popover = picker("Divide into lanes by", choices, vec![now], Pick::One, move |picked| {
        if let (Some(board), Some(lanes)) = (weak.upgrade(), picked.first()) {
            board.remember(|memory| memory.lanes = *lanes);
        }
    });
    open(board, &popover, &board.chips.lanes);
}

fn open(board: &Board, popover: &gtk::Popover, chip: &Chip) {
    pop_at(popover, chip.widget(), None);
    let back = board.call(|board| {
        board.root.grab_focus();
    });
    popover.connect_closed(move |_| back());
}
