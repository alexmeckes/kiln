//! Host-only Live In-Window Desktop Entity Inspector & 3-Axis Viewport Gizmo (F4 toggle).
//!
//! Strictly host-side presentation and deterministic edit dispatch:
//! - Zero simulation or rendering overhead when closed (`enabled == false`).
//! - Never stored in checkpoints, snapshots, or `state_hash()`.
//! - Live Transform / Material / Light / Active / Script edits apply strictly through
//!   [`engine_core::Engine::edited_candidate`] so validation, reconcile systems, checkpoints,
//!   and determinism remain 100% intact.
//! - Rendered 100% on [`super::gpu_ui::GpuUiRenderer`] using compact instanced
//!   [`engine_desktop_ui::GpuUiQuad`] primitives and the shared 5x7 bitmap font atlas
//!   (zero CPU 4K raster fallback).
#![forbid(unsafe_code)]

use super::hud;
use engine_core::{
    Engine, EngineWorld, Light, Material, Presentation, RenderEntity, Shape, Transform,
};
use engine_desktop_ui::GpuUiQuad;
use engine_features::{ScriptComponent, ScriptState, ScriptValue};
use std::collections::BTreeMap;

/// Default grid snap step (world units) for gizmo drags & translation nudges when snap is on.
pub const DEFAULT_TRANSLATE_SNAP: f32 = 0.25;
/// Default rotation snap step (degrees) when snap is on.
pub const DEFAULT_ROTATE_SNAP_DEG: f32 = 15.0;
/// Default scale snap step when snap is on.
pub const DEFAULT_SCALE_SNAP: f32 = 0.1;
/// Default pixel hit radius around projected 3-axis gizmo shafts/tips.
pub const DEFAULT_GIZMO_HIT_RADIUS_PX: f32 = 12.0;

const MIN_SCALE: f32 = 0.001;
const MAX_SCALE: f32 = 10_000.0;
const MAX_TRANSLATION: f32 = 100_000.0;
const MAX_EMISSIVE: f32 = 20.0;
const MAX_LIGHT_INTENSITY: f32 = 100_000.0;

/// One world/local axis handle on the 3-axis viewport gizmo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GizmoAxis {
    X,
    Y,
    Z,
}

impl GizmoAxis {
    pub const ALL: [Self; 3] = [Self::X, Self::Y, Self::Z];

    #[inline]
    pub const fn unit_vec(self) -> [f32; 3] {
        match self {
            Self::X => [1.0, 0.0, 0.0],
            Self::Y => [0.0, 1.0, 0.0],
            Self::Z => [0.0, 0.0, 1.0],
        }
    }

    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::X => "X",
            Self::Y => "Y",
            Self::Z => "Z",
        }
    }

    #[inline]
    pub const fn index(self) -> usize {
        match self {
            Self::X => 0,
            Self::Y => 1,
            Self::Z => 2,
        }
    }

    #[inline]
    pub const fn color_rgba(self, highlighted: bool) -> [u8; 4] {
        match (self, highlighted) {
            (Self::X, false) => [238, 82, 83, 255],
            (Self::X, true) => [255, 148, 148, 255],
            (Self::Y, false) => [72, 219, 128, 255],
            (Self::Y, true) => [150, 255, 188, 255],
            (Self::Z, false) => [78, 168, 255, 255],
            (Self::Z, true) => [156, 214, 255, 255],
        }
    }
}

/// Interactive property row highlighted in the live inspector sidebar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum InspectorField {
    Active,
    #[default]
    PosX,
    PosY,
    PosZ,
    RotX,
    RotY,
    RotZ,
    ScaleX,
    ScaleY,
    ScaleZ,
    MatColorR,
    MatColorG,
    MatColorB,
    MatRoughness,
    MatMetallic,
    MatEmissive,
    LightIntensity,
    LightColorR,
    LightColorG,
    LightColorB,
    ScriptEnabled,
    ScriptReload,
}

/// Deterministic mutation request produced by the live inspector UI/hotkeys/gizmo.
#[derive(Clone, Debug, PartialEq)]
pub enum InspectorEdit {
    SetTranslation([f32; 3]),
    NudgeTranslation([f32; 3]),
    SetRotationEulerDeg([f32; 3]),
    NudgeRotationEulerDeg([f32; 3]),
    SetScale([f32; 3]),
    NudgeScale([f32; 3]),
    ResetTransform,
    SetMaterialColor([f32; 3]),
    SetMaterialRoughness(f32),
    SetMaterialMetallic(f32),
    SetMaterialEmissiveIntensity(f32),
    SetLightIntensity(f32),
    SetLightColor([f32; 3]),
    SetActive(bool),
    SetScriptEnabled(bool),
    ReloadScript,
}

/// Action returned by pure inspector input handlers for the host loop to execute.
#[derive(Clone, Debug, PartialEq)]
pub enum InspectorAction {
    Consumed,
    Close,
    TogglePause,
    SingleStep,
    ApplyEdit {
        entity_id: String,
        edit: InspectorEdit,
    },
    ReloadScript {
        entity_id: String,
    },
}

/// Closest raycast hit produced by CPU viewport picking against `RenderEntity` slices.
#[derive(Clone, Debug, PartialEq)]
pub struct RayPickHit {
    pub entity_id: String,
    pub distance: f32,
}

/// Screen-space projected 3-axis gizmo & selection wireframe bounds (in overlay raster pixels).
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectedGizmo {
    pub origin: [f32; 2],
    pub axes: [(GizmoAxis, [f32; 2]); 3],
    /// Screen-space `[min_x, min_y, max_x, max_y]` bounding box for corner selection brackets.
    pub bounds_rect: Option<[f32; 4]>,
    pub world_origin: [f32; 3],
    pub world_handle_len: f32,
}

/// Active mouse drag session along one gizmo axis.
#[derive(Clone, Debug, PartialEq)]
pub struct GizmoDragState {
    pub axis: GizmoAxis,
    pub entity_id: String,
    pub start_translation: [f32; 3],
    pub start_ray: Option<([f32; 3], [f32; 3])>,
    pub start_screen_pos: [f32; 2],
    pub projected_axis_vec: [f32; 2],
    pub world_handle_len: f32,
    pub current_delta: f32,
}

/// Compact host-only causal/tick activity summary for the selected entity.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EntityCausalSummary {
    pub last_modified_tick: Option<u64>,
    pub dirty_tags: Vec<&'static str>,
    pub active_components: Vec<&'static str>,
    pub recent_event: Option<String>,
}

/// Snapshot of an entity's live state used for panel rendering and keyboard editing.
#[derive(Clone, Debug, PartialEq)]
pub struct EntitySnapshot {
    pub id: String,
    pub label: String,
    pub entity_index: usize,
    pub entity_count: usize,
    pub tick: u64,
    pub active: bool,
    pub transform: Option<Transform>,
    pub euler_deg: [f32; 3],
    pub has_material: bool,
    pub has_shape: bool,
    pub color: Option<[f32; 3]>,
    pub roughness: f32,
    pub metallic: f32,
    pub emissive_intensity: f32,
    pub light: Option<engine_core::RenderLight>,
    pub script_enabled: Option<bool>,
    pub script_fuel_limit: Option<u32>,
    pub script_fuel_used: Option<u32>,
    pub script_error: Option<String>,
    pub script_vars: Vec<(String, String)>,
    pub causal: EntityCausalSummary,
}

impl EntitySnapshot {
    /// Ordered interactive fields currently applicable to this entity.
    pub fn available_fields(&self) -> Vec<InspectorField> {
        let mut fields = vec![InspectorField::Active];
        if self.transform.is_some() {
            fields.extend_from_slice(&[
                InspectorField::PosX,
                InspectorField::PosY,
                InspectorField::PosZ,
                InspectorField::RotX,
                InspectorField::RotY,
                InspectorField::RotZ,
                InspectorField::ScaleX,
                InspectorField::ScaleY,
                InspectorField::ScaleZ,
            ]);
        }
        if self.has_material || self.has_shape {
            fields.extend_from_slice(&[
                InspectorField::MatColorR,
                InspectorField::MatColorG,
                InspectorField::MatColorB,
                InspectorField::MatRoughness,
                InspectorField::MatMetallic,
                InspectorField::MatEmissive,
            ]);
        }
        if self.light.is_some() {
            fields.extend_from_slice(&[
                InspectorField::LightIntensity,
                InspectorField::LightColorR,
                InspectorField::LightColorG,
                InspectorField::LightColorB,
            ]);
        }
        if self.script_enabled.is_some() {
            fields
                .extend_from_slice(&[InspectorField::ScriptEnabled, InspectorField::ScriptReload]);
        }
        fields
    }
}

#[derive(Clone, Debug, PartialEq)]
struct TrackedEntityState {
    tick: u64,
    active: bool,
    transform: Option<Transform>,
    material: Option<Material>,
    shape_color: Option<[f32; 3]>,
    light: Option<engine_core::RenderLight>,
    script_enabled: Option<bool>,
    script_fuel: Option<u32>,
    last_modified_tick: Option<u64>,
    dirty_tags: Vec<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PanelHitAction {
    PrevEntity,
    NextEntity,
    TogglePlayPause,
    SingleStep,
    ToggleSnap,
    ResetTransform,
    ToggleActive,
    SelectField(InspectorField),
    DecField(InspectorField),
    IncField(InspectorField),
}

#[derive(Clone, Copy, Debug)]
struct PanelHitRegion {
    rect: [f32; 4],
    action: PanelHitAction,
}

/// Host-only live in-window desktop entity inspector and 3-axis gizmo controller.
#[derive(Default)]
pub struct LiveInspector {
    pub enabled: bool,
    pub selected_id: Option<String>,
    pub active_field: InspectorField,
    pub snap_enabled: bool,
    pub hovered_axis: Option<GizmoAxis>,
    pub active_drag: Option<GizmoDragState>,
    pub projected_gizmo: Option<ProjectedGizmo>,
    pub panel_rect: Option<[f32; 4]>,
    pub last_status: Option<String>,
    hit_regions: Vec<PanelHitRegion>,
    tracked: BTreeMap<String, TrackedEntityState>,
}

impl LiveInspector {
    /// Toggle the live inspector overlay on/off (F4).
    /// Closing clears transient drag/gizmo state so zero work runs while hidden.
    pub fn toggle(&mut self, engine: &Engine) -> bool {
        self.enabled = !self.enabled;
        if self.enabled {
            self.ensure_valid_selection(engine);
            self.observe_world(engine);
            self.set_status("INSPECTOR OPEN");
        } else {
            self.active_drag = None;
            self.hovered_axis = None;
            self.projected_gizmo = None;
            self.panel_rect = None;
            self.hit_regions.clear();
        }
        self.enabled
    }

    pub fn set_status(&mut self, msg: impl Into<String>) {
        let clean: String = msg
            .into()
            .chars()
            .filter(|c| !c.is_control())
            .take(44)
            .collect();
        self.last_status = Some(clean);
    }

    /// Collect deterministic sorted entity IDs present in the scene.
    pub fn entity_ids(engine: &Engine) -> Vec<String> {
        let pres = engine.presentation_ref();
        if !pres.is_empty() {
            let mut ids: Vec<String> = pres.iter().map(|e| e.id.clone()).collect();
            ids.sort();
            ids.dedup();
            return ids;
        }
        let mut ids = engine.world().ids();
        ids.sort();
        ids
    }

    /// Ensure `selected_id` points to a live entity if any exists.
    pub fn ensure_valid_selection(&mut self, engine: &Engine) -> Option<&str> {
        let ids = Self::entity_ids(engine);
        if ids.is_empty() {
            self.selected_id = None;
            return None;
        }
        let still_exists = self
            .selected_id
            .as_deref()
            .is_some_and(|sel| ids.binary_search_by(|id| id.as_str().cmp(sel)).is_ok());
        if !still_exists {
            self.selected_id = Some(ids[0].clone());
        }
        self.selected_id.as_deref()
    }

    /// Select a specific entity by UUID if it exists in the scene.
    pub fn select_entity(&mut self, engine: &Engine, id: &str) -> bool {
        let ids = Self::entity_ids(engine);
        if ids.binary_search_by(|cand| cand.as_str().cmp(id)).is_ok() {
            self.selected_id = Some(id.to_owned());
            self.active_drag = None;
            self.observe_world(engine);
            let label = engine
                .world()
                .label(id)
                .filter(|l| !l.is_empty())
                .unwrap_or(&id[..id.len().min(8)]);
            self.set_status(format!("SEL {label}"));
            true
        } else {
            false
        }
    }

    /// Cycle through scene entities forward (`delta > 0`) or backward (`delta < 0`).
    pub fn cycle_selection(&mut self, engine: &Engine, delta: isize) -> Option<String> {
        let ids = Self::entity_ids(engine);
        if ids.is_empty() {
            self.selected_id = None;
            return None;
        }
        let len = ids.len() as isize;
        let current_idx = self
            .selected_id
            .as_deref()
            .and_then(|sel| ids.binary_search_by(|id| id.as_str().cmp(sel)).ok())
            .map(|i| i as isize);
        let next_idx = match current_idx {
            Some(i) => (i + delta).rem_euclid(len) as usize,
            None => {
                if delta >= 0 {
                    0
                } else {
                    ids.len() - 1
                }
            }
        };
        let next_id = ids[next_idx].clone();
        self.selected_id = Some(next_id.clone());
        self.active_drag = None;
        self.observe_world(engine);
        let label = engine
            .world()
            .label(&next_id)
            .filter(|l| !l.is_empty())
            .unwrap_or(&next_id[..next_id.len().min(8)]);
        self.set_status(format!("SEL [{}/{}] {label}", next_idx + 1, ids.len()));
        Some(next_id)
    }

    /// Observe the selected entity at the current engine tick to track live causal/dirty changes.
    /// Does nothing when the inspector is closed (zero simulation overhead).
    pub fn observe_world(&mut self, engine: &Engine) {
        if !self.enabled {
            return;
        }
        let Some(id) = self.ensure_valid_selection(engine).map(str::to_owned) else {
            return;
        };
        let world = engine.world();
        let tick = engine.tick();
        let active = entity_is_active(world, &id);
        let transform = world.get::<Transform>(&id).cloned();
        let material = world.get::<Material>(&id).cloned();
        let shape_color = world.get::<Shape>(&id).map(|s| s.color);
        let light = world.get::<Light>(&id).map(|l| l.0.clone());
        let script_enabled = world.get::<ScriptComponent>(&id).map(|s| s.enabled);
        let script_fuel = world
            .resource::<ScriptState>()
            .and_then(|s| s.last_fuel_used.get(&id).copied());

        if let Some(prev) = self.tracked.get_mut(&id) {
            let mut dirty = Vec::new();
            if prev.transform != transform {
                dirty.push("TRN");
            }
            if prev.material != material || prev.shape_color != shape_color {
                dirty.push("MAT");
            }
            if prev.light != light {
                dirty.push("LGT");
            }
            if prev.active != active {
                dirty.push("ACT");
            }
            if prev.script_enabled != script_enabled
                || (prev.tick != tick && script_fuel.is_some_and(|f| f > 0))
            {
                dirty.push("SCR");
            }
            if !dirty.is_empty() {
                prev.last_modified_tick = Some(tick);
                prev.dirty_tags = dirty;
            } else if prev.tick != tick {
                prev.dirty_tags.clear();
            }
            prev.tick = tick;
            prev.active = active;
            prev.transform = transform;
            prev.material = material;
            prev.shape_color = shape_color;
            prev.light = light;
            prev.script_enabled = script_enabled;
            prev.script_fuel = script_fuel;
        } else {
            self.tracked.insert(
                id,
                TrackedEntityState {
                    tick,
                    active,
                    transform,
                    material,
                    shape_color,
                    light,
                    script_enabled,
                    script_fuel,
                    last_modified_tick: None,
                    dirty_tags: Vec::new(),
                },
            );
        }
    }

    /// Build a compact causal/tick activity summary for `entity_id`.
    pub fn causal_summary(&self, engine: &Engine, entity_id: &str) -> EntityCausalSummary {
        let world = engine.world();
        let active_components = collect_component_tags(world, entity_id);
        let recent_event = world
            .events()
            .iter()
            .rev()
            .find(|ev| ev.entity_id == entity_id)
            .map(|ev| format!("T{}:{}", ev.tick, ev.kind));
        let (last_modified_tick, dirty_tags) = self
            .tracked
            .get(entity_id)
            .map(|t| (t.last_modified_tick, t.dirty_tags.clone()))
            .unwrap_or((None, Vec::new()));
        EntityCausalSummary {
            last_modified_tick,
            dirty_tags,
            active_components,
            recent_event,
        }
    }

    /// Extract a full read-only [`EntitySnapshot`] for the currently selected entity.
    pub fn snapshot(&self, engine: &Engine) -> Option<EntitySnapshot> {
        let id = self.selected_id.as_deref()?;
        let causal = self.causal_summary(engine, id);
        inspect_entity(engine, id, &causal)
    }

    /// Test whether an overlay raster-space point lies inside the docked inspector sidebar.
    pub fn contains_point(&self, pos: [f32; 2]) -> bool {
        self.panel_rect.is_some_and(|r| point_in_rect(pos, r))
    }

    /// Update gizmo hover state from an overlay raster-space pointer coordinate.
    pub fn update_hover(&mut self, pointer_px: [f32; 2]) -> Option<GizmoAxis> {
        if !self.enabled || self.contains_point(pointer_px) {
            self.hovered_axis = None;
            return None;
        }
        self.hovered_axis = self
            .projected_gizmo
            .as_ref()
            .and_then(|g| hit_test_gizmo(g, pointer_px, DEFAULT_GIZMO_HIT_RADIUS_PX));
        self.hovered_axis
    }

    /// Begin a 3-axis gizmo drag if the pointer is over one of the projected handles.
    pub fn try_begin_gizmo_drag(
        &mut self,
        engine: &Engine,
        pointer_px: [f32; 2],
        ray: Option<([f32; 3], [f32; 3])>,
    ) -> Option<GizmoAxis> {
        if !self.enabled || self.contains_point(pointer_px) {
            return None;
        }
        let gizmo = self.projected_gizmo.as_ref()?;
        let axis = hit_test_gizmo(gizmo, pointer_px, DEFAULT_GIZMO_HIT_RADIUS_PX)?;
        let entity_id = self.selected_id.as_ref()?.clone();
        let start_translation = engine
            .world()
            .get::<Transform>(&entity_id)
            .map(|t| t.translation)?;
        let tip = gizmo.axes[axis.index()].1;
        let projected_axis_vec = [tip[0] - gizmo.origin[0], tip[1] - gizmo.origin[1]];
        self.active_drag = Some(GizmoDragState {
            axis,
            entity_id,
            start_translation,
            start_ray: ray,
            start_screen_pos: pointer_px,
            projected_axis_vec,
            world_handle_len: gizmo.world_handle_len,
            current_delta: 0.0,
        });
        self.hovered_axis = Some(axis);
        self.set_status(format!("DRAG +{}", axis.label()));
        Some(axis)
    }

    /// Update an active gizmo drag and return the deterministic `SetTranslation` edit to apply.
    pub fn update_gizmo_drag(
        &mut self,
        pointer_px: [f32; 2],
        cur_ray: Option<([f32; 3], [f32; 3])>,
    ) -> Option<(String, InspectorEdit)> {
        let drag = self.active_drag.as_mut()?;
        let snap = self.snap_enabled.then_some(DEFAULT_TRANSLATE_SNAP);
        let delta = if let (Some(start_ray), Some(cur_ray)) = (drag.start_ray, cur_ray) {
            compute_axis_drag_delta(drag.start_translation, drag.axis, start_ray, cur_ray, snap)
        } else {
            compute_screen_axis_drag_delta(
                drag.start_screen_pos,
                pointer_px,
                drag.projected_axis_vec,
                drag.world_handle_len,
                snap,
            )
        };
        if (delta - drag.current_delta).abs() < 1e-5 {
            return None;
        }
        drag.current_delta = delta;
        let mut next = drag.start_translation;
        let idx = drag.axis.index();
        next[idx] = clamp_finite(
            drag.start_translation[idx] + delta,
            -MAX_TRANSLATION,
            MAX_TRANSLATION,
        );
        let entity_id = drag.entity_id.clone();
        let axis_label = drag.axis.label();
        self.last_status = Some(format!(
            "DRAG +{axis_label} {delta:+.2}{}",
            if self.snap_enabled { " [SNAP]" } else { "" }
        ));
        Some((entity_id, InspectorEdit::SetTranslation(next)))
    }

    /// Finish an active gizmo drag, keeping the mutated transform.
    pub fn end_gizmo_drag(&mut self) -> bool {
        if let Some(drag) = self.active_drag.take() {
            self.set_status(format!(
                "MOVED +{} {:+.2}",
                drag.axis.label(),
                drag.current_delta
            ));
            true
        } else {
            false
        }
    }

    /// Cancel an active gizmo drag and return the restore edit for its original translation.
    pub fn cancel_gizmo_drag(&mut self) -> Option<(String, InspectorEdit)> {
        let drag = self.active_drag.take()?;
        self.set_status("DRAG CANCELLED");
        Some((
            drag.entity_id,
            InspectorEdit::SetTranslation(drag.start_translation),
        ))
    }

    /// Handle a click inside the sidebar panel hitboxes.
    pub fn handle_panel_click(
        &mut self,
        pointer_px: [f32; 2],
        engine: &Engine,
        shift: bool,
    ) -> Option<InspectorAction> {
        if !self.enabled || !self.contains_point(pointer_px) {
            return None;
        }
        let hit_action = self
            .hit_regions
            .iter()
            .rev()
            .find(|region| point_in_rect(pointer_px, region.rect))
            .map(|region| region.action);
        let Some(action) = hit_action else {
            return Some(InspectorAction::Consumed);
        };
        Some(match action {
            PanelHitAction::PrevEntity => {
                self.cycle_selection(engine, -1);
                InspectorAction::Consumed
            }
            PanelHitAction::NextEntity => {
                self.cycle_selection(engine, 1);
                InspectorAction::Consumed
            }
            PanelHitAction::TogglePlayPause => InspectorAction::TogglePause,
            PanelHitAction::SingleStep => InspectorAction::SingleStep,
            PanelHitAction::ToggleSnap => {
                self.snap_enabled = !self.snap_enabled;
                self.set_status(if self.snap_enabled {
                    "SNAP: ON"
                } else {
                    "SNAP: OFF"
                });
                InspectorAction::Consumed
            }
            PanelHitAction::ResetTransform => {
                if let Some(entity_id) = self.selected_id.clone() {
                    InspectorAction::ApplyEdit {
                        entity_id,
                        edit: InspectorEdit::ResetTransform,
                    }
                } else {
                    InspectorAction::Consumed
                }
            }
            PanelHitAction::ToggleActive => {
                self.active_field = InspectorField::Active;
                self.edit_active_field(engine, 1.0, shift, false)
                    .unwrap_or(InspectorAction::Consumed)
            }
            PanelHitAction::SelectField(field) => {
                self.active_field = field;
                if matches!(
                    field,
                    InspectorField::Active
                        | InspectorField::ScriptEnabled
                        | InspectorField::ScriptReload
                ) {
                    self.edit_active_field(engine, 1.0, shift, false)
                        .unwrap_or(InspectorAction::Consumed)
                } else {
                    InspectorAction::Consumed
                }
            }
            PanelHitAction::DecField(field) => {
                self.active_field = field;
                self.edit_active_field(engine, -1.0, shift, false)
                    .unwrap_or(InspectorAction::Consumed)
            }
            PanelHitAction::IncField(field) => {
                self.active_field = field;
                self.edit_active_field(engine, 1.0, shift, false)
                    .unwrap_or(InspectorAction::Consumed)
            }
        })
    }

    /// Handle keyboard controls while the inspector is open.
    /// Returns `Some(action)` when the inspector owns the key event, or `None` to pass through.
    pub fn handle_key(
        &mut self,
        code: &str,
        down: bool,
        repeat: bool,
        shift: bool,
        alt: bool,
        engine: &Engine,
    ) -> Option<InspectorAction> {
        if !self.enabled {
            return None;
        }
        // Consume key-up for inspector-owned hotkeys so gameplay never sees orphan releases.
        let owned = matches!(
            code,
            "Tab"
                | "BracketLeft"
                | "BracketRight"
                | "Space"
                | "Period"
                | "ArrowUp"
                | "ArrowDown"
                | "ArrowLeft"
                | "ArrowRight"
                | "Minus"
                | "Equal"
                | "Enter"
                | "KeyG"
                | "KeyR"
                | "KeyX"
                | "KeyY"
                | "KeyZ"
                | "KeyT"
                | "KeyL"
                | "Escape"
        );
        if !owned {
            return None;
        }
        if !down {
            return Some(InspectorAction::Consumed);
        }
        match code {
            "Escape" if !repeat => {
                if let Some((entity_id, edit)) = self.cancel_gizmo_drag() {
                    Some(InspectorAction::ApplyEdit { entity_id, edit })
                } else {
                    Some(InspectorAction::Close)
                }
            }
            "Tab" => {
                self.cycle_selection(engine, if shift { -1 } else { 1 });
                Some(InspectorAction::Consumed)
            }
            "BracketLeft" => {
                self.cycle_selection(engine, -1);
                Some(InspectorAction::Consumed)
            }
            "BracketRight" => {
                self.cycle_selection(engine, 1);
                Some(InspectorAction::Consumed)
            }
            "Space" if !repeat => Some(InspectorAction::TogglePause),
            "Period" => Some(InspectorAction::SingleStep),
            "KeyG" if !repeat => {
                self.snap_enabled = !self.snap_enabled;
                self.set_status(if self.snap_enabled {
                    "SNAP: ON"
                } else {
                    "SNAP: OFF"
                });
                Some(InspectorAction::Consumed)
            }
            "KeyR" if !repeat => {
                let entity_id = self.selected_id.clone()?;
                Some(InspectorAction::ApplyEdit {
                    entity_id,
                    edit: InspectorEdit::ResetTransform,
                })
            }
            "KeyT" if !repeat => {
                let snap = self.snapshot(engine)?;
                Some(InspectorAction::ApplyEdit {
                    entity_id: snap.id,
                    edit: InspectorEdit::SetActive(!snap.active),
                })
            }
            "KeyL" if !repeat => {
                let entity_id = self.selected_id.clone()?;
                Some(InspectorAction::ReloadScript { entity_id })
            }
            "KeyX" if !repeat => {
                self.active_field = match self.active_field {
                    InspectorField::PosX => InspectorField::RotX,
                    InspectorField::RotX => InspectorField::ScaleX,
                    _ => InspectorField::PosX,
                };
                Some(InspectorAction::Consumed)
            }
            "KeyY" if !repeat => {
                self.active_field = match self.active_field {
                    InspectorField::PosY => InspectorField::RotY,
                    InspectorField::RotY => InspectorField::ScaleY,
                    _ => InspectorField::PosY,
                };
                Some(InspectorAction::Consumed)
            }
            "KeyZ" if !repeat => {
                self.active_field = match self.active_field {
                    InspectorField::PosZ => InspectorField::RotZ,
                    InspectorField::RotZ => InspectorField::ScaleZ,
                    _ => InspectorField::PosZ,
                };
                Some(InspectorAction::Consumed)
            }
            "ArrowUp" => {
                self.step_active_field(engine, -1);
                Some(InspectorAction::Consumed)
            }
            "ArrowDown" => {
                self.step_active_field(engine, 1);
                Some(InspectorAction::Consumed)
            }
            "ArrowLeft" | "Minus" => self
                .edit_active_field(engine, -1.0, shift, alt)
                .or(Some(InspectorAction::Consumed)),
            "ArrowRight" | "Equal" => self
                .edit_active_field(engine, 1.0, shift, alt)
                .or(Some(InspectorAction::Consumed)),
            "Enter" if !repeat => self
                .edit_active_field(engine, 1.0, shift, alt)
                .or(Some(InspectorAction::Consumed)),
            _ => Some(InspectorAction::Consumed),
        }
    }

    fn step_active_field(&mut self, engine: &Engine, delta: isize) {
        let Some(snap) = self.snapshot(engine) else {
            return;
        };
        let fields = snap.available_fields();
        if fields.is_empty() {
            return;
        }
        let pos = fields
            .iter()
            .position(|&f| f == self.active_field)
            .map(|i| i as isize)
            .unwrap_or(0);
        let next = (pos + delta).rem_euclid(fields.len() as isize) as usize;
        self.active_field = fields[next];
    }

    fn edit_active_field(
        &self,
        engine: &Engine,
        dir: f32,
        shift: bool,
        alt: bool,
    ) -> Option<InspectorAction> {
        let snap = self.snapshot(engine)?;
        let mult = if shift {
            0.1
        } else if alt {
            5.0
        } else {
            1.0
        };
        let pos_step = if self.snap_enabled {
            DEFAULT_TRANSLATE_SNAP
        } else {
            0.25 * mult
        };
        let rot_step = if self.snap_enabled {
            DEFAULT_ROTATE_SNAP_DEG
        } else {
            5.0 * mult
        };
        let scale_step = if self.snap_enabled {
            DEFAULT_SCALE_SNAP
        } else {
            0.1 * mult
        };
        let unit_step = 0.05 * mult;

        let edit = match self.active_field {
            InspectorField::Active => InspectorEdit::SetActive(!snap.active),
            InspectorField::PosX => InspectorEdit::NudgeTranslation([dir * pos_step, 0.0, 0.0]),
            InspectorField::PosY => InspectorEdit::NudgeTranslation([0.0, dir * pos_step, 0.0]),
            InspectorField::PosZ => InspectorEdit::NudgeTranslation([0.0, 0.0, dir * pos_step]),
            InspectorField::RotX => {
                InspectorEdit::NudgeRotationEulerDeg([dir * rot_step, 0.0, 0.0])
            }
            InspectorField::RotY => {
                InspectorEdit::NudgeRotationEulerDeg([0.0, dir * rot_step, 0.0])
            }
            InspectorField::RotZ => {
                InspectorEdit::NudgeRotationEulerDeg([0.0, 0.0, dir * rot_step])
            }
            InspectorField::ScaleX => InspectorEdit::NudgeScale([dir * scale_step, 0.0, 0.0]),
            InspectorField::ScaleY => InspectorEdit::NudgeScale([0.0, dir * scale_step, 0.0]),
            InspectorField::ScaleZ => InspectorEdit::NudgeScale([0.0, 0.0, dir * scale_step]),
            InspectorField::MatColorR => {
                let mut c = snap.color.unwrap_or([1.0; 3]);
                c[0] = (c[0] + dir * unit_step).clamp(0.0, 1.0);
                InspectorEdit::SetMaterialColor(c)
            }
            InspectorField::MatColorG => {
                let mut c = snap.color.unwrap_or([1.0; 3]);
                c[1] = (c[1] + dir * unit_step).clamp(0.0, 1.0);
                InspectorEdit::SetMaterialColor(c)
            }
            InspectorField::MatColorB => {
                let mut c = snap.color.unwrap_or([1.0; 3]);
                c[2] = (c[2] + dir * unit_step).clamp(0.0, 1.0);
                InspectorEdit::SetMaterialColor(c)
            }
            InspectorField::MatRoughness => InspectorEdit::SetMaterialRoughness(
                (snap.roughness + dir * unit_step).clamp(0.0, 1.0),
            ),
            InspectorField::MatMetallic => InspectorEdit::SetMaterialMetallic(
                (snap.metallic + dir * unit_step).clamp(0.0, 1.0),
            ),
            InspectorField::MatEmissive => InspectorEdit::SetMaterialEmissiveIntensity(
                (snap.emissive_intensity + dir * 0.25 * mult).clamp(0.0, MAX_EMISSIVE),
            ),
            InspectorField::LightIntensity => {
                let cur = snap.light.as_ref()?.intensity;
                let step = (cur.abs() * 0.1).max(0.25) * mult;
                InspectorEdit::SetLightIntensity((cur + dir * step).clamp(0.0, MAX_LIGHT_INTENSITY))
            }
            InspectorField::LightColorR => {
                let mut c = snap.light.as_ref()?.color;
                c[0] = (c[0] + dir * unit_step).clamp(0.0, 1.0);
                InspectorEdit::SetLightColor(c)
            }
            InspectorField::LightColorG => {
                let mut c = snap.light.as_ref()?.color;
                c[1] = (c[1] + dir * unit_step).clamp(0.0, 1.0);
                InspectorEdit::SetLightColor(c)
            }
            InspectorField::LightColorB => {
                let mut c = snap.light.as_ref()?.color;
                c[2] = (c[2] + dir * unit_step).clamp(0.0, 1.0);
                InspectorEdit::SetLightColor(c)
            }
            InspectorField::ScriptEnabled => {
                let cur = snap.script_enabled?;
                InspectorEdit::SetScriptEnabled(!cur)
            }
            InspectorField::ScriptReload => {
                return Some(InspectorAction::ReloadScript { entity_id: snap.id });
            }
        };
        Some(InspectorAction::ApplyEdit {
            entity_id: snap.id,
            edit,
        })
    }

    /// Project the selected entity's 3-axis gizmo & selection wireframe using a caller-supplied
    /// world-to-normalized-surface projector (`[x, y, z] -> Option<[nx, ny, depth]>`).
    pub fn update_gizmo_projection<F>(
        &mut self,
        entities: &[RenderEntity],
        camera_eye: Option<[f32; 3]>,
        viewport: [u32; 2],
        project_fn: F,
    ) where
        F: FnMut(&[[f64; 3]]) -> Vec<Option<[f32; 3]>>,
    {
        if !self.enabled || viewport[0] == 0 || viewport[1] == 0 {
            self.projected_gizmo = None;
            return;
        }
        let Some(selected) = self
            .selected_id
            .as_deref()
            .and_then(|id| entities.iter().find(|e| e.id == id))
        else {
            self.projected_gizmo = None;
            return;
        };
        self.projected_gizmo = project_gizmo_with(selected, camera_eye, viewport, project_fn);
    }

    /// Emit 100% GPU-rendered [`GpuUiQuad`] instances for the 3-axis viewport gizmo,
    /// selection brackets, and right-docked translucent dark glass inspector sidebar.
    ///
    /// Guarantees:
    /// - Zero quads emitted when `!self.enabled` or viewport has zero area.
    /// - Zero panics for any viewport dimensions (including `[1, 1]`).
    /// - All emitted quad rects and clip rects are finite and non-negative in size.
    pub fn emit_gpu_quads(
        &mut self,
        engine: &Engine,
        paused: bool,
        read_only: bool,
        viewport: [u32; 2],
        font_page: u32,
        out: &mut Vec<GpuUiQuad>,
    ) {
        out.clear();
        self.hit_regions.clear();
        self.panel_rect = None;
        if !self.enabled || viewport[0] < 4 || viewport[1] < 4 {
            return;
        }
        let [vp_w, vp_h] = viewport;
        let clip = [0.0, 0.0, vp_w as f32, vp_h as f32];
        let scale: u32 = if vp_w >= 1400 { 2 } else { 1 };

        // 1) Viewport 3-axis gizmo & selection wireframe brackets (drawn beneath sidebar).
        if let Some(gizmo) = &self.projected_gizmo {
            emit_gizmo_quads(
                gizmo,
                self.hovered_axis,
                self.active_drag.as_ref(),
                self.snap_enabled,
                scale,
                clip,
                viewport,
                font_page,
                out,
            );
        }

        // 2) Right-docked translucent dark glass inspector sidebar panel.
        let margin = (8 * scale) as f32;
        let max_panel_w = (vp_w as f32 - margin * 2.0).max(0.0);
        if max_panel_w < 32.0 {
            return;
        }
        let panel_w = ((286 * scale) as f32).min(max_panel_w);
        let panel_x = (vp_w as f32 - panel_w - margin).max(margin);
        let panel_y = margin;
        let max_panel_h = (vp_h as f32 - margin * 2.0).max(0.0);
        if max_panel_h < 24.0 {
            return;
        }

        let snapshot = self.snapshot(engine);
        let pad = (7 * scale) as f32;
        let line_h = (11 * scale) as f32;
        let row_h = (13 * scale) as f32;
        let section_gap = (4 * scale) as f32;

        // Pre-compute required height so the glass panel hugs its content cleanly.
        let fields = snapshot
            .as_ref()
            .map(EntitySnapshot::available_fields)
            .unwrap_or_default();
        if !fields.is_empty() && !fields.contains(&self.active_field) {
            self.active_field = fields[0];
        }

        let mut content_h = pad * 2.0 + line_h * 3.0 + row_h + section_gap * 2.0; // header + entity + buttons + footer
        if let Some(snap) = &snapshot {
            content_h += (fields.len() as f32) * row_h + section_gap * 4.0;
            if snap.script_enabled.is_some() {
                content_h += line_h * (1.0 + snap.script_vars.len().min(2) as f32);
                if snap.script_error.is_some() {
                    content_h += line_h;
                }
            }
            content_h += line_h * 3.0; // causal activity lines
            if snap.causal.recent_event.is_some() {
                content_h += line_h;
            }
        } else {
            content_h += line_h * 2.0;
        }
        if self.last_status.is_some() {
            content_h += line_h;
        }
        let panel_h = content_h.min(max_panel_h);
        let panel_rect = [panel_x, panel_y, panel_w, panel_h];
        let panel_clip = [panel_x, panel_y, panel_x + panel_w, panel_y + panel_h];
        self.panel_rect = Some(panel_rect);

        // Glass background + subtle top accent strip.
        out.push(GpuUiQuad::rounded_box(
            panel_rect,
            clip,
            rgba_f32([10, 14, 22, 226]),
            rgba_f32([76, 128, 178, 235]),
            (5 * scale) as f32,
            (scale as f32).max(1.0),
        ));
        out.push(GpuUiQuad::solid(
            [
                panel_x + 1.0,
                panel_y + 1.0,
                (panel_w - 2.0).max(0.0),
                (2 * scale) as f32,
            ],
            panel_clip,
            rgba_f32([78, 168, 255, 220]),
        ));

        let mut y = panel_y + pad;
        let inner_x = panel_x + pad;
        let inner_w = (panel_w - pad * 2.0).max(0.0);
        let text_col = rgba_f32([232, 244, 255, 255]);
        let muted_col = rgba_f32([145, 168, 192, 255]);
        let accent_col = rgba_f32([110, 198, 255, 255]);

        // Header row: title + PLAY/PAUSED badge + READ-ONLY badge.
        hud::emit_bitmap_text_quads(
            "INSPECTOR [F4]",
            inner_x,
            y,
            scale,
            accent_col,
            panel_clip,
            viewport,
            font_page,
            out,
        );
        let state_badge = if read_only {
            "RO"
        } else if paused {
            "PAUSED"
        } else {
            "PLAY"
        };
        let state_col = if read_only {
            rgba_f32([220, 140, 255, 255])
        } else if paused {
            rgba_f32([245, 195, 65, 255])
        } else {
            rgba_f32([72, 224, 120, 255])
        };
        let badge_w = (state_badge.len() as f32) * (6 * scale) as f32;
        hud::emit_bitmap_text_quads(
            state_badge,
            (panel_x + panel_w - pad - badge_w).max(inner_x),
            y,
            scale,
            state_col,
            panel_clip,
            viewport,
            font_page,
            out,
        );
        y += line_h;

        // Toolbar row: [PLAY/PAUSE] [STEP] [SNAP] [RST]
        let btn_gap = (4 * scale) as f32;
        let btn_w = ((inner_w - btn_gap * 3.0) / 4.0).max(8.0);
        let btn_h = (11 * scale) as f32;
        let toolbar_buttons = [
            (
                if paused { "PLAY" } else { "PAUSE" },
                if paused {
                    rgba_f32([34, 72, 48, 235])
                } else {
                    rgba_f32([68, 56, 26, 235])
                },
                PanelHitAction::TogglePlayPause,
            ),
            (
                "STEP",
                rgba_f32([28, 44, 66, 235]),
                PanelHitAction::SingleStep,
            ),
            (
                if self.snap_enabled { "SNAP*" } else { "SNAP" },
                if self.snap_enabled {
                    rgba_f32([26, 68, 84, 240])
                } else {
                    rgba_f32([24, 32, 46, 230])
                },
                PanelHitAction::ToggleSnap,
            ),
            (
                "RESET",
                rgba_f32([56, 30, 36, 235]),
                PanelHitAction::ResetTransform,
            ),
        ];
        for (idx, (label, bg, hit_act)) in toolbar_buttons.into_iter().enumerate() {
            let bx = inner_x + (idx as f32) * (btn_w + btn_gap);
            let rect = [bx, y, btn_w, btn_h];
            out.push(GpuUiQuad::rounded_box(
                rect,
                panel_clip,
                bg,
                rgba_f32([90, 120, 150, 200]),
                (2 * scale) as f32,
                1.0,
            ));
            hud::emit_bitmap_text_quads(
                label,
                bx + (3 * scale) as f32,
                y + (2 * scale) as f32,
                scale,
                text_col,
                panel_clip,
                viewport,
                font_page,
                out,
            );
            self.hit_regions.push(PanelHitRegion {
                rect,
                action: hit_act,
            });
        }
        y += btn_h + section_gap;

        // Entity selector header or empty scene state.
        let Some(snap) = snapshot else {
            hud::emit_bitmap_text_quads(
                "NO ENTITIES IN SCENE",
                inner_x,
                y,
                scale,
                muted_col,
                panel_clip,
                viewport,
                font_page,
                out,
            );
            return;
        };

        // `< [1/N] LABEL >`
        let nav_w = (14 * scale) as f32;
        let prev_rect = [inner_x, y, nav_w, btn_h];
        let next_rect = [inner_x + inner_w - nav_w, y, nav_w, btn_h];
        for (rect, glyph, act) in [
            (prev_rect, "<", PanelHitAction::PrevEntity),
            (next_rect, ">", PanelHitAction::NextEntity),
        ] {
            out.push(GpuUiQuad::rounded_box(
                rect,
                panel_clip,
                rgba_f32([26, 36, 52, 235]),
                rgba_f32([84, 114, 146, 220]),
                (2 * scale) as f32,
                1.0,
            ));
            hud::emit_bitmap_text_quads(
                glyph,
                rect[0] + (4 * scale) as f32,
                rect[1] + (2 * scale) as f32,
                scale,
                text_col,
                panel_clip,
                viewport,
                font_page,
                out,
            );
            self.hit_regions.push(PanelHitRegion { rect, action: act });
        }
        let short_id = &snap.id[..snap.id.len().min(8)];
        let name_display = if snap.label.is_empty() {
            short_id
        } else {
            &snap.label
        };
        let header_text = format!(
            "[{}/{}] {:.18}",
            snap.entity_index + 1,
            snap.entity_count,
            name_display
        );
        hud::emit_bitmap_text_quads(
            &header_text,
            inner_x + nav_w + (4 * scale) as f32,
            y + (2 * scale) as f32,
            scale,
            text_col,
            panel_clip,
            viewport,
            font_page,
            out,
        );
        y += btn_h + (2 * scale) as f32;

        // Property rows.
        let mut last_section: Option<&'static str> = None;
        for field in fields {
            if y + row_h > panel_y + panel_h - line_h * 2.0 {
                break;
            }
            let section = field_section(field);
            if last_section != Some(section) {
                if last_section.is_some() {
                    y += (2 * scale) as f32;
                }
                // Divider rule
                out.push(GpuUiQuad::solid(
                    [inner_x, y, inner_w, 1.0],
                    panel_clip,
                    rgba_f32([56, 80, 108, 175]),
                ));
                y += (2 * scale) as f32;
                last_section = Some(section);
            }
            let selected = self.active_field == field;
            let row_rect = [inner_x, y, inner_w, row_h];
            if selected {
                out.push(GpuUiQuad::rounded_box(
                    row_rect,
                    panel_clip,
                    rgba_f32([32, 68, 108, 220]),
                    rgba_f32([100, 185, 255, 240]),
                    (2 * scale) as f32,
                    1.0,
                ));
            }
            self.hit_regions.push(PanelHitRegion {
                rect: row_rect,
                action: if field == InspectorField::Active {
                    PanelHitAction::ToggleActive
                } else {
                    PanelHitAction::SelectField(field)
                },
            });

            // Optional axis/color swatch pill on left of label.
            let mut label_x = inner_x + (3 * scale) as f32;
            if let Some(swatch) = field_swatch_color(field, &snap) {
                let sw = (5 * scale) as f32;
                let sh = (7 * scale) as f32;
                out.push(GpuUiQuad::solid(
                    [label_x, y + (3 * scale) as f32, sw, sh],
                    panel_clip,
                    swatch,
                ));
                label_x += sw + (3 * scale) as f32;
            }

            let (label, value_text, is_numeric) = format_field_row(field, &snap);
            hud::emit_bitmap_text_quads(
                label,
                label_x,
                y + (3 * scale) as f32,
                scale,
                if selected { accent_col } else { muted_col },
                panel_clip,
                viewport,
                font_page,
                out,
            );

            // Right-aligned value + clickable `[-]` `[+]` nudge buttons for numeric fields.
            if is_numeric {
                let step_btn_w = (12 * scale) as f32;
                let inc_rect = [
                    inner_x + inner_w - step_btn_w,
                    y + 1.0,
                    step_btn_w,
                    row_h - 2.0,
                ];
                let dec_rect = [
                    inc_rect[0] - step_btn_w - (2 * scale) as f32,
                    y + 1.0,
                    step_btn_w,
                    row_h - 2.0,
                ];
                for (r, sym, act) in [
                    (dec_rect, "-", PanelHitAction::DecField(field)),
                    (inc_rect, "+", PanelHitAction::IncField(field)),
                ] {
                    out.push(GpuUiQuad::rounded_box(
                        r,
                        panel_clip,
                        rgba_f32([22, 32, 46, 225]),
                        rgba_f32([72, 98, 128, 190]),
                        (2 * scale) as f32,
                        1.0,
                    ));
                    hud::emit_bitmap_text_quads(
                        sym,
                        r[0] + (3 * scale) as f32,
                        r[1] + (2 * scale) as f32,
                        scale,
                        text_col,
                        panel_clip,
                        viewport,
                        font_page,
                        out,
                    );
                    self.hit_regions.push(PanelHitRegion {
                        rect: r,
                        action: act,
                    });
                }
                let val_w = (value_text.len() as f32) * (6 * scale) as f32;
                let val_x = (dec_rect[0] - val_w - (4 * scale) as f32).max(label_x);
                hud::emit_bitmap_text_quads(
                    &value_text,
                    val_x,
                    y + (3 * scale) as f32,
                    scale,
                    text_col,
                    panel_clip,
                    viewport,
                    font_page,
                    out,
                );
            } else {
                let val_col = match field {
                    InspectorField::Active => {
                        if snap.active {
                            rgba_f32([72, 224, 120, 255])
                        } else {
                            rgba_f32([240, 96, 96, 255])
                        }
                    }
                    InspectorField::ScriptEnabled => {
                        if snap.script_enabled.unwrap_or(false) {
                            rgba_f32([72, 224, 120, 255])
                        } else {
                            rgba_f32([245, 195, 65, 255])
                        }
                    }
                    _ => accent_col,
                };
                let val_w = (value_text.len() as f32) * (6 * scale) as f32;
                hud::emit_bitmap_text_quads(
                    &value_text,
                    (inner_x + inner_w - val_w - (3 * scale) as f32).max(label_x),
                    y + (3 * scale) as f32,
                    scale,
                    val_col,
                    panel_clip,
                    viewport,
                    font_page,
                    out,
                );
            }
            y += row_h;
        }

        // Script runtime vars / fuel preview (read-only).
        if snap.script_enabled.is_some() && y + line_h < panel_y + panel_h - line_h {
            let fuel_used = snap.script_fuel_used.unwrap_or(0);
            let fuel_lim = snap.script_fuel_limit.unwrap_or(0);
            let fuel_line = format!("FUEL:{fuel_used}/{fuel_lim}");
            hud::emit_bitmap_text_quads(
                &fuel_line,
                inner_x + (3 * scale) as f32,
                y,
                scale,
                muted_col,
                panel_clip,
                viewport,
                font_page,
                out,
            );
            y += line_h;
            if let Some(err) = &snap.script_error
                && y + line_h < panel_y + panel_h - line_h
            {
                let err_line = format!("ERR:{err:.30}");
                hud::emit_bitmap_text_quads(
                    &err_line,
                    inner_x + (3 * scale) as f32,
                    y,
                    scale,
                    rgba_f32([245, 95, 95, 255]),
                    panel_clip,
                    viewport,
                    font_page,
                    out,
                );
                y += line_h;
            }
            for (k, v) in snap.script_vars.iter().take(2) {
                if y + line_h >= panel_y + panel_h - line_h {
                    break;
                }
                let var_line = format!("VAR {k:.10}={v:.14}");
                hud::emit_bitmap_text_quads(
                    &var_line,
                    inner_x + (3 * scale) as f32,
                    y,
                    scale,
                    rgba_f32([168, 224, 240, 255]),
                    panel_clip,
                    viewport,
                    font_page,
                    out,
                );
                y += line_h;
            }
        }

        // Causal & tick activity summary.
        if y + line_h < panel_y + panel_h - line_h {
            out.push(GpuUiQuad::solid(
                [inner_x, y, inner_w, 1.0],
                panel_clip,
                rgba_f32([56, 80, 108, 175]),
            ));
            y += (3 * scale) as f32;
            for line in format_causal_summary_lines(&snap) {
                if y + line_h > panel_y + panel_h - line_h {
                    break;
                }
                hud::emit_bitmap_text_quads(
                    &line,
                    inner_x + (2 * scale) as f32,
                    y,
                    scale,
                    rgba_f32([185, 212, 236, 255]),
                    panel_clip,
                    viewport,
                    font_page,
                    out,
                );
                y += line_h;
            }
        }

        // Optional status feedback line + compact hotkey footer pinned near bottom.
        if let Some(status) = &self.last_status
            && y + line_h <= panel_y + panel_h - line_h
        {
            hud::emit_bitmap_text_quads(
                status,
                inner_x + (2 * scale) as f32,
                y,
                scale,
                rgba_f32([120, 238, 175, 255]),
                panel_clip,
                viewport,
                font_page,
                out,
            );
        }
        let footer_y = (panel_y + panel_h - line_h).max(panel_y + pad);
        hud::emit_bitmap_text_quads(
            "TAB:ENT ARR:EDIT SPC:PLAY .:STEP G:SNAP",
            inner_x + (2 * scale) as f32,
            footer_y,
            scale,
            muted_col,
            panel_clip,
            viewport,
            font_page,
            out,
        );
    }
}

/// Format compact causal/tick activity lines for the selected entity snapshot.
pub fn format_causal_summary_lines(snapshot: &EntitySnapshot) -> Vec<String> {
    let mut lines = Vec::with_capacity(3);
    let mod_str = match snapshot.causal.last_modified_tick {
        Some(t) => format!("{t}"),
        None => "-".to_owned(),
    };
    let dirty_str = if snapshot.causal.dirty_tags.is_empty() {
        "CLEAN".to_owned()
    } else {
        snapshot.causal.dirty_tags.join(",")
    };
    lines.push(format!("T:{} MOD:{} {}", snapshot.tick, mod_str, dirty_str));
    let comp_str = if snapshot.causal.active_components.is_empty() {
        "NONE".to_owned()
    } else {
        snapshot.causal.active_components.join(" ")
    };
    lines.push(format!("COMP:{comp_str}"));
    if let Some(ev) = &snapshot.causal.recent_event {
        lines.push(format!("EVT {ev:.28}"));
    }
    lines
}

/// Inspect a single entity in `engine` and extract its live editable snapshot.
pub fn inspect_entity(
    engine: &Engine,
    entity_id: &str,
    causal: &EntityCausalSummary,
) -> Option<EntitySnapshot> {
    let world = engine.world();
    let ids = LiveInspector::entity_ids(engine);
    let entity_index = ids
        .binary_search_by(|cand| cand.as_str().cmp(entity_id))
        .ok()?;
    let label = world.label(entity_id).unwrap_or("").to_owned();
    let active = entity_is_active(world, entity_id);
    let transform = world.get::<Transform>(entity_id).cloned();
    let euler_deg = transform
        .as_ref()
        .map(|t| quat_to_euler_deg(t.rotation))
        .unwrap_or([0.0; 3]);
    let mat = world.get::<Material>(entity_id);
    let shape = world.get::<Shape>(entity_id);
    let color = mat.map(|m| m.color).or_else(|| shape.map(|s| s.color));
    let roughness = mat.map_or(0.65, |m| m.roughness);
    let metallic = mat.map_or(0.0, |m| m.metallic);
    let emissive_intensity =
        mat.map_or(0.0, |m| m.emissive[0].max(m.emissive[1]).max(m.emissive[2]));
    let light = world.get::<Light>(entity_id).map(|l| l.0.clone());
    let script = world.get::<ScriptComponent>(entity_id);
    let script_state = world.resource::<ScriptState>();
    let script_fuel_used = script_state.and_then(|s| s.last_fuel_used.get(entity_id).copied());
    let script_error = script_state.and_then(|s| {
        s.last_errors
            .iter()
            .rev()
            .find(|e| e.entity_id == entity_id)
            .map(|e| e.code.clone())
    });
    let script_vars = script_state
        .and_then(|s| s.entity_vars.as_btree().get(entity_id))
        .map(|vars| {
            vars.iter()
                .take(4)
                .map(|(k, v)| (k.clone(), format_script_value_short(v)))
                .collect()
        })
        .unwrap_or_default();

    Some(EntitySnapshot {
        id: entity_id.to_owned(),
        label,
        entity_index,
        entity_count: ids.len(),
        tick: engine.tick(),
        active,
        transform,
        euler_deg,
        has_material: mat.is_some(),
        has_shape: shape.is_some(),
        color,
        roughness,
        metallic,
        emissive_intensity,
        light,
        script_enabled: script.map(|s| s.enabled),
        script_fuel_limit: script.map(|s| s.fuel_limit),
        script_fuel_used,
        script_error,
        script_vars,
        causal: causal.clone(),
    })
}

/// Apply one [`InspectorEdit`] deterministically to an [`EngineWorld`].
/// Caller should invoke this inside [`Engine::edited_candidate`] so validation, reconcile
/// systems, checkpoints, and `state_hash()` invariants remain 100% intact.
pub fn apply_inspector_edit_to_world(
    world: &mut EngineWorld,
    entity_id: &str,
    edit: &InspectorEdit,
) -> Result<String, String> {
    if world.entity_handle(entity_id).is_none() {
        return Err(format!("Inspector target entity not found: {entity_id}"));
    }
    match edit {
        InspectorEdit::SetTranslation(t) => {
            let next = [
                clamp_finite(t[0], -MAX_TRANSLATION, MAX_TRANSLATION),
                clamp_finite(t[1], -MAX_TRANSLATION, MAX_TRANSLATION),
                clamp_finite(t[2], -MAX_TRANSLATION, MAX_TRANSLATION),
            ];
            let tr = world
                .get_mut::<Transform>(entity_id)
                .ok_or("Entity has no Transform component")?;
            tr.translation = next;
            Ok(format!("POS {:.2} {:.2} {:.2}", next[0], next[1], next[2]))
        }
        InspectorEdit::NudgeTranslation(delta) => {
            let tr = world
                .get_mut::<Transform>(entity_id)
                .ok_or("Entity has no Transform component")?;
            for (dst, &d) in tr.translation.iter_mut().zip(delta.iter()) {
                *dst = clamp_finite(*dst + d, -MAX_TRANSLATION, MAX_TRANSLATION);
            }
            let p = tr.translation;
            Ok(format!("POS {:.2} {:.2} {:.2}", p[0], p[1], p[2]))
        }
        InspectorEdit::SetRotationEulerDeg(deg) => {
            let q = euler_deg_to_quat(*deg);
            let tr = world
                .get_mut::<Transform>(entity_id)
                .ok_or("Entity has no Transform component")?;
            tr.rotation = q;
            Ok(format!("ROT {:.0} {:.0} {:.0}", deg[0], deg[1], deg[2]))
        }
        InspectorEdit::NudgeRotationEulerDeg(delta_deg) => {
            let tr = world
                .get_mut::<Transform>(entity_id)
                .ok_or("Entity has no Transform component")?;
            let mut euler = quat_to_euler_deg(tr.rotation);
            for (e, &d) in euler.iter_mut().zip(delta_deg.iter()) {
                *e = wrap_angle_deg(*e + d);
            }
            tr.rotation = euler_deg_to_quat(euler);
            Ok(format!(
                "ROT {:.0} {:.0} {:.0}",
                euler[0], euler[1], euler[2]
            ))
        }
        InspectorEdit::SetScale(s) => {
            let next = [
                clamp_finite(s[0], MIN_SCALE, MAX_SCALE),
                clamp_finite(s[1], MIN_SCALE, MAX_SCALE),
                clamp_finite(s[2], MIN_SCALE, MAX_SCALE),
            ];
            let tr = world
                .get_mut::<Transform>(entity_id)
                .ok_or("Entity has no Transform component")?;
            tr.scale = next;
            Ok(format!("SCL {:.2} {:.2} {:.2}", next[0], next[1], next[2]))
        }
        InspectorEdit::NudgeScale(delta) => {
            let tr = world
                .get_mut::<Transform>(entity_id)
                .ok_or("Entity has no Transform component")?;
            for (dst, &d) in tr.scale.iter_mut().zip(delta.iter()) {
                *dst = clamp_finite(*dst + d, MIN_SCALE, MAX_SCALE);
            }
            let s = tr.scale;
            Ok(format!("SCL {:.2} {:.2} {:.2}", s[0], s[1], s[2]))
        }
        InspectorEdit::ResetTransform => {
            let tr = world
                .get_mut::<Transform>(entity_id)
                .ok_or("Entity has no Transform component")?;
            *tr = Transform::default();
            Ok("TRANSFORM RESET".to_owned())
        }
        InspectorEdit::SetMaterialColor(rgb) => {
            let color = [
                clamp_finite(rgb[0], 0.0, 1.0),
                clamp_finite(rgb[1], 0.0, 1.0),
                clamp_finite(rgb[2], 0.0, 1.0),
            ];
            if let Some(mat) = world.get_mut::<Material>(entity_id) {
                mat.color = color;
            } else if let Some(shape) = world.get_mut::<Shape>(entity_id) {
                shape.color = color;
            } else {
                world.insert(entity_id, default_material_with_color(color))?;
            }
            Ok(format!(
                "COL {:.2} {:.2} {:.2}",
                color[0], color[1], color[2]
            ))
        }
        InspectorEdit::SetMaterialRoughness(val) => {
            let r = clamp_finite(*val, 0.0, 1.0);
            ensure_material_mut(world, entity_id)?.roughness = r;
            Ok(format!("ROUGH {r:.2}"))
        }
        InspectorEdit::SetMaterialMetallic(val) => {
            let m = clamp_finite(*val, 0.0, 1.0);
            ensure_material_mut(world, entity_id)?.metallic = m;
            Ok(format!("METAL {m:.2}"))
        }
        InspectorEdit::SetMaterialEmissiveIntensity(val) => {
            let intensity = clamp_finite(*val, 0.0, MAX_EMISSIVE);
            let mat = ensure_material_mut(world, entity_id)?;
            let cur_max = mat.emissive[0].max(mat.emissive[1]).max(mat.emissive[2]);
            if intensity <= 0.0 {
                mat.emissive = [0.0; 3];
            } else if cur_max > 1e-5 {
                let ratio = intensity / cur_max;
                mat.emissive = [
                    clamp_finite(mat.emissive[0] * ratio, 0.0, MAX_EMISSIVE),
                    clamp_finite(mat.emissive[1] * ratio, 0.0, MAX_EMISSIVE),
                    clamp_finite(mat.emissive[2] * ratio, 0.0, MAX_EMISSIVE),
                ];
            } else {
                let tint = if mat.color.iter().copied().fold(0.0_f32, f32::max) > 1e-3 {
                    mat.color
                } else {
                    [1.0, 1.0, 1.0]
                };
                mat.emissive = [
                    clamp_finite(tint[0] * intensity, 0.0, MAX_EMISSIVE),
                    clamp_finite(tint[1] * intensity, 0.0, MAX_EMISSIVE),
                    clamp_finite(tint[2] * intensity, 0.0, MAX_EMISSIVE),
                ];
            }
            Ok(format!("EMISS {intensity:.2}"))
        }
        InspectorEdit::SetLightIntensity(val) => {
            let intensity = clamp_finite(*val, 0.0, MAX_LIGHT_INTENSITY);
            let light = world
                .get_mut::<Light>(entity_id)
                .ok_or("Entity has no Light component")?;
            light.0.intensity = intensity;
            Ok(format!("LIGHT INT {intensity:.2}"))
        }
        InspectorEdit::SetLightColor(rgb) => {
            let color = [
                clamp_finite(rgb[0], 0.0, 1.0),
                clamp_finite(rgb[1], 0.0, 1.0),
                clamp_finite(rgb[2], 0.0, 1.0),
            ];
            let light = world
                .get_mut::<Light>(entity_id)
                .ok_or("Entity has no Light component")?;
            light.0.color = color;
            Ok(format!(
                "LGT {:.2} {:.2} {:.2}",
                color[0], color[1], color[2]
            ))
        }
        InspectorEdit::SetActive(enabled) => {
            if let Some(pres) = world.get_mut::<Presentation>(entity_id) {
                pres.active = *enabled;
            } else {
                let _ = world.insert(
                    entity_id,
                    Presentation {
                        active: *enabled,
                        role: "object".into(),
                    },
                );
            }
            // Update `engine.activation@1` when the activation plugin is registered.
            let _ = world.set_entity_active(entity_id, *enabled);
            Ok(if *enabled {
                "ACTIVE: ON".to_owned()
            } else {
                "ACTIVE: OFF".to_owned()
            })
        }
        InspectorEdit::SetScriptEnabled(enabled) => {
            let script = world
                .get_mut::<ScriptComponent>(entity_id)
                .ok_or("Entity has no Script component")?;
            script.enabled = *enabled;
            Ok(if *enabled {
                "SCRIPT: ON".to_owned()
            } else {
                "SCRIPT: OFF".to_owned()
            })
        }
        InspectorEdit::ReloadScript => {
            if world.get::<ScriptComponent>(entity_id).is_none() {
                return Err("Entity has no Script component".into());
            }
            engine_features::clear_compiled_script_cache();
            if let Some(state) = world.resource_mut::<ScriptState>() {
                let mut vars_map = state.entity_vars.as_btree().clone();
                vars_map.remove(entity_id);
                state.entity_vars = engine_features::DenseEntityVars::from(vars_map);
                state.last_fuel_used.remove(entity_id);
                state.last_errors.retain(|e| e.entity_id != entity_id);
            }
            Ok("SCRIPT RELOADED".to_owned())
        }
    }
}

/// Apply one [`InspectorEdit`] through Kiln's deterministic [`Engine::edited_candidate`] path,
/// guaranteeing full validation, reconcile systems, and identical checkpoint/state-hash invariants.
pub fn apply_inspector_edit_to_engine(
    engine: &Engine,
    entity_id: &str,
    edit: &InspectorEdit,
) -> Result<(Engine, String), String> {
    let mut status = String::new();
    let candidate = engine.edited_candidate(|world| {
        status = apply_inspector_edit_to_world(world, entity_id, edit)?;
        Ok(())
    })?;
    Ok((candidate, status))
}

/// Pure CPU world-space ray-pick against `entities` (zero GPU stall).
///
/// Intersects active entities' world-transformed bounds (unit sphere for `"sphere"`,
/// procedural vertex bounds, 2D sprite quad, or unit box AABB) and selects the closest
/// positive hit distance with deterministic ascending entity-ID tie-breaking.
pub fn ray_pick_entity(
    entities: &[RenderEntity],
    ray_origin: [f32; 3],
    ray_dir: [f32; 3],
) -> Option<RayPickHit> {
    if ray_origin.iter().any(|v| !v.is_finite()) || ray_dir.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let dir_len = len3(ray_dir);
    if dir_len <= 1e-7 {
        return None;
    }
    let dir = scale3(ray_dir, 1.0 / dir_len);
    let mut best: Option<RayPickHit> = None;

    for entity in entities {
        if !entity.active {
            continue;
        }
        let Some((lo, ld)) = ray_to_entity_local(entity, ray_origin, dir) else {
            continue;
        };
        let hit_t = if let Some(sprite) = &entity.sprite {
            let w = sprite.size[0].abs().max(0.05);
            let h = sprite.size[1].abs().max(0.05);
            let min_x = -sprite.anchor[0] * w;
            let min_y = -sprite.anchor[1] * h;
            ray_aabb_hit(lo, ld, [min_x, min_y, -0.05], [min_x + w, min_y + h, 0.05])
        } else if entity.kind == "sphere" {
            ray_sphere_hit(lo, ld, 0.5)
        } else {
            let (bmin, bmax) = entity_local_bounds(entity);
            ray_aabb_hit(lo, ld, bmin, bmax)
        };
        if let Some(t) = hit_t
            && t.is_finite()
            && t >= 0.0
        {
            let better = match &best {
                None => true,
                Some(prev) => {
                    t + 1e-5 < prev.distance
                        || ((t - prev.distance).abs() <= 1e-5
                            && entity.id.as_str() < prev.entity_id.as_str())
                }
            };
            if better {
                best = Some(RayPickHit {
                    entity_id: entity.id.clone(),
                    distance: t,
                });
            }
        }
    }
    best
}

/// Project an entity's 3-axis gizmo handles (`+X`, `+Y`, `+Z`) and 8 world AABB corners into
/// overlay raster pixel space using `project_fn` (returning normalized top-left `[nx, ny, depth]`).
pub fn project_gizmo_with<F>(
    entity: &RenderEntity,
    camera_eye: Option<[f32; 3]>,
    viewport: [u32; 2],
    mut project_fn: F,
) -> Option<ProjectedGizmo>
where
    F: FnMut(&[[f64; 3]]) -> Vec<Option<[f32; 3]>>,
{
    if viewport[0] == 0 || viewport[1] == 0 {
        return None;
    }
    let world_origin = entity_world_origin(entity);
    let handle_len = camera_eye
        .map(|eye| (len3(sub3(eye, world_origin)) * 0.18).clamp(0.45, 8.0))
        .unwrap_or_else(|| {
            let max_s = entity.scale[0]
                .abs()
                .max(entity.scale[1].abs())
                .max(entity.scale[2].abs());
            (max_s * 0.9).clamp(0.6, 5.0)
        });
    let (lmin, lmax) = entity_local_bounds(entity);
    let mut query_points = Vec::with_capacity(12);
    query_points.push(to_f64_3(world_origin));
    for axis in GizmoAxis::ALL {
        let tip = add3(world_origin, scale3(axis.unit_vec(), handle_len));
        query_points.push(to_f64_3(tip));
    }
    for cx in [lmin[0], lmax[0]] {
        for cy in [lmin[1], lmax[1]] {
            for cz in [lmin[2], lmax[2]] {
                let wp = entity_local_to_world(entity, [cx, cy, cz]);
                query_points.push(to_f64_3(wp));
            }
        }
    }
    let projected = project_fn(&query_points);
    if projected.len() < 4 {
        return None;
    }
    let vp_w = viewport[0] as f32;
    let vp_h = viewport[1] as f32;
    let to_px = |p: Option<[f32; 3]>| -> Option<[f32; 2]> {
        let p = p?;
        if !p[0].is_finite() || !p[1].is_finite() {
            return None;
        }
        Some([p[0] * vp_w, p[1] * vp_h])
    };
    let origin = to_px(projected[0])?;
    let mut axes = [
        (GizmoAxis::X, origin),
        (GizmoAxis::Y, origin),
        (GizmoAxis::Z, origin),
    ];
    for (i, axis) in GizmoAxis::ALL.into_iter().enumerate() {
        let tip = to_px(projected[1 + i]).unwrap_or_else(|| match axis {
            GizmoAxis::X => [origin[0] + 48.0, origin[1]],
            GizmoAxis::Y => [origin[0], origin[1] - 48.0],
            GizmoAxis::Z => [origin[0] - 32.0, origin[1] + 24.0],
        });
        axes[i] = (axis, tip);
    }

    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut any_corner = false;
    for p in projected.iter().skip(4) {
        if let Some([px, py]) = to_px(*p) {
            min_x = min_x.min(px);
            min_y = min_y.min(py);
            max_x = max_x.max(px);
            max_y = max_y.max(py);
            any_corner = true;
        }
    }
    let bounds_rect = if any_corner
        && min_x.is_finite()
        && min_y.is_finite()
        && max_x.is_finite()
        && max_y.is_finite()
    {
        let cx0 = (min_x - 6.0).clamp(0.0, vp_w);
        let cy0 = (min_y - 6.0).clamp(0.0, vp_h);
        let cx1 = (max_x + 6.0).clamp(0.0, vp_w);
        let cy1 = (max_y + 6.0).clamp(0.0, vp_h);
        (cx1 > cx0 + 2.0 && cy1 > cy0 + 2.0).then_some([cx0, cy0, cx1, cy1])
    } else {
        None
    };

    Some(ProjectedGizmo {
        origin,
        axes,
        bounds_rect,
        world_origin,
        world_handle_len: handle_len,
    })
}

/// Hit-test a screen-space pointer against the projected 3-axis gizmo handles.
pub fn hit_test_gizmo(
    gizmo: &ProjectedGizmo,
    pointer: [f32; 2],
    hit_radius_px: f32,
) -> Option<GizmoAxis> {
    if !pointer[0].is_finite() || !pointer[1].is_finite() || hit_radius_px <= 0.0 {
        return None;
    }
    let mut best: Option<(f32, GizmoAxis)> = None;
    for (axis, tip) in gizmo.axes {
        let dist = point_to_segment_distance(pointer, gizmo.origin, tip);
        if dist <= hit_radius_px && best.is_none_or(|(b, _)| dist < b) {
            best = Some((dist, axis));
        }
    }
    best.map(|(_, axis)| axis)
}

/// Exact world-space 3D axis drag delta from start and current camera rays, with optional snap.
pub fn compute_axis_drag_delta(
    origin: [f32; 3],
    axis: GizmoAxis,
    start_ray: ([f32; 3], [f32; 3]),
    cur_ray: ([f32; 3], [f32; 3]),
    snap_step: Option<f32>,
) -> f32 {
    let axis_vec = axis.unit_vec();
    let project_ray = |(ro, rd): ([f32; 3], [f32; 3])| -> Option<f32> {
        let rd_len = len3(rd);
        if rd_len <= 1e-7 {
            return None;
        }
        let rd = scale3(rd, 1.0 / rd_len);
        let b = dot3(axis_vec, rd);
        let denom = 1.0 - b * b;
        if denom < 1e-4 {
            return None;
        }
        let diff = sub3(ro, origin);
        let t = (dot3(axis_vec, diff) - b * dot3(rd, diff)) / denom;
        t.is_finite().then_some(t)
    };
    let raw = match (project_ray(start_ray), project_ray(cur_ray)) {
        (Some(a), Some(b)) => b - a,
        _ => 0.0,
    };
    apply_snap(raw, snap_step).clamp(-MAX_TRANSLATION, MAX_TRANSLATION)
}

fn compute_screen_axis_drag_delta(
    start_px: [f32; 2],
    cur_px: [f32; 2],
    axis_vec_px: [f32; 2],
    world_handle_len: f32,
    snap_step: Option<f32>,
) -> f32 {
    let len_sq = axis_vec_px[0] * axis_vec_px[0] + axis_vec_px[1] * axis_vec_px[1];
    if len_sq < 1e-4 || !world_handle_len.is_finite() {
        return 0.0;
    }
    let dx = cur_px[0] - start_px[0];
    let dy = cur_px[1] - start_px[1];
    let raw = ((dx * axis_vec_px[0] + dy * axis_vec_px[1]) / len_sq) * world_handle_len;
    apply_snap(raw, snap_step).clamp(-MAX_TRANSLATION, MAX_TRANSLATION)
}

#[inline]
fn apply_snap(value: f32, snap_step: Option<f32>) -> f32 {
    if !value.is_finite() {
        return 0.0;
    }
    if let Some(step) = snap_step
        && step.is_finite()
        && step > 0.0
    {
        canonical_zero((value / step).round() * step)
    } else {
        canonical_zero(value)
    }
}

/// Convert a unit quaternion `[x, y, z, w]` into intrinsic/extrinsic XYZ Euler degrees.
pub fn quat_to_euler_deg(q: [f32; 4]) -> [f32; 3] {
    let [x, y, z, w] = normalize_quat(q);
    let sinr_cosp = 2.0 * (w * x + y * z);
    let cosr_cosp = 1.0 - 2.0 * (x * x + y * y);
    let roll = sinr_cosp.atan2(cosr_cosp);

    let sinp = (2.0 * (w * y - z * x)).clamp(-1.0, 1.0);
    let pitch = sinp.asin();

    let siny_cosp = 2.0 * (w * z + x * y);
    let cosy_cosp = 1.0 - 2.0 * (y * y + z * z);
    let yaw = siny_cosp.atan2(cosy_cosp);

    let rad_to_deg = 180.0 / std::f32::consts::PI;
    [
        canonical_zero(roll * rad_to_deg),
        canonical_zero(pitch * rad_to_deg),
        canonical_zero(yaw * rad_to_deg),
    ]
}

/// Convert XYZ Euler angles in degrees into a finite canonical unit quaternion `[x, y, z, w]`.
pub fn euler_deg_to_quat(deg: [f32; 3]) -> [f32; 4] {
    let deg_to_rad = std::f32::consts::PI / 180.0;
    let hx = wrap_angle_deg(deg[0]) * deg_to_rad * 0.5;
    let hy = wrap_angle_deg(deg[1]) * deg_to_rad * 0.5;
    let hz = wrap_angle_deg(deg[2]) * deg_to_rad * 0.5;
    let (sx, cx) = hx.sin_cos();
    let (sy, cy) = hy.sin_cos();
    let (sz, cz) = hz.sin_cos();
    let q = [
        sx * cy * cz - cx * sy * sz,
        cx * sy * cz + sx * cy * sz,
        cx * cy * sz - sx * sy * cz,
        cx * cy * cz + sx * sy * sz,
    ];
    normalize_quat(q)
}

fn normalize_quat(q: [f32; 4]) -> [f32; 4] {
    if q.iter().any(|v| !v.is_finite()) {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let len = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if len <= 1e-7 {
        [0.0, 0.0, 0.0, 1.0]
    } else {
        [
            canonical_zero(q[0] / len),
            canonical_zero(q[1] / len),
            canonical_zero(q[2] / len),
            canonical_zero(q[3] / len),
        ]
    }
}

fn wrap_angle_deg(deg: f32) -> f32 {
    if !deg.is_finite() {
        return 0.0;
    }
    let mut a = (deg + 180.0).rem_euclid(360.0) - 180.0;
    if (a + 180.0).abs() < 1e-4 {
        a = 180.0;
    }
    canonical_zero(a)
}

#[allow(clippy::too_many_arguments)]
fn emit_gizmo_quads(
    gizmo: &ProjectedGizmo,
    hovered_axis: Option<GizmoAxis>,
    active_drag: Option<&GizmoDragState>,
    snap_enabled: bool,
    scale: u32,
    clip: [f32; 4],
    viewport: [u32; 2],
    font_page: u32,
    out: &mut Vec<GpuUiQuad>,
) {
    // 1) Selection wireframe corner brackets around the selected entity's screen AABB.
    if let Some([x0, y0, x1, y1]) = gizmo.bounds_rect {
        let bw = (2 * scale) as f32;
        let arm_x = ((x1 - x0) * 0.25).clamp((8 * scale) as f32, (20 * scale) as f32);
        let arm_y = ((y1 - y0) * 0.25).clamp((8 * scale) as f32, (20 * scale) as f32);
        let bracket_col = rgba_f32([255, 212, 76, 240]);
        // Top-left
        out.push(GpuUiQuad::solid([x0, y0, arm_x, bw], clip, bracket_col));
        out.push(GpuUiQuad::solid([x0, y0, bw, arm_y], clip, bracket_col));
        // Top-right
        out.push(GpuUiQuad::solid(
            [x1 - arm_x, y0, arm_x, bw],
            clip,
            bracket_col,
        ));
        out.push(GpuUiQuad::solid(
            [x1 - bw, y0, bw, arm_y],
            clip,
            bracket_col,
        ));
        // Bottom-left
        out.push(GpuUiQuad::solid(
            [x0, y1 - bw, arm_x, bw],
            clip,
            bracket_col,
        ));
        out.push(GpuUiQuad::solid(
            [x0, y1 - arm_y, bw, arm_y],
            clip,
            bracket_col,
        ));
        // Bottom-right
        out.push(GpuUiQuad::solid(
            [x1 - arm_x, y1 - bw, arm_x, bw],
            clip,
            bracket_col,
        ));
        out.push(GpuUiQuad::solid(
            [x1 - bw, y1 - arm_y, bw, arm_y],
            clip,
            bracket_col,
        ));
    }

    // 2) Three axis shafts + tip knobs + axis labels (+X red, +Y green, +Z blue).
    let active_axis = active_drag.map(|d| d.axis).or(hovered_axis);
    for (axis, tip) in gizmo.axes {
        let highlighted = active_axis == Some(axis);
        let col = rgba_f32(axis.color_rgba(highlighted));
        let thickness = if highlighted {
            (4 * scale) as f32
        } else {
            (3 * scale) as f32
        };
        emit_line_quads(gizmo.origin, tip, thickness, col, clip, out);

        // Tip circular knob
        let knob = if highlighted {
            (9 * scale) as f32
        } else {
            (7 * scale) as f32
        };
        out.push(GpuUiQuad::rounded_box(
            [tip[0] - knob * 0.5, tip[1] - knob * 0.5, knob, knob],
            clip,
            col,
            rgba_f32([12, 16, 24, 240]),
            knob * 0.5,
            1.0,
        ));
        hud::emit_bitmap_text_quads(
            axis.label(),
            tip[0] + knob * 0.5 + (2 * scale) as f32,
            tip[1] - (3 * scale) as f32,
            scale,
            col,
            clip,
            viewport,
            font_page,
            out,
        );
    }

    // 3) Center origin handle knob.
    let center_sz = (8 * scale) as f32;
    out.push(GpuUiQuad::rounded_box(
        [
            gizmo.origin[0] - center_sz * 0.5,
            gizmo.origin[1] - center_sz * 0.5,
            center_sz,
            center_sz,
        ],
        clip,
        rgba_f32([248, 250, 255, 255]),
        rgba_f32([18, 24, 34, 245]),
        center_sz * 0.5,
        (scale as f32).max(1.0),
    ));

    // 4) Floating live delta readout during active axis drag.
    if let Some(drag) = active_drag {
        let badge_text = format!(
            "{} {:+.2}{}",
            drag.axis.label(),
            drag.current_delta,
            if snap_enabled { " S" } else { "" }
        );
        let pad = (4 * scale) as f32;
        let bw = pad * 2.0 + (badge_text.len() as f32) * (6 * scale) as f32;
        let bh = pad * 2.0 + (7 * scale) as f32;
        let bx =
            (gizmo.origin[0] + (10 * scale) as f32).clamp(4.0, (viewport[0] as f32 - bw).max(4.0));
        let by = (gizmo.origin[1] - bh - (8 * scale) as f32)
            .clamp(4.0, (viewport[1] as f32 - bh).max(4.0));
        out.push(GpuUiQuad::rounded_box(
            [bx, by, bw, bh],
            clip,
            rgba_f32([12, 16, 24, 236]),
            rgba_f32(drag.axis.color_rgba(true)),
            (3 * scale) as f32,
            1.0,
        ));
        hud::emit_bitmap_text_quads(
            &badge_text,
            bx + pad,
            by + pad,
            scale,
            rgba_f32([245, 250, 255, 255]),
            clip,
            viewport,
            font_page,
            out,
        );
    }
}

/// Rasterize a screen-space segment as compact stepped `GpuUiQuad::solid` stamps
/// (bounded to at most 28 quads per axis) so angled 3D gizmo arrows stay 100% GPU-instanced.
fn emit_line_quads(
    a: [f32; 2],
    b: [f32; 2],
    thickness: f32,
    color: [f32; 4],
    clip: [f32; 4],
    out: &mut Vec<GpuUiQuad>,
) {
    if !a[0].is_finite() || !a[1].is_finite() || !b[0].is_finite() || !b[1].is_finite() {
        return;
    }
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let dist = (dx * dx + dy * dy).sqrt();
    if dist < 0.5 {
        return;
    }
    let half = thickness * 0.5;
    if dx.abs() < 0.5 {
        let y0 = a[1].min(b[1]);
        out.push(GpuUiQuad::solid(
            [a[0] - half, y0, thickness, dist],
            clip,
            color,
        ));
        return;
    }
    if dy.abs() < 0.5 {
        let x0 = a[0].min(b[0]);
        out.push(GpuUiQuad::solid(
            [x0, a[1] - half, dist, thickness],
            clip,
            color,
        ));
        return;
    }
    let steps = ((dist / (thickness * 0.75).max(1.5)).ceil() as usize).clamp(4, 28);
    let stamp = (dist / steps as f32).max(thickness);
    let hs = stamp * 0.5;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let px = a[0] + dx * t;
        let py = a[1] + dy * t;
        out.push(GpuUiQuad::solid(
            [
                px - hs.min(half + 1.0),
                py - hs.min(half + 1.0),
                thickness.max(2.0),
                thickness.max(2.0),
            ],
            clip,
            color,
        ));
    }
}

fn entity_is_active(world: &EngineWorld, id: &str) -> bool {
    world.is_entity_active(id) && world.get::<Presentation>(id).is_none_or(|p| p.active)
}

fn collect_component_tags(world: &EngineWorld, id: &str) -> Vec<&'static str> {
    let mut tags = Vec::new();
    if world.get::<Transform>(id).is_some() {
        tags.push("TRN");
    }
    if world.get::<Material>(id).is_some() {
        tags.push("MAT");
    }
    if world.get::<Shape>(id).is_some() {
        tags.push("SHP");
    }
    if world.get::<engine_core::Mesh>(id).is_some() {
        tags.push("MSH");
    }
    if world.get::<Light>(id).is_some() {
        tags.push("LGT");
    }
    if world.get::<ScriptComponent>(id).is_some() {
        tags.push("SCR");
    }
    if world.get::<engine_core::Body>(id).is_some() {
        tags.push("BDY");
    }
    if world.get::<engine_core::Sprite>(id).is_some() {
        tags.push("SPR");
    }
    tags
}

fn default_material_with_color(color: [f32; 3]) -> Material {
    Material {
        shading: Default::default(),
        toon: None,
        outline: None,
        color_texture: None,
        color,
        roughness: 0.65,
        metallic: 0.0,
        opacity: 1.0,
        alpha_mode: engine_core::AlphaMode::Opaque,
        alpha_cutoff: 0.5,
        normal_texture: None,
        normal_scale: 1.0,
        metallic_roughness_texture: None,
        emissive: [0.0; 3],
        emissive_texture: None,
        double_sided: false,
        use_vertex_color: true,
        occlusion_texture: None,
        occlusion_strength: 1.0,
        clearcoat: 0.0,
        clearcoat_roughness: 0.0,
        sheen: 0.0,
        sheen_roughness: 0.0,
        rim: 0.0,
        translucency: 0.0,
        transmission: 0.0,
        ior: 1.5,
        uv_scroll: [0.0; 2],
        texture_transforms: Default::default(),
    }
}

fn ensure_material_mut<'a>(
    world: &'a mut EngineWorld,
    entity_id: &str,
) -> Result<&'a mut Material, String> {
    if world.get::<Material>(entity_id).is_none() {
        let base_color = world.get::<Shape>(entity_id).map_or([1.0; 3], |s| s.color);
        world.insert(entity_id, default_material_with_color(base_color))?;
    }
    world
        .get_mut::<Material>(entity_id)
        .ok_or_else(|| "Failed to access Material component".to_owned())
}

fn field_section(field: InspectorField) -> &'static str {
    match field {
        InspectorField::Active => "STATE",
        InspectorField::PosX
        | InspectorField::PosY
        | InspectorField::PosZ
        | InspectorField::RotX
        | InspectorField::RotY
        | InspectorField::RotZ
        | InspectorField::ScaleX
        | InspectorField::ScaleY
        | InspectorField::ScaleZ => "TRANSFORM",
        InspectorField::MatColorR
        | InspectorField::MatColorG
        | InspectorField::MatColorB
        | InspectorField::MatRoughness
        | InspectorField::MatMetallic
        | InspectorField::MatEmissive => "MATERIAL",
        InspectorField::LightIntensity
        | InspectorField::LightColorR
        | InspectorField::LightColorG
        | InspectorField::LightColorB => "LIGHT",
        InspectorField::ScriptEnabled | InspectorField::ScriptReload => "SCRIPT",
    }
}

fn field_swatch_color(field: InspectorField, snap: &EntitySnapshot) -> Option<[f32; 4]> {
    match field {
        InspectorField::PosX | InspectorField::RotX | InspectorField::ScaleX => {
            Some(rgba_f32(GizmoAxis::X.color_rgba(false)))
        }
        InspectorField::PosY | InspectorField::RotY | InspectorField::ScaleY => {
            Some(rgba_f32(GizmoAxis::Y.color_rgba(false)))
        }
        InspectorField::PosZ | InspectorField::RotZ | InspectorField::ScaleZ => {
            Some(rgba_f32(GizmoAxis::Z.color_rgba(false)))
        }
        InspectorField::MatColorR | InspectorField::MatColorG | InspectorField::MatColorB => {
            let c = snap.color.unwrap_or([1.0; 3]);
            Some([c[0], c[1], c[2], 1.0])
        }
        InspectorField::LightColorR | InspectorField::LightColorG | InspectorField::LightColorB => {
            let c = snap.light.as_ref()?.color;
            Some([c[0], c[1], c[2], 1.0])
        }
        _ => None,
    }
}

fn format_field_row(field: InspectorField, snap: &EntitySnapshot) -> (&'static str, String, bool) {
    let tr = snap.transform.as_ref();
    let p = tr.map_or([0.0; 3], |t| t.translation);
    let r = snap.euler_deg;
    let s = tr.map_or([1.0; 3], |t| t.scale);
    let c = snap.color.unwrap_or([1.0; 3]);
    let lc = snap.light.as_ref().map_or([1.0; 3], |l| l.color);
    let li = snap.light.as_ref().map_or(0.0, |l| l.intensity);
    match field {
        InspectorField::Active => (
            "ACTIVE",
            if snap.active { "ON" } else { "OFF" }.to_owned(),
            false,
        ),
        InspectorField::PosX => ("POS X", format!("{:+.2}", p[0]), true),
        InspectorField::PosY => ("POS Y", format!("{:+.2}", p[1]), true),
        InspectorField::PosZ => ("POS Z", format!("{:+.2}", p[2]), true),
        InspectorField::RotX => ("ROT X", format!("{:+.1}", r[0]), true),
        InspectorField::RotY => ("ROT Y", format!("{:+.1}", r[1]), true),
        InspectorField::RotZ => ("ROT Z", format!("{:+.1}", r[2]), true),
        InspectorField::ScaleX => ("SCL X", format!("{:.2}", s[0]), true),
        InspectorField::ScaleY => ("SCL Y", format!("{:.2}", s[1]), true),
        InspectorField::ScaleZ => ("SCL Z", format!("{:.2}", s[2]), true),
        InspectorField::MatColorR => ("MAT R", format!("{:.2}", c[0]), true),
        InspectorField::MatColorG => ("MAT G", format!("{:.2}", c[1]), true),
        InspectorField::MatColorB => ("MAT B", format!("{:.2}", c[2]), true),
        InspectorField::MatRoughness => ("ROUGH", format!("{:.2}", snap.roughness), true),
        InspectorField::MatMetallic => ("METAL", format!("{:.2}", snap.metallic), true),
        InspectorField::MatEmissive => ("EMISS", format!("{:.2}", snap.emissive_intensity), true),
        InspectorField::LightIntensity => ("LGT I", format!("{li:.2}"), true),
        InspectorField::LightColorR => ("LGT R", format!("{:.2}", lc[0]), true),
        InspectorField::LightColorG => ("LGT G", format!("{:.2}", lc[1]), true),
        InspectorField::LightColorB => ("LGT B", format!("{:.2}", lc[2]), true),
        InspectorField::ScriptEnabled => (
            "SCRIPT",
            if snap.script_enabled.unwrap_or(false) {
                "ON"
            } else {
                "OFF"
            }
            .to_owned(),
            false,
        ),
        InspectorField::ScriptReload => ("RELOAD", "[ENTER/L]".to_owned(), false),
    }
}

fn format_script_value_short(val: &ScriptValue) -> String {
    match val {
        ScriptValue::Null => "NULL".to_owned(),
        ScriptValue::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_owned(),
        ScriptValue::Int(i) => format!("{i}"),
        ScriptValue::Float(f) => format!("{f:.2}"),
        ScriptValue::Str(s) => s.chars().take(12).collect(),
        ScriptValue::Vec2(v) => format!("{:.1},{:.1}", v[0], v[1]),
        ScriptValue::Vec3(v) => format!("{:.1},{:.1},{:.1}", v[0], v[1], v[2]),
    }
}

fn entity_world_origin(entity: &RenderEntity) -> [f32; 3] {
    if let Some(m) = entity.world_matrix {
        [m[3][0], m[3][1], m[3][2]]
    } else {
        entity.translation
    }
}

fn entity_local_bounds(entity: &RenderEntity) -> ([f32; 3], [f32; 3]) {
    if let Some(sprite) = &entity.sprite {
        let w = sprite.size[0].abs().max(0.05);
        let h = sprite.size[1].abs().max(0.05);
        let min_x = -sprite.anchor[0] * w;
        let min_y = -sprite.anchor[1] * h;
        return ([min_x, min_y, -0.05], [min_x + w, min_y + h, 0.05]);
    }
    if let Some(proc_mesh) = &entity.procedural_mesh
        && !proc_mesh.vertices.is_empty()
    {
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for v in &proc_mesh.vertices {
            for i in 0..3 {
                min[i] = min[i].min(v.position[i]);
                max[i] = max[i].max(v.position[i]);
            }
        }
        if min.iter().all(|v| v.is_finite()) && max.iter().all(|v| v.is_finite()) {
            return (min, max);
        }
    }
    ([-0.5, -0.5, -0.5], [0.5, 0.5, 0.5])
}

fn entity_local_to_world(entity: &RenderEntity, p: [f32; 3]) -> [f32; 3] {
    if let Some(m) = entity.world_matrix {
        [
            m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0],
            m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1],
            m[0][2] * p[0] + m[1][2] * p[1] + m[2][2] * p[2] + m[3][2],
        ]
    } else {
        let scaled = [
            p[0] * entity.scale[0],
            p[1] * entity.scale[1],
            p[2] * entity.scale[2],
        ];
        add3(
            quat_rotate_vec3(entity.rotation, scaled),
            entity.translation,
        )
    }
}

fn ray_to_entity_local(
    entity: &RenderEntity,
    origin: [f32; 3],
    dir: [f32; 3],
) -> Option<([f32; 3], [f32; 3])> {
    if let Some(m) = entity.world_matrix {
        let inv = invert_affine_mat4(m)?;
        let lo = transform_point_mat4(inv, origin);
        let ld = transform_vec_mat4(inv, dir);
        return Some((lo, ld));
    }
    let sx = entity.scale[0];
    let sy = entity.scale[1];
    let sz = entity.scale[2];
    if sx.abs() < 1e-6 || sy.abs() < 1e-6 || sz.abs() < 1e-6 {
        return None;
    }
    let rel_o = sub3(origin, entity.translation);
    let rot_o = quat_inverse_rotate_vec3(entity.rotation, rel_o);
    let rot_d = quat_inverse_rotate_vec3(entity.rotation, dir);
    Some((
        [rot_o[0] / sx, rot_o[1] / sy, rot_o[2] / sz],
        [rot_d[0] / sx, rot_d[1] / sy, rot_d[2] / sz],
    ))
}

fn invert_affine_mat4(m: [[f32; 4]; 4]) -> Option<[[f32; 4]; 4]> {
    let a00 = m[0][0];
    let a01 = m[1][0];
    let a02 = m[2][0];
    let a10 = m[0][1];
    let a11 = m[1][1];
    let a12 = m[2][1];
    let a20 = m[0][2];
    let a21 = m[1][2];
    let a22 = m[2][2];

    let c00 = a11 * a22 - a12 * a21;
    let c01 = a12 * a20 - a10 * a22;
    let c02 = a10 * a21 - a11 * a20;
    let det = a00 * c00 + a01 * c01 + a02 * c02;
    if !det.is_finite() || det.abs() < 1e-9 {
        return None;
    }
    let inv_det = 1.0 / det;
    let r00 = c00 * inv_det;
    let r01 = (a02 * a21 - a01 * a22) * inv_det;
    let r02 = (a01 * a12 - a02 * a11) * inv_det;
    let r10 = c01 * inv_det;
    let r11 = (a00 * a22 - a02 * a20) * inv_det;
    let r12 = (a02 * a10 - a00 * a12) * inv_det;
    let r20 = c02 * inv_det;
    let r21 = (a01 * a20 - a00 * a21) * inv_det;
    let r22 = (a00 * a11 - a01 * a10) * inv_det;

    let tx = m[3][0];
    let ty = m[3][1];
    let tz = m[3][2];
    let itx = -(r00 * tx + r01 * ty + r02 * tz);
    let ity = -(r10 * tx + r11 * ty + r12 * tz);
    let itz = -(r20 * tx + r21 * ty + r22 * tz);

    Some([
        [r00, r10, r20, 0.0],
        [r01, r11, r21, 0.0],
        [r02, r12, r22, 0.0],
        [itx, ity, itz, 1.0],
    ])
}

fn transform_point_mat4(m: [[f32; 4]; 4], p: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0],
        m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1],
        m[0][2] * p[0] + m[1][2] * p[1] + m[2][2] * p[2] + m[3][2],
    ]
}

fn transform_vec_mat4(m: [[f32; 4]; 4], v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[1][0] * v[1] + m[2][0] * v[2],
        m[0][1] * v[0] + m[1][1] * v[1] + m[2][1] * v[2],
        m[0][2] * v[0] + m[1][2] * v[1] + m[2][2] * v[2],
    ]
}

fn ray_aabb_hit(origin: [f32; 3], dir: [f32; 3], min: [f32; 3], max: [f32; 3]) -> Option<f32> {
    let mut tmin = 0.0_f32;
    let mut tmax = f32::INFINITY;
    for i in 0..3 {
        if dir[i].abs() < 1e-8 {
            if origin[i] < min[i] || origin[i] > max[i] {
                return None;
            }
        } else {
            let inv = 1.0 / dir[i];
            let mut t0 = (min[i] - origin[i]) * inv;
            let mut t1 = (max[i] - origin[i]) * inv;
            if t0 > t1 {
                std::mem::swap(&mut t0, &mut t1);
            }
            tmin = tmin.max(t0);
            tmax = tmax.min(t1);
            if tmin > tmax {
                return None;
            }
        }
    }
    (tmax >= 0.0).then_some(tmin.max(0.0))
}

fn ray_sphere_hit(origin: [f32; 3], dir: [f32; 3], radius: f32) -> Option<f32> {
    let a = dot3(dir, dir);
    if a <= 1e-8 {
        return None;
    }
    let b = dot3(origin, dir);
    let c = dot3(origin, origin) - radius * radius;
    let disc = b * b - a * c;
    if disc < 0.0 {
        return None;
    }
    let sqrt_disc = disc.sqrt();
    let t0 = (-b - sqrt_disc) / a;
    if t0 >= 0.0 {
        return Some(t0);
    }
    let t1 = (-b + sqrt_disc) / a;
    (t1 >= 0.0).then_some(t1)
}

fn point_to_segment_distance(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len_sq = dx * dx + dy * dy;
    let t = if len_sq <= 1e-8 {
        0.0
    } else {
        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len_sq).clamp(0.0, 1.0)
    };
    let cx = a[0] + dx * t;
    let cy = a[1] + dy * t;
    let rx = p[0] - cx;
    let ry = p[1] - cy;
    (rx * rx + ry * ry).sqrt()
}

fn point_in_rect(p: [f32; 2], r: [f32; 4]) -> bool {
    p[0] >= r[0] && p[1] >= r[1] && p[0] <= r[0] + r[2] && p[1] <= r[1] + r[3]
}

fn quat_rotate_vec3(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let [qx, qy, qz, qw] = normalize_quat(q);
    let uv = cross3([qx, qy, qz], v);
    let uuv = cross3([qx, qy, qz], uv);
    add3(v, add3(scale3(uv, 2.0 * qw), scale3(uuv, 2.0)))
}

fn quat_inverse_rotate_vec3(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let [qx, qy, qz, qw] = normalize_quat(q);
    quat_rotate_vec3([-qx, -qy, -qz, qw], v)
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn scale3(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
fn len3(a: [f32; 3]) -> f32 {
    dot3(a, a).sqrt()
}

#[inline]
fn to_f64_3(a: [f32; 3]) -> [f64; 3] {
    [f64::from(a[0]), f64::from(a[1]), f64::from(a[2])]
}

#[inline]
fn canonical_zero(v: f32) -> f32 {
    if v == 0.0 { 0.0 } else { v }
}

#[inline]
fn clamp_finite(v: f32, lo: f32, hi: f32) -> f32 {
    if !v.is_finite() {
        lo
    } else {
        canonical_zero(v.clamp(lo, hi))
    }
}

#[inline]
fn rgba_f32(c: [u8; 4]) -> [f32; 4] {
    [
        f32::from(c[0]) / 255.0,
        f32::from(c[1]) / 255.0,
        f32::from(c[2]) / 255.0,
        f32::from(c[3]) / 255.0,
    ]
}

/// Extract camera eye position from `SceneRenderer::camera_json()` without requiring extra APIs.
pub(super) fn camera_eye_from_json(camera_json: &str) -> Option<[f32; 3]> {
    let val: serde_json::Value = serde_json::from_str(camera_json).ok()?;
    let target = val.get("target")?.as_array()?;
    if target.len() < 3 {
        return None;
    }
    let tx = target[0].as_f64()? as f32;
    let ty = target[1].as_f64()? as f32;
    let tz = target[2].as_f64()? as f32;
    let yaw = val.get("yaw").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
    let pitch = val.get("pitch").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
    let dist = val.get("distance").and_then(|v| v.as_f64()).unwrap_or(10.0) as f32;
    let cp = pitch.cos();
    Some([
        tx + dist * cp * yaw.sin(),
        ty + dist * pitch.sin(),
        tz + dist * cp * yaw.cos(),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, InputState};
    use engine_features::FeaturesPlugin;
    use serde_json::json;

    const ENT_A: &str = "a1000000-0000-4000-8000-000000000001";
    const ENT_B: &str = "a1000000-0000-4000-8000-000000000002";
    const ENT_LIGHT: &str = "a1000000-0000-4000-8000-000000000003";

    fn build_inspector_fixture() -> Engine {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.add_plugin(engine_features::ScriptPlugin).unwrap();
        let scene: engine_model::Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "a1000000-0000-4000-8000-000000000099",
            "label": "Inspector Test Fixture",
            "entities": {
                ENT_A: {
                    "label": "Hero Cube",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {"translation": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]},
                        "engine.shape@1": {"kind": "box", "color": [0.8, 0.2, 0.2]},
                        "engine.material@1": {"color": [0.8, 0.2, 0.2], "roughness": 0.5, "metallic": 0.1},
                        "engine.script@1": {
                            "enabled": true,
                            "source": "fn on_tick() { set_var(\"counter\", 7); }",
                            "fuel_limit": 2000
                        }
                    }
                },
                ENT_B: {
                    "label": "Orb",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {"translation": [0.0, 0.0, -5.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]},
                        "engine.shape@1": {"kind": "sphere", "color": [0.2, 0.7, 0.9]}
                    }
                },
                ENT_LIGHT: {
                    "label": "Key Light",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {"translation": [3.0, 4.0, 2.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]},
                        "engine.light@1": {
                            "kind": "point",
                            "color": [1.0, 0.95, 0.85],
                            "intensity": 5.0,
                            "range": 20.0
                        }
                    }
                }
            }
        }))
        .expect("valid inspector fixture scene");
        builder.build(scene, 42).expect("build inspector fixture")
    }

    #[test]
    fn f4_toggle_zero_overhead_when_closed_and_selects_first_entity_on_open() {
        let engine = build_inspector_fixture();
        let mut inspector = LiveInspector::default();
        assert!(!inspector.enabled);
        let mut quads = Vec::new();
        inspector.emit_gpu_quads(&engine, false, false, [1280, 720], 1, &mut quads);
        assert!(quads.is_empty(), "closed inspector must emit zero quads");
        assert!(inspector.panel_rect.is_none());

        assert!(inspector.toggle(&engine));
        assert!(inspector.enabled);
        assert_eq!(inspector.selected_id.as_deref(), Some(ENT_A));

        assert!(!inspector.toggle(&engine));
        assert!(!inspector.enabled);
        assert!(inspector.projected_gizmo.is_none());
        assert!(inspector.panel_rect.is_none());
    }

    #[test]
    fn ray_pick_nearest_hit_miss_inactive_and_id_tie_breaking() {
        let engine = build_inspector_fixture();
        let entities = engine.presentation_ref();

        // Ray straight down -Z hits ENT_A (at z=0) before ENT_B (at z=-5).
        let hit = ray_pick_entity(entities, [0.0, 0.0, 5.0], [0.0, 0.0, -1.0])
            .expect("ray should hit ENT_A");
        assert_eq!(hit.entity_id, ENT_A);
        assert!((hit.distance - 4.5).abs() < 1e-4);

        // Ray missing all entities returns None.
        assert!(ray_pick_entity(entities, [50.0, 50.0, 5.0], [0.0, 0.0, -1.0]).is_none());
        // Ray pointing away returns None.
        assert!(ray_pick_entity(entities, [0.0, 0.0, 5.0], [0.0, 0.0, 1.0]).is_none());

        // Tie-breaking: two overlapping entities at identical position pick lower UUID.
        let mut tied = entities[0].clone();
        let mut tied2 = entities[0].clone();
        tied.id = "zzzz".into();
        tied2.id = "aaaa".into();
        let tie_hit = ray_pick_entity(&[tied, tied2], [0.0, 0.0, 5.0], [0.0, 0.0, -1.0])
            .expect("tie-break hit");
        assert_eq!(tie_hit.entity_id, "aaaa");

        // Inactive entity is skipped in favor of entity behind it.
        let (deactivated, _) =
            apply_inspector_edit_to_engine(&engine, ENT_A, &InspectorEdit::SetActive(false))
                .expect("deactivate ENT_A");
        let behind_hit = ray_pick_entity(
            deactivated.presentation_ref(),
            [0.0, 0.0, 5.0],
            [0.0, 0.0, -1.0],
        )
        .expect("should hit ENT_B behind inactive ENT_A");
        assert_eq!(behind_hit.entity_id, ENT_B);
    }

    #[test]
    fn entity_cycling_wraps_cleanly_forward_and_backward() {
        let engine = build_inspector_fixture();
        let mut inspector = LiveInspector::default();
        inspector.toggle(&engine);
        assert_eq!(inspector.selected_id.as_deref(), Some(ENT_A));
        assert_eq!(
            inspector.cycle_selection(&engine, 1).as_deref(),
            Some(ENT_B)
        );
        assert_eq!(
            inspector.cycle_selection(&engine, 1).as_deref(),
            Some(ENT_LIGHT)
        );
        assert_eq!(
            inspector.cycle_selection(&engine, 1).as_deref(),
            Some(ENT_A)
        );
        assert_eq!(
            inspector.cycle_selection(&engine, -1).as_deref(),
            Some(ENT_LIGHT)
        );
    }

    #[test]
    fn live_deterministic_edits_preserve_checkpoints_and_state_hash() {
        let mut engine = build_inspector_fixture();
        engine.step(InputState::default()).expect("step 1");

        // 1) Transform translation, rotation, scale, reset.
        let (engine, _) = apply_inspector_edit_to_engine(
            &engine,
            ENT_A,
            &InspectorEdit::NudgeTranslation([1.25, -0.5, 2.0]),
        )
        .expect("nudge translation");
        assert_eq!(
            engine.world().get::<Transform>(ENT_A).unwrap().translation,
            [1.25, -0.5, 2.0]
        );

        let (engine, _) = apply_inspector_edit_to_engine(
            &engine,
            ENT_A,
            &InspectorEdit::SetRotationEulerDeg([0.0, 90.0, 0.0]),
        )
        .expect("set rotation");
        let euler = quat_to_euler_deg(engine.world().get::<Transform>(ENT_A).unwrap().rotation);
        assert!((euler[1] - 90.0).abs() < 0.05, "got euler {euler:?}");

        let (engine, _) = apply_inspector_edit_to_engine(
            &engine,
            ENT_A,
            &InspectorEdit::SetScale([2.0, 0.5, 3.0]),
        )
        .expect("set scale");
        assert_eq!(
            engine.world().get::<Transform>(ENT_A).unwrap().scale,
            [2.0, 0.5, 3.0]
        );

        // 2) Material edits (color, roughness, metallic, emissive).
        let (engine, _) = apply_inspector_edit_to_engine(
            &engine,
            ENT_A,
            &InspectorEdit::SetMaterialColor([0.1, 0.9, 0.4]),
        )
        .expect("set mat color");
        let (engine, _) = apply_inspector_edit_to_engine(
            &engine,
            ENT_A,
            &InspectorEdit::SetMaterialRoughness(0.25),
        )
        .expect("set roughness");
        let (engine, _) = apply_inspector_edit_to_engine(
            &engine,
            ENT_A,
            &InspectorEdit::SetMaterialMetallic(0.8),
        )
        .expect("set metallic");
        let (engine, _) = apply_inspector_edit_to_engine(
            &engine,
            ENT_A,
            &InspectorEdit::SetMaterialEmissiveIntensity(3.0),
        )
        .expect("set emissive");
        let mat = engine.world().get::<Material>(ENT_A).unwrap();
        assert_eq!(mat.color, [0.1, 0.9, 0.4]);
        assert_eq!(mat.roughness, 0.25);
        assert_eq!(mat.metallic, 0.8);
        assert!(mat.emissive[1] > 2.5);

        // 3) Light edits (intensity & color).
        let (engine, _) = apply_inspector_edit_to_engine(
            &engine,
            ENT_LIGHT,
            &InspectorEdit::SetLightIntensity(12.5),
        )
        .expect("set light intensity");
        let (engine, _) = apply_inspector_edit_to_engine(
            &engine,
            ENT_LIGHT,
            &InspectorEdit::SetLightColor([0.2, 0.4, 1.0]),
        )
        .expect("set light color");
        let light = &engine.world().get::<Light>(ENT_LIGHT).unwrap().0;
        assert_eq!(light.intensity, 12.5);
        assert_eq!(light.color, [0.2, 0.4, 1.0]);

        // 4) Active toggle + Script toggle & reload.
        let (engine, _) =
            apply_inspector_edit_to_engine(&engine, ENT_A, &InspectorEdit::SetActive(false))
                .expect("deactivate");
        assert!(!engine.world().is_entity_active(ENT_A));
        assert!(!engine.world().get::<Presentation>(ENT_A).unwrap().active);

        let (engine, _) =
            apply_inspector_edit_to_engine(&engine, ENT_A, &InspectorEdit::SetScriptEnabled(false))
                .expect("disable script");
        assert!(
            !engine
                .world()
                .get::<ScriptComponent>(ENT_A)
                .unwrap()
                .enabled
        );

        let (engine, _) =
            apply_inspector_edit_to_engine(&engine, ENT_A, &InspectorEdit::ReloadScript)
                .expect("reload script");
        let script_state = engine.world().resource::<ScriptState>().unwrap();
        assert!(!script_state.entity_vars.as_btree().contains_key(ENT_A));

        // 5) Checkpoint roundtrip & state_hash determinism remain 100% intact.
        let cp = engine.checkpoint().expect("checkpoint after live edits");
        let hash_before = engine.state_hash().expect("state hash");
        let restored = engine.restored_candidate(cp).expect("restore candidate");
        assert_eq!(restored.state_hash().expect("restored hash"), hash_before);
    }

    #[test]
    fn gizmo_projection_hit_testing_and_axis_drag_math() {
        let engine = build_inspector_fixture();
        let entity = engine
            .presentation_ref()
            .iter()
            .find(|e| e.id == ENT_A)
            .unwrap();

        // Simple orthographic-like projector mapping world (x, y, z) around origin to viewport center.
        let gizmo = project_gizmo_with(entity, Some([0.0, 0.0, 6.0]), [800, 600], |pts| {
            pts.iter()
                .map(|p| {
                    Some([
                        0.5 + (p[0] as f32) * 0.1 - (p[2] as f32) * 0.04,
                        0.5 - (p[1] as f32) * 0.1 + (p[2] as f32) * 0.04,
                        0.5,
                    ])
                })
                .collect()
        })
        .expect("projected gizmo");
        assert!((gizmo.origin[0] - 400.0).abs() < 1e-3);
        assert!((gizmo.origin[1] - 300.0).abs() < 1e-3);
        assert!(gizmo.bounds_rect.is_some());

        // Hit-test along +X shaft returns GizmoAxis::X; far away returns None.
        let x_tip = gizmo.axes[0].1;
        let mid_x = [
            (gizmo.origin[0] + x_tip[0]) * 0.5,
            (gizmo.origin[1] + x_tip[1]) * 0.5,
        ];
        assert_eq!(hit_test_gizmo(&gizmo, mid_x, 10.0), Some(GizmoAxis::X));
        assert_eq!(hit_test_gizmo(&gizmo, [10.0, 10.0], 10.0), None);

        // 3D ray-to-axis drag math along +X from x=0 to x=1.37 (unsnapped and snapped to 0.25).
        let start_ray = ([0.0, 0.0, 5.0], [0.0, 0.0, -1.0]);
        let end_ray = ([1.37, 0.0, 5.0], [0.0, 0.0, -1.0]);
        let delta_free =
            compute_axis_drag_delta([0.0, 0.0, 0.0], GizmoAxis::X, start_ray, end_ray, None);
        assert!((delta_free - 1.37).abs() < 1e-3);
        let delta_snapped = compute_axis_drag_delta(
            [0.0, 0.0, 0.0],
            GizmoAxis::X,
            start_ray,
            end_ray,
            Some(0.25),
        );
        assert!((delta_snapped - 1.25).abs() < 1e-4);
    }

    #[test]
    fn causal_summary_and_gpu_quad_emission_are_finite_and_panic_free() {
        let mut engine = build_inspector_fixture();
        let mut inspector = LiveInspector::default();
        inspector.toggle(&engine);
        inspector.observe_world(&engine);

        // Mutate ENT_A and re-observe to verify causal dirty tracking.
        engine = apply_inspector_edit_to_engine(
            &engine,
            ENT_A,
            &InspectorEdit::NudgeTranslation([0.5, 0.0, 0.0]),
        )
        .unwrap()
        .0;
        engine.step(InputState::default()).unwrap();
        inspector.observe_world(&engine);

        let snap = inspector.snapshot(&engine).expect("snapshot");
        let causal_lines = format_causal_summary_lines(&snap);
        assert!(causal_lines.len() >= 2);
        assert!(
            causal_lines[0].contains("T:1") && causal_lines[0].contains("TRN"),
            "unexpected causal line: {:?}",
            causal_lines
        );
        assert!(causal_lines[1].contains("TRN") && causal_lines[1].contains("MAT"));

        // Project gizmo & emit GPU quads on standard and degenerate viewports.
        inspector.update_gizmo_projection(
            engine.presentation_ref(),
            Some([0.0, 0.0, 6.0]),
            [1280, 720],
            |pts| {
                pts.iter()
                    .map(|p| Some([0.5 + p[0] as f32 * 0.08, 0.5 - p[1] as f32 * 0.08, 0.5]))
                    .collect()
            },
        );
        let mut quads = Vec::new();
        for vp in [[0, 0], [1, 1], [32, 32], [1280, 720]] {
            inspector.emit_gpu_quads(&engine, true, false, vp, 1, &mut quads);
            for q in &quads {
                assert!(
                    q.rect.iter().all(|v| v.is_finite()),
                    "non-finite rect {:?}",
                    q.rect
                );
                assert!(q.rect[2] >= 0.0 && q.rect[3] >= 0.0);
                assert!(q.clip_rect.iter().all(|v| v.is_finite()));
            }
        }
        assert!(
            quads.len() > 80,
            "expected non-empty gizmo + panel + text quads on 1280x720, got {}",
            quads.len()
        );
    }
}
