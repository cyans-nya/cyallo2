// Types of the JSON report made by `playground/wasm` (see playground/README.md),
// and the loader for the WebAssembly module.

import wasmUrl from "./wasm/cyallo_playground.wasm?url";
import { ENTRY_CODE, type Entry } from "./sample";

/** One token. Offsets are byte offsets into the UTF-8 source. */
export interface Token {
  kind: string;
  start: number;
  end: number;
  /** Highlight class from `cyallo-highlight`, or null for whitespace and Eof. */
  class: string | null;
  trivia: boolean;
  /** Interned symbol number, for identifiers only. */
  symbol: number | null;
}

/** A lexer or parser diagnostic. */
export interface Diagnostic {
  /** Which stage reported it. */
  stage: "lexer" | "parser" | "hir";
  /** The error's variant name, such as `UnterminatedString`. */
  code: string;
  message: string;
  start: number;
  end: number;
  /** A suggested replacement that fixes it: byte ranges and their new text,
   *  applied together. Null if the stage knows none. */
  fix: { start: number; end: number; text: string }[] | null;
}

/** One AST node, in a generic shape so the viewer needs no per-node code. */
export interface AstNode {
  /** Node kind, such as `Binary` or `Call`. */
  type: string;
  start: number;
  end: number;
  /** Scalar properties, such as an operator or a name. */
  props: Record<string, string | number | boolean | null>;
  /** Child nodes, each under a field name (`lhs`, `args[0]`, ...). */
  children: { field: string; node: AstNode }[];
}

/** What the parser produced, if this build has a parser. */
export interface AstReport {
  /** What was parsed, such as `expression`. */
  entry: string;
  root: AstNode | null;
  /** The parser's own text dump of the tree, if it has one. */
  text: string | null;
}

/** The lowered HIR: a tree in the same shape as the AST's, and S-expressions. */
export interface HirReport {
  /** Generated nodes have a `desugaring` prop, lang items a `lang` prop, and
   *  generated bindings a `gen` prop holding the binding's number `n` (shown
   *  as `<_n>`). */
  root: AstNode;
  /** Without desugaring markers. */
  text: string;
  /** With a `#marker` on each generated node. */
  marked: string;
}

/** What a resolved name refers to, in short, for colouring. */
export type AirNameKind = "item" | "local" | "type" | "lang" | "module" | "deferred";

/** A resolved name in the source. */
export interface AirName {
  start: number;
  end: number;
  kind: AirNameKind;
  /** What it names, in words. */
  label: string;
  /** Where the named thing is written, if in this source. */
  target: { start: number; end: number } | null;
}

/** Name resolution and lang items, for a whole file. */
export interface AirReport {
  /** Problems in this source, or with no place (such as a missing lang item).
   * A warning doesn't stop the program from running. */
  errors: { message: string; start: number | null; end: number | null; warning: boolean }[];
  names: AirName[];
  /** What `core` binds each lang item to, or null. */
  lang: { item: string; target: string | null }[];
  /** Each routine's signature and what each `const` is, in source order
   * (type checking, stage 1). */
  signatures: { name: string; kind: string; text: string; start: number; end: number }[];
  /** What each type-building call written in the source expands to, at its
   * first place (stage 2). */
  expansions: { call: string; result: string; start: number; end: number }[];
}

/** One body's MIR: a routine's, a `const`'s or a closure's. */
export interface MirBody {
  /** `name`, or `outer::{closure#n}`. */
  name: string;
  start: number;
  end: number;
  blocks: number;
  locals: number;
  /** The body as text. */
  text: string;
}

/** MIR, for a whole file: built from AIR, then moves and exhaustiveness
 *  checked and drops elaborated. */
export interface MirReport {
  /** Problems in this source. */
  errors: { message: string; start: number | null; end: number | null; warning: boolean }[];
  /** Every body written in this source, in order. */
  bodies: MirBody[];
}

/** One function lowered to bytecode. */
export interface BytecodeFunction {
  name: string;
  /** The routine it is the code of, when known. */
  start: number | null;
  end: number | null;
  /** Its code's size in bytes. */
  size: number;
  /** How many registers its frame has. */
  registers: number;
  /** The disassembly. */
  text: string;
}

/** Bytecode, for a whole file: each routine lowered from its MIR. */
export interface BytecodeReport {
  /** Why each routine that isn't lowered yet wasn't. */
  errors: { message: string; start: number | null; end: number | null }[];
  /** Every function lowered, in order. */
  functions: BytecodeFunction[];
}

export interface Report {
  sourceLen: number;
  tokens: Token[];
  diagnostics: Diagnostic[];
  /** Null when the build has no parser yet. */
  ast: AstReport | null;
  /** The lowered HIR, for files, expressions and statements. */
  hir: HirReport | null;
  /** AIR, for a whole file only: the source is loaded as `main.ya` with
   *  `core`. */
  air: AirReport | null;
  /** MIR, for a whole file only, from the same analysis as `air`. */
  mir: MirReport | null;
  /** Bytecode, for a whole file only, lowered from `mir`. */
  bytecode: BytecodeReport | null;
  /** Set when the source could not be lexed at all (for example too large). */
  error: string | null;
}

/** What running a whole file's `main` did (`playground/wasm/src/run.rs`). */
export interface RunOutcome {
  /** `returned`: `main` returned; `stopped`: a trap, or the work limit;
   *  `not_run`: the program has errors, has no `main`, or uses what isn't
   *  lowered yet. */
  status: "returned" | "stopped" | "not_run";
  /** What `main` returned, as Cyallo writes it: `()`, `42`, `true`. Null
   *  when it returned a type not shown yet, or didn't return. */
  value: string | null;
  /** The type `main` returned when its value isn't shown yet. */
  type: string | null;
  /** Why it didn't run or stopped. */
  message: string | null;
  /** How many times a budget ran out: a measure of the work done. */
  interrupts: number | null;
}

/** What the module imports from the page: `debug_write(ptr, len)`, called
 *  with each piece of text a run prints, and `gc_event(kind, kept, freed,
 *  reserved)`, called as the collector works. Only a run on the worker does
 *  either, so the page's own instance gets ones that ignore them. */
export function imports(
  debugWrite: (ptr: number, len: number) => void,
  gcEvent: (kind: number, kept: number, freed: number, reserved: number) => void,
): WebAssembly.Imports {
  return { env: { debug_write: debugWrite, gc_event: gcEvent } };
}

export interface Exports {
  memory: WebAssembly.Memory;
  input_buffer(len: number): number;
  analyze(entry: number): void;
  /** Runs `main` doing at most `work` (`2 ** 64 - 1` for no limit), with
   *  the heap, stack and frame area limits in bytes, and the collector
   *  stressed as `stress` says (`GC_STRESS`). */
  run(work: bigint, heap: number, stack: number, area: number, stress: number): void;
  output_ptr(): number;
  output_len(): number;
}

/** The URL of the module, for the run worker to load its own instance. */
export { wasmUrl };

/** Writes `source` into the module's input buffer, calls `call`, and gives
 *  the JSON it wrote and how long it took. */
export function exchange(
  wasm: Exports,
  source: string,
  call: () => void,
): { json: unknown; millis: number } {
  const bytes = new TextEncoder().encode(source);
  const t0 = performance.now();
  const ptr = wasm.input_buffer(bytes.length);
  // `memory.buffer` must be read after the call: it can grow inside it.
  new Uint8Array(wasm.memory.buffer, ptr, bytes.length).set(bytes);
  call();
  const out = new Uint8Array(wasm.memory.buffer, wasm.output_ptr(), wasm.output_len());
  const millis = performance.now() - t0;
  return { json: JSON.parse(new TextDecoder().decode(out)), millis };
}

/** The loaded module, on the page's thread: analyze a source text. Runs go
 *  to a worker (`run.worker.ts`), so a long one leaves the page free. */
export interface Analyzer {
  analyze(source: string, entry: Entry): { report: Report; millis: number };
}

export async function loadAnalyzer(): Promise<Analyzer> {
  const ignore = () => {};
  const { instance } = await WebAssembly.instantiateStreaming(
    fetch(wasmUrl),
    imports(ignore, ignore),
  );
  const wasm = instance.exports as unknown as Exports;
  return {
    analyze(source: string, entry: Entry) {
      const { json, millis } = exchange(wasm, source, () => wasm.analyze(ENTRY_CODE[entry]));
      return { report: json as Report, millis };
    },
  };
}
