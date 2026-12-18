//! Record literals (which may also be record types), field paths and metadata annotations.

use std::collections::HashSet;

use super::{
    List, PResult, Parser, Progress,
    expr::{EXTENDED_IDENT, STRING_START},
    tokens::{T, TokenKind as K},
};

use crate::{
    ast::{
        Annotation, Ast, LetMetadata, MergePriority, Node, Number,
        record::{FieldDef, FieldMetadata, FieldPathElem, Include},
        typ::RecordRows,
    },
    combine::CombineAlloc,
    error::ParseError,
    identifier::LocIdent,
    position::TermPos,
    typ::RecordRowsF,
    uniterm::UniRecord,
    utils::FieldDecl,
};

impl<'input, 'ast> Parser<'input, 'ast, '_> {
    /// `{ <field decl>,* [..] [; <tail>] }`: a record literal or a record type.
    pub(super) fn uni_record(&mut self) -> PResult<UniRecord<'ast>> {
        let (decls, pos_ellipsis, tail) = self.delimited(T!['{'], T!['}'], |p| {
            let (decls, ellipsis) = p.list_with_tail(
                List::RecordFields,
                Self::record_field,
                Self::record_ellipsis,
            )?;
            let tail = if p.at(T![;]) {
                Some(p.spanned(Self::record_tail)?)
            } else {
                None
            };

            Ok((decls, ellipsis.unwrap_or(TermPos::None), tail))
        })?;

        let (fields, includes) = self.split_field_decls(decls);

        Ok(UniRecord {
            fields,
            includes,
            tail,
            open: pos_ellipsis.is_def(),
            pos: TermPos::None,
            pos_ellipsis,
        })
    }

    // test_err recover_record_field_value
    // { a = 1, b = , c = 3 }

    // test_err recover_record_missing_comma
    // { a = 1 b = 2, c = 3 }

    // test_err recover_record_incomplete_path
    // { a.b. }

    /// A field declaration, as a recovery point: contrary to the items of other lists, a broken
    /// field isn't dropped, but replaced by a field whose path is an error node.
    fn record_field(&mut self) -> PResult<FieldDecl<'ast>> {
        Ok(self.recovering(Self::field_decl).unwrap_or_else(|error| {
            FieldDecl::Def(FieldDef {
                pos: error.pos,
                path: self.alloc.alloc_singleton(FieldPathElem::Expr(error)),
                metadata: Default::default(),
                value: None,
                #[cfg(feature = "incremental-experimental")]
                semantic_hash: Default::default(),
            })
        }))
    }

    /// `..`, which makes a record type open, if present. Returns its position.
    fn record_ellipsis(&mut self) -> PResult<Option<TermPos>> {
        let start = self.start();

        if self.eat(T![..]) {
            Ok(Some(self.pos_from(start)))
        } else {
            Ok(None)
        }
    }

    /// Split field declarations into field definitions and includes. Duplicate includes, and
    /// fields that are both defined and included, are reported. Duplicate includes are dropped.
    fn split_field_decls(
        &mut self,
        decls: Vec<FieldDecl<'ast>>,
    ) -> (Vec<FieldDef<'ast>>, Vec<Include<'ast>>) {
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

        (fields, includes)
    }

    /// `; <ident>` or `; Dyn`, the tail of a record type.
    fn record_tail(&mut self) -> PResult<RecordRows<'ast>> {
        self.bump(T![;]);

        if self.eat(T![Dyn]) {
            Ok(RecordRows(RecordRowsF::TailDyn))
        } else {
            Ok(RecordRows(RecordRowsF::TailVar(self.ident()?)))
        }
    }

    /// A field definition or an `include` declaration.
    fn field_decl(&mut self) -> PResult<FieldDecl<'ast>> {
        // test_err recover_incomplete_dict_type
        // x | { _ }

        // `{ _ : <type> }` and `{ _ | <type> }` are dictionary types (see `Parser::type_atom`). A
        // record starting with `_` is an incomplete dictionary type.
        if self.peek() == T![_] {
            self.bump(T![_]);
            self.expecting([T![:], T![|]].into());
            return Err(self.unexpected());
        }

        if self.at(T![include]) {
            match self.nth(1) {
                T!['['] => {
                    self.bump(T![include]);
                    let idents = self.delimited(T!['['], T![']'], |p| {
                        p.list(List::Includes, Self::extended_ident)
                    })?;

                    let list = idents
                        .into_iter()
                        .map(|ident| Include {
                            ident,
                            metadata: FieldMetadata::default(),
                        })
                        .collect();

                    return Ok(FieldDecl::IncludeList(list));
                }
                next if EXTENDED_IDENT.contains(next) => {
                    self.bump(T![include]);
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
        let value = self.after(T![=], |p| Ok(p.term()))?;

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

        while self.at(T![.]) {
            let dot_start = self.start();
            self.bump(T![.]);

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
            let (node, pos) = self.spanned(Self::string_chunks)?;
            Ok(FieldPathElem::expr(node.spanned(pos)))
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

    /// A series of type and contract annotations, as in `x : Number | Foo`.
    pub(super) fn annot(&mut self) -> PResult<Option<Annotation<'ast>>> {
        self.combined(|p| p.type_annot_atom(true))
    }

    /// A series of let-binding annotations: types, contracts and documentation.
    pub(super) fn let_annot(&mut self) -> PResult<Option<LetMetadata<'ast>>> {
        self.combined(|p| {
            if p.eat_pair(T![|], T![doc]) {
                let doc = p.static_string()?;
                Ok(Some(LetMetadata {
                    doc: Some(p.alloc.alloc_str(&doc)),
                    ..Default::default()
                }))
            } else {
                Ok(p.type_annot_atom(true)?.map(|annotation| LetMetadata {
                    annotation,
                    ..Default::default()
                }))
            }
        })
    }

    /// A series of field annotations: types, contracts, documentation, priorities, etc. If
    /// `fixed` is set, the type variables of the types and contracts are fixed right away.
    pub(super) fn field_annot(&mut self, fixed: bool) -> PResult<Option<FieldMetadata<'ast>>> {
        self.combined(|p| p.field_annot_atom(fixed))
    }

    /// A single field annotation, if present.
    fn field_annot_atom(&mut self, fixed: bool) -> PResult<Option<FieldMetadata<'ast>>> {
        let metadata = if self.eat_pair(T![|], T![doc]) {
            let doc = self.static_string()?;

            FieldMetadata::from(LetMetadata {
                doc: Some(self.alloc.alloc_str(&doc)),
                ..Default::default()
            })
        } else if self.eat_pair(T![|], T![default]) {
            FieldMetadata {
                priority: MergePriority::Bottom,
                ..Default::default()
            }
        } else if self.eat_pair(T![|], T![force]) {
            FieldMetadata {
                priority: MergePriority::Top,
                ..Default::default()
            }
        } else if self.eat_pair(T![|], T![priority]) {
            FieldMetadata {
                priority: MergePriority::Numeral(self.signed_number()?),
                ..Default::default()
            }
        } else if self.eat_pair(T![|], T![optional]) {
            FieldMetadata {
                opt: true,
                ..Default::default()
            }
        } else if self.eat_pair(T![|], T![not_exported]) {
            FieldMetadata {
                not_exported: true,
                ..Default::default()
            }
        } else if self.at(T![|]) || self.at(T![:]) {
            // unwrap(): we've just checked that the current token is `|` or `:`.
            let annotation = self.type_annot_atom(fixed)?.unwrap();

            FieldMetadata::from(LetMetadata {
                annotation,
                ..Default::default()
            })
        } else {
            return Ok(None);
        };

        Ok(Some(metadata))
    }

    /// `| <type>` or `: <type>`, a contract or type annotation, if present.
    fn type_annot_atom(&mut self, fixed: bool) -> PResult<Option<Annotation<'ast>>> {
        let is_contract = match self.peek() {
            T![|] => true,
            T![:] => false,
            _ => return Ok(None),
        };

        self.bump_any();
        let typ = if fixed {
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

    /// Parse annotations with `atom` until it returns `None`, and combine them.
    fn combined<M: CombineAlloc<'ast> + Default>(
        &mut self,
        mut atom: impl FnMut(&mut Self) -> PResult<Option<M>>,
    ) -> PResult<Option<M>> {
        let mut result: Option<M> = None;
        let mut progress = Progress::default();

        loop {
            progress.check(self);

            let Some(next) = atom(self)? else {
                return Ok(result);
            };

            result = Some(M::combine(self.alloc, result.unwrap_or_default(), next));
        }
    }

    /// A number literal, possibly preceded by `-`.
    pub(super) fn signed_number(&mut self) -> PResult<Number> {
        let negative = self.eat(T![-]);

        if !self.at(K::NumLiteral) {
            return Err(self.unexpected());
        }

        let value = self.number_literal();
        Ok(if negative { -value } else { value })
    }
}
