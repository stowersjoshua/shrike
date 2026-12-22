//! Things that must never be committed: secrets, real data, databases, oversized files, credit.

use crate::repo;
use crate::report::{Problem, Res};
use crate::sh::git_maybe;

const MAX_LINES: usize = 600;
const MAX_BYTES: u64 = 1024 * 1024;
/// Account codes of invented ids: in documents and in the fake server.
const INVENTED: [&str; 2] = ["EXMPL", "SIMUL"];
/// These files quote the forbidden forms in order to explain or test them.
const EXPLAINS_CREDIT: [&str; 4] = ["AGENTS.md", "xtask/", "docs/research/", ".claude/"];

pub fn check(base: &str) -> Res<Vec<Problem>> {
    let owner = repo::owner()?;
    let mut problems = Vec::new();
    for path in repo::all_files()? {
        problems.extend(name(&path));
        let bytes = std::fs::metadata(&path).map_or(0, |meta| meta.len());
        if bytes > MAX_BYTES {
            problems.push(Problem::new(
                format!("{path} has {} KiB", bytes / 1024),
                "git keeps every version forever, and each worktree and CI run copies it",
                "shrink it below 1 MiB, or generate it when needed",
            ));
            continue;
        }
        // Not text: nothing to read.
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        problems.extend(content(&path, &text));
        problems.extend(too_long(&path, &text, || {
            git_maybe(&["show", &format!("{base}:{path}")]).map_or(0, |old| own_lines(&path, &old))
        }));
        if text.contains(&owner.email) {
            problems.push(Problem::new(
                format!("{path} contains the owner's address"),
                "it belongs in git's metadata only",
                "remove it; programs can read it from the first commit",
            ));
        }
    }
    let (before, now) = (exceptions_at(base), exceptions_now()?);
    if now > before {
        println!("note: {} more #[expect(…)] than on main; `land` asks for a review", now - before);
    }
    Ok(problems)
}

fn name(path: &str) -> Option<Problem> {
    let file = path.rsplit('/').next().unwrap_or(path);
    let endings = [".sqlite", ".sqlite3", ".db", ".har", ".pem", ".key", "-wal", "-shm"];
    let bad = endings.iter().any(|ending| file.ends_with(ending)) || file.starts_with(".env");
    bad.then(|| {
        Problem::new(
            format!("{path} looks like a database, recording or secret"),
            "such files can hold the owner's Wrike data or credentials",
            "delete it and add it to .gitignore; create test data in code",
        )
    })
}

/// A file over the limit may stay as long as it does not grow, so that a new limit does not stop
/// unrelated work. `garden` lists such files.
fn too_long(path: &str, text: &str, before: impl FnOnce() -> usize) -> Option<Problem> {
    let lines = own_lines(path, text);
    if lines <= MAX_LINES || lines <= before() {
        return None;
    }
    Some(Problem::new(
        format!("{path} has {lines} lines without tests (limit {MAX_LINES})"),
        "a file this long no longer fits in one reading, so edits miss what is related",
        "split it by responsibility into modules",
    ))
}

/// Files over the limit that were there before it.
pub fn long_files() -> Res<Vec<String>> {
    let sources = repo::all_files()?.into_iter().filter(|path| path.ends_with(".rs"));
    let mut long = Vec::new();
    for path in sources {
        if own_lines(&path, &repo::read(&path)?) > MAX_LINES {
            long.push(path);
        }
    }
    Ok(long)
}

fn content(path: &str, text: &str) -> Vec<Problem> {
    let mut problems = Vec::new();
    for (at, line) in text.lines().enumerate() {
        let place = format!("{path}:{}", at + 1);
        if line.starts_with("<<<<<<< ") || line.starts_with(">>>>>>> ") {
            problems.push(Problem::new(
                format!("{place} is a leftover merge conflict marker"),
                "the file holds two versions at once",
                "finish the merge and remove the markers",
            ));
        }
        // The value itself is never printed: output ends up in logs.
        if let Some(kind) = secret(line) {
            problems.push(Problem::new(
                format!("{place} contains {kind}"),
                "whoever can read the repository could use it, now and in every old version",
                "remove it, revoke it where it was issued, and rewrite the commit before pushing",
            ));
        }
        if let Some(kind) = real_data(line) {
            problems.push(Problem::new(
                format!("{place} contains {kind}"),
                "the repository must not hold real Wrike data (AGENTS.md)",
                "use invented data: ids with the account code EXMPL or SIMUL, and links with small numbers",
            ));
        }
    }
    if !EXPLAINS_CREDIT.iter().any(|exempt| path.starts_with(exempt)) {
        problems.extend(
            crate::commits::credits(text)
                .into_iter()
                .map(|p| Problem { what: format!("{path}: {}", p.what), ..p }),
        );
    }
    problems
}

/// Lines of Rust outside the test module at the end, or 0 for other files.
fn own_lines(path: &str, text: &str) -> usize {
    if !path.ends_with(".rs") || path.contains("/tests/") {
        return 0;
    }
    let mut lines = text.lines().enumerate().peekable();
    while let Some((at, line)) = lines.next() {
        if line == "#[cfg(test)]" && lines.peek().is_some_and(|(_, next)| next.starts_with("mod "))
        {
            return at;
        }
    }
    text.lines().count()
}

/// Words that could be tokens or ids.
fn words(line: &str) -> impl Iterator<Item = &str> {
    line.split(|c: char| !(c.is_ascii_alphanumeric() || "_-.".contains(c)))
}

fn secret(line: &str) -> Option<&'static str> {
    let kind = line.split("-----BEGIN ").nth(1).and_then(|rest| rest.split("-----").next());
    if kind.is_some_and(|kind| kind.ends_with("PRIVATE KEY")) {
        return Some("a private key");
    }
    let mut after_bearer = false;
    for word in words(line) {
        let long = |prefix: &str, length: usize| {
            word.strip_prefix(prefix).is_some_and(|rest| rest.len() >= length)
        };
        if ["ghp_", "gho_", "ghs_", "github_pat_"].iter().any(|prefix| long(prefix, 20)) {
            return Some("a GitHub token");
        }
        // JSON Web Tokens, which Wrike uses as permanent access tokens.
        if long("eyJ", 40) || (after_bearer && word.len() >= 24) {
            return Some("an access token");
        }
        if !word.is_empty() {
            after_bearer = word.eq_ignore_ascii_case("bearer");
        }
    }
    None
}

fn real_data(line: &str) -> Option<&'static str> {
    // API ids are `IE`, a letter, five characters for the account, then the object.
    let id = |word: &str| {
        word.len() >= 12
            && word.starts_with("IE")
            && word.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            && word.bytes().any(|b| b.is_ascii_digit())
            && !INVENTED.iter().any(|code| word[3..].starts_with(code))
    };
    if words(line).any(id) {
        return Some("what looks like a real Wrike id");
    }
    let number = |rest: &str| rest.bytes().take_while(u8::is_ascii_digit).count();
    let link = line.split("open.htm?id=").skip(1).any(|rest| number(rest) > 7);
    link.then_some("what looks like a link to a real Wrike item")
}

/// Exceptions to lints in the crates. Each is a place where a rule did not hold.
fn exceptions_now() -> Res<usize> {
    let sources = repo::all_files()?.into_iter().filter(|p| p.starts_with("crates/"));
    let mut count = 0;
    for path in sources.filter(|path| path.ends_with(".rs")) {
        count += repo::read(&path)?.lines().filter(|line| is_exception(line)).count();
    }
    Ok(count)
}

fn exceptions_at(rev: &str) -> usize {
    let found = git_maybe(&["grep", "-h", "expect(", rev, "--", "crates/*.rs"]).unwrap_or_default();
    found.lines().filter(|line| is_exception(line)).count()
}

pub fn more_exceptions(base: &str) -> Res<bool> {
    Ok(exceptions_now()? > exceptions_at(base))
}

fn is_exception(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("#[expect(") || line.starts_with("#![expect(")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_secrets_without_printing_them() {
        // Built in pieces, so that this file passes its own check.
        let token = "eyJ".to_owned() + &"aB3-".repeat(12);
        let problems = content("a.txt", &format!("x = \"{token}\""));
        assert_eq!(problems.len(), 1);
        assert!(!problems[0].to_string().contains(&token));
        for line in [
            format!("ghp{}{}", "_", "a1".repeat(18)),
            format!("Authorization: Bearer {}", "k9".repeat(16)),
            format!("-----BEGIN {} KEY-----", "RSA PRIVATE"),
        ] {
            assert!(secret(&line).is_some(), "{line}");
        }
        assert_eq!(secret("Authorization: Bearer <token>"), None);
        assert_eq!(secret("the bearer of this_is_a_long_function_name"), None);
    }

    #[test]
    fn finds_real_data() {
        let real = format!("IE{}", "AAB12CKQ000001");
        assert!(real_data(&format!("id = \"{real}\"")).is_some());
        assert!(
            real_data(&format!("https://www.wrike.com/open.htm?id={}", 1_234_567_890)).is_some()
        );
        assert_eq!(real_data("\"IEAEXMPLKQ000001\" or IEASIMULKQ999999"), None);
        assert_eq!(real_data("https://www.wrike.com/open.htm?id=1000010"), None);
        assert_eq!(real_data("IEEE80211 and IETFRFC"), None);
    }

    #[test]
    fn rejects_files_by_name() {
        for path in ["cache.sqlite", "a/b.db", "x.har", ".env", ".env.local", "a.sqlite-wal"] {
            assert!(name(path).is_some(), "{path}");
        }
        assert!(name("docs/environment.md").is_none());
    }

    #[test]
    fn counts_lines_before_the_tests() {
        let code = "fn a() {}\n".repeat(601);
        let long = |before| too_long("crates/a/src/lib.rs", &code, || before).is_some();
        assert!(long(0) && long(600), "new or grown");
        assert!(!long(601) && !long(700), "already on main");
        let tested = format!("fn a() {{}}\n#[cfg(test)]\nmod tests {{\n{code}}}\n");
        assert_eq!(own_lines("crates/a/src/lib.rs", &tested), 1);
        assert_eq!(own_lines("crates/a/tests/all.rs", &code), 0);
        assert_eq!(own_lines("notes.md", &code), 0);
    }

    #[test]
    fn finds_markers_and_credit() {
        let text = format!("{} HEAD\nx\n", "<".repeat(7));
        assert_eq!(content("a.rs", &text).len(), 1);
        assert_eq!(content("README.md", "Generated with Some Tool").len(), 1);
        assert_eq!(content("AGENTS.md", "Generated with Some Tool").len(), 0);
    }
}
