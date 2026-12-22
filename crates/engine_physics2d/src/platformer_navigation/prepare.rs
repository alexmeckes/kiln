//! Source-only graph preparation: marked boxes, tile runs and convex tile faces.
//! Conservative box envelopes and exact capsule/polygon sweeps; no game callbacks.
use super::*;
use crate::{
    BodyKind2d, CharacterController2d, CharacterPlatform2d, Collider2d, ColliderShape2d,
    RigidBody2d,
};
use admission::{component, pose};
use engine_model::Scene;
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformerPrepare2d {
    pub actor: String,
    pub speed: f32,
    /// Maximum discrete flight duration, 1..600 ticks.
    pub max_flight_ticks: u32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformerPreparation2d {
    pub graph: PlatformerGraph2d,
    pub radius: f32,
    pub height: f32,
    pub rejected_links: u32,
    /// Moving bodies are runtime obstacles, never static clearance evidence.
    pub moving_obstacles: Vec<String>,
    pub sweep_checks: u32,
}
struct Surface {
    entity: String,
    tile_cell: Option<[u32; 2]>,
    tile_edge: Option<u8>,
    top: PlatformerSurface2d,
    vertices: Option<Vec<[f32; 2]>>,
    min: [f32; 2],
    max: [f32; 2],
    one_way: bool,
    marked: bool,
}
fn same_surface(a: &Surface, b: &Surface) -> bool {
    a.entity == b.entity && a.tile_cell == b.tile_cell && a.tile_edge == b.tile_edge
}
fn stable(value: impl Serialize) -> Result<String, String> {
    let hash = engine_core::canonical_hash(&value)?;
    // canonical_hash is a SHA256 hex string. Identity is deterministic across
    // hosts and scoped by the full source entity, station role or link endpoints.
    let hex = hash.strip_prefix("sha256:").unwrap_or(&hash);
    if hex.len() < 32 {
        return Err("Invalid canonical geometry hash".into());
    }
    Ok(format!(
        "{}-{}-4{}-8{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        &hex[17..20],
        &hex[20..32]
    ))
}
// The capsule includes the controller skin. A 0.1 mm geometric tolerance
// admits tangent/endpoint support contacts, never a visible obstacle penetration.
fn swept(
    obstacle: &Surface,
    a: [f32; 2],
    b: [f32; 2],
    radius: f32,
    height: f32,
) -> Result<bool, String> {
    let Some(vertices) = &obstacle.vertices else {
        return Ok(a[0].min(b[0]) - radius < obstacle.max[0]
            && a[0].max(b[0]) + radius > obstacle.min[0]
            && a[1].min(b[1]) < obstacle.max[1] - 0.0001
            && a[1].max(b[1]) + height > obstacle.min[1]);
    };
    use rapier2d::{
        parry::query::{ShapeCastOptions, ShapeCastStatus, cast_shapes, contact},
        prelude::*,
    };
    let points: Vec<_> = vertices.iter().map(|v| Vector::from_array(*v)).collect();
    let polygon = SharedShape::convex_polyline(points).ok_or("Invalid route polygon")?;
    let capsule = SharedShape::capsule_y(height * 0.5 - radius, radius);
    let pose = Pose::from_translation(Vector::new(a[0], a[1] + height * 0.5));
    let fixed = Pose::IDENTITY;
    if contact(&fixed, polygon.as_ref(), &pose, capsule.as_ref(), 0.)
        .map_err(|_| "Unsupported route polygon contact")?
        .is_some_and(|c| c.dist < -0.0001)
    {
        return Ok(true);
    }
    let delta = Vector::from_array(b) - Vector::from_array(a);
    let Some(hit) = cast_shapes(
        &fixed,
        Vector::ZERO,
        polygon.as_ref(),
        &pose,
        delta,
        capsule.as_ref(),
        ShapeCastOptions {
            max_time_of_impact: 1.,
            target_distance: 0.,
            stop_at_penetration: false,
            compute_impact_geometry_on_penetration: true,
        },
    )
    .map_err(|_| "Unsupported route polygon sweep")?
    else {
        return Ok(false);
    };
    if matches!(
        hit.status,
        ShapeCastStatus::Failed | ShapeCastStatus::OutOfIterations
    ) {
        return Err("Route polygon sweep did not converge".into());
    }
    Ok(delta.dot(hit.normal1) < -0.0001 && hit.time_of_impact < 0.9999)
}
struct FlightContext<'a> {
    surfaces: &'a [Surface],
    request: &'a PlatformerPrepare2d,
    config: &'a CharacterController2d,
    envelope: [f32; 2],
}
fn flight(
    context: &FlightContext<'_>,
    from: &Surface,
    to: &Surface,
    start: [f32; 2],
    goal: [f32; 2],
    kind: PlatformerLinkKind2d,
    checks: &mut u32,
) -> Result<Option<u32>, String> {
    let FlightContext {
        surfaces,
        request,
        config,
        envelope,
    } = *context;
    let [radius, height] = envelope;
    let dt = 1. / engine_core::TICK_HZ as f32;
    let jump = kind == PlatformerLinkKind2d::Jump;
    let launch = if jump { config.jump_speed } else { 0. };
    let discriminant = launch * launch - 2. * config.gravity * (goal[1] - start[1]);
    if discriminant < 0. {
        return Ok(None);
    }
    let duration = (launch + discriminant.sqrt()) / config.gravity;
    if duration <= 0. || (goal[0] - start[0]).abs() > duration * request.speed {
        return Ok(None);
    }
    let mut p = start;
    let mut velocity = launch;
    for tick in 1..=request.max_flight_ticks {
        if tick > 1 || !jump {
            velocity = (velocity - config.gravity * dt).max(-config.max_fall_speed);
        }
        let next = [
            p[0] + (goal[0] - p[0]).clamp(-request.speed * dt, request.speed * dt),
            p[1] + velocity * dt,
        ];
        let landing = velocity <= 0.
            && next[1] <= goal[1]
            && p[1] >= goal[1]
            && (next[0] - goal[0]).abs() <= 0.025;
        let bottom = if landing { goal[1] } else { next[1].min(p[1]) };
        for obstacle in surfaces {
            *checks += 1;
            if *checks > 1_000_000 {
                return Err(
                    "Platformer preparation exceeds one million bounded sweep checks".into(),
                );
            }
            if (same_surface(obstacle, from) && kind == PlatformerLinkKind2d::Drop)
                || (obstacle.one_way && (velocity > 0. || p[1] < obstacle.max[1] - 0.0001))
            {
                continue;
            }
            let overlaps = if obstacle.vertices.is_some() {
                let end = if landing { [next[0], goal[1]] } else { next };
                swept(obstacle, p, end, radius, height)?
            } else {
                next[0].min(p[0]) - radius < obstacle.max[0]
                    && next[0].max(p[0]) + radius > obstacle.min[0]
                    && bottom < obstacle.max[1] - 0.0001
                    && next[1].max(p[1]) + height > obstacle.min[1]
            };
            if overlaps {
                return Ok(None);
            }
        }
        if landing {
            return Ok(Some(tick));
        }
        if next[1] < to.min[1] - height {
            return Ok(None);
        }
        p = next;
    }
    Ok(None)
}
/// Discover up to32 fixed marked boxes or exposed walkable tile faces and128
/// obstacle surfaces. Unsupported static shapes reject rather than disappearing
/// from the clearance check. Runtime physics remains final authority.
pub fn prepare_platformer2d(
    scene: &Scene,
    request: &PlatformerPrepare2d,
) -> Result<PlatformerPreparation2d, String> {
    if !id(&request.actor)
        || !bounded(request.speed, 0.01, 100.)
        || !(1..=600).contains(&request.max_flight_ticks)
    {
        return Err("Invalid platformer preparation actor, speed or flight budget".into());
    }
    let actor = pose(scene, &request.actor)?;
    let config: CharacterController2d =
        component(scene, &request.actor, crate::CHARACTER_CONTROLLER2D)?;
    let body: RigidBody2d = component(scene, &request.actor, crate::RIGID_BODY2D)?;
    let collider: Collider2d = component(scene, &request.actor, crate::COLLIDER2D)?;
    if body.kind != BodyKind2d::Kinematic
        || collider.shape != ColliderShape2d::Capsule
        || collider.sensor
        || request.speed > config.max_speed
        || !bounded(config.gravity, 0.01, 100.)
        || !bounded(config.jump_speed, 0., 100.)
        || !bounded(config.skin_width, 0.001, 0.2)
        || !bounded(config.max_fall_speed, 0.01, 100.)
    {
        return Err(
            "Preparation requires a valid swept capsule and bounded controller capabilities".into(),
        );
    }
    crate::character::validate_config(&config)?;
    crate::character::validate_geometry(&config, &body, &collider, &actor)?;
    let radius = actor.scale[0] * 0.5 + config.skin_width;
    let height = actor.scale[1] + 2. * config.skin_width;
    if !bounded(radius, 0.001, 100.) || !bounded(height, 2. * radius, 1000.) {
        return Err("Invalid composed capsule dimensions".into());
    }
    let mut surfaces = Vec::new();
    let mut moving_obstacles = Vec::new();
    for (id, e) in &scene.entities {
        if id == &request.actor || !e.components.contains_key(crate::COLLIDER2D) {
            continue;
        }
        let c: Collider2d = component(scene, id, crate::COLLIDER2D)?;
        if c.sensor || collider.memberships & c.filter == 0 || c.memberships & collider.filter == 0
        {
            continue;
        }
        if e.components.contains_key(crate::TILE_COLLIDER2D) {
            let runs = surfaces::tile_runs(scene, id)?;
            for run in &runs {
                let surface = &run.surface;
                let left = surface.center[0] - surface.half_width;
                let right = surface.center[0] + surface.half_width;
                let lower = surfaces::foot_height(surface, left, 0.)
                    .min(surfaces::foot_height(surface, right, 0.));
                // Conservative exposure: a partly covered face stays an obstacle.
                let exposed = !runs.iter().any(|other| {
                    other.cell != run.cell
                        && other.min[1] <= run.max[1] + 0.0001
                        && other.max[1] > lower + 0.0001
                        && other.min[0] < right
                        && other.max[0] > left
                });
                surfaces.push(Surface {
                    entity: id.clone(),
                    tile_cell: Some(run.cell),
                    tile_edge: run.edge,
                    top: surface.clone(),
                    vertices: run.vertices.clone(),
                    min: run.min,
                    max: run.max,
                    one_way: surface.one_way,
                    marked: exposed
                        && surface.normal[1] >= libm::cosf(config.max_slope_angle)
                        && (!surface.polygon || surface.scale_x >= 2. * radius + 0.08),
                });
            }
            continue;
        }
        let b: RigidBody2d = component(scene, id, crate::RIGID_BODY2D)?;
        if b.kind != BodyKind2d::Fixed {
            moving_obstacles.push(id.clone());
            continue;
        }
        let p = pose(scene, id)?;
        crate::platform::validate_geometry(&b, &c, &p)?;
        let policy: Option<CharacterPlatform2d> = e
            .components
            .get(crate::CHARACTER_PLATFORM2D)
            .map(|v| serde::Deserialize::deserialize(v).map_err(|e| e.to_string()))
            .transpose()?;
        surfaces.push(Surface {
            entity: id.clone(),
            tile_cell: None,
            tile_edge: None,
            vertices: None,
            top: PlatformerSurface2d {
                polygon: false,
                center: [p.translation[0], p.translation[1] + p.scale[1] * 0.5],
                half_width: p.scale[0] * 0.5,
                scale_x: p.scale[0],
                one_way: policy.as_ref().is_some_and(|v| v.one_way),
                normal: [0., 1.],
                rotating: false,
            },
            min: [
                p.translation[0] - p.scale[0] * 0.5,
                p.translation[1] - p.scale[1] * 0.5,
            ],
            max: [
                p.translation[0] + p.scale[0] * 0.5,
                p.translation[1] + p.scale[1] * 0.5,
            ],
            one_way: policy.as_ref().is_some_and(|v| v.one_way),
            marked: policy.is_some(),
        });
    }
    let supports: Vec<_> = surfaces.iter().filter(|s| s.marked).collect();
    if supports.is_empty()
        || supports.len() > 32
        || surfaces.len() > 128
        || moving_obstacles.len() > 128
    {
        return Err("Preparation requires1..32 marked fixed supports, at most128 static and128 moving obstacles".into());
    }
    let mut graph = PlatformerGraph2d {
        supports: supports
            .iter()
            .map(|s| s.entity.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        nodes: BTreeMap::new(),
        links: BTreeMap::new(),
    };
    let mut points = BTreeMap::new();
    let mut stations = Vec::new();
    for s in &supports {
        let width = s.top.scale_x;
        if width < 2. * radius + 0.08 {
            return Err(format!(
                "Support {} is too narrow for the selected capsule",
                s.entity
            ));
        }
        let margin = radius + 0.03;
        let xs = [
            s.top.center[0] - s.top.half_width + margin,
            s.top.center[0],
            s.top.center[0] + s.top.half_width - margin,
        ];
        let mut keys = Vec::new();
        for (role, x) in xs.iter().enumerate() {
            let key = if let Some(edge) = s.tile_edge {
                stable((
                    "platformer-polygon-station-v1",
                    &s.entity,
                    s.tile_cell,
                    edge,
                    role,
                ))?
            } else if let Some(cell) = s.tile_cell {
                stable(("platformer-tile-station-v1", &s.entity, cell, role))?
            } else {
                stable(("platformer-station-v1", &s.entity, role))?
            };
            graph.nodes.insert(
                key.clone(),
                PlatformerNode2d {
                    tile_cell: s.tile_cell,
                    tile_edge: s.tile_edge,
                    support: graph
                        .supports
                        .iter()
                        .position(|id| id == &s.entity)
                        .unwrap(),
                    x: (x - s.top.center[0]) / width,
                },
            );
            points.insert(key.clone(), [*x, surfaces::foot_height(&s.top, *x, radius)]);
            keys.push(key);
        }
        stations.push(keys);
    }
    let mut rejected_links = 0;
    let mut sweep_checks = 0;
    let mut insert = |from: &String, to: &String, kind, ticks: u32| -> Result<(), String> {
        let key = stable(("platformer-link-v1", from, to, kind))?;
        graph.links.insert(
            key,
            PlatformerLink2d {
                from: from.clone(),
                to: to.clone(),
                kind,
                carrier: None,
                enabled: true,
                cost: ticks.max(1),
                timeout_ticks: (ticks + 120).min(3600),
                radius,
                height,
            },
        );
        if graph.links.len() > MAX_PLATFORMER_LINKS2D {
            return Err("Prepared graph exceeds256 links; reduce the support set".into());
        }
        Ok(())
    };
    for (index, keys) in stations.iter().enumerate() {
        for pair in keys.windows(2) {
            // Conservative complete horizontal envelope catches ceilings/walls.
            let a = points[&pair[0]];
            let b = points[&pair[1]];
            let mut blocked = false;
            for obstacle in &surfaces {
                sweep_checks += 1;
                if swept(obstacle, a, b, radius, height)? {
                    blocked = true;
                    break;
                }
            }
            if blocked {
                rejected_links += 2;
                continue;
            }
            let ticks =
                ((b[0] - a[0]).abs() / request.speed * engine_core::TICK_HZ as f32).ceil() as u32;
            insert(&pair[0], &pair[1], PlatformerLinkKind2d::Walk, ticks)?;
            insert(&pair[1], &pair[0], PlatformerLinkKind2d::Walk, ticks)?;
        }
        for (other, dest) in stations.iter().enumerate() {
            if index == other {
                continue;
            }
            let right = points[&dest[1]][0] >= points[&keys[1]][0];
            // Vertically aligned one-way runs can drop through their center;
            // opposite-edge flight selection would invent unnecessary lateral travel.
            let aligned_drop = supports[index].one_way
                && points[&dest[1]][1] < points[&keys[1]][1]
                && (points[&dest[1]][0] - points[&keys[1]][0]).abs() <= 0.025;
            let from = &keys[if aligned_drop {
                1
            } else if right {
                2
            } else {
                0
            }];
            let to = &dest[if aligned_drop {
                1
            } else if right {
                0
            } else {
                2
            }];
            let kind = if supports[index].one_way && points[to][1] < points[from][1] {
                PlatformerLinkKind2d::Drop
            } else {
                PlatformerLinkKind2d::Jump
            };
            if let Some(ticks) = flight(
                &FlightContext {
                    surfaces: &surfaces,
                    request,
                    config: &config,
                    envelope: [radius, height],
                },
                supports[index],
                supports[other],
                points[from],
                points[to],
                kind,
                &mut sweep_checks,
            )? {
                insert(from, to, kind, ticks)?;
            } else {
                rejected_links += 1;
            }
        }
    }
    graph::validate(&graph)?;
    Ok(PlatformerPreparation2d {
        graph,
        radius,
        height,
        rejected_links,
        moving_obstacles,
        sweep_checks,
    })
}
