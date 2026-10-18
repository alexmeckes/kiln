//! Bundled Android application. Independent exports link their own game factory.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: engine_desktop::native::mobile::AndroidApp) {
    engine_desktop::native::mobile::android_entry(app, None);
}
