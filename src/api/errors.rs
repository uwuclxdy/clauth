//! What a request is answered that is not carried out.

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};

use crate::types::common::{
    Error, Extra, ReadError, Retry, RetryAfter, RetryWord, Words, YesNoUnknown,
};

/// The answer to a request that could not be read or is not allowed. Nothing of it ran.
#[derive(Debug, Clone)]
pub(super) struct Refused {
    error: ReadError,
    say: &'static str,
    retry: Retry,
    fix: Option<&'static str>,
    field: Option<String>,
}

impl Refused {
    fn new(error: ReadError, say: &'static str) -> Self {
        Self {
            error,
            say,
            retry: Retry::Word(RetryWord::No),
            fix: None,
            field: None,
        }
    }

    /// The request itself is wrong, at this place in its body.
    pub(super) fn bad(say: &'static str, field: Option<String>) -> Self {
        Self {
            field,
            ..Self::new(ReadError::BadRequest, say)
        }
    }

    /// The caller lacks the right.
    pub(super) fn needs_right() -> Self {
        Self {
            retry: Retry::Word(RetryWord::WhenChanged),
            // A program that nobody can be named for gets rights as a device of its own.
            fix: Some("device.invite"),
            ..Self::new(ReadError::NeedsRight, "Not allowed for this program.") // PLACEHOLDER(copy)
        }
    }

    /// This build does not have it.
    pub(super) fn unavailable() -> Self {
        Self::new(
            ReadError::Unavailable,
            "This version of clauth does not have this yet.",
        )
    }

    /// The engine is not ready yet, or not any more.
    pub(super) fn not_now() -> Self {
        Self {
            retry: Retry::After(RetryAfter {
                after_s: 1,
                extra: Extra::default(),
            }),
            ..Self::new(
                ReadError::Unavailable,
                "The daemon is restarting and did not take the action.",
            )
        }
    }

    /// The chat was not read yet, or cannot be read now.
    pub(super) fn not_read() -> Self {
        Self {
            retry: Retry::After(RetryAfter {
                after_s: 1,
                extra: Extra::default(),
            }),
            ..Self::new(ReadError::Unavailable, "This chat has not been read yet.") // PLACEHOLDER(copy)
        }
    }

    pub(super) fn no_object(say: &'static str) -> Self {
        Self::new(ReadError::NoObject, say)
    }

    pub(super) fn too_large() -> Self {
        Self::new(ReadError::TooLarge, "The request is too large.") // PLACEHOLDER(copy)
    }

    /// The stream already carries as many topics as it may.
    pub(super) fn too_many() -> Self {
        Self::new(
            ReadError::TooMany,
            "The stream already carries as many topics as it may.", // PLACEHOLDER(copy)
        )
    }

    /// What the caller is told.
    pub(super) fn into_error(self) -> Error {
        Error {
            error: self.error.word().word.to_owned(),
            say: self.say.to_owned(),
            retry: self.retry,
            ran: YesNoUnknown::No,
            fix: self.fix.map(ToOwned::to_owned),
            field: self.field,
            extra: Extra::default(),
        }
    }
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        let status = match self.error {
            ReadError::BadRequest => StatusCode::BAD_REQUEST,
            ReadError::NoDevice => StatusCode::UNAUTHORIZED,
            ReadError::NeedsRight => StatusCode::FORBIDDEN,
            ReadError::NoObject => StatusCode::NOT_FOUND,
            ReadError::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            ReadError::TooMany => StatusCode::CONFLICT,
            ReadError::TooManyRequests => StatusCode::TOO_MANY_REQUESTS,
            ReadError::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        };
        (status, Json(self.into_error())).into_response()
    }
}
