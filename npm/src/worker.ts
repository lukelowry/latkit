/**
 * A jobs worker accepts stateless jobs, commands addressed to a recording session, and files to
 * write to a store in the origin private file system.
 */
import { initSync, job } from '../pkg/latkit_jobs.js';
import { writeAll, type FileWrite } from './opfs.js';
import { RecordingSession, failed, type Command } from './recording-session.js';

const sessions = new Map<number, RecordingSession>();
const scope = globalThis as unknown as {
  onmessage: (
    e: MessageEvent<
      | WebAssembly.Module
      | Uint8Array
      | { session: number; command: Command; input?: Uint8Array }
      | { write: FileWrite[] }
    >,
  ) => void;
  postMessage(value: unknown, transfer?: Transferable[]): void;
};
scope.onmessage = ({ data }) => {
  let input: Uint8Array | undefined;
  let recording = false;
  try {
    if (data instanceof WebAssembly.Module) {
      initSync({ module: data });
      scope.postMessage({ ready: true });
    } else if (data instanceof Uint8Array) {
      const bytes = job(data);
      scope.postMessage({ bytes }, [bytes.buffer]);
    } else if ('write' in data) {
      writeAll(data.write).then(
        (failures) => scope.postMessage({ failures }),
        (error: unknown) => scope.postMessage({ error: String(error) }),
      );
    } else {
      recording = true;
      const { session, command } = data;
      input = data.input;
      let owner = sessions.get(session);
      if (!owner && (command.kind === 'open' || command.kind === 'create')) {
        owner = new RecordingSession();
        sessions.set(session, owner);
      }
      if (!owner) throw Error('missing recording session');
      const result = owner.run(command, input);
      if (command.kind === 'close') sessions.delete(session);
      const sent = [...result.files, ...result.publish].map(([, bytes]) => bytes);
      sent.push(...result.packets);
      if (result.index) sent.push(result.index);
      if (result.bytes) sent.push(result.bytes);
      if (input) sent.push(input);
      scope.postMessage(
        input ? { ...result, input } : result,
        sent.map((bytes) => bytes.buffer as ArrayBuffer),
      );
    }
  } catch (error) {
    scope.postMessage(
      { error: recording ? failed(error) : String(error), input },
      input ? [input.buffer as ArrayBuffer] : [],
    );
  }
};
