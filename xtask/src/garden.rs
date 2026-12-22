//! `garden`: things that need tending but must never break an unrelated change.

use crate::claims::{Board, now};
use crate::repo::{self, MAIN};
use crate::report::{Problem, Res};
use crate::sh::{git, git_maybe};
use serde::Deserialize;

const STALE_HOURS: u64 = 4;

/// Something that went wrong twice, and what now prevents it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lesson {
    pub lesson: String,
    /// Commits where it went wrong or was fixed.
    pub evidence: Vec<String>,
    /// The check, test or type that prevents it, or "unenforced".
    pub enforced_by: String,
    /// When to try again without the rule, as `YYYY-MM-DD`.
    pub retest_by: String,
}

impl Lesson {
    pub fn parse(path: &str, text: &str) -> Res<Self> {
        let bad = |what: String| {
            Problem::new(
                format!("{path} is not a valid lesson: {what}"),
                "rules that nobody can trace or retire pile up",
                "use lesson, evidence (at least two commits), enforced_by and retest_by \
                 (YYYY-MM-DD, 90 days ahead)",
            )
        };
        let lesson: Self = toml::from_str(text).map_err(|error| bad(error.to_string()))?;
        if lesson.evidence.len() < 2 || lesson.lesson.trim().is_empty() {
            return Err(bad("a lesson needs a text and two occurrences".into()));
        }
        let date: Vec<&str> = lesson.retest_by.split('-').collect();
        let digits = |s: &str, n| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
        if !matches!(date[..], [y, m, d] if digits(y, 4) && digits(m, 2) && digits(d, 2)) {
            return Err(bad(format!("retest_by is `{}`", lesson.retest_by)));
        }
        Ok(lesson)
    }
}

pub fn run() -> Res<()> {
    let board = Board::fetch()?;
    let mut found = Vec::new();
    let now = now()?.as_secs();
    for (slug, commit) in &board.claimed {
        if git_maybe(&["merge-base", "--is-ancestor", commit, MAIN]).is_some() {
            found.push(format!("landed branch: git push origin --delete task/{slug}"));
            continue;
        }
        if !board.tasks.contains_key(slug) {
            found.push(format!("claim without a task on main: task/{slug}"));
        }
        let pushed = git(&["log", "-1", "--format=%ct", commit])?.parse().unwrap_or(now);
        let hours = now.saturating_sub(pushed) / 3600;
        if hours >= STALE_HOURS {
            found.push(format!(
                "stale claim, {hours} h without a commit: \
                 cargo xtask task release {slug} --blocked \"no push for {hours} h\""
            ));
        }
    }
    for slug in board.blocked.keys() {
        let obstacle = board.tasks.get(slug).and_then(|task| board.obstacle(slug, task));
        found.push(format!("{slug} is {}", obstacle.unwrap_or("blocked, without a task".into())));
    }
    for (slug, task) in &board.tasks {
        if task.capabilities.is_empty() {
            found.push(format!("task {slug} serves no capability: delete it or say why it stays"));
        }
    }
    let today = git(&["log", "-1", "--format=%cs", MAIN])?;
    for path in repo::all_files()? {
        if path.starts_with("docs/adr/")
            && repo::read(&path)?.contains("**Enforced by** unenforced")
        {
            found.push(format!("decision without a check: {path}"));
        }
        if path.starts_with("docs/lessons/") && path.ends_with(".toml") {
            let lesson = Lesson::parse(&path, &repo::read(&path)?)?;
            if lesson.enforced_by == "unenforced" {
                found.push(format!("lesson without a check: {path}"));
            }
            // ISO dates sort as text.
            if lesson.retest_by <= today {
                found.push(format!("retest without its rule, delete if it stays fixed: {path}"));
            }
        }
    }
    for path in crate::hygiene::long_files()? {
        found.push(format!("too long, split it when you next work there: {path}"));
    }
    println!("{} things to tend", found.len());
    for line in found {
        println!("- {line}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lessons_need_evidence_and_a_date() {
        let text = |evidence: &str, date: &str| {
            format!(
                "lesson = \"l\"\nevidence = {evidence}\nenforced_by = \"e\"\nretest_by = \"{date}\""
            )
        };
        assert!(Lesson::parse("p", &text("[\"a\", \"b\"]", "2027-03-01")).is_ok());
        assert!(Lesson::parse("p", &text("[\"a\"]", "2027-03-01")).is_err());
        assert!(Lesson::parse("p", &text("[\"a\", \"b\"]", "March")).is_err());
        assert!(Lesson::parse("p", "lesson = \"l\"").is_err());
    }
}
