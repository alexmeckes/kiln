export const SCRIPT_COMPONENT = 'engine.script@1';

export const SCRIPT_LIMITS = Object.freeze({
  maxSourceBytes: 16_384,
  minFuel: 64,
  maxFuel: 16_384,
  defaultFuel: 4_096,
  maxParams: 32,
  maxParamStringBytes: 1_024,
  maxCallDepth: 32,
});

const textEncoder = new TextEncoder();

export const SCRIPT_PRESETS = Object.freeze([
  Object.freeze({
    id: 'orbiting_turret',
    label: 'Orbiting Turret',
    summary: 'Orbits smoothly around an anchor and fires timed bursts.',
    fuel_limit: 2048,
    params: Object.freeze({
      radius: 3.5,
      speed: 1.6,
      fire_interval: 30,
      anchor: Object.freeze([0, 1.5, 0]),
    }),
    source: [
      '// Orbiting Turret — deterministic circular motion + periodic burst signal',
      'let angle = get_var("angle", 0.0) + get_param("speed", 1.6) * dt();',
      'set_var("angle", angle);',
      'let anchor = get_param("anchor", vec3(0.0, 1.5, 0.0));',
      'let r = get_param("radius", 3.5);',
      'let x = anchor.x + cos(angle) * r;',
      'let z = anchor.z + sin(angle) * r;',
      'set_pos(x, anchor.y, z);',
      'let cd = get_var("cooldown", 0) + 1;',
      'let interval = get_param("fire_interval", 30);',
      'if cd >= interval {',
      '  set_var("cooldown", 0);',
      '  emit_signal("turret_fire");',
      '  emit_event("turret_shot", vec2(x, z));',
      '} else {',
      '  set_var("cooldown", cd);',
      '}',
    ].join('\n'),
  }),
  Object.freeze({
    id: 'boss_wave_director',
    label: 'Boss Wave Director',
    summary: 'Escalates timed enemy waves and triggers an enrage phase.',
    fuel_limit: 4096,
    params: Object.freeze({
      wave_interval: 180,
      max_waves: 5,
      enrage_tick: 720,
    }),
    source: [
      '// Boss Wave Director — deterministic encounter pacing via globals & signals',
      'let t = tick();',
      'let wave = get_var("wave", 0);',
      'let max_waves = get_param("max_waves", 5);',
      'let interval = get_param("wave_interval", 180);',
      'if wave < max_waves && t >= (wave + 1) * interval {',
      '  let next_wave = wave + 1;',
      '  set_var("wave", next_wave);',
      '  set_global("active_wave", next_wave);',
      '  emit_signal("spawn_wave");',
      '  emit_event("wave_started", next_wave);',
      '}',
      'let enraged = get_var("enraged", false);',
      'if !enraged && t >= get_param("enrage_tick", 720) {',
      '  set_var("enraged", true);',
      '  emit_signal("boss_enrage");',
      '  emit_event("boss_phase", 2);',
      '}',
    ].join('\n'),
  }),
  Object.freeze({
    id: 'dash_stamina',
    label: 'Dash + Stamina',
    summary: 'Action-driven burst dash with deterministic stamina regen.',
    fuel_limit: 2048,
    params: Object.freeze({
      dash_distance: 2.25,
      dash_cost: 35.0,
      regen_rate: 18.0,
      max_stamina: 100.0,
    }),
    source: [
      '// Dash + Stamina — reads named actions and persists stamina in entity_vars',
      'let max_stamina = get_param("max_stamina", 100.0);',
      'let stamina = get_var("stamina", max_stamina);',
      'let cost = get_param("dash_cost", 35.0);',
      'let regen = get_param("regen_rate", 18.0) * dt();',
      'let mx = action_value("move_x");',
      'let my = action_value("move_y");',
      'if action_pressed("dash") && stamina >= cost {',
      '  let dir = normalize(vec2(mx, my));',
      '  let dist = get_param("dash_distance", 2.25);',
      '  translate(dir.x * dist, 0.0, dir.y * dist);',
      '  stamina = clamp(stamina - cost, 0.0, max_stamina);',
      '  emit_event("dash_burst", stamina);',
      '} else {',
      '  stamina = clamp(stamina + regen, 0.0, max_stamina);',
      '}',
      'set_var("stamina", stamina);',
    ].join('\n'),
  }),
  Object.freeze({
    id: 'patrol_guard',
    label: 'Patrol Guard',
    summary: 'Sweeps between X waypoints and speeds up on alert signals.',
    fuel_limit: 2048,
    params: Object.freeze({
      min_x: -4.0,
      max_x: 4.0,
      patrol_speed: 2.0,
      alert_multiplier: 1.75,
    }),
    source: [
      '// Patrol Guard — bounded horizontal patrol reacting to "alert" signals',
      'let pos = get_pos();',
      'let dir = get_var("dir", 1.0);',
      'let speed = get_param("patrol_speed", 2.0);',
      'if has_signal("alert") {',
      '  speed = speed * get_param("alert_multiplier", 1.75);',
      '  emit_event("guard_alert", pos.x);',
      '}',
      'let step = dir * speed * dt();',
      'let next_x = pos.x + step;',
      'if next_x >= get_param("max_x", 4.0) {',
      '  dir = -1.0;',
      '} else if next_x <= get_param("min_x", -4.0) {',
      '  dir = 1.0;',
      '}',
      'set_var("dir", dir);',
      'translate(step, 0.0, 0.0);',
    ].join('\n'),
  }),
]);

export const SCRIPT_SNIPPETS = Object.freeze([
  Object.freeze({
    id: 'nearest_target_chase',
    label: 'Seek Nearest Target (VM v2)',
    summary:
      'Finds nearest enemy by prefix, computes distance, rotates toward it, and plays an alert cue.',
    source: [
      '// Seek Nearest Target — Wave 22 Script VM v2 world & audio builtins',
      'let self_id = entity_id();',
      'let target = find_nearest_entity("enemy", 18.0);',
      'if target != null {',
      '  let d = distance(self_id, target);',
      '  let target_pos = get_entity_pos(target);',
      '  let pos = get_pos();',
      '  if d != null && d > 1.5 {',
      '    let dx = target_pos.x - pos.x;',
      '    let dz = target_pos.z - pos.z;',
      '    let inv = 1.0 / d;',
      '    set_entity_pos(self_id, pos.x + dx * inv * dt() * 4.0, pos.y, pos.z + dz * inv * dt() * 4.0);',
      '    set_rotation(get_rotation() + 0.5 * dt());',
      '  } else {',
      '    play_cue("alert_ping");',
      '    emit_signal("target_locked");',
      '  }',
      '}',
    ].join('\n'),
  }),
  Object.freeze({
    id: 'deterministic_loot_roll',
    label: 'Deterministic Loot & Spin (VM v2)',
    summary:
      'Uses SplitMix64 rand_f32/rand_range, Euler rotation, scale pulse, and audio cue playback.',
    source: [
      '// Deterministic Loot & Spin — bit-exact SplitMix64 RNG + Euler rotation + audio cue',
      'let t = tick();',
      'set_rotation_euler(0.0, t * dt() * 1.8, sin(t * 0.1) * 0.15);',
      'let s = 1.0 + sin(t * 0.15) * 0.08;',
      'set_scale(s, s, s);',
      'if has_signal("open_chest") {',
      '  let roll = rand_f32(42);',
      '  let gold = rand_range(42, 10.0, 50.0);',
      '  if roll > 0.75 {',
      '    play_cue("rare_drop");',
      '    emit_event("loot_rare", gold);',
      '  } else {',
      '    play_cue("coin_pickup");',
      '    emit_event("loot_common", gold);',
      '  }',
      '}',
    ].join('\n'),
  }),
  Object.freeze({
    id: 'sentinel_beacon_relay',
    label: 'Sentinel Beacon Relay (VM v2)',
    summary:
      'Checks distance to a named beacon entity, pulses scale, and fires audio + signal events.',
    source: [
      '// Sentinel Beacon Relay — cross-entity position query + audio cue',
      'let beacon = find_nearest_entity("beacon", 24.0);',
      'if beacon != null {',
      '  let bpos = get_entity_pos(beacon);',
      '  let d = distance(get_pos(), bpos);',
      '  let base = get_scale();',
      '  if d < 6.0 {',
      '    set_scale(base.x, 1.25, base.z);',
      '    play_cue("beacon_hum");',
      '    emit_signal("beacon_in_range");',
      '    emit_event("beacon_distance", d);',
      '  }',
      '}',
    ].join('\n'),
  }),
  Object.freeze({
    id: 'label_pursuit_guard',
    label: 'Label Pursuit Guard (VM v5)',
    summary:
      'Locates a target by authored label, faces it with look_at, pursues with move_toward_entity, and reads shared defaults via get_var_or.',
    source: [
      '// Label Pursuit Guard — Wave 27 Script VM v5 label lookup & pursuit builtins',
      'let target = find_entity_by_label("Player");',
      'let speed = get_var_or("guard_speed", 3.5);',
      'if target != null {',
      '  let d = distance_to(target);',
      '  let tpos = get_entity_pos(target);',
      '  if tpos != null {',
      '    look_at(tpos.x, tpos.y, tpos.z);',
      '  }',
      '  if d >= 0.0 && d <= 20.0 {',
      '    let arrived = move_toward_entity(target, speed * dt());',
      '    if arrived {',
      '      play_cue("guard_lock");',
      '      emit_signal("guard_caught");',
      '      emit_event("pursuit_arrived", get_label(target));',
      '    }',
      '  }',
      '}',
    ].join('\n'),
  }),
  Object.freeze({
    id: 'visual_ray_beacon',
    label: 'Visual Ray & HUD Beacon (VM v12)',
    summary:
      'Casts an analytical 3D ray against a sphere, pulses emissive/color feedback, updates HUD text, and fires an audio cue.',
    source: [
      '// Visual Ray & HUD Beacon — Wave 46 Script VM v12 visual, HUD & analytical ray builtins',
      'let pos = get_pos();',
      'let hit = ray_hits_sphere(pos.x, pos.y, pos.z, 0.0, 0.0, -1.0, 0.0, 1.0, -6.0, 1.5);',
      'let hit2d = ray_hits_aabb_2d(pos.x, pos.z, 0.0, -1.0, -2.0, -8.0, 2.0, -4.0);',
      'if hit >= 0.0 || hit2d >= 0.0 {',
      '  set_color(0.2, 0.95, 0.75);',
      '  set_emissive(0.4, 2.5, 1.8);',
      '  set_sprite_tint(0.8, 1.0, 0.95, 1.0);',
      '  set_ui_text(entity_id(), "Target locked");',
      '  play_cue("beam_lock");',
      '} else {',
      '  set_color(0.6, 0.7, 0.85);',
      '  set_emissive(0.0, 0.0, 0.0);',
      '}',
    ].join('\n'),
  }),
]);

export const SCRIPT_BUILTIN_REFERENCE = Object.freeze([
  Object.freeze({
    category: 'World & Entities (VM v2)',
    builtins: Object.freeze([
      'entity_id()',
      'get_entity_pos(id)',
      'set_entity_pos(id, x, y, z)',
      'distance(a, b)',
      'find_nearest_entity(name_prefix, max_radius)',
    ]),
  }),
  Object.freeze({
    category: 'Transform & Scale (VM v2)',
    builtins: Object.freeze([
      'get_pos()',
      'set_pos(x, y, z)',
      'translate(dx, dy, dz)',
      'get_rotation()',
      'set_rotation(yaw_rad)',
      'set_rotation_euler(rx, ry, rz)',
      'get_scale()',
      'set_scale(x, y, z)',
    ]),
  }),
  Object.freeze({
    category: 'Audio & Deterministic RNG (VM v2)',
    builtins: Object.freeze(['play_cue(name)', 'rand_f32(seed)', 'rand_range(seed, min, max)']),
  }),
  Object.freeze({
    category: 'Math & Spatial Queries (VM v3)',
    builtins: Object.freeze([
      'smoothstep(edge0, edge1, x)',
      'move_toward(current, target, max_delta)',
      'atan2(y, x)',
      'entity_count()',
      'count_entities_in_radius(x, y, z, radius)',
      'find_entity_in_radius(x, y, z, radius, index)',
      'look_at(tx, ty, tz)',
    ]),
  }),
  Object.freeze({
    category: 'Vectors, Angles & Input Axis (VM v4)',
    builtins: Object.freeze([
      'dot(a, b)',
      'normalize(v)',
      'distance_2d(ax, az, bx, bz)',
      'deg_to_rad(d)',
      'rad_to_deg(r)',
      'is_pressed(action)',
      'get_input_axis(neg_action, pos_action)',
    ]),
  }),
  Object.freeze({
    category: 'Labels, Pursuit & Var Defaults (VM v5)',
    builtins: Object.freeze([
      'find_entity_by_label(label)',
      'get_label(entity_id)',
      'distance_to(other_entity_id)',
      'move_toward_entity(other_entity_id, max_step)',
      'get_var_or(key, default)',
    ]),
  }),
  Object.freeze({
    category: 'Cooldowns, Reflection & Int RNG (VM v6)',
    builtins: Object.freeze([
      'rand_int(min, max)',
      'vec_length(v)',
      'reflect(v, normal)',
      'angle_between(a, b)',
      'cooldown_ready(name, interval_ticks)',
    ]),
  }),
  Object.freeze({
    category: 'Easing & Angular Math (VM v7)',
    builtins: Object.freeze([
      'ease_in(t)',
      'ease_out(t)',
      'ease_in_out(t)',
      'sign(x)',
      'wrap(x, lo, hi)',
      'move_toward_angle(current_rad, target_rad, max_delta)',
    ]),
  }),
  Object.freeze({
    category: 'Damping & Remap (VM v8)',
    builtins: Object.freeze([
      'inverse_lerp(a, b, x)',
      'remap(x, in_lo, in_hi, out_lo, out_hi)',
      'damp(current, target, rate, dt)',
      'lerp_angle(a, b, t)',
      'ping_pong(t, length)',
      'fract(x)',
    ]),
  }),
  Object.freeze({
    category: 'Hierarchy & Inspection (VM v9)',
    builtins: Object.freeze([
      'get_parent([entity_id])',
      'get_children_count([entity_id])',
      'has_component([entity_id,] kind)',
      'get_entity_rotation(entity_id)',
      'get_entity_scale(entity_id)',
      'is_active([entity_id])',
    ]),
  }),
  Object.freeze({
    category: 'Vector Motion & Component Queries (VM v10)',
    builtins: Object.freeze([
      'count_entities_with_component(kind)',
      'find_nearest_with_component(kind[, max_dist])',
      'lerp_vec2(a, b, t)',
      'lerp_vec3(a, b, t)',
      'move_toward_vec2(current, target, max_delta)',
      'move_toward_vec3(current, target, max_delta)',
    ]),
  }),
  Object.freeze({
    category: 'Geometry & Hit-Test (VM v11)',
    builtins: Object.freeze([
      'angle_diff(a, b)',
      'point_in_rect(px, py, rx, ry, rw, rh)',
      'point_in_circle(px, py, cx, cy, r)',
      'circles_overlap(x1, y1, r1, x2, y2, r2)',
      'aabb_overlap_2d(ax, ay, aw, ah, bx, by, bw, bh)',
      'closest_point_on_segment_2d(px, py, ax, ay, bx, by)',
    ]),
  }),
  Object.freeze({
    category: 'Visuals, HUD & Analytical Rays (VM v12)',
    builtins: Object.freeze([
      'set_color(r, g, b)',
      'set_emissive(r, g, b)',
      'set_sprite_tint(r, g, b, a)',
      'set_ui_text(entity_id, text)',
      'ray_hits_sphere(ox, oy, oz, dx, dy, dz, cx, cy, cz, radius)',
      'ray_hits_aabb_2d(ox, oy, dx, dy, min_x, min_y, max_x, max_y)',
    ]),
  }),
  Object.freeze({
    category: 'Camera Feel (VM v13)',
    builtins: Object.freeze(['trigger_camera_shake(intensity)']),
  }),
  Object.freeze({
    category: 'State, Signals & Input',
    builtins: Object.freeze([
      'tick()',
      'dt()',
      'get_var(k, def)',
      'set_var(k, v)',
      'get_global(k, def)',
      'set_global(k, v)',
      'get_param(k, def)',
      'emit_signal(name)',
      'has_signal(name)',
      'emit_event(name, val)',
      'action_value(name)',
      'action_pressed(name)',
    ]),
  }),
]);

export function utf8ByteLength(text) {
  return textEncoder.encode(String(text ?? '')).length;
}

export function findScriptPreset(presetId) {
  return SCRIPT_PRESETS.find((preset) => preset.id === presetId) ?? null;
}

export function findScriptSnippet(snippetId) {
  return SCRIPT_SNIPPETS.find((snippet) => snippet.id === snippetId) ?? null;
}

function cloneValue(value) {
  return value === undefined ? undefined : JSON.parse(JSON.stringify(value));
}

function isValidScriptParamValue(value) {
  if (value === null || typeof value === 'boolean') return true;
  if (typeof value === 'number') return Number.isFinite(value);
  if (typeof value === 'string') {
    return utf8ByteLength(value) <= SCRIPT_LIMITS.maxParamStringBytes;
  }
  if (Array.isArray(value) && (value.length === 2 || value.length === 3)) {
    return value.every((entry) => typeof entry === 'number' && Number.isFinite(entry));
  }
  return false;
}

/**
 * Lightweight lexical + brace/string balance check so Studio surfaces syntax
 * and budget issues immediately before sending a guarded edit to the runtime.
 */
function checkScriptDelimiters(source) {
  const stack = [];
  let inString = false;
  let escapeNext = false;
  let line = 1;
  let column = 0;

  for (let i = 0; i < source.length; i++) {
    const ch = source[i];
    if (ch === '\n') {
      if (inString) {
        return {
          message: `Unterminated string literal at line ${line}, col ${column}`,
          line,
          column,
        };
      }
      line++;
      column = 0;
      continue;
    }
    column++;

    if (inString) {
      if (escapeNext) {
        escapeNext = false;
      } else if (ch === '\\') {
        escapeNext = true;
      } else if (ch === '"') {
        inString = false;
      }
      continue;
    }

    if (ch === '/' && source[i + 1] === '/') {
      while (i + 1 < source.length && source[i + 1] !== '\n') i++;
      continue;
    }

    if (ch === '"') {
      inString = true;
      continue;
    }

    if (ch === '{' || ch === '(' || ch === '[') {
      stack.push({ ch, line, column });
    } else if (ch === '}' || ch === ')' || ch === ']') {
      const expected = ch === '}' ? '{' : ch === ')' ? '(' : '[';
      const top = stack.pop();
      if (!top || top.ch !== expected) {
        return { message: `Unexpected '${ch}' at line ${line}, col ${column}`, line, column };
      }
    }
  }

  if (inString) {
    return { message: `Unterminated string literal at line ${line}, col ${column}`, line, column };
  }
  if (stack.length > 0) {
    const open = stack[stack.length - 1];
    return {
      message: `Unclosed '${open.ch}' opened at line ${open.line}, col ${open.column}`,
      line: open.line,
      column: open.column,
    };
  }
  return null;
}

export function estimateScriptBudget(source, fuelLimit = SCRIPT_LIMITS.defaultFuel) {
  const text = typeof source === 'string' ? source : '';
  const bytes = utf8ByteLength(text);
  const rawLines = text.length === 0 ? [] : text.split('\n');
  const lines = rawLines.length;
  let executableLines = 0;
  let loopCount = 0;
  for (const rawLine of rawLines) {
    const trimmed = rawLine.trim();
    if (!trimmed || trimmed.startsWith('//')) continue;
    executableLines++;
    if (/^(while|for)\b/.test(trimmed)) loopCount++;
  }
  const fuel = Number.isFinite(Number(fuelLimit)) ? Math.trunc(Number(fuelLimit)) : 0;
  const estimatedFuelPerTick = Math.max(
    executableLines * 4 + loopCount * 24,
    executableLines > 0 ? 4 : 0,
  );
  const withinByteLimit = bytes <= SCRIPT_LIMITS.maxSourceBytes;
  const withinFuelLimit = fuel >= SCRIPT_LIMITS.minFuel && fuel <= SCRIPT_LIMITS.maxFuel;
  const byteRatio = bytes / SCRIPT_LIMITS.maxSourceBytes;
  let level = 'ok';
  if (!withinByteLimit || !withinFuelLimit) {
    level = 'error';
  } else if (byteRatio >= 0.8 || estimatedFuelPerTick > fuel * 0.75) {
    level = 'warn';
  }
  return {
    bytes,
    maxBytes: SCRIPT_LIMITS.maxSourceBytes,
    lines,
    executableLines,
    loopCount,
    fuelLimit: fuel,
    estimatedFuelPerTick,
    byteRatio,
    withinByteLimit,
    withinFuelLimit,
    level,
  };
}

export function validateScriptSourceClient(input = {}) {
  const errors = [];
  const warnings = [];
  const enabled = input.enabled ?? true;
  const source = input.source;
  const fuelLimit = input.fuel_limit ?? SCRIPT_LIMITS.defaultFuel;
  const params = input.params ?? {};

  if (typeof enabled !== 'boolean') {
    errors.push('enabled must be a boolean.');
  }
  if (typeof source !== 'string') {
    errors.push('source must be a string.');
  }
  const sourceText = typeof source === 'string' ? source : '';
  const budget = estimateScriptBudget(sourceText, fuelLimit);

  if (budget.bytes > SCRIPT_LIMITS.maxSourceBytes) {
    errors.push(
      `Script source exceeds ${SCRIPT_LIMITS.maxSourceBytes} UTF-8 bytes (${budget.bytes} bytes).`,
    );
  }
  if (/[\x00-\x08\x0b\x0c\x0e-\x1f]/.test(sourceText)) {
    errors.push('Script source must not contain non-printable control characters.');
  }
  if (
    !Number.isInteger(fuelLimit) ||
    fuelLimit < SCRIPT_LIMITS.minFuel ||
    fuelLimit > SCRIPT_LIMITS.maxFuel
  ) {
    errors.push(
      `fuel_limit must be an integer in ${SCRIPT_LIMITS.minFuel}..=${SCRIPT_LIMITS.maxFuel}.`,
    );
  }
  if (!params || typeof params !== 'object' || Array.isArray(params)) {
    errors.push('params must be a JSON object.');
  } else {
    const entries = Object.entries(params);
    if (entries.length > SCRIPT_LIMITS.maxParams) {
      errors.push(
        `params supports at most ${SCRIPT_LIMITS.maxParams} entries (${entries.length} given).`,
      );
    }
    for (const [key, value] of entries) {
      if (!key || key.length > 64) {
        errors.push(`Param key "${key}" must be 1..=64 characters.`);
      }
      if (!isValidScriptParamValue(value)) {
        errors.push(
          `Param "${key}" must be null, bool, finite number, string (<= 1024 B), or vec2/vec3 number array.`,
        );
      }
    }
  }

  let syntaxError = null;
  if (typeof source === 'string') {
    syntaxError = checkScriptDelimiters(sourceText);
    if (syntaxError) errors.push(syntaxError.message);
    if (sourceText.trim().length === 0) {
      warnings.push('Script source is empty; it will execute as a no-op.');
    } else if (budget.estimatedFuelPerTick > budget.fuelLimit) {
      warnings.push(
        'Estimated per-tick work approaches fuel_limit; raise fuel_limit if loops stall.',
      );
    }
  }

  return {
    ok: errors.length === 0,
    errors,
    warnings,
    line: syntaxError?.line ?? null,
    column: syntaxError?.column ?? null,
    budget,
  };
}

export function formatFuelBudget(maxTickFuel, fuelLimit = SCRIPT_LIMITS.defaultFuel) {
  const used = Number.isFinite(Number(maxTickFuel))
    ? Math.max(0, Math.round(Number(maxTickFuel)))
    : 0;
  const limit =
    Number.isFinite(Number(fuelLimit)) && Number(fuelLimit) > 0
      ? Math.round(Number(fuelLimit))
      : SCRIPT_LIMITS.defaultFuel;
  const ratio = limit > 0 ? used / limit : 1;
  const rawPercent = Math.round(ratio * 100);
  const percent = Math.min(100, Math.max(0, rawPercent));
  const overBudget = used > limit;
  let level = 'ok';
  if (overBudget || ratio >= 0.95) {
    level = 'error';
  } else if (ratio >= 0.7) {
    level = 'warn';
  }
  return {
    used,
    limit,
    ratio,
    rawPercent,
    percent,
    overBudget,
    level,
    label: `${used} / ${limit} fuel (${rawPercent}%)`,
  };
}

function parseDiagnosticEntry(entry, defaultSeverity = 'error') {
  if (entry && typeof entry === 'object') {
    return {
      message: String(entry.message ?? ''),
      line: Number.isInteger(entry.line) ? entry.line : null,
      column: Number.isInteger(entry.column) ? entry.column : null,
      severity: entry.severity === 'warn' ? 'warn' : defaultSeverity,
    };
  }
  const message = String(entry ?? '');
  const lineCol = message.match(/line\s+(\d+)(?:\s*,\s*col(?:umn)?\s+(\d+)|:(\d+))?/i);
  const line = lineCol ? Number(lineCol[1]) : null;
  const column = lineCol && (lineCol[2] || lineCol[3]) ? Number(lineCol[2] || lineCol[3]) : null;
  return {
    message,
    line,
    column,
    severity: defaultSeverity,
  };
}

export const SCRIPT_CHECK_MODES = Object.freeze({
  SERVER: 'Server VM',
  LOCAL: 'Local Quick-Check',
});

export function isScriptCheckFallbackError(error) {
  if (!error || typeof error !== 'object') return false;
  if (error.offline === true) return true;
  if (error.status === 404 || error.status === 405 || error.status === 501) return true;
  if (error.name === 'TypeError') return true;
  return false;
}

/**
 * Summarizes a `ScriptDryRunReport` (from `kiln script-check`, MCP `engine_script_check`,
 * or `runLocalScriptQuickCheck`) into a uniform Studio diagnostics model.
 */
export function summarizeScriptCheckReport(report, options = {}) {
  const mode =
    options.mode ?? (report?.local_only ? SCRIPT_CHECK_MODES.LOCAL : SCRIPT_CHECK_MODES.SERVER);
  const modeKey = mode === SCRIPT_CHECK_MODES.SERVER ? 'server' : 'local';

  if (!report || typeof report !== 'object') {
    const fuel = formatFuelBudget(0, SCRIPT_LIMITS.defaultFuel);
    return {
      valid: false,
      badge: 'FAIL',
      mode,
      modeKey,
      level: 'error',
      diagnostics: [
        {
          message: 'No script-check report returned.',
          line: null,
          column: null,
          severity: 'error',
        },
      ],
      diagnosticCount: 1,
      fuel,
      ticksRun: 0,
      totalFuelUsed: 0,
      eventsCount: 0,
      signalsCount: 0,
      cuesCount: 0,
      sourceBytes: 0,
      summary: `FAIL · no script-check report · ${mode}`,
    };
  }

  // Handle scene-level reports (`{ valid, scripts: [{ entity_id, label, report }] }`)
  if (Array.isArray(report.scripts)) {
    const diagnostics = [];
    let maxTickFuel = 0;
    let fuelLimit = SCRIPT_LIMITS.defaultFuel;
    let ticksRun = 0;
    let totalFuelUsed = 0;
    let eventsCount = 0;
    let signalsCount = 0;
    let cuesCount = 0;
    let sourceBytes = 0;
    for (const item of report.scripts) {
      const sub = item?.report ?? item;
      const prefix = item?.label || item?.entity_id ? `[${item.label || item.entity_id}] ` : '';
      for (const d of sub?.diagnostics ?? []) {
        const parsed = parseDiagnosticEntry(d);
        diagnostics.push({ ...parsed, message: `${prefix}${parsed.message}` });
      }
      if ((sub?.max_tick_fuel ?? 0) >= maxTickFuel) {
        maxTickFuel = Number(sub?.max_tick_fuel ?? 0);
        fuelLimit = Number(sub?.fuel_limit ?? fuelLimit);
      }
      ticksRun = Math.max(ticksRun, Number(sub?.ticks_run ?? 0));
      totalFuelUsed += Number(sub?.total_fuel_used ?? 0);
      eventsCount += Array.isArray(sub?.events) ? sub.events.length : 0;
      signalsCount += Array.isArray(sub?.signals) ? sub.signals.length : 0;
      cuesCount += Array.isArray(sub?.cues) ? sub.cues.length : 0;
      sourceBytes += Number(sub?.source_bytes ?? 0);
    }
    const valid = Boolean(report.valid) && diagnostics.length === 0;
    const fuel = formatFuelBudget(maxTickFuel, fuelLimit);
    const level = !valid ? 'error' : fuel.level;
    return {
      valid,
      badge: valid ? 'PASS' : 'FAIL',
      mode,
      modeKey,
      level,
      diagnostics,
      diagnosticCount: diagnostics.length,
      fuel,
      ticksRun,
      totalFuelUsed,
      eventsCount,
      signalsCount,
      cuesCount,
      sourceBytes,
      summary:
        `${valid ? 'PASS' : 'FAIL'} · ${report.scripts.length} script(s) · ` +
        `${fuel.label} · ${eventsCount} events · ${signalsCount} signals · ${cuesCount} cues · ${mode}`,
    };
  }

  const rawDiagnostics = Array.isArray(report.diagnostics_detail)
    ? report.diagnostics_detail
    : Array.isArray(report.diagnostics)
      ? report.diagnostics
      : [];
  const diagnostics = rawDiagnostics.map((entry) => parseDiagnosticEntry(entry));
  const valid =
    Boolean(report.valid) && diagnostics.filter((d) => d.severity !== 'warn').length === 0;
  const fuel = formatFuelBudget(
    report.max_tick_fuel ?? 0,
    report.fuel_limit ?? SCRIPT_LIMITS.defaultFuel,
  );
  const ticksRun = Math.max(0, Math.trunc(Number(report.ticks_run ?? 0)));
  const totalFuelUsed = Math.max(0, Math.trunc(Number(report.total_fuel_used ?? 0)));
  const eventsCount = Array.isArray(report.events) ? report.events.length : 0;
  const signalsCount = Array.isArray(report.signals) ? report.signals.length : 0;
  const cuesCount = Array.isArray(report.cues) ? report.cues.length : 0;
  const sourceBytes = Math.max(0, Math.trunc(Number(report.source_bytes ?? 0)));
  const level = !valid ? 'error' : fuel.level;

  return {
    valid,
    badge: valid ? 'PASS' : 'FAIL',
    mode,
    modeKey,
    level,
    diagnostics,
    diagnosticCount: diagnostics.length,
    fuel,
    ticksRun,
    totalFuelUsed,
    eventsCount,
    signalsCount,
    cuesCount,
    sourceBytes,
    summary:
      `${valid ? 'PASS' : 'FAIL'} · ${ticksRun} ticks · ${fuel.label} · ` +
      `${eventsCount} events · ${signalsCount} signals · ${cuesCount} cues · ${mode}`,
  };
}

function stripLineComments(source) {
  return source
    .split('\n')
    .map((line) => {
      let inStr = false;
      let escaped = false;
      for (let i = 0; i < line.length; i++) {
        const ch = line[i];
        if (inStr) {
          if (escaped) escaped = false;
          else if (ch === '\\') escaped = true;
          else if (ch === '"') inStr = false;
          continue;
        }
        if (ch === '"') {
          inStr = true;
          continue;
        }
        if (ch === '/' && line[i + 1] === '/') {
          return line.slice(0, i);
        }
      }
      return line;
    })
    .join('\n');
}

function collectCallStringArgs(strippedSource, fnName) {
  const matches = [];
  const regex = new RegExp(`\\b${fnName}\\s*\\(\\s*"([^"\\\\]*(?:\\\\.[^"\\\\]*)*)"`, 'g');
  let match;
  while ((match = regex.exec(strippedSource)) !== null) {
    matches.push(match[1]);
  }
  return matches;
}

/**
 * Deterministic client-side quick check & dry-run estimator producing a
 * `ScriptDryRunReport`-compatible object without invoking JS `eval`.
 */
export function runLocalScriptQuickCheck(input = {}, { ticks = 10 } = {}) {
  const dryRunTicks = Math.min(120, Math.max(0, Math.trunc(Number(ticks) || 0)));
  const source = typeof input.source === 'string' ? input.source : '';
  const fuelLimit = input.fuel_limit ?? SCRIPT_LIMITS.defaultFuel;
  let params = input.params ?? {};
  const diagnosticsDetail = [];

  if (typeof params === 'string') {
    try {
      params = JSON.parse(params.trim() || '{}');
    } catch (error) {
      diagnosticsDetail.push({
        message: `Params JSON is invalid: ${error.message}`,
        line: null,
        column: null,
        severity: 'error',
      });
      params = {};
    }
  }

  const validation = validateScriptSourceClient({
    enabled: input.enabled ?? true,
    source,
    fuel_limit: fuelLimit,
    params,
  });

  for (const err of validation.errors) {
    diagnosticsDetail.push(parseDiagnosticEntry(err, 'error'));
  }

  // Catch common top-level statement mistakes (e.g. `let = 1;` missing identifier).
  const rawLines = source.split('\n');
  for (let idx = 0; idx < rawLines.length; idx++) {
    const trimmed = rawLines[idx].trim();
    if (!trimmed || trimmed.startsWith('//')) continue;
    if (/^let\s*=/.test(trimmed)) {
      diagnosticsDetail.push({
        message: `Expected identifier after 'let' at line ${idx + 1}, col 1`,
        line: idx + 1,
        column: 1,
        severity: 'error',
      });
    }
  }

  const stripped = stripLineComments(source);
  const events = collectCallStringArgs(stripped, 'emit_event').map((name, i) => ({
    tick: Math.min(dryRunTicks, i + 1),
    name,
    value: null,
  }));
  const signals = [...new Set(collectCallStringArgs(stripped, 'emit_signal'))];
  const cues = collectCallStringArgs(stripped, 'play_cue').map((cue, i) => ({
    entity_id: 'dry-run',
    cue,
    tick: Math.min(dryRunTicks, i + 1),
  }));

  const callNames = new Set();
  const callRegex = /\b([a-z_][a-z0-9_]*)\s*\(/gi;
  let callMatch;
  while ((callMatch = callRegex.exec(stripped)) !== null) {
    if (!['if', 'while', 'for', 'fn'].includes(callMatch[1])) {
      callNames.add(callMatch[1]);
    }
  }

  const valid = diagnosticsDetail.length === 0;
  const maxTickFuel = valid && dryRunTicks > 0 ? validation.budget.estimatedFuelPerTick : 0;
  const effectiveTicks = valid ? dryRunTicks : 0;
  const totalFuelUsed = maxTickFuel * effectiveTicks;

  if (valid && dryRunTicks > 0 && maxTickFuel > validation.budget.fuelLimit) {
    diagnosticsDetail.push({
      message: `Estimated per-tick fuel (${maxTickFuel}) exceeds fuel_limit (${validation.budget.fuelLimit}).`,
      line: null,
      column: null,
      severity: 'error',
    });
  }

  const finalValid = diagnosticsDetail.length === 0;
  return {
    valid: finalValid,
    diagnostics: diagnosticsDetail.map((d) => d.message),
    diagnostics_detail: diagnosticsDetail,
    source_bytes: validation.budget.bytes,
    fuel_limit: validation.budget.fuelLimit,
    ticks_run: effectiveTicks,
    total_fuel_used: totalFuelUsed,
    max_tick_fuel: maxTickFuel,
    events: finalValid ? events : [],
    signals: finalValid ? signals : [],
    cues: finalValid ? cues : [],
    vars: {},
    final_pos: [0, 0, 0],
    builtins_used: [...callNames].sort(),
    local_only: true,
  };
}

export function buildScriptComponent(presetOrConfig, overrides = {}) {
  let base;
  if (typeof presetOrConfig === 'string') {
    const preset = findScriptPreset(presetOrConfig);
    if (!preset) {
      throw new Error(`Unknown script preset "${presetOrConfig}".`);
    }
    base = {
      enabled: true,
      source: preset.source,
      fuel_limit: preset.fuel_limit,
      params: cloneValue(preset.params),
    };
  } else if (
    presetOrConfig &&
    typeof presetOrConfig === 'object' &&
    !Array.isArray(presetOrConfig)
  ) {
    base = {
      enabled: presetOrConfig.enabled ?? true,
      source: presetOrConfig.source ?? '',
      fuel_limit: presetOrConfig.fuel_limit ?? SCRIPT_LIMITS.defaultFuel,
      params: cloneValue(presetOrConfig.params ?? {}),
    };
  } else {
    throw new Error('buildScriptComponent expects a preset id or configuration object.');
  }

  const component = {
    enabled: overrides.enabled ?? base.enabled,
    source: overrides.source ?? base.source,
    fuel_limit: overrides.fuel_limit ?? base.fuel_limit,
    params: overrides.params !== undefined ? cloneValue(overrides.params) : cloneValue(base.params),
  };

  const validation = validateScriptSourceClient(component);
  if (!validation.ok) {
    throw new Error(validation.errors[0]);
  }
  return component;
}

/**
 * Builds guarded Studio edit operations for `engine.script@1`. Uses
 * `component.add` when attaching the first script and field-level
 * `component.set` with `expected` guards when updating an existing script so
 * optimistic concurrency checks and undo history remain intact.
 */
export function buildScriptApplyOperations(scene, entityId, component) {
  const entity = scene?.entities?.[entityId];
  if (!entity) {
    throw new Error(`Entity "${entityId}" does not exist in the active scene.`);
  }
  const validated = buildScriptComponent(component);
  const existing = entity.components?.[SCRIPT_COMPONENT];
  if (!existing) {
    return [
      {
        op: 'component.add',
        entity_id: entityId,
        component: SCRIPT_COMPONENT,
        value: validated,
      },
    ];
  }

  const fields = ['enabled', 'source', 'fuel_limit', 'params'];
  const operations = [];
  for (const field of fields) {
    const prev = existing[field];
    const next = validated[field];
    if (JSON.stringify(prev) !== JSON.stringify(next)) {
      operations.push({
        op: 'component.set',
        entity_id: entityId,
        component: SCRIPT_COMPONENT,
        pointer: `/${field}`,
        expected: cloneValue(prev),
        value: cloneValue(next),
      });
    }
  }
  return operations;
}

export function summarizeAllScenesScriptReport(report) {
  if (!report || typeof report !== 'object' || !Array.isArray(report.scenes)) {
    return {
      valid: false,
      ok: false,
      badge: 'OFFLINE',
      tone: 'offline',
      scenesChecked: 0,
      scenesTruncated: false,
      totalScripts: 0,
      passedScripts: 0,
      failedScripts: 0,
      failures: [],
      summaryText: 'Whole-project script check unavailable (service offline).',
    };
  }

  const scenesChecked = Math.max(
    report.scenes.length,
    Math.trunc(Number(report.scenes_checked ?? report.scenes.length)) || 0,
  );
  const scenesTruncated = Boolean(report.scenes_truncated);
  const failures = [];
  let countedTotal = 0;
  let countedPassed = 0;
  let countedFailed = 0;

  for (const sceneEntry of report.scenes) {
    if (!sceneEntry || typeof sceneEntry !== 'object') continue;
    const scenePath = String(sceneEntry.scene ?? '');
    const scripts = Array.isArray(sceneEntry.scripts) ? sceneEntry.scripts : [];
    for (const item of scripts) {
      if (!item || typeof item !== 'object') continue;
      countedTotal += 1;
      const inner = item.report && typeof item.report === 'object' ? item.report : item;
      const isValid = Boolean(inner.valid ?? item.valid ?? true);
      if (isValid) {
        countedPassed += 1;
      } else {
        countedFailed += 1;
        const diagnostics = Array.isArray(inner.diagnostics)
          ? inner.diagnostics.map((d) => String(d))
          : [];
        failures.push({
          scene: scenePath,
          entityId: String(item.entity_id ?? item.id ?? ''),
          label: String(item.label ?? ''),
          diagnostics,
        });
      }
    }
  }

  const passedScripts = Number.isInteger(report.passed_scripts)
    ? Math.max(0, report.passed_scripts)
    : countedPassed;
  const failedScripts = Number.isInteger(report.failed_scripts)
    ? Math.max(0, report.failed_scripts)
    : countedFailed;
  const totalScripts = Number.isInteger(report.total_scripts)
    ? Math.max(passedScripts + failedScripts, report.total_scripts)
    : Math.max(countedTotal, passedScripts + failedScripts);
  const ok = Boolean(report.ok) && failedScripts === 0;
  const sceneNoun = scenesChecked === 1 ? 'scene' : 'scenes';
  const truncSuffix = scenesTruncated ? ' (truncated)' : '';

  const summaryText =
    totalScripts === 0
      ? `PASS · 0 scripts across ${scenesChecked} ${sceneNoun}${truncSuffix}`
      : ok
        ? `PASS · ${passedScripts}/${totalScripts} scripts across ${scenesChecked} ${sceneNoun}${truncSuffix}`
        : `FAIL · ${failedScripts}/${totalScripts} scripts failed across ${scenesChecked} ${sceneNoun}${truncSuffix}`;

  return {
    valid: ok,
    ok,
    badge: ok ? 'PASS' : 'FAIL',
    tone: ok ? 'ok' : 'error',
    scenesChecked,
    scenesTruncated,
    totalScripts,
    passedScripts,
    failedScripts,
    failures,
    summaryText,
  };
}

export class ScriptPanel {
  constructor({ root, context, apply, checkScript = null, onCheckAllScenes = null, onError }) {
    this.root = root;
    this.context = context;
    this.apply = apply;
    this.checkScript = checkScript;
    this.onCheckAllScenes = onCheckAllScenes;
    this.onError = onError;
    this.lastValidation = null;
    this.lastApplied = null;
    this.lastCheck = null;
    this.lastAllScenesCheck = null;
    this.el = {
      entity: root?.querySelector?.('[data-script="entity"]') ?? null,
      preset: root?.querySelector?.('[data-script="preset"]') ?? null,
      loadPreset: root?.querySelector?.('[data-script="loadPreset"]') ?? null,
      snippet: root?.querySelector?.('[data-script="snippet"]') ?? null,
      insertSnippet: root?.querySelector?.('[data-script="insertSnippet"]') ?? null,
      enabled: root?.querySelector?.('[data-script="enabled"]') ?? null,
      fuel: root?.querySelector?.('[data-script="fuel"]') ?? null,
      source: root?.querySelector?.('[data-script="source"]') ?? null,
      params: root?.querySelector?.('[data-script="params"]') ?? null,
      budget: root?.querySelector?.('[data-script="budget"]') ?? null,
      check: root?.querySelector?.('[data-script="check"]') ?? null,
      checkAll:
        root?.querySelector?.('[data-script="checkAll"]') ??
        root?.querySelector?.('#script-check-all-btn') ??
        null,
      checkAllResults: root?.querySelector?.('[data-script="checkAllResults"]') ?? null,
      checkBadge: root?.querySelector?.('[data-script="checkBadge"]') ?? null,
      checkMode: root?.querySelector?.('[data-script="checkMode"]') ?? null,
      fuelBar: root?.querySelector?.('[data-script="fuelBar"]') ?? null,
      fuelText: root?.querySelector?.('[data-script="fuelText"]') ?? null,
      checkCounts: root?.querySelector?.('[data-script="checkCounts"]') ?? null,
      diagnostics: root?.querySelector?.('[data-script="diagnostics"]') ?? null,
      cheatsheet: root?.querySelector?.('[data-script="cheatsheet"]') ?? null,
      apply: root?.querySelector?.('[data-script="apply"]') ?? null,
      status: root?.querySelector?.('[data-script="status"]') ?? null,
    };

    if (this.el.preset) {
      this.el.preset.innerHTML = '';
      for (const preset of SCRIPT_PRESETS) {
        const option = this.el.preset.ownerDocument?.createElement?.('option') ?? {
          value: preset.id,
          textContent: preset.label,
        };
        option.value = preset.id;
        option.textContent = preset.label;
        this.el.preset.append?.(option);
      }
      this.el.preset.value = SCRIPT_PRESETS[0].id;
    }

    if (this.el.snippet) {
      this.el.snippet.innerHTML = '';
      for (const snippet of SCRIPT_SNIPPETS) {
        const option = this.el.snippet.ownerDocument?.createElement?.('option') ?? {
          value: snippet.id,
          textContent: snippet.label,
        };
        option.value = snippet.id;
        option.textContent = snippet.label;
        this.el.snippet.append?.(option);
      }
      this.el.snippet.value = SCRIPT_SNIPPETS[0].id;
    }

    if (this.el.cheatsheet) {
      this.el.cheatsheet.textContent = SCRIPT_BUILTIN_REFERENCE.map(
        (group) => `${group.category}: ${group.builtins.join(' · ')}`,
      ).join(' | ');
    }

    this.el.loadPreset?.addEventListener?.('click', () => {
      this.loadPreset(this.el.preset?.value || SCRIPT_PRESETS[0].id);
    });
    this.el.preset?.addEventListener?.('change', () => {
      this.loadPreset(this.el.preset?.value || SCRIPT_PRESETS[0].id);
    });
    this.el.insertSnippet?.addEventListener?.('click', () => {
      this.insertSnippet(this.el.snippet?.value || SCRIPT_SNIPPETS[0].id);
    });
    this.el.check?.addEventListener?.('click', () => {
      this.runCheck().catch((error) => this.handleError(error));
    });
    this.el.checkAll?.addEventListener?.('click', () => {
      this.runCheckAllScenes().catch((error) => this.handleError(error));
    });
    for (const control of [this.el.enabled, this.el.fuel, this.el.source, this.el.params]) {
      control?.addEventListener?.('input', () => this.updateBudget());
      control?.addEventListener?.('change', () => this.updateBudget());
    }
    this.el.apply?.addEventListener?.('click', () => {
      this.applyDraft().catch((error) => this.handleError(error));
    });

    this.loadPreset(SCRIPT_PRESETS[0].id, false);
  }

  setStatus(message) {
    if (this.el.status) this.el.status.textContent = message;
  }

  handleError(error) {
    this.setStatus(error?.message || String(error));
    this.onError?.(error);
  }

  loadPreset(presetId, announce = true) {
    const preset = findScriptPreset(presetId) ?? SCRIPT_PRESETS[0];
    if (this.el.preset) this.el.preset.value = preset.id;
    if (this.el.enabled) this.el.enabled.checked = true;
    if (this.el.fuel) this.el.fuel.value = String(preset.fuel_limit);
    if (this.el.source) this.el.source.value = preset.source;
    if (this.el.params) this.el.params.value = JSON.stringify(preset.params, null, 2);
    this.updateBudget();
    if (announce) {
      this.setStatus(`Loaded "${preset.label}" preset (${preset.summary})`);
    }
  }

  insertSnippet(snippetId) {
    const snippet = findScriptSnippet(snippetId) ?? SCRIPT_SNIPPETS[0];
    if (this.el.snippet) this.el.snippet.value = snippet.id;
    if (this.el.source) {
      const existing = this.el.source.value || '';
      this.el.source.value = existing.trim()
        ? `${existing.trimEnd()}\n\n${snippet.source}`
        : snippet.source;
    }
    this.updateBudget();
    this.setStatus(`Inserted "${snippet.label}" snippet (${snippet.summary})`);
    return snippet;
  }

  renderCheckSummary(summary, fallbackReason = null) {
    if (this.el.checkBadge) {
      this.el.checkBadge.textContent = summary.badge;
      if (this.el.checkBadge.dataset) {
        this.el.checkBadge.dataset.state = summary.valid ? 'pass' : 'fail';
        this.el.checkBadge.dataset.mode = summary.modeKey;
      }
      this.el.checkBadge.setAttribute?.('title', `Checked via ${summary.mode}`);
    }
    if (this.el.checkMode) {
      this.el.checkMode.textContent = summary.mode;
      if (this.el.checkMode.dataset) {
        this.el.checkMode.dataset.mode = summary.modeKey;
      }
    }
    if (this.el.fuelBar) {
      if (this.el.fuelBar.style) {
        this.el.fuelBar.style.width = `${summary.fuel.percent}%`;
      }
      if (this.el.fuelBar.dataset) {
        this.el.fuelBar.dataset.level = summary.fuel.level;
      }
      this.el.fuelBar.setAttribute?.('aria-valuenow', String(summary.fuel.rawPercent));
    }
    if (this.el.fuelText) {
      this.el.fuelText.textContent = summary.fuel.label;
    }
    if (this.el.checkCounts) {
      this.el.checkCounts.textContent =
        `${summary.mode} · ${summary.ticksRun} ticks · ${summary.eventsCount} events · ` +
        `${summary.signalsCount} signals · ${summary.cuesCount} cues`;
    }
    if (this.el.diagnostics) {
      const fallbackNote = fallbackReason
        ? `Fallback to ${summary.mode} (${fallbackReason}).\n`
        : '';
      this.el.diagnostics.textContent =
        summary.diagnostics.length === 0
          ? `${fallbackNote}No diagnostics — script passed dry-run (${summary.mode}).`
          : fallbackNote +
            summary.diagnostics
              .map((d) => {
                const loc =
                  d.line !== null
                    ? d.column !== null
                      ? `L${d.line}:${d.column} `
                      : `L${d.line} `
                    : '';
                return `${loc}${d.message}`;
              })
              .join('\n');
    }
  }

  async runCheck({ ticks = 60 } = {}) {
    const ctx = this.context?.() ?? {};
    const enabled = this.el.enabled ? Boolean(this.el.enabled.checked) : true;
    const fuelLimit = Number(this.el.fuel?.value ?? SCRIPT_LIMITS.defaultFuel);
    const source = this.el.source?.value ?? '';
    const paramsText = this.el.params?.value ?? '{}';
    const canUseServer = typeof this.checkScript === 'function' && ctx.connected !== false;

    let rawReport;
    let mode = SCRIPT_CHECK_MODES.LOCAL;
    let fallbackReason = null;

    if (canUseServer) {
      try {
        rawReport = await this.checkScript({
          enabled,
          source,
          fuel_limit: fuelLimit,
          dry_run_ticks: ticks,
          params: paramsText,
          ticks,
        });
        mode = rawReport?.local_only ? SCRIPT_CHECK_MODES.LOCAL : SCRIPT_CHECK_MODES.SERVER;
      } catch (error) {
        if (!isScriptCheckFallbackError(error)) {
          throw error;
        }
        fallbackReason = error?.message || 'Server /api/script-check unavailable';
        rawReport = runLocalScriptQuickCheck(
          { enabled, source, fuel_limit: fuelLimit, params: paramsText },
          { ticks },
        );
        mode = SCRIPT_CHECK_MODES.LOCAL;
      }
    } else {
      rawReport = runLocalScriptQuickCheck(
        { enabled, source, fuel_limit: fuelLimit, params: paramsText },
        { ticks },
      );
      mode = SCRIPT_CHECK_MODES.LOCAL;
    }

    const summary = summarizeScriptCheckReport(rawReport, { mode });
    this.lastCheck = { report: rawReport, summary, mode, fallbackReason };
    this.renderCheckSummary(summary, fallbackReason);
    this.setStatus(summary.summary);
    return summary;
  }

  renderAllScenesSummary(summary, errorMessage = null) {
    if (this.el.checkBadge) {
      this.el.checkBadge.textContent = summary.badge;
      if (this.el.checkBadge.dataset) {
        this.el.checkBadge.dataset.state =
          summary.tone === 'ok' ? 'pass' : summary.tone === 'offline' ? 'idle' : 'fail';
        this.el.checkBadge.dataset.mode = 'all-scenes';
      }
    }
    if (this.el.checkCounts) {
      this.el.checkCounts.textContent = errorMessage
        ? `${summary.summaryText} (${errorMessage})`
        : summary.summaryText;
    }
    const container = this.el.checkAllResults;
    if (container) {
      container.hidden = false;
      const doc = container.ownerDocument ?? this.root?.ownerDocument ?? null;
      if (doc?.createElement) {
        const nodes = [];
        const headline = doc.createElement('p');
        headline.className = 'mono script-all-summary';
        headline.textContent = errorMessage
          ? `${summary.summaryText} (${errorMessage})`
          : summary.summaryText;
        nodes.push(headline);
        if (summary.failures.length > 0) {
          const ul = doc.createElement('ul');
          ul.className = 'script-all-failures';
          for (const fail of summary.failures) {
            const li = doc.createElement('li');
            li.className = 'mono script-all-failure';
            const who = fail.label || fail.entityId || 'entity';
            const msg = fail.diagnostics.length > 0 ? fail.diagnostics.join('; ') : 'failed check';
            li.textContent = `${fail.scene} · ${who}: ${msg}`;
            ul.append(li);
          }
          nodes.push(ul);
        }
        if (typeof container.replaceChildren === 'function') {
          container.replaceChildren(...nodes);
        } else {
          container.textContent = '';
          for (const node of nodes) {
            container.append?.(node);
          }
        }
      } else {
        container.textContent = errorMessage
          ? `${summary.summaryText} (${errorMessage})`
          : summary.summaryText;
      }
    }
    if (this.el.diagnostics) {
      this.el.diagnostics.textContent = errorMessage
        ? `${summary.summaryText} (${errorMessage})`
        : summary.failures.length === 0
          ? summary.summaryText
          : summary.failures
              .map(
                (f) =>
                  `${f.scene} · ${f.label || f.entityId}: ${f.diagnostics.join('; ') || 'failed'}`,
              )
              .join('\n');
    }
  }

  async runCheckAllScenes({ dryRunTicks = 10 } = {}) {
    const ctx = this.context?.() ?? {};
    if (typeof this.onCheckAllScenes !== 'function' || ctx.connected === false) {
      const summary = summarizeAllScenesScriptReport(null);
      const reason = 'Connect to kiln serve to check scripts across all scenes.';
      this.lastAllScenesCheck = { report: null, summary, error: reason };
      this.renderAllScenesSummary(summary, reason);
      this.setStatus(`${summary.summaryText} (${reason})`);
      return summary;
    }
    if (this.el.checkAll) this.el.checkAll.disabled = true;
    try {
      const report = await this.onCheckAllScenes({ dryRunTicks });
      const summary = summarizeAllScenesScriptReport(report);
      this.lastAllScenesCheck = { report, summary, error: null };
      this.renderAllScenesSummary(summary, null);
      this.setStatus(summary.summaryText);
      return summary;
    } catch (error) {
      const summary = summarizeAllScenesScriptReport(null);
      const reason = error?.message || String(error || 'Service offline');
      this.lastAllScenesCheck = { report: null, summary, error: reason };
      this.renderAllScenesSummary(summary, reason);
      this.setStatus(`${summary.summaryText} (${reason})`);
      return summary;
    } finally {
      if (this.el.checkAll) this.el.checkAll.disabled = false;
    }
  }

  syncFromScene() {
    const ctx = this.context?.() ?? {};
    const entityId = ctx.selected || null;
    const entity = entityId ? ctx.scene?.entities?.[entityId] : null;
    if (this.el.entity) {
      this.el.entity.textContent = entity
        ? `${entity.label || entityId} (${entityId})`
        : 'No entity selected';
    }
    const existing = entity?.components?.[SCRIPT_COMPONENT];
    if (existing) {
      if (this.el.enabled) this.el.enabled.checked = Boolean(existing.enabled ?? true);
      if (this.el.fuel) {
        this.el.fuel.value = String(existing.fuel_limit ?? SCRIPT_LIMITS.defaultFuel);
      }
      if (this.el.source) this.el.source.value = existing.source ?? '';
      if (this.el.params) this.el.params.value = JSON.stringify(existing.params ?? {}, null, 2);
      this.setStatus(`Loaded ${SCRIPT_COMPONENT} from ${entityId}.`);
    }
    this.updateBudget();
  }

  readDraft() {
    const enabled = this.el.enabled ? Boolean(this.el.enabled.checked) : true;
    const fuelLimit = Number(this.el.fuel?.value ?? SCRIPT_LIMITS.defaultFuel);
    const source = this.el.source?.value ?? '';
    const paramsText = (this.el.params?.value ?? '{}').trim() || '{}';
    let params;
    try {
      params = JSON.parse(paramsText);
    } catch (error) {
      return {
        component: null,
        validation: {
          ok: false,
          errors: [`Params JSON is invalid: ${error.message}`],
          warnings: [],
          line: null,
          column: null,
          budget: estimateScriptBudget(source, fuelLimit),
        },
      };
    }
    const candidate = { enabled, source, fuel_limit: fuelLimit, params };
    const validation = validateScriptSourceClient(candidate);
    return {
      component: validation.ok ? buildScriptComponent(candidate) : null,
      validation,
    };
  }

  updateBudget() {
    const { validation } = this.readDraft();
    this.lastValidation = validation;
    const { budget } = validation;
    if (this.el.budget) {
      this.el.budget.textContent =
        `${budget.bytes}/${budget.maxBytes} B · ${budget.lines} lines · ` +
        `fuel ${budget.fuelLimit} (est. ~${budget.estimatedFuelPerTick}/tick)`;
      this.el.budget.dataset &&
        (this.el.budget.dataset.level = validation.ok ? budget.level : 'error');
    }
    const ctx = this.context?.() ?? {};
    if (this.el.apply) {
      this.el.apply.disabled = !validation.ok || !ctx.selected;
    }
    if (!validation.ok) {
      this.setStatus(validation.errors[0]);
    }
    return validation;
  }

  async applyDraft() {
    const ctx = this.context?.() ?? {};
    const entityId = ctx.selected;
    if (!entityId || !ctx.scene?.entities?.[entityId]) {
      throw new Error('Select an entity before applying engine.script@1.');
    }
    const { component, validation } = this.readDraft();
    if (!validation.ok || !component) {
      throw new Error(validation.errors[0] || 'Script component is invalid.');
    }
    const operations = buildScriptApplyOperations(ctx.scene, entityId, component);
    if (operations.length === 0) {
      this.setStatus(`No script changes to apply on ${entityId}.`);
      return { entityId, operations: [], component };
    }
    await this.apply({ entityId, component, operations });
    this.lastApplied = {
      entityId,
      bytes: validation.budget.bytes,
      fuel_limit: component.fuel_limit,
      operationCount: operations.length,
    };
    this.setStatus(
      `Applied ${SCRIPT_COMPONENT} to ${entityId} (${validation.budget.bytes} B, fuel ${component.fuel_limit}).`,
    );
    return { entityId, operations, component };
  }

  observation() {
    const ctx = this.context?.() ?? {};
    return {
      selected: ctx.selected ?? null,
      preset: this.el.preset?.value ?? SCRIPT_PRESETS[0].id,
      validation: this.lastValidation,
      lastApplied: this.lastApplied,
      lastCheck: this.lastCheck,
      lastAllScenesCheck: this.lastAllScenesCheck,
    };
  }
}
