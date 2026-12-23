//! Looks for a newer version of the application.
//!
//! The rules are in `docs/adr/2026-12-22-new-versions-are-announced-by-github.md`.

use std::str::FromStr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use model::{BackendError, NewVersion};

use crate::settings::Settings;

/// After an answer, wait this many times as long as after a failure.
const PATIENCE: u32 = 12;
/// In characters.
const LONGEST_SUMMARY: usize = 300;

#[derive(Clone, Debug)]
pub(crate) struct Releases {
    server: api::Releases,
    /// After a failure.
    pause: Duration,
    /// So that GitHub is not asked again for another window, or after a choice of the user.
    last: Arc<Mutex<Option<Latest>>>,
}

#[derive(Clone, Debug)]
struct Latest {
    version: Version,
    summary: String,
    told: Instant,
}

/// Three numbers, the most important one first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version([u32; 3]);

impl FromStr for Version {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let parts = text.strip_prefix('v').unwrap_or(text).split('.').map(|part| {
            // `parse` would also take a plus sign.
            let is_number = part.bytes().all(|byte| byte.is_ascii_digit());
            part.parse().ok().filter(|_| is_number)
        });
        let parts = parts.collect::<Option<Vec<u32>>>().ok_or(())?;
        parts.try_into().map(Self).map_err(|_| ())
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [first, second, third] = self.0;
        write!(f, "{first}.{second}.{third}")
    }
}

impl Releases {
    /// `None` if nobody is to be asked, or if there are no secure connections.
    pub(crate) fn new(settings: &Settings) -> Option<Self> {
        let server = api::Releases::new(settings.releases.as_deref()?, settings.timeouts)?;
        Some(Self { server, pause: settings.glance, last: Arc::default() })
    }

    /// Asks until there is a newer one.
    pub(crate) async fn newer(&self, than: &str) -> Result<NewVersion, BackendError> {
        let than = than.parse::<Version>();
        let than = than.map_err(|()| BackendError::Invalid("This is no version".to_owned()))?;
        loop {
            let pause = match self.latest().await {
                Ok(latest) if latest.version > than => {
                    let number = latest.version.to_string();
                    return Ok(NewVersion { number, summary: latest.summary });
                }
                Ok(latest) => self.patience().saturating_sub(latest.told.elapsed()),
                Err(why) => {
                    tracing::debug!(why, "could not ask for the latest version");
                    self.pause
                }
            };
            tokio::time::sleep(pause).await;
        }
    }

    /// How long an answer counts.
    fn patience(&self) -> Duration {
        self.pause * PATIENCE
    }

    async fn latest(&self) -> Result<Latest, &'static str> {
        let last = self.last.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(last) = last.filter(|last| last.told.elapsed() < self.patience()) {
            return Ok(last);
        }
        let release = self.server.latest().await?;
        let version = release.tag.parse().map_err(|()| "not a version")?;
        let summary = summary(&release.notes.unwrap_or_default());
        let latest = Latest { version, summary, told: Instant::now() };
        self.last.lock().unwrap_or_else(PoisonError::into_inner).replace(latest.clone());
        Ok(latest)
    }
}

/// The first paragraph.
fn summary(notes: &str) -> String {
    let lines = notes.lines().map(str::trim).skip_while(|line| line.is_empty());
    let first: Vec<_> = lines.take_while(|line| !line.is_empty()).collect();
    let text = first.join(" ");
    let mut text = text.replace(char::is_control, " ");
    if let Some((end, _)) = text.char_indices().nth(LONGEST_SUMMARY) {
        text.truncate(end);
        text.push('…');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_as_numbers() {
        let version = |text: &str| text.parse::<Version>();
        assert!(version("v0.10.0").unwrap() > version("0.9.12").unwrap());
        assert!(version("1.0.0").unwrap() > version("0.10.3").unwrap());
        assert_eq!(version("v0.3.0"), version("0.3.0"));
        assert_eq!(version("v0.3.0").unwrap().to_string(), "0.3.0");
        for odd in ["", "v", "1", "1.2", "1.2.3.4", "1.2.+3", "1.2.x", "snapshot-1.2.3", "1.2.-3"] {
            assert_eq!(version(odd), Err(()), "{odd}");
        }
    }

    #[test]
    fn a_summary_is_one_paragraph_of_plain_text() {
        assert_eq!(summary("\r\nFiles.\r\nAt\tonce.\r\n\r\n## New\r\n- more"), "Files. At once.");
        assert_eq!(summary(""), "");
        let long = summary(&"ä".repeat(1000));
        assert_eq!(long.chars().count(), LONGEST_SUMMARY + 1);
        assert!(long.ends_with('…'));
    }
}
