//! The crates of this workspace, from `cargo metadata`.

use crate::report::{Problem, Res};
use crate::sh::run;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default)]
pub struct Crate {
    /// Directory relative to the workspace, such as `crates/api`.
    pub dir: String,
    pub normal: BTreeSet<String>,
    /// Dependencies of tests and build scripts only.
    pub dev: BTreeSet<String>,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_root: String,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    manifest_path: String,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    kind: Option<String>,
}

pub fn load() -> Res<BTreeMap<String, Crate>> {
    let bad = |what: String| {
        Problem::new(
            format!("cargo metadata failed: {what}"),
            "the crate graph decides what to check",
            "fix the Cargo.toml it names",
        )
    };
    let out = run("cargo", &["metadata", "--no-deps", "--offline", "--format-version", "1"])?;
    if !out.ok {
        return Err(bad(out.stderr.trim().to_owned()));
    }
    let metadata: Metadata =
        serde_json::from_str(&out.stdout).map_err(|error| bad(error.to_string()))?;
    let mut crates = BTreeMap::new();
    for package in metadata.packages {
        let dir = package.manifest_path.trim_end_matches("/Cargo.toml");
        let dir = dir.strip_prefix(&metadata.workspace_root).unwrap_or(dir);
        let mut found = Crate { dir: dir.trim_start_matches('/').to_owned(), ..Crate::default() };
        for dependency in package.dependencies {
            let set = if dependency.kind.is_none() { &mut found.normal } else { &mut found.dev };
            set.insert(dependency.name);
        }
        crates.insert(package.name, found);
    }
    Ok(crates)
}

/// Whether a file changed that affects how every crate is built.
pub fn shared_file_changed(changed: &BTreeSet<String>) -> bool {
    changed.iter().any(|path| {
        ["Cargo.toml", "Cargo.lock", "clippy.toml"].contains(&path.as_str())
            || path.starts_with(".cargo/")
            || path.starts_with("dev/")
    })
}
