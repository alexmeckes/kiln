# Typed UI controls and localization

The UI system supplies native form controls with values owned by Rust. Browser
text drafts, composition, caret and focus remain device state. Completed edits
enter `InputState.messages`, validate at a fixed tick and update a checkpointed
value. Plugins can read that value or the current-tick `ui.changed` event. No
browser callback writes arbitrary components or resources.

[Virtualized collections](ui-collections.md) add fixed-height lists/grids with up to
4,096 stable items and a bounded visible cell pool using the same edit/save path.

## Author controls

Attach `engine.ui_widget@1` alongside `engine.ui@1`. The UI text is its accessible
label; a separate text entity may provide a visible label. Existing UI layout,
clipping and focus order apply. The widget exclusively owns input on its entity:
click actions and `engine.ui_control@1` hold/stick controls cannot coexist with it.

```json
{
  "control": {
    "kind": "text_entry",
    "initial": "Pilot",
    "max_bytes": 64,
    "multiline": false
  },
  "disabled": false,
  "read_only": false
}
```

| Kind | Authored fields | Runtime value |
| --- | --- | --- |
| `text_entry` | `initial`, `max_bytes` 1–4096, `multiline` default false | `{ "kind":"text", "value":"Pilot" }` |
| `toggle` | Boolean `initial` | `{ "kind":"toggle", "value":true }` |
| `slider` | `initial`, `min`, `max`, positive `step` | `{ "kind":"number", "value":0.5 }` |
| `select` | Initial option ID and `options` | `{ "kind":"selection", "value":"high" }` |
| `list` | Initial option IDs, `options`, `max_selected` | `{ "kind":"selections", "value":["map","torch"] }` |

Options are `{ "id":"high", "label":"High", "disabled":false }`. A control
admits 1–128 unique option IDs; IDs are at most 96 bytes and labels 1024 bytes.
Lists require unique selected IDs and respect `max_selected`. Disabled options
can retain their initial value but cannot be newly submitted. Slider bounds are
finite within ±1e9; there are at most one million step intervals. Values must
fall on the min-relative step grid, with tolerance 1e-7 in interval units. Invalid
values are rejected rather than rounded or clamped. Text limits count UTF-8
bytes; control characters are rejected except LF in multiline entries.

The runtime initializes `engine.ui_widget_state@1` once:

```json
{
  "value": { "kind":"text", "value":"Pilot" },
  "revision": 0,
  "last_edit": null
}
```

After an attempted edit, `last_edit` contains `tick`, `accepted` and a bounded
`reason` (null on success). The revision advances for each admitted message,
including a valid same-value write. Rejected messages preserve both value and
revision. Invalid data never quarantines the engine merely because a device sent
an invalid edit; trusted plugin corruption still fails normal state validation.

## Submit deterministic edits

Native scenarios, debugger inputs and Wasm `action_step` use the same ordered
message envelope:

```json
{
  "actions": {},
  "messages": [{
    "channel":"engine.ui.edit@1",
    "entity":"b9000000-0000-4000-8000-000000000001",
    "payload":{
      "expected_revision":0,
      "value":{"kind":"text","value":"New pilot"}
    }
  }]
}
```

The core transport allows 32 messages and a 64 KiB total input envelope,
canonical entity UUIDs, bounded channels and JavaScript-safe JSON numbers. Empty
messages serialize exactly like legacy action input. `Engine::advance` and Wasm
`action_step` hold actions throughout a multi-tick call but deliver messages only
to its first tick. Supplying a fresh message on each individual tick is explicit
repetition. Rust helpers `ui_edit_message` and `ui_locale_message` construct the
same wire shapes.

`features.ui_widgets` processes messages before `features.ui`. Edits require the
observed value revision and a visible, enabled, writable control. Malformed
payloads, stale revisions, absent controls and constraint failures emit
`ui.edit_rejected`; admitted values emit `ui.changed`. Events are retained history,
so consumers must filter `event.tick == context.tick`. Value revisions and edit
receipts survive checkpoints. Preparing or inspecting layout does not advance a
revision or apply a device draft.

The browser coalesces one latest completed value per entity per fixed tick and
bounds its queue to 32 entities/48 KiB, reserving transport space for actions.
When [input contexts](input-contexts.md) request a capture reset, the host sends
at most 31 widget edits alongside it and retains the remaining edit for the next
sample. Overflow is reported without growing the queue. IME composition submits only its
completed value; duplicate `input`/`change` notifications coalesce. Ordinary blur preserves completed edits until the next tick and cancels active
composition. Explicit cancel, hidden/disabled/read-only changes, host disable and scene replacement discard
unsubmitted drafts. Detached nodes cannot submit to a replacement control.
Focused form fields suppress gameplay keyboard samples. Native controls own
editing arrows and selection; Tab/Escape use the engine focus order. Native
checkbox/range/select widgets supply platform accessibility and keyboard behavior;
this is not a complete accessibility certification. Read-only nontext controls
are disabled in the DOM; read-only text remains selectable.

[Modal focus scopes](ui-focus.md) also gate widget edits at commit time. Covered
controls reject already queued edits; device drafts are cancelled when blocked.

## Localized labels

`engine.ui_locale@1` lives on an explicit catalog entity, which can be included in
a prefab. It defines up to 16 named locale dictionaries, 512 keys per dictionary,
4096 bytes per template, a combined 256 KiB key/template budget and at most four
ordered fallback locales. The browser never selects a locale implicitly.

```json
{
  "initial":"en",
  "fallbacks":["en"],
  "dictionaries":{
    "en":{"settings":"Settings for {name}"},
    "fr":{"settings":"Réglages pour {name}"},
    "de":{}
  }
}
```

A label adds `engine.ui_localized@1`:

```json
{
  "catalog":"b9000000-0000-4000-8000-000000000011",
  "key":"settings",
  "arguments":{"name":"Pilot"}
}
```

The catalog UUID is an explicit remappable prefab reference. Keys, locale names
and argument names use 1–96 ASCII letters/digits, `_`, `-` or `.`. There are at most
16 arguments of 1024 bytes each. `{name}` substitution is a single pass: argument
text is literal, with no HTML or recursive evaluation. Arguments must exactly
match placeholders. Missing keys, unmatched braces and outputs above 8192 bytes
fail explicitly. Scene admission validates every selectable locale, including
its fallbacks. Localized labels cannot also use a resource binding or explicit
rich spans. Empty measured-text spans remain supported.

`engine.ui_locale_state@1` holds `selected` and `revision`. Submit channel
`engine.ui.locale@1` to the catalog entity with
`{"expected_revision":0,"selected":"fr"}`. All dependent labels are validated
before committing. Rust `set_ui_locale` shares this contract. Failed edits emit
`ui.locale_rejected` and retain the locale; success emits `ui.locale_changed`.
The next `features.ui` pass resolves labels without changing their authored text.

Layout observations include the widget state and a `localization` report:
`catalog`, `key`, `selected`, `resolved`, `used_fallback`, and resolved `text`.
`engine ui-layout` therefore exposes exact values and locale/fallback decisions
without game startup. Measured text uses the resolved label, so changing locale
updates intrinsic widths, wrapping and browser text immediately. Ordinary guarded
scene operations author controls and dictionaries; their original document and
catalog guards remain required.

[Cardinal plural messages](text-shaping.md#cardinal-plural-messages) extend literal templates with a named integer count and explicit category forms. Reports retain the chosen category, form and rule locale. Opt-in authored-font shaping provides bidi and complex-script glyph placement. Gender expressions and date/number formatting remain unsupported.

## Verification

The source fixture is `scripts/fixtures/ui-controls.scene.json`. It contains all
five controls, disabled/read-only cases and measured localized labels. The tests
exercise Unicode limits, invalid values, stale guards, absent/disabled ownership,
checkpoint continuation, fallback and input transport bounds.

```sh
cargo test -p engine_features --test it --locked -- ui_widgets::
node scripts/check-ui-widgets-host.mjs
node crates/engine_features/examples/verify_ui_widgets.mjs
```

The conformance helper compares complete native/Wasm checkpoints and layout
reports across admitted and rejected edits and locale changes, including exact
continuation after restore. It writes generated evidence to
`target/ui-widgets-conformance`; it does not claim browser behavior.

After rebuilding `web/pkg`, run `scripts/serve-render-capabilities.py --port PORT`
and open `/ui-controls-capabilities.html?backend=webgpu` and `?backend=webgl` on
that task-owned port. `WasmSimulation.ui_preview` uses an isolated UI schedule
with no game callbacks or audio devices. The fixture checks real native form
controls, IME event admission, locale-driven measured text, original source
preservation, forged read-only/stale rejections and saved continuation while
rendering with the selected GPU backend. Synthetic IME events establish the
contract, not compatibility with every physical input method or mobile device.

## Native desktop adapter

The native player now accepts the same five typed controls and emits the same
revision-guarded edits. See [native controls, text and limits](ui-visuals.md#native-typed-controls)
for device behavior and the combined acceptance command. Browser native form
controls and the Rust-painted desktop widgets have different presentation chrome.
