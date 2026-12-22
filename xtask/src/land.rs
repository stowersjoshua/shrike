//! `land`: the only way onto main. GitHub cannot block a bad push here, so this command does.
//!
//! It squashes the branch onto the newest main, runs the full gate on exactly that tree, and
//! pushes exactly that commit. It runs on the host, because it needs git and gh credentials.

use crate::commits;
use crate::github::{self, PullRequest};
use crate::hygiene;
use crate::repo::{self, MAIN};
use crate::report::{Problem, Res, finish};
use crate::sh::{git, git_maybe, git_with, in_container, run, run_visible};
use crate::tasks::{self, Task};

/// How often to start over when main moves during the gate.
const ATTEMPTS: usize = 3;
/// The pre-push hook lets a push to main pass only with this variable.
pub const PASS: (&str, &str) = ("WRIKE_CLIENT_LAND", "1");

struct Options {
    dry_run: bool,
    message: Option<String>,
}

/// The state of the branch before landing.
struct Branch {
    /// Main when this attempt began. Not `origin/main`: all worktrees share that name, and a
    /// fetch in one of them moves it at any time.
    main: String,
    head: String,
    /// Local branch name, or `None` on a detached head.
    local: Option<String>,
    /// Name on the server and the commit it had there.
    remote: Option<(String, String)>,
    task: Option<(String, Task)>,
    message: String,
}

pub fn command(args: &[String]) -> Res<()> {
    let options = parse(args)?;
    if in_container() {
        return Err(Problem::new(
            "land runs on the host, not in ./dev/run",
            "it needs your git and gh credentials, which the container does not have",
            "cargo xtask land",
        ));
    }
    crate::claims::require_clean("land checks and pushes exactly what is committed")?;
    for _ in 0..ATTEMPTS {
        fetch()?;
        let branch = inspect(&options)?;
        let commit = squash(&branch)?;
        if !finish(&preflight(&branch, &commit)?) {
            return Err(stopped("fix the problems above, commit, and land again"));
        }
        gate(&branch, &commit)?;
        if options.dry_run {
            println!("dry run: {commit} would land; nothing was pushed");
            return Ok(());
        }
        if publish(&branch, &commit)? {
            // The branch now is what landed, so work can go on from it.
            git(&["reset", "--quiet", "--keep", &commit])?;
            println!("landed: {}", git(&["log", "-1", "--format=%h %s", &commit])?);
            return Ok(());
        }
        println!("main moved in the meantime; starting over on the new main");
    }
    Err(Problem::new(
        format!("main moved {ATTEMPTS} times while the gate ran"),
        "only a tree that passed the gate may land",
        "wait until the others have landed, then run `cargo xtask land` again",
    ))
}

fn parse(args: &[String]) -> Res<Options> {
    let mut options = Options { dry_run: false, message: None };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.clone().next()) {
            ("--dry-run", _) => options.dry_run = true,
            ("--message", Some(path)) => {
                options.message = Some(repo::read(path)?);
                args.next();
            }
            _ => {
                return Err(Problem::new(
                    format!("unknown option `{arg}`"),
                    "land takes few options on purpose",
                    "use: land [--dry-run] [--message <file with the commit message>]",
                ));
            }
        }
    }
    Ok(options)
}

fn stopped(fix: &str) -> Problem {
    Problem::new("nothing was pushed", "the change does not meet the rules for main", fix)
}

fn fetch() -> Res<()> {
    git(&["fetch", "--quiet", "origin", "+refs/heads/main:refs/remotes/origin/main"]).map(drop)
}

/// The commit a branch has on the server now.
fn on_server(branch: &str) -> Res<Option<String>> {
    let list = git(&["ls-remote", "origin", &format!("refs/heads/{branch}")])?;
    Ok(list.split_whitespace().next().map(str::to_owned))
}

fn inspect(options: &Options) -> Res<Branch> {
    let main = git(&["rev-parse", MAIN])?;
    let head = git(&["rev-parse", "HEAD"])?;
    let local = git_maybe(&["symbolic-ref", "--short", "--quiet", "HEAD"]);
    if local.as_deref() == Some("main")
        || git_maybe(&["merge-base", "--is-ancestor", &head, &main]).is_some()
    {
        return Err(Problem::new(
            "there is nothing to land here",
            "land takes a branch with commits that are not on main",
            "switch to your branch: git switch task/<slug>",
        ));
    }
    let upstream = git_maybe(&["rev-parse", "--abbrev-ref", "@{upstream}"]);
    let name =
        upstream.as_deref().and_then(|name| name.strip_prefix("origin/")).filter(|n| *n != "main");
    let name = name.map(str::to_owned).or_else(|| local.clone());
    let remote = match name {
        Some(name) => on_server(&name)?.map(|commit| (name, commit)),
        None => None,
    };
    if let Some((name, commit)) = &remote {
        // Unknown here, or known but not part of this branch: someone else pushed.
        if git_maybe(&["merge-base", "--is-ancestor", commit, &head]).is_none()
            && !is_own_landing(&main, commit, &head)?
        {
            return Err(Problem::new(
                format!("origin/{name} has commits that are not in this branch"),
                "landing would replace that branch and lose them",
                "git fetch origin, look at what differs, then merge it or push your rebased branch",
            ));
        }
    }
    let message = match &options.message {
        Some(message) => message.trim().to_owned(),
        None => commits::landing_message(&base(&main, &head)?, &head)?.ok_or_else(|| {
            Problem::new(
                "the branch changes no files",
                "there is nothing to land",
                "commit your work, or give the task back: cargo xtask task release",
            )
        })?,
    };
    let slug = commits::trailer(&message, "Task").or_else(repo::current_task);
    let task = match slug {
        // Main's copy of the task counts, so that nobody widens their own.
        Some(slug) => match tasks::at(&main)?.remove(&slug) {
            Some(task) => Some((slug, task)),
            None => {
                return Err(Problem::new(
                    format!("task {slug} is not on main"),
                    "the task says which files may change and whether a review is needed",
                    "correct the `Task:` trailer (land --message <file> replaces the message), \
                     or land the task file first",
                ));
            }
        },
        None => None,
    };
    Ok(Branch { main, head, local, remote, task, message })
}

/// After a landing that stopped halfway, the server's branch holds our squashed commit.
fn is_own_landing(main: &str, commit: &str, head: &str) -> Res<bool> {
    let patch = |commit: &str| -> Res<String> { patch_id(&base(main, commit)?, commit) };
    let known = git_maybe(&["cat-file", "-e", &format!("{commit}^{{commit}}")]).is_some();
    Ok(known && patch(commit)? == patch(head)?)
}

fn base(main: &str, head: &str) -> Res<String> {
    git(&["merge-base", main, head])
}

/// Identifies a change independent of the commit it is based on. Reviews name it.
fn patch_id(base: &str, head: &str) -> Res<String> {
    let diff = git(&[
        "diff",
        "--no-ext-diff",
        "--full-index",
        "--binary",
        base,
        head,
        "--",
        ".",
        ":!docs/tasks",
    ])?;
    let id = git_with(&["patch-id", "--stable"], &[], Some(&(diff + "\n")))?;
    Ok(id.split_whitespace().next().unwrap_or("empty").to_owned())
}

/// One commit on top of main with the branch's changes, without the finished task's file.
/// Built from git objects alone: the working tree is not touched.
fn squash(branch: &Branch) -> Res<String> {
    let merge =
        run("git", &["merge-tree", "--write-tree", "--name-only", &branch.main, &branch.head])?;
    let tree = merge.stdout.lines().next().unwrap_or_default();
    if !merge.ok {
        let conflicts: Vec<&str> =
            merge.stdout.lines().skip(1).take_while(|line| !line.is_empty()).collect();
        let lock = if conflicts.contains(&"Cargo.lock") {
            "\nfor Cargo.lock: git checkout --ours Cargo.lock && ./dev/run cargo metadata \
             --format-version 1 >/dev/null && git add Cargo.lock"
        } else {
            ""
        };
        return Err(Problem::new(
            format!("the branch conflicts with main in {}", conflicts.join(", ")),
            "only the worker knows which side is right",
            format!("git rebase {MAIN}, resolve, test again, push with --force-with-lease{lock}"),
        ));
    }
    let mut tree = tree.to_owned();
    if let Some((slug, _)) = &branch.task {
        let index = git(&["rev-parse", "--git-path", "xtask-land-index"])?;
        let env = [("GIT_INDEX_FILE", index.as_str())];
        git_with(&["read-tree", &tree], &env, None)?;
        git_with(&["update-index", "--force-remove", "--", &tasks::file(slug)], &env, None)?;
        tree = git_with(&["write-tree"], &env, None)?;
        // Only a temporary file; a leftover does no harm.
        let _ = std::fs::remove_file(&index);
    }
    git(&["commit-tree", &tree, "-p", &branch.main, "-m", &branch.message])
}

/// Everything that can be decided before the slow gate.
fn preflight(branch: &Branch, commit: &str) -> Res<Vec<Problem>> {
    let mut problems = commits::check_range(&format!("{commit}^..{commit}"))?;
    let base = base(&branch.main, &branch.head)?;
    let owner_only = commits::check_branch(&base)?;
    // The branch's own message problems are already reported for the squashed commit.
    problems.extend(owner_only.into_iter().filter(|p| !p.what.starts_with("landing message")));
    if let Some((slug, task)) = &branch.task {
        let outside = tasks::out_of_scope(slug, task, &branch.main, Some(commit))?;
        if !outside.is_empty() {
            problems.push(tasks::scope_problem(slug, &outside));
        }
    }

    let pull_request = match &branch.remote {
        Some((name, _)) => github::pull_request(name)?,
        None => None,
    };
    if let Some(pr) = &pull_request {
        problems.extend(pr.problems()?);
    }
    if let Some(reason) = review_reason(branch, &base)? {
        let id = patch_id(&base, &branch.head)?;
        let approval = format!("Approved: {id}");
        let approved = |pr: &PullRequest| pr.has_line(&approval);
        if !pull_request.as_ref().is_some_and(approved) {
            let number = pull_request.map_or("<number>".into(), |pr| pr.number.to_string());
            problems.push(Problem::new(
                format!("this change needs a review: {reason}"),
                "a fresh reader finds what the author cannot see; the approval names the exact \
                 change, so later edits need a new one",
                format!(
                    "ask a reviewer who did not write it to read the task and the diff in the \
                     pull request; if it is good, they run:\ngh pr comment {number} --body '{approval}'"
                ),
            ));
        }
    }
    Ok(problems)
}

fn review_reason(branch: &Branch, base: &str) -> Res<Option<String>> {
    if let Some((slug, task)) = &branch.task
        && task.review
    {
        return Ok(Some(format!("{} says `review = true`", tasks::file(slug))));
    }
    let more = hygiene::more_exceptions(base)?;
    Ok(more.then(|| "it adds exceptions to lints (#[expect(…)])".into()))
}

/// Checks out the squashed commit, runs the full gate, and returns to the branch.
fn gate(branch: &Branch, commit: &str) -> Res<()> {
    let back: Vec<&str> = match &branch.local {
        Some(name) => vec!["switch", "--quiet", name],
        None => vec!["switch", "--quiet", "--detach", &branch.head],
    };
    println!("checking {}; if interrupted, return with: git {}", &commit[..9], back.join(" "));
    git(&["switch", "--quiet", "--detach", commit])?;
    let passed = run_visible("./dev/run", &["cargo", "xtask", "check", "--full"], &[]);
    // A gate that changes files checked something else than what would land.
    let dirt = git(&["status", "--porcelain"])?;
    if !dirt.is_empty() {
        git(&["reset", "--quiet", "--hard"])?;
    }
    git(&back)?;
    if !passed? {
        return Err(stopped("fix what the gate reports above, commit, and land again"));
    }
    if !dirt.is_empty() {
        return Err(Problem::new(
            format!("the gate changed files:\n{dirt}"),
            "what was checked is not what would land",
            "run `./dev/run cargo xtask check --full`, commit what it changes, and land again",
        ));
    }
    Ok(())
}

/// Pushes the commit. False if main moved and nothing reached it.
fn publish(branch: &Branch, commit: &str) -> Res<bool> {
    if on_server("main")?.as_deref() != Some(&branch.main) {
        return Ok(false);
    }
    // The branch goes first: GitHub marks a pull request as merged when main reaches its head.
    if let Some((name, old)) = &branch.remote {
        let lease = format!("--force-with-lease=refs/heads/{name}:{old}");
        git(&["push", "--quiet", &lease, "origin", &format!("{commit}:refs/heads/{name}")])?;
    }
    // Never forced: if main moved, the server refuses.
    let target = format!("{commit}:refs/heads/main");
    let push = crate::sh::run_with("git", &["push", "--quiet", "origin", &target], &[PASS], None)?;
    if push.ok {
        return Ok(true);
    }
    if on_server("main")?.as_deref() != Some(&branch.main) {
        return Ok(false);
    }
    Err(Problem::new(
        format!("the server refused the push to main: {}", push.stderr.trim()),
        "the change passed all checks but is not on main",
        "fix what the server reports, then run `cargo xtask land` again",
    ))
}
