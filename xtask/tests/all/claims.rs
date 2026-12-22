//! Claiming and releasing tasks, with several clones of one server.

use crate::fixture::Fixture;

#[test]
fn a_task_is_claimed_once() {
    let f = Fixture::new();
    f.clone_as("other");
    f.xtask(&["task", "claim", "api"]).passes();
    assert_eq!(f.git(&["symbolic-ref", "--short", "HEAD"]), "task/api");
    f.xtask_in("other", &["task", "claim", "api"]).fails_with("cannot be claimed: claimed");
}

#[test]
fn two_claims_at_the_same_moment_have_one_winner() {
    let f = Fixture::new();
    f.clone_as("other");
    // The other machine claims after ours has looked at the server, but before it pushes.
    let xtask = env!("CARGO_BIN_EXE_xtask");
    let claim = format!("cd ../other && env -u GIT_DIR {xtask} task claim api >/dev/null");
    f.script("work/.git/hooks/pre-push", &claim);
    f.xtask(&["task", "claim", "api"]).fails_with("could not claim api");
    assert_eq!(f.git(&["symbolic-ref", "--short", "HEAD"]), "main", "the loser stays where it was");
    let winner = f.run(&f.path("other"), "git", &["rev-parse", "HEAD"]);
    assert_eq!(f.server(&["rev-parse", "task/api"]), winner);
}

#[test]
fn needs_and_shared_files_hold_a_task_back() {
    let f = Fixture::new();
    f.task("late", "owns = [\"crates/late/**\"]\nneeds = [\"api\"]\nreview = false");
    f.task("near", "owns = [\"crates/*/src/lib.rs\"]\nreview = false");
    f.commit_to_main("docs(plan): add tasks");
    f.xtask(&["task", "claim", "late"]).fails_with("needs api");
    f.xtask(&["task", "claim", "none"]).fails_with("no open task `none`");
    f.start_work();
    f.git(&["switch", "-q", "main"]);
    f.xtask(&["task", "claim", "near"]).fails_with("shares files with claimed task api");
    let next = f.xtask(&["task", "next"]);
    assert!(next.passes().text.contains("ready (0)") && next.text.contains("needs api"));

    f.git(&["switch", "-q", "task/api"]);
    f.xtask(&["land"]).passes();
    let next = f.xtask(&["task", "next"]).passes().text.clone();
    assert!(next.contains("ready (2)") && !next.contains("needs"), "{next}");
}

#[test]
fn work_is_not_lost_on_release() {
    let f = Fixture::new();
    f.start_work();
    f.xtask(&["task", "release"]).fails_with("commits that did not land");
    f.write("crates/api/src/lib.rs", "//! More.\n");
    f.commit("test(api): more\n\nTask: api");
    f.xtask(&["task", "release", "--blocked", "no reason"]).fails_with("not pushed");
    f.git(&["push", "-q"]);
    f.xtask(&["task", "release", "--blocked", "the API cannot do it"]).passes();
    assert_eq!(f.server(&["show", "blocked/api:crates/api/src/lib.rs"]), "//! More.");
    assert!(!f.server(&["branch", "--list"]).contains("task/api"));
    f.git(&["switch", "-q", "main"]);
    f.xtask(&["task", "claim", "api"]).fails_with("blocked: the API cannot do it");
}

#[test]
fn an_unused_claim_is_released_simply() {
    let f = Fixture::new();
    f.xtask(&["task", "claim", "api"]).passes();
    f.xtask(&["task", "release"]).passes();
    f.xtask(&["task", "release", "api"]).fails_with("is not claimed");
    f.git(&["switch", "-q", "main"]);
    f.git(&["branch", "-q", "-D", "task/api"]);
    f.xtask(&["task", "claim", "api"]).passes();
    f.write("x", "x");
    f.xtask(&["task", "new", "api"]).fails_with("cannot create");
}

#[test]
fn garden_finds_old_and_finished_claims() {
    let f = Fixture::new();
    f.task("old", "owns = [\"crates/old/**\"]\nreview = false");
    f.commit_to_main("docs(plan): add old");
    f.start_work();
    f.xtask(&["land"]).passes();
    // A claim whose last commit is from 2001.
    let date = "GIT_COMMITTER_DATE=1000000000 +0000";
    let stale = "git switch -q -c task/old origin/main && git commit -q --allow-empty -m 'docs: x' \
                 && git push -q origin task/old";
    f.run(&f.path("work"), "env", &[date, "sh", "-c", stale]);
    let text = f.xtask(&["garden"]).passes().text.clone();
    assert!(text.contains("landed branch: git push origin --delete task/api"), "{text}");
    assert!(text.contains("task release old --blocked"), "{text}");
}

#[test]
fn a_fresh_branch_has_no_task() {
    let f = Fixture::new();
    f.write("x", "x");
    f.commit_to_main("docs: x\n\nTask: api");
    f.git(&["switch", "-q", "-c", "fresh"]);
    let text = f.xtask(&["brief"]).passes().text.clone();
    assert!(text.contains("No task claimed here. Ready: api"), "{text}");
    f.git(&["switch", "-q", "main"]);
    f.start_work();
    let text = f.xtask(&["brief"]).passes().text.clone();
    assert!(
        text.contains("Task api: g") && text.contains("you may change: crates/api/**"),
        "{text}"
    );
}
