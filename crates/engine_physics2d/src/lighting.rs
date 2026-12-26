//! Read-only collider outlines. Physics remains the sole transform authority;
//! no sampled polygon is inserted into the authored scene or checkpoint.
use crate::{COLLIDER2D, Collider2d, ColliderShape2d, RIGID_BODY2D, RigidBody2d};
use engine_core::{
    Component, EngineBuilder, EngineWorld, EntityHandle, Light2d, Light2dEnvironment,
    Light2dOccluder as CoreLight2dOccluder, Light2dReceiver, Presentation,
    PresentationModifierScope, RenderEntity, Sprite, Tilemap, Transform, WorldMutationStamp,
};
use engine_model::{
    Diagnostic, LIGHT2D_OCCLUDER, Light2dOccluder, MAX_LIGHTS2D, MAX_OCCLUDER_EDGES2D,
    MAX_OCCLUDERS2D, Scene, lighting2d_occluder_vertices, validate_lighting2d_matrix,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::OnceLock;

pub const COLLIDER_OCCLUDER2D: &str = "engine.collider_occluder2d@1";
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ColliderOccluder2d {
    pub mask: u16,
    pub enabled: bool,
}
impl Default for ColliderOccluder2d {
    fn default() -> Self {
        Self {
            mask: 1,
            enabled: true,
        }
    }
}
fn unit_circle_shadow_vertices() -> &'static [[f32; 2]; 16] {
    static VERTS: OnceLock<[[f32; 2]; 16]> = OnceLock::new();
    VERTS.get_or_init(|| {
        std::array::from_fn(|i| {
            let p = glam::Quat::from_rotation_z(i as f32 * std::f32::consts::TAU / 16.)
                * glam::Vec3::X
                * 0.5;
            [p.x, p.y]
        })
    })
}

/// Box/polygon silhouettes are exact. Curved silhouettes are explicit inscribed
/// 16-vertex approximations. Reject compounds rather than inventing a convex hull.
pub fn collider_occluder2d(
    collider: &Collider2d,
    scale: [f32; 3],
    settings: &ColliderOccluder2d,
) -> Result<Light2dOccluder, String> {
    crate::types::validate_collider(collider)?;
    if !scale.iter().all(|v| v.is_finite() && *v > 0.) {
        return Err("Collider shadow needs positive finite scale".into());
    }
    let vertices = match collider.shape {
        ColliderShape2d::Box => vec![[-0.5,-0.5],[0.5,-0.5],[0.5,0.5],[-0.5,0.5]],
        ColliderShape2d::Polygon => collider.vertices.clone(),
        ColliderShape2d::Circle | ColliderShape2d::Capsule if scale[0] == scale[1] => {
            unit_circle_shadow_vertices().to_vec()
        }
        ColliderShape2d::Circle => return Err("Circle shadow needs equal XY scale".into()),
        ColliderShape2d::Capsule => {
            if scale[1]<scale[0] { return Err("Collider shadow capsule height must cover width".into()); }
            let radius=scale[0]/scale[1]*0.5;
            (0..16).map(|i| {
                let top=i<8;
                let angle=(i%8) as f32*std::f32::consts::PI/7. + if top {0.} else {std::f32::consts::PI};
                let p=glam::Quat::from_rotation_z(angle)*glam::Vec3::X;
                [p.x*0.5,p.y*radius+if top {0.5-radius} else {radius-0.5}]
            }).collect()
        }
        ColliderShape2d::Compound => return Err("Collider shadows support box, circle, capsule and polygons up to16 vertices; compound silhouettes require explicit polygon occluders".into()),
    };
    let result = Light2dOccluder {
        vertices,
        mask: settings.mask,
        enabled: settings.enabled,
    };
    result.validate()?;
    Ok(result)
}

#[inline]
fn transform_bits(t: &Transform) -> [u32; 10] {
    [
        t.translation[0].to_bits(),
        t.translation[1].to_bits(),
        t.translation[2].to_bits(),
        t.rotation[0].to_bits(),
        t.rotation[1].to_bits(),
        t.rotation[2].to_bits(),
        t.rotation[3].to_bits(),
        t.scale[0].to_bits(),
        t.scale[1].to_bits(),
        t.scale[2].to_bits(),
    ]
}

#[inline]
fn matrix_cols_bits(cols: &[[f32; 4]; 4]) -> [[u32; 4]; 4] {
    [
        cols[0].map(f32::to_bits),
        cols[1].map(f32::to_bits),
        cols[2].map(f32::to_bits),
        cols[3].map(f32::to_bits),
    ]
}

#[inline]
fn collider_matches_cached(a: &Collider2d, b: &Collider2d) -> bool {
    a.shape == b.shape
        && a.sensor == b.sensor
        && a.friction.to_bits() == b.friction.to_bits()
        && a.restitution.to_bits() == b.restitution.to_bits()
        && a.memberships == b.memberships
        && a.filter == b.filter
        && a.vertices.len() == b.vertices.len()
        && a.parts.len() == b.parts.len()
        && a.vertices
            .iter()
            .zip(&b.vertices)
            .all(|(x, y)| x[0].to_bits() == y[0].to_bits() && x[1].to_bits() == y[1].to_bits())
        && (a.parts.is_empty() || a.parts == b.parts)
}

struct CachedOutline {
    collider: Collider2d,
    scale_bits: [u32; 3],
    settings: ColliderOccluder2d,
    outline: Light2dOccluder,
    version: u64,
}

#[derive(Clone, Copy)]
struct ValidatedEntityCheck {
    parented: bool,
    local_bits: [u32; 10],
    matrix_bits: [[u32; 4]; 4],
    outline_version: u64,
}

/// Non-serialized transient cache for 2D collider shadow silhouettes and live
/// lighting transform checks. Avoids per-frame trig reconstruction and full-world
/// re-validation of unchanged entities while preserving bit-exact outputs and errors.
#[derive(Default)]
pub(crate) struct ColliderShadowCache {
    last_valid_stamp: Option<WorldMutationStamp>,
    outlines: HashMap<EntityHandle, CachedOutline>,
    next_version: u64,
    validated_entities: HashMap<EntityHandle, ValidatedEntityCheck>,
    last_presentation_epoch: u64,
    last_reset_epoch: u64,
    last_swap_epoch: u64,
    #[cfg(test)]
    pub(crate) outline_rebuilds: usize,
    #[cfg(test)]
    pub(crate) entity_transform_checks: usize,
}

impl ColliderShadowCache {
    fn sync_epochs(&mut self, world: &EngineWorld) {
        let p_epoch = world.presentation_epoch();
        let r_epoch = world.presentation_reset_epoch();
        let swap_epoch = world.world_mutation_stamp().swap_epoch();
        if self.last_presentation_epoch != p_epoch
            || self.last_reset_epoch != r_epoch
            || self.last_swap_epoch != swap_epoch
        {
            self.outlines.clear();
            self.validated_entities.clear();
            self.last_valid_stamp = None;
            self.last_presentation_epoch = p_epoch;
            self.last_reset_epoch = r_epoch;
            self.last_swap_epoch = swap_epoch;
        }
    }

    fn get_or_build_outline(
        &mut self,
        handle: EntityHandle,
        collider: &Collider2d,
        scale: [f32; 3],
        settings: &ColliderOccluder2d,
    ) -> Result<(Light2dOccluder, u64), String> {
        let scale_bits = scale.map(f32::to_bits);
        if let Some(entry) = self.outlines.get(&handle)
            && entry.scale_bits == scale_bits
            && entry.settings == *settings
            && collider_matches_cached(&entry.collider, collider)
        {
            return Ok((entry.outline.clone(), entry.version));
        }
        let outline = collider_occluder2d(collider, scale, settings)?;
        self.next_version = self.next_version.wrapping_add(1).max(1);
        let version = self.next_version;
        #[cfg(test)]
        {
            self.outline_rebuilds += 1;
        }
        self.outlines.insert(
            handle,
            CachedOutline {
                collider: collider.clone(),
                scale_bits,
                settings: settings.clone(),
                outline: outline.clone(),
                version,
            },
        );
        Ok((outline, version))
    }
}
fn expanded(scene: &Scene) -> Result<Scene, String> {
    let mut candidate = scene.clone();
    for entity in candidate.entities.values_mut() {
        let Some(value) = entity.components.get(COLLIDER_OCCLUDER2D) else {
            continue;
        };
        if entity.components.contains_key(LIGHT2D_OCCLUDER) {
            return Err("Collider shadow and explicit polygon cannot own the same entity".into());
        }
        let config: ColliderOccluder2d =
            serde::Deserialize::deserialize(value).map_err(|e| e.to_string())?;
        let collider: Collider2d = serde_json::from_value(
            entity
                .components
                .get(COLLIDER2D)
                .ok_or("Collider shadow needs collider")?
                .clone(),
        )
        .map_err(|e| e.to_string())?;
        if !entity.components.contains_key(RIGID_BODY2D) {
            return Err("Collider shadow needs a2D rigid body".into());
        }
        let transform: Transform = serde_json::from_value(
            entity
                .components
                .get(engine_model::TRANSFORM)
                .ok_or("Collider shadow needs transform")?
                .clone(),
        )
        .map_err(|e| e.to_string())?;
        let outline = collider_occluder2d(&collider, transform.scale, &config)?;
        entity.components.insert(
            LIGHT2D_OCCLUDER.into(),
            serde_json::to_value(outline).map_err(|e| e.to_string())?,
        );
    }
    Ok(candidate)
}
fn validate(scene: &Scene) -> Vec<Diagnostic> {
    if !scene
        .entities
        .values()
        .any(|e| e.components.contains_key(COLLIDER_OCCLUDER2D))
    {
        return vec![];
    }
    match expanded(scene) {
        Ok(candidate) => engine_model::validate_lighting2d_scene(&candidate),
        Err(message) => vec![Diagnostic::new("collider_shadow2d", "/entities", message)],
    }
}
fn validate_live_lighting2d_cached(
    world: &EngineWorld,
    outlines: &BTreeMap<&str, (EntityHandle, Light2dOccluder, u64)>,
    #[cfg_attr(not(test), allow(unused_mut))] mut cache: Option<&mut ColliderShadowCache>,
) -> Vec<Diagnostic> {
    if let Some(c) = cache.as_deref()
        && c.last_valid_stamp
            .as_ref()
            .is_some_and(|stamp| stamp.matches(world))
    {
        return Vec::new();
    }
    let mut diagnostics = Vec::new();
    let mut transform_ids: BTreeSet<&str> = BTreeSet::new();
    for (view, _) in world.iter_views_with::<Light2dReceiver>() {
        let id = view.id();
        if view.get::<Sprite>().is_none() && view.get::<Tilemap>().is_none() {
            diagnostics.push(Diagnostic::new(
                "lighting2d_receiver_geometry",
                format!("/entities/{id}/components"),
                "A 2D lighting receiver requires a sprite or tilemap on the same entity",
            ));
        }
        transform_ids.insert(id);
    }
    for (id, _) in world.iter::<Light2d>() {
        transform_ids.insert(id);
    }
    for (id, _) in world.iter::<CoreLight2dOccluder>() {
        transform_ids.insert(id);
    }
    for &id in outlines.keys() {
        transform_ids.insert(id);
    }
    let mut pending_checks: Vec<(EntityHandle, ValidatedEntityCheck)> = Vec::new();
    for id in transform_ids {
        let handle = world.entity_handle(id);
        let explicit_occluder = handle
            .and_then(|h| world.get_by_handle::<CoreLight2dOccluder>(h))
            .map(|v| &v.0);
        let collider_outline = outlines.get(id);
        let occluder_ref = collider_outline.map(|(_, o, _)| o).or(explicit_occluder);
        // Only cache transform checks for entities without explicit CoreLight2dOccluder
        // (or with a versioned ColliderOccluder2d) so explicit polygon mutations are always checked.
        let cacheable_version = if explicit_occluder.is_some() {
            None
        } else {
            Some(collider_outline.map_or(0, |(_, _, v)| *v))
        };
        if let (Some(h), Some(ver), Some(c)) = (handle, cacheable_version, cache.as_deref())
            && world.parent_handle(h).is_none()
            && let Some(local) = world.get_by_handle::<Transform>(h)
        {
            let local_bits = transform_bits(local);
            if let Some(prev) = c.validated_entities.get(&h)
                && !prev.parented
                && prev.local_bits == local_bits
                && prev.outline_version == ver
            {
                continue;
            }
        }
        #[cfg(test)]
        if let Some(c) = cache.as_deref_mut() {
            c.entity_transform_checks += 1;
        }
        let result = world.world_matrix(id).and_then(|m| {
            let cols = m.to_cols_array_2d();
            let parented = handle.is_some_and(|h| world.parent_handle(h).is_some());
            let cols_bits = matrix_cols_bits(&cols);
            if let (Some(h), Some(ver), Some(c)) = (handle, cacheable_version, cache.as_deref())
                && parented
                && let Some(prev) = c.validated_entities.get(&h)
                && prev.parented
                && prev.matrix_bits == cols_bits
                && prev.outline_version == ver
            {
                return Ok(None);
            }
            validate_lighting2d_matrix(cols)?;
            if let Some(occluder) = occluder_ref {
                lighting2d_occluder_vertices(occluder, cols)?;
            }
            let check = handle.zip(cacheable_version).map(|(h, ver)| {
                let local_bits = world
                    .get_by_handle::<Transform>(h)
                    .map(transform_bits)
                    .unwrap_or([0; 10]);
                (
                    h,
                    ValidatedEntityCheck {
                        parented,
                        local_bits,
                        matrix_bits: cols_bits,
                        outline_version: ver,
                    },
                )
            });
            Ok(check)
        });
        match result {
            Ok(Some(entry)) => pending_checks.push(entry),
            Ok(None) => {}
            Err(message) => {
                diagnostics.push(Diagnostic::new(
                    "lighting2d_transform",
                    format!("/entities/{id}/components"),
                    message,
                ));
            }
        }
    }
    let is_active_view = |view: &engine_core::EntityView<'_>| {
        view.get::<Presentation>()
            .is_none_or(|presentation| presentation.active)
    };
    let environments = world
        .iter_views_with::<Light2dEnvironment>()
        .filter(|(view, _)| is_active_view(view))
        .count();
    let lights = world
        .iter_views_with::<Light2d>()
        .filter(|(view, light)| is_active_view(view) && light.0.enabled)
        .count();
    let mut occluders = 0_usize;
    let mut edges = 0_usize;
    for (view, occluder) in world.iter_views_with::<CoreLight2dOccluder>() {
        if is_active_view(&view) && occluder.0.enabled {
            occluders += 1;
            edges += occluder.0.vertices.len();
        }
    }
    for (handle, occluder, _) in outlines.values() {
        let active = world
            .get_by_handle::<Presentation>(*handle)
            .is_none_or(|p| p.active);
        if active && occluder.enabled {
            occluders += 1;
            edges += occluder.vertices.len();
        }
    }
    if lights > MAX_LIGHTS2D
        || occluders > MAX_OCCLUDERS2D
        || edges > MAX_OCCLUDER_EDGES2D
        || environments > 1
    {
        diagnostics.push(Diagnostic::new(
            "lighting2d_budget",
            "/entities",
            format!(
                "2D lighting allows {MAX_LIGHTS2D} active lights, {MAX_OCCLUDERS2D} active occluders, {MAX_OCCLUDER_EDGES2D} total active polygon edges and one active environment"
            ),
        ));
    }
    if diagnostics.is_empty()
        && let Some(c) = cache
    {
        for (h, check) in pending_checks {
            c.validated_entities.insert(h, check);
        }
        c.last_valid_stamp = Some(world.world_mutation_stamp());
    }
    diagnostics
}

fn project(world: &EngineWorld, entities: &mut [RenderEntity]) -> Result<(), String> {
    if !world.has_component_type::<ColliderOccluder2d>() {
        return Ok(());
    }
    let mut cache_guard = world
        .resource::<crate::state::PhysicsState>()
        .and_then(|s| s.shadow_cache.lock().ok());
    if let Some(cache) = cache_guard.as_deref_mut() {
        cache.sync_epochs(world);
    }
    let mut outlines: BTreeMap<&str, (EntityHandle, Light2dOccluder, u64)> = BTreeMap::new();
    for (view, config) in world.iter_views_with::<ColliderOccluder2d>() {
        let id = view.id();
        let handle = view.handle();
        if view.get::<CoreLight2dOccluder>().is_some() {
            return Err("Collider shadow and explicit polygon cannot own the same entity".into());
        }
        let collider = view
            .get::<Collider2d>()
            .ok_or("Collider shadow needs collider")?;
        if view.get::<RigidBody2d>().is_none() {
            return Err("Collider shadow needs a2D rigid body".into());
        }
        let transform = view
            .get::<Transform>()
            .ok_or("Collider shadow needs transform")?;
        let (outline, version) = if let Some(cache) = cache_guard.as_deref_mut() {
            cache.get_or_build_outline(handle, collider, transform.scale, config)?
        } else {
            (collider_occluder2d(collider, transform.scale, config)?, 1)
        };
        outlines.insert(id, (handle, outline, version));
    }
    if outlines.is_empty() {
        return Ok(());
    }
    let diagnostics = validate_live_lighting2d_cached(world, &outlines, cache_guard.as_deref_mut());
    if !diagnostics.is_empty() {
        return Err(serde_json::to_string(&diagnostics).map_err(|e| e.to_string())?);
    }
    for entity in entities {
        if let Some((_, outline, _)) = outlines.get(entity.id.as_str()) {
            entity.light2d_occluder = Some(outline.clone());
        }
    }
    Ok(())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<ColliderOccluder2d>(COLLIDER_OCCLUDER2D,json!({"requires":[COLLIDER2D,RIGID_BODY2D,engine_model::TRANSFORM],"description":"Read-only shadow silhouette from2D collider. Box/polygon<=16 exact; circle/capsule16 vertices. No compounds. Cannot coexist with explicit light2d_occluder. Combined lighting capacity enforced.","fields":{"mask":{"type":"integer","minimum":0,"maximum":65535,"default":1},"enabled":{"type":"boolean","default":true}}}), |_|Ok(()))?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.collider_shadow2d@1", validate)?;
    // World, gated (CONT-5): `project` reads the whole scene, but returns before
    // touching any row when no entity has a collider occluder.
    builder.add_scoped_presentation_modifier(
        "engine.collider_shadow2d@1",
        PresentationModifierScope::World {
            when_present: Some(COLLIDER_OCCLUDER2D.into()),
        },
        project,
    )?;
    Ok(())
}
