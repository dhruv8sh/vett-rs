//! Typed calls for settings (`/v1/settings...`).

use hyper::Method;
use vett_api::{SetSettingReq, SettingDto, SettingsDto, SettingsParams, routes};

use crate::{Client, ClientError};

fn with_project(path: &str, project: Option<&str>) -> Result<String, ClientError> {
    let params = SettingsParams {
        project: project.map(str::to_string),
    };
    let qs =
        serde_urlencoded::to_string(&params).map_err(|e| ClientError::Protocol(e.to_string()))?;
    Ok(if qs.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{qs}")
    })
}

impl Client {
    /// `GET /v1/costs`: agent cost totals.
    pub async fn costs(
        &self,
        params: &vett_api::CostParams,
    ) -> Result<vett_api::CostReportDto, ClientError> {
        self.get_query(routes::COSTS, params).await
    }

    /// `GET /v1/costs/summary`: today and the last 7 days, and the daily cap.
    pub async fn cost_summary(
        &self,
        project: Option<&str>,
    ) -> Result<vett_api::CostSummaryDto, ClientError> {
        self.get(&with_project(routes::COSTS_SUMMARY, project)?)
            .await
    }

    /// `POST /v1/notify/test`: the daemon sends one test desktop notification.
    pub async fn notify_test(&self) -> Result<vett_api::NotifyTestDto, ClientError> {
        self.post_empty(routes::NOTIFY_TEST).await
    }

    /// `GET /v1/settings`: every setting, resolved for `project` (name, id, root or
    /// `owner/name`), or globally.
    pub async fn settings(&self, project: Option<&str>) -> Result<SettingsDto, ClientError> {
        self.get(&with_project(routes::SETTINGS, project)?).await
    }

    /// `PUT /v1/settings/{key}`: sets `key` in `project`'s scope (globally when `None`).
    pub async fn set_setting(
        &self,
        key: &str,
        project: Option<&str>,
        value: serde_json::Value,
    ) -> Result<SettingDto, ClientError> {
        self.put(
            &with_project(&routes::setting(key), project)?,
            &SetSettingReq { value },
        )
        .await
    }

    /// `DELETE /v1/settings/{key}`: `key` inherits again in that scope.
    pub async fn unset_setting(
        &self,
        key: &str,
        project: Option<&str>,
    ) -> Result<SettingDto, ClientError> {
        self.call(
            Method::DELETE,
            &with_project(&routes::setting(key), project)?,
            None,
        )
        .await
    }
}
