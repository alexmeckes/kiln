import { SaveSlots } from './game-host.js';

const MAX_PROGRESS_BYTES = 1024 * 1024;

export async function progressRevision(json) {
  if (typeof json !== 'string') throw new Error('Progress save must be a JSON string');
  const bytes = new TextEncoder().encode(json);
  if (bytes.length > MAX_PROGRESS_BYTES) throw new Error('Progress save exceeds 1 MiB');
  const digest = await crypto.subtle.digest('SHA-256', bytes);
  return Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, '0')).join('');
}

function validGuard(revision) {
  return revision === null || (typeof revision === 'string' && /^[a-f0-9]{64}$/.test(revision));
}

function conflict() {
  const error = new Error(
    'Progress slot changed since inspection. Inspect and reconsider before saving.',
  );
  error.code = 'progress_slot_conflict';
  return error;
}

export class ProgressSlots extends SaveSlots {
  constructor(project, gameId, storage = null) {
    super(project, `progress:${gameId}`, storage);
    this.gameId = gameId;
  }

  async inspect(slot) {
    const item = await this.operation('readonly', (store) => store.get(this.key(slot)));
    if (!item) return { slot, revision: null, json: null };
    if (
      item.format !== 'engine-progress-save' ||
      item.game_id !== this.gameId ||
      typeof item.json !== 'string'
    ) {
      throw new Error('Stored progress belongs to another game or has an invalid format');
    }
    const revision = await progressRevision(item.json);
    if (item.revision !== revision)
      throw new Error('Stored progress revision does not match its contents');
    return { ...item, revision };
  }

  async write(slot, json, expectedRevision) {
    if (!validGuard(expectedRevision)) {
      throw new Error('Inspect the progress slot before saving');
    }
    const revision = await progressRevision(json);
    const save = JSON.parse(json);
    if (save.format !== 'engine-progress-save' || save.game_id !== this.gameId) {
      throw new Error('Progress envelope belongs to another game or has an invalid format');
    }
    const item = {
      id: this.key(slot),
      slot,
      label: save.label,
      format: save.format,
      game_id: save.game_id,
      schema_version: save.schema_version,
      revision,
      updated_at: new Date().toISOString(),
      json,
    };
    if (this.storage) {
      await this.storage.put(item, expectedRevision);
    } else {
      await this.compareAndMutate(item.id, item, expectedRevision);
    }
    const { json: _json, ...metadata } = item;
    return metadata;
  }

  async remove(slot, expectedRevision) {
    if (!validGuard(expectedRevision)) {
      throw new Error('Inspect the progress slot before deleting');
    }
    const id = this.key(slot);
    if (this.storage) await this.storage.delete(id, expectedRevision);
    else await this.compareAndMutate(id, null, expectedRevision);
  }

  async compareAndMutate(id, item, expectedRevision) {
    // Hash before opening the write transaction: awaiting Web Crypto inside an
    // IndexedDB callback would allow that transaction to auto-commit. Its final
    // get/compare/put below remains one transaction and compares the exact bytes
    // whose hash was checked, so a concurrent write cannot slip between them.
    const observed = await this.operation('readonly', (store) => store.get(id));
    const revision = observed ? await progressRevision(observed.json) : null;
    if (revision !== expectedRevision) throw conflict();
    const db = await this.db();
    return new Promise((resolve, reject) => {
      const transaction = db.transaction('saves', 'readwrite');
      const store = transaction.objectStore('saves');
      let failure;
      const read = store.get(id);
      read.onsuccess = () => {
        const current = read.result;
        if (Boolean(current) !== Boolean(observed) || current?.json !== observed?.json) {
          failure = conflict();
          transaction.abort();
          return;
        }
        if (item) store.put(item);
        else store.delete(id);
      };
      transaction.oncomplete = () => resolve();
      transaction.onerror = () => reject(failure || transaction.error);
      transaction.onabort = () =>
        reject(failure || transaction.error || new Error('Progress save transaction aborted'));
    });
  }
}
