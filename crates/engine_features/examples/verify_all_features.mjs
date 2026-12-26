// Run from any directory: node crates/engine_features/examples/verify_all_features.mjs
// Builds the unified `conformance_runner` native + Wasm binary once, generates Node bindings once,
// and runs all 13 engine_features conformance suites in parallel.
import { runAllConformanceSuites } from './support/conformance_runner.mjs';

const SCRIPTS = [
  'crates/engine_features/examples/verify_features.mjs',
  'crates/engine_features/examples/verify_interaction_patterns.mjs',
  'crates/engine_features/examples/verify_navigation.mjs',
  'crates/engine_features/examples/verify_particles.mjs',
  'crates/engine_features/examples/verify_sprite_animation.mjs',
  'crates/engine_features/examples/verify_audio_mixer.mjs',
  'crates/engine_features/examples/verify_sequence.mjs',
  'crates/engine_features/examples/verify_prefab_composition.mjs',
  'crates/engine_features/examples/verify_rig_camera.mjs',
  'crates/engine_features/examples/verify_animation_blend.mjs',
  'crates/engine_features/examples/verify_controller_conformance.mjs',
  'crates/engine_features/examples/verify_root_motion.mjs',
  'crates/engine_features/examples/verify_ik.mjs',
];

await runAllConformanceSuites({
  pkg: 'engine_features',
  example: 'conformance_runner',
  scripts: SCRIPTS,
});
