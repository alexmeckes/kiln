import assert from 'node:assert/strict';

// Observe only the bytes returned to the application's actual stream reader.
// Never clone/tee a Response, pull another chunk, replace a response, or issue an
// extra request. Hashing observation copies is deliberately outside app timing.
export async function installStreamObserver(page, expectedPaths) {
  await page.addInitScript(
    ({ expectedPaths }) => {
      const records = [];
      const hashes = [];
      const originalFetch = window.fetch.bind(window);
      window.__engineConsumedBodies = async () => {
        await Promise.all(hashes);
        return JSON.parse(JSON.stringify(records));
      };
      window.fetch = function (input, options) {
        const url = new URL(
          typeof input === 'string' || input instanceof URL ? String(input) : input.url,
          location.href,
        );
        const expected = url.origin === location.origin && expectedPaths[url.pathname];
        const signal = options?.signal || input?.signal;
        // An already aborted fetch rejects without ever issuing a request.
        if (!expected || signal?.aborted) return originalFetch(input, options);
        const record = {
          document_time_origin: performance.timeOrigin,
          document_url: location.href,
          url: url.href,
          method: options?.method || input?.method || 'GET',
          started_ms: Date.now(),
          sequence: records.length,
          readers: 0,
          read_calls: 0,
          bytes: 0,
          done: false,
          cancelled: false,
          overflow: false,
        };
        records.push(record);
        signal?.addEventListener(
          'abort',
          () => {
            if (!record.done) record.app_aborted_ms = Date.now();
          },
          { once: true },
        );
        return originalFetch(input, options).then(
          (response) => {
            record.status = response.status;
            if (!response.body) {
              record.error = 'No body';
              return response;
            }
            const originalGetReader = response.body.getReader.bind(response.body);
            response.body.getReader = function (...args) {
              record.readers++;
              const reader = originalGetReader(...args);
              const originalRead = reader.read.bind(reader);
              const originalCancel = reader.cancel.bind(reader);
              const chunks = [];
              reader.read = function (...readArgs) {
                record.read_calls++;
                return originalRead(...readArgs).then(
                  (result) => {
                    if (result.done) {
                      record.done = true;
                      record.completed_ms = Date.now();
                      if (!record.overflow) {
                        const bytes = new Uint8Array(record.bytes);
                        let offset = 0;
                        for (const chunk of chunks) {
                          bytes.set(chunk, offset);
                          offset += chunk.byteLength;
                        }
                        chunks.length = 0;
                        hashes.push(
                          crypto.subtle
                            .digest('SHA-256', bytes)
                            .then((hash) => {
                              record.sha256 = Array.from(new Uint8Array(hash), (b) =>
                                b.toString(16).padStart(2, '0'),
                              ).join('');
                            })
                            .catch((error) => {
                              record.hash_error = String(error);
                            }),
                        );
                      }
                    } else {
                      record.bytes += result.value.byteLength;
                      if (record.bytes <= expected.bytes) chunks.push(result.value.slice());
                      else {
                        record.overflow = true;
                        chunks.length = 0;
                      }
                    }
                    return result;
                  },
                  (error) => {
                    record.error = String(error);
                    throw error;
                  },
                );
              };
              reader.cancel = function (...cancelArgs) {
                record.cancelled = true;
                record.cancel_reason = String(cancelArgs[0] ?? '').slice(0, 256);
                return originalCancel(...cancelArgs);
              };
              return reader;
            };
            return response;
          },
          (error) => {
            record.error = String(error);
            throw error;
          },
        );
      };
    },
    { expectedPaths },
  );
  const documents = new Map();
  return {
    async capture() {
      const records = await page.evaluate(() => window.__engineConsumedBodies?.() ?? []);
      for (const record of records)
        documents.set(`${record.document_time_origin}:${record.sequence}`, record);
      return [...documents.values()];
    },
    records() {
      return [...documents.values()];
    },
  };
}

function assertAppAborted(body) {
  assert.equal(body.done, false);
  assert.match(body.error ?? '', /^AbortError/, 'Aborted fetch settled for another reason');
  assert(body.app_aborted_ms >= body.started_ms);
}

// CDP can report ERR_ABORTED after the fetch reader has delivered its entire
// response. Explain only an exact request instance, correlated by document
// loader and per-URL ordinal; this does not turn its transport outcome clean.
export function assessStreamFailures({ events, records, failures, expectedPaths, origin }) {
  const requests = events.filter((event) => event.event === 'request');
  const documents = requests.filter((event) => event.type === 'Document');
  const failed = events.filter((event) => event.event === 'failed');
  const result = {
    transport_clean: false,
    explained: [],
    cancelled: [],
    injected: [],
    unexplained: [],
  };
  const usedFailures = new Set();
  for (const failure of failures) {
    try {
      const matches = failed.filter((event) => {
        const request = requests.find((entry) => entry.id === event.id);
        return (
          !usedFailures.has(event.id) &&
          request?.url === failure.url &&
          event.error === failure.failure?.errorText
        );
      });
      assert(matches.length > 0, 'No matching CDP request failure');
      // Both event streams preserve failure order for a repeated URL.
      const networkFailure = matches[0];
      usedFailures.add(networkFailure.id);
      const request = requests.find((entry) => entry.id === networkFailure.id);
      if (failure.injection_id) {
        result.injected.push({
          request_id: request.id,
          injection_id: failure.injection_id,
          failure,
        });
        continue;
      }
      const url = new URL(request.url);
      const expected = expectedPaths[url.pathname];
      assert.equal(url.origin, origin);
      assert(expected, 'Failure is not a pinned payload');
      assert.equal(request.method, 'GET');
      assert.equal(request.type, 'Fetch');
      assert.equal(networkFailure.error, 'net::ERR_ABORTED');
      assert.equal(networkFailure.cancelled, true);
      const document = documents.filter((entry) => entry.loader === request.loader);
      assert.equal(document.length, 1, 'Request document loader is ambiguous');
      const origins = [...new Set(records.map((entry) => entry.document_time_origin))].filter(
        (time) => Math.abs(time - document[0].wall * 1000) < 100,
      );
      assert.equal(origins.length, 1, 'Application document observation is missing or ambiguous');
      const requestInstances = requests.filter(
        (entry) =>
          entry.loader === request.loader && entry.url === request.url && entry.type === 'Fetch',
      );
      const bodies = records.filter(
        (entry) => entry.document_time_origin === origins[0] && entry.url === request.url,
      );
      assert.equal(bodies.length, requestInstances.length, 'Request/body instance counts differ');
      const index = requestInstances.findIndex((entry) => entry.id === request.id);
      const body = bodies[index];
      // The application aborted its own unfinished fetch, as preloading does when a world is
      // replaced. The page's AbortSignal is the evidence: no server or network fault fires it.
      if (body.app_aborted_ms !== undefined && !body.done) {
        assert(
          Math.abs(body.started_ms - request.wall * 1000) < 250,
          'Request/body start times differ',
        );
        assertAppAborted(body);
        result.cancelled.push({
          request_id: request.id,
          failure,
          body,
          classification: 'application_aborted_unfinished_fetch',
        });
        continue;
      }
      assert(
        Math.abs(body.started_ms - request.wall * 1000) < 250,
        'Request/body start times differ',
      );
      const response = events.filter(
        (entry) => entry.event === 'response' && entry.id === request.id,
      );
      assert.equal(response.length, 1, 'Response is missing or ambiguous');
      assert.equal(response[0].status, 200);
      // Fetches of one URL that start together cannot be told apart by start time, so each of
      // them must have delivered the whole verified payload or been aborted by the page, which
      // cancels and at once repeats a preload when its plan changes.
      const overlapping = bodies.filter(
        (entry) => Math.abs(entry.started_ms - request.wall * 1000) < 250,
      );
      for (const entry of overlapping) {
        assert.equal(entry.document_url, document[0].url);
        assert.equal(entry.method, 'GET');
        if (entry !== body && entry.app_aborted_ms !== undefined && !entry.done) {
          assertAppAborted(entry);
          continue;
        }
        assert.equal(entry.status, 200);
        assert.equal(entry.readers, 1);
        assert.equal(entry.done, true);
        assert.equal(entry.cancelled, false);
        assert.equal(entry.overflow, false);
        assert(!entry.error && !entry.hash_error, 'Reader or observer hash failed');
        assert.equal(entry.bytes, expected.bytes);
        assert.equal(entry.sha256, expected.sha256);
      }
      result.explained.push({
        request_id: request.id,
        failure,
        request,
        response: response[0],
        body,
        overlapping_fetches: overlapping.length,
        expected,
        classification: 'reader_completed_verified_payload_with_CDP_abort',
      });
    } catch (error) {
      result.unexplained.push({ failure, reason: String(error.message || error) });
    }
  }
  for (const event of failed) {
    if (!usedFailures.has(event.id))
      result.unexplained.push({
        failure: event,
        reason: 'CDP failure has no matching Playwright request outcome',
      });
  }
  result.transport_clean =
    result.explained.length === 0 &&
    result.cancelled.length === 0 &&
    result.unexplained.length === 0;
  return result;
}

export async function observeNetwork(page) {
  const client = await page.context().newCDPSession(page);
  await client.send('Network.enable');
  const events = [];
  client.on('Network.requestWillBeSent', (event) =>
    events.push({
      event: 'request',
      id: event.requestId,
      loader: event.loaderId,
      url: event.request.url,
      method: event.request.method,
      type: event.type,
      wall: event.wallTime,
      timestamp: event.timestamp,
    }),
  );
  client.on('Network.responseReceived', (event) =>
    events.push({
      event: 'response',
      id: event.requestId,
      status: event.response.status,
      url: event.response.url,
      timestamp: event.timestamp,
    }),
  );
  client.on('Network.loadingFailed', (event) =>
    events.push({
      event: 'failed',
      id: event.requestId,
      error: event.errorText,
      cancelled: event.canceled === true,
      timestamp: event.timestamp,
    }),
  );
  client.on('Network.loadingFinished', (event) =>
    events.push({
      event: 'finished',
      id: event.requestId,
      encoded_bytes: event.encodedDataLength,
      timestamp: event.timestamp,
    }),
  );
  return events;
}

// A console line names a URL, not a request, and one test can inject several 503s for
// the same URL within a second. Excuse a line only when every 503 it could describe was
// injected, and let each response excuse one line, so a real 503 still fails the check.
export function markInjectedConsoleErrors(run) {
  const used = new Set();
  for (const error of run.console_errors) {
    if (!/server responded with a status of 503/.test(error.text)) continue;
    const gap = (response) => Math.abs(response.at_ms - error.at_ms);
    const candidates = run.responses
      .filter(
        (response) =>
          response.url === error.location.url && response.status === 503 && gap(response) < 1000,
      )
      .map((response) => ({
        response,
        control: run.controlled_requests.find(
          (entry) => entry.kind === 'unavailable' && entry.request_id === response.request_id,
        ),
      }));
    if (candidates.some(({ control }) => !control)) continue;
    const match = candidates
      .filter(({ response }) => !used.has(response))
      .sort((a, b) => gap(a.response) - gap(b.response))[0];
    if (!match) continue;
    used.add(match.response);
    error.injected = true;
    error.injection_id = match.control.injection_id;
  }
}
