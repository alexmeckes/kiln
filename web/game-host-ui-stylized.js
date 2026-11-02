// Device paint selection and copies consume Rust's complete resolved variants.
export function pickUiPaint(
  visual,
  { pressed = false, released = false, focused = false, hover = false } = {},
) {
  if (!visual) return null;
  return visual.disabled
    ? visual.disabled_paint
    : pressed
      ? visual.pressed
      : released && visual.released
        ? visual.released
        : focused
          ? visual.focused
          : hover
            ? visual.hover
            : visual.normal;
}
export function outlineOffsets(outline) {
  const width = outline?.width ?? 0,
    offsets = [];
  for (let y = -width; y <= width; y++)
    for (let x = -width; x <= width; x++)
      if ((x || y) && (outline.shape !== 'diamond' || Math.abs(x) + Math.abs(y) <= width))
        offsets.push([x, y]);
  return offsets;
}
export function textEffectCopies(paint) {
  const outline = outlineOffsets(paint?.text_outline),
    copies = [];
  const shadow = paint?.text_shadow;
  if (shadow && shadow.offset.some((v) => v !== 0))
    for (const [x, y] of [[0, 0], ...outline])
      copies.push({ offset: [x + shadow.offset[0], y + shadow.offset[1]], color: shadow.color });
  if (paint?.text_outline)
    for (const offset of outline) copies.push({ offset, color: paint.text_outline.color });
  return copies;
}
export function uiFaceRect(rect, paint, inherited = [0, 0]) {
  const [t, r, b, l] = paint?.face_inset ?? [0, 0, 0, 0],
    [x, y] = paint?.face_offset ?? [0, 0];
  return [
    rect[0] + inherited[0] + l + x,
    rect[1] + inherited[1] + t + y,
    rect[2] - l - r,
    rect[3] - t - b,
  ];
}
export function resolveFaceImage(image, size) {
  if (!image) return null;
  const [x, y, w, h] = image.source,
    [t, r, b, l] = image.insets ?? [0, 0, 0, 0];
  const horizontal = Math.min(size[0] / Math.max(1, l + r), 1),
    vertical = Math.min(size[1] / Math.max(1, t + b), 1);
  const sx = [x, x + l, x + w - r, x + w],
    sy = [y, y + t, y + h - b, y + h];
  const dx = [0, l * horizontal, size[0] - r * horizontal, size[0]],
    dy = [0, t * vertical, size[1] - b * vertical, size[1]];
  const quads = [];
  for (let row = 0; row < 3; row++)
    for (let col = 0; col < 3; col++) {
      const source = [sx[col], sy[row], sx[col + 1] - sx[col], sy[row + 1] - sy[row]],
        rect = [dx[col], dy[row], dx[col + 1] - dx[col], dy[row + 1] - dy[row]];
      if (source[2] > 0 && source[3] > 0 && rect[2] > 0 && rect[3] > 0)
        quads.push({ source, rect });
    }
  return { texture: image.texture, size: image.size, tint: image.tint ?? [1, 1, 1, 1], quads };
}
