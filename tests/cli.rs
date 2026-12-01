//! The `cyallo` binary, run as a program.

use std::io::Write;
use std::process::{Command, Output, Stdio};

/// Directory of the fixture files.
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

/// Starts every colored span.
const ESCAPE: &str = "\x1b[";

fn pretty(file: &str, color: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cyallo"))
        .args(["pretty", "--color", color, &format!("{FIXTURES}/{file}")])
        .output()
        .expect("the cyallo binary runs")
}

#[test]
fn a_clean_file_is_printed_unchanged_without_color() {
    let output = pretty("sample.ya", "never");
    let source = std::fs::read(format!("{FIXTURES}/sample.ya")).expect("fixture exists");
    assert!(output.status.success());
    assert_eq!(output.stdout, source);
    assert!(output.stderr.is_empty());
}

#[test]
fn colors_are_added_on_request() {
    let output = pretty("sample.ya", "always");
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains(ESCAPE));
}

#[test]
fn problems_are_listed_with_their_position_and_the_status_is_one() {
    let output = pretty("broken.yas", "never");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr.contains("broken.yas:1:14"), "{stderr}");
    assert!(stderr.contains("broken.yas:2:12"), "{stderr}");
    assert!(stderr.contains("broken.yas:2:17"), "{stderr}");
    assert!(stderr.contains("broken.yas:3:9"), "{stderr}");
}

#[test]
fn problems_are_underlined_in_the_text_and_shown_with_their_line() {
    // The source text stays readable and complete on stdout.
    let output = pretty("broken.yas", "always");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("\x1b[4"), "{stdout}");

    // Stderr shows each problem with its line and a caret under it.
    let output = pretty("broken.yas", "never");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("1 │ let s = \"bad \\q escape\";"),
        "{stderr}"
    );
    assert!(stderr.contains('─'), "{stderr}");
}

#[test]
fn a_missing_file_is_an_error_with_status_two() {
    let output = pretty("no_such_file.ya", "never");
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot read"));
}

fn check(path: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cyallo"))
        .args(["check", "--color", "never", &format!("{FIXTURES}/{path}")])
        .output()
        .expect("the cyallo binary runs")
}

#[test]
fn check_exits_with_zero_or_one_for_what_it_finds() {
    assert_eq!(check("clean.ya").status.code(), Some(0));
    assert_eq!(check("broken.yas").status.code(), Some(1));
}

#[test]
fn an_entry_file_check_cannot_read_is_an_error_with_status_two() {
    // Nothing there, and a folder: the path exists, but is no file.
    for path in ["no_such_file.ya", ""] {
        let output = check(path);
        assert_eq!(output.status.code(), Some(2), "{path:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("cannot read"));
        assert!(output.stdout.is_empty(), "{path:?}");
    }
}

/// One LSP message with its header.
fn framed(body: &str) -> String {
    format!("Content-Length: {}\r\n\r\n{body}", body.len())
}

#[test]
fn lsp_answers_the_handshake_and_exits_cleanly_after_exit() {
    let mut server = Command::new(env!("CARGO_BIN_EXE_cyallo"))
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the cyallo binary runs");
    // Stdin stays open until the server has exited: the server must stop on
    // `exit`, not on end of input.
    let mut stdin = server.stdin.take().expect("stdin is piped");
    for body in [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#,
        r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"shutdown","params":null}"#,
        r#"{"jsonrpc":"2.0","method":"exit","params":null}"#,
    ] {
        stdin
            .write_all(framed(body).as_bytes())
            .expect("the server reads");
    }
    let output = server.wait_with_output().expect("the server exits");
    drop(stdin);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("semanticTokensProvider"));
}
