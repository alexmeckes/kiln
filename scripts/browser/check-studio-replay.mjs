// Drive the real CLI, project service, Studio Wasm and downloaded regression
// against a private copy of Prism Dash. No fixture project is edited.
import assert from 'node:assert/strict';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { launchBrowser, openPreview, withTimeout } from './performance-browser.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const engine = resolve(process.env.KILN_BIN || join(root, 'target/debug/kiln'));
const project = await mkdtemp(join(tmpdir(), 'kiln-studio-replay-'));
const source = await readFile(join(root, 'examples/scripted-arcade/scenes/main.scene.json'));
const run = (command, ...args) => {
  const envelope = JSON.parse(
    execFileSync(engine, [command, '--project', project, ...args], {
      encoding: 'utf8',
      timeout: 60_000,
      maxBuffer: 16 * 1024 * 1024,
    }),
  );
  assert.equal(envelope.ok, true);
  return envelope.result;
};
let browser, service, page;
const errors = [];
try {
  // A real scripted manifest must use the SDK web bindings without Cargo.
  await writeFile(
    join(project, 'engine.toml'),
    'format_version = 1\nname = "Studio Replay"\nruntime = "scripted"\nentry_scene = "scene.json"\n',
  );
  await writeFile(join(project, 'scene.json'), source);
  const report = run(
    'playtest',
    '--scene',
    'scene.json',
    '--policy',
    'weighted',
    '--actions',
    'dash',
    '--weights',
    '{"dash":{"weight":1,"value":1,"hold_ticks":12}}',
    '--runs',
    '2',
    '--max-ticks',
    '12',
    '--replay',
    'first',
    '--compact',
  );
  const { scenario, verified } = report.replay;
  assert(verified && report.passed);
  assert.equal(scenario.ticks, 12);
  assert(scenario.actions.every((input) => input.actions.dash === 1));
  service = spawn(
    engine,
    ['serve', '--project', project, '--web', join(root, 'web'), '--port', '0'],
    { stdio: ['ignore', 'ignore', 'pipe'] },
  );
  const ready = new Promise((yes, no) => {
    service.once('error', no);
    service.once('exit', (code) => no(new Error('Studio service exited with code ' + code)));
    createInterface({ input: service.stderr }).on('line', (line) => {
      try {
        const event = JSON.parse(line);
        if (event.event === 'server_ready') yes(event.url);
      } catch {
        console.error(line);
      }
    });
  });
  const url = await withTimeout(ready, 30_000, 'Studio readiness');
  browser = await launchBrowser({ software: true });
  page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  page.on('pageerror', (error) => errors.push(error.message));
  await openPreview(page, url + '/?scene=scene.json&backend=webgl', { studio: true });
  await page.locator('[data-bottom="tests"]').click();
  const open = async (value) => {
    await page.locator('#replay-file').setInputFiles({
      name: 'recording.json',
      mimeType: 'application/json',
      buffer: Buffer.from(JSON.stringify(value)),
    });
    await page.waitForFunction(
      () =>
        /Hashes match|First difference/.test(
          document.querySelector('#replay-status').textContent,
        ) || document.querySelector('#replay-status').classList.contains('error'),
    );
    return page.textContent('#replay-status');
  };
  const live = () => page.evaluate(() => window.engineStudio.state().state_hash);
  const original = await live();
  assert.match(await open({ ok: true, result: report }), /Hashes match through input 12/);
  assert.match(await page.textContent('#replay-title'), /weighted/);
  assert.equal(await page.textContent('#replay-value'), '12');
  await page.click('#replay-explain');
  await page.waitForFunction(() => !document.querySelector('#replay-explain').disabled);
  assert.match(await page.textContent('#replay-writer'), /Input 12/);
  await page.fill('#replay-pointer', '/resources/engine.script_state@1/globals/dash_count');
  assert.equal(await page.textContent('#replay-value'), '1');
  await page.click('#replay-explain');
  await page.waitForFunction(() => !document.querySelector('#replay-explain').disabled);
  assert.match(await page.textContent('#replay-writer'), /Input 1 · .*Runner/);
  assert.equal(await page.textContent('#replay-jump'), 'Go to input 1');
  const visible = await page.evaluate(() => {
    const panel = document.querySelector('#tests-panel').getBoundingClientRect();
    return ['#replay-review summary', '#replay-status'].every((selector) => {
      const rect = document.querySelector(selector).getBoundingClientRect();
      return rect.top >= panel.top && rect.bottom <= panel.bottom;
    });
  });
  assert(visible, 'The result and review action should fit in the open panel.');
  await page.click('#replay-jump');
  await page.waitForFunction(() => document.querySelector('#replay-at').value === '1');
  assert.equal(await page.textContent('#replay-tick'), 'of 12 · tick 1');
  assert(await page.isDisabled('#replay-save'));
  await page.fill('#replay-at', '12');
  await page.locator('#replay-at').blur();
  await page.waitForFunction(() => !document.querySelector('#replay-save').disabled);
  await page.fill('#replay-pointer', '/tick');
  assert.equal(await live(), original);

  await page.click('#replay-review summary');
  await page.fill('#replay-expected', '12');
  const [download] = await Promise.all([page.waitForEvent('download'), page.click('#replay-save')]);
  const candidate = join(project, 'downloaded.scenario.json');
  await download.saveAs(candidate);
  const edited = JSON.parse(await readFile(candidate, 'utf8'));
  assert.deepEqual(edited.assertions, [{ path: '/tick', op: 'eq', value: 12 }]);
  assert.deepEqual(edited.actions, scenario.actions);
  assert.equal(edited.playtest.hashes, undefined);
  const checked = run('scenario', '--request', candidate);
  assert(checked.passed && checked.continuation.passed);
  assert.equal(checked.state_hash, report.replay.final_state_hash);

  const search = JSON.parse(
    await readFile(join(root, 'examples/scripted-arcade/checks/first-hit.json'), 'utf8'),
  );
  search.scenario.path = 'scene.json';
  const failed = spawnSync(
    engine,
    ['explore', '--project', project, '--request', '-', '--compact'],
    {
      input: JSON.stringify(search),
      encoding: 'utf8',
      timeout: 60000,
    },
  );
  assert.equal(failed.status, 1, failed.stderr);
  const result = JSON.parse(failed.stdout);
  assert(result.ok && result.result.verdict === 'counterexample');
  const proof = result.result.counterexample;
  assert.equal(proof.input_boundary, 6);
  assert.deepEqual(
    proof.visual.frames.map((f) => f.at),
    [5, 6, 7],
  );
  assert.equal(proof.visual.frames[1].state_hash, proof.verified.final_state_hash);
  assert.match(await open(result), /Hashes match through input 6/);
  assert.match(await page.textContent('#replay-title'), /avoid_first_hit/);
  await page.click('#visual-replay');
  await page.waitForSelector('#visual-images img');
  assert.match(await page.textContent('#visual-details'), /Tick 6/);
  await page.keyboard.press('ArrowRight');
  assert.match(await page.textContent('#visual-details'), /Tick 7/);
  await page.keyboard.press('Escape');
  await page.waitForSelector('#visual-review', { state: 'hidden' });
  assert.equal(
    await page.inputValue('#replay-pointer'),
    '/resources/engine.script_state@1/globals/hp',
  );
  assert.equal(await page.textContent('#replay-value'), '2');
  await page.click('#replay-explain');
  await page.waitForFunction(() => !document.querySelector('#replay-explain').disabled);
  assert.match(await page.textContent('#replay-writer'), /Input 6 · .*Runner/);
  await page.click('#replay-review summary');
  const [test] = await Promise.all([
    page.waitForEvent('download'),
    page.click('#replay-regression'),
  ]);
  const out = join(project, 'counterexample.scenario.json');
  await test.saveAs(out);
  assert.deepEqual(JSON.parse(await readFile(out, 'utf8')), proof.regression);
  const rerun = spawnSync(engine, ['scenario', '--project', project, '--request', out], {
    encoding: 'utf8',
    timeout: 60000,
  });
  assert.equal(rerun.status, 1, rerun.stderr);
  assert.deepEqual(JSON.parse(rerun.stdout).result.invariants.first_failure, proof.detail);
  assert.equal(await live(), original);

  // Independently exercise the live WebGL preview and its DOM HUD at
  // the very same verified input. Never infer browser pixels from a PNG.
  await page.click('#replay-preview');
  await page.waitForFunction(
    (hash) =>
      window.engineStudio.progress().exact_preview &&
      window.engineStudio.state().state_hash === hash,
    proof.visual.frames[1].state_hash,
  );
  const health = page.locator('#game-ui [data-entity-id="60000000-0000-4000-8000-000000000040"]');
  await health.waitFor({ state: 'visible' });
  assert.match(await health.textContent(), /HP: 2/);
  const beforeImage = await page.evaluate(() => window.engineStudio.checkpoint());
  const browserFrame = await page.locator('#viewport').screenshot({
    path: process.env.KILN_WEBGL_SCREENSHOT,
  });
  assert(browserFrame.length > 0);
  assert.equal(await live(), proof.verified.final_state_hash);
  assert.equal(await page.evaluate(() => window.engineStudio.checkpoint()), beforeImage);
  await page.evaluate(() => window.engineStudio.stop());
  assert.equal(await live(), original);

  const { capture, resumedHashes, midway } = await page.evaluate(
    async ({ source, scenario, save }) => {
      const { PlaytestRecorder } = await import('/playtest-recorder.js');
      const { retainPlaytest } = await import('/playtest-panel.js');
      const { WasmSimulation } = await import('/pkg/engine_web.js');
      const recorder = new PlaytestRecorder();
      const run = new WasmSimulation(source, scenario.seed);
      try {
        recorder.start(run, { path: scenario.path });
        for (const input of scenario.actions) recorder.step(run, input);
        const bundle = recorder.capture();
        await retainPlaytest(bundle, 'none');
        // Reload a native save while dash is held. Treating it as a new
        // press may affect just one frame, then converge at the final hash.
        const restored = run.saved_candidate(JSON.stringify(save));
        try {
          const midway = new PlaytestRecorder();
          midway.start(restored, { path: scenario.path });
          const resumedHashes = [restored.state_hash()];
          for (const input of scenario.actions.slice(scenario.checkpoint_at)) {
            midway.step(restored, input);
            resumedHashes.push(restored.state_hash());
          }
          return { capture: bundle, resumedHashes, midway: midway.capture() };
        } finally {
          restored.free();
        }
      } finally {
        run.free();
      }
    },
    { source: source.toString(), scenario, save: checked.continuation.save },
  );
  assert.deepEqual(capture.hashes, scenario.playtest.hashes);
  assert.deepEqual(resumedHashes, scenario.playtest.hashes.slice(scenario.checkpoint_at));
  await page.click('#replay-latest');
  await page.waitForFunction(
    () =>
      document.querySelector('#replay-title').textContent.startsWith('Browser recording') &&
      document
        .querySelector('#replay-status')
        .textContent.includes('Hashes match through input 12'),
  );
  assert.equal(await live(), original);

  // A recording begun from a save has its own input numbers. The native
  // writer trace must use that save too, while displaying absolute game ticks.
  assert.match(await open(midway), /Hashes match through input 6/);
  assert.equal(await page.inputValue('#replay-at'), '6');
  assert.equal(await page.textContent('#replay-tick'), 'of 6 · tick 12');
  assert.equal(await page.textContent('#replay-value'), '12');
  await page.click('#replay-explain');
  await page.waitForFunction(() => !document.querySelector('#replay-explain').disabled);
  assert.match(await page.textContent('#replay-writer'), /Input 6.*11 → 12/);
  assert.equal(await live(), original);

  // Check the same browser bundle against the offline, create-only promotion tool.
  const capturePath = join(project, 'recording.json');
  const assertions = join(project, 'expectations.json');
  const regression = join(project, 'reviewed.scenario.json');
  await writeFile(capturePath, JSON.stringify(capture));
  await writeFile(assertions, JSON.stringify(edited.assertions));
  const promote = (dest, ...args) =>
    execFileSync(
      process.execPath,
      [
        join(root, 'scripts/playtest-regression.mjs'),
        '--pkg',
        join(root, 'web/pkg'),
        '--recording',
        capturePath,
        '--assertions',
        assertions,
        '--start',
        'fresh',
        '--output',
        dest,
        ...args,
      ],
      { encoding: 'utf8', stdio: 'pipe', timeout: 60_000 },
    );
  assert.equal(JSON.parse(promote(regression)).passed, true);
  assert.throws(() => promote(regression), /EEXIST/);
  assert.equal(run('scenario', '--request', regression).state_hash, report.replay.final_state_hash);
  const rejected = join(project, 'bad.scenario.json');
  assert.throws(() => promote(rejected, '--path', '../scene.json'), /project-relative/);
  for (const [number, error] of [
    ['1e400', /finite numbers/],
    ['9007199254740993', /exact integers/],
  ]) {
    await writeFile(assertions, '[{"path":"/tick","op":"eq","value":' + number + '}]');
    assert.throws(() => promote(rejected), error);
    await assert.rejects(readFile(rejected), { code: 'ENOENT' });
  }
  await writeFile(assertions, JSON.stringify(edited.assertions));
  capture.hashes[5] = '0'.repeat(64);
  await writeFile(capturePath, JSON.stringify(capture));
  assert.throws(() => promote(rejected), /Replay divergence at boundary 5/);
  await assert.rejects(readFile(rejected), { code: 'ENOENT' });

  // Scrub past several checkpoints in both directions. Releasing the idle
  // cursor must leave the recording open and the live editor untouched.
  const longer = run(
    'playtest',
    '--scene',
    'scene.json',
    '--policy',
    'noop',
    '--runs',
    '1',
    '--max-ticks',
    '95',
    '--replay',
    'first',
  );
  assert.equal(longer.replay.verified, true);
  assert.match(await open(longer), /Hashes match through input 95/);
  await page.fill('#replay-pointer', '/state_hash');
  for (const at of [74, 31, 32, 94, 1, 95]) {
    if (at === 1) await page.evaluate(() => window.dispatchEvent(new Event('pagehide')));
    await page.locator('#replay-scrub').evaluate((slider, input) => {
      slider.value = String(input);
      slider.dispatchEvent(new Event('input'));
      slider.dispatchEvent(new Event('change'));
    }, at);
    await page.waitForFunction(() => !document.querySelector('#replay-preview').disabled);
    assert.equal(await page.inputValue('#replay-at'), String(at));
    assert.equal(
      await page.textContent('#replay-value'),
      JSON.stringify(longer.replay.scenario.playtest.hashes[at]),
    );
    assert.equal(await page.isEnabled('#replay-save'), at === 95);
    assert.equal(await live(), original);
  }

  // Inject a recorded step failure after three real inputs. Wasm may inspect
  // the prefix, but the failed input must never become the fourth frame.
  const fault = {
    ...report,
    passed: false,
    replay: {
      policy: report.replay.policy,
      selector: 'first_fault',
      episode_index: 0,
      seed: scenario.seed,
      outcome: 'fault',
      verified: false,
      completed_inputs: 3,
      completed_actions: scenario.actions.slice(0, 3),
      completed_hashes: scenario.playtest.hashes.slice(0, 4),
      failure: {
        boundary: 3,
        reproduced: true,
        last_completed_hash: scenario.playtest.hashes[3],
        input: scenario.actions[3],
        error: 'fixture failure',
      },
    },
  };
  assert.match(
    await open(fault),
    /Failed after 3 inputs.*Same fault on retry.*Attempted.*fixture failure/,
  );
  assert.equal(await page.inputValue('#replay-at'), '3');
  assert.equal(await page.textContent('#replay-value'), '3');
  assert(await page.isEnabled('#replay-preview'));
  assert(await page.isDisabled('#replay-save'));
  assert.equal(await live(), original);
  fault.replay.failure.reproduced = false;
  fault.replay.failure.divergence = { kind: 'missing_fault', boundary: 3 };
  assert.match(await open(fault), /Retry differed at input 3/);
  assert(await page.isDisabled('#replay-save'));

  const changed = structuredClone(scenario);
  changed.playtest.hashes[4] = '0'.repeat(64);
  assert.match(await open(changed), /First difference at input 4/);
  assert(await page.isDisabled('#replay-preview'));
  assert(await page.isDisabled('#replay-save'));
  assert.equal(await live(), original);
  await page.fill('#replay-at', '3');
  await page.press('#replay-at', 'Enter');
  await page.locator('#replay-at').blur();
  await page.waitForFunction(() => !document.querySelector('#replay-preview').disabled);
  // Jump onto the damaged input and back before either promise settles.
  // The failed step must not leak into the most recent valid request.
  await page.locator('#replay-scrub').evaluate((slider) => {
    for (const at of [4, 3]) {
      slider.value = String(at);
      slider.dispatchEvent(new Event('input'));
      slider.dispatchEvent(new Event('change'));
    }
  });
  await page.waitForFunction(
    () =>
      !document.querySelector('#replay-preview').disabled ||
      document.querySelector('#replay-status').classList.contains('error'),
  );
  assert.match(await page.textContent('#replay-status'), /Hashes match through input 3/);
  assert.equal(await page.textContent('#replay-value'), '3');
  assert(await page.isDisabled('#replay-save'));
  await page.click('#replay-preview');
  await page.waitForFunction(
    (hash) => window.engineStudio.state().state_hash === hash,
    scenario.playtest.hashes[3],
  );
  await checkVisualReview();
  assert.deepEqual(await readFile(join(project, 'scene.json')), source);
  assert.deepEqual(errors, []);
  console.log(
    'Studio checked native/Wasm replay, causal writer, reviewed download, first difference and exact preview without changing the authored file.',
  );
} catch (error) {
  console.error(
    errors,
    await page
      ?.locator('#tests-panel')
      .textContent({ timeout: 1000 })
      .catch(() => null),
  );
  throw error;
} finally {
  await browser?.close();
  if (service && service.exitCode === null && service.pid) {
    const closed = new Promise((done) => service.once('exit', done));
    service.kill();
    await withTimeout(closed, 5000, 'Studio shutdown').catch(() => service.kill('SIGKILL'));
  }
  await rm(project, { recursive: true, force: true });
}

// Exercise the same capture, evidence service, measured checks and review
// protocol used on a real project, with an unpublished HUD move in our copy.
async function checkVisualReview() {
  const policy = JSON.parse(
    await readFile(join(root, 'examples/scripted-arcade/checks/visual.json')),
  );
  policy.cases[0].scenario.path = 'scene.json';
  await mkdir(join(project, 'checks'));
  await writeFile(join(project, 'checks/visual.json'), JSON.stringify(policy));
  const viewed = (n) =>
    page.waitForFunction(
      (n) => document.querySelector('#visual-count').textContent.startsWith(n + ' of '),
      n,
    );
  await page.click('#visual-check');
  await page.waitForSelector('#visual-review[open]');
  await viewed(1);
  assert.equal(await page.locator('#visual-at option').count(), 6);
  assert.match(await page.textContent('#visual-rules'), /HP: 3/);
  await page.selectOption('#visual-at', { index: 4 });
  await viewed(2);
  assert.match(await page.textContent('#visual-rules'), /HP: 2.*contrast/);
  assert(await page.isHidden('#visual-signoff'));
  await page.click('#visual-close');

  const entity = '60000000-0000-4000-8000-000000000040';
  const component = 'engine.ui@1';
  const pointer = '/rect/1';
  const request = {
    operation: 'repair',
    target: { entity, component, pointer },
    proposals: [36],
    check: {
      scenario: {
        path: 'scene.json',
        ticks: 1,
        assertions: [
          {
            path: '/scene/entities/' + entity + '/components/' + component + pointer,
            op: 'eq',
            value: 36,
          },
        ],
      },
    },
  };
  const response = spawnSync(
    engine,
    ['loop', '--project', project, '--request', '-', '--compact'],
    {
      input: JSON.stringify(request),
      encoding: 'utf8',
      timeout: 120000,
    },
  );
  const { result, error } = JSON.parse(response.stdout);
  assert.equal(result?.status, 'review_required', JSON.stringify(error ?? result?.attempts));
  const review = result.verification.visual;
  // An imported report cannot choose which PNGs an approval will cover.
  const expected = review.candidate.frames[1].png_sha256;
  review.candidate.frames[1].png_sha256 = '0'.repeat(64);
  await page.locator('#visual-file').setInputFiles({
    name: 'preview.json',
    mimeType: 'application/json',
    buffer: Buffer.from(JSON.stringify(result)),
  });
  await page.waitForSelector('#visual-signoff');
  await viewed(1);
  // Deliver the old close event after reopening, even on fast hosts.
  await page.locator('#visual-review').evaluate((dialog) => {
    const closed = new Promise((done) =>
      dialog.addEventListener('close', () => done(), { once: true }),
    );
    dialog.close();
    dialog.showModal();
    return closed;
  });
  assert.equal(await page.locator('#visual-images img').count(), 2);
  assert.equal(
    await page.locator('#visual-images a').last().getAttribute('href'),
    '/api/visual/' + expected,
  );
  assert(await page.isDisabled('#visual-export'));
  await page.click('#visual-diff');
  assert.equal(
    await page.locator('#visual-images img').last().getAttribute('alt'),
    'Changed pixels',
  );
  await page.click('#visual-diff');
  await page.fill('#visual-reviewer', 'test fixture');
  await page.fill('#visual-notes', 'Simulated inspection of the HUD move.');
  await page.check('#visual-approved');
  assert(await page.isDisabled('#visual-export'));
  const count = await page.locator('#visual-at option').count();
  assert.equal(count, 9);
  let seen = 1;
  for (let index = 0; index < count; index++) {
    if (index === 1) continue;
    await page.selectOption('#visual-at', { index });
    await viewed(++seen);
    assert.equal(await page.locator('#visual-images img').count(), 2);
    if (index >= 3) {
      const pair = review.cases[0].comparison.frames[index - 3];
      assert.equal(
        await page.locator('#visual-images a').first().getAttribute('href'),
        '/api/visual/' + pair.baseline,
      );
      assert.match(await page.textContent('#visual-details'), /Aligned to candidate inputs/);
    }
  }
  await page.uncheck('#visual-approved');
  assert(await page.isDisabled('#visual-export'));
  await page.check('#visual-approved');
  const [approval] = await Promise.all([
    page.waitForEvent('download'),
    page.click('#visual-export'),
  ]);
  const path = join(project, 'review.json');
  await approval.saveAs(path);
  assert.deepEqual(JSON.parse(await readFile(path)), {
    approved: true,
    reviewer: 'test fixture',
    notes: 'Simulated inspection of the HUD move.',
    evidence_id: review.evidence_id,
  });
  await page.selectOption('#visual-at', { index: 1 });
  await page.waitForFunction(() =>
    [...document.querySelectorAll('#visual-images img')].every((img) => img.naturalWidth > 0),
  );
  if (process.env.KILN_REVIEW_SCREENSHOT) {
    await page.locator('#visual-review').screenshot({ path: process.env.KILN_REVIEW_SCREENSHOT });
  }
  await page.setViewportSize({ width: 480, height: 800 });
  assert(await page.locator('#visual-review').evaluate((d) => d.scrollWidth <= d.clientWidth + 1));
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.click('#visual-close');
  // Missing bytes must never count as having inspected a frame.
  await rm(join(project, '.engine/evidence/visual/' + expected + '.png'));
  await page.locator('#visual-file').setInputFiles({
    name: 'preview.json',
    mimeType: 'application/json',
    buffer: Buffer.from(JSON.stringify(result)),
  });
  await page.waitForSelector('#visual-signoff');
  await page.waitForFunction(
    () => /Missing or damaged/.test(document.querySelector('#visual-issue').textContent),
    null,
    { timeout: 10000 },
  );
  assert(await page.isDisabled('#visual-export'));
  await page.click('#visual-close');
}
