//! Record literals (which may also be record types), field paths and metadata annotations.

use std::collections::HashSet;

use super::{
    PResult, Parser,
    expr::{EXTENDED_IDENT, STRING_START},
    tokens::{TokenKind as K, TokenSet},
};

use crate::{
    ast::{
        Annotation, Ast, LetMetadata, MergePriority, Node, Number,
        record::{FieldDef, FieldMetadata, FieldPathElem, Include},
        typ::{RecordRows, Type},
    },
    combine::CombineAlloc,
    error::ParseError,
    identifier::LocIdent,
    lexer::{NormalToken, Token},
    position::TermPos,
    typ::RecordRowsF,
    uniterm::UniRecord,
    utils::FieldDecl,
};

impl<'input, 'ast> Parser<'input, 'ast, '_> {
    /// `{ <field decl>, ..., [..] [; <tail>] }`: a record literal or a record type.
    pub(super) fn uni_record(&mut self) -> PResult<UniRecord<'ast>> {
        self.expect(K::LBrace)?;
        self.open(K::RBrace);

        let mut decls = Vec::new();
        let mut pos_ellipsis = TermPos::None;

        while !self.at(K::RBrace) && !self.at(K::Semicolon) {
            if self.at(K::Ellipsis) {
                let start = self.start();
                self.bump();
                pos_ellipsis = self.pos_from(start);
                break;
            }

            // test_err recover_record_field_value
            // { a = 1, b = , c = 3 }

            // test_err recover_record_missing_comma
            // { a = 1 b = 2, c = 3 }

            // test_err recover_record_incomplete_path
            // { a.b. }

            // A field is a recovery point: a broken field is replaced by a field whose path is an
            // error node.
            let start = self.start();
            let depth = self.delims.len();

            match self.field_decl() {
                Ok(decl) => decls.push(decl),
                Err(error) => {
                    let error = self.recover(error, start, depth);

                    decls.push(FieldDecl::Def(FieldDef {
                        pos: error.pos,
                        path: self.alloc.alloc_singleton(FieldPathElem::Expr(error)),
                        metadata: Default::default(),
                        value: None,
                        #[cfg(feature = "incremental-experimental")]
                        semantic_hash: Default::default(),
                    }));
                }
            }

            if !self.list_separator(K::Comma, TokenSet::new(&[K::RBrace, K::Semicolon])) {
                break;
            }
        }

        let tail = if self.at(K::Semicolon) {
            let start = self.start();
            self.bump();

            let rows = if self.eat(K::Dyn) {
                RecordRows(RecordRowsF::TailDyn)
            } else {
                RecordRows(RecordRowsF::TailVar(self.ident()?))
            };

            Some((rows, self.pos_from(start)))
        } else {
            None
        };

        self.close(K::RBrace);

        // We expect `includes` to be much less common than field definitions, and `includes` to
        // be at most a few fields.
        let mut fields = Vec::with_capacity(decls.len());
        let mut includes: Vec<Include<'ast>> = Vec::new();

        // For now, we don't accept piecewise definitions involving both an include and a field
        // definition. We maintain a set of definitions and includes that we've seen and check at
        // the end that the intersection is empty.
        //
        // Note that `LocIdent`'s hash function doesn't take the location into account, only the
        // identifier, which is what we want.
        let mut defs_seen: HashSet<LocIdent> = HashSet::new();
        let mut includes_seen: HashSet<LocIdent> = HashSet::new();

        // Duplicate declarations are reported, and the duplicate includes are dropped.
        let mut errors = Vec::new();

        let mut handle_include = |include: Include<'ast>| {
            if let Some(prev_id) = includes_seen.get(&include.ident) {
                errors.push(ParseError::MultipleFieldDecls {
                    ident: include.ident.ident(),
                    // unwrap(): positions are defined for freshly parsed identifiers.
                    include_span: prev_id.pos.unwrap(),
                    other_span: include.ident.pos.unwrap(),
                });
            } else {
                includes_seen.insert(include.ident);
                includes.push(include);
            }
        };

        for decl in decls {
            match decl {
                FieldDecl::Def(field_def) => {
                    defs_seen.extend(field_def.root_as_ident());
                    fields.push(field_def);
                }
                FieldDecl::Include(include) => handle_include(include),
                FieldDecl::IncludeList(list) => list.into_iter().for_each(&mut handle_include),
            }
        }

        for error in errors {
            self.report_semantic(error);
        }

        if let Some(id) = defs_seen.intersection(&includes_seen).next() {
            self.report_semantic(ParseError::MultipleFieldDecls {
                ident: id.ident(),
                // unwrap(): the identifier is in both sets since it's in the intersection, and
                // positions are defined for freshly parsed identifiers.
                include_span: includes_seen.get(id).unwrap().pos.unwrap(),
                other_span: defs_seen.get(id).unwrap().pos.unwrap(),
            });
        }

        Ok(UniRecord {
            fields,
            includes,
            tail,
            open: pos_ellipsis.is_def(),
            pos: TermPos::None,
            pos_ellipsis,
        })
    }

    /// A field definition or an `include` declaration.
    fn field_decl(&mut self) -> PResult<FieldDecl<'ast>> {
        // test_err recover_incomplete_dict_type
        // x | { _ }

        // `{ _ : <type> }` and `{ _ | <type> }` are dictionary types (see `Parser::type_atom`). A
        // record starting with `_` is an incomplete dictionary type.
        if self.peek() == K::Underscore {
            self.bump();
            self.expecting(TokenSet::new(&[K::Colon, K::Pipe]));
            return Err(self.unexpected());
        }

        if self.at(K::Include) {
            match self.nth(1) {
                K::LBracket => {
                    self.bump();
                    self.bump();
                    self.open(K::RBracket);
                    let mut list = Vec::new();

                    while !self.at(K::RBracket) {
                        let ident = self.extended_ident()?;
                        list.push(Include {
                            ident,
                            metadata: FieldMetadata::default(),
                        });

                        if !self.eat(K::Comma) {
                            break;
                        }
                    }

                    self.close(K::RBracket);
                    return Ok(FieldDecl::IncludeList(list));
                }
                next if EXTENDED_IDENT.contains(next) => {
                    self.bump();
                    let ident = self.extended_ident()?;
                    // We use a fixed type here: a record literal with an include expression will
                    // never be interpreted as a record type, so we can fix its annotation right
                    // away.
                    let metadata = self.field_annot(true)?.unwrap_or_default();
                    return Ok(FieldDecl::Include(Include { ident, metadata }));
                }
                // Otherwise, `include` is the name of a field.
                _ => (),
            }
        }

        let start = self.start();
        let path = self.field_path()?;
        // This is the only place where we don't fix the type variables of an annotation right
        // away: the record might be a record type.
        let metadata = self.field_annot(false)?.unwrap_or_default();
        let value = if self.eat(K::Equals) {
            Some(self.term())
        } else {
            None
        };

        Ok(FieldDecl::Def(FieldDef {
            path: self.alloc.alloc_many(path),
            metadata,
            value,
            pos: self.pos_from(start),
            #[cfg(feature = "incremental-experimental")]
            semantic_hash: Default::default(),
        }))
    }

    /// A field path, as in `{foo."bar bar".baz = "value"}`.
    ///
    /// A missing element after a `.` is reported, and becomes an error node.
    fn field_path(&mut self) -> PResult<Vec<FieldPathElem<'ast>>> {
        let mut path = vec![self.field_path_elem()?];

        while self.at(K::Dot) {
            let dot_start = self.start();
            self.bump();

            if self.at_any(STRING_START) || self.at_any(EXTENDED_IDENT) {
                path.push(self.field_path_elem()?);
            } else {
                // test_err recover_missing_field_path_elem
                // { a.b. = 1, c = 2 }
                path.push(FieldPathElem::Expr(self.missing_field(dot_start)));
                break;
            }
        }

        Ok(path)
    }

    fn field_path_elem(&mut self) -> PResult<FieldPathElem<'ast>> {
        if self.at_any(STRING_START) {
            let start = self.start();
            let node = self.string_chunks()?;
            Ok(FieldPathElem::expr(node.spanned(self.pos_from(start))))
        } else {
            Ok(FieldPathElem::Ident(self.extended_ident()?))
        }
    }

    /// A field path without interpolation.
    pub(super) fn static_field_path(&mut self) -> PResult<Vec<LocIdent>> {
        let start = self.start();
        let path = self.field_path()?;
        let span = self.span_from(start);

        path.into_iter()
            .map(|elem| match elem {
                FieldPathElem::Ident(ident) => Ok(ident),
                FieldPathElem::Expr(Ast {
                    node: Node::ParseError(error),
                    ..
                }) => Err((*error).clone()),
                // `FieldPathElem::expr` already turns static strings into identifiers: this is
                // actual interpolation.
                FieldPathElem::Expr(expr) => Err(ParseError::InterpolationInStaticPath {
                    input: String::new(),
                    path_elem_span: expr.pos.into_opt().unwrap_or(span),
                }),
            })
            .collect()
    }

    // ---------------------------------------------------------------------------------------
    // Annotations
    // ---------------------------------------------------------------------------------------

    /// If the next token is `|` or `:` followed by a type, a type or contract annotation.
    fn type_annot_atom(&mut self, fixed: bool) -> PResult<Option<Annotation<'ast>>> {
        let is_contract = match self.peek() {
            K::Pipe => true,
            K::Colon => false,
            _ => return Ok(None),
        };

        self.bump();
        let typ: Type<'ast> = if fixed {
            self.fixed_type()?
        } else {
            self.typ()?
        };

        Ok(Some(if is_contract {
            Annotation {
                contracts: self.alloc.alloc_singleton(typ),
                ..Default::default()
            }
        } else {
            Annotation {
                typ: Some(typ),
                ..Default::default()
            }
        }))
    }

    /// A series of type and contract annotations, as in `x : Number | Foo`.
    pub(super) fn annot(&mut self) -> PResult<Option<Annotation<'ast>>> {
        let mut result: Option<Annotation<'ast>> = None;

        while let Some(annot) = self.type_annot_atom(true)? {
            result = Some(CombineAlloc::combine(
                self.alloc,
                result.unwrap_or_default(),
                annot,
            ));
        }

        Ok(result)
    }

    /// A series of let-binding annotations: types, contracts and documentation.
    pub(super) fn let_annot(&mut self) -> PResult<Option<LetMetadata<'ast>>> {
        let mut result: Option<LetMetadata<'ast>> = None;

        loop {
            let atom = if self.at(K::Pipe) && self.nth(1) == K::Doc {
                self.bump();
                self.bump();
                let doc = self.static_string()?;

                LetMetadata {
                    doc: Some(self.alloc.alloc_str(&doc)),
                    ..Default::default()
                }
            } else if let Some(annotation) = self.type_annot_atom(true)? {
                LetMetadata {
                    annotation,
                    ..Default::default()
                }
            } else {
                return Ok(result);
            };

            result = Some(CombineAlloc::combine(
                self.alloc,
                result.unwrap_or_default(),
                atom,
            ));
        }
    }

    /// A series of field annotations: types, contracts, documentation, priorities, etc. If
    /// `fixed` is set, the type variables of the types and contracts are fixed right away.
    pub(super) fn field_annot(&mut self, fixed: bool) -> PResult<Option<FieldMetadata<'ast>>> {
        let mut result: Option<FieldMetadata<'ast>> = None;

        loop {
            let atom = if self.at(K::Pipe) {
                match self.nth(1) {
                    K::Doc => {
                        self.bump();
                        self.bump();
                        let doc = self.static_string()?;

                        FieldMetadata::from(LetMetadata {
                            doc: Some(self.alloc.alloc_str(&doc)),
                            ..Default::default()
                        })
                    }
                    K::Default => {
                        self.bump();
                        self.bump();
                        FieldMetadata {
                            priority: MergePriority::Bottom,
                            ..Default::default()
                        }
                    }
                    K::Force => {
                        self.bump();
                        self.bump();
                        FieldMetadata {
                            priority: MergePriority::Top,
                            ..Default::default()
                        }
                    }
                    K::Priority => {
                        self.bump();
                        self.bump();
                        FieldMetadata {
                            priority: MergePriority::Numeral(self.signed_number()?),
                            ..Default::default()
                        }
                    }
                    K::Optional => {
                        self.bump();
                        self.bump();
                        FieldMetadata {
                            opt: true,
                            ..Default::default()
                        }
                    }
                    K::NotExported => {
                        self.bump();
                        self.bump();
                        FieldMetadata {
                            not_exported: true,
                            ..Default::default()
                        }
                    }
                    _ => self.type_field_annot_atom(fixed)?,
                }
            } else if self.at(K::Colon) {
                self.type_field_annot_atom(fixed)?
            } else {
                return Ok(result);
            };

            result = Some(CombineAlloc::combine(
                self.alloc,
                result.unwrap_or_default(),
                atom,
            ));
        }
    }

    fn type_field_annot_atom(&mut self, fixed: bool) -> PResult<FieldMetadata<'ast>> {
        // unwrap(): the caller checked that the current token is `|` or `:`.
        let annotation = self.type_annot_atom(fixed)?.unwrap();

        Ok(FieldMetadata::from(LetMetadata {
            annotation,
            ..Default::default()
        }))
    }

    /// A number literal, possibly preceded by `-`.
    pub(super) fn signed_number(&mut self) -> PResult<Number> {
        let negative = self.eat(K::Minus);

        if !self.at(K::NumLiteral) {
            return Err(self.unexpected());
        }

        let value = match self.bump() {
            Token::Normal(
                NormalToken::DecNumLiteral(n)
                | NormalToken::HexNumLiteral(n)
                | NormalToken::OctNumLiteral(n)
                | NormalToken::BinNumLiteral(n),
            ) => n,
            _ => unreachable!(),
        };

        Ok(if negative { -value } else { value })
    }
}
