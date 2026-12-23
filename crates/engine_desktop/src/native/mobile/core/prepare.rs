//! Off-thread package verification, save restoration, and Android APK unpacking (`engine_host_prepare`).
use super::*;
#[cfg(target_os = "android")]
use std::ffi::c_void;

/// The release validation policy: `ValidationPolicy::for_build()` (`Full` in debug and dev
/// builds, `Periodic { every: 300 }` in release). Proof-only override: with development
/// diagnostics on, `ENGINE_VALIDATION_POLICY=full|periodic:N` wins; without them it is
/// ignored. No ABI or `EhConfig` field.
fn validation_policy(dev: bool) -> Result<ValidationPolicy> {
    match std::env::var("ENGINE_VALIDATION_POLICY") {
        Ok(text) if dev => ValidationPolicy::parse(&text),
        _ => Ok(ValidationPolicy::for_build()),
    }
}

/// Same gate as `validation_policy`: with development diagnostics on,
/// `ENGINE_PLATFORM_ENTROPY` (32 hex digits) fixes the platform driver's entropy.
fn platform_entropy(dev: bool) -> Result<Option<[u8; 16]>> {
    entropy_override(
        dev,
        std::env::var("ENGINE_PLATFORM_ENTROPY").ok().as_deref(),
    )
}

/// A7: everything `engine_host_prepare` does after the configuration is validated. Runs on any
/// thread and fires no callback.
pub(crate) fn prepare(config: Config) -> Result<Prepared> {
    fs::create_dir_all(&config.data_dir).map_err(|e| e.to_string())?;
    let root = fs::canonicalize(&config.data_dir).map_err(|e| e.to_string())?;
    crash::install(&root, config.build, &config.app_version);
    let dev = config.flags & EH_FLAG_DEV_DIAGNOSTICS != 0;
    let result = prepare_in(config, &root);
    if let Err(error) = &result {
        // D1: a release build reports through `error` and the log, never a file.
        if dev {
            diagnostics::write_error_report(&root, error);
        }
        eprintln!("engine-mobile: {error}");
    }
    result
}

fn prepare_in(mut config: Config, root: &Path) -> Result<Prepared> {
    config.data_dir = root.to_path_buf();
    let package = match std::mem::replace(&mut config.content, ContentSource::AndroidAssets(0)) {
        ContentSource::Package(package) => *package,
        ContentSource::Dir(dir) => {
            crate::verify_native_package(&dir.join("desktop.json"), &dir.join("player"))?
        }
        ContentSource::AndroidAssets(assets) => android_package(root, assets)?,
    };
    let mut lab = Lab::open(config.lab_request.take(), config.lab_dir.take(), &package);
    if let Some(done) = lab.run_headless(&package) {
        return done.map(|()| Prepared::LabComplete);
    }
    let runtime = PlayerRuntime::from_package(&package)?;
    if !matches!(runtime, PlayerRuntime::Scene(_)) {
        return Err("Initial mobile player supports single scenes, not world sessions".into());
    }
    admission::verify_content(&package, &runtime)?;
    let mut saves = Saves::open(root, &package)?;
    let Restored {
        mut runtime,
        loaded,
        restored_checkpoint_hash,
        recovery,
    } = saves.restore(runtime)?;
    // After the restore, on the runtime this host keeps; every candidate inherits it.
    runtime.set_validation_policy(validation_policy(
        config.flags & EH_FLAG_DEV_DIAGNOSTICS != 0,
    )?)?;
    validate(&runtime)?;
    let info = HostInfo {
        platform: config.platform,
        device_class: config.device_class,
        build: config.build,
        app_version: config.app_version.clone(),
        os_version: config.os_version.clone(),
        locale: config.locale.clone(),
        modules_json: config.modules_json.clone(),
        // PS-6a: an allowed payload, hash-checked with the rest of the package.
        platform_json: if package
            .config
            .payloads
            .iter()
            .any(|p| p.path == "platform.json")
        {
            Some(package.read_payload("platform.json")?.to_vec())
        } else {
            None
        },
        previous_exit: saves.previous_exit().map(str::to_owned),
        entropy: platform_entropy(config.flags & EH_FLAG_DEV_DIAGNOSTICS != 0)?,
    };
    let services = Services::new(root, &info)?;
    let initial_checkpoint = runtime.engine().checkpoint()?;
    let diag = Diagnostics::new(
        lab,
        root.to_path_buf(),
        config.runtime,
        config.flags & EH_FLAG_DEV_DIAGNOSTICS != 0,
        loaded,
        restored_checkpoint_hash,
        initial_checkpoint,
    );
    Ok(Prepared::Ready(Box::new(Ready {
        config,
        package,
        runtime,
        saves,
        services,
        diag,
        logs: Vec::new(),
        recovery,
    })))
}

/// Unpack the APK's `desktop.json` and `player/` payloads into a private, hash-keyed cache under
/// `root` and verify them. Counterpart of `mobile/android.rs::unpack`, which reads the same assets
/// through `AndroidApp`; this one takes the reader as a closure (`read(path, limit)`).
#[cfg(any(target_os = "android", test))]
pub(super) fn unpack_content(
    root: &Path,
    read: &mut dyn FnMut(&str, usize) -> Result<Vec<u8>>,
) -> Result<VerifiedPackage> {
    let config_bytes = read("desktop.json", 8 * 1024 * 1024)?;
    let config: crate::DesktopConfig =
        serde_json::from_slice(&config_bytes).map_err(|e| e.to_string())?;
    config.validate()?;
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
        fs::rename(staging.keep(), &directory).map_err(|e| e.to_string())?;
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

#[cfg(target_os = "android")]
fn android_package(root: &Path, assets: usize) -> Result<VerifiedPackage> {
    use std::ffi::{CString, c_char, c_int};
    #[link(name = "android")]
    unsafe extern "C" {
        fn AAssetManager_open(
            manager: *mut c_void,
            name: *const c_char,
            mode: c_int,
        ) -> *mut c_void;
        fn AAsset_getLength64(asset: *mut c_void) -> i64;
        fn AAsset_read(asset: *mut c_void, buffer: *mut c_void, count: usize) -> c_int;
        fn AAsset_close(asset: *mut c_void);
    }
    const AASSET_MODE_BUFFER: c_int = 3;
    unpack_content(root, &mut |path, limit| {
        let name = CString::new(path).map_err(|e| e.to_string())?;
        // SAFETY: `assets` is the shell's live `AAssetManager*` (A7, J5).
        let asset =
            unsafe { AAssetManager_open(assets as *mut c_void, name.as_ptr(), AASSET_MODE_BUFFER) };
        if asset.is_null() {
            return Err(format!("Missing APK asset {path}"));
        }
        // SAFETY: `asset` is open until `AAsset_close`.
        let length = unsafe { AAsset_getLength64(asset) };
        let result = if length < 0 || length as usize > limit {
            Err(format!("APK asset exceeds bound: {path}"))
        } else {
            let mut bytes = vec![0u8; length as usize];
            let mut filled = 0;
            let mut failed = false;
            while filled < bytes.len() {
                // SAFETY: the slice has `len - filled` writable bytes.
                let read = unsafe {
                    AAsset_read(
                        asset,
                        bytes[filled..].as_mut_ptr().cast(),
                        bytes.len() - filled,
                    )
                };
                if read <= 0 {
                    failed = true;
                    break;
                }
                filled += read as usize;
            }
            if failed {
                Err(format!("Cannot read APK asset {path}"))
            } else {
                Ok(bytes)
            }
        };
        // SAFETY: closes the asset opened above.
        unsafe { AAsset_close(asset) };
        result
    })
}
#[cfg(not(target_os = "android"))]
fn android_package(_: &Path, _: usize) -> Result<VerifiedPackage> {
    Err("Android assets are available only on Android".into())
}
