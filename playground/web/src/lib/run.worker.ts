// Runs `main` off the page's thread, so a long run leaves the page free and
// the Stop button can end it (`worker.terminate()`). The worker loads its
// own instance of the module. Each piece of text the program prints is sent
// to the page when it is printed: the run holds this thread, so nothing
// held back could be sent until the run ends. The page gathers the pieces
// and shows them once a frame.

import { exchange, imports, wasmUrl, type Exports, type RunOutcome } from "./analysis";

/** The page asks for one run at a time. */
export interface RunRequest {
  source: string;
  /** The most work it may do, in bytes of code as the interpreter's
   *  budgets count them, or null for no limit. */
  work: number | null;
}

/** What the module takes for no work limit: `u64::MAX`. */
const NO_LIMIT = 2n ** 64n - 1n;

/** What the worker tells the page: text printed so far, or how the run ended. */
export type RunMessage =
  | { kind: "printed"; text: string }
  | { kind: "done"; outcome: RunOutcome; millis: number; cut: boolean }
  | { kind: "failed"; message: string };

/** The most printed text a run sends, in UTF-16 units: more than anyone
 *  reads, and little enough that the page lays it out in a few
 *  milliseconds as it grows. */
const PRINTED_LIMIT = 1 << 18;

/** The worker's own scope, as far as it is used: the app's types are the
 *  page's (`DOM`), which don't describe a worker. */
interface WorkerScope {
  postMessage(message: RunMessage): void;
  onmessage: ((event: MessageEvent<RunRequest>) => void) | null;
}

const scope = self as unknown as WorkerScope;
const post = (message: RunMessage) => scope.postMessage(message);

let wasm: Exports | null = null;
const decoder = new TextDecoder();
let sent = 0;
let cut = false;

/** `debug_write(ptr, len)`: one piece of what the program prints, sent as
 *  it comes, until the limit. */
function debugWrite(ptr: number, len: number) {
  if (!wasm || cut) return;
  const text = decoder.decode(new Uint8Array(wasm.memory.buffer, ptr, len), { stream: true });
  const room = PRINTED_LIMIT - sent;
  const kept = text.length > room ? text.slice(0, room) : text;
  cut = kept.length < text.length;
  sent += kept.length;
  if (kept !== "") post({ kind: "printed", text: kept });
}

const ready = WebAssembly.instantiateStreaming(fetch(wasmUrl), imports(debugWrite)).then(
  ({ instance }) => {
    wasm = instance.exports as unknown as Exports;
    return wasm;
  },
);

scope.onmessage = async (event) => {
  try {
    const module = await ready;
    sent = 0;
    cut = false;
    const { source, work } = event.data;
    const limit = work === null ? NO_LIMIT : BigInt(work);
    const { json, millis } = exchange(module, source, () => module.run(limit));
    decoder.decode();
    post({ kind: "done", outcome: json as RunOutcome, millis, cut });
  } catch (cause) {
    post({ kind: "failed", message: String(cause) });
  }
};
