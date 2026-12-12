/**
 * Build steps for the npm package, run with the workspace's pinned tools. Release and consumer
 * outputs all stay under target/npm.
 */
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { brotliCompressSync, constants, gzipSync } from 'node:zlib';
import { build } from 'esbuild';
import { typescript } from './schema.mjs';

const root = path.resolve(import.meta.dirname, '..');
const output = path.join(root, 'target/npm');
/** The most bytes each WebAssembly asset may have, raw and with brotli, which is what a
 * page downloads. A build over either fails CI, and a release its package step, so growth is a
 * choice. */
const BUDGET = {
  'pkg/latkit_bg.wasm': { raw: 3_600_000, brotli: 1_100_000 },
  // The worker is built for speed: pyramids and layouts at a million rows and more take its time.
  'pkg/latkit_jobs_bg.wasm': { raw: 960_000, brotli: 310_000 },
};

/** The sizes and hash of a file's `bytes`. */
const measured = (bytes) => ({
  raw: bytes.length,
  gzip: gzipSync(bytes, { level: 9 }).length,
  brotli: brotliCompressSync(bytes, { params: { [constants.BROTLI_PARAM_QUALITY]: 11 } }).length,
  sha256: createHash('sha256').update(bytes).digest('hex'),
});

/** Fails when a WebAssembly asset is missing from `sizes` or over its budget. */
function budgeted(sizes) {
  for (const [file, most] of Object.entries(BUDGET)) {
    const size = sizes[file];
    assert(size, `${file} is missing from the package`);
    for (const measure of /** @type {const} */ (['raw', 'brotli']))
      assert(
        size[measure] <= most[measure],
        `${file} is ${size[measure]} bytes ${measure === 'raw' ? 'raw' : 'with brotli'}, over its budget of ${most[measure]}: shrink it, or raise BUDGET in npm/build.mjs`,
      );
  }
}
const [mode, directory, version] = process.argv.slice(2);
const read = (file) => JSON.parse(fs.readFileSync(file, 'utf8'));
const write = (file, value) => fs.writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`);

function scratch() {
  const dir = path.resolve(root, directory);
  assert.equal(path.dirname(dir), output);
  assert.deepEqual(fs.readdirSync(dir), [], 'package work requires a fresh directory');
  return dir;
}

if (mode === 'prepare') {
  const stage = scratch();
  const manifest = read(path.join(root, 'npm/package.json'));
  for (const crate of ['latkit', 'latkit-cli']) {
    assert.equal(
      fs.readFileSync(path.join(root, `crates/${crate}/LICENSE`), 'utf8'),
      fs.readFileSync(path.join(root, 'LICENSE'), 'utf8'),
      'Cargo licenses must match the repository license',
    );
  }
  assert.equal(manifest.version, version, 'Rust and npm versions must match');
  fs.cpSync(path.join(root, 'npm/src'), path.join(stage, 'src'), { recursive: true });
  fs.copyFileSync(path.join(root, 'npm/tsconfig.json'), path.join(stage, 'tsconfig.json'));
  fs.copyFileSync(path.join(root, 'LICENSE'), path.join(stage, 'LICENSE'));
  fs.copyFileSync(path.join(root, 'npm/README.md'), path.join(stage, 'README.md'));
  fs.copyFileSync(path.join(root, 'npm/schema.json'), path.join(stage, 'schema.json'));
  fs.copyFileSync(
    path.join(root, 'crates/latkit/colormaps/NOTICES.md'),
    path.join(stage, 'NOTICES.md'),
  );
  fs.copyFileSync(
    path.join(root, 'crates/latkit/THIRD_PARTY.md'),
    path.join(stage, 'THIRD_PARTY.md'),
  );
  delete manifest.scripts;
  delete manifest.devDependencies;
  write(path.join(stage, 'package.json'), manifest);
} else if (mode === 'schema') {
  const types = await typescript(path.join(root, 'npm/schema.json'));
  for (const [name, source] of Object.entries(types)) {
    fs.writeFileSync(path.join(root, `npm/src/${name}.ts`), source);
  }
} else if (mode === 'compile') {
  const stage = path.resolve(root, directory);
  const types = await typescript(path.join(root, 'npm/schema.json'));
  for (const [name, source] of Object.entries(types)) {
    assert.equal(
      fs.readFileSync(path.join(stage, `src/${name}.ts`), 'utf8').replaceAll('\r\n', '\n'),
      source,
      `src/${name}.ts is out of date with npm/schema.json: run node npm/build.mjs schema`,
    );
  }
  execFileSync(
    process.execPath,
    [path.join(root, 'node_modules/typescript/bin/tsc'), '-p', stage, '--emitDeclarationOnly'],
    {
      stdio: 'inherit',
    },
  );
  const dist = path.join(stage, 'dist');
  // Keep the bindings beside their WASM. A separate shot entry lets patch-only bundles drop
  // the renderer, and code splitting keeps recording on demand.
  const page = await build({
    absWorkingDir: stage,
    entryPoints: ['src/index.ts', 'src/jobs.ts', 'src/shot.ts'],
    outdir: dist,
    bundle: true,
    splitting: true,
    external: ['../pkg/*'],
    minify: true,
    format: 'esm',
    target: 'es2022',
    write: false,
  });
  // Remove obsolete hashed chunks from local rebuilds.
  const stale = new Set(fs.readdirSync(dist).filter((file) => /-[A-Z0-9]{8}\.js$/.test(file)));
  for (const file of page.outputFiles) {
    fs.writeFileSync(file.path, file.contents);
    stale.delete(path.basename(file.path));
  }
  for (const file of stale) fs.rmSync(path.join(dist, file));
  await build({
    entryPoints: [path.join(stage, 'src/worker.ts')],
    outfile: path.join(dist, 'worker.js'),
    bundle: true,
    minify: true,
    format: 'iife',
    platform: 'browser',
    target: 'es2022',
    // wasm-bindgen's unused async initializer mentions import.meta, which initSync does not need.
    logOverride: { 'empty-import-meta': 'silent' },
    logLevel: 'warning',
  });
  const worker = fs.readFileSync(path.join(dist, 'worker.js'), 'utf8');
  assert(!worker.includes('import.meta'), 'standalone worker must not resolve assets or imports');
} else if (mode === 'report') {
  const stage = path.resolve(root, directory);
  const manifest = read(path.join(stage, 'package.json'));
  const tarball = path.join(output, `${manifest.name}-${manifest.version}.tgz`);
  const sizes = {};
  for (const folder of ['dist', 'pkg']) {
    for (const file of fs.readdirSync(path.join(stage, folder)).sort()) {
      if (!/\.(js|wasm)$/.test(file)) continue;
      sizes[`${folder}/${file}`] = measured(fs.readFileSync(path.join(stage, folder, file)));
    }
  }
  const report = {
    version: manifest.version,
    commit: execFileSync('git', ['rev-parse', 'HEAD'], { cwd: root, encoding: 'utf8' }).trim(),
    dirty:
      execFileSync('git', ['status', '--porcelain'], { cwd: root, encoding: 'utf8' }).trim() !== '',
    tarball,
    tools: {
      node: process.version,
      rust: execFileSync('rustc', ['--version'], { cwd: root, encoding: 'utf8' }).trim(),
      wasmBindgen: execFileSync('wasm-bindgen', ['--version'], {
        cwd: root,
        encoding: 'utf8',
      }).trim(),
      typescript: read(path.join(root, 'node_modules/typescript/package.json')).version,
      esbuild: read(path.join(root, 'node_modules/esbuild/package.json')).version,
    },
    sha256: createHash('sha256').update(fs.readFileSync(tarball)).digest('hex'),
    sizes,
  };
  write(path.join(output, 'package.json'), report);
  console.log(JSON.stringify(report, null, 2));
  budgeted(sizes);
} else if (mode === 'budget') {
  // The WebAssembly of the package built in `directory`, without packing it.
  const built = path.resolve(root, directory);
  const present = Object.keys(BUDGET).filter((file) => fs.existsSync(path.join(built, file)));
  const sizes = Object.fromEntries(
    present.map((file) => [file, measured(fs.readFileSync(path.join(built, file)))]),
  );
  for (const [file, size] of Object.entries(sizes))
    console.log(`${file}: ${size.raw} bytes, ${size.brotli} with brotli`);
  budgeted(sizes);
} else if (mode === 'consumer') {
  const report = read(path.join(output, 'package.json'));
  assert.equal(
    createHash('sha256').update(fs.readFileSync(report.tarball)).digest('hex'),
    report.sha256,
  );
  const consumer = scratch();
  fs.cpSync(path.join(root, 'npm/test/consumer'), consumer, { recursive: true });
  fs.copyFileSync(
    path.join(root, 'npm/lab/src/gallery/network.ts'),
    path.join(consumer, 'network.ts'),
  );
  write(path.join(consumer, 'package.json'), {
    name: 'latkit-package-consumer',
    private: true,
    type: 'module',
  });
} else if (mode === 'verified') {
  const report = read(path.join(output, 'package.json'));
  const testedHash = process.argv[3];
  assert.equal(report.sha256, testedHash, 'the package report changed during verification');
  assert.equal(
    createHash('sha256').update(fs.readFileSync(report.tarball)).digest('hex'),
    report.sha256,
  );
  write(path.join(output, 'package.json'), { ...report, consumer: path.join(output, 'consumer') });
  write(path.join(output, 'verified.json'), { sha256: report.sha256 });
} else {
  throw new Error(`unknown build step: ${mode}`);
}
