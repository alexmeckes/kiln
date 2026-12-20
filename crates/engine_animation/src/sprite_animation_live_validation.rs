//! Wire/roundtrip eligibility, separate from sprite animation semantics.
use super::*;

const SAFE_INTEGER: f64 = 9_007_199_254_740_991.;

fn vector<const N: usize>(value: &[f32; N]) -> bool {
    value
        .iter()
        .all(|number| number.is_finite() && f64::from(*number).abs() <= SAFE_INTEGER)
}

/// Derived, side-effect-free serde preserves every string, bool, u32 and finite
/// f32 here. Destructure all nested types so new fields require a fresh audit.
/// This does not validate clips, frame references, geometry or capacity. Those
/// checks retain their original place; public scenes/saves always encode fully.
pub(super) fn eligible(source: &SpriteAnimation) -> bool {
    let SpriteAnimation {
        frames,
        clips,
        initial_clip: _,
        autoplay: _,
    } = source;
    frames.values().all(|frame| {
        let SpriteAnimationFrame {
            uv_rect,
            pivot,
            size,
            flip_x: _,
            flip_y: _,
        } = frame;
        vector(uv_rect) && vector(pivot) && size.as_ref().is_none_or(vector)
    }) && clips.values().all(|clip| {
        let SpriteAnimationClip { frames, looped: _ } = clip;
        frames.iter().all(|step| {
            let SpriteAnimationStep {
                frame: _,
                duration_ticks,
                marker: _,
            } = step;
            f64::from(*duration_ticks) <= SAFE_INTEGER
        })
    })
}

pub(super) fn state_eligible(state: &SpriteAnimationState) -> bool {
    let SpriteAnimationState {
        source_hash: _,
        clip: _,
        position_ticks: _,
        cycles,
        playing: _,
        flip_x: _,
        flip_y: _,
    } = state;
    *cycles <= 9_007_199_254_740_991
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, Transform};
    use serde_json::Value;

    fn source() -> SpriteAnimation {
        serde_json::from_value(json!({
            "frames":{"one":{"uv_rect":[0.,0.,1.,1.],"pivot":[-0.,0.5],"size":[2.,3.],"flip_y":true}},
            "clips":{"idle":{"frames":[{"frame":"one","duration_ticks":2,"marker":"é雪"}],"looped":true}},
            "initial_clip":"idle","autoplay":false
        })).unwrap()
    }

    fn assert_roundtrip(source: &SpriteAnimation) {
        assert!(eligible(source));
        let encoded = serde_json::to_value(source).unwrap();
        let decoded: SpriteAnimation = serde_json::from_value(encoded).unwrap();
        assert_eq!(
            serde_json::to_vec(source).unwrap(),
            serde_json::to_vec(&decoded).unwrap()
        );
        assert_eq!(
            validate_sprite_animation(source),
            validate_sprite_animation(&decoded)
        );
    }

    #[test]
    fn finite_values_and_semantically_invalid_definitions_keep_exact_roundtrips() {
        let mut value = source();
        assert_roundtrip(&value);
        value.initial_clip = "missing".into();
        value.clips.get_mut("idle").unwrap().frames[0].duration_ticks = u32::MAX;
        assert_roundtrip(&value);
        assert!(validate_sprite_animation(&value).is_err());
        for number in [-0., 0., f32::from_bits(1), -f32::from_bits(1), 1., 1e12] {
            let frame = value.frames.get_mut("one").unwrap();
            frame.uv_rect = [number; 4];
            frame.pivot = [number; 2];
            frame.size = Some([number; 2]);
            assert_roundtrip(&value);
        }
        value.frames.clear();
        value.clips.clear();
        assert_roundtrip(&value);
    }

    #[test]
    fn unsafe_numeric_fields_fall_back_at_every_float_slot() {
        for index in 0..8 {
            for number in [
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::MAX,
                -f32::MAX,
            ] {
                let mut value = source();
                let frame = value.frames.get_mut("one").unwrap();
                match index {
                    0..=3 => frame.uv_rect[index] = number,
                    4..=5 => frame.pivot[index - 4] = number,
                    _ => frame.size.as_mut().unwrap()[index - 6] = number,
                }
                assert!(!eligible(&value), "slot {index}, number {number}");
            }
        }
    }

    #[test]
    fn discarded_projection_preserves_wire_failure_and_complete_scene_payload() {
        const ID: &str = "bc300000-0000-4000-8000-000000000001";
        let mut builder = EngineBuilder::new();
        crate::animation_observations::register(&mut builder).unwrap();
        crate::sprite_animation::register(&mut builder).unwrap();
        builder
            .add_startup_system(
                engine_core::SystemDescriptor::new("sprite.init"),
                crate::sprite_animation::initialize,
            )
            .unwrap();
        builder
            .add_system(
                engine_core::SystemDescriptor::new("features.sprite_animation"),
                crate::sprite_animation::update,
            )
            .unwrap();
        let scene = serde_json::from_value(json!({"schema_version":1,
            "id":"bc300000-0000-4000-8000-000000000000","label":"Projection",
            "entities":{ID:{"label":"Actor","components":{"engine.transform3d@1":Transform::default(),
                "engine.sprite@1":{"texture":"0".repeat(64),"size":[1.,1.]},SPRITE_ANIMATION:source()}}}
        })).unwrap();
        let run = builder.build(scene, 1).unwrap();
        run.edited_candidate(|world| {
            let original = world.scene()?;
            world.check_component_projection()?;
            assert_eq!(world.scene()?, original);
            assert!(original.entities[ID].components[SPRITE_ANIMATION].is_object());
            world
                .get_mut::<SpriteAnimation>(ID)
                .unwrap()
                .frames
                .get_mut("one")
                .unwrap()
                .pivot[0] = f32::MAX;
            assert_eq!(
                world.check_component_projection().unwrap_err(),
                world.scene().unwrap_err()
            );
            Err("probe complete".into())
        })
        .err()
        .expect("probe rejects publication");
    }

    #[test]
    fn every_nested_number_is_wire_safe_when_eligible() {
        fn safe(value: &Value) -> bool {
            match value {
                Value::Number(number) => number
                    .as_f64()
                    .is_some_and(|n| n.is_finite() && n.abs() <= SAFE_INTEGER),
                Value::Array(values) => values.iter().all(safe),
                Value::Object(values) => values.values().all(safe),
                _ => true,
            }
        }
        assert!(safe(&serde_json::to_value(source()).unwrap()));
    }
}
