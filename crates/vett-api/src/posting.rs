//! How one review post ended, for clients that post several drafts in a row and report each.
//! The daemon's post errors are told apart by code and by the words clients already rely on
//! ("may already be posted", "already posted", "head moved").

use serde::{Deserialize, Serialize};

use crate::{ErrorBody, ErrorCode};

/// The outcome of posting one review.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, vett_engine::LuauType,
)]
#[serde(rename_all = "snake_case")]
pub enum PostOutcome {
    /// On GitHub and recorded.
    Posted,
    /// Not posted: the pull request head moved since the draft (`allow_stale` overrides).
    Stale,
    /// Not posted: the daemon refused it (not drafted, the draft changed since it was shown,
    /// a verdict or summary GitHub would not take, no such review).
    Refused,
    /// May be on GitHub already: the outcome is unknown. Never retried automatically.
    Ambiguous,
    /// Anything else, including a review that is on GitHub but could not be recorded.
    Error,
}

impl PostOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Posted => "posted",
            Self::Stale => "stale",
            Self::Refused => "refused",
            Self::Ambiguous => "ambiguous",
            Self::Error => "error",
        }
    }
}

/// The review may already be on GitHub: the post's outcome is unknown.
pub fn is_maybe_posted(error: &ErrorBody) -> bool {
    error.message.contains("may already be posted")
}

/// The review is on GitHub, but vett could not record it as posted.
pub fn is_posted_unrecorded(error: &ErrorBody) -> bool {
    !is_maybe_posted(error) && error.message.contains("already posted")
}

/// The pull request head moved since the draft.
pub fn is_stale(error: &ErrorBody) -> bool {
    error.code == ErrorCode::Conflict && error.message.contains("head moved")
}

/// What a failed post means for a report of several posts.
pub fn classify_post_error(error: &ErrorBody) -> PostOutcome {
    if is_maybe_posted(error) {
        PostOutcome::Ambiguous
    } else if is_posted_unrecorded(error) {
        PostOutcome::Error
    } else if is_stale(error) {
        PostOutcome::Stale
    } else {
        match error.code {
            ErrorCode::Refused | ErrorCode::Conflict | ErrorCode::Invalid | ErrorCode::NotFound => {
                PostOutcome::Refused
            }
            _ => PostOutcome::Error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(code: ErrorCode, message: &str) -> ErrorBody {
        ErrorBody::new(code, message)
    }

    #[test]
    fn classifies_the_daemons_post_errors() {
        for (code, message, want) in [
            (
                ErrorCode::Unavailable,
                "the review may already be posted on GitHub (timeout)",
                PostOutcome::Ambiguous,
            ),
            (
                ErrorCode::Internal,
                "the review is already posted on GitHub (u) but vett could not record it",
                PostOutcome::Error,
            ),
            (
                ErrorCode::Conflict,
                "PR head moved since the draft; re-run or pass allow_stale",
                PostOutcome::Stale,
            ),
            (
                ErrorCode::Conflict,
                "the draft changed since it was shown; review it again",
                PostOutcome::Refused,
            ),
            (
                ErrorCode::Invalid,
                "a review must approve or request changes; the comment verdict is not allowed",
                PostOutcome::Refused,
            ),
            (
                ErrorCode::Refused,
                "cannot move review from posted to posted",
                PostOutcome::Refused,
            ),
            (ErrorCode::NotFound, "no review abcd", PostOutcome::Refused),
            (ErrorCode::Unavailable, "gh timed out", PostOutcome::Error),
            (ErrorCode::Auth, "gh is not logged in", PostOutcome::Error),
        ] {
            assert_eq!(classify_post_error(&body(code, message)), want, "{message}");
        }
    }

    #[test]
    fn outcomes_serialize_as_their_names() {
        for o in [
            PostOutcome::Posted,
            PostOutcome::Stale,
            PostOutcome::Refused,
            PostOutcome::Ambiguous,
            PostOutcome::Error,
        ] {
            assert_eq!(
                serde_json::to_value(o).unwrap(),
                serde_json::json!(o.as_str())
            );
        }
    }
}
