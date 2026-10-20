//! Bounded 100/128-agent navigation fixture with complete saved continuation.
use engine_core::{EngineBuilder, InputState, Transform};
use engine_features::{FeaturesPlugin, NavigationClearance, NavigationMesh, NavigationRegion};
use engine_model::{EntityDef, Scene};
use engine_physics::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
const FLOOR: &str = "98000000-0000-4000-9000-000000000001";
const MESH: &str = "98000000-0000-4000-9000-000000000002";
fn id(n: usize) -> String {
    format!("98000000-0000-4000-8000-{n:012}")
}
fn entity(components: BTreeMap<String, Value>) -> EntityDef {
    EntityDef {
        label: "Crowd fixture".into(),
        parent: None,
        components,
    }
}
fn body(position: [f32; 3], scale: [f32; 3], kind: &str, shape: &str) -> BTreeMap<String, Value> {
    BTreeMap::from([
        (
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: position,
                scale,
                ..Default::default()
            }),
        ),
        (
            RIGID_BODY.into(),
            json!(RigidBody {
                kind: kind.into(),
                ..Default::default()
            }),
        ),
        (
            COLLIDER.into(),
            json!(Collider {
                shape: shape.into(),
                sensor: false
            }),
        ),
    ])
}
fn scene(count: usize) -> Scene {
    let mesh = NavigationMesh {
        regions: BTreeMap::from([(
            "98000000-0000-4000-9000-000000000003".into(),
            NavigationRegion {
                vertices: vec![
                    [-20., 0., -20.],
                    [-20., 0., 20.],
                    [20., 0., 20.],
                    [20., 0., -20.],
                ],
                clearance: NavigationClearance {
                    radius: 0.5,
                    height: 2.,
                },
            },
        )]),
        portals: BTreeMap::new(),
        links: BTreeMap::new(),
    };
    let mut entities = BTreeMap::from([
        (
            FLOOR.into(),
            entity(body([0., -0.5, 0.], [80., 1., 80.], "fixed", "box")),
        ),
        (
            MESH.into(),
            entity(BTreeMap::from([(
                "engine.navigation_mesh@1".into(),
                json!(mesh),
            )])),
        ),
    ]);
    for n in 0..count {
        let position = [-9. + (n % 10) as f32 * 2., 1., -9. + (n / 10) as f32 * 2.];
        let mut components = body(position, [0.8, 1.8, 0.8], "kinematic", "capsule");
        components.insert(
            CHARACTER_CONTROLLER.into(),
            json!(CharacterController::default()),
        );
        components.insert(CHARACTER_MOTOR.into(), json!(CharacterMotor::default()));
        components.insert(CHARACTER_MOTION.into(), json!({}));
        components.insert(
            NAV_AGENT.into(),
            json!(NavigationAgent {
                mesh: MESH.into(),
                destination: Some([position[0] + 6., 0., position[2]]),
                avoidance: Some(NavigationAvoidance {
                    neighbor_distance: 3.,
                    horizon_seconds: 0.5,
                    margin: 0.1
                }),
                ..Default::default()
            }),
        );
        entities.insert(id(n), entity(components));
    }
    Scene {
        schema_version: 1,
        id: "98000000-0000-4000-9000-000000000000".into(),
        label: "Bounded navigation crowd".into(),
        entities,
    }
}
fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin)?;
    b.add_plugin(PhysicsPlugin)?;
    b.add_plugin(PhysicsNavigationPlugin)?;
    Ok(b)
}
fn conformance() -> Result<Value, String> {
    let mut cases = Vec::new();
    for count in [100, 128] {
        let mut run = builder()?.build(scene(count), 1)?;
        run.advance(4, InputState::default())?;
        let saved = run.checkpoint()?;
        run.advance(4, InputState::default())?;
        let after = run.checkpoint()?;
        for n in 0..count {
            let state = run
                .world()
                .get::<NavigationAgentState>(&id(n))
                .ok_or("Missing crowd state")?;
            if state.status != NavigationStatus::Following {
                return Err(format!("Agent {n} did not follow: {:?}", state.status));
            }
            if run.world().get::<Transform>(&id(n)).unwrap().translation[0]
                <= -9. + (n % 10) as f32 * 2.
            {
                return Err("Crowd did not move".into());
            }
        }
        run.restore(serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap())?;
        run.advance(4, InputState::default())?;
        if run.checkpoint()? != after {
            return Err("Crowd save continuation differs".into());
        }
        cases.push(json!({"agents":count,"checkpoint":after}));
    }
    let error = builder()?
        .build(scene(129), 1)
        .err()
        .ok_or("Crowd capacity was not enforced")?;
    if !error.contains("128") {
        return Err(format!("Unexpected crowd rejection: {error}"));
    }
    Ok(json!({"cases":cases,"over_capacity_rejected":true}))
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_navigation_crowd() -> String {
    match conformance() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
fn benchmark() -> Result<Value, String> {
    let mut cases = Vec::new();
    for count in [100, 128] {
        let mut run = builder()?.build(scene(count), 1)?;
        run.advance(4, InputState::default())?;
        let mut times = Vec::new();
        for _ in 0..20 {
            let start = std::time::Instant::now();
            run.step(InputState::default())?;
            times.push(start.elapsed().as_secs_f64() * 1000.);
        }
        times.sort_by(f64::total_cmp);
        cases.push(json!({"agents":count,"samples":20,"median_ms":times[10],"p95_ms":times[18],"checkpoint":run.checkpoint()?}));
    }
    Ok(
        json!({"scope":"Complete native CPU ticks with physical movement, avoidance and validation; no GPU or startup", "cases":cases}),
    )
}
fn main() {
    if std::env::args().any(|arg| arg == "--benchmark") {
        println!("{}", benchmark().unwrap());
    } else {
        println!("{}", run_navigation_crowd());
    }
}
