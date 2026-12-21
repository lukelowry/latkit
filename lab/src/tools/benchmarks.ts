import { scenarios } from '../bench/scenarios.ts';
import { button, el, select, message, group, fmt, mb } from '../ui.ts';
import { title, table, newFrame, waitFor, record } from './report.ts';

export default function benchmarks(room: HTMLElement, signal: AbortSignal) {
  title(
    room,
    'Benchmarks',
    'Keep this tab visible. Use the same viewport and zoom for comparisons.',
  );
  const names = Object.keys(scenarios),
    task = select(
      'Scenario',
      names.map((n) => [n.replace(/^./, (c) => c.toUpperCase()), n]),
      'shots',
      sizes,
    );

  const size = el('select'),
    notes = el('p', 'note'),
    info = el('p', 'note'),
    preview = el('div'),
    rows = el('div');
  size.setAttribute('aria-label', 'Workload size');
  function sizes() {
    const s = scenarios[task.value]!;
    size.replaceChildren(...s.sizes.map((n) => new Option(fmt(n) + ' ' + s.unit, String(n))));
    notes.textContent = s.about + '.';
  }
  sizes();
  const run = button('Run benchmark', () => sweep([[task.value, +size.value]]), 'primary');
  const range = button('Compare sizes', () =>
    sweep(scenarios[task.value]!.sizes.map((n) => [task.value, n])),
  );
  const quick = button('All at smallest size', () =>
    sweep(names.map((n) => [n, scenarios[n]!.sizes[0]!])),
  );
  let interrupted = false,
    controller: AbortController;
  const cancel = button('Stop', () => {
    interrupted = true;
    controller.abort();
    preview.replaceChildren();
  });
  cancel.disabled = true;
  const picks = [task, size, run, range, quick];
  room.append(el('div', 'row', ...picks, cancel), notes, group('Measurement', info), preview, rows);
  async function sweep(pairs: [string, number][]) {
    interrupted = false;
    controller = new AbortController();
    picks.forEach((b) => (b.disabled = true));
    cancel.disabled = false;
    rows.replaceChildren();
    let passed = 0,
      failed = 0;
    for (const [name, n] of pairs) {
      if (interrupted || signal.aborted) break;
      info.textContent = 'Running ' + name + ' / ' + fmt(n);
      const host = newFrame(preview, '/bench.html');
      const deadline = AbortSignal.any([controller.signal, signal, AbortSignal.timeout(180000)]);
      try {
        await waitFor(() => !!host.contentWindow?.bench, deadline);
        const stop = new Promise<never>((_, reject) =>
          deadline.addEventListener(
            'abort',
            () => reject(deadline.reason instanceof Error ? deadline.reason : Error('Stopped')),
            { once: true },
          ),
        );
        const r = structuredClone(
          await Promise.race([host.contentWindow!.bench.run(name, n), stop]),
        );
        const ok = !r.errors.length;
        if (ok) passed++;
        else failed++;
        record({ type: 'bench', ok, ...r });
        const lines = Object.entries(r.phases).map(([phase, c]) => [
          phase,
          fmt(c.ms),
          c.frames,
          fmt(c.cpu),
          fmt(c.cpu95),
          fmt(c.worst),
          fmt(c.act),
          c.gpu ? fmt(c.gpu) : '—',
          mb(c.resident),
          mb(c.held),
          mb(c.heap),
          fmt(c.work.uploaded),
          fmt(c.work.readbacks),
        ]);
        const videoRate =
          name === 'shots' && r.phases.video && r.phases.held
            ? el(
                'p',
                'ok',
                '30 frames per export / Moving ' +
                  fmt(30000 / r.phases.video.ms) +
                  ' fps / Held ' +
                  fmt(30000 / r.phases.held.ms) +
                  ' fps',
              )
            : null;
        const heading = name + ' / ' + fmt(n) + ' ' + scenarios[name]!.unit;
        rows.prepend(
          group(
            heading,
            videoRate,
            el(
              'p',
              'note',
              r.machine + ' / ' + r.idle + ' idle draws / ' + mb(r.budget) + ' budget',
            ),
            ...r.errors.map((e) => el('p', 'err', e)),
            table(
              [
                'Phase',
                'Time ms',
                'Frames',
                'CPU ms',
                'CPU P95',
                'CPU worst',
                'Act ms',
                'GPU ms',
                'Resident',
                'Held',
                'WASM',
                'Upload B',
                'Readbacks',
              ],
              lines,
            ),
          ),
        );
      } catch (e) {
        if (interrupted || signal.aborted) break;
        failed++;
        record({ type: 'bench', ok: false, name, size: n, error: message(e) });
        rows.prepend(group(name, el('p', 'err', message(e))));
      } finally {
        host.remove();
      }
    }
    info.textContent =
      (interrupted ? 'Stopped / ' : '') + passed + ' completed / ' + failed + ' failed';
    picks.forEach((b) => (b.disabled = false));
    cancel.disabled = true;
  }
}
