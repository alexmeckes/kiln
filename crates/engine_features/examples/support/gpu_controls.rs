//! Small shared composition proof: behaviors start a moving, sounding GPU effect.
use engine_core::{Engine, EngineBuilder, InputState, Transform};
use engine_features::gpu_particles::*;
use engine_features::{
    AudioMixerState, BehaviorState, FeaturesPlugin, SequenceSeekCues, SequenceState,
};
use engine_model::Scene;
use serde_json::{Value, json};
pub const OWNER: &str = "f8100000-0000-4000-8000-000000000001";
pub const EFFECT: &str = "f8100000-0000-4000-8000-000000000002";
pub const MIXER: &str = "f8100000-0000-4000-8000-000000000003";
pub const BEHAVIOR: &str = "f8100000-0000-4000-8000-000000000004";
pub const AMBIENT: &str = "f8100000-0000-4000-8000-000000000005";
pub fn cue(tick: u32, control: GpuParticleControl) -> Value {
    json!({"tick":tick,"action":{"kind":"gpu_particles","entity_id":EFFECT,"control":control}})
}
pub fn scene() -> Scene {
    let source = json!({
        "count":32, "lifetime_ticks":8, "seed":42,
        "position_extent":[0.2,0.2,0],
        "velocity_min":[0,0,0], "velocity_max":[0,0,0], "acceleration":[0,0,0],
        "size":0.5, "color":[1,0.3,0.05,0.8],
        "emission":{"space":"world","autoplay":false}
    });
    let mut ambient = source.clone();
    ambient["emission"]["autoplay"] = json!(true);
    ambient["emission"]["burst"] = json!(1);
    let sequence = json!({
        "duration_ticks":12, "autoplay":false,
        "tracks":[{
            "target":{"entity_id":EFFECT,"property":"transform.translation"},
            "keys":[
                {"tick":0,"value":{"type":"vec3","value":[-1.5,0,0]}},
                {"tick":12,"value":{"type":"vec3","value":[1.5,0,0]}}
            ]
        }],
        "cues":[
            cue(3,GpuParticleControl::Burst{count:4}),
            {"tick":3,"action":{"kind":"audio","entity_id":MIXER,"cue":"ping"}},
            cue(6,GpuParticleControl::Drain),
            cue(10,GpuParticleControl::Burst{count:2}),
            cue(12,GpuParticleControl::Stop)
        ]
    });
    let behavior = json!({
        "initial":"active",
        "bindings":[{"name":"effect","entity_id":EFFECT},{"name":"timeline","entity_id":OWNER}],
        "states":[
            {
                "name":"active",
                "enter":[
                    {"capability":"gpu_particles.restart","target":"effect"},
                    {"capability":"gpu_particles.burst","target":"effect","arguments":{
                        "count":{"kind":"literal","value":{"type":"integer","value":2}}
                    }},
                    {"capability":"sequence.play","target":"timeline"}
                ],
                "transitions":[{"to":"draining","trigger":{
                    "kind":"after","ticks":{"kind":"literal","value":{"type":"integer","value":6}}
                }}]
            },
            {
                "name":"draining",
                "enter":[{"capability":"gpu_particles.drain","target":"effect"}],
                "transitions":[{
                    "to":"complete", "trigger":{"kind":"always"},
                    "conditions":[
                        {"capability":"sequence.playing","target":"timeline","arguments":{
                            "value":{"kind":"literal","value":{"type":"bool","value":false}}
                        }},
                        {"capability":"gpu_particles.finished","target":"effect"}
                    ]
                }]
            },
            {"name":"complete","enter":[{"capability":"gpu_particles.stop","target":"effect"}]}
        ]
    });
    // This fixture proves mixer requests/receipts, not physical audio playback.
    let mixer = json!({
        "buses":{"master":{}},
        "cues":{"ping":{"bus":"master","variants":[{"asset":"a".repeat(64),"duration_ticks":10}]}}
    });
    serde_json::from_value(json!({
        "schema_version":1,
        "id":"f8100000-0000-4000-8000-000000000000",
        "label":"GPU sequence composition",
        "entities":{
            OWNER:{"label":"Effect sequence","components":{"engine.sequence@1":sequence}},
            EFFECT:{"label":"Moving GPU effect","components":{
                "engine.transform3d@1":Transform::default(),GPU_PARTICLE_EMITTER:source
            }},
            AMBIENT:{"label":"Unselected ambient effect","components":{
                "engine.transform3d@1":{"translation":[0,3,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
                GPU_PARTICLE_EMITTER:ambient
            }},
            MIXER:{"label":"Cue mixer","components":{"engine.audio_mixer@1":mixer}},
            BEHAVIOR:{"label":"Bound controls","components":{"engine.behavior@1":behavior}}
        }
    }))
    .expect("Static GPU control fixture")
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin)?;
    b.enable_player_controls("pause")?;
    Ok(b)
}
pub fn stream(run: &Engine) -> &GpuParticleStream {
    run.world()
        .get::<GpuParticleState>(EFFECT)
        .unwrap()
        .0
        .stream
        .as_ref()
        .unwrap()
}
pub fn observation(run: &Engine) -> Result<Value, String> {
    Ok(
        json!({"tick":run.tick(),"gpu":run.world().get::<GpuParticleState>(EFFECT),"ambient":run.world().get::<GpuParticleState>(AMBIENT),"sequence":run.world().get::<SequenceState>(OWNER),"audio":run.world().get::<AudioMixerState>(MIXER),"pose":run.world().get::<Transform>(EFFECT),"cues":engine_features::last_sequence_cues(run.world())}),
    )
}
fn require(ok: bool, message: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(message.into()) }
}
/// Complete-state evidence is compared byte-for-value between native and Wasm.
pub fn report() -> Result<Value, String> {
    let initial = scene();
    let mut run = builder()?.build(initial.clone(), 17)?;
    let entry = run.checkpoint()?;
    run.advance(3, InputState::default())?;
    require(
        stream(&run).next_serial == 6,
        "Behavior plus sequence did not emit exactly six particles",
    )?;
    require(
        run.world()
            .get::<AudioMixerState>(MIXER)
            .unwrap()
            .request_counter
            == 1,
        "Sequence sound must request once",
    )?;
    require(
        stream(&run).batches.last().unwrap().birth_frame.unwrap()[3][0] == -0.75,
        "Cue did not sample final animated pose",
    )?;
    let saved = run.checkpoint()?;
    let before = observation(&run)?;
    run.set_player_paused(true)?;
    run.advance(7, InputState::default())?;
    let paused = observation(&run)?;
    for key in ["gpu", "sequence", "audio", "pose"] {
        require(
            paused[key] == before[key],
            "Paused effect transport advanced",
        )?;
    }
    run.restore(saved.clone())?;
    run.advance(11, InputState::default())?;
    require(
        gpu_particles_finished(run.world(), EFFECT)?,
        "Effect did not finish",
    )?;
    require(
        run.world().get::<BehaviorState>(BEHAVIOR).unwrap().state == "complete",
        "Finished capability did not drive behavior",
    )?;
    let continued = run.checkpoint()?;
    run.restore(saved.clone())?;
    run.advance(11, InputState::default())?;
    require(
        run.checkpoint()? == continued,
        "GPU cue continuation diverged",
    )?;
    let mut from_entry = builder()?.build(initial.clone(), 17)?;
    from_entry.restore(entry.clone())?;
    from_entry.advance(14, InputState::default())?;
    require(
        from_entry.checkpoint()? == continued,
        "Entry restore duplicated GPU controls",
    )?;
    // Original live references block deletion. Retire owners first; retained
    // cue receipts are history and must not bind a later same-UUID incarnation.
    require(
        run.edited_candidate(|w| w.despawn(EFFECT).map(|_| ()))
            .is_err(),
        "Dangling GPU cue target admitted",
    )?;
    let mut removed = run.edited_candidate(|w| {
        w.despawn(BEHAVIOR)?;
        w.despawn(OWNER)?;
        w.despawn(EFFECT)?;
        Ok(())
    })?;
    let deleted = removed.checkpoint()?;
    removed.advance(2, InputState::default())?;
    let deletion_continued = removed.checkpoint()?;
    removed.restore(deleted.clone())?;
    removed.advance(2, InputState::default())?;
    require(
        removed.checkpoint()? == deletion_continued,
        "Deleted effect restore diverged",
    )?;
    let mut preview = engine_features::sequence_preview::preview_sequence(
        builder()?,
        initial.clone(),
        OWNER,
        3,
        17,
    )?;
    require(
        stream(&preview).next_serial == 4,
        "Preview ran behavior entry callbacks",
    )?;
    require(
        preview
            .world()
            .get::<GpuParticleState>(AMBIENT)
            .unwrap()
            .0
            .phase_tick
            == 0,
        "Preview advanced ambient GPU effect",
    )?;
    let preview_saved = preview.checkpoint()?;
    preview.advance(11, InputState::default())?;
    let preview_continued = preview.checkpoint()?;
    preview.restore(preview_saved.clone())?;
    preview.advance(11, InputState::default())?;
    require(
        preview.checkpoint()? == preview_continued,
        "Preview restoration reissued cues",
    )?;
    // Forward seeks queue requests, without GPU aging or intermediate births.
    let mut seek_scene = initial;
    seek_scene.entities.remove(BEHAVIOR);
    let mut seek = builder()?.build(seek_scene, 17)?;
    seek = seek.edited_candidate(|w| {
        engine_features::seek_sequence(w, OWNER, 4, SequenceSeekCues::DeliverForward)
    })?;
    require(
        stream(&seek).pending == [4] && stream(&seek).batches.is_empty(),
        "Seek invented birth history",
    )?;
    let pending = seek.checkpoint()?;
    seek.advance(1, InputState::default())?;
    let seek_born = seek.checkpoint()?;
    require(
        stream(&seek).batches[0].birth_frame.unwrap()[3][0] == -0.5,
        "Seek birth did not use final pose",
    )?;
    seek.restore(pending.clone())?;
    seek.advance(1, InputState::default())?;
    require(
        seek.checkpoint()? == seek_born,
        "Pending seek replay diverged",
    )?;
    Ok(
        json!({"entry":entry,"saved":saved,"continued":continued,"deleted":deleted,"deletion_continued":deletion_continued,"preview_saved":preview_saved,"preview_continued":preview_continued,"pending_seek":pending,"seek_born":seek_born}),
    )
}
