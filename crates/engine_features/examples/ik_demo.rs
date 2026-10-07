#[path = "support/ik_demo.rs"]
mod demo;
use engine_core::InputState;
use engine_features::TwoBoneIkState;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_ik_demo() -> String {
    let run = || -> Result<serde_json::Value, String> {
        let mut workloads = Vec::new();
        for graph in [false, true] {
            let source = demo::scene(graph);
            let mut engine = demo::builder()?.build(source.clone(), 17)?;
            let controls = |tick| {
                let mut values = vec![("target", 0.6 + (tick % 20) as f32 / 100.)];
                if tick == 12 {
                    values.push(("pause", 1.));
                }
                if tick == 14 {
                    values.push(("sample", 1.));
                }
                if tick == 17 {
                    values.push(("resume", 1.));
                }
                if !graph && tick == 22 {
                    values.push(("fade", 1.));
                }
                if !graph && tick == 29 {
                    values.push(("restart", 1.));
                }
                demo::input(&values)
            };
            let mut samples = Vec::new();
            for tick in 0..=40 {
                if [0, 1, 13, 15, 18, 30, 40].contains(&tick) {
                    samples.push(serde_json::json!({"snapshot":engine.snapshot()?,"checkpoint":engine.checkpoint()?}));
                }
                if tick < 40 {
                    engine.step(controls(tick))?;
                }
            }
            let cp = serde_json::from_str(
                &serde_json::to_string(&engine.checkpoint()?).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            let mut restored = demo::builder()?.restore_checkpoint(source, cp)?;
            for tick in 40..80 {
                engine.step(controls(tick))?;
                restored.step(controls(tick))?;
                if engine.checkpoint()? != restored.checkpoint()? {
                    return Err("IK restored continuation mismatch".into());
                }
            }
            if engine
                .world()
                .get::<TwoBoneIkState>(demo::IK)
                .unwrap()
                .error
                > 0.00001
            {
                return Err("Reachable fixture did not reach target".into());
            }
            workloads.push(serde_json::json!({"graph":graph,"samples":samples,"continuation":engine.snapshot()?,"continuation_checkpoint":engine.checkpoint()?}));
        }
        let mut singular = demo::scene(true);
        for id in [demo::TARGET, demo::POLE] {
            singular
                .entities
                .get_mut(id)
                .unwrap()
                .components
                .get_mut("engine.transform3d@1")
                .unwrap()["translation"] = serde_json::json!([2., 1., 0.]);
        }
        let mut run = demo::builder()?.build(singular, 17)?;
        run.advance(5, InputState::default())?;
        Ok(
            serde_json::json!({"catalog":run.catalog(),"workloads":workloads,"singular":run.snapshot()?,"singular_checkpoint":run.checkpoint()?}),
        )
    };
    match run() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_ik_demo());
}
