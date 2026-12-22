//! Documents: what they point to exists, and they stay small.

use crate::repo;
use crate::report::{Problem, Res};
use crate::sh::git;
use std::path::Path;

/// Background reading. It describes options and proposals, so only its links must work.
const BACKGROUND: [&str; 2] = ["docs/research/", "docs/design/"];
const COMMANDS: [&str; 11] = [
    "setup", "doctor", "brief", "check", "caps", "task", "land", "garden", "shot", "golden", "help",
];

pub fn check(base: &str) -> Res<Vec<Problem>> {
    let mut problems = Vec::new();
    for path in repo::all_files()? {
        let name = path.rsplit('/').next().unwrap_or(&path);
        if ["CLAUDE.md", "CLAUDE.local.md"].contains(&name) {
            problems.push(Problem::new(
                format!("{path} exists"),
                "Claude Code stops reading AGENTS.md as soon as it finds this file",
                "move its content to AGENTS.md or a check, and delete it",
            ));
        }
        if path.ends_with(".md") {
            let text = repo::read(&path)?;
            let exists = |target: &str| Path::new(target).exists();
            problems.extend(links(&path, &text, &exists));
            if !BACKGROUND.iter().any(|dir| path.starts_with(dir)) {
                problems.extend(references(&path, &text, &exists));
                problems.extend(shape(&path, &text));
            }
        }
        if path.starts_with("docs/lessons/") && path.ends_with(".toml") {
            problems.extend(crate::garden::Lesson::parse(&path, &repo::read(&path)?).err());
        }
    }
    problems.extend(rewritten_decisions(base)?);
    problems.extend(crate::tasks::check());
    Ok(problems)
}

/// Relative Markdown links.
fn links(path: &str, text: &str, exists: &dyn Fn(&str) -> bool) -> Vec<Problem> {
    let dir = path.rsplit_once('/').map(|(dir, _)| format!("{dir}/")).unwrap_or_default();
    let mut problems = Vec::new();
    for rest in text.split("](").skip(1) {
        let target = rest.split([')', ' ', '#']).next().unwrap_or_default();
        let external = target.contains("://") || target.starts_with("mailto:");
        if !target.is_empty() && !external && !exists(&format!("{dir}{target}")) {
            problems.push(missing(path, target));
        }
    }
    problems
}

/// Paths and commands in backticks.
fn references(path: &str, text: &str, exists: &dyn Fn(&str) -> bool) -> Vec<Problem> {
    let mut problems = Vec::new();
    for code in code_spans(text) {
        for (at, _) in code.match_indices("cargo xtask ") {
            let word = code[at + "cargo xtask ".len()..].split_whitespace().next();
            if let Some(word) = word.filter(|w| w.bytes().all(|b| b.is_ascii_lowercase()))
                && !COMMANDS.contains(&word)
            {
                problems.push(Problem::new(
                    format!("{path} mentions `cargo xtask {word}`, which does not exist"),
                    "agents run the commands they read, without checking them first",
                    format!("use one of: {}", COMMANDS.join(", ")),
                ));
            }
        }
        for word in code.split_whitespace() {
            let word = word.trim_start_matches("./").trim_end_matches([',', '.', ':', ';']);
            if is_path(word) && !exists(word) {
                problems.push(missing(path, word));
            }
        }
    }
    problems
}

/// Text between backticks. This includes fenced blocks: three backticks are an odd number too.
fn code_spans(text: &str) -> impl Iterator<Item = &str> {
    text.split('`').skip(1).step_by(2)
}

/// Whether a word names a file of this repository, as opposed to a pattern or something else.
fn is_path(word: &str) -> bool {
    const TOP: [&str; 8] =
        ["crates/", "docs/", "xtask/", "dev/", "tests/", ".githooks/", ".github/", ".claude/"];
    !word.contains(['*', '<', '{', '…', '$', '=', '(', '|', '"'])
        && TOP.iter().any(|top| word.starts_with(top))
}

fn missing(path: &str, target: &str) -> Problem {
    Problem::new(
        format!("{path} points to {target}, which does not exist"),
        "readers trust documents over code, so a stale pointer sends them the wrong way",
        "correct the path, or delete the sentence if it is no longer true",
    )
}

/// Size limits, and required or banned sections.
fn shape(path: &str, text: &str) -> Vec<Problem> {
    let mut problems = Vec::new();
    let lines = text.lines().count();
    let limit = match path {
        "AGENTS.md" => Some((100, 6 * 1024)),
        _ if path.ends_with("/AGENTS.md") => Some((40, 3 * 1024)),
        _ => None,
    };
    if let Some((max_lines, max_bytes)) = limit
        && (lines > max_lines || text.len() > max_bytes)
    {
        problems.push(Problem::new(
            format!("{path} has {lines} lines and {} bytes", text.len()),
            format!("every session pays for it; the limit is {max_lines} lines, {max_bytes} bytes"),
            "turn a rule into a check, move background to docs, or drop what the code shows",
        ));
    }
    let headings = text.lines().filter(|line| line.starts_with('#'));
    for heading in headings.map(|line| line.trim_start_matches('#').trim().to_lowercase()) {
        if ["status", "current status", "progress", "todo", "changelog"].contains(&heading.as_str())
        {
            problems.push(Problem::new(
                format!("{path} has a section `{heading}`"),
                "written status goes stale and is then believed",
                "delete it; `cargo xtask caps`, `cargo xtask brief` and git log compute status",
            ));
        }
    }
    if path.starts_with("docs/adr/") && !text.contains("**Enforced by**") {
        problems.push(Problem::new(
            format!("{path} does not say what enforces it"),
            "a decision without a check is only a wish, and the reader should know which it is",
            "end with `**Enforced by** <check>.` or `**Enforced by** unenforced.`",
        ));
    }
    problems
}

/// Decisions that were edited instead of superseded.
fn rewritten_decisions(base: &str) -> Res<Vec<Problem>> {
    let stat = git(&["diff", "--numstat", "--no-renames", base, "--", "docs/adr"])?;
    let rewritten = stat.lines().filter_map(|line| {
        let mut fields = line.split('\t');
        let (_, removed, path) = (fields.next()?, fields.next()?, fields.next()?);
        (removed != "0").then_some(path)
    });
    Ok(rewritten
        .map(|path| {
            Problem::new(
                format!("{path} was rewritten or removed"),
                "a decision records what was known then; later readers need both versions",
                "restore it, add a new decision, and only add a line `**Superseded by** <file>`",
            )
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whats(problems: Vec<Problem>) -> String {
        problems.into_iter().map(|p| p.what + "\n").collect()
    }

    fn exists(path: &str) -> bool {
        ["dev/run", "docs/research/../adr/a.md"].contains(&path)
    }

    #[test]
    fn finds_dead_references() {
        let text = "Read `docs/tasks/<slug>.toml`, `crates/ui-*` and `docs/nowhere.md`.\n\
                    Run `./dev/run cargo xtask verify` or `cargo xtask <name>`.\n\
                    ```sh\ncargo xtask land\n./xtask/none.sh\n```\n";
        let found = whats(references("AGENTS.md", text, &exists));
        assert_eq!(found.lines().count(), 3, "{found}");
        assert!(found.contains("docs/nowhere.md") && found.contains("xtask/none.sh"));
        assert!(found.contains("`cargo xtask verify`"));
    }

    #[test]
    fn finds_dead_links() {
        let text = "[a](none.md#part) [b](https://example.com/x) [c](#here) [d](../adr/a.md)";
        let found = whats(links("docs/research/x.md", text, &exists));
        assert_eq!(found, "docs/research/x.md points to none.md, which does not exist\n");
    }

    #[test]
    fn limits_size_and_sections() {
        assert!(whats(shape("AGENTS.md", &"x\n".repeat(101))).contains("101 lines"));
        assert!(whats(shape("AGENTS.md", &"x".repeat(7000))).contains("7000 bytes"));
        assert_eq!(whats(shape("docs/notes.md", &"x\n".repeat(101))), "");
        assert!(whats(shape("README.md", "## Current status\n")).contains("current status"));
        assert!(whats(shape("docs/adr/a.md", "# A\n")).contains("what enforces it"));
    }
}
