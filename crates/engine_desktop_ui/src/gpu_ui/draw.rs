//! Cached GPU draw-list orchestration, scroll fast paths, and layout reconciliation.

use super::emitter::check_gpu_eligibility;
use super::{GpuGlyphAtlasStats, GpuUiDrawListView, GpuUiFallbackReason};
use crate::*;

impl NativeUi {
    /// Diagnostics for the GPU-native glyph atlas cache.
    pub fn gpu_atlas_stats(&self) -> GpuGlyphAtlasStats {
        self.gpu_atlas.stats()
    }

    /// Reset the GPU glyph atlas cache (e.g. after a GPU device loss/reconstruction).
    pub fn invalidate_gpu_atlas(&mut self) {
        self.gpu_atlas.reset();
        self.gpu_last_paint_key = None;
    }

    fn refuse_gpu_frame(&mut self, reason: GpuUiFallbackReason) {
        self.gpu_last_fallback = Some(reason);
        self.gpu_scroll_only_eligible = false;
        self.gpu_quads.clear();
        self.gpu_textures.clear();
        self.gpu_texture_pages.clear();
        self.gpu_bitmap_text = false;
        self.gpu_frame_uploads.clear();
        self.gpu_last_paint_key = None;
    }

    /// Resolve UI layout and emit compact [`GpuUiQuad`] instances directly without allocating
    /// or rasterizing a full-frame RGBA8 CPU surface.
    ///
    /// When `eligible` is `false`, `quads` is empty and the caller should invoke
    /// [`Self::render_cpu_fallback_dirty`] to rasterize using the existing CPU dirty-rect path
    /// without re-running layout.
    pub fn emit_gpu_draw_list_cached(
        &mut self,
        world: &EngineWorld,
        width: u32,
        height: u32,
        images: &NativeUiImages,
        projections: &engine_features::UiWorldProjections,
        world_cache_key: Option<u64>,
    ) -> Result<GpuUiDrawListView<'_>, String> {
        let elapsed_ms = self
            .presentation_started
            .elapsed()
            .as_millis()
            .min(9_007_199_254_740_991) as u64;
        let default_options = RasterOptions::default();
        self.emit_gpu_draw_list_inner(
            world,
            RasterTarget {
                size_pt: [width, height],
                scale: 1.0,
                options: &default_options,
            },
            images,
            projections,
            elapsed_ms,
            world_cache_key,
        )
    }

    /// Scaled variant of [`Self::emit_gpu_draw_list_cached`] supporting custom raster scale & options.
    pub fn emit_gpu_draw_list_scaled(
        &mut self,
        world: &EngineWorld,
        target: RasterTarget<'_>,
        images: &NativeUiImages,
        projections: &engine_features::UiWorldProjections,
        world_cache_key: Option<u64>,
    ) -> Result<GpuUiDrawListView<'_>, String> {
        let elapsed_ms = self
            .presentation_started
            .elapsed()
            .as_millis()
            .min(9_007_199_254_740_991) as u64;
        self.emit_gpu_draw_list_inner(
            world,
            target,
            images,
            projections,
            elapsed_ms,
            world_cache_key,
        )
    }

    fn emit_gpu_draw_list_inner(
        &mut self,
        world: &EngineWorld,
        target: RasterTarget<'_>,
        images: &NativeUiImages,
        projections: &engine_features::UiWorldProjections,
        elapsed_ms: u64,
        world_cache_key: Option<u64>,
    ) -> Result<GpuUiDrawListView<'_>, String> {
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

        // Zero-UI O(1) fast path.
        if !world.has_component_type::<UiElement>()
            && !world.has_component_type::<UiText>()
            && self.nodes.is_empty()
            && self.drag.feedback.is_none()
            && self.focused.is_none()
            && self.touches.is_empty()
            && self.pending_controls.is_empty()
            && self.pulses.is_empty()
            && steady_timers_idle
            && self.gpu_last_paint_key == Some(self.frame.paint_key)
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
            self.gpu_frame_uploads.clear();
            return Ok(GpuUiDrawListView {
                width: self.frame.width,
                height: self.frame.height,
                raster_scale: self.frame.raster_scale,
                paint_key: self.frame.paint_key,
                changed: false,
                eligible: true,
                fallback_reason: None,
                quads: &self.gpu_quads,
                textures: &self.gpu_textures,
                bitmap_text: self.gpu_bitmap_text,
                atlas_uploads: &self.gpu_frame_uploads,
                atlas_reset: false,
                atlas_size: self.gpu_atlas.size(),
                layout: &self.frame.layout,
            });
        }

        // Steady-state O(1) cache hit when world key + interaction + viewport + projections match.
        if let Some(world_key) = world_cache_key
            && steady_timers_idle
            && self.gpu_last_paint_key == Some(self.frame.paint_key)
            && self.gpu_last_fallback.is_none()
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
            self.gpu_frame_uploads.clear();
            return Ok(GpuUiDrawListView {
                width: self.frame.width,
                height: self.frame.height,
                raster_scale: self.frame.raster_scale,
                paint_key: self.frame.paint_key,
                changed: false,
                eligible: true,
                fallback_reason: None,
                quads: &self.gpu_quads,
                textures: &self.gpu_textures,
                bitmap_text: self.gpu_bitmap_text,
                atlas_uploads: &self.gpu_frame_uploads,
                atlas_reset: false,
                atlas_size: self.gpu_atlas.size(),
                layout: &self.frame.layout,
            });
        }

        // Scroll-only fast path: when only scroll offsets changed on a steady GPU-eligible HUD
        // (same world_key, viewport, raster options, projections, and non-scroll interactions),
        // update resolved geometry in-place via `UiLayoutCache`'s O(N) scroll fast-path without
        // cloning the full `UiLayoutReport` or rebuilding `BTreeMap<String, Node>`.
        if let Some(world_key) = world_cache_key
            && steady_timers_idle
            && self.gpu_scroll_only_eligible
            && self.gpu_last_paint_key == Some(self.frame.paint_key)
            && self.gpu_last_fallback.is_none()
            && self.steady_cache.as_ref().is_some_and(|cached| {
                cached.world_key == world_key
                    && cached.non_scroll_interaction_epoch == self.non_scroll_interaction_epoch
                    && cached.size == [width, height]
                    && cached.raster.0 == raster_scale.to_bits()
                    && cached.raster.1 == *options
                    && cached.raster.2 == img_fp
                    && cached.projections == *projections
            })
        {
            let request = UiLayoutRequest {
                device: self.device.clone(),
                viewport: [width as f32, height as f32],
                scroll: self.scroll.clone(),
            };
            let report = self.layout_cache.resolve_world_projected_with_key(
                world,
                &request,
                projections,
                world_key,
            )?;
            if report.grid.is_none()
                && report.popups.is_empty()
                && report.elements.len() == self.nodes.len()
                && report.elements.len() == self.frame.layout.elements.len()
            {
                let mut all_matched = true;
                for (id, el) in &report.elements {
                    if let (Some(node), Some(frame_el)) = (
                        self.nodes.get_mut(id),
                        self.frame.layout.elements.get_mut(id),
                    ) {
                        node.resolved.rect = el.rect;
                        node.resolved.clip = el.clip;
                        node.resolved.paint_clip = el.paint_clip;
                        node.resolved.scroll = el.scroll;
                        node.resolved.visible = el.visible;
                        node.resolved.interactive = el.interactive;
                        if !el.clip_masks.is_empty() || !node.resolved.clip_masks.is_empty() {
                            node.resolved.clip_masks.clone_from(&el.clip_masks);
                        }
                        if el.scrollable
                            && let Some(t) = &el.text
                        {
                            node.text.clone_from(t);
                        }

                        frame_el.rect = el.rect;
                        frame_el.clip = el.clip;
                        frame_el.paint_clip = el.paint_clip;
                        frame_el.scroll = el.scroll;
                        frame_el.visible = el.visible;
                        frame_el.interactive = el.interactive;
                        if !el.clip_masks.is_empty() || !frame_el.clip_masks.is_empty() {
                            frame_el.clip_masks.clone_from(&el.clip_masks);
                        }
                        if el.scrollable {
                            frame_el.text.clone_from(&el.text);
                        }
                    } else {
                        all_matched = false;
                        break;
                    }
                }
                if all_matched {
                    self.frame
                        .layout
                        .focus_order
                        .clone_from(&report.focus_order);
                    self.frame
                        .layout
                        .diagnostics
                        .clone_from(&report.diagnostics);
                    self.frame
                        .layout
                        .routing
                        .eligible_controls
                        .clone_from(&report.routing.eligible_controls);
                    self.frame
                        .layout
                        .routing
                        .restorable_controls
                        .clone_from(&report.routing.restorable_controls);
                    for (id, offset) in &mut self.scroll {
                        if let Some(el) = report.elements.get(id) {
                            *offset = el.scroll;
                        }
                    }
                    if let Some(reason) = check_gpu_eligibility(&self.nodes, false) {
                        self.refuse_gpu_frame(reason);
                        return Ok(GpuUiDrawListView {
                            width: est_rw,
                            height: est_rh,
                            raster_scale,
                            paint_key: self.frame.paint_key,
                            changed: true,
                            eligible: false,
                            fallback_reason: Some(reason),
                            quads: &self.gpu_quads,
                            textures: &self.gpu_textures,
                            bitmap_text: self.gpu_bitmap_text,
                            atlas_uploads: &self.gpu_frame_uploads,
                            atlas_reset: false,
                            atlas_size: self.gpu_atlas.size(),
                            layout: &self.frame.layout,
                        });
                    }
                    let effective_options = self
                        .painted_raster
                        .as_ref()
                        .map(|r| r.1.clone())
                        .unwrap_or_else(|| options.clone());
                    if !self.emit_quads_from_nodes(
                        world,
                        images,
                        [width, height],
                        [est_rw, est_rh],
                        raster_scale,
                        &effective_options,
                    )? {
                        self.refuse_gpu_frame(GpuUiFallbackReason::Capacity);
                        return Ok(GpuUiDrawListView {
                            width: est_rw,
                            height: est_rh,
                            raster_scale,
                            paint_key: self.frame.paint_key,
                            changed: true,
                            eligible: false,
                            fallback_reason: self.gpu_last_fallback,
                            quads: &self.gpu_quads,
                            textures: &self.gpu_textures,
                            bitmap_text: self.gpu_bitmap_text,
                            atlas_uploads: &self.gpu_frame_uploads,
                            atlas_reset: false,
                            atlas_size: self.gpu_atlas.size(),
                            layout: &self.frame.layout,
                        });
                    }
                    self.frame.rgba.truncate(4);
                    let atlas_reset = self.gpu_atlas.take_pending(&mut self.gpu_frame_uploads);
                    self.paint_epoch += 1;
                    let raster_tuple = (raster_scale.to_bits(), effective_options, img_fp);
                    self.frame.paint_key =
                        paint_key(self.paint_epoch, [est_rw, est_rh], &raster_tuple);
                    self.gpu_last_paint_key = Some(self.frame.paint_key);
                    self.last_dirty_rects = None;
                    self.last_dirty_from_key = None;
                    if let Some(cached) = &mut self.steady_cache {
                        cached.interaction_epoch = self.interaction_epoch;
                    }
                    return Ok(GpuUiDrawListView {
                        width: self.frame.width,
                        height: self.frame.height,
                        raster_scale: self.frame.raster_scale,
                        paint_key: self.frame.paint_key,
                        changed: true,
                        eligible: true,
                        fallback_reason: None,
                        quads: &self.gpu_quads,
                        textures: &self.gpu_textures,
                        bitmap_text: self.gpu_bitmap_text,
                        atlas_uploads: &self.gpu_frame_uploads,
                        atlas_reset,
                        atlas_size: self.gpu_atlas.size(),
                        layout: &self.frame.layout,
                    });
                }
            }
        }

        if world_cache_key.is_none() || self.validated_world_key != world_cache_key {
            Self::validate(world)?;
            self.validated_world_key = world_cache_key;
        }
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
        let grid_frame = report.grid.is_some();
        let raster_scale = if grid_frame { 1. } else { raster_scale };
        let [raster_width, raster_height] = [width, height].map(|points| {
            if raster_scale == 1. {
                points
            } else {
                (points as f32 * raster_scale - 1e-3).ceil().max(1.) as u32
            }
        });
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
        for (id, offset) in &mut self.scroll {
            if let Some(node) = report.elements.get(id) {
                *offset = node.scroll;
            }
        }
        let nodes = self.build_render_nodes(world, &report, images, elapsed_ms)?;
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

        let fallback_reason = check_gpu_eligibility(&nodes, grid_frame);
        self.gpu_last_fallback = None;
        if let Some(reason) = fallback_reason {
            self.refuse_gpu_frame(reason);
            return Ok(GpuUiDrawListView {
                width: raster_width,
                height: raster_height,
                raster_scale,
                paint_key: self.frame.paint_key,
                changed: true,
                eligible: false,
                fallback_reason: Some(reason),
                quads: &self.gpu_quads,
                textures: &self.gpu_textures,
                bitmap_text: self.gpu_bitmap_text,
                atlas_uploads: &self.gpu_frame_uploads,
                atlas_reset: false,
                atlas_size: self.gpu_atlas.size(),
                layout: &self.frame.layout,
            });
        }

        let scale_bits = raster_scale.to_bits();
        let effective_snap = options.snap && !grid_frame;
        let raster_unchanged = self.painted_raster.as_ref().is_some_and(|r| {
            r.0 == scale_bits
                && r.1.snap == effective_snap
                && r.1.aliased_fonts == options.aliased_fonts
                && r.1.nearest_images == options.nearest_images
                && r.2 == img_fp
        });
        let changed = self.gpu_last_paint_key != Some(self.frame.paint_key)
            || self.nodes != nodes
            || self.frame.width != raster_width
            || self.frame.height != raster_height
            || !raster_unchanged
            || self.painted_focus.as_deref() != self.painted_focus_id()
            || self.painted_drag != self.drag.feedback;

        let previous_nodes = std::mem::replace(&mut self.nodes, nodes);
        let previous_layout = std::mem::replace(&mut self.frame.layout, report);
        self.gpu_scroll_only_eligible = !grid_frame
            && self.frame.layout.popups.is_empty()
            && self.drag.feedback.is_none()
            && self.focused.is_none()
            && self.touches.is_empty()
            && self.pending_controls.is_empty()
            && self.pulses.is_empty()
            && self.pointer_owner.is_none()
            && self.key_owner.is_none()
            && self.nodes.values().all(|n| {
                n.resolved.visual.is_none()
                    && n.resolved.widget.is_none()
                    && n.resolved.collection.is_none()
                    && n.resolved.drag_source.is_none()
            });

        let mut atlas_reset = false;
        if changed {
            let effective_options = RasterOptions {
                snap: effective_snap,
                ..options.clone()
            };
            let raster_tuple = (scale_bits, effective_options, img_fp);
            if !self.emit_quads_from_nodes(
                world,
                images,
                [width, height],
                [raster_width, raster_height],
                raster_scale,
                &raster_tuple.1,
            )? {
                // The CPU raster diffs against the frame it painted last.
                self.nodes = previous_nodes;
                self.frame.layout = previous_layout;
                self.refuse_gpu_frame(GpuUiFallbackReason::Capacity);
                return Ok(GpuUiDrawListView {
                    width: raster_width,
                    height: raster_height,
                    raster_scale,
                    paint_key: self.frame.paint_key,
                    changed: true,
                    eligible: false,
                    fallback_reason: self.gpu_last_fallback,
                    quads: &self.gpu_quads,
                    textures: &self.gpu_textures,
                    bitmap_text: self.gpu_bitmap_text,
                    atlas_uploads: &self.gpu_frame_uploads,
                    atlas_reset: false,
                    atlas_size: self.gpu_atlas.size(),
                    layout: &self.frame.layout,
                });
            }
            // The CPU pixels are now out of date: the next CPU frame repaints all of them.
            self.frame.rgba.truncate(4);
            atlas_reset = self.gpu_atlas.take_pending(&mut self.gpu_frame_uploads);

            self.painted_drag = self.drag.feedback.clone();
            self.frame.bitmap_text = self.gpu_bitmap_text;
            self.frame.width = raster_width;
            self.frame.height = raster_height;
            self.frame.raster_scale = raster_scale;
            self.painted_focus = self.painted_focus_id().map(str::to_owned);
            self.paint_epoch += 1;
            self.frame.paint_key = paint_key(
                self.paint_epoch,
                [raster_width, raster_height],
                &raster_tuple,
            );
            self.painted_raster = Some(raster_tuple);
            self.gpu_last_paint_key = Some(self.frame.paint_key);
            // CPU backing buffer was not updated for this GPU-native frame.
            self.last_dirty_rects = None;
            self.last_dirty_from_key = None;
        } else {
            self.gpu_frame_uploads.clear();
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

        Ok(GpuUiDrawListView {
            width: self.frame.width,
            height: self.frame.height,
            raster_scale: self.frame.raster_scale,
            paint_key: self.frame.paint_key,
            changed,
            eligible: true,
            fallback_reason: None,
            quads: &self.gpu_quads,
            textures: &self.gpu_textures,
            bitmap_text: self.gpu_bitmap_text,
            atlas_uploads: &self.gpu_frame_uploads,
            atlas_reset,
            atlas_size: self.gpu_atlas.size(),
            layout: &self.frame.layout,
        })
    }
}
