//! Turns what somebody says into text, with what Windows has for that. It works
//! inside of the computer; nothing is sent anywhere.

use crate::capture::Heard;
use fastshark_engine::capture::{Listen, Why};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Media::Speech::*;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::{HSTRING, IUnknown, Interface, PCWSTR, PWSTR};
use windows_sys::Win32::Globalization::LocaleNameToLCID;

/// What was said last may take so long to be understood.
const LATE: Duration = Duration::from_millis(1500);

struct Com;

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: belongs to the successful start in `listen`.
        unsafe { CoUninitialize() };
    }
}

/// The number of a language, as the recognizers write it.
fn number_of(language: &str) -> Option<String> {
    let name: Vec<u16> = language.encode_utf16().chain([0]).collect();
    // SAFETY: a text that ends with a zero.
    let id = unsafe { LocaleNameToLCID(name.as_ptr(), 0) };
    (id != 0).then(|| format!("Language={:X}", id & 0xFFFF))
}

fn category(id: PCWSTR) -> windows::core::Result<ISpObjectTokenCategory> {
    // SAFETY: calls to objects of the system, whose results are checked.
    unsafe {
        let c: ISpObjectTokenCategory = CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_ALL)?;
        c.SetId(id, false)?;
        Ok(c)
    }
}

/// One that knows this language. Without a wish it is the usual one.
fn recognizer_for(language: &str) -> Option<ISpObjectToken> {
    let wish = if language.is_empty() { String::new() } else { number_of(language)? };
    // SAFETY: as above.
    unsafe {
        let list = category(SPCAT_RECOGNIZERS).ok()?.EnumTokens(&HSTRING::from(wish), PCWSTR::null()).ok()?;
        list.Item(0).ok()
    }
}

struct Ears {
    context: ISpRecoContext,
    grammar: ISpRecoGrammar,
    // They have to go first.
    _recognizer: ISpRecognizer,
    _com: Com,
}

fn open(language: &str) -> Result<Ears, Why> {
    // SAFETY: as above.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().map_err(|_| Why::Unable)?;
        let com = Com;
        let token = recognizer_for(language).ok_or(Why::Unable)?;
        let r: ISpRecognizer = CoCreateInstance(&SpInprocRecognizer, None, CLSCTX_ALL).map_err(|_| Why::Unable)?;
        r.SetRecognizer(&token).map_err(|_| Why::Unable)?;
        let microphones = category(SPCAT_AUDIOIN).map_err(|_| Why::Missing)?;
        let list = microphones.EnumTokens(PCWSTR::null(), PCWSTR::null()).map_err(|_| Why::Missing)?;
        // The list begins with the usual one.
        let microphone: IUnknown = list.Item(0).and_then(|t| t.cast()).map_err(|_| Why::Missing)?;
        r.SetInput(&microphone, true).map_err(|_| Why::Busy)?;
        let begin = || -> windows::core::Result<(ISpRecoContext, ISpRecoGrammar)> {
            let c = r.CreateRecoContext()?;
            c.SetNotifyWin32Event()?;
            let all = [
                SPEI_SOUND_START,
                SPEI_SOUND_END,
                SPEI_PHRASE_START,
                SPEI_HYPOTHESIS,
                SPEI_RECOGNITION,
                SPEI_FALSE_RECOGNITION,
            ];
            // The system checks that these two bits are there.
            let flags = all.iter().fold(1 << 30 | 1 << 33, |f, e| f | 1u64 << e.0);
            c.SetInterest(flags, flags)?;
            let g = c.CreateGrammar(1)?;
            g.LoadDictation(PCWSTR::null(), SPLO_STATIC)?;
            g.SetDictationState(SPRS_ACTIVE)?;
            Ok((c, g))
        };
        let (context, grammar) = begin().map_err(|_| Why::Busy)?;
        Ok(Ears { context, grammar, _recognizer: r, _com: com })
    }
}

fn words(p: &ISpRecoResult) -> Option<(String, f32)> {
    let mut text = PWSTR::null();
    // SAFETY: the system gives a text and a description that are ours then.
    unsafe {
        p.GetText(u32::MAX, u32::MAX, true, &mut text, None).ok()?;
        let s = if text.is_null() { None } else { text.to_string().ok() };
        CoTaskMemFree(Some(text.as_ptr().cast()));
        let mut sure = 0.5;
        if let Ok(phrase) = p.GetPhrase()
            && !phrase.is_null()
        {
            sure = (*phrase).Base.Rule.SREngineConfidence;
            CoTaskMemFree(Some(phrase.cast()));
        }
        let sure = if sure.is_finite() { sure.clamp(0.0, 1.0) } else { 0.5 };
        s.filter(|s| !s.trim().is_empty()).map(|s| (s, sure))
    }
}

/// Listens until it is not needed any more, or once if that is all that is
/// wanted.
pub fn listen(wish: &Listen, on: &AtomicBool, tell: &dyn Fn(Heard)) -> Result<(), Why> {
    let ears = open(&wish.language)?;
    tell(Heard::Ready);
    let mut last_words = None;
    let mut end: Option<Instant> = None;
    loop {
        if end.is_none() && !on.load(Ordering::Relaxed) {
            // SAFETY: our own object.
            let _ = unsafe { ears.grammar.SetDictationState(SPRS_INACTIVE) };
            end = Some(Instant::now() + LATE);
        }
        if end.is_some_and(|e| Instant::now() > e) {
            return Ok(());
        }
        // SAFETY: the signal belongs to the context, which is still there.
        unsafe { WaitForSingleObject(ears.context.GetNotifyEventHandle(), 100) };
        loop {
            let (mut event, mut count) = (SPEVENT::default(), 0);
            // SAFETY: room for one.
            let got = unsafe { ears.context.GetEvents(1, &mut event, &mut count) };
            if got.is_err() || count == 0 {
                break;
            }
            let (kind, of) = (event._bitfield & 0xFFFF, event._bitfield >> 16);
            let object = (of == SPET_LPARAM_IS_OBJECT.0 && event.lParam.0 != 0)
                // SAFETY: the system says that this is an object, and that it is
                // ours to give back.
                .then(|| unsafe { IUnknown::from_raw(event.lParam.0 as *mut _) });
            let result = object.and_then(|o| o.cast::<ISpRecoResult>().ok());
            match SPEVENTENUM(kind) {
                SPEI_SOUND_START => tell(Heard::Sound(true)),
                SPEI_SOUND_END => tell(Heard::Sound(false)),
                SPEI_HYPOTHESIS if wish.guesses => {
                    let new = result.as_ref().and_then(words).filter(|w| Some(&w.0) != last_words.as_ref());
                    if let Some(w) = new {
                        last_words = Some(w.0.clone());
                        tell(Heard::Words(vec![w], false));
                    }
                }
                SPEI_RECOGNITION => {
                    last_words = None;
                    match result.as_ref().and_then(words) {
                        Some(w) => tell(Heard::Words(vec![w], true)),
                        None => tell(Heard::Nothing),
                    }
                    if !wish.goes_on {
                        return Ok(());
                    }
                }
                SPEI_FALSE_RECOGNITION => tell(Heard::Nothing),
                _ => {}
            }
        }
    }
}
