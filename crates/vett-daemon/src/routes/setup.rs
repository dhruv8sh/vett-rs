use axum::Json;
use axum::extract::State;
use vett_api::IdentityDto;

use crate::error::ApiError;
use crate::state::AppState;

/// Asks GitHub who the user is and records it in the config file.
pub async fn identity(State(s): State<AppState>) -> Result<Json<IdentityDto>, ApiError> {
    let login = s.forge.current_user().await?;
    let mut config = s
        .config
        .read()
        .map_err(|_| ApiError::internal("config lock poisoned"))?
        .clone();
    config.user.login = Some(login.clone());
    config
        .save(&s.paths.config_file())
        .map_err(|e| ApiError::internal(format!("{e:#}")))?;
    *s.config
        .write()
        .map_err(|_| ApiError::internal("config lock poisoned"))? = config;
    Ok(Json(IdentityDto { login }))
}
