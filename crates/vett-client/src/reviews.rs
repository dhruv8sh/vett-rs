//! Typed calls for agent reviews (`/v1/reviews...`).

use std::pin::Pin;
use std::time::Duration;

use futures::Stream;
use hyper::Method;
use vett_api::{
    CancelReviewReq, GuideChoiceDto, ListDto, PostReviewRequest, ReviewDraftDto, ReviewDto,
    ReviewGuidesDto, ReviewListParams, ReviewLogDto, ReviewLogParams, ReviewRequestDto,
    ReviewRequestsParams, StartReviewsRequest, StreamFrameDto, routes,
};

use crate::{Client, ClientError};

/// How long posting a review may take: longer than the daemon's own limit on talking to
/// GitHub, so the client does not give up on a post that may still succeed.
pub const POST_REVIEW_TIMEOUT: Duration = Duration::from_secs(180);

impl Client {
    /// `GET /v1/reviews/requests`: open PRs awaiting your review (oldest update first), in
    /// every project or in `project` (name, id, root path or `owner/name`).
    pub async fn review_requests(
        &self,
        project: Option<&str>,
    ) -> Result<ListDto<ReviewRequestDto>, ClientError> {
        let params = ReviewRequestsParams {
            project: project.map(str::to_string),
            ..Default::default()
        };
        self.get_query(routes::REVIEW_REQUESTS, &params).await
    }

    /// `GET /v1/reviews/requests` with pagination and project filters.
    pub async fn review_requests_query(
        &self,
        params: &ReviewRequestsParams,
    ) -> Result<ListDto<ReviewRequestDto>, ClientError> {
        self.get_query(routes::REVIEW_REQUESTS, params).await
    }

    /// `GET /v1/reviews/requests/stream`: streams per-repo batches as each repository finishes.
    pub async fn review_requests_stream(
        &self,
        params: &ReviewRequestsParams,
    ) -> Result<
        Pin<Box<dyn Stream<Item = Result<StreamFrameDto<ReviewRequestDto>, ClientError>> + Send>>,
        ClientError,
    > {
        self.open_json_stream(routes::REVIEW_REQUESTS_STREAM, params)
            .await
    }

    /// `POST /v1/reviews/start`: queues reviews (existing ones of the same head are returned
    /// instead of new ones), in request order.
    pub async fn start_reviews(
        &self,
        request: &StartReviewsRequest,
    ) -> Result<Vec<ReviewDto>, ClientError> {
        self.post(routes::REVIEWS_START, request).await
    }

    /// `GET /v1/reviews`: newest first.
    pub async fn reviews(&self, params: &ReviewListParams) -> Result<Vec<ReviewDto>, ClientError> {
        self.get_query(routes::REVIEWS, params).await
    }

    /// `GET /v1/reviews/{key}`: a full id, or a unique prefix or suffix of at least 4
    /// characters.
    pub async fn review(&self, key: &str) -> Result<ReviewDto, ClientError> {
        self.get(&routes::review(key)).await
    }

    /// `PUT /v1/reviews/{key}/draft`: replaces the draft of a drafted review.
    pub async fn edit_review_draft(
        &self,
        key: &str,
        draft: &ReviewDraftDto,
    ) -> Result<ReviewDto, ClientError> {
        self.put(&routes::review_draft(key), draft).await
    }

    /// `POST /v1/reviews/{key}/post`: posts the draft to GitHub. Refused (`conflict`) when
    /// the PR head moved since the draft, unless `allow_stale`.
    pub async fn post_review(
        &self,
        key: &str,
        allow_stale: bool,
    ) -> Result<ReviewDto, ClientError> {
        self.post_review_expecting(key, allow_stale, None).await
    }

    /// Like [`Client::post_review`], but with the draft the user was shown: the daemon
    /// refuses (`conflict`) if the stored draft is no longer exactly `expected`.
    pub async fn post_review_expecting(
        &self,
        key: &str,
        allow_stale: bool,
        expected: Option<&ReviewDraftDto>,
    ) -> Result<ReviewDto, ClientError> {
        let body = serde_json::to_vec(&PostReviewRequest {
            allow_stale,
            expected_draft: expected.cloned(),
        })
        .map_err(|e| ClientError::Protocol(e.to_string()))?;
        self.call_within(
            self.response_timeout.max(POST_REVIEW_TIMEOUT),
            Method::POST,
            &routes::review_post(key),
            Some(body),
        )
        .await
    }

    /// `POST /v1/reviews/{key}/cancel`: a queued review is cancelled, a drafted one discarded,
    /// a running one asked to stop (its state changes once the agent stopped).
    pub async fn cancel_review(
        &self,
        key: &str,
        reason: Option<&str>,
    ) -> Result<ReviewDto, ClientError> {
        let body = CancelReviewReq {
            reason: reason.map(str::to_string),
        };
        self.post(&routes::review_cancel(key), &body).await
    }

    /// `DELETE /v1/reviews/{key}`: removes an ended review run (a drafted one's draft is
    /// discarded unposted) and its log; answers with the run as it was. A queued or running
    /// review is a conflict: cancel it first.
    pub async fn delete_review(&self, key: &str) -> Result<ReviewDto, ClientError> {
        self.delete(&routes::review(key)).await
    }

    /// `GET /v1/reviews/{key}/log`: a chunk of the agent's log from `params.offset`.
    pub async fn review_log(
        &self,
        key: &str,
        params: &ReviewLogParams,
    ) -> Result<ReviewLogDto, ClientError> {
        self.get_query(&routes::review_log(key), params).await
    }

    /// `GET /v1/projects/{project}/review-guides`: the review guides found in the project's
    /// clone and its remembered choice.
    pub async fn review_guides(&self, project: &str) -> Result<ReviewGuidesDto, ClientError> {
        self.get(&routes::review_guides(project)).await
    }

    /// `PUT /v1/projects/{project}/review-guide`: remembers `choice` (an `always` path is
    /// validated by the daemon).
    pub async fn set_review_guide(
        &self,
        project: &str,
        choice: &GuideChoiceDto,
    ) -> Result<ReviewGuidesDto, ClientError> {
        self.put(&routes::review_guide(project), choice).await
    }

    /// `DELETE /v1/projects/{project}/review-guide`: forgets the remembered choice.
    pub async fn forget_review_guide(&self, project: &str) -> Result<ReviewGuidesDto, ClientError> {
        self.delete(&routes::review_guide(project)).await
    }
}
