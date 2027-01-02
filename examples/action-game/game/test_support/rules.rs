//! Rules every recorded tape must obey after each input, not only at its end.
//! `root` is empty for a scene and `/active` for a campaign session.
use serde_json::{Value, json};

pub fn invariants(root: &str) -> Vec<Value> {
    let state = |field: &str| format!("{root}/resources/signal.state@1/{field}");
    let clears = |mission: &str| format!("{root}/resources/signal.progression@1/clears/{mission}");
    let mut rules = vec![
        json!({"name":"no_fault","check":{"path":format!("{root}/fault"),"op":"eq","value":null}}),
        // The state validator ties defeat to zero health. These cover the converse.
        json!({"name":"playing_means_alive",
            "when":{"path":state("phase"),"op":"eq","value":"playing"},
            "check":{"path":state("health"),"op":"gt","value":0}}),
        json!({"name":"extraction_requires_survival",
            "when":{"path":state("phase"),"op":"eq","value":"complete"},
            "check":{"path":state("health"),"op":"gt","value":0}}),
        json!({"name":"pulse_always_has_cooldown",
            "when":{"path":state("pulse_ticks"),"op":"gt","value":0},
            "check":{"path":state("pulse_cooldown"),"op":"gt","value":0}}),
        json!({"name":"first_kill_takes_two_pulses",
            "when":{"path":state("kills"),"op":"gt","value":0},
            "check":{"path":state("attacks"),"op":"gte","value":2}}),
        json!({"name":"respawn_only_while_playing",
            "when":{"path":state("respawn_pending"),"op":"eq","value":true},
            "check":{"path":state("phase"),"op":"eq","value":"playing"}}),
    ];
    if !root.is_empty() {
        rules.push(json!({"name":"yard_requires_district",
            "when":{"path":clears("relay_yard"),"op":"exists"},
            "check":{"path":clears("district"),"op":"exists"}}));
    }
    rules
}
