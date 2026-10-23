// Uses the existing SDK target and records complete native/Wasm state equality.
import { execFileSync } from 'node:child_process';
import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
assert.equal(process.argv.length, 3, 'Usage: node scripts/check-parallel-jobs.mjs NEW_OUTPUT');
execFileSync(
  process.execPath,
  [
    fileURLToPath(new URL('./check-entity-lifecycle.mjs', import.meta.url)),
    process.argv[2],
    '--parallel-jobs',
  ],
  { stdio: 'inherit' },
);
