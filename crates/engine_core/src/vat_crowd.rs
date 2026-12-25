//! Typed presentation input for GPU Vertex Animation Texture (VAT) instanced crowds.
use crate::Component;
use serde::{Deserialize, Serialize};

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VatCrowd(pub engine_model::vat_crowd::VatCrowd);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EngineBuilder, InputState, TickContext};
    use engine_model::Scene;
    use engine_model::vat_crowd::{VAT_CROWD, VatCrowdEntry};
    use serde_json::json;

    const E_CROWD: &str = "00000000-0000-4000-8000-000000000301";
    const E_MOVER: &str = "00000000-0000-4000-8000-000000000302";

    fn sample_scene() -> Scene {
        let atlas_hash = "b".repeat(64);
        Scene::from_json(
            &json!({
                "schema_version": 1,
                "id": "00000000-0000-4000-8000-000000000300",
                "label": "vat-crowd-core-test",
                "entities": {
                    E_CROWD: {
                        "label": "crowd",
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": {
                                "translation": [0.0, 0.0, 0.0],
                                "rotation": [0.0, 0.0, 0.0, 1.0],
                                "scale": [1.0, 1.0, 1.0]
                            },
                            VAT_CROWD: {
                                "atlas_asset": atlas_hash,
                                "instances": [
                                    {
                                        "translation": [1.0, 0.0, 2.0],
                                        "clip_index": 0,
                                        "phase": 0.25,
                                        "speed": 1.0,
                                        "tint": [1.0, 0.8, 0.6, 1.0],
                                        "visible": true
                                    },
                                    {
                                        "translation": [-1.0, 0.0, 3.0],
                                        "clip_index": 1,
                                        "phase": 0.75,
                                        "visible": true
                                    }
                                ]
                            }
                        }
                    },
                    E_MOVER: {
                        "label": "mover",
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": {
                                "translation": [0.0, 1.0, 0.0],
                                "rotation": [0.0, 0.0, 0.0, 1.0],
                                "scale": [1.0, 1.0, 1.0]
                            }
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap()
    }

    #[test]
    fn vat_crowd_registers_validates_hashes_and_projects_presentation() {
        fn advance_phase(world: &mut crate::EngineWorld, ctx: &TickContext) -> Result<(), String> {
            if let Some(crowd) = world.get_mut::<VatCrowd>(E_CROWD) {
                crowd.0.instances[0].phase = (((ctx.tick + 1) % 60) as f32) / 60.0;
            }
            Ok(())
        }

        let mut builder = EngineBuilder::new();
        builder
            .add_system(
                crate::SystemDescriptor::new("test.advance_vat_crowd@1").writes(VAT_CROWD),
                advance_phase,
            )
            .unwrap();
        let mut engine = builder.build(sample_scene(), 42).unwrap();

        let hash_0 = engine.state_hash().unwrap();
        let row_0 = engine
            .presentation_ref()
            .iter()
            .find(|r| r.id == E_CROWD)
            .unwrap()
            .vat_crowd
            .as_deref()
            .expect("RenderEntity must carry vat_crowd")
            .clone();
        assert_eq!(row_0.instances.len(), 2);
        assert_eq!(row_0.instances[0].phase, 0.25);

        engine.step(InputState::default()).unwrap();
        let hash_1 = engine.state_hash().unwrap();
        assert_ne!(
            hash_0, hash_1,
            "mutating vat_crowd must update canonical_hash"
        );

        let row_1 = engine
            .presentation_ref()
            .iter()
            .find(|r| r.id == E_CROWD)
            .unwrap()
            .vat_crowd
            .as_deref()
            .unwrap();
        assert!((row_1.instances[0].phase - (1.0 / 60.0)).abs() < 1e-6);

        // Deterministic replay produces bit-identical hash.
        let mut builder_b = EngineBuilder::new();
        builder_b
            .add_system(
                crate::SystemDescriptor::new("test.advance_vat_crowd@1").writes(VAT_CROWD),
                advance_phase,
            )
            .unwrap();
        let mut engine_b = builder_b.build(sample_scene(), 42).unwrap();
        engine_b.step(InputState::default()).unwrap();
        assert_eq!(engine_b.state_hash().unwrap(), hash_1);

        // Invalid mutation (e.g. non-unit quaternion) is rejected cleanly by step validation.
        fn corrupt_crowd(world: &mut crate::EngineWorld, _ctx: &TickContext) -> Result<(), String> {
            if let Some(crowd) = world.get_mut::<VatCrowd>(E_CROWD) {
                crowd.0.instances.push(VatCrowdEntry {
                    rotation: [0.0, 0.0, 0.0, 0.0],
                    ..VatCrowdEntry::default()
                });
            }
            Ok(())
        }
        let mut bad_builder = EngineBuilder::new();
        bad_builder
            .add_system(
                crate::SystemDescriptor::new("test.corrupt_vat@1").writes(VAT_CROWD),
                corrupt_crowd,
            )
            .unwrap();
        let mut bad_engine = bad_builder.build(sample_scene(), 7).unwrap();
        assert!(bad_engine.step(InputState::default()).is_err());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn unchanged_vat_crowd_steady_state_step_is_zero_alloc() {
        use crate::entity_lifecycle::staging_bench::count_thread_allocs;
        use crate::{PresentationMode, ValidationPolicy};

        fn move_other(world: &mut crate::EngineWorld, ctx: &TickContext) -> Result<(), String> {
            if let Some(t) = world.get_mut::<crate::Transform>(E_MOVER) {
                t.translation[0] = (ctx.tick % 100) as f32 * 0.1;
            }
            Ok(())
        }

        let mut builder = EngineBuilder::new();
        builder
            .add_system(
                crate::SystemDescriptor::new("test.move_other@1").writes("engine.transform3d@1"),
                move_other,
            )
            .unwrap();
        let mut engine = builder.build(sample_scene(), 11).unwrap();
        engine
            .set_validation_policy(ValidationPolicy::Periodic { every: 300 })
            .unwrap();

        let mut input = InputState::default();
        // Verify in-place presentation row refresh & clone for VatCrowd allocate 0 bytes.
        let mut slots = engine.presentation_ref().to_vec();
        let mut clones = slots.clone();
        for (slot, (id, meta)) in slots.iter_mut().zip(&engine.world.entities) {
            engine
                .world
                .update_presentation_row_in_place(id, meta, slot)
                .unwrap();
        }
        for (dst, src) in clones.iter_mut().zip(&slots) {
            crate::world_presentation::clone_render_entity_in_place(dst, src);
        }
        if let Some(crowd) = engine.world.get_mut::<VatCrowd>(E_CROWD) {
            crowd.0.instances[0].phase = 0.5;
        }
        let (pres_res, pres_allocs, pres_bytes) = count_thread_allocs(|| {
            for (slot, (id, meta)) in slots.iter_mut().zip(&engine.world.entities) {
                engine
                    .world
                    .update_presentation_row_in_place(id, meta, slot)?;
            }
            for (dst, src) in clones.iter_mut().zip(&slots) {
                crate::world_presentation::clone_render_entity_in_place(dst, src);
            }
            Ok::<(), String>(())
        });
        pres_res.unwrap();
        assert_eq!(
            pres_allocs, 0,
            "in-place VatCrowd presentation refresh/clone must allocate 0 bytes (saw {pres_allocs} allocs, {pres_bytes} bytes)"
        );

        // Verify steady-state step_reusing_input with unchanged VatCrowd allocates 0 bytes.
        engine.set_presentation_mode(PresentationMode::Disabled);
        for _ in 0..4 {
            engine.step_reusing_input(&mut input).unwrap();
        }
        let (step_res, total_allocs, total_bytes) = count_thread_allocs(|| {
            for _ in 0..8 {
                engine.step_reusing_input(&mut input)?;
            }
            Ok::<(), String>(())
        });
        step_res.unwrap();
        assert_eq!(
            total_allocs, 0,
            "steady-state steps with unchanged VatCrowd entity must allocate 0 bytes (saw {total_allocs} allocs, {total_bytes} bytes)"
        );
    }
}
