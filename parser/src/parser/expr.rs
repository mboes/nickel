//! Terms: let-bindings, functions, conditionals, imports, infix expressions, applications and
//! atoms.

use std::iter;

use super::{
    List, PResult, Parser,
    tokens::{PrimOpSyntax, T, TokenKind as K, TokenSet, primop_syntax},
};

use crate::{
    ExtendedTerm, app,
    ast::{
        Ast, LetBinding, MatchBranch, MergeKind, Node, Number, TryConvert, pattern::PatternData,
        primop::PrimOp, typ::Type,
    },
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
#[rustfmt::skip]
pub(super) const ATOM_START: TokenSet = IDENT.union(STRING_START).union(TokenSet::new(&[
    T!['('], T!['['], T!['{'], T!["[|"], T![null], T![true], T![false], K::NumLiteral,
    K::RawEnumTag, K::StrEnumTagBegin, T![Dyn], T![Number], T![Bool], T![String], T![_],
]));

/// Tokens that can start a term.
#[rustfmt::skip]
pub(super) const TERM_START: TokenSet = ATOM_START.union(TokenSet::new(&[
    T![-], T![!], T![let], T![fun], T![if], T![import], T![forall], T![match], K::PrimOp,
    T![Array],
]));

/// Binary operators (see [BinOp::of]).
#[rustfmt::skip]
pub(super) const BINARY_OPERATORS: TokenSet = TokenSet::new(&[
    T![++], T![@], T![*], T![/], T![%], T![+], T![-], T![&], T![|>], T![<], T![<=], T![>], T![>=],
    T![==], T![!=], T![&&], T![||], T![->],
]);

/// Operators that can be curried, as in `(+)`.
const CURRIED_OP: TokenSet = BINARY_OPERATORS
    .difference(TokenSet::new(&[T![->]]))
    .union(TokenSet::new(&[T![!], T![.]]));

/// Tokens that are identifiers (including contextual keywords).
pub(super) const IDENT: TokenSet = TokenSet::new(&[K::Identifier, T![or], T![as], T![include]]);

/// Tokens that are valid field names: identifiers and metadata keywords.
#[rustfmt::skip]
pub(super) const EXTENDED_IDENT: TokenSet = IDENT.union(TokenSet::new(&[
    T![doc], T![default], T![force], T![priority], T![optional], T![not_exported],
]));

/// Tokens that start a string (with interpolation).
pub(super) const STRING_START: TokenSet =
    TokenSet::new(&[T!['"'], K::MultiStringStart, K::SymbolicStringStart]);

/// Precedence levels of infix expressions, from the tightest to the loosest. `Neg` and `Not` are
/// the levels of the prefix operators `-` and `!`. See [BinOp::of] for the binary operators.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[rustfmt::skip]
enum Prec { Neg, Concat, Mul, Add, Not, Merge, Compare, Eq, And, Or, Arrow, Any }

/// A binary infix operator.
#[derive(Clone, Copy)]
enum BinOp {
    /// A strict primitive operator, `e1 op e2`.
    Strict(PrimOp),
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
    fn of(kind: K) -> Option<(Prec, BinOp)> {
        use BinOp::{Lazy, Strict};

        Some(match kind {
            T![++] => (Prec::Concat, Strict(PrimOp::StringConcat)),
            T![@] => (Prec::Concat, Strict(PrimOp::ArrayConcat)),
            T![*] => (Prec::Mul, Strict(PrimOp::Mult)),
            T![/] => (Prec::Mul, Strict(PrimOp::Div)),
            T![%] => (Prec::Mul, Strict(PrimOp::Modulo)),
            T![+] => (Prec::Add, Strict(PrimOp::Plus)),
            T![-] => (Prec::Add, Strict(PrimOp::Sub)),
            T![&] => (Prec::Merge, Strict(PrimOp::Merge(MergeKind::Standard))),
            T![|>] => (Prec::Merge, BinOp::ReverseApp),
            T![<] => (Prec::Compare, Strict(PrimOp::LessThan)),
            T![<=] => (Prec::Compare, Strict(PrimOp::LessOrEq)),
            T![>] => (Prec::Compare, Strict(PrimOp::GreaterThan)),
            T![>=] => (Prec::Compare, Strict(PrimOp::GreaterOrEq)),
            T![==] => (Prec::Eq, Strict(PrimOp::Eq)),
            T![!=] => (Prec::Eq, BinOp::NotEqual),
            T![&&] => (Prec::And, Lazy(PrimOp::BoolAnd)),
            T![||] => (Prec::Or, Lazy(PrimOp::BoolOr)),
            T![->] => (Prec::Arrow, BinOp::Arrow),
            _ => return None,
        })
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
        let result = self.recovering(|p| {
            if p.peek() != T![let] {
                return Ok(ExtendedTerm::Term(p.as_term(Self::uniterm)?));
            }

            let start = p.start();
            let (rec, bindings) = p.let_bindings()?;

            // A top-level let-binding binds a single identifier. Its documentation is dropped.
            if let [binding] = bindings.as_slice()
                && let (PatternData::Any(id), None) = (&binding.pattern.data, binding.pattern.alias)
                && !rec
                && p.peek() == K::Eof
            {
                let annotation = binding.metadata.annotation.clone();
                let value = annotation.attach_to_ast(p.alloc, binding.value.clone());
                return Ok(ExtendedTerm::ToplevelLet(*id, value));
            }

            let node = p.let_body(rec, bindings);
            Ok(ExtendedTerm::Term(p.term_from(node.into(), start)))
        });

        Ok(result.unwrap_or_else(ExtendedTerm::Term))
    }

    /// The root of the grammar: a term that hasn't been converted to a term or a type yet.
    pub(super) fn uniterm(&mut self) -> PResult<UniTerm<'ast>> {
        Ok(match self.peek() {
            T![let] => {
                let (rec, bindings) = self.let_bindings()?;
                self.let_body(rec, bindings).into()
            }
            T![fun] => self.fun()?.into(),
            T![if] => self.if_then_else().into(),
            T![import] => self.import()?.into(),
            T![forall] => self.spanned_type(Self::forall)?.into(),
            _ => self.annotated_infix_expr()?,
        })
    }

    /// `<infix expr> [<annotations>]`.
    fn annotated_infix_expr(&mut self) -> PResult<UniTerm<'ast>> {
        let start = self.start();
        let expr = self.infix_expr()?;

        if !self.at_any([T![|], T![:]]) {
            return Ok(expr);
        }

        let expr = self.term_from(expr, start);
        let annot = self.annot()?.unwrap_or_default();
        Ok(annot.attach_to_ast(self.alloc, expr).into())
    }

    /// `let [rec] <binding>,+`, up to the `in`. Returns whether the bindings are recursive.
    fn let_bindings(&mut self) -> PResult<(bool, Vec<LetBinding<'ast>>)> {
        self.bump(T![let]);
        self.open(T![in]);
        let rec = self.eat(T![rec]);
        let mut bindings = vec![self.let_binding()?];

        while self.eat(T![,]) && !self.at(T![in]) {
            bindings.push(self.let_binding()?);
        }

        Ok((rec, bindings))
    }

    /// `in <term>`, the end of a let-binding started by [Self::let_bindings].
    fn let_body(&mut self, rec: bool, bindings: Vec<LetBinding<'ast>>) -> Node<'ast> {
        self.close(T![in]);
        let body = self.term();
        self.node_or_error(mk_let(self.alloc, rec, bindings, body))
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
    fn fun(&mut self) -> PResult<Node<'ast>> {
        self.bump(T![fun]);
        let mut args = vec![self.pattern_fun()?];

        while !self.eat(T![=>]) {
            args.push(self.pattern_fun()?);
        }

        let body = self.term();
        Ok(self.alloc.fun(args, body))
    }

    // test_err recover_if_missing_then
    // if x 1 else 2

    /// `if <term> then <term> else <term>`.
    fn if_then_else(&mut self) -> Node<'ast> {
        self.bump(T![if]);
        let cond = self.term_until(T![then]);
        let then_branch = self.term_until(T![else]);
        let else_branch = self.term();

        self.alloc.if_then_else(cond, then_branch, else_branch)
    }

    /// `import "<path>"`, `import "<path>" as '<Format>` or `import <package>`.
    fn import(&mut self) -> PResult<Node<'ast>> {
        self.bump(T![import]);

        if self.at_any(IDENT) {
            let pkg = self.ident()?;
            return Ok(self.alloc.import_package(pkg.ident()));
        }

        let start = self.start();
        let path = self.standard_static_string()?;

        let import = if self.eat(T![as]) {
            let start = self.start();
            let format = self.enum_tag()?;
            mk_import_explicit(self.alloc, path, format, self.span_from(start))
        } else {
            mk_import_based_on_filename(self.alloc, path, self.span_from(start))
        };

        Ok(self.node_or_error(import))
    }

    // ---------------------------------------------------------------------------------------
    // Infix expressions
    // ---------------------------------------------------------------------------------------

    /// An infix expression, at the loosest precedence level: anything but annotated terms,
    /// let-bindings, functions, conditionals, imports and `forall`s. This is what can appear in a
    /// type annotation.
    pub(super) fn infix_expr(&mut self) -> PResult<UniTerm<'ast>> {
        self.infix(Prec::Any)
    }

    /// An infix expression whose operators all bind tighter than `limit`. We use Pratt parsing.
    ///
    /// Binary operators are left-associative: the operators of their right operand must bind
    /// tighter. The operand of a prefix operator may start with the same operator (`- - x`), and
    /// `->` is right-associative: their limit is the next level.
    fn infix(&mut self, limit: Prec) -> PResult<UniTerm<'ast>> {
        let start = self.start();

        let mut lhs: UniTerm = match self.peek() {
            T![-] if Prec::Neg < limit => {
                self.bump(T![-]);
                let operand = self.as_term(|p| p.infix(Prec::Concat))?;
                let zero = self.alloc.number(Number::ZERO);
                primop_app!(self.alloc, PrimOp::Sub, zero, operand).into()
            }
            T![!] if Prec::Not < limit => {
                self.bump(T![!]);
                let operand = self.as_term(|p| p.infix(Prec::Merge))?;
                primop_app!(self.alloc, PrimOp::BoolNot, operand).into()
            }
            _ => self.applicative()?,
        };

        loop {
            self.expecting(BINARY_OPERATORS);

            let (prec, op) = match BinOp::of(self.peek()) {
                Some((prec, op)) if prec < limit => (prec, op),
                _ => return Ok(lhs),
            };

            // The left operand is converted before consuming the operator, so that its position
            // ends before the operator.
            if let BinOp::Arrow = op {
                let domain = self.type_from(lhs, start);
                self.bump(T![->]);
                let codomain = self.as_type(|p| p.infix(Prec::Any))?;
                let (domain, codomain) = (self.alloc.alloc(domain), self.alloc.alloc(codomain));
                lhs = Type::from(TypeF::Arrow(domain, codomain)).into();
                continue;
            }

            let left = self.term_from(lhs, start);
            self.bump_any();
            let right = self.as_term(|p| p.infix(prec))?;
            let alloc = self.alloc;

            lhs = match op {
                BinOp::Strict(op) => primop_app!(alloc, op, left, right),
                BinOp::Lazy(op) => app!(alloc, primop_app!(alloc, op, left), right),
                BinOp::ReverseApp => app!(alloc, right, left),
                BinOp::NotEqual => {
                    let eq = primop_app!(alloc, PrimOp::Eq, left, right);
                    primop_app!(alloc, PrimOp::BoolNot, eq)
                }
                BinOp::Arrow => unreachable!("handled above"),
            }
            .into();
        }
    }

    // ---------------------------------------------------------------------------------------
    // Applications and atoms
    // ---------------------------------------------------------------------------------------

    /// An application `<head> <atom>*` (with possibly zero arguments).
    fn applicative(&mut self) -> PResult<UniTerm<'ast>> {
        let (head, head_pos) = self.spanned(Self::applicative_head)?;
        let head = head.with_pos(head_pos);

        let mut args = Vec::new();

        while self.at_any(ATOM_START) {
            args.push(self.as_term(Self::atom)?);
        }

        if args.is_empty() {
            return Ok(head);
        }

        // For a general application, we need the head to be a term. We don't support general type
        // applications yet - `Array T` is special cased as a type constructor.
        let head = self.convert_term(head, head_pos);

        // An enum tag applied to one argument is an enum variant, such as `'Foo {x = 1}`.
        Ok(match (&head.node, args.len()) {
            (Node::EnumVariant { tag, arg: None }, 1) => self.alloc.enum_variant(*tag, args.pop()),
            _ => self.alloc.app(head, args),
        }
        .into())
    }

    /// The head of an application: an atom, `Array <atom>`, a primitive operator applied to its
    /// arguments, or a `match` expression.
    fn applicative_head(&mut self) -> PResult<UniTerm<'ast>> {
        Ok(match self.peek() {
            T![Array] => self.spanned_type(Self::array_type)?.into(),
            K::PrimOp => self.primop_app()?.into(),
            // test_err recover_match_branch
            // match { 'A => 1, 'B =>, 'C => 3 }

            // test_err recover_match_branch_pattern
            // match { 'A => 1, { => 2, 'C => 3 }
            T![match] => {
                self.bump(T![match]);
                let branches = self.delimited(T!['{'], T!['}'], |p| {
                    p.list(List::MATCH_BRANCHES, Self::match_branch)
                })?;
                self.alloc.match_expr(branches).into()
            }
            _ => self.atom()?,
        })
    }

    /// A primitive operator applied to its arguments, such as `%array/map% f xs`.
    fn primop_app(&mut self) -> PResult<Ast<'ast>> {
        #[cfg(not(feature = "nix-experimental"))]
        let start = self.start();
        let Token::Normal(token) = self.bump(K::PrimOp) else {
            unreachable!()
        };

        // unwrap(): tokens of kind `PrimOp` always have a syntax (see `TokenKind::of`).
        let (op, arity) = match primop_syntax(&token).unwrap() {
            PrimOpSyntax::Unary(op) => (op, 1),
            PrimOpSyntax::Nary(op, arity) => (op, arity),
            PrimOpSyntax::EnumEmbed => (PrimOp::EnumEmbed(self.ident()?), 1),
            #[cfg(feature = "nix-experimental")]
            PrimOpSyntax::EvalNix => (PrimOp::EvalNix, 1),
            #[cfg(not(feature = "nix-experimental"))]
            PrimOpSyntax::EvalNix => {
                let error = crate::error::ParseError::DisabledFeature {
                    feature: String::from("nix-experimental"),
                    span: self.span_from(start),
                };
                let (_, pos) = self.spanned(Self::atom)?;
                return Ok(self.semantic_error(error, pos));
            }
        };

        let mut args = Vec::with_capacity(arity);
        for _ in 0..arity {
            args.push(self.as_term(Self::atom)?);
        }

        Ok(self.alloc.prim_op(op, args).into())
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
                let field = self.string()?;
                mk_access(self.alloc, field, record)
            } else {
                // A dynamic access, whose field is an error node.
                //
                // test_err recover_missing_field_access
                // let r = { a = 1 } in r. + 1
                let field = self.missing_field(dot_start);
                self.alloc.prim_op(PrimOp::RecordGet, [field, record])
            };

            atom = node.spanned(self.pos_from(start)).into();
        }

        Ok(atom)
    }

    /// An atom, without field accesses.
    fn atom_base(&mut self) -> PResult<UniTerm<'ast>> {
        Ok(match self.peek() {
            T!['('] if self.at_curried_op() => self.curried_op().into(),
            // A parenthesized term is a recovery point.
            //
            // test_err recover_parenthesized
            // f (1 +) 2
            T!['('] => self.delimited(T!['('], T![')'], |p| {
                Ok(p.recovering(Self::uniterm).unwrap_or_else(UniTerm::from))
            })?,
            K::NumLiteral => self.alloc.number(self.number_literal()).into(),
            T![null] => {
                self.bump(T![null]);
                Node::Null.into()
            }
            T![true] | T![false] => Node::Bool(self.boolean()).into(),
            T!['"'] | K::MultiStringStart | K::SymbolicStringStart => self.string()?.into(),
            K::Identifier | T![or] | T![as] | T![include] => UniTermNode::Var(self.ident()?).into(),
            T!['{'] if !self.at_dict_type() => {
                let (record, pos) = self.spanned(Self::uni_record)?;
                record.with_pos(pos).into()
            }
            K::RawEnumTag | K::StrEnumTagBegin => {
                let tag = self.enum_tag()?;
                Node::EnumVariant { tag, arg: None }.into()
            }
            // test_err recover_array_element
            // [1, 2 +, 3]
            T!['['] => {
                let elts = self.delimited(T!['['], T![']'], |p| {
                    p.list(List::ARRAY_ELEMENTS, |p| Ok(p.term()))
                })?;
                self.alloc.array(elts).into()
            }
            T![Dyn] | T![Number] | T![Bool] | T![String] | T!["[|"] | T!['{'] | T![_] => {
                self.spanned_type(Self::type_atom)?.into()
            }
            _ => {
                self.expecting(TERM_START);
                return Err(self.unexpected());
            }
        })
    }

    /// `(<op>)`, a curried operator.
    fn curried_op(&mut self) -> Ast<'ast> {
        self.bump(T!['(']);
        let start = self.start();
        let kind = self.peek();
        self.bump_any();
        let pos = self.pos_from(start);
        self.bump(T![')']);

        let node = match (kind, BinOp::of(kind)) {
            (T![.], _) => InfixOp(PrimOp::RecordGet).eta_expand(self.alloc, pos),
            (T![!], _) => InfixOp(PrimOp::BoolNot).eta_expand(self.alloc, pos),
            (_, Some((_, BinOp::Strict(op) | BinOp::Lazy(op)))) => {
                InfixOp(op).eta_expand(self.alloc, pos)
            }
            (_, Some((_, BinOp::ReverseApp))) => {
                ExtendedInfixOp::ReverseApp.eta_expand(self.alloc, pos)
            }
            (_, Some((_, BinOp::NotEqual))) => {
                ExtendedInfixOp::NotEqual.eta_expand(self.alloc, pos)
            }
            _ => unreachable!("not a curried operator"),
        };

        node.spanned(pos)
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

    /// `true` or `false`.
    pub(super) fn boolean(&mut self) -> bool {
        matches!(self.bump_any(), Token::Normal(NormalToken::True))
    }

    /// An identifier, including the contextual keywords `or`, `as` and `include`.
    pub(super) fn ident(&mut self) -> PResult<LocIdent> {
        self.ident_among(IDENT)
    }

    /// An identifier, or a metadata keyword (`doc`, `default`, etc.). Metadata keywords are valid
    /// field names.
    pub(super) fn extended_ident(&mut self) -> PResult<LocIdent> {
        self.ident_among(EXTENDED_IDENT)
    }

    /// An identifier whose token is one of `accepted`.
    fn ident_among(&mut self, accepted: TokenSet) -> PResult<LocIdent> {
        if !self.at_any(accepted) {
            return Err(self.unexpected());
        }

        let start = self.start();
        let label = match self.bump_any() {
            Token::Normal(NormalToken::Identifier(id)) => id,
            Token::Normal(NormalToken::Or) => "or",
            Token::Normal(NormalToken::As) => "as",
            Token::Normal(NormalToken::Include) => "include",
            Token::Normal(NormalToken::Doc) => "doc",
            Token::Normal(NormalToken::Default) => "default",
            Token::Normal(NormalToken::Force) => "force",
            Token::Normal(NormalToken::Priority) => "priority",
            Token::Normal(NormalToken::Optional) => "optional",
            Token::Normal(NormalToken::NotExported) => "not_exported",
            _ => unreachable!("not an identifier"),
        };

        Ok(self.spanned_ident(label, start))
    }
}
