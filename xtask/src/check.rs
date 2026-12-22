//! `check`: runs the checks and prints one line for each that passes.

use crate::report::{Problem, Res, finish};
use crate::sh::{git_maybe, in_container, run, run_visible};
use crate::workspace::{self, Crate};
use crate::{arch, caps, commits, docs, hygiene, repo, tasks};
use std::collections::BTreeSet;
use std::time::Instant;

const LOGS: &str = "target/xtask";
/// Cheap checks first, so that most mistakes show within a second.
const ALWAYS: [&str; 9] =
    ["fmt", "typos", "docs", "hygiene", "arch", "caps", "commits", "lint", "test"];

/// What a check found: nothing, problems, or that it could not run here.
enum Found {
    Clean(String),
    Problems(Vec<Problem>),
    Skipped(String),
}

impl From<Vec<Problem>> for Found {
    fn from(problems: Vec<Problem>) -> Self {
        if problems.is_empty() { Self::Clean(String::new()) } else { Self::Problems(problems) }
    }
}

pub fn command(args: &[String]) -> Res<bool> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if let ["commits", rest @ ..] = args.as_slice()
        && !rest.is_empty()
        && !ALWAYS.contains(&rest[0])
    {
        return check_commits(rest);
    }
    let full = args.contains(&"--full");
    let named: Vec<&str> = args.iter().copied().filter(|arg| *arg != "--full").collect();
    if let Some(unknown) = named.iter().find(|name| !ALWAYS.contains(name) && **name != "deny") {
        return Err(Problem::new(
            format!("unknown check `{unknown}`"),
            "a check that does not run must not look as if it passed",
            format!(
                "use: check [--full] [{} deny] | check commits [<from>..<to>] [--pr <number>]",
                ALWAYS.join(" ")
            ),
        ));
    }
    // Compiling needs the pinned compiler and the GTK headers.
    let compiles = named.is_empty() || named.iter().any(|n| ["lint", "test", "deny"].contains(n));
    if compiles && !in_container() {
        let mut inner = vec!["cargo", "xtask", "check"];
        inner.extend(&args);
        return run_visible("./dev/run", &inner, &[]);
    }
    let mut steps = named;
    if steps.is_empty() {
        steps.extend(ALWAYS);
        if full {
            steps.push("deny");
        }
    }

    let base = repo::base()?;
    let scope = Scope::new(&base, full)?;
    let mut problems = Vec::new();
    for step in steps {
        let start = Instant::now();
        let found = match step {
            "fmt" => fmt()?,
            "typos" => typos()?,
            "docs" => docs::check(&base)?.into(),
            "hygiene" => hygiene::check(&base)?.into(),
            "arch" => arch::check()?.into(),
            "caps" => caps::check(&base)?.into(),
            "commits" => commits::check_branch(&base)?.into(),
            "lint" => lint(&scope)?,
            "test" => test(&scope)?,
            _ => deny()?,
        };
        let seconds = start.elapsed().as_secs_f32();
        let (word, note) = match &found {
            Found::Clean(note) => ("ok  ", note.as_str()),
            Found::Skipped(note) => ("skip", note.as_str()),
            Found::Problems(_) => ("FAIL", ""),
        };
        println!("{}", format!("{word} {step:<8} {seconds:>6.2} s  {note}").trim_end());
        if let Found::Problems(more) = found {
            problems.extend(more);
        }
    }
    note_scope(&base)?;
    if !problems.is_empty() {
        eprintln!();
    }
    Ok(finish(&problems))
}

fn check_commits(args: &[&str]) -> Res<bool> {
    let problems = match args {
        ["--pr", number] => {
            let mut problems = commits::check_branch(&repo::base()?)?;
            let Some(found) = crate::github::pull_request(number)? else {
                return Err(Problem::new(
                    format!("there is no pull request {number}"),
                    "its title and body must not credit anyone but the owner",
                    "check the number with: gh pr list",
                ));
            };
            problems.extend(found.problems()?);
            problems
        }
        [range] if range.contains("..") => commits::check_range(range)?,
        _ => {
            return Err(Problem::new(
                format!("unknown arguments: check commits {}", args.join(" ")),
                "without a range, the commits since main are checked",
                "use: check commits [<from>..<to>] [--pr <number>]",
            ));
        }
    };
    Ok(finish(&problems))
}

/// Says early what `land` will refuse. Only a note, because the task file on main can change
/// while the branch does not.
fn note_scope(base: &str) -> Res<()> {
    let Some(slug) = repo::current_task() else { return Ok(()) };
    let rev = if git_maybe(&["rev-parse", "--verify", "--quiet", repo::MAIN]).is_some() {
        repo::MAIN
    } else {
        base
    };
    if let Some(task) = tasks::at(rev)?.get(&slug) {
        let outside = tasks::out_of_scope(&slug, task, base, None)?;
        if !outside.is_empty() {
            println!("note: `land` will refuse this:\n{}", tasks::scope_problem(&slug, &outside));
        }
    }
    Ok(())
}

/// Which tests to run. Everything is always compiled and linted: cargo skips what did not change,
/// while selecting packages would rebuild their dependencies with other features.
struct Scope {
    base: String,
    /// Crates with changes of their own.
    changed: BTreeSet<String>,
    all: bool,
}

impl Scope {
    fn new(base: &str, full: bool) -> Res<Self> {
        let crates = workspace::load()?;
        let files = repo::changed_files(base)?;
        let inside = |c: &Crate| files.iter().any(|path| path.starts_with(&format!("{}/", c.dir)));
        let changed = crates.iter().filter(|(_, c)| inside(c)).map(|(name, _)| name.clone());
        let all = full || workspace::shared_file_changed(&files);
        Ok(Self { base: base.to_owned(), changed: changed.collect(), all })
    }

    /// A nextest filter for the changed crates and all that use them.
    fn filter(&self) -> String {
        if self.all {
            return "all()".into();
        }
        self.changed.iter().map(|name| format!("rdeps(={name})")).collect::<Vec<_>>().join(" + ")
    }

    fn describe(&self) -> String {
        if self.all {
            return "all crates".into();
        }
        let names: Vec<&str> = self.changed.iter().map(String::as_str).collect();
        format!("{} and dependents", names.join(", "))
    }
}

/// Runs a tool from the image. On the host that means `./dev/run`, if the image is already there;
/// a hook must not start building one.
pub fn tool(args: &[&str]) -> Res<Option<crate::sh::Out>> {
    if in_container() {
        return run(args[0], &args[1..]).map(Some);
    }
    if !run("./dev/run", &["--has-image"])?.ok {
        return Ok(None);
    }
    run("./dev/run", args).map(Some)
}

fn no_image() -> Found {
    Found::Skipped("the image is not built yet: cargo xtask setup".into())
}

fn fmt() -> Res<Found> {
    let Some(out) = tool(&["cargo", "fmt", "--all", "--", "--check", "-l"])? else {
        return Ok(no_image());
    };
    if out.ok {
        return Ok(Found::Clean(String::new()));
    }
    let root = std::env::current_dir().unwrap_or_default();
    let mut files: Vec<String> =
        out.stdout.lines().map(|l| l.replace(&format!("{}/", root.display()), "")).collect();
    files.sort();
    files.dedup();
    let what = if files.is_empty() { out.stderr } else { files.join("\n") };
    Ok(Found::Problems(vec![Problem::new(
        format!("not formatted:\n{what}"),
        "one format keeps differences small",
        "./dev/run cargo fmt --all",
    )]))
}

fn typos() -> Res<Found> {
    Ok(crate::spelling::files()?.map_or_else(no_image, Found::from))
}

fn lint(scope: &Scope) -> Res<Found> {
    let args =
        ["clippy", "--locked", "--keep-going", "--workspace", "--all-targets", "--all-features"];
    let out = run("cargo", &[&args[..], &["--", "-D", "warnings"]].concat())?;
    if !out.ok {
        return Ok(Found::Problems(vec![Problem::new(
            shorten("lint", &only_errors(&out.stderr), &["error"], 60)?,
            "these lints prevent crashes, blocked frames and unreadable code",
            "do what the message says; if the rule is wrong in one place, use \
             #[expect(lint, reason = \"…\")]; for `unwrap` in helpers under tests/, start the \
             file with #![cfg(test)]",
        )]));
    }
    // Cargo only warns, because the first version of a crate may list what it will need later.
    // What a change adds, it must use.
    let mut problems = Vec::new();
    let mut waiting = 0;
    for (dir, dependency) in unused_dependencies(&out.stderr) {
        let manifest = format!("{dir}/Cargo.toml");
        let before = git_maybe(&["show", &format!("{}:{manifest}", scope.base)]);
        if before.is_some_and(|before| lists(&before, &dependency)) {
            waiting += 1;
            continue;
        }
        problems.push(Problem::new(
            format!("{manifest} adds {dependency}, which is not used"),
            "unused dependencies slow every build and hide the real structure",
            "remove it, or use it in the same change",
        ));
    }
    if !problems.is_empty() {
        return Ok(Found::Problems(problems));
    }
    Ok(Found::Clean(match waiting {
        0 => String::new(),
        some => format!("({some} dependencies on main are not used yet)"),
    }))
}

/// Whether a manifest names a dependency.
fn lists(manifest: &str, dependency: &str) -> bool {
    let manifest: toml::Table = toml::from_str(manifest).unwrap_or_default();
    ["dependencies", "dev-dependencies", "build-dependencies"]
        .iter()
        .any(|kind| manifest.get(*kind).is_some_and(|table| table.get(dependency).is_some()))
}

/// Clippy's errors without the warnings and progress between them.
fn only_errors(output: &str) -> String {
    let mut keep = false;
    let mut errors = String::new();
    for line in output.lines() {
        if ["Checking ", "Compiling "].iter().any(|word| line.trim_start().starts_with(word)) {
            continue;
        }
        if line.starts_with("error") || line.starts_with("warning") {
            keep = line.starts_with("error") && !line.starts_with("error: could not compile");
        }
        if keep {
            errors.push_str(line);
            errors.push('\n');
        }
    }
    // For example a manifest error, which stops cargo before it checks anything.
    if errors.is_empty() { output.to_owned() } else { errors }
}

/// Pairs of crate directory and dependency from cargo's warnings.
fn unused_dependencies(output: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut lines = output.lines();
    while let Some(line) = lines.next() {
        let Some(name) = line.strip_prefix("warning: unused dependency `") else { continue };
        let place = lines.next().and_then(|next| next.trim().strip_prefix("--> "));
        if let Some(dir) = place.and_then(|place| place.split("/Cargo.toml").next()) {
            found.push((dir.to_owned(), name.trim_end_matches('`').to_owned()));
        }
    }
    found
}

fn test(scope: &Scope) -> Res<Found> {
    if !scope.all && scope.changed.is_empty() {
        return Ok(Found::Clean("no crate changed".into()));
    }
    let filter = scope.filter();
    let mut args = vec!["cargo", "nextest", "run", "--locked", "--workspace", "--all-features"];
    args.extend(["--no-tests=pass", "--no-fail-fast", "--cargo-quiet", "--show-progress=none"]);
    args.extend(["--status-level=none", "--final-status-level=fail", "--failure-output=final"]);
    args.extend(["--filterset", &filter]);
    let out = run("dev/headless", &args)?;
    if out.ok {
        let summary = out.stderr.lines().rev().find(|line| line.contains("Summary"));
        let summary = summary.and_then(|line| line.split_once("] ")).map(|(_, rest)| rest.trim());
        return Ok(Found::Clean(format!("{} ({})", summary.unwrap_or_default(), scope.describe())));
    }
    Ok(Found::Problems(vec![Problem::new(
        shorten("test", &(out.stdout + &out.stderr), &["error", "Summary ["], 80)?,
        "a failing test means the code or the test is wrong; both matter",
        "find out which; never weaken a test to make it pass (AGENTS.md). \
         Run one with: ./dev/run cargo nextest run -p <crate> <name>",
    )]))
}

fn deny() -> Res<Found> {
    let out =
        run("cargo", &["deny", "--locked", "--workspace", "check", "--hide-inclusion-graph"])?;
    if out.ok {
        return Ok(Found::Clean(String::new()));
    }
    Ok(Found::Problems(vec![Problem::new(
        shorten("deny", &out.stderr, &["error"], 40)?,
        "a dependency has a known hole, an unsuitable license, or is banned",
        "update it (./dev/run cargo update -p <crate>) or replace it; exceptions go into deny.toml \
         with a reason",
    )]))
}

pub fn make_log_dir() -> Res<()> {
    std::fs::create_dir_all(LOGS).map_err(|error| {
        Problem::new(
            format!("cannot create {LOGS}: {error}"),
            "long output is stored there",
            "check that target/ is writable",
        )
    })
}

/// The useful part of long output. The rest goes to a file, because every line costs attention.
pub fn shorten(step: &str, output: &str, from: &[&str], limit: usize) -> Res<String> {
    let lines: Vec<&str> = output.lines().collect();
    let start = lines.iter().position(|line| from.iter().any(|f| line.trim_start().starts_with(f)));
    let start = start.unwrap_or(0);
    let useful: Vec<&str> = lines[start..].iter().copied().take(limit).collect();
    if start == 0 && lines.len() <= limit {
        return Ok(useful.join("\n"));
    }
    make_log_dir()?;
    let log = format!("{LOGS}/{step}.log");
    repo::write(&log, output)?;
    Ok(format!("{}\n(all {} lines: {log})", useful.join("\n"), lines.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_tests_of_changed_crates_and_their_users() {
        let changed = || BTreeSet::from(["api".to_owned(), "ui-kit".to_owned()]);
        let some = Scope { base: String::new(), changed: changed(), all: false };
        assert_eq!(some.filter(), "rdeps(=api) + rdeps(=ui-kit)");
        assert_eq!(some.describe(), "api, ui-kit and dependents");
        assert_eq!(Scope { base: String::new(), changed: changed(), all: true }.filter(), "all()");
        let shared =
            |path: &str| workspace::shared_file_changed(&BTreeSet::from([path.to_owned()]));
        assert!(shared("Cargo.lock") && shared("dev/run"));
        assert!(!shared("crates/api/Cargo.toml") && !shared("README.md"));
    }

    #[test]
    fn reads_cargos_unused_dependencies() {
        let output = "warning: unused dependency `gtk4`\n  --> crates/ui-kit/Cargo.toml:10:1\n   |\n\
                      warning: something else\n";
        assert_eq!(unused_dependencies(output), [("crates/ui-kit".to_owned(), "gtk4".to_owned())]);
    }

    #[test]
    fn knows_what_a_manifest_lists() {
        let manifest = "[dependencies]\ngtk.workspace = true\n[dev-dependencies]\nx = \"1\"\n";
        assert!(lists(manifest, "gtk") && lists(manifest, "x"));
        assert!(!lists(manifest, "workspace") && !lists("not toml [", "gtk"));
    }

    #[test]
    fn shows_errors_without_the_noise() {
        let output = "    Checking a v0.1.0\nerror: bad\n --> a.rs:1\n   Compiling b v0.1.0\n  | x\n\n\
                      warning: unused dependency `c`\n --> d\n\nerror: could not compile `a`\n";
        assert_eq!(only_errors(output), "error: bad\n --> a.rs:1\n  | x\n\n");
        assert_eq!(only_errors("cannot read Cargo.toml"), "cannot read Cargo.toml");
    }
}
