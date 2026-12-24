//! What an edit is about, and whether all of that is there.

use model::{AttachmentId, CommentId, Edit, FolderId, LinkId, TaskId, replay};

use crate::error::{Result, StoreError, invalid};
use crate::folders::nowhere;
use crate::intent::{Entity, Entry, entries};
use crate::record::{self, Record, column, exists, run};
use crate::tx::{Tx, descendants};

/// What an edit names besides the thing it changes.
pub(super) struct Subject {
    pub entity: Entity,
    /// Tasks that show the edit as theirs.
    pub own: Vec<TaskId>,
    /// Other things that must exist on the server before the edit can be sent.
    pub needs: Vec<Entity>,
}

impl Tx<'_> {
    /// Checks that everything the edit names is there, and gives new things their id.
    pub(super) fn subject(&mut self, edit: &Edit, entity: Option<Entity>) -> Result<Subject> {
        let mut own = Vec::new();
        let mut needs = Vec::new();
        let entity = match edit {
            Edit::CreateTask(new) => {
                if let Some(parent) = new.parent {
                    self.need_task(parent)?;
                    needs.push(Entity::Task(parent));
                }
                if let Some(folder) = new.folder {
                    self.need_folder(folder)?;
                    needs.push(Entity::Folder(folder));
                }
                let id = self.new_entity(entity, Entity::Task(TaskId(0)))?;
                if let Entity::Task(task) = id {
                    own.push(task);
                }
                id
            }
            Edit::RestoreTask(task) => {
                let known = "SELECT 1 FROM task_base WHERE lid = ?1 AND state IN (1, 2)";
                if !exists(self.conn, known, [task.0])?
                    && self.own_create(Entity::Task(*task))?.is_none()
                {
                    return Err(StoreError::NotFound);
                }
                own.push(*task);
                Entity::Task(*task)
            }
            Edit::AddLink { predecessor, successor, kind, .. } => {
                let ends = (self.need_task(*predecessor)?, self.need_task(*successor)?);
                let sql = format!("SELECT {} FROM link l", record::LINK_COLUMNS);
                let links = record::collect(self.conn, &sql, [], record::read_link)?;
                replay::check_link(&links, &ends.0.task, &ends.1.task, *kind)?;
                own.extend([*predecessor, *successor]);
                self.new_entity(entity, Entity::Link(LinkId(0)))?
            }
            Edit::ChangeLink { link, .. } | Edit::RemoveLink(link) => {
                let found = record::link(self.conn, link.0)?.ok_or(StoreError::NotFound)?;
                own.extend([found.predecessor, found.successor]);
                Entity::Link(*link)
            }
            Edit::AddComment { task, reply_to, .. } => {
                self.need_task(*task)?;
                own.push(*task);
                if let Some(root) = reply_to {
                    record::comment(self.conn, root.0)?.ok_or(StoreError::NotFound)?;
                    needs.push(Entity::Comment(*root));
                }
                self.new_entity(entity, Entity::Comment(CommentId(0)))?
            }
            Edit::ChangeComment { comment, .. } | Edit::DeleteComment(comment) => {
                let (task, _) =
                    record::comment(self.conn, comment.0)?.ok_or(StoreError::NotFound)?;
                own.push(task);
                Entity::Comment(*comment)
            }
            Edit::AddAttachment { task, .. } => {
                self.need_task(*task)?;
                own.push(*task);
                self.new_entity(entity, Entity::Attachment(AttachmentId(0)))?
            }
            Edit::DeleteTask(task)
            | Edit::SetTitle(task, _)
            | Edit::SetStatus(task, _)
            | Edit::SetImportance(task, _)
            | Edit::SetSchedule(task, _)
            | Edit::SetField(task, ..)
            | Edit::SetDescription(task, _)
            | Edit::AddAssignee(task, _)
            | Edit::RemoveAssignee(task, _)
            | Edit::AddFolder(task, _)
            | Edit::RemoveFolder(task, _)
            | Edit::RemoveParent(task, _)
            | Edit::AddParent(task, _)
            | Edit::MoveNextTo { task, .. } => {
                self.need_task(*task)?;
                match edit {
                    Edit::SetField(_, field, _) => {
                        if self.catalog()?.fields.get(field).is_none_or(|f| f.read_only) {
                            return invalid("This field can only be edited in Wrike.");
                        }
                    }
                    Edit::AddParent(_, parent) => {
                        self.need_task(*parent)?;
                        if descendants(self.conn, [task.0])?.contains(&parent.0) {
                            return invalid("A task cannot be moved below its own subtask.");
                        }
                        needs.push(Entity::Task(*parent));
                    }
                    Edit::RemoveParent(_, parent) => needs.push(Entity::Task(*parent)),
                    Edit::AddFolder(_, folder) => {
                        self.need_folder(*folder)?;
                        needs.push(Entity::Folder(*folder));
                    }
                    Edit::RemoveFolder(_, folder) => needs.push(Entity::Folder(*folder)),
                    Edit::MoveNextTo { anchor, .. } => {
                        self.need_task(*anchor)?;
                        needs.push(Entity::Task(*anchor));
                    }
                    _ => {}
                }
                own.push(*task);
                Entity::Task(*task)
            }
            Edit::CreateFolder(new) => {
                self.check_folder(edit)?;
                needs.push(Entity::Folder(new.parent));
                self.new_entity(entity, Entity::Folder(FolderId(0)))?
            }
            Edit::RenameFolder(folder, _) | Edit::DeleteFolder(folder) => {
                self.check_folder(edit)?;
                Entity::Folder(*folder)
            }
            Edit::RestoreFolder(folder) => {
                needs.extend(self.places_for(*folder)?.into_iter().map(Entity::Folder));
                Entity::Folder(*folder)
            }
        };
        Ok(Subject { entity, own, needs })
    }

    /// The edit that creates this task or folder, as long as Wrike has not confirmed it. If it was
    /// deleted before that, the create is replaced by the delete.
    pub(crate) fn own_create(&self, entity: Entity) -> Result<Option<Entry>> {
        let sql = "WHERE o.entity_kind = ?1 AND o.entity = ?2 AND o.state IN (0, 1, 2, 3, 4, 6)";
        Ok(entries(self.conn, sql, entity.code())?.into_iter().rfind(Entry::creates))
    }

    /// The last edit that created this, whatever became of it.
    pub(crate) fn last_create(&self, entity: Entity) -> Result<Option<Entry>> {
        let sql = "WHERE o.entity_kind = ?1 AND o.entity = ?2 AND o.slot = 'exists'";
        Ok(entries(self.conn, sql, entity.code())?.into_iter().rfind(Entry::creates))
    }

    /// The folder must be there, or be one that Wrike only names.
    fn need_folder(&self, folder: FolderId) -> Result<()> {
        if self.is_folder_deleted(folder)? { Err(StoreError::NotFound) } else { Ok(()) }
    }

    /// Refuses what the folders and tasks that the user sees do not allow. [`Tx::settle`] comes
    /// before this.
    pub(super) fn check_folder(&self, edit: &Edit) -> Result<()> {
        let tasks = match edit {
            Edit::DeleteFolder(folder) => self.tasks_in(*folder)?,
            _ => 0,
        };
        Ok(replay::check_folder(&*self.catalog()?, edit, tasks)?)
    }

    /// The folders in which a deleted one comes back. Refuses it if they are all deleted.
    pub(super) fn places_for(&self, folder: FolderId) -> Result<Vec<FolderId>> {
        let entity = Entity::Folder(folder);
        let known = "SELECT 1 FROM folder WHERE lid = ?1 AND json IS NOT NULL";
        let create = self.own_create(entity)?;
        if !exists(self.conn, known, [folder.0])? && create.is_none() {
            return Err(StoreError::NotFound);
        }
        let parents = self.last_places(folder)?;
        let mut places = Vec::new();
        let is_somewhere = !parents.is_empty();
        for parent in parents {
            if !self.is_folder_deleted(parent)? {
                places.push(parent);
            }
        }
        if is_somewhere && places.is_empty() {
            return Err(nowhere(&self.folder_title(folder)?));
        }
        Ok(places)
    }

    /// The deleted folders that a deleted folder was in, unless it was also in one that is there.
    pub(crate) fn missing_places(&self, folder: FolderId) -> Result<Vec<FolderId>> {
        let places = self.last_places(folder)?;
        for place in &places {
            if !self.is_folder_deleted(*place)? {
                return Ok(Vec::new());
            }
        }
        Ok(places)
    }

    /// The folders that a folder is in, or was in when it was deleted.
    fn last_places(&self, folder: FolderId) -> Result<Vec<FolderId>> {
        let mut parents: Vec<i64> =
            column(self.conn, "SELECT parent FROM folder_edge WHERE child = ?1", [folder.0])?;
        let create = self.own_create(Entity::Folder(folder))?;
        if let (true, Some(Edit::CreateFolder(new))) =
            (parents.is_empty(), create.map(|create| create.edit))
        {
            parents.push(new.parent.0);
        }
        Ok(parents.into_iter().map(FolderId).collect())
    }

    pub(super) fn need_task(&self, task: TaskId) -> Result<Record> {
        record::record(self.conn, task.0)?.ok_or(StoreError::NotFound)
    }

    pub(super) fn new_entity(&self, given: Option<Entity>, kind: Entity) -> Result<Entity> {
        if let Some(given) = given {
            return Ok(given);
        }
        run(self.conn, &format!("INSERT INTO {}(remote_id) VALUES (NULL)", kind.table()), [])?;
        Entity::from_code(kind.code().0, self.conn.last_insert_rowid())
    }
}
