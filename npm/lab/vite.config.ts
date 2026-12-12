import { realpathSync } from 'node:fs';
import { defineConfig, type PreviewServer, type ViteDevServer } from 'vite';
import { cli } from './server/cli.ts';
import { tiles } from './server/tiles.ts';
import { reference } from './server/reference.ts';

const root = import.meta.dirname;
const kit = realpathSync(root + '/node_modules/latkit');
const local = { host: '127.0.0.1', port: 5370, strictPort: true, cors: false } as const;
function serve(server: ViteDevServer | PreviewServer) {
  server.middlewares.use(cli(root));
  server.middlewares.use(tiles());
}

export default defineConfig({
  server: {
    ...local,
    fs: { allow: [root, kit + '/dist', kit + '/pkg', kit + '/schema.json'] },
  },
  preview: local,
  plugins: [{ name: 'lab', configureServer: serve, configurePreviewServer: serve }, reference(kit)],
  // Preserve the relative URLs of Latkit's WASM and worker assets.
  resolve: { alias: { 'latkit-bindings': kit + '/pkg/latkit.js' } },
  optimizeDeps: { exclude: ['latkit', 'latkit-bindings'] },
  build: {
    target: 'es2022',
    rollupOptions: { input: [root + '/index.html', root + '/bench.html'] },
  },
});
