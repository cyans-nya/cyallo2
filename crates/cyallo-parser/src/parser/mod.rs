//! The parser: recursive descent, with Pratt parsing for operators.
//!
//! The parser reads the lexer's tokens without trivia. It never panics and
//! always finishes:
//!
//! - every loop either consumes a token or stops;
//! - a token that cannot start what is expected becomes an `Error` node
//!   with a diagnostic, and is consumed unless it is a boundary (a closer,
//!   a separator or the end), which an enclosing rule can use;
//! - a list with a missing separator skips, keeping brackets balanced, to
//!   the next separator or closer;
//! - nesting deeper than [`MAX_DEPTH`] is reported and skipped, so deep
//!   input cannot overflow the stack.

mod atom;
mod control;
mod expr;
mod item;
mod pat;
mod prec;
mod stmt;
mod ty;
mod use_tree;

use cyallo_lexer::{Lexed, SourceBuffer, Span, Symbol, TokenKind};

use crate::ast::{Ast, ExprId, ExprKind, Ident};
use crate::error::{Delimiter, Expected, ParseError};

/// Deepest nesting of expressions, types and patterns together.
///
/// Each level costs a few stack frames. This keeps a debug build well inside
/// a 2 MiB thread stack, the default for spawned threads and tests.
const MAX_DEPTH: u32 = 256;

/// Length of one `&`, to split `&&` into two references.
const AMPERSAND_LEN: u32 = 1;

/// One token as the parser sees it: trivia removed, symbol attached.
#[derive(Clone, Copy, Debug)]
struct Tok {
    kind: TokenKind,
    span: Span,
    /// The symbol of an identifier token.
    symbol: Option<Symbol>,
}

/// Rules that apply to a whole expression and everything inside it, until
/// a bracket resets them.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Restrictions {
    /// `Path {` does not start a literal. Set for the head of `if`, `while`,
    /// `match` and `for`, where `{` starts the body.
    no_struct: bool,
    /// `let` is allowed: at the top of an `if` or `while` condition, and on
    /// either side of `&&` there.
    allow_let: bool,
}

impl Restrictions {
    /// No restriction.
    const NONE: Self = Self {
        no_struct: false,
        allow_let: false,
    };

    /// The head of `match` and `for`.
    const NO_STRUCT: Self = Self {
        no_struct: true,
        allow_let: false,
    };

    /// The condition of `if` and `while`.
    const CONDITION: Self = Self {
        no_struct: true,
        allow_let: true,
    };

    /// The same restrictions, with `let` no longer allowed.
    fn without_let(self) -> Self {
        Self {
            allow_let: false,
            ..self
        }
    }
}

/// Parser state for one file.
pub(crate) struct Parser<'a> {
    /// The source, for reading tuple indices.
    source: &'a [u8],
    /// Tokens without trivia. The last is always `Eof`.
    toks: Vec<Tok>,
    /// The current token.
    pos: usize,
    /// End of the last consumed token.
    prev_end: u32,
    /// Current nesting depth, see [`MAX_DEPTH`].
    depth: u32,
    /// Token position of the last diagnostic, to drop cascades at one token.
    last_error_at: Option<usize>,
    /// The tree being built.
    pub(crate) ast: Ast,
    /// Problems found so far.
    pub(crate) diagnostics: Vec<ParseError>,
}

impl<'a> Parser<'a> {
    /// A parser over `lexed`, the tokens of `source`.
    pub(crate) fn new(source: &'a SourceBuffer, lexed: &Lexed) -> Self {
        let tokens = &lexed.tokens;
        let mut toks = Vec::with_capacity(tokens.len());
        let mut idents = tokens.idents.iter().copied();
        for (i, &kind) in tokens.kinds().iter().enumerate() {
            if kind.is_trivia() {
                continue;
            }
            let Some(span) = tokens.span(i) else {
                continue;
            };
            let (kind, symbol) = if kind == TokenKind::Ident {
                // The k-th identifier token owns `idents[k]`. A missing
                // symbol would be a lexer bug; treat that token as invalid.
                match idents.next() {
                    Some(symbol) => (kind, Some(symbol)),
                    None => (TokenKind::Error, None),
                }
            } else {
                (kind, None)
            };
            toks.push(Tok { kind, span, symbol });
        }
        if toks.last().is_none_or(|tok| tok.kind != TokenKind::Eof) {
            let end = cyallo_lexer::error::to_offset(source.len());
            toks.push(Tok {
                kind: TokenKind::Eof,
                span: Span { start: end, end },
                symbol: None,
            });
        }
        Self {
            source: source.bytes(),
            toks,
            pos: 0,
            prev_end: 0,
            depth: 0,
            last_error_at: None,
            ast: Ast::default(),
            diagnostics: Vec::new(),
        }
    }

    /// Reports anything left before the end of input, and skips it.
    pub(crate) fn finish(&mut self) {
        if !self.at(TokenKind::Eof) {
            self.error(ParseError::TrailingInput { span: self.span() });
            while !self.at(TokenKind::Eof) {
                self.bump();
            }
        }
    }

    // ---- Looking at tokens ----

    /// The token `n` places ahead; the `Eof` token past the end.
    fn nth_tok(&self, n: usize) -> Tok {
        let last = self.toks.len().saturating_sub(1);
        match self.toks.get((self.pos + n).min(last)) {
            Some(&tok) => tok,
            None => Tok {
                kind: TokenKind::Eof,
                span: Span {
                    start: self.prev_end,
                    end: self.prev_end,
                },
                symbol: None,
            },
        }
    }

    /// The kind of the current token.
    fn kind(&self) -> TokenKind {
        self.nth_tok(0).kind
    }

    /// The kind of the token `n` places ahead.
    fn nth(&self, n: usize) -> TokenKind {
        self.nth_tok(n).kind
    }

    /// The kind of the last consumed token, if any.
    fn prev_kind(&self) -> Option<TokenKind> {
        let prev = self.pos.checked_sub(1)?;
        self.toks.get(prev).map(|tok| tok.kind)
    }

    /// The span of the current token.
    fn span(&self) -> Span {
        self.nth_tok(0).span
    }

    /// True at the identifier `word`: a contextual word such as `world`
    /// or `import`, which is a keyword only in one place (S29).
    fn at_word(&self, word: &[u8]) -> bool {
        let tok = self.nth_tok(0);
        tok.kind == TokenKind::Ident
            && self
                .source
                .get(tok.span.start as usize..tok.span.end as usize)
                .is_some_and(|text| text == word)
    }

    /// True if the current token is `kind`.
    fn at(&self, kind: TokenKind) -> bool {
        self.kind() == kind
    }

    /// Start offset of the current token, to begin a node's span.
    fn start(&self) -> u32 {
        self.span().start
    }

    /// The span from `start` to the end of the last consumed token. Empty
    /// at `start` if nothing was consumed since.
    fn span_from(&self, start: u32) -> Span {
        Span {
            start,
            end: self.prev_end.max(start),
        }
    }

    // ---- Consuming tokens ----

    /// Consumes the current token, unless it is `Eof`.
    fn bump(&mut self) -> Tok {
        let tok = self.nth_tok(0);
        if tok.kind != TokenKind::Eof {
            self.pos += 1;
            self.prev_end = tok.span.end;
        }
        tok
    }

    /// Consumes the current token if it is `kind`.
    fn eat(&mut self, kind: TokenKind) -> bool {
        let found = self.at(kind);
        if found {
            self.bump();
        }
        found
    }

    /// Consumes `kind`, or reports that it is missing.
    fn expect(&mut self, kind: TokenKind) -> bool {
        let found = self.eat(kind);
        if !found {
            self.expected(Expected::Token(kind));
        }
        found
    }

    /// Consumes an identifier.
    fn ident(&mut self) -> Option<Ident> {
        let tok = self.nth_tok(0);
        let symbol = tok.symbol.filter(|_| tok.kind == TokenKind::Ident)?;
        self.bump();
        Some(Ident {
            name: symbol,
            span: tok.span,
        })
    }

    /// Consumes an identifier, or reports that it is missing.
    fn expect_ident(&mut self) -> Option<Ident> {
        let ident = self.ident();
        if ident.is_none() {
            self.expected(Expected::Identifier);
        }
        ident
    }

    // ---- Diagnostics and recovery ----

    /// Records a diagnostic, unless one was already recorded at this token.
    fn error(&mut self, error: ParseError) {
        if self.last_error_at == Some(self.pos) {
            return;
        }
        self.last_error_at = Some(self.pos);
        self.diagnostics.push(error);
    }

    /// Reports that the current token is not what was `expected`.
    fn expected(&mut self, expected: Expected) {
        let tok = self.nth_tok(0);
        self.error(ParseError::Expected {
            expected,
            found: tok.kind,
            span: tok.span,
        });
    }

    /// True if the current token ends or separates something, so an
    /// enclosing rule may want it: a closer, `,`, `;`, `=>`, `=` or `Eof`.
    fn at_boundary(&self) -> bool {
        matches!(
            self.kind(),
            TokenKind::Eof
                | TokenKind::RParen
                | TokenKind::RBracket
                | TokenKind::RBrace
                | TokenKind::Comma
                | TokenKind::Semi
                | TokenKind::FatArrow
                | TokenKind::Eq
        )
    }

    /// Consumes one unexpected token, unless it is a boundary.
    fn skip_unexpected(&mut self) {
        if !self.at_boundary() {
            self.bump();
        }
    }

    /// Skips tokens, keeping brackets balanced, until one of `stops` at
    /// this nesting level, an unmatched closer, or the end. Stops before it.
    fn skip_until(&mut self, stops: &[TokenKind]) {
        let mut depth = 0_usize;
        loop {
            let kind = self.kind();
            match kind {
                TokenKind::Eof => return,
                TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::LBrace
                | TokenKind::DotBrace => {
                    depth += 1;
                }
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                    if depth == 0 {
                        return;
                    }
                    depth -= 1;
                }
                _ if depth == 0 && stops.contains(&kind) => return,
                _ => {}
            }
            self.bump();
        }
    }

    /// Consumes the closer of `delimiter`, opened at `open`. If something
    /// else is there, reports it and skips to the closer.
    fn close(&mut self, delimiter: Delimiter, open: Span) {
        let closer = delimiter.closer();
        if self.eat(closer) {
            return;
        }
        let at_other_closer = matches!(
            self.kind(),
            TokenKind::Eof | TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace
        );
        if at_other_closer {
            self.error(ParseError::Unclosed {
                delimiter,
                open,
                span: self.span(),
            });
            return;
        }
        self.expected(Expected::Token(closer));
        self.skip_until(&[closer]);
        self.eat(closer);
    }

    /// Parses `item (, item)* ,?` up to, not including, `close`.
    fn comma_list<T>(
        &mut self,
        close: TokenKind,
        mut item: impl FnMut(&mut Self) -> Option<T>,
    ) -> Vec<T> {
        let mut items = Vec::new();
        while !self.at(close) && !self.at(TokenKind::Eof) {
            if let Some(value) = item(self) {
                items.push(value);
            }
            if self.eat(TokenKind::Comma) {
                continue;
            }
            // At the end, the caller's `close` reports the unclosed opener.
            if !self.at(close) && !self.at(TokenKind::Eof) {
                self.expected(Expected::Token(close));
                self.skip_until(&[TokenKind::Comma]);
                if self.eat(TokenKind::Comma) {
                    continue;
                }
            }
            break;
        }
        items
    }

    /// Enters one nesting level. Returns `false`, after reporting it once
    /// and skipping the current bracketed group, when the limit is reached.
    fn enter(&mut self) -> bool {
        if self.depth < MAX_DEPTH {
            self.depth += 1;
            return true;
        }
        let already = self
            .diagnostics
            .iter()
            .any(|e| matches!(e, ParseError::TooDeeplyNested { .. }));
        if !already {
            self.error(ParseError::TooDeeplyNested { span: self.span() });
        }
        self.skip_until(&[TokenKind::Comma, TokenKind::Semi]);
        false
    }

    /// Leaves a level entered with [`Self::enter`].
    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// An `Error` expression from `start` to the last consumed token.
    fn error_expr(&mut self, start: u32) -> ExprId {
        let span = self.span_from(start);
        self.ast.alloc_expr(ExprKind::Error, span)
    }
}
