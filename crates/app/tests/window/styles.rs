//! Text and bars can be read in every style, with the colors that are really drawn.

use std::collections::BTreeMap;

use demo::known::folders;
use gtk::gdk::RGBA;
use gtk::graphene::Rect;
use gtk::gsk::{self, RenderNode, RenderNodeType};
use gtk::prelude::*;
use ui_kit::{
    Palette, Pick, Style, ViewKind, color, date_picker, describe, folder_picker, person_picker,
    pop_at, task_menu,
};

use crate::stage::{Failure, Look, Picture, Stage, bounds, drawn, picture, play, visit};
use crate::themes::theme;

/// A piece of text in the picture.
struct Text {
    at: Rect,
    color: RGBA,
}

/// Collects all text below a node. `room` is what the clips around it leave.
fn texts(node: &RenderNode, by: &gsk::Transform, room: Rect, opacity: f32, found: &mut Vec<Text>) {
    let place = |rect: &Rect| by.transform_bounds(rect).intersection(&room);
    match node.node_type() {
        RenderNodeType::TextNode => {
            let Some(text) = node.downcast_ref::<gsk::TextNode>() else { return };
            if let Some(at) = place(&node.bounds())
                && !text.has_color_glyphs()
            {
                let color = text.color();
                found.push(Text { at, color: color::alpha(color, color.alpha() * opacity) });
            }
        }
        RenderNodeType::TransformNode => {
            let Some(moved) = node.downcast_ref::<gsk::TransformNode>() else { return };
            let by = by.clone().transform(Some(&moved.transform()));
            texts(&moved.child(), &by, room, opacity, found);
        }
        RenderNodeType::OpacityNode => {
            let Some(faded) = node.downcast_ref::<gsk::OpacityNode>() else { return };
            texts(&faded.child(), by, room, opacity * faded.opacity(), found);
        }
        RenderNodeType::ClipNode | RenderNodeType::RoundedClipNode => {
            // The bounds of a clip are what is left of its child.
            let Some(room) = place(&node.bounds()) else { return };
            for child in node.children() {
                texts(&child, by, room, opacity, found);
            }
        }
        _ => {
            for child in node.children() {
                texts(&child, by, room, opacity, found);
            }
        }
    }
}

impl Picture {
    /// The colors in a rectangle, with how many pixels have each, the most frequent first.
    fn colors(&self, area: &Rect) -> Vec<(RGBA, usize)> {
        let mut counts = BTreeMap::<[u8; 4], usize>::new();
        let inside = |value: f32, end: usize| (value.max(0.0) as usize).min(end);
        let height = self.pixels.len() / 4 / self.width;
        for y in inside(area.y(), height)..inside((area.y() + area.height()).ceil(), height) {
            let row = &self.pixels[y * self.width * 4..][..self.width * 4];
            let (from, to) = (area.x(), (area.x() + area.width()).ceil());
            for pixel in &row.as_chunks::<4>().0[inside(from, self.width)..inside(to, self.width)] {
                *counts.entry(*pixel).or_default() += 1;
            }
        }
        let part = |value: u8| f32::from(value) / 255.0;
        let mut counts: Vec<_> = counts
            .into_iter()
            .map(|([b, g, r, _], count)| (RGBA::new(part(r), part(g), part(b), 1.0), count))
            .collect();
        counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        counts
    }
}

/// The research asks for these: text of this contrast, and shapes of that one.
const TEXT: f32 = 4.5;
const SHAPE: f32 = 3.0;

/// How much contrast this text needs at least.
fn wanted(text: RGBA, below: RGBA, palette: &Palette) -> f32 {
    let same = |a: RGBA, b: RGBA| (color::contrast(a, b) - 1.0).abs() < 0.01;
    // White on the accent color, as GNOME has it in every button that suggests something.
    let button = same(below, palette.accent) && same(text, palette.accent_fg);
    if button { SHAPE } else { TEXT }
}

/// The contrast of a bar with what is around it. Its text does not reach the first rows of
/// pixels, so what is there is its fill or its outline. A milestone is a diamond without text.
fn outline(picture: &Picture, bar: &Rect, below: RGBA) -> f32 {
    let (diamond, middle) = (bar.width() <= bar.height(), bar.height() / 2.0);
    let rows = if diamond { [middle; 4] } else { [0.0, 1.0, 2.0, 3.0] };
    let mut best = 0.0_f32;
    for row in rows {
        let row = Rect::new(bar.x() + 3.0, bar.y() + row, bar.width() - 6.0, 1.0);
        let colors = picture.colors(&row);
        if let Some((color, _)) = colors.first() {
            best = best.max(color::contrast(*color, below));
        }
    }
    best
}

/// Text in this widget, the window or a popover, that is hard to read, and how much there is in all.
fn unreadable(root: &gtk::Widget, picture: &Picture) -> Result<(Vec<String>, usize), Failure> {
    let palette = Palette::current();
    let node = drawn(root).ok_or("nothing is drawn")?;
    let mut found = Vec::new();
    let everywhere = Rect::new(0.0, 0.0, root.width() as f32, root.height() as f32);
    texts(&node, &gsk::Transform::new(), everywhere, 1.0, &mut found);
    let (mut bad, mut read) = (BTreeMap::new(), 0);
    for text in found {
        let colors = picture.colors(&text.at);
        let Some((below, _)) = colors.first().copied() else { continue };
        let shown = color::over(text.color, below);
        let ratio = color::contrast(shown, below);
        let best = colors.iter().map(|(color, _)| color::contrast(*color, below));
        // Not text that something else covers.
        read += usize::from(best.fold(0.0, f32::max) > 1.0 + (ratio - 1.0) * 0.7);
        let wanted = wanted(text.color, below, &palette);
        if ratio < wanted {
            let (at, text, below) = (text.at, text.color.to_str(), below.to_str());
            let place = format!("{},{}", at.x().round(), at.y().round());
            let what = format!("text {text} on {below}: {ratio:.2}, not {wanted}");
            bad.entry(what).or_insert(place);
        }
    }
    Ok((bad.into_iter().map(|(what, place)| format!("{what}, at {place}")).collect(), read))
}

fn fail_if(bad: Vec<String>, place: &str) -> Result<(), Failure> {
    if bad.is_empty() {
        return Ok(());
    }
    Err(format!("hard to see in {place}:\n{}", bad.join("\n")).into())
}

async fn readable(stage: &Stage) -> Result<(), Failure> {
    for kind in [ViewKind::MyWork].into_iter().chain(ViewKind::FOLDER) {
        stage.go(kind, folders::HARBOR_DRONE).await?;
        let first = stage.window.context().data.tasks().tasks.first().ok_or("no tasks")?.id;
        stage.window.show_task(first);
        stage.settle().await;
        let palette = Palette::current();
        let root = stage.root();
        let picture = picture(&root).ok_or("no picture")?;
        let (mut bad, read) = unreadable(&root, &picture)?;
        let everywhere = Rect::new(0.0, 0.0, root.width() as f32, root.height() as f32);
        // In the Gantt, tasks with parts of their own have a gray bracket in every style.
        let all_in_status_colors = kind == ViewKind::Calendar;
        let strong = if palette.high_contrast && all_in_status_colors { TEXT } else { SHAPE };
        let mut bars = 0;
        visit(&root, &mut |widget| {
            let Some(at) = bounds(widget) else { return };
            for part in describe::parts(widget).into_iter().filter(|part| part.kind == "bar") {
                let bar = part.bounds.offset_r(at.x(), at.y());
                let Some(bar) = bar.intersection(&everywhere).filter(|bar| bar.width() > 12.0)
                else {
                    continue;
                };
                bars += 1;
                let ratio = outline(&picture, &bar, palette.view_bg);
                if ratio < strong {
                    bad.push(format!("the bar \"{}\": {ratio:.2}, not {strong}", part.label));
                }
            }
        });
        fail_if(bad, kind.id())?;
        let drawn = matches!(kind, ViewKind::Gantt | ViewKind::Calendar);
        if read < 40 || (drawn && bars < 5) {
            return Err(format!("only {read} texts and {bars} bars in {}", kind.id()).into());
        }
    }
    for page in [app::Page::Recent, app::Page::Pending] {
        stage.window.go(page);
        stage.settle().await;
        let picture = picture(&stage.root()).ok_or("no picture")?;
        fail_if(unreadable(&stage.root(), &picture)?.0, &format!("{page:?}"))?;
    }
    on_top(stage).await
}

/// What opens above a view: the menu on a task, pickers with rows, notes and dates, and the
/// palette.
async fn on_top(stage: &Stage) -> Result<(), Failure> {
    stage.go(ViewKind::Table, folders::HARBOR_DRONE).await?;
    let context = stage.window.context();
    let view = stage.named(ViewKind::Table.id()).ok_or("no table")?;
    let catalog = context.data.catalog();
    let popovers = [
        ("the menu", task_menu(&[])),
        ("the people", person_picker(&catalog, Vec::new(), Pick::Many, |_| {})),
        ("the folders", folder_picker(&catalog, Vec::new(), Pick::Many, |_| {})),
        ("the dates", date_picker(context.data.clock(), None, true, |_| {})),
    ];
    for (name, popover) in popovers {
        pop_at(&popover, &view, Some(gtk::gdk::Rectangle::new(200, 60, 1, 1)));
        stage.until("it is open", || popover.is_mapped()).await?;
        stage.settle().await;
        let picture = picture(popover.upcast_ref()).ok_or("no picture")?;
        let (bad, read) = unreadable(popover.upcast_ref(), &picture)?;
        fail_if(bad, name)?;
        if read < 5 {
            return Err(format!("only {read} texts in {name}").into());
        }
        popover.popdown();
        stage.until("it is closed", || popover.parent().is_none()).await?;
    }
    stage.key("ctrl+k").await?;
    // By itself, because the text of the view goes on behind it.
    let palette = stage.named("palette").ok_or("no palette")?;
    let picture = picture(&palette).ok_or("no picture")?;
    let (bad, read) = unreadable(&palette, &picture)?;
    fail_if(bad, "the palette")?;
    if read < 5 {
        return Err(format!("only {read} texts in the palette").into());
    }
    Ok(())
}

fn at(name: &str, style: Style, high_contrast: bool) {
    let look = Look { size: (1440, 900), style, high_contrast, ..Look::default() };
    play(name, &[look], async |_, desktop| readable(&desktop.open(None).await?).await);
}

/// With a palette that matugen made from a wallpaper.
fn with_wallpaper(name: &str, style: Style, file: &'static str) {
    let look = Look { size: (1440, 900), style, ..Look::default() };
    play(name, &[look], async move |_, desktop| {
        let before = Palette::current();
        let stage = desktop.open(Some(&theme(file))).await?;
        let is_used = || Palette::current().accent != before.accent;
        stage.until("the colors of the wallpaper are used", is_used).await?;
        stage.settle().await;
        readable(&stage).await
    });
}

#[test]
fn cap_adaptive__styles_wallpaper_plum() {
    let name = "styles::cap_adaptive__styles_wallpaper_plum";
    with_wallpaper(name, Style::Light, "matugen-plum.css");
}

#[test]
fn cap_adaptive__styles_wallpaper_plum_dark() {
    let name = "styles::cap_adaptive__styles_wallpaper_plum_dark";
    with_wallpaper(name, Style::Dark, "matugen-plum.css");
}

#[test]
fn cap_adaptive__styles_wallpaper_moss() {
    let name = "styles::cap_adaptive__styles_wallpaper_moss";
    with_wallpaper(name, Style::Light, "matugen-moss.css");
}

#[test]
fn cap_adaptive__styles_wallpaper_moss_dark() {
    let name = "styles::cap_adaptive__styles_wallpaper_moss_dark";
    with_wallpaper(name, Style::Dark, "matugen-moss.css");
}

#[test]
fn cap_adaptive__styles_light() {
    at("styles::cap_adaptive__styles_light", Style::Light, false);
}

#[test]
fn cap_adaptive__styles_dark() {
    at("styles::cap_adaptive__styles_dark", Style::Dark, false);
}

#[test]
fn cap_adaptive__styles_high_contrast() {
    at("styles::cap_adaptive__styles_high_contrast", Style::Light, true);
}

#[test]
fn cap_adaptive__styles_high_contrast_dark() {
    at("styles::cap_adaptive__styles_high_contrast_dark", Style::Dark, true);
}
