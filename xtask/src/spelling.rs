//! American English, checked by `typos` with the word list in `typos.toml`.

use crate::check::tool;
use crate::repo;
use crate::report::{Problem, Res};

const WHY: &str = "everything is written in American English (AGENTS.md), and misspelled names make \
                   searches miss";

/// All files of the repository. `None` if the image with the tool is not built yet.
pub fn files() -> Res<Option<Vec<Problem>>> {
    let Some(out) = tool(&["typos", "--format", "brief"])? else { return Ok(None) };
    if out.ok {
        return Ok(Some(Vec::new()));
    }
    let words = crate::check::shorten("typos", &out.stdout, &[], 20)?;
    Ok(Some(vec![Problem::new(
        format!("spelling:\n{words}{}", out.stderr),
        WHY,
        "./dev/run typos --write-changes; if a word is right, add it to typos.toml",
    )]))
}

/// A text that is not a file of the repository, such as a commit message.
pub fn text(place: &str, text: &str) -> Res<Vec<Problem>> {
    let file = format!("target/xtask/text-{}.txt", std::process::id());
    crate::check::make_log_dir()?;
    repo::write(&file, text)?;
    let out = tool(&["typos", "--format", "brief", &file]);
    // Only a temporary file; a leftover does no harm.
    let _ = std::fs::remove_file(&file);
    let Some(out) = out? else { return Ok(Vec::new()) };
    if out.ok {
        return Ok(Vec::new());
    }
    let words = out.stdout.replace("./", "").replace(&format!("{file}:"), "line ");
    Ok(vec![Problem::new(
        format!("{place}, spelling:\n{words}{}", out.stderr),
        WHY,
        "correct the text; if a word is right, add it to typos.toml",
    )])
}
