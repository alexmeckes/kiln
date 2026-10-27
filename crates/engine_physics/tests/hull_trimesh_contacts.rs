//! EI-060 regression: coin-like hulls (faces with more than four vertices) on triangle meshes.
//!
//! Parry's `ConvexPolyhedron::local_support_feature` once gave face-face contact clipping only the
//! first four vertices of a face. A coin's eight-vertex base then produced contacts under one half
//! of the coin. On a `FIX_INTERNAL_EDGES_TWO_SIDED` mesh (the engine's trimesh flags) the
//! unsupported half tipped into the floor, and the mirrored two-sided normal pushed the coin
//! through it.
use engine_core::{Engine, EngineBuilder, InputState, Transform};
use engine_physics::*;
use rapier3d::math::Vector;
use rapier3d::parry::shape::{ConvexPolyhedron, PolygonalFeature, PolygonalFeatureMap};
use serde_json::{Map, Value, json};
use std::f32::consts::{FRAC_PI_4, PI, TAU};

const GROUND_Y: f32 = -0.03;
const REST_Y: f32 = -0.01;
const SINK_Y: f32 = GROUND_Y - 0.1;
const RIM_R: f32 = 2.754;
const RIM_SEGMENTS: usize = 72;
const FLOOR_RINGS: [f32; 6] = [4., 6., 9., 14., 22., 40.];

struct Lcg(u32);

impl Lcg {
    fn unit(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) as f32 / 16_777_216.0
    }
}

/// SPK-4's collision floor: an optional mound, then six flat rings out to r = 40, all wound +Y.
#[derive(Default)]
struct Mesh {
    vertices: Vec<[f32; 3]>,
    triangles: Vec<[u32; 3]>,
}

impl Mesh {
    fn vertex(&mut self, x: f32, y: f32, z: f32) -> u32 {
        self.vertices.push([x, y, z]);
        (self.vertices.len() - 1) as u32
    }

    fn ring(&mut self, radius: f32, mut height: impl FnMut() -> f32) -> Vec<u32> {
        (0..RIM_SEGMENTS)
            .map(|k| {
                let angle = k as f32 * TAU / RIM_SEGMENTS as f32;
                let y = height();
                self.vertex(radius * angle.cos(), y, radius * angle.sin())
            })
            .collect()
    }

    fn floor_rings(&mut self, mut inner: Vec<u32>) {
        for radius in FLOOR_RINGS {
            let outer = self.ring(radius, || GROUND_Y);
            for k in 0..RIM_SEGMENTS {
                let j = (k + 1) % RIM_SEGMENTS;
                self.triangles.push([inner[k], inner[j], outer[j]]);
                self.triangles.push([inner[k], outer[j], outer[k]]);
            }
            inner = outer;
        }
    }

    /// 505 vertices and 936 triangles: a fan out to the rim, then the rings.
    fn flat_floor() -> Self {
        let mut mesh = Self::default();
        let centre = mesh.vertex(0., GROUND_Y, 0.);
        let rim = mesh.ring(RIM_R, || GROUND_Y);
        for k in 0..RIM_SEGMENTS {
            mesh.triangles
                .push([centre, rim[(k + 1) % RIM_SEGMENTS], rim[k]]);
        }
        mesh.floor_rings(rim);
        mesh
    }

    /// One trimesh holding a noisy 25-ring mound (1.5 m high, flush with the floor at the rim)
    /// and the floor rings, like SPK-4's single static body.
    fn mound_and_floor(rng: &mut Lcg) -> Self {
        let mut mesh = Self::default();
        let centre = mesh.vertex(0., GROUND_Y + 1.5, 0.);
        let mut inner: Vec<u32> = Vec::new();
        for step in 1..=25 {
            let radius = RIM_R * step as f32 / 25.;
            let ring = mesh.ring(radius, || {
                if step == 25 {
                    GROUND_Y
                } else {
                    GROUND_Y + mound_height(radius) + (rng.unit() - 0.5) * 0.06
                }
            });
            for k in 0..RIM_SEGMENTS {
                let j = (k + 1) % RIM_SEGMENTS;
                if inner.is_empty() {
                    mesh.triangles.push([centre, ring[j], ring[k]]);
                } else {
                    mesh.triangles.push([inner[k], inner[j], ring[j]]);
                    mesh.triangles.push([inner[k], ring[j], ring[k]]);
                }
            }
            inner = ring;
        }
        mesh.floor_rings(inner);
        mesh
    }
}

fn mound_height(radius: f32) -> f32 {
    1.5 * (1. - (radius / RIM_R).powi(2))
}

fn id(i: usize) -> String {
    format!("e2200000-0000-4000-8000-{i:012}")
}

fn floor_entity(mesh: &Mesh, grouped: bool) -> Value {
    let mut components = json!({
        "engine.transform3d@1": {"translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
        RIGID_BODY: {"kind": "fixed", "mass": 1.0, "restitution": 0.1, "friction": 0.8, "velocity": [0, 0, 0], "gravity_scale": 1.0},
        COLLIDER: {"shape": "trimesh", "sensor": false},
        TRIMESH_COLLIDER: {"vertices": mesh.vertices, "triangles": mesh.triangles},
    });
    if grouped {
        components[COLLISION_GROUPS] = json!({"memberships": 2, "filter": 1});
    }
    json!({"label": "Floor", "parent": null, "components": components})
}

/// A 16-point coin hull scaled to radius 0.15 m and height 0.04 m, like SPK-4's `COIN_HULL`.
fn coin_entity(
    i: usize,
    translation: [f32; 3],
    rotation: [f32; 4],
    velocity: [f32; 3],
    grouped: bool,
) -> Value {
    let hull: Vec<[f32; 3]> = [0.5f32, -0.5]
        .iter()
        .flat_map(|&y| {
            (0..8).map(move |k| {
                let angle = k as f32 * FRAC_PI_4;
                [0.5 * angle.cos(), y, 0.5 * angle.sin()]
            })
        })
        .collect();
    let mut components = json!({
        "engine.transform3d@1": {"translation": translation, "rotation": rotation, "scale": [0.3, 0.04, 0.3]},
        RIGID_BODY: {"kind": "dynamic", "mass": 0.05, "restitution": 0.15, "friction": 0.6, "velocity": velocity, "gravity_scale": 1.0},
        COLLIDER: {"shape": "convex_hull", "sensor": false},
        CONVEX_COLLIDER: {"vertices": hull},
    });
    if grouped {
        components[COLLISION_GROUPS] = json!({"memberships": 1, "filter": 2});
    }
    json!({"label": format!("Coin {i}"), "parent": null, "components": components})
}

fn engine_with(entities: Map<String, Value>) -> Engine {
    let scene: engine_model::Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "e2200000-0000-4000-8000-ffffffffffff",
        "label": "Coins on a triangle mesh",
        "entities": entities,
    }))
    .unwrap();
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    builder.build(scene, 1).unwrap()
}

fn translation(engine: &Engine, i: usize) -> [f32; 3] {
    engine.world().get::<Transform>(&id(i)).unwrap().translation
}

fn prism(sides: usize, radius: f32, height: f32) -> ConvexPolyhedron {
    let points: Vec<Vector> = [0.5 * height, -0.5 * height]
        .iter()
        .flat_map(|&y| {
            (0..sides).map(move |k| {
                let angle = k as f32 * TAU / sides as f32;
                Vector::new(radius * angle.cos(), y, radius * angle.sin())
            })
        })
        .collect();
    ConvexPolyhedron::from_convex_hull(&points).unwrap()
}

/// The vertices of the face that `local_support_feature` selects for `dir`, in face order.
fn face_boundary(poly: &ConvexPolyhedron, dir: Vector) -> Vec<Vector> {
    let face = poly
        .faces()
        .iter()
        .max_by(|a, b| a.normal.dot(dir).total_cmp(&b.normal.dot(dir)))
        .unwrap();
    let first = face.first_vertex_or_edge as usize;
    poly.vertices_adj_to_face()[first..first + face.num_vertices_or_edges as usize]
        .iter()
        .map(|&v| poly.points()[v as usize])
        .collect()
}

fn support_feature(poly: &ConvexPolyhedron, dir: Vector) -> PolygonalFeature {
    let mut feature = PolygonalFeature::default();
    poly.local_support_feature(dir, &mut feature);
    feature
}

/// The feature's XZ polygon contains the origin (a prism's face centre) strictly: the cross
/// products of every edge with the vector to the origin share one sign and none is zero.
fn strictly_contains_origin(quad: &[[f32; 2]]) -> bool {
    let crosses: Vec<f32> = (0..quad.len())
        .map(|i| {
            let (a, b) = (quad[i], quad[(i + 1) % quad.len()]);
            (b[0] - a[0]) * -a[1] - (b[1] - a[1]) * -a[0]
        })
        .collect();
    crosses.iter().all(|c| *c > 0.) || crosses.iter().all(|c| *c < 0.)
}

fn polygon_area(polygon: &[[f32; 2]]) -> f32 {
    let doubled: f32 = (0..polygon.len())
        .map(|i| {
            let (a, b) = (polygon[i], polygon[(i + 1) % polygon.len()]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum();
    doubled.abs() * 0.5
}

#[test]
fn wide_hull_faces_contribute_spread_contact_vertices() {
    let (radius, height) = (0.15f32, 0.04f32);
    for sides in [8usize, 16, 5] {
        let poly = prism(sides, radius, height);
        let boundary = face_boundary(&poly, -Vector::Y);
        assert_eq!(boundary.len(), sides, "{sides}-gon base is one merged face");
        let feature = support_feature(&poly, -Vector::Y);
        assert_eq!(feature.num_vertices, 4, "{sides}-gon feature size");
        for v in &feature.vertices {
            assert!(
                (v.y + 0.5 * height).abs() < 1e-6,
                "{sides}-gon vertex {v} is on the base"
            );
        }
        let quad: Vec<[f32; 2]> = feature.vertices.iter().map(|v| [v.x, v.z]).collect();
        assert!(
            strictly_contains_origin(&quad),
            "{sides}-gon feature quad {quad:?} must contain the face centre"
        );
        let full: Vec<[f32; 2]> = boundary.iter().map(|v| [v.x, v.z]).collect();
        let covered = polygon_area(&quad) / polygon_area(&full);
        assert!(
            covered >= 0.6,
            "{sides}-gon feature quad covers {covered:.2} of the face"
        );
        // The selection contract: face-local positions floor(k * n / 4), in face order.
        for (k, vertex) in feature.vertices.iter().enumerate() {
            assert_eq!(*vertex, boundary[k * sides / 4], "{sides}-gon slot {k}");
        }
    }

    // Faces with four or fewer vertices are the unchanged path: the boundary, in face order.
    let corners: Vec<Vector> = (0..8)
        .map(|k| {
            let side = |bit: usize| if k & bit == 0 { -0.5 } else { 0.5 };
            Vector::new(side(1), side(2), side(4))
        })
        .collect();
    let cube = ConvexPolyhedron::from_convex_hull(&corners).unwrap();
    for dir in [
        Vector::X,
        -Vector::X,
        Vector::Y,
        -Vector::Y,
        Vector::Z,
        -Vector::Z,
    ] {
        let boundary = face_boundary(&cube, dir);
        assert_eq!(boundary.len(), 4, "cube face toward {dir}");
        let feature = support_feature(&cube, dir);
        assert_eq!(feature.num_vertices, 4);
        assert_eq!(
            &feature.vertices[..],
            &boundary[..],
            "cube face toward {dir}"
        );
        for (k, vertex) in feature.vertices.iter().enumerate() {
            let edge = (feature.vertices[(k + 1) % 4] - *vertex).length();
            assert!(
                (edge - 1.).abs() < 1e-6,
                "cube face toward {dir} follows its boundary"
            );
        }
    }
}

#[test]
fn thin_hull_coins_rest_on_a_two_sided_trimesh_floor() {
    const COINS: usize = 128;
    let mut rng = Lcg(7);
    let mut entities = Map::new();
    entities.insert(id(0), floor_entity(&Mesh::flat_floor(), true));
    for i in 1..=COINS {
        let angle = rng.unit() * TAU;
        let radius = 4. + 26. * rng.unit();
        let yaw = rng.unit() * PI;
        entities.insert(
            id(i),
            coin_entity(
                i,
                [radius * angle.cos(), 0., radius * angle.sin()],
                [0., (yaw * 0.5).sin(), 0., (yaw * 0.5).cos()],
                [0.; 3],
                true,
            ),
        );
    }
    let mut engine = engine_with(entities);
    engine.advance(120, InputState::default()).unwrap();
    let heights: Vec<f32> = (1..=COINS).map(|i| translation(&engine, i)[1]).collect();
    let sunk = heights.iter().filter(|y| **y < SINK_Y).count();
    let resting = heights
        .iter()
        .filter(|y| (**y - REST_Y).abs() < 0.002)
        .count();
    println!("thin hull coins at rest: coins={COINS} sunk={sunk} resting_within_2mm={resting}");
    assert_eq!(sunk, 0, "coins fell through the two-sided floor");
    assert_eq!(resting, COINS, "every coin rests on the floor");
}

#[test]
fn coins_tumbling_off_a_mound_stay_above_the_floor() {
    const COINS: usize = 64;
    let mut rng = Lcg(7);
    let mesh = Mesh::mound_and_floor(&mut rng);
    let mut entities = Map::new();
    entities.insert(id(0), floor_entity(&mesh, false));
    for i in 1..=COINS {
        let angle = rng.unit() * TAU;
        let radius = 0.3 + 0.9 * rng.unit();
        let speed = 1. + 2. * rng.unit();
        let tilt = 0.8 * rng.unit();
        let axis = rng.unit() * TAU;
        let (s, c) = ((tilt * 0.5).sin(), (tilt * 0.5).cos());
        let y = GROUND_Y + mound_height(radius) + 0.25 + (i % 4) as f32 * 0.1;
        entities.insert(
            id(i),
            coin_entity(
                i,
                [radius * angle.cos(), y, radius * angle.sin()],
                [s * axis.cos(), 0., s * axis.sin(), c],
                [speed * angle.cos(), 0., speed * angle.sin()],
                false,
            ),
        );
    }
    let mut engine = engine_with(entities);
    let mut fell = [false; COINS + 1];
    for _ in 0..300 {
        engine.step(InputState::default()).unwrap();
        for (i, flag) in fell.iter_mut().enumerate().skip(1) {
            *flag |= translation(&engine, i)[1] < SINK_Y;
        }
    }
    let fell = fell.iter().filter(|f| **f).count();
    let on_floor = (1..=COINS)
        .filter(|i| {
            let [x, _, z] = translation(&engine, *i);
            x.hypot(z) > RIM_R + 0.2
        })
        .count();
    println!("coins tumbling off a mound: coins={COINS} fell={fell} reached_floor={on_floor}");
    assert_eq!(fell, 0, "coins fell through the mesh");
    assert!(
        on_floor >= 10,
        "only {on_floor} coins rolled onto the floor"
    );
}
