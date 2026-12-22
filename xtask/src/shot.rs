//! `shot` and `golden`: pictures of the application without a desktop.
//!
//! The tool itself is an example of `app`, because it needs GTK. This only forwards to it, so
//! that all commands are found in one place.

use crate::report::{Problem, Res};
use crate::sh::{in_container, run_visible};

const TOOL: [&str; 9] =
    ["cargo", "run", "--quiet", "--package", "app", "--example", "shot", "--locked", "--"];

pub fn shot(args: &[String]) -> Res<bool> {
    forward(args)
}

pub fn golden(args: &[String]) -> Res<bool> {
    forward(&[&["golden".to_owned()], args].concat())
}

fn forward(args: &[String]) -> Res<bool> {
    if !std::path::Path::new("crates/app/examples/shot").is_dir() {
        return Err(Problem::new(
            "this checkout has no screenshot tool",
            "it is the example `shot` of crates/app",
            "rebase on origin/main",
        ));
    }
    let args: Vec<&str> = TOOL.into_iter().chain(args.iter().map(String::as_str)).collect();
    if in_container() {
        run_visible(args[0], &args[1..], &[])
    } else {
        run_visible("./dev/run", &args, &[])
    }
}
