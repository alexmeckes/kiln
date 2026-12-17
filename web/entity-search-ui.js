// Live Kiln Studio Cross-Scene Quick-Search (`Ctrl+K`) backed by `GET /api/find`.
// Pure DOM updates via textContent only (zero innerHTML). Gracefully degrades when offline.
import { findEntities as apiFindEntities } from './project-api.js';

export const ENTITY_SEARCH_LIMIT = 25;

function normalizeMatch(entry) {
  if (!entry || typeof entry !== 'object') {
    return null;
  }
  const components = Array.isArray(entry.components)
    ? entry.components.map((kind) => String(kind)).filter(Boolean)
    : [];
  return {
    scene: String(entry.scene ?? ''),
    id: String(entry.id ?? ''),
    label: String(entry.label ?? ''),
    components,
  };
}

/**
 * Pure deterministic summary of a `GET /api/find` result payload.
 */
export function summarizeFindResult(result) {
  if (!result || typeof result !== 'object' || !Array.isArray(result.matches)) {
    return {
      tone: 'offline',
      matches: [],
      totalMatches: 0,
      scenesScanned: 0,
      truncated: false,
      summaryText: 'Cross-scene entity search unavailable (service offline).',
    };
  }

  const matches = result.matches.map(normalizeMatch).filter(Boolean);
  const totalMatches =
    Number.isInteger(result.total_matches) && result.total_matches >= matches.length
      ? result.total_matches
      : matches.length;
  const scenesScanned =
    Number.isInteger(result.scenes_scanned) && result.scenes_scanned >= 0
      ? result.scenes_scanned
      : 0;
  const truncated = Boolean(result.truncated);
  const sceneNoun = scenesScanned === 1 ? 'scene' : 'scenes';

  if (matches.length === 0) {
    return {
      tone: 'empty',
      matches,
      totalMatches: 0,
      scenesScanned,
      truncated: false,
      summaryText: `No matching entities across ${scenesScanned} ${sceneNoun}.`,
    };
  }

  const entityNoun = totalMatches === 1 ? 'entity' : 'entities';
  const summaryText = truncated
    ? `Showing ${matches.length} of ${totalMatches} ${entityNoun} across ${scenesScanned} ${sceneNoun}.`
    : `Found ${totalMatches} ${entityNoun} across ${scenesScanned} ${sceneNoun}.`;

  return {
    tone: 'ok',
    matches,
    totalMatches,
    scenesScanned,
    truncated,
    summaryText,
  };
}

function makeNode(doc, tag, className, text) {
  const node = doc.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

/**
 * Mounts the Studio top-bar cross-scene quick-search button and popover (`Ctrl+K`).
 * Never throws on 404/offline fetches; always renders safely via textContent.
 */
export function createEntitySearchController({
  button = null,
  popover = null,
  form = null,
  labelInput = null,
  componentInput = null,
  resultsEl = null,
  statusEl = null,
  closeButton = null,
  findEntities = apiFindEntities,
  onSelectMatch = null,
  limit = ENTITY_SEARCH_LIMIT,
  debounceMs = 0,
  document: docOverride = null,
  window: winOverride = null,
} = {}) {
  let open = false;
  let loading = false;
  let requestSeq = 0;
  let debounceTimer = null;
  let lastSummary = {
    tone: 'idle',
    matches: [],
    totalMatches: 0,
    scenesScanned: 0,
    truncated: false,
    summaryText: 'Search entities by label or component across all scenes.',
  };
  let lastError = null;
  let lastQuery = { label: '', component: '' };

  const resolveDoc = () =>
    docOverride ??
    resultsEl?.ownerDocument ??
    popover?.ownerDocument ??
    button?.ownerDocument ??
    null;

  const resolveWindow = () => winOverride ?? (typeof window !== 'undefined' ? window : null);

  const setOpen = (next) => {
    open = Boolean(next);
    if (popover) {
      popover.hidden = !open;
    }
    if (button) {
      button.setAttribute?.('aria-expanded', String(open));
    }
    if (open) {
      labelInput?.focus?.();
    }
    return open;
  };

  const toggle = () => setOpen(!open);

  const renderResults = (state) => {
    if (!resultsEl) return;
    const doc = resolveDoc();
    if (!doc?.createElement) return;
    const items = [];
    if (state.matches.length === 0) {
      items.push(
        makeNode(
          doc,
          'li',
          'entity-search-empty',
          state.tone === 'offline'
            ? 'Connect to kiln serve to search across project scenes.'
            : state.tone === 'idle'
              ? 'Type a label or component kind (e.g. engine.script@1) and press Enter.'
              : 'No entities matched your query.',
        ),
      );
    } else {
      for (const match of state.matches) {
        const li = makeNode(doc, 'li', 'entity-search-row');
        const btn = makeNode(doc, 'button', 'entity-search-item');
        btn.type = 'button';
        const head = makeNode(doc, 'div', 'entity-search-item-head');
        const title = makeNode(doc, 'span', 'entity-search-title', match.label || match.id);
        const compCount = match.components.length;
        const badge = makeNode(
          doc,
          'span',
          'mono entity-search-badge',
          `${compCount} ${compCount === 1 ? 'comp' : 'comps'}`,
        );
        if (match.components.length > 0) {
          badge.setAttribute?.('title', match.components.join(', '));
        }
        head.append(title, badge);
        const meta = makeNode(
          doc,
          'div',
          'mono entity-search-meta',
          match.scene ? `${match.scene} · ${match.id}` : match.id,
        );
        btn.append(head, meta);
        btn.addEventListener?.('click', () => {
          setOpen(false);
          if (typeof onSelectMatch === 'function') {
            Promise.resolve(onSelectMatch(match)).catch(() => {});
          }
        });
        li.append(btn);
        items.push(li);
      }
    }
    if (typeof resultsEl.replaceChildren === 'function') {
      resultsEl.replaceChildren(...items);
    } else {
      resultsEl.textContent = '';
      for (const item of items) {
        resultsEl.append?.(item);
      }
    }
  };

  const render = (result, error = null) => {
    lastSummary = summarizeFindResult(result);
    lastError = error ? String(error.message || error) : null;
    if (statusEl) {
      statusEl.textContent = lastError
        ? `${lastSummary.summaryText} (${lastError})`
        : lastSummary.summaryText;
    }
    renderResults(lastSummary);
    return lastSummary;
  };

  const search = async ({ label, component } = {}) => {
    const seq = ++requestSeq;
    const effectiveLabel = String(label ?? labelInput?.value ?? '').trim();
    const effectiveComponent = String(component ?? componentInput?.value ?? '').trim();
    lastQuery = { label: effectiveLabel, component: effectiveComponent };
    loading = true;
    if (statusEl) {
      statusEl.textContent = 'Searching project scenes…';
    }
    try {
      const result = await findEntities({
        label: effectiveLabel || null,
        component: effectiveComponent || null,
        limit,
      });
      if (seq !== requestSeq) return lastSummary;
      return render(result, null);
    } catch (error) {
      if (seq !== requestSeq) return lastSummary;
      return render(null, error);
    } finally {
      if (seq === requestSeq) {
        loading = false;
      }
    }
  };

  const scheduleSearch = () => {
    if (debounceTimer) {
      clearTimeout(debounceTimer);
      debounceTimer = null;
    }
    if (debounceMs > 0) {
      debounceTimer = setTimeout(() => {
        debounceTimer = null;
        void search();
      }, debounceMs);
    } else {
      void search();
    }
  };

  const onGlobalKeydown = (event) => {
    const key = String(event?.key || '');
    if ((event?.ctrlKey || event?.metaKey) && key.toLowerCase() === 'k') {
      event.preventDefault?.();
      const nowOpen = toggle();
      if (nowOpen) {
        void search();
      }
      return;
    }
    if (key === 'Escape' && open) {
      event.preventDefault?.();
      setOpen(false);
    }
  };

  const onInputKeydown = (event) => {
    if (event?.key === 'Enter') {
      event.preventDefault?.();
      void search();
    } else if (event?.key === 'Escape' && open) {
      event.preventDefault?.();
      setOpen(false);
    }
  };

  button?.addEventListener?.('click', () => {
    const nowOpen = toggle();
    if (nowOpen) {
      void search();
    }
  });
  closeButton?.addEventListener?.('click', () => {
    setOpen(false);
  });
  form?.addEventListener?.('submit', (event) => {
    event?.preventDefault?.();
    void search();
  });
  labelInput?.addEventListener?.('input', scheduleSearch);
  componentInput?.addEventListener?.('input', scheduleSearch);
  labelInput?.addEventListener?.('keydown', onInputKeydown);
  componentInput?.addEventListener?.('keydown', onInputKeydown);

  const keyTarget = resolveWindow() ?? resolveDoc();
  keyTarget?.addEventListener?.('keydown', onGlobalKeydown);

  setOpen(false);
  if (statusEl) {
    statusEl.textContent = lastSummary.summaryText;
  }
  renderResults(lastSummary);

  const destroy = () => {
    if (debounceTimer) {
      clearTimeout(debounceTimer);
      debounceTimer = null;
    }
    keyTarget?.removeEventListener?.('keydown', onGlobalKeydown);
  };

  return {
    search,
    open: () => setOpen(true),
    close: () => setOpen(false),
    toggle,
    setOpen,
    render,
    destroy,
    observation: () => ({
      open,
      loading,
      tone: lastSummary.tone,
      totalMatches: lastSummary.totalMatches,
      scenesScanned: lastSummary.scenesScanned,
      truncated: lastSummary.truncated,
      matches: lastSummary.matches,
      summaryText: lastSummary.summaryText,
      query: { ...lastQuery },
      error: lastError,
    }),
  };
}
