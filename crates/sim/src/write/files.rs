//! Changes of attachments.

use api::request::{Item, UploadTarget};
use api::{ErrorCode, Id, Reply, wire};

use super::{Outcome, Writer};
use crate::log::Entity;
use crate::world::{AttachmentRow, Kind, gone, refuse};

impl Writer<'_> {
    pub(super) fn create_attachment(
        &mut self,
        to: &UploadTarget,
        name: &str,
        bytes: Vec<u8>,
    ) -> Outcome<Reply> {
        let old = match to {
            UploadTarget::Attachment(id) => {
                self.check(Kind::Attachment, id)?;
                self.world.attachments.get(id).map(|row| row.wire.clone())
            }
            _ => None,
        };
        let (task_id, folder_id) = match to {
            UploadTarget::Task(id) => (Some(id.clone()), None),
            UploadTarget::Folder(id) => (None, Some(id.clone())),
            UploadTarget::Attachment(_) => {
                old.clone().map(|old| (old.task_id, old.folder_id)).unwrap_or_default()
            }
        };
        let item = task_id.clone().map(Item::Task).or(folder_id.clone().map(Item::Folder));
        item.map_or(Ok(()), |item| self.check_item(&item))?;
        if name.trim().is_empty() {
            return Err(refuse(400, ErrorCode::ParameterRequired, "The file has no name"));
        }
        let (actor, now) = (self.actor.clone(), self.now);
        let mut file = self.world.new_attachment(name, &actor, &bytes, now);
        (file.task_id, file.folder_id) = (task_id.clone(), folder_id.clone());
        let id = file.id.clone();
        if let Some(origin) = old.and_then(|old| old.origin_version_id) {
            let versions = self.versions(&origin);
            let newest = versions.iter().filter_map(|id| self.world.attachments.get(id));
            file.version = newest.filter_map(|row| row.wire.version).max().map(|last| last + 1);
            file.origin_version_id = Some(origin);
            for version in versions {
                self.touch(Entity::Attachment, &version);
                if let Some(row) = self.world.attachments.get_mut(&version) {
                    row.wire.current_attachment_id = Some(id.clone());
                }
            }
        } else {
            self.count_file(&task_id, &folder_id, 1);
        }
        self.touch(Entity::Attachment, &id);
        self.world.attachments.insert(AttachmentRow { wire: file.clone(), bytes });
        if self.quirks.attachment_bumps_item {
            self.bump_item(task_id.as_ref(), folder_id.as_ref());
        }
        Ok(Reply::Attachments(vec![file]))
    }

    pub(crate) fn attach(&mut self, task: &Id, name: &str, bytes: Vec<u8>) -> Outcome<Id> {
        match self.create_attachment(&UploadTarget::Task(task.clone()), name, bytes)? {
            Reply::Attachments(files) => files.into_iter().next().map(|file| file.id),
            _ => None,
        }
        .ok_or_else(|| gone(Kind::Attachment, self.quirks))
    }

    pub(crate) fn attach_link(
        &mut self,
        task: &Id,
        name: &str,
        kind: wire::AttachmentType,
    ) -> Outcome<Id> {
        let id = self.attach(task, name, Vec::new())?;
        if let Some(row) = self.world.attachments.get_mut(&id) {
            (row.wire.kind, row.wire.size) = (Some(kind), Some(-1));
        }
        Ok(id)
    }

    /// All versions of one file, oldest first.
    fn versions(&self, origin: &Id) -> Vec<Id> {
        let rows = self.world.attachments.iter();
        rows.filter(|row| row.wire.origin_version_id.as_ref() == Some(origin))
            .map(|row| row.wire.id.clone())
            .collect()
    }

    fn count_file(&mut self, task: &Option<Id>, folder: &Option<Id>, by: i32) {
        let count = |count: &mut u32| *count = count.saturating_add_signed(by);
        if let Some(id) = task {
            self.edit(id, false, |row| count(&mut row.attachments));
        }
        if let Some(id) = folder {
            self.edit_folder(id, false, |row| count(&mut row.attachments));
        }
    }

    /// Deletes one version. If it was the newest, the one before takes its place.
    pub(super) fn delete_attachment(&mut self, id: &Id) -> Outcome<Reply> {
        self.check(Kind::Attachment, id)?;
        let row = self.world.attachments.get(id).map(|row| row.wire.clone());
        let row = row.ok_or_else(|| gone(Kind::Attachment, self.quirks))?;
        let item = row.task_id.clone().map(Item::Task).or(row.folder_id.clone().map(Item::Folder));
        item.map_or(Ok(()), |item| self.check_item(&item))?;
        self.touch(Entity::Attachment, id);
        self.world.attachments.remove(id);
        let left = row.origin_version_id.map(|origin| self.versions(&origin)).unwrap_or_default();
        match left.last() {
            Some(newest) if row.current_attachment_id.is_none() => {
                for version in &left {
                    self.touch(Entity::Attachment, version);
                    if let Some(row) = self.world.attachments.get_mut(version) {
                        row.wire.current_attachment_id =
                            (version != newest).then(|| newest.clone());
                    }
                }
            }
            Some(_) => {}
            None => self.count_file(&row.task_id, &row.folder_id, -1),
        }
        if self.quirks.attachment_bumps_item {
            self.bump_item(row.task_id.as_ref(), row.folder_id.as_ref());
        }
        Ok(Reply::Deleted)
    }
}
