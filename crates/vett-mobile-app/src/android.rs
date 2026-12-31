//! The native half of `packaging/android/java`: what `VettActivity` tells the app, and what
//! the app has it do.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use eframe::egui::{self, OutputCommand};
use jni::EnvUnowned;
use jni::objects::{JClass, JObject, JString, JValue};
use winit::platform::android::activity::AndroidApp;

use crate::Source;
use crate::system::{FromSystem, Insets, System};

/// What Java told the app and the app has not read yet.
#[derive(Default)]
struct Inbox {
    events: Vec<FromSystem>,
    insets: Option<Insets>,
    wake: Option<egui::Context>,
}

static INBOX: Mutex<Option<Inbox>> = Mutex::new(None);

fn inbox<T>(f: impl FnOnce(&mut Inbox) -> T) -> T {
    let mut inbox: MutexGuard<'_, _> = INBOX.lock().unwrap_or_else(PoisonError::into_inner);
    f(inbox.get_or_insert_default())
}

fn tell(event: FromSystem) {
    // Not under the lock: egui takes its own.
    let wake = inbox(|i| {
        i.events.push(event);
        i.wake.clone()
    });
    if let Some(ctx) = wake {
        ctx.request_repaint();
    }
}

/// Runs `f` for a native method; a problem becomes a Java exception, never a crash.
fn native(mut env: EnvUnowned<'_>, f: impl FnOnce()) {
    let done = env.with_env(|_| -> Result<(), jni::errors::Error> {
        f();
        Ok(())
    });
    done.resolve::<jni::errors::ThrowRuntimeExAndDefault>();
}

#[allow(unsafe_code)] // the symbol the JVM looks up by name
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vett_mobile_VettActivity_nativeText<'a>(
    env: EnvUnowned<'a>,
    _class: JClass<'a>,
    back: i32,
    text: JString<'a>,
) {
    native(env, || {
        let back = usize::try_from(back).unwrap_or(0);
        let text = text.to_string();
        tell(FromSystem::Text { back, text });
    });
}

#[allow(unsafe_code)] // the symbol the JVM looks up by name
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vett_mobile_VettActivity_nativeEnter<'a>(
    env: EnvUnowned<'a>,
    _class: JClass<'a>,
) {
    native(env, || tell(FromSystem::Enter));
}

#[allow(unsafe_code)] // the symbol the JVM looks up by name
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vett_mobile_VettActivity_nativeLink<'a>(
    env: EnvUnowned<'a>,
    _class: JClass<'a>,
    text: JString<'a>,
) {
    native(env, || tell(FromSystem::Link(text.to_string())));
}

#[allow(unsafe_code)] // the symbol the JVM looks up by name
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vett_mobile_VettActivity_nativeResumed<'a>(
    env: EnvUnowned<'a>,
    _class: JClass<'a>,
) {
    native(env, || tell(FromSystem::Resumed));
}

#[allow(unsafe_code)] // the symbol the JVM looks up by name
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vett_mobile_VettActivity_nativeInsets<'a>(
    env: EnvUnowned<'a>,
    _class: JClass<'a>,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) {
    #[allow(clippy::cast_precision_loss)] // screen sizes are far below 2^24
    let insets = Insets {
        top: top as f32,
        bottom: bottom as f32,
        left: left as f32,
        right: right as f32,
    };
    native(env, || {
        let wake = inbox(|i| {
            i.insets = Some(insets);
            i.wake.clone()
        });
        if let Some(ctx) = wake {
            ctx.request_repaint();
        }
    });
}

struct Android {
    app: AndroidApp,
}

impl Android {
    /// Calls `f` with the activity.
    fn activity(
        &self,
        what: &str,
        f: impl FnOnce(&mut jni::Env<'_>, &JObject<'_>) -> Result<(), jni::errors::Error>,
    ) {
        #[allow(unsafe_code)] // pointers android-activity hands out for exactly this
        let vm = unsafe { jni::JavaVM::from_raw(self.app.vm_as_ptr().cast()) };
        let activity = self.app.activity_as_ptr();
        let done = vm.attach_current_thread(|env| -> Result<(), jni::errors::Error> {
            #[allow(unsafe_code)] // the activity outlives this call
            let activity = unsafe { JObject::from_raw(env, activity.cast()) };
            f(env, &activity)
        });
        if let Err(e) = done {
            eprintln!("vett: {what}: {e}");
        }
    }

    fn with_text(&self, method: &'static jni::strings::JNIStr, text: &str) {
        self.activity("passing text on", |env, activity| {
            let text = JString::from_str(env, text)?;
            let args = [JValue::Object(&text)];
            env.call_method(
                activity,
                method,
                jni::jni_sig!("(Ljava/lang/String;)V"),
                &args,
            )?;
            Ok(())
        });
    }

    fn plain(&self, method: &'static jni::strings::JNIStr) {
        self.activity("a call", |env, activity| {
            env.call_method(activity, method, jni::jni_sig!("()V"), &[])?;
            Ok(())
        });
    }
}

impl System for Android {
    fn events(&mut self) -> Vec<FromSystem> {
        inbox(|i| std::mem::take(&mut i.events))
    }

    fn insets(&self) -> Option<Insets> {
        inbox(|i| i.insets).or_else(|| {
            // Before the first word from Java.
            let w = self.app.native_window()?;
            let r = self.app.content_rect();
            let free = (r.left, r.top, r.right, r.bottom);
            Insets::from_content_rect(w.width(), w.height(), free)
        })
    }

    fn keyboard(&self, show: bool) {
        self.activity("the keyboard", |env, activity| {
            let args = [JValue::Bool(show)];
            env.call_method(
                activity,
                jni::jni_str!("keyboard"),
                jni::jni_sig!("(Z)V"),
                &args,
            )?;
            Ok(())
        });
    }

    fn output(&self, commands: Vec<OutputCommand>) -> Vec<OutputCommand> {
        for command in commands {
            match command {
                OutputCommand::CopyText(text) => self.with_text(jni::jni_str!("copy"), &text),
                // Only the web: a package's link starts no other app.
                OutputCommand::OpenUrl(open)
                    if open.url.starts_with("https://") || open.url.starts_with("http://") =>
                {
                    self.with_text(jni::jni_str!("open"), &open.url);
                }
                _ => {}
            }
        }
        Vec::new()
    }

    fn paste(&self) -> bool {
        self.plain(jni::jni_str!("paste"));
        true
    }

    fn leave(&self, _: &egui::Context) {
        self.plain(jni::jni_str!("leave"));
    }
}

/// Has what Java says wake the window.
pub fn wake(ctx: &egui::Context) {
    inbox(|i| i.wake = Some(ctx.clone()));
}

#[allow(unsafe_code)] // the symbol android-activity's glue looks up by name
#[unsafe(no_mangle)]
// android-activity calls it with the Rust ABI.
#[allow(clippy::no_mangle_with_rust_abi)]
fn android_main(app: AndroidApp) {
    // Android always gives an app its own storage.
    let dir = app
        .internal_data_path()
        .unwrap_or_else(|| PathBuf::from("/data/local/tmp"));
    let system = Box::new(Android { app: app.clone() });
    let mut options = eframe::NativeOptions {
        android_app: Some(app),
        ..Default::default()
    };
    // One frame in flight instead of two: a tap shows up a frame sooner.
    options.wgpu_options.surface.desired_maximum_frame_latency = Some(1);
    if let Err(e) = crate::run_with(options, Source::Paired(dir), system) {
        eprintln!("vett: {e}");
    }
    // The activity is gone. Android may keep this process and give it the next activity, but
    // winit's event loop cannot start twice in one: end it, so the next launch is a fresh one.
    std::process::exit(0);
}
