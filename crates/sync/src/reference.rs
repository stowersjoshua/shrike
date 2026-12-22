//! Reading what tasks refer to: people, workflows, fields, item types, colors and spaces.

use std::collections::BTreeSet;

use api::Reply;
use api::Request;
use api::request::{ContactQuery, SpaceQuery};
use store::Store;

use crate::job::{Item, Job, Want, What};
use crate::{Engine, Ms, Priority, Result};

/// How often an item can fail before the rest goes on without it.
const PATIENCE: u32 = 3;

#[derive(Debug, Default)]
pub(crate) struct Reference {
    /// What is left of the current round.
    todo: Option<BTreeSet<Item>>,
    began: Ms,
    /// What failed again and again in the last round. It is still asked for.
    pub late: BTreeSet<Item>,
}

impl Item {
    /// Without these the recycle bin, the user or the spaces are not known, and no sync is
    /// complete.
    pub fn is_essential(&self) -> bool {
        matches!(self, Self::Account | Self::Me | Self::Contacts | Self::Spaces)
    }
}

pub(crate) fn me_request() -> Request {
    Request::ListContacts(ContactQuery { me: true, ..Default::default() })
}

impl Engine {
    pub(crate) fn want_reference(&mut self, wants: &mut Vec<Want>) {
        let is_due = self.reference.todo.is_none() && self.is_due(What::Reference);
        if is_due {
            self.reference.began = self.now;
            self.reference.late.clear();
            self.reference.todo = Some(BTreeSet::from([
                Item::Account,
                Item::Me,
                Item::Contacts,
                Item::DeletedContacts,
                Item::Colors,
                Item::Spaces,
                Item::Fields,
                Item::Workflows(None),
                Item::Types(None),
            ]));
        }
        self.go_on_without_late_items();
        for item in self.reference.todo.iter().flatten().chain(&self.reference.late) {
            let job = Job::Reference(item.clone());
            wants.push(Want { priority: Priority::Normal, job });
        }
    }

    pub(crate) fn reference_request(&self, item: &Item) -> Request {
        let contacts = |deleted| {
            Request::ListContacts(ContactQuery { deleted: Some(deleted), ..Default::default() })
        };
        match item {
            Item::Account => Request::GetAccount { fields: Vec::new() },
            Item::Me => me_request(),
            Item::Contacts => contacts(false),
            Item::DeletedContacts => contacts(true),
            Item::Colors => Request::ListColors,
            Item::Spaces => Request::ListSpaces(SpaceQuery::default()),
            Item::Fields => Request::ListCustomFields { space: None },
            Item::Workflows(space) => Request::ListWorkflows { space: space.clone() },
            Item::Types(space) => {
                Request::ListCustomItemTypes { space: space.clone(), with_deleted: true }
            }
        }
    }

    /// Returns false if the answer does not belong to the question.
    pub(crate) fn take_reference(
        &mut self,
        store: &mut Store,
        item: &Item,
        reply: Reply,
    ) -> Result<bool> {
        let mut spaces = Vec::new();
        let fits = self.write(store, |engine, tx| {
            match (item, &reply) {
                (Item::Account, Reply::Account(account)) => {
                    if let Some(bin) = account.recycle_bin_id.as_ref().filter(|id| !id.is_empty()) {
                        engine.marks.recycle_bin = Some(bin.clone());
                    }
                    tx.apply_account(account)?;
                }
                (Item::Me | Item::Contacts | Item::DeletedContacts, Reply::Contacts(contacts)) => {
                    tx.apply_contacts(contacts)?;
                }
                (Item::Colors, Reply::Colors(colors)) => tx.apply_colors(colors)?,
                (Item::Fields, Reply::CustomFields(fields)) => tx.apply_fields(fields)?,
                (Item::Workflows(_), Reply::Workflows(workflows)) => {
                    tx.apply_workflows(workflows)?;
                }
                (Item::Types(_), Reply::CustomItemTypes(types)) => tx.apply_item_types(types)?,
                (Item::Spaces, Reply::Spaces(list)) => {
                    tx.apply_spaces(list)?;
                    let view = tx.view()?;
                    let mut synced = Vec::new();
                    for space in list {
                        if !engine.marks.left_out.contains(&space.id) {
                            synced.extend(view.folder_by_remote(&space.id)?);
                        }
                    }
                    if view.catalog()?.synced != synced {
                        tx.set_synced(&synced)?;
                    }
                    spaces = list.iter().map(|space| space.id.clone()).collect();
                }
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        if fits {
            for space in spaces {
                // The account's own lists leave these out.
                let more = [Item::Workflows(Some(space.clone())), Item::Types(Some(space))];
                self.reference.todo.iter_mut().for_each(|todo| todo.extend(more.clone()));
            }
            self.reference_done(item);
        }
        Ok(fits)
    }

    /// Takes an item off the list, because it was read or because Wrike does not let us.
    pub(crate) fn reference_done(&mut self, item: &Item) {
        if self.reference.late.remove(item) {
            self.note_reference();
        }
        if let Some(todo) = &mut self.reference.todo {
            todo.remove(item);
            self.end_reference_round();
        }
    }

    /// One item that Wrike cannot answer about must not stop everything else.
    fn go_on_without_late_items(&mut self) {
        let Some(todo) = &mut self.reference.todo else { return };
        let is_late = |item: &Item| {
            let trouble = self.troubles.get(&Job::Reference(item.clone()));
            trouble.is_some_and(|trouble| trouble.count >= PATIENCE)
        };
        if todo.iter().all(is_late) {
            self.reference.late.append(todo);
            self.end_reference_round();
        }
    }

    fn end_reference_round(&mut self) {
        if self.reference.todo.as_ref().is_some_and(BTreeSet::is_empty) {
            self.reference.todo = None;
            self.finish_round(What::Reference, self.reference.began);
            self.note_reference();
        }
    }

    fn note_reference(&mut self) {
        self.marks.named = true;
        self.marks.known |= !self.reference.late.iter().any(Item::is_essential);
        if self.reference.late.is_empty() {
            self.note_time(What::Reference);
        } else {
            // After a restart, everything is asked for again.
            self.marks.times.retain(|(what, _)| *what != What::Reference);
        }
    }
}
