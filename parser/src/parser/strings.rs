//! Strings, static strings and enum tags.

use std::iter;

use super::{
    PResult, Parser, Progress,
    tokens::{T, TokenKind as K},
};

use crate::{
    ast::{Ast, Node, StringChunk, builder},
    identifier::LocIdent,
    lexer::{MultiStringToken, NormalToken, StringToken, Token},
    utils::strip_indent,
};

impl<'input, 'ast> Parser<'input, 'ast, '_> {
    /// A string, possibly with interpolation: a standard string `"..."`, a multiline string
    /// `m%"..."%` or a symbolic string `<prefix>-s%"..."%`. Symbolic strings are desugared to a
    /// record.
    pub(super) fn string_chunks(&mut self) -> PResult<Node<'ast>> {
        let standard = self.at(T!['"']);
        let symbolic_prefix = match self.peek() {
            T!['"'] | K::MultiStringStart => {
                self.bump_any();
                None
            }
            K::SymbolicStringStart => match self.bump(K::SymbolicStringStart) {
                Token::Normal(NormalToken::SymbolicStringStart(start)) => Some(start.prefix),
                _ => unreachable!(),
            },
            _ => return Err(self.unexpected()),
        };
        let end = if standard { T!['"'] } else { K::MultiStrEnd };

        let mut chunks: Vec<StringChunk<Ast<'ast>>> = Vec::new();
        let mut progress = Progress::default();

        while !self.eat(end) {
            progress.check(self);

            match self.peek() {
                K::StrLiteral | K::MultiStrLiteral | K::StrEscapedChar => {
                    chunks.push(StringChunk::Literal(self.chunk_literal()));
                }
                // test_err recover_interpolation
                // "a %{ 1 + } b"
                K::StrInterpolation | K::MultiStrInterpolation => {
                    self.bump_any();
                    chunks.push(StringChunk::Expr(self.term_until(T!['}']), 0));
                }
                _ => return Err(self.unexpected()),
            }
        }

        if !standard {
            strip_indent(&mut chunks);
        }

        match symbolic_prefix {
            Some(prefix) => Ok(self.symbolic_string(prefix, chunks)),
            None => Ok(self.alloc.string_chunks(chunks)),
        }
    }

    /// Symbolic strings aren't strings: the chunks are reified to a Nickel array and wrapped in a
    /// record instead.
    fn symbolic_string(&self, prefix: &str, chunks: Vec<StringChunk<Ast<'ast>>>) -> Node<'ast> {
        let terms = chunks.into_iter().map(|chunk| match chunk {
            StringChunk::Literal(_) => self.alloc.string_chunks(iter::once(chunk)).into(),
            StringChunk::Expr(e, _) => e,
        });

        builder::Record::new()
            .field("tag")
            .value(self.alloc, builder::enum_tag("SymbolicString"))
            .field("prefix")
            .value(self.alloc, builder::enum_tag(prefix))
            .field("fragments")
            .value(self.alloc, self.alloc.array(terms))
            .build(self.alloc)
            .node
    }

    /// Consecutive literal parts of a string (literals and escaped characters), fused.
    fn chunk_literal(&mut self) -> String {
        let mut literal = String::new();

        while matches!(
            self.peek(),
            K::StrLiteral | K::MultiStrLiteral | K::StrEscapedChar
        ) {
            match self.bump_any() {
                Token::Str(StringToken::Literal(s))
                | Token::MultiStr(MultiStringToken::Literal(s)) => literal.push_str(&s),
                Token::Str(StringToken::EscapedChar(c)) => literal.push(c),
                _ => unreachable!(),
            }
        }

        literal
    }

    /// A standard string without interpolation, `"..."`.
    pub(super) fn standard_static_string(&mut self) -> PResult<String> {
        self.expect(T!['"'])?;
        let literal = self.chunk_literal();
        self.expect(T!['"'])?;
        Ok(literal)
    }

    /// A standard or multiline string without interpolation.
    pub(super) fn static_string(&mut self) -> PResult<String> {
        if self.at(T!['"']) {
            return self.standard_static_string();
        }

        self.expect(K::MultiStringStart)?;
        let literal = self.chunk_literal();
        self.expect(K::MultiStrEnd)?;

        let mut chunks = vec![StringChunk::<Ast<'ast>>::Literal(literal)];
        strip_indent(&mut chunks);

        match chunks.pop() {
            Some(StringChunk::Literal(s)) => Ok(s),
            _ => unreachable!("strip_indent preserves the shape of the chunks"),
        }
    }

    /// An enum tag, either raw (`'foo`) or quoted (`'"foo bar"`). Enum tags don't have a position.
    pub(super) fn enum_tag(&mut self) -> PResult<LocIdent> {
        match self.peek() {
            K::RawEnumTag => match self.bump(K::RawEnumTag) {
                Token::Normal(NormalToken::RawEnumTag(tag)) => Ok(tag.into()),
                _ => unreachable!(),
            },
            K::StrEnumTagBegin => {
                self.bump(K::StrEnumTagBegin);
                let literal = self.chunk_literal();
                self.expect(T!['"'])?;
                Ok(literal.into())
            }
            _ => {
                self.expecting([K::RawEnumTag, K::StrEnumTagBegin].into());
                Err(self.unexpected())
            }
        }
    }
}
