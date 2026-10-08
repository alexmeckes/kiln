// Shared observation checks keep isolated 2D authoring bound to its original source.
import { loadAssetBytes } from './player-runtime.js';

export function matchesContentObservation(report, context) {
  return Boolean(
    report &&
    context &&
    report.path === context.path &&
    report.document_id === context.documentId &&
    report.document_revision === context.revision &&
    report.validation_catalog === context.catalog,
  );
}

export function contentControls(root, attribute) {
  return Object.fromEntries(
    [...root.querySelectorAll(`[data-${attribute}]`)].map((element) => [
      element.dataset[attribute],
      element,
    ]),
  );
}

export function populateOptions(root, control, entries, selected) {
  control.replaceChildren(
    ...entries.map(([value, label]) => {
      const option = root.ownerDocument.createElement('option');
      option.value = value;
      option.textContent = label;
      return option;
    }),
  );
  if (entries.some(([value]) => value === selected)) control.value = selected;
}

export async function loadAtlasImage(id) {
  const bytes = await loadAssetBytes(id, `/assets/${id}`);
  return createImageBitmap(new Blob([bytes]));
}

export function drawAtlasFrame(context, image, frame, x, y, width, height, columns, rows) {
  const sourceWidth = image.width / columns;
  const sourceHeight = image.height / rows;
  context.drawImage(
    image,
    (frame % columns) * sourceWidth,
    Math.floor(frame / columns) * sourceHeight,
    sourceWidth,
    sourceHeight,
    x,
    y,
    width,
    height,
  );
}

/** Convert pointer coordinates to a displayed cell; authoring algorithms stay in Rust. */
export function mapPointerCell(event, canvas, size) {
  const bounds = canvas.getBoundingClientRect();
  if (!bounds.width || !bounds.height) return null;
  const x = Math.floor(((event.clientX - bounds.left) / bounds.width) * size[0]);
  const y = Math.floor(((event.clientY - bounds.top) / bounds.height) * size[1]);
  return x >= 0 && y >= 0 && x < size[0] && y < size[1] ? [x, y] : null;
}
