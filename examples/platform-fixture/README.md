# Platform fixture

A small exportable game that registers `engine_platform` with a manifest of three analytics
events (`heartbeat`, `milestone`, `burst`) and one system that emits them on a tick cadence.
It exists for the web telemetry check (`scripts/check-ship-telemetry.mjs`, WEB-6) and is
reused by PS-8. It adds no placement, product, `platform.toml` or release configuration.

```sh
cargo build -p engine_cli --locked -j2
./scripts/build-web.sh
target/debug/engine export --target web --shell ship --project examples/platform-fixture \
  --scene scenes/main.scene.json --web web --output /absolute/new/dir
```

The export carries no `platform.json` yet (PS-6): the check writes one next to
`index.html`. The game emits only while the host reports the `analytics` facet as allowed;
holding `KeyE` emits a `heartbeat` regardless, so a check can prove the host's own gate.
