//! The native half of `dev.vett.mobile.VettService` (packaging/android/java): the Java
//! service starts the [`crate::notifier`] loop on a Rust thread with `nativeStart`, then
//! keeps calling `nativeNext` and turns each message into an Android notification:
//!
//! - `N<US>open<US>title<US>body`: a notification (`open` is `kind:id` or empty),
//! - `S<US>text`: the service notification's new text,
//! - an empty string: nothing within a few seconds, ask again,
//! - `X`: the loop ended (switched off, or no pairing); stop the service.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use jni::EnvUnowned;
use jni::objects::{JClass, JString};
use vett_mobile::inbox::PhoneNotification;

use crate::notifier::{self, Sink};

const US: char = '\u{1f}';

static MESSAGES: Mutex<Option<Receiver<String>>> = Mutex::new(None);

struct Channel(Sender<String>);

impl Sink for Channel {
    fn post(&mut self, n: &PhoneNotification, open: &str) {
        let _ = self
            .0
            .send(format!("N{US}{open}{US}{}{US}{}", n.title, n.body));
    }
    fn status(&mut self, text: &str) {
        let _ = self.0.send(format!("S{US}{text}"));
    }
}

fn start(dir: PathBuf) {
    let (tx, rx) = mpsc::channel();
    *MESSAGES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(rx);
    std::thread::spawn(move || {
        let Some(saved) = crate::paired::load(&dir) else {
            return; // dropping `tx` ends the service
        };
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        let name = saved
            .endpoint
            .addr
            .split(':')
            .next()
            .unwrap_or("your computer")
            .to_string();
        let client = vett_client::Client::remote(saved.endpoint);
        let mut sink = Channel(tx);
        rt.block_on(notifier::run(&dir, client, &name, &mut sink));
    });
}

fn next() -> String {
    let guard = MESSAGES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(rx) = guard.as_ref() else {
        return "X".into();
    };
    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(m) => m,
        Err(RecvTimeoutError::Timeout) => String::new(),
        Err(RecvTimeoutError::Disconnected) => "X".into(),
    }
}

#[allow(unsafe_code)] // the symbol the JVM looks up by name
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vett_mobile_VettService_nativeStart<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    dir: JString<'caller>,
) {
    let outcome = env.with_env(|_env| -> Result<(), jni::errors::Error> {
        start(PathBuf::from(dir.to_string()));
        Ok(())
    });
    outcome.resolve::<jni::errors::ThrowRuntimeExAndDefault>();
}

#[allow(unsafe_code)] // the symbol the JVM looks up by name
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vett_mobile_VettService_nativeNext<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> JString<'caller> {
    let outcome =
        env.with_env(|env| -> Result<_, jni::errors::Error> { JString::from_str(env, next()) });
    outcome.resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// The running activity, for [`move_to_back`]: set by `android_main`.
static APP: std::sync::OnceLock<winit::platform::android::activity::AndroidApp> =
    std::sync::OnceLock::new();

pub fn set_app(app: winit::platform::android::activity::AndroidApp) {
    let _ = APP.set(app);
}

/// Leaves the app like the home button does: the activity goes to the background and the
/// UI keeps running. Ending the UI instead would leave a process the notification service
/// keeps alive but that can never show the UI again (one `android_main` per process).
pub fn move_to_back() {
    let Some(app) = APP.get() else { return };
    #[allow(unsafe_code)] // pointers android-activity hands out for exactly this
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    let activity = app.activity_as_ptr();
    let result = vm.attach_current_thread(|env| -> Result<(), jni::errors::Error> {
        #[allow(unsafe_code)] // the activity outlives this call
        let activity = unsafe { jni::objects::JObject::from_raw(env, activity.cast()) };
        env.call_method(
            &activity,
            jni::jni_str!("moveTaskToBack"),
            jni::jni_sig!("(Z)Z"),
            &[jni::objects::JValue::Bool(true)],
        )?;
        Ok(())
    });
    if let Err(e) = result {
        eprintln!("vett: moving to the background: {e}");
    }
}
