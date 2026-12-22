//! The parts that need no window.

use std::pin::pin;
use std::task::{Context, Poll, Waker};

use demo::known::{fields, folders, people, statuses, tasks};
use demo::{Clock, DataSet};
use jiff::civil::{Date, date};
use model::query::{Group, Key, Label, When};
use model::{
    Catalog, Condition, Edit, FieldKind, FieldValue, FolderId, Importance, Property, Schedule,
    Sort, Task, TaskId, Test, ViewSettings,
};

use crate::change::{self, Typed, Values, parse_field, parse_shift};
use crate::columns::{self, Layout};
use crate::content::path;
use crate::copy::{self, Copied};
use crate::lines::{Folds, Heights, Line, Lines, from_groups};
use crate::saved::{self, SavedView};

const TODAY: Date = date(2027, 1, 18);

fn data() -> (Vec<Task>, Catalog) {
    let data = DataSet::new(&Clock::fixed());
    (data.records.into_iter().map(|record| record.task).collect(), data.catalog)
}

fn pick(all: &[Task], ids: &[TaskId]) -> Vec<Task> {
    let one = |id: &TaskId| all.iter().find(|task| task.id == *id).cloned();
    ids.iter().filter_map(one).collect()
}

/// The demo backend answers at once, so nothing has to wake this up.
fn now<T>(future: impl Future<Output = T>) -> T {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("not finished"),
    }
}

#[test]
fn cap_table__columns_offer_the_fields_of_the_folder() {
    let (_, catalog) = data();
    let drone = columns::available(&catalog, Some(folders::HARBOR_DRONE));
    for property in [
        Property::Title,
        Property::Status,
        Property::Assignees,
        Property::Start,
        Property::Due,
        Property::Importance,
        Property::Field(fields::SUBSYSTEM),
    ] {
        assert!(drone.contains(&property), "{property:?}");
    }
    let empty = columns::available(&catalog, None);
    assert!(!empty.iter().any(|property| matches!(property, Property::Field(_))));
}

#[test]
fn a_choice_that_equals_the_default_is_still_a_choice() {
    let (_, catalog) = data();
    let folder = Some(folders::HARBOR_DRONE);
    let usual = ViewSettings::default();
    let more = columns::shown(&usual, &catalog, folder);
    assert!(more.len() > usual.columns.len());

    // The user hides everything that was added to the default.
    let settings = ViewSettings {
        columns: columns::chosen(usual.columns.clone(), &catalog),
        ..ViewSettings::default()
    };
    assert_eq!(columns::shown(&settings, &catalog, folder).len(), usual.columns.len());
}

#[test]
fn the_title_stays_the_first_column() {
    let (_, catalog) = data();
    let columns = vec![(Property::Status, 100), (Property::Title, 300), (Property::Due, 90)];
    let columns = columns::chosen(columns, &catalog);
    let names = |columns: &columns::Columns| columns.iter().map(|c| c.0).collect::<Vec<_>>();
    assert_eq!(names(&columns), [Property::Title, Property::Status, Property::Due]);
    let swapped = [Property::Title, Property::Due, Property::Status];
    assert_eq!(names(&columns::moved(columns.clone(), 2, 0)), swapped);
    assert_eq!(names(&columns::moved(columns.clone(), 1, 3)), swapped);
    assert_eq!(columns::moved(columns.clone(), 0, 2), columns);
    assert_eq!(columns::moved(columns.clone(), 1, 2), columns, "dropped where it was");
}

#[test]
fn the_title_gives_way_and_then_the_rest_scrolls() {
    let (_, catalog) = data();
    let columns = vec![(Property::Title, 400), (Property::Status, 200), (Property::Due, 100)];
    let wide = Layout::table(&columns, &catalog, 1000, 1.0);
    assert_eq!(wide.places.iter().map(|p| p.width).collect::<Vec<_>>(), [400, 200, 100]);
    let less = Layout::table(&columns, &catalog, 630, 1.0);
    assert_eq!(less.places[0].width, 300);
    assert_eq!(less.right, 630);
    let narrow = Layout::table(&columns, &catalog, 300, 1.0);
    assert!(narrow.right > 300, "scrolls sideways");
    // The title stays, also when the rest is scrolled under it.
    assert_eq!(narrow.column_at(columns::GUTTER + 5, 150), Some(0));
    let large = Layout::table(&columns, &catalog, 2000, 1.5);
    assert_eq!(large.places[1].width, 300);
}

fn sections() -> (Vec<Task>, Lines) {
    let (all, _) = data();
    let label = |key, title: &str| Label { key, title: title.into(), color: None };
    let groups = vec![
        Group { label: label(Key::When(When::Today), "Today"), tasks: vec![0, 1] },
        Group { label: label(Key::When(When::ThisWeek), "This week"), tasks: vec![] },
        Group { label: label(Key::When(When::Later), "Later"), tasks: vec![2, 3, 4] },
    ];
    let lines = Lines::new(from_groups(groups), &all, &Folds::default(), |section| {
        section.is_some_and(|section| change::can_add_to(&section.label.key))
    });
    (all, lines)
}

#[test]
fn cap_my_work__groups_without_tasks_are_left_out() {
    let (all, lines) = sections();
    let kinds: Vec<_> = (0..lines.len()).filter_map(|line| lines.get(line)).collect();
    assert_eq!(
        kinds,
        [
            Line::Heading(0),
            Line::Task(0, all[0].id),
            Line::Task(1, all[1].id),
            Line::Add(Some(0)),
            Line::Heading(1),
            Line::Task(2, all[2].id),
            Line::Task(3, all[3].id),
            Line::Task(4, all[4].id),
        ]
    );
}

#[test]
fn every_pixel_belongs_to_the_line_drawn_there() {
    let (_, lines) = sections();
    for heights in [Heights { row: 30, heading: 42 }, Heights { row: 36, heading: 36 }] {
        let mut y = 0;
        for line in 0..lines.len() {
            assert_eq!(lines.top(line, heights), y);
            let height = lines.line_height(line, heights);
            assert_eq!(lines.at(y, heights), line);
            assert_eq!(lines.at(y + height - 1, heights), line);
            y += height;
        }
        assert_eq!(lines.height(heights), y);
        assert_eq!(lines.at(y, heights), lines.len(), "below the last line");
        assert_eq!(lines.at(-5, heights), 0);
    }
}

#[test]
fn a_line_is_found_again_after_the_ones_above_are_gone() {
    let (all, lines) = sections();
    let keys: Vec<_> = (0..lines.len()).filter_map(|line| lines.key(line)).collect();
    for (line, key) in keys.iter().enumerate() {
        assert_eq!(lines.find(key), Some(line));
    }
    let later = Group {
        label: Label { key: Key::When(When::Later), title: "Later".into(), color: None },
        tasks: vec![4, 0],
    };
    let after = Lines::new(from_groups(vec![later]), &all, &Folds::default(), |_| false);
    assert_eq!(after.find(&keys[7]), Some(1));
    // This task went from "Today" to "Later", and is followed.
    assert_eq!(after.find(&keys[1]), Some(2));
    assert_eq!(after.find(&keys[2]), None);
}

#[test]
fn cap_bulk_edit__apply_makes_one_batch_of_what_really_changes() {
    let (all, catalog) = data();
    let chosen: Vec<_> = all.iter().take(100).cloned().collect();
    let high = chosen.iter().filter(|task| task.importance == Importance::High).count();
    let change = change::importance(&chosen, Importance::High).expect("some are not");
    assert_eq!(change.batch.edits.len(), 100 - high);
    assert_eq!(change.done, format!("Importance set to High for {} tasks", 100 - high));
    assert_eq!(change.batch.label, change.done);
    assert_eq!(change::importance(&[], Importance::High), None);

    // A status exists in one workflow only. Tasks of another one are left alone.
    let change = change::status(&all, statuses::DONE, &catalog).expect("some are not done");
    for edit in &change.batch.edits {
        let task = all.iter().find(|task| Some(task.id) == edit.task()).expect("it is known");
        let workflow = catalog.statuses[&task.status].workflow;
        assert_eq!(workflow, statuses::ENGINEERING);
    }
}

#[test]
fn cap_bulk_edit__apply_changes_only_the_people_and_places_the_user_touched() {
    let (all, _) = data();
    let mut two = pick(&all, &[tasks::AIRFRAME, tasks::NAVIGATION]);
    two[0].assignees = vec![people::MARA, people::THEO];
    two[1].assignees = vec![people::MARA, people::INES];
    // The picker shows Mara, whom both have. The user swaps her for Ravi.
    let change = change::people(&two, &[people::RAVI]).expect("something changes");
    assert_eq!(
        change.batch.edits,
        [
            Edit::AddAssignee(two[0].id, people::RAVI),
            Edit::RemoveAssignee(two[0].id, people::MARA),
            Edit::AddAssignee(two[1].id, people::RAVI),
            Edit::RemoveAssignee(two[1].id, people::MARA),
        ]
    );
    assert_eq!(change::people(&two, &[people::MARA]), None);

    two[0].folders = vec![folders::HARBOR_DRONE];
    two[1].folders = vec![folders::HARBOR_DRONE];
    let change = change::folders(&two[..1], &[folders::ERRANDS]).expect("it moves");
    // At no time is the task without a place.
    assert_eq!(
        change.batch.edits,
        [
            Edit::AddFolder(two[0].id, folders::ERRANDS),
            Edit::RemoveFolder(two[0].id, folders::HARBOR_DRONE),
        ]
    );
}

#[test]
fn choices_of_a_field_change_like_people() {
    let (all, catalog) = data();
    let mut two = pick(&all, &[tasks::AIRFRAME, tasks::NAVIGATION]);
    let choices = |values: &[&str]| values.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
    let id = fields::PLATFORMS;
    two[0].fields.insert(id, FieldValue::Choices(choices(&["a", "b"])));
    two[1].fields.insert(id, FieldValue::Choices(choices(&["a"])));
    let (before, after) = (Values::Choices(choices(&["a"])), Values::Choices(choices(&["c"])));
    let change = change::field_values(&two, &catalog.fields[&id], &before, &after).expect("yes");
    let expected = [choices(&["b", "c"]), choices(&["c"])];
    let edits = two.iter().zip(expected);
    let edits = edits.map(|(t, to)| Edit::SetField(t.id, id, Some(FieldValue::Choices(to))));
    assert_eq!(change.batch.edits, edits.collect::<Vec<_>>());
    let none = Values::Choices(Vec::new());
    let change = change::field_values(&two[1..], &catalog.fields[&id], &before, &none);
    let edits = change.expect("it is cleared").batch.edits;
    assert_eq!(edits, [Edit::SetField(two[1].id, id, None)]);
}

#[test]
fn cap_table__inline_edit_reads_what_is_typed() {
    let (all, catalog) = data();
    let task = &pick(&all, &[tasks::SHORELINE_DRIFT])[0];
    let typed = |kind: Typed, text: &str| {
        let change = kind.change(text, task, &catalog)?;
        Ok::<_, String>(change.map(|change| change.batch.edits))
    };
    let title = Edit::SetTitle(task.id, "Drift".into());
    assert_eq!(typed(Typed::Title, "  Drift "), Ok(Some(vec![title])));
    assert_eq!(typed(Typed::Title, &task.title), Ok(None));
    assert!(typed(Typed::Title, "  ").is_err());

    let edits = typed(Typed::Duration, "2w").expect("a duration").expect("another one");
    let [Edit::SetSchedule(_, schedule)] = edits[..] else { panic!("{edits:?}") };
    assert_eq!(schedule.duration(), Some(10 * model::MINUTES_PER_DAY));
    assert_eq!(schedule.start(), task.schedule.start());
    assert!(typed(Typed::Duration, "soon").is_err());
    let same = Typed::Duration.text(task);
    assert_eq!(typed(Typed::Duration, &same), Ok(None));

    let mass = Typed::Field(fields::MASS);
    let number =
        |text: &str| Edit::SetField(task.id, fields::MASS, Some(FieldValue::Number(text.into())));
    assert_eq!(typed(mass, "1,250.5"), Ok(Some(vec![number("1250.5")])));
    assert!(typed(mass, "heavy").is_err());
    assert!(typed(Typed::Field(model::FieldId(12345)), "1").is_err());
}

#[test]
fn numbers_and_times_are_read_as_people_write_them() {
    let number = |text: &str| parse_field(text, &FieldKind::Percentage { decimals: 0 });
    let value = |text: &str| Ok(Some(FieldValue::Number(text.to_owned())));
    assert_eq!(number("40 %"), value("40"));
    assert_eq!(number("−3"), value("-3"));
    assert_eq!(number(".5"), value("0.5"));
    assert_eq!(number("12,345,678"), value("12345678"));
    assert_eq!(number(""), Ok(None));
    // Better a question than a wrong amount: this could be 1.25 or 125.
    for bad in ["1,25", "1.2.3", "--1", ".", "1e5", "%", ",5"] {
        assert!(number(bad).is_err(), "{bad}");
    }
    let time = |text: &str| match parse_field(text, &FieldKind::Duration) {
        Ok(Some(FieldValue::Duration(minutes))) => Some(minutes),
        _ => None,
    };
    assert_eq!(time("1:30"), Some(90));
    assert_eq!(time("2h"), Some(120));
    assert_eq!(time("45m"), Some(45));
    assert_eq!(time("1.5"), Some(90));
    for bad in ["1:75", "1:3", "2d", "abc", "inf", "NaN"] {
        assert_eq!(time(bad), None, "{bad}");
    }
}

#[test]
fn dates_move_by_working_days() {
    assert_eq!(parse_shift("3"), Some(3));
    assert_eq!(parse_shift("+1w"), Some(5));
    assert_eq!(parse_shift("-2d"), Some(-2));
    assert_eq!(parse_shift("−2"), Some(-2));
    for bad in ["", "0", "4h", "tomorrow", "--1"] {
        assert_eq!(parse_shift(bad), None, "{bad}");
    }
    let (all, catalog) = data();
    let change = change::shift(&all, 1, &catalog).expect("some have dates");
    assert!(change.done.starts_with("Moved 1 working day later for "), "{}", change.done);
    let undated =
        |edit: &Edit| all.iter().any(|t| Some(t.id) == edit.task() && t.schedule.due().is_none());
    assert!(!change.batch.edits.iter().any(undated));
}

#[test]
fn a_new_task_belongs_to_the_group_it_is_typed_in() {
    let folder = Some(folders::HARBOR_DRONE);
    let new = |key: Key| change::new_task(" Pumps ", folder, Some(&key), TODAY);
    assert_eq!(new(Key::Empty).title, "Pumps");
    assert_eq!(new(Key::Status(statuses::READY)).status, Some(statuses::READY));
    assert_eq!(new(Key::Person(people::THEO)).assignees, [people::THEO]);
    assert_eq!(new(Key::Folder(folders::ERRANDS)).folder, Some(folders::ERRANDS));
    let today = new(Key::When(When::Today)).schedule;
    assert_eq!((today.start(), today.due()), (Some(TODAY), Some(TODAY)));
    assert_eq!(new(Key::Empty).schedule, Schedule::UNSCHEDULED);
    assert!(!change::can_add_to(&Key::When(When::Overdue)));
}

#[test]
fn copied_rows_fit_a_spreadsheet_and_a_message() {
    let names = ["Title".to_owned(), "Status".to_owned()];
    let row = |title: &str, link: Option<&str>| Copied {
        title: title.into(),
        link: link.map(Into::into),
        cells: vec!["In\tReview".into()],
    };
    let rows = [row("A <b>", Some("https://example.com/?a=1&b=2")), row("Two\nlines", None)];
    assert_eq!(copy::table(&names, &rows), "Title\tStatus\nA <b>\tIn Review\nTwo lines\tIn Review");
    assert_eq!(copy::table(&names, &rows[..1]), "A <b>\tIn Review", "one row needs no heading");
    assert_eq!(copy::links(&rows[..1]), "A <b> https://example.com/?a=1&b=2");
    let html = "<a href=\"https://example.com/?a=1&amp;b=2\">A &lt;b&gt;</a>";
    assert_eq!(copy::links_html(&rows[..1]), html);
    assert!(copy::table_html(&names, &rows).contains(&format!("<td>{html}</td>")));
}

#[test]
fn cap_saved_views__persist_filter_sorting_group_and_columns() {
    let backend = demo::DemoBackend::new();
    let folder = folders::HARBOR_DRONE;
    assert_eq!(now(saved::load(&backend, folder)), Ok(Vec::new()));

    let mut settings = ViewSettings {
        sort: Sort::By { property: Property::Field(fields::SUBSYSTEM), descending: true },
        group: Some(Property::Assignees),
        columns: vec![(Property::Title, 333), (Property::Due, 77)],
        show_completed: true,
        ..ViewSettings::default()
    };
    let test = Test::AssignedTo(vec![people::RAVI]);
    settings.filter.conditions.push(Condition { negate: true, test });
    let mine = SavedView { name: "Not mine".into(), settings };
    let mut views = Vec::new();
    saved::put(&mut views, SavedView { settings: ViewSettings::default(), ..mine.clone() });
    saved::put(&mut views, SavedView { name: "Plain".into(), ..mine.clone() });
    // The same name again replaces the view, and keeps its place.
    saved::put(&mut views, mine.clone());
    assert_eq!(now(saved::store(&backend, folder, &views)), Ok(()));

    // Another handle knows nothing but what was stored.
    let read = now(saved::load(&backend.clone(), folder)).expect("it is readable");
    assert_eq!(read, views);
    assert_eq!(read[0], mine);
    assert_eq!(now(saved::load(&backend, FolderId(12))), Ok(Vec::new()), "each folder has its own");
}

#[test]
fn the_place_of_a_task_reads_from_the_outside_in() {
    let (all, catalog) = data();
    let task = &pick(&all, &[tasks::SHORELINE_DRIFT])[0];
    assert_eq!(path(task, &catalog), "Field Robotics / Programs / Harbor Drone");
}
