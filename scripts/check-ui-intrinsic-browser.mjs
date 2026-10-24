// The common real-browser harness verifies every visible DOM rectangle against
// Rust and captures three viewports on each requested GPU backend.
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const result = spawnSync(
  process.execPath,
  [
    fileURLToPath(new URL('./check-ui-browser.mjs', import.meta.url)),
    '--scene',
    'examples/ui-intrinsic.scene.json',
    '--smoke-only',
    ...process.argv.slice(2),
  ],
  { stdio: 'inherit' },
);
if (result.error) throw result.error;
process.exitCode = result.status ?? 1;
