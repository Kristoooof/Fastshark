//! The voices of Windows.

use crate::speech::{Mouth, State};
use fastshark_engine::speech::{Say, Voice};
use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::Media::Speech::*;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::{HSTRING, IUnknown, PCWSTR, PWSTR, w};
use windows_sys::Win32::Globalization::LCIDToLocaleName;

/// Ends COM for this thread after everything else is gone.
struct Com;

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: belongs to the successful start in `open`.
        unsafe { CoUninitialize() };
    }
}

struct System {
    voice: ISpVoice,
    tokens: Vec<(Voice, ISpObjectToken)>,
    /// Places in the text for the engine, which may have marks and be longer:
    /// for each unit there, the one of the page.
    places: Vec<u32>,
    is_paused: bool,
    _com: Com,
}

/// Gives the memory back that a text came in.
fn text_of(t: windows::core::Result<PWSTR>) -> Option<String> {
    let t = t.ok().filter(|t| !t.is_null())?;
    // SAFETY: a text of the system that ends with a zero and is ours now.
    unsafe {
        let s = t.to_string().ok();
        CoTaskMemFree(Some(t.as_ptr().cast()));
        s
    }
}

/// The old voices, and those that came with Windows 10.
const PLACES: [PCWSTR; 2] = [w!("HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Speech_OneCore\\Voices"), SPCAT_VOICES];

fn find_voices() -> Vec<(Voice, ISpObjectToken)> {
    let mut out: Vec<(Voice, ISpObjectToken)> = Vec::new();
    for place in PLACES {
        // SAFETY: calls to objects of the system, whose results are checked.
        let _ = unsafe {
            (|| {
                let all: ISpObjectTokenCategory = CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_ALL)?;
                all.SetId(place, false)?;
                let default = text_of(all.GetDefaultTokenId());
                let list = all.EnumTokens(PCWSTR::null(), PCWSTR::null())?;
                let mut count = 0;
                list.GetCount(&mut count)?;
                for i in 0..count.min(500) {
                    let token = list.Item(i)?;
                    let Some(name) = text_of(token.GetStringValue(PCWSTR::null())) else { continue };
                    // Many are there in both places.
                    if out.iter().any(|(v, _)| v.name == name.replace(" Desktop", "")) {
                        continue;
                    }
                    let language = token.OpenKey(w!("Attributes")).ok();
                    let language = language.and_then(|k| text_of(k.GetStringValue(w!("Language"))));
                    let language = language.as_deref().and_then(language_of).unwrap_or_default();
                    let is_default = default.is_some() && text_of(token.GetId()) == default;
                    out.push((Voice { name, language, is_default }, token));
                }
                windows::core::Result::Ok(())
            })()
        };
    }
    // Exactly one is what is used without a wish.
    let first = out.iter().position(|(v, _)| v.is_default).unwrap_or(0);
    out.iter_mut().enumerate().for_each(|(i, (v, _))| v.is_default = i == first);
    out
}

/// `40E;9` is a list of numbers of languages.
fn language_of(list: &str) -> Option<String> {
    let id = u32::from_str_radix(list.split(';').next()?.trim(), 16).ok()?;
    let mut name = [0u16; 85];
    // SAFETY: the system writes no more than fits.
    let n = unsafe { LCIDToLocaleName(id, name.as_mut_ptr(), name.len() as i32, 0) };
    (n > 1).then(|| String::from_utf16_lossy(&name[..n as usize - 1]))
}

/// The text as the engine wants to have it, with marks for the pitch if
/// needed.
fn written(text: &str, pitch: f32) -> (String, Vec<u32>, bool) {
    let step = ((pitch.clamp(0.0, 2.0) - 1.0) * 10.0).round() as i32;
    let count = text.encode_utf16().count() as u32;
    if step == 0 {
        return (text.to_string(), (0..=count).collect(), false);
    }
    let mut out = format!("<pitch absmiddle=\"{step}\">");
    let mut places = vec![0; out.len()];
    let mut at = 0;
    for c in text.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            c => out.push(c),
        }
        let (own, now) = (c.len_utf16() as u32, places.len());
        let new = match c {
            '<' | '>' => 4,
            '&' => 5,
            _ => own as usize,
        };
        places.resize(now + new, at);
        at += own;
    }
    places.push(count);
    out.push_str("</pitch>");
    (out, places, true)
}

fn open(is_quiet: bool) -> Option<Box<dyn Mouth>> {
    // SAFETY: calls of the system for this thread, whose results are checked.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let com = Com;
        let voice: ISpVoice = CoCreateInstance(&SpVoice, None, CLSCTX_ALL).ok()?;
        if is_quiet {
            let memory: IUnknown = CoCreateInstance(&SpMemoryStream, None, CLSCTX_ALL).ok()?;
            voice.SetOutput(&memory, true).ok()?;
        }
        Some(Box::new(System { voice, tokens: find_voices(), places: Vec::new(), is_paused: false, _com: com }))
    }
}

/// `None` if the system cannot speak at all.
pub fn mouth() -> Option<Box<dyn Mouth>> {
    open(false)
}

/// Speaks into memory.
#[cfg(test)]
pub fn quiet_mouth() -> Option<Box<dyn Mouth>> {
    open(true)
}

impl Mouth for System {
    fn voices(&mut self) -> Vec<Voice> {
        self.tokens.iter().map(|t| t.0.clone()).collect()
    }

    fn say(&mut self, s: &Say) -> bool {
        let Some((_, token)) = self.tokens.iter().find(|t| t.0.name == s.voice) else { return false };
        let (text, places, is_marked) = written(&s.text, s.pitch);
        self.places = places;
        // At the ends of the scale it is three times as fast, or as slow.
        let rate = (10.0 * s.rate.clamp(0.1, 10.0).ln() / 3f32.ln()).round().clamp(-10.0, 10.0) as i32;
        let how = SPF_ASYNC.0 | if is_marked { SPF_IS_XML.0 } else { SPF_IS_NOT_XML.0 };
        // SAFETY: all of it stays valid during the calls; the text is copied.
        unsafe {
            self.voice.SetVoice(token).is_ok()
                && self.voice.SetRate(rate).is_ok()
                && self.voice.SetVolume((s.volume.clamp(0.0, 1.0) * 100.0).round() as u16).is_ok()
                && self.voice.Speak(&HSTRING::from(text), how as u32, None).is_ok()
        }
    }

    fn state(&mut self) -> State {
        let mut s = SPVOICESTATUS::default();
        // SAFETY: a structure for the answer, and an event that lives as long
        // as the voice.
        unsafe {
            if WaitForSingleObject(self.voice.SpeakCompleteEvent(), 0) == WAIT_OBJECT_0 && !self.is_paused {
                return State::Done;
            }
            if self.voice.GetStatus(&mut s, std::ptr::null_mut()).is_err() {
                return State::Done;
            }
        }
        if s.dwRunningState & SPRS_IS_SPEAKING.0 as u32 == 0 {
            return State::Waiting;
        }
        let place = |i: u32| self.places.get(i as usize).or(self.places.last()).copied().unwrap_or(0);
        let (from, to) = (place(s.ulInputWordPos), place(s.ulInputWordPos.saturating_add(s.ulInputWordLen)));
        State::Speaking((to > from).then_some((from, to - from)))
    }

    fn stop(&mut self) {
        // SAFETY: no text, only an order.
        let _ = unsafe { self.voice.Speak(PCWSTR::null(), (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0) as u32, None) };
    }

    fn pause(&mut self, on: bool) {
        // Each pause needs its own end.
        if on != std::mem::replace(&mut self.is_paused, on) {
            // SAFETY: plain calls.
            let _ = unsafe { if on { self.voice.Pause() } else { self.voice.Resume() } };
        }
    }
}
