// Capture, replay and benchmark tools share the format2 contract from toolchain.rs and
// toolchain/publication.rs. Verification runs before importing any build code.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import {
  lstat,
  mkdir,
  mkdtemp,
  readFile,
  readdir,
  realpath,
  rm,
  writeFile,
} from 'node:fs/promises';
import { basename, dirname, join, resolve, sep } from 'node:path';
import { tmpdir } from 'node:os';
import { pathToFileURL } from 'node:url';

const MAX_PACKAGE_BYTES = 512 * 1024 * 1024;
const MAX_METADATA_BYTES = 16 * 1024 * 1024;
const MAX_PACKAGE_FILES = 10_000;
const MAX_DIRECTORY_DEPTH = 64;
const STUDIO_MARKER = 'const loadedBuildId = null; // ENGINE_PACKAGED_BUILD_ID';
const IDENTITY_NAMES = ['authoring', 'editor', 'native', 'presentation', 'simulation', 'wasm'];

export const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

function requireHash(value, label) {
  assert.match(value || '', /^[0-9a-f]{64}$/, `${label} must be a lowercase SHA256 identity`);
  return value;
}

// Rust BTreeMap<String,_> orders UTF8 strings, and serde_json serializes the map
// in that order. Object insertion/JSON.stringify would reorder integer-like keys;
// JavaScript's default sort would also disagree for some supplementary Unicode.
export function hashStringMap(entries) {
  const sorted = [...entries].sort(([left], [right]) =>
    Buffer.compare(Buffer.from(left), Buffer.from(right)),
  );
  return sha256(
    `{${sorted.map(([key, value]) => `${JSON.stringify(key)}:${JSON.stringify(value)}`).join(',')}}`,
  );
}

export function publicationIdentity({ source, inputs, native, wasm, web, nativeCapture = false }) {
  const fields = { source, inputs, native, wasm, web };
  if (nativeCapture) fields.native_capture = true;
  return hashStringMap(Object.entries(fields));
}

async function regularFile(path, maximum) {
  const metadata = await lstat(path);
  assert.ok(
    metadata.isFile() && !metadata.isSymbolicLink(),
    `Publication requires a regular file: ${path}`,
  );
  assert.ok(metadata.size <= maximum, `Publication file exceeds its byte limit: ${path}`);
  const bytes = await readFile(path);
  assert.ok(bytes.length <= maximum, `Publication file exceeds its byte limit: ${path}`);
  return bytes;
}

async function collectWebFiles(webRoot) {
  const files = new Map();
  let totalBytes = 0;
  async function visit(directory, prefix, depth) {
    assert.ok(
      depth <= MAX_DIRECTORY_DEPTH,
      `Browser publication exceeds ${MAX_DIRECTORY_DEPTH} directory levels`,
    );
    const entries = await readdir(directory, { withFileTypes: true });
    for (const entry of entries) {
      assert.ok(
        !entry.isSymbolicLink(),
        `Browser publication cannot contain symlinks: ${entry.name}`,
      );
      assert.ok(
        !entry.name.includes('\\'),
        'Browser publication path cannot have an ambiguous separator',
      );
      const relative = prefix + entry.name;
      const path = join(directory, entry.name);
      if (entry.isDirectory()) {
        await visit(path, `${relative}/`, depth + 1);
      } else {
        assert.ok(entry.isFile(), `Browser publication requires ordinary files: ${relative}`);
        assert.ok(
          files.size < MAX_PACKAGE_FILES,
          `Browser publication exceeds ${MAX_PACKAGE_FILES} files`,
        );
        const bytes = await regularFile(path, MAX_PACKAGE_BYTES - totalBytes);
        totalBytes += bytes.length;
        assert.ok(
          totalBytes <= MAX_PACKAGE_BYTES,
          `Browser publication exceeds ${MAX_PACKAGE_BYTES / (1024 * 1024)} MiB`,
        );
        files.set(relative, bytes);
      }
    }
  }
  await visit(webRoot, '', 0);
  return { files, totalBytes };
}

function webHashes(files, buildId) {
  const stamp = `const loadedBuildId = "${buildId}"; // ENGINE_PACKAGED_BUILD_ID`;
  // Rust normalizes only the stamp. Preserve every other byte, including a
  // leading U+FEFF that TextDecoder would otherwise consume as a signature.
  const source = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(
    files.get('app.js'),
  );
  assert.equal(
    source.split(stamp).length - 1,
    1,
    'Studio script must contain its exact publication stamp once',
  );
  const normalized = Buffer.from(source.replace(stamp, STUDIO_MARKER));
  const actual = [...files].map(([path, bytes]) => [path, sha256(bytes)]);
  const original = [...files].map(([path, bytes]) => [
    path,
    sha256(path === 'app.js' ? normalized : bytes),
  ]);
  return { web: hashStringMap(actual), source: hashStringMap(original) };
}

export async function verifyBuildPublication({
  webRoot,
  buildId,
  projectRoot,
  executableHash,
  provenanceHash,
}) {
  requireHash(buildId, 'Pinned build');
  assert.equal(typeof webRoot, 'string', 'Expected a retained browser publication');
  assert.ok(
    (await lstat(webRoot)).isDirectory(),
    'Browser publication root must be an ordinary directory',
  );
  const web = await realpath(webRoot);
  const base = dirname(web);
  assert.equal(basename(web), 'web');
  assert.equal(
    basename(base),
    buildId,
    'Browser path must belong to its content-addressed publication',
  );
  if (projectRoot) {
    const project = await realpath(projectRoot);
    assert.equal(
      web,
      join(project, '.engine', 'builds', buildId, 'web'),
      'Browser publication belongs to another project path',
    );
  }
  const provenanceBytes = await regularFile(join(base, 'provenance.json'), MAX_METADATA_BYTES);
  const actualProvenanceHash = sha256(provenanceBytes);
  if (provenanceHash !== undefined) {
    assert.equal(
      actualProvenanceHash,
      requireHash(provenanceHash, 'Pinned provenance'),
      'Build provenance bytes changed',
    );
  }
  const provenance = JSON.parse(provenanceBytes);
  assert.equal(
    provenance.format_version,
    2,
    'Expected a complete format2 publication with native, Wasm and browser payloads',
  );
  assert.equal(
    provenance.build_id,
    buildId,
    'Publication provenance differs from the pinned build',
  );
  const inputBytes = await regularFile(join(base, 'inputs.json'), MAX_METADATA_BYTES);
  const inputs = JSON.parse(inputBytes);
  assert.equal(inputs.format_version, 2);
  assert.equal(
    sha256(inputBytes),
    requireHash(provenance.input_hash, 'Input index'),
    'Build input index changed',
  );
  assert.equal(
    requireHash(inputs.source_hash, 'Source'),
    provenance.source_hash,
    'Source identity differs from the pinned input index',
  );
  assert.deepEqual(
    Object.keys(inputs.identities).sort(),
    IDENTITY_NAMES,
    'Invalid build identity domains',
  );
  for (const [name, value] of Object.entries(inputs.identities))
    requireHash(value, `${name} identity`);
  assert.deepEqual(
    inputs.identities,
    provenance.identities,
    'Build identity domains differ from the pinned input index',
  );

  const nativePaths = [];
  for (const name of ['engine_project', 'engine_project.exe']) {
    const path = join(base, name);
    if (
      await lstat(path).then(
        () => true,
        (error) => {
          if (error.code === 'ENOENT') return false;
          throw error;
        },
      )
    )
      nativePaths.push(path);
  }
  assert.equal(nativePaths.length, 1, 'Publication must contain exactly one native worker');
  const nativeHash = sha256(await regularFile(nativePaths[0], MAX_PACKAGE_BYTES));
  assert.equal(
    nativeHash,
    requireHash(provenance.payloads?.native, 'Native payload'),
    'Native payload differs from build provenance',
  );
  if (executableHash !== undefined)
    assert.equal(
      nativeHash,
      requireHash(executableHash, 'Pinned executable'),
      'Native payload differs from the experiment worker',
    );
  const { files, totalBytes } = await collectWebFiles(web);
  assert.ok(
    files.has('app.js') && files.has('pkg/engine_web.js') && files.has('pkg/engine_web_bg.wasm'),
    'Browser publication omitted required execution files',
  );
  const wasmHash = sha256(files.get('pkg/engine_web_bg.wasm'));
  assert.equal(
    wasmHash,
    requireHash(provenance.payloads?.wasm, 'Wasm payload'),
    'Wasm payload differs from build provenance',
  );
  const hashes = webHashes(files, buildId);
  assert.equal(
    hashes.web,
    requireHash(provenance.payloads?.web, 'Browser payload'),
    'Full browser publication differs from build provenance',
  );
  assert.equal(
    hashes.source,
    requireHash(provenance.web_source_hash, 'Normalized browser payload'),
    'Normalized browser publication differs from build provenance',
  );
  assert.equal(
    publicationIdentity({
      source: inputs.source_hash,
      inputs: sha256(inputBytes),
      native: nativeHash,
      wasm: wasmHash,
      web: hashes.source,
      nativeCapture: provenance.native_capture === true,
    }),
    buildId,
    'Recomputed publication identity differs from the pinned build',
  );
  return {
    webRoot: web,
    buildId,
    provenance,
    provenanceHash: actualProvenanceHash,
    inputs,
    files,
    totalBytes,
    webHash: hashes.web,
    webSourceHash: hashes.source,
    nativePath: nativePaths[0],
    nativeHash,
    wasmHash,
  };
}

// A current status alone does not authenticate the selected worker or bindings.
// Require a single matching, complete publication before executing either one.
export async function verifySelectedBuild(project, build) {
  assert.equal(build.status, 'ready');
  assert.equal(build.stale, false, 'Rebuild the project before checking conformance');
  assert(
    !build.native_only && !build.provenance?.native_only,
    'This check needs both native and Wasm. Run engine build --project PROJECT --profile ' +
      (build.profile === 'release' ? 'release' : 'dev') +
      ' without --native-only.',
  );
  const publication = await verifyBuildPublication({
    projectRoot: project,
    webRoot: build.web,
    buildId: build.build_id,
  });
  assert.equal(
    await realpath(build.native),
    publication.nativePath,
    'Selected native path differs',
  );
  assert.equal(build.source_hash, publication.inputs.source_hash, 'Selected source hash differs');
  assert.deepEqual(build.identities, publication.inputs.identities, 'Selected identities differ');
  assert.deepEqual(
    build.provenance,
    publication.provenance,
    'Selected provenance differs from the publication',
  );
  assert.equal(build.profile, publication.provenance.profile, 'Selected build profile differs');
  return publication;
}

// Never import or serve the paths just checked: an external writer could change
// them between verification and use. Stage only the already verified byte map.
export async function stageVerifiedWeb(publication) {
  const temporary = await mkdtemp(join(tmpdir(), 'engine-verified-capture-'));
  const root = join(temporary, 'web');
  try {
    for (const [relative, bytes] of publication.files) {
      const path = resolve(root, relative);
      assert.ok(path.startsWith(root + sep), 'Verified publication path escaped staging');
      await mkdir(dirname(path), { recursive: true });
      await writeFile(path, bytes, { flag: 'wx' });
    }
  } catch (error) {
    await rm(temporary, { recursive: true, force: true });
    throw error;
  }
  return { root, dispose: () => rm(temporary, { recursive: true, force: true }) };
}

// The generated bindings resolve their imports during module initialization.
// Load the checked JS and Wasm pair even if the source directory changes.
export async function initVerifiedBindings(publication) {
  const staged = await stageVerifiedWeb(publication);
  try {
    const bindings = await import(pathToFileURL(join(staged.root, 'pkg/engine_web.js')));
    bindings.initSync({ module: publication.files.get('pkg/engine_web_bg.wasm') });
    return bindings;
  } finally {
    await staged.dispose();
  }
}

export function publicationSummary(publication) {
  return {
    format_version: 2,
    build_id: publication.buildId,
    web_sha256: publication.webHash,
    normalized_web_sha256: publication.webSourceHash,
    native_sha256: publication.nativeHash,
    wasm_sha256: publication.wasmHash,
    provenance_sha256: publication.provenanceHash,
    files: publication.files.size,
    bytes: publication.totalBytes,
    execution_source: 'private snapshot of verified publication bytes',
    scope:
      'Content address verified against input identities and complete native/Wasm/browser payloads. Descriptive provenance metadata is recorded by hash; it is not separately bound by the publication content address.',
  };
}
