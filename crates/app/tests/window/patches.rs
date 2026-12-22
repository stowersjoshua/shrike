//! When one task changes, only its row is drawn again, and nothing else moves.
//!
//! GTK keeps the drawing of a widget until the widget draws again. So the same drawing before and
//! after a change means that the widget was left alone.

use demo::known::{folders, people};
use gtk::graphene::Rect;
use gtk::gsk::RenderNode;
use gtk::prelude::*;
use model::{Edit, Task, TaskId};
use ui_kit::{ViewKind, describe};

use crate::stage::{Failure, Look, Stage, bounds, drawn, play, visit};

/// A row or card on screen.
struct Line {
    widget: gtk::Widget,
    title: String,
    at: Rect,
    drawing: RenderNode,
}

fn lines(stage: &Stage, css_name: &str) -> Vec<Line> {
    let mut found = Vec::new();
    visit(&stage.root(), &mut |widget| {
        if widget.css_name() == css_name
            && let (Some(at), Some(drawing)) = (bounds(widget), drawn(widget))
        {
            let title = describe::label(widget).unwrap_or_default();
            found.push(Line { widget: widget.clone(), title, at, drawing });
        }
    });
    found
}

/// Whether nothing was drawn between the two. Asking GTK for a drawing puts new nodes around it;
/// what the widget drew itself stays the same object, and would be a new one even if it looked
/// the same.
fn kept(before: &RenderNode, after: &RenderNode) -> bool {
    let (inside, now) = (before.children(), after.children());
    before.as_ptr() == after.as_ptr()
        || (!inside.is_empty()
            && inside.len() == now.len()
            && inside.iter().zip(&now).all(|(before, after)| kept(before, after)))
}

/// How far everything in the window is scrolled.
fn scrolled(stage: &Stage) -> Vec<(gtk::Widget, f64, f64)> {
    let mut found = Vec::new();
    visit(&stage.root(), &mut |widget| {
        if let Some(scroller) = widget.downcast_ref::<gtk::ScrolledWindow>() {
            let (across, down) = (scroller.hadjustment(), scroller.vadjustment());
            found.push((widget.clone(), across.value(), down.value()));
        }
    });
    found
}

/// Changes a task as a colleague would, and checks what became of the window. `row` is the title
/// of the one row or card that may be drawn again.
async fn change(
    stage: &Stage,
    css_name: &str,
    task: &Task,
    row: Option<&str>,
) -> Result<(), Failure> {
    let selection = &stage.window.context().selection;
    let marks = || (selection.ids(), selection.cursor(), stage.focus());
    let (lines_before, scrolled_before, marks_before) =
        (lines(stage, css_name), scrolled(stage), marks());

    let name = format!("{} and more", task.title);
    stage.demo.colleague(people::THEO, &Edit::SetTitle(task.id, name.clone()))?;
    let arrived = || {
        let tasks = stage.window.context().data.tasks();
        tasks.tasks.iter().any(|now| now.id == task.id && now.title == name)
    };
    stage.until("the change arrives", arrived).await?;
    stage.settle().await;

    let lines_after = lines(stage, css_name);
    if lines_after.len() != lines_before.len() {
        return Err(format!("{} rows became {}", lines_before.len(), lines_after.len()).into());
    }
    let mut again = Vec::new();
    for (before, after) in lines_before.iter().zip(&lines_after) {
        if before.widget != after.widget || before.at != after.at {
            return Err(format!("\"{}\" is not where it was", before.title).into());
        }
        if !kept(&before.drawing, &after.drawing) {
            again.push(before.title.as_str());
        }
    }
    if again != Vec::from_iter(row) {
        return Err(format!("drawn again: {again:?}, and it should be {row:?}").into());
    }
    if scrolled(stage) != scrolled_before {
        return Err("the scroll position changed".into());
    }
    if marks() != marks_before {
        return Err("the selection or the focus changed".into());
    }
    Ok(())
}

async fn patches(stage: &Stage, kind: ViewKind, css_name: &str) -> Result<(), Failure> {
    stage.go(kind, folders::ESTUARY_MAPPER).await?;
    let list = stage.window.context().data.tasks();
    // Not those with subtasks: the card of a subtask names its parent, and changes with it.
    let alone = |id| !list.tasks.iter().any(|task| task.parents.contains(&id));
    let task_of = |line: &Line| {
        // The name of a card begins with the title and goes on with its values.
        let named = list.tasks.iter().filter(|task| line.title.starts_with(&task.title));
        named.max_by_key(|task| task.title.len()).filter(|task| alone(task.id)).cloned()
    };
    // The longest list: the only one of the table, and one of the columns of the board.
    let mut scrollers = Vec::new();
    visit(&stage.root(), &mut |widget| {
        scrollers.extend(widget.downcast_ref::<gtk::ScrolledWindow>().cloned());
    });
    let mut longest = None;
    for scroller in scrollers {
        let inside = |line: &Line| line.widget.is_ancestor(&scroller) && task_of(line).is_some();
        let line = lines(stage, css_name).into_iter().find(inside);
        let down = scroller.vadjustment();
        let longer = |old: &(gtk::Adjustment, Line)| old.0.upper() < down.upper();
        if let Some(line) = line
            && longest.as_ref().is_none_or(longer)
        {
            longest = Some((down, line));
        }
    }
    let (down, first) = longest.ok_or("no rows")?;
    let first = task_of(&first).ok_or("the first row is no task")?;
    down.set_value(200.0);
    stage.settle().await;
    if down.value() != 200.0 {
        return Err("there are too few tasks to scroll".into());
    }

    let shown = lines(stage, css_name);
    // A task with two parents has two rows.
    let once = |line: &&Line| shown.iter().filter(|other| other.title == line.title).count() == 1;
    let tasks: Vec<_> =
        shown.iter().filter(once).filter_map(|line| Some((line, task_of(line)?))).collect();
    let [_, (_, a), (_, b), (line, middle), .., (_, last)] = tasks.as_slice() else {
        return Err("there are too few tasks on screen".into());
    };
    let picked: Vec<TaskId> = vec![a.id, b.id, last.id];
    stage.window.context().selection.set(picked, Some(b.id));
    stage.settle().await;

    // One on screen, one of the selected ones, and one that is out of sight.
    change(stage, css_name, middle, Some(&line.title)).await?;
    let (line, _) = tasks.iter().find(|(_, task)| task.id == b.id).ok_or("no selected task")?;
    change(stage, css_name, b, Some(&line.title)).await?;
    // Above the edge, there may be a few that are kept ready for scrolling back.
    let line = shown.iter().find(|line| line.title.starts_with(&first.title));
    change(stage, css_name, &first, line.map(|line| line.title.as_str())).await
}

#[test]
fn cap_instant_views__patching_draws_one_row_of_the_table() {
    let name = "patches::cap_instant_views__patching_draws_one_row_of_the_table";
    play(name, &[Look::default()], async |_, desktop| {
        patches(&desktop.open(None).await?, ViewKind::Table, "table-row").await
    });
}

#[test]
fn cap_instant_views__patching_draws_one_card_of_the_board() {
    let name = "patches::cap_instant_views__patching_draws_one_card_of_the_board";
    play(name, &[Look::default()], async |_, desktop| {
        patches(&desktop.open(None).await?, ViewKind::Board, "board-card").await
    });
}
