//! What the command palette offers in the calendar, with the keys.

use std::rc::Rc;

use gtk::prelude::*;
use ui_kit::{Command, CommandGroup};

use crate::canvas::Mode;
use crate::input::Nudge;
use crate::menu;
use crate::view::Calendar;

pub fn all(this: &Rc<Calendar>) -> Vec<Command> {
    use CommandGroup::{Tasks, Timeline, View as ViewGroup};

    let command = |id, title: &str, group, keys: &[&'static str], run: fn(&Rc<Calendar>)| {
        let run = this.call(run);
        Command::new(id, title, group, move || run(&())).keys(keys)
    };
    let on_task = |command: Command| {
        let weak = Rc::downgrade(this);
        command.when(move || {
            weak.upgrade().is_some_and(|this| {
                let plan = this.canvas.plan();
                let selected = this.context.selection.ids();
                selected.iter().any(|task| plan.position(*task).is_some())
            })
        })
    };
    let undated = {
        let weak = Rc::downgrade(this);
        move || weak.upgrade().is_some_and(|this| !this.canvas.plan().undated.is_empty())
    };
    let mut all = vec![
        command("go-to-today", "Go to today", Timeline, &["t"], |this| this.go_to_today()),
        command("calendar-back", "Go back a month or week", Timeline, &["Page_Up"], |this| {
            this.canvas.turn(-1);
        })
        .also("previous earlier"),
        command(
            "calendar-forward",
            "Go forward a month or week",
            Timeline,
            &["Page_Down"],
            |this| this.canvas.turn(1),
        )
        .also("next later"),
        command("calendar-pick", "Choose a month", Timeline, &[], |this| this.title.popup())
            .also("date year jump"),
        on_task(
            command("go-to-task", "Go to the selected task", Timeline, &["g"], |this| {
                let plan = this.canvas.plan();
                let task = this.context.selection.cursor();
                if let Some(at) = task.and_then(|task| plan.position(task)) {
                    this.canvas.go_to(plan.spans[at].first);
                }
            })
            .also("reveal scroll"),
        ),
        command("calendar-month", "Show months", ViewGroup, &["m"], |this| {
            this.set_mode(Mode::Month);
            this.save_mode();
        }),
        command("calendar-week", "Show weeks", ViewGroup, &["w"], |this| {
            this.set_mode(Mode::Week);
            this.save_mode();
        }),
        command(
            "calendar-undated",
            "Show or hide tasks without dates",
            ViewGroup,
            &["u"],
            |this| {
                let show = !this.side.widget().is_visible();
                this.show_side(show);
                if show {
                    this.side.focus()
                } else {
                    {
                        this.canvas.grab_focus();
                    }
                }
            },
        )
        .also("unscheduled backlog list")
        .when(undated),
        command("calendar-new", "New task on this day", Tasks, &["n"], |this| {
            let day = this.canvas.cursor().day;
            let (from, to) = this.canvas.range().unwrap_or((day, day));
            this.canvas.new_task(from, to);
        })
        .also("create add"),
        on_task(command(
            "move-earlier",
            "Move one working day earlier",
            Tasks,
            &["<Control>Left"],
            |this| this.canvas.nudge(Nudge::Days(-1)),
        )),
        on_task(command(
            "move-later",
            "Move one working day later",
            Tasks,
            &["<Control>Right"],
            |this| this.canvas.nudge(Nudge::Days(1)),
        )),
        on_task(command(
            "move-week-earlier",
            "Move one week earlier",
            Tasks,
            &["<Control>Up"],
            |this| this.canvas.nudge(Nudge::Week(-7)),
        )),
        on_task(command(
            "move-week-later",
            "Move one week later",
            Tasks,
            &["<Control>Down"],
            |this| this.canvas.nudge(Nudge::Week(7)),
        )),
        on_task(command(
            "due-earlier",
            "Make due one working day earlier",
            Tasks,
            &["<Shift><Control>Left"],
            |this| this.canvas.nudge(Nudge::Due(-1)),
        )),
        on_task(command(
            "due-later",
            "Make due one working day later",
            Tasks,
            &["<Shift><Control>Right"],
            |this| this.canvas.nudge(Nudge::Due(1)),
        )),
    ];
    all.extend(menu::commands(this));
    all
}
