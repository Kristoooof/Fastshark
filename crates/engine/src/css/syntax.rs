//! Component values: the token tree all property parsers work on.

/// One CSS component value. Whitespace is significant only as a separator.
#[derive(Clone, Debug, PartialEq)]
pub enum Cv {
    Ident(String),
    Str(String),
    Url(String),
    Hash(String),
    Number(f32),
    Percent(f32),
    Dim(f32, String),
    Func(String, Vec<Cv>),
    Paren(Vec<Cv>),
    Bracket(Vec<Cv>),
    Comma,
    Slash,
    Space,
    Delim(char),
}

impl Cv {
    pub fn ident(&self) -> Option<&str> {
        match self {
            Cv::Ident(s) => Some(s),
            _ => None,
        }
    }
    pub fn is(&self, name: &str) -> bool {
        self.ident() == Some(name)
    }
}

/// Removes comments, leaving strings alone. Borrow-free for simplicity; the
/// result only lives while a sheet is being parsed.
pub fn strip_comments(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let (mut i, mut start) = (0, 0);
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < b.len() && b[i] != q && b[i] != b'\n' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                out.push_str(&src[start..i]);
                out.push(' ');
                i = src[i + 2..].find("*/").map_or(b.len(), |e| i + 2 + e + 2);
                start = i;
            }
            _ => i += 1,
        }
    }
    if start < src.len() {
        out.push_str(&src[start..]);
    }
    out
}

/// End of the text that runs until one of `stops` at nesting level zero.
pub fn scan_until(src: &str, from: usize, stops: &[u8]) -> usize {
    let b = src.as_bytes();
    let mut depth = 0usize;
    let mut i = from;
    while i < b.len() {
        let c = b[i];
        if depth == 0 && stops.contains(&c) {
            return i;
        }
        match c {
            b'\\' => i += 1,
            b'"' | b'\'' => {
                i += 1;
                while i < b.len() && b[i] != c && b[i] != b'\n' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    src.len()
}

pub fn parse_values(src: &str) -> Vec<Cv> {
    let mut p = Parser { src, pos: 0, depth: 0 };
    p.list(None)
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
    depth: u32,
}

pub fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii()
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }
    fn peek2(&self) -> Option<char> {
        self.src[self.pos..].chars().nth(1)
    }
    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn escape(&mut self) -> char {
        let hex: String = self.src[self.pos..].chars().take(6).take_while(char::is_ascii_hexdigit).collect();
        if hex.is_empty() {
            return self.bump().unwrap_or('\u{FFFD}');
        }
        self.pos += hex.len();
        if self.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            self.bump();
        }
        u32::from_str_radix(&hex, 16).ok().filter(|c| *c != 0).and_then(char::from_u32).unwrap_or('\u{FFFD}')
    }

    fn name(&mut self) -> String {
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if is_name_char(c) {
                s.push(c);
                self.bump();
            } else if c == '\\' {
                self.bump();
                s.push(self.escape());
            } else {
                break;
            }
        }
        s
    }

    fn string(&mut self, quote: char) -> String {
        let mut s = String::new();
        while let Some(c) = self.bump() {
            match c {
                _ if c == quote => break,
                '\\' if self.peek() == Some('\n') => {
                    self.bump();
                }
                '\\' => s.push(self.escape()),
                _ => s.push(c),
            }
        }
        s
    }

    fn number(&mut self) -> Option<f32> {
        let b = self.src.as_bytes();
        let mut i = self.pos;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let digits = |i: &mut usize| {
            let s = *i;
            while b.get(*i).is_some_and(u8::is_ascii_digit) {
                *i += 1;
            }
            *i > s
        };
        let mut any = digits(&mut i);
        if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
            i += 1;
            any |= digits(&mut i);
        }
        if !any {
            return None;
        }
        if matches!(b.get(i), Some(b'e' | b'E')) {
            let mut j = i + 1;
            if matches!(b.get(j), Some(b'+' | b'-')) {
                j += 1;
            }
            if digits(&mut j) {
                i = j;
            }
        }
        let v: f32 = self.src[self.pos..i].parse().ok()?;
        self.pos = i;
        Some(v.clamp(-1e9, 1e9))
    }

    fn block(&mut self, close: char) -> Vec<Cv> {
        // Deep nesting is only ever hostile; swallow it without recursion.
        if self.depth > 32 {
            self.pos = self.src.len();
            return Vec::new();
        }
        self.depth += 1;
        let v = self.list(Some(close));
        self.depth -= 1;
        v
    }

    fn list(&mut self, close: Option<char>) -> Vec<Cv> {
        let mut out = Vec::new();
        while let Some(c) = self.peek() {
            if Some(c) == close {
                self.bump();
                break;
            }
            let v = match c {
                _ if c.is_ascii_whitespace() => {
                    self.bump();
                    if matches!(out.last(), None | Some(Cv::Space)) {
                        continue;
                    }
                    Cv::Space
                }
                '"' | '\'' => {
                    self.bump();
                    Cv::Str(self.string(c))
                }
                '#' => {
                    self.bump();
                    Cv::Hash(self.name())
                }
                ',' => {
                    self.bump();
                    Cv::Comma
                }
                '/' => {
                    self.bump();
                    Cv::Slash
                }
                '(' => {
                    self.bump();
                    Cv::Paren(self.block(')'))
                }
                '[' => {
                    self.bump();
                    Cv::Bracket(self.block(']'))
                }
                '{' => {
                    self.bump();
                    self.block('}');
                    continue;
                }
                _ => {
                    if let Some(n) = self.number() {
                        if self.peek() == Some('%') {
                            self.bump();
                            Cv::Percent(n)
                        } else if self.peek().is_some_and(|c| is_name_char(c) || c == '\\') {
                            Cv::Dim(n, self.name().to_ascii_lowercase())
                        } else {
                            Cv::Number(n)
                        }
                    } else if (is_name_char(c) || c == '\\')
                        && (c != '-' || self.peek2().is_some_and(|n| is_name_char(n) || n == '\\'))
                    {
                        let name = self.name();
                        if self.peek() == Some('(') {
                            self.bump();
                            let lower = name.to_ascii_lowercase();
                            if lower == "url" { self.url() } else { Cv::Func(lower, self.block(')')) }
                        } else {
                            Cv::Ident(name)
                        }
                    } else {
                        self.bump();
                        Cv::Delim(c)
                    }
                }
            };
            out.push(v);
        }
        if out.last() == Some(&Cv::Space) {
            out.pop();
        }
        out
    }

    fn url(&mut self) -> Cv {
        while self.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            self.bump();
        }
        let s = match self.peek() {
            Some(q @ ('"' | '\'')) => {
                self.bump();
                self.string(q)
            }
            _ => {
                let end = self.src[self.pos..].find(')').map_or(self.src.len(), |i| i + self.pos);
                let s = self.src[self.pos..end].trim().to_string();
                self.pos = end;
                s
            }
        };
        while let Some(c) = self.bump() {
            if c == ')' {
                break;
            }
        }
        Cv::Url(s)
    }
}

/// Splits on top-level whitespace; slashes stay as their own item.
pub fn words(v: &[Cv]) -> Vec<&Cv> {
    v.iter().filter(|c| **c != Cv::Space).collect()
}

pub fn split_commas(v: &[Cv]) -> impl Iterator<Item = &[Cv]> {
    v.split(|c| *c == Cv::Comma).map(trim)
}

pub fn trim(mut v: &[Cv]) -> &[Cv] {
    while let [Cv::Space, rest @ ..] = v {
        v = rest;
    }
    while let [rest @ .., Cv::Space] = v {
        v = rest;
    }
    v
}
