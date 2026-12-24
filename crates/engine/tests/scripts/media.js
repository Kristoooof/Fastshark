const NAMES = 'loadstart durationchange loadedmetadata loadeddata canplay canplaythrough play playing waiting pause ended seeking seeked emptied error ratechange volumechange resize'.split(' ');
const log = v => { const all = []; for (const n of NAMES) v.addEventListener(n, () => all.push(n)); return all; };
const when = (v, n) => new Promise((ok, no) => { v.addEventListener(n, ok, { once: true }); setTimeout(() => no(new Error('no ' + n)), 6000); });
const film = (src = 'media/clip.webm') => { const v = document.createElement('video'); v.muted = true; v.all = log(v); if (src) v.src = src; return v; };
const near = (a, b, by = 0.15) => Math.abs(a - b) < by || a;
const clips = new Promise(ok => { const s = document.createElement('script'); s.src = 'media/clips.js'; s.onload = () => ok(CLIPS); document.head.append(s); });
const bytes = async (n = 'v') => Uint8Array.from(atob((await clips)[n]), c => c.charCodeAt(0));

check('empty', async () => { const v = film(null); const r = [v.paused, v.ended, v.duration, v.currentTime, v.readyState, v.networkState, v.buffered.length, v.seekable.length, v.error, v.currentSrc, v.videoWidth, v.volume, v.muted, v.playbackRate, v.seeking, v instanceof HTMLMediaElement, String(v)]; await 0; return r; });
check('constants', () => [HTMLMediaElement.HAVE_ENOUGH_DATA, document.createElement('audio').NETWORK_NO_SOURCE, MediaError.MEDIA_ERR_DECODE, typeof HTMLVideoElement.prototype.play, 'onplay' in document.createElement('video')]);
check('can play', () => { const v = document.createElement('video'); return ['video/webm', 'video/webm; codecs="vp9"', 'video/webm; codecs="vp9, opus"', 'audio/webm; codecs=opus', 'video/ogg; codecs=dirac', '', 'text/plain', 'video/webm; codecs="nothing"'].map(t => v.canPlayType(t)); });
check('loading', async () => { const v = film(); const at = [v.networkState, v.readyState, v.paused]; await when(v, 'canplaythrough'); return [at, v.all, v.readyState, near(v.duration, 2.02, 0.03), v.videoWidth, v.videoHeight, v.currentSrc.endsWith('media/clip.webm'), v.currentTime, v.buffered.length, v.buffered.start(0), near(v.buffered.end(0), 2.02, 0.03), v.seekable.length, near(v.seekable.end(0), 2.02, 0.03)]; });
check('playing', async () => { const v = film(); await when(v, 'canplaythrough'); v.all.length = 0; const p = v.play(); const r = [v.paused]; r.push(await p); const t = performance.now(); await when(v, 'ended'); const took = (performance.now() - t) / 1000; const q = v.getVideoPlaybackQuality(); return [...r, v.all, near(took, 2.02, 0.35), v.paused, v.ended, near(v.currentTime, 2.02, 0.03), q.totalVideoFrames >= 40 || q.totalVideoFrames, v.played.length]; });
check('play at once', async () => { const v = film(); const p = v.play(); const x = await p; v.pause(); await when(v, 'pause'); return [x, v.all.filter(n => /^play|pause|can|load/.test(n)), v.currentTime < 0.5]; });
check('interrupted', async () => { const v = film(); const p = v.play().catch(e => [e.name, e.message]); v.pause(); return p; });
check('no such file', async () => { const v = film('media/none.webm'); const p = v.play().catch(e => e.name); await when(v, 'error'); return [await p, v.error.code, v.error instanceof MediaError, v.networkState, v.readyState, v.all]; });
check('sources', async () => { const v = film(null), out = []; const add = (src, type) => { const s = document.createElement('source'); s.src = src; if (type) s.type = type; s.onerror = () => out.push(src); v.append(s); }; add('media/x', 'video/unknown'); add('media/none.webm'); add('media/clip.webm', 'video/webm'); await when(v, 'loadeddata'); return [out, v.currentSrc.endsWith('clip.webm'), v.error]; });
check('seeking', async () => { const v = film(); await when(v, 'canplaythrough'); v.all.length = 0; v.currentTime = 1.2; const r = [v.seeking, v.currentTime]; await when(v, 'seeked'); r.push(v.seeking, v.currentTime); v.currentTime = 99; await when(v, 'seeked'); r.push(near(v.currentTime, 2.02, 0.03)); v.currentTime = -1; await when(v, 'seeked'); r.push(v.currentTime); return [r, v.all.filter(n => /seek|play/.test(n))]; });
check('before it is there', async () => { const v = film(); v.currentTime = 1; const r = [v.currentTime]; await when(v, 'canplay'); return [...r, v.currentTime]; });
check('again', async () => { const v = film(); await when(v, 'canplay'); v.all.length = 0; v.src = 'media/clip.webm'; const r = [v.readyState]; await when(v, 'canplay'); return [r, v.all.filter(n => n !== 'canplaythrough')]; });
check('settings', async () => { const v = film(null); v.all.length = 0; v.volume = 0.5; v.muted = false; v.muted = false; v.playbackRate = 2; v.defaultPlaybackRate = 1; const e = f => { try { f(); return 'ok'; } catch (x) { return x.name; } }; const r = [e(() => v.volume = 2), e(() => v.playbackRate = 99), e(() => v.currentTime = NaN), v.volume, v.muted, v.playbackRate]; await new Promise(f => setTimeout(f, 50)); return [r, v.all]; });
check('twice as fast', async () => { const v = film(); await when(v, 'canplaythrough'); v.playbackRate = 2; await v.play(); const t = performance.now(); await when(v, 'ended'); return near((performance.now() - t) / 1000, 1.01, 0.3); });
check('by itself', async () => { const d = document.createElement('div'); d.innerHTML = '<video muted autoplay loop src="media/clip.webm" width=80></video>'; document.body.append(d); const v = d.firstChild; const r = [v.muted, v.autoplay, v.loop, v.defaultMuted]; await when(v, 'playing'); r.push(v.paused, v.offsetWidth, v.offsetHeight); d.remove(); await when(v, 'pause'); return [...r, v.paused]; });
check('on a canvas', async () => { const v = film('data:video/webm;base64,' + (await clips).v); await when(v, 'canplaythrough'); v.currentTime = 1; await when(v, 'seeked'); const c = document.createElement('canvas'); c.width = 16; c.height = 9; const x = c.getContext('2d'); x.drawImage(v, 0, 0, 16, 9); let d; try { d = x.getImageData(0, 0, 16, 9).data; } catch (e) { return e.name; } return [d[3], new Set(d).size > 20]; });
check('size on the page', async () => { const v = film(null); document.body.append(v); const r = [v.offsetWidth, v.offsetHeight]; v.src = 'media/clip.webm'; await when(v, 'loadedmetadata'); r.push(v.offsetWidth, v.offsetHeight); v.style.width = '320px'; r.push(v.offsetHeight); v.remove(); return r; });
check('frames', async () => { const v = film(); await when(v, 'canplaythrough'); const p = new Promise(ok => { const all = []; const f = (t, m) => { all.push(m); if (all.length < 5) v.requestVideoFrameCallback(f); else ok(all); }; v.requestVideoFrameCallback(f); }); v.play(); const a = await p; v.pause(); return [a.map(m => [m.width, m.height]), a.every((m, i) => !i || m.mediaTime > a[i - 1].mediaTime), Object.keys(a[0]).sort().filter(k => !/^processing|receive|capture|rtp/.test(k))]; });
check('sound', async () => { const a = new Audio('media/clip.webm'); a.all = log(a); a.muted = true; const r = [a.preload, a.nodeName]; await when(a, 'canplaythrough'); await a.play(); await when(a, 'ended'); return [r, a.all, near(a.duration, 2.02, 0.03)]; });

check('source', async () => {
  const s = new MediaSource(), v = film(null), out = [s.readyState, s.duration, s.sourceBuffers.length];
  const e = f => { try { f(); return 'ok'; } catch (x) { return x.name; } };
  out.push(e(() => s.addSourceBuffer('video/webm; codecs="vp9"')));
  const u = URL.createObjectURL(s); v.src = u; await when(s, 'sourceopen'); URL.revokeObjectURL(u);
  out.push(s.readyState, v.readyState, v.networkState, e(() => s.addSourceBuffer('')), e(() => s.addSourceBuffer('video/x')));
  const b = s.addSourceBuffer('video/webm; codecs="vp9"'), l = [];
  for (const n of ['updatestart', 'update', 'updateend', 'abort', 'error']) b.addEventListener(n, () => l.push(n));
  out.push(s.sourceBuffers.length, s.sourceBuffers[0] === b, b.updating, b.mode, b.timestampOffset, b.appendWindowStart, b.appendWindowEnd, b.buffered.length);
  const all = await bytes(); b.appendBuffer(all.subarray(0, 3000)); out.push(b.updating, e(() => b.appendBuffer(all)), e(() => s.endOfStream()), e(() => s.duration = 5));
  await when(b, 'updateend'); out.push(near(s.duration, 2, 0.03), b.updating);
  for (let i = 3000; i < all.length; i += 9000) { b.appendBuffer(all.subarray(i, i + 9000)); await when(b, 'updateend'); }
  out.push(b.buffered.length, near(b.buffered.end(0), 2, 0.05)); s.endOfStream(); out.push(s.readyState); await when(s, 'sourceended');
  if (v.readyState < 4) await when(v, 'canplaythrough');
  out.push(near(v.duration, 2, 0.03)); v.playbackRate = 4; await v.play(); await when(v, 'ended'); out.push(v.ended);
  b.remove(0, 1); out.push(s.readyState, b.updating); await when(b, 'updateend'); out.push(b.buffered.length, b.buffered.start(0) >= 0.9);
  s.duration = 3; out.push(s.duration, e(() => s.duration = 1)); s.removeSourceBuffer(b); out.push(s.sourceBuffers.length, e(() => b.buffered), e(() => b.appendBuffer(all)));
  return [out, l.slice(0, 6), v.all.filter(n => n !== 'waiting' && n !== 'durationchange')];
});
check('moved source', async () => {
  const s = new MediaSource(), v = film(null); v.src = URL.createObjectURL(s); await when(s, 'sourceopen');
  const b = s.addSourceBuffer('video/webm; codecs="vp9"'); const all = await bytes(); b.timestampOffset = 10; b.appendBuffer(all); await when(b, 'updateend');
  const r = [b.buffered.length, near(b.buffered.start(0), 10), near(b.buffered.end(0), 12.02), near(s.duration, 12.02)];
  v.currentTime = 10.5; await when(v, 'seeked'); r.push(v.readyState, v.currentTime); await v.play(); await when(v, 'timeupdate'); r.push(v.currentTime >= 10.5);
  b.timestampOffset = 0; b.appendBuffer(all); await when(b, 'updateend'); r.push(b.buffered.length); v.src = ''; await when(s, 'sourceclose'); return [...r, s.readyState, b.updating];
});
check('two sources', async () => {
  const s = new MediaSource(), v = film(null); v.src = URL.createObjectURL(s); await when(s, 'sourceopen');
  const a = s.addSourceBuffer('audio/webm; codecs="opus"'), b = s.addSourceBuffer('video/webm; codecs="vp9"'), l = [];
  const add = async (x, d) => { x.appendBuffer(d); await when(x, 'updateend'); l.push(x.buffered.length); };
  const x = await bytes('a'), y = await bytes('v'); await add(a, x.subarray(0, 6000)); await add(b, y.subarray(0, 10000)); await when(v, 'loadeddata'); l.push('there');
  await v.play(); await when(v, 'waiting'); const at = v.currentTime; const on = when(v, 'playing'); await add(b, y.subarray(10000)); await add(a, x.subarray(6000)); s.endOfStream(); await on; await when(v, 'ended');
  return [l, at > 0 && at < 1.9, v.buffered.length, near(v.currentTime, 2.01, 0.04)];
});
check('broken source', async () => { const s = new MediaSource(), v = film(null); v.src = URL.createObjectURL(s); await when(s, 'sourceopen'); const b = s.addSourceBuffer('video/webm; codecs="vp9"'); b.appendBuffer(new Uint8Array(500).fill(7)); await when(v, 'error'); return [v.error.code, s.readyState, v.networkState]; });
check('about types', async () => { const t = t => MediaSource.isTypeSupported(t); const i = await navigator.mediaCapabilities.decodingInfo({ type: 'media-source', video: { contentType: 'video/webm; codecs="vp09.00.10.08"', width: 1280, height: 720, bitrate: 1e6, framerate: 30 } }); return [t('video/webm; codecs="vp9"'), t('audio/webm; codecs="opus"'), t('video/webm; codecs="x"'), t(''), i.supported, i.smooth, await navigator.requestMediaKeySystemAccess('com.none', [{}]).catch(e => e.name)]; });
