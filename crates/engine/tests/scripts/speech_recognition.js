// What can be seen without a microphone.
const says = f => { try { const v = f(); return v === undefined ? 'undefined' : v; } catch (e) { return e.name; } }, R = webkitSpeechRecognition;
check('usual values', () => { const r = new R(); return [r.lang, r.continuous, r.interimResults, r.maxAlternatives, r.grammars.length, r.onresult, String(r), R.name, R.length]; });
check('setting', () => { const r = new R(); r.lang = 5; r.continuous = 1; r.interimResults = 'x'; r.maxAlternatives = 3; return [r.lang, r.continuous, r.interimResults, r.maxAlternatives]; });
check('twice', () => { const r = new R(); r.start(); const a = says(() => r.start()); r.abort(); return [a, says(() => r.stop()), says(() => new R().stop()), says(() => new R().abort())]; });
check('grammars', () => { const l = new webkitSpeechGrammarList(); l.addFromString('#JSGF', 0.5); return [l.length, l[0] === l.item(0), l[0].weight, l.item(3), l[0] instanceof webkitSpeechGrammar]; });
check('events', () => { const e = new webkitSpeechRecognitionError('error', { error: 'network', message: 'm' }), v = new webkitSpeechRecognitionEvent('result'); return [e.error, e.message, e.type, v.resultIndex, v.results]; });
check('members', () => ['abort', 'start', 'stop', 'onaudiostart', 'onend', 'onerror', 'onnomatch', 'onsoundstart', 'onspeechend'].every(k => k in R.prototype));
