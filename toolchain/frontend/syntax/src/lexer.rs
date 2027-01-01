//! Lexer: source text to tokens.
//!
//! The lexer never stops at an error. It records a [`Diagnostic`], emits a
//! best-effort token, and continues, so one run reports many problems.

use crate::diagnostic::Diagnostic;
use crate::token::{Keyword, Punct as P, Span, TemplatePart, Token, TokenKind as Tk};

/// Lexes a whole file. The last token is always [`Tk::Eof`].
pub fn lex(src: &str) -> (Vec<Token>, Vec<Diagnostic>) {
    lex_at(src, 0)
}

/// Lexes `src` as if it starts at byte `base` of a larger file.
/// The parser uses this for the code inside template `${ }` parts.
pub fn lex_at(src: &str, base: usize) -> (Vec<Token>, Vec<Diagnostic>) {
    let mut lx =
        Lexer { src: src.as_bytes(), text: src, pos: 0, base, newline: false, toks: Vec::new(), diags: Vec::new() };
    lx.run();
    (lx.toks, lx.diags)
}

struct Lexer<'a> {
    src: &'a [u8],
    text: &'a str,
    pos: usize,
    base: usize,
    newline: bool,
    toks: Vec<Token>,
    diags: Vec<Diagnostic>,
}

impl<'a> Lexer<'a> {
    fn span(&self, start: usize, end: usize) -> Span {
        Span::new(self.base + start, self.base + end)
    }

    fn peek(&self, n: usize) -> u8 {
        self.src.get(self.pos + n).copied().unwrap_or(0)
    }

    fn at_end(&self) -> bool {
        self.pos >= self.src.len()
    }

    fn push(&mut self, kind: Tk, start: usize) {
        let span = self.span(start, self.pos);
        self.toks.push(Token { kind, span, newline_before: self.newline });
        self.newline = false;
    }

    fn error(&mut self, message: impl Into<String>, start: usize, end: usize) {
        let span = self.span(start, end);
        self.diags.push(Diagnostic::error(message, span));
    }

    fn run(&mut self) {
        loop {
            self.skip_trivia();
            let start = self.pos;
            if self.at_end() {
                self.push(Tk::Eof, start);
                return;
            }
            match self.peek(0) {
                b'a'..=b'z' | b'A'..=b'Z' | b'_' => self.ident(start),
                b'0'..=b'9' => self.number(start),
                q @ (b'"' | b'\'') => self.string(start, q),
                b'`' => self.template(start),
                _ => self.punct(start),
            }
        }
    }

    fn skip_trivia(&mut self) {
        loop {
            match self.peek(0) {
                b'\n' => {
                    self.newline = true;
                    self.pos += 1;
                }
                b' ' | b'\t' | b'\r' => self.pos += 1,
                b'/' if self.peek(1) == b'/' => {
                    while !self.at_end() && self.peek(0) != b'\n' {
                        self.pos += 1;
                    }
                }
                b'/' if self.peek(1) == b'*' => {
                    let start = self.pos;
                    self.pos += 2;
                    loop {
                        if self.at_end() {
                            self.error("this comment has no closing `*/`", start, start + 2);
                            break;
                        }
                        if self.peek(0) == b'*' && self.peek(1) == b'/' {
                            self.pos += 2;
                            break;
                        }
                        if self.peek(0) == b'\n' {
                            self.newline = true;
                        }
                        self.pos += 1;
                    }
                }
                _ => return,
            }
        }
    }

    fn is_ident_byte(b: u8) -> bool {
        b.is_ascii_alphanumeric() || b == b'_'
    }

    fn ident(&mut self, start: usize) {
        while Self::is_ident_byte(self.peek(0)) {
            self.pos += 1;
        }
        let text = self.text;
        let word = &text[start..self.pos];
        let kind = match Keyword::lookup(word) {
            Some(k) => Tk::Kw(k),
            None => Tk::Ident(word.to_string()),
        };
        self.push(kind, start);
    }

    fn digits(&mut self) {
        while self.peek(0).is_ascii_digit() || self.peek(0) == b'_' {
            self.pos += 1;
        }
    }

    fn number(&mut self, start: usize) {
        let text = self.text;
        if self.peek(0) == b'0' && matches!(self.peek(1), b'x' | b'X') {
            self.pos += 2;
            let digits_start = self.pos;
            while self.peek(0).is_ascii_hexdigit() || self.peek(0) == b'_' {
                self.pos += 1;
            }
            let digits: String = text[digits_start..self.pos].chars().filter(|c| *c != '_').collect();
            let value = i64::from_str_radix(&digits, 16).unwrap_or_else(|_| {
                self.error("this hex number is not valid or is too large for `int`", start, self.pos);
                0
            });
            self.push(Tk::Int(value), start);
            return;
        }

        let mut is_float = false;
        self.digits();
        if self.peek(0) == b'.' && self.peek(1).is_ascii_digit() {
            is_float = true;
            self.pos += 1;
            self.digits();
        }
        if matches!(self.peek(0), b'e' | b'E') {
            let offset = if matches!(self.peek(1), b'+' | b'-') { 2 } else { 1 };
            if self.peek(offset).is_ascii_digit() {
                is_float = true;
                self.pos += offset;
                self.digits();
            }
        }
        if Self::is_ident_byte(self.peek(0)) {
            while Self::is_ident_byte(self.peek(0)) {
                self.pos += 1;
            }
            self.error("this number has letters in it", start, self.pos);
            self.push(Tk::Int(0), start);
            return;
        }

        let clean: String = text[start..self.pos].chars().filter(|c| *c != '_').collect();
        if is_float {
            let value = clean.parse::<f64>().unwrap_or(0.0);
            self.push(Tk::Float(value), start);
        } else {
            let value = clean.parse::<i64>().unwrap_or_else(|_| {
                self.error("this number is too large for `int`", start, self.pos);
                0
            });
            self.push(Tk::Int(value), start);
        }
    }

    fn string(&mut self, start: usize, quote: u8) {
        self.pos += 1;
        let mut out = Vec::new();
        loop {
            if self.at_end() || self.peek(0) == b'\n' {
                self.error("this string has no closing quote", start, self.pos);
                break;
            }
            let c = self.peek(0);
            if c == quote {
                self.pos += 1;
                break;
            }
            if c == b'\\' {
                self.escape(&mut out);
                continue;
            }
            out.push(c);
            self.pos += 1;
        }
        self.push(Tk::Str(String::from_utf8(out).unwrap_or_default()), start);
    }

    /// Reads one escape sequence that starts at the current `\`.
    fn escape(&mut self, out: &mut Vec<u8>) {
        let start = self.pos;
        self.pos += 1;
        let c = self.peek(0);
        self.pos += 1;
        let ch = match c {
            b'n' => '\n',
            b't' => '\t',
            b'r' => '\r',
            b'0' => '\0',
            b'\\' => '\\',
            b'"' => '"',
            b'\'' => '\'',
            b'`' => '`',
            b'$' => '$',
            b'u' if self.peek(0) == b'{' => {
                self.pos += 1;
                let hex_start = self.pos;
                while self.peek(0).is_ascii_hexdigit() {
                    self.pos += 1;
                }
                let text = self.text;
                let hex = &text[hex_start..self.pos];
                let closed = self.peek(0) == b'}';
                if closed {
                    self.pos += 1;
                }
                match u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) {
                    Some(ch) if closed => ch,
                    _ => {
                        self.error("unicode escapes look like `\\u{1F600}`", start, self.pos);
                        return;
                    }
                }
            }
            _ => {
                self.error(format!("unknown escape `\\{}`", c as char), start, self.pos);
                return;
            }
        };
        let mut buf = [0u8; 4];
        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
    }

    fn template(&mut self, start: usize) {
        self.pos += 1;
        let mut parts = Vec::new();
        let mut text = Vec::new();
        loop {
            if self.at_end() {
                self.error("this template string has no closing backtick", start, start + 1);
                break;
            }
            match self.peek(0) {
                b'`' => {
                    self.pos += 1;
                    break;
                }
                b'\\' => self.escape(&mut text),
                b'$' if self.peek(1) == b'{' => {
                    if !text.is_empty() {
                        parts
                            .push(TemplatePart::Text(String::from_utf8(std::mem::take(&mut text)).unwrap_or_default()));
                    }
                    let open = self.pos;
                    self.pos += 2;
                    let expr_start = self.pos;
                    let mut depth = 1;
                    while !self.at_end() {
                        match self.peek(0) {
                            b'{' => depth += 1,
                            b'}' => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                        self.pos += 1;
                    }
                    if self.at_end() {
                        self.error("this `${` has no closing `}`", open, open + 2);
                        break;
                    }
                    let expr_end = self.pos;
                    self.pos += 1;
                    if self.text[expr_start..expr_end].trim().is_empty() {
                        self.error("`${}` needs an expression inside", open, self.pos);
                    } else {
                        parts.push(TemplatePart::Expr(self.span(expr_start, expr_end)));
                    }
                }
                c => {
                    text.push(c);
                    self.pos += 1;
                }
            }
        }
        if !text.is_empty() {
            parts.push(TemplatePart::Text(String::from_utf8(text).unwrap_or_default()));
        }
        self.push(Tk::Template(parts), start);
    }

    fn punct(&mut self, start: usize) {
        let (c0, c1, c2) = (self.peek(0), self.peek(1), self.peek(2));

        // TypeScript habits get a direct explanation instead of a parse error.
        if matches!(c0, b'=' | b'!') && c1 == b'=' && c2 == b'=' {
            self.pos += 3;
            let (p, good, bad) = if c0 == b'=' { (P::EqEq, "==", "===") } else { (P::NotEq, "!=", "!==") };
            let span = self.span(start, self.pos);
            self.diags.push(
                Diagnostic::error(format!("Gale uses `{good}` for equality. There is no `{bad}`."), span)
                    .with_replacement(good)
                    .with_help(format!(
                        "`{good}` in Gale never converts types, so it works like `{bad}` in TypeScript"
                    )),
            );
            self.push(Tk::Punct(p), start);
            return;
        }

        let two = match (c0, c1) {
            (b'=', b'>') => Some(P::FatArrow),
            (b'=', b'=') => Some(P::EqEq),
            (b'!', b'=') => Some(P::NotEq),
            (b'<', b'=') => Some(P::LtEq),
            (b'>', b'=') => Some(P::GtEq),
            (b'&', b'&') => Some(P::AndAnd),
            (b'|', b'|') => Some(P::OrOr),
            (b'?', b'.') => Some(P::QuestionDot),
            (b'?', b'?') => Some(P::QuestionQuestion),
            (b'+', b'=') => Some(P::PlusEq),
            (b'-', b'=') => Some(P::MinusEq),
            (b'*', b'=') => Some(P::StarEq),
            (b'/', b'=') => Some(P::SlashEq),
            (b'%', b'=') => Some(P::PercentEq),
            (b'+', b'+') => Some(P::PlusPlus),
            (b'-', b'-') => Some(P::MinusMinus),
            _ => None,
        };
        if let Some(p) = two {
            self.pos += 2;
            self.push(Tk::Punct(p), start);
            return;
        }

        let one = match c0 {
            b'(' => Some(P::LParen),
            b')' => Some(P::RParen),
            b'{' => Some(P::LBrace),
            b'}' => Some(P::RBrace),
            b'[' => Some(P::LBracket),
            b']' => Some(P::RBracket),
            b',' => Some(P::Comma),
            b'.' => Some(P::Dot),
            b':' => Some(P::Colon),
            b';' => Some(P::Semi),
            b'?' => Some(P::Question),
            b'+' => Some(P::Plus),
            b'-' => Some(P::Minus),
            b'*' => Some(P::Star),
            b'/' => Some(P::Slash),
            b'%' => Some(P::Percent),
            b'=' => Some(P::Eq),
            b'<' => Some(P::Lt),
            b'>' => Some(P::Gt),
            b'!' => Some(P::Bang),
            b'&' => Some(P::Amp),
            b'|' => Some(P::Pipe),
            _ => None,
        };
        if let Some(p) = one {
            self.pos += 1;
            self.push(Tk::Punct(p), start);
            return;
        }

        let len = self.text[self.pos..].chars().next().map_or(1, char::len_utf8);
        self.pos += len;
        let text = self.text;
        self.error(format!("unexpected character `{}`", &text[start..self.pos]), start, self.pos);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token::Keyword as K;

    fn kinds(src: &str) -> Vec<Tk> {
        let (toks, diags) = lex(src);
        assert!(diags.is_empty(), "unexpected errors: {diags:?}");
        toks.into_iter().map(|t| t.kind).collect()
    }

    #[test]
    fn keywords_and_contextual_words() {
        assert_eq!(
            kinds("let x = of"),
            vec![Tk::Kw(K::Let), Tk::Ident("x".into()), Tk::Punct(P::Eq), Tk::Ident("of".into()), Tk::Eof]
        );
    }

    #[test]
    fn numbers() {
        assert_eq!(
            kinds("10 2.5 1_000 0xFF 1e3"),
            vec![Tk::Int(10), Tk::Float(2.5), Tk::Int(1000), Tk::Int(255), Tk::Float(1000.0), Tk::Eof]
        );
    }

    #[test]
    fn adjacent_angles_stay_separate_for_nested_types() {
        assert_eq!(
            kinds("<< >> <= >="),
            vec![
                Tk::Punct(P::Lt),
                Tk::Punct(P::Lt),
                Tk::Punct(P::Gt),
                Tk::Punct(P::Gt),
                Tk::Punct(P::LtEq),
                Tk::Punct(P::GtEq),
                Tk::Eof,
            ]
        );
    }

    #[test]
    fn member_access_on_int_is_not_a_float() {
        assert_eq!(kinds("a.0")[2], Tk::Int(0));
    }

    #[test]
    fn strings_and_escapes() {
        assert_eq!(kinds(r#""a\n\u{41}""#)[0], Tk::Str("a\nA".into()));
        assert_eq!(kinds("'it'")[0], Tk::Str("it".into()));
    }

    #[test]
    fn newline_flag() {
        let (toks, _) = lex("a\nb c");
        let flags: Vec<bool> = toks.iter().map(|t| t.newline_before).collect();
        assert_eq!(flags, vec![false, true, false, false]);
    }

    #[test]
    fn block_comment_with_newline_counts_as_newline() {
        let (toks, _) = lex("a /*\n*/ b");
        assert!(toks[1].newline_before);
    }

    #[test]
    fn template_parts() {
        assert_eq!(
            kinds("`a${b}c`")[0],
            Tk::Template(vec![
                TemplatePart::Text("a".into()),
                TemplatePart::Expr(Span::new(4, 5)),
                TemplatePart::Text("c".into()),
            ])
        );
    }

    #[test]
    fn triple_equals_is_explained() {
        let (toks, diags) = lex("a === b");
        assert_eq!(toks[1].kind, Tk::Punct(P::EqEq));
        assert!(diags[0].message.contains("There is no `===`"));
    }

    #[test]
    fn unterminated_string() {
        let (_, diags) = lex("\"abc");
        assert!(diags[0].message.contains("no closing quote"));
    }
}
