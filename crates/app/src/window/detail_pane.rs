//! The pane beside the content that shows a task: its bar, and how much room it takes.
//!
//! The user drags its border, which is kept for the next start, or makes it fill the window for a
//! while. A narrow window lets it lie over the content, and a very narrow one is all pane.

use std::cell::{Cell, OnceCell};

use adw::prelude::*;
use gtk::{gdk, glib};
use ui_kit::{Command, CommandGroup, describe, icon_button, max_width};

use super::{SIDEBAR_WIDTH, Shell};
use crate::local::Item;

/// Below these widths, in units that grow with the text size, panes start to overlap.
/// They avoid a third, half and two thirds of common screens, which tiling compositors use.
const DETAIL_OVERLAPS: f64 = 1199.0;
const SIDEBAR_OVERLAPS: f64 = 859.0;
const ONE_PANE: f64 = 599.0;

/// In the same units: the least width, and the most as long as the user has not chosen one.
const LEAST: f64 = 340.0;
const USUAL: f64 = 372.0;
/// The most while the pane lies over the content, so that some of that is always in sight.
const OVER_CONTENT: f64 = 540.0;
/// For any window that there is.
const ALL: f64 = 10_000.0;
/// How far one press of a key moves the border, in the same units.
const STEP: f64 = 60.0;

const FILL: &str = "Fill the window with the task";
const UNFILL: &str = "Show the view beside the task";

/// What the pane has besides the task.
pub(super) struct DetailPane {
    pub(super) title: gtk::Label,
    /// Lies on the edge of the pane, to be dragged.
    border: adw::Bin,
    fill: gtk::Button,
    /// The width that the user chose.
    chosen: Cell<Option<f64>>,
    is_filling: Cell<bool>,
    /// Applies while there is only room for one pane.
    narrowest: OnceCell<adw::Breakpoint>,
}

impl DetailPane {
    pub(super) fn new(chosen: Option<f64>) -> Self {
        let title = gtk::Label::builder()
            .css_classes(["dimmed"])
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .xalign(0.0)
            .build();
        let border = adw::Bin::builder()
            .halign(gtk::Align::Start)
            .width_request(8)
            .css_classes(["detail-border"])
            .build();
        border.set_widget_name("detail-border");
        border.set_cursor_from_name(Some("col-resize"));
        let fill = icon_button("view-fullscreen-symbolic", FILL);
        fill.set_action_name(Some("win.fill-detail"));
        fill.set_widget_name("fill-detail");
        // A file that was damaged by hand must not hide the pane.
        let chosen = Cell::new(chosen.filter(|width| (LEAST..ALL).contains(width)));
        Self {
            title,
            border,
            fill,
            chosen,
            is_filling: Cell::new(false),
            narrowest: OnceCell::new(),
        }
    }
}

impl Shell {
    pub(super) fn build_detail(&self) -> gtk::Widget {
        let close = icon_button("pane-end-symbolic", "Hide the detail pane");
        close.set_action_name(Some("win.toggle-detail"));
        close.set_widget_name("close-detail");
        let open = icon_button("adw-external-link-symbolic", "Open in Wrike");
        // Not the command, which is about the selection. There is no doubt which task this shows.
        let open_page = self.call(|s| {
            s.with_permalink(s.open_task.get().map(Item::Task), Self::open_link);
        });
        open.connect_clicked(move |_| open_page());
        let bar =
            adw::HeaderBar::builder().show_title(false).show_start_title_buttons(false).build();
        bar.add_css_class("main");
        bar.pack_start(&self.pane.title);
        bar.pack_end(&close);
        bar.pack_end(&self.pane.fill);
        bar.pack_end(&open);
        let page = adw::ToolbarView::builder()
            .content(&self.detail.widget())
            .top_bar_style(adw::ToolbarStyle::RaisedBorder)
            .css_classes(["detail-pane"])
            .build();
        page.add_top_bar(&bar);
        page.set_widget_name("detail");
        self.drag_border();
        let pane = gtk::Overlay::builder().child(&page).build();
        pane.add_overlay(&self.pane.border);
        self.escape_from_filling();
        pane.upcast()
    }

    pub(super) fn window_breakpoints(&self) {
        for width in [DETAIL_OVERLAPS, SIDEBAR_OVERLAPS, ONE_PANE] {
            let breakpoint = max_width(&self.window, width);
            if width <= SIDEBAR_OVERLAPS {
                breakpoint.add_setter(&self.outer, "collapsed", Some(&true.to_value()));
            }
            if width <= ONE_PANE {
                self.pane.narrowest.get_or_init(|| breakpoint.clone());
            }
            self.window.add_breakpoint(breakpoint);
        }
        // Not with setters: they put back what was there when they were made, and the user changes
        // the width later.
        let arrange = self.call(|s| s.arrange_detail());
        self.window.connect_current_breakpoint_notify(move |_| arrange());
        let weak = self.this.clone();
        self.inner.connect_show_sidebar_notify(move |split| {
            let Some(shell) = weak.upgrade() else { return };
            if !split.shows_sidebar() {
                shell.fill_with_detail(false);
            }
            shell.registry.refresh();
        });
        self.arrange_detail();
    }

    /// Gives the pane its room.
    fn arrange_detail(&self) {
        let pane = &self.pane;
        let split = &self.inner;
        let overlaps = self.window.current_breakpoint().is_some();
        let is_narrowest = self.is_narrowest();
        let is_filling = pane.is_filling.get();
        // It grows with the text, and with large text it would be wider than a narrow window.
        let least = if is_narrowest { SIDEBAR_WIDTH } else { LEAST };
        let (most, fraction) = match pane.chosen.get() {
            _ if is_narrowest || is_filling => (ALL, 1.0),
            Some(width) if overlaps => (width.min(OVER_CONTENT), 1.0),
            // The content takes what it needs first, whatever the fraction is.
            Some(width) => (width, 0.99),
            None => (USUAL, 0.36),
        };
        split.set_min_sidebar_width(least);
        split.set_max_sidebar_width(most);
        split.set_sidebar_width_fraction(fraction);
        // It lies over the content, which then takes neither the focus nor clicks.
        split.set_collapsed(is_filling || overlaps);
        pane.border.set_visible(!is_narrowest && !is_filling);
        if is_narrowest && pane.fill.has_focus() {
            // GTK would go to the next button, which closes the pane.
            self.detail.focus();
        }
        pane.fill.set_visible(!is_narrowest);
        let (icon, label) = match is_filling {
            true => ("view-restore-symbolic", UNFILL),
            false => ("view-fullscreen-symbolic", FILL),
        };
        pane.fill.set_icon_name(icon);
        pane.fill.set_tooltip_text(Some(label));
        describe::set_label(&pane.fill, label);
        self.registry.refresh();
    }

    /// The pane takes all of the window anyway.
    fn is_narrowest(&self) -> bool {
        let current = self.window.current_breakpoint();
        current.is_some() && current.as_ref() == self.pane.narrowest.get()
    }

    /// Until the pane is closed or another page is opened.
    pub(super) fn fill_with_detail(&self, fill: bool) {
        if self.pane.is_filling.replace(fill) != fill {
            self.arrange_detail();
        }
    }

    fn toggle_filling(&self) {
        if !self.inner.shows_sidebar() {
            self.toggle_detail();
        }
        let fill = !self.pane.is_filling.get() && self.inner.shows_sidebar();
        self.fill_with_detail(fill);
        if fill && !self.has_focus_in(self.inner.sidebar()) {
            self.detail.focus();
        }
    }

    /// Escape goes back to the view beside the task, wherever the keyboard is. libadwaita would
    /// close the pane.
    fn escape_from_filling(&self) {
        let keys = gtk::EventControllerKey::new();
        let weak = self.this.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            let filling = |shell: &std::rc::Rc<Self>| {
                shell.pane.is_filling.get() && !shell.is_narrowest() && key == gdk::Key::Escape
            };
            match weak.upgrade().filter(filling) {
                Some(shell) => {
                    shell.fill_with_detail(false);
                    glib::Propagation::Stop
                }
                None => glib::Propagation::Proceed,
            }
        });
        self.outer.add_controller(keys);
    }

    fn drag_border(&self) {
        let border = &self.pane.border;
        let drag = gtk::GestureDrag::new();
        let weak = self.this.clone();
        drag.connect_drag_update(move |drag, ahead, _| {
            let (Some(shell), Some((grabbed, _))) = (weak.upgrade(), drag.start_point()) else {
                return;
            };
            drag.set_state(gtk::EventSequenceState::Claimed);
            let split = &shell.inner;
            // Counted from the border, which moves along.
            let pointer = gtk::graphene::Point::new((grabbed + ahead) as f32, 0.0);
            if let Some(pointer) = shell.pane.border.compute_point(split, &pointer) {
                let edge = f64::from(pointer.x()) - grabbed;
                shell.choose_width(Some(f64::from(split.width()) - edge));
            }
        });
        let weak = self.this.clone();
        let click = gtk::GestureClick::new();
        click.connect_released(move |_, presses, _, _| {
            if let Some(shell) = weak.upgrade().filter(|_| presses == 2) {
                shell.choose_width(None);
            }
        });
        border.add_controller(drag.clone());
        border.add_controller(click.clone());
        click.group_with(&drag);
    }

    /// Takes this width in pixels as far as there is room, or the usual one, and keeps it.
    fn choose_width(&self, pixels: Option<f64>) {
        let chosen = pixels.map(|pixels| self.fitting(pixels));
        if self.pane.chosen.replace(chosen) != chosen {
            self.arrange_detail();
            self.local.update_session(|session| session.detail_width = chosen);
        }
    }

    /// The closest width that there is room for, from pixels.
    fn fitting(&self, pixels: f64) -> f64 {
        let split = &self.inner;
        let in_units = |pixels| adw::LengthUnit::Sp.from_px(pixels, Some(&split.settings()));
        let most = match split.content().filter(|_| !split.is_collapsed()) {
            Some(content) => {
                let needed = content.measure(gtk::Orientation::Horizontal, -1).0;
                in_units(f64::from(split.width() - needed))
            }
            None => OVER_CONTENT,
        };
        in_units(pixels).min(most).max(LEAST)
    }

    fn move_border(&self, by: f64) {
        let Some(pane) = self.inner.sidebar().filter(|_| self.can_move_border()) else { return };
        let is = f64::from(pane.width());
        let new = is + adw::LengthUnit::Sp.to_px(by, Some(&self.inner.settings()));
        // Without room for more, the width is kept that the user chose in a larger window.
        if by < 0.0 || self.fitting(new) > self.fitting(is) + 1.0 {
            self.choose_width(Some(new));
        }
    }

    fn can_move_border(&self) -> bool {
        self.inner.shows_sidebar() && self.pane.border.is_visible()
    }

    pub(super) fn pane_commands(&self) -> Vec<Command> {
        let command = |id, title: &str, key, also, run: fn(&Shell), when: fn(&Shell) -> bool| {
            let weak = self.this.clone();
            Command::new(id, title, CommandGroup::View, self.call(move |s| run(s)))
                .keys(&[key])
                .also(also)
                .when(move || weak.upgrade().is_some_and(|s| when(&s)))
        };
        vec![
            command(
                "fill-detail",
                "Fill the window with the task, or go back",
                "<Control>F9",
                "maximize enlarge full large read",
                Self::toggle_filling,
                |s| !s.is_narrowest() && (s.inner.shows_sidebar() || s.subject().is_some()),
            ),
            command(
                "widen-detail",
                "Make the detail pane wider",
                "<Shift><Alt>Left",
                "resize width larger",
                |s| s.move_border(STEP),
                Self::can_move_border,
            ),
            command(
                "narrow-detail",
                "Make the detail pane narrower",
                "<Shift><Alt>Right",
                "resize width smaller",
                |s| s.move_border(-STEP),
                Self::can_move_border,
            ),
        ]
    }
}
