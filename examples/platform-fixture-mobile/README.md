# Platform fixture (mobile)

A small game project for the mobile platform-services bridge (MH-09a). It installs
`engine_platform` with one rewarded placement, `feast`, and a progress contract over
`fixture.coins@1`. Three buttons request `ads.show` (**Watch ad**, `KeyW`), `consent.gather`
(**Consent**, `KeyC`) and `tracking.authorize` (**Track**, `KeyT`); every granted reward adds
10 coins, and two labels show the coins and the last request outcome.

It serves:

- MobileCore's service bridge and the desktop embed driver's `services-mock` tape
  (`scripts/verify/check-mobile-embed.py --factory platform-mobile`, replayed in Wasm with
  `scripts/verify/check-mobile-replay.mjs`);
- the Kotlin shell smoke (`--package aab --channel lab`), where the template's empty module
  registry resolves **Watch ad** as `unsupported{platform}`.

MH-09b, MH-11, MH-13 and MH-14 extend it. The rows from y 260 to 540 and the point (200, 420)
stay free for their controls. The web fixture (`examples/platform-fixture/`) stays web-only.

`platform.toml` maps `feast` to Google's published rewarded test units on `dev`, `lab` and
`panel`, for Android and iOS; `internal` and `store` carry the fake id
`ca-app-pub-0000000000000000/0000000000`, because the Android doctor requires every slot mapped. `engine doctor --target android` passes; `engine doctor` for the
web target reports `platform_service_unsupported` by design, because the browser host serves no
rewarded ads.

Work on a scratch copy two levels below the engine root, so `engine_path = "../.."` and the
crates' `../../../crates` paths resolve:

```sh
FX=test-results/mh09a-fx
rsync -a --exclude target --exclude .engine --exclude exports examples/platform-fixture-mobile/ $FX/
target/debug/engine build --project $FX --profile release
target/debug/engine doctor --project $FX --target android
target/debug/engine export --project $FX --scene scenes/main.scene.json --web "$PWD/web" \
  --target web --output "$PWD/test-results/webfx/export"
target/debug/engine export --project $FX --scene scenes/main.scene.json --web "$PWD/web" \
  --target android --backend native --package aab --channel lab --build-number 1 \
  --app-id com.engine.platformmobile --app-name "Platform Mobile" --output "$PWD/test-results/fxlab/export"
```
