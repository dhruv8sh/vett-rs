//! The package as a whole: its manifest, and that each request reaches the part it is for.

use serde_json::{Value, json};
use vett_pkg_testkit::{FakeHost, check_package};

fn host() -> FakeHost {
    FakeHost::start(vett_pkg_github::package(), |_, _| {
        Ok(json!({ "items": [] }))
    })
}

#[test]
fn the_manifest_matches_the_package() {
    let m = check_package(
        include_str!("../package.ron"),
        env!("CARGO_PKG_NAME"),
        &mut host(),
    );
    assert_eq!(m.name, "github");
}

#[test]
fn every_page_has_rows_and_a_view() {
    let mut host = host();
    let pages: Vec<String> = host.declaration().tabs.keys().cloned().collect();
    for page in pages {
        assert_eq!(host.source(&page), Vec::<Value>::new(), "{page}");
        vett_pkg_testkit::Screen::open(&mut host, &page, vett_sdk::protocol::Surface::Tui)
            .text(&mut host);
    }
}
