//! Layouts that depend on the width.

use std::cell::RefCell;

use adw::prelude::*;
use gtk::glib;

/// Frames until a new layout is on screen, also if one part adapts after another.
const FRAMES: u8 = 3;

thread_local! {
    /// What had the focus before the layout changed, and the frames until it gets it back.
    static HELD: RefCell<Option<(glib::WeakRef<gtk::Widget>, u8)>> = const { RefCell::new(None) };
}

/// Applies while `content`, the window or the bin that it is for, is at most this wide.
pub fn max_width(content: &impl IsA<gtk::Widget>, width: f64) -> adw::Breakpoint {
    at_most(content, adw::BreakpointConditionLengthType::MaxWidth, width)
}

/// Applies while `content`, the window or the bin that it is for, is at most this high.
pub fn max_height(content: &impl IsA<gtk::Widget>, height: f64) -> adw::Breakpoint {
    at_most(content, adw::BreakpointConditionLengthType::MaxHeight, height)
}

/// Make all breakpoints with these. While the layout changes, libadwaita hides the content for a
/// frame, and GTK hands the focus to the first button that it finds. This gives it back.
#[expect(clippy::disallowed_methods, reason = "this is what others are to use")]
fn at_most(
    content: &impl IsA<gtk::Widget>,
    side: adw::BreakpointConditionLengthType,
    length: f64,
) -> adw::Breakpoint {
    let condition = adw::BreakpointCondition::new_length(side, length, adw::LengthUnit::Sp);
    let breakpoint = adw::Breakpoint::new(condition);
    let weak = content.as_ref().downgrade();
    let hold = move || {
        if let Some(content) = weak.upgrade() {
            hold_focus(&content);
        }
    };
    breakpoint.connect_apply({
        let hold = hold.clone();
        move |_| hold()
    });
    breakpoint.connect_unapply(move |_| hold());
    breakpoint
}

fn hold_focus(content: &gtk::Widget) {
    let is_new = HELD.with_borrow_mut(|held| {
        if let Some((_, frames)) = held {
            *frames = FRAMES;
            return false;
        }
        let focus = content.root().and_then(|root| root.focus());
        *held = focus.map(|focus| (focus.downgrade(), FRAMES));
        held.is_some()
    });
    if !is_new {
        return;
    }
    let Some(root) = content.root() else { return };
    root.add_tick_callback(|root, _| {
        let done = HELD.with_borrow_mut(|held| {
            let (_, frames) = held.as_mut()?;
            *frames = frames.saturating_sub(1);
            if *frames == 0 { held.take() } else { None }
        });
        let Some((focus, _)) = done else { return glib::ControlFlow::Continue };
        let focus = focus.upgrade().filter(|focus| focus.is_mapped());
        if let Some(focus) = focus
            && root.focus().as_ref() != Some(&focus)
        {
            match focus.downcast_ref::<gtk::Text>() {
                // Otherwise the next key would replace all that was typed.
                Some(text) => text.grab_focus_without_selecting(),
                None => focus.grab_focus(),
            };
        }
        glib::ControlFlow::Break
    });
}
