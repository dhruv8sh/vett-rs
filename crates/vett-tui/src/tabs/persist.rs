use vett_client::flow::{save_tab_config, save_tabs_write_through};

use crate::app::App;

/// Saves `app.tab_config` to `tabs.json` and, write-through, to the active workflow profile.
/// A no-op when the app has no tabs file. Callers roll their in-memory change back on `Err`.
pub fn persist_tab_config(app: &App) -> Result<(), String> {
    let Some(path) = app.tabs_path.as_deref() else {
        return Ok(());
    };
    match app.effective_workflows_dir() {
        Some(dir) => {
            save_tabs_write_through(path, &dir, &app.tab_config, app.active_workflow.as_deref())
                .map(|_| ())
        }
        None => save_tab_config(path, &app.tab_config),
    }
}
