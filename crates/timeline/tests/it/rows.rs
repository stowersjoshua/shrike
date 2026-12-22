use std::sync::Arc;

use model::{
    Filter, Property, Schedule, Scope, Sort, Task, TaskId, TaskPatch, TaskSet, ViewSettings,
};
use proptest::prelude::*;
use timeline::{Item, Plan, Rows, Span};

use crate::fixture::{
    ACTIVE, AIRFRAME, DONE, NAVIGATION, ROOT, TaskExt, catalog, everything, harbor_drone, list,
    plan, planned, query, task,
};

/// Rows as an indented list. `+` is collapsed, `(…)` is there only for what is below it.
fn text(plan: &Plan, rows: &Rows) -> String {
    let line = |row: &timeline::Row| {
        let title = match row.item {
            Item::Folder(id) => plan.catalog().folders[&id].title.clone(),
            Item::Task(id) => plan.task(id).map_or_else(String::new, |t| t.title.clone()),
        };
        let title = if row.context { format!("({title})") } else { title };
        let mark = if row.collapsed { "+ " } else { "" };
        format!("{}{mark}{title}\n", "  ".repeat(usize::from(row.depth)))
    };
    rows.as_slice().iter().map(line).collect()
}

#[test]
fn folders_come_first_and_subtasks_are_indented() {
    let set = harbor_drone();
    let plan = plan(set.tasks, set.links);
    insta::assert_snapshot!(text(&plan, &list(&plan)));
}

#[test]
fn collapsing_hides_what_is_below_and_reports_the_change() {
    let set = harbor_drone();
    let plan = plan(set.tasks, set.links);
    let settings = everything();
    let query = query(Scope::Folder(ROOT), &settings);
    let mut rows = list(&plan);
    let navigation = rows.as_slice()[4];
    assert_eq!(navigation.item, Item::Folder(NAVIGATION));
    rows.set_collapsed(navigation.id, true);
    let splice = rows.refresh(&plan, &query);
    assert_eq!((splice.at, splice.removed, splice.inserted), (5, 3, 0));
    assert!(rows.as_slice()[4].collapsed);
    assert_eq!(rows.as_slice()[4].span, navigation.span);

    rows.collapse_all();
    rows.refresh(&plan, &query);
    assert_eq!(rows.len(), 4);
    rows.expand_all();
    rows.refresh(&plan, &query);
    assert_eq!(rows.as_slice(), list(&plan).as_slice());
}

#[test]
fn a_filter_keeps_the_way_to_each_match() {
    let set = harbor_drone();
    let plan = plan(set.tasks, set.links);
    let mut rows = Rows::new();
    let titled = |text: &str| ViewSettings {
        filter: Filter { text: text.into(), ..Filter::default() },
        ..everything()
    };
    rows.refresh(&plan, &query(Scope::Folder(ROOT), &titled("filter")));
    assert_eq!(text(&plan, &rows), "Navigation\n  (Sonar driver port)\n    Depth filter tuning\n");
    rows.refresh(&plan, &query(Scope::Folder(ROOT), &titled("nowhere")));
    assert!(rows.is_empty());
}

#[test]
fn cap_filter_search__filter_opens_collapsed_rows_that_hold_a_match() {
    let set = harbor_drone();
    let plan = plan(set.tasks, set.links);
    let mut rows = list(&plan);
    let show = |rows: &mut Rows, words: &str| {
        let filter = Filter { text: words.into(), ..Filter::default() };
        let settings = ViewSettings { filter, ..everything() };
        rows.refresh(&plan, &query(Scope::Folder(ROOT), &settings));
        text(&plan, rows)
    };
    rows.collapse_all();
    let collapsed = show(&mut rows, "");
    let found = "Navigation\n  (Sonar driver port)\n    Depth filter tuning\n";
    assert_eq!(show(&mut rows, "filter"), found);

    // Closed by hand it stays closed, until something else is searched.
    rows.set_collapsed(rows.as_slice()[0].id, true);
    assert_eq!(show(&mut rows, "filter"), "+ Navigation\n");
    assert_eq!(show(&mut rows, "depth filter"), found);

    // Without a filter everything is as the user left it.
    assert_eq!(show(&mut rows, ""), collapsed);
    rows.expand_all();
    let all = show(&mut rows, "");
    show(&mut rows, "filter");
    rows.collapse_all();
    assert_eq!(show(&mut rows, "filter"), "+ Navigation\n");
    assert_eq!(show(&mut rows, ""), all);
    assert_eq!(show(&mut rows, "filter"), found);
}

#[test]
fn completed_tasks_can_be_hidden() {
    let dates = planned((1, 4), (1, 8));
    let tasks = vec![
        task(1, "Done", dates).status(DONE),
        task(2, "Done, but not all of it", dates).status(DONE),
        task(3, "Left over", dates).below(&[2]),
    ];
    let plan = plan(tasks, Vec::new());
    let mut rows = Rows::new();
    let settings = ViewSettings { show_completed: false, ..everything() };
    rows.refresh(&plan, &query(Scope::Folder(ROOT), &settings));
    assert_eq!(text(&plan, &rows), "Airframe\n(Done, but not all of it)\n  Left over\n");
}

#[test]
fn a_subtask_is_not_repeated_beside_its_parent() {
    let dates = planned((1, 4), (1, 8));
    let mut below = task(2, "Part", dates).below(&[1]);
    below.folders = vec![AIRFRAME, NAVIGATION];
    let plan = plan(vec![task(1, "Whole", dates).within(AIRFRAME), below], Vec::new());
    assert_eq!(text(&plan, &list(&plan)), "Airframe\n  Whole\n    Part\nNavigation\n  Part\n");
}

#[test]
fn a_task_with_several_places_has_several_rows() {
    let dates = planned((1, 4), (1, 8));
    let mut both = task(3, "Shared", dates).below(&[1, 2]);
    both.folders = vec![AIRFRAME];
    let plan = plan(vec![task(1, "A", dates), task(2, "B", dates), both], Vec::new());
    let mut rows = list(&plan);
    assert_eq!(text(&plan, &rows), "Airframe\n  Shared\nA\n  Shared\nB\n  Shared\n");
    assert_eq!(rows.rows_of(TaskId(3)).collect::<Vec<_>>(), [1, 3, 5]);

    // Collapsing one place leaves the others open.
    rows.set_collapsed(rows.as_slice()[2].id, true);
    rows.refresh(&plan, &query(Scope::Folder(ROOT), &everything()));
    assert_eq!(text(&plan, &rows), "Airframe\n  Shared\n+ A\nB\n  Shared\n");
}

#[test]
fn every_task_is_listed_even_in_broken_data() {
    let dates = planned((1, 4), (1, 8));
    let tasks = vec![
        task(1, "Own parent", dates).below(&[1]),
        task(2, "Chicken", dates).below(&[3]),
        task(3, "Egg", dates).below(&[2]),
        task(4, "Parent elsewhere", dates).below(&[99]),
    ];
    let plan = plan(tasks, Vec::new());
    // The project is empty but still listed; the empty folder is not.
    assert_eq!(
        text(&plan, &list(&plan)),
        "Airframe\nOwn parent\nParent elsewhere\nChicken\n  Egg\n"
    );
}

#[test]
fn endless_nesting_is_cut_off() {
    let dates = planned((1, 4), (1, 8));
    // Each pair hangs below both tasks of the pair before it, which doubles the rows every time.
    let level = |n: i64| match n {
        0 => Vec::new(),
        n => vec![n * 2 - 1, n * 2],
    };
    let tasks = (0..40).flat_map(|n| {
        [1, 2].map(|k| {
            let task = task(n * 2 + k, "Pair", dates);
            if n == 0 { task } else { task.below(&level(n)) }
        })
    });
    let plan = plan(tasks.collect(), Vec::new());
    assert!(list(&plan).is_truncated());
}

#[test]
fn my_work_is_a_plain_list_with_subtasks() {
    let dates = planned((1, 4), (1, 8));
    let tasks = vec![
        task(1, "Mine", dates).within(AIRFRAME),
        task(2, "Part of mine", dates).below(&[1]),
        task(3, "Part of another", dates).below(&[50]),
    ];
    let plan = plan(tasks, Vec::new());
    let mut rows = Rows::new();
    rows.refresh(&plan, &query(Scope::MyWork, &everything()));
    assert_eq!(text(&plan, &rows), "Mine\n  Part of mine\nPart of another\n");
}

#[test]
fn spans_come_from_the_tasks_below() {
    let set = harbor_drone();
    let plan = plan(set.tasks, set.links);
    let rows = list(&plan);
    let dates = |row: usize| {
        let days = rows.as_slice()[row].span.map(Span::days);
        days.map(|d| format!("{} {}", d.first(), d.last()))
    };
    // The folders, then a task whose subtask ends later: it keeps its own dates.
    assert_eq!(dates(0).as_deref(), Some("2027-01-04 2027-01-29"));
    assert_eq!(dates(4).as_deref(), Some("2027-01-07 2027-01-28"));
    assert_eq!(dates(5).as_deref(), Some("2027-01-07 2027-01-20"));
    let inner = rows.as_slice()[5].inner.map(|d| d.last().to_string());
    assert_eq!(inner.as_deref(), Some("2027-01-22"));
    assert_eq!(rows.as_slice()[8].span, None);
}

fn any_task() -> impl Strategy<Value = Task> {
    let schedule = prop_oneof![
        Just(Schedule::UNSCHEDULED),
        (1..=20i8, 0..=8i8).prop_map(|(start, length)| planned((1, start), (1, start + length))),
    ];
    let folders = prop::sample::subsequence(vec![ROOT, AIRFRAME, NAVIGATION], 0..=2);
    let parents = prop::collection::vec(1..=12i64, 0..=2);
    (1..=12i64, "[a-c]{1,2}", schedule, folders, parents).prop_map(
        |(id, title, schedule, folders, parents)| {
            let mut task = task(id, &title, schedule).below(&parents).status(ACTIVE);
            task.folders = folders;
            task
        },
    )
}

proptest! {
    /// Patching must give the same list as starting over, and the splice must describe it.
    #[test]
    fn a_patched_list_equals_a_new_one(
        before in prop::collection::vec(any_task(), 0..12),
        present in prop::collection::vec(any_task(), 0..4),
        absent in prop::collection::vec(1..=12i64, 0..3),
        collapsed in prop::collection::vec(any::<prop::sample::Index>(), 0..3),
        filtered in any::<bool>(),
    ) {
        let text = if filtered { "b" } else { "" }.into();
        let settings = ViewSettings {
            filter: Filter { text, ..Filter::default() },
            sort: Sort::By { property: Property::Title, descending: false },
            ..everything()
        };
        let query = query(Scope::Folder(ROOT), &settings);
        let mut patched = Plan::new(
            TaskSet { generation: 1, tasks: before, links: Vec::new() },
            Arc::new(catalog()),
        );
        let mut rows = Rows::new();
        rows.refresh(&patched, &query);
        for index in collapsed {
            if !rows.is_empty() {
                let id = rows.as_slice()[index.index(rows.len())].id;
                rows.set_collapsed(id, true);
            }
        }
        rows.refresh(&patched, &query);
        let mut ids: Vec<_> = rows.as_slice().iter().map(|r| r.id).collect();

        let absent: Vec<TaskId> = absent
            .into_iter()
            .map(TaskId)
            .filter(|id| present.iter().all(|t| t.id != *id))
            .collect();
        patched.apply(TaskPatch { generation: 2, present, absent, links: Vec::new() });
        let mut fresh = rows.clone();
        let splice = rows.refresh(&patched, &query);

        let set = TaskSet { generation: 2, tasks: patched.tasks().to_vec(), links: Vec::new() };
        let rebuilt = Plan::new(set, Arc::new(catalog()));
        fresh.refresh(&rebuilt, &query);
        prop_assert_eq!(rows.as_slice(), fresh.as_slice());

        let new: Vec<_> = rows.as_slice().iter().map(|r| r.id).collect();
        let inserted = new[splice.at..splice.at + splice.inserted].iter().copied();
        ids.splice(splice.at..splice.at + splice.removed, inserted);
        prop_assert_eq!(&ids, &new);
        ids.sort_unstable();
        ids.dedup();
        prop_assert_eq!(ids.len(), new.len(), "row ids are unique");

        let listed = |t: &&Task| rows.rows_of(t.id).next().is_some();
        let expected = !filtered && rows.as_slice().iter().all(|r| !r.collapsed);
        prop_assert!(!expected || patched.tasks().iter().all(|t| listed(&t)));
    }
}
