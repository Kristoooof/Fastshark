// WebTransport: streams and single packets to a server. The line itself is kept
// elsewhere (see `transport.rs`); it tells what happens with `wayEvent`.
({ $, S, hidden, tagged, illegal, view, quiet, fields }) => {
const ALL = new Map(), CLOSED = 'The session is closed.', NOTHING = new Uint8Array(), PIECE = 1 << 20;
class WebTransportError extends DOMException {
  constructor(message = '', o = {}) {
    super(message, 'WebTransportError'); const { source = 'stream', streamErrorCode: code = null } = o === null ? {} : o;
    if (source !== 'stream' && source !== 'session') throw new TypeError(`Failed to construct 'WebTransportError': Failed to read the 'source' property from 'WebTransportErrorOptions': The provided value '${source}' is not a valid enum value of type WebTransportErrorSource.`);
    hidden(this, S, { source, streamErrorCode: code === null ? null : code >>> 0 });
  }
}
fields(WebTransportError, 'source streamErrorCode');
const oops = (m, streamErrorCode = null, source = 'session') => new WebTransportError(m, { source, streamErrorCode }), codeOf = e => e instanceof WebTransportError && e.streamErrorCode || 0;
const later = () => { const l = {}; l.promise = quiet(new Promise((ok, no) => { l.ok = ok; l.no = no; })); return l; };
const bytes = (v, f = 'write', C = 'WritableStreamDefaultWriter') => { const b = view(v); if (!b) throw new TypeError(`Failed to execute '${f}' on '${C}': The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.`); return b; };
const group = (g, s) => { if (g === null || g === undefined) return null; if (!(g instanceof WebTransportSendGroup)) throw new TypeError('The provided value is not of type \'WebTransportSendGroup\'.'); if (g[S].of !== s) throw new DOMException('The group belongs to another session.', 'InvalidStateError'); return g; };
const whole = v => { v = +v; if (!Number.isFinite(v)) throw new TypeError('The provided value is not a finite number.'); return Math.trunc(v); };

class WebTransportSendGroup {
  constructor(k = undefined, v) { if (k !== S) illegal(new.target); hidden(this, S, v); }
  getStats() { return Promise.resolve(sums(this[S].all)); }
}
const sums = all => { let bytesWritten = 0, bytesSent = 0, bytesAcknowledged = 0; for (const w of all) { bytesWritten += w.written; bytesSent += w.sent; bytesAcknowledged += w.acknowledged; } return { bytesAcknowledged, bytesSent, bytesWritten }; };
// How streams are sent one after the other.
const sorted = C => { for (const [k, to] of [['sendGroup', (v, w) => { v = group(v, w.of); if (w.sendGroup) w.sendGroup[S].all.delete(w); if (v) v[S].all.add(w); return v; }], ['sendOrder', (v, w) => { v = whole(v); w.order(v); return v; }]]) { $.fields(C.prototype, S, k); Object.defineProperty(C.prototype, k, { get: Object.getOwnPropertyDescriptor(C.prototype, k).get, set: { [k](v) { this[S][k] = to(v, this[S]); } }[k], configurable: true, enumerable: true }); } };
class WebTransportSendStream extends WritableStream {
  constructor(k = undefined, w) {
    if (k !== S) illegal(new.target); const { n, of } = w;
    const put = (b, last) => new Promise((ok, no) => { w.done = [ok, no]; of.go('write', n, b, last); });
    super({
      start(c) { w.c = c; c.signal.addEventListener('abort', () => { if (w.done) { of.go('reset', n, codeOf(c.signal.reason)); w.done[1](c.signal.reason); w.done = null; } }); },
      async write(v) { const b = bytes(v); for (let i = 0; i < b.length; i += PIECE) { const p = b.subarray(i, i + PIECE); w.written += p.length; await put(p, false); w.sent += p.length; } },
      close: () => put(NOTHING, true).then(() => { w.acknowledged = w.sent; w.over(); }),
      abort(e) { of.go('reset', n, codeOf(e)); w.over(); },
    });
    hidden(this, S, w);
  }
  getStats() { return Promise.resolve(sums([this[S]])); }
}
sorted(WebTransportSendStream);
class WebTransportReceiveStream extends ReadableStream {
  constructor(k = undefined, r) {
    if (k !== S) illegal(new.target); const { n, of } = r;
    super({ type: 'bytes', start(c) { r.c = c; }, pull: () => new Promise(ok => { r.done = ok; of.go('want', n); }), cancel(e) { of.go('stop', n, codeOf(e)); r.over(); } }, { highWaterMark: 65536 }); hidden(this, S, r);
  }
  getStats() { return Promise.resolve({ bytesRead: this[S].received, bytesReceived: this[S].received }); }
}
class WebTransportBidirectionalStream { constructor(k = undefined, v) { if (k !== S) illegal(new.target); hidden(this, S, v); } }
fields(WebTransportBidirectionalStream, 'readable writable');

class WebTransportDatagramsWritable extends WritableStream {
  constructor(k = undefined, w) { if (k !== S) illegal(new.target); super({ write(v) { w.of.go('packet', 0, bytes(v)); } }, { highWaterMark: w.of.outgoing }); hidden(this, S, w); w.of.outlets.add(w); }
}
sorted(WebTransportDatagramsWritable);
class WebTransportDatagramDuplexStream {
  constructor(k = undefined, s) { if (k !== S) illegal(new.target); hidden(this, S, s); }
  get readable() { return this[S].packets; }
  get writable() { return this[S].outlet || (this[S].outlet = this.createWritable()); }
  get maxDatagramSize() { return this[S].most; }
  createWritable(o = {}) { const { sendGroup = null, sendOrder = 0 } = o === null ? {} : o, s = this[S]; if (s.state > 1) throw new DOMException("Failed to execute 'createWritable' on 'WebTransportDatagramDuplexStream': The WebTransport connection is not open.", 'InvalidStateError'); return new WebTransportDatagramsWritable(S, { of: s, sendGroup: group(sendGroup, s), sendOrder: whole(sendOrder), order() {} }); }
}
const D = WebTransportDatagramDuplexStream, setter = (k, get, set) => Object.defineProperty(D.prototype, k, { get: { [k]() { return get(this[S]); } }[k], set: { [k](v) { set(this[S], +v); } }[k], configurable: true, enumerable: true });
for (const k of ['incomingMaxAge', 'outgoingMaxAge']) setter(k, s => s[k], (s, v) => { if (!(v >= 0)) throw new RangeError(`Failed to set the '${k}' property on 'WebTransportDatagramDuplexStream': ${k} must be non-negative and not NaN`); s[k] = v || null; });
for (const [k, to] of [['incomingHighWaterMark', 'incoming'], ['incomingMaxBufferedDatagrams', 'incoming'], ['outgoingHighWaterMark', 'outgoing'], ['outgoingMaxBufferedDatagrams', 'outgoing']]) setter(k, s => s[to], (s, v) => { if (Number.isNaN(v)) throw new RangeError(`Failed to set the '${k}' property on 'WebTransportDatagramDuplexStream': ${k} must not be NaN`); s[to] = Math.max(1, v); });

class WebTransport {
  constructor(url, o = {}) {
    const wrong = m => { throw new DOMException(`Failed to construct 'WebTransport': ${m}`, 'SyntaxError'); };
    if (!arguments.length) throw new TypeError("Failed to construct 'WebTransport': 1 argument required, but only 0 present.");
    const p = $.url(String(url)); if (!p) wrong(`The URL '${url}' is invalid.`); const full = p[0];
    if (!full.startsWith('https:')) wrong(`The URL's scheme must be 'https'. '${full.split(':')[0]}' is not allowed.`);
    if (full.includes('#')) wrong(`The URL contains a fragment identifier ('#${full.split('#')[1]}'). Fragment identifiers are not allowed in WebTransport URLs.`);
    const { serverCertificateHashes: hashes = [], protocols = [], congestionControl = 'default' } = o === null ? {} : o, names = [...protocols].map(String);
    if (!['default', 'throughput', 'low-latency'].includes(congestionControl)) throw new TypeError(`Failed to construct 'WebTransport': Failed to read the 'congestionControl' property from 'WebTransportOptions': The provided value '${congestionControl}' is not a valid enum value of type WebTransportCongestionControl.`);
    if (new Set(names).size !== names.length) wrong('Duplicate protocols are not allowed.');
    for (const n of names) { if (!n) wrong('Protocol name cannot be empty.'); if (n.length > 512 || /[^ -~]/.test(n)) wrong(`Protocol name '${n}' is not valid.`); }
    const known = [...hashes].filter(h => String(h.algorithm).toLowerCase() === 'sha-256').map(h => bytes(h.value, 'constructor', 'WebTransport').slice());
    const s = { url: full, state: 0, ready: later(), closed: later(), draining: later(), protocol: '', responseHeaders: null, most: 1024, incoming: 64, outgoing: 1, incomingMaxAge: null, outgoingMaxAge: null, streams: new Map(), outlets: new Set(), next: 0, asked: new Map(), waits: [], owner: this };
    hidden(this, S, s); s.go = (...a) => { if (s.state < 2) $.wayStep(s.id, ...a); };
    // Nothing that the page asks for: it only comes.
    const only = k => new ReadableStream({ start(c) { s[k] = c; } }, { highWaterMark: 0 }); s.one = only('ones'); s.two = only('twos');
    s.packets = new ReadableStream({ type: 'bytes', start(c) { s.pc = c; }, pull: () => { s.hungry = true; feed(s); }, cancel() { s.deaf = true; s.waits = []; } });
    s.datagrams = new WebTransportDatagramDuplexStream(S, s);
    s.id = $.way(full, names, known); ALL.set(s.id, s);
  }
  get ready() { return this[S].ready.promise; }
  get closed() { return this[S].closed.promise; }
  get draining() { return this[S].draining.promise; }
  get incomingUnidirectionalStreams() { return this[S].one; }
  get incomingBidirectionalStreams() { return this[S].two; }
  get reliability() { return this[S].wasOpen ? 'supports-unreliable' : 'pending'; }
  get congestionControl() { void this[S].id; return 'default'; }
  get anticipatedConcurrentIncomingUnidirectionalStreams() { void this[S].id; return null; }
  get anticipatedConcurrentIncomingBidirectionalStreams() { void this[S].id; return null; }
  close(info = {}) {
    const { closeCode = 0, reason = '' } = info === null ? {} : info, s = this[S], said = { closeCode: closeCode >>> 0, reason: String(reason) }; if (s.state > 1) return;
    if (!s.state) { s.go('close', 0, NOTHING); end(s, null, oops('close() is called while connecting.')); return; }
    // At most so much of it, but only whole letters.
    let b = new TextEncoder().encode(said.reason); if (b.length > 1024) { let n = 1024; while ((b[n] & 0xC0) === 0x80) n--; b = b.subarray(0, n); }
    s.go('close', said.closeCode, b); end(s, said);
  }
  createBidirectionalStream(o = {}) { return begin(this[S], o, true, 'createBidirectionalStream'); }
  createUnidirectionalStream(o = {}) { return begin(this[S], o, false, 'createUnidirectionalStream'); }
  createSendGroup() { return new WebTransportSendGroup(S, { of: this[S], all: new Set() }); }
  async exportKeyingMaterial(label, context, length) {
    const s = this[S]; if (arguments.length < 3) throw new TypeError(`Failed to execute 'exportKeyingMaterial' on 'WebTransport': 3 arguments required, but only ${arguments.length} present.`);
    const [l, c] = [label, context].map(v => bytes(v, 'exportKeyingMaterial', 'WebTransport').slice()); length = whole(length);
    if (l.length > 255 || c.length > 255 || !(length > 0 && length <= 4096)) throw new RangeError("Failed to execute 'exportKeyingMaterial' on 'WebTransport': The value is out of range.");
    await s.ready.promise; const n = s.next += 2, w = later(); s.asked.set(n, w); if (s.state !== 1) throw oops(CLOSED); $.wayStep(s.id, 'export', n, l, c, length); return w.promise;
  }
  static get supportsReliableOnly() { return false; }
}
fields(WebTransport, 'datagrams protocol responseHeaders');

const stream = (s, n, both, sent, o) => {
  const st = { }, over = k => { st[k] = null; if (!st.w && !st.r) s.streams.delete(n); };
  if (sent) { st.w = { n, of: s, written: 0, sent: 0, acknowledged: 0, done: null, sendGroup: o.sendGroup, sendOrder: o.sendOrder, order: v => s.go('order', n, v), over: () => over('w') }; if (o.sendGroup) o.sendGroup[S].all.add(st.w); }
  if (both || !sent) st.r = { n, of: s, received: 0, done: null, over: () => over('r') };
  s.streams.set(n, st); const writable = st.w && new WebTransportSendStream(S, st.w), readable = st.r && new WebTransportReceiveStream(S, st.r);
  return both ? new WebTransportBidirectionalStream(S, { readable, writable }) : writable || readable;
};
const begin = async (s, o, both, f) => {
  const { sendGroup = null, sendOrder = 0 } = o === null ? {} : o, how = { sendGroup: group(sendGroup, s), sendOrder: whole(sendOrder) }, shut = () => { if (s.state > 1) throw new DOMException(`Failed to execute '${f}' on 'WebTransport': The WebTransport connection is not open.`, 'InvalidStateError'); };
  shut(); await s.ready.promise; shut(); const n = s.next += 2, w = later(); s.asked.set(n, w); s.go('open', n, both, how.sendOrder); await w.promise; return stream(s, n, both, true, how);
};
// Packets wait for the page, but not for long.
const feed = s => {
  const now = performance.now(); while (s.waits.length && (s.waits.length > s.incoming || s.incomingMaxAge !== null && now - s.waits[0][0] > s.incomingMaxAge)) s.waits.shift();
  if (s.hungry && s.waits.length) { s.hungry = false; const [, b] = s.waits.shift(), r = s.pc.byobRequest; if (b.length) s.pc.enqueue(b); else { if (r) r.respond(0); s.hungry = true; } }
};
const end = (s, said, e = oops(CLOSED)) => {
  s.state = 2;
  for (const st of s.streams.values()) { if (st.r && st.r.c) { st.r.c.error(e); if (st.r.done) st.r.done(); } if (st.w) { st.w.c.error(e); if (st.w.done) st.w.done[1](e); } }
  for (const w of s.asked.values()) w.no(e); s.streams.clear(); s.asked.clear(); s.waits = [];
  if (!s.deaf) s.pc.error(e); s.outlets.clear();
  for (const c of [s.ones, s.twos]) try { if (said) c.close(); else c.error(e); } catch {}
  if (said) s.closed.ok(said); else { s.ready.no(e); s.closed.no(e); }
};
$.wayEvent = (id, kind, n, a, b, c) => {
  const s = ALL.get(id); if (!s) return; const over = kind === 'closed' || kind === 'failed'; if (over) ALL.delete(id); if (s.state > 1) return;
  const st = s.streams.get(n), asked = s.asked.get(n);
  if (kind === 'ready') { s.state = 1; s.wasOpen = true; s.most = n; s.protocol = a; s.responseHeaders = new Headers(b.filter(h => !/^(sec-webtransport|wt-)/.test(h[0]))); s.ready.ok(); }
  else if (kind === 'opened' || kind === 'exported') { if (asked) { s.asked.delete(n); asked.ok(a); } }
  else if (kind === 'came') { const c = a ? s.twos : s.ones; try { c.enqueue(stream(s, n, a, a, { sendGroup: null, sendOrder: 0 })); } catch { s.go('stop', n, 0); if (a) s.go('reset', n, 0); s.streams.delete(n); } }
  else if (kind === 'data') { if (!st || !st.r) return; const { r } = st, { c, done } = r; r.received += a.byteLength; r.done = null; if (b) { c.close(); if (c.byobRequest) c.byobRequest.respond(0); r.over(); } else c.enqueue(new Uint8Array(a)); if (done) done(); }
  else if (kind === 'reset') { if (!st || !st.r) return; const { r } = st, { done } = r; r.c.error(oops('Received RESET_STREAM.', a, 'stream')); if (done) done(); r.over(); }
  else if (kind === 'stopped') { if (!st || !st.w) return; const { w } = st, e = oops('Received STOP_SENDING.', a, 'stream'); w.c.error(e); if (w.done) w.done[1](e); w.over(); }
  else if (kind === 'wrote') { if (st && st.w && st.w.done) { const [ok] = st.w.done; st.w.done = null; ok(); } }
  else if (kind === 'packet') { if (!s.deaf) { s.waits.push([performance.now(), new Uint8Array(a)]); feed(s); } }
  else if (kind === 'draining') s.draining.ok();
  else if (kind === 'closed') end(s, { closeCode: n, reason: a });
  else { if (!s.state) $.log('error', `Failed to establish a connection to ${s.url}: ${a}.`); end(s, null, oops(s.state ? 'Connection lost.' : 'Opening handshake failed.')); }
};
const all = { WebTransport, WebTransportBidirectionalStream, WebTransportDatagramDuplexStream, WebTransportDatagramsWritable, WebTransportError, WebTransportReceiveStream, WebTransportSendGroup, WebTransportSendStream };
for (const k in all) tagged(all[k]); return all;
}
