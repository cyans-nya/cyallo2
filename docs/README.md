# Cyallo docs

> **Debugging:** never print to stderr or stdout from the compiler. The CLI holds both locks while the compiler runs on another thread, so `eprintln!`, `println!` or `dbg!` hangs it. Write to a file; see [AGENTS.md](../AGENTS.md#debug-output-never-stderr-or-stdout).

| Document | What it covers |
| --- | --- |
| [Design note](./design_note.md) | The language and its implementation: pipeline, IRs, desugarings, backend rules |
| [Syntax](./syntax.md) | The surface syntax the parser follows (the settled questions, numbered S1 onward), and the few points still open |
| [Borrow checking](./borrow_check.md) | The rules the borrow checker enforces, written before the code: loans, regions, two-phase borrows, drops, signatures and the gc-effect rule, with the guarantee they give |
| [Shadow mode](./shadow_mode.md) | The interpreter that tracks every borrow, move and end of storage, and the fuzzer that runs the programs the borrow checker accepts on it: its model and its limits |
| [Open questions](./open_questions.md) | Design decisions not made yet, and the list of settled ones |
| [Lexer reference](./lexer_reference.md) | Research notes: SIMD scanning and keyword lookup in pierre's highlighter, and what carries over to Cyallo's lexer |
| [Collector comparison](./gc_comparison.md) | Research notes: how Go, V8 and the JVM collect garbage, and what Cyallo takes from each |
| [Type checking reference](./type_checking_reference.md) | Research notes: how Rust, Zig, Lean, Idris, C++ and Swift check types and evaluate type-level code, and the options this leaves for Cyallo's AIR checker |
| [Interpreter reference](./interpreter_reference.md) | Research notes: what V8's Ignition, JavaScriptCore's LLInt and Rust interpreters (Pulley, wasmi, Stitch) do to run bytecode fast, and what carries over to Cyallo's interpreter |
| [Code quality enforcements](./code_quality_enforcements.md) | Rules for writing code in this project |
| [Playground](../playground/README.md) | The web page that shows the tokens, AST, HIR, AIR and MIR of a source, and how it is built |
| [`core`](../core/lib.ya) | The source of `core`, the library every component gets, with its lang items |
| [Proposal: dead locals](./proposal_dead_locals.md) | Dropping dead writes to locals in lowered bytecode: the problem, the decision and what was built |
| [Ingredients](./ingredients.md) | Third-party libraries and what each is for |
