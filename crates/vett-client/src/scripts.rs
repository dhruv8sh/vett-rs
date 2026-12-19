//! Typed calls for Luau scripting (`/v1/scripts...`, `/v1/journal`).

use hyper::Method;
use vett_api::{JournalEntryDto, JournalParams, RunCommandDto, RunCommandReq, ScriptsDto, routes};

use crate::{Client, ClientError, error_from, read_body};

impl Client {
    /// `GET /v1/scripts`: loaded packages and diagnostics.
    pub async fn scripts(&self) -> Result<ScriptsDto, ClientError> {
        self.get(routes::SCRIPTS).await
    }

    /// `POST /v1/scripts/reload`: reloads every package (trust is read again).
    pub async fn reload_scripts(&self) -> Result<ScriptsDto, ClientError> {
        self.post_empty(routes::SCRIPTS_RELOAD).await
    }

    /// `POST /v1/scripts/run`: runs, previews or asks to confirm a package command.
    pub async fn run_command(&self, req: &RunCommandReq) -> Result<RunCommandDto, ClientError> {
        self.post(routes::SCRIPTS_RUN, req).await
    }

    /// `GET /v1/scripts/stubs`: the `vett.d.luau` declarations, as text.
    pub async fn stubs(&self) -> Result<String, ClientError> {
        self.get_text(routes::SCRIPTS_STUBS).await
    }

    /// `GET /v1/journal`: mutating calls and previews, oldest first.
    pub async fn journal(
        &self,
        params: &JournalParams,
    ) -> Result<Vec<JournalEntryDto>, ClientError> {
        self.get_query(routes::JOURNAL, params).await
    }

    /// A `GET` whose successful body is text, not JSON.
    pub async fn get_text(&self, path: &str) -> Result<String, ClientError> {
        let answered = async {
            let resp = self.send(Method::GET, path, None).await?;
            if !resp.status().is_success() {
                return Err(error_from(resp).await);
            }
            let (_, bytes) = read_body(resp).await?;
            String::from_utf8(bytes.to_vec())
                .map_err(|e| ClientError::Protocol(format!("response is not UTF-8: {e}")))
        };
        tokio::time::timeout(self.response_timeout, answered)
            .await
            .map_err(|_| self.not_responding(self.response_timeout))?
    }
}
