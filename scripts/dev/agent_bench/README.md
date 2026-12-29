# Fresh-agent gameplay benchmark

Can an agent turn a brief into working gameplay and a useful regression? This small [development suite](../../../docs/architecture/design.md#measuring-the-agent-advantage) exercises the scripted runtime with a prebuilt CLI. Running agents is opt-in and consumes local Codex account usage. No agent calls run in CI.

The [first baseline](BASELINE.md) records the 15 main attempts, six comparison attempts and the verification limits.

| Task | Starting point | What the grader looks for |
| --- | --- | --- |
| `pulse` | Kiln's 2D scripted starter | One-button game with input edges, scoring windows, restart priority, terminal HUD changes and win/loss tests |
| `shield` | [Prism Dash](../../../examples/scripted-arcade/README.md) | Shield timing, two key bindings, damage, dash, checkpoint holds, cooldown text and the same route without protection |
| `level` | Prism Dash with broken pickups | A legal layout fix and a winning player-input route that fails on the original level |
| `recover` | [Firefly Ferry](firefly/README.md) with a state bug | Losing a passenger, collecting it again and delivering it, plus a test that detects the original bug |
| `dodge` | Firefly Ferry and a player complaint | The last possible steering change, a safe delivery, and a control that waits one more input |

Firefly Ferry is an original scripted game from an earlier authoring pilot. The level and recovery variants pass their starting tests. The agent sees only its own copy of a fixture. [Briefs](challenges.py) specify observable behavior, permitted edits and a time budget, leaving the implementation and investigation to the participant.

## Run locally

Use Python 3.11+, an authenticated local Codex CLI with the flags in [the runner](../run-agent-evaluation.py), and a pinned Kiln binary. Keep output in a new, ignored evidence directory. The commands below start **15 independent Codex sessions** at the run step. For a smoke study, include `--tasks recover --repeats 1` on the freeze step.

```sh
cargo build --locked -p engine_cli --bin kiln --release
KILN="$PWD/target/release/kiln"
OUT="$PWD/.engine/evidence/agent-baseline-$(date +%s)"
BENCH=scripts/dev/agent_bench
KILN="$KILN" python3.11 "$BENCH/test_bench.py"
python3.11 "$BENCH/bench.py" freeze "$OUT" --kiln "$KILN" --revision "$(git rev-parse HEAD)"
python3.11 "$BENCH/bench.py" run "$OUT" --kiln "$KILN" --jobs 2
python3.11 "$BENCH/bench.py" grade "$OUT" --kiln "$KILN"
python3.11 "$BENCH/report.py" "$OUT"
```

- **Freeze** pins the native executable digest, copied sources and references, prompts, runner and grader hashes, Codex version, repetitions and budget. Supply the revision used to build the binary. Keep that checkout available for regrading.
- **Run** starts each job outside the repository with its own working directory, a CLI copy and offline references. The default is three attempts per task, 1,200 seconds each, one at a time. Pass `--only dodge-1` to run one scheduled attempt. Existing directories are never retried or overwritten. A missing submission counts as a failure in the full report.
- **Grade** rereads only frozen source and data, checks the permitted changes and test list, then uses a separate copy and the pinned CLI. It inspects the test result, script errors, checkpoint restore and gameplay globals. Critical player routes run again on another seed. Grade returns nonzero for any failed attempt. Run the report even in that case.
- **Report** writes `metrics.json` with per-attempt outcomes and per-task medians. Full prompts, command logs, private transcripts and submissions stay in the study directory. Review before sharing. CLI byte counts measure complete replies before shell filtering. Failed commands can include deliberate negative probes. Token counts come from completed turns and include cached input.

For a second check, build the matching Wasm package with `./scripts/build-web.sh` and run `node scripts/dev/agent_bench/parity.mjs "$OUT" web/pkg`. This compares the recorded native final hashes with Wasm and restored Wasm runs. It does not exercise browser rendering. The optional check leaves the native score unchanged.

## How to interpret results

The primary outcome requires all automated checks within the time budget. Count every attempt. Report per task because repeated runs share a design. This is an open development set with three game contexts and five known tasks. It cannot establish a general success rate, a tool advantage or a release claim. Human reviewers should judge the game feel, the moving cue and HUD readability, and whether explanations accurately reflect the evidence.

Each run uses an ephemeral workspace-write session with search, apps, plugins, memory and delegation disabled. Participant instructions prohibit skills, external files, builds and network use. The CLI observer records status and size, and the grader checks for a guarded write when the scene changes. This is a cooperative protocol. It cannot prove the absence of direct edits, external reads or a malicious submission. Use only with trusted local participants. The briefs supply an installed CLI and references, so discovery here begins after installation.
