//! CONT-5: the engine's scoped presentation modifiers publish the same bytes as the legacy
//! full pass (`PresentationMode::PerTick`, which runs every modifier over every row at every
//! step). Sprite and tile animation are `RowLocal`, chunked animation is `Rows`.
#[allow(dead_code)]
#[path = "../examples/support/chunked_tiles_source.rs"]
mod chunks;
#[allow(dead_code)]
#[path = "../examples/support/sprite_animation.rs"]
mod sprites;
#[allow(dead_code)]
#[path = "../examples/support/tile_animation.rs"]
mod tiles;
use engine_core::{
    Engine, EngineBuilder, EngineWorld, InputState, PresentationMode, canonical_hash,
};
use engine_features::*;
use engine_model::Scene;

fn pair(builder: EngineBuilder, scene: Scene) -> (Engine, Engine) {
    let dirty = builder.clone().build(scene.clone(), 7).unwrap();
    let mut legacy = builder.build(scene, 7).unwrap();
    legacy.set_presentation_mode(PresentationMode::PerTick);
    assert_eq!(dirty.presentation_mode(), PresentationMode::DirtyRows);
    assert_eq!(dirty.catalog_hash(), legacy.catalog_hash());
    (dirty, legacy)
}
fn step(dirty: &mut Engine, legacy: &mut Engine, input: InputState, label: &str) {
    assert_eq!(dirty.step(input.clone()), legacy.step(input), "{label}");
    assert_eq!(
        canonical_hash(&dirty.presentation_ref()).unwrap(),
        canonical_hash(&legacy.presentation_ref()).unwrap(),
        "{label} at tick {}",
        legacy.tick()
    );
}
fn edit(
    dirty: &mut Engine,
    legacy: &mut Engine,
    change: impl Fn(&mut EngineWorld) -> Result<(), String>,
) {
    *dirty = dirty.edited_candidate(&change).unwrap();
    *legacy = legacy.edited_candidate(&change).unwrap();
    assert_eq!(dirty.presentation_ref(), legacy.presentation_ref());
}

#[test]
fn sprite_tile_and_chunk_scopes_match_the_legacy_pass() {
    // Sprite animation: clips, flips (an XOR in the modifier), pause, seek and restart.
    let (mut dirty, mut legacy) = pair(sprites::builder().unwrap(), sprites::scene());
    let tape = [
        "", "walk", "", "flip", "", "pause", "seek", "play", "attack", "restart",
    ];
    for tick in 0..90 {
        let action = tape[tick % tape.len()];
        let input = if action.is_empty() {
            InputState::default()
        } else {
            sprites::input(action)
        };
        step(&mut dirty, &mut legacy, input, &format!("sprite {action}"));
    }
    assert!(dirty.presentation_receipt().dirty_rows_last_step < dirty.presentation_ref().len());

    // Tile animation: the shared map clock, controls and a source change.
    let (mut dirty, mut legacy) = pair(tiles::builder().unwrap(), tiles::scene());
    let tape = [
        "", "", "pause", "", "seek", "play", "", "restart", "adopt", "",
    ];
    for tick in 0..90 {
        let action = tape[tick % tape.len()];
        let input = if action.is_empty() {
            InputState::default()
        } else {
            tiles::input(action)
        };
        step(&mut dirty, &mut legacy, input, &format!("tiles {action}"));
    }

    // Chunked animation: chunk rows read their owner's clock and frame animations.
    let mut source = chunks::source();
    source.tileset.frame_animations = vec![TileFrameAnimation {
        base_frame: 14,
        clip: TileAnimationClip {
            frames: vec![
                TileAnimationStep {
                    frame: 14,
                    duration_ticks: 2,
                },
                TileAnimationStep {
                    frame: 1,
                    duration_ticks: 3,
                },
            ],
            looped: true,
        },
    }];
    let (mut dirty, mut legacy) = pair(chunks::builder(), chunks::scene(source));
    for round in 0..4 {
        for _ in 0..12 {
            step(&mut dirty, &mut legacy, InputState::default(), "chunks");
        }
        let center = [round % 2, 0];
        edit(&mut dirty, &mut legacy, |w| {
            request_chunk_center(w, chunks::OWNER, center)
        });
    }
    for _ in 0..12 {
        step(&mut dirty, &mut legacy, InputState::default(), "chunks");
    }
}
