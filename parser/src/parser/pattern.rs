//! Patterns.
//!
//! The pattern syntax has a few restrictions to avoid ambiguities, which depend on where a pattern
//! occurs (see [Ctx]):
//!
//! - Enum variant patterns `'Tag <arg>` must be parenthesized as function arguments (`fun 'Foo
//!   'Bar => ...` takes two arguments) and as arguments of enum variants (`'Foo ('Bar 5)`).
//! - Or-patterns `p1 or p2` must be parenthesized in the same positions. Moreover, the branches of
//!   an or-pattern can't have an alias, nor be an unparenthesized variant `'Tag or` (which would
//!   be ambiguous with the branch `'Tag` followed by `or`), but the last branch can.
//! - `or` is a valid identifier. `'Tag or` is parsed as the branch `'Tag` of an or-pattern if it's
//!   followed by the start of another pattern, and as the variant `'Tag` applied to `or`
//!   otherwise.
//! - The argument of an unparenthesized variant must be a plain identifier pattern (not `or`, `as`
//!   or `include`), unless it has an alias.

use super::{
    PResult, Parser,
    expr::IDENT,
    tokens::{TokenKind as K, TokenSet},
};

use crate::{
    ast::{
        Ast,
        pattern::{
            ArrayPattern, ConstantPattern, ConstantPatternData, EnumPattern, FieldPattern,
            OrPattern, Pattern, PatternData, RecordPattern, TailPattern,
        },
    },
    identifier::LocIdent,
};

/// The context in which a pattern is parsed, which determines which forms are allowed without
/// parentheses.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ctx {
    /// A pattern in a let-binding, a match branch, a record field or an array element.
    General,
    /// A function argument.
    Fun,
    /// The argument of an enum variant pattern.
    EnumArg,
    /// The inside of parentheses: an enum variant or an or-pattern.
    Parens,
    /// A branch of an or-pattern (except the first one), which may turn out to be the last one.
    OrBranch,
    /// The last branch of an or-pattern, when it has an alias.
    LastBranch,
}

impl Ctx {
    /// Whether an enum variant may appear without parentheses.
    fn unparenthesized_variant(self) -> bool {
        !matches!(self, Ctx::Fun | Ctx::EnumArg)
    }

    /// Whether an unparenthesized or-pattern may start (or continue) here.
    fn unparenthesized_or(self) -> bool {
        matches!(self, Ctx::General | Ctx::Parens | Ctx::OrBranch)
    }
}

/// Tokens that start a pattern.
pub(super) const PATTERN_START: TokenSet = IDENT.union(TokenSet::new(&[
    K::LBrace,
    K::LBracket,
    K::LParen,
    K::Underscore,
    K::RawEnumTag,
    K::StrEnumTagBegin,
    K::True,
    K::False,
    K::Null,
    K::Minus,
    K::NumLiteral,
    K::DoubleQuote,
]));

/// Tokens that start the argument of an unparenthesized enum variant pattern, without an alias.
const ENUM_ARG_START: TokenSet = TokenSet::new(&[
    K::Identifier,
    K::LBrace,
    K::LBracket,
    K::LParen,
    K::Underscore,
    K::RawEnumTag,
    K::StrEnumTagBegin,
    K::True,
    K::False,
    K::Null,
    K::Minus,
    K::NumLiteral,
    K::DoubleQuote,
]);

/// The data of a pattern, together with what we need to know to decide how it combines with what
/// follows.
enum Element<'ast> {
    /// A pattern.
    Data {
        data: PatternData<'ast>,
        /// Whether the pattern is an enum variant written without parentheses.
        unparenthesized_variant: bool,
    },
    /// An or-pattern branch `'Tag or`, where `or` has been consumed and isn't an argument but
    /// the separator. Its position includes `or`.
    TagBranch(Pattern<'ast>),
}

impl<'input, 'ast> Parser<'input, 'ast, '_> {
    /// A pattern in a let-binding, a match branch, or a record field.
    pub(super) fn pattern(&mut self) -> PResult<Pattern<'ast>> {
        self.pattern_in(Ctx::General)
    }

    /// A function argument pattern.
    pub(super) fn pattern_fun(&mut self) -> PResult<Pattern<'ast>> {
        self.pattern_in(Ctx::Fun)
    }

    /// `[<ident> @] <data>`.
    fn pattern_in(&mut self, ctx: Ctx) -> PResult<Pattern<'ast>> {
        let start = self.start();
        let alias = self.alias()?;
        let (data, _) = self.pattern_data(ctx)?;

        Ok(Pattern {
            alias,
            data,
            pos: self.pos_from(start),
        })
    }

    /// `<ident> @`, if present.
    fn alias(&mut self) -> PResult<Option<LocIdent>> {
        if self.at_any(IDENT) && self.nth(1) == K::At {
            let alias = self.ident()?;
            self.bump();
            Ok(Some(alias))
        } else {
            Ok(None)
        }
    }

    /// The data of a pattern, which can be an or-pattern if the context allows it. Also returns
    /// whether the pattern is an enum variant or an or-pattern written without parentheses.
    fn pattern_data(&mut self, ctx: Ctx) -> PResult<(PatternData<'ast>, bool)> {
        let start = self.start();

        let first = match self.element(ctx)? {
            Element::Data {
                data,
                unparenthesized_variant,
            } if !(ctx.unparenthesized_or() && self.at(K::Or)) => {
                return Ok((data, unparenthesized_variant));
            }
            Element::Data { data, .. } => {
                let pattern = Pattern {
                    alias: None,
                    data,
                    pos: self.pos_from(start),
                };
                self.bump();
                pattern
            }
            Element::TagBranch(pattern) => pattern,
        };

        let or_pattern = self.or_pattern(start, first)?;
        Ok((PatternData::Or(self.alloc.alloc(or_pattern)), true))
    }

    /// The rest of an or-pattern, once the first branch and the following `or` are consumed.
    fn or_pattern(&mut self, start: usize, first: Pattern<'ast>) -> PResult<OrPattern<'ast>> {
        let mut branches = vec![first];

        loop {
            let branch_start = self.start();

            // A branch with an alias must be the last one.
            if let Some(alias) = self.alias()? {
                let (data, _) = self.pattern_data(Ctx::LastBranch)?;
                branches.push(Pattern {
                    alias: Some(alias),
                    data,
                    pos: self.pos_from(branch_start),
                });
                break;
            }

            match self.element(Ctx::OrBranch)? {
                Element::TagBranch(pattern) => branches.push(pattern),
                Element::Data { data, .. } => {
                    branches.push(Pattern {
                        alias: None,
                        data,
                        pos: self.pos_from(branch_start),
                    });

                    if !self.eat(K::Or) {
                        break;
                    }
                }
            }
        }

        Ok(OrPattern {
            patterns: self.alloc.alloc_many(branches),
            pos: self.pos_from(start),
        })
    }

    /// A single pattern element (without alias), which is not an unparenthesized or-pattern.
    fn element(&mut self, ctx: Ctx) -> PResult<Element<'ast>> {
        let data = match self.peek() {
            K::LBrace => PatternData::Record(self.alloc.alloc(self.record_pattern()?)),
            K::LBracket => PatternData::Array(self.alloc.alloc(self.array_pattern()?)),
            K::True | K::False | K::Null | K::Minus | K::NumLiteral | K::DoubleQuote => {
                PatternData::Constant(self.alloc.alloc(self.constant_pattern()?))
            }
            K::Underscore => {
                self.bump();
                PatternData::Wildcard
            }
            K::Identifier => PatternData::Any(self.ident()?),
            K::Or | K::As | K::Include if ctx != Ctx::EnumArg => PatternData::Any(self.ident()?),
            K::RawEnumTag | K::StrEnumTagBegin => return self.enum_element(ctx),
            K::LParen => {
                self.bump();
                self.open(K::RParen);
                // Only or-patterns and enum variants written without parentheses are allowed inside
                // parentheses.
                let (data, true) = self.pattern_data(Ctx::Parens)? else {
                    return Err(self.unexpected());
                };
                self.close(K::RParen);
                data
            }
            _ => {
                self.expecting(PATTERN_START);
                return Err(self.unexpected());
            }
        };

        Ok(Element::Data {
            data,
            unparenthesized_variant: false,
        })
    }

    /// An enum tag or an enum variant pattern.
    fn enum_element(&mut self, ctx: Ctx) -> PResult<Element<'ast>> {
        let start = self.start();
        let tag = self.enum_tag()?;

        let enum_pattern = |parser: &mut Self, pattern: Option<Pattern<'ast>>| {
            PatternData::Enum(parser.alloc.alloc(EnumPattern {
                tag,
                pattern,
                pos: parser.pos_from(start),
            }))
        };

        if !ctx.unparenthesized_variant() {
            return Ok(Element::Data {
                data: enum_pattern(self, None),
                unparenthesized_variant: false,
            });
        }

        let arg = if self.at(K::Or) && self.nth(1) != K::At {
            let or_start = self.start();
            let or = self.ident()?;

            if ctx.unparenthesized_or() && self.at_any(PATTERN_START) {
                // `'Tag or <pattern>`: the branch `'Tag` of an or-pattern.
                let pos = self.pos_from(start);

                return Ok(Element::TagBranch(Pattern {
                    alias: None,
                    data: PatternData::Enum(self.alloc.alloc(EnumPattern {
                        tag,
                        pattern: None,
                        pos,
                    })),
                    pos,
                }));
            }

            // `'Tag or`: the variant `'Tag` applied to the pattern `or`.
            Some(Pattern {
                alias: None,
                data: PatternData::Any(or),
                pos: self.pos_from(or_start),
            })
        } else if self.at_any(ENUM_ARG_START) || (self.at_any(IDENT) && self.nth(1) == K::At) {
            Some(self.pattern_in(Ctx::EnumArg)?)
        } else {
            None
        };

        let unparenthesized_variant = arg.is_some();
        let data = enum_pattern(self, arg);

        Ok(Element::Data {
            data,
            unparenthesized_variant,
        })
    }

    /// A constant pattern: a boolean, a number, a standard string or `null`.
    fn constant_pattern(&mut self) -> PResult<ConstantPattern<'ast>> {
        let start = self.start();

        let data = match self.peek() {
            K::True => {
                self.bump();
                ConstantPatternData::Bool(true)
            }
            K::False => {
                self.bump();
                ConstantPatternData::Bool(false)
            }
            K::Null => {
                self.bump();
                ConstantPatternData::Null
            }
            K::DoubleQuote => {
                let s = self.standard_static_string()?;
                ConstantPatternData::String(self.alloc.alloc_str(&s))
            }
            _ => {
                let n = self.signed_number()?;
                ConstantPatternData::Number(self.alloc.alloc_number(n))
            }
        };

        Ok(ConstantPattern {
            data,
            pos: self.pos_from(start),
        })
    }

    /// `{ <field pattern>, ..., [.. [<ident>]] }`.
    fn record_pattern(&mut self) -> PResult<RecordPattern<'ast>> {
        let start = self.start();
        self.expect(K::LBrace)?;
        self.open(K::RBrace);

        let mut patterns = Vec::new();
        let mut tail = TailPattern::Empty;

        while !self.at(K::RBrace) {
            if let Some(ellipsis) = self.ellipsis()? {
                tail = ellipsis;
                break;
            }

            patterns.push(self.field_pattern()?);

            if !self.eat(K::Comma) {
                break;
            }
        }

        self.close(K::RBrace);

        let pattern = RecordPattern {
            patterns: self.alloc.alloc_many(patterns),
            tail,
            pos: self.pos_from(start),
        };

        if let Err(error) = pattern.check_dup() {
            self.report_semantic(error);
        }
        Ok(pattern)
    }

    /// `.. [<ident>]`, if present.
    fn ellipsis(&mut self) -> PResult<Option<TailPattern>> {
        if !self.eat(K::Ellipsis) {
            return Ok(None);
        }

        if self.at_any(IDENT) {
            Ok(Some(TailPattern::Capture(self.ident()?)))
        } else {
            Ok(Some(TailPattern::Open))
        }
    }

    /// `<ident> [<annotations>] [? <default>] [= <pattern>]`.
    fn field_pattern(&mut self) -> PResult<FieldPattern<'ast>> {
        let start = self.start();
        let matched_id = self.ident()?;
        let annotation = self.annot()?.unwrap_or_default();
        let default: Option<Ast<'ast>> = if self.eat(K::QuestionMark) {
            Some(self.term())
        } else {
            None
        };

        let pattern = if self.eat(K::Equals) {
            self.pattern()?
        } else {
            Pattern {
                data: PatternData::Any(matched_id),
                pos: matched_id.pos,
                alias: None,
            }
        };

        Ok(FieldPattern {
            matched_id,
            annotation,
            default,
            pattern,
            pos: self.pos_from(start),
        })
    }

    /// `[ <pattern>, ..., [.. [<ident>]] ]`.
    fn array_pattern(&mut self) -> PResult<ArrayPattern<'ast>> {
        let start = self.start();
        self.expect(K::LBracket)?;
        self.open(K::RBracket);

        let mut patterns = Vec::new();
        let mut tail = TailPattern::Empty;

        while !self.at(K::RBracket) {
            if let Some(ellipsis) = self.ellipsis()? {
                tail = ellipsis;
                break;
            }

            patterns.push(self.pattern()?);

            if !self.eat(K::Comma) {
                break;
            }
        }

        self.close(K::RBracket);

        Ok(ArrayPattern {
            patterns: self.alloc.alloc_many(patterns),
            tail,
            pos: self.pos_from(start),
        })
    }
}
