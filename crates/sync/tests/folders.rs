//! New, renamed and deleted folders: each change reaches Wrike once, and nothing in a folder is
//! ever lost with it.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]
#![allow(non_snake_case, clippy::allow_attributes, reason = "the names of capability tests")]

mod common;

use std::time::Duration;

use api::request::TaskScope;
use api::wire::{self, ItemScope};
use api::{Id, Reply, Request};
use common::{Run, changes_folder, count, new_task_in};
use jiff::{SignedDuration, Timestamp};
use model::{Edit, FolderId, NewFolder, Problem, Receipt, Resolution, TaskId};
use sim::{Access, Entity, Fault, SmallWorld, What};
use sync::Input;

fn at_rest() -> (Run, SmallWorld) {
    let (mut run, ids) = Run::small();
    run.pass(150);
    run.sent.clear();
    (run, ids)
}

fn go_online(run: &mut Run) {
    run.offline = false;
    run.step(Input::Network(true));
}

fn lid(run: &Run, remote: &Id) -> FolderId {
    run.view().folder_by_remote(remote).unwrap().unwrap()
}

fn new_folder(parent: FolderId, title: &str) -> Edit {
    Edit::CreateFolder(NewFolder { title: title.into(), parent })
}

/// Makes a folder and returns it.
fn make(run: &mut Run, parent: FolderId, title: &str) -> (FolderId, Receipt) {
    let receipt = run.submit(new_folder(parent, title));
    (receipt.folders[0], receipt)
}

fn folders_with(run: &Run, title: &str) -> Vec<wire::Folder> {
    let mut folders = run.sim.world().folders();
    folders.retain(|folder| folder.title.as_deref() == Some(title));
    folders
}

fn there(run: &Run, id: &Id) -> wire::Folder {
    run.sim.world().folders().into_iter().find(|folder| folder.id == *id).unwrap()
}

fn is_live(folder: &wire::Folder) -> bool {
    folder.scope == Some(ItemScope::WsFolder)
}

fn is_new_folder(request: &Request) -> bool {
    matches!(request, Request::CreateFolder { .. })
}

fn is_deletion(request: &Request) -> bool {
    matches!(request, Request::DeleteFolder { .. })
}

fn tasks_with(run: &Run, title: &str) -> Vec<wire::Task> {
    let mut tasks = run.sim.world().tasks();
    tasks.retain(|task| task.title.as_deref() == Some(title));
    tasks
}

fn title_here(run: &Run, folder: FolderId) -> Option<String> {
    let catalog = run.view().catalog().unwrap();
    catalog.folders.get(&folder).map(|folder| folder.title.clone())
}

/// The text of the only question to the user.
fn refusal(run: &Run) -> String {
    let [item] = run.attention().try_into().unwrap();
    let Problem::Rejected { message } = item.problem else { panic!("{:?}", item.problem) };
    message
}

/// No task was in the recycle bin at any time.
fn check_no_task_deleted(run: &Run) {
    let gone = [What::Deleted, What::Erased];
    let mut effects = run.sim.log().effects().iter();
    let lost = effects.find(|e| e.entity == Entity::Task && gone.contains(&e.what));
    assert!(lost.is_none(), "{lost:?}");
}

fn done(run: &mut Run) {
    assert_eq!(run.attention(), []);
    assert_eq!(run.pending(), 0);
    run.settle();
    run.check();
    run.check_budget();
}

#[test]
fn cap_folders__offline_a_folder_in_a_folder_with_a_task_arrives_in_the_right_place() {
    let (mut run, ids) = at_rest();
    run.offline = true;
    let boatyard = lid(&run, &ids.boatyard);
    let (outer, _) = make(&mut run, boatyard, "Rigging");
    let (inner, _) = make(&mut run, outer, "Sails");
    run.submit(new_task_in(inner, "Sew the jib"));
    run.pass(600);
    run.crash();
    assert_eq!(title_here(&run, inner).as_deref(), Some("Sails"), "it shows without a network");
    go_online(&mut run);
    run.pass(60);

    let [rigging] = folders_with(&run, "Rigging").try_into().unwrap();
    let [sails] = folders_with(&run, "Sails").try_into().unwrap();
    let [jib] = tasks_with(&run, "Sew the jib").try_into().unwrap();
    assert_eq!(rigging.parent_ids, Some(vec![ids.boatyard.clone()]));
    assert_eq!(sails.parent_ids, Some(vec![rigging.id.clone()]));
    assert_eq!(jib.parent_ids, Some(vec![sails.id.clone()]));
    assert_eq!(lid(&run, &sails.id), inner, "it is still the same one here");
    done(&mut run);
}

#[test]
fn cap_folders__once_whatever_became_of_the_create() {
    let late = Fault::AppliedLate(Duration::from_secs(18));
    let error = Fault::ServerError { code: 500, applied: true };
    let page = Fault::HtmlPage { code: 502, applied: false };
    for fault in [Fault::AnswerLost, Fault::RequestLost, late, error, page] {
        for (list_delay, tells_marks) in [(0, true), (10, true), (0, false), (10, false)] {
            let (mut run, ids) = at_rest();
            run.sim.quirks().list_delay = Duration::from_secs(list_delay);
            run.sim.quirks().folder_lists_tell_metadata = tells_marks;
            run.sim.faults().next_write(fault);
            let parent = lid(&run, &ids.boatyard);
            let (folder, _) = make(&mut run, parent, "Rigging");
            run.submit(new_task_in(folder, "Sew the jib"));
            run.pass(240);
            let what = format!("{fault:?}, {list_delay} s, {tells_marks}");
            let was_applied = !matches!(fault, Fault::RequestLost | Fault::HtmlPage { .. });
            assert_eq!(count(&run, is_new_folder), if was_applied { 1 } else { 2 }, "{what}");
            let [there] = folders_with(&run, "Rigging").try_into().unwrap();
            let [jib] = tasks_with(&run, "Sew the jib").try_into().unwrap();
            assert_eq!(jib.parent_ids, Some(vec![there.id]), "{what}");
            done(&mut run);
        }
    }
}

#[test]
fn cap_folders__once_also_after_a_crash() {
    let (mut run, ids) = at_rest();
    let parent = lid(&run, &ids.boatyard);
    make(&mut run, parent, "Rigging");
    run.pass_until(5, |run| count(run, is_new_folder) == 1);
    run.crash();
    run.pass(180);
    assert_eq!(count(&run, is_new_folder), 1);
    assert_eq!(folders_with(&run, "Rigging").len(), 1);
    done(&mut run);
}

/// The list is read in small pages, and there can be another folder with the same name.
#[test]
fn cap_folders__once_next_to_one_of_the_same_name() {
    for tells_marks in [true, false] {
        let (sim, ids) = sim::Sim::small();
        let mut options = sync::Options::new(1);
        options.page_size = 2;
        let mut run = Run::new(sim, options);
        run.pass(300);
        run.sent.clear();
        run.sim.quirks().folder_lists_tell_metadata = tells_marks;
        let parent = lid(&run, &ids.boatyard);
        run.sim.faults().next_write(Fault::RequestLost);
        make(&mut run, parent, "Rigging");
        run.sim.outside().create_folder(&ids.boatyard, "Rigging").unwrap();
        run.pass(400);
        assert_eq!(folders_with(&run, "Rigging").len(), 2, "one of the user, one of a colleague");
        assert_eq!(count(&run, is_new_folder), 2);
        done(&mut run);
    }
}

/// Somebody renames and moves the new folder before we look for it.
#[test]
fn cap_folders__once_although_it_was_renamed_and_moved_meanwhile() {
    for tells_marks in [true, false] {
        let (mut run, ids) = at_rest();
        run.sim.quirks().folder_lists_tell_metadata = tells_marks;
        run.sim.faults().next_write(Fault::AnswerLost);
        let parent = lid(&run, &ids.boatyard);
        let (folder, _) = make(&mut run, parent, "Rigging");
        let made = run.sim.log().created(Entity::Folder)[0].clone();
        run.sim.outside().rename_folder(&made, "Ropes").unwrap();
        run.sim.outside().move_folder(&made, &ids.garden).unwrap();
        run.pass(240);
        assert_eq!(count(&run, is_new_folder), 1);
        assert_eq!(title_here(&run, folder).as_deref(), Some("Ropes"));
        done(&mut run);
    }
}

/// Wrike has no commas in the names of folders, and the time of the edit is wrong.
#[test]
fn cap_folders__once_although_name_and_time_are_different() {
    for (title, theirs) in [("Rigging, new", None), ("Rigging", Some("Ropes"))] {
        let (mut run, ids) = at_rest();
        run.sim.quirks().folder_lists_tell_metadata = false;
        run.offline = true;
        run.set_clock(SignedDuration::from_mins(20));
        let parent = lid(&run, &ids.boatyard);
        make(&mut run, parent, title);
        run.set_clock(SignedDuration::ZERO);
        run.sim.faults().next_write(Fault::AnswerLost);
        go_online(&mut run);
        run.pass_until(120, |run| !run.sim.log().created(Entity::Folder).is_empty());
        let made = run.sim.log().created(Entity::Folder)[0].clone();
        if let Some(theirs) = theirs {
            run.sim.outside().rename_folder(&made, theirs).unwrap();
        }
        run.pass(400);
        assert_eq!(run.sim.log().created(Entity::Folder).len(), 1, "{title}");
        done(&mut run);
    }
}

/// If Wrike never tells the marks, nobody can know, so the user is asked.
#[test]
fn a_new_folder_that_cannot_be_recognized_is_not_sent_again_unasked() {
    for (fault, how, wanted) in
        [(Fault::AnswerLost, Resolution::Discard, 1), (Fault::RequestLost, Resolution::UseMine, 1)]
    {
        let (mut run, ids) = at_rest();
        run.rewrite = Some(Box::new(|_, reply| match reply {
            Reply::Folders(mut page) => {
                page.items.iter_mut().for_each(|folder| folder.metadata = None);
                Reply::Folders(page)
            }
            reply => reply,
        }));
        if fault == Fault::RequestLost {
            // This one looks as if it were ours.
            run.sim.outside().create_folder(&ids.garden, "Sheets").unwrap();
        }
        run.sim.faults().next_write(fault);
        let parent = lid(&run, &ids.garden);
        make(&mut run, parent, "Rigging");
        run.pass(600);
        assert_eq!(count(&run, is_new_folder), 1, "never by itself");
        assert!(refusal(&run).contains("may have arrived"), "{}", refusal(&run));
        let [item] = run.attention().try_into().unwrap();
        assert!(run.resolve(item.id, how));
        run.pass(300);
        assert_eq!(folders_with(&run, "Rigging").len(), wanted, "{fault:?}");
        assert_eq!(run.attention(), []);
        assert_eq!(run.pending(), 0);
    }
}

#[test]
fn cap_folders__rename_arrives_and_asks_if_a_colleague_was_faster() {
    let (mut run, ids) = at_rest();
    let dinghy = lid(&run, &ids.dinghy);
    run.submit(Edit::RenameFolder(dinghy, "Skiff".into()));
    run.pass(30);
    assert_eq!(there(&run, &ids.dinghy).title.as_deref(), Some("Skiff"));
    assert_eq!(run.attention(), []);

    run.offline = true;
    run.submit(Edit::RenameFolder(dinghy, "Rowboat".into()));
    run.sim.outside().rename_folder(&ids.dinghy, "Tender").unwrap();
    go_online(&mut run);
    run.pass(30);
    assert_eq!(there(&run, &ids.dinghy).title.as_deref(), Some("Tender"), "not without asking");
    let [item] = run.attention().try_into().unwrap();
    let Problem::Conflict { mine, theirs } = &item.problem else { panic!("{:?}", item.problem) };
    assert_eq!((mine.as_str(), theirs.as_str()), ("Rowboat", "Tender"));
    run.resolve(item.id, Resolution::UseMine);
    run.pass(30);
    assert_eq!(there(&run, &ids.dinghy).title.as_deref(), Some("Rowboat"));
    done(&mut run);
}

#[test]
fn cap_folders__rename_with_a_lost_answer_arrives_once() {
    for fault in [Fault::AnswerLost, Fault::RequestLost] {
        let (mut run, ids) = at_rest();
        let dinghy = lid(&run, &ids.dinghy);
        run.sim.faults().next_write(fault);
        run.submit(Edit::RenameFolder(dinghy, "Skiff".into()));
        run.pass(120);
        assert_eq!(there(&run, &ids.dinghy).title.as_deref(), Some("Skiff"));
        let sent = count(&run, |request| matches!(request, Request::UpdateFolder { .. }));
        assert_eq!(sent, if fault == Fault::AnswerLost { 1 } else { 2 });
        done(&mut run);
    }
}

#[test]
fn cap_folders__rename_of_a_folder_that_has_not_left_goes_with_it() {
    let (mut run, ids) = at_rest();
    run.offline = true;
    let parent = lid(&run, &ids.boatyard);
    let (folder, _) = make(&mut run, parent, "Rigging");
    run.submit(Edit::RenameFolder(folder, "Sails".into()));
    run.pass(5);
    run.sent.clear();
    go_online(&mut run);
    run.pass(30);
    assert_eq!(count(&run, changes_folder), 1);
    assert_eq!(folders_with(&run, "Sails").len(), 1);
    done(&mut run);
}

/// A list that was made before the change arrived must not take it away again.
#[test]
fn a_late_list_takes_nothing_away() {
    let (mut run, ids) = at_rest();
    let (boatyard, dinghy) = (lid(&run, &ids.boatyard), lid(&run, &ids.dinghy));
    run.sim.faults().next_write(Fault::HiddenFromLists(Duration::from_secs(60)));
    let (folder, _) = make(&mut run, boatyard, "Rigging");
    run.pass(5);
    run.sim.faults().next_write(Fault::HiddenFromLists(Duration::from_secs(60)));
    run.submit(Edit::RenameFolder(dinghy, "Skiff".into()));
    for _ in 0..90 {
        run.step(Input::SyncNow);
        run.pass(1);
        assert_eq!(title_here(&run, folder).as_deref(), Some("Rigging"));
        assert_eq!(title_here(&run, dinghy).as_deref(), Some("Skiff"));
        let catalog = run.view().catalog().unwrap();
        assert!(catalog.folders[&boatyard].children.contains(&folder));
    }
    // Without a look at the number of requests, because the user asked for so many.
    run.settle();
    run.check();
}

/// The walk through all folders takes several requests, and one of them left before the change.
#[test]
fn a_list_that_began_before_the_change_takes_nothing_away() {
    for wait in 0..8 {
        let (sim, ids) = sim::Sim::small();
        let mut options = sync::Options::new(1);
        options.page_size = 1;
        let mut run = Run::new(sim, options);
        run.pass(600);
        let (boatyard, dinghy) = (lid(&run, &ids.boatyard), lid(&run, &ids.dinghy));
        run.sim.quirks().list_delay = Duration::from_secs(3);
        run.step(Input::SyncNow);
        run.pass(wait);
        let (folder, _) = make(&mut run, boatyard, "Rigging");
        run.submit(Edit::RenameFolder(dinghy, "Skiff".into()));
        for _ in 0..60 {
            run.pass(1);
            assert_eq!(title_here(&run, folder).as_deref(), Some("Rigging"), "after {wait} s");
            assert_eq!(title_here(&run, dinghy).as_deref(), Some("Skiff"), "after {wait} s");
        }
        done(&mut run);
    }
}

#[test]
fn cap_folders__empty_only_an_empty_folder_is_deleted() {
    for fault in [None, Some(Fault::AnswerLost), Some(Fault::RequestLost)] {
        let (mut run, ids) = at_rest();
        let empty = run.sim.outside().create_folder(&ids.boatyard, "Rigging").unwrap();
        run.step(Input::SyncNow);
        run.pass(150);
        run.sent.clear();
        let folder = lid(&run, &empty);
        if let Some(fault) = fault {
            run.sim.faults().next_write(fault);
        }
        run.submit(Edit::DeleteFolder(folder));
        assert_eq!(title_here(&run, folder), None);
        run.pass(120);
        assert!(!is_live(&there(&run, &empty)));
        let sent = if fault == Some(Fault::RequestLost) { 2 } else { 1 };
        assert_eq!(count(&run, is_deletion), sent, "{fault:?}");
        done(&mut run);
    }
}

/// What a colleague has put into the folder is not known here when the user deletes it.
#[test]
fn cap_folders__empty_only_what_a_colleague_put_into_it_stays() {
    #[derive(Debug)]
    enum Content {
        Task,
        Folder,
        /// A folder with a task in it.
        Full,
        /// A folder that this user cannot see.
        Hidden,
        /// A task in a folder that this user cannot see.
        Both,
    }
    for content in [Content::Task, Content::Folder, Content::Full, Content::Hidden, Content::Both] {
        let (mut run, ids) = at_rest();
        let target = run.sim.outside().create_folder(&ids.boatyard, "Rigging").unwrap();
        run.step(Input::SyncNow);
        run.pass(150);
        let folder = lid(&run, &target);
        run.offline = true;
        run.submit(Edit::DeleteFolder(folder));
        let mut other = run.sim.outside();
        let wanted = match content {
            Content::Task => {
                other.create_task(&target, "Sew the jib").unwrap();
                "“Rigging” still has 1 task in it. Move or delete it first."
            }
            Content::Folder => {
                other.create_folder(&target, "Sails").unwrap();
                "“Rigging” still has 1 folder in it. Move or delete it first."
            }
            Content::Full => {
                let inner = other.create_folder(&target, "Sails").unwrap();
                other.create_task(&inner, "Sew the jib").unwrap();
                "“Rigging” still has 1 folder in it. Move or delete it first."
            }
            Content::Hidden => {
                let hidden = other.create_folder(&target, "Sails").unwrap();
                other.set_access(&hidden, Some(Access::None)).unwrap();
                "“Rigging” still has 1 folder in it. Move or delete it first."
            }
            Content::Both => {
                let hidden = other.create_folder(&target, "Sails").unwrap();
                other.create_task(&hidden, "Sew the jib").unwrap();
                other.set_access(&hidden, Some(Access::None)).unwrap();
                other.create_task(&target, "Sew the main").unwrap();
                "“Rigging” still has 1 folder and 1 task in it. Move or delete them first."
            }
        };
        run.pass(5);
        run.sent.clear();
        go_online(&mut run);
        run.pass(60);
        assert_eq!(count(&run, is_deletion), 0, "{content:?}");
        assert_eq!(refusal(&run), wanted);
        assert!(is_live(&there(&run, &target)));
        assert_eq!(title_here(&run, folder).as_deref(), Some("Rigging"), "it is back");
        check_no_task_deleted(&run);
        let [item] = run.attention().try_into().unwrap();
        run.resolve(item.id, Resolution::Discard);
        for hidden in folders_with(&run, "Sails") {
            run.sim.outside().set_access(&hidden.id, Some(Access::Full)).unwrap();
        }
        done(&mut run);
    }
}

/// The user empties a folder and deletes it at once. Lists still show what was in it.
#[test]
fn cap_folders__empty_only_after_the_user_has_emptied_it() {
    for list_delay in [0, 20] {
        let (mut run, ids) = at_rest();
        let target = run.sim.outside().create_folder(&ids.boatyard, "Rigging").unwrap();
        let child = run.sim.outside().create_folder(&target, "Sails").unwrap();
        let moved = run.sim.outside().create_task(&target, "Sew the jib").unwrap();
        let deleted = run.sim.outside().create_task(&target, "Sew the main").unwrap();
        run.step(Input::SyncNow);
        run.pass(200);
        run.sim.quirks().list_delay = Duration::from_secs(list_delay);
        run.sent.clear();
        let (folder, garden) = (lid(&run, &target), lid(&run, &ids.garden));
        let task = run.id(&moved);
        run.try_submit_all(vec![Edit::AddFolder(task, garden), Edit::RemoveFolder(task, folder)])
            .unwrap();
        run.submit(Edit::DeleteTask(run.id(&deleted)));
        run.submit(Edit::DeleteFolder(lid(&run, &child)));
        run.submit(Edit::DeleteFolder(folder));
        run.pass(90);
        assert_eq!(run.attention(), [], "{list_delay}");
        assert!(!is_live(&there(&run, &target)), "{list_delay}");
        assert!(!is_live(&there(&run, &child)));
        let there = run.sim.world().task(&moved).unwrap();
        assert_eq!(there.scope, Some(ItemScope::WsTask));
        assert_eq!(there.parent_ids, Some(vec![ids.garden.clone()]));
        done(&mut run);
    }
}

/// Both questions are asked right before the deletion, also if it had to wait after them.
#[test]
fn cap_folders__empty_only_as_wrike_said_a_moment_ago() {
    let (mut run, ids) = at_rest();
    let target = run.sim.outside().create_folder(&ids.boatyard, "Rigging").unwrap();
    run.step(Input::SyncNow);
    run.pass(200);
    run.sent.clear();
    let folder = lid(&run, &target);
    // Another change of a folder is on its way for a long time.
    run.sim.faults().next_write(Fault::Slow(Duration::from_secs(25)));
    run.submit(Edit::RenameFolder(lid(&run, &ids.dinghy), "Skiff".into()));
    run.submit(Edit::DeleteFolder(folder));
    run.pass(60);
    let deletion = run.sent.iter().find(|sent| is_deletion(&sent.request)).unwrap();
    let left = deletion.at;
    let last = |is_it: &dyn Fn(&Request) -> bool| {
        let looks = run.sent.iter().filter(|sent| sent.at <= left && is_it(&sent.request));
        left.duration_since(looks.map(|sent| sent.at).max().unwrap()).as_secs()
    };
    let is_target = |id: &Id| *id == target;
    let folders = last(
        &|request| matches!(request, Request::GetFolders { ids, .. } if ids.iter().any(is_target)),
    );
    let tasks = last(&|request| {
        matches!(request, Request::ListTasks { scope: TaskScope::Folder { id, .. }, .. }
            if is_target(id))
    });
    assert!(folders <= 6 && tasks <= 6, "{folders} and {tasks} seconds");
    done(&mut run);
}

/// Moves tasks into a new folder, as Move to New Folder does.
fn collect(run: &mut Run, tasks: &[TaskId], from: FolderId, parent: FolderId) -> FolderId {
    let mut edits = vec![new_folder(parent, "Spring")];
    for task in tasks {
        edits.push(Edit::RemoveFolder(*task, from));
        edits.push(Edit::AddFolder(*task, FolderId::in_batch(0)));
    }
    run.try_submit_all(edits).unwrap().folders[0]
}

/// However long it takes, no task is ever in no folder.
#[test]
fn cap_folders__collect_tasks_are_never_without_a_folder() {
    for fault in [None, Some(Fault::AnswerLost), Some(Fault::RequestLost)] {
        let (mut run, ids) = at_rest();
        let tasks = [run.id(&ids.sand), run.id(&ids.paint), run.id(&ids.launch)];
        let (from, parent) = (lid(&run, &ids.dinghy), lid(&run, &ids.boatyard));
        if let Some(fault) = fault {
            run.sim.faults().next_write(fault);
        }
        let folder = collect(&mut run, &tasks, from, parent);
        run.pass(200);
        let spring = run.view().remote_folder(folder).unwrap().unwrap();
        for id in [&ids.sand, &ids.paint, &ids.launch] {
            let task = run.sim.world().task(id).unwrap();
            assert_eq!(task.parent_ids, Some(vec![spring.clone()]), "{fault:?}");
        }
        check_no_task_deleted(&run);
        done(&mut run);
    }
}

/// Wrike does not let the user make the folder. The tasks stay where they are, and giving up the
/// folder leaves nothing behind.
#[test]
fn a_refused_folder_takes_nothing_with_it() {
    let (mut run, ids) = at_rest();
    let sand = run.id(&ids.sand);
    let (from, parent) = (lid(&run, &ids.dinghy), lid(&run, &ids.garden));
    run.offline = true;
    let folder = collect(&mut run, &[sand], from, parent);
    run.sim.outside().set_access(&ids.garden, Some(Access::Read)).unwrap();
    go_online(&mut run);
    run.pass(60);
    let [item] = run.attention().try_into().unwrap();
    assert!(matches!(item.edit, Edit::CreateFolder(_)), "{item:?}");
    assert!(refusal(&run).starts_with("Wrike refused this change"), "{}", refusal(&run));
    let task = run.sim.world().task(&ids.sand).unwrap();
    assert_eq!(task.parent_ids, Some(vec![ids.dinghy.clone()]), "it keeps its place");
    // Other edits of the task do not wait for the answer.
    run.submit(Edit::SetTitle(sand, "Sand it".into()));
    run.pass(30);
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.as_deref(), Some("Sand it"));

    assert!(run.resolve(item.id, Resolution::Discard));
    run.pass(30);
    assert_eq!(title_here(&run, folder), None);
    assert_eq!(run.task(&ids.sand).unwrap().folders, [from]);
    check_no_task_deleted(&run);
    done(&mut run);
}

/// What the user has made in a folder that Wrike refuses holds the folder, until it is somewhere
/// else. Then it arrives there.
#[test]
fn what_was_made_in_a_refused_folder_can_move_out_of_it() {
    let (mut run, ids) = at_rest();
    let (parent, dinghy) = (lid(&run, &ids.garden), lid(&run, &ids.dinghy));
    run.offline = true;
    let (folder, _) = make(&mut run, parent, "Rigging");
    let (inner, _) = make(&mut run, folder, "Sails");
    let task = run.try_submit(new_task_in(inner, "Sew the jib")).unwrap().created[0];
    run.sim.outside().set_access(&ids.garden, Some(Access::Read)).unwrap();
    go_online(&mut run);
    run.pass(60);
    let [item] = run.attention().try_into().unwrap();
    assert!(!run.resolve(item.id, Resolution::Discard), "there is something in it");
    assert_eq!(title_here(&run, folder).as_deref(), Some("Rigging"));

    run.try_submit_all(vec![Edit::AddFolder(task, dinghy), Edit::RemoveFolder(task, inner)])
        .unwrap();
    run.submit(Edit::DeleteFolder(inner));
    assert!(run.resolve(item.id, Resolution::Discard));
    run.pass(60);
    assert_eq!((title_here(&run, folder), title_here(&run, inner)), (None, None));
    let [made] = tasks_with(&run, "Sew the jib").try_into().unwrap();
    assert_eq!(made.parent_ids, Some(vec![ids.dinghy.clone()]));
    done(&mut run);
}

/// Wrike does not find a folder for a moment after it was made. That does not mean that it is
/// deleted, whatever the clock of the computer shows.
#[test]
fn a_new_folder_that_wrike_does_not_find_yet_is_deleted_after_all() {
    for minutes in [0, 90, -90] {
        let (mut run, ids) = at_rest();
        run.sim.quirks().read_delay = Duration::from_secs(20);
        let boatyard = lid(&run, &ids.boatyard);
        let (folder, _) = make(&mut run, boatyard, "Rigging");
        run.pass(2);
        let [made] = folders_with(&run, "Rigging").try_into().unwrap();
        run.set_clock_unnoticed(jiff::SignedDuration::from_mins(minutes));
        run.submit(Edit::DeleteFolder(folder));
        run.pass(180);
        assert!(!is_live(&there(&run, &made.id)), "{minutes}");
        assert_eq!(count(&run, is_deletion), 1);
        done(&mut run);
    }
}

/// Two questions are asked before a folder is deleted. While Wrike cannot answer one of them, the
/// other one is not repeated all the time.
#[test]
fn a_deletion_waits_quietly_while_wrike_cannot_tell_what_is_in_the_folder() {
    let is_about_folder = |request: &Request| matches!(request, Request::GetFolders { .. });
    let is_about_tasks = |request: &Request| {
        matches!(request, Request::ListTasks { scope: TaskScope::Folder { .. }, query }
            if query.updated_date.is_none())
    };
    for fails_first in [true, false] {
        let (mut run, ids) = at_rest();
        let empty = run.sim.outside().create_folder(&ids.boatyard, "Rigging").unwrap();
        run.step(Input::SyncNow);
        run.pass(150);
        run.sent.clear();
        run.disturb = Some(Box::new(move |request| {
            let fails = if fails_first { is_about_folder } else { is_about_tasks };
            fails(request).then_some(Fault::ServerError { code: 500, applied: false })
        }));
        run.submit(Edit::DeleteFolder(lid(&run, &empty)));
        run.pass(240);
        let asked = count(&run, is_about_folder) + count(&run, is_about_tasks);
        assert!((4..=24).contains(&asked), "asked {asked} times, {fails_first}");
        assert!(is_live(&there(&run, &empty)));
        run.disturb = None;
        run.pass(400);
        assert!(!is_live(&there(&run, &empty)));
        assert_eq!(count(&run, is_deletion), 1);
        done(&mut run);
    }
}

/// The same if Wrike does answer, but always says no. Then the user has to know.
#[test]
fn a_deletion_does_not_wait_forever_if_wrike_never_tells_what_is_in_the_folder() {
    let (mut run, ids) = at_rest();
    let empty = run.sim.outside().create_folder(&ids.boatyard, "Rigging").unwrap();
    run.step(Input::SyncNow);
    run.pass(150);
    run.sent.clear();
    run.disturb = Some(Box::new(|request| {
        let is_about_tasks = matches!(request, Request::ListTasks { scope: TaskScope::Folder { .. }, query }
            if query.updated_date.is_none());
        is_about_tasks.then_some(Fault::ServerError { code: 403, applied: false })
    }));
    run.submit(Edit::DeleteFolder(lid(&run, &empty)));
    run.pass(300);
    let refused = refusal(&run);
    assert!(refused.contains("would not say which tasks are in this folder"), "{refused}");
    assert_eq!(count(&run, is_deletion), 0);
    let [item] = run.attention().try_into().unwrap();
    run.disturb = None;
    run.resolve(item.id, Resolution::UseMine);
    run.pass(60);
    assert!(!is_live(&there(&run, &empty)));
    done(&mut run);
}

/// Wrike says once that it does not know a folder that is there.
#[test]
fn one_wrong_answer_does_not_hide_a_folder() {
    for code in [403, 404] {
        let (mut run, ids) = at_rest();
        let dinghy = lid(&run, &ids.dinghy);
        let (id, is_first) = (ids.dinghy.clone(), std::cell::Cell::new(true));
        run.disturb = Some(Box::new(move |request| {
            let is_it = matches!(request, Request::GetFolders { ids, .. } if ids.contains(&id));
            (is_it && is_first.replace(false))
                .then_some(Fault::ServerError { code, applied: false })
        }));
        run.submit(Edit::RenameFolder(dinghy, "Skiff".into()));
        for _ in 0..60 {
            run.pass(1);
            assert_eq!(title_here(&run, dinghy).as_deref(), Some("Skiff"));
            assert_eq!(run.attention(), []);
        }
        assert_eq!(there(&run, &ids.dinghy).title.as_deref(), Some("Skiff"));
        done(&mut run);
    }
}

/// The user deletes an empty folder. Meanwhile a colleague gives it another purpose.
#[test]
fn cap_folders__empty_only_as_the_user_saw_it() {
    for how in [Resolution::UseMine, Resolution::Discard] {
        let (mut run, ids) = at_rest();
        let target = run.sim.outside().create_folder(&ids.boatyard, "Old stuff").unwrap();
        run.step(Input::SyncNow);
        run.pass(200);
        run.offline = true;
        let folder = lid(&run, &target);
        run.submit(Edit::DeleteFolder(folder));
        run.sim.outside().rename_folder(&target, "Contracts").unwrap();
        go_online(&mut run);
        run.pass(120);
        assert!(is_live(&there(&run, &target)));
        let [item] = run.attention().try_into().unwrap();
        let Problem::Conflict { theirs, .. } = &item.problem else { panic!("{item:?}") };
        assert!(theirs.contains("Contracts"), "{theirs}");
        run.resolve(item.id, how);
        run.pass(120);
        assert_eq!(is_live(&there(&run, &target)), how == Resolution::Discard);
        let here = (how == Resolution::Discard).then_some("Contracts");
        assert_eq!(title_here(&run, folder).as_deref(), here);
        done(&mut run);
    }
}

/// Wrike puts spaces in place of commas in the names of folders. That is no change by a colleague,
/// whatever becomes of the answers.
#[test]
fn a_comma_in_the_name_of_a_folder_raises_no_question() {
    for loses_answers in [false, true] {
        let (mut run, ids) = at_rest();
        let boatyard = lid(&run, &ids.boatyard);
        let left = std::cell::Cell::new(if loses_answers { 2 } else { 0 });
        run.disturb = Some(Box::new(move |request| {
            let is_lost = changes_folder(request) && left.get() > 0;
            is_lost.then(|| left.set(left.get() - 1))?;
            Some(Fault::AnswerLost)
        }));
        let (folder, _) = make(&mut run, boatyard, "Rigging, sails");
        run.pass(90);
        assert_eq!(title_here(&run, folder).as_deref(), Some("Rigging  sails"));
        run.submit(Edit::RenameFolder(folder, "Masts, booms".into()));
        run.submit(Edit::DeleteFolder(folder));
        run.pass(200);
        let [made] = folders_with(&run, "Masts  booms").try_into().unwrap();
        assert!(!is_live(&made));
        assert_eq!(count(&run, is_new_folder), 1);
        done(&mut run);
    }
}

/// Wrike brings a task back with its folder, also if the user had deleted it before the folder.
#[test]
fn a_task_that_comes_back_with_its_folder_is_shown_and_keeps_the_folder() {
    let (mut run, ids) = at_rest();
    let boatyard = lid(&run, &ids.boatyard);
    let (folder, _) = make(&mut run, boatyard, "Rigging");
    let task = run.submit(new_task_in(folder, "Sew the jib")).created[0];
    run.pass(60);
    run.submit(Edit::DeleteTask(task));
    let deletion = run.submit(Edit::DeleteFolder(folder));
    run.pass(60);
    run.undo(deletion.undo);
    run.pass(60);
    let shown = run.view().tasks(model::Scope::Folder(folder)).unwrap().tasks;
    assert_eq!(shown.iter().map(|task| task.id).collect::<Vec<_>>(), [task]);
    assert!(run.try_submit(Edit::DeleteFolder(folder)).is_err());
    done(&mut run);
}

/// What the user did to a folder before deleting it is no change by somebody else.
#[test]
fn a_folder_that_the_user_made_and_renamed_is_deleted_without_a_question() {
    for pause in [0, 1, 60] {
        let (mut run, ids) = at_rest();
        let boatyard = lid(&run, &ids.boatyard);
        let (folder, _) = make(&mut run, boatyard, " Rigging ");
        run.pass(pause);
        run.submit(Edit::RenameFolder(folder, "Sails".into()));
        run.pass(pause);
        run.submit(Edit::DeleteFolder(folder));
        run.pass(400);
        assert!(folders_with(&run, "Sails").iter().all(|folder| !is_live(folder)));
        assert!(folders_with(&run, "Rigging").iter().all(|folder| !is_live(folder)));
        done(&mut run);
    }
}

/// A colleague deletes the folder that something is to go into.
#[test]
fn what_goes_into_a_deleted_folder_waits_for_the_user() {
    for how in [Resolution::UseMine, Resolution::Discard] {
        let (mut run, ids) = at_rest();
        let target = run.sim.outside().create_folder(&ids.boatyard, "Rigging").unwrap();
        run.step(Input::SyncNow);
        run.pass(200);
        run.offline = true;
        let folder = lid(&run, &target);
        make(&mut run, folder, "Sails");
        run.submit(new_task_in(folder, "Sew the jib"));
        let (sand, dinghy) = (run.id(&ids.sand), lid(&run, &ids.dinghy));
        run.try_submit_all(vec![Edit::AddFolder(sand, folder), Edit::RemoveFolder(sand, dinghy)])
            .unwrap();
        run.sim.outside().delete_folder(&target).unwrap();
        go_online(&mut run);
        run.pass(120);
        let waiting = run.attention();
        assert_eq!(waiting.len(), 3, "{waiting:#?}");
        for item in &waiting {
            assert_eq!(item.problem, Problem::FolderGone { title: "Rigging".into() });
        }
        let task = run.sim.world().task(&ids.sand).unwrap();
        assert_eq!(task.parent_ids, Some(vec![ids.dinghy.clone()]), "it keeps its place");
        for item in waiting {
            let done = run.store().write(|tx| tx.resolve(item.id, how));
            assert!(done.is_ok(), "{how:?} {item:?} {done:?}");
        }
        run.step(Input::Tick);
        run.pass(120);
        assert_eq!(is_live(&there(&run, &target)), how == Resolution::UseMine);
        let made = folders_with(&run, "Sails").len() + tasks_with(&run, "Sew the jib").len();
        assert_eq!(made, if how == Resolution::UseMine { 2 } else { 0 });
        let home = if how == Resolution::UseMine { &target } else { &ids.dinghy };
        let task = run.sim.world().task(&ids.sand).unwrap();
        assert_eq!(task.parent_ids, Some(vec![home.clone()]));
        check_no_task_deleted(&run);
        done(&mut run);
    }
}

#[test]
fn renaming_a_deleted_folder_waits_for_the_user() {
    let (mut run, ids) = at_rest();
    let target = run.sim.outside().create_folder(&ids.boatyard, "Rigging").unwrap();
    run.step(Input::SyncNow);
    run.pass(200);
    run.offline = true;
    run.submit(Edit::RenameFolder(lid(&run, &target), "Sails".into()));
    run.sim.outside().delete_folder(&target).unwrap();
    go_online(&mut run);
    run.pass(60);
    let [item] = run.attention().try_into().unwrap();
    assert_eq!(item.problem, Problem::FolderGone { title: "Rigging".into() });
    run.resolve(item.id, Resolution::UseMine);
    run.pass(60);
    let back = there(&run, &target);
    assert!(is_live(&back));
    assert_eq!(back.title.as_deref(), Some("Sails"));
    done(&mut run);
}

#[test]
fn undo_takes_folders_back_before_and_after_they_were_sent() {
    for pause in [0, 60] {
        let (mut run, ids) = at_rest();
        run.offline = pause == 0;
        let (boatyard, dinghy) = (lid(&run, &ids.boatyard), lid(&run, &ids.dinghy));
        let (_, made) = make(&mut run, boatyard, "Rigging");
        let renamed = run.submit(Edit::RenameFolder(dinghy, "Skiff".into()));
        run.pass(pause);
        assert!(run.undo(renamed.undo));
        assert!(run.undo(made.undo));
        run.pass(60);
        go_online(&mut run);
        run.pass(60);
        assert_ne!(there(&run, &ids.dinghy).title.as_deref(), Some("Skiff"));
        let left = folders_with(&run, "Rigging");
        assert_eq!(left.len(), usize::from(pause > 0), "it is in the recycle bin or never left");
        assert!(left.iter().all(|folder| !is_live(folder)));
        done(&mut run);
    }
}

#[test]
fn undoing_a_deletion_brings_the_folder_back() {
    for pause in [0, 60] {
        let (mut run, ids) = at_rest();
        let target = run.sim.outside().create_folder(&ids.boatyard, "Rigging").unwrap();
        run.step(Input::SyncNow);
        run.pass(200);
        let folder = lid(&run, &target);
        let receipt = run.submit(Edit::DeleteFolder(folder));
        run.pass(pause);
        assert_eq!(is_live(&there(&run, &target)), pause == 0);
        assert!(run.undo(receipt.undo));
        assert_eq!(title_here(&run, folder).as_deref(), Some("Rigging"), "at once");
        run.pass(120);
        assert!(is_live(&there(&run, &target)));
        done(&mut run);
    }
}

/// The creation is taken back while a colleague has already used the folder.
#[test]
fn undoing_a_creation_does_not_take_what_a_colleague_put_into_the_folder() {
    let (mut run, ids) = at_rest();
    let parent = lid(&run, &ids.boatyard);
    let (folder, receipt) = make(&mut run, parent, "Rigging");
    run.pass(10);
    let made = run.view().remote_folder(folder).unwrap().unwrap();
    run.sim.outside().create_task(&made, "Sew the jib").unwrap();
    assert!(run.undo(receipt.undo), "nobody here knows of the task yet");
    run.pass(60);
    assert!(is_live(&there(&run, &made)));
    assert_eq!(refusal(&run), "“Rigging” still has 1 task in it. Move or delete it first.");
    assert_eq!(count(&run, is_deletion), 0);
    let [item] = run.attention().try_into().unwrap();
    run.resolve(item.id, Resolution::Discard);
    done(&mut run);
}

/// A folder is deleted by an undo before the task that is in it. That is the order of the edits, but
/// Wrike must get them the other way around.
#[test]
fn cap_folders__empty_only_in_the_order_that_empties_the_folder() {
    let (mut run, ids) = at_rest();
    let (boatyard, garden) = (lid(&run, &ids.boatyard), lid(&run, &ids.garden));
    run.offline = true;
    run.step(Input::Network(false));
    let rigging = new_folder(garden, "Rigging");
    let jib = new_task_in(FolderId::in_batch(0), "Sew the jib");
    let made = run.try_submit_all(vec![rigging, jib]).unwrap();
    let (rigging, jib) = (made.folders[0], made.created[0]);
    let moves = vec![
        new_folder(boatyard, "Sails"),
        Edit::AddFolder(jib, FolderId::in_batch(0)),
        Edit::RemoveFolder(jib, rigging),
    ];
    let moved = run.try_submit_all(moves).unwrap();
    // Now the task is to be made in the second folder. Wrike refuses the first one.
    let gone = run.submit(Edit::DeleteFolder(rigging));
    assert!(run.undo(gone.undo));
    run.sim.outside().set_access(&ids.garden, Some(Access::Read)).unwrap();
    go_online(&mut run);
    run.pass(60);
    assert_eq!(folders_with(&run, "Rigging"), []);
    let [task] = tasks_with(&run, "Sew the jib").try_into().unwrap();
    assert_eq!(task.parent_ids, Some(vec![folders_with(&run, "Sails")[0].id.clone()]));

    run.offline = true;
    run.step(Input::Network(false));
    assert!(run.undo(moved.undo) && run.undo(made.undo));
    let edits = run.edits();
    let at = |edit: Edit| edits.iter().rposition(|intent| intent.edit == edit).unwrap();
    assert!(at(Edit::DeleteFolder(moved.folders[0])) < at(Edit::DeleteTask(jib)));
    run.sim.faults().next_write(Fault::RequestLost);
    go_online(&mut run);
    run.pass(300);
    assert_eq!(run.attention(), [], "nothing was in the way");
    assert!(!is_live(&folders_with(&run, "Sails")[0]));
    assert_eq!(folders_with(&run, "Rigging"), []);
    let [task] = tasks_with(&run, "Sew the jib").try_into().unwrap();
    assert_eq!(task.scope, Some(ItemScope::RbTask));
    done(&mut run);
}

/// The user does not see the folder any more when a list of all folders lacks it, because it is
/// about to be deleted. That is no reason to believe that it is gone in Wrike.
#[test]
fn a_new_folder_that_a_list_lacks_is_deleted_after_all() {
    let (mut run, ids) = at_rest();
    run.sim.faults().next_write(Fault::HiddenFromLists(Duration::from_secs(100)));
    let boatyard = lid(&run, &ids.boatyard);
    let (folder, _) = make(&mut run, boatyard, "Rigging");
    run.pass(2);
    let [made] = folders_with(&run, "Rigging").try_into().unwrap();
    // The first request is lost, and in the meantime a folder of a colleague leads to a full list.
    run.sim.faults().next_write(Fault::RequestLost);
    run.submit(Edit::DeleteFolder(folder));
    run.sim.outside().create_folder(&ids.boatyard, "Theirs").unwrap();
    run.pass(300);
    assert!(!is_live(&there(&run, &made.id)));
    done(&mut run);
}

fn starts_with_all_folders(request: &Request) -> bool {
    let year_2000 = Timestamp::from_second(946_684_800).ok();
    matches!(request, Request::ListFolders { query, .. } if query.next_page_token.is_none()
        && query.updated_date.as_ref().and_then(|range| range.start) == year_2000)
}

/// The user moves all tasks of a folder into a new one and deletes the old one. Wrike refuses the new
/// one, so both changes wait for the user. Every list still names the old folder, which is not
/// shown any more, but that is nothing new.
#[test]
fn a_deletion_that_waits_does_not_make_us_read_everything_again_and_again() {
    let (sim, ids) = sim::Sim::small();
    let mut options = sync::Options::new(1);
    // It takes a while to read all folders, and other answers come in the meantime.
    options.page_size = 2;
    let mut run = Run::new(sim, options);
    let target = run.sim.outside().create_folder(&ids.boatyard, "Rigging").unwrap();
    let jib = run.sim.outside().create_task(&target, "Sew the jib").unwrap();
    run.pass(300);
    let (task, from, parent) = (run.id(&jib), lid(&run, &target), lid(&run, &ids.garden));
    run.offline = true;
    collect(&mut run, &[task], from, parent);
    run.submit(Edit::DeleteFolder(from));
    run.sim.outside().set_access(&ids.garden, Some(Access::Read)).unwrap();
    run.sim.outside().create_folder(&ids.boatyard, "Sheets").unwrap();
    run.sent.clear();
    go_online(&mut run);
    run.pass(600);

    assert_eq!(run.attention().len(), 1, "only the new folder");
    assert_eq!(title_here(&run, from), None);
    assert!(is_live(&there(&run, &target)));
    let readings = count(&run, starts_with_all_folders);
    assert!(readings <= 2, "{readings} readings of all folders");
    let looks = count(&run, |request| matches!(request, Request::ListFolders { .. }));
    assert!(looks <= 20, "{looks} pages of folders");
    let looks = count(&run, |request| matches!(request, Request::GetTasks { .. }));
    assert!(looks <= 15, "{looks} looks at the task");
}

/// Every lost answer would otherwise lead to its own readings of the whole list.
#[test]
fn many_lost_folders_are_looked_for_together() {
    for tells_marks in [true, false] {
        let (sim, ids) = sim::Sim::small();
        let mut options = sync::Options::new(1);
        options.page_size = 2;
        let mut run = Run::new(sim, options);
        run.pass(300);
        run.offline = true;
        run.sim.quirks().folder_lists_tell_metadata = tells_marks;
        let parent = lid(&run, &ids.boatyard);
        let titles = ["Rigging", "Sails", "Ropes", "Anchors", "Oars", "Paint"];
        for title in titles {
            make(&mut run, parent, title);
        }
        // Every second one arrives.
        for lost in [Fault::AnswerLost, Fault::RequestLost].into_iter().cycle().take(6) {
            run.sim.faults().next_write(lost);
        }
        run.sent.clear();
        go_online(&mut run);
        run.pass(400);

        for title in titles {
            assert_eq!(folders_with(&run, title).len(), 1, "{title}, {tells_marks}");
        }
        assert_eq!(count(&run, is_new_folder), 9, "only what was lost is sent again");
        let readings = count(&run, starts_with_all_folders);
        assert!(readings <= 12, "{readings} readings of all folders");
        done(&mut run);
    }
}
