//! `vett-gui`: the vett desktop window. `vett gui` starts it.
//!
//! `--scripted` and `VETT_GUI_SCRIPTED` selected this shell while it was opt-in; they are
//! still accepted and ignored for one release.

use vett_paths::Paths;

fn main() -> eframe::Result {
    let paths = match Paths::resolve() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("vett-gui: {e}");
            std::process::exit(2);
        }
    };
    let client = vett_gui::client(&paths);
    vett_gui::scripted::run(paths, client)
}
