/** Checks the installed tarball and bundles its consumer for deployment under a subpath. */
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { build } from 'vite';

const root = path.resolve(import.meta.dirname, '../../..');
const consumer = process.argv[2];
assert(consumer, 'run through cargo xtask package-test');
const installed = path.join(consumer, 'node_modules/latkit');
assert(
  !fs.lstatSync(installed).isSymbolicLink(),
  'consumer must install the tarball, not link the workspace',
);
execFileSync(
  process.execPath,
  [path.join(root, 'node_modules/typescript/bin/tsc'), '-p', consumer],
  { stdio: 'inherit' },
);
execFileSync(
  process.execPath,
  [
    '--test',
    'npm/test/load.test.mjs',
    'npm/test/jobs.test.mjs',
    'npm/test/data.test.mjs',
    'npm/test/video.test.mjs',
  ],
  {
    cwd: root,
    stdio: 'inherit',
    env: { ...process.env, LATKIT_TEST_PACKAGE: installed },
  },
);
await build({
  root: consumer,
  base: '/nested/app/',
  configFile: false,
  // Only the production bundle is needed by the local browser check.
  build: {
    target: 'es2022',
    outDir: path.join(root, 'target/npm/consumer/dist'),
    emptyOutDir: true,
  },
});
