// Clip clocks and sampled frames come from Project.sprites, never browser timers.
import { loadAssetBytes } from './player-runtime.js';
import {
  contentControls,
  loadAtlasImage,
  matchesContentObservation,
  populateOptions,
} from './content2d-preview.js';

const FORBIDDEN_WGSL_TOKENS = [
  /\bloop\b/,
  /\bwhile\b/,
  /\bfor\b/,
  /\bdiscard\b/,
  /\bvertex_effect\b/,
  /\bvar\s*<\s*(?:private|storage|workgroup)\b/,
];

const PARAMETER_ARITY = {
  float: 1,
  vec2: 2,
  vec3: 3,
  vec4: 4,
};

/** Built-in ProgramDomain::Sprite WGSL shader presets powered by the engine stdlib prelude. */
export const SPRITE_SHADER_PRESETS = Object.freeze([
  {
    id: 'hit_flash',
    label: 'Hit Flash',
    description: 'Solid damage flash with additive emission boost.',
    stdlib: [],
    parameters: {
      flash: { type: 'float', default: 0.75, min: 0, max: 1, step: 0.05, label: 'Flash' },
      emission_boost: {
        type: 'float',
        default: 0.75,
        min: 0,
        max: 3,
        step: 0.05,
        label: 'Emission',
      },
      flash_color: { type: 'vec3', default: [1.0, 1.0, 1.0], label: 'Flash RGB' },
    },
    source: [
      'fn sprite_effect(input: SpriteInput) -> SpriteOutput {',
      '  var out = sprite_default(input);',
      '  let f = clamp(param_flash(), 0.0, 1.0);',
      '  out.base_color = vec4<f32>(mix(out.base_color.rgb, param_flash_color(), f), out.base_color.a);',
      '  out.emission = param_flash_color() * f * max(param_emission_boost(), 0.0);',
      '  return out;',
      '}',
    ].join('\n'),
  },
  {
    id: 'noise_dissolve',
    label: 'Noise Dissolve (engine_fbm2d)',
    description: 'FBM noise dissolve with glowing ember rim using engine_fbm2d.',
    stdlib: ['engine_fbm2d'],
    parameters: {
      threshold: { type: 'float', default: 0.4, min: 0, max: 1, step: 0.02, label: 'Threshold' },
      noise_scale: { type: 'float', default: 8.0, min: 1, max: 24, step: 0.5, label: 'Scale' },
      edge_width: { type: 'float', default: 0.06, min: 0.01, max: 0.25, step: 0.01, label: 'Rim' },
      edge_color: { type: 'vec3', default: [1.0, 0.45, 0.05], label: 'Rim RGB' },
    },
    source: [
      'fn sprite_effect(input: SpriteInput) -> SpriteOutput {',
      '  var out = sprite_default(input);',
      '  let n = engine_fbm2d(input.uv * param_noise_scale() + input.world_position * 0.25);',
      '  let t = clamp(param_threshold(), 0.0, 1.0);',
      '  let w = max(param_edge_width(), 0.005);',
      '  let mask = smoothstep(t - w * 0.5, t + w * 0.5, n);',
      '  let rim = smoothstep(t - w * 1.5, t, n) * (1.0 - mask);',
      '  out.base_color.a = out.base_color.a * mask;',
      '  out.emission = param_edge_color() * rim * 2.0;',
      '  return out;',
      '}',
    ].join('\n'),
  },
  {
    id: 'holo_foil',
    label: 'Holo Foil (engine_palette_cos)',
    description: 'Iridescent foil shimmer using engine_palette_cos and HSV rotation.',
    stdlib: [
      'engine_palette_cos',
      'engine_rgb_to_hsv',
      'engine_hsv_to_rgb',
      'engine_value_noise2d',
    ],
    parameters: {
      shimmer: { type: 'float', default: 0.65, min: 0, max: 1, step: 0.05, label: 'Shimmer' },
      speed: { type: 'float', default: 0.5, min: 0, max: 4, step: 0.1, label: 'Speed' },
      frequency: { type: 'float', default: 2.0, min: 0.5, max: 8, step: 0.25, label: 'Freq' },
    },
    source: [
      'fn sprite_effect(input: SpriteInput) -> SpriteOutput {',
      '  var out = sprite_default(input);',
      '  let grain = engine_value_noise2d(input.uv * 12.0 + input.world_position * 0.5);',
      '  let phase = fract((input.uv.x + input.uv.y * 0.75) * param_frequency() + input.time_seconds * param_speed() + grain * 0.15);',
      '  let rainbow = engine_palette_cos(',
      '    phase,',
      '    vec3<f32>(0.5, 0.5, 0.5),',
      '    vec3<f32>(0.5, 0.5, 0.5),',
      '    vec3<f32>(1.0, 1.0, 1.0),',
      '    vec3<f32>(0.0, 0.33, 0.67),',
      '  );',
      '  let hsv = engine_rgb_to_hsv(out.base_color.rgb);',
      '  let shifted = engine_hsv_to_rgb(vec3<f32>(fract(hsv.x + phase * 0.2), hsv.y, hsv.z));',
      '  let s = clamp(param_shimmer(), 0.0, 1.0) * (0.65 + 0.35 * grain);',
      '  out.base_color = vec4<f32>(mix(out.base_color.rgb, shifted, s), out.base_color.a);',
      '  out.emission = rainbow * s * 0.55;',
      '  return out;',
      '}',
    ].join('\n'),
  },
  {
    id: 'pixel_wave',
    label: 'Pixel Wave',
    description:
      'Scanline wave pulse with Bayer 4x4 dither shimmer using engine_remap & engine_dither_bayer4.',
    stdlib: ['engine_remap', 'engine_dither_bayer4'],
    parameters: {
      amplitude: { type: 'float', default: 0.35, min: 0, max: 1, step: 0.05, label: 'Amplitude' },
      frequency: { type: 'float', default: 12.0, min: 1, max: 32, step: 1, label: 'Freq' },
      speed: { type: 'float', default: 3.0, min: 0, max: 12, step: 0.25, label: 'Speed' },
    },
    source: [
      'fn sprite_effect(input: SpriteInput) -> SpriteOutput {',
      '  var out = sprite_default(input);',
      '  let raw = sin(input.uv.y * param_frequency() + input.time_seconds * param_speed());',
      '  let wave = engine_remap(raw, -1.0, 1.0, 0.0, 1.0);',
      '  let dither = engine_dither_bayer4(input.uv * 32.0);',
      '  let band = step(dither, wave) * clamp(param_amplitude(), 0.0, 1.0);',
      '  let highlight = vec3<f32>(0.35, 0.85, 1.0);',
      '  out.base_color = vec4<f32>(mix(out.base_color.rgb, out.base_color.rgb + highlight * 0.3, band), out.base_color.a);',
      '  out.emission = highlight * band * 0.45;',
      '  return out;',
      '}',
    ].join('\n'),
  },
]);

function roundParam(value) {
  return Math.round(Number(value) * 10000) / 10000;
}

/** Build a schema-valid ProgramDomain::Sprite engine-material-program JSON document. */
export function buildSpriteShaderProgram(presetId, overrides = {}) {
  const preset =
    SPRITE_SHADER_PRESETS.find((entry) => entry.id === presetId) || SPRITE_SHADER_PRESETS[0];
  const parameters = {};
  const surfaceParams = {};
  for (const [name, spec] of Object.entries(preset.parameters)) {
    const raw = Object.hasOwn(overrides, name) ? overrides[name] : spec.default;
    let value;
    if (spec.type === 'float') {
      const numeric = Number(raw);
      const fallback = spec.default;
      const safe = Number.isFinite(numeric) ? numeric : fallback;
      const min = spec.min ?? -10000;
      const max = spec.max ?? 10000;
      value = roundParam(Math.max(min, Math.min(max, safe)));
    } else if (Array.isArray(raw)) {
      value = raw.map((component, index) => {
        const numeric = Number(component);
        return roundParam(Number.isFinite(numeric) ? numeric : spec.default[index]);
      });
    } else {
      value = structuredClone(spec.default);
    }
    parameters[name] = { type: spec.type, default: value };
    surfaceParams[name] = value;
  }
  const document = {
    format: 'engine-material-program',
    version: 1,
    domain: 'sprite',
    label: `Sprite ${preset.label.replace(/\s*\([^)]*\)$/, '')}`,
    parameters,
    source: preset.source,
  };
  return {
    preset,
    document,
    parameters: surfaceParams,
    json: JSON.stringify(document, null, 2),
  };
}

/** Pure JS validation matching engine_assets::MaterialProgram Sprite domain contracts. */
export function validateSpriteShaderProgram(doc) {
  const errors = [];
  if (!doc || typeof doc !== 'object' || Array.isArray(doc)) {
    return { valid: false, errors: ['Program must be a JSON object'] };
  }
  if (doc.format !== 'engine-material-program') {
    errors.push('format must be "engine-material-program"');
  }
  if (doc.version !== 1) {
    errors.push('version must be 1');
  }
  if (doc.domain !== 'sprite') {
    errors.push('domain must be "sprite"');
  }
  if ('vertex' in doc) {
    errors.push('sprite domain forbids vertex deformation section');
  }
  if (typeof doc.source !== 'string' || !doc.source.trim()) {
    errors.push('source must be a non-empty WGSL string');
  } else {
    if (
      !/fn\s+sprite_effect\s*\(\s*\w+\s*:\s*SpriteInput\s*\)\s*->\s*SpriteOutput/.test(doc.source)
    ) {
      errors.push('source must define fn sprite_effect(input: SpriteInput) -> SpriteOutput');
    }
    for (const pattern of FORBIDDEN_WGSL_TOKENS) {
      if (pattern.test(doc.source)) {
        errors.push(`source contains restricted WGSL construct matching ${pattern}`);
      }
    }
  }
  if (doc.parameters !== undefined) {
    if (!doc.parameters || typeof doc.parameters !== 'object' || Array.isArray(doc.parameters)) {
      errors.push('parameters must be an object');
    } else {
      for (const [name, spec] of Object.entries(doc.parameters)) {
        const arity = PARAMETER_ARITY[spec?.type];
        if (!arity) {
          errors.push(`parameter "${name}" has unsupported type "${spec?.type}"`);
          continue;
        }
        if (arity === 1) {
          if (
            typeof spec.default !== 'number' ||
            !Number.isFinite(spec.default) ||
            Math.abs(spec.default) > 10000
          ) {
            errors.push(`parameter "${name}" default must be a finite number within ±10000`);
          }
        } else if (
          !Array.isArray(spec.default) ||
          spec.default.length !== arity ||
          spec.default.some(
            (v) => typeof v !== 'number' || !Number.isFinite(v) || Math.abs(v) > 10000,
          )
        ) {
          errors.push(`parameter "${name}" default must be a ${arity}-element finite array`);
        }
      }
    }
  }
  return { valid: errors.length === 0, errors };
}

export const TIMELINE_DEFAULT_FPS = 60;

/**
 * Extract normalized timeline segments and visual markers for either a sprite clip
 * (`engine.sprite_animation@1` `clips[name]`) or a keyframe clip (`engine.animation@1`).
 */
export function extractClipTimeline(candidate, clipName = '') {
  if (!candidate || typeof candidate !== 'object') {
    return { clip: '', durationTicks: 0, looped: false, segments: [], markers: [] };
  }

  // Case 1: Sprite animation component (`{ clips: { [name]: { frames, looped, markers? } } }`).
  if (candidate.clips && typeof candidate.clips === 'object') {
    const names = Object.keys(candidate.clips);
    const chosen =
      clipName && Object.hasOwn(candidate.clips, clipName)
        ? clipName
        : candidate.initial_clip && Object.hasOwn(candidate.clips, candidate.initial_clip)
          ? candidate.initial_clip
          : names[0] || '';
    const clip = chosen ? candidate.clips[chosen] : null;
    if (!clip || typeof clip !== 'object') {
      return { clip: chosen, durationTicks: 0, looped: false, segments: [], markers: [] };
    }
    const rawFrames = Array.isArray(clip.frames) ? clip.frames : [];
    const segments = [];
    let cursor = 0;
    for (let index = 0; index < rawFrames.length; index++) {
      const entry = rawFrames[index];
      const dur = Math.max(1, Math.floor(Number(entry?.duration_ticks) || 1));
      segments.push({
        index,
        frame: String(entry?.frame ?? `frame_${index}`),
        startTick: cursor,
        endTick: cursor + dur,
        durationTicks: dur,
      });
      cursor += dur;
    }
    const durationTicks = cursor;
    const markers = [];
    for (const seg of segments) {
      markers.push({
        tick: seg.startTick,
        label: seg.frame,
        kind: 'frame',
        position: durationTicks > 0 ? seg.startTick / durationTicks : 0,
      });
    }
    if (Array.isArray(clip.markers)) {
      for (const marker of clip.markers) {
        const tick = Math.max(0, Math.min(durationTicks, Math.floor(Number(marker?.tick) || 0)));
        markers.push({
          tick,
          label: String(marker?.name || marker?.label || `m@${tick}`),
          kind: 'marker',
          position: durationTicks > 0 ? tick / durationTicks : 0,
        });
      }
    }
    markers.sort((a, b) => a.tick - b.tick || (a.kind === 'marker' ? 1 : -1));
    return {
      clip: chosen,
      durationTicks,
      looped: Boolean(clip.looped),
      segments,
      markers,
    };
  }

  // Case 2: Keyframe AnimationClip (`{ duration_ticks, looped, tracks, markers }`).
  const durationTicks = Math.max(0, Math.floor(Number(candidate.duration_ticks) || 0));
  const keyTicks = new Set();
  const markers = [];
  if (Array.isArray(candidate.tracks)) {
    for (const track of candidate.tracks) {
      for (const key of Array.isArray(track?.keys) ? track.keys : []) {
        const tick = Math.max(0, Math.min(durationTicks, Math.floor(Number(key?.tick) || 0)));
        keyTicks.add(tick);
      }
    }
  }
  const sortedTicks = [...keyTicks].sort((a, b) => a - b);
  const segments = sortedTicks.map((startTick, index) => {
    const endTick =
      index + 1 < sortedTicks.length
        ? sortedTicks[index + 1]
        : Math.max(startTick + 1, durationTicks);
    return {
      index,
      frame: `key_${index}`,
      startTick,
      endTick,
      durationTicks: Math.max(1, endTick - startTick),
    };
  });
  for (const tick of sortedTicks) {
    markers.push({
      tick,
      label: `key@${tick}`,
      kind: 'keyframe',
      position: durationTicks > 0 ? tick / durationTicks : 0,
    });
  }
  if (Array.isArray(candidate.markers)) {
    for (const marker of candidate.markers) {
      const tick = Math.max(0, Math.min(durationTicks, Math.floor(Number(marker?.tick) || 0)));
      markers.push({
        tick,
        label: String(marker?.name || marker?.label || `m@${tick}`),
        kind: 'marker',
        position: durationTicks > 0 ? tick / durationTicks : 0,
      });
    }
  }
  markers.sort((a, b) => a.tick - b.tick || (a.kind === 'marker' ? 1 : -1));
  return {
    clip: clipName || 'clip',
    durationTicks,
    looped: Boolean(candidate.looped),
    segments,
    markers,
  };
}

/** Sample a normalized clip timeline at an integer tick (matching Rust's loop/clamp clock). */
export function sampleTimelineAtTick(timeline, tick, fps = TIMELINE_DEFAULT_FPS) {
  const durationTicks = Math.max(0, Math.floor(Number(timeline?.durationTicks) || 0));
  const rawTick = Math.max(0, Math.floor(Number(tick) || 0));
  const resolvedTick =
    durationTicks === 0
      ? 0
      : timeline.looped
        ? ((rawTick % durationTicks) + durationTicks) % durationTicks
        : Math.min(rawTick, durationTicks);
  const segments = Array.isArray(timeline?.segments) ? timeline.segments : [];
  let segment = null;
  for (const entry of segments) {
    if (resolvedTick >= entry.startTick && resolvedTick < entry.endTick) {
      segment = entry;
      break;
    }
  }
  if (!segment && segments.length > 0) {
    segment = segments[segments.length - 1];
  }
  const activeMarkers = (Array.isArray(timeline?.markers) ? timeline.markers : []).filter(
    (entry) => entry.kind === 'marker' && entry.tick === resolvedTick,
  );
  const safeFps = Number(fps) > 0 ? Number(fps) : TIMELINE_DEFAULT_FPS;
  return {
    tick: resolvedTick,
    rawTick,
    durationTicks,
    progress: durationTicks > 0 ? Math.min(1, resolvedTick / durationTicks) : 0,
    seconds: resolvedTick / safeFps,
    frameIndex: segment ? segment.index : -1,
    frameCount: segments.length,
    frameName: segment ? segment.frame : '',
    segment,
    activeMarkers,
  };
}

/** Step one authored frame/keyframe backward (`direction < 0`) or forward (`direction > 0`). */
export function stepTimelineFrame(timeline, currentTick, direction) {
  const durationTicks = Math.max(0, Math.floor(Number(timeline?.durationTicks) || 0));
  const segments = Array.isArray(timeline?.segments) ? timeline.segments : [];
  if (durationTicks === 0 || segments.length === 0) return 0;
  const sample = sampleTimelineAtTick(timeline, currentTick);
  const delta = direction < 0 ? -1 : 1;
  if (segments.length === 1) {
    const next = sample.tick + delta;
    if (timeline.looped) return ((next % durationTicks) + durationTicks) % durationTicks;
    return Math.max(0, Math.min(durationTicks, next));
  }
  const nextIndex = sample.frameIndex + delta;
  if (timeline.looped) {
    const wrapped = ((nextIndex % segments.length) + segments.length) % segments.length;
    return segments[wrapped].startTick;
  }
  const clamped = Math.max(0, Math.min(segments.length - 1, nextIndex));
  return segments[clamped].startTick;
}

/** Format a compact single-line Studio readout for a sampled timeline position. */
export function formatTimelineReadout(sample, fps = TIMELINE_DEFAULT_FPS) {
  if (!sample || sample.durationTicks <= 0) {
    return 't=0 / 0 (0.00s) · no clip';
  }
  const safeFps = Number(fps) > 0 ? Number(fps) : TIMELINE_DEFAULT_FPS;
  const seconds = (sample.tick / safeFps).toFixed(2);
  const framePart =
    sample.frameCount > 0
      ? `frame ${sample.frameIndex + 1}/${sample.frameCount} [${sample.frameName}]`
      : 'no frames';
  const markerPart =
    sample.activeMarkers?.length > 0
      ? ` · ★ ${sample.activeMarkers.map((m) => m.label).join(', ')}`
      : '';
  return `t=${sample.tick} / ${sample.durationTicks} (${seconds}s) · ${framePart}${markerPart}`;
}

export class SpritesPanel {
  constructor({
    root,
    api,
    context,
    createRenderer,
    createSimulation,
    publish,
    applyShader = null,
    onError,
    loadImage = loadAtlasImage,
  }) {
    Object.assign(this, {
      root,
      api,
      context,
      createRenderer,
      createSimulation,
      publish,
      applyShader,
      onError,
      loadImage,
    });
    this.controls = contentControls(root, 'sprite');
    this.epoch = 0;
    this.report = null;
    this.sourceObservation = null;
    this.authored = new Map();
    this.renderer = null;
    this.rendererPromise = null;
    this.importedTexture = null;
    this.atlas = null;
    this.atlasId = null;
    this.publishing = false;
    this.shaderPresetId = SPRITE_SHADER_PRESETS[0].id;
    this.shaderParams = {};
    this.timeline = extractClipTimeline(null);
    this.timelinePlaying = false;
    this.timelineTimer = null;
    this.controls.refresh.addEventListener('click', () => this.run(() => this.refresh()));
    this.controls.entity.addEventListener('change', () => this.select());
    this.controls.candidate.addEventListener('input', () => {
      this.invalidate();
      this.populateClips();
    });
    for (const name of ['clip', 'ticks'])
      this.controls[name].addEventListener('input', () => {
        this.invalidate();
        this.syncTimeline();
        this.controls.status.textContent = 'Preview again to see the changed clip or tick.';
      });
    this.controls.frame.addEventListener('change', () => this.drawAtlas());
    this.controls.preview.addEventListener('click', () => this.run(() => this.preview()));
    this.controls.step.addEventListener('click', () => {
      this.controls.ticks.value = Math.min(600, Number(this.controls.ticks.value) + 1);
      this.syncTimeline();
      this.run(() => this.preview());
    });
    this.controls.restart.addEventListener('click', () => {
      this.stopTimelinePlayback();
      this.controls.ticks.value = 0;
      this.syncTimeline();
      this.run(() => this.preview());
    });
    this.controls.apply.addEventListener('click', () => this.run(() => this.apply()));
    this.initTimelineControls();
    this.initShaderPresets();
  }

  initTimelineControls() {
    this.controls.timelineScrubber?.addEventListener('input', () => {
      this.stopTimelinePlayback();
      this.seekTimelineTick(Number(this.controls.timelineScrubber.value));
    });
    this.controls.timelinePrev?.addEventListener('click', () => {
      this.stopTimelinePlayback();
      const target = stepTimelineFrame(this.timeline, Number(this.controls.ticks.value), -1);
      this.seekTimelineTick(target);
    });
    this.controls.timelineNext?.addEventListener('click', () => {
      this.stopTimelinePlayback();
      const target = stepTimelineFrame(this.timeline, Number(this.controls.ticks.value), 1);
      this.seekTimelineTick(target);
    });
    this.controls.timelinePlay?.addEventListener('click', () => {
      if (this.timelinePlaying) this.stopTimelinePlayback();
      else this.startTimelinePlayback();
    });
    this.syncTimeline();
  }

  stopTimelinePlayback() {
    this.timelinePlaying = false;
    if (this.timelineTimer !== null) {
      clearInterval(this.timelineTimer);
      this.timelineTimer = null;
    }
    if (this.controls.timelinePlay) {
      this.controls.timelinePlay.textContent = '▶ Play';
      this.controls.timelinePlay.setAttribute('aria-pressed', 'false');
    }
  }

  startTimelinePlayback() {
    if (this.timeline.durationTicks <= 0) return;
    this.stopTimelinePlayback();
    this.timelinePlaying = true;
    if (this.controls.timelinePlay) {
      this.controls.timelinePlay.textContent = 'Ⅱ Pause';
      this.controls.timelinePlay.setAttribute('aria-pressed', 'true');
    }
    this.timelineTimer = setInterval(
      () => {
        const current = Math.floor(Number(this.controls.ticks.value) || 0);
        const next = current + 1;
        if (!this.timeline.looped && next >= this.timeline.durationTicks) {
          this.seekTimelineTick(this.timeline.durationTicks, { preview: false });
          this.stopTimelinePlayback();
          return;
        }
        const wrapped = this.timeline.durationTicks > 0 ? next % this.timeline.durationTicks : 0;
        this.seekTimelineTick(wrapped, { preview: false });
      },
      Math.round(1000 / TIMELINE_DEFAULT_FPS),
    );
  }

  seekTimelineTick(tick, { preview = true } = {}) {
    const maxTick = Math.max(0, this.timeline.durationTicks);
    const clamped = Math.max(0, Math.min(maxTick || 600, Math.floor(Number(tick) || 0)));
    this.controls.ticks.value = clamped;
    this.invalidate();
    const sample = this.syncTimeline();
    if (preview && this.sourceObservation && this.controls.entity.value) {
      this.run(() => this.preview());
    }
    return sample;
  }

  syncTimeline() {
    let candidate = null;
    try {
      candidate = this.controls.candidate.value ? JSON.parse(this.controls.candidate.value) : null;
    } catch {
      candidate = null;
    }
    this.timeline = extractClipTimeline(candidate, this.controls.clip.value);
    const sample = sampleTimelineAtTick(this.timeline, Number(this.controls.ticks.value) || 0);
    const hasClip = this.timeline.durationTicks > 0;
    if (this.controls.timelineScrubber) {
      this.controls.timelineScrubber.min = '0';
      this.controls.timelineScrubber.max = String(Math.max(1, this.timeline.durationTicks));
      this.controls.timelineScrubber.value = String(sample.tick);
      this.controls.timelineScrubber.disabled = !hasClip;
    }
    for (const name of ['timelinePlay', 'timelinePrev', 'timelineNext']) {
      if (this.controls[name]) this.controls[name].disabled = !hasClip;
    }
    if (this.controls.timelineReadout) {
      this.controls.timelineReadout.textContent = formatTimelineReadout(sample);
    }
    if (sample.frameName && this.controls.frame && this.controls.frame.value !== sample.frameName) {
      this.controls.frame.value = sample.frameName;
      this.drawAtlas();
    }
    this.renderTimelineMarkers(sample.tick);
    return sample;
  }

  renderTimelineMarkers(currentTick) {
    const track = this.controls.timelineMarkers;
    if (!track || !this.root.ownerDocument?.createElement) return;
    const doc = this.root.ownerDocument;
    if (this.timeline.durationTicks <= 0) {
      track.replaceChildren();
      return;
    }
    const nodes = this.timeline.markers.map((marker) => {
      const button = doc.createElement('button');
      button.type = 'button';
      button.className = `timeline-marker timeline-marker-${marker.kind}${
        marker.tick === currentTick ? ' active' : ''
      }`;
      button.style.left = `${(marker.position * 100).toFixed(2)}%`;
      button.title = `${marker.label} @ tick ${marker.tick}`;
      button.setAttribute('aria-label', `Jump to ${marker.label} at tick ${marker.tick}`);
      button.addEventListener('click', () => {
        this.stopTimelinePlayback();
        this.seekTimelineTick(marker.tick);
      });
      return button;
    });
    track.replaceChildren(...nodes);
  }

  initShaderPresets() {
    if (!this.controls.shaderPreset) return;
    populateOptions(
      this.root,
      this.controls.shaderPreset,
      SPRITE_SHADER_PRESETS.map((preset) => [preset.id, preset.label]),
      this.shaderPresetId,
    );
    this.controls.shaderPreset.addEventListener('change', () => {
      this.selectShaderPreset(this.controls.shaderPreset.value);
    });
    this.controls.shaderCopy?.addEventListener('click', () =>
      this.run(() => this.copyShaderPreset()),
    );
    this.controls.shaderApply?.addEventListener('click', () =>
      this.run(() => this.applyShaderPreset()),
    );
    this.selectShaderPreset(this.shaderPresetId);
  }

  selectShaderPreset(presetId) {
    const built = buildSpriteShaderProgram(presetId);
    this.shaderPresetId = built.preset.id;
    this.shaderParams = structuredClone(built.parameters);
    this.renderShaderControls(built.preset);
    this.renderShaderPreview();
  }

  renderShaderControls(preset) {
    const container = this.controls.shaderParams;
    if (!container || !this.root.ownerDocument?.createElement) return;
    const doc = this.root.ownerDocument;
    const nodes = [];
    for (const [name, spec] of Object.entries(preset.parameters)) {
      if (spec.type !== 'float') continue;
      const label = doc.createElement('label');
      const readout = doc.createElement('span');
      const current = this.shaderParams[name] ?? spec.default;
      readout.textContent = `${spec.label || name}: ${Number(current).toFixed(2)}`;
      const input = doc.createElement('input');
      input.type = 'range';
      input.min = String(spec.min ?? 0);
      input.max = String(spec.max ?? 1);
      input.step = String(spec.step ?? 0.05);
      input.value = String(current);
      input.setAttribute('aria-label', `${preset.label} ${spec.label || name}`);
      input.addEventListener('input', () => {
        const value = Number(input.value);
        this.shaderParams[name] = value;
        readout.textContent = `${spec.label || name}: ${value.toFixed(2)}`;
        this.renderShaderPreview();
      });
      label.append(readout, input);
      nodes.push(label);
    }
    container.replaceChildren(...nodes);
  }

  currentShaderBuild() {
    return buildSpriteShaderProgram(this.shaderPresetId, this.shaderParams);
  }

  renderShaderPreview() {
    const built = this.currentShaderBuild();
    if (this.controls.shaderSource) {
      this.controls.shaderSource.textContent = built.document.source;
    }
    if (this.controls.shaderMeta) {
      const stdlibText = built.preset.stdlib.length
        ? `Stdlib: ${built.preset.stdlib.join(', ')}`
        : 'Stdlib: sprite_default';
      this.controls.shaderMeta.textContent = `domain: "sprite" · ${built.preset.description} · ${stdlibText}`;
    }
  }

  async copyShaderPreset() {
    const built = this.currentShaderBuild();
    if (globalThis.navigator?.clipboard?.writeText) {
      await globalThis.navigator.clipboard.writeText(built.json);
      this.controls.status.textContent = `Copied "${built.preset.label}" Sprite WGSL program JSON to clipboard.`;
    } else {
      this.controls.status.textContent = `Prepared "${built.preset.label}" JSON (${built.json.length} bytes); clipboard unavailable in this context.`;
    }
    return built;
  }

  async applyShaderPreset() {
    if (!this.applyShader) {
      throw new Error('Sprite shader application requires a connected Studio workspace.');
    }
    const built = this.currentShaderBuild();
    const validation = validateSpriteShaderProgram(built.document);
    if (!validation.valid) {
      throw new Error(`Invalid sprite shader preset: ${validation.errors.join('; ')}`);
    }
    const entityId = this.controls.entity?.value || this.context()?.selected || null;
    if (!entityId) throw new Error('Select a sprite entity before applying a shader preset.');
    await this.applyShader({ ...built, entityId });
    this.controls.status.textContent = `Applied "${built.preset.label}" sprite shader to ${entityId}.`;
  }

  async run(operation) {
    try {
      await operation();
    } catch (error) {
      this.controls.status.textContent = error.message;
      this.onError(error);
    }
  }

  invalidate() {
    this.epoch++;
    this.report = null;
    this.controls.apply.disabled = true;
  }

  async refresh() {
    this.stopTimelinePlayback();
    this.invalidate();
    const epoch = this.epoch;
    const context = this.context();
    if (!context.connected) throw new Error('Sprite authoring requires the project service.');
    this.controls.status.textContent = 'Reading sprite animations…';
    const report = await this.api('/api/sprites', { action: 'inspect', scene: context.path });
    if (epoch !== this.epoch) return;
    if (!matchesContentObservation(report, this.context())) {
      this.controls.status.textContent = 'The scene changed. Refresh sprite animations again.';
      return;
    }
    this.sourceObservation = report;
    this.authored = new Map(report.sprites.map((sprite) => [sprite.id, sprite]));
    populateOptions(
      this.root,
      this.controls.entity,
      report.sprites.map((sprite) => [sprite.id, sprite.label]),
      context.selected,
    );
    this.select();
  }

  select() {
    this.stopTimelinePlayback();
    this.invalidate();
    const source = this.authored.get(this.controls.entity.value);
    const candidate =
      source?.component ||
      (source
        ? {
            frames: {
              default: {
                uv_rect: source.sprite.uv_rect || [0, 0, 1, 1],
                pivot: source.sprite.anchor || [0.5, 0.5],
              },
            },
            clips: { idle: { frames: [{ frame: 'default', duration_ticks: 60 }], looped: true } },
            initial_clip: 'idle',
            autoplay: true,
          }
        : null);
    this.controls.candidate.value = candidate ? JSON.stringify(candidate, null, 2) : '';
    this.controls.ticks.value = 0;
    this.atlas?.close?.();
    this.atlas = null;
    this.atlasId = null;
    this.populateClips();
    for (const name of ['preview', 'step', 'restart']) this.controls[name].disabled = !source;
    this.controls.status.textContent = source
      ? 'Choose a clip and preview a fixed tick. Edits apply through the shared scene journal.'
      : 'No sprites in this scene. Add engine.sprite@1 in the inspector to begin.';
    this.clearCanvas(this.controls.canvas);
    this.clearCanvas(this.controls.atlas);
  }

  populateClips() {
    try {
      const source = JSON.parse(this.controls.candidate.value);
      populateOptions(
        this.root,
        this.controls.clip,
        Object.keys(source.clips || {}).map((name) => [name, name]),
        this.controls.clip.value || source.initial_clip,
      );
      populateOptions(
        this.root,
        this.controls.frame,
        Object.keys(source.frames || {}).map((name) => [name, name]),
        this.controls.frame.value,
      );
      this.drawAtlas();
      this.syncTimeline();
    } catch {
      // Text may be incomplete while typing. Rust validates the next preview request.
    }
  }

  clearCanvas(canvas) {
    // The clip canvas belongs to WebGPU/WebGL; its previous valid frame stays visible.
    if (canvas === this.controls.canvas) return;
    canvas.getContext('2d')?.clearRect(0, 0, canvas.width, canvas.height);
  }

  drawAtlas() {
    const canvas = this.controls.atlas;
    const context = canvas.getContext('2d');
    if (!context || !this.atlas) return;
    canvas.width = 320;
    canvas.height = Math.max(80, Math.min(220, (320 * this.atlas.height) / this.atlas.width));
    context.clearRect(0, 0, canvas.width, canvas.height);
    context.imageSmoothingEnabled = false;
    context.drawImage(this.atlas, 0, 0, canvas.width, canvas.height);
    let frame;
    try {
      frame = JSON.parse(this.controls.candidate.value).frames[this.controls.frame.value];
    } catch {
      return;
    }
    if (!Array.isArray(frame?.uv_rect) || frame.uv_rect.length !== 4) return;
    const [left, top, right, bottom] = frame.uv_rect;
    context.strokeStyle = '#7dd3fc';
    context.lineWidth = 2;
    context.strokeRect(
      left * canvas.width + 1,
      top * canvas.height + 1,
      (right - left) * canvas.width - 2,
      (bottom - top) * canvas.height - 2,
    );
  }

  async preview() {
    this.invalidate();
    const epoch = this.epoch;
    const context = this.context();
    if (!matchesContentObservation(this.sourceObservation, context))
      throw new Error(
        'The candidate belongs to an older scene observation. Refresh and reconsider the edit.',
      );
    const report = await this.api('/api/sprites', {
      action: 'preview',
      scene: context.path,
      entity: this.controls.entity.value,
      document_revision: this.sourceObservation.document_revision,
      validation_catalog: this.sourceObservation.validation_catalog,
      candidate: JSON.parse(this.controls.candidate.value),
      clip: this.controls.clip.value,
      ticks: Number(this.controls.ticks.value),
    });
    if (epoch !== this.epoch) return;
    if (!matchesContentObservation(report, this.context())) {
      this.controls.status.textContent =
        'The scene changed during preview. Refresh before applying.';
      return;
    }
    this.rendererPromise ||= this.createRenderer(this.controls.canvas);
    const renderer = await this.rendererPromise;
    if (epoch !== this.epoch) return;
    this.renderer = renderer;
    const sprite = report.preview.scene.entities[report.entity].components['engine.sprite@1'];
    if (sprite.texture !== this.importedTexture) {
      const bytes = await loadAssetBytes(sprite.texture, `/assets/${sprite.texture}`);
      if (epoch !== this.epoch) return;
      renderer.retain_render_assets(JSON.stringify({ meshes: [], textures: [] }));
      this.importedTexture = null;
      renderer.import_texture(sprite.texture, new Uint8Array(bytes));
      this.importedTexture = sprite.texture;
    }
    if (sprite.texture !== this.atlasId) {
      const image = await this.loadImage(sprite.texture);
      if (epoch !== this.epoch) {
        image.close?.();
        return;
      }
      this.atlas?.close?.();
      this.atlas = image;
      this.atlasId = sprite.texture;
    }
    if (!matchesContentObservation(report, this.context())) return;
    // Rust returns a sampled static scene without startup systems or animation ownership.
    const simulation = this.createSimulation(report.preview.scene);
    try {
      renderer.set_grid(false);
      renderer.set_projection('2d');
      renderer.resize(
        this.controls.canvas.clientWidth || 320,
        this.controls.canvas.clientHeight || 200,
      );
      renderer.frame_scene(simulation);
      renderer.draw(simulation);
    } finally {
      simulation.free();
    }
    this.drawAtlas();
    this.report = report;
    this.controls.apply.disabled = false;
    this.controls.status.textContent = `Tick ${report.preview.ticks} · ${JSON.stringify(report.preview.state)}`;
  }

  async apply() {
    const report = this.report;
    if (this.publishing) return;
    if (!matchesContentObservation(report, this.context())) {
      this.invalidate();
      throw new Error('Sprite preview is stale. Refresh and preview before applying.');
    }
    this.publishing = true;
    this.controls.apply.disabled = true;
    try {
      await this.publish(report);
      await this.refresh();
    } finally {
      this.publishing = false;
    }
  }

  observation() {
    return {
      report: this.report,
      shader_preset: this.shaderPresetId,
      timeline: {
        clip: this.timeline.clip,
        duration_ticks: this.timeline.durationTicks,
        looped: this.timeline.looped,
        playing: this.timelinePlaying,
        tick: Number(this.controls.ticks.value) || 0,
        markers: this.timeline.markers.length,
      },
      can_apply: Boolean(
        !this.publishing && matchesContentObservation(this.report, this.context()),
      ),
      renderer: this.renderer ? JSON.parse(this.renderer.capabilities_json()) : null,
    };
  }
}
