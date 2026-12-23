//! Local copies of attachments. The demo has no real files, so it writes small stand-ins.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use model::{Attachment, AttachmentId, BackendError, FileUse};

const PICTURE: &[u8] = include_bytes!("../assets/depth-map.png");

/// The smallest document viewers accept, showing one line of text.
const DOCUMENT: &str = "%PDF-1.4
1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj
2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj
3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 420 595]/Contents 4 0 R/Resources<</Font<</F 5 0 R>>>>>>endobj
4 0 obj<</Length 58>>stream
BT /F 18 Tf 60 500 Td (Stand-in for a demo attachment) Tj ET
endstream endobj
5 0 obj<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>endobj
trailer<</Root 1 0 R>>
%%EOF
";

const NOTES: &str = "Casts of the first day

08:40  First cast at the jetty. The winch slips when the rope is wet.
09:15  Second cast, 20 m further out. Pressure sensor reads 0.3 bar at the surface.
10:05  Sensor replaced. Everything before this needs the correction from the sheet.
11:30  Wind from the west, 5 Bft. We stop until it calms down.

To do before the next trip
- dry the winch and mark the rope every 5 m
- bring the long cable, the short one does not reach the console
- ask Odalys for the tide table
";

const REPORT: &str = "{
  \"vehicle\": \"Heron\",
  \"casts\": [
    { \"depth_m\": 0.5, \"sound_speed_m_s\": 1449.8 },
    { \"depth_m\": 1.0, \"sound_speed_m_s\": 1450.1 }
  ],
  \"corrected\": true
}
";

/// As much as the real one takes unless the user chooses something else.
const LIMIT: u64 = 500_000_000;

/// A directory of its own for every backend, removed together with it.
#[derive(Debug, Default)]
pub(crate) struct Files {
    directory: OnceLock<PathBuf>,
    kept: Mutex<Kept>,
}

/// The sizes are those that the attachments tell, not those of the stand-ins.
#[derive(Debug)]
struct Kept {
    sizes: BTreeMap<AttachmentId, (u64, PathBuf)>,
    limit: u64,
}

impl Default for Kept {
    fn default() -> Self {
        Self { sizes: BTreeMap::new(), limit: LIMIT }
    }
}

impl Files {
    pub(crate) fn has(&self, id: AttachmentId) -> bool {
        self.kept().sizes.contains_key(&id)
    }

    pub(crate) fn usage(&self) -> FileUse {
        let kept = self.kept();
        let bytes = kept.sizes.values().map(|(size, _)| size).sum();
        FileUse { files: kept.sizes.len(), bytes, limit: kept.limit }
    }

    /// The demo has no order of use, so everything goes if it is too much.
    pub(crate) fn set_limit(&self, bytes: u64) -> FileUse {
        self.kept().limit = bytes;
        if self.usage().bytes > bytes { self.forget() } else { self.usage() }
    }

    pub(crate) fn forget(&self) -> FileUse {
        for (_, path) in std::mem::take(&mut self.kept().sizes).into_values() {
            // One that is left behind goes with the directory.
            let _ = std::fs::remove_file(path);
        }
        self.usage()
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `added` is the user's own file, if this attachment was added during this run.
    pub(crate) fn get(
        &self,
        attachment: &Attachment,
        added: Option<PathBuf>,
        connected: bool,
    ) -> Result<PathBuf, BackendError> {
        if let Some(path) = added {
            return Ok(path);
        }
        // One directory per attachment, because names repeat.
        let directory = self.directory().join(attachment.id.0.to_string());
        let path = directory.join(attachment.name.replace(['/', '\0'], "_"));
        if path.exists() {
            return Ok(path);
        }
        if !connected {
            return Err(BackendError::Offline);
        }
        let content = match attachment.content_type.as_deref() {
            Some(kind) if kind.starts_with("image/") => PICTURE,
            Some("application/pdf") => DOCUMENT.as_bytes(),
            Some("text/csv") => b"depth_m,sound_speed_m_s\n0.5,1449.8\n1.0,1450.1\n1.5,1450.9\n",
            Some("application/json") => REPORT.as_bytes(),
            Some(kind) if kind.starts_with("text/") => NOTES.as_bytes(),
            _ => b"Stand-in for a demo attachment.\n",
        };
        let write = || -> io::Result<()> {
            std::fs::create_dir_all(&directory)?;
            std::fs::write(&path, content)
        };
        write().map_err(|error| BackendError::Storage(error.to_string()))?;
        let size = attachment.size.unwrap_or(content.len() as u64);
        self.kept().sizes.insert(attachment.id, (size, path.clone()));
        Ok(path)
    }

    /// Pasted content. The demo keeps it until the backend goes away.
    pub(crate) fn keep(&self, name: &str, bytes: &[u8]) -> Result<PathBuf, BackendError> {
        static NUMBER: AtomicU64 = AtomicU64::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let directory = self.directory().join("pasted").join(number.to_string());
        let path = directory.join(model::safe_file_name(name));
        std::fs::create_dir_all(&directory)
            .and_then(|()| std::fs::write(&path, bytes))
            .map_err(|error| BackendError::Storage(error.to_string()))?;
        Ok(path)
    }

    fn directory(&self) -> &PathBuf {
        static NUMBER: AtomicU64 = AtomicU64::new(0);
        self.directory.get_or_init(|| {
            let number = NUMBER.fetch_add(1, Ordering::Relaxed);
            let name = format!("shrike-demo-{}-{number}", std::process::id());
            std::env::temp_dir().join(name)
        })
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        if let Some(directory) = self.directory.get() {
            // Leftovers in the temporary directory do no harm.
            let _ = std::fs::remove_dir_all(directory);
        }
    }
}
