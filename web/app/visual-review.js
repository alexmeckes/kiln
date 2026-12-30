// Studio displays the native painter's saved PNGs. Never follow file paths or
// URLs in an imported report, or use an imported frame list to grant approval.
import { $, download } from './state.js';

function digest(id) {
  if (typeof id !== 'string' || !/^[a-f0-9]{64}$/.test(id))
    throw new Error('Invalid visual evidence ID.');
  return id;
}

function measurement(check) {
  const parts = [check.rule.kind.replaceAll('_', ' ')];
  if (check.reason) parts.push(check.reason.replaceAll('_', ' '));
  if (check.rule.kind === 'readable') {
    if (check.text) parts.push(check.text);
    if (check.font_px != null) parts.push(check.font_px + ' px');
    if (check.contrast != null) parts.push('contrast ' + check.contrast + ' to 1');
  } else if (check.overlap_percent != null)
    parts.push(check.overlap_percent.toFixed(1) + '% overlap');
  else if (check.rule.kind === 'unobstructed')
    parts.push(check.occlusion_percent?.toFixed(1) + '% covered');
  else if (check.visible_pixels != null)
    parts.push(check.visible_pixels.toLocaleString() + ' visible pixels');
  return parts.join(' · ');
}

function collect(rows, report, comparison = report.baseline, repair = false) {
  for (const frame of report.frames ?? []) {
    const points = report.checkpoints.filter((p) => p.at === frame.at);
    const labels = points.map((p) => p.name);
    if (!labels.length) {
      for (const p of report.checkpoints) {
        if (p.window?.before === frame.at) labels.push('before ' + p.name);
        if (p.window?.after === frame.at) labels.push('after ' + p.name);
      }
    }
    const diff = comparison?.frames?.find((f) => f.at === frame.at);
    if (repair && (!diff || diff.current !== frame.png_sha256))
      throw new Error('The proposed and original frames do not match the comparison.');
    const label = repair ? 'Repair · ' + report.case : report.case;
    const title = [label, ...labels, 'Input ' + frame.at].join('  ·  ');
    const problem = report.checkpoints
      .filter((p) => p.reason)
      .map((p) => p.name + ' · ' + p.reason);
    if (comparison?.reason) problem.push(comparison.reason);
    if (report.gameplay_passed === false) problem.push('Scenario failed');
    const failed =
      problem.length || points.some((p) => !p.passed) || (!repair && diff?.diff?.matched === false);
    const aligned = comparison?.basis === 'candidate_input_boundaries';
    rows.push({ frame, report, title, problem, failed, points, diff, repair, aligned });
  }
}

export function mountVisualReview({ state, api, status, failed }) {
  const field = (id) => $('visual-' + id);
  const dialog = field('review');
  const seen = new Set();
  let rows = [],
    selected = 0,
    evidence,
    replay,
    version = 0;
  function update() {
    field('count').textContent = seen.size + ' of ' + rows.length + ' viewed';
    field('export').disabled = !evidence || seen.size !== rows.length || !field('approved').checked;
  }
  async function picture(label, id) {
    const link = document.createElement('a');
    link.href = '/api/visual/' + digest(id);
    link.target = '_blank';
    link.rel = 'noopener';
    link.title = 'Open full resolution';
    const image = new Image();
    image.alt = label;
    const caption = document.createElement('strong');
    caption.textContent = label;
    link.append(caption, image);
    field('images').append(link);
    // A new <img> alone can reuse an already decoded in-memory image after
    // the backing evidence was removed. Read through the service every time.
    const response = await fetch(link.href, { cache: 'no-store' });
    if (!response.ok || response.headers.get('content-type') !== 'image/png')
      throw new Error('Missing image');
    const url = URL.createObjectURL(await response.blob());
    try {
      image.src = url;
      await image.decode();
    } finally {
      URL.revokeObjectURL(url);
    }
  }
  async function show(index, heatmap = false) {
    const current = ++version;
    const { report, frame, points, diff, repair, problem, aligned } = rows[index];
    selected = field('at').selectedIndex = index;
    field('previous').disabled = !index;
    field('next').disabled = index === rows.length - 1;
    field('diff').hidden = !diff?.heatmap;
    field('diff').setAttribute('aria-pressed', String(heatmap));
    field('diff').textContent = heatmap ? 'Show frames' : 'Heatmap';
    field('images').replaceChildren();
    field('rules').replaceChildren();
    field('issue').textContent = problem.join(' · ').replaceAll('_', ' ');
    const details = [
      'Tick ' + frame.tick,
      report.viewport.join(' × '),
      report.renderer.backend,
      report.renderer.adapter,
    ];
    if (diff)
      details.push(
        diff.diff.changed_pixels.toLocaleString() +
          ' changed pixels (' +
          diff.diff.changed_percent.toFixed(2) +
          '%)',
      );
    if (aligned) details.push('Aligned to candidate inputs');
    if (report.context) details.push(report.context.replaceAll('_', ' '));
    field('details').textContent = details.join('  ·  ');
    for (const point of points) {
      for (const check of point.checks ?? []) {
        const li = document.createElement('li');
        li.className = check.passed ? 'passed' : 'failed';
        li.textContent = (check.passed ? '✓ ' : '× ') + measurement(check);
        li.title = JSON.stringify(check.rule);
        field('rules').append(li);
      }
    }
    try {
      const images = [];
      if (diff) images.push(picture(repair ? 'Original' : 'Baseline', diff.baseline));
      images.push(
        heatmap
          ? picture('Changed pixels', diff.heatmap.png_sha256)
          : picture(repair ? 'Candidate' : 'Captured frame', frame.png_sha256),
      );
      await Promise.all(images);
      if (version !== current || !dialog.open) return;
      if (!heatmap) seen.add(index);
    } catch {
      if (version !== current) return;
      seen.delete(index);
      field('issue').textContent =
        'Missing or damaged image. Restore the evidence in this project and reopen the report.';
    }
    update();
  }
  function advance(step) {
    if (rows[selected + step]) show(selected + step);
  }
  async function open(data) {
    const root = data.result ?? data;
    const results = root.cases?.map((row) => row.result) ?? [root];
    const preview = [root, ...results.map((r) => r?.repair)].find(
      (p) => p?.status === 'review_required',
    );
    const items = [];
    let id;
    if (preview) {
      id = digest(preview.visual_review.evidence_id);
      const visual = await api('/api/visual-review/' + id);
      if (!visual.passed || !visual.comparison.comparable)
        throw new Error('Only a verified proposal is eligible for review.');
      collect(items, visual.candidate, visual.comparison, true);
      for (const c of visual.cases) collect(items, c, c.comparison, true);
    } else {
      for (const r of results) {
        const report = r?.counterexample?.visual ?? r?.original_visual ?? r?.visual ?? r;
        if (report?.schema === 'kiln.visual.check@1') collect(items, report);
        const rejected = (r?.repair ?? r)?.visual_failure;
        if (rejected?.candidate) {
          if (!rejected.comparison?.comparable) collect(items, rejected.original);
          collect(
            items,
            rejected.candidate,
            rejected.comparison,
            !!rejected.comparison?.comparable,
          );
        }
        for (const c of rejected?.cases ?? [])
          collect(items, c, c.comparison, !!c.comparison?.comparable);
      }
    }
    if (!items.length) {
      const missing = results.flatMap((r) => r?.checkpoints ?? []).find((p) => p.reason);
      throw new Error(
        missing
          ? missing.name + ' · ' + missing.reason.replaceAll('_', ' ')
          : 'No captured frames. Add a reachable checkpoint to checks/visual.json or open a report with visual evidence.',
      );
    }
    evidence = id;
    rows = items;
    seen.clear();
    field('signoff').reset();
    field('signoff').hidden = !id;
    field('heading').textContent = id ? 'Review proposed repair' : 'Visual review';
    field('at').replaceChildren(...items.map((r) => new Option((r.failed ? '× ' : '') + r.title)));
    update();
    if (!dialog.open) dialog.showModal();
    const firstFailure = items.findIndex((r) => r.failed);
    const focus = firstFailure >= 0 ? firstFailure : items.findIndex((r) => r.points.length);
    await show(Math.max(focus, 0));
    field('at').focus();
  }
  field('close').onclick = () => dialog.close();
  dialog.onclose = () => {
    // A queued close event can arrive after the next review has opened.
    if (dialog.open) return;
    version++;
    field('images').replaceChildren();
    rows = [];
    evidence = undefined;
  };
  field('at').onchange = () => show(field('at').selectedIndex);
  field('previous').onclick = () => advance(-1);
  field('next').onclick = () => advance(1);
  field('diff').onclick = () =>
    show(selected, field('diff').getAttribute('aria-pressed') !== 'true');
  dialog.addEventListener('keydown', (event) => {
    if (event.target.tagName === 'INPUT' || !['ArrowLeft', 'ArrowRight'].includes(event.key))
      return;
    event.preventDefault();
    event.stopPropagation();
    advance(event.key === 'ArrowLeft' ? -1 : 1);
  });
  field('approved').onchange = update;
  field('signoff').onsubmit = (event) => {
    event.preventDefault();
    if (!evidence || seen.size !== rows.length || !field('approved').checked) return;
    const reviewer = field('reviewer').value.trim(),
      notes = field('notes').value.trim();
    const encoder = new TextEncoder();
    if (
      !reviewer ||
      !notes ||
      encoder.encode(reviewer).length > 128 ||
      encoder.encode(notes).length > 1024
    ) {
      field('issue').textContent =
        'Enter a reviewer (up to 128 bytes) and inspection notes (up to 1024 bytes).';
      return;
    }
    download(
      'visual-review.json',
      JSON.stringify({ evidence_id: evidence, reviewer, notes, approved: true }) + '\n',
      'application/json',
    );
  };
  field('check').onclick = async () => {
    try {
      if (!state.connected || state.pending || state.dirty)
        throw new Error('Connect to the project and save pending edits first.');
      field('check').disabled = true;
      status('Rendering project checkpoints…');
      const report = await api('/api/loop', { operation: 'check', declared: false, probes: 0 });
      status('Project visuals · ' + report.visual.status, !report.passed);
      await open(report);
    } catch (error) {
      failed(error);
    } finally {
      field('check').disabled = false;
    }
  };
  field('load').onclick = () => field('file').click();
  field('file').onchange = async () => {
    const file = field('file').files[0];
    field('file').value = '';
    if (!file) return;
    try {
      if (file.size > 8 * 1024 * 1024) throw new Error('Visual reports must fit within 8 MiB.');
      await open(JSON.parse(await file.text()));
    } catch (error) {
      failed(error);
    }
  };
  field('replay').onclick = () => open(replay).catch(failed);
  return {
    setReplay(data) {
      replay = data?.result ?? data;
      field('replay').hidden = !replay?.counterexample?.visual?.frames?.length;
    },
  };
}
