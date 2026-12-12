//! The server, driven over an in-memory connection.

use std::thread;
use std::time::Duration;

use cyallo_lsp::{Options, ServerError, run};
use lsp_server::{Connection, Message, Notification, Request, RequestId, Response};
use serde_json::{Value, json};

/// How long to wait for the server before a test fails.
const TIMEOUT: Duration = Duration::from_secs(10);

/// JSON-RPC error code for a method the server does not have.
const METHOD_NOT_FOUND: i32 = -32601;

const URI: &str = "file:///a.ya";

/// The client side of the connection.
struct Client {
    connection: Connection,
    next_id: i32,
}

impl Client {
    fn request(&mut self, method: &str, params: Value) -> Response {
        self.next_id += 1;
        let id = RequestId::from(self.next_id);
        self.send(Message::Request(Request::new(
            id.clone(),
            method.to_owned(),
            params,
        )));
        loop {
            match self
                .connection
                .receiver
                .recv_timeout(TIMEOUT)
                .expect("the server answers")
            {
                Message::Response(response) if response.id == id => return response,
                _ => {}
            }
        }
    }

    fn notify(&self, method: &str, params: Value) {
        self.send(Message::Notification(Notification::new(
            method.to_owned(),
            params,
        )));
    }

    fn send(&self, message: Message) {
        self.connection
            .sender
            .send(message)
            .expect("the server is listening");
    }

    /// The `data` array of the semantic tokens of the open document.
    fn tokens(&mut self, uri: &str) -> Vec<u32> {
        let response = self.request(
            "textDocument/semanticTokens/full",
            json!({ "textDocument": { "uri": uri } }),
        );
        let result = response
            .response_result
            .expect("tokens are answered with a result");
        serde_json::from_value(result["data"].clone()).expect("data is a list of numbers")
    }

    /// Waits for the next diagnostics the server publishes for `uri`, and
    /// returns each one's message and range as `line:col-line:col`.
    fn diagnostics(&self, uri: &str) -> Vec<String> {
        loop {
            match self
                .connection
                .receiver
                .recv_timeout(TIMEOUT)
                .expect("the server publishes diagnostics")
            {
                Message::Notification(n)
                    if n.method == "textDocument/publishDiagnostics" && n.params["uri"] == uri =>
                {
                    return n.params["diagnostics"]
                        .as_array()
                        .expect("a list")
                        .iter()
                        .map(|d| {
                            let r = &d["range"];
                            // Severity 2 is a warning; errors show no prefix.
                            let warning = if d["severity"] == 2 { "warning " } else { "" };
                            format!(
                                "{}:{}-{}:{} {warning}{}",
                                r["start"]["line"],
                                r["start"]["character"],
                                r["end"]["line"],
                                r["end"]["character"],
                                d["message"].as_str().unwrap_or_default()
                            )
                        })
                        .collect();
                }
                _ => {}
            }
        }
    }

    /// The result of a position request at `line`, `character` in `uri`.
    fn at(&mut self, method: &str, uri: &str, line: u32, character: u32) -> Value {
        self.request(
            method,
            json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } }),
        )
        .response_result
        .expect("a result")
    }

    fn open(&self, text: &str) {
        self.notify(
            "textDocument/didOpen",
            json!({ "textDocument": { "uri": URI, "languageId": "cyallo", "version": 1, "text": text } }),
        );
    }
}

/// Starts a server and finishes the start-up handshake.
fn started() -> (Client, thread::JoinHandle<Result<(), ServerError>>, Value) {
    let (server_side, client_side) = Connection::memory();
    let handle = thread::spawn(move || run(&server_side, Options::default()));
    let mut client = Client {
        connection: client_side,
        next_id: 0,
    };
    let response = client.request(
        "initialize",
        json!({ "processId": null, "rootUri": null, "capabilities": {} }),
    );
    let capabilities =
        response.response_result.expect("initialize succeeds")["capabilities"].clone();
    client.notify("initialized", json!({}));
    (client, handle, capabilities)
}

/// Shuts the server down the way a client does, and returns its result.
fn finished(mut client: Client, handle: thread::JoinHandle<Result<(), ServerError>>) {
    client.request("shutdown", Value::Null);
    client.notify("exit", Value::Null);
    handle
        .join()
        .expect("the server thread ends")
        .expect("the server ends cleanly");
}

#[test]
fn the_legend_lists_every_token_type() {
    let (client, handle, capabilities) = started();
    let legend = &capabilities["semanticTokensProvider"]["legend"]["tokenTypes"];
    assert_eq!(
        legend,
        &json!([
            "keyword",
            "comment",
            "string",
            "number",
            "lifetime",
            "operator",
            "punctuation",
            "error"
        ])
    );
    assert_eq!(capabilities["semanticTokensProvider"]["full"], json!(true));
    assert_eq!(capabilities["textDocumentSync"], json!(1));
    finished(client, handle);
}

#[test]
fn an_open_document_gets_tokens_and_changes_replace_them() {
    let (mut client, handle, _) = started();
    client.open("fn a");
    assert_eq!(client.tokens(URI), [0, 0, 2, 0, 0]);

    client.notify(
        "textDocument/didChange",
        json!({ "textDocument": { "uri": URI, "version": 2 }, "contentChanges": [{ "text": "let x" }] }),
    );
    assert_eq!(client.tokens(URI), [0, 0, 3, 0, 0]);

    client.notify(
        "textDocument/didClose",
        json!({ "textDocument": { "uri": URI } }),
    );
    assert_eq!(client.tokens(URI), Vec::<u32>::new());
    finished(client, handle);
}

#[test]
fn an_unknown_document_has_no_tokens() {
    let (mut client, handle, _) = started();
    assert_eq!(client.tokens("file:///other.ya"), Vec::<u32>::new());
    finished(client, handle);
}

#[test]
fn an_unsupported_request_is_declined_and_the_server_goes_on() {
    let (mut client, handle, _) = started();
    let response = client.request("textDocument/formatting", json!({}));
    assert_eq!(
        response
            .response_result
            .expect_err("an error response")
            .code,
        METHOD_NOT_FOUND
    );
    client.open("fn");
    assert_eq!(client.tokens(URI), [0, 0, 2, 0, 0]);
    finished(client, handle);
}

/// A document in a directory that doesn't exist, so nothing is read from
/// disk.
const ISOLATED: &str = "file:///nonexistent-cyallo-test/main.ya";

fn open_at(client: &Client, uri: &str, text: &str) {
    client.notify(
        "textDocument/didOpen",
        json!({ "textDocument": { "uri": uri, "languageId": "cyallo", "version": 1, "text": text } }),
    );
}

#[test]
fn problems_from_every_stage_are_published_and_cleared() {
    let (client, handle, capabilities) = started();
    assert_eq!(capabilities["definitionProvider"], json!(true));
    assert_eq!(capabilities["hoverProvider"], json!(true));
    open_at(
        &client,
        ISOLATED,
        "proc main() {\n    let s = \"x\\q\";\n    y + ;\n}\nmod gone;\n",
    );
    assert_eq!(
        client.diagnostics(ISOLATED),
        [
            "1:14-1:16 invalid escape: unknown escape",
            "2:8-2:9 expected an expression, found `;`",
            "4:0-4:9 module file not found: neither `gone.ya` nor `gone/mod.ya` exists",
            "2:4-2:5 cannot find this name",
        ]
    );
    client.notify(
        "textDocument/didChange",
        json!({ "textDocument": { "uri": ISOLATED, "version": 2 }, "contentChanges": [{ "text": "proc main() {}" }] }),
    );
    assert_eq!(client.diagnostics(ISOLATED), Vec::<String>::new());
    client.notify(
        "textDocument/didClose",
        json!({ "textDocument": { "uri": ISOLATED } }),
    );
    assert_eq!(client.diagnostics(ISOLATED), Vec::<String>::new());
    finished(client, handle);
}

#[test]
fn definition_and_hover_follow_name_resolution() {
    let (mut client, handle, _) = started();
    let text =
        "fn twice(x: i32) -> i32 { x + x }\nproc main() {\n    let n = twice(2);\n    n;\n}\n";
    open_at(&client, ISOLATED, text);
    client.diagnostics(ISOLATED);

    // `twice` in the call, on line 2, goes to its name on line 0.
    let location = client.at("textDocument/definition", ISOLATED, 2, 13);
    assert_eq!(location["uri"], ISOLATED);
    assert_eq!(
        location["range"],
        json!({ "start": { "line": 0, "character": 3 }, "end": { "line": 0, "character": 8 } })
    );

    // `n` on line 3 goes to its binding on line 2.
    let location = client.at("textDocument/definition", ISOLATED, 3, 4);
    assert_eq!(
        location["range"]["start"],
        json!({ "line": 2, "character": 8 })
    );

    let hover = client.at("textDocument/hover", ISOLATED, 2, 13);
    assert_eq!(hover["contents"]["value"], "fn twice(i32) -> i32");
    let hover = client.at("textDocument/hover", ISOLATED, 0, 12);
    assert_eq!(hover["contents"]["value"], "built-in type i32");

    // Nothing under the cursor: no result.
    assert_eq!(
        client.at("textDocument/definition", ISOLATED, 1, 0),
        Value::Null
    );
    finished(client, handle);
}

#[test]
fn modules_are_read_from_open_documents_and_definitions_cross_files() {
    let (mut client, handle, _) = started();
    let module = "file:///nonexistent-cyallo-test/util.ya";
    open_at(&client, module, "pub fn helper() {}\n");
    client.diagnostics(module);
    open_at(
        &client,
        ISOLATED,
        "mod util;\nproc main() { util::helper(); }\n",
    );
    assert_eq!(client.diagnostics(ISOLATED), Vec::<String>::new());
    let location = client.at("textDocument/definition", ISOLATED, 1, 22);
    assert_eq!(location["uri"], module);
    assert_eq!(
        location["range"]["start"],
        json!({ "line": 0, "character": 7 })
    );
    finished(client, handle);
}

#[test]
fn warnings_have_warning_severity() {
    let (client, handle, _) = started();
    open_at(
        &client,
        ISOLATED,
        "const Helper = i32;\npub fn f() -> Helper { 1 }\n",
    );
    assert_eq!(
        client.diagnostics(ISOLATED),
        [
            "1:14-1:20 warning this item isn't `pub`, but a `pub` item's interface names it: other components can't name it"
        ]
    );
    finished(client, handle);
}

#[test]
fn a_module_is_checked_within_its_tree() {
    let (mut client, handle, _) = started();
    let manifest = "file:///nonexistent-cyallo-tree/cyallo.toml";
    let entry = "file:///nonexistent-cyallo-tree/main.ya";
    let module = "file:///nonexistent-cyallo-tree/shapes/circle.ya";
    let shapes = "file:///nonexistent-cyallo-tree/shapes/mod.ya";
    // The manifest marks the component's folder (Q31); an open one is read
    // as the editor has it.
    open_at(&client, manifest, "[component]\nname = \"tree\"\n");
    assert_eq!(client.diagnostics(manifest), Vec::<String>::new());
    open_at(
        &client,
        entry,
        "mod shapes;\nconst Unit = f64;\nproc main() { shapes::circle::area(); }\n",
    );
    client.diagnostics(entry);
    open_at(&client, shapes, "pub mod circle;\n");
    client.diagnostics(shapes);
    // `super::super::Unit` only resolves when the module is checked in its tree.
    open_at(&client, module, "fn area() -> super::super::Unit { 1.0 }\n");
    assert_eq!(client.diagnostics(module), Vec::<String>::new());
    let location = client.at("textDocument/definition", module, 0, 27);
    assert_eq!(location["uri"], entry);
    assert_eq!(
        location["range"]["start"],
        json!({ "line": 1, "character": 6 })
    );
    finished(client, handle);
}

#[test]
fn a_fix_is_offered_as_a_quick_fix() {
    let (mut client, handle, capabilities) = started();
    assert_eq!(capabilities["codeActionProvider"], json!(true));
    open_at(&client, ISOLATED, "fn f[I: Iterator(Item = i32)]() {}\n");
    client.diagnostics(ISOLATED);
    let actions = client
        .request(
            "textDocument/codeAction",
            json!({
                "textDocument": { "uri": ISOLATED },
                "range": { "start": { "line": 0, "character": 20 }, "end": { "line": 0, "character": 20 } },
                "context": { "diagnostics": [] },
            }),
        )
        .response_result
        .expect("a result");
    assert_eq!(actions[0]["title"], "Write `[Item = i32]`");
    assert_eq!(actions[0]["kind"], "quickfix");
    let edits = &actions[0]["edit"]["changes"][ISOLATED];
    assert_eq!(
        edits,
        &json!([{
            "range": { "start": { "line": 0, "character": 16 }, "end": { "line": 0, "character": 28 } },
            "newText": "[Item = i32]",
        }])
    );
    finished(client, handle);
}

#[test]
fn a_manifest_that_can_t_be_used_is_reported() {
    let (client, handle, _) = started();
    let manifest = "file:///nonexistent-cyallo-broken/cyallo.toml";
    let entry = "file:///nonexistent-cyallo-broken/main.ya";
    // Not TOML, an unknown key, and an import of a folder with none.
    for text in [
        "[component\n",
        "[component]\nname = \"t\"\nnope = 1\n",
        "[component]\nname = \"t\"\n[import]\nother = { path = \"missing\" }\n",
    ] {
        open_at(&client, manifest, text);
        client.diagnostics(manifest);
        open_at(&client, entry, "proc main() {}\n");
        let found = client.diagnostics(entry);
        assert_eq!(found.len(), 1, "{text}: {found:?}");
        assert!(found[0].contains("cyallo.toml"), "{found:?}");
    }
    finished(client, handle);
}
