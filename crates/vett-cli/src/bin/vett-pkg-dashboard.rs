//! The first-party dashboard package, shipped beside `vett`.

fn main() -> std::io::Result<()> {
    vett_sdk::run(vett_pkg_dashboard::Dashboard)
}
