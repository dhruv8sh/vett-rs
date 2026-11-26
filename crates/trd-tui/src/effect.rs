//! What [`update`](crate::app::update) asks the runtime to do. Effects are plain data, so
//! tests can assert on them; [`runtime`](crate::runtime) executes them.

use trd_api::{ReviewDraftDto, ReviewPrRef};

use crate::msg::Resource;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Fetch a resource; answered with `Msg::Loaded` or `Msg::FetchFailed`.
    Fetch(Resource),
    /// Read a build log from `offset`; answered with `Msg::BuildLog` or `Msg::BuildLogFailed`.
    FetchBuildLog { id: String, offset: u64 },
    /// Answered with `Msg::Done(Done::BuildCancelled)` or `Msg::Failed`.
    CancelBuild { id: String },
    /// One bulk `start_reviews` call at `effort`; answered with
    /// `Msg::Done(Done::ReviewsStarted)` or `Msg::ReviewsStartFailed`.
    StartReviews {
        prs: Vec<ReviewPrRef>,
        effort: String,
    },
    /// Answered with `Msg::Done(Done::ReviewCancelled)` or `Msg::Failed`.
    CancelReview { id: String },
    /// Read a review's agent log from `offset`; answered with `Msg::ReviewLog` or
    /// `Msg::ReviewLogFailed`.
    FetchReviewLog { id: String, offset: u64 },
    /// PUT the draft; answered with `Msg::Done(Done::DraftSaved)` or `Msg::DraftSaveFailed`.
    SaveDraft { id: String, draft: ReviewDraftDto },
    /// Post the review to GitHub. `expected` is the draft the user confirmed: the daemon
    /// refuses if the stored draft differs. Answered with `Msg::Done(Done::ReviewPosted)` or
    /// `Msg::ReviewPostFailed`.
    PostReview {
        id: String,
        allow_stale: bool,
        expected: ReviewDraftDto,
    },
    /// Open in the browser (`xdg-open`/`open`, detached); failures come back as `Msg::Failed`.
    OpenUrl(String),
    /// Leave the alternate screen and raw mode, run `program args...` on the real terminal,
    /// then restore the TUI. Answered with `Msg::Resumed { tag, .. }`.
    Suspend {
        program: String,
        args: Vec<String>,
        tag: String,
    },
    /// Write `initial` to a temporary file named `*{suffix}`, open it in `$VISUAL`/`$EDITOR`
    /// (default `vi`) with the TUI suspended, and read it back. Answered with
    /// `Msg::Edited { target, .. }`.
    Edit {
        initial: String,
        suffix: String,
        target: EditTarget,
    },
}

/// What an [`Effect::Edit`] edits, so its result is applied to exactly that place, and only
/// while the same editor session is still open (messages that arrived during the edit are
/// handled before the result).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditTarget {
    /// Comment `index` of the draft of `review_id`, in draft editor session `session`.
    ReviewComment {
        review_id: String,
        session: u64,
        index: usize,
    },
    /// The summary of the draft of `review_id`, in draft editor session `session`.
    ReviewSummary { review_id: String, session: u64 },
}
