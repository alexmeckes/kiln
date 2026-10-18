import init, { NetworkLifecycle } from '/pkg/network_lifecycle.js';
import { WorldAssetPreloader } from '/web/player-runtime.js';

const check = (value, message) => {
  if (!value) throw new Error(message);
};

export async function run() {
  await init();
  const fixture = new NetworkLifecycle();
  let preloader;
  try {
    const bootstrap = JSON.parse(fixture.bootstrap());
    const maxAssetBytes = Math.max(...Object.values(bootstrap.assets).map((b) => b.length));
    preloader = new WorldAssetPreloader({
      maxBytes: maxAssetBytes,
      maxAssetBytes,
      concurrency: 1,
      assetUrl: (id) => `/assets/${id}`,
    });
    const first = bootstrap.preload.assets[0].id;
    const loading = preloader.start(bootstrap.preload);
    const foreground = preloader.read(first, `/assets/${first}`);
    const bytes = new Uint8Array(await foreground);
    await loading;
    check(preloader.status().phase === 'ready', 'Destination preload failed');
    check(
      bytes.every((value, index) => value === bootstrap.assets[first][index]) &&
        bytes.length === bootstrap.assets[first].length,
      'Foreground asset did not match the prefetched content',
    );
    const destination = JSON.parse(fixture.travel());
    const restored = JSON.parse(fixture.restore());
    const second = restored.preload.assets[0].id;
    check(second !== first, 'Return must need a different asset');
    await preloader.start(restored.preload);
    check(preloader.status().phase === 'ready', 'Return preload failed');
    check(!preloader.cache.has(first), 'Unpinned destination bytes survived the one-asset budget');
    check(preloader.cache.has(second), 'Return asset is not resident');
    check(preloader.status().resident_bytes <= maxAssetBytes, 'Preload budget exceeded');
    const returned = JSON.parse(fixture.return_world());
    check(returned.passed === true, 'Combined Rust lifecycle failed');
    preloader.cancel({ clear: true });
    check(preloader.status().resident_bytes === 0, 'Teardown retained preload bytes');
    check(preloader.status().reserved_bytes === 0, 'Teardown retained reservations');
    return {
      passed: true,
      tape: [bootstrap, destination, restored, returned],
      cache: preloader.status(),
    };
  } finally {
    preloader?.cancel({ clear: true });
    fixture.free();
  }
}
