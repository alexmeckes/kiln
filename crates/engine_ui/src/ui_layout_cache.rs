//! Structural and input-revision caching plus zero-DOM typed resource bindings for UI layout.
use super::*;
use crate::ui::UiBoundValue;

type TypedBindingFn = Box<dyn Fn(&EngineWorld, &str) -> Option<UiBoundValue<'static>>>;
type Digest128 = [u64; 2];

/// Fast deterministic two-lane 128-bit mixer for zero-allocation layout cache fingerprinting.
struct FastHasher {
    h0: u64,
    h1: u64,
}

impl FastHasher {
    #[inline]
    fn new() -> Self {
        Self {
            h0: 0xcbf2_9ce4_8422_2325,
            h1: 0x517c_c1b7_2722_0a95,
        }
    }

    #[inline]
    fn write_u64(&mut self, v: u64) {
        self.h0 = (self.h0 ^ v).wrapping_mul(0x1000_0000_01b3);
        self.h1 = (self.h1 ^ v.rotate_left(29)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }

    #[inline]
    fn write_bytes(&mut self, bytes: &[u8]) {
        let (chunks, rem) = bytes.as_chunks::<8>();
        for &chunk in chunks {
            self.write_u64(u64::from_le_bytes(chunk));
        }
        if !rem.is_empty() {
            let mut buf = [0u8; 8];
            buf[..rem.len()].copy_from_slice(rem);
            self.write_u64(u64::from_le_bytes(buf));
        }
    }

    #[inline]
    fn write_str(&mut self, s: &str) {
        self.write_u64(s.len() as u64);
        self.write_bytes(s.as_bytes());
    }

    #[inline]
    fn write_f32(&mut self, v: f32) -> bool {
        if !v.is_finite() {
            return false;
        }
        self.write_u64(u64::from(v.to_bits()));
        true
    }

    #[inline]
    fn write_f32_slice(&mut self, vals: &[f32]) -> bool {
        for &v in vals {
            if !self.write_f32(v) {
                return false;
            }
        }
        true
    }

    #[inline]
    fn finish(self) -> Digest128 {
        let a = self.h0 ^ (self.h0 >> 33);
        let b = self.h1 ^ (self.h1 >> 31);
        [a, b]
    }
}

struct HashWriter<'a>(&'a mut FastHasher);

impl std::io::Write for HashWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write_bytes(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[inline]
fn hash_serde<T: Serialize>(h: &mut FastHasher, value: &T) -> bool {
    serde_json::to_writer(HashWriter(h), value).is_ok()
}

/// Registry of zero-DOM typed resource binding extractors.
///
/// Registering a typed extractor for a resource name lets UI text spans and progress
/// bars read directly from `world.resource::<T>()` without allocating an intermediate
/// `serde_json::Value` DOM tree on every layout evaluation.
#[derive(Default)]
pub struct UiTypedBindings {
    extractors: HashMap<String, TypedBindingFn>,
}

impl std::fmt::Debug for UiTypedBindings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UiTypedBindings")
            .field("count", &self.extractors.len())
            .finish()
    }
}

impl UiTypedBindings {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.extractors.is_empty()
    }

    pub fn len(&self) -> usize {
        self.extractors.len()
    }

    /// Register a typed extractor for `resource_name` reading directly from `world.resource::<T>()`.
    /// Returning `None` from `extractor` signals a missing JSON pointer (preserving exact errors).
    pub fn register<T, F>(&mut self, resource_name: impl Into<String>, extractor: F)
    where
        T: 'static,
        F: Fn(&T, &str) -> Option<UiBoundValue<'static>> + 'static,
    {
        self.extractors.insert(
            resource_name.into(),
            Box::new(move |world, pointer| {
                let resource = world.resource::<T>()?;
                extractor(resource, pointer)
            }),
        );
    }

    /// Resolve `(resource, pointer)` via a registered typed extractor if present.
    /// Returns `Ok(None)` when `resource` has no typed extractor (caller falls back to JSON).
    pub fn resolve(
        &self,
        world: &EngineWorld,
        resource: &str,
        pointer: &str,
    ) -> Result<Option<UiBoundValue<'static>>, String> {
        let Some(extractor) = self.extractors.get(resource) else {
            return Ok(None);
        };
        extractor(world, pointer)
            .map(Some)
            .ok_or_else(|| "UI binding JSON pointer is missing".to_owned())
    }
}

/// Telemetry counters for [`UiLayoutCache`] (strictly presentation diagnostics).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct UiLayoutCacheStats {
    pub hits: u64,
    pub misses: u64,
    pub keyed_fast_hits: u64,
    pub scroll_fast_hits: u64,
    pub typed_binding_hits: u64,
    pub json_binding_fallbacks: u64,
}

#[derive(Debug)]
pub(super) struct CachedScrollNode {
    pub(super) id: String,
    pub(super) children: Vec<usize>,
    pub(super) base_rect: [f32; 4],
    pub(super) base_inner: [f32; 4],
    pub(super) motion: [f32; 2],
    pub(super) scroll_max: [f32; 2],
    pub(super) scrollable: bool,
    pub(super) overflow_visible: bool,
    pub(super) node_visible: bool,
    pub(super) root_ancestor_visible: bool,
    pub(super) can_be_interactive: bool,
    pub(super) can_be_focusable: bool,
    pub(super) has_paint_clip: bool,
    pub(super) geometry_overflows: bool,
    /// Owner node indices corresponding 1:1 with `el.clip_masks`, populated only when `UiMask` is used.
    pub(super) mask_owners: Vec<usize>,
}

/// Scroll-invariant layout geometry snapshot allowing O(N) scroll-only updates with zero
/// text measurement, zero tree rebuilding, and zero `BTreeMap` key reallocations.
#[derive(Debug)]
pub(super) struct CachedScrollLayout {
    pub(super) viewport: [f32; 2],
    pub(super) roots: Vec<usize>,
    pub(super) nodes: Vec<CachedScrollNode>,
    pub(super) scrollable_ids: HashMap<String, usize>,
    pub(super) interactive_scratch: Vec<(usize, [f32; 4])>,
}

impl CachedScrollLayout {
    fn validate_scroll(&self, request: &UiLayoutRequest) -> Result<(), String> {
        request.validate()?;
        for id in request.scroll.keys() {
            if !self.scrollable_ids.contains_key(id.as_str()) {
                return Err(format!(
                    "UI scroll request {id} requires a scroll container and finite bounded offsets"
                ));
            }
        }
        Ok(())
    }

    fn apply_scroll(
        &mut self,
        request: &UiLayoutRequest,
        report: &mut UiLayoutReport,
    ) -> Result<(), String> {
        self.validate_scroll(request)?;
        report.focus_order.clear();
        report.diagnostics.clear();
        report.routing.eligible_controls.clear();
        report.routing.restorable_controls.clear();
        self.interactive_scratch.clear();

        let vp_clip = [0., 0., self.viewport[0], self.viewport[1]];
        let roots_len = self.roots.len();
        for r in 0..roots_len {
            let root_idx = self.roots[r];
            let ancestor_visible = self.nodes[root_idx].root_ancestor_visible;
            self.resolve_node(
                root_idx,
                ScrollResolveCtx {
                    offset: [0., 0.],
                    ancestor_clip: vp_clip,
                    ancestor_visible,
                },
                request,
                report,
            );
        }

        // Rebuild canonical eligible_controls (nodes are in canonical ascending ID order)
        // and restorable_controls (identical to focus_order when no UiFocusScope exists).
        for node in &self.nodes {
            if let Some(el) = report.elements.get(&node.id)
                && el.visible
            {
                report.routing.eligible_controls.push(node.id.clone());
            }
        }
        report
            .routing
            .restorable_controls
            .clone_from(&report.focus_order);

        let active_len = self.interactive_scratch.len();
        if active_len > 1 {
            self.interactive_scratch
                .sort_unstable_by_key(|(idx, _)| *idx);
            for i in 0..active_len {
                let (a_idx, a_rect) = self.interactive_scratch[i];
                for j in (i + 1)..active_len {
                    let (b_idx, b_rect) = self.interactive_scratch[j];
                    let overlap = intersection(a_rect, b_rect);
                    if overlap[2] > 0. && overlap[3] > 0. {
                        push_diagnostic(
                            &mut report.diagnostics,
                            "ui_interactive_overlap",
                            &self.nodes[a_idx].id,
                            Some(&self.nodes[b_idx].id),
                            "Visible interactive rectangles overlap; check z-order and hit routing",
                        );
                    }
                }
            }
        }
        Ok(())
    }

    fn resolve_node(
        &mut self,
        idx: usize,
        ctx: ScrollResolveCtx,
        request: &UiLayoutRequest,
        report: &mut UiLayoutReport,
    ) {
        let ScrollResolveCtx {
            offset,
            ancestor_clip,
            ancestor_visible,
        } = ctx;
        // As in the solver, motion moves this node and its whole subtree.
        let motion = self.nodes[idx].motion;
        let offset = [offset[0] - motion[0], offset[1] - motion[1]];
        let base_rect = self.nodes[idx].base_rect;
        let base_inner = self.nodes[idx].base_inner;
        let rect = translated(base_rect, offset);
        let inner = translated(base_inner, offset);
        let clip = intersection(rect, ancestor_clip);
        let node_visible = self.nodes[idx].node_visible;
        let visible = ancestor_visible && node_visible && clip[2] > 0. && clip[3] > 0.;
        let interactive = visible && self.nodes[idx].can_be_interactive;
        let focusable = visible && self.nodes[idx].can_be_focusable;
        let scrollable = self.nodes[idx].scrollable;
        let scroll_max = self.nodes[idx].scroll_max;
        let scroll = if scrollable {
            let wanted = request
                .scroll
                .get(&self.nodes[idx].id)
                .copied()
                .unwrap_or([0.; 2]);
            [
                wanted[0].clamp(0., scroll_max[0]),
                wanted[1].clamp(0., scroll_max[1]),
            ]
        } else {
            [0.; 2]
        };

        let el = report
            .elements
            .get_mut(&self.nodes[idx].id)
            .expect("cached scroll element exists");
        el.rect = rect;
        el.clip = clip;
        el.paint_clip = self.nodes[idx].has_paint_clip.then_some(ancestor_clip);
        el.scroll = scroll;
        el.visible = visible;
        el.interactive = interactive;
        if !self.nodes[idx].mask_owners.is_empty() {
            let count = self.nodes[idx].mask_owners.len().min(crate::MAX_UI_MASKS);
            let mut rects = [[0.0f32; 4]; crate::MAX_UI_MASKS];
            for (m, dst) in rects.iter_mut().enumerate().take(count) {
                let owner_idx = self.nodes[idx].mask_owners[m];
                *dst = if owner_idx == idx {
                    rect
                } else {
                    report.elements[&self.nodes[owner_idx].id].rect
                };
            }
            let el = report
                .elements
                .get_mut(&self.nodes[idx].id)
                .expect("cached scroll element exists");
            for (m, mask) in el.clip_masks.iter_mut().enumerate().take(count) {
                mask.rect = rects[m];
            }
        }
        if focusable {
            report.focus_order.push(self.nodes[idx].id.clone());
        }
        if interactive {
            self.interactive_scratch.push((idx, clip));
        }
        if self.nodes[idx].geometry_overflows {
            push_diagnostic(
                &mut report.diagnostics,
                "ui_overflow",
                &self.nodes[idx].id,
                None,
                "Children exceed the inner content area",
            );
        }
        if ancestor_visible && node_visible && (clip[2] < rect[2] || clip[3] < rect[3]) {
            push_diagnostic(
                &mut report.diagnostics,
                "ui_clipped",
                &self.nodes[idx].id,
                None,
                "Element is partially or fully clipped by viewport or ancestor",
            );
        }
        if interactive && (clip[2] < 44. || clip[3] < 32.) {
            push_diagnostic(
                &mut report.diagnostics,
                "ui_small_hit_target",
                &self.nodes[idx].id,
                None,
                "Visible interactive target is smaller than 44 by 32 CSS pixels",
            );
        }

        let child_clip = if self.nodes[idx].overflow_visible {
            ancestor_clip
        } else {
            intersection(ancestor_clip, inner)
        };
        let child_visible = ancestor_visible && node_visible;
        let child_offset = [offset[0] + scroll[0], offset[1] + scroll[1]];
        let child_count = self.nodes[idx].children.len();
        for c in 0..child_count {
            let child_idx = self.nodes[idx].children[c];
            self.resolve_node(
                child_idx,
                ScrollResolveCtx {
                    offset: child_offset,
                    ancestor_clip: child_clip,
                    ancestor_visible: child_visible,
                },
                request,
                report,
            );
        }
    }
}

#[derive(Clone, Copy)]
struct ScrollResolveCtx {
    offset: [f32; 2],
    ancestor_clip: [f32; 4],
    ancestor_visible: bool,
}

#[inline]
fn push_diagnostic(
    diagnostics: &mut Vec<UiLayoutDiagnostic>,
    code: &str,
    entity: &str,
    related: Option<&str>,
    message: &str,
) {
    if diagnostics.len() < MAX_UI_DIAGNOSTICS - 1 {
        diagnostics.push(UiLayoutDiagnostic {
            code: code.into(),
            entity: entity.into(),
            related: related.map(str::to_owned),
            message: message.into(),
        });
    } else if diagnostics.len() == MAX_UI_DIAGNOSTICS - 1 {
        diagnostics.push(UiLayoutDiagnostic {
            code: "ui_diagnostics_truncated".into(),
            entity: entity.into(),
            related: None,
            message: "Further layout diagnostics omitted at256 entries".into(),
        });
    }
}

/// Structural and input-revision cache for resolved [`UiLayoutReport`] trees.
///
/// Pools [`UiLayoutScratch`], supports zero-DOM [`UiTypedBindings`], accelerates scroll-only
/// updates without re-measuring text or rebuilding trees, and hashes live `EngineWorld` UI
/// inputs without rebuilding `BTreeMap`s or `serde_json::Value` trees so steady-state HUD
/// evaluations return cached layouts with 100% bit-exact parity.
#[derive(Debug, Default)]
pub struct UiLayoutCache {
    pub(super) scratch: UiLayoutScratch,
    pub(super) typed_bindings: UiTypedBindings,
    pub(super) bound_json_scratch: Vec<(String, serde_json::Value)>,
    last_world_key: Option<(u64, Digest128, Digest128)>,
    last_input_digest: Option<(Digest128, Digest128)>,
    cached_report: Option<UiLayoutReport>,
    cached_scroll_layout: Option<CachedScrollLayout>,
    stats: UiLayoutCacheStats,
}

impl UiLayoutCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.last_world_key = None;
        self.last_input_digest = None;
        self.cached_report = None;
        self.cached_scroll_layout = None;
        self.bound_json_scratch.clear();
        self.scratch.shrink_to_cap();
    }

    pub fn stats(&self) -> UiLayoutCacheStats {
        self.stats
    }

    pub fn typed_bindings(&self) -> &UiTypedBindings {
        &self.typed_bindings
    }

    pub fn typed_bindings_mut(&mut self) -> &mut UiTypedBindings {
        self.last_world_key = None;
        self.last_input_digest = None;
        self.cached_scroll_layout = None;
        &mut self.typed_bindings
    }

    pub fn register_typed_resource<T, F>(&mut self, resource_name: impl Into<String>, extractor: F)
    where
        T: 'static,
        F: Fn(&T, &str) -> Option<UiBoundValue<'static>> + 'static,
    {
        self.typed_bindings_mut()
            .register::<T, F>(resource_name, extractor);
    }

    pub fn resolve_world(
        &mut self,
        world: &EngineWorld,
        request: &UiLayoutRequest,
    ) -> Result<&UiLayoutReport, String> {
        static EMPTY_PROJECTIONS: std::sync::OnceLock<crate::UiWorldProjections> =
            std::sync::OnceLock::new();
        let empty = EMPTY_PROJECTIONS.get_or_init(BTreeMap::new);
        self.resolve_world_projected(world, request, empty)
    }

    pub fn resolve_world_projected(
        &mut self,
        world: &EngineWorld,
        request: &UiLayoutRequest,
        projections: &crate::UiWorldProjections,
    ) -> Result<&UiLayoutReport, String> {
        self.resolve_world_projected_inner(world, request, projections, None)
    }

    /// Resolve world UI layout with an optional monotonic caller-supplied `world_key`.
    /// When `world_key`, `request`, and `projections` all match the previous successful
    /// evaluation, returns the cached report in O(1) without scanning entities.
    /// When only `request.scroll` changed, re-applies scroll offsets in O(N) without
    /// re-measuring text or rebuilding the UI tree.
    pub fn resolve_world_projected_with_key(
        &mut self,
        world: &EngineWorld,
        request: &UiLayoutRequest,
        projections: &crate::UiWorldProjections,
        world_key: u64,
    ) -> Result<&UiLayoutReport, String> {
        self.resolve_world_projected_inner(world, request, projections, Some(world_key))
    }

    fn resolve_world_projected_inner(
        &mut self,
        world: &EngineWorld,
        request: &UiLayoutRequest,
        projections: &crate::UiWorldProjections,
        world_key: Option<u64>,
    ) -> Result<&UiLayoutReport, String> {
        // With device facts a grid derives its viewport from the surface and the
        // solver never reads the requested one, so painters and input may ask
        // with different values.
        let live_grid = world.has_component_type::<crate::UiGrid>()
            && world.iter::<crate::UiGrid>().next().is_some();
        let reads_viewport = request.device.is_none() || !live_grid;
        let non_scroll_digest = hash_request_non_scroll(request, projections, reads_viewport);
        let scroll_digest = hash_request_scroll(request);

        if let Some(key) = world_key
            && let Some((prev_key, prev_non_scroll, prev_scroll)) = self.last_world_key
            && prev_key == key
            && prev_non_scroll == non_scroll_digest
            && self.cached_report.is_some()
        {
            if prev_scroll == scroll_digest {
                self.stats.hits = self.stats.hits.saturating_add(1);
                self.stats.keyed_fast_hits = self.stats.keyed_fast_hits.saturating_add(1);
                return Ok(self.cached_report.as_ref().expect("cached report"));
            }
            if let Some(scroll_layout) = &mut self.cached_scroll_layout {
                let report = self.cached_report.as_mut().expect("cached report");
                scroll_layout.apply_scroll(request, report)?;
                self.last_world_key = Some((key, non_scroll_digest, scroll_digest));
                if let Some((base_digest, _)) = self.last_input_digest {
                    self.last_input_digest = Some((base_digest, scroll_digest));
                }
                self.stats.hits = self.stats.hits.saturating_add(1);
                self.stats.scroll_fast_hits = self.stats.scroll_fast_hits.saturating_add(1);
                return Ok(self.cached_report.as_ref().expect("cached report"));
            }
        }

        self.bound_json_scratch.clear();
        let (base_input_digest, typed_hits, json_fallbacks) = compute_world_ui_input_digest(
            world,
            non_scroll_digest,
            &self.typed_bindings,
            &mut self.bound_json_scratch,
        );
        self.stats.typed_binding_hits = self.stats.typed_binding_hits.saturating_add(typed_hits);
        self.stats.json_binding_fallbacks = self
            .stats
            .json_binding_fallbacks
            .saturating_add(json_fallbacks);

        if let Some(base_digest) = base_input_digest
            && let Some((prev_base, prev_scroll)) = self.last_input_digest
            && prev_base == base_digest
            && self.cached_report.is_some()
        {
            if prev_scroll == scroll_digest {
                if let Some(key) = world_key {
                    self.last_world_key = Some((key, non_scroll_digest, scroll_digest));
                }
                self.stats.hits = self.stats.hits.saturating_add(1);
                return Ok(self.cached_report.as_ref().expect("cached report"));
            }
            if let Some(scroll_layout) = &mut self.cached_scroll_layout {
                let report = self.cached_report.as_mut().expect("cached report");
                scroll_layout.apply_scroll(request, report)?;
                self.last_input_digest = Some((base_digest, scroll_digest));
                // The stored key still names this world; only its scroll moved.
                if let Some(key) = world_key {
                    self.last_world_key = Some((key, non_scroll_digest, scroll_digest));
                } else if let Some((_, _, scroll)) = &mut self.last_world_key {
                    *scroll = scroll_digest;
                }
                self.stats.hits = self.stats.hits.saturating_add(1);
                self.stats.scroll_fast_hits = self.stats.scroll_fast_hits.saturating_add(1);
                return Ok(self.cached_report.as_ref().expect("cached report"));
            }
        }

        self.stats.misses = self.stats.misses.saturating_add(1);
        static EMPTY_OVERRIDES: std::sync::OnceLock<
            BTreeMap<String, crate::ui_preview::UiPreviewPatch>,
        > = std::sync::OnceLock::new();
        let empty_overrides = EMPTY_OVERRIDES.get_or_init(BTreeMap::new);
        let typed_ref = (!self.typed_bindings.is_empty()).then_some(&self.typed_bindings);
        let mut scroll_snapshot = None;
        let report = resolve_from_source_projected_with_bindings(
            UiSource::World(world),
            request,
            empty_overrides,
            projections,
            &mut self.scratch,
            ResolveBindings {
                typed_bindings: typed_ref,
                bound_resources: &mut self.bound_json_scratch,
                scroll_snapshot_out: Some(&mut scroll_snapshot),
            },
        );
        self.bound_json_scratch.clear();
        match report {
            Ok(report) => {
                self.cached_report = Some(report);
                self.cached_scroll_layout = scroll_snapshot;
                self.last_input_digest = base_input_digest.map(|b| (b, scroll_digest));
                self.last_world_key = world_key.map(|key| (key, non_scroll_digest, scroll_digest));
                Ok(self.cached_report.as_ref().expect("cached report"))
            }
            Err(err) => {
                self.last_world_key = None;
                self.last_input_digest = None;
                self.cached_report = None;
                self.cached_scroll_layout = None;
                Err(err)
            }
        }
    }
}

fn hash_request_non_scroll(
    request: &UiLayoutRequest,
    projections: &crate::UiWorldProjections,
    reads_viewport: bool,
) -> Digest128 {
    let mut h = FastHasher::new();
    h.write_u64(u64::from(reads_viewport));
    if reads_viewport {
        h.write_u64(u64::from(request.viewport[0].to_bits()));
        h.write_u64(u64::from(request.viewport[1].to_bits()));
    }
    if let Some(device) = &request.device {
        h.write_u64(1);
        h.write_u64(u64::from(device.surface[0]));
        h.write_u64(u64::from(device.surface[1]));
        h.write_u64(u64::from(device.scale.to_bits()));
        if let Some(k) = device.pixel_k {
            h.write_u64(1);
            h.write_u64(u64::from(k));
        } else {
            h.write_u64(0);
        }
        h.write_u64(device.align[0] as u64);
        h.write_u64(device.align[1] as u64);
    } else {
        h.write_u64(0);
    }
    h.write_u64(projections.len() as u64);
    for (id, point) in projections {
        h.write_str(id);
        if let Some(pt) = point {
            h.write_u64(1);
            h.write_u64(u64::from(pt[0].to_bits()));
            h.write_u64(u64::from(pt[1].to_bits()));
        } else {
            h.write_u64(0);
        }
    }
    h.finish()
}

fn hash_request_scroll(request: &UiLayoutRequest) -> Digest128 {
    let mut h = FastHasher::new();
    h.write_u64(request.scroll.len() as u64);
    for (id, offset) in &request.scroll {
        h.write_str(id);
        h.write_u64(u64::from(offset[0].to_bits()));
        h.write_u64(u64::from(offset[1].to_bits()));
    }
    h.finish()
}

fn hash_ui_element(h: &mut FastHasher, ui: &UiElement) -> bool {
    let kind_tag: u64 = match ui.kind {
        UiKind::Text => 0,
        UiKind::Panel => 1,
        UiKind::Button => 2,
    };
    let anchor_tag: u64 = match ui.anchor {
        crate::UiAnchor::TopLeft => 0,
        crate::UiAnchor::TopRight => 1,
        crate::UiAnchor::TopCenter => 2,
        crate::UiAnchor::BottomCenter => 3,
        crate::UiAnchor::CenterLeft => 4,
        crate::UiAnchor::CenterRight => 5,
        crate::UiAnchor::BottomLeft => 6,
        crate::UiAnchor::BottomRight => 7,
        crate::UiAnchor::Center => 8,
    };
    h.write_u64(
        kind_tag
            | (anchor_tag << 4)
            | (u64::from(ui.visible) << 8)
            | (u64::from(ui.fit_viewport) << 9)
            | ((ui.z_index as u32 as u64) << 16),
    );
    if !h.write_f32_slice(&ui.rect)
        || !h.write_f32_slice(&ui.color)
        || !h.write_f32_slice(&ui.background)
        || !h.write_f32(ui.font_size)
    {
        return false;
    }
    h.write_str(&ui.text);
    if let Some(action) = &ui.action {
        h.write_u64(1);
        h.write_str(action);
    } else {
        h.write_u64(0);
    }
    if let Some(binding) = &ui.binding {
        h.write_u64(1);
        h.write_str(&binding.resource);
        h.write_str(&binding.pointer);
        h.write_str(&binding.format);
    } else {
        h.write_u64(0);
    }
    true
}

fn hash_ui_layout(h: &mut FastHasher, layout: &UiLayout) -> bool {
    if let Some(parent) = &layout.parent {
        h.write_u64(1);
        h.write_str(parent);
    } else {
        h.write_u64(0);
    }
    let dir_tag = match layout.direction {
        UiDirection::Overlay => 0u64,
        UiDirection::Row => 1,
        UiDirection::Column => 2,
        UiDirection::Grid => 3,
    };
    let align_tag = match layout.align {
        UiAlign::Start => 0u64,
        UiAlign::Center => 1,
        UiAlign::End => 2,
        UiAlign::Stretch => 3,
    };
    let justify_tag = match layout.justify {
        UiJustify::Start => 0u64,
        UiJustify::Center => 1,
        UiJustify::End => 2,
        UiJustify::SpaceBetween => 3,
    };
    let overflow_tag = match layout.overflow {
        UiOverflow::Visible => 0u64,
        UiOverflow::Clip => 1,
        UiOverflow::Scroll => 2,
    };
    h.write_u64(
        dir_tag
            | (align_tag << 4)
            | (justify_tag << 8)
            | (overflow_tag << 12)
            | (u64::from(layout.wrap) << 16)
            | ((layout.order as u32 as u64) << 24),
    );
    for len in [layout.width, layout.height] {
        if let Some(l) = len {
            let k = match l.kind {
                UiLengthKind::Auto => 1u64,
                UiLengthKind::Px => 2,
                UiLengthKind::Percent => 3,
                UiLengthKind::Fill => 4,
            };
            h.write_u64(k);
            if !h.write_f32(l.value) {
                return false;
            }
        } else {
            h.write_u64(0);
        }
    }
    if !h.write_f32_slice(&layout.min_size)
        || !h.write_f32_slice(&layout.max_size)
        || !h.write_f32_slice(&layout.padding)
        || !h.write_f32(layout.gap)
    {
        return false;
    }
    h.write_u64(layout.columns.len() as u64);
    h.write_f32_slice(&layout.columns)
}

fn hash_ui_text_and_bindings(
    h: &mut FastHasher,
    world: &EngineWorld,
    text: &UiText,
    typed_bindings: &UiTypedBindings,
    json_cache: &mut Vec<(String, serde_json::Value)>,
    typed_hits: &mut u64,
    json_fallbacks: &mut u64,
) -> bool {
    if !h.write_f32(text.line_height) || !h.write_f32(text.letter_spacing) {
        return false;
    }
    let wrap_tag = match text.wrap {
        crate::UiTextWrap::None => 0u64,
        crate::UiTextWrap::Word => 1,
        crate::UiTextWrap::Character => 2,
    };
    let align_tag = match text.align {
        crate::UiTextAlign::Start => 0u64,
        crate::UiTextAlign::Center => 1,
        crate::UiTextAlign::End => 2,
    };
    let valign_tag = match text.vertical_align {
        crate::UiTextAlign::Start => 0u64,
        crate::UiTextAlign::Center => 1,
        crate::UiTextAlign::End => 2,
    };
    h.write_u64(wrap_tag | (align_tag << 4) | (valign_tag << 8));
    h.write_u64(text.max_lines as u64);
    if let Some(bitmap) = &text.bitmap {
        h.write_u64(1u64 | (u64::from(bitmap.scale) << 8));
        h.write_str(&bitmap.font);
    } else {
        h.write_u64(0);
    }
    if let Some(shaping) = &text.shaping {
        h.write_u64(1);
        if !hash_serde(h, shaping) {
            return false;
        }
    } else {
        h.write_u64(0);
    }
    h.write_u64(text.spans.len() as u64);
    for span in &text.spans {
        h.write_str(&span.text);
        h.write_u64(
            u64::from(span.bold) | (u64::from(span.italic) << 1) | (u64::from(span.underline) << 2),
        );
        if let Some(fs) = span.font_size {
            h.write_u64(1);
            if !h.write_f32(fs) {
                return false;
            }
        } else {
            h.write_u64(0);
        }
        if let Some(c) = span.color {
            h.write_u64(1);
            if !h.write_f32_slice(&c) {
                return false;
            }
        } else {
            h.write_u64(0);
        }
        if let Some(binding) = &span.binding {
            h.write_u64(1);
            h.write_str(&binding.resource);
            h.write_str(&binding.pointer);
            h.write_str(&binding.format);
            match typed_bindings.resolve(world, &binding.resource, &binding.pointer) {
                Ok(Some(val)) => {
                    *typed_hits = typed_hits.saturating_add(1);
                    h.write_u64(1);
                    val.hash_into_u64(&mut h.h0, &mut h.h1);
                }
                Ok(None) => {
                    *json_fallbacks = json_fallbacks.saturating_add(1);
                    let resource = if let Some((_, cached)) =
                        json_cache.iter().find(|(n, _)| n == &binding.resource)
                    {
                        cached
                    } else {
                        let Ok(encoded) = world.resource_json(&binding.resource) else {
                            return false;
                        };
                        json_cache.push((binding.resource.clone(), encoded));
                        &json_cache.last().unwrap().1
                    };
                    let Some(pointed) = resource.pointer(&binding.pointer) else {
                        return false;
                    };
                    h.write_u64(2);
                    if !hash_serde(h, pointed) {
                        return false;
                    }
                }
                Err(_) => return false,
            }
        } else {
            h.write_u64(0);
        }
    }
    true
}

/// Compute an exact 128-bit revision digest over every live UI component and bound value in
/// `world`, combined with `non_scroll_digest`. Returns `None` if any non-finite float,
/// error-inducing binding, or over-capacity UI tree is encountered so the uncached validator runs.
/// Non-finite floats are caught only in directly hashed fields; components hashed as JSON
/// rely on component validation.
fn compute_world_ui_input_digest(
    world: &EngineWorld,
    non_scroll_digest: Digest128,
    typed_bindings: &UiTypedBindings,
    json_cache: &mut Vec<(String, serde_json::Value)>,
) -> (Option<Digest128>, u64, u64) {
    let mut typed_hits = 0u64;
    let mut json_fallbacks = 0u64;

    let has_layout = world.has_component_type::<UiLayout>();
    let has_style = world.has_component_type::<crate::UiStyle>();
    let has_world_anchor = world.has_component_type::<crate::UiWorldAnchor>();
    let has_popup = world.has_component_type::<crate::UiPopup>();
    let has_progress = world.has_component_type::<crate::UiProgress>();
    let has_image = world.has_component_type::<crate::UiImage>();
    let has_widget = world.has_component_type::<UiWidget>();
    let has_widget_state = world.has_component_type::<UiWidgetState>();
    let has_state = world.has_component_type::<UiState>();
    let has_locale = world.has_component_type::<crate::UiLocalized>();
    let has_text = world.has_component_type::<UiText>();
    let has_control = world.has_component_type::<UiControl>();
    let has_drag = world.has_component_type::<crate::UiDragSource>();
    let has_drag_state = world.has_component_type::<crate::UiDragSourceState>();
    let has_drop = world.has_component_type::<crate::UiDropTarget>();
    let has_focus = world.has_component_type::<crate::UiFocusScope>();
    let has_mask = world.has_component_type::<crate::UiMask>();
    let has_viewport = world.has_component_type::<crate::UiViewport>();
    let has_motion = world.has_component_type::<crate::UiMotion>();
    let has_grid = world.has_component_type::<crate::UiGrid>();
    let has_theme = world.has_component_type::<crate::UiTheme>();
    let has_bitmap_font = world.has_component_type::<crate::UiBitmapFont>();
    let has_font = world.has_component_type::<crate::UiFont>();

    let mut h = FastHasher::new();
    h.write_u64(non_scroll_digest[0]);
    h.write_u64(non_scroll_digest[1]);
    let flags: u64 = u64::from(has_layout)
        | (u64::from(has_style) << 1)
        | (u64::from(has_world_anchor) << 2)
        | (u64::from(has_popup) << 3)
        | (u64::from(has_progress) << 4)
        | (u64::from(has_image) << 5)
        | (u64::from(has_widget) << 6)
        | (u64::from(has_widget_state) << 7)
        | (u64::from(has_state) << 8)
        | (u64::from(has_locale) << 9)
        | (u64::from(has_text) << 10)
        | (u64::from(has_control) << 11)
        | (u64::from(has_drag) << 12)
        | (u64::from(has_drag_state) << 13)
        | (u64::from(has_drop) << 14)
        | (u64::from(has_focus) << 15)
        | (u64::from(has_mask) << 16)
        | (u64::from(has_viewport) << 17)
        | (u64::from(has_motion) << 18)
        | (u64::from(has_grid) << 19)
        | (u64::from(has_theme) << 20)
        | (u64::from(has_bitmap_font) << 21)
        | (u64::from(has_font) << 22);
    h.write_u64(flags);

    let mut count = 0usize;
    for (view, ui) in world.iter_views_with::<UiElement>() {
        count += 1;
        if count > MAX_UI_ELEMENTS {
            return (None, typed_hits, json_fallbacks);
        }
        h.write_str(view.id());
        // Focus routing reports every element's lifetime.
        h.write_u64(view.generation());
        if !hash_ui_element(&mut h, ui) {
            return (None, typed_hits, json_fallbacks);
        }
        if has_layout {
            if let Some(layout) = view.get::<UiLayout>() {
                h.write_u64(1);
                if !hash_ui_layout(&mut h, layout) {
                    return (None, typed_hits, json_fallbacks);
                }
            } else {
                h.write_u64(0);
            }
        }
        if has_state {
            if let Some(state) = view.get::<UiState>() {
                h.write_u64(1u64 | (u64::from(state.visible) << 1));
                h.write_str(&state.text);
            } else {
                h.write_u64(0);
            }
        }
        if has_text {
            if let Some(text) = view.get::<UiText>() {
                h.write_u64(1);
                if !hash_ui_text_and_bindings(
                    &mut h,
                    world,
                    text,
                    typed_bindings,
                    json_cache,
                    &mut typed_hits,
                    &mut json_fallbacks,
                ) {
                    return (None, typed_hits, json_fallbacks);
                }
            } else {
                h.write_u64(0);
            }
        }
        if has_motion {
            if let Some(motion) = view.get::<crate::UiMotion>() {
                h.write_u64(1);
                if !h.write_f32_slice(&motion.offset) {
                    return (None, typed_hits, json_fallbacks);
                }
            } else {
                h.write_u64(0);
            }
        }
        if has_progress {
            if let Some(progress) = view.get::<crate::UiProgress>() {
                let dir_tag = match progress.direction {
                    crate::UiProgressDirection::Right => 0u64,
                    crate::UiProgressDirection::Left => 1,
                    crate::UiProgressDirection::Up => 2,
                    crate::UiProgressDirection::Down => 3,
                };
                h.write_u64(1u64 | (dir_tag << 4));
                if !h.write_f32(progress.value)
                    || !h.write_f32(progress.min)
                    || !h.write_f32(progress.max)
                    || !h.write_f32_slice(&progress.color)
                    || !h.write_f32_slice(&progress.fill_inset)
                {
                    return (None, typed_hits, json_fallbacks);
                }
                if let Some(binding) = &progress.binding {
                    h.write_u64(1);
                    h.write_str(&binding.resource);
                    h.write_str(&binding.pointer);
                    match typed_bindings.resolve(world, &binding.resource, &binding.pointer) {
                        Ok(Some(val)) => {
                            typed_hits = typed_hits.saturating_add(1);
                            h.write_u64(1);
                            val.hash_into_u64(&mut h.h0, &mut h.h1);
                        }
                        Ok(None) => {
                            json_fallbacks = json_fallbacks.saturating_add(1);
                            let resource = if let Some((_, cached)) =
                                json_cache.iter().find(|(n, _)| n == &binding.resource)
                            {
                                cached
                            } else {
                                let Ok(encoded) = world.resource_json(&binding.resource) else {
                                    return (None, typed_hits, json_fallbacks);
                                };
                                json_cache.push((binding.resource.clone(), encoded));
                                &json_cache.last().unwrap().1
                            };
                            let Some(pointed) = resource.pointer(&binding.pointer) else {
                                return (None, typed_hits, json_fallbacks);
                            };
                            h.write_u64(2);
                            if !hash_serde(&mut h, pointed) {
                                return (None, typed_hits, json_fallbacks);
                            }
                        }
                        Err(_) => return (None, typed_hits, json_fallbacks),
                    }
                } else {
                    h.write_u64(0);
                }
            } else {
                h.write_u64(0);
            }
        }
        if has_style {
            if let Some(v) = view.get::<crate::UiStyle>() {
                h.write_u64(1);
                if !hash_serde(&mut h, v) {
                    return (None, typed_hits, json_fallbacks);
                }
            } else {
                h.write_u64(0);
            }
        }
        if has_image {
            if let Some(v) = view.get::<crate::UiImage>() {
                h.write_u64(1);
                if !hash_serde(&mut h, v) {
                    return (None, typed_hits, json_fallbacks);
                }
            } else {
                h.write_u64(0);
            }
        }
        if has_widget {
            if let Some(v) = view.get::<UiWidget>() {
                h.write_u64(1);
                if !hash_serde(&mut h, v) {
                    return (None, typed_hits, json_fallbacks);
                }
            } else {
                h.write_u64(0);
            }
        }
        if has_widget_state {
            if let Some(v) = view.get::<UiWidgetState>() {
                h.write_u64(1);
                if !hash_serde(&mut h, v) {
                    return (None, typed_hits, json_fallbacks);
                }
            } else {
                h.write_u64(0);
            }
        }
        if has_control {
            if let Some(v) = view.get::<UiControl>() {
                h.write_u64(1);
                if !hash_serde(&mut h, v) {
                    return (None, typed_hits, json_fallbacks);
                }
            } else {
                h.write_u64(0);
            }
        }
        if has_world_anchor {
            if let Some(v) = view.get::<crate::UiWorldAnchor>() {
                h.write_u64(1);
                if !hash_serde(&mut h, v) {
                    return (None, typed_hits, json_fallbacks);
                }
            } else {
                h.write_u64(0);
            }
        }
        if has_popup {
            if let Some(v) = view.get::<crate::UiPopup>() {
                h.write_u64(1);
                if !hash_serde(&mut h, v) {
                    return (None, typed_hits, json_fallbacks);
                }
            } else {
                h.write_u64(0);
            }
        }
        if has_mask {
            if let Some(v) = view.get::<crate::UiMask>() {
                h.write_u64(1);
                if !hash_serde(&mut h, v) {
                    return (None, typed_hits, json_fallbacks);
                }
            } else {
                h.write_u64(0);
            }
        }
        if has_viewport {
            if let Some(v) = view.get::<crate::UiViewport>() {
                h.write_u64(1);
                if !hash_serde(&mut h, v) {
                    return (None, typed_hits, json_fallbacks);
                }
            } else {
                h.write_u64(0);
            }
        }
        if has_focus {
            if let Some(v) = view.get::<crate::UiFocusScope>() {
                h.write_u64(1);
                if !hash_serde(&mut h, v) {
                    return (None, typed_hits, json_fallbacks);
                }
            } else {
                h.write_u64(0);
            }
        }
        if has_drag {
            if let Some(v) = view.get::<crate::UiDragSource>() {
                h.write_u64(1);
                if !hash_serde(&mut h, v) {
                    return (None, typed_hits, json_fallbacks);
                }
            } else {
                h.write_u64(0);
            }
        }
        if has_drag_state {
            if let Some(v) = view.get::<crate::UiDragSourceState>() {
                h.write_u64(1);
                h.write_u64(v.revision);
            } else {
                h.write_u64(0);
            }
        }
        if has_drop {
            if let Some(v) = view.get::<crate::UiDropTarget>() {
                h.write_u64(1);
                if !hash_serde(&mut h, v) {
                    return (None, typed_hits, json_fallbacks);
                }
            } else {
                h.write_u64(0);
            }
        }
        if has_locale {
            if let Some(v) = view.get::<crate::UiLocalized>() {
                h.write_u64(1);
                if !hash_serde(&mut h, v) {
                    return (None, typed_hits, json_fallbacks);
                }
            } else {
                h.write_u64(0);
            }
        }
    }
    h.write_u64(count as u64);

    if has_viewport {
        // The solver reads only how many pipelines exist and their view ids.
        // Post and camera settings stay out so changing them causes no miss.
        let mut pipelines = 0u64;
        for (id, pipeline) in world.iter::<engine_core::RenderPipeline>() {
            pipelines += 1;
            h.write_str(id);
            h.write_u64(pipeline.0.views.len() as u64);
            for view in &pipeline.0.views {
                h.write_str(&view.id);
            }
        }
        h.write_u64(pipelines);
    }
    if has_grid {
        for (id, grid) in world.iter::<crate::UiGrid>() {
            h.write_str(id);
            if !hash_serde(&mut h, grid) {
                return (None, typed_hits, json_fallbacks);
            }
        }
    }
    if has_theme {
        for (id, theme) in world.iter::<crate::UiTheme>() {
            h.write_str(id);
            if !hash_serde(&mut h, theme) {
                return (None, typed_hits, json_fallbacks);
            }
        }
    }
    if has_bitmap_font {
        for (id, font) in world.iter::<crate::UiBitmapFont>() {
            h.write_str(id);
            if !hash_serde(&mut h, font) {
                return (None, typed_hits, json_fallbacks);
            }
        }
    }
    if has_font {
        for (id, font) in world.iter::<crate::UiFont>() {
            // The hash pins the bytes; component admission rejects a mismatch.
            h.write_str(id);
            h.write_str(&font.sha256);
        }
    }
    if has_locale {
        for (id, cat) in world.iter::<crate::UiLocale>() {
            h.write_str(id);
            if !hash_serde(&mut h, cat) {
                return (None, typed_hits, json_fallbacks);
            }
        }
        for (id, st) in world.iter::<crate::UiLocaleState>() {
            h.write_str(id);
            if !hash_serde(&mut h, st) {
                return (None, typed_hits, json_fallbacks);
            }
        }
    }

    (Some(h.finish()), typed_hits, json_fallbacks)
}
