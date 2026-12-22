//! Checks of [`Backend::keep_file`].

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use super::{Probe, ok, wait};
use crate::{Backend, Edit};

/// Makes one test per check of [`Backend::keep_file`], for backends that have files. Used like
/// [`conformance_tests`](crate::conformance_tests), in a module of its own.
#[macro_export]
macro_rules! conformance_file_tests {
    ($make:expr) => {
        $crate::conformance_tests! { @each $make;
            kept_files_can_be_attached,
            kept_files_have_safe_names,
        }
    };
}

/// Pasted content becomes a file, and then an attachment that can be opened again.
pub fn kept_files_can_be_attached(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let id = probe.create(probe.new_task("Task"));
    let keep = |bytes: &[u8]| {
        ok(wait(probe.backend.keep_file("Pasted.png".to_owned(), bytes.to_vec())), "keep_file")
    };
    let [first, second] = [keep(b"first"), keep(b"second")];
    let read = |path: &Path| match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => panic!("a kept file cannot be read: {error}"),
    };
    assert_eq!(read(&first), b"first", "a second file of the same name replaced the first");
    assert_eq!(read(&second), b"second");

    // Attaching it comes last, because from then on it may be sent and deleted at any time.
    probe.submit(vec![Edit::AddAttachment { task: id, path: first }]);
    let files = probe.detail(id).attachments;
    let [file] = &files[..] else { panic!("one file was attached, but there are {files:?}") };
    assert_eq!(file.name, "Pasted.png", "people see the name that was given");
    let path = ok(wait(probe.backend.attachment_file(file.id)), "attachment_file");
    assert_eq!(read(&path), b"first", "the attachment is the kept file");
}

/// A name comes from another program, so it can be anything.
pub fn kept_files_have_safe_names(backend: Arc<dyn Backend>) {
    let keep = |name: &str| {
        let path = ok(wait(backend.keep_file(name.to_owned(), b"x".to_vec())), name);
        assert!(path.is_file(), "{name:?} is not a file");
        path
    };
    let folders: BTreeSet<_> = ["../../outside.txt", "/outside.txt", "a/b\0c\n.txt"]
        .into_iter()
        .map(|name| {
            let path = keep(name);
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            assert!(name.ends_with(".txt"), "the ending decides how it is opened: {name:?}");
            assert!(!name.contains(char::is_control), "{name:?}");
            // Next to each other, or each in a folder of its own.
            path.ancestors().nth(2).map(Path::to_owned)
        })
        .collect();
    assert_eq!(folders.len(), 1, "a name chose where the file went: {folders:?}");
    for name in ["", ".", "..", "/"] {
        assert!(keep(name).file_name().is_some());
    }
    let long = keep(&format!("{}.png", "ü".repeat(400)));
    assert_eq!(long.extension().and_then(|e| e.to_str()), Some("png"));
}
