//! Names outside of functions, and `eval` that sees the variables around it.

use crate::ast::Name;
use crate::code::{Capture, Code, GlobalKind, Source};
use crate::heap::Flags;
use crate::object::*;
use crate::props::Descriptor;
use crate::value::{CellId, Key, Obj, Str, Value};
use crate::vm::Vm;
use std::sync::Arc;

impl Vm {
    /// Creates the variables of a program. In `eval` they can be deleted.
    pub(crate) fn declare_globals(&mut self, code: &Code, in_eval: bool) -> Res<()> {
        let global = self.global;
        for (n, _) in &code.global_lexicals {
            let key = self.heap.key(n);
            let fixed = self.get_own(global, key)?.is_some_and(|s| !s.flags.has(Flags::CONFIGURABLE));
            if self.lexicals.contains_key(&key) || fixed {
                return Err(self.twice(n));
            }
        }
        let mut made = Vec::new();
        for (n, kind) in &code.global_vars {
            let key = self.heap.key(n);
            let known = self.lexicals.contains_key(&key);
            if known && *kind != GlobalKind::Hoisted {
                return Err(self.twice(n));
            }
            let old = self.get_own(global, key)?;
            let possible = match (&old, kind) {
                (None, _) => self.is_extensible(global)?,
                (Some(_), GlobalKind::Var) => true,
                (Some(s), _) => {
                    let plain = !matches!(s.value, Value::Accessor(..));
                    s.flags.has(Flags::CONFIGURABLE)
                        || plain && s.flags.has(Flags::WRITABLE) && s.flags.has(Flags::ENUMERABLE)
                }
            };
            if !possible && *kind != GlobalKind::Hoisted {
                return Err(self.type_error(&format!("Cannot declare global variable '{n}'")));
            }
            if possible && old.is_none() && !known {
                made.push(key);
            }
        }
        for key in made {
            self.heap.atoms.pin(key);
            self.heap.put(global, key, Value::Undefined, Flags::ALL.set(Flags::CONFIGURABLE, in_eval));
        }
        for (n, constant) in &code.global_lexicals {
            let key = self.heap.key(n);
            self.heap.atoms.pin(key);
            let cell = self.heap.new_cell(Value::Empty);
            self.lexicals.insert(key, (cell, *constant));
        }
        Ok(())
    }

    fn twice(&mut self, name: &Name) -> Value {
        self.syntax_error(&format!("'{name}' has already been declared"))
    }

    pub(crate) fn define_global_function(&mut self, key: Key, f: Value, in_eval: bool) -> Res<()> {
        let global = self.global;
        let old = self.get_own(global, key)?;
        let d = if old.is_none_or(|s| s.flags.has(Flags::CONFIGURABLE)) {
            Descriptor::data(f.clone(), Flags::ALL.set(Flags::CONFIGURABLE, in_eval))
        } else {
            Descriptor { value: Some(f.clone()), ..Descriptor::default() }
        };
        if !self.define(global, key, &d)? {
            return Err(self.type_error("Cannot declare a global function"));
        }
        self.set(global, key, f).map(drop)
    }

    pub(crate) fn delete_global(&mut self, key: Key) -> Res<bool> {
        if self.lexicals.contains_key(&key) {
            return Ok(false);
        }
        self.delete(self.global, key)
    }

    /// Gives a name that an object of `with` had a value.
    pub(crate) fn set_with_name(&mut self, o: &Value, key: Key, v: Value, strict: bool) -> Res<()> {
        let object = self.to_object(o)?;
        if !self.has(object, key)? && strict {
            let name = self.heap.atoms.text(key).to_text();
            return Err(self.reference_error(&format!("{name} is not defined")));
        }
        self.assign(o, key, v, strict)
    }

    pub(crate) fn get_with_name(&mut self, o: &Value, key: Key, strict: bool) -> Res {
        let object = self.to_object(o)?;
        if !self.has(object, key)? {
            if strict {
                let name = self.heap.atoms.text(key).to_text();
                return Err(self.reference_error(&format!("{name} is not defined")));
            }
            return Ok(Value::Undefined);
        }
        self.get(object, key)
    }

    /// Whether this is the built-in `eval`.
    pub(crate) fn is_eval(&self, f: &Value) -> bool {
        matches!(f, Value::Obj(o) if self.eval == Some(*o))
    }

    /// What `eval` runs for a value.
    pub(crate) fn code_text(&self, v: Value) -> Value {
        let text = v.as_obj().zip(self.code_like).and_then(|(o, k)| self.heap.find(o, k));
        text.map_or(v, |s| s.value.clone())
    }

    pub(crate) fn may_run(&mut self, text: &str) -> Res<()> {
        match self.guard.map_or(Ok(()), |g| g(self, Some(text))) {
            Ok(()) => Ok(()),
            Err(why) => Err(self.error(crate::realm::Proto::EvalError, &why)),
        }
    }

    /// Runs a program as part of a function. `scope` holds its variables.
    pub(crate) fn direct_eval(&mut self, scope: Obj, text: &Str) -> Res {
        let Kind::Function(c) = self.heap.kind(scope) else { return Ok(Value::Undefined) };
        let around = c.code.code.clone();
        let module = c.code.module;
        let Some(s) = &around.scope else { return Ok(Value::Undefined) };
        let hidden = |n: &Name| n.strip_prefix('#').map(Name::from);
        let secrets: Vec<Name> = s.levels.iter().flat_map(|l| &l.names).filter_map(|n| hidden(&n.0)).collect();
        let source = Source::new("eval", &text.to_source());
        self.may_run(&source.text())?;
        let made = crate::parser::parse_eval(&source.text(), s.strict, s.around, &secrets)
            .and_then(|p| crate::compiler::compile_eval(&p, source.clone(), s, around.captures.len()));
        let code: Arc<Code> = made.map_err(|e| self.not_syntax(&e, &source))?;
        self.declare_globals(&code, true)?;
        let captures = code.captures.clone();
        let linked = self.link(&code, module);
        let Kind::Function(c) = self.heap.kind(scope) else { return Ok(Value::Undefined) };
        let f = Closure::new(linked, captures.len(), |i| match captures[i] {
            Capture::Local(s) | Capture::Up(s) => c.captures.get(s as usize).copied().unwrap_or(CellId(0)),
        });
        let f = self.function_of(f);
        self.call(&Value::Obj(f), Value::Undefined, &[])
    }

    /// Runs a program outside of all functions.
    pub(crate) fn indirect_eval(&mut self, source: &Arc<Source>) -> Res {
        self.may_run(&source.text())?;
        let outside = crate::code::Level { is_function: true, ..Default::default() };
        let scope = crate::code::EvalScope { levels: vec![outside], ..Default::default() };
        let made = crate::parser::parse_eval(&source.text(), false, scope.around, &[])
            .and_then(|p| crate::compiler::compile_eval(&p, source.clone(), &scope, 0));
        let code = made.map_err(|e| self.not_syntax(&e, source))?;
        self.declare_globals(&code, true)?;
        let code = self.link(&code, None);
        let (f, this) = (self.closure_from(code), Value::Obj(self.global));
        self.call(&Value::Obj(f), this, &[])
    }

    /// An object that only holds variables.
    pub(crate) fn new_scope(&mut self) -> Obj {
        let o = self.heap.alloc(None, Kind::Ordinary);
        self.heap.make_dictionary(o);
        o
    }

    pub(crate) fn add_var(&mut self, o: &Value, key: Key) {
        if let Value::Obj(o) = o
            && !self.heap.has(*o, key)
        {
            self.heap.put(*o, key, Value::Undefined, Flags::ALL);
        }
    }

    /// The parameter behind an element of `arguments`.
    pub(crate) fn mapped_cell(&self, o: Obj, key: Key) -> Option<CellId> {
        let Kind::Arguments(items) = self.heap.kind(o) else { return None };
        let v = match key.as_index().and_then(|i| items.get(i as usize)) {
            Some(v) if !v.is_empty() => v.clone(),
            _ => self.heap.find(o, key)?.value,
        };
        if let Value::Cell(c) = v { Some(c) } else { None }
    }
}

/// The value itself of something that may be a shared variable.
pub(crate) fn unshared(vm: &Vm, v: Value) -> Value {
    if let Value::Cell(c) = v { vm.heap.cell(c).clone().or_undefined() } else { v }
}
