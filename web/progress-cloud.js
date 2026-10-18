// Explicit two-sided observations. Transport credentials stay in memory and
// never enter a scene, save, URL, receipt or browser persistent storage.
import { progressRevision } from './progress-storage.js';
export class CloudProgressClient {
  constructor(endpoint, token, gameId, fetcher = globalThis.fetch.bind(globalThis)) {
    const url = new URL(endpoint, globalThis.location?.href);
    const loopback = url.protocol === 'http:' && url.hostname === '127.0.0.1';
    if (
      (!loopback && url.protocol !== 'https:') ||
      url.username ||
      url.password ||
      url.search ||
      url.hash ||
      url.pathname !== '/cloud-progress'
    )
      throw new Error(
        'Use an HTTPS /cloud-progress endpoint (loopback HTTP is allowed for local development).',
      );
    if (globalThis.location && url.origin !== location.origin)
      throw new Error('Cloud progress must use the player’s same-origin HTTPS proxy.');
    if (
      typeof token !== 'string' ||
      token.length < 32 ||
      token.length > 256 ||
      /[\r\n]/.test(token)
    )
      throw new Error('Invalid cloud credential.');
    this.endpoint = url.href;
    this.token = token;
    this.gameId = gameId;
    this.fetcher = fetcher;
    this.pending = null;
  }
  async request(body) {
    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(), 15000);
    try {
      const response = await this.fetcher(this.endpoint, {
        method: 'POST',
        credentials: 'omit',
        redirect: 'error',
        cache: 'no-store',
        headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${this.token}` },
        body: JSON.stringify(body),
        signal: controller.signal,
      });
      const reader = response.body.getReader();
      const chunks = [];
      let length = 0;
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        length += value.byteLength;
        if (length > 8 * 1024 * 1024) {
          await reader.cancel();
          throw new Error('Cloud response exceeds 8 MiB');
        }
        chunks.push(value);
      }
      const bytes = new Uint8Array(length);
      let offset = 0;
      for (const chunk of chunks) {
        bytes.set(chunk, offset);
        offset += chunk.length;
      }
      const value = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes));
      if (!response.ok || value.ok !== true) {
        const error = new Error(value.error?.message || 'Cloud request failed');
        error.code = value.error?.code;
        error.precommit = response.status >= 400 && response.status < 500;
        throw error;
      }
      const result = value.result;
      if (
        result?.game_id !== this.gameId ||
        result?.slot !== body.slot ||
        typeof result.account !== 'string'
      )
        throw new Error('Cloud response scope mismatch');
      return result;
    } finally {
      clearTimeout(timeout);
    }
  }
  async inspect(slot) {
    const record = await this.request({ action: 'inspect', slot });
    if (
      record.revision !== null &&
      (typeof record.revision !== 'string' || !/^[1-9][0-9]{0,19}$/.test(record.revision))
    )
      throw new Error('Invalid cloud revision');
    if (record.json !== null && (await progressRevision(record.json)) !== record.content_hash)
      throw new Error('Cloud content hash mismatch');
    if (record.json === null && record.content_hash !== null)
      throw new Error('Invalid cloud tombstone');
    return record;
  }
  async mutate(action, slot, expectedRevision, json = null) {
    if (this.pending) throw new Error('Resolve the pending cloud request before another write.');
    if (
      !['write', 'remove'].includes(action) ||
      (expectedRevision !== null && !/^[1-9][0-9]{0,19}$/.test(expectedRevision))
    )
      throw new Error('Inspect the remote slot before writing.');
    if (action === 'write') await progressRevision(json);
    this.pending = {
      action,
      slot,
      expected_revision: expectedRevision,
      request_id: crypto.randomUUID(),
      ...(action === 'write' ? { save_json: json } : {}),
    };
    return this.retry();
  }
  async retry() {
    if (!this.pending) throw new Error('No pending cloud request.');
    const request = this.pending;
    try {
      const result = await this.request(request);
      if (result.request_id !== request.request_id)
        throw new Error('Cloud receipt does not match the pending request');
      this.pending = null;
      return result;
    } catch (error) {
      if (error.precommit) this.pending = null;
      throw error;
    }
  }
}
