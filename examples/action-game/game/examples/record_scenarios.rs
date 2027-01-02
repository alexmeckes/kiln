//! Record input-only tapes; expected gameplay outcomes are asserted independently.
#[path = "../test_support/rules.rs"]
mod rules;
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
    let value = json!({"path":"scenes/main.scene.json","seed":17,"ticks":game.tape.len(),"checkpoint_at":game.tape.len()/2,"actions":game.tape,"invariants":rules::invariants(""),"assertions":assertions});
    std::fs::write(path, serde_json::to_string_pretty(&value).unwrap() + "\n").unwrap();
    println!(
        "{name}: {} ticks, {:?}",
        game.engine.tick(),
        game.state().phase
    );
}
/// Distance from the player to the nearest live sentinel.
fn nearest_drone(game: &Harness) -> ([f32; 2], f32) {
    let world = game.engine.world();
    let player = world.world_matrix(game::PLAYER).unwrap().w_axis;
    world
        .query::<game::Drone>()
        .iter()
        .map(|id| {
            let offset = world.world_matrix(id).unwrap().w_axis - player;
            ([offset.x, offset.z], offset.truncate().length())
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .expect("a live sentinel")
}
/// The other tapes pulse out of range on the way, which hides a one-pulse kill.
/// This one attacks only when it will hit.
fn duel() -> Harness {
    let mut game = Harness::new();
    game.idle(5);
    for _ in 0..600 {
        if game.state().kills == 1 {
            return game;
        }
        let ([x, z], distance) = nearest_drone(&game);
        if distance < 2.8 {
            let ready = game.state().pulse_cooldown == 0 && !game.state().attack_held;
            game.step(&[("attack", f32::from(ready))]);
        } else {
            let length = x.hypot(z);
            game.step(&[("move_x", x / length), ("move_z", z / length)]);
        }
    }
    panic!("The duel never disabled a sentinel: {:?}", game.state());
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
    record(
        "duel",
        duel(),
        vec![eq("kills", json!(1)), eq("attacks", json!(2))],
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
