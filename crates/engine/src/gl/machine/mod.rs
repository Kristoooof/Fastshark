//! Does what pages want from WebGL with the driver of the graphics card. All
//! of it is looked at first: what comes in here may be from a hostile page,
//! and drivers believe what they are told.

use super::driver::{Active, Area, Bytes, Fence, Gl, Kind};
use super::formats::{self, Extra, Kept, No, Sort, Store};
use super::glsl::{self, Allowed};
use super::{Answer, Given, Info, Op, Reader};
use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::CString;
use std::rc::Rc;

mod buffers;
mod frames;
mod programs;
mod questions;
mod textures;

const ENUM: u32 = 0x0500;
const VALUE: u32 = 0x0501;
const OPERATION: u32 = 0x0502;
const MEMORY: u32 = 0x0505;
const FRAMEBUFFER: u32 = 0x0506;

const ARRAY: u32 = 0x8892;
const ELEMENTS: u32 = 0x8893;
const PACK: u32 = 0x88EB;
const UNPACK: u32 = 0x88EC;
const UNIFORM: u32 = 0x8A11;
const FEEDBACK: u32 = 0x8C8E;
const COPY_READ: u32 = 0x8F36;
const COPY_WRITE: u32 = 0x8F37;

const DRAW_FB: u32 = 0x8CA9;
const READ_FB: u32 = 0x8CA8;
const BOTH_FB: u32 = 0x8D40;
const COLOR0: u32 = 0x8CE0;
const DEPTH_AT: u32 = 0x8D00;
const STENCIL_AT: u32 = 0x8D20;
const BOTH_AT: u32 = 0x821A;
const COMPLETE: u32 = 0x8CD5;

const FLAT: u32 = 0x0DE1;
const CUBE: u32 = 0x8513;
const DEEP: u32 = 0x806F;
const LAYERS: u32 = 0x8C1A;
const TARGETS: [u32; 4] = [FLAT, CUBE, DEEP, LAYERS];

/// Attributes, units and so on: more than these are never offered.
const ATTRIBUTES: usize = 16;
const UNITS: usize = 32;
const COLORS: usize = 8;
const BLOCKS: usize = 72;
const FEEDBACKS: usize = 4;
/// Objects of one page.
const MAX_OBJECTS: usize = 1 << 20;
/// Larger ones are not made, whatever the driver can.
const MAX_SIDE: i32 = 16384;
/// Pictures for the window that are under way.
const UNDER_WAY: usize = 2;

type Id = u32;

/// A part of a buffer: how large that is, which one, where it begins and how
/// long it is, or up to the end.
#[derive(Clone, Debug)]
struct Range {
    room: Rc<Cell<usize>>,
    id: Id,
    at: usize,
    size: Option<usize>,
}

#[derive(Debug, Default)]
struct Buffer {
    name: u32,
    size: Rc<Cell<usize>>,
    /// What indices are in it. They are checked before anything is drawn.
    indices: Option<Vec<u8>>,
    usage: u32,
    /// It was bound to a place, which decides what it is for.
    is_used: bool,
    /// The largest index in a part: kind, start, count.
    largest: Vec<((u32, usize, usize), u32)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Level {
    size: [i32; 3],
    kept: Kept,
    samples: i32,
}

#[derive(Debug, Default)]
struct Texture {
    name: u32,
    target: u32,
    /// By side and level.
    levels: HashMap<(u32, i32), Level>,
    is_fixed: bool,
    smaller: i32,
    wraps: [i32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Attached {
    Texture { id: Id, face: u32, level: i32, layer: i32 },
    Renderbuffer(Id),
}

#[derive(Debug, Default)]
struct Framebuffer {
    name: u32,
    at: HashMap<u32, Attached>,
    draws: Vec<u32>,
    reads: u32,
    /// The answer to whether it is complete, and when that was.
    state: Cell<(u64, u32)>,
}

#[derive(Clone, Debug, Default)]
struct Attribute {
    on: bool,
    /// On for the driver.
    is_on: bool,
    buffer: Id,
    room: Option<Rc<Cell<usize>>>,
    size: i32,
    kind: u32,
    normal: bool,
    whole: bool,
    stride: i32,
    offset: usize,
    divisor: u32,
}

#[derive(Debug, Default)]
struct VertexArray {
    name: u32,
    elements: Id,
    attributes: Vec<Attribute>,
}

#[derive(Debug, Default)]
struct Shader {
    name: u32,
    vertex: bool,
    text: String,
    log: String,
    compiled: bool,
    gone: bool,
}

#[derive(Clone, Debug)]
struct Uniform {
    size: usize,
    kind: u32,
}

#[derive(Debug, Default)]
struct Program {
    name: u32,
    shaders: [Id; 2],
    /// Names of the page and the places it wants for them.
    wanted: HashMap<String, u32>,
    varyings: Vec<String>,
    linked: bool,
    /// How often it was linked.
    links: u32,
    log: String,
    gone: bool,
    attributes: Vec<(Active, i32)>,
    uniforms: Vec<Active>,
    /// By place: the first of its uniform, and which one that is.
    places: HashMap<i32, Uniform>,
    /// Units of samplers: place, kind and unit.
    samplers: Vec<(i32, u32, usize)>,
    /// How large the buffer of each block has to be, and where it is bound.
    blocks: Vec<(usize, u32)>,
    /// How it shall be captured, if anything is.
    captures: bool,
}

#[derive(Debug)]
enum Object {
    Buffer(Buffer),
    Texture(Texture),
    Framebuffer(Framebuffer),
    Renderbuffer(u32, Option<Level>),
    VertexArray(VertexArray),
    Shader(Shader),
    Program(Program),
    /// With its target once it was begun.
    Query(u32, u32),
    Sampler(u32),
    Feedback(u32),
    Fence(Option<FenceOf>),
}

struct FenceOf(Fence);

impl std::fmt::Debug for FenceOf {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Fence")
    }
}

/// What the page draws into if it has not chosen anything else.
#[derive(Debug, Default)]
struct Screen {
    size: (i32, i32),
    draw: u32,
    color: u32,
    depth: u32,
    /// Without several samples for each pixel, if `draw` has them.
    plain: Option<(u32, u32)>,
    /// The same upside down, on its way to the window.
    turned: (u32, u32),
    /// It was shown, so it is empty before the next picture.
    is_old: bool,
}

/// Settings that are changed for a moment in here.
#[derive(Debug)]
struct Moment {
    scissor: bool,
    discard: bool,
    color: [f32; 4],
    depth: f32,
    stencil: i32,
    mask: [bool; 4],
    depth_mask: bool,
    stencil_mask: [u32; 2],
}

pub struct Machine {
    gl: Gl,
    second: bool,
    given: Given,
    samples: i32,
    extensions: HashSet<String>,
    screen: Screen,
    objects: HashMap<Id, Object>,
    errors: Vec<u32>,
    extra: Extra,
    allowed: Allowed,
    limits: Limits,
    /// By place, without those that belong to a vertex array.
    buffers: HashMap<u32, Id>,
    /// Those that blocks of uniforms read from.
    ranges: Vec<Option<Range>>,
    /// The same for what is captured, only for questions.
    captured: [Option<Range>; FEEDBACKS],
    array: Id,
    /// The one that is there without asking.
    own_array: VertexArray,
    program: Id,
    unit: usize,
    units: Vec<[Id; 4]>,
    samplers: [Id; UNITS],
    draw_to: Id,
    read_from: Id,
    renderbuffer: Id,
    feedback: Id,
    is_capturing: bool,
    is_paused: bool,
    queries: HashMap<u32, Id>,
    /// 0: floats, 1: whole, 2: whole without a sign.
    fixed: [u8; ATTRIBUTES],
    store: Store,
    pack: Store,
    flip: bool,
    premultiply: bool,
    keep: Moment,
    /// Counts up whenever something changes that framebuffers may consist of.
    epoch: u64,
    /// A black picture, for textures that are not complete.
    black: [u32; 2],
    /// Pictures on their way: the buffer, when it is there, and its size.
    under_way: VecDeque<(u32, Fence, (i32, i32))>,
    /// Buffers for the next ones, with their size.
    free: Vec<(u32, (i32, i32))>,
    /// Units that got the black picture for a moment: unit, target, place.
    undo: Vec<(usize, u32, usize)>,
    /// Whether each object for it is capturing, and whether it pauses.
    captures: HashMap<Id, (bool, bool)>,
    /// Extensions that only allow more numbers somewhere.
    has_minmax: bool,
    has_long: bool,
    has_slanted: bool,
    has_levels: bool,
    /// `readBuffer(NONE)` and `drawBuffers([NONE])` for the page's own picture.
    reads_nothing: bool,
    draws_nothing: bool,
    line: f32,
}

#[derive(Debug, Default)]
struct Limits {
    side: i32,
    cube: i32,
    deep: i32,
    layers: i32,
    renderbuffer: i32,
    colors: usize,
    units: usize,
    bindings: usize,
    uniform_step: usize,
    samples: i32,
}

type Done = Result<(), u32>;

impl std::convert::From<No> for u32 {
    fn from(n: No) -> u32 {
        match n {
            No::Enum => ENUM,
            No::Value => VALUE,
            No::Operation => OPERATION,
        }
    }
}

/// A picture from the page as it comes in.
struct Incoming<'a> {
    format: u32,
    kind: u32,
    data: &'a [u8],
    /// Its bytes are in the buffer for that, here.
    offset: Option<usize>,
    /// It has four usual bytes for each pixel, whatever the format says.
    is_picture: bool,
}

fn all(names: &[u32], v: u32) -> Result<u32, u32> {
    if names.contains(&v) { Ok(v) } else { Err(ENUM) }
}

fn is_mode(m: u32) -> Done {
    if m <= 6 { Ok(()) } else { Err(ENUM) }
}

/// The place of a target in the list for each unit.
fn place(target: u32) -> Option<usize> {
    TARGETS.iter().position(|t| *t == target)
}

const fn is_side(t: u32) -> bool {
    t >= 0x8515 && t <= 0x851A
}

/// What a sampler of a shader wants.
fn sampled(kind: u32) -> Option<u32> {
    Some(match kind {
        0x8B5E | 0x8B62 | 0x8DCA | 0x8DD2 => FLAT,
        0x8B60 | 0x8DCC | 0x8DD4 | 0x8DC5 => CUBE,
        0x8B5F | 0x8DCB | 0x8DD3 => DEEP,
        0x8DC1 | 0x8DC4 | 0x8DCF | 0x8DD7 => LAYERS,
        _ => return None,
    })
}

/// Which numbers a type has, 0: floats, 1: whole, 2: without a sign, 3: truth,
/// and in how many columns of how many.
fn shape(kind: u32) -> (u8, usize, usize) {
    match kind {
        0x1406 => (0, 1, 1),
        0x8B50..=0x8B52 => (0, 1, kind as usize - 0x8B50 + 2),
        0x8B5A..=0x8B5C => (0, kind as usize - 0x8B5A + 2, kind as usize - 0x8B5A + 2),
        0x8B65 => (0, 2, 3),
        0x8B66 => (0, 2, 4),
        0x8B67 => (0, 3, 2),
        0x8B68 => (0, 3, 4),
        0x8B69 => (0, 4, 2),
        0x8B6A => (0, 4, 3),
        0x1405 => (2, 1, 1),
        0x8DC6..=0x8DC8 => (2, 1, kind as usize - 0x8DC6 + 2),
        0x8B56 => (3, 1, 1),
        0x8B57..=0x8B59 => (3, 1, kind as usize - 0x8B57 + 2),
        0x8B53..=0x8B55 => (1, 1, kind as usize - 0x8B53 + 2),
        _ => (1, 1, 1),
    }
}

fn bytes_of(kind: u32) -> usize {
    match kind {
        0x1400 | 0x1401 => 1,
        0x1402 | 0x1403 | 0x140B => 2,
        _ => 4,
    }
}

/// Single settings that a page may ask for: their name, how many numbers, and
/// whether only WebGL 2 has them.
const SETTINGS: &[(u32, u8, bool)] = &[
    (0x846D, 2, false),
    (0x846E, 2, false),
    (0x0D55, 1, false),
    (0x8009, 1, false),
    (0x883D, 1, false),
    (0x80C8, 1, false),
    (0x80C9, 1, false),
    (0x80CA, 1, false),
    (0x80CB, 1, false),
    (0x8005, 4, false),
    (0x0D54, 1, false),
    (0x0C22, 4, false),
    (0x0C23, 4, false),
    (0x0B45, 1, false),
    (0x0D56, 1, false),
    (0x0B73, 1, false),
    (0x0B74, 1, false),
    (0x0B70, 2, false),
    (0x0B72, 1, false),
    (0x0B46, 1, false),
    (0x0D53, 1, false),
    (0x0D52, 1, false),
    (0x0B21, 1, false),
    (0x8B4D, 1, false),
    (0x851C, 1, false),
    (0x84E8, 1, false),
    (0x8872, 1, false),
    (0x0D33, 1, false),
    (0x8869, 1, false),
    (0x8B4C, 1, false),
    (0x0D3A, 2, false),
    (0x8038, 1, false),
    (0x2A00, 1, false),
    (0x80AA, 1, false),
    (0x80AB, 1, false),
    (0x80A9, 1, false),
    (0x80A8, 1, false),
    (0x0C10, 4, false),
    (0x8801, 1, false),
    (0x8800, 1, false),
    (0x8802, 1, false),
    (0x8803, 1, false),
    (0x8CA3, 1, false),
    (0x8CA4, 1, false),
    (0x8CA5, 1, false),
    (0x0D57, 1, false),
    (0x0B91, 1, false),
    (0x0B94, 1, false),
    (0x0B92, 1, false),
    (0x0B95, 1, false),
    (0x0B96, 1, false),
    (0x0B97, 1, false),
    (0x0B93, 1, false),
    (0x0B98, 1, false),
    (0x0D50, 1, false),
    (0x0BA2, 4, false),
    // WebGL 2
    (0x8073, 1, true),
    (0x88FF, 1, true),
    (0x8DFB, 1, true),
    (0x8DFD, 1, true),
    (0x8DFC, 1, true),
    (0x8B49, 1, true),
    (0x8B4A, 1, true),
    (0x8B4B, 1, true),
    (0x8A2B, 1, true),
    (0x8A2D, 1, true),
    (0x8A2E, 1, true),
    (0x8A2F, 1, true),
    (0x8A30, 1, true),
    (0x8A34, 1, true),
    (0x8A31, 1, true),
    (0x8A33, 1, true),
    (0x8CDF, 1, true),
    (0x8824, 1, true),
    (0x80E9, 1, true),
    (0x80E8, 1, true),
    (0x8D6B, 1, true),
    (0x8D57, 1, true),
    (0x84FD, 1, true),
    (0x8C8A, 1, true),
    (0x8C8B, 1, true),
    (0x8C80, 1, true),
    (0x9122, 1, true),
    (0x9125, 1, true),
    (0x8904, 1, true),
    (0x8905, 1, true),
    (0x9111, 1, true),
    (0x84FF, 1, false),
];

const SWITCHES: [u32; 9] = [0x0BE2, 0x0B44, 0x0B71, 0x0BD0, 0x8037, 0x809E, 0x80A0, 0x0C11, 0x0B90];
const DISCARD: u32 = 0x8C89;

macro_rules! object {
    ($name:ident, $change:ident, $kind:ident) => {
        fn $name(&self, id: Id) -> Option<&$kind> {
            if let Some(Object::$kind(o)) = self.objects.get(&id) { Some(o) } else { None }
        }
        #[allow(dead_code)]
        fn $change(&mut self, id: Id) -> Option<&mut $kind> {
            if let Some(Object::$kind(o)) = self.objects.get_mut(&id) { Some(o) } else { None }
        }
    };
}

impl Machine {
    pub fn open(second: bool, given: Given, size: (u32, u32)) -> Result<(Machine, Info), String> {
        let gl = Gl::open()?;
        let known: HashSet<String> = gl.extensions().into_iter().collect();
        let one = |k| gl.integers(k)[0];
        let limits = Limits {
            side: one(0x0D33).min(MAX_SIDE),
            cube: one(0x851C).min(MAX_SIDE),
            deep: one(0x8073).min(2048),
            layers: one(0x88FF).min(2048),
            renderbuffer: one(0x84E8).min(MAX_SIDE),
            colors: (one(0x8CDF).min(one(0x8824)).max(1) as usize).min(COLORS),
            units: (one(0x8B4D).max(1) as usize).min(UNITS),
            bindings: (one(0x8A2F).max(1) as usize).min(BLOCKS),
            uniform_step: one(0x8A34).max(1) as usize,
            samples: one(0x8D57).clamp(1, 16),
        };
        if limits.side < 2048 || one(0x8869) < ATTRIBUTES as i32 {
            return Err("OpenGL: túl kevés".into());
        }
        let has = |n: &str| known.contains(&format!("GL_{n}"));
        let mut names: Vec<&str> = vec![
            "EXT_color_buffer_half_float",
            "EXT_float_blend",
            "OES_texture_float_linear",
            "WEBGL_debug_renderer_info",
            "WEBGL_lose_context",
        ];
        for (n, on) in [
            (
                "EXT_texture_filter_anisotropic",
                has("EXT_texture_filter_anisotropic") || has("ARB_texture_filter_anisotropic"),
            ),
            ("WEBGL_compressed_texture_s3tc", has("EXT_texture_compression_s3tc")),
            ("WEBGL_compressed_texture_s3tc_srgb", has("EXT_texture_compression_s3tc") && has("EXT_texture_sRGB")),
            ("EXT_texture_compression_rgtc", true),
            ("EXT_texture_compression_bptc", true),
        ] {
            if on {
                names.push(n);
            }
        }
        names.extend(if second {
            &["EXT_color_buffer_float"][..]
        } else {
            &[
                "ANGLE_instanced_arrays",
                "EXT_blend_minmax",
                "EXT_frag_depth",
                "EXT_shader_texture_lod",
                "EXT_sRGB",
                "OES_element_index_uint",
                "OES_fbo_render_mipmap",
                "OES_standard_derivatives",
                "OES_texture_float",
                "OES_texture_half_float",
                "OES_texture_half_float_linear",
                "OES_vertex_array_object",
                "WEBGL_color_buffer_float",
                "WEBGL_depth_texture",
                "WEBGL_draw_buffers",
            ][..]
        });
        names.sort_unstable();
        let samples = if given.antialias { limits.samples.min(4) } else { 0 };
        let card = [gl.text(0x1F00), gl.text(0x1F01), gl.text(0x1F02)];
        let colors = limits.colors;
        let mut m = Machine {
            second,
            given,
            samples,
            extensions: names.iter().map(|n| n.to_string()).collect(),
            screen: Screen::default(),
            objects: HashMap::new(),
            errors: Vec::new(),
            extra: Extra::default(),
            allowed: Allowed { second, ..Allowed::default() },
            limits,
            buffers: HashMap::new(),
            ranges: vec![None; BLOCKS],
            captured: Default::default(),
            array: 0,
            own_array: VertexArray {
                name: gl.new_name(Kind::VertexArray),
                elements: 0,
                attributes: vec![Attribute::default(); ATTRIBUTES],
            },
            program: 0,
            unit: 0,
            units: vec![[0; 4]; UNITS],
            samplers: [0; UNITS],
            draw_to: 0,
            read_from: 0,
            renderbuffer: 0,
            feedback: 0,
            is_capturing: false,
            is_paused: false,
            queries: HashMap::new(),
            fixed: [0; ATTRIBUTES],
            store: Store::default(),
            pack: Store::default(),
            flip: false,
            premultiply: false,
            keep: Moment {
                scissor: false,
                discard: false,
                color: [0.0; 4],
                depth: 1.0,
                stencil: 0,
                mask: [true; 4],
                depth_mask: true,
                stencil_mask: [!0; 2],
            },
            epoch: 1,
            black: [gl.new_name(Kind::Texture), gl.new_name(Kind::Texture)],
            under_way: VecDeque::new(),
            free: Vec::new(),
            undo: Vec::new(),
            captures: HashMap::new(),
            has_minmax: false,
            has_long: false,
            has_slanted: false,
            has_levels: false,
            reads_nothing: false,
            draws_nothing: false,
            line: 1.0,
            gl,
        };
        m.begin();
        m.resize(size.0, size.1);
        m.gl.viewport(0, 0, size.0 as i32, size.1 as i32);
        m.gl.scissor(0, 0, size.0 as i32, size.1 as i32);
        if m.gl.check_framebuffer(DRAW_FB) != COMPLETE || !m.drivers_errors().is_empty() {
            return Err("OpenGL: nem lehet rajzolni".into());
        }
        let info = Info { extensions: names.iter().map(|n| n.to_string()).collect(), card, colors, samples: m.samples };
        Ok((m, info))
    }

    /// Settings that are always so in OpenGL ES.
    fn begin(&mut self) {
        let gl = &self.gl;
        gl.bind_vertex_array(self.own_array.name);
        gl.enable(0x8642); // size of points by the shader
        gl.enable(0x8DB9); // sRGB
        gl.enable(0x884F); // cubes without seams
        if self.second {
            gl.enable(0x8D69); // the largest index begins anew
        }
        for (target, name) in [FLAT, CUBE].into_iter().zip(self.black) {
            gl.bind_texture(target, name);
            let sides = if target == FLAT { FLAT..FLAT + 1 } else { 0x8515..0x851B };
            for target in sides {
                let a = Area { target, level: 0, at: [0; 3], size: [1; 3], deep: false };
                gl.tex_image(&a, 0x8058, 0x1908, 0x1401, Bytes::Here(&[0, 0, 0, 255]), 4);
            }
            gl.tex_parameter_i(target, 0x2801, 0x2600);
            gl.bind_texture(target, 0);
        }
    }

    object!(buffer, buffer_mut, Buffer);
    object!(texture, texture_mut, Texture);
    object!(framebuffer, framebuffer_mut, Framebuffer);
    object!(vertex_array, vertex_array_mut, VertexArray);
    object!(shader, shader_mut, Shader);
    object!(program_of, program_mut, Program);

    /// What the driver complains about.
    fn drivers_errors(&self) -> Vec<u32> {
        let mut all = Vec::new();
        for _ in 0..8 {
            match self.gl.get_error() {
                0 => break,
                e if !all.contains(&e) => all.push(e),
                _ => {}
            }
        }
        all
    }

    fn note_driver(&mut self) {
        for e in self.drivers_errors() {
            self.fail(e);
        }
    }

    fn fail(&mut self, e: u32) {
        // Some have more kinds, which no page knows.
        let e = if (0x0500..=0x0506).contains(&e) { e } else { OPERATION };
        if !self.errors.contains(&e) {
            self.errors.push(e);
        }
    }

    // ---- The picture of the page ----

    pub fn resize(&mut self, w: u32, h: u32) {
        let size = (w.clamp(1, self.limits.side as u32) as i32, h.clamp(1, self.limits.side as u32) as i32);
        if size == self.screen.size {
            // Setting the same size also empties it.
            self.screen.is_old = true;
            self.fresh();
            return;
        }
        self.drop_screen();
        let (gl, samples) = (&self.gl, self.samples);
        let buffer = |samples, format, at| {
            let r = gl.new_name(Kind::Renderbuffer);
            gl.bind_renderbuffer(0x8D41, r);
            gl.renderbuffer_storage(0x8D41, samples, format, size.0, size.1);
            gl.attach_renderbuffer(BOTH_FB, at, 0x8D41, r);
            r
        };
        let with = |samples, format| {
            let f = gl.new_name(Kind::Framebuffer);
            gl.bind_framebuffer(BOTH_FB, f);
            (f, buffer(samples, format, COLOR0))
        };
        let format = if self.given.alpha { 0x8058 } else { 0x8051 };
        let turned = with(0, 0x8058);
        let plain = (samples > 0).then(|| with(0, format));
        let (draw, color) = with(samples, format);
        let depth = match (self.given.depth, self.given.stencil) {
            (false, false) => 0,
            (_, true) => buffer(samples, 0x88F0, BOTH_AT),
            _ => buffer(samples, 0x81A6, DEPTH_AT),
        };
        self.screen = Screen { size, draw, color, depth, plain, turned, is_old: true };
        let r = self.renderbuffer;
        self.gl.bind_renderbuffer(0x8D41, self.renderbuffer_name(r));
        self.bind_frames();
        self.fresh();
    }

    fn drop_screen(&mut self) {
        let s = std::mem::take(&mut self.screen);
        for (f, r) in [(s.draw, s.color), s.plain.unwrap_or_default(), s.turned] {
            self.gl.delete(Kind::Framebuffer, f);
            self.gl.delete(Kind::Renderbuffer, r);
        }
        self.gl.delete(Kind::Renderbuffer, s.depth);
    }

    fn renderbuffer_name(&self, id: Id) -> u32 {
        if let Some(Object::Renderbuffer(n, _)) = self.objects.get(&id) { *n } else { 0 }
    }

    fn frame_name(&self, id: Id) -> u32 {
        self.framebuffer(id).map_or(self.screen.draw, |f| f.name)
    }

    fn bind_frames(&self) {
        self.gl.bind_framebuffer(DRAW_FB, self.frame_name(self.draw_to));
        self.gl.bind_framebuffer(READ_FB, self.frame_name(self.read_from));
    }

    /// Empties what `clear` names in the framebuffer that is bound, whatever
    /// the page has set.
    fn wipe(&self, mask: u32, color: [f32; 4]) {
        let (gl, k) = (&self.gl, &self.keep);
        gl.disable(0x0C11);
        gl.disable(DISCARD);
        gl.color_mask(1, 1, 1, 1);
        gl.depth_mask(1);
        gl.stencil_mask(0x0408, !0);
        let [r, g, b, a] = color;
        gl.clear_color(r, g, b, a);
        gl.clear_depth(1.0);
        gl.clear_stencil(0);
        gl.clear(mask);
        if k.scissor {
            gl.enable(0x0C11);
        }
        if k.discard {
            gl.enable(DISCARD);
        }
        let [r, g, b, a] = k.mask.map(u8::from);
        gl.color_mask(r, g, b, a);
        gl.depth_mask(k.depth_mask.into());
        gl.stencil_mask(0x0404, k.stencil_mask[0]);
        gl.stencil_mask(0x0405, k.stencil_mask[1]);
        let [r, g, b, a] = k.color;
        gl.clear_color(r, g, b, a);
        gl.clear_depth(k.depth);
        gl.clear_stencil(k.stencil);
    }

    /// Once a picture was shown, the next one starts empty.
    fn fresh(&mut self) {
        if !std::mem::take(&mut self.screen.is_old) {
            return;
        }
        self.gl.bind_framebuffer(DRAW_FB, self.screen.draw);
        // What the page draws to is a setting of the framebuffer.
        self.gl.draw_buffers(&[COLOR0]);
        self.wipe(0x4500, [0.0, 0.0, 0.0, if self.given.alpha { 0.0 } else { 1.0 }]);
        self.gl.draw_buffers(&[self.screen_draws()]);
        self.bind_frames();
    }

    fn screen_draws(&self) -> u32 {
        if self.draws_nothing { 0 } else { COLOR0 }
    }

    /// Before anything is read from the picture of the page or drawn into it.
    fn touch(&mut self) {
        if self.draw_to == 0 || self.read_from == 0 {
            self.fresh();
        }
    }

    /// Where the picture of the page can be read.
    fn readable(&self) -> u32 {
        let s = &self.screen;
        let Some((plain, _)) = s.plain else { return s.draw };
        let gl = &self.gl;
        gl.bind_framebuffer(READ_FB, s.draw);
        gl.bind_framebuffer(DRAW_FB, plain);
        self.copy_across((0, 0, s.size.0, s.size.1), (0, 0, s.size.0, s.size.1));
        plain
    }

    fn copy_across(&self, a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) {
        let k = &self.keep;
        self.gl.disable(0x0C11);
        self.gl.disable(DISCARD);
        self.gl.color_mask(1, 1, 1, 1);
        self.gl.blit(a.0, a.1, a.2, a.3, b.0, b.1, b.2, b.3, 0x4000, 0x2600);
        let [r, g, b, a] = k.mask.map(u8::from);
        self.gl.color_mask(r, g, b, a);
        if k.scissor {
            self.gl.enable(0x0C11);
        }
        if k.discard {
            self.gl.enable(DISCARD);
        }
    }

    /// Sends the picture on its way. `keep`: the page goes on with it.
    pub fn show(&mut self, keep: bool, tell: &mut dyn FnMut(u32, u32, Vec<u8>)) {
        while self.under_way.len() >= UNDER_WAY {
            self.arrived(u64::MAX, tell);
        }
        self.fresh();
        let (w, h) = self.screen.size;
        let from = self.readable();
        let gl = &self.gl;
        gl.bind_framebuffer(READ_FB, from);
        gl.bind_framebuffer(DRAW_FB, self.screen.turned.0);
        self.copy_across((0, 0, w, h), (0, h, w, 0));
        gl.bind_framebuffer(READ_FB, self.screen.turned.0);
        let known = self.free.pop();
        let b = known.map_or_else(|| gl.new_name(Kind::Buffer), |k| k.0);
        gl.bind_buffer(PACK, b);
        if known.is_none_or(|k| k.1 != (w, h)) {
            gl.buffer_data(PACK, &vec![0; w as usize * h as usize * 4], 0x88E1);
        }
        self.set_pack(&Store::TIGHT);
        // As the window wants it: blue first.
        gl.read_pixels_there([0, 0, w, h], 0x80E1, 0x8367, 0);
        self.set_pack(&self.pack);
        gl.bind_buffer(PACK, self.bound_name(PACK));
        self.under_way.push_back((b, gl.fence(), (w, h)));
        gl.flush();
        self.bind_frames();
        self.screen.is_old = !keep && !self.given.preserve;
    }

    /// Whether some picture is still on its way.
    pub fn is_waiting(&self) -> bool {
        !self.under_way.is_empty()
    }

    /// Hands over the next picture if it is there after so many nanoseconds.
    pub fn arrived(&mut self, time: u64, tell: &mut dyn FnMut(u32, u32, Vec<u8>)) {
        let Some((b, f, (w, h))) = self.under_way.pop_front() else { return };
        if !self.gl.is_done(&f, time.min(3_000_000_000)) && time != u64::MAX {
            self.under_way.push_front((b, f, (w, h)));
            return;
        }
        self.gl.delete_fence(f);
        let mut out = vec![0; w as usize * h as usize * 4];
        self.gl.bind_buffer(PACK, b);
        self.gl.read_buffer_part(PACK, 0, &mut out);
        self.gl.bind_buffer(PACK, self.bound_name(PACK));
        self.free.push((b, (w, h)));
        tell(w as u32, h as u32, out);
    }

    // ---- Settings ----

    fn set_pack(&self, s: &Store) {
        for (what, v) in [(0x0D05, s.align), (0x0D02, s.row), (0x0D04, s.skip_pixels), (0x0D03, s.skip_rows)] {
            self.gl.pixel_store(what, v as i32);
        }
    }

    fn set_unpack(&self, s: &Store) {
        let all = [
            (0x0CF5, s.align),
            (0x0CF2, s.row),
            (0x0CF4, s.skip_pixels),
            (0x0CF3, s.skip_rows),
            (0x806E, s.image),
            (0x806D, s.skip_images),
        ];
        for (what, v) in all {
            self.gl.pixel_store(what, v as i32);
        }
    }

    fn bound(&self, target: u32) -> Id {
        if target == ELEMENTS {
            return self.this_array().elements;
        }
        self.buffers.get(&target).copied().unwrap_or(0)
    }

    fn bound_name(&self, target: u32) -> u32 {
        self.buffer(self.bound(target)).map_or(0, |b| b.name)
    }

    fn this_array(&self) -> &VertexArray {
        self.vertex_array(self.array).unwrap_or(&self.own_array)
    }

    fn this_array_mut(&mut self) -> &mut VertexArray {
        match self.objects.get_mut(&self.array) {
            Some(Object::VertexArray(v)) => v,
            _ => &mut self.own_array,
        }
    }

    fn is_target(&self, t: u32) -> Done {
        let new = [PACK, UNPACK, UNIFORM, FEEDBACK, COPY_READ, COPY_WRITE];
        if t == ARRAY || t == ELEMENTS || self.second && new.contains(&t) { Ok(()) } else { Err(ENUM) }
    }

    fn texture_place(&self, target: u32) -> Result<usize, u32> {
        let n = place(target).ok_or(ENUM)?;
        if n > 1 && !self.second { Err(ENUM) } else { Ok(n) }
    }

    /// The texture that a call is about, by the place where it is bound.
    fn texture_at(&self, target: u32) -> Result<Id, u32> {
        let n = self.texture_place(if is_side(target) { CUBE } else { target })?;
        match self.units[self.unit][n] {
            0 => Err(OPERATION),
            id => Ok(id),
        }
    }

    fn side_limit(&self, target: u32) -> [i32; 3] {
        let l = &self.limits;
        match target {
            FLAT => [l.side, l.side, 1],
            DEEP => [l.deep; 3],
            LAYERS => [l.side, l.side, l.layers],
            _ => [l.cube, l.cube, 1],
        }
    }

    // ---- Whether something fits together ----

    /// The picture that is attached.
    fn attached(&self, a: &Attached) -> Option<Level> {
        match a {
            Attached::Renderbuffer(id) => match self.objects.get(id)? {
                Object::Renderbuffer(_, l) => *l,
                _ => None,
            },
            Attached::Texture { id, face, level, layer } => {
                let t = self.texture(*id)?;
                let l = *t.levels.get(&(*face, *level))?;
                (*layer < l.size[2].max(1)).then_some(l)
            }
        }
    }

    /// `FRAMEBUFFER_COMPLETE`, or what is wrong.
    fn check(&self, id: Id, target: u32) -> u32 {
        let Some(f) = self.framebuffer(id) else { return COMPLETE };
        let (when, known) = f.state.get();
        if when == self.epoch {
            return known;
        }
        let answer = self.look_at(f, target);
        f.state.set((self.epoch, answer));
        answer
    }

    fn look_at(&self, f: &Framebuffer, target: u32) -> u32 {
        if f.at.is_empty() {
            return 0x8CD7;
        }
        let mut first: Option<Level> = None;
        for (point, a) in &f.at {
            let Some(l) = self.attached(a).filter(|l| l.size[0] > 0 && l.size[1] > 0) else { return 0x8CD6 };
            let fits = match *point {
                DEPTH_AT => formats::has_depth(l.kept.inner) && (self.second || !formats::has_stencil(l.kept.inner)),
                STENCIL_AT => formats::has_stencil(l.kept.inner) && (self.second || !formats::has_depth(l.kept.inner)),
                BOTH_AT => formats::has_depth(l.kept.inner) && formats::has_stencil(l.kept.inner),
                _ => formats::is_color(&l.kept, self.second, &self.extra),
            };
            if !fits {
                return 0x8CD6;
            }
            match first {
                Some(o) if o.size[..2] != l.size[..2] => return 0x8CD9,
                Some(o) if o.samples != l.samples => return 0x8D56,
                _ => first = Some(l),
            }
        }
        let has = |p| f.at.contains_key(&p);
        let several = [DEPTH_AT, STENCIL_AT, BOTH_AT].iter().filter(|p| has(**p)).count() > 1;
        if several && (!self.second || f.at.get(&DEPTH_AT) != f.at.get(&STENCIL_AT)) {
            return 0x8CDD;
        }
        match self.gl.check_framebuffer(target) {
            COMPLETE => COMPLETE,
            0x8CDB | 0x8CDC => 0x8CDD,
            other => other,
        }
    }

    fn is_ready(&self, target: u32) -> Done {
        let id = if target == READ_FB { self.read_from } else { self.draw_to };
        if self.check(id, target) == COMPLETE { Ok(()) } else { Err(FRAMEBUFFER) }
    }

    /// What reading from a framebuffer gives.
    fn read_source(&self) -> Result<(i32, i32, Kept, i32), u32> {
        self.is_ready(READ_FB)?;
        let Some(f) = self.framebuffer(self.read_from) else {
            let kept = formats::stored(if self.given.alpha { 0x8058 } else { 0x8051 }).ok_or(OPERATION)?;
            return Ok((self.screen.size.0, self.screen.size.1, kept, 0));
        };
        let l = f.at.get(&f.reads).and_then(|a| self.attached(a)).ok_or(OPERATION)?;
        Ok((l.size[0], l.size[1], l.kept, l.samples))
    }

    /// Lets the driver read from the page's own picture.
    fn settle_screen(&self) {
        if self.read_from == 0 && self.screen.plain.is_some() {
            let plain = self.readable();
            self.gl.bind_framebuffer(DRAW_FB, self.frame_name(self.draw_to));
            self.gl.bind_framebuffer(READ_FB, plain);
        }
    }

    /// Whether a texture can give anything. Only WebGL 1 is so strict; newer
    /// drivers would not see anything wrong there.
    fn is_whole(&self, t: &Texture) -> bool {
        let sides = if t.target == CUBE { 0x8515..0x851B } else { t.target..t.target + 1 };
        let mut size = None;
        for s in sides {
            let Some(l) = t.levels.get(&(s, 0)) else { return false };
            if size.is_some_and(|o| o != l.size) || t.target == CUBE && l.size[0] != l.size[1] {
                return false;
            }
            size = Some(l.size);
        }
        let Some([w, h, _]) = size else { return false };
        if w == 0 || h == 0 {
            return false;
        }
        let is_plain = matches!(t.smaller, 0x2600 | 0x2601);
        let is_even = w & (w - 1) == 0 && h & (h - 1) == 0;
        is_even || is_plain && t.wraps == [0x812F; 2]
    }

    fn can_draw(&self) -> Done {
        if self.program_of(self.program).is_some_and(|p| p.linked) { Ok(()) } else { Err(OPERATION) }
    }

    /// Everything before the driver may draw. `top`: the largest index.
    fn ready(&mut self, top: Option<u32>, times: u32) -> Done {
        self.fresh_if_drawn();
        let p = self.program_of(self.program).filter(|p| p.linked).ok_or(OPERATION)?;
        self.is_ready(DRAW_FB)?;
        let array = self.this_array();
        for (a, at) in &p.attributes {
            let (numbers, columns, _) = shape(a.kind);
            for i in (*at..*at + columns as i32).filter(|i| *i >= 0) {
                let i = i as usize;
                let v = array.attributes.get(i).ok_or(OPERATION)?;
                if !v.on {
                    if self.fixed[i] != numbers {
                        return Err(OPERATION);
                    }
                    continue;
                }
                let room = v.room.as_ref().ok_or(OPERATION)?.get();
                let is_whole = if v.whole { if matches!(v.kind, 0x1401 | 0x1403 | 0x1405) { 2 } else { 1 } } else { 0 };
                if is_whole != numbers {
                    return Err(OPERATION);
                }
                let last = match v.divisor {
                    0 => top,
                    d => times.checked_sub(1).map(|t| t / d),
                };
                let size = v.size as usize * bytes_of(v.kind);
                let size = if matches!(v.kind, 0x8D9F | 0x8368) { 4 } else { size };
                let step = if v.stride > 0 { v.stride as usize } else { size };
                if let Some(last) = last
                    && (last as usize).checked_mul(step).and_then(|n| n.checked_add(v.offset + size)) > Some(room)
                {
                    return Err(OPERATION);
                }
            }
        }
        for (need, binding) in &p.blocks {
            let r = self.ranges.get(*binding as usize).and_then(Option::as_ref).ok_or(OPERATION)?;
            let left = r.room.get().saturating_sub(r.at);
            if r.size.map_or(left, |n| n.min(left)) < *need {
                return Err(OPERATION);
            }
        }
        if self.is_capturing && !self.is_paused && !p.captures {
            return Err(OPERATION);
        }
        // Nothing may be read while it is drawn into.
        let own: Vec<Id> = self.framebuffer(self.draw_to).map_or(Vec::new(), |f| {
            let id = |a: &Attached| if let Attached::Texture { id, .. } = a { Some(*id) } else { None };
            f.at.values().filter_map(id).collect()
        });
        let (mut kinds, mut broken) = ([0u32; UNITS], Vec::new());
        for (_, kind, unit) in &p.samplers {
            let target = sampled(*kind).ok_or(OPERATION)?;
            let seen = kinds.get_mut(*unit).ok_or(OPERATION)?;
            if *seen != 0 && *seen != *kind {
                return Err(OPERATION);
            }
            *seen = *kind;
            let n = place(target).unwrap_or(0);
            let id = self.units[*unit][n];
            if id != 0 && own.contains(&id) {
                return Err(OPERATION);
            }
            if !self.second && self.texture(id).is_none_or(|t| !self.is_whole(t)) {
                broken.push((*unit, target, n));
            }
        }
        for (unit, target, n) in &broken {
            self.gl.active_texture(0x84C0 + *unit as u32);
            self.gl.bind_texture(*target, self.black[*n]);
        }
        let gl = &self.gl;
        let array = match self.objects.get_mut(&self.array) {
            Some(Object::VertexArray(v)) => v,
            _ => &mut self.own_array,
        };
        for (i, a) in array.attributes.iter_mut().enumerate() {
            let wanted = a.on && a.room.is_some();
            if wanted != a.is_on {
                a.is_on = wanted;
                if wanted { gl.enable_attribute(i as u32) } else { gl.disable_attribute(i as u32) }
            }
        }
        self.undo = broken;
        Ok(())
    }

    fn drawn(&mut self) {
        for (unit, target, n) in std::mem::take(&mut self.undo) {
            self.gl.active_texture(0x84C0 + unit as u32);
            let name = self.texture(self.units[unit][n]).map_or(0, |t| t.name);
            self.gl.bind_texture(target, name);
        }
        self.gl.active_texture(0x84C0 + self.unit as u32);
    }

    fn fresh_if_drawn(&mut self) {
        if self.draw_to == 0 {
            self.fresh();
        }
    }

    // ---- Calls ----

    /// Does all that a page has sent. The last call may want an answer.
    pub fn run(&mut self, calls: &[u8]) -> Option<Answer> {
        let mut last = None;
        for (op, n, data) in Reader::new(calls) {
            last = self.call(op, &n, data).unwrap_or_else(|e| {
                self.fail(e);
                None
            });
        }
        last
    }

    fn call(&mut self, op: Op, n: &[f64], data: &[u8]) -> Result<Option<Answer>, u32> {
        // Missing numbers are zero; too large ones stop at the end.
        let u = |i: usize| n.get(i).map_or(0, |v| *v as i64 as u32);
        let s = |i: usize| n.get(i).map_or(0, |v| *v as i64 as i32);
        let f = |i: usize| n.get(i).map_or(0.0, |v| *v as f32);
        let b = |i: usize| n.get(i).is_some_and(|v| *v != 0.0);
        let size = |i: usize| {
            let v = n.get(i).copied().unwrap_or(0.0);
            if (0.0..=9e15).contains(&v) { Ok(v as usize) } else { Err(VALUE) }
        };
        let gl = &self.gl;
        use Op::*;
        match op {
            fail => self.fail(u(0)),
            getError => {
                self.note_driver();
                let e = if self.errors.is_empty() { 0 } else { self.errors.remove(0) };
                return Ok(Some(Answer::number(e)));
            }
            enableExtension => {
                let name = String::from_utf8_lossy(data).into_owned();
                if self.extensions.contains(&name) {
                    self.switch_on(&name);
                }
            }
            resize => self.resize(u(0), u(1)),
            activeTexture => {
                let i = u(0).wrapping_sub(0x84C0) as usize;
                if i >= self.limits.units {
                    return Err(ENUM);
                }
                gl.active_texture(u(0));
                self.unit = i;
            }
            create => self.create(u(0), u(1), u(2))?,
            delete => self.delete(u(0)),
            attachShader => self.attach(u(0), u(1))?,
            detachShader => {
                let (name, p) = (self.shader(u(1)).ok_or(OPERATION)?.name, self.program_mut(u(0)).ok_or(OPERATION)?);
                let i = p.shaders.iter().position(|x| *x == u(1)).ok_or(OPERATION)?;
                p.shaders[i] = 0;
                let p = p.name;
                self.gl.detach_shader(p, name);
            }
            shaderSource => {
                let text = String::from_utf8_lossy(data).into_owned();
                self.shader_mut(u(0)).ok_or(OPERATION)?.text = text;
            }
            compileShader => self.compile(u(0))?,
            linkProgram => self.link(u(0))?,
            bindAttribLocation => {
                if u(1) as usize >= ATTRIBUTES {
                    return Err(VALUE);
                }
                let name = String::from_utf8_lossy(data).into_owned();
                if name.starts_with("gl_") {
                    return Err(OPERATION);
                }
                self.program_mut(u(0)).ok_or(OPERATION)?.wanted.insert(name, u(1));
            }
            transformFeedbackVaryings => {
                all(&[0x8C8C, 0x8C8D], u(1))?;
                let names: Vec<String> = String::from_utf8_lossy(data).lines().map(str::to_string).collect();
                if u(1) == 0x8C8D && names.len() > FEEDBACKS {
                    return Err(VALUE);
                }
                let p = self.program_mut(u(0)).ok_or(OPERATION)?;
                let list: Vec<CString> = names.iter().filter_map(|n| CString::new(self::varying(n)).ok()).collect();
                (p.varyings, p.log) = (names, String::new());
                let name = p.name;
                self.gl.feedback_varyings(name, &list, u(1));
            }
            useProgram => {
                if u(0) != 0 && !self.program_of(u(0)).ok_or(OPERATION)?.linked || self.is_capturing && !self.is_paused
                {
                    return Err(OPERATION);
                }
                let old = std::mem::replace(&mut self.program, u(0));
                self.gl.use_program(self.program_of(u(0)).map_or(0, |p| p.name));
                if old != u(0) && self.program_of(old).is_some_and(|p| p.gone) {
                    self.objects.remove(&old);
                }
            }
            validateProgram => gl.validate_program(self.program_of(u(0)).ok_or(OPERATION)?.name),
            getShaderParameter
            | getProgramParameter
            | getShaderInfoLog
            | getProgramInfoLog
            | getAttribLocation
            | getUniformLocation
            | getFragDataLocation
            | getActiveAttrib
            | getActiveUniform
            | getUniform
            | getTransformFeedbackVarying
            | getActiveUniformBlockName
            | getActiveUniformBlockParameter
            | getActiveUniforms
            | getUniformBlockIndex => return self.about_program(op, n, data).map(Some),
            uniformBlockBinding => {
                let p = self.program_mut(u(0)).ok_or(OPERATION)?;
                if u(2) as usize >= BLOCKS {
                    return Err(VALUE);
                }
                p.blocks.get_mut(u(1) as usize).ok_or(VALUE)?.1 = u(2);
                let p = p.name;
                if u(2) as usize >= self.limits.bindings {
                    return Err(VALUE);
                }
                self.gl.block_binding(p, u(1), u(2));
            }
            getBufferParameter => {
                self.is_target(u(0))?;
                let x = self.buffer(self.bound(u(0))).ok_or(OPERATION)?;
                let v = if u(1) == 0x8764 { x.size.get() as f64 } else { f64::from(x.usage.max(1)) };
                let v = if v == 1.0 && u(1) != 0x8764 { f64::from(0x88E4) } else { v };
                return Ok(Some(Answer { numbers: vec![v], ..Answer::default() }));
            }
            getIndexedParameter => return self.indexed(u(0), u(1)).map(Some),
            uniform => self.uniform(n, data)?,
            uniformMatrix => self.uniform_matrix(n, data)?,

            bindBuffer => self.bind_buffer(u(0), u(1))?,
            bindBufferBase => self.bind_range(u(0), u(1), u(2), 0, None)?,
            bindBufferRange => {
                let (at, count) = (size(3)?, size(4)?);
                if count == 0 || u(0) == UNIFORM && !at.is_multiple_of(self.limits.uniform_step) {
                    return Err(VALUE);
                }
                if u(0) == FEEDBACK && (at % 4 != 0 || count % 4 != 0) {
                    return Err(VALUE);
                }
                self.bind_range(u(0), u(1), u(2), at, Some(count))?;
            }
            bufferData => self.buffer_data(u(0), n.get(2).map(|_| size(2)).transpose()?, data, u(1))?,
            bufferSubData => {
                self.is_target(u(0))?;
                let (id, at) = (self.bound(u(0)), size(1)?);
                let x = self.buffer_mut(id).ok_or(OPERATION)?;
                if at.checked_add(data.len()).is_none_or(|e| e > x.size.get()) {
                    return Err(VALUE);
                }
                if let Some(i) = &mut x.indices {
                    i[at..at + data.len()].copy_from_slice(data);
                    x.largest.clear();
                }
                self.gl.buffer_part(u(0), at, data);
            }
            copyBufferSubData => self.copy_buffer(u(0), u(1), size(2)?, size(3)?, size(4)?)?,
            getBufferSubData => {
                self.is_target(u(0))?;
                let (at, count) = (size(1)?, size(2)?);
                let x = self.buffer(self.bound(u(0))).ok_or(OPERATION)?;
                if at.checked_add(count).is_none_or(|e| e > x.size.get()) {
                    return Err(VALUE);
                }
                if u(0) == FEEDBACK && self.is_capturing {
                    return Err(OPERATION);
                }
                let mut out = vec![0; count];
                gl.read_buffer_part(u(0), at, &mut out);
                return Ok(Some(Answer { bytes: out, ..Answer::default() }));
            }

            bindVertexArray => {
                let name = match u(0) {
                    0 => self.own_array.name,
                    id => self.vertex_array(id).ok_or(OPERATION)?.name,
                };
                gl.bind_vertex_array(name);
                self.array = u(0);
            }
            enableVertexAttribArray | disableVertexAttribArray => {
                self.this_array_mut().attributes.get_mut(u(0) as usize).ok_or(VALUE)?.on =
                    op == enableVertexAttribArray;
            }
            vertexAttribPointer => self.pointer(n, size(5)?, false)?,
            vertexAttribIPointer => self.pointer(n, size(5)?, true)?,
            vertexAttribDivisor => {
                self.this_array_mut().attributes.get_mut(u(0) as usize).ok_or(VALUE)?.divisor = u(1);
                self.gl.attribute_divisor(u(0), u(1));
            }
            vertexAttrib => {
                let i = u(0);
                *self.fixed.get_mut(i as usize).ok_or(VALUE)? = u(1).min(2) as u8;
                match u(1) {
                    0 => gl.attribute_floats(i, [f(2), f(3), f(4), f(5)]),
                    1 => gl.attribute_ints(i, [s(2), s(3), s(4), s(5)]),
                    _ => gl.attribute_uints(i, [u(2), u(3), u(4), u(5)]),
                }
            }
            getVertexAttrib => {
                let i = u(0) as usize;
                let a = self.this_array().attributes.get(i).ok_or(VALUE)?;
                let one = |v: f64| Answer { numbers: vec![v], ..Answer::default() };
                return Ok(Some(match u(1) {
                    0x889F => one(a.buffer.into()),
                    0x8622 => one(f64::from(u8::from(a.on))),
                    0x8623 => one(if a.size == 0 { 4.0 } else { a.size.into() }),
                    0x8624 => one(a.stride.into()),
                    0x8625 => one(if a.kind == 0 { 5126.0 } else { a.kind.into() }),
                    0x886A => one(f64::from(u8::from(a.normal))),
                    0x88FD if self.second => one(f64::from(u8::from(a.whole))),
                    0x88FE => one(a.divisor.into()),
                    0x8645 => one(a.offset as f64),
                    // What it has as a whole is known to the page.
                    _ => return Err(ENUM),
                }));
            }

            bindTexture => self.bind_texture(u(0), u(1))?,
            bindSampler => {
                if u(0) as usize >= self.limits.units {
                    return Err(VALUE);
                }
                let name = match (u(1), self.objects.get(&u(1))) {
                    (0, _) => 0,
                    (_, Some(Object::Sampler(s))) => *s,
                    _ => return Err(OPERATION),
                };
                gl.bind_sampler(u(0), name);
                self.samplers[u(0) as usize] = u(1);
            }
            texParameter => self.tex_parameter(u(0), u(1), n.get(2).copied().unwrap_or(0.0))?,
            samplerParameter => {
                let Some(Object::Sampler(name)) = self.objects.get(&u(0)) else { return Err(OPERATION) };
                self.is_setting(u(1), s(2), true)?;
                match u(1) {
                    0x813A | 0x813B | 0x84FE => gl.sampler_parameter_f(*name, u(1), f(2)),
                    _ => gl.sampler_parameter_i(*name, u(1), s(2)),
                }
            }
            pixelStorei => self.pixel_store(u(0), s(1))?,
            texImage => self.tex_image(n, data)?,
            texSubImage => self.tex_part(n, data)?,
            texStorage => self.tex_storage(n)?,
            compressedTexImage => self.compressed(n, data, false)?,
            compressedTexSubImage => self.compressed(n, data, true)?,
            copyTexImage2D => self.copy_image(n)?,
            copyTexSubImage => self.copy_part(n)?,
            generateMipmap => self.smaller_ones(u(0))?,

            bindFramebuffer => {
                if !(u(0) == BOTH_FB || self.second && matches!(u(0), READ_FB | DRAW_FB)) {
                    return Err(ENUM);
                }
                if u(1) != 0 && self.framebuffer(u(1)).is_none() {
                    return Err(OPERATION);
                }
                if u(0) != READ_FB {
                    self.draw_to = u(1);
                }
                if u(0) != DRAW_FB {
                    self.read_from = u(1);
                }
                self.gl.bind_framebuffer(u(0), self.frame_name(u(1)));
            }
            bindRenderbuffer => {
                all(&[0x8D41], u(0))?;
                if u(1) != 0 && self.renderbuffer_name(u(1)) == 0 {
                    return Err(OPERATION);
                }
                gl.bind_renderbuffer(0x8D41, self.renderbuffer_name(u(1)));
                self.renderbuffer = u(1);
            }
            renderbufferStorage => self.renderbuffer_storage(s(1), u(2), s(3), s(4))?,
            framebufferTexture => self.attach_texture(n)?,
            framebufferRenderbuffer => {
                let id = u(3);
                all(&[0x8D41], u(2))?;
                let name = self.renderbuffer_name(id);
                if id != 0 && name == 0 {
                    return Err(OPERATION);
                }
                self.attach_to(u(0), u(1), (id != 0).then_some(Attached::Renderbuffer(id)))?;
                self.gl.attach_renderbuffer(u(0), u(1), 0x8D41, name);
            }
            checkFramebufferStatus => {
                if !(u(0) == BOTH_FB || self.second && matches!(u(0), READ_FB | DRAW_FB)) {
                    return Err(ENUM);
                }
                let id = if u(0) == READ_FB { self.read_from } else { self.draw_to };
                return Ok(Some(Answer::number(self.check(id, u(0)))));
            }
            getFramebufferAttachmentParameter => return self.about_attachment(u(0), u(1), u(2)).map(Some),
            getRenderbufferParameter => return self.about_renderbuffer(u(1)).map(Some),
            getTexParameter => {
                let t = self.texture(self.texture_at(u(0))?).ok_or(OPERATION)?;
                let v = match u(1) {
                    0x912F => f64::from(u8::from(t.is_fixed)),
                    k => {
                        self.is_setting(k, 0, false)?;
                        f64::from(gl.texture_number(u(0), k))
                    }
                };
                return Ok(Some(Answer { numbers: vec![v], ..Answer::default() }));
            }
            getSamplerParameter => {
                let Some(Object::Sampler(name)) = self.objects.get(&u(0)) else { return Err(OPERATION) };
                self.is_setting(u(1), 0, true)?;
                let v = f64::from(gl.sampler_number(*name, u(1)));
                return Ok(Some(Answer { numbers: vec![v], ..Answer::default() }));
            }
            drawBuffers => self.draw_buffers(n)?,
            readBuffer => {
                let from = u(0);
                if self.read_from == 0 {
                    all(&[0, 0x0405], from)?;
                    self.reads_nothing = from == 0;
                } else {
                    if from != 0 && !(COLOR0..COLOR0 + self.limits.colors as u32).contains(&from) {
                        return Err(if from == 0x0405 { OPERATION } else { ENUM });
                    }
                    let id = self.read_from;
                    self.framebuffer_mut(id).ok_or(OPERATION)?.reads = from;
                    self.gl.read_buffer(from);
                }
            }
            blitFramebuffer => self.blit(n)?,
            invalidateFramebuffer => {}
            readPixels => return self.read_pixels(n),
            clear => {
                if u(0) & !0x4500 != 0 {
                    return Err(VALUE);
                }
                self.fresh_if_drawn();
                self.is_ready(DRAW_FB)?;
                self.gl.clear(u(0));
            }
            clearBuffer => {
                self.fresh_if_drawn();
                self.is_ready(DRAW_FB)?;
                let (what, i, gl) = (u(1), s(2), &self.gl);
                match (u(0), what) {
                    (3, 0x84F9) if i == 0 => gl.clear_buffer_fi(what, 0, f(3), s(4)),
                    (0, 0x1801) if i == 0 => gl.clear_floats(what, 0, [f(3), 0.0, 0.0, 0.0]),
                    (1, 0x1802) if i == 0 => gl.clear_ints(what, 0, [s(3), 0, 0, 0]),
                    (k @ 0..=2, 0x1800) if (0..self.limits.colors as i32).contains(&i) => {
                        let sort = self.framebuffer(self.draw_to).map_or(Some(Sort::Usual), |x| {
                            let point = x.draws.get(i as usize).filter(|p| **p != 0)?;
                            Some(formats::sort(self.attached(x.at.get(point)?)?.kept.inner))
                        });
                        let fits = match sort {
                            None => return Ok(None),
                            Some(Sort::Usual | Sort::Float) => k == 0,
                            Some(Sort::Int) => k == 1,
                            Some(Sort::Uint) => k == 2,
                        };
                        if !fits {
                            return Err(OPERATION);
                        }
                        match k {
                            0 => gl.clear_floats(what, i, [f(3), f(4), f(5), f(6)]),
                            1 => gl.clear_ints(what, i, [s(3), s(4), s(5), s(6)]),
                            _ => gl.clear_uints(what, i, [u(3), u(4), u(5), u(6)]),
                        }
                    }
                    (_, 0x1800..=0x1802 | 0x84F9) => return Err(VALUE),
                    _ => return Err(ENUM),
                }
            }

            drawArrays => {
                self.can_draw()?;
                is_mode(u(0))?;
                let (first, count, times) = (s(1), s(2), s(3));
                if first < 0 || count < 0 || times < 0 {
                    return Err(VALUE);
                }
                let top = if count > 0 { Some(first.checked_add(count - 1).ok_or(OPERATION)? as u32) } else { None };
                self.ready(top, times as u32)?;
                if count > 0 && times > 0 {
                    self.gl.draw_arrays(u(0), first, count, times);
                }
                self.drawn();
            }
            drawElements => self.draw_elements(u(0), s(1), u(2), size(3)?, s(4))?,
            enable | disable => {
                let k = u(0);
                if !(SWITCHES.contains(&k) || self.second && k == DISCARD) {
                    return Err(ENUM);
                }
                let on = op == enable;
                if on {
                    gl.enable(k)
                } else {
                    gl.disable(k)
                }
                match k {
                    0x0C11 => self.keep.scissor = on,
                    DISCARD => self.keep.discard = on,
                    _ => {}
                }
            }
            blendColor => gl.blend_color(f(0), f(1), f(2), f(3)),
            blendEquation => {
                let mut known = vec![0x8006, 0x800A, 0x800B];
                if self.second || self.has_minmax {
                    known.extend([0x8007, 0x8008]);
                }
                all(&known, u(0))?;
                gl.blend_equation(u(0), all(&known, u(1))?);
            }
            blendFunc => {
                for i in 0..4 {
                    let is_known = matches!(u(i), 0 | 1 | 0x0300..=0x0308 | 0x8001..=0x8004);
                    if !is_known || u(i) == 0x0308 && i % 2 == 1 && !self.second {
                        return Err(ENUM);
                    }
                }
                let is_fixed = |v| matches!(v, 0x8001 | 0x8002);
                let is_alpha = |v| matches!(v, 0x8003 | 0x8004);
                if !self.second && (is_fixed(u(0)) && is_alpha(u(1)) || is_alpha(u(0)) && is_fixed(u(1))) {
                    return Err(OPERATION);
                }
                gl.blend_func(u(0), u(1), u(2), u(3));
            }
            clearColor => {
                let c = [f(0), f(1), f(2), f(3)].map(|v| if v.is_nan() { 0.0 } else { v });
                gl.clear_color(c[0], c[1], c[2], c[3]);
                self.keep.color = c;
            }
            clearDepth => {
                gl.clear_depth(f(0).clamp(0.0, 1.0));
                self.keep.depth = f(0).clamp(0.0, 1.0);
            }
            clearStencil => {
                gl.clear_stencil(s(0));
                self.keep.stencil = s(0);
            }
            colorMask => {
                let m = [b(0), b(1), b(2), b(3)];
                gl.color_mask(m[0].into(), m[1].into(), m[2].into(), m[3].into());
                self.keep.mask = m;
            }
            cullFace => gl.cull_face(all(&[0x0404, 0x0405, 0x0408], u(0))?),
            depthFunc => gl.depth_func(if (0x0200..=0x0207).contains(&u(0)) { u(0) } else { return Err(ENUM) }),
            depthMask => {
                gl.depth_mask(b(0).into());
                self.keep.depth_mask = b(0);
            }
            depthRange => {
                if f(0) > f(1) {
                    return Err(OPERATION);
                }
                gl.depth_range(f(0), f(1));
            }
            frontFace => gl.front_face(all(&[0x0900, 0x0901], u(0))?),
            lineWidth => {
                if f(0).is_nan() || f(0) <= 0.0 {
                    return Err(VALUE);
                }
                // Others are not offered.
                gl.line_width(1.0);
                self.line = f(0);
            }
            hint => {
                all(&[0x8192, 0x8B8B], u(0))?;
                all(&[0x1100, 0x1101, 0x1102], u(1))?;
            }
            polygonOffset => gl.polygon_offset(f(0), f(1)),
            sampleCoverage => gl.sample_coverage(f(0), b(1).into()),
            scissor | viewport => {
                if s(2) < 0 || s(3) < 0 {
                    return Err(VALUE);
                }
                if op == scissor { gl.scissor(s(0), s(1), s(2), s(3)) } else { gl.viewport(s(0), s(1), s(2), s(3)) }
            }
            stencilFunc => {
                all(&[0x0404, 0x0405, 0x0408], u(0))?;
                if !(0x0200..=0x0207).contains(&u(1)) {
                    return Err(ENUM);
                }
                gl.stencil_func(u(0), u(1), s(2), u(3));
            }
            stencilMask => {
                gl.stencil_mask(all(&[0x0404, 0x0405, 0x0408], u(0))?, u(1));
                if u(0) != 0x0405 {
                    self.keep.stencil_mask[0] = u(1);
                }
                if u(0) != 0x0404 {
                    self.keep.stencil_mask[1] = u(1);
                }
            }
            stencilOp => {
                all(&[0x0404, 0x0405, 0x0408], u(0))?;
                for i in 1..4 {
                    all(&[0x1E00, 0, 0x1E01, 0x1E02, 0x1E03, 0x150A, 0x8507, 0x8508], u(i))?;
                }
                gl.stencil_op(u(0), u(1), u(2), u(3));
            }
            isEnabled => {
                if !(SWITCHES.contains(&u(0)) || self.second && u(0) == DISCARD) {
                    return Err(ENUM);
                }
                return Ok(Some(Answer::number(gl.is_enabled(u(0)).into())));
            }
            getParameter => return self.setting(u(0)).map(Some),
            getInternalformatParameter => {
                let k = formats::drawable(u(1), true, &self.extra).ok_or(ENUM)?;
                let is_whole = matches!(formats::sort(k.inner), Sort::Int | Sort::Uint);
                let all = if is_whole { Vec::new() } else { gl.samples(k.inner) };
                let numbers = all.into_iter().filter(|n| *n <= self.limits.samples).map(f64::from).collect();
                return Ok(Some(Answer { numbers, ..Answer::default() }));
            }

            beginQuery => {
                all(&[0x8C2F, 0x8D6A, 0x8C88], u(0))?;
                let place = if u(0) == 0x8C88 { 1 } else { 0 };
                if self.queries.contains_key(&place) {
                    return Err(OPERATION);
                }
                let Some(Object::Query(name, target)) = self.objects.get_mut(&u(1)) else { return Err(OPERATION) };
                if *target != 0 && *target != u(0) {
                    return Err(OPERATION);
                }
                *target = u(0);
                self.gl.begin_query(u(0), *name);
                self.queries.insert(place, u(1));
            }
            endQuery => {
                all(&[0x8C2F, 0x8D6A, 0x8C88], u(0))?;
                let place = if u(0) == 0x8C88 { 1 } else { 0 };
                let id = self.queries.get(&place).copied().ok_or(OPERATION)?;
                if !matches!(self.objects.get(&id), Some(Object::Query(_, t)) if *t == u(0)) {
                    return Err(OPERATION);
                }
                self.queries.remove(&place);
                self.gl.end_query(u(0));
            }
            getQueryParameter => {
                all(&[0x8866, 0x8867], u(1))?;
                let Some(Object::Query(name, target)) = self.objects.get(&u(0)) else { return Err(OPERATION) };
                if *target == 0 || self.queries.values().any(|q| *q == u(0)) {
                    return Err(OPERATION);
                }
                return Ok(Some(Answer::number(gl.query_result(*name, u(1)))));
            }
            fenceSync => {
                let fence = Object::Fence(Some(FenceOf(gl.fence())));
                gl.flush();
                self.objects.insert(u(0), fence);
            }
            clientWaitSync => {
                let Some(Object::Fence(Some(x))) = self.objects.get(&u(0)) else { return Err(OPERATION) };
                let time = n.get(1).map_or(0, |t| t.clamp(0.0, 1e9) as u64);
                return Ok(Some(Answer::number(gl.is_done(&x.0, time).into())));
            }

            bindTransformFeedback => {
                all(&[0x8E22], u(0))?;
                if self.is_capturing && !self.is_paused {
                    return Err(OPERATION);
                }
                let name = match (u(1), self.objects.get(&u(1))) {
                    (0, _) => 0,
                    (_, Some(Object::Feedback(n))) => *n,
                    _ => return Err(OPERATION),
                };
                gl.bind_feedback(0x8E22, name);
                self.feedback = u(1);
                (self.is_capturing, self.is_paused) = self.captures.get(&u(1)).copied().unwrap_or_default();
            }
            beginTransformFeedback => {
                all(&[0, 1, 4], u(0))?;
                let captures = self.program_of(self.program).is_some_and(|p| p.captures);
                if self.is_capturing || !captures {
                    return Err(OPERATION);
                }
                self.note_driver();
                self.gl.begin_feedback(u(0));
                // Without buffers the driver has said no.
                let wrong = self.drivers_errors();
                if let Some(e) = wrong.first() {
                    return Err(*e);
                }
                self.set_capturing(true, false);
            }
            endTransformFeedback | pauseTransformFeedback | resumeTransformFeedback => {
                let wanted = match op {
                    endTransformFeedback => self.is_capturing,
                    pauseTransformFeedback => self.is_capturing && !self.is_paused,
                    _ => self.is_capturing && self.is_paused,
                };
                if !wanted {
                    return Err(OPERATION);
                }
                match op {
                    endTransformFeedback => {
                        gl.end_feedback();
                        self.set_capturing(false, false);
                    }
                    pauseTransformFeedback => {
                        gl.pause_feedback();
                        self.set_capturing(true, true);
                    }
                    _ => {
                        gl.resume_feedback();
                        self.set_capturing(true, false);
                    }
                }
            }
            flush => gl.flush(),
            finish => gl.finish(),
        }
        Ok(None)
    }

    fn set_capturing(&mut self, on: bool, paused: bool) {
        (self.is_capturing, self.is_paused) = (on, paused);
        self.captures.insert(self.feedback, (on, paused));
    }

    fn switch_on(&mut self, name: &str) {
        let (x, a) = (&mut self.extra, &mut self.allowed);
        match name {
            "OES_texture_float" => (x.float, x.draws_float) = (true, true),
            "OES_texture_half_float" => (x.half, x.draws_half) = (true, true),
            "WEBGL_color_buffer_float" => (x.float, x.draws_float) = (true, true),
            "EXT_color_buffer_float" => (x.draws_float, x.draws_half) = (true, true),
            "EXT_color_buffer_half_float" => x.draws_half = true,
            "WEBGL_depth_texture" => x.depth = true,
            "EXT_sRGB" => x.srgb = true,
            "WEBGL_compressed_texture_s3tc" => x.s3tc = true,
            "WEBGL_compressed_texture_s3tc_srgb" => x.s3tc_srgb = true,
            "EXT_texture_compression_rgtc" => x.rgtc = true,
            "EXT_texture_compression_bptc" => x.bptc = true,
            "EXT_blend_minmax" => self.has_minmax = true,
            "OES_fbo_render_mipmap" => self.has_levels = true,
            "OES_element_index_uint" => self.has_long = true,
            "EXT_texture_filter_anisotropic" => self.has_slanted = true,
            "OES_standard_derivatives" => a.derivatives = true,
            "EXT_frag_depth" => a.frag_depth = true,
            "EXT_shader_texture_lod" => a.texture_lod = true,
            "WEBGL_draw_buffers" => a.draw_buffers = true,
            _ => {}
        }
        self.epoch += 1;
    }

    // ---- Objects ----

    /// `(number, kind, what sort of shader)`
    fn create(&mut self, id: Id, kind: u32, more: u32) -> Done {
        if id == 0 || self.objects.contains_key(&id) || self.objects.len() >= MAX_OBJECTS {
            return Err(OPERATION);
        }
        let gl = &self.gl;
        let o = match kind {
            0 => Object::Buffer(Buffer { name: gl.new_name(Kind::Buffer), ..Buffer::default() }),
            1 => Object::Texture(Texture {
                name: gl.new_name(Kind::Texture),
                smaller: 0x2702,
                wraps: [0x2901; 2],
                ..Texture::default()
            }),
            2 => Object::Framebuffer(Framebuffer {
                name: gl.new_name(Kind::Framebuffer),
                draws: vec![COLOR0],
                reads: COLOR0,
                ..Framebuffer::default()
            }),
            3 => Object::Renderbuffer(gl.new_name(Kind::Renderbuffer), None),
            4 => Object::VertexArray(VertexArray {
                name: gl.new_name(Kind::VertexArray),
                elements: 0,
                attributes: vec![Attribute::default(); ATTRIBUTES],
            }),
            5 => Object::Shader(Shader {
                name: gl.create_shader(all(&[0x8B30, 0x8B31], more)?),
                vertex: more == 0x8B31,
                ..Shader::default()
            }),
            6 => Object::Program(Program { name: gl.create_program(), ..Program::default() }),
            7 => Object::Query(gl.new_name(Kind::Query), 0),
            8 => Object::Sampler(gl.new_name(Kind::Sampler)),
            9 => Object::Feedback(gl.new_name(Kind::Feedback)),
            _ => return Err(OPERATION),
        };
        self.objects.insert(id, o);
        Ok(())
    }

    fn delete(&mut self, id: Id) {
        let is_current = self.program == id;
        match self.objects.get_mut(&id) {
            // It goes on as long as it is in use.
            Some(Object::Program(p)) if !p.gone => {
                p.gone = true;
                let (name, shaders) = (p.name, p.shaders);
                self.gl.delete_program(name);
                if !is_current {
                    self.objects.remove(&id);
                    shaders.into_iter().for_each(|s| self.forget_shader(s));
                }
                return;
            }
            Some(Object::Shader(s)) if !s.gone => {
                s.gone = true;
                let name = s.name;
                self.gl.delete_shader(name);
                self.forget_shader(id);
                return;
            }
            Some(Object::Program(_) | Object::Shader(_)) => return,
            Some(Object::Feedback(_)) if self.captures.get(&id).is_some_and(|c| c.0) => {
                return self.fail(OPERATION);
            }
            _ => {}
        }
        let Some(o) = self.objects.remove(&id) else { return };
        let gl = &self.gl;
        match o {
            Object::Buffer(b) => {
                gl.delete(Kind::Buffer, b.name);
                self.buffers.retain(|_, v| *v != id);
                self.ranges
                    .iter_mut()
                    .filter(|r| r.as_ref().is_some_and(|r| Rc::ptr_eq(&r.room, &b.size)))
                    .for_each(|r| *r = None);
                let v = self.this_array_mut();
                if v.elements == id {
                    v.elements = 0;
                }
                for a in v.attributes.iter_mut().filter(|a| a.buffer == id) {
                    (a.buffer, a.room) = (0, None);
                }
            }
            Object::Texture(t) => {
                gl.delete(Kind::Texture, t.name);
                self.units.iter_mut().flatten().filter(|u| **u == id).for_each(|u| *u = 0);
                self.detach(|a| matches!(a, Attached::Texture { id: i, .. } if *i == id));
            }
            Object::Renderbuffer(n, _) => {
                gl.delete(Kind::Renderbuffer, n);
                if self.renderbuffer == id {
                    self.renderbuffer = 0;
                }
                self.detach(|a| *a == Attached::Renderbuffer(id));
            }
            Object::Framebuffer(f) => {
                gl.delete(Kind::Framebuffer, f.name);
                for x in [&mut self.draw_to, &mut self.read_from] {
                    if *x == id {
                        *x = 0;
                    }
                }
                self.bind_frames();
            }
            Object::VertexArray(v) => {
                gl.delete(Kind::VertexArray, v.name);
                if self.array == id {
                    self.array = 0;
                    self.gl.bind_vertex_array(self.own_array.name);
                }
            }
            Object::Query(n, target) => {
                if self.queries.values().any(|q| *q == id) {
                    gl.end_query(target);
                    self.queries.retain(|_, q| *q != id);
                }
                gl.delete(Kind::Query, n);
            }
            Object::Sampler(n) => {
                gl.delete(Kind::Sampler, n);
                self.samplers.iter_mut().filter(|s| **s == id).for_each(|s| *s = 0);
            }
            Object::Feedback(n) => {
                gl.delete(Kind::Feedback, n);
                self.captures.remove(&id);
                if self.feedback == id {
                    self.feedback = 0;
                }
            }
            Object::Fence(f) => {
                if let Some(f) = f {
                    gl.delete_fence(f.0);
                }
            }
            Object::Shader(_) | Object::Program(_) => {}
        }
        self.epoch += 1;
    }

    /// A shader that was deleted goes once no program has it any more.
    fn forget_shader(&mut self, id: Id) {
        let is_gone = self.shader(id).is_some_and(|s| s.gone);
        let has = |o: &Object| matches!(o, Object::Program(p) if p.shaders.contains(&id));
        if is_gone && !self.objects.values().any(has) {
            self.objects.remove(&id);
        }
    }

    /// Takes something off the framebuffers that are bound, as the driver
    /// does when it is deleted.
    fn detach(&mut self, is_it: impl Fn(&Attached) -> bool) {
        for id in [self.draw_to, self.read_from] {
            if let Some(f) = self.framebuffer_mut(id) {
                f.at.retain(|_, a| !is_it(a));
            }
        }
    }
}

/// How many blocks a picture has.
fn blocks([w, h, d]: [i32; 3]) -> usize {
    (w.max(0) as usize).div_ceil(4) * (h.max(0) as usize).div_ceil(4) * d.max(0) as usize
}

fn varying(n: &str) -> String {
    if n.starts_with("gl_") { n.to_string() } else { glsl::inside(n) }
}

/// The largest index. In WebGL 2 the largest number there is means a new
/// beginning.
fn largest(bytes: &[u8], size: usize, second: bool) -> u32 {
    let keep = |v: u32, end: u32| if second && v == end { 0 } else { v };
    match size {
        1 => bytes.iter().map(|b| keep((*b).into(), 0xFF)).max(),
        2 => bytes.as_chunks::<2>().0.iter().map(|b| keep(u16::from_le_bytes(*b).into(), 0xFFFF)).max(),
        _ => bytes.as_chunks::<4>().0.iter().map(|b| keep(u32::from_le_bytes(*b), !0)).max(),
    }
    .unwrap_or(0)
}

/// Bits of red, green, blue, transparency, depth and stencil.
fn bits(inner: u32) -> [u8; 6] {
    match inner {
        0x8056 => [4, 4, 4, 4, 0, 0],
        0x8057 => [5, 5, 5, 1, 0, 0],
        0x8D62 => [5, 6, 5, 0, 0, 0],
        0x8051 | 0x8C41 => [8, 8, 8, 0, 0, 0],
        0x8059 | 0x906F => [10, 10, 10, 2, 0, 0],
        0x8C3A => [11, 11, 10, 0, 0, 0],
        0x81A5 => [0, 0, 0, 0, 16, 0],
        0x81A6 => [0, 0, 0, 0, 24, 0],
        0x8CAC => [0, 0, 0, 0, 32, 0],
        0x88F0 => [0, 0, 0, 0, 24, 8],
        0x8CAD => [0, 0, 0, 0, 32, 8],
        0x8D48 => [0, 0, 0, 0, 0, 8],
        _ => {
            let Some(k) = formats::stored(inner) else { return [0; 6] };
            let n = formats::channels(k.format).unwrap_or(0);
            let one = formats::pixel(k.format, k.kind).map_or(0, |p| p.1 as u8 * 8);
            let mut b = [0; 6];
            b[..n.min(4)].fill(one);
            b
        }
    }
}
