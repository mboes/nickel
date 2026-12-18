use crate::{
    ast::{Ast, AstAlloc},
    error::{ParseError, ParseErrors},
    files::FileId,
    identifier::LocIdent,
    position::RawSpan,
};

/// The parsers for each entry point of the Nickel grammar.
pub mod grammar {
    pub use crate::parser::{
        CliFieldAssignmentParser, ExtendedTermParser, FixedTypeParser, StaticFieldPathParser,
        TermParser,
    };
}

pub mod ast;
pub mod combine;
pub mod environment;
pub mod error;
pub mod files;
pub mod identifier;
pub mod lexer;
pub mod metrics;
pub mod number;
mod parser;
pub mod position;
pub mod traverse;
pub mod typ;
pub(crate) mod uniterm;
pub mod utils;

#[cfg(test)]
mod tests;

/// Either an expression or a toplevel let declaration.
///
/// Used exclusively in the REPL to allow the defining of variables without having to specify `in`.
/// For example:
///
/// ```text
/// nickel>let foo = 1
/// nickel>foo
/// 1
/// ```
pub enum ExtendedTerm<T> {
    Term(T),
    ToplevelLet(LocIdent, T),
}

/// General interface of the various specialized Nickel parsers.
///
/// `T` is the product of the parser (a term, a type, etc.).
pub trait ErrorTolerantParser<'ast, T> {
    /// Parse a value from a lexer with the given `file_id` in an error-tolerant way. This methods
    /// can still fail for non-recoverable errors.
    fn parse_tolerant<'input>(
        &self,
        alloc: &'ast AstAlloc,
        file_id: FileId,
        lexer: impl Iterator<Item = Result<lexer::SpannedToken<'input>, error::LexicalError>>,
    ) -> Result<(T, ParseErrors), ParseError>;

    /// Parse a value from a lexer with the given `file_id`, failing at the first encountered
    /// error.
    fn parse_strict<'input>(
        &self,
        alloc: &'ast AstAlloc,
        file_id: FileId,
        lexer: impl Iterator<Item = Result<lexer::SpannedToken<'input>, error::LexicalError>>,
    ) -> Result<T, ParseErrors> {
        match self.parse_tolerant(alloc, file_id, lexer) {
            Ok((value, errors)) if errors.no_errors() => Ok(value),
            Ok((_, errors)) => Err(errors),
            Err(error) => Err(error.into()),
        }
    }
}

/// Additional capabilities for parsers that return `Asts`, offering an error-tolerant interface
/// that is actually infallible.
///
/// [ErrorTolerantParser::parse_tolerant] is fallible, because some entry points (such as types or
/// field paths) can't recover from every error. Terms are always recovered from, but in case of
/// failure, we could still produce an AST with one node spanning the full file, this node being
/// the error.
///
/// This is precisely what does [FullyErrorTolerantParser], which wraps [ErrorTolerantParser] when
/// `T` is `Ast<'ast>`.
pub trait FullyErrorTolerantParser<'ast, T> {
    /// Parse a value from a lexer with the given `file_id` in an error-tolerant way.
    ///
    /// When the parser fails without being able to produce a proper AST, we need to construct the
    /// root as the error node. Since this isn't easy to reverse-engineer the whole span of the
    /// original file from the lexer, we take it as an explicit argument.
    fn parse_fully_tolerant<'input>(
        &self,
        alloc: &'ast AstAlloc,
        file_id: FileId,
        lexer: impl Iterator<Item = Result<lexer::SpannedToken<'input>, error::LexicalError>>,
        full_span: RawSpan,
    ) -> (T, ParseErrors);
}

impl<'ast, P> FullyErrorTolerantParser<'ast, Ast<'ast>> for P
where
    P: ErrorTolerantParser<'ast, Ast<'ast>>,
{
    fn parse_fully_tolerant<'input>(
        &self,
        alloc: &'ast AstAlloc,
        file_id: FileId,
        lexer: impl Iterator<Item = Result<lexer::SpannedToken<'input>, error::LexicalError>>,
        full_span: RawSpan,
    ) -> (Ast<'ast>, ParseErrors) {
        match self.parse_tolerant(alloc, file_id, lexer) {
            Ok((ast, e)) => (ast, e),
            Err(e) => {
                let ast = alloc.parse_error(e.clone()).spanned(full_span.into());
                (ast, e.into())
            }
        }
    }
}
