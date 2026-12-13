//! The vett Android client: egui views over [`vett_mobile`]'s models.
//!
//! On Android, `android_main` is the `NativeActivity` entry point. Elsewhere
//! `vett-mobile-preview` runs the same UI in a phone-sized window.

mod demo;
mod ui;

use eframe::egui;

pub use ui::MobileApp;

/// Runs the app until its window closes.
pub fn run(options: eframe::NativeOptions) -> eframe::Result {
    eframe::run_native(
        "vett",
        options,
        Box::new(|cc| {
            ui::apply_touch_style(&cc.egui_ctx);
            Ok(Box::new(MobileApp::demo()))
        }),
    )
}

/// A window the size of a common phone, in points.
pub fn preview_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("vett (mobile preview)")
            .with_inner_size([412.0, 892.0]),
        ..Default::default()
    }
}

#[cfg(target_os = "android")]
#[allow(unsafe_code)] // the symbol android-activity's glue looks up by name
#[unsafe(no_mangle)]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    let options = eframe::NativeOptions {
        android_app: Some(app),
        ..Default::default()
    };
    if let Err(e) = run(options) {
        eprintln!("vett: {e}");
    }
}
