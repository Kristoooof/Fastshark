//! Syntax tree to code.
//!
//! Whether an inner function uses a variable is known only after the whole
//! function has been compiled. Until then every access is written as if it
//! was private, and `finish` corrects the instructions for shared ones.

use crate::SyntaxError;
use crate::ast::*;
use crate::code::*;
use crate::parser::{bare, bound_names};
use crate::value::{HashMap, HashSet};
use std::sync::Arc;

type Result<X> = std::result::Result<X, SyntaxError>;

#[derive(Clone, Copy, Debug)]
struct Binding {
    slot: u32,
    kind: BindingKind,
    /// The declaration has been passed in the source.
    ready: bool,
}

#[derive(Clone, Default)]
struct Scope {
    names: HashMap<Name, Binding>,
    /// The names of a function itself, not those of a block.
    is_function: bool,
    is_catch: bool,
    /// In a `switch` a declaration may be jumped over.
    uncertain: bool,
    /// The variable that holds the object of a `with`, or the one with the
    /// variables that `eval` adds (`%vars…`).
    with: Option<Name>,
}

/// What `break`, `continue` and `return` have to leave.
enum Control {
    Loop {
        labels: Vec<Name>,
        breaks: Vec<usize>,
        continues: Vec<usize>,
        is_loop: bool,
        depth: u32,
    },
    Finally {
        entries: Vec<usize>,
        exits: Vec<Exit>,
    },
    Iterator {
        is_async: bool,
    },
    /// A value on the stack that nobody needs any more.
    Value,
}

#[derive(Clone)]
enum Exit {
    Return,
    /// `true` for `continue`.
    Jump(Option<Name>, bool),
}

struct CaptureInfo {
    capture: Capture,
    kind: BindingKind,
    ready: bool,
}

struct Function_ {
    code: Code,
    scopes: Vec<Scope>,
    control: Vec<Control>,
    captured: Vec<bool>,
    /// How high the stack was when each `control` began.
    levels: Vec<u32>,
    /// The hidden variables with what `using` keeps, for the blocks around.
    using: Vec<u32>,
    captures: HashMap<Name, u32>,
    capture_info: Vec<CaptureInfo>,
    depth: u32,
    /// Functions in blocks that are visible in the whole function as well, by
    /// where they start.
    hoisted: HashSet<u32>,
    /// The parameters are being compiled.
    in_params: bool,
    /// Simple parameters that `arguments` may have to follow.
    own_params: u32,
    writes_params: bool,
    /// Something but this function might change `arguments`.
    shares_arguments: bool,
    /// Where `arguments` is only asked for its length or an element: the first
    /// and the last instruction for that, and whether it is the length.
    peeks: Vec<(usize, usize, bool)>,
}

impl Function_ {
    /// If the function only asks how many arguments there are, or for single
    /// ones, nobody has to make an object of them.
    fn do_without_arguments(&mut self) {
        let Some(at) = self.code.specials.iter().position(|s| s.0 == Special::Arguments) else { return };
        let slot = self.code.specials[at].1;
        let is_about = |op: &Op| matches!(op, Op::GetLocal(s) | Op::SetLocal(s) | Op::GetLocalCheck(s) if *s == slot);
        let uses = self.code.ops.iter().filter(|op| is_about(op)).count();
        let is_usual = !self.code.is_async && !self.code.is_generator && self.code.scope.is_none();
        let may_change = !self.code.strict && self.writes_params || self.captured[slot as usize];
        let has_eval = self.code.ops.iter().any(|op| matches!(op, Op::DirectEval(_)));
        let fits = |p: &(usize, usize, bool)| self.code.ops[p.0] == Op::GetLocal(slot);
        if uses != self.peeks.len() || !is_usual || may_change || has_eval || !self.peeks.iter().all(fits) {
            return;
        }
        for (from, to, is_length) in &self.peeks {
            self.code.ops[*from] = Op::Nop;
            self.code.ops[*to] = if *is_length { Op::ArgsLength } else { Op::ArgsItem };
        }
        self.code.specials.remove(at);
        self.code.wants_arguments = true;
    }
}

struct Compiler {
    functions: Vec<Function_>,
    /// Set in a program for a direct `eval`: where its `var` goes.
    target: Option<Target>,
    source: Arc<Source>,
    /// Where the value of the last expression statement of a script goes.
    result: Option<u32>,
    /// How many functions are around the statements that give it.
    level: usize,
    /// Modules keep their variables to themselves.
    is_module: bool,
    /// Number of `with` statements around.
    withs: u32,
    /// Whether the classes around have fields, as far as that is known.
    has_fields: Vec<bool>,
    /// Captured variables of the function that comes next, if it was skipped.
    preset: Vec<CaptureInfo>,
    preset_names: Vec<Name>,
}

/// Where the variables of a program for `eval` go.
#[derive(Clone)]
enum Target {
    /// Nobody else sees them.
    Own,
    Global,
    /// Those that are new become properties of this hidden object.
    Object(Name),
}

enum Place {
    Local(u32, Binding),
    Up(u32, BindingKind, bool),
    Global,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Bind {
    Assign,
    Declare(VarKind),
}

pub fn compile(p: &Program, source: Arc<Source>) -> Result<Arc<Code>> {
    let mut c = Compiler::new(source, p.module);
    let end = c.source.len() as u32;
    let mut code = new_code("".into(), FunctionKind::Normal, p.strict, c.source.clone(), (0, end));
    code.is_async = p.module;
    c.begin(code);
    c.emit(Op::Prologue);
    if p.module {
        c.f().code.module = Some(Box::default());
    } else {
        c.result = Some(c.slot("%result"));
    }
    c.program(p)?;
    match c.result {
        Some(r) => {
            c.emit(Op::GetLocal(r));
            c.emit(Op::Return);
        }
        None => c.emit(Op::ReturnUndefined),
    }
    Ok(Arc::new(c.finish()))
}

/// A single function without surroundings, as `new Function` makes.
pub fn compile_function(f: &Function, source: Arc<Source>) -> Result<Arc<Code>> {
    let mut c = Compiler::new(source, false);
    let range = f.source;
    c.begin(new_code("".into(), FunctionKind::Normal, false, c.source.clone(), range));
    c.emit(Op::Prologue);
    c.function(f, None)?;
    c.emit(Op::Return);
    Ok(Arc::new(c.finish()))
}

/// A program for `eval`, which sees the variables in `scope`.
pub fn compile_eval(p: &Program, source: Arc<Source>, scope: &EvalScope, count: usize) -> Result<Arc<Code>> {
    let mut c = Compiler::new(source, false);
    let end = c.source.len() as u32;
    // Stands for everything around: its variables are those of the closure.
    c.begin(new_code("".into(), FunctionKind::Arrow, scope.strict, c.source.clone(), (0, end)));
    let level = |l: &Level| Scope {
        names: l
            .names
            .iter()
            .map(|(n, slot, kind, ready)| (n.clone(), Binding { slot: *slot, kind: *kind, ready: *ready }))
            .collect(),
        is_function: l.is_function,
        is_catch: l.is_catch,
        with: l.with.clone(),
        ..Scope::default()
    };
    let outer = c.f();
    outer.scopes = scope.levels.iter().map(level).collect();
    (outer.captured, outer.code.local_names) = (vec![true; count], vec!["".into(); count]);
    c.withs = scope.levels.iter().filter(|l| l.with.is_some()).count() as u32;
    // Without anything around, it is called like a function of its own.
    let kind = if count == 0 && scope.levels.len() <= 1 { FunctionKind::Normal } else { FunctionKind::Arrow };
    c.begin(new_code("".into(), kind, p.strict, c.source.clone(), (0, end)));
    c.level = 2;
    c.emit(Op::Prologue);
    let result = c.slot("%result");
    c.result = Some(result);
    c.eval_program(p, scope)?;
    c.emit(Op::GetLocal(result));
    c.emit(Op::Return);
    Ok(Arc::new(c.finish()))
}

/// A function that was skipped at first. The variables it takes from outside
/// have the places that its closures already use.
pub fn compile_skipped(outer: &Code, l: &Lazy) -> Arc<Code> {
    let source = outer.source.clone();
    let read = |text: &str| crate::parser::parse_skipped(text, &l.skipped, outer.kind, outer.strict, l.start);
    // What comes behind the function may be cut off in the middle.
    let parsed = read(&source.around(l.start as usize, outer.range.1 as usize)).or_else(|_| read(&source.text()));
    let made = parsed.and_then(|f| {
        let mut c = Compiler::new(source.clone(), false);
        // Stands for everything around the function.
        c.begin(new_code("".into(), FunctionKind::Arrow, false, source.clone(), outer.range));
        let info = |(k, ready): &(BindingKind, bool)| CaptureInfo { capture: Capture::Up(0), kind: *k, ready: *ready };
        c.preset = l.kinds.iter().map(info).collect();
        c.preset_names.clone_from(&outer.capture_names);
        let own = f.name.clone().filter(|_| l.own);
        let mut code = c.function_code(&f, Some(&outer.name), own.as_ref())?;
        code.range = outer.range;
        Ok(code)
    });
    Arc::new(made.unwrap_or_else(|e| {
        // Such as a variable that is declared twice.
        let mut c = Compiler::new(source.clone(), false);
        c.begin(new_code(outer.name.clone(), outer.kind, true, source, outer.range));
        let n = c.name(&"SyntaxError".into());
        c.emit(Op::GetGlobal(n));
        c.string(&e.message.into());
        c.emit(Op::New(1));
        c.emit(Op::Throw);
        c.finish()
    }))
}

fn new_code(name: Name, kind: FunctionKind, strict: bool, source: Arc<Source>, range: (u32, u32)) -> Code {
    Code {
        name,
        kind,
        is_async: false,
        is_generator: false,
        strict,
        params: 0,
        length: 0,
        captures: Vec::new(),
        capture_names: Vec::new(),
        source,
        range,
        scope: None,
        lazy: None,
        body: None,
    }
}

/// How an instruction changes the number of values on the stack when it does
/// not jump.
fn effect(op: Op) -> i32 {
    use Op::*;
    match op {
        Const(_)
        | Int(_)
        | Undefined
        | Null
        | True
        | False
        | Special(_)
        | Dup
        | GetLocal(_)
        | GetLocalCheck(_)
        | GetCell(_)
        | GetCellCheck(_)
        | GetUp(_)
        | GetUpCheck(_)
        | GetGlobal(_)
        | GetGlobalOrUndefined(_)
        | GetMethod(_)
        | NewPrivate(_)
        | NewObject(_)
        | Template(_)
        | Regex(_)
        | Closure(_)
        | Class(..)
        | GetIterator
        | Iterate
        | GetAsyncIterator
        | WithFind(_)
        | NewScope
        | DeleteGlobal(_)
        | IterNext(_)
        | IterStep
        | IterRest
        | IterCall
        | AsyncIterClose(_)
        | UseNext(_)
        | ForInNext(_)
        | Yield
        | YieldResult
        | InitThis
        | ImportMeta => 1,
        Dup2 => 2,
        Pop | Nip | SetLocal(_) | SetLocalCheck(_) | SetCell(_) | SetCellCheck(_) | SetUp(_) | SetUpCheck(_)
        | BindThisLocal(_) | BindThisCell(_) | BindThisUp(_) | SetGlobal(_) | InitGlobal(_) | SetProp(_) | GetIndex
        | Delete | GetPrivate | HasPrivate | Append | AppendAll | DefineProp(_) | SetProto | CopyProps | Add | Sub
        | Mul | Div | Rem | Exp | BitAnd | BitOr | BitXor | Shl | Shr | UShr | Eq | Ne | StrictEq | StrictNe | Lt
        | Le | Gt | Ge | In | Instanceof | JumpIfFalse(_) | JumpIfTrue(_) | AndJump(_) | OrJump(_) | NullishJump(_)
        | JumpIfDefined(_) | Import | Return | Throw | SetFields | NewSpread | Resume(_) => -1,
        SetWith(_) => -2,
        AddVar(_) | GlobalFunction(..) | UseFailed => -1,
        DirectEval(u32::MAX) => -3,
        DirectEval(n) => -(n as i32) - 2,
        SetIndex | GetSuper | SetPrivate | AddPrivate | AddPrivateMethod(_) | DefineIndex | DefineMethod(..)
        | CallSpread | SuperCallSpread | IterClose | IterCloseUnder | IterCloseQuiet | EndFinally(_) | Use(_) => -2,
        SetSuper => -3,
        NewArray(n) | Concat(n) => 1 - n as i32,
        MakeObject(n, _) => 1 - i32::from(n),
        TakeItems(n, _) => i32::from(n) - 1,
        Call(n) | SuperCall(n) => -(n as i32) - 1,
        New(n) => -(n as i32),
        _ => 0,
    }
}

fn unary(op: Unary) -> Op {
    match op {
        Unary::Minus => Op::Neg,
        Unary::Plus => Op::ToNumber,
        Unary::Not => Op::Not,
        Unary::BitNot => Op::BitNot,
        Unary::Typeof => Op::Typeof,
        Unary::Void | Unary::Delete => Op::Nop,
    }
}

fn binary(op: Binary) -> Op {
    match op {
        Binary::Add => Op::Add,
        Binary::Sub => Op::Sub,
        Binary::Mul => Op::Mul,
        Binary::Div => Op::Div,
        Binary::Rem => Op::Rem,
        Binary::Exp => Op::Exp,
        Binary::BitAnd => Op::BitAnd,
        Binary::BitOr => Op::BitOr,
        Binary::BitXor => Op::BitXor,
        Binary::Shl => Op::Shl,
        Binary::Shr => Op::Shr,
        Binary::UShr => Op::UShr,
        Binary::Eq => Op::Eq,
        Binary::Ne => Op::Ne,
        Binary::StrictEq => Op::StrictEq,
        Binary::StrictNe => Op::StrictNe,
        Binary::Lt => Op::Lt,
        Binary::Le => Op::Le,
        Binary::Gt => Op::Gt,
        Binary::Ge => Op::Ge,
        Binary::In => Op::In,
        Binary::Instanceof => Op::Instanceof,
    }
}

fn special_name(s: Special) -> &'static str {
    match s {
        Special::This => "%this",
        Special::Function => "%function",
        Special::NewTarget => "%target",
        Special::Home => "%home",
        Special::Arguments => "arguments",
    }
}

/// Names that `var` declares in these statements, however deep.
pub(crate) fn var_names(body: &[Stmt], out: &mut Vec<Name>) {
    for s in body {
        var_names_of(s, out);
    }
}

fn var_names_of(s: &Stmt, out: &mut Vec<Name>) {
    match &s.kind {
        StmtKind::Var(VarKind::Var, d) => d.iter().for_each(|(p, _)| bound_names(p, out)),
        StmtKind::If(_, a, b) => {
            var_names_of(a, out);
            b.iter().for_each(|b| var_names_of(b, out));
        }
        StmtKind::For { init, body, .. } => {
            init.iter().for_each(|i| var_names_of(i, out));
            var_names_of(body, out);
        }
        StmtKind::ForEach { head, body, .. } => {
            if let ForHead::Declare(VarKind::Var, p) = head {
                bound_names(p, out);
            }
            var_names_of(body, out);
        }
        StmtKind::While(_, b) | StmtKind::DoWhile(b, _) | StmtKind::Labeled(_, b) | StmtKind::With(_, b) => {
            var_names_of(b, out);
        }
        StmtKind::Block(b) => var_names(b, out),
        StmtKind::Switch(_, cases) => cases.iter().for_each(|c| var_names(&c.1, out)),
        StmtKind::Try(t) => {
            var_names(&t.block, out);
            t.handler.iter().for_each(|h| var_names(&h.1, out));
            t.finalizer.iter().for_each(|f| var_names(f, out));
        }
        StmtKind::ExportDeclaration(d) => var_names_of(d, out),
        _ => {}
    }
}

/// Functions declared inside of blocks, which old scripts expect to see in the
/// whole function: name and place. Left out are those that could not be a
/// `var`, because something around them has the same name.
pub(crate) fn hoistable(body: &[Stmt], params: &[Name]) -> Vec<(Name, u32)> {
    let mut w = Hoist { around: vec![Vec::new()], out: Vec::new() };
    let own = &mut w.around[0];
    own.extend(params.iter().cloned());
    body.iter().for_each(|s| lexical_of(s, false, own));
    body.iter().for_each(|s| w.stmt(s, false));
    w.out
}

struct Hoist {
    around: Vec<Vec<Name>>,
    out: Vec<(Name, u32)>,
}

fn lexical_of(s: &Stmt, functions: bool, out: &mut Vec<Name>) {
    match &s.kind {
        StmtKind::Var(VarKind::Var, _) => {}
        StmtKind::Var(_, d) => d.iter().for_each(|(p, _)| bound_names(p, out)),
        StmtKind::Class(c) => out.extend(c.name.clone()),
        StmtKind::Function(f) if functions => out.extend(f.name.clone()),
        StmtKind::Labeled(_, s) => lexical_of(s, functions, out),
        _ => {}
    }
}

impl Hoist {
    fn block<'a>(&mut self, body: impl Iterator<Item = &'a Stmt> + Clone, mut own: Vec<Name>) {
        body.clone().for_each(|s| lexical_of(s, true, &mut own));
        self.around.push(own);
        body.for_each(|s| self.stmt(s, true));
        self.around.pop();
    }

    fn one(&mut self, s: &Stmt) {
        self.block(std::iter::once(s), Vec::new());
    }

    fn stmt(&mut self, s: &Stmt, in_block: bool) {
        match &s.kind {
            StmtKind::Function(f) if in_block && !f.is_async && !f.is_generator => {
                let n = self.around.len() - 1;
                if let Some(name) = f.name.as_ref().filter(|x| !self.around[..n].iter().any(|a| a.contains(x))) {
                    self.out.push((name.clone(), f.source.0));
                }
            }
            StmtKind::Block(b) => self.block(b.iter(), Vec::new()),
            StmtKind::If(_, a, b) => {
                self.one(a);
                b.iter().for_each(|b| self.one(b));
            }
            StmtKind::For { init, body, .. } => {
                let mut own = Vec::new();
                init.iter().for_each(|i| lexical_of(i, false, &mut own));
                self.around.push(own);
                self.one(body);
                self.around.pop();
            }
            StmtKind::ForEach { head, body, .. } => {
                let mut own = Vec::new();
                match head {
                    ForHead::Declare(VarKind::Var, _) | ForHead::Assign(_) => {}
                    ForHead::Declare(_, p) => bound_names(p, &mut own),
                }
                self.around.push(own);
                self.one(body);
                self.around.pop();
            }
            StmtKind::While(_, body) | StmtKind::DoWhile(body, _) | StmtKind::With(_, body) => self.one(body),
            StmtKind::Labeled(_, body) => self.stmt(body, in_block),
            StmtKind::Switch(_, cases) => self.block(cases.iter().flat_map(|c| &c.1), Vec::new()),
            StmtKind::Try(t) => {
                self.block(t.block.iter(), Vec::new());
                if let Some((p, body)) = &t.handler {
                    let mut own = Vec::new();
                    // `catch (f) { function f() {} }` is tolerated.
                    if let Some(p) = p.as_ref().filter(|p| !matches!(p, Pattern::Name(..))) {
                        bound_names(p, &mut own);
                    }
                    self.around.push(own);
                    self.block(body.iter(), Vec::new());
                    self.around.pop();
                }
                t.finalizer.iter().for_each(|f| self.block(f.iter(), Vec::new()));
            }
            _ => {}
        }
    }
}

fn unlabeled(mut s: &Stmt) -> &Stmt {
    while let StmtKind::Labeled(_, b) = &s.kind {
        s = b;
    }
    s
}

/// The declaration behind `export`.
fn declaration(s: &Stmt) -> &Stmt {
    if let StmtKind::ExportDeclaration(d) = &s.kind { d } else { s }
}

impl Compiler {
    fn new(source: Arc<Source>, is_module: bool) -> Compiler {
        Compiler {
            functions: Vec::new(),
            target: None,
            source,
            result: None,
            level: 1,
            is_module,
            withs: 0,
            has_fields: Vec::new(),
            preset: Vec::new(),
            preset_names: Vec::new(),
        }
    }

    // ---- Functions being compiled ----

    fn f(&mut self) -> &mut Function_ {
        self.functions.last_mut().expect("inside a function")
    }

    fn begin(&mut self, code: Code) {
        self.functions.push(Function_ {
            code,
            // The first one is for `this`, `arguments` and the own name.
            scopes: vec![Scope::default(), Scope { is_function: true, ..Scope::default() }],
            control: Vec::new(),
            captured: Vec::new(),
            captures: HashMap::default(),
            capture_info: Vec::new(),
            depth: 0,
            hoisted: HashSet::default(),
            in_params: false,
            own_params: 0,
            writes_params: false,
            shares_arguments: false,
            peeks: Vec::new(),
            using: Vec::new(),
            levels: Vec::new(),
        });
    }

    fn finish(&mut self) -> Code {
        let mut f = self.functions.pop().expect("inside a function");
        f.do_without_arguments();
        let arguments = f.code.specials.iter().any(|s| s.0 == Special::Arguments);
        if arguments && !f.code.strict && f.writes_params | f.shares_arguments {
            // Of several with the same name, the last one counts.
            let names = &f.code.local_names;
            let is_last = |i: &u32| !names[*i as usize + 1..f.own_params as usize].contains(&names[*i as usize]);
            f.code.mapped = (0..f.own_params).filter(is_last).collect();
            for i in f.code.mapped.clone() {
                f.captured[i as usize] = true;
            }
        }
        let Function_ { mut code, captured, capture_info, .. } = f;
        code.locals = captured.len() as u32;
        code.captures = capture_info.iter().map(|c| c.capture).collect();
        let shared = |s: u32| captured[s as usize];
        let mut declared = vec![false; captured.len()];
        for op in &mut code.ops {
            *op = match *op {
                Op::GetLocal(s) if shared(s) => Op::GetCell(s),
                Op::SetLocal(s) if shared(s) => Op::SetCell(s),
                Op::GetLocalCheck(s) if shared(s) => Op::GetCellCheck(s),
                Op::SetLocalCheck(s) if shared(s) => Op::SetCellCheck(s),
                Op::BindThisLocal(s) if shared(s) => Op::BindThisCell(s),
                Op::Declare(s) if shared(s) => {
                    declared[s as usize] = true;
                    Op::DeclareCell(s)
                }
                Op::CopyCell(s) if !shared(s) => Op::Nop,
                op => op,
            };
        }
        // Variables without a declaration instruction exist from the start.
        code.boxed = (0..captured.len() as u32).filter(|s| shared(*s) && !declared[*s as usize]).collect();
        code.wants_arguments |= code.specials.iter().any(|s| s.0 == Special::Arguments);
        optimize(&mut code);
        let waits = code.ops.contains(&Op::Await);
        if let Some(m) = &mut code.module {
            m.waits = waits;
        }
        code.finished()
    }

    fn slot(&mut self, name: &str) -> u32 {
        let f = self.f();
        f.captured.push(false);
        f.code.local_names.push(name.into());
        f.captured.len() as u32 - 1
    }

    // ---- Instructions ----

    fn emit(&mut self, op: Op) {
        let f = self.f();
        f.code.ops.push(op);
        f.depth = f.depth.saturating_add_signed(effect(op));
        f.code.height = f.code.height.max(f.depth + 2);
    }

    fn here(&mut self) -> usize {
        self.f().code.ops.len()
    }

    fn depth(&mut self) -> u32 {
        self.f().depth
    }

    fn set_depth(&mut self, d: u32) {
        self.f().depth = d;
    }

    /// Emits a jump whose target is filled in by `land`.
    fn jump(&mut self, op: Op) -> usize {
        self.emit(op);
        self.here() - 1
    }

    fn land(&mut self, at: usize) {
        let here = self.here();
        self.set_target(at, here);
    }

    fn set_target(&mut self, at: usize, target: usize) {
        if let Some(t) = self.f().code.ops[at].target() {
            *t = target as u32;
        }
    }

    fn at(&mut self, pos: u32) {
        let here = self.here() as u32;
        let p = &mut self.f().code.positions;
        match p.last_mut() {
            Some(l) if l.0 == here => l.1 = pos,
            Some(l) if l.1 == pos => {}
            _ => p.push((here, pos)),
        }
    }

    fn name(&mut self, n: &Name) -> u32 {
        let names = &mut self.f().code.names;
        names.push(n.clone());
        names.len() as u32 - 1
    }

    fn constant(&mut self, c: Const) {
        if let Const::Num(n) = c
            && n == f64::from(n as i32)
            && (n != 0.0 || n.is_sign_positive())
        {
            return self.emit(Op::Int(n as i32));
        }
        let consts = &mut self.f().code.consts;
        // Looking further back would take too long in large tables of data.
        let from = consts.len().saturating_sub(64);
        let i = match consts[from..].iter().position(|x| *x == c) {
            Some(i) => from + i,
            None => {
                consts.push(c);
                consts.len() - 1
            }
        };
        self.emit(Op::Const(i as u32));
    }

    fn string(&mut self, s: &Name) {
        self.constant(Const::Str(s.clone()));
    }

    fn units(&mut self, u: &Units) {
        match String::from_utf16(u) {
            Ok(s) => self.constant(Const::Str(s.into())),
            Err(_) => self.constant(Const::Units(u.clone())),
        }
    }

    fn fail<X>(&self, pos: u32, message: impl Into<String>) -> Result<X> {
        Err(SyntaxError { message: message.into(), pos })
    }

    // ---- Variables ----

    fn declare(&mut self, name: &Name, kind: BindingKind, pos: u32) -> Result<u32> {
        let scope = self.f().scopes.last().expect("a scope");
        if let Some(b) = scope.names.get(name) {
            if b.kind == BindingKind::Var && kind == BindingKind::Var {
                return Ok(b.slot);
            }
            return self.fail(pos, format!("'{name}' has already been declared"));
        }
        let slot = self.slot(name);
        let ready = matches!(kind, BindingKind::Var | BindingKind::Own);
        self.f().scopes.last_mut().expect("a scope").names.insert(name.clone(), Binding { slot, kind, ready });
        Ok(slot)
    }

    fn make_ready(&mut self, name: &Name) {
        if let Some(s) = self.f().scopes.iter_mut().rev().find(|s| s.names.contains_key(name))
            && !s.uncertain
            && let Some(b) = s.names.get_mut(name)
        {
            b.ready = true;
        }
    }

    /// Finds a variable from function number `f`, which is asked on behalf of
    /// an inner one if `inner` is set.
    fn find(&mut self, f: usize, name: &Name, inner: bool) -> Place {
        let function = &mut self.functions[f];
        if let Some(b) = function.scopes.iter().rev().find_map(|s| s.names.get(name)).copied() {
            if inner {
                function.captured[b.slot as usize] = true;
            }
            return Place::Local(b.slot, b);
        }
        if let Some(i) = function.captures.get(name) {
            let c = &function.capture_info[*i as usize];
            return Place::Up(*i, c.kind, c.ready);
        }
        // Every ordinary function has its own `this` and `arguments`.
        if !function.code.is_arrow() {
            let all = [Special::This, Special::Function, Special::NewTarget, Special::Home, Special::Arguments];
            let special = all.into_iter().find(|s| special_name(*s) == &**name);
            if let Some(s) = special.filter(|s| f >= self.level || *s != Special::Arguments) {
                let slot = function.captured.len() as u32;
                function.captured.push(inner);
                function.code.local_names.push(name.clone());
                function.code.specials.push((s, slot));
                let b = Binding { slot, kind: BindingKind::Var, ready: true };
                function.scopes[0].names.insert(name.clone(), b);
                return Place::Local(slot, b);
            }
        }
        if f == 0 {
            return Place::Global;
        }
        let (capture, kind, ready) = match self.find(f - 1, name, true) {
            Place::Global => return Place::Global,
            Place::Local(s, b) => (Capture::Local(s), b.kind, b.ready),
            Place::Up(i, kind, ready) => (Capture::Up(i), kind, ready),
        };
        let function = &mut self.functions[f];
        let i = function.capture_info.len() as u32;
        function.capture_info.push(CaptureInfo { capture, kind, ready });
        function.code.capture_names.push(name.clone());
        function.captures.insert(name.clone(), i);
        Place::Up(i, kind, ready)
    }

    fn lookup(&mut self, name: &Name) -> Place {
        self.find(self.functions.len() - 1, name, false)
    }

    /// Objects of `with` statements between here and the declaration of
    /// `name`, from the inside out.
    fn withs_around(&self, name: &Name) -> Vec<Name> {
        let mut out = Vec::new();
        if self.withs == 0 || name.starts_with('%') || name.starts_with('#') {
            return out;
        }
        for s in self.functions.iter().rev().flat_map(|f| f.scopes.iter().rev()) {
            if s.names.contains_key(name) {
                break;
            }
            out.extend(s.with.clone());
        }
        out
    }

    /// Runs `hit` with the object on the stack if it has the name, and
    /// `miss` otherwise. Both leave the same number of values.
    fn through_withs(
        &mut self,
        withs: &[Name],
        name: &Name,
        hit: &mut dyn FnMut(&mut Self),
        miss: &mut dyn FnMut(&mut Self),
    ) {
        let Some((with, rest)) = withs.split_first() else { return miss(self) };
        self.get_variable(with, 0);
        let n = self.name(name);
        self.emit(Op::WithFind(n));
        let no = self.jump(Op::JumpIfFalse(0));
        let depth = self.depth();
        hit(self);
        let end = self.jump(Op::Jump(0));
        self.land(no);
        self.set_depth(depth);
        self.emit(Op::Pop);
        self.through_withs(rest, name, hit, miss);
        self.land(end);
    }

    /// Finds out once which object has the name, as the value that comes next
    /// may change that: `→ object or undefined`. False if none can have it.
    fn resolve(&mut self, name: &Name) -> bool {
        let withs = self.withs_around(name);
        if withs.is_empty() {
            return false;
        }
        self.through_withs(&withs, name, &mut |_| {}, &mut |s| s.emit(Op::Undefined));
        true
    }

    /// `object-or-undefined → object-or-undefined v`
    fn get_resolved(&mut self, name: &Name, pos: u32) {
        self.emit(Op::Dup);
        let depth = self.depth();
        let miss = self.jump(Op::JumpIfNullish(0));
        let n = self.name(name);
        self.emit(Op::GetWith(n));
        let end = self.jump(Op::Jump(0));
        self.land(miss);
        self.set_depth(depth - 1);
        self.get_plain(name, pos);
        self.land(end);
    }

    /// `object-or-undefined v →`
    fn set_resolved(&mut self, name: &Name, pos: u32) {
        self.emit(Op::Swap);
        let depth = self.depth();
        let miss = self.jump(Op::JumpIfNullish(0));
        self.emit(Op::Swap);
        let n = self.name(name);
        self.emit(Op::SetWith(n));
        let end = self.jump(Op::Jump(0));
        self.land(miss);
        self.set_depth(depth - 1);
        self.set_plain(name, pos);
        self.land(end);
    }

    fn get_variable(&mut self, name: &Name, pos: u32) {
        let withs = self.withs_around(name);
        if withs.is_empty() {
            return self.get_plain(name, pos);
        }
        let mut hit = |s: &mut Self| {
            let n = s.name(name);
            s.emit(Op::GetWith(n));
        };
        self.through_withs(&withs, name, &mut hit, &mut |s| s.get_plain(name, pos));
    }

    fn get_plain(&mut self, name: &Name, pos: u32) {
        if &**name == "arguments" {
            self.share_arguments();
        }
        match self.lookup(name) {
            Place::Local(s, b) if b.ready => self.emit(Op::GetLocal(s)),
            Place::Local(s, _) => {
                self.at(pos);
                self.emit(Op::GetLocalCheck(s));
            }
            Place::Up(i, _, true) => self.emit(Op::GetUp(i)),
            Place::Up(i, ..) => {
                self.at(pos);
                self.emit(Op::GetUpCheck(i));
            }
            Place::Global if &**name == "undefined" => self.emit(Op::Undefined),
            Place::Global => {
                self.at(pos);
                let n = self.name(name);
                self.emit(Op::GetGlobal(n));
            }
        }
    }

    /// Somebody else may change `arguments` from here on.
    fn share_arguments(&mut self) {
        if let Some(f) = self.functions.iter_mut().rev().find(|f| !f.code.is_arrow()) {
            f.shares_arguments = true;
        }
    }

    /// Notes that a parameter gets another value.
    fn note_write(&mut self, name: &Name) {
        let own = |f: &&mut Function_| f.scopes.iter().any(|s| s.names.contains_key(name));
        if let Some(f) = self.functions.iter_mut().rev().find(own) {
            let slot = f.scopes.iter().rev().find_map(|s| s.names.get(name)).map(|b| b.slot);
            f.writes_params |= slot.is_some_and(|s| s < f.own_params);
        }
    }

    /// Takes the value from the stack.
    fn set_variable(&mut self, name: &Name, pos: u32) {
        let withs = self.withs_around(name);
        if withs.is_empty() {
            return self.set_plain(name, pos);
        }
        let mut hit = |s: &mut Self| {
            // value object → nothing
            s.emit(Op::Swap);
            let n = s.name(name);
            s.emit(Op::SetWith(n));
        };
        self.through_withs(&withs, name, &mut hit, &mut |s| s.set_plain(name, pos));
    }

    fn set_plain(&mut self, name: &Name, pos: u32) {
        self.note_write(name);
        let place = self.lookup(name);
        let kind = match &place {
            Place::Local(_, b) => b.kind,
            Place::Up(_, k, _) => *k,
            Place::Global => BindingKind::Var,
        };
        if kind == BindingKind::Const || kind == BindingKind::Own && self.f().code.strict {
            if kind == BindingKind::Const {
                // Before it has a value, that is the problem.
                self.get_variable(name, pos);
                self.emit(Op::Pop);
            }
            self.at(pos);
            let n = self.name(name);
            self.emit(Op::ThrowConst(n));
        }
        match place {
            _ if kind == BindingKind::Own => self.emit(Op::Pop),
            Place::Local(s, b) if b.ready => self.emit(Op::SetLocal(s)),
            Place::Local(s, _) => {
                self.at(pos);
                self.emit(Op::SetLocalCheck(s));
            }
            Place::Up(i, _, true) => self.emit(Op::SetUp(i)),
            Place::Up(i, ..) => {
                self.at(pos);
                self.emit(Op::SetUpCheck(i));
            }
            Place::Global => {
                self.at(pos);
                let n = self.name(name);
                self.emit(Op::SetGlobal(n));
            }
        }
    }

    /// Gives a declared variable its first value.
    fn init_variable(&mut self, name: &Name, kind: VarKind, pos: u32) {
        if kind == VarKind::Var {
            return self.set_variable(name, pos);
        }
        if let (VarKind::Using | VarKind::AwaitUsing, Some(list)) = (kind, self.f().using.last().copied()) {
            self.emit(Op::Dup);
            self.emit(Op::GetLocal(list));
            self.emit(Op::Use(kind == VarKind::AwaitUsing));
        }
        match self.lookup(name) {
            Place::Local(s, _) => {
                self.emit(Op::SetLocal(s));
                self.make_ready(name);
            }
            _ => {
                let n = self.name(name);
                self.emit(Op::InitGlobal(n));
            }
        }
    }

    /// Loads `this`, the running function and the like.
    pub(crate) fn special(&mut self, s: Special) {
        let f = self.f();
        let own = !f.code.is_arrow();
        let is_derived = f.code.kind == FunctionKind::DerivedConstructor;
        if own && s != Special::Arguments && !(s == Special::This && is_derived) {
            return self.emit(Op::Special(s));
        }
        self.get_variable(&special_name(s).into(), 0);
    }

    // ---- Scopes ----

    /// Declares `let`, `const`, classes and functions of a block, and defines
    /// the functions.
    fn enter(&mut self, body: &[Stmt], uncertain: bool) -> Result<()> {
        self.f().scopes.push(Scope { uncertain, ..Default::default() });
        self.declare_lexical(body)?;
        self.hoist_functions(body, true)
    }

    fn leave(&mut self) {
        self.f().scopes.pop();
    }

    fn declare_lexical(&mut self, body: &[Stmt]) -> Result<()> {
        for s in body {
            let s = declaration(s);
            let (kind, names) = match &s.kind {
                StmtKind::Var(k, d) if k.is_lexical() => {
                    let mut names = Vec::new();
                    d.iter().for_each(|(p, _)| bound_names(p, &mut names));
                    (if *k == VarKind::Let { BindingKind::Let } else { BindingKind::Const }, names)
                }
                StmtKind::Class(c) => (BindingKind::Let, c.name.iter().cloned().collect()),
                _ => continue,
            };
            for n in names {
                let slot = self.declare(&n, kind, s.pos)?;
                self.start_lexical(slot);
            }
        }
        Ok(())
    }

    /// The variable exists, without a value. Those of modules are there
    /// before the module runs, because others may already refer to them.
    fn start_lexical(&mut self, slot: u32) {
        if self.is_module && self.functions.len() == 1 && self.f().scopes.len() == 2 {
            self.info().lexicals.push(slot);
        } else {
            self.emit(Op::Declare(slot));
        }
    }

    fn hoist_functions(&mut self, body: &[Stmt], in_block: bool) -> Result<()> {
        let functions = || {
            body.iter().filter_map(|s| match &unlabeled(declaration(s)).kind {
                StmtKind::Function(f) | StmtKind::ExportDefault(Expr::Function(f)) if f.name.is_some() => {
                    Some((s.pos, f))
                }
                _ => None,
            })
        };
        if in_block {
            for (pos, f) in functions() {
                let Some(name) = &f.name else { continue };
                let known = self.f().scopes.last().is_some_and(|s| s.names.contains_key(name));
                if !known || self.f().code.strict {
                    let slot = self.declare(name, BindingKind::Let, pos)?;
                    self.emit(Op::Declare(slot));
                    self.make_ready(name);
                }
            }
        }
        // Of several with one name, only the last one matters.
        let last: HashMap<&Name, u32> = functions().filter_map(|(_, f)| Some((f.name.as_ref()?, f.source.0))).collect();
        for (_, f) in functions() {
            let Some(name) = f.name.as_ref().filter(|n| last.get(n) == Some(&f.source.0)) else { continue };
            self.declared_function(f)?;
            match self.f().scopes.last().and_then(|s| s.names.get(name)).copied() {
                Some(b) => self.emit(Op::SetLocal(b.slot)),
                None => self.set_var(name, true),
            }
        }
        Ok(())
    }

    /// Gives the variable of the whole function, or of the program, a value.
    fn set_var(&mut self, name: &Name, is_function: bool) {
        let is_program = self.functions.len() == self.level && !self.is_module && self.result.is_some();
        let own = self.f().scopes.iter().rev().find(|s| s.is_function).and_then(|s| s.names.get(name)).copied();
        if own.is_none() && is_program && self.is_own_var(name) {
            // What is in between has the same name, but is not meant.
            let scopes = std::mem::replace(&mut self.f().scopes, vec![Scope::default()]);
            self.set_plain(name, 0);
            self.f().scopes = scopes;
            return;
        }
        if let Some(b) = own {
            return self.emit(Op::SetLocal(b.slot));
        }
        if !is_program && self.f().scopes.len() > 2 {
            // Such as `arguments`, which nobody declares.
            let outer = self.f().scopes[..1].to_vec();
            let scopes = std::mem::replace(&mut self.f().scopes, outer);
            self.set_plain(name, 0);
            self.f().scopes = scopes;
            return;
        }
        match self.target.clone().filter(|_| is_program) {
            Some(Target::Object(o)) if !self.is_own_var(name) => {
                self.get_plain(&o, 0);
                self.emit(Op::Swap);
                let n = self.name(name);
                self.emit(Op::SetWith(n));
            }
            Some(Target::Global) | None if is_program => {
                let n = self.name(name);
                self.emit(if is_function { Op::GlobalFunction(n, self.target.is_some()) } else { Op::SetGlobal(n) });
            }
            _ => self.set_plain(name, 0),
        }
    }

    /// Whether the function around an `eval` has declared the name itself.
    fn is_own_var(&self, name: &Name) -> bool {
        let scopes = &self.functions[0].scopes;
        let Some(i) = scopes.iter().rposition(|s| s.is_function) else { return false };
        let arguments = &**name == "arguments" && i > 0;
        scopes[i].names.get(name).is_some_and(|b| b.kind == BindingKind::Var)
            || arguments && scopes[i - 1].names.contains_key(name)
    }

    /// Names that `var` and functions declare: those that have to be possible,
    /// and those of functions in blocks.
    fn own_vars(&mut self, p: &Program) -> (Vec<Name>, Vec<Name>, Vec<Name>) {
        let (mut vars, mut functions) = (Vec::new(), Vec::new());
        var_names(&p.body, &mut vars);
        for s in &p.body {
            if let StmtKind::Function(f) | StmtKind::ExportDefault(Expr::Function(f)) = &unlabeled(declaration(s)).kind
            {
                functions.extend(f.name.clone());
            }
        }
        let hoisted = if p.strict { Vec::new() } else { hoistable(&p.body, &[]) };
        self.f().hoisted.extend(hoisted.iter().map(|h| h.1));
        (vars, functions, hoisted.into_iter().map(|h| h.0).collect())
    }

    fn global_names(&mut self, vars: Vec<Name>, functions: Vec<Name>, hoisted: Vec<Name>) {
        let mut seen = HashSet::default();
        let mut out = Vec::new();
        for (names, kind) in
            [(functions, GlobalKind::Function), (vars, GlobalKind::Var), (hoisted, GlobalKind::Hoisted)]
        {
            out.extend(names.into_iter().filter(|n| seen.insert(n.clone())).map(|n| (n, kind)));
        }
        self.f().code.global_vars = out;
    }

    /// A program for `eval`: its variables may belong to a function around it.
    fn eval_program(&mut self, p: &Program, scope: &EvalScope) -> Result<()> {
        let (vars, functions, mut hoisted) = self.own_vars(p);
        if p.strict {
            self.target = Some(Target::Own);
            for v in vars.iter().chain(&functions) {
                self.declare(v, BindingKind::Var, 0)?;
            }
        } else {
            let scopes = &self.functions[0].scopes;
            let at = scopes.iter().rposition(|s| s.is_function).unwrap_or(0);
            // A `let` in between must not be passed, except for the simple
            // parameter of `catch`.
            let is_taken = |n: &Name| {
                let between = scopes[at + 1..].iter().any(|s| !s.is_catch && s.names.contains_key(n));
                let own = scopes[at].names.get(n);
                between
                    || own.is_some_and(|b| matches!(b.kind, BindingKind::Let | BindingKind::Const))
                    || scope.in_params && own.is_some() && &**n == "arguments"
            };
            if let Some(n) = vars.iter().chain(&functions).find(|n| is_taken(n)) {
                return self.fail(0, format!("'{n}' has already been declared"));
            }
            hoisted.retain(|n| !is_taken(n));
            let target = scopes[at].with.clone().map_or(Target::Global, Target::Object);
            self.target = Some(target.clone());
            match target {
                Target::Object(o) => {
                    for n in vars.iter().chain(&functions).chain(&hoisted) {
                        if !self.is_own_var(n) {
                            self.get_plain(&o, 0);
                            let n = self.name(n);
                            self.emit(Op::AddVar(n));
                        }
                    }
                }
                _ => self.global_names(vars, functions, hoisted),
            }
        }
        self.declare_lexical(&p.body)?;
        self.hoist_functions(&p.body, false)?;
        self.statements(&p.body)
    }

    fn program(&mut self, p: &Program) -> Result<()> {
        let (vars, functions, hoisted) = self.own_vars(p);
        if p.module {
            self.module_names(&p.body)?;
            for v in vars.iter().chain(&functions) {
                self.declare(v, BindingKind::Var, 0)?;
            }
            self.declare_lexical(&p.body)?;
            // Everything exported can be reached from other modules.
            self.module_exports(&p.body)?;
            self.hoist_functions(&p.body, false)?;
            for s in &p.body {
                // `export default function () {}` exists from the start as well.
                if let StmtKind::ExportDeclaration(d) = &s.kind
                    && let StmtKind::ExportDefault(e @ Expr::Function(f)) = &d.kind
                    && f.name.is_none()
                {
                    self.named(e, &"default".into())?;
                    self.init_variable(&"%default".into(), VarKind::Let, s.pos);
                }
            }
            // The rest runs when all modules are connected.
            self.emit(Op::ModuleReady);
            return self.statements(&p.body);
        } else {
            for s in &p.body {
                let (kind, names) = match &s.kind {
                    StmtKind::Var(k, d) if k.is_lexical() => {
                        let mut names = Vec::new();
                        d.iter().for_each(|(p, _)| bound_names(p, &mut names));
                        (*k, names)
                    }
                    StmtKind::Class(c) => (VarKind::Let, c.name.iter().cloned().collect()),
                    _ => continue,
                };
                let names = names.into_iter().map(|n| (n, kind != VarKind::Let));
                self.f().code.global_lexicals.extend(names);
            }
            self.global_names(vars, functions, hoisted);
        }
        self.hoist_functions(&p.body, false)?;
        self.statements(&p.body)
    }

    fn statements(&mut self, body: &[Stmt]) -> Result<()> {
        if let Some(is_async) = uses(body) {
            return self.using(is_async, |s| body.iter().try_for_each(|b| s.statement(b, &mut Vec::new())));
        }
        body.iter().try_for_each(|s| self.statement(s, &mut Vec::new()))
    }

    /// Runs `body`, and then gives back what `using` has kept there.
    fn using(&mut self, is_async: bool, body: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        let depth = self.depth();
        let slot = self.slot("%using");
        self.emit(Op::NewArray(0));
        self.emit(Op::SetLocal(slot));
        self.f().using.push(slot);
        self.push_control(Control::Finally { entries: Vec::new(), exits: Vec::new() });
        let start = self.here();
        body(self)?;
        self.f().using.pop();
        self.finally(start, depth, |s| {
            // value kind
            let depth = s.depth();
            let start = s.here();
            s.emit(Op::GetLocal(slot));
            let done = s.jump(Op::UseNext(0));
            if is_async {
                let from = s.here();
                s.emit(Op::Await);
                let to = s.here();
                s.emit(Op::Pop);
                s.emit(Op::Loop(start as u32));
                s.set_depth(depth + 1);
                s.add_handler(from, to, depth);
                s.emit(Op::UseFailed);
                s.emit(Op::Loop(start as u32));
            }
            s.land(done);
            s.set_depth(depth);
            Ok(())
        })
    }

    fn block(&mut self, body: &[Stmt]) -> Result<()> {
        self.enter(body, false)?;
        self.statements(body)?;
        self.leave();
        Ok(())
    }

    // ---- Modules ----

    fn info(&mut self) -> &mut ModuleInfo {
        self.functions[0].code.module.get_or_insert_default()
    }

    fn request(&mut self, source: &Name) {
        let r = &mut self.info().requests;
        if !r.contains(source) {
            r.push(source.clone());
        }
    }

    fn module_names(&mut self, body: &[Stmt]) -> Result<()> {
        for s in body {
            match &s.kind {
                StmtKind::Import(names, source) => {
                    self.request(source);
                    for (imported, local) in names {
                        let slot = self.declare(local, BindingKind::Const, s.pos)?;
                        // The variable of the other module takes its place.
                        self.f().captured[slot as usize] = true;
                        self.info().imports.push((source.clone(), imported.clone(), slot));
                    }
                }
                StmtKind::ExportNames(names, Some(source)) => {
                    self.request(source);
                    for (local, exported) in names {
                        self.info().indirect.push((exported.clone(), source.clone(), Some(local.clone())));
                    }
                }
                StmtKind::ExportAll(name, source) => {
                    self.request(source);
                    match name {
                        Some(n) => self.info().indirect.push((n.clone(), source.clone(), None)),
                        None => self.info().stars.push(source.clone()),
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn export(&mut self, exported: Name, slot: u32, pos: u32) -> Result<()> {
        let info = self.info();
        if info.exports.iter().map(|e| &e.0).chain(info.indirect.iter().map(|e| &e.0)).any(|n| *n == exported) {
            return self.fail(pos, format!("'{exported}' is exported twice"));
        }
        self.f().captured[slot as usize] = true;
        self.info().exports.push((exported, slot));
        Ok(())
    }

    fn module_exports(&mut self, body: &[Stmt]) -> Result<()> {
        for s in body {
            let mut names = Vec::new();
            match &s.kind {
                StmtKind::ExportNames(list, None) => names.extend(list.iter().cloned()),
                StmtKind::ExportDeclaration(d) => match &d.kind {
                    StmtKind::Var(_, d) => {
                        let mut bound = Vec::new();
                        d.iter().for_each(|(p, _)| bound_names(p, &mut bound));
                        names.extend(bound.into_iter().map(|n| (n.clone(), n)));
                    }
                    StmtKind::Function(f) => names.extend(f.name.iter().map(|n| (n.clone(), n.clone()))),
                    StmtKind::Class(c) => names.extend(c.name.iter().map(|n| (n.clone(), n.clone()))),
                    StmtKind::ExportDefault(Expr::Function(f)) => {
                        let name = f.name.clone().unwrap_or_else(|| "%default".into());
                        if f.name.is_none() {
                            let slot = self.declare(&name, BindingKind::Let, s.pos)?;
                            self.start_lexical(slot);
                        }
                        names.push((name, "default".into()));
                    }
                    _ => {}
                },
                StmtKind::ExportDefault(_) => {
                    let name: Name = "%default".into();
                    let slot = self.declare(&name, BindingKind::Let, s.pos)?;
                    self.start_lexical(slot);
                    names.push((name, "default".into()));
                }
                _ => {}
            }
            for (local, exported) in names {
                match self.lookup(&local) {
                    Place::Local(slot, _) => self.export(exported, slot, s.pos)?,
                    _ => return self.fail(s.pos, format!("'{local}' is not defined")),
                }
            }
        }
        Ok(())
    }

    // ---- Statements ----

    /// A function after `if (…)` has a block of its own.
    fn branch(&mut self, s: &Stmt) -> Result<()> {
        if let StmtKind::Function(_) = s.kind {
            return self.block(std::slice::from_ref(s));
        }
        self.statement(s, &mut Vec::new())
    }

    /// The value of a program when nothing in the next statement has one.
    fn clear_result(&mut self) {
        if let Some(r) = self.result.filter(|_| self.functions.len() == self.level) {
            self.emit(Op::Undefined);
            self.emit(Op::SetLocal(r));
        }
    }

    fn statement(&mut self, s: &Stmt, labels: &mut Vec<Name>) -> Result<()> {
        if let StmtKind::If(..)
        | StmtKind::For { .. }
        | StmtKind::ForEach { .. }
        | StmtKind::While(..)
        | StmtKind::DoWhile(..)
        | StmtKind::With(..)
        | StmtKind::Switch(..)
        | StmtKind::Try(_) = s.kind
        {
            self.clear_result();
        }
        match &s.kind {
            StmtKind::Empty | StmtKind::Import(..) | StmtKind::ExportNames(..) | StmtKind::ExportAll(..) => {}
            StmtKind::Expr(e) => match self.result.filter(|_| self.functions.len() == self.level) {
                Some(r) => {
                    self.expr(e)?;
                    self.emit(Op::SetLocal(r));
                }
                _ => self.effect_only(e)?,
            },
            StmtKind::Var(kind, d) => {
                for (target, value) in d {
                    if let Some(v) = value
                        && self.bind_list(target, v, Bind::Declare(*kind))?
                    {
                        continue;
                    }
                    if let (VarKind::Var, Some(v), Pattern::Name(n, at)) = (kind, value, target)
                        && self.resolve(n)
                    {
                        self.named(v, n)?;
                        self.set_resolved(n, *at);
                        continue;
                    }
                    match (value, target) {
                        (Some(v), Pattern::Name(n, _)) => self.named(v, n)?,
                        (Some(v), _) => self.expr(v)?,
                        (None, _) if *kind == VarKind::Var => continue,
                        (None, _) => self.emit(Op::Undefined),
                    }
                    self.bind(target, Bind::Declare(*kind))?;
                }
            }
            StmtKind::Function(f) => {
                // Already defined at the start of its block. Old scripts see
                // it in the whole function from here on.
                if let Some(n) = f.name.as_ref().filter(|_| self.f().hoisted.contains(&f.source.0))
                    && let Place::Local(slot, _) = self.lookup(n)
                {
                    self.emit(Op::GetLocal(slot));
                    self.set_var(n, false);
                }
            }
            StmtKind::Class(c) => {
                self.class(c, None)?;
                if let Some(n) = &c.name {
                    self.init_variable(n, VarKind::Let, s.pos);
                }
            }
            StmtKind::Return(v) => {
                match v {
                    Some(v) => {
                        self.expr(v)?;
                        let c = &self.f().code;
                        if c.is_async && c.is_generator {
                            self.emit(Op::Await);
                        }
                    }
                    None => self.emit(Op::Undefined),
                }
                self.at(s.pos);
                self.exit(Exit::Return, s.pos)?;
            }
            StmtKind::If(test, yes, no) => {
                let skip = self.condition(test)?;
                self.branch(yes)?;
                match no {
                    Some(no) => {
                        let end = self.jump(Op::Jump(0));
                        skip.iter().for_each(|j| self.land(*j));
                        self.branch(no)?;
                        self.land(end);
                    }
                    None => skip.iter().for_each(|j| self.land(*j)),
                }
            }
            StmtKind::For { init, test, update, body } => self.for_loop(init, test, update, body, labels)?,
            StmtKind::ForEach { kind, head, object, body } => {
                self.for_each(*kind, head, object, body, labels, s.pos)?;
            }
            StmtKind::While(test, body) => {
                let start = self.here();
                let skip = self.condition(test)?;
                self.begin_loop(labels, true);
                self.statement(body, &mut Vec::new())?;
                self.end_loop(start);
                self.emit(Op::Loop(start as u32));
                skip.iter().for_each(|j| self.land(*j));
                self.end_breaks();
            }
            StmtKind::DoWhile(body, test) => {
                let start = self.here();
                self.begin_loop(labels, true);
                self.statement(body, &mut Vec::new())?;
                let here = self.here();
                self.end_loop(here);
                let skip = self.condition(test)?;
                self.emit(Op::Loop(start as u32));
                skip.iter().for_each(|j| self.land(*j));
                self.end_breaks();
            }
            StmtKind::Break(l) => self.exit(Exit::Jump(l.clone(), false), s.pos)?,
            StmtKind::Continue(l) => self.exit(Exit::Jump(l.clone(), true), s.pos)?,
            StmtKind::Throw(e) => {
                self.expr(e)?;
                self.at(s.pos);
                self.emit(Op::Throw);
            }
            StmtKind::Try(t) => self.try_statement(t)?,
            StmtKind::With(object, body) => {
                self.expr(object)?;
                self.emit(Op::RequireObject);
                let hidden: Name = format!("%with{}", self.withs).into();
                self.f().scopes.push(Scope { with: Some(hidden.clone()), ..Default::default() });
                self.withs += 1;
                let slot = self.declare(&hidden, BindingKind::Var, s.pos)?;
                self.emit(Op::SetLocal(slot));
                self.statement(body, &mut Vec::new())?;
                self.withs -= 1;
                self.leave();
            }
            StmtKind::Switch(value, cases) => self.switch(value, cases, labels)?,
            StmtKind::Labeled(name, body) => {
                labels.push(name.clone());
                let is_loop = matches!(
                    body.kind,
                    StmtKind::For { .. }
                        | StmtKind::ForEach { .. }
                        | StmtKind::While(..)
                        | StmtKind::DoWhile(..)
                        | StmtKind::Labeled(..)
                );
                if is_loop {
                    return self.statement(body, labels);
                }
                self.begin_loop(labels, false);
                self.statement(body, &mut Vec::new())?;
                self.end_breaks();
            }
            StmtKind::Block(b) => self.block(b)?,
            StmtKind::ExportDeclaration(d) => {
                if !matches!(d.kind, StmtKind::ExportDefault(_)) {
                    self.statement(d, labels)?;
                }
            }
            StmtKind::ExportDefault(e) => {
                let name: Name = "default".into();
                self.named(e, &name)?;
                if let Expr::Class(c) = e
                    && let Some(n) = &c.name
                    && let Place::Local(..) = self.lookup(n)
                {
                    self.emit(Op::Dup);
                    self.init_variable(n, VarKind::Let, s.pos);
                }
                self.init_variable(&"%default".into(), VarKind::Let, s.pos);
            }
        }
        Ok(())
    }

    /// Jumps to the returned places if `test` is not true.
    fn condition(&mut self, test: &Expr) -> Result<Vec<usize>> {
        match bare(test) {
            Expr::Logical(Logical::And, a, b) => {
                let mut out = self.condition(a)?;
                out.extend(self.condition(b)?);
                Ok(out)
            }
            Expr::Unary(Unary::Not, e) if !matches!(**e, Expr::Logical(..)) => {
                self.expr(e)?;
                Ok(vec![self.jump(Op::JumpIfTrue(0))])
            }
            Expr::Logical(Logical::Or, a, b) => {
                let no = self.condition(a)?;
                let yes = self.jump(Op::Jump(0));
                no.iter().for_each(|j| self.land(*j));
                let out = self.condition(b)?;
                self.land(yes);
                Ok(out)
            }
            e => {
                self.expr(e)?;
                Ok(vec![self.jump(Op::JumpIfFalse(0))])
            }
        }
    }

    fn begin_loop(&mut self, labels: &mut Vec<Name>, is_loop: bool) {
        let depth = self.depth();
        let labels = std::mem::take(labels);
        self.push_control(Control::Loop { labels, breaks: Vec::new(), continues: Vec::new(), is_loop, depth });
    }

    /// `continue` goes to `target`.
    fn end_loop(&mut self, target: usize) {
        if let Some(Control::Loop { continues, .. }) = self.f().control.last_mut() {
            for c in std::mem::take(continues) {
                self.set_target(c, target);
            }
        }
    }

    /// `break` goes here.
    fn end_breaks(&mut self) {
        if let Some(Control::Loop { breaks, depth, .. }) = self.f().control.pop() {
            breaks.into_iter().for_each(|b| self.land(b));
            self.set_depth(depth);
        }
    }

    fn for_loop(
        &mut self,
        init: &Option<Box<Stmt>>,
        test: &Option<Expr>,
        update: &Option<Expr>,
        body: &Stmt,
        labels: &mut Vec<Name>,
    ) -> Result<()> {
        let head = init.as_deref();
        self.enter(head.map_or(&[], std::slice::from_ref), false)?;
        let own: Vec<u32> =
            self.f().scopes.last().map(|s| s.names.values().map(|b| b.slot).collect()).unwrap_or_default();
        if let Some(is_async) = uses(head.map_or(&[], std::slice::from_ref)) {
            self.using(is_async, |s| s.for_rounds(head, test, update, body, labels, &own))?;
        } else {
            self.for_rounds(head, test, update, body, labels, &own)?;
        }
        self.leave();
        Ok(())
    }

    fn for_rounds(
        &mut self,
        head: Option<&Stmt>,
        test: &Option<Expr>,
        update: &Option<Expr>,
        body: &Stmt,
        labels: &mut Vec<Name>,
        own: &[u32],
    ) -> Result<()> {
        if let Some(i) = head {
            match &i.kind {
                StmtKind::Expr(e) => self.effect_only(e)?,
                _ => self.statement(i, &mut Vec::new())?,
            }
        }
        // Functions made so far keep the variables they saw.
        own.iter().for_each(|s| self.emit(Op::CopyCell(*s)));
        let start = self.here();
        let skip = match test {
            Some(t) => self.condition(t)?,
            None => Vec::new(),
        };
        self.begin_loop(labels, true);
        self.statement(body, &mut Vec::new())?;
        let here = self.here();
        self.end_loop(here);
        own.iter().for_each(|s| self.emit(Op::CopyCell(*s)));
        if let Some(u) = update {
            self.effect_only(u)?;
        }
        self.emit(Op::Loop(start as u32));
        skip.iter().for_each(|j| self.land(*j));
        self.end_breaks();
        Ok(())
    }

    fn for_each(
        &mut self,
        kind: Each,
        head: &ForHead,
        object: &Expr,
        body: &Stmt,
        labels: &mut Vec<Name>,
        pos: u32,
    ) -> Result<()> {
        // The names already exist, without values, while `object` is computed.
        let mut names = Vec::new();
        let mut declared = None;
        if let ForHead::Declare(k, p) = head
            && k.is_lexical()
        {
            bound_names(p, &mut names);
            declared = Some(if *k == VarKind::Let { BindingKind::Let } else { BindingKind::Const });
        }
        self.f().scopes.push(Scope::default());
        let mut slots = Vec::new();
        if let Some(k) = declared {
            for n in &names {
                let s = self.declare(n, k, pos)?;
                self.emit(Op::Declare(s));
                slots.push(s);
            }
        }
        let base = self.depth();
        self.expr(object)?;
        self.at(pos);
        let is_async = kind == Each::AwaitOf;
        // `break` leaves the iterator to `exit`, so the outer end counts.
        self.set_depth(base);
        self.begin_loop(labels, true);
        self.set_depth(base + 1);
        self.emit(match kind {
            Each::In => Op::ForInStart,
            Each::Of => Op::Iterate,
            Each::AwaitOf => Op::GetAsyncIterator,
        });
        let depth = self.depth();
        self.push_control(if kind == Each::In { Control::Value } else { Control::Iterator { is_async } });
        // `continue` keeps the iterator.
        let mut inner = Vec::new();
        if let Some(Control::Loop { labels, .. }) = self.control_from_top(1) {
            inner = labels.clone();
        }
        self.begin_loop(&mut inner, true);
        let start = self.here();
        self.at(pos);
        let done = match kind {
            Each::In => self.jump(Op::ForInNext(0)),
            Each::Of => self.jump(Op::IterNext(0)),
            Each::AwaitOf => {
                self.emit(Op::IterCall);
                self.emit(Op::Await);
                self.jump(Op::IterResult(0))
            }
        };
        let body_start = self.here();
        slots.iter().for_each(|s| self.emit(Op::Declare(*s)));
        match head {
            ForHead::Declare(k @ (VarKind::Using | VarKind::AwaitUsing), p) => {
                let slot = self.slot("%value");
                self.emit(Op::SetLocal(slot));
                self.using(*k == VarKind::AwaitUsing, |s| {
                    s.emit(Op::GetLocal(slot));
                    s.bind(p, Bind::Declare(*k))?;
                    s.statement(body, &mut Vec::new())
                })?;
            }
            ForHead::Declare(k, p) => {
                self.bind(p, Bind::Declare(*k))?;
                self.statement(body, &mut Vec::new())?;
            }
            ForHead::Assign(p) => {
                let base = self.target_base(p, Bind::Assign)?;
                match base {
                    // Everything about the place comes after the value.
                    Some(b) => self.store_to(p, b)?,
                    None => self.bind(p, Bind::Assign)?,
                }
                self.statement(body, &mut Vec::new())?;
            }
        }
        let body_end = self.here();
        self.end_loop(start);
        self.emit(Op::Loop(start as u32));
        // A `break` of the inner loop closes the iterator first.
        self.move_breaks_out();
        if kind != Each::In {
            // Errors in the body close the iterator as well.
            self.set_depth(depth + 1);
            let target = self.here() as u32;
            if is_async {
                // iterator next error
                self.emit(Op::Rot3);
                let from = self.here();
                let none = self.jump(Op::AsyncIterClose(0));
                self.emit(Op::Await);
                let to = self.here();
                // Errors on the way do not matter any more.
                self.set_depth(depth + 2);
                self.add_handler(from, to, depth + 1);
                self.land(none);
                self.emit(Op::Pop);
                self.emit(Op::Pop);
                self.emit(Op::Pop);
            } else {
                self.emit(Op::IterCloseQuiet);
            }
            self.emit(Op::Throw);
            let handler = Handler { start: body_start as u32, end: body_end as u32, target, depth };
            self.f().code.handlers.push(handler);
        }
        self.f().control.pop();
        self.land(done);
        self.set_depth(depth);
        self.emit(Op::Pop);
        if kind != Each::In {
            self.emit(Op::Pop);
        }
        self.end_breaks();
        self.leave();
        Ok(())
    }

    fn push_control(&mut self, c: Control) {
        let f = self.f();
        f.levels.truncate(f.control.len());
        f.levels.push(f.depth);
        f.control.push(c);
    }

    fn control_from_top(&mut self, i: usize) -> Option<&mut Control> {
        self.f().control.iter_mut().rev().nth(i)
    }

    /// Ends the inner of the two loops that `for_each` uses. Nothing breaks
    /// out of it, because `exit` always takes the outer one.
    fn move_breaks_out(&mut self) {
        self.f().control.pop();
    }

    fn switch(&mut self, value: &Expr, cases: &[(Option<Expr>, Vec<Stmt>)], labels: &mut Vec<Name>) -> Result<()> {
        self.begin_loop(labels, false);
        if let Some(Control::Loop { labels, .. }) = self.f().control.last_mut() {
            // `break` without a name means this one.
            labels.push("%switch".into());
        }
        self.expr(value)?;
        self.push_control(Control::Value);
        let all: Vec<Stmt> = cases.iter().flat_map(|c| c.1.iter()).filter(|s| is_declaration(s)).cloned().collect();
        self.enter(&all, true)?;
        // Where each case is jumped to from.
        enum From {
            Jump(usize),
            Choice(usize, usize),
            Default,
        }
        let mut from: Vec<From> = Vec::with_capacity(cases.len());
        while from.len() < cases.len() {
            // Tests that are the same every time can be done in one step, up to
            // the first one that has to be worked out.
            let rest = &cases[from.len()..];
            let known: Vec<_> =
                rest.iter().map_while(|c| c.0.as_ref().map_or(Some(None), |t| known_case(t).map(Some))).collect();
            let values: Vec<Const> = known.iter().flatten().cloned().collect();
            if let Some(choice) = Choice::new(&values) {
                let n = self.f().code.choices.len();
                self.f().code.choices.push(choice);
                self.emit(Op::Choose(n as u32));
                self.f().code.choices[n].targets[0] = self.here() as u32;
                let mut place = 0;
                for k in known {
                    place += usize::from(k.is_some());
                    from.push(if k.is_some() { From::Choice(n, place) } else { From::Default });
                }
                continue;
            }
            for (test, _) in &rest[..known.len().max(1)] {
                from.push(match test {
                    Some(t) => {
                        self.emit(Op::Dup);
                        self.expr(t)?;
                        self.emit(Op::StrictEq);
                        From::Jump(self.jump(Op::JumpIfTrue(0)))
                    }
                    None => From::Default,
                });
            }
        }
        let otherwise = self.jump(Op::Jump(0));
        let mut has_default = false;
        for ((_, body), from) in cases.iter().zip(from) {
            match from {
                From::Jump(at) => self.land(at),
                From::Choice(n, place) => {
                    let here = self.here() as u32;
                    self.f().code.choices[n].targets[place] = here;
                }
                From::Default => {
                    self.land(otherwise);
                    has_default = true;
                }
            }
            self.statements(body)?;
        }
        if !has_default {
            self.land(otherwise);
        }
        self.end_switch()
    }

    fn end_switch(&mut self) -> Result<()> {
        self.leave();
        self.f().control.pop();
        self.emit(Op::Pop);
        self.end_breaks();
        Ok(())
    }

    fn try_statement(&mut self, t: &Try) -> Result<()> {
        let depth = self.depth();
        if t.finalizer.is_some() {
            self.push_control(Control::Finally { entries: Vec::new(), exits: Vec::new() });
        }
        let start = self.here();
        self.block(&t.block)?;
        let end = self.here();
        let mut skip = None;
        if let Some((param, body)) = &t.handler {
            skip = Some(self.jump(Op::Jump(0)));
            self.set_depth(depth + 1);
            self.add_handler(start, end, depth);
            self.f().scopes.push(Scope { is_catch: matches!(param, Some(Pattern::Name(..))), ..Scope::default() });
            match param {
                Some(p) => {
                    let mut names = Vec::new();
                    bound_names(p, &mut names);
                    for n in &names {
                        let s = self.declare(n, BindingKind::Let, 0)?;
                        self.emit(Op::Declare(s));
                    }
                    self.bind(p, Bind::Declare(VarKind::Let))?;
                }
                None => self.emit(Op::Pop),
            }
            self.block(body)?;
            self.leave();
        }
        if let Some(s) = skip {
            self.land(s);
        }
        match &t.finalizer {
            Some(f) => self.finally(start, depth, |s| s.block(f)),
            None => Ok(()),
        }
    }

    /// What has to happen however the instructions since `start` end.
    fn finally(&mut self, start: usize, depth: u32, body: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        // Ways in: normally, by an error, or on the way out of the statement.
        self.emit(Op::Undefined);
        self.emit(Op::Int(0));
        let normal = self.jump(Op::Jump(0));
        let end = self.here() - 3;
        self.set_depth(depth + 1);
        self.add_handler(start, end, depth);
        self.emit(Op::Int(-1));
        let Some(Control::Finally { entries, exits }) = self.f().control.pop() else { return Ok(()) };
        self.land(normal);
        entries.into_iter().for_each(|e| self.land(e));
        self.set_depth(depth + 2);
        self.push_control(Control::Value);
        self.push_control(Control::Value);
        // Its value only counts if it does not end normally.
        let result = self.result.filter(|_| self.functions.len() == self.level);
        let kept = result.map(|r| {
            let slot = self.slot("%kept");
            self.emit(Op::GetLocal(r));
            self.emit(Op::SetLocal(slot));
            self.clear_result();
            (r, slot)
        });
        body(self)?;
        if let Some((r, slot)) = kept {
            self.emit(Op::GetLocal(slot));
            self.emit(Op::SetLocal(r));
        }
        self.f().control.pop();
        self.f().control.pop();
        let table = self.f().code.exits.len();
        self.f().code.exits.push(Vec::new());
        self.emit(Op::EndFinally(table as u32));
        if exits.is_empty() {
            return Ok(());
        }
        let done = self.jump(Op::Jump(0));
        for e in exits {
            let here = self.here() as u32;
            self.f().code.exits[table].push(here);
            self.set_depth(depth + 1);
            if !matches!(e, Exit::Return) {
                self.emit(Op::Pop);
            }
            self.exit(e, 0)?;
        }
        self.land(done);
        self.set_depth(depth);
        Ok(())
    }

    fn add_handler(&mut self, start: usize, end: usize, depth: u32) {
        let target = self.here() as u32;
        self.f().code.handlers.push(Handler { start: start as u32, end: end as u32, target, depth });
    }

    /// Leaves everything between here and the target of a `break`, `continue`
    /// or `return`. The value to return is on the stack.
    fn exit(&mut self, exit: Exit, pos: u32) -> Result<()> {
        let depth = self.depth();
        let keeps = matches!(exit, Exit::Return);
        let mut i = self.f().control.len();
        while i > 0 {
            i -= 1;
            // A generator may be told to return inside of an expression.
            let f = self.f();
            if keeps && !matches!(f.control[i], Control::Loop { .. }) {
                (f.levels[i] + 1..f.depth).for_each(|_| self.emit(Op::Nip));
            }
            match &mut self.f().control[i] {
                Control::Value => self.emit(if keeps { Op::Nip } else { Op::Pop }),
                Control::Iterator { is_async: false } => {
                    self.emit(if keeps { Op::IterCloseUnder } else { Op::IterClose });
                }
                Control::Iterator { is_async: true } => {
                    if keeps {
                        self.emit(Op::Rot3);
                    }
                    let none = self.jump(Op::AsyncIterClose(0));
                    self.emit(Op::Await);
                    self.emit(Op::CheckResult);
                    self.land(none);
                    self.emit(Op::Pop);
                    self.emit(Op::Pop);
                    self.emit(Op::Pop);
                }
                Control::Finally { exits, .. } => {
                    exits.push(exit);
                    let k = exits.len() as i32;
                    if !keeps {
                        self.emit(Op::Undefined);
                    }
                    self.emit(Op::Int(k));
                    let j = self.jump(Op::Jump(0));
                    if let Control::Finally { entries, .. } = &mut self.f().control[i] {
                        entries.push(j);
                    }
                    self.set_depth(depth - u32::from(keeps));
                    return Ok(());
                }
                Control::Loop { labels, is_loop, .. } => {
                    let Exit::Jump(label, is_continue) = &exit else { continue };
                    let hit = match label {
                        Some(l) => labels.contains(l) && (!is_continue || *is_loop),
                        None => *is_loop || !is_continue && labels.iter().any(|l| &**l == "%switch"),
                    };
                    if !hit {
                        continue;
                    }
                    // The inner loop of a `for … of` only serves `continue`.
                    if !is_continue && i > 0 && self.is_inner_loop(i) {
                        continue;
                    }
                    let is_continue = *is_continue;
                    let j = self.jump(Op::Jump(0));
                    if let Control::Loop { breaks, continues, .. } = &mut self.f().control[i] {
                        if is_continue { continues.push(j) } else { breaks.push(j) }
                    }
                    self.set_depth(depth);
                    return Ok(());
                }
            }
        }
        if !keeps {
            return self.fail(pos, "nothing to leave here");
        }
        self.emit(Op::Return);
        self.set_depth(depth.saturating_sub(1));
        Ok(())
    }

    fn is_inner_loop(&mut self, i: usize) -> bool {
        let c = &self.f().control;
        i >= 2
            && matches!(c[i - 1], Control::Iterator { .. } | Control::Value)
            && matches!((&c[i], &c[i - 2]), (Control::Loop { depth: a, .. }, Control::Loop { depth: b, is_loop: true, .. })
                if *a > *b)
    }

    // ---- Patterns ----

    /// Puts the value on the stack into the variables or properties of `p`.
    fn bind(&mut self, p: &Pattern, how: Bind) -> Result<()> {
        match p {
            Pattern::Name(n, pos) => match how {
                Bind::Assign => self.set_variable(n, *pos),
                Bind::Declare(k) => self.init_variable(n, k, *pos),
            },
            Pattern::Member(e) => {
                let Expr::Member { object, key, pos, .. } = e else {
                    self.expr(e)?;
                    self.emit(Op::ThrowReference);
                    self.emit(Op::Pop);
                    self.emit(Op::Pop);
                    return Ok(());
                };
                self.member_base(object, key)?;
                self.store_under(object, key, *pos)?;
                self.emit(Op::Pop);
            }
            Pattern::Object(props, rest) => {
                self.emit(Op::RequireObject);
                let count = props.len() as u32;
                for (key, e) in props {
                    // With a rest, the keys stay below the object for later.
                    self.emit(Op::Dup);
                    let base;
                    match (key, rest) {
                        (Key::Named(n), None) => {
                            base = self.target_base(&e.target, how)?;
                            let n = self.name(n);
                            self.emit(Op::GetProp(n));
                        }
                        _ => {
                            self.key(key)?;
                            if rest.is_some() {
                                // object object key → key object value
                                self.emit(Op::ToKey);
                                self.emit(Op::Dup);
                                self.emit(Op::Rot4);
                            } else if matches!(key, Key::Computed(_))
                                && (matches!(e.target, Pattern::Member(_))
                                    || matches!(&e.target, Pattern::Name(n, _) if !self.withs_around(n).is_empty()))
                            {
                                self.emit(Op::ToKey);
                            }
                            base = self.target_base(&e.target, how)?;
                            self.emit(Op::GetIndex);
                        }
                    }
                    self.element_at(e, how, base)?;
                }
                match rest {
                    Some(r) => {
                        // key… object → object key…
                        self.emit(Op::NewArray(count + 1));
                        self.emit(Op::CopyRest);
                        self.bind(r, how)?;
                    }
                    None => self.emit(Op::Pop),
                }
            }
            Pattern::Array(items, rest) => {
                if rest.is_none() && self.is_unseen(items, how) {
                    // The shorter way first.
                    let depth = self.depth();
                    let other = self.jump(Op::TakeItems(items.len() as u16, 0));
                    self.bind_each(items, how)?;
                    let end = self.jump(Op::Jump(0));
                    self.land(other);
                    self.set_depth(depth);
                    self.iterate_into(items, None, how)?;
                    self.land(end);
                    return Ok(());
                }
                self.iterate_into(items, rest.as_deref(), how)?;
            }
        }
        Ok(())
    }

    /// Whether nothing notices when these get their values one after the
    /// other, and not while a list is looped over.
    fn is_unseen(&mut self, items: &[Option<Element>], how: Bind) -> bool {
        let is_simple = |e: &Expr| matches!(e, Expr::Num(..) | Expr::Str(..));
        self.withs == 0
            && (1..=8).contains(&items.len())
            && items.iter().flatten().all(|e| {
                matches!(&e.target, Pattern::Name(n, _)
                    if matches!(how, Bind::Declare(VarKind::Let | VarKind::Const))
                        || !matches!(self.lookup(n), Place::Global))
                    && e.default.as_ref().is_none_or(is_simple)
            })
    }

    /// Takes the values from the stack, the first one from the top.
    fn bind_each(&mut self, items: &[Option<Element>], how: Bind) -> Result<()> {
        for i in items {
            match i {
                Some(e) => self.element(e, how)?,
                None => self.emit(Op::Pop),
            }
        }
        Ok(())
    }

    /// `[a, b] = [c, d]` needs no list.
    fn bind_list(&mut self, target: &Pattern, value: &Expr, how: Bind) -> Result<bool> {
        let (Pattern::Array(items, None), Expr::Array(values)) = (target, value) else { return Ok(false) };
        let fits = |e: &Option<Element>| {
            matches!(e, Some(Element { target: Pattern::Name(..) | Pattern::Member(_), default: None }))
        };
        let is_plain = |e: &Option<Expr>| matches!(e, Some(e) if !matches!(e, Expr::Spread(_)));
        let n = items.len();
        if self.withs > 0
            || n != values.len()
            || !(1..=8).contains(&n)
            || !items.iter().all(fits)
            || !values.iter().all(is_plain)
        {
            return Ok(false);
        }
        values.iter().flatten().try_for_each(|e| self.expr(e))?;
        let depth = self.depth();
        let other = self.jump(Op::UnlessPlain(0));
        self.emit(Op::Reverse(n as u32));
        self.bind_each(items, how)?;
        let end = self.jump(Op::Jump(0));
        self.land(other);
        self.set_depth(depth);
        self.emit(Op::NewArray(n as u32));
        self.iterate_into(items, None, how)?;
        self.land(end);
        Ok(true)
    }

    /// Loops over what is on top, and closes it at the end.
    fn iterate_into(&mut self, items: &[Option<Element>], rest: Option<&Pattern>, how: Bind) -> Result<()> {
        {
            {
                self.emit(Op::Iterate);
                let depth = self.depth();
                let start = self.here();
                self.push_control(Control::Iterator { is_async: false });
                for i in items {
                    let base = match i {
                        Some(e) => self.target_base(&e.target, how)?,
                        None => None,
                    };
                    self.emit(Op::IterStep);
                    match i {
                        Some(e) => self.element_at(e, how, base)?,
                        None => self.emit(Op::Pop),
                    }
                }
                if let Some(r) = rest {
                    let base = self.target_base(r, how)?;
                    self.emit(Op::IterRest);
                    match base {
                        Some(b) => self.store_to(r, b)?,
                        None => self.bind(r, how)?,
                    }
                }
                self.f().control.pop();
                let end = self.here();
                self.emit(Op::IterClose);
                let skip = self.jump(Op::Jump(0));
                self.set_depth(depth + 1);
                self.add_handler(start, end, depth);
                self.emit(Op::IterCloseQuiet);
                self.emit(Op::Throw);
                self.land(skip);
                self.set_depth(depth - 2);
            }
        }
        Ok(())
    }

    /// Finds the object and the name of a property that gets a value soon, and
    /// keeps them in hidden variables.
    fn target_base(&mut self, p: &Pattern, how: Bind) -> Result<Option<u32>> {
        if let Pattern::Name(n, _) = p
            && !matches!(how, Bind::Declare(k) if k.is_lexical())
            && self.resolve(n)
        {
            let slot = self.slot("%base");
            self.emit(Op::SetLocal(slot));
            return Ok(Some(slot));
        }
        let Pattern::Member(Expr::Member { object, key, .. }) = p else { return Ok(None) };
        self.member_base(object, key)?;
        let size = base_size(object, key);
        let first = self.slot("%base");
        for _ in 1..size {
            self.slot("%base");
        }
        (first..first + size).rev().for_each(|s| self.emit(Op::SetLocal(s)));
        Ok(Some(first))
    }

    /// `v →`, into what `target_base` has found.
    fn store_to(&mut self, p: &Pattern, base: u32) -> Result<()> {
        if let Pattern::Name(n, pos) = p {
            self.emit(Op::GetLocal(base));
            self.emit(Op::Swap);
            self.set_resolved(n, *pos);
            return Ok(());
        }
        let Pattern::Member(Expr::Member { object, key, pos, .. }) = p else { return Ok(()) };
        let size = base_size(object, key);
        (base..base + size).for_each(|s| self.emit(Op::GetLocal(s)));
        self.store_under(object, key, *pos)?;
        self.emit(Op::Pop);
        Ok(())
    }

    fn element(&mut self, e: &Element, how: Bind) -> Result<()> {
        self.element_at(e, how, None)
    }

    /// Like `bind`, with a value for `undefined`.
    fn element_at(&mut self, e: &Element, how: Bind, base: Option<u32>) -> Result<()> {
        if let Some(d) = &e.default {
            let skip = self.jump(Op::JumpIfDefined(0));
            match &e.target {
                Pattern::Name(n, _) => self.named(d, n)?,
                _ => self.expr(d)?,
            }
            self.land(skip);
        }
        match base {
            Some(b) => self.store_to(&e.target, b),
            None => self.bind(&e.target, how),
        }
    }

    /// Loads what is needed to reach a property besides its fixed name.
    fn member_base(&mut self, object: &Expr, key: &Key) -> Result<()> {
        if matches!(object, Expr::Super) {
            self.special(Special::This);
            self.special(Special::Home);
            self.key(key)?;
            self.emit(Op::SuperBase);
            return Ok(());
        }
        self.expr(object)?;
        match key {
            Key::Named(_) => Ok(()),
            k => self.key(k),
        }
    }

    /// `base v → v`, storing the value in the property.
    fn store(&mut self, object: &Expr, key: &Key, pos: u32) {
        self.at(pos);
        let op = match key {
            _ if matches!(object, Expr::Super) => Op::SetSuper,
            Key::Private(_) => Op::SetPrivate,
            Key::Named(n) => Op::SetProp(self.name(n)),
            _ => Op::SetIndex,
        };
        self.emit(op);
    }

    /// `v base → v`
    fn store_under(&mut self, object: &Expr, key: &Key, pos: u32) -> Result<()> {
        // Bring the value to the top.
        match base_size(object, key) {
            1 => self.emit(Op::Swap),
            2 => {
                self.emit(Op::Rot3);
                self.emit(Op::Rot3);
            }
            _ => {
                self.emit(Op::Rot4);
                self.emit(Op::Rot4);
                self.emit(Op::Rot4);
            }
        }
        self.store(object, key, pos);
        Ok(())
    }

    /// `base → v`
    fn load(&mut self, object: &Expr, key: &Key, pos: u32) {
        self.at(pos);
        let op = match key {
            _ if matches!(object, Expr::Super) => Op::GetSuper,
            Key::Private(_) => Op::GetPrivate,
            Key::Named(n) => Op::GetProp(self.name(n)),
            _ => Op::GetIndex,
        };
        self.emit(op);
    }

    fn key(&mut self, key: &Key) -> Result<()> {
        match key {
            Key::Named(n) => self.string(n),
            Key::Units(u) => self.units(u),
            Key::Num(n) => self.constant(Const::Num(*n)),
            Key::Computed(e) => self.expr(e)?,
            Key::Private(n) => self.private(n)?,
        }
        Ok(())
    }

    fn private(&mut self, n: &Name) -> Result<()> {
        let name: Name = format!("#{n}").into();
        if matches!(self.lookup(&name), Place::Global) {
            return self.fail(0, format!("#{n} is not defined in this class"));
        }
        self.get_variable(&name, 0);
        Ok(())
    }

    // ---- Expressions ----

    /// Compiles `e`; an anonymous function or class gets the name `n`.
    fn named(&mut self, e: &Expr, n: &Name) -> Result<()> {
        match e {
            Expr::Function(f) if f.name.is_none() => self.function(f, Some(n)),
            Expr::Class(c) if c.name.is_none() => self.class(c, Some(n)),
            e => self.expr(e),
        }
    }

    /// Nobody needs the value.
    fn effect_only(&mut self, e: &Expr) -> Result<()> {
        let e = bare(e);
        match e {
            Expr::Update { target, delta, pos, .. } => self.update(true, *delta, target, *pos, false),
            Expr::Assign(AssignOp::Plain, target, value, _) => {
                if let Pattern::Name(n, _) = &**target
                    && self.withs_around(n).is_empty()
                {
                    self.named(value, n)?;
                    return self.bind(target, Bind::Assign);
                }
                if self.bind_list(target, value, Bind::Assign)? {
                    return Ok(());
                }
                self.expr(e)?;
                self.emit(Op::Pop);
                Ok(())
            }
            e => {
                self.expr(e)?;
                self.emit(Op::Pop);
                Ok(())
            }
        }
    }

    fn expr(&mut self, e: &Expr) -> Result<()> {
        match e {
            Expr::Paren(e) => self.expr(e)?,
            Expr::Undefined => self.emit(Op::Undefined),
            Expr::Null => self.emit(Op::Null),
            Expr::Bool(b) => self.emit(if *b { Op::True } else { Op::False }),
            Expr::Num(n) => self.constant(Const::Num(*n)),
            Expr::Str(u) => self.units(u),
            Expr::BigInt(n) => self.constant(Const::BigInt(n.clone())),
            Expr::Regex(body, flags) => {
                let r = &mut self.f().code.regexes;
                r.push((body.clone(), flags.clone()));
                let i = r.len() as u32 - 1;
                self.emit(Op::Regex(i));
            }
            Expr::This => self.special(Special::This),
            Expr::NewTarget => self.special(Special::NewTarget),
            Expr::ImportMeta => self.emit(Op::ImportMeta),
            Expr::Super | Expr::Spread(_) | Expr::ArrowParams(_) => return self.fail(0, "unexpected expression"),
            Expr::Ident(n, pos) => self.get_variable(n, *pos),
            Expr::Template(quasis, values) => {
                let mut count = 0;
                for (i, q) in quasis.iter().enumerate() {
                    if let Some(u) = q.0.as_ref().filter(|u| !u.is_empty()) {
                        self.units(u);
                        count += 1;
                    }
                    if let Some(v) = values.get(i) {
                        self.expr(v)?;
                        count += 1;
                    }
                }
                self.emit(Op::Concat(count));
            }
            Expr::Tagged(tag, quasis, values) => {
                self.callee(tag, &mut Vec::new())?;
                let t = &mut self.f().code.templates;
                t.push(quasis.clone());
                let i = t.len() as u32 - 1;
                self.emit(Op::Template(i));
                values.iter().try_for_each(|v| self.expr(v))?;
                self.emit(Op::Call(values.len() as u32 + 1));
            }
            Expr::Array(items) => self.array(items)?,
            Expr::Object(props) => self.object(props)?,
            Expr::Function(f) => self.function(f, None)?,
            Expr::Class(c) => self.class(c, None)?,
            Expr::Unary(op, e) => self.unary_expr(*op, e)?,
            Expr::Update { prefix, delta, target, pos } => self.update(*prefix, *delta, target, *pos, true)?,
            Expr::Binary(op, a, b, pos) => {
                self.expr(a)?;
                self.expr(b)?;
                self.at(*pos);
                self.emit(binary(*op));
            }
            Expr::Logical(op, a, b) => {
                self.expr(a)?;
                let skip = self.logical_jump(*op);
                self.expr(b)?;
                self.land(skip);
            }
            Expr::Assign(op, target, value, pos) => self.assign(*op, target, value, *pos)?,
            Expr::Cond(test, a, b) => {
                let no = self.condition(test)?;
                let depth = self.depth();
                self.expr(a)?;
                let end = self.jump(Op::Jump(0));
                no.iter().for_each(|j| self.land(*j));
                self.set_depth(depth);
                self.expr(b)?;
                self.land(end);
            }
            Expr::Call { .. } | Expr::Member { .. } => self.chain_part(e, &mut Vec::new())?,
            Expr::Chain(e) => self.chain(e, false)?,
            Expr::Eval(e) => self.direct_eval(e)?,
            Expr::New(callee, args, pos) => {
                self.expr(callee)?;
                if self.spread_args(args)? {
                    self.at(*pos);
                    self.emit(Op::NewSpread);
                } else {
                    self.at(*pos);
                    self.emit(Op::New(args.len() as u32));
                }
            }
            Expr::PrivateIn(n, e) => {
                self.expr(e)?;
                self.private(n)?;
                self.emit(Op::HasPrivate);
            }
            Expr::Sequence(all) => {
                for (i, e) in all.iter().enumerate() {
                    if i + 1 < all.len() { self.effect_only(e)? } else { self.expr(e)? }
                }
            }
            Expr::Yield(v, delegate) => self.yield_expr(v.as_deref(), *delegate)?,
            Expr::Await(e) => {
                self.expr(e)?;
                self.emit(Op::Await);
            }
            Expr::Import(e, options) => {
                self.expr(e)?;
                match options {
                    Some(o) => self.expr(o)?,
                    None => self.emit(Op::Undefined),
                }
                self.emit(Op::Import);
            }
        }
        Ok(())
    }

    fn logical_jump(&mut self, op: Logical) -> usize {
        self.jump(match op {
            Logical::And => Op::AndJump(0),
            Logical::Or => Op::OrJump(0),
            Logical::Nullish => Op::NullishJump(0),
        })
    }

    fn unary_expr(&mut self, op: Unary, e: &Expr) -> Result<()> {
        match (op, bare(e)) {
            (Unary::Typeof, Expr::Ident(n, _)) if matches!(self.lookup(n), Place::Global) => {
                let withs = self.withs_around(n);
                let mut hit = |s: &mut Self| {
                    let i = s.name(n);
                    s.emit(Op::GetWith(i));
                };
                self.through_withs(&withs, n, &mut hit, &mut |s| {
                    let i = s.name(n);
                    s.emit(Op::GetGlobalOrUndefined(i));
                });
                self.emit(Op::Typeof);
            }
            (Unary::Void, e) => {
                self.effect_only(e)?;
                self.emit(Op::Undefined);
            }
            (Unary::Delete, Expr::Chain(c)) => self.chain(c, true)?,
            (Unary::Delete, Expr::Member { object, key, pos, .. }) => {
                if matches!(key, Key::Private(_)) {
                    return self.fail(*pos, "this cannot be deleted");
                }
                if matches!(**object, Expr::Super) {
                    self.special(Special::This);
                    if let Key::Computed(e) = key {
                        self.effect_only(e)?;
                    }
                    self.emit(Op::ThrowReference);
                    return Ok(());
                }
                self.expr(object)?;
                self.key(key)?;
                self.at(*pos);
                self.emit(Op::Delete);
            }
            (Unary::Delete, e) => {
                // Everything else is gone anyway.
                let Expr::Ident(n, _) = e else {
                    self.effect_only(e)?;
                    self.emit(Op::True);
                    return Ok(());
                };
                let withs = self.withs_around(n);
                let mut hit = |s: &mut Self| {
                    s.string(n);
                    s.emit(Op::Delete);
                };
                self.through_withs(&withs, n, &mut hit, &mut |s| {
                    // Variables stay.
                    if !matches!(s.lookup(n), Place::Global) {
                        return s.emit(Op::False);
                    }
                    let n = s.name(n);
                    s.emit(Op::DeleteGlobal(n));
                });
            }
            (op, e) => {
                self.expr(e)?;
                self.emit(unary(op));
            }
        }
        Ok(())
    }

    fn update(&mut self, prefix: bool, delta: f64, target: &Pattern, pos: u32, needed: bool) -> Result<()> {
        let step = Op::Step(delta as i8);
        match target {
            Pattern::Name(n, at) if self.resolve(n) => {
                self.get_resolved(n, *at);
                self.emit(Op::ToNumeric);
                if needed && !prefix {
                    self.emit(Op::Dup);
                    self.emit(Op::Rot3);
                }
                self.emit(step);
                if needed && prefix {
                    self.emit(Op::Dup);
                    self.emit(Op::Rot3);
                }
                self.set_resolved(n, *at);
            }
            Pattern::Name(n, at) => {
                self.get_variable(n, *at);
                self.emit(Op::ToNumeric);
                if needed && !prefix {
                    self.emit(Op::Dup);
                }
                self.emit(step);
                if needed && prefix {
                    self.emit(Op::Dup);
                }
                self.set_variable(n, *at);
            }
            Pattern::Member(Expr::Member { object, key, .. }) => {
                self.member_base(object, key)?;
                let size = self.duplicate_base(object, key);
                self.load(object, key, pos);
                self.emit(Op::ToNumeric);
                if needed && !prefix {
                    // base old → old base old
                    self.emit(Op::Dup);
                    match size {
                        1 => self.emit(Op::Rot3),
                        2 => self.emit(Op::Rot4),
                        _ => {
                            let slot = self.slot("%old");
                            self.emit(Op::SetLocal(slot));
                            self.emit(step);
                            self.store(object, key, pos);
                            self.emit(Op::Pop);
                            self.emit(Op::GetLocal(slot));
                            return Ok(());
                        }
                    }
                }
                self.emit(step);
                self.store(object, key, pos);
                if !needed || !prefix {
                    self.emit(Op::Pop);
                }
            }
            Pattern::Member(e) => {
                self.expr(e)?;
                self.emit(Op::ThrowReference);
                if !needed {
                    self.emit(Op::Pop);
                }
            }
            _ => return self.fail(pos, "this cannot be assigned"),
        }
        Ok(())
    }

    /// Copies what `member_base` loaded. Returns how many values that are.
    fn duplicate_base(&mut self, object: &Expr, key: &Key) -> u32 {
        match (object, key) {
            (Expr::Super, _) => {
                // this base key → this base key this base key
                self.emit(Op::ToKey);
                let (base, key) = (self.slot("%base"), self.slot("%key"));
                self.emit(Op::SetLocal(key));
                self.emit(Op::Dup);
                self.emit(Op::SetLocal(base));
                self.emit(Op::GetLocal(key));
                self.special(Special::This);
                self.emit(Op::GetLocal(base));
                self.emit(Op::GetLocal(key));
                3
            }
            (_, Key::Named(_)) => {
                self.emit(Op::Dup);
                1
            }
            _ => {
                if matches!(key, Key::Computed(_)) {
                    self.emit(Op::BaseKey);
                }
                self.emit(Op::Dup2);
                2
            }
        }
    }

    fn assign(&mut self, op: AssignOp, target: &Pattern, value: &Expr, pos: u32) -> Result<()> {
        match (op, target) {
            (op, Pattern::Name(n, at)) if self.resolve(n) => {
                let mut skip = None;
                match op {
                    AssignOp::Plain => self.named(value, n)?,
                    AssignOp::Binary(b) => {
                        self.get_resolved(n, *at);
                        self.expr(value)?;
                        self.at(pos);
                        self.emit(binary(b));
                    }
                    AssignOp::Logical(l) => {
                        self.get_resolved(n, *at);
                        skip = Some(self.logical_jump(l));
                        self.named(value, n)?;
                    }
                }
                self.emit(Op::Dup);
                self.emit(Op::Rot3);
                self.set_resolved(n, *at);
                if let Some(skip) = skip {
                    let depth = self.depth();
                    let end = self.jump(Op::Jump(0));
                    self.land(skip);
                    self.set_depth(depth + 1);
                    self.emit(Op::Nip);
                    self.land(end);
                }
                Ok(())
            }
            (AssignOp::Plain, Pattern::Name(n, _)) => {
                self.named(value, n)?;
                self.emit(Op::Dup);
                self.bind(target, Bind::Assign)
            }
            (AssignOp::Plain, Pattern::Member(Expr::Member { object, key, pos, .. })) => {
                self.member_base(object, key)?;
                self.expr(value)?;
                self.store(object, key, *pos);
                Ok(())
            }
            (AssignOp::Plain, Pattern::Array(..) | Pattern::Object(..)) => {
                self.expr(value)?;
                self.emit(Op::Dup);
                self.bind(target, Bind::Assign)
            }
            (AssignOp::Binary(b), Pattern::Name(n, at)) => {
                self.get_variable(n, *at);
                self.expr(value)?;
                self.at(pos);
                self.emit(binary(b));
                self.emit(Op::Dup);
                self.set_variable(n, *at);
                Ok(())
            }
            (AssignOp::Binary(b), Pattern::Member(Expr::Member { object, key, pos: at, .. })) => {
                self.member_base(object, key)?;
                self.duplicate_base(object, key);
                self.load(object, key, *at);
                self.expr(value)?;
                self.at(pos);
                self.emit(binary(b));
                self.store(object, key, *at);
                Ok(())
            }
            (AssignOp::Logical(l), Pattern::Name(n, at)) => {
                self.get_variable(n, *at);
                let skip = self.logical_jump(l);
                self.named(value, n)?;
                self.emit(Op::Dup);
                self.set_variable(n, *at);
                self.land(skip);
                Ok(())
            }
            (AssignOp::Logical(l), Pattern::Member(Expr::Member { object, key, pos: at, .. })) => {
                self.member_base(object, key)?;
                let size = self.duplicate_base(object, key);
                self.load(object, key, *at);
                let skip = self.logical_jump(l);
                let depth = self.depth();
                self.expr(value)?;
                self.store(object, key, *at);
                let end = self.jump(Op::Jump(0));
                self.land(skip);
                // base v → v
                self.set_depth(depth + 1);
                (0..size).for_each(|_| self.emit(Op::Nip));
                self.land(end);
                Ok(())
            }
            (_, Pattern::Member(e)) => {
                self.expr(e)?;
                self.emit(Op::ThrowReference);
                Ok(())
            }
            _ => self.fail(pos, "this cannot be assigned"),
        }
    }

    // ---- Calls and members ----

    /// An expression with `?.` in it. All of it is skipped when one of them
    /// meets nothing.
    fn chain(&mut self, e: &Expr, delete: bool) -> Result<()> {
        let mut skips = Vec::new();
        let depth = self.depth();
        match e {
            Expr::Member { object, key, optional, pos } if delete => {
                self.chain_part(object, &mut skips)?;
                if *optional {
                    skips.push(self.jump(Op::JumpIfNullish(0)));
                }
                self.key(key)?;
                self.at(*pos);
                self.emit(Op::Delete);
            }
            e => self.chain_part(e, &mut skips)?,
        }
        let end = self.jump(Op::Jump(0));
        skips.into_iter().for_each(|s| self.land(s));
        self.set_depth(depth);
        self.emit(if delete { Op::True } else { Op::Undefined });
        self.land(end);
        Ok(())
    }

    fn chain_part(&mut self, e: &Expr, skips: &mut Vec<usize>) -> Result<()> {
        match e {
            Expr::Member { object, key, optional: false, pos }
                if !matches!(key, Key::Private(_)) && self.is_arguments(object) =>
            {
                // Reading from it changes nothing.
                let from = self.here();
                self.quiet_arguments();
                if !matches!(key, Key::Named(_)) {
                    self.key(key)?;
                }
                self.load(object, key, *pos);
                let is_length = matches!(key, Key::Named(n) if &**n == "length");
                if is_length || !matches!(key, Key::Named(_)) {
                    let to = self.here() - 1;
                    self.f().peeks.push((from, to, is_length));
                }
                Ok(())
            }
            Expr::Paren(e) if !matches!(**e, Expr::Chain(_)) => self.chain_part(e, skips),
            Expr::Member { object, key, optional, pos } => {
                if matches!(**object, Expr::Super) {
                    self.member_base(object, key)?;
                } else {
                    self.chain_part(object, skips)?;
                    if *optional {
                        skips.push(self.jump(Op::JumpIfNullish(0)));
                    }
                    if !matches!(key, Key::Named(_)) {
                        self.key(key)?;
                    }
                }
                self.load(object, key, *pos);
                Ok(())
            }
            Expr::Call { callee, args, optional, pos } => {
                if matches!(**callee, Expr::Super) {
                    return self.super_call(args, *pos);
                }
                self.callee(callee, skips)?;
                if *optional {
                    skips.push(self.jump(Op::JumpIfNoFunction(0)));
                }
                let applies = matches!(bare(callee), Expr::Member { key: Key::Named(n), .. } if &**n == "apply");
                let spread = self.load_args(args, applies)?;
                self.at(*pos);
                self.emit(if spread { Op::CallSpread } else { Op::Call(args.len() as u32) });
                Ok(())
            }
            e => self.expr(e),
        }
    }

    fn is_arguments(&self, e: &Expr) -> bool {
        matches!(bare(e), Expr::Ident(n, _) if &**n == "arguments") && self.withs == 0
    }

    /// Loads `arguments` for somebody who will not change it.
    fn quiet_arguments(&mut self) {
        let shared: Vec<bool> = self.functions.iter().map(|f| f.shares_arguments).collect();
        self.get_plain(&"arguments".into(), 0);
        self.functions.iter_mut().zip(shared).for_each(|(f, s)| f.shares_arguments = s);
    }

    /// Loads a function and the `this` it is called with.
    fn callee(&mut self, e: &Expr, skips: &mut Vec<usize>) -> Result<()> {
        let e = bare(e);
        let Expr::Member { object, key, optional, pos } = e else {
            match e {
                // `(a?.b)()` still calls with `a`.
                Expr::Chain(inner) if matches!(**inner, Expr::Member { .. }) => {
                    let mut own = Vec::new();
                    let depth = self.depth();
                    self.callee(inner, &mut own)?;
                    let end = self.jump(Op::Jump(0));
                    own.into_iter().for_each(|s| self.land(s));
                    self.set_depth(depth);
                    self.emit(Op::Undefined);
                    self.emit(Op::Undefined);
                    self.land(end);
                }
                Expr::Ident(n, pos) if self.withs > 0 => {
                    let withs = self.withs_around(n);
                    let (mut found, mut i) = (withs.iter(), 0);
                    let mut hit = |s: &mut Self| {
                        i = s.name(n);
                        // The object with the variables of `eval` is a secret.
                        if found.next().is_some_and(|w| w.starts_with("%vars")) {
                            s.emit(Op::GetProp(i));
                            s.emit(Op::Undefined);
                        } else {
                            s.emit(Op::Dup);
                            s.emit(Op::GetWith(i));
                            s.emit(Op::Swap);
                        }
                    };
                    self.through_withs(&withs, n, &mut hit, &mut |s| {
                        s.get_plain(n, *pos);
                        s.emit(Op::Undefined);
                    });
                }
                e => {
                    self.chain_part(e, skips)?;
                    self.emit(Op::Undefined);
                }
            }
            return Ok(());
        };
        if matches!(**object, Expr::Super) {
            self.member_base(object, key)?;
            self.load(object, key, *pos);
            self.special(Special::This);
            return Ok(());
        }
        self.chain_part(object, skips)?;
        if *optional {
            skips.push(self.jump(Op::JumpIfNullish(0)));
        }
        match key {
            Key::Named(n) => {
                self.at(*pos);
                let n = self.name(n);
                self.emit(Op::GetMethod(n));
            }
            Key::Private(_) => {
                self.emit(Op::Dup);
                self.key(key)?;
                self.at(*pos);
                self.emit(Op::GetPrivate);
                self.emit(Op::Swap);
            }
            k => {
                self.key(k)?;
                self.at(*pos);
                self.emit(Op::GetIndexMethod);
            }
        }
        Ok(())
    }

    /// Loads arguments; with `...` as one array, which the result tells.
    fn spread_args(&mut self, args: &[Expr]) -> Result<bool> {
        self.load_args(args, false)
    }

    fn load_args(&mut self, args: &[Expr], applies: bool) -> Result<bool> {
        if !args.iter().any(|a| matches!(a, Expr::Spread(_))) {
            for a in args {
                // `f.apply(this, arguments)`
                if applies && self.is_arguments(a) { self.quiet_arguments() } else { self.expr(a)? }
            }
            return Ok(false);
        }
        if let [Expr::Spread(e)] = args {
            self.expr(e)?;
            if !matches!(&**e, Expr::Ident(n, _) if &**n == OWN_ARGS) {
                self.emit(Op::ToList);
            }
            return Ok(true);
        }
        self.emit(Op::NewArray(0));
        for a in args {
            match a {
                Expr::Spread(e) => {
                    self.expr(e)?;
                    self.emit(Op::AppendAll);
                }
                e => {
                    self.expr(e)?;
                    self.emit(Op::Append);
                }
            }
        }
        Ok(true)
    }

    fn direct_eval(&mut self, e: &DirectEval) -> Result<()> {
        self.callee(&Expr::Ident("eval".into(), e.pos), &mut Vec::new())?;
        let count = if self.spread_args(&e.args)? { u32::MAX } else { e.args.len() as u32 };
        self.scope_closure(e.around);
        self.at(e.pos);
        self.emit(Op::DirectEval(count));
        Ok(())
    }

    /// A function that is never called, but takes along every variable that
    /// is visible here.
    fn scope_closure(&mut self, around: Around) {
        let own = [Special::This, Special::Function, Special::NewTarget, Special::Home];
        let all = own.into_iter().chain((!around.field).then_some(Special::Arguments));
        for s in all {
            self.find(self.functions.len() - 1, &special_name(s).into(), true);
        }
        self.share_arguments();
        self.functions.iter_mut().for_each(|f| f.writes_params = true);
        let last = self.functions.len() - 1;
        let in_params = self.functions[last].in_params;
        let mut seen = HashSet::default();
        let mut found: Vec<(usize, usize, Vec<Name>)> = Vec::new();
        for (f, function) in self.functions.iter().enumerate().rev() {
            for (i, s) in function.scopes.iter().enumerate().rev() {
                let mut names: Vec<Name> = s.names.keys().filter(|n| seen.insert((*n).clone())).cloned().collect();
                names.sort();
                found.push((f, i, names));
            }
        }
        found.reverse();
        let strict = self.f().code.strict;
        let mut code = new_code("".into(), FunctionKind::Arrow, strict, self.source.clone(), (0, 0));
        let mut scope = EvalScope { around, strict, in_params, ..EvalScope::default() };
        for (f, i, names) in found {
            let mut level = Level::default();
            for n in names {
                let (capture, kind, ready) = match self.find(last, &n, true) {
                    Place::Global => continue,
                    Place::Local(s, b) => (Capture::Local(s), b.kind, b.ready),
                    Place::Up(i, kind, ready) => (Capture::Up(i), kind, ready),
                };
                level.names.push((n.clone(), code.captures.len() as u32, kind, ready));
                code.captures.push(capture);
                code.capture_names.push(n);
            }
            let s = &self.functions[f].scopes[i];
            (level.with, level.is_catch, level.is_function) = (s.with.clone(), s.is_catch, s.is_function);
            if in_params && f == last {
                // What is new here belongs outside of the parameters.
                level.is_function = i == 0;
            }
            scope.levels.push(level);
        }
        code.scope = Some(Box::new(scope));
        self.closure(code.finished());
    }

    fn super_call(&mut self, args: &[Expr], pos: u32) -> Result<()> {
        self.special(Special::Function);
        self.special(Special::NewTarget);
        let spread = self.spread_args(args)?;
        self.at(pos);
        self.emit(if spread { Op::SuperCallSpread } else { Op::SuperCall(args.len() as u32) });
        self.emit(Op::Dup);
        match self.lookup(&special_name(Special::This).into()) {
            Place::Local(s, _) => self.emit(Op::BindThisLocal(s)),
            Place::Up(i, ..) => self.emit(Op::BindThisUp(i)),
            Place::Global => return self.fail(pos, "super outside of a class"),
        }
        if self.has_fields.last() != Some(&false) {
            self.special(Special::Function);
            self.emit(Op::InitFields);
            self.emit(Op::Pop);
        }
        Ok(())
    }

    fn array(&mut self, items: &[Option<Expr>]) -> Result<()> {
        let simple = items.iter().take_while(|i| matches!(i, Some(e) if !matches!(e, Expr::Spread(_)))).count();
        // Long lists are built in parts, or the stack would grow with them.
        let first = simple.min(256);
        items[..first].iter().flatten().try_for_each(|e| self.expr(e))?;
        self.emit(Op::NewArray(first as u32));
        for i in &items[first..] {
            match i {
                None => self.emit(Op::AppendHole),
                Some(Expr::Spread(e)) => {
                    self.expr(e)?;
                    self.emit(Op::AppendAll);
                }
                Some(e) => {
                    self.expr(e)?;
                    self.emit(Op::Append);
                }
            }
        }
        Ok(())
    }

    fn object(&mut self, props: &[Prop]) -> Result<()> {
        let is_plain = |p: &Prop| match p {
            Prop::Init(Key::Named(n), _) => &**n != "__proto__",
            Prop::Shorthand(_) => true,
            _ => false,
        };
        if (1..=64).contains(&props.len()) && props.iter().all(is_plain) {
            // Nobody sees the object before it is complete.
            for p in props {
                match p {
                    Prop::Init(Key::Named(n), v) => self.named(v, n)?,
                    Prop::Shorthand(n) => self.get_variable(n, 0),
                    _ => {}
                }
            }
            let first = self.f().code.names.len() as u32;
            for p in props {
                if let Prop::Init(Key::Named(n), _) | Prop::Shorthand(n) = p {
                    self.name(n);
                }
            }
            self.emit(Op::MakeObject(props.len() as u16, first));
            return Ok(());
        }
        self.emit(Op::NewObject(props.len().min(64) as u32));
        for p in props {
            match p {
                Prop::Init(Key::Named(n), v) if &**n == "__proto__" => {
                    self.expr(v)?;
                    self.emit(Op::SetProto);
                }
                Prop::Init(Key::Named(n), v) => {
                    self.named(v, n)?;
                    let n = self.name(n);
                    self.emit(Op::DefineProp(n));
                }
                Prop::Init(k, v) => {
                    self.key(k)?;
                    self.emit(Op::ToKey);
                    self.expr(v)?;
                    if is_anonymous(v) {
                        self.emit(Op::NameFunction(METHOD));
                    }
                    self.emit(Op::DefineIndex);
                }
                Prop::Shorthand(n) => {
                    self.get_variable(n, 0);
                    let n = self.name(n);
                    self.emit(Op::DefineProp(n));
                }
                Prop::Spread(e) => {
                    self.expr(e)?;
                    self.emit(Op::CopyProps);
                }
                Prop::Method(k, f) => self.method(k, f, METHOD, true)?,
                Prop::Getter(k, f) => self.method(k, f, GETTER, true)?,
                Prop::Setter(k, f) => self.method(k, f, SETTER, true)?,
                Prop::CoverInit(..) => return self.fail(0, "unexpected ="),
            }
        }
        Ok(())
    }

    /// `o → o`
    fn method(&mut self, k: &Key, f: &Function, kind: u8, enumerable: bool) -> Result<()> {
        self.key(k)?;
        self.emit(Op::ToKey);
        self.function(f, None)?;
        self.emit(Op::NameFunction(kind));
        self.emit(Op::DefineMethod(kind, enumerable));
        Ok(())
    }

    // ---- Functions ----

    fn function(&mut self, f: &Function, name: Option<&Name>) -> Result<()> {
        // The name of an expression is visible inside of it.
        let own = f.name.as_ref().filter(|_| f.kind == FunctionKind::Normal);
        let code = self.function_code(f, name, own)?;
        self.closure(code);
        Ok(())
    }

    /// The name of a declaration belongs to the scope around it, where it may
    /// be given another value.
    fn declared_function(&mut self, f: &Function) -> Result<()> {
        let code = self.function_code(f, None, None)?;
        self.closure(code);
        Ok(())
    }

    fn closure(&mut self, code: Code) {
        let children = &mut self.f().code.children;
        children.push(Arc::new(code));
        let i = children.len() as u32 - 1;
        self.emit(Op::Closure(i));
    }

    fn function_code(&mut self, f: &Function, name: Option<&Name>, own: Option<&Name>) -> Result<Code> {
        let name = f.name.as_ref().or(name).cloned().unwrap_or_else(|| "".into());
        let is_class = f.name.as_ref().is_some_and(|n| n.starts_with(|c: char| c.is_ascii_uppercase()));
        let kind = match f.kind {
            FunctionKind::Normal if self.source.is_platform && !is_class => FunctionKind::Method,
            k => k,
        };
        let mut code = new_code(name, kind, f.strict, self.source.clone(), f.source);
        (code.is_async, code.is_generator) = (f.is_async, f.is_generator);
        code.length = f.params.iter().take_while(|p| p.default.is_none()).count() as u32;
        code.params = f.params.len() as u32;
        if let Some(l) = &f.lazy {
            if self.withs == 0 {
                return Ok(self.skipped(code, l, own));
            }
            // What its names mean is only known here.
            let all = Skipped { lazy_from: u32::MAX, ..Skipped::clone(l) };
            let source = self.source.clone();
            let full = crate::parser::parse_skipped(&source.text(), &all, f.kind, f.strict, f.source.0)?;
            return self.function_code(&full, Some(&code.name), own);
        }
        self.begin(code);
        let names = std::mem::take(&mut self.preset_names);
        let preset = std::mem::take(&mut self.preset);
        let function = self.f();
        function.captures = names.iter().cloned().zip(0..).collect();
        function.capture_info = preset;
        function.code.capture_names = names;
        self.emit(Op::Prologue);
        if self.source.is_platform
            && matches!(self.f().code.kind, FunctionKind::Method | FunctionKind::Getter | FunctionKind::Setter)
        {
            self.emit(Op::Own);
        }
        if f.kind == FunctionKind::Constructor && self.has_fields.last() != Some(&false) {
            self.emit(Op::InitThis);
            self.emit(Op::Pop);
        }
        let mut bound = Vec::new();
        f.params.iter().map(|p| &p.target).chain(&f.rest).for_each(|p| bound_names(p, &mut bound));
        let is_simple =
            f.rest.is_none() && f.params.iter().all(|p| p.default.is_none() && matches!(p.target, Pattern::Name(..)));
        if is_simple && f.kind != FunctionKind::Arrow {
            self.f().own_params = f.params.len() as u32;
        }
        self.f().code.odd_params = !is_simple;
        // Parameters that others use before they have a value.
        let late = if is_simple { Vec::new() } else { late_params(f) };
        // Parameters take the first places.
        for p in &f.params {
            match &p.target {
                Pattern::Name(n, _) if !late.contains(n) => {
                    let slot = self.slot(n);
                    let b = Binding { slot, kind: BindingKind::Var, ready: true };
                    self.f().scopes[1].names.insert(n.clone(), b);
                }
                _ => drop(self.slot("")),
            }
        }
        if f.kind == FunctionKind::DerivedConstructor {
            // `this` is missing until `super()` has returned.
            let this: Name = special_name(Special::This).into();
            let slot = self.slot("this");
            let b = Binding { slot, kind: BindingKind::Let, ready: false };
            self.f().scopes[0].names.insert(this, b);
            self.emit(Op::Declare(slot));
        }
        if let Some(n) = own {
            let slot = self.slot(n);
            let b = Binding { slot, kind: BindingKind::Own, ready: true };
            self.f().scopes[0].names.insert(n.clone(), b);
            self.f().code.specials.push((Special::Function, slot));
        }
        let withs = self.withs;
        if f.evals.0 && !f.strict {
            self.f().scopes[0].with = Some(self.new_scope());
        }
        for n in &bound {
            if late.contains(n) {
                let slot = self.declare(n, BindingKind::Let, f.source.0)?;
                self.emit(Op::Declare(slot));
            } else if !self.f().scopes[1].names.contains_key(n) {
                self.declare(n, BindingKind::Var, f.source.0)?;
            }
        }
        self.f().in_params = true;
        let how = |p: &Pattern| {
            let mut names = Vec::new();
            bound_names(p, &mut names);
            Bind::Declare(if names.iter().any(|n| late.contains(n)) { VarKind::Let } else { VarKind::Var })
        };
        for (i, p) in f.params.iter().enumerate() {
            let is_late = matches!(&p.target, Pattern::Name(n, _) if late.contains(n));
            if p.default.is_none() && matches!(p.target, Pattern::Name(..)) && !is_late {
                continue;
            }
            self.emit(Op::GetLocal(i as u32));
            self.element(p, how(&p.target))?;
        }
        if let Some(r) = &f.rest {
            let slot = self.slot("%rest");
            self.f().code.rest = Some(slot);
            self.emit(Op::GetLocal(slot));
            self.bind(r, how(r))?;
        }
        self.f().in_params = false;
        if f.is_generator {
            if !is_simple {
                self.emit(Op::FindProto);
            }
            self.emit(Op::InitialYield);
        }
        let mut vars = Vec::new();
        var_names(&f.body, &mut vars);
        for s in &f.body {
            if let StmtKind::Function(f) = &unlabeled(s).kind {
                vars.extend(f.name.clone());
            }
        }
        if !is_simple && (f.evals.0 || has_functions(f)) && vars.iter().any(|v| bound.contains(v)) {
            // Functions among the parameters do not see what the body does to
            // a variable of the same name.
            self.f().scopes[1].is_function = false;
            self.f().scopes.push(Scope { is_function: true, ..Scope::default() });
            for v in &vars {
                if !self.f().scopes[2].names.contains_key(v) && bound.contains(v) {
                    self.get_plain(v, 0);
                    let slot = self.declare(v, BindingKind::Var, f.source.0)?;
                    self.emit(Op::SetLocal(slot));
                }
            }
        }
        if f.evals.1 && !f.strict {
            let hidden = self.new_scope();
            if let Some(s) = self.f().scopes.last_mut() {
                s.with = Some(hidden);
            }
        }
        for v in &vars {
            // `var arguments` means the usual object, a parameter itself.
            let usual = &**v == "arguments" && f.kind != FunctionKind::Arrow;
            if usual || self.f().scopes.last().is_some_and(|s| s.names.contains_key(v)) {
                continue;
            }
            self.declare(v, BindingKind::Var, f.source.0)?;
        }
        // Lexical names may hide the name of the function, but not parameters.
        self.declare_lexical(&f.body)?;
        if !f.strict {
            for (n, start) in hoistable(&f.body, &bound) {
                self.f().hoisted.insert(start);
                let usual = &*n == "arguments" && f.kind != FunctionKind::Arrow;
                if !usual && !self.f().scopes.last().is_some_and(|s| s.names.contains_key(&n)) {
                    self.declare(&n, BindingKind::Var, 0)?;
                }
            }
        }
        self.hoist_functions(&f.body, false)?;
        self.statements(&f.body)?;
        self.emit(Op::ReturnUndefined);
        self.withs = withs;
        Ok(self.finish())
    }

    /// An object for the variables that a direct `eval` adds, in a hidden
    /// variable.
    fn new_scope(&mut self) -> Name {
        let hidden: Name = format!("%vars{}", self.withs).into();
        self.withs += 1;
        let slot = self.slot(&hidden);
        let b = Binding { slot, kind: BindingKind::Var, ready: true };
        self.f().scopes[0].names.insert(hidden.clone(), b);
        self.emit(Op::NewScope);
        self.emit(Op::SetLocal(slot));
        hidden
    }

    /// Only what is needed to make closures of a function.
    fn skipped(&mut self, mut code: Code, l: &Skipped, own: Option<&Name>) -> Code {
        (code.length, code.params) = (l.length, l.params);
        let here = self.functions.len() - 1;
        let mut kinds = Vec::new();
        for n in l.free.iter().filter(|n| Some(*n) != own) {
            let (capture, kind, ready) = match self.find(here, n, true) {
                Place::Global => continue,
                Place::Local(s, b) => (Capture::Local(s), b.kind, b.ready),
                Place::Up(i, kind, ready) => (Capture::Up(i), kind, ready),
            };
            code.captures.push(capture);
            code.capture_names.push(n.clone());
            kinds.push((kind, ready));
        }
        let (start, full) = (code.range.0, Default::default());
        // The names are with the code already.
        let skipped = Skipped { free: Vec::new(), inner: l.inner.clone(), ..*l };
        kinds.shrink_to_fit();
        code.lazy = Some(Box::new(Lazy { skipped, start, kinds, own: own.is_some(), full, used: Default::default() }));
        code.finished()
    }

    fn yield_expr(&mut self, v: Option<&Expr>, delegate: bool) -> Result<()> {
        let is_async = self.f().code.is_async;
        match v {
            Some(v) => self.expr(v)?,
            None => self.emit(Op::Undefined),
        }
        if !delegate {
            if is_async {
                self.emit(Op::Await);
            }
            self.emit(Op::Yield);
            return self.resume(is_async);
        }
        self.emit(if is_async { Op::GetAsyncIterator } else { Op::GetIterator });
        self.emit(Op::Undefined);
        self.emit(Op::Int(0));
        // iterator next received mode
        let depth = self.depth();
        let start = self.here();
        self.emit(Op::DelegateCall);
        if is_async {
            // iterator next result mode → iterator next mode result
            self.emit(Op::Swap);
            self.emit(Op::Await);
            self.emit(Op::Swap);
        }
        let more = self.jump(Op::DelegateResult(0));
        // iterator next value ended-by-return
        let returned = self.jump(Op::JumpIfTrue(0));
        self.set_depth(depth - 1);
        self.emit(Op::Nip);
        self.emit(Op::Nip);
        let end = self.jump(Op::Jump(0));
        self.land(returned);
        self.set_depth(depth - 1);
        self.emit(Op::Nip);
        self.emit(Op::Nip);
        self.exit(Exit::Return, 0)?;
        self.land(more);
        self.set_depth(depth - 1);
        self.emit(if is_async { Op::Yield } else { Op::YieldResult });
        if is_async {
            // A value to return with is waited for; it may fail.
            self.emit(Op::Dup);
            self.emit(Op::Int(2));
            self.emit(Op::StrictEq);
            let other = self.jump(Op::JumpIfFalse(0));
            self.emit(Op::Swap);
            let from = self.here();
            self.emit(Op::Await);
            let to = self.here();
            self.emit(Op::Swap);
            self.emit(Op::Loop(start as u32));
            self.set_depth(depth);
            self.add_handler(from, to, depth - 1);
            self.emit(Op::Nip);
            self.emit(Op::Int(1));
            self.land(other);
        }
        self.emit(Op::Loop(start as u32));
        self.land(end);
        self.set_depth(depth - 3);
        Ok(())
    }

    /// `v mode → v`, or returns if the generator was told to.
    fn resume(&mut self, is_async: bool) -> Result<()> {
        let go = self.jump(Op::Resume(0));
        let depth = self.depth();
        if is_async {
            self.emit(Op::Await);
        }
        self.exit(Exit::Return, 0)?;
        self.set_depth(depth);
        self.land(go);
        Ok(())
    }

    // ---- Classes ----

    fn class(&mut self, c: &Class, name: Option<&Name>) -> Result<()> {
        let strict = std::mem::replace(&mut self.f().code.strict, true);
        self.f().scopes.push(Scope::default());
        if let Some(n) = &c.name {
            let slot = self.declare(n, BindingKind::Const, c.source.0)?;
            self.emit(Op::Declare(slot));
        }
        // `#names` are variables that hold a secret key.
        for m in &c.members {
            let Key::Private(n) = &m.key else { continue };
            let hidden: Name = format!("#{n}").into();
            if self.f().scopes.last().is_some_and(|s| s.names.contains_key(&hidden)) {
                if matches!(m.kind, MemberKind::Getter(_) | MemberKind::Setter(_)) {
                    continue;
                }
                return self.fail(c.source.0, format!("#{n} has already been declared"));
            }
            let slot = self.declare(&hidden, BindingKind::Const, c.source.0)?;
            self.emit(Op::Declare(slot));
            let i = self.name(n);
            self.emit(Op::NewPrivate(i));
            self.init_variable(&hidden, VarKind::Const, 0);
        }
        let parent = c.parent.is_some();
        match &c.parent {
            Some(p) => self.expr(p)?,
            None => self.emit(Op::Undefined),
        }
        let empty;
        let constructor = match &c.constructor {
            Some(f) => f,
            None => {
                empty = default_constructor(parent, c.source);
                &empty
            }
        };
        let class_name = c.name.as_ref().or(name);
        let has_fields = c.members.iter().any(|m| {
            !m.is_static
                && (matches!(m.kind, MemberKind::Field(_) | MemberKind::Block(_)) || matches!(m.key, Key::Private(_)))
        });
        self.has_fields.push(has_fields);
        let code = self.function_code(constructor, class_name, None);
        self.has_fields.pop();
        let mut code = code?;
        code.range = c.source;
        code.forwards = parent && c.constructor.is_none();
        let children = &mut self.f().code.children;
        children.push(Arc::new(code));
        let i = children.len() as u32 - 1;
        self.emit(Op::Class(i, parent));

        // constructor prototype
        let mut fields: Vec<(Key, &MemberKind)> = Vec::new();
        let mut statics: Vec<(Key, &MemberKind)> = Vec::new();
        for m in &c.members {
            let (f, kind) = match &m.kind {
                MemberKind::Method(f) => (f, METHOD),
                MemberKind::Getter(f) => (f, GETTER),
                MemberKind::Setter(f) => (f, SETTER),
                MemberKind::Field(_) | MemberKind::Block(_) => {
                    let mut key = m.key.clone();
                    if let Key::Computed(e) = &key {
                        // Computed once, when the class is made.
                        let hidden: Name = format!("%field{}", fields.len() + statics.len()).into();
                        self.expr(e)?;
                        self.emit(Op::ToKey);
                        let slot = self.declare(&hidden, BindingKind::Let, 0)?;
                        self.emit(Op::Declare(slot));
                        self.init_variable(&hidden, VarKind::Let, 0);
                        key = Key::Computed(Box::new(Expr::Ident(hidden, 0)));
                    }
                    if m.is_static { &mut statics } else { &mut fields }.push((key, &m.kind));
                    continue;
                }
            };
            if m.is_static {
                self.emit(Op::Swap);
            }
            if let Key::Private(n) = &m.key {
                // All objects of the class share the function.
                let hidden = method_name(n, kind);
                let slot = self.declare(&hidden, BindingKind::Const, 0)?;
                self.emit(Op::Declare(slot));
                self.key(&m.key)?;
                self.function(f, None)?;
                self.emit(Op::NameFunction(kind));
                self.emit(Op::SetHome);
                self.init_variable(&hidden, VarKind::Const, 0);
                self.emit(Op::Pop);
                if m.is_static {
                    self.emit(Op::Swap);
                }
                if m.is_static { &mut statics } else { &mut fields }.push((m.key.clone(), &m.kind));
                continue;
            }
            self.method(&m.key, f, kind, false)?;
            if m.is_static {
                self.emit(Op::Swap);
            }
        }
        if !fields.is_empty() {
            let code = self.fields(&fields, c.source)?;
            self.closure(code);
            self.emit(Op::SetFields);
        }
        self.emit(Op::Pop);
        if let Some(n) = &c.name {
            self.emit(Op::Dup);
            self.init_variable(n, VarKind::Const, 0);
        }
        if !statics.is_empty() {
            // The static part runs like a method of the class itself.
            self.emit(Op::Dup);
            let hidden: Name = "%static".into();
            self.string(&hidden);
            let code = self.fields(&statics, c.source)?;
            self.closure(code);
            // class class name f: define it as a method for `super`, then call.
            let slot = self.slot("%init");
            self.emit(Op::Dup);
            self.emit(Op::SetLocal(slot));
            self.emit(Op::DefineMethod(METHOD, false));
            self.string(&hidden);
            self.emit(Op::Delete);
            self.emit(Op::Pop);
            self.emit(Op::Dup);
            self.emit(Op::GetLocal(slot));
            self.emit(Op::Swap);
            self.emit(Op::Call(0));
            self.emit(Op::Pop);
        }
        self.leave();
        self.f().code.strict = strict;
        Ok(())
    }

    /// A function that adds the fields and private methods to `this`.
    fn fields(&mut self, members: &[(Key, &MemberKind)], source: (u32, u32)) -> Result<Code> {
        let code = new_code("".into(), FunctionKind::Method, true, self.source.clone(), source);
        self.begin(code);
        self.emit(Op::Prologue);
        // Private methods exist before the first field is computed.
        for (key, kind) in members {
            let kind = match kind {
                MemberKind::Method(_) => METHOD,
                MemberKind::Getter(_) => GETTER,
                MemberKind::Setter(_) => SETTER,
                _ => continue,
            };
            let Key::Private(n) = key else { continue };
            self.emit(Op::Special(Special::This));
            self.key(key)?;
            self.get_variable(&method_name(n, kind), 0);
            self.emit(Op::AddPrivateMethod(kind));
            self.emit(Op::Pop);
        }
        for (key, kind) in members {
            match kind {
                MemberKind::Field(value) => {
                    self.emit(Op::Special(Special::This));
                    if let Key::Named(n) = key {
                        match value {
                            Some(v) => self.named(v, n)?,
                            None => self.emit(Op::Undefined),
                        }
                        let n = self.name(n);
                        self.emit(Op::DefineProp(n));
                        self.emit(Op::Pop);
                        continue;
                    }
                    self.key(key)?;
                    match (value, key) {
                        (Some(v), _) => {
                            self.expr(v)?;
                            if is_anonymous(v) {
                                self.emit(Op::NameFunction(METHOD));
                            }
                        }
                        (None, _) => self.emit(Op::Undefined),
                    }
                    self.emit(if matches!(key, Key::Private(_)) { Op::AddPrivate } else { Op::DefineIndex });
                    self.emit(Op::Pop);
                }
                MemberKind::Block(body) => {
                    // Its variables are its own.
                    let f = Function {
                        name: None,
                        kind: FunctionKind::Method,
                        is_async: false,
                        is_generator: false,
                        strict: true,
                        params: Vec::new(),
                        rest: None,
                        body: body.clone(),
                        source,
                        evals: (false, false),
                        lazy: None,
                    };
                    self.emit(Op::Special(Special::This));
                    self.string(&"%block".into());
                    self.function(&f, None)?;
                    let slot = self.slot("%init");
                    self.emit(Op::Dup);
                    self.emit(Op::SetLocal(slot));
                    self.emit(Op::DefineMethod(METHOD, false));
                    self.string(&"%block".into());
                    self.emit(Op::Delete);
                    self.emit(Op::Pop);
                    self.emit(Op::GetLocal(slot));
                    self.emit(Op::Special(Special::This));
                    self.emit(Op::Call(0));
                    self.emit(Op::Pop);
                }
                _ => {}
            }
        }
        self.emit(Op::ReturnUndefined);
        Ok(self.finish())
    }
}

/// Whether something among the parameters is a function or a class.
fn has_functions(f: &Function) -> bool {
    crate::free::params(f).1
}

/// Parameters that are used by themselves or by one before them.
fn late_params(f: &Function) -> Vec<Name> {
    let (used, _) = crate::free::params(f);
    let mut out = Vec::new();
    let targets: Vec<&Pattern> = f.params.iter().map(|p| &p.target).chain(&f.rest).collect();
    for (i, used) in used.iter().enumerate() {
        let mut later = Vec::new();
        targets[i..].iter().for_each(|p| bound_names(p, &mut later));
        out.extend(later.into_iter().filter(|n| f.evals.0 || used.contains(n)));
    }
    out
}

/// The hidden variable with a private method.
fn method_name(n: &Name, kind: u8) -> Name {
    format!("%method{kind}{n}").into()
}

/// How many values `member_base` leaves on the stack.
fn base_size(object: &Expr, key: &Key) -> u32 {
    match (object, key) {
        (Expr::Super, _) => 3,
        (_, Key::Named(_)) => 1,
        _ => 2,
    }
}

/// Whether there is a `using` right here, and whether one has to wait.
fn uses(body: &[Stmt]) -> Option<bool> {
    let kinds = || body.iter().filter_map(|s| if let StmtKind::Var(k, _) = &s.kind { Some(*k) } else { None });
    let any = kinds().any(|k| matches!(k, VarKind::Using | VarKind::AwaitUsing));
    any.then(|| kinds().any(|k| k == VarKind::AwaitUsing))
}

fn is_declaration(s: &Stmt) -> bool {
    match s.kind {
        StmtKind::Var(k, _) => k.is_lexical(),
        _ => matches!(s.kind, StmtKind::Class(_) | StmtKind::Function(_)),
    }
}

fn is_anonymous(e: &Expr) -> bool {
    match e {
        Expr::Function(f) => f.name.is_none(),
        Expr::Class(c) => c.name.is_none(),
        _ => false,
    }
}

/// `constructor(...args) { super(...args) }`, or an empty one.
/// The arguments of a constructor that nobody wrote.
const OWN_ARGS: &str = "%args";

fn default_constructor(derived: bool, source: (u32, u32)) -> Function {
    let args: Name = OWN_ARGS.into();
    let mut body = Vec::new();
    if derived {
        let call = Expr::Call {
            callee: Box::new(Expr::Super),
            args: vec![Expr::Spread(Box::new(Expr::Ident(args.clone(), source.0)))],
            optional: false,
            pos: source.0,
        };
        body.push(Stmt { pos: source.0, kind: StmtKind::Expr(call) });
    }
    Function {
        name: None,
        kind: if derived { FunctionKind::DerivedConstructor } else { FunctionKind::Constructor },
        is_async: false,
        is_generator: false,
        strict: true,
        params: Vec::new(),
        rest: derived.then_some(Pattern::Name(args, source.0)),
        body,
        source,
        evals: (false, false),
        lazy: None,
    }
}

/// The value of a case of a `switch`, if it is a number or a text.
fn known_case(e: &Expr) -> Option<Const> {
    match e {
        Expr::Num(n) => Some(Const::Num(*n)),
        Expr::Unary(Unary::Minus, e) => match &**e {
            Expr::Num(n) => Some(Const::Num(-n)),
            _ => None,
        },
        Expr::Str(s) => Some(Const::Str(String::from_utf16(s).ok()?.into())),
        _ => None,
    }
}
