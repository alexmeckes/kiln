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
  fetchAudit = fetchPerfAudit,
  document: docOverride = null,
} = {}) {
  let open = false;
  let loading = false;
  let lastSummary = summarizePerfAudit(null);
  let lastError = null;

  const resolveDoc = () =>
    docOverride ?? list?.ownerDocument ?? popover?.ownerDocument ?? button?.ownerDocument ?? null;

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

  const refresh = async () => {
    if (loading) return lastSummary;
    loading = true;
    if (refreshButton) refreshButton.disabled = true;
    try {
      const report = await fetchAudit();
      return render(report, null);
    } catch (error) {
      return render(null, error);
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

  return {
    refresh,
    toggle,
    setOpen,
    render,
    observation: () => ({
      open,
      loading,
      tone: lastSummary.tone,
      pillLabel: lastSummary.pillLabel,
      advisoryCount: lastSummary.advisoryCount,
      checks: lastSummary.checks,
      summaryText: lastSummary.summaryText,
      error: lastError,
    }),
  };
}
