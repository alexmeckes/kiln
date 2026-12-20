# Archived Evidence & Measurement Artifacts

This directory holds the 205 historical acceptance, benchmark, audit, and
measurement JSON snapshots recorded across Kiln development waves.

Active machine-readable architecture policy remains in
[`../architecture.json`](../architecture.json) (enforced by
`python3 scripts/check-architecture.py`).

## Conventions

- Files here are immutable point-in-time evidence referenced by design and
  status documents under [`../README.md`](../README.md).
- Do not mix active schemas or configuration policies into this directory.
- New verification runs should write fresh evidence outside tracked docs (for
  example under `test-results/`).
