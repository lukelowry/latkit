/**
 * A jobs worker accepts stateless jobs, commands addressed to a recording session, and files to
 * write to a store in the origin private file system.
 */
import { initSync, job } from '../pkg/latkit_jobs.js';
import { write } from './opfs.js';
import { RecordingSession, type Command } from './recording-session.js';

const sessions = new Map<number, RecordingSession>();
const scope = globalThis as unknown as {
  onmessage: (
    e: MessageEvent<
      | WebAssembly.Module
      | Uint8Array
      | { session: number; command: Command }
      | { write: string; bytes: Uint8Array<ArrayBuffer>; replace: boolean }
    >,
  ) => void;
  postMessage(value: unknown, transfer?: Transferable[]): void;
};
scope.onmessage = ({ data }) => {
  let input: Uint8Array | undefined;
  try {
    if (data instanceof WebAssembly.Module) {
      initSync({ module: data });
      scope.postMessage({ ready: true });
    } else if (data instanceof Uint8Array) {
      const bytes = job(data);
      scope.postMessage({ bytes }, [bytes.buffer]);
    } else if ('write' in data) {
      write(data.write, data.bytes, data.replace).then(
        () => scope.postMessage({ written: true }),
        (error: unknown) => scope.postMessage({ error: String(error) }),
      );
    } else {
      const { session, command } = data;
      if (command.kind === 'append') input = command.bytes;
      let owner = sessions.get(session);
      if (!owner && command.kind === 'open') {
        owner = new RecordingSession();
        sessions.set(session, owner);
      }
      if (!owner) throw Error('missing recording session');
      const result = owner.run(command);
      if (command.kind === 'close') sessions.delete(session);
      const transfer = (result.files ?? []).map(([, bytes]) => bytes.buffer as ArrayBuffer);
      if (result.bytes) transfer.push(result.bytes.buffer as ArrayBuffer);
      if (input) transfer.push(input.buffer as ArrayBuffer);
      scope.postMessage(input ? { ...result, input } : result, transfer);
    }
  } catch (error) {
    scope.postMessage({ error: String(error), input }, input ? [input.buffer as ArrayBuffer] : []);
  }
};
