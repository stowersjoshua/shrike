//! Asks GitHub for the latest release of the application itself.
//!
//! The only request that does not go to Wrike. It carries nothing about the user; see
//! `docs/adr/2026-12-22-new-versions-are-announced-by-github.md`.

use reqwest::header::{ACCEPT, USER_AGENT};
use serde::Deserialize;

use crate::Timeouts;

/// In bytes. Release notes are far shorter.
const LARGEST: usize = 1_000_000;

/// A page with releases that can be asked for the latest one.
#[derive(Clone, Debug)]
pub struct Releases {
    http: reqwest::Client,
    address: String,
}

/// As it was published.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Release {
    /// Such as `v0.3.0`.
    #[serde(rename = "tag_name")]
    pub tag: String,
    /// The release notes, in Markdown.
    #[serde(rename = "body")]
    pub notes: Option<String>,
}

impl Releases {
    /// `None` if there are no secure connections.
    pub fn new(address: &str, timeouts: Timeouts) -> Option<Self> {
        let http = reqwest::Client::builder()
            .https_only(address.starts_with("https:"))
            .connect_timeout(timeouts.connect)
            .timeout(timeouts.request)
            .build();
        Some(Self { http: http.ok()?, address: address.to_owned() })
    }

    /// The error is for the log.
    pub async fn latest(&self) -> Result<Release, &'static str> {
        // GitHub refuses requests without the name of a program. It says nothing about the user.
        let request = self.http.get(&self.address).header(USER_AGENT, "shrike");
        let answer = request.header(ACCEPT, "application/vnd.github+json").send().await;
        let mut answer = answer.map_err(|_| "no connection")?;
        if !answer.status().is_success() {
            return Err("refused");
        }
        let mut content = Vec::new();
        while let Some(part) = answer.chunk().await.map_err(|_| "the connection broke")? {
            content.extend_from_slice(&part);
            if content.len() > LARGEST {
                return Err("too long");
            }
        }
        serde_json::from_slice(&content).map_err(|_| "not understood")
    }
}
