// Controlled host/editor harnesses only; real browser/device acceptance is separate.
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));

// Keep the order explicit and each harness in its own process: several install
// mock browser globals, and a failure must stop the suite before the next check.
const hostChecks = [
  'check-browser-tools.mjs',
  'check-node-fixture-bindings.mjs',
  'check-editor-recovery.mjs',
  'check-studio-controls.mjs',
  'check-game-host.mjs',
  'check-controller-device.mjs',
  'check-network-host.mjs',
  'check-network-view-runtime.mjs',
  'check-browser-net-transport.mjs',
  'check-game-host-ui.mjs',
  'check-ui-text-host.mjs',
  'check-ui-stylized-host.mjs',
  'check-ui-images-host.mjs',
  'check-ui-checks.mjs',
  'check-verify-ui.mjs',
  'check-ui-widgets-host.mjs',
  'check-ui-drag-host.mjs',
  'check-ui-popup-host.mjs',
  'check-debug-panel.mjs',
  'check-capture-batch.mjs',
  'check-capture-scene.mjs',
  'check-verify-simulation.mjs',
  'check-replay-sources.mjs',
  'check-compare-runtime-replay.mjs',
  'check-signal-mission-workload.mjs',
  'check-verification-snapshots.mjs',
  'check-studio-debug-preview.mjs',
  'check-visual-preview-host.mjs',
  'check-character-authoring.mjs',
  'check-studio-progress.mjs',
  'check-navigation-overlay.mjs',
  'check-world-host.mjs',
  'check-world-preload.mjs',
  'check-render-staging.mjs',
  'check-renderer-recovery.mjs',
  'check-chunk-pages-host.mjs',
  'check-mesh-streaming-host.mjs',
  'check-render-program-host.mjs',
  'check-instance-host.mjs',
  'check-rig-clips-krig2-host.mjs',
  'check-browser-profiler.mjs',
  'check-performance-campaign.mjs',
  'check-performance-campaign-acceptance.mjs',
  'check-player-observation-contract.mjs',
  'check-effects-panel.mjs',
  'check-content2d-panels.mjs',
  'check-studio-visual-authoring.mjs',
  'check-studio-ui-overlay-scrubber.mjs',
  'check-studio-schedule-diff.mjs',
  'check-studio-script-fx.mjs',
  'check-script-panel.mjs',
  'check-perf-audit-ui.mjs',
  'check-audio-host.mjs',
  'check-audio-effects-host.mjs',
  'check-audio-reverb-host.mjs',
  'check-audio-stretch-host.mjs',
  'check-audio-stream.mjs',
  'check-audio-panel.mjs',
  'check-desktop-storage.mjs',
  'check-desktop-performance-contract.mjs',
  'check-progress-storage.mjs',
  'check-progress-cloud.mjs',
  'check-progress-admission.mjs',
  'check-ship-shell-host.mjs',
  'check-ship-persistence-host.mjs',
  'check-ship-telemetry-host.mjs',
  'check-pixel-receipt-host.mjs',
];

for (const [index, check] of hostChecks.entries()) {
  console.log(`\nHost check ${index + 1}/${hostChecks.length}: ${check}`);
  const script = fileURLToPath(new URL(`host/${check}`, import.meta.url));
  const result = spawnSync(process.execPath, [script], { cwd: root, stdio: 'inherit' });
  if (result.error) {
    console.error(`Could not start ${check}: ${result.error.message}`);
    process.exit(1);
  }
  if (result.signal) {
    console.error(`${check} stopped by ${result.signal}`);
    process.exit(1);
  }
  if (result.status !== 0) process.exit(result.status ?? 1);
}

console.log(`\nAll ${hostChecks.length} host checks passed.`);
