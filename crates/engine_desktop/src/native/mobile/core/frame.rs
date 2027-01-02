//! Per-vsync frame pipeline (H1-H17) and GPU device-loss recovery (L8, F2).
use super::*;
use std::time::Duration;

/// H6: how long one callback may go on loading while nothing is on screen yet. It leaves part of a
/// 60 Hz callback free for the platform's own events.
const FIRST_LOAD_BUDGET: Duration = Duration::from_millis(10);

/// Test probe for H-stage order: stage names in call order.
macro_rules! stage {
    ($self:ident, $name:literal) => {
        if let Some(probe) = $self.probe.as_mut() {
            probe.push($name);
        }
    };
}

impl Host {
    /// One display-link callback: H1-H17. `t` is the vsync target time in seconds; a decrease
    /// counts as zero elapsed. An error quarantines the runtime (the caller faults).
    pub fn frame(&mut self, t: f64) -> CoreResult<()> {
        if !t.is_finite() {
            return arg("frame_seconds must be finite");
        }
        self.cb.rearm_wake();
        self.cb.flush_logs();
        faults::lock(&self.faults).set_frame(self.diag.frames);
        let staged = self.frame_stages(t);
        self.flush_fault_lines();
        staged?;
        stage!(self, "H17");
        self.pacing.observe(
            t,
            if self.diag.lab.pins_active() {
                engine_features::presentation_activity::ActivityMode::Active
            } else {
                engine_features::presentation_activity::mode(self.runtime.engine().world())
            },
            self.ui_changed,
        );
        self.update_callbacks();
        Ok(())
    }

    /// F5: the newly recorded presentation faults, at most 8 lines per frame and no more than C1's
    /// current 1 s window still allows; the rest wait in the queue for a later frame.
    fn flush_fault_lines(&mut self) {
        let budget = self.cb.log_budget();
        let lines = faults::lock(&self.faults).take_lines(budget);
        for line in lines {
            self.cb.log(EH_LOG_WARN, &line);
        }
    }

    fn frame_stages(&mut self, t: f64) -> Result<()> {
        let elapsed = self
            .last_frame_s
            .replace(t)
            .map_or(0., |last| (t - last).max(0.));
        let host_ms = (t * 1000.) as u64;
        stage!(self, "H1");
        self.diag
            .lab
            .frame_begin(Instant::now(), elapsed, self.accumulator);
        stage!(self, "H2");
        // A Skip frame still admits its own elapsed time and runs every stage but H8-H14.
        let skip = matches!(self.pacing.vsync(t), FrameDecision::Skip);
        self.ui_changed = None;
        let waited = std::mem::take(&mut self.loading);
        stage!(self, "H3");
        self.services
            .pump(self.runtime.engine().world(), host_ms, &mut self.cb)?;
        stage!(self, "H4");
        self.saves.poll(&mut self.services)?;
        let effective = self.lifecycle.effective();
        let render = match effective {
            Effective::Active => true,
            Effective::Inactive => self.inactive_frame_pending,
            Effective::Obscured | Effective::Background => false,
        };
        // H5: a lost renderer, or a re-admission that failed and is retried, is re-admitted
        // before anything else; the frame is frozen like an unadmitted one (L8).
        if render && (self.device_loss_pending() || self.parked.is_some()) {
            stage!(self, "H5");
            self.accumulator = 0.;
            return self.recover_devices(host_ms);
        }
        // L6: a renderer that is opening takes one slice per callback; nothing else draws.
        if render && self.opening.is_some() {
            self.accumulator = 0.;
            self.loading = true;
            self.poll_opening().map_err(|e| e.message().to_owned())?;
            return Ok(());
        }
        if self.devices.is_none() || !render {
            self.accumulator = 0.;
            return Ok(());
        }
        let [width, height] = self.surface.size_px;
        if width == 0 || height == 0 {
            self.accumulator = 0.;
            return Ok(());
        }
        let Some(mut view) = self.ui_view()? else {
            self.accumulator = 0.;
            return Ok(());
        };
        let Some(devices) = self.devices.as_mut() else {
            return Ok(());
        };
        // H6: resource ownership, poll and readiness.
        stage!(self, "H6");
        let settlement_before = devices.resources.settlement_epoch();
        devices
            .resources
            .own_engine("active", self.runtime.engine(), &devices.renderer)?;
        // Until the first frame of these devices is drawn, admission waits for every mixer cue
        // clip (window.rs does the same through `own_initial_audio` before its first frame).
        if !devices.admitted {
            devices
                .resources
                .own_initial_audio("active", self.runtime.engine())?;
        }
        devices
            .resources
            .own_audio(self.runtime.engine(), &devices.audio)?;
        // One `poll` starts at most a worker's share of assets and about 2 ms of uploads, which keeps
        // a running game smooth. Until a frame is presented there is nothing to keep smooth, so from
        // the second waiting callback on, it repeats within the budget.
        let load_started = Instant::now();
        loop {
            devices
                .resources
                .poll(&mut devices.renderer, &mut devices.audio)?;
            if devices.resources.ready("active")? {
                break;
            }
            if self.presented || !waited || load_started.elapsed() >= FIRST_LOAD_BUDGET {
                self.accumulator = 0.;
                self.loading = true;
                return Ok(());
            }
            std::thread::sleep(Duration::from_micros(200));
        }
        let poll_settled = devices.resources.settlement_epoch() != settlement_before;
        validate(&self.runtime)?;
        let ticking = effective == Effective::Active && devices.admitted;
        if ticking {
            let cap = f64::from(self.pacing.tick_cap(t)) * DT;
            self.diag.lab.tick_cap(cap);
            if self.accumulator + elapsed > cap {
                self.pacing.overloaded();
            }
            self.accumulator = (self.accumulator + elapsed).min(cap);
            self.active_ms += elapsed * 1000.;
        } else {
            self.accumulator = 0.;
        }
        // H7: the tick loop.
        let mut stepped = false;
        while self.accumulator >= DT {
            stepped = true;
            stage!(self, "H7");
            stage!(self, "H7.1");
            touch::refresh(devices, &view, self.runtime.paused())?;
            // B4: native UI keeps to 23 messages and 40 KiB beside the platform reservation.
            let ui = if self.runtime.engine().host_channels().is_empty() {
                devices.ui.take_input(self.runtime.engine().world())?
            } else {
                devices
                    .ui
                    .take_input_capped(self.runtime.engine().world(), 23, 40 * 1024)?
            };
            devices.input.set_modal_captured(devices.ui.modal_active());
            let sampled = devices.input.sample(
                self.runtime.engine().world(),
                ui,
                devices.ui.input_captured(),
            )?;
            stage!(self, "H7.2");
            let mut input = self
                .diag
                .lab
                .tape_input(self.runtime.engine().tick(), sampled);
            stage!(self, "H7.3");
            self.services
                .before_step(self.runtime.engine().world(), &mut input, host_ms)?;
            stage!(self, "H7.4");
            self.diag.record_input(&input)?;
            stage!(self, "H7.5");
            let paused = self.runtime.paused();
            if let Err(error) = self.diag.lab.step(&mut self.runtime, input) {
                self.services.step_failed();
                return Err(error);
            }
            self.ticked = true;
            devices.sprite_batches_dirty = true;
            if self.runtime.paused() != paused {
                touch::cancel_all(devices);
            }
            stage!(self, "H7.6");
            self.services
                .after_step(self.runtime.engine().world(), host_ms, &mut self.cb)?;
            stage!(self, "H7.7");
            self.saves.after_tick(&self.runtime, &mut self.services)?;
            self.accumulator -= DT;
        }
        if !skip {
            // A tick can add or remove the UI grid, which decides how the safe area is rounded.
            if stepped && let Some(next) = self.ui_view()? {
                view = next;
            }
            match self.render_frame(&view, effective, host_ms, stepped || poll_settled)? {
                None => return Ok(()),
                Some(changed) => self.ui_changed = Some(changed),
            }
        }
        let Some(devices) = self.devices.as_ref() else {
            return Ok(());
        };
        stage!(self, "H15");
        self.diag.frames += 1;
        self.diag.lab.frame_end(self.accumulator, !skip, || {
            devices.renderer.capabilities_json()
        });
        if self.diag.lab.full_report_due(self.diag.frames) {
            self.write_report();
        }
        // Only a running handle autosaves: a RECOVERY handle must not write over the slot.
        if effective == Effective::Active && self.phase == HandlePhase::Running {
            stage!(self, "H16");
            self.saves.autosave_due(
                self.active_ms as u64,
                &mut self.runtime,
                &mut self.services,
            )?;
        }
        Ok(())
    }

    /// The safe area as the painter sees it, `None` while it is empty. A change drops live touches.
    fn ui_view(&mut self) -> Result<Option<UiViewport>> {
        let scale = self.surface.scale;
        let logical = logical_size(self.surface.size_px, scale);
        let rect = self.content_rect();
        // An entity with a grid, not the registered component type.
        let grid = self
            .runtime
            .engine()
            .world()
            .iter::<engine_features::UiGrid>()
            .next()
            .is_some();
        let Some(viewport) = mobile_viewport::ui_viewport(logical, scale, rect, grid)? else {
            return Ok(None);
        };
        let view = UiViewport {
            surface_px: self.surface.size_px,
            scale,
            origin_pt: viewport.origin,
            size_pt: viewport.size,
        };
        if let Some(devices) = self.devices.as_mut() {
            if devices.ui_origin != view.origin_pt || devices.ui_size != view.size_pt {
                touch::cancel_all(devices);
            }
            devices.ui_origin = view.origin_pt;
            devices.ui_size = view.size_pt;
        }
        Ok(Some(view))
    }

    /// H8-H14: resource start, the draw and the share capture. `None` is an early return (the
    /// frame is not counted at H15); `Some(changed)` is `UiPaint.changed` of a drawn frame.
    fn render_frame(
        &mut self,
        view: &UiViewport,
        effective: Effective,
        host_ms: u64,
        refresh_resources: bool,
    ) -> Result<Option<bool>> {
        let Some(devices) = self.devices.as_mut() else {
            return Ok(None);
        };
        // H8: resource start. When H7 ran no ticks, H6 settled nothing, and devices are already
        // admitted, H6 already updated ownership and verified readiness for the identical world.
        stage!(self, "H8");
        if refresh_resources || !devices.admitted {
            devices
                .resources
                .own_engine("active", self.runtime.engine(), &devices.renderer)?;
            // Until the first frame of these devices is drawn, admission waits for every mixer cue
            // clip (window.rs does the same through `own_initial_audio` before its first frame).
            if !devices.admitted {
                devices
                    .resources
                    .own_initial_audio("active", self.runtime.engine())?;
            }
            devices
                .resources
                .own_audio(self.runtime.engine(), &devices.audio)?;
            devices
                .resources
                .start(&mut devices.renderer, &mut devices.audio)?;
            if !devices.resources.ready("active")? {
                self.accumulator = 0.;
                self.loading = true;
                return Ok(None);
            }
        }
        let engine = self.runtime.engine();
        let lab = &mut self.diag.lab;
        let t_camera = lab.stamp();
        devices.renderer.set_scene_camera(
            engine.presentation_ref(),
            engine_features::follow_camera_view(engine.world())?,
        );
        devices.renderer.set_presentation_tick(engine.tick(), 0.)?;
        devices.renderer.set_presentation_time(
            (engine.tick() % 60_000_000) as f32 / engine_core::TICK_HZ as f32,
        )?;
        lab.time(Phase::Render, t_camera);
        stage!(self, "H9");
        let anchors = if engine
            .world()
            .has_component_type::<engine_features::UiWorldAnchor>()
        {
            world_ui::project(&devices.renderer, engine, view)?
        } else {
            world_ui::UiWorldProjections::new()
        };
        stage!(self, "H10");
        let t = lab.stamp();
        let images = faults::lock(&self.faults).ui_images(&devices.resources.ui_images);
        let paint =
            self.ui_scale
                .paint(&mut devices.ui, engine.world(), view, &anchors, &images)?;
        lab.time(Phase::Ui, t);
        stage!(self, "H11");
        let t = lab.stamp();
        self.ui_scale.upload(&mut devices.renderer, &paint)?;
        lab.time(Phase::Upload, t);
        stage!(self, "H12");
        let change = self.quality.apply(&mut devices.renderer);
        if let Some(fps) = change.frame_cap {
            self.pacing.set_frame_cap(fps);
        }
        if let Some(divisor) = change.ui_divisor {
            self.ui_scale.set_quality_divisor(divisor);
        }
        // H13: draw. A lost device goes to `device_loss.lost()`.
        stage!(self, "H13");
        let t = lab.stamp();
        // F5: rows, particles and trails that need a degraded resource are left out of the draw;
        // `presentation_ref` itself, the camera and the UI anchors keep the unfiltered rows.
        let rows =
            faults::lock(&self.faults).filter_rows(engine.presentation_ref(), &devices.renderer);
        if !devices.renderer.render_pipeline_ready(&rows) {
            pollster::block_on(devices.renderer.prepare_scene_render_pipeline(&rows)?)?;
            self.ui_scale.mark_fit_stale();
        }
        sync_audio(
            &mut devices.audio,
            &self.faults,
            engine.world(),
            effective != Effective::Active || self.runtime.paused(),
        )?;
        let mut particles = engine_features::extract_particles(engine.world())?;
        let mut trails = engine_features::extract_trails(engine.world())?;
        if !particles.is_empty() || !trails.is_empty() {
            let faults = faults::lock(&self.faults);
            faults.filter_particles(&mut particles);
            faults.filter_trails(&mut trails);
        }
        if let Some(batches) = engine.sprite_batches()
            && !batches.batches.is_empty()
        {
            let faults = faults::lock(&self.faults);
            let kept_count = batches
                .batches
                .iter()
                .filter(|batch| !faults.contains(&batch.texture))
                .count();
            if kept_count == 0 {
                drop(faults);
                devices.renderer.clear_sprite_batches();
                devices.sprite_batches_dirty = true;
            } else if !devices.sprite_batches_dirty
                && devices.sprite_batches_pool.batches.len() == kept_count
                && devices
                    .sprite_batches_pool
                    .batches
                    .iter()
                    .all(|batch| !faults.contains(&batch.texture))
            {
                drop(faults);
                devices
                    .renderer
                    .set_sprite_batches_shared(Arc::clone(&devices.sprite_batches_pool))?;
            } else {
                devices.renderer.clear_sprite_batches();
                let dst = Arc::make_mut(&mut devices.sprite_batches_pool);
                let mut out_idx = 0;
                for src in &batches.batches {
                    if faults.contains(&src.texture) {
                        continue;
                    }
                    if let Some(slot) = dst.batches.get_mut(out_idx) {
                        if slot.texture != src.texture {
                            slot.texture.clear();
                            slot.texture.push_str(&src.texture);
                        }
                        if slot.filter != src.filter {
                            slot.filter.clear();
                            slot.filter.push_str(&src.filter);
                        }
                        slot.layer = src.layer;
                        slot.blend = src.blend;
                        slot.instances.clear();
                        slot.instances.extend_from_slice(&src.instances);
                    } else {
                        dst.batches.push(src.clone());
                    }
                    out_idx += 1;
                }
                dst.batches.truncate(out_idx);
                drop(faults);
                devices
                    .renderer
                    .set_sprite_batches_shared(Arc::clone(&devices.sprite_batches_pool))?;
                devices.sprite_batches_dirty = false;
            }
        } else {
            devices.renderer.clear_sprite_batches();
            devices.sprite_batches_dirty = true;
        }
        let drawn = devices
            .renderer
            .draw_entities_with_trails(&rows, &particles, &trails);
        if let Err(error) = drawn {
            // A lost device is counted here when the draw is the first to see it; the next frame
            // re-admits (H5). A validation error stays a fault.
            if let RenderStatus::Lost { reason } = devices.renderer.status() {
                return self.count_loss(host_ms, &reason).map(|()| None);
            }
            return Err(error.to_string());
        }
        lab.time(Phase::Render, t);
        devices.admitted = true;
        self.ui_scale.after_draw(&devices.renderer);
        self.presented = self.ticked;
        self.inactive_frame_pending = false;
        stage!(self, "H14");
        self.share
            .capture(&mut devices.renderer, &mut self.services);
        Ok(Some(paint.changed))
    }

    fn device_loss_pending(&self) -> bool {
        self.devices
            .as_ref()
            .is_some_and(|d| matches!(d.renderer.status(), RenderStatus::Lost { .. }))
    }

    /// L8: count a loss once, at the first check that sees it. `Ok` leaves the re-admission to the
    /// next H5 and freezes ticks until then; the fourth loss in the window is terminal.
    fn count_loss(&mut self, host_ms: u64, reason: &str) -> Result<()> {
        self.accumulator = 0.;
        self.diag
            .breadcrumbs
            .push(&format!("device lost: {reason}"));
        match self.device_loss.lost(host_ms, reason) {
            LossVerdict::Recover => Ok(()),
            LossVerdict::Terminal => self.terminal_loss(reason),
        }
    }

    /// H5: re-create the renderer after a counted (or newly seen) loss. A failed re-admission is
    /// itself a loss and is retried on the next frame until the window runs out.
    fn recover_devices(&mut self, host_ms: u64) -> Result<()> {
        if !self.device_loss.pending() {
            let reason = match self.devices.as_ref().map(|d| d.renderer.status()) {
                Some(RenderStatus::Lost { reason }) => reason,
                _ => "devices were not re-admitted".to_owned(),
            };
            self.count_loss(host_ms, &reason)?;
        }
        match self.readmit_renderer() {
            Ok(()) => {
                self.device_loss.readmitted();
                self.diag.breadcrumbs.push("device re-admitted");
                Ok(())
            }
            Err(error) => {
                let reason = format!("re-admission failed: {}", error.message());
                self.count_loss(host_ms, &reason)
            }
        }
    }

    /// F2 `device_lost`: the runtime is healthy, so exact and progress are saved first.
    fn terminal_loss(&mut self, reason: &str) -> Result<()> {
        // As in `run_transition`: only a Running handle saves. In RECOVERY the runtime is the
        // fresh game and the slot on disk is the one that failed to restore; writing here
        // would overwrite it with no backup. Before the first tick the slots are newer (L4).
        if self.phase == HandlePhase::Running
            && self.ticked
            && let Err(error) = self
                .saves
                .on_exit_active(&mut self.runtime, &mut self.services)
        {
            self.cb
                .log(0, &format!("device_lost: save failed: {error}"));
        }
        self.saves.drain();
        let message = format!("GPU device lost: {reason}");
        self.fail(FaultCode::DeviceLost, &message, EH_RECOVERY_RESTART);
        // The handle is FAULTED: the caller's own fault is a no-op and the call reports it.
        Err(message)
    }
}
