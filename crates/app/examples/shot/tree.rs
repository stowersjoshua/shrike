//! Finds widgets and writes down what is on screen.

use std::fmt::Write;

use anyhow::{Result, bail};
use gtk::graphene::{Point, Rect};
use gtk::prelude::*;
use gtk::{Accessible, gdk};
use ui_kit::describe;

use crate::scene::{Target, What};

/// Where a widget is in the window, popovers included.
fn bounds(widget: &gtk::Widget) -> Option<Rect> {
    let native = widget.native()?;
    let bounds = widget.compute_bounds(&native)?;
    let (x, y) = origin(&native)?;
    Some(Rect::new(bounds.x() + x, bounds.y() + y, bounds.width(), bounds.height()))
}

/// Where the content of a window or popover starts, seen from the window.
fn origin(native: &gtk::Native) -> Option<(f32, f32)> {
    let (x, y) = native.surface_transform();
    let mut at = Point::new(x as f32, y as f32);
    let mut surface = native.surface()?;
    while let Some(popup) = surface.downcast_ref::<gdk::Popup>() {
        at = Point::new(at.x() + popup.position_x() as f32, at.y() + popup.position_y() as f32);
        let parent = popup.parent()?;
        surface = parent;
    }
    Some((at.x(), at.y()))
}

/// Text that belongs to this widget itself, not to its children.
fn label(widget: &gtk::Widget) -> Option<String> {
    if let Some(label) = describe::label(widget) {
        return Some(label);
    }
    let text = if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        label.text()
    } else if let Some(text) = widget.downcast_ref::<gtk::Text>()
        && !text.property::<bool>("visibility")
    {
        // As on screen: what is typed here is nobody's business.
        "•".repeat(text.text().chars().count()).into()
    } else if let Some(text) = widget.downcast_ref::<gtk::Text>() {
        Some(text.text()).filter(|typed| !typed.is_empty()).or(text.placeholder_text())?
    } else if let Some(text) = widget.downcast_ref::<gtk::Inscription>() {
        text.text()?
    } else {
        widget.downcast_ref::<gtk::Image>()?.icon_name()?
    };
    (!text.is_empty()).then(|| text.to_string())
}

fn children(widget: &gtk::Widget) -> impl Iterator<Item = gtk::Widget> + use<> {
    std::iter::successors(widget.first_child(), WidgetExt::next_sibling)
}

/// They turn even without animations, so each picture would be another one. Leaves their place empty.
pub fn stop_spinners(widget: &gtk::Widget) {
    if widget.is::<adw::Spinner>() {
        widget.set_child_visible(false);
    }
    children(widget).for_each(|child| stop_spinners(&child));
}

/// Those that lie on top of the content, as if nothing had moved for a while.
pub fn hide_scroll_bars(widget: &gtk::Widget) {
    if widget.is::<gtk::Scrollbar>() && widget.has_css_class("overlay-indicator") {
        widget.set_opacity(0.0);
    }
    children(widget).for_each(|child| hide_scroll_bars(&child));
}

/// GTK names every widget after its type unless it is given a name.
fn name(widget: &gtk::Widget) -> Option<String> {
    let name = widget.widget_name();
    let own = !name.is_empty() && name != widget.type_().name();
    own.then(|| name.to_string())
}

fn is_on_screen(widget: &gtk::Widget) -> bool {
    widget.is_mapped() && widget.width() > 0 && widget.height() > 0
}

/// The point that a target means.
pub fn find(window: &gtk::Widget, target: &Target) -> Result<(f64, f64)> {
    let (dx, dy) = target.offset;
    let found = match &target.what {
        What::Point => return Ok((dx, dy)),
        What::Named(wanted) => {
            let mut found = Vec::new();
            search(window, &mut |widget| {
                if name(widget).as_deref() == Some(wanted) {
                    found.push((0, bounds(widget)));
                } else if label(widget).as_deref() == Some(wanted) {
                    // What is on top of the content is meant rather than what it covers.
                    let on = |above| widget.ancestor(above).is_some();
                    let depth = match () {
                        () if on(gtk::Popover::static_type()) => 1,
                        () if on(adw::Dialog::static_type()) => 2,
                        () => 3,
                    };
                    found.push((depth, bounds(widget)));
                }
            });
            found.sort_by_key(|(order, _)| *order);
            found.into_iter().find_map(|(_, bounds)| bounds)
        }
        What::Part(kind, wanted) => {
            let mut found = None;
            search(window, &mut |widget| {
                for part in describe::parts(widget) {
                    if part.kind == kind && part.label == *wanted && found.is_none() {
                        found = bounds(widget).map(|b| part.bounds.offset_r(b.x(), b.y()));
                    }
                }
            });
            found
        }
    };
    let Some(bounds) = found else { bail!("{:?} is not on screen", target.what) };
    let center = bounds.center();
    Ok((f64::from(center.x()) + dx, f64::from(center.y()) + dy))
}

fn search(widget: &gtk::Widget, visit: &mut impl FnMut(&gtk::Widget)) {
    if !is_on_screen(widget) {
        return;
    }
    visit(widget);
    for child in children(widget) {
        search(&child, visit);
    }
}

/// Everything on screen, one line each: role, label, name, state and bounds.
pub fn dump(window: &gtk::Widget) -> String {
    let mut out = String::new();
    write(window, 0, &mut out);
    out
}

fn write(widget: &gtk::Widget, depth: usize, out: &mut String) {
    if !is_on_screen(widget) {
        return;
    }
    let role = widget.upcast_ref::<Accessible>().accessible_role();
    let (label, name) = (label(widget), name(widget));
    // Layout boxes say nothing, so their children move up.
    let plain = matches!(
        role,
        gtk::AccessibleRole::Generic
            | gtk::AccessibleRole::Presentation
            | gtk::AccessibleRole::None
            | gtk::AccessibleRole::Group
    );
    let parts = describe::parts(widget);
    let shown = !plain || label.is_some() || name.is_some() || !parts.is_empty();
    if shown {
        line(out, depth, &format!("{role:?}").to_lowercase(), label.as_deref(), name.as_deref());
        let states = states(widget);
        if !states.is_empty() {
            let _written = write!(out, " [{}]", states.join(" "));
        }
        if let Some(b) = bounds(widget) {
            let _written = write!(out, " {}", rect(&b));
        }
        out.push('\n');
        let at = bounds(widget).unwrap_or_else(Rect::zero);
        for part in parts {
            line(out, depth + 1, part.kind, Some(&part.label), None);
            if !part.state.is_empty() {
                let _written = write!(out, " [{}]", part.state);
            }
            let _written = writeln!(out, " {}", rect(&part.bounds.offset_r(at.x(), at.y())));
        }
    }
    for child in children(widget) {
        write(&child, depth + usize::from(shown), out);
    }
}

fn line(out: &mut String, depth: usize, role: &str, label: Option<&str>, name: Option<&str>) {
    let _written = write!(out, "{:indent$}{role}", "", indent = depth * 2);
    if let Some(label) = label {
        let _written = write!(out, " {label:?}");
    }
    if let Some(name) = name {
        let _written = write!(out, " #{name}");
    }
}

fn rect(b: &Rect) -> String {
    format!("{},{} {}x{}", b.x().round(), b.y().round(), b.width().round(), b.height().round())
}

fn states(widget: &gtk::Widget) -> Vec<&'static str> {
    let flags = widget.state_flags();
    let mut states = Vec::new();
    for (flag, name) in [
        (gtk::StateFlags::FOCUSED, "focused"),
        (gtk::StateFlags::SELECTED, "selected"),
        (gtk::StateFlags::CHECKED, "checked"),
    ] {
        if flags.contains(flag) {
            states.push(name);
        }
    }
    // Only where it starts; everything inside is insensitive as well.
    let parent = widget.parent().is_none_or(|parent| parent.is_sensitive());
    if !widget.is_sensitive() && parent {
        states.push("disabled");
    }
    if widget.has_css_class("current") {
        states.push("current");
    }
    states
}
