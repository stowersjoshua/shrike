//! Pull requests, read through `gh`.

use crate::report::{Problem, Res};
use crate::sh::run;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    title: String,
    body: String,
    comments: Vec<Comment>,
}

#[derive(Debug, Deserialize)]
struct Comment {
    body: String,
}

impl PullRequest {
    /// What is wrong with the title or body: credit to anyone but the owner, or spelling.
    pub fn problems(&self) -> Res<Vec<Problem>> {
        let text = format!("{}\n{}", self.title, self.body);
        let place = format!("pull request {}", self.number);
        let mut problems = crate::spelling::text(&place, &text)?;
        problems.extend(crate::commits::prefixed(&place, crate::commits::credits(&text)));
        Ok(problems)
    }

    /// Whether a comment has exactly this line.
    pub fn has_line(&self, line: &str) -> bool {
        self.comments.iter().any(|c| c.body.lines().any(|found| found.trim() == line))
    }
}

/// The pull request with this number or branch, or `None` if there is none.
pub fn pull_request(which: &str) -> Res<Option<PullRequest>> {
    let out = run("gh", &["pr", "view", which, "--json", "number,title,body,comments"])?;
    if !out.ok {
        let none = ["no pull requests found", "none of the git remotes", "no git remotes found"];
        if none.iter().any(|text| out.stderr.contains(text)) {
            return Ok(None);
        }
        return Err(Problem::new(
            format!("cannot ask GitHub for the pull request: {}", out.stderr.trim()),
            "its text and its reviews are checked before landing",
            "check `gh auth status` and the network, and run this on the host, not in ./dev/run",
        ));
    }
    serde_json::from_str(&out.stdout).map(Some).map_err(|error| {
        Problem::new(
            format!("gh answered something unexpected: {error}"),
            "its text and its reviews are checked before landing",
            "update gh, or correct the fields in xtask/src/github.rs",
        )
    })
}
