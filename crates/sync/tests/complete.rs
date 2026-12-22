//! What Wrike does not report as a change, or reports late, is here soon all the same.

mod common;

use std::time::Duration;

use api::request::FolderScope;
use api::{Id, Reply, Request};
use common::Run;
use sim::{Access, Fault, Sim};
use sync::{Input, Options};

/// A folder that was not shared before holds old tasks.
#[test]
fn tasks_that_were_shared_later_have_their_descriptions() {
    let (mut sim, ids) = Sim::small();
    sim.outside().set_access(&ids.dinghy, Some(Access::None)).unwrap();
    let mut run = Run::new(sim, Options::new(1));
    run.pass(300);
    assert!(run.task(&ids.sand).is_none());
    run.sim.outside().set_access(&ids.dinghy, None).unwrap();
    run.pass(48 * 3600);
    assert!(run.task(&ids.sand).is_some());
    let have = run.view().detail(run.id(&ids.sand)).unwrap().unwrap().description;
    let there = run.sim.world().task(&ids.sand).unwrap().description.unwrap();
    assert_eq!(have, there);
}

/// A status that was made shortly after the reference data was read.
#[test]
fn a_new_status_is_known_soon() {
    let (sim, ids) = Sim::small();
    let mut run = Run::new(sim, Options::new(1));
    let doing = ids.doing.clone();
    let hidden = std::rc::Rc::new(std::cell::Cell::new(true));
    let is_hidden = hidden.clone();
    run.rewrite = Some(Box::new(move |_, reply| match reply {
        Reply::Workflows(mut flows) if is_hidden.get() => {
            for flow in &mut flows {
                if let Some(all) = &mut flow.custom_statuses {
                    all.retain(|status| status.id != doing);
                }
            }
            Reply::Workflows(flows)
        }
        reply => reply,
    }));
    run.crash();
    run.pass(5 * 60);
    hidden.set(false);
    run.sim.outside().set_status(&ids.sand, &ids.doing).unwrap();
    run.pass(5 * 3600);
    let task = run.task(&ids.sand).unwrap();
    let name = run.view().catalog().unwrap().statuses[&task.status].name.clone();
    assert_eq!(name, "Doing");
}

/// The list of all folders left before a folder was renamed and arrives after the change.
#[test]
fn an_old_list_of_folders_does_not_win() {
    let (mut run, ids) = Run::small();
    run.view_folder(&ids.dinghy);
    run.pass(31 * 60);
    let slow = std::rc::Rc::new(std::cell::Cell::new(false));
    let is_slow = slow.clone();
    run.disturb = Some(Box::new(move |r| match r {
        Request::ListFolders { scope: FolderScope::Account, query }
            if is_slow.get()
                && query
                    .updated_date
                    .as_ref()
                    .is_some_and(|d| d.start.unwrap().as_second() == 946_684_800) =>
        {
            Some(Fault::Slow(Duration::from_secs(25)))
        }
        _ => None,
    }));
    slow.set(true);
    let lists = |run: &Run| {
        run.sent
            .iter()
            .filter(|s| format!("{:?}", s.request).contains("ListFolders"))
            .filter(|s| format!("{:?}", s.request).contains("2000-01-01"))
            .count()
    };
    let before = lists(&run);
    run.pass_until(3600, |run| lists(run) > before);
    run.sim.outside().rename_folder(&ids.ideas, "Good ideas").unwrap();
    let new = run.sim.outside().create_folder(&ids.boatyard, "Sails").unwrap();
    run.step(Input::SyncNow);
    run.pass(60);
    slow.set(false);
    run.pass(20 * 60);
    let view = run.view();
    let catalog = view.catalog().unwrap();
    let name = |id: &Id| {
        let id = view.folder_by_remote(id).unwrap();
        id.and_then(|id| catalog.folders.get(&id)).map(|f| f.title.clone())
    };
    let names = (name(&ids.ideas), name(&new));
    assert_eq!(names, (Some("Good ideas".into()), Some("Sails".into())), "20 minutes later");
}
