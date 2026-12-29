//! Shaders and what they are given.

use super::*;

impl Machine {
    pub(super) fn attach(&mut self, p: Id, s: Id) -> Done {
        let x = self.shader(s).ok_or(OPERATION)?;
        let (i, shader) = (usize::from(!x.vertex), x.name);
        let p = self.program_mut(p).ok_or(OPERATION)?;
        if p.shaders[i] != 0 {
            return Err(OPERATION);
        }
        p.shaders[i] = s;
        let p = p.name;
        self.gl.attach_shader(p, shader);
        Ok(())
    }

    pub(super) fn compile(&mut self, id: Id) -> Done {
        let (allowed, colors) = (self.allowed, self.limits.colors as u32);
        let s = self.shader(id).ok_or(OPERATION)?;
        let (name, made) = (s.name, glsl::translate(&s.text, s.vertex, allowed, colors));
        let (compiled, log) = match made {
            Err(log) => (false, log),
            Ok(text) => {
                self.gl.shader_source(name, &text);
                self.gl.compile_shader(name);
                (self.gl.shader_number(name, 0x8B81) != 0, glsl::log(&self.gl.shader_log(name)))
            }
        };
        let s = self.shader_mut(id).ok_or(OPERATION)?;
        (s.compiled, s.log) = (compiled, log);
        Ok(())
    }

    pub(super) fn link(&mut self, id: Id) -> Done {
        if self.is_capturing && self.program == id {
            return Err(OPERATION);
        }
        let p = self.program_of(id).ok_or(OPERATION)?;
        let is_new = |s: &Shader| s.text.trim_start().starts_with("#version 300");
        let (name, mut new) = (p.name, Program { linked: false, log: String::new(), ..Program::default() });
        let both = p.shaders.map(|s| self.shader(s));
        let wrong = match both {
            [Some(v), Some(f)] if !v.compiled || !f.compiled => "A shader is not compiled.",
            [Some(v), Some(f)] if is_new(v) != is_new(f) => "Versions of linked shaders have to match.",
            [Some(_), Some(_)] => "",
            _ => "Shaders are missing.",
        };
        if wrong.is_empty() {
            for (n, i) in &p.wanted {
                if let Ok(n) = CString::new(glsl::inside(n)) {
                    self.gl.bind_attribute(name, *i, &n);
                }
            }
            self.gl.link_program(name);
            new.linked = self.gl.program_number(name, 0x8B82) != 0;
            new.log = glsl::log(&self.gl.program_log(name));
        } else {
            new.log = wrong.into();
        }
        if new.linked {
            self.read_program(name, &mut new);
            new.captures = !p.varyings.is_empty();
        }
        let p = self.program_mut(id).ok_or(OPERATION)?;
        let old = std::mem::replace(p, new);
        p.links = old.links + 1;
        (p.name, p.shaders, p.wanted, p.varyings, p.gone) = (old.name, old.shaders, old.wanted, old.varyings, old.gone);
        Ok(())
    }

    /// Finds out what a program has.
    pub(super) fn read_program(&self, p: u32, new: &mut Program) {
        let gl = &self.gl;
        for i in 0..gl.program_number(p, 0x8B89).clamp(0, 256) as u32 {
            let a = gl.active_attribute(p, i);
            let at = CString::new(a.name.as_str()).map_or(-1, |n| gl.attribute_location(p, &n));
            new.attributes.push((Active { name: glsl::outside(&a.name), ..a }, at));
        }
        for i in 0..gl.program_number(p, 0x8B86).clamp(0, 1 << 16) as u32 {
            let a = gl.active_uniform(p, i);
            let base = a.name.strip_suffix("[0]").unwrap_or(&a.name);
            let is_list = a.name.ends_with("[0]");
            for k in 0..a.size.clamp(1, 1 << 16) {
                let n = if is_list { format!("{base}[{k}]") } else { base.to_string() };
                let at = CString::new(n).map_or(-1, |n| gl.uniform_location(p, &n));
                if at < 0 {
                    continue;
                }
                new.places.insert(at, Uniform { size: (a.size - k) as usize, kind: a.kind });
                if sampled(a.kind).is_some() {
                    new.samplers.push((at, a.kind, 0));
                }
            }
            new.uniforms.push(Active { name: glsl::outside(&a.name), ..a });
        }
        for i in 0..gl.program_number(p, 0x8A36).clamp(0, BLOCKS as i32) as u32 {
            // All of them are at the first place until the page says more.
            gl.block_binding(p, i, 0);
            new.blocks.push((gl.block_numbers(p, i, 0x8A40, 1)[0].max(0) as usize, 0));
        }
    }

    pub(super) fn about_program(&self, op: Op, n: &[f64], data: &[u8]) -> Result<Answer, u32> {
        let u = |i: usize| n.get(i).map_or(0, |v| *v as i64 as u32);
        let one = |v: f64| Answer { numbers: vec![v], ..Answer::default() };
        let truth = |v: bool| one(f64::from(u8::from(v)));
        let told = |a: &Active| Answer {
            numbers: vec![a.size.into(), a.kind.into()],
            text: a.name.clone(),
            ..Answer::default()
        };
        let gl = &self.gl;
        if matches!(op, Op::getShaderParameter | Op::getShaderInfoLog) {
            let s = self.shader(u(0)).ok_or(OPERATION)?;
            return Ok(match (op, u(1)) {
                (Op::getShaderInfoLog, _) => Answer { text: s.log.clone(), ..Answer::default() },
                (_, 0x8B81) => truth(s.compiled),
                (_, 0x8B80) => truth(s.gone),
                (_, 0x8B4F) => one(if s.vertex { 0x8B31 } else { 0x8B30 }.into()),
                _ => return Err(ENUM),
            });
        }
        let p = self.program_of(u(0)).ok_or(OPERATION)?;
        let name = || CString::new(glsl::inside(&String::from_utf8_lossy(data))).map_err(|_| VALUE);
        Ok(match op {
            Op::getProgramInfoLog => Answer { text: p.log.clone(), ..Answer::default() },
            Op::getProgramParameter => match u(1) {
                0x8B82 => truth(p.linked),
                0x8B80 => truth(p.gone),
                0x8B83 => truth(gl.program_number(p.name, 0x8B83) != 0),
                0x8B85 => one(p.shaders.iter().filter(|s| **s != 0).count() as f64),
                0x8B89 => one(p.attributes.len() as f64),
                0x8B86 => one(p.uniforms.len() as f64),
                0x8A36 if self.second => one(p.blocks.len() as f64),
                0x8C83 if self.second => one(p.varyings.len() as f64),
                0x8C7F if self.second => one(gl.program_number(p.name, 0x8C7F).into()),
                _ => return Err(ENUM),
            },
            Op::getActiveAttrib => told(&p.attributes.get(u(1) as usize).ok_or(VALUE)?.0),
            Op::getActiveUniform => told(p.uniforms.get(u(1) as usize).ok_or(VALUE)?),
            _ if !p.linked => return Err(OPERATION),
            Op::getAttribLocation => {
                let n = String::from_utf8_lossy(data);
                one(p.attributes.iter().find(|a| a.0.name == n).map_or(-1, |a| a.1).into())
            }
            Op::getUniformLocation => {
                let at = gl.uniform_location(p.name, &name()?);
                let kind = p.places.get(&at).map_or(0, |x| x.kind);
                Answer { numbers: vec![at.into(), kind.into()], ..Answer::default() }
            }
            Op::getFragDataLocation => one(gl.output_location(p.name, &name()?).into()),
            Op::getUniform => {
                let at = u(1) as i32;
                let kind = p.places.get(&at).ok_or(OPERATION)?.kind;
                let ((numbers, a, b), (f, i, w)) = (shape(kind), gl.uniform_values(p.name, at));
                let k = 0..a * b;
                let numbers = match numbers {
                    0 => k.map(|x| f[x].into()).collect(),
                    2 => k.map(|x| w[x].into()).collect(),
                    _ => k.map(|x| i[x].into()).collect(),
                };
                Answer { numbers, text: kind.to_string(), ..Answer::default() }
            }
            Op::getTransformFeedbackVarying => {
                let i = u(1);
                p.varyings.get(i as usize).ok_or(VALUE)?;
                let a = gl.feedback_varying(p.name, i);
                told(&Active { name: glsl::outside(&a.name), ..a })
            }
            Op::getActiveUniformBlockName => {
                p.blocks.get(u(1) as usize).ok_or(VALUE)?;
                Answer { text: glsl::outside(&gl.block_name(p.name, u(1))), ..Answer::default() }
            }
            Op::getActiveUniformBlockParameter => {
                let b = p.blocks.get(u(1) as usize).ok_or(VALUE)?;
                match u(2) {
                    0x8A3F => one(b.1.into()),
                    0x8A40 => one(b.0 as f64),
                    0x8A43 => {
                        let n = gl.block_numbers(p.name, u(1), 0x8A42, 1)[0].clamp(0, 1 << 16) as usize;
                        let all = gl.block_numbers(p.name, u(1), 0x8A43, n);
                        Answer { numbers: all[..n].iter().map(|v| f64::from(*v)).collect(), ..Answer::default() }
                    }
                    k @ (0x8A42 | 0x8A44 | 0x8A46) => one(gl.block_numbers(p.name, u(1), k, 1)[0].into()),
                    _ => return Err(ENUM),
                }
            }
            Op::getUniformBlockIndex => {
                let wanted = String::from_utf8_lossy(data);
                let all = (0..p.blocks.len()).find(|i| glsl::outside(&gl.block_name(p.name, *i as u32)) == wanted);
                one(all.map_or(4_294_967_295.0, |i| i as f64))
            }
            // `(program, what, numbers…)`: a number for each.
            Op::getActiveUniforms => {
                all(&[0x8A37, 0x8A38, 0x8A3A, 0x8A3B, 0x8A3C, 0x8A3D, 0x8A3E], u(1))?;
                let list: Vec<u32> = (2..n.len()).map(u).collect();
                if list.iter().any(|i| *i as usize >= p.uniforms.len()) {
                    return Err(VALUE);
                }
                let v = gl.uniform_facts(p.name, &list, u(1));
                Answer { numbers: v.into_iter().map(f64::from).collect(), ..Answer::default() }
            }
            _ => return Err(ENUM),
        })
    }

    /// Whether a place, which begins with its program and how often that was
    /// linked, is one of the program in use.
    fn is_current(&self, n: &[f64]) -> Done {
        let [program, links, ..] = *n else { return Err(OPERATION) };
        let p = self.program_of(self.program).ok_or(OPERATION)?;
        let is_it = f64::from(self.program) == program && f64::from(p.links) == links;
        if is_it { Ok(()) } else { Err(OPERATION) }
    }

    /// `(program, links, place, kind of numbers, how many of them, numbers…)`
    /// or bytes.
    pub(super) fn uniform(&mut self, n: &[f64], data: &[u8]) -> Done {
        let u = |i: usize| n.get(i).map_or(0, |v| *v as i64 as u32);
        self.is_current(n)?;
        let n = n.get(2..).unwrap_or_default();
        let u = |i: usize| u(i + 2);
        let (at, kind, width) = (u(0) as i32, u(1), u(2) as usize);
        let units = self.limits.units;
        let p = self.program_mut(self.program).ok_or(OPERATION)?;
        let known = p.places.get(&at).cloned().ok_or(OPERATION)?;
        let (numbers, columns, rows) = shape(known.kind);
        let is_sampler = sampled(known.kind).is_some();
        let fits = columns == 1 && rows == width && (numbers == 3 || u32::from(numbers) == kind);
        if !fits || is_sampler && kind != 1 {
            return Err(OPERATION);
        }
        let numbers = n.get(3..).unwrap_or_default();
        let (bytes, _) = data.as_chunks::<4>();
        let count = if bytes.is_empty() { numbers.len() } else { bytes.len() };
        if count == 0 || !count.is_multiple_of(width) || !data.len().is_multiple_of(4) {
            return Err(VALUE);
        }
        if count > width && known.size == 1 && !p.uniforms.iter().any(|x| x.kind == known.kind && x.name.ends_with(']'))
        {
            return Err(OPERATION);
        }
        let count = count.min(known.size * width);
        match kind {
            0 => {
                let mut v: Vec<f32> = bytes.iter().map(|b| f32::from_le_bytes(*b)).collect();
                v.extend(numbers.iter().map(|n| *n as f32));
                self.gl.uniform_floats(at, width, &v[..count]);
            }
            2 => {
                let mut v: Vec<u32> = bytes.iter().map(|b| u32::from_le_bytes(*b)).collect();
                v.extend(numbers.iter().map(|n| *n as i64 as u32));
                self.gl.uniform_uints(at, width, &v[..count]);
            }
            _ => {
                let mut v: Vec<i32> = bytes.iter().map(|b| i32::from_le_bytes(*b)).collect();
                v.extend(numbers.iter().map(|n| *n as i64 as i32));
                if is_sampler {
                    if v[..count].iter().any(|x| !usize::try_from(*x).is_ok_and(|x| x < units)) {
                        return Err(VALUE);
                    }
                    for (k, x) in v[..count].iter().enumerate() {
                        // Elements of a list have places one after the other.
                        if let Some(s) = p.samplers.iter_mut().find(|s| s.0 == at + k as i32) {
                            s.2 = *x as usize;
                        }
                    }
                }
                self.gl.uniform_ints(at, width, &v[..count]);
            }
        }
        Ok(())
    }

    /// `(program, links, place, columns, rows, turned over)` and bytes.
    pub(super) fn uniform_matrix(&mut self, n: &[f64], data: &[u8]) -> Done {
        let u = |i: usize| n.get(i).map_or(0, |v| *v as i64 as u32);
        self.is_current(n)?;
        let u = |i: usize| u(i + 2);
        let (at, columns, rows) = (u(0) as i32, u(1) as usize, u(2) as usize);
        if u(3) != 0 && !self.second {
            return Err(VALUE);
        }
        let p = self.program_of(self.program).ok_or(OPERATION)?;
        let known = p.places.get(&at).ok_or(OPERATION)?;
        if shape(known.kind) != (0, columns, rows) || columns < 2 {
            return Err(OPERATION);
        }
        let v: Vec<f32> = data.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
        let size = columns * rows;
        if v.is_empty() || !v.len().is_multiple_of(size) {
            return Err(VALUE);
        }
        self.gl.uniform_matrix(at, (columns, rows), u(3) != 0, &v[..v.len().min(known.size * size)]);
        Ok(())
    }
}
