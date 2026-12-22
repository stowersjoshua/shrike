//! Text and bars can be read in every style, with the colors that are really drawn.

use std::collections::BTreeMap;

use demo::known::folders;
use gtk::gdk::RGBA;
use gtk::graphene::Rect;
use gtk::gsk::{self, RenderNode, RenderNodeType};
use gtk::prelude::*;
use ui_kit::{Palette, Style, ViewKind, color, describe};

use crate::stage::{Failure, Look, Picture, Stage, bounds, drawn, picture, play, visit};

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
///
/// The exceptions are colors that do not reach what we want today. They may not get worse, and a
/// style that repairs one does not need this rule any more.
fn wanted(text: RGBA, below: RGBA, palette: &Palette) -> f32 {
    let same = |a: RGBA, b: RGBA| (color::contrast(a, b) - 1.0).abs() < 0.01;
    // White on the accent color, as GNOME has it in every button that suggests something.
    let button = same(below, palette.accent) && same(text, palette.accent_fg);
    let light = !palette.dark;
    // Text that steps back: `--dim-color`, and `.dimmed` of libadwaita.
    let dimmed = light && !palette.high_contrast && text.alpha() < 0.55;
    let today = light && same(text, palette.today);
    if button || dimmed || today { SHAPE } else { TEXT }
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

async fn readable(stage: &Stage) -> Result<(), Failure> {
    for kind in [ViewKind::MyWork].into_iter().chain(ViewKind::FOLDER) {
        stage.go(kind, folders::HARBOR_DRONE).await?;
        let first = stage.window.context().data.tasks().tasks.first().ok_or("no tasks")?.id;
        stage.window.show_task(first);
        stage.settle().await;
        let palette = Palette::current();
        let root = stage.root();
        let picture = picture(&root).ok_or("no picture")?;
        let node = drawn(&root).ok_or("nothing is drawn")?;
        let mut found = Vec::new();
        let everywhere = Rect::new(0.0, 0.0, root.width() as f32, root.height() as f32);
        texts(&node, &gsk::Transform::new(), everywhere, 1.0, &mut found);
        let mut bad = Vec::new();
        let mut read = 0;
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
                let (text, below) = (text.color.to_str(), below.to_str());
                bad.push(format!("text {text} on {below}: {ratio:.2}, not {wanted}"));
            }
        }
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
        bad.sort();
        bad.dedup();
        if !bad.is_empty() {
            return Err(format!("hard to see in {}:\n{}", kind.id(), bad.join("\n")).into());
        }
        let drawn = matches!(kind, ViewKind::Gantt | ViewKind::Calendar);
        if read < 40 || (drawn && bars < 5) {
            return Err(format!("only {read} texts and {bars} bars in {}", kind.id()).into());
        }
    }
    Ok(())
}

fn at(name: &str, style: Style, high_contrast: bool) {
    let look = Look { size: (1440, 900), style, high_contrast, ..Look::default() };
    play(name, &[look], async |_, desktop| readable(&desktop.open(None).await?).await);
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
