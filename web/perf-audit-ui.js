// Live Kiln Studio Perf Readiness toolbar pill & popover backed by `GET /api/perf-audit`.
// Pure DOM updates via textContent only (zero innerHTML). Gracefully degrades when offline.
import { fetchPerfAudit } from './project-api.js';

export const PERF_PILL_CLASSES = Object.freeze({
  ok: 'perf-pill-ok',
  advisory: 'perf-pill-advisory',
  offline: 'perf-pill-offline',
});

function normalizeCheck(entry) {
  if (!entry || typeof entry !== 'object') {
    return null;
  }
  return {
    id: String(entry.id ?? 'unknown'),
    status: entry.status === 'ok' ? 'ok' : 'advisory',
    file: String(entry.file ?? ''),
    summary: String(entry.summary ?? ''),
    recommendation:
      entry.recommendation !== undefined && entry.recommendation !== null
        ? String(entry.recommendation)
        : null,
  };
}

/**
 * Pure deterministic summary of a `PerformanceReadiness` payload returned by
 * `GET /api/perf-audit` / `kiln doctor --perf-only`.
 */
export function summarizePerfAudit(audit) {
  if (
    !audit ||
    typeof audit !== 'object' ||
    (audit.status !== 'ok' && audit.status !== 'advisory')
  ) {
    return {
      tone: 'offline',
      pillLabel: 'Perf: offline',
      advisoryCount: 0,
      checks: [],
      summaryText: 'Static performance readiness audit unavailable (service offline).',
    };
  }

  const checks = Array.isArray(audit.checks)
    ? audit.checks.map(normalizeCheck).filter(Boolean)
    : [];
  const countedAdvisories = checks.filter((check) => check.status === 'advisory').length;
  const advisoryCount =
    Number.isInteger(audit.advisory_count) && audit.advisory_count >= 0
      ? audit.advisory_count
      : countedAdvisories;

  if (audit.status === 'ok' && advisoryCount === 0) {
    return {
      tone: 'ok',
      pillLabel: 'Perf: OPT-3',
      advisoryCount: 0,
      checks,
      summaryText:
        'All static performance readiness checks passed (opt-level=3, wasm-release, physics solver stripping).',
    };
  }

  const displayCount = Math.max(1, advisoryCount);
  const noun = displayCount === 1 ? 'advisory' : 'advisories';
  return {
    tone: 'advisory',
    pillLabel: `Perf: ${displayCount} ${noun}`,
    advisoryCount: displayCount,
    checks,
    summaryText: `${displayCount} static performance readiness ${noun} detected.`,
  };
}

export function formatByteSize(bytes) {
  const num = Number(bytes);
  if (!Number.isFinite(num) || num <= 0) return '0 B';
  if (num < 1024) return `${Math.round(num)} B`;
  if (num < 1024 * 1024) return `${(num / 1024).toFixed(1)} KiB`;
  return `${(num / (1024 * 1024)).toFixed(2)} MiB`;
}

function normalizeHealthIssue(entry) {
  if (!entry || typeof entry !== 'object') return null;
  return {
    category: String(entry.category ?? 'issue'),
    path: String(entry.path ?? ''),
    message: String(entry.message ?? ''),
  };
}

function normalizeBudgetAlert(entry) {
  if (!entry || typeof entry !== 'object') return null;
  const severity = entry.severity === 'exceeded' ? 'exceeded' : 'warning';
  return {
    scene: String(entry.scene ?? ''),
    metric: String(entry.metric ?? ''),
    count: Math.max(0, Math.trunc(Number(entry.count ?? 0)) || 0),
    limit: Math.max(0, Math.trunc(Number(entry.limit ?? 0)) || 0),
    severity,
    message: String(entry.message ?? ''),
  };
}

function summarizeBudgetSection(raw) {
  if (!raw || typeof raw !== 'object') return null;
  const alerts = Array.isArray(raw.alerts)
    ? raw.alerts.map(normalizeBudgetAlert).filter(Boolean)
    : [];
  const exceededCount = Math.max(
    0,
    Math.trunc(Number(raw.exceeded_count ?? 0)) ||
      alerts.filter((alert) => alert.severity === 'exceeded').length,
  );
  const warningsCount = Math.max(
    0,
    Math.trunc(Number(raw.warnings_count ?? 0)) ||
      alerts.filter((alert) => alert.severity === 'warning').length,
  );
  const status =
    raw.status === 'exceeded' || exceededCount > 0
      ? 'exceeded'
      : raw.status === 'warning' || warningsCount > 0
        ? 'warning'
        : 'ok';
  const passed = Boolean(raw.passed ?? status !== 'exceeded');
  const label =
    status === 'exceeded'
      ? `Budget: ${exceededCount || 1} exceeded`
      : status === 'warning'
        ? `Budget: ${warningsCount || 1} warning${(warningsCount || 1) === 1 ? '' : 's'}`
        : 'Budget OK';
  return {
    status,
    passed,
    warningsCount,
    exceededCount,
    label,
    alerts,
  };
}

/**
 * Pure deterministic summary of a `GET /api/health` (`kiln health`) payload.
 */
export function summarizeProjectHealth(health) {
  if (
    !health ||
    typeof health !== 'object' ||
    !['ok', 'ok_with_advisories', 'failed'].includes(health.status)
  ) {
    return {
      tone: 'offline',
      status: 'offline',
      badgeLabel: 'OFFLINE',
      passed: false,
      scriptsPassed: 0,
      scriptsFailed: 0,
      totalScripts: 0,
      missingAssets: 0,
      orphanAssets: 0,
      orphanBytes: 0,
      totalAssetBytes: 0,
      totalSizeLabel: '0 B',
      orphanSizeLabel: '0 B',
      budget: null,
      issues: [],
      summaryText: 'Project health summary unavailable (service offline).',
    };
  }

  const scripts = health.scripts && typeof health.scripts === 'object' ? health.scripts : {};
  const assets = health.assets && typeof health.assets === 'object' ? health.assets : {};
  const budget = summarizeBudgetSection(health.budget);
  const scriptsPassed = Math.max(0, Math.trunc(Number(scripts.passed_scripts ?? 0)) || 0);
  const scriptsFailed = Math.max(0, Math.trunc(Number(scripts.failed_scripts ?? 0)) || 0);
  const totalScripts = Math.max(
    scriptsPassed + scriptsFailed,
    Math.trunc(Number(scripts.total_scripts ?? 0)) || 0,
  );
  const missingAssets = Math.max(0, Math.trunc(Number(assets.missing_count ?? 0)) || 0);
  const orphanAssets = Math.max(0, Math.trunc(Number(assets.orphan_count ?? 0)) || 0);
  const orphanBytes = Math.max(0, Number(assets.orphan_bytes ?? 0) || 0);
  const totalAssetBytes = Math.max(0, Number(assets.total_asset_bytes ?? 0) || 0);
  const totalSizeLabel = formatByteSize(totalAssetBytes);
  const orphanSizeLabel = formatByteSize(orphanBytes);
  const issues = Array.isArray(health.issues)
    ? health.issues.map(normalizeHealthIssue).filter(Boolean)
    : [];

  const tone =
    health.status === 'ok' ? 'ok' : health.status === 'ok_with_advisories' ? 'advisory' : 'failed';
  const badgeLabel = tone === 'ok' ? 'OK' : tone === 'advisory' ? 'ADVISORY' : 'FAILED';
  const passed = Boolean(health.passed ?? tone !== 'failed');
  const baseSummary = `Scripts ${scriptsPassed}/${totalScripts} (${scriptsFailed} failed) · Assets ${totalSizeLabel} (${missingAssets} missing, ${orphanAssets} orphan${orphanAssets === 1 ? '' : 's'} ${orphanSizeLabel})`;
  const summaryText = budget ? `${baseSummary} · ${budget.label}` : baseSummary;

  return {
    tone,
    status: health.status,
    badgeLabel,
    passed,
    scriptsPassed,
    scriptsFailed,
    totalScripts,
    missingAssets,
    orphanAssets,
    orphanBytes,
    totalAssetBytes,
    totalSizeLabel,
    orphanSizeLabel,
    budget,
    issues,
    summaryText,
  };
}

function setPillToneClass(button, tone) {
  if (!button?.classList) return;
  for (const [key, className] of Object.entries(PERF_PILL_CLASSES)) {
    button.classList.toggle(className, key === tone);
  }
}

function makeNode(doc, tag, className, text) {
  const node = doc.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function replaceContainerChildren(container, nodes) {
  if (!container) return;
  if (typeof container.replaceChildren === 'function') {
    container.replaceChildren(...nodes);
  } else {
    container.textContent = '';
    for (const node of nodes) {
      container.append?.(node);
    }
  }
}

function resolveDetailBody(details) {
  if (!details) return null;
  if (typeof details.querySelector === 'function') {
    const found = details.querySelector('.perf-audit-detail-body');
    if (found) return found;
  }
  return details.body ?? details;
}

/**
 * Pure deterministic summary of a `GET /api/scene-tree` payload.
 */
export function summarizeSceneTree(report) {
  if (!report || typeof report !== 'object') {
    return {
      ok: false,
      scene: '',
      totalEntities: 0,
      rootCount: 0,
      lines: [],
      nodes: [],
      summaryText: 'Scene tree unavailable (service offline).',
    };
  }
  const scene = String(report.scene ?? '');
  const roots = Array.isArray(report.roots) ? report.roots : [];
  const totalEntities = Math.max(
    0,
    Math.trunc(Number(report.total_entities ?? report.node_count ?? roots.length)) || 0,
  );
  const lines = [];
  const flatNodes = [];
  const walk = (nodes, depth) => {
    for (const node of nodes) {
      if (!node || typeof node !== 'object' || flatNodes.length >= 48) break;
      const clampedDepth = Math.min(depth, 6);
      const indent = '  '.repeat(clampedDepth);
      const id = String(node.id ?? '');
      const label = String(node.label || id || 'entity');
      const comps = Array.isArray(node.components) ? node.components.map((c) => String(c)) : [];
      const active = node.active !== false;
      const tag = comps.length > 0 ? ` [${comps.slice(0, 3).join(', ')}]` : '';
      lines.push(`${indent}${label}${tag}`);
      flatNodes.push({
        id,
        label,
        depth: clampedDepth,
        components: comps,
        componentCount: comps.length,
        active,
      });
      if (Array.isArray(node.children) && node.children.length > 0) {
        walk(node.children, depth + 1);
      }
    }
  };
  walk(roots, 0);
  const summaryText = `${scene || 'Active scene'} · ${totalEntities} entit${totalEntities === 1 ? 'y' : 'ies'} (${roots.length} root${roots.length === 1 ? '' : 's'})`;
  return {
    ok: true,
    scene,
    totalEntities,
    rootCount: roots.length,
    lines,
    nodes: flatNodes,
    summaryText,
  };
}

/**
 * Pure deterministic summary of a `GET /api/budget` payload.
 */
export function summarizeSceneBudget(report) {
  if (!report || typeof report !== 'object') {
    return {
      ok: false,
      status: 'offline',
      scenesScanned: 0,
      warningsCount: 0,
      exceededCount: 0,
      lines: [],
      summaryText: 'Scene budget unavailable (service offline).',
    };
  }
  const scenesScanned = Math.max(0, Math.trunc(Number(report.scenes_scanned ?? 0)) || 0);
  const warningsCount = Math.max(0, Math.trunc(Number(report.warnings_count ?? 0)) || 0);
  const exceededCount = Math.max(0, Math.trunc(Number(report.exceeded_count ?? 0)) || 0);
  const status = String(
    report.status ?? (exceededCount > 0 ? 'exceeded' : warningsCount > 0 ? 'warning' : 'ok'),
  );
  const scenes = Array.isArray(report.scenes) ? report.scenes : [];
  const lines = [];
  for (const s of scenes.slice(0, 12)) {
    if (!s || typeof s !== 'object') continue;
    const rel = String(s.scene ?? 'scene');
    const c = s.counts && typeof s.counts === 'object' ? s.counts : {};
    const lights = Number(c.local_lights ?? 0) || 0;
    const scripts = Number(c.scripts ?? 0) || 0;
    const entities = Number(c.entities ?? 0) || 0;
    lines.push(`${rel}: ${entities} entities, ${lights} lights, ${scripts} scripts`);
  }
  const summaryText = `${scenesScanned} scene${scenesScanned === 1 ? '' : 's'} · ${status.toUpperCase()} (${warningsCount} warn, ${exceededCount} exceeded)`;
  return { ok: true, status, scenesScanned, warningsCount, exceededCount, lines, summaryText };
}

/**
 * Pure deterministic summary of a `GET /api/asset-audit` payload.
 */
export function summarizeAssetAudit(report) {
  if (!report || typeof report !== 'object') {
    return {
      ok: false,
      missingCount: 0,
      orphanCount: 0,
      totalBytes: 0,
      lines: [],
      summaryText: 'Asset audit unavailable (service offline).',
    };
  }
  const missingCount = Math.max(0, Math.trunc(Number(report.missing_count ?? 0)) || 0);
  const orphanCount = Math.max(0, Math.trunc(Number(report.orphan_count ?? 0)) || 0);
  const totalBytes = Math.max(0, Number(report.total_asset_bytes ?? 0) || 0);
  const orphanBytes = Math.max(0, Number(report.orphan_bytes ?? 0) || 0);
  const largest = Array.isArray(report.largest_assets) ? report.largest_assets : [];
  const lines = largest.slice(0, 8).map((entry) => {
    const path = String(entry?.path ?? entry?.id ?? 'asset');
    const bytes = formatByteSize(entry?.bytes ?? 0);
    return `${path} (${bytes})`;
  });
  const summaryText = `Total ${formatByteSize(totalBytes)} · ${missingCount} missing · ${orphanCount} orphan${orphanCount === 1 ? '' : 's'} (${formatByteSize(orphanBytes)})`;
  return { ok: true, missingCount, orphanCount, totalBytes, lines, summaryText };
}

export const QUICK_SPAWN_PRESETS = Object.freeze([
  Object.freeze({
    kind: 'mesh_prop',
    buttonLabel: '+ Prop',
    entityLabel: 'Mesh Prop',
    title: 'Quick-spawn 3D box prop via guarded entity.create',
  }),
  Object.freeze({
    kind: 'point_light',
    buttonLabel: '+ Light',
    entityLabel: 'Point Light',
    title: 'Quick-spawn 3D point light via guarded entity.create',
  }),
  Object.freeze({
    kind: 'sprite',
    buttonLabel: '+ Sprite',
    entityLabel: 'Sprite',
    title: 'Quick-spawn 2D sprite entity via guarded entity.create',
  }),
  Object.freeze({
    kind: 'script_beacon',
    buttonLabel: '+ Beacon',
    entityLabel: 'Script Beacon',
    title: 'Quick-spawn live scripted beacon via guarded entity.create',
  }),
]);

const DEFAULT_SPRITE_TEXTURE_ID = '0'.repeat(64);
const SHA256_RE = /^[0-9a-f]{64}$/;

function generateQuickSpawnId() {
  if (typeof globalThis.crypto?.randomUUID === 'function') {
    return globalThis.crypto.randomUUID();
  }
  return '00000000-0000-4000-8000-000000000001';
}

function normalizeVec3(value, fallback) {
  if (
    Array.isArray(value) &&
    value.length === 3 &&
    value.every((n) => typeof n === 'number' && Number.isFinite(n))
  ) {
    return [value[0], value[1], value[2]];
  }
  return [...fallback];
}

/**
 * Pure schema-compliant builder for guarded `entity.create` quick-spawn presets.
 * Supports `'mesh_prop'`, `'point_light'`, `'sprite'`, and `'script_beacon'`.
 */
export function buildQuickSpawnOperation(kind, id = null, options = {}) {
  const normalizedKind = String(kind ?? '').trim();
  const preset = QUICK_SPAWN_PRESETS.find((entry) => entry.kind === normalizedKind);
  if (!preset) {
    throw new Error(
      `Unknown quick-spawn kind "${normalizedKind}". Expected one of: ${QUICK_SPAWN_PRESETS.map((p) => p.kind).join(', ')}.`,
    );
  }
  const entityId =
    typeof id === 'string' && id.trim().length > 0 ? id.trim() : generateQuickSpawnId();
  const label =
    typeof options.label === 'string' && options.label.trim().length > 0
      ? options.label.trim()
      : preset.entityLabel;
  const parent =
    typeof options.parent === 'string' && options.parent.trim().length > 0
      ? options.parent.trim()
      : null;

  let components;
  if (normalizedKind === 'mesh_prop') {
    const translation = normalizeVec3(options.position, [0, 1, 0]);
    components = {
      'engine.transform3d@1': {
        translation,
        rotation: [0, 0, 0, 1],
        scale: [1, 1, 1],
      },
      'engine.shape@1': {
        kind: 'box',
        color: [0.68, 0.74, 0.84],
      },
      'engine.material@1': {
        color: [0.68, 0.74, 0.84],
        metallic: 0.1,
        roughness: 0.55,
      },
    };
  } else if (normalizedKind === 'point_light') {
    const translation = normalizeVec3(options.position, [0, 3, 0]);
    components = {
      'engine.transform3d@1': {
        translation,
        rotation: [0, 0, 0, 1],
        scale: [1, 1, 1],
      },
      'engine.light@1': {
        kind: 'point',
        color: [1.0, 0.88, 0.72],
        intensity: 5.0,
        range: 12.0,
        enabled: true,
        cast_shadows: false,
      },
    };
  } else if (normalizedKind === 'sprite') {
    const translation = normalizeVec3(options.position, [0, 0, 0]);
    const rawTexture = typeof options.textureId === 'string' ? options.textureId.trim() : '';
    const texture = SHA256_RE.test(rawTexture) ? rawTexture : DEFAULT_SPRITE_TEXTURE_ID;
    components = {
      'engine.transform3d@1': {
        translation,
        rotation: [0, 0, 0, 1],
        scale: [1, 1, 1],
      },
      'engine.sprite@1': {
        texture,
        size: [1.0, 1.0],
        anchor: [0.5, 0.5],
        uv_rect: [0, 0, 1, 1],
        flip_x: false,
        flip_y: false,
        tint: [1.0, 1.0, 1.0, 1.0],
        layer: 0,
        filter: 'nearest',
      },
    };
  } else {
    const translation = normalizeVec3(options.position, [0, 1.5, 0]);
    components = {
      'engine.transform3d@1': {
        translation,
        rotation: [0, 0, 0, 1],
        scale: [0.9, 0.9, 0.9],
      },
      'engine.shape@1': {
        kind: 'sphere',
        color: [0.35, 0.88, 1.0],
      },
      'engine.material@1': {
        color: [0.35, 0.88, 1.0],
        emissive: [0.15, 0.65, 1.0],
        metallic: 0.4,
        roughness: 0.25,
      },
      'engine.script@1': {
        enabled: true,
        fuel_limit: 1024,
        params: {},
        source:
          '// Quick-Spawn Beacon\nlet t = tick();\nlet glow = 0.5 + 0.5 * sin(t * 0.12);\nset_emissive(0.15, 0.55 + glow * 0.4, 0.95 + glow * 0.5);\n',
      },
    };
  }

  return {
    op: 'entity.create',
    entity_id: entityId,
    entity: {
      label,
      parent,
      components,
    },
  };
}

/**
 * Pure guarded operation builder for toggling `engine.activation@1` on an entity.
 */
export function buildToggleActiveOperation(scene, entityId, nextActive) {
  const entity = scene?.entities?.[entityId];
  if (!entity || typeof entity !== 'object') return null;
  const enabled = Boolean(nextActive);
  const existing = entity.components?.['engine.activation@1'];
  if (existing && typeof existing === 'object') {
    return {
      op: 'component.set',
      entity_id: String(entityId),
      component: 'engine.activation@1',
      pointer: '/enabled',
      expected: existing.enabled !== false,
      value: enabled,
    };
  }
  return {
    op: 'component.add',
    entity_id: String(entityId),
    component: 'engine.activation@1',
    value: { enabled },
  };
}

/**
 * Mounts the Studio top-bar performance readiness pill and popover.
 * Never throws on 404/offline fetches; always renders safely via textContent.
 */
export function createPerfAuditController({
  button = null,
  popover = null,
  list = null,
  summary = null,
  refreshButton = null,
  autoFixButton = null,
  autoFixStatus = null,
  healthContainer = null,
  treeDetails = null,
  spawnBar = null,
  budgetDetails = null,
  assetsDetails = null,
  fetchAudit = fetchPerfAudit,
  loadHealth = null,
  runPerfFix = null,
  loadSceneTree = null,
  loadSceneBudget = null,
  loadAssetAudit = null,
  onSelectEntity = null,
  getSelectedEntityId = null,
  onQuickSpawnEntity = null,
  onToggleEntityActive = null,
  document: docOverride = null,
} = {}) {
  let open = false;
  let loading = false;
  let fixing = false;
  let lastSummary = summarizePerfAudit(null);
  let lastError = null;
  let lastHealth = summarizeProjectHealth(null);
  let lastHealthError = null;
  let lastFixStatus = '';
  let selectedEntityId = typeof getSelectedEntityId === 'function' ? getSelectedEntityId() : null;
  let treeRowButtons = [];
  const detailState = {
    tree: null,
    budget: null,
    assets: null,
  };

  const resolveDoc = () =>
    docOverride ??
    spawnBar?.ownerDocument ??
    healthContainer?.ownerDocument ??
    treeDetails?.ownerDocument ??
    budgetDetails?.ownerDocument ??
    assetsDetails?.ownerDocument ??
    list?.ownerDocument ??
    popover?.ownerDocument ??
    button?.ownerDocument ??
    null;

  const setOpen = (next) => {
    open = Boolean(next);
    if (popover) {
      popover.hidden = !open;
    }
    if (button) {
      button.setAttribute?.('aria-expanded', String(open));
    }
    return open;
  };

  const toggle = () => setOpen(!open);

  const renderList = (state) => {
    if (!list) return;
    const doc = resolveDoc();
    if (!doc?.createElement) return;
    const items = [];
    if (state.checks.length === 0) {
      items.push(
        makeNode(
          doc,
          'li',
          'perf-audit-empty',
          state.tone === 'offline'
            ? 'Connect to kiln serve to run live static performance readiness checks.'
            : 'No individual checks reported.',
        ),
      );
    } else {
      for (const check of state.checks) {
        const li = makeNode(doc, 'li', `perf-audit-item perf-audit-item-${check.status}`);
        const head = makeNode(doc, 'div', 'perf-audit-item-head');
        const badge = makeNode(
          doc,
          'span',
          `mono perf-check-badge perf-check-badge-${check.status}`,
          check.status.toUpperCase(),
        );
        const title = makeNode(
          doc,
          'span',
          'mono perf-check-id',
          check.file ? `${check.id} (${check.file})` : check.id,
        );
        head.append(badge, title);
        const desc = makeNode(doc, 'p', 'perf-check-summary', check.summary);
        li.append(head, desc);
        if (check.recommendation) {
          const rec = makeNode(doc, 'p', 'perf-check-rec', `Tip: ${check.recommendation}`);
          li.append(rec);
        }
        items.push(li);
      }
    }
    if (typeof list.replaceChildren === 'function') {
      list.replaceChildren(...items);
    } else {
      list.textContent = '';
      for (const item of items) {
        list.append?.(item);
      }
    }
  };

  const render = (audit, error = null) => {
    lastSummary = summarizePerfAudit(audit);
    lastError = error ? String(error.message || error) : null;

    if (button) {
      button.textContent = lastSummary.pillLabel;
      setPillToneClass(button, lastSummary.tone);
      if (button.dataset) {
        button.dataset.tone = lastSummary.tone;
      }
      button.setAttribute?.('aria-expanded', String(open));
      button.setAttribute?.('title', lastSummary.summaryText);
    }
    if (summary) {
      summary.textContent = lastError
        ? `${lastSummary.summaryText} (${lastError})`
        : lastSummary.summaryText;
    }
    if (autoFixButton) {
      const canFix =
        typeof runPerfFix === 'function' &&
        lastSummary.tone === 'advisory' &&
        lastSummary.advisoryCount > 0;
      autoFixButton.hidden = !canFix;
      autoFixButton.disabled = fixing || !canFix;
    }
    renderList(lastSummary);
    return lastSummary;
  };

  const renderHealth = (health, error = null) => {
    lastHealth = summarizeProjectHealth(health);
    lastHealthError = error ? String(error.message || error) : null;
    if (!healthContainer) return lastHealth;
    const doc = resolveDoc();
    if (!doc?.createElement) return lastHealth;

    healthContainer.hidden = false;
    const nodes = [];
    const header = makeNode(doc, 'div', 'perf-health-header');
    const title = makeNode(doc, 'strong', '', 'Project Health & Assets');
    const badge = makeNode(
      doc,
      'span',
      `mono perf-health-badge perf-health-badge-${lastHealth.tone}`,
      lastHealth.badgeLabel,
    );
    header.append(title, badge);
    nodes.push(header);

    const metrics = makeNode(
      doc,
      'p',
      'mono perf-health-metrics',
      lastHealthError ? `${lastHealth.summaryText} (${lastHealthError})` : lastHealth.summaryText,
    );
    nodes.push(metrics);

    if (lastHealth.budget) {
      const budgetBlock = makeNode(doc, 'div', 'perf-health-budget');
      const budgetLine = makeNode(
        doc,
        'div',
        `mono perf-health-budget-status perf-health-budget-${lastHealth.budget.status}`,
        lastHealth.budget.label,
      );
      budgetBlock.append(budgetLine);
      if (lastHealth.budget.alerts.length > 0) {
        const alertList = makeNode(doc, 'ul', 'perf-health-budget-alerts');
        for (const alert of lastHealth.budget.alerts) {
          const detail = alert.message || `${alert.metric} ${alert.count}/${alert.limit}`;
          const alertText = alert.scene ? `${alert.scene} · ${detail}` : detail;
          const li = makeNode(
            doc,
            'li',
            `mono perf-health-budget-alert perf-health-budget-alert-${alert.severity}`,
            alertText,
          );
          alertList.append(li);
        }
        budgetBlock.append(alertList);
      }
      nodes.push(budgetBlock);
    }

    if (lastHealth.issues.length > 0) {
      const ul = makeNode(doc, 'ul', 'perf-health-issues');
      for (const issue of lastHealth.issues) {
        const li = makeNode(
          doc,
          'li',
          'mono perf-health-issue',
          issue.path
            ? `[${issue.category}] ${issue.path}: ${issue.message}`
            : `[${issue.category}] ${issue.message}`,
        );
        ul.append(li);
      }
      nodes.push(ul);
    }

    if (typeof healthContainer.replaceChildren === 'function') {
      healthContainer.replaceChildren(...nodes);
    } else {
      healthContainer.textContent = '';
      for (const node of nodes) {
        healthContainer.append?.(node);
      }
    }
    return lastHealth;
  };

  const syncTreeSelectionHighlight = () => {
    for (const rowBtn of treeRowButtons) {
      const isSelected = Boolean(selectedEntityId && rowBtn.dataset?.entityId === selectedEntityId);
      rowBtn.classList?.toggle?.('is-selected', isSelected);
      rowBtn.setAttribute?.('aria-pressed', String(isSelected));
    }
  };

  const setSelectedEntity = (entityId) => {
    selectedEntityId = entityId ? String(entityId) : null;
    syncTreeSelectionHighlight();
    return selectedEntityId;
  };

  const renderDetail = (kind, detailsEl, summarized, error = null) => {
    detailState[kind] = { ...summarized, error };
    const body = resolveDetailBody(detailsEl);
    if (!body) return detailState[kind];
    const doc = resolveDoc();
    if (!doc?.createElement) {
      body.textContent = error ? `${summarized.summaryText} (${error})` : summarized.summaryText;
      return detailState[kind];
    }
    const nodes = [
      makeNode(
        doc,
        'p',
        'mono perf-audit-detail-summary',
        error ? `${summarized.summaryText} (${error})` : summarized.summaryText,
      ),
    ];
    if (kind === 'tree') {
      if (typeof getSelectedEntityId === 'function') {
        const current = getSelectedEntityId();
        if (current) selectedEntityId = String(current);
      }
      treeRowButtons = [];
      if (Array.isArray(summarized.nodes) && summarized.nodes.length > 0) {
        const ul = makeNode(doc, 'ul', 'perf-audit-detail-list perf-audit-tree-list');
        for (const item of summarized.nodes) {
          const li = makeNode(doc, 'li', 'perf-tree-item');
          const isSelected = Boolean(selectedEntityId && item.id === selectedEntityId);
          const rowClasses = [
            'mono',
            'perf-tree-row',
            isSelected ? 'is-selected' : '',
            item.active ? '' : 'is-inactive',
          ]
            .filter(Boolean)
            .join(' ');
          const btn = makeNode(doc, 'button', rowClasses);
          btn.type = 'button';
          btn.classList?.toggle?.('is-selected', isSelected);
          btn.classList?.toggle?.('is-inactive', !item.active);
          if (btn.dataset) {
            btn.dataset.entityId = item.id;
            btn.dataset.depth = String(item.depth);
          }
          btn.setAttribute?.('aria-pressed', String(isSelected));
          btn.setAttribute?.(
            'aria-label',
            `${item.label} (${item.componentCount} components, ${item.active ? 'active' : 'inactive'})`,
          );
          const indentPrefix = item.depth > 0 ? `${'  '.repeat(item.depth)}↳ ` : '';
          const labelSpan = makeNode(
            doc,
            'span',
            'perf-tree-label',
            `${indentPrefix}${item.label}`,
          );
          const metaSpan = makeNode(doc, 'span', 'perf-tree-meta');
          const stateSpan = makeNode(
            doc,
            'span',
            `perf-tree-status ${item.active ? 'perf-tree-status-active' : 'perf-tree-status-inactive'}`,
            item.active ? '●' : 'off',
          );
          const countSpan = makeNode(doc, 'span', 'perf-tree-count', `${item.componentCount}c`);
          metaSpan.append(stateSpan, countSpan);
          btn.append(labelSpan, metaSpan);
          btn.addEventListener?.('click', () => {
            setSelectedEntity(item.id);
            onSelectEntity?.(item.id, item);
          });
          treeRowButtons.push(btn);
          li.append(btn);
          const toggleBtn = makeNode(
            doc,
            'button',
            `mono perf-tree-toggle ${item.active ? 'is-active' : 'is-inactive'}`,
            item.active ? 'On' : 'Off',
          );
          toggleBtn.type = 'button';
          toggleBtn.classList?.toggle?.('is-active', item.active);
          toggleBtn.classList?.toggle?.('is-inactive', !item.active);
          if (toggleBtn.dataset) {
            toggleBtn.dataset.toggleEntityId = item.id;
          }
          toggleBtn.setAttribute?.('aria-pressed', String(item.active));
          toggleBtn.setAttribute?.(
            'aria-label',
            `${item.active ? 'Disable' : 'Enable'} ${item.label}`,
          );
          toggleBtn.addEventListener?.('click', async () => {
            const nextActive = !item.active;
            if (typeof onToggleEntityActive === 'function') {
              await onToggleEntityActive(item.id, nextActive, item);
            }
            item.active = nextActive;
            btn.classList?.toggle?.('is-inactive', !nextActive);
            stateSpan.className = `perf-tree-status ${nextActive ? 'perf-tree-status-active' : 'perf-tree-status-inactive'}`;
            stateSpan.textContent = nextActive ? '●' : 'off';
            toggleBtn.textContent = nextActive ? 'On' : 'Off';
            toggleBtn.classList?.toggle?.('is-active', nextActive);
            toggleBtn.classList?.toggle?.('is-inactive', !nextActive);
            toggleBtn.setAttribute?.('aria-pressed', String(nextActive));
            toggleBtn.setAttribute?.(
              'aria-label',
              `${nextActive ? 'Disable' : 'Enable'} ${item.label}`,
            );
          });
          li.append(toggleBtn);
          ul.append(li);
        }
        nodes.push(ul);
      }
    } else if (summarized.lines.length > 0) {
      const ul = makeNode(doc, 'ul', 'perf-audit-detail-list');
      for (const line of summarized.lines) {
        ul.append(makeNode(doc, 'li', 'mono perf-audit-detail-item', line));
      }
      nodes.push(ul);
    }
    replaceContainerChildren(body, nodes);
    return detailState[kind];
  };

  const loadDetail = async (kind) => {
    const config = {
      tree: { el: treeDetails, loader: loadSceneTree, summarize: summarizeSceneTree },
      budget: { el: budgetDetails, loader: loadSceneBudget, summarize: summarizeSceneBudget },
      assets: { el: assetsDetails, loader: loadAssetAudit, summarize: summarizeAssetAudit },
    }[kind];
    if (!config || typeof config.loader !== 'function') return null;
    try {
      const payload = await config.loader();
      return renderDetail(kind, config.el, config.summarize(payload), null);
    } catch (error) {
      return renderDetail(kind, config.el, config.summarize(null), String(error?.message || error));
    }
  };

  const setAutoFixStatus = (text) => {
    lastFixStatus = String(text ?? '');
    if (autoFixStatus) {
      autoFixStatus.textContent = lastFixStatus;
      autoFixStatus.hidden = !lastFixStatus;
    }
  };

  const autoFix = async (dryRun = false) => {
    if (fixing || typeof runPerfFix !== 'function') return null;
    fixing = true;
    if (autoFixButton) autoFixButton.disabled = true;
    setAutoFixStatus(dryRun ? 'Previewing Cargo.toml fixes…' : 'Applying Cargo.toml perf fixes…');
    try {
      const result = await runPerfFix(dryRun);
      const changes = Array.isArray(result?.changes) ? result.changes : [];
      if (result?.changed) {
        setAutoFixStatus(
          `${dryRun ? 'Would apply' : 'Applied'} ${changes.length} fix${changes.length === 1 ? '' : 'es'} to ${String(result.file || 'Cargo.toml')}.`,
        );
      } else {
        setAutoFixStatus('No Cargo.toml profile changes needed.');
      }
      await refresh();
      return result;
    } catch (error) {
      setAutoFixStatus(`Auto-fix failed: ${String(error?.message || error)}`);
      return null;
    } finally {
      fixing = false;
      if (autoFixButton) {
        const canFix =
          typeof runPerfFix === 'function' &&
          lastSummary.tone === 'advisory' &&
          lastSummary.advisoryCount > 0;
        autoFixButton.hidden = !canFix;
        autoFixButton.disabled = !canFix;
      }
    }
  };

  const refresh = async () => {
    if (loading) return lastSummary;
    loading = true;
    if (refreshButton) refreshButton.disabled = true;
    try {
      let auditResult;
      try {
        const report = await fetchAudit();
        auditResult = render(report, null);
      } catch (error) {
        auditResult = render(null, error);
      }
      if (typeof loadHealth === 'function') {
        try {
          const healthReport = await loadHealth();
          renderHealth(healthReport, null);
        } catch (error) {
          renderHealth(null, error);
        }
      }
      if (treeDetails?.open && typeof loadSceneTree === 'function') {
        await loadDetail('tree');
      }
      if (budgetDetails?.open && typeof loadSceneBudget === 'function') {
        await loadDetail('budget');
      }
      if (assetsDetails?.open && typeof loadAssetAudit === 'function') {
        await loadDetail('assets');
      }
      return auditResult;
    } finally {
      loading = false;
      if (refreshButton) refreshButton.disabled = false;
    }
  };

  button?.addEventListener?.('click', () => {
    toggle();
  });
  refreshButton?.addEventListener?.('click', () => {
    void refresh();
  });
  autoFixButton?.addEventListener?.('click', () => {
    void autoFix(false);
  });
  treeDetails?.addEventListener?.('toggle', () => {
    if (treeDetails.open) void loadDetail('tree');
  });
  budgetDetails?.addEventListener?.('toggle', () => {
    if (budgetDetails.open) void loadDetail('budget');
  });
  assetsDetails?.addEventListener?.('toggle', () => {
    if (assetsDetails.open) void loadDetail('assets');
  });

  const quickSpawn = async (kind) => {
    if (typeof onQuickSpawnEntity !== 'function') return null;
    const result = await onQuickSpawnEntity(kind);
    if (treeDetails?.open && typeof loadSceneTree === 'function') {
      await loadDetail('tree');
    }
    return result;
  };

  const bindSpawnBar = () => {
    if (!spawnBar) return;
    const existingButtons =
      typeof spawnBar.querySelectorAll === 'function'
        ? [...spawnBar.querySelectorAll('[data-quick-spawn]')]
        : Array.isArray(spawnBar.children)
          ? spawnBar.children.filter((child) => Boolean(child?.dataset?.quickSpawn))
          : [];
    if (existingButtons.length > 0) {
      for (const spawnBtn of existingButtons) {
        const kind = spawnBtn.dataset?.quickSpawn || spawnBtn.getAttribute?.('data-quick-spawn');
        if (!kind) continue;
        spawnBtn.addEventListener?.('click', () => {
          void quickSpawn(kind);
        });
      }
      return;
    }
    const doc = resolveDoc();
    if (!doc?.createElement) return;
    const buttons = [];
    for (const preset of QUICK_SPAWN_PRESETS) {
      const spawnBtn = makeNode(doc, 'button', 'mono perf-spawn-btn', preset.buttonLabel);
      spawnBtn.type = 'button';
      if (spawnBtn.dataset) {
        spawnBtn.dataset.quickSpawn = preset.kind;
      }
      spawnBtn.setAttribute?.('data-quick-spawn', preset.kind);
      spawnBtn.setAttribute?.('title', preset.title);
      spawnBtn.setAttribute?.('aria-label', preset.title);
      spawnBtn.addEventListener?.('click', () => {
        void quickSpawn(preset.kind);
      });
      buttons.push(spawnBtn);
    }
    replaceContainerChildren(spawnBar, buttons);
  };

  bindSpawnBar();
  setOpen(false);
  render(null, null);
  if (healthContainer && typeof loadHealth === 'function') {
    renderHealth(null, null);
  }

  return {
    refresh,
    autoFix,
    quickSpawn,
    loadDetail,
    setSelectedEntity,
    toggle,
    setOpen,
    render,
    renderHealth,
    observation: () => ({
      open,
      loading,
      fixing,
      tone: lastSummary.tone,
      pillLabel: lastSummary.pillLabel,
      advisoryCount: lastSummary.advisoryCount,
      checks: lastSummary.checks,
      summaryText: lastSummary.summaryText,
      error: lastError,
      health: lastHealth,
      healthError: lastHealthError,
      fixStatus: lastFixStatus,
      selectedEntityId,
      details: { ...detailState },
    }),
  };
}
