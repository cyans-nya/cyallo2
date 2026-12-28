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
//!   input cannot overflow the parser's stack;
//! - the tree never grows taller than
//!   [`ParseOptions::max_tree_height`](crate::ParseOptions), so a later pass
//!   that recurses over it has a bounded depth too.

mod atom;
mod control;
mod expr;
mod item;
mod pat;
mod prec;
mod ranged;
mod stmt;
mod ty;
mod use_tree;

use cyallo_lexer::{Lexed, SourceBuffer, Span, Symbol, TokenKind};

use crate::ParseOptions;
use crate::ast::{Ast, ExprId, ExprKind, Ident, List, ListStore};
use crate::error::{Delimiter, Edit, Expected, Fix, ParseError};

/// Deepest nesting of expressions, types and patterns together.
///
/// Each level costs a few stack frames. This keeps a debug build well inside
/// a 2 MiB thread stack, the default for spawned threads and tests.
const MAX_DEPTH: u32 = 256;

/// The bytes of one `<`, the first of a `<<`.
const ANGLE_LEN: u32 = 1;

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
    /// `let` is allowed: at the top of an `if` or `while` condition or a
    /// `match` guard, and on either side of `&&` there.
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

    /// A `match` guard: `let` is allowed, and so is `Path {`.
    const GUARD: Self = Self {
        no_struct: false,
        allow_let: true,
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

/// What has to be pure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pure {
    /// The body of a `fn` or a `fn` closure: `keyword` is a routine's
    /// `fn`, which a fix can make `proc`.
    Fn {
        /// The `fn` of a routine item; `None` for a closure.
        keyword: Option<Span>,
    },
    /// A `const` declaration.
    Const,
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
    /// What is being read that has to be pure, if it does, and so has no
    /// `unsafe` blocks.
    pure: Option<Pure>,
    /// Whether the type being read follows `as`, where `<` is an operator.
    in_cast_type: bool,
    /// Whether the item being read is marked `#[cyallo::runtime]`, so a routine has
    /// no body.
    native_item: bool,
    /// The height limit of the tree, for the message when it is passed.
    max_tree_height: u32,
    /// One count for each `|>` whose right side is being read, innermost
    /// last: how many `$`s it has used. Empty outside every right side,
    /// where `$` is an error.
    topics: Vec<u32>,
    /// How many of `topics` belong to `|>`s around the item being read:
    /// an item doesn't see them.
    outer_topics: usize,
    /// Token position of the last diagnostic, to drop cascades at one token.
    last_error_at: Option<usize>,
    /// The tree being built.
    pub(crate) ast: Ast,
    /// Problems found so far.
    pub(crate) diagnostics: Vec<ParseError>,
}

impl<'a> Parser<'a> {
    /// A parser over `lexed`, the tokens of `source`.
    pub(crate) fn new(source: &'a SourceBuffer, lexed: &Lexed, options: ParseOptions) -> Self {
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
        let mut ast = Ast::default();
        ast.limit_height(options.max_tree_height);
        Self {
            source: source.bytes(),
            toks,
            pos: 0,
            prev_end: 0,
            depth: 0,
            last_error_at: None,
            pure: None,
            in_cast_type: false,
            native_item: false,
            max_tree_height: options.max_tree_height,
            topics: Vec::new(),
            outer_topics: 0,
            ast,
            diagnostics: Vec::new(),
        }
    }

    /// Reports anything left before the end of input, and skips it. Also
    /// reports a tree that grew too tall.
    pub(crate) fn finish(&mut self) {
        if let Some(span) = self.ast.finish_heights() {
            self.diagnostics.push(ParseError::TreeTooTall {
                span,
                max_height: self.max_tree_height,
            });
        }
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

    /// The token after the bracketed group whose opener is `n` places
    /// ahead, or `None` if the group is not closed.
    fn nth_after_group(&self, n: usize) -> Option<TokenKind> {
        let mut depth = 0_usize;
        for at in n.. {
            match self.nth(at) {
                TokenKind::Eof => break,
                TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::LBrace
                | TokenKind::DotBrace => depth += 1,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some(self.nth(at + 1));
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// The offset after `end` and any spaces and tabs after it, so a fix
    /// that removes a word removes the space after it too.
    fn after_space(&self, end: u32) -> u32 {
        let rest = self.source.get(end as usize..).unwrap_or_default();
        let spaces = rest
            .iter()
            .take_while(|&&b| b == b' ' || b == b'\t')
            .count();
        end + u32::try_from(spaces).unwrap_or(0)
    }

    /// The span of the last consumed token, or an empty span at the start.
    fn prev_span_or_start(&self) -> Span {
        self.prev_span().unwrap_or(Span { start: 0, end: 0 })
    }

    /// The span of the last consumed token, if any.
    fn prev_span(&self) -> Option<Span> {
        let prev = self.pos.checked_sub(1)?;
        self.toks.get(prev).map(|tok| tok.span)
    }

    /// The source bytes at `span`, to compare without allocating.
    fn bytes_of(&self, span: Span) -> &[u8] {
        self.source
            .get(span.start as usize..span.end as usize)
            .unwrap_or_default()
    }

    /// The source text at `span`, as an owned string: for fixes and
    /// messages only, which are off the hot path.
    fn text_of(&self, span: Span) -> String {
        String::from_utf8_lossy(self.bytes_of(span)).into_owned()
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

    /// Consumes a name where only a name can stand: an identifier, or a
    /// keyword (Q25.1), as after `.`, for a field, or after `fn`. The path
    /// roots `self`, `Self`, `super` and `crate` are never names.
    fn name(&mut self) -> Option<Ident> {
        let tok = self.nth_tok(0);
        if !is_name_keyword(tok.kind) {
            return self.ident();
        }
        let name = keyword_symbol(tok.kind)?;
        self.bump();
        Some(Ident {
            name,
            span: tok.span,
        })
    }

    /// The bracket group at token `n` (a `[`): the index of the token
    /// after its matching `]`, and whether it has a `;` directly inside, as
    /// Rust's `[T; N]` does. Stops at the end of input.
    fn bracket_group(&self, n: usize) -> (usize, bool) {
        let mut depth = 0_u32;
        let mut semi = false;
        let mut at = n;
        loop {
            match self.nth(at) {
                TokenKind::LBracket | TokenKind::LParen | TokenKind::LBrace => depth += 1,
                TokenKind::RBracket | TokenKind::RParen | TokenKind::RBrace => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return (at + 1, semi);
                    }
                }
                TokenKind::Semi if depth == 1 => semi = true,
                TokenKind::Eof => return (at, semi),
                _ => {}
            }
            at += 1;
        }
    }

    /// True at a `[` that starts an array or slice type in expression
    /// position (S37): after the bracket groups, a type starts. `(` there
    /// is a call on an array literal, and `&` starts a type, since `&` on
    /// an array literal is never meaningful.
    fn at_array_type(&self) -> bool {
        let mut n = 0;
        while self.nth(n) == TokenKind::LBracket {
            let (after, rust_array) = self.bracket_group(n);
            if rust_array {
                return false;
            }
            n = after;
        }
        n > 0 && self.nth(n) != TokenKind::LParen && can_start_type(self.nth(n))
    }

    /// Consumes a name as [`Self::name`] does, or reports that it is missing.
    fn expect_name(&mut self) -> Option<Ident> {
        let name = self.name();
        if name.is_none() {
            self.expected(Expected::Identifier);
        }
        name
    }

    /// True at a name, as [`Self::name`] reads one.
    fn at_name(&self, n: usize) -> bool {
        let kind = self.nth(n);
        kind == TokenKind::Ident || is_name_keyword(kind)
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
    /// Reports `error` as if at token `pos`, the start of a construct the
    /// parser has since skipped, once per position as [`Self::error`].
    fn error_at(&mut self, pos: usize, error: ParseError) {
        if self.last_error_at == Some(pos) {
            return;
        }
        self.last_error_at = Some(pos);
        self.diagnostics.push(error);
    }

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
                fix: Fix::one(Edit::insert(self.prev_end, closer_text(delimiter))),
            });
            return;
        }
        self.expected(Expected::Token(closer));
        self.skip_until(&[closer]);
        self.eat(closer);
    }

    /// Items separated by commas up to `close` (not consumed), as a new
    /// list. `item` parses one, or returns `None` for one that is skipped.
    fn comma_list<T: ListStore>(
        &mut self,
        close: TokenKind,
        item: impl FnMut(&mut Self) -> Option<T>,
    ) -> List<T> {
        let mark = self.ast.list_mark();
        self.comma_items(close, item);
        self.ast.list_finish(mark)
    }

    /// Like [`Self::comma_list`], but pushes the items on the list of `T`
    /// the caller is building, after any it already pushed.
    fn comma_items<T: ListStore>(
        &mut self,
        close: TokenKind,
        mut item: impl FnMut(&mut Self) -> Option<T>,
    ) {
        while !self.at(close) && !self.at(TokenKind::Eof) {
            if let Some(value) = item(self) {
                self.ast.list_push(value);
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

    /// Runs `parse` on something that has to be pure, or need not be.
    fn within<T>(&mut self, pure: Option<Pure>, parse: impl FnOnce(&mut Self) -> T) -> T {
        let around = std::mem::replace(&mut self.pure, pure);
        let parsed = parse(self);
        self.pure = around;
        parsed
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

/// The text of the token that closes `delimiter`, for a fix that adds it.
fn closer_text(delimiter: Delimiter) -> &'static str {
    match delimiter {
        Delimiter::Paren => ")",
        Delimiter::Bracket => "]",
        Delimiter::Brace | Delimiter::DotBrace => "}",
        Delimiter::Bar => "|",
    }
}

/// True for a keyword that can be a name where only a name can stand
/// (Q25.1): any keyword but the path roots.
pub(crate) fn is_name_keyword(kind: TokenKind) -> bool {
    kind.is_keyword()
        && !matches!(
            kind,
            TokenKind::KwSelfValue
                | TokenKind::KwSelfType
                | TokenKind::KwSuper
                | TokenKind::KwCrate
        )
}

/// The symbol of a keyword: the interner seeds keyword `i` as symbol `i`.
pub(crate) fn keyword_symbol(kind: TokenKind) -> Option<Symbol> {
    let index = cyallo_lexer::syntax::KEYWORDS
        .iter()
        .position(|&(_, k)| k == kind)?;
    u32::try_from(index).ok().map(Symbol)
}

/// True if `kind` can start a type.
pub(crate) fn can_start_type(kind: TokenKind) -> bool {
    use TokenKind as T;
    crate::parser::atom::starts_path(kind)
        || matches!(
            kind,
            T::LParen
                | T::LBracket
                | T::And
                | T::AndAnd
                | T::KwGc
                | T::KwRc
                | T::KwWeak
                | T::KwPinned
                | T::KwIndirect
                | T::KwDyn
                | T::KwRecord
                | T::KwObject
                | T::KwDynamic
                | T::KwEnum
                | T::KwTrait
                | T::KwFn
                | T::KwProc
                | T::KwUnsafe
        )
}
