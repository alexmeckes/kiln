//! Player world stepping, pending scene admission, resource warming, and chunk paging.
use super::*;

impl Player {
    pub(super) fn is_coop(&self) -> bool {
        self.runtime.as_ref().is_some_and(PlayerRuntime::is_coop)
    }

    pub(super) fn is_async_sim_active(&self) -> bool {
        self.async_sim.is_some()
    }

    pub(super) fn combined_async_sim_stats(&self) -> AsyncSimStats {
        let mut combined = self.async_sim_retired_stats;
        if let Some(session) = &self.async_sim {
            let live = session.driver.stats();
            combined.ticks_stepped = combined.ticks_stepped.saturating_add(live.ticks_stepped);
            combined.frames_published = combined
                .frames_published
                .saturating_add(live.frames_published);
            combined.frames_consumed = combined
                .frames_consumed
                .saturating_add(live.frames_consumed);
            combined.dropped_stale_frames = combined
                .dropped_stale_frames
                .saturating_add(live.dropped_stale_frames);
            combined.buffer_reuses = combined.buffer_reuses.saturating_add(live.buffer_reuses);
            combined.running = live.running;
        }
        combined
    }

    pub(super) fn activate_async_sim_if_eligible(&mut self, scripted: bool) -> Result<()> {
        if self.async_sim.is_some() || self.pending.is_some() {
            return Ok(());
        }
        let Some(rt) = self.runtime.as_ref() else {
            return Ok(());
        };
        let is_scene = matches!(rt, PlayerRuntime::Scene(_));
        let needs_pages = if is_scene {
            engine_features::needs_chunk_pages(rt.engine().world())?
        } else {
            false
        };
        if !should_activate_async_sim(
            self.desktop_perf.async_sim,
            is_scene,
            scripted,
            self.hot_reloader.is_some(),
            needs_pages,
        ) {
            return Ok(());
        }
        let Some(PlayerRuntime::Scene(sim)) = self.runtime.take() else {
            return Ok(());
        };
        let session = AsyncSimSession::spawn(sim.into_engine())?;
        self.async_sim = Some(session);
        self.async_sim_was_active = true;
        Ok(())
    }

    pub(super) fn deactivate_async_sim(&mut self) -> Result<()> {
        let Some(session) = self.async_sim.take() else {
            return Ok(());
        };
        let (stats, engine_result) = session.shutdown();
        self.async_sim_retired_stats.ticks_stepped = self
            .async_sim_retired_stats
            .ticks_stepped
            .saturating_add(stats.ticks_stepped);
        self.async_sim_retired_stats.frames_published = self
            .async_sim_retired_stats
            .frames_published
            .saturating_add(stats.frames_published);
        self.async_sim_retired_stats.frames_consumed = self
            .async_sim_retired_stats
            .frames_consumed
            .saturating_add(stats.frames_consumed);
        self.async_sim_retired_stats.dropped_stale_frames = self
            .async_sim_retired_stats
            .dropped_stale_frames
            .saturating_add(stats.dropped_stale_frames);
        self.async_sim_retired_stats.buffer_reuses = self
            .async_sim_retired_stats
            .buffer_reuses
            .saturating_add(stats.buffer_reuses);
        self.async_sim_retired_stats.running = false;
        let engine = engine_result?;
        self.runtime.replace(PlayerRuntime::Scene(Box::new(
            engine_runtime::Simulation::from_engine(engine),
        )));
        self.interpolator.snap(self.runtime.engine());
        self.particle_trail_cache.clear_retaining_capacity();
        Ok(())
    }

    pub(super) fn persist_pipeline_cache(&mut self) {
        let Some(renderer) = self.renderer.as_ref() else {
            return;
        };
        if let Err(error) = self.pipeline_cache.persist_from_renderer(renderer) {
            eprintln!("Native player pipeline cache save: {error}");
        }
    }

    pub(super) fn step_async(&mut self, ticks: u32) -> Result<()> {
        if self.page_suspended {
            return Ok(());
        }
        self.refresh_pointer_world()?;
        self.input.set_modal_captured(self.ui.modal_active());
        let (paused, mapped) = {
            let Some(session) = self.async_sim.as_ref() else {
                return Ok(());
            };
            let paused = session.paused || (self.host_paused && !session.has_player_controls);
            let mapped = self.input.sample_with_maps(
                &session.input_maps,
                session.has_input_contexts,
                engine_core::InputState::default(),
                self.ui.input_captured(),
            )?;
            (paused, mapped)
        };
        if let Some(session) = self.async_sim.as_ref() {
            if paused || ticks == 0 {
                session.driver.send_input(mapped);
            } else {
                session.driver.step_ticks(ticks, mapped);
            }
        }
        Ok(())
    }

    pub(super) fn paused(&self) -> bool {
        if let Some(session) = &self.async_sim {
            return session.paused || (self.host_paused && !session.has_player_controls);
        }
        if self.is_coop() {
            return false;
        }
        self.runtime
            .as_ref()
            .and_then(|rt| rt.engine().player_controls())
            .map_or(self.host_paused, |control| control.paused)
    }

    pub(super) fn audio_paused(&self) -> bool {
        self.paused() || !self.focused || !self.visible || self.pending.is_some()
    }

    pub(super) fn sync_audio(&mut self) -> Result<()> {
        let Some(runtime) = self.runtime.as_ref() else {
            return Ok(());
        };
        self.audio
            .sync(runtime.engine().world(), FIXED_DT, self.audio_paused())
    }

    pub(super) fn reset_pointer_device(&mut self) {
        if self.pointer_locked {
            self.pointer_seen = false;
        }
        self.pointer_locked = false;
        self.pointer_motion_origin = None;
        self.input.reset();
        self.input.set_keyboard_captured(self.ui.input_captured());
        self.shift = [false; 2];
        self.alt = [false; 2];
    }

    pub(super) fn game_owns_escape(&self) -> bool {
        if let Some(session) = &self.async_sim {
            return self.game_owns_escape_flag || session.scene_binds_escape;
        }
        self.game_owns_escape_flag
            || self
                .runtime
                .as_ref()
                .is_some_and(|rt| scene_binds_escape(rt.engine().world()))
    }

    pub(super) fn toggle_fullscreen(&mut self) {
        self.set_fullscreen(self.window.fullscreen().is_none());
    }

    pub(super) fn set_fullscreen(&mut self, on: bool) {
        // Not skipped when the window already seems to be so: on macOS the last request made
        // during a transition is the one that counts.
        self.window
            .set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
    }

    pub(super) fn reset_capture(&mut self) {
        if let Some(runtime) = self.runtime.as_ref() {
            self.gamepads.baseline_feedback(runtime.engine().world());
        }
        self.controller_ui.reset();
        self.scripted_gamepads.reset();
        self.reset_pointer_device();
        self.ui.cancel_input();
        self.input.set_keyboard_captured(false);
    }

    pub(super) fn record(&mut self, operation: Value) -> Result<()> {
        self.record_with(PendingRecord {
            operation,
            trace_override: None,
            paths: Vec::new(),
        })
    }

    pub(super) fn record_with(&mut self, pending: PendingRecord) -> Result<()> {
        if !self.capture_trace || self.trace_truncated {
            return Ok(());
        }
        let mode = pending.trace_override.unwrap_or(self.trace_mode);
        if mode == TraceMode::None {
            return Ok(());
        }
        let active_paths: &[String] = if pending.paths.is_empty() {
            &self.trace_paths
        } else {
            &pending.paths
        };
        let observation = self.runtime.observation()?;
        let entry = build_trace_entry(TraceEntryInput {
            operation: pending.operation,
            ui_focus: self.ui.focused(),
            ui_modal: self.ui.frame_modal(),
            ui_stats: serde_json::to_value(self.ui.stats()).map_err(|e| e.to_string())?,
            resources: serde_json::to_value(self.resources.ledger.status())
                .map_err(|e| e.to_string())?,
            audio: serde_json::to_value(self.audio.stats()).map_err(|e| e.to_string())?,
            tick: self.runtime.engine().tick(),
            observation,
            mode,
            paths: active_paths,
        })?;
        let remaining = MAX_TRACE_BYTES.saturating_sub(self.trace_bytes);
        let size = measured_json_size(&entry, remaining);
        if self.trace.len() >= 4096 || size.is_err() {
            self.trace_truncated = true;
            // Diagnostic capture is optional during ordinary play. Evidence
            // scripts require the complete tape and therefore fail explicitly.
            if self.strict_trace {
                return Err("Native trace exceeds 4096 operations or 32 MiB".into());
            }
            return Ok(());
        }
        self.trace_bytes += size?;
        self.trace.push(entry);
        Ok(())
    }

    pub(super) fn refresh_pointer_world(&mut self) -> Result<()> {
        let available = self.pointer_seen
            && self.focused
            && self.visible
            && !self.ui.pointer_captured()
            && self.pointer[0] >= 0.
            && self.pointer[1] >= 0.
            && self.pointer[0] < self.size[0] as f32
            && self.pointer[1] < self.size[1] as f32;
        let point = if available && self.renderer.is_camera_2d() {
            self.renderer
                .screen_to_world_2d(
                    self.pointer[0] / self.size[0] as f32,
                    self.pointer[1] / self.size[1] as f32,
                    0.,
                )
                .ok()
                .and_then(|json| serde_json::from_str::<Vec<f32>>(&json).ok())
                .filter(|point| {
                    point.len() >= 2
                        && point[..2]
                            .iter()
                            .all(|v| v.is_finite() && v.abs() <= 10000.)
                })
                .map(|point| [point[0], point[1]])
        } else {
            None
        };
        // A failed/nonplanar projection explicitly releases the old observation.
        // Recompute even without CursorMoved: the camera can move every tick.
        self.input.pointer_world(point)?;
        let ray = if available {
            self.renderer.pointer_ray(
                self.pointer[0] / self.size[0] as f32,
                self.pointer[1] / self.size[1] as f32,
            )?
        } else {
            None
        };
        self.input.pointer_ray(ray)
    }

    pub(super) fn step(
        &mut self,
        record: bool,
        trace_override: Option<TraceMode>,
        step_paths: Vec<String>,
    ) -> Result<()> {
        if self.page_suspended {
            return Ok(());
        }
        self.refresh_pointer_world()?;
        let ui = self.ui.take_input(self.runtime.engine().world())?;
        self.input.set_modal_captured(self.ui.modal_active());
        let mut mapped = Some(self.input.sample(
            self.runtime.engine().world(),
            ui,
            self.ui.input_captured(),
        )?);
        // Never in evidence scripts, whose input must not depend on the window, nor in co-op,
        // where input is sent to the other players.
        if !self.strict_trace
            && !self.runtime.is_coop()
            && self.window.fullscreen().is_some()
            && reports_fullscreen(self.runtime.engine().world())
            && let Some(input) = &mut mapped
        {
            input
                .actions
                .insert(super::super::HOST_FULLSCREEN_EVENT.into(), 1.);
        }
        let skipped = !self.runtime.is_coop()
            && self.host_paused
            && self.runtime.engine().player_controls().is_none();
        if !skipped {
            let tick_before = self.runtime.engine().tick();
            let coop_reloads_before = self.runtime.coop_scene_reloads();
            let pre_tick_events = count_events_at_tick(&self.runtime, tick_before);
            let tick_start = Instant::now();
            let mut step_input = if record {
                mapped.as_ref().expect("input sampled").clone()
            } else {
                mapped.take().expect("input sampled")
            };
            let mut clock = || tick_start.elapsed().as_secs_f64() * 1000.0;
            self.runtime.step_timed(&mut step_input, &mut clock)?;
            if self.perf_overlay.enabled {
                self.perf_overlay
                    .observe_tick(tick_start.elapsed().as_secs_f64() * 1000.0);
            }
            if self.runtime.coop_scene_reloads() != coop_reloads_before {
                self.admit_coop_hot_reload()?;
            }
            dispatch_desktop_host_requests(
                &mut self.runtime,
                &self.store,
                &self.app_id,
                tick_before,
                pre_tick_events,
                &mut self.host_requests,
                self.strict_trace,
            )?;
            if self.runtime.is_coop() {
                // Every peer simulates every player, so a request may be somebody else's.
                self.host_requests.quit = false;
                self.host_requests.fullscreen = None;
            }
            if let Some(on) = self.host_requests.fullscreen.take()
                && !self.strict_trace
            {
                self.set_fullscreen(on);
            }
            self.activate_pending_world()?;
            if !self.runtime.is_coop() {
                self.interpolator.observe(self.runtime.engine());
            }
        }
        if self.pending.is_none()
            && engine_features::needs_chunk_pages(self.runtime.engine().world())?
        {
            self.begin_active_pages()?;
        }
        if self.pending.is_none() {
            self.resources
                .own_engine("active", self.runtime.engine(), &self.renderer)?;
            self.resources
                .own_audio(self.runtime.engine(), &self.audio)?;
            self.resources.start(&mut self.renderer, &mut self.audio)?;
            if !self.resources.ready("active")? {
                self.pending = Some(PendingAdmission::Active);
            }
        }
        if record {
            let mut operation =
                json!({"op":"step","input":mapped.take().expect("input retained for record")});
            if skipped {
                operation["host_paused"] = json!(true);
            }
            self.pending_record = Some(PendingRecord {
                operation,
                trace_override,
                paths: step_paths,
            });
        }
        if self.pending.is_none() {
            self.sync_audio()?;
            if let Some(pending_record) = self.pending_record.take() {
                self.record_with(pending_record)?;
            }
        }
        Ok(())
    }

    pub(super) fn activate_pending_world(&mut self) -> Result<()> {
        let PlayerRuntime::World(world) = &mut *self.runtime else {
            return Ok(());
        };
        let Some(ticket) = world.status().pending else {
            return Ok(());
        };
        let candidate = world
            .take_prepared(ticket.epoch)
            .map_err(|error| error.to_string())?;
        self.resources.release("warm");
        if let Err(error) = self
            .resources
            .own_engine("candidate", candidate.simulation().engine(), &self.renderer)
            .and_then(|()| {
                self.resources
                    .own_initial_audio("candidate", candidate.simulation().engine())
            })
        {
            self.resources.release("candidate");
            world
                .cancel(ticket.epoch)
                .map_err(|error| error.to_string())?;
            if self.strict_trace {
                return Err(error);
            }
            return self.reject_save_control(&error);
        }
        self.pending = Some(PendingAdmission::World(Box::new(candidate)));
        self.sync_audio()
    }

    pub(super) fn cancel_admission(&mut self) -> Result<()> {
        if matches!(self.pending, Some(PendingAdmission::Active)) {
            return Ok(());
        }
        let active_pages = matches!(self.pending, Some(PendingAdmission::Pages { .. }));
        if let Some(PendingAdmission::World(candidate)) = self.pending.take() {
            let PlayerRuntime::World(world) = &mut *self.runtime else {
                unreachable!()
            };
            world
                .cancel(candidate.ticket().epoch)
                .map_err(|error| error.to_string())?;
        }
        self.pages.cancel();
        if active_pages {
            self.page_suspended = true;
            self.host_paused = true;
            self.runtime.pause(true)?;
        }
        self.resources.release("candidate");
        self.resources.ledger.trim();
        self.resources
            .reconcile(&mut self.renderer, &mut self.audio, false)?;
        self.reset_capture();
        if let Some(pending_record) = self.pending_record.take() {
            self.record_with(pending_record)?;
        }
        Ok(())
    }

    pub(super) fn warm_resources(&mut self) -> Result<()> {
        if let PlayerRuntime::World(world) = &*self.runtime {
            let plan = world.preload_plan().map_err(|error| error.to_string())?;
            self.resources.own_ids(
                "warm",
                plan.assets.into_iter().map(|asset| asset.id).collect(),
                2,
            )?;
        }
        Ok(())
    }

    pub(super) fn begin_active_pages(&mut self) -> Result<()> {
        if self.runtime.is_coop() {
            return Err(
                "Local chunk-page admission is disabled during an authoritative co-op session"
                    .into(),
            );
        }
        self.resources.release("warm");
        self.pending = Some(PendingAdmission::Pages {
            candidate: None,
            guard: engine_core::canonical_hash(&self.runtime.observation()?)?,
        });
        self.sync_audio()
    }

    pub(super) fn advance_pages(&mut self) -> Result<bool> {
        let engine = match self.pending.as_ref() {
            Some(PendingAdmission::World(candidate)) => candidate.simulation().engine(),
            Some(PendingAdmission::Load(candidate, _))
            | Some(PendingAdmission::HotReload(candidate)) => candidate.engine(),
            Some(PendingAdmission::Pages {
                candidate: Some(candidate),
                ..
            }) => candidate.engine(),
            _ => self.runtime.engine(),
        };
        if !engine_features::needs_chunk_pages(engine.world())? {
            return Ok(true);
        }
        let plan = engine_features::chunk_page_plan(engine)?;
        self.pages.select(&plan)?;
        self.pages.poll()?;
        let Some(pages) = self.pages.delivery(&plan)? else {
            return Ok(false);
        };
        match self.pending.as_mut() {
            Some(PendingAdmission::World(candidate)) => {
                **candidate = candidate.chunk_page_candidate(&plan, &pages)?;
                self.resources.own_engine(
                    "candidate",
                    candidate.simulation().engine(),
                    &self.renderer,
                )?;
                self.resources
                    .own_initial_audio("candidate", candidate.simulation().engine())?;
            }
            Some(PendingAdmission::Load(candidate, _))
            | Some(PendingAdmission::HotReload(candidate)) => {
                *candidate = candidate.chunk_page_candidate(&plan, &pages)?;
                self.resources
                    .own_engine("candidate", candidate.engine(), &self.renderer)?;
                self.resources
                    .own_initial_audio("candidate", candidate.engine())?;
            }
            Some(PendingAdmission::Pages { candidate, .. }) => {
                let prepared = self.runtime.chunk_page_candidate(&plan, &pages)?;
                self.resources
                    .own_engine("candidate", prepared.engine(), &self.renderer)?;
                self.resources
                    .own_initial_audio("candidate", prepared.engine())?;
                *candidate = Some(prepared);
            }
            _ => return Err("Page admission has no candidate owner".into()),
        }
        self.pages.cancel(); // The validated candidate now owns its saved page cache.
        self.resources.start(&mut self.renderer, &mut self.audio)?;
        Ok(true)
    }

    pub(super) fn poll_resources(&mut self) -> Result<()> {
        self.pages.poll()?;
        // Rolling audio windows have their own owner: late segment decoding
        // produces silence/diagnostics without pausing authoritative gameplay.
        self.resources
            .own_audio(self.runtime.engine(), &self.audio)?;
        if let Err(error) = self.resources.poll(&mut self.renderer, &mut self.audio) {
            if matches!(
                self.renderer.status(),
                engine_render::RenderStatus::Lost { .. }
            ) {
                self.recover_renderer()?;
                return self.poll_resources();
            }
            return Err(error);
        }
        if self.pending.is_none()
            && !self.page_suspended
            && engine_features::needs_chunk_pages(self.runtime.engine().world())?
        {
            self.begin_active_pages()?;
        }
        if self.pending.is_none() {
            return Ok(());
        }
        let page_admission = self.advance_pages();
        if matches!(page_admission, Ok(false)) {
            return Ok(());
        }
        let Some(pending) = self.pending.as_ref() else {
            return Ok(());
        };
        let owner = if matches!(pending, PendingAdmission::Active) {
            "active"
        } else {
            "candidate"
        };
        let admission = page_admission.and_then(|_| self.resources.ready(owner));
        if matches!(admission, Ok(false)) {
            return Ok(());
        }
        let pending = self.pending.take().unwrap();
        let device = self.cached_ui_device();
        let result = admission.and_then(|_| match &pending {
            PendingAdmission::World(candidate) => prepare_devices(
                &mut self.renderer,
                &self.audio,
                &self.resources.ui_images,
                candidate.simulation().engine(),
                PrepareDevicesConfig {
                    size: self.size,
                    device: device.clone(),
                    paused: !self.focused
                        || !self.visible
                        || candidate
                            .simulation()
                            .engine()
                            .player_controls()
                            .is_some_and(|c| c.paused),
                },
                &mut self.particle_trail_cache,
            )
            .map(Some),
            PendingAdmission::Load(candidate, _) => prepare_devices(
                &mut self.renderer,
                &self.audio,
                &self.resources.ui_images,
                candidate.engine(),
                PrepareDevicesConfig {
                    size: self.size,
                    device: device.clone(),
                    paused: true,
                },
                &mut self.particle_trail_cache,
            )
            .map(Some),
            PendingAdmission::HotReload(candidate) => {
                let paused = self.paused() || !self.focused || !self.visible;
                prepare_devices(
                    &mut self.renderer,
                    &self.audio,
                    &self.resources.ui_images,
                    candidate.engine(),
                    PrepareDevicesConfig {
                        size: self.size,
                        device: device.clone(),
                        paused,
                    },
                    &mut self.particle_trail_cache,
                )
                .map(Some)
            }
            PendingAdmission::Pages { candidate, guard } => {
                if *guard != engine_core::canonical_hash(&self.runtime.observation()?)? {
                    return Err("Page candidate belongs to a stale runtime observation".into());
                }
                let paused = self.paused() || !self.focused || !self.visible;
                prepare_devices(
                    &mut self.renderer,
                    &self.audio,
                    &self.resources.ui_images,
                    candidate.as_ref().ok_or("Missing page candidate")?.engine(),
                    PrepareDevicesConfig {
                        size: self.size,
                        device: device.clone(),
                        paused,
                    },
                    &mut self.particle_trail_cache,
                )
                .map(Some)
            }
            PendingAdmission::Active => Ok(None),
        });
        if result.is_err()
            && matches!(
                self.renderer.status(),
                engine_render::RenderStatus::Lost { .. }
            )
        {
            // Keep the original candidate/ticket and its page guard. Device
            // admission is pure; repeating it never runs game startup again.
            self.pending = Some(pending);
            self.recover_renderer()?;
            return self.poll_resources();
        }
        match result {
            Ok(devices) => {
                self.page_suspended = false;
                match pending {
                    PendingAdmission::World(candidate) => {
                        let PlayerRuntime::World(world) = &mut *self.runtime else {
                            unreachable!()
                        };
                        world
                            .activate(*candidate)
                            .map_err(|error| error.to_string())?;
                        self.accept_devices(devices.unwrap(), CameraPlacement::FrameScene)?;
                        self.resources.promote()?;
                    }
                    PendingAdmission::Load(candidate, record) => {
                        self.publish_load(candidate, devices.unwrap(), record)?;
                        self.resources.promote()?;
                    }
                    PendingAdmission::HotReload(candidate) => {
                        let camera = if self.runtime.engine().world().scene_id()
                            == candidate.engine().world().scene_id()
                        {
                            CameraPlacement::Preserve
                        } else {
                            CameraPlacement::FrameScene
                        };
                        self.runtime.replace(candidate);
                        self.runtime_ui_generation = self.runtime_ui_generation.wrapping_add(1);
                        self.accept_devices(devices.unwrap(), camera)?;
                        self.resources.promote()?;
                        self.last_save_error = None;
                        if let Some(reloader) = &mut self.hot_reloader {
                            reloader
                                .record_success(format!("tick {}", self.runtime.engine().tick()));
                        }
                    }
                    PendingAdmission::Pages { candidate, .. } => {
                        self.runtime.replace(candidate.unwrap());
                        self.runtime_ui_generation = self.runtime_ui_generation.wrapping_add(1);
                        if !self.runtime.is_coop() {
                            self.interpolator.snap(self.runtime.engine());
                        }
                        // A page boundary preserves the same game and input
                        // owner. Keep held keys, queued clicks, UI focus and
                        // device voice phase; only the admitted geometry changes.
                        self.audio.commit(devices.unwrap().audio)?;
                        self.resources.promote()?;
                    }
                    PendingAdmission::Active => {
                        self.sync_audio()?;
                    }
                }
                self.resources
                    .reconcile(&mut self.renderer, &mut self.audio, false)?;
                self.warm_resources()?;
            }
            Err(error) => {
                self.pages.cancel();
                if matches!(pending, PendingAdmission::Pages { .. }) {
                    self.page_suspended = true;
                    self.host_paused = true;
                    self.runtime.pause(true)?;
                }
                if let PendingAdmission::World(candidate) = &pending {
                    let PlayerRuntime::World(world) = &mut *self.runtime else {
                        unreachable!()
                    };
                    world
                        .cancel(candidate.ticket().epoch)
                        .map_err(|error| error.to_string())?;
                }
                self.resources.release("candidate");
                self.resources.ledger.trim();
                self.resources
                    .reconcile(&mut self.renderer, &mut self.audio, false)?;
                if matches!(pending, PendingAdmission::HotReload(_)) {
                    self.record_hot_reload_failure(&error);
                } else {
                    if self.strict_trace || matches!(pending, PendingAdmission::Active) {
                        return Err(error);
                    }
                    self.reject_save_control(&error)?;
                }
            }
        }
        if let Some(pending_record) = self.pending_record.take() {
            self.record_with(pending_record)?;
        }
        Ok(())
    }

    pub(super) fn accept_devices(
        &mut self,
        devices: PreparedDevices,
        camera: CameraPlacement,
    ) -> Result<()> {
        if !self.runtime.is_coop() {
            self.interpolator.snap(self.runtime.engine());
        }
        self.presentation_alpha = 1.;
        self.ui = devices.ui;
        self.pixel_fit_stale = true;
        self.particle_trail_cache.clear_retaining_capacity();
        self.last_validated_input_key = None;
        self.last_ui_views_key = None;
        self.last_retained_sync_key = None;
        self.last_pipeline_ready_key = None;
        self.last_scene_camera_key = None;
        self.audio.reset()?;
        self.audio.commit(devices.audio)?;
        self.reset_capture();
        if matches!(camera, CameraPlacement::FrameScene) {
            self.renderer.frame_scene(
                self.runtime.engine().presentation_ref(),
                engine_features::follow_camera_view(self.runtime.engine().world())?,
            );
        }
        Ok(())
    }
}
