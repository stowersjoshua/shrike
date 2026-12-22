//! Checks that need a repository around them.

use crate::fixture::Fixture;

const RULES: &str =
    "[restricted]\ngtk4 = [\"ui-*\"]\n[crates]\napi = []\nstore = [\"api\"]\n[dev]\n";

#[test]
fn boundaries_are_read_from_the_manifests() {
    let f = Fixture::new();
    f.write("xtask/arch.toml", RULES);
    f.add_crate("store", "api = { path = \"../api\" }\n");
    f.xtask(&["check", "arch"]).passes();

    // Renaming a dependency does not hide it.
    f.add_crate("api", "tk = { package = \"gtk4\", version = \"0.11\" }\n");
    f.xtask(&["check", "arch"]).fails_with("api must not depend on gtk4");

    f.add_crate("api", "");
    f.add_crate("extra", "");
    f.xtask(&["check", "arch"]).fails_with("crate extra is not in xtask/arch.toml");

    std::fs::remove_dir_all(f.path("work/crates/extra")).unwrap();
    f.write("crates/api/Cargo.toml", "[package]\nname = \"api\"\nversion = \"0.1.0\"\n");
    f.xtask(&["check", "arch"]).fails_with("api does not use the workspace lints");
}

#[test]
fn a_proof_cannot_disappear() {
    let f = Fixture::new();
    let test = "#[test]\nfn cap_sync__delta_shows_changes() {}\n";
    f.write("crates/api/src/lib.rs", test);
    let text = f.xtask(&["caps"]).passes().text.clone();
    assert!(text.contains("1/2  unproven: offline") && text.contains("1 of 2"), "{text}");
    f.commit_to_main("test: prove it\n\nTask: api");
    f.xtask(&["check", "caps"]).passes();

    f.write("crates/api/src/lib.rs", &test.replace("fn cap", "#[ignore]\nfn cap"));
    f.xtask(&["check", "caps"]).fails_with("sync/delta was proven and now has no test");
    // Moving or renaming the test is fine.
    f.write("crates/api/src/lib.rs", "");
    f.write("crates/api/tests/sync.rs", &test.replace("_shows_changes", ""));
    f.xtask(&["check", "caps"]).passes();
    f.write("crates/api/tests/more.rs", "fn cap_sync__typo() {}");
    f.xtask(&["check", "caps"]).fails_with("start it with one of: delta, offline");
    // Once on main it no longer stops others, but the report still names it.
    f.commit_to_main("test: a wrong name\n\nTask: api");
    f.xtask(&["check", "caps"]).passes();
    f.xtask(&["caps"]).fails_with("cap_sync__typo");
}

#[test]
fn goals_and_code_change_separately() {
    let f = Fixture::new();
    let path = f.path("work/docs/capabilities/sync.toml");
    let easier = std::fs::read_to_string(path).unwrap().replace("\"t\"", "\"easier\"");
    f.write("docs/capabilities/sync.toml", &easier);
    f.xtask(&["check", "caps"]).passes();
    f.write("crates/api/src/lib.rs", "//! Changed.\n");
    f.xtask(&["check", "caps"]).fails_with("edits both docs/capabilities and crates");
}

#[test]
fn documents_point_to_real_things() {
    let f = Fixture::new();
    f.xtask(&["check", "docs"]).passes();
    f.write("README.md", "See `docs/adr/none.md` and [this](crates/api/Cargo.toml).\n");
    f.xtask(&["check", "docs"]).fails_with("README.md points to docs/adr/none.md");
    f.write("README.md", "Fine.\n");
    f.write("crates/api/CLAUDE.md", "x\n");
    f.xtask(&["check", "docs"]).fails_with("CLAUDE.md exists");
    std::fs::remove_file(f.path("work/crates/api/CLAUDE.md")).unwrap();

    f.task("api", "owns = [\"crates/api/**\"]\nreview = false\nneeds = [\"nothing\"]");
    f.xtask(&["check", "docs"]).fails_with("needs unknown task `nothing`");
    f.task("api", "owns = [\"crates/api/**\"]\nreview = false\nstatus = \"done\"");
    f.xtask(&["check", "docs"]).fails_with("is not a valid task");
}

#[test]
fn decisions_are_superseded_not_rewritten() {
    let f = Fixture::new();
    let decision = "# A\n\nWe do A.\n\n**Enforced by** unenforced.\n";
    f.write("docs/adr/a.md", decision);
    f.commit_to_main("docs: decide");
    f.write("docs/adr/a.md", &decision.replace("do A", "do B"));
    f.xtask(&["check", "docs"]).fails_with("docs/adr/a.md was rewritten");
    f.write("docs/adr/a.md", &format!("{decision}\n**Superseded by** b.md\n"));
    f.xtask(&["check", "docs"]).passes();
}

#[test]
fn the_owners_address_stays_out_of_files() {
    let f = Fixture::new();
    f.write("README.md", &format!("Write to {}.\n", crate::fixture::OWNER.1));
    let ran = f.xtask(&["check", "hygiene"]);
    ran.fails_with("README.md contains the owner's address");
}

#[test]
fn ranges_and_branches_are_judged_differently() {
    let f = Fixture::new();
    f.start_work();
    f.write("crates/api/src/lib.rs", "//! Later.\n");
    f.commit("address the review");
    // Only the first message lands, but every commit on main must be complete.
    f.xtask(&["check", "commits"]).passes();
    f.xtask(&["check", "commits", "main..HEAD"])
        .fails_with("`address the review` has the wrong form");
    f.pull_request("Co-authored-by: Tool <t@example.com>", &[]);
    f.xtask(&["check", "commits", "--pr", "7"]).fails_with("pull request 7: credit line");
}

#[test]
fn unknown_checks_do_not_pass() {
    let f = Fixture::new();
    f.xtask(&["check", "atch"]).fails_with("unknown check `atch`");
    f.xtask(&["verify"]).fails_with("unknown command");
    f.xtask(&["shot", "gantt"]).fails_with("no screenshot tool");
}

#[test]
fn work_outside_the_task_is_noted_early() {
    let f = Fixture::new();
    f.start_work();
    f.write("README.md", "Not mine.\n");
    let ran = f.xtask(&["check", "docs"]);
    assert!(ran.passes().text.contains("files outside `owns` of task api: README.md"));
}

#[test]
fn spelling_is_checked_in_messages_and_pull_requests() {
    let f = Fixture::new();
    // An image that contains a `typos` which knows one wrong word.
    f.script(
        "work/dev/run",
        "[ \"$1\" = --has-image ] && exit 0\n\
         for file; do :; done\n\
         [ -f \"$file\" ] && grep -q wrongword \"$file\" || exit 0\n\
         echo \"./$file:1:1: error: \\`wrongword\\` should be \\`right\\`\"; exit 2",
    );
    f.commit_to_main("chore: image");
    f.write_at("message", "docs: a wrongword\n");
    f.xtask(&["commit-msg", "../message"]).fails_with("this commit, spelling:");
    f.write_at("message", "docs: a word\n\n# wrongword in a comment\n");
    f.xtask(&["commit-msg", "../message"]).passes();

    f.start_work();
    f.pull_request("A wrongword.", &[]);
    f.xtask(&["land"]).fails_with("pull request 7, spelling:");
    f.pull_request("Fine.", &[]);
    f.write_at("message", "test(api): a wrongword\n\nTask: api\n");
    let ran = f.xtask(&["land", "--message", "../message"]);
    ran.fails_with("line 1:1: error: `wrongword`");
    f.xtask(&["land"]).passes();
}
