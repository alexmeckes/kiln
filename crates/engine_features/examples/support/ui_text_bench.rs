//! Existing four-node measured UI fixture; allocations and wall time are separate.
use super::{allocation_counter, fixture};
use engine_core::InputState;
use engine_features::{UiLayoutRequest, resolve_world_ui_layout};
use serde_json::{Value, json};
use std::{hint::black_box, time::Instant};

fn measure(mut work: impl FnMut() -> Result<(), String>) -> Result<Value, String> {
    for _ in 0..5 {
        work()?;
    }
    let mut samples = Vec::new();
    for _ in 0..50 {
        let start = Instant::now();
        work()?;
        samples.push(start.elapsed().as_secs_f64() * 1000.);
    }
    // Allocation instrumentation never runs during timing samples.
    let (result, calls, bytes) = allocation_counter::measure(&mut work);
    result?;
    samples.sort_by(f64::total_cmp);
    Ok(
        json!({"samples_ms":samples,"median_ms":samples[25],"p95_ms":samples[47],
        "allocation_calls":calls,"requested_bytes":bytes}),
    )
}

pub fn run() -> Result<Value, String> {
    let mut engine = fixture()?;
    let before = engine.checkpoint()?;
    let validation = measure(|| engine.world().validate())?;
    let request = UiLayoutRequest {
        viewport: [375.5, 667.25],
        device: None,
        scroll: Default::default(),
    };
    let layout = measure(|| {
        black_box(resolve_world_ui_layout(engine.world(), &request)?);
        Ok(())
    })?;
    if engine.checkpoint()? != before {
        return Err("Validation/layout changed state".into());
    }
    let ticks = measure(|| engine.step(InputState::default()))?;
    Ok(
        json!({"scope":"Four-node measured UI fixture; native dev CPU elapsed and separate requested allocation counts; no GPU/FPS claim",
        "validation":validation,"layout":layout,"tick":ticks,
        "initial_checkpoint":before,"final_checkpoint":engine.checkpoint()?,
        "final_layout":resolve_world_ui_layout(engine.world(), &request)?}),
    )
}
