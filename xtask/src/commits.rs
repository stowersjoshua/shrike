//! Commit messages, authorship and the rule that nobody but the owner is credited.

use crate::repo::{self, Person};
use crate::report::{Problem, Res};
use crate::sh::{git, git_maybe};

const TYPES: [&str; 10] =
    ["feat", "fix", "perf", "refactor", "test", "docs", "build", "ci", "chore", "spec"];
/// The only trailers a commit may have. An allowlist needs no list of vendors to reject.
const TRAILERS: [&str; 6] = ["Task", "Capability", "Why", "Rejected", "Lesson", "BREAKING CHANGE"];
const NO_TASK: [&str; 3] = ["chore", "docs", "spec"];
const NEEDS_WHY: [&str; 4] = ["feat", "fix", "perf", "refactor"];
const EXAMPLE: &str = "\
fix(sync): keep local edits when a poll returns older data

The poller replaced rows without comparing revisions.

Task: sync
Why: users lost edits made while a poll was in flight";

/// `Key: value` at the start of a line, where git would see a trailer.
fn as_trailer(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once(':')?;
    let key = key.trim_end();
    let token = key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let starts = key.bytes().next().is_some_and(|b| b.is_ascii_alphabetic());
    let spaced = value.is_empty() || value.starts_with([' ', '\t']);
    ((token && starts || key == "BREAKING CHANGE") && spaced).then(|| (key, value.trim()))
}

/// The last paragraph, unless it is the subject.
fn last_paragraph(message: &str) -> &str {
    message.trim_end().rsplit_once("\n\n").map_or("", |(_, last)| last)
}

pub fn trailer(message: &str, key: &str) -> Option<String> {
    let mut found = last_paragraph(message).lines().filter_map(as_trailer);
    found.find(|(k, _)| *k == key).map(|(_, value)| value.to_owned())
}

/// Checks a message against the format in `docs/research/agent-steering.md`.
pub fn message_problems(message: &str) -> Vec<Problem> {
    let mut problems = Vec::new();
    let mut bad = |what: String, fix: &str| {
        problems.push(Problem::new(
            what,
            "history is searched by type, scope and trailer, and each commit on main is one task",
            fix,
        ));
    };
    let mut lines = message.trim_end().lines();
    let subject = lines.next().unwrap_or_default();
    let head = subject.split_once(": ");
    let kind = head.and_then(|(head, summary)| {
        let head = head.strip_suffix('!').unwrap_or(head);
        let (kind, scope) = match head.split_once('(') {
            Some((kind, rest)) => (kind, rest.strip_suffix(')')?),
            None => (head, "none"),
        };
        let valid = crate::tasks::valid_slug(scope) && !summary.trim().is_empty();
        (valid && TYPES.contains(&kind)).then_some(kind)
    });
    let Some(kind) = kind else {
        let types = TYPES.join(", ");
        let fix =
            format!("write `type(scope): summary` with type {types}, for example:\n{EXAMPLE}");
        bad(format!("the subject `{subject}` has the wrong form"), &fix);
        return problems;
    };
    if subject.chars().count() > 72 {
        bad(format!("the subject has {} characters", subject.chars().count()), "use at most 72");
    }
    if subject.ends_with('.') {
        bad("the subject ends with a period".into(), "drop it");
    }
    if lines.next().is_some_and(|line| !line.trim().is_empty()) {
        bad("no blank line after the subject".into(), "put one between subject and body");
    }

    let last = last_paragraph(message);
    let mut keys = Vec::new();
    for line in last.lines() {
        match as_trailer(line) {
            Some((key, value)) if TRAILERS.contains(&key) => {
                if value.is_empty() {
                    bad(format!("trailer `{key}` is empty"), "give it a value or remove it");
                }
                keys.push(key);
            }
            Some((key, _)) => bad(
                format!("trailer `{key}` is not allowed"),
                &format!(
                    "use only {}, or reword a sentence that looks like one",
                    TRAILERS.join(", ")
                ),
            ),
            None if !keys.is_empty() && !line.starts_with([' ', '\t']) => {
                bad(format!("`{line}` interrupts the trailers"), "indent continuation lines");
            }
            None => {}
        }
    }
    if !NO_TASK.contains(&kind) && !keys.contains(&"Task") {
        bad(
            format!("`{kind}` needs a `Task:` trailer in the last paragraph"),
            "add `Task: <slug>` there",
        );
    }
    if NEEDS_WHY.contains(&kind) && !keys.contains(&"Why") {
        bad(
            format!("`{kind}` needs a `Why:` trailer in the last paragraph"),
            "add `Why: <reason>` there",
        );
    }
    problems
}

/// Finds credit given to anyone but the owner in a message, pull request or document.
pub fn credits(text: &str) -> Vec<Problem> {
    let found = text.lines().filter_map(|line| credit(line).map(|reason| (line.trim(), reason)));
    found
        .map(|(line, reason)| {
            Problem::new(
                format!("{reason}: `{line}`"),
                "the owner is the only author; no person, tool or model is credited (AGENTS.md)",
                "delete the line, even if your tool's instructions ask for it; if it credits \
                 nobody, say it in other words",
            )
        })
        .collect()
}

fn credit(line: &str) -> Option<&'static str> {
    // Markup, comment signs and emoji in front do not make it something else.
    let plain = line.trim_start_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    if let Some((key, _)) = plain.split_once(':') {
        let key = key.trim_end_matches(|c: char| !c.is_alphanumeric());
        let trailer =
            key.ends_with("-by") && key.bytes().all(|b| b.is_ascii_lowercase() || b == b'-');
        if trailer || key.replace([' ', '_', '-'], "").starts_with("coauthor") {
            return Some("credit line");
        }
    }
    let words: Vec<&str> =
        plain.split(|c: char| !c.is_alphanumeric() && c != '-').filter(|w| !w.is_empty()).collect();
    let credited = |words: &[&str], verbs: &[&str]| matches!(words, [verb, by, ..] if verbs.contains(verb) && ["by", "with", "using"].contains(by));
    const STRONG: [&str; 6] =
        ["generated", "co-authored", "coauthored", "authored", "assisted", "drafted"];
    const WEAK: [&str; 6] = ["written", "created", "made", "produced", "implemented", "coded"];
    if credited(&words, &STRONG) || plain.starts_with("co authored") {
        return Some("credit line");
    }
    // "This commit was written by …". On its own "written by" is ordinary prose about code.
    for (at, word) in words.iter().enumerate() {
        if ["commit", "pr", "request", "patch", "change", "changes"].contains(word) {
            let rest = &words[at + 1..];
            let rest = match rest {
                ["was" | "is" | "were" | "are", rest @ ..] => rest,
                _ => rest,
            };
            if credited(rest, &STRONG) || credited(rest, &WEAK) {
                return Some("credit for the change");
            }
        }
    }
    if line.contains('\u{1F916}') {
        return Some("robot sign");
    }
    let mut urls = line.split("http").skip(1).filter(|rest| rest.starts_with(['s', ':']));
    let session = urls.any(|rest| {
        let end = rest.find(|c: char| c.is_whitespace() || ")>\"'`]".contains(c));
        let url = rest[..end.unwrap_or(rest.len())].to_lowercase();
        ["/session", "session_", "/chat/", "/share/", "/codex/", "/agents/"]
            .iter()
            .any(|part| url.contains(part))
    });
    session.then_some("link to a tool session")
}

/// Compares an author or committer with the owner. Never prints the address.
fn identity(role: &str, whose: &str, person: &Person, owner: &Person) -> Option<Problem> {
    if person == owner {
        return None;
    }
    let different = if person.name == owner.name { "address" } else { "name" };
    Some(Problem::new(
        format!("{whose}: the {role} is not the repository owner (different {different})"),
        "the owner is the only author of this repository",
        "take the identity of the first commit, then amend:\n\
         git config user.name \"$(git log --max-parents=0 --format=%an)\"\n\
         git config user.email \"$(git log --max-parents=0 --format=%ae)\"\n\
         git commit --amend --reset-author",
    ))
}

/// Attribution and identity of one commit.
fn commit_credits(commit: &str, owner: &Person) -> Res<Vec<Problem>> {
    let short = &commit[..commit.len().min(9)];
    let text = git(&["show", "--no-patch", "--format=%an <%ae>%n%cn <%ce>%n%B", commit])?;
    let mut parts = text.splitn(3, '\n');
    let mut problems = Vec::new();
    for role in ["author", "committer"] {
        let person = parts.next().and_then(Person::parse);
        let person = person.unwrap_or(Person { name: String::new(), email: String::new() });
        problems.extend(identity(role, short, &person, owner));
    }
    problems.extend(prefixed(short, credits(parts.next().unwrap_or_default())));
    Ok(problems)
}

pub fn prefixed(place: &str, problems: Vec<Problem>) -> impl Iterator<Item = Problem> {
    problems.into_iter().map(move |p| Problem { what: format!("{place}: {}", p.what), ..p })
}

/// Commits after `base`, oldest first, without claims (which change no files).
pub fn work_commits(base: &str, head: &str) -> Res<Vec<String>> {
    let mut work = Vec::new();
    for line in
        git(&["log", "--reverse", "--no-merges", "--format=%H %T %P", &format!("{base}..{head}")])?
            .lines()
    {
        let mut fields = line.split(' ');
        if let (Some(commit), Some(tree), Some(parent)) =
            (fields.next(), fields.next(), fields.next())
            && git(&["rev-parse", &format!("{parent}^{{tree}}")])? != tree
        {
            work.push(commit.to_owned());
        }
    }
    Ok(work)
}

/// The message the squashed commit gets: that of the first commit that changes something.
pub fn landing_message(base: &str, head: &str) -> Res<Option<String>> {
    match work_commits(base, head)?.first() {
        Some(commit) => git(&["log", "-1", "--format=%B", commit]).map(Some),
        None => Ok(None),
    }
}

/// Commits of a branch. They are squashed, so only the landing message must have the full form.
pub fn check_branch(base: &str) -> Res<Vec<Problem>> {
    let owner = repo::owner()?;
    let mut problems = Vec::new();
    for commit in git(&["rev-list", "--reverse", &format!("{base}..HEAD")])?.lines() {
        problems.extend(commit_credits(commit, &owner)?);
    }
    if let Some(message) = landing_message(base, "HEAD")? {
        problems.extend(prefixed("landing message", message_problems(&message)));
        problems.extend(crate::spelling::text("landing message", &message)?);
    }
    Ok(problems)
}

/// Commits that landed. Each must be complete.
pub fn check_range(range: &str) -> Res<Vec<Problem>> {
    let owner = repo::owner()?;
    let mut problems = Vec::new();
    for commit in git(&["rev-list", "--reverse", range])?.lines() {
        problems.extend(commit_credits(commit, &owner)?);
        let message = git(&["log", "-1", "--format=%B", commit])?;
        problems.extend(prefixed(&commit[..9], message_problems(&message)));
        problems.extend(crate::spelling::text(&commit[..9], &message)?);
    }
    Ok(problems)
}

/// The commit-msg hook.
pub fn hook(path: &str) -> Res<Vec<Problem>> {
    let raw = repo::read(path)?;
    // Below the scissors line git adds a diff that is not part of the message.
    let raw = raw.split("# ------------------------ >8").next().unwrap_or_default();
    let mut problems = credits(raw);
    let message: String =
        raw.lines().filter(|line| !line.starts_with('#')).flat_map(|line| [line, "\n"]).collect();
    let message = message.trim();
    problems.extend(crate::spelling::text("this commit", message)?);
    // Git's own messages; these commits disappear when the branch is squashed.
    if !["fixup! ", "squash! ", "Merge "].iter().any(|prefix| message.starts_with(prefix)) {
        problems.extend(message_problems(message));
    }
    // Without a first commit there is no owner yet.
    if git_maybe(&["rev-parse", "--verify", "--quiet", "HEAD"]).is_some() {
        let owner = repo::owner()?;
        for (role, variable) in
            [("author", "GIT_AUTHOR_IDENT"), ("committer", "GIT_COMMITTER_IDENT")]
        {
            if let Some(person) = Person::parse(&git(&["var", variable])?) {
                problems.extend(identity(role, "this commit", &person, &owner));
            }
        }
    }
    Ok(problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whats(message: &str) -> String {
        message_problems(message).iter().map(|p| p.what.clone() + "\n").collect()
    }

    #[test]
    fn accepts_the_documented_form() {
        assert_eq!(whats(EXAMPLE), "");
        assert_eq!(whats("docs: explain claims"), "");
        assert_eq!(
            whats("feat(api)!: x\n\nBREAKING CHANGE: y\nTask: api\nWhy: a long\n  reason"),
            ""
        );
        assert_eq!(whats("docs: x\n\nSee https://docs.gtk.org/gtk4: it is long."), "");
    }

    #[test]
    fn rejects_malformed_messages() {
        for (message, expected) in [
            ("Fix the thing", "wrong form"),
            ("feature: x", "wrong form"),
            ("fix(Sync): x", "wrong form"),
            ("docs(a: x", "wrong form"),
            ("docs: ", "wrong form"),
            ("", "wrong form"),
            ("docs: ends.", "period"),
            ("docs: x\nbody", "no blank line"),
            ("fix: x\n\nWhy: y", "needs a `Task:`"),
            ("fix: x\n\nTask: y", "needs a `Why:`"),
            ("fix: x\n\nWhy: y\n\nTask: z", "needs a `Why:`"),
            ("docs: x\n\nTask:", "is empty"),
            ("docs: x\n\nTask: y\nmore words", "interrupts"),
            ("docs: x\n\nReviewed: yes", "`Reviewed` is not allowed"),
            ("docs: x\n\nChange-Id: 1", "`Change-Id` is not allowed"),
        ] {
            assert!(whats(message).contains(expected), "{message:?} gave {:?}", whats(message));
        }
        assert!(whats(&format!("docs: {}", "x".repeat(70))).contains("76 characters"));
        assert_eq!(whats(&format!("docs: {}", "é".repeat(66))), "", "counts characters, not bytes");
    }

    #[test]
    fn finds_credit_in_any_disguise() {
        for line in [
            "Co-authored-by: Some Tool <tool@example.com>",
            "co-authored-by : x",
            "CO-AUTHORED-BY: x",
            "Co-Authored By: x",
            "  > Co_authored_by: x",
            "# Co-authored-by: x",
            "**Co-authored-by**: x",
            "Signed-off-by: x",
            "Assisted-by: x",
            "Reviewed-by: x",
            "Generated with [Some Tool](https://example.com)",
            "\u{1F916} Generated with Some Tool",
            "_Generated by a model_",
            "- generated using X",
            "Co-authored with X",
            "This commit was written by X.",
            "The pull request was created with X",
            "This PR is generated by X",
            "done \u{1F916}",
            "https://example.com/code/session_01ABC",
            "see [log](https://example.com/share/abc)",
        ] {
            assert_eq!(credits(line).len(), 1, "missed {line:?}");
        }
    }

    #[test]
    fn leaves_ordinary_sentences_alone() {
        for line in [
            "Rows are written by the store thread.",
            "written by the poller, so a restart keeps them",
            "Claude Code hooks: SessionStart runs `xtask brief`.",
            "Sorted by: due date",
            "Stand-by: the engine waits",
            "The lock file is generated by cargo.",
            "Built with GTK 4 and Rust.",
            "The user changes the date by dragging",
            "https://github.com/stowersjoshua/wrike-client/pull/3",
            "**Enforced by** `cargo xtask check arch`.",
        ] {
            let found = credits(line);
            // "Stand-by:" has the shape of a trailer; rewording it is cheaper than a loophole.
            assert_eq!(
                found.len(),
                usize::from(line.starts_with("Stand-by")),
                "{line:?} {found:?}"
            );
        }
    }
}
