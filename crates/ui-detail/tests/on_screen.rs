//! The pane and the dialog on a real display, with the demo backend behind them.
//!
//! Every test runs again inside a compositor of its own, where nothing of the desktop is in reach.
//! The golden scenes cover typing and looks; this is about what reaches the backend and what
//! survives. Speed: `./dev/run cargo nextest run --release -p ui-detail --run-ignored only
//! --no-capture`.

#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a helper that fails is a failed test"
)]
#![expect(clippy::print_stdout, reason = "measurements are printed")]

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::ops::Range;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use demo::known::{fields, folders, people, statuses, tasks};
use demo::{Clock, DataSet, DemoBackend, Options, Sending};
use gtk::{gdk, gio, glib};
use markup::{Document, RichText, StyledRange};
use model::{Backend, Edit, FieldValue, Problem, Scope, TaskDetail, TaskId};
use ui_kit::{
    DetailView, Draft, Edits, LiveData, Load, Navigate, NoNavigation, Prefs, Selection, Toasts,
    ViewContext, ViewOptions,
};

#[path = "on_screen/pictures.rs"]
mod pictures;
#[path = "on_screen/spelling.rs"]
mod spelling;

const INSIDE: &str = "UI_DETAIL_TEST_INSIDE";

/// Runs `test` in a compositor: this process starts itself again there, for that test alone.
fn on_screen<F: Future<Output = ()> + 'static>(name: &str, test: impl FnOnce(Stage) -> F) {
    if std::env::var_os(INSIDE).is_some() {
        // The main loop outlives a failed test, which would then only end at the timeout.
        let report = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic| {
            report(panic);
            std::process::exit(101);
        }));
        adw::init().expect("a display");
        ui_kit::init();
        let main = glib::MainLoop::new(None, false);
        glib::spawn_future_local({
            let (main, test) = (main.clone(), test(Stage::new(DemoBackend::new())));
            async move {
                test.await;
                main.quit();
            }
        });
        main.run();
        return;
    }
    let home = std::env::temp_dir().join(format!("ui-detail-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
    let output = Command::new("timeout")
        .args(["--kill-after=5", "60", "cage", "--"])
        // The compositor hides how its program ended.
        .args(["sh", "-c", "\"$@\"; echo \"ended with $?\"", "sh"])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", name, "--include-ignored", "--nocapture"])
        .env(INSIDE, "1")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
        .env("XDG_RUNTIME_DIR", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("HOME", &home)
        .env("WLR_BACKENDS", "headless")
        .env("WLR_RENDERER", "pixman")
        .env("WLR_LIBINPUT_NO_DEVICES", "1")
        .env("GDK_BACKEND", "wayland")
        .env("GDK_DEBUG", "no-portals,default-settings")
        .env("GSK_RENDERER", "cairo")
        .env("GTK_A11Y", "none")
        .env("GIO_USE_VFS", "local")
        .env("GSETTINGS_BACKEND", "memory")
        .env("LC_ALL", "C.UTF-8")
        .output()
        .expect("run this with ./dev/run, which has the compositor");
    std::fs::remove_dir_all(&home).unwrap();
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    let errors = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(said.contains("ended with 0"), "{said}\n{errors}");
    let warnings: Vec<_> = errors
        .lines()
        .filter(|line| line.contains("CRITICAL") || line.contains("Gtk-WARNING"))
        .collect();
    assert!(warnings.is_empty(), "GTK complained:\n{}", warnings.join("\n"));
    for line in said.lines().filter(|line| line.starts_with("measured")) {
        println!("{line}");
    }
}

/// A window with one pane, as the application would show it.
struct Stage {
    backend: DemoBackend,
    context: ViewContext,
    window: adw::Window,
    pane: Rc<dyn DetailView>,
}

impl Stage {
    fn new(backend: DemoBackend) -> Self {
        Self::with(backend, Rc::new(NoNavigation))
    }

    fn with(backend: DemoBackend, navigate: Rc<dyn Navigate>) -> Self {
        let shared: Arc<dyn Backend> = Arc::new(backend.clone());
        let overlay = adw::ToastOverlay::new();
        let data = LiveData::new(shared.clone(), ui_kit::Clock::fixed(backend.clock().now()));
        let context = ViewContext {
            data,
            selection: Selection::new(),
            edits: Edits::new(shared, Toasts::new(&overlay)),
            options: ViewOptions::default(),
            prefs: Prefs::new(ui_kit::Preferences::default()),
            navigate,
        };
        let pane = ui_detail::new(context.clone());
        overlay.set_child(Some(&pane.widget()));
        let window =
            adw::Window::builder().content(&overlay).default_width(420).default_height(900).build();
        window.present();
        Self { backend, context, window, pane }
    }

    /// Another start of the application with what is stored now. The old one ends without a word.
    fn again(&self) -> Self {
        self.window.destroy();
        Self::new(self.backend.clone())
    }

    async fn open(&self, task: TaskId) {
        self.pane.set_task(Some(task));
        let title = self.detail(task).await.task.title;
        // Before that the compositor does not answer a popover, and GTK waits for it forever.
        until("the window is drawn", || {
            self.window.queue_draw();
            self.window.frame_clock().is_some_and(|clock| clock.frame_counter() > 2)
        })
        .await;
        until("the pane shows the task", || {
            self.has::<gtk::TextView>("detail-title", |view| text(view) == title)
                && self.has::<gtk::Widget>("detail-comment", gtk::Widget::is_mapped)
        })
        .await;
    }

    async fn detail(&self, task: TaskId) -> TaskDetail {
        self.backend.detail(task).await.unwrap()
    }

    fn has<W: IsA<gtk::Widget>>(&self, id: &str, is: impl Fn(&W) -> bool) -> bool {
        find(self.window.upcast_ref(), id).and_downcast::<W>().is_some_and(|found| is(&found))
    }

    fn get<W: IsA<gtk::Widget>>(&self, id: &str) -> W {
        find(self.window.upcast_ref(), id)
            .unwrap_or_else(|| panic!("no {id} on screen"))
            .downcast()
            .unwrap_or_else(|other| panic!("{id} is a {}", other.type_()))
    }

    fn click(&self, id: &str) {
        self.get::<gtk::Button>(id).emit_clicked();
    }

    fn click_label(&self, label: &str) {
        let mut found = None;
        walk(self.window.upcast_ref(), &mut |widget| {
            if let Some(button) = widget.downcast_ref::<gtk::Button>()
                && button.label().is_some_and(|text| text == label)
            {
                found = Some(button.clone());
            }
        });
        found.unwrap_or_else(|| panic!("no button {label:?}")).emit_clicked();
    }

    /// All text that can be read, in the order of the widgets.
    fn words(&self) -> String {
        let mut words = Vec::new();
        walk(self.window.upcast_ref(), &mut |widget| {
            if !widget.is_mapped() {
                return;
            }
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                words.push(label.text().to_string());
            } else if let Some(view) = widget.downcast_ref::<gtk::TextView>() {
                words.push(text(view));
            }
        });
        words.join("\n")
    }
}

fn walk(widget: &gtk::Widget, see: &mut dyn FnMut(&gtk::Widget)) {
    see(widget);
    let mut child = widget.first_child();
    while let Some(widget) = child {
        walk(&widget, see);
        child = widget.next_sibling();
    }
}

fn find(root: &gtk::Widget, id: &str) -> Option<gtk::Widget> {
    let mut found = None;
    walk(root, &mut |widget| {
        if found.is_none() && widget.widget_name() == id {
            found = Some(widget.clone());
        }
    });
    found
}

/// Where to search and what was found, in the picker that is open on this property.
fn open_picker(stage: &Stage, id: &str) -> (gtk::Text, gtk::ListView) {
    let (mut entry, mut list) = (None, None);
    walk(&stage.get(id), &mut |widget| {
        entry = widget.downcast_ref::<gtk::Text>().cloned().or(entry.take());
        list = widget.downcast_ref::<gtk::ListView>().cloned().or(list.take());
    });
    (entry.expect("an open picker"), list.expect("a list"))
}

/// Ticks the only choice that is found by `query` in the open picker of this property.
fn choose(stage: &Stage, id: &str, query: &str) {
    let (entry, list) = open_picker(stage, id);
    entry.set_text(query);
    assert_eq!(list.model().map(|model| model.n_items()), Some(1), "{query}");
    list.emit_by_name::<()>("activate", &[&0_u32]);
}

/// Closes the popover that is open on this property, as a click elsewhere does.
fn close_popover(stage: &Stage, id: &str) {
    let mut popover = None;
    walk(&stage.get(id), &mut |widget| {
        popover = widget.downcast_ref::<gtk::Popover>().cloned().or(popover.take());
    });
    popover.expect("an open popover").popdown();
}

fn text(view: &gtk::TextView) -> String {
    let buffer = view.buffer();
    buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).to_string()
}

async fn until(what: &str, done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(10), "waited in vain: {what}");
        glib::timeout_future(Duration::from_millis(5)).await;
    }
}

/// Long enough for a pause in typing to be noticed and saved.
async fn pause() {
    glib::timeout_future(Duration::from_millis(500)).await;
}

/// Markup as the editor writes it.
fn normal(source: &str) -> String {
    RichText::from(&Document::parse(source)).to_document().to_html()
}

#[test]
fn cap_task_detail__fields_of_every_kind_are_shown_and_edited() {
    on_screen("cap_task_detail__fields_of_every_kind_are_shown_and_edited", |stage| async move {
        stage.open(tasks::EVERY_FIELD).await;
        let detail = stage.detail(tasks::EVERY_FIELD).await;
        let words = stage.words();
        let catalog = stage.backend.catalog();
        assert!(detail.task.fields.len() >= 10, "the example lost its fields");
        for id in detail.task.fields.keys() {
            let title = &catalog.fields[id].title;
            assert!(words.contains(title.as_str()), "{title} is missing in:\n{words}");
        }
        for heading in [
            "Status",
            "Assignees",
            "Dates",
            "Importance",
            "Folders",
            "Subtask of",
            "Subtasks",
            "Dependencies",
            "Attachments",
            "Comments",
        ] {
            assert!(words.contains(heading), "{heading} is missing in:\n{words}");
        }

        let tick =
            stage.get::<gtk::CheckButton>(&format!("field-{}-tick", fields::SAFETY_CRITICAL.0));
        let before = tick.is_active();
        tick.set_active(!before);
        pause().await;
        let after = stage.detail(tasks::EVERY_FIELD).await;
        assert_eq!(
            after.task.fields.get(&fields::SAFETY_CRITICAL),
            Some(&FieldValue::Checkbox(!before))
        );
    });
}

#[test]
fn cap_task_detail__fields_take_times_as_the_table_does() {
    on_screen("cap_task_detail__fields_take_times_as_the_table_does", |stage| async move {
        let (task, field) = (tasks::EVERY_FIELD, fields::BENCH_TIME);
        let less = Edit::SetField(task, field, Some(FieldValue::Duration(-90)));
        stage.backend.colleague(people::THEO, &less).unwrap();
        stage.open(task).await;
        let value = format!("field-{}", field.0);
        stage.click(&value);
        let mut entry = None;
        walk(&stage.get(&value), &mut |widget| {
            entry = widget.downcast_ref::<gtk::Entry>().cloned().or(entry.take());
        });
        let entry = entry.expect("a field to type in");
        assert_eq!(entry.text(), "-1:30");
        entry.set_text("-45m");
        let popover = entry.ancestor(gtk::Popover::static_type()).and_downcast::<gtk::Popover>();
        popover.expect("around the field").popdown();
        pause().await;
        let after = stage.detail(task).await.task.fields;
        assert_eq!(after.get(&field), Some(&FieldValue::Duration(-45)));
    });
}

#[test]
fn cap_task_detail__fields_dates_keep_what_a_colleague_changed() {
    on_screen("cap_task_detail__fields_dates_keep_what_a_colleague_changed", |stage| async move {
        let task = tasks::SHORELINE_DRIFT;
        stage.open(task).await;
        let calendar = stage.backend.catalog().calendar.clone();
        let old = stage.detail(task).await.task.schedule;
        stage.click("detail-dates");
        let start = old.start().and_then(|date| date.checked_add(jiff::Span::new().days(4)).ok());
        let theirs = calendar.set_start(old, start);
        assert_ne!(theirs, old);
        stage.backend.colleague(people::THEO, &Edit::SetSchedule(task, theirs)).unwrap();
        pause().await;
        let due = stage.get::<gtk::Entry>("dates-due");
        due.set_text("2027-02-10");
        due.set_text("2027-02-12");
        let popover = due.ancestor(gtk::Popover::static_type()).and_downcast::<gtk::Popover>();
        popover.expect("around the field").popdown();
        pause().await;
        let now = stage.detail(task).await.task.schedule;
        assert_eq!((now.start(), now.due()), (start, Some("2027-02-12".parse().unwrap())));
    });
}

#[test]
fn cap_task_detail__fields_dates_outside_of_wrikes_limits_say_what_is_allowed() {
    let name = "cap_task_detail__fields_dates_outside_of_wrikes_limits_say_what_is_allowed";
    on_screen(name, |stage| async move {
        let task = tasks::SHORELINE_DRIFT;
        stage.open(task).await;
        let old = stage.detail(task).await.task.schedule;
        assert!(old.duration() > Some(480), "the task has to be longer than a day");
        stage.click("detail-dates");
        let last = "December 31, 2099 is the last date that Wrike accepts.";
        let first = "January 1, 1970 is the first date that Wrike accepts.";
        let longest = "3,749 working days are the longest duration that Wrike accepts.";
        for (field, typed, reason) in [
            ("dates-due", "2100-01-01", last),
            ("dates-due", "+900000d", last),
            ("dates-start", "1969-12-31", first),
            // The date itself is fine, but the task moves and would end too late.
            ("dates-start", "2099-12-31", last),
            // Both dates are fine, but not the time between them.
            ("dates-due", "2099-12-01", longest),
            ("dates-duration", "3750", longest),
        ] {
            let entry = stage.get::<gtk::Entry>(field);
            let before = entry.text();
            entry.set_text(typed);
            let words = stage.words();
            assert!(words.contains(reason), "{typed} says something else:\n{words}");
            entry.set_text(&before);
            assert!(!stage.words().contains("that Wrike accepts"), "{typed}");
        }
        // The due date would follow, so the tick does not stay either.
        stage.get::<gtk::Entry>("dates-start").set_text("2099-12-10");
        stage.get::<gtk::CheckButton>("dates-weekends").set_active(true);
        stage.get::<gtk::Entry>("dates-duration").set_text("20");
        stage.get::<gtk::CheckButton>("dates-weekends").set_active(false);
        assert!(stage.words().contains(last), "{}", stage.words());
        assert!(stage.get::<gtk::CheckButton>("dates-weekends").is_active());
        assert_eq!(stage.get::<gtk::Entry>("dates-due").text(), "Dec 29, 2099");
        // Closing it does not lose the text, and nothing is stored.
        stage.get::<gtk::Entry>("dates-due").set_text("2100-01-01");
        close_popover(&stage, "detail-dates");
        pause().await;
        assert_eq!(stage.detail(task).await.task.schedule, old);
        assert!(stage.has("dates-due", |entry: &gtk::Entry| entry.text() == "2100-01-01"));
    });
}

/// The computer is busy at the moment in which the form closes, so all that was to happen next is due
/// at the same time.
#[test]
fn cap_task_detail__fields_refused_dates_stay_on_a_busy_computer() {
    let name = "cap_task_detail__fields_refused_dates_stay_on_a_busy_computer";
    on_screen(name, |stage| async move {
        stage.open(tasks::SHORELINE_DRIFT).await;
        stage.click("detail-dates");
        stage.get::<gtk::Entry>("dates-due").set_text("2100-01-01");
        for _ in 0..3 {
            close_popover(&stage, "detail-dates");
            let closed = Instant::now();
            while closed.elapsed() < Duration::from_millis(100) {
                std::hint::spin_loop();
            }
            until("the form is back with its text", || {
                stage.has("dates-due", |entry: &gtk::Entry| {
                    entry.is_mapped() && entry.text() == "2100-01-01"
                })
            })
            .await;
        }
    });
}

#[test]
fn cap_task_detail__fields_choices_keep_what_a_colleague_chose() {
    on_screen("cap_task_detail__fields_choices_keep_what_a_colleague_chose", |stage| async move {
        let task = tasks::EVERY_FIELD;
        stage.open(task).await;
        let options = |all: &[&str]| {
            Some(FieldValue::Choices(all.iter().map(|text| (*text).to_owned()).collect()))
        };
        let value = format!("field-{}", fields::PLATFORMS.0);
        let set = |to| Edit::SetField(task, fields::PLATFORMS, to);
        let mine = options(&["Estuary Mapper", "Harbor Drone", "Bench rig"]);
        assert_eq!(stage.detail(task).await.task.fields.get(&fields::PLATFORMS), mine.as_ref());
        stage.click(&value);
        // One is taken away and one is added while the picker is open.
        let theirs = options(&["Estuary Mapper", "Harbor Drone", "Tidepool Rover"]);
        stage.backend.colleague(people::THEO, &set(theirs)).unwrap();
        pause().await;
        choose(&stage, &value, "Shore");
        // At once, before the pane knows of the first one.
        choose(&stage, &value, "Harbor");
        pause().await;
        let now = stage.detail(task).await.task.fields;
        let both = options(&["Estuary Mapper", "Tidepool Rover", "Shore station"]);
        assert_eq!(now.get(&fields::PLATFORMS), both.as_ref());
        // A choice that is taken back at once is gone too.
        choose(&stage, &value, "Bench");
        choose(&stage, &value, "Shore");
        choose(&stage, &value, "Shore");
        choose(&stage, &value, "Shore");
        pause().await;
        let now = stage.detail(task).await.task.fields;
        assert_eq!(
            now.get(&fields::PLATFORMS),
            options(&["Estuary Mapper", "Tidepool Rover"]).as_ref()
        );
        close_popover(&stage, &value);

        let value = format!("field-{}", fields::REVIEWERS.0);
        stage.click(&value);
        let theirs = Some(FieldValue::Contacts(vec![people::MARA, people::INES]));
        let theirs = Edit::SetField(task, fields::REVIEWERS, theirs);
        stage.backend.colleague(people::THEO, &theirs).unwrap();
        pause().await;
        choose(&stage, &value, "Mara");
        pause().await;
        let now = stage.detail(task).await.task.fields;
        assert_eq!(now.get(&fields::REVIEWERS), Some(&FieldValue::Contacts(vec![people::INES])));

        // Another task comes into the pane, and nobody knows this one there any more.
        let other = tasks::SHORELINE_DRIFT;
        let same = Some(FieldValue::Contacts(vec![people::MARA]));
        let same = Edit::SetField(other, fields::REVIEWERS, same);
        stage.backend.colleague(people::INES, &same).unwrap();
        stage.open(other).await;
        choose(&stage, &value, "Theo");
        pause().await;
        let now = stage.detail(task).await.task.fields;
        let both = FieldValue::Contacts(vec![people::INES, people::THEO]);
        assert_eq!(now.get(&fields::REVIEWERS), Some(&both));
    });
}

#[test]
fn cap_task_detail__description_changes_only_where_it_was_edited() {
    on_screen(
        "cap_task_detail__description_changes_only_where_it_was_edited",
        |stage| async move {
            let data = DataSet::new(&Clock::fixed());
            let mut edited = 0;
            for record in data.records.iter().filter(|record| !record.deleted) {
                let document = Document::parse(&record.description);
                if record.description.is_empty() {
                    continue;
                }
                let id = record.task.id;
                stage.open(id).await;
                let edit = stage.get::<gtk::Button>("detail-edit-description");
                assert_eq!(edit.is_visible(), document.is_fully_editable(), "{id:?}");
                if !document.is_fully_editable() {
                    continue;
                }
                edit.emit_clicked();
                let buffer = stage.get::<gtk::TextView>("detail-description-editor").buffer();
                buffer.insert(&mut buffer.start_iter(), "!");
                stage.click("detail-description-save");
                pause().await;
                let before = RichText::from(&document);
                let after = RichText::from(&Document::parse(&stage.detail(id).await.description));
                assert_eq!(after.text, format!("!{}", before.text), "{id:?}");
                assert_eq!(after.lines, before.lines, "{id:?}");
                let later = |range: &Range<usize>| range.start + 1..range.end + 1;
                let objects: Vec<_> =
                    before.objects.iter().map(|o| (later(&o.range), &o.content)).collect();
                let found: Vec<_> =
                    after.objects.iter().map(|o| (o.range.clone(), &o.content)).collect();
                assert_eq!(found, objects, "{id:?}");
                // The new character may take the style of the text that it stands in front of.
                for span in before.spans.iter().filter(|span| span.range.start > 0) {
                    let same =
                        |s: &&StyledRange| s.range == later(&span.range) && s.style == span.style;
                    assert!(after.spans.iter().any(|s| same(&s)), "{id:?} lost {span:?}");
                }
                edited += 1;
            }
            assert!(edited > 3, "only {edited} descriptions could be edited");
        },
    );
}

#[test]
fn cap_task_detail__description_opened_and_closed_stays_as_it_was() {
    on_screen(
        "cap_task_detail__description_opened_and_closed_stays_as_it_was",
        |stage| async move {
            stage.open(tasks::SHORELINE_DRIFT).await;
            let before = stage.detail(tasks::SHORELINE_DRIFT).await;
            stage.click("detail-edit-description");
            let buffer = stage.get::<gtk::TextView>("detail-description-editor").buffer();
            let mut start = buffer.start_iter();
            buffer.insert(&mut start, "x");
            let mut end = buffer.iter_at_offset(1);
            buffer.delete(&mut buffer.start_iter(), &mut end);
            stage.click("detail-description-save");
            pause().await;
            let after = stage.detail(tasks::SHORELINE_DRIFT).await;
            assert_eq!(normal(&after.description), normal(&before.description));
            assert!(!stage.has::<gtk::Widget>("detail-description-editor", |_| true));
        },
    );
}

#[test]
fn cap_task_detail__description_editor_stays_when_a_colleague_changes_the_task() {
    let name = "cap_task_detail__description_editor_stays_when_a_colleague_changes_the_task";
    on_screen(name, |stage| async move {
        let task = tasks::SHORELINE_DRIFT;
        stage.open(task).await;
        stage.get::<gtk::TextView>("detail-comment").buffer().set_text("Half a thought");
        stage.click("detail-edit-description");
        let editor = stage.get::<gtk::TextView>("detail-description-editor");
        editor.buffer().insert(&mut editor.buffer().start_iter(), "Mine: ");
        let written = text(&editor);
        let scroll = stage.get::<gtk::ScrolledWindow>("detail-pane").vadjustment();
        until("there is something to scroll", || scroll.upper() > scroll.page_size() + 150.0).await;
        pause().await;
        scroll.set_value(150.0);

        let theirs = "Theirs: another text";
        for edit in [
            Edit::SetTitle(task, "Another title".to_owned()),
            Edit::SetDescription(task, theirs.to_owned()),
        ] {
            stage.backend.colleague(people::THEO, &edit).unwrap();
        }
        until("the new title", || text(&stage.get("detail-title")) == "Another title").await;
        until("the note", || stage.words().contains("while you were writing")).await;
        assert_eq!(text(&editor), written);
        assert!(editor.is_mapped(), "the same editor is still there");
        assert_eq!(text(&stage.get("detail-comment")), "Half a thought");
        let moved = scroll.value() - 150.0;
        assert!((0.0..=80.0).contains(&moved), "only the note may push the text: {moved}");
        assert_eq!(stage.detail(task).await.description, theirs, "nothing is saved by itself");
    });
}

#[test]
fn cap_task_detail__checklist_is_ticked_in_the_pane() {
    on_screen("cap_task_detail__checklist_is_ticked_in_the_pane", |stage| async move {
        stage.open(tasks::SHORELINE_DRIFT).await;
        let before = stage.detail(tasks::SHORELINE_DRIFT).await.description;
        let checks: Vec<_> = Document::parse(&before).checks().iter().map(|c| c.checked).collect();
        let at = checks.iter().position(|checked| !checked).unwrap();
        let mut boxes = Vec::new();
        let words = find(stage.window.upcast_ref(), "detail-description").unwrap();
        walk(&words, &mut |widget| {
            boxes.extend(widget.downcast_ref::<gtk::CheckButton>().cloned())
        });
        assert_eq!(boxes.len(), checks.len());
        boxes[at].set_active(true);
        pause().await;
        let after = stage.detail(tasks::SHORELINE_DRIFT).await.description;
        assert_eq!(Some(after), markup::set_checkbox(&before, at, true));
    });
}

#[test]
fn cap_comments__write_survives_a_crash() {
    on_screen("cap_comments__write_survives_a_crash", |stage| async move {
        stage.open(tasks::SHORELINE_DRIFT).await;
        let count = stage.detail(tasks::SHORELINE_DRIFT).await.comments.len();
        stage.get::<gtk::TextView>("detail-comment").buffer().set_text("Half a thought");
        stage.click("detail-edit-description");
        let buffer = stage.get::<gtk::TextView>("detail-description-editor").buffer();
        buffer.insert(&mut buffer.start_iter(), "Draft: ");
        pause().await;

        let stage = stage.again();
        stage.open(tasks::SHORELINE_DRIFT).await;
        until("the drafts are back", || {
            stage.has("detail-comment", |view| text(view) == "Half a thought")
                && stage.has("detail-description-editor", |view| text(view).starts_with("Draft: "))
        })
        .await;
        let detail = stage.detail(tasks::SHORELINE_DRIFT).await;
        assert_eq!(detail.comments.len(), count, "nothing is sent by itself");

        stage.click("detail-comment-send");
        pause().await;
        let detail = stage.detail(tasks::SHORELINE_DRIFT).await;
        assert_eq!(detail.comments.len(), count + 1);
        assert!(detail.comments.iter().any(|comment| comment.markup == "Half a thought"));
        let stage = stage.again();
        stage.open(tasks::SHORELINE_DRIFT).await;
        pause().await;
        assert_eq!(text(&stage.get("detail-comment")), "", "a sent comment is no draft");
    });
}

/// The window takes Ctrl+Z before the text does, and passes it on as an action.
#[test]
fn undo_reaches_every_text() {
    on_screen("undo_reaches_every_text", |stage| async move {
        stage.open(tasks::SHORELINE_DRIFT).await;
        for id in ["detail-comment", "detail-title"] {
            let view = stage.get::<gtk::TextView>(id);
            let before = text(&view);
            view.grab_focus();
            view.buffer().begin_user_action();
            view.buffer().insert(&mut view.buffer().end_iter(), "typed");
            view.buffer().end_user_action();
            view.activate_action("text.undo", None).unwrap();
            assert_eq!(text(&view), before, "{id}");
            view.activate_action("text.redo", None).unwrap();
            assert_eq!(text(&view), format!("{before}typed"), "{id}");
        }
    });
}

#[test]
fn cap_comments__maybe_sent_asks_before_sending_again() {
    on_screen("cap_comments__maybe_sent_asks_before_sending_again", |stage| async move {
        let open = async || {
            let items = stage.backend.attention().await.unwrap();
            items.into_iter().find(|item| item.problem == Problem::MaybeSent)
        };
        let task = open().await.unwrap().task.unwrap();
        stage.open(task).await;
        until("the question", || stage.words().contains("may have been sent already")).await;
        pause().await;
        assert!(open().await.is_some(), "it waits for an answer");
        assert!(stage.words().contains("Send again"));
        stage.click_label("Do not send");
        until("the question is gone", || !stage.words().contains("may have been sent already"))
            .await;
        assert!(open().await.is_none());
    });
}

#[test]
fn cap_create_task__dialog_puts_the_task_in_the_view() {
    on_screen("cap_create_task__dialog_puts_the_task_in_the_view", |stage| async move {
        let data = &stage.context.data;
        data.set_scope(Scope::Folder(folders::HARBOR_DRONE));
        until("the list", || data.load() == Load::Ready).await;
        let created = Rc::new(RefCell::new(None));
        let draft = Draft {
            folder: Some(folders::HARBOR_DRONE),
            status: Some(statuses::READY),
            assignees: vec![people::THEO],
            ..Draft::default()
        };
        ui_detail::new_task(&stage.window, data, &stage.context.edits, draft, {
            let created = created.clone();
            move |id| {
                created.replace(Some(id));
            }
        });
        pause().await;
        assert!(!stage.get::<gtk::Button>("new-task-create").is_sensitive(), "no title yet");
        stage.get::<gtk::Entry>("new-task-title").set_text("Order spare thrusters");
        stage.get::<gtk::Entry>("dates-due").set_text("+3d");
        stage.get::<gtk::Entry>("new-task-title").emit_activate();
        assert!(!stage.get::<gtk::Button>("new-task-create").is_sensitive(), "it is on its way");
        until("the task", || created.borrow().is_some()).await;
        let id = created.borrow().unwrap();
        until("the task is in the list", || data.task(id).is_some()).await;
        let task = data.task(id).unwrap();
        assert_eq!(task.title, "Order spare thrusters");
        assert_eq!((task.status, task.assignees), (statuses::READY, vec![people::THEO]));
        assert_eq!(task.schedule.due().map(|due| due.to_string()).as_deref(), Some("2027-01-21"));
        until("the dialog is closed", || !stage.has::<gtk::Widget>("new-task-title", |_| true))
            .await;
    });
}

#[test]
fn cap_create_task__dialog_keeps_what_was_not_finished() {
    on_screen("cap_create_task__dialog_keeps_what_was_not_finished", |stage| async move {
        let ask = |stage: &Stage| {
            let context = &stage.context;
            ui_detail::new_task(
                &stage.window,
                &context.data,
                &context.edits,
                Draft::default(),
                |_| {},
            );
        };
        ask(&stage);
        stage.get::<gtk::Entry>("new-task-title").set_text("Order spare");
        glib::timeout_future(Duration::from_millis(800)).await;
        let stage = stage.again();
        ask(&stage);
        until("the title is back", || {
            stage.has("new-task-title", |entry: &gtk::Entry| entry.text() == "Order spare")
        })
        .await;
        pause().await;
        // The next key goes on with it.
        let title = stage.get::<gtk::Entry>("new-task-title");
        assert_eq!((title.selection_bounds(), title.position()), (None, 11));
    });
}

#[test]
fn cap_create_task__dialog_keeps_every_choice_that_was_not_finished() {
    let name = "cap_create_task__dialog_keeps_every_choice_that_was_not_finished";
    on_screen(name, |stage| async move {
        let ask = |stage: &Stage, folder| {
            let context = &stage.context;
            let draft = Draft { folder: Some(folder), ..Draft::default() };
            let created = Rc::new(Cell::new(None));
            ui_detail::new_task(&stage.window, &context.data, &context.edits, draft, {
                let created = created.clone();
                move |id| created.set(Some(id))
            });
            created
        };
        ask(&stage, folders::HARBOR_DRONE);
        pause().await;
        // No title yet: the rest is worth keeping too.
        stage.get::<gtk::Entry>("dates-due").set_text("2027-02-10");
        stage.click("new-task-assignees");
        choose(&stage, "new-task-assignees", "Theo");
        close_popover(&stage, "new-task-assignees");
        stage.click("new-task-status");
        choose(&stage, "new-task-status", "Blocked");
        stage.click("new-task-parent");
        let (entry, list) = open_picker(&stage, "new-task-parent");
        entry.set_text("Shoreline drift model");
        until("the parent is found", || list.model().is_some_and(|m| m.n_items() > 0)).await;
        list.emit_by_name::<()>("activate", &[&0_u32]);
        // Half a date.
        stage.get::<gtk::Entry>("dates-start").set_text("2027-02-");
        glib::timeout_future(Duration::from_millis(800)).await;

        // After a crash, and asked for somewhere else.
        let stage = stage.again();
        let created = ask(&stage, folders::ERRANDS);
        until("the dates are back", || {
            stage.has("dates-start", |entry: &gtk::Entry| entry.text() == "2027-02-")
        })
        .await;
        pause().await;
        let words = stage.words();
        for kept in ["Here is what you had not finished.", "Theo", "Blocked", "Harbor Drone"] {
            assert!(words.contains(kept), "{kept} is missing in:\n{words}");
        }
        assert!(words.contains("Shoreline drift model"), "{words}");
        stage.get::<gtk::Entry>("dates-start").set_text("2027-02-08");
        stage.get::<gtk::Entry>("new-task-title").set_text("Order spare thrusters");
        stage.click("new-task-create");
        until("the task", || created.get().is_some()).await;
        let task = stage.detail(created.get().unwrap()).await.task;
        assert_eq!((task.status, task.assignees), (statuses::BLOCKED, vec![people::THEO]));
        assert_eq!(task.folders, [folders::HARBOR_DRONE]);
        assert_eq!(task.parents, [tasks::SHORELINE_DRIFT]);
        let days = [task.schedule.start(), task.schedule.due()].map(|day| day.unwrap().to_string());
        assert_eq!(days, ["2027-02-08", "2027-02-10"]);

        // Nothing is left of it for the next one.
        until("it closed", || !stage.has::<gtk::Widget>("new-task-title", |_| true)).await;
        ask(&stage, folders::ERRANDS);
        pause().await;
        let words = stage.words();
        assert!(words.contains("Errands") && !words.contains("not finished"), "{words}");
        assert_eq!(stage.get::<gtk::Entry>("dates-due").text(), "");
    });
}

#[test]
fn cap_create_task__dialog_brings_back_the_draft_of_an_earlier_version() {
    let name = "cap_create_task__dialog_brings_back_the_draft_of_an_earlier_version";
    on_screen(name, |stage| async move {
        let old = r#"{"title":"Order spare","description":"Ask three yards"}"#;
        stage.backend.save_local("draft/new-task".into(), old.into()).await.unwrap();
        let context = &stage.context;
        let draft = Draft { folder: Some(folders::HARBOR_DRONE), ..Draft::default() };
        ui_detail::new_task(&stage.window, &context.data, &context.edits, draft, |_| {});
        until("the text is back", || {
            stage.has("new-task-title", |entry: &gtk::Entry| entry.text() == "Order spare")
                && stage.has("new-task-description", |view| text(view) == "Ask three yards")
        })
        .await;
        pause().await;
        assert!(stage.words().contains("Harbor Drone"), "{}", stage.words());
    });
}

#[test]
fn cap_create_task__dialog_can_start_empty_instead() {
    on_screen("cap_create_task__dialog_can_start_empty_instead", |stage| async move {
        let ask = |schedule| {
            let context = &stage.context;
            let folder = Some(folders::HARBOR_DRONE);
            let draft = Draft { folder, schedule, ..Draft::default() };
            ui_detail::new_task(&stage.window, &context.data, &context.edits, draft, |_| {});
        };
        let close = || {
            stage.window.visible_dialog().unwrap().close();
        };
        let closed = || !stage.has::<gtk::Widget>("new-task-title", |_| true);
        ask(None);
        pause().await;
        stage.get::<gtk::Entry>("dates-due").set_text("2027-02-10");
        stage.click("new-task-assignees");
        choose(&stage, "new-task-assignees", "Theo");
        close_popover(&stage, "new-task-assignees");
        close();
        until("it closed", closed).await;

        // This time from a day in the calendar.
        let day: jiff::civil::Date = "2027-03-01".parse().unwrap();
        let schedule = stage.backend.catalog().calendar.plan(day, day, false);
        ask(Some(schedule));
        let due = || stage.get::<gtk::Entry>("dates-due").text();
        until("what was typed is back", || due() == "Feb 10, 2027").await;
        pause().await;
        stage.click_label("Start Empty");
        assert_eq!(due(), "Mar 1, 2027");
        let words = stage.words();
        assert!(!words.contains("Theo") && words.contains("Nobody"), "{words}");
        close();
        until("it closed", closed).await;
        pause().await;
        ask(None);
        pause().await;
        assert_eq!((due().as_str(), stage.words().contains("not finished")), ("", false));
    });
}

#[test]
fn cap_attachments__add_takes_pasted_files_and_pictures() {
    on_screen("cap_attachments__add_takes_pasted_files_and_pictures", |stage| async move {
        let task = tasks::SHORELINE_DRIFT;
        stage.open(task).await;
        let count = stage.detail(task).await.attachments.len();
        let comment = stage.get::<gtk::TextView>("detail-comment");
        let file = glib::home_dir().join("tide table.txt");
        std::fs::write(&file, "high, low").unwrap();
        let files = gdk::FileList::from_array(&[gio::File::for_path(&file)]);
        comment.clipboard().set(&files);
        comment.emit_paste_clipboard();
        until("the file is listed", || stage.words().contains("tide table.txt")).await;

        let pixel = glib::Bytes::from_static(&[200, 30, 30, 255]);
        let picture = gdk::MemoryTexture::new(1, 1, gdk::MemoryFormat::R8g8b8a8, &pixel, 4);
        comment.clipboard().set_texture(&picture);
        comment.emit_paste_clipboard();
        until("the picture is listed", || stage.words().contains("Picture 2027-01-18")).await;
        assert_eq!(stage.detail(task).await.attachments.len(), count + 2);
        assert_eq!(text(&comment), "", "neither is text");
    });
}

#[test]
fn cap_attachments__add_shows_that_it_is_waiting() {
    on_screen("cap_attachments__add_shows_that_it_is_waiting", |stage| async move {
        let clock = Clock::fixed();
        let options = Options { sending: Sending::OnRequest, ..Options::default() };
        let backend = DemoBackend::with(DataSet::new(&clock), clock, options);
        stage.window.destroy();
        let stage = Stage::new(backend);
        stage.open(tasks::SHORELINE_DRIFT).await;
        let file = glib::home_dir().join("tide table.txt");
        std::fs::write(&file, "high, low").unwrap();
        let edit = Edit::AddAttachment { task: tasks::SHORELINE_DRIFT, path: file };
        stage.context.edits.submit_one("Attached", edit);
        until("it waits", || stage.words().contains("Uploading…")).await;
        stage.backend.send_now();
        until("it is there", || !stage.words().contains("Uploading…")).await;
        assert!(stage.words().contains("tide table.txt"));
    });
}

/// Types at the end of a field, as fast as a key press.
fn add(view: &gtk::TextView, text: &str) {
    view.buffer().insert(&mut view.buffer().end_iter(), text);
}

#[test]
fn cap_comments__write_stays_with_its_task() {
    on_screen("cap_comments__write_stays_with_its_task", |stage| async move {
        let (first, second) = (tasks::SHORELINE_DRIFT, tasks::EVERY_FIELD);
        let count = stage.detail(second).await.comments.len();
        stage.open(first).await;
        stage.get::<gtk::TextView>("detail-comment").buffer().set_text("Only for the first");
        stage.get::<gtk::Entry>("detail-add-subtask").set_text("Subtask of the first");
        stage.pane.set_task(Some(second));
        // Before anything of the second task was read.
        assert_eq!(text(&stage.get("detail-comment")), "");
        assert_eq!(stage.get::<gtk::Entry>("detail-add-subtask").text(), "");
        stage.click("detail-comment-send");
        pause().await;
        assert_eq!(stage.detail(second).await.comments.len(), count);
        stage.open(first).await;
        until("the drafts are back", || {
            stage.has("detail-comment", |view| text(view) == "Only for the first")
                && stage.has("detail-add-subtask", |entry: &gtk::Entry| {
                    entry.text() == "Subtask of the first"
                })
        })
        .await;
    });
}

#[test]
fn cap_comments__write_begins_before_the_draft_was_read() {
    on_screen("cap_comments__write_begins_before_the_draft_was_read", |stage| async move {
        let task = tasks::SHORELINE_DRIFT;
        stage.open(task).await;
        stage.get::<gtk::TextView>("detail-comment").buffer().set_text("Older");
        pause().await;
        let stage = stage.again();
        stage.pane.set_task(Some(task));
        let comment = stage.get::<gtk::TextView>("detail-comment");
        add(&comment, "Newer");
        pause().await;
        let now = text(&comment);
        assert!(now.contains("Older") && now.contains("Newer"), "{now:?}");
        let stage = stage.again();
        stage.open(task).await;
        until("both are saved", || stage.has("detail-comment", |view| text(view) == now)).await;
    });
}

#[test]
fn cap_comments__write_leaves_no_draft_of_what_was_sent_at_once() {
    on_screen("cap_comments__write_leaves_no_draft_of_what_was_sent_at_once", |stage| async move {
        let task = tasks::SHORELINE_DRIFT;
        stage.open(task).await;
        let comment = stage.get::<gtk::TextView>("detail-comment");
        add(&comment, "Half");
        pause().await;
        add(&comment, " a thought");
        stage.click("detail-comment-send");
        pause().await;
        assert_eq!(text(&comment), "");
        let stage = stage.again();
        stage.open(task).await;
        pause().await;
        assert_eq!(text(&stage.get("detail-comment")), "");
    });
}

#[test]
fn cap_comments__write_is_saved_without_a_pause() {
    on_screen("cap_comments__write_is_saved_without_a_pause", |stage| async move {
        let task = tasks::SHORELINE_DRIFT;
        stage.open(task).await;
        pause().await;
        let comment = stage.get::<gtk::TextView>("detail-comment");
        for _ in 0..40 {
            add(&comment, "word ");
            glib::timeout_future(Duration::from_millis(100)).await;
        }
        // Not closed, but killed: only what the backend has by now is left.
        let saved = stage.backend.load_local(format!("draft/{}", task.0)).await.unwrap();
        let kept = saved.unwrap_or_default().matches("word").count();
        assert!(kept >= 15, "only {kept} of 40 words survived");
    });
}

/// A comment of the user that can still be changed, with a reply of a colleague.
async fn discuss(stage: &Stage, task: TaskId) -> model::CommentId {
    let edit = Edit::AddComment { task, markup: "First thought".to_owned(), reply_to: None };
    stage.context.edits.submit_one("Comment added", edit);
    until("the comment", || stage.words().contains("First thought")).await;
    let detail = stage.detail(task).await;
    detail.comments.iter().find(|comment| comment.markup == "First thought").unwrap().id
}

#[test]
fn cap_comments__write_change_keeps_what_is_typed_while_it_is_saved() {
    on_screen(
        "cap_comments__write_change_keeps_what_is_typed_while_it_is_saved",
        |stage| async move {
            let task = tasks::SHORELINE_DRIFT;
            stage.open(task).await;
            discuss(&stage, task).await;
            let mut change = None;
            walk(stage.window.upcast_ref(), &mut |widget| {
                if widget.tooltip_text().is_some_and(|text| text == "Change this comment")
                    && widget.is_mapped()
                {
                    change = widget.downcast_ref::<gtk::Button>().cloned();
                }
            });
            change.expect("a button to change it").emit_clicked();
            let field = stage.get::<gtk::TextView>("detail-change-comment");
            add(&field, ", better");
            stage.click("detail-change-comment-send");
            add(&field, " and longer");
            pause().await;
            let field = stage.get::<gtk::TextView>("detail-change-comment");
            assert_eq!(text(&field), "First thought, better and longer");
        },
    );
}

#[test]
fn cap_comments__write_reply_outlives_the_comment_it_was_for() {
    on_screen("cap_comments__write_reply_outlives_the_comment_it_was_for", |stage| async move {
        let task = tasks::SHORELINE_DRIFT;
        stage.open(task).await;
        let id = discuss(&stage, task).await;
        stage.click(&format!("reply-{}", id.0));
        add(&stage.get("detail-reply"), "A long answer");
        pause().await;
        stage.context.edits.submit_one("Comment deleted", Edit::DeleteComment(id));
        until("the comment is gone", || !stage.words().contains("First thought")).await;
        assert!(stage.words().contains("A long answer"), "{}", stage.words());
        let stage = stage.again();
        stage.open(task).await;
        until("it is still there", || stage.words().contains("A long answer")).await;
    });
}

#[test]
fn cap_task_detail__description_that_was_only_opened_is_never_sent() {
    let name = "cap_task_detail__description_that_was_only_opened_is_never_sent";
    on_screen(name, |stage| async move {
        let task = tasks::SHORELINE_DRIFT;
        stage.open(task).await;
        stage.click("detail-edit-description");
        let theirs = Edit::SetDescription(task, "Theirs".to_owned());
        stage.backend.colleague(people::THEO, &theirs).unwrap();
        pause().await;
        stage.click("detail-description-save");
        pause().await;
        assert_eq!(stage.detail(task).await.description, "Theirs");
    });
}

#[test]
fn cap_task_detail__description_saved_while_typing_goes_on_is_no_conflict() {
    let name = "cap_task_detail__description_saved_while_typing_goes_on_is_no_conflict";
    on_screen(name, |stage| async move {
        let task = tasks::SHORELINE_DRIFT;
        stage.open(task).await;
        stage.click("detail-edit-description");
        let editor = stage.get::<gtk::TextView>("detail-description-editor");
        add(&editor, " One.");
        stage.click("detail-description-save");
        add(&editor, " Two.");
        pause().await;
        assert!(stage.detail(task).await.description.contains("One."));
        assert!(text(&editor).ends_with(" One. Two."));
        assert!(!stage.words().contains("changed in Wrike"), "{}", stage.words());
    });
}

#[test]
fn cap_task_detail__checklist_takes_quick_ticks() {
    on_screen("cap_task_detail__checklist_takes_quick_ticks", |stage| async move {
        let clock = Clock::fixed();
        let options = Options { latency: Duration::from_millis(100), ..Options::default() };
        stage.window.destroy();
        let stage = Stage::new(DemoBackend::with(DataSet::new(&clock), clock, options));
        let task = tasks::SHORELINE_DRIFT;
        stage.open(task).await;
        let before = stage.detail(task).await.description;
        let was: Vec<_> = Document::parse(&before).checks().iter().map(|c| c.checked).collect();
        let ticks = || {
            let mut boxes = Vec::new();
            walk(&find(stage.window.upcast_ref(), "detail-description").unwrap(), &mut |widget| {
                boxes.extend(widget.downcast_ref::<gtk::CheckButton>().cloned());
            });
            boxes
        };
        // The pane is reading the task again when the first box is ticked.
        stage.backend.colleague(people::THEO, &Edit::SetTitle(task, "Other".to_owned())).unwrap();
        glib::timeout_future(Duration::from_millis(50)).await;
        assert_ne!(text(&stage.get("detail-title")), "Other", "it is not read yet");
        ticks()[0].set_active(!was[0]);
        until("the new title", || text(&stage.get("detail-title")) == "Other").await;
        ticks()[1].set_active(!was[1]);
        pause().await;
        pause().await;
        let wanted = markup::set_checkbox(&before, 0, !was[0]).unwrap();
        let wanted = markup::set_checkbox(&wanted, 1, !was[1]).unwrap();
        assert_eq!(stage.detail(task).await.description, wanted);
    });
}

#[test]
fn deleted_task_gives_back_what_was_written() {
    on_screen("deleted_task_gives_back_what_was_written", |stage| async move {
        let task = tasks::SHORELINE_DRIFT;
        stage.open(task).await;
        add(&stage.get("detail-comment"), "Half a thought");
        stage.backend.colleague(people::THEO, &Edit::DeleteTask(task)).unwrap();
        until("the task is gone", || stage.words().contains("This task is gone")).await;
        stage.click_label("Copy what you wrote");
        let copied = stage.window.clipboard().read_text_future().await.unwrap().unwrap();
        assert!(copied.contains("Half a thought"), "{copied}");
    });
}

#[test]
fn cap_task_detail__fields_title_is_saved_when_the_window_closes() {
    on_screen(
        "cap_task_detail__fields_title_is_saved_when_the_window_closes",
        |stage| async move {
            let task = tasks::SHORELINE_DRIFT;
            stage.open(task).await;
            let title = stage.get::<gtk::TextView>("detail-title");
            title.grab_focus();
            title.buffer().set_text("Another title");
            stage.window.close();
            pause().await;
            assert_eq!(stage.detail(task).await.task.title, "Another title");
        },
    );
}

#[test]
fn cap_create_task__dialog_with_a_title_leaves_the_unfinished_one() {
    let name = "cap_create_task__dialog_with_a_title_leaves_the_unfinished_one";
    on_screen(name, |stage| async move {
        let ask = |draft: Draft| {
            let context = &stage.context;
            let draft = Draft { folder: Some(folders::HARBOR_DRONE), ..draft };
            ui_detail::new_task(&stage.window, &context.data, &context.edits, draft, |_| {});
        };
        ask(Draft::default());
        stage.get::<gtk::Entry>("new-task-title").set_text("Order spare");
        add(&stage.get("new-task-description"), "Ask three yards");
        glib::timeout_future(Duration::from_millis(800)).await;
        let close = || {
            stage.window.visible_dialog().unwrap().close();
        };
        close();
        until("it closed", || !stage.has::<gtk::Widget>("new-task-title", |_| true)).await;
        ask(Draft { title: "A subtask".to_owned(), ..Draft::default() });
        pause().await;
        stage.click("new-task-create");
        until("it closed", || !stage.has::<gtk::Widget>("new-task-title", |_| true)).await;
        ask(Draft::default());
        until("the first one is back", || {
            stage.has("new-task-title", |entry: &gtk::Entry| entry.text() == "Order spare")
                && stage.has("new-task-description", |view| text(view) == "Ask three yards")
        })
        .await;
    });
}

#[test]
fn cap_task_detail__fields_keep_their_editor_when_a_colleague_clears_one() {
    let name = "cap_task_detail__fields_keep_their_editor_when_a_colleague_clears_one";
    on_screen(name, |stage| async move {
        let task = tasks::EVERY_FIELD;
        stage.open(task).await;
        let values = stage.detail(task).await.task.fields;
        let field = *values.iter().find(|(_, v)| matches!(v, FieldValue::Text(_))).unwrap().0;
        let catalog = stage.backend.catalog();
        for other in values.keys().filter(|id| **id != field && !catalog.fields[*id].read_only) {
            stage.backend.colleague(people::THEO, &Edit::SetField(task, *other, None)).unwrap();
        }
        // Only then a cleared field goes out of sight.
        until("fields are hidden", || stage.words().contains("empty fields")).await;
        let value = format!("field-{}", field.0);
        stage.click(&value);
        let mut found = None;
        walk(&stage.get(&value), &mut |widget| {
            found = widget.downcast_ref::<gtk::TextView>().cloned().or(found.take());
        });
        let editor = found.expect("a field to type in");
        add(&editor, " and more");
        stage.backend.colleague(people::THEO, &Edit::SetField(task, field, None)).unwrap();
        pause().await;
        assert!(editor.is_mapped(), "the editor is gone with what was typed");
    });
}

/// How long the pane takes with 5,000 more tasks around it.
#[test]
#[ignore = "a measurement; run it in release"]
fn speed_with_many_tasks() {
    on_screen("speed_with_many_tasks", |stage| async move {
        stage.window.destroy();
        let clock = Clock::fixed();
        let data = DataSet::with_generated(&clock, 5_000);
        let ids: Vec<_> = data
            .records
            .iter()
            .filter(|record| !record.deleted)
            .map(|record| record.task.id)
            .rev()
            .take(400)
            .collect();
        let stage = Stage::new(DemoBackend::with(data, clock, Options::default()));
        stage.context.data.set_scope(Scope::Folder(folders::GENERATED));
        until("the list", || stage.context.data.load() == Load::Ready).await;
        stage.open(tasks::SHORELINE_DRIFT).await;
        let report = |what: &str, mut times: Vec<Duration>| {
            times.sort();
            let at = |part: usize| times[(times.len() - 1) * part / 100].as_secs_f64() * 1000.0;
            println!(
                "measured {what}: median {:.2} ms, 95 % {:.2} ms, worst {:.2} ms",
                at(50),
                at(95),
                at(100)
            );
        };

        // What the click itself costs before the next frame can be drawn.
        let mut first = Vec::new();
        for id in &ids {
            let started = Instant::now();
            stage.pane.set_task(Some(*id));
            first.push(started.elapsed());
            glib::timeout_future(Duration::from_millis(4)).await;
        }
        report("switch to another task, before the next frame", first);

        for (what, id) in [
            ("a plain task", ids[0]),
            ("the longest discussion", tasks::LONG_DISCUSSION),
            ("the rich description", tasks::RICH_DESCRIPTION),
            ("every field", tasks::EVERY_FIELD),
        ] {
            let mut whole = Vec::new();
            for _ in 0..20 {
                stage.pane.set_task(None);
                glib::timeout_future(Duration::from_millis(20)).await;
                let started = Instant::now();
                stage.open(id).await;
                whole.push(started.elapsed());
            }
            report(&format!("open {what} until all is shown, polled every 5 ms"), whole);
        }

        let before = resident();
        for id in ids.iter().chain(&ids) {
            stage.pane.set_task(Some(*id));
            glib::timeout_future(Duration::from_millis(4)).await;
        }
        println!("measured memory: {before} MB, after 800 more tasks {} MB", resident());
    });
}

fn resident() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with("VmRSS")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse::<u64>().unwrap() / 1024
}
