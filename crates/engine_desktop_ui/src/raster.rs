//! Fast-path cache checks, layout resolution, and raster orchestration for `NativeUi`.
use super::*;

impl NativeUi {
    pub(super) fn render_raster(
        &mut self,
        world: &EngineWorld,
        target: RasterTarget<'_>,
        images: &NativeUiImages,
        projections: &engine_features::UiWorldProjections,
        elapsed_ms: u64,
        world_cache_key: Option<u64>,
    ) -> Result<&NativeUiFrame, String> {
        let RasterTarget {
            size_pt: [width, height],
            scale: raster_scale,
            options,
        } = target;
        if !raster_scale.is_finite() || raster_scale <= 0. || raster_scale > 16. {
            return Err("Native UI raster scale must be above 0 and at most 16".into());
        }
        if width == 0
            || height == 0
            || width > MAX_DIMENSION
            || height > MAX_DIMENSION
            || width as usize * height as usize > MAX_PIXELS
        {
            return Err("Native UI viewport exceeds 4096 pixels per side or 32 MiB overlay".into());
        }
        let steady_timers_idle = self.released.is_empty()
            && self.frame.layout.popups.is_empty()
            && self.collection_touch.entity.is_none()
            && self.collection_touch.pointer.is_none();
        let [est_rw, est_rh] = [width, height].map(|points| {
            if raster_scale == 1. {
                points
            } else {
                (points as f32 * raster_scale - 1e-3).ceil().max(1.) as u32
            }
        });
        let img_fp = images_fingerprint(images);
        // After a GPU-drawn frame `rgba` no longer holds this frame's pixels.
        let pixels_current =
            self.frame.rgba.len() == self.frame.width as usize * self.frame.height as usize * 4;
        // Zero-UI O(1) fast path: when the world has no UI elements/text and no prior UI state
        // or drag ghost exists, reuse the blank frame without running layout or validation.
        if pixels_current
            && !world.has_component_type::<UiElement>()
            && !world.has_component_type::<UiText>()
            && self.nodes.is_empty()
            && self.drag.feedback.is_none()
            && self.focused.is_none()
            && self.touches.is_empty()
            && self.pending_controls.is_empty()
            && self.pulses.is_empty()
            && steady_timers_idle
            && self.frame.width == est_rw
            && self.frame.height == est_rh
            && self.frame.layout.elements.is_empty()
            && self.frame.layout.grid.is_none()
            && self.frame.layout.viewport == [width as f32, height as f32]
            && self
                .painted_raster
                .as_ref()
                .is_some_and(|r| r.0 == raster_scale.to_bits() && r.1 == *options && r.2 == img_fp)
        {
            self.last_dirty_rects = Some(Vec::new());
            return Ok(&self.frame);
        }
        // Caller-keyed steady-state O(1) fast path: between simulation ticks (e.g. 120-240 Hz
        // draw frames with identical world key, interactions, viewport, and projections), skip
        // redundant layout resolution, widget reconciliation, and deep node comparisons.
        if let Some(world_key) = world_cache_key
            && pixels_current
            && steady_timers_idle
            && self.steady_cache.as_ref().is_some_and(|cached| {
                cached.world_key == world_key
                    && cached.interaction_epoch == self.interaction_epoch
                    && cached.size == [width, height]
                    && cached.raster.0 == raster_scale.to_bits()
                    && cached.raster.1 == *options
                    && cached.raster.2 == img_fp
                    && cached.projections == *projections
            })
        {
            self.last_dirty_rects = Some(Vec::new());
            return Ok(&self.frame);
        }
        Self::validate(world)?;
        self.scroll.retain(|id, _| {
            world
                .get::<UiLayout>(id)
                .is_some_and(|layout| layout.overflow == engine_features::UiOverflow::Scroll)
        });
        let request = UiLayoutRequest {
            device: self.device.clone(),
            viewport: [width as f32, height as f32],
            scroll: self.scroll.clone(),
        };
        let mut report = match world_cache_key {
            Some(key) => self
                .layout_cache
                .resolve_world_projected_with_key(world, &request, projections, key)?
                .clone(),
            None => self
                .layout_cache
                .resolve_world_projected(world, &request, projections)?
                .clone(),
        };
        let [width, height] = report
            .grid
            .as_ref()
            .map_or([width, height], |g| g.viewport.map(|v| v as u32));
        // Grid units are already pixels; everything else paints `raster_scale` per point.
        let grid_frame = report.grid.is_some();
        let raster_scale = if grid_frame { 1. } else { raster_scale };
        let [raster_width, raster_height] = [width, height].map(|points| {
            if raster_scale == 1. {
                points
            } else {
                (points as f32 * raster_scale - 1e-3).ceil().max(1.) as u32
            }
        });
        // A grid frame keeps its own unbounded-pixel path (`surface_overlay` subsamples it).
        if !grid_frame
            && (raster_width > MAX_DIMENSION
                || raster_height > MAX_DIMENSION
                || raster_width as usize * raster_height as usize > MAX_PIXELS)
        {
            return Err("Native UI raster exceeds 4096 pixels per side or 32 MiB overlay".into());
        }
        self.released
            .retain(|id, deadline| *deadline > elapsed_ms && report.elements.contains_key(id));
        self.focus_state.focused = self.focused.clone();
        self.focused = engine_features::ui_focus_transition(
            &report,
            &mut self.focus_state,
            engine_features::UiFocusCommand::Reconcile,
        );
        self.reconcile_popups(&mut report, elapsed_ms);
        self.widgets.reconcile(world, &report);
        self.widgets.project_collections(&mut report);
        self.collection_touch_command(
            &report,
            None,
            engine_features::UiCollectionTouchCommand::Frame { elapsed_ms },
        );
        self.widgets.project_collections(&mut report);
        // Only changed device drafts lost their presentation when reprojected.
        // Keep the public frame report and painted cells on the same observation.
        for (id, element) in &mut report.elements {
            if let Some(view) = &mut element.collection
                && view
                    .cells
                    .first()
                    .is_some_and(|cell| cell.presentation.is_none())
                && let Some(engine_features::UiWidget {
                    control: engine_features::UiWidgetKind::Collection { collection },
                    ..
                }) = world.get::<engine_features::UiWidget>(id)
                && collection.presentation.is_some()
            {
                engine_features::present_world_ui_collection(world, id, collection, view)?;
            }
        }
        self.widgets.pointer_move(self.pointer, &report);
        self.drag.synchronize(&report, world.tick());
        self.drag.flush(&report);
        self.drag
            .command(&report, engine_features::UiDragCommand::Reconcile);
        if self.world_projections != *projections {
            self.world_projections.clone_from(projections);
        }
        // The solver can clamp offsets after a resize or content change. Keep
        // the event accumulator aligned with the last admitted layout.
        for (id, offset) in &mut self.scroll {
            if let Some(node) = report.elements.get(id) {
                *offset = node.scroll;
            }
        }
        let mut bitmap_text = false;
        let mut bitmap_text_nonintegral = 0usize;
        let check_nonintegral = report.grid.is_none();
        // A device-scale raster is drawn 1:1 (or exactly ×d); a point-sized one is stretched.
        let nonintegral_scale = if raster_scale == 1. {
            self.device.as_ref().map_or(1., |d| d.scale)
        } else {
            raster_scale
        };
        for bitmap in report
            .elements
            .values()
            .filter(|e| e.visible)
            .flat_map(|e| {
                e.text.iter().chain(e.collection.iter().flat_map(|v| {
                    v.cells.iter().flat_map(|c| {
                        c.presentation
                            .iter()
                            .chain(c.buttons.iter().filter_map(|b| b.presentation.as_ref()))
                            .flat_map(|p| p.texts.iter().map(|p| &p.text))
                    })
                }))
            })
            .filter_map(|t| t.bitmap.as_ref())
            .filter(|b| !b.glyphs.is_empty())
        {
            bitmap_text = true;
            if check_nonintegral && (nonintegral_scale * f32::from(bitmap.scale)).fract() != 0. {
                bitmap_text_nonintegral += 1;
            }
        }
        self.bitmap_text_nonintegral = bitmap_text_nonintegral;
        self.grid_frame_oversized = report.grid.is_some()
            && self
                .device
                .as_ref()
                .is_some_and(|d| surface_oversized(d.surface));
        if self.grid_frame_oversized && !std::mem::replace(&mut self.oversized_warned, true) {
            eprintln!(
                "Native UI: the device surface exceeds the {MAX_DIMENSION} px / 8 Mi pixel \
                 expansion budget; the grid UI is drawn unexpanded and stretched"
            );
        }
        let nodes = self.build_render_nodes(world, &report, images, elapsed_ms)?;
        // Capture belongs to the observed control declaration. Reusing an ID
        // for a changed control must not deliver old pointer/key observations.
        let eligible = |id: &String| {
            nodes.get(id).is_some_and(|node| {
                node.resolved.interactive
                    && self.nodes.get(id).is_some_and(|old| {
                        old.control == node.control
                            && old.ui.action == node.ui.action
                            && old.lifetime == node.lifetime
                            && old.resolved.drag_source.as_ref().map(|v| &v.source)
                                == node.resolved.drag_source.as_ref().map(|v| &v.source)
                    })
            })
        };
        self.touches.retain(|_, (id, _)| eligible(id));
        self.pending_controls.retain(|id, _| eligible(id));
        self.pulses.retain(&eligible);
        if self.pointer_owner.as_ref().is_some_and(|id| !eligible(id)) {
            self.pointer_owner = None;
        }
        if self.key_owner.as_ref().is_some_and(|(_, id)| !eligible(id)) {
            self.key_owner = None;
        }
        let scale_bits = raster_scale.to_bits();
        let effective_snap = options.snap && !grid_frame;
        let raster_unchanged = self.painted_raster.as_ref().is_some_and(|r| {
            r.0 == scale_bits
                && r.1.snap == effective_snap
                && r.1.bleed == options.bleed
                && r.1.aliased_fonts == options.aliased_fonts
                && r.1.nearest_images == options.nearest_images
                && r.2 == img_fp
        });
        let changed = self.nodes != nodes
            || self.frame.width != raster_width
            || self.frame.height != raster_height
            || !raster_unchanged
            || self.painted_focus.as_deref() != self.painted_focus_id()
            || self.painted_drag != self.drag.feedback
            || self.frame.rgba.len() != raster_width as usize * raster_height as usize * 4;
        let can_incremental = changed
            && self.paint_epoch > 0
            && self.frame.width == raster_width
            && self.frame.height == raster_height
            && raster_unchanged
            && self.frame.rgba.len() == raster_width as usize * raster_height as usize * 4;
        let effective_options = RasterOptions {
            snap: effective_snap,
            ..options.clone()
        };
        let incremental_dirty = if can_incremental {
            let raster_ctx = Raster {
                scale: raster_scale,
                options: &effective_options,
            };
            let raster_size = [raster_width, raster_height];
            let mut raw_dirty = Vec::new();
            for (id, old_node) in &self.nodes {
                let new_node = nodes.get(id);
                let focus_changed = (self.painted_focus.as_deref() == Some(id.as_str()))
                    != (self.painted_focus_id() == Some(id.as_str()));
                let inherited_changed = new_node.is_some_and(|n| {
                    stylized::inherited_offset(old_node, &self.nodes)
                        != stylized::inherited_offset(n, &nodes)
                });
                if new_node != Some(old_node) || focus_changed || inherited_changed {
                    if let Some(b) = paint::node_paint_bounds_raster(
                        id,
                        old_node,
                        &self.nodes,
                        self.painted_focus.as_deref(),
                        raster_ctx,
                        raster_size,
                    ) {
                        raw_dirty.push(b);
                    }
                    if let Some(n) = new_node
                        && let Some(b) = paint::node_paint_bounds_raster(
                            id,
                            n,
                            &nodes,
                            self.painted_focus_id(),
                            raster_ctx,
                            raster_size,
                        )
                    {
                        raw_dirty.push(b);
                    }
                }
            }
            for (id, new_node) in &nodes {
                if !self.nodes.contains_key(id)
                    && let Some(b) = paint::node_paint_bounds_raster(
                        id,
                        new_node,
                        &nodes,
                        self.painted_focus_id(),
                        raster_ctx,
                        raster_size,
                    )
                {
                    raw_dirty.push(b);
                }
            }
            if self.painted_drag != self.drag.feedback {
                if let Some(old_drag) = &self.painted_drag
                    && let Some(b) = paint::drag_feedback_bounds_raster(
                        old_drag,
                        [width, height],
                        raster_ctx,
                        raster_size,
                    )
                {
                    raw_dirty.push(b);
                }
                if let Some(new_drag) = &self.drag.feedback
                    && let Some(b) = paint::drag_feedback_bounds_raster(
                        new_drag,
                        [width, height],
                        raster_ctx,
                        raster_size,
                    )
                {
                    raw_dirty.push(b);
                }
            }
            let coalesced = paint::coalesce_raster_dirty_rects(&raw_dirty, raster_size, 4);
            let dirty_pixels: u64 = coalesced
                .iter()
                .map(|r| u64::from(r[2]) * u64::from(r[3]))
                .sum();
            let total_pixels = u64::from(raster_width) * u64::from(raster_height);
            if dirty_pixels * 2 < total_pixels {
                Some(coalesced)
            } else {
                None
            }
        } else {
            None
        };
        self.nodes = nodes;
        self.frame.layout = report;
        if changed {
            let raster = (scale_bits, effective_options, img_fp);
            // Reuse existing RGBA backing buffer in-place to avoid 8-15 MiB allocations per HUD change.
            let needed = raster_width as usize * raster_height as usize * 4;
            let mut pixels = std::mem::take(&mut self.frame.rgba);
            let prev_paint_key = (self.paint_epoch > 0).then_some(self.frame.paint_key);
            if let Some(dirty_rects) = incremental_dirty {
                for &dirty in &dirty_rects {
                    clear_rgba_rect(&mut pixels, raster_width, dirty);
                    self.paint_frame_pixels(
                        world,
                        images,
                        [width, height],
                        paint::PaintSurface {
                            size: [raster_width, raster_height],
                            scale: raster_scale,
                            options: &raster.1,
                            pixels: &mut pixels,
                            dirty_clip: Some(dirty),
                        },
                    )?;
                }
                self.last_dirty_rects = Some(dirty_rects);
                self.last_dirty_from_key = prev_paint_key;
            } else {
                pixels.resize(needed, 0);
                clear_rgba_buffer(&mut pixels);
                self.paint_frame_pixels(
                    world,
                    images,
                    [width, height],
                    paint::PaintSurface {
                        size: [raster_width, raster_height],
                        scale: raster_scale,
                        options: &raster.1,
                        pixels: &mut pixels,
                        dirty_clip: None,
                    },
                )?;
                self.last_dirty_rects = None;
                self.last_dirty_from_key = None;
            }
            self.painted_drag = self.drag.feedback.clone();
            self.frame.bitmap_text = bitmap_text;
            self.frame.bleed = raster
                .1
                .bleed
                .then(|| self.bleed_color([width, height]))
                .flatten();
            self.frame.width = raster_width;
            self.frame.height = raster_height;
            self.frame.raster_scale = raster_scale;
            self.frame.rgba = pixels;
            self.painted_focus = self.painted_focus_id().map(str::to_owned);
            self.paint_epoch += 1;
            self.frame.paint_key =
                paint_key(self.paint_epoch, [raster_width, raster_height], &raster);
            self.painted_raster = Some(raster);
            self.gpu_last_paint_key = None;
        } else {
            self.last_dirty_rects = Some(Vec::new());
        }
        if let Some(world_key) = world_cache_key {
            if let Some(cached) = &mut self.steady_cache {
                cached.world_key = world_key;
                cached.interaction_epoch = self.interaction_epoch;
                cached.non_scroll_interaction_epoch = self.non_scroll_interaction_epoch;
                cached.size = [width, height];
                cached.raster.0 = scale_bits;
                if cached.raster.1 != *options {
                    cached.raster.1.clone_from(options);
                }
                cached.raster.2 = img_fp;
                if cached.projections != *projections {
                    cached.projections.clone_from(projections);
                }
            } else {
                self.steady_cache = Some(SteadyRenderKey {
                    world_key,
                    interaction_epoch: self.interaction_epoch,
                    non_scroll_interaction_epoch: self.non_scroll_interaction_epoch,
                    size: [width, height],
                    raster: (scale_bits, options.clone(), img_fp),
                    projections: projections.clone(),
                });
            }
        } else {
            self.steady_cache = None;
        }
        Ok(&self.frame)
    }
}
