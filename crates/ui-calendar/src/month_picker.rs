//! Twelve months of a year, to go somewhere far away.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use jiff::civil::{Date, date};
use ui_kit::{describe, icon_button};

const COLUMNS: i32 = 3;

/// A popover that stays with its button. Tell it with [`MonthPicker::show`] where it is opened.
#[derive(Clone, Debug)]
pub struct MonthPicker {
    popover: gtk::Popover,
    year_label: gtk::Label,
    months: Rc<Vec<gtk::Button>>,
    year: Rc<Cell<i16>>,
    /// First days of the month on screen and of the current month.
    marks: Rc<Cell<(Date, Date)>>,
}

impl MonthPicker {
    pub fn new(today: Date, on_pick: impl Fn(Date) + 'static) -> Self {
        let year_label = gtk::Label::builder().hexpand(true).css_classes(["heading"]).build();
        let back = icon_button("go-previous-symbolic", "Previous year");
        let forward = icon_button("go-next-symbolic", "Next year");
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        head.append(&back);
        head.append(&year_label);
        head.append(&forward);
        let grid = gtk::Grid::builder().row_spacing(4).column_spacing(4).build();
        let months: Vec<_> = (0..12_i8)
            .map(|month| {
                let day = date(2027, month + 1, 1);
                let button = gtk::Button::builder()
                    .label(day.strftime("%b").to_string())
                    .css_classes(["flat"])
                    .build();
                describe::set_label(&button, &day.strftime("%B").to_string());
                let month = i32::from(month);
                grid.attach(&button, month % COLUMNS, month / COLUMNS, 1, 1);
                button
            })
            .collect();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .css_classes(["calendar-months"])
            .build();
        content.append(&head);
        content.append(&grid);
        let popover = gtk::Popover::builder().child(&content).css_classes(["picker"]).build();
        let this = Self {
            popover,
            year_label,
            months: Rc::new(months),
            year: Rc::new(Cell::new(today.year())),
            marks: Rc::new(Cell::new((today, today.first_of_month()))),
        };

        let on_pick = Rc::new(on_pick);
        for (month, button) in (1..).zip(this.months.iter()) {
            let (popover, year, on_pick) =
                (this.popover.downgrade(), this.year.clone(), on_pick.clone());
            button.connect_clicked(move |_| {
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
                if let Ok(day) = Date::new(year.get(), month, 1) {
                    on_pick(day);
                }
            });
        }
        for (button, by) in [(back, -1), (forward, 1)] {
            // The buttons are inside the popover, so they must not keep it alive.
            let (label, months) = (this.year_label.downgrade(), Rc::downgrade(&this.months));
            let (year, marks) = (this.year.clone(), this.marks.clone());
            button.connect_clicked(move |_| {
                year.set((year.get() + by).clamp(1901, 2199));
                if let (Some(label), Some(months)) = (label.upgrade(), months.upgrade()) {
                    show(&label, &months, year.get(), marks.get());
                }
            });
        }
        this
    }

    pub fn popover(&self) -> &gtk::Popover {
        &self.popover
    }

    pub fn show(&self, shown: Date, today: Date) {
        self.year.set(shown.year());
        self.marks.set((shown.first_of_month(), today.first_of_month()));
        show(&self.year_label, &self.months, shown.year(), self.marks.get());
    }

    /// The month on screen gets the focus, so that the arrows start from there.
    pub fn focus(&self) {
        let month = usize::try_from(self.marks.get().0.month() - 1).unwrap_or(0);
        if let Some(button) = self.months.get(month) {
            button.grab_focus();
        }
    }
}

fn show(label: &gtk::Label, months: &[gtk::Button], year: i16, (shown, today): (Date, Date)) {
    label.set_text(&year.to_string());
    for (month, button) in (1..).zip(months) {
        for (class, day) in [("current", shown), ("today", today)] {
            if (day.year(), day.month()) == (year, month) {
                button.add_css_class(class);
            } else {
                button.remove_css_class(class);
            }
        }
    }
}
