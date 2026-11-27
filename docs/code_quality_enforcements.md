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
- **(GPT)** Before you start, have a subagent independently review your design choices, implementation plan, and methodology.

## Rust

- **Pass `cargo check` and `cargo clippy` with no warnings.** Fix the code. Don't work around style warnings, for example by silencing them with `#[allow(...)]`.
- **No error strings.** Use a Rust enum that implements `Display` / `Debug` to say what went wrong, rather than a `String`.
  - The `Err` variant may carry related context.
  - If that context is large compared to the `Ok` value and the error is rare, `Box` it so the happy path stays small. (Clippy's `result_large_err` lint flags `Err` types over 128 bytes.)

  ```rust
  #[derive(Debug)]
  pub enum LexError {
      UnterminatedString { start: Span },
      InvalidEscape { at: Span, found: char },
  }

  impl fmt::Display for LexError {
      fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
          match self {
              Self::UnterminatedString { .. } => f.write_str("unterminated string literal"),
              Self::InvalidEscape { found, .. } => write!(f, "invalid escape `\\{found}`"),
          }
      }
  }
  ```

- **Split independent parts into their own files or crates.** This speeds up compilation, reduces complexity, and keeps the project modular. As a rule of thumb, split a file once it grows past about 1000 lines.

## Proposed additions

*Not accepted yet.* Suggestions written while refining this file. Keep, edit, or delete each one.

- **Magic numbers: obvious literals.** Allow `0` and `1` where they are identity values or simple offsets (`len - 1`, `i + 1`). Without this, the rule invites names like `const ONE: usize = 1`.
- **`unsafe` needs a `// SAFETY:` comment** saying why the invariants hold. JIT code will need `unsafe`, and this is the part an audit reads most closely. Clippy's `undocumented_unsafe_blocks` lint can enforce it.
- **Where `color_eyre` is allowed.** Library crates return typed error enums. `color_eyre::Report` is used only in the binary (`main` and the CLI layer), to display those errors. This keeps "no error strings" and the [Ingredients](./ingredients.md) choice consistent.
- **Enforce rules with tools, not memory.** Put lint levels in `Cargo.toml` under `[lints]` (for example `clippy::undocumented_unsafe_blocks = "deny"`), so a rule is checked by every build instead of relying on review.
- **Reviewable increments.** Each change should be small enough for you to review fully in one sitting, which is the point of building Cyallo block by block.
