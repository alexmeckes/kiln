//! Record reviewed input-only acceptance tapes for the checked-in campaign.
#[path = "../test_support/mod.rs"]
mod support;
use serde_json::{Value, json};
use std::{fs, path::PathBuf};
use support::Harness;

fn record(name: &str, game: Harness, assertions: Vec<Value>) {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("../tests/{name}.scenario.json"));
    let value = json!({
        "path": "scenes/main.scene.json", "ticks": game.tape.len(), "seed": 17,
        "actions": game.tape, "assertions": assertions
    });
    fs::write(path, serde_json::to_string_pretty(&value).unwrap() + "\n").unwrap();
    println!(
        "{name}: tick {}, phase {:?}, moves {}, attacks {}, kills {}",
        game.engine.tick(),
        game.state().phase,
        game.state().moves,
        game.state().attacks,
        game.state().kills
    );
}
fn eq(field: &str, value: Value) -> Value {
    json!({"path": format!("/resources/tactics.state@1/{field}"), "op": "eq", "value": value})
}
fn main() {
    let mut movement = Harness::new();
    movement.click([1, 3]);
    movement.click([2, 1]);
    movement.click([9, 7]);
    record(
        "movement",
        movement,
        vec![eq("moves", json!(1)), eq("phase", json!("player"))],
    );
    let mut combat = Harness::new();
    combat.click([2, 6]);
    combat.click([8, 2]);
    combat.click([4, 6]);
    combat.click([7, 6]);
    combat.click([7, 6]);
    record(
        "combat",
        combat,
        vec![
            eq("moves", json!(1)),
            eq("attacks", json!(1)),
            json!({
                "path": format!("/scene/entities/{}/components/tactics.unit@1/hp", game::id(202)), "op": "eq", "value": 1
            }),
        ],
    );
    let mut restart = Harness::new();
    restart.click([1, 3]);
    restart.button("end_turn");
    restart.idle(40);
    restart.button("restart");
    record(
        "restart",
        restart,
        vec![
            eq("turn", json!(1)),
            eq("phase", json!("player")),
            json!({
                "path": format!("/scene/entities/{}/components/engine.grid_occupant@1/cell", game::id(100)), "op": "eq", "value": [1,6]
            }),
        ],
    );
    let mut campaign = Harness::new();
    campaign.campaign();
    record(
        "campaign",
        campaign,
        vec![
            eq("phase", json!("complete")),
            eq("missions_completed", json!(3)),
            eq("level", json!(2)),
            eq("kills", json!(12)),
        ],
    );
    let mut defeat = Harness::new();
    defeat.lose();
    record(
        "defeat",
        defeat,
        vec![eq("phase", json!("defeat")), eq("selected", Value::Null)],
    );
}
