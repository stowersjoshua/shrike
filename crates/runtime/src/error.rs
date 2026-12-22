//! What can go wrong with an account, in words for the user.

use api::{NetError, SetupError};

/// Why an account could not be connected, opened or removed. The text says what happened and what
/// to do next, and can be shown as it is.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AccountError {
    /// Wrike answers in the same way to a wrong token and to the wrong one of its servers.
    #[error(
        "Wrike did not accept the token at {host}. Either the token is wrong or was revoked, or \
         your account is on another server. Copy the token again, and compare the address with the \
         one your browser shows when Wrike is open."
    )]
    Refused { host: String },
    #[error(
        "This is not an address of Wrike. Use the one your browser shows when Wrike is open, such \
         as www.wrike.com or app-eu.wrike.com."
    )]
    Address,
    #[error("This cannot be a token, because of the characters in it. Copy it again from Wrike.")]
    Token,
    #[error(
        "{host} could not be reached. Check your network connection. If other sites open, the \
         address is wrong: use the one your browser shows when Wrike is open."
    )]
    Unreachable { host: String },
    #[error("{host} answered, but not like Wrike. Check the address and try again.")]
    NotWrike { host: String },
    #[error("Wrike cannot answer right now. Wait a minute and try again.")]
    Unavailable,
    /// Signing in again must continue with the same person's data and unsent edits.
    #[error(
        "This token belongs to another account than the data on this computer, which is from \
         {current}. Use a token of that account, or sign out first."
    )]
    OtherAccount { current: String },
    #[error(
        "No keyring is running, so the token cannot be kept safely. Start one that offers the \
         Secret Service, such as GNOME Keyring or KeePassXC, and try again."
    )]
    NoKeyring,
    #[error("The keyring is locked. Unlock it and try again.")]
    KeyringLocked,
    #[error("The keyring did not do what it was asked: {0}. Check it and try again.")]
    Keyring(String),
    #[error("The keyring has no token for this account. Enter it again to go on syncing.")]
    TokenMissing,
    /// The text of the cause is for people who know their system.
    #[error("The data on this computer could not be used: {0}")]
    Storage(String),
}

impl AccountError {
    /// Why a check of host and token failed.
    pub(crate) fn from_check(error: &NetError, host: &str) -> Self {
        let host = host.to_owned();
        match error {
            NetError::Status { code: 401 | 403, .. } => Self::Refused { host },
            NetError::Status { code: 429 | 500.., .. } => Self::Unavailable,
            NetError::Status { .. } => Self::NotWrike { host },
            NetError::NotSent { .. } | NetError::Ambiguous { .. } => Self::Unreachable { host },
            NetError::Invalid { .. } => Self::Token,
        }
    }

    pub(crate) fn storage(error: impl std::fmt::Display) -> Self {
        Self::Storage(error.to_string())
    }
}

impl From<SetupError> for AccountError {
    fn from(error: SetupError) -> Self {
        match error {
            SetupError::Host => Self::Address,
            SetupError::Token => Self::Token,
            SetupError::Tls(reason) => {
                Self::Storage(format!("secure connections are not available: {reason}"))
            }
        }
    }
}
