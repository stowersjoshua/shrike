//! What can go wrong with an account, in words for the user.

use std::io;

use api::{NetError, SetupError};
use store::StoreError;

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
    /// It may only be starting, so [`crate::LocalBackend`] asks again by itself.
    #[error("The keyring does not answer. Check that it is running, and try again.")]
    KeyringSilent,
    #[error("The keyring did not do what it was asked: {0}. Check it and try again.")]
    Keyring(String),
    #[error("The keyring has no token for this account. Enter it again to go on syncing.")]
    TokenMissing,
    #[error("Your home directory is not known. Set HOME to it, and start the application again.")]
    NoHome,
    // The texts of the causes below are for people who know their system.
    #[error("The disk is full. Delete something you do not need, and try again. ({0})")]
    DiskFull(String),
    #[error(
        "The data on this computer may not be read or changed. Correct the permissions of its \
         folder, and try again. ({0})"
    )]
    NotAllowed(String),
    /// [`crate::set_aside`] helps, but installing the newest version is better.
    #[error("The data on this computer needs a newer version. Install the newest one. ({0})")]
    Newer(String),
    /// [`crate::set_aside`] helps.
    #[error(
        "The data on this computer is damaged. Start the application again to see \
         what can be done. ({0})"
    )]
    Damaged(String),
    /// There is an account, but its database is gone. [`crate::set_aside`] helps, but only the user
    /// knows whether the old one can be brought back.
    #[error(
        "The database of your account is missing or empty. If you have a copy, put it back, and \
         start the application again."
    )]
    Missing,
    /// Anything else.
    #[error("The data on this computer could not be used: {0}")]
    Storage(String),
}

impl AccountError {
    /// The cause in the words of the system, if there is more to know than what to do.
    pub fn cause(&self) -> Option<&str> {
        match self {
            Self::Keyring(cause)
            | Self::DiskFull(cause)
            | Self::NotAllowed(cause)
            | Self::Newer(cause)
            | Self::Damaged(cause)
            | Self::Storage(cause) => Some(cause),
            _ => None,
        }
    }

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

    /// For what has no kind of its own.
    pub(crate) fn storage(error: impl std::fmt::Display) -> Self {
        Self::Storage(error.to_string())
    }
}

impl From<io::Error> for AccountError {
    fn from(error: io::Error) -> Self {
        use io::ErrorKind as Kind;
        let text = error.to_string();
        match error.kind() {
            Kind::StorageFull | Kind::QuotaExceeded => Self::DiskFull(text),
            Kind::PermissionDenied | Kind::ReadOnlyFilesystem => Self::NotAllowed(text),
            Kind::InvalidData | Kind::UnexpectedEof => Self::Damaged(text),
            _ => Self::Storage(text),
        }
    }
}

/// SQLite's result codes, which are part of its file format and never change:
/// <https://www.sqlite.org/rescode.html>
mod sqlite {
    pub const ERROR: i32 = 1;
    pub const PERM: i32 = 3;
    pub const READONLY: i32 = 8;
    pub const CORRUPT: i32 = 11;
    pub const FULL: i32 = 13;
    pub const CANTOPEN: i32 = 14;
    pub const CONSTRAINT: i32 = 19;
    pub const MISMATCH: i32 = 20;
    pub const AUTH: i32 = 23;
    pub const NOTADB: i32 = 26;
    /// The file ends where there should be more.
    pub const IOERR_SHORT_READ: i32 = 10 | (2 << 8);
    /// The file that connections share could not grow, which is how a full disk shows first.
    pub const IOERR_SHMSIZE: i32 = 10 | (19 << 8);
}

/// From opening the store. All its statements are fixed, so one that fails means that the data is
/// not what it should be.
impl From<StoreError> for AccountError {
    fn from(error: StoreError) -> Self {
        let text = error.to_string();
        let error = match error {
            StoreError::Io(error) => return error.into(),
            StoreError::TooNew { .. } => return Self::Newer(text),
            StoreError::Sqlite(error) => error,
            StoreError::Json(_)
            | StoreError::Damaged(_)
            | StoreError::NotFound
            | StoreError::Invalid(_)
            | StoreError::WrongState { .. } => return Self::Damaged(text),
            StoreError::Poisoned => return Self::Storage(text),
        };
        // The upper bits only say more about the kind in the lower ones.
        match error.sqlite_extended_error_code() {
            // Not from SQLite: a value has the wrong type, or a row is not there.
            None | Some(sqlite::IOERR_SHORT_READ) => Self::Damaged(text),
            Some(sqlite::IOERR_SHMSIZE) => Self::DiskFull(text),
            Some(code) => match code & 0xff {
                sqlite::FULL => Self::DiskFull(text),
                sqlite::PERM | sqlite::READONLY | sqlite::CANTOPEN | sqlite::AUTH => {
                    Self::NotAllowed(text)
                }
                sqlite::ERROR
                | sqlite::CORRUPT
                | sqlite::NOTADB
                | sqlite::CONSTRAINT
                | sqlite::MISMATCH => Self::Damaged(text),
                _ => Self::Storage(text),
            },
        }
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
