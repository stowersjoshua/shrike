//! Attachments and their content.

use api::{ErrorCode, Id, NetError, Reply, wire};

use super::{Answered, Reader, check_id_list};
use crate::world::{AttachmentRow, Kind, gone, refuse};

/// The old number of an attachment, which the web app has in its addresses.
pub fn attachment_number(id: &Id) -> Option<u32> {
    let digits = id.as_str().len().checked_sub(6)?;
    id.as_str().get(digits..)?.parse().ok()
}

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

    pub(super) fn attachment_url(&self, id: &Id) -> Result<Reply, NetError> {
        self.attachment(id)?;
        let url = format!("https://storage.wrike.example/attachments/{id}");
        Ok(Reply::AttachmentUrls(vec![wire::AttachmentUrl { url, playlist_url: None }]))
    }

    /// The ids of the files with these numbers. Wrike says nothing about the others.
    pub(super) fn converted(&self, numbers: &[u32]) -> Result<Reply, NetError> {
        if numbers.iter().any(|number| i32::try_from(*number).is_err()) {
            return Err(refuse(
                400,
                ErrorCode::InvalidParameter,
                "Parameter 'ids' value is invalid",
            ));
        }
        let with_number = self.world.attachments.iter().filter_map(|row| {
            let number = attachment_number(&row.wire.id)?;
            let id = row.wire.id.clone();
            let is_wanted = numbers.contains(&number);
            is_wanted.then(|| wire::ConvertedId { id, api_v2_id: Some(number.to_string()) })
        });
        Ok(Reply::Ids(with_number.collect()))
    }

    pub(super) fn readable_attachment(&self, row: &wire::Attachment) -> Result<(), NetError> {
        if self.sees_item(row.task_id.as_ref(), row.folder_id.as_ref()) {
            Ok(())
        } else {
            Err(self.no_access(Kind::Attachment))
        }
    }
}
