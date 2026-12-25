//! Bounded convex geometry and collision groups, independent of rendering assets.
use super::*;

pub const CONVEX_COLLIDER: &str = "engine.convex_collider@1";
pub const COMPOUND_COLLIDER: &str = "engine.compound_collider@1";
pub const COLLISION_GROUPS: &str = "engine.collision_groups@1";
pub const MAX_CONVEX_VERTICES: usize = 64;
pub const MAX_COMPOUND_PARTS: usize = 16;
pub const MAX_COLLISION_POINTS: usize = 32_768;

/// A point cloud whose convex hull is the collision surface. Interior points are
/// permitted, but duplicate points and coplanar/near-zero-volume sets are rejected.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ConvexCollider {
    pub vertices: Vec<[f32; 3]>,
}

/// Explicit local geometry in meters, shared by compound parts and spatial queries.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ConvexShape3d {
    Box { size: [f32; 3] },
    Sphere { radius: f32 },
    Capsule { radius: f32, height: f32 },
    Hull { vertices: Vec<[f32; 3]> },
}
impl Default for ConvexShape3d {
    fn default() -> Self {
        Self::Sphere { radius: 0.5 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ColliderPart3d {
    pub shape: ConvexShape3d,
    pub translation: [f32; 3],
    /// Unit XYZW quaternion in the owning body's local frame.
    pub rotation: [f32; 4],
}

/// One body and one sensor/material/filter policy, with several convex parts.
/// Concave spaces between parts remain empty. Parts may overlap.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CompoundCollider {
    pub parts: Vec<ColliderPart3d>,
}

/// Both masks must match: (A.memberships & B.filter) and (B.memberships & A.filter).
/// Omission keeps all groups enabled, preserving legacy scenes.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CollisionGroups {
    pub memberships: u32,
    pub filter: u32,
}
impl Default for CollisionGroups {
    fn default() -> Self {
        Self {
            memberships: u32::MAX,
            filter: u32::MAX,
        }
    }
}
impl CollisionGroups {
    pub(crate) fn backend(&self) -> InteractionGroups {
        InteractionGroups::new(
            Group::from_bits_retain(self.memberships),
            Group::from_bits_retain(self.filter),
            InteractionTestMode::And,
        )
    }
}

pub(crate) fn unit_rotation(rotation: [f32; 4]) -> bool {
    rotation.iter().all(|v| v.is_finite())
        && (rotation.iter().map(|v| v * v).sum::<f32>() - 1.).abs() <= 1e-5
}

#[cfg(test)]
thread_local! {
    static CONVEX_HULL_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_convex_hull_calls() {
    CONVEX_HULL_CALLS.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn convex_hull_calls() -> usize {
    CONVEX_HULL_CALLS.with(std::cell::Cell::get)
}

#[inline]
fn build_convex_hull(points: &[Vector]) -> Option<SharedShape> {
    #[cfg(test)]
    CONVEX_HULL_CALLS.with(|c| c.set(c.get() + 1));
    SharedShape::convex_hull(points)
}

pub(crate) fn validate_vertices(vertices: &[[f32; 3]]) -> Result<(), String> {
    if !(4..=MAX_CONVEX_VERTICES).contains(&vertices.len())
        || !vertices
            .iter()
            .flatten()
            .all(|v| finite_range(*v, -1000., 1000.))
    {
        return Err(format!(
            "Convex geometry requires 4..={MAX_CONVEX_VERTICES} finite points within +/-1000"
        ));
    }
    for (index, vertex) in vertices.iter().enumerate() {
        if vertices[..index].contains(vertex) {
            return Err("Convex geometry contains duplicate points".into());
        }
    }
    // A volume threshold rejects numerically fragile almost-planar input before
    // invoking hull construction. Translation is removed to avoid origin bias.
    let a = Vector::from_array(vertices[0]);
    let b = vertices
        .iter()
        .map(|v| Vector::from_array(*v))
        .max_by(|x, y| x.distance_squared(a).total_cmp(&y.distance_squared(a)))
        .unwrap();
    let c = vertices
        .iter()
        .map(|v| Vector::from_array(*v))
        .max_by(|x, y| {
            (b - a)
                .cross(*x - a)
                .length_squared()
                .total_cmp(&(b - a).cross(*y - a).length_squared())
        })
        .unwrap();
    let normal = (b - a).cross(c - a);
    let volume = vertices
        .iter()
        .map(|v| normal.dot(Vector::from_array(*v) - a).abs())
        .fold(0., f32::max);
    if !volume.is_finite() || volume <= 1e-9 {
        return Err(
            "Convex geometry must have nonzero 3D volume (tetrahedron determinant > 1e-9)".into(),
        );
    }
    let points: Vec<_> = vertices.iter().copied().map(Vector::from_array).collect();
    build_convex_hull(&points).ok_or("Convex hull construction failed")?;
    Ok(())
}

pub(crate) fn convex_shape(shape: &ConvexShape3d, scale: [f32; 3]) -> Result<SharedShape, String> {
    let uniform = (scale[0] - scale[1]).abs() <= 1e-5 * scale[0].max(scale[1])
        && (scale[0] - scale[2]).abs() <= 1e-5 * scale[0].max(scale[2]);
    let size_valid = |size: &[f32]| size.iter().all(|v| finite_range(*v, 0.001, 1000.));
    let shape = match shape {
        ConvexShape3d::Box { size } if size_valid(size) => SharedShape::cuboid(
            size[0] * scale[0] * 0.5,
            size[1] * scale[1] * 0.5,
            size[2] * scale[2] * 0.5,
        ),
        ConvexShape3d::Sphere { radius } if size_valid(&[*radius]) && uniform => {
            SharedShape::ball(radius * scale[0])
        }
        ConvexShape3d::Capsule { radius, height }
            if size_valid(&[*radius, *height]) && *height >= 2. * radius && uniform =>
        {
            SharedShape::capsule_y((height - 2. * radius) * scale[0] * 0.5, radius * scale[0])
        }
        ConvexShape3d::Hull { vertices } => {
            validate_vertices(vertices)?;
            let points: Vec<_> = vertices.iter()
                .map(|v| Vector::from_array(*v) * Vector::from_array(scale)).collect();
            build_convex_hull(&points).ok_or("Scaled convex hull construction failed")?
        }
        _ => return Err("Convex dimensions must be finite in 0.001..1000; capsules require height >= 2*radius and curved parts require uniform scale".into()),
    };
    validate_bounds(&shape)?;
    Ok(shape)
}

fn validate_bounds(shape: &SharedShape) -> Result<(), String> {
    let bounds = shape.compute_local_aabb();
    if !bounds.mins.is_finite()
        || !bounds.maxs.is_finite()
        || bounds.mins.abs().max_element() > 100000.
        || bounds.maxs.abs().max_element() > 100000.
    {
        Err("Scaled collision geometry must remain within +/-100000 meters of its body".into())
    } else {
        Ok(())
    }
}

pub(crate) fn validate_compound(value: &CompoundCollider) -> Result<(), String> {
    if !(1..=MAX_COMPOUND_PARTS).contains(&value.parts.len()) {
        return Err(format!(
            "Compound geometry requires 1..={MAX_COMPOUND_PARTS} convex parts"
        ));
    }
    for part in &value.parts {
        if !part
            .translation
            .iter()
            .all(|v| finite_range(*v, -1000., 1000.))
            || !unit_rotation(part.rotation)
        {
            return Err(
                "Compound part requires bounded translation and a unit XYZW rotation".into(),
            );
        }
        convex_shape(&part.shape, [1.; 3])?;
    }
    Ok(())
}

pub(crate) fn compound_shape(
    value: &CompoundCollider,
    scale: [f32; 3],
) -> Result<SharedShape, String> {
    validate_compound(value)?;
    if (scale[0] - scale[1]).abs() > 1e-5 * scale[0].max(scale[1])
        || (scale[0] - scale[2]).abs() > 1e-5 * scale[0].max(scale[2])
    {
        return Err(
            "Compound colliders require uniform world scale so rotated parts cannot shear".into(),
        );
    }
    let parts = value
        .parts
        .iter()
        .map(|part| {
            Ok((
                Pose::from_parts(
                    Vector::from_array(part.translation) * scale[0],
                    Rotation::from_array(part.rotation),
                ),
                convex_shape(&part.shape, scale)?,
            ))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let shape = SharedShape::compound(parts);
    validate_bounds(&shape)?;
    Ok(shape)
}

pub(crate) fn point_count(
    convex: Option<&ConvexCollider>,
    compound: Option<&CompoundCollider>,
) -> usize {
    convex.map_or(0, |v| v.vertices.len())
        + compound.map_or(0, |v| {
            v.parts
                .iter()
                .map(|p| match &p.shape {
                    ConvexShape3d::Hull { vertices } => vertices.len(),
                    _ => 0,
                })
                .sum::<usize>()
        })
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<ConvexCollider>(CONVEX_COLLIDER,json!({"requires":[RIGID_BODY,COLLIDER,"engine.transform3d@1"],"description":"Convex hull point cloud; shape=convex_hull. Noncoplanar, unique finite local points; scaling is baked into geometry.","fields":{"vertices":{"type":"array","items":"float3","min_length":4,"max_length":MAX_CONVEX_VERTICES,"coordinate_bounds":[-1000,1000]}}}),|v| validate_vertices(&v.vertices))?;
    builder.register_component::<CompoundCollider>(COMPOUND_COLLIDER,json!({"requires":[RIGID_BODY,COLLIDER,"engine.transform3d@1"],"description":"One body with explicit convex parts; shape=compound. Uniform positive world scale required.","fields":{"parts":{"type":"array","min_length":1,"max_length":MAX_COMPOUND_PARTS,"items":{"translation":"float3 within +/-1000","rotation":"unit XYZW quaternion","shape":{"kind":["box","sphere","capsule","hull"],"box":"size:float3","sphere":"radius:float","capsule":"radius:float,height:float (total height)","hull":"vertices:4..64 float3"}}}}}),validate_compound)?;
    builder.register_component::<CollisionGroups>(COLLISION_GROUPS,json!({"requires":[RIGID_BODY,COLLIDER],"description":"Symmetric AND membership/filter masks. Absent means all groups enabled.","fields":{"memberships":{"type":"integer","minimum":0,"maximum":u32::MAX},"filter":{"type":"integer","minimum":0,"maximum":u32::MAX}}}),|_| Ok(()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn forged_geometry_or_groups_in_a_resigned_checkpoint_fail_atomically() {
        let id = "c7200000-0000-4000-8000-000000000001";
        let scene: engine_model::Scene = serde_json::from_value(json!({"schema_version":1,"id":"c7200000-0000-4000-8000-000000000000","label":"Geometry restore","entities":{id:{"label":"Hull","parent":null,"components":{
            "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
            RIGID_BODY:RigidBody {kind:"fixed".into(),..Default::default()},
            COLLIDER:Collider {shape:"convex_hull".into(),sensor:false},
            CONVEX_COLLIDER:ConvexCollider {vertices:vec![[0.,0.,0.],[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]]}
        }}}})).unwrap();
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        let mut engine = builder.build(scene, 1).unwrap();
        let before = engine.checkpoint().unwrap();
        for mutation in ["shape", "groups", "cached_geometry"] {
            let mut checkpoint = before.clone();
            let mut state: PhysicsState =
                serde_json::from_value(checkpoint.resources[PHYSICS_STATE].clone()).unwrap();
            let handle = state.links[id].collider;
            match mutation {
                "shape" => state.world.colliders[handle].set_shape(SharedShape::ball(0.5)),
                "groups" => state.world.colliders[handle].set_collision_groups(
                    CollisionGroups {
                        memberships: 1,
                        filter: 0,
                    }
                    .backend(),
                ),
                "cached_geometry" => {
                    state
                        .links
                        .get_mut(id)
                        .unwrap()
                        .convex_config
                        .as_mut()
                        .unwrap()
                        .vertices[1][0] = 2.
                }
                _ => unreachable!(),
            }
            checkpoint
                .resources
                .insert(PHYSICS_STATE.into(), serde_json::to_value(state).unwrap());
            checkpoint.checksum = engine_core::canonical_hash(&(
                checkpoint.format,
                &checkpoint.engine,
                &checkpoint.catalog_hash,
                &checkpoint.scene_revision,
                checkpoint.tick,
                checkpoint.seed,
                &checkpoint.scene,
                &checkpoint.resources,
                &checkpoint.events,
            ))
            .unwrap();
            assert!(engine.restore(checkpoint).is_err(), "{mutation}");
            assert_eq!(before, engine.checkpoint().unwrap());
        }
    }
}
