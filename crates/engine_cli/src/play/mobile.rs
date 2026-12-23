//! One-command mobile play (`kiln play --target ios` and `--target android`),
//! simulator/emulator orchestration, packaging, install, launch, and `--list-devices`.
pub(super) use super::mobile_devices::{
    AndroidAdbDevice, AndroidTargetChoice, AndroidToolPaths, IosSimulatorDevice, MobilePlatform,
    android_device_hints, derive_mobile_app_id, derive_mobile_app_name, discover_android_tools,
    parse_adb_devices_output, parse_avd_list_output, parse_simctl_devices_json,
    select_android_target, select_ios_simulator,
};
use super::{PlayOptions, PlayTarget};
use crate::{
    CliError,
    export::{DesktopBackend, ExportOptions, ExportTarget, IosPlatform, PackageKind},
    project::Project,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(super) const DEFAULT_TIMEOUT_SECS: u64 = 30;
const MAX_COMMAND_CAPTURE_BYTES: usize = 64 * 1024 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug)]
pub(super) struct CommandOutput {
    pub status_code: Option<i32>,
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl CommandOutput {
    pub(super) fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub(super) fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

fn read_bounded_stream<R: Read>(mut reader: R, limit: usize) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    while let Ok(read) = reader.read(&mut chunk) {
        if read == 0 {
            break;
        }
        let remaining = limit.saturating_sub(buf.len());
        if remaining > 0 {
            buf.extend_from_slice(&chunk[..read.min(remaining)]);
        }
    }
    buf
}

pub(super) fn run_command_with_timeout(
    command: &mut Command,
    timeout: Duration,
    context: &str,
) -> Result<CommandOutput, CliError> {
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            CliError::new(
                "mobile_tool_exec",
                format!("Failed to start {context} (`{program}`): {error}"),
                json!({"program": program, "context": context}),
            )
        })?;
    let stdout_handle = child
        .stdout
        .take()
        .map(|out| thread::spawn(move || read_bounded_stream(out, MAX_COMMAND_CAPTURE_BYTES)));
    let stderr_handle = child
        .stderr
        .take()
        .map(|err| thread::spawn(move || read_bounded_stream(err, MAX_COMMAND_CAPTURE_BYTES)));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(CliError::new(
                    "mobile_tool_exec",
                    format!("Failed waiting for {context}: {error}"),
                    json!({"program": program, "context": context}),
                ));
            }
        }
    };
    let stdout = stdout_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    let Some(status) = status else {
        return Err(CliError::new(
            "mobile_command_timeout",
            format!("{context} timed out after {}s", timeout.as_secs()),
            json!({
                "program": program,
                "context": context,
                "timeout_secs": timeout.as_secs(),
                "stderr": String::from_utf8_lossy(&stderr).trim()
            }),
        ));
    };
    Ok(CommandOutput {
        status_code: status.code(),
        success: status.success(),
        stdout,
        stderr,
    })
}

fn ensure_ordinary_dir(path: &Path) -> Result<(), CliError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(CliError::new(
            "play_cache_path",
            "Mobile play staging path must be an ordinary directory",
            json!({"path": path}),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(path).map_err(|e| CliError::io(path, e))
        }
        Err(error) => Err(CliError::io(path, error)),
    }
}

pub(super) struct MobileStagingLease {
    pub export_dir: PathBuf,
    lease: File,
}

impl Drop for MobileStagingLease {
    fn drop(&mut self) {
        let _ = fs2::FileExt::unlock(&self.lease);
    }
}

pub(super) fn prepare_mobile_staging(
    root: &Path,
    platform: MobilePlatform,
    smoke: bool,
) -> Result<MobileStagingLease, CliError> {
    let engine_dir = root.join(".engine");
    ensure_ordinary_dir(&engine_dir)?;
    let play_dir = engine_dir.join("play");
    ensure_ordinary_dir(&play_dir)?;
    let lock_path = play_dir.join(format!("{}.lock", platform.as_str()));
    if fs::symlink_metadata(&lock_path).is_ok_and(|m| !m.is_file() || m.file_type().is_symlink()) {
        return Err(CliError::new(
            "play_cache_path",
            "Mobile play lock must be a regular file",
            json!({"path": lock_path}),
        ));
    }
    let lease = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|e| CliError::io(&lock_path, e))?;
    fs2::FileExt::try_lock_exclusive(&lease).map_err(|e| {
        CliError::new(
            "play_in_use",
            format!(
                "Another {} play session is already running for this project",
                platform.as_str()
            ),
            json!({"cause": e.to_string()}),
        )
    })?;
    let export_dir = play_dir.join(platform.staging_dir_name(smoke));
    match fs::symlink_metadata(&export_dir) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
            fs::remove_dir_all(&export_dir).map_err(|e| CliError::io(&export_dir, e))?;
        }
        Ok(_) => {
            return Err(CliError::new(
                "play_cache_path",
                "Refusing to replace non-directory mobile play staging entry",
                json!({"path": export_dir}),
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(CliError::io(&export_dir, error)),
    }
    Ok(MobileStagingLease { export_dir, lease })
}

pub(super) fn export_mobile_package(
    root: &Path,
    scene: &str,
    web: &Path,
    platform: MobilePlatform,
    app_id: &str,
    app_name: &str,
    export_dir: &Path,
) -> Result<Value, CliError> {
    let project = Project::open(root)?;
    let options = ExportOptions {
        target: match platform {
            MobilePlatform::Ios => ExportTarget::Ios,
            MobilePlatform::Android => ExportTarget::Android,
        },
        ios_platform: (platform == MobilePlatform::Ios).then_some(IosPlatform::Simulator),
        backend: Some(DesktopBackend::Native),
        package: PackageKind::Dev,
        app_id: Some(app_id.to_owned()),
        app_name: Some(app_name.to_owned()),
        ..Default::default()
    };
    project.export_with_options(scene, web, export_dir, options)
}

pub(super) fn ios_list_simulators(timeout: Duration) -> Result<Vec<IosSimulatorDevice>, CliError> {
    if !cfg!(target_os = "macos") {
        return Err(CliError::new(
            "mobile_host_unsupported",
            "iOS Simulator discovery requires macOS with Xcode installed",
            json!({"host_os": std::env::consts::OS}),
        ));
    }
    let mut command = Command::new("xcrun");
    command.args(["simctl", "list", "devices", "available", "-j"]);
    let output = run_command_with_timeout(&mut command, timeout, "xcrun simctl list")?;
    if !output.success {
        return Err(CliError::new(
            "mobile_simctl_failed",
            format!(
                "`xcrun simctl list devices available -j` failed: {}",
                output.stderr_text().trim()
            ),
            json!({"exit_code": output.status_code}),
        ));
    }
    parse_simctl_devices_json(&output.stdout_text())
}

pub(super) fn ios_ensure_booted(
    device: &IosSimulatorDevice,
    timeout: Duration,
) -> Result<bool, CliError> {
    if device.is_booted {
        return Ok(false);
    }
    let mut boot = Command::new("xcrun");
    boot.args(["simctl", "boot", &device.udid]);
    let boot_out = run_command_with_timeout(&mut boot, timeout, "xcrun simctl boot")?;
    let stderr = boot_out.stderr_text();
    if !boot_out.success && !stderr.contains("Unable to boot device in current state: Booted") {
        return Err(CliError::new(
            "mobile_simulator_boot_failed",
            format!(
                "Failed to boot iOS Simulator `{}` ({}): {}",
                device.name,
                device.udid,
                stderr.trim()
            ),
            json!({"udid": device.udid, "exit_code": boot_out.status_code}),
        ));
    }
    let mut status = Command::new("xcrun");
    status.args(["simctl", "bootstatus", &device.udid, "-b"]);
    let status_out = run_command_with_timeout(&mut status, timeout, "xcrun simctl bootstatus")?;
    if !status_out.success {
        return Err(CliError::new(
            "mobile_simulator_boot_failed",
            format!(
                "iOS Simulator `{}` did not finish booting: {}",
                device.name,
                status_out.stderr_text().trim()
            ),
            json!({"udid": device.udid, "exit_code": status_out.status_code}),
        ));
    }
    Ok(true)
}

pub(super) fn ios_terminate_app(udid: &str, app_id: &str, timeout: Duration) {
    let mut command = Command::new("xcrun");
    command.args(["simctl", "terminate", udid, app_id]);
    let _ = run_command_with_timeout(&mut command, timeout, "xcrun simctl terminate");
}

pub(super) fn ios_install_app(
    udid: &str,
    app_path: &Path,
    timeout: Duration,
) -> Result<(), CliError> {
    let mut command = Command::new("xcrun");
    command.args(["simctl", "install", udid]).arg(app_path);
    let output = run_command_with_timeout(&mut command, timeout, "xcrun simctl install")?;
    if !output.success {
        return Err(CliError::new(
            "mobile_install_failed",
            format!(
                "Failed to install `{}` on iOS Simulator `{udid}`: {}",
                app_path.display(),
                output.stderr_text().trim()
            ),
            json!({"udid": udid, "app_path": app_path, "exit_code": output.status_code}),
        ));
    }
    Ok(())
}

pub(super) fn ios_launch_app(
    udid: &str,
    app_id: &str,
    timeout: Duration,
) -> Result<Option<u32>, CliError> {
    let mut command = Command::new("xcrun");
    command.args(["simctl", "launch", udid, app_id]);
    let output = run_command_with_timeout(&mut command, timeout, "xcrun simctl launch")?;
    if !output.success {
        return Err(CliError::new(
            "mobile_launch_failed",
            format!(
                "Failed to launch `{app_id}` on iOS Simulator `{udid}`: {}",
                output.stderr_text().trim()
            ),
            json!({"udid": udid, "app_id": app_id, "exit_code": output.status_code}),
        ));
    }
    Ok(super::mobile_test::parse_simctl_launch_pid(
        &output.stdout_text(),
        app_id,
    ))
}

pub(super) fn ios_open_simulator_ui(udid: &str) {
    let result = Command::new("open")
        .args(["-a", "Simulator", "--args", "-CurrentDeviceUDID", udid])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if let Err(error) = result {
        eprintln!(
            "{}",
            json!({"event": "simulator_open_failed", "udid": udid, "message": error.to_string()})
        );
    }
}

pub(super) fn ios_app_data_container(
    udid: &str,
    app_id: &str,
    timeout: Duration,
) -> Result<Option<PathBuf>, CliError> {
    let mut command = Command::new("xcrun");
    command.args(["simctl", "get_app_container", udid, app_id, "data"]);
    let output = run_command_with_timeout(&mut command, timeout, "xcrun simctl get_app_container")?;
    if !output.success {
        return Ok(None);
    }
    let path = output.stdout_text().trim().to_owned();
    if path.is_empty() {
        Ok(None)
    } else {
        Ok(Some(PathBuf::from(path)))
    }
}

pub(super) fn ios_capture_screenshot(
    udid: &str,
    dest: &Path,
    timeout: Duration,
) -> Result<super::mobile_test::PngInfo, CliError> {
    if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| CliError::io(parent, e))?;
    }
    let mut command = Command::new("xcrun");
    command.args(["simctl", "io", udid, "screenshot"]).arg(dest);
    let output = run_command_with_timeout(&mut command, timeout, "xcrun simctl io screenshot")?;
    if !output.success {
        return Err(CliError::new(
            "mobile_screenshot_failed",
            format!(
                "Failed to capture iOS Simulator screenshot: {}",
                output.stderr_text().trim()
            ),
            json!({"udid": udid, "path": dest, "exit_code": output.status_code}),
        ));
    }
    super::mobile_test::validate_png_file(dest)
}

pub(super) fn android_list_devices(
    adb: &Path,
    timeout: Duration,
) -> Result<Vec<AndroidAdbDevice>, CliError> {
    let mut command = Command::new(adb);
    command.args(["devices", "-l"]);
    let output = run_command_with_timeout(&mut command, timeout, "adb devices -l")?;
    if !output.success {
        return Err(CliError::new(
            "mobile_adb_failed",
            format!("`adb devices -l` failed: {}", output.stderr_text().trim()),
            json!({"adb": adb, "exit_code": output.status_code}),
        ));
    }
    Ok(parse_adb_devices_output(&output.stdout_text()))
}

pub(super) fn android_list_avds(
    emulator: &Path,
    timeout: Duration,
) -> Result<Vec<String>, CliError> {
    let mut command = Command::new(emulator);
    command.arg("-list-avds");
    let output = run_command_with_timeout(&mut command, timeout, "emulator -list-avds")?;
    if !output.success {
        return Err(CliError::new(
            "mobile_emulator_failed",
            format!(
                "`emulator -list-avds` failed: {}",
                output.stderr_text().trim()
            ),
            json!({"emulator": emulator, "exit_code": output.status_code}),
        ));
    }
    Ok(parse_avd_list_output(&output.stdout_text()))
}

pub(super) fn android_require_adb(tools: &AndroidToolPaths) -> Result<PathBuf, CliError> {
    tools.adb.clone().ok_or_else(|| {
        CliError::new(
            "mobile_adb_missing",
            "Could not find Android `adb`. Install Android SDK Platform-Tools and set ANDROID_HOME or add platform-tools to PATH.",
            json!({
                "tools": tools,
                "searched": ["PATH", "ANDROID_HOME", "ANDROID_SDK_ROOT", "~/Library/Android/sdk", "~/Android/Sdk", "Homebrew"]
            }),
        )
    })
}

pub(super) fn android_ensure_device(
    tools: &AndroidToolPaths,
    choice: &AndroidTargetChoice,
    no_open: bool,
    timeout: Duration,
) -> Result<(String, bool, Option<String>), CliError> {
    let adb = android_require_adb(tools)?;
    match choice {
        AndroidTargetChoice::Connected(device) => Ok((device.serial.clone(), false, None)),
        AndroidTargetChoice::BootAvd(avd) => {
            let emulator = tools.emulator.as_deref().ok_or_else(|| {
                CliError::new(
                    "mobile_emulator_missing",
                    format!(
                        "Cannot boot AVD `{avd}` because Android `emulator` binary was not found."
                    ),
                    json!({"avd": avd, "tools": tools}),
                )
            })?;
            let existing: BTreeSet<String> = android_list_devices(&adb, Duration::from_secs(10))
                .unwrap_or_default()
                .into_iter()
                .map(|d| d.serial)
                .collect();
            let mut launch = Command::new(emulator);
            launch.args(["-avd", avd, "-no-boot-anim"]);
            if no_open {
                launch.args(["-no-audio", "-no-window"]);
            }
            launch
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|error| {
                    CliError::new(
                        "mobile_emulator_boot_failed",
                        format!("Failed to start Android emulator `{avd}`: {error}"),
                        json!({"avd": avd, "emulator": emulator}),
                    )
                })?;
            let deadline = Instant::now() + timeout;
            let serial = loop {
                if Instant::now() >= deadline {
                    return Err(CliError::new(
                        "mobile_emulator_timeout",
                        format!(
                            "Timed out after {}s waiting for Android AVD `{avd}` to appear in `adb devices`",
                            timeout.as_secs()
                        ),
                        json!({"avd": avd, "timeout_secs": timeout.as_secs()}),
                    ));
                }
                if let Ok(current) = android_list_devices(&adb, Duration::from_secs(5))
                    && let Some(found) = current
                        .into_iter()
                        .find(|d| d.ready && d.is_emulator && !existing.contains(&d.serial))
                {
                    break found.serial;
                }
                thread::sleep(POLL_INTERVAL);
            };
            while Instant::now() < deadline {
                let mut prop = Command::new(&adb);
                prop.args(["-s", &serial, "shell", "getprop", "sys.boot_completed"]);
                if let Ok(output) =
                    run_command_with_timeout(&mut prop, Duration::from_secs(5), "adb getprop")
                    && output.success
                    && output.stdout_text().trim() == "1"
                {
                    return Ok((serial, true, Some(avd.clone())));
                }
                thread::sleep(POLL_INTERVAL);
            }
            Err(CliError::new(
                "mobile_emulator_timeout",
                format!(
                    "Android emulator `{avd}` ({serial}) did not reach sys.boot_completed=1 within {}s",
                    timeout.as_secs()
                ),
                json!({"avd": avd, "serial": serial, "timeout_secs": timeout.as_secs()}),
            ))
        }
    }
}

pub(super) fn android_install_apk(
    adb: &Path,
    serial: &str,
    apk_path: &Path,
    timeout: Duration,
) -> Result<(), CliError> {
    let mut command = Command::new(adb);
    command.args(["-s", serial, "install", "-r"]).arg(apk_path);
    let output = run_command_with_timeout(&mut command, timeout, "adb install")?;
    if !output.success {
        return Err(CliError::new(
            "mobile_install_failed",
            format!(
                "Failed to install `{}` on Android device `{serial}`: {}",
                apk_path.display(),
                output.stderr_text().trim()
            ),
            json!({
                "serial": serial,
                "apk_path": apk_path,
                "stdout": output.stdout_text().trim(),
                "exit_code": output.status_code
            }),
        ));
    }
    Ok(())
}

pub(super) fn android_launch_activity(
    adb: &Path,
    serial: &str,
    app_id: &str,
    timeout: Duration,
) -> Result<(), CliError> {
    let component = format!("{app_id}/android.app.NativeActivity");
    let mut command = Command::new(adb);
    command.args(["-s", serial, "shell", "am", "start", "-n", &component]);
    let output = run_command_with_timeout(&mut command, timeout, "adb shell am start")?;
    let stdout = output.stdout_text();
    let stderr = output.stderr_text();
    if !output.success || stdout.contains("Error:") || stderr.contains("Error:") {
        return Err(CliError::new(
            "mobile_launch_failed",
            format!(
                "Failed to launch `{component}` on Android device `{serial}`: {}",
                if stderr.trim().is_empty() {
                    stdout.trim()
                } else {
                    stderr.trim()
                }
            ),
            json!({"serial": serial, "component": component, "exit_code": output.status_code}),
        ));
    }
    Ok(())
}

pub(super) fn android_force_stop(adb: &Path, serial: &str, app_id: &str, timeout: Duration) {
    let mut command = Command::new(adb);
    command.args(["-s", serial, "shell", "am", "force-stop", app_id]);
    let _ = run_command_with_timeout(&mut command, timeout, "adb shell am force-stop");
}

pub(super) fn android_pidof(
    adb: &Path,
    serial: &str,
    app_id: &str,
    timeout: Duration,
) -> Result<Option<u32>, CliError> {
    let mut command = Command::new(adb);
    command.args(["-s", serial, "shell", "pidof", app_id]);
    let output = run_command_with_timeout(&mut command, timeout, "adb shell pidof")?;
    if !output.success {
        return Ok(None);
    }
    Ok(super::mobile_test::parse_pidof_output(
        &output.stdout_text(),
    ))
}

pub(super) fn android_capture_screenshot(
    adb: &Path,
    serial: &str,
    dest: &Path,
    timeout: Duration,
) -> Result<super::mobile_test::PngInfo, CliError> {
    if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| CliError::io(parent, e))?;
    }
    let mut command = Command::new(adb);
    command.args(["-s", serial, "exec-out", "screencap", "-p"]);
    let output = run_command_with_timeout(&mut command, timeout, "adb exec-out screencap")?;
    if !output.success {
        return Err(CliError::new(
            "mobile_screenshot_failed",
            format!(
                "Failed to capture Android screenshot from `{serial}`: {}",
                output.stderr_text().trim()
            ),
            json!({"serial": serial, "path": dest, "exit_code": output.status_code}),
        ));
    }
    let info = super::mobile_test::validate_png_bytes(&output.stdout).map_err(|reason| {
        CliError::new(
            "mobile_screenshot_invalid",
            format!("Captured Android screenshot is not a valid PNG: {reason}"),
            json!({"serial": serial, "path": dest, "bytes": output.stdout.len()}),
        )
    })?;
    fs::write(dest, &output.stdout).map_err(|e| CliError::io(dest, e))?;
    Ok(info)
}

fn ios_devices_report() -> Value {
    if !cfg!(target_os = "macos") {
        return json!({
            "available": false,
            "reason": "iOS Simulator discovery requires macOS and Xcode",
            "booted_count": 0,
            "total_count": 0,
            "recommended": Value::Null,
            "simulators": []
        });
    }
    match ios_list_simulators(Duration::from_secs(15)) {
        Ok(simulators) => {
            let booted_count = simulators.iter().filter(|d| d.is_booted).count();
            let recommended = select_ios_simulator(&simulators, None)
                .ok()
                .map(|d| json!({"name": d.name, "udid": d.udid, "runtime": d.runtime_display, "state": d.state}));
            json!({
                "available": true,
                "booted_count": booted_count,
                "total_count": simulators.len(),
                "recommended": recommended,
                "simulators": simulators
            })
        }
        Err(error) => json!({
            "available": false,
            "reason": error.message,
            "error_code": error.code,
            "booted_count": 0,
            "total_count": 0,
            "recommended": Value::Null,
            "simulators": []
        }),
    }
}

fn android_devices_report() -> Value {
    let tools = discover_android_tools();
    let (devices, adb_error) = match tools.adb.as_deref() {
        Some(adb) => match android_list_devices(adb, Duration::from_secs(10)) {
            Ok(list) => (list, None),
            Err(error) => (Vec::new(), Some(error.message)),
        },
        None => (
            Vec::new(),
            Some("Android `adb` not found in PATH, ANDROID_HOME, ANDROID_SDK_ROOT, or standard SDK locations".to_owned()),
        ),
    };
    let (avds, emulator_error) = match tools.emulator.as_deref() {
        Some(emulator) => match android_list_avds(emulator, Duration::from_secs(10)) {
            Ok(list) => (list, None),
            Err(error) => (Vec::new(), Some(error.message)),
        },
        None => (Vec::new(), None),
    };
    let ready_count = devices.iter().filter(|d| d.ready).count();
    let hints = android_device_hints(&devices);
    let recommended =
        select_android_target(&devices, &avds, None)
            .ok()
            .map(|choice| match choice {
                AndroidTargetChoice::Connected(d) => {
                    json!({"kind": "device", "serial": d.serial, "model": d.model})
                }
                AndroidTargetChoice::BootAvd(name) => json!({"kind": "avd", "name": name}),
            });
    json!({
        "available": tools.adb.is_some(),
        "tools": tools,
        "ready_count": ready_count,
        "connected_count": devices.len(),
        "avd_count": avds.len(),
        "recommended": recommended,
        "devices": devices,
        "avds": avds,
        "hints": hints,
        "adb_error": adb_error,
        "emulator_error": emulator_error
    })
}

pub(super) fn list_devices(target: PlayTarget) -> Result<Value, CliError> {
    let host_os = std::env::consts::OS;
    match target {
        PlayTarget::Ios => Ok(json!({
            "target": "ios",
            "host_os": host_os,
            "ios": ios_devices_report()
        })),
        PlayTarget::Android => Ok(json!({
            "target": "android",
            "host_os": host_os,
            "android": android_devices_report()
        })),
        PlayTarget::Native => Ok(json!({
            "target": "all",
            "host_os": host_os,
            "ios": ios_devices_report(),
            "android": android_devices_report()
        })),
        PlayTarget::Web => Err(CliError::new(
            "invalid_play_options",
            "--list-devices applies to mobile targets (--target ios, --target android, or default all)",
            json!({}),
        )),
    }
}

pub(super) fn run(
    root: &Path,
    scene: &str,
    web: &Path,
    options: &PlayOptions,
    platform: MobilePlatform,
) -> Result<Value, CliError> {
    if options.timeout_secs == 0 {
        return Err(CliError::new(
            "invalid_play_options",
            "--timeout-secs must be at least 1",
            json!({}),
        ));
    }
    if options.smoke_test {
        return super::mobile_test::run_smoke_test(root, scene, web, options, platform);
    }
    let timeout = Duration::from_secs(options.timeout_secs);
    let app_name = derive_mobile_app_name(root, options.app_name.as_deref())?;
    let app_id = derive_mobile_app_id(root, &app_name, platform, options.app_id.as_deref())?;
    match platform {
        MobilePlatform::Ios => run_ios_play(root, scene, web, options, &app_id, &app_name, timeout),
        MobilePlatform::Android => {
            run_android_play(root, scene, web, options, &app_id, &app_name, timeout)
        }
    }
}

fn run_ios_play(
    root: &Path,
    scene: &str,
    web: &Path,
    options: &PlayOptions,
    app_id: &str,
    app_name: &str,
    timeout: Duration,
) -> Result<Value, CliError> {
    let simulators = ios_list_simulators(Duration::from_secs(15))?;
    let device = select_ios_simulator(&simulators, options.device.as_deref())?;
    let lease = prepare_mobile_staging(root, MobilePlatform::Ios, false)?;
    eprintln!(
        "{}",
        json!({"event": "play_preparing", "target": "ios", "project": root, "scene": scene, "app_id": app_id, "device": device.name, "udid": device.udid})
    );
    let exported = export_mobile_package(
        root,
        scene,
        web,
        MobilePlatform::Ios,
        app_id,
        app_name,
        &lease.export_dir,
    )?;
    let app_rel = exported["manifest"]["app"].as_str().unwrap_or("Game.app");
    let app_path = lease.export_dir.join(app_rel);
    let booted_by_kiln = ios_ensure_booted(&device, timeout)?;
    ios_terminate_app(&device.udid, app_id, Duration::from_secs(10));
    ios_install_app(&device.udid, &app_path, timeout)?;
    if !options.no_open {
        ios_open_simulator_ui(&device.udid);
    }
    let pid = ios_launch_app(&device.udid, app_id, timeout)?;
    let screenshot = if let Some(path) = &options.screenshot {
        thread::sleep(Duration::from_millis(1500));
        let info = ios_capture_screenshot(&device.udid, path, timeout)?;
        Some(
            json!({"path": path, "bytes": info.bytes, "width": info.width, "height": info.height, "valid_png": true}),
        )
    } else {
        None
    };
    Ok(json!({
        "played": true,
        "target": "ios",
        "device": {
            "udid": device.udid,
            "name": device.name,
            "runtime": device.runtime_display,
            "booted_by_kiln": booted_by_kiln
        },
        "app_id": app_id,
        "app_name": app_name,
        "scene": scene,
        "export_dir": lease.export_dir,
        "artifact": app_path,
        "pid": pid,
        "opened_simulator": !options.no_open,
        "screenshot": screenshot
    }))
}

fn run_android_play(
    root: &Path,
    scene: &str,
    web: &Path,
    options: &PlayOptions,
    app_id: &str,
    app_name: &str,
    timeout: Duration,
) -> Result<Value, CliError> {
    let tools = discover_android_tools();
    let adb = android_require_adb(&tools)?;
    let devices = android_list_devices(&adb, Duration::from_secs(10))?;
    let avds = tools
        .emulator
        .as_deref()
        .and_then(|emu| android_list_avds(emu, Duration::from_secs(10)).ok())
        .unwrap_or_default();
    let choice = select_android_target(&devices, &avds, options.device.as_deref())?;
    let lease = prepare_mobile_staging(root, MobilePlatform::Android, false)?;
    eprintln!(
        "{}",
        json!({"event": "play_preparing", "target": "android", "project": root, "scene": scene, "app_id": app_id})
    );
    let exported = export_mobile_package(
        root,
        scene,
        web,
        MobilePlatform::Android,
        app_id,
        app_name,
        &lease.export_dir,
    )?;
    let apk_rel = exported["manifest"]["apk"].as_str().unwrap_or("game.apk");
    let apk_path = lease.export_dir.join(apk_rel);
    let (serial, booted_emulator, avd_name) =
        android_ensure_device(&tools, &choice, options.no_open, timeout)?;
    android_force_stop(&adb, &serial, app_id, Duration::from_secs(10));
    android_install_apk(&adb, &serial, &apk_path, timeout)?;
    android_launch_activity(&adb, &serial, app_id, timeout)?;
    let pid = android_pidof(&adb, &serial, app_id, Duration::from_secs(5)).unwrap_or(None);
    let screenshot = if let Some(path) = &options.screenshot {
        thread::sleep(Duration::from_millis(1500));
        let info = android_capture_screenshot(&adb, &serial, path, timeout)?;
        Some(
            json!({"path": path, "bytes": info.bytes, "width": info.width, "height": info.height, "valid_png": true}),
        )
    } else {
        None
    };
    Ok(json!({
        "played": true,
        "target": "android",
        "device": {
            "serial": serial,
            "booted_emulator": booted_emulator,
            "avd": avd_name
        },
        "app_id": app_id,
        "app_name": app_name,
        "scene": scene,
        "export_dir": lease.export_dir,
        "artifact": apk_path,
        "activity": format!("{app_id}/android.app.NativeActivity"),
        "pid": pid,
        "screenshot": screenshot
    }))
}
