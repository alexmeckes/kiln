# Fresh agents on game design and replay

Recorded 2026-12-29. The [earlier baseline](BASELINE.md) left little room to distinguish working mechanics from interesting decisions. This [development study](README.md) added four open design briefs and repeated three existing tasks. We used a prebuilt release CLI, three independent sessions per task and a 20-minute budget per session. Every scheduled attempt counts.

**The original grader passed 17 of 21 submissions.** Rechecking the same files with a corrected timing probe passed 18. All 21 projects passed their own registered tests. Three rhythm games handled the requested keys but used different logical action names. Six additional trials are reported separately below.

| Task | Frozen | Corrected | Median CLI calls | Median reply bytes |
| --- | ---: | ---: | ---: | ---: |
| Add a choice to Prism Dash | 3/3 | 3/3 | 20 | 1,734,498 |
| Make one patrol hunt the runner | 2/3 | 3/3 | 70 | 220,465 |
| Balance a twelve-beat score attack | 0/3 | 0/3 | 15 | 677,712 |
| Trade daylight for protection | 3/3 | 3/3 | 16 | 64,735 |
| Find the last safe steering input | 3/3 | 3/3 | 10 | 34,297 |
| Build a one-button timing game | 3/3 | 3/3 | 12 | 354,739 |
| Add a timed shield | 3/3 | 3/3 | 15 | 53,942 |

## What the replays revealed

- **Choice.** All three agents changed dash recharge. One traded health for it and two traded running speed. The replays confirm that the options produce different results. A reviewer should try both and judge how differently they play.
- **Hunter.** All 42 combinations of direction, approach length (36–42 inputs) and game yielded a hit when stationary and a successful sidestep after the warning. The original test compared the hunter’s positions between runs with opposite steering at first contact. In one right-hand approach the hunter started beside the target. The two paths were only 0.16 units apart at input 98, then 3.46 apart at 113. The corrected grader compares the same two runs at contact and 15 and 30 inputs after damage. A fixed sweep still fails. Only this grade changed.
- **Rhythm.** The brief gave the names `tap` and `restart` in parentheses. All three submissions mapped Space to `dash` and R to a movement action. The `tap` replay faulted. Replaying through simulated Space and R instead passed the timing, hold, mash, recovery and restart checks in all three. In a separate sweep we tested 49 constant offsets and 20 rapid-press patterns per game using each scene's action for Space. All specified bands held and every mash lost. The brief left room for different interpretations of the action names.
- **Lantern.** All three designers chose a ten-second price. Removing the lantern from each submitted win caused one scare. The ferry still delivered all three passengers and had 73.2 seconds left instead of 63.2. The original safe route left 74.53. The light stopped a scare. None of these wins required it. When would a player gain enough from avoiding a scare to justify the cost?

## Feedback and discovery

The rescue prompt, starter and references matched the earlier discovery branch. All three agents used `why` and `branch` and found the safe change after 105 inputs. Median calls fell from 17 to 10 and median reply volume from 1,958,055 to 34,297 bytes. The shield task used the same inputs as the first baseline and fell from 9,929,802 to 53,942 bytes. For the simpler timing game the starter README changed. The three new attempts had no discovery errors.

The median obscures one outlier. One hunter session requested 69 full feedback reports, including 49 failed probes. These totaled 47.3 MB before shell filtering. The agent also made 18 requests without the required assertions.

We replayed identical requests with release builds of `0efe8704` and `a6127220`. Each row uses `--compact`. The first two totals cover all four Firefly Ferry cases. The negative control changed a shield cooldown from 90 to 91 ticks. The same five tests failed out of ten. Every available pre-change hash, assertion value and restore verdict matched.

| Request | Previous bytes | Updated bytes |
| --- | ---: | ---: |
| `scenario` | 1,286,509 | 4,600 |
| `feedback` | 1,287,889 | 5,913 |
| Failing shield `test` | 5,323,587 | 16,485 |
| Passing ferry `test` | 1,284 | 5,430 |

The passing suite grew because each result now carries hashes and assertion evidence. On the timing game starter, `inspect --summary --compact` went from 308,109 bytes at `db493b0d` to 1,117 at `a6127220` by omitting the full catalog and schedule. Byte counts can vary slightly with timings. These measurements cover CLI output only.

## Additional trials

We ran the same hunter and rhythm briefs three more times each using revision `906661b4`. The starter scenes, timing, budgets and prompts matched. The CLI changed, as did the controller reference and the hunter starter README. The comparison cannot isolate the effect of any one change.

| Task | Passed | Median CLI calls | Median reply bytes |
| --- | ---: | ---: | ---: |
| Rhythm | 3/3 | 15 | 73,169 |
| Hunter | 1/3 | 82 | 201,145 |

All three rhythm submissions bound the requested actions. The 63 simulated-key replays matched the corresponding logical inputs. All three also met the specified score bands and mash limits across 69 exploratory patterns each.

Two hunter submissions used `device_inputs` in a registered win. The brief requested a keyboard playthrough and the shared instructions required logical input. Both submissions failed that requirement. We left the grades intact. In a separate check the original key recordings won, the equivalent logical actions produced identical hashes and a different seed still yielded a win. All 42 approach and sidestep pairs worked across the three games. Each game's registered tests passed.

The hunter agents made 57 requests missing the assertions field and 23 with an empty list. The [starter example](../../../examples/scripted-arcade/README.md) now shows a complete `exists` probe. Future design briefs name the expected input format explicitly. These edits came after the six attempts.

## Checks on the updated engine

One rhythm game passed its own tests while `health` reported a missing HUD. Its script looked up a label that existed only in the authored scene. Scene checks now provide that context without executing neighboring scripts. All 27 projects passed the new health check and all 328 registered tests passed. A missing target still triggers a diagnostic.

Sharing scene setup at `4b54115e` preserved all 636 script reports from `a6127220` across the 27 scenes at 0, 1, 10 and 120 ticks, including fuel and diagnostics. We timed `script-check --scene` for ten ticks on synthetic scenes using 33 interleaved runs per release build. With 1,000 entities and 32 scripts looking up a neighbor by label, median elapsed time fell from 289 to 110 ms and CPU time from 280 to 124 ms. With 40 entities and eight scripts it fell from 24 to 18 ms elapsed. Scripts that only used their own state showed mixed results, from 60 to 57 ms in the large scene and 21 to 23 ms in the small one. These local measurements cover validation under variable load.

The local CLI can now trace, branch and check drafts in [the recommended scratch directory](../../../docs/guides/scenario-feedback.md). The service interfaces still reject hidden paths. We also replayed 111 cases from the [earlier baseline](BASELINE.md) through `scenario --compact`. All final hashes matched, including 108 cases that also checked checkpoint restoration.

We loaded 54 native saves in Wasm, one per input format per game, using the longest available replay with an intermediate checkpoint. The original and restored runs agreed on the checkpoint bytes, final state and final save. A separate control that parsed the save in JavaScript and serialized it again changed a parameter from `0.0` to `0`. Use the original save text when verifying exact bytes.

## Reproduction and limits

Each new challenge had a positive and a negative control. The judge accepted the four positive examples. It rejected routes that diverged before the required first second, a hunter that kept tracking the dodging player, an overly generous scoring window with repeated holds and a lantern that protected subsequent encounters.

The 21-attempt study used Kiln revision `db493b0d`, including the discovery and checkpoint branch, and Codex CLI 0.160.1 with default model selection. To reproduce the original protocol use the [benchmark commands](README.md) at that revision with `--tasks remix dodge hunter pulse tempo shield lantern`. Fresh sessions received the frozen game, CLI, three offline references and brief, with no follow-up hints. They ran two at a time under variable machine load. For the follow-up use `--tasks tempo hunter` at `906661b4`. The original plan and submissions stayed frozen during the grading correction. The 268 original replay hashes remained identical, with three additional replays for the corrected grade.

The corrected set of 271 native replays matched Wasm. All 268 with checkpoints also matched restored runs. With the simulated-key, timing boundary and exploratory checks, we compared 750 native and Wasm replays in the first study and 558 in the follow-up. These totals include overlapping cases. All 1,299 replays with checkpoints matched after restoration. The extra checks never changed the scores. These tasks share three starters. This small, open sample measures scripted development after installation. It does not establish a general success rate, causal speedup, hardware behavior, visual polish or fun.
