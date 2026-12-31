//! `vett-gui`: the desktop window over the daemon's models. Tabs are package views
//! ([`scripted`]); the binary (`main.rs`) only resolves paths and opens the window.

pub mod components;
pub mod icons;
pub mod scripted;
#[cfg(not(target_os = "android"))]
pub mod terminal;
pub mod theme;
#[cfg(not(target_os = "android"))]
pub mod workflows;

use std::path::PathBuf;
use std::time::Duration;

use vett_client::{Autostart, Client};
use vett_paths::Paths;

/// A client that starts the daemon when the `vett` binary sits beside this one.
pub fn client(paths: &Paths) -> Client {
    let client = Client::new(paths.socket());
    match vett_binary() {
        Some(program) => client.with_autostart(Autostart {
            program,
            log_file: paths.daemon_log(),
            startup_error: paths.startup_error_file(),
            wait: Duration::from_secs(5),
        }),
        None => client,
    }
}

fn vett_binary() -> Option<PathBuf> {
    let p = std::env::current_exe().ok()?.with_file_name("vett");
    p.is_file().then_some(p)
}
