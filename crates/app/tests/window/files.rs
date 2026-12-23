//! Files of a task: shown over the window, handed to other programs, and what they take on disk.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use demo::DemoBackend;
use demo::known::{folders, tasks};
use gtk::{gdk, glib};
use model::{Backend, Edit, SyncPhase};
use ui_kit::{Style, ViewKind, describe};

use crate::stage::{Desktop, Failure, LEFT, Look, Stage, pause, play, visit};
use crate::styles::all_readable;
use crate::themes::theme;
use crate::widths::{all_fits, is_in};

/// Its files, in the order of the list.
const NAMES: [&str; 9] = [
    "cast-01.csv",
    "cast-02.csv",
    "profile-plot.png",
    "winch.jpg",
    "notes.txt",
    "probe-manual.pdf",
    "sound velocity profiles, all casts, corrected for the broken pressure sensor, second \
     attempt, final, really final (copy).xlsx",
    "raw-casts.tar.zst",
    "قياسات الأعماق.csv",
];
/// The middle of the window, with the size that these tests use.
const MIDDLE: (f64, f64) = (640.0, 400.0);

fn at(name: &str, act: impl AsyncFn(Desktop) -> Result<(), Failure> + 'static) {
    play(name, &[Look::default()], async move |_, desktop| act(desktop).await);
}

/// The window with the task of [`NAMES`].
async fn files(desktop: &Desktop, demo: DemoBackend) -> Result<Stage, Failure> {
    let stage = desktop.open_with(None, demo).await?;
    list(&stage).await?;
    Ok(stage)
}

async fn list(stage: &Stage) -> Result<(), Failure> {
    stage.go(ViewKind::Table, folders::ESTUARY_MAPPER).await?;
    stage.window.show_task(tasks::MANY_ATTACHMENTS);
    stage.until("the files are listed", || button(stage, NAMES[0]).is_some()).await?;
    stage.settle().await;
    Ok(())
}

/// The button with this name in the list. Clicking it opens the file.
fn button(stage: &Stage, label: &str) -> Option<gtk::Button> {
    let mut found = None;
    visit(&stage.root(), &mut |widget| {
        if let Some(button) = widget.downcast_ref::<gtk::Button>()
            && describe::label(button).as_deref() == Some(label)
        {
            found.get_or_insert_with(|| button.clone());
        }
    });
    found
}

/// Opens a file as somebody with a keyboard does.
async fn open(stage: &Stage, name: &str) -> Result<(), Failure> {
    let button = button(stage, name).ok_or(format!("{name} is not listed"))?;
    button.grab_focus();
    stage.key("Return").await
}

/// Opens a file and waits until this part of the view is there.
async fn see(stage: &Stage, name: &str, part: &str) -> Result<(), Failure> {
    open(stage, name).await?;
    stage.until(&format!("{name} is shown as {part}"), || stage.named(part).is_some()).await?;
    stage.settle().await;
    if stage.named("viewer-name").map(|name| words(&name)).as_deref() != Some(name) {
        return Err(format!("the view does not name {name}").into());
    }
    Ok(())
}

/// Attaches a file with this content to the task.
async fn add(stage: &Stage, name: &str, content: &[u8]) -> Result<(), Failure> {
    let path = glib::home_dir().join(name);
    std::fs::write(&path, content)?;
    let edit = Edit::AddAttachment { task: tasks::MANY_ATTACHMENTS, path };
    stage.window.context().edits.submit_one("Attached", edit);
    stage.until(&format!("{name} is listed"), || button(stage, name).is_some()).await?;
    stage.settle().await;
    Ok(())
}

/// All text in a widget, a line for each part.
fn words(widget: &gtk::Widget) -> String {
    let mut words = Vec::new();
    visit(widget, &mut |widget| {
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            words.push(label.text().to_string());
        } else if let Some(view) = widget.downcast_ref::<gtk::TextView>() {
            words.push(text(view));
        }
    });
    words.join("\n")
}

fn text(view: &gtk::TextView) -> String {
    let buffer = view.buffer();
    buffer.text(&buffer.start_iter(), &buffer.end_iter(), true).into()
}

fn says(stage: &Stage, name: &str) -> String {
    stage.named(name).map(|widget| words(&widget)).unwrap_or_default()
}

fn is_open(stage: &Stage) -> bool {
    stage.named("viewer").is_some()
}

/// What the picture says about itself, such as "480 × 300 at 100%".
fn picture(stage: &Stage) -> String {
    let parts = stage.named("viewer-picture").map(|canvas| describe::parts(&canvas));
    parts.unwrap_or_default().first().map(|part| part.state.clone()).unwrap_or_default()
}

/// The upper left corner of what is seen of the picture, and its size.
fn place(stage: &Stage) -> Option<(f64, f64)> {
    let canvas = stage.named("viewer-picture")?.downcast::<gtk::Widget>().ok()?;
    let scrolls = canvas.dynamic_cast::<gtk::Scrollable>().ok()?;
    Some((scrolls.hadjustment()?.value(), scrolls.vadjustment()?.value()))
}

/// Registers a program for all files. It writes down what it was given.
fn stand_in_program() -> Result<PathBuf, Failure> {
    let (home, data) = (glib::home_dir(), glib::user_data_dir().join("applications"));
    let (log, program) = (home.join("opened"), home.join("open.sh"));
    std::fs::write(&log, "")?;
    std::fs::write(&program, format!("#!/bin/sh\necho \"$1\" >> {}\n", log.display()))?;
    std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    std::fs::create_dir_all(&data)?;
    let types =
        ["application/pdf", "application/x-zstd-compressed-tar", "application/zstd", "text/plain"];
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Opener\nExec={} %f\nMimeType={};\n",
        program.display(),
        types.join(";")
    );
    std::fs::write(data.join("opener.desktop"), entry)?;
    let defaults: Vec<_> = types.iter().map(|kind| format!("{kind}=opener.desktop\n")).collect();
    let defaults = format!("[Default Applications]\n{}", defaults.concat());
    std::fs::write(data.join("mimeapps.list"), defaults)?;
    Ok(log)
}

fn opened(log: &Path) -> String {
    std::fs::read_to_string(log).unwrap_or_default()
}

/// A picture of one color, except for its left half.
fn png(width: usize, height: usize) -> Vec<u8> {
    let mut pixels = vec![220; width * height * 3];
    for row in pixels.chunks_mut(width * 3) {
        row[..width / 2 * 3].fill(40);
    }
    let (wide, high) = (width as i32, height as i32);
    let pixels = glib::Bytes::from_owned(pixels);
    let format = gdk::MemoryFormat::R8g8b8;
    gdk::MemoryTexture::new(wide, high, format, &pixels, width * 3).save_to_png_bytes().to_vec()
}

#[test]
fn cap_attachments__view_opens_over_the_window_and_goes_back_to_the_row() {
    let name = "files::cap_attachments__view_opens_over_the_window_and_goes_back_to_the_row";
    at(name, async |desktop| {
        let stage = files(&desktop, DemoBackend::new()).await?;
        see(&stage, "profile-plot.png", "viewer-picture").await?;
        assert_eq!(says(&stage, "viewer-position"), "3 of 9");
        assert_eq!(says(&stage, "viewer-about"), "480 × 300 · 240 kB");
        assert_eq!(stage.named("viewer").map(|v| (v.width(), v.height())), Some(stage.size));
        assert!(is_in(&stage, "viewer") && stage.named("table").is_none());

        // The keys of what is below do nothing, and Ctrl+W does not close the window.
        stage.key("ctrl+3").await?;
        stage.key("ctrl+k").await?;
        assert!(is_in(&stage, "viewer") && stage.named("palette").is_none());
        stage.key("Escape").await?;
        assert!(!is_open(&stage) && stage.named("table").is_some());
        assert_eq!(stage.focus(), button(&stage, "profile-plot.png").map(Cast::upcast));

        // The row of the file that was seen last.
        see(&stage, "profile-plot.png", "viewer-picture").await?;
        stage.key("Right").await?;
        stage.key("Right").await?;
        stage.until("the text is there", || stage.named("viewer-text").is_some()).await?;
        stage.key("ctrl+w").await?;
        assert!(!is_open(&stage));
        assert!(stage.window.window().is_visible(), "only the file is closed");
        assert_eq!(stage.focus(), button(&stage, "notes.txt").map(Cast::upcast));

        // So does the button in the corner, where windows have the one that closes them.
        see(&stage, "notes.txt", "viewer-text").await?;
        let close = stage.named("viewer-close").and_downcast::<gtk::Button>();
        close.expect("a button closes the file").emit_clicked();
        stage.until("the file is closed", || !is_open(&stage)).await?;
        assert!(stage.window.window().is_visible(), "only the file is closed");
        stage.key("ctrl+k").await?;
        assert!(stage.named("palette").is_some(), "the keys of the window are back");
        Ok(())
    });
}

#[test]
fn cap_attachments__view_goes_through_all_files_and_starts_nothing() {
    let name = "files::cap_attachments__view_goes_through_all_files_and_starts_nothing";
    at(name, async |desktop| {
        let log = stand_in_program()?;
        let stage = files(&desktop, DemoBackend::new()).await?;
        see(&stage, NAMES[0], "viewer-text").await?;
        for (place, name) in NAMES.into_iter().enumerate() {
            arrives(&stage, place).await?;
            assert_eq!(says(&stage, "viewer-name"), name);
            assert!(is_in(&stage, "viewer"), "{name} loses the focus");
            stage.key("Right").await?;
        }
        assert_eq!(says(&stage, "viewer-position"), "9 of 9", "there is an end");
        for _ in 0..3 {
            stage.key("Left").await?;
        }
        let page = says(&stage, "viewer-page");
        assert_eq!(page, "probe-manual.pdf\n9.7 MB\nOpen", "what is known of it");
        pause(300).await;
        assert_eq!(opened(&log), "", "going through starts no program");

        // The focus is on the button.
        stage.key("Return").await?;
        stage.until("the program got it", || opened(&log).contains("probe-manual.pdf")).await?;
        assert!(is_open(&stage));
        stage.key("Escape").await?;

        // The same from the list, where a click is meant for the program.
        open(&stage, "raw-casts.tar.zst").await?;
        stage.until("the program got it", || opened(&log).contains("raw-casts.tar.zst")).await?;
        assert!(!is_open(&stage));

        // And what is shown inside has a way to the program too.
        see(&stage, "notes.txt", "viewer-text").await?;
        stage.key("ctrl+o").await?;
        stage.until("the program got it", || opened(&log).contains("notes.txt")).await?;
        assert_eq!(opened(&log).lines().count(), 3);
        Ok(())
    });
}

#[test]
fn cap_attachments__view_shows_pictures_in_any_size() {
    let name = "files::cap_attachments__view_shows_pictures_in_any_size";
    at(name, async |desktop| {
        let mut stage = files(&desktop, DemoBackend::new()).await?;
        // Smaller than the window: never larger than it is.
        see(&stage, "profile-plot.png", "viewer-picture").await?;
        assert_eq!(picture(&stage), "480 × 300 at 100%");
        stage.key("Escape").await?;

        add(&stage, "wide.png", &png(4000, 1000)).await?;
        see(&stage, "wide.png", "viewer-picture").await?;
        assert_eq!(picture(&stage), "4000 × 1000 at 31%", "all of it fits");
        assert_eq!(place(&stage), Some((0.0, 0.0)));
        stage.key("0").await?;
        assert_eq!(picture(&stage), "4000 × 1000 at 100%");
        let (x, y) = place(&stage).ok_or("no picture")?;
        assert!((x - 1360.0).abs() < 1.0 && y > 50.0, "the middle stays there: {x}, {y}");
        stage.key("+").await?;
        assert_eq!(picture(&stage), "4000 × 1000 at 150%");
        stage.key("-").await?;
        stage.key("-").await?;
        assert_eq!(picture(&stage), "4000 × 1000 at 80%");
        stage.key("0").await?;
        assert_eq!(picture(&stage), "4000 × 1000 at 31%");

        // At a corner, which has to stay below the pointer.
        stage.point(|input| input.move_to((20.0, 300.0))).await?;
        for down in [true, false, true, false] {
            stage.point(|input| input.button(LEFT, down)).await?;
        }
        assert_eq!(picture(&stage), "4000 × 1000 at 100%");
        let (x, _) = place(&stage).ok_or("no picture")?;
        assert!(x < 100.0, "a double click enlarges what it is on, not {x}");

        // Taking hold of it moves it, and so do the keys and the wheel.
        stage.point(|input| input.move_to(MIDDLE)).await?;
        stage.point(|input| input.button(LEFT, true)).await?;
        stage.point(|input| input.move_to((440.0, 380.0))).await?;
        stage.point(|input| input.button(LEFT, false)).await?;
        let (moved, down) = place(&stage).ok_or("no picture")?;
        assert!((moved - x - 200.0).abs() < 2.0, "{x} and then {moved}");
        stage.key("ctrl+Right").await?;
        let (after, _) = place(&stage).ok_or("no picture")?;
        assert!(after > moved + 100.0, "{moved} and then {after}");
        stage.point(|input| input.scroll(30.0)).await?;
        let (_, lower) = place(&stage).ok_or("no picture")?;
        assert!(lower > down, "{down} and then {lower}");

        stage.point(|input| input.modifiers(&["ctrl"], true)).await?;
        stage.point(|input| input.scroll(-40.0)).await?;
        stage.point(|input| input.modifiers(&["ctrl"], false)).await?;
        let zoomed = picture(&stage);
        assert!(zoomed != "4000 × 1000 at 100%", "the wheel zooms with Ctrl");

        // All of it stays all of it when the window changes.
        stage.key("0").await?;
        stage.resize((700, 800)).await?;
        assert_eq!(picture(&stage), "4000 × 1000 at 17%");
        Ok(())
    });
}

#[test]
fn cap_attachments__view_survives_damaged_and_huge_pictures() {
    let name = "files::cap_attachments__view_survives_damaged_and_huge_pictures";
    at(name, async |desktop| {
        let stage = files(&desktop, DemoBackend::new()).await?;
        let small = png(40, 30);
        add(&stage, "cut.png", &small[..small.len() / 2]).await?;
        see(&stage, "cut.png", "viewer-page").await?;
        assert!(says(&stage, "viewer-page").contains("damaged"));
        assert!(stage.named("viewer-page-button").is_some(), "another program may do better");
        stage.key("Escape").await?;

        // Some bytes that ask for 40 GB of memory.
        let mut bomb = small.clone();
        for at in [16, 20] {
            bomb[at..at + 4].copy_from_slice(&100_000_u32.to_be_bytes());
        }
        add(&stage, "bomb.png", &bomb).await?;
        see(&stage, "bomb.png", "viewer-page").await?;
        assert!(says(&stage, "viewer-page").contains("100000 × 100000 pixels"));
        stage.key("Escape").await?;

        // The window goes on while a large one is decoded.
        add(&stage, "map.png", &png(7000, 5000)).await?;
        let turns = Rc::new(Cell::new(0));
        let count = glib::timeout_add_local(Duration::from_millis(5), {
            let turns = turns.clone();
            move || {
                turns.set(turns.get() + 1);
                glib::ControlFlow::Continue
            }
        });
        button(&stage, "map.png").ok_or("not listed")?.emit_clicked();
        turns.set(0);
        while stage.named("viewer-picture").is_none() {
            if turns.get() > 4000 {
                return Err("the picture never came".into());
            }
            pause(5).await;
        }
        count.remove();
        assert!(turns.get() >= 5, "the window stood still: {} turns", turns.get());
        Ok(())
    });
}

#[test]
fn cap_attachments__view_loads_nothing_that_a_file_names() {
    let name = "files::cap_attachments__view_loads_nothing_that_a_file_names";
    at(name, async |desktop| {
        let stage = files(&desktop, DemoBackend::new()).await?;
        let server = std::net::TcpListener::bind("127.0.0.1:0")?;
        server.set_nonblocking(true)?;
        let far = format!("http://{}/pixel.png", server.local_addr()?);
        let svg = format!(
            "<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' \
             width='60' height='40'><rect width='30' height='40' fill='teal'/>\
             <image href='{far}' xlink:href='{far}' x='30' width='30' height='40'/></svg>"
        );
        add(&stage, "logo.svg", svg.as_bytes()).await?;
        see(&stage, "logo.svg", "viewer-picture").await?;
        assert_eq!(picture(&stage), "60 × 40 at 100%");
        stage.key("Escape").await?;

        let html = format!("<h1>Tides</h1><img src=\"{far}\"><script>alert(1)</script>");
        add(&stage, "tides.html", html.as_bytes()).await?;
        see(&stage, "tides.html", "viewer-text").await?;
        assert_eq!(says(&stage, "viewer-text"), html, "its source, not a page");
        pause(300).await;
        let asked = server.accept().map(|_| ()).map_err(|error| error.kind());
        assert_eq!(asked, Err(std::io::ErrorKind::WouldBlock), "somebody asked for {far}");
        Ok(())
    });
}

#[test]
fn cap_attachments__view_shows_texts_as_they_were_written() {
    let name = "files::cap_attachments__view_shows_texts_as_they_were_written";
    at(name, async |desktop| {
        let log = stand_in_program()?;
        let stage = files(&desktop, DemoBackend::new()).await?;
        for (file, content, wanted) in [
            ("utf-8.md", "# Ébb – 3 m".as_bytes(), "# Ébb – 3 m"),
            ("windows.txt", b"gem\xe4\xdf \x80 5".as_slice(), "gemäß € 5"),
            ("utf-16.csv", b"\xff\xfem\0;\0\xe4\0".as_slice(), "m;ä"),
            ("empty.log", b"".as_slice(), ""),
        ] {
            add(&stage, file, content).await?;
            see(&stage, file, "viewer-text").await?;
            assert_eq!(says(&stage, "viewer-text"), wanted, "{file}");
            stage.key("Escape").await?;
        }
        add(&stage, "binary.txt", b"PK\x03\x04\x14\0\0\0\x08\0").await?;
        see(&stage, "binary.txt", "viewer-page").await?;
        assert!(says(&stage, "viewer-page").contains("its content is not"));
        stage.key("Escape").await?;

        // The whole text can be copied with the keys that everybody knows.
        see(&stage, "utf-8.md", "viewer-text").await?;
        stage.key("ctrl+a").await?;
        stage.key("ctrl+c").await?;
        let copied = stage.root().clipboard().read_text_future().await?;
        assert_eq!(copied.as_deref(), Some("# Ébb – 3 m"));
        stage.key("Escape").await?;

        add(&stage, "long.log", &b"08:40 cast\n".repeat(181_819)).await?;
        open(&stage, "long.log").await?;
        stage.until("the program got it", || opened(&log).contains("long.log")).await?;
        assert!(!is_open(&stage), "more than 2 MB");
        Ok(())
    });
}

#[test]
fn cap_attachments__view_shows_wide_tables_without_a_stop() {
    let name = "files::cap_attachments__view_shows_wide_tables_without_a_stop";
    at(name, async |desktop| {
        let stage = files(&desktop, DemoBackend::new()).await?;
        let row = |cells: usize| format!("{}\n", "1449.8,".repeat(cells));
        add(&stage, "wide.csv", row(710).repeat(380).as_bytes()).await?;
        add(&stage, "endless.csv", row(1000).as_bytes()).await?;
        let longest = Rc::new(Cell::new(Duration::ZERO));
        let timer = glib::timeout_add_local(Duration::from_millis(5), {
            let (longest, last) = (longest.clone(), Cell::new(Instant::now()));
            move || {
                longest.set(longest.get().max(last.replace(Instant::now()).elapsed()));
                glib::ControlFlow::Continue
            }
        });
        open(&stage, "wide.csv").await?;
        stage.until("it is there", || says(&stage, "viewer-text").len() > 1_000_000).await?;
        stage.key("Page_Down").await?;
        timer.remove();
        // It was five seconds when the lines were wrapped before the view had its width.
        assert!(longest.get() < Duration::from_secs(1), "it stopped for {:?}", longest.get());
        stage.key("Escape").await?;

        see(&stage, "endless.csv", "viewer-page").await?;
        assert!(says(&stage, "viewer-page").contains("lines of this text are too long"));
        Ok(())
    });
}

/// Waits until the file at this place of [`NAMES`] is shown in some way.
async fn arrives(stage: &Stage, place: usize) -> Result<(), Failure> {
    let parts = ["viewer-text", "viewer-picture", "viewer-page"];
    let is_shown = || {
        says(stage, "viewer-position") == format!("{} of 9", place + 1)
            && parts.iter().any(|part| stage.named(part).is_some())
    };
    stage.until(&format!("{} is shown", NAMES[place]), is_shown).await?;
    stage.settle().await;
    Ok(())
}

#[test]
fn cap_attachments__view_fits_at_every_width() {
    fits("files::cap_attachments__view_fits_at_every_width", 1.0, 360);
}

#[test]
fn cap_attachments__view_fits_with_large_text() {
    fits("files::cap_attachments__view_fits_with_large_text", 1.5, 360);
}

#[test]
fn cap_attachments__view_fits_with_the_largest_text() {
    // With text of this size, the window itself does not get narrower than about 480.
    fits("files::cap_attachments__view_fits_with_the_largest_text", 2.0, 500);
}

fn fits(name: &str, text_scale: f64, least: i32) {
    let looks = [(least, 640), (640, 800), (1280, 800)];
    let looks = looks.map(|size| Look { size, text_scale, ..Look::default() });
    play(name, &looks, async |_, desktop| {
        let slow = DemoBackend::interactive_with(Duration::from_millis(20));
        let stage = files(&desktop, slow).await?;
        see(&stage, NAMES[0], "viewer-text").await?;
        for (place, name) in NAMES.iter().enumerate() {
            arrives(&stage, place).await?;
            all_fits(&stage, name)?;
            stage.key("Right").await?;
        }
        for _ in 0..3 {
            stage.key("Left").await?;
        }
        stage.key("Return").await?;
        stage.until("it downloads", || stage.named("viewer-progress").is_some()).await?;
        all_fits(&stage, "a download")?;
        stage.key("Escape").await?;
        stage.demo.forget_files().await?;
        stage.demo.set_phase(SyncPhase::Offline);
        see(&stage, "notes.txt", "viewer-page").await?;
        all_fits(&stage, "an error")
    });
}

#[test]
fn cap_attachments__view_can_be_read_in_every_style() {
    let name = "files::cap_attachments__view_can_be_read_in_every_style";
    let looks = [
        (Style::Light, false),
        (Style::Dark, false),
        (Style::Light, true),
        (Style::Dark, true),
        // These two with the colors of a wallpaper.
        (Style::Light, false),
        (Style::Dark, false),
    ];
    let looks =
        looks.map(|(style, high_contrast)| Look { style, high_contrast, ..Look::default() });
    play(name, &looks, async |run, desktop| {
        let theme = (run >= 4).then(|| theme("matugen-moss.css"));
        let stage = desktop.open(theme.as_deref()).await?;
        list(&stage).await?;
        see(&stage, NAMES[0], "viewer-text").await?;
        // Without the last one: its dots are texts of their own, which hide what is behind them.
        for (place, name) in NAMES[..8].iter().enumerate() {
            arrives(&stage, place).await?;
            all_readable(&stage, name, 4)?;
            stage.key("Right").await?;
        }
        Ok(())
    });
}

/// The line at the top of a text.
fn top_line(stage: &Stage) -> Result<i32, Failure> {
    let view = stage.named("viewer-text").and_downcast::<gtk::TextView>().ok_or("no text")?;
    let top = view.vadjustment().ok_or("it does not scroll")?.value();
    Ok(view.line_at_y(top as i32 + 8).0.line())
}

#[test]
fn cap_attachments__view_keeps_the_place_in_a_text() {
    let name = "files::cap_attachments__view_keeps_the_place_in_a_text";
    at(name, async |desktop| {
        let mut stage = files(&desktop, DemoBackend::new()).await?;
        let words = "the winch slips when the rope is wet, so dry it before the next cast ";
        let line = |number: usize| format!("{number} {}\n", words.repeat(1 + number % 7));
        let long: String = (0..2000).map(line).collect();
        add(&stage, "diary.txt", long.as_bytes()).await?;
        see(&stage, "diary.txt", "viewer-text").await?;
        let view = stage.named("viewer-text").and_downcast::<gtk::TextView>().ok_or("no text")?;
        let mut line = view.buffer().iter_at_line(900).ok_or("no such line")?;
        view.scroll_to_iter(&mut line, 0.0, true, 0.0, 0.0);
        stage.settle().await;
        let before = top_line(&stage)?;
        assert!((895..=905).contains(&before), "{before}");
        for size in [(500, 800), (360, 640), (1280, 800)] {
            stage.resize(size).await?;
            let now = top_line(&stage)?;
            assert!((before - now).abs() <= 1, "line {before} was at the top, at {size:?} {now}");
        }
        Ok(())
    });
}

/// Every text that a widget had while something went on.
fn watch(stage: &Stage, name: &'static str) -> (Rc<RefCell<Vec<String>>>, glib::SourceId) {
    let seen: Rc<RefCell<Vec<String>>> = Rc::default();
    let root = stage.root();
    let timer = glib::timeout_add_local(Duration::from_millis(10), {
        let seen = seen.clone();
        move || {
            visit(&root, &mut |widget| {
                let mut seen = seen.borrow_mut();
                let now = words(widget);
                if widget.widget_name() == name && seen.last() != Some(&now) {
                    seen.push(now);
                }
            });
            glib::ControlFlow::Continue
        }
    });
    (seen, timer)
}

#[test]
fn cap_attachments__large_files_say_how_far_they_are_in_the_view() {
    let name = "files::cap_attachments__large_files_say_how_far_they_are_in_the_view";
    at(name, async |desktop| {
        let log = stand_in_program()?;
        let slow = DemoBackend::interactive_with(Duration::from_millis(50));
        let stage = files(&desktop, slow).await?;
        let (seen, timer) = watch(&stage, "viewer-progress");
        see(&stage, "notes.txt", "viewer-text").await?;
        assert!(seen.borrow().is_empty(), "small ones do not flicker: {seen:?}");

        stage.key("Right").await?;
        stage.key("Return").await?;
        assert!(seen.borrow().is_empty(), "nor does the first half of a second");
        let is_told = || says(&stage, "viewer-progress").contains(" MB of 9.7 MB");
        stage.until("it says how far it is", is_told).await?;
        assert!(stage.has_focus_in("viewer-cancel"), "one key gives it up");
        stage.key("Return").await?;
        stage.until("it is given up", || says(&stage, "viewer-page").contains("Open")).await?;
        let use_now = stage.demo.file_use().await?;
        pause(3000).await;
        assert_eq!(opened(&log), "", "nothing opens later");
        assert_eq!(stage.demo.file_use().await?, use_now, "nor does it come");

        seen.borrow_mut().clear();
        stage.key("Return").await?;
        stage.until("the program got it", || opened(&log).contains("probe-manual.pdf")).await?;
        timer.remove();
        assert!(seen.borrow().len() > 3, "it goes on: {seen:?}");
        stage.until("the page is back", || says(&stage, "viewer-page").contains("Open")).await?;
        Ok(())
    });
}

#[test]
fn cap_attachments__large_files_say_how_far_they_are_in_the_list() {
    let name = "files::cap_attachments__large_files_say_how_far_they_are_in_the_list";
    at(name, async |desktop| {
        let log = stand_in_program()?;
        let slow = DemoBackend::interactive_with(Duration::from_millis(50));
        let stage = files(&desktop, slow).await?;
        let stop = "Cancel the download of probe-manual.pdf";
        open(&stage, "probe-manual.pdf").await?;
        assert!(button(&stage, stop).is_none(), "not for the first half of a second");
        let is_told = || says(&stage, "detail").contains(" MB of 9.7 MB");
        stage.until("the row says how far it is", is_told).await?;
        // The user can look at something else meanwhile, and come back.
        stage.window.show_task(tasks::SHORELINE_DRIFT);
        stage.until("the other task is there", || button(&stage, NAMES[0]).is_none()).await?;
        stage.window.show_task(tasks::MANY_ATTACHMENTS);
        stage.until("it still goes on", is_told).await?;
        button(&stage, stop).ok_or("no way to give it up")?.emit_clicked();
        stage.settle().await;
        assert!(!is_told() && button(&stage, stop).is_none());
        assert!(says(&stage, "detail").contains("9.7 MB · "), "the row is as before");
        pause(3000).await;
        assert_eq!(opened(&log), "", "nothing opens later");

        open(&stage, "probe-manual.pdf").await?;
        stage.until("the program got it", || opened(&log).contains("probe-manual.pdf")).await?;
        stage.until("the row is as before", || button(&stage, stop).is_none()).await?;
        // Now it is here.
        open(&stage, "probe-manual.pdf").await?;
        stage.until("it opens again", || opened(&log).lines().count() == 2).await
    });
}

#[test]
fn cap_attachments__large_files_say_what_to_do_without_a_network() {
    let name = "files::cap_attachments__large_files_say_what_to_do_without_a_network";
    at(name, async |desktop| {
        let log = stand_in_program()?;
        let stage = files(&desktop, DemoBackend::new()).await?;
        stage.demo.set_phase(SyncPhase::Offline);
        see(&stage, "notes.txt", "viewer-page").await?;
        let page = says(&stage, "viewer-page");
        assert!(page.contains("No connection to Wrike") && page.contains("Try again"), "{page}");
        assert!(stage.has_focus_in("viewer-page-button"));
        stage.demo.set_phase(SyncPhase::Idle);
        stage.key("Return").await?;
        stage.until("it is there now", || stage.named("viewer-text").is_some()).await?;
        stage.key("Escape").await?;

        stage.demo.set_phase(SyncPhase::Offline);
        open(&stage, "probe-manual.pdf").await?;
        let is_told = || says(&stage, "detail").contains("Try again when you are online");
        stage.until("the row says what to do", is_told).await?;
        stage.demo.set_phase(SyncPhase::Idle);
        open(&stage, "probe-manual.pdf").await?;
        stage.until("the program got it", || opened(&log).contains("probe-manual.pdf")).await?;
        assert!(!is_told(), "that is over");

        // From the page of such a file, trying again opens it as well.
        stage.demo.forget_files().await?;
        std::fs::write(&log, "")?;
        see(&stage, "notes.txt", "viewer-text").await?;
        stage.demo.set_phase(SyncPhase::Offline);
        stage.key("Right").await?;
        stage.key("Return").await?;
        let is_told = || says(&stage, "viewer-page").contains("No connection to Wrike");
        stage.until("the page says what to do", is_told).await?;
        stage.demo.set_phase(SyncPhase::Idle);
        stage.key("Return").await?;
        stage.until("the program got it", || opened(&log).contains("probe-manual.pdf")).await?;
        stage.until("the page is as before", || !is_told()).await?;
        assert!(says(&stage, "viewer-page").contains("9.7 MB"));
        Ok(())
    });
}

#[test]
fn cap_attachments__limit_is_chosen_in_the_preferences() {
    let name = "files::cap_attachments__limit_is_chosen_in_the_preferences";
    at(name, async |desktop| {
        let stage = files(&desktop, DemoBackend::new()).await?;
        for name in ["cast-01.csv", "notes.txt"] {
            see(&stage, name, "viewer-text").await?;
            stage.key("Escape").await?;
        }
        let before = stage.demo.file_use().await?;
        assert!(before.files >= 2);
        let preferences = async || -> Result<(adw::PreferencesDialog, adw::ComboRow), Failure> {
            stage.root().activate_action("win.preferences", None)?;
            let dialog = || stage.window.window().visible_dialog();
            stage.until("the preferences are open", || dialog().is_some()).await?;
            let dialog = dialog().and_downcast::<adw::PreferencesDialog>().ok_or("another one")?;
            dialog.set_visible_page_name("files");
            let is_ready = || stage.named("files-limit").is_some_and(|row| row.is_sensitive());
            stage.until("the numbers are there", is_ready).await?;
            let limit = stage.named("files-limit").and_downcast().ok_or("no limit")?;
            Ok((dialog, limit))
        };
        let chosen = |row: &adw::ComboRow| {
            let item = row.selected_item().and_downcast::<gtk::StringObject>();
            item.map(|item| item.string().to_string()).unwrap_or_default()
        };
        let (dialog, limit) = preferences().await?;
        let used = format!("{} files, ", before.files);
        let row = says(&stage, "files-used");
        assert!(row.contains(&used) && row.contains(" MB"), "{row}");
        let choices = limit.model().ok_or("nothing to choose")?;
        let choices: Vec<_> = (0..choices.n_items())
            .filter_map(|n| choices.item(n).and_downcast::<gtk::StringObject>())
            .map(|item| item.string().to_string())
            .collect();
        assert_eq!(choices, ["100 MB", "250 MB", "500 MB", "1 GB", "2 GB"]);
        assert_eq!(chosen(&limit), "500 MB");
        limit.set_selected(3);
        stage.settle().await;
        assert_eq!(stage.demo.file_use().await?.limit, 1_000_000_000);
        dialog.force_close();
        stage.settle().await;

        let (_dialog, limit) = preferences().await?;
        assert_eq!(chosen(&limit), "1 GB");
        let delete = stage.named("files-delete").ok_or("no way to delete them")?;
        assert!(delete.is_sensitive());
        delete.grab_focus();
        stage.key("Return").await?;
        stage.until("they are gone", || says(&stage, "files-used").contains("No files")).await?;
        assert_eq!(stage.demo.file_use().await?.files, 0);
        assert!(!delete.is_sensitive(), "there is nothing more to delete");
        let detail = stage.demo.detail(tasks::MANY_ATTACHMENTS).await?;
        assert_eq!(detail.attachments.len(), 9, "in Wrike they all stay");

        // One that this version does not offer is told, not replaced.
        stage.demo.set_file_limit(300_000_000).await?;
        _dialog.force_close();
        stage.settle().await;
        let (_dialog, limit) = preferences().await?;
        assert_eq!(chosen(&limit), "300 MB");
        assert_eq!(stage.demo.file_use().await?.limit, 300_000_000);
        Ok(())
    });
}
