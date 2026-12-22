# Ingredients

Third-party libraries Cyallo builds on, and what each one is for.

| Role | Choice | Notes |
| --- | --- | --- |
| Allocator | [rustfs-mimalloc](https://crates.io/crates/rustfs-mimalloc) (mimalloc v3) | In `Cargo.toml` |
| Small strings | [smol_str](https://crates.io/crates/smol_str) | MIR's constant text and the names in its errors |
| Derives without bounds | [derive-where](https://crates.io/crates/derive-where) | MIR's types are generic over an allocator, which a plain `derive` would require to be `PartialEq`, `Hash` and so on. Every caller passes `Global`: a mimalloc heap for each MIR was measured to cost time and memory |
| Hash maps | [hashbrown](https://crates.io/crates/hashbrown) with [allocator-api2](https://crates.io/crates/allocator-api2) | `cyallo-air` uses it for its default hasher, which made analysis about 15% faster than with `std`'s but resists hash flooding less. The MIR builder and borrow checker use it through `crates/cyallo-mir/src/map.rs`. `std`'s cannot take an allocator yet, and `hashbrown`'s `nightly` feature, which would take the standard one, breaks other users of `hashbrown` in the workspace |
| JIT, baseline | [Winch](https://github.com/bytecodealliance/wasmtime/tree/main/winch), modified and vendored | Upstream Winch is Wasmtime's baseline compiler and translates WebAssembly. Ours is modified to translate Cyallo bytecode (see [Bytecode](./design_note.md#bytecode)) |
| JIT, efficiency and performance tiers | [Cranelift](https://github.com/bytecodealliance/wasmtime/tree/main/cranelift), used directly | Efficiency: `opt_level = none`. Performance: `opt_level = speed`. Both use the `backtracking` register allocator. See [Execution tiers](./design_note.md#execution-tiers) |
| Fast hash maps | [rustc-hash](https://crates.io/crates/rustc-hash) | `FxHashMap`, for the type table in `crates/cyallo-air/src/types.rs`, where the standard hasher cost about 15 ms on the front-end benchmark |
| Manifest parsing | [toml_edit](https://crates.io/crates/toml_edit), `parse` feature only | Reads `cyallo.toml` (Q31). Used only in `crates/cyallo-manifest` |
| Unicode identifiers | [unicode-ident](https://crates.io/crates/unicode-ident) | The lexer's XID check for identifiers with non-ASCII characters. Used only in `crates/cyallo-lexer/src/unicode.rs` |
| Property testing | [proptest](https://crates.io/crates/proptest) | Dev-dependency only, for tests that check a property over generated input. Used in the tests of `cyallo-lexer`, `cyallo-highlight`, `cyallo-parser`, `cyallo-hir`, `cyallo-air`, `cyallo-lsp` and the `cyallo` binary |
| Diagnostics | [oxc_diagnostics](https://crates.io/crates/oxc_diagnostics) | Has its own graphical renderer (since 0.160 it no longer builds on `miette`). Used in `src/diagnostics.rs` for the reports of `cyallo pretty` (lexing problems) and `cyallo check` (problems from every stage) |
| CLI | [clap](https://crates.io/crates/clap) | In `Cargo.toml` |
| Terminal | [crossterm](https://crates.io/crates/crossterm) | |
| Playground site | [Svelte](https://svelte.dev) 5, [shadcn-svelte](https://www.shadcn-svelte.com) (on [Bits UI](https://bits-ui.com) and [Tailwind CSS](https://tailwindcss.com)), [CodeMirror](https://codemirror.net) 6, built and run with [Vite+](https://viteplus.dev) (which pins Node.js and pnpm) | Only in `playground/web`, which is not part of the Rust build. See [playground/README.md](../playground/README.md) |
| Error boxing and display | [color-eyre](https://crates.io/crates/color-eyre) | For the binary only; library crates use typed errors (see the proposal in [Code quality](./code_quality_enforcements.md#proposed-additions)) |

## Vendored code

Vendored, modified upstream code (Winch) needs to record:

- the upstream version or commit it was taken from
- what was changed, and why

That makes it possible to audit the changes and to pull in upstream fixes later.

### Winch (`crates/cyallo-winch`)

Taken from Wasmtime `v52.0.0` (`78604e5c0d89`), `winch/codegen`, with its license. The commit `build(winch): import winch-codegen ..` is the unmodified copy.

**Every change to an upstream file is in [`upstream.diff`](../crates/cyallo-winch/upstream.diff).** Regenerate it in each commit that touches one, with `<import>` that commit:

```bash
git -C crates/cyallo-winch diff <import> --relative --output=upstream.diff -- . ':(exclude)upstream.diff' ':(exclude)src/translate' ':(exclude)tests'
```

Files we add are not upstream changes, so they are left out of it: `src/translate/` and `tests/`.

What changed, and why:

- **The Wasm front end is gone**, since we translate Cyallo bytecode instead: `visitor.rs`, the operator loop and visitor adapter in `codegen/mod.rs`, and `TargetIsa::compile_function`, with the imports only they used.
- **Moved, not removed:** `visit_drop` (into `codegen/mod.rs`) and the `WasmValType` to `OperandSize` conversion (into `masm.rs`) lived in `visitor.rs`, and kept code uses them.
- **The manifest** names its dependency versions itself, without Wasmtime's workspace lints, and builds both back ends by default, so one check covers both. That also turns on upstream's `allow(dead_code)` in `lib.rs`, which covers the code that lost its caller.
- **The translator** in `src/translate/` reads our bytecode and drives the macro assembler and register allocator. For it, `lib.rs` declares the module, the manifest gains its dependencies, and each back end gains `translation_host`, which builds what `compile_function` used to.
- **Clippy is off for the crate**, whose upstream code is written to Wasmtime's lints; `src/translate/` and our tests turn it back on.
