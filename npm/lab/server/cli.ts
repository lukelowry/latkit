import { execFile } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { promisify } from 'node:util';
import type { Connect } from 'vite';

const input = ['trace.json', '--data', 'sensor.latk', '--camera', 'camera.json'];
const commands: Record<string, string[]> = {
  validate: ['validate', ...input, '--frames', 'frames.jsonl'],
  inspect: ['inspect', 'sensor.latk'],
  query: ['query', 'sensor.latk', 'query.json'],
  schema: ['schema'],
  tile: ['tile', 'sensor.latk', '--chunk', '64', '-o', 'history'],
  png: ['render', ...input, '--at', '4', '--size', '1280x720', '-o', 'result.png'],
  jpeg: ['render', ...input, '--at', '4', '--quality', '85', '-o', 'result.jpg'],
  webp: ['render', ...input, '--at', '4', '--transparent', '-o', 'result.webp'],
  rgba: ['render', ...input, '--at', '4', '--size', '640x360', '-o', 'result.rgba'],
  y4m: [
    'render',
    ...input,
    '--span',
    '0,1',
    '--size',
    '640x360',
    '--fps',
    '24',
    '-o',
    'result.y4m',
  ],
  series: [
    'render',
    ...input,
    '--frames',
    'frames.jsonl',
    '--size',
    '640x360',
    '-o',
    'seq-%04d.png',
  ],
  panels: [
    'render',
    'trace.json',
    'trace.json',
    '-d',
    'sensor.latk',
    '--panel',
    '0,0,1,0.5',
    '--panel',
    '0,0.5,1,0.5',
    '--at',
    '4',
    '-o',
    'panels.png',
  ],
  mp4: [
    'render',
    ...input,
    '--span',
    '0,4',
    '--frames',
    'frames.jsonl',
    '--fps',
    '60',
    '--size',
    '1920x1080',
    '--bitrate',
    '12000000',
    '-o',
    'result.mp4',
  ],
};
const list = Object.fromEntries(
  Object.entries(commands).map(([id, args]) => [id, 'latkit ' + args.join(' ')]),
);

const execute = promisify(execFile);

// Only the fixed examples above are executable. Never pass request parameters to the CLI.
export function cli(root: string): Connect.NextHandleFunction {
  const fixtures = path.join(root, 'server/fixtures');
  const inputs = fs.readdirSync(fixtures);
  const dir = path.join(root, 'node_modules/.cache/latkit-lab');
  const binary = process.env.LATKIT_CLI
    ? path.resolve(process.env.LATKIT_CLI)
    : path.resolve(root, '../../target/cli/latkit' + (process.platform === 'win32' ? '.exe' : ''));
  const files = new Set(inputs);
  fs.cpSync(fixtures, dir, { recursive: true });
  let busy = false;
  async function handle(...[req, res, next]: Parameters<Connect.NextHandleFunction>) {
    const url = req.url?.split('?')[0] ?? '';
    if (!url.startsWith('/api/')) return next();
    const send = (body: unknown, status = 200) => {
      res
        .writeHead(status, { 'content-type': 'application/json', 'cache-control': 'no-store' })
        .end(JSON.stringify(body));
    };
    const host = req.headers.host;
    if (!host || !/^127\.0\.0\.1:\d+$/.test(host)) return send({ error: 'Local access only' }, 403);
    const id = url.slice(5);
    const start = performance.now();
    try {
      if (req.method === 'GET' && id === 'list') {
        return send({ commands: list, inputs });
      }
      if (req.method === 'GET' && id.startsWith('files/')) {
        const name = id.slice(6);
        if (!files.has(name)) return send({ error: 'Unknown file' }, 404);
        const file = path.join(dir, name);
        const mime: Record<string, string> = {
          '.mp4': 'video/mp4',
          '.jpg': 'image/jpeg',
          '.png': 'image/png',
          '.webp': 'image/webp',
        };
        res.writeHead(200, {
          'content-type': mime[path.extname(name)] ?? 'application/octet-stream',
          'content-length': fs.statSync(file).size,
          'cache-control': 'no-store',
        });
        fs.createReadStream(file)
          .on('error', () => res.destroy())
          .pipe(res);
        return;
      }
      if (
        req.method !== 'POST' ||
        req.headers.origin !== 'http://' + host ||
        req.headers['x-lab'] !== 'run' ||
        !Object.hasOwn(commands, id)
      )
        return send({ error: 'Unknown command' }, 403);
      if (busy) return send({ error: 'CLI busy' }, 409);
      busy = true;
      try {
        const args = commands[id]!;
        const { stdout, stderr } = await execute(binary, args, {
          cwd: dir,
          windowsHide: true,
          timeout: 180000,
          maxBuffer: 8 * 1024 * 1024,
        });
        const outputs =
          id === 'tile'
            ? ['history/frames.json']
            : id === 'series'
              ? fs
                  .readdirSync(dir)
                  .filter((f) => /^seq-\d+\.png$/.test(f))
                  .sort()
              : args[0] === 'render'
                ? [args.at(-1)!]
                : [];
        outputs.forEach((file) => files.add(file));
        const bytes = outputs.reduce((n, file) => n + fs.statSync(path.join(dir, file)).size, 0);
        send({ ms: performance.now() - start, stdout, stderr, outputs, bytes });
      } finally {
        busy = false;
      }
    } catch (reason) {
      const e = reason as NodeJS.ErrnoException & { stderr?: string };
      send(
        {
          error:
            e.code === 'ENOENT'
              ? 'Run cargo build -p latkit-cli --profile cli or set LATKIT_CLI.'
              : e.stderr || e.message,
          ms: performance.now() - start,
        },
        422,
      );
    }
  }
  return (req, res, next) => {
    void handle(req, res, next).catch(next);
  };
}
