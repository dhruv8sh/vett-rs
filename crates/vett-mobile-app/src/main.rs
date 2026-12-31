//! A phone-sized window running the Android app, for development without a device.
//!
//! `vett-mobile-preview` shows the local daemon's phone pages over its sockets (it never
//! starts a daemon); `vett-mobile-preview --paired DIR` pairs like a phone does, and keeps
//! what the phone keeps in `DIR`.

use vett_mobile_app::Source;

fn main() -> eframe::Result {
    let mut args = std::env::args_os().skip(1);
    let source = match args.next() {
        Some(a) if a == "--paired" => match args.next() {
            Some(dir) => Source::Paired(dir.into()),
            None => usage("--paired needs a directory"),
        },
        Some(a) => usage(&format!("unknown argument {}", a.to_string_lossy())),
        None => match vett_paths::Paths::resolve() {
            Ok(paths) => Source::Socket(paths),
            Err(e) => usage(&e.to_string()),
        },
    };
    vett_mobile_app::run(vett_mobile_app::preview_options(), source)
}

fn usage(why: &str) -> ! {
    eprintln!("vett-mobile-preview: {why}\nusage: vett-mobile-preview [--paired DIR]");
    std::process::exit(2)
}
