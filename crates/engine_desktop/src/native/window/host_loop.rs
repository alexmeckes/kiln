//! Native desktop event-loop host state, input/pointer-lock routing, scripting, and reports.
use super::*;

/// Reusable scratch buffer for detecting UI focus transitions (`Option<&str>`)
/// across controller-UI updates without per-frame `String` allocations.
#[derive(Default)]
pub(super) struct FocusScratch {
    pub(super) has_focus: bool,
    pub(super) buffer: String,
}

impl FocusScratch {
    pub(super) fn capture(&mut self, focused: Option<&str>) {
        self.buffer.clear();
        if let Some(id) = focused {
            self.buffer.push_str(id);
            self.has_focus = true;
        } else {
            self.has_focus = false;
        }
    }

    pub(super) fn changed(&self, after: Option<&str>) -> bool {
        self.has_focus.then_some(self.buffer.as_str()) != after
    }
}

pub(super) fn gamepads_are_idle(
    connected_count: usize,
    samples: &[engine_features::GamepadSample],
    controller_ui: &ControllerUi,
    input: &NativeInput,
) -> bool {
    connected_count == 0
        && samples.is_empty()
        && controller_ui.is_idle()
        && !input.has_gamepad_samples()
}

pub(super) fn sync_gamepad_ui_and_input(
    focus_scratch: &mut FocusScratch,
    controller_ui: &mut ControllerUi,
    ui: &mut NativeUi,
    input: &mut NativeInput,
    samples: Vec<engine_features::GamepadSample>,
    player_samples: impl FnOnce() -> Vec<engine_features::GamepadSample>,
    paused: bool,
) -> Result<bool> {
    focus_scratch.capture(ui.focused());
    controller_ui.update(&samples, ui);
    let focus_changed = focus_scratch.changed(ui.focused());
    if focus_changed {
        input.clear_controllers();
    }
    let suppress_gamepads = paused || ui.input_captured() || focus_changed;
    if suppress_gamepads {
        input.clear_gamepad_samples();
    } else {
        input.player_gamepads(player_samples())?;
        input.gamepads(samples)?;
    }
    Ok(focus_changed)
}

pub(super) struct HostLoop {
    pub(super) player: Player,
    pub(super) options: Options,
    pub(super) title: String,
    pub(super) title_paused: bool,
    pub(super) title_error: Option<String>,
    pub(super) script: Option<Vec<Operation>>,
    pub(super) script_index: usize,
    pub(super) completed_at: Option<Instant>,
    pub(super) next_script: Instant,
    pub(super) last: Instant,
    pub(super) start: Instant,
    pub(super) accumulator: Duration,
    pub(super) frames: u64,
    pub(super) max_backlog_seconds: f64,
    pub(super) cursor_grabbed: bool,
    pub(super) pointer_lock_acquisitions: u64,
    pub(super) pointer_lock_releases: u64,
    pub(super) focus_scratch: FocusScratch,
}

impl HostLoop {
    pub(super) fn refresh_title(&mut self, window: &Window) {
        let paused = self.player.paused();
        if paused != self.title_paused || self.player.last_save_error != self.title_error {
            self.title_paused = paused;
            self.title_error.clone_from(&self.player.last_save_error);
            window.set_title(&window_title_for_controls(
                &self.title,
                paused,
                self.player.game_owns_escape(),
                self.title_error.as_deref(),
            ));
        }
    }

    pub(super) fn reset_clock(&mut self, now: Instant) {
        self.last = now;
        self.accumulator = Duration::ZERO;
    }

    pub(super) fn pointer_lock_allowed(&self) -> bool {
        let authored_pointer_lock = if let Some(session) = &self.player.async_sim {
            session.pointer_lock_authored
        } else {
            self.player
                .runtime
                .engine()
                .world()
                .query::<engine_features::InputMap>()
                .iter()
                .any(|id| {
                    self.player
                        .runtime
                        .engine()
                        .world()
                        .get::<engine_features::InputMap>(id)
                        .is_some_and(|map| map.pointer_lock)
                })
        };
        self.player.focused
            && self.player.visible
            && !self.player.paused()
            && !self.player.inspector.enabled
            && self.player.pending.is_none()
            && !self.player.ui.pointer_captured()
            && !self.player.ui.input_captured()
            && authored_pointer_lock
    }

    pub(super) fn pointer_button(&mut self, button: u8, down: bool, window: &Window) -> Result<()> {
        let captured = self.player.button(button, down)?;
        if button == 0
            && down
            && !captured
            && !self.player.pointer_locked
            && self.pointer_lock_allowed()
        {
            // OS capture is requested only by a primary-button gesture. Refusal
            // leaves ordinary input usable and does not quarantine simulation.
            match window.set_cursor_grab(true) {
                Ok(()) => {
                    self.player.reset_capture();
                    self.player.pointer_locked = true;
                    self.player.pointer = [
                        self.player.size[0] as f32 * 0.5,
                        self.player.size[1] as f32 * 0.5,
                    ];
                    self.player.pointer_seen = true;
                    self.cursor_grabbed = true;
                    self.pointer_lock_acquisitions += 1;
                    window.set_cursor_visible(false);
                }
                Err(error) => eprintln!("Native pointer capture refused: {error}"),
            }
        }
        Ok(())
    }

    pub(super) fn relative_motion(&mut self, delta: [f32; 2]) -> Result<()> {
        if self.player.pointer_locked && self.pointer_lock_allowed() {
            // Tao relative units are unspecified; do not divide these device
            // deltas by display density or pretend they are physical pixels.
            self.player.input.motion(delta)?;
        }
        Ok(())
    }

    pub(super) fn sync_pointer_lock(&mut self, window: &Window) -> Result<()> {
        if self.player.pointer_locked && !self.pointer_lock_allowed() {
            self.player.reset_pointer_device();
        }
        if self.cursor_grabbed && !self.player.pointer_locked {
            // All reset paths (pause, focus, save/load, scene/device replacement)
            // revoke desired ownership. The event-loop device adapter releases it.
            window.set_cursor_visible(true);
            window
                .set_cursor_grab(false)
                .map_err(|error| error.to_string())?;
            self.cursor_grabbed = false;
            self.pointer_lock_releases += 1;
        }
        Ok(())
    }

    pub(super) fn focus(&mut self, focused: bool) -> Result<()> {
        if focused != self.player.focused {
            self.player.focused = focused;
            self.player.reset_capture();
            self.reset_clock(Instant::now());
            self.player.sync_audio()?;
        }
        Ok(())
    }

    pub(super) fn window_event(&mut self, event: WindowEvent<'_>, window: &Window) -> Result<bool> {
        if !accepts_window_event(self.script.is_some(), &event) {
            return Ok(false);
        }
        match event {
            WindowEvent::CloseRequested => return Ok(true),
            WindowEvent::Focused(focused) => self.focus(focused)?,
            WindowEvent::Resized(size) => {
                self.player.scale = window.scale_factor();
                let [width, height] = self
                    .player
                    .pinned_surface
                    .unwrap_or([size.width, size.height]);
                self.player.resize(width, height)?;
                self.update_visibility(window, Instant::now())?;
            }
            WindowEvent::ScaleFactorChanged {
                scale_factor,
                new_inner_size,
            } => {
                self.player.scale = scale_factor;
                let [width, height] = self
                    .player
                    .pinned_surface
                    .unwrap_or([new_inner_size.width, new_inner_size.height]);
                self.player.resize(width, height)?;
                self.update_visibility(window, Instant::now())?;
            }
            WindowEvent::ReceivedImeText(text) => {
                if self.player.focused {
                    self.player.ui.text_input(&text);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                self.player.physical_keys += 1;
                let down = event.state == ElementState::Pressed;
                #[cfg(not(target_os = "macos"))]
                if down
                    && self.player.focused
                    && let Some(text) = event.text
                {
                    self.player.ui.text_input(text);
                }
                if self.player.focused || !down {
                    self.player.manual_key(
                        &format!("{:?}", event.physical_key),
                        down,
                        event.repeat,
                    )?;
                }
            }
            WindowEvent::CursorMoved { position, .. } => self.player.pointer([
                (position.x / self.player.scale) as f32,
                (position.y / self.player.scale) as f32,
            ])?,
            WindowEvent::CursorLeft { .. } if !self.player.pointer_locked => {
                self.player.ui.pointer_leave();
                self.player.pointer_seen = false;
                self.player.pointer_motion_origin = None;
                self.player.input.pointer_world(None)?;
                self.player.input.pointer_ray(None)?;
            }
            WindowEvent::MouseInput { state, button, .. } => {
                self.player.physical_clicks += 1;
                let button = match button {
                    MouseButton::Left => 0,
                    MouseButton::Right => 2,
                    MouseButton::Middle => 1,
                    _ => return Ok(false),
                };
                self.pointer_button(button, state == ElementState::Pressed, window)?;
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let [x, y] = logical_wheel(delta, self.player.scale);
                if !self.player.ui.scroll([x, y]) {
                    self.player.input.wheel(y)?;
                }
            }
            _ => {}
        }
        Ok(false)
    }

    pub(super) fn update_visibility(&mut self, window: &Window, now: Instant) -> Result<()> {
        let visible =
            window.is_visible() && !window.is_minimized() && self.player.surface_available;
        if self.player.visible != visible {
            self.player.visible = visible;
            self.player.reset_capture();
            self.reset_clock(now);
            self.player.sync_audio()?;
        }
        Ok(())
    }

    pub(super) fn script_operation(&mut self, operation: Operation, window: &Window) -> Result<()> {
        match operation {
            Operation::DeviceLoss => {
                let before = self.player.runtime.observation()?;
                self.player.renderer.simulate_device_loss();
                self.player.draw()?;
                if before != self.player.runtime.observation()? {
                    return Err("GPU reconstruction changed the exact runtime observation".into());
                }
                Ok(())
            }
            Operation::Key { code, down, repeat } => self.player.key(&code, down, repeat),
            Operation::Pointer { x, y } => self.player.pointer([x, y]),
            Operation::Button { down } => self.pointer_button(0, down, window),
            Operation::RelativeMotion { delta } => self.relative_motion(delta),
            Operation::Focus { focused } => self.focus(focused),
            Operation::Rebind { preferences } => {
                self.player
                    .input
                    .rebind(self.player.runtime.engine().world(), preferences)?;
                self.player
                    .store
                    .put_input_preferences(self.player.input.preferences())?;
                self.player.gamepads.reset();
                self.player.scripted_gamepads.reset();
                Ok(())
            }
            Operation::GamepadClaim { slot, player } => {
                self.player.input.clear_controllers();
                let connection = self
                    .player
                    .scripted_connections
                    .get(slot as usize)
                    .and_then(|v| *v)
                    .ok_or("Script controller is disconnected")?;
                match player {
                    Some(player) => self.player.scripted_gamepads.claim(connection, player)?,
                    None => self.player.scripted_gamepads.release(connection)?,
                }
                self.player
                    .input
                    .player_gamepads(self.player.scripted_gamepads.player_samples())
            }
            Operation::Gamepad {
                slot,
                connected,
                buttons,
                axes,
            } => {
                let current = self
                    .player
                    .scripted_connections
                    .get_mut(slot as usize)
                    .ok_or("Invalid scripted controller slot")?;
                if connected {
                    let connection = match *current {
                        Some(connection) => connection,
                        None => {
                            let connection = self.player.scripted_gamepads.connect(slot)?;
                            *current = Some(connection);
                            connection
                        }
                    };
                    self.player
                        .scripted_gamepads
                        .sample(connection, engine_features::GamepadSample { buttons, axes })?;
                } else if let Some(connection) = current.take() {
                    self.player.scripted_gamepads.disconnect(connection)?;
                    self.player.input.clear_controllers();
                }
                let samples = self.player.scripted_gamepads.samples();
                let paused = self.player.paused();
                if sync_gamepad_ui_and_input(
                    &mut self.focus_scratch,
                    &mut self.player.controller_ui,
                    &mut self.player.ui,
                    &mut self.player.input,
                    samples,
                    || self.player.scripted_gamepads.player_samples(),
                    paused,
                )? {
                    self.player.gamepads.reset();
                    self.player.scripted_gamepads.reset();
                }
                Ok(())
            }
            Operation::Wheel { delta, lines } => {
                if delta.iter().any(|value| !value.is_finite()) {
                    return Err("Scripted wheel must be finite".into());
                }
                let observed = if lines {
                    MouseScrollDelta::LineDelta(delta[0], delta[1])
                } else {
                    MouseScrollDelta::PixelDelta(tao::dpi::PhysicalPosition::new(
                        f64::from(delta[0]) * self.player.scale,
                        f64::from(delta[1]) * self.player.scale,
                    ))
                };
                let logical = logical_wheel(observed, self.player.scale);
                if !self.player.ui.scroll(logical) {
                    self.player.input.wheel(logical[1])?;
                }
                Ok(())
            }
            Operation::Text { text } => {
                if text.len() > 8192 {
                    return Err("Scripted UI text exceeds 8192 bytes".into());
                }
                self.player.ui.text_input(&text);
                Ok(())
            }
            Operation::Step { trace, paths } => self.player.step(true, trace, paths),
            Operation::Resize {
                width,
                height,
                surface,
            } => {
                if width == 0
                    || height == 0
                    || width > MAX_LOGICAL_WINDOW_SIDE
                    || height > MAX_LOGICAL_WINDOW_SIDE
                {
                    return Err("Script resize exceeds native logical window bounds".into());
                }
                if surface.is_some_and(|surface| surface.contains(&0)) {
                    return Err("Script resize pins an empty surface".into());
                }
                window.set_inner_size(tao::dpi::LogicalSize::new(width, height));
                self.player.pinned_surface = surface;
                let [width, height] = surface.unwrap_or([
                    (f64::from(width) * self.player.scale).round() as u32,
                    (f64::from(height) * self.player.scale).round() as u32,
                ]);
                self.player.resize(width, height)
            }
            operation => self.player.control(&operation, true),
        }
    }

    pub(super) fn advance(&mut self, window: &Window) -> Result<bool> {
        if matches!(
            self.player.renderer.status(),
            engine_render::RenderStatus::Lost { .. }
        ) {
            self.player.recover_renderer()?;
        }
        let now = Instant::now();
        if self.player.recovery_clock_reset {
            self.reset_clock(now);
            self.player.recovery_clock_reset = false;
        }
        self.update_visibility(window, now)?;
        if self.script.is_none() {
            let previous = self.player.gamepads.connection_slots();
            let samples = self.player.gamepads.poll()?;
            if previous != self.player.gamepads.connection_slots() {
                self.player.input.clear_controllers();
            }
            if self.player.focused && self.player.visible {
                if !gamepads_are_idle(
                    self.player.gamepads.connected_count(),
                    &samples,
                    &self.player.controller_ui,
                    &self.player.input,
                ) {
                    let paused = self.player.paused();
                    if sync_gamepad_ui_and_input(
                        &mut self.focus_scratch,
                        &mut self.player.controller_ui,
                        &mut self.player.ui,
                        &mut self.player.input,
                        samples,
                        || self.player.gamepads.slots.player_samples(),
                        paused,
                    )? {
                        self.player.gamepads.reset();
                        self.player.scripted_gamepads.reset();
                    }
                }
            } else {
                self.player.gamepads.reset();
            }
        }
        if !self.player.is_async_sim_active() {
            self.player.gamepads.feedback(
                self.player.runtime.engine().world(),
                !self.player.audio_paused(),
            );
            if self.script.is_none() {
                self.player.poll_hot_reload(now)?;
            }
            self.player.poll_resources()?;
        }
        if self.player.pending.is_some() {
            self.reset_clock(now);
            if self.start.elapsed() > Duration::from_secs(60) && self.script.is_some() {
                return Err("Native resource admission timed out".into());
            }
            if self.player.visible && !matches!(self.player.pending, Some(PendingAdmission::Active))
            {
                self.player.draw()?;
                self.frames += 1;
            }
            return Ok(false);
        }
        let mut finished = false;
        if self.script.is_some() {
            let operation = self
                .script
                .as_ref()
                .and_then(|script| script.get(self.script_index))
                .cloned();
            // The OS may initially report an occluded/not-yet-drawable surface.
            // Evidence must wait for an actual presentation before running a
            // fast tape, rather than exiting successfully without any GPU frames.
            if now >= self.next_script
                && self.player.renderer.frame_count() > 0
                && let Some(operation) = operation
            {
                self.next_script = now + Duration::from_millis(20);
                // Script input/control errors always fail acceptance evidence.
                self.script_operation(operation, window)?;
                self.script_index += 1;
            }
            if self
                .script
                .as_ref()
                .is_some_and(|script| self.script_index == script.len())
            {
                let completed = self.completed_at.get_or_insert(now);
                finished = now.duration_since(*completed) > Duration::from_millis(150);
            }
            if self.start.elapsed() > Duration::from_secs(60) {
                return Err("Native script timed out".into());
            }
        } else if self.player.is_async_sim_active() {
            if self.player.focused && self.player.visible {
                self.accumulator += now.duration_since(self.last);
                self.max_backlog_seconds =
                    self.max_backlog_seconds.max(self.accumulator.as_secs_f64());
                let dt = Duration::from_secs_f64(FIXED_DT);
                let mut ticks = 0u32;
                while ticks < 8 && self.accumulator >= dt {
                    self.accumulator -= dt;
                    ticks += 1;
                }
                self.player.step_async(ticks)?;
            }
        } else if (self.player.focused && self.player.visible) || self.player.is_coop() {
            self.accumulator += now.duration_since(self.last);
            self.max_backlog_seconds = self.max_backlog_seconds.max(self.accumulator.as_secs_f64());
            let dt = Duration::from_secs_f64(FIXED_DT);
            // Ordinary OS stalls/window dragging must not close a game. Retain
            // elapsed time, but let queued input/window events run between batches.
            for _ in 0..8 {
                if self.accumulator < dt {
                    break;
                }
                self.player.step(false, None, Vec::new())?;
                self.accumulator -= dt;
                if self.player.host_requests.quit {
                    return Ok(true);
                }
                if self.player.pending.is_some() {
                    self.reset_clock(now);
                    break;
                }
            }
        }
        self.last = now;
        if let Some([x, y]) = self.player.ui.ime_position() {
            window.set_ime_position(tao::dpi::LogicalPosition::new(f64::from(x), f64::from(y)));
        }
        if self.player.visible && !matches!(self.player.pending, Some(PendingAdmission::Active)) {
            let fixed_step_only = self.options.fixed_step_only || self.script.is_some();
            self.player.presentation_alpha = compute_alpha(
                self.accumulator,
                FIXED_DT,
                fixed_step_only,
                self.player.paused(),
            );
            if self.player.is_coop() {
                let elapsed = self.accumulator.as_secs_f32().clamp(0.0, 0.25);
                self.player.runtime.set_coop_render_elapsed(elapsed)?;
            }
            self.player.draw()?;
            self.frames += 1;
        }
        Ok(finished)
    }

    pub(super) fn finish(&mut self, mut failure: Option<String>) -> i32 {
        if let Err(error) = self.player.deactivate_async_sim() {
            eprintln!("Native player async sim shutdown: {error}");
            if failure.is_none() {
                failure = Some(error);
            }
        }
        self.player.pipelined_frames.close();
        self.player.persist_pipeline_cache();
        if let Some(runtime) = self.player.runtime.as_ref()
            && runtime.is_coop()
            && let Err(error) = self.player.runtime.disconnect_coop()
        {
            eprintln!("Native player co-op disconnect: {error}");
        }
        if failure.is_none()
            && self
                .script
                .as_ref()
                .is_some_and(|script| self.script_index < script.len())
        {
            failure = Some("Window closed before native script completed".into());
        }
        if let Some(path) = &self.options.report {
            let report = json!({
                "passed":failure.is_none(), "error":failure, "runtime":"native", "app_id":self.player.app_id,
                "frames":self.frames, "presented_frames":self.player.renderer.as_ref().map_or(0, SceneRenderer::frame_count),
                "device_recoveries":self.player.device_recoveries,
                "renderer":self.player.renderer.as_ref().and_then(|r| serde_json::from_str::<Value>(&r.capabilities_json()).ok()).unwrap_or(Value::Null),
                "frame_time_stats":frame_time_stats_json(&self.player.perf_overlay, self.player.renderer.as_ref().map(|r| present_mode_label(r.present_mode()))),
                "ui":NativeUi::capabilities(), "ui_stats":self.player.ui.stats(), "audio":self.player.audio.stats(), "trace":self.player.trace,
                "trace_bytes":self.player.trace_bytes, "trace_truncated":self.player.trace_truncated,
                "paused":self.player.paused(), "host_pause_fallback":self.player.runtime.as_ref().is_some_and(|rt| rt.engine().player_controls().is_none()),
                "controllers":{"backend":"gilrs","initialized":true,"hardware_tested":false,"connected":self.player.gamepads.connections(),"last_output_error":self.player.gamepads.last_output_error,"rumble_platform_supported":cfg!(target_os = "windows")},
                "physical_key_events":self.player.physical_keys, "physical_mouse_events":self.player.physical_clicks,
                "rejected_save_controls":self.player.rejected_save_controls, "last_save_error":self.player.last_save_error,
                "host_requests":self.player.host_requests,
                "max_backlog_seconds":self.max_backlog_seconds,
                "pointer_locked":self.player.pointer_locked,
                "window":window_report(&self.player),
                "pointer_lock_acquisitions":self.pointer_lock_acquisitions,
                "pointer_lock_releases":self.pointer_lock_releases,
                "resources":self.player.resources.ledger.status(),
                "resource_loads":self.player.resources.loads,
                "page_loading":self.player.pages.status(),
                "max_resource_upload_ms":self.player.resources.max_upload_ms,
                "resource_uploads":{
                    "turns":self.player.resources.upload_turns,
                    "bytes":self.player.resources.upload_bytes,
                    "max_bytes_per_turn":self.player.resources.max_upload_bytes,
                    "byte_budget":2 * 1024 * 1024,
                    "soft_time_budget_ms":2,
                    "max_transfer_ms":self.player.resources.max_transfer_ms,
                    "cancelled":self.player.resources.cancelled_uploads,
                },
                "elapsed_seconds":self.start.elapsed().as_secs_f64(), "final":self.player.runtime.as_ref().and_then(|rt| rt.observation().ok()),
            });
            if let Err(error) = write_report(path, &report) {
                failure = Some(error);
            }
        }
        if let Some(error) = &failure {
            eprintln!("Native player: {error}");
        }
        i32::from(failure.is_some())
    }
}

/// The window the OS gave next to the render surface it presents, so a proof can tell a
/// window the display constrained from the surface it asked for.
pub(super) fn window_report(player: &Player) -> Value {
    let inner = player.window.inner_size();
    let mapping = player
        .renderer
        .as_ref()
        .and_then(|r| serde_json::from_str::<Value>(&r.viewport_mapping_json()).ok())
        .unwrap_or(Value::Null);
    json!({
        "inner_px":[inner.width, inner.height],
        "scale":player.window.scale_factor(),
        "surface_px":mapping["surface"],
        "pinned_surface":player.pinned_surface,
        "fullscreen":player.window.fullscreen().is_some(),
        "present_mode":player.renderer.as_ref().map(|r| present_mode_label(r.present_mode())),
        "ui_overlay_uploads":player.renderer.as_ref().map_or(0, SceneRenderer::ui_overlay_uploads),
        "ui_upload_telemetry":player.ui_upload.telemetry(),
        "interpolation_telemetry":player.interpolator.telemetry(),
        "pipelined_frame_stats":player.pipelined_frames.stats(),
        "frame_stats":player.renderer.as_ref().map(SceneRenderer::frame_stats),
        "desktop_perf":{
            "z_prepass":player.renderer.as_ref().is_some_and(SceneRenderer::depth_prepass_enabled),
            "hi_z_occlusion":player.renderer.as_ref().is_some_and(SceneRenderer::hi_z_occlusion_enabled),
            "tiled_lighting":player.renderer.as_ref().is_some_and(SceneRenderer::tiled_lighting_enabled),
            "dynamic_resolution":player.renderer.as_ref().is_some_and(|r| r.dynamic_resolution_stats().enabled),
            "drs_scale":player.renderer.as_ref().map_or(1.0_f32, SceneRenderer::dynamic_resolution_scale),
            "pipeline_cache":player.pipeline_cache.telemetry(player.renderer.as_ref()),
            "async_sim":async_sim_telemetry_json(
                player.desktop_perf.async_sim,
                player.is_async_sim_active() || player.async_sim_was_active,
                player.combined_async_sim_stats(),
            ),
        },
        "monitor":player.window.current_monitor().map(|monitor| {
            let size = monitor.size();
            json!({"size_px":[size.width, size.height], "scale":monitor.scale_factor()})
        }),
    })
}

#[cfg(test)]
pub(super) fn window_title(app_name: &str, paused: bool, error: Option<&str>) -> String {
    window_title_for_controls(app_name, paused, false, error)
}

pub(super) fn window_title_for_controls(
    app_name: &str,
    paused: bool,
    game_owns_escape: bool,
    error: Option<&str>,
) -> String {
    let status = if paused { "Paused · " } else { "" };
    let mut title = if game_owns_escape && !paused {
        format!("{app_name} — {status}F5 Save · F9 Load")
    } else {
        let escape = if paused { "Resume" } else { "Pause" };
        format!("{app_name} — {status}F5 Save · F9 Load · Esc {escape}")
    };
    if let Some(error) = error {
        title.push_str(" — ");
        title.push_str(error);
    }
    title
}
