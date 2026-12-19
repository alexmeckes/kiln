// Typed client helpers for `kiln serve` HTTP `/api/*` endpoints.
// Keeps transport envelopes, status metadata, and offline detection cleanly separated from UI panels.

export const SCRIPT_CHECK_ENDPOINT = '/api/script-check';
export const PERF_AUDIT_ENDPOINT = '/api/perf-audit';
export const CONTEXT_ENDPOINT = '/api/context';
export const FIND_ENDPOINT = '/api/find';
export const ASSET_AUDIT_ENDPOINT = '/api/asset-audit';
export const HEALTH_ENDPOINT = '/api/health';
export const SCENE_TREE_ENDPOINT = '/api/scene-tree';
export const BUDGET_ENDPOINT = '/api/budget';
export const SCHEMA_ENDPOINT = '/api/schema';
export const PERF_FIX_ENDPOINT = '/api/perf-fix';

export const SCRIPT_CHECK_DEFAULTS = Object.freeze({
  dryRunTicks: 60,
  fuelLimit: 2048,
  maxDryRunTicks: 600,
  maxFuelLimit: 65_536,
});

function buildJsonEnvelopeError(response, envelope) {
  const code = envelope?.error?.code || response.status;
  const message =
    envelope?.error?.message ||
    response.statusText ||
    `Project service returned HTTP ${response.status}.`;
  const error = new Error(`${code}: ${message}`);
  error.status = response.status;
  error.code = envelope?.error?.code ?? null;
  error.details = envelope?.error?.details;
  return error;
}

/**
 * Calls `POST /api/script-check` on the Kiln project service and unwraps its
 * `{ ok: true, result }` JSON envelope into a `ScriptDryRunReport`.
 */
export async function checkScript({
  source,
  scenePath = null,
  dryRunTicks = SCRIPT_CHECK_DEFAULTS.dryRunTicks,
  fuelLimit = SCRIPT_CHECK_DEFAULTS.fuelLimit,
  params,
  endpoint = SCRIPT_CHECK_ENDPOINT,
  fetchImpl = globalThis.fetch,
} = {}) {
  if (typeof fetchImpl !== 'function') {
    const error = new Error('Fetch API is unavailable in this environment.');
    error.offline = true;
    throw error;
  }

  const ticks = Number.isFinite(Number(dryRunTicks))
    ? Math.min(SCRIPT_CHECK_DEFAULTS.maxDryRunTicks, Math.max(0, Math.trunc(Number(dryRunTicks))))
    : SCRIPT_CHECK_DEFAULTS.dryRunTicks;
  const fuel = Number.isFinite(Number(fuelLimit))
    ? Math.min(SCRIPT_CHECK_DEFAULTS.maxFuelLimit, Math.max(64, Math.trunc(Number(fuelLimit))))
    : SCRIPT_CHECK_DEFAULTS.fuelLimit;

  const payload =
    scenePath !== null && scenePath !== undefined && String(scenePath).trim() !== ''
      ? {
          scene_path: String(scenePath),
          dry_run_ticks: ticks,
          fuel_limit: fuel,
        }
      : {
          source: String(source ?? ''),
          dry_run_ticks: ticks,
          fuel_limit: fuel,
        };

  if (
    params &&
    typeof params === 'object' &&
    !Array.isArray(params) &&
    Object.keys(params).length
  ) {
    payload.params = params;
  }

  let response;
  try {
    response = await fetchImpl(endpoint, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      cache: 'no-store',
      body: JSON.stringify(payload),
    });
  } catch (networkError) {
    const error =
      networkError instanceof Error ? networkError : new Error(String(networkError || 'Offline'));
    error.offline = true;
    throw error;
  }

  let envelope;
  try {
    envelope = await response.json();
  } catch {
    const error = new Error(
      `Project service returned HTTP ${response.status} without a JSON response.`,
    );
    error.status = response.status;
    throw error;
  }

  if (!response.ok || envelope?.ok !== true) {
    throw buildJsonEnvelopeError(response, envelope);
  }
  return envelope.result;
}

/**
 * Calls `GET /api/perf-audit` on the Kiln project service and unwraps its
 * `{ ok: true, result }` JSON envelope into a static `PerformanceReadiness` report.
 */
export async function fetchPerfAudit({
  baseUrl = '',
  endpoint = PERF_AUDIT_ENDPOINT,
  fetchImpl = globalThis.fetch,
} = {}) {
  if (typeof fetchImpl !== 'function') {
    const error = new Error('Fetch API is unavailable in this environment.');
    error.offline = true;
    throw error;
  }

  const trimmedBase = String(baseUrl || '').replace(/\/+$/, '');
  const normalizedEndpoint = endpoint.startsWith('/') ? endpoint : `/${endpoint}`;
  const targetUrl = `${trimmedBase}${normalizedEndpoint}`;

  let response;
  try {
    response = await fetchImpl(targetUrl, {
      method: 'GET',
      cache: 'no-store',
    });
  } catch (networkError) {
    const error =
      networkError instanceof Error ? networkError : new Error(String(networkError || 'Offline'));
    error.offline = true;
    throw error;
  }

  let envelope;
  try {
    envelope = await response.json();
  } catch {
    const error = new Error(
      `Project service returned HTTP ${response.status} without a JSON response.`,
    );
    error.status = response.status;
    throw error;
  }

  if (!response.ok || envelope?.ok !== true) {
    throw buildJsonEnvelopeError(response, envelope);
  }
  return envelope.result;
}

/**
 * Calls `GET /api/context` on the Kiln project service and unwraps its
 * `{ ok: true, result }` JSON envelope into a zero-compile onboarding snapshot.
 */
export async function fetchProjectContext({
  baseUrl = '',
  endpoint = CONTEXT_ENDPOINT,
  scene = null,
  maxEntities = null,
  fetchImpl = globalThis.fetch,
} = {}) {
  if (typeof fetchImpl !== 'function') {
    const error = new Error('Fetch API is unavailable in this environment.');
    error.offline = true;
    throw error;
  }

  const trimmedBase = String(baseUrl || '').replace(/\/+$/, '');
  const normalizedEndpoint = endpoint.startsWith('/') ? endpoint : `/${endpoint}`;
  const params = new URLSearchParams();
  if (scene !== null && scene !== undefined && String(scene).trim() !== '') {
    params.set('scene', String(scene));
  }
  if (maxEntities !== null && maxEntities !== undefined && Number.isFinite(Number(maxEntities))) {
    params.set('max_entities', String(Math.trunc(Number(maxEntities))));
  }
  const query = params.toString();
  const targetUrl = query
    ? `${trimmedBase}${normalizedEndpoint}?${query}`
    : `${trimmedBase}${normalizedEndpoint}`;

  let response;
  try {
    response = await fetchImpl(targetUrl, {
      method: 'GET',
      cache: 'no-store',
    });
  } catch (networkError) {
    const error =
      networkError instanceof Error ? networkError : new Error(String(networkError || 'Offline'));
    error.offline = true;
    throw error;
  }

  let envelope;
  try {
    envelope = await response.json();
  } catch {
    const error = new Error(
      `Project service returned HTTP ${response.status} without a JSON response.`,
    );
    error.status = response.status;
    throw error;
  }

  if (!response.ok || envelope?.ok !== true) {
    throw buildJsonEnvelopeError(response, envelope);
  }
  return envelope.result;
}

/**
 * Calls `POST /api/script-check` with `{ all_scenes: true }` to validate and dry-run
 * every `engine.script@1` component across all discovered scenes in a project.
 */
export async function scriptCheckAllScenes({
  baseUrl = '',
  endpoint = SCRIPT_CHECK_ENDPOINT,
  dryRunTicks = SCRIPT_CHECK_DEFAULTS.dryRunTicks,
  fuelLimit = SCRIPT_CHECK_DEFAULTS.fuelLimit,
  signal,
  fetchImpl = globalThis.fetch,
} = {}) {
  if (typeof fetchImpl !== 'function') {
    const error = new Error('Fetch API is unavailable in this environment.');
    error.offline = true;
    throw error;
  }

  const ticks = Number.isFinite(Number(dryRunTicks))
    ? Math.min(SCRIPT_CHECK_DEFAULTS.maxDryRunTicks, Math.max(0, Math.trunc(Number(dryRunTicks))))
    : SCRIPT_CHECK_DEFAULTS.dryRunTicks;
  const fuel = Number.isFinite(Number(fuelLimit))
    ? Math.min(SCRIPT_CHECK_DEFAULTS.maxFuelLimit, Math.max(64, Math.trunc(Number(fuelLimit))))
    : SCRIPT_CHECK_DEFAULTS.fuelLimit;

  const trimmedBase = String(baseUrl || '').replace(/\/+$/, '');
  const normalizedEndpoint = endpoint.startsWith('/') ? endpoint : `/${endpoint}`;
  const targetUrl = `${trimmedBase}${normalizedEndpoint}`;
  const init = {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    cache: 'no-store',
    body: JSON.stringify({
      all_scenes: true,
      dry_run_ticks: ticks,
      fuel_limit: fuel,
    }),
  };
  if (signal !== undefined) {
    init.signal = signal;
  }

  let response;
  try {
    response = await fetchImpl(targetUrl, init);
  } catch (networkError) {
    const error =
      networkError instanceof Error ? networkError : new Error(String(networkError || 'Offline'));
    error.offline = true;
    throw error;
  }

  let envelope;
  try {
    envelope = await response.json();
  } catch {
    const error = new Error(
      `Project service returned HTTP ${response.status} without a JSON response.`,
    );
    error.status = response.status;
    throw error;
  }

  if (!response.ok || envelope?.ok !== true) {
    throw buildJsonEnvelopeError(response, envelope);
  }
  return envelope.result;
}

/**
 * Calls `GET /api/find` on the Kiln project service and unwraps its
 * `{ ok: true, result }` JSON envelope for zero-compile cross-scene entity search.
 */
export async function findEntities({
  baseUrl = '',
  endpoint = FIND_ENDPOINT,
  label = null,
  component = null,
  scene = null,
  limit = null,
  signal,
  fetchImpl = globalThis.fetch,
} = {}) {
  if (typeof fetchImpl !== 'function') {
    const error = new Error('Fetch API is unavailable in this environment.');
    error.offline = true;
    throw error;
  }

  const trimmedBase = String(baseUrl || '').replace(/\/+$/, '');
  const normalizedEndpoint = endpoint.startsWith('/') ? endpoint : `/${endpoint}`;
  const params = new URLSearchParams();
  if (label !== null && label !== undefined && String(label).trim() !== '') {
    params.set('label', String(label));
  }
  if (component !== null && component !== undefined && String(component).trim() !== '') {
    params.set('component', String(component));
  }
  if (scene !== null && scene !== undefined && String(scene).trim() !== '') {
    params.set('scene', String(scene));
  }
  if (limit !== null && limit !== undefined && Number.isFinite(Number(limit))) {
    params.set('limit', String(Math.trunc(Number(limit))));
  }
  const query = params.toString();
  const targetUrl = query
    ? `${trimmedBase}${normalizedEndpoint}?${query}`
    : `${trimmedBase}${normalizedEndpoint}`;
  const init = {
    method: 'GET',
    cache: 'no-store',
  };
  if (signal !== undefined) {
    init.signal = signal;
  }

  let response;
  try {
    response = await fetchImpl(targetUrl, init);
  } catch (networkError) {
    const error =
      networkError instanceof Error ? networkError : new Error(String(networkError || 'Offline'));
    error.offline = true;
    throw error;
  }

  let envelope;
  try {
    envelope = await response.json();
  } catch {
    const error = new Error(
      `Project service returned HTTP ${response.status} without a JSON response.`,
    );
    error.status = response.status;
    throw error;
  }

  if (!response.ok || envelope?.ok !== true) {
    throw buildJsonEnvelopeError(response, envelope);
  }
  return envelope.result;
}

/**
 * Calls `GET /api/asset-audit` on the Kiln project service and unwraps its
 * `{ ok: true, result }` JSON envelope for zero-compile asset integrity & size audit.
 */
export async function assetAudit({
  baseUrl = '',
  endpoint = ASSET_AUDIT_ENDPOINT,
  top = null,
  signal,
  fetchImpl = globalThis.fetch,
} = {}) {
  if (typeof fetchImpl !== 'function') {
    const error = new Error('Fetch API is unavailable in this environment.');
    error.offline = true;
    throw error;
  }

  const trimmedBase = String(baseUrl || '').replace(/\/+$/, '');
  const normalizedEndpoint = endpoint.startsWith('/') ? endpoint : `/${endpoint}`;
  const params = new URLSearchParams();
  if (top !== null && top !== undefined && Number.isFinite(Number(top))) {
    params.set('top', String(Math.trunc(Number(top))));
  }
  const query = params.toString();
  const targetUrl = query
    ? `${trimmedBase}${normalizedEndpoint}?${query}`
    : `${trimmedBase}${normalizedEndpoint}`;
  const init = {
    method: 'GET',
    cache: 'no-store',
  };
  if (signal !== undefined) {
    init.signal = signal;
  }

  let response;
  try {
    response = await fetchImpl(targetUrl, init);
  } catch (networkError) {
    const error =
      networkError instanceof Error ? networkError : new Error(String(networkError || 'Offline'));
    error.offline = true;
    throw error;
  }

  let envelope;
  try {
    envelope = await response.json();
  } catch {
    const error = new Error(
      `Project service returned HTTP ${response.status} without a JSON response.`,
    );
    error.status = response.status;
    throw error;
  }

  if (!response.ok || envelope?.ok !== true) {
    throw buildJsonEnvelopeError(response, envelope);
  }
  return envelope.result;
}

/**
 * Calls `GET /api/health` on the Kiln project service and unwraps its
 * `{ ok: true, result }` JSON envelope for the one-shot zero-compile project health gate.
 */
export async function projectHealth({
  baseUrl = '',
  endpoint = HEALTH_ENDPOINT,
  dryRunTicks = null,
  signal,
  fetchImpl = globalThis.fetch,
} = {}) {
  if (typeof fetchImpl !== 'function') {
    const error = new Error('Fetch API is unavailable in this environment.');
    error.offline = true;
    throw error;
  }

  const trimmedBase = String(baseUrl || '').replace(/\/+$/, '');
  const normalizedEndpoint = endpoint.startsWith('/') ? endpoint : `/${endpoint}`;
  const params = new URLSearchParams();
  if (dryRunTicks !== null && dryRunTicks !== undefined && Number.isFinite(Number(dryRunTicks))) {
    params.set('dry_run_ticks', String(Math.trunc(Number(dryRunTicks))));
  }
  const query = params.toString();
  const targetUrl = query
    ? `${trimmedBase}${normalizedEndpoint}?${query}`
    : `${trimmedBase}${normalizedEndpoint}`;
  const init = {
    method: 'GET',
    cache: 'no-store',
  };
  if (signal !== undefined) {
    init.signal = signal;
  }

  let response;
  try {
    response = await fetchImpl(targetUrl, init);
  } catch (networkError) {
    const error =
      networkError instanceof Error ? networkError : new Error(String(networkError || 'Offline'));
    error.offline = true;
    throw error;
  }

  let envelope;
  try {
    envelope = await response.json();
  } catch {
    const error = new Error(
      `Project service returned HTTP ${response.status} without a JSON response.`,
    );
    error.status = response.status;
    throw error;
  }

  if (!response.ok || envelope?.ok !== true) {
    throw buildJsonEnvelopeError(response, envelope);
  }
  return envelope.result;
}

/**
 * Calls `GET /api/scene-tree` on the Kiln project service and unwraps its
 * `{ ok: true, result }` JSON envelope for zero-compile scene hierarchy inspection.
 */
export async function sceneTree({
  baseUrl = '',
  endpoint = SCENE_TREE_ENDPOINT,
  scene = null,
  maxDepth = null,
  maxNodes = null,
  signal,
  fetchImpl = globalThis.fetch,
} = {}) {
  if (typeof fetchImpl !== 'function') {
    const error = new Error('Fetch API is unavailable in this environment.');
    error.offline = true;
    throw error;
  }

  const trimmedBase = String(baseUrl || '').replace(/\/+$/, '');
  const normalizedEndpoint = endpoint.startsWith('/') ? endpoint : `/${endpoint}`;
  const params = new URLSearchParams();
  if (scene !== null && scene !== undefined && String(scene).trim() !== '') {
    params.set('scene', String(scene));
  }
  if (maxDepth !== null && maxDepth !== undefined && Number.isFinite(Number(maxDepth))) {
    params.set('max_depth', String(Math.trunc(Number(maxDepth))));
  }
  if (maxNodes !== null && maxNodes !== undefined && Number.isFinite(Number(maxNodes))) {
    params.set('max_nodes', String(Math.trunc(Number(maxNodes))));
  }
  const query = params.toString();
  const targetUrl = query
    ? `${trimmedBase}${normalizedEndpoint}?${query}`
    : `${trimmedBase}${normalizedEndpoint}`;
  const init = {
    method: 'GET',
    cache: 'no-store',
  };
  if (signal !== undefined) {
    init.signal = signal;
  }

  let response;
  try {
    response = await fetchImpl(targetUrl, init);
  } catch (networkError) {
    const error =
      networkError instanceof Error ? networkError : new Error(String(networkError || 'Offline'));
    error.offline = true;
    throw error;
  }

  let envelope;
  try {
    envelope = await response.json();
  } catch {
    const error = new Error(
      `Project service returned HTTP ${response.status} without a JSON response.`,
    );
    error.status = response.status;
    throw error;
  }

  if (!response.ok || envelope?.ok !== true) {
    throw buildJsonEnvelopeError(response, envelope);
  }
  return envelope.result;
}

/**
 * Calls `GET /api/budget` on the Kiln project service and unwraps its
 * `{ ok: true, result }` JSON envelope for zero-compile scene & project resource budgets.
 */
export async function sceneBudget({
  baseUrl = '',
  endpoint = BUDGET_ENDPOINT,
  scene = null,
  signal,
  fetchImpl = globalThis.fetch,
} = {}) {
  if (typeof fetchImpl !== 'function') {
    const error = new Error('Fetch API is unavailable in this environment.');
    error.offline = true;
    throw error;
  }

  const trimmedBase = String(baseUrl || '').replace(/\/+$/, '');
  const normalizedEndpoint = endpoint.startsWith('/') ? endpoint : `/${endpoint}`;
  const params = new URLSearchParams();
  if (scene !== null && scene !== undefined && String(scene).trim() !== '') {
    params.set('scene', String(scene));
  }
  const query = params.toString();
  const targetUrl = query
    ? `${trimmedBase}${normalizedEndpoint}?${query}`
    : `${trimmedBase}${normalizedEndpoint}`;
  const init = {
    method: 'GET',
    cache: 'no-store',
  };
  if (signal !== undefined) {
    init.signal = signal;
  }

  let response;
  try {
    response = await fetchImpl(targetUrl, init);
  } catch (networkError) {
    const error =
      networkError instanceof Error ? networkError : new Error(String(networkError || 'Offline'));
    error.offline = true;
    throw error;
  }

  let envelope;
  try {
    envelope = await response.json();
  } catch {
    const error = new Error(
      `Project service returned HTTP ${response.status} without a JSON response.`,
    );
    error.status = response.status;
    throw error;
  }

  if (!response.ok || envelope?.ok !== true) {
    throw buildJsonEnvelopeError(response, envelope);
  }
  return envelope.result;
}

/**
 * Calls `GET /api/schema` on the Kiln project service and unwraps its
 * `{ ok: true, result }` JSON envelope for zero-compile component schema lookup.
 */
export async function componentSchema({
  baseUrl = '',
  endpoint = SCHEMA_ENDPOINT,
  component = null,
  filter = null,
  signal,
  fetchImpl = globalThis.fetch,
} = {}) {
  if (typeof fetchImpl !== 'function') {
    const error = new Error('Fetch API is unavailable in this environment.');
    error.offline = true;
    throw error;
  }

  const trimmedBase = String(baseUrl || '').replace(/\/+$/, '');
  const normalizedEndpoint = endpoint.startsWith('/') ? endpoint : `/${endpoint}`;
  const params = new URLSearchParams();
  if (component !== null && component !== undefined && String(component).trim() !== '') {
    params.set('component', String(component));
  }
  if (filter !== null && filter !== undefined && String(filter).trim() !== '') {
    params.set('filter', String(filter));
  }
  const query = params.toString();
  const targetUrl = query
    ? `${trimmedBase}${normalizedEndpoint}?${query}`
    : `${trimmedBase}${normalizedEndpoint}`;
  const init = {
    method: 'GET',
    cache: 'no-store',
  };
  if (signal !== undefined) {
    init.signal = signal;
  }

  let response;
  try {
    response = await fetchImpl(targetUrl, init);
  } catch (networkError) {
    const error =
      networkError instanceof Error ? networkError : new Error(String(networkError || 'Offline'));
    error.offline = true;
    throw error;
  }

  let envelope;
  try {
    envelope = await response.json();
  } catch {
    const error = new Error(
      `Project service returned HTTP ${response.status} without a JSON response.`,
    );
    error.status = response.status;
    throw error;
  }

  if (!response.ok || envelope?.ok !== true) {
    throw buildJsonEnvelopeError(response, envelope);
  }
  return envelope.result;
}

/**
 * Calls `POST /api/perf-fix` on the Kiln project service and unwraps its
 * `{ ok: true, result }` JSON envelope for guarded `Cargo.toml` release profile fixing.
 */
export async function perfFix(optionsOrDryRun = false) {
  const opts =
    typeof optionsOrDryRun === 'boolean' ? { dryRun: optionsOrDryRun } : (optionsOrDryRun ?? {});
  const {
    baseUrl = '',
    endpoint = PERF_FIX_ENDPOINT,
    dryRun = false,
    signal,
    fetchImpl = globalThis.fetch,
  } = opts;
  if (typeof fetchImpl !== 'function') {
    const error = new Error('Fetch API is unavailable in this environment.');
    error.offline = true;
    throw error;
  }

  const trimmedBase = String(baseUrl || '').replace(/\/+$/, '');
  const normalizedEndpoint = endpoint.startsWith('/') ? endpoint : `/${endpoint}`;
  const targetUrl = `${trimmedBase}${normalizedEndpoint}`;
  const init = {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    cache: 'no-store',
    body: JSON.stringify({ dry_run: Boolean(dryRun) }),
  };
  if (signal !== undefined) {
    init.signal = signal;
  }

  let response;
  try {
    response = await fetchImpl(targetUrl, init);
  } catch (networkError) {
    const error =
      networkError instanceof Error ? networkError : new Error(String(networkError || 'Offline'));
    error.offline = true;
    throw error;
  }

  let envelope;
  try {
    envelope = await response.json();
  } catch {
    const error = new Error(
      `Project service returned HTTP ${response.status} without a JSON response.`,
    );
    error.status = response.status;
    throw error;
  }

  if (!response.ok || envelope?.ok !== true) {
    throw buildJsonEnvelopeError(response, envelope);
  }
  return envelope.result;
}

export class ProjectApi {
  constructor({ baseUrl = '', fetchImpl = (...args) => globalThis.fetch(...args) } = {}) {
    this.baseUrl = String(baseUrl || '').replace(/\/+$/, '');
    this.fetchImpl = fetchImpl;
  }

  url(path) {
    const normalized = path.startsWith('/') ? path : `/${path}`;
    return `${this.baseUrl}${normalized}`;
  }

  async request(path, data) {
    let response;
    try {
      response = await this.fetchImpl(
        this.url(path),
        data === undefined
          ? { cache: 'no-store' }
          : {
              method: 'POST',
              headers: { 'Content-Type': 'application/json' },
              cache: 'no-store',
              body: JSON.stringify(data),
            },
      );
    } catch (networkError) {
      const error =
        networkError instanceof Error ? networkError : new Error(String(networkError || 'Offline'));
      error.offline = true;
      throw error;
    }

    let envelope;
    try {
      envelope = await response.json();
    } catch {
      const error = new Error(
        `Project service returned HTTP ${response.status} without a JSON response.`,
      );
      error.status = response.status;
      throw error;
    }

    if (!response.ok || envelope?.ok !== true) {
      throw buildJsonEnvelopeError(response, envelope);
    }
    return envelope.result;
  }

  async checkScript({
    source,
    scenePath = null,
    dryRunTicks = SCRIPT_CHECK_DEFAULTS.dryRunTicks,
    fuelLimit = SCRIPT_CHECK_DEFAULTS.fuelLimit,
    params,
  } = {}) {
    return checkScript({
      source,
      scenePath,
      dryRunTicks,
      fuelLimit,
      params,
      endpoint: this.url(SCRIPT_CHECK_ENDPOINT),
      fetchImpl: this.fetchImpl,
    });
  }

  async perfAudit() {
    return fetchPerfAudit({
      baseUrl: this.baseUrl,
      endpoint: PERF_AUDIT_ENDPOINT,
      fetchImpl: this.fetchImpl,
    });
  }

  async context({ scene = null, maxEntities = null } = {}) {
    return fetchProjectContext({
      baseUrl: this.baseUrl,
      endpoint: CONTEXT_ENDPOINT,
      scene,
      maxEntities,
      fetchImpl: this.fetchImpl,
    });
  }

  async scriptCheckAllScenes({
    dryRunTicks = SCRIPT_CHECK_DEFAULTS.dryRunTicks,
    fuelLimit = SCRIPT_CHECK_DEFAULTS.fuelLimit,
    signal,
  } = {}) {
    return scriptCheckAllScenes({
      baseUrl: this.baseUrl,
      endpoint: SCRIPT_CHECK_ENDPOINT,
      dryRunTicks,
      fuelLimit,
      signal,
      fetchImpl: this.fetchImpl,
    });
  }

  async findEntities({ label = null, component = null, scene = null, limit = null, signal } = {}) {
    return findEntities({
      baseUrl: this.baseUrl,
      endpoint: FIND_ENDPOINT,
      label,
      component,
      scene,
      limit,
      signal,
      fetchImpl: this.fetchImpl,
    });
  }

  async assetAudit({ top = null, signal } = {}) {
    return assetAudit({
      baseUrl: this.baseUrl,
      endpoint: ASSET_AUDIT_ENDPOINT,
      top,
      signal,
      fetchImpl: this.fetchImpl,
    });
  }

  async health({ dryRunTicks = null, signal } = {}) {
    return projectHealth({
      baseUrl: this.baseUrl,
      endpoint: HEALTH_ENDPOINT,
      dryRunTicks,
      signal,
      fetchImpl: this.fetchImpl,
    });
  }

  async sceneTree(optionsOrScene = {}) {
    const {
      scene = null,
      maxDepth = null,
      maxNodes = null,
      signal,
    } = typeof optionsOrScene === 'string' ? { scene: optionsOrScene } : (optionsOrScene ?? {});
    return sceneTree({
      baseUrl: this.baseUrl,
      endpoint: SCENE_TREE_ENDPOINT,
      scene,
      maxDepth,
      maxNodes,
      signal,
      fetchImpl: this.fetchImpl,
    });
  }

  async budget(optionsOrScene = {}) {
    const { scene = null, signal } =
      typeof optionsOrScene === 'string' ? { scene: optionsOrScene } : (optionsOrScene ?? {});
    return sceneBudget({
      baseUrl: this.baseUrl,
      endpoint: BUDGET_ENDPOINT,
      scene,
      signal,
      fetchImpl: this.fetchImpl,
    });
  }

  async sceneBudget(optionsOrScene = {}) {
    return this.budget(optionsOrScene);
  }

  async perfFix(optionsOrDryRun = false) {
    const { dryRun = false, signal } =
      typeof optionsOrDryRun === 'boolean' ? { dryRun: optionsOrDryRun } : (optionsOrDryRun ?? {});
    return perfFix({
      baseUrl: this.baseUrl,
      endpoint: PERF_FIX_ENDPOINT,
      dryRun,
      signal,
      fetchImpl: this.fetchImpl,
    });
  }

  async schema({ component = null, filter = null, signal } = {}) {
    return componentSchema({
      baseUrl: this.baseUrl,
      endpoint: SCHEMA_ENDPOINT,
      component,
      filter,
      signal,
      fetchImpl: this.fetchImpl,
    });
  }
}
