//! Tokens to syntax tree, by recursive descent.

use crate::SyntaxError;
use crate::ast::*;
use crate::lexer::{Lexer, T, Token, to_name};
use crate::pieces;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

type Result<X> = std::result::Result<X, SyntaxError>;

/// Deeper nesting than any real program has; protects the stack.
const MAX_DEPTH: u32 = 1200;
/// `a + b + c…` nests to the left and is limited separately.
const MAX_CHAIN: u32 = 5000;
/// For threads that read a part. Enough for the deepest nesting.
const STACK: usize = 32 << 20;

struct Parser<'s> {
    lexer: Lexer<'s>,
    tok: Token,
    /// End of the previous token.
    last_end: u32,
    depth: u32,
    strict: bool,
    module: bool,
    in_function: bool,
    in_async: bool,
    in_generator: bool,
    /// `in` ends an expression in the head of a `for`.
    no_in: bool,
    /// An object like `{a = 1}` that has to turn out to be a pattern.
    cover: Option<u32>,
    labels: Vec<Name>,
    loops: u32,
    switches: u32,
    /// Inside of a `with`, where names can mean anything.
    withs: u32,
    /// The function that starts here is wanted in full.
    wanted: u32,
    lazy_from: u32,
    /// Long texts are read by several threads.
    in_pieces: bool,
    /// Bytes that were looked at for that, which must not get out of hand when
    /// blocks are inside of blocks.
    searched: usize,
}

/// Shorter functions are not worth the bookkeeping.
pub const LAZY_FROM: u32 = 160;

pub fn parse(src: &str, module: bool) -> Result<Program> {
    parse_lazily(src, module, LAZY_FROM)
}

/// Skips functions from this length on, until they are called.
pub fn parse_lazily(src: &str, module: bool, lazy_from: u32) -> Result<Program> {
    let mut lexer = Lexer::new(src);
    lexer.strict = module;
    let mut p = parser(lexer, module)?;
    p.lazy_from = lazy_from;
    let body = p.body(T::Eof)?;
    Ok(Program { body, strict: p.strict, module })
}

#[cfg(test)]
pub fn parse_whole(src: &str, lazy_from: u32) -> Result<Program> {
    let mut p = parser(Lexer::new(src), false)?;
    (p.lazy_from, p.in_pieces) = (lazy_from, false);
    let body = p.body(T::Eof)?;
    Ok(Program { body, strict: p.strict, module: false })
}

/// Reads one function of a script again, which was skipped before. Nothing in
/// it can be wrong, or the script would not have started.
pub fn parse_skipped(src: &str, f: &Skipped, kind: FunctionKind, strict: bool, start: u32) -> Result<Function> {
    let mut lexer = Lexer::new(src);
    lexer.start_at(start);
    lexer.strict = strict;
    let mut p = parser(lexer, f.module)?;
    (p.strict, p.in_async, p.wanted, p.lazy_from) = (strict, false, start, f.lazy_from);
    // It is never long enough for that, although the script may be.
    p.in_pieces = false;
    let mut f = match kind {
        FunctionKind::Normal => *p.function(false)?,
        FunctionKind::Arrow => match p.assignment()? {
            Expr::Function(f) => *f,
            _ => return p.unexpected(),
        },
        _ => match p.member(kind == FunctionKind::DerivedConstructor)?.kind {
            MemberKind::Method(f) | MemberKind::Getter(f) | MemberKind::Setter(f) => *f,
            _ => return p.unexpected(),
        },
    };
    f.kind = kind;
    Ok(f)
}

fn parser(mut lexer: Lexer, module: bool) -> Result<Parser> {
    let tok = lexer.next_token()?;
    Ok(Parser {
        lexer,
        tok,
        last_end: 0,
        depth: 0,
        strict: module,
        module,
        in_function: false,
        in_async: module,
        in_generator: false,
        no_in: false,
        cover: None,
        labels: Vec::new(),
        loops: 0,
        switches: 0,
        withs: 0,
        wanted: u32::MAX,
        lazy_from: LAZY_FROM,
        in_pieces: true,
        searched: 0,
    })
}

/// The function that `new Function(params, body)` makes.
pub fn parse_function(src: &str) -> Result<Function> {
    let program = parse(src, false)?;
    match program.body.into_iter().next().map(|s| s.kind) {
        Some(StmtKind::Expr(Expr::Function(f))) => Ok(*f),
        _ => Err(SyntaxError { message: "invalid function".into(), pos: 0 }),
    }
}

fn is_reserved(n: &str) -> bool {
    matches!(
        n,
        "break"
            | "case"
            | "catch"
            | "class"
            | "const"
            | "continue"
            | "debugger"
            | "default"
            | "delete"
            | "do"
            | "else"
            | "enum"
            | "export"
            | "extends"
            | "false"
            | "finally"
            | "for"
            | "function"
            | "if"
            | "import"
            | "in"
            | "instanceof"
            | "new"
            | "null"
            | "return"
            | "super"
            | "switch"
            | "this"
            | "throw"
            | "true"
            | "try"
            | "typeof"
            | "var"
            | "void"
            | "while"
            | "with"
    )
}

fn is_strict_reserved(n: &str) -> bool {
    matches!(
        n,
        "implements" | "interface" | "let" | "package" | "private" | "protected" | "public" | "static" | "yield"
    )
}

fn describe(t: &Token) -> String {
    match t.t {
        T::Eof => "end of script".into(),
        T::Name => format!("'{}'", t.name),
        T::Num | T::BigInt => "number".into(),
        T::Str => "string".into(),
        T::Template => "template".into(),
        t => format!("token {t:?}"),
    }
}

/// How tightly a binary operator binds.
fn precedence(t: &Token, no_in: bool) -> u8 {
    match t.t {
        T::Nullish => 1,
        T::Or => 2,
        T::And => 3,
        T::BitOr => 4,
        T::BitXor => 5,
        T::BitAnd => 6,
        T::Eq | T::Ne | T::StrictEq | T::StrictNe => 7,
        T::Lt | T::Gt | T::Le | T::Ge => 8,
        T::Name if !t.is_word => 0,
        T::Name if !t.escaped && &*t.name == "instanceof" => 8,
        T::Name if !t.escaped && !no_in && &*t.name == "in" => 8,
        T::Shl | T::Shr | T::UShr => 9,
        T::Add | T::Sub => 10,
        T::Mul | T::Div | T::Rem => 11,
        T::Exp => 12,
        _ => 0,
    }
}

fn binary(t: &Token) -> Binary {
    match t.t {
        T::BitOr | T::BitOrAssign => Binary::BitOr,
        T::BitXor | T::BitXorAssign => Binary::BitXor,
        T::BitAnd | T::BitAndAssign => Binary::BitAnd,
        T::Eq => Binary::Eq,
        T::Ne => Binary::Ne,
        T::StrictEq => Binary::StrictEq,
        T::StrictNe => Binary::StrictNe,
        T::Lt => Binary::Lt,
        T::Gt => Binary::Gt,
        T::Le => Binary::Le,
        T::Ge => Binary::Ge,
        T::Name if &*t.name == "in" => Binary::In,
        T::Name => Binary::Instanceof,
        T::Shl | T::ShlAssign => Binary::Shl,
        T::Shr | T::ShrAssign => Binary::Shr,
        T::UShr | T::UShrAssign => Binary::UShr,
        T::Sub | T::SubAssign => Binary::Sub,
        T::Mul | T::MulAssign => Binary::Mul,
        T::Div | T::DivAssign => Binary::Div,
        T::Rem | T::RemAssign => Binary::Rem,
        T::Exp | T::ExpAssign => Binary::Exp,
        _ => Binary::Add,
    }
}

fn assign_op(t: &Token) -> Option<AssignOp> {
    Some(match t.t {
        T::Assign => AssignOp::Plain,
        T::AndAssign => AssignOp::Logical(Logical::And),
        T::OrAssign => AssignOp::Logical(Logical::Or),
        T::NullishAssign => AssignOp::Logical(Logical::Nullish),
        T::AddAssign
        | T::SubAssign
        | T::MulAssign
        | T::DivAssign
        | T::RemAssign
        | T::ExpAssign
        | T::ShlAssign
        | T::ShrAssign
        | T::UShrAssign
        | T::BitAndAssign
        | T::BitOrAssign
        | T::BitXorAssign => AssignOp::Binary(binary(t)),
        _ => return None,
    })
}

/// Names a pattern declares.
pub fn bound_names(p: &Pattern, out: &mut Vec<Name>) {
    match p {
        Pattern::Name(n, _) => out.push(n.clone()),
        Pattern::Member(_) => {}
        Pattern::Array(items, rest) => {
            items.iter().flatten().for_each(|e| bound_names(&e.target, out));
            rest.iter().for_each(|r| bound_names(r, out));
        }
        Pattern::Object(props, rest) => {
            props.iter().for_each(|(_, e)| bound_names(&e.target, out));
            rest.iter().for_each(|r| bound_names(r, out));
        }
    }
}

impl Parser<'_> {
    // ---- Tokens ----

    fn fail<X>(&self, message: impl Into<String>) -> Result<X> {
        Err(SyntaxError { message: message.into(), pos: self.tok.start })
    }

    fn unexpected<X>(&self) -> Result<X> {
        self.fail(format!("unexpected {}", describe(&self.tok)))
    }

    fn advance(&mut self) -> Result<Token> {
        self.last_end = self.tok.end;
        let next = self.lexer.next_token()?;
        Ok(std::mem::replace(&mut self.tok, next))
    }

    fn at(&self, t: T) -> bool {
        self.tok.t == t
    }

    #[inline(always)]
    fn at_word(&self, w: &str) -> bool {
        debug_assert!(crate::lexer::WORDS.contains(&w));
        self.tok.is_word && self.tok.t == T::Name && !self.tok.escaped && &*self.tok.name == w
    }

    fn eat(&mut self, t: T) -> Result<bool> {
        let yes = self.at(t);
        if yes {
            self.advance()?;
        }
        Ok(yes)
    }

    fn eat_word(&mut self, w: &str) -> Result<bool> {
        let yes = self.at_word(w);
        if yes {
            self.advance()?;
        }
        Ok(yes)
    }

    fn expect(&mut self, t: T) -> Result<Token> {
        if self.at(t) { self.advance() } else { self.unexpected() }
    }

    fn expect_word(&mut self, w: &str) -> Result<()> {
        if self.eat_word(w)? { Ok(()) } else { self.unexpected() }
    }

    fn peek(&mut self) -> Result<Token> {
        self.lexer.peek_token()
    }

    /// The end of a statement, which may be implied by a line end.
    fn semicolon(&mut self) -> Result<()> {
        if self.eat(T::Semicolon)? || self.at(T::RBrace) || self.at(T::Eof) || self.tok.newline {
            return Ok(());
        }
        self.unexpected()
    }

    fn nested<X>(&mut self, f: impl FnOnce(&mut Self) -> Result<X>) -> Result<X> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.fail("too much nesting");
        }
        let r = f(self);
        self.depth -= 1;
        r
    }

    fn with_in<X>(&mut self, f: impl FnOnce(&mut Self) -> Result<X>) -> Result<X> {
        let old = std::mem::replace(&mut self.no_in, false);
        let r = f(self);
        self.no_in = old;
        r
    }

    /// Whether the current token can name a variable.
    fn is_binding(&self) -> bool {
        if !self.tok.is_word {
            return self.at(T::Name);
        }
        let n = &*self.tok.name;
        self.at(T::Name)
            && !is_reserved(n)
            && !(self.strict && is_strict_reserved(n))
            && !(n == "yield" && self.in_generator)
            && !(n == "await" && (self.in_async || self.module))
    }

    fn binding_name(&mut self) -> Result<(Name, u32)> {
        if !self.is_binding() {
            return self.unexpected();
        }
        if self.strict && self.tok.is_word && matches!(&*self.tok.name, "eval" | "arguments") {
            return self.fail("eval and arguments cannot be redefined");
        }
        let t = self.advance()?;
        Ok((t.name, t.start))
    }

    // ---- Statements ----

    /// Statements up to `end`, which is not consumed.
    fn body(&mut self, end: T) -> Result<Vec<Stmt>> {
        let mut out = Vec::new();
        let mut directives = true;
        let mut tried = false;
        while !self.at(end) {
            if self.at(T::Eof) {
                return self.unexpected();
            }
            let (start, stop) = (self.tok.start as usize, self.tok.end as usize);
            let is_string = self.at(T::Str);
            if directives && is_string && &self.lexer.source()[start + 1..stop - 1] == "use strict" {
                // It already applies to the token after it.
                let next = self.peek()?;
                if matches!(next.t, T::Semicolon | T::RBrace | T::Eof) || next.newline && next.t == T::Name {
                    (self.strict, self.lexer.strict) = (true, true);
                }
            }
            let s = self.statement(true)?;
            directives &= is_string && matches!(s.kind, StmtKind::Expr(Expr::Str(_)));
            // After a long one it may be worth to look again.
            tried &= (self.tok.start as usize).saturating_sub(start) < pieces::LONG;
            out.push(s);
            if !directives
                && !std::mem::replace(&mut tried, true)
                && let Some(more) = self.pieces(end)
            {
                out.extend(more);
                break;
            }
        }
        Ok(out)
    }

    /// Reads the statements from here to the end of the body with several
    /// threads. Nothing has happened if that does not work.
    fn pieces(&mut self, end: T) -> Option<Vec<Stmt>> {
        let start = self.tok.start as usize;
        let is_long = self.lexer.source().len() - start > pieces::LONG;
        // Inside of loops and the like, `break` depends on what is around.
        let is_free = self.labels.is_empty() && self.loops == 0 && self.switches == 0;
        if !is_long || !is_free || !self.in_pieces {
            return None;
        }
        let cuts = pieces::cuts(self.lexer.source(), start);
        let stop = cuts.last().copied().unwrap_or(start + 2 * pieces::LONG);
        let source = self.lexer.source();
        self.searched += stop - start;
        self.in_pieces &= self.searched < source.len() * 4;
        let closes = if end == T::Eof { stop == source.len() } else { source.as_bytes().get(stop) == Some(&b'}') };
        if cuts.len() < 3 || !closes {
            return None;
        }
        let from: Vec<usize> = std::iter::once(start).chain(cuts.iter().copied()).collect();
        let next = AtomicUsize::new(0);
        let failed = AtomicBool::new(false);
        let done: Vec<OnceLock<Vec<Stmt>>> = cuts.iter().map(|_| OnceLock::new()).collect();
        let this = &*self;
        let work = || {
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= cuts.len() || failed.load(Ordering::Relaxed) {
                    break;
                }
                match this.piece(from[i], cuts[i], (i + 1 == cuts.len()).then_some(end)) {
                    Some(s) => drop(done[i].set(s)),
                    None => failed.store(true, Ordering::Relaxed),
                }
            }
        };
        let threads = std::thread::available_parallelism().map_or(1, usize::from).min(cuts.len()).min(8);
        std::thread::scope(|s| {
            for _ in 1..threads {
                let _ = std::thread::Builder::new().stack_size(STACK).spawn_scoped(s, work);
            }
            work();
        });
        let done: Option<Vec<Vec<Stmt>>> = done.into_iter().map(OnceLock::into_inner).collect();
        let Some(done) = done else {
            // The guesses are bad here; reading it twice was enough.
            self.in_pieces = false;
            return None;
        };
        self.lexer.start_at(stop as u32);
        self.tok = self.lexer.next_token().ok()?;
        self.last_end = stop as u32;
        Some(done.into_iter().flatten().collect())
    }

    /// The statements from `start`, if one of them ends at `stop`.
    fn piece(&self, start: usize, stop: usize, end: Option<T>) -> Option<Vec<Stmt>> {
        let mut lexer = Lexer::new(self.lexer.source());
        lexer.start_at(start as u32);
        lexer.strict = self.strict;
        let mut p = parser(lexer, self.module).ok()?;
        (p.depth, p.in_pieces, p.searched) = (self.depth, self.in_pieces, self.searched);
        (p.strict, p.in_function, p.in_async, p.in_generator) =
            (self.strict, self.in_function, self.in_async, self.in_generator);
        (p.withs, p.wanted, p.lazy_from) = (self.withs, self.wanted, self.lazy_from);
        let mut out = Vec::new();
        while (p.tok.start as usize) < stop && !p.at(T::Eof) {
            out.push(p.statement(true).ok()?);
        }
        let fits = match end {
            Some(end) => p.at(end) && p.tok.start as usize == stop,
            // Nothing after it has been read as part of a statement.
            None => p.last_end as usize == stop,
        };
        fits.then_some(out)
    }

    fn block(&mut self) -> Result<Vec<Stmt>> {
        self.expect(T::LBrace)?;
        let mut out = self.pieces(T::RBrace).unwrap_or_default();
        while !self.at(T::RBrace) {
            out.push(self.statement(true)?);
        }
        self.advance()?;
        Ok(out)
    }

    fn statement(&mut self, declarations: bool) -> Result<Stmt> {
        let pos = self.tok.start;
        let kind = self.nested(|p| p.statement_kind(declarations))?;
        Ok(Stmt { pos, kind })
    }

    fn substatement(&mut self) -> Result<Box<Stmt>> {
        Ok(Box::new(self.statement(false)?))
    }

    fn statement_kind(&mut self, declarations: bool) -> Result<StmtKind> {
        match self.tok.t {
            T::LBrace => return Ok(StmtKind::Block(self.block()?)),
            T::Semicolon => {
                self.advance()?;
                return Ok(StmtKind::Empty);
            }
            T::Name if !self.tok.escaped => {}
            _ => return self.expression_statement(),
        }
        let name = self.tok.name.clone();
        match &*name {
            "var" => {
                let v = self.variables(VarKind::Var)?;
                self.semicolon()?;
                Ok(v)
            }
            "let" | "const" if self.starts_declaration()? => {
                if !declarations {
                    return self.fail("a declaration needs a block here");
                }
                let v = self.variables(if &*name == "let" { VarKind::Let } else { VarKind::Const })?;
                self.semicolon()?;
                Ok(v)
            }
            "function" => Ok(StmtKind::Function(self.function_declaration(false)?)),
            "async" if self.async_function()? => Ok(StmtKind::Function(self.function_declaration(false)?)),
            "class" => {
                if !declarations {
                    return self.fail("a declaration needs a block here");
                }
                let c = self.class()?;
                if c.name.is_none() {
                    return self.fail("a class needs a name here");
                }
                Ok(StmtKind::Class(Box::new(c)))
            }
            "if" => {
                self.advance()?;
                let test = self.condition()?;
                let yes = self.substatement()?;
                let no = if self.eat_word("else")? { Some(self.substatement()?) } else { None };
                Ok(StmtKind::If(test, yes, no))
            }
            "for" => self.for_statement(),
            "while" => {
                self.advance()?;
                let test = self.condition()?;
                Ok(StmtKind::While(test, self.loop_body()?))
            }
            "do" => {
                self.advance()?;
                let body = self.loop_body()?;
                self.expect_word("while")?;
                let test = self.condition()?;
                self.eat(T::Semicolon)?;
                Ok(StmtKind::DoWhile(body, test))
            }
            "return" => {
                if !self.in_function {
                    return self.fail("return outside of a function");
                }
                self.advance()?;
                let ends = self.tok.newline || matches!(self.tok.t, T::Semicolon | T::RBrace | T::Eof);
                let value = if ends { None } else { Some(self.expression()?) };
                self.semicolon()?;
                Ok(StmtKind::Return(value))
            }
            "break" | "continue" => {
                let is_break = &*name == "break";
                self.advance()?;
                let label = (self.at(T::Name) && !self.tok.newline).then(|| self.tok.name.clone());
                match &label {
                    Some(l) if self.labels.contains(l) => drop(self.advance()?),
                    Some(l) => return self.fail(format!("unknown label '{l}'")),
                    None if self.loops > 0 || is_break && self.switches > 0 => {}
                    None => return self.fail(format!("{name} outside of a loop")),
                }
                self.semicolon()?;
                Ok(if is_break { StmtKind::Break(label) } else { StmtKind::Continue(label) })
            }
            "throw" => {
                self.advance()?;
                if self.tok.newline {
                    return self.fail("a line may not end after throw");
                }
                let e = self.expression()?;
                self.semicolon()?;
                Ok(StmtKind::Throw(e))
            }
            "try" => self.try_statement(),
            "switch" => self.switch_statement(),
            "debugger" => {
                self.advance()?;
                self.semicolon()?;
                Ok(StmtKind::Empty)
            }
            "with" if !self.strict => {
                self.advance()?;
                let object = self.condition()?;
                self.withs += 1;
                let body = self.substatement();
                self.withs -= 1;
                Ok(StmtKind::With(object, body?))
            }
            "import" if !matches!(self.peek()?.t, T::LParen | T::Dot) => self.import(),
            "export" => self.export(),
            _ => {
                if self.is_binding() && self.peek()?.t == T::Colon {
                    let label = self.advance()?.name;
                    self.advance()?;
                    if self.labels.contains(&label) {
                        return self.fail(format!("label '{label}' is used twice"));
                    }
                    self.labels.push(label.clone());
                    let body = self.statement(false);
                    self.labels.pop();
                    return Ok(StmtKind::Labeled(label, Box::new(body?)));
                }
                self.expression_statement()
            }
        }
    }

    fn expression_statement(&mut self) -> Result<StmtKind> {
        let e = self.expression()?;
        self.semicolon()?;
        Ok(StmtKind::Expr(e))
    }

    fn condition(&mut self) -> Result<Expr> {
        self.expect(T::LParen)?;
        let e = self.expression()?;
        self.expect(T::RParen)?;
        Ok(e)
    }

    fn loop_body(&mut self) -> Result<Box<Stmt>> {
        self.loops += 1;
        let b = self.substatement();
        self.loops -= 1;
        b
    }

    /// `let` is an ordinary name unless something to declare follows.
    fn starts_declaration(&mut self) -> Result<bool> {
        if &*self.tok.name == "const" {
            return Ok(true);
        }
        let next = self.peek()?;
        Ok(matches!(next.t, T::LBrace | T::LBracket)
            || next.t == T::Name && (next.escaped || !matches!(&*next.name, "in" | "instanceof")))
    }

    fn async_function(&mut self) -> Result<bool> {
        let next = self.peek()?;
        Ok(next.t == T::Name && !next.escaped && !next.newline && &*next.name == "function")
    }

    fn variables(&mut self, kind: VarKind) -> Result<StmtKind> {
        self.advance()?;
        let mut out = Vec::new();
        loop {
            let target = self.pattern()?;
            let value = if self.eat(T::Assign)? { Some(self.assignment()?) } else { None };
            // The head of a `for … of` has no values.
            let each = self.at_word("of") || self.at_word("in");
            if value.is_none() && !each && (kind == VarKind::Const || !matches!(target, Pattern::Name(..))) {
                return self.fail("missing initial value");
            }
            out.push((target, value));
            if !self.eat(T::Comma)? {
                return Ok(StmtKind::Var(kind, out));
            }
        }
    }

    fn for_statement(&mut self) -> Result<StmtKind> {
        self.advance()?;
        let is_await = self.in_async && self.eat_word("await")?;
        self.expect(T::LParen)?;
        let pos = self.tok.start;
        let mut init = None;
        if !self.at(T::Semicolon) {
            let word = self.tok.name.clone();
            let kind = match &*word {
                _ if !self.at(T::Name) || self.tok.escaped => None,
                "var" => Some(VarKind::Var),
                "const" => Some(VarKind::Const),
                "let" if self.starts_declaration()? => Some(VarKind::Let),
                _ => None,
            };
            let old = std::mem::replace(&mut self.no_in, true);
            let first = match kind {
                Some(k) => self.variables(k),
                None => self.raw_expression().map(StmtKind::Expr),
            };
            self.no_in = old;
            let first = first?;
            let each = match (self.at_word("of"), self.at_word("in")) {
                (true, _) if is_await => Some(Each::AwaitOf),
                (true, _) => Some(Each::Of),
                (_, true) => Some(Each::In),
                _ => None,
            };
            if let Some(each) = each {
                let head = match first {
                    StmtKind::Var(k, mut d) if d.len() == 1 && d[0].1.is_none() => ForHead::Declare(k, d.remove(0).0),
                    StmtKind::Expr(e) => {
                        self.cover = None;
                        ForHead::Assign(self.to_pattern(e)?)
                    }
                    _ => return self.fail("invalid head of a for loop"),
                };
                self.advance()?;
                let object = if each == Each::In { self.expression()? } else { self.assignment_checked()? };
                self.expect(T::RParen)?;
                return Ok(StmtKind::ForEach { kind: each, head, object, body: self.loop_body()? });
            }
            self.check_cover()?;
            init = Some(Box::new(Stmt { pos, kind: first }));
        }
        if is_await {
            return self.unexpected();
        }
        self.expect(T::Semicolon)?;
        let test = if self.at(T::Semicolon) { None } else { Some(self.expression()?) };
        self.expect(T::Semicolon)?;
        let update = if self.at(T::RParen) { None } else { Some(self.expression()?) };
        self.expect(T::RParen)?;
        Ok(StmtKind::For { init, test, update, body: self.loop_body()? })
    }

    fn try_statement(&mut self) -> Result<StmtKind> {
        self.advance()?;
        let block = self.block()?;
        let mut handler = None;
        if self.eat_word("catch")? {
            let mut param = None;
            if self.eat(T::LParen)? {
                param = Some(self.pattern()?);
                self.expect(T::RParen)?;
            }
            handler = Some((param, self.block()?));
        }
        let finalizer = if self.eat_word("finally")? { Some(self.block()?) } else { None };
        if handler.is_none() && finalizer.is_none() {
            return self.fail("try needs catch or finally");
        }
        Ok(StmtKind::Try(Box::new(Try { block, handler, finalizer })))
    }

    fn switch_statement(&mut self) -> Result<StmtKind> {
        self.advance()?;
        let value = self.condition()?;
        self.expect(T::LBrace)?;
        self.switches += 1;
        let mut cases: Vec<(Option<Expr>, Vec<Stmt>)> = Vec::new();
        while !self.eat(T::RBrace)? {
            let test = if self.eat_word("default")? {
                if cases.iter().any(|c| c.0.is_none()) {
                    return self.fail("second default in a switch");
                }
                None
            } else {
                self.expect_word("case")?;
                Some(self.expression()?)
            };
            self.expect(T::Colon)?;
            let mut body = Vec::new();
            while !self.at(T::RBrace) && !self.at_word("case") && !self.at_word("default") {
                body.push(self.statement(true)?);
            }
            cases.push((test, body));
        }
        self.switches -= 1;
        Ok(StmtKind::Switch(value, cases))
    }

    // ---- Modules ----

    fn module_source(&mut self) -> Result<Name> {
        let t = self.expect(T::Str)?;
        self.semicolon()?;
        to_name(&t.units).map_or_else(|| self.fail("invalid module name"), Ok)
    }

    /// A name in braces: any word or a string.
    fn module_name(&mut self) -> Result<Name> {
        let t = self.advance()?;
        match t.t {
            T::Name => Ok(t.name),
            T::Str => to_name(&t.units).map_or_else(|| self.fail("invalid name"), Ok),
            _ => self.fail("unexpected token"),
        }
    }

    fn import(&mut self) -> Result<StmtKind> {
        if !self.module || self.depth > 1 {
            return self.fail("import is only allowed at the top of a module");
        }
        self.advance()?;
        let mut names = Vec::new();
        if self.at(T::Str) {
            return Ok(StmtKind::Import(names, self.module_source()?));
        }
        let mut more = true;
        if self.at(T::Name) {
            names.push((Some("default".into()), self.binding_name()?.0));
            more = self.eat(T::Comma)?;
        }
        if more && self.eat(T::Mul)? {
            self.expect_word("as")?;
            names.push((None, self.binding_name()?.0));
        } else if more {
            self.expect(T::LBrace)?;
            while !self.eat(T::RBrace)? {
                let follows = self.peek()?;
                if self.at(T::Name) && !(follows.t == T::Name && &*follows.name == "as") {
                    let n = self.binding_name()?.0;
                    names.push((Some(n.clone()), n));
                } else {
                    let n = self.module_name()?;
                    self.expect_word("as")?;
                    names.push((Some(n), self.binding_name()?.0));
                }
                if !self.at(T::RBrace) {
                    self.expect(T::Comma)?;
                }
            }
        }
        self.expect_word("from")?;
        Ok(StmtKind::Import(names, self.module_source()?))
    }

    fn export(&mut self) -> Result<StmtKind> {
        if !self.module || self.depth > 1 {
            return self.fail("export is only allowed at the top of a module");
        }
        self.advance()?;
        if self.eat(T::Mul)? {
            let name = if self.eat_word("as")? { Some(self.module_name()?) } else { None };
            self.expect_word("from")?;
            return Ok(StmtKind::ExportAll(name, self.module_source()?));
        }
        if self.eat(T::LBrace)? {
            let mut names = Vec::new();
            while !self.eat(T::RBrace)? {
                let local = self.module_name()?;
                let exported = if self.eat_word("as")? { self.module_name()? } else { local.clone() };
                names.push((local, exported));
                if !self.at(T::RBrace) {
                    self.expect(T::Comma)?;
                }
            }
            if self.eat_word("from")? {
                return Ok(StmtKind::ExportNames(names, Some(self.module_source()?)));
            }
            self.semicolon()?;
            return Ok(StmtKind::ExportNames(names, None));
        }
        if !self.eat_word("default")? {
            return Ok(StmtKind::ExportDeclaration(Box::new(self.statement(true)?)));
        }
        // Declarations with a name are visible in the module as well.
        let is_async = self.at_word("async") && self.async_function()?;
        if self.at_word("function") || is_async {
            let f = self.function_declaration(true)?;
            if f.name.is_some() {
                let pos = self.tok.start;
                return Ok(StmtKind::ExportDefault(Expr::Function(f))).map(|k| hoist_default(k, pos));
            }
            return Ok(StmtKind::ExportDefault(Expr::Function(f)));
        }
        if self.at_word("class") {
            return Ok(StmtKind::ExportDefault(Expr::Class(Box::new(self.class()?))));
        }
        let e = self.assignment_checked()?;
        self.semicolon()?;
        Ok(StmtKind::ExportDefault(e))
    }

    // ---- Patterns ----

    fn pattern(&mut self) -> Result<Pattern> {
        self.nested(|p| {
            if p.eat(T::LBracket)? {
                let mut items = Vec::new();
                while !p.eat(T::RBracket)? {
                    if p.eat(T::Comma)? {
                        items.push(None);
                        continue;
                    }
                    if p.eat(T::Ellipsis)? {
                        let rest = p.pattern()?;
                        p.expect(T::RBracket)?;
                        return Ok(Pattern::Array(items, Some(Box::new(rest))));
                    }
                    items.push(Some(p.element()?));
                    if !p.at(T::RBracket) {
                        p.expect(T::Comma)?;
                    }
                }
                return Ok(Pattern::Array(items, None));
            }
            if !p.eat(T::LBrace)? {
                let (n, pos) = p.binding_name()?;
                return Ok(Pattern::Name(n, pos));
            }
            let mut props = Vec::new();
            while !p.eat(T::RBrace)? {
                if p.eat(T::Ellipsis)? {
                    let rest = p.pattern()?;
                    p.expect(T::RBrace)?;
                    return Ok(Pattern::Object(props, Some(Box::new(rest))));
                }
                if p.is_binding() && p.peek()?.t != T::Colon {
                    let (n, pos) = p.binding_name()?;
                    let default = p.initializer()?;
                    props.push((Key::Named(n.clone()), Element { target: Pattern::Name(n, pos), default }));
                } else {
                    let key = p.property_key()?;
                    p.expect(T::Colon)?;
                    props.push((key, p.element()?));
                }
                if !p.at(T::RBrace) {
                    p.expect(T::Comma)?;
                }
            }
            Ok(Pattern::Object(props, None))
        })
    }

    fn initializer(&mut self) -> Result<Option<Expr>> {
        if self.eat(T::Assign)? { Ok(Some(self.with_in(Self::assignment_checked)?)) } else { Ok(None) }
    }

    fn element(&mut self) -> Result<Element> {
        let target = self.pattern()?;
        Ok(Element { target, default: self.initializer()? })
    }

    /// Reads an expression again as the target of an assignment.
    fn to_pattern(&self, e: Expr) -> Result<Pattern> {
        match e {
            Expr::Ident(n, pos) => {
                if self.strict && matches!(&*n, "eval" | "arguments") {
                    return self.fail("eval and arguments cannot be assigned");
                }
                Ok(Pattern::Name(n, pos))
            }
            Expr::Member { .. } => Ok(Pattern::Member(e)),
            Expr::Array(items) => {
                let (n, mut out) = (items.len(), Vec::with_capacity(items.len()));
                for (i, item) in items.into_iter().enumerate() {
                    match item {
                        Some(Expr::Spread(r)) if i + 1 == n => {
                            return Ok(Pattern::Array(out, Some(Box::new(self.to_pattern(*r)?))));
                        }
                        Some(e) => out.push(Some(self.to_element(e)?)),
                        None => out.push(None),
                    }
                }
                Ok(Pattern::Array(out, None))
            }
            Expr::Object(items) => {
                let (n, mut out) = (items.len(), Vec::with_capacity(items.len()));
                for (i, item) in items.into_iter().enumerate() {
                    out.push(match item {
                        Prop::Init(k, e) => (k, self.to_element(e)?),
                        Prop::Shorthand(n) => {
                            (Key::Named(n.clone()), Element { target: Pattern::Name(n, 0), default: None })
                        }
                        Prop::CoverInit(n, e) => {
                            (Key::Named(n.clone()), Element { target: Pattern::Name(n, 0), default: Some(e) })
                        }
                        Prop::Spread(r) if i + 1 == n => {
                            return Ok(Pattern::Object(out, Some(Box::new(self.to_pattern(r)?))));
                        }
                        _ => return self.fail("invalid destructuring"),
                    });
                }
                Ok(Pattern::Object(out, None))
            }
            _ => self.fail("this cannot be assigned"),
        }
    }

    fn to_element(&self, e: Expr) -> Result<Element> {
        match e {
            Expr::Assign(AssignOp::Plain, target, value, _) => Ok(Element { target: *target, default: Some(*value) }),
            e => Ok(Element { target: self.to_pattern(e)?, default: None }),
        }
    }

    // ---- Functions and classes ----

    fn function_declaration(&mut self, may_be_anonymous: bool) -> Result<Box<Function>> {
        let f = self.function(true)?;
        if f.name.is_none() && !may_be_anonymous {
            return self.fail("a function needs a name here");
        }
        Ok(f)
    }

    /// `function` with everything in front of it.
    fn function(&mut self, declaration: bool) -> Result<Box<Function>> {
        let start = self.tok.start;
        let is_async = self.eat_word("async")?;
        self.expect_word("function")?;
        let is_generator = self.eat(T::Mul)?;
        let mut name = None;
        if self.at(T::Name) {
            // The name of an expression belongs to the function itself.
            let outer = (self.in_async, self.in_generator);
            if !declaration {
                (self.in_async, self.in_generator) = (is_async, is_generator);
            }
            name = Some(self.binding_name()?.0);
            (self.in_async, self.in_generator) = outer;
        }
        self.function_rest(name, FunctionKind::Normal, is_async, is_generator, start)
    }

    /// Runs `f` with the context of a new function.
    fn in_new_function<X>(
        &mut self,
        is_async: bool,
        is_generator: bool,
        f: impl FnOnce(&mut Self) -> Result<X>,
    ) -> Result<X> {
        let strict = self.strict;
        let labels = std::mem::take(&mut self.labels);
        let loops = std::mem::take(&mut self.loops);
        let switches = std::mem::take(&mut self.switches);
        let cover = self.cover.take();
        let no_in = std::mem::replace(&mut self.no_in, false);
        let old = (self.in_function, self.in_async, self.in_generator);
        (self.in_function, self.in_async, self.in_generator) = (true, is_async, is_generator);
        let r = self.nested(f);
        (self.in_function, self.in_async, self.in_generator) = old;
        (self.labels, self.loops, self.switches) = (labels, loops, switches);
        (self.cover, self.no_in) = (cover, no_in);
        (self.strict, self.lexer.strict) = (strict, strict);
        r
    }

    fn function_rest(
        &mut self,
        name: Option<Name>,
        kind: FunctionKind,
        is_async: bool,
        is_generator: bool,
        start: u32,
    ) -> Result<Box<Function>> {
        self.in_new_function(is_async, is_generator, |p| {
            p.expect(T::LParen)?;
            let mut params = Vec::new();
            let mut rest = None;
            while !p.eat(T::RParen)? {
                if p.eat(T::Ellipsis)? {
                    rest = Some(p.pattern()?);
                    p.expect(T::RParen)?;
                    break;
                }
                params.push(p.element()?);
                if !p.at(T::RParen) {
                    p.expect(T::Comma)?;
                }
            }
            let count_ok = match kind {
                FunctionKind::Getter => params.is_empty() && rest.is_none(),
                FunctionKind::Setter => params.len() == 1 && rest.is_none(),
                _ => true,
            };
            if !count_ok {
                return p.fail("wrong number of parameters");
            }
            p.expect(T::LBrace)?;
            let body = p.body(T::RBrace)?;
            let strict = p.strict;
            let end = p.tok.end;
            let source = (start, end);
            Ok(p.skip(Function { name, kind, is_async, is_generator, strict, params, rest, body, source, lazy: None }))
        })
        .and_then(|f| {
            // The next token belongs to the surroundings again.
            self.advance()?;
            Ok(Box::new(f))
        })
    }

    /// Lets go of what is only needed when the function is called.
    fn skip(&self, mut f: Function) -> Function {
        let (start, end) = f.source;
        if end - start < self.lazy_from || self.withs > 0 || start == self.wanted || self.runs_at_once(start) {
            return f;
        }
        f.lazy = Some(Box::new(Skipped {
            free: crate::free::of(&f),
            params: f.params.len() as u32,
            length: f.params.iter().take_while(|p| p.default.is_none()).count() as u32,
            module: self.module,
            lazy_from: self.lazy_from,
        }));
        (f.params, f.rest, f.body) = (Vec::new(), None, Vec::new());
        f
    }

    /// `(function() { … })()` and `!function() { … }()`, by what stands in
    /// front. As an argument of a call it may never run.
    fn runs_at_once(&self, start: u32) -> bool {
        let mut before = self.lexer.source()[..start as usize].bytes().rev().filter(|b| !b.is_ascii_whitespace());
        match before.next() {
            Some(b'!') => true,
            Some(b'(') => !matches!(before.next(), Some(b) if b.is_ascii_alphanumeric() || b"_$)]".contains(&b)),
            _ => false,
        }
    }

    fn arrow(&mut self, params: Vec<Expr>, is_async: bool, start: u32) -> Result<Expr> {
        if self.tok.newline {
            return self.unexpected();
        }
        self.cover = None;
        let (n, mut list, mut rest) = (params.len(), Vec::with_capacity(params.len()), None);
        for (i, e) in params.into_iter().enumerate() {
            match e {
                Expr::Spread(r) if i + 1 == n => rest = Some(self.to_pattern(*r)?),
                e => list.push(self.to_element(e)?),
            }
        }
        let mut names = Vec::new();
        list.iter().map(|e| &e.target).chain(&rest).for_each(|t| bound_names(t, &mut names));
        names.sort();
        if names.windows(2).any(|w| w[0] == w[1]) {
            return self.fail("a parameter is named twice");
        }
        let no_in = self.no_in;
        self.advance()?;
        let has_block = self.at(T::LBrace);
        let f = self.in_new_function(is_async, false, |p| {
            let body = if p.eat(T::LBrace)? {
                p.body(T::RBrace)?
            } else {
                p.no_in = no_in;
                let pos = p.tok.start;
                vec![Stmt { pos, kind: StmtKind::Return(Some(p.assignment_checked()?)) }]
            };
            let end = if has_block { p.tok.end } else { p.last_end };
            Ok(p.skip(Function {
                name: None,
                kind: FunctionKind::Arrow,
                is_async,
                is_generator: false,
                strict: p.strict,
                params: list,
                rest,
                body,
                source: (start, end),
                lazy: None,
            }))
        })?;
        if has_block {
            self.advance()?;
        }
        Ok(Expr::Function(Box::new(f)))
    }

    fn property_key(&mut self) -> Result<Key> {
        match self.tok.t {
            T::Name => Ok(Key::Named(self.advance()?.name)),
            T::Str => {
                let units = self.advance()?.units;
                Ok(to_name(&units).map_or(Key::Units(units), Key::Named))
            }
            T::Num => Ok(Key::Num(self.advance()?.num)),
            T::BigInt => Ok(Key::Named(self.advance()?.name)),
            T::LBracket => {
                self.advance()?;
                let e = self.with_in(Self::assignment_checked)?;
                self.expect(T::RBracket)?;
                Ok(Key::Computed(Box::new(e)))
            }
            _ => self.unexpected(),
        }
    }

    /// Whether the current word stands in front of a property name, instead
    /// of being one itself.
    fn is_modifier(&mut self, word: &str) -> Result<bool> {
        if !self.at_word(word) {
            return Ok(false);
        }
        let next = self.peek()?;
        let ends = matches!(next.t, T::LParen | T::Comma | T::RBrace | T::Colon | T::Assign | T::Semicolon | T::Eof);
        Ok(!ends && !(word == "async" && next.newline) && (word == "async" || next.t != T::Mul))
    }

    fn object(&mut self) -> Result<Expr> {
        self.expect(T::LBrace)?;
        let mut out = Vec::new();
        while !self.eat(T::RBrace)? {
            out.push(self.with_in(Self::property)?);
            if !self.at(T::RBrace) {
                self.expect(T::Comma)?;
            }
        }
        Ok(Expr::Object(out))
    }

    fn property(&mut self) -> Result<Prop> {
        let start = self.tok.start;
        if self.eat(T::Ellipsis)? {
            return Ok(Prop::Spread(self.assignment()?));
        }
        for (word, kind) in [("get", FunctionKind::Getter), ("set", FunctionKind::Setter)] {
            if self.is_modifier(word)? {
                self.advance()?;
                let key = self.property_key()?;
                let f = self.function_rest(None, kind, false, false, start)?;
                return Ok(if word == "get" { Prop::Getter(key, f) } else { Prop::Setter(key, f) });
            }
        }
        let is_async = self.is_modifier("async")?;
        if is_async {
            self.advance()?;
        }
        let is_generator = self.eat(T::Mul)?;
        let (binding, pos) = (self.is_binding(), self.tok.start);
        let key = self.property_key()?;
        if is_async || is_generator || self.at(T::LParen) {
            let f = self.function_rest(None, FunctionKind::Method, is_async, is_generator, start)?;
            return Ok(Prop::Method(key, f));
        }
        if self.eat(T::Colon)? {
            return Ok(Prop::Init(key, self.assignment()?));
        }
        let Key::Named(name) = key else { return self.unexpected() };
        if !binding {
            return self.unexpected();
        }
        if self.eat(T::Assign)? {
            self.cover.get_or_insert(pos);
            let cover = self.cover;
            let value = self.assignment()?;
            self.cover = cover;
            return Ok(Prop::CoverInit(name, value));
        }
        Ok(Prop::Shorthand(name))
    }

    fn class(&mut self) -> Result<Class> {
        let start = self.tok.start;
        let outer = self.strict;
        self.expect_word("class")?;
        (self.strict, self.lexer.strict) = (true, true);
        let name = if self.at(T::Name) && !self.at_word("extends") { Some(self.binding_name()?.0) } else { None };
        let parent = if self.eat_word("extends")? { Some(self.nested(Self::left_side)?) } else { None };
        self.expect(T::LBrace)?;
        let mut constructor = None;
        let mut members = Vec::new();
        while !self.at(T::RBrace) {
            if self.eat(T::Semicolon)? {
                continue;
            }
            let member = self.nested(|p| p.member(parent.is_some()))?;
            match member {
                Member { is_static: false, kind: MemberKind::Method(f), .. }
                    if matches!(f.kind, FunctionKind::Constructor | FunctionKind::DerivedConstructor) =>
                {
                    if constructor.replace(f).is_some() {
                        return self.fail("second constructor in a class");
                    }
                }
                m => members.push(m),
            }
        }
        (self.strict, self.lexer.strict) = (outer, outer);
        let end = self.advance()?.end;
        Ok(Class { name, parent, constructor, members, source: (start, end) })
    }

    fn member(&mut self, derived: bool) -> Result<Member> {
        let start = self.tok.start;
        let is_static = self.is_modifier("static")? || self.at_word("static") && self.peek()?.t == T::Mul;
        if is_static {
            self.advance()?;
            if self.at(T::LBrace) {
                let body = self.in_new_function(false, false, |p| {
                    p.advance()?;
                    p.in_function = false;
                    p.body(T::RBrace)
                })?;
                self.advance()?;
                return Ok(Member { is_static, key: Key::Num(0.0), kind: MemberKind::Block(body) });
            }
        }
        for (word, kind) in [("get", FunctionKind::Getter), ("set", FunctionKind::Setter)] {
            if self.is_modifier(word)? {
                self.advance()?;
                let key = self.class_key()?;
                let f = self.function_rest(None, kind, false, false, start)?;
                let kind = if word == "get" { MemberKind::Getter(f) } else { MemberKind::Setter(f) };
                return Ok(Member { is_static, key, kind });
            }
        }
        let is_async = self.is_modifier("async")?;
        if is_async {
            self.advance()?;
        }
        let is_generator = self.eat(T::Mul)?;
        let key = self.class_key()?;
        if is_async || is_generator || self.at(T::LParen) {
            let is_constructor = !is_static && matches!(&key, Key::Named(n) if &**n == "constructor");
            if is_constructor && (is_async || is_generator) {
                return self.fail("a constructor cannot be async or a generator");
            }
            let kind = match (is_constructor, derived) {
                (false, _) => FunctionKind::Method,
                (true, false) => FunctionKind::Constructor,
                (true, true) => FunctionKind::DerivedConstructor,
            };
            let f = self.function_rest(None, kind, is_async, is_generator, start)?;
            return Ok(Member { is_static, key, kind: MemberKind::Method(f) });
        }
        // The value of a field runs like the body of a method.
        let value = if self.at(T::Assign) {
            self.in_new_function(false, false, |p| {
                p.advance()?;
                p.assignment_checked().map(Some)
            })?
        } else {
            None
        };
        (self.strict, self.lexer.strict) = (true, true);
        self.semicolon()?;
        Ok(Member { is_static, key, kind: MemberKind::Field(value) })
    }

    fn class_key(&mut self) -> Result<Key> {
        if self.at(T::Private) { Ok(Key::Private(self.advance()?.name)) } else { self.property_key() }
    }

    // ---- Expressions ----

    fn check_cover(&mut self) -> Result<()> {
        match self.cover.take() {
            Some(pos) => Err(SyntaxError { message: "unexpected token Assign".into(), pos }),
            None => Ok(()),
        }
    }

    /// With commas.
    fn expression(&mut self) -> Result<Expr> {
        self.with_in(|p| {
            let e = p.raw_expression()?;
            p.check_cover()?;
            Ok(e)
        })
    }

    fn raw_expression(&mut self) -> Result<Expr> {
        let first = self.assignment()?;
        if !self.at(T::Comma) {
            return Ok(first);
        }
        let mut all = vec![first];
        while self.eat(T::Comma)? {
            all.push(self.assignment()?);
        }
        Ok(Expr::Sequence(all))
    }

    fn assignment_checked(&mut self) -> Result<Expr> {
        let outer = self.cover.take();
        let e = self.assignment()?;
        self.check_cover()?;
        self.cover = outer;
        Ok(e)
    }

    fn assignment(&mut self) -> Result<Expr> {
        self.nested(Self::assignment_inner)
    }

    fn assignment_inner(&mut self) -> Result<Expr> {
        let start = self.tok.start;
        if self.in_generator && self.at_word("yield") {
            self.advance()?;
            let ends = self.tok.newline
                || matches!(
                    self.tok.t,
                    T::RParen | T::RBracket | T::RBrace | T::Comma | T::Semicolon | T::Colon | T::Eof
                )
                || self.at_word("in");
            if ends {
                return Ok(Expr::Yield(None, false));
            }
            let delegate = self.eat(T::Mul)?;
            return Ok(Expr::Yield(Some(Box::new(self.assignment()?)), delegate));
        }
        if self.at_word("async") {
            let next = self.peek()?;
            if next.t == T::Name && !next.newline && &*next.name != "function" && !is_reserved(&next.name) {
                self.advance()?;
                let param = self.advance()?;
                if !self.at(T::Arrow) {
                    return self.unexpected();
                }
                return self.arrow(vec![Expr::Ident(param.name, param.start)], true, start);
            }
        }
        let outer = self.cover.take();
        let left = self.conditional()?;
        if self.at(T::Arrow) {
            let made = match left {
                Expr::Ident(..) if self.last_end - start >= 1 => self.arrow(vec![left], false, start)?,
                Expr::ArrowParams(params) => self.arrow(params, false, start)?,
                Expr::Call { callee, args, .. } if matches!(&*callee, Expr::Ident(n, _) if &**n == "async") => {
                    self.arrow(args, true, start)?
                }
                _ => return self.unexpected(),
            };
            self.cover = outer;
            return Ok(made);
        }
        if matches!(left, Expr::ArrowParams(_)) {
            return self.unexpected();
        }
        let Some(op) = assign_op(&self.tok) else {
            self.cover = outer.or(self.cover);
            return Ok(left);
        };
        let target = if op == AssignOp::Plain {
            self.cover = None;
            self.to_pattern(left)?
        } else {
            self.simple_target(left)?
        };
        let pos = self.advance()?.start;
        let value = self.assignment()?;
        self.cover = outer.or(self.cover);
        Ok(Expr::Assign(op, Box::new(target), Box::new(value), pos))
    }

    fn simple_target(&self, e: Expr) -> Result<Pattern> {
        match self.to_pattern(e)? {
            Pattern::Array(..) | Pattern::Object(..) => self.fail("this cannot be assigned"),
            p => Ok(p),
        }
    }

    fn conditional(&mut self) -> Result<Expr> {
        let test = self.binary_expression(1)?;
        if !self.at(T::Question) {
            return Ok(test);
        }
        self.advance()?;
        let yes = self.with_in(Self::assignment)?;
        self.expect(T::Colon)?;
        let no = self.assignment()?;
        Ok(Expr::Cond(Box::new(test), Box::new(yes), Box::new(no)))
    }

    fn binary_expression(&mut self, min: u8) -> Result<Expr> {
        let mut left = if self.at(T::Private) {
            let name = self.advance()?.name;
            if !self.at_word("in") || self.no_in {
                return self.unexpected();
            }
            self.advance()?;
            Expr::PrivateIn(name, Box::new(self.binary_expression(9)?))
        } else {
            self.unary()?
        };
        let mut chain = 0;
        loop {
            let p = precedence(&self.tok, self.no_in);
            if p < min || p == 0 || matches!(left, Expr::ArrowParams(_)) {
                return Ok(left);
            }
            chain += 1;
            if chain > MAX_CHAIN {
                return self.fail("expression is too long");
            }
            let op = self.advance()?;
            // Only `**` groups from the right.
            let right = self.nested(|s| s.binary_expression(if op.t == T::Exp { p } else { p + 1 }))?;
            let (l, r) = (Box::new(left), Box::new(right));
            left = match op.t {
                T::And => Expr::Logical(Logical::And, l, r),
                T::Or => Expr::Logical(Logical::Or, l, r),
                T::Nullish => Expr::Logical(Logical::Nullish, l, r),
                _ => Expr::Binary(binary(&op), l, r, op.start),
            };
        }
    }

    fn unary(&mut self) -> Result<Expr> {
        let op = match self.tok.t {
            T::Sub => Unary::Minus,
            T::Add => Unary::Plus,
            T::Not => Unary::Not,
            T::BitNot => Unary::BitNot,
            T::Inc | T::Dec => {
                let t = self.advance()?;
                let e = self.nested(Self::unary)?;
                let target = Box::new(self.simple_target(e)?);
                let delta = if t.t == T::Inc { 1.0 } else { -1.0 };
                return Ok(Expr::Update { prefix: true, delta, target, pos: t.start });
            }
            T::Name if !self.tok.escaped && self.tok.is_word => match &*self.tok.name {
                "typeof" => Unary::Typeof,
                "void" => Unary::Void,
                "delete" => Unary::Delete,
                "await" if self.in_async => {
                    self.advance()?;
                    return Ok(Expr::Await(Box::new(self.nested(Self::unary)?)));
                }
                _ => return self.postfix(),
            },
            _ => return self.postfix(),
        };
        self.advance()?;
        let e = self.nested(Self::unary)?;
        if op == Unary::Delete && self.strict && matches!(e, Expr::Ident(..)) {
            return self.fail("a variable cannot be deleted");
        }
        if self.at(T::Exp) {
            return self.fail("put the operand of ** in parentheses");
        }
        Ok(match (op, e) {
            (Unary::Minus, Expr::Num(n)) => Expr::Num(-n),
            (op, e) => Expr::Unary(op, Box::new(e)),
        })
    }

    fn postfix(&mut self) -> Result<Expr> {
        let e = self.left_side()?;
        if !matches!(self.tok.t, T::Inc | T::Dec) || self.tok.newline {
            return Ok(e);
        }
        let target = Box::new(self.simple_target(e)?);
        let t = self.advance()?;
        let delta = if t.t == T::Inc { 1.0 } else { -1.0 };
        Ok(Expr::Update { prefix: false, delta, target, pos: t.start })
    }

    fn arguments(&mut self) -> Result<Vec<Expr>> {
        self.expect(T::LParen)?;
        self.with_in(|p| {
            let mut out = Vec::new();
            while !p.eat(T::RParen)? {
                out.push(if p.eat(T::Ellipsis)? { Expr::Spread(Box::new(p.assignment()?)) } else { p.assignment()? });
                if !p.at(T::RParen) {
                    p.expect(T::Comma)?;
                }
            }
            Ok(out)
        })
    }

    /// Everything that binds tighter than operators: calls and members.
    fn left_side(&mut self) -> Result<Expr> {
        let e = if self.at_word("new") { self.nested(Self::new_expression)? } else { self.primary()? };
        self.suffixes(e, true)
    }

    fn suffixes(&mut self, mut e: Expr, calls: bool) -> Result<Expr> {
        let mut chain = false;
        let mut count = 0;
        loop {
            if matches!(e, Expr::ArrowParams(_)) {
                return Ok(e);
            }
            count += 1;
            if count > MAX_CHAIN {
                return self.fail("expression is too long");
            }
            let pos = self.tok.start;
            match self.tok.t {
                T::Dot => {
                    self.advance()?;
                    let key = self.member_name()?;
                    e = Expr::Member { object: Box::new(e), key, optional: false, pos };
                }
                T::Optional if calls => {
                    chain = true;
                    self.advance()?;
                    e = match self.tok.t {
                        T::LParen => Expr::Call { callee: Box::new(e), args: self.arguments()?, optional: true, pos },
                        T::LBracket => {
                            let key = self.index()?;
                            Expr::Member { object: Box::new(e), key, optional: true, pos }
                        }
                        _ => {
                            let key = self.member_name()?;
                            Expr::Member { object: Box::new(e), key, optional: true, pos }
                        }
                    };
                }
                T::LBracket => {
                    let key = self.index()?;
                    e = Expr::Member { object: Box::new(e), key, optional: false, pos };
                }
                T::LParen if calls => {
                    let args = self.arguments()?;
                    e = Expr::Call { callee: Box::new(e), args, optional: false, pos };
                }
                T::Template if !chain => {
                    let (quasis, values) = self.template()?;
                    e = Expr::Tagged(Box::new(e), quasis, values);
                }
                _ if matches!(e, Expr::Super) => return self.unexpected(),
                _ => return Ok(if chain { Expr::Chain(Box::new(e)) } else { e }),
            }
        }
    }

    fn member_name(&mut self) -> Result<Key> {
        match self.tok.t {
            T::Name => Ok(Key::Named(self.advance()?.name)),
            T::Private => Ok(Key::Private(self.advance()?.name)),
            _ => self.unexpected(),
        }
    }

    fn index(&mut self) -> Result<Key> {
        self.expect(T::LBracket)?;
        let e = self.expression()?;
        self.expect(T::RBracket)?;
        Ok(match e {
            Expr::Str(u) => to_name(&u).map_or(Key::Units(u), Key::Named),
            Expr::Num(n) => Key::Num(n),
            e => Key::Computed(Box::new(e)),
        })
    }

    fn new_expression(&mut self) -> Result<Expr> {
        let pos = self.advance()?.start;
        if self.eat(T::Dot)? {
            self.expect_word("target")?;
            if !self.in_function {
                return self.fail("new.target outside of a function");
            }
            return Ok(Expr::NewTarget);
        }
        let callee = if self.at_word("new") { self.nested(Self::new_expression)? } else { self.primary()? };
        let callee = self.suffixes(callee, false)?;
        if matches!(callee, Expr::ArrowParams(_) | Expr::Import(_)) {
            return self.unexpected();
        }
        let args = if self.at(T::LParen) { self.arguments()? } else { Vec::new() };
        Ok(Expr::New(Box::new(callee), args, pos))
    }

    fn template(&mut self) -> Result<(Vec<Quasi>, Vec<Expr>)> {
        let (mut quasis, mut values) = (Vec::new(), Vec::new());
        loop {
            let Some((quasi, last)) = self.tok.quasi.take() else { return self.unexpected() };
            quasis.push(quasi);
            self.advance()?;
            if last {
                return Ok((quasis, values));
            }
            values.push(self.expression()?);
            if !self.at(T::RBrace) {
                return self.unexpected();
            }
            self.tok = self.lexer.resume_template(&self.tok)?;
        }
    }

    fn primary(&mut self) -> Result<Expr> {
        let start = self.tok.start;
        match self.tok.t {
            T::Num => Ok(Expr::Num(self.advance()?.num)),
            T::Str => Ok(Expr::Str(self.advance()?.units)),
            T::BigInt => Ok(Expr::BigInt(self.advance()?.name)),
            T::Template => {
                let (quasis, values) = self.template()?;
                if quasis.iter().any(|q| q.0.is_none()) {
                    return self.fail("invalid escape in a template");
                }
                Ok(Expr::Template(quasis, values))
            }
            T::Div | T::DivAssign => {
                let slash = self.tok.clone();
                let (body, flags, _) = self.lexer.regex(&slash)?;
                self.advance()?;
                Ok(Expr::Regex(body, flags))
            }
            T::LBrace => self.nested(Self::object),
            T::LBracket => self.array(),
            T::LParen => self.parenthesized(),
            T::Name if self.tok.escaped => {
                if !self.is_binding() {
                    return self.unexpected();
                }
                Ok(Expr::Ident(self.advance()?.name, start))
            }
            T::Name if !self.tok.is_word => Ok(Expr::Ident(self.advance()?.name, start)),
            T::Name => {
                let name = self.tok.name.clone();
                let constant = match &*name {
                    "function" => return Ok(Expr::Function(self.function(false)?)),
                    "async" if self.async_function()? => return Ok(Expr::Function(self.function(false)?)),
                    "class" => return Ok(Expr::Class(Box::new(self.class()?))),
                    "this" => Expr::This,
                    "null" => Expr::Null,
                    "true" => Expr::Bool(true),
                    "false" => Expr::Bool(false),
                    "super" if self.in_function => Expr::Super,
                    "import" => {
                        self.advance()?;
                        if self.eat(T::Dot)? {
                            self.expect_word("meta")?;
                            return if self.module { Ok(Expr::ImportMeta) } else { self.fail("not a module") };
                        }
                        self.expect(T::LParen)?;
                        let source = self.with_in(Self::assignment_checked)?;
                        self.eat(T::Comma)?;
                        self.expect(T::RParen)?;
                        return Ok(Expr::Import(Box::new(source)));
                    }
                    _ if !self.is_binding() => return self.unexpected(),
                    _ => Expr::Ident(name, start),
                };
                self.advance()?;
                Ok(constant)
            }
            _ => self.unexpected(),
        }
    }

    fn array(&mut self) -> Result<Expr> {
        self.expect(T::LBracket)?;
        self.with_in(|p| {
            let mut out = Vec::new();
            while !p.eat(T::RBracket)? {
                if p.eat(T::Comma)? {
                    out.push(None);
                    continue;
                }
                let e = if p.eat(T::Ellipsis)? { Expr::Spread(Box::new(p.assignment()?)) } else { p.assignment()? };
                out.push(Some(e));
                if !p.at(T::RBracket) {
                    p.expect(T::Comma)?;
                }
            }
            Ok(Expr::Array(out))
        })
    }

    /// `( … )`, which may turn out to be the parameters of an arrow function.
    fn parenthesized(&mut self) -> Result<Expr> {
        self.expect(T::LParen)?;
        let mut items = Vec::new();
        // Only parameters may be empty, end in a comma or have `...`.
        let mut only_params = self.at(T::RParen);
        self.with_in(|p| {
            while !p.at(T::RParen) {
                if p.eat(T::Ellipsis)? {
                    let rest = p.pattern()?;
                    items.push(Expr::Spread(Box::new(pattern_to_expr(rest))));
                    only_params = true;
                    break;
                }
                items.push(p.assignment()?);
                if !p.at(T::RParen) {
                    p.expect(T::Comma)?;
                    only_params = p.at(T::RParen);
                }
            }
            Ok(())
        })?;
        self.expect(T::RParen)?;
        if self.at(T::Arrow) && !self.tok.newline {
            return Ok(Expr::ArrowParams(items));
        }
        if only_params {
            return self.unexpected();
        }
        let e = if items.len() == 1 { items.remove(0) } else { Expr::Sequence(items) };
        // A chain in parentheses is over.
        Ok(e)
    }
}

/// `export default function name() {}` declares `name` like any function.
fn hoist_default(kind: StmtKind, pos: u32) -> StmtKind {
    match kind {
        StmtKind::ExportDefault(Expr::Function(f)) => {
            StmtKind::ExportDeclaration(Box::new(Stmt { pos, kind: StmtKind::ExportDefault(Expr::Function(f)) }))
        }
        k => k,
    }
}

/// The way back, for a rest parameter found among expressions.
fn pattern_to_expr(p: Pattern) -> Expr {
    let element = |e: Element| match e.default {
        Some(d) => Expr::Assign(AssignOp::Plain, Box::new(e.target), Box::new(d), 0),
        None => pattern_to_expr(e.target),
    };
    match p {
        Pattern::Name(n, pos) => Expr::Ident(n, pos),
        Pattern::Member(e) => e,
        Pattern::Array(items, rest) => {
            let rest = rest.map(|r| Some(Expr::Spread(Box::new(pattern_to_expr(*r)))));
            Expr::Array(items.into_iter().map(|i| i.map(element)).chain(rest).collect())
        }
        Pattern::Object(props, rest) => {
            let rest = rest.map(|r| Prop::Spread(pattern_to_expr(*r)));
            Expr::Object(props.into_iter().map(|(k, e)| Prop::Init(k, element(e))).chain(rest).collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(src: &str) {
        if let Err(e) = parse(src, false) {
            panic!("{src}: {e:?}");
        }
    }

    fn bad(src: &str) {
        assert!(parse(src, false).is_err(), "accepted: {src}");
    }

    fn one(src: &str) -> Expr {
        match parse(src, false).expect("valid").body.remove(0).kind {
            StmtKind::Expr(e) => e,
            k => panic!("{k:?}"),
        }
    }

    #[test]
    fn valid_programs() {
        let all = [
            "var a = 1, b; let c = 2\nconst d = 3; a\n++b",
            "if (a) b; else if (c) d; else { e }",
            "for (;;) break; for (var i = 0, n = 5; i < n; i++) { continue }",
            "for (const k in o) ; for (let [a, b = 2] of m) ; for (x of y); for (a.b in c); for (var x in y);",
            "for (let i = ('a' in b) ? 1 : 2; ;) break",
            "a: for (;;) { b: while (1) { continue a } }",
            "switch (x) { case 1: case 2: y(); break; default: z() }",
            "try { a() } catch { b() } finally { c() } try {} catch ({message: m, ...r}) {}",
            "function f(a, {b, c: [d] = []} = {}, ...rest) { return a ? b : c }",
            "x => x; (a, b) => a + b; () => ({}); (a = 1, {b = 2}, [c], ...d) => { return a }; async x => await x",
            "async (a, b) => a; async () => {}; async(1); var async = 1; async\nfunction f() {}",
            "({a, b: 1, 'c': 2, 3: 4, [d]: 5, e() {}, get f() { return 1 }, set f(v) {}, async g() {}, *h() {}, ...i})",
            "({get: 1, set: 2, async: 3, static: 4, new: 5, get() {}, set() {}, async() {}, async *x() {}})",
            "({a = 1, b: {c = 2}} = d); [a, , b = 1, ...c] = d; [a.b, c[d]] = e; ({a: b.c, ...d} = e)",
            "for ({a = 1} of b); (({a = 1}) => a)({}); ({a = 1} = {}) => a",
            "class A { constructor() {} static x = 1; #p = 2; y; get z() { return this.#p } static { this.q = 1 } }",
            "class B extends (a, A) { constructor() { super(); super.m() } static async *m() {} 'k'() {} [k] = 1; static static() {} get; set; x() {} }",
            "function* g() { yield; yield 1; yield* g(); const a = yield b; (yield) }",
            "async function f() { for await (const x of y) await x; await (async () => {})() }",
            "a?.b.c?.[d]?.(e); a ?? b; a ||= b; a &&= c; a ??= d; a **= 2; a ? .5 : 1; a?.5:1",
            "`a${b}c${`d${e}`}` + tag`x\\u{zz}${1}`; `$`",
            "a = b / c / d; a = /[/]\\/x/gi.test(b); if (x) /re/.exec(y); a++ / 2; (a) / 2",
            "0x1F + 0b11 + 0o17 + 017 + 1_000 + .5 + 5. + 1e-3 + 10n; 1..toString()",
            "let = 1; yield = 2; of = 3; await = 4; get = 5; var \\u0061b",
            "new A; new A.B(1); new (f())(2); new new X()(); function F() { new.target }",
            "typeof a === 'x', void 0, delete a.b, -(-a), !b, ~c, +d; 2 ** 3 ** 2; (-1) ** 2",
            "do x++; while (x < 5) y; ;;; {}",
            "<!-- hidden\na\n--> also hidden\n/* x */ // y",
            "import('x').then(f); a = async function () {}; a = function b() {}; #!x".trim_end_matches("; #!x"),
            "a\n/b/c; return_ = {if: 1}.if; x = {}\n/1",
            "'use strict'; var a; function f() { 'use strict'; return 1 }",
            "if (a) function f() {}",
        ];
        all.iter().for_each(|s| ok(s));
        assert!(parse("#!/usr/bin/env node\n1", false).is_ok());
    }

    #[test]
    fn invalid_programs() {
        let all = [
            "a b",
            "var",
            "(a",
            "a +",
            "{",
            "}",
            "({a = 1})",
            "f({a = 1})",
            "1 = 2",
            "a() = 1",
            "a++ = 1",
            "() + 1",
            "(a,)",
            "let a = 1 let b",
            "const a;",
            "let [a];",
            "return 1",
            "break",
            "for (;;) { function f() { break } }",
            "x: x: 1",
            "continue y",
            "'use strict'; 010",
            "'use strict'; let = 1",
            "'a\nb'",
            "`a",
            "/a",
            "/* a",
            "3in []",
            "1_",
            "0x",
            "class A { constructor() {} constructor() {} }",
            "(a, a) => 1",
            "a\n=> 1",
            "if (a) let b = 1",
            "import a from 'b'",
            "a?.b = 1",
            "-1 ** 2",
            "try {}",
            "switch (a) { default: default: }",
            "async (x) \n => x",
            "super.x",
            "'use strict'; with (a) b",
            "({get a(b) {}})",
            "\\u{110000}",
            "'\\u{zz}'",
            "@",
            "a?.`x`",
            "1 + (a) => 2",
            "for (let x = 1 of y);",
        ];
        all.iter().for_each(|s| bad(s));
    }

    #[test]
    fn grouping() {
        let show = |s: &str| {
            fn go(e: &Expr) -> String {
                match e {
                    Expr::Binary(op, a, b, _) => format!("({} {op:?} {})", go(a), go(b)),
                    Expr::Logical(op, a, b) => format!("({} {op:?} {})", go(a), go(b)),
                    Expr::Ident(n, _) => n.to_string(),
                    Expr::Cond(a, b, c) => format!("({} ? {} : {})", go(a), go(b), go(c)),
                    e => format!("{e:?}"),
                }
            }
            go(&one(s))
        };
        assert_eq!(show("a + b * c - d"), "((a Add (b Mul c)) Sub d)");
        assert_eq!(show("a ** b ** c"), "(a Exp (b Exp c))");
        assert_eq!(show("a || b && c == d"), "(a Or (b And (c Eq d)))");
        assert_eq!(show("a < b << c in d"), "((a Lt (b Shl c)) In d)");
        assert_eq!(show("a ? b : c ? d : e"), "(a ? b : (c ? d : e))");
    }

    #[test]
    fn modules() {
        let src = "import a, {b as c, default as d} from 'x'; import * as e from 'y'; import 'z'; export {a as b, c};\
            export * from 'q'; export * as r from 's'; export const t = 1; export default class {} ; await 1; import.meta.url";
        let p = parse(src, true).expect("valid");
        assert!(p.strict && p.body.len() == 11);
        assert!(parse("export default function f() {} f()", true).is_ok());
        assert!(parse("{ import 'a' }", true).is_err() && parse("var await", true).is_err());
    }

    #[test]
    fn hostile_input() {
        let run = || {
            let deep = 50_000;
            for (open, close) in [
                ("(", ")"),
                ("[", "]"),
                ("{", "}"),
                ("a(", ")"),
                ("!", "a"),
                ("`${", "}`"),
                ("x=>", "1"),
                ("if(a)", ";"),
            ] {
                let _ = parse(&(open.repeat(deep) + &close.repeat(deep)), false);
            }
            for s in ["a+", "a.", "a?.b.", "a,", "a?b:", "a=", "new ", "a**", "f()()"] {
                let _ = parse(&(s.repeat(deep) + "a"), false);
            }
            let sample = "class A extends B{#x=1;static{y}m({a=1,...b}={},...c){for(const d of`x${e}y`)f?.(/r/g)}};async(x)=>{await 1n}";
            let chars: Vec<char> = sample.chars().collect();
            for i in 0..chars.len() {
                let _ = parse(&chars[..i].iter().collect::<String>(), i % 2 == 0);
                for c in ['(', '}', '`', '\\', '=', '/', '\'', 'ű'] {
                    let mut t = chars.clone();
                    t[i] = c;
                    let _ = parse(&t.iter().collect::<String>(), false);
                }
            }
        };
        std::thread::Builder::new().stack_size(32 << 20).spawn(run).expect("thread").join().expect("no crash");
    }
}
