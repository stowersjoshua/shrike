use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};

use super::number::Whole;

/// The answer of Wrike's OAuth token address, which has no [`Envelope`](super::Envelope).
///
/// A refresh makes the old refresh token useless, so store the new one before using the new
/// access token. `Debug` hides both.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthTokens {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default)]
    pub token_type: String,
    /// The host that serves this account, such as `www.wrike.com`.
    #[serde(default)]
    pub host: String,
    /// Seconds. The documentation shows this number as text.
    #[serde(deserialize_with = "seconds")]
    pub expires_in: u64,
}

impl fmt::Debug for OAuthTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthTokens")
            .field("host", &self.host)
            .field("expires_in", &self.expires_in)
            .finish_non_exhaustive()
    }
}

fn seconds<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    let Whole(seconds) = Whole::deserialize(deserializer)?;
    u64::try_from(seconds).map_err(serde::de::Error::custom)
}
