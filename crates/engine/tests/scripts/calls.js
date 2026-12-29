// Two ends of a call in one page.
{
const show = (name, v) => console.log(name + ' = ' + JSON.stringify(v)), fails = async f => { try { return String(await f()); } catch (e) { return e.name; } }, wait = (o, type) => new Promise(ok => o.addEventListener(type, ok, { once: true })), nap = ms => new Promise(ok => setTimeout(ok, ms)), until = async f => { for (let i = 0; i < 400; i++) { const v = await f(); if (v) return v; await nap(25); } return null; };
const pair = o => { const l = [new RTCPeerConnection(o), new RTCPeerConnection(o)]; l.forEach((p, i) => { p.onicecandidate = e => { if (e.candidate) l[1 - i].addIceCandidate(e.candidate).catch(() => {}); }; }); return l; };
const meet = async (a, b) => { await a.setLocalDescription(); await b.setRemoteDescription(a.localDescription); await b.setLocalDescription(); await a.setRemoteDescription(b.localDescription); };
const shape = sdp => sdp.split('\r\n').filter(l => /^(m=(audio|video|application) \d|a=(mid|sendrecv|recvonly|sendonly|inactive|setup|group|sctp-port|max-message-size|rtcp-mux$))/.test(l)).map(l => l.replace(/^(m=\w+ \d+ \S+).*/, '$1'));
check('done', async () => {
  {
    const [a, b] = pair(), log = []; for (const [n, p] of [['a', a], ['b', b]]) for (const e of ['signalingstatechange', 'negotiationneeded', 'connectionstatechange', 'icegatheringstatechange', 'datachannel']) p.addEventListener(e, () => { if (e === 'signalingstatechange') log.push(n + ' ' + p.signalingState); if (e === 'negotiationneeded') log.push(n + ' needs'); });
    show('new', [a.signalingState, a.iceConnectionState, a.connectionState, a.iceGatheringState, a.localDescription, a.sctp, a.canTrickleIceCandidates]);
    const c = a.createDataChannel('talk', { ordered: false, maxRetransmits: 2, protocol: 'p' }); show('channel', [c.label, c.ordered, c.maxRetransmits, c.maxPacketLifeTime, c.protocol, c.negotiated, c.id, c.readyState, c.binaryType, c.bufferedAmount, c.bufferedAmountLowThreshold]);
    show('too early', await fails(() => c.send('x')));
    await nap(50); const asked = wait(b, 'datachannel'); await meet(a, b); show('offer', shape(a.localDescription.sdp)); show('answer', shape(b.localDescription.sdp));
    const d = (await asked).channel; show('other', [d.label, d.ordered, d.maxRetransmits, d.maxPacketLifeTime, d.protocol, d.negotiated, d.id, d.readyState]);
    if (c.readyState !== 'open') await wait(c, 'open'); show('open', [c.id, c.readyState]);
    const got = []; d.onmessage = async e => { got.push(typeof e.data === 'string' ? e.data : [...new Uint8Array(e.data instanceof Blob ? await e.data.arrayBuffer() : e.data)].join()); if (got.length === 3) d.send('all'); };
    const all = wait(c, 'message'); c.send('szia 🎈'); c.send(new Uint8Array([1, 2, 3])); c.send(new Uint16Array([513])); show('back', (await all).data); show('got', got.sort());
    show('states', [a.signalingState, await until(() => a.connectionState === 'connected' && a.connectionState), /^(connected|completed)$/.test(a.iceConnectionState), await until(() => a.iceGatheringState === 'complete' && a.iceGatheringState), a.sctp.state, a.sctp.transport.state, a.sctp.maxMessageSize, a.canTrickleIceCandidates]);
    show('log', log);
    const big = new Uint8Array(200000).fill(7), much = wait(d, 'message'); d.onmessage = null; c.bufferedAmountLowThreshold = 1000; const low = wait(c, 'bufferedamountlow'); c.send(big); show('waits', c.bufferedAmount); const m = (await much).data; show('large', [m.byteLength, new Uint8Array(m)[199999]]); await low; show('low', c.bufferedAmount);
    show('too large', await fails(() => c.send(new ArrayBuffer(300000))));
    const over = wait(d, 'close'); c.close(); show('closing', c.readyState); await over; show('closed', d.readyState); await until(() => c.readyState === 'closed'); show('closed both', c.readyState);
    const e = a.createDataChannel('two', { negotiated: true, id: 40 }), f = b.createDataChannel('two', { negotiated: true, id: 40 }); await Promise.all([e, f].map(x => x.readyState === 'open' || wait(x, 'open'))); const heard = wait(f, 'message'); e.send('direct'); show('agreed', [(await heard).data, e.id, f.negotiated]);
    const s = await a.getStats(), types = [...new Set([...s.values()].map(x => x.type))]; show('stats', ['peer-connection', 'transport', 'candidate-pair', 'local-candidate', 'data-channel'].map(t => types.includes(t)));
    const ends = wait(f, 'close'); a.close(); show('after', [a.signalingState, a.connectionState, a.iceConnectionState]); await ends; show('other end', [f.readyState, b.signalingState]); show('nothing more', [await fails(() => a.createOffer()), await fails(() => a.createDataChannel('x')), await fails(() => a.addTransceiver('audio'))]); b.close();
  }
  {
    // Sound needs the user first.
    console.log('user click 700 500'); await nap(150);
    const [a, b] = pair(), canvas = document.createElement('canvas'); canvas.width = 320; canvas.height = 240; const g = canvas.getContext('2d'); let n = 0; const draw = setInterval(() => { g.fillStyle = '#c02040'; g.fillRect(0, 0, 320, 240); g.fillStyle = '#20c040'; g.fillRect(n++ % 300, 0, 20, 240); }, 40);
    const ac = new AudioContext(), tone = new OscillatorNode(ac, { frequency: 440 }), out = new MediaStreamAudioDestinationNode(ac); tone.connect(out); tone.start(); const picture = canvas.captureStream(25), stream = new MediaStream([...picture.getTracks(), ...out.stream.getTracks()]);
    const sent = stream.getTracks().map(t => a.addTrack(t, stream)); const [voice, eye] = sent; show('senders', [sent.length, a.getTransceivers().map(t => [t.mid, t.direction, t.currentDirection, t.receiver.track.kind, t.receiver.track.muted]), eye.dtmf, voice.dtmf !== null]);
    const tracks = [], needs = []; a.onnegotiationneeded = () => needs.push(1); b.ontrack = e => { tracks.push([e.track.kind, e.streams.length, e.streams[0].id === stream.id, e.streams[0].getTracks().length, e.track.muted, e.transceiver.direction, e.receiver.track === e.track]); };
    await meet(a, b); await nap(20); show('tracks', tracks); show('sections', shape(b.localDescription.sdp)); show('transceivers', [a, b].map(p => p.getTransceivers().map(t => [t.mid, t.direction, t.currentDirection])));
    const [at, vt] = b.getReceivers().map(r => r.track), film = document.createElement('video'); film.muted = true; film.srcObject = new MediaStream([vt]); document.body.append(film); film.play().catch(() => {});
    show('unmuted', [await until(() => !vt.muted), await until(() => !at.muted)]); show('size', await until(() => film.videoWidth && [film.videoWidth, film.videoHeight]));
    const look = document.createElement('canvas'); look.width = 320; look.height = 240; const l = look.getContext('2d'); show('red', await until(() => { l.drawImage(film, 0, 0, 320, 240); const p = l.getImageData(310, 100, 1, 1).data; return p[0] > 140 && p[1] < 90 && p[2] < 110; }));
    const aloud = new Audio(); aloud.muted = true; aloud.srcObject = new MediaStream([at]); const ear = new AnalyserNode(ac), src = ac.createMediaStreamSource(new MediaStream([at])); src.connect(ear); const f = new Float32Array(2048); show('heard', await until(() => { ear.getFloatTimeDomainData(f); const loud = Math.sqrt(f.reduce((s, v) => s + v * v, 0) / f.length); return loud > .4 && loud < 1; }));
    const s = await until(async () => { const r = [...(await b.getStats()).values()].filter(x => x.type === 'inbound-rtp'); return r.length === 2 && r.every(x => x.packetsReceived > 10) && r; }); show('numbers', s.map(x => [x.kind, x.mid, typeof x.jitter, x.bytesReceived > 100]).sort());
    show('parameters', sent.map(x => { const p = x.getParameters(); return [p.codecs.length > 0, p.codecs[0].mimeType, p.encodings.length, p.encodings[0].active, typeof p.transactionId]; }));
    // Another picture in its place, without a word to the other side.
    const other = document.createElement('canvas'); other.width = 320; other.height = 240; const o = other.getContext('2d'), paint = setInterval(() => { o.fillStyle = '#2040d0'; o.fillRect(0, 0, 320, 240); }, 40); needs.length = 0; await eye.replaceTrack(other.captureStream(25).getTracks()[0]); show('replaced', [await until(() => { l.drawImage(film, 0, 0, 320, 240); const p = l.getImageData(160, 100, 1, 1).data; return p[2] > 150 && p[0] < 90; }), needs.length]);
    // And none at all.
    const quiet = wait(vt, 'mute'); a.removeTrack(eye); await until(() => needs.length); show('needs', needs.length); await meet(a, b); await quiet; show('gone', [vt.muted, vt.readyState, a.getTransceivers()[1].currentDirection, b.getTransceivers()[1].currentDirection, eye.track]);
    a.getTransceivers()[0].stop(); await meet(a, b); await nap(20); show('stopped', [a.getTransceivers().length, b.getTransceivers().length, at.readyState, shape(a.localDescription.sdp)]);
    clearInterval(draw); clearInterval(paint); a.close(); b.close();  ac.close(); film.remove();
  }
  return true;
});
}
