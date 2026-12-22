use crate::{Options, default_data_dir};
use engine_desktop::{Result, VerifiedPackage, serve};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tao::{
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoop},
    window::WindowBuilder,
};
use wry::{NewWindowResponse, PermissionResponse, WebContext, WebViewBuilder};

pub fn run(package: VerifiedPackage, options: Options) -> Result<()> {
    let config = package.config.clone();
    let data_dir = match &options.data_dir {
        Some(path) => path.clone(),
        None => default_data_dir(&config.app_id)?,
    };
    let server = serve(package, &data_dir)?;
    let event_loop = EventLoop::new();
    let event_proxy = event_loop.create_proxy();
    let window = WindowBuilder::new()
        .with_title(&config.app_name)
        .with_inner_size(tao::dpi::LogicalSize::new(config.width, config.height))
        .with_min_inner_size(tao::dpi::LogicalSize::new(320, 240))
        .build(&event_loop)
        .map_err(|e| e.to_string())?;
    // Browser storage is not authoritative. Native saves retain their stable
    // app identity across ephemeral loopback origins and application upgrades.
    let mut context = WebContext::new(Some(data_dir.join("webview")));
    let descriptor = json!({"app_id":config.app_id,"storage_url":server.storage_url});
    let initialization = format!(
        "Object.defineProperty(window, 'engineDesktop', {{value: Object.freeze({descriptor}), writable:false, configurable:false}});"
    );
    let permitted_page = server.player_url.split('?').next().unwrap_or("").to_owned();
    let navigation_page = permitted_page.clone();
    let (sender, receiver) = mpsc::sync_channel::<String>(64);
    let mut builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_initialization_script(initialization)
        .with_navigation_handler(move |url| url.split('?').next() == Some(navigation_page.as_str()))
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_drag_drop_handler(|_| true)
        .with_permission_handler(|_| PermissionResponse::Deny)
        .with_devtools(false);
    let phase = options
        .smoke_phase
        .clone()
        .unwrap_or_else(|| "ready".into());
    let mut player_url = server.player_url.clone();
    let deadline = Instant::now() + Duration::from_secs(75);
    let smoke_done = Arc::new(AtomicBool::new(false));
    if options.smoke_report.is_some() {
        player_url.push_str("&measure=1");
        let script = include_str!("smoke.js").replace(
            "__SMOKE_PHASE__",
            &serde_json::to_string(&phase).expect("phase JSON"),
        );
        let ipc_proxy = event_proxy.clone();
        builder = builder
            .with_initialization_script(script)
            .with_ipc_handler(move |request| {
                let source = request.uri().to_string();
                if source.split('?').next() == Some(permitted_page.as_str())
                    && request.body().len() <= 16 * 1024 * 1024
                {
                    let _ = sender.try_send(request.body().clone());
                    let _ = ipc_proxy.send_event(());
                } else {
                    eprintln!(
                        "Ignored smoke IPC from {source} ({} bytes)",
                        request.body().len()
                    );
                }
            });
        // On Windows headless/compositor-less hosts, tao's ControlFlow::WaitUntil relies
        // on WM_PAINT to re-arm its timer thread. Explicitly wake the loop via UserEvent
        // so both IPC completion and the 75s deadline are observed deterministically.
        let watchdog_done = smoke_done.clone();
        let watchdog_proxy = event_proxy;
        let watchdog_end = deadline + Duration::from_secs(5);
        let _ = thread::Builder::new()
            .name("smoke-watchdog".into())
            .spawn(move || {
                while !watchdog_done.load(Ordering::Relaxed) && Instant::now() <= watchdog_end {
                    thread::sleep(Duration::from_millis(100));
                    if watchdog_proxy.send_event(()).is_err() {
                        break;
                    }
                }
            });
    }
    let webview = builder
        .with_url(&player_url)
        .build(&window)
        .map_err(|e| e.to_string())?;
    let mut report_written = false;
    let mut last_progress = None;
    event_loop.run(move |event, _, control_flow| {
        // These values own the device/HTTP lifetimes for exactly this window.
        let _keep_alive = (&server, &context, &window, &webview);
        if !report_written {
            *control_flow = if options.smoke_report.is_some() {
                ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(100))
            } else {
                ControlFlow::Wait
            };
        }
        if let Some(path) = &options.smoke_report
            && !report_written
        {
            let report = poll_smoke(
                &receiver,
                deadline,
                &phase,
                &config.app_id,
                &mut last_progress,
            );
            if let Some(report) = report {
                let passed = report["passed"] == true
                    && report["phase"] == phase
                    && report["app_id"] == config.app_id;
                let written = write_report(path, &report);
                if let Err(error) = &written {
                    eprintln!("Smoke report failed: {error}");
                }
                report_written = true;
                smoke_done.store(true, Ordering::Relaxed);
                let exit_code = if passed && written.is_ok() { 0 } else { 1 };
                *control_flow = ControlFlow::ExitWithCode(exit_code);
                // On Windows headless runners without WM_PAINT, tao's runner remains in
                // HandlingMainEvents and delays breaking out of GetMessageW even after
                // ControlFlow::ExitWithCode. The report and saves are already synced to disk.
                #[cfg(target_os = "windows")]
                std::process::exit(exit_code);
            }
        }
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                let interrupted_smoke = options.smoke_report.is_some() && !report_written;
                if interrupted_smoke && let Some(path) = &options.smoke_report {
                    let _ = write_report(
                        path,
                        &json!({
                            "passed": false,
                            "phase": phase,
                            "app_id": config.app_id,
                            "last_progress": last_progress,
                            "errors": ["Window closed before smoke completed"]
                        }),
                    );
                }
                *control_flow = ControlFlow::ExitWithCode(i32::from(interrupted_smoke));
            }
            #[cfg(target_os = "windows")]
            Event::WindowEvent {
                event: WindowEvent::Resized(size),
                ..
            } => {
                let bounds = wry::Rect {
                    position: wry::dpi::PhysicalPosition::new(0, 0).into(),
                    size: wry::dpi::PhysicalSize::new(size.width, size.height).into(),
                };
                let _ = webview.set_bounds(bounds);
            }
            _ => {}
        }
    });
}

/// Progress is bounded diagnostic evidence, never a successful result. Keep the
/// most recent valid stage even if the webview stops scheduling JavaScript while
/// hidden or the operating system's user session is locked.
fn poll_smoke(
    receiver: &mpsc::Receiver<String>,
    deadline: Instant,
    phase: &str,
    app_id: &str,
    last_progress: &mut Option<Value>,
) -> Option<Value> {
    for text in receiver.try_iter().take(64) {
        let mut report = match serde_json::from_str::<Value>(&text) {
            Ok(report) => report,
            Err(error) => {
                return Some(json!({
                    "passed": false, "phase": phase, "app_id": app_id,
                    "errors": [format!("Invalid smoke report: {error}")],
                    "last_progress": last_progress,
                }));
            }
        };
        if report["kind"] == "smoke_progress" {
            let stage = report["stage"].as_str().unwrap_or("");
            if text.len() <= 4096
                && report["phase"] == phase
                && report["app_id"] == app_id
                && matches!(
                    stage,
                    "waiting_for_player"
                        | "player_module"
                        | "player_ready"
                        | "frames_and_ticks"
                        | "paused"
                        | "saved"
                        | "loaded"
                )
            {
                *last_progress = Some(report);
            }
            continue;
        }
        if let Some(object) = report.as_object_mut() {
            object.insert("last_progress".into(), json!(last_progress));
        }
        return Some(report);
    }
    (Instant::now() > deadline).then(|| {
        json!({
            "passed": false, "phase": phase, "app_id": app_id,
            "errors": ["Native webview smoke timed out"],
            "last_progress": last_progress,
        })
    })
}

fn write_report(path: &Path, report: &Value) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(report).map_err(|e| e.to_string())?;
    if bytes.len() > 16 * 1024 * 1024 {
        return Err("Smoke report exceeds 16 MiB".into());
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    file.write_all(&bytes)
        .and_then(|_| file.sync_all())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoke_progress_is_diagnostic_only_and_survives_a_timeout() {
        let (send, receive) = mpsc::channel();
        let mut last_progress = None;
        send.send(
            json!({
                "kind":"smoke_progress", "phase":"save", "app_id":"com.example.game",
                "stage":"player_ready", "frames":0, "tick":0, "visibility":"hidden"
            })
            .to_string(),
        )
        .unwrap();
        assert!(
            poll_smoke(
                &receive,
                Instant::now() + Duration::from_secs(1),
                "save",
                "com.example.game",
                &mut last_progress
            )
            .is_none()
        );
        let report = poll_smoke(
            &receive,
            Instant::now() - Duration::from_secs(1),
            "save",
            "com.example.game",
            &mut last_progress,
        )
        .unwrap();
        assert_eq!(report["passed"], false);
        assert_eq!(report["last_progress"]["stage"], "player_ready");
        assert_eq!(report["last_progress"]["visibility"], "hidden");
    }

    #[test]
    fn progress_cannot_impersonate_completion_or_replace_another_apps_stage() {
        let (send, receive) = mpsc::channel();
        let mut last_progress = None;
        send.send(
            json!({
                "kind":"smoke_progress", "passed":true, "phase":"save", "app_id":"com.other.game",
                "stage":"saved"
            })
            .to_string(),
        )
        .unwrap();
        assert!(
            poll_smoke(
                &receive,
                Instant::now() + Duration::from_secs(1),
                "save",
                "com.example.game",
                &mut last_progress
            )
            .is_none()
        );
        assert!(last_progress.is_none());
        send.send(json!({"passed":true,"phase":"save","app_id":"com.example.game"}).to_string())
            .unwrap();
        assert_eq!(
            poll_smoke(
                &receive,
                Instant::now() + Duration::from_secs(1),
                "save",
                "com.example.game",
                &mut last_progress
            )
            .unwrap()["passed"],
            true
        );
    }
}
