//! Typed calls for package executables (`/v1/packages...`, `/v1/ui`).

use std::pin::Pin;

use futures::Stream;
use serde_json::Value;
use vett_api::{
    FrameReply, FrameRequest, PackageActReq, PackageActionReq, PackageActionResultReq,
    PackageCommandReq, PackageInputReq, PackageNotice, PackageOutcomeDto, PackageSourceReq,
    PackagesDto, UiDto, ViewContext, routes,
};

use crate::{Client, ClientError};

impl Client {
    /// `GET /v1/packages`.
    pub async fn packages(&self) -> Result<PackagesDto, ClientError> {
        self.get(routes::PACKAGES).await
    }

    /// `POST /v1/packages/reload`.
    pub async fn reload_packages(&self) -> Result<PackagesDto, ClientError> {
        self.post_empty(routes::PACKAGES_RELOAD).await
    }

    /// A tab's rows.
    pub async fn package_source(&self, tab: &str) -> Result<Value, ClientError> {
        let req = PackageSourceReq { tab: tab.into() };
        self.post(routes::PACKAGES_SOURCE, &req).await
    }

    /// A tab's widget tree.
    pub async fn package_render(&self, view: &ViewContext) -> Result<Value, ClientError> {
        self.post(routes::PACKAGES_RENDER, view).await
    }

    /// One frame of a component.
    pub async fn package_frame(&self, req: &FrameRequest) -> Result<FrameReply, ClientError> {
        self.post(routes::PACKAGES_FRAME, req).await
    }

    pub async fn package_command(
        &self,
        req: &PackageCommandReq,
    ) -> Result<PackageOutcomeDto, ClientError> {
        self.post(routes::PACKAGES_COMMAND, req).await
    }

    pub async fn package_input(
        &self,
        req: &PackageInputReq,
    ) -> Result<PackageOutcomeDto, ClientError> {
        self.post(routes::PACKAGES_INPUT, req).await
    }

    pub async fn package_act(&self, req: &PackageActReq) -> Result<PackageOutcomeDto, ClientError> {
        self.post(routes::PACKAGES_ACT, req).await
    }

    pub async fn package_action_result(
        &self,
        req: &PackageActionResultReq,
    ) -> Result<PackageOutcomeDto, ClientError> {
        self.post(routes::PACKAGES_ACTION_RESULT, req).await
    }

    pub async fn package_action(
        &self,
        req: &PackageActionReq,
    ) -> Result<PackageOutcomeDto, ClientError> {
        self.post(routes::PACKAGES_ACTION, req).await
    }

    /// Key bindings and theme.
    pub async fn ui(&self) -> Result<UiDto, ClientError> {
        self.get(routes::UI).await
    }

    /// `GET /v1/packages/events`, until the daemon stops.
    pub async fn package_events(
        &self,
    ) -> Result<Pin<Box<dyn Stream<Item = Result<PackageNotice, ClientError>> + Send>>, ClientError>
    {
        self.open_json_stream(routes::PACKAGES_EVENTS, &()).await
    }
}
