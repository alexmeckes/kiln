//! Automated end-to-end mobile verification (`kiln play --target ios|android --smoke-test`),
//! PNG screenshot validation, `mobile-report.json` inspection, and offline unit tests.
use super::{
    PlayOptions,
    mobile::{
        AndroidToolPaths, IosSimulatorDevice, MobilePlatform, android_capture_screenshot,
        android_ensure_device, android_force_stop, android_install_apk, android_launch_activity,
        android_list_avds, android_list_devices, android_pidof, android_require_adb,
        derive_mobile_app_id, derive_mobile_app_name, discover_android_tools,
        export_mobile_package, ios_app_data_container, ios_capture_screenshot, ios_ensure_booted,
        ios_install_app, ios_launch_app, ios_list_simulators, ios_terminate_app,
        prepare_mobile_staging, run_command_with_timeout, select_android_target,
        select_ios_simulator,
    },
};
use crate::CliError;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const MIN_PNG_BYTES: usize = 24;
const REPORT_POLL_INTERVAL: Duration = Duration::from_millis(300);
const RELAUNCH_SETTLE: Duration = Duration::from_millis(1000);
const IOS_REPORT_REL_PATH: &str = "Library/Application Support/engine/mobile-report.json";
const ANDROID_REPORT_REL_PATHS: &[&str] = &[
    "files/engine/mobile-report.json",
    "files/mobile-report.json",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct PngInfo {
    pub bytes: usize,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct MobileReportAssessment {
    pub runtime: Option<String>,
    pub frames: u64,
    pub presented_frames: u64,
    pub tick: u64,
    pub focused: Option<bool>,
    pub live_frames_observed: bool,
    pub faults: Vec<String>,
    pub healthy: bool,
}

pub(super) fn validate_png_bytes(bytes: &[u8]) -> Result<PngInfo, String> {
    if bytes.is_empty() {
        return Err("PNG file is empty".to_owned());
    }
    if bytes.len() < MIN_PNG_BYTES {
        return Err(format!(
            "PNG file too short ({} bytes, minimum {MIN_PNG_BYTES})",
            bytes.len()
        ));
    }
    if &bytes[..8] != PNG_MAGIC {
        return Err("Missing 8-byte PNG signature header".to_owned());
    }
    let ihdr_len = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if ihdr_len != 13 || &bytes[12..16] != b"IHDR" {
        return Err("Missing valid PNG IHDR chunk".to_owned());
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width == 0 || height == 0 {
        return Err(format!(
            "PNG dimensions must be positive (got {width}x{height})"
        ));
    }
    Ok(PngInfo {
        bytes: bytes.len(),
        width,
        height,
    })
}

pub(super) fn validate_png_file(path: &Path) -> Result<PngInfo, CliError> {
    let bytes = fs::read(path).map_err(|error| {
        CliError::new(
            "mobile_screenshot_invalid",
            format!("Could not read screenshot `{}`: {error}", path.display()),
            json!({"path": path}),
        )
    })?;
    validate_png_bytes(&bytes).map_err(|reason| {
        CliError::new(
            "mobile_screenshot_invalid",
            format!(
                "Screenshot `{}` is not a valid PNG: {reason}",
                path.display()
            ),
            json!({"path": path, "bytes": bytes.len()}),
        )
    })
}

fn value_reports_fault(value: &Value) -> Option<String> {
    match value {
        Value::Null | Value::Bool(false) => None,
        Value::Bool(true) => Some("true".to_owned()),
        Value::String(text) if text.trim().is_empty() => None,
        Value::String(text) => Some(text.clone()),
        Value::Number(num) if num.as_u64() == Some(0) => None,
        Value::Array(items) if items.is_empty() => None,
        other => Some(other.to_string()),
    }
}

pub(super) fn inspect_mobile_report(report: &Value) -> MobileReportAssessment {
    let mut faults = Vec::new();
    for field in ["error", "panic", "fault", "crashed"] {
        if let Some(value) = report.get(field)
            && let Some(detail) = value_reports_fault(value)
        {
            faults.push(format!("{field}: {detail}"));
        }
    }
    if let Some(pf) = report.get("presentation_faults")
        && let Some(detail) = value_reports_fault(pf)
    {
        faults.push(format!("presentation_faults: {detail}"));
    }
    let runtime = report
        .get("runtime")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let frames = report.get("frames").and_then(Value::as_u64).unwrap_or(0);
    let presented_frames = report
        .get("presented_frames")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let tick = report.get("tick").and_then(Value::as_u64).unwrap_or(0);
    let focused = report.get("focused").and_then(Value::as_bool);
    let live_frames_observed = frames > 0 || presented_frames > 0 || tick > 0;
    let healthy = faults.is_empty();
    MobileReportAssessment {
        runtime,
        frames,
        presented_frames,
        tick,
        focused,
        live_frames_observed,
        faults,
        healthy,
    }
}

pub(super) fn parse_simctl_launch_pid(stdout: &str, app_id: &str) -> Option<u32> {
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(app_id)
            && let Some(pid_text) = rest.trim_start().strip_prefix(':')
            && let Ok(pid) = pid_text.trim().parse::<u32>()
        {
            return Some(pid);
        }
        if let Some((_, pid_text)) = trimmed.rsplit_once(':')
            && let Ok(pid) = pid_text.trim().parse::<u32>()
        {
            return Some(pid);
        }
    }
    None
}

pub(super) fn parse_pidof_output(stdout: &str) -> Option<u32> {
    stdout
        .split_whitespace()
        .find_map(|token| token.parse::<u32>().ok())
}

fn is_macos_pid_alive(pid: u32) -> bool {
    if !cfg!(target_os = "macos") {
        return true;
    }
    let mut command = Command::new("ps");
    command.args(["-p", &pid.to_string(), "-o", "pid="]);
    run_command_with_timeout(&mut command, Duration::from_secs(3), "ps")
        .map(|out| out.success && !out.stdout_text().trim().is_empty())
        .unwrap_or(false)
}

fn read_ios_mobile_report(udid: &str, app_id: &str) -> Option<Value> {
    let container = ios_app_data_container(udid, app_id, Duration::from_secs(5))
        .ok()
        .flatten()?;
    let report_path = container.join(IOS_REPORT_REL_PATH);
    let raw = fs::read_to_string(report_path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn clear_ios_mobile_report(udid: &str, app_id: &str) {
    if let Ok(Some(container)) = ios_app_data_container(udid, app_id, Duration::from_secs(5)) {
        let _ = fs::remove_file(container.join(IOS_REPORT_REL_PATH));
    }
}

fn read_android_mobile_report(adb: &Path, serial: &str, app_id: &str) -> Option<Value> {
    for rel in ANDROID_REPORT_REL_PATHS {
        let mut command = Command::new(adb);
        command.args(["-s", serial, "shell", "run-as", app_id, "cat", rel]);
        if let Ok(output) = run_command_with_timeout(
            &mut command,
            Duration::from_secs(5),
            "adb run-as cat report",
        ) && output.success
            && let Ok(parsed) = serde_json::from_slice::<Value>(&output.stdout)
        {
            return Some(parsed);
        }
    }
    None
}

fn clear_android_mobile_report(adb: &Path, serial: &str, app_id: &str) {
    for rel in ANDROID_REPORT_REL_PATHS {
        let mut command = Command::new(adb);
        command.args(["-s", serial, "shell", "run-as", app_id, "rm", "-f", rel]);
        let _ = run_command_with_timeout(&mut command, Duration::from_secs(5), "adb clear report");
    }
}

struct SmokeRunContext<'a> {
    root: &'a Path,
    scene: &'a str,
    web: &'a Path,
    options: &'a PlayOptions,
    app_id: String,
    app_name: String,
    timeout: Duration,
    started: Instant,
}

pub(super) fn run_smoke_test(
    root: &Path,
    scene: &str,
    web: &Path,
    options: &PlayOptions,
    platform: MobilePlatform,
) -> Result<Value, CliError> {
    let started = Instant::now();
    let timeout = Duration::from_secs(options.timeout_secs);
    let app_name = derive_mobile_app_name(root, options.app_name.as_deref())?;
    let app_id = derive_mobile_app_id(root, &app_name, platform, options.app_id.as_deref())?;
    let ctx = SmokeRunContext {
        root,
        scene,
        web,
        options,
        app_id,
        app_name,
        timeout,
        started,
    };
    match platform {
        MobilePlatform::Ios => run_ios_smoke_test(&ctx),
        MobilePlatform::Android => run_android_smoke_test(&ctx),
    }
}

fn run_ios_smoke_test(ctx: &SmokeRunContext<'_>) -> Result<Value, CliError> {
    let simulators = ios_list_simulators(Duration::from_secs(15))?;
    let device = select_ios_simulator(&simulators, ctx.options.device.as_deref())?;
    let lease = prepare_mobile_staging(ctx.root, MobilePlatform::Ios, true)?;
    let exported = export_mobile_package(
        ctx.root,
        ctx.scene,
        ctx.web,
        MobilePlatform::Ios,
        &ctx.app_id,
        &ctx.app_name,
        &lease.export_dir,
    )?;
    let app_rel = exported["manifest"]["app"].as_str().unwrap_or("Game.app");
    let app_path = lease.export_dir.join(app_rel);
    let booted_by_kiln = ios_ensure_booted(&device, ctx.timeout)?;
    ios_terminate_app(&device.udid, &ctx.app_id, Duration::from_secs(10));
    clear_ios_mobile_report(&device.udid, &ctx.app_id);
    ios_install_app(&device.udid, &app_path, ctx.timeout)?;
    let launch_pid = ios_launch_app(&device.udid, &ctx.app_id, ctx.timeout)?;

    let (report, assessment, process_alive, process_exited_early) =
        wait_for_ios_readiness(&device, &ctx.app_id, launch_pid, ctx.timeout);

    let screenshot_path = ctx
        .options
        .screenshot
        .clone()
        .unwrap_or_else(|| lease.export_dir.join("smoke-screenshot.png"));
    let screenshot_result = ios_capture_screenshot(&device.udid, &screenshot_path, ctx.timeout);

    // Clean relaunch verification.
    ios_terminate_app(&device.udid, &ctx.app_id, Duration::from_secs(10));
    let relaunch_pid = ios_launch_app(&device.udid, &ctx.app_id, ctx.timeout);
    let (relaunch_ok, relaunch_detail) = match relaunch_pid {
        Ok(pid) => {
            thread::sleep(RELAUNCH_SETTLE);
            let alive = pid.map(is_macos_pid_alive).unwrap_or(true);
            let relaunch_report = read_ios_mobile_report(&device.udid, &ctx.app_id);
            let relaunch_faults = relaunch_report
                .as_ref()
                .map(|r| inspect_mobile_report(r).faults)
                .unwrap_or_default();
            let ok = alive && relaunch_faults.is_empty();
            (
                ok,
                json!({"passed": ok, "pid": pid, "alive": alive, "faults": relaunch_faults}),
            )
        }
        Err(error) => (false, json!({"passed": false, "error": error.message})),
    };
    ios_terminate_app(&device.udid, &ctx.app_id, Duration::from_secs(10));

    finalize_smoke_summary(SmokeSummaryInput {
        platform: MobilePlatform::Ios,
        device_json: json!({
            "udid": device.udid,
            "name": device.name,
            "runtime": device.runtime_display,
            "booted_by_kiln": booted_by_kiln
        }),
        app_id: &ctx.app_id,
        app_name: &ctx.app_name,
        scene: ctx.scene,
        export_dir: &lease.export_dir,
        artifact: &app_path,
        launch_pid,
        report,
        assessment,
        process_alive,
        process_exited_early,
        screenshot_path: &screenshot_path,
        screenshot_result,
        relaunch_ok,
        relaunch_detail,
        elapsed_ms: ctx.started.elapsed().as_millis() as u64,
    })
}

fn wait_for_ios_readiness(
    device: &IosSimulatorDevice,
    app_id: &str,
    launch_pid: Option<u32>,
    timeout: Duration,
) -> (Option<Value>, Option<MobileReportAssessment>, bool, bool) {
    let deadline = Instant::now() + timeout;
    let mut last_report = None;
    let mut last_assessment: Option<MobileReportAssessment> = None;
    let mut process_alive = launch_pid.map(is_macos_pid_alive).unwrap_or(true);
    let mut process_exited_early = false;

    while Instant::now() < deadline {
        if let Some(report) = read_ios_mobile_report(&device.udid, app_id) {
            let assessment = inspect_mobile_report(&report);
            let done = !assessment.healthy || assessment.live_frames_observed;
            last_report = Some(report);
            last_assessment = Some(assessment);
            if done {
                process_alive = launch_pid.map(is_macos_pid_alive).unwrap_or(true);
                break;
            }
        }
        process_alive = launch_pid.map(is_macos_pid_alive).unwrap_or(true);
        if !process_alive {
            process_exited_early = true;
            if let Some(report) = read_ios_mobile_report(&device.udid, app_id) {
                last_assessment = Some(inspect_mobile_report(&report));
                last_report = Some(report);
            }
            break;
        }
        thread::sleep(REPORT_POLL_INTERVAL);
    }
    (
        last_report,
        last_assessment,
        process_alive,
        process_exited_early,
    )
}

fn run_android_smoke_test(ctx: &SmokeRunContext<'_>) -> Result<Value, CliError> {
    let tools: AndroidToolPaths = discover_android_tools();
    let adb = android_require_adb(&tools)?;
    let devices = android_list_devices(&adb, Duration::from_secs(10))?;
    let avds = tools
        .emulator
        .as_deref()
        .and_then(|emu| android_list_avds(emu, Duration::from_secs(10)).ok())
        .unwrap_or_default();
    let choice = select_android_target(&devices, &avds, ctx.options.device.as_deref())?;
    let lease = prepare_mobile_staging(ctx.root, MobilePlatform::Android, true)?;
    let exported = export_mobile_package(
        ctx.root,
        ctx.scene,
        ctx.web,
        MobilePlatform::Android,
        &ctx.app_id,
        &ctx.app_name,
        &lease.export_dir,
    )?;
    let apk_rel = exported["manifest"]["apk"].as_str().unwrap_or("game.apk");
    let apk_path = lease.export_dir.join(apk_rel);
    let (serial, booted_emulator, avd_name) =
        android_ensure_device(&tools, &choice, true, ctx.timeout)?;
    android_force_stop(&adb, &serial, &ctx.app_id, Duration::from_secs(10));
    clear_android_mobile_report(&adb, &serial, &ctx.app_id);
    android_install_apk(&adb, &serial, &apk_path, ctx.timeout)?;
    android_launch_activity(&adb, &serial, &ctx.app_id, ctx.timeout)?;

    let (launch_pid, report, assessment, process_alive, process_exited_early) =
        wait_for_android_readiness(&adb, &serial, &ctx.app_id, ctx.timeout);

    let screenshot_path = ctx
        .options
        .screenshot
        .clone()
        .unwrap_or_else(|| lease.export_dir.join("smoke-screenshot.png"));
    let screenshot_result =
        android_capture_screenshot(&adb, &serial, &screenshot_path, ctx.timeout);

    // Clean relaunch verification.
    android_force_stop(&adb, &serial, &ctx.app_id, Duration::from_secs(10));
    let (relaunch_ok, relaunch_detail) = match android_launch_activity(
        &adb,
        &serial,
        &ctx.app_id,
        ctx.timeout,
    ) {
        Ok(()) => {
            thread::sleep(RELAUNCH_SETTLE);
            let pid =
                android_pidof(&adb, &serial, &ctx.app_id, Duration::from_secs(5)).unwrap_or(None);
            let relaunch_report = read_android_mobile_report(&adb, &serial, &ctx.app_id);
            let relaunch_faults = relaunch_report
                .as_ref()
                .map(|r| inspect_mobile_report(r).faults)
                .unwrap_or_default();
            let ok = pid.is_some() && relaunch_faults.is_empty();
            (
                ok,
                json!({"passed": ok, "pid": pid, "alive": pid.is_some(), "faults": relaunch_faults}),
            )
        }
        Err(error) => (false, json!({"passed": false, "error": error.message})),
    };
    android_force_stop(&adb, &serial, &ctx.app_id, Duration::from_secs(10));

    finalize_smoke_summary(SmokeSummaryInput {
        platform: MobilePlatform::Android,
        device_json: json!({
            "serial": serial,
            "booted_emulator": booted_emulator,
            "avd": avd_name
        }),
        app_id: &ctx.app_id,
        app_name: &ctx.app_name,
        scene: ctx.scene,
        export_dir: &lease.export_dir,
        artifact: &apk_path,
        launch_pid,
        report,
        assessment,
        process_alive,
        process_exited_early,
        screenshot_path: &screenshot_path,
        screenshot_result,
        relaunch_ok,
        relaunch_detail,
        elapsed_ms: ctx.started.elapsed().as_millis() as u64,
    })
}

fn wait_for_android_readiness(
    adb: &Path,
    serial: &str,
    app_id: &str,
    timeout: Duration,
) -> (
    Option<u32>,
    Option<Value>,
    Option<MobileReportAssessment>,
    bool,
    bool,
) {
    let deadline = Instant::now() + timeout;
    let mut launch_pid = None;
    let mut last_report = None;
    let mut last_assessment: Option<MobileReportAssessment> = None;
    let mut process_alive = false;
    let mut process_exited_early = false;

    while Instant::now() < deadline {
        let current_pid =
            android_pidof(adb, serial, app_id, Duration::from_secs(5)).unwrap_or(None);
        if let Some(pid) = current_pid {
            if launch_pid.is_none() {
                launch_pid = Some(pid);
            }
            process_alive = true;
        } else if launch_pid.is_some() {
            process_alive = false;
            process_exited_early = true;
        }
        if let Some(report) = read_android_mobile_report(adb, serial, app_id) {
            let assessment = inspect_mobile_report(&report);
            let done = !assessment.healthy || assessment.live_frames_observed;
            last_report = Some(report);
            last_assessment = Some(assessment);
            if done {
                break;
            }
        }
        if process_exited_early {
            break;
        }
        thread::sleep(REPORT_POLL_INTERVAL);
    }
    (
        launch_pid,
        last_report,
        last_assessment,
        process_alive,
        process_exited_early,
    )
}

struct SmokeSummaryInput<'a> {
    platform: MobilePlatform,
    device_json: Value,
    app_id: &'a str,
    app_name: &'a str,
    scene: &'a str,
    export_dir: &'a Path,
    artifact: &'a Path,
    launch_pid: Option<u32>,
    report: Option<Value>,
    assessment: Option<MobileReportAssessment>,
    process_alive: bool,
    process_exited_early: bool,
    screenshot_path: &'a Path,
    screenshot_result: Result<PngInfo, CliError>,
    relaunch_ok: bool,
    relaunch_detail: Value,
    elapsed_ms: u64,
}

fn finalize_smoke_summary(input: SmokeSummaryInput<'_>) -> Result<Value, CliError> {
    let mut failures = Vec::new();
    let no_crash_ok = !input.process_exited_early
        && input.process_alive
        && input
            .assessment
            .as_ref()
            .is_none_or(|assessment| assessment.healthy);
    if input.process_exited_early || !input.process_alive {
        failures.push("App process exited unexpectedly during smoke test".to_owned());
    }
    if let Some(assessment) = &input.assessment
        && !assessment.healthy
    {
        failures.push(format!(
            "mobile-report.json reported fault(s): {}",
            assessment.faults.join("; ")
        ));
    }
    let live_frames_ok = match &input.assessment {
        Some(assessment) => assessment.live_frames_observed,
        None => input.process_alive && !input.process_exited_early,
    };
    if !live_frames_ok {
        failures.push("App did not render live frames within timeout".to_owned());
    }
    let (screenshot_ok, screenshot_json) = match &input.screenshot_result {
        Ok(info) => (
            true,
            json!({
                "path": input.screenshot_path,
                "bytes": info.bytes,
                "width": info.width,
                "height": info.height,
                "valid_png": true
            }),
        ),
        Err(error) => {
            failures.push(format!("Screenshot capture failed: {}", error.message));
            (
                false,
                json!({
                    "path": input.screenshot_path,
                    "valid_png": false,
                    "error": error.message
                }),
            )
        }
    };
    if !input.relaunch_ok {
        failures.push("Clean relaunch check failed".to_owned());
    }
    let ok = failures.is_empty();
    let summary = json!({
        "ok": ok,
        "target": input.platform.as_str(),
        "mode": "smoke_test",
        "device": input.device_json,
        "app_id": input.app_id,
        "app_name": input.app_name,
        "scene": input.scene,
        "export_dir": input.export_dir,
        "artifact": input.artifact,
        "screenshot": screenshot_json,
        "mobile_report": input.report,
        "checks": {
            "export": {"passed": true, "artifact": input.artifact},
            "device_ready": {"passed": true},
            "install": {"passed": true},
            "launch": {"passed": input.launch_pid.is_some() || input.process_alive, "pid": input.launch_pid},
            "live_frames": {
                "passed": live_frames_ok,
                "report_present": input.assessment.is_some(),
                "frames": input.assessment.as_ref().map(|a| a.frames),
                "presented_frames": input.assessment.as_ref().map(|a| a.presented_frames),
                "tick": input.assessment.as_ref().map(|a| a.tick)
            },
            "screenshot": {"passed": screenshot_ok, "path": input.screenshot_path},
            "no_crash_or_fault": {
                "passed": no_crash_ok,
                "process_alive": input.process_alive,
                "process_exited_early": input.process_exited_early,
                "faults": input.assessment.as_ref().map(|a| &a.faults).cloned().unwrap_or_default()
            },
            "relaunch": input.relaunch_detail
        },
        "failures": failures,
        "elapsed_ms": input.elapsed_ms
    });
    if ok {
        Ok(summary)
    } else {
        Err(CliError::new(
            "mobile_smoke_test_failed",
            format!(
                "Mobile {} smoke test failed: {}",
                input.platform.as_str(),
                summary["failures"]
                    .as_array()
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(" | ")
                    })
                    .unwrap_or_default()
            ),
            summary,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_report_inspection_detects_live_frames_and_faults() {
        let healthy = json!({
            "runtime": "ios-native",
            "error": null,
            "frames": 18,
            "presented_frames": 18,
            "tick": 18,
            "focused": true,
            "presentation_faults": 0
        });
        let assessed = inspect_mobile_report(&healthy);
        assert!(assessed.healthy);
        assert!(assessed.live_frames_observed);
        assert_eq!(assessed.frames, 18);
        assert!(assessed.faults.is_empty());

        let failed = json!({
            "runtime": "android-native",
            "error": "Vulkan device lost",
            "frames": 0,
            "presentation_faults": 2
        });
        let bad = inspect_mobile_report(&failed);
        assert!(!bad.healthy);
        assert!(!bad.live_frames_observed);
        assert_eq!(bad.faults.len(), 2);

        let panicked = json!({"panic": "index out of bounds", "crashed": true});
        let panic_res = inspect_mobile_report(&panicked);
        assert!(!panic_res.healthy);
        assert_eq!(panic_res.faults.len(), 2);
    }

    #[test]
    fn png_header_and_ihdr_validation_accepts_valid_and_rejects_corrupt() {
        let mut valid_png = Vec::new();
        valid_png.extend_from_slice(PNG_MAGIC);
        valid_png.extend_from_slice(&13u32.to_be_bytes());
        valid_png.extend_from_slice(b"IHDR");
        valid_png.extend_from_slice(&1179u32.to_be_bytes());
        valid_png.extend_from_slice(&2556u32.to_be_bytes());
        valid_png.extend_from_slice(&[8, 6, 0, 0, 0]);
        let info = validate_png_bytes(&valid_png).unwrap();
        assert_eq!(info.width, 1179);
        assert_eq!(info.height, 2556);
        assert_eq!(info.bytes, valid_png.len());

        assert!(validate_png_bytes(b"").is_err());
        assert!(validate_png_bytes(b"error: device not found").is_err());
        assert!(validate_png_bytes(&valid_png[..16]).is_err());

        let mut zero_dim = valid_png.clone();
        zero_dim[16..20].copy_from_slice(&0u32.to_be_bytes());
        assert!(validate_png_bytes(&zero_dim).is_err());
    }

    #[test]
    fn launch_pid_and_pidof_parsers_extract_pids() {
        assert_eq!(
            parse_simctl_launch_pid("dev.kiln.play.demo: 48192\n", "dev.kiln.play.demo"),
            Some(48192)
        );
        assert_eq!(
            parse_simctl_launch_pid("unexpected output", "dev.kiln.play.demo"),
            None
        );
        assert_eq!(parse_pidof_output("9042 9043\n"), Some(9042));
        assert_eq!(parse_pidof_output("\n"), None);
    }
}
