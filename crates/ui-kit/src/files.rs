//! Files on tasks: what kind they are, getting them here, and handing them to other programs.

use std::future::{Future, poll_fn};
use std::path::PathBuf;
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};
use model::{Attachment, AttachmentId, Backend, BackendError, DownloadProgress};

use crate::format::file_size;

/// Text files above this size are for other programs.
pub const LARGEST_TEXT: u64 = 2_000_000;

/// What takes less time than this shows no progress, because it would only flicker.
const PATIENCE: Duration = Duration::from_millis(500);

/// Who can show a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Picture,
    Text,
    /// A program of the desktop.
    Other,
}

const PICTURES: [&str; 15] = [
    "png", "jpg", "jpeg", "jpe", "gif", "webp", "svg", "bmp", "tif", "tiff", "avif", "heic",
    "heif", "jxl", "ico",
];

const TEXTS: [&str; 73] = [
    "txt",
    "text",
    "md",
    "markdown",
    "json",
    "jsonl",
    "csv",
    "tsv",
    "log",
    "xml",
    "html",
    "htm",
    "css",
    "scss",
    "less",
    "js",
    "mjs",
    "cjs",
    "jsx",
    "ts",
    "tsx",
    "vue",
    "svelte",
    "py",
    "rs",
    "c",
    "h",
    "cc",
    "cpp",
    "cxx",
    "hpp",
    "cs",
    "java",
    "kt",
    "kts",
    "go",
    "rb",
    "php",
    "pl",
    "lua",
    "r",
    "swift",
    "scala",
    "dart",
    "m",
    "sh",
    "bash",
    "zsh",
    "fish",
    "ps1",
    "bat",
    "cmd",
    "sql",
    "toml",
    "yaml",
    "yml",
    "ini",
    "cfg",
    "conf",
    "properties",
    "env",
    "gradle",
    "cmake",
    "tex",
    "bib",
    "rst",
    "adoc",
    "org",
    "diff",
    "patch",
    "srt",
    "vtt",
    "po",
];

/// Kinds that are text although their name does not begin with `text/`.
const TEXT_TYPES: [&str; 9] = [
    "application/json",
    "application/xml",
    "application/yaml",
    "application/x-yaml",
    "application/toml",
    "application/javascript",
    "application/sql",
    "application/x-sh",
    "application/x-shellscript",
];

/// Lower case, and without what follows a semicolon.
fn content_type(file: &Attachment) -> String {
    let kind = file.content_type.as_deref().unwrap_or_default();
    kind.split(';').next().unwrap_or_default().trim().to_ascii_lowercase()
}

fn ending(file: &Attachment) -> String {
    file.name.rsplit_once('.').map(|(_, ending)| ending.to_lowercase()).unwrap_or_default()
}

/// By its name, and by what Wrike says about it if the name tells nothing.
pub fn file_kind(file: &Attachment) -> FileKind {
    let (kind, ending) = (content_type(file), ending(file));
    if kind.starts_with("video/") || kind.starts_with("audio/") {
        // A film can end in `.ts` as well.
        return FileKind::Other;
    }
    if PICTURES.contains(&ending.as_str()) {
        return FileKind::Picture;
    }
    if TEXTS.contains(&ending.as_str()) {
        return FileKind::Text;
    }
    let is_rich = ending == "rtf" || kind.ends_with("rtf") || kind.ends_with("richtext");
    let picture = kind.strip_prefix("image/").map(|name| name.trim_end_matches("+xml"));
    match picture {
        Some(name) if PICTURES.contains(&name) => FileKind::Picture,
        None if !is_rich && (kind.starts_with("text/") || TEXT_TYPES.contains(&kind.as_str())) => {
            FileKind::Text
        }
        _ => FileKind::Other,
    }
}

/// Whether the application shows it itself, as far as that can be told without having it.
pub fn is_shown_inside(file: &Attachment) -> bool {
    match file_kind(file) {
        FileKind::Picture => true,
        FileKind::Text => file.size.is_none_or(|size| size <= LARGEST_TEXT),
        FileKind::Other => false,
    }
}

/// The icon for a file of this kind.
pub fn file_icon(file: &Attachment) -> &'static str {
    let kind = content_type(file);
    match ending(file).as_str() {
        "zip" | "7z" | "tar" | "gz" | "xz" | "rar" => "package-x-generic-symbolic",
        "xlsx" | "xls" | "ods" | "csv" => "x-office-spreadsheet-symbolic",
        "pptx" | "ppt" | "odp" => "x-office-presentation-symbolic",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" => "image-x-generic-symbolic",
        _ if kind.starts_with("image/") => "image-x-generic-symbolic",
        _ if kind.starts_with("video/") => "video-x-generic-symbolic",
        _ if kind.starts_with("audio/") => "audio-x-generic-symbolic",
        _ => "x-office-document-symbolic",
    }
}

/// Waits for `work`, and calls `slow` once if that takes long enough to be noticed.
pub async fn patiently<T>(work: impl Future<Output = T>, slow: impl FnOnce()) -> T {
    let mut work = pin!(work);
    let mut timer = pin!(glib::timeout_future(PATIENCE));
    let mut slow = Some(slow);
    poll_fn(|context| {
        if let Poll::Ready(done) = work.as_mut().poll(context) {
            return Poll::Ready(done);
        }
        if slow.is_some()
            && timer.as_mut().poll(context).is_ready()
            && let Some(slow) = slow.take()
        {
            slow();
        }
        Poll::Pending
    })
    .await
}

/// Gets the local copy of a file. If that takes a while, `show` is told how far it is, again and
/// again, and `None` as long as nobody knows. Dropping the future gives the download up.
pub fn download(
    backend: &Arc<dyn Backend>,
    file: AttachmentId,
    show: impl Fn(Option<DownloadProgress>),
) -> impl Future<Output = Result<PathBuf, BackendError>> {
    let mut reply = backend.attachment_file(file);
    let progress = backend.attachment_progress(file);
    async move {
        let mut watch = pin!(async {
            glib::timeout_future(PATIENCE).await;
            show(progress.try_recv().ok());
            while let Ok(now) = progress.recv().await {
                show(Some(now));
            }
            std::future::pending::<()>().await;
        });
        poll_fn(|context| {
            if let Poll::Ready(done) = reply.as_mut().poll(context) {
                return Poll::Ready(done);
            }
            let _never_ends = watch.as_mut().poll(context);
            Poll::Pending
        })
        .await
    }
}

/// "3.2 MB of 9.7 MB", or what is known of it.
pub fn progress_text(progress: Option<DownloadProgress>) -> String {
    match progress {
        Some(DownloadProgress { done, total: Some(total) }) => {
            format!("{} of {}", file_size(done), file_size(total))
        }
        Some(DownloadProgress { done, total: None }) => format!("{} so far", file_size(done)),
        None => "Waiting for the file…".to_owned(),
    }
}

/// Shows it in a bar. Without a total, the bar only moves on.
pub fn show_progress(bar: &gtk::ProgressBar, progress: Option<DownloadProgress>) {
    match progress {
        Some(DownloadProgress { done, total: Some(total) }) if total > 0 => {
            bar.set_fraction((done as f64 / total as f64).clamp(0.0, 1.0));
        }
        _ => bar.pulse(),
    }
}

/// Why a file did not come, and what to do next.
pub fn file_trouble(error: &BackendError) -> (&'static str, String) {
    match error {
        BackendError::Offline => (
            "No connection to Wrike",
            "This file is not on this computer yet. Try again when you are online.".to_owned(),
        ),
        BackendError::NotFound => (
            "This file is gone",
            "It was deleted in Wrike, or you may no longer see it. Ask whoever added it."
                .to_owned(),
        ),
        // These texts are made for the user and say what to do.
        BackendError::Invalid(why) => ("Could not get the file", why.clone()),
        BackendError::Storage(why) => (
            "Could not keep the file on this computer",
            format!("{why}. Check that there is space on the disk, then try again."),
        ),
    }
}

/// Opens a file with the program that the desktop has for it. The error is for the user.
pub async fn open_outside(path: PathBuf, window: Option<gtk::Window>) -> Result<(), String> {
    let file = gio::File::for_path(path);
    match gtk::FileLauncher::new(Some(&file)).launch_future(window.as_ref()).await {
        Err(error) if !is_given_up(&error) => Err(format!(
            "No application could open it: {}. Save it, and open it from there.",
            error.message().trim_end_matches('.')
        )),
        _ => Ok(()),
    }
}

/// Asks where to save a file with this name. `None` if the user changed their mind.
pub async fn ask_where_to_save(
    name: &str,
    window: Option<gtk::Window>,
) -> Result<Option<gio::File>, String> {
    let dialog = gtk::FileDialog::builder().initial_name(name).build();
    match dialog.save_future(window.as_ref()).await {
        Ok(target) => Ok(Some(target)),
        Err(error) if is_given_up(&error) => Ok(None),
        Err(error) => Err(error.message().to_owned()),
    }
}

/// Copies a file to the place that the user chose. The error is for the user.
pub async fn save_copy(path: PathBuf, target: &gio::File) -> Result<(), String> {
    let (copied, _) = gio::File::for_path(path).copy_future(
        target,
        gio::FileCopyFlags::OVERWRITE,
        glib::Priority::DEFAULT,
    );
    copied.await.map_err(|error| {
        format!(
            "Could not save it: {}. Choose another place.",
            error.message().trim_end_matches('.')
        )
    })
}

/// Closing a dialog is not an error.
pub fn is_given_up(error: &glib::Error) -> bool {
    error.kind::<gtk::DialogError>().is_some_and(|kind| kind != gtk::DialogError::Failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::SyncState;

    fn file(name: &str, content_type: Option<&str>, size: Option<u64>) -> Attachment {
        Attachment {
            id: AttachmentId(1),
            name: name.to_owned(),
            content_type: content_type.map(str::to_owned),
            size,
            author: None,
            created: jiff::Timestamp::UNIX_EPOCH,
            version: 1,
            sync: SyncState::Synced,
        }
    }

    #[test]
    fn files_are_told_apart_by_name_and_type() {
        for (name, content_type, wanted) in [
            ("a.PNG", None, FileKind::Picture),
            ("scan", Some("image/jpeg"), FileKind::Picture),
            ("logo", Some("image/svg+xml"), FileKind::Picture),
            ("layers", Some("image/vnd.adobe.photoshop"), FileKind::Other),
            ("notes.txt", Some("application/octet-stream"), FileKind::Text),
            ("sheet.csv", Some("application/vnd.ms-excel"), FileKind::Text),
            ("README", Some("text/plain; charset=utf-8"), FileKind::Text),
            ("report", Some("application/json"), FileKind::Text),
            ("page.html", Some("text/html"), FileKind::Text),
            ("letter.rtf", Some("text/rtf"), FileKind::Other),
            ("film.ts", Some("video/mp2t"), FileKind::Other),
            ("manual.pdf", Some("application/pdf"), FileKind::Other),
            ("unknown", None, FileKind::Other),
        ] {
            assert_eq!(file_kind(&file(name, content_type, None)), wanted, "{name}");
        }
        assert!(is_shown_inside(&file("a.log", None, Some(2_000_000))));
        assert!(!is_shown_inside(&file("a.log", None, Some(2_000_001))));
        assert!(is_shown_inside(&file("a.png", None, Some(20_000_000))));
    }

    #[test]
    fn progress_says_what_is_known() {
        let at = |done, total| Some(DownloadProgress { done, total });
        assert_eq!(progress_text(at(3_200_000, Some(9_730_004))), "3.2 MB of 9.7 MB");
        assert_eq!(progress_text(at(3_200_000, None)), "3.2 MB so far");
        assert_eq!(progress_text(None), "Waiting for the file…");
    }
}
