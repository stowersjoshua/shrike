//! Task files: `docs/tasks/<slug>.toml`. A file on main is an open task; landing deletes it.

use crate::glob;
use crate::repo;
use crate::report::{Problem, Res};
use crate::sh::{git, git_maybe};
use serde::Deserialize;
use std::collections::BTreeMap;

pub const DIR: &str = "docs/tasks";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub goal: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    pub owns: Vec<String>,
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default)]
    pub out_of_scope: Vec<String>,
    #[serde(default)]
    pub context: Vec<String>,
    /// Whether landing needs the approval of a reviewer other than the author.
    pub review: bool,
    #[serde(default)]
    pub notes: String,
}

impl Task {
    pub fn parse(path: &str, text: &str) -> Res<Self> {
        toml::from_str(text).map_err(|error| {
            Problem::new(
                format!("{path} is not a valid task: {error}"),
                "claims, scope checks and landing read this file",
                "use the fields goal, capabilities, owns, needs, out_of_scope, context, review, \
                 notes; `cargo xtask task new <slug>` prints a template",
            )
        })
    }

    /// Files anyone may touch besides their own: the lock file, the list of known words, and new
    /// decisions or lessons.
    pub fn allows(&self, slug: &str, path: &str, added: bool) -> bool {
        ["Cargo.lock", "typos.toml"].contains(&path)
            || path == file(slug)
            || (added && (path.starts_with("docs/adr/") || path.starts_with("docs/lessons/")))
            || self.owns.iter().any(|glob| glob::matches(glob, path))
    }

    /// A pair of patterns that could both match one file.
    pub fn clash<'a>(&'a self, other: &'a Task) -> Option<(&'a str, &'a str)> {
        self.owns.iter().find_map(|a| {
            other.owns.iter().find(|b| glob::overlap(a, b)).map(|b| (a.as_str(), b.as_str()))
        })
    }
}

pub fn file(slug: &str) -> String {
    format!("{DIR}/{slug}.toml")
}

/// The tasks in the working tree.
pub fn here() -> Res<BTreeMap<String, Task>> {
    let mut tasks = BTreeMap::new();
    for path in repo::all_files()? {
        if let Some(slug) = slug_of(&path) {
            tasks.insert(slug.to_owned(), Task::parse(&path, &repo::read(&path)?)?);
        }
    }
    Ok(tasks)
}

/// The tasks as of a commit. Workers cannot widen their own task, because this is main's copy.
pub fn at(rev: &str) -> Res<BTreeMap<String, Task>> {
    let mut tasks = BTreeMap::new();
    for path in git(&["ls-tree", "--name-only", rev, &format!("{DIR}/")])?.lines() {
        if let Some(slug) = slug_of(path) {
            let text = git(&["show", &format!("{rev}:{path}")])?;
            tasks.insert(slug.to_owned(), Task::parse(path, &text)?);
        }
    }
    Ok(tasks)
}

fn slug_of(path: &str) -> Option<&str> {
    path.strip_prefix(DIR)?.strip_prefix('/')?.strip_suffix(".toml")
}

/// Changed files outside the task's `owns`: up to a commit, or up to the working tree.
pub fn out_of_scope(slug: &str, task: &Task, base: &str, head: Option<&str>) -> Res<Vec<String>> {
    let mut args = vec!["diff", "--name-status", "--no-renames", base];
    args.extend(head);
    let mut changes = git(&args)?;
    if head.is_none() {
        for path in git(&["ls-files", "--others", "--exclude-standard"])?.lines() {
            changes.push_str(&format!("\nA\t{path}"));
        }
    }
    let changes = changes.lines().filter_map(|line| line.split_once('\t'));
    let outside = changes.filter(|(status, path)| !task.allows(slug, path, *status == "A"));
    Ok(outside.map(|(_, path)| path.to_owned()).collect())
}

pub fn scope_problem(slug: &str, outside: &[String]) -> Problem {
    Problem::new(
        format!("files outside `owns` of task {slug}: {}", outside.join(", ")),
        "tasks run at the same time, and edits to the same files collide or undo each other",
        format!(
            "undo them (git checkout {} -- <file>), or stop and ask the planner to widen `owns` \
             in {} on main",
            repo::MAIN,
            file(slug)
        ),
    )
}

/// Checks what a parser cannot: that everything a task points to exists.
pub fn check() -> Vec<Problem> {
    let tasks = match here() {
        Ok(tasks) => tasks,
        Err(problem) => return vec![problem],
    };
    let mut problems = Vec::new();
    for (slug, task) in &tasks {
        let path = file(slug);
        let mut bad = |what: String, fix: &str| {
            problems.push(Problem::new(
                format!("{path}: {what}"),
                "a worker starts from this file alone, so a wrong pointer costs a whole session",
                fix,
            ));
        };
        if !valid_slug(slug) {
            bad("the file name is not a slug".into(), "use lower-case letters, digits and hyphens");
        }
        if task.goal.trim().is_empty() || task.owns.is_empty() {
            bad("goal or owns is empty".into(), "say what will be true when it is done, and where");
        }
        for capability in &task.capabilities {
            if !std::path::Path::new(&crate::caps::file(capability)).is_file() {
                bad(
                    format!("unknown capability `{capability}`"),
                    "name a file in docs/capabilities",
                );
            }
        }
        for context in &task.context {
            if !std::path::Path::new(context).is_file() {
                bad(format!("context file {context} does not exist"), "correct or remove the path");
            }
        }
        for need in &task.needs {
            // A landed task has no file any more, but git remembers it.
            let landed = || git_maybe(&["log", "-1", "--format=%h", "--", &file(need)]);
            if !tasks.contains_key(need) && landed().unwrap_or_default().is_empty() {
                bad(format!("needs unknown task `{need}`"), "name an open or a landed task");
            }
        }
    }
    problems
}

pub fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && !slug.starts_with('-')
        && slug.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
