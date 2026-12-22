//! How failures are told: what happened, why it matters, how to fix it.

use std::fmt;

/// One failure. Every message names a next step, because the reader is often an agent with no
/// other context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub what: String,
    pub why: String,
    pub fix: String,
}

pub type Res<T> = Result<T, Problem>;

impl Problem {
    pub fn new(what: impl Into<String>, why: impl Into<String>, fix: impl Into<String>) -> Self {
        Self { what: what.into(), why: why.into(), fix: fix.into() }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let indent = |text: &str| text.trim_end().replace('\n', "\n      ");
        writeln!(f, "what: {}", indent(&self.what))?;
        writeln!(f, "why:  {}", indent(&self.why))?;
        write!(f, "fix:  {}", indent(&self.fix))
    }
}

/// Prints problems and turns them into an exit status. Problems with the same explanation are
/// told together, so that a hundred of them do not repeat it a hundred times.
pub fn finish(problems: &[Problem]) -> bool {
    for problem in grouped(problems) {
        eprintln!("{problem}\n");
    }
    problems.is_empty()
}

fn grouped(problems: &[Problem]) -> Vec<Problem> {
    let mut groups: Vec<Problem> = Vec::new();
    for problem in problems {
        match groups.iter_mut().find(|g| g.why == problem.why && g.fix == problem.fix) {
            Some(group) => {
                group.what.push('\n');
                group.what.push_str(&problem.what);
            }
            None => groups.push(problem.clone()),
        }
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_explanations_are_told_once() {
        let same = |what| Problem::new(what, "w", "f");
        let all = [same("a"), Problem::new("b", "w", "other"), same("c")];
        let text: Vec<String> = grouped(&all).iter().map(Problem::to_string).collect();
        assert_eq!(text, ["what: a\n      c\nwhy:  w\nfix:  f", "what: b\nwhy:  w\nfix:  other"]);
    }
}
