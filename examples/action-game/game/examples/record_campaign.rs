//! Record one genuine input-driven two-mission campaign, preserving legacy tapes.
#[path = "../test_support/rules.rs"]
mod rules;
#[path = "../test_support/campaign.rs"]
mod support;
use serde_json::json;
use support::CampaignHarness;

fn main() {
    let mut game = CampaignHarness::new();
    game.complete_campaign();
    let report = json!({
        "mode":"session","path":"scenes/hub.scene.json","seed":17,"ticks":game.tape.len(),"checkpoint_at":game.tape.len()/2,"actions":game.tape,
        "invariants":rules::invariants("/active"),
        "assertions":[
            {"path":"/transition_sequence","op":"eq","value":4},
            {"path":"/active/resources/signal.progression@1/clears/district","op":"eq","value":1},
            {"path":"/active/resources/signal.progression@1/clears/relay_yard","op":"eq","value":1},
            {"path":"/active/resources/signal.state@1/relays","op":"eq","value":0},
            {"path":"/active/resources/signal.state@1/kills","op":"eq","value":0},
            {"path":"/active_scene","op":"eq","value":game.session.snapshot().unwrap().world_id}
        ]
    });
    let path = support::project().join("tests/campaign.scenario.json");
    std::fs::write(&path, serde_json::to_string_pretty(&report).unwrap() + "\n").unwrap();
    println!(
        "Recorded {} input ticks across four transitions to {}",
        game.tape.len(),
        path.display()
    );
}
