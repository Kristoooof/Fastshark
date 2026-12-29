//! The OpenGL of the system: finding it, a context without a window, and its
//! functions. Everything unsafe is in here; what sizes the driver may touch is
//! checked right before it is called.

use std::ffi::{CStr, CString, c_char, c_void};

type Name = u32;

macro_rules! api {
    ($($gl:ident as $name:ident($($a:ident: $t:ty),*) $(-> $r:ty)?;)* ---
     $($raw:ident($($b:ident: $u:ty),*) $(-> $q:ty)?;)*) => {
        /// All functions of the driver that are used.
        #[allow(non_snake_case)]
        pub struct Gl {
            $($gl: unsafe extern "system" fn($($t),*) $(-> $r)?,)*
            $($raw: unsafe extern "system" fn($($u),*) $(-> $q)?,)*
            _context: Context,
        }

        impl Gl {
            fn load(context: Context) -> Result<Gl, String> {
                Ok(Gl {
                    // SAFETY: the driver has a function with this name, which
                    // the standard describes just like that.
                    $($gl: unsafe { std::mem::transmute::<*const c_void, unsafe extern "system" fn($($t),*) $(-> $r)?>(context.find(concat!("gl", stringify!($gl), "\0"))?) },)*
                    // SAFETY: as above.
                    $($raw: unsafe { std::mem::transmute::<*const c_void, unsafe extern "system" fn($($u),*) $(-> $q)?>(context.find(concat!("gl", stringify!($raw), "\0"))?) },)*
                    _context: context,
                })
            }

            $(#[allow(clippy::too_many_arguments)]
            pub fn $name(&self $(, $a: $t)*) $(-> $r)? {
                // SAFETY: only numbers go in, and the context is current in
                // this thread for as long as this exists.
                unsafe { (self.$gl)($($a),*) }
            })*
        }
    };
}

api! {
    ActiveTexture as active_texture(unit: u32);
    AttachShader as attach_shader(p: Name, s: Name);
    BeginQuery as begin_query(target: u32, q: Name);
    BeginTransformFeedback as begin_feedback(mode: u32);
    BindBuffer as bind_buffer(target: u32, b: Name);
    BindBufferBase as bind_buffer_base(target: u32, i: u32, b: Name);
    BindBufferRange as bind_buffer_range(target: u32, i: u32, b: Name, at: isize, size: isize);
    BindFramebuffer as bind_framebuffer(target: u32, f: Name);
    BindRenderbuffer as bind_renderbuffer(target: u32, r: Name);
    BindSampler as bind_sampler(unit: u32, s: Name);
    BindTexture as bind_texture(target: u32, t: Name);
    BindTransformFeedback as bind_feedback(target: u32, t: Name);
    BindVertexArray as bind_vertex_array(v: Name);
    BlendColor as blend_color(r: f32, g: f32, b: f32, a: f32);
    BlendEquationSeparate as blend_equation(rgb: u32, alpha: u32);
    BlendFuncSeparate as blend_func(a: u32, b: u32, c: u32, d: u32);
    BlitFramebuffer as blit(a: i32, b: i32, c: i32, d: i32, e: i32, f: i32, g: i32, h: i32, mask: u32, filter: u32);
    CheckFramebufferStatus as check_framebuffer(target: u32) -> u32;
    Clear as clear(mask: u32);
    ClearBufferfi as clear_buffer_fi(what: u32, i: i32, depth: f32, stencil: i32);
    ClearColor as clear_color(r: f32, g: f32, b: f32, a: f32);
    ClearDepthf as clear_depth(d: f32);
    ClearStencil as clear_stencil(s: i32);
    ColorMask as color_mask(r: u8, g: u8, b: u8, a: u8);
    CompileShader as compile_shader(s: Name);
    CopyBufferSubData as copy_buffer(from: u32, to: u32, a: isize, b: isize, size: isize);
    CopyTexSubImage2D as copy_2d(target: u32, level: i32, dx: i32, dy: i32, x: i32, y: i32, w: i32, h: i32);
    CopyTexSubImage3D as copy_3d(target: u32, level: i32, dx: i32, dy: i32, dz: i32, x: i32, y: i32, w: i32, h: i32);
    CreateProgram as create_program() -> Name;
    CreateShader as create_shader(kind: u32) -> Name;
    CullFace as cull_face(f: u32);
    DeleteProgram as delete_program(p: Name);
    DeleteShader as delete_shader(s: Name);
    DepthFunc as depth_func(f: u32);
    DepthMask as depth_mask(on: u8);
    DepthRangef as depth_range(a: f32, b: f32);
    DetachShader as detach_shader(p: Name, s: Name);
    Disable as disable(what: u32);
    DisableVertexAttribArray as disable_attribute(i: u32);
    DrawArraysInstanced as draw_arrays(mode: u32, first: i32, count: i32, times: i32);
    Enable as enable(what: u32);
    EnableVertexAttribArray as enable_attribute(i: u32);
    EndQuery as end_query(target: u32);
    EndTransformFeedback as end_feedback();
    Finish as finish();
    Flush as flush();
    FramebufferRenderbuffer as attach_renderbuffer(target: u32, at: u32, kind: u32, r: Name);
    FramebufferTexture2D as attach_2d(target: u32, at: u32, kind: u32, t: Name, level: i32);
    FramebufferTextureLayer as attach_layer(target: u32, at: u32, t: Name, level: i32, layer: i32);
    FrontFace as front_face(f: u32);
    GenerateMipmap as generate_mipmap(target: u32);
    GetError as get_error() -> u32;
    IsEnabled as is_enabled(what: u32) -> u8;
    LineWidth as line_width(w: f32);
    LinkProgram as link_program(p: Name);
    PauseTransformFeedback as pause_feedback();
    PixelStorei as pixel_store(what: u32, v: i32);
    PolygonOffset as polygon_offset(factor: f32, units: f32);
    ReadBuffer as read_buffer(from: u32);
    RenderbufferStorageMultisample as renderbuffer_storage(target: u32, samples: i32, format: u32, w: i32, h: i32);
    ResumeTransformFeedback as resume_feedback();
    SampleCoverage as sample_coverage(v: f32, invert: u8);
    SamplerParameteri as sampler_parameter_i(s: Name, what: u32, v: i32);
    SamplerParameterf as sampler_parameter_f(s: Name, what: u32, v: f32);
    Scissor as scissor(x: i32, y: i32, w: i32, h: i32);
    StencilFuncSeparate as stencil_func(face: u32, f: u32, r: i32, mask: u32);
    StencilMaskSeparate as stencil_mask(face: u32, mask: u32);
    StencilOpSeparate as stencil_op(face: u32, a: u32, b: u32, c: u32);
    TexParameteri as tex_parameter_i(target: u32, what: u32, v: i32);
    TexParameterf as tex_parameter_f(target: u32, what: u32, v: f32);
    TexStorage2D as storage_2d(target: u32, levels: i32, format: u32, w: i32, h: i32);
    TexStorage3D as storage_3d(target: u32, levels: i32, format: u32, w: i32, h: i32, d: i32);
    UniformBlockBinding as block_binding(p: Name, block: u32, binding: u32);
    UseProgram as use_program(p: Name);
    ValidateProgram as validate_program(p: Name);
    VertexAttribDivisor as attribute_divisor(i: u32, d: u32);
    Viewport as viewport(x: i32, y: i32, w: i32, h: i32);
    ---
    BindAttribLocation(p: Name, i: u32, name: *const c_char);
    BufferData(target: u32, size: isize, data: *const c_void, usage: u32);
    BufferSubData(target: u32, at: isize, size: isize, data: *const c_void);
    ClearBufferfv(what: u32, i: i32, v: *const f32);
    ClearBufferiv(what: u32, i: i32, v: *const i32);
    ClearBufferuiv(what: u32, i: i32, v: *const u32);
    ClientWaitSync(s: *const c_void, flags: u32, time: u64) -> u32;
    CompressedTexImage2D(target: u32, level: i32, format: u32, w: i32, h: i32, edge: i32, size: i32, data: *const c_void);
    CompressedTexImage3D(target: u32, level: i32, format: u32, w: i32, h: i32, d: i32, edge: i32, size: i32, data: *const c_void);
    CompressedTexSubImage2D(target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, size: i32, data: *const c_void);
    CompressedTexSubImage3D(target: u32, level: i32, x: i32, y: i32, z: i32, w: i32, h: i32, d: i32, format: u32, size: i32, data: *const c_void);
    DeleteBuffers(n: i32, all: *const Name);
    DeleteFramebuffers(n: i32, all: *const Name);
    DeleteQueries(n: i32, all: *const Name);
    DeleteRenderbuffers(n: i32, all: *const Name);
    DeleteSamplers(n: i32, all: *const Name);
    DeleteSync(s: *const c_void);
    DeleteTextures(n: i32, all: *const Name);
    DeleteTransformFeedbacks(n: i32, all: *const Name);
    DeleteVertexArrays(n: i32, all: *const Name);
    DrawBuffers(n: i32, all: *const u32);
    DrawElementsInstanced(mode: u32, count: i32, kind: u32, at: *const c_void, times: i32);
    FenceSync(what: u32, flags: u32) -> *const c_void;
    GenBuffers(n: i32, all: *mut Name);
    GenFramebuffers(n: i32, all: *mut Name);
    GenQueries(n: i32, all: *mut Name);
    GenRenderbuffers(n: i32, all: *mut Name);
    GenSamplers(n: i32, all: *mut Name);
    GenTextures(n: i32, all: *mut Name);
    GenTransformFeedbacks(n: i32, all: *mut Name);
    GenVertexArrays(n: i32, all: *mut Name);
    GetActiveAttrib(p: Name, i: u32, room: i32, length: *mut i32, size: *mut i32, kind: *mut u32, name: *mut c_char);
    GetActiveUniform(p: Name, i: u32, room: i32, length: *mut i32, size: *mut i32, kind: *mut u32, name: *mut c_char);
    GetActiveUniformBlockName(p: Name, i: u32, room: i32, length: *mut i32, name: *mut c_char);
    GetActiveUniformBlockiv(p: Name, i: u32, what: u32, v: *mut i32);
    GetActiveUniformsiv(p: Name, n: i32, all: *const u32, what: u32, v: *mut i32);
    GetAttribLocation(p: Name, name: *const c_char) -> i32;
    GetBufferSubData(target: u32, at: isize, size: isize, data: *mut c_void);
    GetFloatv(what: u32, v: *mut f32);
    GetFragDataLocation(p: Name, name: *const c_char) -> i32;
    GetIntegerv(what: u32, v: *mut i32);
    GetInternalformativ(target: u32, format: u32, what: u32, room: i32, v: *mut i32);
    GetProgramInfoLog(p: Name, room: i32, length: *mut i32, text: *mut c_char);
    GetProgramiv(p: Name, what: u32, v: *mut i32);
    GetQueryObjectuiv(q: Name, what: u32, v: *mut u32);
    GetShaderInfoLog(s: Name, room: i32, length: *mut i32, text: *mut c_char);
    GetSamplerParameterfv(s: Name, what: u32, v: *mut f32);
    GetShaderiv(s: Name, what: u32, v: *mut i32);
    GetString(what: u32) -> *const c_char;
    GetStringi(what: u32, i: u32) -> *const c_char;
    GetTexParameterfv(target: u32, what: u32, v: *mut f32);
    GetTransformFeedbackVarying(p: Name, i: u32, room: i32, length: *mut i32, size: *mut i32, kind: *mut u32, name: *mut c_char);
    GetUniformfv(p: Name, at: i32, v: *mut f32);
    GetUniformiv(p: Name, at: i32, v: *mut i32);
    GetUniformuiv(p: Name, at: i32, v: *mut u32);
    GetUniformLocation(p: Name, name: *const c_char) -> i32;
    ReadPixels(x: i32, y: i32, w: i32, h: i32, format: u32, kind: u32, to: *mut c_void);
    ShaderSource(s: Name, n: i32, all: *const *const c_char, sizes: *const i32);
    TexImage2D(target: u32, level: i32, inner: i32, w: i32, h: i32, edge: i32, format: u32, kind: u32, data: *const c_void);
    TexImage3D(target: u32, level: i32, inner: i32, w: i32, h: i32, d: i32, edge: i32, format: u32, kind: u32, data: *const c_void);
    TexSubImage2D(target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, kind: u32, data: *const c_void);
    TexSubImage3D(target: u32, level: i32, x: i32, y: i32, z: i32, w: i32, h: i32, d: i32, format: u32, kind: u32, data: *const c_void);
    TransformFeedbackVaryings(p: Name, n: i32, all: *const *const c_char, mode: u32);
    Uniform1fv(at: i32, n: i32, v: *const f32);
    Uniform2fv(at: i32, n: i32, v: *const f32);
    Uniform3fv(at: i32, n: i32, v: *const f32);
    Uniform4fv(at: i32, n: i32, v: *const f32);
    Uniform1iv(at: i32, n: i32, v: *const i32);
    Uniform2iv(at: i32, n: i32, v: *const i32);
    Uniform3iv(at: i32, n: i32, v: *const i32);
    Uniform4iv(at: i32, n: i32, v: *const i32);
    Uniform1uiv(at: i32, n: i32, v: *const u32);
    Uniform2uiv(at: i32, n: i32, v: *const u32);
    Uniform3uiv(at: i32, n: i32, v: *const u32);
    Uniform4uiv(at: i32, n: i32, v: *const u32);
    UniformMatrix2fv(at: i32, n: i32, flip: u8, v: *const f32);
    UniformMatrix3fv(at: i32, n: i32, flip: u8, v: *const f32);
    UniformMatrix4fv(at: i32, n: i32, flip: u8, v: *const f32);
    UniformMatrix2x3fv(at: i32, n: i32, flip: u8, v: *const f32);
    UniformMatrix2x4fv(at: i32, n: i32, flip: u8, v: *const f32);
    UniformMatrix3x2fv(at: i32, n: i32, flip: u8, v: *const f32);
    UniformMatrix3x4fv(at: i32, n: i32, flip: u8, v: *const f32);
    UniformMatrix4x2fv(at: i32, n: i32, flip: u8, v: *const f32);
    UniformMatrix4x3fv(at: i32, n: i32, flip: u8, v: *const f32);
    VertexAttrib4fv(i: u32, v: *const f32);
    VertexAttribI4iv(i: u32, v: *const i32);
    VertexAttribI4uiv(i: u32, v: *const u32);
    VertexAttribPointer(i: u32, size: i32, kind: u32, normal: u8, stride: i32, at: *const c_void);
    VertexAttribIPointer(i: u32, size: i32, kind: u32, stride: i32, at: *const c_void);
}

/// Kinds of objects whose names come from the same sort of function.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Buffer,
    Framebuffer,
    Query,
    Renderbuffer,
    Sampler,
    Texture,
    Feedback,
    VertexArray,
}

/// What a program has that can be asked for by number.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Active {
    pub name: String,
    pub size: i32,
    pub kind: u32,
}

/// A picture, or a part of one, on its way to a texture.
#[derive(Clone, Copy, Debug)]
pub struct Area {
    pub target: u32,
    pub level: i32,
    /// Left, top and front.
    pub at: [i32; 3],
    /// The last one is only asked for if `deep`.
    pub size: [i32; 3],
    pub deep: bool,
}

/// Where the bytes of a picture are. Offsets are places in a buffer that the
/// caller has checked.
#[derive(Clone, Copy)]
pub enum Bytes<'a> {
    Nothing,
    Here(&'a [u8]),
    Offset(usize),
}

impl Bytes<'_> {
    /// `needed`: how many bytes the driver is going to read.
    fn pointer(self, needed: usize) -> *const c_void {
        match self {
            Bytes::Nothing => std::ptr::null(),
            Bytes::Here(b) => {
                assert!(b.len() >= needed, "too few bytes for a picture");
                b.as_ptr().cast()
            }
            Bytes::Offset(at) => std::ptr::without_provenance(at),
        }
    }
}

fn text_of(f: impl FnOnce(i32, *mut i32, *mut c_char), room: i32) -> String {
    let room = room.clamp(1, 1 << 20);
    let (mut buffer, mut length) = (vec![0u8; room as usize], 0);
    f(room, &mut length, buffer.as_mut_ptr().cast());
    buffer.truncate(length.clamp(0, room) as usize);
    String::from_utf8_lossy(&buffer).into_owned()
}

impl Gl {
    /// A new context, which is current in this thread from now on.
    pub fn open() -> Result<Gl, String> {
        Gl::load(Context::open()?)
    }

    pub fn new_name(&self, k: Kind) -> Name {
        let f = match k {
            Kind::Buffer => self.GenBuffers,
            Kind::Framebuffer => self.GenFramebuffers,
            Kind::Query => self.GenQueries,
            Kind::Renderbuffer => self.GenRenderbuffers,
            Kind::Sampler => self.GenSamplers,
            Kind::Texture => self.GenTextures,
            Kind::Feedback => self.GenTransformFeedbacks,
            Kind::VertexArray => self.GenVertexArrays,
        };
        let mut n = 0;
        // SAFETY: there is room for the one that is asked for.
        unsafe { f(1, &mut n) };
        n
    }

    pub fn delete(&self, k: Kind, n: Name) {
        let f = match k {
            Kind::Buffer => self.DeleteBuffers,
            Kind::Framebuffer => self.DeleteFramebuffers,
            Kind::Query => self.DeleteQueries,
            Kind::Renderbuffer => self.DeleteRenderbuffers,
            Kind::Sampler => self.DeleteSamplers,
            Kind::Texture => self.DeleteTextures,
            Kind::Feedback => self.DeleteTransformFeedbacks,
            Kind::VertexArray => self.DeleteVertexArrays,
        };
        // SAFETY: one name is there.
        unsafe { f(1, &n) };
    }

    pub fn bind_attribute(&self, p: Name, i: u32, name: &CStr) {
        // SAFETY: the name ends in zero.
        unsafe { (self.BindAttribLocation)(p, i, name.as_ptr()) };
    }

    pub fn buffer_data(&self, target: u32, data: &[u8], usage: u32) {
        // SAFETY: the driver reads as much as there is.
        unsafe { (self.BufferData)(target, data.len() as isize, data.as_ptr().cast(), usage) };
    }

    pub fn buffer_part(&self, target: u32, at: usize, data: &[u8]) {
        // SAFETY: as above; places outside of the buffer are an error.
        unsafe { (self.BufferSubData)(target, at as isize, data.len() as isize, data.as_ptr().cast()) };
    }

    pub fn read_buffer_part(&self, target: u32, at: usize, out: &mut [u8]) {
        // SAFETY: the driver writes as much as there is room.
        unsafe { (self.GetBufferSubData)(target, at as isize, out.len() as isize, out.as_mut_ptr().cast()) };
    }

    pub fn clear_floats(&self, what: u32, i: i32, v: [f32; 4]) {
        // SAFETY: never more than four are read.
        unsafe { (self.ClearBufferfv)(what, i, v.as_ptr()) };
    }

    pub fn clear_ints(&self, what: u32, i: i32, v: [i32; 4]) {
        // SAFETY: as above.
        unsafe { (self.ClearBufferiv)(what, i, v.as_ptr()) };
    }

    pub fn clear_uints(&self, what: u32, i: i32, v: [u32; 4]) {
        // SAFETY: as above.
        unsafe { (self.ClearBufferuiv)(what, i, v.as_ptr()) };
    }

    pub fn draw_buffers(&self, all: &[u32]) {
        // SAFETY: as many as there are.
        unsafe { (self.DrawBuffers)(all.len() as i32, all.as_ptr()) };
    }

    /// `at` is a place in the buffer of indices that is bound; the caller has
    /// checked it.
    pub fn draw_elements(&self, mode: u32, count: i32, kind: u32, at: usize, times: i32) {
        // SAFETY: it is no address as long as a buffer is bound, which the
        // caller makes sure of.
        unsafe { (self.DrawElementsInstanced)(mode, count, kind, std::ptr::without_provenance(at), times) };
    }

    pub fn attribute_pointer(&self, i: u32, size: i32, kind: u32, normal: bool, stride: i32, at: usize) {
        // SAFETY: as above, for the usual buffer.
        unsafe {
            (self.VertexAttribPointer)(i, size, kind, normal.into(), stride, std::ptr::without_provenance(at));
        };
    }

    pub fn attribute_pointer_whole(&self, i: u32, size: i32, kind: u32, stride: i32, at: usize) {
        // SAFETY: as above.
        unsafe { (self.VertexAttribIPointer)(i, size, kind, stride, std::ptr::without_provenance(at)) };
    }

    pub fn attribute_floats(&self, i: u32, v: [f32; 4]) {
        // SAFETY: four are read.
        unsafe { (self.VertexAttrib4fv)(i, v.as_ptr()) };
    }

    pub fn attribute_ints(&self, i: u32, v: [i32; 4]) {
        // SAFETY: four are read.
        unsafe { (self.VertexAttribI4iv)(i, v.as_ptr()) };
    }

    pub fn attribute_uints(&self, i: u32, v: [u32; 4]) {
        // SAFETY: four are read.
        unsafe { (self.VertexAttribI4uiv)(i, v.as_ptr()) };
    }

    /// `width` numbers for each of the values.
    pub fn uniform_floats(&self, at: i32, width: usize, v: &[f32]) {
        let f = [self.Uniform1fv, self.Uniform2fv, self.Uniform3fv, self.Uniform4fv][width - 1];
        // SAFETY: the count follows from the numbers that are there.
        unsafe { f(at, (v.len() / width) as i32, v.as_ptr()) };
    }

    pub fn uniform_ints(&self, at: i32, width: usize, v: &[i32]) {
        let f = [self.Uniform1iv, self.Uniform2iv, self.Uniform3iv, self.Uniform4iv][width - 1];
        // SAFETY: as above.
        unsafe { f(at, (v.len() / width) as i32, v.as_ptr()) };
    }

    pub fn uniform_uints(&self, at: i32, width: usize, v: &[u32]) {
        let f = [self.Uniform1uiv, self.Uniform2uiv, self.Uniform3uiv, self.Uniform4uiv][width - 1];
        // SAFETY: as above.
        unsafe { f(at, (v.len() / width) as i32, v.as_ptr()) };
    }

    pub fn uniform_matrix(&self, at: i32, (columns, rows): (usize, usize), flip: bool, v: &[f32]) {
        let f = match (columns, rows) {
            (2, 2) => self.UniformMatrix2fv,
            (3, 3) => self.UniformMatrix3fv,
            (4, 4) => self.UniformMatrix4fv,
            (2, 3) => self.UniformMatrix2x3fv,
            (2, 4) => self.UniformMatrix2x4fv,
            (3, 2) => self.UniformMatrix3x2fv,
            (3, 4) => self.UniformMatrix3x4fv,
            (4, 2) => self.UniformMatrix4x2fv,
            (4, 3) => self.UniformMatrix4x3fv,
            _ => return,
        };
        // SAFETY: as above.
        unsafe { f(at, (v.len() / (columns * rows)) as i32, flip.into(), v.as_ptr()) };
    }

    /// `bytes`: what the driver reads for the size and the format.
    pub fn tex_image(&self, a: &Area, inner: u32, format: u32, kind: u32, from: Bytes, bytes: usize) {
        let ([w, h, d], p) = (a.size, from.pointer(bytes));
        // SAFETY: there are as many bytes as the driver reads, or a buffer.
        unsafe {
            if a.deep {
                (self.TexImage3D)(a.target, a.level, inner as i32, w, h, d, 0, format, kind, p);
            } else {
                (self.TexImage2D)(a.target, a.level, inner as i32, w, h, 0, format, kind, p);
            }
        }
    }

    pub fn tex_part(&self, a: &Area, format: u32, kind: u32, from: Bytes, bytes: usize) {
        let ([x, y, z], [w, h, d], p) = (a.at, a.size, from.pointer(bytes));
        // SAFETY: as above.
        unsafe {
            if a.deep {
                (self.TexSubImage3D)(a.target, a.level, x, y, z, w, h, d, format, kind, p);
            } else {
                (self.TexSubImage2D)(a.target, a.level, x, y, w, h, format, kind, p);
            }
        }
    }

    pub fn compressed_image(&self, a: &Area, format: u32, from: Bytes, bytes: usize) {
        let ([w, h, d], n, p) = (a.size, bytes as i32, from.pointer(bytes));
        // SAFETY: as above.
        unsafe {
            if a.deep {
                (self.CompressedTexImage3D)(a.target, a.level, format, w, h, d, 0, n, p);
            } else {
                (self.CompressedTexImage2D)(a.target, a.level, format, w, h, 0, n, p);
            }
        }
    }

    pub fn compressed_part(&self, a: &Area, format: u32, from: Bytes, bytes: usize) {
        let ([x, y, z], [w, h, d], n, p) = (a.at, a.size, bytes as i32, from.pointer(bytes));
        // SAFETY: as above.
        unsafe {
            if a.deep {
                (self.CompressedTexSubImage3D)(a.target, a.level, x, y, z, w, h, d, format, n, p);
            } else {
                (self.CompressedTexSubImage2D)(a.target, a.level, x, y, w, h, format, n, p);
            }
        }
    }

    /// `bytes`: what the driver writes, which there has to be room for.
    pub fn read_pixels(&self, [x, y, w, h]: [i32; 4], format: u32, kind: u32, out: &mut [u8], bytes: usize) {
        assert!(out.len() >= bytes, "too little room for a picture");
        // SAFETY: there is room for all of it.
        unsafe { (self.ReadPixels)(x, y, w, h, format, kind, out.as_mut_ptr().cast()) };
    }

    /// Into the buffer that is bound; the caller has checked the place.
    pub fn read_pixels_there(&self, [x, y, w, h]: [i32; 4], format: u32, kind: u32, at: usize) {
        // SAFETY: a buffer is bound, so this is no address.
        unsafe { (self.ReadPixels)(x, y, w, h, format, kind, std::ptr::without_provenance_mut(at)) };
    }

    pub fn shader_source(&self, s: Name, text: &str) {
        let (p, n) = (text.as_ptr().cast(), text.len() as i32);
        // SAFETY: one text with its length.
        unsafe { (self.ShaderSource)(s, 1, &p, &n) };
    }

    pub fn shader_number(&self, s: Name, what: u32) -> i32 {
        let mut v = 0;
        // SAFETY: what is asked for is one number.
        unsafe { (self.GetShaderiv)(s, what, &mut v) };
        v
    }

    pub fn program_number(&self, p: Name, what: u32) -> i32 {
        // Some give three.
        let mut v = [0; 4];
        // SAFETY: what is asked for is never more.
        unsafe { (self.GetProgramiv)(p, what, v.as_mut_ptr()) };
        v[0]
    }

    pub fn shader_log(&self, s: Name) -> String {
        let room = self.shader_number(s, 0x8B84);
        // SAFETY: the driver gets the size of the room.
        text_of(|n, l, p| unsafe { (self.GetShaderInfoLog)(s, n, l, p) }, room)
    }

    pub fn program_log(&self, s: Name) -> String {
        let room = self.program_number(s, 0x8B84);
        // SAFETY: the driver gets the size of the room.
        text_of(|n, l, p| unsafe { (self.GetProgramInfoLog)(s, n, l, p) }, room)
    }

    pub fn active_attribute(&self, p: Name, i: u32) -> Active {
        let (mut size, mut kind) = (0, 0);
        // SAFETY: the driver gets the size of the room.
        let name = text_of(|n, l, t| unsafe { (self.GetActiveAttrib)(p, i, n, l, &mut size, &mut kind, t) }, 2048);
        Active { name, size, kind }
    }

    pub fn active_uniform(&self, p: Name, i: u32) -> Active {
        let (mut size, mut kind) = (0, 0);
        // SAFETY: the driver gets the size of the room.
        let name = text_of(|n, l, t| unsafe { (self.GetActiveUniform)(p, i, n, l, &mut size, &mut kind, t) }, 2048);
        Active { name, size, kind }
    }

    pub fn feedback_varying(&self, p: Name, i: u32) -> Active {
        let (mut size, mut kind) = (0, 0);
        // SAFETY: the driver gets the size of the room.
        let name =
            text_of(|n, l, t| unsafe { (self.GetTransformFeedbackVarying)(p, i, n, l, &mut size, &mut kind, t) }, 2048);
        Active { name, size, kind }
    }

    pub fn block_name(&self, p: Name, i: u32) -> String {
        // SAFETY: the driver gets the size of the room.
        text_of(|n, l, t| unsafe { (self.GetActiveUniformBlockName)(p, i, n, l, t) }, 2048)
    }

    /// `count`: how many numbers there are, at most.
    pub fn block_numbers(&self, p: Name, i: u32, what: u32, count: usize) -> Vec<i32> {
        let mut v = vec![0; count.max(1)];
        // SAFETY: the caller knows the count from the same program.
        unsafe { (self.GetActiveUniformBlockiv)(p, i, what, v.as_mut_ptr()) };
        v
    }

    pub fn uniform_facts(&self, p: Name, all: &[u32], what: u32) -> Vec<i32> {
        let mut v = vec![0; all.len()];
        // SAFETY: one number for each.
        unsafe { (self.GetActiveUniformsiv)(p, all.len() as i32, all.as_ptr(), what, v.as_mut_ptr()) };
        v
    }

    pub fn attribute_location(&self, p: Name, name: &CStr) -> i32 {
        // SAFETY: the name ends in zero.
        unsafe { (self.GetAttribLocation)(p, name.as_ptr()) }
    }

    pub fn uniform_location(&self, p: Name, name: &CStr) -> i32 {
        // SAFETY: the name ends in zero.
        unsafe { (self.GetUniformLocation)(p, name.as_ptr()) }
    }

    pub fn output_location(&self, p: Name, name: &CStr) -> i32 {
        // SAFETY: the name ends in zero.
        unsafe { (self.GetFragDataLocation)(p, name.as_ptr()) }
    }

    pub fn feedback_varyings(&self, p: Name, all: &[CString], mode: u32) {
        let list: Vec<*const c_char> = all.iter().map(|n| n.as_ptr()).collect();
        // SAFETY: the names live until the call is over.
        unsafe { (self.TransformFeedbackVaryings)(p, list.len() as i32, list.as_ptr(), mode) };
    }

    /// The largest value of a uniform has 16 numbers.
    pub fn uniform_values(&self, p: Name, at: i32) -> ([f32; 16], [i32; 16], [u32; 16]) {
        let (mut f, mut i, mut u) = ([0.0; 16], [0; 16], [0; 16]);
        // SAFETY: there is room for the largest one.
        unsafe {
            (self.GetUniformfv)(p, at, f.as_mut_ptr());
            (self.GetUniformiv)(p, at, i.as_mut_ptr());
            (self.GetUniformuiv)(p, at, u.as_mut_ptr());
        }
        (f, i, u)
    }

    /// Nothing that is asked for here has more than sixteen numbers.
    pub fn integers(&self, what: u32) -> [i32; 16] {
        let mut v = [0; 16];
        // SAFETY: see above.
        unsafe { (self.GetIntegerv)(what, v.as_mut_ptr()) };
        v
    }

    pub fn floats(&self, what: u32) -> [f32; 16] {
        let mut v = [0.0; 16];
        // SAFETY: see above.
        unsafe { (self.GetFloatv)(what, v.as_mut_ptr()) };
        v
    }

    pub fn texture_number(&self, target: u32, what: u32) -> f32 {
        // Four, as the colour of an edge has.
        let mut v = [0.0; 4];
        // SAFETY: nothing has more.
        unsafe { (self.GetTexParameterfv)(target, what, v.as_mut_ptr()) };
        v[0]
    }

    pub fn sampler_number(&self, s: Name, what: u32) -> f32 {
        let mut v = [0.0; 4];
        // SAFETY: as above.
        unsafe { (self.GetSamplerParameterfv)(s, what, v.as_mut_ptr()) };
        v[0]
    }

    /// How many samples a format may have, the most first.
    pub fn samples(&self, format: u32) -> Vec<i32> {
        let (mut n, mut all) = (0, [0; 16]);
        // SAFETY: the driver gets the size of the room.
        unsafe {
            (self.GetInternalformativ)(0x8D41, format, 0x9380, 1, &mut n);
            (self.GetInternalformativ)(0x8D41, format, 0x80A9, 16, all.as_mut_ptr());
        }
        all[..n.clamp(0, 16) as usize].to_vec()
    }

    pub fn query_result(&self, q: Name, what: u32) -> u32 {
        let mut v = 0;
        // SAFETY: one number.
        unsafe { (self.GetQueryObjectuiv)(q, what, &mut v) };
        v
    }

    pub fn text(&self, what: u32) -> String {
        // SAFETY: a text of the driver that lives as long as the context.
        let p = unsafe { (self.GetString)(what) };
        if p.is_null() {
            return String::new();
        }
        // SAFETY: see above.
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }

    pub fn extensions(&self) -> Vec<String> {
        let n = self.integers(0x821D)[0].clamp(0, 4096) as u32;
        let one = |i| {
            // SAFETY: there are that many.
            let p = unsafe { (self.GetStringi)(0x1F03, i) };
            // SAFETY: a text of the driver.
            (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
        };
        (0..n).filter_map(one).collect()
    }

    pub fn fence(&self) -> Fence {
        // SAFETY: the only values that there are.
        Fence(unsafe { (self.FenceSync)(0x9117, 0) })
    }

    /// Whether everything before the fence is done, after so many nanoseconds.
    pub fn is_done(&self, f: &Fence, time: u64) -> bool {
        // SAFETY: it lives until it is taken back.
        let r = unsafe { (self.ClientWaitSync)(f.0, 1, time) };
        r == 0x911A || r == 0x911C || r == 0x911D
    }

    pub fn delete_fence(&self, f: Fence) {
        // SAFETY: nobody can use it any more.
        unsafe { (self.DeleteSync)(f.0) };
    }
}

pub struct Fence(*const c_void);

#[cfg(windows)]
use windows::Context;

#[cfg(not(windows))]
use unix::Context;

#[cfg(not(windows))]
mod unix {
    //! EGL without any window.
    use super::{c_char, c_void};
    use std::ptr::{null, null_mut};

    unsafe extern "C" {
        fn dlopen(name: *const c_char, flags: i32) -> *mut c_void;
        fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
    }

    type Ptr = *mut c_void;

    pub struct Context {
        find: unsafe extern "C" fn(*const c_char) -> Ptr,
        make_current: unsafe extern "C" fn(Ptr, Ptr, Ptr, Ptr) -> u32,
        destroy: unsafe extern "C" fn(Ptr, Ptr) -> u32,
        display: Ptr,
        context: Ptr,
    }

    impl Context {
        pub fn open() -> Result<Context, String> {
            let no = |what: &str| format!("OpenGL: {what}");
            // SAFETY: a library of the system; the names end in zero. The
            // functions are used as EGL 1.5 describes them.
            unsafe {
                let library = dlopen(c"libEGL.so.1".as_ptr(), 2);
                if library.is_null() {
                    return Err(no("libEGL"));
                }
                macro_rules! get {
                    ($name:literal, $t:ty) => {{
                        let p = dlsym(library, $name.as_ptr());
                        if p.is_null() {
                            return Err(no("eglGetProcAddress"));
                        }
                        std::mem::transmute::<Ptr, $t>(p)
                    }};
                }
                let find = get!(c"eglGetProcAddress", unsafe extern "C" fn(*const c_char) -> Ptr);
                let display_of = get!(c"eglGetPlatformDisplay", unsafe extern "C" fn(u32, Ptr, *const isize) -> Ptr);
                let start = get!(c"eglInitialize", unsafe extern "C" fn(Ptr, *mut i32, *mut i32) -> u32);
                let choose =
                    get!(c"eglChooseConfig", unsafe extern "C" fn(Ptr, *const i32, *mut Ptr, i32, *mut i32) -> u32);
                let bind = get!(c"eglBindAPI", unsafe extern "C" fn(u32) -> u32);
                let create = get!(c"eglCreateContext", unsafe extern "C" fn(Ptr, Ptr, Ptr, *const i32) -> Ptr);
                let make_current = get!(c"eglMakeCurrent", unsafe extern "C" fn(Ptr, Ptr, Ptr, Ptr) -> u32);
                let destroy = get!(c"eglDestroyContext", unsafe extern "C" fn(Ptr, Ptr) -> u32);
                // EGL_PLATFORM_SURFACELESS_MESA
                let display = display_of(0x31DD, null_mut(), null());
                if display.is_null() || start(display, null_mut(), null_mut()) == 0 {
                    return Err(no("eglInitialize"));
                }
                let (mut config, mut n) = (null_mut(), 0);
                // For OpenGL, without wishes for surfaces.
                choose(display, [0x3040, 8, 0x3033, 0, 0x3038].as_ptr(), &mut config, 1, &mut n);
                bind(0x30A2);
                // Version 4.3, core, and reads outside of buffers do no harm.
                let wishes = [0x3098, 4, 0x30FB, 3, 0x30FD, 1, 0x31B2, 1, 0x3038];
                let context = create(display, config, null_mut(), wishes.as_ptr());
                if context.is_null() || make_current(display, null_mut(), null_mut(), context) == 0 {
                    return Err(no("eglCreateContext"));
                }
                Ok(Context { find, make_current, destroy, display, context })
            }
        }

        pub fn find(&self, name: &'static str) -> Result<*const c_void, String> {
            // SAFETY: the names in the table end in zero.
            let p = unsafe { (self.find)(name.as_ptr().cast()) };
            if p.is_null() { Err(format!("OpenGL: {}", name.trim_end_matches('\0'))) } else { Ok(p) }
        }
    }

    impl Drop for Context {
        fn drop(&mut self) {
            // SAFETY: made in `open`; nobody uses it any more.
            unsafe {
                (self.make_current)(self.display, null_mut(), null_mut(), null_mut());
                (self.destroy)(self.display, self.context);
            }
        }
    }
}

#[cfg(windows)]
mod windows {
    //! WGL with a window that nobody ever sees.
    use super::{c_char, c_void};
    use std::ptr::null_mut;

    type Ptr = *mut c_void;

    #[link(name = "kernel32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn LoadLibraryExW(name: *const u16, file: Ptr, flags: u32) -> Ptr;
        fn GetProcAddress(library: Ptr, name: *const c_char) -> Ptr;
    }

    /// `PIXELFORMATDESCRIPTOR`
    #[repr(C)]
    #[derive(Default)]
    struct Format {
        size: u16,
        version: u16,
        flags: u32,
        kind: u8,
        color: u8,
        rest: [u8; 32],
    }

    fn library(name: &str) -> Result<Ptr, String> {
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: a library of the system, only from its own folder.
        let l = unsafe { LoadLibraryExW(wide.as_ptr(), null_mut(), 0x800) };
        if l.is_null() { Err(format!("OpenGL: {name}")) } else { Ok(l) }
    }

    pub struct Context {
        library: Ptr,
        find: unsafe extern "system" fn(*const c_char) -> Ptr,
        make_current: unsafe extern "system" fn(Ptr, Ptr) -> i32,
        delete: unsafe extern "system" fn(Ptr) -> i32,
        close: unsafe extern "system" fn(Ptr) -> i32,
        window: Ptr,
        context: Ptr,
    }

    impl Context {
        pub fn open() -> Result<Context, String> {
            let (user, gdi, gl) = (library("user32.dll")?, library("gdi32.dll")?, library("opengl32.dll")?);
            let no = |what: &str| format!("OpenGL: {what} ({})", std::io::Error::last_os_error());
            // SAFETY: functions of the system, used as they are described
            // there; the names end in zero.
            unsafe {
                macro_rules! get {
                    ($l:expr, $name:literal, $t:ty) => {{
                        let p = GetProcAddress($l, $name.as_ptr());
                        if p.is_null() {
                            return Err(no(&$name.to_string_lossy()));
                        }
                        std::mem::transmute::<Ptr, $t>(p)
                    }};
                }
                let create = get!(
                    user,
                    c"CreateWindowExW",
                    unsafe extern "system" fn(
                        u32,
                        *const u16,
                        *const u16,
                        u32,
                        i32,
                        i32,
                        i32,
                        i32,
                        Ptr,
                        Ptr,
                        Ptr,
                        Ptr,
                    ) -> Ptr
                );
                let close = get!(user, c"DestroyWindow", unsafe extern "system" fn(Ptr) -> i32);
                let dc_of = get!(user, c"GetDC", unsafe extern "system" fn(Ptr) -> Ptr);
                let choose = get!(gdi, c"ChoosePixelFormat", unsafe extern "system" fn(Ptr, *const Format) -> i32);
                let set = get!(gdi, c"SetPixelFormat", unsafe extern "system" fn(Ptr, i32, *const Format) -> i32);
                let first = get!(gl, c"wglCreateContext", unsafe extern "system" fn(Ptr) -> Ptr);
                let make_current = get!(gl, c"wglMakeCurrent", unsafe extern "system" fn(Ptr, Ptr) -> i32);
                let delete = get!(gl, c"wglDeleteContext", unsafe extern "system" fn(Ptr) -> i32);
                let find = get!(gl, c"wglGetProcAddress", unsafe extern "system" fn(*const c_char) -> Ptr);
                // A usual kind of window, so none has to be registered.
                let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
                let window = create(
                    0,
                    class.as_ptr(),
                    class.as_ptr(),
                    0x8000_0000,
                    0,
                    0,
                    1,
                    1,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                );
                if window.is_null() {
                    return Err(no("CreateWindowEx"));
                }
                let mut c = Context { library: gl, find, make_current, delete, close, window, context: null_mut() };
                let dc = dc_of(window);
                // For windows, OpenGL and two pictures; colours are not needed.
                let format = Format {
                    size: size_of::<Format>() as u16,
                    version: 1,
                    flags: 0x04 | 0x20 | 0x01,
                    color: 32,
                    ..Format::default()
                };
                let n = choose(dc, &format);
                if dc.is_null() || n == 0 || set(dc, n, &format) == 0 {
                    return Err(no("SetPixelFormat"));
                }
                // Only an old context can tell how a new one is made.
                c.context = first(dc);
                if c.context.is_null() || make_current(dc, c.context) == 0 {
                    return Err(no("wglCreateContext"));
                }
                let better = find(c"wglCreateContextAttribsARB".as_ptr());
                if better.is_null() {
                    return Err("OpenGL: túl régi meghajtó".into());
                }
                type Better = unsafe extern "system" fn(Ptr, Ptr, *const i32) -> Ptr;
                let better = std::mem::transmute::<Ptr, Better>(better);
                // Version 4.3, core, and reads outside of buffers do no harm.
                let context = better(dc, null_mut(), [0x2091, 4, 0x2092, 3, 0x9126, 1, 0x2094, 4, 0].as_ptr());
                if context.is_null() {
                    return Err(no("wglCreateContextAttribs"));
                }
                make_current(dc, context);
                delete(std::mem::replace(&mut c.context, context));
                Ok(c)
            }
        }

        pub fn find(&self, name: &'static str) -> Result<*const c_void, String> {
            // SAFETY: the names in the table end in zero.
            let p = unsafe { (self.find)(name.as_ptr().cast()) };
            // Some drivers say no in other ways, and the oldest functions are
            // in the library itself.
            let p = if matches!(p as isize, -1..=3) {
                // SAFETY: as above.
                unsafe { GetProcAddress(self.library, name.as_ptr().cast()) }
            } else {
                p
            };
            if p.is_null() { Err(format!("OpenGL: {}", name.trim_end_matches('\0'))) } else { Ok(p) }
        }
    }

    impl Drop for Context {
        fn drop(&mut self) {
            // SAFETY: made in `open`, in the same thread.
            unsafe {
                (self.make_current)(null_mut(), null_mut());
                if !self.context.is_null() {
                    (self.delete)(self.context);
                }
                (self.close)(self.window);
            }
        }
    }
}
