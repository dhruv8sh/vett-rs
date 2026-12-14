//! Renders every view at phone size to PNG, for looking at the UI without a
//! device. Needs a GPU, so it is ignored by default:
//!
//! `VETT_SNAPSHOT_DIR=/tmp/shots cargo test -p vett-mobile-app snapshots -- --ignored`

use eframe::egui;
use egui_kittest::Harness;
use vett_mobile::{Action, Msg, Screen, View};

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
    let task = |m: Vec<Msg>| [vec![Msg::Show(View::Tasks)], m].concat();
    shots.push((
        "task-detail".into(),
        task(vec![Msg::Open(Screen::Task { id: "t1".into() })]),
    ));
    shots.push((
        "build-detail".into(),
        vec![
            Msg::Show(View::Builds),
            Msg::Open(Screen::Build { id: "b1".into() }),
        ],
    ));
    shots.push((
        "build-log".into(),
        vec![
            Msg::Show(View::Builds),
            Msg::Open(Screen::Build { id: "b1".into() }),
            Msg::Open(Screen::BuildLog { id: "b1".into() }),
        ],
    ));
    shots.push((
        "confirm".into(),
        task(vec![
            Msg::Open(Screen::Task { id: "t1".into() }),
            Msg::Ask(Action::CancelBuild { id: "b1".into() }),
        ]),
    ));
    shots.push((
        "search".into(),
        vec![Msg::Show(View::Prs), Msg::Search("egui".into())],
    ));
    shots.push((
        "toast".into(),
        vec![
            Msg::Show(View::Builds),
            Msg::Done(Ok("Build queued again".into())),
        ],
    ));
    for (name, msgs) in shots {
        let mut h = harness();
        for msg in msgs {
            h.state_mut().send(msg, None);
        }
        for _ in 0..4 {
            h.run();
        }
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

#[test]
#[ignore = "needs a GPU; run with --ignored"]
fn pairing_snapshot() {
    let dir = std::env::var_os("VETT_SNAPSHOT_DIR").map_or_else(std::env::temp_dir, Into::into);
    std::fs::create_dir_all(&dir).unwrap();
    let store = tempfile::tempdir().unwrap();
    let path = store.path().to_path_buf();
    let mut h = Harness::builder()
        .with_size(egui::vec2(412.0, 892.0))
        .with_pixels_per_point(2.0)
        .wgpu()
        .build_eframe(move |cc| {
            crate::theme::apply(&cc.egui_ctx);
            MobileApp::paired(path.clone(), &cc.egui_ctx)
        });
    for _ in 0..3 {
        h.run();
    }
    let out = dir.join("pairing.png");
    h.render().expect("rendered").save(&out).unwrap();
    eprintln!("wrote {}", out.display());
}

/// A tap on a card's or a row's text opens it: selectable labels would take the touch.
#[test]
fn labels_do_not_take_taps() {
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx);
    assert!(!ctx.global_style().interaction.selectable_labels);
}
