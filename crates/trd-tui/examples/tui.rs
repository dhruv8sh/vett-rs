//! Opens the TUI against the local daemon, the way `trd` connects (without autostart: start
//! the daemon first with `trd daemon --detach`).
//!
//! `cargo run -p trd-tui --example tui`

use trd_client::Client;
use trd_paths::Paths;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let paths = Paths::resolve()?;
    let options = trd_tui::Options {
        launchers: paths.launchers(),
        ..trd_tui::Options::default()
    };
    trd_tui::run(Client::new(paths.socket()), options).await
}
