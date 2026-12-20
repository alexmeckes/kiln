# Archived Historical Wave & One-Off Proof Scripts

This directory archives **226** historical proof, benchmark, and
wave-verification scripts (139 `.mjs`, 87 `.py`, 0 `.sh`) that
are **not** invoked by CI (`.github/workflows/`), `package.json`, workspace crates,
reference examples, `web/`, `hosts/`, or active scripts under `scripts/`.

They are preserved for historical reproducibility and git history rather than
deleted. Active verification, build, and CI entrypoints remain in
[`../README.md`](../README.md).

> **Note:** Scripts archived here may use relative paths assuming the parent
> `scripts/` directory (for example `./helper.mjs` or `../web`). If reviving a
> script for active use, move it back to `scripts/` and wire it into CI or an
> active test suite.
