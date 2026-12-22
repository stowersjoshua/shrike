//! The bar below the header: conditions as chips, a text filter, and the view's own controls.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use model::{
    Catalog, Condition, ContactId, DateRange, Field, FieldId, FieldKind, Property, Scope, Test,
    WorkflowId,
};

use crate::field_form::{field_form, is_typed};
use crate::filter_text::CHECKED;
use crate::{
    Chip, Choice, LiveData, Mark, Pick, ViewOptions, date_range_picker, describe,
    describe_condition, icon_button, importance_picker, person_picker, picker, pop_at,
    status_picker,
};

/// Edits [`ViewOptions`]; views only read them. One bar serves all views.
#[derive(Clone, Debug)]
pub struct FilterBar {
    inner: Rc<Inner>,
}

#[derive(Debug)]
struct Inner {
    root: gtk::Box,
    outer: gtk::ScrolledWindow,
    chips: gtk::Box,
    search: gtk::SearchEntry,
    search_button: gtk::Button,
    tools: gtk::Box,
    settings: gtk::MenuButton,
    options: ViewOptions,
    data: LiveData,
}

/// The chips get at least this much of a narrow window, if they need it: enough for the usual one,
/// which hides completed tasks, and the buttons before it. It grows with the text.
const CHIPS_WIDTH: f64 = 280.0;

/// A property that the Filter button offers.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Subject {
    Status,
    Assignee,
    Due,
    Start,
    Importance,
    Field(FieldId),
}

/// Scrolls sideways where there is no room for all of the content. Without the policy, GTK would
/// first give everything its least width, in which nothing is left of the value of a chip.
fn sideways(content: &gtk::Box) -> gtk::ScrolledWindow {
    let viewport = gtk::Viewport::builder()
        .child(content)
        .hscroll_policy(gtk::ScrollablePolicy::Natural)
        .scroll_to_focus(true)
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .child(&viewport)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .hscrollbar_policy(gtk::PolicyType::External)
        .build();
    // Most mice have only one wheel, and nothing here goes up or down.
    let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    wheel.connect_scroll(glib::clone!(
        #[weak]
        scroller,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |wheel, _, dy| {
            let along = scroller.hadjustment();
            let step = match wheel.unit() {
                gdk::ScrollUnit::Wheel => along.page_size().powf(2.0 / 3.0),
                _ => 1.0,
            };
            let before = along.value();
            along.set_value(before + dy * step);
            if along.value() == before {
                glib::Propagation::Proceed
            } else {
                glib::Propagation::Stop
            }
        }
    ));
    // Otherwise the scrolled window around the chips would keep it, also when all of them fit.
    wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
    scroller.add_controller(wheel);
    scroller
}

impl FilterBar {
    pub fn new(options: &ViewOptions, data: &LiveData) -> Self {
        let chips = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Filter by title")
            .css_classes(["filter-text"])
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        describe::set_label(&search, "Filter by title");
        search.set_widget_name("filter-text");
        let search_button = icon_button("system-search-symbolic", "Filter by title");
        // As small as the other buttons of the bar.
        search_button.add_css_class("image-button");
        let left = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        left.append(&search_button);
        left.append(&search);
        left.append(&chips);
        // Chips scroll sideways instead of pushing the view's controls out of a narrow window.
        let scroller = sideways(&left);
        scroller.set_hexpand(true);
        scroller.set_propagate_natural_width(true);
        let resize = |scroller: &gtk::ScrolledWindow| {
            let settings = scroller.settings();
            let width = adw::LengthUnit::Sp.to_px(CHIPS_WIDTH, Some(&settings));
            scroller.set_max_content_width(width.ceil() as i32);
        };
        resize(&scroller);
        scroller.settings().connect_gtk_xft_dpi_notify(glib::clone!(
            #[weak]
            scroller,
            move |_| resize(&scroller)
        ));
        let tools = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let settings = gtk::MenuButton::builder()
            .icon_name("view-options-symbolic")
            .tooltip_text("View options")
            .css_classes(["flat"])
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        describe::set_label(&settings, "View options");
        let root = gtk::Box::builder().spacing(6).css_classes(["filter-bar"]).build();
        root.set_widget_name("filter-bar");
        root.append(&scroller);
        root.append(&tools);
        root.append(&settings);
        // A last resort: controls that do not fit scroll too, or they would widen the window.
        let outer = sideways(&root);

        let inner = Rc::new(Inner {
            root,
            outer,
            chips,
            search,
            search_button,
            tools,
            settings,
            options: options.clone(),
            data: data.clone(),
        });
        inner.connect();
        inner.show();
        Self { inner }
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.inner.outer.upcast_ref()
    }

    /// Opens the text filter, for Ctrl+F.
    pub fn focus_text(&self) {
        self.inner.open_search();
    }

    /// Shows the controls of the current view.
    pub fn set_tools(&self, tools: &[gtk::Widget], settings: Option<&gtk::Popover>) {
        while let Some(old) = self.inner.tools.first_child() {
            self.inner.tools.remove(&old);
        }
        for tool in tools {
            self.inner.tools.append(tool);
        }
        self.inner.settings.set_popover(settings);
        self.inner.settings.set_visible(settings.is_some());
    }
}

impl Inner {
    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.options
            .on_change({
                let weak = weak.clone();
                move || {
                    if let Some(this) = weak.upgrade() {
                        this.show();
                    }
                }
            })
            .tie(&self.root);
        self.data
            .on_catalog({
                let weak = weak.clone();
                move || {
                    if let Some(this) = weak.upgrade() {
                        this.show();
                    }
                }
            })
            .tie(&self.root);
        self.search_button.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(this) = weak.upgrade() {
                    this.open_search();
                }
            }
        });
        self.search.connect_search_changed({
            let weak = weak.clone();
            move |entry| {
                if let Some(this) = weak.upgrade() {
                    let text = entry.text().to_string();
                    this.options.update(|options| options.filter.text = text);
                }
            }
        });
        let close = move |weak: &std::rc::Weak<Self>| {
            if let Some(this) = weak.upgrade() {
                this.search.set_text("");
                this.options.update(|options| options.filter.text.clear());
                this.search.set_visible(false);
                this.search_button.set_visible(true);
                this.root.activate_action("win.focus-view", None).unwrap_or_default();
            }
        };
        self.search.connect_stop_search({
            let weak = weak.clone();
            move |_| close(&weak)
        });
        self.search.connect_activate(|entry| {
            entry.activate_action("win.focus-view", None).unwrap_or_default();
        });
    }

    fn open_search(&self) {
        self.search_button.set_visible(false);
        self.search.set_visible(true);
        self.search.grab_focus();
    }

    fn show(self: &Rc<Self>) {
        let options = self.options.get();
        let catalog = self.data.catalog();
        if self.search.text() != options.filter.text {
            self.search.set_text(&options.filter.text);
        }
        let searching = !options.filter.text.is_empty() || self.search.has_focus();
        if searching {
            self.search.set_visible(true);
            self.search_button.set_visible(false);
        }
        while let Some(old) = self.chips.first_child() {
            self.chips.remove(&old);
        }
        let add = Chip::new("Filter", "").icon("list-add-symbolic").on_click({
            let weak = Rc::downgrade(self);
            move |chip| {
                if let Some(this) = weak.upgrade() {
                    this.choose_subject(chip);
                }
            }
        });
        add.widget().set_widget_name("add-filter");
        add.widget().add_css_class("add");
        self.chips.append(add.widget());
        if !options.show_completed {
            let chip = Chip::new("Status", "is not completed").on_remove({
                let options = self.options.clone();
                move || options.update(|options| options.show_completed = true)
            });
            self.chips.append(chip.widget());
        }
        for (at, condition) in options.filter.conditions.iter().enumerate() {
            let (label, value) = describe_condition(condition, &catalog);
            let chip = Chip::new(&label, &value)
                .on_click({
                    let weak = Rc::downgrade(self);
                    let condition = condition.clone();
                    move |chip| {
                        if let Some(this) = weak.upgrade() {
                            this.edit(chip, Some(at), subject(&condition), Some(&condition));
                        }
                    }
                })
                .on_remove({
                    let options = self.options.clone();
                    move || {
                        options.update(|options| {
                            if at < options.filter.conditions.len() {
                                options.filter.conditions.remove(at);
                            }
                        });
                    }
                });
            self.chips.append(chip.widget());
        }
    }

    fn choose_subject(self: &Rc<Self>, chip: &gtk::Widget) {
        let catalog = self.data.catalog();
        let mut choices = vec![
            Choice::new(Some(Subject::Status), Mark::None, "Status"),
            Choice::new(Some(Subject::Assignee), Mark::None, "Assignee"),
            Choice::new(Some(Subject::Due), Mark::None, "Due date"),
            Choice::new(Some(Subject::Start), Mark::None, "Start date"),
            Choice::new(Some(Subject::Importance), Mark::None, "Importance"),
        ];
        for field in self.fields(&catalog) {
            choices.push(Choice::new(Some(Subject::Field(field.id)), Mark::None, &field.title));
        }
        if self.options.get().show_completed {
            choices.push(Choice::new(None, Mark::None, "Hide completed"));
        }
        let weak = Rc::downgrade(self);
        let anchor = chip.downgrade();
        let popover = picker("Filter by", choices, Vec::new(), Pick::One, move |subject| {
            let (weak, anchor) = (weak.clone(), anchor.clone());
            let subject = subject.first().copied().flatten();
            // After this popover has closed, so that the next one gets the focus.
            glib::timeout_add_local_once(std::time::Duration::from_millis(20), move || {
                let (Some(this), Some(anchor)) = (weak.upgrade(), anchor.upgrade()) else { return };
                match subject {
                    Some(subject) => this.edit(&anchor, None, Some(subject), None),
                    None => this.options.update(|options| options.show_completed = false),
                }
            });
        });
        self.pop(&popover, chip);
    }

    /// Chips are rebuilt while a picker is open, so it hangs on the bar, which stays.
    fn pop(&self, popover: &gtk::Popover, chip: &gtk::Widget) {
        let bounds = chip.compute_bounds(&self.root);
        let at = bounds.map(|b| {
            gdk::Rectangle::new(b.x() as i32, b.y() as i32, b.width() as i32, b.height() as i32)
        });
        pop_at(popover, &self.root, at);
    }

    /// Custom fields of the current folder.
    fn fields<'a>(&self, catalog: &'a Catalog) -> Vec<&'a Field> {
        let Some(Scope::Folder(folder)) = self.data.scope() else { return Vec::new() };
        let columns = catalog.folders.get(&folder).map(|f| f.columns.as_slice()).unwrap_or(&[]);
        columns.iter().filter_map(|id| catalog.fields.get(id)).collect()
    }

    /// Opens the picker for a property, and stores what is chosen in place of the condition
    /// `at`, or as a new one.
    fn edit(
        self: &Rc<Self>,
        chip: &gtk::Widget,
        at: Option<usize>,
        subject: Option<Subject>,
        old: Option<&Condition>,
    ) {
        let Some(subject) = subject else { return };
        let catalog = self.data.catalog();
        let negate = old.is_some_and(|condition| condition.negate);
        let options = self.options.clone();
        let place = Rc::new(std::cell::Cell::new(at));
        // Only for some fields can one turn a condition around while picking or typing.
        let store_as = move |negate: bool, test: Option<Test>| {
            options.update(|options| {
                let conditions = &mut options.filter.conditions;
                match (place.get().filter(|at| *at < conditions.len()), test) {
                    (Some(at), Some(test)) => conditions[at] = Condition { negate, test },
                    (Some(at), None) => {
                        conditions.remove(at);
                        place.set(None);
                    }
                    (None, Some(test)) => {
                        place.set(Some(conditions.len()));
                        conditions.push(Condition { negate, test });
                    }
                    (None, None) => {}
                }
            });
        };
        let store = {
            let store_as = store_as.clone();
            move |test: Option<Test>| store_as(negate, test)
        };
        let test = old.map(|condition| &condition.test);
        let popover = match subject {
            Subject::Status => {
                let selected = match test {
                    Some(Test::StatusIn(ids)) => ids.clone(),
                    _ => Vec::new(),
                };
                let workflows = self.workflows(&catalog);
                status_picker(&catalog, &workflows, selected, Pick::Many, move |ids| {
                    store((!ids.is_empty()).then(|| Test::StatusIn(ids.to_vec())));
                })
            }
            Subject::Assignee => {
                let selected = match test {
                    Some(Test::AssignedTo(ids)) => ids.clone(),
                    _ => Vec::new(),
                };
                person_picker(&catalog, selected, Pick::Many, move |ids| {
                    store((!ids.is_empty()).then(|| Test::AssignedTo(ids.to_vec())));
                })
            }
            Subject::Due | Subject::Start => {
                let property =
                    if subject == Subject::Due { Property::Due } else { Property::Start };
                let selected = match test {
                    Some(Test::DateWithin { range, .. }) => Some(*range),
                    _ => None,
                };
                date_range_picker(selected, move |range: DateRange| {
                    store(Some(Test::DateWithin { property, range }));
                })
            }
            Subject::Importance => {
                let selected = match test {
                    Some(Test::ImportanceIn(levels)) => levels.clone(),
                    _ => Vec::new(),
                };
                importance_picker(selected, Pick::Many, move |levels| {
                    store((!levels.is_empty()).then(|| Test::ImportanceIn(levels.to_vec())));
                })
            }
            Subject::Field(id) => {
                let Some(field) = catalog.fields.get(&id) else { return };
                let selected = match test {
                    Some(Test::FieldIsAnyOf(_, values)) => values.clone(),
                    _ => Vec::new(),
                };
                let any_of = move |values: Vec<String>| {
                    (!values.is_empty()).then_some(Test::FieldIsAnyOf(id, values))
                };
                match &field.kind {
                    _ if is_typed(field) => {
                        let popover = field_form(field, old, move |condition| {
                            let negate = condition.as_ref().is_some_and(|c| c.negate);
                            store_as(negate, condition.map(|c| c.test));
                        });
                        self.pop(&popover, chip);
                        return;
                    }
                    FieldKind::Date => {
                        let property = Property::Field(id);
                        let selected = match test {
                            Some(Test::DateWithin { range, .. }) => Some(*range),
                            _ => None,
                        };
                        let popover = date_range_picker(selected, move |range| {
                            store(Some(Test::DateWithin { property, range }));
                        });
                        self.pop(&popover, chip);
                        return;
                    }
                    FieldKind::Contacts => {
                        // The condition keeps names, as the text form of the field has them.
                        let people = catalog.clone();
                        let chosen = catalog.contacts.values();
                        let chosen = chosen.filter(|person| selected.contains(&person.name));
                        let chosen = chosen.map(|person| person.id).collect();
                        let popover = person_picker(
                            &catalog,
                            chosen,
                            Pick::Many,
                            move |ids: &[ContactId]| {
                                let names = ids.iter().filter_map(|id| people.contacts.get(id));
                                store(any_of(names.map(|person| person.name.clone()).collect()));
                            },
                        );
                        self.pop(&popover, chip);
                        return;
                    }
                    FieldKind::Checkbox => {
                        // A box that was never touched has no value, and is off as well.
                        let choices = [(true, "Yes"), (false, "No")]
                            .map(|(on, name)| Choice::new(on, Mark::None, name));
                        let now = test.map(|_| !negate).into_iter().collect();
                        let picked = move |on: &[bool]| {
                            let Some(on) = on.first() else { return };
                            store_as(!on, any_of(vec![CHECKED.to_owned()]));
                        };
                        let popover = picker(&field.title, choices.into(), now, Pick::One, picked);
                        self.pop(&popover, chip);
                        return;
                    }
                    _ => {}
                }
                let choices = options_of(field)
                    .iter()
                    .map(|option| {
                        let mark = option.color.map_or(Mark::None, Mark::Status);
                        Choice::new(option.value.clone(), mark, &option.value)
                    })
                    .collect();
                picker(&field.title, choices, selected, Pick::Many, move |values| {
                    store(any_of(values.to_vec()));
                })
            }
        };
        self.pop(&popover, chip);
    }

    /// The workflow of the folder first, then every other one that its tasks use.
    fn workflows(&self, catalog: &Catalog) -> Vec<WorkflowId> {
        let own = match self.data.scope() {
            Some(Scope::Folder(folder)) => catalog.workflow_of(folder),
            _ => None,
        };
        let mut found: Vec<_> = own.into_iter().collect();
        for task in &self.data.tasks().tasks {
            if let Some(status) = catalog.statuses.get(&task.status)
                && !found.contains(&status.workflow)
            {
                found.push(status.workflow);
            }
        }
        found
    }
}

fn options_of(field: &Field) -> &[model::FieldOption] {
    match &field.kind {
        FieldKind::Dropdown { options, .. } | FieldKind::MultiSelect { options } => options,
        _ => &[],
    }
}

fn subject(condition: &Condition) -> Option<Subject> {
    match &condition.test {
        Test::StatusIn(_) => Some(Subject::Status),
        Test::AssignedTo(_) => Some(Subject::Assignee),
        Test::ImportanceIn(_) => Some(Subject::Importance),
        Test::DateWithin { property: Property::Due, .. } => Some(Subject::Due),
        Test::DateWithin { property: Property::Start, .. } => Some(Subject::Start),
        Test::FieldIsAnyOf(id, _)
        | Test::FieldContains(id, _)
        | Test::FieldCompares(id, _)
        | Test::Empty(Property::Field(id))
        | Test::DateWithin { property: Property::Field(id), .. } => Some(Subject::Field(*id)),
        _ => None,
    }
}
