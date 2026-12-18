//! Token kinds: a compact, fieldless view of the lexer's tokens used for dispatching and lookahead,
//! and the table of primitive operators.

use crate::{
    ast::{RecordOpKind, primop::PrimOp},
    lexer::{MultiStringToken, NormalToken, StringToken, Token},
};

/// The kind of a token, without its data. The ~120 primitive operator tokens (`%array/map%`,
/// ...) all have the kind [TokenKind::PrimOp]: see [primop_syntax] to know which operator it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub(crate) enum TokenKind {
    // Identifiers and contextual keywords (keywords that are valid identifiers)
    Identifier,
    Or,
    As,
    Include,

    // Literals
    NumLiteral,
    RawEnumTag,
    /// `'"`, the start of a quoted enum tag such as `'"some tag"`.
    StrEnumTagBegin,

    // Builtin types
    Dyn,
    NumberType,
    BoolType,
    StringType,
    ArrayType,

    // Keywords
    If,
    Then,
    Else,
    Forall,
    In,
    Let,
    Rec,
    Match,
    Null,
    True,
    False,
    Fun,
    Import,

    // Metadata keywords
    Default,
    Doc,
    Optional,
    Priority,
    Force,
    NotExported,

    // Punctuation and operators
    QuestionMark,
    Comma,
    Semicolon,
    Colon,
    Dollar,
    Equals,
    NotEquals,
    Ampersand,
    Dot,
    Plus,
    Minus,
    Times,
    Div,
    Percent,
    DoublePlus,
    DoubleEq,
    At,
    DoubleAnd,
    DoublePipe,
    Bang,
    Ellipsis,
    Pipe,
    RightPipe,
    SimpleArrow,
    DoubleArrow,
    Underscore,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    LParen,
    RParen,
    LessThan,
    LessOrEq,
    GreaterThan,
    GreaterOrEq,
    /// `[|`
    EnumOpen,
    /// `|]`
    EnumClose,

    PrimOp,

    // Strings. The lexer emits the closing `"` of a standard string (or of a quoted enum tag) as
    // a [TokenKind::DoubleQuote], whether it's in string mode or not.
    DoubleQuote,
    /// `m%"`
    MultiStringStart,
    /// `<prefix>-s%"`
    SymbolicStringStart,
    StrLiteral,
    StrEscapedChar,
    /// `%{` in a standard string.
    StrInterpolation,
    MultiStrLiteral,
    /// `%{` in a multiline string (with the right number of `%`).
    MultiStrInterpolation,
    /// `"%` (with the right number of `%`).
    MultiStrEnd,

    /// A token the parser never expects, such as the reserved `%rec_force%`.
    Unexpected,
    /// A lexical error.
    LexError,
    /// The end of the input.
    Eof,
}

/// The kind of a keyword or punctuation token, written as it appears in the source: `T![let]`,
/// `T![=>]`, `T!['{']`. Tokens that would unbalance the macro's brackets are written as strings,
/// as in `T!["[|"]`. Tokens with data (identifiers, literals, ...) don't have a spelling: use
/// their [TokenKind] directly.
macro_rules! T {
    [or] => { $crate::parser::tokens::TokenKind::Or };
    [as] => { $crate::parser::tokens::TokenKind::As };
    [include] => { $crate::parser::tokens::TokenKind::Include };
    [Dyn] => { $crate::parser::tokens::TokenKind::Dyn };
    [Number] => { $crate::parser::tokens::TokenKind::NumberType };
    [Bool] => { $crate::parser::tokens::TokenKind::BoolType };
    [String] => { $crate::parser::tokens::TokenKind::StringType };
    [Array] => { $crate::parser::tokens::TokenKind::ArrayType };
    [if] => { $crate::parser::tokens::TokenKind::If };
    [then] => { $crate::parser::tokens::TokenKind::Then };
    [else] => { $crate::parser::tokens::TokenKind::Else };
    [forall] => { $crate::parser::tokens::TokenKind::Forall };
    [in] => { $crate::parser::tokens::TokenKind::In };
    [let] => { $crate::parser::tokens::TokenKind::Let };
    [rec] => { $crate::parser::tokens::TokenKind::Rec };
    [match] => { $crate::parser::tokens::TokenKind::Match };
    [null] => { $crate::parser::tokens::TokenKind::Null };
    [true] => { $crate::parser::tokens::TokenKind::True };
    [false] => { $crate::parser::tokens::TokenKind::False };
    [fun] => { $crate::parser::tokens::TokenKind::Fun };
    [import] => { $crate::parser::tokens::TokenKind::Import };
    [default] => { $crate::parser::tokens::TokenKind::Default };
    [doc] => { $crate::parser::tokens::TokenKind::Doc };
    [optional] => { $crate::parser::tokens::TokenKind::Optional };
    [priority] => { $crate::parser::tokens::TokenKind::Priority };
    [force] => { $crate::parser::tokens::TokenKind::Force };
    [not_exported] => { $crate::parser::tokens::TokenKind::NotExported };
    [?] => { $crate::parser::tokens::TokenKind::QuestionMark };
    [,] => { $crate::parser::tokens::TokenKind::Comma };
    [;] => { $crate::parser::tokens::TokenKind::Semicolon };
    [:] => { $crate::parser::tokens::TokenKind::Colon };
    [=] => { $crate::parser::tokens::TokenKind::Equals };
    [!=] => { $crate::parser::tokens::TokenKind::NotEquals };
    [&] => { $crate::parser::tokens::TokenKind::Ampersand };
    [.] => { $crate::parser::tokens::TokenKind::Dot };
    [+] => { $crate::parser::tokens::TokenKind::Plus };
    [-] => { $crate::parser::tokens::TokenKind::Minus };
    [*] => { $crate::parser::tokens::TokenKind::Times };
    [/] => { $crate::parser::tokens::TokenKind::Div };
    [%] => { $crate::parser::tokens::TokenKind::Percent };
    [++] => { $crate::parser::tokens::TokenKind::DoublePlus };
    [==] => { $crate::parser::tokens::TokenKind::DoubleEq };
    [@] => { $crate::parser::tokens::TokenKind::At };
    [&&] => { $crate::parser::tokens::TokenKind::DoubleAnd };
    [||] => { $crate::parser::tokens::TokenKind::DoublePipe };
    [!] => { $crate::parser::tokens::TokenKind::Bang };
    [..] => { $crate::parser::tokens::TokenKind::Ellipsis };
    [|] => { $crate::parser::tokens::TokenKind::Pipe };
    [|>] => { $crate::parser::tokens::TokenKind::RightPipe };
    [->] => { $crate::parser::tokens::TokenKind::SimpleArrow };
    [=>] => { $crate::parser::tokens::TokenKind::DoubleArrow };
    [_] => { $crate::parser::tokens::TokenKind::Underscore };
    [<] => { $crate::parser::tokens::TokenKind::LessThan };
    [<=] => { $crate::parser::tokens::TokenKind::LessOrEq };
    [>] => { $crate::parser::tokens::TokenKind::GreaterThan };
    [>=] => { $crate::parser::tokens::TokenKind::GreaterOrEq };
    ['{'] => { $crate::parser::tokens::TokenKind::LBrace };
    ['}'] => { $crate::parser::tokens::TokenKind::RBrace };
    ['['] => { $crate::parser::tokens::TokenKind::LBracket };
    [']'] => { $crate::parser::tokens::TokenKind::RBracket };
    ['('] => { $crate::parser::tokens::TokenKind::LParen };
    [')'] => { $crate::parser::tokens::TokenKind::RParen };
    ["[|"] => { $crate::parser::tokens::TokenKind::EnumOpen };
    ["|]"] => { $crate::parser::tokens::TokenKind::EnumClose };
    ['"'] => { $crate::parser::tokens::TokenKind::DoubleQuote };
}

pub(crate) use T;

impl TokenKind {
    pub(crate) fn of(token: &Token<'_>) -> TokenKind {
        use TokenKind as K;

        match token {
            Token::Normal(token) => match token {
                NormalToken::Identifier(_) => K::Identifier,
                NormalToken::Or => K::Or,
                NormalToken::As => K::As,
                NormalToken::Include => K::Include,
                NormalToken::DecNumLiteral(_)
                | NormalToken::HexNumLiteral(_)
                | NormalToken::OctNumLiteral(_)
                | NormalToken::BinNumLiteral(_) => K::NumLiteral,
                NormalToken::RawEnumTag(_) => K::RawEnumTag,
                NormalToken::StrEnumTagBegin => K::StrEnumTagBegin,
                NormalToken::Dyn => K::Dyn,
                NormalToken::Number => K::NumberType,
                NormalToken::Bool => K::BoolType,
                NormalToken::String => K::StringType,
                NormalToken::Array => K::ArrayType,
                NormalToken::If => K::If,
                NormalToken::Then => K::Then,
                NormalToken::Else => K::Else,
                NormalToken::Forall => K::Forall,
                NormalToken::In => K::In,
                NormalToken::Let => K::Let,
                NormalToken::Rec => K::Rec,
                NormalToken::Match => K::Match,
                NormalToken::Null => K::Null,
                NormalToken::True => K::True,
                NormalToken::False => K::False,
                NormalToken::Fun => K::Fun,
                NormalToken::Import => K::Import,
                NormalToken::Default => K::Default,
                NormalToken::Doc => K::Doc,
                NormalToken::Optional => K::Optional,
                NormalToken::Priority => K::Priority,
                NormalToken::Force => K::Force,
                NormalToken::NotExported => K::NotExported,
                NormalToken::QuestionMark => K::QuestionMark,
                NormalToken::Comma => K::Comma,
                NormalToken::Semicolon => K::Semicolon,
                NormalToken::Colon => K::Colon,
                NormalToken::Dollar => K::Dollar,
                NormalToken::Equals => K::Equals,
                NormalToken::NotEquals => K::NotEquals,
                NormalToken::Ampersand => K::Ampersand,
                NormalToken::Dot => K::Dot,
                NormalToken::DoubleQuote => K::DoubleQuote,
                NormalToken::Plus => K::Plus,
                NormalToken::Minus => K::Minus,
                NormalToken::Times => K::Times,
                NormalToken::Div => K::Div,
                NormalToken::Percent => K::Percent,
                NormalToken::DoublePlus => K::DoublePlus,
                NormalToken::DoubleEq => K::DoubleEq,
                NormalToken::At => K::At,
                NormalToken::DoubleAnd => K::DoubleAnd,
                NormalToken::DoublePipe => K::DoublePipe,
                NormalToken::Bang => K::Bang,
                NormalToken::Ellipsis => K::Ellipsis,
                NormalToken::Pipe => K::Pipe,
                NormalToken::RightPipe => K::RightPipe,
                NormalToken::SimpleArrow => K::SimpleArrow,
                NormalToken::DoubleArrow => K::DoubleArrow,
                NormalToken::Underscore => K::Underscore,
                NormalToken::MultiStringStart(_) => K::MultiStringStart,
                NormalToken::SymbolicStringStart(_) => K::SymbolicStringStart,
                NormalToken::LBrace => K::LBrace,
                NormalToken::RBrace => K::RBrace,
                NormalToken::LBracket => K::LBracket,
                NormalToken::RBracket => K::RBracket,
                NormalToken::LParen => K::LParen,
                NormalToken::RParen => K::RParen,
                NormalToken::LAngleBracket => K::LessThan,
                NormalToken::LessOrEq => K::LessOrEq,
                NormalToken::RAngleBracket => K::GreaterThan,
                NormalToken::GreaterOrEq => K::GreaterOrEq,
                NormalToken::EnumOpen => K::EnumOpen,
                NormalToken::EnumClose => K::EnumClose,
                // Never emitted by the lexer (it turns them into errors or skips them).
                NormalToken::Error | NormalToken::LineComment => K::Unexpected,
                // Everything else is a primitive operator.
                other => {
                    if primop_syntax(other).is_some() {
                        K::PrimOp
                    } else {
                        K::Unexpected
                    }
                }
            },
            Token::Str(token) => match token {
                StringToken::Literal(_) => K::StrLiteral,
                StringToken::EscapedChar(_) => K::StrEscapedChar,
                StringToken::Interpolation => K::StrInterpolation,
                // Never emitted by the lexer: they are converted to other tokens or errors.
                StringToken::Error
                | StringToken::DoubleQuote
                | StringToken::EscapedAscii(_)
                | StringToken::EscapedUnicode(_) => K::Unexpected,
            },
            Token::MultiStr(token) => match token {
                MultiStringToken::Literal(_) => K::MultiStrLiteral,
                MultiStringToken::Interpolation => K::MultiStrInterpolation,
                MultiStringToken::End => K::MultiStrEnd,
                // Never emitted by the lexer: they are converted to other tokens or errors.
                MultiStringToken::Error
                | MultiStringToken::CandidateEnd(_)
                | MultiStringToken::CandidateInterpolation(_)
                | MultiStringToken::QuotesCandidateInterpolation(_) => K::Unexpected,
            },
        }
    }
}

impl TokenKind {
    /// A short description of the token kind, for error messages: a quoted token, or a phrase
    /// such as `identifier`.
    pub(crate) fn description(self) -> &'static str {
        use TokenKind as K;

        match self {
            K::Identifier => "identifier",
            K::Or => "`or`",
            K::As => "`as`",
            K::Include => "`include`",
            K::NumLiteral => "number literal",
            K::RawEnumTag | K::StrEnumTagBegin => "enum tag",
            K::Dyn => "`Dyn`",
            K::NumberType => "`Number`",
            K::BoolType => "`Bool`",
            K::StringType => "`String`",
            K::ArrayType => "`Array`",
            K::If => "`if`",
            K::Then => "`then`",
            K::Else => "`else`",
            K::Forall => "`forall`",
            K::In => "`in`",
            K::Let => "`let`",
            K::Rec => "`rec`",
            K::Match => "`match`",
            K::Null => "`null`",
            K::True => "`true`",
            K::False => "`false`",
            K::Fun => "`fun`",
            K::Import => "`import`",
            K::Default => "`default`",
            K::Doc => "`doc`",
            K::Optional => "`optional`",
            K::Priority => "`priority`",
            K::Force => "`force`",
            K::NotExported => "`not_exported`",
            K::QuestionMark => "`?`",
            K::Comma => "`,`",
            K::Semicolon => "`;`",
            K::Colon => "`:`",
            K::Dollar => "`$`",
            K::Equals => "`=`",
            K::NotEquals => "`!=`",
            K::Ampersand => "`&`",
            K::Dot => "`.`",
            K::Plus => "`+`",
            K::Minus => "`-`",
            K::Times => "`*`",
            K::Div => "`/`",
            K::Percent => "`%`",
            K::DoublePlus => "`++`",
            K::DoubleEq => "`==`",
            K::At => "`@`",
            K::DoubleAnd => "`&&`",
            K::DoublePipe => "`||`",
            K::Bang => "`!`",
            K::Ellipsis => "`..`",
            K::Pipe => "`|`",
            K::RightPipe => "`|>`",
            K::SimpleArrow => "`->`",
            K::DoubleArrow => "`=>`",
            K::Underscore => "`_`",
            K::LBrace => "`{`",
            K::RBrace => "`}`",
            K::LBracket => "`[`",
            K::RBracket => "`]`",
            K::LParen => "`(`",
            K::RParen => "`)`",
            K::LessThan => "`<`",
            K::LessOrEq => "`<=`",
            K::GreaterThan => "`>`",
            K::GreaterOrEq => "`>=`",
            K::EnumOpen => "`[|`",
            K::EnumClose => "`|]`",
            K::PrimOp => "primitive operator",
            K::DoubleQuote => "`\"`",
            K::MultiStringStart => "`m%\"`",
            K::SymbolicStringStart => "symbolic string",
            K::StrLiteral | K::MultiStrLiteral | K::StrEscapedChar => "string content",
            K::StrInterpolation | K::MultiStrInterpolation => "`%{`",
            K::MultiStrEnd => "`\"%`",
            K::Unexpected => "unexpected token",
            K::LexError => "invalid token",
            K::Eof => "end of input",
        }
    }

    /// All the token kinds, in declaration order.
    fn all() -> impl Iterator<Item = TokenKind> {
        (0..=TokenKind::Eof as u8).map(|idx| {
            // SAFETY: `TokenKind` is `repr(u8)` with implicit discriminants, which are
            // contiguous from `0` to `TokenKind::Eof`.
            unsafe { std::mem::transmute::<u8, TokenKind>(idx) }
        })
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
        TokenKind::all().filter(move |kind| self.contains(*kind))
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
