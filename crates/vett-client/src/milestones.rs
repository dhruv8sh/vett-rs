//! Typed calls managing milestones (`/v1/forge/milestones/...`).

use vett_api::{
    CloseMilestoneReq, ClosedMilestoneDto, CreateMilestoneReq, EditMilestoneReq,
    MilestoneDetailDto, MilestoneDto, MilestoneRefReq, MilestoneRollDto, NextMilestoneDto,
    NextMilestoneParams, ReleaseNotesDto, ReleaseNotesReq, RollMilestoneReq, routes,
};

use crate::{Client, ClientError};

impl Client {
    /// `GET /v1/forge/milestones/show`: the milestone with its open items.
    pub async fn milestone(
        &self,
        req: &MilestoneRefReq,
    ) -> Result<MilestoneDetailDto, ClientError> {
        self.get_query(routes::FORGE_MILESTONE_SHOW, req).await
    }

    /// `POST /v1/forge/milestones/create`.
    pub async fn create_milestone(
        &self,
        req: &CreateMilestoneReq,
    ) -> Result<MilestoneDto, ClientError> {
        self.post(routes::FORGE_MILESTONE_CREATE, req).await
    }

    /// `POST /v1/forge/milestones/edit`.
    pub async fn edit_milestone(
        &self,
        req: &EditMilestoneReq,
    ) -> Result<MilestoneDto, ClientError> {
        self.post(routes::FORGE_MILESTONE_EDIT, req).await
    }

    /// `POST /v1/forge/milestones/close`.
    pub async fn close_milestone(
        &self,
        req: &CloseMilestoneReq,
    ) -> Result<ClosedMilestoneDto, ClientError> {
        self.post(routes::FORGE_MILESTONE_CLOSE, req).await
    }

    /// `POST /v1/forge/milestones/reopen`.
    pub async fn reopen_milestone(
        &self,
        req: &MilestoneRefReq,
    ) -> Result<MilestoneDto, ClientError> {
        self.post(routes::FORGE_MILESTONE_REOPEN, req).await
    }

    /// `POST /v1/forge/milestones/delete`.
    pub async fn delete_milestone(
        &self,
        req: &MilestoneRefReq,
    ) -> Result<MilestoneDto, ClientError> {
        self.post(routes::FORGE_MILESTONE_DELETE, req).await
    }

    /// `GET /v1/forge/milestones/next`: the version after the latest one.
    pub async fn next_milestone(
        &self,
        params: &NextMilestoneParams,
    ) -> Result<NextMilestoneDto, ClientError> {
        self.get_query(routes::FORGE_MILESTONE_NEXT, params).await
    }

    /// `POST /v1/forge/milestones/roll`.
    pub async fn roll_milestone(
        &self,
        req: &RollMilestoneReq,
    ) -> Result<MilestoneRollDto, ClientError> {
        self.post(routes::FORGE_MILESTONE_ROLL, req).await
    }

    /// `POST /v1/forge/milestones/release`: a draft release with the given notes.
    pub async fn draft_release(
        &self,
        req: &vett_api::DraftReleaseReq,
    ) -> Result<vett_api::ReleaseDto, ClientError> {
        self.post(routes::FORGE_MILESTONE_RELEASE, req).await
    }

    /// `POST /v1/forge/milestones/notes`: an agent's draft of the release notes.
    pub async fn release_notes(
        &self,
        req: &ReleaseNotesReq,
    ) -> Result<ReleaseNotesDto, ClientError> {
        self.post(routes::FORGE_MILESTONE_NOTES, req).await
    }
}
