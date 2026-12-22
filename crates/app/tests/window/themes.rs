//! The user's theme file: every widget and canvas takes its colors at once, and whatever is
//! missing in it comes from the system.
//!
//! A window that starts with a file shows how things must look. The window of the test gets the
//! same file later, and its picture has to become the same, pixel for pixel.

use std::path::{Path, PathBuf};

use demo::known::{folders, tasks};
use gtk::gdk::RGBA;
use gtk::prelude::*;
use ui_kit::{Palette, Style, ViewKind, color};

use crate::stage::{Desktop, Failure, Look, Picture, Stage, pause, picture, play, visit};

const VIEWS: [ViewKind; 5] =
    [ViewKind::MyWork, ViewKind::Table, ViewKind::Board, ViewKind::Gantt, ViewKind::Calendar];

/// "Within a second": this many turns of the main loop, 10 ms apart. A busy machine makes the
/// turns longer, but not more.
const TURNS: usize = 100;

pub fn theme(name: &str) -> PathBuf {
    let themes = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/golden/themes");
    Path::new(themes).join(name)
}

async fn open(desktop: &Desktop, theme: Option<&Path>) -> Result<Stage, Failure> {
    let stage = desktop.open(theme).await?;
    // Otherwise the scroll bars fade away after a while, and two pictures differ by that.
    gtk::Settings::default().ok_or("no display")?.set_gtk_overlay_scrolling(false);
    stage.settle().await;
    Ok(stage)
}

/// Opens a view with a task beside it, which shows widgets of all kinds.
async fn show(stage: &Stage, kind: ViewKind) -> Result<(), Failure> {
    stage.go(kind, folders::HARBOR_DRONE).await?;
    stage.window.show_task(tasks::SHORELINE_DRIFT);
    stage.settle().await;
    Ok(())
}

fn look_at(stage: &Stage) -> Result<Picture, Failure> {
    Ok(picture(&stage.root()).ok_or("nothing is drawn")?)
}

/// Waits at most a second until the window looks like this.
async fn becomes(stage: &Stage, wanted: &Picture, what: &str) -> Result<(), Failure> {
    for turn in 1..=TURNS {
        pause(10).await;
        // Taking a picture keeps the main loop busy, so not on every turn. There is none while the
        // window waits for its new layout.
        let look = [15, 40, 70, TURNS].contains(&turn);
        if look && look_at(stage).is_ok_and(|now| now == *wanted) {
            return Ok(());
        }
    }
    let differ = look_at(stage)?.differs_from(wanted);
    Err(format!("after a second, {differ} pixels are not as {what}").into())
}

impl Picture {
    fn differs_from(&self, other: &Self) -> usize {
        let pixels = |picture: &Self| picture.pixels.as_chunks::<4>().0.to_vec();
        pixels(self).iter().zip(pixels(other)).filter(|(a, b)| **a != *b).count()
    }

    fn save(&self, path: &Path) -> Result<(), Failure> {
        Ok(std::fs::write(path, &self.pixels)?)
    }

    fn load(path: &Path, like: &Self) -> Result<Self, Failure> {
        Ok(Self { width: like.width, pixels: std::fs::read(path)? })
    }
}

/// A palette is written to the theme file while the application runs, in the ways that programs
/// do it: into a folder that is not there yet, renamed into place, or over the old text.
async fn follows(run: usize, desktop: Desktop) -> Result<(), Failure> {
    let saved = |kind: ViewKind| desktop.files.join(kind.id());
    if run == 0 {
        let stage = open(&desktop, Some(&theme("matugen-plum.css"))).await?;
        for kind in VIEWS {
            show(&stage, kind).await?;
            look_at(&stage)?.save(&saved(kind))?;
        }
        return Ok(());
    }
    let file = desktop.files.join("config/theme.css");
    let stage = open(&desktop, Some(&file)).await?;
    for (at, kind) in VIEWS.into_iter().enumerate() {
        show(&stage, kind).await?;
        let before = look_at(&stage)?;
        let wanted = Picture::load(&saved(kind), &before)?;
        if before.differs_from(&wanted) < before.pixels.len() / 4 / 2 {
            return Err("the two themes look too much alike to tell anything".into());
        }
        if at % 2 == 0 {
            let fresh = file.with_extension("new");
            std::fs::copy(theme("matugen-plum.css"), &fresh)?;
            std::fs::rename(&fresh, &file)?;
        } else {
            std::fs::write(&file, std::fs::read(theme("matugen-plum.css"))?)?;
        }
        becomes(&stage, &wanted, &format!("the new theme wants in {}", kind.id())).await?;
        // The next view is opened with other colors.
        let plum = Palette::current();
        std::fs::write(&file, std::fs::read(theme("matugen-moss.css"))?)?;
        stage.until("the other theme is back", || Palette::current() != plum).await?;
    }
    Ok(())
}

#[test]
fn cap_theming__palette_file_changes_every_view_within_a_second() {
    let name = "themes::cap_theming__palette_file_changes_every_view_within_a_second";
    play(name, &[LOOK; 2], follows);
}

#[test]
fn cap_theming__palette_file_changes_every_dark_view_within_a_second() {
    let name = "themes::cap_theming__palette_file_changes_every_dark_view_within_a_second";
    play(name, &[Look { style: Style::Dark, ..LOOK }; 2], follows);
}

/// Not GNOME's usual accent color, so that a blue that is written down somewhere is noticed.
const LOOK: Look = Look {
    size: (1280, 800),
    style: Style::Light,
    high_contrast: false,
    accent: "green",
    text_scale: 1.0,
};

/// Without a theme, with this one from the start, and with this one after a complete one: the
/// first run saves how the system looks, and `check` compares the others with it.
fn falls_back(name: &str, css: Option<&'static [u8]>, check: Check) {
    play(name, &[LOOK; 2], async move |run, desktop| {
        let kind = ViewKind::Gantt;
        let saved = desktop.files.join("system");
        if run == 0 {
            let stage = open(&desktop, None).await?;
            show(&stage, kind).await?;
            return look_at(&stage)?.save(&saved);
        }
        let file = desktop.files.join("theme.css");
        let write = |css: Option<&[u8]>| match css {
            Some(css) => std::fs::write(&file, css),
            None if file.exists() => std::fs::remove_file(&file),
            None => Ok(()),
        };
        write(css)?;
        let stage = open(&desktop, Some(&file)).await?;
        show(&stage, kind).await?;
        let started = look_at(&stage)?;
        check(&started, &Picture::load(&saved, &started)?)?;

        let before = Palette::current();
        write(Some(&std::fs::read(theme("matugen-moss.css"))?))?;
        stage.until("a complete theme is used", || Palette::current() != before).await?;
        stage.settle().await;
        if look_at(&stage)? == started {
            return Err("the complete theme changed nothing".into());
        }
        write(css)?;
        becomes(&stage, &started, "when the application started with this file").await
    });
}

type Check = fn(now: &Picture, system: &Picture) -> Result<(), Failure>;

/// Nothing usable is in the file.
fn all_from_the_system(now: &Picture, system: &Picture) -> Result<(), Failure> {
    match now.differs_from(system) {
        0 => Ok(()),
        differ => Err(format!("{differ} pixels are not the same as without a theme").into()),
    }
}

/// Only the accent color is in the file.
fn accent_from_the_file(now: &Picture, system: &Picture, accent: &str) -> Result<(), Failure> {
    let palette = Palette::current();
    if palette.accent != RGBA::parse(accent)? {
        return Err(format!("the accent color is {}", palette.accent).into());
    }
    let (differ, all) = (now.differs_from(system), now.pixels.len() / 4);
    // A few buttons and the selected task have the accent color.
    if differ == 0 || differ > all / 10 {
        return Err(format!("{differ} of {all} pixels are not the same as without a theme").into());
    }
    Ok(())
}

#[test]
fn cap_theming__fallback_missing_file() {
    falls_back("themes::cap_theming__fallback_missing_file", None, all_from_the_system);
}

#[test]
fn cap_theming__fallback_empty_file() {
    falls_back("themes::cap_theming__fallback_empty_file", Some(b""), all_from_the_system);
}

#[test]
fn cap_theming__fallback_invalid_file() {
    // Not even text.
    let css = b"\x89PNG\r\n\x1a\n\0\0\0{{{ ;;; :root \xff\xfe}} @media";
    falls_back("themes::cap_theming__fallback_invalid_file", Some(css), all_from_the_system);
}

#[test]
fn cap_theming__fallback_broken_file() {
    let css = include_bytes!("../../../../tests/golden/themes/broken.css");
    falls_back("themes::cap_theming__fallback_broken_file", Some(css), |now, system| {
        accent_from_the_file(now, system, "#00695c")
    });
}

#[test]
fn cap_theming__fallback_partial_file() {
    let css = include_bytes!("../../../../tests/golden/themes/partial.css");
    falls_back("themes::cap_theming__fallback_partial_file", Some(css), |now, system| {
        accent_from_the_file(now, system, "#a0005a")
    });
}

/// The color that covers most of the box of a checkbox.
fn ground(root: &gtk::Widget, button: &gtk::CheckButton) -> Option<RGBA> {
    let picture = picture(root)?;
    let area = button.first_child()?.compute_bounds(root)?;
    let (left, width) = (area.x() as usize, area.width() as usize);
    let rows = picture.pixels.as_chunks::<4>().0.chunks(picture.width);
    let rows = rows.skip(area.y() as usize).take(area.height() as usize);
    let mut counts = std::collections::HashMap::<[u8; 4], usize>::new();
    for pixel in rows.flat_map(|row| row.iter().skip(left).take(width)) {
        *counts.entry(*pixel).or_default() += 1;
    }
    let most = counts.into_iter().max_by_key(|(_, count)| *count)?.0;
    let [blue, green, red, _] = most.map(|channel| f32::from(channel) / 255.0);
    Some(RGBA::new(red, green, blue, 1.0))
}

/// Palettes from a wallpaper often have a light accent color, and not all of them bring a dark
/// color for what lies on it.
async fn marks_stand_out(stage: Stage, file: PathBuf) -> Result<(), Failure> {
    stage.go(ViewKind::Table, folders::ESTUARY_MAPPER).await?;
    stage.window.show_task(tasks::EVERY_FIELD);
    stage.until("the task is open", || stage.named("detail-dates").is_some()).await?;
    stage.settle().await;
    let mut found = None;
    visit(&stage.root(), &mut |widget| {
        if let Some(button) = widget.downcast_ref::<gtk::CheckButton>() {
            found.get_or_insert_with(|| button.clone());
        }
    });
    let button = found.ok_or("no checkbox")?;
    if !button.is_active() {
        return Err("the checkbox is not ticked".into());
    }
    let mark = button.first_child().ok_or("no mark")?;
    for accent in ["#f9e2af", "#a6e3a1", "#ffffff", "#c88800", "#3584e4", "#8839ef", "#000000"] {
        for on_it in ["#ffffff", "#1e1e2e"] {
            let before = Palette::current();
            let css =
                format!(":root {{ --accent-bg-color: {accent}; --accent-fg-color: {on_it}; }}");
            std::fs::write(&file, css)?;
            stage.until("the accent color is used", || Palette::current() != before).await?;
            for state in [gtk::StateFlags::NORMAL, gtk::StateFlags::PRELIGHT] {
                mark.set_state_flags(state, false);
                stage.settle().await;
                let ground = ground(&stage.root(), &button).ok_or("no picture")?;
                let ratio = color::contrast(ground, RGBA::parse(on_it)?);
                if ratio < 3.0 {
                    let what = format!("{on_it} on {accent}, {state:?}");
                    return Err(format!("{what}: a contrast of {ratio:.2} on {ground}").into());
                }
                mark.unset_state_flags(state);
            }
            let palette = Palette::current();
            if color::contrast(palette.accent_mark_bg, palette.accent_fg) < 3.0 {
                return Err(format!("drawn by hand, {on_it} on {accent}").into());
            }
        }
    }
    Ok(())
}

#[test]
fn cap_adaptive__styles_check_marks_stand_out_on_every_accent_color() {
    let name = "themes::cap_adaptive__styles_check_marks_stand_out_on_every_accent_color";
    play(name, &[LOOK, Look { style: Style::Dark, ..LOOK }], async |_, desktop| {
        let file = desktop.files.join("theme.css");
        marks_stand_out(open(&desktop, Some(&file)).await?, file).await
    });
}
