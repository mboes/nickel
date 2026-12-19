//! Comma-separated lists.

use std::convert::Infallible;

use super::{
    ParseResult, Parser,
    tokens::{T, TokenKind, TokenSet},
};

/// A comma-separated list of the grammar, which may have a trailing comma (see
/// [Parser::parse_list]).
#[derive(Clone, Copy)]
pub(super) struct List {
    /// The tokens that end the list, which aren't consumed: the closing delimiter, and what may
    /// follow the last item.
    ends: TokenSet,
    /// Whether the items are recovery points. In such a list, a broken item is reported and
    /// dropped (unless the item handles the error itself), and a missing comma is reported and
    /// skipped (see [Parser::list_separator]). Otherwise, errors propagate to the enclosing
    /// recovery point, and a missing comma ends the list.
    recovers: bool,
}

#[rustfmt::skip]
impl List {
    pub(super) const MATCH_BRANCHES: List = List::recovering(&[T!['}']]);
    pub(super) const ARRAY_ELEMENTS: List = List::recovering(&[T![']']]);
    pub(super) const ENUM_ROWS: List = List::recovering(&[T!["|]"], T![;]]);
    pub(super) const RECORD_FIELDS: List = List::recovering(&[T!['}'], T![;]]);
    pub(super) const INCLUDES: List = List::strict(&[T![']']]);
    // A broken pattern breaks the construct that contains it.
    pub(super) const RECORD_PATTERN_FIELDS: List = List::strict(&[T!['}']]);
    pub(super) const ARRAY_PATTERN_ELEMENTS: List = List::strict(&[T![']']]);

    /// A list whose items are recovery points.
    const fn recovering(ends: &[TokenKind]) -> List {
        List { ends: TokenSet::new(ends), recovers: true }
    }

    /// A list that is broken by a broken item.
    const fn strict(ends: &[TokenKind]) -> List {
        List { ends: TokenSet::new(ends), recovers: false }
    }
}

impl Parser<'_, '_, '_> {
    /// Parse `item,*`, up to one of the tokens that end `list`, which isn't consumed (see [List]).
    pub(super) fn parse_list<T>(
        &mut self,
        list: List,
        item: impl FnMut(&mut Self) -> ParseResult<T>,
    ) -> ParseResult<Vec<T>> {
        let (items, _) = self.parse_list_with_tail(list, item, |_| Ok(None::<Infallible>))?;
        Ok(items)
    }

    /// Parse `(item ",")* (item | tail)?` (see [List]): a list that may end with a special element,
    /// such as the `..` of a record pattern. Where an item may start, `tail` parses the tail if
    /// it's there, or returns `None`.
    pub(super) fn parse_list_with_tail<T, U>(
        &mut self,
        list: List,
        mut item: impl FnMut(&mut Self) -> ParseResult<T>,
        mut tail: impl FnMut(&mut Self) -> ParseResult<Option<U>>,
    ) -> ParseResult<(Vec<T>, Option<U>)> {
        let mut items = Vec::new();

        while !self.at(list.ends) {
            if let Some(tail) = tail(self)? {
                return Ok((items, Some(tail)));
            }

            if list.recovers {
                if let Ok(item) = self.recovering(&mut item) {
                    items.push(item);
                }

                if !self.list_separator(list.ends) {
                    break;
                }
            } else {
                items.push(item(self)?);

                if !self.eat(T![,]) {
                    break;
                }
            }
        }

        Ok((items, None))
    }

    // test_err recover_list_separator
    // [1, 2 ; 3, 4]

    /// After an item of a list, consume the comma and return `true` if the list continues. Return
    /// `false` at one of the tokens `ends` that end the list. On any other token, report an error
    /// and skip to the next comma (or the end of the list).
    fn list_separator(&mut self, ends: TokenSet) -> bool {
        if self.eat(T![,]) {
            return true;
        }

        if self.at(ends) {
            return false;
        }

        self.report_unexpected();
        self.synchronize();
        self.eat(T![,])
    }
}
