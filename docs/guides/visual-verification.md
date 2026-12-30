# Verify what players see

A health counter can be correct in the simulation and invisible on screen.
[Article X](../../CONSTITUTION.md#article-x--verify-what-players-see) asks
for both kinds of evidence. Check the state, render the same inputs, and
look at the frames before approving a player-facing fix.

## Run a real example

Build the default SDK CLI once. From the repository root, run the scripted
Prism Dash example on a machine with a native graphics adapter or a supported
software adapter.

```sh
cargo build --locked -p engine_cli --bin kiln
target/debug/kiln loop --project examples/scripted-arcade --request-json '{"operation":"check","probes":0}' --compact
```

The [project policy](../../examples/scripted-arcade/checks/visual.json)
checks the player, the HUD and its text. The first checkpoint follows input 1.
The next triggers the first time health drops below three. The example captures
inputs 0, 1, 2 and 5, 6, 7. Inspect the HUD changing from `HP: 3` to `HP: 2`.
Hiding it can leave both declared gameplay tests green while the visual case fails.

Find `visual/health_display` in `result.cases`. Its `result` gives each
checkpoint's window and measured checks, plus the corresponding PNGs in
`frames[].output` relative to the project. The overall `result.visual.status`
is `passed`, `failed` or `unchecked`. An unchecked project has no authored
visual cases. A passing gameplay run alone makes no visual claim.
Inspect `result.passed` as well as the exit code. An unavailable renderer
cannot pass a required visual check.

In connected Studio, save edits and open **Tests → Check visuals**. Use the
selector or arrow buttons to move through the saved frames. Click a picture
to see it at full size. **Open visual report…** accepts JSON from `kiln loop`
or `kiln explore` for the connected project. **Open replay…** also offers
**View failure frames** when a recording has a visual counterexample.

## Author checkpoints

Place the plan in `checks/visual.json`. The gameplay loop loads it for
`check`, `watch` and `repair`. A request cannot override an installed plan.
Before installing one, you can pass the same object as `visual` to a check
or repair, or as `plan.visual` on a watch. Use `"declared":false` to run
only explicit checks and visual cases. Ordinary `kiln test` remains a
gameplay test. The loop is the combined check.

```json
{
  "viewport": [800, 450],
  "cases": [
    {
      "name": "opening",
      "scenario": "tests/playthrough.scenario.json",
      "checkpoints": [
        {
          "name": "first_input",
          "at": 1,
          "rules": [
            {
              "kind": "readable",
              "entity": "60000000-0000-4000-8000-000000000040",
              "contains": "HP:",
              "min_font_px": 16,
              "min_contrast": 4.5
            }
          ]
        }
      ]
    }
  ]
}
```

- A scenario is an inline scenario request or the path of a declared test in
  `engine.toml`. It retains its gameplay assertions, seed, actions and timing.
- Choose exactly one trigger per checkpoint. `at` counts completed inputs,
  starting at 0 before the first input. `when` is a scenario assertion,
  for example `{"path":"/resources/engine.script_state@1/globals/hp","op":"lt","value":3}`.
  Kiln finds its first match, repeats the tape for capture and checks that
  the event fired at the same boundary. An unreached event fails.
- Rules on a case apply at every checkpoint. Each checkpoint can add rules.
  Use stable entity UUIDs. Neighboring frames give context. Only the
  checkpoints run the element checks. Baselines cover all saved frames.
- A case may override the plan's viewport. Use separate named cases for
  different aspect ratios. The default is 800 × 450. Set `software` on the
  plan to request a software adapter. Check the actual renderer in the report.
- Use up to eight named checkpoints in total, 3,600 inputs per case,
  16 rules per checkpoint, four inspected entities per boundary and
  1–2,048 pixels per side. The plan reserves up to 48 Mi pixels for captures
  including neighbors. An expanded request or project plan must fit in 1 MiB.

| Rule | What Kiln checks |
| --- | --- |
| `visible` | At least `min_pixels` visible pixels (default 1). Set `fully_in_frame` to require the complete bounds. |
| `readable` | Painted text, available glyphs, fit, optional case-sensitive `contains`, `min_font_px` (12) and `min_contrast` (4.5). |
| `unobstructed` | Estimated coverage at or below `max_occlusion_percent` (0). |
| `no_overlap` | Both entities must be visible. Bounds may overlap by at most `max_overlap_percent` (0) of the smaller area. Supply the second UUID as `other`. |
| `inside` | Fully framed bounds within `rect`, a normalized top-left x, y, width and height. |

The native UI painter measures coverage with the actual clipped layers in
paint order. Text contrast compares the composited frame with a second render
that omits the selected glyphs. Kiln uses the lower tenth percentile of the
relative luminance ratios at glyph interiors. A transparent or covered label
can fail even if its authored color looks bright. This is a legibility estimate.
Accessibility still needs evaluation. For world entities, Kiln
compares the image with and without the entity, then estimates its unobstructed
area using an isolated render within the projected bounds. Translucency,
similar colors and lighting can affect that estimate. Inspect the screen.

## Keep the failure and its context

For renderable scenes, `explore` and the gameplay loop attach
`counterexample.visual` to reproducible gameplay failures. The frame at the
failure must reproduce the verified simulation hash. A reduced tape commonly
ends at the failure. Kiln labels a single extra neutral input used to show
what happens next. It never appends it to the exported regression. A fault
can leave only the last complete state. A boundary at either end of a tape
can have a missing neighbor. The report labels the window and context.
Capture failures and batch limits keep the gameplay evidence and give the
reason for missing images. Rerun one case to investigate. A visual case
failure carries its own `visual_counterexample` and scenario.

The CLI and MCP use the same `loop` operation. To inspect a particular image,
send `{"operation":"frame","png_sha256":"…"}` with a digest from `frames`.
MCP `kiln_loop` takes the operation inside `request` and returns an image
content part. The CLI returns base64 data. For this operation `passed` covers
retrieving a valid image. The visual verdict lives in the check report. Studio uses
`GET /api/visual/<png_sha256>`. Only digest-checked project images are served.
The manifest retains the exact scenario request, camera, input boundary,
tick, snapshot and checkpoint digests. Replay the manifest's `scenario` with
`kiln scenario` against the same revision. Capture checks the snapshot and
save state before and after rendering.

## Compare an intentional baseline

1. Run the check without a baseline. Inspect each PNG and record the visual
   case's `evidence_id`. A repair's review ID has a different purpose.
2. Add `"baseline":{"id":"…","channel_tolerance":0,"max_diff_percent":0}`
   to that case. The defaults require exact equality. Choose tolerances
   deliberately for your renderer and content.
3. For clean checkouts, copy the reviewed case's `<evidence_id>.json` and
   every referenced `<png_sha256>.png` from `.engine/evidence/visual/` to
   `checks/visual/` and commit that reviewed set. Unpinned local artifacts
   can disappear on cleanup. Never regenerate the baseline during a check.
4. Rerun the same case against a new revision. Inspect `baseline.frames[]`
   for changed pixel counts, percentages, bounds and heatmaps. Studio shows
   the pair side by side and can replace the current image with the heatmap.

A different input sequence, seed, scene path, viewport, renderer or checkpoint
timing makes the pair incomparable. Missing or modified evidence fails the
check. A watch revalidates saved evidence before reusing a result.

## Review a repair

A [guarded repair](gameplay-loop.md#repair-one-field) reruns all visual cases
on the staged scene. When the gameplay check passes but a visual case on that
scene fails, the repair can use `original_visual` directly. Supply the target
and proposals as usual. The built-in proposals can restore a hidden UI
element or increase a small font. Gameplay checks still run.

Player-facing proposals return `review_required`, `passed:false` and
`published:false` until reviewed. Inspect `verification.visual.original`,
`candidate`, `comparison` and the other cases. Each comparison pairs the
unedited game and the proposal at the same inputs. If a repair moves the
first hit from input 2 to input 6, `original_visual` keeps the failure at
input 2. Studio shows both games at inputs 5, 6 and 7 and labels the pair
**Aligned to candidate inputs**. The approval covers the original failure
and the matched pair. An authored baseline still has to match its own event
timing.

Review every relevant boundary, including unexpected changes elsewhere in
the image. In Studio, open the
preview, inspect each frame, enter the reviewer and observations, explicitly
approve and download the approval. This step writes no scene data.

For CLI or MCP, repeat the exact repair request and include `publish` with
a fresh `request_id`, the returned `preview_id` and the downloaded object as
`visual_review`. A reviewer using the frame operation can supply the same
fields after inspection. Use the exact `visual_review.evidence_id`, a named
`reviewer`, specific `notes` and `approved:true`. Kiln binds the decision to
the evidence and recomputes the proof before committing. A changed preview
requires a new review. Approval records the reviewer's statement. The engine
cannot establish that someone paid attention to the pictures.

## Scope of the evidence

The default SDK includes native capture. In a generated Rust project, add
`"engine_cli/native-capture"` to the existing `full-cli` feature in
`app_native/Cargo.toml`. Keep any other features the wrapper enables.

```toml
full-cli = ["engine_cli/full-cli", "engine_cli/native-capture"]
```

This keeps the lightweight feedback worker available for CPU-only runs.
For a wrapper without `full-cli`, enable `native-capture` directly on its
`engine_cli` dependency. Run `kiln build --project ROOT --profile dev --native-only`.
The selected executable must include the renderer. The watcher never invokes Cargo.
For one-off frames see [native feedback screenshots](native-feedback-capture.md).

The frames use the native offscreen renderer and shared native HUD at the
completed simulation state. Viewing them in Studio does not test browser
player pixels, device scaling, touch ergonomics, animation timing or audio.
Run [target-player verification](game-verification.md) where those matter.
Record the actual viewport, renderer and device along with remaining gaps.
