//! Names that are declared twice. Such programs do not even start.

use crate::ast::*;
use crate::parser::bound_names;
use crate::value::HashSet;

/// What is wrong, and where.
type Wrong = (String, u32);

struct Walk {
    strict: bool,
    /// Everything that `var` declares, in the order of the source.
    vars: Vec<Name>,
}

/// Names that belong to a block, with the place of their statement and
/// whether an ordinary function has the name.
type Own = Vec<(Name, u32, bool)>;

/// Looks at the statements of a function or a script. Functions inside of it
/// have been looked at already.
pub fn check(params: &[Name], body: &[Stmt], strict: bool, module: bool) -> Result<(), Wrong> {
    let mut w = Walk { strict, vars: Vec::new() };
    let mut own = Own::new();
    for s in body {
        w.stmt(s, &mut own, module)?;
        // Functions at the top are like variables.
        if let StmtKind::Function(f) = &unlabeled(s).kind
            && !module
        {
            w.vars.extend(f.name.clone());
        }
    }
    w.close(&own, 0)?;
    match own.iter().find(|o| params.contains(&o.0)) {
        Some(o) => Err(twice(&o.0, o.1)),
        None => Ok(()),
    }
}

fn twice(name: &str, pos: u32) -> Wrong {
    (format!("'{name}' has already been declared"), pos)
}

fn unlabeled(mut s: &Stmt) -> &Stmt {
    while let StmtKind::Labeled(_, b) = &s.kind {
        s = b;
    }
    s
}

impl Walk {
    /// Compares the names of a block with each other and with the variables
    /// declared inside of it.
    fn close(&self, own: &Own, from: usize) -> Result<(), Wrong> {
        if own.is_empty() {
            return Ok(());
        }
        let vars = &self.vars[from..];
        let mut seen: HashSet<&str> = HashSet::default();
        for (i, (n, pos, plain)) in own.iter().enumerate() {
            let again = if own.len() < 12 { own[..i].iter().any(|o| o.0 == *n) } else { !seen.insert(n) };
            if again {
                // Old scripts may repeat functions.
                let all_plain = *plain && own.iter().all(|o| o.0 != *n || o.2);
                if self.strict || !all_plain {
                    return Err(twice(n, *pos));
                }
            }
        }
        if own.len() * vars.len() < 200 {
            return own.iter().find(|o| vars.contains(&o.0)).map_or(Ok(()), |o| Err(twice(&o.0, o.1)));
        }
        let vars: HashSet<&str> = vars.iter().map(|v| &**v).collect();
        own.iter().find(|o| vars.contains(&*o.0)).map_or(Ok(()), |o| Err(twice(&o.0, o.1)))
    }

    fn block(&mut self, body: &[Stmt]) -> Result<(), Wrong> {
        let (from, mut own) = (self.vars.len(), Own::new());
        body.iter().try_for_each(|s| self.stmt(s, &mut own, true))?;
        self.close(&own, from)
    }

    fn inner(&mut self, s: &Stmt) -> Result<(), Wrong> {
        self.block(std::slice::from_ref(s))
    }

    fn pattern(&mut self, p: &Pattern, pos: u32, own: &mut Own) {
        let mut names = Vec::new();
        bound_names(p, &mut names);
        own.extend(names.into_iter().map(|n| (n, pos, false)));
    }

    /// `functions`: those declared here belong to the block.
    fn stmt(&mut self, s: &Stmt, own: &mut Own, functions: bool) -> Result<(), Wrong> {
        match &s.kind {
            StmtKind::Var(VarKind::Var, d) => d.iter().for_each(|(p, _)| bound_names(p, &mut self.vars)),
            StmtKind::Var(_, d) => d.iter().for_each(|(p, _)| self.pattern(p, s.pos, own)),
            StmtKind::Class(c) => own.extend(c.name.iter().map(|n| (n.clone(), s.pos, false))),
            StmtKind::Function(f) if functions => {
                own.extend(f.name.iter().map(|n| (n.clone(), s.pos, !f.is_async && !f.is_generator)));
            }
            StmtKind::If(_, a, b) => {
                self.inner(a)?;
                b.iter().try_for_each(|b| self.inner(b))?;
            }
            StmtKind::For { init, body, .. } => {
                let (from, mut names) = (self.vars.len(), Own::new());
                init.iter().try_for_each(|i| self.stmt(i, &mut names, true))?;
                let from = from.max(self.vars.len());
                self.inner(body)?;
                self.close(&names, from)?;
            }
            StmtKind::ForEach { head, body, .. } => {
                let mut names = Own::new();
                match head {
                    ForHead::Declare(VarKind::Var, p) => bound_names(p, &mut self.vars),
                    ForHead::Declare(_, p) => self.pattern(p, s.pos, &mut names),
                    ForHead::Assign(_) => {}
                }
                let from = self.vars.len();
                self.inner(body)?;
                self.close(&names, from)?;
            }
            StmtKind::While(_, b) | StmtKind::DoWhile(b, _) | StmtKind::With(_, b) => self.inner(b)?,
            StmtKind::Labeled(_, b) | StmtKind::ExportDeclaration(b) => self.stmt(b, own, functions)?,
            StmtKind::Block(b) => self.block(b)?,
            StmtKind::Switch(_, cases) => {
                let (from, mut names) = (self.vars.len(), Own::new());
                for s in cases.iter().flat_map(|c| &c.1) {
                    self.stmt(s, &mut names, true)?;
                }
                self.close(&names, from)?;
            }
            StmtKind::Try(t) => {
                self.block(&t.block)?;
                if let Some((param, body)) = &t.handler {
                    let (from, mut names, mut own) = (self.vars.len(), Own::new(), Own::new());
                    param.iter().for_each(|p| self.pattern(p, s.pos, &mut names));
                    body.iter().try_for_each(|s| self.stmt(s, &mut own, true))?;
                    self.close(&own, from)?;
                    if let Some(o) = own.iter().find(|o| names.iter().any(|n| n.0 == o.0)) {
                        return Err(twice(&o.0, o.1));
                    }
                    // `catch (e) { var e }` is an old habit.
                    let simple = matches!(param, Some(Pattern::Name(..)));
                    let from = if simple { self.vars.len() } else { from };
                    self.close(&names, from)?;
                    if simple && names.iter().any(|n| loops_over(body, &n.0)) {
                        return Err(twice(&names[0].0, s.pos));
                    }
                }
                t.finalizer.iter().try_for_each(|f| self.block(f))?;
            }
            StmtKind::ExportDefault(Expr::Function(f)) => {
                own.extend(f.name.iter().map(|n| (n.clone(), s.pos, false)));
            }
            StmtKind::ExportDefault(Expr::Class(c)) => own.extend(c.name.iter().map(|n| (n.clone(), s.pos, false))),
            _ => {}
        }
        Ok(())
    }
}

/// Whether there is a `for (var name of …)` somewhere.
fn loops_over(body: &[Stmt], name: &Name) -> bool {
    let one = |s: &Stmt| loops_over(std::slice::from_ref(s), name);
    body.iter().any(|s| match &s.kind {
        StmtKind::ForEach { kind, head, body, .. } => {
            let mut names = Vec::new();
            if let (Each::Of | Each::AwaitOf, ForHead::Declare(VarKind::Var, p)) = (kind, head) {
                bound_names(p, &mut names);
            }
            names.contains(name) || one(body)
        }
        StmtKind::If(_, a, b) => one(a) || b.as_ref().is_some_and(|b| one(b)),
        StmtKind::For { body: b, .. }
        | StmtKind::While(_, b)
        | StmtKind::DoWhile(b, _)
        | StmtKind::With(_, b)
        | StmtKind::Labeled(_, b) => one(b),
        StmtKind::Block(b) => loops_over(b, name),
        StmtKind::Switch(_, cases) => cases.iter().any(|c| loops_over(&c.1, name)),
        StmtKind::Try(t) => {
            loops_over(&t.block, name)
                || t.handler.as_ref().is_some_and(|h| loops_over(&h.1, name))
                || t.finalizer.as_ref().is_some_and(|f| loops_over(f, name))
        }
        _ => false,
    })
}
