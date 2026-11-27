# Lexer reference: pierre highlights

Research notes for Cyallo's lexer (see [Lex and tokenize](./design_note.md#lex-and-tokenize) in the design note). Gathered November 2026.

**Source:** [`pierrecomputer/pierre`](https://github.com/pierrecomputer/pierre/tree/60400a19033134deb3db2d600835ce6cd49b80b6/packages/highlights), at commit `60400a19`. The files read were:

- `packages/highlights/`: `ARCHITECTURE.md`, `README.md`, `benchmark/README.md`, `src/lexer.wat`, `src/langs/rust.wat`
- `packages/wat-tools/wat/`: `scan.wat`, `common.wat`

The build scripts that generate the keyword tables weren't read, so the keyword hash below is described from the code that uses it.

## What it is

`@pierre/highlights` is a syntax highlighter for about 190 languages, written in **WebAssembly Text** (WAT), with a TypeScript host. Each language in `src/langs/` is a hand-written scanning loop: no regexes, no grammar tables, no generated state machine. The shared scanning helpers live in a sibling package, `packages/wat-tools/wat/`. It targets Wasm SIMD128, so its vectors are 16 bytes, and it has no scalar fallback.

Its benchmark file (dated 2026-11-13, Apple M4 Pro) reports TypeScript tokenizing at about 245 MiB/s, including conversion to JavaScript token objects, and HTML output at 285–1025 MiB/s depending on the language. It has no measurement of SIMD against scalar code, so it doesn't show how much of that comes from SIMD itself.

## Techniques worth taking

### 1. "Find the next interesting byte"

Most of the speed-up comes from one pattern, used for line ends, string bodies, comment ends, whitespace runs and identifier runs:

1. load 16 bytes,
2. compare them against each byte of interest,
3. OR the comparisons together,
4. turn the result into a bitmask,
5. if it's non-zero, the first hit is at `trailing_zeros(mask)`; otherwise advance 16 bytes.

In Rust nightly `std::simd`, finding the end of a string body (a quote, a backslash or a newline, all in one pass) looks like this. This is illustrative, and the nightly API may change:

```rust
#![feature(portable_simd)]
use std::simd::{cmp::SimdPartialEq, u8x16};

const LANES: usize = 16;

/// Index of the first `"`, `\` or `\n` at or after `i`, or `end` if there is none.
/// `src` must have at least `LANES` bytes of padding after `end`.
fn find_string_special(src: &[u8], mut i: usize, end: usize) -> usize {
    while i < end {
        let w = u8x16::from_slice(&src[i..i + LANES]);
        let hits = w.simd_eq(u8x16::splat(b'"'))
            | w.simd_eq(u8x16::splat(b'\\'))
            | w.simd_eq(u8x16::splat(b'\n'));
        let mask = hits.to_bitmask();
        if mask != 0 {
            return (i + mask.trailing_zeros() as usize).min(end);
        }
        i += LANES;
    }
    end
}
```

### 2. Two-byte terminators

To find `*/`, compare `*` against the vector at `i` and `/` against a second, unaligned load at `i + 1`, then AND the two masks. A pair that straddles a 16-byte boundary is still found. A vector with no `*` at all is skipped with a single "any lane true" test. Nested comments use the same trick for the opening and closing pairs.

### 3. A scalar path before the SIMD path

Between tokens, whitespace is usually zero or one byte. pierre's whitespace skipper handles that case without SIMD, and only sets up vectors for runs of two or more bytes. That avoids the cost of the vector setup for the common case. Worth copying, and worth benchmarking.

### 4. Non-ASCII bytes inside identifiers

The identifier-run scanner ORs the raw input vector into the mask. A byte with its high bit set (any byte of a non-ASCII UTF-8 character) then counts as an identifier byte with no extra comparison. As a result, a token boundary never falls inside a UTF-8 character.

This makes *every* non-ASCII character an identifier character. That is fine for a highlighter, but a compiler has to decide (see [Open points](#open-points-for-cyallo)).

### 5. Branch-free loops

Where a helper can be told to ignore a class of byte (for example, "no escapes in this kind of string"), pierre compares against a byte it already looks for, rather than adding a branch inside the loop. In Rust, a const generic parameter on the helper does the same more plainly.

### 6. Always make progress

Every lexer must advance on every iteration, even on malformed input, and must stop an unfinished construct (a string, a comment) at the end of the input. The output then always covers every byte, and nothing can loop forever or read past the end. Cyallo's lexer needs the same rule. Unlike a highlighter, it also needs **error tokens with spans**: unterminated string, unterminated comment, invalid byte, bad escape. pierre has none.

### 7. Keyword lookup by perfect hash

pierre hashes only the first two bytes, the last byte and the length. It looks the hash up in a displacement table (a hash-and-displace scheme built at build time), and confirms the candidate with one 16-byte comparison against a packed pool of keywords. The result maps straight to a token kind.

Because it hashes so few bytes, words can collide. In Rust's table, `while` and `where` have the same first two bytes, last byte and length, so `where` is left out of the table and matched by hand. Any scheme keyed on a few bytes needs a build-time check that the keyword set has no collisions.

### 8. Token records: end and kind only

pierre's lexer emits 6-byte records of `(end: u32, kind: u16)`. Each token starts where the previous one ended, so the start isn't stored, and whitespace is folded into the previous record. That is leaner than storing kind, start and length.

## Techniques that don't carry over

- **Reading past the end of the input.** In Wasm, reading past the input is harmless: it lands in reserved slack in linear memory, and the helpers discard matches past the end. **In Rust, reading past the end of a slice is undefined behaviour.** The Cyallo lexer must copy each file into a buffer with at least one vector width of zero padding after the end, or finish each scan with a scalar loop. This is the most important difference.
- **Fixed 16-byte vectors.** `std::simd` can use 32 or 64 bytes (AVX2, AVX-512) where available, and 16 on NEON. That raises a choice pierre doesn't face: compile for a baseline CPU, set `target-cpu`, or detect CPU features at runtime.
- **A table lookup made dispatch slower.** pierre measured a 256-entry byte table in the main dispatch as up to 20% slower than a chain of compares, *in JavaScriptCore*. That result belongs to one Wasm engine. In native code, a 256-byte class table usually stays in L1 cache and works well, and a Rust `match` on the byte compiles to a jump table. Benchmark both rather than copying the rule.
- **Streaming and live editing.** pierre can resume lexing mid-string and re-lex only the lines an edit touched, keeping lexer state per line. Cyallo lexes whole files in parallel and doesn't need this. The useful lesson is to keep lexer state small and explicit, in case a language server ever needs incremental lexing.
- **Wasm-specific tricks**: padding the module with empty functions to raise the engine's inlining budget, ordering imports to fix memory addresses, and copying functions so that the optimizer inlines them.
- **What it doesn't cover**: interning, parallel lexing, UTF-8 validation, and classifying 16 or 32 bytes at once with a shuffle-based lookup. simdjson's techniques are the reference for those.

## Open points for Cyallo

Decided (see [Lex and tokenize](./design_note.md#lex-and-tokenize)):

- **Identifier characters:** Unicode XID. pierre's high-bit trick is used as the fast scan, and runs containing non-ASCII bytes are checked on a slow path.
- **Keywords:** through the interner, seeded with the keywords at fixed symbol numbers.
- **Token layout:** a `u8` kind plus a `u32` start offset.
- **Vector width:** 16 lanes everywhere to start with. Wider vectors can come later, after a benchmark.
- **Input padding:** every source buffer has at least one vector width (16 bytes) of zero bytes after its end, so scanners can load whole vectors at any offset up to the real end. The loads stay bounds-checked: the check never fires, and removing it measured 1–4% (see the design note).
