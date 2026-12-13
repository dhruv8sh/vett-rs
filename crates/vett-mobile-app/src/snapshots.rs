//! Renders every view at phone size to PNG, for looking at the UI without a
//! device. Needs a GPU, so it is ignored by default:
//!
//! `VETT_SNAPSHOT_DIR=/tmp/shots cargo test -p vett-mobile-app snapshots -- --ignored`

use eframe::egui;
use egui_kittest::Harness;
use vett_mobile::{Msg, Screen, View};

use crate::backend::Backend;
use crate::ui::MobileApp;

fn harness() -> Harness<'static, MobileApp> {
    Harness::builder()
        .with_size(egui::vec2(412.0, 892.0))
        .with_pixels_per_point(2.0)
        .wgpu()
        .build_eframe(|cc| {
            crate::theme::apply(&cc.egui_ctx);
            MobileApp::new(Backend::Demo)
        })
}

#[test]
#[ignore = "needs a GPU; run with --ignored"]
fn snapshots() {
    let dir = std::env::var_os("VETT_SNAPSHOT_DIR").map_or_else(std::env::temp_dir, Into::into);
    std::fs::create_dir_all(&dir).unwrap();
    let mut shots: Vec<(String, Vec<Msg>)> = View::ALL
        .iter()
        .map(|v| (format!("{v:?}").to_lowercase(), vec![Msg::Show(*v)]))
        .collect();
    shots.push((
        "review-detail".into(),
        vec![
            Msg::Show(View::Reviews),
            Msg::Open(Screen::Review { id: "r1".into() }),
        ],
    ));
    shots.push((
        "pr-detail".into(),
        vec![
            Msg::Show(View::Prs),
            Msg::Open(Screen::Pr {
                repo: "dhruv/vett-rs".into(),
                number: 158,
            }),
        ],
    ));
    for (name, msgs) in shots {
        let mut h = harness();
        for msg in msgs {
            h.state_mut().send(msg, None);
        }
        h.run();
        let image = h.render().expect("rendered");
        let path = dir.join(format!("{name}.png"));
        image.save(&path).unwrap();
        eprintln!("wrote {}", path.display());
    }
}

/// Every non-ASCII character in the UI's sources must be drawable by the
/// bundled fonts, or egui shows a box (and panics in debug builds).
#[test]
fn every_glyph_the_ui_uses_is_in_the_bundled_fonts() {
    let sources = [
        include_str!("ui.rs"),
        include_str!("views.rs"),
        include_str!("widgets.rs"),
        include_str!("demo.rs"),
        include_str!("../../vett-mobile/src/badges.rs"),
    ];
    let ctx = egui::Context::default();
    ctx.run_ui(egui::RawInput::default(), |_| {})
        .textures_delta
        .clear();
    let font = egui::FontId::proportional(16.0);
    let mut missing: Vec<char> = sources
        .iter()
        .flat_map(|s| s.chars())
        .filter(|c| !c.is_ascii())
        .filter(|c| !ctx.fonts_mut(|f| f.has_glyph(&font, *c)))
        .collect();
    missing.sort_unstable();
    missing.dedup();
    assert!(missing.is_empty(), "no glyph for {missing:?}");
}
