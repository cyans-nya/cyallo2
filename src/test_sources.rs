//! Generated source text for the tests of the binary.

use proptest::collection::vec;
use proptest::prelude::{Strategy, any, prop_oneof};
use proptest::sample::select;

/// Longest generated source, in bytes.
const MAX_LEN: usize = 120;

/// Sources that once mattered, or are typical: broken literals, non-ASCII
/// text, bad bytes, line breaks of each kind.
const KNOWN: [&[u8]; 12] = [
    b"",
    b"fn a() {}",
    b"let s = \"open",
    b"/* c */ 1e 0X1 'a",
    b"a \xFF b \xC3",
    b"let s = \"bad \\q\"; 0b12 + 1abc",
    "fn f() {\n    let c = \"\u{e9}\\q\";\n}\n".as_bytes(),
    b"/* a\nb */ 1abc\r\nnext\r\n",
    // Found by the generated tests: a lone carriage return, a span that ends
    // at a line break, non-ASCII text next to bad bytes, a source that is only
    // a carriage return and a quote.
    b"/*\r",
    b"'\\\n\\",
    b"A\xC3\x80\0\0",
    b"\r\"",
];

/// Bytes that start or end things in the lexer, and a two-byte character.
const TRICKY: &[u8] = b" \n\r\"'\\/*#rb_a0-.{}\xC3\xA9";

/// The escape byte, which starts the terminal escapes that the tests look for.
const ESC: u8 = 0x1b;

/// Any source: a known one, any bytes, or bytes that often almost form
/// literals and comments. A source's own escape byte would look like one of
/// the escapes added to the output, so sources have none.
pub fn sources() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        select(KNOWN.to_vec()).prop_map(<[u8]>::to_vec),
        vec(any::<u8>(), 0..=MAX_LEN),
        vec(select(TRICKY.to_vec()), 0..=MAX_LEN),
    ]
    .prop_map(|source| source.into_iter().filter(|&byte| byte != ESC).collect())
}
