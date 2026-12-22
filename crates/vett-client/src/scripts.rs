//! Typed calls for packages (`/v1/scripts...`, `/v1/journal`).

use vett_api::{JournalEntryDto, JournalParams, RunCommandDto, RunCommandReq, ScriptsDto, routes};

use crate::{Client, ClientError};

impl Client {
    /// `GET /v1/scripts`: loaded packages and diagnostics.
    pub async fn scripts(&self) -> Result<ScriptsDto, ClientError> {
        self.get(routes::SCRIPTS).await
    }

    /// `POST /v1/scripts/reload`: reloads every package.
    pub async fn reload_scripts(&self) -> Result<ScriptsDto, ClientError> {
        self.post_empty(routes::SCRIPTS_RELOAD).await
    }

    /// `POST /v1/scripts/run`: runs, previews or asks to confirm a package command.
    pub async fn run_command(&self, req: &RunCommandReq) -> Result<RunCommandDto, ClientError> {
        self.post(routes::SCRIPTS_RUN, req).await
    }

    /// `GET /v1/journal`: mutating calls and previews, oldest first.
    pub async fn journal(
        &self,
        params: &JournalParams,
    ) -> Result<Vec<JournalEntryDto>, ClientError> {
        self.get_query(routes::JOURNAL, params).await
    }
}
