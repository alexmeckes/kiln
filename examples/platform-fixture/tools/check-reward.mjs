// Run against one current dev build. Reuse the verifier's native/Wasm save checks.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { replayCase, resolvedReplayRequest } from '../../../scripts/verify-simulation.mjs';

import { expandScenarioInputs } from '../../../scripts/dev/scenario-inputs.mjs';

const [projectPath, buildPath] = process.argv.slice(2);
assert(projectPath && buildPath, 'Usage: check-reward.mjs PROJECT DEV_BUILD_JSON');
const project = resolve(projectPath);
const read = (path) => JSON.parse(readFileSync(path, 'utf8'));
const build = read(buildPath).result;
assert.equal(build.profile, 'dev');
const request = read(join(project, 'tests/reward.scenario.json'));
const source = readFileSync(join(project, request.path), 'utf8');
const dir = mkdtempSync(join(tmpdir(), 'platform-reward-'));
try {
  const pkg = resolve(project, build.web, 'pkg');
  const { initSync, WasmSimulation } = await import(pathToFileURL(join(pkg, 'engine_web.js')));
  initSync({ module: readFileSync(join(pkg, 'engine_web_bg.wasm')) });

  function run(input) {
    const path = join(dir, 'request.json');
    writeFileSync(path, JSON.stringify(input));
    return JSON.parse(
      execFileSync(
        resolve(project, build.native),
        ['scenario', '--project', project, '--request', path],
        { encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 },
      ),
    ).result;
  }

  const native = run(request);
  const tape = resolvedReplayRequest(request, native);
  assert.deepEqual(
    tape,
    read(join(project, 'tests/reward.resolved.scenario.json')),
    'Declared reward tape differs from the seeded scenario',
  );
  replayCase(WasmSimulation, source, tape, native, () => {});
  assert.equal(native.platform.divergence, null);
  tape.actions = expandScenarioInputs(tape).actions;
  while (tape.actions.length < tape.ticks) tape.actions.push({ actions: {} });
  const grants = tape.actions.flatMap((frame, index) =>
    (frame.messages ?? [])
      .filter((m) => m.payload.kind === 'ads.reward')
      .map((message) => ({ index, message })),
  );
  assert.equal(grants.length, 1, 'The host must publish exactly one reward');
  const { index, message } = grants[0];
  const checkpoint = tape.checkpoint_at;
  const duplicate = request.platform.policy.script.find(
    (event) => event.event.kind === 'ads.reward',
  );
  assert(index < checkpoint && checkpoint < duplicate.at && duplicate.at < tape.ticks);
  assert.equal(duplicate.event.data.id, message.payload.data.request);
  assert.equal(native.continuation.save.checkpoint.resources['fixture.wallet@1'].coins, 1);

  // Also deliver the exact journal envelope past the save. This exercises the
  // restored simulation ledger independently of the provider's duplicate filter.
  (tape.actions[duplicate.at].messages ??= []).push(message);
  const redelivery = run(tape);
  const proof = replayCase(WasmSimulation, source, tape, redelivery, () => {});
  assert.equal(redelivery.snapshot.resources['fixture.wallet@1'].coins, 1);
  assert(
    redelivery.snapshot.resources['engine.platform@1'].receipts.ring.some(
      (receipt) =>
        receipt.kind === 'ads.reward' &&
        receipt.code === 'duplicate' &&
        receipt.boundary > checkpoint,
    ),
  );
  console.log(
    JSON.stringify(
      { reward_frame: index, checkpoint, duplicate_frame: duplicate.at, coins: 1, ...proof },
      null,
      2,
    ),
  );
} finally {
  rmSync(dir, { recursive: true, force: true });
}
