//! The sideways scroll bars lie over the content. They must take no click that is meant for it.

use demo::known::folders;
use gtk::prelude::*;
use ui_kit::ViewKind;

use crate::stage::{Failure, Look, Stage, bounds, play, visit};

/// The scrolled window with the bar of a view, and that there is something to scroll.
fn scroller(stage: &Stage) -> Result<gtk::ScrolledWindow, Failure> {
    let mut found = None;
    visit(&stage.root(), &mut |widget| {
        if widget.has_css_class("slim-sideways-bar") {
            found = widget.downcast_ref::<gtk::ScrolledWindow>().cloned();
        }
    });
    let scroller = found.ok_or("no scrolled window")?;
    let along = scroller.hadjustment();
    if along.upper() <= along.page_size() {
        return Err("everything fits, so there is no bar".into());
    }
    Ok(scroller)
}

/// Clicks on the lowest pixels of what can be seen of these widgets.
async fn nothing_is_covered(
    stage: &Stage,
    view: &str,
    is_content: impl Fn(&gtk::Widget) -> bool,
) -> Result<(), Failure> {
    let scroller = scroller(stage)?;
    let bar = scroller.hscrollbar();
    let root = stage.root();
    for hovering in [false, true] {
        if hovering {
            // GTK does this when the pointer comes near.
            bar.add_css_class("hovering");
            stage.settle().await;
        }
        let shown = scroller.child().as_ref().and_then(bounds).ok_or("nothing scrolls")?;
        let mut content = Vec::new();
        visit(scroller.upcast_ref(), &mut |widget| {
            if is_content(widget) {
                content.extend(bounds(widget).and_then(|area| area.intersection(&shown)));
            }
        });
        let lowest = content.iter().map(|area| area.y() + area.height()).fold(0.0, f32::max);
        if lowest < shown.y() + shown.height() - 15.0 {
            return Err(format!("{view}: the content ends at {lowest}, far from the bar").into());
        }
        // GTK hides the bar after a while, and then nothing could be found out here.
        let own = bounds(bar.upcast_ref()).ok_or(format!("{view}: the bar is hidden"))?;
        let (x, y) = (f64::from(own.center().x()), f64::from(own.y() + own.height()) - 7.0);
        let at = root.pick(x, y, gtk::PickFlags::DEFAULT).ok_or("nothing at the bar")?;
        if at != bar && !at.is_ancestor(&bar) {
            let what = format!("{view}: {} is over the bar at {x}, {y}", at.type_());
            return Err(format!("{what}, hovering: {hovering}, {own:?}").into());
        }
        for area in content {
            let (x, end) = (f64::from(area.center().x()), f64::from(area.y() + area.height()));
            for y in [end - 1.0, end - 8.0] {
                let at = root.pick(x, y, gtk::PickFlags::DEFAULT);
                let at = at.ok_or(format!("{view}: nothing at {x}, {y}"))?;
                if at == bar || at.is_ancestor(&bar) {
                    let what = format!("{view}: the bar takes a click at {x}, {y}");
                    return Err(format!("{what}, hovering: {hovering}").into());
                }
            }
        }
        if hovering {
            bar.remove_css_class("hovering");
        }
    }
    Ok(())
}

#[test]
fn sideways_scroll_bars_take_no_click_from_the_content() {
    let name = "scroll_bars::sideways_scroll_bars_take_no_click_from_the_content";
    // A lane reaches beyond the lower edge.
    let look = Look { size: (900, 460), ..Look::default() };
    play(name, &[look], async |_, desktop| {
        let stage = desktop.open(None).await?;
        stage.go(ViewKind::Gantt, folders::HARBOR_DRONE).await?;
        nothing_is_covered(&stage, "the chart", |w| w.widget_name() == "gantt").await?;

        stage.go(ViewKind::Board, folders::HARBOR_DRONE).await?;
        let column = |widget: &gtk::Widget| widget.has_css_class("board-column");
        nothing_is_covered(&stage, "the board", column).await?;

        stage.root().activate_action("view.board-lanes", None)?;
        stage.settle().await;
        for letter in "assignee".chars() {
            stage.key(&letter.to_string()).await?;
        }
        stage.key("Return").await?;
        let has_lanes = || {
            let mut found = false;
            visit(&stage.root(), &mut |widget| found |= widget.has_css_class("board-lane"));
            found
        };
        stage.until("there are lanes", has_lanes).await?;
        stage.settle().await;
        nothing_is_covered(&stage, "the board with lanes", column).await
    });
}
