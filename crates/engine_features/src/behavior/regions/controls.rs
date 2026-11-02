//! Region names are explicit authored arguments; no hidden current-lane context.
use super::*;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Signal {
    region: String,
    name: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pause {
    region: String,
    paused: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Parameter<T> {
    region: String,
    name: String,
    value: T,
}
fn descriptor(
    name: &str,
    args: &[(&str, BehaviorValueType)],
    writes: &[&str],
) -> BehaviorCapabilityDescriptor {
    BehaviorCapabilityDescriptor {
        name: name.into(),
        version: 1,
        description:
            "Explicit named-region control; no state-machine reentry. Signals deliver next tick."
                .into(),
        arguments: args.iter().map(|(n, t)| (n.to_string(), *t)).collect(),
        required_component: Some(BEHAVIOR_REGIONS.into()),
        reads: vec![BEHAVIOR_REGIONS.into(), BEHAVIOR_REGIONS_STATE.into()],
        writes: writes.iter().map(|n| n.to_string()).collect(),
    }
}
fn graph(scene: &Scene, id: &str, region: &str) -> Result<Behavior, String> {
    let source: BehaviorRegions = serde_json::from_value(
        scene
            .entities
            .get(id)
            .and_then(|e| e.components.get(BEHAVIOR_REGIONS))
            .ok_or("Missing behavior regions")?
            .clone(),
    )
    .map_err(|e| e.to_string())?;
    source
        .regions
        .into_iter()
        .find(|r| r.name == region)
        .map(|r| r.behavior)
        .ok_or("Unknown behavior region".into())
}
fn names(region: &str, name: &str) -> Result<(), String> {
    if validation::name(region) && validation::name(name) {
        Ok(())
    } else {
        Err("Invalid region/parameter/signal name".into())
    }
}
pub(super) fn register(reg: &mut BehaviorRegistry) {
    use BehaviorValueType::{Bool, Integer, Number, Text};
    reg.register_command(
        descriptor(
            "behavior.region_signal",
            &[("region", Text), ("name", Text)],
            &[BEHAVIOR_SIGNALS],
        ),
        |a: &Signal| names(&a.region, &a.name),
        |s, id, a| graph(s, id, &a.region).map(|_| ()),
        |w, id, a, _| emit_behavior_region_signal(w, id, id, &a.region, &a.name).map(|_| ()),
    )
    .unwrap();
    reg.register_command(
        descriptor(
            "behavior.region_pause",
            &[("region", Text), ("paused", Bool)],
            &[BEHAVIOR_REGIONS_STATE],
        ),
        |a: &Pause| names(&a.region, "pause"),
        |s, id, a| graph(s, id, &a.region).map(|_| ()),
        |w, id, a, _| pause_behavior_region(w, id, &a.region, a.paused),
    )
    .unwrap();
    macro_rules! parameter {
        ($name:literal,$ty:ty,$variant:ident,$kind:ident) => {
            reg.register_command(
                descriptor(
                    $name,
                    &[("region", Text), ("name", Text), ("value", $kind)],
                    &[BEHAVIOR_REGIONS_STATE],
                ),
                |a: &Parameter<$ty>| {
                    names(&a.region, &a.name)?;
                    BehaviorValue::$variant(a.value.clone()).validate()
                },
                |s, id, a| {
                    let g = graph(s, id, &a.region)?;
                    if g.parameters
                        .get(&a.name)
                        .is_some_and(|v| v.value_type() == $kind)
                    {
                        Ok(())
                    } else {
                        Err("Region parameter is missing or has another type".into())
                    }
                },
                |w, id, a, _| {
                    set_behavior_region_parameter(
                        w,
                        id,
                        &a.region,
                        &a.name,
                        BehaviorValue::$variant(a.value.clone()),
                    )
                },
            )
            .unwrap();
        };
    }
    parameter!("behavior.region_set_bool", bool, Bool, Bool);
    parameter!("behavior.region_set_integer", i64, Integer, Integer);
    parameter!("behavior.region_set_number", f64, Number, Number);
    parameter!("behavior.region_set_text", String, Text, Text);
}
