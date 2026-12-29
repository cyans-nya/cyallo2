// Runs `main` off the page's thread, so a long run leaves the page free and
// the Stop button can end it (`worker.terminate()`). The worker loads its
// own instance of the module. Each piece of text the program prints is sent
// to the page when it is printed: the run holds this thread, so nothing
// held back could be sent until the run ends. The page gathers the pieces
// and shows them once a frame. What the collector does is timed here, and
// summed up for the page every so often and as the run ends.

import { exchange, imports, wasmUrl, type Exports, type RunOutcome } from "./analysis";
import { GcRecorder, type GcSummary } from "./collector";
import { GC_STRESS, type RunLimits } from "./limits";

/** The page asks for one run at a time. */
export interface RunRequest {
  source: string;
  /** The most work it may do, in bytes of code as the interpreter's
   *  budgets count them, or null for no limit. */
  work: number | null;
  limits: RunLimits;
}

/** What the module takes for no work limit: `u64::MAX`. */
const NO_LIMIT = 2n ** 64n - 1n;

/** What the worker tells the page: text printed so far, or how the run ended. */
export type RunMessage =
  | { kind: "printed"; text: string }
  | { kind: "collector"; collector: GcSummary }
  | { kind: "done"; outcome: RunOutcome; millis: number; cut: boolean; collector: GcSummary }
  | { kind: "failed"; message: string };

/** The most printed text a run sends, in UTF-16 units: more than anyone
 *  reads, and little enough that the page lays it out in a few
 *  milliseconds as it grows. */
const PRINTED_LIMIT = 1 << 18;

/** How often, at most, a run going on sends what its collector did. */
const COLLECTOR_EVERY_MS = 100;

/** The kinds `gc_event` is called with (`playground/wasm/src/lib.rs`). */
const PAUSE = 0;
const SWEPT = 1;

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
let recorder = new GcRecorder();
let started = 0;
let reported = 0;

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

/** `gc_event(kind, kept, freed, reserved)`: what the collector does, as it
 *  does it. The sizes come as `i32`s, read here as unsigned. */
function gcEvent(kind: number, kept: number, freed: number, reserved: number) {
  const now = performance.now() - started;
  if (kind === PAUSE) {
    recorder.pause(now);
  } else if (kind === SWEPT) {
    recorder.sweep(now, kept >>> 0, freed >>> 0, reserved >>> 0);
  } else {
    recorder.resume(now);
    if (now - reported >= COLLECTOR_EVERY_MS) {
      reported = now;
      post({ kind: "collector", collector: recorder.summary() });
    }
  }
}

const ready = WebAssembly.instantiateStreaming(fetch(wasmUrl), imports(debugWrite, gcEvent)).then(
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
    const { source, work, limits } = event.data;
    const limit = work === null ? NO_LIMIT : BigInt(work);
    const stress = GC_STRESS.find((s) => s.value === limits.stress)?.code ?? 0;
    recorder = new GcRecorder();
    started = performance.now();
    reported = 0;
    const { json, millis } = exchange(module, source, () =>
      module.run(limit, limits.heap, limits.stack, limits.area, stress),
    );
    decoder.decode();
    const collector = recorder.summary();
    post({ kind: "done", outcome: json as RunOutcome, millis, cut, collector });
  } catch (cause) {
    post({ kind: "failed", message: String(cause) });
  }
};
