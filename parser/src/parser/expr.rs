//! Terms: let-bindings, functions, conditionals, imports, infix expressions, applications and
//! atoms.

use std::iter;

use super::{
    PResult, Parser,
    tokens::{PrimOpSyntax, TokenKind as K, TokenSet, primop_syntax},
};

use crate::{
    ExtendedTerm,
    ast::{
        Ast, LetBinding, MatchBranch, Node, Number, TryConvert,
        pattern::{Pattern, PatternData},
        primop::PrimOp,
        typ::Type,
    },
    error::ParseError,
    identifier::LocIdent,
    lexer::{NormalToken, Token},
    position::TermPos,
    primop_app,
    typ::TypeF,
    uniterm::{UniTerm, UniTermNode},
    utils::{
        AttachToAst, EtaExpand, ExtendedInfixOp, InfixOp, mk_access, mk_import_based_on_filename,
        mk_import_explicit, mk_let,
    },
};

/// Tokens that can start an atom.
pub(super) const ATOM_START: TokenSet = TokenSet::new(&[
    K::LParen,
    K::NumLiteral,
    K::Null,
    K::True,
    K::False,
    K::DoubleQuote,
    K::MultiStringStart,
    K::SymbolicStringStart,
    K::Identifier,
    K::Or,
    K::As,
    K::Include,
    K::LBrace,
    K::RawEnumTag,
    K::StrEnumTagBegin,
    K::LBracket,
    K::Dyn,
    K::NumberType,
    K::BoolType,
    K::StringType,
    K::EnumOpen,
    K::Underscore,
]);

/// Tokens that can start a term.
pub(super) const TERM_START: TokenSet = ATOM_START.union(TokenSet::new(&[
    K::Minus,
    K::Bang,
    K::Let,
    K::Fun,
    K::If,
    K::Import,
    K::Forall,
    K::Match,
    K::PrimOp,
    K::ArrayType,
]));

/// Binary operators.
pub(super) const BINARY_OPERATORS: TokenSet = TokenSet::new(&[
    K::DoublePlus,
    K::At,
    K::Times,
    K::Div,
    K::Percent,
    K::Plus,
    K::Minus,
    K::Ampersand,
    K::RightPipe,
    K::LessThan,
    K::LessOrEq,
    K::GreaterThan,
    K::GreaterOrEq,
    K::DoubleEq,
    K::NotEquals,
    K::DoubleAnd,
    K::DoublePipe,
    K::SimpleArrow,
]);

/// Tokens that are identifiers (including contextual keywords).
pub(super) const IDENT: TokenSet = TokenSet::new(&[K::Identifier, K::Or, K::As, K::Include]);

/// Tokens that are valid field names in addition to identifiers (see [Parser::extended_ident]).
pub(super) const EXTENDED_IDENT: TokenSet = IDENT.union(TokenSet::new(&[
    K::Doc,
    K::Default,
    K::Force,
    K::Priority,
    K::Optional,
    K::NotExported,
]));

/// Tokens that start a string (with interpolation).
pub(super) const STRING_START: TokenSet =
    TokenSet::new(&[K::DoubleQuote, K::MultiStringStart, K::SymbolicStringStart]);

/// Operators that can be curried, as in `(+)`.
const CURRIED_OP: TokenSet = TokenSet::new(&[
    K::DoublePlus,
    K::At,
    K::Times,
    K::Div,
    K::Percent,
    K::Plus,
    K::Minus,
    K::Ampersand,
    K::LessThan,
    K::LessOrEq,
    K::GreaterThan,
    K::GreaterOrEq,
    K::DoubleEq,
    K::Bang,
    K::DoubleAnd,
    K::DoublePipe,
    K::RightPipe,
    K::NotEquals,
    K::Dot,
]);

/// Precedence levels of infix expressions, from the tightest (applications are level 0) to the
/// loosest. Prefix operators take an operand of their own level (`- - x` and `!!x` are valid),
/// left-associative binary operators a right operand of the level below, and the
/// right-associative arrow a right operand of its own level. See [BinOp::of] for the levels of
/// binary operators.
mod level {
    pub const NEG: u8 = 1;
    pub const NOT: u8 = 5;
    pub const ARROW: u8 = 11;
    pub const MAX: u8 = ARROW;
}

/// A binary infix operator.
#[derive(Clone, Copy)]
enum BinOp {
    /// A strict primitive operator, `e1 op e2`.
    PrimOp(PrimOp),
    /// A lazy primitive operator (`&&` and `||`): `(op e1) e2`.
    Lazy(PrimOp),
    /// `e1 |> e2`, desugared as `e2 e1`.
    ReverseApp,
    /// `e1 != e2`, desugared as `!(e1 == e2)`.
    NotEqual,
    /// `e1 -> e2`, a function type.
    Arrow,
}

impl BinOp {
    /// The operator corresponding to a token kind, and its precedence level.
    fn of(kind: K) -> Option<(BinOp, u8)> {
        use crate::ast::MergeKind;

        let op = match kind {
            K::DoublePlus => (BinOp::PrimOp(PrimOp::StringConcat), 2),
            K::At => (BinOp::PrimOp(PrimOp::ArrayConcat), 2),
            K::Times => (BinOp::PrimOp(PrimOp::Mult), 3),
            K::Div => (BinOp::PrimOp(PrimOp::Div), 3),
            K::Percent => (BinOp::PrimOp(PrimOp::Modulo), 3),
            K::Plus => (BinOp::PrimOp(PrimOp::Plus), 4),
            K::Minus => (BinOp::PrimOp(PrimOp::Sub), 4),
            K::Ampersand => (BinOp::PrimOp(PrimOp::Merge(MergeKind::Standard)), 6),
            K::RightPipe => (BinOp::ReverseApp, 6),
            K::LessThan => (BinOp::PrimOp(PrimOp::LessThan), 7),
            K::LessOrEq => (BinOp::PrimOp(PrimOp::LessOrEq), 7),
            K::GreaterThan => (BinOp::PrimOp(PrimOp::GreaterThan), 7),
            K::GreaterOrEq => (BinOp::PrimOp(PrimOp::GreaterOrEq), 7),
            K::DoubleEq => (BinOp::PrimOp(PrimOp::Eq), 8),
            K::NotEquals => (BinOp::NotEqual, 8),
            K::DoubleAnd => (BinOp::Lazy(PrimOp::BoolAnd), 9),
            K::DoublePipe => (BinOp::Lazy(PrimOp::BoolOr), 10),
            K::SimpleArrow => (BinOp::Arrow, level::ARROW),
            _ => return None,
        };

        Some(op)
    }
}

impl<'input, 'ast> Parser<'input, 'ast, '_> {
    // ---------------------------------------------------------------------------------------
    // Conversions
    // ---------------------------------------------------------------------------------------

    /// Convert a uniterm that started at `start` to a term, after setting its position to span
    /// from `start` to the last consumed token.
    ///
    /// If the conversion fails, the error is reported and the term is an error node.
    pub(super) fn term_from(&mut self, ut: UniTerm<'ast>, start: usize) -> Ast<'ast> {
        let pos = self.pos_from(start);
        self.convert_term(ut.with_pos(pos), pos)
    }

    // test_err recover_invalid_contract
    // { a = 1 | 2, b = 3 }

    /// Convert a uniterm whose position is `pos` to a term. If the conversion fails, the error is
    /// reported and the term is an error node.
    fn convert_term(&mut self, ut: UniTerm<'ast>, pos: TermPos) -> Ast<'ast> {
        Ast::try_convert(self.alloc, ut).unwrap_or_else(|error| self.semantic_error(error, pos))
    }

    /// Same as [Self::term_from], but convert to a type.
    ///
    /// If the conversion fails, the error is reported and the type is a contract whose term is an
    /// error node.
    pub(super) fn type_from(&mut self, ut: UniTerm<'ast>, start: usize) -> Type<'ast> {
        let pos = self.pos_from(start);

        Type::try_convert(self.alloc, ut.with_pos(pos)).unwrap_or_else(|error| {
            let error = self.semantic_error(error, pos);

            Type {
                typ: TypeF::Contract(self.alloc.alloc(error)),
                pos,
            }
        })
    }

    // ---------------------------------------------------------------------------------------
    // Terms
    // ---------------------------------------------------------------------------------------

    // test_err recover_let_missing_body
    // let x = 1 in

    // test_err recover_incomplete_field_access
    // let r = { a = 1 } in r.

    /// A term: any expression, including annotated expressions, let-bindings, functions, etc.
    ///
    /// This is a recovery point: on error, the term is replaced by an error node.
    pub(super) fn term(&mut self) -> Ast<'ast> {
        let start = self.start();
        let depth = self.delims.len();

        match self.uniterm() {
            Ok(ut) => self.term_from(ut, start),
            Err(error) => self.recover(error, start, depth),
        }
    }

    /// A term or a top-level let-binding (`let x = 1` without `in`), for the REPL.
    pub(super) fn extended_term(&mut self) -> PResult<ExtendedTerm<Ast<'ast>>> {
        let start = self.start();
        let depth = self.delims.len();

        let ut = if self.peek() == K::Let {
            self.let_expr(true)
        } else {
            self.uniterm().map(LetOrToplevel::Let)
        };

        let term = match ut {
            Ok(LetOrToplevel::Toplevel(id, value)) => {
                return Ok(ExtendedTerm::ToplevelLet(id, value));
            }
            Ok(LetOrToplevel::Let(ut)) => self.term_from(ut, start),
            Err(error) => self.recover(error, start, depth),
        };

        Ok(ExtendedTerm::Term(term))
    }

    /// The root of the grammar: a term that hasn't been converted to a term or a type yet.
    pub(super) fn uniterm(&mut self) -> PResult<UniTerm<'ast>> {
        match self.peek() {
            K::Let => match self.let_expr(false)? {
                LetOrToplevel::Let(ut) => Ok(ut),
                LetOrToplevel::Toplevel(..) => unreachable!("top-level lets are disabled"),
            },
            K::Fun => self.fun(),
            K::If => self.if_then_else(),
            K::Import => self.import(),
            K::Forall => {
                let start = self.start();
                let typ = self.forall()?;
                Ok(UniTerm::from(Type {
                    typ,
                    pos: self.pos_from(start),
                }))
            }
            _ => {
                let start = self.start();
                let expr = self.infix_expr()?;

                if self.at_any(TokenSet::new(&[K::Pipe, K::Colon])) {
                    let expr = self.term_from(expr, start);
                    // unwrap(): we've just checked that the annotation is not empty.
                    let annot = self.annot()?.unwrap();
                    Ok(UniTerm::from(annot.attach_to_ast(self.alloc, expr)))
                } else {
                    Ok(expr)
                }
            }
        }
    }

    /// `let [rec] <bindings> in <body>`. If `allow_toplevel` is set, also accept a single binding
    /// without `in` at the end of the input, as in the REPL.
    fn let_expr(&mut self, allow_toplevel: bool) -> PResult<LetOrToplevel<'ast>> {
        self.expect(K::Let)?;
        self.open(K::In);
        let rec = self.eat(K::Rec);
        let mut bindings = Vec::new();
        let mut has_comma = false;

        loop {
            bindings.push(self.let_binding()?);

            if !self.eat(K::Comma) {
                break;
            }
            has_comma = true;

            // A trailing comma is allowed
            if self.at(K::In) {
                break;
            }
        }

        // A top-level let-binding binds a single identifier, without `rec`, a trailing comma or
        // `in`.
        if allow_toplevel
            && !rec
            && !has_comma
            && self.peek() == K::Eof
            && let [
                LetBinding {
                    pattern:
                        Pattern {
                            data: PatternData::Any(id),
                            alias: None,
                            ..
                        },
                    ..
                },
            ] = bindings.as_slice()
        {
            let id = *id;
            // unwrap(): we've just matched on a slice of length one.
            let binding = bindings.pop().unwrap();
            self.delims.pop();
            // The documentation of the binding is dropped.
            let value = binding
                .metadata
                .annotation
                .attach_to_ast(self.alloc, binding.value);

            return Ok(LetOrToplevel::Toplevel(id, value));
        }

        self.close(K::In);
        let body = self.term();

        let node = mk_let(self.alloc, rec, bindings, body)
            .unwrap_or_else(|error| self.semantic_error(error, TermPos::None).node);

        Ok(LetOrToplevel::Let(UniTerm::from(node)))
    }

    /// `<pattern> [<annotations>] = <term>`.
    fn let_binding(&mut self) -> PResult<LetBinding<'ast>> {
        let pattern = self.pattern()?;
        let metadata = self.let_annot()?.unwrap_or_default();
        self.expect_or_insert(K::Equals);
        let value = self.term();

        Ok(LetBinding {
            pattern,
            metadata,
            value,
            #[cfg(feature = "incremental-experimental")]
            semantic_hash: Default::default(),
        })
    }

    /// `fun <pattern>+ => <term>`.
    fn fun(&mut self) -> PResult<UniTerm<'ast>> {
        self.expect(K::Fun)?;
        let mut args = vec![self.pattern_fun()?];

        while !self.at(K::DoubleArrow) {
            args.push(self.pattern_fun()?);
        }

        self.bump();
        let body = self.term();

        Ok(UniTerm::from(self.alloc.fun(args, body)))
    }

    // test_err recover_if_missing_then
    // if x 1 else 2

    /// `if <term> then <term> else <term>`.
    fn if_then_else(&mut self) -> PResult<UniTerm<'ast>> {
        self.expect(K::If)?;
        self.open(K::Then);
        let cond = self.term();
        self.close(K::Then);
        self.open(K::Else);
        let then_branch = self.term();
        self.close(K::Else);
        let else_branch = self.term();

        Ok(UniTerm::from(self.alloc.if_then_else(
            cond,
            then_branch,
            else_branch,
        )))
    }

    /// `import "<path>"`, `import "<path>" as '<Format>` or `import <package>`.
    fn import(&mut self) -> PResult<UniTerm<'ast>> {
        self.expect(K::Import)?;

        if self.at(K::DoubleQuote) {
            let start = self.start();
            let path = self.standard_static_string()?;
            let span = self.span_from(start);

            if self.eat(K::As) {
                let start = self.start();
                let format = self.enum_tag()?;
                let span = self.span_from(start);

                let node = mk_import_explicit(self.alloc, path, format, span)
                    .unwrap_or_else(|error| self.semantic_error(error, TermPos::None).node);
                Ok(UniTerm::from(node))
            } else {
                let node = mk_import_based_on_filename(self.alloc, path, span)
                    .unwrap_or_else(|error| self.semantic_error(error, TermPos::None).node);
                Ok(UniTerm::from(node))
            }
        } else if self.at_any(IDENT) {
            let pkg = self.ident()?;
            Ok(UniTerm::from(self.alloc.import_package(pkg.ident())))
        } else {
            Err(self.unexpected())
        }
    }

    // ---------------------------------------------------------------------------------------
    // Infix expressions
    // ---------------------------------------------------------------------------------------

    /// An infix expression, at the loosest precedence level: anything but annotated terms,
    /// let-bindings, functions, conditionals, imports and `forall`s. This is what can appear in a
    /// type annotation.
    pub(super) fn infix_expr(&mut self) -> PResult<UniTerm<'ast>> {
        self.infix(level::MAX)
    }

    /// An infix expression whose operators have at most the precedence level `max` (see
    /// [level]). We use Pratt parsing.
    fn infix(&mut self, max: u8) -> PResult<UniTerm<'ast>> {
        let start = self.start();

        let mut lhs = match self.peek() {
            K::Minus if max >= level::NEG => {
                self.bump();
                let operand_start = self.start();
                let operand = self.infix(level::NEG)?;
                let operand = self.term_from(operand, operand_start);

                UniTerm::from(primop_app!(
                    self.alloc,
                    PrimOp::Sub,
                    self.alloc.number(Number::ZERO),
                    operand
                ))
            }
            K::Bang if max >= level::NOT => {
                self.bump();
                let operand_start = self.start();
                let operand = self.infix(level::NOT)?;
                let operand = self.term_from(operand, operand_start);

                UniTerm::from(self.alloc.prim_op(PrimOp::BoolNot, iter::once(operand)))
            }
            _ => self.applicative()?,
        };

        loop {
            self.expecting(BINARY_OPERATORS);

            let Some((op, op_level)) = BinOp::of(self.peek()).filter(|(_, level)| *level <= max)
            else {
                break;
            };

            let rhs_max = match op {
                BinOp::Arrow => level::ARROW,
                _ => op_level - 1,
            };

            lhs = if let BinOp::Arrow = op {
                let lhs = self.type_from(lhs, start);
                self.bump();
                let rhs_start = self.start();
                let rhs = self.infix(rhs_max)?;
                let rhs = self.type_from(rhs, rhs_start);

                UniTerm::from(Type::from(TypeF::Arrow(
                    self.alloc.alloc(lhs),
                    self.alloc.alloc(rhs),
                )))
            } else {
                let lhs = self.term_from(lhs, start);
                self.bump();
                let rhs_start = self.start();
                let rhs = self.infix(rhs_max)?;
                let rhs = self.term_from(rhs, rhs_start);

                UniTerm::from(match op {
                    BinOp::PrimOp(op) => primop_app!(self.alloc, op, lhs, rhs),
                    BinOp::Lazy(op) => {
                        crate::app!(self.alloc, primop_app!(self.alloc, op, lhs), rhs)
                    }
                    BinOp::ReverseApp => crate::app!(self.alloc, rhs, lhs),
                    BinOp::NotEqual => primop_app!(
                        self.alloc,
                        PrimOp::BoolNot,
                        primop_app!(self.alloc, PrimOp::Eq, lhs, rhs),
                    ),
                    BinOp::Arrow => unreachable!(),
                })
            };
        }

        Ok(lhs)
    }

    // ---------------------------------------------------------------------------------------
    // Applications and atoms
    // ---------------------------------------------------------------------------------------

    /// An application `<head> <atom>*` (with possibly zero arguments).
    fn applicative(&mut self) -> PResult<UniTerm<'ast>> {
        let start = self.start();
        let head_pos = {
            let head = self.applicative_head()?;
            let pos = self.pos_from(start);
            (head.with_pos(pos), pos)
        };
        let (head, head_pos) = head_pos;

        if !self.at_any(ATOM_START) {
            return Ok(head);
        }

        let mut args = Vec::new();
        while self.at_any(ATOM_START) {
            let arg_start = self.start();
            let arg = self.atom()?;
            args.push(self.term_from(arg, arg_start));
        }

        // For a general application, we need the head to be a term. We don't support general type
        // applications yet - `Array T` is special cased as a type constructor.
        let head = self.convert_term(head, head_pos);

        // An enum tag applied to one argument is an enum variant, such as `'Foo {x = 1}`.
        if let (Node::EnumVariant { tag, arg: None }, 1) = (&head.node, args.len()) {
            Ok(UniTerm::from(self.alloc.enum_variant(*tag, args.pop())))
        } else {
            Ok(UniTerm::from(self.alloc.app(head, args)))
        }
    }

    /// The head of an application: an atom, `Array <atom>`, a primitive operator applied to its
    /// arguments, or a `match` expression.
    fn applicative_head(&mut self) -> PResult<UniTerm<'ast>> {
        match self.peek() {
            K::ArrayType => {
                let start = self.start();
                self.bump();
                let arg_start = self.start();
                let arg = self.atom()?;
                let arg = self.type_from(arg, arg_start);

                Ok(UniTerm::from(Type {
                    typ: TypeF::Array(self.alloc.alloc(arg)),
                    pos: self.pos_from(start),
                }))
            }
            K::PrimOp => self.primop_app(),
            // test_err recover_match_branch
            // match { 'A => 1, 'B =>, 'C => 3 }

            // test_err recover_match_branch_pattern
            // match { 'A => 1, { => 2, 'C => 3 }
            K::Match => {
                self.bump();
                self.expect(K::LBrace)?;
                self.open(K::RBrace);
                let mut branches = Vec::new();

                while !self.at(K::RBrace) {
                    // A branch is a recovery point: a broken branch is dropped.
                    let start = self.start();
                    let depth = self.delims.len();

                    match self.match_branch() {
                        Ok(branch) => branches.push(branch),
                        Err(error) => {
                            self.recover(error, start, depth);
                        }
                    }

                    if !self.list_separator(K::Comma, TokenSet::new(&[K::RBrace])) {
                        break;
                    }
                }

                self.close(K::RBrace);
                Ok(UniTerm::from(self.alloc.match_expr(branches)))
            }
            _ => self.atom(),
        }
    }

    /// A primitive operator applied to its arguments, such as `%array/map% f xs`.
    fn primop_app(&mut self) -> PResult<UniTerm<'ast>> {
        let start = self.start();
        let syntax = match self.bump() {
            Token::Normal(token) => primop_syntax(&token),
            _ => None,
        };
        // unwrap(): tokens of kind `PrimOp` always have a syntax (see `TokenKind::of`).
        let syntax = syntax.unwrap();

        let (op, arity) = match syntax {
            PrimOpSyntax::Unary(op) => (op, 1),
            PrimOpSyntax::Nary(op, arity) => (op, arity),
            PrimOpSyntax::EnumEmbed => (PrimOp::EnumEmbed(self.ident()?), 1),
            PrimOpSyntax::EvalNix => {
                #[cfg(feature = "nix-experimental")]
                {
                    let _ = start;
                    (PrimOp::EvalNix, 1)
                }
                #[cfg(not(feature = "nix-experimental"))]
                {
                    let error = ParseError::DisabledFeature {
                        feature: String::from("nix-experimental"),
                        span: self.span_from(start),
                    };
                    let arg_start = self.start();
                    self.atom()?;
                    let pos = self.pos_from(arg_start);

                    return Ok(UniTerm::from(self.semantic_error(error, pos)));
                }
            }
        };

        let mut args = Vec::with_capacity(arity);
        for _ in 0..arity {
            let arg_start = self.start();
            let arg = self.atom()?;
            args.push(self.term_from(arg, arg_start));
        }

        Ok(UniTerm::from(Ast::from(self.alloc.prim_op(op, args))))
    }

    /// `<pattern> [if <term>] => <term>`.
    fn match_branch(&mut self) -> PResult<MatchBranch<'ast>> {
        self.open(K::DoubleArrow);
        let pattern = self.pattern()?;
        let guard = if self.eat(K::If) {
            Some(self.term())
        } else {
            None
        };
        self.close(K::DoubleArrow);
        let body = self.term();

        Ok(MatchBranch {
            pattern,
            guard,
            body,
        })
    }

    /// An atom, followed by any number of field accesses `.<field>`.
    pub(super) fn atom(&mut self) -> PResult<UniTerm<'ast>> {
        let start = self.start();
        let mut atom = self.atom_base()?;

        while self.at(K::Dot) {
            let record = self.term_from(atom, start);
            let dot_start = self.start();
            self.bump();

            let node = if self.at_any(EXTENDED_IDENT) {
                let field = self.extended_ident()?;
                self.alloc
                    .prim_op(PrimOp::RecordStatAccess(field), iter::once(record))
            } else if self.at_any(STRING_START) {
                let field_start = self.start();
                let field = self.string_chunks()?.spanned(self.pos_from(field_start));
                mk_access(self.alloc, field, record)
            } else {
                // A dynamic access, whose field is an error node.
                //
                // test_err recover_missing_field_access
                // let r = { a = 1 } in r. + 1
                let field = self.missing_field(dot_start);
                self.alloc.prim_op(PrimOp::RecordGet, [field, record])
            };

            atom = UniTerm::from(node.spanned(self.pos_from(start)));
        }

        Ok(atom)
    }

    /// An atom, without field accesses.
    fn atom_base(&mut self) -> PResult<UniTerm<'ast>> {
        match self.peek() {
            K::LParen => {
                if CURRIED_OP.contains(self.nth(1)) && self.nth(2) == K::RParen {
                    self.bump();
                    let start = self.start();
                    let op = self.peek();
                    self.bump();
                    let pos = self.pos_from(start);
                    let node = match op {
                        K::RightPipe => ExtendedInfixOp::ReverseApp.eta_expand(self.alloc, pos),
                        K::NotEquals => ExtendedInfixOp::NotEqual.eta_expand(self.alloc, pos),
                        K::Dot => InfixOp(PrimOp::RecordGet).eta_expand(self.alloc, pos),
                        K::Bang => InfixOp(PrimOp::BoolNot).eta_expand(self.alloc, pos),
                        K::DoubleAnd => InfixOp(PrimOp::BoolAnd).eta_expand(self.alloc, pos),
                        K::DoublePipe => InfixOp(PrimOp::BoolOr).eta_expand(self.alloc, pos),
                        other => match BinOp::of(other) {
                            Some((BinOp::PrimOp(op), _)) => InfixOp(op).eta_expand(self.alloc, pos),
                            _ => unreachable!("all curried operators are handled"),
                        },
                    };
                    self.bump();

                    Ok(UniTerm::from(node.spanned(pos)))
                } else {
                    self.bump();
                    self.open(K::RParen);

                    // A parenthesized term is a recovery point.
                    //
                    // test_err recover_parenthesized
                    // f (1 +) 2
                    let start = self.start();
                    let depth = self.delims.len();
                    let inner = self
                        .uniterm()
                        .unwrap_or_else(|error| UniTerm::from(self.recover(error, start, depth)));

                    self.close(K::RParen);
                    Ok(inner)
                }
            }
            K::NumLiteral => {
                let number = match self.bump() {
                    Token::Normal(
                        NormalToken::DecNumLiteral(n)
                        | NormalToken::HexNumLiteral(n)
                        | NormalToken::OctNumLiteral(n)
                        | NormalToken::BinNumLiteral(n),
                    ) => n,
                    _ => unreachable!(),
                };

                Ok(UniTerm::from(self.alloc.number(number)))
            }
            K::Null => {
                self.bump();
                Ok(UniTerm::from(Node::Null))
            }
            K::True | K::False => {
                let value = self.peek() == K::True;
                self.bump();
                Ok(UniTerm::from(Node::Bool(value)))
            }
            K::DoubleQuote | K::MultiStringStart | K::SymbolicStringStart => {
                let start = self.start();
                let node = self.string_chunks()?;
                Ok(UniTerm::from(node.spanned(self.pos_from(start))))
            }
            K::Identifier | K::Or | K::As | K::Include => {
                Ok(UniTerm::from(UniTermNode::Var(self.ident()?)))
            }
            K::LBrace
                if !(self.nth(1) == K::Underscore && matches!(self.nth(2), K::Colon | K::Pipe)) =>
            {
                let start = self.start();
                let record = self.uni_record()?.with_pos(self.pos_from(start));
                Ok(UniTerm::from(UniTermNode::Record(record)))
            }
            K::RawEnumTag | K::StrEnumTagBegin => {
                let tag = self.enum_tag()?;
                Ok(UniTerm::from(Node::EnumVariant { tag, arg: None }))
            }
            // test_err recover_array_element
            // [1, 2 +, 3]
            K::LBracket => {
                self.bump();
                self.open(K::RBracket);
                let mut elts = Vec::new();

                while !self.at(K::RBracket) {
                    elts.push(self.term());

                    if !self.list_separator(K::Comma, TokenSet::new(&[K::RBracket])) {
                        break;
                    }
                }

                self.close(K::RBracket);
                Ok(UniTerm::from(self.alloc.array(elts)))
            }
            K::Dyn
            | K::NumberType
            | K::BoolType
            | K::StringType
            | K::EnumOpen
            | K::LBrace
            | K::Underscore => {
                let start = self.start();
                let typ = self.type_atom()?;
                Ok(UniTerm::from(Type {
                    typ,
                    pos: self.pos_from(start),
                }))
            }
            _ => {
                self.expecting(TERM_START);
                Err(self.unexpected())
            }
        }
    }

    // ---------------------------------------------------------------------------------------
    // Identifiers
    // ---------------------------------------------------------------------------------------

    /// An identifier, including the contextual keywords `or`, `as` and `include`.
    pub(super) fn ident(&mut self) -> PResult<LocIdent> {
        let start = self.start();

        let label = match self.peek() {
            K::Identifier => match self.bump() {
                Token::Normal(NormalToken::Identifier(id)) => id,
                _ => unreachable!(),
            },
            K::Or => {
                self.bump();
                "or"
            }
            K::As => {
                self.bump();
                "as"
            }
            K::Include => {
                self.bump();
                "include"
            }
            _ => {
                self.expecting(IDENT);
                return Err(self.unexpected());
            }
        };

        Ok(self.spanned_ident(label, start))
    }

    /// An identifier, or a metadata keyword (`doc`, `default`, etc.). Metadata keywords are valid
    /// field names.
    pub(super) fn extended_ident(&mut self) -> PResult<LocIdent> {
        let label = match self.peek() {
            K::Doc => "doc",
            K::Default => "default",
            K::Force => "force",
            K::Priority => "priority",
            K::Optional => "optional",
            K::NotExported => "not_exported",
            _ => {
                self.expecting(EXTENDED_IDENT);
                return self.ident();
            }
        };

        let start = self.start();
        self.bump();
        Ok(self.spanned_ident(label, start))
    }
}

enum LetOrToplevel<'ast> {
    Let(UniTerm<'ast>),
    Toplevel(LocIdent, Ast<'ast>),
}
