# Code quality enforcements / practices

These rules apply to everyone who writes code for Cyallo, human or AI. For project-specific rules, see the [Design note](./design_note.md).

Rules marked **(GPT)** apply only to GPT models.

## General

- **No magic numbers.** Use a helper function or a named `const`. Don't leave a number in the code without explanation.
  Comments are not discouraged, but prefer code that speaks for itself (names, types, helper functions) over a long explanatory comment.
- **No error strings.** Errors are typed values, not text. See the [Rust section](#rust) for how.
- **Tests for removed features.** When you remove something and feel like adding a test that proves it is gone (that it is rejected, or no longer listed), first ask whether that test is really needed. Usually it is not: it keeps the removed feature alive in the codebase while protecting against little.
- **Design docs may include examples.** Short code snippets with some explanation help the reader understand a design.
- **Always tell the user when you have to implement a bad workaround.** Say what it works around and what the proper fix would be.
- **Apply modern practices.** We are implementing a modern language. Do not bring in disastrous C-like behaviour, for example:
  - macros based on text replacement (C macros)
  - modules that work like `#include`
  - toxic implicit type conversions
- **No on-demand allocation, and general outputs.** Allocate only for results that must outlive the call, or once per file or run, and reuse buffers otherwise. A function that produces items hands them to whatever its caller chooses, not to one fixed container type. See [Allocation and generic outputs](#allocation-and-generic-outputs) for how, in Rust.
- **Unhandled is never success.** Code that meets a case it doesn't handle must not skip it, accept it, or put a default or "unknown" value in its place.
  - **A user's program can reach it:** report a typed "not supported yet" error at the source span, as lowering does with `Unlowered`. A panic here would crash the compiler on valid input.
  - **Only the compiler's own unfinished paths can reach it:** `todo!()` or `unimplemented!()`. Where an invariant rules it out, `unreachable!()` with a message saying which one.
  - **"Unknown" and "error" values** only spread from a problem already reported. Never make one to get past a missing case.
  - **Match our own enums exhaustively.** No `_ =>` arm that answers for variants nobody considered.
  - **A conservative answer** ("may be") is allowed where it can only make the compiler reject more: rejecting safe code is better than accepting unsafe code. The rejection is reported, never silent, and a comment says why that direction is safe.
- **(GPT)** Before you start, have a subagent independently review your design choices, implementation plan, and methodology.

## Rust

- **Pass `cargo check` and `cargo clippy` with no warnings.** Fix the code. Don't work around style warnings, for example by silencing them with `#[allow(...)]`.
- **No error strings.** Use a Rust enum that implements `Display` / `Debug` to say what went wrong, rather than a `String`.
  - Derive errors with [`thiserror`](https://docs.rs/thiserror): don't write `Display`, `Error` or a plain wrapping `From` by hand. Put each message on its variant. Where one depends on a field's value, have a helper return `impl Display` (`std::fmt::from_fn`), which allocates nothing.
  - The `Err` variant may carry related context.
  - If that context is large compared to the `Ok` value and the error is rare, `Box` it so the happy path stays small. (Clippy's `result_large_err` lint flags `Err` types over 128 bytes.)

  ```rust
  #[derive(Debug, thiserror::Error)]
  pub enum LexError {
      #[error("unterminated string literal")]
      UnterminatedString { start: Span },
      #[error("invalid escape `\\{found}`")]
      InvalidEscape { at: Span, found: char },
  }
  ```

- **Split independent parts into their own files or crates.** This speeds up compilation, reduces complexity, and keeps the project modular. As a rule of thumb, split a file once it grows past about 1000 lines.

### Allocation and generic outputs

- **Don't allocate on demand.** An allocation inside a loop, or in a function called once per token, node or name, is a bug in this project, even when it is small. Allocate where a result must outlive the call (an arena, the final output), or once per file, run or session, and reuse it.
- **Take outputs as `&mut impl Extend<T>`, never `&mut Vec<T>`.** `Extend` is the standard library's general "something items can be added to". A caller can pass a `Vec`, a reused buffer, a set, or an adapter that counts items, keeps only the first, or forwards each one as it comes (to print a diagnostic at once, say). Push one item with `out.extend([item])`: the one-element array is on the stack, so it costs nothing.

  ```rust
  // Not: fn report_escape(.., out: &mut Vec<LexError>)
  fn report_escape(at: usize, len: usize, problem: Option<EscapeProblem>, out: &mut impl Extend<LexError>) {
      if let Some(problem) = problem {
          out.extend([LexError::BadEscape { span: Span::new(at, at + len), problem }]);
      }
  }
  ```

  Return `impl Iterator<Item = T>` instead when the caller only walks the results once: nothing is stored.

  A sink can do more than collect. `cyallo-air`'s `sink::Map` turns each item before handing it on, so calls found in a type go straight into a work list of `(call, file, span)`. A sink that keeps only a fact replaces a throwaway list: `NamesNothing` in `resolve.rs` records whether any error said "unresolved", where a `Vec` of errors used to be built and dropped for every `impl` block. A producer that may give up halfway must check before it pushes, since a sink can't take items back.
- **Pool what a pass needs per item.** State that a checker or walker builds for every body is borrowed from its owner and given back cleared, as the type checker's `Buffers` are: taken in `Checker::new`, returned in `Drop`.
- **Don't copy to get around the borrow checker.** `.to_vec()`, `.clone()` or `collect()` just to iterate while `self` is borrowed mutably allocates for nothing. Copy the shared reference instead: in a walker holding `hir: &'a Hir`, `let hir = self.hir; for &e in hir.list(list) { self.expr(e) }` borrows the arena for `'a`, not through `self`.
- **Build arena lists on one scratch stack.** A builder that collects a list before moving it into an arena pool keeps one `scratch: Vec<T>` for the whole file. It notes `let top = scratch.len()`, pushes the items (nested lists push and pop above it), then moves `scratch.drain(top..)` into the pool. This is Zig's `AstGen` scratch buffer, and it replaces a new `Vec` per list.
- **Reuse buffers.** A temporary that a struct needs again and again is a field: `clear()` it and refill it, which keeps its capacity. Size a buffer with `with_capacity` when the size is known.
- **No owned strings on hot paths.** Pass `&str`, `Arc<str>` or a `Symbol`, and format into a `fmt::Write` or `io::Write` at the edge. `format!` and `to_string()` belong in error messages, output and tests.
- **Where allocating is fine:** the final results (arenas, the report, the tree), once per file or run, cold paths (error messages, the CLI's output), and tests. Anywhere else, say why in a comment.

## Proposed additions

*Not accepted yet.* Suggestions written while refining this file. Keep, edit, or delete each one.

- **Magic numbers: obvious literals.** Allow `0` and `1` where they are identity values or simple offsets (`len - 1`, `i + 1`). Without this, the rule invites names like `const ONE: usize = 1`.
- **`unsafe` needs a `// SAFETY:` comment** saying why the invariants hold. JIT code will need `unsafe`, and this is the part an audit reads most closely. Clippy's `undocumented_unsafe_blocks` lint can enforce it.
- **Where `color_eyre` is allowed.** Library crates return typed error enums. `color_eyre::Report` is used only in the binary (`main` and the CLI layer), to display those errors. This keeps "no error strings" and the [Ingredients](./ingredients.md) choice consistent.
- **Enforce rules with tools, not memory.** Put lint levels in `Cargo.toml` under `[lints]` (for example `clippy::undocumented_unsafe_blocks = "deny"`), so a rule is checked by every build instead of relying on review.
- **Reviewable increments.** Each change should be small enough for you to review fully in one sitting, which is the point of building Cyallo block by block.
