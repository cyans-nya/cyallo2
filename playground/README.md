# Cyallo playground

A web page for looking at what the lexer and the parser make of a piece of source, in the style of the oxc playground. Type on the left. On the right are the tokens, the AST, the diagnostics, and the raw report.

## Running it

It needs [Vite+](https://viteplus.dev) (the `vp` command) and the project's pinned nightly with the `wasm32-unknown-unknown` target:

```bash
rustup target add wasm32-unknown-unknown --toolchain nightly-2026-10-19
```

```bash
cd playground/web && vp install && vp dev
```

- **Toolchain.** Vite+ fetches the pinned Node.js (26.13.1) and pnpm (12.23.0) from `devEngines` in `package.json`.
- **The WebAssembly module** is built by a small Vite plugin, `wasm-plugin.ts`, whenever `vp dev` or `vp build` starts. In dev it also rebuilds the module and reloads the page when a Rust file under `crates/` or `playground/wasm/src/` changes.
- **`vp build`** writes a static site to `playground/web/dist`, which works from any directory.
- **`vp run check`** runs `vp check` (format and lint) and then `svelte-check` and `tsc` for types. Vite+'s own type checker is off, because it can't see what `.svelte` files export.
- **In the Claude desktop app,** the `playground` entry in `.claude/launch.json` starts the same dev server.

## What it shows

- **Parse as:** File (the default), Expression, Statements (the inside of a block), Type or Pattern. **Tokens only** lexes without parsing. Switching kind replaces an unedited sample with the sample for the new kind.
- **Tokens:** every token's kind, byte range and text. Whitespace and comments are hidden unless you switch them on.
- **AST:** the tree, with each node's fields and properties. *Text* is the parser's own S-expression dump, and *JSON* is the tree as data.
- **HIR:** the lowered HIR, for File, Expression and Statements, pretty-printed from the HIR crate's S-expressions. `<lang X>` is a lang item and `<_n>` a generated binding. With markers on, each generated node shows which desugaring made it (`#for`, `#while`, `#while-let`, `#range`, `#question-mark`).
- **Diagnostics:** lexer, parser and HIR problems, with line and column.
- **JSON:** the whole report.

Hovering a token, node or diagnostic highlights its source. Clicking one selects it in the editor. Moving the cursor highlights the token and the deepest AST node under it. The editor colours tokens with the same classes as `cyallo-highlight` and underlines problems.

**Share** copies a link that holds the source and the parse kind (`#as=<kind>&code=<base64url of the UTF-8 source>`). The source and the kind are also kept in local storage.

## How it is built

- **`wasm/`** is a Rust crate, built for `wasm32-unknown-unknown` with SIMD128 enabled, so the lexer's `u8x16` scans use real vector instructions. It is not part of the root workspace (it has its own `[workspace]`). It depends on `cyallo-lexer`, `cyallo-highlight`, `cyallo-parser` and `cyallo-hir` by path and has no other dependencies. It contains no `unsafe` code: it owns both buffers it shares with the page and only hands out their addresses.
  - `src/lib.rs`: the four exports. The page calls `input_buffer(len)` and writes the UTF-8 source there, calls `analyze(entry)`, then reads `output_len()` bytes of JSON at `output_ptr()`. `entry` is 0 for tokens only, 1 for an expression, 2 for a type, 3 for a pattern, 4 for statements (a block body) and 5 for a whole file.
  - `src/report.rs`: lexes, parses and lowers to HIR, and writes the report.
  - `src/tree.rs`: turns the parser's typed AST into the generic tree below, so the page needs no code per node kind. The parser crate isn't changed for this: it walks the public AST, as the parser's own printer does.
  - `src/json.rs`: a small JSON writer, to avoid a serialization dependency.
- **`web/`** is the page: Svelte 5, shadcn-svelte components, Tailwind CSS and CodeMirror 6, built with Vite+.
  - `wasm-plugin.ts`: builds the WebAssembly module for `vp dev` and `vp build`.
  - `src/lib/analysis.ts`: loads the module, and the report types.
  - `src/lib/offsets.ts`: converts the report's byte offsets to the editor's UTF-16 offsets, and to lines and columns.
  - `src/lib/editor.ts`: the CodeMirror setup.
  - `src/lib/state.svelte.ts`: the shared state, local storage and share links.
  - `src/lib/sexpr.ts`: pretty-prints the one-line S-expression dumps (AST text and HIR).
  - `src/lib/components/playground/`: the editor and the output panes. `src/lib/components/ui/` holds the shadcn-svelte components, as the shadcn-svelte CLI generated them.

## The report

All offsets are byte offsets into the UTF-8 source.

```ts
{
  sourceLen: number,
  tokens: { kind, start, end, class, trivia, symbol }[],  // class: a cyallo-highlight class, or null
  diagnostics: { stage: "lexer" | "parser" | "hir", code, message, start, end }[],
  ast: null | {                                          // null when lexing only
    entry: "file" | "expression" | "statements" | "type" | "pattern",
    root: Node,
    text: string,                                        // the parser's S-expression dump
  },
  hir: null | { text: string, marked: string },          // S-expressions, plain and with desugaring markers
  error: string | null,                                  // the source could not be lexed at all
}

Node = {
  type: string,                                          // Binary, Call, ShapeType, OrPat, ...
  start: number, end: number,
  props: { [name]: string | number | boolean },          // operators, names, flags
  children: { field: string, node: Node }[],             // lhs, args[0], fields[1], ...
}
```

## When the AST changes

Each new node kind needs a case in `wasm/src/tree.rs`. The `match` statements there have no wildcard arm, so the build fails until every new kind is handled.
