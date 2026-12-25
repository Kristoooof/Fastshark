//! HTML tokenizer. Works on `&str` slices, so plain text is not copied until it
//! reaches the DOM.

use super::entities::decode_into;

#[derive(Debug, PartialEq)]
pub enum Token<'a> {
    Doctype {
        quirks: bool,
        /// What follows the first word.
        decl: &'a str,
    },
    Start {
        name: String,
        attrs: Vec<(String, String)>,
        self_closing: bool,
    },
    End {
        name: String,
    },
    /// Raw source text; `decode` tells whether it holds character references.
    Text {
        raw: &'a str,
        decode: bool,
    },
    Comment(&'a str),
}

pub struct Tokenizer<'a> {
    src: &'a str,
    pos: usize,
    /// Set after `<script>`, `<title>`…: the tag that ends the raw text and
    /// whether references are decoded in it.
    raw_until: Option<(String, bool)>,
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0C)
}

impl<'a> Tokenizer<'a> {
    pub fn new(src: &'a str) -> Self {
        Self { src, pos: 0, raw_until: None }
    }

    /// The following text runs until `</tag`, regardless of markup inside.
    pub fn raw_text(&mut self, tag: &str, decode: bool) {
        self.raw_until = Some((tag.to_string(), decode));
    }

    fn peek(&self, off: usize) -> Option<u8> {
        self.src.as_bytes().get(self.pos + off).copied()
    }

    fn skip_space(&mut self) {
        while self.peek(0).is_some_and(is_space) {
            self.pos += 1;
        }
    }

    fn index_of(&self, from: usize, needle: &str) -> Option<usize> {
        self.src.get(from..)?.find(needle).map(|i| i + from)
    }

    fn find_raw_end(&self, tag: &str) -> usize {
        let bytes = self.src.as_bytes();
        let mut from = self.pos;
        while let Some(i) = self.index_of(from, "</") {
            let end = i + 2 + tag.len();
            if bytes.get(i + 2..end).is_some_and(|s| s.eq_ignore_ascii_case(tag.as_bytes()))
                && bytes.get(end).is_none_or(|b| is_space(*b) || *b == b'>' || *b == b'/')
            {
                return i;
            }
            from = i + 2;
        }
        self.src.len()
    }

    fn tag_name(&mut self) -> String {
        let start = self.pos;
        while self.peek(0).is_some_and(|b| !is_space(b) && b != b'>' && b != b'/') {
            self.pos += 1;
        }
        self.src[start..self.pos].to_ascii_lowercase()
    }

    fn attributes(&mut self) -> (Vec<(String, String)>, bool) {
        let mut attrs: Vec<(String, String)> = Vec::new();
        let mut self_closing = false;
        loop {
            self.skip_space();
            match self.peek(0) {
                None => break,
                Some(b'>') => {
                    self.pos += 1;
                    break;
                }
                Some(b'/') => {
                    self.pos += 1;
                    self_closing = self.peek(0) == Some(b'>');
                    continue;
                }
                _ => {}
            }
            let start = self.pos;
            self.pos += 1; // a leading '=' belongs to the name
            while self.peek(0).is_some_and(|b| !is_space(b) && !matches!(b, b'=' | b'>' | b'/')) {
                self.pos += 1;
            }
            while !self.src.is_char_boundary(self.pos) {
                self.pos += 1;
            }
            let name = self.src[start..self.pos].to_ascii_lowercase();
            self.skip_space();
            let mut value = String::new();
            if self.peek(0) == Some(b'=') {
                self.pos += 1;
                self.skip_space();
                match self.peek(0) {
                    Some(q @ (b'"' | b'\'')) => {
                        self.pos += 1;
                        let end = self.index_of(self.pos, if q == b'"' { "\"" } else { "'" }).unwrap_or(self.src.len());
                        decode_into(&self.src[self.pos..end], true, &mut value);
                        self.pos = (end + 1).min(self.src.len());
                    }
                    _ => {
                        let start = self.pos;
                        while self.peek(0).is_some_and(|b| !is_space(b) && b != b'>') {
                            self.pos += 1;
                        }
                        decode_into(&self.src[start..self.pos], true, &mut value);
                    }
                }
            }
            if !attrs.iter().any(|(n, _)| *n == name) {
                attrs.push((name, value));
            }
        }
        (attrs, self_closing)
    }

    fn markup_declaration(&mut self) -> Token<'a> {
        let rest = &self.src[self.pos..];
        if let Some(body) = rest.strip_prefix("<!--") {
            // `<!-->` and `<!--->` are complete (empty) comments.
            let len = if body.starts_with('>') {
                1
            } else if body.starts_with("->") {
                2
            } else {
                match (body.find("-->"), body.find("--!>")) {
                    (Some(a), Some(b)) if b < a => b + 4,
                    (Some(a), _) => a + 3,
                    (None, Some(b)) => b + 4,
                    (None, None) => body.len(),
                }
            };
            self.pos += 4 + len;
            let text = body[..len].trim_end_matches('>');
            let text = text.strip_suffix("--").or_else(|| text.strip_suffix("--!")).unwrap_or(text);
            return Token::Comment(if len < 3 { "" } else { text });
        }
        if let Some(body) = rest.strip_prefix("<![CDATA[") {
            let end = body.find("]]>");
            self.pos += 9 + end.map_or(body.len(), |e| e + 3);
            return Token::Text { raw: &body[..end.unwrap_or(body.len())], decode: false };
        }
        let end = rest.find('>').map_or(rest.len(), |e| e + 1);
        self.pos += end;
        if rest.as_bytes().get(..9).is_some_and(|s| s.eq_ignore_ascii_case(b"<!doctype")) {
            let decl = rest[9..end].trim_end_matches('>').trim().to_ascii_lowercase();
            let quirks = !decl.starts_with("html")
                || ["-//w3c//dtd html 3", "-//w3c//dtd html 4.0 transitional", "-//ietf//dtd html"]
                    .iter()
                    .any(|id| decl.contains(id))
                || (decl.contains("html 4.01 transitional") && !decl.contains("http://"));
            return Token::Doctype { quirks, decl: rest[9..end].trim_end_matches('>').trim() };
        }
        // Anything else that begins like this counts as a comment.
        Token::Comment(rest[2..end].strip_suffix('>').unwrap_or(&rest[2..end]))
    }
}

impl<'a> Iterator for Tokenizer<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Token<'a>> {
        if let Some((tag, decode)) = self.raw_until.take() {
            let end = self.find_raw_end(&tag);
            let raw = &self.src[self.pos..end];
            self.pos = end;
            if !raw.is_empty() {
                return Some(Token::Text { raw, decode });
            }
        }
        if self.pos >= self.src.len() {
            return None;
        }
        if self.peek(0) == Some(b'<') {
            match self.peek(1) {
                Some(b) if b.is_ascii_alphabetic() => {
                    self.pos += 1;
                    let name = self.tag_name();
                    let (attrs, self_closing) = self.attributes();
                    return Some(Token::Start { name, attrs, self_closing });
                }
                Some(b'/') if self.peek(2).is_some_and(|b| b.is_ascii_alphabetic()) => {
                    self.pos += 2;
                    let name = self.tag_name();
                    self.attributes();
                    return Some(Token::End { name });
                }
                Some(b'!') => return Some(self.markup_declaration()),
                Some(b'/') if self.peek(2) == Some(b'>') => {
                    // Nothing at all.
                    self.pos += 3;
                    return self.next();
                }
                // `<?…>` is a comment with the question mark; pages mark places
                // in their templates with that.
                Some(b @ (b'?' | b'/')) if b == b'?' || self.peek(2).is_some() => {
                    let from = self.pos + if b == b'?' { 1 } else { 2 };
                    let end = self.index_of(from, ">").unwrap_or(self.src.len());
                    self.pos = (end + 1).min(self.src.len());
                    return Some(Token::Comment(&self.src[from..end]));
                }
                _ => {}
            }
        }
        // Text up to the next '<'; a stray '<' is part of the text.
        let step = self.src[self.pos..].chars().next().map_or(1, char::len_utf8);
        let end = self.index_of(self.pos + step, "<").unwrap_or(self.src.len());
        let raw = &self.src[self.pos..end];
        self.pos = end;
        Some(Token::Text { raw, decode: true })
    }
}
