// Reading aloud, as far as that goes without voices.
{
const kind = o => { const l = []; for (; o; o = Object.getPrototypeOf(o)) l.push(Object.prototype.toString.call(o).slice(8, -1)); return l.join('>'); }, fails = f => { try { return String(f()); } catch (e) { return e.name; } };
const u = new SpeechSynthesisUtterance('abc');
check('kinds', () => [kind(speechSynthesis), kind(u), fails(() => new SpeechSynthesis()), fails(() => new SpeechSynthesisVoice()), Array.isArray(speechSynthesis.getVoices())]);
check('what is said', () => [u.text, u.lang, u.voice, u.volume, u.rate, u.pitch, u.onend, new SpeechSynthesisUtterance().text]);
check('limits', () => { u.volume = 3; u.rate = 100; u.pitch = -1; const l = [u.volume, u.rate, u.pitch]; u.volume = 0.5; u.rate = 0; u.pitch = 1.5; l.push(u.volume, u.rate.toFixed(2), u.pitch, fails(() => { u.rate = 'x'; }), fails(() => { u.voice = {}; })); return l; });
check('state', () => { const s = speechSynthesis; return [s.speaking, s.pending, s.paused, s.onvoiceschanged, fails(() => s.speak()), fails(() => s.speak('a'))]; });
check('events', () => { const e = new SpeechSynthesisEvent('boundary', { utterance: u, charIndex: 3, charLength: 2, name: 'word', elapsedTime: 1.5 }), x = new SpeechSynthesisErrorEvent('error', { utterance: u, error: 'canceled' }); return [kind(x), e.utterance === u, e.charIndex, e.charLength, e.name, e.elapsedTime, x.error, x.charIndex]; });
check('members', () => ['SpeechSynthesis', 'SpeechSynthesisUtterance', 'SpeechSynthesisVoice'].map(n => Object.getOwnPropertyNames(window[n].prototype).sort().join()));
}
