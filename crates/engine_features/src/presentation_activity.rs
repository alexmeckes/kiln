//! `engine.presentation_activity@1`: a game's opt-in hint to the host frame pacer
//! (PX-16). Simulation state read by the host, never written by it (class A in the
//! pixel presentation register). `FeaturesPlugin` does not register it, so catalogs,
//! checkpoints and hashes of games that do not opt in stay unchanged.
use engine_core::{EngineBuilder, EngineWorld};
use serde::{Deserialize, Serialize};

pub const PRESENTATION_ACTIVITY: &str = "engine.presentation_activity@1";

/// `auto` leaves pacing to touches and UI motion; `active` holds the Active rate;
/// `idle` drops the UI-motion cause (a touch still makes the pacer Active).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActivityMode {
    #[default]
    Auto,
    Active,
    Idle,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresentationActivity {
    pub mode: ActivityMode,
}

fn validate(_: &PresentationActivity) -> Result<(), String> {
    Ok(())
}

/// Register the scene-scope resource with `{mode: auto}`. Opt-in: call it from a game plugin.
pub fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder
        .register_resource(
            PRESENTATION_ACTIVITY,
            PresentationActivity::default(),
            validate,
        )
        .map(|_| ())
}

/// The hint a host feeds `FramePacer::set_activity`; `Auto` when the game did not register it.
pub fn mode(world: &EngineWorld) -> ActivityMode {
    world
        .resource::<PresentationActivity>()
        .map_or(ActivityMode::Auto, |activity| activity.mode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_model::Scene;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn scene() -> Scene {
        Scene {
            schema_version: 1,
            id: "a1600000-0000-4000-8000-000000000000".into(),
            label: "Presentation activity".into(),
            entities: BTreeMap::new(),
        }
    }

    #[test]
    fn wire_round_trip_refuses_unknown_fields_and_modes() {
        for (mode, wire) in [
            (ActivityMode::Auto, "auto"),
            (ActivityMode::Active, "active"),
            (ActivityMode::Idle, "idle"),
        ] {
            let value = serde_json::to_value(PresentationActivity { mode }).unwrap();
            assert_eq!(value, json!({"mode": wire}));
            assert_eq!(
                serde_json::from_value::<PresentationActivity>(value).unwrap(),
                PresentationActivity { mode }
            );
        }
        assert!(
            serde_json::from_value::<PresentationActivity>(json!({"mode": "auto", "rate": 30}))
                .is_err()
        );
        assert!(serde_json::from_value::<PresentationActivity>(json!({"mode": "busy"})).is_err());
        assert!(serde_json::from_value::<PresentationActivity>(json!({"mode": "Active"})).is_err());
    }

    #[test]
    fn mode_is_auto_unless_registered_and_written() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(crate::FeaturesPlugin).unwrap();
        assert!(builder.resource_scope(PRESENTATION_ACTIVITY).is_none());
        let unregistered = builder.clone().build(scene(), 1).unwrap();
        assert_eq!(mode(unregistered.world()), ActivityMode::Auto);

        register(&mut builder).unwrap();
        assert!(builder.resource_scope(PRESENTATION_ACTIVITY).is_some());
        let registered = builder.build(scene(), 1).unwrap();
        assert_eq!(mode(registered.world()), ActivityMode::Auto);
        for written in [ActivityMode::Active, ActivityMode::Idle] {
            let edited = registered
                .edited_candidate(|world| {
                    world
                        .resource_mut::<PresentationActivity>()
                        .ok_or("registered")?
                        .mode = written;
                    Ok(())
                })
                .unwrap();
            assert_eq!(mode(edited.world()), written);
        }
    }
}
