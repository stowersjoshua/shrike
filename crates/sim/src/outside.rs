use std::time::Duration;

use api::request::{
    CommentTarget, CommentText, CustomFieldChange, Dates, Item, NewDependency, NewTask, OtherEnd,
    TaskChange,
};
use api::wire::{self, RelationType};
use api::{Id, NetError, Reply, Request};
use jiff::{Span, civil::Date};

use crate::build::utc_date;
use crate::log::Call;
use crate::read::check_id_list;
use crate::write::Writer;
use crate::{Access, Rng, Sim};

type Outcome<T = ()> = Result<T, NetError>;

/// Another user of the same account. Get one from [`Sim::outside`].
///
/// What is done here takes effect at once and cannot fail by chance, but Wrike's rules apply:
/// `updatedDate` moves, dependent tasks follow, and impossible changes are refused.
#[derive(Debug)]
pub struct Outside<'a> {
    sim: &'a mut Sim,
    by: Id,
}

impl<'a> Outside<'a> {
    /// The first person who is not the token's own user.
    pub(crate) fn new(sim: &'a mut Sim) -> Self {
        let me = sim.world().me();
        let other =
            sim.world().contacts.iter().find(|contact| {
                contact.id != *me && contact.kind == Some(wire::ContactType::Person)
            });
        let by = other.map(|contact| contact.id.clone()).unwrap_or_default();
        Self { sim, by }
    }

    /// Act as this person instead.
    pub fn as_person(mut self, id: &Id) -> Self {
        self.by = id.clone();
        self
    }

    /// Anything a client could ask for. Downloads return only the size.
    pub fn request(&mut self, request: &Request) -> Outcome<Reply> {
        let body = match request {
            Request::UploadAttachment { source, .. } => {
                Some(std::fs::read(source).map_err(|error| NetError::Invalid {
                    reason: format!("the file cannot be read: {error}"),
                })?)
            }
            _ => None,
        };
        let no = self.sim.requests();
        let result = self.sim.perform(no, self.by.clone(), request, body, Duration::ZERO);
        let result = result.map(|(reply, _)| reply);
        let told = result.as_ref().map(|_| ()).map_err(Clone::clone);
        self.sim.push_entry(self.by.clone(), Call::Outside(request.clone()), told);
        result
    }

    fn update(&mut self, id: &Id, change: TaskChange) -> Outcome {
        self.request(&Request::UpdateTask { id: id.clone(), change }).map(|_| ())
    }

    pub fn create_task(&mut self, folder: &Id, title: &str) -> Outcome<Id> {
        let task = NewTask { title: title.into(), ..Default::default() };
        let reply = self.request(&Request::CreateTask { folder: folder.clone(), task })?;
        first_id(match reply {
            Reply::Tasks(page) => page.items.into_iter().map(|task| task.id).next(),
            _ => None,
        })
    }

    pub fn set_title(&mut self, id: &Id, title: &str) -> Outcome {
        self.update(id, TaskChange { title: Some(title.into()), ..Default::default() })
    }

    pub fn set_status(&mut self, id: &Id, status: &Id) -> Outcome {
        self.update(id, TaskChange { custom_status: Some(status.clone()), ..Default::default() })
    }

    pub fn set_dates(&mut self, id: &Id, dates: Dates) -> Outcome {
        self.update(id, TaskChange { dates: Some(dates), ..Default::default() })
    }

    pub fn set_custom_field(&mut self, id: &Id, change: CustomFieldChange) -> Outcome {
        self.update(id, TaskChange { custom_fields: vec![change], ..Default::default() })
    }

    /// Takes the task out of all its folders and puts it into this one.
    pub fn move_task(&mut self, id: &Id, to: &Id) -> Outcome {
        let row = self.sim.world().tasks.get(id);
        let mut remove_parents = row.map(|row| row.parents.clone()).unwrap_or_default();
        remove_parents.retain(|id| id != to);
        let add_parents = vec![to.clone()];
        self.update(id, TaskChange { add_parents, remove_parents, ..Default::default() })
    }

    pub fn delete_task(&mut self, id: &Id) -> Outcome {
        self.request(&Request::DeleteTask { id: id.clone() }).map(|_| ())
    }

    pub fn restore_task(&mut self, id: &Id) -> Outcome {
        self.update(id, TaskChange { restore: Some(true), ..Default::default() })
    }

    /// The second task starts after the first one is finished.
    pub fn link(&mut self, first: &Id, second: &Id) -> Outcome<Id> {
        let dependency = NewDependency {
            other: OtherEnd::Successor(second.clone()),
            relation_type: RelationType::FinishToStart,
            lag_time: 0,
        };
        let of = Item::Task(first.clone());
        first_id(match self.request(&Request::CreateDependency { of, dependency })? {
            Reply::Dependencies(links) => links.into_iter().map(|link| link.id).next(),
            _ => None,
        })
    }

    pub fn unlink(&mut self, link: &Id) -> Outcome {
        self.request(&Request::DeleteDependency { id: link.clone() }).map(|_| ())
    }

    pub fn comment(&mut self, task: &Id, text: &str) -> Outcome<Id> {
        let on = CommentTarget::Task(task.clone());
        let comment = CommentText { text: text.into(), plain_text: Some(true) };
        first_id(match self.request(&Request::CreateComment { on, comment })? {
            Reply::Comments(comments) => comments.into_iter().map(|comment| comment.id).next(),
            _ => None,
        })
    }
}

/// What a client cannot ask for.
impl Outside<'_> {
    fn act<T>(
        &mut self,
        what: &'static str,
        id: &Id,
        action: impl FnOnce(&mut Writer<'_>) -> Outcome<T>,
    ) -> Outcome<T> {
        check_id_list(std::slice::from_ref(id))?;
        let no = self.sim.requests();
        let result = self.sim.change(no, self.by.clone(), Duration::ZERO, action);
        let told = result.as_ref().map(|_| ()).map_err(Clone::clone);
        self.sim.push_entry(self.by.clone(), Call::OutsideOnly(what), told);
        result
    }

    pub fn create_folder(&mut self, parent: &Id, title: &str) -> Outcome<Id> {
        self.act("create a folder", parent, |writer| writer.create_folder(parent, title, false))
    }

    pub fn create_project(&mut self, parent: &Id, title: &str) -> Outcome<Id> {
        self.act("create a project", parent, |writer| writer.create_folder(parent, title, true))
    }

    pub fn rename_folder(&mut self, id: &Id, title: &str) -> Outcome {
        self.act("rename a folder", id, |writer| writer.rename_folder(id, title))
    }

    /// Takes the folder out of all its parents and puts it below this one.
    pub fn move_folder(&mut self, id: &Id, to: &Id) -> Outcome {
        self.act("move a folder", id, |writer| writer.move_folder(id, to))
    }

    /// Everything inside that has no other parent goes to the recycle bin as well.
    pub fn delete_folder(&mut self, id: &Id) -> Outcome {
        self.act("delete a folder", id, |writer| writer.delete_folder(id))
    }

    pub fn restore_folder(&mut self, id: &Id) -> Outcome {
        self.act("restore a folder", id, |writer| writer.restore_folder(id))
    }

    /// Removes a task for good, in the recycle bin or not. Reading its id is an error afterward.
    pub fn erase_task(&mut self, id: &Id) -> Outcome {
        self.act("erase a task", id, |writer| writer.erase_task(id))
    }

    /// Adds a file of this size to a task, without reading one from the disk.
    pub fn attach(&mut self, task: &Id, name: &str, size: usize) -> Outcome<Id> {
        self.act("attach a file", task, |writer| writer.attach(task, name, vec![b'x'; size]))
    }

    /// Adds a link to a file that another service keeps, such as Google. It has no size, and
    /// downloading it is refused.
    pub fn attach_link(
        &mut self,
        task: &Id,
        name: &str,
        kind: wire::AttachmentType,
    ) -> Outcome<Id> {
        self.act("attach a link", task, |writer| writer.attach_link(task, name, kind))
    }

    /// Decides what the client may do with a folder and everything in it. `None` means as in the
    /// parents. An item with several parents gets the best of them.
    pub fn set_access(&mut self, folder: &Id, access: Option<Access>) -> Outcome {
        self.act("set the access", folder, |writer| writer.set_access(folder, access))
    }

    /// Does something that people do, chosen by `rng`: mostly small edits, now and then a new,
    /// moved, deleted or erased item. What is refused is in the log like everything else.
    pub fn do_something(&mut self, rng: &mut Rng) -> Outcome {
        let world = self.sim.world();
        let live: Vec<_> = world.tasks.iter().filter(|row| row.bin.is_none()).collect();
        let folders: Vec<_> = world
            .folders
            .iter()
            .filter(|row| row.scope == wire::ItemScope::WsFolder)
            .map(|row| (row.id.clone(), row.is_space))
            .collect();
        let Some((folder, is_space)) = rng.pick(&folders).cloned() else { return Ok(()) };
        let word = format!("Note {}", rng.below(10_000));
        let (Some(task), Some(other)) = (rng.pick(&live), rng.pick(&live)) else {
            return self.create_task(&folder, &word).map(|_| ());
        };
        let start = task.dates.start.map_or_else(|| utc_date(self.sim.now()), |start| start.date());
        let (first_link, assigned) = (task.dependencies.first().cloned(), &task.responsibles);
        let assigned = assigned.contains(&self.by);
        let (task, other) = (task.id.clone(), other.id.clone());
        match rng.below(100) {
            0..20 => self.set_title(&task, &word),
            20..40 => {
                let first = days_after(start, rng.below(15) as i64 - 5);
                self.set_dates(&task, Dates::span(first, days_after(first, rng.below(6) as i64)))
            }
            40..50 => {
                let statuses = self.sim.world().workflow_for(&folder);
                let statuses = statuses.and_then(|row| row.wire.custom_statuses.clone());
                let statuses = statuses.unwrap_or_default();
                rng.pick(&statuses).map_or(Ok(()), |status| self.set_status(&task, &status.id))
            }
            50..58 => {
                let me = vec![self.by.clone()];
                self.update(
                    &task,
                    if assigned {
                        TaskChange { remove_responsibles: me, ..Default::default() }
                    } else {
                        TaskChange { add_responsibles: me, ..Default::default() }
                    },
                )
            }
            58..66 => self.create_task(&folder, &word).map(|_| ()),
            66..72 => self.comment(&task, &word).map(|_| ()),
            72..78 => self.link(&task, &other).map(|_| ()),
            78..81 => first_link.map_or(Ok(()), |link| self.unlink(&link)),
            81..86 => self.move_task(&task, &folder),
            86..89 => {
                let add_super_tasks = vec![other];
                self.update(&task, TaskChange { add_super_tasks, ..Default::default() })
            }
            89..93 => self.delete_task(&task),
            93..95 => {
                let world = self.sim.world();
                let deleted = world.tasks.iter().filter(|row| row.bin.is_some());
                let deleted: Vec<Id> = deleted.map(|row| row.id.clone()).collect();
                rng.pick(&deleted).map_or(Ok(()), |id| self.restore_task(id))
            }
            95 => self.erase_task(&task),
            96 => self.create_folder(&folder, &word).map(|_| ()),
            97 => self.rename_folder(&folder, &word),
            // A whole space rarely goes away, and then little is left to test with.
            98 if !is_space => self.delete_folder(&folder),
            99 if !is_space => {
                let (to, _) = rng.pick(&folders).cloned().unwrap_or((folder.clone(), false));
                self.move_folder(&folder, &to)
            }
            _ => Ok(()),
        }
    }
}

fn first_id(id: Option<Id>) -> Outcome<Id> {
    id.ok_or_else(|| NetError::Ambiguous { reason: "the answer is empty".into() })
}

fn days_after(date: Date, days: i64) -> Date {
    date.checked_add(Span::new().days(days)).unwrap_or(date)
}
