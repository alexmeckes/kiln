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
      issues: [],
      summaryText: 'Project health summary unavailable (service offline).',
    };
  }

  const scripts = health.scripts && typeof health.scripts === 'object' ? health.scripts : {};
  const assets = health.assets && typeof health.assets === 'object' ? health.assets : {};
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
  const summaryText = `Scripts ${scriptsPassed}/${totalScripts} (${scriptsFailed} failed) · Assets ${totalSizeLabel} (${missingAssets} missing, ${orphanAssets} orphan${orphanAssets === 1 ? '' : 's'} ${orphanSizeLabel})`;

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
  healthContainer = null,
  fetchAudit = fetchPerfAudit,
  loadHealth = null,
  document: docOverride = null,
} = {}) {
  let open = false;
  let loading = false;
  let lastSummary = summarizePerfAudit(null);
  let lastError = null;
  let lastHealth = summarizeProjectHealth(null);
  let lastHealthError = null;

  const resolveDoc = () =>
    docOverride ??
    healthContainer?.ownerDocument ??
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

  setOpen(false);
  render(null, null);
  if (healthContainer && typeof loadHealth === 'function') {
    renderHealth(null, null);
  }

  return {
    refresh,
    toggle,
    setOpen,
    render,
    renderHealth,
    observation: () => ({
      open,
      loading,
      tone: lastSummary.tone,
      pillLabel: lastSummary.pillLabel,
      advisoryCount: lastSummary.advisoryCount,
      checks: lastSummary.checks,
      summaryText: lastSummary.summaryText,
      error: lastError,
      health: lastHealth,
      healthError: lastHealthError,
    }),
  };
}
