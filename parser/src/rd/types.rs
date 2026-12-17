//! Types: `forall`, type atoms (builtin types, enum types, dictionaries and wildcards).

use super::{PResult, Parser, expr::ATOM_START, tokens::TokenKind as K};

use crate::{
    ast::typ::{EnumRow, EnumRows, Type, TypeUnr},
    typ::{DictTypeFlavour, EnumRowsF, TypeF, VarKind},
    uniterm::FixTypeVars,
};

impl<'input, 'ast> Parser<'input, 'ast, '_> {
    /// A type: an infix expression or a `forall`. A type can't have annotations at the top-level
    /// (otherwise `x | a | b` would be ambiguous), nor be a let-binding, a function, etc.
    pub(super) fn typ(&mut self) -> PResult<Type<'ast>> {
        let start = self.start();

        if self.at(K::Forall) {
            let typ = self.forall()?;
            Ok(Type {
                typ,
                pos: self.pos_from(start),
            })
        } else {
            let ut = self.infix_expr()?;
            self.to_type(ut, start)
        }
    }

    /// A type whose type variables have been fixed (see [FixTypeVars::fix_type_vars]).
    pub(super) fn fixed_type(&mut self) -> PResult<Type<'ast>> {
        let start = self.start();
        let typ = self.typ()?;
        typ.fix_type_vars(self.alloc, self.span_from(start))
    }

    /// `forall <ident>+ . <type>`.
    pub(super) fn forall(&mut self) -> PResult<TypeUnr<'ast>> {
        self.expect(K::Forall)?;
        let mut vars = vec![self.ident()?];

        while !self.at(K::Dot) {
            vars.push(self.ident()?);
        }

        self.bump();
        let body = self.typ()?;

        Ok(vars
            .into_iter()
            .rev()
            .fold(body, |acc, var| {
                let pos = acc.pos;

                Type {
                    typ: TypeF::Forall {
                        var,
                        // The variable kind will be determined during the `fix_type_vars` phase.
                        // For now, we put an arbitrary one (which is also the default one for
                        // unused type variables)
                        var_kind: VarKind::Type,
                        body: self.alloc.alloc(acc),
                    },
                    pos,
                }
            })
            .typ)
    }

    /// A type atom: a builtin type, an enum type, a dictionary type or a wildcard.
    pub(super) fn type_atom(&mut self) -> PResult<TypeUnr<'ast>> {
        let typ = match self.peek() {
            K::Dyn => TypeF::Dyn,
            K::NumberType => TypeF::Number,
            K::BoolType => TypeF::Bool,
            K::StringType => TypeF::String,
            K::EnumOpen => return self.enum_type(),
            K::LBrace => {
                self.bump();
                self.expect(K::Underscore)?;

                if self.eat(K::Colon) {
                    let type_fields = self.typ()?;
                    self.expect(K::RBrace)?;

                    return Ok(TypeF::Dict {
                        type_fields: self.alloc.alloc(type_fields),
                        flavour: DictTypeFlavour::Type,
                    });
                }

                self.expect(K::Pipe)?;
                // Dictionary contracts aren't really types, but we treat them as types at least
                // syntactically. We use a fixed type, to prevent dictionary contracts from
                // capturing type variables that could be in scope: for example, we want
                // `forall a. {_ | a}` to fail (see https://github.com/tweag/nickel/issues/1228).
                let type_fields = self.fixed_type()?;
                self.expect(K::RBrace)?;

                return Ok(TypeF::Dict {
                    type_fields: self.alloc.alloc(type_fields),
                    flavour: DictTypeFlavour::Contract,
                });
            }
            K::Underscore => {
                let id = self.next_wildcard_id;
                self.next_wildcard_id += 1;
                TypeF::Wildcard(id)
            }
            _ => return Err(self.unexpected()),
        };

        self.bump();
        Ok(typ)
    }

    /// `[| <tag> [<atom>], ... [; <tail>] |]`.
    fn enum_type(&mut self) -> PResult<TypeUnr<'ast>> {
        self.expect(K::EnumOpen)?;
        let mut rows = Vec::new();

        while !self.at(K::EnumClose) && !self.at(K::Semicolon) {
            let id = self.enum_tag()?;
            let typ = if self.at_any(ATOM_START) {
                let start = self.start();
                let atom = self.atom()?;
                Some(self.alloc.alloc(self.to_type(atom, start)?) as &_)
            } else {
                None
            };

            rows.push(EnumRow { id, typ });

            if !self.eat(K::Comma) {
                break;
            }
        }

        let tail = if self.eat(K::Semicolon) {
            Some(self.ident()?)
        } else {
            None
        };

        self.expect(K::EnumClose)?;

        let rows = rows.into_iter().rev().fold(
            match tail {
                Some(id) => EnumRowsF::TailVar(id),
                None => EnumRowsF::Empty,
            },
            |erows, row| EnumRowsF::Extend {
                row,
                tail: self.alloc.enum_rows(erows),
            },
        );

        Ok(TypeF::Enum(EnumRows(rows)))
    }
}
