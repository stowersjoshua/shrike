//! Folders are made, renamed and deleted, and tasks move into a new one.

use demo::known::{folders, people, tasks};
use gtk::prelude::*;
use model::{Edit, FolderId, NewFolder, Scope, SyncPhase, TaskId};
use ui_kit::ViewKind;

use crate::stage::{Desktop, Failure, Look, Stage, play, visit};

/// A failure that ends the test. A panic would let the main loop run until the time is up.
fn check(is_right: bool, otherwise: &str) -> Result<(), Failure> {
    if is_right { Ok(()) } else { Err(otherwise.into()) }
}

fn same<T: PartialEq + std::fmt::Debug>(is: &T, wanted: &T) -> Result<(), Failure> {
    check(is == wanted, &format!("{is:?} is not {wanted:?}"))
}

/// Runs `act` in the main window with a project in the table.
fn in_project(name: &str, act: impl AsyncFn(Stage) -> Result<(), Failure> + 'static) {
    let look = Look { size: (1440, 900), ..Look::default() };
    play(name, &[look], async move |_, desktop: Desktop| {
        let stage = desktop.open(None).await?;
        stage.go(ViewKind::Table, folders::HARBOR_DRONE).await?;
        act(stage).await
    });
}

/// Whether this text is on screen in the widget with this name.
fn says(stage: &Stage, within: &str, text: &str) -> bool {
    let mut found = false;
    if let Some(widget) = stage.named(within) {
        visit(&widget, &mut |widget| {
            found |= widget.downcast_ref::<gtk::Label>().is_some_and(|label| label.text() == text);
        });
    }
    found
}

/// Waits for a text anywhere in the window.
async fn see(stage: &Stage, text: &str) -> Result<(), Failure> {
    let root = stage.root().widget_name();
    stage.until(&format!("“{text}” is on screen"), || says(stage, &root, text)).await
}

fn act(stage: &Stage, action: &str) -> Result<(), Failure> {
    Ok(WidgetExt::activate_action(&stage.root(), action, None)?)
}

/// Types a name into the dialog that is open, and confirms it.
async fn name(stage: &Stage, name: &str) -> Result<(), Failure> {
    stage.until("the name can be typed", || stage.has_focus_in("folder-name")).await?;
    stage.type_text(name).await?;
    stage.key("Return").await?;
    stage.until("the dialog is gone", || stage.named("folder-name").is_none()).await
}

fn typed_name(stage: &Stage) -> Result<String, Failure> {
    let row = stage.named("folder-name").and_downcast::<adw::EntryRow>();
    Ok(row.ok_or("the dialog is gone")?.text().into())
}

fn find(stage: &Stage, title: &str) -> Option<FolderId> {
    let catalog = stage.window.context().data.catalog();
    catalog.folders.values().find(|folder| folder.title == title).map(|folder| folder.id)
}

fn title(stage: &Stage, folder: FolderId) -> Option<String> {
    let catalog = stage.window.context().data.catalog();
    catalog.folders.get(&folder).map(|folder| folder.title.clone())
}

/// Waits until a folder with this title is there, in this place.
async fn made(stage: &Stage, title: &str, parent: FolderId) -> Result<FolderId, Failure> {
    stage.until(&format!("there is “{title}”"), || find(stage, title).is_some()).await?;
    let id = find(stage, title).ok_or("gone again")?;
    let catalog = stage.window.context().data.catalog();
    let parents = catalog.folders.get(&id).map(|folder| folder.parents.clone());
    (parents.as_deref() == Some(&[parent]))
        .then_some(id)
        .ok_or_else(|| format!("“{title}” is in {parents:?} and not in {parent:?}").into())
}

async fn is_open(stage: &Stage, folder: FolderId) -> Result<(), Failure> {
    stage.has_tasks(ViewKind::Table, Scope::Folder(folder)).await
}

/// The folders that a task is in, sorted.
fn places(stage: &Stage, task: TaskId) -> Vec<FolderId> {
    let task = stage.window.context().data.task(task);
    let mut folders = task.map(|task| task.folders).unwrap_or_default();
    folders.sort_unstable();
    folders
}

/// Moves the focus in the sidebar to the row with this text.
async fn focus_row(stage: &Stage, title: &str) -> Result<(), Failure> {
    let row = || {
        let mut found = None;
        visit(&stage.named("sidebar-list")?, &mut |widget| {
            if widget.downcast_ref::<gtk::Label>().is_some_and(|label| label.text() == title) {
                found = Some(widget.clone());
            }
        });
        // What the arrow keys go to is the row itself, not the arrow in it.
        std::iter::successors(found, WidgetExt::parent)
            .find(|widget| widget.is_focusable() && !widget.is::<gtk::TreeExpander>())
    };
    row().ok_or(format!("“{title}” is not in the sidebar"))?.grab_focus();
    stage.settle().await;
    let has_it = || row().is_some_and(|row| stage.focus() == Some(row));
    stage.until(&format!("“{title}” has the focus"), has_it).await
}

/// Picks an entry of the menu that is open, by the keyboard.
async fn choose(stage: &Stage, down: usize) -> Result<(), Failure> {
    for _ in 0..down {
        stage.key("Down").await?;
    }
    stage.key("Return").await
}

#[test]
fn cap_folders__create_with_the_shortcut_opens_it_below_the_open_place() {
    let test = "folders::cap_folders__create_with_the_shortcut_opens_it_below_the_open_place";
    in_project(test, async |stage| {
        stage.key("ctrl+alt+n").await?;
        see(&stage, "Field Robotics / Programs / Harbor Drone").await?;
        name(&stage, "  Sea trials ").await?;
        let new = made(&stage, "Sea trials", folders::HARBOR_DRONE).await?;
        is_open(&stage, new).await?;
        see(&stage, "Created “Sea trials”").await?;
        stage.until("it is in the sidebar", || says(&stage, "sidebar-list", "Sea trials")).await
    });
}

#[test]
fn cap_folders__create_from_the_menu_of_a_closed_space_unfolds_it() {
    let test = "folders::cap_folders__create_from_the_menu_of_a_closed_space_unfolds_it";
    in_project(test, async |stage| {
        check(!says(&stage, "sidebar-list", "Errands"), "Personal is unfolded already")?;
        focus_row(&stage, "Personal").await?;
        stage.key("shift+F10").await?;
        see(&stage, "Copy link").await?;
        check(find(&stage, "Boat shed").is_none(), "it is there already")?;
        choose(&stage, 0).await?;
        name(&stage, "Boat shed").await?;
        let new = made(&stage, "Boat shed", folders::PERSONAL).await?;
        is_open(&stage, new).await?;
        stage.until("it is in the sidebar", || says(&stage, "sidebar-list", "Boat shed")).await?;
        check(says(&stage, "sidebar-list", "Errands"), "Personal is not unfolded")?;
        Ok(())
    });
}

#[test]
fn cap_folders__create_from_the_palette_and_from_the_button() {
    let test = "folders::cap_folders__create_from_the_palette_and_from_the_button";
    in_project(test, async |stage| {
        stage.key("ctrl+k").await?;
        stage.type_text("new folder").await?;
        stage.key("Return").await?;
        name(&stage, "First").await?;
        let first = made(&stage, "First", folders::HARBOR_DRONE).await?;
        is_open(&stage, first).await?;

        let button = stage.named("new-folder").and_downcast::<gtk::Button>();
        button.ok_or("there is no button")?.emit_clicked();
        name(&stage, "Second").await?;
        let second = made(&stage, "Second", first).await?;
        is_open(&stage, second).await
    });
}

#[test]
fn cap_folders__create_asks_for_the_place_if_none_is_open() {
    let test = "folders::cap_folders__create_asks_for_the_place_if_none_is_open";
    in_project(test, async |stage| {
        stage.go(ViewKind::MyWork, folders::PERSONAL).await?;
        stage.key("ctrl+alt+n").await?;
        see(&stage, "Choose a space or folder").await?;
        stage.type_text("Someday").await?;
        // There is no place yet, so this opens the list of places.
        stage.key("Return").await?;
        stage.type_text("errands").await?;
        stage.key("Return").await?;
        see(&stage, "Personal / Errands").await?;
        check(find(&stage, "Someday").is_none(), "it was created without a confirmation")?;
        stage.until("the name has the focus", || stage.has_focus_in("folder-name")).await?;
        stage.key("Return").await?;
        let new = made(&stage, "Someday", folders::ERRANDS).await?;
        is_open(&stage, new).await
    });
}

#[test]
fn cap_folders__create_undone_goes_back_to_the_folder_above() {
    let test = "folders::cap_folders__create_undone_goes_back_to_the_folder_above";
    in_project(test, async |stage| {
        stage.go(ViewKind::MyWork, folders::PERSONAL).await?;
        focus_row(&stage, "Personal").await?;
        stage.key("ctrl+alt+n").await?;
        name(&stage, "Boat shed").await?;
        let new = made(&stage, "Boat shed", folders::PERSONAL).await?;
        is_open(&stage, new).await?;

        stage.key("ctrl+z").await?;
        is_open(&stage, folders::PERSONAL).await?;
        same(&find(&stage, "Boat shed"), &None)?;
        // Back must not lead to a folder that is gone.
        stage.key("alt+Left").await?;
        stage.has_tasks(ViewKind::MyWork, Scope::MyWork).await?;

        stage.key("ctrl+shift+z").await?;
        made(&stage, "Boat shed", folders::PERSONAL).await?;
        Ok(())
    });
}

/// A colleague deletes the place while the name is typed.
#[test]
fn cap_folders__create_asks_again_if_the_place_is_gone() {
    let test = "folders::cap_folders__create_asks_again_if_the_place_is_gone";
    in_project(test, async |stage| {
        let old = NewFolder { title: "Old".to_owned(), parent: folders::PERSONAL };
        stage.demo.colleague(people::THEO, &Edit::CreateFolder(old))?;
        let old = made(&stage, "Old", folders::PERSONAL).await?;
        stage.go(ViewKind::Table, old).await?;
        stage.key("ctrl+alt+n").await?;
        stage.type_text("Boat shed").await?;
        stage.demo.colleague(people::THEO, &Edit::DeleteFolder(old))?;
        stage.until("it is gone", || find(&stage, "Old").is_none()).await?;
        stage.settle().await;
        check(stage.has_focus_in("folder-name"), "the dialog has lost the keyboard")?;
        stage.key("Return").await?;
        see(&stage, "Choose a space or folder").await?;
        same(&typed_name(&stage)?.as_str(), &"Boat shed")?;
        // Another place, and it can be created after all.
        stage.type_text("errands").await?;
        stage.key("Return").await?;
        see(&stage, "Personal / Errands").await?;
        stage.key("Return").await?;
        let new = made(&stage, "Boat shed", folders::ERRANDS).await?;
        is_open(&stage, new).await
    });
}

#[test]
fn cap_folders__collect_moves_tasks_out_of_subfolders_in_one_step() {
    let test = "folders::cap_folders__collect_moves_tasks_out_of_subfolders_in_one_step";
    in_project(test, async |stage| {
        // The first is in a project below this folder, the second also in a folder elsewhere, and
        // the third is only below its parent task.
        stage.go(ViewKind::Table, folders::PROGRAMS).await?;
        let chosen = [tasks::PILOT_REVIEW, tasks::SHORELINE_DRIFT, tasks::WATER_INGRESS_TEST];
        let before = chosen.map(|id| places(&stage, id));
        same(
            &before,
            &[
                vec![folders::HARBOR_DRONE],
                vec![folders::HARBOR_DRONE, folders::SENSORS_BACKLOG],
                vec![],
            ],
        )?;
        stage.window.context().selection.set(chosen.to_vec(), Some(chosen[1]));
        act(&stage, "task.move-to-new-folder")?;
        see(&stage, "The 3 selected tasks go into it.").await?;
        name(&stage, "Sea trials").await?;

        let new = made(&stage, "Sea trials", folders::PROGRAMS).await?;
        let mut wanted = [vec![new], vec![folders::SENSORS_BACKLOG, new], vec![new]];
        wanted.iter_mut().for_each(|folders| folders.sort_unstable());
        let moved = || chosen.map(|id| places(&stage, id)) == wanted;
        stage.until("they are there and not in the project", moved).await?;
        see(&stage, "Moved 3 tasks to “Sea trials”").await?;
        stage.until("it is in the sidebar", || says(&stage, "sidebar-list", "Sea trials")).await?;
        same(&stage.window.context().data.scope(), &Some(Scope::Folder(folders::PROGRAMS)))?;

        stage.key("ctrl+z").await?;
        let back = || chosen.map(|id| places(&stage, id)) == before;
        stage.until("they are where they were", back).await?;
        stage.until("the folder is gone", || find(&stage, "Sea trials").is_none()).await
    });
}

#[test]
fn cap_folders__collect_from_the_menu_of_every_view() {
    let test = "folders::cap_folders__collect_from_the_menu_of_every_view";
    in_project(test, async |stage| {
        for kind in [ViewKind::Table, ViewKind::Board, ViewKind::Gantt, ViewKind::Calendar] {
            stage.go(kind, folders::HARBOR_DRONE).await?;
            stage.window.context().selection.select_only(tasks::PILOT_REVIEW);
            stage.until("the view has the focus", || stage.has_focus_in(kind.id())).await?;
            stage.key("shift+F10").await?;
            see(&stage, "Move to new folder…").await?;
            // The entries before it, without the first, which is chosen when the menu opens.
            choose(&stage, 9).await?;
            let new = format!("From the {}", kind.id());
            name(&stage, &new).await?;
            let new = made(&stage, &new, folders::HARBOR_DRONE).await?;
            let moved = || places(&stage, tasks::PILOT_REVIEW) == [new];
            stage.until("the task is there", moved).await?;
            stage.until("the view has it again", || stage.has_focus_in(kind.id())).await?;
            stage.key("ctrl+z").await?;
            let back = || places(&stage, tasks::PILOT_REVIEW) == [folders::HARBOR_DRONE];
            stage.until("the task is back", back).await?;
        }
        Ok(())
    });
}

#[test]
fn cap_folders__collect_in_my_work_asks_for_the_place() {
    let test = "folders::cap_folders__collect_in_my_work_asks_for_the_place";
    in_project(test, async |stage| {
        stage.go(ViewKind::MyWork, folders::PERSONAL).await?;
        let mine = stage.window.context().data.tasks();
        let task = mine.tasks.iter().find(|task| !task.folders.is_empty()).ok_or("no task")?.id;
        let before = places(&stage, task);
        stage.window.context().selection.select_only(task);
        stage.key("ctrl+k").await?;
        stage.type_text("convert to folder").await?;
        stage.key("Return").await?;
        see(&stage, "Choose a space or folder").await?;
        stage.type_text("Today").await?;
        stage.key("Return").await?;
        stage.type_text("errands").await?;
        stage.key("Return").await?;
        see(&stage, "Personal / Errands").await?;
        stage.key("Return").await?;
        let new = made(&stage, "Today", folders::ERRANDS).await?;
        // Somebody else's place for the same work stays.
        let mut wanted: Vec<_> =
            before.into_iter().filter(|id| *id != folders::ERRANDS).chain([new]).collect();
        wanted.sort_unstable();
        stage.until("it is there too", || places(&stage, task) == wanted).await
    });
}

#[test]
fn cap_folders__rename_in_the_sidebar_shows_everywhere() {
    let test = "folders::cap_folders__rename_in_the_sidebar_shows_everywhere";
    in_project(test, async |stage| {
        focus_row(&stage, "Harbor Drone").await?;
        stage.key("F2").await?;
        // The old name is selected, so that typing replaces it.
        name(&stage, "Harbor Glider").await?;
        let renamed = || title(&stage, folders::HARBOR_DRONE).as_deref() == Some("Harbor Glider");
        stage.until("it has the new name", renamed).await?;
        stage.until("the sidebar has it", || says(&stage, "sidebar-list", "Harbor Glider")).await?;
        stage.until("the row has the focus again", || stage.has_focus_in("sidebar-list")).await?;
        let window = stage.window.window();
        let in_title = || window.title().is_some_and(|title| title.contains("Harbor Glider"));
        stage.until("the window has it", in_title).await?;
        check(!says(&stage, "sidebar-list", "Harbor Drone"), "the old name is still there")?;

        stage.key("ctrl+z").await?;
        let old = || title(&stage, folders::HARBOR_DRONE).as_deref() == Some("Harbor Drone");
        stage.until("it has the old name", old).await
    });
}

#[test]
fn cap_folders__rename_is_not_for_spaces() {
    let test = "folders::cap_folders__rename_is_not_for_spaces";
    in_project(test, async |stage| {
        focus_row(&stage, "Personal").await?;
        for key in ["F2", "Delete"] {
            stage.key(key).await?;
            check(
                stage.named("folder-name").is_none(),
                &format!("{key} opened a dialog for a space"),
            )?;
        }
        same(&title(&stage, folders::PERSONAL).as_deref(), &Some("Personal"))?;
        stage.go(ViewKind::Table, folders::PERSONAL).await?;
        for action in ["win.rename-folder", "win.delete-folder"] {
            act(&stage, action)?;
            stage.settle().await;
        }
        check(stage.named("folder-name").is_none(), "a space can be renamed")?;
        same(&title(&stage, folders::PERSONAL).as_deref(), &Some("Personal"))?;
        // It is still for the text in a cell of the table.
        stage.go(ViewKind::Table, folders::HARBOR_DRONE).await?;
        stage.window.context().selection.select_only(tasks::PILOT_REVIEW);
        stage.until("the table has the focus", || stage.has_focus_in("table")).await?;
        stage.key("F2").await?;
        check(stage.named("folder-name").is_none(), "F2 in the table is about the folder")?;
        Ok(())
    });
}

#[test]
fn cap_folders__empty_only_a_folder_with_content_stays() {
    let test = "folders::cap_folders__empty_only_a_folder_with_content_stays";
    in_project(test, async |stage| {
        focus_row(&stage, "Programs").await?;
        stage.key("Delete").await?;
        see(&stage, "“Programs” still has 2 folders in it. Move or delete them first.").await?;
        check(title(&stage, folders::PROGRAMS).is_some(), "the folder is gone")?;
        same(&stage.window.context().edits.can_undo(), &None)?;
        Ok(())
    });
}

#[test]
fn cap_folders__empty_only_an_empty_folder_goes_and_comes_back() {
    let test = "folders::cap_folders__empty_only_an_empty_folder_goes_and_comes_back";
    in_project(test, async |stage| {
        let empty = title(&stage, folders::EMPTY).ok_or("no empty folder")?;
        let catalog = stage.window.context().data.catalog();
        let above = catalog.folders.get(&folders::EMPTY).and_then(|it| it.parents.first().copied());
        let above = above.ok_or("it is nowhere")?;
        stage.go(ViewKind::Table, folders::EMPTY).await?;
        act(&stage, "win.delete-folder")?;
        // No question and no error: the folder above opens.
        is_open(&stage, above).await?;
        same(&title(&stage, folders::EMPTY), &None)?;
        see(&stage, &format!("Moved “{empty}” to the recycle bin")).await?;
        stage.key("ctrl+z").await?;
        let back = || title(&stage, folders::EMPTY).as_ref() == Some(&empty);
        stage.until("it is back", back).await
    });
}

#[test]
fn cap_folders__empty_only_undo_keeps_a_new_folder_with_content() {
    let test = "folders::cap_folders__empty_only_undo_keeps_a_new_folder_with_content";
    in_project(test, async |stage| {
        stage.key("ctrl+alt+n").await?;
        name(&stage, "Sea trials").await?;
        let new = made(&stage, "Sea trials", folders::HARBOR_DRONE).await?;
        stage.demo.send_now();
        stage.demo.colleague(people::THEO, &Edit::AddFolder(tasks::PILOT_REVIEW, new))?;
        is_open(&stage, new).await?;
        stage.key("ctrl+z").await?;
        let refusal = "Could not undo";
        let said = || {
            let mut said = None;
            visit(&stage.root(), &mut |widget| {
                let text = widget.downcast_ref::<gtk::Label>().map(|label| label.text());
                said = said.take().or(text.filter(|text| text.starts_with(refusal)));
            });
            said
        };
        stage.until("it says why not", || said().is_some()).await?;
        let said = said().ok_or("gone again")?;
        check(said.contains("still has 1 task in it"), &said)?;
        same(&title(&stage, new).as_deref(), &Some("Sea trials"))?;
        Ok(())
    });
}

/// What Wrike said no to, or could not do, is in the list with what the user wanted.
#[test]
fn cap_folders__create_and_rename_that_failed_are_listed() {
    let test = "folders::cap_folders__create_and_rename_that_failed_are_listed";
    in_project(test, async |stage| {
        stage.demo.refuse_when(|edit| {
            let is_folder = matches!(edit, Edit::CreateFolder(_) | Edit::RenameFolder(..));
            is_folder.then(|| "You can only look at this space.".to_owned())
        });
        stage.key("ctrl+alt+n").await?;
        name(&stage, "Sea trials").await?;
        let new = made(&stage, "Sea trials", folders::HARBOR_DRONE).await?;
        is_open(&stage, new).await?;
        focus_row(&stage, "Estuary Mapper").await?;
        stage.key("F2").await?;
        name(&stage, "Estuary Atlas").await?;
        stage.demo.send_now();
        stage.window.go(app::Page::Pending);
        for text in [
            "Wrike did not create this folder",
            "You wrote: Sea trials",
            "Wrike did not rename this folder",
            "You wrote: Estuary Atlas",
            "You can only look at this space.",
        ] {
            see(&stage, text).await?;
        }
        Ok(())
    });
}

/// The edit cannot be done anymore, and the card says to which folder it belonged.
#[test]
fn cap_folders__rename_of_a_folder_that_is_gone_is_listed() {
    let test = "folders::cap_folders__rename_of_a_folder_that_is_gone_is_listed";
    in_project(test, async |stage| {
        let old = NewFolder { title: "Old".to_owned(), parent: folders::PERSONAL };
        stage.demo.colleague(people::THEO, &Edit::CreateFolder(old))?;
        let old = made(&stage, "Old", folders::PERSONAL).await?;
        stage.go(ViewKind::Table, old).await?;
        // So that both changes meet in Wrike.
        stage.demo.set_phase(SyncPhase::Offline);
        act(&stage, "win.rename-folder")?;
        name(&stage, "New").await?;
        stage.demo.colleague(people::THEO, &Edit::DeleteFolder(old))?;
        stage.demo.set_phase(SyncPhase::Idle);
        stage.demo.send_now();
        // Its page is gone, and the space is what is left of the way there.
        is_open(&stage, folders::PERSONAL).await?;
        stage.window.go(app::Page::Pending);
        see(&stage, "“Old”, which you renamed, was deleted in Wrike.").await?;
        see(&stage, "You wrote: New").await
    });
}

/// The answer of the backend is no, and the dialog keeps what was typed.
#[test]
fn cap_folders__rename_that_was_not_stored_keeps_the_name() {
    let test = "folders::cap_folders__rename_that_was_not_stored_keeps_the_name";
    in_project(test, async |stage| {
        let old = NewFolder { title: "Old".to_owned(), parent: folders::PERSONAL };
        stage.demo.colleague(people::THEO, &Edit::CreateFolder(old))?;
        let old = made(&stage, "Old", folders::PERSONAL).await?;
        stage.go(ViewKind::Table, old).await?;
        act(&stage, "win.rename-folder")?;
        stage.until("the name can be typed", || stage.has_focus_in("folder-name")).await?;
        stage.type_text("Boat shed").await?;
        stage.demo.colleague(people::THEO, &Edit::DeleteFolder(old))?;
        stage.until("it is gone", || find(&stage, "Old").is_none()).await?;
        stage.key("Return").await?;
        see(&stage, "That was not saved. What you typed is still here.").await?;
        same(&typed_name(&stage)?.as_str(), &"Boat shed")
    });
}
