//! Modules: finding, connecting and running them. Where their text comes from
//! is up to the embedding program.

use crate::code::Source;
use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::{CellId, Key, Obj, Value};
use crate::value::{HashMap, HashSet};
use crate::vm::{Module, ModuleState, Vm};

impl Vm {
    /// Adds a module. Returns its number and the names of those it needs.
    pub fn add_module(&mut self, url: &str, text: &str) -> Res<(u32, Vec<String>)> {
        if let Some(i) = self.find_module(url) {
            return Ok((i, Vec::new()));
        }
        let code = self.compile(&Source::new(url, text), true)?;
        self.add_module_code(url, &code)
    }

    pub fn add_module_code(&mut self, url: &str, code: &std::sync::Arc<crate::code::Code>) -> Res<(u32, Vec<String>)> {
        let id = self.modules.len() as u32;
        let linked = self.link(code, Some(id));
        let requests: Vec<String> = code.module.iter().flat_map(|m| &m.requests).map(|r| r.to_string()).collect();
        self.modules.push(Module {
            url: url.into(),
            code: linked,
            cells: HashMap::default(),
            namespace: None,
            meta: None,
            state: ModuleState::Loaded,
            requests: HashMap::default(),
        });
        Ok((id, requests))
    }

    pub fn find_module(&self, url: &str) -> Option<u32> {
        self.modules.iter().position(|m| m.url == url).map(|i| i as u32)
    }

    /// Which module `name` means inside of module `m`.
    fn requested(&mut self, m: u32, name: &str) -> Res<u32> {
        let url = self.modules[m as usize].requests.get(name).cloned();
        let found = url.as_ref().and_then(|u| self.find_module(u));
        found.ok_or_else(|| self.type_error(&format!("Failed to resolve module specifier '{name}'")))
    }

    /// Creates the variables of a module and connects its imports.
    pub fn link_module(&mut self, m: u32) -> Res<()> {
        if !matches!(self.modules[m as usize].state, ModuleState::Loaded) {
            return Ok(());
        }
        // First the variables of all, then the connections: there are circles.
        let mut order = Vec::new();
        self.make_variables(m, &mut order)?;
        for m in order {
            let code = self.modules[m as usize].code.clone();
            let Some(info) = &code.code.module else { continue };
            for (source, name, slot) in &info.imports {
                let from = self.requested(m, source)?;
                let cell = match name {
                    Some(n) => match self.resolve_export(from, n, &mut HashSet::default())? {
                        Some(c) => c,
                        None => {
                            let m = format!("The requested module '{source}' does not provide an export named '{n}'");
                            return Err(self.syntax_error(&m));
                        }
                    },
                    None => {
                        let ns = self.namespace(from)?;
                        self.heap.new_cell(Value::Obj(ns))
                    }
                };
                self.modules[m as usize].cells.insert(*slot, cell);
            }
        }
        Ok(())
    }

    fn make_variables(&mut self, m: u32, order: &mut Vec<u32>) -> Res<()> {
        let module = &mut self.modules[m as usize];
        if !matches!(module.state, ModuleState::Loaded) {
            return Ok(());
        }
        module.state = ModuleState::Linked;
        order.push(m);
        let code = module.code.clone();
        let Some(info) = &code.code.module else { return Ok(()) };
        for slot in info.exports.iter().map(|e| e.1).chain(info.lexicals.iter().copied()) {
            if self.modules[m as usize].cells.contains_key(&slot) || !code.code.boxed.contains(&slot) {
                continue;
            }
            let v = if info.lexicals.contains(&slot) { Value::Empty } else { Value::Undefined };
            let c = self.heap.new_cell(v);
            self.modules[m as usize].cells.insert(slot, c);
        }
        for r in &info.requests {
            let next = self.requested(m, r)?;
            self.make_variables(next, order)?;
        }
        Ok(())
    }

    fn resolve_export(&mut self, m: u32, name: &str, seen: &mut HashSet<(u32, String)>) -> Res<Option<CellId>> {
        if !seen.insert((m, name.to_string())) {
            return Ok(None);
        }
        let code = self.modules[m as usize].code.clone();
        let Some(info) = &code.code.module else { return Ok(None) };
        if let Some((_, slot)) = info.exports.iter().find(|e| &*e.0 == name) {
            // An import that is exported again leads further.
            if let Some((source, imported, _)) = info.imports.iter().find(|i| i.2 == *slot) {
                let from = self.requested(m, source)?;
                return match imported {
                    Some(n) => self.resolve_export(from, n, seen),
                    None => {
                        let ns = self.namespace(from)?;
                        Ok(Some(self.heap.new_cell(Value::Obj(ns))))
                    }
                };
            }
            return Ok(self.modules[m as usize].cells.get(slot).copied());
        }
        if let Some((_, source, imported)) = info.indirect.iter().find(|e| &*e.0 == name) {
            let from = self.requested(m, source)?;
            return match imported {
                Some(n) => self.resolve_export(from, n, seen),
                None => {
                    let ns = self.namespace(from)?;
                    Ok(Some(self.heap.new_cell(Value::Obj(ns))))
                }
            };
        }
        if name != "default" {
            for s in &info.stars {
                let from = self.requested(m, s)?;
                if let Some(c) = self.resolve_export(from, name, seen)? {
                    return Ok(Some(c));
                }
            }
        }
        Ok(None)
    }

    fn export_names(&mut self, m: u32, seen: &mut HashSet<u32>, out: &mut Vec<String>) -> Res<()> {
        if !seen.insert(m) {
            return Ok(());
        }
        let code = self.modules[m as usize].code.clone();
        let Some(info) = &code.code.module else { return Ok(()) };
        out.extend(info.exports.iter().map(|e| e.0.to_string()));
        out.extend(info.indirect.iter().map(|e| e.0.to_string()));
        for s in &info.stars {
            let from = self.requested(m, s)?;
            let mut more = Vec::new();
            self.export_names(from, seen, &mut more)?;
            out.extend(more.into_iter().filter(|n| n != "default"));
        }
        Ok(())
    }

    /// The object behind `import * as name`.
    pub fn namespace(&mut self, m: u32) -> Res<Obj> {
        if let Some(o) = self.modules[m as usize].namespace {
            return Ok(o);
        }
        let o = self.alloc(None, Kind::Namespace(Box::default()));
        self.modules[m as usize].namespace = Some(o);
        let mut names = Vec::new();
        self.export_names(m, &mut HashSet::default(), &mut names)?;
        names.sort();
        names.dedup();
        let mut all: Vec<(Key, CellId)> = Vec::new();
        for n in names {
            if let Some(c) = self.resolve_export(m, &n, &mut HashSet::default())? {
                let key = self.heap.key(&n);
                all.push((key, c));
            }
        }
        if let Kind::Namespace(list) = self.heap.kind_mut(o) {
            **list = all;
        }
        self.heap.put(o, k::TO_STRING_TAG, Value::str("Module"), crate::heap::Flags::NONE);
        self.heap.get_mut(o).extensible = false;
        Ok(o)
    }

    /// Runs a module after those it needs. The promise is settled when the
    /// module has finished, which `await` can delay.
    pub fn run_module(&mut self, m: u32) -> Res<Option<Obj>> {
        match &self.modules[m as usize].state {
            ModuleState::Done(p) => return Ok(*p),
            ModuleState::Failed(e) => return Err(e.clone()),
            ModuleState::Running => return Ok(None),
            ModuleState::Loaded => {
                if let Err(e) = self.link_module(m) {
                    self.modules[m as usize].state = ModuleState::Failed(e.clone());
                    return Err(e);
                }
            }
            ModuleState::Linked => {}
        }
        self.modules[m as usize].state = ModuleState::Running;
        let code = self.modules[m as usize].code.clone();
        let requests: Vec<_> = code.code.module.iter().flat_map(|i| i.requests.clone()).collect();
        for r in requests {
            let next = self.requested(m, &r)?;
            if let Err(e) = self.run_module(next) {
                self.modules[m as usize].state = ModuleState::Failed(e.clone());
                return Err(e);
            }
            // Usually finished already, or this module waits for it.
            if let ModuleState::Done(Some(p)) = self.modules[next as usize].state {
                self.run_until(p);
            }
        }
        let f = self.closure_from(code, Default::default());
        let r = self.call(&Value::Obj(f), Value::Undefined, &[]);
        match r {
            Ok(v) => {
                self.modules[m as usize].state = ModuleState::Done(v.as_obj());
                // Errors before the first `await` are known right away.
                if let Some(p) = v.as_obj()
                    && let Some(p) = self.promise_mut(p)
                    && p.state == PromiseState::Rejected
                {
                    p.handled = true;
                    let e = p.value.clone();
                    self.modules[m as usize].state = ModuleState::Failed(e.clone());
                    return Err(e);
                }
                Ok(v.as_obj())
            }
            Err(e) => {
                self.modules[m as usize].state = ModuleState::Failed(e.clone());
                Err(e)
            }
        }
    }

    /// Runs waiting jobs until a promise is settled or nothing is left.
    fn run_until(&mut self, p: Obj) {
        let pending = |vm: &mut Vm| vm.promise_mut(p).is_some_and(|p| p.state == PromiseState::Pending);
        if pending(self) {
            self.run_jobs();
        }
    }

    pub(crate) fn import_meta(&mut self, m: Option<u32>) -> Value {
        let Some(m) = m else { return Value::Undefined };
        if let Some(o) = self.modules[m as usize].meta {
            return Value::Obj(o);
        }
        let o = self.alloc(None, Kind::Ordinary);
        let url = Value::str(&self.modules[m as usize].url.clone());
        self.heap.put(o, k::URL, url, crate::heap::Flags::ALL);
        self.modules[m as usize].meta = Some(o);
        Value::Obj(o)
    }

    pub(crate) fn import_dynamic(&mut self, v: &Value, m: Option<u32>) -> Res {
        let p = self.new_promise();
        match (self.to_str(v), self.importer) {
            (Err(e), _) => self.reject_promise(p, e),
            (Ok(s), Some(import)) => import(self, s.to_text(), m, p),
            (Ok(_), None) => {
                let e = self.error(Proto::TypeError, "import() is not available here");
                self.reject_promise(p, e);
            }
        }
        Ok(Value::Obj(p))
    }

    /// Finishes an `import()`: the module and all it needs are there.
    pub fn finish_import(&mut self, m: u32, p: Obj) {
        match self.run_module(m) {
            Err(e) => self.reject_promise(p, e),
            Ok(done) => match self.namespace(m) {
                Err(e) => self.reject_promise(p, e),
                Ok(ns) => match done {
                    Some(d) => {
                        // First wait for the module, then give its exports.
                        let give = self.native_with("", 0, give_first, vec![Value::Obj(ns)]);
                        let r = Reaction::Then {
                            fulfilled: Some(give),
                            rejected: None,
                            resolve: None,
                            reject: None,
                            promise: Some(p),
                        };
                        self.react(d, r);
                    }
                    None => self.resolve_promise(p, Value::Obj(ns)),
                },
            },
        }
    }
}

fn give_first(vm: &mut Vm, c: crate::vm::Call) -> Res {
    Ok(match vm.heap.kind(c.callee) {
        Kind::Native(n) => n.data[0].clone(),
        _ => Value::Undefined,
    })
}
