//! What Wrike does with requests about folders. Section 7 of `docs/research/wrike-api.md`.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]
#![expect(clippy::panic, reason = "an unexpected answer is a failed test")]

mod common;

use std::time::Duration;

use api::request::*;
use api::wire::{self, ItemScope};
use api::{Id, InstantRange, Reply, Request};
use common::{code, get};
use sim::{Entity, Fault, Sim, SmallWorld};

const SECOND: Duration = Duration::from_secs(1);

fn folders(reply: Reply) -> Vec<wire::Folder> {
    let Reply::Folders(page) = reply else { panic!("expected folders, got {reply:?}") };
    page.items
}

fn create(parent: &Id, title: &str) -> Request {
    let metadata = vec![MetadataChange { key: "mark".into(), value: Some("one".into()) }];
    let folder = NewFolder { title: title.into(), metadata };
    Request::CreateFolder { parent: parent.clone(), folder }
}

fn rename(id: &Id, title: &str) -> Request {
    let change = FolderChange { title: Some(title.into()), restore: None };
    Request::UpdateFolder { id: id.clone(), change }
}

fn restore(id: &Id) -> Request {
    let change = FolderChange { title: None, restore: Some(true) };
    Request::UpdateFolder { id: id.clone(), change }
}

fn delete(id: &Id) -> Request {
    Request::DeleteFolder { id: id.clone() }
}

fn read(id: &Id) -> Request {
    Request::GetFolders { ids: vec![id.clone()], fields: vec![] }
}

fn list(sim: &mut Sim) -> Vec<wire::Folder> {
    let query = FolderQuery {
        updated_date: Some(InstantRange::since(jiff::Timestamp::UNIX_EPOCH)),
        fields: vec![FolderListField::Metadata],
        ..Default::default()
    };
    folders(sim.handle(&Request::ListFolders { scope: FolderScope::Account, query }).unwrap())
}

fn made(sim: &mut Sim, ids: &SmallWorld) -> wire::Folder {
    folders(sim.handle(&create(&ids.garden, "Seeds")).unwrap()).remove(0)
}

#[test]
fn a_folder_is_made_named_deleted_and_brought_back() {
    let (mut sim, ids) = Sim::small();
    let new = made(&mut sim, &ids);
    assert_eq!(new.title.as_deref(), Some("Seeds"));
    assert_eq!(new.parent_ids, Some(vec![ids.garden.clone()]));
    let mark = &new.metadata.as_ref().unwrap()[0];
    assert_eq!((mark.key.as_str(), mark.value.as_deref()), ("mark", Some("one")));
    let garden = sim.world().folder(&ids.garden).unwrap();
    assert!(garden.child_ids.unwrap().contains(&new.id));

    let named = folders(sim.handle(&rename(&new.id, "Bulbs")).unwrap()).remove(0);
    assert_eq!(named.title.as_deref(), Some("Bulbs"));
    let gone = folders(sim.handle(&delete(&new.id)).unwrap()).remove(0);
    assert_eq!(gone.scope, Some(ItemScope::RbFolder));
    assert_ne!(gone.parent_ids, new.parent_ids);
    assert_eq!(code(sim.handle(&rename(&new.id, "Late"))), 403);
    let back = folders(sim.handle(&restore(&new.id)).unwrap()).remove(0);
    assert_eq!(back.scope, Some(ItemScope::WsFolder));
    assert_eq!(back.parent_ids, new.parent_ids);
    assert_eq!(back.title.as_deref(), Some("Bulbs"));
    assert_eq!(sim.log().created(Entity::Folder), [&new.id]);
}

#[test]
fn what_makes_no_sense_is_refused_and_changes_nothing() {
    let (mut sim, ids) = Sim::small();
    let bin = sim.world().recycle_bin().clone();
    assert_eq!(code(sim.handle(&create(&ids.garden, " "))), 400);
    assert_eq!(code(sim.handle(&create(&bin, "Seeds"))), 400);
    assert_eq!(code(sim.handle(&create(&"nonsense".into(), "Seeds"))), 400);
    assert_eq!(code(sim.handle(&rename(&ids.dinghy, ""))), 400);
    assert_eq!(code(sim.handle(&delete(&bin))), 400);
    assert!(sim.log().effects().is_empty());
}

#[test]
fn deleting_a_folder_takes_everything_in_it_along() {
    let (mut sim, ids) = Sim::small();
    sim.handle(&delete(&ids.dinghy)).unwrap();
    let Reply::Tasks(page) = sim.handle(&get(&[&ids.sand])).unwrap() else { panic!("no task") };
    assert_eq!(page.items[0].scope, Some(ItemScope::RbTask));
}

#[test]
fn quirk_second_delete_refused() {
    for on in [false, true] {
        let (mut sim, ids) = Sim::small();
        sim.quirks().second_delete_refused = on;
        let new = made(&mut sim, &ids);
        sim.handle(&delete(&new.id)).unwrap();
        assert_eq!(sim.handle(&delete(&new.id)).is_err(), on);
    }
}

#[test]
fn quirk_folder_lists_tell_metadata() {
    for on in [false, true] {
        let (mut sim, ids) = Sim::small();
        sim.quirks().folder_lists_tell_metadata = on;
        let new = made(&mut sim, &ids);
        let listed = list(&mut sim).into_iter().find(|folder| folder.id == new.id).unwrap();
        assert_eq!(listed.metadata.is_some(), on);
    }
}

/// Lists and reads by id can be late, and both the new folder and its parent are then old.
#[test]
fn answers_about_folders_can_be_late() {
    let (mut sim, ids) = Sim::small();
    sim.quirks().list_delay = 5 * SECOND;
    sim.quirks().read_delay = 2 * SECOND;
    let new = made(&mut sim, &ids);
    let is_listed = |sim: &mut Sim| {
        let all = list(sim);
        let garden = all.iter().find(|folder| folder.id == ids.garden).unwrap();
        let is_child = garden.child_ids.as_ref().unwrap().contains(&new.id);
        assert_eq!(is_child, all.iter().any(|folder| folder.id == new.id));
        is_child
    };
    assert_eq!(code(sim.handle(&read(&new.id))), 404);
    assert!(!is_listed(&mut sim));
    sim.advance(2 * SECOND);
    assert!(sim.handle(&read(&new.id)).is_ok());
    assert!(!is_listed(&mut sim));
    sim.advance(3 * SECOND);
    assert!(is_listed(&mut sim) && sim.is_settled());
}

#[test]
fn faults_hit_changes_of_folders_too() {
    let (mut sim, ids) = Sim::small();
    sim.faults().next_write(Fault::AnswerLost);
    assert!(sim.handle(&create(&ids.garden, "Seeds")).unwrap_err().outcome_unknown());
    assert_eq!(sim.log().created(Entity::Folder).len(), 1);
    sim.faults().next_write(Fault::AppliedLate(5 * SECOND));
    assert!(sim.handle(&rename(&ids.dinghy, "Boat")).is_err());
    let title = |sim: &Sim| sim.world().folder(&ids.dinghy).unwrap().title.unwrap();
    assert_ne!(title(&sim), "Boat");
    sim.advance(5 * SECOND);
    assert_eq!(title(&sim), "Boat");
}
