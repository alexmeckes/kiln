# Instance rendering fixture

Engine-independent static cube geometry, 1,300 EINS v1 records, one authored
instance scene and one analytic dome-burst source. No game rules or new game
project. Asset hashes in the JSON match the adjacent immutable source bytes.

The table is a 13×10×10 grid with unit quaternions, scale 0.08, palette rows 0..3
and monotonically increasing reveal keys. `instances.scene.json` reveals all rows;
verification also draws the first 13. `burst.json` starts at tick 100,000,000 to
exercise exact integer clocks; browser proofs rebase it to zero before stepping.

See [instance rendering](../../docs/reference/instance-rendering.md) for commands, evidence
scope and the separate Blender acceptance requirement.
