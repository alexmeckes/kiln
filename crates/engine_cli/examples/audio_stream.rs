//! Codec and persistent-world tape for the small audio streaming browser proof.
use engine_core::InputState;
use engine_runtime::session::{WorldBundle, WorldSession};
use serde::Serialize;
#[derive(Serialize)]
struct Report {
    metadata: engine_assets::audio::AudioInfo,
    pcm: Vec<u32>,
    final_state: engine_runtime::session::SessionSnapshot,
    continued: engine_runtime::session::SessionSnapshot,
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bytes = include_bytes!("../../../scripts/fixtures/audio-stream/tone.flac");
    let (metadata, pcm) = engine_assets::audio::decode_flac(bytes).map_err(|e| e.message)?;
    let bundle = WorldBundle::from_json(include_str!(
        "../../../scripts/fixtures/audio-stream/world.json"
    ))?;
    let mut session = WorldSession::new(bundle.clone(), 17)?;
    for _ in 0..30 {
        session.step(InputState::default())?;
    }
    for edge in [5, 6, 5, 6] {
        session.prepare_transition(
            &format!("ad000000-0000-4000-8000-{edge:012}"),
            session.status().epoch,
        )?;
        session.activate_pending()?;
        session.step(InputState::default())?;
    }
    let final_state = session.snapshot()?;
    let mut restored = WorldSession::from_save(bundle, session.save_game("audio")?)?;
    for _ in 0..7 {
        restored.step(InputState::default())?;
        session.step(InputState::default())?;
    }
    assert_eq!(restored.snapshot()?, session.snapshot()?);
    println!(
        "{}",
        serde_json::to_string(&Report {
            metadata,
            pcm: pcm.into_iter().map(f32::to_bits).collect(),
            final_state,
            continued: session.snapshot()?
        })?
    );
    Ok(())
}
