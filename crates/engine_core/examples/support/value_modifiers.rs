//! Small complete-state proof for explicit scalar values and owned effects.
use engine_core::{
    Engine, EngineBuilder, EngineWorld, InputState, Transform,
    scopes::{OwnershipScopesPlugin, ScopeId, ScopeStatus},
    value_modifiers::{
        MAX_SCALAR_MAGNITUDE, ScalarModifier, ScalarValueId, ScalarValueSpec, ValueModifierId,
        ValueModifiersPlugin,
    },
};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const ACTOR: &str = "5ca10000-0000-4000-8000-000000000001";
const SOURCE: &str = "5ca10000-0000-4000-8000-000000000002";
const INDEPENDENT: &str = "5ca10000-0000-4000-8000-000000000003";
const TICKS: usize = 8;
const CASES: [&str; 8] = [
    "arithmetic_override",
    "parent_then_sibling",
    "sibling_then_parent",
    "base_change",
    "owner_reuse",
    "paused_expiry",
    "cross_owner_source_expiry",
    "capacity_atomicity",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Speed;
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Wide;
#[derive(Clone, Serialize, Deserialize)]
struct Handles {
    a: ScopeId,
    child: ScopeId,
    b: ScopeId,
    main: ScalarValueId<Speed>,
    independent: ScalarValueId<Speed>,
    fresh: Option<ScalarValueId<Speed>>,
    numeric: Option<ScalarValueId<Wide>>,
    modifiers: [ValueModifierId; 6],
}
fn entity() -> EntityDef {
    EntityDef {
        label: "Scalar fixture owner".into(),
        parent: None,
        components: BTreeMap::from([(engine_model::TRANSFORM.into(), json!(Transform::default()))]),
    }
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "5ca10000-0000-4000-8000-000000000000".into(),
        label: "Scoped scalar values".into(),
        entities: BTreeMap::from([
            (ACTOR.into(), entity()),
            (SOURCE.into(), entity()),
            (INDEPENDENT.into(), entity()),
        ]),
    }
}
fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.enable_player_controls("fixture.pause")?;
    builder.add_plugin(OwnershipScopesPlugin)?;
    builder.add_plugin(ValueModifiersPlugin)?;
    builder.register_scalar_value::<Speed>(
        "fixture.scalar.speed@1",
        ScalarValueSpec {
            base_min: -100.,
            base_max: 100.,
            resolved_min: -1000.,
            resolved_max: 1000.,
        },
    )?;
    builder.register_scalar_value::<Wide>(
        "fixture.scalar.wide@1",
        ScalarValueSpec {
            base_min: -MAX_SCALAR_MAGNITUDE,
            base_max: MAX_SCALAR_MAGNITUDE,
            resolved_min: -MAX_SCALAR_MAGNITUDE,
            resolved_max: MAX_SCALAR_MAGNITUDE,
        },
    )?;
    Ok(builder)
}
fn edit(
    run: &mut Engine,
    change: impl FnOnce(&mut EngineWorld) -> Result<(), String>,
) -> Result<(), String> {
    *run = run.edited_candidate(change)?;
    Ok(())
}
fn expected(
    world: &EngineWorld,
    id: &ScalarValueId<Speed>,
    value: Option<f64>,
) -> Result<(), String> {
    if world.resolved_scalar_value(id)? != value {
        return Err("Resolved scalar read differs from the independent oracle".into());
    }
    let actual = world.scalar_value(id)?;
    if actual.as_ref().map(|observation| observation.resolved) != value {
        return Err(format!(
            "Scalar oracle differs: expected {value:?}, got {:?}",
            actual.as_ref().map(|observation| observation.resolved)
        ));
    }
    Ok(())
}
fn setup(run: &mut Engine, cross_owner: bool) -> Result<(Handles, Vec<Value>), String> {
    let mut result = None;
    let mut stages = Vec::new();
    edit(run, |world| {
        let owner = world.entity_lifetime(ACTOR).unwrap();
        let source = world
            .entity_lifetime(if cross_owner { SOURCE } else { ACTOR })
            .unwrap();
        let a = world.create_scope(&source, None)?;
        let child = world.create_scope(&source, Some(&a))?;
        let b = world.create_scope(&owner, None)?;
        let main = world.create_scalar_value::<Speed>(&owner, 10.)?;
        let independent =
            world.create_scalar_value::<Speed>(&world.entity_lifetime(INDEPENDENT).unwrap(), 3.)?;
        let add = world.add_scoped_value_modifier(&main, &a, ScalarModifier::Add { amount: 5. })?;
        let subtract =
            world.add_scoped_value_modifier(&main, &child, ScalarModifier::Add { amount: -2. })?;
        let multiply =
            world.add_scoped_value_modifier(&main, &b, ScalarModifier::Multiply { factor: 2. })?;
        expected(world, &main, Some(26.))?;
        stages.push(json!({"label":"add_then_multiply","observation":world.scalar_value(&main)?}));
        let override_a = world.add_scoped_value_modifier(
            &main,
            &a,
            ScalarModifier::Override {
                value: 41.,
                priority: 7,
            },
        )?;
        let override_b = world.add_scoped_value_modifier(
            &main,
            &b,
            ScalarModifier::Override {
                value: 43.,
                priority: 7,
            },
        )?;
        expected(world, &main, Some(41.))?;
        if world
            .scalar_value(&main)?
            .unwrap()
            .winning_override
            .as_ref()
            != Some(&override_a)
        {
            return Err("Equal-priority override did not retain the lowest modifier ID".into());
        }
        stages.push(
            json!({"label":"priority_tie_lowest_id","observation":world.scalar_value(&main)?}),
        );
        let override_child = world.add_scoped_value_modifier(
            &main,
            &child,
            ScalarModifier::Override {
                value: 99.,
                priority: 8,
            },
        )?;
        expected(world, &main, Some(99.))?;
        stages.push(json!({"label":"higher_priority","observation":world.scalar_value(&main)?}));
        result = Some(Handles {
            a,
            child,
            b,
            main,
            independent,
            fresh: None,
            numeric: None,
            modifiers: [
                add,
                subtract,
                multiply,
                override_a,
                override_b,
                override_child,
            ],
        });
        Ok(())
    })?;
    Ok((result.unwrap(), stages))
}
fn observe(run: &Engine, handles: &Handles) -> Result<Value, String> {
    Ok(json!({
        "snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?,
        "main":run.world().scalar_value(&handles.main)?,
        "independent":run.world().scalar_value(&handles.independent)?,
        "fresh":handles.fresh.as_ref().map(|id|run.world().scalar_value(id)).transpose()?,
        "numeric":handles.numeric.as_ref().map(|id|run.world().scalar_value(id)).transpose()?,
        "scopes":[run.world().scope_observation(&handles.a)?,run.world().scope_observation(&handles.child)?,run.world().scope_observation(&handles.b)?]
    }))
}
fn numeric_edges(
    run: &mut Engine,
    handles: &Handles,
    stages: &mut Vec<Value>,
) -> Result<ScalarValueId<Wide>, String> {
    let mut value = None;
    edit(run, |world| {
        let owner = world.entity_lifetime(ACTOR).unwrap();
        let wide = world.create_scalar_value::<Wide>(&owner, MAX_SCALAR_MAGNITUDE)?;
        let add = world.add_scoped_value_modifier(
            &wide,
            &handles.b,
            ScalarModifier::Add {
                amount: MAX_SCALAR_MAGNITUDE,
            },
        )?;
        let multiply = world.add_scoped_value_modifier(
            &wide,
            &handles.b,
            ScalarModifier::Multiply { factor: 2. },
        )?;
        if world.scalar_value(&wide)?.unwrap().resolved != MAX_SCALAR_MAGNITUDE {
            return Err("Safe-magnitude arithmetic did not saturate".into());
        }
        stages.push(json!({"label":"safe_magnitude_add_multiply_saturation","observation":world.scalar_value(&wide)?}));
        world.remove_value_modifier(&multiply)?;
        let half = world.add_scoped_value_modifier(
            &wide,
            &handles.b,
            ScalarModifier::Multiply { factor: 0.5 },
        )?;
        if world.scalar_value(&wide)?.unwrap().resolved != MAX_SCALAR_MAGNITUDE * 0.5 {
            return Err("Saturation did not occur before the later multiplier".into());
        }
        let temporary = world.create_scope(&owner, None)?;
        world.add_scoped_value_modifier(
            &wide,
            &temporary,
            ScalarModifier::Override {
                value: 0.125,
                priority: 1,
            },
        )?;
        if world.scalar_value(&wide)?.unwrap().resolved != 0.125 {
            return Err("Numeric override did not win".into());
        }
        world.cancel_scope(&temporary)?;
        if world.scalar_value(&wide)?.unwrap().resolved != MAX_SCALAR_MAGNITUDE * 0.5 {
            return Err("Cancelling override failed to expose saturated arithmetic".into());
        }
        stages.push(json!({"label":"cancel_override_exposes_saturated_arithmetic","observation":world.scalar_value(&wide)?}));
        world.release_scope(&temporary)?;
        world.remove_value_modifier(&add)?;
        world.remove_value_modifier(&half)?;
        world.set_scalar_base(&wide, 0.)?;
        let negative = world.add_scoped_value_modifier(
            &wide,
            &handles.b,
            ScalarModifier::Multiply { factor: -1. },
        )?;
        let zero = world.scalar_value(&wide)?.unwrap();
        if zero.base.to_bits() != 0 || zero.resolved.to_bits() != 0 {
            return Err("Negative arithmetic zero was not normalized to positive zero".into());
        }
        stages
            .push(json!({"label":"canonical_positive_zero","observation":zero,"resolved_bits":0}));
        world.remove_value_modifier(&negative)?;
        world.set_scalar_base(&wide, 0.1)?;
        world.add_scoped_value_modifier(&wide, &handles.b, ScalarModifier::Add { amount: 0.2 })?;
        world.add_scoped_value_modifier(
            &wide,
            &handles.b,
            ScalarModifier::Multiply { factor: 0.5 },
        )?;
        let fractional = world.scalar_value(&wide)?.unwrap();
        if fractional.resolved.to_bits() != 0x3fc3333333333334 {
            return Err("Fractional ordered arithmetic differs from the binary64 oracle".into());
        }
        stages.push(json!({"label":"fractional_add_multiply","observation":fractional,"resolved_binary64":"3fc3333333333334"}));
        value = Some(wide);
        Ok(())
    })?;
    Ok(value.unwrap())
}
fn unchanged(
    run: &Engine,
    probe: impl FnOnce(&mut EngineWorld) -> Result<(), String>,
) -> Result<(), String> {
    let before = run.checkpoint()?;
    let candidate = run.edited_candidate(probe)?;
    if candidate.checkpoint()? != before {
        return Err("Rejected scalar admission changed complete state or consumed an ID".into());
    }
    Ok(())
}
fn capacities(run: &mut Engine, handles: &Handles) -> Result<Value, String> {
    let mut extra_modifiers = Vec::new();
    edit(run, |world| {
        for _ in 6..64 {
            extra_modifiers.push(world.add_scoped_value_modifier(
                &handles.main,
                &handles.a,
                ScalarModifier::Add { amount: 0. },
            )?);
        }
        Ok(())
    })?;
    unchanged(run, |world| {
        if world
            .add_scoped_value_modifier(
                &handles.main,
                &handles.a,
                ScalarModifier::Add { amount: 1. },
            )
            .is_ok()
        {
            return Err("Per-value modifier capacity failed to reject".into());
        }
        Ok(())
    })?;
    edit(run, |world| {
        for id in &extra_modifiers {
            if !world.remove_value_modifier(id)? {
                return Err("Capacity modifier disappeared".into());
            }
        }
        Ok(())
    })?;
    let mut extra_values = Vec::new();
    edit(run, |world| {
        let owner = world.entity_lifetime(ACTOR).unwrap();
        for _ in 2..256 {
            extra_values.push(world.create_scalar_value::<Speed>(&owner, 1.)?);
        }
        Ok(())
    })?;
    unchanged(run, |world| {
        let owner = world.entity_lifetime(ACTOR).unwrap();
        if world.create_scalar_value::<Speed>(&owner, 1.).is_ok() {
            return Err("Scalar value capacity failed to reject".into());
        }
        Ok(())
    })?;
    let stale = extra_values[0].clone();
    edit(run, |world| {
        for id in &extra_values {
            if !world.remove_scalar_value(id)? {
                return Err("Capacity value disappeared".into());
            }
        }
        Ok(())
    })?;
    let mut closed = None;
    edit(run, |world| {
        let scope = world.create_scope(&world.entity_lifetime(ACTOR).unwrap(), None)?;
        world.cancel_scope(&scope)?;
        closed = Some(scope);
        Ok(())
    })?;
    unchanged(run, |world| {
        let owner = world.entity_lifetime(ACTOR).unwrap();
        if world.create_scalar_value::<Speed>(&owner, f64::NAN).is_ok()
            || world.set_scalar_base(&handles.main, 101.).is_ok()
            || world.set_scalar_base(&stale, 2.).is_ok()
        {
            return Err("Invalid base or released scalar ID accepted".into());
        }
        for modifier in [
            ScalarModifier::Add { amount: f64::NAN },
            ScalarModifier::Multiply {
                factor: f64::INFINITY,
            },
            ScalarModifier::Add {
                amount: MAX_SCALAR_MAGNITUDE + 1.,
            },
        ] {
            if world
                .add_scoped_value_modifier(&handles.main, &handles.a, modifier)
                .is_ok()
            {
                return Err("Invalid scalar operand accepted".into());
            }
        }
        if world
            .add_scoped_value_modifier(
                &handles.main,
                closed.as_ref().unwrap(),
                ScalarModifier::Add { amount: 1. },
            )
            .is_ok()
            || world
                .add_scoped_value_modifier(&stale, &handles.a, ScalarModifier::Add { amount: 1. })
                .is_ok()
        {
            return Err("Closed scope or released target accepted a modifier".into());
        }
        Ok(())
    })?;
    edit(run, |world| {
        world.release_scope(closed.as_ref().unwrap())?;
        Ok(())
    })?;
    expected(run.world(), &handles.main, Some(99.))?;
    Ok(
        json!({"per_value_modifier_capacity":64,"value_capacity":256,"failures_preserve_complete_checkpoint":true,"invalid_operands_rejected":true,"stale_value_and_closed_scope_rejected":true}),
    )
}
fn transition(run: &mut Engine, handles: &Handles, kind: &str, index: usize) -> Result<(), String> {
    if (kind == "parent_then_sibling" || kind == "sibling_then_parent") && index == 2 {
        edit(run, |world| {
            world.cancel_scope(if kind == "parent_then_sibling" {
                &handles.b
            } else {
                &handles.a
            })?;
            Ok(())
        })?;
    }
    if kind == "base_change" {
        match index {
            2 => edit(run, |world| world.set_scalar_base(&handles.main, 30.))?,
            4 => edit(run, |world| {
                world.cancel_scope(&handles.a)?;
                Ok(())
            })?,
            6 => edit(run, |world| {
                world.cancel_scope(&handles.b)?;
                Ok(())
            })?,
            _ => {}
        }
    }
    if kind == "owner_reuse" && index == 3 {
        edit(run, |world| {
            world.set_scalar_base(handles.fresh.as_ref().unwrap(), 9.)
        })?;
    }
    if kind == "cross_owner_source_expiry" && index == 3 {
        edit(run, |world| {
            world.cancel_scope(&handles.b)?;
            Ok(())
        })?;
    }
    Ok(())
}
fn continued_oracle(
    run: &Engine,
    handles: &Handles,
    kind: &str,
    index: usize,
) -> Result<(), String> {
    let value = match kind {
        "arithmetic_override" => Some(26.),
        "parent_then_sibling" => Some(if index < 2 { 43. } else { 10. }),
        "sibling_then_parent" => Some(if index < 2 { 99. } else { 10. }),
        "base_change" => Some(if index < 2 {
            46.
        } else if index < 4 {
            66.
        } else if index < 6 {
            60.
        } else {
            30.
        }),
        "owner_reuse" | "paused_expiry" => None,
        "cross_owner_source_expiry" => Some(if index < 3 { 43. } else { 10. }),
        _ => Some(99.),
    };
    expected(run.world(), &handles.main, value)?;
    expected(run.world(), &handles.independent, Some(3.))?;
    if let Some(fresh) = &handles.fresh {
        expected(run.world(), fresh, Some(if index < 3 { 7. } else { 9. }))?;
    }
    if let Some(numeric) = &handles.numeric
        && run
            .world()
            .scalar_value(numeric)?
            .ok_or("Missing fractional scalar")?
            .resolved
            .to_bits()
            != 0x3fc3333333333334
    {
        return Err("Fractional binary64 value changed during checkpoint continuation".into());
    }
    Ok(())
}

pub fn run() -> Result<Value, String> {
    let mut trials = Vec::new();
    let mut metrics = Vec::new();
    for kind in CASES {
        let mut run = builder()?.build(scene(), 37)?;
        let (mut handles, mut stages) = setup(&mut run, kind == "cross_owner_source_expiry")?;
        let capacity = if kind == "capacity_atomicity" {
            Some(capacities(&mut run, &handles)?)
        } else {
            None
        };
        match kind {
            "arithmetic_override" => edit(&mut run, |world| {
                world.remove_value_modifier(&handles.modifiers[5])?;
                expected(world, &handles.main, Some(41.))?;
                stages.push(json!({"label":"remove_highest_override","observation":world.scalar_value(&handles.main)?}));
                world.remove_value_modifier(&handles.modifiers[3])?;
                expected(world, &handles.main, Some(43.))?;
                world.remove_value_modifier(&handles.modifiers[4])?;
                expected(world, &handles.main, Some(26.))?;
                let clamp = world.add_scoped_value_modifier(
                    &handles.main,
                    &handles.b,
                    ScalarModifier::Multiply { factor: 1000. },
                )?;
                expected(world, &handles.main, Some(1000.))?;
                stages.push(json!({"label":"registered_final_clamp","observation":world.scalar_value(&handles.main)?}));
                world.remove_value_modifier(&clamp)?;
                expected(world, &handles.main, Some(26.))?;
                Ok(())
            })?,
            "parent_then_sibling" => edit(&mut run, |world| {
                world.cancel_scope(&handles.a)?;
                expected(world, &handles.main, Some(43.))
            })?,
            "sibling_then_parent" => edit(&mut run, |world| {
                world.cancel_scope(&handles.b)?;
                expected(world, &handles.main, Some(99.))
            })?,
            "base_change" => edit(&mut run, |world| {
                world.set_scalar_base(&handles.main, 20.)?;
                expected(world, &handles.main, Some(99.))?;
                stages.push(json!({"label":"base_changed_under_overrides","observation":world.scalar_value(&handles.main)?}));
                for index in [3, 4, 5] {
                    world.remove_value_modifier(&handles.modifiers[index])?;
                }
                expected(world, &handles.main, Some(46.))
            })?,
            "owner_reuse" | "paused_expiry" | "cross_owner_source_expiry" => {
                if kind == "paused_expiry" {
                    run.set_player_paused(true)?;
                }
                edit(&mut run, |world| {
                    let owner = if kind == "cross_owner_source_expiry" {
                        SOURCE
                    } else {
                        ACTOR
                    };
                    world.despawn(owner)?;
                    if kind == "owner_reuse" {
                        world.spawn(ACTOR, entity())?;
                        handles.fresh = Some(world.create_scalar_value::<Speed>(
                            &world.entity_lifetime(ACTOR).unwrap(),
                            7.,
                        )?);
                    }
                    Ok(())
                })?;
                expected(run.world(), &handles.main, Some(99.))?;
                if run.world().scope_observation(&handles.a)?.unwrap().status != ScopeStatus::Active
                {
                    return Err(
                        "Zero-time edit settled stale scope ownership before its boundary".into(),
                    );
                }
                if kind != "cross_owner_source_expiry" {
                    unchanged(&run, |world| {
                        if world.set_scalar_base(&handles.main, 11.).is_ok()
                            || world
                                .add_scoped_value_modifier(
                                    &handles.main,
                                    &handles.a,
                                    ScalarModifier::Add { amount: 1. },
                                )
                                .is_ok()
                        {
                            return Err("Stale target incarnation accepted mutation".into());
                        }
                        Ok(())
                    })?;
                }
            }
            _ => {}
        }
        if kind == "arithmetic_override" {
            handles.numeric = Some(numeric_edges(&mut run, &handles, &mut stages)?);
        }
        let midpoint = observe(&run, &handles)?;
        let checkpoint_text =
            serde_json::to_string(&run.checkpoint()?).map_err(|error| error.to_string())?;
        let checkpoint =
            serde_json::from_str(&checkpoint_text).map_err(|error| error.to_string())?;
        let restored_handles: Handles = serde_json::from_str(
            &serde_json::to_string(&handles).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        let mut restored = builder()?.restore_checkpoint(scene(), checkpoint)?;
        if observe(&restored, &restored_handles)? != midpoint {
            return Err(format!(
                "Scalar {kind} JSON restore resampled captured effects"
            ));
        }
        let reconciled = run.edited_candidate(|_| Ok(()))?;
        if reconciled.checkpoint()? != run.checkpoint()? {
            return Err("No-op scalar reconciliation changed checkpoint".into());
        }
        let paused_tick = run.tick();
        let mut samples = Vec::new();
        for index in 0..TICKS {
            transition(&mut run, &handles, kind, index)?;
            transition(&mut restored, &restored_handles, kind, index)?;
            run.step(InputState::default())?;
            restored.step(InputState::default())?;
            continued_oracle(&run, &handles, kind, index)?;
            let sample = observe(&run, &handles)?;
            if sample != observe(&restored, &restored_handles)? {
                return Err(format!(
                    "Scalar {kind} complete restored continuation differs at boundary{index}"
                ));
            }
            samples.push(sample);
        }
        if kind == "paused_expiry" && run.tick() != paused_tick {
            return Err("Paused scalar expiry advanced gameplay clock".into());
        }
        edit(&mut run, |world| {
            world.cancel_scope(&handles.a)?;
            world.cancel_scope(&handles.b)?;
            if !world.release_scope(&handles.a)? || !world.release_scope(&handles.b)? {
                return Err("Removed scalar contributions still pinned a cancelled scope".into());
            }
            Ok(())
        })?;
        expected(run.world(), &handles.independent, Some(3.))?;
        metrics.push(json!({"kind":kind,"restored_boundaries":TICKS,"complete_restored_continuation":true,"capacity":capacity}));
        trials.push(json!({"kind":kind,"handles":handles,"stages":stages,"midpoint":midpoint,"samples":samples,"released":observe(&run,&handles)?}));
    }
    Ok(
        json!({"passed":true,"assertions":["add_then_multiply","priority_override_lowest_id_tie","registered_final_clamp","overlapping_scope_cancellation_orders","base_changes_under_effects","sibling_and_independent_value_isolation","target_incarnation_reuse","stale_owner_save_waits_for_boundary","paused_boundary_expiry","cross_owner_scope_source_expiry","capacity_and_invalid_admission_atomicity","released_scalar_id_stays_stale","every_boundary_exact_complete_json_restore"],"metrics":metrics,"trials":trials}),
    )
}
