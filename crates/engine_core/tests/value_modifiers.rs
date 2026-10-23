use engine_core::scopes::{OwnershipScopesPlugin, ScopeId};
use engine_core::system_access::{ENTITIES, SCOPES, VALUES};
use engine_core::value_modifiers::*;
use engine_core::{Engine, EngineBuilder, SystemDescriptor, Transform};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

const OWNER: &str = "ad600000-0000-4000-8000-000000000001";
const OTHER: &str = "ad600000-0000-4000-8000-000000000002";
struct Scalar;
struct Other;
struct Unregistered;
fn spec() -> ScalarValueSpec {
    ScalarValueSpec {
        base_min: -100.,
        base_max: 100.,
        resolved_min: -1000.,
        resolved_max: 1000.,
    }
}
fn entity() -> EntityDef {
    EntityDef {
        label: "Value owner".into(),
        parent: None,
        components: BTreeMap::from([(engine_model::TRANSFORM.into(), json!(Transform::default()))]),
    }
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "ad600000-0000-4000-8000-000000000000".into(),
        label: "Typed values".into(),
        entities: BTreeMap::from([(OWNER.into(), entity()), (OTHER.into(), entity())]),
    }
}
fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(OwnershipScopesPlugin).unwrap();
    b.add_plugin(ValueModifiersPlugin).unwrap();
    b.register_scalar_value::<Scalar>("test.scalar@1", spec())
        .unwrap();
    b.register_scalar_value::<Other>("test.other_scalar@1", spec())
        .unwrap();
    b.enable_player_controls("pause").unwrap();
    b
}
fn engine() -> Engine {
    builder().build(scene(), 7).unwrap()
}
fn value_and_scope(engine: &mut Engine, base: f64) -> (ScalarValueId<Scalar>, ScopeId) {
    let mut handles = None;
    *engine = engine
        .edited_candidate(|world| {
            let value = world
                .create_scalar_value::<Scalar>(&world.entity_lifetime(OWNER).unwrap(), base)?;
            let scope = world.create_scope(&world.entity_lifetime(OTHER).unwrap(), None)?;
            handles = Some((value, scope));
            Ok(())
        })
        .unwrap();
    handles.unwrap()
}
fn observe(engine: &Engine, id: &ScalarValueId<Scalar>) -> ScalarValueObservation {
    engine.world().scalar_value(id).unwrap().unwrap()
}
#[test]
fn base_and_resolved_values_use_explicit_operation_phases_and_stable_override_ties() {
    let mut engine = engine();
    let (value, scope) = value_and_scope(&mut engine, 10.);
    engine = engine
        .edited_candidate(|world| {
            let multiply = world.add_scoped_value_modifier(
                &value,
                &scope,
                ScalarModifier::Multiply { factor: 3. },
            )?;
            let add = world.add_scoped_value_modifier(
                &value,
                &scope,
                ScalarModifier::Add { amount: 2. },
            )?;
            let low = world.add_scoped_value_modifier(
                &value,
                &scope,
                ScalarModifier::Override {
                    value: 7.,
                    priority: 2,
                },
            )?;
            let first = world.add_scoped_value_modifier(
                &value,
                &scope,
                ScalarModifier::Override {
                    value: 9.,
                    priority: 4,
                },
            )?;
            let second = world.add_scoped_value_modifier(
                &value,
                &scope,
                ScalarModifier::Override {
                    value: 11.,
                    priority: 4,
                },
            )?;
            let observed = world.scalar_value(&value)?.unwrap();
            assert_eq!(observed.base, 10.);
            assert_eq!(observed.resolved, 9.);
            assert_eq!(observed.kind, "test.scalar@1");
            assert_eq!(
                world.resolved_scalar_value(&value)?,
                Some(observed.resolved)
            );
            assert_eq!(observed.owner, world.entity_lifetime(OWNER).unwrap());
            assert_eq!(observed.winning_override, Some(first.clone()));
            assert_eq!(
                observed
                    .contributions
                    .iter()
                    .map(|m| m.id.clone())
                    .collect::<Vec<_>>(),
                vec![multiply, add, low.clone(), first.clone(), second.clone()]
            );
            assert!(
                observed
                    .contributions
                    .iter()
                    .all(|m| m.scope == scope && m.scope_owner.entity_id == OTHER)
            );
            assert!(world.remove_value_modifier(&first)?);
            assert_eq!(world.scalar_value(&value)?.unwrap().resolved, 11.);
            assert!(world.remove_value_modifier(&second)?);
            assert_eq!(world.scalar_value(&value)?.unwrap().resolved, 7.);
            assert!(world.remove_value_modifier(&low)?);
            let observed = world.scalar_value(&value)?.unwrap();
            assert_eq!(observed.resolved, 36.);
            assert_eq!(observed.base, 10.);
            assert!(observed.winning_override.is_none());
            Ok(())
        })
        .unwrap();
    let saved = engine.checkpoint().unwrap();
    assert_eq!(
        builder()
            .restore_checkpoint(scene(), saved.clone())
            .unwrap()
            .checkpoint()
            .unwrap(),
        saved
    );
}
#[test]
fn every_cancellation_order_recomputes_from_the_latest_base() {
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let mut engine = engine();
        let (value, first) = value_and_scope(&mut engine, 10.);
        engine = engine
            .edited_candidate(|world| {
                let source = world.entity_lifetime(OTHER).unwrap();
                let scopes = [
                    first.clone(),
                    world.create_scope(&source, None)?,
                    world.create_scope(&source, None)?,
                ];
                world.add_scoped_value_modifier(
                    &value,
                    &scopes[0],
                    ScalarModifier::Add { amount: 2. },
                )?;
                world.add_scoped_value_modifier(
                    &value,
                    &scopes[1],
                    ScalarModifier::Multiply { factor: 3. },
                )?;
                world.add_scoped_value_modifier(
                    &value,
                    &scopes[2],
                    ScalarModifier::Override {
                        value: 50.,
                        priority: 0,
                    },
                )?;
                world.set_scalar_base(&value, 20.)?;
                let mut active = [true; 3];
                for index in order {
                    assert!(world.cancel_scope(&scopes[index])?);
                    active[index] = false;
                    let observed = world.scalar_value(&value)?.unwrap();
                    let expected = if active[2] {
                        50.
                    } else {
                        (20. + if active[0] { 2. } else { 0. }) * if active[1] { 3. } else { 1. }
                    };
                    assert_eq!(observed.base, 20.);
                    assert_eq!(observed.resolved, expected);
                    assert!(world.release_scope(&scopes[index])?);
                }
                assert_eq!(world.scalar_value(&value)?.unwrap().resolved, 20.);
                Ok(())
            })
            .unwrap();
        assert!(observe(&engine, &value).contributions.is_empty());
    }
}
#[test]
fn typed_and_scene_ids_do_not_alias_replacement_values_or_accept_forged_owners() {
    let mut engine = engine();
    let (value, scope) = value_and_scope(&mut engine, 4.);
    let wrong_type: ScalarValueId<Other> =
        serde_json::from_value(serde_json::to_value(&value).unwrap()).unwrap();
    assert!(engine.world().scalar_value(&wrong_type).is_err());
    let mut wrong_scene = serde_json::to_value(&value).unwrap();
    wrong_scene["scene_id"] = json!("ad610000-0000-4000-8000-000000000000");
    let wrong_scene: ScalarValueId<Scalar> = serde_json::from_value(wrong_scene).unwrap();
    assert!(engine.world().scalar_value(&wrong_scene).is_err());
    let mut wrong_owner = serde_json::to_value(&value).unwrap();
    wrong_owner["owner"]["generation"] = json!(999);
    let wrong_owner: ScalarValueId<Scalar> = serde_json::from_value(wrong_owner).unwrap();
    assert!(engine.world().scalar_value(&wrong_owner).is_err());
    let mut replacement = None;
    engine = engine
        .edited_candidate(|world| {
            assert!(world.remove_scalar_value(&value)?);
            assert!(!world.remove_scalar_value(&value)?);
            let next =
                world.create_scalar_value::<Scalar>(&world.entity_lifetime(OWNER).unwrap(), 7.)?;
            assert_ne!(
                serde_json::to_value(&next).unwrap(),
                serde_json::to_value(&value).unwrap()
            );
            assert!(world.scalar_value(&value)?.is_none());
            assert!(world.set_scalar_base(&value, 8.).is_err());
            assert!(
                world
                    .add_scoped_value_modifier(&value, &scope, ScalarModifier::Add { amount: 1. })
                    .is_err()
            );
            replacement = Some(next);
            Ok(())
        })
        .unwrap();
    assert_eq!(observe(&engine, &replacement.unwrap()).resolved, 7.);
}
#[test]
fn same_uuid_recreation_expires_only_the_old_target_value_and_its_contributions() {
    let mut engine = engine();
    let (value, scope) = value_and_scope(&mut engine, 4.);
    let owner = engine.world().entity_lifetime(OWNER).unwrap();
    let mut replacement = None;
    engine = engine
        .edited_candidate(|world| {
            world.add_scoped_value_modifier(&value, &scope, ScalarModifier::Add { amount: 2. })?;
            world.despawn(OWNER)?;
            world.spawn(OWNER, entity())?;
            assert_ne!(world.entity_lifetime(OWNER).unwrap(), owner);
            assert!(world.set_scalar_base(&value, 8.).is_err());
            assert!(
                world
                    .add_scoped_value_modifier(&value, &scope, ScalarModifier::Add { amount: 1. })
                    .is_err()
            );
            assert!(world.create_scalar_value::<Scalar>(&owner, 1.).is_err());
            replacement = Some(
                world.create_scalar_value::<Scalar>(&world.entity_lifetime(OWNER).unwrap(), 7.)?,
            );
            Ok(())
        })
        .unwrap();
    let replacement = replacement.unwrap();
    assert_eq!(observe(&engine, &value).resolved, 6.);
    let saved = engine.checkpoint().unwrap();
    let mut restored = builder().restore_checkpoint(scene(), saved).unwrap();
    engine.step(Default::default()).unwrap();
    restored.step(Default::default()).unwrap();
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
    assert!(engine.world().scalar_value(&value).unwrap().is_none());
    assert_eq!(observe(&engine, &replacement).resolved, 7.);
    engine = engine
        .edited_candidate(|world| {
            assert!(world.cancel_scope(&scope)?);
            assert!(world.release_scope(&scope)?);
            Ok(())
        })
        .unwrap();
    assert_eq!(observe(&engine, &replacement).resolved, 7.);
}
#[test]
fn paused_source_owner_expiry_removes_its_modifiers_from_a_live_target() {
    let mut engine = engine();
    let (value, scope) = value_and_scope(&mut engine, 4.);
    engine = engine
        .edited_candidate(|world| {
            world.add_scoped_value_modifier(
                &value,
                &scope,
                ScalarModifier::Multiply { factor: 3. },
            )?;
            world.despawn(OTHER)?;
            world.spawn(OTHER, entity())?;
            assert!(
                world
                    .add_scoped_value_modifier(&value, &scope, ScalarModifier::Add { amount: 1. })
                    .is_err()
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(observe(&engine, &value).resolved, 12.);
    engine.set_player_paused(true).unwrap();
    let tick = engine.tick();
    let mut restored = builder()
        .restore_checkpoint(scene(), engine.checkpoint().unwrap())
        .unwrap();
    engine.step(Default::default()).unwrap();
    restored.step(Default::default()).unwrap();
    assert_eq!(engine.tick(), tick);
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
    let observed = observe(&engine, &value);
    assert_eq!(observed.base, 4.);
    assert_eq!(observed.resolved, 4.);
    assert!(observed.contributions.is_empty());
}

#[test]
fn saturation_is_removal_closed_and_signed_zero_is_canonical_in_typed_observations_and_saves() {
    let mut b = EngineBuilder::new();
    b.add_plugin(OwnershipScopesPlugin).unwrap();
    b.add_plugin(ValueModifiersPlugin).unwrap();
    b.register_scalar_value::<Scalar>(
        "test.scalar@1",
        ScalarValueSpec {
            base_min: -MAX_SCALAR_MAGNITUDE,
            base_max: MAX_SCALAR_MAGNITUDE,
            resolved_min: -MAX_SCALAR_MAGNITUDE,
            resolved_max: MAX_SCALAR_MAGNITUDE,
        },
    )
    .unwrap();
    let mut engine = b.build(scene(), 8).unwrap();
    let (value, scope) = value_and_scope(&mut engine, MAX_SCALAR_MAGNITUDE);
    engine = engine
        .edited_candidate(|world| {
            let first = world.add_scoped_value_modifier(
                &value,
                &scope,
                ScalarModifier::Add {
                    amount: MAX_SCALAR_MAGNITUDE,
                },
            )?;
            assert_eq!(
                world.scalar_value(&value)?.unwrap().resolved,
                MAX_SCALAR_MAGNITUDE
            );
            let second = world.add_scoped_value_modifier(
                &value,
                &scope,
                ScalarModifier::Add {
                    amount: -MAX_SCALAR_MAGNITUDE,
                },
            )?;
            // Per-operation saturation is part of the contract, rather than an
            // algebraic sum that can expose out-of-universe intermediates on removal.
            assert_eq!(world.scalar_value(&value)?.unwrap().resolved.to_bits(), 0);
            let multiply = world.add_scoped_value_modifier(
                &value,
                &scope,
                ScalarModifier::Multiply { factor: -1. },
            )?;
            assert_eq!(world.scalar_value(&value)?.unwrap().resolved.to_bits(), 0);
            assert!(world.remove_value_modifier(&first)?);
            assert_eq!(world.scalar_value(&value)?.unwrap().resolved, 0.);
            assert!(world.remove_value_modifier(&second)?);
            assert_eq!(
                world.scalar_value(&value)?.unwrap().resolved,
                -MAX_SCALAR_MAGNITUDE
            );
            assert!(world.remove_value_modifier(&multiply)?);
            world.set_scalar_base(&value, -0.0)?;
            world.add_scoped_value_modifier(
                &value,
                &scope,
                ScalarModifier::Multiply { factor: -0.0 },
            )?;
            world.add_scoped_value_modifier(
                &value,
                &scope,
                ScalarModifier::Override {
                    value: -0.0,
                    priority: i32::MAX,
                },
            )?;
            let observed = world.scalar_value(&value)?.unwrap();
            assert_eq!(observed.base.to_bits(), 0);
            assert_eq!(observed.resolved.to_bits(), 0);
            for contribution in observed.contributions {
                let number = match contribution.modifier {
                    ScalarModifier::Add { amount } => amount,
                    ScalarModifier::Multiply { factor } => factor,
                    ScalarModifier::Override { value, .. } => value,
                };
                assert_eq!(number.to_bits(), 0);
            }
            Ok(())
        })
        .unwrap();
    let saved = engine.checkpoint().unwrap();
    let mut restored = engine
        .restored_candidate(serde_json::from_value(json!(saved)).unwrap())
        .unwrap();
    engine.step(Default::default()).unwrap();
    restored.step(Default::default()).unwrap();
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
}
#[test]
fn rejected_numeric_inputs_and_registration_contracts_are_atomic() {
    let mut b = builder();
    let before = b.catalog();
    for invalid in [
        ScalarValueSpec {
            base_min: 2.,
            base_max: 1.,
            ..spec()
        },
        ScalarValueSpec {
            resolved_min: 2.,
            resolved_max: 1.,
            ..spec()
        },
        ScalarValueSpec {
            base_min: f64::NEG_INFINITY,
            ..spec()
        },
        ScalarValueSpec {
            base_max: MAX_SCALAR_MAGNITUDE + 1.,
            ..spec()
        },
    ] {
        assert!(
            b.register_scalar_value::<Unregistered>("test.rejected@1", invalid)
                .is_err()
        );
        assert_eq!(b.catalog(), before);
    }
    assert!(
        b.register_scalar_value::<Scalar>("test.duplicate_marker@1", spec())
            .is_err()
    );
    assert!(
        b.register_scalar_value::<Unregistered>("test.scalar@1", spec())
            .is_err()
    );
    assert_eq!(b.catalog(), before);
    let mut engine = b.build(scene(), 9).unwrap();
    let (value, scope) = value_and_scope(&mut engine, 4.);
    engine = engine
        .edited_candidate(|world| {
            let before = world.resource_json(VALUE_MODIFIERS).unwrap();
            for number in [101., f64::NAN, f64::INFINITY, MAX_SCALAR_MAGNITUDE + 1.] {
                assert!(world.set_scalar_base(&value, number).is_err());
                assert!(
                    world
                        .create_scalar_value::<Scalar>(
                            &world.entity_lifetime(OWNER).unwrap(),
                            number
                        )
                        .is_err()
                );
                assert_eq!(world.resource_json(VALUE_MODIFIERS).unwrap(), before);
            }
            assert!(
                world
                    .create_scalar_value::<Unregistered>(&world.entity_lifetime(OWNER).unwrap(), 1.)
                    .is_err()
            );
            for modifier in [
                ScalarModifier::Add { amount: f64::NAN },
                ScalarModifier::Multiply {
                    factor: f64::INFINITY,
                },
                ScalarModifier::Override {
                    value: MAX_SCALAR_MAGNITUDE + 1.,
                    priority: 0,
                },
            ] {
                assert!(
                    world
                        .add_scoped_value_modifier(&value, &scope, modifier)
                        .is_err()
                );
                assert_eq!(world.resource_json(VALUE_MODIFIERS).unwrap(), before);
            }
            let accepted = world.add_scoped_value_modifier(
                &value,
                &scope,
                ScalarModifier::Add { amount: 1. },
            )?;
            assert_eq!(accepted.serial(), 1);
            Ok(())
        })
        .unwrap();
    assert_eq!(observe(&engine, &value).resolved, 5.);
}
#[test]
fn final_registered_clamp_never_overwrites_the_independent_base() {
    let mut b = EngineBuilder::new();
    b.add_plugin(OwnershipScopesPlugin).unwrap();
    b.add_plugin(ValueModifiersPlugin).unwrap();
    b.register_scalar_value::<Scalar>(
        "test.scalar@1",
        ScalarValueSpec {
            resolved_min: -10.,
            resolved_max: 10.,
            ..spec()
        },
    )
    .unwrap();
    let mut engine = b.build(scene(), 10).unwrap();
    let (value, scope) = value_and_scope(&mut engine, 100.);
    engine = engine
        .edited_candidate(|world| {
            assert_eq!(world.scalar_value(&value)?.unwrap().resolved, 10.);
            let add = world.add_scoped_value_modifier(
                &value,
                &scope,
                ScalarModifier::Add { amount: -200. },
            )?;
            let multiply = world.add_scoped_value_modifier(
                &value,
                &scope,
                ScalarModifier::Multiply { factor: -2. },
            )?;
            assert_eq!(world.scalar_value(&value)?.unwrap().resolved, 10.);
            assert!(world.remove_value_modifier(&add)?);
            assert_eq!(world.scalar_value(&value)?.unwrap().resolved, -10.);
            assert!(world.remove_value_modifier(&multiply)?);
            assert_eq!(world.scalar_value(&value)?.unwrap().resolved, 10.);
            assert_eq!(world.scalar_value(&value)?.unwrap().base, 100.);
            Ok(())
        })
        .unwrap();
    assert_eq!(observe(&engine, &value).base, 100.);
}
#[test]
fn per_value_and_global_contribution_caps_reject_without_consuming_ids() {
    let mut engine = engine();
    let (value, scope) = value_and_scope(&mut engine, 1.);
    engine = engine
        .edited_candidate(|world| {
            let owner = world.entity_lifetime(OWNER).unwrap();
            let mut values = vec![value.clone()];
            for _ in 1..MAX_VALUE_MODIFIERS / MAX_MODIFIERS_PER_VALUE + 1 {
                values.push(world.create_scalar_value::<Scalar>(&owner, 1.)?);
            }
            let mut ids = Vec::new();
            for _ in 0..MAX_MODIFIERS_PER_VALUE {
                ids.push(world.add_scoped_value_modifier(
                    &values[0],
                    &scope,
                    ScalarModifier::Add { amount: 0. },
                )?);
            }
            let before = world.resource_json(VALUE_MODIFIERS).unwrap();
            assert!(
                world
                    .add_scoped_value_modifier(
                        &values[0],
                        &scope,
                        ScalarModifier::Add { amount: 0. }
                    )
                    .is_err()
            );
            assert_eq!(world.resource_json(VALUE_MODIFIERS).unwrap(), before);
            for id in values
                .iter()
                .skip(1)
                .take(MAX_VALUE_MODIFIERS / MAX_MODIFIERS_PER_VALUE - 1)
            {
                for _ in 0..MAX_MODIFIERS_PER_VALUE {
                    ids.push(world.add_scoped_value_modifier(
                        id,
                        &scope,
                        ScalarModifier::Add { amount: 0. },
                    )?);
                }
            }
            assert_eq!(ids.len(), MAX_VALUE_MODIFIERS);
            let before = world.resource_json(VALUE_MODIFIERS).unwrap();
            assert!(
                world
                    .add_scoped_value_modifier(
                        values.last().unwrap(),
                        &scope,
                        ScalarModifier::Add { amount: 0. }
                    )
                    .is_err()
            );
            assert_eq!(world.resource_json(VALUE_MODIFIERS).unwrap(), before);
            assert!(world.remove_value_modifier(&ids[0])?);
            assert!(!world.remove_value_modifier(&ids[0])?);
            let accepted = world.add_scoped_value_modifier(
                values.last().unwrap(),
                &scope,
                ScalarModifier::Add { amount: 0. },
            )?;
            assert_eq!(accepted.serial(), MAX_VALUE_MODIFIERS as u64 + 1);
            assert!(world.cancel_scope(&scope)?);
            assert!(world.release_scope(&scope)?);
            Ok(())
        })
        .unwrap();
    assert!(observe(&engine, &value).contributions.is_empty());
}
#[test]
fn value_capacity_releases_slots_without_reusing_a_stale_id() {
    let mut engine = engine();
    engine = engine
        .edited_candidate(|world| {
            let owner = world.entity_lifetime(OWNER).unwrap();
            let mut values = Vec::new();
            for _ in 0..MAX_SCALAR_VALUES {
                values.push(world.create_scalar_value::<Scalar>(&owner, 0.)?);
            }
            let before = world.resource_json(VALUE_MODIFIERS).unwrap();
            assert!(world.create_scalar_value::<Scalar>(&owner, 0.).is_err());
            assert_eq!(world.resource_json(VALUE_MODIFIERS).unwrap(), before);
            assert!(world.remove_scalar_value(&values[0])?);
            let accepted = world.create_scalar_value::<Scalar>(&owner, 0.)?;
            assert_eq!(accepted.serial(), MAX_SCALAR_VALUES as u64 + 1);
            assert!(world.scalar_value(&values[0])?.is_none());
            Ok(())
        })
        .unwrap();
    assert!(engine.checkpoint().is_ok());
}

fn rehash(checkpoint: &mut engine_core::Checkpoint) {
    checkpoint.checksum = engine_core::canonical_hash(&(
        checkpoint.format,
        &checkpoint.engine,
        &checkpoint.catalog_hash,
        &checkpoint.scene_revision,
        checkpoint.tick,
        checkpoint.seed,
        &checkpoint.scene,
        &checkpoint.resources,
        &checkpoint.events,
    ))
    .unwrap();
}
#[test]
fn rehashed_invalid_resolved_values_bindings_and_noncanonical_numbers_are_rejected_atomically() {
    let mut engine = engine();
    let (value, scope) = value_and_scope(&mut engine, 4.);
    engine = engine
        .edited_candidate(|world| {
            world.add_scoped_value_modifier(&value, &scope, ScalarModifier::Add { amount: 2. })?;
            Ok(())
        })
        .unwrap();
    let saved = engine.checkpoint().unwrap();
    for (pointer, replacement) in [
        ("/values/1/resolved", json!(999.)),
        ("/values/1/base", json!(101.)),
        ("/values/1/base", json!(-0.0)),
        ("/values/1/kind", json!("test.unknown@1")),
        ("/values/1/owner/generation", json!(999)),
        ("/modifiers/1/value", json!(999)),
        ("/modifiers/1/scope/serial", json!(999)),
        ("/modifiers/1/scope_owner/generation", json!(999)),
        ("/modifiers/1/modifier/amount", json!(-0.0)),
        (
            "/modifiers/1/modifier/amount",
            json!(MAX_SCALAR_MAGNITUDE + 1.),
        ),
    ] {
        let mut forged = saved.clone();
        *forged
            .resources
            .get_mut(VALUE_MODIFIERS)
            .unwrap()
            .pointer_mut(pointer)
            .unwrap() = replacement;
        rehash(&mut forged);
        assert!(engine.restore(forged).is_err(), "{pointer}");
        assert_eq!(engine.checkpoint().unwrap(), saved);
    }
    let mut closed = saved.clone();
    closed
        .resources
        .get_mut(engine_core::scopes::OWNERSHIP_SCOPES)
        .unwrap()["entries"]["1"]["status"] = json!({"status":"cancelled","reason":"explicit"});
    rehash(&mut closed);
    assert!(engine.restore(closed).is_err());
    assert_eq!(engine.checkpoint().unwrap(), saved);
}

const HANDLES: &str = "test.value_handles@1";
#[derive(Clone, Default, Serialize, Deserialize)]
struct Handles {
    value: Option<ScalarValueId<Scalar>>,
    scope: Option<ScopeId>,
    modifier: Option<ValueModifierId>,
}
fn checked_builder() -> EngineBuilder {
    let mut b = builder();
    b.register_resource(HANDLES, Handles::default(), |_| Ok(()))
        .unwrap();
    b
}
fn install_handles(engine: &mut Engine) {
    *engine = engine
        .edited_candidate(|world| {
            let owner = world.entity_lifetime(OWNER).unwrap();
            let source = world.entity_lifetime(OTHER).unwrap();
            let value = world.create_scalar_value::<Scalar>(&owner, 4.)?;
            let scope = world.create_scope(&source, None)?;
            let modifier = world.add_scoped_value_modifier(
                &value,
                &scope,
                ScalarModifier::Add { amount: 1. },
            )?;
            *world.resource_mut::<Handles>().unwrap() = Handles {
                value: Some(value),
                scope: Some(scope),
                modifier: Some(modifier),
            };
            Ok(())
        })
        .unwrap();
}
#[test]
fn checked_value_capability_supports_typed_creation_reads_updates_and_cleanup() {
    let mut b = checked_builder();
    b.add_checked_startup_system(
        SystemDescriptor::new("values.initialize")
            .writes(VALUES)
            .writes(SCOPES)
            .writes(HANDLES)
            .reads(ENTITIES),
        |world, _| {
            let owner = world.entity_lifetime(OWNER)?.unwrap();
            let value = world.create_scalar_value::<Scalar>(&owner, 3.)?;
            let scope = world.create_scope(&owner, None)?;
            let modifier = world.add_scoped_value_modifier(
                &value,
                &scope,
                ScalarModifier::Add { amount: 4. },
            )?;
            *world.resource_mut::<Handles>()?.unwrap() = Handles {
                value: Some(value),
                scope: Some(scope),
                modifier: Some(modifier),
            };
            Ok(())
        },
    )
    .unwrap();
    b.add_checked_system(
        SystemDescriptor::new("values.change")
            .writes(VALUES)
            .reads(HANDLES),
        |world, context| {
            let handles = world.resource::<Handles>()?.unwrap().clone();
            let value = handles.value.as_ref().unwrap();
            match context.tick {
                0 => {
                    world.set_scalar_base(value, 5.)?;
                    assert_eq!(world.scalar_value(value)?.unwrap().resolved, 9.);
                    assert_eq!(world.resolved_scalar_value(value)?, Some(9.));
                    // Ordinary admission errors remain recoverable when ignored.
                    assert!(world.set_scalar_base(value, 101.).is_err());
                }
                1 => {
                    assert!(world.remove_value_modifier(handles.modifier.as_ref().unwrap())?);
                    world.set_scalar_base(value, 6.)?;
                    assert_eq!(world.scalar_value(value)?.unwrap().resolved, 6.);
                }
                _ => {
                    assert!(world.remove_scalar_value(value)?);
                    assert!(world.scalar_value(value)?.is_none());
                    assert!(world.resolved_scalar_value(value)?.is_none());
                }
            }
            Ok(())
        },
    )
    .unwrap();
    let mut engine = b.build(scene(), 11).unwrap();
    engine.advance(2, Default::default()).unwrap();
    let value = engine
        .world()
        .resource::<Handles>()
        .unwrap()
        .value
        .as_ref()
        .unwrap()
        .clone();
    assert_eq!(observe(&engine, &value).base, 6.);
    let mut restored = engine
        .restored_candidate(engine.checkpoint().unwrap())
        .unwrap();
    engine.step(Default::default()).unwrap();
    restored.step(Default::default()).unwrap();
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
    assert!(engine.world().scalar_value(&value).unwrap().is_none());
}
#[test]
fn ignored_checked_read_write_scope_and_entity_denials_latch_before_mutation() {
    use engine_core::system_access::CheckedSystemFn;
    let cases: Vec<(SystemDescriptor, CheckedSystemFn, &str)> = vec![
        (
            SystemDescriptor::new("values.no_read").reads(HANDLES),
            |world, _| {
                let handles = world.resource::<Handles>()?.unwrap().clone();
                let _ = world.scalar_value(handles.value.as_ref().unwrap());
                Ok(())
            },
            "undeclared read of $values",
        ),
        (
            SystemDescriptor::new("values.no_write")
                .reads(HANDLES)
                .reads(VALUES),
            |world, _| {
                let handles = world.resource::<Handles>()?.unwrap().clone();
                let _ = world.set_scalar_base(handles.value.as_ref().unwrap(), 8.);
                let _ = world.remove_scalar_value(handles.value.as_ref().unwrap());
                let _ = world.remove_value_modifier(handles.modifier.as_ref().unwrap());
                Ok(())
            },
            "undeclared write of $values",
        ),
        (
            SystemDescriptor::new("values.no_scope")
                .reads(HANDLES)
                .reads(ENTITIES)
                .writes(VALUES),
            |world, _| {
                let handles = world.resource::<Handles>()?.unwrap().clone();
                let _ = world.add_scoped_value_modifier(
                    handles.value.as_ref().unwrap(),
                    handles.scope.as_ref().unwrap(),
                    ScalarModifier::Add { amount: 1. },
                );
                Ok(())
            },
            "undeclared read of $scopes",
        ),
        (
            SystemDescriptor::new("values.no_entity")
                .reads(HANDLES)
                .reads(SCOPES)
                .writes(VALUES),
            |world, _| {
                let handles = world.resource::<Handles>()?.unwrap().clone();
                let _ = world.add_scoped_value_modifier(
                    handles.value.as_ref().unwrap(),
                    handles.scope.as_ref().unwrap(),
                    ScalarModifier::Add { amount: 1. },
                );
                Ok(())
            },
            "undeclared read of $entities",
        ),
        (
            SystemDescriptor::new("values.create_no_entity")
                .reads(HANDLES)
                .writes(VALUES),
            |world, _| {
                let handles = world.resource::<Handles>()?.unwrap().clone();
                let _ = world
                    .create_scalar_value::<Scalar>(handles.value.as_ref().unwrap().owner(), 1.);
                Ok(())
            },
            "undeclared read of $entities",
        ),
        (
            SystemDescriptor::new("values.raw_name_is_not_capability")
                .reads(HANDLES)
                .writes(VALUE_MODIFIERS),
            |world, _| {
                let handles = world.resource::<Handles>()?.unwrap().clone();
                let _ = world.set_scalar_base(handles.value.as_ref().unwrap(), 8.);
                Ok(())
            },
            "undeclared write of $values",
        ),
    ];
    for (descriptor, callback, expected) in cases {
        let mut b = checked_builder();
        b.add_checked_system(descriptor, callback).unwrap();
        let mut engine = b.build(scene(), 12).unwrap();
        install_handles(&mut engine);
        let before = engine.world().resource_json(VALUE_MODIFIERS).unwrap();
        let error = engine.step(Default::default()).unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert_eq!(
            engine.world().resource_json(VALUE_MODIFIERS).unwrap(),
            before
        );
        assert!(engine.checkpoint().is_err());
    }
}
#[test]
fn checked_scope_write_can_cancel_contributions_without_granting_value_access() {
    let mut b = checked_builder();
    b.add_checked_system(
        SystemDescriptor::new("values.scope_cancel")
            .writes(SCOPES)
            .reads(HANDLES),
        |world, _| {
            let scope = world
                .resource::<Handles>()?
                .unwrap()
                .scope
                .as_ref()
                .unwrap()
                .clone();
            assert!(world.cancel_scope(&scope)?);
            Ok(())
        },
    )
    .unwrap();
    let mut engine = b.build(scene(), 13).unwrap();
    install_handles(&mut engine);
    let value = engine
        .world()
        .resource::<Handles>()
        .unwrap()
        .value
        .as_ref()
        .unwrap()
        .clone();
    assert_eq!(observe(&engine, &value).resolved, 5.);
    engine.step(Default::default()).unwrap();
    assert_eq!(observe(&engine, &value).resolved, 4.);
}
#[test]
fn checked_value_declarations_require_the_plugin_before_any_callback() {
    let mut b = EngineBuilder::new();
    b.add_checked_startup_system(
        SystemDescriptor::new("values.missing_plugin").reads(VALUES),
        |_, _| panic!("invalid capability declaration must reject before startup"),
    )
    .unwrap();
    assert!(b.build(scene(), 14).is_err());
    let mut b = EngineBuilder::new();
    assert!(b.add_plugin(ValueModifiersPlugin).is_err());
}
