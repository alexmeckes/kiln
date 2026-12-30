# Kiln fresh-agent baseline

Recorded 2026-12-29 using the [scripted gameplay benchmark](README.md). **All 15 main submissions passed.** The weakest signal is now the pass rate itself. The agents repeatedly worked around the same CLI problems while arriving at correct results.

## What an attempt cost

The baseline uses release CLI [5a199acb](https://github.com/alexmeckes/kiln/commit/5a199acbe615c970a0e05cfd1a3cce0d5fddfd9d). Figures are medians over three fresh attempts per task. Reply volume includes stdout and stderr before the agent filters them.

| Challenge | Passed | Time | CLI calls | Reply volume |
| --- | ---: | ---: | ---: | ---: |
| Make a timing game from the 2D starter | 3/3 | 121 s | 19 | 2.68 MB |
| Add a timed shield to Prism Dash | 3/3 | 130 s | 38 | 9.93 MB |
| Repair an unwinnable level | 3/3 | 53 s | 9 | 0.34 MB |
| Fix a passenger that cannot be picked up again | 3/3 | 69 s | 15 | 3.21 MB |
| Find the last safe steering input and add a replay | 3/3 | 82 s | 17 | 3.55 MB |

Across all 15 attempts the median was 93 seconds, 16 CLI calls and 3.23 MB. Elapsed times ranged from 44 to 166 seconds. The machine had variable concurrent load. A failed command sometimes verifies a correct negative control.

## Where the agents spent effort

1. **Finding a change in state.** All three shield agents probed different input lengths. One issued 15 probes totaling 4.86 MB to find a hit. On the original hazard scenario, a single `why` query on HP returned the responsible writer and the change from 3 to 2 at input 107 in 2,334 bytes. Put a relevant example next to the failure.
2. **Large replies.** Running the four Firefly scenarios with `scenario --compact` returned 1,286,509 bytes. Sending the same requests with `response.mode = "compact"` and the assertion paths returned 5,696 bytes. Assertion values and final hashes matched. A separate intentionally failing shield suite returned 5.32 MB from `test --compact`. Keep the failed assertions and reproduction information easy to find, with full state available on demand.
3. **Ambiguous commands.** The [test help](../../../crates/engine_cli/src/cli/args.rs) suggests a compiled application, while `kiln test --compact` runs scripted projects in process. [Suite observation](../../../crates/engine_cli_sim/src/regression_suite.rs) currently requires a game crate. Point scripted projects to the working command.

## Discovery and branching comparison

The [PR 454 build](https://github.com/alexmeckes/kiln/pull/454) used revision `0efe8704`. Six further attempts all passed. Keep these separate from the main baseline.

- **Rescue, planned comparison.** All three main agents used feedback probes and encountered the assertion requirement. All three PR agents found `why` and `branch` without a hint. They also tried `test-suite` on a scripted project. Both groups used a median of 17 CLI calls. Median reply volume fell from 3.55 to 1.96 MB. Correctness was tied at 3/3.
- **Timing game, exploratory.** Added after two main agents struggled with discovery. The starter README on the PR adds a controls and branching example. Other input files and the brief matched. The three main agents made 5, 4 and 1 unsuccessful discovery calls. Each PR agent made one. Each tried `--name project.apply` before `--name apply`. Accepting the operation name used in the help text would remove this detour.

## Trust and limits

Codex CLI 0.160.1 used its default model selection in fresh ephemeral sessions. The agent received a working CLI, a starter, three references, a brief and a 20-minute limit. No follow-up hints, plugins or delegated work. Each submission was copied and graded separately. All three versions of the timing game had moving cues in sampled headless states.

For a separate test-quality check, introduce one change at a time on disposable copies. Exclude either endpoint of the timing window, or make held tap or restart repeat. For shields, shorten protection by one input, lengthen cooldown by one or allow a held shield to retrigger. Verify the behavior actually changes on an independent input before running the agent's tests. The six main suites detected all 21 such changes. The three exploratory timing games detected all 12.

An initial replay recorder reused the shield input list for an unshielded control. That changed three stored input tapes after their native hashes were recorded. Copying the tape at recording time and rechecking the frozen submissions preserved the grades and hashes. The replay check covers 84 main and 27 PR native probes, including restoration where a checkpoint was present.

This open development set covers five designs on three starting projects. Repetitions of one task share its difficulty. The results say little about unfamiliar genres, installation, Rust compilation, player exports, physical input, visual polish or fun. A stronger follow-up would ask an agent to improve an enemy encounter with fewer implementation hints, preserve existing levels and submit evidence for human play review.
