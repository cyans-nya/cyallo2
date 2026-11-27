//! Each SIMD helper against a plain scalar reference.

use crate::common::buffer;
use cyallo_lexer::simd::{
    IdentRun, find_block_delimiter, find_line_end, find_string_special, ident_run, is_ident_byte,
    is_whitespace, skip_whitespace,
};
use proptest::collection::vec;
use proptest::prelude::{ProptestConfig, Strategy, any, proptest};
use proptest::sample::{Index, select};

/// Input lengths around the vector width.
const LENGTHS: [usize; 12] = [0, 1, 2, 3, 15, 16, 17, 31, 32, 33, 47, 48];

/// Generated inputs per helper.
const PROPERTY_CASES: u32 = 20_000;

/// Generated inputs per helper when every start offset is checked.
const RUN_PROPERTY_CASES: u32 = 2_000;

/// Most runs in one generated input, and the longest run.
const MAX_RUNS: usize = 5;
const MAX_RUN_LEN: usize = 39;

/// Longest random input.
const MAX_RANDOM_LEN: usize = 100;

/// Bytes that matter to at least one helper.
const ALPHABET: &[u8] = b" \t\n\r\"\\*/aZ_9\xC3\xA9-";

fn ref_whitespace(b: &[u8], from: usize) -> usize {
    (from..b.len())
        .find(|&i| !is_whitespace(b[i]))
        .unwrap_or(b.len())
}

fn ref_ident(b: &[u8], from: usize) -> IdentRun {
    let end = (from..b.len())
        .find(|&i| !is_ident_byte(b[i]))
        .unwrap_or(b.len());
    let non_ascii = b[from.min(end)..end].iter().any(|&x| x >= 0x80);
    IdentRun { end, non_ascii }
}

fn ref_line_end(b: &[u8], from: usize) -> usize {
    (from..b.len()).find(|&i| b[i] == b'\n').unwrap_or(b.len())
}

fn ref_block(b: &[u8], from: usize, nested: bool) -> usize {
    let pair_at = |i: usize| -> bool {
        let pair = (b[i], b.get(i + 1).copied());
        pair == (b'*', Some(b'/')) || (nested && pair == (b'/', Some(b'*')))
    };
    (from..b.len()).find(|&i| pair_at(i)).unwrap_or(b.len())
}

fn ref_string(b: &[u8], from: usize, escapes: bool, line_break: bool) -> usize {
    (from..b.len())
        .find(|&i| {
            b[i] == b'"'
                || (escapes && b[i] == b'\\')
                || (line_break && matches!(b[i], b'\n' | b'\r'))
        })
        .unwrap_or(b.len())
}

/// Runs every helper on `bytes` from `from` and compares with the reference.
fn check_all(bytes: &[u8], from: usize) {
    let src = buffer(bytes);
    let ctx = format!("bytes={bytes:?} from={from}");
    assert_eq!(
        skip_whitespace(&src, from),
        ref_whitespace(bytes, from),
        "ws {ctx}"
    );
    assert_eq!(ident_run(&src, from), ref_ident(bytes, from), "ident {ctx}");
    assert_eq!(
        find_line_end(&src, from),
        ref_line_end(bytes, from),
        "line {ctx}"
    );
    assert_eq!(
        find_block_delimiter::<true>(&src, from),
        ref_block(bytes, from, true),
        "block nested {ctx}"
    );
    assert_eq!(
        find_block_delimiter::<false>(&src, from),
        ref_block(bytes, from, false),
        "block flat {ctx}"
    );
    assert_eq!(
        find_string_special::<true, true>(&src, from),
        ref_string(bytes, from, true, true),
        "string tt {ctx}"
    );
    assert_eq!(
        find_string_special::<true, false>(&src, from),
        ref_string(bytes, from, true, false),
        "string tf {ctx}"
    );
    assert_eq!(
        find_string_special::<false, true>(&src, from),
        ref_string(bytes, from, false, true),
        "string ft {ctx}"
    );
    assert_eq!(
        find_string_special::<false, false>(&src, from),
        ref_string(bytes, from, false, false),
        "string ff {ctx}"
    );
}

/// Checks `bytes` from every start offset.
fn check_all_starts(bytes: &[u8]) {
    for from in 0..=bytes.len() {
        check_all(bytes, from);
    }
}

/// Puts `target` at every position of a filler run of each length.
fn check_target_everywhere(filler: u8, target: &[u8]) {
    for &len in &LENGTHS {
        for at in 0..len {
            let mut bytes = vec![filler; len];
            for (k, &t) in target.iter().enumerate() {
                if at + k < len {
                    bytes[at + k] = t;
                }
            }
            check_all_starts(&bytes);
        }
    }
}

#[test]
fn empty_input() {
    check_all_starts(b"");
}

#[test]
fn whitespace_run_ends_at_every_position() {
    check_target_everywhere(b' ', b"x");
    check_target_everywhere(b'\n', b"\t\r");
}

#[test]
fn ident_run_ends_at_every_position() {
    check_target_everywhere(b'a', b" ");
    check_target_everywhere(b'_', b"-");
    check_target_everywhere(b'z', b"\xC3\xA9");
    check_target_everywhere(b'0', b"@");
}

#[test]
fn line_end_at_every_position() {
    check_target_everywhere(b'a', b"\n");
}

#[test]
fn block_delimiters_at_every_position_including_straddling() {
    check_target_everywhere(b'a', b"*/");
    check_target_everywhere(b'a', b"/*");
    check_target_everywhere(b'a', b"*");
    check_target_everywhere(b'*', b"/");
    check_target_everywhere(b'/', b"*");
}

#[test]
fn star_slash_straddles_each_chunk_boundary() {
    // `*` is the last lane of a chunk and `/` the first lane of the next.
    for boundary in [16_usize, 32] {
        let mut bytes = vec![b'a'; boundary + 16];
        bytes[boundary - 1] = b'*';
        bytes[boundary] = b'/';
        let src = buffer(&bytes);
        assert_eq!(find_block_delimiter::<true>(&src, 0), boundary - 1);
        assert_eq!(find_block_delimiter::<false>(&src, 0), boundary - 1);
        check_all_starts(&bytes);
    }
}

#[test]
fn star_at_the_very_end_is_not_a_pair() {
    // The padding after the end is zero, so a lone `*` never matches.
    for len in [1_usize, 15, 16, 17] {
        let mut bytes = vec![b'a'; len];
        bytes[len - 1] = b'*';
        let src = buffer(&bytes);
        assert_eq!(find_block_delimiter::<true>(&src, 0), len);
    }
}

#[test]
fn string_special_at_every_position() {
    for &special in b"\"\\\n\r" {
        check_target_everywhere(b'a', &[special]);
    }
}

#[test]
fn runs_ending_exactly_at_the_real_end() {
    for len in LENGTHS {
        check_all_starts(&vec![b' '; len]);
        check_all_starts(&vec![b'a'; len]);
        check_all_starts(&vec![b'\xC3'; len]);
    }
}

/// Runs of one byte each: long stretches of one class, so the loops cross
/// several chunks.
fn runs() -> impl Strategy<Value = Vec<u8>> {
    vec((select(ALPHABET.to_vec()), 0..=MAX_RUN_LEN), 0..=MAX_RUNS).prop_map(|runs| {
        runs.into_iter()
            .flat_map(|(byte, len)| std::iter::repeat_n(byte, len))
            .collect()
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(PROPERTY_CASES))]

    /// Every helper agrees with its scalar reference on random bytes, from a
    /// random start offset.
    #[test]
    fn random_differential(
        bytes in vec(select(ALPHABET.to_vec()), 0..=MAX_RANDOM_LEN),
        from in any::<Index>(),
    ) {
        check_all(&bytes, from.index(bytes.len() + 1));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(RUN_PROPERTY_CASES))]

    /// The same on long runs, from every start offset.
    #[test]
    fn random_differential_mostly_runs(bytes in runs()) {
        check_all_starts(&bytes);
    }
}
