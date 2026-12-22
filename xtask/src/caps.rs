//! Capabilities: what the product must do, and which tests prove it.
//!
//! Status is computed from test names and stored nowhere. A test on main has passed, because
//! `land` runs all of them, so finding `cap_<capability>__<criterion>_…` in the source is proof.
//!
//! The package is the exception: its tests need clean containers and take too long for `land`.
//! `packaging/build.sh` writes down which of them passed and with which files, and that counts
//! until one of these files changes.

use crate::repo;
use crate::report::{Problem, Res};
use crate::sh::git_maybe;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

pub const DIR: &str = "docs/capabilities";
const PACKAGE_RECORD: &str = "packaging/passed";
/// The package has to pass on each of them.
const FEDORA: [&str; 2] = ["44", "45"];

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capability {
    pub id: String,
    pub priority: String,
    pub outcome: String,
    #[serde(default)]
    pub criteria: Vec<Criterion>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Criterion {
    pub id: String,
    pub given: String,
    pub when: String,
    pub then: String,
}

/// A capability and one of its criteria.
pub type Key = (String, String);
/// Names of the tests that prove each criterion.
pub type Proofs = BTreeMap<Key, Vec<String>>;
/// Tests whose name matches no criterion, and what is wrong with it.
pub type BadNames = BTreeMap<String, Problem>;

pub fn file(id: &str) -> String {
    format!("{DIR}/{id}.toml")
}

/// All capabilities that parse, and a problem for each that does not.
pub fn load() -> Res<(BTreeMap<String, Capability>, Vec<Problem>)> {
    let mut found = BTreeMap::new();
    let mut problems = Vec::new();
    for path in repo::all_files()? {
        let stem = path.strip_prefix(DIR).and_then(|p| p.strip_prefix('/'));
        let Some(stem) = stem.and_then(|p| p.strip_suffix(".toml")) else { continue };
        match parse(stem, &path, &repo::read(&path)?) {
            Ok(capability) => {
                found.insert(stem.to_owned(), capability);
            }
            Err(problem) => problems.push(problem),
        }
    }
    Ok((found, problems))
}

fn parse(stem: &str, path: &str, text: &str) -> Res<Capability> {
    let bad = |what: String| {
        Problem::new(
            format!("{path}: {what}"),
            "tests, tasks and the status report refer to capabilities by these ids",
            "use id (same as the file name), priority P0 to P3, outcome, and [[criteria]] with \
             unique id, given, when, then",
        )
    };
    let capability: Capability = toml::from_str(text).map_err(|error| bad(error.to_string()))?;
    if capability.id != stem {
        return Err(bad(format!("id is `{}` but the file is `{stem}`", capability.id)));
    }
    if !matches!(capability.priority.as_str(), "P0" | "P1" | "P2" | "P3") {
        return Err(bad(format!("unknown priority `{}`", capability.priority)));
    }
    if capability.outcome.trim().is_empty() || capability.criteria.is_empty() {
        return Err(bad("no outcome or no criteria".into()));
    }
    let mut seen = BTreeSet::new();
    for criterion in &capability.criteria {
        let id = &criterion.id;
        // `__` separates the capability from the criterion in test names.
        let valid = id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if id.is_empty() || !valid || id.contains("__") {
            return Err(bad(format!("criterion id `{id}` cannot be part of a test name")));
        }
        if !seen.insert(id) {
            return Err(bad(format!("criterion `{id}` appears twice")));
        }
        if [&criterion.given, &criterion.when, &criterion.then].iter().any(|s| s.trim().is_empty())
        {
            return Err(bad(format!("criterion `{id}` has an empty given, when or then")));
        }
    }
    Ok(capability)
}

/// Names of `cap_…` test functions in one source file, without ignored ones.
pub fn test_names(source: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut ignored = false;
    for line in source.lines().map(str::trim) {
        if line.starts_with("#[ignore") {
            ignored = true;
        }
        let code = line.strip_prefix("async ").unwrap_or(line);
        if let Some(rest) = code.strip_prefix("fn ") {
            let name: String =
                rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            if name.starts_with("cap_") && !ignored {
                names.push(name);
            }
        }
        if !line.starts_with('#') && !line.starts_with("//") && !line.is_empty() {
            ignored = false;
        }
    }
    names
}

/// The criterion a test proves, or what is wrong with its name.
fn resolve(name: &str, capabilities: &BTreeMap<String, Capability>) -> Res<Key> {
    let bad = |what: String, fix: String| {
        Problem::new(
            format!("test {name}: {what}"),
            "a wrong name proves nothing, and the criterion stays unproven without notice",
            fix,
        )
    };
    let Some((capability, rest)) = name["cap_".len()..].split_once("__") else {
        return Err(bad("no `__` after the capability".into(), shape()));
    };
    let Some(known) = capabilities.get(capability) else {
        return Err(bad(format!("unknown capability `{capability}`"), shape()));
    };
    let hit = known.criteria.iter().map(|c| c.id.as_str()).filter(|id| {
        rest.strip_prefix(id).is_some_and(|tail| tail.is_empty() || tail.starts_with('_'))
    });
    // `move_far` must win over `move`.
    match hit.max_by_key(|id| id.len()) {
        Some(id) => Ok((capability.to_owned(), id.to_owned())),
        None => {
            let ids: Vec<&str> = known.criteria.iter().map(|c| c.id.as_str()).collect();
            Err(bad(
                format!("`{rest}` starts with no criterion of `{capability}`"),
                format!("start it with one of: {}", ids.join(", ")),
            ))
        }
    }
}

fn shape() -> String {
    format!("name it cap_<capability>__<criterion>_<detail>, with ids from {DIR}")
}

/// Finds the proofs in all sources, and names that prove nothing.
pub fn proofs(capabilities: &BTreeMap<String, Capability>) -> Res<(Proofs, BadNames)> {
    let mut proofs: Proofs = BTreeMap::new();
    let mut bad = BadNames::new();
    let mut names = Vec::from_iter(passed_in_package().unwrap_or_default());
    for path in repo::all_files()? {
        if path.ends_with(".rs") && !path.starts_with("xtask/") {
            names.extend(test_names(&repo::read(&path)?));
        }
    }
    for name in names {
        match resolve(&name, capabilities) {
            Ok(key) => proofs.entry(key).or_default().push(name),
            Err(problem) => {
                bad.insert(name, problem);
            }
        }
    }
    Ok((proofs, bad))
}

/// Names of the package tests that passed on every Fedora with the files as they are now.
/// `files` is what git says about them. None if the record is missing, or older than a file.
fn passed(record: &str, files: &str) -> Option<BTreeSet<String>> {
    let lines = || record.lines().filter(|line| !line.starts_with('#'));
    let on = |fedora: &str| -> BTreeSet<String> {
        let names = lines().filter_map(|line| line.strip_prefix(fedora)?.strip_prefix(" cap_"));
        names.map(|rest| format!("cap_{rest}")).collect()
    };
    let is_test = |line: &&str| line.split_once(' ').is_some_and(|(_, n)| n.starts_with("cap_"));
    let current = files.lines().filter(|line| !line.ends_with(PACKAGE_RECORD));
    if !lines().filter(|line| !is_test(line)).eq(current) {
        return None;
    }
    let every = FEDORA.map(on).into_iter().reduce(|a, b| &a & &b)?;
    Some(every).filter(|names| !names.is_empty())
}

fn passed_in_package() -> Option<BTreeSet<String>> {
    let record = git_maybe(&["show", &format!("HEAD:{PACKAGE_RECORD}")])?;
    passed(&record, &git_maybe(&["ls-tree", "-r", "HEAD", "--", "data", "packaging"])?)
}

/// Names of capability tests at a commit.
fn names_at(base: &str) -> Res<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    let files = git_maybe(&["grep", "-l", "fn cap_", base, "--", "*.rs", ":!xtask"]);
    for spec in files.unwrap_or_default().lines() {
        names.extend(test_names(&crate::sh::git(&["show", spec])?));
    }
    Ok(names)
}

pub fn check(base: &str) -> Res<Vec<Problem>> {
    let (capabilities, mut problems) = load()?;
    let (proofs, bad_names) = proofs(&capabilities)?;
    let before = names_at(base)?;
    // Names that are already on main must not stop an unrelated change; `caps` still shows them.
    problems
        .extend(bad_names.into_iter().filter(|(name, _)| !before.contains(name)).map(|(_, p)| p));

    let proven: BTreeSet<Key> =
        before.iter().filter_map(|n| resolve(n, &capabilities).ok()).collect();
    for (capability, criterion) in proven {
        if !proofs.contains_key(&(capability.clone(), criterion.clone())) {
            problems.push(Problem::new(
                format!("criterion {capability}/{criterion} was proven and now has no test"),
                "removing or ignoring a test would silently undo finished work",
                format!("restore a test named cap_{capability}__{criterion}_…"),
            ));
        }
    }

    let changed = repo::changed_files(base)?;
    let touches = |dir: &str| changed.iter().any(|path| path.starts_with(dir));
    if touches("docs/capabilities/") && touches("crates/") {
        problems.push(Problem::new(
            "this change edits both docs/capabilities and crates",
            "whoever writes the code must not move its goal at the same time",
            "land the change to the capability alone first, as a `spec:` commit",
        ));
    }
    Ok(problems)
}

/// The `caps` command: computed status, one line per capability.
pub fn status() -> Res<bool> {
    let (capabilities, mut problems) = load()?;
    let (proofs, bad_names) = proofs(&capabilities)?;
    problems.extend(bad_names.into_values());
    let mut order: Vec<&Capability> = capabilities.values().collect();
    order.sort_by_key(|c| (&c.priority, &c.id));
    let (mut done, mut total) = (0, 0);
    for capability in order {
        let missing = unproven(capability, &proofs);
        let all = capability.criteria.len();
        done += all - missing.len();
        total += all;
        let rest = match missing.len() {
            0 => String::new(),
            _ => format!("  unproven: {}", missing.join(", ")),
        };
        println!(
            "{} {:<16} {}/{all}{rest}",
            capability.priority,
            capability.id,
            all - missing.len()
        );
    }
    println!("{done} of {total} criteria have a test");
    if passed_in_package().is_none() {
        println!("the package was not tested as it is now: run packaging/build.sh on the host");
    }
    Ok(crate::report::finish(&problems))
}

pub fn unproven<'a>(capability: &'a Capability, proofs: &Proofs) -> Vec<&'a str> {
    let ids = capability.criteria.iter().map(|c| c.id.as_str());
    ids.filter(|id| !proofs.contains_key(&(capability.id.clone(), (*id).to_owned()))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capabilities() -> BTreeMap<String, Capability> {
        let text = r#"
            id = "gantt_edit"
            priority = "P0"
            outcome = "o"
            [[criteria]]
            id = "move"
            given = "g"
            when = "w"
            then = "t"
            [[criteria]]
            id = "move_far"
            given = "g"
            when = "w"
            then = "t"
        "#;
        BTreeMap::from([("gantt_edit".into(), parse("gantt_edit", "x", text).unwrap())])
    }

    #[test]
    fn names_resolve_to_the_longest_criterion() {
        let known = capabilities();
        let key = |name| resolve(name, &known).map(|(_, criterion)| criterion);
        assert_eq!(key("cap_gantt_edit__move").unwrap(), "move");
        assert_eq!(key("cap_gantt_edit__move_snaps").unwrap(), "move");
        assert_eq!(key("cap_gantt_edit__move_far_away").unwrap(), "move_far");
        assert!(key("cap_gantt_edit__moves").unwrap_err().fix.contains("move, move_far"));
        assert!(key("cap_gantt_edit_move").unwrap_err().what.contains("no `__`"));
        assert!(key("cap_nothing__move").unwrap_err().what.contains("unknown capability"));
    }

    #[test]
    fn ignored_tests_prove_nothing() {
        let source = "#[test]\nfn cap_a__b_one() {}\n#[test]\n#[ignore = \"slow\"]\n// why\n\
                      fn cap_a__b_two() {}\n#[tokio::test]\nasync fn cap_a__b_three() {}\n\
                      let s = \"fn cap_a__b_four\";";
        assert_eq!(test_names(source), ["cap_a__b_one", "cap_a__b_three"]);
    }

    #[test]
    fn a_package_test_counts_where_it_passed_and_until_a_file_changes() {
        let files = "100644 blob aa\tdata/icon.svg\n100755 blob bb\tpackaging/test.sh";
        let now = format!("{files}\n100644 blob cc\t{PACKAGE_RECORD}");
        let record = |tests: &str| format!("# Do not edit.\n{tests}{files}\n");
        let names = |tests: &str| passed(&record(tests), &now).map(Vec::from_iter);

        let both = "44 cap_package__rpm_a\n44 cap_package__rpm_b\n45 cap_package__rpm_a\n";
        assert_eq!(names(both), Some(vec!["cap_package__rpm_a".into()]));
        assert_eq!(names("44 cap_package__rpm_a\n"), None, "only one of the two");
        assert_eq!(names(""), None, "nothing ran");
        assert_eq!(passed("", &now), None, "no record");
        assert_eq!(passed(&record(both), &now.replace("bb", "bd")), None, "a file changed");
        let more = format!("{now}\n100644 blob dd\tdata/new.svg");
        assert_eq!(passed(&record(both), &more), None, "a file is new");
    }

    #[test]
    fn rejects_broken_files() {
        let one = |id: &str, extra: &str| {
            format!(
                "id = \"a\"\npriority = \"P0\"\noutcome = \"o\"\n[[criteria]]\nid = \"{id}\"\n\
                 given = \"g\"\nwhen = \"w\"\nthen = \"t\"\n{extra}"
            )
        };
        assert!(parse("a", "p", &one("x", "")).is_ok());
        assert!(parse("b", "p", &one("x", "")).unwrap_err().what.contains("the file is `b`"));
        assert!(parse("a", "p", &one("x-y", "")).unwrap_err().what.contains("test name"));
        assert!(parse("a", "p", &one("x", "status = \"done\"")).is_err(), "status is computed");
        let twice = one("x", "[[criteria]]\nid = \"x\"\ngiven = \"g\"\nwhen = \"w\"\nthen = \"t\"");
        assert!(parse("a", "p", &twice).unwrap_err().what.contains("twice"));
    }
}
