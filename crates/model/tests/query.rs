//! Filtering, sorting, grouping and arranging.
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

mod common;

use std::collections::HashSet;

use common::*;
use jiff::civil::{Weekday, date};
use model::calendar::add_days;
use model::query::{self, Key, Table, When};
use model::{
    Comparison, Condition, ContactId, DateRange, FieldValue, Filter, FolderId, Importance,
    Property, Schedule, Sort, StatusGroup, Task, TaskId, TaskPatch, TaskSet, Test, ViewSettings,
    WorkCalendar,
};
use proptest::prelude::*;

const PROPERTIES: [Property; 14] = [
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
    Property::Field(TEAM),
    Property::Field(COST),
];

fn by(property: Property) -> Sort {
    Sort::By { property, descending: false }
}

fn is(test: Test) -> Condition {
    Condition { negate: false, test }
}

fn not(test: Test) -> Condition {
    Condition { negate: true, test }
}

fn everything() -> ViewSettings {
    ViewSettings { show_completed: true, ..ViewSettings::default() }
}

fn ids(tasks: &[Task], indices: &[usize]) -> Vec<i64> {
    indices.iter().map(|&i| tasks[i].id.0).collect()
}

/// Ids indented by depth, with a star for context rows.
fn outline(tasks: &[Task], table: &Table) -> Vec<String> {
    let line = |row: &query::Row| {
        let star = if row.context { "*" } else { "" };
        format!("{}{}{star}", "-".repeat(row.depth), tasks[row.task].id.0)
    };
    table.rows.iter().map(line).collect()
}

fn child(id: i64, parents: &[i64]) -> Task {
    let mut task = task(id);
    task.parents = parents.iter().copied().map(TaskId).collect();
    task
}

#[test]
fn cap_filter_search__filter_combines_all_conditions() {
    let catalog = catalog();
    let mut tasks: Vec<Task> = (1..=5).map(task).collect();
    for task in &mut tasks {
        task.title = "Élan sonar check".to_owned();
        task.assignees = vec![ME];
        task.schedule = due(TODAY);
    }
    tasks[1].assignees = vec![ContactId(2)];
    tasks[2].status = DONE;
    tasks[3].schedule = due(add_days(TODAY, 30));
    tasks[4].title = "Sonar check".to_owned();
    let filter = Filter {
        text: "SONAR elan".to_owned(),
        conditions: vec![
            is(Test::AssignedTo(vec![ME, ContactId(3)])),
            not(Test::StatusGroupIn(vec![StatusGroup::Completed])),
            is(Test::DateWithin { property: Property::Due, range: DateRange::ThisWeek }),
        ],
    };
    assert_eq!(ids(&tasks, &query::filter(&tasks, &filter, &context(&catalog))), [1]);
}

#[test]
fn date_ranges_are_calendar_periods() {
    let catalog = catalog();
    // Wednesday, January 20.
    let cx = query::Context { today: date(2027, 1, 20), ..context(&catalog) };
    let days = [-20, -19, -2, -1, 0, 4, 5, 11, 12];
    let tasks: Vec<Task> = (0..)
        .zip(days)
        .map(|(id, offset)| {
            let mut task = task(id);
            let day = add_days(cx.today, offset);
            task.schedule = Schedule::Milestone { due: day.at(17, 0, 0, 0) };
            task
        })
        .collect();
    let matching = |range| {
        let test = Test::DateWithin { property: Property::Due, range };
        let filter = Filter { conditions: vec![is(test)], ..Filter::default() };
        query::filter(&tasks, &filter, &cx).into_iter().map(|i| days[i]).collect::<Vec<_>>()
    };
    assert_eq!(matching(DateRange::Overdue), [-20, -19, -2, -1]);
    assert_eq!(matching(DateRange::Today), [0]);
    assert_eq!(matching(DateRange::ThisWeek), [-2, -1, 0, 4]);
    assert_eq!(matching(DateRange::NextWeek), [5, 11]);
    assert_eq!(matching(DateRange::ThisMonth), [-19, -2, -1, 0, 4, 5, 11]);
    assert_eq!(matching(DateRange::NextDays(5)), [0, 4, 5]);
    assert_eq!(matching(DateRange::Between(Some(add_days(cx.today, 11)), None)), [11, 12]);
}

#[test]
fn a_week_begins_where_the_users_region_begins_it() {
    let catalog = catalog();
    let sunday = date(2027, 1, 24);
    let mut task = task(1);
    task.schedule = Schedule::Milestone { due: sunday.at(17, 0, 0, 0) };
    // Today is the Wednesday before that Sunday.
    let on = |first_weekday| query::Context {
        today: date(2027, 1, 20),
        first_weekday,
        ..context(&catalog)
    };
    let within = |range, cx: &query::Context| {
        let test = Test::DateWithin { property: Property::Due, range };
        let filter = Filter { conditions: vec![is(test)], ..Filter::default() };
        !query::filter(std::slice::from_ref(&task), &filter, cx).is_empty()
    };
    for (first, this_week) in
        [(Weekday::Monday, true), (Weekday::Sunday, false), (Weekday::Saturday, false)]
    {
        let cx = on(first);
        assert_eq!(within(DateRange::ThisWeek, &cx), this_week, "{first:?}");
        assert_eq!(within(DateRange::NextWeek, &cx), !this_week, "{first:?}");
        // The group in My Work and the filter mean the same week.
        let group = if this_week { When::ThisWeek } else { When::Later };
        assert_eq!(When::of(&task, &cx), Some(group), "{first:?}");
    }
}

#[test]
fn moments_are_judged_in_the_users_time_zone() {
    let catalog = catalog();
    let mut late = task(1);
    // Still Sunday evening five hours west of Greenwich.
    late.created = "2027-01-18T03:00:00Z".parse().unwrap();
    let zone = jiff::tz::TimeZone::fixed(jiff::tz::offset(-5));
    let test = Test::DateWithin { property: Property::Created, range: DateRange::Today };
    let filter = Filter { conditions: vec![is(test)], ..Filter::default() };
    let utc = context(&catalog);
    assert_eq!(query::filter(std::slice::from_ref(&late), &filter, &utc), [0]);
    let west = query::Context { zone: &zone, ..utc };
    assert!(query::filter(&[late], &filter, &west).is_empty());
}

#[test]
fn completed_work_is_never_overdue() {
    let catalog = catalog();
    let mut done = task(1);
    done.status = DONE;
    done.schedule = due(add_days(TODAY, -30));
    let test = Test::DateWithin { property: Property::Due, range: DateRange::Overdue };
    let filter = Filter { conditions: vec![is(test)], ..Filter::default() };
    assert!(query::filter(&[done.clone()], &filter, &context(&catalog)).is_empty());
    assert_eq!(When::of(&done, &context(&catalog)), Some(When::Earlier));
}

#[test]
fn field_conditions() {
    let catalog = catalog();
    let mut tasks: Vec<Task> = (1..=3).map(task).collect();
    tasks[0].fields.insert(TEAM, FieldValue::Choices(vec!["Hull".into(), "Sensors".into()]));
    tasks[1].fields.insert(TEAM, FieldValue::Contacts(vec![ContactId(2)]));
    let run = |test| {
        let filter = Filter { conditions: vec![is(test)], ..Filter::default() };
        ids(&tasks, &query::filter(&tasks, &filter, &context(&catalog)))
    };
    assert_eq!(run(Test::FieldContains(TEAM, "SENS".into())), [1]);
    assert_eq!(run(Test::FieldContains(TEAM, "emile".into())), [2]);
    assert_eq!(run(Test::FieldIsAnyOf(TEAM, vec!["Sensors".into(), "Console".into()])), [1]);
    assert_eq!(run(Test::FieldIsAnyOf(TEAM, vec!["Émile Roy".into()])), [2]);
    assert_eq!(run(Test::Empty(Property::Field(TEAM))), [3]);
}

#[test]
fn cap_filter_search__filter_compares_numbers_and_durations() {
    let catalog = catalog();
    let mut tasks: Vec<Task> = (1..=5).map(task).collect();
    tasks[0].fields.insert(COST, FieldValue::Number("9.5".into()));
    tasks[1].fields.insert(COST, FieldValue::Number("10".into()));
    tasks[2].fields.insert(COST, FieldValue::Number("-200".into()));
    tasks[3].fields.insert(COST, FieldValue::Raw("about 10".into()));
    let run = |negate, comparison| {
        let test = Test::FieldCompares(COST, comparison);
        let filter = Filter { conditions: vec![Condition { negate, test }], ..Filter::default() };
        ids(&tasks, &query::filter(&tasks, &filter, &context(&catalog)))
    };
    // As numbers, not as text, and never where there is none.
    assert_eq!(run(false, Comparison::LessThan(10.0)), [1, 3]);
    assert_eq!(run(false, Comparison::AtMost(10.0)), [1, 2, 3]);
    assert_eq!(run(false, Comparison::MoreThan(9.5)), [2]);
    assert_eq!(run(false, Comparison::AtLeast(9.5)), [1, 2]);
    assert_eq!(run(false, Comparison::Equal(10.0)), [2]);
    assert_eq!(run(false, Comparison::Between(10.0, 0.0)), [1, 2], "whichever comes first");
    assert_eq!(run(true, Comparison::AtLeast(9.5)), [3, 4, 5]);

    let mut long = task(6);
    long.fields.insert(COST, FieldValue::Duration(91));
    let test = Test::FieldCompares(COST, Comparison::MoreThan(90.0));
    let filter = Filter { conditions: vec![is(test)], ..Filter::default() };
    assert_eq!(query::filter(&[long], &filter, &context(&catalog)), [0], "in minutes");
}

#[test]
fn cap_filter_search__filter_keeps_parents_as_context() {
    let catalog = catalog();
    let mut tasks = vec![child(1, &[]), child(2, &[1]), child(3, &[2]), child(4, &[1]), task(5)];
    tasks[2].title = "Sonar".to_owned();
    let settings = ViewSettings {
        filter: Filter { text: "sonar".to_owned(), ..Filter::default() },
        ..everything()
    };
    let table = query::table(&tasks, &settings, &context(&catalog));
    assert_eq!(outline(&tasks, &table), ["1*", "-2*", "--3"]);
    assert_eq!(table.matches, 1);
}

#[test]
fn cap_table__subtasks_follow_their_parents() {
    let catalog = catalog();
    // 4 has two parents. 5's parent is not in the set.
    let tasks = [child(4, &[1, 2]), task(2), child(3, &[1]), task(1), child(5, &[99])];
    let table = query::table(&tasks, &everything(), &context(&catalog));
    assert_eq!(outline(&tasks, &table), ["1", "-3", "-4", "2", "-4", "5"]);

    let visible = |open: &[i64]| {
        let is_open = |row: &query::Row| open.contains(&tasks[row.task].id.0);
        table.visible(0..table.rows.len(), is_open)
    };
    assert_eq!(visible(&[]), [0, 3, 5]);
    assert_eq!(visible(&[2]), [0, 3, 4, 5]);
    assert!(table.has_children(0) && !table.has_children(1));
}

#[test]
fn tasks_in_a_circle_are_still_shown() {
    let catalog = catalog();
    let tasks = [child(1, &[2]), child(2, &[1]), child(3, &[3]), task(4)];
    let table = query::table(&tasks, &everything(), &context(&catalog));
    assert_eq!(outline(&tasks, &table), ["1", "-2", "3", "4"]);
}

#[test]
fn many_parents_do_not_multiply_without_limit() {
    let catalog = catalog();
    // Every task has the two before it as parents: more paths than atoms in a drone.
    let tasks: Vec<Task> = (1..=200).map(|id| child(id, &[id - 1, id - 2])).collect();
    let table = query::table(&tasks, &everything(), &context(&catalog));
    assert!(table.rows.len() < 1_000_000);
    let shown: HashSet<usize> = table.rows.iter().map(|row| row.task).collect();
    assert_eq!(shown.len(), tasks.len());
}

#[test]
fn deep_nesting_does_not_overflow_the_stack() {
    let catalog = catalog();
    let tasks: Vec<Task> = (1..=20_000).map(|id| child(id, &[id - 1])).collect();
    let table = query::table(&tasks, &everything(), &context(&catalog));
    assert_eq!(table.rows.last().map(|row| row.depth), Some(19_999));
}

#[test]
fn cap_table__sort_group_by_status_uses_workflow_order_and_first_level_counts() {
    let catalog = catalog();
    let mut tasks = vec![task(1), task(2), child(3, &[2]), task(4), task(5)];
    tasks[0].status = DONE;
    tasks[1].status = DOING;
    tasks[3].status = FOREIGN;
    tasks[4].status = model::StatusId(404);
    let settings = ViewSettings { group: Some(Property::Status), ..everything() };
    let table = query::table(&tasks, &settings, &context(&catalog));
    let sections: Vec<_> =
        table.sections.iter().map(|s| (s.label.title.as_str(), s.rows.clone(), s.count)).collect();
    assert_eq!(
        sections,
        [
            ("In progress", 0..2, 1),
            ("Done", 2..3, 1),
            ("Drafting", 3..4, 1),
            ("Unknown status", 4..5, 1),
        ]
    );

    let sort = Sort::By { property: Property::Status, descending: true };
    let table = query::table(&tasks, &ViewSettings { sort, ..settings }, &context(&catalog));
    let titles: Vec<_> = table.sections.iter().map(|s| s.label.title.as_str()).collect();
    assert_eq!(titles, ["Unknown status", "Drafting", "Done", "In progress"]);
}

#[test]
fn cap_table__sort_group_with_empty_values_last() {
    let catalog = catalog();
    let mut tasks: Vec<Task> = (1..=5).map(task).collect();
    for (task, cost) in tasks.iter_mut().zip([Some("10"), None, Some("9.5"), Some("-3"), None]) {
        if let Some(cost) = cost {
            task.fields.insert(COST, FieldValue::Number(cost.to_owned()));
        }
    }
    let sorted = |descending| {
        let mut indices: Vec<usize> = (0..5).collect();
        let sort = Sort::By { property: Property::Field(COST), descending };
        query::sort(&tasks, &mut indices, sort, &context(&catalog));
        ids(&tasks, &indices)
    };
    assert_eq!(sorted(false), [4, 3, 1, 2, 5]);
    assert_eq!(sorted(true), [1, 3, 4, 2, 5]);

    let groups = query::group(&tasks, &[0, 1, 2, 3, 4], Property::Field(COST), &context(&catalog));
    let titles: Vec<_> = groups.iter().map(|g| g.label.title.as_str()).collect();
    assert_eq!(titles, ["-3", "9.5", "10", "No value"]);
}

#[test]
fn a_task_is_in_the_group_of_each_assignee() {
    let catalog = catalog();
    let mut tasks: Vec<Task> = (1..=3).map(task).collect();
    tasks[0].assignees = vec![ContactId(4), ContactId(3)];
    tasks[1].assignees = vec![ContactId(2)];
    let groups = query::group(&tasks, &[0, 1, 2], Property::Assignees, &context(&catalog));
    let shown: Vec<_> =
        groups.iter().map(|g| (g.label.title.as_str(), g.tasks.as_slice())).collect();
    assert_eq!(
        shown,
        [
            ("anton Berg", &[0][..]),
            ("Émile Roy", &[1]),
            ("Zoe Park", &[0]),
            ("Nobody assigned", &[2]),
        ]
    );
}

#[test]
fn cap_board__columns_follow_the_workflow() {
    let catalog = catalog();
    let mut tasks: Vec<Task> = (1..=4).map(task).collect();
    tasks[1].status = DONE;
    tasks[2].status = FOREIGN;
    let columns = |settings: &ViewSettings| -> Vec<(String, usize)> {
        let board = query::board(&tasks, settings, None, &context(&catalog));
        board.into_iter().map(|g| (g.label.title, g.tasks.len())).collect()
    };
    let expected = [("New", 2), ("In progress", 0), ("On hold", 0), ("Done", 1), ("Canceled", 0)];
    let mut expected: Vec<_> = expected.map(|(name, n)| (name.to_owned(), n)).into();
    expected.push(("Drafting".to_owned(), 1));
    assert_eq!(columns(&everything()), expected);
    // Without completed tasks the column stays, so that a card can be dropped there.
    expected[3].1 = 0;
    assert_eq!(columns(&ViewSettings::default()), expected);

    let by_team = ViewSettings { group: Some(Property::Field(TEAM)), ..everything() };
    let titles: Vec<_> = columns(&by_team).into_iter().map(|(title, _)| title).collect();
    assert_eq!(titles, ["Sensors", "Hull", "Console", "No value"]);
}

#[test]
fn a_hidden_status_has_a_column_only_when_used() {
    let catalog = catalog();
    let mut tasks = vec![task(1)];
    tasks[0].status = RETIRED;
    let board = query::board(&tasks, &everything(), None, &context(&catalog));
    assert_eq!(board[2].label.key, Key::Status(RETIRED));
    assert_eq!(board[2].tasks, [0]);
}

#[test]
fn cap_my_work__groups_by_urgency_and_excludes_the_rest() {
    let catalog = catalog();
    let mut tasks: Vec<Task> = (1..=11).map(task).collect();
    for task in &mut tasks {
        task.assignees = vec![ContactId(2), ME];
    }
    let milestone = |offset| Schedule::Milestone { due: add_days(TODAY, offset).at(17, 0, 0, 0) };
    tasks[0].schedule = milestone(6);
    tasks[1].schedule = milestone(-1);
    tasks[2].schedule = milestone(7);
    tasks[3].schedule = milestone(0);
    tasks[4].schedule = milestone(1);
    tasks[6].status = DONE;
    tasks[7].status = CANCELED;
    tasks[8].assignees.clear();
    tasks[9].assignees = vec![ContactId(2)];
    tasks[10].status = ON_HOLD;
    let groups = query::my_work(&tasks, &Filter::default(), &context(&catalog));
    let shown: Vec<_> =
        groups.iter().map(|g| (g.label.title.as_str(), ids(&tasks, &g.tasks))).collect();
    assert_eq!(
        shown,
        [
            ("Overdue", vec![2]),
            ("Today", vec![4]),
            ("This week", vec![5, 1]),
            ("Later", vec![3]),
            ("No date", vec![6]),
        ]
    );
}

#[test]
fn a_patch_brings_a_set_up_to_date() {
    let link = |id, from, to| model::Link {
        id: model::LinkId(id),
        predecessor: TaskId(from),
        successor: TaskId(to),
        kind: model::LinkKind::FinishToStart,
        lag: 0,
    };
    let mut set = TaskSet {
        generation: 4,
        tasks: vec![task(1), task(2), task(3)],
        links: vec![link(1, 1, 2), link(2, 2, 3), link(3, 3, 1)],
    };
    let mut changed = task(1);
    changed.importance = Importance::High;
    set.apply(TaskPatch {
        generation: 5,
        present: vec![task(4), changed.clone()],
        absent: vec![TaskId(2)],
        links: vec![link(4, 4, 1)],
    });
    assert_eq!(set.tasks, [changed, task(3), task(4)]);
    assert_eq!(set.links, [link(4, 4, 1)]);
    assert_eq!(set.generation, 5);
}

#[test]
fn folder_walks_survive_cycles() {
    let catalog = catalog();
    assert_eq!(catalog.folders_under(FolderId(1)), [FolderId(1), FolderId(2), FolderId(3)]);
    assert_eq!(catalog.location(FolderId(2)), "Field Robotics / Harbor Drone");
    assert_eq!(catalog.workflow_of(FolderId(3)), Some(model::WorkflowId(1)));
}

fn any_property() -> impl Strategy<Value = Property> {
    prop::sample::select(PROPERTIES.to_vec())
}

fn has_value(task: &Task, property: Property) -> bool {
    match property {
        Property::Assignees => !task.assignees.is_empty(),
        Property::Start => task.schedule.start().is_some(),
        Property::Due => task.schedule.due().is_some(),
        Property::Duration => task.schedule.duration().is_some(),
        Property::Author => task.author.is_some(),
        Property::Completed => task.completed.is_some(),
        Property::Field(field) => task.fields.contains_key(&field),
        _ => true,
    }
}

proptest! {
    /// The same order whatever order the tasks arrive in, and also for any part of them. Together
    /// this means that the sort is a total order.
    #[test]
    fn sort_does_not_depend_on_the_input_order(
        seed in any::<u64>(),
        property in any_property(),
        descending in any::<bool>(),
        manual in any::<bool>(),
        shuffled in Just((0..80).collect::<Vec<usize>>()).prop_shuffle(),
        part in 0_usize..80,
    ) {
        let catalog = catalog();
        let cx = context(&catalog);
        let tasks = tasks(80, seed);
        let sort = if manual { Sort::Manual } else { Sort::By { property, descending } };
        let mut all: Vec<usize> = (0..80).collect();
        query::sort(&tasks, &mut all, sort, &cx);

        let mut some = shuffled[..part].to_vec();
        query::sort(&tasks, &mut some, sort, &cx);
        let expected: Vec<usize> = all.into_iter().filter(|i| shuffled[..part].contains(i)).collect();
        prop_assert_eq!(some, expected);
    }

    #[test]
    fn empty_values_are_last_and_equal_ones_keep_the_manual_order(
        seed in any::<u64>(),
        property in any_property(),
        descending in any::<bool>(),
    ) {
        let catalog = catalog();
        let cx = context(&catalog);
        let tasks = tasks(80, seed);
        let mut order: Vec<usize> = (0..80).collect();
        query::sort(&tasks, &mut order, Sort::By { property, descending }, &cx);
        prop_assert!(order.is_sorted_by_key(|&i| !has_value(&tasks[i], property)));

        let empty = order.iter().filter(|&&i| !has_value(&tasks[i], property));
        let by_rank = |i: &&usize| (std::cmp::Reverse(&tasks[**i].rank), tasks[**i].id);
        prop_assert!(empty.is_sorted_by_key(|i| by_rank(&i)));
        if property == Property::Importance {
            for level in [Importance::Low, Importance::Normal, Importance::High] {
                let same = order.iter().filter(|&&i| tasks[i].importance == level);
                prop_assert!(same.is_sorted_by_key(|i| by_rank(&i)));
            }
        }
    }

    #[test]
    fn ranks_compare_as_plain_text(ranks in prop::collection::vec("[0-9a-gA/~]{0,30}", 0..40)) {
        let catalog = catalog();
        let tasks: Vec<Task> = (0..).zip(&ranks).map(|(id, rank)| {
            let mut task = task(id);
            task.rank.clone_from(rank);
            task
        }).collect();
        let mut order: Vec<usize> = (0..tasks.len()).collect();
        query::sort(&tasks, &mut order, Sort::Manual, &context(&catalog));
        prop_assert!(order.is_sorted_by_key(|&i| (std::cmp::Reverse(&ranks[i]), i)));
    }

    #[test]
    fn numbers_and_dates_sort_by_value(seed in any::<u64>()) {
        let catalog = catalog();
        let cx = context(&catalog);
        let tasks = tasks(80, seed);
        let mut order: Vec<usize> = (0..80).collect();
        query::sort(&tasks, &mut order, by(Property::Due), &cx);
        prop_assert!(order.iter().filter_map(|&i| tasks[i].schedule.due()).is_sorted());
        query::sort(&tasks, &mut order, by(Property::Field(COST)), &cx);
        let costs = order.iter().filter_map(|&i| match tasks[i].fields.get(&COST) {
            Some(FieldValue::Number(text)) => text.parse::<f64>().ok(),
            _ => None,
        });
        prop_assert!(costs.is_sorted());
    }

    /// Every match has a row, nothing else is there except its parents, and the nesting is real.
    #[test]
    fn tables_show_exactly_the_matches_and_their_parents(
        seed in any::<u64>(),
        text in prop::sample::select(vec!["", "sonar", "elan 1", "nothing"]),
        group in prop::option::of(any_property()),
        show_completed in any::<bool>(),
    ) {
        let catalog = catalog();
        let cx = context(&catalog);
        let tasks = tasks(80, seed);
        let filter = Filter { text: text.to_owned(), ..Filter::default() };
        let settings = ViewSettings { filter: filter.clone(), group, show_completed, ..everything() };
        let table = query::table(&tasks, &settings, &cx);

        let expected: HashSet<usize> = query::filter(&tasks, &filter, &cx).into_iter()
            .filter(|&i| show_completed || ![DONE, CANCELED].contains(&tasks[i].status))
            .collect();
        let shown: HashSet<usize> =
            table.rows.iter().filter(|row| !row.context).map(|row| row.task).collect();
        prop_assert_eq!(table.matches, expected.len());
        prop_assert_eq!(shown, expected);

        for (at, row) in table.rows.iter().enumerate() {
            let below = &table.rows[at + 1..row.end];
            prop_assert!(below.iter().all(|r| r.depth > row.depth));
            prop_assert!(table.rows.get(row.end).is_none_or(|r| r.depth <= row.depth));
            prop_assert!(!row.context || below.iter().any(|r| !r.context));
            for direct in below.iter().filter(|r| r.depth == row.depth + 1) {
                prop_assert!(tasks[direct.task].parents.contains(&tasks[row.task].id));
            }
        }
        if group.is_some() {
            let mut at = 0;
            for section in &table.sections {
                prop_assert_eq!(section.rows.start, at);
                at = section.rows.end;
            }
            prop_assert_eq!(at, table.rows.len());
        }
    }
}

/// Keeps the calendar used by the test data honest.
#[test]
fn test_data_has_every_kind_of_task() {
    let tasks = tasks(200, 1);
    let count = |f: &dyn Fn(&Task) -> bool| tasks.iter().filter(|t| f(t)).count();
    assert!(count(&|t| t.parents.len() == 2) > 5);
    assert!(count(&|t| t.schedule.is_milestone()) > 5);
    assert!(count(&|t| t.schedule.span().is_none()) > 5);
    assert!(count(&|t| t.assignees.is_empty()) > 5);
    let calendar = WorkCalendar::default();
    let sound =
        |t: &Task| t.schedule.start().is_none_or(|day| calendar.days(false).is_working(day));
    assert_eq!(count(&sound), tasks.len());
}
