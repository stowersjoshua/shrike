//! The colors of the current style, for everything that is drawn by hand.
//!
//! They come from the same CSS variables that style the widgets, so a canvas follows the light and
//! dark style, high contrast, the accent color and the user's theme file.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::gdk::RGBA;
use gtk::glib;
use gtk::prelude::*;
use model::Color;

use crate::{Signal, Subscription, color};

/// Colors to draw with. Get it with [`Palette::current`] each time you draw.
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub dark: bool,
    pub high_contrast: bool,
    pub window_bg: RGBA,
    /// Behind tables, boards and timelines.
    pub view_bg: RGBA,
    pub sidebar_bg: RGBA,
    /// Cards on the board. May be translucent; see [`Palette::card_solid`].
    pub card_bg: RGBA,
    pub fg: RGBA,
    /// Secondary text.
    pub dim: RGBA,
    /// Hints, and links between bars.
    pub faint: RGBA,
    /// Separators and grid lines.
    pub line: RGBA,
    pub hover: RGBA,
    /// Selection and focus only, never a status.
    pub accent: RGBA,
    pub accent_fg: RGBA,
    /// Background of a selected row.
    pub selected: RGBA,
    pub error: RGBA,
    pub warning: RGBA,
    pub success: RGBA,
    /// The today line and its label.
    pub today: RGBA,
    /// Links and bars on the critical path.
    pub critical: RGBA,
    /// Weekends and holidays on a timeline.
    pub offtime: RGBA,
}

/// Style class of the probe and the variable it reads, defined in `style.css`.
const PROBES: [&str; 18] = [
    "window-bg",
    "view-bg",
    "sidebar-bg",
    "card-bg",
    "fg",
    "dim",
    "faint",
    "line",
    "hover",
    "accent",
    "accent-fg",
    "selected",
    "error",
    "warning",
    "success",
    "today",
    "critical",
    "offtime",
];

thread_local! {
    static CURRENT: RefCell<Option<Rc<Palette>>> = const { RefCell::new(None) };
    static CHANGED: Signal<()> = Signal::new();
    static QUEUED: Cell<bool> = const { Cell::new(false) };
}

impl Palette {
    /// The colors in use now. Cheap: they are read once per style change.
    pub fn current() -> Rc<Self> {
        if let Some(palette) = CURRENT.with_borrow(Clone::clone) {
            return palette;
        }
        let palette = Rc::new(Self::read());
        CURRENT.set(Some(palette.clone()));
        palette
    }

    /// For canvases that cache something made from colors. Redrawing happens by itself.
    pub fn on_change(f: impl Fn() + 'static) -> Subscription {
        CHANGED.with(|changed| changed.connect(move |()| f()))
    }

    /// GTK has no way to ask for a CSS variable, but a widget knows its own text color. An
    /// unparented widget is a root, so it sees every variable set on `:root`.
    fn read() -> Self {
        // The parent has the plain text color, from which the lines and hints are mixed.
        let probes = gtk::Box::builder().css_classes(["palette-probes"]).build();
        let probed: Vec<RGBA> = PROBES
            .iter()
            .map(|name| {
                let probe = gtk::Label::new(None);
                probe.add_css_class("palette-probe");
                probe.add_css_class(name);
                probes.append(&probe);
                probe.color()
            })
            .collect();
        let style = adw::StyleManager::default();
        let [
            window_bg,
            view_bg,
            sidebar_bg,
            card_bg,
            fg,
            dim,
            faint,
            line,
            hover,
            accent,
            accent_fg,
            selected,
            error,
            warning,
            success,
            today,
            critical,
            offtime,
        ] = <[RGBA; 18]>::try_from(probed).unwrap_or([RGBA::BLACK; 18]);
        Self {
            dark: color::luminance(view_bg) < 0.18,
            high_contrast: style.is_high_contrast(),
            window_bg,
            view_bg,
            sidebar_bg,
            card_bg,
            fg,
            dim,
            faint,
            line,
            hover,
            accent,
            accent_fg,
            selected,
            error,
            warning,
            success,
            today,
            critical,
            offtime,
        }
    }

    /// The card color as it looks on top of the view.
    pub fn card_solid(&self) -> RGBA {
        color::over(self.card_bg, self.view_bg)
    }

    /// A status or option color that keeps its hue and can be told from the background.
    pub fn status(&self, status: Color) -> RGBA {
        let ratio = if self.high_contrast { 4.5 } else { 3.0 };
        color::readable(color::rgba(status), self.view_bg, ratio)
    }
}

/// Forgets the colors and redraws everything. Called when any style source changes.
pub(crate) fn invalidate() {
    CURRENT.set(None);
    // Several sources often change together, for example when the system style is switched.
    if QUEUED.replace(true) {
        return;
    }
    glib::idle_add_local_full(glib::Priority::HIGH, || {
        QUEUED.set(false);
        CURRENT.set(None);
        CHANGED.with(Clone::clone).emit(&());
        for window in gtk::Window::list_toplevels() {
            redraw(&window);
        }
        glib::ControlFlow::Break
    });
}

/// Redraws a widget and everything in it. GTK redraws children only when their own style changes.
fn redraw(widget: &gtk::Widget) {
    widget.queue_draw();
    let mut child = widget.first_child();
    while let Some(widget) = child {
        redraw(&widget);
        child = widget.next_sibling();
    }
}
