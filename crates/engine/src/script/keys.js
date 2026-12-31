// Keys for locked films (Encrypted Media Extensions). Only the way that every
// browser knows is built in: the page itself has the keys ("Clear Key"). Films
// are opened in `media/locks.rs`.
({ $, S, hidden, tagged, illegal, need, view, trust, dispatch, handlers, fields, mediaOf, eventClass, quiet }) => {
const SYSTEM = 'org.w3.clearkey', KINDS = ['webm', 'cenc', 'keyids'], COMMON = '1077efecc0b24d02ace33c1e52e2fb4b', no = (m, name = 'NotSupportedError') => new DOMException(m, name);
const hex = b => { let t = ''; for (const n of b) t += n.toString(16).padStart(2, '0'); return t; };
const write = b => btoa(String.fromCharCode(...b)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
const read = t => { if (typeof t !== 'string' || !/^[\w-]+$/.test(t) || t.length % 4 === 1) return null; const b = atob(t.replace(/-/g, '+').replace(/_/g, '/')); return Uint8Array.from(b, c => c.charCodeAt(0)); };
const bytes = v => { const b = view(v); if (!b) throw new TypeError("The provided value is not of type '(ArrayBuffer or ArrayBufferView)'."); return b.slice(); };
const oneOf = (v, all, type) => { v = String(v); if (!all.includes(v)) throw new TypeError(`The provided value '${v}' is not a valid enum value of type ${type}.`); return v; };
// Errors say where they come from, and all of them come later.
const later = (where, f) => new Promise((ok, bad) => { try { ok(f()); } catch (e) { bad(typeof e.message !== 'string' ? e : e instanceof DOMException ? no(`${where}: ${e.message}`, e.name) : new TypeError(`${where}: ${e.message}`)); } });

const MediaEncryptedEvent = class extends Event {
  constructor(type, o = {}) {
    super(type, o); const { initDataType = '', initData = null } = o || {}; if (initData !== null && !(initData instanceof ArrayBuffer)) throw new TypeError("Failed to construct 'MediaEncryptedEvent': Failed to read the 'initData' property from 'MediaEncryptedEventInit': Failed to convert value to 'ArrayBuffer'.");
    Object.assign(this[S], { initDataType: String(initDataType), initData });
  }
};
const MediaKeyMessageEvent = class extends Event {
  constructor(type, o) {
    const to = "Failed to construct 'MediaKeyMessageEvent': "; if (arguments.length < 2) throw new TypeError(`${to}2 arguments required, but only ${arguments.length} present.`);
    super(type, o); const { messageType, message } = o || {}; try { if (messageType === undefined) throw new TypeError('Required member is undefined.'); oneOf(messageType, ['license-request', 'license-renewal', 'license-release', 'individualization-request'], 'MediaKeyMessageType'); } catch (e) { throw new TypeError(`${to}Failed to read the 'messageType' property from 'MediaKeyMessageEventInit': ${e.message}`); }
    if (!(message instanceof ArrayBuffer)) throw new TypeError(`${to}Failed to read the 'message' property from 'MediaKeyMessageEventInit': Failed to convert value to 'ArrayBuffer'.`);
    Object.assign(this[S], { messageType: String(messageType), message });
  }
};
Object.defineProperty(MediaEncryptedEvent, 'name', { value: 'MediaEncryptedEvent' }); Object.defineProperty(MediaKeyMessageEvent, 'name', { value: 'MediaKeyMessageEvent' });
fields(MediaEncryptedEvent, 'initDataType initData'); fields(MediaKeyMessageEvent, 'messageType message');

class MediaKeyStatusMap {
  constructor(k = undefined, v) { if (k !== S) illegal(new.target); hidden(this, S, v); }
  get size() { return this[S].size; }
  has(id) { return this[S].has(hex(bytes(id))); }
  get(id) { const k = this[S].get(hex(bytes(id))); return k && k[1]; }
  *entries() { for (const [id, status] of [...this[S].values()]) yield [id.slice().buffer, status]; }
  *keys() { for (const [k] of this.entries()) yield k; }
  *values() { for (const [, v] of this.entries()) yield v; }
  forEach(f, that = undefined) { for (const [k, v] of this.entries()) Reflect.apply(f, that, [v, k, this]); }
}
hidden(MediaKeyStatusMap.prototype, Symbol.iterator, MediaKeyStatusMap.prototype.entries);

// What a note of a film says about its keys.
const asked = (type, b) => {
  if (type === 'webm') { if (b.length > 512) throw new TypeError('Initialization data for WebM is incorrect.'); return [b]; }
  if (type === 'keyids') {
    let o; const text = new TextDecoder().decode(b); try { o = JSON.parse(text); } catch { throw new TypeError(`Not valid JSON: ${text}`); }
    if (!o || !Array.isArray(o.kids)) throw new TypeError("Missing 'kids' parameter or not a list");
    return o.kids.map((k, i) => { const id = read(k); if (!id || id.length > 512) throw new TypeError(`'kids'[${i}] is not valid base64url encoded. Value: ${k}`); return id; });
  }
  const d = new DataView(b.buffer), wrong = () => { throw new TypeError('Initialization data for CENC is incorrect.'); }; let at = 0;
  while (at < b.length) {
    if (b.length - at < 32) wrong(); const size = d.getUint32(at), end = at + size; if (size < 32 || end > b.length || d.getUint32(at + 4) !== 0x70737368) wrong();
    if (hex(b.subarray(at + 12, at + 28)) === COMMON && b[at + 8] === 1) { const n = d.getUint32(at + 28); if (n * 16 > size - 32) wrong(); return Array.from({ length: n }, (_, i) => b.slice(at + 32 + i * 16, at + 48 + i * 16)); }
    at = end;
  }
  throw no('No supported PSSH box found.');
};
const given = b => {
  const wrong = () => { throw new TypeError('Invalid response.'); }; let o; try { o = JSON.parse(new TextDecoder().decode(b)); } catch { wrong(); } if (!o || !Array.isArray(o.keys)) wrong();
  const all = []; for (const k of o.keys) { if (!k || k.kty !== 'oct') continue; const id = read(k.kid), key = read(k.k); if (!id || !key) wrong(); if (key.length !== 16) throw new TypeError('Invalid key length.'); all.push([id, key]); }
  if (!all.length) wrong(); return all;
};

let count = 0;
class MediaKeySession extends EventTarget {
  constructor(k = undefined, owner) { if (k !== S) illegal(new.target); super(); const s = { owner, state: 0, sessionId: '', expiration: NaN, keys: new Map(), statuses: new Map() }; s.keyStatuses = new MediaKeyStatusMap(S, s.statuses); s.closed = quiet(new Promise(ok => { s.over = ok; })); hidden(this, S, s); }
  generateRequest(type, data) {
    const s = this[S]; return later("Failed to execute 'generateRequest' on 'MediaKeySession'", () => {
      need(arguments, 2); if (s.state === 2) throw no('The session is already closed.', 'InvalidStateError'); if (s.state) throw no('The session is already initialized.', 'InvalidStateError');
      type = String(type); const b = bytes(data); if (!type) throw new TypeError('The initDataType parameter is empty.'); if (!b.length) throw new TypeError('The initData parameter is empty.'); if (!KINDS.includes(type)) throw no(`The initialization data type '${type}' is not supported.`);
      s.state = 1; const kids = asked(type, b).map(write); s.sessionId = (++count).toString(16).toUpperCase().padStart(32, '0');
      const message = new TextEncoder().encode(JSON.stringify({ kids, type: 'temporary' })).buffer; $.task(() => dispatch(this, trust(new MediaKeyMessageEvent('message', { messageType: 'license-request', message })), true));
    });
  }
  load() { const s = this[S]; return later("Failed to execute 'load' on 'MediaKeySession'", () => { need(arguments, 1); if (s.state === 2) throw no('The session is already closed.', 'InvalidStateError'); if (s.state) throw no('The session is already initialized.', 'InvalidStateError'); throw new TypeError('The session type is not persistent.'); }); }
  update(data) {
    const s = this[S]; return later("Failed to execute 'update' on 'MediaKeySession'", () => { need(arguments, 1); ready(s); const b = bytes(data); if (!b.length) throw new TypeError('The response parameter is empty.'); return given(b); }).then(all => {
      for (const [id, key] of all) { const n = hex(id); s.keys.set(n, [id, key]); s.statuses.set(n, [id, 'usable']); }
      changed(this);
    });
  }
  close() { const s = this[S]; return later("Failed to execute 'close' on 'MediaKeySession'", () => { if (s.state === 2) return; ready(s); s.state = 2; s.owner[S].sessions.delete(s); s.keys.clear(); s.statuses.clear(); changed(this); s.over('closed-by-application'); }); }
  remove() { const s = this[S]; return later("Failed to execute 'remove' on 'MediaKeySession'", () => { ready(s); s.keys.clear(); for (const k of s.statuses.values()) k[1] = 'released'; changed(this); }); }
}
fields(MediaKeySession, 'sessionId expiration closed keyStatuses'); handlers(MediaKeySession.prototype, 'keystatuseschange message');
const ready = s => { if (s.state === 2) throw no('The session is already closed.', 'InvalidStateError'); if (!s.state) throw no('The session is not callable.', 'InvalidStateError'); };
const changed = session => { const { owner } = session[S]; if (owner[S].e) hand(owner[S].e, owner); $.task(() => dispatch(session, trust(new Event('keystatuseschange')), true)); };
// Gives a film all keys that there are now.
const hand = (e, keys) => { const all = []; if (keys) for (const s of keys[S].sessions) for (const [id, key] of s.keys.values()) all.push(id, key); $.filmKeys(e, all); };

class MediaKeys {
  constructor(k = undefined) { if (k !== S) illegal(new.target); hidden(this, S, { e: null, sessions: new Set() }); }
  createSession(type = 'temporary') {
    const to = "Failed to execute 'createSession' on 'MediaKeys': "; try { oneOf(type, ['temporary', 'persistent-license'], 'MediaKeySessionType'); } catch (e) { throw new TypeError(to + e.message); } if (String(type) !== 'temporary') throw no(`${to}Unsupported session type.`);
    const s = new MediaKeySession(S, this); this[S].sessions.add(s[S]); return s;
  }
  setServerCertificate(b) { void this[S].e; return later("Failed to execute 'setServerCertificate' on 'MediaKeys'", () => { need(arguments, 1); if (!bytes(b).length) throw new TypeError('The serverCertificate parameter is empty.'); return false; }); }
  // These keys do not care about the screen.
  getStatusForPolicy(o = {}) { void this[S].e; return later("Failed to execute 'getStatusForPolicy' on 'MediaKeys'", () => { const { minHdcpVersion: v } = o || {}; if (v !== undefined && !/^(1\.[0-4]|2\.[0-3])?$/.test(String(v))) throw new TypeError('Invalid HDCP version'); return 'usable'; }); }
}
class MediaKeySystemAccess {
  constructor(k = undefined, v) { if (k !== S) illegal(new.target); hidden(this, S, v); }
  getConfiguration() { return structuredClone(this[S].found); }
  createMediaKeys() { void this[S].found; return Promise.resolve(new MediaKeys(S)); }
}
fields(MediaKeySystemAccess, 'keySystem');

// The part of a wish that can be had, or nothing.
const granted = c => {
  if (c === null || typeof c !== 'object') throw new TypeError("The provided value is not of type 'MediaKeySystemConfiguration'.");
  const { audioCapabilities = [], distinctiveIdentifier = 'optional', initDataTypes = [], label = '', persistentState = 'optional', sessionTypes = ['temporary'], videoCapabilities = [] } = c;
  for (const v of [distinctiveIdentifier, persistentState]) oneOf(v, ['required', 'optional', 'not-allowed'], 'MediaKeysRequirement');
  const known = [...initDataTypes].map(String).filter(t => KINDS.includes(t)), types = [...sessionTypes].map(String); let bad = [...initDataTypes].length && !known.length || distinctiveIdentifier === 'required' || persistentState === 'required' || types.some(t => t !== 'temporary');
  const can = (all, kind) => { all = [...all]; const good = []; for (const { contentType = '', encryptionScheme = null, robustness = '' } of all) { const t = String(contentType); if (!t) bad = true; else if (new RegExp(`^\\s*${kind}/`, 'i').test(t) && MediaSource.isTypeSupported(t) && !String(robustness) && (encryptionScheme === null || ['cenc', 'cbcs', 'cbcs-1-9'].includes(encryptionScheme))) good.push({ contentType: t, encryptionScheme, robustness: '' }); } if (all.length && !good.length) bad = true; return good; };
  const audio = can(audioCapabilities, 'audio'), video = can(videoCapabilities, 'video'); if (bad || !audio.length && !video.length) return null;
  return { audioCapabilities: audio, distinctiveIdentifier: 'not-allowed', initDataTypes: known, label: String(label), persistentState: 'not-allowed', sessionTypes: types, videoCapabilities: video };
};
const access = (args, keySystem, wishes) => {
  const to = "Failed to execute 'requestMediaKeySystemAccess' on 'Navigator'"; return later(to, () => {
    need(args, 2); keySystem = String(keySystem); if (wishes === null || typeof wishes !== 'object' || !wishes[Symbol.iterator]) throw new TypeError('The provided value cannot be converted to a sequence.'); wishes = [...wishes];
    if (!keySystem) throw new TypeError('The keySystem parameter is empty.'); if (!wishes.length) throw new TypeError('The supportedConfigurations parameter is empty.');
    let found = null; for (const w of wishes) { const g = granted(w); found = found || g; } return keySystem === SYSTEM ? found : null;
  }).then(found => { if (!found) throw no('Unsupported keySystem or supportedConfigurations.'); return new MediaKeySystemAccess(S, { keySystem, found }); });
};
const give = (e, keys) => {
  const m = mediaOf(e); if (keys !== null && !(keys instanceof MediaKeys)) return Promise.reject(new TypeError("Failed to execute 'setMediaKeys' on 'HTMLMediaElement': parameter 1 is not of type 'MediaKeys'."));
  if (keys === (m.keys || null)) return Promise.resolve(); if (keys && keys[S].e) return Promise.reject(no('The MediaKeys object is already in use by another media element.', 'QuotaExceededError'));
  if (m.keys) m.keys[S].e = null; m.keys = keys; if (keys) keys[S].e = e; hand(e, keys); return Promise.resolve();
};
const all = { MediaKeys, MediaKeySession, MediaKeyStatusMap, MediaKeySystemAccess, MediaKeyMessageEvent, MediaEncryptedEvent };
for (const k in all) tagged(all[k]); return { ...all, access, give, hand };
}
