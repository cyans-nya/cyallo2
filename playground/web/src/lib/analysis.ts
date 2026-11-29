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

export interface Report {
  sourceLen: number;
  tokens: Token[];
  diagnostics: Diagnostic[];
  /** Null when the build has no parser yet. */
  ast: AstReport | null;
  /** The lowered HIR as S-expressions, for files, expressions and statements. */
  hir: { text: string; marked: string } | null;
  /** Set when the source could not be lexed at all (for example too large). */
  error: string | null;
}

interface Exports {
  memory: WebAssembly.Memory;
  input_buffer(len: number): number;
  analyze(entry: number): void;
  output_ptr(): number;
  output_len(): number;
}

/** The loaded module, with one method: analyze a source text. */
export interface Analyzer {
  analyze(source: string, entry: Entry): { report: Report; millis: number };
}

export async function loadAnalyzer(): Promise<Analyzer> {
  const { instance } = await WebAssembly.instantiateStreaming(fetch(wasmUrl), {});
  const wasm = instance.exports as unknown as Exports;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();
  return {
    analyze(source: string, entry: Entry) {
      const bytes = encoder.encode(source);
      const t0 = performance.now();
      const ptr = wasm.input_buffer(bytes.length);
      // `memory.buffer` must be read after the call: it can grow inside it.
      new Uint8Array(wasm.memory.buffer, ptr, bytes.length).set(bytes);
      wasm.analyze(ENTRY_CODE[entry]);
      const out = new Uint8Array(wasm.memory.buffer, wasm.output_ptr(), wasm.output_len());
      const millis = performance.now() - t0;
      const report = JSON.parse(decoder.decode(out)) as Report;
      return { report, millis };
    },
  };
}
