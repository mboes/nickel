//! Types: `forall`, type atoms (builtin types, enum types, dictionaries and wildcards).

use super::{List, PResult, Parser, expr::ATOM_START, tokens::T};

use crate::{
    ast::{
        AstAlloc,
        typ::{EnumRow, EnumRows, Type, TypeUnr},
    },
    identifier::LocIdent,
    typ::{DictTypeFlavour, EnumRowsF, TypeF, VarKind},
    uniterm::FixTypeVars,
};

impl<'input, 'ast> Parser<'input, 'ast, '_> {
    /// A type: an infix expression or a `forall`. A type can't have annotations at the top-level
    /// (otherwise `x | a | b` would be ambiguous), nor be a let-binding, a function, etc.
    pub(super) fn typ(&mut self) -> PResult<Type<'ast>> {
        if self.at(T![forall]) {
            self.spanned_type(Self::forall)
        } else {
            self.as_type(Self::infix_expr)
        }
    }

    /// A type whose type variables have been fixed (see [FixTypeVars::fix_type_vars]).
    pub(super) fn fixed_type(&mut self) -> PResult<Type<'ast>> {
        let start = self.start();
        let typ = self.typ()?;
        let span = self.span_from(start);

        // On error, we report the error and keep the type as it is.
        Ok(typ
            .clone()
            .fix_type_vars(self.alloc, span)
            .unwrap_or_else(|error| {
                self.report_semantic(error);
                typ
            }))
    }

    /// `forall <ident>+ . <type>`.
    pub(super) fn forall(&mut self) -> PResult<TypeUnr<'ast>> {
        self.bump(T![forall]);
        let mut vars = vec![self.ident()?];

        while !self.eat(T![.]) {
            vars.push(self.ident()?);
        }

        let body = self.typ()?;
        Ok(mk_forall(self.alloc, vars, body))
    }

    /// A type atom: `Dyn`, `Number`, `Bool`, `String`, `_`, an enum type or a dictionary type.
    pub(super) fn type_atom(&mut self) -> PResult<TypeUnr<'ast>> {
        let typ = match self.peek() {
            T![Dyn] => TypeF::Dyn,
            T![Number] => TypeF::Number,
            T![Bool] => TypeF::Bool,
            T![String] => TypeF::String,
            T![_] => {
                let id = self.next_wildcard_id;
                self.next_wildcard_id += 1;
                TypeF::Wildcard(id)
            }
            T!["[|"] => return self.enum_type(),
            T!['{'] => return self.dict_type(),
            _ => return Err(self.unexpected()),
        };

        self.bump_any();
        Ok(typ)
    }

    /// `Array <atom>`.
    pub(super) fn array_type(&mut self) -> PResult<TypeUnr<'ast>> {
        self.bump(T![Array]);
        let elt = self.as_type(Self::atom)?;
        Ok(TypeF::Array(self.alloc.alloc(elt)))
    }

    /// `{ _ : <type> }` or `{ _ | <fixed type> }`.
    fn dict_type(&mut self) -> PResult<TypeUnr<'ast>> {
        self.delimited(T!['{'], T!['}'], |p| {
            p.expect(T![_])?;

            let (type_fields, flavour) = if p.eat(T![:]) {
                (p.typ()?, DictTypeFlavour::Type)
            } else {
                p.expect(T![|])?;
                // Dictionary contracts aren't really types, but we treat them as types at least
                // syntactically. We use a fixed type, to prevent dictionary contracts from
                // capturing type variables that could be in scope: for example, we want
                // `forall a. {_ | a}` to fail (see https://github.com/tweag/nickel/issues/1228).
                (p.fixed_type()?, DictTypeFlavour::Contract)
            };

            Ok(TypeF::Dict {
                type_fields: p.alloc.alloc(type_fields),
                flavour,
            })
        })
    }

    // test_err recover_enum_type
    // x : [| 'a, 1, 'b |]

    /// `[| <enum row>,* [; <ident>] |]`.
    fn enum_type(&mut self) -> PResult<TypeUnr<'ast>> {
        self.delimited(T!["[|"], T!["|]"], |p| {
            let rows = p.list(List::ENUM_ROWS, Self::enum_row)?;
            let tail = p.after(T![;], Self::ident)?;
            Ok(mk_enum_type(p.alloc, rows, tail))
        })
    }

    /// `<tag> [<atom>]`.
    fn enum_row(&mut self) -> PResult<EnumRow<'ast>> {
        let id = self.enum_tag()?;
        let typ = if self.at_any(ATOM_START) {
            Some(self.alloc.alloc(self.as_type(Self::atom)?) as &_)
        } else {
            None
        };

        Ok(EnumRow { id, typ })
    }

    /// Parse with `f`, and give the result its position (see [Self::spanned]).
    pub(super) fn spanned_type(
        &mut self,
        f: impl FnOnce(&mut Self) -> PResult<TypeUnr<'ast>>,
    ) -> PResult<Type<'ast>> {
        let (typ, pos) = self.spanned(f)?;
        Ok(Type { typ, pos })
    }
}

/// `forall <vars>. <body>`, as nested `forall`s binding one variable each.
fn mk_forall<'ast>(alloc: &'ast AstAlloc, vars: Vec<LocIdent>, body: Type<'ast>) -> TypeUnr<'ast> {
    vars.into_iter()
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
                    body: alloc.alloc(acc),
                },
                pos,
            }
        })
        .typ
}

/// `[| <rows> ; <tail> |]`, as nested row extensions.
fn mk_enum_type<'ast>(
    alloc: &'ast AstAlloc,
    rows: Vec<EnumRow<'ast>>,
    tail: Option<LocIdent>,
) -> TypeUnr<'ast> {
    let tail = match tail {
        Some(id) => EnumRowsF::TailVar(id),
        None => EnumRowsF::Empty,
    };

    let rows = rows
        .into_iter()
        .rev()
        .fold(tail, |erows, row| EnumRowsF::Extend {
            row,
            tail: alloc.enum_rows(erows),
        });

    TypeF::Enum(EnumRows(rows))
}
