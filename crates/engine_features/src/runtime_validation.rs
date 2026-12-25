//! Audited payload dependencies for the feature-owned scene validators.
use engine_core::EngineBuilder;
use engine_model::ComponentRegistry;
use std::collections::BTreeSet;

const SAFE_WIRE_U64: u64 = 9_007_199_254_740_991;

pub(crate) fn sprite_animation_state_runtime_eligible(state: &crate::SpriteAnimationState) -> bool {
    let crate::SpriteAnimationState {
        source_hash: _,
        clip: _,
        position_ticks: _,
        cycles,
        playing: _,
        flip_x: _,
        flip_y: _,
    } = state;
    *cycles <= SAFE_WIRE_U64
}

pub(crate) fn animation_observations_runtime_eligible(obs: &crate::AnimationObservations) -> bool {
    let crate::AnimationObservations { streams } = obs;
    streams.values().all(|stream| {
        let crate::AnimationObservationStream {
            source_hash: _,
            frames,
        } = stream;
        frames.iter().all(|frame| {
            let crate::AnimationObservationFrame {
                tick,
                occurrences: _,
            } = frame;
            *tick <= SAFE_WIRE_U64
        })
    })
}

pub(crate) fn scene_reads() -> BTreeSet<String> {
    scene_reads_cached().clone()
}

fn scene_reads_cached() -> &'static BTreeSet<String> {
    static READS: std::sync::OnceLock<BTreeSet<String>> = std::sync::OnceLock::new();
    READS.get_or_init(|| {
        // Build the engine-only catalog independently of the caller's plugin order.
        // A game/physics payload registered before features does not become an
        // implicit read. No runtime state or validation result is retained here.
        let core = EngineBuilder::new();
        let mut reads: BTreeSet<String> = core.model_registry().catalog()["components"]
            .as_object()
            .expect("The component catalog is an object")
            .keys()
            .cloned()
            .collect();
        // Every component installed by FeaturesTypesPlugin, including registrations
        // replacing an existing raw model descriptor. Keeping the complete owned
        // vocabulary is deliberately broader than individual callbacks require.
        reads.extend(
            [
                crate::animation_blend::ANIMATION_BLEND_GRAPH,
                crate::animation_blend::ANIMATION_BLEND_STATE,
                crate::animation_controller::ANIMATION_CONTROLLER,
                crate::animation_controller::ANIMATION_CONTROLLER_STATE,
                crate::animation_lod::ANIMATION_LOD,
                crate::animation_lod::ANIMATION_LOD_STATE,
                crate::animation_machine::ANIMATION_PARAMETERS,
                crate::animation_machine::ANIMATION_MACHINE,
                crate::animation_machine::ANIMATION_MACHINE_STATE,
                crate::audio_mixer::AUDIO_LISTENER,
                crate::audio_mixer::AUDIO_OCCLUDER,
                crate::audio_mixer::AUDIO_MIXER,
                crate::audio_mixer::AUDIO_MIXER_STATE,
                crate::audio_mixer::AUDIO_ROOM,
                crate::background::WORLD_BACKGROUND,
                crate::behavior::BEHAVIOR,
                crate::behavior::BEHAVIOR_STATE,
                crate::behavior::BEHAVIOR_REGIONS,
                crate::behavior::BEHAVIOR_REGIONS_STATE,
                crate::behavior::tree::BEHAVIOR_TREE,
                crate::behavior::tree::BEHAVIOR_TREE_STATE,
                crate::behavior_animation::observations::ANIMATION_OBSERVATIONS,
                crate::camera::FOLLOW_CAMERA,
                crate::camera::FOLLOW_CAMERA_STATE,
                crate::camera::CAMERA_OBSTRUCTION_STATE,
                crate::camera_shake2d::CAMERA_SHAKE2D,
                crate::camera_shake3d::CAMERA_SHAKE3D,
                crate::chunked_tiles::CHUNKED_LEVEL_MAP,
                crate::chunked_tiles::LEVEL_CHUNK,
                crate::chunked_tiles::CHUNK_STREAM_STATE,
                crate::foot_plant::FOOT_PLANT_SURFACE,
                crate::foot_plant::FOOT_PLANT,
                crate::foot_plant::FOOT_PLANT_STATE,
                crate::full_body_ik::FULL_BODY_IK,
                crate::full_body_ik::FULL_BODY_IK_STATE,
                crate::gpu_particles::GPU_PARTICLE_EMITTER,
                crate::gpu_particles::GPU_PARTICLE_STATE,
                crate::ik::TWO_BONE_IK,
                crate::ik::TWO_BONE_IK_STATE,
                crate::ANIMATION,
                crate::ANIMATION_STATE,
                crate::UI,
                crate::UI_STATE,
                crate::AUDIO_SOURCE,
                crate::AUDIO_STATE,
                crate::INPUT_MAP,
                crate::PREFAB_INSTANCE,
                crate::PREFAB_COMPOSITION,
                crate::GRID_MAP,
                crate::GRID_OCCUPANT,
                crate::morph_animation::MORPH_ANIMATION,
                crate::morph_animation::MORPH_ANIMATION_STATE,
                crate::motion_warp::MOTION_WARP,
                crate::motion_warp::MOTION_WARP_STATE,
                crate::navigation::NAVIGATION_MESH,
                crate::navigation2d::NAVIGATION_GRID2D,
                crate::particles::PARTICLE_EMITTER,
                crate::particles::PARTICLE_STATE,
                crate::paths::SPATIAL_PATH,
                crate::paths::PATH_FOLLOWER,
                crate::paths::PATH_FOLLOWER_STATE,
                crate::paths::transform::PATH_TRANSFORM,
                crate::perception::PERCEPTION,
                crate::perception::PERCEPTION_TARGET,
                crate::perception::PERCEPTION_STATE,
                crate::pose_constraints::JOINT_CONSTRAINT,
                crate::pose_constraints::JOINT_CONSTRAINT_STATE,
                crate::rig::RIG,
                crate::rig::JOINT,
                crate::rig::RIG_STATE,
                crate::root_motion::ROOT_MOTION,
                crate::root_motion::ROOT_MOTION_STATE,
                crate::scene_layers::SCENE_LAYERS,
                crate::scene_layers::SCENE_ORIGIN,
                crate::scene_layers::PERSISTENT_ENTITY,
                crate::sequence::SEQUENCE,
                crate::sequence::SEQUENCE_STATE,
                crate::sprite_animation::SPRITE_ANIMATION,
                crate::sprite_animation::SPRITE_ANIMATION_STATE,
                crate::terrain::stream::TERRAIN_STREAM,
                crate::terrain::stream::TERRAIN_STREAM_STATE,
                crate::terrain::stream::TERRAIN_CHUNK,
                crate::tile_animation::TILE_ANIMATION_STATE,
                crate::tiles::LEVEL_MAP,
                crate::trails::TRAIL_EMITTER,
                crate::trails::TRAIL_STATE,
                crate::transform_constraints::TRANSFORM_CONSTRAINT,
                crate::transform_constraints::TRANSFORM_CONSTRAINT_STATE,
                crate::ui_control::UI_CONTROL,
                crate::UI_BITMAP_FONT,
                crate::UI_GRID,
                crate::UI_MOTION,
                crate::ui_drag::UI_DRAG_SOURCE,
                crate::ui_drag::UI_DROP_TARGET,
                crate::ui_drag::UI_DRAG_SOURCE_STATE,
                crate::ui_focus::UI_FOCUS_SCOPE,
                crate::ui_layout::UI_LAYOUT,
                crate::ui_locale::UI_LOCALE,
                crate::ui_locale::UI_LOCALE_STATE,
                crate::ui_locale::UI_LOCALIZED,
                crate::ui_popup::UI_POPUP,
                crate::ui_progress::UI_PROGRESS,
                crate::ui_shaping::UI_FONT,
                crate::ui_text::UI_TEXT,
                crate::ui_visual::UI_IMAGE,
                crate::UI_MASK,
                crate::UI_VIEWPORT,
                crate::ui_visual::UI_THEME,
                crate::ui_visual::UI_STYLE,
                crate::ui_widgets::UI_WIDGET,
                crate::ui_widgets::UI_WIDGET_STATE,
                crate::ui_world_anchor::UI_WORLD_ANCHOR,
                crate::world::WORLD,
                crate::world_archive::WORLD_ARCHIVE,
                crate::world_layer_archive::WORLD_LAYER_ARCHIVE,
            ]
            .into_iter()
            .map(str::to_owned),
        );
        // Level-map projection compares these generated physics payloads. Other
        // cross-plugin physical authority checks only inspect component membership,
        // which is always complete even in the internal runtime projection.
        reads.extend(
            crate::tiles::LEVEL_DERIVED_COMPONENTS
                .into_iter()
                .map(str::to_owned),
        );
        reads
    })
}

const UI_TRIGGERS: &[&str] = &[
    crate::UI,
    crate::UI_STATE,
    crate::ui_layout::UI_LAYOUT,
    crate::UI_GRID,
    crate::ui_control::UI_CONTROL,
    crate::ui_text::UI_TEXT,
    crate::ui_visual::UI_IMAGE,
    crate::ui_visual::UI_STYLE,
    crate::ui_visual::UI_THEME,
    crate::UI_MASK,
    crate::UI_VIEWPORT,
    crate::ui_popup::UI_POPUP,
    crate::ui_progress::UI_PROGRESS,
    crate::UI_MOTION,
    crate::ui_world_anchor::UI_WORLD_ANCHOR,
    crate::ui_widgets::UI_WIDGET,
    crate::ui_widgets::UI_WIDGET_STATE,
    crate::ui_drag::UI_DRAG_SOURCE,
    crate::ui_drag::UI_DRAG_SOURCE_STATE,
    crate::ui_drag::UI_DROP_TARGET,
    crate::ui_focus::UI_FOCUS_SCOPE,
    crate::ui_locale::UI_LOCALE,
    crate::ui_locale::UI_LOCALE_STATE,
    crate::ui_locale::UI_LOCALIZED,
    crate::ui_shaping::UI_FONT,
    crate::UI_BITMAP_FONT,
];

const BLOCKED_PRESENT: &[&str] = &[
    // Capability and target admission can transitively call arbitrary
    // user code with &Scene. Include orphan states as well as owners.
    crate::behavior::BEHAVIOR,
    crate::behavior::BEHAVIOR_STATE,
    crate::behavior::tree::BEHAVIOR_TREE,
    crate::behavior::tree::BEHAVIOR_TREE_STATE,
    crate::sequence::SEQUENCE,
    crate::sequence::SEQUENCE_STATE,
    // Generated-content validators compare complete projections. A
    // withheld payload must never change their ownership diagnostics.
    crate::chunked_tiles::CHUNKED_LEVEL_MAP,
    crate::chunked_tiles::CHUNK_STREAM_STATE,
    crate::chunked_tiles::LEVEL_CHUNK,
    crate::terrain::stream::TERRAIN_STREAM,
    crate::terrain::stream::TERRAIN_STREAM_STATE,
    crate::terrain::stream::TERRAIN_CHUNK,
];

/// Declare fine-grained per-validator payload reads and presence triggers for
/// UI scene validators so a HUD element never forces full-scene JSON projection.
pub(crate) fn declare_ui_scene_validator_reads(
    registry: &mut ComponentRegistry,
    include_capacity: bool,
) -> Result<(), String> {
    if include_capacity {
        registry.declare_builtin_scene_validator_reads(
            "engine.ui.capacity@1",
            &[],
            &[],
            Some(&[crate::UI]),
        )?;
    }
    // `engine.ui_layout.scene@1` borrows live `UiElement`, `UiState`, `UiLayout`,
    // and `UiText` via `ValidationContext::runtime_component` (falling back to
    // JSON decode). Optional non-live UI components are requested only when
    // present. Popup and world-anchor helpers read layout from the raw scene.
    // Tooltip admission also reads each member's UiElement to reject actions.
    registry.declare_builtin_scene_validator_reads(
        "engine.ui_layout.scene@1",
        &[],
        &[
            (
                &[crate::ui_popup::UI_POPUP],
                &[
                    crate::ui_popup::UI_POPUP,
                    crate::ui_layout::UI_LAYOUT,
                    crate::UI,
                ],
            ),
            (
                &[crate::ui_world_anchor::UI_WORLD_ANCHOR],
                &[
                    crate::ui_world_anchor::UI_WORLD_ANCHOR,
                    crate::ui_layout::UI_LAYOUT,
                ],
            ),
            (
                &[crate::ui_progress::UI_PROGRESS],
                &[crate::ui_progress::UI_PROGRESS],
            ),
            (&[crate::UI_GRID], &[crate::UI_GRID]),
            (&[crate::ui_visual::UI_IMAGE], &[crate::ui_visual::UI_IMAGE]),
            (
                &[crate::ui_visual::UI_STYLE],
                &[crate::ui_visual::UI_STYLE, crate::ui_visual::UI_THEME],
            ),
            (
                &[crate::ui_widgets::UI_WIDGET],
                &[
                    crate::ui_widgets::UI_WIDGET,
                    crate::ui_widgets::UI_WIDGET_STATE,
                ],
            ),
            (
                &[crate::ui_widgets::UI_WIDGET_STATE],
                &[crate::ui_widgets::UI_WIDGET_STATE],
            ),
            (
                &[crate::ui_control::UI_CONTROL],
                &[crate::ui_control::UI_CONTROL],
            ),
            (
                &[crate::ui_drag::UI_DRAG_SOURCE],
                &[crate::ui_drag::UI_DRAG_SOURCE],
            ),
            (&[crate::UI_MOTION], &[crate::UI_MOTION]),
            (
                &[crate::ui_locale::UI_LOCALIZED],
                &[
                    crate::ui_locale::UI_LOCALIZED,
                    crate::ui_locale::UI_LOCALE,
                    crate::ui_locale::UI_LOCALE_STATE,
                ],
            ),
            (
                &[crate::UI_MASK],
                &[
                    crate::UI_MASK,
                    crate::ui_popup::UI_POPUP,
                    crate::ui_layout::UI_LAYOUT,
                ],
            ),
            (
                &[crate::UI_VIEWPORT],
                &[
                    crate::UI_VIEWPORT,
                    "engine.render_pipeline@1",
                    crate::ui_visual::UI_IMAGE,
                    crate::ui_widgets::UI_WIDGET,
                    crate::ui_visual::UI_STYLE,
                    crate::ui_progress::UI_PROGRESS,
                ],
            ),
            (
                &[crate::ui_text::UI_TEXT],
                &[crate::UI_BITMAP_FONT, crate::ui_shaping::UI_FONT],
            ),
        ],
        Some(UI_TRIGGERS),
    )?;
    registry.declare_builtin_scene_validator_reads(
        "engine.ui_focus_scope.scene@1",
        &[],
        &[(
            &[crate::ui_focus::UI_FOCUS_SCOPE],
            &[
                crate::ui_focus::UI_FOCUS_SCOPE,
                crate::UI,
                crate::ui_layout::UI_LAYOUT,
            ],
        )],
        Some(&[crate::UI, crate::ui_focus::UI_FOCUS_SCOPE]),
    )?;
    registry.declare_builtin_scene_validator_reads(
        "engine.ui_fonts.scene@1",
        &[],
        &[(&[crate::ui_shaping::UI_FONT], &[crate::ui_shaping::UI_FONT])],
        Some(&[crate::ui_shaping::UI_FONT]),
    )?;
    registry.declare_builtin_scene_validator_reads(
        "engine.ui_widgets.scene@1",
        &[],
        &[(
            &[crate::ui_widgets::UI_WIDGET],
            &[
                crate::ui_widgets::UI_WIDGET,
                crate::ui_widgets::UI_WIDGET_STATE,
                crate::UI,
            ],
        )],
        Some(&[crate::ui_widgets::UI_WIDGET]),
    )?;
    registry.declare_builtin_scene_validator_reads(
        "engine.ui_drag.scene@1",
        &[],
        &[(
            &[crate::ui_drag::UI_DRAG_SOURCE],
            &[crate::UI, crate::ui_widgets::UI_WIDGET],
        )],
        Some(&[crate::ui_drag::UI_DRAG_SOURCE]),
    )?;
    registry.declare_builtin_scene_validator_reads(
        "engine.ui_drop.scene@1",
        &[],
        &[(
            &[crate::ui_drag::UI_DROP_TARGET],
            &[crate::ui_drag::UI_DROP_TARGET, crate::ui_widgets::UI_WIDGET],
        )],
        Some(&[crate::ui_drag::UI_DROP_TARGET]),
    )?;
    registry.declare_builtin_scene_validator_reads(
        "engine.ui_locale.scene@1",
        &[],
        &[(
            &[crate::ui_locale::UI_LOCALIZED],
            &[
                crate::ui_locale::UI_LOCALIZED,
                crate::ui_locale::UI_LOCALE,
                crate::ui_locale::UI_LOCALE_STATE,
                crate::UI,
                crate::ui_text::UI_TEXT,
            ],
        )],
        Some(&[crate::ui_locale::UI_LOCALIZED]),
    )?;
    Ok(())
}

/// Declare fine-grained per-validator payload reads, presence triggers, and
/// blockers for every scene validator installed by `FeaturesTypesPlugin`.
pub(crate) fn declare_feature_scene_validator_reads(
    registry: &mut ComponentRegistry,
) -> Result<(), String> {
    let all_reads_owned: Vec<String> = scene_reads().into_iter().collect();
    let all_reads: Vec<&str> = all_reads_owned.iter().map(String::as_str).collect();
    declare_ui_scene_validator_reads(registry, false)?;

    // Hot validators with exact audited payload reads:
    registry.declare_builtin_scene_validator_reads(
        "engine.grid.scene@1",
        &[],
        &[
            (&[crate::GRID_MAP], &[crate::GRID_MAP]),
            (
                &[crate::GRID_OCCUPANT],
                &[crate::GRID_OCCUPANT, crate::GRID_MAP],
            ),
        ],
        Some(&[crate::GRID_MAP, crate::GRID_OCCUPANT]),
    )?;
    registry.declare_builtin_scene_validator_reads(
        "engine.navigation_grid2d.scene@1",
        &[],
        &[(
            &[crate::navigation2d::NAVIGATION_GRID2D],
            &[crate::navigation2d::NAVIGATION_GRID2D, crate::GRID_MAP],
        )],
        Some(&[crate::navigation2d::NAVIGATION_GRID2D]),
    )?;
    // `engine.sprite_animation.scene@1` and `engine.animation_observations.scene@1`
    // borrow withheld live components via `ValidationContext::runtime_component`
    // (falling back to JSON decode for authored or wire-ineligible values).
    registry.declare_builtin_scene_validator_reads(
        "engine.sprite_animation.scene@1",
        &[],
        &[],
        Some(&[
            crate::sprite_animation::SPRITE_ANIMATION,
            crate::sprite_animation::SPRITE_ANIMATION_STATE,
        ]),
    )?;
    registry.declare_builtin_scene_validator_reads(
        "engine.animation_observations.scene@1",
        &[],
        &[],
        Some(&[crate::behavior_animation::observations::ANIMATION_OBSERVATIONS]),
    )?;
    registry.declare_builtin_scene_validator_reads(
        "engine.features.dependencies@1",
        &[],
        &[
            (&[crate::ANIMATION], &[crate::ANIMATION]),
            (
                &[crate::PREFAB_INSTANCE, crate::PREFAB_COMPOSITION],
                &[crate::PREFAB_INSTANCE, crate::PREFAB_COMPOSITION],
            ),
            (&[crate::AUDIO_SOURCE], &[crate::AUDIO_SOURCE]),
        ],
        Some(&[
            crate::ANIMATION,
            crate::PREFAB_INSTANCE,
            crate::PREFAB_COMPOSITION,
            crate::UI,
            crate::INPUT_MAP,
            crate::AUDIO_SOURCE,
        ]),
    )?;
    // `engine.particles.scene@1` borrows withheld live `ParticleState` directly via
    // `ValidationContext::runtime_component` so large particle pools skip JSON encoding.
    registry.declare_builtin_scene_validator_reads(
        "engine.particles.scene@1",
        &[],
        &[(
            &[
                crate::particles::PARTICLE_EMITTER,
                crate::particles::PARTICLE_STATE,
            ],
            &[crate::particles::PARTICLE_EMITTER],
        )],
        Some(&[
            crate::particles::PARTICLE_EMITTER,
            crate::particles::PARTICLE_STATE,
        ]),
    )?;
    registry.declare_builtin_scene_validator_reads(
        "engine.trails.scene@1",
        &[],
        &[
            (
                &[crate::particles::PARTICLE_EMITTER],
                &[crate::particles::PARTICLE_EMITTER],
            ),
            (
                &[crate::trails::TRAIL_EMITTER, crate::trails::TRAIL_STATE],
                &[crate::trails::TRAIL_EMITTER, crate::trails::TRAIL_STATE],
            ),
        ],
        Some(&[
            crate::trails::TRAIL_EMITTER,
            crate::trails::TRAIL_STATE,
            crate::particles::PARTICLE_EMITTER,
        ]),
    )?;

    // `engine.rig.scene@1` and `engine.animation_blend.scene@1` borrow live
    // `Rig`, `Joint`, `AnimationBlendGraph`, and `AnimationParameters` directly
    // via `ValidationContext::runtime_component` (falling back to JSON decode
    // for authored scenes), avoiding per-tick JSON serialization of skeletons.
    registry.declare_builtin_scene_validator_reads(
        "engine.rig.scene@1",
        &[],
        &[],
        Some(&[crate::rig::RIG, crate::rig::JOINT, crate::rig::RIG_STATE]),
    )?;
    registry.declare_builtin_scene_validator_reads(
        "engine.animation_lod.scene@1",
        &[],
        &[],
        Some(&[crate::animation_lod::ANIMATION_LOD]),
    )?;
    registry.declare_builtin_scene_validator_reads(
        "engine.animation_blend.scene@1",
        &[],
        &[],
        Some(&[
            crate::animation_blend::ANIMATION_BLEND_GRAPH,
            crate::animation_blend::ANIMATION_BLEND_STATE,
        ]),
    )?;

    // Domain-gated validators: skipped completely when none of their domain
    // trigger components are present; conservatively preserve the full feature
    // read set whenever active so no transitive inspection can ever be missed.
    let gated: &[(&str, &[&str], &[&str])] = &[
        (
            "engine.two_bone_ik.scene@1",
            &[crate::ik::TWO_BONE_IK, crate::ik::TWO_BONE_IK_STATE],
            &[],
        ),
        (
            "engine.full_body_ik.scene@1",
            &[
                crate::full_body_ik::FULL_BODY_IK,
                crate::full_body_ik::FULL_BODY_IK_STATE,
            ],
            &[],
        ),
        (
            "engine.foot_surface.scene@1",
            &[
                crate::foot_plant::FOOT_PLANT_SURFACE,
                crate::foot_plant::FOOT_PLANT,
                crate::foot_plant::FOOT_PLANT_STATE,
            ],
            &[],
        ),
        (
            "engine.joint_constraint.scene@1",
            &[
                crate::pose_constraints::JOINT_CONSTRAINT,
                crate::pose_constraints::JOINT_CONSTRAINT_STATE,
            ],
            &[],
        ),
        (
            "engine.animation_machine.scene@1",
            &[
                crate::animation_machine::ANIMATION_MACHINE,
                crate::animation_machine::ANIMATION_MACHINE_STATE,
            ],
            &[],
        ),
        (
            "engine.animation_controller.scene@1",
            &[
                crate::animation_controller::ANIMATION_CONTROLLER,
                crate::animation_controller::ANIMATION_CONTROLLER_STATE,
            ],
            &[],
        ),
        (
            "engine.root_motion.scene@1",
            &[
                crate::root_motion::ROOT_MOTION,
                crate::root_motion::ROOT_MOTION_STATE,
            ],
            &[],
        ),
        (
            "engine.motion_warp.scene@1",
            &[
                crate::motion_warp::MOTION_WARP,
                crate::motion_warp::MOTION_WARP_STATE,
            ],
            &[],
        ),
        (
            "engine.follow_camera.scene@1",
            &[
                crate::camera::FOLLOW_CAMERA,
                crate::camera::FOLLOW_CAMERA_STATE,
                crate::camera::CAMERA_OBSTRUCTION_STATE,
            ],
            &[],
        ),
        (
            "engine.gpu_particles.scene@1",
            &[
                crate::gpu_particles::GPU_PARTICLE_EMITTER,
                crate::gpu_particles::GPU_PARTICLE_STATE,
            ],
            &[],
        ),
        (
            "engine.level_map.projection@1",
            &[crate::tiles::LEVEL_MAP],
            &[],
        ),
        (
            "engine.chunked_level_map.scene@1",
            &[
                crate::chunked_tiles::CHUNKED_LEVEL_MAP,
                crate::chunked_tiles::CHUNK_STREAM_STATE,
                crate::chunked_tiles::LEVEL_CHUNK,
            ],
            BLOCKED_PRESENT,
        ),
        (
            "engine.terrain_stream.ownership@1",
            &[
                crate::terrain::stream::TERRAIN_STREAM,
                crate::terrain::stream::TERRAIN_STREAM_STATE,
                crate::terrain::stream::TERRAIN_CHUNK,
            ],
            BLOCKED_PRESENT,
        ),
        (
            "engine.tile_animation.scene@1",
            &[
                crate::tile_animation::TILE_ANIMATION_STATE,
                crate::tiles::LEVEL_MAP,
            ],
            &[],
        ),
        (
            "engine.audio_mixer.scene@1",
            &[
                crate::audio_mixer::AUDIO_MIXER,
                crate::audio_mixer::AUDIO_MIXER_STATE,
            ],
            &[],
        ),
        (
            "engine.audio_environment@1",
            &[
                crate::audio_mixer::AUDIO_LISTENER,
                crate::audio_mixer::AUDIO_OCCLUDER,
                crate::audio_mixer::AUDIO_MIXER,
                crate::audio_mixer::AUDIO_ROOM,
            ],
            &[],
        ),
        (
            "engine.audio_rooms@1",
            &[
                crate::audio_mixer::AUDIO_ROOM,
                crate::audio_mixer::AUDIO_MIXER,
                crate::audio_mixer::AUDIO_LISTENER,
                crate::audio_mixer::AUDIO_OCCLUDER,
            ],
            &[],
        ),
        (
            "engine.perception.admission@1",
            &[
                crate::perception::PERCEPTION,
                crate::perception::PERCEPTION_TARGET,
                crate::perception::PERCEPTION_STATE,
            ],
            &[],
        ),
        ("engine.world.singleton@1", &[crate::world::WORLD], &[]),
        (
            crate::background::WORLD_BACKGROUND,
            &[crate::background::WORLD_BACKGROUND],
            &[],
        ),
        (
            "engine.world_archive@1",
            &[crate::world_archive::WORLD_ARCHIVE],
            &[],
        ),
        (
            crate::world_layer_archive::WORLD_LAYER_ARCHIVE,
            &[crate::world_layer_archive::WORLD_LAYER_ARCHIVE],
            &[],
        ),
        (
            "engine.scene_layers.structure@1",
            &[
                crate::scene_layers::SCENE_LAYERS,
                crate::scene_layers::SCENE_ORIGIN,
                crate::scene_layers::PERSISTENT_ENTITY,
            ],
            &[],
        ),
        (
            "engine.sequence.scene@1",
            &[crate::sequence::SEQUENCE, crate::sequence::SEQUENCE_STATE],
            BLOCKED_PRESENT,
        ),
        (
            "engine.paths.scene@1",
            &[
                crate::paths::SPATIAL_PATH,
                crate::paths::PATH_FOLLOWER,
                crate::paths::PATH_FOLLOWER_STATE,
            ],
            &[],
        ),
        (
            "engine.path_transform.scene@1",
            &[
                crate::paths::transform::PATH_TRANSFORM,
                crate::paths::PATH_FOLLOWER,
            ],
            &[],
        ),
        (
            "engine.transform_constraints.scene@1",
            &[
                crate::transform_constraints::TRANSFORM_CONSTRAINT,
                crate::transform_constraints::TRANSFORM_CONSTRAINT_STATE,
            ],
            &[],
        ),
        (
            "engine.behavior.scene@1",
            &[crate::behavior::BEHAVIOR, crate::behavior::BEHAVIOR_STATE],
            BLOCKED_PRESENT,
        ),
        (
            "engine.behavior_tree.scene@1",
            &[
                crate::behavior::tree::BEHAVIOR_TREE,
                crate::behavior::tree::BEHAVIOR_TREE_STATE,
            ],
            BLOCKED_PRESENT,
        ),
        (
            "engine.behavior_regions.scene@1",
            &[
                crate::behavior::BEHAVIOR_REGIONS,
                crate::behavior::BEHAVIOR_REGIONS_STATE,
            ],
            &[],
        ),
    ];

    // The animation, IK, camera and audio callbacks never inspect HUD,
    // navigation mesh, particle state, rig JSON (they borrow Rig or only check
    // presence) or sprite payloads.
    let animation_camera_audio_reads: Vec<_> = all_reads
        .iter()
        .copied()
        .filter(|&key| {
            !matches!(
                key,
                crate::RIG
                    | crate::navigation::NAVIGATION_MESH
                    | crate::UI
                    | crate::UI_STATE
                    | crate::ui_layout::UI_LAYOUT
                    | crate::ui_text::UI_TEXT
                    | crate::particles::PARTICLE_STATE
                    | "engine.sprite@1"
            )
        })
        .collect();
    let gpu_particles_reads: &[&str] = &[
        crate::gpu_particles::GPU_PARTICLE_EMITTER,
        crate::gpu_particles::GPU_PARTICLE_STATE,
    ];
    let level_map_reads: &[&str] = &[
        crate::tiles::LEVEL_MAP,
        "engine.tilemap@1",
        "engine.tile_collider2d@1",
        "engine.rigid_body2d@1",
        "engine.collider2d@1",
    ];
    let tile_animation_reads: &[&str] = &[
        crate::tiles::LEVEL_MAP,
        crate::tile_animation::TILE_ANIMATION_STATE,
    ];
    let perception_reads: &[&str] = &[
        crate::perception::PERCEPTION,
        crate::perception::PERCEPTION_TARGET,
        crate::perception::PERCEPTION_STATE,
        engine_model::TRANSFORM,
    ];
    let world_background_reads: &[&str] = &[crate::background::WORLD_BACKGROUND];
    let world_archive_reads: &[&str] = &[crate::world_archive::WORLD_ARCHIVE, crate::world::WORLD];
    let world_layer_archive_reads: &[&str] = &[
        crate::world_layer_archive::WORLD_LAYER_ARCHIVE,
        crate::scene_layers::SCENE_LAYERS,
    ];
    let paths_reads: &[&str] = &[crate::paths::SPATIAL_PATH];
    let path_transform_reads: &[&str] = &[
        crate::paths::SPATIAL_PATH,
        crate::paths::PATH_FOLLOWER,
        crate::paths::PATH_FOLLOWER_STATE,
        crate::paths::transform::PATH_TRANSFORM,
        engine_model::TRANSFORM,
        crate::ANIMATION,
        crate::sequence::SEQUENCE,
    ];
    let transform_constraints_reads: &[&str] = &[
        crate::transform_constraints::TRANSFORM_CONSTRAINT,
        crate::transform_constraints::TRANSFORM_CONSTRAINT_STATE,
        engine_model::TRANSFORM,
        crate::ANIMATION,
        crate::sequence::SEQUENCE,
    ];
    for &(name, triggers, blockers) in gated {
        let reads: &[&str] = match name {
            "engine.rig.scene@1"
            | "engine.two_bone_ik.scene@1"
            | "engine.full_body_ik.scene@1"
            | "engine.foot_surface.scene@1"
            | "engine.joint_constraint.scene@1"
            | "engine.animation_machine.scene@1"
            | "engine.animation_blend.scene@1"
            | "engine.animation_controller.scene@1"
            | "engine.root_motion.scene@1"
            | "engine.motion_warp.scene@1"
            | "engine.follow_camera.scene@1"
            | "engine.audio_mixer.scene@1"
            | "engine.audio_environment@1"
            | "engine.audio_rooms@1" => &animation_camera_audio_reads,
            "engine.gpu_particles.scene@1" => gpu_particles_reads,
            "engine.level_map.projection@1" => level_map_reads,
            "engine.tile_animation.scene@1" => tile_animation_reads,
            "engine.perception.admission@1" => perception_reads,
            "engine.world.singleton@1" | "engine.scene_layers.structure@1" => &[],
            crate::background::WORLD_BACKGROUND => world_background_reads,
            "engine.world_archive@1" => world_archive_reads,
            crate::world_layer_archive::WORLD_LAYER_ARCHIVE => world_layer_archive_reads,
            "engine.paths.scene@1" => paths_reads,
            "engine.path_transform.scene@1" => path_transform_reads,
            "engine.transform_constraints.scene@1" => transform_constraints_reads,
            _ => &all_reads,
        };
        registry.declare_builtin_scene_validator_reads_with_blockers(
            name,
            &[],
            &[(triggers, reads)],
            Some(triggers),
            blockers,
        )?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_contract_covers_every_core_and_feature_owned_component() {
        let reads = scene_reads();
        let mut builder = EngineBuilder::new();
        builder.add_plugin(crate::FeaturesTypesPlugin).unwrap();
        let catalog = builder.model_registry().catalog();
        let missing: Vec<_> = catalog["components"]
            .as_object()
            .unwrap()
            .keys()
            .filter(|name| !reads.contains(*name))
            .collect();
        assert!(
            missing.is_empty(),
            "Missing owned payload reads: {missing:?}"
        );
        assert!(
            builder.model_registry().all_scene_validators_declared(),
            "Every feature scene validator must declare fine-grained runtime reads"
        );
        let transform_only = BTreeSet::from([engine_model::TRANSFORM]);
        assert!(
            !builder
                .model_registry()
                .has_active_scene_validators(&transform_only),
            "Transform-only scenes should skip all feature scene validators"
        );
    }

    #[test]
    fn animation_camera_and_audio_allow_live_hud_and_rig_without_overriding_other_readers() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(crate::FeaturesTypesPlugin).unwrap();
        let mut present = BTreeSet::from([
            crate::RIG,
            crate::ANIMATION_CONTROLLER,
            crate::ANIMATION_PARAMETERS,
            crate::ANIMATION_BLEND_STATE,
            crate::FOLLOW_CAMERA,
            crate::AUDIO_MIXER,
            crate::UI,
            crate::UI_STATE,
            crate::UI_LAYOUT,
            crate::UI_TEXT,
            crate::PARTICLE_STATE,
        ]);
        let registry = builder.model_registry();
        let live = registry.runtime_validation_components(&present);
        for key in [
            crate::RIG,
            crate::UI,
            crate::UI_STATE,
            crate::UI_LAYOUT,
            crate::UI_TEXT,
            crate::PARTICLE_STATE,
        ] {
            assert!(live.contains(key), "expected a live {key}");
        }
        present.insert(crate::UI_POPUP);
        let live = registry.runtime_validation_components(&present);
        assert!(!live.contains(crate::UI_LAYOUT));
        assert!(!live.contains(crate::UI));
        assert!(live.contains(crate::RIG));
    }

    #[test]
    fn ui_hud_does_not_defeat_live_withholding_and_still_catches_layout_errors() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(crate::FeaturesTypesPlugin).unwrap();
        let present = BTreeSet::from([
            engine_model::TRANSFORM,
            crate::UI,
            crate::UI_STATE,
            crate::ui_layout::UI_LAYOUT,
            crate::ui_text::UI_TEXT,
            crate::particles::PARTICLE_STATE,
        ]);
        let withheld = builder
            .model_registry()
            .runtime_validation_components(&present);
        for component in [
            engine_model::TRANSFORM,
            crate::UI,
            crate::UI_STATE,
            crate::ui_layout::UI_LAYOUT,
            crate::ui_text::UI_TEXT,
            crate::particles::PARTICLE_STATE,
        ] {
            assert!(
                withheld.contains(component),
                "Expected {component} to remain withheld alongside HUD UI, got {withheld:?}"
            );
        }

        // Verify live `engine.ui_layout.scene@1` still catches parent cycles while UI/UiLayout are withheld.
        let mut builder = EngineBuilder::new();
        builder.add_plugin(crate::FeaturesPlugin).unwrap();
        let root_id = "d9000000-0000-4000-8000-000000000001";
        let child_id = "d9000000-0000-4000-8000-000000000002";
        let scene: engine_model::Scene = serde_json::from_value(serde_json::json!({
            "schema_version": 1,
            "id": "d9000000-0000-4000-8000-000000000000",
            "label": "Live UI validation test",
            "entities": {
                root_id: {
                    "label": "Root",
                    "parent": null,
                    "components": {
                        "engine.ui@1": {"kind": "panel", "rect": [0, 0, 100, 100]},
                        "engine.ui_layout@1": {}
                    }
                },
                child_id: {
                    "label": "Child",
                    "parent": null,
                    "components": {
                        "engine.ui@1": {"kind": "text", "text": "Hi", "rect": [0, 0, 40, 16]},
                        "engine.ui_layout@1": {"parent": root_id}
                    }
                }
            }
        }))
        .unwrap();
        let mut engine = builder.build(scene, 7).unwrap();
        engine.step(engine_core::InputState::default()).unwrap();
        // Introduce a live parent cycle via edited_candidate and confirm validation rejects it.
        let err = engine
            .edited_candidate(|world| {
                world.get_mut::<crate::UiLayout>(root_id).unwrap().parent =
                    Some(child_id.to_owned());
                Ok(())
            })
            .err()
            .expect("live UI parent cycle must be rejected");
        assert!(err.contains("cycle"), "unexpected error: {err}");
    }

    #[test]
    fn narrowed_feature_validators_keep_hot_components_withheld() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(crate::FeaturesTypesPlugin).unwrap();
        let present = BTreeSet::from([
            crate::tiles::LEVEL_MAP,
            crate::tile_animation::TILE_ANIMATION_STATE,
            crate::perception::PERCEPTION,
            crate::paths::SPATIAL_PATH,
            crate::paths::transform::PATH_TRANSFORM,
            crate::transform_constraints::TRANSFORM_CONSTRAINT,
            crate::gpu_particles::GPU_PARTICLE_EMITTER,
            crate::world::WORLD,
            crate::background::WORLD_BACKGROUND,
            crate::scene_layers::SCENE_LAYERS,
            crate::ik::TWO_BONE_IK,
            crate::root_motion::ROOT_MOTION,
            crate::UI,
            crate::UI_STATE,
            crate::ui_layout::UI_LAYOUT,
            crate::ui_text::UI_TEXT,
            crate::particles::PARTICLE_STATE,
            crate::RIG,
            crate::navigation::NAVIGATION_MESH,
            "engine.sprite@1",
        ]);
        let withheld = builder
            .model_registry()
            .runtime_validation_components(&present);
        for key in [
            crate::UI,
            crate::UI_STATE,
            crate::ui_layout::UI_LAYOUT,
            crate::ui_text::UI_TEXT,
            crate::particles::PARTICLE_STATE,
            crate::RIG,
            crate::navigation::NAVIGATION_MESH,
            "engine.sprite@1",
        ] {
            assert!(
                withheld.contains(key),
                "expected {key} to remain withheld alongside narrowed feature validators, got {withheld:?}"
            );
        }
    }

    #[test]
    fn streaming_runtime_component_hash_matches_full_snapshot_hash() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(crate::FeaturesPlugin).unwrap();
        let texture = "a".repeat(64);
        let scene: engine_model::Scene = serde_json::from_value(serde_json::json!({
            "schema_version": 1,
            "id": "d9000000-0000-4000-8000-000000000010",
            "label": "Streaming hash parity",
            "entities": {
                "d9000000-0000-4000-8000-000000000011": {
                    "label": "HUD root",
                    "parent": null,
                    "components": {
                        "engine.ui@1": {"kind": "panel", "rect": [0, 0, 200, 80]},
                        "engine.ui_layout@1": {"padding": [4, 4, 4, 4]}
                    }
                },
                "d9000000-0000-4000-8000-000000000012": {
                    "label": "HUD text",
                    "parent": null,
                    "components": {
                        "engine.ui@1": {"kind": "text", "text": "Score", "rect": [0, 0, 120, 24]},
                        "engine.ui_layout@1": {"parent": "d9000000-0000-4000-8000-000000000011"},
                        "engine.ui_text@1": {"wrap": "word", "align": "center"}
                    }
                },
                "d9000000-0000-4000-8000-000000000013": {
                    "label": "Animated sprite",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {"translation": [1.5, -2.0, 0.0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
                        "engine.sprite@1": {"texture": texture},
                        "engine.sprite_animation@1": {
                            "frames": {
                                "a": {"uv_rect": [0, 0, 0.5, 1]},
                                "b": {"uv_rect": [0.5, 0, 1.0, 1]}
                            },
                            "clips": {
                                "idle": {"looped": true, "frames": [{"frame": "a", "duration_ticks": 4}, {"frame": "b", "duration_ticks": 4}]}
                            },
                            "initial_clip": "idle",
                            "autoplay": true
                        }
                    }
                },
                "d9000000-0000-4000-8000-000000000014": {
                    "label": "Particle pool",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {"translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
                        "engine.particle_emitter@1": {"capacity": 16, "autoplay": true, "burst": 4, "lifetime_ticks": [30, 30]}
                    }
                }
            }
        }))
        .unwrap();
        let mut engine = builder.build(scene, 7).unwrap();
        for _ in 0..6 {
            engine.step(engine_core::InputState::default()).unwrap();
            assert_eq!(
                engine.state_hash().unwrap(),
                engine.snapshot().unwrap().state_hash
            );
        }
    }
}
