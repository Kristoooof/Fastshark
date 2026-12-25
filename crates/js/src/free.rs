//! Which names a function takes from its surroundings. With that known, its
//! syntax tree can be thrown away until somebody calls the function: most
//! functions of large pages never run.

use crate::ast::*;
use crate::compiler::{hoistable, var_names};
use crate::parser::bound_names;
use crate::value::HashSet;

/// Names that every function except for arrows has for itself.
pub const OWN: [&str; 5] = ["%this", "%function", "%target", "%home", "arguments"];

#[derive(Default)]
struct Walk {
    scopes: Vec<HashSet<Name>>,
    seen: HashSet<Name>,
    free: Vec<Name>,
    functions: bool,
}

/// The names in the order of their first use. Some may be too many, such as
/// the own name of the function, but none is missing.
pub fn of(f: &Function) -> Vec<Name> {
    let mut w = Walk::default();
    w.function(f, None);
    w.free
}

/// Names that each parameter uses while it gets its value, and whether there
/// are functions among them.
pub fn params(f: &Function) -> (Vec<Vec<Name>>, bool) {
    let mut functions = false;
    let mut one = |walk: &dyn Fn(&mut Walk)| {
        let mut w = Walk::default();
        walk(&mut w);
        functions |= w.functions;
        w.free
    };
    let mut out: Vec<Vec<Name>> = f.params.iter().map(|p| one(&|w| w.values(p))).collect();
    if let Some(r) = &f.rest {
        out.push(one(&|w| w.target(r)));
    }
    (out, functions)
}

fn lexical_names(body: &[Stmt], out: &mut Vec<Name>) {
    for s in body {
        let s = if let StmtKind::ExportDeclaration(d) = &s.kind { d } else { s };
        match &s.kind {
            StmtKind::Var(k, d) if k.is_lexical() => d.iter().for_each(|(p, _)| bound_names(p, out)),
            StmtKind::Class(c) => out.extend(c.name.clone()),
            StmtKind::Function(f) => out.extend(f.name.clone()),
            _ => {}
        }
    }
}

impl Walk {
    fn name(&mut self, n: &Name) {
        if !self.scopes.iter().rev().any(|s| s.contains(n)) && self.seen.insert(n.clone()) {
            self.free.push(n.clone());
        }
    }

    fn own(&mut self, n: &str) {
        self.name(&n.into());
    }

    fn inside(&mut self, names: Vec<Name>, f: impl FnOnce(&mut Self)) {
        self.scopes.push(names.into_iter().collect());
        f(self);
        self.scopes.pop();
    }

    /// Only what is computed for a target, not its own names.
    fn values(&mut self, e: &Element) {
        self.target(&e.target);
        e.default.iter().for_each(|d| self.expr(d));
    }

    fn target(&mut self, p: &Pattern) {
        match p {
            Pattern::Name(..) => {}
            Pattern::Member(e) => self.expr(e),
            Pattern::Array(items, rest) => {
                items.iter().flatten().for_each(|e| self.values(e));
                rest.iter().for_each(|r| self.target(r));
            }
            Pattern::Object(props, rest) => {
                for (k, e) in props {
                    self.key(k);
                    self.values(e);
                }
                rest.iter().for_each(|r| self.target(r));
            }
        }
    }

    fn function(&mut self, f: &Function, own: Option<&Name>) {
        self.functions = true;
        let mut names: Vec<Name> = Vec::new();
        if f.kind != FunctionKind::Arrow {
            names.extend(OWN.map(Name::from));
        }
        names.extend(own.cloned());
        if let Some(l) = &f.lazy {
            return self.inside(names, |w| l.free.iter().for_each(|n| w.name(n)));
        }
        f.params.iter().map(|p| &p.target).chain(&f.rest).for_each(|p| bound_names(p, &mut names));
        var_names(&f.body, &mut names);
        lexical_names(&f.body, &mut names);
        if !f.strict {
            names.extend(hoistable(&f.body, &[]).into_iter().map(|h| h.0));
        }
        self.inside(names, |w| {
            f.params.iter().for_each(|p| w.element(p));
            f.rest.iter().for_each(|p| w.pattern(p));
            f.body.iter().for_each(|s| w.stmt(s));
        });
    }

    fn block(&mut self, body: &[Stmt]) {
        let mut names = Vec::new();
        lexical_names(body, &mut names);
        self.inside(names, |w| body.iter().for_each(|s| w.stmt(s)));
    }

    fn element(&mut self, e: &Element) {
        self.pattern(&e.target);
        e.default.iter().for_each(|d| self.expr(d));
    }

    fn pattern(&mut self, p: &Pattern) {
        match p {
            Pattern::Name(n, _) => self.name(n),
            Pattern::Member(e) => self.expr(e),
            Pattern::Array(items, rest) => {
                items.iter().flatten().for_each(|e| self.element(e));
                rest.iter().for_each(|r| self.pattern(r));
            }
            Pattern::Object(props, rest) => {
                for (k, e) in props {
                    self.key(k);
                    self.element(e);
                }
                rest.iter().for_each(|r| self.pattern(r));
            }
        }
    }

    fn key(&mut self, k: &Key) {
        match k {
            Key::Computed(e) => self.expr(e),
            Key::Private(n) => self.own(&format!("#{n}")),
            _ => {}
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::Empty
            | StmtKind::Break(_)
            | StmtKind::Continue(_)
            | StmtKind::Import(..)
            | StmtKind::ExportNames(..)
            | StmtKind::ExportAll(..) => {}
            StmtKind::Expr(e) | StmtKind::Throw(e) | StmtKind::ExportDefault(e) => self.expr(e),
            StmtKind::Var(_, d) => {
                for (p, v) in d {
                    self.pattern(p);
                    v.iter().for_each(|v| self.expr(v));
                }
            }
            StmtKind::Function(f) => self.function(f, None),
            StmtKind::Class(c) => self.class(c),
            StmtKind::Return(e) => e.iter().for_each(|e| self.expr(e)),
            StmtKind::If(t, a, b) => {
                self.expr(t);
                self.block(std::slice::from_ref(a));
                b.iter().for_each(|b| self.block(std::slice::from_ref(b)));
            }
            StmtKind::For { init, test, update, body } => {
                let mut names = Vec::new();
                init.iter().for_each(|i| lexical_names(std::slice::from_ref(i), &mut names));
                self.inside(names, |w| {
                    init.iter().for_each(|i| w.stmt(i));
                    test.iter().chain(update).for_each(|e| w.expr(e));
                    w.block(std::slice::from_ref(body));
                });
            }
            StmtKind::ForEach { head, object, body, .. } => {
                let mut names = Vec::new();
                if let ForHead::Declare(k, p) = head
                    && k.is_lexical()
                {
                    bound_names(p, &mut names);
                }
                self.expr(object);
                self.inside(names, |w| {
                    let (ForHead::Declare(_, p) | ForHead::Assign(p)) = head;
                    w.pattern(p);
                    // Once more, in case the object uses a name of the head.
                    w.expr(object);
                    w.block(std::slice::from_ref(body));
                });
            }
            StmtKind::While(e, b) | StmtKind::DoWhile(b, e) | StmtKind::With(e, b) => {
                self.expr(e);
                self.block(std::slice::from_ref(b));
            }
            StmtKind::Try(t) => {
                self.block(&t.block);
                if let Some((p, b)) = &t.handler {
                    let mut names = Vec::new();
                    p.iter().for_each(|p| bound_names(p, &mut names));
                    self.inside(names, |w| {
                        p.iter().for_each(|p| w.pattern(p));
                        w.block(b);
                    });
                }
                t.finalizer.iter().for_each(|f| self.block(f));
            }
            StmtKind::Switch(e, cases) => {
                self.expr(e);
                let mut names = Vec::new();
                cases.iter().for_each(|c| lexical_names(&c.1, &mut names));
                self.inside(names, |w| {
                    for (test, body) in cases {
                        test.iter().for_each(|t| w.expr(t));
                        body.iter().for_each(|s| w.stmt(s));
                    }
                });
            }
            StmtKind::Labeled(_, s) | StmtKind::ExportDeclaration(s) => self.stmt(s),
            StmtKind::Block(b) => self.block(b),
        }
    }

    fn class(&mut self, c: &Class) {
        self.functions = true;
        let hidden = |m: &Member| if let Key::Private(n) = &m.key { Some(format!("#{n}").into()) } else { None };
        let names = c.name.iter().cloned().chain(c.members.iter().filter_map(hidden)).collect();
        self.inside(names, |w| {
            c.parent.iter().for_each(|p| w.expr(p));
            c.constructor.iter().for_each(|f| w.function(f, None));
            for m in &c.members {
                w.key(&m.key);
                match &m.kind {
                    MemberKind::Method(f) | MemberKind::Getter(f) | MemberKind::Setter(f) => w.function(f, None),
                    MemberKind::Field(v) => {
                        w.inside(OWN.map(Name::from).to_vec(), |w| v.iter().for_each(|v| w.expr(v)));
                    }
                    MemberKind::Block(b) => {
                        let mut names = OWN.map(Name::from).to_vec();
                        var_names(b, &mut names);
                        lexical_names(b, &mut names);
                        w.inside(names, |w| b.iter().for_each(|s| w.stmt(s)));
                    }
                }
            }
        });
    }

    fn all(&mut self, l: &[Expr]) {
        l.iter().for_each(|e| self.expr(e));
    }

    fn expr(&mut self, e: &Expr) {
        match e {
            Expr::Undefined
            | Expr::Null
            | Expr::ImportMeta
            | Expr::Bool(_)
            | Expr::Num(_)
            | Expr::Str(_)
            | Expr::BigInt(_)
            | Expr::Regex(..) => {}
            Expr::This => self.own("%this"),
            Expr::NewTarget => self.own("%target"),
            Expr::Super => OWN[..4].iter().for_each(|n| self.own(n)),
            Expr::Ident(n, _) => self.name(n),
            Expr::Template(_, l) | Expr::Sequence(l) | Expr::ArrowParams(l) => self.all(l),
            Expr::Tagged(f, _, l) => {
                self.expr(f);
                self.all(l);
            }
            Expr::Array(l) => l.iter().flatten().for_each(|e| self.expr(e)),
            Expr::Object(props) => {
                for p in props {
                    match p {
                        Prop::Init(k, e) => {
                            self.key(k);
                            self.expr(e);
                        }
                        Prop::Shorthand(n) => self.name(n),
                        Prop::CoverInit(n, e) => {
                            self.name(n);
                            self.expr(e);
                        }
                        Prop::Spread(e) => self.expr(e),
                        Prop::Method(k, f) | Prop::Getter(k, f) | Prop::Setter(k, f) => {
                            self.key(k);
                            self.function(f, None);
                        }
                    }
                }
            }
            Expr::Function(f) => self.function(f, f.name.as_ref()),
            Expr::Class(c) => self.class(c),
            Expr::Unary(_, e) | Expr::Paren(e) | Expr::Chain(e) | Expr::Spread(e) | Expr::Await(e) => self.expr(e),
            Expr::Import(e, options) => {
                self.expr(e);
                options.iter().for_each(|e| self.expr(e));
            }
            Expr::Update { target, .. } => self.pattern(target),
            Expr::Binary(_, a, b, _) | Expr::Logical(_, a, b) => {
                self.expr(a);
                self.expr(b);
            }
            Expr::Assign(_, p, e, _) => {
                self.pattern(p);
                self.expr(e);
            }
            Expr::Cond(a, b, c) => [a, b, c].into_iter().for_each(|e| self.expr(e)),
            Expr::Call { callee, args, .. } | Expr::New(callee, args, _) => {
                self.expr(callee);
                self.all(args);
            }
            Expr::Member { object, key, .. } => {
                self.expr(object);
                self.key(key);
            }
            Expr::PrivateIn(n, e) => {
                self.own(&format!("#{n}"));
                self.expr(e);
            }
            // Functions with one are never left out.
            Expr::Eval(e) => self.all(&e.args),
            Expr::Yield(e, _) => e.iter().for_each(|e| self.expr(e)),
        }
    }
}
