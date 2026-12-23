//! World anchors are authored references; projected positions are host observations.
use crate::{UI, UiLayout, ui_source::UiSource};
use engine_core::{Component, EngineBuilder, EngineWorld};
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

pub const UI_WORLD_ANCHOR: &str = "engine.ui_world_anchor@1";
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiWorldAnchor {
    /// Target entity UUID whose composed world origin anchors this UI root.
    /// Mutually exclusive with `position`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target: String,
    /// Explicit world-space `[x, y, z]` coordinate in meters (for floating
    /// damage numbers / world labels without a target entity). Mutually exclusive with `target`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<[f32; 3]>,
    /// World-axis offset from the target origin (or `position`), in meters.
    #[serde(default)]
    pub offset: [f32; 3],
    /// Fraction of this UI root's rectangle placed on the projected point.
    #[serde(default = "default_pivot")]
    pub pivot: [f32; 2],
}
fn default_pivot() -> [f32; 2] {
    [0.5, 1.]
}
/// Normalized top-left canvas coordinates, or None for a clipped/absent target.
/// This map is an observation for one render; it is never saved.
pub type UiWorldProjections = BTreeMap<String, Option<[f32; 2]>>;
pub fn validate_ui_world_anchor(anchor: &UiWorldAnchor) -> Result<(), String> {
    let has_target = !anchor.target.is_empty();
    let has_position = anchor.position.is_some();
    if has_target == has_position {
        return Err(
            "World UI anchor requires exactly one of a target UUID or an explicit world position"
                .into(),
        );
    }
    if has_target && !engine_model::is_canonical_uuid(&anchor.target) {
        return Err(
            "World UI anchor requires a target UUID, finite offset within +/-100000 and pivot 0..1"
                .into(),
        );
    }
    if let Some(position) = anchor.position
        && position
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 100_000.)
    {
        return Err("World UI anchor position must be finite within +/-100000".into());
    }
    if anchor
        .offset
        .iter()
        .any(|v| !v.is_finite() || v.abs() > 100_000.)
        || anchor
            .pivot
            .iter()
            .any(|v| !v.is_finite() || !(0. ..=1.).contains(v))
    {
        return Err(
            "World UI anchor requires a target UUID, finite offset within +/-100000 and pivot 0..1"
                .into(),
        );
    }
    Ok(())
}
impl crate::ui_source::UiComponent for UiWorldAnchor {
    fn numbers_are_finite(&self) -> bool {
        self.position
            .iter()
            .flatten()
            .chain(&self.offset)
            .chain(&self.pivot)
            .all(|v| v.is_finite())
    }
}
pub(crate) fn read(source: UiSource<'_>, id: &str) -> Result<Option<UiWorldAnchor>, String> {
    let anchor = source
        .component::<UiWorldAnchor>(id, UI_WORLD_ANCHOR)?
        .map(std::borrow::Cow::into_owned);
    if let Some(anchor) = &anchor {
        validate_ui_world_anchor(anchor)?;
        if let UiSource::Scene(scene) = source
            && !anchor.target.is_empty()
            && !scene.entities.contains_key(&anchor.target)
        {
            return Err(format!(
                "World UI anchor {id} target {} is absent",
                anchor.target
            ));
        }
        if source
            .component::<UiLayout>(id, crate::UI_LAYOUT)?
            .is_some_and(|layout| layout.parent.is_some())
        {
            return Err(
                "World UI anchors must be UI roots; descendants inherit the projected root".into(),
            );
        }
    }
    Ok(anchor)
}
/// Read target origins (or explicit world positions) from the same sampled matrices
/// used for drawing. A disappeared target hides its label; it never silently binds
/// a different UUID.
pub fn ui_world_anchor_points(
    world: &EngineWorld,
    matrices: Option<&BTreeMap<String, Mat4>>,
) -> Result<BTreeMap<String, Option<[f32; 3]>>, String> {
    if !world.has_component_type::<UiWorldAnchor>() {
        return Ok(BTreeMap::new());
    }
    let mut points = BTreeMap::new();
    for (id, anchor) in world.iter::<UiWorldAnchor>() {
        validate_ui_world_anchor(anchor)?;
        let point = if let Some(position) = anchor.position {
            let point = Vec3::from_array(position) + Vec3::from_array(anchor.offset);
            if !point.is_finite() || point.abs().max_element() > 100_000. {
                return Err("World UI position exceeds projection bounds +/-100000".into());
            }
            Some(point.to_array())
        } else if world.contains(&anchor.target) {
            let matrix = match matrices {
                Some(values) => values
                    .get(&anchor.target)
                    .copied()
                    .ok_or("Missing sampled world UI target")?,
                None => world.world_matrix(&anchor.target)?,
            };
            let point = matrix.transform_point3(Vec3::ZERO) + Vec3::from_array(anchor.offset);
            if !point.is_finite() || point.abs().max_element() > 100_000. {
                return Err("World UI target exceeds projection bounds +/-100000".into());
            }
            Some(point.to_array())
        } else {
            None
        };
        points.insert(id.to_owned(), point);
    }
    Ok(points)
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiWorldAnchor>(UI_WORLD_ANCHOR,json!({"requires":[UI],"entity_references":["/target"],"description":"UI root projected from an explicit world target UUID or a direct world-space [x,y,z] position. Viewport/camera projections are read-only host observations; clipped/absent targets hide the subtree. rect x/y are pixel offsets; pivot selects the point within the root.","fields":{"target":{"type":"string","format":"uuid","optional":true},"position":{"type":"float_array","length":3,"optional":true,"range":[-100000,100000]},"offset":{"type":"float_array","length":3,"default":[0,0,0],"range":[-100000,100000]},"pivot":{"type":"float_array","length":2,"default":[0.5,1],"range":[0,1]}}}),validate_ui_world_anchor)?;
    builder.enable_runtime_component_validation::<UiWorldAnchor>(UI_WORLD_ANCHOR, |a| {
        a.position
            .is_none_or(|p| p.iter().all(|&v| crate::wire_f32(v)))
            && a.offset.iter().all(|&v| crate::wire_f32(v))
            && a.pivot.iter().all(|&v| crate::wire_f32(v))
    })?;
    builder.enable_runtime_component_hash::<UiWorldAnchor>(UI_WORLD_ANCHOR)?;
    Ok(())
}
