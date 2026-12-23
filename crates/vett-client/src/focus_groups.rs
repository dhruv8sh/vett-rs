//! Typed calls for focus groups (`/v1/focus-groups`).

use vett_api::{FocusGroupDto, PutFocusGroupReq, routes};

use crate::{Client, ClientError};

impl Client {
    /// `GET /v1/focus-groups`: every group, by name.
    pub async fn focus_groups(&self) -> Result<Vec<FocusGroupDto>, ClientError> {
        self.get(routes::FOCUS_GROUPS).await
    }

    /// `PUT /v1/focus-groups/{name}`: creates the group, or changes its projects or name.
    pub async fn put_focus_group(
        &self,
        name: &str,
        req: &PutFocusGroupReq,
    ) -> Result<FocusGroupDto, ClientError> {
        self.put(&routes::focus_group(name), req).await
    }

    /// `DELETE /v1/focus-groups/{name}`.
    pub async fn delete_focus_group(&self, name: &str) -> Result<FocusGroupDto, ClientError> {
        self.delete(&routes::focus_group(name)).await
    }
}
