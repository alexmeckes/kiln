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

export function utf8ByteLength(text) {
  return textEncoder.encode(String(text ?? '')).length;
}

export function findScriptPreset(presetId) {
  return SCRIPT_PRESETS.find((preset) => preset.id === presetId) ?? null;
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

export class ScriptPanel {
  constructor({ root, context, apply, onError }) {
    this.root = root;
    this.context = context;
    this.apply = apply;
    this.onError = onError;
    this.lastValidation = null;
    this.lastApplied = null;
    this.el = {
      entity: root?.querySelector?.('[data-script="entity"]') ?? null,
      preset: root?.querySelector?.('[data-script="preset"]') ?? null,
      loadPreset: root?.querySelector?.('[data-script="loadPreset"]') ?? null,
      enabled: root?.querySelector?.('[data-script="enabled"]') ?? null,
      fuel: root?.querySelector?.('[data-script="fuel"]') ?? null,
      source: root?.querySelector?.('[data-script="source"]') ?? null,
      params: root?.querySelector?.('[data-script="params"]') ?? null,
      budget: root?.querySelector?.('[data-script="budget"]') ?? null,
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

    this.el.loadPreset?.addEventListener?.('click', () => {
      this.loadPreset(this.el.preset?.value || SCRIPT_PRESETS[0].id);
    });
    this.el.preset?.addEventListener?.('change', () => {
      this.loadPreset(this.el.preset?.value || SCRIPT_PRESETS[0].id);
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
    };
  }
}
