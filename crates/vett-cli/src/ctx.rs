use std::time::Duration;

use vett_api::{ErrorBody, ErrorCode};
use vett_client::{Autostart, Client};
use vett_paths::Paths;

pub struct Ctx {
    pub json: bool,
    pub paths: Paths,
    /// Starts the daemon on demand (unless `VETT_NO_AUTOSTART=1`).
    pub client: Client,
    /// Never starts the daemon; for `daemon stop`.
    pub plain_client: Client,
}

impl Ctx {
    pub fn new(json: bool) -> Result<Self, ErrorBody> {
        let paths = Paths::resolve()
            .map_err(|e| ErrorBody::new(ErrorCode::Usage, e.to_string()).with_hint(e.hint()))?;
        let plain_client = Client::new(paths.socket());
        let mut client = plain_client.clone();
        if std::env::var_os("VETT_NO_AUTOSTART").is_none_or(|v| v != "1") {
            let program = std::env::current_exe()
                .map_err(|e| ErrorBody::internal(format!("cannot locate the vett binary: {e}")))?;
            client = client.with_autostart(Autostart {
                program,
                log_file: paths.daemon_log(),
                startup_error: paths.startup_error_file(),
                wait: Duration::from_secs(5),
            });
        }
        Ok(Self {
            json,
            paths,
            client,
            plain_client,
        })
    }
}
