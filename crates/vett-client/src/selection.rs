//! Typed calls for profiles, personas and defaults (`/v1/projects/{p}/selection` and friends).

use vett_api::{
    DefaultDto, ProfileDto, ResolveRequestDto, ResolvedSelectionDto, SelectionCatalogDto,
    SetDefaultReq, routes,
};

use crate::{Client, ClientError};

impl Client {
    /// `GET /v1/projects/{project}/selection`: the profiles and personas found for the
    /// project and its effective defaults.
    pub async fn selection(&self, project: &str) -> Result<SelectionCatalogDto, ClientError> {
        self.get(&routes::project_selection(project)).await
    }

    /// `GET /v1/projects/{project}/profiles/{name}`.
    pub async fn profile(&self, project: &str, name: &str) -> Result<ProfileDto, ClientError> {
        self.get(&routes::project_profile(project, name)).await
    }

    /// `PUT .../defaults/{kind}`: `name` becomes the default profile for `kind` (`task`,
    /// `review` or `build`) in `project`'s scope, or the user's when `scope` is `None`.
    pub async fn set_default(
        &self,
        scope: Option<&str>,
        kind: &str,
        name: &str,
    ) -> Result<DefaultDto, ClientError> {
        let path = match scope {
            Some(project) => routes::project_default(project, kind),
            None => routes::user_default(kind),
        };
        self.put(
            &path,
            &SetDefaultReq {
                profile: name.to_string(),
            },
        )
        .await
    }

    /// `DELETE .../defaults/{kind}`: the scope inherits the default again.
    pub async fn forget_default(
        &self,
        scope: Option<&str>,
        kind: &str,
    ) -> Result<DefaultDto, ClientError> {
        let path = match scope {
            Some(project) => routes::project_default(project, kind),
            None => routes::user_default(kind),
        };
        self.delete(&path).await
    }

    /// `POST /v1/projects/{project}/selection/resolve`: what the selection would run as.
    /// Stores nothing.
    pub async fn resolve_selection(
        &self,
        project: &str,
        req: &ResolveRequestDto,
    ) -> Result<ResolvedSelectionDto, ClientError> {
        self.post(&routes::project_selection_resolve(project), req)
            .await
    }
}
