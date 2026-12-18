//! Terms: let-bindings, functions, conditionals, imports, infix expressions, applications and
//! atoms.

use std::iter;

use super::{
    List, PResult, Parser,
    tokens::{PrimOpSyntax, T, TokenKind as K, TokenSet, primop_syntax},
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
    T!['('],
    K::NumLiteral,
    T![null],
    T![true],
    T![false],
    T!['"'],
    K::MultiStringStart,
    K::SymbolicStringStart,
    K::Identifier,
    T![or],
    T![as],
    T![include],
    T!['{'],
    K::RawEnumTag,
    K::StrEnumTagBegin,
    T!['['],
    T![Dyn],
    T![Number],
    T![Bool],
    T![String],
    T!["[|"],
    T![_],
]);

/// Tokens that can start a term.
pub(super) const TERM_START: TokenSet = ATOM_START.union(TokenSet::new(&[
    T![-],
    T![!],
    T![let],
    T![fun],
    T![if],
    T![import],
    T![forall],
    T![match],
    K::PrimOp,
    T![Array],
]));

/// Binary operators.
pub(super) const BINARY_OPERATORS: TokenSet = TokenSet::new(&[
    T![++],
    T![@],
    T![*],
    T![/],
    T![%],
    T![+],
    T![-],
    T![&],
    T![|>],
    T![<],
    T![<=],
    T![>],
    T![>=],
    T![==],
    T![!=],
    T![&&],
    T![||],
    T![->],
]);

/// Tokens that are identifiers (including contextual keywords).
pub(super) const IDENT: TokenSet = TokenSet::new(&[K::Identifier, T![or], T![as], T![include]]);

/// Tokens that are valid field names in addition to identifiers (see [Parser::extended_ident]).
pub(super) const EXTENDED_IDENT: TokenSet = IDENT.union(TokenSet::new(&[
    T![doc],
    T![default],
    T![force],
    T![priority],
    T![optional],
    T![not_exported],
]));

/// Tokens that start a string (with interpolation).
pub(super) const STRING_START: TokenSet =
    TokenSet::new(&[T!['"'], K::MultiStringStart, K::SymbolicStringStart]);

/// Operators that can be curried, as in `(+)`.
const CURRIED_OP: TokenSet = TokenSet::new(&[
    T![++],
    T![@],
    T![*],
    T![/],
    T![%],
    T![+],
    T![-],
    T![&],
    T![<],
    T![<=],
    T![>],
    T![>=],
    T![==],
    T![!],
    T![&&],
    T![||],
    T![|>],
    T![!=],
    T![.],
]);

/// Precedence levels of infix expressions, from the tightest to the loosest. Prefix operators
/// take an operand of their own level (`- - x` and `!!x` are valid), left-associative binary
/// operators a right operand of the next tighter level, and the right-associative arrow a right
/// operand of its own level.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Prec {
    /// Applications `f x`.
    App,
    /// `-x`.
    Neg,
    /// `++` and `@`.
    Concat,
    /// `*`, `/` and `%`.
    Mul,
    /// `+` and `-`.
    Add,
    /// `!x`.
    Not,
    /// `&` and `|>`.
    Merge,
    /// `<`, `<=`, `>` and `>=`.
    Compare,
    /// `==` and `!=`.
    Eq,
    /// `&&`.
    And,
    /// `||`.
    Or,
    /// `->`.
    Arrow,
}

impl Prec {
    /// The next tighter level.
    fn tighter(self) -> Prec {
        match self {
            Prec::App | Prec::Neg => Prec::App,
            Prec::Concat => Prec::Neg,
            Prec::Mul => Prec::Concat,
            Prec::Add => Prec::Mul,
            Prec::Not => Prec::Add,
            Prec::Merge => Prec::Not,
            Prec::Compare => Prec::Merge,
            Prec::Eq => Prec::Compare,
            Prec::And => Prec::Eq,
            Prec::Or => Prec::And,
            Prec::Arrow => Prec::Or,
        }
    }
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
    fn of(kind: K) -> Option<(BinOp, Prec)> {
        use crate::ast::MergeKind;

        let op = match kind {
            T![++] => (BinOp::PrimOp(PrimOp::StringConcat), Prec::Concat),
            T![@] => (BinOp::PrimOp(PrimOp::ArrayConcat), Prec::Concat),
            T![*] => (BinOp::PrimOp(PrimOp::Mult), Prec::Mul),
            T![/] => (BinOp::PrimOp(PrimOp::Div), Prec::Mul),
            T![%] => (BinOp::PrimOp(PrimOp::Modulo), Prec::Mul),
            T![+] => (BinOp::PrimOp(PrimOp::Plus), Prec::Add),
            T![-] => (BinOp::PrimOp(PrimOp::Sub), Prec::Add),
            T![&] => (
                BinOp::PrimOp(PrimOp::Merge(MergeKind::Standard)),
                Prec::Merge,
            ),
            T![|>] => (BinOp::ReverseApp, Prec::Merge),
            T![<] => (BinOp::PrimOp(PrimOp::LessThan), Prec::Compare),
            T![<=] => (BinOp::PrimOp(PrimOp::LessOrEq), Prec::Compare),
            T![>] => (BinOp::PrimOp(PrimOp::GreaterThan), Prec::Compare),
            T![>=] => (BinOp::PrimOp(PrimOp::GreaterOrEq), Prec::Compare),
            T![==] => (BinOp::PrimOp(PrimOp::Eq), Prec::Eq),
            T![!=] => (BinOp::NotEqual, Prec::Eq),
            T![&&] => (BinOp::Lazy(PrimOp::BoolAnd), Prec::And),
            T![||] => (BinOp::Lazy(PrimOp::BoolOr), Prec::Or),
            T![->] => (BinOp::Arrow, Prec::Arrow),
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

    /// Parse a uniterm with `f`, and convert it to a term (see [Self::term_from]).
    pub(super) fn as_term(
        &mut self,
        f: impl FnOnce(&mut Self) -> PResult<UniTerm<'ast>>,
    ) -> PResult<Ast<'ast>> {
        let start = self.start();
        let ut = f(self)?;
        Ok(self.term_from(ut, start))
    }

    /// Parse a uniterm with `f`, and convert it to a type (see [Self::type_from]).
    pub(super) fn as_type(
        &mut self,
        f: impl FnOnce(&mut Self) -> PResult<UniTerm<'ast>>,
    ) -> PResult<Type<'ast>> {
        let start = self.start();
        let ut = f(self)?;
        Ok(self.type_from(ut, start))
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
        self.recovering(|p| p.as_term(Self::uniterm))
            .unwrap_or_else(|error_node| error_node)
    }

    /// `<term> <terminator>`, such as the condition of an `if`, which ends with `then` (see
    /// [Self::terminated]).
    pub(super) fn term_until(&mut self, terminator: K) -> Ast<'ast> {
        self.open(terminator);
        let term = self.term();
        self.close(terminator);
        term
    }

    /// A term or a top-level let-binding (`let x = 1` without `in`), for the REPL.
    pub(super) fn extended_term(&mut self) -> PResult<ExtendedTerm<Ast<'ast>>> {
        let start = self.start();
        let depth = self.delims.len();

        let ut = if self.peek() == T![let] {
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
            T![let] => match self.let_expr(false)? {
                LetOrToplevel::Let(ut) => Ok(ut),
                LetOrToplevel::Toplevel(..) => unreachable!("top-level lets are disabled"),
            },
            T![fun] => self.fun(),
            T![if] => self.if_then_else(),
            T![import] => self.import(),
            T![forall] => Ok(UniTerm::from(self.spanned_type(Self::forall)?)),
            _ => {
                let start = self.start();
                let expr = self.infix_expr()?;

                if self.at_any(TokenSet::new(&[T![|], T![:]])) {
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
        self.bump(T![let]);
        self.open(T![in]);
        let rec = self.eat(T![rec]);
        let mut bindings = Vec::new();
        let mut has_comma = false;

        loop {
            bindings.push(self.let_binding()?);

            if !self.eat(T![,]) {
                break;
            }
            has_comma = true;

            // A trailing comma is allowed
            if self.at(T![in]) {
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

        self.close(T![in]);
        let body = self.term();

        let node = mk_let(self.alloc, rec, bindings, body)
            .unwrap_or_else(|error| self.semantic_error(error, TermPos::None).node);

        Ok(LetOrToplevel::Let(UniTerm::from(node)))
    }

    /// `<pattern> [<annotations>] = <term>`.
    fn let_binding(&mut self) -> PResult<LetBinding<'ast>> {
        let pattern = self.pattern()?;
        let metadata = self.let_annot()?.unwrap_or_default();
        self.expect_or_insert(T![=]);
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
        self.bump(T![fun]);
        let mut args = vec![self.pattern_fun()?];

        while !self.eat(T![=>]) {
            args.push(self.pattern_fun()?);
        }

        let body = self.term();

        Ok(UniTerm::from(self.alloc.fun(args, body)))
    }

    // test_err recover_if_missing_then
    // if x 1 else 2

    /// `if <term> then <term> else <term>`.
    fn if_then_else(&mut self) -> PResult<UniTerm<'ast>> {
        self.bump(T![if]);
        let cond = self.term_until(T![then]);
        let then_branch = self.term_until(T![else]);
        let else_branch = self.term();

        Ok(UniTerm::from(self.alloc.if_then_else(
            cond,
            then_branch,
            else_branch,
        )))
    }

    /// `import "<path>"`, `import "<path>" as '<Format>` or `import <package>`.
    fn import(&mut self) -> PResult<UniTerm<'ast>> {
        self.bump(T![import]);

        if self.at(T!['"']) {
            let start = self.start();
            let path = self.standard_static_string()?;
            let span = self.span_from(start);

            if self.eat(T![as]) {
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
        self.infix(Prec::Arrow)
    }

    /// An infix expression whose operators are at most as loose as `max` (see [Prec]). We use
    /// Pratt parsing.
    fn infix(&mut self, max: Prec) -> PResult<UniTerm<'ast>> {
        let start = self.start();

        let mut lhs = match self.peek() {
            T![-] if max >= Prec::Neg => {
                self.bump(T![-]);
                let operand = self.as_term(|p| p.infix(Prec::Neg))?;

                UniTerm::from(primop_app!(
                    self.alloc,
                    PrimOp::Sub,
                    self.alloc.number(Number::ZERO),
                    operand
                ))
            }
            T![!] if max >= Prec::Not => {
                self.bump(T![!]);
                let operand = self.as_term(|p| p.infix(Prec::Not))?;

                UniTerm::from(self.alloc.prim_op(PrimOp::BoolNot, iter::once(operand)))
            }
            _ => self.applicative()?,
        };

        loop {
            self.expecting(BINARY_OPERATORS);

            let Some((op, prec)) = BinOp::of(self.peek()).filter(|&(_, prec)| prec <= max) else {
                break;
            };

            // The left operand is converted before consuming the operator, so that its position
            // ends before the operator.
            lhs = if let BinOp::Arrow = op {
                // `->` is right-associative.
                let lhs = self.type_from(lhs, start);
                self.bump(T![->]);
                let rhs = self.as_type(|p| p.infix(Prec::Arrow))?;

                UniTerm::from(Type::from(TypeF::Arrow(
                    self.alloc.alloc(lhs),
                    self.alloc.alloc(rhs),
                )))
            } else {
                let lhs = self.term_from(lhs, start);
                self.bump_any();
                let rhs = self.as_term(|p| p.infix(prec.tighter()))?;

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
        let (head, head_pos) = self.spanned(Self::applicative_head)?;
        let head = head.with_pos(head_pos);

        if !self.at_any(ATOM_START) {
            return Ok(head);
        }

        let mut args = Vec::new();
        while self.at_any(ATOM_START) {
            args.push(self.as_term(Self::atom)?);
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
            T![Array] => {
                let typ = self.spanned_type(|p| {
                    p.bump(T![Array]);
                    let arg = p.as_type(Self::atom)?;
                    Ok(TypeF::Array(p.alloc.alloc(arg)))
                })?;

                Ok(UniTerm::from(typ))
            }
            K::PrimOp => self.primop_app(),
            // test_err recover_match_branch
            // match { 'A => 1, 'B =>, 'C => 3 }

            // test_err recover_match_branch_pattern
            // match { 'A => 1, { => 2, 'C => 3 }
            T![match] => {
                self.bump(T![match]);
                let branches = self.delimited(T!['{'], T!['}'], |p| {
                    p.list(List::MatchBranches, Self::match_branch)
                })?;

                Ok(UniTerm::from(self.alloc.match_expr(branches)))
            }
            _ => self.atom(),
        }
    }

    /// A primitive operator applied to its arguments, such as `%array/map% f xs`.
    fn primop_app(&mut self) -> PResult<UniTerm<'ast>> {
        let start = self.start();
        let syntax = match self.bump(K::PrimOp) {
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
                    let (_, pos) = self.spanned(Self::atom)?;

                    return Ok(UniTerm::from(self.semantic_error(error, pos)));
                }
            }
        };

        let mut args = Vec::with_capacity(arity);
        for _ in 0..arity {
            args.push(self.as_term(Self::atom)?);
        }

        Ok(UniTerm::from(Ast::from(self.alloc.prim_op(op, args))))
    }

    /// `<pattern> [if <term>] => <term>`.
    fn match_branch(&mut self) -> PResult<MatchBranch<'ast>> {
        let (pattern, guard) = self.terminated(T![=>], |p| {
            let pattern = p.pattern()?;
            let guard = p.after(T![if], |p| Ok(p.term()))?;
            Ok((pattern, guard))
        })?;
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

        while self.at(T![.]) {
            let record = self.term_from(atom, start);
            let dot_start = self.start();
            self.bump(T![.]);

            let node = if self.at_any(EXTENDED_IDENT) {
                let field = self.extended_ident()?;
                self.alloc
                    .prim_op(PrimOp::RecordStatAccess(field), iter::once(record))
            } else if self.at_any(STRING_START) {
                let (field, pos) = self.spanned(Self::string_chunks)?;
                mk_access(self.alloc, field.spanned(pos), record)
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
            T!['('] => {
                if self.at_curried_op() {
                    self.bump(T!['(']);
                    let start = self.start();
                    let op = self.peek();
                    self.bump_any();
                    let pos = self.pos_from(start);
                    let node = match op {
                        T![|>] => ExtendedInfixOp::ReverseApp.eta_expand(self.alloc, pos),
                        T![!=] => ExtendedInfixOp::NotEqual.eta_expand(self.alloc, pos),
                        T![.] => InfixOp(PrimOp::RecordGet).eta_expand(self.alloc, pos),
                        T![!] => InfixOp(PrimOp::BoolNot).eta_expand(self.alloc, pos),
                        T![&&] => InfixOp(PrimOp::BoolAnd).eta_expand(self.alloc, pos),
                        T![||] => InfixOp(PrimOp::BoolOr).eta_expand(self.alloc, pos),
                        other => match BinOp::of(other) {
                            Some((BinOp::PrimOp(op), _)) => InfixOp(op).eta_expand(self.alloc, pos),
                            _ => unreachable!("all curried operators are handled"),
                        },
                    };
                    self.bump(T![')']);

                    Ok(UniTerm::from(node.spanned(pos)))
                } else {
                    // A parenthesized term is a recovery point.
                    //
                    // test_err recover_parenthesized
                    // f (1 +) 2
                    self.delimited(T!['('], T![')'], |p| {
                        Ok(p.recovering(Self::uniterm).unwrap_or_else(UniTerm::from))
                    })
                }
            }
            K::NumLiteral => {
                let number = self.number_literal();
                Ok(UniTerm::from(self.alloc.number(number)))
            }
            T![null] => {
                self.bump(T![null]);
                Ok(UniTerm::from(Node::Null))
            }
            T![true] | T![false] => {
                let value = self.peek() == T![true];
                self.bump_any();
                Ok(UniTerm::from(Node::Bool(value)))
            }
            T!['"'] | K::MultiStringStart | K::SymbolicStringStart => {
                let (node, pos) = self.spanned(Self::string_chunks)?;
                Ok(UniTerm::from(node.spanned(pos)))
            }
            K::Identifier | T![or] | T![as] | T![include] => {
                Ok(UniTerm::from(UniTermNode::Var(self.ident()?)))
            }
            T!['{'] if !self.at_dict_type() => {
                let (record, pos) = self.spanned(Self::uni_record)?;
                Ok(UniTerm::from(UniTermNode::Record(record.with_pos(pos))))
            }
            K::RawEnumTag | K::StrEnumTagBegin => {
                let tag = self.enum_tag()?;
                Ok(UniTerm::from(Node::EnumVariant { tag, arg: None }))
            }
            // test_err recover_array_element
            // [1, 2 +, 3]
            T!['['] => {
                let elts = self.delimited(T!['['], T![']'], |p| {
                    p.list(List::ArrayElements, |p| Ok(p.term()))
                })?;
                Ok(UniTerm::from(self.alloc.array(elts)))
            }
            T![Dyn] | T![Number] | T![Bool] | T![String] | T!["[|"] | T!['{'] | T![_] => {
                Ok(UniTerm::from(self.spanned_type(Self::type_atom)?))
            }
            _ => {
                self.expecting(TERM_START);
                Err(self.unexpected())
            }
        }
    }

    // ---------------------------------------------------------------------------------------
    // Lookahead
    // ---------------------------------------------------------------------------------------

    /// Whether the input starts with a curried operator, as in `(+)`.
    fn at_curried_op(&mut self) -> bool {
        self.peek() == T!['('] && CURRIED_OP.contains(self.nth(1)) && self.nth(2) == T![')']
    }

    /// Whether the input starts with a dictionary type `{ _ : ...` or `{ _ | ...`, rather than a
    /// record.
    pub(super) fn at_dict_type(&mut self) -> bool {
        self.peek() == T!['{'] && self.nth(1) == T![_] && matches!(self.nth(2), T![:] | T![|])
    }

    // ---------------------------------------------------------------------------------------
    // Identifiers and literals
    // ---------------------------------------------------------------------------------------

    /// A number literal.
    pub(super) fn number_literal(&mut self) -> Number {
        match self.bump(K::NumLiteral) {
            Token::Normal(
                NormalToken::DecNumLiteral(n)
                | NormalToken::HexNumLiteral(n)
                | NormalToken::OctNumLiteral(n)
                | NormalToken::BinNumLiteral(n),
            ) => n,
            _ => unreachable!(),
        }
    }

    /// An identifier, including the contextual keywords `or`, `as` and `include`.
    pub(super) fn ident(&mut self) -> PResult<LocIdent> {
        let start = self.start();

        let label = match self.peek() {
            K::Identifier => match self.bump(K::Identifier) {
                Token::Normal(NormalToken::Identifier(id)) => id,
                _ => unreachable!(),
            },
            T![or] => {
                self.bump(T![or]);
                "or"
            }
            T![as] => {
                self.bump(T![as]);
                "as"
            }
            T![include] => {
                self.bump(T![include]);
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
            T![doc] => "doc",
            T![default] => "default",
            T![force] => "force",
            T![priority] => "priority",
            T![optional] => "optional",
            T![not_exported] => "not_exported",
            _ => {
                self.expecting(EXTENDED_IDENT);
                return self.ident();
            }
        };

        let start = self.start();
        self.bump_any();
        Ok(self.spanned_ident(label, start))
    }
}

enum LetOrToplevel<'ast> {
    Let(UniTerm<'ast>),
    Toplevel(LocIdent, Ast<'ast>),
}
