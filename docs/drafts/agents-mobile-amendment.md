# AGENTS.md mobile amendment (draft)

Status: draft from MH-01, signed off on 2026-10-27 (U-04) together with
[mobile hosts](../architecture/mobile-hosts.md) frozen v1. Nothing here applies yet.

**When.** The package that makes the Swift and Kotlin shells the hosts that the
mobile checks drive applies it: whichever of MH-03a (iOS) and MH-04a (Android)
merges second, in the same commit that removes the winit `mobile` path
([migration](../architecture/mobile-hosts.md#migration)). Until then the current paragraph
stays, because it still describes the winit hosts. The applying package deletes
this file.

**What.** Replace the paragraph of AGENTS.md that begins
"`docs/guides/mobile-exports.md` and `docs/guides/ios-exports.md` define the shared mobile
host." and ends "never erase a user's Simulator." with:

```text
`docs/architecture/mobile-hosts.md` defines the mobile hosts: engine-owned Swift (UIScene)
and Kotlin shells over MobileCore through the Embedding ABI in
`hosts/abi/engine_host.h`. Keep OS lifecycle, windows, insets and vendor SDKs in
the shells and in service modules under `hosts/modules/<id>/`; keep simulation,
saves, pacing and the platform driver in MobileCore. Shells report ACTIVE,
INACTIVE and BACKGROUND; MobileCore derives OBSCURED. Leaving ACTIVE freezes
elapsed time, cancels touches and saves; only BACKGROUND releases device
resources, while INACTIVE and OBSCURED keep the GPU. Resume admits devices
before ticking. iOS keeps its scene window and layer. Every callback except
`wake` runs inside an engine-thread ABI call. ABI changes follow the doc's
freeze rules and pass `python3 hosts/abi/check_abi.py`. Cross-build the actual
platform, preserve the selected factory and distinguish unsigned device
packages from phone execution. Shared loop changes require the affected
target’s Clippy plus real touch/lifecycle/save checks on both mobile hosts;
compare their complete recorded state with `scripts/check-mobile-replay.mjs`.
The desktop embed driver never substitutes for mobile-host evidence. The iOS
XCTest and Gradle checks own and remove their temporary DerivedData and build
directories; never erase a user's Simulator or emulator.
```

**Why each change.**

| Change | Source |
| --- | --- |
| The defining doc and the ABI header replace the two export docs | M1, A1 |
| Shells own OS and SDK work; MobileCore owns simulation-adjacent work | Architecture, R1–R7 |
| Suspension releases devices only in BACKGROUND; INACTIVE and OBSCURED keep the GPU, freeze time and save | L3–L5, L9 |
| The scene window and layer replace "iOS retains its key window" | L5 (UIScene shell) |
| Callback threading rule | T4, M4 |
| ABI change rule | Freeze rules, A1 |
| Embed driver is never mobile evidence | Architecture, verification route 6 |
| Gradle build directories and emulators join the clean-up rule | Invariants preserved (build storage discipline) |
