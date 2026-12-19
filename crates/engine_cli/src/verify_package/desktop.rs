//! Static hygiene and integrity checks for exported desktop and Steam packages
//! (`export-manifest.json` with `target` in `["windows", "macos", "linux"]`).
//!
//! Verifies `desktop.json` and `player/` payload hashes via `engine_desktop::verify_package`,
//! confirms the executable is present and confined, and refuses leaked `.engine/` caches,
//! private invitation/ticket files, or dev-only / Steam-dev markers (`steam_appid.txt`,
//! Studio `app.js`, play-cache leases, `dev` build profiles, `.pdb` symbols).
use super::{Check, SteamVerifyOptions};
use crate::{project::confined_path, store::read_bounded};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
};

const MAX_WALK_ENTRIES: usize = 65_536;
const PLAY_CACHE_OWNER_MARKER: &[u8] = b"engine-native-play-cache-v1";
const ELF_MAGIC: [u8; 4] = *b"\x7fELF";

#[derive(Default)]
struct HygieneScan {
    files_scanned: usize,
    symlinks: Vec<String>,
    engine_dirs: Vec<String>,
    private_tickets: Vec<String>,
    dev_markers: Vec<String>,
    truncated: bool,
}

#[allow(dead_code)]
pub(crate) fn verify(package: &Path, manifest: &Value) -> Vec<Check> {
    verify_with_steam(package, manifest, SteamVerifyOptions::default())
}

pub(crate) fn verify_with_steam(
    package: &Path,
    manifest: &Value,
    steam: SteamVerifyOptions,
) -> Vec<Check> {
    let steam_targeted = steam.is_steam_targeted();
    let canonical_package = match fs::canonicalize(package) {
        Ok(path) => path,
        Err(error) => {
            let msg = format!("failed to canonicalize desktop package root: {error}");
            let mut checks = vec![
                Check::fail("desktop.manifest", msg.clone()),
                Check::fail("desktop.executable", msg.clone()),
                Check::fail("desktop.config", msg.clone()),
                Check::fail("desktop.no_symlinks", msg.clone()),
                Check::fail("desktop.no_engine_dir", msg.clone()),
                Check::fail("desktop.no_private_tickets", msg.clone()),
                Check::fail("desktop.no_dev_markers", msg.clone()),
            ];
            if steam_targeted {
                checks.push(Check::fail("desktop.steam_appid", msg));
            }
            return checks;
        }
    };
    let package = canonical_package.as_path();
    let mut scan = HygieneScan::default();
    let walk_err = scan_tree(package, package, steam_targeted, &mut scan).err();

    let manifest_check = Check::from("desktop.manifest", check_manifest(manifest));
    let executable_check = Check::from("desktop.executable", check_executable(package, manifest));
    let config_check = Check::from("desktop.config", check_desktop_config(package, manifest));

    if let Some(error) = walk_err {
        let mut checks = vec![
            manifest_check,
            executable_check,
            config_check,
            Check::fail("desktop.no_symlinks", error.clone()),
            Check::fail("desktop.no_engine_dir", error.clone()),
            Check::fail("desktop.no_private_tickets", error.clone()),
            Check::fail("desktop.no_dev_markers", error.clone()),
        ];
        if steam_targeted {
            checks.push(Check::fail("desktop.steam_appid", error));
        }
        return checks;
    }

    if scan.truncated {
        let msg = format!("package exceeds maximum inspected entry bound ({MAX_WALK_ENTRIES})");
        let mut checks = vec![
            manifest_check,
            executable_check,
            config_check,
            Check::fail("desktop.no_symlinks", msg.clone()),
            Check::fail("desktop.no_engine_dir", msg.clone()),
            Check::fail("desktop.no_private_tickets", msg.clone()),
            Check::fail("desktop.no_dev_markers", msg.clone()),
        ];
        if steam_targeted {
            checks.push(Check::fail("desktop.steam_appid", msg));
        }
        return checks;
    }

    let symlinks_check = if scan.symlinks.is_empty() {
        Check::pass(
            "desktop.no_symlinks",
            format!("0 symlinks across {} inspected entries", scan.files_scanned),
        )
    } else {
        Check::fail(
            "desktop.no_symlinks",
            format!(
                "symlinks are forbidden in desktop packages: {}",
                scan.symlinks.join(", ")
            ),
        )
    };

    let engine_dir_check = if scan.engine_dirs.is_empty() {
        Check::pass(
            "desktop.no_engine_dir",
            "no .engine/ or .git/ directories present",
        )
    } else {
        Check::fail(
            "desktop.no_engine_dir",
            format!(
                "workspace metadata directory leaked into desktop package: {}",
                scan.engine_dirs.join(", ")
            ),
        )
    };

    let tickets_check = if scan.private_tickets.is_empty() {
        Check::pass(
            "desktop.no_private_tickets",
            "no private invitation, ticket, or credential files present",
        )
    } else {
        // Report only relative paths — never read or echo secret contents.
        Check::fail(
            "desktop.no_private_tickets",
            format!(
                "private invitation/ticket/credential files leaked into desktop package: {}",
                scan.private_tickets.join(", ")
            ),
        )
    };

    let mut dev_issues = scan.dev_markers;
    collect_manifest_dev_markers(manifest, &mut dev_issues);
    let dev_check = if dev_issues.is_empty() {
        Check::pass(
            "desktop.no_dev_markers",
            "no dev-only profiles, play-cache leases, studio files, or steam_appid.txt markers present",
        )
    } else {
        Check::fail(
            "desktop.no_dev_markers",
            format!(
                "dev-only markers present in desktop package: {}",
                dev_issues.join(", ")
            ),
        )
    };

    let mut checks = vec![
        manifest_check,
        executable_check,
        config_check,
        symlinks_check,
        engine_dir_check,
        tickets_check,
        dev_check,
    ];
    if steam_targeted {
        checks.push(Check::from(
            "desktop.steam_appid",
            check_steam_appid(package, manifest, steam.expected_app_id),
        ));
    }
    checks
}

fn check_steam_appid(
    package: &Path,
    manifest: &Value,
    expected_app_id: Option<u32>,
) -> Result<String, String> {
    let filename = engine_platform_host::steam::STEAM_APPID_FILENAME;
    let mut candidates = vec![package.join(filename)];
    if let Some(exe_rel) = manifest["executable"].as_str().filter(|s| !s.is_empty())
        && let Ok(exe_abs) = confined_path(package, exe_rel, false)
        && let Some(exe_dir) = exe_abs.parent()
    {
        let beside = exe_dir.join(filename);
        if beside != candidates[0] {
            candidates.push(beside);
        }
    }
    let found = candidates.into_iter().find(|path| {
        fs::symlink_metadata(path)
            .map(|meta| !meta.file_type().is_symlink() && meta.is_file())
            .unwrap_or(false)
    });
    let Some(path) = found else {
        return Err(format!(
            "missing required {filename} in Steam-targeted desktop package"
        ));
    };
    let bytes =
        read_bounded(&path, 64).map_err(|e| format!("failed to read {filename}: {}", e.message))?;
    let text = std::str::from_utf8(&bytes).map_err(|_| format!("{filename} is not valid UTF-8"))?;
    let app_id = engine_platform_host::steam::parse_steam_appid(text)?;
    if let Some(expected) = expected_app_id
        && app_id != expected
    {
        return Err(format!(
            "{filename} contains AppID {app_id}, expected {expected}"
        ));
    }
    Ok(format!(
        "{} valid (app_id={app_id})",
        relative_portable(package, &path)
    ))
}

fn check_manifest(manifest: &Value) -> Result<String, String> {
    if manifest["package_kind"].as_str() != Some("desktop_player") {
        return Err(format!(
            "package_kind must be desktop_player, got {:?}",
            manifest["package_kind"]
        ));
    }
    if manifest["studio_included"].as_bool() != Some(false) {
        return Err("studio_included must be false in exported desktop packages".into());
    }
    if manifest["development_service_required"].as_bool() != Some(false) {
        return Err(
            "development_service_required must be false in exported desktop packages".into(),
        );
    }
    match manifest["service_routes"].as_array() {
        Some(routes) if routes.is_empty() => {}
        _ => {
            return Err(
                "service_routes must be an empty array in exported desktop packages".into(),
            );
        }
    }
    if manifest
        .get("shell_build")
        .and_then(|v| v.get("executable"))
        .is_some()
    {
        return Err(
            "shell_build.executable leaks a host-local build path and must be omitted".into(),
        );
    }
    let target = manifest["target"].as_str().unwrap_or("unknown");
    let app_id = manifest["app_id"].as_str().unwrap_or("unknown");
    Ok(format!("desktop_player ({target}, app_id={app_id})"))
}

fn check_executable(package: &Path, manifest: &Value) -> Result<String, String> {
    let rel = manifest["executable"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "export-manifest.json is missing a non-empty executable path".to_owned())?;
    let path = confined_path(package, rel, false).map_err(|e| e.message)?;
    let meta =
        fs::symlink_metadata(&path).map_err(|e| format!("executable {rel} is unreadable: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(format!(
            "executable {rel} must be a regular non-symlink file"
        ));
    }
    if meta.len() == 0 {
        return Err(format!("executable {rel} is empty (0 bytes)"));
    }
    if manifest["target"].as_str() == Some("linux") {
        let lower_rel = rel.to_ascii_lowercase();
        if lower_rel.ends_with(".exe") || lower_rel.ends_with(".app") {
            return Err(format!(
                "Linux executable {rel} has a non-Linux executable extension"
            ));
        }
        let mut header = [0u8; 4];
        use std::io::Read;
        let mut file =
            fs::File::open(&path).map_err(|e| format!("failed to read executable {rel}: {e}"))?;
        file.read_exact(&mut header).map_err(|_| {
            format!("Linux executable {rel} is too small to contain an ELF magic header")
        })?;
        if header != ELF_MAGIC {
            return Err(format!(
                "Linux executable {rel} is missing required ELF magic header (\\x7fELF)"
            ));
        }
        return Ok(format!("{rel} (ELF, {} bytes)", meta.len()));
    }
    Ok(format!("{rel} ({} bytes)", meta.len()))
}

fn check_desktop_config(package: &Path, manifest: &Value) -> Result<String, String> {
    let rel = manifest["desktop_config"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "export-manifest.json is missing a non-empty desktop_config path".to_owned()
        })?;
    let config_path = confined_path(package, rel, false).map_err(|e| e.message)?;
    let config_meta = fs::symlink_metadata(&config_path)
        .map_err(|e| format!("desktop_config {rel} is unreadable: {e}"))?;
    if config_meta.file_type().is_symlink() || !config_meta.is_file() {
        return Err(format!(
            "desktop_config {rel} must be a regular non-symlink file"
        ));
    }
    let resources_dir = config_path
        .parent()
        .ok_or_else(|| format!("desktop_config {rel} has no parent directory"))?;
    let player_dir = resources_dir.join("player");
    let player_meta = fs::symlink_metadata(&player_dir)
        .map_err(|e| format!("player directory beside {rel} is missing or unreadable: {e}"))?;
    if player_meta.file_type().is_symlink() || !player_meta.is_dir() {
        return Err(format!(
            "player directory beside {rel} must be an ordinary directory"
        ));
    }
    let canon_config =
        fs::canonicalize(&config_path).map_err(|e| format!("failed to canonicalize {rel}: {e}"))?;
    let canon_player = fs::canonicalize(&player_dir)
        .map_err(|e| format!("failed to canonicalize player/ beside {rel}: {e}"))?;
    let verified = engine_desktop::verify_package(&canon_config, &canon_player)?;
    let nested_manifest = player_dir.join("export-manifest.json");
    if nested_manifest.is_file() {
        let bytes = read_bounded(&nested_manifest, 16 * 1024 * 1024).map_err(|e| e.message)?;
        let nested: Value = serde_json::from_slice(&bytes)
            .map_err(|e| format!("invalid player/export-manifest.json: {e}"))?;
        if nested["studio_included"].as_bool() == Some(true) {
            return Err("player/export-manifest.json must not include studio".into());
        }
        if nested["development_service_required"].as_bool() == Some(true) {
            return Err(
                "player/export-manifest.json must not require a development service".into(),
            );
        }
    }
    Ok(format!(
        "{rel} verified ({} payloads, app_id={})",
        verified.config.payloads.len(),
        verified.config.app_id
    ))
}

fn collect_manifest_dev_markers(manifest: &Value, out: &mut Vec<String>) {
    if manifest
        .get("application_build")
        .and_then(|v| v.get("profile"))
        .and_then(Value::as_str)
        == Some("dev")
    {
        out.push("export-manifest.json:application_build.profile=dev".into());
    }
    if manifest
        .get("shell_build")
        .and_then(|v| v.get("profile"))
        .and_then(Value::as_str)
        == Some("dev")
    {
        out.push("export-manifest.json:shell_build.profile=dev".into());
    }
    if manifest
        .get("shell_build")
        .and_then(|v| v.get("dev_only"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        out.push("export-manifest.json:shell_build.dev_only=true".into());
    }
}

fn scan_tree(
    root: &Path,
    dir: &Path,
    allow_steam_appid: bool,
    scan: &mut HygieneScan,
) -> Result<(), String> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| format!("failed to read {}: {e}", dir.display()))?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("failed to list {}: {e}", dir.display()))?;
    entries.sort();

    for path in entries {
        if scan.files_scanned >= MAX_WALK_ENTRIES {
            scan.truncated = true;
            return Ok(());
        }
        scan.files_scanned += 1;

        let rel = relative_portable(root, &path);
        let meta =
            fs::symlink_metadata(&path).map_err(|e| format!("failed to inspect {rel}: {e}"))?;
        if meta.file_type().is_symlink() {
            scan.symlinks.push(rel);
            continue;
        }

        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();

        if meta.is_dir() {
            if name == ".engine" || name == ".git" {
                scan.engine_dirs.push(rel);
            }
            scan_tree(root, &path, allow_steam_appid, scan)?;
            continue;
        }

        if is_private_ticket_filename(&name) {
            scan.private_tickets.push(rel.clone());
        }
        if is_dev_marker_file(&path, &rel, &name, allow_steam_appid) {
            scan.dev_markers.push(rel);
        }
    }
    Ok(())
}

fn relative_portable(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn is_private_ticket_filename(lower_name: &str) -> bool {
    matches!(
        lower_name,
        "tickets.json" | "invitations.json" | "proxy.json" | "credentials.json" | ".env"
    ) || lower_name.starts_with(".env.")
        || lower_name.starts_with("coop_ticket")
        || lower_name.starts_with("network_tickets")
        || lower_name.ends_with(".ticket")
        || lower_name.ends_with(".tickets")
        || lower_name.ends_with(".key")
        || lower_name.ends_with(".pem")
}

fn is_dev_marker_file(path: &Path, rel: &str, lower_name: &str, allow_steam_appid: bool) -> bool {
    if lower_name == "steam_appid.txt" {
        return !allow_steam_appid;
    }
    if matches!(
        lower_name,
        "native.lock" | ".dev-only" | "dev-only.marker" | "dev_only" | "dev_only.txt"
    ) || lower_name.ends_with(".pdb")
        || lower_name.ends_with(".dwp")
    {
        return true;
    }
    // Studio authoring entrypoint must never appear inside exported `player/`.
    if lower_name == "app.js" && (rel.starts_with("player/") || rel.contains("/player/")) {
        return true;
    }
    // Native play cache lease marker (`engine-native-play-cache-v1`).
    if lower_name == "owner"
        && let Ok(bytes) = read_bounded(path, 256)
        && bytes.starts_with(PLAY_CACHE_OWNER_MARKER)
    {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::digest;
    use crate::verify_package;
    use serde_json::json;

    fn write_clean_windows_package(root: &Path) {
        let resources = root.join("resources");
        let player = resources.join("player");
        fs::create_dir_all(&player).unwrap();

        let exe_bytes = b"MZ-clean-desktop-executable-fixture";
        fs::write(root.join("engine-game.exe"), exe_bytes).unwrap();

        let scene_bytes = b"{\"schema_version\":1,\"entities\":{}}";
        fs::write(player.join("scene.json"), scene_bytes).unwrap();
        let assets_index_bytes = b"{\"assets\":[]}";
        fs::write(player.join("assets.index.json"), assets_index_bytes).unwrap();

        let nested_manifest = serde_json::to_vec_pretty(&json!({
            "format_version": 1,
            "package_kind": "standalone_player",
            "studio_included": false,
            "development_service_required": false,
        }))
        .unwrap();
        fs::write(player.join("export-manifest.json"), &nested_manifest).unwrap();

        let desktop_config = engine_desktop::DesktopConfig {
            format: "engine-desktop".into(),
            version: 1,
            app_id: "com.example.steam-game".into(),
            app_name: "Example Game".into(),
            app_version: "1.0.0".into(),
            backend: engine_desktop::RendererBackend::Native,
            width: 1280,
            height: 720,
            ui_raster: Default::default(),
            restore: Default::default(),
            payloads: vec![
                engine_desktop::DesktopPayload {
                    path: "assets.index.json".into(),
                    sha256: digest(assets_index_bytes),
                    bytes: assets_index_bytes.len() as u64,
                },
                engine_desktop::DesktopPayload {
                    path: "export-manifest.json".into(),
                    sha256: digest(&nested_manifest),
                    bytes: nested_manifest.len() as u64,
                },
                engine_desktop::DesktopPayload {
                    path: "scene.json".into(),
                    sha256: digest(scene_bytes),
                    bytes: scene_bytes.len() as u64,
                },
            ],
        };
        desktop_config.validate().unwrap();
        fs::write(
            resources.join("desktop.json"),
            serde_json::to_vec_pretty(&desktop_config).unwrap(),
        )
        .unwrap();

        let manifest = json!({
            "format_version": 1,
            "engine_version": env!("CARGO_PKG_VERSION"),
            "package_kind": "desktop_player",
            "target": "windows",
            "app_name": "Example Game",
            "app_id": "com.example.steam-game",
            "app_version": "1.0.0",
            "backend": "native",
            "launch_path": "engine-game.exe",
            "executable": "engine-game.exe",
            "desktop_config": "resources/desktop.json",
            "content_manifest": "resources/player/export-manifest.json",
            "application_build": { "profile": "release" },
            "shell_build": { "profile": "release", "sha256": digest(exe_bytes) },
            "development_service_required": false,
            "studio_included": false,
            "service_routes": [],
        });
        fs::write(
            root.join("export-manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
    }

    fn check_passed(report: &Value, id: &str) -> bool {
        report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap_or_else(|| panic!("missing check {id} in {report}"))["passed"]
            .as_bool()
            .unwrap()
    }

    #[test]
    fn clean_desktop_package_passes_all_hygiene_checks() {
        let dir = tempfile::tempdir().unwrap();
        write_clean_windows_package(dir.path());

        let report = verify_package::verify(dir.path(), None).unwrap();
        assert_eq!(report["passed"], true, "{report}");
        for id in [
            "desktop.manifest",
            "desktop.executable",
            "desktop.config",
            "desktop.no_symlinks",
            "desktop.no_engine_dir",
            "desktop.no_private_tickets",
            "desktop.no_dev_markers",
        ] {
            assert!(check_passed(&report, id), "expected {id} to pass: {report}");
        }
    }

    #[test]
    fn leaked_engine_dir_and_play_cache_fail_hygiene_checks() {
        let dir = tempfile::tempdir().unwrap();
        write_clean_windows_package(dir.path());
        fs::create_dir_all(dir.path().join(".engine/play/native")).unwrap();
        fs::write(dir.path().join(".engine/play/native.lock"), b"").unwrap();
        fs::write(
            dir.path().join(".engine/play/native/owner"),
            b"engine-native-play-cache-v1\n",
        )
        .unwrap();

        let report = verify_package::verify(dir.path(), None).unwrap();
        assert_eq!(report["passed"], false);
        assert!(!check_passed(&report, "desktop.no_engine_dir"));
        assert!(!check_passed(&report, "desktop.no_dev_markers"));
    }

    #[test]
    fn leaked_private_ticket_files_fail_without_echoing_secret_values() {
        let dir = tempfile::tempdir().unwrap();
        write_clean_windows_package(dir.path());
        let sentinel = "SUPER_SECRET_TICKET_NEVER_ECHO_0123456789abcdef";
        fs::write(
            dir.path().join("resources/tickets.json"),
            format!("{{\"alice\":\"{sentinel}\"}}"),
        )
        .unwrap();
        fs::write(dir.path().join("coop.ticket"), format!("{sentinel}\n")).unwrap();

        let report = verify_package::verify(dir.path(), None).unwrap();
        assert_eq!(report["passed"], false);
        assert!(!check_passed(&report, "desktop.no_private_tickets"));
        assert!(!report.to_string().contains(sentinel));
    }

    #[test]
    fn dev_markers_steam_appid_studio_app_js_and_dev_profile_fail_hygiene() {
        // 1. Retail Steam packages must never ship steam_appid.txt or .pdb files.
        let dir = tempfile::tempdir().unwrap();
        write_clean_windows_package(dir.path());
        fs::write(dir.path().join("steam_appid.txt"), b"480\n").unwrap();
        fs::write(dir.path().join("engine-game.pdb"), b"debug-symbols").unwrap();
        let report = verify_package::verify(dir.path(), None).unwrap();
        assert_eq!(report["passed"], false);
        assert!(!check_passed(&report, "desktop.no_dev_markers"));

        // 2. Studio app.js inside player/ must fail.
        let dir = tempfile::tempdir().unwrap();
        write_clean_windows_package(dir.path());
        fs::write(dir.path().join("resources/player/app.js"), b"// studio").unwrap();
        let report = verify_package::verify(dir.path(), None).unwrap();
        assert_eq!(report["passed"], false);
        assert!(!check_passed(&report, "desktop.no_dev_markers"));

        // 3. Dev build profile in export-manifest.json must fail.
        let dir = tempfile::tempdir().unwrap();
        write_clean_windows_package(dir.path());
        let manifest_path = dir.path().join("export-manifest.json");
        let mut manifest: Value =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        manifest["application_build"] = json!({ "profile": "dev" });
        fs::write(
            &manifest_path,
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        let report = verify_package::verify(dir.path(), None).unwrap();
        assert_eq!(report["passed"], false);
        assert!(!check_passed(&report, "desktop.no_dev_markers"));
    }

    #[test]
    fn tampered_player_payload_and_empty_executable_fail_integrity_checks() {
        let dir = tempfile::tempdir().unwrap();
        write_clean_windows_package(dir.path());
        fs::write(dir.path().join("engine-game.exe"), b"").unwrap();
        fs::write(dir.path().join("resources/player/scene.json"), b"tampered").unwrap();

        let report = verify_package::verify(dir.path(), None).unwrap();
        assert_eq!(report["passed"], false);
        assert!(!check_passed(&report, "desktop.executable"));
        assert!(!check_passed(&report, "desktop.config"));
    }

    fn write_clean_linux_package(root: &Path, exe_bytes: &[u8]) {
        let player = root.join("player");
        fs::create_dir_all(&player).unwrap();
        fs::write(root.join("engine-game"), exe_bytes).unwrap();

        let scene_bytes = b"{\"schema_version\":1,\"entities\":{}}";
        fs::write(player.join("scene.json"), scene_bytes).unwrap();
        let assets_index_bytes = b"{\"assets\":[]}";
        fs::write(player.join("assets.index.json"), assets_index_bytes).unwrap();

        let nested_manifest = serde_json::to_vec_pretty(&json!({
            "format_version": 1,
            "package_kind": "native_content",
            "studio_included": false,
            "development_service_required": false,
        }))
        .unwrap();
        fs::write(player.join("export-manifest.json"), &nested_manifest).unwrap();

        let desktop_config = engine_desktop::DesktopConfig {
            format: "engine-desktop".into(),
            version: 1,
            app_id: "com.example.linux-game".into(),
            app_name: "Example Linux Game".into(),
            app_version: "1.0.0".into(),
            backend: engine_desktop::RendererBackend::Native,
            width: 1280,
            height: 720,
            ui_raster: Default::default(),
            restore: Default::default(),
            payloads: vec![
                engine_desktop::DesktopPayload {
                    path: "assets.index.json".into(),
                    sha256: digest(assets_index_bytes),
                    bytes: assets_index_bytes.len() as u64,
                },
                engine_desktop::DesktopPayload {
                    path: "export-manifest.json".into(),
                    sha256: digest(&nested_manifest),
                    bytes: nested_manifest.len() as u64,
                },
                engine_desktop::DesktopPayload {
                    path: "scene.json".into(),
                    sha256: digest(scene_bytes),
                    bytes: scene_bytes.len() as u64,
                },
            ],
        };
        desktop_config.validate().unwrap();
        fs::write(
            root.join("desktop.json"),
            serde_json::to_vec_pretty(&desktop_config).unwrap(),
        )
        .unwrap();

        let manifest = json!({
            "format_version": 1,
            "engine_version": env!("CARGO_PKG_VERSION"),
            "package_kind": "desktop_player",
            "target": "linux",
            "app_name": "Example Linux Game",
            "app_id": "com.example.linux-game",
            "app_version": "1.0.0",
            "backend": "native",
            "launch_path": "engine-game",
            "executable": "engine-game",
            "desktop_config": "desktop.json",
            "content_manifest": "player/export-manifest.json",
            "application_build": { "profile": "release" },
            "shell_build": { "profile": "release", "sha256": digest(exe_bytes) },
            "development_service_required": false,
            "studio_included": false,
            "service_routes": [],
        });
        fs::write(
            root.join("export-manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn clean_linux_elf_package_passes_and_non_elf_or_dev_markers_fail() {
        // 1. Clean Linux native package with ELF magic header passes all checks.
        let dir = tempfile::tempdir().unwrap();
        let elf_stub = b"\x7fELF\x02\x01\x01\x00linux-native-executable-fixture";
        write_clean_linux_package(dir.path(), elf_stub);
        let report = verify_package::verify(dir.path(), None).unwrap();
        assert_eq!(report["passed"], true, "{report}");
        assert!(check_passed(&report, "desktop.executable"));
        assert!(check_passed(&report, "desktop.config"));

        // 2. Non-ELF binary (e.g. MZ header or script) fails desktop.executable cleanly.
        let bad_dir = tempfile::tempdir().unwrap();
        write_clean_linux_package(bad_dir.path(), b"MZ-not-a-linux-elf-binary");
        let bad_report = verify_package::verify(bad_dir.path(), None).unwrap();
        assert_eq!(bad_report["passed"], false);
        assert!(!check_passed(&bad_report, "desktop.executable"));

        // 3. Steam dev marker + .dwp debug symbols + leaked ticket fail hygiene without echoing secrets.
        let dirty_dir = tempfile::tempdir().unwrap();
        write_clean_linux_package(dirty_dir.path(), elf_stub);
        let sentinel = "LINUX_SECRET_TICKET_NEVER_ECHO_99887766554433";
        fs::write(dirty_dir.path().join("steam_appid.txt"), b"480\n").unwrap();
        fs::write(dirty_dir.path().join("engine-game.dwp"), b"dwarf").unwrap();
        fs::write(
            dirty_dir.path().join("coop.ticket"),
            format!("{sentinel}\n"),
        )
        .unwrap();
        let dirty_report = verify_package::verify(dirty_dir.path(), None).unwrap();
        assert_eq!(dirty_report["passed"], false);
        assert!(!check_passed(&dirty_report, "desktop.no_dev_markers"));
        assert!(!check_passed(&dirty_report, "desktop.no_private_tickets"));
        assert!(!dirty_report.to_string().contains(sentinel));
    }

    #[test]
    fn steam_targeted_desktop_package_validates_steam_appid_and_rejects_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        write_clean_windows_package(dir.path());

        // 1. --require-steam fails cleanly when steam_appid.txt is absent.
        let missing = verify_package::verify_with_options(
            dir.path(),
            None,
            None,
            verify_package::SteamVerifyOptions {
                require_steam: true,
                expected_app_id: None,
            },
        )
        .unwrap();
        assert_eq!(missing["passed"], false);
        assert!(!check_passed(&missing, "desktop.steam_appid"));
        assert!(check_passed(&missing, "desktop.no_dev_markers"));

        // 2. Write valid steam_appid.txt via engine_platform_host helper -> passes Steam verification!
        engine_platform_host::steam::write_steam_appid_file(dir.path(), 480).unwrap();
        let ok = verify_package::verify_with_options(
            dir.path(),
            None,
            None,
            verify_package::SteamVerifyOptions {
                require_steam: true,
                expected_app_id: Some(480),
            },
        )
        .unwrap();
        assert_eq!(ok["passed"], true, "{ok}");
        assert!(check_passed(&ok, "desktop.steam_appid"));
        assert!(check_passed(&ok, "desktop.no_dev_markers"));

        // 3. Non-Steam verification STILL rejects steam_appid.txt as a dev marker!
        let non_steam = verify_package::verify(dir.path(), None).unwrap();
        assert_eq!(non_steam["passed"], false);
        assert!(!check_passed(&non_steam, "desktop.no_dev_markers"));

        // 4. Mismatched --steam-appid fails desktop.steam_appid.
        let mismatch = verify_package::verify_with_options(
            dir.path(),
            None,
            None,
            verify_package::SteamVerifyOptions {
                require_steam: false,
                expected_app_id: Some(999),
            },
        )
        .unwrap();
        assert_eq!(mismatch["passed"], false);
        assert!(!check_passed(&mismatch, "desktop.steam_appid"));

        // 5. Non-numeric or zero steam_appid.txt fails desktop.steam_appid.
        fs::write(dir.path().join("steam_appid.txt"), b"not-a-number\n").unwrap();
        let invalid = verify_package::verify_with_options(
            dir.path(),
            None,
            None,
            verify_package::SteamVerifyOptions {
                require_steam: true,
                expected_app_id: None,
            },
        )
        .unwrap();
        assert_eq!(invalid["passed"], false);
        assert!(!check_passed(&invalid, "desktop.steam_appid"));

        // 6. --steam-appid 0 is rejected upfront with invalid_steam_appid.
        let zero = verify_package::verify_with_options(
            dir.path(),
            None,
            None,
            verify_package::SteamVerifyOptions {
                require_steam: true,
                expected_app_id: Some(0),
            },
        )
        .unwrap_err();
        assert_eq!(zero.code, "invalid_steam_appid");
    }
}
