//! Strings, static strings and enum tags.

use std::iter;

use super::{
    PResult, Parser,
    tokens::{TokenKind as K, TokenSet},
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
        let standard = self.at(K::DoubleQuote);
        let symbolic_prefix = match self.peek() {
            K::DoubleQuote | K::MultiStringStart => {
                self.bump();
                None
            }
            K::SymbolicStringStart => match self.bump() {
                Token::Normal(NormalToken::SymbolicStringStart(start)) => Some(start.prefix),
                _ => unreachable!(),
            },
            _ => return Err(self.unexpected()),
        };

        let mut chunks: Vec<StringChunk<Ast<'ast>>> = Vec::new();

        loop {
            match self.peek() {
                K::StrLiteral | K::MultiStrLiteral | K::StrEscapedChar => {
                    let literal = self.chunk_literal();
                    chunks.push(StringChunk::Literal(literal));
                }
                // test_err recover_interpolation
                // "a %{ 1 + } b"
                K::StrInterpolation | K::MultiStrInterpolation => {
                    self.bump();
                    self.open(K::RBrace);
                    let term = self.term();
                    self.close(K::RBrace);
                    chunks.push(StringChunk::Expr(term, 0));
                }
                K::DoubleQuote if standard => {
                    self.bump();
                    break;
                }
                K::MultiStrEnd if !standard => {
                    self.bump();
                    break;
                }
                _ => {
                    self.expecting(TokenSet::new(&[if standard {
                        K::DoubleQuote
                    } else {
                        K::MultiStrEnd
                    }]));
                    return Err(self.unexpected());
                }
            }
        }

        if !standard {
            strip_indent(&mut chunks);
        }

        // Symbolic strings aren't strings: the chunks are reified to a Nickel array and wrapped in
        // a record instead.
        if let Some(prefix) = symbolic_prefix {
            let terms = chunks.into_iter().map(|chunk| match chunk {
                StringChunk::Literal(_) => self.alloc.string_chunks(iter::once(chunk)).into(),
                StringChunk::Expr(e, _) => e,
            });

            Ok(builder::Record::new()
                .field("tag")
                .value(self.alloc, builder::enum_tag("SymbolicString"))
                .field("prefix")
                .value(self.alloc, builder::enum_tag(prefix))
                .field("fragments")
                .value(self.alloc, self.alloc.array(terms))
                .build(self.alloc)
                .node)
        } else {
            Ok(self.alloc.string_chunks(chunks))
        }
    }

    /// Consecutive literal parts of a string (literals and escaped characters), fused.
    fn chunk_literal(&mut self) -> String {
        let mut literal = String::new();

        loop {
            match self.peek() {
                K::StrLiteral | K::MultiStrLiteral | K::StrEscapedChar => match self.bump() {
                    Token::Str(StringToken::Literal(s))
                    | Token::MultiStr(MultiStringToken::Literal(s)) => literal.push_str(&s),
                    Token::Str(StringToken::EscapedChar(c)) => literal.push(c),
                    _ => unreachable!(),
                },
                _ => return literal,
            }
        }
    }

    /// A standard string without interpolation, `"..."`.
    pub(super) fn standard_static_string(&mut self) -> PResult<String> {
        self.expect(K::DoubleQuote)?;
        let literal = self.chunk_literal();
        self.expect(K::DoubleQuote)?;
        Ok(literal)
    }

    /// A standard or multiline string without interpolation.
    pub(super) fn static_string(&mut self) -> PResult<String> {
        if self.at(K::DoubleQuote) {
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
            K::RawEnumTag => match self.bump() {
                Token::Normal(NormalToken::RawEnumTag(tag)) => Ok(tag.into()),
                _ => unreachable!(),
            },
            K::StrEnumTagBegin => {
                self.bump();
                let literal = self.chunk_literal();
                self.expect(K::DoubleQuote)?;
                Ok(literal.into())
            }
            _ => {
                self.expecting(TokenSet::new(&[K::RawEnumTag, K::StrEnumTagBegin]));
                Err(self.unexpected())
            }
        }
    }
}
