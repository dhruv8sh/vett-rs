//! A phone-sized desktop window running the Android client's UI, for
//! development without a device or emulator.

fn main() -> eframe::Result {
    vett_mobile_app::run(vett_mobile_app::preview_options())
}
