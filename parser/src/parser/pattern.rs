//! Patterns.
//!
//! The pattern syntax has a few restrictions to avoid ambiguities:
//!
//! - Enum variants `'Tag <arg>` and or-patterns `p1 or p2` must be parenthesized as function
//!   arguments (`fun 'Foo 'Bar => ...` takes two arguments) and as arguments of enum variants
//!   (`'Foo ('Bar 5)`). What can be used there without parentheses is an *atomic* pattern (see
//!   `Parser::atomic_pattern`).
//! - In an or-pattern, only the last branch can have an alias.
//! - `or` is a valid identifier. `'Tag or` is parsed as the branch `'Tag` of an or-pattern if it's
//!   followed by the start of another pattern, and as the variant `'Tag` applied to `or`
//!   otherwise.
//! - The argument of an unparenthesized variant can't be `or`, `as` or `include` (besides the
//!   previous case), unless it has an alias.

use super::{
    List, PResult, Parser,
    expr::IDENT,
    tokens::{T, TokenKind as K, TokenSet},
};

use crate::{
    ast::pattern::{
        ArrayPattern, ConstantPattern, ConstantPatternData, EnumPattern, FieldPattern, OrPattern,
        Pattern, PatternData, RecordPattern, TailPattern,
    },
    identifier::LocIdent,
};

/// Tokens that start a pattern.
#[rustfmt::skip]
pub(super) const PATTERN_START: TokenSet = IDENT.union(TokenSet::new(&[
    T!['{'], T!['['], T!['('], T![_], K::RawEnumTag, K::StrEnumTagBegin, T![true], T![false],
    T![null], T![-], K::NumLiteral, T!['"'],
]));

/// Tokens that start the argument of an unparenthesized enum variant pattern, without an alias.
const ENUM_ARG_START: TokenSet =
    PATTERN_START.difference(TokenSet::new(&[T![or], T![as], T![include]]));

/// A branch of an or-pattern, or a whole pattern if there's a single branch.
struct Branch<'ast> {
    data: PatternData<'ast>,
    /// Whether the branch is an enum variant with an argument, written without parentheses.
    is_variant: bool,
    /// Whether the `or` that follows the branch has already been consumed.
    ate_or: bool,
}

impl<'input, 'ast> Parser<'input, 'ast, '_> {
    /// `[<ident> @] <branch> [or <branch>]*`: a pattern in a let-binding, a match branch, or
    /// inside another pattern.
    pub(super) fn pattern(&mut self) -> PResult<Pattern<'ast>> {
        self.aliased(|p| Ok(p.or_pattern()?.0))
    }

    /// `[<ident> @] <atomic pattern>`: a function argument.
    pub(super) fn pattern_fun(&mut self) -> PResult<Pattern<'ast>> {
        self.aliased(Self::atomic_pattern)
    }

    /// `[<ident> @] <f>`.
    fn aliased(
        &mut self,
        f: impl FnOnce(&mut Self) -> PResult<PatternData<'ast>>,
    ) -> PResult<Pattern<'ast>> {
        let start = self.start();
        let alias = self.alias()?;
        let data = f(self)?;
        let pos = self.pos_from(start);
        Ok(Pattern { alias, data, pos })
    }

    /// `<ident> @`, if present.
    fn alias(&mut self) -> PResult<Option<LocIdent>> {
        if !self.at_alias() {
            return Ok(None);
        }

        let alias = self.ident()?;
        self.bump(T![@]);
        Ok(Some(alias))
    }

    /// Whether the input starts with an alias `<ident> @`.
    fn at_alias(&mut self) -> bool {
        self.at_any(IDENT) && self.nth(1) == T![@]
    }

    /// `<branch> [or <branch>]* [or <ident> @ <branch>]`. Also returns whether the pattern must be
    /// parenthesized to be atomic: it's an or-pattern or an enum variant with an argument.
    fn or_pattern(&mut self) -> PResult<(PatternData<'ast>, bool)> {
        let start = self.start();
        let mut patterns = Vec::new();

        loop {
            let start = self.start();
            // An alias before the first branch applies to the whole pattern: see `pattern`.
            let alias = if patterns.is_empty() {
                None
            } else {
                self.alias()?
            };
            let branch = self.or_branch(alias.is_some())?;
            let pos = self.pos_from(start);
            let is_last = alias.is_some() || !(branch.ate_or || self.eat(T![or]));

            if is_last && patterns.is_empty() {
                return Ok((branch.data, branch.is_variant));
            }

            let data = branch.data;
            patterns.push(Pattern { alias, data, pos });

            if is_last {
                break;
            }
        }

        let or_pattern = OrPattern {
            patterns: self.alloc.alloc_many(patterns),
            pos: self.pos_from(start),
        };
        Ok((PatternData::Or(self.alloc.alloc(or_pattern)), true))
    }

    /// `<atomic pattern>` or `<tag> <argument>`. No other branch can follow if `is_last` is set.
    fn or_branch(&mut self, is_last: bool) -> PResult<Branch<'ast>> {
        if !self.at_any([K::RawEnumTag, K::StrEnumTagBegin]) {
            return Ok(Branch {
                data: self.atomic_pattern()?,
                is_variant: false,
                ate_or: false,
            });
        }

        let start = self.start();
        let tag = self.enum_tag()?;
        let mut arg = None;
        let mut ate_or = false;

        if self.at(T![or]) && !self.at_alias() {
            let or = self.ident()?;
            ate_or = !is_last && self.at_any(PATTERN_START);

            if !ate_or {
                arg = Some(Pattern::any(or));
            }
        } else if self.at_any(ENUM_ARG_START) || self.at_alias() {
            arg = Some(self.aliased(Self::enum_arg)?);
        }

        Ok(Branch {
            is_variant: arg.is_some(),
            // If `or` was consumed, the position of the branch includes it.
            data: self.enum_pattern(tag, arg, start),
            ate_or,
        })
    }

    /// The argument of an enum variant: an atomic pattern, except `or`, `as` and `include`.
    fn enum_arg(&mut self) -> PResult<PatternData<'ast>> {
        if self.at_any(ENUM_ARG_START) {
            self.atomic_pattern()
        } else {
            self.expecting(PATTERN_START);
            Err(self.unexpected())
        }
    }

    /// A pattern that can be used anywhere without parentheses (see the module documentation).
    fn atomic_pattern(&mut self) -> PResult<PatternData<'ast>> {
        Ok(match self.peek() {
            T!['{'] => PatternData::Record(self.alloc.alloc(self.record_pattern()?)),
            T!['['] => PatternData::Array(self.alloc.alloc(self.array_pattern()?)),
            T![true] | T![false] | T![null] | T![-] | K::NumLiteral | T!['"'] => {
                PatternData::Constant(self.alloc.alloc(self.constant_pattern()?))
            }
            T![_] => {
                self.bump(T![_]);
                PatternData::Wildcard
            }
            K::Identifier | T![or] | T![as] | T![include] => PatternData::Any(self.ident()?),
            K::RawEnumTag | K::StrEnumTagBegin => {
                let start = self.start();
                let tag = self.enum_tag()?;
                self.enum_pattern(tag, None, start)
            }
            // Parentheses are only allowed around patterns that need them.
            T!['('] => self.delimited(T!['('], T![')'], |p| match p.or_pattern()? {
                (data, true) => Ok(data),
                (_, false) => Err(p.unexpected()),
            })?,
            _ => {
                self.expecting(PATTERN_START);
                return Err(self.unexpected());
            }
        })
    }

    /// The enum pattern that started at `start`.
    fn enum_pattern(
        &self,
        tag: LocIdent,
        pattern: Option<Pattern<'ast>>,
        start: usize,
    ) -> PatternData<'ast> {
        let pos = self.pos_from(start);
        PatternData::Enum(self.alloc.alloc(EnumPattern { tag, pattern, pos }))
    }

    /// A constant pattern: a boolean, a number, a standard string or `null`.
    fn constant_pattern(&mut self) -> PResult<ConstantPattern<'ast>> {
        let start = self.start();

        let data = match self.peek() {
            T![true] | T![false] => ConstantPatternData::Bool(self.boolean()),
            T![null] => {
                self.bump(T![null]);
                ConstantPatternData::Null
            }
            T!['"'] => {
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

    /// `{ <field pattern>,* [.. [<ident>]] }`.
    fn record_pattern(&mut self) -> PResult<RecordPattern<'ast>> {
        let start = self.start();
        let (patterns, tail) = self.delimited(T!['{'], T!['}'], |p| {
            p.list_with_tail(
                List::RECORD_PATTERN_FIELDS,
                Self::field_pattern,
                Self::ellipsis,
            )
        })?;

        let pattern = RecordPattern {
            patterns: self.alloc.alloc_many(patterns),
            tail: tail.unwrap_or(TailPattern::Empty),
            pos: self.pos_from(start),
        };

        if let Err(error) = pattern.check_dup() {
            self.report_semantic(error);
        }
        Ok(pattern)
    }

    /// `.. [<ident>]`, if present.
    fn ellipsis(&mut self) -> PResult<Option<TailPattern>> {
        if !self.eat(T![..]) {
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
        let default = self.after(T![?], |p| Ok(p.term()))?;

        let pattern = if self.eat(T![=]) {
            self.pattern()?
        } else {
            Pattern::any(matched_id)
        };

        Ok(FieldPattern {
            matched_id,
            annotation,
            default,
            pattern,
            pos: self.pos_from(start),
        })
    }

    /// `[ <pattern>,* [.. [<ident>]] ]`.
    fn array_pattern(&mut self) -> PResult<ArrayPattern<'ast>> {
        let start = self.start();
        let (patterns, tail) = self.delimited(T!['['], T![']'], |p| {
            p.list_with_tail(List::ARRAY_PATTERN_ELEMENTS, Self::pattern, Self::ellipsis)
        })?;

        Ok(ArrayPattern {
            patterns: self.alloc.alloc_many(patterns),
            tail: tail.unwrap_or(TailPattern::Empty),
            pos: self.pos_from(start),
        })
    }
}
