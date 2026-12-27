// Actual IndexedDB connections, isolated origin, production save classes. Only
// the simulation and the two injected storage failures are stand-ins. No export
// or GPU is needed. Run with node scripts/browser/check-ship-recovery.mjs [webkit].
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { loadBrowserTools } from './browser-tools.mjs';

const kind = process.argv[2] ?? 'chromium';
assert(['chromium', 'webkit', 'firefox'].includes(kind));
const browser = await loadBrowserTools()[kind].launch();
const checks = [];
try {
  const context = await browser.newContext();
  const origin = 'https://kiln.test';
  await context.route('**/*', async (route) => {
    const { pathname } = new URL(route.request().url());
    if (pathname === '/')
      return route.fulfill({ contentType: 'text/html', body: '<!doctype html>' });
    if (!/^\/(ship\/)?[\w-]+\.js$/.test(pathname)) return route.abort();
    const body = await readFile(new URL(`../../web${pathname}`, import.meta.url));
    return route.fulfill({ contentType: 'text/javascript', body });
  });

  async function pageWithStorage() {
    const page = await context.newPage();
    await page.goto(origin);
    await page.evaluate(async () => {
      const { SaveSlots } = await import('/game-host.js');
      const { ProgressSlots } = await import('/progress-storage.js');
      const { ShipPersistence } = await import('/ship/persistence.js');
      window.openGame = (app) => {
        const saves = new SaveSlots('ship', app);
        let tick = 0;
        const game = {
          current_tick: () => tick,
          progress_catalog_json: () => '{"game_id":"g"}',
          prepare_progress: () => '{"preparation_hash":"valid"}',
          save_game: () => JSON.stringify({ format: 'engine-save', checkpoint: { tick } }),
          save_progress: () =>
            JSON.stringify({ format: 'engine-progress-save', game_id: 'g', tick }),
        };
        const persistence = new ShipPersistence({
          simulation: () => game,
          prepare: (json) => JSON.parse(json),
          install: (save) => {
            tick = save.checkpoint?.tick ?? save.tick;
          },
          saves: () => saves,
          progress: (id) => new ProgressSlots(`ship:${app}`, id),
        });
        return {
          saves,
          persistence,
          game,
          advance: (to) => {
            tick = to;
          },
        };
      };
    });
    return page;
  }

  const [reader, writer, observer] = await Promise.all(Array.from({ length: 3 }, pageWithStorage));
  const put = (app, slot, json) =>
    writer.evaluate(
      async ({ app, slot, json }) => {
        const { saves } = window.openGame(app);
        await saves.operation('readwrite', (store) =>
          store.put({ id: saves.prefix + slot, slot, json }),
        );
      },
      { app, slot, json },
    );
  const records = (app) =>
    observer.evaluate(async (app) => {
      const { saves } = window.openGame(app);
      const all = await saves.operation('readonly', (store) => store.getAll());
      return Object.fromEntries(
        all.filter(({ id }) => id.startsWith(saves.prefix)).map((item) => [item.slot, item]),
      );
    }, app);

  await reader.exposeFunction('betweenInspectionAndWrite', async (app) => {
    if (app === 'source') await put(app, 'resume', 'replacement');
    if (app === 'target' || app === 'full') await put(app, 'quarantine:0', 'protected');
    if (app === 'full') await put(app, 'quarantine:1', 'also protected');
  });
  for (const app of ['source', 'target', 'full', 'abort']) {
    await put(app, 'resume', 'broken');
    const outcome = await reader.evaluate(async (app) => {
      const { saves, persistence } = window.openGame(app);
      const update = saves.update.bind(saves);
      saves.update = async (...args) => {
        saves.update = update;
        await window.betweenInspectionAndWrite(app);
        return update(...args);
      };
      // Force an exception after the destination put has been enqueued. The real
      // browser must roll back the whole transaction, including that put.
      const remove = IDBObjectStore.prototype.delete;
      if (app === 'abort')
        IDBObjectStore.prototype.delete = () => {
          throw new DOMException('Injected write failure', 'QuotaExceededError');
        };
      try {
        return await persistence.restore();
      } finally {
        IDBObjectStore.prototype.delete = remove;
      }
    }, app);
    const saved = await records(app);
    if (app === 'target') {
      assert.equal(saved.resume, undefined);
      assert.equal(saved['quarantine:0'].json, 'protected');
      assert.equal(saved['quarantine:1'].json, 'broken');
      assert.deepEqual(outcome.quarantined, ['quarantine:1']);
    } else if (app === 'full') {
      assert.equal(outcome.source, 'recovery');
      assert.equal(saved.resume.json, 'broken');
      assert.equal(saved['quarantine:0'].json, 'protected');
      assert.equal(saved['quarantine:1'].json, 'also protected');
    } else {
      assert.equal(outcome.storage, 'unavailable');
      assert.equal(saved.resume.json, app === 'source' ? 'replacement' : 'broken');
      assert.equal(saved['quarantine:0'], undefined);
    }
    checks.push(app);
  }

  // A request can fail asynchronously, after the guarded callback returned.
  // Queue a real duplicate-key error after a successful write. Require the
  // caller to see the cause only after the browser has aborted the transaction.
  await put('duplicate', 'resume', 'protected');
  const duplicate = await reader.evaluate(async () => {
    const { saves } = window.openGame('duplicate');
    let aborted = false;
    try {
      await saves.update([saves.key('resume')], (store, item) => {
        // Observe capture on the parent, before the transaction's own handler.
        store.transaction.db.addEventListener('abort', () => (aborted = true), {
          capture: true,
          once: true,
        });
        store.put({ id: saves.key('other'), slot: 'other', json: 'uncommitted' });
        store.add(item);
      });
    } catch (error) {
      return { error: error?.name, aborted };
    }
  });
  assert.deepEqual(duplicate, { error: 'ConstraintError', aborted: true });
  const rolledBack = await records('duplicate');
  assert.equal(rolledBack.resume.json, 'protected');
  assert.equal(rolledBack.other, undefined);
  checks.push('asynchronous abort');

  const failed = await writer.evaluate(async () => {
    const { persistence, game, advance } = window.openGame('interrupted');
    await persistence.restore();
    advance(30);
    await persistence.flush('hidden');
    advance(120);
    game.save_game = () => {
      throw new Error('Exact capture failed');
    };
    const put = IDBObjectStore.prototype.put;
    IDBObjectStore.prototype.put = function (item) {
      if (item.slot === 'ship-meta') throw new Error('Interrupted metadata write');
      return put.call(this, item);
    };
    try {
      return await persistence.flush('hidden');
    } finally {
      IDBObjectStore.prototype.put = put;
    }
  });
  assert.equal(failed.exact.ok, false);
  assert.equal(failed.progress.ok, true);
  const survived = await records('interrupted');
  assert.equal(survived.resume.tick, 30);
  assert.equal(JSON.parse(survived['ship-meta'].json).ring_next, 1);
  const restored = await reader.evaluate(() =>
    window.openGame('interrupted').persistence.restore(),
  );
  assert.equal(restored.source, 'progress');
  assert.equal(restored.tick, 120);
  checks.push('interrupted');

  // Both pages have seen the same original pass. Either may win the race,
  // but the resulting exact and progress records must come from one page.
  const pages = [reader, writer];
  await Promise.all(
    pages.map((page) =>
      page.evaluate(async () => {
        window.racing = window.openGame('race');
        await window.racing.persistence.restore();
      }),
    ),
  );
  const results = await Promise.all(
    pages.map((page, index) =>
      page.evaluate((tick) => {
        window.racing.advance(tick);
        return window.racing.persistence.flush('pagehide');
      }, [31, 124][index]),
    ),
  );
  const winners = results.filter((result) => result.exact?.ok);
  assert.equal(winners.length, 1);
  const [winner] = winners;
  assert.equal(winner.progress.ok, true);
  const loser = results.find((result) => !result.exact.ok);
  assert.equal(loser.exact.ok, false);
  assert.match(loser.exact.error, /Another page saved/);
  // The progress revision can detect the winner before the pass comparison.
  assert.equal(loser.progress.ok, false);
  assert.match(loser.progress.error, /Another page saved|Progress slot changed/);
  const committed = await records('race');
  const progress = Object.values(committed).find((item) => item.format === 'engine-progress-save');
  assert.equal(JSON.parse(progress.json).tick, winner.exact.tick);
  assert.equal(committed.resume.tick, winner.exact.tick);
  assert.equal(committed.resume.ship_generation, progress.ship_generation);
  const reload = await observer.evaluate(() => window.openGame('race').persistence.restore());
  assert.equal(reload.source, 'resume');
  assert.equal(reload.tick, winner.exact.tick);
  checks.push('concurrent autosaves');
  console.log(JSON.stringify({ passed: true, browser: kind, checks }));
} finally {
  await browser.close();
}
