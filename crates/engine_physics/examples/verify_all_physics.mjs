// Run from any directory: node crates/engine_physics/examples/verify_all_physics.mjs
// Builds the unified `physics_conformance_runner` native + Wasm binary once, generates Node bindings
// once, and runs all 3 engine_physics conformance suites in parallel.
import { runAllConformanceSuites } from '../../engine_features/examples/support/conformance_runner.mjs';

const SCRIPTS = [
  'crates/engine_physics/examples/verify_character_motion.mjs',
  'crates/engine_physics/examples/verify_navigation_character.mjs',
  'crates/engine_physics/examples/verify_root_motion_character.mjs',
];

await runAllConformanceSuites({
  pkg: 'engine_physics',
  example: 'physics_conformance_runner',
  scripts: SCRIPTS,
});
