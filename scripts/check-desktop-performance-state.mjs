// Separate from device timing: compare exact fixture state and save continuation.
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import { resolve, join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { createHash } from 'node:crypto';
import { replayCase } from './verify-simulation.mjs';

const [outputArgument, ...players] = process.argv.slice(2);
assert.ok(outputArgument && players.length >= 1 && players.length <= 2);
const output = resolve(outputArgument);
const request = JSON.parse(readFileSync(join(output, 'scenario-request.json')));
const native = JSON.parse(readFileSync(join(output, 'scenario.stdout.json'))).result;
const report = {
  passed: false,
  scope: 'Exact native/packaged-Wasm state and save continuation; no timing',
  players: [],
};
try {
  for (const [index, directory] of players.entries()) {
    const player = resolve(directory);
    const bindings = await import(pathToFileURL(join(player, 'pkg/engine_web.js')));
    const wasm = readFileSync(join(player, 'pkg/engine_web_bg.wasm'));
    bindings.initSync({ module: wasm });
    const result = replayCase(
      bindings.WasmSimulation,
      readFileSync(join(player, 'scene.json'), 'utf8'),
      request,
      native,
      (name, value) =>
        writeFileSync(join(output, `state-${index}-${name}.json`), JSON.stringify(value)),
    );
    report.players.push({
      ...result,
      wasm_sha256: createHash('sha256').update(wasm).digest('hex'),
    });
  }
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error);
  throw error;
} finally {
  writeFileSync(join(output, 'state-report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log('Exact native/packaged-Wasm state and save continuation passed');
