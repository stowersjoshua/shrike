use model::{BackendError, EditId};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("the database failed: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("stored data cannot be read: {0}")]
    Json(#[from] serde_json::Error),
    #[error("a file operation failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("stored data is damaged: {0}")]
    Damaged(String),
    #[error("this item no longer exists")]
    NotFound,
    /// The edit makes no sense. The text is for the user.
    #[error("{0}")]
    Invalid(String),
    /// The database was written by a newer version of the application.
    #[error(
        "the local data was written by a newer version (format {found}, this version knows {known})"
    )]
    TooNew { found: i64, known: i64 },
    /// The caller asked for a step that the edit's state does not allow.
    #[error("edit {} cannot go from {from} to {to}", .edit.0)]
    WrongState { edit: EditId, from: &'static str, to: &'static str },
    /// An earlier call in the same write failed halfway, so nothing of it may be kept.
    #[error("an earlier step of this write failed")]
    Poisoned,
}

impl From<StoreError> for BackendError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::NotFound => Self::NotFound,
            StoreError::Invalid(message) => Self::Invalid(message),
            other => Self::Storage(other.to_string()),
        }
    }
}

/// From the checks that the model does on edits.
impl From<BackendError> for StoreError {
    fn from(error: BackendError) -> Self {
        match error {
            BackendError::NotFound => Self::NotFound,
            BackendError::Invalid(message) => Self::Invalid(message),
            other => Self::Damaged(other.to_string()),
        }
    }
}

pub type Result<T, E = StoreError> = std::result::Result<T, E>;

pub(crate) fn invalid<T>(message: &str) -> Result<T> {
    Err(StoreError::Invalid(message.to_owned()))
}
