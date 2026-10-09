// The optional native shell supplies this descriptor before any page scripts run.
// Ordinary web exports never install it and continue using IndexedDB.
const SAVE_RESPONSE_BYTES = 9 * 1024 * 1024;
const METADATA_RESPONSE_BYTES = 128 * 1024;
const APP_ID = /^[a-z](?:[a-z0-9-]*[a-z0-9])?(?:\.[a-z](?:[a-z0-9-]*[a-z0-9])?)+$/;

function validateDescriptor(descriptor, pageUrl) {
  if (
    !descriptor ||
    !Object.isFrozen(descriptor) ||
    typeof descriptor.app_id !== 'string' ||
    descriptor.app_id.length > 200 ||
    !APP_ID.test(descriptor.app_id) ||
    typeof descriptor.storage_url !== 'string'
  ) {
    throw new Error('Invalid desktop save storage descriptor');
  }
  let endpoint, page;
  try {
    endpoint = new URL(descriptor.storage_url);
    page = new URL(pageUrl);
  } catch {
    throw new Error('Desktop save storage requires an absolute local URL');
  }
  if (
    endpoint.protocol !== 'http:' ||
    !['127.0.0.1', 'localhost', '[::1]'].includes(endpoint.hostname) ||
    endpoint.origin !== page.origin ||
    endpoint.username ||
    endpoint.password ||
    endpoint.search ||
    endpoint.hash ||
    !/^\/[a-f0-9]{32}\/__desktop\/saves$/.test(endpoint.pathname)
  ) {
    throw new Error('Desktop save storage must use this shell’s local origin and token path');
  }
  return endpoint.href;
}

async function readEnvelope(response, maximum) {
  if (Number(response.headers.get('content-length')) > maximum) {
    await response.body?.cancel().catch(() => {});
    throw new Error('Desktop save response exceeds its byte limit');
  }
  if (!response.body) throw new Error('Desktop save storage returned an empty response');
  const reader = response.body.getReader();
  const chunks = [];
  let length = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      length += value.byteLength;
      if (length > maximum) throw new Error('Desktop save response exceeds its byte limit');
      chunks.push(value);
    }
  } catch (error) {
    await reader.cancel().catch(() => {});
    throw error;
  } finally {
    reader.releaseLock();
  }
  const bytes = new Uint8Array(length);
  let offset = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, offset);
    offset += chunk.byteLength;
  }
  let envelope;
  try {
    envelope = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes));
  } catch {
    throw new Error('Desktop save storage returned invalid JSON');
  }
  if (!response.ok || envelope?.ok !== true) {
    const message = envelope?.error?.message;
    throw new Error(
      typeof message === 'string'
        ? message.slice(0, 600)
        : `Desktop save storage failed (HTTP ${response.status})`,
    );
  }
  if (!Object.hasOwn(envelope, 'result')) {
    throw new Error('Desktop save storage omitted its result');
  }
  return envelope.result;
}

export function createDesktopStorage(
  descriptor = globalThis.window?.engineDesktop,
  pageUrl = globalThis.location?.href,
  fetchResponse = globalThis.fetch,
) {
  if (descriptor === undefined) return null;
  const endpoint = validateDescriptor(descriptor, pageUrl);
  const prefix = `desktop:${descriptor.app_id}:`;
  function validateId(id) {
    if (typeof id !== 'string' || !id.startsWith(prefix) || id.length === prefix.length) {
      throw new Error('Desktop save identifier does not belong to this app');
    }
  }
  async function request(action, payload = {}) {
    const response = await fetchResponse(endpoint, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ action, ...payload }),
      cache: 'no-store',
      credentials: 'omit',
      mode: 'same-origin',
      redirect: 'error',
      // WebKit turns Origin into "null" for same-origin POSTs using no-referrer.
      // Keep the server's exact Origin check without exposing the capability path.
      referrerPolicy: 'strict-origin',
    });
    return readEnvelope(response, action === 'get' ? SAVE_RESPONSE_BYTES : METADATA_RESPONSE_BYTES);
  }
  return Object.freeze({
    appId: descriptor.app_id,
    async get(id) {
      validateId(id);
      const item = await request('get', { id });
      if (item !== null && (item?.id !== id || typeof item.json !== 'string')) {
        throw new Error('Desktop save storage returned a different or malformed save');
      }
      return item;
    },
    async getAll() {
      const items = await request('get_all');
      if (!Array.isArray(items)) throw new Error('Desktop save storage returned an invalid list');
      for (const item of items) validateId(item?.id);
      return items;
    },
    async put(item, expectedRevision = undefined) {
      validateId(item?.id);
      return request('put', {
        item,
        ...(expectedRevision !== undefined ? { expected_revision: expectedRevision } : {}),
      });
    },
    async delete(id, expectedRevision = undefined) {
      validateId(id);
      return request('delete', {
        id,
        ...(expectedRevision !== undefined ? { expected_revision: expectedRevision } : {}),
      });
    },
  });
}
