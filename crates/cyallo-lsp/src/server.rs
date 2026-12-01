//! The protocol side: start up, keep the open documents, publish their
//! problems, and answer requests for semantic tokens, definitions and
//! hovers. Everything else is declined.

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use cyallo_air::{Options, ThreadError};
use cyallo_highlight::highlight;
use cyallo_lexer::{Interner, SourceBuffer, lex};
use lsp_server::{
    Connection, ErrorCode, ExtractError, Message, Notification, ProtocolError, Request, Response,
};
use lsp_types::notification::{
    DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument, Notification as _,
    PublishDiagnostics,
};
use lsp_types::request::{
    CodeActionRequest, GotoDefinition, HoverRequest, Request as _, SemanticTokensFullRequest,
};
use lsp_types::{
    CodeAction, CodeActionKind, CodeActionOrCommand, CodeActionParams,
    CodeActionProviderCapability, TextEdit, WorkspaceEdit,
};
use lsp_types::{
    Diagnostic, DiagnosticSeverity, DidChangeTextDocumentParams, DidCloseTextDocumentParams,
    DidOpenTextDocumentParams, GotoDefinitionParams, GotoDefinitionResponse, Hover, HoverContents,
    HoverParams, HoverProviderCapability, InitializeResult, Location, MarkupContent, MarkupKind,
    OneOf, PublishDiagnosticsParams, SemanticToken, SemanticTokenType, SemanticTokens,
    SemanticTokensFullOptions, SemanticTokensLegend, SemanticTokensOptions, SemanticTokensParams,
    SemanticTokensServerCapabilities, ServerCapabilities, ServerInfo, TextDocumentSyncCapability,
    TextDocumentSyncKind, Uri,
};

use crate::analysis::DocumentAnalysis;
use crate::lines::LineIndex;
use crate::tokens::{self, TokenType};

/// Why the server stopped with an error.
#[derive(Debug)]
pub enum ServerError {
    /// A thread with the asked-for stack could not be started.
    Thread(ThreadError),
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
            Self::Thread(error) => write!(f, "{error}"),
            Self::Protocol(error) => write!(f, "language server protocol error: {error}"),
            Self::Json(error) => write!(f, "cannot encode a message: {error}"),
            Self::ClientGone => f.write_str("the client closed the connection"),
            Self::Io(error) => write!(f, "language server input or output failed: {error}"),
        }
    }
}

impl std::error::Error for ServerError {}

impl From<ThreadError> for ServerError {
    fn from(error: ThreadError) -> Self {
        Self::Thread(error)
    }
}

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
pub fn run_stdio(options: Options) -> Result<(), ServerError> {
    let (connection, io_threads) = Connection::stdio();
    run(&connection, options)?;
    // The writer thread ends when every sender is gone, so the connection
    // must be dropped before joining the threads.
    drop(connection);
    io_threads.join()?;
    Ok(())
}

/// Runs the server on `connection` until the client shuts it down, on a
/// thread with the stack `options` asks for.
pub fn run(connection: &Connection, options: Options) -> Result<(), ServerError> {
    options.run(|| serve(connection, options))?
}

/// [`run`], on the caller's stack.
fn serve(connection: &Connection, options: Options) -> Result<(), ServerError> {
    let (id, _initialize_params) = connection.initialize_start()?;
    let result = InitializeResult {
        capabilities: capabilities(),
        server_info: Some(ServerInfo {
            name: "cyallo".to_owned(),
            version: Some(env!("CARGO_PKG_VERSION").to_owned()),
        }),
    };
    connection.initialize_finish(id, serde_json::to_value(result)?)?;
    main_loop(connection, options)
}

/// What the server offers: full-text sync, full-file semantic tokens, go
/// to definition and hover. Diagnostics are pushed, so they need no
/// capability.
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
        definition_provider: Some(OneOf::Left(true)),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        code_action_provider: Some(CodeActionProviderCapability::Simple(true)),
        ..ServerCapabilities::default()
    }
}

/// Every open document: its text by URI, the same texts by file path for
/// loading modules, and the analysis of each `file:` document.
#[derive(Default)]
struct Documents {
    options: Options,
    texts: HashMap<String, String>,
    by_path: HashMap<PathBuf, String>,
    analyses: HashMap<String, DocumentAnalysis>,
}

impl Documents {
    /// Stores the text of `uri` and analyses it again.
    fn set(&mut self, uri: &Uri, text: String) -> Result<(), ThreadError> {
        let key = uri.as_str().to_owned();
        let path = path_of(uri);
        if let Some(path) = &path {
            self.by_path.insert(path.clone(), text.clone());
        }
        self.texts.insert(key.clone(), text);
        let analysis = match path {
            Some(path) => DocumentAnalysis::new(&path, &self.by_path, self.options)?,
            None => None,
        };
        match analysis {
            Some(analysis) => self.analyses.insert(key, analysis),
            None => self.analyses.remove(&key),
        };
        Ok(())
    }

    /// Forgets `uri`.
    fn remove(&mut self, uri: &Uri) {
        if let Some(path) = path_of(uri) {
            self.by_path.remove(&path);
        }
        self.texts.remove(uri.as_str());
        self.analyses.remove(uri.as_str());
    }
}

fn main_loop(connection: &Connection, options: Options) -> Result<(), ServerError> {
    let mut documents = Documents {
        options,
        ..Documents::default()
    };
    for message in &connection.receiver {
        match message {
            Message::Request(request) => {
                if connection.handle_shutdown(&request)? {
                    return Ok(());
                }
                let response = answer(&documents, request);
                send(connection, Message::Response(response))?;
            }
            Message::Notification(notification) => {
                if let Some(published) = update(&mut documents, notification)? {
                    let notification =
                        Notification::new(PublishDiagnostics::METHOD.to_owned(), published);
                    send(connection, Message::Notification(notification))?;
                }
            }
            Message::Response(_) => {}
        }
    }
    Ok(())
}

fn send(connection: &Connection, message: Message) -> Result<(), ServerError> {
    connection
        .sender
        .send(message)
        .map_err(|_| ServerError::ClientGone)
}

/// The response to one request. A request the server cannot serve gets an
/// error response, and never stops the server.
fn answer(documents: &Documents, request: Request) -> Response {
    let id = request.id.clone();
    let result = match request.method.as_str() {
        SemanticTokensFullRequest::METHOD => request
            .extract::<SemanticTokensParams>(SemanticTokensFullRequest::METHOD)
            .map(|(id, params)| {
                let text = documents
                    .texts
                    .get(params.text_document.uri.as_str())
                    .map_or("", String::as_str);
                let tokens = semantic_tokens(text);
                Response::new_ok(id, lsp_types::SemanticTokensResult::Tokens(tokens))
            }),
        GotoDefinition::METHOD => request
            .extract::<GotoDefinitionParams>(GotoDefinition::METHOD)
            .map(|(id, params)| Response::new_ok(id, definition(documents, &params))),
        HoverRequest::METHOD => request
            .extract::<HoverParams>(HoverRequest::METHOD)
            .map(|(id, params)| Response::new_ok(id, hover(documents, &params))),
        CodeActionRequest::METHOD => request
            .extract::<CodeActionParams>(CodeActionRequest::METHOD)
            .map(|(id, params)| Response::new_ok(id, code_actions(documents, &params))),
        method => {
            return Response::new_err(
                id,
                ErrorCode::MethodNotFound as i32,
                format!("unsupported request `{method}`"),
            );
        }
    };
    match result {
        Ok(response) => response,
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

/// `textDocument/definition`: where the name under the cursor is defined,
/// or nothing.
fn definition(
    documents: &Documents,
    params: &GotoDefinitionParams,
) -> Option<GotoDefinitionResponse> {
    let at = &params.text_document_position_params;
    let uri = at.text_document.uri.as_str();
    let text = documents.texts.get(uri)?;
    let offset = LineIndex::new(text.as_bytes()).offset(at.position);
    let place = documents.analyses.get(uri)?.definition(offset)?;
    let range = LineIndex::new(&place.text).range(place.span);
    Some(GotoDefinitionResponse::Scalar(Location {
        uri: uri_of(&place.path)?,
        range,
    }))
}

/// `textDocument/hover`: what the name under the cursor refers to.
fn hover(documents: &Documents, params: &HoverParams) -> Option<Hover> {
    let at = &params.text_document_position_params;
    let uri = at.text_document.uri.as_str();
    let lines = LineIndex::new(documents.texts.get(uri)?.as_bytes());
    let (span, text) = documents
        .analyses
        .get(uri)?
        .hover(lines.offset(at.position))?;
    Some(Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::PlainText,
            value: text,
        }),
        range: Some(lines.range(span)),
    })
}

/// Applies a document notification, and returns the diagnostics to
/// publish, if it changed a document. Notifications the server does not
/// use, and ones with unreadable parameters, are ignored: there is nobody
/// to answer.
fn update(
    documents: &mut Documents,
    notification: Notification,
) -> Result<Option<serde_json::Value>, ThreadError> {
    let Notification { method, params } = notification;
    let uri = if method == DidOpenTextDocument::METHOD {
        let Ok(params) = serde_json::from_value::<DidOpenTextDocumentParams>(params) else {
            return Ok(None);
        };
        documents.set(&params.text_document.uri, params.text_document.text)?;
        params.text_document.uri
    } else if method == DidChangeTextDocument::METHOD {
        // The server asks for full-text sync, so the last change is the
        // whole new text.
        let Ok(params) = serde_json::from_value::<DidChangeTextDocumentParams>(params) else {
            return Ok(None);
        };
        let Some(change) = params.content_changes.into_iter().last() else {
            return Ok(None);
        };
        documents.set(&params.text_document.uri, change.text)?;
        params.text_document.uri
    } else if method == DidCloseTextDocument::METHOD {
        let Ok(params) = serde_json::from_value::<DidCloseTextDocumentParams>(params) else {
            return Ok(None);
        };
        documents.remove(&params.text_document.uri);
        params.text_document.uri
    } else {
        return Ok(None);
    };
    Ok(serde_json::to_value(diagnostics(documents, uri)).ok())
}

/// A problem as the protocol's diagnostic.
fn diagnostic(lines: &LineIndex<'_>, problem: &crate::analysis::Problem) -> Diagnostic {
    Diagnostic {
        range: lines.range(problem.span),
        severity: Some(if problem.warning {
            DiagnosticSeverity::WARNING
        } else {
            DiagnosticSeverity::ERROR
        }),
        source: Some(problem.stage.name().to_owned()),
        message: problem.message.clone(),
        ..Diagnostic::default()
    }
}

/// `textDocument/codeAction`: a quick fix for each problem in the asked
/// range that has a suggested replacement.
fn code_actions(documents: &Documents, params: &CodeActionParams) -> Vec<CodeActionOrCommand> {
    let uri = &params.text_document.uri;
    let (Some(text), Some(analysis)) = (
        documents.texts.get(uri.as_str()),
        documents.analyses.get(uri.as_str()),
    ) else {
        return Vec::new();
    };
    let lines = LineIndex::new(text.as_bytes());
    let asked = (
        lines.offset(params.range.start),
        lines.offset(params.range.end),
    );
    analysis
        .problems()
        .iter()
        .filter(|problem| problem.span.start <= asked.1 && asked.0 <= problem.span.end)
        .filter_map(|problem| {
            let fix = problem.fix.as_ref()?;
            let edits: Vec<TextEdit> = fix
                .edits
                .iter()
                .map(|edit| TextEdit {
                    range: lines.range(edit.span),
                    new_text: edit.text.clone(),
                })
                .collect();
            let title = match fix.edits.as_slice() {
                [only] => format!("Write `{}`", only.text),
                _ => "Apply the suggested fix".to_owned(),
            };
            Some(CodeActionOrCommand::CodeAction(CodeAction {
                title,
                kind: Some(CodeActionKind::QUICKFIX),
                diagnostics: Some(vec![diagnostic(&lines, problem)]),
                edit: Some(WorkspaceEdit {
                    changes: Some(HashMap::from([(uri.clone(), edits)])),
                    ..WorkspaceEdit::default()
                }),
                is_preferred: Some(true),
                ..CodeAction::default()
            }))
        })
        .collect()
}

/// The diagnostics of `uri`: none if it is closed or not a file.
fn diagnostics(documents: &Documents, uri: Uri) -> PublishDiagnosticsParams {
    let key = uri.as_str().to_owned();
    let diagnostics = match (documents.texts.get(&key), documents.analyses.get(&key)) {
        (Some(text), Some(analysis)) => {
            let lines = LineIndex::new(text.as_bytes());
            analysis
                .problems()
                .iter()
                .map(|problem| diagnostic(&lines, problem))
                .collect()
        }
        _ => Vec::new(),
    };
    PublishDiagnosticsParams {
        uri,
        diagnostics,
        version: None,
    }
}

/// The path of a `file:` URI, percent-decoded.
fn path_of(uri: &Uri) -> Option<PathBuf> {
    let rest = uri.as_str().strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escaped = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + ESCAPE_LEN))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, HEX_RADIX).ok());
        match escaped {
            Some(byte) => {
                out.push(byte);
                i += ESCAPE_LEN;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok().map(PathBuf::from)
}

/// The length of a percent escape, `%2F`.
const ESCAPE_LEN: usize = 3;

/// Percent escapes are hexadecimal.
const HEX_RADIX: u32 = 16;

/// The `file:` URI of an absolute path, percent-encoded.
fn uri_of(path: &Path) -> Option<Uri> {
    let mut text = String::from("file://");
    for &byte in path.to_str()?.as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            text.push(char::from(byte));
        } else {
            text.push_str(&format!("%{byte:02X}"));
        }
    }
    serde_json::from_value(serde_json::Value::String(text)).ok()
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
