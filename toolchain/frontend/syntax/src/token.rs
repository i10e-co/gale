use std::fmt;

/// A byte range in the source file.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Span { start: start as u32, end: end as u32 }
    }

    /// The smallest span that covers both `self` and `other`.
    pub fn to(self, other: Span) -> Span {
        Span { start: self.start.min(other.start), end: self.end.max(other.end) }
    }
}

impl fmt::Debug for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}..{}", self.start, self.end)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    /// True when a line break comes between this token and the previous one.
    /// The parser uses it to end statements without `;`.
    pub newline_before: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    Ident(String),
    Int(i64),
    Float(f64),
    Str(String),
    Template(Vec<TemplatePart>),
    Kw(Keyword),
    Punct(Punct),
    Eof,
}

/// A piece of a template string. `Expr` holds the source span of the code
/// inside `${ }`, which the parser lexes and parses on its own.
#[derive(Debug, Clone, PartialEq)]
pub enum TemplatePart {
    Text(String),
    Expr(Span),
}

macro_rules! keywords {
    ($($variant:ident => $text:literal),* $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Keyword { $($variant),* }

        impl Keyword {
            pub fn lookup(s: &str) -> Option<Keyword> {
                match s { $($text => Some(Keyword::$variant),)* _ => None }
            }
            pub fn as_str(self) -> &'static str {
                match self { $(Keyword::$variant => $text),* }
            }
        }
    };
}

// `from` and `of` are not keywords. The parser treats them as
// contextual words, so programs can still use them as names.
keywords! {
    As => "as", Async => "async", Await => "await", Break => "break",
    Catch => "catch", Const => "const", Continue => "continue", Else => "else",
    Export => "export", Extern => "extern", False => "false", For => "for",
    Function => "function", If => "if", Impl => "impl", Import => "import",
    Inout => "inout", Interface => "interface", Let => "let", Match => "match",
    New => "new", Null => "null", Return => "return", SelfValue => "self",
    Throw => "throw", Throws => "throws", True => "true", Try => "try",
    Type => "type", Unsafe => "unsafe", While => "while",
}

macro_rules! puncts {
    ($($variant:ident => $text:literal),* $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Punct { $($variant),* }

        impl Punct {
            pub fn as_str(self) -> &'static str {
                match self { $(Punct::$variant => $text),* }
            }
        }
    };
}

puncts! {
    LParen => "(", RParen => ")", LBrace => "{", RBrace => "}",
    LBracket => "[", RBracket => "]", Comma => ",", Dot => ".",
    Colon => ":", Semi => ";", Question => "?", QuestionDot => "?.",
    QuestionQuestion => "??", FatArrow => "=>", Plus => "+", Minus => "-",
    Star => "*", Slash => "/", Percent => "%", Eq => "=", EqEq => "==",
    NotEq => "!=", Lt => "<", LtEq => "<=", Gt => ">", GtEq => ">=",
    AndAnd => "&&", OrOr => "||", Bang => "!", Amp => "&", Pipe => "|",
    PlusEq => "+=", MinusEq => "-=", StarEq => "*=", SlashEq => "/=",
    PercentEq => "%=", PlusPlus => "++", MinusMinus => "--",
}
