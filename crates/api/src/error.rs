use std::time::Duration;

open_enum! {
    /// The `error` value of a Wrike error answer.
    pub enum ErrorCode {
        /// 400. Critical data is missing or malformed, such as one bad id in a list.
        InvalidRequest = "invalid_request",
        /// 400. A parameter name or value is not accepted.
        InvalidParameter = "invalid_parameter",
        /// 400.
        ParameterRequired = "parameter_required",
        /// 401. The token is invalid or expired, **or the host is wrong**. Say both to the user.
        NotAuthorized = "not_authorized",
        /// 403. No access to the entity.
        AccessForbidden = "access_forbidden",
        /// 403. Not allowed by licence, quota or permission.
        NotAllowed = "not_allowed",
        /// 404. The entity is gone or no longer visible.
        ResourceNotFound = "resource_not_found",
        /// 404. No such API method.
        MethodNotFound = "method_not_found",
        /// 429.
        TooManyRequests = "too_many_requests",
        /// 429.
        RateLimitExceeded = "rate_limit_exceeded",
        /// 500.
        ServerError = "server_error",
    }
}

/// Why a request has no [`Reply`](crate::Reply), sorted by what is known about its effect.
///
/// The texts never contain the token, the request's parameters or the answer's body, except for
/// `description`, which is Wrike's own explanation.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NetError {
    /// The request can never be sent as it is, for example because an id is empty. Nothing
    /// reached Wrike, and trying again cannot help.
    #[error("this request cannot be sent: {reason}")]
    Invalid { reason: String },

    /// The request did not reach Wrike: no network, unknown host, connection refused.
    /// Any request can be sent again.
    #[error("Wrike could not be reached: {reason}")]
    NotSent { reason: String },

    /// The request may or may not have taken effect: timeout, lost connection, unreadable answer.
    /// Check by reading before sending a write again. Also a download that could not be saved.
    #[error("no usable answer from Wrike: {reason}")]
    Ambiguous { reason: String },

    /// Wrike, or a proxy in front of it, answered with something other than success.
    #[error("Wrike answered {code}: {description}")]
    Status {
        code: u16,
        /// `None` when the answer was not Wrike's JSON, such as the HTML page of a proxy.
        error: Option<ErrorCode>,
        description: String,
        /// How long the server asked us to wait. Wrike does not document this header.
        retry_after: Option<Duration>,
    },
}

impl NetError {
    /// Whether a write may have been applied in spite of this error. True for
    /// [`NetError::Ambiguous`] and for every 5xx answer.
    pub fn outcome_unknown(&self) -> bool {
        match self {
            Self::Ambiguous { .. } => true,
            Self::Status { code, .. } => *code >= 500,
            Self::Invalid { .. } | Self::NotSent { .. } => false,
        }
    }
}
