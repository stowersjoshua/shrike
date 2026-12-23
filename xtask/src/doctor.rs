//! `setup` prepares a checkout; `doctor` says what is missing on this machine.

use crate::repo;
use crate::report::{Problem, Res, finish};
use crate::sh::{git, git_maybe, in_container, run, run_visible};
use std::path::Path;

const HOOKS: &str = ".githooks";
const MIN_FREE_GIB: u64 = 15;
const WATCHES: &str = "/proc/sys/fs/inotify/max_user_instances";
const MIN_WATCHES: u32 = 512;

pub fn setup() -> Res<bool> {
    if in_container() {
        return Err(Problem::new(
            "setup runs on the host, not in ./dev/run",
            "it configures git and builds the image",
            "cargo xtask setup",
        ));
    }
    // One setting for all worktrees; git resolves the path in each of them.
    git(&["config", "core.hooksPath", HOOKS])?;
    println!("hooks: {HOOKS}");
    if !run_visible("./dev/run", &["true"], &[])? {
        return Err(Problem::new(
            "the image could not be built",
            "everything that compiles runs in it",
            "read the output above; podman or docker and network access are needed",
        ));
    }
    println!("image: ready");
    doctor()
}

pub fn doctor() -> Res<bool> {
    let mut problems = Vec::new();
    if git_maybe(&["config", "core.hooksPath"]).as_deref() != Some(HOOKS) {
        problems.push(Problem::new(
            "the git hooks are not active",
            "wrong messages and credits would only be found when landing",
            "cargo xtask setup",
        ));
    }
    identity(&mut problems)?;
    shadowing(&mut problems);
    tools(&mut problems);
    disk(&mut problems)?;
    watches(&mut problems);
    if problems.is_empty() {
        println!("everything needed is here");
    }
    Ok(finish(&problems))
}

fn identity(problems: &mut Vec<Problem>) -> Res<()> {
    let owner = repo::owner()?;
    let ident = git_maybe(&["var", "GIT_AUTHOR_IDENT"]).unwrap_or_default();
    if repo::Person::parse(&ident).as_ref() != Some(&owner) {
        problems.push(Problem::new(
            "git would commit as someone other than the owner",
            "every commit must have the identity of the first one",
            "git config user.name \"$(git log --max-parents=0 --format=%an)\"\n\
             git config user.email \"$(git log --max-parents=0 --format=%ae)\"",
        ));
    }
    Ok(())
}

/// Claude Code ignores AGENTS.md if it finds one of these here or in any directory above.
fn shadowing(problems: &mut Vec<Problem>) {
    let here = std::env::current_dir().unwrap_or_default();
    for dir in here.ancestors() {
        for name in ["CLAUDE.md", "CLAUDE.local.md"] {
            let path = dir.join(name);
            if path.is_file() {
                problems.push(Problem::new(
                    format!("{} exists", path.display()),
                    "Claude Code then does not read AGENTS.md",
                    "move its content to AGENTS.md, or to ~/.claude/CLAUDE.md if it is personal",
                ));
            }
        }
    }
}

/// Every window that a test opens needs one, and a desktop alone has dozens.
fn watches(problems: &mut Vec<Problem>) {
    let limit = std::fs::read_to_string(WATCHES).ok().and_then(|text| text.trim().parse().ok());
    if let Some(limit) = limit.filter(|limit: &u32| *limit < MIN_WATCHES) {
        problems.push(Problem::new(
            format!("Linux allows only {limit} file watches for each user"),
            "window tests wait for a free one, and fail if there is none for long",
            "echo fs.inotify.max_user_instances=1024 | sudo tee /etc/sysctl.d/60-inotify.conf\n\
             sudo sysctl --system",
        ));
    }
}

fn tools(problems: &mut Vec<Problem>) {
    let engine = ["podman", "docker"].iter().any(|e| run(e, &["--version"]).is_ok_and(|o| o.ok));
    if !engine {
        problems.push(Problem::new(
            "neither podman nor docker is installed",
            "everything that compiles runs in a container",
            "sudo dnf install podman",
        ));
    }
    if !run("gh", &["auth", "status"]).is_ok_and(|out| out.ok) {
        problems.push(Problem::new(
            "gh is missing or not signed in",
            "land reads the pull request and its reviews",
            "install gh, then: gh auth login",
        ));
    }
    // Older versions do not know `git merge-tree --write-tree --name-only`.
    minimum(problems, "git", [2, 40, 0], "land builds the squashed commit with git merge-tree");
    if run("claude", &["--version"]).is_ok() {
        minimum(problems, "claude", [2, 1, 281], "older versions do not read AGENTS.md");
    }
}

fn minimum(problems: &mut Vec<Problem>, program: &str, least: [u32; 3], why: &str) {
    let found = run(program, &["--version"]).map(|out| out.stdout).unwrap_or_default();
    if version(&found).is_none_or(|version| version < least) {
        let [a, b, c] = least;
        problems.push(Problem::new(
            format!("{program} is {}, not at least {a}.{b}.{c}", found.trim()),
            why,
            format!("update {program}"),
        ));
    }
}

/// The first `1.2.3` in a program's version text.
fn version(text: &str) -> Option<[u32; 3]> {
    text.split_whitespace().find_map(|word| {
        let mut numbers = word.split('.').map(|part| part.parse().ok());
        Some([numbers.next()??, numbers.next()??, numbers.next()??])
    })
}

fn disk(problems: &mut Vec<Problem>) -> Res<()> {
    let out = run("df", &["--output=avail", "--block-size=1G", "."])?;
    let free = out.stdout.lines().last().and_then(|line| line.trim().parse::<u64>().ok());
    if free.is_some_and(|free| free < MIN_FREE_GIB) {
        let logs = Path::new("target");
        problems.push(Problem::new(
            format!("less than {MIN_FREE_GIB} GiB of disk space is free"),
            "each worktree needs a few GiB to build; a full disk fails in confusing ways",
            format!("delete {}/ in worktrees whose task has landed", logs.display()),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_versions() {
        assert_eq!(version("git version 2.56.1"), Some([2, 56, 1]));
        assert_eq!(version("2.1.353 (Claude Code)"), Some([2, 1, 353]));
        assert_eq!(version("unknown"), None);
        assert!(version("2.1.281") > version("2.1.99"));
    }
}
