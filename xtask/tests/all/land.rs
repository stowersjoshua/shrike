//! Landing against a local bare repository. The gate is a fake; what matters is what is pushed.

use crate::fixture::{Fixture, OWNER};

/// Everything is as before: main, the branch, the files.
#[track_caller]
fn nothing_happened(f: &Fixture, main: &str, head: &str) {
    assert_eq!(f.main(), main, "main moved");
    assert_eq!(f.git(&["rev-parse", "task/api"]), head);
    assert_eq!(f.git(&["symbolic-ref", "--short", "HEAD"]), "task/api");
}

fn head(f: &Fixture) -> String {
    f.git(&["rev-parse", "HEAD"])
}

#[test]
fn lands_one_checked_commit() {
    let f = Fixture::new();
    let before = f.main();
    f.start_work();
    f.write("docs/adr/2027-01-01-new.md", "# New\n\n**Enforced by** unenforced.\n");
    f.write("Cargo.lock", "# lock\n");
    f.write("typos.toml", "# words\n");
    f.commit("docs: explain it");
    f.git(&["push", "-q"]);

    f.xtask(&["land"]).passes();

    let landed = f.main();
    assert_eq!(f.server(&["rev-parse", "main^"]), before, "exactly one commit on top of main");
    assert_eq!(f.gates(), [format!("{landed} cargo xtask check --full")], "checked what landed");
    let message = f.server(&["log", "-1", "--format=%an <%ae> %cn <%ce>%n%B", "main"]);
    let owner = format!("{} <{}>", OWNER.0, OWNER.1);
    let expected =
        format!("{owner} {owner}\nfeat(api): change it\n\nTask: api\nWhy: a test needs it");
    assert_eq!(message, expected, "the claim is not in the history");
    let files = f.server(&["diff", "--name-status", "main^", "main"]);
    assert_eq!(
        files,
        "A\tCargo.lock\nM\tcrates/api/src/lib.rs\nA\tdocs/adr/2027-01-01-new.md\n\
         D\tdocs/tasks/api.toml\nA\ttypos.toml"
    );
    // GitHub shows the pull request as merged only if its branch is the landed commit.
    assert_eq!(f.server(&["rev-parse", "task/api"]), landed);
    assert_eq!(head(&f), landed);
    assert_eq!(f.git(&["status", "--porcelain"]), "");
}

#[test]
fn dry_run_pushes_nothing() {
    let f = Fixture::new();
    f.start_work();
    let (main, head) = (f.main(), head(&f));
    let ran = f.xtask(&["land", "--dry-run"]);
    assert!(ran.passes().text.contains("would land"));
    assert_eq!(f.gates().len(), 1);
    nothing_happened(&f, &main, &head);
}

#[test]
fn a_failing_gate_stops_it() {
    let f = Fixture::new();
    f.start_work();
    let (main, head) = (f.main(), head(&f));
    f.write_at("gate.sh", "echo broken; exit 1");
    f.xtask(&["land"]).fails_with("nothing was pushed");
    nothing_happened(&f, &main, &head);
}

#[test]
fn a_gate_that_edits_files_stops_it() {
    let f = Fixture::new();
    f.start_work();
    let (main, head) = (f.main(), head(&f));
    f.write_at("gate.sh", "echo x >> crates/api/src/lib.rs");
    f.xtask(&["land"]).fails_with("the gate changed files");
    nothing_happened(&f, &main, &head);
    assert_eq!(f.git(&["status", "--porcelain"]), "");
}

/// Commits to main from another clone, as a second worker would.
const OTHER_LANDS: &str = "cd ../other && git pull -q && echo x >> other.txt && git add . \
                           && git commit -q -m 'docs: other' && git push -q origin main";

#[test]
fn starts_over_when_main_moves() {
    let f = Fixture::new();
    f.clone_as("other");
    f.start_work();
    f.write_at("gate.sh", &format!("[ -f ../done ] && exit 0; touch ../done; {OTHER_LANDS}"));
    f.xtask(&["land"]).passes();

    let gates = f.gates();
    assert_eq!(gates.len(), 2, "the new tree needs a new gate");
    assert!(gates[1].starts_with(&f.main()) && gates[0] != gates[1]);
    assert_eq!(
        f.server(&["log", "-2", "--format=%s", "main"]),
        "feat(api): change it\ndocs: other"
    );
    assert_eq!(f.server(&["show", "main:other.txt"]), "x");
}

#[test]
fn gives_up_when_main_keeps_moving() {
    let f = Fixture::new();
    f.clone_as("other");
    f.start_work();
    f.write_at("gate.sh", OTHER_LANDS);
    f.xtask(&["land"]).fails_with("main moved 3 times");
    assert_eq!(f.server(&["log", "-1", "--format=%s", "main"]), "docs: other");
}

#[test]
fn continues_after_a_half_finished_landing() {
    let f = Fixture::new();
    f.start_work();
    let before = f.main();
    f.script("server/hooks/update", "[ \"$1\" != refs/heads/main ] || { echo closed; exit 1; }");
    f.xtask(&["land"]).fails_with("the server refused the push to main");
    assert_eq!(f.main(), before);
    assert_ne!(f.server(&["rev-parse", "task/api"]), head(&f), "the branch was already pushed");

    std::fs::remove_file(f.path("server/hooks/update")).unwrap();
    f.xtask(&["land"]).passes();
    assert_eq!(f.server(&["rev-parse", "main^"]), before);
}

#[test]
fn refuses_files_of_other_tasks() {
    let f = Fixture::new();
    f.start_work();
    f.write("crates/other/src/lib.rs", "//! Not mine.\n");
    // Widening the own task does not help: main's copy counts.
    f.task("api", "owns = [\"**\"]\nreview = false");
    f.commit("test(api): more\n\nTask: api");
    f.git(&["push", "-q"]);
    let (main, head) = (f.main(), head(&f));
    let ran = f.xtask(&["land"]);
    ran.fails_with("files outside `owns` of task api: crates/other/src/lib.rs");
    assert!(f.gates().is_empty(), "cheap checks come first");
    nothing_happened(&f, &main, &head);
}

#[test]
fn existing_decisions_are_out_of_scope() {
    let f = Fixture::new();
    f.write("docs/adr/2026-01-01-old.md", "# Old\n\n**Enforced by** unenforced.\n");
    f.commit_to_main("docs: decide");
    f.start_work();
    f.write("docs/adr/2026-01-01-old.md", "# Changed\n\n**Enforced by** unenforced.\n");
    f.commit("docs: change it");
    f.git(&["push", "-q"]);
    f.xtask(&["land"]).fails_with("docs/adr/2026-01-01-old.md");
}

#[test]
fn needs_an_approval_of_exactly_this_change() {
    let f = Fixture::new();
    f.task("api", "owns = [\"crates/api/**\"]\nreview = true");
    f.commit_to_main("docs(plan): review it");
    f.start_work();
    f.xtask(&["land"]).fails_with("needs a review");

    f.pull_request("Good.", &["Looks good to me", "Approved: 0123456789"]);
    let ran = f.xtask(&["land"]);
    ran.fails_with("needs a review");
    let line = ran.text.lines().find(|line| line.contains("gh pr comment 7")).unwrap();
    let approval = line.split('\'').nth(1).unwrap().to_owned();
    assert!(f.gates().is_empty());

    // Another change after the approval needs another approval.
    f.pull_request("Good.", &[&approval]);
    f.write("crates/api/src/lib.rs", "//! Changed again.\n");
    f.commit("test(api): sneak something in\n\nTask: api");
    f.git(&["push", "-q"]);
    f.xtask(&["land"]).fails_with("needs a review");
    f.git(&["reset", "-q", "--hard", "HEAD^"]);
    f.git(&["push", "-q", "--force-with-lease"]);

    // The same change on a newer main does not.
    f.clone_as("other");
    f.run(&f.path("other"), "sh", &["-c", OTHER_LANDS]);
    f.git(&["fetch", "-q"]);
    f.git(&["rebase", "-q", "origin/main"]);
    f.git(&["push", "-q", "--force-with-lease"]);
    f.xtask(&["land"]).passes();
}

#[test]
fn more_lint_exceptions_need_a_review() {
    let f = Fixture::new();
    f.start_work();
    f.write("crates/api/src/lib.rs", "//! x\n#![expect(clippy::all, reason = \"r\")]\n");
    f.commit("test(api): exception\n\nTask: api");
    f.git(&["push", "-q"]);
    f.xtask(&["land"]).fails_with("it adds exceptions to lints");
}

#[test]
fn refuses_credit_anywhere() {
    let f = Fixture::new();
    f.start_work();
    f.pull_request("Text.\n\n\u{1F916} Generated with [Some Tool](https://example.com)", &[]);
    f.xtask(&["land"]).fails_with("pull request 7: credit line");
    f.pull_request("Text.", &[]);

    f.git(&[
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "docs: x\n\nCo-authored-by: Tool <t@example.com>",
    ]);
    f.git(&["push", "-q"]);
    f.xtask(&["land"]).fails_with("credit line: `Co-authored-by: Tool <t@example.com>`");
    assert!(f.gates().is_empty());
}

#[test]
fn refuses_other_authors() {
    let f = Fixture::new();
    f.start_work();
    f.write("crates/api/src/lib.rs", "//! By someone else.\n");
    f.git(&["config", "user.name", "Some Tool"]);
    f.commit("test(api): x\n\nTask: api");
    f.git(&["push", "-q"]);
    f.git(&["config", "user.name", OWNER.0]);
    let ran = f.xtask(&["land"]);
    ran.fails_with("the author is not the repository owner");
    assert!(ran.text.contains("the committer is not") && !ran.text.contains(OWNER.1));
}

#[test]
fn refuses_incomplete_messages_and_takes_a_better_one() {
    let f = Fixture::new();
    f.xtask(&["task", "claim", "api"]).passes();
    f.write("crates/api/src/lib.rs", "//! Changed.\n");
    f.commit("wip");
    f.git(&["push", "-q"]);
    f.xtask(&["land"]).fails_with("the subject `wip` has the wrong form");
    f.write_at("message", "test(api): change it\n\nTask: api\n");
    f.xtask(&["land", "--message", "../message"]).passes();
    assert_eq!(f.server(&["log", "-1", "--format=%s", "main"]), "test(api): change it");
}

#[test]
fn refuses_what_it_cannot_land_safely() {
    let f = Fixture::new();
    f.xtask(&["land"]).fails_with("nothing to land here");
    f.start_work();

    f.write("new.txt", "x");
    f.xtask(&["land"]).fails_with("uncommitted files");
    std::fs::remove_file(f.path("work/new.txt")).unwrap();

    // Someone else pushed to the branch.
    f.clone_as("other");
    let push = "git switch -q task/api && echo y > crates/api/y && git add . \
                && git commit -q -m 'docs: y' && git push -q";
    f.run(&f.path("other"), "sh", &["-c", push]);
    f.xtask(&["land"]).fails_with("has commits that are not in this branch");
    f.git(&["push", "-q", "--force"]);

    // The same lines changed on main.
    let conflict = "git switch -q main && echo '//! Other.' > crates/api/src/lib.rs \
                    && git commit -q -a -m 'docs: other' && git push -q origin main";
    f.run(&f.path("other"), "sh", &["-c", conflict]);
    f.xtask(&["land"]).fails_with("conflicts with main in crates/api/src/lib.rs");
    assert!(f.gates().is_empty());
}

#[test]
fn does_not_run_in_the_container() {
    let f = Fixture::new();
    let xtask = env!("CARGO_BIN_EXE_xtask");
    let ran = f.try_run(&f.path("work"), "env", &["WRIKE_CLIENT_DEV=1", xtask, "land"]);
    ran.fails_with("runs on the host");
}

#[test]
fn a_task_changed_on_main_meanwhile_still_lands() {
    let f = Fixture::new();
    f.start_work();
    f.git(&["switch", "-q", "main"]);
    f.task("api", "owns = [\"crates/api/**\", \"README.md\"]\nreview = false");
    f.commit_to_main("docs(plan): widen the task");
    f.git(&["switch", "-q", "task/api"]);
    // The change on main is what allows this.
    f.write("README.md", "Now mine.\n");
    f.commit("docs: explain it");
    f.git(&["push", "-q"]);
    f.xtask(&["land"]).passes();
    assert!(!f.server(&["ls-tree", "-r", "--name-only", "main"]).contains("docs/tasks/api.toml"));
}

#[test]
fn a_fetch_in_another_worktree_does_not_confuse_it() {
    let f = Fixture::new();
    f.clone_as("other");
    f.start_work();
    // All worktrees share origin/main, so any of them can move it while the gate runs here.
    let once = format!("[ -f ../done ] && exit 0; touch ../done; ({OTHER_LANDS}) && git fetch -q");
    f.write_at("gate.sh", &once);
    f.xtask(&["land"]).passes();
    assert_eq!(f.gates().len(), 2);
    assert_eq!(f.server(&["show", "main:other.txt"]), "x", "the other change is still there");
}
