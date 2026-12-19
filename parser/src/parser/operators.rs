//! The table of infix operators.

use super::tokens::{T, TokenKind, TokenSet};

use crate::{
    app,
    ast::{Ast, AstAlloc, MergeKind, Node, primop::PrimOp},
    position::TermPos,
    primop_app,
    utils::{EtaExpand, ExtendedInfixOp, InfixOp},
};

/// Precedence levels, from the tightest to the loosest. `Neg` and `Not` are the levels of the
/// prefix operators `-` and `!`. `Any` is looser than all the operators.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[rustfmt::skip]
pub(super) enum Prec { Neg, Concat, Mul, Add, Not, Merge, Compare, Eq, And, Or, Arrow, Any }

/// The associativity of an infix operator.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Assoc {
    Left,
    Right,
}

/// An infix operator, on terms or on types.
#[derive(Clone, Copy)]
pub(super) enum Infix {
    /// An operator on terms.
    Term(BinOp),
    /// `e1 -> e2`, a function type.
    Arrow,
}

/// A binary operator on terms.
#[derive(Clone, Copy)]
pub(super) enum BinOp {
    /// A strict primitive operator, `e1 op e2`.
    Strict(PrimOp),
    /// A lazy primitive operator (`&&` and `||`): `(op e1) e2`.
    Lazy(PrimOp),
    /// `e1 |> e2`, desugared as `e2 e1`.
    ReverseApp,
    /// `e1 != e2`, desugared as `!(e1 == e2)`.
    NotEqual,
}

use Assoc::{Left, Right};
use BinOp::{Lazy, NotEqual, ReverseApp, Strict};
use Infix::{Arrow, Term};

/// The infix operators. Everything else about them is derived from this table.
#[rustfmt::skip]
const INFIX_OPERATORS: &[(TokenKind, Prec, Assoc, Infix)] = &[
    (T![++], Prec::Concat,  Left,  Term(Strict(PrimOp::StringConcat))),
    (T![@],  Prec::Concat,  Left,  Term(Strict(PrimOp::ArrayConcat))),
    (T![*],  Prec::Mul,     Left,  Term(Strict(PrimOp::Mult))),
    (T![/],  Prec::Mul,     Left,  Term(Strict(PrimOp::Div))),
    (T![%],  Prec::Mul,     Left,  Term(Strict(PrimOp::Modulo))),
    (T![+],  Prec::Add,     Left,  Term(Strict(PrimOp::Plus))),
    (T![-],  Prec::Add,     Left,  Term(Strict(PrimOp::Sub))),
    (T![&],  Prec::Merge,   Left,  Term(Strict(PrimOp::Merge(MergeKind::Standard)))),
    (T![|>], Prec::Merge,   Left,  Term(ReverseApp)),
    (T![<],  Prec::Compare, Left,  Term(Strict(PrimOp::LessThan))),
    (T![<=], Prec::Compare, Left,  Term(Strict(PrimOp::LessOrEq))),
    (T![>],  Prec::Compare, Left,  Term(Strict(PrimOp::GreaterThan))),
    (T![>=], Prec::Compare, Left,  Term(Strict(PrimOp::GreaterOrEq))),
    (T![==], Prec::Eq,      Left,  Term(Strict(PrimOp::Eq))),
    (T![!=], Prec::Eq,      Left,  Term(NotEqual)),
    (T![&&], Prec::And,     Left,  Term(Lazy(PrimOp::BoolAnd))),
    (T![||], Prec::Or,      Left,  Term(Lazy(PrimOp::BoolOr))),
    (T![->], Prec::Arrow,   Right, Arrow),
];

/// Tokens that are infix operators.
pub(super) const INFIX_OPERATOR: TokenSet = {
    let mut kinds = TokenSet::new(&[]);
    let mut idx = 0;

    while idx < INFIX_OPERATORS.len() {
        kinds = kinds.union(TokenSet::new(&[INFIX_OPERATORS[idx].0]));
        idx += 1;
    }

    kinds
};

/// Operators that can be curried, as in `(+)`.
pub(super) const CURRIED_OPERATOR: TokenSet = INFIX_OPERATOR
    .difference(TokenSet::new(&[T![->]]))
    .union(TokenSet::new(&[T![!], T![.]]));

impl Infix {
    /// The operator of the given kind, with its precedence, if it can be used in the operand of an
    /// operator of precedence `limit`: it must bind tighter, or as tight if it's
    /// right-associative.
    pub(super) fn within(limit: Prec, kind: TokenKind) -> Option<(Prec, Infix)> {
        let (prec, assoc, op) = Self::of(kind)?;
        (prec < limit || (prec == limit && assoc == Right)).then_some((prec, op))
    }

    /// Look up an operator in [INFIX_OPERATORS]. Returns `None` if `kind` isn't an infix operator.
    fn of(kind: TokenKind) -> Option<(Prec, Assoc, Infix)> {
        // Most of the time, there is no operator: avoid searching the table.
        if !INFIX_OPERATOR.contains(kind) {
            return None;
        }

        INFIX_OPERATORS
            .iter()
            .find(|(of, ..)| *of == kind)
            .map(|(_, prec, assoc, op)| (*prec, *assoc, *op))
    }
}

impl BinOp {
    /// Build the term `left op right`, without a position.
    pub(super) fn apply<'ast>(
        self,
        alloc: &'ast AstAlloc,
        left: Ast<'ast>,
        right: Ast<'ast>,
    ) -> Ast<'ast> {
        match self {
            Strict(op) => primop_app!(alloc, op, left, right),
            Lazy(op) => app!(alloc, primop_app!(alloc, op, left), right),
            ReverseApp => app!(alloc, right, left),
            NotEqual => {
                let eq = primop_app!(alloc, PrimOp::Eq, left, right);
                primop_app!(alloc, PrimOp::BoolNot, eq)
            }
        }
    }

    /// Build the function that the operator stands for when it's curried.
    fn eta_expand(self, alloc: &AstAlloc, pos: TermPos) -> Node<'_> {
        match self {
            Strict(op) | Lazy(op) => InfixOp(op).eta_expand(alloc, pos),
            ReverseApp => ExtendedInfixOp::ReverseApp.eta_expand(alloc, pos),
            NotEqual => ExtendedInfixOp::NotEqual.eta_expand(alloc, pos),
        }
    }
}

/// Build the function that a curried operator stands for. `kind` must be in [CURRIED_OPERATOR].
pub(super) fn eta_expand_operator(kind: TokenKind, alloc: &AstAlloc, pos: TermPos) -> Node<'_> {
    match kind {
        T![.] => InfixOp(PrimOp::RecordGet).eta_expand(alloc, pos),
        T![!] => InfixOp(PrimOp::BoolNot).eta_expand(alloc, pos),
        _ => match Infix::of(kind) {
            Some((.., Term(op))) => op.eta_expand(alloc, pos),
            _ => unreachable!("not in CURRIED_OPERATOR"),
        },
    }
}
