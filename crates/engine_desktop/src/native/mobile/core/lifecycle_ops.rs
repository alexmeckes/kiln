//! Lifecycle transitions, device admission/re-admission, input/platform events, recovery, and polling.
use super::surface::create_surface;
use super::*;

impl Host {
    // ---- lifecycle --------------------------------------------------------------------

    pub fn lifecycle(&mut self, os: OsState) -> CoreResult<()> {
        let transition =
            self.lifecycle
                .transition(os, self.overlay_open(), self.surface.source.is_some());
        self.run_transition(transition)?;
        self.update_callbacks();
        Ok(())
    }

    /// L4-L6: the steps of `transition`, in order. In FAULTED and RECOVERY the state is recorded
    /// but no save runs.
    pub(super) fn run_transition(&mut self, transition: Transition) -> CoreResult<()> {
        let saving = self.phase == HandlePhase::Running;
        if transition.changed() {
            self.services.lifecycle(transition.to);
        }
        if transition.leave_active {
            self.diag.lab.lifecycle(LabEvent::Focused(false));
        }
        for step in transition.steps() {
            match step {
                Step::CancelTouches => {
                    self.touch_ids.clear();
                    if let Some(devices) = self.devices.as_mut() {
                        touch::cancel_all(devices);
                    }
                }
                Step::ResetAccumulator => self.reset_clock(),
                Step::SaveExactAndProgress => {
                    if saving {
                        self.saves
                            .on_exit_active(&mut self.runtime, &mut self.services)?;
                    }
                }
                Step::SuspendServices => {
                    if saving {
                        self.services
                            .suspend(self.runtime.engine().world(), &mut self.cb)?;
                    }
                }
                Step::SetMixer => {
                    if let Some(devices) = self.devices.as_mut() {
                        // A sync while clips are in flight would fault on them (same gate as
                        // enter-ACTIVE), but voices kept across a re-admission, or sounding
                        // while H8 loads a new asset, are still live: silence the mixer
                        // instead. H13 rebuilds it from the frozen world on the next admitted
                        // frame, and before the first admission it is already empty.
                        if devices.resources.ledger.ready("active") {
                            sync_audio(
                                &mut devices.audio,
                                &self.faults,
                                self.runtime.engine().world(),
                                true,
                            )?;
                        } else {
                            devices.audio.reset()?;
                        }
                    }
                }
                Step::ReleaseDevices => {
                    if self.devices.is_some() || self.parked.is_some() {
                        self.diag.lab.lifecycle(LabEvent::Suspended);
                        self.release_devices();
                        self.presented = false;
                    }
                }
                Step::AdmitDevices => {
                    if self.phase != HandlePhase::Faulted && self.devices.is_none() {
                        self.open_devices()?;
                        self.diag.lab.lifecycle(LabEvent::Resumed);
                    }
                }
                Step::ClockSample => {
                    let sample = self.cb.read_clock();
                    self.services.hold_clock(sample);
                }
                Step::ResumedFact => self.services.resumed(),
            }
        }
        if transition.enter_active() {
            self.diag.lab.lifecycle(LabEvent::Focused(true));
            self.reset_clock();
            if let Some(devices) = self.devices.as_mut() {
                touch::cancel_all(devices);
                // Fresh devices are still loading their clips: H13 syncs once H6 finds them
                // ready, and a sync before then would fault on a clip that is merely in flight.
                if devices.resources.ledger.ready("active") {
                    sync_audio(
                        &mut devices.audio,
                        &self.faults,
                        self.runtime.engine().world(),
                        self.runtime.paused(),
                    )?;
                }
            }
        }
        self.inactive_frame_pending =
            transition.to == Effective::Inactive && self.devices.is_some();
        if transition.changed() {
            self.diag.breadcrumbs.push(&format!(
                "lifecycle {} -> {}",
                transition.from.name(),
                transition.to.name()
            ));
            if saving {
                self.saves.lifecycle(transition.to);
            }
            self.write_report();
        }
        Ok(())
    }

    /// L6: re-create what was released, re-own resources and wait until ready.
    fn open_devices(&mut self) -> CoreResult<()> {
        if self.surface.source.is_none() {
            return Ok(());
        }
        let (renderer, resources) = self.create_gpu()?;
        self.parked = None;
        self.devices = Some(Devices {
            resources,
            renderer,
            audio: NativeAudio::open()?,
            ui: NativeUi::new(),
            input: fresh_input(),
            world_pointer: Default::default(),
            admitted: false,
            ui_origin: [0.; 2],
            ui_size: [0.; 2],
            sprite_batches_pool: Arc::new(engine_model::SpriteBatches2d::default()),
            sprite_batches_dirty: true,
        });
        // The new renderer has no overlay: the next H10/H11 must upload in full. An attach or a
        // resume is not a loss, so it does not count as an invalidation.
        self.ui_scale.forget_overlay();
        self.device_loss.readmitted();
        self.diag.resumes += 1;
        self.reset_clock();
        Ok(())
    }

    /// The GPU half of the devices: a renderer on the retained surface and the resources it owns.
    fn create_gpu(&mut self) -> CoreResult<(SceneRenderer, Resources)> {
        let Some(source) = self.surface.source.clone() else {
            return arg("no surface is attached");
        };
        let logical = logical_size(self.surface.size_px, self.surface.scale);
        let size = self.diag.lab.surface_size(self.surface.size_px);
        let mut renderer = match &source {
            SurfaceSource::Headless => {
                pollster::block_on(SceneRenderer::create_native_offscreen(size))?
            }
            other => {
                let instance =
                    wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
                let surface = create_surface(&instance, other)?;
                pollster::block_on(SceneRenderer::create_native(instance, surface, size))?
            }
        };
        renderer.set_grid(false);
        renderer.set_gizmos(false);
        renderer.set_logical_size([logical[0] as f32, logical[1] as f32])?;
        renderer.frame_scene(
            self.runtime.engine().presentation_ref(),
            engine_features::follow_camera_view(self.runtime.engine().world())?,
        );
        let mut resources = Resources::new_degrading(self.package.clone(), self.faults.clone())?;
        resources.own_engine("active", self.runtime.engine(), &renderer)?;
        resources.own_initial_audio("active", self.runtime.engine())?;
        Ok((renderer, resources))
    }

    /// L8: drop the lost renderer and its resources, then create new ones on the retained
    /// surface. Audio, UI and input stay; the runtime is not touched. A failure parks them for the
    /// retry.
    pub(super) fn readmit_renderer(&mut self) -> CoreResult<()> {
        let kept = match self.devices.take() {
            Some(Devices {
                resources,
                renderer,
                audio,
                ui,
                input,
                world_pointer,
                ui_origin,
                ui_size,
                ..
            }) => {
                // The surface goes first: a raw platform surface admits one connection.
                drop(resources);
                drop(renderer);
                Kept {
                    audio,
                    ui,
                    input,
                    world_pointer,
                    ui_origin,
                    ui_size,
                }
            }
            None => self.parked.take().ok_or("no devices to re-admit")?,
        };
        let created = if self.fail_readmissions > 0 {
            self.fail_readmissions -= 1;
            arg("test hook: the new device could not be created")
        } else {
            self.create_gpu()
        };
        match created {
            Ok((renderer, resources)) => {
                self.devices = Some(Devices {
                    resources,
                    renderer,
                    audio: kept.audio,
                    ui: kept.ui,
                    input: kept.input,
                    world_pointer: kept.world_pointer,
                    admitted: false,
                    ui_origin: kept.ui_origin,
                    ui_size: kept.ui_size,
                    sprite_batches_pool: Arc::new(engine_model::SpriteBatches2d::default()),
                    sprite_batches_dirty: true,
                });
                // The new renderer has no overlay: the next H10/H11 must upload in full.
                self.ui_scale.invalidate();
                self.presented = false;
                self.reset_clock();
                Ok(())
            }
            Err(error) => {
                self.parked = Some(kept);
                Err(error)
            }
        }
    }

    // ---- input ------------------------------------------------------------------------

    /// U1: touches outside ACTIVE are dropped and not counted; at most 10 concurrent ids.
    pub fn touch(&mut self, id: u64, phase: TouchPhase, point_px: [f32; 2]) -> CoreResult<()> {
        if !point_px.iter().all(|v| v.is_finite()) {
            return arg("touch coordinates must be finite");
        }
        let started = matches!(phase, TouchPhase::Started);
        if started && !self.touch_ids.contains(&id) && self.touch_ids.len() >= 10 {
            return Ok(());
        }
        if self.lifecycle.effective() != Effective::Active {
            return Ok(());
        }
        let Some(devices) = self.devices.as_mut().filter(|d| d.admitted) else {
            return Ok(());
        };
        if started {
            self.touch_ids.insert(id);
        } else if !self.touch_ids.contains(&id) {
            return Ok(());
        }
        if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            self.touch_ids.remove(&id);
        }
        self.diag.lab.touch(phase);
        self.pacing.touch(self.last_frame_s.unwrap_or(0.));
        let scale = self.surface.scale as f32;
        touch::route(
            devices,
            id,
            phase,
            [
                point_px[0] / scale - devices.ui_origin[0] as f32,
                point_px[1] / scale - devices.ui_origin[1] as f32,
            ],
        );
        self.diag.touches += 1;
        self.update_callbacks();
        Ok(())
    }

    /// U4: an `Escape` press and release to `NativeUi` (a modal's `back_action` pulse rides the
    /// next tick); true when consumed.
    pub fn back(&mut self) -> CoreResult<bool> {
        let Some(devices) = self.devices.as_mut() else {
            return Ok(false);
        };
        let consumed = touch::back(&mut devices.ui);
        self.update_callbacks();
        Ok(consumed)
    }

    /// Drops rebuildable caches only, never simulation state: the UI raster cache (rebuilt at the
    /// next paint) and the renderer's speculative render targets. Decoded audio and the renderer's
    /// active pipelines are owned by the resource ledger and the draw in flight, so they stay; a
    /// critical warning outside ACTIVE has nothing further the renderer can release today.
    pub fn memory_warning(&mut self, level: u32) -> CoreResult<()> {
        if level > 1 {
            return arg("unknown memory level");
        }
        self.ui_scale.invalidate();
        if let Some(devices) = self.devices.as_mut() {
            devices.renderer.discard_render_pipeline_hints();
        }
        self.diag
            .breadcrumbs
            .push(&format!("memory warning {level}"));
        if level == 1 {
            self.cb.log(
                1,
                "memory critical: dropped the UI raster cache and speculative render targets; decoded audio and active pipelines stay resident",
            );
        }
        Ok(())
    }

    /// Audio session events (the shell owns the OS session). The simulation and its ticks are
    /// untouched; with no devices the next admission opens a fresh stream anyway.
    pub fn audio(&mut self, event: u32) -> CoreResult<()> {
        if event > 2 {
            return arg("unknown audio event");
        }
        let Some(devices) = self.devices.as_mut() else {
            return Ok(());
        };
        let result = match event {
            AUDIO_INTERRUPTED => devices.audio.silence(),
            // RESUMED and ROUTE_CHANGED: a new stream on the current route.
            _ => devices.audio.reopen().or_else(|error| {
                // No output on the new route: keep the old stream playing if it can.
                devices.audio.play().map_err(|_| error)
            }),
        };
        if let Err(error) = result {
            // Audio never changes game state, so a failure is logged, not a fault.
            self.cb.log(1, &format!("audio event {event}: {error}"));
        }
        self.diag.breadcrumbs.push(&format!("audio event {event}"));
        Ok(())
    }

    pub fn environment(&mut self, env: &EhEnvironment) {
        self.environment = *env;
        self.services.environment(env);
        self.pacing.environment(env);
        self.quality.thermal(env.thermal);
    }

    pub fn clock_changed(&mut self) -> CoreResult<()> {
        let sample = self.cb.read_clock();
        self.services.clock_sample(sample);
        Ok(())
    }

    /// B4. Returns `EH_OK` or `EH_BUSY` for a full queue.
    pub fn service_event(&mut self, json: &[u8]) -> CoreResult<u32> {
        // F3: in FAULTED the event still queues; nothing reaches the quarantined world.
        match self.services.enqueue(json) {
            Ok(status) => Ok(status),
            Err(message) => arg(message),
        }
    }

    /// F4. Handles recovery actions for faulted or unrecoverable saves.
    pub fn recover(&mut self, action: u32, dir: Option<&Path>) -> CoreResult<()> {
        if action == EH_RECOVERY_START_NEW {
            return self.start_new().map(|_| ());
        }
        match self.saves.recover(action, dir) {
            Ok(Some(mut runtime)) => {
                // A recovered runtime keeps the validation policy chosen at prepare.
                runtime.set_validation_policy(self.runtime.engine().validation_policy())?;
                self.runtime = runtime;
                if let Some(devices) = self.devices.as_mut() {
                    devices.sprite_batches_dirty = true;
                }
                self.phase = HandlePhase::Running;
                self.services
                    .attach(self.runtime.engine().world(), &mut self.cb)?;
                self.update_callbacks();
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(message) => arg(message),
        }
    }

    /// The restore failure while in RECOVERY, for an adapter that takes START_NEW itself.
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    pub fn recovery_reason(&self) -> Option<&str> {
        if self.phase == HandlePhase::Recovery {
            self.diag.failure.as_deref()
        } else {
            None
        }
    }

    /// F4 `START_NEW`: move the slots to `saves/backup-N/` and run a fresh game. Returns
    /// the backup directory name.
    pub fn start_new(&mut self) -> CoreResult<String> {
        if self.phase != HandlePhase::Recovery {
            return arg("START_NEW is valid only in RECOVERY");
        }
        let reason = self.diag.failure.clone().unwrap_or_default();
        let backup = self.saves.start_new(&reason)?;
        let mut runtime = PlayerRuntime::from_package(&self.package)?;
        runtime.set_validation_policy(self.runtime.engine().validation_policy())?;
        validate(&runtime)?;
        let checkpoint = runtime.engine().checkpoint()?;
        self.runtime = runtime;
        self.diag.restart(checkpoint);
        self.release_devices();
        self.ui_scale.invalidate();
        self.reset_clock();
        self.active_ms = 0.;
        if self.surface.source.is_some() && self.lifecycle.effective() != Effective::Background {
            self.open_devices()?;
        }
        self.phase = HandlePhase::Running;
        self.services
            .attach(self.runtime.engine().world(), &mut self.cb)?;
        self.update_callbacks();
        Ok(backup)
    }

    /// D4: `{"overlay": "shown" | "reward" | "dismissed"}` from a lab module.
    pub fn lab_event(&mut self, json: &[u8]) -> CoreResult<()> {
        use crate::lab_core::OverlayEvent;
        // A12: strict JSON, duplicate keys rejected, before the state check.
        let value = std::str::from_utf8(json)
            .map_err(|_| "lab event is not UTF-8".to_owned())
            .and_then(|text| engine_model::parse_unique_json(text, 4096))
            .map_err(|error| CoreError::Arg(format!("lab event: {error}")))?;
        if !self.diag.lab.active() {
            return arg("lab_disabled");
        }
        let event = match value["overlay"].as_str() {
            Some("shown") => OverlayEvent::Shown,
            Some("reward") => OverlayEvent::Reward,
            Some("dismissed") => OverlayEvent::Dismissed,
            _ => return arg("unknown lab event"),
        };
        self.diag.lab.overlay(event);
        Ok(())
    }

    /// H-less non-frame work (A9): inbound queue, save completions, pending callbacks.
    pub fn poll(&mut self) -> CoreResult<()> {
        self.cb.rearm_wake();
        self.cb.flush_logs();
        let host_ms = self.last_frame_s.map_or(0, |t| (t * 1000.) as u64);
        // F3, EI-801: after a `runtime_error` the queue still drains and grants are journaled;
        // a faulted runtime is never saved (F2). After a panic nothing runs.
        if !self.panicked {
            self.services
                .pump(self.runtime.engine().world(), host_ms, &mut self.cb)?;
        }
        if self.phase != HandlePhase::Faulted {
            self.saves.poll(&mut self.services)?;
        }
        // L2: in OBSCURED no frames run, so the overlay closes (or opens) here.
        if self.overlay_open() != (self.lifecycle.effective() == Effective::Obscured) {
            let transition = self.lifecycle.transition(
                self.lifecycle.os(),
                self.overlay_open(),
                self.surface.source.is_some(),
            );
            self.run_transition(transition)?;
        }
        self.update_callbacks();
        Ok(())
    }
}
