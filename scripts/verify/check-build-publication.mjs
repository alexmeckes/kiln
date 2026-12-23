// Full-package capture admission, including controls that old Wasm-only checks
// would have accepted. Fixtures never execute a real game or browser.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtemp, mkdir, readFile, realpath, writeFile, rm, symlink, stat } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import {
  sha256,
  hashStringMap,
  publicationIdentity,
  verifyBuildPublication,
  stageVerifiedWeb,
} from './verify-build-publication.mjs';

import { recordedScenePath, withPlaytestBindings } from '../dev/playtest-bindings.mjs';
import { checkSignalPair, initVerifiedBindings } from '../dev/signal-benchmark-builds.mjs';
import { loadSelectedGame } from '../dev/game-conformance.mjs';
import { openReleaseReplay, requireSelectedRelease } from '../dev/release-replay.mjs';

const marker = 'const loadedBuildId = null; // ENGINE_PACKAGED_BUILD_ID';
const temporary = await mkdtemp(join(tmpdir(), 'engine-publication-check-'));
const checks = [];

function checkPairedReleases() {
  const profile = sha256(JSON.stringify('release'));
  const toolchain = sha256('rust');
  const cargo = 'cargo_config/ancestor-2/config.toml';
  const baseline = {
    buildId: 'baseline',
    wasmHash: 'wasm-1',
    nativeHash: 'native-1',
    inputs: {
      configuration: { profile, toolchain, 'environment/CARGO_BUILD_JOBS': sha256('2') },
      files: { [cargo]: sha256('flags'), 'sdk/core.rs': sha256('before') },
    },
    provenance: { profile_overrides: {} },
  };
  const candidate = {
    ...baseline,
    buildId: 'candidate',
    wasmHash: 'wasm-2',
    nativeHash: 'native-2',
  };
  checkSignalPair(baseline, candidate, true);
  assert.throws(() => checkSignalPair(baseline, baseline, true), /distinct publications/);
  const editorial = { ...baseline, buildId: 'editorial' };
  assert.throws(() => checkSignalPair(baseline, editorial, false), /same Wasm/);
  const renderer = { ...candidate, nativeHash: baseline.nativeHash };
  checkSignalPair(baseline, renderer, false);
  assert.throws(() => checkSignalPair(baseline, renderer, true), /same native executable/);
  for (const [change, message] of [
    [{ native_capture: true }, /native capture/],
    [{ profile_overrides: { lto: 'thin' } }, /profile overrides/],
  ]) {
    const provenance = { ...candidate.provenance, ...change };
    assert.throws(() => checkSignalPair(baseline, { ...candidate, provenance }, true), message);
  }
  const inputs = {
    configuration: { profile, toolchain },
    files: { [cargo]: sha256('flags'), 'sdk/core.rs': sha256('after') },
  };
  checkSignalPair(baseline, { ...candidate, inputs }, true);
  for (const files of [{}, { [cargo]: sha256('other flags') }]) {
    assert.throws(
      () => checkSignalPair(baseline, { ...candidate, inputs: { ...inputs, files } }, true),
      /Cargo configuration files/,
    );
  }
  const debug = { ...inputs, configuration: { ...inputs.configuration, profile: 'debug' } };
  assert.throws(
    () => checkSignalPair({ ...baseline, inputs: debug }, { ...candidate, inputs: debug }, true),
    /release profile input/,
  );
  const unpinned = { ...inputs, configuration: { profile } };
  assert.throws(
    () =>
      checkSignalPair({ ...baseline, inputs: unpinned }, { ...candidate, inputs: unpinned }, true),
    /pinned toolchain/,
  );
  inputs.configuration.toolchain = sha256('other');
  assert.throws(() => checkSignalPair(baseline, { ...candidate, inputs }, false), /toolchain/);
  checks.push('Paired timing rejects reused executables and different build configurations');
}

async function fixture(name, nativeCapture = false, bindings = '', studio = `${marker}\n`) {
  const project = join(temporary, name);
  const files = new Map([
    ['app.js', Buffer.from(studio)],
    ['game-host.js', Buffer.from('export class GameHost {}\n')],
    ['player-runtime.js', Buffer.from('export const fixture = true;\n')],
    ['style.css', Buffer.from('body { color: red; }\n')],
    ['pkg/package.json', Buffer.from('{"type":"module"}\n')],
    [
      'pkg/engine_web.js',
      Buffer.from(
        'export const fixture = true; export function initSync({ module }) { if (!module.byteLength) throw new Error("Empty fixture bytes"); }\n' +
          bindings,
      ),
    ],
    ['pkg/engine_web_bg.wasm', Buffer.from('fake Wasm fixture, never executed')],
  ]);
  const native = Buffer.from('fake native fixture, never executed');
  const inputs = Buffer.from(
    JSON.stringify({
      format_version: 2,
      source_hash: sha256('source'),
      identities: Object.fromEntries(
        ['simulation', 'authoring', 'presentation', 'editor', 'native', 'wasm'].map((name) => [
          name,
          sha256(name),
        ]),
      ),
      files: {},
      configuration: { profile: sha256(JSON.stringify('release')) },
      boundary: { promotions: [], fallback_reasons: [] },
    }),
  );
  const sourceHash = JSON.parse(inputs).source_hash;
  const nativeHash = sha256(native);
  const wasmHash = sha256(files.get('pkg/engine_web_bg.wasm'));
  const webSourceHash = hashStringMap([...files].map(([path, bytes]) => [path, sha256(bytes)]));
  const buildId = publicationIdentity({
    source: sourceHash,
    inputs: sha256(inputs),
    native: nativeHash,
    wasm: wasmHash,
    web: webSourceHash,
    nativeCapture,
  });
  files.set('app.js', Buffer.from(studio.replace('null', JSON.stringify(buildId))));
  const provenance = {
    format_version: 2,
    build_id: buildId,
    source_hash: sourceHash,
    identities: JSON.parse(inputs).identities,
    input_hash: sha256(inputs),
    web_source_hash: webSourceHash,
    payloads: {
      native: nativeHash,
      wasm: wasmHash,
      web: hashStringMap([...files].map(([path, bytes]) => [path, sha256(bytes)])),
    },
    application: 'Descriptive fixture metadata',
    profile: 'release',
  };
  if (nativeCapture) provenance.native_capture = true;
  const base = join(project, '.engine/builds', buildId);
  const web = join(base, 'web');
  for (const [path, bytes] of files) {
    await mkdir(dirname(join(web, path)), { recursive: true });
    await writeFile(join(web, path), bytes);
  }
  await writeFile(join(base, 'engine_project'), native);
  await writeFile(join(base, 'inputs.json'), inputs);
  await writeFile(join(base, 'provenance.json'), JSON.stringify(provenance));
  return { project, base, web, buildId, nativeHash, files, provenance };
}

function request(fixture) {
  return {
    webRoot: fixture.web,
    buildId: fixture.buildId,
    projectRoot: fixture.project,
    executableHash: fixture.nativeHash,
  };
}

async function checkSelectedGame() {
  const game = await fixture(
    'selected-game',
    false,
    'export class WasmSimulation { resource_json() { return "42"; } }\n',
  );
  const { project, provenance, web } = game;
  const selected = {
    status: 'ready',
    stale: false,
    profile: 'release',
    web,
    native: join(game.base, 'engine_project'),
    build_id: game.buildId,
    source_hash: provenance.source_hash,
    identities: provenance.identities,
    provenance,
  };
  const { WasmSimulation } = await loadSelectedGame(project, selected);
  assert.equal(new WasmSimulation().resource_json(), '42');
  await checkCurrentRelease(project, selected);
  for (const [change, reason] of [
    [{ stale: true }, /Rebuild the project/],
    [{ native_only: true, web: null }, /--profile release without --native-only/],
    [{ provenance: { ...provenance, native_only: true } }, /needs both native and Wasm/],
    [{ native: join(game.base, 'inputs.json') }, /Selected native path/],
    [{ source_hash: sha256('other') }, /Selected source hash/],
    [{ profile: 'other' }, /Selected build profile/],
    [{ identities: { ...selected.identities, wasm: sha256('other') } }, /Selected identities/],
    [{ provenance: { ...provenance, application: 'other' } }, /Selected provenance/],
  ]) {
    await assert.rejects(loadSelectedGame(project, { ...selected, ...change }), reason);
  }

  // Compatible legacy glue can still initialize the same Wasm and hide
  // missing direct reads. Only a separately verified publication may use it.
  const verified = await verifyBuildPublication(request(game));
  const glue = join(web, 'pkg/engine_web.js');
  const original = await readFile(glue, 'utf8');
  await writeFile(glue, original.replace('resource_json', 'old_resource_json'));
  await assert.rejects(loadSelectedGame(project, selected), /Full browser publication differs/);
  const frozen = await initVerifiedBindings(verified);
  assert.equal(new frozen.WasmSimulation().resource_json(), '42');
  checks.push('Game probes pin selected worker, identities and matching JS bindings');
}

async function checkCurrentRelease(project, selected) {
  const original = {
    ...selected,
    current_source_hash: selected.source_hash,
    current_identities: selected.identities,
  };
  for (const change of [
    { status: 'failed' },
    { stale: true },
    { profile: 'dev', retained_profiles: { release: original } },
    { current_source_hash: sha256('other') },
    { current_identities: { ...selected.identities, simulation: sha256('other') } },
  ]) {
    assert.throws(() => requireSelectedRelease({ ...original, ...change }));
  }
  await writeFile(join(project, 'engine.toml'), 'release fixture');
  await writeFile(join(project, 'scene.json'), '{}');
  const suite = { suite_id: sha256('suite'), cases: [{ path: 'case.json' }] };
  const observed = { 'build-status': original, 'test-suite': suite };
  const read = (root, operation) => {
    assert.equal(root, project);
    assert(Object.hasOwn(observed, operation), 'Unexpected operation ' + operation);
    return structuredClone(observed[operation]);
  };
  await assert.rejects(openReleaseReplay(project, join(project, 'scenes'), read), /evidence/);
  const replay = await openReleaseReplay(project, join(temporary, 'reports'), read);
  try {
    assert.equal(replay.native, await realpath(selected.native));
    assert.match(replay.summary.execution_source, /native worker.*publication path/);
    assert.equal(await readFile(join(replay.root, 'scene.json'), 'utf8'), '{}');
    await assert.rejects(stat(join(replay.root, 'engine.toml')), { code: 'ENOENT' });
    await replay.verify();
    observed['test-suite'] = { ...suite, cases: [] };
    await assert.rejects(replay.verify(), /Declared suite changed/);
    observed['test-suite'] = suite;
    observed['build-status'] = { ...original, build_id: sha256('other') };
    await assert.rejects(replay.verify(), /Selected release changed/);
    observed['build-status'] = original;
    const bytes = await readFile(selected.native);
    await writeFile(selected.native, 'different executable');
    await assert.rejects(replay.verify(), /Native payload differs/);
    await writeFile(selected.native, bytes);
    await writeFile(join(project, 'scene.json'), '{"edited":true}');
    await assert.rejects(replay.verify(), /Project source changed/);
  } finally {
    replay.dispose();
  }
  await assert.rejects(stat(replay.root), { code: 'ENOENT' });
  checks.push(
    'Current release refuses stale or unselected builds and detects source, payload and suite changes',
  );
}

async function changeRequest(fixture, worker) {
  const candidate = {
    build: {
      web_root: fixture.web,
      build_id: fixture.buildId,
      executable_hash: fixture.nativeHash,
    },
  };
  const change = {
    format: 'engine-change-bundle',
    version: 1,
    candidate_id: 'candidate',
    project_root: fixture.project,
    candidate,
    evaluation: {
      candidate_id: 'candidate',
      evidence: { cases: [{ name: 'case', candidate: worker }] },
    },
  };
  const changeBytes = Buffer.from(JSON.stringify(change));
  const changePath = join(temporary, `${sha256(changeBytes)}.json`);
  await writeFile(changePath, changeBytes);
  return changePath;
}

async function rejectCaptureEntrypoints(fixture, name, expected) {
  const output = join(temporary, `output-${name}`);
  const changePath = await changeRequest(fixture, {
    request: { ticks: 0, mode: 'scene', scene: {}, seed: 1 },
    result: { advanced: 0, hashes: [], failure: null },
    passed: true,
  });
  const debugPath = join(temporary, `debug-${name}.json`);
  await writeFile(
    debugPath,
    JSON.stringify({
      format: 'engine-debug-bundle',
      version: 1,
      seed: 1,
      scene: {},
      checkpoint: {},
      identity: { state_hash: 'unused', build_id: fixture.buildId },
      web_root: fixture.web,
      project_root: fixture.project,
      reproduction: { sha256: fixture.nativeHash },
    }),
  );
  for (const [script, bundle] of [
    ['../browser/capture-change.mjs', changePath],
    ['../capture-debug-session.mjs', debugPath],
  ]) {
    assert.throws(
      () =>
        execFileSync(
          process.execPath,
          [fileURLToPath(new URL(script, import.meta.url)), '--bundle', bundle, '--output', output],
          { encoding: 'utf8', stdio: 'pipe', timeout: 10000 },
        ),
      (error) => {
        assert.match(error.stderr, expected);
        assert.doesNotMatch(error.stderr, /UNVERIFIED_EXECUTION/);
        return true;
      },
    );
  }
  assert.equal(
    await stat(output).then(
      () => true,
      () => false,
    ),
    false,
    'Integrity fails before capture output/execution',
  );
}

// Force failure before rendering. Current bindings must use the digest for
// intermediate ticks, older ones may only have a complete snapshot.
async function checkTickReads(direct) {
  const name = direct ? 'digest' : 'legacy';
  const item = await fixture(
    name,
    false,
    `
    export class WasmSimulation {
      tick = 0;
      action_step() { this.tick++; }
      ${direct ? 'state_hash() { return String(this.tick); }' : ''}
      state_json() {
        if (${direct} && this.tick < 3) throw new Error('Unnecessary snapshot');
        return JSON.stringify({ state_hash: String(this.tick), value: 7 });
      }
      free() {}
    }
  `,
  );
  for (const [label, hashes, expected] of [
    ['tick', ['1', 'wrong', '3'], /Native\/Wasm state diverged at tick 2/],
    ['final', ['1', '2', '3'], /final-snapshot: complete native\/Wasm values differ/],
  ]) {
    const bundle = await changeRequest(item, {
      request: { ticks: 3, mode: 'scene', scene: {}, seed: 1 },
      result: { advanced: 3, hashes, snapshot: { state_hash: '3', value: 8 } },
      passed: true,
    });
    const output = join(temporary, name + '-' + label);
    const script = fileURLToPath(new URL('../browser/capture-change.mjs', import.meta.url));
    assert.throws(
      () =>
        execFileSync(process.execPath, [script, '--bundle', bundle, '--output', output], {
          encoding: 'utf8',
          stdio: 'pipe',
          timeout: 10000,
        }),
      (error) => {
        assert.match(error.stderr, expected);
        assert.doesNotMatch(error.stderr, /browser_capture_started/);
        return true;
      },
    );
  }
  checks.push(
    name +
      ' change replay rejects intermediate drift and a matching hash with a different final value',
  );
}

try {
  const valid = await fixture('valid');
  const verified = await verifyBuildPublication(request(valid));
  assert.equal(verified.files.size, valid.files.size);
  assert.equal(verified.webHash, valid.provenance.payloads.web);
  checks.push('Valid complete format2 publication admitted');
  checkPairedReleases();
  assert.equal((await initVerifiedBindings(verified)).fixture, true);
  await checkSelectedGame();
  await checkTickReads(true);
  await checkTickReads(false);

  await writeFile(join(valid.project, 'engine.toml'), '');
  const metadata = { path: 'scenes/main.scene.json', build_id: valid.buildId };
  assert.equal(recordedScenePath(metadata), metadata.path);
  assert.throws(() => recordedScenePath({ path: '../other' }), /project-relative scene path/);
  await writeFile(
    join(valid.project, '.engine/build-status-dev.json'),
    JSON.stringify({ build_id: '0'.repeat(64) }),
  );
  assert.equal(
    await withPlaytestBindings({ project: valid.project, metadata }, (module) =>
      assert(module.fixture),
    ),
    valid.buildId,
  );
  await assert.rejects(
    withPlaytestBindings(
      { project: valid.project, metadata: { ...metadata, build_id: '0'.repeat(64) } },
      () => assert.fail('Absent publication executed'),
    ),
    /missing or incomplete/,
  );
  await assert.rejects(
    withPlaytestBindings(
      {
        project: valid.project,
        metadata: { build: { build_id: valid.buildId, source_hash: '0'.repeat(64) } },
      },
      () => assert.fail('Different publication executed'),
    ),
    /source hash differs/,
  );
  checks.push(
    'Playtest uses its verified original publication while a different build is selected',
  );

  const capable = await fixture('capture-capable', true);
  await verifyBuildPublication(request(capable));
  delete capable.provenance.native_capture;
  await writeFile(join(capable.base, 'provenance.json'), JSON.stringify(capable.provenance));
  await assert.rejects(verifyBuildPublication(request(capable)), /Recomputed publication identity/);
  checks.push('Native capture capability is bound to the publication identity');

  const stamped = await fixture('with-bom', false, '', `\uFEFF${marker}\n`);
  await verifyBuildPublication(request(stamped));
  const inserted = await fixture('added-bom');
  assert.notEqual(stamped.buildId, inserted.buildId);
  const app = Buffer.concat([Buffer.from('\uFEFF'), inserted.files.get('app.js')]);
  inserted.files.set('app.js', app);
  await writeFile(join(inserted.web, 'app.js'), app);
  inserted.provenance.payloads.web = hashStringMap(
    [...inserted.files].map(([path, bytes]) => [path, sha256(bytes)]),
  );
  await writeFile(join(inserted.base, 'provenance.json'), JSON.stringify(inserted.provenance));
  await assert.rejects(verifyBuildPublication(request(inserted)), /Normalized browser publication/);
  checks.push('Studio source identity preserves a leading UTF-8 byte order mark');

  const mutations = [
    [
      'javascript',
      async (item) =>
        writeFile(
          join(item.web, 'pkg/engine_web.js'),
          'throw new Error("UNVERIFIED_EXECUTION");\n',
        ),
      /Full browser publication differs/,
    ],
    [
      'host-javascript',
      async (item) =>
        writeFile(join(item.web, 'game-host.js'), 'throw new Error("UNVERIFIED_EXECUTION");\n'),
      /Full browser publication differs/,
    ],
    [
      'wasm',
      async (item) => writeFile(join(item.web, 'pkg/engine_web_bg.wasm'), 'changed Wasm'),
      /Wasm payload differs/,
    ],
    [
      'provenance',
      async (item) =>
        writeFile(
          join(item.base, 'provenance.json'),
          JSON.stringify({ ...item.provenance, source_hash: sha256('different source') }),
        ),
      /Source identity differs/,
    ],
    [
      'extra-file',
      async (item) =>
        writeFile(join(item.web, 'injected.js'), 'throw new Error("UNVERIFIED_EXECUTION");\n'),
      /Full browser publication differs/,
    ],
  ];
  for (const [name, mutate, expected] of mutations) {
    const item = await fixture(name);
    await mutate(item);
    await assert.rejects(verifyBuildPublication(request(item)), expected);
    await rejectCaptureEntrypoints(item, name, expected);
    checks.push(`${name}: helper and both capture entrypoints reject before execution`);
  }

  const forged = await fixture('forged-hashes');
  forged.files.set('pkg/engine_web.js', Buffer.from('export const changed = true;\n'));
  await writeFile(join(forged.web, 'pkg/engine_web.js'), forged.files.get('pkg/engine_web.js'));
  forged.provenance.payloads.web = hashStringMap(
    [...forged.files].map(([path, bytes]) => [path, sha256(bytes)]),
  );
  forged.provenance.web_source_hash = hashStringMap(
    [...forged.files].map(([path, bytes]) => [
      path,
      sha256(path === 'app.js' ? Buffer.from(`${marker}\n`) : bytes),
    ]),
  );
  await writeFile(join(forged.base, 'provenance.json'), JSON.stringify(forged.provenance));
  await assert.rejects(
    verifyBuildPublication(request(forged)),
    /Recomputed publication identity differs/,
  );
  checks.push('Coherently forged web payload hashes cannot retain the pinned build identity');

  const linked = await fixture('symlink');
  await symlink(join(linked.web, 'app.js'), join(linked.web, 'alias.js'));
  await assert.rejects(verifyBuildPublication(request(linked)), /cannot contain symlinks/);
  checks.push('Symlinked browser payload rejected');

  const frozen = await stageVerifiedWeb(verified);
  try {
    await writeFile(
      join(valid.web, 'pkg/engine_web.js'),
      'throw new Error("UNVERIFIED_EXECUTION");\n',
    );
    const module = await import(pathToFileURL(join(frozen.root, 'pkg/engine_web.js')));
    assert.equal(module.fixture, true);
    assert.deepEqual(
      await readFile(join(frozen.root, 'pkg/engine_web.js')),
      verified.files.get('pkg/engine_web.js'),
    );
  } finally {
    await frozen.dispose();
  }
  checks.push('Execution snapshot retains verified bytes after original publication changes');

  assert.equal(
    hashStringMap([
      ['2', 'two'],
      ['10', 'ten'],
      ['1', 'one'],
      ['𐀀', 'astral'],
      ['', 'bmp'],
    ]),
    sha256('{"1":"one","10":"ten","2":"two","":"bmp","𐀀":"astral"}'),
  );
  checks.push('Rust UTF8 map ordering and integer-like keys reproduced exactly');
  console.log(JSON.stringify({ passed: true, checks }, null, 2));
} finally {
  await rm(temporary, { recursive: true, force: true });
}
