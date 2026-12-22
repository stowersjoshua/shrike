//! What git knows about this checkout: the base to compare with, changed files, the owner.

use crate::report::{Problem, Res};
use crate::sh::{git, git_maybe};
use std::collections::BTreeSet;
use std::path::Path;

pub const MAIN: &str = "origin/main";

/// Moves to the top of the checkout, so every path in the program is relative to it.
pub fn enter() -> Res<()> {
    let root = git(&["rev-parse", "--show-toplevel"])?;
    std::env::set_current_dir(&root).map_err(|error| {
        Problem::new(
            format!("cannot enter {root}: {error}"),
            "all paths are relative to the top of the checkout",
            "check that the directory exists and is readable",
        )
    })
}

/// The commit this work started from.
pub fn base() -> Res<String> {
    let main = if git_maybe(&["rev-parse", "--verify", "--quiet", MAIN]).is_some() {
        MAIN
    } else {
        "HEAD"
    };
    git(&["merge-base", main, "HEAD"])
}

/// Files that differ between `base` and the working tree, including new and deleted ones.
pub fn changed_files(base: &str) -> Res<BTreeSet<String>> {
    let tracked = git(&["diff", "--name-only", "--no-renames", base])?;
    let new = git(&["ls-files", "--others", "--exclude-standard"])?;
    Ok(tracked.lines().chain(new.lines()).map(str::to_owned).collect())
}

/// Every file that is, or could be, committed.
pub fn all_files() -> Res<Vec<String>> {
    let list = git(&["ls-files", "--cached", "--others", "--exclude-standard"])?;
    Ok(list.lines().filter(|path| Path::new(path).is_file()).map(str::to_owned).collect())
}

pub fn read(path: &str) -> Res<String> {
    std::fs::read_to_string(path).map_err(|error| {
        Problem::new(
            format!("cannot read {path}: {error}"),
            "a check needs this file",
            "restore it from git, or correct the path",
        )
    })
}

pub fn write(path: &str, text: &str) -> Res<()> {
    std::fs::write(path, text).map_err(|error| {
        Problem::new(
            format!("cannot write {path}: {error}"),
            "the command stores its result there",
            "check that the directory exists and is writable",
        )
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    pub email: String,
}

impl Person {
    /// Parses `Name <address>`, ignoring the date git may append.
    pub fn parse(ident: &str) -> Option<Self> {
        let (name, rest) = ident.split_once('<')?;
        let (email, _) = rest.split_once('>')?;
        Some(Self { name: name.trim().to_owned(), email: email.to_owned() })
    }
}

/// The owner is whoever made the first commit, so the address is written down nowhere.
pub fn owner() -> Res<Person> {
    let roots = git(&["log", "--max-parents=0", "--format=%an <%ae>", "HEAD"])?;
    roots.lines().last().and_then(Person::parse).ok_or_else(|| {
        Problem::new(
            "the repository has no first commit to read the owner from",
            "authorship is compared with the first commit",
            "fetch the full history: git fetch --unshallow",
        )
    })
}

/// The task this checkout works on: from the branch, its upstream, or the landing commit.
pub fn current_task() -> Option<String> {
    let branch = git_maybe(&["symbolic-ref", "--short", "--quiet", "HEAD"]).unwrap_or_default();
    if let Some(slug) = branch.strip_prefix("task/") {
        return Some(slug.to_owned());
    }
    let upstream = git_maybe(&["rev-parse", "--abbrev-ref", "@{upstream}"]).unwrap_or_default();
    if let Some(slug) = upstream.strip_prefix("origin/task/") {
        return Some(slug.to_owned());
    }
    // A commit on main names a task that is finished, not the one worked on here.
    if git_maybe(&["merge-base", "--is-ancestor", "HEAD", MAIN]).is_some() {
        return None;
    }
    let message = git_maybe(&["log", "-1", "--format=%B"])?;
    crate::commits::trailer(&message, "Task")
}
