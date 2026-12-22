//! The first-party reviews package, shipped beside `vett`.

fn main() -> std::io::Result<()> {
    vett_sdk::run(vett_pkg_reviews::Reviews)
}
