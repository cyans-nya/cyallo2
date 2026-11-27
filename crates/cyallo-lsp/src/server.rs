//! The protocol side: start up, keep the open documents, and answer
//! requests for semantic tokens. Everything else is declined.

use std::collections::HashMap;
use std::fmt;
use std::io;

use cyallo_highlight::highlight;
use cyallo_lexer::{Interner, SourceBuffer, lex};
use lsp_server::{
    Connection, ErrorCode, ExtractError, Message, Notification, ProtocolError, Request, Response,
};
use lsp_types::notification::{
    DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument, Notification as _,
};
use lsp_types::request::{Request as _, SemanticTokensFullRequest};
use lsp_types::{
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    InitializeResult, SemanticToken, SemanticTokenType, SemanticTokens, SemanticTokensFullOptions,
    SemanticTokensLegend, SemanticTokensOptions, SemanticTokensParams,
    SemanticTokensServerCapabilities, ServerCapabilities, ServerInfo, TextDocumentSyncCapability,
    TextDocumentSyncKind,
};

use crate::tokens::{self, TokenType};

/// Why the server stopped with an error.
#[derive(Debug)]
pub enum ServerError {
    /// The client broke the protocol, for example during start-up.
    Protocol(ProtocolError),
    /// A message that the server itself builds could not be turned into JSON.
    Json(serde_json::Error),
    /// The client closed the connection while the server still had to answer.
    ClientGone,
    /// Reading or writing the standard streams failed.
    Io(io::Error),
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Protocol(error) => write!(f, "language server protocol error: {error}"),
            Self::Json(error) => write!(f, "cannot encode a message: {error}"),
            Self::ClientGone => f.write_str("the client closed the connection"),
            Self::Io(error) => write!(f, "language server input or output failed: {error}"),
        }
    }
}

impl std::error::Error for ServerError {}

impl From<ProtocolError> for ServerError {
    fn from(error: ProtocolError) -> Self {
        Self::Protocol(error)
    }
}

impl From<serde_json::Error> for ServerError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

impl From<io::Error> for ServerError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Runs the server on standard input and output until the client shuts it
/// down. Nothing else may print to standard output: it carries the protocol.
pub fn run_stdio() -> Result<(), ServerError> {
    let (connection, io_threads) = Connection::stdio();
    run(&connection)?;
    // The writer thread ends when every sender is gone, so the connection
    // must be dropped before joining the threads.
    drop(connection);
    io_threads.join()?;
    Ok(())
}

/// Runs the server on `connection` until the client shuts it down.
pub fn run(connection: &Connection) -> Result<(), ServerError> {
    let (id, _initialize_params) = connection.initialize_start()?;
    let result = InitializeResult {
        capabilities: capabilities(),
        server_info: Some(ServerInfo {
            name: "cyallo".to_owned(),
            version: Some(env!("CARGO_PKG_VERSION").to_owned()),
        }),
    };
    connection.initialize_finish(id, serde_json::to_value(result)?)?;
    main_loop(connection)
}

/// What the server offers: full-text sync and full-file semantic tokens.
fn capabilities() -> ServerCapabilities {
    let legend = SemanticTokensLegend {
        token_types: TokenType::ALL
            .iter()
            .map(|token_type| SemanticTokenType::new(token_type.name()))
            .collect(),
        token_modifiers: Vec::new(),
    };
    ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::FULL)),
        semantic_tokens_provider: Some(SemanticTokensServerCapabilities::SemanticTokensOptions(
            SemanticTokensOptions {
                work_done_progress_options: Default::default(),
                legend,
                range: None,
                full: Some(SemanticTokensFullOptions::Bool(true)),
            },
        )),
        ..ServerCapabilities::default()
    }
}

/// The text of every open document, by URI.
#[derive(Default)]
struct Documents {
    texts: HashMap<String, String>,
}

fn main_loop(connection: &Connection) -> Result<(), ServerError> {
    let mut documents = Documents::default();
    for message in &connection.receiver {
        match message {
            Message::Request(request) => {
                if connection.handle_shutdown(&request)? {
                    return Ok(());
                }
                let response = answer(&documents, request);
                connection
                    .sender
                    .send(Message::Response(response))
                    .map_err(|_| ServerError::ClientGone)?;
            }
            Message::Notification(notification) => update(&mut documents, notification),
            Message::Response(_) => {}
        }
    }
    Ok(())
}

/// The response to one request. A request the server cannot serve gets an
/// error response, and never stops the server.
fn answer(documents: &Documents, request: Request) -> Response {
    let id = request.id.clone();
    if request.method != SemanticTokensFullRequest::METHOD {
        return Response::new_err(
            id,
            ErrorCode::MethodNotFound as i32,
            format!("unsupported request `{}`", request.method),
        );
    }
    match request.extract::<SemanticTokensParams>(SemanticTokensFullRequest::METHOD) {
        Ok((id, params)) => {
            let text = documents
                .texts
                .get(params.text_document.uri.as_str())
                .map_or("", String::as_str);
            let tokens = semantic_tokens(text);
            Response::new_ok(id, lsp_types::SemanticTokensResult::Tokens(tokens))
        }
        Err(ExtractError::JsonError { error, .. }) => {
            Response::new_err(id, ErrorCode::InvalidParams as i32, error.to_string())
        }
        Err(ExtractError::MethodMismatch(request)) => Response::new_err(
            id,
            ErrorCode::MethodNotFound as i32,
            format!("unsupported request `{}`", request.method),
        ),
    }
}

/// Applies a document notification. Notifications the server does not use,
/// and ones with unreadable parameters, are ignored: there is nobody to
/// answer.
fn update(documents: &mut Documents, notification: Notification) {
    let Notification { method, params } = notification;
    if method == DidOpenTextDocument::METHOD {
        open(documents, params);
    } else if method == DidChangeTextDocument::METHOD {
        change(documents, params);
    } else if method == DidCloseTextDocument::METHOD {
        close(documents, params);
    }
}

/// `textDocument/didOpen`: remember the text.
fn open(documents: &mut Documents, params: serde_json::Value) {
    if let Ok(params) = serde_json::from_value::<DidOpenTextDocumentParams>(params) {
        documents.texts.insert(
            params.text_document.uri.as_str().to_owned(),
            params.text_document.text,
        );
    }
}

/// `textDocument/didChange`: the server asks for full-text sync, so the last
/// change is the whole new text.
fn change(documents: &mut Documents, params: serde_json::Value) {
    if let Ok(params) = serde_json::from_value::<DidChangeTextDocumentParams>(params)
        && let Some(change) = params.content_changes.into_iter().last()
    {
        documents
            .texts
            .insert(params.text_document.uri.as_str().to_owned(), change.text);
    }
}

/// `textDocument/didClose`: forget the text.
fn close(documents: &mut Documents, params: serde_json::Value) {
    if let Ok(params) = serde_json::from_value::<DidCloseTextDocumentParams>(params) {
        documents.texts.remove(params.text_document.uri.as_str());
    }
}

/// The semantic tokens of a whole document. A fresh interner per request
/// keeps the server from remembering every name ever typed.
fn semantic_tokens(text: &str) -> SemanticTokens {
    let data = match SourceBuffer::new(text) {
        Ok(source) => {
            let lexed = lex(&source, &Interner::new());
            tokens::encode(text, &highlight(&lexed))
                .into_iter()
                .map(|token| SemanticToken {
                    delta_line: token.delta_line,
                    delta_start: token.delta_start,
                    length: token.length,
                    token_type: token.token_type,
                    token_modifiers_bitset: 0,
                })
                .collect()
        }
        // A document over 4 GiB: no highlighting.
        Err(_) => Vec::new(),
    };
    SemanticTokens {
        result_id: None,
        data,
    }
}
