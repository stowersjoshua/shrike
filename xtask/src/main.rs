//! Checks, task claims and landing: `cargo xtask <command>`.
//!
//! It also runs on the host, whose compiler is older and has no GTK headers. So this crate has
//! few dependencies, and whatever compiles the product goes through `./dev/run`.

#![expect(clippy::print_stdout, clippy::print_stderr, reason = "a command line tool prints")]

mod arch;
mod brief;
mod caps;
mod check;
mod claims;
mod commits;
mod docs;
mod doctor;
mod garden;
mod github;
mod glob;
mod hygiene;
mod land;
mod repo;
mod report;
mod sh;
mod shot;
mod spelling;
mod tasks;
mod workspace;

use report::{Problem, Res, finish};
use std::process::ExitCode;

const HELP: &str = "\
cargo xtask <command>

  setup                     activate the git hooks, build the image, run doctor
  doctor                    say what is missing on this machine
  brief                     goal, your task, unproven criteria, last landings
  check                     format, words, documents, boundaries, lints, and the tests
                            of changed crates and the crates that use them
  check --full              the same with all tests, and cargo-deny
  check <name>…             only: fmt typos docs hygiene arch caps commits lint test deny
  check commits [<from>..<to>] [--pr <number>]
  caps                      which criteria have a test
  task new <slug> [goal]    write a task file
  task next                 tasks that can start, and why others cannot
  task claim <slug>         take a task: creates and pushes its branch
  task release [<slug>] [--blocked \"<reason>\" | --discard]
  land [--dry-run] [--message <file>]
                            squash onto main, check exactly that, push (on the host)
  garden                    stale claims, landed branches, expired lessons
  shot <scene> [options]    draw a scene of the application; --help explains the options
  golden [<scene>…] [--accept]
                            compare scenes with tests/golden";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match dispatch(&args) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(problem) => {
            finish(&[problem]);
            ExitCode::FAILURE
        }
    }
}

fn dispatch(args: &[String]) -> Res<bool> {
    let (command, rest) = args.split_first().map_or(("help", args), |(c, rest)| (c.as_str(), rest));
    if ["help", "--help", "-h"].contains(&command) {
        println!("{HELP}");
        return Ok(true);
    }
    repo::enter()?;
    match command {
        "setup" => doctor::setup(),
        "doctor" => doctor::doctor(),
        "brief" => done(brief::show()),
        "check" => check::command(rest),
        "caps" => caps::status(),
        "task" => done(claims::command(rest)),
        "land" => done(land::command(rest)),
        "garden" => done(garden::run()),
        "shot" => shot::shot(rest),
        "golden" => shot::golden(rest),
        // Called by .githooks/commit-msg.
        "commit-msg" => match rest {
            [file] => Ok(finish(&commits::hook(file)?)),
            _ => Err(Problem::new(
                "commit-msg needs the message file",
                "git passes it to the hook",
                "commit normally; this command is not meant to be typed",
            )),
        },
        _ => Err(Problem::new(
            format!("unknown command `{command}`"),
            "xtask only knows the commands in its help",
            "cargo xtask help",
        )),
    }
}

fn done(result: Res<()>) -> Res<bool> {
    result.map(|()| true)
}
