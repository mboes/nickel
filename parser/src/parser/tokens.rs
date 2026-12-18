//! Token kinds: a compact, fieldless view of the lexer's tokens used for dispatching and lookahead,
//! and the table of primitive operators.

use crate::{
    ast::{RecordOpKind, primop::PrimOp},
    lexer::{MultiStringToken, NormalToken, StringToken, Token},
};

/// Define [TokenKind] from a table. Each row has the name of the kind, its spelling (for keywords
/// and punctuation) and its description in error messages. A row with a spelling also defines
/// `T![<spelling>]`, and the conversion from the lexer's token, which must have the same name.
macro_rules! token_kinds {
    ($($(#[$attr:meta])* $kind:ident $([$($spelling:tt)+])? $description:literal,)*) => {
        /// The kind of a token, without its data. The ~120 primitive operator tokens
        /// (`%array/map%`, ...) all have the kind [TokenKind::PrimOp]: see [primop_syntax] to know
        /// which operator it is.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[repr(u8)]
        pub(crate) enum TokenKind {
            $($(#[$attr])* $kind,)*
        }

        /// The kind of a keyword or punctuation token, written as it appears in the source:
        /// `T![let]`, `T![=>]`. Brackets and quotes are quoted: `T!['{']`, `T!["[|"]`.
        macro_rules! T {
            $($([$($spelling)+] => { $crate::parser::tokens::TokenKind::$kind };)?)*
        }

        pub(crate) use T;

        impl TokenKind {
            /// All the token kinds, in declaration order.
            const ALL: &[TokenKind] = &[$(TokenKind::$kind),*];

            /// The kind of a keyword or punctuation token.
            fn of_spelled(token: &NormalToken<'_>) -> Option<TokenKind> {
                match token {
                    $($(NormalToken::$kind => Some(T![$($spelling)+]),)?)*
                    _ => None,
                }
            }

            /// A short description of the token kind, for error messages.
            pub(crate) fn description(self) -> &'static str {
                match self {
                    $(TokenKind::$kind => $description,)*
                }
            }
        }
    };
}

token_kinds! {
    // Identifiers and contextual keywords (keywords that are valid identifiers)
    Identifier "identifier",
    Or [or] "`or`",
    As [as] "`as`",
    Include [include] "`include`",

    // Literals
    NumLiteral "number literal",
    RawEnumTag "enum tag",
    /// `'"`, the start of a quoted enum tag such as `'"some tag"`.
    StrEnumTagBegin "enum tag",

    // Builtin types
    Dyn [Dyn] "`Dyn`",
    Number [Number] "`Number`",
    Bool [Bool] "`Bool`",
    String [String] "`String`",
    Array [Array] "`Array`",

    // Keywords
    If [if] "`if`",
    Then [then] "`then`",
    Else [else] "`else`",
    Forall [forall] "`forall`",
    In [in] "`in`",
    Let [let] "`let`",
    Rec [rec] "`rec`",
    Match [match] "`match`",
    Null [null] "`null`",
    True [true] "`true`",
    False [false] "`false`",
    Fun [fun] "`fun`",
    Import [import] "`import`",

    // Metadata keywords
    Default [default] "`default`",
    Doc [doc] "`doc`",
    Optional [optional] "`optional`",
    Priority [priority] "`priority`",
    Force [force] "`force`",
    NotExported [not_exported] "`not_exported`",

    // Punctuation and operators
    QuestionMark [?] "`?`",
    Comma [,] "`,`",
    Semicolon [;] "`;`",
    Colon [:] "`:`",
    Equals [=] "`=`",
    NotEquals [!=] "`!=`",
    Ampersand [&] "`&`",
    Dot [.] "`.`",
    Plus [+] "`+`",
    Minus [-] "`-`",
    Times [*] "`*`",
    Div [/] "`/`",
    Percent [%] "`%`",
    DoublePlus [++] "`++`",
    DoubleEq [==] "`==`",
    At [@] "`@`",
    DoubleAnd [&&] "`&&`",
    DoublePipe [||] "`||`",
    Bang [!] "`!`",
    Ellipsis [..] "`..`",
    Pipe [|] "`|`",
    RightPipe [|>] "`|>`",
    SimpleArrow [->] "`->`",
    DoubleArrow [=>] "`=>`",
    Underscore [_] "`_`",
    LBrace ['{'] "`{`",
    RBrace ['}'] "`}`",
    LBracket ['['] "`[`",
    RBracket [']'] "`]`",
    LParen ['('] "`(`",
    RParen [')'] "`)`",
    LAngleBracket [<] "`<`",
    LessOrEq [<=] "`<=`",
    RAngleBracket [>] "`>`",
    GreaterOrEq [>=] "`>=`",
    EnumOpen ["[|"] "`[|`",
    EnumClose ["|]"] "`|]`",

    PrimOp "primitive operator",

    // Strings. The lexer emits the closing `"` of a standard string (or of a quoted enum tag) as
    // a `DoubleQuote`, whether it's in string mode or not.
    DoubleQuote ['"'] "`\"`",
    /// `m%"`
    MultiStringStart "`m%\"`",
    /// `<prefix>-s%"`
    SymbolicStringStart "symbolic string",
    /// A literal part of a string, or an escaped character.
    StrLiteral "string content",
    /// `%{` in a string (with the right number of `%` in a multiline string).
    Interpolation "`%{`",
    /// `"%` (with the right number of `%`).
    MultiStrEnd "`\"%`",

    /// A token the parser never expects, such as the reserved `%rec_force%`.
    Unexpected "unexpected token",
    /// A lexical error.
    LexError "invalid token",
    /// The end of the input.
    Eof "end of input",
}

impl TokenKind {
    pub(crate) fn of(token: &Token<'_>) -> TokenKind {
        use TokenKind as K;

        match token {
            Token::Normal(token) => match token {
                NormalToken::Identifier(_) => K::Identifier,
                NormalToken::DecNumLiteral(_)
                | NormalToken::HexNumLiteral(_)
                | NormalToken::OctNumLiteral(_)
                | NormalToken::BinNumLiteral(_) => K::NumLiteral,
                NormalToken::RawEnumTag(_) => K::RawEnumTag,
                NormalToken::StrEnumTagBegin => K::StrEnumTagBegin,
                NormalToken::MultiStringStart(_) => K::MultiStringStart,
                NormalToken::SymbolicStringStart(_) => K::SymbolicStringStart,
                token => match K::of_spelled(token) {
                    Some(kind) => kind,
                    None if primop_syntax(token).is_some() => K::PrimOp,
                    None => K::Unexpected,
                },
            },
            Token::Str(StringToken::Literal(_) | StringToken::EscapedChar(_))
            | Token::MultiStr(MultiStringToken::Literal(_)) => K::StrLiteral,
            Token::Str(StringToken::Interpolation)
            | Token::MultiStr(MultiStringToken::Interpolation) => K::Interpolation,
            Token::MultiStr(MultiStringToken::End) => K::MultiStrEnd,
            // The lexer converts the other string tokens to one of the above, or to an error.
            Token::Str(_) | Token::MultiStr(_) => K::Unexpected,
        }
    }
}

/// A set of [TokenKind]s.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct TokenSet(u128);

const _: () = assert!(
    (TokenKind::Eof as u8) < 128,
    "TokenSet can't represent all token kinds"
);

impl From<TokenKind> for TokenSet {
    fn from(kind: TokenKind) -> TokenSet {
        TokenSet::new(&[kind])
    }
}

impl<const N: usize> From<[TokenKind; N]> for TokenSet {
    fn from(kinds: [TokenKind; N]) -> TokenSet {
        TokenSet::new(&kinds)
    }
}

impl TokenSet {
    pub(crate) const fn new(kinds: &[TokenKind]) -> TokenSet {
        let mut bits = 0u128;
        let mut idx = 0;

        while idx < kinds.len() {
            bits |= 1 << (kinds[idx] as u8);
            idx += 1;
        }

        TokenSet(bits)
    }

    pub(crate) const fn union(self, other: TokenSet) -> TokenSet {
        TokenSet(self.0 | other.0)
    }

    pub(crate) const fn contains(self, kind: TokenKind) -> bool {
        self.0 & (1 << (kind as u8)) != 0
    }

    pub(crate) const fn difference(self, other: TokenSet) -> TokenSet {
        TokenSet(self.0 & !other.0)
    }

    /// Whether all the kinds of `other` are in this set.
    pub(crate) const fn contains_all(self, other: TokenSet) -> bool {
        self.0 & other.0 == other.0
    }

    pub(crate) const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub(crate) fn insert(&mut self, kind: TokenKind) {
        self.0 |= 1 << (kind as u8);
    }

    /// The token kinds of the set, in declaration order.
    pub(crate) fn iter(self) -> impl Iterator<Item = TokenKind> {
        TokenKind::ALL
            .iter()
            .copied()
            .filter(move |kind| self.contains(*kind))
    }
}

/// How a primitive operator is used syntactically: how many arguments it takes in prefix position
/// (`%op% arg1 .. argn`), and which [PrimOp] it corresponds to.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PrimOpSyntax {
    /// `%op% <atom>`
    Unary(PrimOp),
    /// `%enum/embed% <ident> <atom>`
    EnumEmbed,
    /// `%eval_nix% <atom>`, only available with the `nix-experimental` feature.
    EvalNix,
    /// `%op% <atom>{n}`, with `n >= 2`.
    Nary(PrimOp, usize),
}

/// Return the syntax of a primitive operator token, or `None` if the token isn't a primitive
/// operator (or is a reserved one which isn't available in the surface syntax).
pub(crate) fn primop_syntax(token: &NormalToken<'_>) -> Option<PrimOpSyntax> {
    use PrimOpSyntax::*;
    use RecordOpKind::{ConsiderAllFields, IgnoreEmptyOpt};

    let unary = |op| Some(Unary(op));
    let binary = |op| Some(Nary(op, 2));

    match token {
        // Unary operators
        NormalToken::Typeof => unary(PrimOp::Typeof),
        NormalToken::Cast => unary(PrimOp::Cast),
        NormalToken::Blame => unary(PrimOp::Blame),
        NormalToken::LabelFlipPol => unary(PrimOp::LabelFlipPol),
        NormalToken::LabelPol => unary(PrimOp::LabelPol),
        NormalToken::LabelGoDom => unary(PrimOp::LabelGoDom),
        NormalToken::LabelGoCodom => unary(PrimOp::LabelGoCodom),
        NormalToken::LabelGoArray => unary(PrimOp::LabelGoArray),
        NormalToken::LabelGoDict => unary(PrimOp::LabelGoDict),
        NormalToken::EnumEmbed => Some(EnumEmbed),
        NormalToken::ArrayMap => unary(PrimOp::ArrayMap),
        NormalToken::ArrayGen => unary(PrimOp::ArrayGen),
        NormalToken::RecordMap => unary(PrimOp::RecordMap),
        NormalToken::Seq => unary(PrimOp::Seq),
        NormalToken::DeepSeq => unary(PrimOp::DeepSeq),
        NormalToken::OpForce => unary(PrimOp::Force {
            ignore_not_exported: false,
        }),
        NormalToken::ArrayLength => unary(PrimOp::ArrayLength),
        NormalToken::RecordFields => unary(PrimOp::RecordFields(IgnoreEmptyOpt)),
        NormalToken::RecordFieldsWithOpts => unary(PrimOp::RecordFields(ConsiderAllFields)),
        NormalToken::RecordValues => unary(PrimOp::RecordValues),
        NormalToken::StringTrim => unary(PrimOp::StringTrim),
        NormalToken::StringChars => unary(PrimOp::StringChars),
        NormalToken::StringUppercase => unary(PrimOp::StringUppercase),
        NormalToken::StringLowercase => unary(PrimOp::StringLowercase),
        NormalToken::StringLength => unary(PrimOp::StringLength),
        NormalToken::ToString => unary(PrimOp::ToString),
        NormalToken::DebugString => unary(PrimOp::DebugString),
        NormalToken::NumberFromString => unary(PrimOp::NumberFromString),
        NormalToken::EnumFromString => unary(PrimOp::EnumFromString),
        NormalToken::StringIsMatch => unary(PrimOp::StringIsMatch),
        NormalToken::StringFind => unary(PrimOp::StringFind),
        NormalToken::StringFindAll => unary(PrimOp::StringFindAll),
        NormalToken::RecordEmptyWithTail => unary(PrimOp::RecordEmptyWithTail),
        NormalToken::RecordFreeze => unary(PrimOp::RecordFreeze),
        NormalToken::Trace => unary(PrimOp::Trace),
        NormalToken::LabelPushDiag => unary(PrimOp::LabelPushDiag),
        NormalToken::EvalNix => Some(EvalNix),
        NormalToken::EnumGetArg => unary(PrimOp::EnumGetArg),
        NormalToken::EnumMakeVariant => unary(PrimOp::EnumMakeVariant),
        NormalToken::EnumIsVariant => unary(PrimOp::EnumIsVariant),
        NormalToken::EnumGetTag => unary(PrimOp::EnumGetTag),
        NormalToken::ContractCustom => unary(PrimOp::ContractCustom),
        NormalToken::NumberArcCos => unary(PrimOp::NumberArcCos),
        NormalToken::NumberArcSin => unary(PrimOp::NumberArcSin),
        NormalToken::NumberArcTan => unary(PrimOp::NumberArcTan),
        NormalToken::NumberCos => unary(PrimOp::NumberCos),
        NormalToken::NumberSin => unary(PrimOp::NumberSin),
        NormalToken::NumberTan => unary(PrimOp::NumberTan),

        // Binary operators
        NormalToken::ContractApply => binary(PrimOp::ContractApply),
        NormalToken::ContractCheck => binary(PrimOp::ContractCheck),
        NormalToken::ContractArrayLazyApp => binary(PrimOp::ContractArrayLazyApp),
        NormalToken::ContractRecordLazyApp => binary(PrimOp::ContractRecordLazyApp),
        NormalToken::Seal => binary(PrimOp::Seal),
        NormalToken::Unseal => binary(PrimOp::Unseal),
        NormalToken::LabelGoField => binary(PrimOp::LabelGoField),
        NormalToken::RecordHasField => binary(PrimOp::RecordHasField(IgnoreEmptyOpt)),
        NormalToken::RecordHasFieldWithOpts => binary(PrimOp::RecordHasField(ConsiderAllFields)),
        NormalToken::RecordFieldIsDefined => binary(PrimOp::RecordFieldIsDefined(IgnoreEmptyOpt)),
        NormalToken::RecordFieldIsDefinedWithOpts => {
            binary(PrimOp::RecordFieldIsDefined(ConsiderAllFields))
        }
        NormalToken::ArrayAt => binary(PrimOp::ArrayAt),
        NormalToken::OpHash => binary(PrimOp::Hash),
        NormalToken::Serialize => binary(PrimOp::Serialize),
        NormalToken::Deserialize => binary(PrimOp::Deserialize),
        NormalToken::NumberArcTan2 => binary(PrimOp::NumberArcTan2),
        NormalToken::NumberLog => binary(PrimOp::NumberLog),
        NormalToken::Pow => binary(PrimOp::Pow),
        NormalToken::StringSplit => binary(PrimOp::StringSplit),
        NormalToken::StringContains => binary(PrimOp::StringContains),
        NormalToken::StringCompare => binary(PrimOp::StringCompare),
        NormalToken::StringBase64Encode => binary(PrimOp::StringBase64Encode),
        NormalToken::StringBase64Decode => binary(PrimOp::StringBase64Decode),
        NormalToken::RecordInsert => binary(PrimOp::RecordInsert(IgnoreEmptyOpt)),
        NormalToken::RecordInsertWithOpts => binary(PrimOp::RecordInsert(ConsiderAllFields)),
        NormalToken::RecordRemove => binary(PrimOp::RecordRemove(IgnoreEmptyOpt)),
        NormalToken::RecordRemoveWithOpts => binary(PrimOp::RecordRemove(ConsiderAllFields)),
        NormalToken::RecordSplitPair => binary(PrimOp::RecordSplitPair),
        NormalToken::RecordDisjointMerge => binary(PrimOp::RecordDisjointMerge),
        NormalToken::LabelWithMessage => binary(PrimOp::LabelWithMessage),
        NormalToken::LabelWithNotes => binary(PrimOp::LabelWithNotes),
        NormalToken::LabelAppendNote => binary(PrimOp::LabelAppendNote),
        NormalToken::LabelLookupTypeVar => binary(PrimOp::LabelLookupTypeVar),

        // N-ary operators
        NormalToken::StringReplace => Some(Nary(PrimOp::StringReplace, 3)),
        NormalToken::StringReplaceRegex => Some(Nary(PrimOp::StringReplaceRegex, 3)),
        NormalToken::StringSubstr => Some(Nary(PrimOp::StringSubstr, 3)),
        NormalToken::RecordSealTail => Some(Nary(PrimOp::RecordSealTail, 4)),
        NormalToken::RecordUnsealTail => Some(Nary(PrimOp::RecordUnsealTail, 3)),
        NormalToken::LabelInsertTypeVar => Some(Nary(PrimOp::LabelInsertTypeVar, 3)),
        NormalToken::ArraySlice => Some(Nary(PrimOp::ArraySlice, 3)),
        NormalToken::RecordMergeContract => Some(Nary(PrimOp::MergeContract, 3)),

        // Recursive priorities are disabled since 1.2.0: `%rec_force%` and `%rec_default%` are
        // lexed but not part of the grammar.
        _ => None,
    }
}
