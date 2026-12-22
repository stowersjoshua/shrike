//! Claiming tasks. The remote branch `task/<slug>` is the claim, so two machines cannot both have it.

use crate::commits::work_commits;
use crate::repo::{self, MAIN};
use crate::report::{Problem, Res};
use crate::sh::{git, git_maybe, run};
use crate::tasks::{self, Task};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn command(args: &[String]) -> Res<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["new", slug, rest @ ..] => new(slug, rest),
        ["next"] => next(),
        ["claim", slug] => claim(slug),
        ["release", rest @ ..] => release(rest),
        _ => Err(Problem::new(
            format!("unknown arguments: task {}", args.join(" ")),
            "tasks are created, listed, claimed and released with this command",
            "use: task new <slug> [goal] | next | claim <slug> | \
             release [slug] [--blocked \"<reason>\" | --discard]",
        )),
    }
}

/// The state of all tasks: files on main plus branches on the server.
#[derive(Debug)]
pub struct Board {
    pub tasks: BTreeMap<String, Task>,
    /// Slug to the commit its branch points to.
    pub claimed: BTreeMap<String, String>,
    pub blocked: BTreeMap<String, String>,
}

impl Board {
    pub fn fetch() -> Res<Self> {
        git(&[
            "fetch",
            "--quiet",
            "--prune",
            "origin",
            "+refs/heads/main:refs/remotes/origin/main",
            "+refs/heads/task/*:refs/remotes/origin/task/*",
            "+refs/heads/blocked/*:refs/remotes/origin/blocked/*",
        ])?;
        Self::known()
    }

    /// The same from the last fetch, without network.
    pub fn known() -> Res<Self> {
        let branches = |kind: &str| -> Res<BTreeMap<String, String>> {
            let prefix = format!("refs/remotes/origin/{kind}/");
            let list = git(&["for-each-ref", "--format=%(objectname) %(refname)", &prefix])?;
            let entry = |line: &str| {
                let (commit, name) = line.split_once(' ')?;
                Some((name.strip_prefix(&prefix)?.to_owned(), commit.to_owned()))
            };
            Ok(list.lines().filter_map(entry).collect())
        };
        Ok(Self {
            tasks: tasks::at(MAIN)?,
            claimed: branches("task")?,
            blocked: branches("blocked")?,
        })
    }

    /// Why a task cannot be started now, or `None`.
    pub fn obstacle(&self, slug: &str, task: &Task) -> Option<String> {
        if self.claimed.contains_key(slug) {
            return Some("claimed".into());
        }
        if let Some(commit) = self.blocked.get(slug) {
            return Some(format!("blocked: {}", reason(commit)));
        }
        let open: Vec<&str> =
            task.needs.iter().filter(|n| self.tasks.contains_key(*n)).map(String::as_str).collect();
        if !open.is_empty() {
            return Some(format!("needs {}", open.join(", ")));
        }
        self.claimed.keys().find_map(|other| {
            let (a, b) = task.clash(self.tasks.get(other)?)?;
            Some(format!("shares files with claimed task {other}: {a} and {b}"))
        })
    }
}

/// The body of a commit on a blocked branch.
fn reason(commit: &str) -> String {
    git_maybe(&["log", "-1", "--format=%b", commit]).unwrap_or_default().trim().replace('\n', " ")
}

fn new(slug: &str, goal: &[&str]) -> Res<()> {
    let path = tasks::file(slug);
    if !tasks::valid_slug(slug) || std::path::Path::new(&path).exists() {
        return Err(Problem::new(
            format!("cannot create {path}"),
            "each task has its own file, named after its branch",
            "choose an unused name of lower-case letters, digits and hyphens",
        ));
    }
    let goal =
        if goal.is_empty() { "What is true when this is done".into() } else { goal.join(" ") };
    let goal = toml::Value::String(goal);
    repo::write(
        &path,
        &format!(
            "goal = {goal}\ncapabilities = []\nowns = [\"crates/CHANGE-ME/**\"]\nneeds = []\n\
             out_of_scope = []\ncontext = []\nreview = false\n"
        ),
    )?;
    println!(
        "wrote {path}\nEdit it, run `cargo xtask check docs`, and land it as `docs(plan): …`."
    );
    Ok(())
}

fn next() -> Res<()> {
    let board = Board::fetch()?;
    let (mut ready, mut waiting) = (Vec::new(), Vec::new());
    for (slug, task) in &board.tasks {
        match board.obstacle(slug, task) {
            None => ready.push(format!("  {slug:<16} {}", task.goal)),
            Some(obstacle) => waiting.push(format!("  {slug:<16} {obstacle}")),
        }
    }
    println!("ready ({}): claim with `cargo xtask task claim <slug>`", ready.len());
    println!("{}", ready.join("\n"));
    println!("not ready ({}):\n{}", waiting.len(), waiting.join("\n"));
    Ok(())
}

fn claim(slug: &str) -> Res<()> {
    let refuse = |what: String, fix: String| {
        Problem::new(
            what,
            "one task has one worker, so work is neither repeated nor overwritten",
            fix,
        )
    };
    let board = Board::fetch()?;
    let Some(task) = board.tasks.get(slug) else {
        return Err(refuse(
            format!("there is no open task `{slug}` on main"),
            "pick one from `cargo xtask task next`".into(),
        ));
    };
    if let Some(obstacle) = board.obstacle(slug, task) {
        return Err(refuse(
            format!("{slug} cannot be claimed: {obstacle}"),
            "pick another from `cargo xtask task next`, or wait".into(),
        ));
    }
    let branch = format!("task/{slug}");
    if git_maybe(&["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_some() {
        return Err(refuse(
            format!("a local branch {branch} already exists"),
            format!("it may hold unfinished work; look at it, then rename or delete it: {branch}"),
        ));
    }
    require_clean("claiming switches to a new branch")?;

    // Two machines pushing the same commit would both succeed, so the claim must be unique.
    let message = format!(
        "chore(tasks): claim {slug}\n\nClaim {}-{}.",
        now()?.as_nanos(),
        std::process::id()
    );
    // Read once: a fetch in another worktree can move origin/main between two uses.
    let main = git(&["rev-parse", MAIN])?;
    let commit = git(&["commit-tree", &format!("{main}^{{tree}}"), "-p", &main, "-m", &message])?;
    // An empty expected value means "only if the branch does not exist yet".
    let lease = format!("--force-with-lease=refs/heads/{branch}:");
    let push = run(
        "git",
        &["push", "--quiet", &lease, "origin", &format!("{commit}:refs/heads/{branch}")],
    )?;
    if !push.ok {
        return Err(refuse(
            format!("could not claim {slug}: {}", push.stderr.trim()),
            "if it says `stale info`, someone else was faster: run `cargo xtask task next`".into(),
        ));
    }
    git(&[
        "fetch",
        "--quiet",
        "origin",
        &format!("+refs/heads/{branch}:refs/remotes/origin/{branch}"),
    ])?;
    git(&["switch", "--quiet", "--create", &branch, "--track", &format!("origin/{branch}")])?;
    println!("claimed {slug}; now on {branch}\n");
    crate::brief::show()
}

fn release(args: &[&str]) -> Res<()> {
    let (slug, args) = match args {
        [slug, rest @ ..] if !slug.starts_with("--") => (Some((*slug).to_owned()), rest),
        _ => (repo::current_task(), args),
    };
    let usage = || {
        Problem::new(
            "release needs a task and valid options",
            "a release either keeps the work with a reason, or drops it on purpose",
            "use: task release [slug] [--blocked \"<reason>\" | --discard]",
        )
    };
    let slug = slug.ok_or_else(usage)?;
    let board = Board::fetch()?;
    let Some(old) = board.claimed.get(&slug) else {
        return Err(Problem::new(
            format!("{slug} is not claimed"),
            "a claim is the branch on the server; there is none",
            "nothing to do; `cargo xtask task next` shows the state of all tasks",
        ));
    };
    let branch = format!("refs/heads/task/{slug}");
    let lease = format!("--force-with-lease={branch}:{old}");
    let delete = format!(":{branch}");
    let base = git(&["merge-base", MAIN, old])?;
    match args {
        ["--blocked", reason] if !reason.trim().is_empty() => {
            let local = format!("refs/heads/task/{slug}");
            if let Some(ahead) = git_maybe(&["rev-list", "--count", &format!("{old}..{local}")])
                && ahead != "0"
            {
                return Err(Problem::new(
                    format!("{ahead} commits of {slug} are not pushed"),
                    "a blocked task keeps its work on the server for whoever continues",
                    "git push, then release again",
                ));
            }
            let message = format!("chore(tasks): block {slug}\n\n{reason}");
            let commit =
                git(&["commit-tree", &format!("{old}^{{tree}}"), "-p", old, "-m", &message])?;
            let keep = format!("+{commit}:refs/heads/blocked/{slug}");
            git(&["push", "--quiet", "--atomic", &lease, "origin", &keep, &delete])?;
            println!("released {slug}; the work and the reason are on branch blocked/{slug}");
            println!("The planner deletes that branch when the task can start again.");
        }
        [] if !work_commits(&base, old)?.is_empty() => {
            return Err(Problem::new(
                format!("{slug} has commits that did not land"),
                "releasing deletes the branch on the server",
                "keep them with --blocked \"<reason>\", or drop them with --discard",
            ));
        }
        [] | ["--discard"] => {
            git(&["push", "--quiet", &lease, "origin", &delete])?;
            println!("released {slug}");
        }
        _ => return Err(usage()),
    }
    Ok(())
}

pub fn require_clean(why: &str) -> Res<()> {
    let status = git(&["status", "--porcelain"])?;
    if status.is_empty() {
        return Ok(());
    }
    Err(Problem::new(
        format!("there are uncommitted files:\n{status}"),
        why,
        "commit or delete them",
    ))
}

/// Time since 1970. The only clock in this program.
#[expect(
    clippy::disallowed_methods,
    reason = "claims age in real time; there is nothing to inject"
)]
pub fn now() -> Res<std::time::Duration> {
    SystemTime::now().duration_since(UNIX_EPOCH).map_err(|error| {
        Problem::new(
            format!("the clock is wrong: {error}"),
            "claims expire by time",
            "set the clock",
        )
    })
}
