use crate::heap::Flags;
use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::{Key, Obj, Str, Value};
use crate::vm::{Call, Vm};

pub fn install(vm: &mut Vm) {
    let j = vm.plain_object();
    vm.tag(j, "JSON");
    vm.methods(j, &[("parse", 2, parse), ("stringify", 3, stringify)]);
    vm.set_global_value("JSON", Value::Obj(j));
}

struct Parser<'a> {
    s: &'a [u16],
    at: usize,
    depth: u32,
}

const MAX_DEPTH: u32 = 5000;

impl Vm {
    pub fn parse_json(&mut self, s: &Str) -> Res {
        let units = s.to_units();
        let mut p = Parser { s: &units, at: 0, depth: 0 };
        p.space();
        let v = p.value(self)?;
        p.space();
        if p.at < units.len() { Err(p.fail(self)) } else { Ok(v) }
    }

    pub fn to_json(&mut self, v: &Value) -> Res<Option<String>> {
        let mut w = Writer {
            out: Vec::new(),
            indent: Vec::new(),
            level: 0,
            replacer: Value::Undefined,
            only: None,
            stack: Vec::new(),
        };
        let holder = self.plain_object();
        let empty = self.heap.key("");
        self.heap.put(holder, empty, v.clone(), Flags::ALL);
        Ok(w.write(self, holder, empty, v.clone())?.then(|| String::from_utf16_lossy(&w.out)))
    }
}

impl Parser<'_> {
    fn peek(&self) -> u16 {
        self.s.get(self.at).copied().unwrap_or(0)
    }

    fn space(&mut self) {
        while matches!(self.peek(), 9 | 10 | 13 | 32) && self.at < self.s.len() {
            self.at += 1;
        }
    }

    fn fail(&self, vm: &mut Vm) -> Value {
        if self.at >= self.s.len() {
            return vm.syntax_error("Unexpected end of JSON input");
        }
        let c = String::from_utf16_lossy(&self.s[self.at..self.at + 1]);
        vm.syntax_error(&format!("Unexpected token '{c}' in JSON at position {}", self.at))
    }

    fn word(&mut self, vm: &mut Vm, w: &str, v: Value) -> Res {
        if self.s[self.at..].iter().take(w.len()).copied().eq(w.encode_utf16()) {
            self.at += w.len();
            return Ok(v);
        }
        Err(self.fail(vm))
    }

    fn value(&mut self, vm: &mut Vm) -> Res {
        match char::from_u32(u32::from(self.peek())).unwrap_or(' ') {
            '"' => self.string(vm).map(Value::Str),
            '{' | '[' => {
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return Err(vm.range_error("Maximum call stack size exceeded"));
                }
                let r = if self.peek() == 91 { self.array(vm) } else { self.object(vm) };
                self.depth -= 1;
                r
            }
            't' => self.word(vm, "true", Value::Bool(true)),
            'f' => self.word(vm, "false", Value::Bool(false)),
            'n' => self.word(vm, "null", Value::Null),
            '-' | '0'..='9' => self.number(vm),
            _ => Err(self.fail(vm)),
        }
    }

    fn number(&mut self, vm: &mut Vm) -> Res {
        let start = self.at;
        let digits = |p: &mut Self| {
            let from = p.at;
            while (48..58).contains(&p.peek()) {
                p.at += 1;
            }
            p.at > from
        };
        if self.peek() == 45 {
            self.at += 1;
        }
        if self.peek() == 48 {
            self.at += 1;
        } else if !digits(self) {
            return Err(self.fail(vm));
        }
        if self.peek() == 46 {
            self.at += 1;
            if !digits(self) {
                return Err(self.fail(vm));
            }
        }
        if matches!(self.peek(), 69 | 101) {
            self.at += 1;
            if matches!(self.peek(), 43 | 45) {
                self.at += 1;
            }
            if !digits(self) {
                return Err(self.fail(vm));
            }
        }
        let text: String = self.s[start..self.at].iter().map(|u| *u as u8 as char).collect();
        Ok(Value::Num(text.parse().unwrap_or(f64::NAN)))
    }

    fn string(&mut self, vm: &mut Vm) -> Res<Str> {
        self.at += 1;
        let start = self.at;
        while self.at < self.s.len() && !matches!(self.peek(), 34 | 92 | 0..32) {
            self.at += 1;
        }
        if self.peek() == 34 {
            self.at += 1;
            return Ok(Str::from_units(&self.s[start..self.at - 1]));
        }
        let mut out = self.s[start..self.at].to_vec();
        loop {
            if self.at >= self.s.len() {
                return Err(self.fail(vm));
            }
            let u = self.peek();
            self.at += 1;
            match u {
                34 => return Ok(Str::from_units(&out)),
                0..32 => {
                    self.at -= 1;
                    return Err(self.fail(vm));
                }
                92 => {
                    let e = self.peek();
                    self.at += 1;
                    out.push(match e {
                        34 | 47 | 92 => e,
                        98 => 8,
                        102 => 12,
                        110 => 10,
                        114 => 13,
                        116 => 9,
                        117 => {
                            let hex = self.s.get(self.at..self.at + 4).and_then(|h| String::from_utf16(h).ok());
                            let hex = hex.filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()));
                            let Some(v) = hex.and_then(|h| u16::from_str_radix(&h, 16).ok()) else {
                                return Err(self.fail(vm));
                            };
                            self.at += 4;
                            v
                        }
                        _ => {
                            self.at -= 1;
                            return Err(self.fail(vm));
                        }
                    });
                }
                u => out.push(u),
            }
        }
    }

    fn array(&mut self, vm: &mut Vm) -> Res {
        self.at += 1;
        self.space();
        let mut items = Vec::new();
        if self.peek() == 93 {
            self.at += 1;
            return Ok(Value::Obj(vm.new_array(items)));
        }
        loop {
            self.space();
            items.push(self.value(vm)?);
            self.space();
            self.at += 1;
            match self.s.get(self.at - 1) {
                Some(44) => {}
                Some(93) => {
                    vm.heap.debt += items.len() * size_of::<Value>();
                    return Ok(Value::Obj(vm.new_array(items)));
                }
                _ => {
                    self.at -= 1;
                    return Err(self.fail(vm));
                }
            }
        }
    }

    fn object(&mut self, vm: &mut Vm) -> Res {
        self.at += 1;
        let o = vm.plain_object();
        self.space();
        if self.peek() == 125 {
            self.at += 1;
            return Ok(Value::Obj(o));
        }
        loop {
            self.space();
            if self.peek() != 34 {
                return Err(self.fail(vm));
            }
            let name = self.string(vm)?;
            self.space();
            if self.peek() != 58 {
                return Err(self.fail(vm));
            }
            self.at += 1;
            self.space();
            let v = self.value(vm)?;
            let key = vm.heap.atoms.key(&name);
            vm.heap.put(o, key, v, Flags::ALL);
            self.space();
            self.at += 1;
            match self.s.get(self.at - 1) {
                Some(44) => {}
                Some(125) => return Ok(Value::Obj(o)),
                _ => {
                    self.at -= 1;
                    return Err(self.fail(vm));
                }
            }
        }
    }
}

fn parse(vm: &mut Vm, c: Call) -> Res {
    let (s, f) = (vm.arg(c, 0), vm.arg(c, 1));
    let s = vm.to_str(&s)?;
    let v = vm.parse_json(&s)?;
    if !vm.is_callable(&f) {
        return Ok(v);
    }
    let holder = vm.plain_object();
    let empty = vm.heap.key("");
    vm.heap.put(holder, empty, v, Flags::ALL);
    revive(vm, holder, empty, &f, 0)
}

fn revive(vm: &mut Vm, holder: Obj, key: Key, f: &Value, depth: u32) -> Res {
    if depth > 1000 {
        return Err(vm.range_error("Maximum call stack size exceeded"));
    }
    let v = vm.get(holder, key)?;
    if let Value::Obj(o) = v {
        let keys = if super::array::is_array_value(vm, &v) {
            let n = vm.length(o)?;
            (0..n).map(|i| vm.index_key(i)).collect()
        } else {
            vm.enumerable_names(o)?
        };
        for key in keys {
            let new = revive(vm, o, key, f, depth + 1)?;
            if new.is_undefined() {
                vm.delete(o, key)?;
            } else {
                vm.define(o, key, &crate::props::Descriptor::data(new, Flags::ALL))?;
            }
        }
    }
    let name = vm.key_value(key);
    vm.call(f, Value::Obj(holder), &[name, v])
}

struct Writer {
    out: Vec<u16>,
    indent: Vec<u16>,
    level: usize,
    replacer: Value,
    /// Names to include, if there is a list.
    only: Option<Vec<Key>>,
    stack: Vec<Obj>,
}

impl Writer {
    fn text(&mut self, s: &str) {
        self.out.extend(s.encode_utf16());
    }

    fn quote(&mut self, s: &Str) {
        self.out.push(34);
        let units = s.to_units();
        for (i, u) in units.iter().enumerate() {
            match u {
                34 => self.text("\\\""),
                92 => self.text("\\\\"),
                8 => self.text("\\b"),
                9 => self.text("\\t"),
                10 => self.text("\\n"),
                12 => self.text("\\f"),
                13 => self.text("\\r"),
                0..32 => self.text(&format!("\\u{u:04x}")),
                0xD800..0xDC00 if units.get(i + 1).is_some_and(|n| (0xDC00..0xE000).contains(n)) => self.out.push(*u),
                0xDC00..0xE000 if i > 0 && (0xD800..0xDC00).contains(&units[i - 1]) => self.out.push(*u),
                0xD800..0xE000 => self.text(&format!("\\u{u:04x}")),
                u => self.out.push(*u),
            }
        }
        self.out.push(34);
    }

    fn line(&mut self) {
        if !self.indent.is_empty() {
            self.out.push(10);
            for _ in 0..self.level {
                self.out.extend_from_slice(&self.indent.clone());
            }
        }
    }

    /// Returns false for what cannot be written, such as functions.
    fn write(&mut self, vm: &mut Vm, holder: Obj, key: Key, mut v: Value) -> Res<bool> {
        if matches!(v, Value::Obj(_) | Value::BigInt(_)) {
            let f = vm.get_v(&v, k::TO_JSON)?;
            if vm.is_callable(&f) {
                let name = vm.key_value(key);
                v = vm.call(&f, v, &[name])?;
            }
        }
        if !self.replacer.is_undefined() {
            let name = vm.key_value(key);
            let f = self.replacer.clone();
            v = vm.call(&f, Value::Obj(holder), &[name, v])?;
        }
        if let Value::Obj(o) = v
            && let Kind::Primitive(p) = vm.heap.kind(o)
        {
            v = match p.clone() {
                Value::Num(_) => Value::Num(vm.to_number(&v)?),
                Value::Str(_) => Value::Str(vm.to_str(&v)?),
                p => p,
            };
        }
        match v {
            Value::Null => self.text("null"),
            Value::Bool(b) => self.text(if b { "true" } else { "false" }),
            Value::Num(n) if n.is_finite() => {
                let s = vm.number_string(n);
                self.out.extend(s.units());
            }
            Value::Num(_) => self.text("null"),
            Value::Str(s) => self.quote(&s),
            Value::BigInt(_) => return Err(vm.type_error("Do not know how to serialize a BigInt")),
            Value::Obj(o) if !vm.heap.kind(o).is_callable() => self.object(vm, o)?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn object(&mut self, vm: &mut Vm, o: Obj) -> Res<()> {
        if self.stack.contains(&o) {
            return Err(vm.type_error("Converting circular structure to JSON"));
        }
        if self.stack.len() > 1000 {
            return Err(vm.range_error("Maximum call stack size exceeded"));
        }
        if self.out.len() > crate::value::MAX_STRING {
            return Err(vm.range_error("Invalid string length"));
        }
        self.stack.push(o);
        self.level += 1;
        let is_array = super::array::is_array_value(vm, &Value::Obj(o));
        self.out.push(if is_array { 91 } else { 123 });
        let mut first = true;
        if is_array {
            for i in 0..vm.length(o)? {
                if !std::mem::take(&mut first) {
                    self.out.push(44);
                }
                self.line();
                let key = vm.index_key(i);
                let v = vm.get_index(o, i)?;
                if !self.write(vm, o, key, v)? {
                    self.text("null");
                }
            }
        } else {
            let keys = match &self.only {
                Some(k) => k.clone(),
                None => vm.enumerable_names(o)?,
            };
            for key in keys {
                let v = vm.get(o, key)?;
                let before = self.out.len();
                if !first {
                    self.out.push(44);
                }
                self.line();
                let name = vm.heap.atoms.text(key);
                self.quote(&name);
                self.out.push(58);
                if !self.indent.is_empty() {
                    self.out.push(32);
                }
                if self.write(vm, o, key, v)? {
                    first = false;
                } else {
                    self.out.truncate(before);
                }
            }
        }
        self.level -= 1;
        self.stack.pop();
        if !first {
            self.line();
        }
        self.out.push(if is_array { 93 } else { 125 });
        Ok(())
    }
}

fn stringify(vm: &mut Vm, c: Call) -> Res {
    let (v, replacer, space) = (vm.arg(c, 0), vm.arg(c, 1), vm.arg(c, 2));
    let mut w = Writer {
        out: Vec::new(),
        indent: Vec::new(),
        level: 0,
        replacer: Value::Undefined,
        only: None,
        stack: Vec::new(),
    };
    if vm.is_callable(&replacer) {
        w.replacer = replacer;
    } else if super::array::is_array_value(vm, &replacer) {
        let mut keys = Vec::new();
        for v in vm.list(&replacer)? {
            if matches!(v, Value::Str(_) | Value::Num(_)) || v.as_obj().is_some() {
                let key = vm.to_key(&v)?;
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
        w.only = Some(keys);
    }
    let space = match &space {
        Value::Obj(o) if matches!(vm.heap.kind(*o), Kind::Primitive(_)) => vm.to_primitive(&space, "number")?,
        v => v.clone(),
    };
    match space {
        Value::Num(n) => w.indent = vec![32; n.clamp(0.0, 10.0) as usize],
        Value::Str(s) => w.indent = s.units().take(10).collect(),
        _ => {}
    }
    let holder = vm.new_object(Proto::Object, Kind::Ordinary);
    let empty = vm.heap.key("");
    vm.heap.put(holder, empty, v.clone(), Flags::ALL);
    Ok(if w.write(vm, holder, empty, v)? { Value::Str(Str::from_units(&w.out)) } else { Value::Undefined })
}
