import { prepareUiImages } from './game-host-ui-images.js';
import { prepareMeasuredUiFonts } from './game-host-ui.js';

// Runtime-only helpers shared by the exported player and evidence capture.
// No project service, source editing or Studio modules are imported here.
export async function loadRenderAssets(
  renderer,
  simulation,
  assetUrl = (id) => `./assets/${id}`,
  options = {},
) {
  const checkCurrent = () => {
    if (options.signal?.aborted || (options.isCurrent && !options.isCurrent()))
      throw new DOMException('The runtime installation was superseded', 'AbortError');
  };
  checkCurrent();
  if (simulation.needs_chunk_pages?.()) {
    const planJson = simulation.chunk_page_plan_json();
    const plan = JSON.parse(planJson);
    const assets = [
      ...new Set([...plan.owners, ...(plan.terrain || [])].flatMap((owner) => owner.assets)),
    ].sort();
    if (assets.length > 512) throw new Error('Chunk delivery exceeds its asset bound');
    const pages = {};
    let total = 0;
    for (const id of assets) {
      if (!/^[0-9a-f]{64}$/.test(id)) throw new Error('Invalid chunk content identity');
      checkCurrent();
      const response = await fetch(assetUrl(id), { signal: options.signal });
      if (!response.ok) throw new Error(`Chunk page ${id} failed: HTTP ${response.status}`);
      const terrainPage = (plan.terrain || []).some((owner) => owner.assets.includes(id));
      const bytes = await readBounded(response, terrainPage ? 2 * 1024 * 1024 : 64 * 1024);
      total += bytes.byteLength;
      if (total > 8 * 1024 * 1024) throw new Error('Chunk delivery exceeds 8 MiB');
      pages[id] = new TextDecoder('utf-8', { fatal: true }).decode(bytes);
    }
    checkCurrent();
    let candidate = simulation.chunk_pages_candidate(planJson, JSON.stringify(pages));
    try {
      if (candidate.needs_chunk_pages()) throw new Error('Incomplete chunk page admission');
      await loadRenderAssets(renderer, candidate, assetUrl, options);
      checkCurrent();
      renderer.draw(candidate);
      const consumed = candidate;
      candidate = null;
      simulation.activate_chunk_pages(consumed);
    } finally {
      candidate?.free();
    }
  }
  await prepareMeasuredUiFonts(simulation, options);
  await prepareUiImages(simulation, assetUrl, options);
  checkCurrent();
  // Programs declare texture dependencies. Resolve textures only after program
  // admission so an exported material never relies on an unrelated cache entry.
  const groups = [
    ['missing_assets', 'import_glb', 'mesh'],
    ['missing_instance_tables', 'import_instance_table', 'instance_table'],
    ['missing_material_programs', 'import_material_program', 'material_program'],
    ['missing_textures', 'import_texture', 'texture'],
  ];
  for (const [missing, method, kind] of groups) {
    if (!renderer[missing]) continue;
    for (const id of JSON.parse(renderer[missing](simulation))) {
      if (!/^[0-9a-f]{64}$/.test(id)) throw new Error('Invalid content-addressed render asset');
      checkCurrent();
      const bytes = options.preloader
        ? await options.preloader.read(id, assetUrl(id), options.signal)
        : options.loadBytes
          ? await options.loadBytes(id, options.signal)
          : await loadAssetBytes(id, assetUrl(id), options.signal);
      checkCurrent();
      const metadata = JSON.parse((await renderer[method](id, new Uint8Array(bytes))) || '{}');
      checkCurrent();
      options.onImport?.({
        id,
        kind,
        metadata,
        bytes: bytes.byteLength,
      });
    }
  }
  if (renderer.prepare_scene_render_pipeline) {
    await renderer.prepare_scene_render_pipeline(simulation);
    checkCurrent();
  }
}

// Fetch bounded HTTP Range spans from a MOLDPAK1 archive and ingest them into a WasmMoldPackSession.
export async function fetchMoldPackRanges(session, packUrl, ranges, options = {}) {
  let total = 0;
  const maxBytes = options.maxBytes ?? 64 * 1024 * 1024;
  for (const { offset, len } of ranges) {
    if (!Number.isSafeInteger(offset) || !Number.isSafeInteger(len) || offset < 0 || len < 0)
      throw new Error('Invalid MOLDPAK1 byte range');
    if (len === 0) continue;
    const end = offset + len - 1;
    const response = await fetch(packUrl, {
      headers: { Range: `bytes=${offset}-${end}` },
      signal: options.signal,
    });
    if (response.status !== 206 && response.status !== 200)
      throw new Error(`MOLDPAK1 range ${offset}-${end} failed: HTTP ${response.status}`);
    const bytes = await readBounded(response, len);
    const slice = response.status === 200 ? bytes.subarray(offset, offset + len) : bytes;
    if (slice.byteLength !== len)
      throw new Error(
        `MOLDPAK1 range ${offset}-${end} returned ${slice.byteLength} bytes (expected ${len})`,
      );
    total += slice.byteLength;
    if (total > maxBytes) throw new Error('MOLDPAK1 range fetch exceeded byte budget');
    session.ingest_range(BigInt(offset), slice);
  }
  return total;
}

// Verified encoded bytes only: prefetch must never reserve GPU resources, run
// destination startup, or advance/freeze the active simulation. Renderer admission
// still owns decoded/GPU limits and retains active + candidate dependencies.
export class WorldAssetPreloader {
  constructor({
    assetUrl = (id) => `./assets/${id}`,
    programDependencies,
    maxBytes = 64 * 1024 * 1024,
    maxAssetBytes = 32 * 1024 * 1024,
    concurrency = 2,
    renderContext = null,
    createResourceLedger = null,
  } = {}) {
    if (
      !Number.isSafeInteger(maxBytes) ||
      maxBytes < 1 ||
      maxBytes > 64 * 1024 * 1024 ||
      !Number.isSafeInteger(maxAssetBytes) ||
      maxAssetBytes < 1 ||
      maxAssetBytes > 32 * 1024 * 1024 ||
      maxAssetBytes > maxBytes ||
      !Number.isInteger(concurrency) ||
      concurrency < 1 ||
      concurrency > 2
    )
      throw new Error('Invalid world preload budget');
    this.createResourceLedger = createResourceLedger;
    this.shared = null;
    this.assetUrl = assetUrl;
    this.programDependencies = programDependencies;
    this.maxBytes = maxBytes;
    this.maxAssetBytes = maxAssetBytes;
    this.concurrency = concurrency;
    this.renderContext = renderContext;
    this.stager = new WorldRenderStager();
    this.readyAssets = new Map();
    this.cache = new Map();
    this.pending = new Map();
    this.bytes = 0;
    this.reserved = 0;
    this.generation = 0;
    this.controller = null;
    this.task = Promise.resolve();
    this.report = { phase: 'idle', total: 0, ready: 0, deferred: 0, errors: [] };
    this.hits = 0;
  }
  status() {
    const resources = this.shared?.status();
    return {
      ...this.report,
      errors: [...this.report.errors],
      resident_bytes: this.bytes,
      reserved_bytes: this.reserved,
      max_bytes: this.maxBytes,
      in_flight: this.pending.size,
      cache_entries: this.cache.size,
      cache_hits: this.hits,
      render_staging: this.stager.status(),
      ...(resources
        ? {
            resources,
            resident_bytes: resources.resident_encoded,
            reserved_bytes: resources.reserved_encoded,
            in_flight: resources.in_flight,
          }
        : {}),
    };
  }
  cancel({ clear = false } = {}) {
    this.stager.cancel({ clear });
    this.generation++;
    this.shared?.cancel(clear);
    this.controller?.abort();
    this.controller = null;
    this.report = { phase: 'cancelled', total: 0, ready: 0, deferred: 0, errors: [] };
    if (clear && !this.shared) {
      this.cache.clear();
      this.bytes = 0;
    }
    // Reservations survive abort until the actual reader settles. A new run waits
    // for that settlement, so repeated cancellation cannot multiply allocations.
  }
  refresh(owner) {
    try {
      const plan = owner?.world_preload_plan_json?.();
      const parsed = plan ? JSON.parse(plan) : null;
      const loading = this.start(parsed);
      if (parsed && this.renderContext) {
        const context = this.renderContext(owner);
        if (context?.renderer)
          this.stager.start(parsed, loading, this, context.renderer, [
            owner,
            ...(context.retained || []),
          ]);
      }
      return loading;
    } catch (error) {
      this.cancel();
      this.report = {
        phase: 'failed',
        total: 0,
        ready: 0,
        deferred: 0,
        errors: [String(error).slice(0, 600)],
      };
      return this.task;
    }
  }
  start(plan) {
    if (this.createResourceLedger) {
      this.shared ||= new SharedResourceLoader(this);
      return this.shared.start(plan);
    }
    this.cancel();
    if (!plan) {
      this.stager.cancel({ clear: true });
      this.report.phase = 'idle';
      return this.task;
    }
    const validId = (id) => typeof id === 'string' && /^[0-9a-f]{64}$/.test(id);
    if (
      !Array.isArray(plan.assets) ||
      plan.assets.length > 4096 ||
      plan.assets.some(
        (asset) =>
          !validId(asset.id) ||
          !['mesh', 'texture', 'material_program', 'instance_table'].includes(asset.kind),
      )
    )
      throw new Error('Invalid world preload plan');
    const generation = this.generation;
    const readyAssets = (this.readyAssets = new Map());
    const controller = (this.controller = new AbortController());
    const report = (this.report = {
      phase: 'loading',
      world_revision: plan.world_revision,
      active_scene: plan.active_scene,
      total: 0,
      ready: 0,
      deferred: 0,
      errors: [],
    });
    const current = () => generation === this.generation && !controller.signal.aborted;
    const queue = [],
      seen = new Set(),
      pinned = new Set();
    const enqueue = (asset) => {
      const key = `${asset.kind}:${asset.id}`;
      if (seen.has(key)) return;
      if (!validId(asset.id) || seen.size >= 4096)
        throw new Error('Preload dependency limit exceeded');
      seen.add(key);
      pinned.add(asset.id);
      queue.push(asset);
      report.total++;
    };
    plan.assets.forEach(enqueue);
    const reserve = () => {
      const fits = () =>
        this.bytes + this.reserved + this.maxAssetBytes <= this.maxBytes &&
        this.cache.size + this.pending.size < 4096;
      for (const [id, bytes] of this.cache) {
        if (fits()) break;
        if (!pinned.has(id)) {
          this.cache.delete(id);
          this.bytes -= bytes.byteLength;
        }
      }
      if (!fits()) return false;
      this.reserved += this.maxAssetBytes;
      return true;
    };
    const worker = async () => {
      while (current() && queue.length) {
        const asset = queue.shift();
        try {
          let bytes = this.cache.get(asset.id);
          if (!bytes) {
            // Another kind may already be fetching this same immutable hash.
            const existing = this.pending.get(asset.id);
            if (existing) bytes = await existing;
            else {
              // A sibling reader may release a conservative reservation shortly.
              // Wait before declaring a budget miss; otherwise the first small
              // response could cause every queued asset to be skipped.
              let admitted = reserve();
              while (!admitted && current() && this.pending.size) {
                await Promise.race(
                  [...this.pending.values()].map((request) => request.catch(() => {})),
                );
                if (current()) admitted = reserve();
              }
              if (!current()) return;
              if (!admitted) {
                report.deferred++;
                continue;
              }
              let loading;
              try {
                loading = loadAssetBytes(
                  asset.id,
                  this.assetUrl(asset.id),
                  controller.signal,
                  this.maxAssetBytes,
                );
                this.pending.set(asset.id, loading);
                bytes = await loading;
                if (!current()) return;
                this.cache.set(asset.id, bytes);
                this.bytes += bytes.byteLength;
              } finally {
                if (this.pending.get(asset.id) === loading) this.pending.delete(asset.id);
                this.reserved -= this.maxAssetBytes;
              }
            }
          }
          if (!current()) return;
          if (asset.kind === 'material_program') {
            if (!this.programDependencies)
              throw new Error('Material program dependency inspector is unavailable');
            for (const id of this.programDependencies(new Uint8Array(bytes)))
              enqueue({ id, kind: 'texture' });
          }
          report.ready++;
          readyAssets.set(`${asset.kind}:${asset.id}`, asset);
        } catch (error) {
          if (!current()) return;
          if (report.errors.length < 16)
            report.errors.push(`${asset.id.slice(0, 12)}: ${error.message || error}`.slice(0, 600));
          report.deferred++;
        }
      }
    };
    const previous = this.task;
    this.task = (async () => {
      // With no outstanding readers, publish requests synchronously so immediate
      // foreground admission shares them. Only canceled readers holding actual
      // reservations need a settlement barrier before a replacement can start.
      if (this.pending.size) await previous.catch(() => {});
      if (!current()) return;
      await Promise.all(Array.from({ length: this.concurrency }, worker));
      if (current()) report.phase = report.deferred ? 'partial' : 'ready';
    })();
    return this.task;
  }
  async read(id, url, signal) {
    if (this.createResourceLedger) {
      this.shared ||= new SharedResourceLoader(this);
      return this.shared.read(id, url, signal);
    }
    signal?.throwIfAborted();
    const pending = this.pending.get(id);
    let bytes = this.cache.get(id);
    if (!bytes && pending) {
      // Foreground work shares the fetch, but cancelling a transition must not
      // cancel other consumers. Its own generation still guards GPU admission.
      let abort;
      try {
        bytes = await Promise.race([
          pending,
          new Promise((_, reject) => {
            abort = () => reject(new DOMException('Superseded admission', 'AbortError'));
            signal?.addEventListener('abort', abort, { once: true });
            if (signal?.aborted) abort();
          }),
        ]);
      } catch {
        signal?.throwIfAborted();
        // Speculation is optional. Foreground admission can retry a failed fetch.
      } finally {
        if (abort) signal?.removeEventListener('abort', abort);
      }
    }
    signal?.throwIfAborted();
    if (bytes) {
      this.hits++;
      return bytes;
    }
    return loadAssetBytes(id, url, signal);
  }
}

// Fetches are device work. Rust owns pins, tickets, reservations and eviction;
// no browser promise or in-flight reader is serialized into game saves.
class SharedResourceLoader {
  constructor(host) {
    this.host = host;
    this.ledger = host.createResourceLedger(host.maxBytes, 0, host.concurrency);
    this.jobs = new Map();
    this.urls = new Map();
    this.readSerial = 0;
  }
  status() {
    return JSON.parse(this.ledger.status_json());
  }
  request(id) {
    return { id, encoded: this.host.maxAssetBytes, decoded: 0 };
  }
  reconcile() {
    const retained = new Set(JSON.parse(this.ledger.retained_json()));
    for (const id of this.host.cache.keys()) if (!retained.has(id)) this.host.cache.delete(id);
    const status = this.status();
    this.host.bytes = status.resident_encoded;
    const entries = new Set(status.entries.map((entry) => entry.id));
    for (const id of this.urls.keys()) {
      if (!this.jobs.has(id) && !entries.has(id)) this.urls.delete(id);
    }
  }
  cancel(clear) {
    this.ledger.release('warm');
    // Foreground readers have separate owners. A cancelled speculative plan
    // cannot abort a fetch that an admitted foreground reader still needs.
    if (clear) this.ledger.trim();
    this.abortUnowned();
    this.reconcile();
  }
  abortUnowned() {
    for (const job of this.jobs.values())
      if (this.ledger.cancelled(job.ticket)) job.controller.abort();
  }
  pump() {
    for (;;) {
      const text = this.ledger.next_json();
      this.reconcile();
      if (!text) break;
      const ticket = JSON.parse(text);
      const id = ticket.request.id;
      const controller = new AbortController();
      const job = { ticket: text, controller, promise: null };
      job.promise = (async () => {
        let bytes, failure;
        try {
          bytes = await loadAssetBytes(
            id,
            this.urls.get(id) || this.host.assetUrl(id),
            controller.signal,
            this.host.maxAssetBytes,
          );
        } catch (error) {
          failure = String(error).slice(0, 600);
        }
        const accepted = this.ledger.settle(text, bytes?.byteLength || 0, 0, failure);
        if (accepted) this.host.cache.set(id, bytes);
        this.jobs.delete(id);
        this.host.pending.delete(id);
        this.reconcile();
      })();
      this.jobs.set(id, job);
      this.host.pending.set(id, job.promise);
    }
  }
  async progress(signal) {
    signal?.throwIfAborted();
    this.pump();
    if (!this.jobs.size) return false;
    let abort;
    try {
      await Promise.race([
        ...[...this.jobs.values()].map((job) => job.promise),
        new Promise((_, reject) => {
          abort = () => reject(new DOMException('Superseded admission', 'AbortError'));
          signal?.addEventListener('abort', abort, { once: true });
          if (signal?.aborted) abort();
        }),
      ]);
    } finally {
      if (abort) signal?.removeEventListener('abort', abort);
    }
    return true;
  }
  start(plan) {
    this.host.cancel();
    const generation = this.host.generation;
    const current = () => this.host.generation === generation;
    const ready = (this.host.readyAssets = new Map());
    const report = (this.host.report = {
      phase: plan ? 'loading' : 'idle',
      total: 0,
      ready: 0,
      deferred: 0,
      errors: [],
    });
    if (!plan) return this.host.task;
    if (!Array.isArray(plan.assets) || plan.assets.length > 4096)
      throw new Error('Invalid world preload plan');
    const assets = new Map();
    const add = (asset) => {
      if (
        typeof asset.id !== 'string' ||
        !/^[0-9a-f]{64}$/.test(asset.id) ||
        !['mesh', 'texture', 'material_program', 'instance_table'].includes(asset.kind)
      )
        throw new Error('Invalid preload asset');
      assets.set(`${asset.kind}:${asset.id}`, asset);
      if (assets.size > 4096) throw new Error('Preload dependency capacity exceeded');
    };
    plan.assets.forEach(add);
    report.world_revision = plan.world_revision;
    report.active_scene = plan.active_scene;
    this.host.task = (async () => {
      try {
        while (current()) {
          const requested = new Set([...assets.values()].map((a) => a.id));
          this.ledger.own('warm', JSON.stringify([...requested].map((id) => this.request(id))), 2);
          for (const [key, asset] of assets) {
            if (ready.has(key) || !this.host.cache.has(asset.id)) continue;
            if (asset.kind === 'material_program') {
              if (!this.host.programDependencies)
                throw new Error('Material program dependency inspector is unavailable');
              for (const id of this.host.programDependencies(
                new Uint8Array(this.host.cache.get(asset.id)),
              ))
                add({ id, kind: 'texture' });
            }
            ready.set(key, asset);
          }
          report.total = assets.size;
          report.ready = ready.size;
          // Newly discovered program textures acquire ownership on the next pass.
          if ([...assets.values()].some((a) => !requested.has(a.id))) continue;
          if (ready.size === assets.size) {
            report.phase = 'ready';
            break;
          }
          if (!(await this.progress())) {
            report.deferred = assets.size - ready.size;
            report.errors = this.status()
              .entries.filter(
                (entry) => entry.error && [...assets.values()].some((a) => a.id === entry.id),
              )
              .slice(0, 16)
              .map((entry) => entry.error);
            report.phase = 'partial';
            break;
          }
        }
      } catch (error) {
        if (current()) {
          report.phase = 'failed';
          report.errors = [String(error).slice(0, 600)];
        }
      }
    })();
    return this.host.task;
  }
  async read(id, url, signal) {
    signal?.throwIfAborted();
    if (this.readSerial === Number.MAX_SAFE_INTEGER)
      throw new Error('Resource reader identity exhausted');
    const shared = this.host.cache.has(id) || this.jobs.has(id);
    const owner = `read:${++this.readSerial}`;
    this.ledger.own(owner, JSON.stringify([this.request(id)]), 0);
    this.urls.set(id, url);
    try {
      // A foreground retry is explicit; speculative failures never retry per frame.
      if (this.status().entries.find((entry) => entry.id === id)?.phase === 'failed')
        this.ledger.retry(id);
      while (!this.ledger.ready(owner)) {
        const failure = this.status().entries.find((entry) => entry.id === id)?.error;
        if (failure) throw new Error(failure);
        if (!(await this.progress(signal))) {
          this.ledger.release('warm');
          this.abortUnowned();
          if (!(await this.progress(signal)))
            throw new Error('Resource budget is pinned by other owners');
        }
      }
      signal?.throwIfAborted();
      if (shared) this.host.hits++;
      return this.host.cache.get(id);
    } finally {
      this.ledger.release(owner);
      this.abortUnowned();
    }
  }
}

// Staging shares the ordinary renderer's limits, while a separate reference set
// protects both active assets and completed speculative work. One operation runs
// per yielded browser turn. A single decoder/upload is not preemptible; timings
// make that limit visible rather than promising a frame-time guarantee.
const renderStaging = new WeakMap();
const emptyReferences = () => ({ meshes: [], textures: [], programs: [], instance_tables: [] });
function mergedReferences(base, extra) {
  return Object.fromEntries(
    ['meshes', 'textures', 'programs', 'instance_tables'].map((kind) => [
      kind,
      [...new Set([...(base[kind] || []), ...(extra[kind] || [])])],
    ]),
  );
}
function yieldRenderWork() {
  return new Promise((resolve) => {
    if (globalThis.requestAnimationFrame) requestAnimationFrame(() => setTimeout(resolve, 0));
    else setTimeout(resolve, 0);
  });
}
export class WorldRenderStager {
  constructor({
    yieldWork = yieldRenderWork,
    maxAssets = 16,
    maxSourceBytes = 16 * 1024 * 1024,
  } = {}) {
    if (
      !Number.isInteger(maxAssets) ||
      maxAssets < 1 ||
      maxAssets > 16 ||
      !Number.isSafeInteger(maxSourceBytes) ||
      maxSourceBytes < 1 ||
      maxSourceBytes > 16 * 1024 * 1024
    )
      throw new Error('Invalid render staging budget');
    this.yieldWork = yieldWork;
    this.maxAssets = maxAssets;
    this.maxSourceBytes = maxSourceBytes;
    this.generation = 0;
    this.record = null;
    this.renderer = null;
    this.operation = null;
    this.pipeline = null;
    this.task = Promise.resolve();
    this.report = { phase: 'idle', ready: 0, deferred: 0, errors: [] };
  }
  status() {
    const assetsReady = this.record
      ? Object.entries(this.record.warm).every(([kind, ids]) =>
          ids.every((id) =>
            this.renderer.has_render_asset(
              {
                meshes: 'mesh',
                textures: 'texture',
                programs: 'material_program',
                instance_tables: 'instance_table',
              }[kind],
              id,
            ),
          ),
        )
      : false;
    const pipelineReady =
      !this.pipeline || Boolean(this.renderer.render_pipeline_hint_ready?.(this.pipeline));
    return {
      ...this.report,
      errors: [...this.report.errors],
      device_ready: this.report.phase === 'ready' && assetsReady && pipelineReady,
    };
  }
  cancel({ clear = false } = {}) {
    this.generation++;
    this.report = { ...this.report, phase: 'cancelled' };
    if (clear && this.record) {
      this.pipeline = null;
      this.record.warm = emptyReferences();
      this.renderer.retain_render_assets(JSON.stringify(this.record.base));
      this.renderer.discard_render_pipeline_hints?.();
    }
  }
  async suspend() {
    this.cancel();
    // Foreground admission waits only for a currently running device operation,
    // never all speculative downloads or future yielded work.
    await this.operation?.catch(() => {});
  }
  async detach(renderer) {
    if (this.renderer !== renderer) return;
    await this.suspend();
    if (this.renderer !== renderer) return;
    // The host is about to free this device. Future refresh/cancel/status calls
    // must not access its Wasm wrapper, even when encoded warm bytes survive.
    this.record = null;
    this.pipeline = null;
    this.renderer = null;
  }
  start(plan, loading, preloader, renderer, owners) {
    this.cancel({ clear: true });
    this.renderer = renderer;
    this.record = null;
    if (!renderer.has_render_asset || !renderer.prepare_render_pipeline_hint) {
      this.report = { phase: 'unavailable', ready: 0, deferred: 0, errors: [] };
      return this.task;
    }
    const record = { base: emptyReferences(), warm: emptyReferences() };
    this.record = record;
    renderStaging.set(renderer, record);
    retainRenderAssets(renderer, owners);
    const generation = this.generation;
    const current = () => this.generation === generation;
    const report = (this.report = {
      phase: 'waiting',
      ready: 0,
      deferred: 0,
      errors: [],
      source_bytes: 0,
      total_ms: 0,
      longest_operation_ms: 0,
      pipelines_ready: 0,
    });
    const measure = async (operation) => {
      const begin = performance.now();
      let pending;
      try {
        pending = Promise.resolve(operation());
        this.operation = pending;
        await pending;
      } finally {
        if (this.operation === pending) this.operation = null;
        const elapsed = performance.now() - begin;
        report.total_ms += elapsed;
        report.longest_operation_ms = Math.max(report.longest_operation_ms, elapsed);
      }
    };
    const failure = (error) => {
      report.deferred++;
      if (report.errors.length < 16)
        report.errors.push(String(error.message || error).slice(0, 600));
    };
    this.task = (async () => {
      await loading;
      if (!current()) return;
      report.phase = 'preparing';
      const assets = [...preloader.readyAssets.values()];
      // Programs may reference textures; preload already expanded/verified them.
      assets.sort((a, b) => a.kind.localeCompare(b.kind) || a.id.localeCompare(b.id));
      for (const asset of assets) {
        await this.yieldWork();
        if (!current()) return;
        const bytes = preloader.cache.get(asset.id);
        if (
          !bytes ||
          report.ready >= this.maxAssets ||
          report.source_bytes + bytes.byteLength > this.maxSourceBytes
        ) {
          report.deferred++;
          continue;
        }
        const key = {
          mesh: 'meshes',
          texture: 'textures',
          material_program: 'programs',
          instance_table: 'instance_tables',
        }[asset.kind];
        try {
          if (!renderer.has_render_asset(asset.kind, asset.id)) {
            const method = {
              mesh: 'import_glb',
              texture: 'import_texture',
              material_program: 'import_material_program',
              instance_table: 'import_instance_table',
            }[asset.kind];
            await measure(() => renderer[method](asset.id, new Uint8Array(bytes)));
          }
          if (!current()) return;
          record.warm[key].push(asset.id);
          report.source_bytes += bytes.byteLength;
          report.ready++;
        } catch (error) {
          if (!current()) return;
          failure(error);
        }
      }
      const pipelines = plan.render_pipelines || [];
      // The renderer retains active + manual + one candidate target set. Warm
      // only one hint rather than churning or evicting the active configuration.
      if (pipelines.length) {
        await this.yieldWork();
        if (!current()) return;
        try {
          await measure(() => renderer.prepare_render_pipeline_hint(JSON.stringify(pipelines[0])));
          if (!current()) return;
          this.pipeline = JSON.stringify(pipelines[0]);
          report.pipelines_ready = 1;
        } catch (error) {
          if (current()) failure(error);
        }
        report.deferred += pipelines.length - 1;
      }
      if (current())
        report.phase = report.deferred || preloader.report.deferred ? 'partial' : 'ready';
    })().catch((error) => {
      if (current()) {
        failure(error);
        report.phase = 'partial';
      }
    });
    return this.task;
  }
}

export async function loadAssetBytes(id, url, signal, maximum = 32 * 1024 * 1024) {
  if (!/^[0-9a-f]{64}$/.test(id)) throw new Error('Invalid content-addressed render asset');
  const response = await fetch(url, { signal });
  if (!response.ok) throw new Error(`Asset ${id.slice(0, 12)} failed to load (${response.status})`);
  const bytes = await readBounded(response, maximum);
  if (!globalThis.crypto?.subtle)
    throw new Error('Asset integrity verification requires HTTPS or localhost');
  const hash = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
  const actual = Array.from(hash, (byte) => byte.toString(16).padStart(2, '0')).join('');
  if (actual !== id) throw new Error(`Asset ${id.slice(0, 12)} failed its SHA256 integrity check`);
  return bytes;
}

const KRIG2_MAGIC = [0x4b, 0x52, 0x49, 0x47, 0x32];
const KRIG2_HEADER_BYTES = 14;
// Mirrors engine_animation's rig limits; check-rig-clips-krig2-host.mjs compares them.
export const KRIG2_LIMITS = Object.freeze({
  bytes: 64 * 1024 * 1024,
  joints: 256,
  clips: 256,
  durationTicks: 216000,
  trackKeys: 16384,
  clipMarkers: 512,
  rigKeys: 1024 * 1024,
});
const KRIG2_MAX_TRACKS_PER_CLIP = KRIG2_LIMITS.joints * 3;
const KRIG2_TRACK_FLAG_CONSTANT = 1 << 0;
const KRIG2_TRACK_FLAG_U32_TICKS = 1 << 1;
const KRIG2_QUAT_QUANT_MAX = 16383;
const KRIG2_FRAC_1_SQRT_2_F32 = Math.fround(Math.SQRT1_2);
const KRIG2_QUAT_INV_SCALE_F32 = Math.fround(KRIG2_FRAC_1_SQRT_2_F32 / KRIG2_QUAT_QUANT_MAX);
const KRIG2_QUAT_EPS_F32 = Math.fround(1e-24);
// ignoreBOM keeps a leading U+FEFF in names, matching Rust `str::from_utf8`.
const KRIG2_UTF8_DECODER = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });

function asUint8Array(input) {
  if (input instanceof Uint8Array) return input;
  if (ArrayBuffer.isView(input)) {
    return new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
  }
  if (input instanceof ArrayBuffer) return new Uint8Array(input);
  return null;
}

export function isKrig2RigBytes(input) {
  const bytes = asUint8Array(input);
  return (
    bytes !== null &&
    bytes.byteLength >= KRIG2_MAGIC.length &&
    bytes[0] === KRIG2_MAGIC[0] &&
    bytes[1] === KRIG2_MAGIC[1] &&
    bytes[2] === KRIG2_MAGIC[2] &&
    bytes[3] === KRIG2_MAGIC[3] &&
    bytes[4] === KRIG2_MAGIC[4]
  );
}

function validRigName(text, rawByteLength) {
  if (rawByteLength === 0 || rawByteLength > 96) return false;
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    if (code < 0x20 || (code >= 0x7f && code <= 0x9f)) return false;
  }
  return true;
}

function decodeKrig2Quat48(b0, b1, b2, b3, b4, b5) {
  const packed =
    BigInt(b0) |
    (BigInt(b1) << 8n) |
    (BigInt(b2) << 16n) |
    (BigInt(b3) << 24n) |
    (BigInt(b4) << 32n) |
    (BigInt(b5) << 40n);
  if (packed >> 47n !== 0n) {
    throw new Error('Invalid KRIG2 quaternion reserved bit');
  }
  const k = Number(packed & 3n);
  const rawA = Number((packed >> 2n) & 0x7fffn);
  const rawB = Number((packed >> 17n) & 0x7fffn);
  const rawC = Number((packed >> 32n) & 0x7fffn);
  const maxRaw = KRIG2_QUAT_QUANT_MAX * 2;
  if (rawA > maxRaw || rawB > maxRaw || rawC > maxRaw) {
    throw new Error('Invalid KRIG2 quantized quaternion component out of range');
  }
  const fa = Math.fround((rawA - KRIG2_QUAT_QUANT_MAX) * KRIG2_QUAT_INV_SCALE_F32);
  const fb = Math.fround((rawB - KRIG2_QUAT_QUANT_MAX) * KRIG2_QUAT_INV_SCALE_F32);
  const fc = Math.fround((rawC - KRIG2_QUAT_QUANT_MAX) * KRIG2_QUAT_INV_SCALE_F32);
  const remSq = Math.fround(
    Math.fround(Math.fround(1 - Math.fround(fa * fa)) - Math.fround(fb * fb)) -
      Math.fround(fc * fc),
  );
  const d = Math.fround(Math.sqrt(remSq > 0 ? remSq : 0));
  const rem = [fa, fb, fc];
  const out = [0, 0, 0, 0];
  let j = 0;
  for (let idx = 0; idx < 4; idx++) {
    if (idx === k) {
      out[idx] = d;
    } else {
      out[idx] = rem[j++];
    }
  }
  const lenSq = Math.fround(
    Math.fround(
      Math.fround(Math.fround(out[0] * out[0]) + Math.fround(out[1] * out[1])) +
        Math.fround(out[2] * out[2]),
    ) + Math.fround(out[3] * out[3]),
  );
  if (!Number.isFinite(lenSq) || lenSq <= KRIG2_QUAT_EPS_F32) {
    return [0, 0, 0, 1];
  }
  const invLen = Math.fround(1 / Math.fround(Math.sqrt(lenSq)));
  return [
    Math.fround(out[0] * invLen),
    Math.fround(out[1] * invLen),
    Math.fround(out[2] * invLen),
    Math.fround(out[3] * invLen),
  ];
}

export function decodeKrig2RigClips(input) {
  const bytes = asUint8Array(input);
  if (!bytes) {
    throw new Error('KRIG2 rig clips input must be a Uint8Array or ArrayBuffer');
  }
  if (bytes.byteLength > KRIG2_LIMITS.bytes) {
    throw new Error('KRIG2 rig clips asset exceeds 64 MiB limit');
  }
  if (bytes.byteLength < KRIG2_HEADER_BYTES) {
    throw new Error('KRIG2 rig clips asset is truncated before header end');
  }
  if (!isKrig2RigBytes(bytes)) {
    throw new Error('Invalid KRIG2 magic header');
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let pos = 5;
  const remaining = () => bytes.byteLength - pos;
  const ensure = (len) => {
    if (len < 0 || pos + len > bytes.byteLength) {
      throw new Error('Unexpected EOF while reading KRIG2 rig clips asset');
    }
  };
  const readU8 = () => {
    ensure(1);
    return bytes[pos++];
  };
  const readU16 = () => {
    ensure(2);
    const v = view.getUint16(pos, true);
    pos += 2;
    return v;
  };
  const readU32 = () => {
    ensure(4);
    const v = view.getUint32(pos, true);
    pos += 4;
    return v;
  };
  const readF32 = () => {
    ensure(4);
    const v = view.getFloat32(pos, true);
    pos += 4;
    if (!Number.isFinite(v)) {
      throw new Error('Non-finite float encountered in KRIG2 rig clips asset');
    }
    return v;
  };

  const version = readU8();
  if (version !== 2) {
    throw new Error(`Unsupported KRIG2 binary version ${version}`);
  }
  const flags = readU16();
  if (flags !== 0) {
    throw new Error(`Unsupported KRIG2 header flags 0x${flags.toString(16).padStart(4, '0')}`);
  }
  const clipCount = readU16();
  if (clipCount === 0 || clipCount > KRIG2_LIMITS.clips) {
    throw new Error(`KRIG2 rig clips asset requires 1..=${KRIG2_LIMITS.clips} named clips`);
  }
  const stringTableLen = readU32();
  if (stringTableLen > remaining()) {
    throw new Error('KRIG2 string table length exceeds input buffer');
  }

  const stEnd = pos + stringTableLen;
  if (stringTableLen < 2) {
    throw new Error('Unexpected EOF while reading KRIG2 rig clips asset');
  }
  const stringCount = readU16();
  if (stringCount * 2 > stEnd - pos) {
    throw new Error('KRIG2 string table entry count exceeds section size');
  }
  const strings = new Array(stringCount);
  for (let i = 0; i < stringCount; i++) {
    if (pos + 2 > stEnd) {
      throw new Error('Unexpected EOF while reading KRIG2 rig clips asset');
    }
    const len = readU16();
    if (pos + len > stEnd) {
      throw new Error('Unexpected EOF while reading KRIG2 rig clips asset');
    }
    const raw = bytes.subarray(pos, pos + len);
    pos += len;
    let text;
    try {
      text = KRIG2_UTF8_DECODER.decode(raw);
    } catch {
      throw new Error('KRIG2 string table contains invalid UTF-8');
    }
    if (!validRigName(text, len)) {
      throw new Error('KRIG2 string table contains invalid or unbounded name');
    }
    strings[i] = text;
  }
  if (pos !== stEnd) {
    throw new Error('KRIG2 string table contains trailing bytes');
  }

  const getString = (idx) => {
    if (idx >= strings.length) {
      throw new Error(`KRIG2 string index ${idx} out of bounds`);
    }
    return strings[idx];
  };

  let totalKeys = 0;
  const clips = new Map();
  for (let c = 0; c < clipCount; c++) {
    const clipName = getString(readU16());
    if (clips.has(clipName)) {
      throw new Error(`KRIG2 duplicate clip name '${clipName}'`);
    }
    const durationTicks = readU32();
    if (durationTicks === 0 || durationTicks > KRIG2_LIMITS.durationTicks) {
      throw new Error('KRIG2 clip duration outside 1..216000 ticks');
    }
    const loopedByte = readU8();
    if (loopedByte !== 0 && loopedByte !== 1) {
      throw new Error(`Invalid KRIG2 looped flag ${loopedByte}`);
    }
    const looped = loopedByte === 1;
    const useU32ClipTicks = durationTicks > 0xffff;

    const markerCount = readU16();
    if (markerCount > KRIG2_LIMITS.clipMarkers) {
      throw new Error('KRIG2 clip exceeds 128 markers');
    }
    const markerBytes = useU32ClipTicks ? 6 : 4;
    if (markerCount * markerBytes > remaining()) {
      throw new Error('KRIG2 marker table truncated');
    }
    const markers = new Array(markerCount);
    for (let m = 0; m < markerCount; m++) {
      const name = getString(readU16());
      const tick = useU32ClipTicks ? readU32() : readU16();
      if (tick > durationTicks) {
        throw new Error('KRIG2 marker tick exceeds clip duration');
      }
      markers[m] = { name, tick };
    }

    const trackCount = readU16();
    if (trackCount === 0 || trackCount > KRIG2_MAX_TRACKS_PER_CLIP) {
      throw new Error('KRIG2 clip requires 1..384 tracks');
    }
    if (trackCount * 8 > remaining()) {
      throw new Error('KRIG2 track headers truncated');
    }
    const seenTargets = new Set();
    const tracks = new Array(trackCount);
    for (let t = 0; t < trackCount; t++) {
      const joint = getString(readU16());
      const propTag = readU8();
      let property;
      if (propTag === 0) property = 'translation';
      else if (propTag === 1) property = 'rotation';
      else if (propTag === 2) property = 'scale';
      else throw new Error(`Invalid KRIG2 animation property tag ${propTag}`);

      const targetKey = `${joint}\0${propTag}`;
      if (seenTargets.has(targetKey)) {
        throw new Error('KRIG2 duplicate joint/property track target');
      }
      seenTargets.add(targetKey);

      const trackFlags = readU8();
      if ((trackFlags & ~(KRIG2_TRACK_FLAG_CONSTANT | KRIG2_TRACK_FLAG_U32_TICKS)) !== 0) {
        throw new Error(`Invalid KRIG2 track flags 0x${trackFlags.toString(16).padStart(2, '0')}`);
      }
      const isConstant = (trackFlags & KRIG2_TRACK_FLAG_CONSTANT) !== 0;
      const useU32Ticks = (trackFlags & KRIG2_TRACK_FLAG_U32_TICKS) !== 0;
      if (isConstant && useU32Ticks) {
        throw new Error('KRIG2 constant track cannot set u32 tick flag');
      }

      const keyCount = readU32();
      if (keyCount === 0 || keyCount > KRIG2_LIMITS.trackKeys) {
        throw new Error('KRIG2 track requires 1..4096 keyframes');
      }
      if (isConstant && keyCount !== 1) {
        throw new Error('KRIG2 constant track must store exactly 1 keyframe');
      }
      totalKeys += keyCount;
      if (totalKeys > KRIG2_LIMITS.rigKeys) {
        throw new Error('KRIG2 asset exceeds 131072 total keyframes');
      }

      const tickSectionBytes = isConstant ? 0 : useU32Ticks ? keyCount * 4 : keyCount * 2;
      const valueSectionBytes = propTag === 1 ? keyCount * 6 : isConstant ? 12 : 24 + keyCount * 6;
      if (tickSectionBytes + valueSectionBytes > remaining()) {
        throw new Error('KRIG2 track payload truncated');
      }

      const ticks = new Array(keyCount);
      if (isConstant) {
        ticks[0] = 0;
      } else {
        let prev = -1;
        for (let k = 0; k < keyCount; k++) {
          const tick = useU32Ticks ? readU32() : readU16();
          if (k === 0 && tick !== 0) {
            throw new Error('KRIG2 track must begin at tick 0');
          }
          if (tick > durationTicks || (prev >= 0 && tick <= prev)) {
            throw new Error('KRIG2 key ticks must be strictly increasing within clip duration');
          }
          prev = tick;
          ticks[k] = tick;
        }
      }

      const keys = new Array(keyCount);
      if (propTag === 1) {
        for (let k = 0; k < keyCount; k++) {
          ensure(6);
          const q = decodeKrig2Quat48(
            bytes[pos],
            bytes[pos + 1],
            bytes[pos + 2],
            bytes[pos + 3],
            bytes[pos + 4],
            bytes[pos + 5],
          );
          pos += 6;
          keys[k] = { tick: ticks[k], value: q };
        }
      } else if (isConstant) {
        const x = readF32();
        const y = readF32();
        const z = readF32();
        keys[0] = { tick: 0, value: [x, y, z] };
      } else {
        const minX = readF32();
        const minY = readF32();
        const minZ = readF32();
        const extX = readF32();
        const extY = readF32();
        const extZ = readF32();
        if (extX < 0 || extY < 0 || extZ < 0) {
          throw new Error('KRIG2 track range extent must be non-negative');
        }
        for (let k = 0; k < keyCount; k++) {
          const qx = readU16();
          const qy = readU16();
          const qz = readU16();
          const dx =
            extX === 0 ? minX : Math.fround(minX + Math.fround(Math.fround(qx / 65535) * extX));
          const dy =
            extY === 0 ? minY : Math.fround(minY + Math.fround(Math.fround(qy / 65535) * extY));
          const dz =
            extZ === 0 ? minZ : Math.fround(minZ + Math.fround(Math.fround(qz / 65535) * extZ));
          keys[k] = { tick: ticks[k], value: [dx, dy, dz] };
        }
      }

      tracks[t] = { joint, keys, property };
    }

    clips.set(clipName, {
      duration_ticks: durationTicks,
      looped,
      markers,
      tracks,
    });
  }

  if (remaining() !== 0) {
    throw new Error('KRIG2 rig clips asset contains trailing bytes');
  }

  return {
    format: 'engine-rig-clips',
    version: 2,
    // fromEntries defines own properties, so a clip named `__proto__` survives. Integer-like
    // names enumerate first, exactly as after JSON.parse; consumers look clips up by name.
    clips: Object.fromEntries(clips),
  };
}

export async function hydrateRigClips(parsed, assetUrl, signal) {
  const sceneList =
    parsed && parsed.format === 'engine-world' && parsed.scenes && typeof parsed.scenes === 'object'
      ? Object.values(parsed.scenes)
      : parsed && parsed.entities && typeof parsed.entities === 'object'
        ? [parsed]
        : [];
  const rigs = [];
  const ids = new Set();
  for (const scene of sceneList) {
    if (!scene || !scene.entities || typeof scene.entities !== 'object') continue;
    for (const entity of Object.values(scene.entities)) {
      const rig = entity?.components?.['engine.rig@1'];
      if (
        rig &&
        typeof rig === 'object' &&
        rig.clips == null &&
        typeof rig.clips_asset === 'string'
      ) {
        rigs.push(rig);
        ids.add(rig.clips_asset);
      }
    }
  }
  if (ids.size === 0) return parsed;
  const cache = new Map();
  await Promise.all(
    [...ids].map(async (id) => {
      const bytes = new Uint8Array(
        await loadAssetBytes(id, assetUrl(id), signal, KRIG2_LIMITS.bytes),
      );
      const asset = isKrig2RigBytes(bytes)
        ? decodeKrig2RigClips(bytes)
        : JSON.parse(new TextDecoder().decode(bytes));
      if (
        !asset ||
        asset.format !== 'engine-rig-clips' ||
        (asset.version !== 1 && asset.version !== 2) ||
        !asset.clips ||
        typeof asset.clips !== 'object'
      ) {
        throw new Error(`Invalid rig clips asset ${id}`);
      }
      cache.set(id, asset.clips);
    }),
  );
  for (const rig of rigs) {
    rig.clips = cache.get(rig.clips_asset);
  }
  return parsed;
}

// The export manifest pins the complete world read set. Content hashes provide
// package coherence, not authenticity against a party replacing both files.
export async function verifyWorldPayload(bytes, manifest) {
  const entries = manifest.payloads?.filter((entry) => entry.path === 'world.json');
  if (
    manifest.entry_kind !== 'world' ||
    manifest.entry_world !== 'world.json' ||
    entries?.length !== 1 ||
    !/^[0-9a-f]{64}$/.test(entries[0].sha256) ||
    entries[0].bytes !== bytes.byteLength ||
    !/^[0-9a-f]{64}$/.test(manifest.world_revision)
  )
    throw new Error('World export manifest has an invalid payload identity');
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
  const actual = Array.from(digest, (byte) => byte.toString(16).padStart(2, '0')).join('');
  if (actual !== entries[0].sha256)
    throw new Error('World payload failed its SHA256 integrity check');
}

export function verifyWorldIdentity(simulation, manifest) {
  if (manifest.entry_kind !== 'world') return;
  const status = sessionStatus(simulation);
  if (
    !simulation.is_world() ||
    status.world_id !== manifest.world_id ||
    status.world_revision !== manifest.world_revision
  )
    throw new Error('World runtime identity differs from the exported manifest');
}

// Host epochs are deliberately outside saves/checkpoints. They invalidate browser
// work after replacement even when a loaded campaign restores older Rust epochs.
export class RuntimeGeneration {
  constructor() {
    this.generation = 0;
    this.controller = null;
  }
  invalidate() {
    this.controller?.abort();
    this.controller = null;
    this.generation++;
  }
  begin(owner) {
    this.invalidate();
    const generation = this.generation;
    const controller = new AbortController();
    this.controller = controller;
    return {
      owner,
      generation,
      signal: controller.signal,
      isCurrent: () => this.generation === generation && !controller.signal.aborted,
    };
  }
}

export function sessionStatus(simulation) {
  return simulation?.session_status_json
    ? JSON.parse(simulation.session_status_json())
    : { phase: 'active', epoch: 0, pending: null, failure: null };
}

export function recoverableTransition(status) {
  return (
    status.phase === 'failed' &&
    !['session_step', 'session_context', 'world_mutated'].includes(status.failure?.code)
  );
}

export function retainRenderAssets(renderer, simulations) {
  if (!renderer?.render_asset_ids || !renderer?.retain_render_assets) return;
  const meshes = new Set(),
    textures = new Set(),
    programs = new Set(),
    instanceTables = new Set();
  for (const simulation of simulations.filter(Boolean)) {
    const references = JSON.parse(renderer.render_asset_ids(simulation));
    references.meshes.forEach((id) => meshes.add(id));
    references.textures.forEach((id) => textures.add(id));
    (references.programs || []).forEach((id) => programs.add(id));
    (references.instance_tables || []).forEach((id) => instanceTables.add(id));
  }
  const references = {
    meshes: [...meshes],
    textures: [...textures],
    programs: [...programs],
    instance_tables: [...instanceTables],
  };
  const staged = renderStaging.get(renderer);
  if (staged) staged.base = references;
  renderer.retain_render_assets(
    JSON.stringify(staged ? mergedReferences(references, staged.warm) : references),
  );
}

// Admission is synchronous once bytes are available. draw() validates bindings
// and submits work; it does not prove eventual GPU completion or screen display.
export async function admitPreparedScene({
  owner,
  renderer,
  token,
  assetUrl,
  retained = [],
  preloader,
  onImport,
  onActivated,
  recoverRenderer,
  submit = (candidate) => renderer.draw(candidate),
}) {
  const status = sessionStatus(owner);
  if (status.phase !== 'prepared') return false;
  if (preloader?.stager) await preloader.stager.suspend();
  if (!token.isCurrent()) throw new DOMException('Superseded transition', 'AbortError');
  let candidate = owner.take_prepared(status.epoch);
  try {
    const admit = async () => {
      retainRenderAssets(renderer, [owner, candidate, ...retained]);
      await loadRenderAssets(renderer, candidate, assetUrl, { ...token, onImport, preloader });
      if (!token.isCurrent()) throw new DOMException('Superseded transition', 'AbortError');
      configureGameCamera(renderer, candidate);
      submit(candidate);
    };
    try {
      await admit();
    } catch (failure) {
      // Retain the original prepared candidate: reconstruction must never rerun
      // destination startup or consume the transition ticket a second time.
      if (!recoverRenderer || !token.isCurrent()) throw failure;
      const replacement = await recoverRenderer(failure, [owner, candidate, ...retained], token);
      if (!replacement) throw failure;
      renderer = replacement;
      if (!token.isCurrent()) throw new DOMException('Superseded transition', 'AbortError');
      await admit();
    }
    // wasm-bindgen consumes candidate here, including when Rust rejects its ticket.
    const consumed = candidate;
    candidate = null;
    owner.activate_prepared(consumed);
  } catch (error) {
    candidate?.free();
    if (token.isCurrent()) {
      owner.cancel_transition(status.epoch);
      configureGameCamera(renderer, owner);
      retainRenderAssets(renderer, [owner, ...retained]);
    }
    throw error;
  }
  // The Rust commit is irreversible here. Cleanup/device errors must never cancel
  // the old ticket or report that the prior world was retained.
  try {
    onActivated?.();
    retainRenderAssets(renderer, [owner, ...retained]);
  } catch (error) {
    error.transitionCommitted = true;
    throw error;
  }
  return true;
}

/**
 * The renderer's pixel receipt as the UI grid's device facts (`GameHostUi.deviceFacts`).
 * `null` without pixel mode, where a grid scene keeps its scale fallback. The receipt
 * has a fit only after a frame was drawn with the current pipeline and surface. Its `k`
 * and `origin` are in the canvas backing-store pixels, so the facts carry that `surface`
 * and the grid uses them only while it equals the UI device surface.
 */
export function pixelDeviceFacts(renderer, canvas) {
  const pixel = JSON.parse(renderer.capabilities_json()).pixel;
  return pixel?.active
    ? { pixel_k: pixel.k, align: pixel.origin, surface: [canvas.width, canvas.height] }
    : null;
}

export function resizeRenderer(canvas, renderer, pixelRatio = Math.min(devicePixelRatio || 1, 2)) {
  const bounds = canvas.getBoundingClientRect();
  const maximum = JSON.parse(renderer.capabilities_json()).max_texture_dimension || 8192;
  const width = Math.min(maximum, Math.max(1, Math.round(bounds.width * pixelRatio)));
  const height = Math.min(maximum, Math.max(1, Math.round(bounds.height * pixelRatio)));
  if (canvas.width !== width || canvas.height !== height) {
    canvas.width = width;
    canvas.height = height;
    renderer.resize(width, height);
  }
}

export function configureGameCamera(renderer, simulation) {
  simulation.set_render_interpolation?.(true);
  renderer.set_grid(false);
  renderer.set_gizmos(false);
  renderer.select('');
  // The renderer chooses flat XY framing for sprite/tilemap-only scenes.
  renderer.frame_scene(simulation);
}

export async function readBounded(response, maximum) {
  if (Number(response.headers.get('content-length')) > maximum) {
    await response.body?.cancel().catch(() => {});
    throw new Error('Runtime asset exceeds its byte limit');
  }
  if (!response.body) throw new Error('Runtime asset has no response body');
  const reader = response.body.getReader();
  const chunks = [];
  let length = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      length += value.byteLength;
      if (length > maximum) throw new Error('Runtime asset exceeds its byte limit');
      chunks.push(value);
    }
  } catch (error) {
    await reader.cancel().catch(() => {});
    throw error;
  }
  const result = new Uint8Array(length);
  let offset = 0;
  for (const chunk of chunks) {
    result.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return result.buffer;
}

// Presentation clock
// ------------------
// A visual clock is separate from simulation time. Pause/loading/visibility and
// owner changes snap once; resuming cannot briefly rewind into an old bracket.
export class PresentationClock {
  constructor() {
    this.owner = null;
    this.active = false;
    this.lastAlpha = 1;
    this.boundarySnaps = 0;
  }
  sample(owner, accumulatorSeconds, active) {
    active = Boolean(active);
    if (owner !== this.owner || active !== this.active) {
      owner?.snap_render_interpolation?.();
      this.owner = owner;
      this.active = active;
      this.boundarySnaps++;
    }
    this.lastAlpha =
      active && Number.isFinite(accumulatorSeconds)
        ? Math.max(0, Math.min(accumulatorSeconds * 60, 1))
        : 1;
    return this.lastAlpha;
  }
  status() {
    return { enabled: this.active, alpha: this.lastAlpha, boundary_snaps: this.boundarySnaps };
  }
}

// Bounded timing observations
// ---------------------------
const FRAME_TIMINGS = Object.freeze([
  'interval_ms',
  'simulation_ms',
  'host_query_ms',
  'host_update_ms',
  'camera_ms',
  'render_submit_ms',
  'total_cpu_ms',
]);

// Bounded CPU observations. Quantiles summarize the retained window, not a
// whole-session latency distribution. This never reports GPU/physical-present time.
export class BrowserProfiler {
  constructor(capacity = 240) {
    if (!Number.isInteger(capacity) || capacity < 1 || capacity > 7200)
      throw new Error('Profiler capacity requires 1..7200 frames');
    this.capacity = capacity;
    this.enabled = false;
    this.reset();
  }
  setEnabled(enabled) {
    if (this.enabled !== Boolean(enabled)) this.generation++;
    this.enabled = Boolean(enabled);
  }
  reset() {
    this.generation = (this.generation ?? 0) + 1;
    this.crossBoundarySpans = 0;
    this.frames = [];
    this.cursor = 0;
    this.observed = 0;
    this.invalid = 0;
    this.steps = 0;
    this.submissions = 0;
    this.droppedSeconds = 0;
    this.cumulative = {};
    this.lifecycle = new Map();
    this.droppedSpans = 0;
  }
  record(frame) {
    if (!this.enabled) return;
    const keys = FRAME_TIMINGS;
    const sample = {};
    for (const key of keys) {
      const value = frame[key] ?? 0;
      if (!Number.isFinite(value) || value < 0) {
        this.invalid++;
        return;
      }
      sample[key] = value;
    }
    for (const key of ['steps', 'submissions', 'dropped_seconds']) {
      const value = frame[key] ?? 0;
      if (!Number.isFinite(value) || value < 0) {
        this.invalid++;
        return;
      }
      sample[key] = value;
    }
    this.observed++;
    for (const key of keys) {
      const summary = (this.cumulative[key] ??= { total_ms: 0, max_ms: 0 });
      summary.total_ms += sample[key];
      summary.max_ms = Math.max(summary.max_ms, sample[key]);
    }
    this.steps += sample.steps;
    this.submissions += sample.submissions;
    this.droppedSeconds += sample.dropped_seconds;
    if (this.frames.length < this.capacity) this.frames.push(sample);
    else {
      this.frames[this.cursor] = sample;
      this.cursor = (this.cursor + 1) % this.capacity;
    }
  }
  recordSpan(name, milliseconds, failed) {
    if (!Number.isFinite(milliseconds) || milliseconds < 0) {
      this.invalid++;
      return;
    }
    if (
      typeof name !== 'string' ||
      name.length > 192 ||
      (!this.lifecycle.has(name) && this.lifecycle.size >= 64)
    ) {
      this.droppedSpans++;
      return;
    }
    if (!this.lifecycle.has(name))
      this.lifecycle.set(name, {
        observed: 0,
        failures: 0,
        total_ms: 0,
        max_ms: 0,
        values: [],
        cursor: 0,
      });
    const series = this.lifecycle.get(name);
    series.observed++;
    series.failures += Number(failed);
    series.total_ms += milliseconds;
    series.max_ms = Math.max(series.max_ms, milliseconds);
    if (series.values.length < this.capacity) series.values.push(milliseconds);
    else {
      series.values[series.cursor] = milliseconds;
      series.cursor = (series.cursor + 1) % this.capacity;
    }
  }
  span(name, operation) {
    if (!this.enabled) return operation();
    const started = performance.now();
    const generation = this.generation;
    let failed = true;
    try {
      const result = operation();
      failed = false;
      return result;
    } finally {
      if (this.enabled && generation === this.generation)
        this.recordSpan(name, performance.now() - started, failed);
      else this.crossBoundarySpans++;
    }
  }
  async spanAsync(name, operation) {
    if (!this.enabled) return operation();
    const started = performance.now();
    const generation = this.generation;
    let failed = true;
    try {
      const result = await operation();
      failed = false;
      return result;
    } finally {
      if (this.enabled && generation === this.generation)
        this.recordSpan(name, performance.now() - started, failed);
      else this.crossBoundarySpans++;
    }
  }
  report({ samples = false } = {}) {
    const ordered =
      this.frames.length === this.capacity
        ? [...this.frames.slice(this.cursor), ...this.frames.slice(0, this.cursor)]
        : this.frames;
    const lifecycle = Object.fromEntries(
      [...this.lifecycle].map(([name, entry]) => {
        const sorted = [...entry.values].sort((a, b) => a - b);
        return [
          name,
          {
            observed: entry.observed,
            failures: entry.failures,
            retained: sorted.length,
            cumulative_total_ms: entry.total_ms,
            cumulative_mean_ms: entry.total_ms / entry.observed,
            cumulative_max_ms: entry.max_ms,
            p50_ms: sorted[Math.ceil(sorted.length * 0.5) - 1],
            p95_ms: sorted[Math.ceil(sorted.length * 0.95) - 1],
          },
        ];
      }),
    );
    const series = {};
    for (const key of FRAME_TIMINGS) {
      const values = ordered.map((sample) => sample[key]).sort((a, b) => a - b);
      const at = (fraction) => values[Math.max(0, Math.ceil(values.length * fraction) - 1)] ?? null;
      series[key] = {
        observed: this.observed,
        retained: values.length,
        cumulative_total_ms: this.cumulative[key]?.total_ms ?? 0,
        cumulative_mean_ms: this.observed ? this.cumulative[key].total_ms / this.observed : null,
        cumulative_max_ms: this.cumulative[key]?.max_ms ?? null,
        mean_ms: values.length ? values.reduce((a, b) => a + b, 0) / values.length : null,
        p50_ms: at(0.5),
        p95_ms: at(0.95),
        max_ms: values.at(-1) ?? null,
      };
    }
    return {
      enabled: this.enabled,
      observation_generation: this.generation,
      discarded_cross_boundary_spans: this.crossBoundarySpans,
      aggregate_scope:
        'Host frames and lifecycle spans across runtime installs since reset; spans crossing reset or enable boundaries are excluded',
      sample_capacity: this.capacity,
      observed_frames: this.observed,
      invalid_samples: this.invalid,
      lifecycle,
      lifecycle_series_capacity: 64,
      lifecycle_scope:
        'Synchronous spans are elapsed around CPU work including preemption; async asset/storage spans are wall elapsed and may overlap RAF work',
      dropped_lifecycle_spans: this.droppedSpans,
      steps: this.steps,
      submissions: this.submissions,
      dropped_seconds: this.droppedSeconds,
      quantiles: 'nearest-rank over retained frames',
      cumulative_scope:
        'All valid enabled frames since reset; quantiles and unprefixed mean/max describe retained window',
      scope:
        'Monotonic elapsed around CPU work/submission, including preemption; not process CPU accounting, GPU duration or physical presentation',
      series,
      ...(samples ? { samples: ordered.map((sample) => ({ ...sample })) } : {}),
    };
  }
}

// Fixed-step clock accounting
// ---------------------------
// Host clock ledger. It observes the same accumulator operations as the fixed
// step loop; no simulation state or wall time enters an authoritative snapshot.
export class FixedStepAccounting {
  constructor() {
    this.accepted = 0;
    this.ticks = 0;
    this.pausedSamples = 0;
    this.clamped = 0;
    this.overloaded = 0;
    this.resetDiscarded = 0;
    this.excluded = 0;
    this.resets = 0;
    this.reasons = {};
  }
  admit(elapsedSeconds, acceptedSeconds) {
    this.accepted += Math.max(0, acceptedSeconds);
    this.clamped += Math.max(0, elapsedSeconds - acceptedSeconds);
  }
  consume(paused = false) {
    if (paused) this.pausedSamples++;
    else this.ticks++;
  }
  exclude(seconds) {
    this.excluded += Math.max(0, seconds);
  }
  discard(seconds, reason, boundary = true) {
    seconds = Math.max(0, seconds);
    const allowed = [
      'pause',
      'visibility',
      'transition',
      'load',
      'runtime',
      'stop',
      'fault',
      'inactive',
      'assets',
      'overload',
    ];
    if (!allowed.includes(reason)) reason = 'runtime';
    if (reason === 'overload') this.overloaded += seconds;
    else this.resetDiscarded += seconds;
    if (boundary || seconds > 0) {
      this.resets++;
      const record = (this.reasons[reason] ??= { count: 0, discarded_seconds: 0 });
      record.count++;
      record.discarded_seconds += seconds;
    }
  }
  report(accumulatorSeconds) {
    const consumed = (this.ticks + this.pausedSamples) / 60;
    const remainder = Math.max(0, accumulatorSeconds);
    return {
      scope: 'RAF fixed-step loop only; direct tool/manual steps are excluded',
      wall_accepted_seconds: this.accepted,
      simulated_ticks: this.ticks,
      paused_domain_samples: this.pausedSamples,
      consumed_seconds: consumed,
      accumulator_seconds: remainder,
      clamp_discarded_seconds: this.clamped,
      overload_discarded_seconds: this.overloaded,
      reset_discarded_seconds: this.resetDiscarded,
      excluded_wall_seconds: this.excluded,
      reset_count: this.resets,
      reset_reasons: Object.fromEntries(
        Object.entries(this.reasons).map(([key, value]) => [key, { ...value }]),
      ),
      reconciliation_error_seconds:
        this.accepted - consumed - remainder - this.overloaded - this.resetDiscarded,
    };
  }
}

// Session preparation can fail after the authoritative fixed tick succeeded.
// Account that tick even when action_step throws; validation-only failures consume none.
export function observeFixedTick(simulation, step, consumed, pausedSample = false) {
  const before = simulation.current_tick?.();
  let succeeded = false;
  try {
    const result = step();
    succeeded = true;
    return result;
  } finally {
    const after = simulation.current_tick?.();
    if (
      Number.isSafeInteger(before) && Number.isSafeInteger(after)
        ? after === before + 1 || (pausedSample && succeeded && after === before)
        : succeeded
    )
      consumed();
  }
}

// One bounded optional detail request per renderer. Base geometry remains drawable
// and simulation never waits for this presentation-only work.
const meshStreams = new WeakMap();
export function meshStreamingStatus(renderer) {
  const state = meshStreams.get(renderer);
  return state
    ? { phase: state.phase, requested: [...state.requested], error: state.error }
    : { phase: 'idle', requested: [], error: null };
}
export function updateMeshStreaming(
  renderer,
  simulation,
  assetUrl = (id) => `./assets/${id}`,
  options = {},
) {
  if (!renderer?.streaming_mesh_assets) return;
  let state = meshStreams.get(renderer);
  if (!state) {
    state = { phase: 'idle', requested: [], error: null, failed: null, owner: simulation };
    meshStreams.set(renderer, state);
  }
  if (state.phase === 'loading') return;
  if ((!options.isCurrent || options.isCurrent()) && renderer.render_asset_ids) {
    const owners = (options.simulations?.() || [simulation]).filter(Boolean);
    const hasKey = typeof renderer.render_assets_key === 'function';
    const ownerKey = hasKey
      ? owners.map((owner) => String(renderer.render_assets_key(owner))).join('|')
      : null;
    const sameOwners =
      hasKey &&
      state.retainedKey === ownerKey &&
      state.retainedOwners?.length === owners.length &&
      owners.every((owner, index) => owner === state.retainedOwners[index]);
    if (!sameOwners) {
      const signature = owners.map((owner) => renderer.render_asset_ids(owner)).join('|');
      if (signature !== state.retained) {
        retainRenderAssets(renderer, owners);
        state.retained = signature;
      }
      state.retainedKey = ownerKey;
      state.retainedOwners = owners;
    }
  }
  if (
    typeof renderer.has_streaming_meshes === 'function' &&
    !renderer.has_streaming_meshes(simulation)
  )
    return;
  const requested = JSON.parse(renderer.streaming_mesh_assets(simulation)).sort().slice(0, 16);
  const signature = requested.join(',');
  if (!requested.length || (state.owner === simulation && state.failed === signature)) return;
  state.owner = simulation;
  state.phase = 'loading';
  state.requested = requested;
  const current = () => (!options.isCurrent || options.isCurrent()) && !options.signal?.aborted;
  const check = () => {
    if (!current()) throw new DOMException('Mesh detail request superseded', 'AbortError');
  };
  state.promise = (async () => {
    let bytes = 0;
    for (const id of requested) {
      check();
      const data = options.loadBytes
        ? await options.loadBytes(id, options.signal)
        : await loadAssetBytes(id, assetUrl(id), options.signal);
      bytes += data.byteLength;
      if (bytes > 32 * 1024 * 1024) throw new Error('Mesh detail batch exceeds 32 MiB');
      check();
      renderer.import_glb(id, new Uint8Array(data));
      renderer.validate_streaming_meshes?.(simulation);
    }
    check();
    // The caller supplies every live/candidate owner when another admission is active.
    retainRenderAssets(renderer, options.simulations?.() || [simulation]);
    state.phase = 'idle';
    state.failed = null;
    state.error = null;
  })().catch((error) => {
    if (!current() || error.name === 'AbortError') {
      state.phase = 'idle';
      return;
    }
    state.phase = 'failed';
    state.failed = signature;
    state.error = String(error);
    if (options.onError) options.onError(error);
    else console.warn('Optional mesh detail failed; resident geometry retained', error);
  });
}
