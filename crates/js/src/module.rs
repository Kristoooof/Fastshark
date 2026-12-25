//! Modules: finding, connecting and running them. Where their text comes from
//! is up to the embedding program.

use crate::code::{Code, ModuleInfo, Source};
use crate::heap::Flags;
use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::{CellId, HashMap, Key, Obj, Str, Value};
use crate::vm::{Call, Vm};
use std::rc::Rc;
use std::sync::Arc;

pub struct Module {
    pub url: String,
    /// See `Vm::in_realm`.
    pub(crate) realm: u32,
    /// Missing for modules that only are data.
    pub code: Option<Rc<Unlinked>>,
    pub cells: HashMap<u32, CellId>,
    pub namespace: Option<Obj>,
    pub meta: Option<Obj>,
    /// Addresses of the modules it imports, by the name in the source.
    pub requests: HashMap<String, String>,
    status: Status,
    error: Option<Value>,
    /// Where the walk through the modules met it, and the first one of its
    /// circle that is known.
    met: (u32, u32),
    /// The module by which its circle was entered.
    root: u32,
    /// Set while it, or something it needs, waits for a promise: the modules
    /// go on in this order.
    order: Option<u64>,
    /// Modules that wait for this one, and for how many this one waits.
    parents: Vec<u32>,
    pending: u32,
    /// Settled when it has run.
    promise: Option<Obj>,
    /// The statements, stopped before the first one, and their promise.
    body: Option<(Obj, Obj)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    New,
    Linked,
    Evaluating,
    Waiting,
    Evaluated,
}

impl Module {
    pub(crate) fn trace(&self, m: &mut crate::heap::Marker) {
        self.cells.values().for_each(|c| m.cell(*c));
        let body = self.body.into_iter().flat_map(|b| [b.0, b.1]);
        [self.namespace, self.meta, self.promise].into_iter().flatten().chain(body).for_each(|o| m.object(o));
        self.error.iter().for_each(|e| m.value(e));
        self.code.iter().for_each(|c| trace_code(c, m));
    }

    /// Its world is gone. Only its number stays.
    pub(crate) fn forget(&mut self) {
        (self.realm, self.code, self.namespace, self.meta) = (u32::MAX, None, None, None);
        (self.error, self.promise, self.body) = (None, None, None);
        self.url = String::new();
        self.cells = HashMap::default();
        self.requests = HashMap::default();
    }

    fn info(&self) -> Option<&ModuleInfo> {
        self.code.as_ref()?.code.module.as_deref()
    }

    fn waits(&self) -> bool {
        self.info().is_some_and(|i| i.waits)
    }
}

/// Where the value of an export is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Found {
    Slot(u32, u32),
    Namespace(u32),
    /// Several modules offer different things.
    Ambiguous,
}

/// Name and type of a request: `import … with {type: "json"}` asks for
/// `name\0json`.
pub fn request_parts(request: &str) -> (&str, Option<&str>) {
    request.split_once('\0').map_or((request, None), |(n, t)| (n, Some(t)))
}

impl Vm {
    /// Adds a module. Returns its number and the names of those it needs.
    pub fn add_module(&mut self, url: &str, text: &str) -> Res<(u32, Vec<String>)> {
        if let Some(i) = self.find_module(url) {
            return Ok((i, Vec::new()));
        }
        let code = self.compile(&Source::new(url, text), true)?;
        self.add_module_code(url, &code)
    }

    pub fn add_module_code(&mut self, url: &str, code: &Arc<Code>) -> Res<(u32, Vec<String>)> {
        let id = self.modules.len() as u32;
        let linked = self.link(code, Some(id));
        let requests: Vec<String> = code.module.iter().flat_map(|m| &m.requests).map(|r| r.to_string()).collect();
        self.push_module(url, Some(linked), Status::New);
        Ok((id, requests))
    }

    /// A module whose only export is a value.
    pub fn add_value_module(&mut self, url: &str, v: Value) -> u32 {
        if let Some(i) = self.find_module(url) {
            return i;
        }
        let id = self.modules.len() as u32;
        let cell = self.heap.new_cell(v);
        self.push_module(url, None, Status::Evaluated);
        self.modules[id as usize].cells.insert(0, cell);
        id
    }

    pub fn add_json_module(&mut self, url: &str, text: &str) -> Res<u32> {
        let v = self.parse_json(&Str::new(text))?;
        Ok(self.add_value_module(url, v))
    }

    fn push_module(&mut self, url: &str, code: Option<Rc<Unlinked>>, status: Status) {
        let root = self.modules.len() as u32;
        self.modules.push(Module {
            url: url.into(),
            realm: self.realm,
            code,
            cells: HashMap::default(),
            namespace: None,
            meta: None,
            requests: HashMap::default(),
            status,
            error: None,
            met: (0, 0),
            root,
            order: None,
            parents: Vec::new(),
            pending: 0,
            promise: None,
            body: None,
        });
    }

    pub fn find_module(&self, url: &str) -> Option<u32> {
        self.modules.iter().position(|m| m.url == url && m.realm == self.realm).map(|i| i as u32)
    }

    /// Which module `name` means inside of module `m`.
    fn requested(&mut self, m: u32, name: &str) -> Res<u32> {
        let url = self.modules[m as usize].requests.get(name).cloned();
        let found = url.as_ref().and_then(|u| self.find_module(u));
        let name = request_parts(name).0;
        found.ok_or_else(|| self.type_error(&format!("Failed to resolve module specifier '{name}'")))
    }

    fn needs(&mut self, m: u32) -> Res<Vec<u32>> {
        let names = self.modules[m as usize].info().map(|i| i.requests.clone()).unwrap_or_default();
        names.iter().map(|n| self.requested(m, n)).collect()
    }

    // ---- Connecting ----

    /// Creates the variables of a module and all it needs, and connects their
    /// imports.
    pub fn link_module(&mut self, m: u32) -> Res<()> {
        let (mut order, mut todo) = (Vec::new(), vec![m]);
        while let Some(m) = todo.pop() {
            if self.modules[m as usize].status != Status::New || order.contains(&m) {
                continue;
            }
            order.push(m);
            let mut needs = self.needs(m)?;
            needs.reverse();
            todo.extend(needs);
        }
        // Everything has to be there before anything is changed.
        let mut connections = Vec::new();
        for m in &order {
            let m = *m;
            let Some(code) = self.modules[m as usize].code.clone() else { continue };
            let Some(info) = &code.code.module else { continue };
            for (name, source, imported) in &info.indirect {
                if imported.is_some()
                    && self.find_export(m, name, &mut Vec::new())?.is_none_or(|f| f == Found::Ambiguous)
                {
                    return Err(self.no_export(source, name));
                }
            }
            for (source, name, slot) in &info.imports {
                let from = self.requested(m, source)?;
                let found = match name {
                    Some(n) => match self.find_export(from, n, &mut Vec::new())? {
                        Some(f) if f != Found::Ambiguous => f,
                        _ => return Err(self.no_export(source, n)),
                    },
                    None => Found::Namespace(from),
                };
                connections.push((m, *slot, found));
            }
        }
        for m in &order {
            self.make_variables(*m);
        }
        for (m, slot, found) in &connections {
            if let Found::Namespace(_) = found {
                let c = self.heap.new_cell(Value::Empty);
                self.modules[*m as usize].cells.insert(*slot, c);
            }
        }
        for (m, slot, found) in connections {
            match found {
                Found::Namespace(from) => {
                    let ns = self.namespace(from)?;
                    let c = self.modules[m as usize].cells[&slot];
                    self.heap.set_cell(c, Value::Obj(ns));
                }
                Found::Slot(from, s) => {
                    if let Some(c) = self.modules[from as usize].cells.get(&s).copied() {
                        self.modules[m as usize].cells.insert(slot, c);
                    }
                }
                Found::Ambiguous => {}
            }
        }
        for m in order {
            self.modules[m as usize].status = Status::Linked;
            // This only defines functions.
            let Some(code) = self.modules[m as usize].code.clone() else { continue };
            let f = self.closure_from(code);
            self.ready = None;
            let p = self.call(&Value::Obj(f), Value::Undefined, &[])?;
            self.modules[m as usize].body = self.ready.take().zip(p.as_obj());
        }
        Ok(())
    }

    fn no_export(&mut self, source: &str, name: &str) -> Value {
        let source = request_parts(source).0;
        self.syntax_error(&format!("The requested module '{source}' does not provide an export named '{name}'"))
    }

    fn make_variables(&mut self, m: u32) {
        let Some(code) = self.modules[m as usize].code.clone() else { return };
        let Some(info) = &code.code.module else { return };
        for slot in info.exports.iter().map(|e| e.1).chain(info.lexicals.iter().copied()) {
            let known = self.modules[m as usize].cells.contains_key(&slot);
            if known || !code.code.boxed.contains(&slot) || info.imports.iter().any(|i| i.2 == slot) {
                continue;
            }
            let v = if info.lexicals.contains(&slot) { Value::Empty } else { Value::Undefined };
            let c = self.heap.new_cell(v);
            self.modules[m as usize].cells.insert(slot, c);
        }
    }

    /// `ResolveExport` of the standard.
    fn find_export(&mut self, m: u32, name: &str, seen: &mut Vec<(u32, String)>) -> Res<Option<Found>> {
        if seen.iter().any(|s| s.0 == m && s.1 == name) {
            return Ok(None);
        }
        seen.push((m, name.to_string()));
        let Some(code) = self.modules[m as usize].code.clone() else {
            return Ok((name == "default").then_some(Found::Slot(m, 0)));
        };
        let Some(info) = &code.code.module else { return Ok(None) };
        if let Some((_, slot)) = info.exports.iter().find(|e| &*e.0 == name) {
            // An import that is exported again leads further.
            if let Some((source, imported, _)) = info.imports.iter().find(|i| i.2 == *slot) {
                let from = self.requested(m, source)?;
                return match imported {
                    Some(n) => self.find_export(from, n, seen),
                    None => Ok(Some(Found::Namespace(from))),
                };
            }
            return Ok(Some(Found::Slot(m, *slot)));
        }
        if let Some((_, source, imported)) = info.indirect.iter().find(|e| &*e.0 == name) {
            let from = self.requested(m, source)?;
            return match imported {
                Some(n) => self.find_export(from, n, seen),
                None => Ok(Some(Found::Namespace(from))),
            };
        }
        let mut found = None;
        if name != "default" {
            for s in &info.stars {
                let from = self.requested(m, s)?;
                match self.find_export(from, name, seen)? {
                    None => {}
                    Some(Found::Ambiguous) => return Ok(Some(Found::Ambiguous)),
                    f if found.is_none() => found = f,
                    f if f != found => return Ok(Some(Found::Ambiguous)),
                    _ => {}
                }
            }
        }
        Ok(found)
    }

    fn export_names(&mut self, m: u32, seen: &mut Vec<u32>, out: &mut Vec<String>) -> Res<()> {
        if seen.contains(&m) {
            return Ok(());
        }
        seen.push(m);
        let Some(code) = self.modules[m as usize].code.clone() else {
            out.push("default".into());
            return Ok(());
        };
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
        self.export_names(m, &mut Vec::new(), &mut names)?;
        names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        names.dedup();
        let mut all: Vec<(Key, CellId)> = Vec::new();
        for n in names {
            let cell = match self.find_export(m, &n, &mut Vec::new())? {
                Some(Found::Slot(m, slot)) => self.modules[m as usize].cells.get(&slot).copied(),
                Some(Found::Namespace(m)) => {
                    let ns = self.namespace(m)?;
                    Some(self.heap.new_cell(Value::Obj(ns)))
                }
                _ => None,
            };
            if let Some(c) = cell {
                all.push((self.heap.key(&n), c));
            }
        }
        if let Kind::Namespace(list) = self.heap.kind_mut(o) {
            **list = all;
        }
        self.heap.put(o, k::TO_STRING_TAG, Value::str("Module"), Flags::NONE);
        self.heap.get_mut(o).extensible = false;
        Ok(o)
    }

    // ---- Running ----

    /// Runs a module after those it needs. Gives a promise if something has to
    /// wait.
    pub fn run_module(&mut self, m: u32) -> Res<Option<Obj>> {
        self.link_module(m)?;
        let p = self.evaluate_module(m);
        let Some(state) = self.promise_mut(p) else { return Ok(None) };
        match state.state {
            PromiseState::Fulfilled => Ok(None),
            PromiseState::Pending => Ok(Some(p)),
            PromiseState::Rejected => {
                state.handled = true;
                Err(state.value.clone())
            }
        }
    }

    fn module(&mut self, m: u32) -> &mut Module {
        &mut self.modules[m as usize]
    }

    /// Starts to run a module that is connected already.
    pub fn evaluate_module(&mut self, m: u32) -> Obj {
        let m = match self.module(m).status {
            Status::Waiting | Status::Evaluated => self.module(m).root,
            _ => m,
        };
        if let Some(p) = self.module(m).promise {
            return p;
        }
        let p = self.new_promise();
        self.module(m).promise = Some(p);
        let mut stack = Vec::new();
        match self.evaluate(m, &mut stack, &mut 0) {
            Ok(()) => {
                if self.module(m).order.is_none() {
                    self.resolve_promise(p, Value::Undefined);
                }
            }
            Err(e) => {
                for m in stack {
                    let module = self.module(m);
                    module.status = Status::Evaluated;
                    module.error = Some(e.clone());
                }
                self.reject_promise(p, e);
            }
        }
        p
    }

    fn evaluate(&mut self, m: u32, stack: &mut Vec<u32>, count: &mut u32) -> Res<()> {
        let module = self.module(m);
        match module.status {
            Status::Waiting | Status::Evaluated => return module.error.clone().map_or(Ok(()), Err),
            Status::Evaluating | Status::New => return Ok(()),
            Status::Linked => {}
        }
        module.status = Status::Evaluating;
        module.met = (*count, *count);
        module.pending = 0;
        *count += 1;
        stack.push(m);
        for next in self.needs(m)? {
            self.breathe()?;
            self.evaluate(next, stack, count)?;
            let mut next = next;
            if self.module(next).status == Status::Evaluating {
                let first = self.module(next).met.1;
                let own = &mut self.module(m).met.1;
                *own = first.min(*own);
            } else {
                next = self.module(next).root;
                if let Some(e) = self.module(next).error.clone() {
                    return Err(e);
                }
            }
            if self.module(next).order.is_some() {
                self.module(next).parents.push(m);
                self.module(m).pending += 1;
            }
        }
        if self.module(m).pending > 0 || self.module(m).waits() {
            self.waiting_modules += 1;
            self.module(m).order = Some(self.waiting_modules);
            if self.module(m).pending == 0 {
                self.execute_waiting(m);
            }
        } else {
            self.execute_module(m)?;
        }
        if self.module(m).met.0 == self.module(m).met.1 {
            while let Some(x) = stack.pop() {
                let module = self.module(x);
                module.status = if module.order.is_some() { Status::Waiting } else { Status::Evaluated };
                module.root = m;
                if x == m {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Runs the statements, and returns their promise.
    fn body_of(&mut self, m: u32) -> Res<Option<Obj>> {
        let Some((g, p)) = self.module(m).body.take() else { return Ok(None) };
        self.keep(Value::Obj(p));
        self.resume_async(g, 0, Value::Undefined);
        Ok(Some(p))
    }

    /// Runs a module that never waits.
    fn execute_module(&mut self, m: u32) -> Res<()> {
        if let Some(p) = self.body_of(m)?
            && let Some(p) = self.promise_mut(p)
            && p.state == PromiseState::Rejected
        {
            p.handled = true;
            return Err(p.value.clone());
        }
        Ok(())
    }

    /// Runs one that may wait, and goes on with others when it is done.
    fn execute_waiting(&mut self, m: u32) {
        let data = |vm: &mut Vm, f| vm.native_with("", 1, f, vec![Value::from(m as usize)]);
        let fulfilled = data(self, |vm, c| {
            let m = number_of(vm, c);
            vm.module_done(m);
            Ok(Value::Undefined)
        });
        let rejected = data(self, |vm, c| {
            let (m, e) = (number_of(vm, c), vm.arg(c, 0));
            vm.module_failed(m, &e);
            Ok(Value::Undefined)
        });
        match self.body_of(m) {
            Ok(Some(p)) => {
                let r = Reaction::Then {
                    fulfilled: Some(fulfilled),
                    rejected: Some(rejected),
                    resolve: None,
                    reject: None,
                    promise: None,
                };
                self.react(p, r);
            }
            Ok(None) => self.module_done(m),
            Err(e) => self.module_failed(m, &e),
        }
    }

    fn finish_module(&mut self, m: u32) {
        let module = self.module(m);
        module.order = None;
        module.status = Status::Evaluated;
        if let Some(p) = module.promise {
            self.resolve_promise(p, Value::Undefined);
        }
    }

    fn module_done(&mut self, m: u32) {
        if self.module(m).status == Status::Evaluated {
            return;
        }
        self.finish_module(m);
        let mut ready = Vec::new();
        self.ready_parents(m, &mut ready);
        ready.sort_by_key(|m| self.modules[*m as usize].order);
        for m in ready {
            if self.module(m).status == Status::Evaluated {
                continue;
            }
            if self.module(m).waits() {
                self.execute_waiting(m);
                continue;
            }
            match self.execute_module(m) {
                Ok(()) => self.finish_module(m),
                Err(e) => self.module_failed(m, &e),
            }
        }
    }

    /// Modules that waited only for `m`.
    fn ready_parents(&mut self, m: u32, out: &mut Vec<u32>) {
        for p in self.module(m).parents.clone() {
            let root = self.module(p).root;
            if out.contains(&p) || self.module(root).error.is_some() {
                continue;
            }
            let parent = self.module(p);
            parent.pending = parent.pending.saturating_sub(1);
            if parent.pending == 0 {
                let waits = parent.waits();
                out.push(p);
                if !waits {
                    self.ready_parents(p, out);
                }
            }
        }
    }

    fn module_failed(&mut self, m: u32, e: &Value) {
        let module = self.module(m);
        if module.status == Status::Evaluated {
            return;
        }
        module.error = Some(e.clone());
        module.status = Status::Evaluated;
        module.order = None;
        let (promise, parents) = (module.promise, module.parents.clone());
        if let Some(p) = promise {
            self.reject_promise(p, e.clone());
        }
        parents.into_iter().for_each(|p| self.module_failed(p, e));
    }

    pub(crate) fn import_meta(&mut self, m: Option<u32>) -> Value {
        let Some(m) = m else { return Value::Undefined };
        if let Some(o) = self.modules[m as usize].meta {
            return Value::Obj(o);
        }
        let o = self.alloc(None, Kind::Ordinary);
        let url = Value::str(&self.modules[m as usize].url.clone());
        self.heap.put(o, k::URL, url, Flags::ALL);
        self.modules[m as usize].meta = Some(o);
        Value::Obj(o)
    }

    pub(crate) fn import_dynamic(&mut self, v: &Value, options: &Value, m: Option<u32>) -> Res {
        let p = self.new_promise();
        let request = self.to_str(v).and_then(|s| {
            let kind = self.import_type(options)?;
            Ok(s.to_text() + &kind.map_or(String::new(), |k| format!("\0{k}")))
        });
        match (request, self.importer) {
            (Err(e), _) => self.reject_promise(p, e),
            (Ok(s), Some(import)) => import(self, s, m, p),
            (Ok(_), None) => {
                let e = self.error(Proto::TypeError, "import() is not available here");
                self.reject_promise(p, e);
            }
        }
        Ok(Value::Obj(p))
    }

    /// Reads `{with: {type: "json"}}`.
    fn import_type(&mut self, options: &Value) -> Res<Option<String>> {
        if options.is_undefined() {
            return Ok(None);
        }
        let Value::Obj(options) = options else { return Err(self.type_error("import options must be an object")) };
        let key = self.heap.key("with");
        let list = match self.get(*options, key)? {
            Value::Undefined => return Ok(None),
            Value::Obj(o) => o,
            _ => return Err(self.type_error("import attributes must be an object")),
        };
        let mut all = Vec::new();
        for key in self.enumerable_names(list)? {
            let name = self.heap.atoms.text(key).to_text();
            let Value::Str(s) = self.get(list, key)? else {
                return Err(self.type_error("import attributes must be strings"));
            };
            all.push((name, s.to_text()));
        }
        if let Some((name, _)) = all.iter().find(|a| a.0 != "type") {
            return Err(self.type_error(&format!("Import attribute '{name}' is not supported")));
        }
        Ok(all.pop().map(|a| a.1))
    }

    /// Finishes an `import()`: the module and all it needs are there.
    pub fn finish_import(&mut self, m: u32, p: Obj) {
        // Nothing runs before the script that asked for it has ended.
        let now = self.new_promise();
        self.resolve_promise(now, Value::Undefined);
        let data = vec![Value::from(m as usize), Value::Obj(p)];
        let start = self.native_with(
            "",
            0,
            |vm, c| {
                let m = number_of(vm, c);
                if let Kind::Native(n) = vm.heap.kind(c.callee)
                    && let Some(Value::Obj(p)) = n.data.get(1)
                {
                    let p = *p;
                    vm.start_import(m, p);
                }
                Ok(Value::Undefined)
            },
            data,
        );
        let r = Reaction::Then { fulfilled: Some(start), rejected: None, resolve: None, reject: None, promise: None };
        self.react(now, r);
    }

    fn start_import(&mut self, m: u32, p: Obj) {
        if let Err(e) = self.link_module(m) {
            return self.reject_promise(p, e);
        }
        let done = self.evaluate_module(m);
        let give = self.native_with(
            "",
            0,
            |vm, c| {
                let m = number_of(vm, c);
                vm.namespace(m).map(Value::Obj)
            },
            vec![Value::from(m as usize)],
        );
        let r = Reaction::Then { fulfilled: Some(give), rejected: None, resolve: None, reject: None, promise: Some(p) };
        self.react(done, r);
    }
}

/// The module that a function was made for.
fn number_of(vm: &Vm, c: Call) -> u32 {
    match vm.heap.kind(c.callee) {
        Kind::Native(n) => match n.data.first() {
            Some(Value::Num(n)) => *n as u32,
            _ => 0,
        },
        _ => 0,
    }
}
