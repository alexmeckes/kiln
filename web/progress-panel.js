import { ProgressSlots } from './progress-storage.js';
import { ProgressCloudPanel } from './progress-cloud-panel.js';

function describeError(error) {
  try {
    const structured = JSON.parse(typeof error === 'string' ? error : error.message);
    if (structured.message) return `${structured.code}: ${structured.message}`;
  } catch {
    /* Ordinary device and storage errors already have readable messages. */
  }
  return error?.message || String(error);
}

// Both Studio and the standalone player use the same explicit observation and
// preview flow. Migration is owned by Rust; this client only displays its receipt.
export class ProgressPanel {
  constructor(root, { runtime, project, storage = () => null, load, busy = () => false }) {
    this.root = root;
    this.runtime = runtime;
    this.project = project;
    this.storage = storage;
    this.load = load;
    this.runtimeBusy = busy;
    this.inspection = null;
    this.working = false;
    root.innerHTML = `
      <p data-progress="contract"></p>
      <p>Progress saves keep the game’s declared durable progress across compatible releases. Loading starts a fresh game entry; checkpoint saves retain the exact running state.</p>
      <label>Progress slot <input data-progress="slot" value="progress" maxlength="64" pattern="[A-Za-z0-9_\\-]{1,64}" autocomplete="off" spellcheck="false"></label>
      <div class="progress-actions">
        <button type="button" data-progress="inspect">Inspect slot</button>
        <button type="button" data-progress="save" disabled>Save progress</button>
        <button type="button" data-progress="load" disabled>Load reviewed progress</button>
      </div>
      <p data-progress="status" role="status" aria-live="polite"></p>
      <pre data-progress="preview" hidden></pre><div data-progress="cloud"></div>`;
    this.control('slot').addEventListener('input', () => {
      this.inspection = null;
      this.control('preview').hidden = true;
      this.update();
    });
    for (const action of ['inspect', 'save', 'load']) {
      this.control(action).addEventListener('click', () => this.perform(action));
    }
    this.cloud = new ProgressCloudPanel(this.control('cloud'), this);
    this.update();
  }

  control(name) {
    return this.root.querySelector(`[data-progress="${name}"]`);
  }

  context() {
    const owner = this.runtime();
    const contract = owner?.progress_catalog_json
      ? JSON.parse(owner.progress_catalog_json())
      : null;
    if (!contract) return null;
    const slots = new ProgressSlots(this.project(), contract.game_id, this.storage());
    return { owner, contract, slots, slot: this.control('slot').value.trim() };
  }

  update() {
    const context = this.context();
    const available = Boolean(context);
    const disabled = this.working || this.cloud?.working || this.runtimeBusy();
    const inspected =
      context &&
      this.inspection?.owner === context.owner &&
      this.inspection.slot === context.slot &&
      this.inspection.slots.prefix === context.slots.prefix &&
      this.inspection.gameId === context.contract.game_id;
    this.control('contract').textContent = context
      ? `${context.contract.game_id} · progress schema ${context.contract.schema_version}`
      : 'This game does not declare a durable progress contract.';
    this.control('slot').disabled = !available || disabled;
    this.control('inspect').disabled = !available || disabled;
    this.control('save').disabled = !inspected || disabled;
    this.control('load').disabled = !inspected || !this.inspection?.prepared || disabled;
    if (!inspected) this.control('preview').hidden = true;
    this.cloud?.update();
  }

  status(message, error = false) {
    this.control('status').textContent = String(message).slice(0, 1200);
    this.control('status').dataset.error = String(error);
  }

  retain(context, record) {
    // Even an incompatible save remains an observed slot: replacing it requires
    // an explicit Save progress action with this exact storage guard.
    this.inspection = { ...context, gameId: context.contract.game_id, record, prepared: null };
    this.control('preview').hidden = true;
    const prepared =
      record.json === null ? null : JSON.parse(context.owner.prepare_progress(record.json));
    this.inspection.prepared = prepared;
    this.control('preview').hidden = !prepared;
    this.control('preview').textContent = prepared ? JSON.stringify(prepared, null, 2) : '';
    this.status(
      prepared
        ? 'Compatibility checked. Review the migration changes before loading. The stored save stays unchanged.'
        : 'This progress slot is empty. Save progress will create it.',
    );
  }

  async perform(action) {
    if (this.working || this.cloud?.working || this.runtimeBusy()) return;
    const context = this.context();
    if (!context) return;
    this.working = true;
    this.update();
    try {
      context.slots.key(context.slot);
      if (action === 'inspect') {
        const record = await context.slots.inspect(context.slot);
        if (
          this.runtime() !== context.owner ||
          this.control('slot').value.trim() !== context.slot
        ) {
          throw new Error('Progress inspection was superseded. Inspect the current slot again.');
        }
        this.retain(context, record);
      } else {
        const observed = this.inspection;
        if (
          !observed ||
          observed.owner !== context.owner ||
          observed.slot !== context.slot ||
          observed.slots.prefix !== context.slots.prefix
        ) {
          throw new Error('Inspect this progress slot before continuing.');
        }
        if (action === 'save') {
          const json = context.owner.save_progress(context.slot);
          const metadata = await context.slots.write(context.slot, json, observed.record.revision);
          if (this.runtime() === context.owner) this.retain(context, { ...metadata, json });
          this.status(`Progress saved to “${context.slot}”.`);
        } else {
          if (!observed.prepared) throw new Error('This slot has no reviewed progress to load.');
          const current = await context.slots.inspect(context.slot);
          if (current.revision !== observed.record.revision) {
            throw new Error(
              'Progress slot changed since review. Inspect and reconsider before loading.',
            );
          }
          if (this.runtime() !== context.owner)
            throw new Error('The game changed. Review progress again.');
          await this.load(observed.record.json, observed.prepared.preparation_hash, context.owner);
          this.inspection = null;
          this.status(
            'Reviewed progress loaded into a fresh game and paused. The source save is unchanged.',
          );
        }
      }
    } catch (error) {
      this.status(describeError(error), true);
    } finally {
      this.working = false;
      this.update();
    }
  }
}
