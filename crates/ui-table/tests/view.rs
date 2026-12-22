//! The table and My Work as the user meets them, in a real window.
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

mod support;

use std::cell::RefCell;
use std::rc::Rc;

use demo::known::{folders, people, statuses};
use gtk::prelude::*;
use jiff::civil::date;
use model::limits::Limit;
use model::{
    Backend, Condition, Edit, FieldId, Property, Schedule, Scope, Sort, StatusGroup, TaskId, Test,
};
use support::{Stage, in_compositor, settle, visit, wait_until};
use ui_kit::{ViewKind, describe};

/// The name and the count of a heading.
fn counted(row: &str) -> Option<(&str, usize)> {
    let (name, count) = row.rsplit_once(", ")?;
    Some((name, count.parse().ok()?))
}

#[test]
fn cap_table__columns_show_the_usual_ones_and_the_fields_of_the_folder() {
    in_compositor("cap_table__columns_show_the_usual_ones_and_the_fields_of_the_folder", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        let columns: Vec<_> =
            stage.parts().into_iter().filter(|p| p.0 == "column").map(|p| p.1).collect();
        assert_eq!(
            columns,
            ["Title", "Status", "Assignee", "Start", "Due", "Days", "Importance", "Subsystem"]
        );
        assert_eq!(stage.state("status", "Shoreline drift model").as_deref(), Some("In Review"));
        let field = stage.state("field", "Shoreline drift model / Subsystem");
        assert_eq!(field.as_deref(), Some("Sensors"));
    });
}

#[test]
fn cap_table__sort_group_by_any_column_with_empty_values_last() {
    in_compositor("cap_table__sort_group_by_any_column_with_empty_values_last", || {
        let stage = Stage::folder(ViewKind::Table, folders::ESTUARY_MAPPER);
        stage.run("collapse-all");
        let top = |stage: &Stage| -> Vec<String> {
            let rows = stage.rows();
            rows.into_iter().filter(|row| row != "Add a task").collect()
        };
        let due = |title: &String| {
            let id = stage.task(title);
            stage.cx.data.task(id).and_then(|task| task.schedule.due())
        };
        for descending in [false, true] {
            let sort = Sort::By { property: Property::Due, descending };
            stage.cx.options.update(|settings| settings.sort = sort);
            settle();
            let dates: Vec<_> = top(&stage).iter().map(due).collect();
            assert!(dates.len() > 5);
            let known: Vec<_> = dates.iter().flatten().copied().collect();
            assert!(dates[..known.len()].iter().all(Option::is_some), "{dates:?}");
            assert!(known.is_sorted_by(|a, b| if descending { a >= b } else { a <= b }));
        }

        stage.cx.options.update(|settings| settings.group = Some(Property::Assignees));
        settle();
        // First the subtasks, then the groups.
        stage.run("collapse-all");
        stage.run("collapse-all");
        let rows = stage.rows();
        let headings: Vec<_> = rows.iter().filter_map(|row| counted(row)).map(|(n, _)| n).collect();
        assert!(headings.len() > 3, "{headings:?}");
        assert_eq!(headings.last(), Some(&"Nobody assigned"), "{rows:?}");
    });
}

#[test]
fn cap_table__inline_edit_shows_the_new_title_at_once() {
    in_compositor("cap_table__inline_edit_shows_the_new_title_at_once", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        let id = stage.task("Shoreline drift model");
        stage.cx.selection.select_only(id);
        settle();
        stage.run("edit-cell");
        let entry = stage.named("cell-editor").and_downcast::<gtk::Text>().expect("an entry");
        assert!(entry.is_focus());
        assert_eq!(entry.text(), "Shoreline drift model");
        entry.set_text("Shoreline model");
        entry.emit_activate();
        settle();
        assert!(stage.rows().contains(&"Shoreline model".to_owned()));
        assert!(stage.named("cell-editor").is_none());
        assert_eq!(stage.cx.edits.can_undo().as_deref(), Some("Title changed"));
    });
}

#[test]
fn cap_table__subtasks_appear_indented_when_expanded() {
    in_compositor("cap_table__subtasks_appear_indented_when_expanded", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        stage.run("collapse-all");
        assert!(!stage.rows().contains(&"Water-ingress test".to_owned()));
        assert_eq!(stage.state("arrow", "Airframe").as_deref(), Some("closed"));
        stage.run("expand-all");
        let rows = stage.rows();
        let parent = rows.iter().position(|row| row == "Sonar driver port").expect("the parent");
        assert_eq!(rows[parent + 1], "Depth filter tuning");
        let arrow = |title: &str| {
            let parts = stage.parts();
            parts.iter().find(|part| part.0 == "arrow" && part.1 == title).map(|part| part.3)
        };
        // Subtasks with subtasks of their own show how far each level is indented.
        assert!(arrow("Sonar driver port") > arrow("Navigation"));
    });
}

#[test]
fn cap_filter_search__filter_opens_collapsed_rows_that_hold_a_match() {
    in_compositor("cap_filter_search__filter_opens_collapsed_rows_that_hold_a_match", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        let search = |text: &str| {
            stage.cx.options.update(|settings| settings.filter.text = text.to_owned());
            settle();
        };
        stage.run("collapse-all");
        let collapsed = stage.rows();
        assert!(!collapsed.contains(&"Depth filter tuning".to_owned()));
        search("depth filter");
        let found = ["Navigation", "Sonar driver port", "Depth filter tuning"];
        assert!(stage.rows().starts_with(&found.map(str::to_owned)), "{:?}", stage.rows());
        assert_eq!(stage.state("arrow", "Navigation").as_deref(), Some("open"));

        // Closed by hand it stays closed, until something else is searched.
        let navigation = stage.task("Navigation");
        stage.cx.selection.select_only(navigation);
        settle();
        stage.run("collapse-all");
        assert_eq!(stage.state("arrow", "Navigation").as_deref(), Some("closed"));
        search("depth");
        assert!(stage.rows().contains(&"Depth filter tuning".to_owned()), "{:?}", stage.rows());

        // Without a filter everything is as the user left it.
        search("");
        assert_eq!(stage.rows(), collapsed);
        stage.run("expand-all");
        let all = stage.rows();
        search("depth filter");
        stage.run("collapse-all");
        search("");
        assert_eq!(stage.rows(), all);

        // The same for groups.
        stage.cx.options.update(|settings| settings.group = Some(Property::Status));
        settle();
        stage.run("collapse-all");
        stage.run("collapse-all");
        let collapsed = stage.rows();
        assert!(collapsed.iter().all(|row| counted(row).is_some()), "{collapsed:?}");
        search("depth filter");
        assert!(stage.rows().contains(&"Depth filter tuning".to_owned()), "{:?}", stage.rows());
        search("");
        assert_eq!(stage.rows(), collapsed);
    });
}

#[test]
fn cap_my_work__groups_everything_of_mine_by_urgency() {
    in_compositor("cap_my_work__groups_everything_of_mine_by_urgency", || {
        let stage = Stage::new(ViewKind::MyWork, 0);
        stage.open(Scope::MyWork);
        let catalog = stage.cx.data.catalog();
        let tasks: Vec<_> = stage.rows().into_iter().filter(|row| counted(row).is_none()).collect();
        assert!(tasks.len() > 5);
        for title in tasks.iter().filter(|title| *title != "Add a task") {
            let task = stage.cx.data.task(stage.task(title)).expect("it is listed");
            assert!(task.assignees.contains(&people::RAVI), "{title}");
            assert_eq!(catalog.status_group(task.status), StatusGroup::Active, "{title}");
        }

        stage.run("collapse-all");
        let rows = stage.rows();
        let headings: Vec<_> = rows.iter().filter_map(|row| counted(row)).collect();
        let names: Vec<_> = headings.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, ["Overdue", "Today", "This week", "Later", "No date"]);
        // Everything that is mine and open is in one of the groups.
        let set = stage.cx.data.tasks();
        let mine = set.tasks.iter().filter(|task| {
            task.assignees.contains(&people::RAVI)
                && catalog.status_group(task.status) == StatusGroup::Active
        });
        assert_eq!(headings.iter().map(|(_, count)| count).sum::<usize>(), mine.count());
    });
}

#[test]
fn cap_my_work__excludes_what_is_completed_canceled_or_not_mine_any_more() {
    in_compositor("cap_my_work__excludes_what_is_completed_canceled_or_not_mine_any_more", || {
        let stage = Stage::new(ViewKind::MyWork, 0);
        stage.open(Scope::MyWork);
        let titles =
            ["Outlier filter", "Alert when a boat stops reporting", "Expenses for December"];
        let [done, canceled, given_away] = titles.map(|title| stage.task(title));
        let listed = |title: &str| stage.rows().iter().any(|row| row == title);
        assert!(titles.iter().all(|title| listed(title)));
        for edit in [
            Edit::SetStatus(done, statuses::DONE),
            Edit::SetStatus(canceled, statuses::CANCELED),
            Edit::RemoveAssignee(given_away, people::RAVI),
        ] {
            stage.backend.colleague(people::THEO, &edit).expect("allowed");
        }
        settle();
        assert!(!titles.iter().any(|title| listed(title)), "{:?}", stage.rows());
    });
}

#[test]
fn completing_a_task_in_my_work_moves_on_to_the_next() {
    in_compositor("completing_a_task_in_my_work_moves_on_to_the_next", || {
        let stage = Stage::new(ViewKind::MyWork, 0);
        stage.open(Scope::MyWork);
        let (first, second) =
            (stage.task("Outlier filter"), stage.task("Write down the packet format"));
        stage.cx.selection.select_only(first);
        settle();
        stage.run("complete");
        assert!(!stage.rows().contains(&"Outlier filter".to_owned()));
        assert_eq!(stage.cx.selection.cursor(), Some(second));
        // Nothing is selected that the user did not choose.
        assert_eq!(stage.cx.selection.ids(), []);
        stage.cx.edits.undo();
        settle();
        assert!(stage.rows().contains(&"Outlier filter".to_owned()));
    });
}

#[test]
fn cap_bulk_edit__apply_moves_250_tasks_in_one_step_and_lists_failures() {
    in_compositor("cap_bulk_edit__apply_moves_250_tasks_in_one_step_and_lists_failures", || {
        let stage = {
            let sending = demo::Sending::OnRequest;
            let options = demo::Options { sending, ..demo::Options::default() };
            Stage::with(ViewKind::Table, 400, options)
        };
        stage.open(Scope::Folder(folders::GENERATED));
        let schedules = |stage: &Stage| -> Vec<Schedule> {
            let ids = stage.cx.selection.ids();
            ids.iter().filter_map(|id| stage.cx.data.task(*id)).map(|t| t.schedule).collect()
        };
        stage.run("select-all");
        let mut ids = stage.cx.selection.ids();
        ids.retain(|id| stage.cx.data.task(*id).is_some_and(|task| task.schedule.due().is_some()));
        ids.truncate(250);
        assert_eq!(ids.len(), 250);
        let refused = ids[7];
        stage.backend.refuse_when(move |edit| {
            (edit.task() == Some(refused)).then(|| "This task is locked".to_owned())
        });
        let problems = stage.cx.data.attention();
        stage.cx.selection.set(ids.clone(), Some(ids[0]));
        settle();
        assert!(stage.named("bulk-bar").is_some_and(|bar| bar.is_mapped()));
        let before = schedules(&stage);
        stage.run("move-dates");
        shift_by(&stage, "3");
        wait_until("something changes", || schedules(&stage) != before);
        let after = schedules(&stage);
        let moved = before.iter().zip(&after).filter(|(a, b)| a != b).count();
        assert_eq!(moved, 250, "all change at once, also the one that will be refused");
        stage.backend.send_now();
        wait_until("the refusal is known", || stage.cx.data.attention() > problems);
        assert_eq!(stage.cx.data.attention(), problems + 1);
        stage.cx.edits.undo();
        settle();
        assert_eq!(schedules(&stage), before, "one step back");
    });
}

#[test]
fn a_change_from_elsewhere_keeps_the_position_and_what_is_typed() {
    in_compositor("a_change_from_elsewhere_keeps_the_position_and_what_is_typed", || {
        let stage = Stage::new(ViewKind::Table, 1000);
        stage.open(Scope::Folder(folders::GENERATED));
        let scroller = stage.scroller();
        scroller.set_value(4000.0);
        settle();
        // The row in the middle: its neighbors must not move either.
        let rows = stage.rows();
        let title = rows[rows.len() / 2].clone();
        let id = stage.task(&title);
        let place = |stage: &Stage| {
            let mut y = None;
            visit(stage.view.widget().upcast_ref(), &mut |widget| {
                if widget.css_name() == "table-row"
                    && ui_kit::describe::label(widget).as_ref() == Some(&title)
                {
                    y = widget.compute_bounds(&stage.window).map(|bounds| bounds.y());
                }
            });
            y
        };
        stage.cx.selection.select_only(id);
        settle();
        stage.run("edit-cell");
        let entry = stage.named("cell-editor").and_downcast::<gtk::Text>().expect("an entry");
        entry.set_text("Half a sen");
        settle();
        let at = place(&stage).expect("it is on screen");

        // Someone deletes tasks above, adds one, and changes the task that is being renamed.
        let above: Vec<_> = {
            let set = stage.cx.data.tasks();
            let children: Vec<_> = set.tasks.iter().flat_map(|task| task.parents.clone()).collect();
            let top = stage.view.position().y;
            assert!(top > 0.0);
            let leaf = |task: &&model::Task| !children.contains(&task.id) && task.id != id;
            let leaves = set.tasks.iter().filter(leaf).map(|task| task.id);
            leaves.take(5).collect()
        };
        for task in above {
            stage.backend.colleague(people::THEO, &Edit::DeleteTask(task)).expect("allowed");
        }
        let change = Edit::SetImportance(id, model::Importance::High);
        stage.backend.colleague(people::THEO, &change).expect("allowed");
        settle();
        assert_eq!(place(&stage), Some(at), "the row stays where it was");
        assert_eq!(entry.text(), "Half a sen");
        assert!(entry.is_mapped() && entry.is_focus());
        assert_eq!(stage.state("importance", &title).as_deref(), Some("High"));
    });
}

#[test]
fn unchanged_text_does_not_undo_what_a_colleague_typed() {
    in_compositor("unchanged_text_does_not_undo_what_a_colleague_typed", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        let id = stage.task("Shoreline drift model");
        stage.cx.selection.select_only(id);
        settle();
        stage.run("edit-cell");
        let entry = stage.named("cell-editor").and_downcast::<gtk::Text>().expect("an entry");
        let change = Edit::SetTitle(id, "Drift model, second try".into());
        stage.backend.colleague(people::THEO, &change).expect("allowed");
        settle();
        entry.emit_activate();
        settle();
        assert!(stage.rows().contains(&"Drift model, second try".to_owned()));
        assert_eq!(stage.cx.edits.can_undo(), None);
    });
}

/// Fills in the popover of "Move the dates".
#[expect(clippy::expect_used, reason = "a helper that fails is a failed test")]
fn shift_by(stage: &Stage, days: &str) {
    let mut entry = None;
    visit(stage.window.upcast_ref(), &mut |widget| {
        if ui_kit::describe::label(widget).as_deref() == Some("Working days to move by") {
            entry = widget.clone().downcast::<gtk::Entry>().ok();
        }
    });
    let entry = entry.expect("a field for the days");
    entry.set_text(days);
    entry.emit_activate();
}

/// Opens the entry on the title of a task and types something else.
#[expect(clippy::expect_used, reason = "a helper that fails is a failed test")]
fn retitle(stage: &Stage, id: TaskId, text: &str) -> gtk::Text {
    stage.cx.selection.select_only(id);
    settle();
    stage.run("edit-cell");
    let entry = stage.named("cell-editor").and_downcast::<gtk::Text>().expect("an entry");
    entry.set_text(text);
    entry
}

/// A task as it is stored, also one that is not in the scope.
fn stored(stage: &Stage, id: TaskId) -> Option<model::Task> {
    let task = Rc::new(RefCell::new(None));
    let reply = stage.backend.detail(id);
    gtk::glib::spawn_future_local({
        let task = task.clone();
        async move {
            task.replace(Some(reply.await.ok().map(|detail| detail.task)));
        }
    });
    wait_until("the task is read", || task.borrow().is_some());
    task.take().flatten()
}

fn stored_title(stage: &Stage, id: TaskId) -> String {
    stored(stage, id).map(|task| task.title).unwrap_or_default()
}

#[test]
fn cap_table__inline_edit_is_stored_when_the_folder_changes() {
    in_compositor("cap_table__inline_edit_is_stored_when_the_folder_changes", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        let id = stage.task("Shoreline drift model");
        retitle(&stage, id, "Shoreline model");
        stage.open(Scope::Folder(folders::ESTUARY_MAPPER));
        assert_eq!(stored_title(&stage, id), "Shoreline model");
        assert!(stage.named("cell-editor").is_none());
    });
}

#[test]
fn cap_table__inline_edit_is_stored_when_another_cell_opens() {
    in_compositor("cap_table__inline_edit_is_stored_when_another_cell_opens", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        let id = stage.task("Shoreline drift model");
        retitle(&stage, id, "Shoreline model");
        // At once, before the entry notices that it lost the focus.
        stage.cx.selection.select_only(stage.task("Sonar driver port"));
        stage.run("edit-cell");
        settle();
        assert_eq!(stored_title(&stage, id), "Shoreline model");
    });
}

#[test]
fn cap_table__inline_edit_is_stored_when_the_window_closes() {
    in_compositor("cap_table__inline_edit_is_stored_when_the_window_closes", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        let id = stage.task("Shoreline drift model");
        retitle(&stage, id, "Shoreline model");
        stage.window.close();
        // Nothing runs anymore after the last window.
        assert_eq!(stored_title(&stage, id), "Shoreline model");
    });
}

#[test]
fn cap_bulk_edit__apply_moves_the_dates_that_a_task_has_by_now() {
    in_compositor("cap_bulk_edit__apply_moves_the_dates_that_a_task_has_by_now", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        let id = stage.task("Shoreline drift model");
        let calendar = stage.cx.data.catalog().calendar.clone();
        let schedule = || stage.cx.data.task(id).expect("it is listed").schedule;
        let theirs = calendar.move_by(schedule(), 10);
        stage.cx.selection.select_only(id);
        settle();
        stage.run("move-dates");
        // Someone moves the task while the user thinks about it.
        stage.backend.colleague(people::THEO, &Edit::SetSchedule(id, theirs)).expect("allowed");
        settle();
        shift_by(&stage, "1");
        settle();
        assert_eq!(schedule(), calendar.move_by(theirs, 1));
    });
}

#[test]
fn moving_dates_too_far_says_why_and_moves_nothing() {
    in_compositor("moving_dates_too_far_says_why_and_moves_nothing", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        let id = stage.task("Shoreline drift model");
        let last_days = Schedule::Milestone { due: date(2099, 12, 30).at(17, 0, 0, 0) };
        let edit = Edit::SetSchedule(id, last_days);
        stage.backend.colleague(people::THEO, &edit).expect("allowed");
        settle();
        let schedule = || stage.cx.data.task(id).expect("it is listed").schedule;
        assert_eq!(schedule(), last_days);
        stage.cx.selection.select_only(id);
        settle();
        stage.run("move-dates");
        for (typed, reason) in [
            ("9999999", Limit::Longest.text()),
            ("5", Limit::Last.text()),
            ("soon", "Not a number of whole working days"),
        ] {
            shift_by(&stage, typed);
            settle();
            assert!(is_said(&stage, reason), "{typed}");
        }
        assert_eq!(schedule(), last_days);
        // Once it is corrected, there is only the hint again.
        shift_by(&stage, "-1");
        settle();
        assert_eq!(schedule(), stage.cx.data.catalog().calendar.move_by(last_days, -1));
    });
}

/// Whether a line of text on screen begins with this.
fn is_said(stage: &Stage, text: &str) -> bool {
    let mut found = false;
    visit(stage.window.upcast_ref(), &mut |widget| {
        let label = widget.downcast_ref::<gtk::Label>().filter(|label| label.is_mapped());
        found |= label.is_some_and(|label| label.text().starts_with(text));
    });
    found
}

#[test]
fn a_new_task_stays_where_it_was_typed() {
    in_compositor("a_new_task_stays_where_it_was_typed", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        stage.run("collapse-all");
        let before = stage.rows();
        stage.run("add-here");
        let entry = stage.named("cell-editor").and_downcast::<gtk::Text>().expect("an entry");
        for title in ["Order spare seals", "Call the yard"] {
            entry.set_text(title);
            entry.emit_activate();
            settle();
        }
        let mut wanted = before.clone();
        let end = wanted.len() - 1;
        wanted.splice(end..end, ["Order spare seals".into(), "Call the yard".into()]);
        assert_eq!(stage.rows(), wanted);
        // Creating and placing is one step.
        stage.cx.edits.undo();
        settle();
        wanted.remove(end + 1);
        assert_eq!(stage.rows(), wanted);
        stage.cx.edits.redo();
        settle();
        wanted.insert(end + 1, "Call the yard".into());
        assert_eq!(stage.rows(), wanted);
    });
}

#[test]
fn a_half_typed_task_waits_in_the_folder_it_was_typed_in() {
    in_compositor("a_half_typed_task_waits_in_the_folder_it_was_typed_in", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        let type_here = |text: Option<&str>| {
            stage.run("add-here");
            let entry = stage.named("cell-editor").and_downcast::<gtk::Text>().expect("an entry");
            let before = entry.text();
            entry.set_text(text.unwrap_or(&before));
            before
        };
        type_here(Some("Order spare seals"));
        stage.open(Scope::Folder(folders::ESTUARY_MAPPER));
        assert_eq!(type_here(None), "");
        stage.open(Scope::Folder(folders::HARBOR_DRONE));
        assert_eq!(type_here(None), "Order spare seals");
    });
}

#[test]
fn cap_table__inline_edit_of_new_tasks_waits_over_a_restart() {
    in_compositor("cap_table__inline_edit_of_new_tasks_waits_over_a_restart", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        let by_status = |stage: &Stage| {
            stage.cx.options.update(|settings| settings.group = Some(Property::Status));
            settle();
        };
        // In the group of this task.
        let entry_at = |stage: &Stage, title: &str| {
            stage.cx.selection.select_only(stage.task(title));
            settle();
            stage.run("add-here");
            stage.named("cell-editor").and_downcast::<gtk::Text>().expect("an entry")
        };
        let (backlog, ready) = ("Certification paperwork", "Pilot readiness review");
        by_status(&stage);
        entry_at(&stage, backlog).set_text("Ask the insurer");
        entry_at(&stage, ready).set_text("Order spare seals");

        // The entry is still open when the window closes.
        let stage = stage.again(ViewKind::Table);
        stage.open(Scope::Folder(folders::ESTUARY_MAPPER));
        by_status(&stage);
        assert!(!stage.rows().contains(&"Order spare seals".to_owned()), "another folder");
        stage.open(Scope::Folder(folders::HARBOR_DRONE));
        wait_until("they are back", || stage.rows().contains(&"Ask the insurer".to_owned()));
        assert_eq!(entry_at(&stage, backlog).text(), "Ask the insurer");
        let entry = entry_at(&stage, ready);
        assert_eq!(entry.text(), "Order spare seals");
        entry.emit_activate();
        settle();
        assert!(stage.cx.data.tasks().tasks.iter().any(|task| task.title == "Order spare seals"));

        // What was created is not brought back, the other one is.
        let stage = stage.again(ViewKind::Table);
        stage.open(Scope::Folder(folders::HARBOR_DRONE));
        by_status(&stage);
        wait_until("it is back", || stage.rows().contains(&"Ask the insurer".to_owned()));
        assert_eq!(entry_at(&stage, ready).text(), "");
    });
}

#[test]
fn cap_bulk_edit__apply_leaves_every_task_in_a_folder() {
    in_compositor("cap_bulk_edit__apply_leaves_every_task_in_a_folder", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        let ids = ["Airframe", "Navigation"].map(|title| stage.task(title));
        let homes = || ids.map(|id| stored(&stage, id).expect("a task").folders);
        let before = homes();
        assert!(before.iter().all(|homes| *homes == [folders::HARBOR_DRONE]));
        stage.cx.selection.set(ids.into(), Some(ids[0]));
        settle();
        // The folder they are in is the first entry. What is chosen counts when the picker closes.
        let choose = |entries: &[u32]| {
            let button = stage.named("bulk-location").and_downcast::<gtk::Button>();
            button.expect("a button").emit_clicked();
            settle();
            let picker = stage.choose(entries[0]);
            entries[1..].iter().for_each(|at| drop(stage.choose(*at)));
            picker.popdown();
            settle();
        };
        choose(&[0]);
        assert_eq!(homes(), before, "it is their only one");
        assert_eq!(stage.cx.edits.can_undo(), None);
        choose(&[0, 1]);
        let after = homes();
        assert_eq!(after[0], after[1]);
        assert_eq!(after[0].len(), 1);
        assert_ne!(after[0], [folders::HARBOR_DRONE]);
    });
}

#[test]
fn commands_are_enabled_if_one_of_the_tasks_would_change() {
    in_compositor("commands_are_enabled_if_one_of_the_tasks_would_change", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        let (done, open) = (stage.task("Airframe"), stage.task("Navigation"));
        let select = |ids: &[TaskId]| stage.cx.selection.set(ids.to_vec(), ids.first().copied());
        let change = |edit| stage.backend.colleague(people::THEO, &edit).expect("allowed");
        change(Edit::SetStatus(done, statuses::DONE));
        change(Edit::SetSchedule(done, Schedule::UNSCHEDULED));
        settle();
        for command in ["complete", "move-dates"] {
            select(&[done]);
            assert!(!stage.is_enabled(command), "{command} would do nothing");
            select(&[done, open]);
            assert!(stage.is_enabled(command), "{command} for one of the two");
        }
        select(&[]);
        for command in ["complete", "move-dates", "copy-tasks", "copy-links", "delete-tasks"] {
            assert!(!stage.is_enabled(command), "{command} without a task");
        }
    });
}

#[test]
fn a_refused_new_task_keeps_its_text() {
    in_compositor("a_refused_new_task_keeps_its_text", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        stage.run("add-here");
        let entry = stage.named("cell-editor").and_downcast::<gtk::Text>().expect("an entry");
        entry.set_text("Order spare seals");
        entry.emit_activate();
        settle();
        assert!(stage.rows().contains(&"Order spare seals".to_owned()));
        assert_eq!(entry.text(), "", "ready for the next one");
        entry.set_text("Not sent yet");
        // The focus goes elsewhere: nothing is created, and nothing is lost.
        GtkWindowExt::set_focus(&stage.window, None::<&gtk::Widget>);
        settle();
        assert!(stage.rows().contains(&"Not sent yet".to_owned()));
        assert!(!stage.cx.data.tasks().tasks.iter().any(|task| task.title == "Not sent yet"));
        stage.run("add-here");
        let entry = stage.named("cell-editor").and_downcast::<gtk::Text>().expect("an entry");
        assert_eq!(entry.text(), "Not sent yet");
    });
}

#[test]
fn tasks_hidden_by_a_filter_are_not_selected_any_more() {
    in_compositor("tasks_hidden_by_a_filter_are_not_selected_any_more", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        stage.run("select-all");
        assert!(stage.cx.selection.len() > 10);
        stage.cx.options.update(|settings| {
            let test = Test::AssignedTo(vec![people::RAVI]);
            settings.filter.conditions.push(Condition { negate: false, test });
        });
        settle();
        let ids = stage.cx.selection.ids();
        let rows = stage.rows();
        let title = |id| stage.cx.data.task(id).map(|task| task.title).unwrap_or_default();
        assert!(!ids.is_empty());
        assert!(ids.iter().all(|id| rows.contains(&title(*id))), "{rows:?}");
    });
}

#[test]
fn columns_can_be_hidden_moved_and_widened_by_keyboard() {
    in_compositor("columns_can_be_hidden_moved_and_widened_by_keyboard", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        let names = |stage: &Stage| -> Vec<String> {
            stage.parts().into_iter().filter(|p| p.0 == "column").map(|p| p.1).collect()
        };
        let subsystem = Property::Field(FieldId(1));
        stage.cx.options.update(|settings| {
            settings.columns = vec![
                (Property::Title, 300),
                (Property::Status, 130),
                (subsystem, 120),
                (Property::Due, 90),
            ];
        });
        settle();
        assert_eq!(names(&stage), ["Title", "Status", "Subsystem", "Due"]);
        // The title is never hidden, whatever is asked for.
        stage.run("hide-column");
        assert_eq!(names(&stage).len(), 4);
        stage.run("column-wider");
        assert_eq!(stage.cx.options.get().columns[0], (Property::Title, 320));
    });
}

#[test]
fn a_hidden_view_waits_until_it_is_shown() {
    in_compositor("a_hidden_view_waits_until_it_is_shown", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        stage.view.set_visible(false);
        let id = stage.task("Shoreline drift model");
        let change = Edit::SetTitle(id, "Changed in the background".into());
        stage.backend.colleague(people::THEO, &change).expect("allowed");
        settle();
        assert!(!stage.rows().contains(&"Changed in the background".to_owned()));
        stage.view.set_visible(true);
        settle();
        assert!(stage.rows().contains(&"Changed in the background".to_owned()));
        // Keeps the trait in use, so that the import says what the stage needs.
        assert!(stage.backend.catalog().folders.contains_key(&folders::HARBOR_DRONE));
    });
}

#[test]
fn a_click_on_the_lowest_row_is_not_taken_by_the_sideways_scroll_bar() {
    in_compositor("a_click_on_the_lowest_row_is_not_taken_by_the_sideways_scroll_bar", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        // Before there is room for a few only.
        let listed = stage.rows();
        let widget = stage.view.widget();
        // Not wide enough for the columns, and room for a few rows.
        widget.set_margin_end(stage.window.width() - 500);
        widget.set_margin_bottom(stage.window.height() - 263);
        settle();
        let mut bar = None;
        visit(widget.upcast_ref(), &mut |widget| {
            if let Some(scroller) = widget.downcast_ref::<gtk::ScrolledWindow>() {
                bar.get_or_insert_with(|| scroller.hscrollbar());
            }
        });
        let bar = bar.expect("a scroll bar");
        let mut tasks = stage.cx.data.tasks().tasks.clone();
        tasks.retain(|task| listed.iter().any(|row| row.contains(&task.title)));
        assert!(tasks.len() > 12);
        let mut lowest = 0.0_f32;
        for hovering in [false, true] {
            if hovering {
                // GTK does this when the pointer comes near.
                bar.add_css_class("hovering");
                settle();
            }
            for task in &tasks[..12] {
                stage.cx.selection.select_only(task.id);
                stage.view.focus();
                settle();
                let mut row = None;
                visit(widget.upcast_ref(), &mut |widget| {
                    if widget.css_name() == "table-row"
                        && widget.is_child_visible()
                        && describe::label(widget).is_some_and(|label| label.contains(&task.title))
                    {
                        row = widget.compute_bounds(&stage.window);
                    }
                });
                let row = row.expect(&task.title);
                lowest = lowest.max(row.y() + row.height());
                for y in [row.y() + 1.0, row.center().y(), row.y() + row.height() - 1.0] {
                    let flags = gtk::PickFlags::DEFAULT;
                    let at = stage.window.pick(200.0, f64::from(y), flags).expect("something");
                    let taken = at == bar || at.is_ancestor(&bar);
                    assert!(!taken, "{} at {y}, hovering: {hovering}", task.title);
                }
            }
        }
        assert!(lowest > 240.0, "one of them was the lowest on screen: {lowest}");
    });
}
