import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
// The package through the link the page imports it by, so both load one copy whatever the case of
// the drive letter Node started in.
import { Data, load } from '../examples/node_modules/latkit/dist/index.js';
import { draw, empty, starter } from '../examples/src/pages/oneline/draft.ts';

test('editing a bus reroutes its circuits and restoring a blank sheet rebuilds the references', async () => {
  await load({
    wasm: await WebAssembly.compile(
      await readFile(new URL('../pkg/latkit_bg.wasm', import.meta.url)),
    ),
  });
  const data = new Data('one-line');
  try {
    draw(data, empty, starter);
    const moved = {
      ...starter,
      buses: starter.buses.map((b) => (b.id === 1 ? { ...b, x: 20, kv: 69 } : b)),
    };
    const untouched = data.get('Circuit', 9, 'bends');
    draw(data, starter, moved);
    assert.equal(data.get('Circuit', 4, 'bends')[0][0], -26);
    assert.equal(data.get('Circuit', 4, 'winding'), 0);
    assert.ok(data.get('Circuit', 1, 'winding') > 0);
    assert.deepEqual(data.get('Circuit', 9, 'bends'), untouched);
    draw(data, moved, empty);
    for (const table of data.describe().tables) assert.equal(table.rows, 0);
    draw(data, empty, starter);
    assert.equal(data.get('Circuit', 4, 'from'), 1);
    assert.ok(data.get('Circuit', 4, 'winding') > 0);
    assert.equal(data.get('Equipment', 1, 'bus'), 1);
  } finally {
    data.destroy();
  }
});
