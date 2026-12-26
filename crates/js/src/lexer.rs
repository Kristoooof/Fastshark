//! Source text to tokens, one at a time. Whether `/` starts a regular
//! expression is known only to the parser, which then asks for it.

use crate::SyntaxError;
use crate::ast::{Name, Quasi, Units};
use crate::unicode::{is_name_part, is_name_start};
use crate::value::HashMap;
use std::sync::Arc;

macro_rules! tokens {
    ($($id:ident $text:literal)+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum T { Eof, Name, Private, Num, BigInt, Str, Template, $($id),+ }
        /// Longer ones come first.
        const PUNCTUATION: &[(&str, T)] = &[$(($text, T::$id)),+];
        const SIGNS: usize = PUNCTUATION.len();
    };
}

tokens! {
    UShrAssign ">>>="
    Ellipsis "..." StrictEq "===" StrictNe "!==" ExpAssign "**=" ShlAssign "<<=" ShrAssign ">>=" UShr ">>>"
    AndAssign "&&=" OrAssign "||=" NullishAssign "??="
    Arrow "=>" Eq "==" Ne "!=" Le "<=" Ge ">=" And "&&" Or "||" Nullish "??" Optional "?." Inc "++" Dec "--"
    AddAssign "+=" SubAssign "-=" MulAssign "*=" DivAssign "/=" RemAssign "%=" BitAndAssign "&=" BitOrAssign "|="
    BitXorAssign "^=" Shl "<<" Shr ">>" Exp "**"
    LBrace "{" RBrace "}" LParen "(" RParen ")" LBracket "[" RBracket "]" Dot "." Semicolon ";" Comma ","
    Lt "<" Gt ">" Add "+" Sub "-" Mul "*" Div "/" Rem "%" BitAnd "&" BitOr "|" BitXor "^" Not "!" BitNot "~"
    Question "?" Colon ":" Assign "="
}

/// For every first character the numbers of the signs that begin with it, plus
/// one, longer signs first.
const BY_FIRST: [[u8; 7]; 128] = {
    let mut all = [[0; 7]; 128];
    let mut i = 0;
    while i < SIGNS {
        let first = PUNCTUATION[i].0.as_bytes()[0] as usize;
        let mut at = 0;
        while all[first][at] != 0 {
            at += 1;
        }
        all[first][at] = i as u8 + 1;
        i += 1;
    }
    all
};

/// Signs that no longer one begins with.
const ALONE: [Option<T>; 256] = {
    let mut all = [None; 256];
    let mut i = 0;
    while i < SIGNS {
        let b = PUNCTUATION[i].0.as_bytes();
        if b.len() == 1 && BY_FIRST[b[0] as usize][1] == 0 {
            all[b[0] as usize] = Some(PUNCTUATION[i].1);
        }
        i += 1;
    }
    all
};

/// What a character of ASCII can be part of.
const NAME: u8 = 1;
const SPACE: u8 = 2;
const KINDS: [u8; 256] = {
    let mut all = [0; 256];
    let mut i = 0;
    while i < 128 {
        let c = i as u8;
        if c.is_ascii_alphanumeric() || c == b'_' || c == b'$' {
            all[i] = NAME;
        }
        if matches!(c, b' ' | b'\t' | 0x0B | 0x0C) {
            all[i] = SPACE;
        }
        i += 1;
    }
    all
};

/// Names that mean something to the parser, at least in some places.
pub const WORDS: &[&str] = &[
    "arguments",
    "as",
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "constructor",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "eval",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "from",
    "function",
    "get",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "meta",
    "new",
    "null",
    "of",
    "package",
    "private",
    "protected",
    "prototype",
    "public",
    "return",
    "set",
    "static",
    "super",
    "switch",
    "target",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
];

/// The text of a token. Most have none, which should cost nothing.
#[derive(Clone, Debug, Default)]
pub struct Word(Option<Name>);

impl std::ops::Deref for Word {
    type Target = str;
    fn deref(&self) -> &str {
        self.0.as_deref().unwrap_or_default()
    }
}

impl From<Word> for Name {
    fn from(w: Word) -> Name {
        w.0.unwrap_or_default()
    }
}

#[derive(Clone, Debug)]
pub struct Token {
    pub t: T,
    pub start: u32,
    pub end: u32,
    /// A line ended between the previous token and this one.
    pub newline: bool,
    /// Text of a name, or the digits of a big integer.
    pub name: Word,
    /// It is one of `WORDS`.
    pub is_word: bool,
    pub num: f64,
    pub units: Option<Units>,
    /// Written with escapes, so it cannot be a keyword.
    pub escaped: bool,
    /// Pieces of a template; `true` after the last one.
    pub quasi: Option<Box<(Quasi, bool)>>,
}

pub struct Lexer<'s> {
    src: &'s str,
    pos: usize,
    pub strict: bool,
    /// Modules have no comments from 1995.
    pub module: bool,
    /// Where the last octal escape is, which strict text must not have.
    pub octal: Option<u32>,
    /// Whether they are words.
    names: HashMap<Name, bool>,
}

fn is_line_end(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\x0B' | '\x0C' | '\u{A0}' | '\u{FEFF}')
        || !c.is_ascii() && c.is_whitespace() && c != '\u{85}'
}

/// A character as it stands in the source, see `Str::to_source`.
fn push_raw(out: &mut Vec<u16>, c: char) {
    match crate::value::half_of(c) {
        Some(u) => out.push(u),
        None => out.extend_from_slice(c.encode_utf16(&mut [0; 2])),
    }
}

fn push(out: &mut Vec<u16>, code: u32) {
    match char::from_u32(code) {
        Some(c) => out.extend_from_slice(c.encode_utf16(&mut [0; 2])),
        None => out.push(code as u16),
    }
}

impl<'s> Lexer<'s> {
    pub fn new(src: &'s str) -> Self {
        let mut l = Lexer { src, pos: 0, strict: false, module: false, octal: None, names: HashMap::default() };
        if src.starts_with("#!") {
            l.skip_line();
        }
        l
    }

    /// Goes on from this place.
    pub fn start_at(&mut self, pos: u32) {
        self.pos = pos as usize;
    }

    pub fn source(&self) -> &'s str {
        self.src
    }

    fn rest(&self) -> &'s str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn byte(&self, ahead: usize) -> u8 {
        self.src.as_bytes().get(self.pos + ahead).copied().unwrap_or(0)
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn fail<X>(&self, message: &str) -> Result<X, SyntaxError> {
        Err(SyntaxError { message: message.into(), pos: self.pos.min(self.src.len()) as u32 })
    }

    fn skip_line(&mut self) {
        self.pos += self.rest().find(is_line_end).unwrap_or(self.rest().len());
    }

    /// The name, and whether it is one of `WORDS`.
    pub fn intern(&mut self, s: &str) -> (Name, bool) {
        if let Some((n, is_word)) = self.names.get_key_value(s) {
            return (n.clone(), *is_word);
        }
        let n: Name = s.into();
        let is_word = WORDS.contains(&s);
        self.names.insert(n.clone(), is_word);
        (n, is_word)
    }

    /// Returns whether a line ended.
    fn skip_space(&mut self) -> Result<bool, SyntaxError> {
        let mut newline = self.pos == 0;
        loop {
            while KINDS[self.byte(0) as usize] == SPACE {
                self.pos += 1;
            }
            let Some(c) = self.peek() else { break };
            if is_line_end(c) {
                newline = true;
                self.pos += c.len_utf8();
            } else if is_space(c) {
                self.pos += c.len_utf8();
            } else if c == '/' && self.byte(1) == b'/' {
                self.skip_line();
            } else if c == '/' && self.byte(1) == b'*' {
                let Some(end) = self.rest()[2..].find("*/") else { return self.fail("unterminated comment") };
                newline |= self.rest()[..end + 2].contains(is_line_end);
                self.pos += end + 4;
            } else if self.module {
                break;
            } else if c == '<' && self.rest().starts_with("<!--")
                || c == '-' && newline && self.rest().starts_with("-->")
            {
                // Left over from hiding scripts from the browsers of 1995.
                self.skip_line();
            } else {
                break;
            }
        }
        Ok(newline)
    }

    fn token(&self, t: T, start: usize, newline: bool) -> Token {
        Token {
            t,
            start: start as u32,
            end: self.pos as u32,
            newline,
            name: Word::default(),
            is_word: false,
            num: 0.0,
            units: None,
            escaped: false,
            quasi: None,
        }
    }

    /// The token after the current one, without moving on.
    pub fn peek_token(&mut self) -> Result<Token, SyntaxError> {
        let pos = self.pos;
        let t = self.next_token();
        self.pos = pos;
        t
    }

    /// The one after that, if both are fine.
    pub fn peek_second(&mut self) -> Option<Token> {
        let pos = self.pos;
        let t = self.next_token().and_then(|_| self.next_token());
        self.pos = pos;
        t.ok()
    }

    pub fn next_token(&mut self) -> Result<Token, SyntaxError> {
        // Most of the time there is nothing to skip, or one space.
        let newline = match self.src.as_bytes().get(self.pos..) {
            Some([b'!'..=b'.' | b'0'..=b';' | b'='..=b'~', ..]) if self.pos > 0 => false,
            Some([b' ', b'!'..=b',' | b'0'..=b';' | b'='..=b'~', ..]) if self.pos > 0 => {
                self.pos += 1;
                false
            }
            _ => self.skip_space()?,
        };
        let start = self.pos;
        let first = self.byte(0);
        if let Some(t) = ALONE[first as usize] {
            self.pos += 1;
            return Ok(self.token(t, start, newline));
        }
        if KINDS[first as usize] == NAME && !first.is_ascii_digit() {
            let ((name, is_word), escaped) = self.name()?;
            return Ok(Token { name: Word(Some(name)), escaped, is_word, ..self.token(T::Name, start, newline) });
        }
        let Some(c) = self.peek() else { return Ok(self.token(T::Eof, start, newline)) };
        if is_name_start(c) || c == '\\' {
            let ((name, is_word), escaped) = self.name()?;
            return Ok(Token { name: Word(Some(name)), escaped, is_word, ..self.token(T::Name, start, newline) });
        }
        if c.is_ascii_digit() || c == '.' && self.byte(1).is_ascii_digit() {
            return self.number(start, newline);
        }
        match c {
            '"' | '\'' => {
                self.pos += 1;
                let units = self.string(c)?;
                return Ok(Token { units: Some(units), ..self.token(T::Str, start, newline) });
            }
            '`' => {
                self.pos += 1;
                return self.template(start, newline);
            }
            '#' => {
                self.pos += 1;
                if !self.peek().is_some_and(|c| is_name_start(c) || c == '\\') {
                    return self.fail("unexpected #");
                }
                let ((name, _), _) = self.name()?;
                return Ok(Token { name: Word(Some(name)), ..self.token(T::Private, start, newline) });
            }
            _ => {}
        }
        let rest = &self.src.as_bytes()[self.pos..];
        for i in BY_FIRST.get(c as usize).into_iter().flatten().take_while(|i| **i != 0) {
            let (text, t) = PUNCTUATION[*i as usize - 1];
            // `a?.5:b` is a condition with a number.
            let number = t == T::Optional && self.byte(2).is_ascii_digit();
            if rest.len() >= text.len() && text.bytes().zip(rest).all(|(a, b)| a == *b) && !number {
                self.pos += text.len();
                return Ok(self.token(t, start, newline));
            }
        }
        self.fail(&format!("unexpected character {c:?}"))
    }

    fn name(&mut self) -> Result<((Name, bool), bool), SyntaxError> {
        let start = self.pos;
        self.pos += self.src.as_bytes()[start..].iter().take_while(|b| KINDS[**b as usize] == NAME).count();
        if self.byte(0) >= 0x80 {
            let rest = self.rest();
            self.pos += rest.find(|c| !is_name_part(c)).unwrap_or(rest.len());
        }
        if self.peek() != Some('\\') {
            let text = &self.src[start..self.pos];
            return Ok((self.intern(text), false));
        }
        let mut text = self.src[start..self.pos].to_string();
        while let Some(c) = self.peek() {
            if c == '\\' {
                self.pos += 1;
                if self.bump() != Some('u') {
                    return self.fail("invalid escape in a name");
                }
                let code = self.unicode_escape()?;
                let valid = |c: &char| if text.is_empty() { is_name_start(*c) } else { is_name_part(*c) };
                let Some(c) = char::from_u32(code).filter(valid) else {
                    return self.fail("invalid escape in a name");
                };
                text.push(c);
            } else if is_name_part(c) {
                self.pos += c.len_utf8();
                text.push(c);
            } else {
                break;
            }
        }
        Ok((self.intern(&text), true))
    }

    /// What follows `\u`.
    fn unicode_escape(&mut self) -> Result<u32, SyntaxError> {
        if self.peek() != Some('{') {
            return self.hex(4);
        }
        self.pos += 1;
        let digits = self.rest().find('}').unwrap_or(0);
        let code = u32::from_str_radix(&self.rest()[..digits], 16).ok().filter(|c| *c <= 0x10_FFFF);
        let plain = self.rest()[..digits].bytes().all(|b| b.is_ascii_hexdigit());
        let Some(code) = code.filter(|_| plain) else { return self.fail("invalid Unicode escape") };
        self.pos += digits + 1;
        Ok(code)
    }

    fn hex(&mut self, n: usize) -> Result<u32, SyntaxError> {
        let digits = self.rest().get(..n).filter(|d| d.bytes().all(|b| b.is_ascii_hexdigit()));
        let Some(v) = digits.and_then(|d| u32::from_str_radix(d, 16).ok()) else {
            return self.fail("invalid escape");
        };
        self.pos += n;
        Ok(v)
    }

    /// Appends what an escape stands for. The backslash is already consumed.
    fn escape(&mut self, out: &mut Vec<u16>, template: bool) -> Result<(), SyntaxError> {
        let Some(c) = self.bump() else { return self.fail("unterminated string") };
        match c {
            'n' => out.push(10),
            't' => out.push(9),
            'r' => out.push(13),
            'b' => out.push(8),
            'v' => out.push(11),
            'f' => out.push(12),
            'x' => {
                let v = self.hex(2)?;
                push(out, v);
            }
            'u' => {
                let v = self.unicode_escape()?;
                push(out, v);
            }
            '\r' => {
                if self.peek() == Some('\n') {
                    self.pos += 1;
                }
            }
            c if is_line_end(c) => {}
            '0' if !self.byte(0).is_ascii_digit() => out.push(0),
            '0'..='9' if self.strict || template => return self.fail("octal escapes are not allowed here"),
            '8' | '9' => {
                self.octal = Some(self.pos as u32);
                out.push(c as u16);
            }
            '0'..='7' => {
                self.octal = Some(self.pos as u32);
                let mut v = c as u32 - 48;
                while matches!(self.byte(0), b'0'..=b'7') && v * 8 + u32::from(self.byte(0) - 48) <= 255 {
                    v = v * 8 + u32::from(self.byte(0) - 48);
                    self.pos += 1;
                }
                push(out, v);
            }
            c => push_raw(out, c),
        }
        Ok(())
    }

    fn string(&mut self, quote: char) -> Result<Units, SyntaxError> {
        let mut out = Vec::new();
        loop {
            match self.bump() {
                Some(c) if c == quote => return Ok(out.into()),
                Some('\\') => self.escape(&mut out, false)?,
                None | Some('\n' | '\r') => return self.fail("unterminated string"),
                Some(c) => push_raw(&mut out, c),
            }
        }
    }

    /// The next fixed part of a template, starting after "`" or "}".
    fn template(&mut self, start: usize, newline: bool) -> Result<Token, SyntaxError> {
        let mut value = Some(Vec::new());
        let mut raw = Vec::new();
        let last = loop {
            let at = self.pos;
            match self.bump() {
                None => return self.fail("unterminated template"),
                Some('`') => break true,
                Some('$') if self.byte(0) == b'{' => {
                    self.pos += 1;
                    break false;
                }
                Some('\\') => {
                    let mut out = Vec::new();
                    if self.escape(&mut out, true).is_err() {
                        // Allowed after a tag, whose function sees the source only.
                        value = None;
                        self.pos = at + 1;
                        self.bump();
                    }
                    if let Some(v) = &mut value {
                        v.extend(out);
                    }
                    let text = self.src[at..self.pos].replace("\r\n", "\n").replace('\r', "\n");
                    text.chars().for_each(|c| push_raw(&mut raw, c));
                }
                Some(c) => {
                    // Line ends are the same on every system.
                    if c == '\r' && self.byte(0) == b'\n' {
                        continue;
                    }
                    let c = if c == '\r' { '\n' } else { c };
                    push_raw(&mut raw, c);
                    if let Some(v) = &mut value {
                        push_raw(v, c);
                    }
                }
            }
        };
        let quasi = Some(Box::new(((value.map(Into::into), raw.into()), last)));
        Ok(Token { quasi, ..self.token(T::Template, start, newline) })
    }

    /// Continues a template after the expression that ended at `brace`.
    pub fn resume_template(&mut self, brace: &Token) -> Result<Token, SyntaxError> {
        self.pos = brace.end as usize;
        self.template(brace.start as usize, false)
    }

    /// Reads the token at `slash` again, as a regular expression.
    pub fn regex(&mut self, slash: &Token) -> Result<(Name, Name, u32), SyntaxError> {
        self.pos = slash.start as usize + 1;
        let start = self.pos;
        let mut class = false;
        loop {
            match self.bump() {
                None => return self.fail("unterminated regular expression"),
                Some(c) if is_line_end(c) => return self.fail("unterminated regular expression"),
                Some('\\') => {
                    if self.bump().is_none_or(is_line_end) {
                        return self.fail("unterminated regular expression");
                    }
                }
                Some('[') => class = true,
                Some(']') => class = false,
                Some('/') if !class => break,
                Some(_) => {}
            }
        }
        let body: Name = self.src[start..self.pos - 1].into();
        let flags = self.rest().find(|c| !is_name_part(c)).unwrap_or(self.rest().len());
        let flags: Name = self.rest()[..flags].into();
        self.pos += flags.len();
        Ok((body, flags, self.pos as u32))
    }

    fn digits(&mut self, valid: fn(u8) -> bool) -> Result<String, SyntaxError> {
        let mut out = String::new();
        loop {
            let b = self.byte(0);
            if valid(b) {
                out.push(b as char);
            } else if b == b'_' {
                if out.is_empty() || !valid(self.byte(1)) || self.src.as_bytes()[self.pos - 1] == b'_' {
                    return self.fail("misplaced _ in a number");
                }
            } else {
                return Ok(out);
            }
            self.pos += 1;
        }
    }

    fn number(&mut self, start: usize, newline: bool) -> Result<Token, SyntaxError> {
        let radix = match self.src.as_bytes()[start..] {
            [b'0', b'x' | b'X', ..] => 16,
            [b'0', b'o' | b'O', ..] => 8,
            [b'0', b'b' | b'B', ..] => 2,
            _ => 10,
        };
        let mut num = 0.0;
        let mut whole = true;
        let mut text;
        if radix != 10 {
            self.pos += 2;
            text = self.digits(match radix {
                16 => |b| b.is_ascii_hexdigit(),
                8 => |b| matches!(b, b'0'..=b'7'),
                _ => |b| matches!(b, b'0' | b'1'),
            })?;
            if text.is_empty() {
                return self.fail("missing digits");
            }
            num = parse_radix(&text, radix);
            text = self.src[start..start + 2].to_ascii_lowercase() + &text;
        } else {
            text = self.digits(|b| b.is_ascii_digit())?;
            if text.len() > 1 && text.starts_with('0') {
                if self.byte(0) == b'n' || self.src[start..self.pos].contains('_') {
                    return self.fail("this number may not start with 0");
                }
                if self.strict {
                    return self.fail("octal numbers are not allowed here");
                }
                if text.bytes().all(|b| b < b'8') {
                    num = parse_radix(&text, 8);
                    return self.end_number(Token { num, ..self.token(T::Num, start, newline) });
                }
            }
            if self.byte(0) == b'.' {
                whole = false;
                self.pos += 1;
                text = text + "." + &self.digits(|b| b.is_ascii_digit())?;
            }
            if matches!(self.byte(0), b'e' | b'E') {
                whole = false;
                self.pos += 1;
                text.push('e');
                if matches!(self.byte(0), b'+' | b'-') {
                    text.push(self.byte(0) as char);
                    self.pos += 1;
                }
                let e = self.digits(|b| b.is_ascii_digit())?;
                if e.is_empty() {
                    return self.fail("missing exponent");
                }
                text += &e;
            }
        }
        if whole && self.byte(0) == b'n' {
            self.pos += 1;
            return self.end_number(Token { name: Word(Some(text.into())), ..self.token(T::BigInt, start, newline) });
        }
        if radix == 10 {
            num = text.parse().unwrap_or(f64::NAN);
        }
        self.end_number(Token { num, ..self.token(T::Num, start, newline) })
    }

    fn end_number(&self, t: Token) -> Result<Token, SyntaxError> {
        match self.peek() {
            Some(c) if is_name_start(c) || c.is_ascii_digit() || c == '\\' => {
                self.fail("unexpected text after a number")
            }
            _ => Ok(t),
        }
    }
}

/// Value of digits in another base, rounded correctly for up to 128 bits.
pub fn parse_radix(digits: &str, radix: u32) -> f64 {
    match u128::from_str_radix(digits, radix) {
        Ok(v) => v as f64,
        Err(_) => {
            digits.chars().filter_map(|c| c.to_digit(radix)).fold(0.0, |a, d| a * f64::from(radix) + f64::from(d))
        }
    }
}

/// The text of a string, if it is valid Unicode.
pub fn to_name(u: &[u16]) -> Option<Arc<str>> {
    String::from_utf16(u).ok().map(Into::into)
}
