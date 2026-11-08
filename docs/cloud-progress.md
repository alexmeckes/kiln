# Guarded cloud progress

Cloud sync stores the existing `engine-progress-save` envelope. It never transfers
exact checkpoints, physics state, credentials or a live runtime. The shared Studio
and player progress panel compares the local and remote copy, then offers an
explicit upload or download. No timestamp-based winner or game-data merge is inferred.
A downloaded copy must still be inspected and loaded through the ordinary current
Rust migration/admission flow. See [durable progress](progress-saves.md).

## Host the service

Run the SDK service independently of any game build:

```sh
engine cloud-progress-serve --store /PRIVATE/progress-store \
  --credentials /PRIVATE/progress-credentials.json --port 4199 \
  --proxy /PRIVATE/progress-proxy.json
```

Credentials configuration contains 1–256 records:

```json
{"credentials":[{"token_sha256":"SHA256_OF_RANDOM_BEARER_TOKEN","account":"account-id","game_id":"games.example"}]}
```

Issue at least 32 random bytes as a bearer token; distribute it through your own
account/login system. Store only its lowercase SHA256 in the server configuration.
The service maps the credential to the account and game; neither identity is
accepted from request bodies. Rotate/revoke credentials by replacing the private
configuration and restarting the service. It provides scoped credential admission,
not an identity provider, signup UI or account-recovery system. Keep configuration,
store and backups private. Only one process can own a store; file replacement and
retry receipts are durable under its lease.

The listener binds only `127.0.0.1`. Production uses the same-host HTTPS proxy
contract from [multiplayer](multiplayer.md): exact public `origin`, separate
64-character hexadecimal `bridge_token`, preserved public Host/Origin, and proxy
injection of `X-Forwarded-Proto: https` and `X-Engine-Proxy-Token`. Strip incoming
copies of those proxy headers. Route `/cloud-progress` through that proxy under
the **same HTTPS origin** as the player. The browser rejects cross-origin endpoints,
redirects, embedded URL credentials, query strings and fragments. Local development
may use `http://127.0.0.1:PORT/cloud-progress`; the direct service checks exact Host
and Origin. Production TLS termination, login/token issuance, reverse-proxy request
limits, backups and deployment remain host responsibilities. A desktop shell needs
a host transport arrangement; its local save adapter is not a cloud proxy.

The browser access token stays in memory, and its password field clears after
connection setup. It is never written to IndexedDB, scenes, saves or URLs. Leaving
the page clears the credential and any uncertain in-memory request. After reopening,
inspect both copies before another write; never guess whether an interrupted write
committed.

## Protocol and conflict review

All operations use `POST /cloud-progress`, `Content-Type: application/json`,
`Authorization: Bearer TOKEN`, and the exact service Origin. JSON rejects duplicate
keys. Responses have `{ok:true,result}` or `{ok:false,error:{code,message}}`.

```json
{"action":"inspect","slot":"progress"}
```

Inspection returns account/game/slot, opaque decimal-string `revision`, exact-byte
SHA256 `content_hash` and original `json`. A never-written slot has null revision;
a deletion has a **non-null revision and null content**. Upload sends original
save text, a fresh UUID request ID and the original observed remote revision:

```json
{"action":"write","slot":"progress","request_id":"UUID","expected_revision":null,"save_json":"ORIGINAL_PROGRESS_JSON"}
```

`remove` takes the same slot/request ID/revision without `save_json`. Deletions
retain tombstones so an old absence guard cannot become valid again. Revisions
increase per account/game and never come from device timestamps. The server validates
the bounded envelope, checksum and game identity; current game-domain compatibility
is validated by Rust in the client before loading.

A conflict is HTTP 409 `cloud_conflict`. The UI retains the losing local copy and
requires a fresh comparison and deliberate direction. Download rechecks the reviewed
remote revision and migration hash, then uses the **original local slot revision**
for one IndexedDB/native storage transaction. This transfers a reviewed snapshot;
it is not an atomic transaction spanning two devices. It never starts or replaces
the running game. Upload also rechecks the observed local slot before sending.

State and successful request receipts publish in one atomic file replacement.
Retry an uncertain request with the **same UUID and identical payload**. Reuse with
different content fails. The browser keeps one pending write after a timeout,
transport error or server 5xx and offers Retry pending upload. A replay returns the
original receipt, which may describe an older revision; compare again to see the
current remote state. No background writes or automatic conflict resolution occur.

## Bounds and evidence

Each account/game has 16 named slots (including tombstones), 128 recent successful
request receipts, at most 1 MiB per progress envelope and a 20 MiB serialized store.
HTTP bodies/responses are bounded to 8 MiB to accommodate JSON string escaping;
requests time out after 15 seconds in the browser. After receipt eviction an old
retry conflicts against its obsolete guard rather than applying twice. The service
rewrites the bounded account/game file per mutation; it is intended for small game
progress, not high-frequency state replication or an unbounded object store.

```sh
cargo test -p engine_cli --test it --locked -- cloud_progress::
cargo build -p engine_cli --locked
node scripts/check-progress-cloud.mjs
mkdir -p test-results
cargo run -p engine_cli --example cloud_progress_fixture --locked > test-results/cloud-saves.json
node scripts/check-progress-cloud-browser.mjs test-results/NEW_CLOUD_DIRECTORY test-results/cloud-saves.json
```

The browser helper requires an explicit saves JSON path and a fresh output directory.
It validates that input before creating temporary credentials. TLS setup failures
also run cleanup and retain a failure report. It uses the current CLI, real Chromium/WebKit and independent
IndexedDB contexts, with a local HTTPS proxy. It checks authentication, two-writer
conflicts, reviewed downloads and lost committed receipts. Its migration callback
is a fixture; existing progress conformance establishes Rust migration semantics.
It removes temporary TLS keys/credentials and stops its server in `finally`, keeps
reports/screenshots/store data, and builds no game or separate cache. A self-signed
local certificate exception is fixture-only, not deployment evidence.
