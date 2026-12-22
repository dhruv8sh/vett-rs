//! The first-party prs package, shipped beside `vett`.

fn main() -> std::io::Result<()> {
    vett_sdk::run(vett_pkg_prs::Prs)
}
