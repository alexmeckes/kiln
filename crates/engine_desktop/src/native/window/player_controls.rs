//! Player control actions, save/load, hot-reload, input, resize, recovery, and frame draw.
use super::*;

/// Select the frame-time measurement fed into Dynamic Resolution Scaling:
/// prefer resolved GPU timestamp total time when supported and `> 0.0`,
/// otherwise fall back to CPU frame-to-frame elapsed milliseconds.
pub(super) fn select_drs_frame_time_ms(
    gpu_timings: &engine_render::GpuPassTimings,
    cpu_frame_ms: Option<f64>,
) -> Option<f32> {
    if gpu_timings.supported && gpu_timings.total_ms.is_finite() && gpu_timings.total_ms > 0.0 {
        Some(gpu_timings.total_ms)
    } else if let Some(ms) = cpu_frame_ms
        && ms.is_finite()
        && ms > 0.0
        && ms < 5000.0
    {
        Some(ms as f32)
    } else {
        None
    }
}

impl Player {
    pub(super) fn control(&mut self, op: &Operation, record: bool) -> Result<()> {
        if self.pending.is_some() {
            return Err("Resource admission is still pending".into());
        }
        if let Operation::Pause { paused } = op
            && let Some(session) = self.async_sim.as_mut()
        {
            if !paused {
                self.page_suspended = false;
            }
            session.set_paused(*paused);
            self.host_paused = *paused && !session.has_player_controls;
            self.reset_capture();
            return Ok(());
        }
        let was_async = self.is_async_sim_active();
        if was_async {
            self.deactivate_async_sim()?;
        }
        match op {
            Operation::PageCenters {
                tiles,
                terrain,
                cancel,
            } => {
                if tiles.len() + terrain.len() > 8 {
                    return Err("Script page-center batch exceeds eight owners".into());
                }
                let PlayerRuntime::Scene(scene) = &mut *self.runtime else {
                    return Err("Page-center script requires a scene fixture".into());
                };
                *scene.engine_mut() = scene.engine().edited_candidate(|world| {
                    for (owner, center) in tiles {
                        engine_features::request_chunk_center(world, owner, *center)?;
                    }
                    for (owner, center) in terrain {
                        engine_features::terrain::stream::request_center(world, owner, *center)?;
                    }
                    Ok(())
                })?;
                if engine_features::needs_chunk_pages(self.runtime.engine().world())? {
                    self.begin_active_pages()?;
                }
                if record {
                    self.pending_record = Some(PendingRecord {
                        operation: json!(op),
                        trace_override: None,
                        paths: Vec::new(),
                    });
                }
                if *cancel {
                    if self.pending.is_some() {
                        self.advance_pages()?;
                    }
                    self.cancel_admission()?;
                } else if self.pending.is_none()
                    && let Some(pending_record) = self.pending_record.take()
                {
                    self.record_with(pending_record)?;
                }
            }
            Operation::TerrainEdit { entity, brushes } => {
                let PlayerRuntime::Scene(scene) = &mut *self.runtime else {
                    return Err("Terrain-edit script requires a scene fixture".into());
                };
                *scene.engine_mut() = scene.engine().edited_candidate(|world| {
                    let revision = world
                        .get::<engine_core::Terrain>(entity)
                        .ok_or("Missing terrain edit target")?
                        .0
                        .source_hash()?;
                    engine_features::terrain::deform(world, entity, &revision, brushes)?;
                    Ok(())
                })?;
                if record {
                    self.record(json!(op))?;
                }
            }
            Operation::Travel { transition, cancel } => {
                let PlayerRuntime::World(world) = &mut *self.runtime else {
                    return Err("Travel requires a world".into());
                };
                world
                    .prepare_transition(transition, world.status().epoch)
                    .map_err(|error| error.to_string())?;
                self.activate_pending_world()?;
                self.resources.start(&mut self.renderer, &mut self.audio)?;
                if *cancel {
                    self.cancel_admission()?;
                }
                if record {
                    let operation = json!({"op":"travel","transition":transition,"cancel":cancel});
                    if *cancel {
                        self.record(operation)?;
                    } else {
                        self.pending_record = Some(PendingRecord {
                            operation,
                            trace_override: None,
                            paths: Vec::new(),
                        });
                    }
                }
            }
            Operation::Pause { paused } => {
                if self.runtime.is_coop() {
                    return Err(
                        "Local pause is disabled during an authoritative co-op session".into(),
                    );
                }
                if !paused {
                    self.page_suspended = false;
                }
                self.runtime.pause(*paused)?;
                if self.runtime.engine().player_controls().is_none() {
                    self.host_paused = *paused;
                } else {
                    self.host_paused = false;
                }
                self.reset_capture();
                self.sync_audio()?;
                if record {
                    self.record(json!({"op":"pause","paused":paused}))?;
                }
            }
            Operation::Save => {
                if self.runtime.is_coop() {
                    return Err(
                        "Offline saves are disabled during an authoritative co-op session".into(),
                    );
                }
                self.reset_capture();
                self.runtime.validate_full()?;
                self.runtime.write_slot(&self.store, &self.app_id)?;
                if record {
                    self.record(json!({"op":"save"}))?;
                }
                if was_async {
                    self.activate_async_sim_if_eligible(self.strict_trace)?;
                }
            }
            Operation::Load => {
                self.prepare_load(record)?;
            }
            _ => return Err("Not a host control".into()),
        }
        Ok(())
    }

    pub(super) fn prepare_load(&mut self, record: bool) -> Result<()> {
        if self.runtime.is_coop() {
            return Err(
                "Offline save loading is disabled during an authoritative co-op session".into(),
            );
        }
        if self.pending.is_some() {
            return Err("Resource admission is still pending".into());
        }
        let policy = self.runtime.engine().validation_policy();
        let mut candidate = self.runtime.read_slot(&self.store, &self.app_id)?;
        if matches!(candidate, PlayerRuntime::Scene(_)) {
            candidate.set_validation_policy(policy)?;
        }
        candidate.pause(true)?;
        self.resources.release("warm");
        self.resources
            .own_engine("candidate", candidate.engine(), &self.renderer)?;
        if let Err(error) = self
            .resources
            .own_initial_audio("candidate", candidate.engine())
        {
            self.resources.release("candidate");
            return Err(error);
        }
        self.pending = Some(PendingAdmission::Load(candidate, record));
        self.sync_audio()
    }

    pub(super) fn publish_load(
        &mut self,
        candidate: PlayerRuntime,
        devices: PreparedDevices,
        record: bool,
    ) -> Result<()> {
        if self.runtime.is_coop() {
            return Err(
                "Offline save loading is disabled during an authoritative co-op session".into(),
            );
        }
        // The fallback camera is a host observation, not checkpoint state. Do
        // not fit it to moving/falling bodies when restoring the current scene.
        // Authored and follow cameras remain authoritative on every draw.
        let camera =
            if self.runtime.engine().world().scene_id() == candidate.engine().world().scene_id() {
                CameraPlacement::Preserve
            } else {
                CameraPlacement::FrameScene
            };
        self.runtime.replace(candidate);
        self.runtime_ui_generation = self.runtime_ui_generation.wrapping_add(1);
        self.host_paused = self.runtime.engine().player_controls().is_none();
        self.accept_devices(devices, camera)?;
        if record {
            self.record(json!({"op":"load"}))?;
        }
        Ok(())
    }

    pub(super) fn record_hot_reload_failure(&mut self, error: &str) {
        let message = if let Some(reloader) = &mut self.hot_reloader {
            reloader.record_failure(error)
        } else {
            error.chars().take(160).collect()
        };
        self.last_save_error = Some(format!("Hot-reload failed: {message}"));
    }

    pub(super) fn begin_hot_reload(
        &mut self,
        scene_result: Result<engine_model::Scene>,
    ) -> Result<()> {
        if self.pending.is_some() {
            return Ok(());
        }
        let candidate = match scene_result.and_then(|mut scene| {
            engine_features::rig::hydrate_scene_rig_clips(&mut scene, |id| {
                self.resources
                    .read_rig_payload(id)
                    .map(|bytes| bytes.to_vec())
            })?;
            self.runtime.hot_reload_candidate(scene)
        }) {
            Ok(candidate) => candidate,
            Err(error) => {
                self.record_hot_reload_failure(&error);
                return Ok(());
            }
        };
        if let Err(error) = self
            .resources
            .own_engine("candidate", candidate.engine(), &self.renderer)
            .and_then(|()| {
                self.resources
                    .own_initial_audio("candidate", candidate.engine())
            })
        {
            self.resources.release("candidate");
            self.record_hot_reload_failure(&error);
            return Ok(());
        }
        self.resources.release("warm");
        self.pending = Some(PendingAdmission::HotReload(candidate));
        self.resources.start(&mut self.renderer, &mut self.audio)?;
        Ok(())
    }

    pub(super) fn poll_hot_reload(&mut self, now: Instant) -> Result<()> {
        if self.pending.is_some() {
            return Ok(());
        }
        let changed = self
            .hot_reloader
            .as_mut()
            .and_then(|reloader| reloader.poll_if_changed(now));
        if let Some(scene_result) = changed {
            self.begin_hot_reload(scene_result)?;
        }
        Ok(())
    }

    pub(super) fn admit_coop_hot_reload(&mut self) -> Result<()> {
        NativeUi::validate(self.runtime.engine().world())?;
        NativeInput::validate(self.runtime.engine().world())?;
        self.runtime_ui_generation = self.runtime_ui_generation.wrapping_add(1);
        self.coop_camera.reset_tracking();
        self.pixel_fit_stale = true;
        self.particle_trail_cache.clear_retaining_capacity();
        self.last_validated_input_key = None;
        self.last_ui_views_key = None;
        self.last_retained_sync_key = None;
        self.last_pipeline_ready_key = None;
        self.last_scene_camera_key = None;
        self.ui_upload.invalidate();
        self.audio.reset()?;
        self.resources.release("warm");
        self.resources
            .own_engine("active", self.runtime.engine(), &self.renderer)?;
        self.resources
            .own_initial_audio("active", self.runtime.engine())?;
        self.resources.start(&mut self.renderer, &mut self.audio)?;
        if !self.resources.ready("active")? {
            self.pending = Some(PendingAdmission::Active);
        } else {
            self.resources
                .reconcile(&mut self.renderer, &mut self.audio, false)?;
        }
        Ok(())
    }

    pub(super) fn trigger_hot_reload(&mut self) -> Result<()> {
        if self.pending.is_some() {
            return Ok(());
        }
        let Some(reloader) = self.hot_reloader.as_mut() else {
            return Ok(());
        };
        let scene_result = reloader.force_read();
        self.begin_hot_reload(scene_result)
    }

    pub(super) fn toggle_inspector(&mut self) -> Result<()> {
        if !self.inspector.enabled && self.is_async_sim_active() {
            self.deactivate_async_sim()?;
        }
        let opened = self.inspector.toggle(self.runtime.engine());
        if opened {
            self.reset_pointer_device();
        } else {
            self.inspector_quads.clear();
            if self.desktop_perf.async_sim && !self.paused() && self.pending.is_none() {
                self.activate_async_sim_if_eligible(self.strict_trace)?;
            }
        }
        Ok(())
    }

    fn pointer_to_inspector_px(&self) -> [f32; 2] {
        let sx = (self.size[0].max(1)) as f32;
        let sy = (self.size[1].max(1)) as f32;
        let ov_w = (self.inspector_overlay_size[0].max(1)) as f32;
        let ov_h = (self.inspector_overlay_size[1].max(1)) as f32;
        [self.pointer[0] * (ov_w / sx), self.pointer[1] * (ov_h / sy)]
    }

    fn pointer_normalized(&self) -> Option<[f32; 2]> {
        let w = self.size[0] as f32;
        let h = self.size[1] as f32;
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        let nx = self.pointer[0] / w;
        let ny = self.pointer[1] / h;
        (nx.is_finite() && ny.is_finite() && (0.0..1.0).contains(&nx) && (0.0..1.0).contains(&ny))
            .then_some([nx, ny])
    }

    fn pointer_ray_tuple(&self) -> Option<([f32; 3], [f32; 3])> {
        let [nx, ny] = self.pointer_normalized()?;
        let ray = self.renderer.pointer_ray(nx, ny).ok().flatten()?;
        Some((ray.origin, ray.direction))
    }

    fn apply_inspector_edit(
        &mut self,
        entity_id: &str,
        edit: &inspector::InspectorEdit,
    ) -> Result<()> {
        if self.pending.is_some() {
            self.inspector.set_status("PENDING ADMISSION");
            return Ok(());
        }
        if self.is_async_sim_active() {
            self.deactivate_async_sim()?;
        }
        let PlayerRuntime::Scene(scene) = &mut *self.runtime else {
            let reason = if self.is_coop() {
                "READ-ONLY (CO-OP)"
            } else {
                "READ-ONLY (WORLD)"
            };
            self.inspector.set_status(reason);
            return Ok(());
        };
        match inspector::apply_inspector_edit_to_engine(scene.engine(), entity_id, edit) {
            Ok((updated, status)) => {
                *scene.engine_mut() = updated;
                self.interpolator.snap(scene.engine());
                self.runtime_ui_generation = self.runtime_ui_generation.wrapping_add(1);
                self.last_retained_sync_key = None;
                self.last_scene_camera_key = None;
                self.inspector.observe_world(scene.engine());
                self.inspector.set_status(status);
            }
            Err(error) => {
                self.inspector.set_status(format!("ERR: {error}"));
            }
        }
        Ok(())
    }

    fn execute_inspector_action(&mut self, action: inspector::InspectorAction) -> Result<()> {
        match action {
            inspector::InspectorAction::Consumed => Ok(()),
            inspector::InspectorAction::Close => self.toggle_inspector(),
            inspector::InspectorAction::TogglePause => {
                if self.is_coop() {
                    self.inspector.set_status("PAUSE N/A (CO-OP)");
                    return Ok(());
                }
                let next = !self.paused();
                self.control(&Operation::Pause { paused: next }, false)?;
                self.inspector
                    .set_status(if next { "PAUSED" } else { "PLAYING" });
                Ok(())
            }
            inspector::InspectorAction::SingleStep => {
                if self.is_coop() {
                    self.inspector.set_status("STEP N/A (CO-OP)");
                    return Ok(());
                }
                if self.pending.is_some() {
                    self.inspector.set_status("PENDING ADMISSION");
                    return Ok(());
                }
                if self.is_async_sim_active() {
                    self.deactivate_async_sim()?;
                }
                let has_controls = self.runtime.engine().player_controls().is_some();
                self.host_paused = false;
                if has_controls {
                    self.runtime.pause(false)?;
                }
                let step_result = self.step(false, None, Vec::new());
                if has_controls {
                    let _ = self.runtime.pause(true);
                } else {
                    self.host_paused = true;
                }
                self.sync_audio()?;
                step_result?;
                self.inspector.observe_world(self.runtime.engine());
                self.inspector
                    .set_status(format!("STEP TICK {}", self.runtime.engine().tick()));
                Ok(())
            }
            inspector::InspectorAction::ApplyEdit { entity_id, edit } => {
                self.apply_inspector_edit(&entity_id, &edit)
            }
            inspector::InspectorAction::ReloadScript { entity_id } => {
                if self.hot_reloader.is_some() {
                    self.trigger_hot_reload()?;
                    self.inspector.set_status("HOT-RELOAD TRIGGERED");
                    Ok(())
                } else {
                    self.apply_inspector_edit(&entity_id, &inspector::InspectorEdit::ReloadScript)
                }
            }
        }
    }

    pub(super) fn key(&mut self, code: &str, down: bool, repeat: bool) -> Result<()> {
        if code == "AltLeft" {
            self.alt[0] = down;
        }
        if code == "AltRight" {
            self.alt[1] = down;
        }
        if code == "ShiftLeft" {
            self.shift[0] = down;
        }
        if code == "ShiftRight" {
            self.shift[1] = down;
        }
        let alt = self.alt.iter().any(|held| *held);
        let shift = self.shift.iter().any(|held| *held);
        if down && !repeat && alt && code == "Enter" && !self.strict_trace {
            self.toggle_fullscreen();
            return Ok(());
        }
        if down && !repeat && code == "F3" && !self.strict_trace {
            self.perf_overlay.toggle();
            return Ok(());
        }
        if down && !repeat && code == "F4" && !self.strict_trace {
            if self.is_coop() && !shift {
                self.coop_camera.cycle_mode();
            } else {
                self.toggle_inspector()?;
            }
            return Ok(());
        }
        if down && !repeat && code == "F6" && !self.strict_trace && self.hot_reloader.is_some() {
            return self.trigger_hot_reload();
        }
        if self.inspector.enabled
            && !self.strict_trace
            && let Some(action) =
                self.inspector
                    .handle_key(code, down, repeat, shift, alt, self.runtime.engine())
        {
            return self.execute_inspector_action(action);
        }
        let game_owns_escape = self.game_owns_escape();
        if code == "Escape" {
            match escape_priority(down, repeat, self.pending.is_some(), self.paused()) {
                EscapePriority::CancelAdmission => return self.cancel_admission(),
                // Loading pauses the schedule, including modal close callbacks
                // and animations. Resume before UI routing so an open saved
                // modal cannot consume the only native host resume control.
                EscapePriority::Resume => {
                    return self.control(&Operation::Pause { paused: false }, true);
                }
                EscapePriority::Ui => {}
            }
        }
        if code == "Escape" && !game_owns_escape {
            let captured = self.ui.key(code, down, repeat, shift);
            self.input.set_keyboard_captured(self.ui.input_captured());
            if captured {
                return Ok(());
            }
            if down && !repeat {
                self.reset_capture();
            }
        }
        if down && !repeat {
            let control = match code {
                "F5" => Some(Operation::Save),
                "F9" => Some(Operation::Load),
                "Escape" if !game_owns_escape => Some(Operation::Pause {
                    paused: !self.paused(),
                }),
                _ => None,
            };
            if let Some(control) = control {
                return self.control(&control, true);
            }
        }
        let captured = self.ui.key(code, down, repeat, shift);
        self.input.set_keyboard_captured(self.ui.input_captured());
        if !captured || !down {
            self.input.key(code, down, repeat)?;
        }
        Ok(())
    }

    pub(super) fn manual_key(&mut self, code: &str, down: bool, repeat: bool) -> Result<()> {
        let storage_control = down && !repeat && matches!(code, "F5" | "F9");
        let coop_pause_control =
            self.is_coop() && down && !repeat && code == "Escape" && !self.game_owns_escape();
        match self.key(code, down, repeat) {
            Ok(()) => {
                if storage_control {
                    self.last_save_error = None;
                }
                Ok(())
            }
            Err(error) if storage_control || coop_pause_control => self.reject_save_control(&error),
            Err(error) => Err(error),
        }
    }

    pub(super) fn reject_save_control(&mut self, error: &str) -> Result<()> {
        // Invalid/missing saves and filesystem conflicts are user-facing
        // rejections. Keep the active runtime/window and redraw its UI.
        if !matches!(self.pending, Some(PendingAdmission::Active)) {
            self.draw()?;
            self.sync_audio()?;
        }
        let message: String = error
            .chars()
            .filter(|c| !c.is_control())
            .take(180)
            .collect();
        self.rejected_save_controls = self.rejected_save_controls.saturating_add(1);
        self.last_save_error = Some(message);
        eprintln!("Native save control rejected: {error}");
        Ok(())
    }

    pub(super) fn pointer(&mut self, position: [f32; 2]) -> Result<()> {
        if self.pointer_locked {
            return Ok(());
        }
        if position.iter().any(|value| !value.is_finite()) {
            return Err("Native pointer coordinates must be finite".into());
        }
        self.pointer = position;
        self.pointer_seen = true;
        if self.inspector.enabled && !self.strict_trace {
            let pos_px = self.pointer_to_inspector_px();
            if self.inspector.active_drag.is_some() {
                let ray = self.pointer_ray_tuple();
                if let Some((entity_id, edit)) = self.inspector.update_gizmo_drag(pos_px, ray) {
                    self.apply_inspector_edit(&entity_id, &edit)?;
                }
                return Ok(());
            }
            self.inspector.update_hover(pos_px);
            if self.inspector.contains_point(pos_px) || self.inspector.hovered_axis.is_some() {
                return Ok(());
            }
        }
        let motion_available = self.focused && self.visible && !self.ui.pointer_captured();
        if let Some(previous) = self.pointer_motion_origin.filter(|_| motion_available) {
            self.input
                .motion([position[0] - previous[0], position[1] - previous[1]])?;
        }
        self.pointer_motion_origin = motion_available.then_some(position);
        self.ui.pointer_move(position);
        Ok(())
    }

    pub(super) fn button(&mut self, button: u8, down: bool) -> Result<bool> {
        if self.inspector.enabled && !self.strict_trace && button == 0 {
            let pos_px = self.pointer_to_inspector_px();
            if !down {
                if self.inspector.end_gizmo_drag() {
                    return Ok(true);
                }
            } else {
                let shift = self.shift.iter().any(|held| *held);
                if let Some(action) =
                    self.inspector
                        .handle_panel_click(pos_px, self.runtime.engine(), shift)
                {
                    self.execute_inspector_action(action)?;
                    return Ok(true);
                }
                let ray = self.pointer_ray_tuple();
                if self
                    .inspector
                    .try_begin_gizmo_drag(self.runtime.engine(), pos_px, ray)
                    .is_some()
                {
                    return Ok(true);
                }
                if let Some([nx, ny]) = self.pointer_normalized() {
                    let pres = self.runtime.engine().presentation_ref();
                    let renderer_hit = self.renderer.pick(pres, nx, ny);
                    let picked = if !renderer_hit.is_empty() {
                        Some(renderer_hit)
                    } else {
                        ray.and_then(|(ro, rd)| {
                            inspector::ray_pick_entity(pres, ro, rd).map(|hit| hit.entity_id)
                        })
                    };
                    if let Some(entity_id) = picked {
                        self.inspector
                            .select_entity(self.runtime.engine(), &entity_id);
                    } else {
                        self.inspector.set_status("NO ENTITY HIT");
                    }
                    return Ok(true);
                }
            }
        }
        let captured = if button == 0 {
            self.ui.pointer_button(down)
        } else {
            self.ui.modal_active()
        };
        self.input.set_keyboard_captured(self.ui.input_captured());
        if !captured || !down {
            self.input.mouse_button(button, down)?;
        }
        Ok(captured)
    }

    pub(super) fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        let was_available = self.surface_available;
        self.surface_available = width > 0 && height > 0;
        if !self.surface_available {
            return Ok(());
        }
        let size = logical_size(width, height, self.scale)?;
        let changed = size != self.size || !was_available;
        self.size = size;
        self.surface_size = [width.max(1), height.max(1)];
        self.renderer.resize(width, height)?;
        self.renderer
            .set_logical_size([self.size[0] as f32, self.size[1] as f32])?;
        self.ui_upload.invalidate();
        self.last_pipeline_ready_key = None;
        self.last_scene_camera_key = None;
        self.pixel_fit_stale = true;
        // Window systems may repeat their initial size after input has begun.
        // Only a real logical viewport change invalidates pointer/key capture.
        if changed {
            self.reset_capture();
        }
        Ok(())
    }

    pub(super) fn recover_renderer(&mut self) -> Result<()> {
        if self.device_recoveries >= 3 {
            return Err("GPU recovery limit reached (3 losses per launch)".into());
        }
        let was_async = self.is_async_sim_active();
        if was_async {
            self.deactivate_async_sim()?;
        }
        self.device_recoveries += 1;
        let physical = window_surface(&self.window, self.pinned_surface);
        let camera_json = self.renderer.camera_json();
        // Drop the lost swapchain surface before creating a new one: Windows DXGI
        // permits only one active swapchain per HWND.
        drop(self.renderer.take());
        let instance = native_wgpu_instance();
        let surface = instance
            .create_surface(self.window.clone())
            .map_err(|e| e.to_string())?;
        let mut candidate = pollster::block_on(SceneRenderer::create_native_with_pipeline_cache(
            instance,
            surface,
            physical,
            |device, info| self.pipeline_cache.attach_for_renderer(device, info),
        ))?;
        candidate.set_present_mode(requested_present_mode(self.present_mode));
        apply_desktop_perf_config(&mut candidate, self.desktop_perf);
        candidate.set_grid(false);
        candidate.set_gizmos(false);
        candidate.set_camera(&camera_json)?;
        candidate.set_logical_size([self.size[0] as f32, self.size[1] as f32])?;
        self.resources.reconstruct_gpu(&mut candidate)?;
        pollster::block_on(
            candidate.prepare_scene_render_pipeline(self.runtime.engine().presentation_ref())?,
        )?;
        if !matches!(candidate.status(), engine_render::RenderStatus::Ready) {
            return Err("Replacement GPU was lost during admission".into());
        }
        // No runtime, input, audio, UI capture or save object is replaced.
        self.renderer.replace(candidate);
        self.surface_size = physical;
        self.ui_upload.invalidate();
        self.ui.invalidate_gpu_atlas();
        self.gpu_ui = Some(gpu_ui::GpuUiRenderer::for_renderer(&self.renderer));
        self.gpu_ui_active = false;
        self.last_ui_views_key = None;
        self.last_retained_sync_key = None;
        self.last_pipeline_ready_key = None;
        self.last_scene_camera_key = None;
        self.pixel_fit_stale = true;
        self.recovery_clock_reset = true;
        if was_async {
            self.activate_async_sim_if_eligible(self.strict_trace)?;
        }
        Ok(())
    }

    pub(super) fn cached_ui_device(&self) -> engine_features::UiLayoutDevice {
        PixelFit::device(
            self.pixel_fit,
            self.pinned_surface.unwrap_or(self.surface_size),
            self.scale as f32,
        )
    }

    pub(super) fn draw(&mut self) -> Result<()> {
        if self.async_sim.is_some() {
            return self.draw_async();
        }
        if matches!(
            self.renderer.status(),
            engine_render::RenderStatus::Lost { .. }
        ) {
            self.recover_renderer()?;
        }
        let engine = self.runtime.engine();
        let world = engine.world();
        let coop_presentation = self.runtime.coop_presentation();
        let coop_snaps = coop_presentation.map_or(0, |coop| coop.status().snaps);
        let ui_world_key =
            self.ui_world_key
                .compute(engine, self.runtime_ui_generation, coop_snaps);
        let input_validation_key = (
            self.runtime_ui_generation,
            world.world_instance_id(),
            world.world_swap_epoch(),
            world.topology_epoch(),
            world.input_map_epoch(),
        );
        if self.last_validated_input_key != Some(input_validation_key) {
            NativeInput::validate(world)?;
            self.last_validated_input_key = Some(input_validation_key);
        }
        let device = self.cached_ui_device();
        let overlay_surface = device.surface;
        let has_anchors = world.has_component_type::<engine_features::UiWorldAnchor>();
        let (coop_entities, coop_matrices, mut camera) = if let Some(coop) = coop_presentation {
            let camera = coop.camera(engine, self.presentation_alpha)?;
            if has_anchors {
                let sample = coop.sample(engine, self.presentation_alpha, true)?;
                (
                    Some(std::borrow::Cow::Owned(sample.entities)),
                    sample.matrices,
                    camera,
                )
            } else {
                // Borrow `engine.presentation_ref()` directly with zero allocation whenever
                // no co-op interpolation bracket or remote smoothing history is active.
                let entities = coop.entities_cow(engine, self.presentation_alpha)?;
                (Some(entities), None, camera)
            }
        } else {
            let camera = self
                .interpolator
                .sample_camera(engine, self.presentation_alpha)?;
            (None, None, camera)
        };
        let sprite_bracket = if let Some(coop) = coop_presentation {
            coop.sprite_batches_bracket(engine, self.presentation_alpha)?
        } else {
            self.interpolator
                .sprite_batches_bracket(engine, self.presentation_alpha)?
        };
        let (entities, local_matrices, interp_used, interp_dirty): (
            &[engine_core::RenderEntity],
            Option<engine_runtime::presentation::PresentationMatrices>,
            bool,
            Option<&[usize]>,
        ) = if let Some(sampled) = coop_entities.as_deref() {
            (sampled, None, false, None)
        } else {
            self.interpolator.sample_entities_with_matrices_and_dirty(
                engine,
                self.presentation_alpha,
                has_anchors,
            )?
        };
        if let Some(local_peer) = self.runtime.coop_peer() {
            camera = self.coop_camera.resolve_for_world(
                engine.world(),
                Some(entities),
                local_peer,
                camera.as_ref(),
            )?;
        }
        let retained_topology_epoch = world.topology_epoch();
        let pres_rev = engine.presentation_revision();
        let pipeline_ready_key = (
            world.world_instance_id(),
            world.world_swap_epoch(),
            retained_topology_epoch,
            pres_rev,
            self.surface_size,
        );
        let can_cache_camera = coop_entities.is_none() && !(camera.is_none() && interp_used);
        if !can_cache_camera
            || self.last_scene_camera_key.as_ref() != Some(&(pipeline_ready_key, camera.clone()))
        {
            self.renderer.set_scene_camera(entities, camera.clone());
            self.last_scene_camera_key = can_cache_camera.then_some((pipeline_ready_key, camera));
        }
        let projections = if has_anchors {
            let matrices_ref = coop_matrices.as_ref().or(local_matrices.as_ref());
            world_ui_projections(&self.renderer, engine, matrices_ref)?
        } else {
            Default::default()
        };
        self.ui.set_device(Some(device));
        let cpu_frame_ms = self.perf_overlay.observe_presented_frame(Instant::now());
        let gpu_stats = self.renderer.gpu_frame_stats();
        self.perf_overlay.observe_gpu_stats(gpu_stats);
        if self.desktop_perf.dynamic_resolution
            && let Some(frame_ms) = select_drs_frame_time_ms(&gpu_stats.pass_timings, cpu_frame_ms)
        {
            self.renderer.record_frame_time_ms(frame_ms);
        }
        let mut handled_by_gpu_ui = false;
        if self.gpu_ui.is_some() {
            let draw_list = self.ui.emit_gpu_draw_list_cached(
                engine.world(),
                self.size[0],
                self.size[1],
                &self.resources.ui_images,
                &projections,
                Some(ui_world_key),
            )?;
            if draw_list.eligible {
                let ui_views_key = (draw_list.paint_key, (self.scale as f32).to_bits());
                if self.last_ui_views_key != Some(ui_views_key) {
                    self.renderer
                        .set_ui_views(draw_list.layout.view_surfaces(self.scale as f32)?)?;
                    self.last_ui_views_key = Some(ui_views_key);
                }
                let has_perf_overlay = if self.perf_overlay.enabled {
                    let stats = self.renderer.frame_stats();
                    let drs_scale = self
                        .desktop_perf
                        .dynamic_resolution
                        .then(|| self.renderer.dynamic_resolution_scale());
                    let tick_summary = self.runtime.tick_timing_summary();
                    let hud_viewport = [draw_list.width, draw_list.height];
                    let ready = self.perf_hud.prepare_into(
                        hud_viewport,
                        &self.perf_overlay,
                        engine.presentation_ref().len(),
                        PerfHudStats {
                            frame: Some(stats),
                            gpu_stats: Some(gpu_stats),
                            gpu_timings: None,
                            drs_scale,
                            tick_timing: (tick_summary.sample_count > 0).then_some(tick_summary),
                            async_sim: None,
                            coop: self.runtime.coop_stats(),
                            udp_coop: self.runtime.udp_coop_stats(),
                            coop_camera: self.runtime.is_coop().then(|| self.coop_camera.hud_tag()),
                            hot_reload: self.hot_reloader.as_ref().map(SceneHotReloader::stats),
                        },
                    );
                    if ready {
                        self.perf_hud.emit_gpu_quads(
                            hud_viewport,
                            &self.perf_overlay,
                            1,
                            &mut self.perf_hud_quads,
                        );
                        !self.perf_hud_quads.is_empty()
                    } else {
                        self.perf_hud_quads.clear();
                        false
                    }
                } else {
                    self.perf_hud_quads.clear();
                    false
                };
                let has_inspector_overlay = if self.inspector.enabled {
                    let overlay_viewport = [draw_list.width, draw_list.height];
                    self.inspector_overlay_size = overlay_viewport;
                    self.inspector.observe_world(engine);
                    let cam_eye = inspector::camera_eye_from_json(&self.renderer.camera_json());
                    let renderer_ref = &self.renderer;
                    self.inspector.update_gizmo_projection(
                        entities,
                        cam_eye,
                        overlay_viewport,
                        |pts| {
                            renderer_ref
                                .project_world_points_slice(pts)
                                .unwrap_or_default()
                        },
                    );
                    let paused = self.host_paused && engine.player_controls().is_none()
                        || (!self.runtime.is_coop()
                            && engine.player_controls().is_some_and(|c| c.paused));
                    let read_only = !matches!(&*self.runtime, PlayerRuntime::Scene(_));
                    self.inspector.emit_gpu_quads(
                        engine,
                        paused,
                        read_only,
                        overlay_viewport,
                        1,
                        &mut self.inspector_quads,
                    );
                    !self.inspector_quads.is_empty()
                } else {
                    self.inspector_quads.clear();
                    false
                };
                if let Some(gpu_ui) = &mut self.gpu_ui {
                    let has_any_overlay = has_perf_overlay || has_inspector_overlay;
                    let stats = if has_any_overlay {
                        let layers: [&[engine_desktop_ui::GpuUiQuad]; 2] = [
                            if has_inspector_overlay {
                                self.inspector_quads.as_slice()
                            } else {
                                &[]
                            },
                            if has_perf_overlay {
                                self.perf_hud_quads.as_slice()
                            } else {
                                &[]
                            },
                        ];
                        gpu_ui.present_with_overlay_layers(
                            &mut self.renderer,
                            &draw_list,
                            &layers,
                            std::slice::from_ref(hud::perf_hud_font_texture()),
                        )?
                    } else {
                        gpu_ui.present(&mut self.renderer, &draw_list)?
                    };
                    self.gpu_ui_active = true;
                    self.ui_upload.record_gpu_ui_frame(
                        stats.quads,
                        stats.atlas_uploads,
                        stats.bytes_uploaded,
                        !draw_list.changed && !has_any_overlay,
                    );
                    handled_by_gpu_ui = true;
                }
            }
        }
        if !handled_by_gpu_ui {
            if self.gpu_ui_active {
                self.ui_upload.invalidate();
                self.gpu_ui_active = false;
            }
            let prev_upload_key = self.ui_upload.last_paint_key();
            let (frame, ui_dirty_rects) = self.ui.render_with_projected_images_cached_dirty(
                engine.world(),
                self.size,
                &self.resources.ui_images,
                &projections,
                ui_world_key,
                prev_upload_key,
            )?;
            let ui_views_key = (frame.paint_key, (self.scale as f32).to_bits());
            if self.last_ui_views_key != Some(ui_views_key) {
                self.renderer
                    .set_ui_views(frame.layout.view_surfaces(self.scale as f32)?)?;
                self.last_ui_views_key = Some(ui_views_key);
            }
            let overlay = frame.surface_overlay(overlay_surface);
            let dirty_hints = (!overlay.oversized && overlay.size == [frame.width, frame.height])
                .then_some(ui_dirty_rects)
                .flatten();
            self.renderer
                .set_ui_overlay_nearest(frame.bitmap_text || overlay.oversized);
            self.ui_upload.record_cpu_fallback_frame();
            if self.perf_overlay.enabled {
                let stats = self.renderer.frame_stats();
                let drs_scale = self
                    .desktop_perf
                    .dynamic_resolution
                    .then(|| self.renderer.dynamic_resolution_scale());
                let tick_summary = self.runtime.tick_timing_summary();
                let ready = self.perf_hud.prepare_into(
                    overlay.size,
                    &self.perf_overlay,
                    engine.presentation_ref().len(),
                    PerfHudStats {
                        frame: Some(stats),
                        gpu_stats: Some(gpu_stats),
                        gpu_timings: None,
                        drs_scale,
                        tick_timing: (tick_summary.sample_count > 0).then_some(tick_summary),
                        async_sim: None,
                        coop: self.runtime.coop_stats(),
                        udp_coop: self.runtime.udp_coop_stats(),
                        coop_camera: self.runtime.is_coop().then(|| self.coop_camera.hud_tag()),
                        hot_reload: self.hot_reloader.as_ref().map(SceneHotReloader::stats),
                    },
                );
                let hud_rect = ready.then(|| self.perf_hud.rect()).flatten();
                let perf_ref = &self.perf_overlay;
                let hud_ref = &self.perf_hud;
                self.ui_upload.upload_with_hints_and_hud(
                    &mut self.renderer,
                    crate::native::ui_upload::UiOverlayUpload {
                        size: overlay.size,
                        base_rgba: &overlay.rgba,
                        base_paint_key: frame.paint_key,
                        base_dirty_hints: dirty_hints,
                        hud_rect,
                    },
                    &mut self.perf_overlay_scratch,
                    |buf, rect| {
                        if ready {
                            hud_ref.stamp_into_region(buf, rect, overlay.size, perf_ref);
                        }
                    },
                )?;
            } else {
                if !self.perf_overlay_scratch.is_empty() {
                    self.perf_overlay_scratch = Vec::new();
                }
                self.ui_upload.upload_with_hints_and_hud(
                    &mut self.renderer,
                    crate::native::ui_upload::UiOverlayUpload {
                        size: overlay.size,
                        base_rgba: &overlay.rgba,
                        base_paint_key: frame.paint_key,
                        base_dirty_hints: dirty_hints,
                        hud_rect: None,
                    },
                    &mut self.perf_overlay_scratch,
                    |_, _| {},
                )?;
            }
        }
        self.input.set_keyboard_captured(self.ui.input_captured());
        let particle_trail_key = {
            let has_pt = world.has_component_type::<engine_features::ParticleEmitter>()
                || world.has_component_type::<engine_features::TrailEmitter>()
                || world.has_component_type::<engine_features::TrailState>();
            let mut h = 0xcbf2_9ce4_8422_2325u64;
            for word in [
                self.runtime_ui_generation,
                world.world_instance_id(),
                world.world_swap_epoch(),
                world.particle_trail_epoch(),
                if has_pt { engine.tick() } else { 0 },
            ] {
                h = (h ^ word).wrapping_mul(0x1000_0000_01b3);
            }
            h
        };
        self.particle_trail_cache.sync(world, particle_trail_key)?;
        let presentation_tick = engine.tick().saturating_sub(1);
        let presentation_alpha = if engine.tick() == 0 {
            0.
        } else {
            self.presentation_alpha
        };
        let presentation_time = (engine.tick() % 60_000_000) as f32 / engine_core::TICK_HZ as f32;
        self.renderer
            .set_presentation_tick(presentation_tick, presentation_alpha)?;
        self.renderer.set_presentation_time(presentation_time)?;
        match sprite_bracket {
            Some(engine_runtime::presentation::SpriteBatchesBracket::Shared(batches)) => {
                self.renderer.set_sprite_batches_shared(batches)?;
            }
            Some(engine_runtime::presentation::SpriteBatchesBracket::Interpolate {
                previous,
                current,
                alpha,
            }) => {
                self.renderer
                    .set_interpolated_sprite_batches_shared(previous, current, alpha)?;
            }
            None => {
                self.renderer.clear_sprite_batches();
            }
        }
        if self.last_pipeline_ready_key != Some(pipeline_ready_key) {
            if !self
                .renderer
                .render_pipeline_ready(engine.presentation_ref())
            {
                pollster::block_on(
                    self.renderer
                        .prepare_scene_render_pipeline(engine.presentation_ref())?,
                )?;
                self.pixel_fit_stale = true;
            }
            self.last_pipeline_ready_key = Some(pipeline_ready_key);
        }
        let presented = self.renderer.frame_count();
        let retained_world_epoch = {
            let mut h = 0xcbf2_9ce4_8422_2325u64;
            for word in [
                world.world_instance_id(),
                world.world_swap_epoch(),
                world.presentation_reset_epoch(),
            ] {
                h = (h ^ word).wrapping_mul(0x0000_0100_0000_01b3);
            }
            h
        };
        let current_sync_key = (
            world.world_instance_id(),
            world.world_swap_epoch(),
            retained_topology_epoch,
        );
        let retained_dirty_indices: Option<&[usize]> = if coop_entities.is_some() {
            None
        } else if self.last_retained_sync_key == Some(current_sync_key) {
            interp_dirty
        } else {
            None
        };
        let result = self.renderer.draw_entities_with_trails_hint(
            retained_world_epoch,
            retained_topology_epoch,
            entities,
            retained_dirty_indices,
            self.particle_trail_cache.particles(),
            self.particle_trail_cache.trails(),
        );
        if result.is_ok() {
            self.last_retained_sync_key = Some(current_sync_key);
        } else {
            self.last_retained_sync_key = None;
            self.last_pipeline_ready_key = None;
            self.last_scene_camera_key = None;
        }
        if pixel_fit_refresh_due(
            self.pixel_fit_stale,
            result.is_ok(),
            presented,
            self.renderer.frame_count(),
        ) {
            self.pixel_fit_stale = false;
            self.pixel_fit = renderer_pixel_fit(&self.renderer);
        }
        if result.is_err()
            && matches!(
                self.renderer.status(),
                engine_render::RenderStatus::Lost { .. }
            )
        {
            self.recover_renderer()?;
            return self.draw();
        }
        result
    }

    fn draw_async(&mut self) -> Result<()> {
        if matches!(
            self.renderer.status(),
            engine_render::RenderStatus::Lost { .. }
        ) {
            self.recover_renderer()?;
        }
        let (frame_snapshot, async_stats) = {
            let Some(session) = self.async_sim.as_mut() else {
                return Ok(());
            };
            if let Some(error) = session.driver.last_error() {
                return Err(error);
            }
            let _ = session.consume_latest_frame();
            let stats = session.driver.stats();
            let frame = session
                .active_frame
                .take()
                .ok_or("Async simulation session missing active frame snapshot")?;
            (frame, stats)
        };

        let cpu_frame_ms = self.perf_overlay.observe_presented_frame(Instant::now());
        let gpu_stats = self.renderer.gpu_frame_stats();
        self.perf_overlay.observe_gpu_stats(gpu_stats);
        if self.desktop_perf.dynamic_resolution
            && let Some(frame_ms) = select_drs_frame_time_ms(&gpu_stats.pass_timings, cpu_frame_ms)
        {
            self.renderer.record_frame_time_ms(frame_ms);
        }
        let overlay_surface = self.cached_ui_device().surface;
        if self.perf_overlay.enabled {
            let stats = self.renderer.frame_stats();
            let drs_scale = self
                .desktop_perf
                .dynamic_resolution
                .then(|| self.renderer.dynamic_resolution_scale());
            let ready = self.perf_hud.prepare_into(
                overlay_surface,
                &self.perf_overlay,
                frame_snapshot.entities.len(),
                PerfHudStats {
                    frame: Some(stats),
                    gpu_stats: Some(gpu_stats),
                    gpu_timings: None,
                    drs_scale,
                    tick_timing: None,
                    async_sim: Some(async_stats),
                    coop: None,
                    udp_coop: None,
                    coop_camera: None,
                    hot_reload: None,
                },
            );
            let hud_rect = ready.then(|| self.perf_hud.rect()).flatten();
            let byte_len = (overlay_surface[0] as usize)
                .saturating_mul(overlay_surface[1] as usize)
                .saturating_mul(4);
            if self.async_sim_overlay_rgba.len() != byte_len {
                self.async_sim_overlay_rgba.clear();
                self.async_sim_overlay_rgba.resize(byte_len, 0);
            }
            let perf_ref = &self.perf_overlay;
            let hud_ref = &self.perf_hud;
            let upload_result = self.ui_upload.upload_with_hints_and_hud(
                &mut self.renderer,
                crate::native::ui_upload::UiOverlayUpload {
                    size: overlay_surface,
                    base_rgba: &self.async_sim_overlay_rgba,
                    base_paint_key: [0u8; 32],
                    base_dirty_hints: None,
                    hud_rect,
                },
                &mut self.perf_overlay_scratch,
                |buf, rect| {
                    if ready {
                        hud_ref.stamp_into_region(buf, rect, overlay_surface, perf_ref);
                    }
                },
            );
            if let Err(error) = upload_result {
                if let Some(session) = self.async_sim.as_mut() {
                    session.active_frame = Some(frame_snapshot);
                }
                return Err(error);
            }
        } else if !self.perf_overlay_scratch.is_empty() {
            self.perf_overlay_scratch = Vec::new();
        }

        let setup_result = (|| -> Result<()> {
            self.last_pipeline_ready_key = None;
            self.last_scene_camera_key = None;
            self.renderer
                .set_scene_camera(&frame_snapshot.entities, frame_snapshot.camera.clone());
            self.renderer
                .set_presentation_tick(frame_snapshot.tick, frame_snapshot.presentation_alpha)?;
            self.renderer
                .set_presentation_time(frame_snapshot.presentation_time)?;
            if let Some(batches) = &frame_snapshot.sprite_batches {
                self.renderer.set_sprite_batches_shared(batches.clone())?;
            } else {
                self.renderer.clear_sprite_batches();
            }
            if !self
                .renderer
                .render_pipeline_ready(&frame_snapshot.entities)
            {
                pollster::block_on(
                    self.renderer
                        .prepare_scene_render_pipeline(&frame_snapshot.entities)?,
                )?;
                self.pixel_fit_stale = true;
            }
            Ok(())
        })();
        if let Err(err) = setup_result {
            if let Some(session) = self.async_sim.as_mut() {
                session.active_frame = Some(frame_snapshot);
            }
            return Err(err);
        }

        let presented = self.renderer.frame_count();
        let result = self.renderer.draw_entities_with_trails(
            &frame_snapshot.entities,
            &frame_snapshot.particles,
            &frame_snapshot.trails,
        );
        if let Some(session) = self.async_sim.as_mut() {
            session.active_frame = Some(frame_snapshot);
        }
        if pixel_fit_refresh_due(
            self.pixel_fit_stale,
            result.is_ok(),
            presented,
            self.renderer.frame_count(),
        ) {
            self.pixel_fit_stale = false;
            self.pixel_fit = renderer_pixel_fit(&self.renderer);
        }
        if result.is_err()
            && matches!(
                self.renderer.status(),
                engine_render::RenderStatus::Lost { .. }
            )
        {
            self.recover_renderer()?;
            return self.draw();
        }
        result
    }
}
