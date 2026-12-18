//! Annotations: types, contracts and metadata.

use super::{PResult, Parser, tokens::T};

use crate::{
    ast::{Annotation, LetMetadata, MergePriority, record::FieldMetadata, typ::Type},
    combine::CombineAlloc,
};

impl<'input, 'ast> Parser<'input, 'ast, '_> {
    /// A series of type and contract annotations, as in `x : Number | Foo`.
    pub(super) fn annot(&mut self) -> PResult<Option<Annotation<'ast>>> {
        self.combined(|p| p.type_annot_atom(Self::fixed_type))
    }

    /// A series of let-binding annotations: types, contracts and documentation.
    pub(super) fn let_annot(&mut self) -> PResult<Option<LetMetadata<'ast>>> {
        self.combined(|p| {
            let mut metadata = LetMetadata::default();

            if p.eat_pair(T![|], T![doc]) {
                metadata.doc = Some(p.doc()?);
            } else if let Some(annotation) = p.type_annot_atom(Self::fixed_type)? {
                metadata.annotation = annotation;
            } else {
                return Ok(None);
            }

            Ok(Some(metadata))
        })
    }

    /// A series of field annotations: types, contracts, documentation, priorities, etc. The types
    /// and contracts are parsed with `typ`.
    pub(super) fn field_annot(
        &mut self,
        typ: fn(&mut Self) -> PResult<Type<'ast>>,
    ) -> PResult<Option<FieldMetadata<'ast>>> {
        self.combined(|p| p.field_annot_atom(typ))
    }

    /// A single field annotation, if present.
    fn field_annot_atom(
        &mut self,
        typ: fn(&mut Self) -> PResult<Type<'ast>>,
    ) -> PResult<Option<FieldMetadata<'ast>>> {
        if !self.at([T![|], T![:]]) {
            return Ok(None);
        }

        let mut metadata = FieldMetadata::default();

        if self.eat_pair(T![|], T![doc]) {
            metadata.doc = Some(self.doc()?);
        } else if self.eat_pair(T![|], T![default]) {
            metadata.priority = MergePriority::Bottom;
        } else if self.eat_pair(T![|], T![force]) {
            metadata.priority = MergePriority::Top;
        } else if self.eat_pair(T![|], T![priority]) {
            metadata.priority = MergePriority::Numeral(self.signed_number()?);
        } else if self.eat_pair(T![|], T![optional]) {
            metadata.opt = true;
        } else if self.eat_pair(T![|], T![not_exported]) {
            metadata.not_exported = true;
        } else {
            metadata.annotation = self.type_annot_atom(typ)?.unwrap_or_default();
        }

        Ok(Some(metadata))
    }

    /// The string following `| doc`.
    fn doc(&mut self) -> PResult<&'ast str> {
        let doc = self.static_string()?;
        Ok(self.alloc.alloc_str(&doc))
    }

    /// `| <type>` or `: <type>`, a contract or type annotation, if present.
    fn type_annot_atom(
        &mut self,
        typ: fn(&mut Self) -> PResult<Type<'ast>>,
    ) -> PResult<Option<Annotation<'ast>>> {
        let kind = self.peek();

        if !matches!(kind, T![|] | T![:]) {
            return Ok(None);
        }

        self.bump(kind);
        let typ = typ(self)?;

        let mut annotation = Annotation::default();
        if kind == T![:] {
            annotation.typ = Some(typ);
        } else {
            annotation.contracts = self.alloc.alloc_singleton(typ);
        }

        Ok(Some(annotation))
    }

    /// Parse annotations with `atom` until it returns `None`, and combine them.
    fn combined<M: CombineAlloc<'ast> + Default>(
        &mut self,
        mut atom: impl FnMut(&mut Self) -> PResult<Option<M>>,
    ) -> PResult<Option<M>> {
        let mut result: Option<M> = None;

        while let Some(next) = atom(self)? {
            result = Some(M::combine(self.alloc, result.unwrap_or_default(), next));
        }

        Ok(result)
    }
}
