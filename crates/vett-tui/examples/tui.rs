//! Opens the TUI against the local daemon, the way `vett` connects (without autostart: start
//! the daemon first with `vett daemon --detach`).
//!
//! `cargo run -p vett-tui --example tui`

use vett_client::Client;
use vett_paths::Paths;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let paths = Paths::resolve()?;
    vett_tui::run(Client::new(paths.socket()), vett_tui::Options::default()).await
}
