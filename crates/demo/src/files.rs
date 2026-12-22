//! Local copies of attachments. The demo has no real files, so it writes small stand-ins.

use std::io;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use model::{Attachment, BackendError};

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

/// A directory of its own for every backend, removed together with it.
#[derive(Debug, Default)]
pub(crate) struct Files(OnceLock<PathBuf>);

impl Files {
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
            _ => b"Stand-in for a demo attachment.\n",
        };
        let write = || -> io::Result<()> {
            std::fs::create_dir_all(&directory)?;
            std::fs::write(&path, content)
        };
        write().map_err(|error| BackendError::Storage(error.to_string()))?;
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
        self.0.get_or_init(|| {
            let number = NUMBER.fetch_add(1, Ordering::Relaxed);
            let name = format!("wrike-client-demo-{}-{number}", std::process::id());
            std::env::temp_dir().join(name)
        })
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        if let Some(directory) = self.0.get() {
            // Leftovers in the temporary directory do no harm.
            let _ = std::fs::remove_dir_all(directory);
        }
    }
}
