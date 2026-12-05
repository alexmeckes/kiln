#[path = "support/demo.rs"]
mod demo;
use engine_core::numeric::BigNum;
use engine_core::random::RandomStream;
use engine_core::{EngineWorld, InputState, SystemDescriptor, TickContext};
use serde::{Deserialize, Serialize};
#[derive(Clone, Serialize, Deserialize)]
struct RandomHud {
    stream: RandomStream,
    value: f32,
}
fn draw_random(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let hud = world.resource_mut::<RandomHud>().unwrap();
    hud.value = hud.stream.unit_f32();
    Ok(())
}
/// Big-number hoard shown through the five `{value:...}` big tokens.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BigHoard {
    value: BigNum,
}
// BigNum has no Default yet (EI-042), so the state struct spells it out.
impl Default for BigHoard {
    fn default() -> Self {
        Self {
            value: BigNum::parse_lenient("1e300").unwrap(),
        }
    }
}
const BIG_ENTITY: &str = "70000000-0000-4000-8000-000000000002";
/// Every tick: exact multiply, a rounded `f64` factor, then a transcendental power,
/// so `libm` results reach the checkpointed UI text.
fn grow_hoard(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let hoard = world.resource_mut::<BigHoard>().unwrap();
    hoard.value = hoard
        .value
        .checked_mul(BigNum::from_u64(7))
        .and_then(|value| value.mul_f64(1.0625))
        .and_then(|value| value.pow_f64(1.03))
        .map_err(|error| error.to_string())?;
    Ok(())
}
fn pointer_conformance() -> Result<serde_json::Value, String> {
    use engine_features::{InputBinding, InputMap, InputSample, PointerAxis3d, PointerRay};
    let mut results = Vec::new();
    // Include an oblique plane: exact replay must cover the projection arithmetic,
    // not just axis-aligned examples with integer coordinates.
    for (normal, offset) in [([0., 1., 0.], 0.), ([0.6, 0.8, 0.], 1.25)] {
        let map = InputMap {
            pointer_lock: false,
            bindings: [PointerAxis3d::X, PointerAxis3d::Z]
                .into_iter()
                .zip(["aim_x", "aim_z"])
                .map(|(axis, action)| InputBinding::PointerPlaneAxis {
                    axis,
                    normal,
                    offset,
                    action: action.into(),
                    min: -16.,
                    max: 16.,
                })
                .collect(),
        };
        for (origin, direction) in [
            ([2.37, 9.21, -3.47], [0., -1., 0.]),
            ([-0., 2., 1.], [0.6, -0.8, 0.]),
            ([0., 1., 0.], [1., 0., 0.]),
            ([0., 1., 0.], [0., 1., 0.]),
        ] {
            let sample = InputSample {
                pointer_ray: Some(PointerRay { origin, direction }),
                ..Default::default()
            };
            let recorded: InputSample =
                serde_json::from_str(&serde_json::to_string(&sample).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            let mapped = engine_features::map_input(&map, &sample)?;
            if mapped != engine_features::map_input(&map, &recorded)? {
                return Err("Recorded pointer mapping differs".into());
            }
            results.push(serde_json::json!({"map":map,"sample":recorded,"mapped":mapped}));
        }
    }
    Ok(serde_json::json!(results))
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_feature_demo() -> String {
    let execute = |focused: bool| -> Result<serde_json::Value, String> {
        let mut builder = if focused {
            demo::builder_with_animation(true)?
        } else {
            demo::builder()?
        };
        builder.register_resource(
            "fixture.random@1",
            RandomHud {
                stream: RandomStream::seeded(17),
                value: 0.,
            },
            |hud| {
                if (0. ..1.).contains(&hud.value) {
                    Ok(())
                } else {
                    Err("Invalid random fraction".into())
                }
            },
        )?;
        builder.add_system(
            SystemDescriptor::new("fixture.random").before("features.ui"),
            draw_random,
        )?;
        builder.enable_big_numbers();
        builder.register_resource("fixture.bignum@1", BigHoard::default(), |_| Ok(()))?;
        builder.add_system(
            SystemDescriptor::new("fixture.bignum").before("features.ui"),
            grow_hoard,
        )?;
        let mut scene = demo::scene(&builder, true)?;
        let ui = scene
            .entities
            .get_mut(demo::ENTITY)
            .unwrap()
            .components
            .get_mut(engine_features::UI)
            .unwrap();
        ui["binding"] = serde_json::json!({"resource":"fixture.random@1","pointer":"/value","format":"Roll {value:.3}"});
        ui["anchor"] = serde_json::json!("top_center");
        scene.entities.insert(
            BIG_ENTITY.into(),
            serde_json::from_value(serde_json::json!({"label":"Big hoard","parent":null,"components":{
                engine_features::UI:{"kind":"text","text":"Hoard","rect":[0,40,320,32],"binding":{"resource":"fixture.bignum@1","pointer":"/value","format":"{value:big} {value:big.1} {value:sci.4} {value:eng.2} {value:letters.6}"}}
            }}))
            .map_err(|e| e.to_string())?,
        );
        let mut run = builder.build(scene, 17)?;
        run.advance(3, InputState::default())?;
        run.step(demo::input("pause"))?;
        let paused = run.checkpoint()?;
        run.step(demo::input("seek"))?;
        let sought = run.snapshot()?;
        run.restore(paused)?;
        run.step(demo::input("seek"))?;
        if run.snapshot()? != sought {
            return Err("Seeking from a restored paused clip differs".into());
        }
        run.step(demo::input("play"))?;
        run.step(demo::input("score"))?;
        let checkpoint = run.checkpoint()?;
        run.advance(17, InputState::default())?;
        let expected = run.snapshot()?;
        run.restore(checkpoint)?;
        run.advance(17, InputState::default())?;
        if run.snapshot()? != expected {
            return Err("Feature checkpoint continuation differs".into());
        }
        Ok(
            serde_json::json!({"catalog":run.catalog(),"snapshot":expected,"checkpoint":run.checkpoint()?,"checkpoint_roundtrip":true,"pointer_conformance":pointer_conformance()?}),
        )
    };
    let compare = || -> Result<serde_json::Value, String> {
        let mut full = execute(false)?;
        let focused = execute(true)?;
        for field in ["scene", "events"] {
            let original = full["snapshot"]
                .get(field)
                .ok_or_else(|| format!("Missing snapshot {field}"))?;
            if focused["snapshot"].get(field) != Some(original) {
                return Err(format!("Focused feature playback differs in {field}"));
            }
        }
        full["focused"] = focused;
        Ok(full)
    };
    match compare() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_feature_demo());
}
