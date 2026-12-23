//! Words that the user has added, in a list that other programs share by way of Enchant.
//!
//! It has one word in a line. Enchant locks the file while it reads or writes, and so does this.

use std::collections::HashSet;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use crate::words::in_one_form;

/// Tells whether a file changed: when it did last, in seconds and nanoseconds, and its size.
type Stamp = (i64, i64, u64);

#[derive(Debug, Default)]
pub(crate) struct Learned {
    path: PathBuf,
    words: HashSet<String>,
    /// `None` if there was no file.
    seen: Option<Stamp>,
}

fn stamp(path: &Path) -> Option<Stamp> {
    let data = std::fs::metadata(path).ok()?;
    Some((data.mtime(), data.mtime_nsec(), data.size()))
}

impl Learned {
    pub fn new(folder: &Path, tag: &str) -> Self {
        Self { path: folder.join(format!("{tag}.dic")), ..Self::default() }
    }

    /// Reads the list again if somebody changed it. Cheap if not.
    pub fn refresh(&mut self) {
        let now = stamp(&self.path);
        if now == self.seen {
            return;
        }
        self.seen = now;
        let mut bytes = Vec::new();
        if now.is_some()
            && let Err(_unreadable) = File::open(&self.path).and_then(|mut file| {
                // Some file systems have no locks, and then nobody else has them either.
                let _ = file.lock_shared();
                file.read_to_end(&mut bytes)
            })
        {
            return;
        }
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        let lines = bytes.split(|byte| *byte == b'\n').filter_map(|line| {
            let line = std::str::from_utf8(line).ok()?.trim_end();
            (!line.is_empty() && !line.starts_with('#')).then(|| in_one_form(line).into_owned())
        });
        self.words = lines.collect();
    }

    /// The same rules as Enchant's: what was added with a small letter may begin a sentence.
    pub fn has(&self, word: &str) -> bool {
        self.words.contains(word)
            || (word.starts_with(char::is_uppercase) && self.words.contains(&word.to_lowercase()))
    }

    /// Adds a line to the end of the file.
    pub fn add(&mut self, word: &str) -> io::Result<()> {
        let word = in_one_form(word.trim()).into_owned();
        if word.is_empty() || word.starts_with('#') || word.contains(char::is_control) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "this is not a word"));
        }
        self.refresh();
        if self.words.contains(&word) {
            return Ok(());
        }
        if let Some(folder) = self.path.parent() {
            DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
        }
        let mut file = OpenOptions::new().read(true).append(true).create(true).open(&self.path)?;
        let _ = file.lock();
        let mut line = String::new();
        if file.seek(SeekFrom::End(0))? > 0 {
            let mut last = [0];
            file.seek(SeekFrom::End(-1))?;
            file.read_exact(&mut last)?;
            if last != *b"\n" {
                line.push('\n');
            }
        }
        line.push_str(&word);
        line.push('\n');
        // At once, so that a program that knows no locks sees no half line.
        file.write_all(line.as_bytes())?;
        drop(file);
        self.refresh();
        // A clock that is too coarse may have hidden the change.
        self.words.insert(word);
        Ok(())
    }
}
