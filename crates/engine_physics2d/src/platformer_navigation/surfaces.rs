//! One identity per physical box or tile run; no proxy colliders are generated.
use super::*;
use admission::{component, pose};
use engine_model::Scene;

pub(super) fn key(graph: &PlatformerGraph2d, node: &PlatformerNode2d) -> String {
    let entity = &graph.supports[node.support];
    match node.tile_cell {
        Some([x, y]) => match node.tile_edge {
            Some(edge) => format!("{entity}:{x},{y}:edge{edge}"),
            None => format!("{entity}:{x},{y}"),
        },
        None => entity.clone(),
    }
}
pub(super) fn required(graph: &PlatformerGraph2d) -> BTreeSet<String> {
    graph
        .nodes
        .values()
        .map(|n| key(graph, n))
        .chain(
            graph
                .supports
                .iter()
                .enumerate()
                .filter(|(i, _)| {
                    !graph
                        .nodes
                        .values()
                        .any(|n| n.support == *i && n.tile_cell.is_some())
                })
                .map(|(_, id)| id.clone()),
        )
        .collect()
}
pub(super) struct TileRun {
    pub edge: Option<u8>,
    pub vertices: Option<Vec<[f32; 2]>>,
    pub max: [f32; 2],
    pub cell: [u32; 2],
    pub surface: PlatformerSurface2d,
    pub min: [f32; 2],
}
pub(super) fn tile_runs(scene: &Scene, entity: &str) -> Result<Vec<TileRun>, String> {
    let tile: crate::TileCollider2d = component(scene, entity, crate::TILE_COLLIDER2D)?;
    let body: crate::RigidBody2d = component(scene, entity, crate::RIGID_BODY2D)?;
    let collider: crate::Collider2d = component(scene, entity, crate::COLLIDER2D)?;
    let transform = pose(scene, entity)?;
    tile_runs_from_parts(&tile, &body, &collider, &transform)
}

fn tile_runs_live(world: &EngineWorld, entity: &str) -> Result<Vec<TileRun>, String> {
    let tile = world
        .get::<crate::TileCollider2d>(entity)
        .ok_or_else(|| format!("Missing {}", crate::TILE_COLLIDER2D))?;
    let body = world
        .get::<crate::RigidBody2d>(entity)
        .ok_or_else(|| format!("Missing {}", crate::RIGID_BODY2D))?;
    let collider = world
        .get::<crate::Collider2d>(entity)
        .ok_or_else(|| format!("Missing {}", crate::COLLIDER2D))?;
    let transform = crate::geometry::world_transform(
        world
            .get::<engine_core::Transform>(entity)
            .ok_or("Missing platformer support transform")?,
        crate::geometry::parent(world, entity)?,
    )?;
    tile_runs_from_parts(tile, body, collider, &transform)
}

fn tile_runs_from_parts(
    tile: &crate::TileCollider2d,
    body: &crate::RigidBody2d,
    collider: &crate::Collider2d,
    transform: &engine_core::Transform,
) -> Result<Vec<TileRun>, String> {
    crate::tiles::validate_geometry(tile, body, collider, transform)?;
    if collider.sensor
        || (glam::Quat::from_array(transform.rotation) * glam::Vec3::Y - glam::Vec3::Y)
            .length_squared()
            > 1e-8
    {
        return Err("Platformer tile stations require upright nonsensor fixed maps".into());
    }
    let mut result = Vec::new();
    for part in crate::tiles::collision_parts(tile, transform)? {
        if let Some(polygon) = part.shape.as_convex_polygon() {
            let vertices: Vec<[f32; 2]> = polygon
                .points()
                .iter()
                .map(|p| {
                    [
                        transform.translation[0] + part.pose.translation.x + p.x,
                        transform.translation[1] + part.pose.translation.y + p.y,
                    ]
                })
                .collect();
            let min = [
                vertices.iter().map(|p| p[0]).fold(f32::INFINITY, f32::min),
                vertices.iter().map(|p| p[1]).fold(f32::INFINITY, f32::min),
            ];
            let max = [
                vertices
                    .iter()
                    .map(|p| p[0])
                    .fold(f32::NEG_INFINITY, f32::max),
                vertices
                    .iter()
                    .map(|p| p[1])
                    .fold(f32::NEG_INFINITY, f32::max),
            ];
            for edge in 0..vertices.len() {
                let a = glam::Vec2::from_array(vertices[edge]);
                let b = glam::Vec2::from_array(vertices[(edge + 1) % vertices.len()]);
                let delta = b - a;
                let normal = glam::Vec2::new(delta.y, -delta.x).normalize();
                if normal.y <= 0. {
                    continue;
                }
                let width = delta.x.abs();
                result.push(TileRun {
                    cell: part.first_cell,
                    edge: Some(edge as u8),
                    vertices: Some(vertices.clone()),
                    min,
                    max,
                    surface: PlatformerSurface2d {
                        polygon: true,
                        center: ((a + b) * 0.5).to_array(),
                        half_width: width * 0.5,
                        scale_x: width,
                        one_way: false,
                        normal: normal.to_array(),
                        rotating: false,
                    },
                });
            }
            continue;
        }
        let shape = part
            .shape
            .as_cuboid()
            .ok_or("Unsupported tile collision shape")?;
        let center = [
            transform.translation[0] + part.pose.translation.x,
            transform.translation[1] + part.pose.translation.y,
        ];
        let half = shape.half_extents;
        result.push(TileRun {
            edge: None,
            vertices: None,
            max: [center[0] + half.x, center[1] + half.y],
            cell: part.first_cell,
            surface: PlatformerSurface2d {
                polygon: false,
                center: [center[0], center[1] + half.y],
                half_width: half.x,
                scale_x: half.x * 2.,
                one_way: part.one_way,
                normal: [0., 1.],
                rotating: false,
            },
            min: [center[0] - half.x, center[1] - half.y],
        });
    }
    Ok(result)
}
pub(super) fn resolve(
    scene: &Scene,
    graph: &PlatformerGraph2d,
) -> Result<BTreeMap<String, PlatformerSurface2d>, String> {
    graph::validate(graph)?;
    let mut result = BTreeMap::new();
    for (index, entity) in graph.supports.iter().enumerate() {
        let nodes: Vec<_> = graph
            .nodes
            .values()
            .filter(|n| n.support == index)
            .collect();
        let carrier = graph.links.values().any(|l| l.carrier == Some(index));
        if nodes.iter().any(|n| n.tile_cell.is_some()) {
            if carrier || nodes.iter().any(|n| n.tile_cell.is_none()) {
                return Err("Tile runs cannot be carriers or mix box station identity".into());
            }
            let runs = tile_runs(scene, entity)?;
            for node in nodes {
                let run = runs
                    .iter()
                    .find(|r| Some(r.cell) == node.tile_cell && r.edge == node.tile_edge)
                    .ok_or("Tile station must name an exact first-cell run and polygon edge")?;
                result.insert(key(graph, node), run.surface.clone());
            }
        } else {
            let transform = pose(scene, entity)?;
            let body: crate::RigidBody2d = component(scene, entity, crate::RIGID_BODY2D)?;
            let collider: crate::Collider2d = component(scene, entity, crate::COLLIDER2D)?;
            let policy: crate::CharacterPlatform2d =
                component(scene, entity, crate::CHARACTER_PLATFORM2D)?;
            if nodes.is_empty() {
                crate::platform::validate_motion(&policy, &body, &collider, &transform)?;
            } else {
                crate::platform::validate_geometry(&body, &collider, &transform)?;
                if body.kind != crate::BodyKind2d::Fixed {
                    return Err("Platformer stations require fixed supports".into());
                }
            }
            let up = if policy.rotating {
                glam::Quat::from_array(transform.rotation) * glam::Vec3::Y
            } else {
                glam::Vec3::Y
            };
            result.insert(
                entity.clone(),
                PlatformerSurface2d {
                    polygon: false,
                    center: [
                        transform.translation[0] + up.x * transform.scale[1] * 0.5,
                        transform.translation[1] + up.y * transform.scale[1] * 0.5,
                    ],
                    half_width: transform.scale[0] * 0.5,
                    scale_x: transform.scale[0],
                    one_way: policy.one_way,
                    normal: [up.x, up.y],
                    rotating: policy.rotating,
                },
            );
        }
    }
    for link in graph
        .links
        .values()
        .filter(|l| l.kind == PlatformerLinkKind2d::Ride)
    {
        if [&link.from, &link.to]
            .iter()
            .any(|node| result[&key(graph, &graph.nodes[*node])].polygon)
        {
            return Err("Ride stations require flat box or rectangular tile tops".into());
        }
    }
    for surface in result.values() {
        validate(surface)?;
    }
    Ok(result)
}

/// Live-world equivalent of [`resolve`] without serializing the full `Scene`.
pub(super) fn resolve_live(
    world: &EngineWorld,
    graph: &PlatformerGraph2d,
) -> Result<BTreeMap<String, PlatformerSurface2d>, String> {
    graph::validate(graph)?;
    let mut result = BTreeMap::new();
    for (index, entity) in graph.supports.iter().enumerate() {
        let nodes: Vec<_> = graph
            .nodes
            .values()
            .filter(|n| n.support == index)
            .collect();
        let carrier = graph.links.values().any(|l| l.carrier == Some(index));
        if nodes.iter().any(|n| n.tile_cell.is_some()) {
            if carrier || nodes.iter().any(|n| n.tile_cell.is_none()) {
                return Err("Tile runs cannot be carriers or mix box station identity".into());
            }
            let runs = tile_runs_live(world, entity)?;
            for node in nodes {
                let run = runs
                    .iter()
                    .find(|r| Some(r.cell) == node.tile_cell && r.edge == node.tile_edge)
                    .ok_or("Tile station must name an exact first-cell run and polygon edge")?;
                result.insert(key(graph, node), run.surface.clone());
            }
        } else {
            let transform = crate::geometry::world_transform(
                world
                    .get::<engine_core::Transform>(entity)
                    .ok_or("Missing platformer support transform")?,
                crate::geometry::parent(world, entity)?,
            )?;
            let body = world
                .get::<crate::RigidBody2d>(entity)
                .ok_or_else(|| format!("Missing {}", crate::RIGID_BODY2D))?;
            let collider = world
                .get::<crate::Collider2d>(entity)
                .ok_or_else(|| format!("Missing {}", crate::COLLIDER2D))?;
            let policy = world
                .get::<crate::CharacterPlatform2d>(entity)
                .ok_or_else(|| format!("Missing {}", crate::CHARACTER_PLATFORM2D))?;
            if nodes.is_empty() {
                crate::platform::validate_motion(policy, body, collider, &transform)?;
            } else {
                crate::platform::validate_geometry(body, collider, &transform)?;
                if body.kind != crate::BodyKind2d::Fixed {
                    return Err("Platformer stations require fixed supports".into());
                }
            }
            let up = if policy.rotating {
                glam::Quat::from_array(transform.rotation) * glam::Vec3::Y
            } else {
                glam::Vec3::Y
            };
            result.insert(
                entity.clone(),
                PlatformerSurface2d {
                    polygon: false,
                    center: [
                        transform.translation[0] + up.x * transform.scale[1] * 0.5,
                        transform.translation[1] + up.y * transform.scale[1] * 0.5,
                    ],
                    half_width: transform.scale[0] * 0.5,
                    scale_x: transform.scale[0],
                    one_way: policy.one_way,
                    normal: [up.x, up.y],
                    rotating: policy.rotating,
                },
            );
        }
    }
    for link in graph
        .links
        .values()
        .filter(|l| l.kind == PlatformerLinkKind2d::Ride)
    {
        if [&link.from, &link.to]
            .iter()
            .any(|node| result[&key(graph, &graph.nodes[*node])].polygon)
        {
            return Err("Ride stations require flat box or rectangular tile tops".into());
        }
    }
    for surface in result.values() {
        validate(surface)?;
    }
    Ok(result)
}

pub(super) fn validate(s: &PlatformerSurface2d) -> Result<(), String> {
    if s.center.iter().any(|v| !bounded(*v, -100000., 100000.))
        || !bounded(s.half_width, 0.0005, 500.)
        || !bounded(s.scale_x, 0.001, 1000.)
        || s.half_width != s.scale_x * 0.5
        || s.normal.iter().any(|v| !v.is_finite())
        || (glam::Vec2::from_array(s.normal).length_squared() - 1.).abs() > 1e-5
        || (!s.rotating && !s.polygon && s.normal != [0., 1.])
        || (s.polygon && (s.rotating || s.one_way || s.normal[1] <= 0.))
        || (s.rotating && s.one_way)
    {
        return Err("Invalid bounded platformer support frame".into());
    }
    Ok(())
}

/// Ground line plus the vertical-capsule foot lift needed on an inclined plane.
/// Radius includes skin; flat legacy surfaces preserve their original arithmetic.
pub(super) fn foot_height(surface: &PlatformerSurface2d, x: f32, radius: f32) -> f32 {
    if !surface.polygon {
        return surface.center[1];
    }
    surface.center[1] - (x - surface.center[0]) * surface.normal[0] / surface.normal[1]
        + radius * (1. / surface.normal[1] - 1.)
}
