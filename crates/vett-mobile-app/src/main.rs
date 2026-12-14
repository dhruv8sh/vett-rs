//! A phone-sized desktop window running the Android client's UI, for
//! development without a device or emulator.
//!
//! `vett-mobile-preview` shows the local daemon's data (it never starts the
//! daemon); `vett-mobile-preview --demo` shows canned data.

use vett_mobile_app::Source;

fn main() -> eframe::Result {
    let source = if std::env::args().any(|a| a == "--demo") {
        Source::Demo
    } else {
        match vett_paths::Paths::resolve() {
            Ok(paths) => Source::Socket(paths.socket()),
            Err(e) => {
                eprintln!("vett-mobile-preview: {e}; showing demo data");
                Source::Demo
            }
        }
    };
    vett_mobile_app::run(vett_mobile_app::preview_options(), source)
}
