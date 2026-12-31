//! The first-party settings package, shipped beside `vett`.

fn main() -> std::io::Result<()> {
    vett_sdk::run(vett_pkg_settings::Settings::default())
}
