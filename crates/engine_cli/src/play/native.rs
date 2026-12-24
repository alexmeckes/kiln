//! Native launch reuses the desktop packager and player. An independent project
//! builds only what the window runs (see `toolchain::native_play`). One owned
//! package is kept per active project; interrupted packaging is retired under
//! the same lease.
use super::PlayOptions;
use crate::{
    CliError,
    export::{self, DesktopBackend, ExportOptions, ExportTarget},
    network_native::{NativeCoopJoinSpec, NativeUdpJoinSpec},
    project::Project,
    store::digest,
    toolchain::{self, BuildProfile, native_play},
};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

const OWNER: &str = "engine-native-play-cache-v1\n";

fn directory(path: &Path) -> Result<(), CliError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(CliError::new(
            "play_cache_path",
            "Play cache paths must be ordinary directories",
            json!({"path":path}),
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(path).map_err(|e| CliError::io(path, e))
        }
        Err(e) => Err(CliError::io(path, e)),
    }
}

/// The per-project play lease and its owned package directory. Closing the
/// lease does not reliably release it: a process spawn on any thread briefly
/// shares every descriptor, close-on-exec ones included, so the lock can
/// outlive the close. Until a child holds the lease, dropping the cache
/// releases it explicitly; after that it stays held until the child exits.
struct Cache {
    path: PathBuf,
    lease: File,
    child_holds_lease: bool,
}
impl Drop for Cache {
    fn drop(&mut self) {
        if !self.child_holds_lease {
            let _ = fs2::FileExt::unlock(&self.lease);
        }
    }
}
impl Cache {
    fn acquire(root: &Path) -> Result<Self, CliError> {
        let engine = root.join(".engine");
        directory(&engine)?;
        let play = engine.join("play");
        directory(&play)?;
        let lock = play.join("native.lock");
        if fs::symlink_metadata(&lock).is_ok_and(|m| !m.is_file() || m.file_type().is_symlink()) {
            return Err(CliError::new(
                "play_cache_path",
                "Play lease must be a regular file",
                json!({"path":lock}),
            ));
        }
        let lease = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock)
            .map_err(|e| CliError::io(&lock, e))?;
        fs2::FileExt::try_lock_exclusive(&lease).map_err(|e| {
            CliError::new(
                "play_in_use",
                "Another native play session is using this project; close it before relaunching",
                json!({"cause":e.to_string()}),
            )
        })?;
        let cache = Self {
            path: play.join("native"),
            lease,
            child_holds_lease: false,
        };
        let path = &cache.path;
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                directory(path)?;
                crate::store::atomic_write_new(&path.join("owner"), OWNER.as_bytes())?;
            }
            _ => {
                directory(path)?;
                let owner = path.join("owner");
                if !fs::symlink_metadata(&owner)
                    .is_ok_and(|m| m.is_file() && !m.file_type().is_symlink())
                    || fs::read(&owner).map_err(|e| CliError::io(&owner, e))? != OWNER.as_bytes()
                {
                    return Err(CliError::new(
                        "play_cache_owner",
                        "Refusing to replace an unrecognized play cache",
                        json!({"path":path}),
                    ));
                }
            }
        }
        cache.clear_package()?;
        Ok(cache)
    }
    fn clear_package(&self) -> Result<(), CliError> {
        for entry in fs::read_dir(&self.path).map_err(|e| CliError::io(&self.path, e))? {
            let entry = entry.map_err(|e| CliError::io(&self.path, e))?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let owned = name == "package"
                || name
                    .strip_prefix(".engine-desktop-")
                    .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok());
            if !owned {
                continue;
            }
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(|e| CliError::io(&path, e))?;
            if !meta.is_dir() || meta.file_type().is_symlink() {
                return Err(CliError::new(
                    "play_cache_path",
                    "Refusing to remove an unexpected play cache entry",
                    json!({"path":path}),
                ));
            }
            fs::remove_dir_all(&path).map_err(|e| {
                CliError::new(
                    "play_cleanup",
                    e.to_string(),
                    json!({"path":path,"hint":"Close an earlier native player and retry."}),
                )
            })?;
        }
        Ok(())
    }
    #[cfg(unix)]
    fn inherit(&self, inherit: bool) -> Result<(), CliError> {
        use rustix::io::{FdFlags, fcntl_getfd, fcntl_setfd};
        let mut flags = fcntl_getfd(&self.lease)
            .map_err(|e| CliError::new("play_lease", e.to_string(), json!({})))?;
        flags.set(FdFlags::CLOEXEC, !inherit);
        fcntl_setfd(&self.lease, flags)
            .map_err(|e| CliError::new("play_lease", e.to_string(), json!({})))
    }
    /// Starts the player. Unix children retain the lease even if their launcher
    /// dies. The lease is independent of source/build locks and lasts only for
    /// this player's lifetime.
    fn spawn(&mut self, command: &mut Command) -> Result<Child, CliError> {
        #[cfg(unix)]
        self.inherit(true)?;
        let started = command.spawn();
        #[cfg(unix)]
        let reset = self.inherit(false);
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut child = started.map_err(|e| {
            CliError::new(
                "play_start",
                e.to_string(),
                json!({"executable":Path::new(command.get_program())}),
            )
        })?;
        #[cfg(unix)]
        if let Err(error) = reset {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        self.child_holds_lease = cfg!(unix);
        Ok(child)
    }
}

fn development_id(root: &Path) -> String {
    format!(
        "dev.engine.play.p{}",
        &digest(root.to_string_lossy().as_bytes())[..24]
    )
}

/// Dev play keeps its own default save identity: checkpoint saves bind to the
/// simulation identity, which includes the profile, so a dev save would be
/// rejected by a release session sharing its directory.
pub(super) fn default_app_id(root: &Path, profile: BuildProfile) -> String {
    match profile {
        BuildProfile::Release => development_id(root),
        BuildProfile::Dev => format!("{}.dev", development_id(root)),
    }
}

/// The player refuses `..` and symbolic links in its save directory, and only
/// after the whole build. Resolve the path against `cwd` here instead, before
/// any build: the nearest existing ancestor is canonicalised, which applies `..`
/// and symlinks as the filesystem does, and the not-yet-created remainder (the
/// player creates it) may not itself contain `.` or `..`.
pub(super) fn resolve_data_dir(path: &Path, cwd: &Path) -> Result<PathBuf, CliError> {
    let invalid = |message: &str| {
        CliError::new(
            "invalid_play_options",
            message.to_owned(),
            json!({"data_dir":path}),
        )
    };
    // Build the target path component-by-component from `path` (before combining
    // with a Windows `\\?\` verbatim `cwd`, where `Path::components` would treat
    // `/` literally). Any `..` must traverse out of an existing directory.
    let mut absolute = if path.is_absolute() {
        PathBuf::new()
    } else {
        cwd.to_path_buf()
    };
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                let canonical = fs::canonicalize(&absolute).map_err(|_| {
                    invalid(
                        "--data-dir must be an existing directory followed by new names, without `..`",
                    )
                })?;
                if !canonical.is_dir() {
                    return Err(invalid(
                        "--data-dir must be an existing directory followed by new names, without `..`",
                    ));
                }
                absolute = canonical;
                absolute.pop();
            }
            std::path::Component::CurDir => {}
            other => absolute.push(other.as_os_str()),
        }
    }
    let mut existing = absolute.as_path();
    let mut missing = Vec::new();
    // A dangling link exists here and is refused by `canonicalize` below.
    while fs::symlink_metadata(existing).is_err() {
        let name = existing.file_name().ok_or_else(|| {
            invalid("--data-dir must be an existing directory followed by new names, without `..`")
        })?;
        missing.push(name);
        existing = existing.parent().ok_or_else(|| {
            invalid("--data-dir must be an existing directory followed by new names, without `..`")
        })?;
    }
    let mut resolved = fs::canonicalize(existing).map_err(|e| CliError::io(existing, e))?;
    if !resolved.is_dir() {
        return Err(invalid("--data-dir must be a directory"));
    }
    // `file_name` is `None` for `..` and `.`, so those already failed above.
    resolved.extend(missing.iter().rev());
    Ok(resolved)
}

pub(super) fn resolve_hot_reload_scene(
    project: &Project,
    scene: &str,
) -> Result<PathBuf, CliError> {
    project.scene_path(scene)
}

pub(super) fn resolve_hot_reload_assets(project: &Project) -> Result<Option<PathBuf>, CliError> {
    let assets_dir = project.root().join("assets");
    match fs::symlink_metadata(&assets_dir) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => Ok(Some(
            crate::project::confined_path(project.root(), "assets", false)?,
        )),
        Ok(_) => Err(CliError::new(
            "invalid_play_options",
            "Hot-reload assets path must be an ordinary non-symlink directory",
            json!({"path": assets_dir}),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if toolchain::has_manifest(project.root()) {
                fs::create_dir(&assets_dir).map_err(|e| CliError::io(&assets_dir, e))?;
                Ok(Some(crate::project::confined_path(
                    project.root(),
                    "assets",
                    false,
                )?))
            } else {
                Ok(None)
            }
        }
        Err(error) => Err(CliError::io(&assets_dir, error)),
    }
}

pub(super) fn append_hot_reload_args(
    command: &mut Command,
    scene: Option<&Path>,
    assets: Option<&Path>,
) {
    if let Some(path) = scene {
        command.arg("--hot-reload").arg(path);
    }
    if let Some(assets_dir) = assets {
        command.arg("--hot-reload-assets").arg(assets_dir);
    }
}

pub(super) fn append_coop_camera_args(command: &mut Command, options: &PlayOptions) {
    if let Some(mode) = options.coop_camera {
        command.arg("--coop-camera").arg(mode.as_str());
    }
    if let Some(distance) = options.coop_camera_distance {
        command
            .arg("--coop-camera-distance")
            .arg(distance.to_string());
    }
    if options.coop_camera_follow_platform_yaw {
        command.arg("--coop-camera-follow-platform-yaw");
    }
}

pub(super) fn append_performance_args(command: &mut Command, options: &PlayOptions) {
    command
        .arg("--present-mode")
        .arg(options.present_mode.unwrap_or_default().as_str());
    if options.fps_overlay {
        command.arg("--fps-overlay");
    }
}

pub(super) fn run(
    root: &Path,
    scene: &str,
    web: &Path,
    options: &PlayOptions,
    coop: Option<&NativeCoopJoinSpec>,
    udp_coop: Option<&NativeUdpJoinSpec>,
) -> Result<Value, CliError> {
    // Other hosts need equivalent child-held package leases and device acceptance
    // before this convenience launcher can safely replace their live packages.
    let target = match std::env::consts::OS {
        "macos" => ExportTarget::Macos,
        _ => {
            return Err(CliError::new(
                "play_target_unavailable",
                "Native play currently requires macOS; use --target web or export a desktop package on this host",
                json!({}),
            ));
        }
    };
    let profile = options.profile.unwrap_or_default();
    let data_dir = options
        .data_dir
        .as_deref()
        .map(|path| {
            std::env::current_dir()
                .map_err(|e| CliError::io(Path::new("."), e))
                .and_then(|cwd| resolve_data_dir(path, &cwd))
        })
        .transpose()?;
    let app_id = options
        .app_id
        .clone()
        .unwrap_or_else(|| default_app_id(root, profile));
    let settings = ExportOptions {
        target,
        backend: Some(DesktopBackend::Native),
        app_id: Some(app_id.clone()),
        app_name: options.app_name.clone(),
        ..Default::default()
    };
    let project = Project::open(root)?;
    let hot_reload_scene = if options.hot_reload && coop.is_none() {
        Some(resolve_hot_reload_scene(&project, scene)?)
    } else {
        None
    };
    let hot_reload_assets = if options.hot_reload {
        resolve_hot_reload_assets(&project)?
    } else {
        None
    };
    // Reject malformed app metadata before any build.
    let config = export::desktop_config(&project, &settings)?;
    let mut cache = Cache::acquire(root)?;
    let output = cache.path.join("package");
    eprintln!(
        "{}",
        json!({"event":"play_preparing","target":"native","project":root,"scene":scene,"build_profile":profile,"app_id":app_id,"preview":"preserved"})
    );
    let (package, worker) =
        if toolchain::has_manifest(root) && !crate::scripted_runtime::is_scripted_project(root) {
            // The window runs the native factory: build its worker and player for
            // this profile and nothing else (no Wasm, no release publication).
            let sdk = toolchain::manifest(root)?.1.engine_path;
            let (build, selection) = native_play::native_play_build(root, profile)?;
            let expected = build.expected();
            let package = export::package_desktop(
                &project,
                &output,
                target,
                config,
                |_, player| {
                    // The build guard keeps the worker artifact in place until it has staged.
                    let _selection = selection;
                    native_play::stage_content(
                        root,
                        &build,
                        scene,
                        player,
                        native_play::ContentPurpose::Play,
                    )
                },
                |project| {
                    toolchain::build_native_player(project.root(), &sdk, profile, Some(&expected))
                },
            )?;
            let worker = json!({"cargo_output":build.cargo_output,"timings_ms":build.timings_ms});
            (package, worker)
        } else {
            let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let package = export::package_desktop(
                &project,
                &output,
                target,
                config,
                |project, player| project.export_web_payload(scene, web, player),
                |project| toolchain::build_native_player(project.root(), &sdk, profile, None),
            )?;
            (package, Value::Null)
        };
    // Compiler accounting for both native builds: `compiled_artifacts` is zero
    // when an unchanged relaunch reused the caches.
    let build = json!({"profile":profile,"worker":worker,"player_cargo_output":package["manifest"]["shell_build"]["cargo_output"]});
    let relative = package["manifest"]["executable"].as_str().ok_or_else(|| {
        CliError::new(
            "play_package",
            "Native exporter returned no executable",
            json!({}),
        )
    })?;
    let executable = crate::project::confined_path(&output, relative, false)?;
    let mut command = Command::new(&executable);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    if let Some(path) = &data_dir {
        command.arg("--data-dir").arg(path);
    }
    if let Some(path) = &options.script {
        command.arg("--script").arg(path);
    }
    if let Some(path) = &options.report {
        command.arg("--report").arg(path);
    }
    if let Some(spec) = coop {
        command.args(spec.player_args());
    }
    if let Some(spec) = udp_coop {
        command.args(spec.player_args());
    }
    append_coop_camera_args(&mut command, options);
    append_hot_reload_args(
        &mut command,
        hot_reload_scene.as_deref(),
        hot_reload_assets.as_deref(),
    );
    append_performance_args(&mut command, options);
    let mut child = cache.spawn(&mut command)?;
    let mut started = json!({"event":"play_started","target":"native","pid":child.id(),"project":root,"scene":scene,"app_id":app_id,"present_mode":options.present_mode.unwrap_or_default().as_str(),"fps_overlay":options.fps_overlay,"build":build,"launch_path":package["launch_path"],"studio_included":false,"hint":"Close the game window to finish. F5 saves; F9 loads paused; Escape pauses/resumes."});
    if let Some(spec) = coop {
        started["coop"] = spec.redacted_summary();
    }
    if let Some(spec) = udp_coop {
        started["udp_coop"] = spec.redacted_summary();
    }
    if let Some(path) = &hot_reload_scene {
        started["hot_reload"] = json!(path);
    }
    if let Some(path) = &hot_reload_assets {
        started["hot_reload_assets"] = json!(path);
    }
    eprintln!("{started}");
    let status = match child.wait() {
        Ok(status) => status,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(CliError::new("play_wait", error.to_string(), json!({})));
        }
    };
    if !status.success() {
        return Err(CliError::new(
            "play_exit",
            "Native player exited unsuccessfully",
            json!({"exit_code":status.code(),"exit_status":status.to_string()}),
        ));
    }
    let mut receipt = json!({"played":true,"target":"native","build_profile":profile,"app_id":app_id,"package":output,"cache":"one_owned_package","selected_preview":"preserved"});
    if let Some(spec) = coop {
        receipt["coop"] = spec.redacted_summary();
    }
    if let Some(spec) = udp_coop {
        receipt["udp_coop"] = spec.redacted_summary();
    }
    if let Some(path) = &hot_reload_scene {
        receipt["hot_reload"] = json!(path);
    }
    if let Some(path) = &hot_reload_assets {
        receipt["hot_reload_assets"] = json!(path);
    }
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cache_lease_preserves_other_sessions_and_cleans_only_owned_outputs() {
        let root = tempfile::tempdir().unwrap();
        let cache = Cache::acquire(root.path()).unwrap();
        fs::create_dir(cache.path.join("package")).unwrap();
        fs::write(cache.path.join("package/payload"), b"old").unwrap();
        fs::write(cache.path.join("keep"), b"unrelated").unwrap();
        assert_eq!(
            Cache::acquire(root.path()).err().unwrap().code,
            "play_in_use"
        );
        drop(cache);
        let cache = Cache::acquire(root.path()).unwrap();
        assert!(!cache.path.join("package").exists());
        assert!(cache.path.join("keep").exists());
        assert_eq!(development_id(root.path()), development_id(root.path()));
        assert_ne!(
            development_id(root.path()),
            development_id(&root.path().join("other"))
        );
    }
    #[test]
    fn dropped_lease_is_released_while_a_concurrent_spawn_shares_its_descriptor() {
        let root = tempfile::tempdir().unwrap();
        let cache = Cache::acquire(root.path()).unwrap();
        // What a spawn on another thread holds from fork until exec.
        let shared = cache.lease.try_clone().unwrap();
        drop(cache);
        Cache::acquire(root.path()).unwrap();
        drop(shared);
    }
    /// Acquires the lease once nothing holds it, waiting at most five seconds. A
    /// process spawned on another test's thread holds a duplicate of every open
    /// descriptor from fork until exec, so after the last real holder is gone the
    /// lock can stay busy for a few milliseconds. Only the test that cannot
    /// release the lease explicitly (the child held it) needs this.
    #[cfg(unix)]
    fn acquire_when_free(root: &Path) -> Cache {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match Cache::acquire(root) {
                Err(error)
                    if error.code == "play_in_use" && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                result => return result.unwrap(),
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn running_child_retains_lease_after_launcher_drops_it() {
        let root = tempfile::tempdir().unwrap();
        let mut cache = Cache::acquire(root.path()).unwrap();
        let mut child = cache
            .spawn(
                Command::new("/bin/cat")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null()),
            )
            .unwrap();
        drop(cache);
        let blocked = Cache::acquire(root.path()).err().map(|e| e.code);
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        assert_eq!(blocked.as_deref(), Some("play_in_use"));
        acquire_when_free(root.path());
    }

    #[test]
    fn unknown_cache_is_never_deleted() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join(".engine/play/native");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("important"), b"keep").unwrap();
        assert_eq!(
            Cache::acquire(root.path()).err().unwrap().code,
            "play_cache_owner"
        );
        assert_eq!(fs::read(cache.join("important")).unwrap(), b"keep");
    }
}
