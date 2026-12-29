//! WebGL with the graphics card, or with what plays its part here. Machines
//! without OpenGL cannot try it.

mod common;

use fastshark_engine::gl::{self, Event, Given, Line, Op, Wish};

fn has_card() -> bool {
    let _ = gl::HOST.set(Box::new(gl::here));
    let given = Given { alpha: true, ..Given::default() };
    let line = Line::open(true, given, true, (4, 4), Box::new(|| {}));
    if line.is_none() {
        eprintln!("no OpenGL here");
    }
    line.is_some()
}

#[test]
fn second_version() {
    if has_card() {
        common::compare("webgl2");
    }
}

/// The same as without a card. Drivers may change a value earlier than where it
/// stands in a line.
#[test]
fn first_version() {
    if has_card() {
        common::compare_without("webgl", &["steps"]);
    }
}

/// Whatever a page sends, the machine goes on and says no at most.
#[test]
fn hostile_calls() {
    if !has_card() {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let tell = Box::new(move |e| drop(tx.send(e)));
    let given = Given { alpha: true, depth: true, stencil: true, ..Given::default() };
    let send = gl::here(true, given, (16, 16), tell).expect("a machine");
    // More of them, and others, for a longer search.
    let set = |n: &str, usual: u64| std::env::var(n).ok().and_then(|v| v.parse().ok()).unwrap_or(usual);
    let mut seed = set("FASTSHARK_SEED", 99);
    let mut next = |n: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % n
    };
    let strange = [0.0, 1.0, -1.0, 2.0, 3.0, 255.0, 4096.0, 1e9, -1e9, 4294967295.0, 1e300, f64::NAN, 0.5, 3553.0];
    // What usual calls look like. A letter stands for one of these numbers.
    let choices = |c: char| -> &[u32] {
        match c {
            'b' => &[1, 11, 21, 31, 0],
            't' => &[2, 12, 22, 32, 0],
            'f' => &[3, 13, 23, 33, 0],
            'r' => &[4, 14, 24, 34],
            'v' => &[5, 15, 25, 35, 0],
            'q' => &[8, 18],
            's' => &[9, 19, 0],
            'x' => &[10, 20, 0],
            'p' => &[1000, 1010],
            'B' => &[0x8892, 0x8893, 0x88EB, 0x88EC, 0x8A11, 0x8C8E, 0x8F36, 0x8F37],
            'U' => &[0x88E4, 0x88E8, 0x88E1],
            'T' => &[0x0DE1, 0x8513, 0x806F, 0x8C1A, 0x8515, 0x8516],
            'F' => &[0x8D40, 0x8CA8, 0x8CA9],
            'A' => &[0x8CE0, 0x8CE1, 0x8CE2, 0x8D00, 0x8D20, 0x821A],
            'I' => &[
                0x8058, 0x8814, 0x881A, 0x8229, 0x8D7C, 0x8D82, 0x88F0, 0x81A6, 0x1908, 0x1909, 0x8C43, 0x83F1, 0x8059,
            ],
            'M' => &[0x1908, 0x1903, 0x8D99, 0x84F9, 0x1902, 0x1909, 0x1907],
            'K' => &[0x1401, 0x1406, 0x140B, 0x1405, 0x1404, 0x1403, 0x84FA, 0x8368],
            'n' => &[0, 1, 2, 3, 4, 5, 8, 16],
            'N' => &[1, 2, 4, 8, 16, 64],
            'm' => &[0, 1, 3, 4, 5],
            'G' => &[0x1403, 0x1401, 0x1405],
            'c' => &[0x4000, 0x4500, 0x0100, 0x0400],
            'S' => &[0x0BE2, 0x0B44, 0x0B71, 0x0C11, 0x0B90, 0x8C89],
            'Q' => &[0x8C2F, 0x8C88],
            'P' => &[0x2800, 0x2801, 0x2802, 0x2803, 0x813C, 0x813D, 0x884C],
            'V' => &[0x2600, 0x2601, 0x2702, 0x2901, 0x812F, 0x884E],
            'k' => &[0x0CF5, 0x0CF2, 0x0CF3, 0x0CF4, 0x0D05, 0x9240, 0x9241, 0x806E],
            'w' => &[0, 1, 2, 3],
            'L' => &[0x1800, 0x1801, 0x1802, 0x84F9],
            _ => &[0],
        }
    };
    let usual: &[(Op, &str)] = &[
        (Op::bindBuffer, "Bb"),
        (Op::bufferData, "BU"),
        (Op::bufferData, "BUN"),
        (Op::bufferSubData, "Bn"),
        (Op::copyBufferSubData, "BBnnN"),
        (Op::getBufferSubData, "BnN"),
        (Op::bindBufferBase, "Bnb"),
        (Op::bindBufferRange, "BnbnN"),
        (Op::bindVertexArray, "v"),
        (Op::enableVertexAttribArray, "n"),
        (Op::disableVertexAttribArray, "n"),
        (Op::vertexAttribPointer, "nwKwnn"),
        (Op::vertexAttribIPointer, "nwKwnn"),
        (Op::vertexAttribDivisor, "nw"),
        (Op::vertexAttrib, "nwnnnn"),
        (Op::bindTexture, "Tt"),
        (Op::activeTexture, "a"),
        (Op::texImage, "TwINNwyMKw"),
        (Op::texImage, "TyINNwyMKy"),
        (Op::texSubImage, "TwnnyNNwMKw"),
        (Op::texStorage, "TwINNw"),
        (Op::compressedTexImage, "TyzNNww"),
        (Op::copyTexImage2D, "TyMnnNNy"),
        (Op::copyTexSubImage, "TynnynnNN"),
        (Op::generateMipmap, "T"),
        (Op::texParameter, "TPV"),
        (Op::pixelStorei, "kn"),
        (Op::bindFramebuffer, "Ff"),
        (Op::framebufferTexture, "FATtyyy"),
        (Op::framebufferTexture, "FATtywo"),
        (Op::framebufferRenderbuffer, "FARr"),
        (Op::bindRenderbuffer, "Rr"),
        (Op::renderbufferStorage, "RwINN"),
        (Op::checkFramebufferStatus, "F"),
        (Op::drawBuffers, "e"),
        (Op::drawBuffers, "ed"),
        (Op::readBuffer, "e"),
        (Op::blitFramebuffer, "yyNNyyNNcV"),
        (Op::readPixels, "nnNNMK"),
        (Op::readPixels, "nnNNMKn"),
        (Op::clear, "c"),
        (Op::clearBuffer, "wLwnnnn"),
        (Op::drawArrays, "mnNw"),
        (Op::drawElements, "mnGnw"),
        (Op::enable, "S"),
        (Op::disable, "S"),
        (Op::useProgram, "p"),
        (Op::bindSampler, "ns"),
        (Op::beginQuery, "Qq"),
        (Op::endQuery, "Q"),
        (Op::bindTransformFeedback, "jx"),
        (Op::beginTransformFeedback, "m"),
        (Op::endTransformFeedback, ""),
        (Op::pauseTransformFeedback, ""),
        (Op::delete, "h"),
        (Op::create, "hi"),
        (Op::scissor, "nnNN"),
        (Op::viewport, "nnNN"),
        (Op::getParameter, "g"),
        (Op::enableExtension, ""),
    ];
    let shaders: [(u32, &str); 4] = [
        (0x8B31, "attribute vec4 a; uniform mat4 m; varying vec4 v; void main() { v = a; gl_Position = m * a; }"),
        (
            0x8B30,
            "precision mediump float; varying vec4 v; uniform sampler2D s; void main() { gl_FragColor = v + texture2D(s, v.xy); }",
        ),
        (
            0x8B31,
            "#version 300 es\nin vec4 a; out vec4 v; layout(std140) uniform B { vec4 q[4]; }; void main() { v = q[gl_VertexID & 3]; gl_Position = a; }",
        ),
        (0x8B30, "#version 300 es\nprecision highp float; in vec4 v; out vec4 c; void main() { c = v; }"),
    ];
    let mut calls = Vec::new();
    let mut objects = 0;
    for k in 0..10 {
        for _ in 0..4 {
            objects += 1;
            gl::write(&mut calls, Op::create, &[objects as f64, k.into(), 0x8B31.into()], &[]);
        }
    }
    let mut id = 1000.0;
    for pair in shaders.chunks(2) {
        gl::write(&mut calls, Op::create, &[id, 6.0], &[]);
        for (i, (kind, text)) in pair.iter().enumerate() {
            let s = id + 1.0 + i as f64;
            gl::write(&mut calls, Op::create, &[s, 5.0, (*kind).into()], &[]);
            gl::write(&mut calls, Op::shaderSource, &[s], text.as_bytes());
            gl::write(&mut calls, Op::compileShader, &[s], &[]);
            gl::write(&mut calls, Op::attachShader, &[id, s], &[]);
        }
        gl::write(&mut calls, Op::linkProgram, &[id], &[]);
        gl::write(&mut calls, Op::useProgram, &[id], &[]);
        id += 10.0;
    }
    let bytes = vec![7u8; 5000];
    let names = ["EXT_color_buffer_float", "WEBGL_compressed_texture_s3tc", "OES_texture_float_linear"];
    let mut answers = 0;
    for _ in 0..set("FASTSHARK_ROUNDS", 20_000) {
        for _ in 0..set("FASTSHARK_CALLS", 3) {
            let (op, form) = usual[next(usual.len())];
            let mut numbers: Vec<f64> = form
                .chars()
                .map(|c| {
                    let list: &[u32] = match c {
                        'a' => &[0x84C0, 0x84C1],
                        'y' => &[0, 0, 0, 1],
                        'o' => &[1],
                        'z' => &[0x83F1, 0x83F3],
                        'R' => &[0x8D41],
                        'e' => &[0x8CE0, 0, 0x0405],
                        'd' => &[0x8CE1, 0],
                        'j' => &[0x8E22],
                        'h' => &[1, 2, 3, 4, 5, 12, 13, 14, 22, 23, 32, 33],
                        'i' => &[0, 1, 2, 3, 4],
                        'g' => &[0x8CA6, 0x0B98, 0x86A3, 0x0BA2, 0x8D57, 0x8B9A, 0x0D52],
                        c => choices(c),
                    };
                    if next(40) == 0 { strange[next(strange.len())] } else { list[next(list.len())].into() }
                })
                .collect();
            if next(60) == 0 {
                numbers.truncate(next(4));
            }
            // Large ones would only take time and memory.
            let makes = [
                Op::texImage,
                Op::texStorage,
                Op::renderbufferStorage,
                Op::bufferData,
                Op::compressedTexImage,
                Op::drawArrays,
                Op::drawElements,
            ];
            if makes.contains(&op) {
                numbers
                    .iter_mut()
                    .skip(1)
                    .filter(|v| (4000.0..5000.0).contains(*v) || (6e4..1e300).contains(*v))
                    .for_each(|v| *v = 9.0);
            }
            let data = &bytes[..[0, 64, 1024, 5000][next(4)]];
            let data = if op == Op::enableExtension { names[next(3)].as_bytes() } else { data };
            gl::write(&mut calls, op, &numbers, data);
        }
        gl::write(&mut calls, Op::getError, &[], &[]);
        assert!(send(Wish::Ask(std::mem::take(&mut calls))));
        answers += 1;
        if next(50) == 0 {
            assert!(send(Wish::Show(false)));
        }
    }
    // Something that is no call at all.
    assert!(send(Wish::Calls(bytes)));
    gl::write(&mut calls, Op::getParameter, &[0x1F02.into()], &[]);
    assert!(send(Wish::Ask(calls)));
    answers += 1;
    let (all, mut fine) = (answers, 0);
    while answers > 0 {
        match rx.recv_timeout(std::time::Duration::from_secs(60)).expect("still there") {
            Event::Answer(a) => {
                fine += usize::from(a.is_some_and(|a| a.numbers == [0.0]));
                answers -= 1;
            }
            Event::Lost(why) => panic!("{why}"),
            _ => {}
        }
    }
    // Otherwise most calls would be so wrong that they try nothing.
    eprintln!("{fine} of {all} without a mistake");
}
