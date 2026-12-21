# Platform fixture

A small exportable game that registers `engine_platform` with a manifest of three analytics
events (`heartbeat`, `milestone`, `burst`) on a tick cadence and one rewarded placement that credits a wallet.
It exists for the web telemetry check (`scripts/browser/check-ship-telemetry.mjs`, WEB-6) and is
reused by PS-8. Its `platform.toml` declares the web consent sheet and an example HTTPS endpoint.

```sh
cargo build -p engine_cli --locked -j2
./scripts/build-web.sh
target/debug/engine export --target web --shell ship --project examples/platform-fixture \
  --scene scenes/main.scene.json --web web --output /absolute/new/dir
```

The exporter writes `platform.json` next to `index.html`. The browser check reads it and
substitutes a local endpoint for the run. The game emits only while the host reports the `analytics` facet as allowed;
holding `KeyE` emits a `heartbeat` regardless, so a check can prove the host's own gate.

## Check reward delivery across a save

Build the matching dev pair once. The second command exercises the ordinary
scenario entry point, compares native and Wasm snapshots, and reloads both saves.
It also redelivers the recorded grant after restoration and checks the duplicate
receipt and final wallet.

```sh
target/debug/engine build --profile dev --project examples/platform-fixture > /tmp/platform-fixture-build.json
node examples/platform-fixture/tools/check-reward.mjs examples/platform-fixture /tmp/platform-fixture-build.json
```

The seeded case is [reward.scenario.json](tests/reward.scenario.json). The manifest
declares its [resolved tape](tests/reward.resolved.scenario.json), and the platform
session uses a resolved tape too, so scene-change evaluation can consume the complete
suite without running a host. The reward helper checks that the declared tape still
matches the seeded policy. To refresh a tape after changing its policy, run the seeded
scenario and save its `result.resolved_request`; rerun native/Wasm verification. A full
`engine scenario` result exposes a compact `resolved_request` tape for replay.
The scenario uses the current `{ "platform": { "policy": ... } }` contract.
The rewarded placement is exercised through the mock host; browser and desktop
players have no live ads provider, which `engine doctor` reports explicitly.
