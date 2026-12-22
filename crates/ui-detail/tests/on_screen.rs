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

use std::cell::RefCell;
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
    DetailView, Draft, Edits, LiveData, Load, NoNavigation, Prefs, Selection, Toasts, ViewContext,
    ViewOptions,
};

const INSIDE: &str = "UI_DETAIL_TEST_INSIDE";

/// Runs `test` in a compositor: this process starts itself again there, for that test alone.
fn on_screen<F: Future<Output = ()> + 'static>(name: &str, test: impl FnOnce(Stage) -> F) {
    if std::env::var_os(INSIDE).is_some() {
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
        let shared: Arc<dyn Backend> = Arc::new(backend.clone());
        let overlay = adw::ToastOverlay::new();
        let data = LiveData::new(shared.clone(), ui_kit::Clock::fixed(backend.clock().now()));
        let context = ViewContext {
            data,
            selection: Selection::new(),
            edits: Edits::new(shared, Toasts::new(&overlay)),
            options: ViewOptions::default(),
            prefs: Prefs::new(ui_kit::Preferences::default()),
            navigate: Rc::new(NoNavigation),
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
        stage.click("new-task-create");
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
