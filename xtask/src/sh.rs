//! Running git and other programs.

use crate::report::{Problem, Res};
use std::io::Write;
use std::process::{Command, Stdio};

#[derive(Debug)]
pub struct Out {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Runs a program and captures its output. Fails only if it cannot be started.
pub fn run(program: &str, args: &[&str]) -> Res<Out> {
    run_with(program, args, &[], None)
}

pub fn run_with(
    program: &str,
    args: &[&str],
    env: &[(&str, &str)],
    stdin: Option<&str>,
) -> Res<Out> {
    let cannot = |error: std::io::Error| {
        Problem::new(
            format!("cannot run `{program}`: {error}"),
            "this command needs it",
            format!("install {program}, or run `cargo xtask doctor` to see what is missing"),
        )
    };
    let mut child = Command::new(program)
        .args(args)
        .envs(env.iter().copied())
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(cannot)?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        // A program that exits early closes the pipe; its exit status tells the story.
        let _ = pipe.write_all(text.as_bytes());
    }
    let output = child.wait_with_output().map_err(cannot)?;
    Ok(Out {
        ok: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// Runs a program that talks to the user directly.
pub fn run_visible(program: &str, args: &[&str], env: &[(&str, &str)]) -> Res<bool> {
    let status =
        Command::new(program).args(args).envs(env.iter().copied()).status().map_err(|error| {
            Problem::new(
                format!("cannot run `{program}`: {error}"),
                "this command needs it",
                "run it from a complete checkout of the repository",
            )
        })?;
    Ok(status.success())
}

/// Output of a git command that is expected to succeed, without the trailing newline.
pub fn git(args: &[&str]) -> Res<String> {
    git_with(args, &[], None)
}

pub fn git_with(args: &[&str], env: &[(&str, &str)], stdin: Option<&str>) -> Res<String> {
    let out = run_with("git", args, env, stdin)?;
    if out.ok {
        return Ok(out.stdout.trim_end_matches('\n').to_owned());
    }
    Err(Problem::new(
        format!("`git {}` failed: {}", args.join(" "), out.stderr.trim()),
        "the command needs its result",
        "fix what git reports, then run the same command again",
    ))
}

/// Output of a git command whose failure just means "no such thing".
pub fn git_maybe(args: &[&str]) -> Option<String> {
    let out = run("git", args).ok()?;
    out.ok.then(|| out.stdout.trim_end_matches('\n').to_owned())
}

pub fn in_container() -> bool {
    std::env::var_os("WRIKE_CLIENT_DEV").is_some()
}
