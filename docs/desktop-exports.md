# Windows and macOS game exports

Desktop export packages the same standalone Wasm game, renderer, assets and save
validation inside a Rust window. Wry uses the system WKWebView on macOS and
WebView2 on Windows. No editor or development service is needed to play. Web
export remains the default.

## Build and launch

Build on the target operating system with the pinned Rust toolchain and its
native linker. macOS needs Xcode Command Line Tools. Windows needs the MSVC C++
build tools, WebView2 Runtime, and Git Bash for `scripts/build-web.sh`. The output
uses the host Rust architecture; cross-compilation and universal macOS binaries
are not offered by this operation.

```sh
cargo build -p engine_cli --locked
./scripts/build-web.sh

# On macOS:
target/debug/engine export --project examples/action-game \
  --scene scenes/hub.scene.json --web web --target macos \
  --app-id com.example.signal-run --app-name "Signal Run" --app-version 1.0.0 \
  --output examples/action-game/exports/macos-1

# On Windows, from Git Bash:
target/debug/engine.exe export --project examples/action-game \
  --scene scenes/hub.scene.json --web web --target windows \
  --app-id com.example.signal-run --app-name "Signal Run" --app-version 1.0.0 \
  --output examples/action-game/exports/windows-1
```

The output directory must not exist. An independent project is compiled for
release automatically; exporting preserves its selected development preview.
The first export compiles the shell into the project's isolated
`.engine/desktop-target` cache. Further exports reuse Cargo's cache. Build inputs,
host target triple and executable hash are recorded separately from the game's
application identity. Scene locks are released before shell compilation.

Open `Signal Run.app` on macOS. On Windows, run `engine-game.exe` beside its
`desktop.json` and `player/` directory. Keep the entire Windows folder together.
Both layouts find resources relative to the executable and can be moved.
`export-manifest.json` records the relative launch path, executable, payload
hashes, game build, shell build, runtime requirement and signing status.

The declared runtime targets are macOS 13 or newer and Windows 10 or newer with
WebView2 Runtime. WebGL2 is the default backend. `--backend webgpu` or `auto` is
available when the system WebView supports it; selecting it does not promise
support on older operating systems. `--width` and `--height` set the initial
window size (default 1280 by 720).

## Agent and Studio operations

`engine project --project ROOT` exposes `capabilities.export_targets`: the host,
available targets, unavailable-target reasons, runtime requirements and required
desktop identity. Choosing an unavailable target returns
`export_target_unavailable` before compilation. Missing or invalid metadata
returns `invalid_export_options`.

CLI, MCP `engine_export`, and HTTP `/api/export` call the same project operation.
For MCP/HTTP the added fields are flat, alongside `path` and `output`:

```json
{
  "path": "scenes/hub.scene.json",
  "output": "exports/macos-1",
  "target": "macos",
  "app_name": "Signal Run",
  "app_id": "com.example.signal-run",
  "app_version": "1.0.0",
  "backend": "webgl"
}
```

MCP/HTTP output paths remain confined to the project. Studio's Export dialog
offers the same targets, marks unavailable choices, and displays the resulting
launch path. Omitting `target` preserves the web-export contract.

`app_id` is an explicit, stable lowercase reverse-DNS name. Keep it unchanged
across releases. Display names use 1–80 portable ASCII characters; versions use
three nonnegative numeric components. These constraints are shared between
export validation and native package startup.

## Saves and runtime boundaries

Desktop Save/Load uses native files scoped to the current user and `app_id`:

- macOS: `~/Library/Application Support/APP_ID/saves/`
- Windows: `%LOCALAPPDATA%/APP_ID/saves/`

Save filenames are hashes of the logical slot identity. Writes are atomic and
serialized across app processes. The store permits 64 slots, each containing at
most 8 MiB of save JSON, with an additional 9 MiB encoded request/record bound.
Listings contain bounded metadata. The game's Rust candidate validation still
decides whether a save can be restored. Exact checkpoints keep their same-build
rules. Separate [durable progress](progress-saves.md) slots hold at most 1 MiB,
require an observed revision for replacement, and use the game's explicit
versioned contract to prepare migration before a fresh runtime is admitted.

Each launch serves a verified, immutable player payload from a fresh loopback
port and random capability path. Saves therefore do not depend on the port or
the location of the app. The native adapter exposes only bounded save operations;
there is no general filesystem, process or project-authoring bridge. Navigation,
new windows, downloads and WebView permission requests are restricted. Audio
retains the player's explicit user-gesture unlock.

Packages admit at most 4,096 payload files, 128 MiB per file and 256 MiB of player
content. All admitted files are read and hashed before opening the window, then
served from memory. The launch check detects corruption; it is not a publisher
signature, since someone able to replace the package can also replace its
manifest. Complete worlds, all referenced assets and bounded `CREDITS.md`
attribution are inherited from ordinary web export.

## Verification and distribution

```sh
cargo test -p engine_desktop --locked
cargo clippy -p engine_desktop --features shell --all-targets --locked -- -D warnings
node scripts/check-desktop-storage.mjs
# Optional networking regression with installed Playwright Chromium and WebKit:
node scripts/check-desktop-storage-browser.mjs test-results/desktop-network
python3 scripts/check-desktop-export.py --output test-results/desktop-local
```

The acceptance script builds through the public export operation, moves the
package, verifies its payload, launches the real native WebView, saves, exits,
relaunches, loads and compares the complete state. It also rejects output
collisions and a deliberately corrupted copy. `--project ROOT --scene SCENE`
checks an independent game. Reports and process logs stay in the fresh output
directory. `--verify-only` skips the native window and explicitly limits the
evidence to packaging. Native smoke needs an interactive desktop.

The application supports `--verify` for bounded JSON startup diagnostics without
opening a window. `--smoke-report PATH --smoke-phase ready|save|restore` is an
opt-in acceptance mode using existing player controls and observations;
`--data-dir PATH` isolates acceptance saves. It is not exposed in normal play.
The [acceptance record](desktop-export-acceptance.json) records a successful
October 8, 2026 native macOS arm64 run through the public-export arena fixture.
The real WKWebView rendered with Apple GPU/WebGL, advanced gameplay, saved, exited,
and loaded in a new process on a different loopback port. Complete snapshots and
saved JSON matched exactly. Receipt coverage, relocation, output collision and
corruption checks also passed. Reports are retained under
`test-results/desktop-progress-macos-20261008-1/`. Earlier locked-Mac failures remain
in the record as history.

This run does not establish physical native input, audible output, or a complete
production campaign; the audio context remained gesture-locked. Native Windows
WebView behavior remains unverified. The desktop workflow defines independent
macOS and Windows jobs, but its recorded run was blocked before execution by
account billing limits. Windows cross-target Rust checking on macOS establishes
compilation only.

Exports are unsigned application bundles/portable folders. This milestone does
not produce DMG/MSI installers, install WebView2, sign with a publisher identity,
notarize, auto-update or submit to stores. Use Apple's
[Developer ID distribution process](https://developer.apple.com/developer-id/)
for downloaded Mac releases; Windows distribution must account for
[WebView2 deployment](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution).
Those release steps need the publisher's credentials and policy.

See `crates/engine_desktop` for runtime/package/storage contracts,
`crates/engine_cli/src/export.rs` for packaging, and
`crates/engine_cli/src/toolchain/desktop.rs` for shell build identity.
