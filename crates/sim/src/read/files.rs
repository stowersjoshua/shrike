//! Attachments and their content.

use api::{ErrorCode, Id, NetError, Reply, wire};

use super::{Answered, Reader, check_id_list};
use crate::world::{AttachmentRow, Kind, gone, refuse};

impl Reader<'_> {
    pub(super) fn attachment(&self, id: &Id) -> Result<&AttachmentRow, NetError> {
        check_id_list(std::slice::from_ref(id))?;
        self.world.check(Kind::Attachment, id, self.quirks)?;
        let row = self.world.attachments.get(id);
        let row = row.ok_or_else(|| gone(Kind::Attachment, self.quirks))?;
        self.readable_attachment(&row.wire)?;
        Ok(row)
    }

    pub(super) fn download(&self, id: &Id, preview: bool) -> Answered {
        let row = self.attachment(id)?;
        // Wrike cannot deliver what another service keeps.
        if row.wire.kind != Some(wire::AttachmentType::Wrike) {
            return Err(refuse(400, ErrorCode::InvalidRequest, "The file is not stored in Wrike"));
        }
        let is_image =
            row.wire.content_type.as_deref().is_some_and(|kind| kind.starts_with("image/"));
        if preview && !is_image {
            return Err(refuse(404, ErrorCode::ResourceNotFound, "There is no preview"));
        }
        let bytes = row.bytes.clone();
        Ok((Reply::Saved { size: bytes.len() as u64 }, Some(bytes)))
    }

    pub(super) fn readable_attachment(&self, row: &wire::Attachment) -> Result<(), NetError> {
        if self.sees_item(row.task_id.as_ref(), row.folder_id.as_ref()) {
            Ok(())
        } else {
            Err(self.no_access(Kind::Attachment))
        }
    }
}
