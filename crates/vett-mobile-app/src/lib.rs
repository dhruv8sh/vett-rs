//! The vett Android client: egui views over [`vett_mobile`]'s models.
//!
//! On Android, `android_main` is the `NativeActivity` entry point. Elsewhere
//! `vett-mobile-preview` runs the same UI in a phone-sized window.

#[cfg(target_os = "android")]
mod android_service;
mod backend;
mod demo;
mod icons;
mod notifier;
mod paired;
mod pairing;
mod theme;
mod ui;
mod views;
mod widgets;

#[cfg(test)]
mod snapshots;

use std::path::PathBuf;

use eframe::egui;

pub use ui::MobileApp;

/// Where the app gets its data.
pub enum Source {
    /// Canned data, no daemon.
    Demo,
    /// The daemon on this machine's socket (desktop preview). Never starts one.
    Socket(PathBuf),
    /// A paired computer's daemon over the network, with the pairing kept in
    /// this directory; the pairing screen first if there is none.
    Paired(PathBuf),
}

/// Runs the app until its window closes.
pub fn run(options: eframe::NativeOptions, source: Source) -> eframe::Result {
    run_with(options, source, None)
}

/// Space the system takes on each side of the window, in pixels: status and
/// navigation bars, display cutouts, gesture areas.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Insets {
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
}

impl Insets {
    /// Used when the system reports nothing: the common status bar (24 dp)
    /// and gesture bar (16 dp) heights, in density-independent pixels.
    pub const FALLBACK_DP: Self = Self {
        top: 24.0,
        bottom: 16.0,
        left: 0.0,
        right: 0.0,
    };

    /// From one unit to pixels at `scale` (pixels per unit).
    #[must_use]
    pub fn scaled(self, scale: f32) -> Self {
        Self {
            top: self.top * scale,
            bottom: self.bottom * scale,
            left: self.left * scale,
            right: self.right * scale,
        }
    }

    /// The insets a window of `width` x `height` pixels has when the part
    /// free of system UI is `free` = (left, top, right, bottom); `None` if
    /// that rect is empty or outside the window (not reported).
    #[must_use]
    pub fn from_content_rect(width: i32, height: i32, free: (i32, i32, i32, i32)) -> Option<Self> {
        let (left, top, right, bottom) = free;
        let valid = width > 0
            && height > 0
            && left < right
            && top < bottom
            && left >= 0
            && top >= 0
            && right <= width
            && bottom <= height;
        #[allow(clippy::cast_precision_loss)] // screen sizes are far below 2^24
        valid.then(|| Self {
            top: top as f32,
            bottom: (height - bottom) as f32,
            left: left as f32,
            right: (width - right) as f32,
        })
    }
}

/// Reads the current insets; `None` when the system has not reported them.
type InsetSource = Box<dyn Fn() -> Option<Insets> + Send>;

fn run_with(
    options: eframe::NativeOptions,
    source: Source,
    insets: Option<InsetSource>,
) -> eframe::Result {
    eframe::run_native(
        "vett",
        options,
        Box::new(move |cc| {
            theme::apply(&cc.egui_ctx);
            let app = match source {
                Source::Demo => MobileApp::new(backend::Backend::Demo),
                Source::Socket(socket) => MobileApp::new(backend::Backend::Daemon(Box::new(
                    backend::Daemon::start(vett_client::Client::new(socket), cc.egui_ctx.clone())?,
                ))),
                Source::Paired(dir) => MobileApp::paired(dir, &cc.egui_ctx),
            };
            Ok(Box::new(match insets {
                Some(f) => app.with_insets(f),
                None => app,
            }))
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
// android-activity looks the symbol up and calls it with the Rust ABI.
#[allow(clippy::no_mangle_with_rust_abi)]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    // Edge to edge: the window spans the status and navigation bars; the
    // content rect is the part they leave free.
    // The app's private storage; demo data if Android gives none.
    let source = app
        .internal_data_path()
        .map_or(Source::Demo, Source::Paired);
    android_service::set_app(app.clone());
    let bars = app.clone();
    let insets: InsetSource = Box::new(move || {
        let w = bars.native_window()?;
        let r = bars.content_rect();
        Insets::from_content_rect(w.width(), w.height(), (r.left, r.top, r.right, r.bottom))
    });
    let mut options = eframe::NativeOptions {
        android_app: Some(app),
        ..Default::default()
    };
    // One frame in flight instead of two: a tap shows up a frame sooner.
    options.wgpu_options.surface.desired_maximum_frame_latency = Some(1);
    if let Err(e) = run_with(options, source, Some(insets)) {
        eprintln!("vett: {e}");
    }
    // The activity is gone. Android may keep this process cached and give it the next
    // activity, but winit's event loop cannot start twice in one process: end it, so the
    // next launch starts a fresh one.
    std::process::exit(0);
}

#[cfg(test)]
mod inset_tests {
    use super::Insets;

    #[test]
    fn insets_come_from_the_free_part_of_the_window() {
        // Portrait phone: status bar 126 px, gesture bar 56 px.
        let i = Insets::from_content_rect(1080, 2392, (0, 126, 1080, 2336)).unwrap();
        assert_eq!(
            i,
            Insets {
                top: 126.0,
                bottom: 56.0,
                left: 0.0,
                right: 0.0
            }
        );
        // Landscape with the cutout on the left and navigation on the right.
        let i = Insets::from_content_rect(2392, 1080, (110, 60, 2260, 1080)).unwrap();
        assert_eq!(
            i,
            Insets {
                top: 60.0,
                bottom: 0.0,
                left: 110.0,
                right: 132.0
            }
        );
    }

    #[test]
    fn an_unreported_or_odd_rect_means_unknown() {
        assert_eq!(Insets::from_content_rect(1080, 2392, (0, 0, 0, 0)), None);
        assert_eq!(Insets::from_content_rect(0, 0, (0, 0, 0, 0)), None);
        assert_eq!(
            Insets::from_content_rect(1080, 2392, (0, 0, 1200, 2392)),
            None
        );
    }

    #[test]
    fn the_fallback_scales_with_density() {
        let i = Insets::FALLBACK_DP.scaled(2.0);
        assert_eq!((i.top, i.bottom), (48.0, 32.0));
    }
}
