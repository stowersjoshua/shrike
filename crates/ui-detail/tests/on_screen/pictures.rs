//! Pictures in descriptions.

use model::{AttachmentId, ContactId, SyncPhase};
use ui_kit::{FilesToShow, ViewKind};

use super::*;

const SOMEONE: ContactId = people::THEO;
const WITH_PICTURE: TaskId = tasks::TWO_PARENTS;

/// Remembers what was to be shown over the window.
#[derive(Default)]
struct Shows(RefCell<Vec<FilesToShow>>);

impl Navigate for Shows {
    fn open_task(&self, _: TaskId) {}
    fn open_scope(&self, _: Scope, _: Option<ViewKind>) {}
    fn new_task(&self, _: Draft) {}
    fn show_files(&self, files: FilesToShow) {
        self.0.borrow_mut().push(files);
    }
}

fn pictures(stage: &Stage) -> Vec<gtk::Button> {
    let mut found = Vec::new();
    walk(stage.window.upcast_ref(), &mut |widget| {
        if widget.widget_name() == "detail-picture" {
            found.extend(widget.downcast_ref::<gtk::Button>().cloned());
        }
    });
    found
}

/// What the marks say that stand for pictures.
fn marks(stage: &Stage) -> Vec<String> {
    let mut found = Vec::new();
    walk(stage.window.upcast_ref(), &mut |widget| {
        if widget.has_css_class("detail-picture") {
            found.extend(widget.tooltip_text().map(String::from));
        }
    });
    found
}

fn describe(stage: &Stage, task: TaskId, description: &str) {
    let edit = Edit::SetDescription(task, description.to_owned());
    stage.backend.colleague(SOMEONE, &edit).unwrap();
}

/// Adds a picture to the files of the task.
fn attach(stage: &Stage, task: TaskId, name: &str) {
    let path = glib::home_dir().join(name);
    let pixels = glib::Bytes::from_owned(vec![90; 40 * 20 * 4]);
    let picture = gdk::MemoryTexture::new(40, 20, gdk::MemoryFormat::R8g8b8a8, &pixels, 160);
    picture.save_to_png(&path).unwrap();
    stage.context.edits.submit_one("Attached", Edit::AddAttachment { task, path });
}

#[test]
fn cap_task_detail__pictures_are_seen_and_open_in_the_viewer() {
    let name = "pictures::cap_task_detail__pictures_are_seen_and_open_in_the_viewer";
    on_screen(name, |stage| async move {
        let shows = Rc::new(Shows::default());
        stage.window.destroy();
        let stage = Stage::with(DemoBackend::new(), shows.clone());
        let task = WITH_PICTURE;
        stage.open(task).await;
        until("the picture is there", || pictures(&stage).len() == 1).await;
        assert!(marks(&stage).is_empty(), "nothing else is missing");
        let words = stage.words();
        assert!(words.contains("It has to be found again here:"), "{words}");
        assert!(words.contains("never from the stern"), "{words}");

        let picture = pictures(&stage).remove(0);
        until("it has a size", || picture.width() > 200).await;
        picture.emit_clicked();
        let shown = shows.0.borrow_mut().pop().expect("the viewer opens");
        let files = stage.detail(task).await.attachments;
        let place = files.iter().find(|file| file.name == "target-place.png").unwrap().id;
        assert_eq!((shown.task, shown.first), (task, place));
        assert_eq!(shown.files, files, "the others are a key press away");
        (shown.closed)(AttachmentId(0));
        assert!(picture.is_focus(), "one goes on where one was");
    });
}

#[test]
fn cap_task_detail__pictures_stay_in_the_text_when_it_is_edited() {
    let name = "pictures::cap_task_detail__pictures_stay_in_the_text_when_it_is_edited";
    on_screen(name, |stage| async move {
        let task = WITH_PICTURE;
        stage.open(task).await;
        let before = stage.detail(task).await.description;
        let start = before.find("<img").expect("a picture in the example");
        let picture = &before[start..=start + before[start..].find('>').unwrap()];
        stage.click("detail-edit-description");
        let editor = stage.get::<gtk::TextView>("detail-description-editor");
        until("the editor shows it", || {
            let mut is_shown = false;
            walk(editor.upcast_ref(), &mut |widget| {
                is_shown |= widget.type_().name() == "DetailFitted" && widget.width() > 100;
            });
            is_shown
        })
        .await;
        add(&editor, " Ask first.");
        stage.click("detail-description-save");
        pause().await;
        let after = stage.detail(task).await.description;
        assert!(after.contains("Ask first."), "{after}");
        assert!(after.contains(picture), "{after}");
        until("it is shown again", || pictures(&stage).len() == 1).await;
    });
}

#[test]
fn cap_task_detail__pictures_from_elsewhere_are_only_marks() {
    let name = "pictures::cap_task_detail__pictures_from_elsewhere_are_only_marks";
    on_screen(name, |stage| async move {
        let task = WITH_PICTURE;
        describe(
            &stage,
            task,
            "Map:<br /><img src=\"https://tracker.example.com/target-place.png\" alt=\"Old map\" />\
             <br />Plot:<br /><img src=\"https://example.com/attachments/target-place.png\" />",
        );
        stage.open(task).await;
        until("the known one is there", || pictures(&stage).len() == 1).await;
        let marks = marks(&stage);
        assert_eq!(marks.len(), 1, "{marks:?}");
        assert!(marks[0].contains("not a file of the task"), "{marks:?}");
        assert!(stage.words().contains("Old map"));
    });
}

#[test]
fn cap_task_detail__pictures_come_when_the_file_does() {
    let name = "pictures::cap_task_detail__pictures_come_when_the_file_does";
    on_screen(name, |stage| async move {
        let task = tasks::SHORELINE_DRIFT;
        let image = |name: &str| format!("<img src=\"https://example.com/attachments/{name}\" />");
        describe(&stage, task, &format!("One:<br />{}", image("one.png")));
        stage.open(task).await;
        until("it is explained", || marks(&stage).iter().any(|why| why.contains("not a file")))
            .await;
        attach(&stage, task, "one.png");
        until("it is there", || pictures(&stage).len() == 1).await;
        until("in its own size", || pictures(&stage)[0].width() == 40).await;
        assert!(marks(&stage).is_empty());
    });
}

#[test]
fn cap_task_detail__pictures_come_when_the_connection_does() {
    let name = "pictures::cap_task_detail__pictures_come_when_the_connection_does";
    on_screen(name, |stage| async move {
        stage.backend.set_phase(SyncPhase::Offline);
        stage.open(WITH_PICTURE).await;
        until("it is explained", || marks(&stage).iter().any(|why| why.contains("online"))).await;
        assert!(pictures(&stage).is_empty());
        stage.backend.set_phase(SyncPhase::Idle);
        until("it is there", || pictures(&stage).len() == 1).await;
        assert!(marks(&stage).is_empty());
    });
}

#[test]
fn cap_task_detail__pictures_are_all_there_also_if_there_are_many() {
    let name = "pictures::cap_task_detail__pictures_are_all_there_also_if_there_are_many";
    on_screen(name, |stage| async move {
        let task = tasks::SHORELINE_DRIFT;
        let names: Vec<_> = (0..7).map(|n| format!("{n}.png")).collect();
        let mut description = String::from("All:<br />");
        for name in &names {
            attach(&stage, task, name);
            let image = format!("<img src=\"https://example.com/attachments/{name}\" /><br />");
            description.push_str(&image);
        }
        pause().await;
        describe(&stage, task, &description);
        stage.open(task).await;
        until("all are there", || pictures(&stage).len() == names.len()).await;
        assert!(marks(&stage).is_empty());
    });
}
