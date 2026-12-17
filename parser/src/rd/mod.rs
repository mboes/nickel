//! A hand-written recursive descent parser for Nickel.
//!
//! This parser is meant to replace the LALRPOP-generated one ([crate::lalrpop_grammar]). It
//! currently produces exactly the same ASTs, positions included, on valid inputs: this is checked
//! by the differential tests in `parser/tests/differential`. It reuses the lexer
//! ([crate::lexer]) and the uniterm machinery (`uniterm`) of the LALRPOP parser.
//!
//! # Structure
//!
//! - `tokens` defines token kinds and the primitive operator table;
//! - `expr` parses terms, infix expressions (Pratt parsing), applications and atoms;
//! - `types` parses `forall`, type atoms and enum row types;
//! - `record` parses record literals, field paths and annotations;
//! - `pattern` parses patterns;
//! - `strings` parses strings, static strings and enum tags.
//!
//! # Error recovery
//!
//! The parser never gives up on a term: it reports errors and produces an AST in which the parts
//! that couldn't be parsed are [crate::ast::Node::ParseError] nodes. The language server relies
//! on this to analyze incomplete programs.
//!
//! Internally, parsing functions return a `PResult`. An error propagates (with `?`) up to the
//! nearest *recovery point*: a term (`Parser::term`), a parenthesized term, a record field, a
//! match branch or a row of an enum type. The recovery point records the error, skips the rest of
//! the broken construct (see `Parser::synchronize`) and puts an error node in its place (or drops
//! the construct, for match branches and enum rows). The error node spans what was consumed,
//! which is what the language server expects (for example, it completes `foo.bar.` by reparsing
//! the error node).
//!
//! Errors found after a construct has been parsed successfully, such as an invalid contract or a
//! duplicate field, don't need any skipping: they are reported, and the construct is replaced by
//! an error node (or kept, when it's still meaningful, as for duplicate fields in a pattern).
//!
//! Missing keywords and closing delimiters (`in`, `then`, `=>`, `)`, ...) are reported but
//! don't fail: the parser continues as if they were present. The parser keeps a stack of the
//! terminators that the enclosing constructs are waiting for (closing delimiters, and keywords
//! such as the `in` of a let-binding), so that skipping stops at a terminator of an enclosing
//! construct, but skips stray ones.
//!
//! Only the first error at a given position is reported: when a token is unexpected, all the
//! constructs that end there tend to complain. After a lexical error, the lexer stops, and no
//! further error is reported.
//!
//! # Positions
//!
//! The LALRPOP grammar attaches positions in very specific places (mostly when a sub-expression
//! is converted from a uniterm to a term or a type). The parser mimics this exactly: a function
//! that "wraps" a child with a position records the start of the child's first token before
//! parsing it, and uses the end of the last consumed token (`Parser::prev_end`) afterwards.

mod expr;
mod pattern;
mod record;
mod strings;
mod tokens;
mod types;

use std::collections::VecDeque;

use crate::{
    ErrorTolerantParser, ExtendedTerm,
    ast::{Ast, AstAlloc, typ::Type},
    error::{LexicalError, ParseError, ParseErrors},
    files::FileId,
    identifier::LocIdent,
    lexer::{SpannedToken, Token},
    position::{RawSpan, TermPos},
    utils::{mk_pos, mk_span},
};

use tokens::{TokenKind, TokenSet};

type PResult<T> = Result<T, ParseError>;

/// A token from the lexer, with its kind and its span.
struct Lexeme<'input> {
    kind: TokenKind,
    start: usize,
    end: usize,
    /// The token, or the lexical error (if `kind` is [TokenKind::LexError]).
    token: Result<Token<'input>, LexicalError>,
}

type TokenStream<'a, 'input> = dyn Iterator<Item = Result<SpannedToken<'input>, LexicalError>> + 'a;

pub(crate) struct Parser<'input, 'ast, 'a> {
    alloc: &'ast AstAlloc,
    file_id: FileId,
    /// The lexer. We use a trait object, so that the parser is compiled only once whatever the
    /// lexer (there's at least the standard one and [crate::lexer::OffsetLexer]).
    lexer: &'a mut TokenStream<'a, 'input>,
    /// Tokens that have been peeked but not consumed yet.
    lookahead: VecDeque<Lexeme<'input>>,
    /// Set once the lexer has returned `None` or an error: we don't pull more tokens after that.
    lexer_done: bool,
    /// The end of the last consumed token.
    prev_end: usize,
    /// The counter used to give unique identifiers to type wildcards `_`.
    next_wildcard_id: usize,
    /// The errors reported so far.
    errors: Vec<ParseError>,
    /// The position of the current token when the last syntax error was reported. Used to report
    /// only one error per position.
    last_error_at: Option<usize>,
    /// The kinds of tokens that were tested at the current position, which is what the parser
    /// would have accepted. Reset when a token is consumed.
    expected: TokenSet,
    /// The terminators that the enclosing constructs are waiting for, innermost last: the
    /// closing delimiters of delimited constructs (records, arrays, ...), and keywords such as
    /// the `in` of a let-binding.
    delims: Vec<TokenKind>,
}

impl<'input, 'ast, 'a> Parser<'input, 'ast, 'a> {
    fn new(alloc: &'ast AstAlloc, file_id: FileId, lexer: &'a mut TokenStream<'a, 'input>) -> Self {
        Parser {
            alloc,
            file_id,
            lexer,
            lookahead: VecDeque::new(),
            lexer_done: false,
            prev_end: 0,
            next_wildcard_id: 0,
            errors: Vec::new(),
            last_error_at: None,
            expected: TokenSet::default(),
            delims: Vec::new(),
        }
    }

    // ---------------------------------------------------------------------------------------
    // Token access
    // ---------------------------------------------------------------------------------------

    /// Make sure that the lookahead buffer holds at least `n + 1` tokens, unless the input ends
    /// before.
    fn fill(&mut self, n: usize) {
        while self.lookahead.len() <= n && !self.lexer_done {
            match self.lexer.next() {
                Some(Ok((start, token, end))) => self.lookahead.push_back(Lexeme {
                    kind: TokenKind::of(&token),
                    start,
                    end,
                    token: Ok(token),
                }),
                // We don't try to lex past an error: the lexer's state (string or normal mode,
                // brace counting) may be inconsistent.
                Some(Err(error)) => {
                    self.lexer_done = true;
                    let start = lexical_error_offset(&error).max(self.prev_end);
                    self.lookahead.push_back(Lexeme {
                        kind: TokenKind::LexError,
                        start,
                        end: start,
                        token: Err(error),
                    });
                }
                None => self.lexer_done = true,
            }
        }
    }

    /// The kind of the `n`-th next token (`0` is the current token).
    fn nth(&mut self, n: usize) -> TokenKind {
        self.fill(n);
        self.lookahead
            .get(n)
            .map_or(TokenKind::Eof, |lexeme| lexeme.kind)
    }

    /// The kind of the current token.
    fn peek(&mut self) -> TokenKind {
        self.nth(0)
    }

    /// Whether the current token is of the given kind. Records the kind as expected at the
    /// current position, for error messages: use [Self::peek] for checks that aren't about what
    /// the grammar accepts here.
    fn at(&mut self, kind: TokenKind) -> bool {
        self.expected.insert(kind);
        self.peek() == kind
    }

    /// Whether the current token is in the given set. Records the set as expected (see
    /// [Self::at]).
    fn at_any(&mut self, set: TokenSet) -> bool {
        self.expected = self.expected.union(set);
        let kind = self.peek();
        set.contains(kind)
    }

    /// Record a set of token kinds as expected at the current position, for error messages.
    fn expecting(&mut self, set: TokenSet) {
        self.expected = self.expected.union(set);
    }

    /// The start offset of the current token. At the end of the input, the end of the last
    /// consumed token.
    fn start(&mut self) -> usize {
        self.fill(0);
        self.lookahead
            .front()
            .map_or(self.prev_end, |lexeme| lexeme.start)
    }

    /// Consume the current token and return it.
    ///
    /// # Panics
    ///
    /// Panics at the end of the input or on a lexical error. Only call [Self::bump] after having
    /// checked the kind of the current token.
    fn bump(&mut self) -> Token<'input> {
        self.fill(0);
        let lexeme = self
            .lookahead
            .pop_front()
            .expect("bump() called at the end of the input");
        self.prev_end = lexeme.end;
        self.expected = TokenSet::default();
        lexeme.token.expect("bump() called on a lexical error")
    }

    /// Consume the current token if it is of the given kind.
    fn eat(&mut self, kind: TokenKind) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    /// Consume the current token, which must be of the given kind.
    fn expect(&mut self, kind: TokenKind) -> PResult<Token<'input>> {
        if self.at(kind) {
            Ok(self.bump())
        } else {
            Err(self.unexpected())
        }
    }

    /// Consume the current token if it is of the given kind. Otherwise, report an error and
    /// continue as if the token was there. Returns whether the token was present.
    fn expect_or_insert(&mut self, kind: TokenKind) -> bool {
        if self.eat(kind) {
            true
        } else {
            let error = self.unexpected();
            self.report(error);
            false
        }
    }

    /// The error for an unexpected current token.
    fn unexpected(&mut self) -> ParseError {
        self.fill(0);

        let expected = describe_expected(self.expected);

        match self.lookahead.front() {
            None => ParseError::UnexpectedEOF(self.file_id, expected),
            Some(Lexeme {
                token: Err(error), ..
            }) => ParseError::from_lexical(error.clone(), self.file_id),
            Some(lexeme) => ParseError::UnexpectedToken(
                mk_span(self.file_id, lexeme.start, lexeme.end),
                expected,
            ),
        }
    }

    // ---------------------------------------------------------------------------------------
    // Error recovery
    // ---------------------------------------------------------------------------------------

    /// Report an error found at the current position. The error is dropped if an error has
    /// already been reported at this position.
    fn report(&mut self, error: ParseError) {
        let at = self.start();

        // The lexer stops at a lexical error, so all the errors reported after a lexical error
        // are at the same position, and are dropped.
        if self.last_error_at == Some(at) {
            return;
        }

        self.last_error_at = Some(at);
        self.errors.push(error);
    }

    /// Report an error found after parsing a construct successfully, such as an invalid
    /// contract or a duplicate field. Contrary to syntax errors, these errors are always
    /// reported.
    fn report_semantic(&mut self, error: ParseError) {
        self.errors.push(error);
    }

    /// Report a semantic error (see [Self::report_semantic]) and return an error node with the
    /// given position, to stand for the invalid construct.
    fn semantic_error(&mut self, error: ParseError, pos: TermPos) -> Ast<'ast> {
        self.report_semantic(error.clone());
        self.alloc.parse_error(error).spanned(pos)
    }

    /// Enter a construct terminated by `closing`: a delimited construct, whose opening delimiter
    /// has just been consumed, or a part of a construct ending with a keyword (such as the
    /// bindings of a `let`, which end with `in`).
    fn open(&mut self, closing: TokenKind) {
        self.delims.push(closing);
    }

    /// Leave a construct entered with [Self::open] by consuming its terminator. If it's missing,
    /// report an error and continue as if it was there.
    fn close(&mut self, closing: TokenKind) {
        debug_assert_eq!(self.delims.last(), Some(&closing));
        self.delims.pop();
        self.expect_or_insert(closing);
    }

    // test_err recover_list_separator
    // [1, 2 ; 3, 4]

    /// After an element of a delimited list, consume the separator `sep` and return `true` if
    /// the list continues. Return `false` at one of the tokens `ends` that end the list. On any
    /// other token, report an error and skip to the next separator (or the end of the list).
    fn list_separator(&mut self, sep: TokenKind, ends: TokenSet) -> bool {
        if self.eat(sep) {
            return true;
        }

        if self.at_any(ends) {
            return false;
        }

        let error = self.unexpected();
        self.report(error);
        self.synchronize();
        self.eat(sep)
    }

    // test_err recover_stray_closing_delimiter
    // { a = 1 ), b = 2 }

    // test_err recover_skip_delimited
    // [f (1 + ) [2, 3], 4]

    // test_err recover_lexical_error
    // { a = "\q", b = 1 }

    /// Skip tokens after an error, until a token that may continue an enclosing construct: a
    /// comma, a terminator that an enclosing construct is waiting for (see [Self::open]), a
    /// semicolon in a record or an enum type, or the end of the input. Delimited constructs are
    /// skipped as a whole, and stray terminators are skipped.
    fn synchronize(&mut self) {
        const OPENING: TokenSet = TokenSet::new(&[
            TokenKind::LParen,
            TokenKind::LBracket,
            TokenKind::LBrace,
            TokenKind::EnumOpen,
            TokenKind::StrInterpolation,
            TokenKind::MultiStrInterpolation,
        ]);
        const CLOSING: TokenSet = TokenSet::new(&[
            TokenKind::RParen,
            TokenKind::RBracket,
            TokenKind::RBrace,
            TokenKind::EnumClose,
        ]);
        const KEYWORDS: TokenSet = TokenSet::new(&[
            TokenKind::In,
            TokenKind::Then,
            TokenKind::Else,
            TokenKind::DoubleArrow,
        ]);

        // The closing delimiters of the constructs opened while skipping.
        let mut skipped_delims = Vec::new();

        loop {
            let kind = self.peek();

            match kind {
                TokenKind::Eof | TokenKind::LexError => return,
                _ if OPENING.contains(kind) => skipped_delims.push(match kind {
                    TokenKind::LParen => TokenKind::RParen,
                    TokenKind::LBracket => TokenKind::RBracket,
                    TokenKind::EnumOpen => TokenKind::EnumClose,
                    // `{`, `%{` and `m%{` are closed by `}`.
                    _ => TokenKind::RBrace,
                }),
                _ if CLOSING.contains(kind) => {
                    if let Some(pos) = skipped_delims.iter().rposition(|delim| *delim == kind) {
                        skipped_delims.truncate(pos);
                    } else if self.delims.contains(&kind) {
                        return;
                    }
                    // Otherwise, it's a stray closing delimiter.
                }
                TokenKind::Comma if skipped_delims.is_empty() => return,
                TokenKind::Semicolon
                    if skipped_delims.is_empty()
                        && matches!(
                            self.delims.last(),
                            Some(TokenKind::RBrace | TokenKind::EnumClose)
                        ) =>
                {
                    return;
                }
                _ if KEYWORDS.contains(kind)
                    && skipped_delims.is_empty()
                    && self.delims.contains(&kind) =>
                {
                    return;
                }
                _ => (),
            }

            self.bump();
        }
    }

    /// Recover from an error at a recovery point: report the error, skip the rest of the broken
    /// construct and return an error node spanning from `start` to the last skipped token (or an
    /// empty span at the current position if nothing was consumed). `depth` is the depth of the
    /// delimiter stack at the recovery point.
    fn recover(&mut self, error: ParseError, start: usize, depth: usize) -> Ast<'ast> {
        self.delims.truncate(depth);
        self.report(error.clone());
        self.synchronize();

        let pos = if self.prev_end > start {
            self.pos_from(start)
        } else {
            let at = self.start();
            mk_pos(self.file_id, at, at)
        };

        self.alloc.parse_error(error).spanned(pos)
    }

    // ---------------------------------------------------------------------------------------
    // Positions
    // ---------------------------------------------------------------------------------------

    /// The position from `start` to the end of the last consumed token.
    fn pos_from(&self, start: usize) -> TermPos {
        mk_pos(self.file_id, start, self.prev_end)
    }

    /// The span from `start` to the end of the last consumed token.
    fn span_from(&self, start: usize) -> RawSpan {
        mk_span(self.file_id, start, self.prev_end)
    }

    /// An identifier spanning from `start` to the end of the last consumed token.
    fn spanned_ident(&self, label: &str, start: usize) -> LocIdent {
        crate::identifier::Ident::new(label).spanned(self.pos_from(start))
    }

    // ---------------------------------------------------------------------------------------
    // Entry points
    // ---------------------------------------------------------------------------------------

    fn expect_eof(&mut self) -> PResult<()> {
        if self.at(TokenKind::Eof) {
            Ok(())
        } else {
            Err(self.unexpected())
        }
    }

    /// A term, which never fails: the remaining input after the term (if any) is reported as an
    /// error and ignored.
    fn parse_term(&mut self) -> PResult<Ast<'ast>> {
        let term = self.term();

        if !self.at(TokenKind::Eof) {
            let error = self.unexpected();
            self.report(error);
        }

        Ok(term)
    }

    fn parse_extended_term(&mut self) -> PResult<ExtendedTerm<Ast<'ast>>> {
        let result = self.extended_term()?;
        self.expect_eof()?;
        Ok(result)
    }

    fn parse_fixed_type(&mut self) -> PResult<Type<'ast>> {
        let typ = self.fixed_type()?;
        self.expect_eof()?;
        Ok(typ)
    }

    fn parse_static_field_path(&mut self) -> PResult<Vec<LocIdent>> {
        let path = self.static_field_path()?;
        self.expect_eof()?;
        Ok(path)
    }

    fn parse_cli_field_assignment(&mut self) -> PResult<(Vec<LocIdent>, Ast<'ast>, RawSpan)> {
        let path = self.static_field_path()?;
        self.expect(TokenKind::Equals)?;
        let start = self.start();
        let value = self.term();
        let span = self.span_from(start);
        self.expect_eof()?;

        Ok((path, value, span))
    }
}

/// Generate a parser type for an entry point, implementing [ErrorTolerantParser].
macro_rules! entry_point {
    ($(#[$attr:meta])* $name:ident, $output:ty, $method:ident) => {
        $(#[$attr])*
        #[derive(Clone, Copy, Debug, Default)]
        pub struct $name;

        impl $name {
            pub fn new() -> Self {
                $name
            }
        }

        impl<'ast> ErrorTolerantParser<'ast, $output> for $name {
            fn parse_tolerant<'input>(
                &self,
                alloc: &'ast AstAlloc,
                file_id: FileId,
                lexer: impl Iterator<Item = Result<SpannedToken<'input>, LexicalError>>,
            ) -> Result<($output, ParseErrors), ParseError> {
                let mut lexer = lexer;
                let mut parser = Parser::new(alloc, file_id, &mut lexer);
                let value = parser.$method()?;
                Ok((value, ParseErrors::new(parser.errors)))
            }

            fn parse_strict<'input>(
                &self,
                alloc: &'ast AstAlloc,
                file_id: FileId,
                lexer: impl Iterator<Item = Result<SpannedToken<'input>, LexicalError>>,
            ) -> Result<$output, ParseErrors> {
                match self.parse_tolerant(alloc, file_id, lexer) {
                    Ok((value, errors)) if errors.no_errors() => Ok(value),
                    Ok((_, errors)) => Err(errors),
                    Err(error) => Err(error.into()),
                }
            }
        }
    };
}

entry_point!(
    /// Parses a Nickel term (the content of a Nickel file).
    TermParser,
    Ast<'ast>,
    parse_term
);
entry_point!(
    /// Parses a REPL input: a term or a top-level let-binding without `in`.
    ExtendedTermParser,
    ExtendedTerm<Ast<'ast>>,
    parse_extended_term
);
entry_point!(
    /// Parses a type, fixing its type variables (see `FixTypeVars` in the `uniterm` module).
    FixedTypeParser,
    Type<'ast>,
    parse_fixed_type
);
entry_point!(
    /// Parses a field path without interpolation, such as `foo.bar."baz qux"`.
    StaticFieldPathParser,
    Vec<LocIdent>,
    parse_static_field_path
);
entry_point!(
    /// Parses a field assignment given on the command line, such as `foo.bar=1 + 1`. Returns the
    /// path, the value and the span of the value.
    CliFieldAssignmentParser,
    (Vec<LocIdent>, Ast<'ast>, RawSpan),
    parse_cli_field_assignment
);

/// The position of a lexical error.
fn lexical_error_offset(error: &LexicalError) -> usize {
    match error {
        LexicalError::UnmatchedCloseBrace(offset)
        | LexicalError::InvalidEscapeSequence(offset)
        | LexicalError::InvalidAsciiEscapeCode(offset) => *offset,
        LexicalError::InvalidUnicodeEscapeCode(range) | LexicalError::Generic(range) => range.start,
        LexicalError::StringDelimiterMismatch {
            closing_delimiter, ..
        } => closing_delimiter.start,
    }
}

/// Describe a set of expected tokens for an error message, as a list of tokens and categories
/// (such as `expression`).
fn describe_expected(mut set: TokenSet) -> Vec<String> {
    use expr::{ATOM_START, BINARY_OPERATORS, EXTENDED_IDENT, IDENT, STRING_START, TERM_START};
    use pattern::PATTERN_START;

    /// Tokens that continue an expression: application arguments, operators, field accesses and
    /// annotations.
    const CONTINUATION: TokenSet = ATOM_START.union(BINARY_OPERATORS).union(TokenSet::new(&[
        TokenKind::Dot,
        TokenKind::Pipe,
        TokenKind::Colon,
    ]));

    let mut result = Vec::new();

    if set.contains_all(TERM_START) {
        result.push("expression");
        set = set.difference(TERM_START);
    } else if set.contains_all(ATOM_START) {
        // We are right after an expression, which could have been continued in many ways. If
        // something else was expected, such as a closing delimiter or a keyword, it's more
        // informative.
        let rest = set.difference(CONTINUATION);

        if rest.is_empty() {
            result.push("expression");
        }

        set = rest;
    }

    if set.contains_all(PATTERN_START) {
        result.push("pattern");
        set = set.difference(PATTERN_START);
    }

    // `or`, `as` and `include` are identifiers for users. Metadata keywords are also valid
    // identifiers in some places, but they are an unlikely suggestion.
    if set.contains_all(IDENT) {
        result.push("identifier");
        set = set.difference(EXTENDED_IDENT);
    }

    if set.contains_all(STRING_START) {
        result.push("string");
        set = set.difference(STRING_START);
    }

    for kind in set.iter() {
        let description = kind.description();

        if !result.contains(&description) {
            result.push(description);
        }
    }

    result.into_iter().map(String::from).collect()
}
