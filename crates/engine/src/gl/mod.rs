//! WebGL. What a page wants is written down as it comes and sent to a machine
//! that has the graphics card: in the browser this is a process of its own,
//! see `gpu.rs` there. Only questions wait for an answer.

mod driver;
pub mod formats;
pub mod glsl;
mod machine;

use crate::image::Bitmap;
pub use machine::Machine;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

macro_rules! ops {
    ($($name:ident)*) => {
        /// What a page may want, mostly named as there.
        #[allow(non_camel_case_types)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u16)]
        pub enum Op { $($name),* }

        impl Op {
            pub const ALL: &[Op] = &[$(Op::$name),*];
            pub const NAMES: &[&str] = &[$(stringify!($name)),*];
        }
    };
}

ops! {
    fail getError enableExtension resize create delete activeTexture attachShader detachShader shaderSource compileShader
    linkProgram bindAttribLocation transformFeedbackVaryings useProgram validateProgram getShaderParameter
    getProgramParameter getShaderInfoLog getProgramInfoLog getAttribLocation getUniformLocation getFragDataLocation
    getActiveAttrib getActiveUniform getUniform getTransformFeedbackVarying getActiveUniformBlockName
    getActiveUniformBlockParameter getActiveUniforms getUniformBlockIndex uniformBlockBinding uniform uniformMatrix
    getBufferParameter getIndexedParameter
    bindBuffer bindBufferBase bindBufferRange bufferData bufferSubData copyBufferSubData getBufferSubData
    bindVertexArray enableVertexAttribArray disableVertexAttribArray vertexAttribPointer vertexAttribIPointer
    vertexAttribDivisor vertexAttrib getVertexAttrib bindTexture bindSampler texParameter samplerParameter pixelStorei
    texImage texSubImage texStorage compressedTexImage compressedTexSubImage copyTexImage2D copyTexSubImage
    generateMipmap bindFramebuffer bindRenderbuffer renderbufferStorage framebufferTexture framebufferRenderbuffer
    checkFramebufferStatus getFramebufferAttachmentParameter getRenderbufferParameter getTexParameter
    getSamplerParameter drawBuffers readBuffer blitFramebuffer invalidateFramebuffer readPixels clear clearBuffer
    drawArrays drawElements enable disable blendColor blendEquation blendFunc clearColor clearDepth clearStencil
    colorMask cullFace depthFunc depthMask depthRange frontFace lineWidth hint polygonOffset sampleCoverage scissor
    viewport stencilFunc stencilMask stencilOp isEnabled getParameter getInternalformatParameter beginQuery endQuery
    getQueryParameter fenceSync clientWaitSync bindTransformFeedback beginTransformFeedback endTransformFeedback
    pauseTransformFeedback resumeTransformFeedback flush finish
}

/// What a page has asked for when it wanted a context.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Given {
    pub alpha: bool,
    pub depth: bool,
    pub stencil: bool,
    pub antialias: bool,
    pub preserve: bool,
}

/// What it got.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub extensions: Vec<String>,
    /// Maker, name and version, as the driver says.
    pub card: [String; 3],
    /// Pictures that can be drawn at once.
    pub colors: usize,
    pub samples: i32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    pub numbers: Vec<f64>,
    pub text: String,
    pub bytes: Vec<u8>,
}

impl Answer {
    fn number(v: u32) -> Answer {
        Answer { numbers: vec![v.into()], ..Answer::default() }
    }
}

/// Writes one call behind the others: what, how many numbers, those, how many
/// bytes, those.
pub fn write(out: &mut Vec<u8>, op: Op, numbers: &[f64], data: &[u8]) {
    out.extend((op as u16).to_le_bytes());
    out.extend((numbers.len() as u32).to_le_bytes());
    numbers.iter().for_each(|n| out.extend(n.to_le_bytes()));
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
}

/// One call as it was written.
pub type Called<'a> = (Op, Vec<f64>, &'a [u8]);

/// Reads them again. Ends where something is wrong.
pub struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub fn new(calls: &'a [u8]) -> Reader<'a> {
        Reader(calls)
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }

    fn count(&mut self) -> Option<usize> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?) as usize)
    }

    fn call(&mut self) -> Option<Called<'a>> {
        let op = u16::from_le_bytes(self.take(2)?.try_into().ok()?);
        let op = *Op::ALL.get(usize::from(op))?;
        let n = self.count()?;
        let numbers = self.take(n.checked_mul(8)?)?.as_chunks::<8>().0.iter().map(|b| f64::from_le_bytes(*b)).collect();
        let n = self.count()?;
        Some((op, numbers, self.take(n)?))
    }
}

impl<'a> Iterator for Reader<'a> {
    type Item = Called<'a>;

    fn next(&mut self) -> Option<Called<'a>> {
        self.call()
    }
}

/// From the machine.
#[derive(Debug)]
pub enum Event {
    Ready(Info),
    Answer(Option<Answer>),
    /// Blue first, already multiplied unless the page says otherwise.
    Picture(u32, u32, Vec<u8>),
    /// Nothing more will come.
    Lost(String),
}

/// To the machine.
#[derive(Debug)]
pub enum Wish {
    Calls(Vec<u8>),
    /// The last one wants an answer.
    Ask(Vec<u8>),
    /// The picture as it is now. `true`: the page goes on with it.
    Show(bool),
}

/// What sends wishes, until it is dropped.
pub type Send = Box<dyn Fn(Wish) -> bool + std::marker::Send>;
/// Gets events, from any thread.
pub type Tell = Box<dyn Fn(Event) + std::marker::Send>;
type Open = dyn Fn(bool, Given, (u32, u32), Tell) -> Option<Send> + std::marker::Send + Sync;

/// Set once at the start, if there is a machine.
pub static HOST: OnceLock<Box<Open>> = OnceLock::new();

/// A machine in a thread of this process.
pub fn here(second: bool, given: Given, size: (u32, u32), tell: Tell) -> Option<Send> {
    let (tx, rx) = channel();
    let work = move || serve(second, given, size, &rx, &tell);
    std::thread::Builder::new().name("gl".into()).stack_size(4 << 20).spawn(work).ok()?;
    Some(Box::new(move |w| tx.send(w).is_ok()))
}

/// Works until nobody wants anything any more.
pub fn serve(second: bool, given: Given, size: (u32, u32), wishes: &Receiver<Wish>, tell: &dyn Fn(Event)) {
    let mut m = match Machine::open(second, given, size) {
        Ok((m, info)) => {
            tell(Event::Ready(info));
            m
        }
        Err(why) => return tell(Event::Lost(why)),
    };
    let mut show = |w, h, bytes| tell(Event::Picture(w, h, bytes));
    loop {
        // A picture on its way needs somebody to look after it.
        let wish = if m.is_waiting() {
            match wishes.recv_timeout(Duration::from_micros(300)) {
                Ok(w) => Some(w),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                Err(_) => return,
            }
        } else {
            let Ok(w) = wishes.recv() else { return };
            Some(w)
        };
        match wish {
            Some(Wish::Calls(c)) => drop(m.run(&c)),
            Some(Wish::Ask(c)) => {
                let a = m.run(&c);
                tell(Event::Answer(a));
            }
            Some(Wish::Show(keep)) => m.show(keep, &mut show),
            None => {}
        }
        m.arrived(0, &mut show);
    }
}

/// The page's end of a context.
pub struct Line {
    send: Send,
    answers: Receiver<Option<Answer>>,
    pictures: Receiver<Arc<Bitmap>>,
    /// Calls that were not sent yet.
    calls: Vec<u8>,
    pub info: Info,
    /// Pictures that were asked for and have not come.
    pub under_way: usize,
    pub is_lost: bool,
    /// Said by the machine.
    gone: Arc<AtomicBool>,
    /// Something was drawn since the last picture.
    pub is_drawn: bool,
}

/// Nobody waits longer for an answer. Large shaders take their time.
const PATIENCE: Duration = Duration::from_secs(20);
/// Calls are sent before they are more than this.
const ENOUGH: usize = 1 << 20;

fn bitmap(w: u32, h: u32, bytes: &[u8], alpha: bool, premultiplied: bool) -> Bitmap {
    let mut pixels: Vec<u32> = bytes.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)).collect();
    if !alpha {
        pixels.iter_mut().for_each(|p| *p |= 0xFF00_0000);
    } else if premultiplied {
        // Colours must not be stronger than their transparency.
        for p in &mut pixels {
            let a = *p >> 24;
            if a < 255 {
                let one = |s: u32| (*p >> s & 255).min(a) << s;
                *p = a << 24 | one(16) | one(8) | one(0);
            }
        }
    } else {
        for p in &mut pixels {
            let a = *p >> 24;
            if a < 255 {
                let one = |s: u32| (((*p >> s & 255) * a + 127) / 255) << s;
                *p = a << 24 | one(16) | one(8) | one(0);
            }
        }
    }
    pixels.resize(w as usize * h as usize, 0);
    Bitmap { width: w, height: h, pixels, opaque: !alpha }
}

impl Line {
    /// Waits until the machine is ready. `news` is called for every picture.
    pub fn open(
        second: bool,
        given: Given,
        premultiplied: bool,
        size: (u32, u32),
        news: Box<dyn Fn() + std::marker::Send>,
    ) -> Option<Line> {
        let (answered, answers) = channel();
        let (shown, pictures) = channel();
        let (ready, is_ready) = channel::<Option<Info>>();
        let (ready, answered): (Sender<Option<Info>>, Sender<Option<Answer>>) = (ready, answered);
        let gone = Arc::new(AtomicBool::new(false));
        let is_gone = gone.clone();
        let tell = move |e| match e {
            Event::Ready(i) => drop(ready.send(Some(i))),
            Event::Answer(a) => drop(answered.send(a)),
            Event::Picture(w, h, b) => {
                let _ = shown.send(Arc::new(bitmap(w, h, &b, given.alpha, premultiplied)));
                news();
            }
            Event::Lost(_) => {
                is_gone.store(true, Ordering::Relaxed);
                let _ = ready.send(None);
                news();
            }
        };
        let send = HOST.get()?(second, given, size, Box::new(tell))?;
        let info = is_ready.recv_timeout(PATIENCE).ok()??;
        Some(Line {
            send,
            answers,
            pictures,
            calls: Vec::new(),
            info,
            under_way: 0,
            is_lost: false,
            gone,
            is_drawn: false,
        })
    }

    pub fn call(&mut self, op: Op, numbers: &[f64], data: &[u8]) {
        write(&mut self.calls, op, numbers, data);
        self.is_drawn |= matches!(
            op,
            Op::clear | Op::clearBuffer | Op::drawArrays | Op::drawElements | Op::blitFramebuffer | Op::resize
        );
        if self.calls.len() > ENOUGH {
            self.flush();
        }
    }

    fn want(&mut self, w: Wish) {
        if !self.is_lost && !(self.send)(w) {
            self.is_lost = true;
        }
    }

    /// Whether nothing more will come from the machine.
    pub fn look(&mut self) -> bool {
        self.is_lost |= self.gone.load(Ordering::Relaxed);
        self.is_lost
    }

    pub fn flush(&mut self) {
        if !self.calls.is_empty() {
            let calls = std::mem::take(&mut self.calls);
            self.want(Wish::Calls(calls));
        }
    }

    pub fn ask(&mut self, op: Op, numbers: &[f64], data: &[u8]) -> Option<Answer> {
        write(&mut self.calls, op, numbers, data);
        let calls = std::mem::take(&mut self.calls);
        self.want(Wish::Ask(calls));
        if self.is_lost {
            return None;
        }
        match self.answers.recv_timeout(PATIENCE) {
            Ok(a) => a,
            Err(_) => {
                self.is_lost = true;
                None
            }
        }
    }

    /// Asks for the picture if there is a new one.
    pub fn show(&mut self, keep: bool) {
        if std::mem::take(&mut self.is_drawn) {
            self.flush();
            self.want(Wish::Show(keep));
            self.under_way += usize::from(!self.is_lost);
            self.is_drawn = keep;
        }
    }

    /// The newest picture that has come. `wait`: until all are here.
    pub fn picture(&mut self, wait: bool) -> Option<Arc<Bitmap>> {
        let mut last = None;
        while self.under_way > 0 {
            let next = if wait { self.pictures.recv_timeout(PATIENCE).ok() } else { self.pictures.try_recv().ok() };
            let Some(p) = next else { break };
            self.under_way -= 1;
            last = Some(p);
        }
        last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back() {
        let mut out = Vec::new();
        write(&mut out, Op::clear, &[1.0, -2.5], b"abc");
        write(&mut out, Op::finish, &[], &[]);
        let mut r = Reader::new(&out);
        assert_eq!(r.next(), Some((Op::clear, vec![1.0, -2.5], &b"abc"[..])));
        assert_eq!(r.next(), Some((Op::finish, vec![], &[][..])));
        assert!(r.next().is_none());
        for n in 0..out.len() - 1 {
            let mut r = Reader::new(&out[..n]);
            while r.next().is_some() {}
        }
        assert!(Reader::new(&[1, 0, 255, 255, 255, 255, 0]).next().is_none());
    }
}
