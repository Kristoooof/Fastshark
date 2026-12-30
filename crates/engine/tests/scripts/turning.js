// Frames of a call that a script changes on their way, in a worker.
{
const fails = f => { try { return f(); } catch (e) { return e.name + ': ' + e.message; } }, wait = ms => new Promise(r => setTimeout(r, ms)), said = [];
const code = `const say = (...a) => postMessage(a.join(' ')), seen = {}; say('names', ['RTCEncodedVideoFrame', 'RTCEncodedAudioFrame', 'RTCTransformEvent', 'RTCRtpScriptTransformer', 'RTCRtpScriptTransform'].filter(k => k in self), 'onrtctransform' in self);
onmessage = e => say('plain', e.data); onrtctransform = e => { const t = e.transformer, o = t.options; say('event', o && o.name, e.constructor.name, e.isTrusted, e.bubbles, Object.prototype.toString.call(t), String(t.readable), String(t.writable)); if (!o || !o.name) return; if (o.port) o.port.postMessage('port');
  t.readable.pipeThrough(new TransformStream({ transform(f, to) { const b = new Uint8Array(f.data), k = o.name; if (!seen[k]) { seen[k] = 1; const m = f.getMetadata(); say(k, f.constructor.name, f.type, m.mimeType, m.width, m.height, f.timestamp === m.rtpTimestamp, m.dependencies, m.contributingSources.length, 'sequenceNumber' in m, new f.constructor(f).data.byteLength === f.data.byteLength); try { f.data = 5; } catch (x) { say(k, x.name); } if (o.name === 'in') t.sendKeyFrameRequest().then(x => say('asked', x)); }
    for (let i = 10; i < b.length; i++) b[i] ^= 90; f.data = b.buffer; to.enqueue(f); } })).pipeTo(t.writable); };`;
const w = new Worker(URL.createObjectURL(new Blob([code]))); w.onmessage = e => said.push(e.data);
const c = document.createElement('canvas'); c.width = 320; c.height = 180; const g = c.getContext('2d'); let n = 0; const clock = setInterval(() => { g.fillStyle = 'rgb(200, 40, 30)'; g.fillRect(0, 0, 320, 180); g.fillStyle = '#fff'; g.fillRect(n++ * 7 % 300, 20, 9, 9); }, 40);
check('made', () => [[], [{}], [w, 1], [w, { a: 1 }, 5]].map(a => fails(() => String(new RTCRtpScriptTransform(...a)))).slice(1, 3));
check('call', async () => {
  const a = new RTCPeerConnection(), b = new RTCPeerConnection(), out = [], v = document.createElement('video'), port = new MessageChannel(); v.muted = v.autoplay = true; port.port1.onmessage = e => out.push(e.data); a.onicecandidate = e => e.candidate && b.addIceCandidate(e.candidate); b.onicecandidate = e => e.candidate && a.addIceCandidate(e.candidate);
  const s = a.addTrack(c.captureStream(25).getVideoTracks()[0]), t = new RTCRtpScriptTransform(w, { name: 'out', port: port.port2 }, [port.port2]); out.push(s.transform); s.transform = t; out.push(s.transform === t, fails(() => { s.transform = {}; }), fails(() => { a.addTransceiver('video').sender.transform = t; }));
  b.ontrack = e => { if (e.track.kind !== 'video' || v.srcObject) return; e.receiver.transform = new RTCRtpScriptTransform(w, { name: 'in' }); v.srcObject = new MediaStream([e.track]); v.play().catch(() => {}); };
  await a.setLocalDescription(); await b.setRemoteDescription(a.localDescription); await b.setLocalDescription(); await a.setRemoteDescription(b.localDescription);
  for (let i = 0; i < 60 && !(v.videoWidth && said.some(x => /^asked/.test(x))); i++) await wait(100); await wait(400);
  const d = document.createElement('canvas'); d.width = d.height = 8; const x = d.getContext('2d'); x.drawImage(v, 0, 0, 8, 8); const p = x.getImageData(3, 6, 1, 1).data; out.push(v.videoWidth, Math.abs(p[0] - 200) < 30 && Math.abs(p[1] - 40) < 30); a.close(); b.close(); clearInterval(clock); return out;
});
check('directly', () => { const p = new RTCPeerConnection(), t = p.addTransceiver('audio'), one = r => { const s = r.createEncodedStreams(); return [Object.keys(s), String(s.readable), String(s.writable), fails(() => r.createEncodedStreams()), r.transform]; }, out = [one(t.sender), one(t.receiver)]; p.close(); return out; });
check('worker', () => said.filter(x => !/undefined RTC/.test(x)).sort());
}
