//! The menu on a bar, and what its entries do.

use adw::prelude::*;
use demo::known::tasks;
use gtk::gdk::{Key, ModifierType};
use model::{Schedule, StatusGroup, TaskId};
use ui_kit::View;

use super::edit::named;
use super::stage::{Stage, on_stage};

const NONE: ModifierType = ModifierType::empty();
const TWO: [TaskId; 2] = [tasks::PROTOTYPE_FRAME, tasks::SHORELINE_DRIFT];

/// The actions of a menu, section by section.
fn entries(popover: &gtk::Popover) -> Vec<Vec<String>> {
    let menu = popover.downcast_ref::<gtk::PopoverMenu>().and_then(|m| m.menu_model());
    let menu = menu.expect("a menu");
    let sections = (0..menu.n_items()).filter_map(|at| menu.item_link(at, "section"));
    let action = |section: &gtk::gio::MenuModel, at| {
        section.item_attribute_value(at, "action", None)?.get::<String>()
    };
    sections.map(|s| (0..s.n_items()).filter_map(|at| action(&s, at)).collect()).collect()
}

#[test]
fn the_menu_is_the_shared_one_with_links() {
    on_stage(|| {
        let stage = Stage::new();
        stage.gantt.context.selection.set(TWO.into(), Some(TWO[1]));
        stage.rest();
        let (x, y) = stage.bar(TWO[0]);
        stage.gantt.menu_at(x, y);
        stage.rest();
        assert_eq!(stage.gantt.context.selection.ids().len(), 2, "it is about both");
        let popover = stage.popover().expect("a menu");
        let mut sections = entries(&popover);
        let links = ["view.link-to", "view.link-from", "view.edit-links", "view.move-chain"];
        let at = sections.iter().position(|section| *section == links).expect("the links");
        sections.remove(at);
        assert_eq!(sections, entries(&ui_kit::task_menu(&[])));

        // Every entry of the view does something.
        let commands = stage.gantt.commands();
        for action in sections.iter().flatten().map(String::as_str).chain(links) {
            if let Some(id) = action.strip_prefix("view.") {
                assert!(commands.iter().any(|c| c.id == id && c.is_enabled()), "{id}");
            }
        }
        popover.popdown();
        stage.rest();
        assert!(stage.gantt.canvas.has_focus(), "the keyboard is back on the chart");
    });
}

#[test]
fn entries_of_the_menu_change_all_selected_bars() {
    on_stage(|| {
        let stage = Stage::new();
        let context = &stage.gantt.context;
        let status = |stage: &Stage| {
            let data = &stage.gantt.context.data;
            TWO.map(|id| data.catalog().status_group(data.task(id).expect("a task").status))
        };
        let before = status(&stage);
        context.selection.set(TWO.into(), Some(TWO[0]));
        assert!(stage.key(Key::Return, ModifierType::CONTROL_MASK));
        stage.until("both are done", |s| status(s) == [StatusGroup::Completed; 2]);
        let commands = stage.gantt.commands();
        let complete = commands.iter().find(|command| command.id == "complete");
        assert!(complete.is_some_and(|command| !command.is_enabled()), "nothing is left to do");
        context.edits.undo();
        stage.until("both are open again", |s| status(s) == before);

        context.selection.set(TWO.into(), Some(TWO[0]));
        assert!(stage.key(Key::Delete, NONE));
        let gone = |s: &Stage| TWO.iter().all(|id| s.gantt.context.data.task(*id).is_none());
        stage.until("both are gone", gone);
        context.edits.undo();
        stage.until("both are back", |s| {
            TWO.iter().all(|id| s.gantt.context.data.task(*id).is_some())
        });
    });
}

#[test]
fn selected_bars_move_by_a_number_of_days_as_one() {
    on_stage(|| {
        let stage = Stage::new();
        let gantt = &stage.gantt;
        gantt.context.selection.set(TWO.into(), Some(TWO[0]));
        gantt.canvas.grab_focus();
        let starts = |s: &Stage| TWO.map(|id| s.schedule(id).start().expect("a start"));
        let (before, dependents) = (starts(&stage), super::edit::schedules(&stage));
        assert!(stage.key(Key::D, ModifierType::SHIFT_MASK));
        stage.rest();
        let popover = stage.popover().expect("the question");
        let days = named::<gtk::SpinButton>(&popover, "chain-days");
        let week = jiff::Span::new().days(7);
        // As by keys: the value of the field only follows when the field is left.
        for typed in ["-", "5"] {
            days.set_text(typed);
        }
        stage.rest();
        let shown = gantt.chart.borrow().held().and_then(|p| p.schedule(TWO[0])?.start());
        assert_eq!(shown, Some(before[0].saturating_add(week)), "the bars follow every key");
        assert_eq!(starts(&stage), before, "nothing is stored before it is confirmed");
        named::<gtk::Button>(&popover, "chain-move").emit_clicked();
        stage.until("both moved", |s| starts(s) == before.map(|day| day.saturating_add(week)));
        let now = super::edit::schedules(&stage);
        let others = |all: &[(TaskId, Schedule)]| {
            all.iter().filter(|(id, _)| !TWO.contains(id)).copied().collect::<Vec<_>>()
        };
        assert_eq!(others(&now), others(&dependents), "what is linked to them is Wrike's matter");
        gantt.context.edits.undo();
        stage.until("one step brings both back", |s| starts(s) == before);
    });
}

#[test]
fn copied_bars_are_rows_and_links_from_top_to_bottom() {
    on_stage(|| {
        let stage = Stage::new();
        let gantt = &stage.gantt;
        let mut ids = TWO;
        ids.sort_by_key(|id| gantt.chart.borrow().rows.rows_of(*id).next());
        gantt.context.selection.set(vec![ids[1], ids[0]], Some(ids[1]));
        let [first, second] = ids.map(|id| gantt.context.data.task(id).expect("a task"));
        let read = || {
            let text = std::rc::Rc::new(std::cell::RefCell::new(None));
            let set = text.clone();
            gantt.canvas.clipboard().read_text_async(gtk::gio::Cancellable::NONE, move |found| {
                set.replace(found.ok().flatten().map(|text| text.to_string()));
            });
            stage.until("the clipboard answers", |_| text.borrow().is_some());
            text.take().unwrap_or_default()
        };
        assert!(stage.key(Key::c, ModifierType::CONTROL_MASK));
        let text = read();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines[0], "Title\tAssignee\tStart\tDue\tDays");
        assert!(lines[1].starts_with(&format!("{}\t", first.title)), "{text}");
        assert!(lines[2].starts_with(&format!("{}\t", second.title)), "{text}");
        assert!(lines[1..].iter().all(|line| line.ends_with(" days")), "{text}");

        stage.run("copy-links");
        let link = second.permalink.expect("an address");
        assert_eq!(read().lines().nth(1), Some(format!("{} {link}", second.title).as_str()));
    });
}
