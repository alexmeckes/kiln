//! APK assets and Android activity integration.
use crate::{DesktopConfig, Result, VerifiedPackage};
use std::{
    ffi::CString,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicI32, AtomicU32, Ordering},
};
use winit::platform::android::{EventLoopBuilderExtAndroid, activity::AndroidApp};
use winit::{dpi::PhysicalSize, event_loop::EventLoop, window::Window};
/// System-bar and cutout insets in physical pixels, reported by
/// `engine.host.EngineApplication` on every change. Generation zero means none has
/// arrived, so `content_rect` keeps the activity's own rectangle.
static INSETS: [AtomicI32; 4] = [
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
];
static INSETS_GENERATION: AtomicU32 = AtomicU32::new(0);

/// JNI entry of `EngineApplication.nativeInsets(left, top, right, bottom)`. Plain
/// integers only: no JNI type reaches the shared mobile loop.
#[unsafe(no_mangle)]
#[allow(non_snake_case)]
pub extern "system" fn Java_engine_host_EngineApplication_nativeInsets(
    _env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
    left: jni::sys::jint,
    top: jni::sys::jint,
    right: jni::sys::jint,
    bottom: jni::sys::jint,
) {
    for (slot, value) in INSETS.iter().zip([left, top, right, bottom]) {
        slot.store(value, Ordering::Relaxed);
    }
    INSETS_GENERATION.fetch_add(1, Ordering::Release);
}

pub(super) struct Platform {
    pub app: AndroidApp,
}
impl Platform {
    pub const RUNTIME: &'static str = "android-native";
    pub const RETAIN_WINDOW: bool = false;
    pub fn root(&self) -> Result<PathBuf> {
        self.app
            .internal_data_path()
            .ok_or("Android private storage unavailable".into())
    }
    pub fn package(&self, root: &Path) -> Result<VerifiedPackage> {
        unpack(&self.app, root)
    }
    pub fn event_loop(&self) -> Result<EventLoop<()>> {
        EventLoop::builder()
            .with_android_app(self.app.clone())
            .build()
            .map_err(|e| e.to_string())
    }
    /// Back that nothing consumed: `Activity.moveTaskToBack(true)`, which sends the app home
    /// without finishing it. False on any JNI error; the app then stays where it is.
    pub fn move_task_to_back(&self) -> bool {
        use jni::{
            jni_sig, jni_str,
            objects::{JObject, JValue},
        };
        let app = &self.app;
        // SAFETY: android-activity keeps the JavaVM and a global reference to the activity valid
        // for as long as `app` lives.
        let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
        let moved = vm.attach_current_thread(|env| -> jni::errors::Result<bool> {
            // The activity reference belongs to android-activity: never delete it.
            let activity = std::mem::ManuallyDrop::new(unsafe {
                JObject::from_raw(env, app.activity_as_ptr().cast())
            });
            let result = env.call_method(
                &*activity,
                jni_str!("moveTaskToBack"),
                jni_sig!("(Z)Z"),
                &[JValue::Bool(true)],
            );
            if result.is_err() {
                env.exception_clear();
            }
            result?.z()
        });
        match moved {
            Ok(moved) => moved,
            Err(e) => {
                eprintln!("engine-mobile: back: {e}");
                false
            }
        }
    }
    pub fn pixels(window: &Window) -> PhysicalSize<u32> {
        window.inner_size()
    }
    pub fn content_rect(&self, window: &Window) -> [i32; 4] {
        if INSETS_GENERATION.load(Ordering::Acquire) == 0 {
            let r = self.app.content_rect();
            return [r.left, r.top, r.right, r.bottom];
        }
        // Edge-to-edge is enforced: the window spans the screen and the host's
        // insets say which part is covered by bars and the cutout.
        let size = window.inner_size();
        let insets = INSETS.each_ref().map(|slot| slot.load(Ordering::Relaxed));
        super::super::mobile_viewport::rect_minus_insets(
            size.width as i32,
            size.height as i32,
            insets,
        )
    }
}
fn unpack(app: &AndroidApp, root: &Path) -> Result<VerifiedPackage> {
    let read = |path: &str, limit: usize| -> Result<Vec<u8>> {
        let name = CString::new(path).map_err(|e| e.to_string())?;
        let mut asset = app
            .asset_manager()
            .open(&name)
            .ok_or_else(|| format!("Missing APK asset {path}"))?;
        if asset.length() > limit {
            return Err(format!("APK asset exceeds bound: {path}"));
        }
        Ok(asset.buffer().map_err(|e| e.to_string())?.to_vec())
    };
    let config_bytes = read("desktop.json", 8 * 1024 * 1024)?;
    let config: DesktopConfig = serde_json::from_slice(&config_bytes).map_err(|e| e.to_string())?;
    config.validate()?;
    // Private content cache is separated from saves and keyed to complete content.
    let directory = root.join(format!("content-{}", crate::digest(&config_bytes)));
    crate::package::reject_symlinks(root)?;
    if !directory.exists() {
        let staging = tempfile::Builder::new()
            .prefix(".engine-mobile-stage-")
            .tempdir_in(root)
            .map_err(|e| e.to_string())?;
        let player = staging.path().join("player");
        fs::create_dir(&player).map_err(|e| e.to_string())?;
        for payload in &config.payloads {
            let bytes = read(&format!("player/{}", payload.path), 128 * 1024 * 1024)?;
            if bytes.len() as u64 != payload.bytes || crate::digest(&bytes) != payload.sha256 {
                return Err(format!("APK content hash mismatch: {}", payload.path));
            }
            let path = player.join(&payload.path);
            fs::create_dir_all(path.parent().ok_or("Missing payload parent")?)
                .map_err(|e| e.to_string())?;
            fs::write(path, bytes).map_err(|e| e.to_string())?;
        }
        fs::write(staging.path().join("desktop.json"), config_bytes).map_err(|e| e.to_string())?;
        crate::verify_native_package(&staging.path().join("desktop.json"), &player)?;
        fs::rename(staging.path(), &directory).map_err(|e| e.to_string())?;
    }
    let package =
        crate::verify_native_package(&directory.join("desktop.json"), &directory.join("player"))?;
    // Only this host's private immutable cache is retired. Saves are independent.
    for entry in fs::read_dir(root).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let old_content = name
            .strip_prefix("content-")
            .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
        if entry.path() != directory && (old_content || name.starts_with(".engine-mobile-stage-")) {
            if !entry.file_type().map_err(|e| e.to_string())?.is_dir() {
                return Err("Unexpected mobile content cache entry".into());
            }
            fs::remove_dir_all(entry.path()).map_err(|e| e.to_string())?;
        }
    }
    Ok(package)
}
