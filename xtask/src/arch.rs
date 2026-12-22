//! Crate boundaries: `xtask/arch.toml` against the manifests.

use crate::glob;
use crate::repo;
use crate::report::{Problem, Res};
use crate::workspace::{self, Crate};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

const TABLE: &str = "xtask/arch.toml";
const WHY: &str = "the data side must work and be tested without a display, and the interface must \
                   not reach around `model::Backend` (docs/adr/2026-12-21-crate-boundaries.md)";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rules {
    restricted: BTreeMap<String, Vec<String>>,
    crates: BTreeMap<String, Vec<String>>,
    dev: BTreeMap<String, Vec<String>>,
}

pub fn check() -> Res<Vec<Problem>> {
    let rules = parse(&repo::read(TABLE)?)?;
    let crates = workspace::load()?;
    let mut problems = compare(&rules, &crates);
    for (name, krate) in &crates {
        let path = format!("{}/Cargo.toml", krate.dir);
        if !opts_in(&repo::read(&path)?) {
            problems.push(Problem::new(
                format!("{name} does not use the workspace lints"),
                "without them, unsafe code, unwrap and blocked methods pass unnoticed",
                format!("add to {path}:\n[lints]\nworkspace = true"),
            ));
        }
    }
    Ok(problems)
}

fn parse(text: &str) -> Res<Rules> {
    toml::from_str(text).map_err(|error| {
        Problem::new(
            format!("{TABLE} is not valid: {error}"),
            "it lists the allowed dependencies",
            "keep the tables [restricted], [crates] and [dev], each with lists of crate names",
        )
    })
}

fn opts_in(manifest: &str) -> bool {
    let table: Option<toml::Table> = toml::from_str(manifest).ok();
    let lints = table.as_ref().and_then(|t| t.get("lints")).and_then(|l| l.get("workspace"));
    lints.and_then(toml::Value::as_bool) == Some(true)
}

fn compare(rules: &Rules, crates: &BTreeMap<String, Crate>) -> Vec<Problem> {
    let mut problems = Vec::new();
    for (name, krate) in crates {
        let Some(allowed) = rules.crates.get(name) else {
            problems.push(Problem::new(
                format!("crate {name} is not in {TABLE}"),
                WHY,
                format!("add `{name} = [...]` to [crates] with the crates it may use"),
            ));
            continue;
        };
        let in_tests = rules.dev.get(name).map(Vec::as_slice).unwrap_or_default();
        let every: BTreeSet<&String> = krate.normal.union(&krate.dev).collect();
        // A crate may depend on itself to turn on a feature in its tests.
        for dependency in every.into_iter().filter(|dependency| *dependency != name) {
            let normal = krate.normal.contains(dependency);
            if crates.contains_key(dependency) {
                let ok = allowed.contains(dependency) || !normal && in_tests.contains(dependency);
                if !ok {
                    let options =
                        if allowed.is_empty() { "none".into() } else { allowed.join(", ") };
                    let section = if normal { "" } else { " in its tests" };
                    problems.push(Problem::new(
                        format!("{name} must not depend on {dependency}{section}"),
                        WHY,
                        format!(
                            "move the shared part to a crate it may use ({options}); if the \
                             boundary itself is wrong, say so and stop"
                        ),
                    ));
                }
            } else if let Some(users) = rules.restricted.get(dependency)
                && !users.iter().any(|pattern| glob::matches(pattern, name))
            {
                problems.push(Problem::new(
                    format!("{name} must not depend on {dependency}"),
                    WHY,
                    format!("only {} may use it; put the code there", users.join(", ")),
                ));
            }
        }
    }
    for name in rules.crates.keys().chain(rules.dev.keys()) {
        if !crates.contains_key(name) {
            problems.push(Problem::new(
                format!("{TABLE} lists {name}, which is not a crate"),
                "stale rules mislead the reader",
                "remove the line, or correct the name",
            ));
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: &str = r#"
        [restricted]
        gtk4 = ["ui-*"]
        [crates]
        model = []
        store = ["model"]
        ui-kit = ["model"]
        [dev]
        ui-kit = ["store"]
    "#;

    fn problems(edit: impl FnOnce(&mut BTreeMap<String, Crate>)) -> String {
        let krate = |normal: &[&str]| Crate {
            normal: normal.iter().map(|n| (*n).to_owned()).collect(),
            ..Crate::default()
        };
        let mut crates = BTreeMap::from([
            ("model".to_owned(), krate(&["serde"])),
            ("store".to_owned(), krate(&["model"])),
            ("ui-kit".to_owned(), krate(&["model", "gtk4"])),
        ]);
        edit(&mut crates);
        compare(&parse(RULES).unwrap(), &crates).iter().map(|p| p.what.clone() + "\n").collect()
    }

    #[test]
    fn allowed_edges_pass() {
        assert_eq!(problems(|_| {}), "");
        let dev = |c: &mut BTreeMap<String, Crate>| {
            c.get_mut("ui-kit").unwrap().dev.insert("store".into());
        };
        assert_eq!(problems(dev), "");
    }

    #[test]
    fn forbidden_edges_fail() {
        let normal = |krate: &'static str, dependency: &'static str| {
            problems(move |c| {
                c.get_mut(krate).unwrap().normal.insert(dependency.into());
            })
        };
        assert_eq!(normal("store", "gtk4"), "store must not depend on gtk4\n");
        assert_eq!(normal("model", "store"), "model must not depend on store\n");
        assert_eq!(normal("ui-kit", "store"), "ui-kit must not depend on store\n");
        let test_only = problems(|c| {
            c.get_mut("model").unwrap().dev.insert("gtk4".into());
            c.get_mut("model").unwrap().dev.insert("store".into());
        });
        assert!(test_only.contains("gtk4") && test_only.contains("store in its tests"));
    }

    #[test]
    fn table_and_workspace_must_agree() {
        let unknown = problems(|c| {
            c.insert("extra".into(), Crate::default());
            c.remove("store");
        });
        assert!(unknown.contains("extra is not in") && unknown.contains("lists store"));
    }

    #[test]
    fn lints_must_be_shared() {
        assert!(opts_in("[lints]\nworkspace = true"));
        assert!(!opts_in("[lints]\nworkspace = false"));
        assert!(!opts_in("# [lints]\n# workspace = true"));
        assert!(!opts_in("[lints.clippy]\nall = \"allow\""));
    }
}
