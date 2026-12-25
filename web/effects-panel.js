// Studio is a client of Project.effects. It never implements particle simulation.
import { loadAssetBytes } from './player-runtime.js';
const EMITTER = 'engine.particle_emitter@1';
export const RENDER_PIPELINE_COMPONENT = 'engine.render_pipeline@1';

export const POST_FX_BOUNDS = Object.freeze({
  vignette: Object.freeze([0, 1]),
  chromatic_aberration: Object.freeze([0, 1]),
  film_grain: Object.freeze([0, 1]),
  crt_scanlines: Object.freeze([0, 1]),
  sharpen: Object.freeze([0, 1]),
  bloomKnee: Object.freeze([0, 1]),
  ssao_radius: Object.freeze([0.05, 4.0]),
  ssao_bias: Object.freeze([0, 0.5]),
  ssao_intensity: Object.freeze([0, 2.0]),
  fog_height_falloff: Object.freeze([0, 2.0]),
  fog_base_height: Object.freeze([-10000, 10000]),
  fog_sun_scatter: Object.freeze([0, 2.0]),
  fog_start_distance: Object.freeze([0, 10000]),
  ibl_specular: Object.freeze([0, 4.0]),
  hemisphere_ambient: Object.freeze([0, 1.0]),
  specular_aa: Object.freeze([0, 1.0]),
  contact_shadow: Object.freeze([0, 1.0]),
  edge_glow: Object.freeze([0, 1.0]),
  pcf_radius: Object.freeze([0, 4.0]),
});

export const POST_FX_DEFAULTS = Object.freeze({
  vignette: 0,
  chromatic_aberration: 0,
  film_grain: 0,
  crt_scanlines: 0,
  sharpen: 0,
  dither: false,
  bloomKnee: 0,
  ssao: Object.freeze({
    enabled: false,
    radius: 0.5,
    bias: 0.025,
    intensity: 1.0,
  }),
  fog: Object.freeze({
    height_falloff: 0,
    base_height: 0,
    sun_scatter: 0,
    start_distance: 0,
  }),
  ibl_specular: 0,
  hemisphere_ambient: 0,
  specular_aa: 0,
  contact_shadow: 0,
  edge_glow: 0,
  pcf_radius: 1.0,
});

export const SKY_BOUNDS = Object.freeze({
  color: Object.freeze([0, 1]),
  sun_disc_size: Object.freeze([0, 15]),
  sun_disc_intensity: Object.freeze([0, 20]),
  cloud_coverage: Object.freeze([0, 1]),
  cloud_density: Object.freeze([0, 2]),
  cloud_speed: Object.freeze([0, 2]),
  star_intensity: Object.freeze([0, 4]),
  shadow_cascades: Object.freeze([1, 2]),
  cascade_split: Object.freeze([0.1, 0.9]),
  cascade_blend: Object.freeze([0, 0.5]),
});

export const SKY_DEFAULTS = Object.freeze({
  enabled: false,
  zenith_color: Object.freeze([0.12, 0.3, 0.68]),
  horizon_color: Object.freeze([0.58, 0.76, 0.94]),
  ground_color: Object.freeze([0.18, 0.16, 0.14]),
  sun_disc_size: 1.5,
  sun_disc_intensity: 4.0,
  cloud_coverage: 0,
  cloud_density: 0.75,
  cloud_speed: 0,
  star_intensity: 0,
});

export const SHADOW_CASCADE_DEFAULTS = Object.freeze({
  cascades: 1,
  cascade_split: 0.35,
  cascade_blend: 0.1,
});

export const DEFAULT_TONE_MAPPING = 'aces';

export const DEFAULT_LUT_PRESET = 'none';

export const LUT_PRESETS = Object.freeze({
  none: Object.freeze({
    id: 'none',
    label: 'None (Default)',
    description: 'No built-in color grading LUT; omitted from JSON when default.',
  }),
  cinematic_warm: Object.freeze({
    id: 'cinematic_warm',
    label: 'Cinematic Warm',
    description: 'Warm amber highlights with deep teal-balanced shadows.',
  }),
  cool_noir: Object.freeze({
    id: 'cool_noir',
    label: 'Cool Noir',
    description: 'High-contrast desaturated cool blue shadows and crisp highlights.',
  }),
  vibrant_arcade: Object.freeze({
    id: 'vibrant_arcade',
    label: 'Vibrant Arcade',
    description: 'Punchy, saturated arcade primaries with clean midtone contrast.',
  }),
  golden_hour: Object.freeze({
    id: 'golden_hour',
    label: 'Golden Hour',
    description: 'Sunset gold warmth across highlights with soft violet shadow lift.',
  }),
  crisp_daylight: Object.freeze({
    id: 'crisp_daylight',
    label: 'Crisp Daylight',
    description: 'Neutral bright outdoor balance with subtle micro-contrast.',
  }),
});

export const TONE_MAPPING_MODES = Object.freeze({
  aces: Object.freeze({
    id: 'aces',
    label: 'ACES Filmic (Default)',
    description: 'Classic filmic contrast curve; omitted from JSON when default.',
  }),
  agx: Object.freeze({
    id: 'agx',
    label: 'AgX Cinema',
    description: 'Modern highlight desaturation preserving bright HDR color without hue skew.',
  }),
  reinhard: Object.freeze({
    id: 'reinhard',
    label: 'Reinhard',
    description: 'Smooth monotonic highlight roll-off (c / (1 + c)).',
  }),
  none: Object.freeze({
    id: 'none',
    label: 'None (Linear Clamp)',
    description: 'Bypasses tone curve so unlit sRGB and pixel-art palettes stay exact.',
  }),
});

export const SKY_PRESETS = Object.freeze({
  daylight: Object.freeze({
    id: 'daylight',
    label: 'Daylight',
    enabled: true,
    zenith_color: Object.freeze([0.12, 0.3, 0.68]),
    horizon_color: Object.freeze([0.58, 0.76, 0.94]),
    ground_color: Object.freeze([0.18, 0.16, 0.14]),
    sun_disc_size: 1.5,
    sun_disc_intensity: 4.0,
  }),
  golden_hour: Object.freeze({
    id: 'golden_hour',
    label: 'Golden Hour',
    enabled: true,
    zenith_color: Object.freeze([0.16, 0.22, 0.48]),
    horizon_color: Object.freeze([0.95, 0.54, 0.24]),
    ground_color: Object.freeze([0.22, 0.14, 0.1]),
    sun_disc_size: 2.8,
    sun_disc_intensity: 7.5,
  }),
  twilight: Object.freeze({
    id: 'twilight',
    label: 'Twilight',
    enabled: true,
    zenith_color: Object.freeze([0.03, 0.05, 0.16]),
    horizon_color: Object.freeze([0.28, 0.18, 0.38]),
    ground_color: Object.freeze([0.05, 0.05, 0.08]),
    sun_disc_size: 1.1,
    sun_disc_intensity: 1.8,
  }),
  overcast: Object.freeze({
    id: 'overcast',
    label: 'Overcast',
    enabled: true,
    zenith_color: Object.freeze([0.36, 0.4, 0.46]),
    horizon_color: Object.freeze([0.64, 0.67, 0.71]),
    ground_color: Object.freeze([0.22, 0.23, 0.24]),
    sun_disc_size: 4.5,
    sun_disc_intensity: 0.8,
  }),
  starlit_night: Object.freeze({
    id: 'starlit_night',
    label: 'Starlit Night',
    enabled: true,
    zenith_color: Object.freeze([0.01, 0.02, 0.07]),
    horizon_color: Object.freeze([0.04, 0.07, 0.18]),
    ground_color: Object.freeze([0.02, 0.02, 0.04]),
    sun_disc_size: 0.9,
    sun_disc_intensity: 0.6,
    cloud_coverage: 0.25,
    cloud_density: 0.75,
    cloud_speed: 0.05,
    star_intensity: 2.2,
  }),
});

export const CURVE_PRESETS = Object.freeze({
  linear: Object.freeze({
    id: 'linear',
    label: 'Linear',
    monotonic: true,
    points: Object.freeze([
      Object.freeze([0, 0]),
      Object.freeze([0.3333, 0.3333]),
      Object.freeze([0.6667, 0.6667]),
      Object.freeze([1, 1]),
    ]),
  }),
  ease_in: Object.freeze({
    id: 'ease_in',
    label: 'Ease In',
    monotonic: true,
    points: Object.freeze([
      Object.freeze([0, 0]),
      Object.freeze([0.42, 0]),
      Object.freeze([1, 1]),
      Object.freeze([1, 1]),
    ]),
  }),
  ease_out: Object.freeze({
    id: 'ease_out',
    label: 'Ease Out',
    monotonic: true,
    points: Object.freeze([
      Object.freeze([0, 0]),
      Object.freeze([0, 0]),
      Object.freeze([0.58, 1]),
      Object.freeze([1, 1]),
    ]),
  }),
  ease_in_out: Object.freeze({
    id: 'ease_in_out',
    label: 'Ease In-Out',
    monotonic: true,
    points: Object.freeze([
      Object.freeze([0, 0]),
      Object.freeze([0.42, 0]),
      Object.freeze([0.58, 1]),
      Object.freeze([1, 1]),
    ]),
  }),
  punch_out: Object.freeze({
    id: 'punch_out',
    label: 'Punch Out',
    monotonic: true,
    points: Object.freeze([
      Object.freeze([0, 0]),
      Object.freeze([0.08, 1]),
      Object.freeze([0.22, 1]),
      Object.freeze([1, 1]),
    ]),
  }),
  bell: Object.freeze({
    id: 'bell',
    label: 'Bell (Fade In/Out)',
    monotonic: false,
    points: Object.freeze([
      Object.freeze([0, 0]),
      Object.freeze([0.25, 4 / 3]),
      Object.freeze([0.75, 4 / 3]),
      Object.freeze([1, 0]),
    ]),
  }),
});

function cloneJson(value) {
  return value === undefined ? undefined : JSON.parse(JSON.stringify(value));
}

function checkRange(name, value, [min, max], errors) {
  if (typeof value !== 'number' || !Number.isFinite(value) || value < min || value > max) {
    errors.push(`${name} must be a finite number in ${min}..=${max} (got ${value}).`);
  }
}

export function validatePostFxValues(input = {}) {
  const errors = [];
  const ssaoInput = input.ssao && typeof input.ssao === 'object' ? input.ssao : {};
  const fogInput = input.fog && typeof input.fog === 'object' ? input.fog : {};
  const normalized = {
    vignette: input.vignette ?? POST_FX_DEFAULTS.vignette,
    chromatic_aberration: input.chromatic_aberration ?? POST_FX_DEFAULTS.chromatic_aberration,
    film_grain: input.film_grain ?? POST_FX_DEFAULTS.film_grain,
    crt_scanlines: input.crt_scanlines ?? POST_FX_DEFAULTS.crt_scanlines,
    sharpen: input.sharpen ?? POST_FX_DEFAULTS.sharpen,
    dither: input.dither ?? POST_FX_DEFAULTS.dither,
    bloomKnee:
      input.bloomKnee ?? input.bloom_knee ?? input.bloom?.knee ?? POST_FX_DEFAULTS.bloomKnee,
    ssao: {
      enabled: input.ssao_enabled ?? ssaoInput.enabled ?? POST_FX_DEFAULTS.ssao.enabled,
      radius: input.ssao_radius ?? ssaoInput.radius ?? POST_FX_DEFAULTS.ssao.radius,
      bias: input.ssao_bias ?? ssaoInput.bias ?? POST_FX_DEFAULTS.ssao.bias,
      intensity: input.ssao_intensity ?? ssaoInput.intensity ?? POST_FX_DEFAULTS.ssao.intensity,
    },
    fog: {
      height_falloff:
        input.fog_height_falloff ?? fogInput.height_falloff ?? POST_FX_DEFAULTS.fog.height_falloff,
      base_height:
        input.fog_base_height ?? fogInput.base_height ?? POST_FX_DEFAULTS.fog.base_height,
      sun_scatter:
        input.fog_sun_scatter ?? fogInput.sun_scatter ?? POST_FX_DEFAULTS.fog.sun_scatter,
      start_distance:
        input.fog_start_distance ??
        input.fogStartDistance ??
        fogInput.start_distance ??
        fogInput.startDistance ??
        POST_FX_DEFAULTS.fog.start_distance,
    },
    ibl_specular: input.ibl_specular ?? POST_FX_DEFAULTS.ibl_specular,
    hemisphere_ambient:
      input.hemisphere_ambient ?? input.hemisphereAmbient ?? POST_FX_DEFAULTS.hemisphere_ambient,
    specular_aa: input.specular_aa ?? input.specularAa ?? POST_FX_DEFAULTS.specular_aa,
    contact_shadow: input.contact_shadow ?? input.contactShadow ?? POST_FX_DEFAULTS.contact_shadow,
    edge_glow: input.edge_glow ?? input.edgeGlow ?? POST_FX_DEFAULTS.edge_glow,
    pcf_radius: input.pcf_radius ?? POST_FX_DEFAULTS.pcf_radius,
  };

  if (typeof normalized.ssao.enabled !== 'boolean') {
    errors.push('ssao.enabled must be a boolean.');
  }
  if (typeof normalized.dither !== 'boolean') {
    errors.push('dither must be a boolean.');
  }
  checkRange('vignette', normalized.vignette, POST_FX_BOUNDS.vignette, errors);
  checkRange(
    'chromatic_aberration',
    normalized.chromatic_aberration,
    POST_FX_BOUNDS.chromatic_aberration,
    errors,
  );
  checkRange('film_grain', normalized.film_grain, POST_FX_BOUNDS.film_grain, errors);
  checkRange('crt_scanlines', normalized.crt_scanlines, POST_FX_BOUNDS.crt_scanlines, errors);
  checkRange('sharpen', normalized.sharpen, POST_FX_BOUNDS.sharpen, errors);
  checkRange('bloom.knee', normalized.bloomKnee, POST_FX_BOUNDS.bloomKnee, errors);
  checkRange('ssao.radius', normalized.ssao.radius, POST_FX_BOUNDS.ssao_radius, errors);
  checkRange('ssao.bias', normalized.ssao.bias, POST_FX_BOUNDS.ssao_bias, errors);
  checkRange('ssao.intensity', normalized.ssao.intensity, POST_FX_BOUNDS.ssao_intensity, errors);
  checkRange(
    'fog.height_falloff',
    normalized.fog.height_falloff,
    POST_FX_BOUNDS.fog_height_falloff,
    errors,
  );
  checkRange('fog.base_height', normalized.fog.base_height, POST_FX_BOUNDS.fog_base_height, errors);
  checkRange('fog.sun_scatter', normalized.fog.sun_scatter, POST_FX_BOUNDS.fog_sun_scatter, errors);
  checkRange(
    'fog.start_distance',
    normalized.fog.start_distance,
    POST_FX_BOUNDS.fog_start_distance,
    errors,
  );
  checkRange('ibl_specular', normalized.ibl_specular, POST_FX_BOUNDS.ibl_specular, errors);
  checkRange(
    'hemisphere_ambient',
    normalized.hemisphere_ambient,
    POST_FX_BOUNDS.hemisphere_ambient,
    errors,
  );
  checkRange('specular_aa', normalized.specular_aa, POST_FX_BOUNDS.specular_aa, errors);
  checkRange('contact_shadow', normalized.contact_shadow, POST_FX_BOUNDS.contact_shadow, errors);
  checkRange('edge_glow', normalized.edge_glow, POST_FX_BOUNDS.edge_glow, errors);
  checkRange('pcf_radius', normalized.pcf_radius, POST_FX_BOUNDS.pcf_radius, errors);

  return {
    ok: errors.length === 0,
    errors,
    normalized,
  };
}

export function extractPostFxValues(pipelineComponent) {
  const post = pipelineComponent?.post ?? {};
  const env = pipelineComponent?.environment ?? {};
  const ssao = post.ssao ?? {};
  const fog = env.fog ?? {};
  const fogValues = {
    height_falloff: Number(
      fog.height_falloff ?? env.fog_height_falloff ?? POST_FX_DEFAULTS.fog.height_falloff,
    ),
    base_height: Number(fog.base_height ?? env.fog_base_height ?? POST_FX_DEFAULTS.fog.base_height),
  };
  if (fog.sun_scatter !== undefined || env.fog_sun_scatter !== undefined) {
    fogValues.sun_scatter = Number(
      fog.sun_scatter ?? env.fog_sun_scatter ?? POST_FX_DEFAULTS.fog.sun_scatter,
    );
  }
  if (fog.start_distance !== undefined || env.fog_start_distance !== undefined) {
    fogValues.start_distance = Number(
      fog.start_distance ?? env.fog_start_distance ?? POST_FX_DEFAULTS.fog.start_distance,
    );
  }
  const result = {
    vignette: Number(post.vignette ?? POST_FX_DEFAULTS.vignette),
    chromatic_aberration: Number(
      post.chromatic_aberration ?? POST_FX_DEFAULTS.chromatic_aberration,
    ),
    film_grain: Number(post.film_grain ?? POST_FX_DEFAULTS.film_grain),
    crt_scanlines: Number(post.crt_scanlines ?? POST_FX_DEFAULTS.crt_scanlines),
    ssao: {
      enabled: Boolean(ssao.enabled ?? POST_FX_DEFAULTS.ssao.enabled),
      radius: Number(ssao.radius ?? POST_FX_DEFAULTS.ssao.radius),
      bias: Number(ssao.bias ?? POST_FX_DEFAULTS.ssao.bias),
      intensity: Number(ssao.intensity ?? POST_FX_DEFAULTS.ssao.intensity),
    },
    fog: fogValues,
    ibl_specular: Number(env.ibl_specular ?? POST_FX_DEFAULTS.ibl_specular),
    pcf_radius: Number(env.shadow?.pcf_radius ?? POST_FX_DEFAULTS.pcf_radius),
  };
  if (post.sharpen !== undefined) {
    result.sharpen = Number(post.sharpen);
  }
  if (post.dither !== undefined) {
    result.dither = Boolean(post.dither);
  }
  if (post.bloom?.knee !== undefined) {
    result.bloomKnee = Number(post.bloom.knee);
  }
  if (env.hemisphere_ambient !== undefined) {
    result.hemisphere_ambient = Number(env.hemisphere_ambient);
  }
  if (env.specular_aa !== undefined) {
    result.specular_aa = Number(env.specular_aa);
  }
  if (env.contact_shadow !== undefined) {
    result.contact_shadow = Number(env.contact_shadow);
  }
  if (env.edge_glow !== undefined) {
    result.edge_glow = Number(env.edge_glow);
  }
  return result;
}

export function readPostSharpen(pipelineComponent) {
  const post = pipelineComponent?.post ?? {};
  return clampRange(
    post.sharpen ?? POST_FX_DEFAULTS.sharpen,
    POST_FX_BOUNDS.sharpen,
    POST_FX_DEFAULTS.sharpen,
  );
}

export function readPostDither(pipelineComponent) {
  const post = pipelineComponent?.post ?? {};
  return Boolean(post.dither ?? POST_FX_DEFAULTS.dither);
}

export function readPostBloomKnee(pipelineComponent) {
  const bloom = pipelineComponent?.post?.bloom ?? {};
  return clampRange(
    bloom.knee ?? POST_FX_DEFAULTS.bloomKnee,
    POST_FX_BOUNDS.bloomKnee,
    POST_FX_DEFAULTS.bloomKnee,
  );
}

export function readFogSunScatter(pipelineComponent) {
  const env = pipelineComponent?.environment ?? {};
  const fog = env.fog ?? {};
  return clampRange(
    fog.sun_scatter ?? env.fog_sun_scatter ?? POST_FX_DEFAULTS.fog.sun_scatter,
    POST_FX_BOUNDS.fog_sun_scatter,
    POST_FX_DEFAULTS.fog.sun_scatter,
  );
}

export function readFogStartDistance(pipelineComponent) {
  const env = pipelineComponent?.environment ?? {};
  const fog = env.fog ?? {};
  return clampRange(
    fog.start_distance ??
      fog.startDistance ??
      env.fog_start_distance ??
      POST_FX_DEFAULTS.fog.start_distance,
    POST_FX_BOUNDS.fog_start_distance,
    POST_FX_DEFAULTS.fog.start_distance,
  );
}

export function readHemisphereAmbient(pipelineComponent) {
  const env = pipelineComponent?.environment ?? {};
  return clampRange(
    env.hemisphere_ambient ?? env.hemisphereAmbient ?? POST_FX_DEFAULTS.hemisphere_ambient,
    POST_FX_BOUNDS.hemisphere_ambient,
    POST_FX_DEFAULTS.hemisphere_ambient,
  );
}

export function readSpecularAa(pipelineComponent) {
  const env = pipelineComponent?.environment ?? {};
  return clampRange(
    env.specular_aa ?? env.specularAa ?? POST_FX_DEFAULTS.specular_aa,
    POST_FX_BOUNDS.specular_aa,
    POST_FX_DEFAULTS.specular_aa,
  );
}

export function readContactShadow(pipelineComponent) {
  const env = pipelineComponent?.environment ?? {};
  return clampRange(
    env.contact_shadow ?? env.contactShadow ?? POST_FX_DEFAULTS.contact_shadow,
    POST_FX_BOUNDS.contact_shadow,
    POST_FX_DEFAULTS.contact_shadow,
  );
}

export function readEdgeGlow(pipelineComponent) {
  const env = pipelineComponent?.environment ?? {};
  return clampRange(
    env.edge_glow ?? env.edgeGlow ?? POST_FX_DEFAULTS.edge_glow,
    POST_FX_BOUNDS.edge_glow,
    POST_FX_DEFAULTS.edge_glow,
  );
}

export function patchEnvironmentSettings(existingPipeline = {}, envPatch = {}) {
  const next = cloneJson(
    existingPipeline && typeof existingPipeline === 'object' ? existingPipeline : {},
  );
  const currentHemi = readHemisphereAmbient(next);
  const currentSpecAa = readSpecularAa(next);
  const currentContact = readContactShadow(next);
  const currentEdgeGlow = readEdgeGlow(next);
  const rawHemi = envPatch.hemisphere_ambient ?? envPatch.hemisphereAmbient;
  const rawSpecAa = envPatch.specular_aa ?? envPatch.specularAa;
  const rawContact = envPatch.contact_shadow ?? envPatch.contactShadow;
  const rawEdgeGlow = envPatch.edge_glow ?? envPatch.edgeGlow;
  const hemi =
    rawHemi !== undefined
      ? clampRange(rawHemi, POST_FX_BOUNDS.hemisphere_ambient, currentHemi)
      : currentHemi;
  const specAa =
    rawSpecAa !== undefined
      ? clampRange(rawSpecAa, POST_FX_BOUNDS.specular_aa, currentSpecAa)
      : currentSpecAa;
  const contact =
    rawContact !== undefined
      ? clampRange(rawContact, POST_FX_BOUNDS.contact_shadow, currentContact)
      : currentContact;
  const edgeGlow =
    rawEdgeGlow !== undefined
      ? clampRange(rawEdgeGlow, POST_FX_BOUNDS.edge_glow, currentEdgeGlow)
      : currentEdgeGlow;

  if (hemi === 0 && specAa === 0 && contact === 0 && edgeGlow === 0 && !next.environment) {
    return next;
  }

  const environment = { ...(next.environment ?? {}) };
  if (hemi === 0) {
    delete environment.hemisphere_ambient;
  } else {
    environment.hemisphere_ambient = hemi;
  }
  if (specAa === 0) {
    delete environment.specular_aa;
  } else {
    environment.specular_aa = specAa;
  }
  if (contact === 0) {
    delete environment.contact_shadow;
  } else {
    environment.contact_shadow = contact;
  }
  if (edgeGlow === 0) {
    delete environment.edge_glow;
  } else {
    environment.edge_glow = edgeGlow;
  }

  if (Object.keys(environment).length === 0) {
    delete next.environment;
  } else {
    next.environment = environment;
  }
  return next;
}

export function readPostFx(pipelineComponent) {
  const extracted = extractPostFxValues(pipelineComponent);
  return {
    ...extracted,
    sharpen: readPostSharpen(pipelineComponent),
    dither: readPostDither(pipelineComponent),
    bloomKnee: readPostBloomKnee(pipelineComponent),
    hemisphere_ambient: readHemisphereAmbient(pipelineComponent),
    specular_aa: readSpecularAa(pipelineComponent),
    contact_shadow: readContactShadow(pipelineComponent),
    edge_glow: readEdgeGlow(pipelineComponent),
    fog: {
      ...extracted.fog,
      sun_scatter: readFogSunScatter(pipelineComponent),
      start_distance: readFogStartDistance(pipelineComponent),
    },
  };
}

function isDefaultSsao(ssao) {
  return (
    ssao.enabled === POST_FX_DEFAULTS.ssao.enabled &&
    ssao.radius === POST_FX_DEFAULTS.ssao.radius &&
    ssao.bias === POST_FX_DEFAULTS.ssao.bias &&
    ssao.intensity === POST_FX_DEFAULTS.ssao.intensity
  );
}

function clampRange(value, [min, max], fallback) {
  const num = Number(value);
  if (!Number.isFinite(num)) return fallback;
  return Math.min(max, Math.max(min, num));
}

function clampColorTriplet(value, fallback) {
  if (!Array.isArray(value) || value.length !== 3) return [...fallback];
  return [
    clampRange(value[0], SKY_BOUNDS.color, fallback[0]),
    clampRange(value[1], SKY_BOUNDS.color, fallback[1]),
    clampRange(value[2], SKY_BOUNDS.color, fallback[2]),
  ];
}

function colorsEqual(a, b) {
  return (
    Math.abs(a[0] - b[0]) < 1e-6 && Math.abs(a[1] - b[1]) < 1e-6 && Math.abs(a[2] - b[2]) < 1e-6
  );
}

function isDefaultSky(sky) {
  return (
    sky.enabled === SKY_DEFAULTS.enabled &&
    colorsEqual(sky.zenith_color, SKY_DEFAULTS.zenith_color) &&
    colorsEqual(sky.horizon_color, SKY_DEFAULTS.horizon_color) &&
    colorsEqual(sky.ground_color, SKY_DEFAULTS.ground_color) &&
    Math.abs(sky.sun_disc_size - SKY_DEFAULTS.sun_disc_size) < 1e-6 &&
    Math.abs(sky.sun_disc_intensity - SKY_DEFAULTS.sun_disc_intensity) < 1e-6 &&
    Math.abs((sky.cloud_coverage ?? SKY_DEFAULTS.cloud_coverage) - SKY_DEFAULTS.cloud_coverage) <
      1e-6 &&
    Math.abs((sky.cloud_density ?? SKY_DEFAULTS.cloud_density) - SKY_DEFAULTS.cloud_density) <
      1e-6 &&
    Math.abs((sky.cloud_speed ?? SKY_DEFAULTS.cloud_speed) - SKY_DEFAULTS.cloud_speed) < 1e-6 &&
    Math.abs((sky.star_intensity ?? SKY_DEFAULTS.star_intensity) - SKY_DEFAULTS.star_intensity) <
      1e-6
  );
}

export function linearRgbToHex(rgb) {
  const safe = clampColorTriplet(rgb, [0, 0, 0]);
  return (
    '#' +
    safe
      .map((channel) =>
        Math.round(channel * 255)
          .toString(16)
          .padStart(2, '0'),
      )
      .join('')
  );
}

export function hexToLinearRgb(hex, fallback = [0, 0, 0]) {
  if (typeof hex !== 'string') return [...fallback];
  const match = hex.trim().match(/^#?([0-9a-fA-F]{6})$/);
  if (!match) return [...fallback];
  const raw = match[1];
  return [
    Number((parseInt(raw.slice(0, 2), 16) / 255).toFixed(4)),
    Number((parseInt(raw.slice(2, 4), 16) / 255).toFixed(4)),
    Number((parseInt(raw.slice(4, 6), 16) / 255).toFixed(4)),
  ];
}

export function readSkySettings(pipelineComponent) {
  const sky = pipelineComponent?.environment?.sky ?? {};
  return {
    enabled: Boolean(sky.enabled ?? SKY_DEFAULTS.enabled),
    zenith_color: clampColorTriplet(sky.zenith_color, SKY_DEFAULTS.zenith_color),
    horizon_color: clampColorTriplet(sky.horizon_color, SKY_DEFAULTS.horizon_color),
    ground_color: clampColorTriplet(sky.ground_color, SKY_DEFAULTS.ground_color),
    sun_disc_size: clampRange(
      sky.sun_disc_size ?? SKY_DEFAULTS.sun_disc_size,
      SKY_BOUNDS.sun_disc_size,
      SKY_DEFAULTS.sun_disc_size,
    ),
    sun_disc_intensity: clampRange(
      sky.sun_disc_intensity ?? SKY_DEFAULTS.sun_disc_intensity,
      SKY_BOUNDS.sun_disc_intensity,
      SKY_DEFAULTS.sun_disc_intensity,
    ),
    cloud_coverage: clampRange(
      sky.cloud_coverage ?? sky.cloudCoverage ?? SKY_DEFAULTS.cloud_coverage,
      SKY_BOUNDS.cloud_coverage,
      SKY_DEFAULTS.cloud_coverage,
    ),
    cloud_density: clampRange(
      sky.cloud_density ?? sky.cloudDensity ?? SKY_DEFAULTS.cloud_density,
      SKY_BOUNDS.cloud_density,
      SKY_DEFAULTS.cloud_density,
    ),
    cloud_speed: clampRange(
      sky.cloud_speed ?? sky.cloudSpeed ?? SKY_DEFAULTS.cloud_speed,
      SKY_BOUNDS.cloud_speed,
      SKY_DEFAULTS.cloud_speed,
    ),
    star_intensity: clampRange(
      sky.star_intensity ?? sky.starIntensity ?? SKY_DEFAULTS.star_intensity,
      SKY_BOUNDS.star_intensity,
      SKY_DEFAULTS.star_intensity,
    ),
  };
}

export function patchSkySettings(existingPipeline = {}, skyPatch = {}) {
  const next = cloneJson(
    existingPipeline && typeof existingPipeline === 'object' ? existingPipeline : {},
  );
  const current = readSkySettings(next);
  const rawCoverage = skyPatch.cloud_coverage ?? skyPatch.cloudCoverage;
  const rawDensity = skyPatch.cloud_density ?? skyPatch.cloudDensity;
  const rawSpeed = skyPatch.cloud_speed ?? skyPatch.cloudSpeed;
  const rawStars = skyPatch.star_intensity ?? skyPatch.starIntensity;
  const merged = {
    enabled: skyPatch.enabled !== undefined ? Boolean(skyPatch.enabled) : current.enabled,
    zenith_color:
      skyPatch.zenith_color !== undefined
        ? clampColorTriplet(skyPatch.zenith_color, current.zenith_color)
        : [...current.zenith_color],
    horizon_color:
      skyPatch.horizon_color !== undefined
        ? clampColorTriplet(skyPatch.horizon_color, current.horizon_color)
        : [...current.horizon_color],
    ground_color:
      skyPatch.ground_color !== undefined
        ? clampColorTriplet(skyPatch.ground_color, current.ground_color)
        : [...current.ground_color],
    sun_disc_size:
      skyPatch.sun_disc_size !== undefined
        ? clampRange(skyPatch.sun_disc_size, SKY_BOUNDS.sun_disc_size, current.sun_disc_size)
        : current.sun_disc_size,
    sun_disc_intensity:
      skyPatch.sun_disc_intensity !== undefined
        ? clampRange(
            skyPatch.sun_disc_intensity,
            SKY_BOUNDS.sun_disc_intensity,
            current.sun_disc_intensity,
          )
        : current.sun_disc_intensity,
    cloud_coverage:
      rawCoverage !== undefined
        ? clampRange(rawCoverage, SKY_BOUNDS.cloud_coverage, current.cloud_coverage)
        : current.cloud_coverage,
    cloud_density:
      rawDensity !== undefined
        ? clampRange(rawDensity, SKY_BOUNDS.cloud_density, current.cloud_density)
        : current.cloud_density,
    cloud_speed:
      rawSpeed !== undefined
        ? clampRange(rawSpeed, SKY_BOUNDS.cloud_speed, current.cloud_speed)
        : current.cloud_speed,
    star_intensity:
      rawStars !== undefined
        ? clampRange(rawStars, SKY_BOUNDS.star_intensity, current.star_intensity)
        : current.star_intensity,
  };

  if (isDefaultSky(merged)) {
    if (next.environment && 'sky' in next.environment) {
      const environment = { ...next.environment };
      delete environment.sky;
      if (Object.keys(environment).length === 0) {
        delete next.environment;
      } else {
        next.environment = environment;
      }
    }
    return next;
  }

  const serializedSky = {
    enabled: merged.enabled,
    zenith_color: merged.zenith_color,
    horizon_color: merged.horizon_color,
    ground_color: merged.ground_color,
    sun_disc_size: merged.sun_disc_size,
    sun_disc_intensity: merged.sun_disc_intensity,
  };
  if (merged.cloud_coverage !== 0) {
    serializedSky.cloud_coverage = merged.cloud_coverage;
  }
  if (Math.abs(merged.cloud_density - SKY_DEFAULTS.cloud_density) >= 1e-6) {
    serializedSky.cloud_density = merged.cloud_density;
  }
  if (merged.cloud_speed !== 0) {
    serializedSky.cloud_speed = merged.cloud_speed;
  }
  if (merged.star_intensity !== 0) {
    serializedSky.star_intensity = merged.star_intensity;
  }

  next.environment = {
    ...(next.environment ?? {}),
    sky: serializedSky,
  };
  return next;
}

export function applySkyPreset(existingPipeline = {}, presetId) {
  const preset = SKY_PRESETS[presetId];
  if (!preset) {
    throw new Error(`Unknown sky preset "${presetId}".`);
  }
  return patchSkySettings(existingPipeline, {
    enabled: preset.enabled,
    zenith_color: [...preset.zenith_color],
    horizon_color: [...preset.horizon_color],
    ground_color: [...preset.ground_color],
    sun_disc_size: preset.sun_disc_size,
    sun_disc_intensity: preset.sun_disc_intensity,
    cloud_coverage: preset.cloud_coverage ?? SKY_DEFAULTS.cloud_coverage,
    cloud_density: preset.cloud_density ?? SKY_DEFAULTS.cloud_density,
    cloud_speed: preset.cloud_speed ?? SKY_DEFAULTS.cloud_speed,
    star_intensity: preset.star_intensity ?? SKY_DEFAULTS.star_intensity,
  });
}

export function readShadowCascadeSettings(pipelineComponent) {
  const shadow = pipelineComponent?.environment?.shadow ?? {};
  const rawCascades = Number(shadow.cascades ?? SHADOW_CASCADE_DEFAULTS.cascades);
  const cascades = Number.isFinite(rawCascades)
    ? Math.min(
        SKY_BOUNDS.shadow_cascades[1],
        Math.max(SKY_BOUNDS.shadow_cascades[0], Math.round(rawCascades)),
      )
    : SHADOW_CASCADE_DEFAULTS.cascades;
  return {
    cascades,
    cascade_split: clampRange(
      shadow.cascade_split ?? SHADOW_CASCADE_DEFAULTS.cascade_split,
      SKY_BOUNDS.cascade_split,
      SHADOW_CASCADE_DEFAULTS.cascade_split,
    ),
    cascade_blend: clampRange(
      shadow.cascade_blend ?? SHADOW_CASCADE_DEFAULTS.cascade_blend,
      SKY_BOUNDS.cascade_blend,
      SHADOW_CASCADE_DEFAULTS.cascade_blend,
    ),
  };
}

export function patchShadowCascadeSettings(existingPipeline = {}, cascadePatch = {}) {
  const next = cloneJson(
    existingPipeline && typeof existingPipeline === 'object' ? existingPipeline : {},
  );
  const current = readShadowCascadeSettings(next);
  const rawCascades =
    cascadePatch.cascades !== undefined ? Number(cascadePatch.cascades) : current.cascades;
  const cascades = Number.isFinite(rawCascades)
    ? Math.min(
        SKY_BOUNDS.shadow_cascades[1],
        Math.max(SKY_BOUNDS.shadow_cascades[0], Math.round(rawCascades)),
      )
    : current.cascades;
  const cascade_split =
    cascadePatch.cascade_split !== undefined
      ? clampRange(cascadePatch.cascade_split, SKY_BOUNDS.cascade_split, current.cascade_split)
      : current.cascade_split;
  const cascade_blend =
    cascadePatch.cascade_blend !== undefined
      ? clampRange(cascadePatch.cascade_blend, SKY_BOUNDS.cascade_blend, current.cascade_blend)
      : current.cascade_blend;

  const hasNonDefault =
    cascades !== SHADOW_CASCADE_DEFAULTS.cascades ||
    Math.abs(cascade_split - SHADOW_CASCADE_DEFAULTS.cascade_split) >= 1e-6 ||
    Math.abs(cascade_blend - SHADOW_CASCADE_DEFAULTS.cascade_blend) >= 1e-6;

  if (!hasNonDefault && !next.environment?.shadow) {
    return next;
  }

  const environment = { ...(next.environment ?? {}) };
  const shadow = { ...(environment.shadow ?? {}) };

  if (cascades === SHADOW_CASCADE_DEFAULTS.cascades) {
    delete shadow.cascades;
  } else {
    shadow.cascades = cascades;
  }
  if (Math.abs(cascade_split - SHADOW_CASCADE_DEFAULTS.cascade_split) < 1e-6) {
    delete shadow.cascade_split;
  } else {
    shadow.cascade_split = cascade_split;
  }
  if (Math.abs(cascade_blend - SHADOW_CASCADE_DEFAULTS.cascade_blend) < 1e-6) {
    delete shadow.cascade_blend;
  } else {
    shadow.cascade_blend = cascade_blend;
  }

  if (Object.keys(shadow).length === 0) {
    delete environment.shadow;
  } else {
    environment.shadow = shadow;
  }

  if (Object.keys(environment).length === 0) {
    delete next.environment;
  } else {
    next.environment = environment;
  }
  return next;
}

export function readToneMapping(pipelineComponent) {
  const mode = pipelineComponent?.post?.tone_mapping;
  if (typeof mode === 'string' && Object.hasOwn(TONE_MAPPING_MODES, mode)) {
    return mode;
  }
  return DEFAULT_TONE_MAPPING;
}

export function patchToneMapping(existingPipeline = {}, mode = DEFAULT_TONE_MAPPING) {
  if (typeof mode !== 'string' || !Object.hasOwn(TONE_MAPPING_MODES, mode)) {
    throw new Error(`Unknown tone mapping mode "${mode}".`);
  }
  const next = cloneJson(
    existingPipeline && typeof existingPipeline === 'object' ? existingPipeline : {},
  );
  if (mode === DEFAULT_TONE_MAPPING) {
    if (next.post && 'tone_mapping' in next.post) {
      const post = { ...next.post };
      delete post.tone_mapping;
      if (Object.keys(post).length === 0) {
        delete next.post;
      } else {
        next.post = post;
      }
    }
    return next;
  }
  next.post = {
    ...(next.post ?? {}),
    tone_mapping: mode,
  };
  return next;
}

export function readLutPreset(pipelineComponent) {
  const preset = pipelineComponent?.post?.lut_preset;
  if (typeof preset === 'string' && Object.hasOwn(LUT_PRESETS, preset)) {
    return preset;
  }
  return DEFAULT_LUT_PRESET;
}

export function patchLutPreset(existingPipeline = {}, preset = DEFAULT_LUT_PRESET) {
  if (typeof preset !== 'string' || !Object.hasOwn(LUT_PRESETS, preset)) {
    throw new Error(`Unknown LUT preset "${preset}".`);
  }
  const next = cloneJson(
    existingPipeline && typeof existingPipeline === 'object' ? existingPipeline : {},
  );
  if (preset === DEFAULT_LUT_PRESET) {
    if (next.post && 'lut_preset' in next.post) {
      const post = { ...next.post };
      delete post.lut_preset;
      if (Object.keys(post).length === 0) {
        delete next.post;
      } else {
        next.post = post;
      }
    }
    return next;
  }
  const post = {
    ...(next.post ?? {}),
    lut_preset: preset,
  };
  delete post.lut;
  next.post = post;
  return next;
}

export function buildPostFxPatch(existingPipeline = {}, values = {}) {
  const validation = validatePostFxValues(values);
  if (!validation.ok) {
    throw new Error(validation.errors[0]);
  }
  const { normalized } = validation;
  const next = cloneJson(
    existingPipeline && typeof existingPipeline === 'object' ? existingPipeline : {},
  );
  const post = { ...(next.post ?? {}) };

  for (const key of [
    'vignette',
    'chromatic_aberration',
    'film_grain',
    'crt_scanlines',
    'sharpen',
  ]) {
    if (normalized[key] === 0) {
      delete post[key];
    } else {
      post[key] = normalized[key];
    }
  }

  if (normalized.dither) {
    post.dither = true;
  } else {
    delete post.dither;
  }

  if (normalized.bloomKnee === 0) {
    if (post.bloom && 'knee' in post.bloom) {
      const bloom = { ...post.bloom };
      delete bloom.knee;
      if (Object.keys(bloom).length === 0) {
        delete post.bloom;
      } else {
        post.bloom = bloom;
      }
    }
  } else {
    post.bloom = {
      ...(post.bloom ?? {}),
      knee: normalized.bloomKnee,
    };
  }

  if (isDefaultSsao(normalized.ssao)) {
    delete post.ssao;
  } else {
    post.ssao = {
      enabled: normalized.ssao.enabled,
      radius: normalized.ssao.radius,
      bias: normalized.ssao.bias,
      intensity: normalized.ssao.intensity,
    };
  }
  next.post = post;

  const hasEnvironmentFx =
    normalized.fog.height_falloff !== 0 ||
    normalized.fog.base_height !== 0 ||
    normalized.fog.sun_scatter !== 0 ||
    normalized.fog.start_distance !== 0 ||
    normalized.ibl_specular !== 0 ||
    normalized.hemisphere_ambient !== 0 ||
    normalized.specular_aa !== 0 ||
    normalized.contact_shadow !== 0 ||
    normalized.edge_glow !== 0 ||
    normalized.pcf_radius !== POST_FX_DEFAULTS.pcf_radius ||
    Boolean(next.environment);

  if (hasEnvironmentFx) {
    const environment = { ...(next.environment ?? {}) };
    if (
      normalized.fog.height_falloff === 0 &&
      normalized.fog.base_height === 0 &&
      normalized.fog.sun_scatter === 0 &&
      normalized.fog.start_distance === 0
    ) {
      delete environment.fog;
    } else {
      const fog = {
        ...(environment.fog ?? {}),
        height_falloff: normalized.fog.height_falloff,
        base_height: normalized.fog.base_height,
      };
      if (normalized.fog.sun_scatter === 0) {
        delete fog.sun_scatter;
      } else {
        fog.sun_scatter = normalized.fog.sun_scatter;
      }
      if (normalized.fog.start_distance === 0) {
        delete fog.start_distance;
      } else {
        fog.start_distance = normalized.fog.start_distance;
      }
      environment.fog = fog;
    }
    if (normalized.ibl_specular === 0) {
      delete environment.ibl_specular;
    } else {
      environment.ibl_specular = normalized.ibl_specular;
    }
    if (normalized.hemisphere_ambient === 0) {
      delete environment.hemisphere_ambient;
    } else {
      environment.hemisphere_ambient = normalized.hemisphere_ambient;
    }
    if (normalized.specular_aa === 0) {
      delete environment.specular_aa;
    } else {
      environment.specular_aa = normalized.specular_aa;
    }
    if (normalized.contact_shadow === 0) {
      delete environment.contact_shadow;
    } else {
      environment.contact_shadow = normalized.contact_shadow;
    }
    if (normalized.edge_glow === 0) {
      delete environment.edge_glow;
    } else {
      environment.edge_glow = normalized.edge_glow;
    }
    if (normalized.pcf_radius === POST_FX_DEFAULTS.pcf_radius) {
      if (environment.shadow && 'pcf_radius' in environment.shadow) {
        const shadow = { ...environment.shadow };
        delete shadow.pcf_radius;
        if (Object.keys(shadow).length === 0) {
          delete environment.shadow;
        } else {
          environment.shadow = shadow;
        }
      }
    } else {
      environment.shadow = {
        ...(environment.shadow ?? {}),
        pcf_radius: normalized.pcf_radius,
      };
    }
    next.environment = environment;
  }

  let patched = next;
  if (values.tone_mapping !== undefined) {
    patched = patchToneMapping(patched, values.tone_mapping);
    if (!patched.post) {
      patched.post = {};
    }
  }
  if (values.lut_preset !== undefined) {
    patched = patchLutPreset(patched, values.lut_preset);
    if (!patched.post) {
      patched.post = {};
    }
  }
  if (values.sky !== undefined) {
    patched = patchSkySettings(patched, values.sky);
  }
  if (values.shadow_cascades !== undefined) {
    patched = patchShadowCascadeSettings(patched, values.shadow_cascades);
  }
  return patched;
}

export function buildRenderPipelineApplyOperations(scene, entityId, nextPipeline) {
  const entity = scene?.entities?.[entityId];
  if (!entity) {
    throw new Error(`Entity "${entityId}" does not exist in the active scene.`);
  }
  const existing = entity.components?.[RENDER_PIPELINE_COMPONENT];
  if (!existing) {
    return [
      {
        op: 'component.add',
        entity_id: entityId,
        component: RENDER_PIPELINE_COMPONENT,
        value: cloneJson(nextPipeline),
      },
    ];
  }
  const operations = [];
  for (const field of ['post', 'environment']) {
    if (JSON.stringify(existing[field]) !== JSON.stringify(nextPipeline[field])) {
      if (nextPipeline[field] === undefined) continue;
      operations.push({
        op: 'component.set',
        entity_id: entityId,
        component: RENDER_PIPELINE_COMPONENT,
        pointer: `/${field}`,
        expected: cloneJson(existing[field]),
        value: cloneJson(nextPipeline[field]),
      });
    }
  }
  return operations;
}

export function sampleCubicBezier(points, t) {
  if (!Array.isArray(points) || points.length !== 4) {
    throw new Error('sampleCubicBezier requires exactly 4 control points.');
  }
  const clamped = Math.max(0, Math.min(1, Number(t)));
  const u = 1 - clamped;
  const b0 = u * u * u;
  const b1 = 3 * u * u * clamped;
  const b2 = 3 * u * clamped * clamped;
  const b3 = clamped * clamped * clamped;
  const [p0, p1, p2, p3] = points;
  return {
    x: b0 * p0[0] + b1 * p1[0] + b2 * p2[0] + b3 * p3[0],
    y: b0 * p0[1] + b1 * p1[1] + b2 * p2[1] + b3 * p3[1],
  };
}

export function sampleCurvePreset(presetId, t) {
  const preset = CURVE_PRESETS[presetId];
  if (!preset) {
    throw new Error(`Unknown curve preset "${presetId}".`);
  }
  return sampleCubicBezier(preset.points, t);
}

export function renderCurvePath(
  presetOrPoints,
  { width = 220, height = 72, padding = 6, steps = 24 } = {},
) {
  const points =
    typeof presetOrPoints === 'string' ? CURVE_PRESETS[presetOrPoints]?.points : presetOrPoints;
  if (!points) {
    throw new Error(`Unknown curve preset "${presetOrPoints}".`);
  }
  const count = Math.max(2, Math.trunc(steps));
  const innerW = Math.max(1, width - padding * 2);
  const innerH = Math.max(1, height - padding * 2);
  const sampled = [];
  let minY = Infinity;
  let maxY = -Infinity;
  const commands = [];
  for (let i = 0; i <= count; i++) {
    const t = i / count;
    const pt = sampleCubicBezier(points, t);
    minY = Math.min(minY, pt.y);
    maxY = Math.max(maxY, pt.y);
    const sx = Number((padding + pt.x * innerW).toFixed(2));
    const sy = Number((padding + (1 - Math.max(0, Math.min(1, pt.y))) * innerH).toFixed(2));
    sampled.push({ t, x: pt.x, y: pt.y, sx, sy });
    commands.push(`${i === 0 ? 'M' : 'L'} ${sx} ${sy}`);
  }
  return {
    d: commands.join(' '),
    points: sampled,
    minY,
    maxY,
  };
}

export function matchesEffectObservation(report, context) {
  return Boolean(
    report &&
    context &&
    report.path === context.path &&
    report.document_id === context.documentId &&
    report.document_revision === context.revision &&
    report.validation_catalog === context.catalog,
  );
}

export class EffectsPanel {
  constructor({ root, api, context, createRenderer, publish, applyPostFx, onError }) {
    Object.assign(this, { root, api, context, createRenderer, publish, applyPostFx, onError });
    this.controls = Object.fromEntries(
      [...root.querySelectorAll('[data-effect]')].map((element) => [
        element.dataset.effect,
        element,
      ]),
    );
    this.epoch = 0;
    this.report = null;
    this.renderer = null;
    this.rendererPromise = null;
    this.authored = new Map();
    this.sourceObservation = null;
    this.importedTexture = null;
    this.lastPostFx = null;
    this.lastToneMapping = null;
    this.lastLutPreset = null;
    this.lastSky = null;
    this.lastShadowCascades = null;
    this.activeSkyPreset = null;
    this.activeCurvePreset = 'ease_in_out';
    this.controls.refresh.addEventListener('click', () => this.refresh().catch(onError));
    this.controls.emitter.addEventListener('change', () => this.select());
    for (const name of ['candidate', 'ticks', 'seed', 'burst'])
      this.controls[name].addEventListener('input', () => this.invalidate());
    this.controls.preview.addEventListener('click', () => this.preview().catch(onError));
    this.controls.step.addEventListener('click', () => {
      this.controls.ticks.value = Math.min(600, Number(this.controls.ticks.value) + 1);
      this.invalidate();
      this.preview().catch(onError);
    });
    this.controls.restart.addEventListener('click', () => {
      this.controls.ticks.value = 0;
      this.invalidate();
      this.preview().catch(onError);
    });
    this.controls.apply.addEventListener('click', () => this.apply().catch(onError));
    this.mountPostFxAndCurveControls();
  }

  mountPostFxAndCurveControls() {
    const fxSliderKeys = [
      'fxToneMapping',
      'fxLutPreset',
      'fxVignette',
      'fxChromatic',
      'fxGrain',
      'fxScanlines',
      'fxSharpen',
      'fxDither',
      'fxBloomKnee',
      'fxSsaoEnabled',
      'fxSsaoRadius',
      'fxSsaoIntensity',
      'fxFogFalloff',
      'fxFogSunScatter',
      'fxFogStart',
      'fxIblSpecular',
      'fxHemisphereAmbient',
      'fxSpecularAa',
      'fxContactShadow',
      'fxEdgeGlow',
    ];
    if (this.controls.fxToneMapping) {
      this.controls.fxToneMapping.innerHTML = '';
      for (const mode of Object.values(TONE_MAPPING_MODES)) {
        const option = this.root.ownerDocument?.createElement?.('option') ?? {
          value: mode.id,
          textContent: mode.label,
        };
        option.value = mode.id;
        option.textContent = mode.label;
        this.controls.fxToneMapping.append?.(option);
      }
      this.controls.fxToneMapping.value = DEFAULT_TONE_MAPPING;
    }
    if (this.controls.fxLutPreset) {
      this.controls.fxLutPreset.innerHTML = '';
      for (const preset of Object.values(LUT_PRESETS)) {
        const option = this.root.ownerDocument?.createElement?.('option') ?? {
          value: preset.id,
          textContent: preset.label,
        };
        option.value = preset.id;
        option.textContent = preset.label;
        this.controls.fxLutPreset.append?.(option);
      }
      this.controls.fxLutPreset.value = DEFAULT_LUT_PRESET;
    }
    for (const key of fxSliderKeys) {
      this.controls[key]?.addEventListener?.('input', () => this.updatePostFxReadout());
      this.controls[key]?.addEventListener?.('change', () => this.updatePostFxReadout());
    }
    const skyKeys = [
      'skyEnabled',
      'skyZenith',
      'skyHorizon',
      'skyGround',
      'skySunSize',
      'skySunIntensity',
      'fxSkyCloudCoverage',
      'fxSkyCloudDensity',
      'fxSkyCloudSpeed',
      'fxSkyStars',
      'shadowCascades',
      'shadowCascadeSplit',
      'shadowCascadeBlend',
    ];
    for (const key of skyKeys) {
      this.controls[key]?.addEventListener?.('input', () => this.updateSkyReadout());
      this.controls[key]?.addEventListener?.('change', () => this.updateSkyReadout());
    }
    const presetBindings = [
      ['skyPresetDaylight', 'daylight'],
      ['skyPresetGoldenHour', 'golden_hour'],
      ['skyPresetTwilight', 'twilight'],
      ['skyPresetOvercast', 'overcast'],
      ['skyPresetStarlitNight', 'starlit_night'],
    ];
    for (const [controlKey, presetId] of presetBindings) {
      this.controls[controlKey]?.addEventListener?.('click', () =>
        this.applySkyPresetControl(presetId),
      );
    }
    this.controls.fxReset?.addEventListener?.('click', () => {
      this.writeToneMappingControl(DEFAULT_TONE_MAPPING);
      this.writeLutPresetControl(DEFAULT_LUT_PRESET);
      this.writePostFxControls(POST_FX_DEFAULTS);
      this.writeSkyControls(SKY_DEFAULTS, SHADOW_CASCADE_DEFAULTS);
      this.activeSkyPreset = null;
    });
    this.controls.fxApply?.addEventListener?.('click', () =>
      this.commitPostFx().catch((error) => this.onError?.(error)),
    );
    if (this.controls.curvePreset) {
      this.controls.curvePreset.innerHTML = '';
      for (const preset of Object.values(CURVE_PRESETS)) {
        const option = this.root.ownerDocument?.createElement?.('option') ?? {
          value: preset.id,
          textContent: preset.label,
        };
        option.value = preset.id;
        option.textContent = preset.label;
        this.controls.curvePreset.append?.(option);
      }
      this.controls.curvePreset.value = this.activeCurvePreset;
      this.controls.curvePreset.addEventListener?.('change', () => {
        this.activeCurvePreset = this.controls.curvePreset.value || 'ease_in_out';
        this.renderCurvePreview();
      });
    }
    this.writeToneMappingControl(DEFAULT_TONE_MAPPING);
    this.writeLutPresetControl(DEFAULT_LUT_PRESET);
    this.writePostFxControls(POST_FX_DEFAULTS);
    this.writeSkyControls(SKY_DEFAULTS, SHADOW_CASCADE_DEFAULTS);
    this.renderCurvePreview();
  }

  writeToneMappingControl(mode = DEFAULT_TONE_MAPPING) {
    const safe = readToneMapping({ post: { tone_mapping: mode } });
    if (this.controls.fxToneMapping) {
      this.controls.fxToneMapping.value = safe;
    }
  }

  readToneMappingControl() {
    const raw = this.controls.fxToneMapping?.value;
    return readToneMapping({ post: { tone_mapping: raw } });
  }

  writeLutPresetControl(preset = DEFAULT_LUT_PRESET) {
    const safe = readLutPreset({ post: { lut_preset: preset } });
    if (this.controls.fxLutPreset) {
      this.controls.fxLutPreset.value = safe;
    }
  }

  readLutPresetControl() {
    const raw = this.controls.fxLutPreset?.value;
    return readLutPreset({ post: { lut_preset: raw } });
  }

  hasSkyControls() {
    return Boolean(
      this.controls.skyEnabled ||
      this.controls.skyZenith ||
      this.controls.skySunSize ||
      this.controls.fxSkyCloudCoverage ||
      this.controls.fxSkyCloudDensity ||
      this.controls.fxSkyCloudSpeed ||
      this.controls.fxSkyStars ||
      this.controls.shadowCascades,
    );
  }

  writeSkyControls(skyValues = SKY_DEFAULTS, cascadeValues = SHADOW_CASCADE_DEFAULTS) {
    const sky = readSkySettings({ environment: { sky: skyValues } });
    const cascades = readShadowCascadeSettings({ environment: { shadow: cascadeValues } });
    if (this.controls.skyEnabled) this.controls.skyEnabled.checked = Boolean(sky.enabled);
    if (this.controls.skyZenith) {
      this.controls.skyZenith.value = linearRgbToHex(sky.zenith_color);
    }
    if (this.controls.skyHorizon) {
      this.controls.skyHorizon.value = linearRgbToHex(sky.horizon_color);
    }
    if (this.controls.skyGround) {
      this.controls.skyGround.value = linearRgbToHex(sky.ground_color);
    }
    if (this.controls.skySunSize) {
      this.controls.skySunSize.value = String(sky.sun_disc_size);
    }
    if (this.controls.skySunIntensity) {
      this.controls.skySunIntensity.value = String(sky.sun_disc_intensity);
    }
    if (this.controls.fxSkyCloudCoverage) {
      this.controls.fxSkyCloudCoverage.value = String(sky.cloud_coverage);
    }
    if (this.controls.fxSkyCloudCoverageVal) {
      this.controls.fxSkyCloudCoverageVal.textContent = sky.cloud_coverage.toFixed(2);
    }
    if (this.controls.fxSkyCloudDensity) {
      this.controls.fxSkyCloudDensity.value = String(sky.cloud_density);
    }
    if (this.controls.fxSkyCloudDensityVal) {
      this.controls.fxSkyCloudDensityVal.textContent = sky.cloud_density.toFixed(2);
    }
    if (this.controls.fxSkyCloudSpeed) {
      this.controls.fxSkyCloudSpeed.value = String(sky.cloud_speed);
    }
    if (this.controls.fxSkyCloudSpeedVal) {
      this.controls.fxSkyCloudSpeedVal.textContent = sky.cloud_speed.toFixed(2);
    }
    if (this.controls.fxSkyStars) {
      this.controls.fxSkyStars.value = String(sky.star_intensity);
    }
    if (this.controls.fxSkyStarsVal) {
      this.controls.fxSkyStarsVal.textContent = sky.star_intensity.toFixed(1);
    }
    if (this.controls.shadowCascades) {
      this.controls.shadowCascades.value = String(cascades.cascades);
    }
    if (this.controls.shadowCascadeSplit) {
      this.controls.shadowCascadeSplit.value = String(cascades.cascade_split);
    }
    if (this.controls.shadowCascadeBlend) {
      this.controls.shadowCascadeBlend.value = String(cascades.cascade_blend);
    }
    this.updateSkyReadout();
  }

  readSkyControls() {
    return {
      sky: readSkySettings({
        environment: {
          sky: {
            enabled: Boolean(this.controls.skyEnabled?.checked ?? SKY_DEFAULTS.enabled),
            zenith_color: this.controls.skyZenith?.value
              ? hexToLinearRgb(this.controls.skyZenith.value, SKY_DEFAULTS.zenith_color)
              : [...SKY_DEFAULTS.zenith_color],
            horizon_color: this.controls.skyHorizon?.value
              ? hexToLinearRgb(this.controls.skyHorizon.value, SKY_DEFAULTS.horizon_color)
              : [...SKY_DEFAULTS.horizon_color],
            ground_color: this.controls.skyGround?.value
              ? hexToLinearRgb(this.controls.skyGround.value, SKY_DEFAULTS.ground_color)
              : [...SKY_DEFAULTS.ground_color],
            sun_disc_size: Number(this.controls.skySunSize?.value ?? SKY_DEFAULTS.sun_disc_size),
            sun_disc_intensity: Number(
              this.controls.skySunIntensity?.value ?? SKY_DEFAULTS.sun_disc_intensity,
            ),
            cloud_coverage: Number(
              this.controls.fxSkyCloudCoverage?.value ?? SKY_DEFAULTS.cloud_coverage,
            ),
            cloud_density: Number(
              this.controls.fxSkyCloudDensity?.value ?? SKY_DEFAULTS.cloud_density,
            ),
            cloud_speed: Number(this.controls.fxSkyCloudSpeed?.value ?? SKY_DEFAULTS.cloud_speed),
            star_intensity: Number(this.controls.fxSkyStars?.value ?? SKY_DEFAULTS.star_intensity),
          },
        },
      }),
      shadow_cascades: readShadowCascadeSettings({
        environment: {
          shadow: {
            cascades: Number(
              this.controls.shadowCascades?.value ?? SHADOW_CASCADE_DEFAULTS.cascades,
            ),
            cascade_split: Number(
              this.controls.shadowCascadeSplit?.value ?? SHADOW_CASCADE_DEFAULTS.cascade_split,
            ),
            cascade_blend: Number(
              this.controls.shadowCascadeBlend?.value ?? SHADOW_CASCADE_DEFAULTS.cascade_blend,
            ),
          },
        },
      }),
    };
  }

  applySkyPresetControl(presetId) {
    const preset = SKY_PRESETS[presetId];
    if (!preset) {
      throw new Error(`Unknown sky preset "${presetId}".`);
    }
    this.activeSkyPreset = preset.id;
    const { shadow_cascades } = this.readSkyControls();
    this.writeSkyControls(preset, shadow_cascades);
    if (this.controls.skyStatus) {
      this.controls.skyStatus.textContent = `Sky preset: ${preset.label} · sun ${preset.sun_disc_size.toFixed(1)}° (${preset.sun_disc_intensity.toFixed(1)}x) · ${shadow_cascades.cascades}x shadow cascade`;
    }
    return preset;
  }

  updateSkyReadout() {
    const { sky, shadow_cascades } = this.readSkyControls();
    if (this.controls.fxSkyCloudCoverageVal) {
      this.controls.fxSkyCloudCoverageVal.textContent = sky.cloud_coverage.toFixed(2);
    }
    if (this.controls.fxSkyCloudDensityVal) {
      this.controls.fxSkyCloudDensityVal.textContent = sky.cloud_density.toFixed(2);
    }
    if (this.controls.fxSkyCloudSpeedVal) {
      this.controls.fxSkyCloudSpeedVal.textContent = sky.cloud_speed.toFixed(2);
    }
    if (this.controls.fxSkyStarsVal) {
      this.controls.fxSkyStarsVal.textContent = sky.star_intensity.toFixed(1);
    }
    if (this.controls.skyStatus) {
      const cloudNote =
        sky.cloud_coverage > 0
          ? ` · clouds ${(sky.cloud_coverage * 100).toFixed(0)}% @ ${sky.cloud_density.toFixed(2)}x`
          : '';
      const starNote = sky.star_intensity > 0 ? ` · stars ${sky.star_intensity.toFixed(1)}x` : '';
      const skyLabel = sky.enabled
        ? `Sky ON (${linearRgbToHex(sky.zenith_color)} → ${linearRgbToHex(sky.horizon_color)}) · sun ${sky.sun_disc_size.toFixed(1)}° @ ${sky.sun_disc_intensity.toFixed(1)}x${cloudNote}${starNote}`
        : 'Sky OFF';
      const csmLabel =
        shadow_cascades.cascades > 1
          ? `CSM 2x (split ${shadow_cascades.cascade_split.toFixed(2)}, blend ${shadow_cascades.cascade_blend.toFixed(2)})`
          : 'Shadow 1x';
      this.controls.skyStatus.textContent = `${skyLabel} · ${csmLabel}`;
    }
    return { sky, shadow_cascades };
  }

  writePostFxControls(values) {
    const normalized = validatePostFxValues(values).normalized;
    if (this.controls.fxVignette) this.controls.fxVignette.value = String(normalized.vignette);
    if (this.controls.fxChromatic) {
      this.controls.fxChromatic.value = String(normalized.chromatic_aberration);
    }
    if (this.controls.fxGrain) this.controls.fxGrain.value = String(normalized.film_grain);
    if (this.controls.fxScanlines) {
      this.controls.fxScanlines.value = String(normalized.crt_scanlines);
    }
    if (this.controls.fxSharpen) {
      this.controls.fxSharpen.value = String(normalized.sharpen);
    }
    if (this.controls.fxSharpenVal) {
      this.controls.fxSharpenVal.textContent = normalized.sharpen.toFixed(2);
    }
    if (this.controls.fxDither) {
      this.controls.fxDither.checked = Boolean(normalized.dither);
    }
    if (this.controls.fxBloomKnee) {
      this.controls.fxBloomKnee.value = String(normalized.bloomKnee);
    }
    if (this.controls.fxBloomKneeVal) {
      this.controls.fxBloomKneeVal.textContent = normalized.bloomKnee.toFixed(2);
    }
    if (this.controls.fxSsaoEnabled) {
      this.controls.fxSsaoEnabled.checked = Boolean(normalized.ssao.enabled);
    }
    if (this.controls.fxSsaoRadius) {
      this.controls.fxSsaoRadius.value = String(normalized.ssao.radius);
    }
    if (this.controls.fxSsaoIntensity) {
      this.controls.fxSsaoIntensity.value = String(normalized.ssao.intensity);
    }
    if (this.controls.fxFogFalloff) {
      this.controls.fxFogFalloff.value = String(normalized.fog.height_falloff);
    }
    if (this.controls.fxFogSunScatter) {
      this.controls.fxFogSunScatter.value = String(normalized.fog.sun_scatter);
    }
    if (this.controls.fxFogStart) {
      this.controls.fxFogStart.value = String(normalized.fog.start_distance);
    }
    if (this.controls.fxFogStartVal) {
      this.controls.fxFogStartVal.textContent = normalized.fog.start_distance.toFixed(0);
    }
    if (this.controls.fxIblSpecular) {
      this.controls.fxIblSpecular.value = String(normalized.ibl_specular);
    }
    if (this.controls.fxHemisphereAmbient) {
      this.controls.fxHemisphereAmbient.value = String(normalized.hemisphere_ambient);
    }
    if (this.controls.fxHemisphereAmbientVal) {
      this.controls.fxHemisphereAmbientVal.textContent = normalized.hemisphere_ambient.toFixed(2);
    }
    if (this.controls.fxSpecularAa) {
      this.controls.fxSpecularAa.value = String(normalized.specular_aa);
    }
    if (this.controls.fxSpecularAaVal) {
      this.controls.fxSpecularAaVal.textContent = normalized.specular_aa.toFixed(2);
    }
    if (this.controls.fxContactShadow) {
      this.controls.fxContactShadow.value = String(normalized.contact_shadow);
    }
    if (this.controls.fxContactShadowVal) {
      this.controls.fxContactShadowVal.textContent = normalized.contact_shadow.toFixed(2);
    }
    if (this.controls.fxEdgeGlow) {
      this.controls.fxEdgeGlow.value = String(normalized.edge_glow);
    }
    if (this.controls.fxEdgeGlowVal) {
      this.controls.fxEdgeGlowVal.textContent = normalized.edge_glow.toFixed(2);
    }
    this.updatePostFxReadout();
  }

  readPostFxControls() {
    return {
      vignette: Number(this.controls.fxVignette?.value ?? POST_FX_DEFAULTS.vignette),
      chromatic_aberration: Number(
        this.controls.fxChromatic?.value ?? POST_FX_DEFAULTS.chromatic_aberration,
      ),
      film_grain: Number(this.controls.fxGrain?.value ?? POST_FX_DEFAULTS.film_grain),
      crt_scanlines: Number(this.controls.fxScanlines?.value ?? POST_FX_DEFAULTS.crt_scanlines),
      sharpen: Number(this.controls.fxSharpen?.value ?? POST_FX_DEFAULTS.sharpen),
      dither: Boolean(this.controls.fxDither?.checked ?? POST_FX_DEFAULTS.dither),
      bloomKnee: Number(this.controls.fxBloomKnee?.value ?? POST_FX_DEFAULTS.bloomKnee),
      ssao: {
        enabled: Boolean(this.controls.fxSsaoEnabled?.checked ?? POST_FX_DEFAULTS.ssao.enabled),
        radius: Number(this.controls.fxSsaoRadius?.value ?? POST_FX_DEFAULTS.ssao.radius),
        bias: POST_FX_DEFAULTS.ssao.bias,
        intensity: Number(this.controls.fxSsaoIntensity?.value ?? POST_FX_DEFAULTS.ssao.intensity),
      },
      fog: {
        height_falloff: Number(
          this.controls.fxFogFalloff?.value ?? POST_FX_DEFAULTS.fog.height_falloff,
        ),
        base_height: POST_FX_DEFAULTS.fog.base_height,
        sun_scatter: Number(
          this.controls.fxFogSunScatter?.value ?? POST_FX_DEFAULTS.fog.sun_scatter,
        ),
        start_distance: Number(
          this.controls.fxFogStart?.value ?? POST_FX_DEFAULTS.fog.start_distance,
        ),
      },
      ibl_specular: Number(this.controls.fxIblSpecular?.value ?? POST_FX_DEFAULTS.ibl_specular),
      hemisphere_ambient: Number(
        this.controls.fxHemisphereAmbient?.value ?? POST_FX_DEFAULTS.hemisphere_ambient,
      ),
      specular_aa: Number(this.controls.fxSpecularAa?.value ?? POST_FX_DEFAULTS.specular_aa),
      contact_shadow: Number(
        this.controls.fxContactShadow?.value ?? POST_FX_DEFAULTS.contact_shadow,
      ),
      edge_glow: Number(this.controls.fxEdgeGlow?.value ?? POST_FX_DEFAULTS.edge_glow),
      pcf_radius: POST_FX_DEFAULTS.pcf_radius,
    };
  }

  updatePostFxReadout() {
    const validation = validatePostFxValues(this.readPostFxControls());
    const { normalized } = validation;
    const tonePrefix = this.controls.fxToneMapping
      ? `Tone ${this.readToneMappingControl().toUpperCase()} · `
      : '';
    const lutPrefix =
      this.controls.fxLutPreset && this.readLutPresetControl() !== DEFAULT_LUT_PRESET
        ? `LUT ${this.readLutPresetControl()} · `
        : '';
    if (this.controls.fxSharpenVal && Number.isFinite(normalized.sharpen)) {
      this.controls.fxSharpenVal.textContent = normalized.sharpen.toFixed(2);
    }
    if (this.controls.fxBloomKneeVal && Number.isFinite(normalized.bloomKnee)) {
      this.controls.fxBloomKneeVal.textContent = normalized.bloomKnee.toFixed(2);
    }
    if (this.controls.fxFogStartVal && Number.isFinite(normalized.fog.start_distance)) {
      this.controls.fxFogStartVal.textContent = normalized.fog.start_distance.toFixed(0);
    }
    if (this.controls.fxHemisphereAmbientVal && Number.isFinite(normalized.hemisphere_ambient)) {
      this.controls.fxHemisphereAmbientVal.textContent = normalized.hemisphere_ambient.toFixed(2);
    }
    if (this.controls.fxSpecularAaVal && Number.isFinite(normalized.specular_aa)) {
      this.controls.fxSpecularAaVal.textContent = normalized.specular_aa.toFixed(2);
    }
    if (this.controls.fxContactShadowVal && Number.isFinite(normalized.contact_shadow)) {
      this.controls.fxContactShadowVal.textContent = normalized.contact_shadow.toFixed(2);
    }
    if (this.controls.fxEdgeGlowVal && Number.isFinite(normalized.edge_glow)) {
      this.controls.fxEdgeGlowVal.textContent = normalized.edge_glow.toFixed(2);
    }
    if (this.controls.fxStatus) {
      this.controls.fxStatus.textContent = validation.ok
        ? `${tonePrefix}${lutPrefix}Vignette ${normalized.vignette.toFixed(2)} · CA ${normalized.chromatic_aberration.toFixed(2)} · Grain ${normalized.film_grain.toFixed(2)} · CRT ${normalized.crt_scanlines.toFixed(2)} · Sharpen ${normalized.sharpen.toFixed(2)} · Bloom Knee ${normalized.bloomKnee.toFixed(2)} · Dither ${normalized.dither ? 'on' : 'off'} · SSAO ${normalized.ssao.enabled ? `${normalized.ssao.radius.toFixed(2)}/${normalized.ssao.intensity.toFixed(2)}` : 'off'} · Height Fog ${normalized.fog.height_falloff.toFixed(2)} · Sun Scatter ${normalized.fog.sun_scatter.toFixed(2)} · Fog Start ${normalized.fog.start_distance.toFixed(0)} · IBL ${normalized.ibl_specular.toFixed(2)} · Hemi GI ${normalized.hemisphere_ambient.toFixed(2)} · Spec AA ${normalized.specular_aa.toFixed(2)} · Contact ${normalized.contact_shadow.toFixed(2)} · Edge Glow ${normalized.edge_glow.toFixed(2)}`
        : validation.errors[0];
    }
    if (this.controls.fxApply) {
      this.controls.fxApply.disabled = !validation.ok;
    }
    return validation;
  }

  syncPostFxFromScene(scene, preferredEntityId = null) {
    if (!scene?.entities) return;
    const entities = Object.entries(scene.entities);
    const match =
      (preferredEntityId &&
      scene.entities[preferredEntityId]?.components?.[RENDER_PIPELINE_COMPONENT]
        ? [preferredEntityId, scene.entities[preferredEntityId]]
        : null) ??
      entities.find(([, entity]) => entity?.components?.[RENDER_PIPELINE_COMPONENT]) ??
      null;
    if (match) {
      const pipeline = match[1].components[RENDER_PIPELINE_COMPONENT];
      this.writeToneMappingControl(readToneMapping(pipeline));
      this.writeLutPresetControl(readLutPreset(pipeline));
      this.writePostFxControls(readPostFx(pipeline));
      this.writeSkyControls(readSkySettings(pipeline), readShadowCascadeSettings(pipeline));
    }
  }

  async commitPostFx() {
    if (typeof this.applyPostFx !== 'function') {
      throw new Error('Post-FX commit handler is not configured.');
    }
    const values = this.readPostFxControls();
    const validation = validatePostFxValues(values);
    if (!validation.ok) {
      throw new Error(validation.errors[0]);
    }
    const payload = { ...validation.normalized };
    if (this.controls.fxToneMapping) {
      const toneMapping = this.readToneMappingControl();
      payload.tone_mapping = toneMapping;
      this.lastToneMapping = toneMapping;
    }
    if (this.controls.fxLutPreset) {
      const lutPreset = this.readLutPresetControl();
      payload.lut_preset = lutPreset;
      this.lastLutPreset = lutPreset;
    }
    if (this.hasSkyControls()) {
      const { sky, shadow_cascades } = this.readSkyControls();
      payload.sky = sky;
      payload.shadow_cascades = shadow_cascades;
      this.lastSky = sky;
      this.lastShadowCascades = shadow_cascades;
    }
    const result = await this.applyPostFx(payload);
    this.lastPostFx = payload;
    if (this.controls.fxStatus) {
      this.controls.fxStatus.textContent = `Applied ${RENDER_PIPELINE_COMPONENT} Post-FX, Sky & 3D Atmosphere.`;
    }
    return result;
  }

  renderCurvePreview() {
    const presetId = this.controls.curvePreset?.value || this.activeCurvePreset || 'ease_in_out';
    const preset = CURVE_PRESETS[presetId] ?? CURVE_PRESETS.ease_in_out;
    this.activeCurvePreset = preset.id;
    const pathData = renderCurvePath(preset.id);
    if (this.controls.curvePath) {
      this.controls.curvePath.setAttribute?.('d', pathData.d);
    }
    const mid = sampleCurvePreset(preset.id, 0.5);
    if (this.controls.curveReadout) {
      this.controls.curveReadout.textContent = `${preset.label} · f(0)=${sampleCurvePreset(preset.id, 0).y.toFixed(2)} · f(0.5)=${mid.y.toFixed(2)} · f(1)=${sampleCurvePreset(preset.id, 1).y.toFixed(2)}`;
    }
    const ctx = this.controls.curveCanvas?.getContext?.('2d');
    if (ctx) {
      const width = this.controls.curveCanvas.width || 220;
      const height = this.controls.curveCanvas.height || 72;
      ctx.clearRect?.(0, 0, width, height);
      ctx.strokeStyle = 'rgba(148, 163, 184, 0.25)';
      ctx.lineWidth = 1;
      ctx.strokeRect?.(6, 6, width - 12, height - 12);
      ctx.strokeStyle = '#38bdf8';
      ctx.lineWidth = 2;
      ctx.beginPath?.();
      pathData.points.forEach((pt, index) => {
        if (index === 0) ctx.moveTo?.(pt.sx, pt.sy);
        else ctx.lineTo?.(pt.sx, pt.sy);
      });
      ctx.stroke?.();
    }
    return pathData;
  }

  invalidate() {
    this.epoch++;
    this.report = null;
    this.controls.apply.disabled = true;
  }

  async refresh() {
    this.invalidate();
    const epoch = this.epoch,
      context = this.context();
    if (!context.connected) throw new Error('Effect preview requires the project service.');
    this.controls.status.textContent = 'Reading authored emitters…';
    const report = await this.api('/api/effects', { action: 'inspect', scene: context.path });
    if (epoch !== this.epoch) return;
    if (!matchesEffectObservation(report, this.context())) {
      this.controls.status.textContent =
        'The scene changed. Refresh emitters to use its new revision.';
      return;
    }
    this.sourceObservation = report;
    this.authored = new Map(report.emitters.map((emitter) => [emitter.id, emitter]));
    this.controls.emitter.replaceChildren(
      ...report.emitters.map((emitter) => {
        const option = this.root.ownerDocument.createElement('option');
        option.value = emitter.id;
        option.textContent = emitter.label;
        return option;
      }),
    );
    if (this.authored.has(context.selected)) this.controls.emitter.value = context.selected;
    this.select();
  }

  select() {
    this.invalidate();
    const source = this.authored.get(this.controls.emitter.value);
    this.controls.candidate.value = source ? JSON.stringify(source.component, null, 2) : '';
    this.controls.seed.value = source?.component.seed ?? 1;
    this.controls.burst.value = source?.component.burst || 32;
    this.controls.status.textContent = source
      ? 'Edit a candidate, then preview it. Seed and burst controls affect only this preview.'
      : 'No emitters in this scene. Add engine.particle_emitter@1 in the inspector.';
    this.controls.preview.disabled = !source;
    this.controls.step.disabled = !source;
    this.controls.restart.disabled = !source;
  }

  async preview() {
    this.invalidate();
    const epoch = this.epoch,
      context = this.context();
    if (!matchesEffectObservation(this.sourceObservation, context)) {
      throw new Error(
        'The candidate belongs to an older scene observation. Refresh emitters and reconsider the edit.',
      );
    }
    const emitter = this.controls.emitter.value;
    const request = {
      action: 'preview',
      document_revision: this.sourceObservation.document_revision,
      validation_catalog: this.sourceObservation.validation_catalog,
      scene: context.path,
      emitter,
      ticks: Number(this.controls.ticks.value),
      seed: Number(this.controls.seed.value),
      burst: Number(this.controls.burst.value),
      candidate: JSON.parse(this.controls.candidate.value),
    };
    this.controls.status.textContent = 'Running an isolated fixed-tick preview…';
    const report = await this.api('/api/effects', request);
    if (epoch !== this.epoch) return;
    if (!matchesEffectObservation(report, this.context())) {
      this.controls.status.textContent =
        'The scene changed during preview. Refresh before applying.';
      return;
    }
    this.rendererPromise ||= this.createRenderer(this.controls.canvas);
    const renderer = await this.rendererPromise;
    if (epoch !== this.epoch) return;
    this.renderer = renderer;
    const source = report.preview.scene.entities[emitter].components[EMITTER];
    if (source.texture && source.texture.asset !== this.importedTexture) {
      const id = source.texture.asset;
      const bytes = await loadAssetBytes(id, `/assets/${id}`);
      if (epoch !== this.epoch) return;
      renderer.retain_render_assets(JSON.stringify({ meshes: [], textures: [] }));
      this.importedTexture = null;
      renderer.import_texture(id, new Uint8Array(bytes));
      this.importedTexture = id;
    }
    if (!source.texture) {
      renderer.retain_render_assets(JSON.stringify({ meshes: [], textures: [] }));
      this.importedTexture = null;
    }
    if (!matchesEffectObservation(report, this.context())) return;
    renderer.set_grid(false);
    renderer.set_projection(source.dimension === 'xy' ? '2d' : 'perspective');
    const instances = report.preview.instances;
    const min = [Infinity, Infinity, Infinity],
      max = [-Infinity, -Infinity, -Infinity];
    for (const particle of instances)
      for (let axis = 0; axis < 3; axis++) {
        min[axis] = Math.min(min[axis], particle.position[axis] - particle.size / 2);
        max[axis] = Math.max(max[axis], particle.position[axis] + particle.size / 2);
      }
    // The empty frame has no particle bounds. Use a neutral preview volume.
    renderer.resize(
      this.controls.canvas.clientWidth || 320,
      this.controls.canvas.clientHeight || 180,
    );
    renderer.frame_bounds(
      JSON.stringify(instances.length ? min : [-1, -1, -1]),
      JSON.stringify(instances.length ? max : [1, 1, 1]),
    );
    renderer.draw_particles_preview_json(JSON.stringify(instances));
    this.report = report;
    this.controls.apply.disabled = false;
    const stats = report.preview.state;
    this.controls.status.textContent = `Tick ${report.preview.ticks} · ${instances.length}/${source.capacity} live · peak ${report.preview.peak_live} · emitted ${stats.emitted} · dropped ${stats.dropped} · expired ${stats.expired}`;
  }

  async apply() {
    const report = this.report;
    if (!matchesEffectObservation(report, this.context())) {
      this.invalidate();
      throw new Error('Effect preview is stale. Refresh and preview again before applying.');
    }
    await this.publish(report);
    await this.refresh();
  }

  observation() {
    return {
      report: this.report,
      can_apply: Boolean(this.report && matchesEffectObservation(this.report, this.context())),
      renderer: this.renderer ? JSON.parse(this.renderer.capabilities_json()) : null,
      post_fx: this.lastPostFx,
      tone_mapping: this.lastToneMapping,
      lut_preset: this.lastLutPreset,
      sky: this.lastSky,
      shadow_cascades: this.lastShadowCascades,
      sky_preset: this.activeSkyPreset,
      curve: this.activeCurvePreset,
    };
  }
}
