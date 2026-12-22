//! The git hooks, run by git itself, and the scripts that Claude Code calls.

use crate::fixture::{Fixture, Ran};
use std::os::unix::fs::symlink;
use std::path::Path;

const SOURCE: &str = env!("CARGO_MANIFEST_DIR");

/// A fixture with this repository's hooks active and xtask already built.
fn hooked() -> Fixture {
    let f = Fixture::new();
    symlink(Path::new(SOURCE).join("../.githooks"), f.path("work/.githooks")).unwrap();
    f.write_at("work/.git/info/exclude", ".githooks\n");
    std::fs::create_dir_all(f.path("work/target/debug")).unwrap();
    symlink(env!("CARGO_BIN_EXE_xtask"), f.path("work/target/debug/xtask")).unwrap();
    f.git(&["config", "core.hooksPath", ".githooks"]);
    f.git(&["switch", "-q", "-c", "topic"]);
    f
}

fn commit(f: &Fixture, message: &str) -> Ran {
    f.try_git(&["commit", "-q", "--allow-empty", "-m", message])
}

#[test]
fn commit_messages_are_checked() {
    let f = hooked();
    commit(&f, "docs: explain it").passes();
    commit(&f, "feat(api): add it\n\nTask: api\nWhy: needed").passes();
    commit(&f, "fixup! feat(api): add it").passes();
    commit(&f, "Update files").fails_with("wrong form");
    commit(&f, "feat: x").fails_with("needs a `Task:`");
    let credited = "docs: x\n\nCo-authored-by: Tool <tool@example.com>";
    commit(&f, credited).fails_with("credit line");
    commit(&f, "fixup! x\n\nCo-authored-by: Tool <tool@example.com>").fails_with("credit line");
    assert_eq!(f.git(&["rev-list", "--count", "main..topic"]), "3");
}

#[test]
fn only_the_owner_commits() {
    let f = hooked();
    f.git(&["config", "user.email", "someone@example.com"]);
    let ran = commit(&f, "docs: x");
    ran.fails_with("not the repository owner (different address)");
    f.git(&["config", "user.email", crate::fixture::OWNER.1]);
    let other = f.try_git(&["commit", "--allow-empty", "--author=Tool <t@x>", "-m", "docs: x"]);
    other.fails_with("the author is not the repository owner (different name)");
}

#[test]
fn files_are_checked_before_a_commit() {
    let f = hooked();
    f.write("cache.sqlite", "x");
    f.git(&["add", "."]);
    commit(&f, "docs: x").fails_with("cache.sqlite looks like a database");
    assert_eq!(f.git(&["rev-list", "--count", "main..topic"]), "0");
}

#[test]
fn main_is_pushed_only_by_land() {
    let f = hooked();
    commit(&f, "docs: x").passes();
    let before = f.main();
    f.try_git(&["push", "origin", "topic:main"]).fails_with("direct push to main");
    f.try_git(&["push", "origin", ":main"]).fails_with("direct push to main");
    assert_eq!(f.main(), before);
    f.try_git(&["push", "-q", "origin", "topic"]).passes();
    // `land` works with the hooks active.
    f.git(&["switch", "-q", "main"]);
    f.start_work();
    f.xtask(&["land"]).passes();
}

#[test]
fn a_missing_build_is_explained() {
    let f = hooked();
    std::fs::remove_file(f.path("work/target/debug/xtask")).unwrap();
    f.script("bin/cargo", "exit 1");
    commit(&f, "docs: x").fails_with("could not build xtask");
}

fn script(f: &Fixture, name: &str, input: &str) -> Ran {
    f.write_at("input", input);
    let command = format!("sh {SOURCE}/../.claude/hooks/{name} < ../input");
    f.try_run(&f.path("work"), "sh", &["-c", &command])
}

#[test]
fn skipping_hooks_is_denied() {
    let f = Fixture::new();
    let call = |command: &str| {
        let json = serde_json::json!({ "tool_name": "Bash", "tool_input": { "command": command } });
        script(&f, "keep-git-hooks.sh", &json.to_string())
    };
    for command in [
        "git commit --no-verify -m x",
        "git commit -m 'x' --no-verify",
        "git -C sub commit -n -m x",
        "git commit -nm x",
        "git commit -anm x",
        "cd x && git push --no-verify",
        "git -c core.hooksPath=/dev/null commit -m x",
        "git config core.hooksPath /tmp/none",
        "git commit -m x -n",
    ] {
        call(command).fails_with("skips the git hooks");
    }
    for command in [
        "git commit -m 'fix it'",
        "git commit --no-edit --amend",
        "git log -n 5 && git commit -m x",
        "git commit -m x && git log -n 5",
        "cargo xtask setup",
        "git config core.hooksPath .githooks",
        "git push -u origin task/api",
        "grep -rn no-verify .",
    ] {
        call(command).passes();
    }
}

#[test]
fn a_session_starts_even_without_a_build() {
    let f = Fixture::new();
    let ran = script(&f, "session-start.sh", "{}");
    assert!(ran.passes().text.contains("cargo xtask brief"));
    std::fs::create_dir_all(f.path("work/target/debug")).unwrap();
    symlink(env!("CARGO_BIN_EXE_xtask"), f.path("work/target/debug/xtask")).unwrap();
    let ran = script(&f, "session-start.sh", "{}");
    assert!(ran.passes().text.contains("Goal: tests pass."), "{}", ran.text);
    assert!(ran.text.lines().count() <= 40);
}
