//! Shaders of pages, made ready for the driver. Nothing of what a page wrote
//! gets there as it is: only known words pass, every name of its own gets
//! another beginning, and what the preprocessor does is done here.

use std::collections::HashMap;
use std::fmt::Write as _;

/// More are not read.
const MAX_WORDS: usize = 1 << 20;
/// Conditions and macros inside of each other.
const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Allowed {
    /// The page has a context for WebGL 2.
    pub second: bool,
    pub derivatives: bool,
    pub frag_depth: bool,
    pub texture_lod: bool,
    pub draw_buffers: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Word {
    text: String,
    line: u32,
}

/// What is wrong, as in the log of a shader.
type Made<T> = Result<T, String>;

fn wrong<T>(line: u32, what: &str, why: &str) -> Made<T> {
    Err(format!("ERROR: 0:{line}: '{what}' : {why}\n"))
}

/// The beginning of names that belong to the page.
const OWN: &str = "_u";

/// Words such as `xyz`, which may stand for parts of a vector.
fn is_part(w: &str) -> bool {
    let all = |set: &str| w.chars().all(|c| set.contains(c));
    (1..=4).contains(&w.len()) && (all("xyzw") || all("rgba") || all("stpq"))
}

/// The name that the driver knows, for one such as `a.b[1]`.
pub fn inside(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 8);
    for (i, p) in name.split('.').enumerate() {
        if i > 0 {
            out.push('.');
        }
        let word = p.split('[').next().unwrap_or_default();
        if !is_part(word) && !word.starts_with("gl_") {
            out.push_str(OWN);
        }
        out.push_str(p);
    }
    out
}

/// The name as the page has it.
pub fn outside(name: &str) -> String {
    let parts: Vec<&str> = name.split('.').map(|p| p.strip_prefix(OWN).unwrap_or(p)).collect();
    parts.join(".")
}

/// Text for people, such as a log of the driver, with the names of the page.
pub fn told(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut before = ' ';
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if !(before.is_ascii_alphanumeric() || before == '_')
            && let Some(r) = rest.strip_prefix(OWN)
        {
            (rest, before) = (r, 'u');
            continue;
        }
        out.push(c);
        before = c;
        rest = &rest[c.len_utf8()..];
    }
    out
}

fn split(line: &str, number: u32, out: &mut Vec<Word>) -> Made<()> {
    let b = line.as_bytes();
    let mut i = 0;
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    while let Some(&c) = b.get(i) {
        let from = i;
        if matches!(c, b' ' | b'\t' | b'\r' | 0x0B | 0x0C) {
            i += 1;
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            while b.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') {
                i += 1;
            }
        } else if c.is_ascii_digit() || c == b'.' && digit(i + 1) {
            if c == b'0' && matches!(b.get(i + 1), Some(b'x' | b'X')) {
                i += 2;
                while b.get(i).is_some_and(u8::is_ascii_hexdigit) {
                    i += 1;
                }
            } else {
                while digit(i) || b.get(i) == Some(&b'.') {
                    i += 1;
                }
                let sign = usize::from(matches!(b.get(i + 1), Some(b'+' | b'-')));
                if matches!(b.get(i), Some(b'e' | b'E')) && digit(i + 1 + sign) {
                    i += 1 + sign;
                    while digit(i) {
                        i += 1;
                    }
                }
            }
            if matches!(b.get(i), Some(b'u' | b'U' | b'f' | b'F')) {
                i += 1;
            }
        } else if c.is_ascii_graphic() {
            const LONG: [&str; 22] = [
                "<<=", ">>=", "++", "--", "<=", ">=", "==", "!=", "&&", "||", "^^", "+=", "-=", "*=", "/=", "%=", "&=",
                "|=", "^=", "<<", ">>", "##",
            ];
            i += LONG.iter().find(|l| b[i..].starts_with(l.as_bytes())).map_or(1, |l| l.len());
            if matches!(c, b'"' | b'\'' | b'\\' | b'`' | b'@' | b'$') {
                return wrong(number, &line[from..i], "invalid character");
            }
        } else {
            return wrong(number, "", "invalid character");
        }
        if out.len() >= MAX_WORDS {
            return wrong(number, "", "shader too long");
        }
        out.push(Word { text: line[from..i].to_string(), line: number });
    }
    Ok(())
}

/// Takes comments out, but leaves the ends of lines.
fn without_comments(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n").replace("\\\n", "");
    let mut out = String::with_capacity(text.len());
    let mut rest = &*text;
    while let Some(i) = rest.find('/') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        if rest.starts_with("//") {
            rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
        } else if let Some(inner) = rest.strip_prefix("/*") {
            let end = inner.find("*/").unwrap_or(inner.len());
            out.push(' ');
            out.extend(inner[..end].chars().filter(|c| *c == '\n'));
            rest = inner.get(end + 2..).unwrap_or_default();
        } else {
            out.push('/');
            rest = &rest[1..];
        }
    }
    out + rest
}

struct Macro {
    /// With brackets.
    names: Option<Vec<String>>,
    body: Vec<Word>,
}

#[derive(Default)]
struct Before {
    macros: HashMap<String, Macro>,
    /// How many words macros have made.
    made: usize,
}

impl Before {
    fn define(&mut self, name: &str, value: &str) {
        let body = vec![Word { text: value.to_string(), line: 0 }];
        self.macros.insert(name.into(), Macro { names: None, body });
    }

    fn expand(&mut self, words: &[Word], busy: &mut Vec<String>, out: &mut Vec<Word>) -> Made<()> {
        let mut i = 0;
        while let Some(w) = words.get(i) {
            i += 1;
            self.made += 1;
            if self.made > MAX_WORDS {
                return wrong(w.line, &w.text, "macros are too large");
            }
            if w.text == "__LINE__" {
                out.push(Word { text: w.line.to_string(), line: w.line });
                continue;
            }
            let known = if busy.contains(&w.text) { None } else { self.macros.get(&*w.text) };
            let Some(m) = known.filter(|_| busy.len() < MAX_DEPTH) else {
                out.push(w.clone());
                continue;
            };
            let mut body = m.body.clone();
            if let Some(names) = &m.names {
                if words.get(i).is_none_or(|n| n.text != "(") {
                    out.push(w.clone());
                    continue;
                }
                let names = names.clone();
                let (mut args, mut depth) = (vec![Vec::new()], 1);
                i += 1;
                while depth > 0 {
                    let Some(x) = words.get(i) else {
                        return wrong(w.line, &w.text, "macro without an end");
                    };
                    i += 1;
                    match &*x.text {
                        "(" => depth += 1,
                        ")" => depth -= 1,
                        "," if depth == 1 => {
                            args.push(Vec::new());
                            continue;
                        }
                        _ => {}
                    }
                    if depth > 0
                        && let Some(a) = args.last_mut()
                    {
                        a.push(x.clone());
                    }
                }
                if args.len() != names.len().max(1) {
                    return wrong(w.line, &w.text, "Macro invoked with wrong number of arguments");
                }
                let mut done = Vec::with_capacity(args.len());
                for a in &args {
                    let mut one = Vec::new();
                    self.expand(a, busy, &mut one)?;
                    done.push(one);
                }
                let mut new = Vec::new();
                for b in body {
                    match names.iter().position(|n| *n == b.text) {
                        Some(k) => new.extend(done[k].iter().cloned()),
                        None => new.push(b),
                    }
                    if new.len() > MAX_WORDS {
                        return wrong(w.line, &w.text, "macros are too large");
                    }
                }
                body = new;
            }
            body.iter_mut().for_each(|b| b.line = w.line);
            busy.push(w.text.to_string());
            let r = self.expand(&body, busy, out);
            busy.pop();
            r?;
        }
        Ok(())
    }

    fn truth(&mut self, words: &[Word], line: u32) -> Made<bool> {
        let mut plain = Vec::new();
        let mut i = 0;
        while let Some(w) = words.get(i) {
            i += 1;
            if w.text != "defined" {
                plain.push(w.clone());
                continue;
            }
            let bracket = words.get(i).is_some_and(|n| n.text == "(");
            let name = words.get(i + usize::from(bracket)).map(|n| self.macros.contains_key(&*n.text));
            i += 1 + 2 * usize::from(bracket);
            plain.push(Word { text: if name == Some(true) { "1" } else { "0" }.into(), line });
        }
        let mut all = Vec::new();
        self.expand(&plain, &mut Vec::new(), &mut all)?;
        let mut m = Math { words: &all, at: 0, line, depth: 0 };
        let v = m.level(0)?;
        if m.at < all.len() {
            return wrong(line, &all[m.at].text, "unexpected token in a condition");
        }
        Ok(v != 0)
    }
}

/// Conditions of `#if`.
struct Math<'a> {
    words: &'a [Word],
    at: usize,
    line: u32,
    depth: usize,
}

const LEVELS: [&[&str]; 10] = [
    &["||"],
    &["&&"],
    &["|"],
    &["^"],
    &["&"],
    &["==", "!="],
    &["<", ">", "<=", ">="],
    &["<<", ">>"],
    &["+", "-"],
    &["*", "/", "%"],
];

impl Math<'_> {
    fn next(&mut self) -> &str {
        self.at += 1;
        self.words.get(self.at - 1).map_or("", |w| &w.text)
    }

    fn one(&mut self) -> Made<i64> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return wrong(self.line, "#if", "condition too deep");
        }
        let line = self.line;
        let v = match self.next() {
            "(" => {
                let v = self.level(0)?;
                if self.next() != ")" {
                    return wrong(line, "(", "missing )");
                }
                v
            }
            "!" => i64::from(self.one()? == 0),
            "-" => self.one()?.wrapping_neg(),
            "+" => self.one()?,
            "~" => !self.one()?,
            w => match number(w) {
                Some(n) => n,
                // Names that nobody has defined.
                None if w.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') => 0,
                None => return wrong(line, w, "unexpected token in a condition"),
            },
        };
        self.depth -= 1;
        Ok(v)
    }

    fn level(&mut self, n: usize) -> Made<i64> {
        let Some(signs) = LEVELS.get(n) else { return self.one() };
        let mut a = self.level(n + 1)?;
        while let Some(o) = self.words.get(self.at).filter(|w| signs.contains(&&*w.text)) {
            self.at += 1;
            let b = self.level(n + 1)?;
            a = match &*o.text {
                "||" => i64::from(a != 0 || b != 0),
                "&&" => i64::from(a != 0 && b != 0),
                "|" => a | b,
                "^" => a ^ b,
                "&" => a & b,
                "==" => i64::from(a == b),
                "!=" => i64::from(a != b),
                "<" => i64::from(a < b),
                ">" => i64::from(a > b),
                "<=" => i64::from(a <= b),
                ">=" => i64::from(a >= b),
                "<<" => a.wrapping_shl(b as u32),
                ">>" => a.wrapping_shr(b as u32),
                "+" => a.wrapping_add(b),
                "-" => a.wrapping_sub(b),
                "*" => a.wrapping_mul(b),
                _ if b == 0 => return wrong(self.line, &o.text, "division by zero"),
                "/" => a.wrapping_div(b),
                _ => a.wrapping_rem(b),
            };
        }
        Ok(a)
    }
}

fn number(w: &str) -> Option<i64> {
    let w = w.trim_end_matches(['u', 'U']);
    if let Some(h) = w.strip_prefix("0x").or_else(|| w.strip_prefix("0X")) {
        return i64::from_str_radix(h, 16).ok();
    }
    if w.len() > 1 && w.starts_with('0') { i64::from_str_radix(w, 8).ok() } else { w.parse().ok() }
}

const TYPES: &str = "void bool int uint float vec2 vec3 vec4 bvec2 bvec3 bvec4 ivec2 ivec3 ivec4 uvec2 uvec3 uvec4 \
    mat2 mat3 mat4 mat2x2 mat2x3 mat2x4 mat3x2 mat3x3 mat3x4 mat4x2 mat4x3 mat4x4 sampler2D samplerCube sampler3D \
    sampler2DArray sampler2DShadow samplerCubeShadow sampler2DArrayShadow isampler2D isampler3D isamplerCube \
    isampler2DArray usampler2D usampler3D usamplerCube usampler2DArray";
/// Those of them that WebGL 1 does not know.
const NEW_TYPES: &str = "uint uvec2 uvec3 uvec4 mat2x2 mat2x3 mat2x4 mat3x2 mat3x3 mat3x4 mat4x2 mat4x3 mat4x4 \
    sampler3D sampler2DArray sampler2DShadow samplerCubeShadow sampler2DArrayShadow isampler2D isampler3D \
    isamplerCube isampler2DArray usampler2D usampler3D usamplerCube usampler2DArray";
const WORDS: &str = "const uniform if else for while do break continue return discard in out inout struct true false \
    invariant";
const NEW_WORDS: &str = "switch case default flat smooth centroid layout";
const FUNCTIONS: &str = "radians degrees sin cos tan asin acos atan pow exp log exp2 log2 sqrt inversesqrt abs sign \
    floor ceil fract mod min max clamp mix step smoothstep length distance dot cross normalize faceforward reflect \
    refract matrixCompMult lessThan lessThanEqual greaterThan greaterThanEqual equal notEqual any all not";
const NEW_FUNCTIONS: &str = "sinh cosh tanh asinh acosh atanh trunc round roundEven modf isnan isinf floatBitsToInt \
    floatBitsToUint intBitsToFloat uintBitsToFloat packSnorm2x16 unpackSnorm2x16 packUnorm2x16 unpackUnorm2x16 \
    packHalf2x16 unpackHalf2x16 outerProduct transpose determinant inverse textureSize texture textureProj textureLod \
    textureOffset texelFetch texelFetchOffset textureProjOffset textureLodOffset textureProjLod textureProjLodOffset \
    textureGrad textureGradOffset textureProjGrad textureProjGradOffset dFdx dFdy fwidth";
/// Reserved for later, so no page may use them as names.
const RESERVED: &str = "asm class union enum typedef template this packed goto inline noinline volatile public static \
    extern external interface long short double half fixed unsigned superp input output hvec2 hvec3 hvec4 dvec2 dvec3 \
    dvec4 fvec2 fvec3 fvec4 sampler1D sampler1DShadow sampler2DRect sampler3DRect sampler2DRectShadow sizeof cast \
    namespace using";

fn has(list: &str, w: &str) -> bool {
    list.split_ascii_whitespace().any(|x| x == w)
}

/// Functions with other names in WebGL 1.
fn renamed(w: &str, vertex: bool, a: &Allowed) -> Option<&'static str> {
    Some(match w {
        "texture2D" | "textureCube" => "texture",
        "texture2DProj" => "textureProj",
        "texture2DLod" | "textureCubeLod" if vertex => "textureLod",
        "texture2DProjLod" if vertex => "textureProjLod",
        "texture2DLodEXT" | "textureCubeLodEXT" if a.texture_lod => "textureLod",
        "texture2DProjLodEXT" if a.texture_lod => "textureProjLod",
        "texture2DGradEXT" | "textureCubeGradEXT" if a.texture_lod => "textureGrad",
        "texture2DProjGradEXT" if a.texture_lod => "textureProjGrad",
        "dFdx" if a.derivatives => "dFdx",
        "dFdy" if a.derivatives => "dFdy",
        "fwidth" if a.derivatives => "fwidth",
        _ => return None,
    })
}

/// Runs the preprocessor. Also gives the version, 100 or 300.
fn prepared(text: &str, vertex: bool, allowed: &mut Allowed) -> Made<(u32, Vec<Word>)> {
    let clean = without_comments(text);
    let mut b = Before::default();
    let (mut out, mut live) = (Vec::new(), Vec::<(bool, bool, bool)>::new());
    let mut version = 100;
    let known = *allowed;
    let wants = std::mem::take(allowed);
    allowed.second = wants.second;
    for (n, v) in [("GL_ES", "1"), ("GL_FRAGMENT_PRECISION_HIGH", "1"), ("__VERSION__", "100"), ("__FILE__", "0")] {
        b.define(n, v);
    }
    let extensions = |second: bool| {
        [
            ("GL_OES_standard_derivatives", known.derivatives && !second),
            ("GL_EXT_frag_depth", known.frag_depth && !second),
            ("GL_EXT_shader_texture_lod", known.texture_lod && !second),
            ("GL_EXT_draw_buffers", known.draw_buffers && !second),
        ]
    };
    for (n, on) in extensions(false) {
        if on {
            b.define(n, "1");
        }
    }
    let (mut open, mut seen) = (Vec::new(), false);
    for (i, line) in clean.split('\n').enumerate() {
        let number = i as u32 + 1;
        let on = live.iter().all(|l| l.0);
        let Some(rest) = line.trim_start().strip_prefix('#') else {
            if on {
                seen |= !line.trim().is_empty();
                split(line, number, &mut open)?;
            }
            continue;
        };
        // Calls of macros may go on in the next line, but not past this.
        b.expand(&std::mem::take(&mut open), &mut Vec::new(), &mut out)?;
        let rest = rest.trim();
        let end = rest.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(rest.len());
        let (what, rest) = (&rest[..end], rest[end..].trim());
        let name = rest.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).next().unwrap_or_default();
        let mut words = Vec::new();
        if on && matches!(what, "if" | "define") || what == "elif" {
            split(rest, number, &mut words)?;
        }
        match what {
            "if" | "ifdef" | "ifndef" => {
                let yes = on
                    && match what {
                        "ifdef" => b.macros.contains_key(name),
                        "ifndef" => !b.macros.contains_key(name),
                        _ => b.truth(&words, number)?,
                    };
                if live.len() >= MAX_DEPTH {
                    return wrong(number, "#if", "too deep");
                }
                live.push((yes, yes || !on, false));
            }
            "elif" | "else" => {
                let Some(&(_, done, last)) = live.last() else { return wrong(number, what, "without #if") };
                if last {
                    return wrong(number, what, "after #else");
                }
                let yes = !done && (what == "else" || b.truth(&words, number)?);
                if let Some(l) = live.last_mut() {
                    *l = (yes, done || yes, what == "else");
                }
            }
            "endif" => {
                if live.pop().is_none() {
                    return wrong(number, "#endif", "without #if");
                }
            }
            _ if !on => {}
            "define" => {
                if name.is_empty() || name.starts_with("GL_") || name.contains("__") && b.macros.contains_key(name) {
                    return wrong(number, name, "macro name is reserved");
                }
                // A bracket right after the name begins a list of names.
                let names = if rest[name.len()..].starts_with('(') {
                    let end = words.iter().position(|w| w.text == ")").unwrap_or(words.len());
                    let names = words[2.min(end)..end].iter().filter(|w| w.text != ",").map(|w| w.text.to_string());
                    let names: Vec<String> = names.collect();
                    words.drain(..(end + 1).min(words.len()));
                    Some(names)
                } else {
                    words.drain(..1.min(words.len()));
                    None
                };
                b.macros.insert(name.into(), Macro { names, body: words });
            }
            "undef" => drop(b.macros.remove(name)),
            "error" => return wrong(number, "#error", rest),
            "extension" => {
                let how = rest.split_once(':').map_or("", |p| p.1.trim());
                let is_known = extensions(version == 300).iter().any(|e| e.0 == name && e.1);
                if how == "require" && !is_known {
                    return wrong(number, name, "extension is not supported");
                }
                if is_known && matches!(how, "enable" | "require" | "warn") {
                    match name {
                        "GL_OES_standard_derivatives" => allowed.derivatives = true,
                        "GL_EXT_frag_depth" => allowed.frag_depth = !vertex,
                        "GL_EXT_shader_texture_lod" => allowed.texture_lod = true,
                        _ => allowed.draw_buffers = true,
                    }
                }
            }
            "version" => {
                version = match rest.split_ascii_whitespace().collect::<Vec<_>>()[..] {
                    ["100"] => 100,
                    ["300", "es"] if known.second => 300,
                    _ => return wrong(number, rest, "client/version number not supported"),
                };
                if seen || version == 300 && !text.starts_with("#version") {
                    return wrong(number, "#version", "must be the first line");
                }
                b.define("__VERSION__", if version == 300 { "300" } else { "100" });
                for (n, _) in extensions(true).iter().filter(|_| version == 300) {
                    b.macros.remove(*n);
                }
            }
            "" | "pragma" | "line" => {}
            _ => return wrong(number, what, "invalid directive name"),
        }
        seen = true;
    }
    if !live.is_empty() {
        return wrong(clean.split('\n').count() as u32, "#if", "missing #endif");
    }
    b.expand(&open, &mut Vec::new(), &mut out)?;
    Ok((version, out))
}

/// The text for the driver.
pub fn translate(text: &str, vertex: bool, known: Allowed, buffers: u32) -> Made<String> {
    let mut allowed = known;
    let (version, words) = prepared(text, vertex, &mut allowed)?;
    let new = version == 300;
    let mut out = String::from("#version 430 core\n");
    // What a page gives by blocks always has the same places.
    if new {
        out.push_str("layout(std140) uniform;\n");
    }
    let mut body = String::with_capacity(text.len() * 2);
    let (mut line, mut color, mut data, mut round, mut in_layout) = (1, false, false, 0usize, None);
    // Fragments have no usual precision for numbers with a point.
    let mut is_precise = vertex;
    let mut i = 0;
    while let Some(w) = words.get(i) {
        let before = if i > 0 { &*words[i - 1].text } else { "" };
        let after = words.get(i + 1).map_or("", |w| &*w.text);
        i += 1;
        while line < w.line {
            body.push('\n');
            line += 1;
        }
        let t = &*w.text;
        match t {
            "(" => round += 1,
            ")" => {
                round = round.saturating_sub(1);
                in_layout = in_layout.filter(|d| *d <= round);
            }
            _ => {}
        }
        let is_name = t.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_');
        if !is_name {
            if t == "##" || t == "#" {
                return wrong(w.line, t, "syntax error");
            }
            let _ = write!(body, "{t} ");
            continue;
        }
        if t.len() > if new { 1024 } else { 256 } {
            return wrong(w.line, "", "identifier too long");
        }
        if before == "." {
            let is_range = i >= 3 && words[i - 3].text == "gl_DepthRange";
            let is_length = new && t == "length" && after == "(";
            let own = if is_part(t) || is_range || is_length { "" } else { OWN };
            let _ = write!(body, "{own}{t} ");
            continue;
        }
        if in_layout.is_some() {
            if !matches!(t, "location" | "std140" | "row_major" | "column_major") {
                return wrong(w.line, t, "invalid layout qualifier");
            }
            let _ = write!(body, "{t} ");
            continue;
        }
        match t {
            "precision" => {
                let kind = words.get(i + 1).map_or("", |w| &*w.text);
                let is_good = matches!(after, "highp" | "mediump" | "lowp")
                    && has(TYPES, kind)
                    && words.get(i + 2).is_some_and(|w| w.text == ";");
                if !is_good {
                    return wrong(w.line, after, "syntax error");
                }
                is_precise |= kind == "float";
                i += 3;
                continue;
            }
            "highp" | "mediump" | "lowp" => {
                if has(TYPES, after) && !after.starts_with(['i', 'u', 'b', 's']) {
                    // This one says it itself.
                    let _ = write!(body, "{after} ");
                    i += 1;
                }
                continue;
            }
            "attribute" if !new && vertex => body.push_str("in "),
            "varying" if !new => body.push_str(if vertex { "out " } else { "in " }),
            "layout" if new => {
                in_layout = Some(round + 1);
                body.push_str("layout ");
            }
            _ if t == "main" || has(WORDS, t) || new && has(NEW_WORDS, t) => {
                let _ = write!(body, "{t} ");
            }
            _ if has(TYPES, t) && (new || !has(NEW_TYPES, t)) => {
                // Calls make values, which need none.
                if !is_precise && after != "(" && (t == "float" || t.starts_with("vec") || t.starts_with("mat")) {
                    return wrong(w.line, "", "No precision specified for (float)");
                }
                let _ = write!(body, "{t} ");
            }
            _ if has(FUNCTIONS, t) || new && has(NEW_FUNCTIONS, t) => {
                let _ = write!(body, "{t} ");
            }
            _ if t.starts_with("gl_") => {
                let text = match t {
                    "gl_Position" | "gl_PointSize" if vertex => t,
                    "gl_VertexID" | "gl_InstanceID" if vertex && new => t,
                    "gl_FragCoord" | "gl_FrontFacing" | "gl_PointCoord" if !vertex => t,
                    "gl_FragDepth" if !vertex && new => t,
                    "gl_FragDepthEXT" if allowed.frag_depth => "gl_FragDepth",
                    "gl_FragColor" if !vertex && !new => {
                        color = true;
                        "webgl_Color"
                    }
                    "gl_FragData" if !vertex && !new => {
                        data = true;
                        "webgl_Data"
                    }
                    "gl_DepthRange" => t,
                    "gl_MaxDrawBuffers" => {
                        let n = if new || allowed.draw_buffers { buffers } else { 1 };
                        let _ = write!(body, "{n} ");
                        continue;
                    }
                    "gl_MaxVertexAttribs"
                    | "gl_MaxVertexUniformVectors"
                    | "gl_MaxVertexTextureImageUnits"
                    | "gl_MaxCombinedTextureImageUnits"
                    | "gl_MaxTextureImageUnits"
                    | "gl_MaxFragmentUniformVectors" => t,
                    "gl_MaxVaryingVectors" if !new => t,
                    "gl_MaxVertexOutputVectors" | "gl_MaxFragmentInputVectors" if new => {
                        body.push_str("gl_MaxVaryingVectors ");
                        continue;
                    }
                    "gl_MinProgramTexelOffset" | "gl_MaxProgramTexelOffset" if new => t,
                    _ => return wrong(w.line, t, "undeclared identifier"),
                };
                let _ = write!(body, "{text} ");
            }
            _ if has(RESERVED, t) || t.starts_with("webgl_") || t.starts_with("_webgl_") => {
                return wrong(w.line, t, "reserved word");
            }
            _ => match renamed(t, vertex, &allowed).filter(|_| !new && after == "(") {
                Some(n) => {
                    let _ = write!(body, "{n} ");
                }
                None if is_part(t) => {
                    let _ = write!(body, "{t} ");
                }
                None => {
                    let _ = write!(body, "{OWN}{t} ");
                }
            },
        }
    }
    if color && data {
        return wrong(line, "gl_FragData", "cannot use both gl_FragData and gl_FragColor");
    }
    if color {
        out.push_str("layout(location = 0) out vec4 webgl_Color;\n");
    }
    if data {
        let n = if allowed.draw_buffers { buffers } else { 1 };
        let _ = writeln!(out, "layout(location = 0) out vec4 webgl_Data[{n}];");
    }
    out.push_str("#line 1\n");
    Ok(out + &body + "\n")
}

/// Brings the log of a driver into the form that pages know.
pub fn log(text: &str) -> String {
    let mut out = String::new();
    for l in told(text).lines().filter(|l| !l.trim().is_empty()) {
        // `0:12(5): error: …` or `0(12) : error C1: …` or `ERROR: 0:12: …`
        let number = |t: &str| t.chars().take_while(char::is_ascii_digit).collect::<String>();
        let (line, why) = match l.strip_prefix("0:").or_else(|| l.strip_prefix("0(")) {
            Some(r) => (number(r), l.split_once(": ").map_or(l, |p| p.1)),
            None => (String::new(), l),
        };
        let lower = why.to_ascii_lowercase();
        if line.is_empty() || !lower.starts_with("error") && !lower.starts_with("warning") {
            let _ = writeln!(out, "{l}");
            continue;
        }
        let kind = if lower.starts_with("error") { "ERROR" } else { "WARNING" };
        let _ = writeln!(out, "{kind}: 0:{line}: {}", why.split_once(": ").map_or(why, |p| p.1));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Allowed {
        Allowed { second: true, derivatives: true, frag_depth: true, texture_lod: true, draw_buffers: true }
    }

    fn body(text: &str, vertex: bool) -> String {
        let made = translate(text, vertex, all(), 4).unwrap_or_else(|e| e);
        made.split("#line 1\n").last().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn names_of_pages_are_their_own() {
        let t = body(
            "attribute vec3 input1; varying vec2 st; void main(){ st = input1.xy; gl_Position = vec4(input1, 1); }",
            true,
        );
        assert_eq!(
            t,
            "in vec3 _uinput1 ; out vec2 st ; void main ( ) { st = _uinput1 . xy ; gl_Position = vec4 ( _uinput1 , 1 ) ; }"
        );
    }

    #[test]
    fn conditions_and_macros() {
        let t = body(
            "#define TWICE(x) ((x)*2)\n#if defined(GL_ES) && __VERSION__ == 100 // x\n#define N TWICE(3)\n#else\nwrong\n#endif\nint a[N];",
            true,
        );
        assert_eq!(t, "int a [ ( ( 3 ) * 2 ) ] ;");
        assert!(body("#define A B\n#define B A\nint A;", true).starts_with("int _uA"));
        assert!(body("#if 1/0\n#endif", true).contains("division by zero"));
        assert!(body("#if (((\n#endif", true).starts_with("ERROR"));
        assert!(body("#endif", true).starts_with("ERROR"));
    }

    #[test]
    fn second_version() {
        let t = body(
            "#version 300 es\nprecision highp float;\nlayout(location=1) out vec4 c; void main(){c=vec4(a.length(),b.length,1u,.5);}",
            false,
        );
        assert_eq!(
            t,
            "layout ( location = 1 ) out vec4 _uc ; void main ( ) { _uc = vec4 ( a . length ( ) , b . _ulength , 1u , .5 ) ; }"
        );
        assert!(body("\n#version 300 es\n", true).contains("first line"));
        assert!(translate("#version 300 es\n", true, Allowed::default(), 1).is_err());
    }

    #[test]
    fn names_there_and_back() {
        for n in ["a", "a.b[1].x", "lights[0]", "_u", "xyz.c"] {
            assert_eq!(outside(&inside(n)), n);
        }
        assert_eq!(told("no '_ua' in _ub_u"), "no 'a' in b_u");
        assert_eq!(log("0:7(3): error: `_ux' undeclared\n"), "ERROR: 0:7: `x' undeclared\n");
        assert_eq!(log("0(7) : error C1503: undefined variable \"_ux\"\n"), "ERROR: 0:7: undefined variable \"x\"\n");
    }

    /// Whatever is written there, it ends, and nothing strange gets through.
    #[test]
    fn hostile_text() {
        let pieces = [
            "#define A(x) x x x\n",
            "A(A(A(A(",
            "#if ",
            "(((((",
            "\"",
            "@",
            "\\\n",
            "/*",
            "ő",
            "#version 300 es\n",
            "0x",
            "1e+",
            "..5",
            "#",
            "##",
            "layout(",
            ")",
            "binding=3",
            "gl_X",
            "precision ",
            "highp ",
            "vec4 ",
            "a.",
            "\0",
            "#extension GL_NV_x : require\n",
        ];
        let mut seed = 7u32;
        for _ in 0..4000 {
            let mut text = String::new();
            for _ in 0..12 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                text.push_str(pieces[(seed >> 16) as usize % pieces.len()]);
            }
            for vertex in [true, false] {
                if let Ok(t) = translate(&text, vertex, all(), 4) {
                    assert!(!t.contains(" binding") && !t.contains(['"', '@', '\0', '\\']), "{text}");
                }
            }
        }
        let bomb: String = (0..40).fold("#define X0 a\n".into(), |s, i| s + &format!("#define X{} X{i} X{i}\n", i + 1));
        assert!(translate(&(bomb + "X40"), true, all(), 4).is_err());
    }
}
