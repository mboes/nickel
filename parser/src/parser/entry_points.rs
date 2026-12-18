//! The entry points of the grammar: the parsers that are public.

use super::{
    PResult, Parser,
    tokens::{T, TokenKind},
};

use crate::{
    ErrorTolerantParser, ExtendedTerm,
    ast::{Ast, AstAlloc, typ::Type},
    error::{LexicalError, ParseError, ParseErrors},
    files::FileId,
    identifier::LocIdent,
    lexer::SpannedToken,
    position::RawSpan,
};

/// Parses a Nickel term (the content of a Nickel file).
#[derive(Clone, Copy, Debug, Default)]
pub struct TermParser;

/// Parses a REPL input: a term or a top-level let-binding without `in`.
#[derive(Clone, Copy, Debug, Default)]
pub struct ExtendedTermParser;

/// Parses a type, fixing its type variables (see `FixTypeVars` in the `uniterm` module).
#[derive(Clone, Copy, Debug, Default)]
pub struct FixedTypeParser;

/// Parses a field path without interpolation, such as `foo.bar."baz qux"`.
#[derive(Clone, Copy, Debug, Default)]
pub struct StaticFieldPathParser;

/// Parses a field assignment given on the command line, such as `foo.bar=1 + 1`. Returns the
/// path, the value and the span of the value.
#[derive(Clone, Copy, Debug, Default)]
pub struct CliFieldAssignmentParser;

/// What an entry point parses. This provides the implementation of [ErrorTolerantParser].
trait EntryPoint<'ast, T> {
    fn parse(p: &mut Parser<'_, 'ast, '_>) -> PResult<T>;
}

impl<'ast, T, P: EntryPoint<'ast, T>> ErrorTolerantParser<'ast, T> for P {
    fn parse_tolerant<'input>(
        &self,
        alloc: &'ast AstAlloc,
        file_id: FileId,
        mut lexer: impl Iterator<Item = Result<SpannedToken<'input>, LexicalError>>,
    ) -> Result<(T, ParseErrors), ParseError> {
        let mut parser = Parser::new(alloc, file_id, &mut lexer);
        let value = P::parse(&mut parser)?;
        Ok((value, ParseErrors::new(parser.errors)))
    }
}

impl TermParser {
    pub fn new() -> Self {
        TermParser
    }
}

impl<'ast> EntryPoint<'ast, Ast<'ast>> for TermParser {
    /// This never fails: the remaining input after the term (if any) is reported as an error and
    /// ignored.
    fn parse(p: &mut Parser<'_, 'ast, '_>) -> PResult<Ast<'ast>> {
        let term = p.term();

        if !p.at(TokenKind::Eof) {
            p.report_unexpected();
        }

        Ok(term)
    }
}

impl ExtendedTermParser {
    pub fn new() -> Self {
        ExtendedTermParser
    }
}

impl<'ast> EntryPoint<'ast, ExtendedTerm<Ast<'ast>>> for ExtendedTermParser {
    fn parse(p: &mut Parser<'_, 'ast, '_>) -> PResult<ExtendedTerm<Ast<'ast>>> {
        let term = p.extended_term();
        p.expect_eof()?;
        Ok(term)
    }
}

impl FixedTypeParser {
    pub fn new() -> Self {
        FixedTypeParser
    }
}

impl<'ast> EntryPoint<'ast, Type<'ast>> for FixedTypeParser {
    fn parse(p: &mut Parser<'_, 'ast, '_>) -> PResult<Type<'ast>> {
        let typ = p.fixed_type()?;
        p.expect_eof()?;
        Ok(typ)
    }
}

impl StaticFieldPathParser {
    pub fn new() -> Self {
        StaticFieldPathParser
    }
}

impl<'ast> EntryPoint<'ast, Vec<LocIdent>> for StaticFieldPathParser {
    fn parse(p: &mut Parser<'_, 'ast, '_>) -> PResult<Vec<LocIdent>> {
        let path = p.static_field_path()?;
        p.expect_eof()?;
        Ok(path)
    }
}

impl CliFieldAssignmentParser {
    pub fn new() -> Self {
        CliFieldAssignmentParser
    }
}

impl<'ast> EntryPoint<'ast, (Vec<LocIdent>, Ast<'ast>, RawSpan)> for CliFieldAssignmentParser {
    /// `static_field_path "=" term`
    fn parse(p: &mut Parser<'_, 'ast, '_>) -> PResult<(Vec<LocIdent>, Ast<'ast>, RawSpan)> {
        let path = p.static_field_path()?;
        p.expect(T![=])?;
        let start = p.start();
        let value = p.term();
        let span = p.span_from(start);
        p.expect_eof()?;
        Ok((path, value, span))
    }
}

impl Parser<'_, '_, '_> {
    /// Check that the whole input was parsed.
    fn expect_eof(&mut self) -> PResult<()> {
        if self.at(TokenKind::Eof) {
            Ok(())
        } else {
            Err(self.unexpected())
        }
    }
}
