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
                Some(Err(error)) => {
                    self.lexer_done = true;
                    self.lookahead.push_back(Lexeme {
                        kind: TokenKind::LexError,
                        start: self.prev_end,
                        end: self.prev_end,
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

    fn at(&mut self, kind: TokenKind) -> bool {
        self.peek() == kind
    }

    fn at_any(&mut self, set: TokenSet) -> bool {
        let kind = self.peek();
        set.contains(kind)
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

    /// The error for an unexpected current token.
    fn unexpected(&mut self) -> ParseError {
        self.fill(0);

        match self.lookahead.front() {
            None => ParseError::UnexpectedEOF(self.file_id, Vec::new()),
            Some(Lexeme {
                token: Err(error), ..
            }) => ParseError::from_lexical(error.clone(), self.file_id),
            Some(lexeme) => ParseError::UnexpectedToken(
                mk_span(self.file_id, lexeme.start, lexeme.end),
                Vec::new(),
            ),
        }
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

    fn parse_term(&mut self) -> PResult<Ast<'ast>> {
        let term = self.term()?;
        self.expect_eof()?;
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
        let value = self.term()?;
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
                parser.$method().map(|value| (value, ParseErrors::default()))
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
