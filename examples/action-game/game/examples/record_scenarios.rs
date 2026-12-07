//! Record input-only tapes; expected gameplay outcomes are asserted independently.
#[path = "../test_support/mod.rs"]
mod support;
use serde_json::{Value, json};
use support::Harness;

fn eq(field: &str, value: Value) -> Value {
    json!({"path":format!("/resources/signal.state@1/{field}"),"op":"eq","value":value})
}
fn record(name: &str, game: Harness, assertions: Vec<Value>) {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../tests/{name}.scenario.json"));
    let value = json!({"path":"scenes/main.scene.json","seed":17,"ticks":game.tape.len(),"checkpoint_at":game.tape.len()/2,"actions":game.tape,"assertions":assertions});
    std::fs::write(path, serde_json::to_string_pretty(&value).unwrap() + "\n").unwrap();
    println!(
        "{name}: {} ticks, {:?}",
        game.engine.tick(),
        game.state().phase
    );
}
fn main() {
    let mut traversal = Harness::new();
    traversal.idle(5);
    traversal.step(&[("jump", 1.), ("move_z", -1.)]);
    for _ in 0..65 {
        traversal.step(&[("move_z", -1.)]);
    }
    record(
        "traversal",
        traversal,
        vec![eq("jumps", json!(1)), eq("phase", json!("playing"))],
    );
    let mut combat = Harness::new();
    combat.idle(5);
    combat.move_to([-9.5, 11.]);
    combat.move_to([-9.5, -1.]);
    combat.move_to([-7., -1.]);
    record(
        "combat",
        combat,
        vec![json!({"path":"/resources/signal.state@1/kills","op":"gte","value":1})],
    );
    let mut mission = Harness::new();
    mission.mission();
    record(
        "mission",
        mission,
        vec![
            eq("phase", json!("complete")),
            eq("relays", json!(3)),
            json!({"path":"/resources/signal.state@1/jumps","op":"gte","value":1}),
        ],
    );
    let mut defeat = Harness::new();
    defeat.lose();
    record(
        "defeat",
        defeat,
        vec![eq("phase", json!("defeat")), eq("health", json!(0))],
    );
    let mut restart = Harness::new();
    restart.lose();
    restart.button("restart");
    record(
        "restart",
        restart,
        vec![
            eq("phase", json!("playing")),
            eq("health", json!(100)),
            eq("relays", json!(0)),
        ],
    );
}
