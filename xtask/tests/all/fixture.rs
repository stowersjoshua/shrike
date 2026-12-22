//! A throwaway project: a bare repository as the server, a clone to work in, and fakes for
//! `./dev/run` and `gh`. Nothing here touches the real repository, its remote or its settings.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

pub const OWNER: (&str, &str) = ("Olive Owner", "owner@example.com");

pub struct Fixture {
    dir: tempfile::TempDir,
}

/// Exit status and everything printed.
#[derive(Debug)]
pub struct Ran {
    pub ok: bool,
    pub text: String,
}

impl Ran {
    #[track_caller]
    pub fn passes(&self) -> &Self {
        assert!(self.ok, "should have passed:\n{}", self.text);
        self
    }

    /// Failed with this text, and with all three parts of an explanation.
    #[track_caller]
    pub fn fails_with(&self, text: &str) -> &Self {
        assert!(!self.ok, "should have failed with `{text}`:\n{}", self.text);
        for part in ["what: ", "why:  ", "fix:  ", text] {
            assert!(self.text.contains(part), "`{part}` is missing in:\n{}", self.text);
        }
        self
    }
}

impl Fixture {
    pub fn new() -> Self {
        let fixture = Self { dir: tempfile::tempdir().unwrap() };
        fs::create_dir(fixture.path("bin")).unwrap();
        fixture.run(&fixture.path(""), "git", &["init", "-q", "--bare", "-b", "main", "server"]);
        fixture.clone_as("work");

        fixture.write("AGENTS.md", "# Example\n\n**Goal:** tests\npass.\n\n## Rules\n");
        fixture.write(".gitignore", "/target\n");
        fixture.write(
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/*\"]\nresolver = \"3\"\n\n[workspace.lints]\n",
        );
        fixture.add_crate("api", "");
        fixture.write("docs/capabilities/sync.toml", CAPABILITY);
        fixture.task("api", "owns = [\"crates/api/**\"]\nreview = false");
        // Notes the commit it checks, lets a test interfere, and fails if told to.
        fixture.script(
            "work/dev/run",
            "[ \"$1\" = --has-image ] && exit 1\n\
             echo \"$(git rev-parse HEAD) $*\" >> ../gate.log\n\
             [ ! -f ../gate.sh ] || sh ../gate.sh",
        );
        // Answers like gh: with the file if there is one, otherwise there is no pull request.
        fixture.script(
            "bin/gh",
            "echo \"$*\" >> \"$FIXTURE/gh.log\"\n\
             [ -f \"$FIXTURE/pr.json\" ] && exec cat \"$FIXTURE/pr.json\"\n\
             echo 'no pull requests found for branch' >&2; exit 1",
        );
        fixture.commit("chore: start");
        fixture.git(&["push", "-q", "-u", "origin", "main"]);
        fixture
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    pub fn clone_as(&self, name: &str) {
        self.run(&self.path(""), "git", &["clone", "-q", "server", name]);
        for (key, value) in [("user.name", OWNER.0), ("user.email", OWNER.1)] {
            self.run(&self.path(name), "git", &["config", key, value]);
        }
    }

    fn command(&self, dir: &Path, program: &str) -> Command {
        let mut command = Command::new(program);
        let path = std::env::var("PATH").unwrap();
        command
            .current_dir(dir)
            .env("PATH", format!("{}:{path}", self.path("bin").display()))
            .env("FIXTURE", self.path(""))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            // The tests act as the host, even when they run in the image.
            .env_remove("WRIKE_CLIENT_DEV")
            .env_remove("WRIKE_CLIENT_LAND");
        for variable in ["GIT_DIR", "GIT_INDEX_FILE", "GIT_WORK_TREE", "GIT_PREFIX"] {
            command.env_remove(variable);
        }
        command
    }

    pub fn try_run(&self, dir: &Path, program: &str, args: &[&str]) -> Ran {
        let Output { status, stdout, stderr } =
            self.command(dir, program).args(args).output().unwrap();
        let text = String::from_utf8_lossy(&stdout) + String::from_utf8_lossy(&stderr);
        Ran { ok: status.success(), text: text.into_owned() }
    }

    #[track_caller]
    pub fn run(&self, dir: &Path, program: &str, args: &[&str]) -> String {
        let ran = self.try_run(dir, program, args);
        assert!(ran.ok, "{program} {args:?}:\n{}", ran.text);
        ran.text.trim_end().to_owned()
    }

    #[track_caller]
    pub fn git(&self, args: &[&str]) -> String {
        self.run(&self.path("work"), "git", args)
    }

    pub fn try_git(&self, args: &[&str]) -> Ran {
        self.try_run(&self.path("work"), "git", args)
    }

    pub fn xtask(&self, args: &[&str]) -> Ran {
        self.xtask_in("work", args)
    }

    pub fn xtask_in(&self, clone: &str, args: &[&str]) -> Ran {
        self.try_run(&self.path(clone), env!("CARGO_BIN_EXE_xtask"), args)
    }

    /// Writes a file in the clone.
    pub fn write(&self, path: &str, text: &str) {
        self.write_at(&format!("work/{path}"), text);
    }

    pub fn write_at(&self, path: &str, text: &str) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    pub fn script(&self, path: &str, body: &str) {
        self.write_at(path, &format!("#!/bin/sh\n{body}\n"));
        fs::set_permissions(self.path(path), fs::Permissions::from_mode(0o755)).unwrap();
    }

    pub fn add_crate(&self, name: &str, dependencies: &str) {
        self.write(
            &format!("crates/{name}/Cargo.toml"),
            &format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
                 [dependencies]\n{dependencies}\n[lints]\nworkspace = true\n"
            ),
        );
        self.write(&format!("crates/{name}/src/lib.rs"), "//! Example.\n");
    }

    pub fn task(&self, slug: &str, fields: &str) {
        self.write(&format!("docs/tasks/{slug}.toml"), &format!("goal = \"g\"\n{fields}\n"));
    }

    /// Commits everything, without hooks unless the test activated them.
    pub fn commit(&self, message: &str) {
        self.git(&["add", "--all"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    /// Commits on main and pushes, as the planner does.
    pub fn commit_to_main(&self, message: &str) {
        self.commit(message);
        self.git(&["push", "-q", "origin", "main"]);
    }

    /// Claims the task `api` and commits one good change.
    pub fn start_work(&self) {
        self.xtask(&["task", "claim", "api"]).passes();
        self.write("crates/api/src/lib.rs", "//! Changed.\n");
        self.commit("feat(api): change it\n\nTask: api\nWhy: a test needs it");
        self.git(&["push", "-q"]);
    }

    pub fn server(&self, args: &[&str]) -> String {
        self.run(&self.path("server"), "git", args)
    }

    pub fn main(&self) -> String {
        self.server(&["rev-parse", "main"])
    }

    pub fn gates(&self) -> Vec<String> {
        let log = fs::read_to_string(self.path("gate.log")).unwrap_or_default();
        log.lines().map(str::to_owned).collect()
    }

    pub fn pull_request(&self, body: &str, comments: &[&str]) {
        let comments: Vec<_> =
            comments.iter().map(|body| serde_json::json!({ "body": body })).collect();
        let answer = serde_json::json!({
            "number": 7, "title": "feat(api): change it", "body": body, "comments": comments,
        });
        self.write_at("pr.json", &answer.to_string());
    }
}

const CAPABILITY: &str = r#"
id = "sync"
priority = "P0"
outcome = "o"
[[criteria]]
id = "delta"
given = "g"
when = "w"
then = "t"
[[criteria]]
id = "offline"
given = "g"
when = "w"
then = "t"
"#;
