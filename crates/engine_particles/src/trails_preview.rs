use super::*;
use engine_core::{
    Engine, EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext, Transform,
};
use engine_model::{EntityDef, Scene};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TrailPreviewKey {
    /// Completed preview tick, 0..600. Key zero establishes the initial pose.
    pub tick: u32,
    pub local_translation: [f32; 3],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TrailPreviewMotion {
    pub keys: Vec<TrailPreviewKey>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct TrailPreviewRequest {
    pub ticks: u32,
    pub motion: Option<TrailPreviewMotion>,
    pub break_ticks: Vec<u32>,
}
impl Default for TrailPreviewRequest {
    fn default() -> Self {
        Self {
            ticks: 60,
            motion: None,
            break_ticks: Vec::new(),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TrailPreview {
    /// Detached scene with only required transform ancestries and this emitter.
    pub scene: Scene,
    /// Motion is a preview stimulus, never included in persistent authoring ops.
    pub request: TrailPreviewRequest,
    pub emitter: String,
    pub state: TrailState,
    pub strips: Vec<TrailRenderStrip>,
    pub peak_points: u32,
    pub peak_strips: u32,
    pub sampled_target: String,
    pub preview_identity: String,
}
#[derive(Clone, Serialize, Deserialize)]
struct PreviewStimulus {
    emitter: String,
    target: String,
    request: TrailPreviewRequest,
}
/// Reusable isolated runtime for exact save/restore proof of preview motion.
/// Rebuild from the same original scene/emitter/request to restore its checkpoint.
pub struct TrailPreviewRun {
    pub engine: Engine,
    pub scene: Scene,
    pub sampled_target: String,
    pub preview_identity: String,
}
fn validate_request(request: &TrailPreviewRequest) -> Result<(), String> {
    if request.ticks > 600
        || request.break_ticks.len() > 64
        || request
            .break_ticks
            .iter()
            .any(|tick| *tick == 0 || *tick > 600)
        || request
            .break_ticks
            .windows(2)
            .any(|pair| pair[0] >= pair[1])
    {
        return Err("Trail preview requires 0..600 ticks and at most 64 sorted distinct break ticks in 1..600".into());
    }
    if let Some(motion) = &request.motion
        && (motion.keys.is_empty()
            || motion.keys.len() > 64
            || motion.keys[0].tick != 0
            || motion
                .keys
                .iter()
                .any(|key| key.tick > 600 || !validation::bounded(&key.local_translation, 100000.))
            || motion
                .keys
                .windows(2)
                .any(|pair| pair[0].tick >= pair[1].tick))
    {
        return Err("Trail preview motion requires 1..64 sorted keys starting at zero, ticks 0..600 and finite translations within 100000".into());
    }
    Ok(())
}
fn validate_stimulus(stimulus: &PreviewStimulus) -> Result<(), String> {
    validate_request(&stimulus.request)
}
fn stimulus_name(stimulus: &PreviewStimulus) -> Result<String, String> {
    Ok(format!(
        "engine.trail_preview_stimulus.{}@1",
        engine_core::canonical_hash(stimulus)?
    ))
}
fn validate_preview_world(world: &EngineWorld) -> Result<(), String> {
    let stimulus = world
        .resource::<PreviewStimulus>()
        .ok_or("Trail preview stimulus is missing")?;
    validate_stimulus(stimulus)?;
    // The resource registration name is immutable catalog data. A forged request
    // cannot rename that binding by rewriting checkpoint fields and checksum.
    world.resource_json(&stimulus_name(stimulus)?)?;
    Ok(())
}
fn motion_at(motion: &TrailPreviewMotion, tick: u32) -> [f32; 3] {
    let Some(next) = motion.keys.iter().position(|key| key.tick >= tick) else {
        return motion.keys.last().unwrap().local_translation;
    };
    if next == 0 {
        return motion.keys[0].local_translation;
    }
    let (a, b) = (&motion.keys[next - 1], &motion.keys[next]);
    let blend = (tick - a.tick) as f32 / (b.tick - a.tick) as f32;
    std::array::from_fn(|axis| {
        a.local_translation[axis] + (b.local_translation[axis] - a.local_translation[axis]) * blend
    })
}
fn stimulate(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    validate_preview_world(world)?;
    let stimulus = world
        .resource::<PreviewStimulus>()
        .ok_or("Trail preview stimulus is missing")?
        .clone();
    let tick = u32::try_from(world.tick() + 1).map_err(|_| "Trail preview tick exhausted")?;
    if let Some(motion) = stimulus.request.motion {
        let mut transform = world
            .get::<Transform>(&stimulus.target)
            .ok_or("Trail preview target transform is missing")?
            .clone();
        transform.translation = motion_at(&motion, tick);
        world.insert(&stimulus.target, transform)?;
    }
    if stimulus.request.break_ticks.binary_search(&tick).is_ok() {
        break_trail(world, &stimulus.emitter)?;
    }
    Ok(())
}
/// Run a fixed-tick, game-callback-free preview. The caller validates the complete
/// selected application/assets before isolation; this validates the detached run.
pub fn build_trail_preview(
    scene: &Scene,
    emitter: &str,
    request: &TrailPreviewRequest,
) -> Result<TrailPreviewRun, String> {
    validate_request(request)?;
    if scene.entities.len() > engine_model::MAX_ENTITIES {
        return Err("Trail preview source exceeds scene entity bound".into());
    }
    let entity = scene
        .entities
        .get(emitter)
        .ok_or("Trail preview emitter does not exist")?;
    if entity.components.contains_key("engine.surface@1") {
        return Err("Detached trail preview cannot render an owner surface program; use complete-scene effects preview".into());
    }
    let mut source: TrailEmitter = serde_json::from_value(
        entity
            .components
            .get(TRAIL_EMITTER)
            .ok_or("Preview target has no trail emitter")?
            .clone(),
    )
    .map_err(|error| error.to_string())?;
    validate_trail_emitter(&source)?;
    source.autoplay = true;
    let target = source
        .sample_target
        .clone()
        .unwrap_or_else(|| emitter.into());
    if request.motion.is_some() && source.space == TrailSpace::Local && target == emitter {
        return Err("Moving local trail preview requires a distinct sample_target; owner motion alone produces no relative trail".into());
    }
    let mut entities = BTreeMap::new();
    for start in [emitter, target.as_str()] {
        let mut seen = BTreeSet::new();
        let mut cursor = Some(start.to_owned());
        while let Some(id) = cursor {
            if !seen.insert(id.clone()) {
                return Err("Trail preview ancestry contains a cycle".into());
            }
            let original = scene
                .entities
                .get(&id)
                .ok_or("Trail preview target/ancestor is missing")?;
            let mut components = BTreeMap::new();
            if let Some(transform) = original.components.get("engine.transform3d@1") {
                components.insert("engine.transform3d@1".into(), transform.clone());
            }
            if id == emitter {
                components.insert(
                    TRAIL_EMITTER.into(),
                    serde_json::to_value(&source).map_err(|error| error.to_string())?,
                );
            }
            entities.insert(
                id,
                EntityDef {
                    label: original.label.clone(),
                    parent: original.parent.clone(),
                    components,
                },
            );
            cursor = original.parent.clone();
        }
    }
    if let Some(motion) = &request.motion {
        let target_entity = entities
            .get_mut(&target)
            .ok_or("Trail preview target is missing")?;
        let mut transform: Transform = serde_json::from_value(
            target_entity
                .components
                .get("engine.transform3d@1")
                .ok_or("Trail preview target requires Transform")?
                .clone(),
        )
        .map_err(|error| error.to_string())?;
        transform.translation = motion.keys[0].local_translation;
        target_entity.components.insert(
            "engine.transform3d@1".into(),
            serde_json::to_value(transform).map_err(|error| error.to_string())?,
        );
    }
    let isolated = Scene {
        schema_version: scene.schema_version,
        id: scene.id.clone(),
        label: "Trail preview".into(),
        entities,
    };
    let preview_identity =
        engine_core::canonical_hash(&("engine-trail-preview-v1", &isolated, emitter, request))?;
    let mut builder = EngineBuilder::new();
    builder.add_plugin(crate::ParticlesPlugin)?;
    builder.set_application_identity(&preview_identity)?;
    let stimulus = PreviewStimulus {
        emitter: emitter.into(),
        target: target.clone(),
        request: request.clone(),
    };
    builder.register_resource(&stimulus_name(&stimulus)?, stimulus, validate_stimulus)?;
    builder.add_restore_validator(validate_preview_world);
    builder.add_system(
        SystemDescriptor::new("trails_preview.motion@1")
            .before("features.trails")
            .writes("engine.transform3d@1")
            .writes(TRAIL_STATE),
        stimulate,
    )?;
    Ok(TrailPreviewRun {
        engine: builder.build(isolated.clone(), 0)?,
        scene: isolated,
        sampled_target: target,
        preview_identity,
    })
}
pub fn preview_trails(
    scene: &Scene,
    emitter: &str,
    request: &TrailPreviewRequest,
) -> Result<TrailPreview, String> {
    let TrailPreviewRun {
        mut engine,
        scene,
        sampled_target,
        preview_identity,
    } = build_trail_preview(scene, emitter, request)?;
    let (mut peak_points, mut peak_strips) = (0, 0);
    for _ in 0..request.ticks {
        engine.step(InputState::default())?;
        peak_points = peak_points.max(
            engine
                .world()
                .get::<TrailState>(emitter)
                .unwrap()
                .points
                .len() as u32,
        );
        peak_strips = peak_strips.max(extract_trails(engine.world())?.len() as u32);
    }
    Ok(TrailPreview {
        scene,
        request: request.clone(),
        emitter: emitter.into(),
        state: engine.world().get::<TrailState>(emitter).unwrap().clone(),
        strips: extract_trails(engine.world())?,
        peak_points,
        peak_strips,
        sampled_target,
        preview_identity,
    })
}
