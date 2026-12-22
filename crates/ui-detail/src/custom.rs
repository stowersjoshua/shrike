//! Custom fields: one row each, with an editor that fits the kind of field.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use model::fields_input::{format_clock_time, parse_clock_time, parse_number};
use model::{
    Catalog, Color, Contact, Edit, Field, FieldId, FieldKind, FieldOption, FieldValue, TaskDetail,
    TaskId,
};
use ui_kit::{Choice, Mark, Pick, date_picker, describe, format, picker, pop_at};

use crate::cx::Cx;
use crate::parts::{Prop, Shown, arrange, ask_text, note, value_label};
use crate::properties::{contact, show_people, status_value};
use crate::value;

mod list;

/// This many fields without a value are shown among the others.
const FEW: usize = 3;

pub(crate) struct CustomFields(Rc<Inner>);

struct Inner {
    cx: Rc<Cx>,
    root: gtk::Box,
    list: gtk::Box,
    /// Shows the fields without a value.
    empty: gtk::Button,
    /// Whether they are shown. Stays for the next task.
    all: Cell<bool>,
    more: gtk::Button,
    rows: RefCell<HashMap<FieldId, Row>>,
    /// Fields without a value that the user asked for, for the task they asked on.
    asked: RefCell<Vec<FieldId>>,
    asked_on: Cell<Option<TaskId>>,
}

/// What a row was drawn from: the field, its value and the people it names.
type Drawn = (Field, Option<FieldValue>, Vec<Contact>);

#[derive(Clone)]
struct Row {
    prop: Prop,
    tick: gtk::CheckButton,
    shown: Rc<Shown<Drawn>>,
    filling: Rc<Cell<bool>>,
}

impl CustomFields {
    pub(crate) fn new(cx: &Rc<Cx>) -> Self {
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let empty = gtk::Button::builder()
            .halign(gtk::Align::Start)
            .css_classes(["flat", "detail-more"])
            .build();
        empty.set_widget_name("detail-empty-fields");
        let more = gtk::Button::builder()
            .label("Another field…")
            .halign(gtk::Align::Start)
            .css_classes(["flat", "detail-more"])
            .build();
        more.set_widget_name("detail-more-fields");
        let root = gtk::Box::new(gtk::Orientation::Vertical, 2);
        root.append(&list);
        root.append(&empty);
        root.append(&more);
        let this = Rc::new(Inner {
            cx: cx.clone(),
            root,
            list,
            empty,
            all: Cell::new(false),
            more,
            rows: RefCell::default(),
            asked: RefCell::default(),
            asked_on: Cell::new(None),
        });
        let weak = Rc::downgrade(&this);
        this.more.connect_clicked(move |button| {
            if let Some(this) = weak.upgrade() {
                this.choose_field(button.upcast_ref());
            }
        });
        let weak = Rc::downgrade(&this);
        this.empty.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.all.set(!this.all.get());
                if let Some(detail) = this.cx.detail() {
                    Inner::refresh(&this, &detail);
                }
            }
        });
        Self(this)
    }

    pub(crate) fn widget(&self) -> &gtk::Widget {
        self.0.root.upcast_ref()
    }

    /// Where problems with each field on screen are explained.
    pub(crate) fn all_problems(&self) -> Vec<(FieldId, gtk::Box)> {
        let rows = self.0.rows.borrow();
        rows.iter().map(|(id, row)| (*id, row.prop.problems().clone())).collect()
    }

    pub(crate) fn update(&self, detail: &TaskDetail) {
        let this = &self.0;
        if this.asked_on.replace(Some(detail.task.id)) != Some(detail.task.id) {
            this.asked.borrow_mut().clear();
        }
        let catalog = this.cx.catalog();
        let mut fields = fields_of(&catalog, detail);
        // A folder can have many columns that this task has nothing to say about.
        let has_value = |id: &FieldId| detail.task.fields.contains_key(id);
        let asked = this.asked.borrow().clone();
        let empty = fields.iter().filter(|id| !has_value(id)).count();
        let hides = empty > FEW;
        if hides && !this.all.get() {
            fields.retain(|id| has_value(id) || asked.contains(id));
        }
        this.empty.set_visible(hides);
        this.empty.set_label(&if this.all.get() {
            "Hide empty fields".to_owned()
        } else {
            format!("Show {}", format::count(empty, "empty field"))
        });
        for id in asked {
            if !fields.contains(&id) {
                fields.push(id);
            }
        }
        let mut wanted = Vec::new();
        for id in &fields {
            let known = this.rows.borrow().get(id).cloned();
            let row = known.unwrap_or_else(|| {
                let row = this.row(*id);
                this.rows.borrow_mut().insert(*id, row.clone());
                row
            });
            let field = catalog.fields.get(id).cloned().unwrap_or_else(|| Field {
                id: *id,
                title: "Unknown field".to_owned(),
                kind: FieldKind::Other,
                read_only: true,
            });
            row.update(this, &catalog, field, detail.task.fields.get(id).cloned());
            wanted.push(row.prop.widget().clone());
        }
        arrange(&this.list, &wanted);
        this.rows.borrow_mut().retain(|id, _| fields.contains(id));
        let others = catalog.fields.values().any(|f| can_edit(f, None) && !fields.contains(&f.id));
        // One of the two is enough.
        this.more.set_visible(others && (!hides || this.all.get()));
    }
}

/// The columns of the task's folders in their order, then every other field that has a value.
/// A pure subtask is located through its parents.
fn fields_of(catalog: &Catalog, detail: &TaskDetail) -> Vec<FieldId> {
    let mut found = Vec::new();
    let folders = detail.task.folders.iter();
    let above = detail.parents.iter().flat_map(|parent| &parent.folders);
    let above = above.filter(|_| detail.task.folders.is_empty());
    for folder in folders.chain(above).filter_map(|id| catalog.folders.get(id)) {
        for id in &folder.columns {
            if !found.contains(id) && catalog.fields.contains_key(id) {
                found.push(*id);
            }
        }
    }
    let mut rest: Vec<_> =
        detail.task.fields.keys().copied().filter(|id| !found.contains(id)).collect();
    rest.sort_by_key(|id| {
        let title = catalog.fields.get(id).map(|field| field.title.to_lowercase());
        (title.is_none(), title, *id)
    });
    found.extend(rest);
    found
}

/// A value whose format is not understood is never written over.
fn can_edit(field: &Field, value: Option<&FieldValue>) -> bool {
    !field.read_only && field.kind != FieldKind::Other && !matches!(value, Some(FieldValue::Raw(_)))
}

impl Inner {
    fn row(self: &Rc<Self>, id: FieldId) -> Row {
        let prop = Prop::button("", &format!("field-{}", id.0));
        let tick = gtk::CheckButton::builder().halign(gtk::Align::Start).build();
        // Shown instead of the button, because a check box is its own editor.
        tick.add_css_class("detail-tick");
        tick.set_widget_name(&format!("field-{}-tick", id.0));
        if let Some(line) = prop.value().parent().and_downcast::<gtk::Box>() {
            line.append(&tick);
        }
        let weak = Rc::downgrade(self);
        prop.on_click(move |at| {
            if let Some(this) = weak.upgrade() {
                this.edit(id, at);
            }
        });
        let filling = Rc::new(Cell::new(false));
        tick.connect_toggled({
            let weak = Rc::downgrade(self);
            let filling = filling.clone();
            move |tick| {
                if let Some(this) = weak.upgrade()
                    && !filling.get()
                {
                    this.set(id, this.cx.task(), Some(FieldValue::Checkbox(tick.is_active())));
                }
            }
        });
        Row { prop, tick, shown: Rc::new(Shown::new()), filling }
    }

    fn set(&self, field: FieldId, task: Option<TaskId>, value: Option<FieldValue>) {
        let Some(task) = task else { return };
        let catalog = self.cx.catalog();
        let Some(field) = catalog.fields.get(&field) else { return };
        let done = match &value {
            Some(new) => {
                let text = value::show(Some(&field.kind), new, &catalog, self.cx.today());
                format!("{}: {}", field.title, shorten(&text))
            }
            None => format!("{} cleared", field.title),
        };
        self.cx.submit(done, Edit::SetField(task, field.id, value));
    }

    fn edit(self: &Rc<Self>, id: FieldId, at: &gtk::Widget) {
        let Some(detail) = self.cx.detail() else { return };
        let catalog = self.cx.catalog();
        let Some(field) = catalog.fields.get(&id) else { return };
        let task = Some(detail.task.id);
        let old = detail.task.fields.get(&id).cloned();
        if !can_edit(field, old.as_ref()) {
            pop_at(&why_not(field, old.as_ref()), at, None);
            return;
        }
        // The editor hangs on this row, so the row stays even if a colleague clears the field.
        if !self.asked.borrow().contains(&id) {
            self.asked.borrow_mut().push(id);
        }
        let title = field.title.as_str();
        let this = self.clone();
        let popover = match &field.kind {
            FieldKind::Text => {
                let text = match &old {
                    Some(FieldValue::Text(text)) => text.clone(),
                    _ => String::new(),
                };
                ask_text(title, "", &text, true, move |text| {
                    let text = text.trim_end();
                    let value = (!text.is_empty()).then(|| FieldValue::Text(text.to_owned()));
                    this.set(id, task, value);
                    Ok(())
                })
            }
            FieldKind::Number { .. }
            | FieldKind::Percentage { .. }
            | FieldKind::Currency { .. } => {
                let text = match &old {
                    Some(FieldValue::Number(text)) => text.clone(),
                    _ => String::new(),
                };
                let hint = match &field.kind {
                    FieldKind::Percentage { .. } => "In percent, such as 65".to_owned(),
                    FieldKind::Currency { code, .. } => format!("In {code}, such as 1250.50"),
                    _ => "Such as 1250.5".to_owned(),
                };
                ask_text(title, &hint, &text, false, move |text| {
                    let value = if text.trim().is_empty() {
                        None
                    } else {
                        Some(FieldValue::Number(parse_number(text).map_err(|e| e.to_string())?))
                    };
                    this.set(id, task, value);
                    Ok(())
                })
            }
            FieldKind::Duration => {
                let text = match &old {
                    Some(FieldValue::Duration(minutes)) => format_clock_time(*minutes),
                    _ => String::new(),
                };
                ask_text(title, "Hours and minutes: 1:30, 2h or 90m", &text, false, move |text| {
                    let value = if text.trim().is_empty() {
                        None
                    } else {
                        Some(FieldValue::Duration(
                            parse_clock_time(text).map_err(|e| e.to_string())?,
                        ))
                    };
                    this.set(id, task, value);
                    Ok(())
                })
            }
            FieldKind::Date => {
                let date = match &old {
                    Some(FieldValue::Date(date)) => Some(*date),
                    _ => None,
                };
                date_picker(self.cx.data().clock(), date, true, move |new| {
                    if new != date {
                        this.set(id, task, new.map(FieldValue::Date));
                    }
                })
            }
            FieldKind::Dropdown { options, allow_other } => {
                self.choose_option(field, options, *allow_other, old, at)
            }
            FieldKind::MultiSelect { options } => {
                let chosen = match old {
                    Some(FieldValue::Choices(chosen)) => chosen,
                    _ => Vec::new(),
                };
                let mut choices: Vec<_> = options.iter().map(option_choice).collect();
                // Options that were removed since can still be taken off the task.
                for gone in chosen.iter().filter(|c| !options.iter().any(|o| o.value == **c)) {
                    choices.push(Choice {
                        detail: "no longer offered".to_owned(),
                        ..Choice::new(gone.clone(), Mark::Status(Color::NEUTRAL), gone)
                    });
                }
                let find = format!("Choose for {title}");
                let store =
                    self.store_list(id, detail.task.id, &chosen, FieldValue::Choices, |value| {
                        if let FieldValue::Choices(list) = value { Some(list) } else { None }
                    });
                picker(&find, choices, chosen, Pick::Many, store)
            }
            FieldKind::Contacts => {
                let chosen = match old {
                    Some(FieldValue::Contacts(chosen)) => chosen,
                    _ => Vec::new(),
                };
                let store =
                    self.store_list(id, detail.task.id, &chosen, FieldValue::Contacts, |value| {
                        if let FieldValue::Contacts(list) = value { Some(list) } else { None }
                    });
                ui_kit::person_picker(&catalog, chosen, Pick::Many, store)
            }
            FieldKind::Checkbox | FieldKind::Other => return,
        };
        pop_at(&popover, at, None);
    }

    fn choose_option(
        self: &Rc<Self>,
        field: &Field,
        options: &[FieldOption],
        allow_other: bool,
        old: Option<FieldValue>,
        at: &gtk::Widget,
    ) -> gtk::Popover {
        #[derive(Clone, PartialEq)]
        enum Do {
            Set(String),
            Clear,
            Write,
        }
        let old = match old {
            Some(FieldValue::Choice(text)) => Some(text),
            _ => None,
        };
        let mut choices: Vec<_> = options
            .iter()
            .map(option_choice)
            .map(|c| Choice {
                value: Do::Set(c.value),
                mark: c.mark,
                title: c.title,
                detail: c.detail,
            })
            .collect();
        if let Some(gone) = old.as_ref().filter(|old| !options.iter().any(|o| o.value == **old)) {
            let detail = if allow_other { "" } else { "no longer offered" }.to_owned();
            let mark = Mark::Status(Color::NEUTRAL);
            choices.insert(0, Choice { detail, ..Choice::new(Do::Set(gone.clone()), mark, gone) });
        }
        if allow_other {
            choices.push(Choice::new(
                Do::Write,
                Mark::Icon("document-edit-symbolic"),
                "Other text…",
            ));
        }
        if old.is_some() {
            choices.push(Choice::new(Do::Clear, Mark::Icon("edit-clear-symbolic"), "No value"));
        }
        let selected = old.clone().map(Do::Set).into_iter().collect();
        let find = format!("Choose for {}", field.title);
        let (this, id, task) = (self.clone(), field.id, self.cx.task());
        let (title, at) = (field.title.clone(), at.downgrade());
        picker(&find, choices, selected, Pick::One, move |chosen| match chosen.first() {
            Some(Do::Set(text)) if Some(text) != old.as_ref() => {
                this.set(id, task, Some(FieldValue::Choice(text.clone())));
            }
            Some(Do::Clear) => this.set(id, task, None),
            Some(Do::Write) => {
                let Some(at) = at.upgrade() else { return };
                let this = this.clone();
                let text = old.clone().unwrap_or_default();
                let popover = ask_text(&title, "", &text, false, move |text| {
                    let text = text.trim();
                    let value = (!text.is_empty()).then(|| FieldValue::Choice(text.to_owned()));
                    this.set(id, task, value);
                    Ok(())
                });
                // The list has to be gone before another popover can take the focus.
                gtk::glib::timeout_add_local_once(
                    std::time::Duration::from_millis(30),
                    move || {
                        pop_at(&popover, &at, None);
                    },
                );
            }
            _ => {}
        })
    }

    /// Adds a row for a field that is not shown yet, and opens its editor.
    fn choose_field(self: &Rc<Self>, at: &gtk::Widget) {
        let Some(detail) = self.cx.detail() else { return };
        let catalog = self.cx.catalog();
        let mut fields: Vec<_> = {
            let rows = self.rows.borrow();
            let fields = catalog.fields.values();
            fields.filter(|f| can_edit(f, None) && !rows.contains_key(&f.id)).collect()
        };
        fields.sort_by_key(|field| (field.title.to_lowercase(), field.id));
        let choices = fields.into_iter().map(|f| Choice::new(f.id, Mark::None, &f.title)).collect();
        let weak = Rc::downgrade(self);
        let popover = picker("Find a field", choices, Vec::new(), Pick::One, move |chosen| {
            let (Some(this), Some(id)) = (weak.upgrade(), chosen.first().copied()) else { return };
            if this.cx.task() != Some(detail.task.id) {
                return;
            }
            this.asked.borrow_mut().push(id);
            if let Some(detail) = this.cx.detail() {
                Self::refresh(&this, &detail);
            }
            let row = this.rows.borrow().get(&id).cloned();
            let Some(row) = row else { return };
            gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(30), move || {
                if row.tick.is_visible() {
                    row.tick.grab_focus();
                } else {
                    this.edit(id, row.prop.value());
                }
            });
        });
        pop_at(&popover, at, None);
    }

    fn refresh(this: &Rc<Self>, detail: &TaskDetail) {
        CustomFields(this.clone()).update(detail);
    }
}

impl Row {
    fn update(&self, this: &Inner, catalog: &Catalog, field: Field, value: Option<FieldValue>) {
        let people: Vec<_> = match &value {
            Some(FieldValue::Contacts(ids)) => ids.iter().map(|id| contact(catalog, *id)).collect(),
            _ => Vec::new(),
        };
        if !self.shown.set((field.clone(), value.clone(), people.clone())) {
            return;
        }
        let prop = &self.prop;
        prop.set_name(&field.title);
        let editable = can_edit(&field, value.as_ref());
        prop.set_editable(editable);
        let ticks = field.kind == FieldKind::Checkbox
            && matches!(value, None | Some(FieldValue::Checkbox(_)));
        prop.value().set_visible(!ticks);
        self.tick.set_visible(ticks);
        if ticks {
            self.filling.set(true);
            self.tick.set_active(value == Some(FieldValue::Checkbox(true)));
            self.tick.set_sensitive(editable);
            describe::set_label(&self.tick, &field.title);
            self.filling.set(false);
            return;
        }
        let Some(value) = value else {
            prop.show_text("None", true);
            return;
        };
        let text = value::show(Some(&field.kind), &value, catalog, this.cx.today());
        match (&value, &field.kind) {
            (FieldValue::Contacts(_), _) => show_people(prop, &people),
            (FieldValue::Choice(choice), FieldKind::Dropdown { options, .. }) => {
                prop.show(&status_value(color_of(options, choice), choice), &text);
            }
            (FieldValue::Choices(chosen), FieldKind::MultiSelect { options }) => {
                let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
                for choice in chosen {
                    list.append(&status_value(color_of(options, choice), choice));
                }
                prop.show(&list, &text);
            }
            _ => prop.show(&value_label(&text, false), &text),
        }
    }
}

fn color_of(options: &[FieldOption], value: &str) -> Color {
    options.iter().find(|o| o.value == value).and_then(|o| o.color).unwrap_or(Color::NEUTRAL)
}

fn option_choice(option: &FieldOption) -> Choice<String> {
    let mark = Mark::Status(option.color.unwrap_or(Color::NEUTRAL));
    Choice::new(option.value.clone(), mark, &option.value)
}

fn shorten(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    let mut short: String = line.chars().take(40).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    short
}

/// Says why a value cannot be edited, instead of a button that does nothing.
fn why_not(field: &Field, value: Option<&FieldValue>) -> gtk::Popover {
    let text = if matches!(value, Some(FieldValue::Raw(_))) && !field.read_only {
        "This value is not in the usual format of the field, so it can only be edited in Wrike."
    } else if field.kind == FieldKind::Other {
        "Wrike calculates this value or keeps it in a way that can only be edited there."
    } else {
        "This field cannot be edited here. Wrike or its settings do not allow it."
    };
    let label = note(text);
    label.set_max_width_chars(36);
    let open = gtk::Button::builder()
        .label("Open in Wrike")
        .action_name("win.open-in-wrike")
        .halign(gtk::Align::Start)
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .css_classes(["detail-editor"])
        .build();
    content.append(&label);
    content.append(&open);
    gtk::Popover::builder().child(&content).has_arrow(false).build()
}
