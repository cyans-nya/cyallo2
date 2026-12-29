# Cyallo playground

A web page for looking at what the compiler makes of a piece of source, and for running it, in the style of the oxc playground. Type on the left. On the right are the tokens, the AST, the HIR, AIR (names resolved), MIR, the diagnostics, and the raw report.

## Running it

It needs [Vite+](https://viteplus.dev) (the `vp` command) and the project's pinned nightly with the `wasm32-unknown-unknown` target:

```bash
rustup target add wasm32-unknown-unknown --toolchain nightly-2026-12-22
```

```bash
cd playground/web && vp install && vp dev
```

- **Toolchain.** Vite+ fetches the pinned Node.js (26.15.1) and pnpm (12.30.1) from `devEngines` in `package.json`.
- **The WebAssembly module** is built by a small Vite plugin, `wasm-plugin.ts`, whenever `vp dev` or `vp build` starts. Production builds (`vp build`) also optimize and strip debug info with `wasm-opt` when available in `PATH` (skipped in dev for fast reloads). In dev it also rebuilds the module and reloads the page when a Rust file under `crates/` or `playground/wasm/src/` changes.
- **`vp build`** writes a static site to `playground/web/dist`, which works from any directory.
- **`vp run check`** runs `vp check` (format and lint) and then `svelte-check` and `tsc` for types. Vite+'s own type checker is off, because it can't see what `.svelte` files export.
- **In the Claude desktop app,** the `playground` entry in `.claude/launch.json` starts the same dev server.
- **`core`'s source** (`core/*.ya`) is compiled into the module, so editing it also rebuilds and reloads in dev.

## What it shows

- **Parse as:** File (the default), Expression, Statements (the inside of a block), Type or Pattern. **Tokens only** lexes without parsing. Switching kind replaces an unedited sample with the sample for the new kind. The File sample, shown on a first visit, is the prime numbers example.
- **Examples:** first, the sample for the current kind. Then longer programs, each parsed as a File and opened on the tab worth seeing first. The ones that run open on Run: prime numbers, FizzBuzz, Fibonacci, sorting and binary search, shapes and pipes. **Garbage collection** has programs that keep the collector busy: short-lived rings of objects, a list that stays live among garbage, a `weak gc` pointer and a `gc ref`, a `gc Vec` of objects, and one that runs out of memory on purpose. The rest show what the compiler makes of a feature: a tour, generics and traits, components and worlds, desugaring, memory and views, closures, patterns, and error recovery. They are `.ya` files in `web/src/lib/examples/`, and tests in `wasm/` check that each one except `recovery.ya` has no problem, and that the collection examples print and return what they say.
- **Tokens:** every token's kind, byte range and text, a thousand rows at a time. Whitespace and comments are hidden unless you switch them on.
- **AST:** the tree, with each node's fields and properties. A folded node shows how many children it has. *Text* is the parser's own S-expression dump, and *JSON* is the tree as data.
- **HIR:** the lowered HIR, for File, Expression and Statements. *Tree* works like the AST tree; *Text* is the HIR crate's S-expression dump, coloured; *JSON* is the tree as data. `<lang X>` is a lang item and `<_n>` a generated binding. With markers on (the switch also shows how many nodes were generated), each generated node shows which desugaring made it (`#for`, `#while`, `#while-let`, `#range`, `#question-mark`). A generated node's range is that of the construct it came from.
- **AIR:** for a File only. The source is loaded as `main.ya`, with `core` bound as `core` and the built-in `debug` component as `debug`. Every declaration is checked; no `main` is needed. It shows AIR's problems (such as names that don't resolve), every resolved name with what it refers to, and what `core` binds each lang item to. Each section folds. Names are coloured by kind (item, local, type, lang, module, deferred), and the kind buttons above them hide or show a kind. A name whose definition is in the source has a link to it: hovering the link highlights the definition, and clicking it selects it. AIR's problems are not counted in the problem badge: until there is a `std` and a prelude, most programs have some.
- **MIR:** for a File only, built from the same analysis as AIR. Each routine body, `const` value and closure written in the source is a section with its MIR as text (blocks, locals and the operations coloured), and the problems MIR's checks find come first: a value used after a move, a variable read where it may not be set, a move out from behind a reference or pointer, and a `match` or `let` pattern that doesn't cover every value. Drops are shown elaborated, with drop flags where needed. Hovering a body's place highlights it in the source, and clicking selects it. Like AIR's, these problems are not counted in the problem badge.
- **Bytecode:** for a File only: each routine lowered from its MIR to the interpreter's instructions, and why each routine that isn't lowered yet wasn't. A program with an error from any earlier stage is not lowered at all: the earlier panes recover and show what they can, and Bytecode and Run stop there.
- **Run:** for a File only. **Run** checks the source and calls `main`, a `proc` with no parameters, on the interpreter, as `cyallo run` does, and shows what it printed through `debug::print` and `debug::println`, what it returned (a primitive's value, or the type of anything else), why it didn't run, or the trap that stopped it, with the time taken and the interrupts counted. It runs only when asked, on a Web Worker, so the page stays free while it runs: what the program prints shows as it prints it, and **Stop** ends the run. A run also stops by itself at its limits, chosen from the **Limits** menu beside Run and kept in local storage (share links don't carry them); the menu's button names each one that isn't the default:
  - **Work budget,** in bytes of code as the interpreter's budgets count them: 36M, 360M (the default, about half a second for a tight loop), 3.6G, 36G, another number, or none, when only Stop ends it.
  - **Heap limit:** 1, 16, 64 (the default) or 256 MiB.
  - **Stack limit** (registers) and **Frame area limit** (locals that live in memory): 64 KiB, 1, 8 (the default) or 64 MiB.
  - The heap, stack and frame area also take a typed size, from 1 KiB to 1 GiB.
  - **GC stress:** off (the default), full (collect at every allocation) or incremental (always marking).

  At most 262,144 characters of what it prints are shown. A result greyed out was run on an earlier version of the source.
- **Collector:** below a run's result, what the collector did: the cycles, the longest pause and the total, the most `gc` memory in use, what was freed and what the heap's pages take; a chart of the `gc` memory in use, which falls at each cycle from what was there to what was kept; and a row for each of the first 1,000 cycles. It updates while the program runs and stays after a trap or Stop. Browsers round a worker's clock, so a short pause shows as under 0.1 ms. An object that never leaves its function is not put on the heap, so a program may allocate and show no cycle. `cyallo run --gc-trace <file>`, with the `tracing` feature, writes the same figures for a native run.
- **Diagnostics:** lexer, parser and HIR problems, with line and column and the line's text.
- **JSON:** the whole report, with its size and a Copy button.

Hovering a token, node, diagnostic or name highlights its source. Clicking one selects it in the editor. Moving the cursor highlights the token and the deepest AST node under it. The editor colours tokens with the same classes as `cyallo-highlight` and underlines problems; hovering an underline shows its message.

Each pane's list is one tab stop. Inside it, the up and down arrows (and Home and End) move between rows, and Enter selects a row's source. In a tree, left and right fold and unfold, and left on a folded node moves to its parent. In AIR, right moves to a name's definition link.

The header shows the token count, the problem count (click it to open Diagnostics) and the time the module took. On narrow screens the parse kind becomes a menu, and on a phone Share, the theme and the figures move into the "More" menu (`⋯`). The editor sits above the output below 768 pixels. On a touch screen, selecting from a pane does not focus the editor, so the keyboard does not open.

The output pane shown, and each pane's own choices (Tree, Text or JSON, the markers, whitespace), are kept while switching panes. The output pane is also kept in session storage, so a reload opens the same one.

A syntax tree may be at most 48 levels deep here, far below the language's default of 1,024: the tree views draw one nested component per level, and a much taller tree overflows the browser's stack. Deeper code is reported as a problem.

**Share** copies a link that holds the source and the parse kind (`#as=<kind>&code=<base64url of the UTF-8 source>`). The source and the kind are also kept in local storage.

## How it is built

- **`wasm/`** is a Rust crate, built for `wasm32-unknown-unknown` with SIMD128 enabled, so the lexer's `u8x16` scans use real vector instructions, and with tail calls, which the interpreter's `become` dispatch needs (so the playground needs Chrome 112, Firefox 121 or Safari 18.2 or later), and with an 8 MiB stack, since the front end runs on it. All three are set in `wasm/.cargo/config.toml`, which Cargo reads only when run from that folder or below. It is not part of the root workspace (it has its own `[workspace]`). It depends on `cyallo-lexer`, `cyallo-highlight`, `cyallo-parser`, `cyallo-hir`, `cyallo-air`, `cyallo-mir`, `cyallo-bytecode` and `cyallo-run` by path and has no other dependencies. Its only `unsafe` is the declaration of the two functions the page provides: `env.debug_write(ptr, len)`, which `run` calls with each piece of text the program prints, and `env.gc_event(kind, kept, freed, reserved)`, which it calls as a pause starts (kind 0), as a cycle ends (1, with its sizes in bytes) and as the pause ends (2); it owns both buffers it shares with the page and only hands out their addresses.
  - `src/lib.rs`: the five exports. The page calls `input_buffer(len)` and writes the UTF-8 source there, calls `analyze(entry)` or `run(work, heap, stack, area, stress)` (`work` a `u64`, so a `BigInt` from JavaScript, `u64::MAX` for no limit; `heap`, `stack` and `area` in bytes; `stress` 0 for off, 1 for full, 2 for incremental), then reads `output_len()` bytes of JSON at `output_ptr()`. `entry` is 0 for tokens only, 1 for an expression, 2 for a type, 3 for a pattern, 4 for statements (a block body) and 5 for a whole file.
  - `src/report.rs`: lexes, parses and lowers to HIR, and writes the report.
  - `src/tree.rs`: turns the parser's typed AST into the generic tree below, so the page needs no code per node kind. The parser crate isn't changed for this: it walks the public AST, as the parser's own printer does.
  - `src/hir_tree.rs`: turns the lowered HIR into the same generic tree. Generated nodes get a `desugaring` prop, lang items a `lang` prop, and generated bindings a `gen` prop: the binding's number, since in HIR a generated binding is a number, not a name. Only the page writes it as `<_n>`.
  - `src/air.rs`: the AIR part of the report.
  - `src/mir.rs`: the MIR part of the report, built from the same analysis.
  - `src/bytecode.rs`: the bytecode part of the report, lowered from that MIR.
  - `src/run.rs`: what `run()` writes: `{ status, value, type, message, interrupts }`, where `status` is `returned`, `stopped` or `not_run`. `value` is what `main` returned as Cyallo writes it, `type` the type of a result not shown yet, and `message` why it didn't run or stopped. What the program prints through `debug` goes to the page's `debug_write` as it is printed.
  - `src/json.rs`: a small JSON writer, to avoid a serialization dependency.
- **`web/`** is the page: Svelte 5, shadcn-svelte components, Tailwind CSS and CodeMirror 6, built with Vite+.
  - `wasm-plugin.ts`: builds the WebAssembly module for `vp dev` and `vp build`.
  - `src/lib/analysis.ts`: loads the module on the page's thread, for analysis, and the report types.
  - `src/lib/run.worker.ts`: the Web Worker that runs `main` on its own instance of the module. It sends each piece of printed text to the page as it is printed, since the run holds the worker's thread and nothing held back could be sent until it ends; the page gathers the pieces and shows them once a frame. It also times the collector's pauses, and sends what it has summed up at most every 100 ms and as the run ends.
  - `src/lib/collector.ts`: sums the collector's events up into totals, cycle rows and chart points, within a bound.
  - `src/lib/limits.ts`: the run limits, their presets, and reading typed and saved sizes.
  - `src/lib/offsets.ts`: converts the report's byte offsets to the editor's UTF-16 offsets, and to lines and columns.
  - `src/lib/editor.ts`: the CodeMirror setup, with the tooltip for problems.
  - `src/lib/state.svelte.ts`: the shared state, local and session storage, and share links.
  - `src/lib/output.ts`: the output tabs, and helpers the panes share for counts.
  - `src/lib/keyboard.ts`: the arrow keys for a pane's rows.
  - `src/lib/examples.ts` and `src/lib/examples/`: the Examples menu.
  - `src/lib/sexpr.ts`: pretty-prints and colours the one-line S-expression dumps (AST text and HIR).
  - `src/lib/components/playground/`: the header, the editor and the output panes. `PaneToolbar` is the row at the top of every pane, `EmptyState` what a pane shows when it has nothing to show, and `TreePane` the Tree, Text and JSON views that the AST and HIR panes share. `src/lib/components/ui/` holds the shadcn-svelte components, as the shadcn-svelte CLI generated them.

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
  hir: null | {
    root: Node,                                          // with desugaring, lang and gen props
    text: string, marked: string,                        // S-expressions, plain and with desugaring markers
  },
  air: null | {                                          // for a whole file only
    errors: { message, start, end, warning }[],          // start and end are null for a problem with no place
    names: { start, end, kind, label, target }[],        // target: where the named thing is, if in this source
    lang: { item, target }[],                            // target: what core binds it to, or null
    signatures: { name, kind, text, start, end }[],      // each routine's signature, or what a const is (types, stage 1)
    expansions: { call, result, start, end }[],          // what each type-building call expands to (stage 2)
  },
  mir: null | {                                          // for a whole file only
    errors: { message, start, end, warning }[],          // moves and exhaustiveness
    bodies: { name, start, end, blocks, locals, text }[],  // each body written in the source, as text
  },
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

Each new node kind needs a case in `wasm/src/tree.rs`, and each new HIR node kind one in `wasm/src/hir_tree.rs`. The `match` statements there have no wildcard arm, so the build fails until every new kind is handled.
