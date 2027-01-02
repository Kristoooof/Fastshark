// The browser side of JavaScript, as far as it needs no speed: classes, events,
// requests. It runs once in every page, before anything of the page itself.
// `$` holds the functions written in Rust; pages never see it.
(function ($) {
'use strict';
const window = globalThis;
const { document: doc } = $;
if ($.worker) $.before = new Set(Object.getOwnPropertyNames(window));
const LISTENERS = $.shared('listeners'), HANDLERS = $.shared('handlers'), CACHE = $.shared('cache');
const called = (f, name) => f && Object.defineProperty(f, 'name', { value: name, configurable: true });
const hidden = (o, name, value) => Object.defineProperty(o, name, { value, writable: true, configurable: true });
const define = (name, value) => { if (typeof value === 'function' && value.name === '') called(value, name); return hidden(window, name, value); };
const expose = (...classes) => classes.forEach(c => define(c.name, c));
const getters = (proto, all) => { for (const k in all) Object.defineProperty(proto, k, { get: called($.isArrow(all[k]) ? function () { return all[k](); } : all[k], 'get ' + k), configurable: true, enumerable: true }); };
const accessor = (proto, name, get, set) => Object.defineProperty(proto, name, { get: called(get, 'get ' + name), set: called(set, 'set ' + name), configurable: true, enumerable: true });
const cached = (o, name, make) => { const c = o[CACHE] || (o[CACHE] = {}); return name in c ? c[name] : (c[name] = make()); };
const tagged = (c, name = c.name) => Object.defineProperty(c.prototype, Symbol.toStringTag, { value: name, configurable: true });
const constants = (c, all) => { for (const k in all) { const d = { value: all[k], enumerable: true }; Object.defineProperty(c, k, d); Object.defineProperty(c.prototype, k, d); } };
// Reading these gives a value of ours, but pages may put another one there.
const replaceable = (name, get) => Object.defineProperty(window, name, { get: called(get, 'get ' + name), set: v => { Object.defineProperty(window, name, { value: v, writable: true, configurable: true, enumerable: true }); }, configurable: true, enumerable: true });
const illegal = c => { throw new TypeError(c ? `Failed to construct '${c.name}': Illegal constructor` : 'Illegal constructor'); };

class DOMException extends Error {
  #name; #message;
  constructor(message = '', name = 'Error') { super(message); delete this.message; this.#message = String(message); this.#name = name; }
  get message() { return this.#message; }
  get name() { return this.#name; }
  get code() { return { IndexSizeError: 1, HierarchyRequestError: 3, WrongDocumentError: 4, InvalidCharacterError: 5, NoModificationAllowedError: 7, NotFoundError: 8, InUseAttributeError: 10, InvalidModificationError: 13, TypeMismatchError: 17, URLMismatchError: 21, InvalidNodeTypeError: 24, NotSupportedError: 9, InvalidStateError: 11, SyntaxError: 12, NamespaceError: 14, InvalidAccessError: 15, SecurityError: 18, NetworkError: 19, AbortError: 20, QuotaExceededError: 22, TimeoutError: 23, DataCloneError: 25 }[this.#name] || 0; }
}
$.exception = (name, message) => new DOMException(message, name);
constants(DOMException, { INDEX_SIZE_ERR: 1, DOMSTRING_SIZE_ERR: 2, HIERARCHY_REQUEST_ERR: 3, WRONG_DOCUMENT_ERR: 4, INVALID_CHARACTER_ERR: 5, NO_DATA_ALLOWED_ERR: 6, NO_MODIFICATION_ALLOWED_ERR: 7, NOT_FOUND_ERR: 8, NOT_SUPPORTED_ERR: 9, INUSE_ATTRIBUTE_ERR: 10, INVALID_STATE_ERR: 11, SYNTAX_ERR: 12, INVALID_MODIFICATION_ERR: 13, NAMESPACE_ERR: 14, INVALID_ACCESS_ERR: 15, VALIDATION_ERR: 16, TYPE_MISMATCH_ERR: 17, SECURITY_ERR: 18, NETWORK_ERR: 19, ABORT_ERR: 20, URL_MISMATCH_ERR: 21, QUOTA_EXCEEDED_ERR: 22, TIMEOUT_ERR: 23, INVALID_NODE_TYPE_ERR: 24, DATA_CLONE_ERR: 25 });

// ---- Events ----

const S = $.shared('state');
const TRUSTED = { get: Object.getOwnPropertyDescriptor({ get isTrusted() { return this[S].trusted; } }, 'isTrusted').get, enumerable: true };
class Event {
  constructor(type, init = undefined) {
    Object.defineProperty(this, 'isTrusted', TRUSTED);
    if (arguments.length === 0) throw new TypeError("Failed to construct 'Event': 1 argument required, but only 0 present.");
    this[S] = { type: String(type), bubbles: !!(init && init.bubbles), cancelable: !!(init && init.cancelable), composed: !!(init && init.composed), timeStamp: $.now(), target: null, current: null, phase: 0, stop: false, now: false, prevented: false, passive: false, path: null, inline: false, trusted: false, busy: false };
  }
  get returnValue() { return !this[S].prevented; }
  set returnValue(v) { if (!v) this.preventDefault(); }
  get cancelBubble() { return this[S].stop; }
  set cancelBubble(v) { if (v) this[S].stop = true; }
  stopPropagation() { this[S].stop = true; }
  stopImmediatePropagation() { this[S].stop = this[S].now = true; }
  preventDefault() { if (this.cancelable && !this[S].passive) this[S].prevented = true; }
  composedPath() { const p = this[S].path; return p ? p.slice() : []; }
  initEvent(type, bubbles = undefined, cancelable) { const s = this[S]; if (s.busy) return; s.type = String(type); s.bubbles = !!bubbles; s.cancelable = !!cancelable; }
}
$.fields(Event.prototype, S, 'type bubbles cancelable composed timeStamp target srcElement:target currentTarget:current eventPhase:phase defaultPrevented:prevented');
constants(Event, { NONE: 0, CAPTURING_PHASE: 1, AT_TARGET: 2, BUBBLING_PHASE: 3 });

// Classes of things that only the browser makes, with some fields to read.
const sealed = (name, fields, Base) => {
  const c = Base ? class extends Base {} : class { constructor(k = undefined, v) { if (k !== S) illegal(new.target); hidden(this, S, v); } };
  Object.defineProperty(c, 'name', { value: name });
  $.fields(c.prototype, S, fields);
  tagged(c, name); define(name, c);
  return c;
};
// Fields that objects keep to themselves, shown by their class: some only to
// read, others also to write.
const fields = (c, names, writable = '', to = v => v) => {
  $.fields(c.prototype, S, names);
  $.fields(c.prototype, S, writable);
  for (const k of writable.split(' ')) if (k) accessor(c.prototype, k, Object.getOwnPropertyDescriptor(c.prototype, k).get, function (v) { this[S][k] = to(v); });
};
// Lists are arrays with a length of their own, but the class has to say so.
const counted = (...classes) => { for (const c of classes) getters(c.prototype, { length() { if (!Object.hasOwn(this, 'length')) throw new TypeError('Illegal invocation'); return this.length; } }); };
// What a class of its own would have, for one that is there.
const mixInto = (c, from) => { const all = Object.getOwnPropertyDescriptors(from.prototype); delete all.constructor; for (const k in all) all[k].enumerable = true; Object.defineProperties(c.prototype, all); };
// The same members, as if they were written down for this class.
const alike = (c, from, names) => { for (const k of names.split(' ')) { let o = from.prototype; while (!Object.hasOwn(o, k)) o = Object.getPrototypeOf(o); Object.defineProperty(c.prototype, k, { ...Object.getOwnPropertyDescriptor(o, k), enumerable: true }); } };
// Lists that only the browser makes, which cannot be changed.
const madeList = name => {
  const c = sealed(name, ''), of = new WeakMap(), p = c.prototype;
  getters(p, { length() { if (!of.has(this)) throw new TypeError('Illegal invocation'); return of.get(this).length; } });
  Object.assign(p, { item(i) { need(arguments, 1); return this[i >>> 0] || null; } }); hidden(p, Symbol.iterator, Array.prototype.values);
  return l => { const o = Object.create(p); l.forEach((v, i) => Object.defineProperty(o, i, { value: v, enumerable: true, configurable: true })); of.set(o, l); return o; };
};
const picked = (o, names) => { const out = {}; for (const k of names.split(' ')) out[k] = o[k]; return out; };

// Event classes that only add some fields.
const eventClass = (name, Base, fields, extra) => {
  const c = { [name]: class extends Base {
    constructor(type, init) {
      super(type, init);
      const s = this[S];
      for (const k in fields) s[k] = init && init[k] !== undefined ? init[k] : fields[k];
    }
  } }[name];
  $.fields(c.prototype, S, Object.keys(fields).join(' '));
  if (extra) Object.defineProperties(c.prototype, Object.getOwnPropertyDescriptors(extra));
  tagged(c, name);
  define(name, c);
  return c;
};
const modifiers = { getModifierState(k) { return !!{ Shift: this.shiftKey, Control: this.ctrlKey, Alt: this.altKey, Meta: this.metaKey }[k]; } };
const keys = { ctrlKey: false, shiftKey: false, altKey: false, metaKey: false };
const CustomEvent = eventClass('CustomEvent', Event, { detail: null }, {
  initCustomEvent(type, bubbles = undefined, cancelable, detail) { this.initEvent(type, bubbles, cancelable); this[S].detail = detail; },
});
const UIEvent = eventClass('UIEvent', Event, { view: null, detail: 0 }, {
  get which() { return 0; },
  initUIEvent(type, bubbles, cancelable, view = null, detail = 0) { this.initEvent(type, bubbles, cancelable); Object.assign(this[S], { view, detail }); },
});
// The oldest of those that tell about typing. Scripts only get it from `createEvent`.
eventClass('TextEvent', UIEvent, { data: '' }, { initTextEvent(type, bubbles = undefined, cancelable, view = null, data = '') { this.initUIEvent(type, bubbles, cancelable, view, 0); this[S].data = String(data); } });
const MouseEvent = eventClass('MouseEvent', UIEvent, { screenX: 0, screenY: 0, clientX: 0, clientY: 0, button: 0, buttons: 0, relatedTarget: null, movementX: 0, movementY: 0, ...keys }, {
  ...modifiers,
  get x() { return this.clientX; }, get y() { return this.clientY; },
  get pageX() { return this.clientX + window.scrollX; }, get pageY() { return this.clientY + window.scrollY; },
  get offsetX() { const t = this.target; return t && t.getBoundingClientRect ? this.clientX - t.getBoundingClientRect().left - t.clientLeft : this.clientX; },
  get offsetY() { const t = this.target; return t && t.getBoundingClientRect ? this.clientY - t.getBoundingClientRect().top - t.clientTop : this.clientY; },
  get layerX() { return this.pageX; }, get layerY() { return this.pageY; },
  get which() { return this.button + 1; },
  initMouseEvent(type, bubbles = undefined, cancelable, view, detail, sx, sy, cx, cy, ctrl, alt, shift, meta, button, related) {
    this.initEvent(type, bubbles, cancelable);
    Object.assign(this[S], { view, detail, screenX: sx, screenY: sy, clientX: cx, clientY: cy, ctrlKey: !!ctrl, altKey: !!alt, shiftKey: !!shift, metaKey: !!meta, button, relatedTarget: related });
  },
});
const PointerEvent = eventClass('PointerEvent', MouseEvent, { pointerId: 0, width: 1, height: 1, pressure: 0, tangentialPressure: 0, tiltX: 0, tiltY: 0, twist: 0, pointerType: '', isPrimary: false, azimuthAngle: 0, altitudeAngle: Math.PI / 2 }, { getCoalescedEvents() { return []; }, getPredictedEvents() { return []; } });
eventClass('WheelEvent', MouseEvent, { deltaX: 0, deltaY: 0, deltaZ: 0, deltaMode: 0 }, { get wheelDelta() { return -this.deltaY; }, get wheelDeltaY() { return -this.deltaY; }, get wheelDeltaX() { return -this.deltaX; } });
eventClass('DragEvent', MouseEvent, { dataTransfer: null });
const KEY_CODES = { Backspace: 8, Tab: 9, Enter: 13, Shift: 16, Control: 17, Alt: 18, Pause: 19, CapsLock: 20, Escape: 27, ' ': 32, PageUp: 33, PageDown: 34, End: 35, Home: 36, ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40, Insert: 45, Delete: 46, Meta: 91, ';': 186, '=': 187, ',': 188, '-': 189, '.': 190, '/': 191 };
eventClass('KeyboardEvent', UIEvent, { key: '', code: '', location: 0, repeat: false, isComposing: false, ...keys }, {
  ...modifiers,
  get keyCode() {
    if (this.type === 'keypress') return this.key === 'Enter' ? 13 : this.key.codePointAt(0) || 0;
    const c = /^(?:Key|Digit)(.)$/.exec(this.code), f = /^F(\d+)$/.exec(this.key);
    return KEY_CODES[this.key] || (c ? c[1].charCodeAt(0) : f ? 111 + +f[1] : this.key.length === 1 ? this.key.toUpperCase().charCodeAt(0) : 0);
  },
  initKeyboardEvent(type, bubbles, cancelable, view = null, key = '', location = 0, ctrl, alt, shift, meta) {
    this.initUIEvent(type, bubbles, cancelable, view, 0);
    Object.assign(this[S], { key, location, ctrlKey: !!ctrl, altKey: !!alt, shiftKey: !!shift, metaKey: !!meta });
  },
  get charCode() { return this.type === 'keypress' ? this.keyCode : 0; },
  get which() { return this.keyCode; },
});
constants(window.KeyboardEvent, { DOM_KEY_LOCATION_STANDARD: 0, DOM_KEY_LOCATION_LEFT: 1, DOM_KEY_LOCATION_RIGHT: 2, DOM_KEY_LOCATION_NUMPAD: 3 });
eventClass('FocusEvent', UIEvent, { relatedTarget: null });
eventClass('InputEvent', UIEvent, { data: null, inputType: '', isComposing: false, dataTransfer: null }, { getTargetRanges() { return this[S].ranges || []; } });
eventClass('CompositionEvent', UIEvent, { data: '' }, { initCompositionEvent(type, bubbles = undefined, cancelable, view = null, data = '') { this.initUIEvent(type, bubbles, cancelable, view, 0); this[S].data = String(data); } });
eventClass('TouchEvent', UIEvent, { touches: [], targetTouches: [], changedTouches: [], ...keys });
eventClass('ClipboardEvent', Event, { clipboardData: null });
eventClass('SubmitEvent', Event, { submitter: null });
eventClass('FormDataEvent', Event, { formData: null });
eventClass('HashChangeEvent', Event, { oldURL: '', newURL: '' });
eventClass('PopStateEvent', Event, { state: null, hasUAVisualTransition: false });
eventClass('PageTransitionEvent', Event, { persisted: false });
eventClass('PageRevealEvent', Event, { viewTransition: null });
eventClass('PageSwapEvent', Event, { activation: null, viewTransition: null });
eventClass('BeforeUnloadEvent', Event, {});
// Any other event would be stopped by an empty text.
Object.defineProperty(BeforeUnloadEvent.prototype, 'returnValue', { get() { return this[S].text || ''; }, set(v) { this[S].text = String(v); }, enumerable: true, configurable: true });
eventClass('ProgressEvent', Event, { lengthComputable: false, loaded: 0, total: 0 });
eventClass('MessageEvent', Event, { data: null, origin: '', lastEventId: '', source: null, ports: [] }, { initMessageEvent(type, bubbles = undefined, cancelable, data = null, origin = '', lastEventId = '', source = null, ports = []) { this.initEvent(type, bubbles, cancelable); Object.assign(this[S], { data, origin: String(origin), lastEventId: String(lastEventId), source, ports: Object.freeze([...ports]) }); } });
eventClass('ErrorEvent', Event, { message: '', filename: '', lineno: 0, colno: 0, error: null });
eventClass('PromiseRejectionEvent', Event, { promise: null, reason: undefined });
eventClass('StorageEvent', Event, { key: null, oldValue: null, newValue: null, url: '', storageArea: null }, { initStorageEvent(type, bubbles = undefined, cancelable, key = null, oldValue = null, newValue = null, url = '', storageArea = null) { this.initEvent(type, bubbles, cancelable); Object.assign(this[S], { key, oldValue, newValue, url: String(url), storageArea }); } });
eventClass('AnimationEvent', Event, { animationName: '', elapsedTime: 0, pseudoElement: '', animation: null });
eventClass('TransitionEvent', Event, { propertyName: '', elapsedTime: 0, pseudoElement: '', animation: null });
eventClass('AnimationPlaybackEvent', Event, { currentTime: null, timelineTime: null });
eventClass('MediaQueryListEvent', Event, { media: '', matches: false });
eventClass('ToggleEvent', Event, { oldState: '', newState: '', source: null });
eventClass('CloseEvent', Event, { wasClean: false, code: 0, reason: '' });
eventClass('ContentVisibilityAutoStateChangeEvent', Event, { skipped: false });
eventClass('SecurityPolicyViolationEvent', Event, { documentURI: '', referrer: '', blockedURI: '', violatedDirective: '', effectiveDirective: '', originalPolicy: '', sourceFile: '', sample: '', disposition: 'enforce', statusCode: 0, lineNumber: 0, columnNumber: 0 });
eventClass('DeviceOrientationEvent', Event, { alpha: null, beta: null, gamma: null, absolute: false });
eventClass('DeviceMotionEvent', Event, { acceleration: null, accelerationIncludingGravity: null, rotationRate: null, interval: 0 });

// The window is on the way of nearly every event.
hidden(window, LISTENERS, {});
hidden(window, HANDLERS, null);
class EventTarget {
  addEventListener(type, callback, options = undefined) {
    if (this && this[LEADERS] && !this.aborted) strong.set(this, true);
    if (callback === null || callback === undefined) return;
    const t = this || window, o = Object(options) === options ? options : { capture: options }, capture = !!o.capture;
    if (o.signal && o.signal.aborted) return;
    type = String(type);
    const all = t[LISTENERS] || (hidden(t, LISTENERS, {}), t[LISTENERS]);
    const list = all[type] || (all[type] = []);
    if (list.some(l => l.callback === callback && l.capture === capture)) return;
    const entry = { callback, capture, once: !!o.once, passive: !!o.passive, removed: false, n: ++added };
    all[type] = [...list, entry]; // whoever goes through the old list is not disturbed
    listens(type);
    if (o.signal) o.signal.addEventListener('abort', () => t.removeEventListener(type, callback, capture), { once: true });
  }
  removeEventListener(type, callback, options = undefined) {
    const t = this || window, list = t[LISTENERS] && t[LISTENERS][type];
    const capture = !!(Object(options) === options ? options.capture : options);
    const l = list && list.find(l => l.callback === callback && l.capture === capture);
    if (l) { l.removed = true; t[LISTENERS][type] = list.filter(x => x !== l); }
  }
  dispatchEvent(e) {
    if (!(e && typeof e === 'object' && e[S] && 'phase' in e[S])) throw new TypeError("Failed to execute 'dispatchEvent' on 'EventTarget': parameter 1 is not of type 'Event'.");
    if (e[S].busy) throw new DOMException('The event is already being dispatched.', 'InvalidStateError');
    e[S].trusted = false;
    return dispatch(this || window, e);
  }
}

const report = error => {
  const message = 'Uncaught ' + (error instanceof Error ? `${error.name}: ${error.message}` : String(error));
  const e = new ErrorEvent('error', { message, error, cancelable: true, filename: '', lineno: 0, colno: 0 });
  const place = error instanceof Error && /\n\s+at (?:.*\()?(.*?):(\d+):(\d+)\)?/.exec(error.stack || '');
  if (place) [e[S].filename, e[S].lineno, e[S].colno] = [place[1], +place[2], +place[3]];
  if (dispatch(window, e)) { if ($.worker) return $.toParent([$.pack([message, e.filename, e.lineno, e.colno]), []], true); $.log('error', error instanceof Error ? 'Uncaught ' + (error.stack || message) : message); }
};

// Who does not know the name of an event may know the one that it had before.
const FORMER = { animationstart: 'webkitAnimationStart', animationiteration: 'webkitAnimationIteration', animationend: 'webkitAnimationEnd', transitionend: 'webkitTransitionEnd', wheel: 'mousewheel' }, former = new Set();
const listens = type => { $.listens(type); for (const k in FORMER) if (FORMER[k].toLowerCase() === type.toLowerCase()) { former.add(k); $.listens(k); } };
const byFormer = (path, e, type, state) => {
  const name = FORMER[type], knows = t => t[LISTENERS] && t[LISTENERS][type] && t[LISTENERS][type].length || handlerOf(t, type);
  state.type = name;
  for (let i = 0; i < path.length && !state.stop && (e.bubbles || !i); i++) if (!knows(path[i])) for (const capture of [true, false]) { state.phase = i ? 3 : 2; if (!state.stop) invoke(path[i], e, name, state, capture, true); }
  state.type = type;
};
// Whoever was registered first is called first.
let added = 0;
// Counts what listeners threw.
let troubles = 0;
const invoke = (t, e, type, state, capture, trusted) => {
  const all = t[LISTENERS], list = all && all[type];
  const inline = !capture && (state.inline || t[HANDLERS]) ? handlerOf(t, type) : null;
  if (!list && !inline) return;
  state.current = t;
  let waits = !!inline;
  const named = () => {
    waits = false;
    try {
      const r = e.type === 'error' && t === window ? inline.call(t, e.message, e.filename, e.lineno, e.colno, e.error) : typeof inline === 'function' ? inline.call(t, e) : undefined;
      if (e.type === 'error' && t === window ? r === true : r === false) e.preventDefault();
      if (e.type === 'beforeunload' && r !== undefined && r !== null) e.preventDefault();
    } catch (x) { troubles++; if (e.type !== 'error') report(x); }
    if (trusted) $.jobs();
  };
  const at = inline && t[HANDLERS] && t[HANDLERS][type] || 0;
  if (list) for (const l of list) {
    if (l.capture !== capture || l.removed) continue;
    if (waits && l.n > at) { state.passive = false; named(); if (state.now) return; if (l.removed) continue; }
    if (l.once) t.removeEventListener(type, l.callback, l.capture);
    state.passive = l.passive;
    try {
      if (typeof l.callback === 'function') l.callback.call(t, e);
      else l.callback.handleEvent(e);
    } catch (x) { troubles++; report(x); }
    if (trusted) $.jobs();
    state.inline = $.isInline(type); // it may have written markup
    if (state.now) break;
  }
  state.passive = false;
  if (waits && !state.now) named();
};

// With shadow trees everybody on the way sees the event come from an element
// of the own tree, never from inside of somebody else's.
const shadyPath = (target, e) => {
  const path = [], root = n => n.getRootNode(), related = $.isNode(e.relatedTarget) ? e.relatedTarget : null;
  const start = root(target);
  let seen = target, other = related;
  const outward = n => { // how `related` looks from here
    for (let r = other; r; r = $.host(root(r))) {
      const top = root(r);
      for (let up = n; up; up = $.host(root(up))) if (root(up) === top) return r;
      if (!$.host(top)) return r;
    }
    return null;
  };
  for (let n = target; n;) {
    const r = related && outward(n);
    if (!(r && r === seen && n !== target)) path.push({ t: n, seen, related: r });
    const host = $.host(n);
    if (host) {
      if (!e.composed && n === start) break;
      if (root(seen) === n) seen = host;
      n = host;
    } else n = $.slotOf(n) || n.parentNode;
  }
  const last = path[path.length - 1];
  if (last && last.t === doc && e.type !== 'load') path.push({ t: window, seen: last.seen, related: last.related });
  return path;
};
const shadyDispatch = (target, e, trusted) => {
  const state = e[S], type = e.type, path = shadyPath(target, e), own = e.relatedTarget;
  state.inline = $.isInline(type);
  state.path = path.map(p => p.t);
  state.busy = true;
  const go = (p, capture) => { state.target = p.seen; if (own) state.relatedTarget = p.related; state.phase = p.t === p.seen ? 2 : capture ? 1 : 3; invoke(p.t, e, type, state, capture, trusted); };
  for (let i = path.length - 1; i >= 0 && !state.stop; i--) go(path[i], true);
  for (let i = 0; i < path.length && !state.stop; i++) if (e.bubbles || path[i].t === path[i].seen) go(path[i], false);
  if (trusted && former.has(type)) byFormer(path.map(p => p.t), e, type, state);
  if (path.length) { state.target = path[path.length - 1].seen; if (own) state.relatedTarget = path[path.length - 1].related; }
  state.phase = 0;
  state.current = state.path = null;
  state.busy = state.stop = state.now = false;
  return !state.prevented;
};

// `way` is where an event goes that is not about nodes.
const dispatch = (target, e, trusted, way) => {
  const isNode = $.isNode(target);
  if (isNode && $.hasShadows()) return shadyDispatch(target, e, trusted);
  const state = e[S], type = e.type, path = way || (isNode ? $.pathOf(target, type !== 'load') : [target]);
  state.target = target;
  state.path = path;
  state.inline = $.isInline(type);
  state.busy = true;
  // Most of those on the way do not listen. Whoever runs may change that.
  for (let i = path.length - 1; i > 0 && !state.stop; i--) {
    const t = path[i], all = t[LISTENERS];
    if (all && all[type]) { state.phase = 1; invoke(t, e, type, state, true, trusted); }
  }
  state.phase = 2;
  if (!state.stop) invoke(target, e, type, state, true, trusted);
  if (!state.stop) invoke(target, e, type, state, false, trusted);
  if (e.bubbles) for (let i = 1; i < path.length && !state.stop; i++) {
    const t = path[i], all = t[LISTENERS];
    if (all && all[type] || state.inline || t[HANDLERS]) { state.phase = 3; invoke(t, e, type, state, false, trusted); }
  }
  if (trusted && former.has(type)) byFormer(path, e, type, state);
  state.phase = 0;
  state.current = state.path = null;
  state.busy = state.stop = state.now = false;
  return !state.prevented;
};

// `onclick` and the like, set by a script or written into the page.
const compiled = (o, name, source) => cached(o, name + '\0' + source, () => {
  if (!$.mayRun(0, source, $.isNode(o) ? o : null)) return null;
  try {
    const args = name === 'onerror' && o === window ? 'event,source,lineno,colno,error' : 'event';
    const f = new Function('form', `with(document)with(form||{})with(this){return function ${name}(${args}){${source}\n}}`);
    return f.call(o, $.isNode(o) && o.form);
  } catch (x) { report(x); return null; }
});
const handlerOf = (t, type) => {
  type = type.toLowerCase();
  if (/^(begin|end|repeat)event$/.test(type)) type = type.slice(0, -5);
  const own = t[HANDLERS] && t[HANDLERS]['on' + type];
  if (own !== undefined) return own;
  const source = $.inline(t, 'on' + type);
  return source ? compiled(t === doc.body && $.forWindow(type) ? window : t, 'on' + type, source) : null;
};
const handlers = (proto, names) => {
  for (const n of names.split(' ')) {
    const name = 'on' + n;
    accessor(proto, name, function () { return handlerOf(this, n); }, function (f) {
      const all = this[HANDLERS] || (hidden(this, HANDLERS, {}), this[HANDLERS]);
      if (f && !all[name]) all[n] = $.isNode(this) && all[name] === undefined && $.inline(this, name) ? 0 : ++added;
      all[name] = typeof f === 'function' || typeof f === 'object' && f ? f : null;
      listens(n);
    });
  }
};
const GLOBAL_EVENTS = 'mousewheel webkitanimationstart webkitanimationiteration webkitanimationend webkittransitionend abort beforematch beforetoggle command contextlost contextrestored cuechange slotchange animationcancel animationend animationiteration animationstart auxclick beforeinput blur cancel canplay canplaythrough change click close contextmenu copy cut dblclick drag dragend dragenter dragleave dragover dragstart drop durationchange emptied ended error focus formdata gotpointercapture input invalid keydown keypress keyup load loadeddata loadedmetadata loadstart lostpointercapture mousedown mouseenter mouseleave mousemove mouseout mouseover mouseup paste pause play playing pointercancel pointerdown pointerenter pointerleave pointermove pointerout pointerover pointerup progress ratechange reset resize scroll scrollend securitypolicyviolation seeked seeking select selectionchange selectstart stalled submit suspend timeupdate toggle transitioncancel transitionend transitionrun transitionstart volumechange waiting wheel';
expose(DOMException, Event, EventTarget);
tagged(DOMException); tagged(Event); tagged(EventTarget);

const now = () => $.now();
// Times of this page, counted from its beginning.
const PAGE_TIMES = { unloadEventStart: 0, unloadEventEnd: 0, redirectStart: 0, redirectEnd: 0, workerStart: 0, fetchStart: 0.1, domainLookupStart: 0.1, domainLookupEnd: 0.1, connectStart: 0.1, secureConnectionStart: 0, connectEnd: 0.1, requestStart: 0.1, responseStart: 0.2, responseEnd: 0.3, domLoading: 0.3, domInteractive: 0, domContentLoadedEventStart: 0, domContentLoadedEventEnd: 0, domComplete: 0, loadEventStart: 0, loadEventEnd: 0 };
const MEASURES = [], perfWatchers = new Set();
const PerformanceEntry = sealed('PerformanceEntry', 'name entryType startTime duration');
const toldTimes = (...classes) => { for (const c of classes) alike(c, PerformanceEntry, 'toJSON'); };
Object.assign(PerformanceEntry.prototype, { toJSON() { const o = {}; for (const k of ['name', 'entryType', 'startTime', 'duration', ...this[S].more || []]) o[k] = this[k]; return o; } });
class PerformanceMark extends PerformanceEntry {
  constructor(name, o = {}) {
    if (!arguments.length) throw new TypeError("Failed to construct 'PerformanceMark': 1 argument required, but only 0 present.");
    name = String(name);
    if (!$.worker && (name in PAGE_TIMES || name === 'navigationStart')) throw new DOMException(`Failed to construct 'PerformanceMark': '${name}' is part of the PerformanceTiming interface, and cannot be used as a mark name.`, 'SyntaxError');
    const t = o && o.startTime !== undefined ? +o.startTime : now(); if (t < 0) throw new TypeError(`Failed to construct 'PerformanceMark': '${name}' cannot have a negative start time.`);
    super(S, { name, entryType: 'mark', startTime: t, duration: 0, detail: o && o.detail !== undefined && o.detail !== null ? structuredClone(o.detail) : null, more: ['detail'] });
  }
}
const PerformanceMeasure = sealed('PerformanceMeasure', 'detail', PerformanceEntry);
getters(PerformanceMark.prototype, { detail() { return this[S].detail; } }); tagged(PerformanceMark); expose(PerformanceMark);
const PerformancePaintTiming = sealed('PerformancePaintTiming', '', PerformanceEntry);
const LOADING_TIMES = 'initiatorType deliveryType nextHopProtocol workerStart redirectStart redirectEnd fetchStart domainLookupStart domainLookupEnd connectStart connectEnd secureConnectionStart requestStart responseStart firstInterimResponseStart finalResponseHeadersStart responseEnd transferSize encodedBodySize decodedBodySize responseStatus serverTiming';
const PerformanceResourceTiming = sealed('PerformanceResourceTiming', LOADING_TIMES, PerformanceEntry);
const ARRIVAL = 'unloadEventStart unloadEventEnd domInteractive domContentLoadedEventStart domContentLoadedEventEnd domComplete loadEventStart loadEventEnd type redirectCount activationStart';
toldTimes(PerformancePaintTiming, PerformanceResourceTiming);
const PerformanceNavigationTiming = sealed('PerformanceNavigationTiming', ARRIVAL, PerformanceResourceTiming);
getters(PerformanceNavigationTiming.prototype, { name: () => $.address() }); toldTimes(PerformanceNavigationTiming);
const protocolOf = u => u.startsWith('https') ? 'h2' : 'http/1.1';
const NAVIGATION = $.worker ? null : new PerformanceNavigationTiming(S, Object.assign(PAGE_TIMES, { name: '', entryType: 'navigation', startTime: 0, duration: 0, initiatorType: 'navigation', nextHopProtocol: protocolOf($.address()), deliveryType: '', firstInterimResponseStart: 0, finalResponseHeadersStart: 0, transferSize: 0, encodedBodySize: 0, decodedBodySize: 0, responseStatus: 200, serverTiming: [], type: 'navigate', redirectCount: 0, activationStart: 0, more: `${LOADING_TIMES} ${ARRIVAL}`.split(' ') }));
const ordered = l => l.sort((a, b) => a.startTime - b.startTime);
const allEntries = () => { freshLoads(); return ordered([...NAVIGATION ? [NAVIGATION] : [], ...LOADED, ...MEASURES]); };
const searching = {
  getEntriesByType(t) { need(arguments, 1); t = String(t); return this.getEntries().filter(e => e.entryType === t); },
  getEntriesByName(n, t = undefined) { need(arguments, 1); n = String(n); return this.getEntries().filter(e => e.name === n && (t === undefined || e.entryType === t)); },
};
const PerformanceObserverEntryList = sealed('PerformanceObserverEntryList', '');
Object.assign(PerformanceObserverEntryList.prototype, { getEntries() { return ordered([...this[S]]); }, ...searching });
const tellWatcher = o => { if (o.waits || !o.list.length) return; o.waits = true; $.task(() => { o.waits = false; const l = o.list; o.list = []; if (l.length) try { o.f.call(o.self, new PerformanceObserverEntryList(S, l), o.self, { droppedEntriesCount: 0 }); } catch (x) { report(x); } }); };
const measured = e => { for (const o of perfWatchers) if (o.types.has(e.entryType)) { o.list.push(e); tellWatcher(o); } };
const TYPES_SEEN = Object.freeze($.worker ? ['mark', 'measure', 'resource'] : ['event', 'first-input', 'largest-contentful-paint', 'mark', 'measure', 'navigation', 'paint', 'resource']);
// Only observers get these, not `getEntries`.
const QUIET = [], quietly = e => { if (e.entryType !== 'event' || e.duration >= 104 && QUIET.length < 200) QUIET.push(e); for (const o of perfWatchers) if (o.types.has(e.entryType) && (e.entryType !== 'event' || e.duration >= o.least)) { o.list.push(e); tellWatcher(o); } };
// What was loaded for the page. Of other sites only the times can be known.
const LOADED = []; let lastLoad = 0, mostLoads = 250;
const PerformanceServerTiming = sealed('PerformanceServerTiming', 'name duration description'); Object.assign(PerformanceServerTiming.prototype, { toJSON() { return picked(this, 'name duration description'); } });
// What a server says about its own work: `name;dur=1.5;desc="…", name…`.
const serverTimes = text => Object.freeze(text ? (text.match(/(?:"(?:[^"\\]|\\.)*"|[^,"])+/g) || []).map(t => { const [name, ...rest] = (t.match(/(?:"(?:[^"\\]|\\.)*"|[^;"])+/g) || []).map(trimmed), of = {}; for (const r of rest) { const at = r.indexOf('='), k = trimmed(at < 0 ? r : r.slice(0, at)).toLowerCase(), v = at < 0 ? '' : trimmed(r.slice(at + 1)); if (!(k in of)) of[k] = v[0] === '"' ? v.slice(1, -1).replace(/\\(.)/g, '$1') : v; } return new PerformanceServerTiming(S, { name, duration: parseFloat(of.dur) || 0, description: of.desc || '' }); }).filter(t => t.name) : []);
// The same for the inspector, which may know everything.
const SEEN = []; let inspected = false;
const addLoad = (name, initiatorType, start, first, end, status, encoded, decoded, told = '', method = 'GET', head = null) => {
  if (SEEN.length < 250 || inspected && SEEN.length < 5000) SEEN.push([name, initiatorType, start, end, status, encoded, method, inspected && head ? [...head] : null]);
  if (!/^https?:/.test(name)) return; const own = ($.url(name) || [])[1] === ($.url($.address()) || [])[1], times = own ? start : 0;
  const e = new PerformanceResourceTiming(S, {
    name, entryType: 'resource', startTime: start, duration: end - start, initiatorType, nextHopProtocol: own ? protocolOf(name) : '', deliveryType: '', firstInterimResponseStart: 0, finalResponseHeadersStart: times, workerStart: 0, redirectStart: 0, redirectEnd: 0, fetchStart: start, domainLookupStart: times, domainLookupEnd: times, connectStart: times, connectEnd: times,
    secureConnectionStart: own && name.startsWith('https') ? start : 0, requestStart: times, responseStart: own ? first || end : 0, responseEnd: end, transferSize: own && status ? encoded + 300 : 0, encodedBodySize: own ? encoded : 0, decodedBodySize: own ? decoded : 0, responseStatus: own ? status || 200 : 0, serverTiming: own ? serverTimes(told) : [], more: LOADING_TIMES.split(' '),
  });
  if (LOADED.length < mostLoads) LOADED.push(e); measured(e);
};
const freshLoads = () => { const l = $.loads(lastLoad); for (let i = 0; i < l.length; i += 7) { lastLoad = l[i]; addLoad(l[i + 1], l[i + 2], l[i + 3], 0, l[i + 4], l[i + 5], l[i + 6], l[i + 6]); } };
let gathering = false;
const gatherOn = () => { if (gathering) return; gathering = true; setTimeout(() => { gathering = false; if (![...perfWatchers].some(o => o.types.has('resource'))) return; freshLoads(); gatherOn(); }, 500); };
class PerformanceObserver {
  constructor(f) { if (typeof f !== 'function') throw new TypeError("Failed to construct 'PerformanceObserver': parameter 1 is not of type 'Function'."); hidden(this, S, { f, self: this, types: new Set(), list: [], waits: false, least: 104 }); }
  observe(o = {}) {
    const s = this[S], known = t => TYPES_SEEN.includes(t);
    if (o.entryTypes === undefined && o.type === undefined) throw new TypeError("Failed to execute 'observe' on 'PerformanceObserver': An observe() call must include either entryTypes or type arguments.");
    if (o.entryTypes !== undefined) s.types = new Set([...o.entryTypes].filter(known)); else if (known(o.type)) { s.types.add(o.type); if (o.durationThreshold !== undefined) s.least = Math.max(16, +o.durationThreshold || 0); if (o.buffered) { s.list.push(...QUIET.filter(e => e.entryType === o.type && (e.entryType !== 'event' || e.duration >= s.least)), ...allEntries().filter(e => e.entryType === o.type && (e !== NAVIGATION || PAGE_TIMES.loadEventEnd))); tellWatcher(s); } }
    // Otherwise only those that somebody listens to are sent.
    if (s.types.has('event') || s.types.has('first-input')) for (const t of COUNTS.keys()) $.listens(t);
    if (s.types.has('resource')) { if (!o.buffered) freshLoads(); gatherOn(); }
    if (s.types.size) perfWatchers.add(s);
  }
  disconnect() { perfWatchers.delete(this[S]); this[S].list = []; this[S].types.clear(); }
  takeRecords() { const l = this[S].list; this[S].list = []; return l; }
  static get supportedEntryTypes() { return TYPES_SEEN; }
}
// How many events of the user there were.
const COUNTS = new Map('auxclick beforeinput click compositionend compositionstart compositionupdate contextmenu dblclick dragend dragenter dragleave dragover dragstart drop gotpointercapture input keydown keypress keyup lostpointercapture mousedown mouseenter mouseleave mouseout mouseover mouseup pointercancel pointerdown pointerenter pointerleave pointerout pointerover pointerup touchcancel touchend touchstart'.split(' ').map(k => [k, 0]));
const EventCounts = sealed('EventCounts', ''); getters(EventCounts.prototype, { size() { return this[S].size; } });
for (const k of ['get', 'has', 'forEach', 'entries', 'keys', 'values']) EventCounts.prototype[k] = { [k](...a) { if (k === 'get' || k === 'has') return this[S][k](String(a[0])); return k === 'forEach' ? this[S].forEach((v, n) => a[0].call(a[1], v, n, this)) : this[S][k](); } }[k];
hidden(EventCounts.prototype, Symbol.iterator, EventCounts.prototype.entries);
class Performance extends EventTarget {
  constructor(k = undefined) { super(); if (k !== S) illegal(); }
  get timeOrigin() { return $.origin; }
  now() { return now(); }
  get eventCounts() { return cached(this, 'eventCounts', () => new EventCounts(S, COUNTS)); } get interactionCount() { return ['click', 'keydown'].reduce((n, k) => n + COUNTS.get(k), 0); }
  mark(name, o = undefined) { need(arguments, 1); const m = new PerformanceMark(name, o); MEASURES.push(m); if (MEASURES.length > 20000) MEASURES.splice(0, 5000); measured(m); return m; }
  measure(name, from = undefined, to) {
    need(arguments, 1);
    const at = m => {
      if (typeof m === 'number') { if (m < 0) throw new TypeError("Failed to execute 'measure' on 'Performance': The time value cannot be negative."); return m; }
      m = String(m); for (let i = MEASURES.length; i--;) if (MEASURES[i].entryType === 'mark' && MEASURES[i].name === m) return MEASURES[i].startTime;
      if (m === 'navigationStart') return 0;
      if (!$.worker && m in PAGE_TIMES && typeof PAGE_TIMES[m] === 'number') { if (!PAGE_TIMES[m]) throw new DOMException(`Failed to execute 'measure' on 'Performance': '${m}' is empty: either the event hasn't happened yet, or it would provide cross-origin timing information.`, 'InvalidAccessError'); return PAGE_TIMES[m]; }
      throw new DOMException(`Failed to execute 'measure' on 'Performance': The mark '${m}' does not exist.`, 'SyntaxError');
    };
    let a, b, detail = null;
    if (from !== null && typeof from === 'object') {
      const { start, end, duration: d } = from, bad = w => { throw new TypeError(`Failed to execute 'measure' on 'Performance': ${w}`); };
      if (to !== undefined) bad('If a non-empty PerformanceMeasureOptions object was passed, |end_mark| must not be passed.');
      if (start === undefined && end === undefined && (d !== undefined || from.detail !== undefined)) bad('If a non-empty PerformanceMeasureOptions object was passed, at least one of its \'start\' or \'end\' properties must be present.');
      if (start !== undefined && end !== undefined && d !== undefined) bad("If a non-empty PerformanceMeasureOptions object was passed, it must not have all of its 'start', 'duration', and 'end' properties defined");
      b = end !== undefined ? at(end) : start !== undefined && d !== undefined ? at(start) + +d : now(); a = start !== undefined ? at(start) : d !== undefined ? b - d : 0;
      if (from.detail !== undefined && from.detail !== null) detail = structuredClone(from.detail);
    } else { b = to !== undefined ? at(to) : now(); a = from !== undefined && from !== null ? at(from) : 0; }
    const m = new PerformanceMeasure(S, { name: String(name), entryType: 'measure', startTime: a, duration: b - a, detail, more: ['detail'] }); MEASURES.push(m); measured(m); return m;
  }
  clearMarks(n = undefined) { for (let i = MEASURES.length; i--;) if (MEASURES[i].entryType === 'mark' && (n === undefined || MEASURES[i].name === String(n))) MEASURES.splice(i, 1); }
  clearMeasures(n = undefined) { for (let i = MEASURES.length; i--;) if (MEASURES[i].entryType === 'measure' && (n === undefined || MEASURES[i].name === String(n))) MEASURES.splice(i, 1); }
  clearResourceTimings() { freshLoads(); LOADED.length = 0; } setResourceTimingBufferSize(n) { need(arguments, 1); mostLoads = n >>> 0; }
  getEntries() { return allEntries(); }
  toJSON() { return { timeOrigin: this.timeOrigin, ...$.worker ? {} : { timing: this.timing.toJSON(), navigation: this.navigation.toJSON() } }; }
}
for (const [k, f] of Object.entries(searching)) hidden(Performance.prototype, k, f);
handlers(Performance.prototype, 'resourcetimingbufferfull');
const performance = new Performance(S);
if (!$.worker) {
  const PerformanceTiming = sealed('PerformanceTiming', ''), PerformanceNavigation = sealed('PerformanceNavigation', 'type redirectCount'), old = ['navigationStart', 'unloadEventStart', 'unloadEventEnd', 'redirectStart', 'redirectEnd', 'fetchStart', 'domainLookupStart', 'domainLookupEnd', 'connectStart', 'connectEnd', 'secureConnectionStart', 'requestStart', 'responseStart', 'responseEnd', 'domLoading', 'domInteractive', 'domContentLoadedEventStart', 'domContentLoadedEventEnd', 'domComplete', 'loadEventStart', 'loadEventEnd'];
  for (const k of old) getters(PerformanceTiming.prototype, { [k]() { return k === 'navigationStart' ? Math.round($.origin) : PAGE_TIMES[k] ? Math.round($.origin + PAGE_TIMES[k]) : 0; } });
  hidden(PerformanceTiming.prototype, 'toJSON', { toJSON() { return picked(this, old.join(' ')); } }.toJSON);
  constants(PerformanceNavigation, { TYPE_NAVIGATE: 0, TYPE_RELOAD: 1, TYPE_BACK_FORWARD: 2, TYPE_RESERVED: 255 });
  hidden(PerformanceNavigation.prototype, 'toJSON', { toJSON() { return picked(this, 'type redirectCount'); } }.toJSON);
  const timing = new PerformanceTiming(S, null), navigation = new PerformanceNavigation(S, { type: 0, redirectCount: 0 });
  getters(Performance.prototype, { timing: () => timing, navigation: () => navigation });
}
// The first picture of a page that shows something.
let painted = !!$.worker;
const paintedNow = () => { if (painted || !doc.body || !doc.body.firstElementChild) return; painted = true; const t = now(); for (const name of ['first-paint', 'first-contentful-paint']) { const e = new PerformancePaintTiming(S, { name, entryType: 'paint', startTime: t, duration: 0 }); MEASURES.push(e); measured(e); } };
// The largest thing on the screen, until the user does something.
const LargestContentfulPaint = $.worker ? null : sealed('LargestContentfulPaint', 'renderTime loadTime size id url element paintTime presentationTime', PerformanceEntry);
let largest = 0, looked = -1e9, touched = !!$.worker, looksAgain = false;
const lookForLargest = () => {
  if (touched || !painted) return; if (now() - looked < 200) { if (!looksAgain) { looksAgain = true; setTimeout(() => { looksAgain = false; lookForLargest(); }, 200); } return; } looked = now(); const l = $.largest(); if (!l || !(l[1] > largest)) return; const [element, size, isPicture] = l; largest = size;
  const url = isPicture ? element.currentSrc || '' : '', loaded = url && LOADED.find(e => e.name === url), own = { name: '', entryType: 'largest-contentful-paint', startTime: looked, duration: 0, renderTime: looked, loadTime: loaded ? loaded[S].responseEnd : isPicture ? looked : 0, size, id: element.id || '', url, paintTime: looked, presentationTime: looked, more: ['renderTime', 'loadTime', 'size', 'id', 'url', 'paintTime', 'presentationTime'] };
  Object.defineProperty(own, 'element', { get: () => element.isConnected ? element : null }); quietly(new LargestContentfulPaint(S, own));
};
// How long the page takes to answer the user, up to the next picture.
const PerformanceEventTiming = $.worker ? null : sealed('PerformanceEventTiming', 'processingStart processingEnd cancelable interactionId target', PerformanceEntry); if (!$.worker) toldTimes(LargestContentfulPaint, PerformanceEventTiming);
let ANSWERED = [], interaction = 0, firstDown = null, hadFirst = false;
const answered = isShown => {
  const all = ANSWERED, shown = now(); if (!all.length) return; ANSWERED = [];
  for (const [e, s] of all) {
    // Without a new picture the answer was there with the next one of the screen.
    const end = isShown ? shown : e.to + 16;
    const t = s.type, times = { startTime: s.timeStamp, duration: Math.max(8, Math.round((end - s.timeStamp) / 8) * 8), processingStart: e.from, processingEnd: e.to, cancelable: s.cancelable, interactionId: e.id, more: ['processingStart', 'processingEnd', 'cancelable', 'interactionId'] }, make = entryType => { const own = { name: t, entryType, ...times }, target = s.target; Object.defineProperty(own, 'target', { get: () => target && target.isConnected ? target : null }); return new PerformanceEventTiming(S, own); };
    if (times.duration >= 16) quietly(make('event')); if (hadFirst) continue;
    // A finger or button that goes down counts once it comes up again.
    if (t === 'pointerdown') firstDown = make('first-input'); else if (t === 'pointerup' && firstDown) { hadFirst = true; quietly(firstDown); } else if (/^(keydown|click|mousedown)$/.test(t) && !firstDown) { hadFirst = true; quietly(make('first-input')); }
  }
};
const timed = (e, from) => { const t = e.type; if (t === 'pointerdown' || t === 'keydown') interaction += 7; if (!ANSWERED.length) setTimeout(() => answered(false), 100); ANSWERED.push([{ from, to: now(), id: /^(pointer(down|up)|click|key(down|up))$/.test(t) ? interaction : 0 }, e[S]]); };
replaceable('performance', () => performance);
tagged(Performance); tagged(PerformanceObserver); expose(Performance, PerformanceObserver);

// ---- Nodes ----

class Node extends EventTarget {
  constructor() { super(); illegal(new.target); }
  isSameNode(n) { return this === n; }
  isEqualNode(n) {
    if (!n || this.nodeType !== n.nodeType || this.nodeName !== n.nodeName || this.nodeValue !== n.nodeValue) return false;
    if (this.nodeType === 10) return this.publicId === n.publicId && this.systemId === n.systemId;
    const [a, b] = [this.childNodes, n.childNodes];
    if (a.length !== b.length) return false;
    if (this.nodeType === 1) {
      if (this.namespaceURI !== n.namespaceURI || this.prefix !== n.prefix || this.localName !== n.localName) return false;
      const x = $.attributesOf(this), y = $.attributesOf(n); if (x.length !== y.length) return false;
      const local = (k, ns) => ns === null ? k : k.slice(k.indexOf(':') + 1);
      for (let i = 0; i < x.length; i += 2) { let ok = false; for (let j = 0; j < y.length && !ok; j += 2) ok = x[i + 1] === y[j + 1] && local(x[i], x[i + 1]) === local(y[j], y[j + 1]) && this.getAttribute(x[i]) === n.getAttribute(y[j]); if (!ok) return false; }
    }
    return Array.prototype.every.call(a, (c, i) => c.isEqualNode(b[i]));
  }
  lookupNamespaceURI(p) { p = p === undefined || p === null || p === '' ? null : String(p); return namespaceIn(this, p); }
  isDefaultNamespace(ns) { return namespaceIn(this, null) === (ns === undefined || ns === null || ns === '' ? null : String(ns)); }
  lookupPrefix(ns) { if (ns === undefined || ns === null || ns === '') return null; ns = String(ns); for (let e = around1(this); e; e = e.parentElement) { if (e.namespaceURI === ns && e.prefix !== null) return e.prefix; for (const a of e.attributes) if (a.prefix === 'xmlns' && a.value === ns) return a.localName; } return null; }
}
// The element whose namespaces hold for a node.
const around1 = n => n.nodeType === 1 ? n : n.nodeType === 9 ? n.documentElement : n.nodeType === 10 || n.nodeType === 11 ? null : n.nodeType === 2 ? n.ownerElement : n.parentElement;
const namespaceIn = (n, p) => {
  if (p === 'xml' && around1(n)) return 'http://www.w3.org/XML/1998/namespace'; if (p === 'xmlns' && around1(n)) return 'http://www.w3.org/2000/xmlns/';
  for (let e = around1(n); e; e = e.parentElement) {
    if (e.namespaceURI !== null && e.prefix === p) return e.namespaceURI;
    for (const a of e.attributes) if (a.namespaceURI === 'http://www.w3.org/2000/xmlns/' && (a.prefix === 'xmlns' && a.localName === p || a.prefix === null && a.localName === 'xmlns' && p === null)) return a.value || null;
  }
  return null;
};
constants(Node, { ELEMENT_NODE: 1, ATTRIBUTE_NODE: 2, TEXT_NODE: 3, CDATA_SECTION_NODE: 4, ENTITY_REFERENCE_NODE: 5, ENTITY_NODE: 6, PROCESSING_INSTRUCTION_NODE: 7, COMMENT_NODE: 8, DOCUMENT_NODE: 9, DOCUMENT_TYPE_NODE: 10, DOCUMENT_FRAGMENT_NODE: 11, NOTATION_NODE: 12, DOCUMENT_POSITION_DISCONNECTED: 1, DOCUMENT_POSITION_PRECEDING: 2, DOCUMENT_POSITION_FOLLOWING: 4, DOCUMENT_POSITION_CONTAINS: 8, DOCUMENT_POSITION_CONTAINED_BY: 16, DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC: 32 });

// Lists of nodes are arrays underneath, but do not show it.
class NodeList {
  constructor() { illegal(); }
  item(i) { return this[i] || null; }
}
class HTMLCollection {
  constructor() { illegal(); }
  item(i) { return this[i] || null; }
  namedItem(n) { return Array.prototype.find.call(this, e => e.id === n || e.getAttribute('name') === n) || null; }
}
for (const c of [NodeList, HTMLCollection]) {
  for (const k of [Symbol.iterator, 'values']) hidden(c.prototype, k, Array.prototype.values);
}
for (const k of ['forEach', 'keys', 'entries']) hidden(NodeList.prototype, k, Array.prototype[k]);
class RadioNodeList extends NodeList {
  get value() { const c = Array.prototype.find.call(this, x => x.checked); return c ? c.value : ''; }
  set value(v) { for (const x of this) if (x.type === 'radio') x.checked = x.value === String(v); }
}
class HTMLFormControlsCollection extends HTMLCollection { namedItem(n) { return this[n] || null; } }
// The field that a list of options belongs to.
const OWNER = Symbol();
$.listSized = (l, n) => { if (l[OWNER]) l[OWNER].length = n; };
class HTMLOptionsCollection extends HTMLCollection {
  get length() { return this[OWNER].length; } set length(n) { this[OWNER].length = n; }
  get selectedIndex() { return this[OWNER].selectedIndex; } set selectedIndex(i) { this[OWNER].selectedIndex = i; }
  add(o, before = null) { need(arguments, 1); this[OWNER].add(o, before); } remove(i) { need(arguments, 1); this[OWNER].remove(i); }
}
$.lists(NodeList.prototype, HTMLCollection.prototype, RadioNodeList.prototype);
counted(NodeList, HTMLCollection);

const toNode = x => $.isNode(x) ? x : doc.createTextNode(x);
const gather = all => {
  if (all.length === 1) return toNode(all[0]);
  const f = doc.createDocumentFragment(); all = all.map(toNode);
  for (const x of all) f.appendChild(toNode(x));
  return f;
};
const parentMethods = {
  append(...all) { if (all.length) this.appendChild(gather(all)); },
  prepend(...all) { if (all.length) this.insertBefore(gather(all), this.firstChild); },
  replaceChildren(...all) { const f = all.length ? gather(all) : null; if (f) $.mayInsert(this, f, null); $.replaceAll(this, f); },
  getElementsByTagNameNS(ns, name) { need(arguments, 2); return $.byNames(this, ns === null || ns === undefined ? '' : ns, name); },
  moveBefore(n, before) { this.insertBefore(n, before); },
};
const childMethods = {
  remove() { const p = this.parentNode; if (p) p.removeChild(this); },
  before(...all) { const p = this.parentNode; if (!p) return; let b = this.previousSibling; while (b && all.includes(b)) b = b.previousSibling; const f = gather(all); p.insertBefore(f, b ? b.nextSibling : p.firstChild); },
  after(...all) { const p = this.parentNode; if (!p) return; let n = this.nextSibling; while (n && all.includes(n)) n = n.nextSibling; p.insertBefore(gather(all), n); },
  replaceWith(...all) { const p = this.parentNode; if (!p) return; let n = this.nextSibling; while (n && all.includes(n)) n = n.nextSibling; const f = gather(all); if (this.parentNode === p) p.replaceChild(f, this); else p.insertBefore(f, n); },
};
const mix = (c, ...sources) => { for (const s of sources) for (const [k, d] of Object.entries(Object.getOwnPropertyDescriptors(s))) Object.defineProperty(c.prototype, k, { ...d, enumerable: false }); };

class CharacterData extends Node {
  get data() { return this.nodeValue; }
  set data(v) { this.nodeValue = v; }
  get length() { return this.nodeValue.length; }
  appendData(s) { need(arguments, 1); this.replaceData(this.length, 0, s); }
  insertData(i, s) { need(arguments, 2); this.replaceData(i, 0, s); }
  deleteData(i, n) { need(arguments, 2); this.replaceData(i, n, ''); }
  replaceData(i, n, s) { need(arguments, 3); const v = this.nodeValue; i >>>= 0; n >>>= 0; if (i > v.length) throw new DOMException(`Failed to execute 'replaceData' on 'CharacterData': The offset ${i} is greater than the node's length (${v.length}).`, 'IndexSizeError'); n = Math.min(n, v.length - i); s = String(s); $.setData(this, v.slice(0, i) + s + v.slice(i + n), i, n, s.length); }
  substringData(i, n) { need(arguments, 2); const v = this.nodeValue; i >>>= 0; if (i > v.length) throw new DOMException(`Failed to execute 'substringData' on 'CharacterData': The offset ${i} is greater than the node's length (${v.length}).`, 'IndexSizeError'); return v.substr(i, n >>> 0); }
}
class Text extends CharacterData {
  constructor(s = '') { return doc.createTextNode(s); }
  get assignedSlot() { const n = $.slotOf(this); return n && n.getRootNode().mode === 'open' ? n : null; }
  get wholeText() { let a = this, t = ''; while (a.previousSibling && a.previousSibling.nodeType === 3) a = a.previousSibling; for (; a && a.nodeType === 3; a = a.nextSibling) t += a.data; return t; }
  splitText(i) {
    need(arguments, 1); i >>>= 0; const v = this.nodeValue; if (i > v.length) throw new DOMException(`Failed to execute 'splitText' on 'Text': The offset ${i} is larger than the Text node's length.`, 'IndexSizeError');
    const rest = doc.createTextNode(v.slice(i)), p = this.parentNode;
    if (p) { p.insertBefore(rest, this.nextSibling); $.rangeSplit(this, rest, i, p); }
    this.replaceData(i, v.length - i, ''); return rest;
  }
}
class Comment extends CharacterData { constructor(s = '') { return doc.createComment(s); } }
class CDATASection extends Text { constructor() { illegal(new.target); } }
class ProcessingInstruction extends CharacterData { constructor() { super(); illegal(); } get target() { return $.oddNames(this)[0]; } get sheet() { return null; } }
class DocumentFragment extends Node { constructor() { return doc.createDocumentFragment(); } }
class ShadowRoot extends DocumentFragment {
  constructor() { super(); illegal(new.target); }
  get host() { return $.host(this); }
  get mode() { return cached(this, 'mode', () => 'open'); }
  get delegatesFocus() { return $.delegatesFocus(this); }
  get slotAssignment() { return 'named'; } get clonable() { return false; } get serializable() { return false; }
  get styleSheets() { return sheetsIn(this); }
  get activeElement() { return seenFrom(this, $.focused()); }
  get fullscreenElement() { return null; } get pointerLockElement() { return null; } get pictureInPictureElement() { return smallElement(this); }
  elementFromPoint(x, y) { return seenFrom(this, $.elementAt(+x, +y)); }
  elementsFromPoint(x, y) { const all = []; for (let e = this.elementFromPoint(x, y); e; e = e.parentElement) all.push(e); return all; }
  getSelection() { return window.getSelection(); }
  getHTML() { return this.innerHTML; }
  setHTMLUnsafe(v) { this.innerHTML = v; }
}
handlers(ShadowRoot.prototype, 'slotchange');
// An element as others see it: from outside of a shadow tree it is the host.
const seenFrom = (tree, e) => {
  for (; e; e = $.host(e.getRootNode())) if (e.getRootNode() === tree) return e;
  return null;
};
// The place in a text that is closest to a point, or in a field.
const caretFrom = (tree, x, y) => {
  if (!isFinite(x) || !isFinite(y)) throw new TypeError('The provided double value is non-finite.'); const e = tree.elementFromPoint(x, y); if (!e) return null;
  if (!/^(input|textarea)$/.test(e.localName)) return $.caretFrom(e, x, y) || [e, 0];
  const c = getComputedStyle(e), box = e.getBoundingClientRect(), to = x - box.left - parseFloat(c.borderLeftWidth) - parseFloat(c.paddingLeft) + e.scrollLeft, m = doc.createElement('canvas').getContext('2d'); m.font = `${c.fontStyle} ${c.fontWeight} ${c.fontSize} ${c.fontFamily}`;
  const text = e.value, at = i => m.measureText(text.slice(0, i)).width; let i = 0; while (i < text.length && (at(i) + at(i + 1)) / 2 < to) i++; return [e, i];
};
const CaretPosition = sealed('CaretPosition', 'offsetNode offset');
Object.assign(CaretPosition.prototype, { getClientRect() { const { offsetNode: n, offset } = this[S]; if (!n.isConnected || n.value !== undefined) return null; const r = doc.createRange(); r.setStart(n, offset); r.collapse(true); return r.getBoundingClientRect(); } });
// Slots tell when something else lies in them.
$.slotsLater = () => queueMicrotask(() => {
  for (const s of $.changedSlots()) {
    const now = $.assigned(s), old = cached(s, 'lies', () => []);
    if (now.length === old.length && now.every((n, i) => n === old[i])) continue;
    s[CACHE].lies = now;
    dispatch(s, new Event('slotchange', { bubbles: true }));
  }
});
const SHADOW_HOSTS = /^(ARTICLE|ASIDE|BLOCKQUOTE|BODY|DIV|FOOTER|H[1-6]|HEADER|MAIN|NAV|P|SECTION|SPAN)$/;
class DocumentType extends Node {
  constructor() { super(); illegal(); }
  get name() { return $.oddNames(this)[0]; } get publicId() { return $.oddNames(this)[1]; } get systemId() { return $.oddNames(this)[2]; }
}
// Attributes are no nodes of the tree. Those of an element have their value there, others keep it.
const ATTR = $.shared('attribute');
class Attr extends Node {
  constructor() { super(); illegal(); }
  get name() { return this[ATTR].name; } get nodeName() { return this[ATTR].name; } get localName() { return this[ATTR].local; } get prefix() { return this[ATTR].prefix; } get namespaceURI() { return this[ATTR].ns; }
  get ownerElement() { return this[ATTR].e; } get ownerDocument() { return this[ATTR].e ? this[ATTR].e.ownerDocument : this[ATTR].doc; } get specified() { return true; } get nodeType() { return 2; }
  get value() { const a = this[ATTR]; if (!a.e) return a.v; const v = a.e.getAttribute(a.name); return v === null ? a.v : v; }
  set value(v) { const a = this[ATTR]; v = String(v); if (a.e) $.setExact(a.e, a.key, v); else a.v = v; }
  get nodeValue() { return this.value; } set nodeValue(v) { this.value = v === null ? '' : v; } get textContent() { return this.value; } set textContent(v) { this.value = v === null ? '' : v; }
  get parentNode() { return null; } get parentElement() { return null; } get firstChild() { return null; } get lastChild() { return null; } get nextSibling() { return null; } get previousSibling() { return null; }
  get childNodes() { return cached(this, 'kids', () => doc.createDocumentFragment().childNodes); } get isConnected() { return !!this.ownerElement && this.ownerElement.isConnected; } get baseURI() { return doc.baseURI; }
  hasChildNodes() { return false; } contains(n) { return n === this; } getRootNode() { return this; } normalize() {}
  cloneNode() { const a = this[ATTR]; return newAttr(null, a.name, a.ns, this.value, this.ownerDocument); }
  isEqualNode(n) { return !!n && n.nodeType === 2 && n.localName === this.localName && n.namespaceURI === this.namespaceURI && n.value === this.value; }
  compareDocumentPosition(n) {
    if (n === this) return 0; const a = this.ownerElement, b = n.nodeType === 2 ? n.ownerElement : n; if (!a || !b) return 35;
    if (a === b && n.nodeType === 2) { const all = [...a.attributes]; return 32 | (all.indexOf(this) < all.indexOf(n) ? 4 : 2); }
    if (a === b) return 10; const p = a.compareDocumentPosition(b); return p & 16 ? 4 : p;
  }
  appendChild() { throw new DOMException('This node type does not support this method.', 'HierarchyRequestError'); } insertBefore() { this.appendChild(); } removeChild() { throw new DOMException('The node to be removed is not a child of this node.', 'NotFoundError'); } replaceChild() { this.appendChild(); }
}
const newAttr = (e, name, ns, v = '', of = doc) => { const a = Object.create(Attr.prototype), i = ns === null ? -1 : name.indexOf(':'); hidden(a, ATTR, { e, name, key: name, ns, prefix: i < 0 ? null : name.slice(0, i), local: name.slice(i + 1), v, doc: of }); return a; };
// The one object for an attribute of an element.
const attrOf = (e, name, ns) => { if (!e[ATTR]) $.attrNodes(); const all = e[ATTR] || (hidden(e, ATTR, new Map()), e[ATTR]); let a = all.get(name); if (!a || a[ATTR].e !== e || a[ATTR].ns !== ns) all.set(name, a = newAttr(e, name, ns, e.getAttribute(name) || '')); return a; };
// An attribute goes, but whoever has its object keeps that.
const partAttr = (e, name) => { const all = e[ATTR], a = all && all.get(name); if (a && a[ATTR].e === e) { a[ATTR].v = a.value; a[ATTR].e = null; a[ATTR].doc = e.ownerDocument; all.delete(name); } };
$.attributeGone = partAttr;

const token = v => { v = String(v); if (!v) throw new DOMException('The token provided must not be empty.', 'SyntaxError'); if (/\s/.test(v)) throw new DOMException('The token provided contains whitespace.', 'InvalidCharacterError'); return v; };
class DOMTokenList {
  #e; #a;
  constructor(e = undefined, a) { this.#e = e; this.#a = a; }
  #get() { const v = this.#e.getAttribute(this.#a); return v ? [...new Set(v.split(/[\t\n\f\r ]+/).filter(Boolean))] : []; }
  #set(l) { this.#e.setAttribute(this.#a, l.join(' ')); }
  get length() { return this.#get().length; }
  get value() { return this.#e.getAttribute(this.#a) || ''; }
  set value(v) { this.#e.setAttribute(this.#a, v); }
  item(i) { return this.#get()[i >>> 0] || null; }
  contains(t) { return $.hasToken(this.#e, this.#a, String(t)); }
  #update(l) { if (l.length || this.#e.hasAttribute(this.#a)) this.#set(l); }
  add(...t) { t = t.map(token); const l = this.#get(); for (const x of t) if (!l.includes(x)) l.push(x); this.#update(l); }
  remove(...t) { t = t.map(token); this.#update(this.#get().filter(x => !t.includes(x))); }
  toggle(t, force = undefined) { need(arguments, 1); t = token(t); const l = this.#get(), has = l.includes(t); if (has) { if (force === undefined || !force) { this.#update(l.filter(x => x !== t)); return false; } return true; } if (force === undefined || force) { l.push(t); this.#update(l); return true; } return false; }
  replace(a, b) { need(arguments, 2); a = String(a); b = String(b); if (!a || !b) token(''); token(a); token(b); const l = this.#get(), i = l.indexOf(a); if (i < 0) return false; l[i] = b; this.#update([...new Set(l)]); return true; }
  supports(t) { need(arguments, 1); const all = { sandbox: 'allow-downloads allow-forms allow-modals allow-orientation-lock allow-pointer-lock allow-popups allow-popups-to-escape-sandbox allow-presentation allow-same-origin allow-scripts allow-top-navigation allow-top-navigation-by-user-activation', rel: 'alternate dns-prefetch icon manifest modulepreload next noopener noreferrer preconnect prefetch preload stylesheet' }[this.#a]; if (!all) throw new TypeError(`Failed to execute 'supports' on 'DOMTokenList': DOMTokenList has no supported tokens.`); return all.split(' ').includes(String(t).toLowerCase()); }
  toString() { return this.value; }
  forEach(f, that = undefined) { this.#get().forEach((v, i) => f.call(that, v, i, this)); }
  keys() { return this.#get().keys(); } entries() { return this.#get().entries(); } values() { return this.#get().values(); }
  [Symbol.iterator]() { return this.#get().values(); }
}

for (let i = 0; i < 32; i++) Object.defineProperty(DOMTokenList.prototype, i, { get() { return this.item(i) === null ? undefined : this.item(i); }, configurable: true, enumerable: true });

const camel = s => s.replace(/-([a-z])/g, (_, c) => c.toUpperCase()), dashed = s => s.replace(/[A-Z]/g, c => '-' + c.toLowerCase());
const DOMStringMap = sealed('DOMStringMap', '');
const dataset = e => new Proxy(Object.create(DOMStringMap.prototype), {
  get(t, k) { if (typeof k !== 'string') return t[k]; const v = e.getAttribute('data-' + dashed(k)); return v === null ? t[k] : v; },
  set(_, k, v) { e.setAttribute('data-' + dashed(k), v); return true; },
  has(_, k) { return typeof k === 'string' && e.hasAttribute('data-' + dashed(k)); },
  deleteProperty(_, k) { e.removeAttribute('data-' + dashed(k)); return true; },
  ownKeys() { return e.getAttributeNames().filter(n => n.startsWith('data-')).map(n => camel(n.slice(5))); },
  getOwnPropertyDescriptor(_, k) { const v = typeof k === 'string' ? e.getAttribute('data-' + dashed(k)) : null; return v === null ? undefined : { value: v, writable: true, enumerable: true, configurable: true }; },
});
const inUse = () => { throw new DOMException("Failed to execute 'setAttributeNode' on 'Element': The node provided is an attribute node that is already an attribute of another Element; attribute nodes must be explicitly cloned.", 'InUseAttributeError'); };
const putAttr = (e, a, ns) => {
  if (!(a && a[ATTR])) throw new TypeError("Failed to execute 'setAttributeNode' on 'Element': parameter 1 is not of type 'Attr'.");
  const s = a[ATTR]; if (s.e === e) return a; if (s.e) inUse();
  const key = $.findAttribute(e, s.ns, s.local), old = key === null ? null : attrOf(e, key, s.ns); if (old) partAttr(e, key);
  const v = s.v; if (s.ns === null) $.setExact(e, s.name, v); else { if (key !== null && key !== s.name) $.setExact(e, key, null); $.setAttributeNS(e, s.ns, s.name, v); }
  s.e = e; (e[ATTR] || (hidden(e, ATTR, new Map()), e[ATTR])).set(s.name, a); return old;
};
class NamedNodeMap {
  constructor() { illegal(); }
  get length() { return $.attributesOf(this[S]).length / 2; }
  item(i) { const l = $.attributesOf(this[S]); i >>>= 0; return 2 * i < l.length ? attrOf(this[S], l[2 * i], l[2 * i + 1]) : null; }
  getNamedItem(n) { need(arguments, 1); return this[S].getAttributeNode(n); } getNamedItemNS(ns, n) { need(arguments, 2); return this[S].getAttributeNodeNS(ns, n); }
  setNamedItem(a) { need(arguments, 1); return putAttr(this[S], a); } setNamedItemNS(a) { need(arguments, 1); return putAttr(this[S], a); }
  removeNamedItem(n) { need(arguments, 1); const a = this[S].getAttributeNode(n); if (!a) throw new DOMException(`Failed to execute 'removeNamedItem' on 'NamedNodeMap': No item with name '${n}' was found.`, 'NotFoundError'); this[S].removeAttribute(n); return a; }
  removeNamedItemNS(ns, n) { need(arguments, 2); const a = this[S].getAttributeNodeNS(ns, n); if (!a) throw new DOMException(`Failed to execute 'removeNamedItemNS' on 'NamedNodeMap': No item with name '${n}' was found.`, 'NotFoundError'); this[S].removeAttributeNS(ns, n); return a; }
}
hidden(NamedNodeMap.prototype, Symbol.iterator, Array.prototype.values);
const indexed = k => typeof k === 'string' && /^(0|[1-9]\d{0,9})$/.test(k) && +k < 4294967295;
const attributeNames = m => { const l = $.attributesOf(m[S]), html = m[S].namespaceURI === 'http://www.w3.org/1999/xhtml' && !$.isXml(m[S]); return l.filter((_, i) => i % 2 === 0).filter((n, i, a) => a.indexOf(n) === i && !(html && /[A-Z]/.test(n))); };
const attributeMap = {
  get(m, k) { if (indexed(k)) return m.item(+k) || undefined; if (typeof k !== 'string' || k in m) return Reflect.get(m, k, m); return attributeNames(m).includes(k) ? m[S].getAttributeNode(k) || undefined : undefined; },
  has(m, k) { return indexed(k) ? +k < m.length : k in m || typeof k === 'string' && attributeNames(m).includes(k); },
  set(m, k, v) { if (indexed(k)) return false; if (!(k in m) && typeof k === 'string' && attributeNames(m).includes(k)) return false; m[k] = v; return true; },
  ownKeys(m) { const own = Reflect.ownKeys(m).filter(k => k !== S); return [...Array(m.length).keys()].map(String).concat(attributeNames(m).filter(k => !own.includes(k)), own); },
  getOwnPropertyDescriptor(m, k) { if (k === S) return undefined; if (indexed(k)) { const v = m.item(+k); return v ? { value: v, writable: false, enumerable: true, configurable: true } : undefined; } const own = Reflect.getOwnPropertyDescriptor(m, k); if (own || typeof k !== 'string' || k in m || !attributeNames(m).includes(k)) return own; return { value: m[S].getAttributeNode(k), writable: false, enumerable: false, configurable: true }; },
  deleteProperty(m, k) { return indexed(k) ? +k >= m.length : !(typeof k === 'string' && !(k in m) && attributeNames(m).includes(k)) && Reflect.deleteProperty(m, k); },
  defineProperty(m, k, d) { return indexed(k) || typeof k === 'string' && !(k in m) && attributeNames(m).includes(k) ? false : Reflect.defineProperty(m, k, d); },
};

class DOMRectReadOnly {
  constructor(x = 0, y = 0, width = 0, height = 0) { this[S] = { x: +x, y: +y, width: +width, height: +height }; }
  get left() { const { x, width } = this[S]; return Math.min(x, x + width); } get top() { const { y, height } = this[S]; return Math.min(y, y + height); }
  get right() { const { x, width } = this[S]; return Math.max(x, x + width); } get bottom() { const { y, height } = this[S]; return Math.max(y, y + height); }
  toJSON() { const { x, y, width, height, top, right, bottom, left } = this; return { x, y, width, height, top, right, bottom, left }; }
  static fromRect(r = {}) { return new DOMRectReadOnly(r.x, r.y, r.width, r.height); }
}
class DOMRect extends DOMRectReadOnly { static fromRect(r = {}) { return new DOMRect(r.x, r.y, r.width, r.height); } }
fields(DOMRectReadOnly, 'x y width height'); fields(DOMRect, '', 'x y width height', Number);
const rectList = madeList('DOMRectList');
class DOMPointReadOnly {
  constructor(x = 0, y = 0, z = 0, w = 1) { hidden(this, S, { x: +x, y: +y, z: +z, w: +w }); }
  matrixTransform(m) { return DOMMatrixReadOnly.fromMatrix(m).transformPoint(this); }
  toJSON() { const { x, y, z, w } = this; return { x, y, z, w }; }
  static fromPoint(p = {}) { return new this(p.x, p.y, p.z, p.w); }
}
for (const k of ['x', 'y', 'z', 'w']) getters(DOMPointReadOnly.prototype, { [k]() { return this[S][k]; } });
class DOMPoint extends DOMPointReadOnly { static fromPoint(p = {}) { return new this(p.x, p.y, p.z, p.w); } }
for (const k of ['x', 'y', 'z', 'w']) accessor(DOMPoint.prototype, k, function () { return this[S][k]; }, function (v) { this[S][k] = +v; });
// Four points, of which none has to be straight above another.
class DOMQuad {
  constructor(...p) { hidden(this, S, [0, 1, 2, 3].map(i => DOMPoint.fromPoint(p[i]))); }
  getBounds() { const c = k => this[S].map(p => p[k]), x = c('x'), y = c('y'), [l, t] = [Math.min(...x), Math.min(...y)]; return new DOMRect(l, t, Math.max(...x) - l, Math.max(...y) - t); }
  toJSON() { const [p1, p2, p3, p4] = this[S]; return { p1, p2, p3, p4 }; }
  static fromRect({ x = 0, y = 0, width = 0, height = 0 } = {}) { return new DOMQuad({ x, y }, { x: x + width, y }, { x: x + width, y: y + height }, { x, y: y + height }); }
  static fromQuad({ p1, p2, p3, p4 } = {}) { return new DOMQuad(p1, p2, p3, p4); }
}
[0, 1, 2, 3].forEach(i => getters(DOMQuad.prototype, { ['p' + (i + 1)]() { return this[S][i]; } }));
[DOMPointReadOnly, DOMQuad].forEach(c => { tagged(c); expose(c); });

const place = (e, where, make) => {
  switch (String(where).toLowerCase()) {
    case 'beforebegin': if (e.parentNode) e.parentNode.insertBefore(make(e.parentNode), e); break;
    case 'afterbegin': e.insertBefore(make(e), e.firstChild); break;
    case 'beforeend': e.appendChild(make(e)); break;
    case 'afterend': if (e.parentNode) e.parentNode.insertBefore(make(e.parentNode), e.nextSibling); break;
    default: throw new DOMException(`The value provided ('${where}') is not one of 'beforebegin', 'afterbegin', 'beforeend', or 'afterend'.`, 'SyntaxError');
  }
};
class Element extends Node {
  get classList() { return cached(this, 'classList', () => new DOMTokenList(this, 'class')); }
  set classList(v) { this.className = v; }
  get attributes() { return cached(this, 'attributes', () => { const m = Object.create(NamedNodeMap.prototype); Object.defineProperty(m, S, { value: this, configurable: true }); return new Proxy(m, attributeMap); }); }
  getAttributeNode(n) { n = $.attributeName(this, n); const l = $.attributesOf(this); for (let i = 0; i < l.length; i += 2) if (l[i] === n || l[i].toLowerCase() === n && l[i + 1] === null && this.namespaceURI === 'http://www.w3.org/2000/svg') return attrOf(this, l[i], l[i + 1]); return null; }
  getAttributeNodeNS(ns, n) { const k = $.findAttribute(this, ns, n); return k === null ? null : attrOf(this, k, ns === '' || ns === undefined ? null : ns === null ? null : String(ns)); }
  setAttributeNode(a) { return putAttr(this, a); } setAttributeNodeNS(a) { return putAttr(this, a); }
  removeAttributeNode(a) { if (!(a && a[ATTR])) throw new TypeError("Failed to execute 'removeAttributeNode' on 'Element': parameter 1 is not of type 'Attr'."); if (a[ATTR].e !== this) throw new DOMException("Failed to execute 'removeAttributeNode' on 'Element': The node provided is owned by another element.", 'NotFoundError'); const k = a[ATTR].key; partAttr(this, k); $.setExact(this, k, null); return a; }
  hasAttributes() { return $.attributesOf(this).length > 0; }
  toggleAttribute(n, force = undefined) { $.checkName(n); const on = force === undefined ? !this.hasAttribute(n) : !!force; if (on) { if (!this.hasAttribute(n)) this.setAttribute(n, ''); } else this.removeAttribute(n); return on; }
  getAttributeNS(ns, n) { const k = $.findAttribute(this, ns, n); return k === null ? null : $.exact(this, k); }
  setAttributeNS(ns, n, v) { need(arguments, 3); $.setAttributeNS(this, ns, n, v); }
  hasAttributeNS(ns, n) { return $.findAttribute(this, ns, n) !== null; }
  removeAttributeNS(ns, n) { const k = $.findAttribute(this, ns, n); if (k !== null) $.setExact(this, k, null); }
  get slot() { return this.getAttribute('slot') || ''; }
  set slot(v) { this.setAttribute('slot', v); }
  get part() { return cached(this, 'part', () => new DOMTokenList(this, 'part')); } set part(v) { this.setAttribute('part', v); }
  get prefix() { return $.prefix(this); }
  get shadowRoot() { const r = $.shadowRoot(this); return r && r.mode === 'open' ? r : null; }
  get assignedSlot() { const s = $.slotOf(this); return s && s.getRootNode().mode === 'open' ? s : null; }
  webkitMatchesSelector(s) { return this.matches(s); }
  insertAdjacentElement(w, e) { place(this, w, () => e); return e; }
  insertAdjacentText(w, t) { place(this, w, () => doc.createTextNode(t)); }
  insertAdjacentHTML(w, html) { place(this, w, context => $.parse(context, String(html))); }
  getBoundingClientRect() { const r = $.box(this); return new DOMRect(r[0], r[1], r[2], r[3]); }
  getClientRects() { const r = this.getBoundingClientRect(); return rectList(!$.isRendered(this) ? [] : linesOf(this) || [r]); }
  checkVisibility() { return $.isRendered(this); }
  scrollIntoView(o = undefined) { const up = scrollersOf(this, o ? o.behavior : undefined); $.tryScrolling(up.length > 0); $.scrollIntoView(this, o === false || o && o.block === 'end' ? 1 : o && (o.block === 'center') ? 0.5 : 0, !!(o && o.block === 'nearest')); if (!up.length) return; const to = up.map(([p]) => placeOf(p)); for (const [p, from] of up) $.scrollTo(p, ...from); $.tryScrolling(false); up.forEach(([p, from, slow], i) => slow ? glideFrom(p, from, to[i]) : $.scrollTo(p, ...to[i])); }
  scrollIntoViewIfNeeded() { $.scrollIntoView(this, 0.5, true); }
  scrollTo(x = undefined, y) { let b; if (typeof x === 'object' && x) ({ left: x, top: y, behavior: b } = x); glide(this, x, y, b); }
  scrollBy(x = undefined, y) { let b; if (typeof x === 'object' && x) ({ left: x = 0, top: y = 0, behavior: b } = x); const [l, t] = goalOf(this); glide(this, l + (+x || 0), t + (+y || 0), b, 2); }
  setPointerCapture() {} releasePointerCapture() {} hasPointerCapture() { return false; }
  requestPointerLock() {}
  requestFullscreen() { return enterFull(this); } webkitRequestFullscreen() { enterFull(this).catch(() => {}); } webkitRequestFullScreen() { this.webkitRequestFullscreen(); }
  attachShadow(o) {
    if (!o || o.mode !== 'open' && o.mode !== 'closed') throw new TypeError("Failed to execute 'attachShadow' on 'Element': The provided value is not a valid enum value of type ShadowRootMode.");
    if (!this.localName.includes('-') && !SHADOW_HOSTS.test(this.tagName)) throw new DOMException("Failed to execute 'attachShadow' on 'Element': This element does not support attachShadow", 'NotSupportedError');
    const old = $.shadowRoot(this);
    if (old) {
      if (!(old[CACHE] && old[CACHE].declared) && (old[CACHE] && 'mode' in old[CACHE])) throw new DOMException("Failed to execute 'attachShadow' on 'Element': Shadow root cannot be created on a host which already hosts a shadow tree.", 'NotSupportedError');
      while (old.firstChild) old.removeChild(old.firstChild); // it came with the markup
    }
    const root = $.attachShadow(this, !!o.delegatesFocus), c = root[CACHE] || (root[CACHE] = {});
    c.mode = o.mode;
    return root;
  }
  getHTML() { return this.innerHTML; }
  setHTMLUnsafe(v) { const f = $.parse(this, String(v)); $.declareShadows(f); this.replaceChildren(f); $.upgradeAll(this); }
}
Element.prototype.scroll = { scroll(...a) { this.scrollTo(...a); } }.scroll;
handlers(Element.prototype, 'fullscreenchange fullscreenerror');


class HTMLElement extends Element {
  constructor() {
    // Reached through `super()` of a custom element.
    if (upgrading.length) { const e = upgrading.pop(); Object.setPrototypeOf(e, new.target.prototype); return e; }
    for (const [name, c] of customs) if (c === new.target) { const e = $.create(name); Object.setPrototypeOf(e, c.prototype); e[CACHE] = { upgraded: true }; return e; }
    illegal(new.target);
  }
  get dataset() { return cached(this, 'dataset', () => dataset(this)); }
  get style() { return cached(this, 'style', () => $.style(this)); }
  set style(v) { this.style.cssText = v; }
  get innerText() { return $.innerText(this); }
  set innerText(v) {
    const f = doc.createDocumentFragment();
    String(v).split(/\r\n|\r|\n/).forEach((line, i) => { if (i) f.appendChild(doc.createElement('br')); if (line) f.appendChild(doc.createTextNode(line)); });
    this.replaceChildren(f);
  }
  get outerText() { return this.innerText; } set outerText(v) { const f = doc.createDocumentFragment(); String(v).split(/\r\n?|\n/).forEach((t, i) => { if (i) f.append(doc.createElement('br')); if (t || !i) f.append(t); }); this.replaceWith(f); }
  click() { const e = new PointerEvent('click', { bubbles: true, cancelable: true, composed: true, view: window }); clickOn(this, e); }
  focus(o = undefined) { $.focus(this, !!(o && o.preventScroll)); }
  blur() { if (doc.activeElement === this) $.focus(null); }
  get hidden() { return this.hasAttribute('hidden'); }
  set hidden(v) { this.toggleAttribute('hidden', !!v); }
  get tabIndex() { const v = parseInt(this.getAttribute('tabindex')); return isNaN(v) ? (/^(A|BUTTON|INPUT|SELECT|TEXTAREA|SUMMARY|IFRAME)$/.test(this.tagName) ? 0 : -1) : v; }
  set tabIndex(v) { this.setAttribute('tabindex', v); }
  get contentEditable() { const v = this.getAttribute('contenteditable'); return v === null ? 'inherit' : /^(false|plaintext-only)$/i.test(v) ? v.toLowerCase() : /^(true)?$/i.test(v) ? 'true' : 'inherit'; }
  set contentEditable(v) { v = String(v).toLowerCase(); if (v === 'inherit') this.removeAttribute('contenteditable'); else if (/^(true|false|plaintext-only)$/.test(v)) this.setAttribute('contenteditable', v); else throw new DOMException(`Failed to set the 'contentEditable' property on 'HTMLElement': The value provided ('${v}') is not one of 'true', 'false', 'plaintext-only', or 'inherit'.`, 'SyntaxError'); }
  get isContentEditable() { return !!hostOf(this); }
  get draggable() { return this.getAttribute('draggable') === 'true'; }
  set draggable(v) { this.setAttribute('draggable', !!v); }
  get offsetParent() { return $.offsetParent(this); }
  showPopover(o = undefined) {
    if (this.popover === null) throw new DOMException("Failed to execute 'showPopover' on 'HTMLElement': Not supported on elements that do not have a valid value for the 'popover' attribute.", 'NotSupportedError');
    if (POPOVERS.includes(this)) return;
    if (!this.isConnected) throw new DOMException("Failed to execute 'showPopover' on 'HTMLElement': Invalid on disconnected popover elements.", 'InvalidStateError');
    if (!dispatch(this, new ToggleEvent('beforetoggle', { cancelable: true, oldState: 'closed', newState: 'open' }), true)) return;
    // One that closes by itself makes room for the next, unless it is inside.
    if (this.popover === 'auto') for (const p of [...POPOVERS]) if (p.popover === 'auto' && !isInside(this, p)) p.hidePopover();
    POPOVERS.push(this); const by = o && o.source; this.setAttribute('data-fastshark-popover', by instanceof Element ? $.numberOf(by) : ''); toggled(this, 'open');
  }
  hidePopover() {
    if (this.popover === null) throw new DOMException("Failed to execute 'hidePopover' on 'HTMLElement': Not supported on elements that do not have a valid value for the 'popover' attribute.", 'NotSupportedError');
    const i = POPOVERS.indexOf(this); if (i < 0) return;
    for (const p of POPOVERS.slice(i + 1).reverse()) if (isInside(p, this)) p.hidePopover();
    dispatch(this, new ToggleEvent('beforetoggle', { oldState: 'open', newState: 'closed' }), true);
    POPOVERS.splice(POPOVERS.indexOf(this), 1); this.removeAttribute('data-fastshark-popover'); toggled(this, 'closed');
  }
  togglePopover(o = undefined) { const open = POPOVERS.includes(this), want = typeof o === 'object' && o ? o.force : o; if (open && want !== true) this.hidePopover(); else if (!open && want !== false) this.showPopover(typeof o === 'object' ? o : undefined); return POPOVERS.includes(this); }
  get popover() { const v = this.getAttribute('popover'); return v === null ? null : /^(auto|)$/i.test(v) ? 'auto' : /^hint$/i.test(v) ? 'hint' : 'manual'; }
  set popover(v) { if (v === null || v === undefined) this.removeAttribute('popover'); else this.setAttribute('popover', v); }
}
const POPOVERS = [];
// Several changes in a row are told as one.
const TOGGLES = new Map();
const toggled = (e, to) => {
  const t = TOGGLES.get(e); if (t) { t.to = to; return; }
  const n = { from: to === 'open' ? 'closed' : 'open', to }; TOGGLES.set(e, n);
  $.task(() => { TOGGLES.delete(e); dispatch(e, new ToggleEvent('toggle', { oldState: n.from, newState: n.to }), true); });
};
// The user clicked somewhere else, or pressed Escape. Returns whether that closed anything.
// Things of the page that the user closes with Escape.
const WATCHERS = [];
class CloseWatcher extends EventTarget {
  constructor(o = {}) { super(); hidden(this, S, { live: true }); WATCHERS.push(this); const { signal } = o || {}; if (signal) { if (signal.aborted) this.destroy(); else signal.addEventListener('abort', () => this.destroy(), { once: true }); } }
  requestClose() { if (!this[S].live || this[S].busy) return; this[S].busy = true; const go = dispatch(this, new Event('cancel', { cancelable: true })); this[S].busy = false; if (go) this.close(); }
  close() { if (!this[S].live) return; this.destroy(); dispatch(this, new Event('close')); }
  destroy() { this[S].live = false; const i = WATCHERS.indexOf(this); if (i >= 0) WATCHERS.splice(i, 1); }
}
handlers(CloseWatcher.prototype, 'cancel close'); tagged(CloseWatcher); expose(CloseWatcher);
$.dismiss = (at, x, y) => {
  if (!at && WATCHERS.length) { WATCHERS[WATCHERS.length - 1].requestClose(); return true; }
  const way = []; for (let n = at; n; n = outwards(n)) if (n.nodeType === 1) { way.push(n); if (n.hasAttribute('popovertarget')) way.push(n.popoverTargetElement); if (n.hasAttribute('commandfor')) way.push(n.commandForElement); }
  for (const p of [...POPOVERS].reverse()) if (p.popover !== 'manual' && !way.includes(p)) { if (p.isConnected) p.hidePopover(); else POPOVERS.splice(POPOVERS.indexOf(p), 1); if (!at) return true; }
  const d = MODALS.findLast(d => d.isConnected);
  if (d && at) { const r = d.getBoundingClientRect(); if (d.closedBy === 'any' && (way[0] === d ? x < r.left || x >= r.right || y < r.top || y >= r.bottom : !way.includes(d))) d.requestClose(); }
  else if (d && d.closedBy !== 'none') { d.requestClose(); return true; }
  return false;
};
// The node around this one, as it is shown: through slots and hosts.
const outwards = n => $.hasShadows() ? $.slotOf(n) || n.parentNode || $.host(n) : n.parentNode;
const isInside = (n, around) => { for (; n; n = outwards(n)) if (n === around) return true; return false; };
for (const [k, i] of Object.entries({ offsetLeft: 0, offsetTop: 1, offsetWidth: 2, offsetHeight: 3 })) getters(HTMLElement.prototype, { [k]() { return $.offsets(this)[i]; } });
for (const [k, i] of Object.entries({ clientLeft: 0, clientTop: 1, clientWidth: 2, clientHeight: 3, scrollWidth: 4, scrollHeight: 5 })) getters(Element.prototype, { [k]() { return $.client(this)[i]; } });
accessor(Element.prototype, 'scrollLeft', function () { return $.scrolled(this)[0]; }, function (v) { glide(this, v, undefined); });
accessor(Element.prototype, 'scrollTop', function () { return $.scrolled(this)[1]; }, function (v) { glide(this, undefined, v); });
handlers(HTMLElement.prototype, GLOBAL_EVENTS);
class SVGElement extends Element {
  get dataset() { return cached(this, 'dataset', () => dataset(this)); }
  get style() { return cached(this, 'style', () => $.style(this)); }
  get ownerSVGElement() { return this.parentElement && this.parentElement.closest('svg'); }
  focus() { $.focus(this); } blur() { if (doc.activeElement === this) $.focus(null); }
  getBBox() { const r = this.getBoundingClientRect(); return new DOMRect(0, 0, r.width, r.height); }
  getTotalLength() { return 0; }
  getComputedTextLength() { return this.getBoundingClientRect().width; }
}
handlers(SVGElement.prototype, GLOBAL_EVENTS);
class SVGGraphicsElement extends SVGElement {}
class SVGSVGElement extends SVGGraphicsElement {}
class MathMLElement extends Element { } handlers(MathMLElement.prototype, GLOBAL_EVENTS);

mix(CharacterData, childMethods); mix(DocumentType, childMethods);
mix(Element, childMethods, parentMethods);
mix(DocumentFragment, parentMethods);

// ---- Kinds of elements ----

const tags = {};
// These only have certain values. The first one also stands for all others.
const CHOICES = { loading: ['eager', 'lazy'], decoding: ['auto', 'sync', 'async'], fetchpriority: ['auto', 'high', 'low'] };
const READERS = {
  s: attr => { const all = CHOICES[attr]; return all ? function () { const v = (this.getAttribute(attr) || '').toLowerCase(); return all.includes(v) ? v : all[0]; } : function () { return this.getAttribute(attr) || ''; }; },
  b: attr => function () { return this.hasAttribute(attr); },
  n: attr => function () { const v = parseInt(this.getAttribute(attr)); return isNaN(v) ? 0 : v; },
  m: attr => function () { const v = parseInt(this.getAttribute(attr)); return isNaN(v) ? -1 : v; },
  u: attr => function () { const v = this.getAttribute(attr); if (v === null) return ''; const u = $.url(v.trim(), doc.baseURI); return u ? u[0] : v; },
  c: attr => function () { const v = this.getAttribute(attr); return v === null ? null : /^use-credentials$/i.test(v) ? 'use-credentials' : 'anonymous'; },
};
const switchTo = attr => function (v) { this.toggleAttribute(attr, !!v); }, writeTo = attr => function (v) { this.setAttribute(attr, v); };
const writeOrRemove = attr => function (v) { v === null || v === undefined ? this.removeAttribute(attr) : this.setAttribute(attr, v); };
const reflect = (proto, list) => {
  for (const item of list.split(' ')) {
    const [name, kind = 's', attr = name.toLowerCase()] = item.split(':');
    accessor(proto, name, READERS[kind](attr), kind === 'b' ? switchTo(attr) : kind === 'c' ? writeOrRemove(attr) : writeTo(attr));
  }
};
const element = (name, tagNames, list, extra, Base = HTMLElement) => {
  const c = extra || class extends Base {};
  Object.defineProperty(c, 'name', { value: name });
  if (list) reflect(c.prototype, list);
  for (const t of tagNames.split(' ')) if (t) tags[t] = c.prototype;
  tagged(c, name);
  define(name, c);
  return c;
};
reflect(HTMLElement.prototype, 'title lang dir accessKey inert:b nonce autofocus:b enterKeyHint inputMode');
alike(MathMLElement, HTMLElement, 'dataset nonce autofocus tabIndex style blur focus'); alike(SVGElement, HTMLElement, 'nonce autofocus tabIndex');

const urlParts = proto => {
  ['origin', 'protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'hash'].forEach((part, i) => {
    accessor(proto, part, function () { const u = this.href && $.url(this.href, doc.baseURI); return u ? u[i + 1] : part === 'protocol' ? ':' : ''; }, part === 'origin' ? undefined : function (v) { const u = $.setUrl(this.href, part, String(v)); if (u) this.href = u; });
  });
};
const Anchor = element('HTMLAnchorElement', 'a', 'href:u target download rel hreflang type ping referrerPolicy name charset coords rev shape', class extends HTMLElement {
  get text() { return this.textContent; } set text(v) { this.textContent = v; }
  get relList() { return cached(this, 'rel', () => new DOMTokenList(this, 'rel')); } set relList(v) { this.setAttribute('rel', v); }
  toString() { return this.href; }
});
urlParts(Anchor.prototype);
const Area = element('HTMLAreaElement', 'area', 'href:u target alt coords shape rel download ping referrerPolicy noHref:b', class extends HTMLElement { toString() { return this.href; } });
urlParts(Area.prototype);

const formOf = e => { const id = e.getAttribute('form'); if (id !== null && e.isConnected) { const f = e.getRootNode().getElementById(id); return f && f.localName === 'form' ? f : null; } return e.closest('form'); };
// ---- What fields accept ----
const DAY = 864e5, two = (n, k = 2) => String(n).padStart(k, '0');
const dayOf = (y, m, d) => { const t = new Date(0); t.setUTCFullYear(y, m - 1, d); return t.getTime(); };
const isDay = (y, m, d) => y > 0 && m > 0 && m < 13 && d > 0 && new Date(dayOf(y, m, d)).getUTCMonth() === m - 1;
// Monday of the first week of a year, the one with its first Thursday.
const firstWeek = y => { const t = dayOf(y, 1, 4); return t - (new Date(t).getUTCDay() + 6) % 7 * DAY; }, weeksIn = y => Math.round((firstWeek(y + 1) - firstWeek(y)) / DAY / 7);
const clock = m => m && +m[1] < 24 && +m[2] < 60 && +(m[3] || 0) < 60 ? ((+m[1] * 60 + +m[2]) * 60 + +(m[3] || 0)) * 1000 + +(m[4] || '').padEnd(3, '0') : NaN;
const clockText = t => { const s = Math.floor(t / 1000) % 60, ms = t % 1000; return `${two(Math.floor(t / 36e5))}:${two(Math.floor(t / 6e4) % 60)}${s || ms ? `:${two(s)}` : ''}${ms ? `.${two(ms, 3).replace(/0+$/, '')}` : ''}`; };
const dayText = t => { const d = new Date(t); return `${two(d.getUTCFullYear(), 4)}-${two(d.getUTCMonth() + 1)}-${two(d.getUTCDate())}`; };
// Text to number and back; what one step is, and where counting starts.
const KINDS = {
  number: { read: v => /^-?(\d+\.?\d*|\.\d+)(e[+-]?\d+)?$/i.test(v) && !v.endsWith('.') && isFinite(v) ? +v : NaN, write: String, step: 1, scale: 1, base: 0 },
  date: { read: v => { const m = /^(\d{4,6})-(\d\d)-(\d\d)$/.exec(v); return m && isDay(+m[1], +m[2], +m[3]) ? dayOf(+m[1], +m[2], +m[3]) : NaN; }, write: dayText, step: 1, scale: DAY, base: 0 },
  month: { read: v => { const m = /^(\d{4,6})-(\d\d)$/.exec(v); return m && isDay(+m[1], +m[2], 1) ? (+m[1] - 1970) * 12 + +m[2] - 1 : NaN; }, write: n => `${two(1970 + Math.floor(n / 12), 4)}-${two((n % 12 + 12) % 12 + 1)}`, step: 1, scale: 1, base: 0 },
  week: { read: v => { const m = /^(\d{4,6})-W(\d\d)$/.exec(v); return m && +m[1] > 0 && +m[2] > 0 && +m[2] <= weeksIn(+m[1]) ? firstWeek(+m[1]) + (+m[2] - 1) * 7 * DAY : NaN; }, write: t => { let y = new Date(t + 3 * DAY).getUTCFullYear(); return `${two(y, 4)}-W${two(Math.round((t - firstWeek(y)) / DAY / 7) + 1)}`; }, step: 1, scale: 7 * DAY, base: -3 * DAY },
  time: { read: v => clock(/^(\d\d):(\d\d)(?::(\d\d)(?:\.(\d{1,3}))?)?$/.exec(v)), write: t => clockText((t % DAY + DAY) % DAY), step: 60, scale: 1000, base: 0 },
  'datetime-local': { read: v => { const m = /^(\d{4,6}-\d\d-\d\d)[T ](\d\d):(\d\d)(?::(\d\d)(?:\.(\d{1,3}))?)?$/.exec(v); return m ? KINDS.date.read(m[1]) + clock([0, m[2], m[3], m[4], m[5]]) : NaN; }, write: t => `${dayText(t)}T${clockText((t % DAY + DAY) % DAY)}`, step: 60, scale: 1000, base: 0 },
};
KINDS.range = KINDS.number;
const kindOf = e => e.localName === 'input' && Object.hasOwn(KINDS, e.type) ? KINDS[e.type] : null;
const limit = (e, k, n) => { const v = e.getAttribute(n); return v === null ? NaN : k.read(v); };
const stepOf = (e, k) => { const v = e.getAttribute('step'); if (v !== null && v.trim().toLowerCase() === 'any') return 0; const n = v === null ? NaN : KINDS.number.read(v.trim()); return (n > 0 ? n : k.step) * k.scale; };
const stepBase = (e, k) => { for (const n of ['min', 'value']) { const v = limit(e, k, n); if (!isNaN(v)) return v; } return k.base; };
const isEmail = v => /^[\w.!#$%&'*+\/=?^`{|}~-]+@[a-z\d](?:[a-z\d-]{0,61}[a-z\d])?(?:\.[a-z\d](?:[a-z\d-]{0,61}[a-z\d])?)*$/i.test(v);
// What the value of a field is allowed to be, whatever was typed.
const sane = (e, v) => {
  const t = e.type, k = kindOf(e); if (t === 'email') { const l = v.replace(/[\r\n]/g, ''); return e.multiple ? l.split(',').map(x => x.trim()).join() : l.trim(); } if (t === 'url') return v.replace(/[\r\n]/g, '').trim(); if (t === 'color') return /^#[\da-f]{6}$/i.test(v) ? v.toLowerCase() : '#000000';
  if (t === 'range') { let n = KINDS.number.read(v); const lo = limit(e, k, 'min'), hi = limit(e, k, 'max'), a = isNaN(lo) ? 0 : lo, b = isNaN(hi) ? 100 : hi, s = stepOf(e, k); if (isNaN(n)) n = b < a ? a : a + (b - a) / 2; n = Math.max(a, Math.min(b < a ? a : b, n)); if (s) { const f = stepBase(e, k), q = Math.round((n - f) / s); n = +(f + q * s).toFixed(10); if (n > b) n -= s; } return String(n); }
  if (k) { const n = k.read(v); return isNaN(n) ? '' : t === 'datetime-local' ? k.write(n) : v; } return v;
};
const MAX_LENGTHS = /^(text|search|url|tel|email|password|textarea)$/;
class ValidityState {
  constructor(k = undefined, e) { if (k !== S) illegal(); hidden(this, S, e); }
  get valueMissing() {
    const e = this[S], t = e.type; if (t === 'radio') return !!e.name && radios(e).some(r => r.required) && !radios(e).some(r => r.checked); if (!e.hasAttribute('required')) return false; if (t === 'checkbox') return !e.checked;
    if (e.localName === 'select') { const o = Array.prototype.filter.call(e.options, x => x.selected); return !o.length || !e.multiple && !(e.size > 1) && o[0] === e.options[0] && o[0].parentNode === e && o[0].value === ''; }
    if (e.localName !== 'input' && e.localName !== 'textarea' || /^(hidden|range|color|submit|button|reset|image)$/.test(t)) return false; if (e.disabled || e.readOnly) return false; return t === 'file' ? !e.files.length : e.value === '';
  }
  get typeMismatch() { const e = this[S], v = e.value, t = e.type; if (!v || e.localName !== 'input') return false; return t === 'email' ? !(e.multiple ? v.split(',').every(isEmail) : isEmail(v)) : t === 'url' ? !$.url(v) : false; }
  get patternMismatch() {
    const e = this[S], p = e.localName === 'input' && /^(text|search|url|tel|email|password)$/.test(e.type) ? e.getAttribute('pattern') : null, v = p === null ? '' : e.value; if (!v) return false;
    const x = cached(e, 'p' + p, () => { try { new RegExp(p, 'v'); return new RegExp(`^(?:${p})$`, 'v'); } catch { return null; } }); return !!x && !(e.type === 'email' && e.multiple ? v.split(',').every(y => x.test(y)) : x.test(v));
  }
  get tooLong() { const e = this[S], n = +e.getAttribute('maxlength'); return e.hasAttribute('maxlength') && n >= 0 && MAX_LENGTHS.test(e.type) && typed.has(e) && e.value.length > n; }
  get tooShort() { const e = this[S], n = +e.getAttribute('minlength'), v = MAX_LENGTHS.test(e.type) && typed.has(e) ? e.value : ''; return v !== '' && n > 0 && v.length < n; }
  get rangeUnderflow() { const e = this[S], k = kindOf(e); if (!k) return false; const v = k.read(e.value), a = limit(e, k, 'min'), b = limit(e, k, 'max'); return e.type === 'time' && a > b ? v < a && v > b : v < a; }
  get rangeOverflow() { const e = this[S], k = kindOf(e); if (!k) return false; const v = k.read(e.value), a = limit(e, k, 'min'), b = limit(e, k, 'max'); return e.type === 'time' && a > b ? v < a && v > b : v > b; }
  get stepMismatch() { const e = this[S], k = kindOf(e), s = k ? stepOf(e, k) : 0; if (!s) return false; const v = k.read(e.value); if (isNaN(v)) return false; const q = (v - stepBase(e, k)) / s; return Math.abs(q - Math.round(q)) > (k === KINDS.number ? 1e-9 * Math.max(1, Math.abs(q)) : 1e-6); }
  get badInput() { const e = this[S], k = kindOf(e), v = k && e.type !== 'range' ? $.value(e) : ''; return v !== '' && isNaN(k.read(v)) && typed.has(e); }
  get customError() { const e = this[S]; return !!(e[CACHE] && e[CACHE].invalid); }
  get valid() { return !PROBLEMS.some(p => this[p]); }
}
const PROBLEMS = ['customError', 'badInput', 'valueMissing', 'typeMismatch', 'patternMismatch', 'tooLong', 'tooShort', 'rangeUnderflow', 'rangeOverflow', 'stepMismatch'];
tagged(ValidityState); define('ValidityState', ValidityState);
const typed = new WeakSet();
// What style sheets ask for and only scripts know. Pages do not see these attributes.
const marked = (e, name, v) => { if (v === null ? e.hasAttribute(name) : e.getAttribute(name) !== v) v === null ? e.removeAttribute(name) : e.setAttribute(name, v); };
const judged = e => { const v = e.validity; if (v) marked(e, 'data-fastshark-bad', v.customError || v.tooShort || v.tooLong || v.badInput ? '' : null); };
const usedOnce = e => { judged(e); marked(e, 'data-fastshark-touched', ''); };
const shownValue = (e, n) => { const v = e.getAttribute(n); return e.type === 'number' || e.type === 'range' ? v.replace('.', ',') : v; };
const SAY = {
  badInput: e => e.type === 'number' ? 'Írj be egy számot.' : 'Írj be egy érvényes értéket.', typeMismatch: e => e.type === 'email' ? 'Írj be egy e-mail-címet.' : 'Írj be egy webcímet.', patternMismatch: e => `A formátum nem megfelelő.${e.title ? ` ${e.title}` : ''}`,
  valueMissing: e => e.type === 'checkbox' ? 'Pipáld be, ha folytatni szeretnéd.' : e.type === 'radio' ? 'Válassz egyet a lehetőségek közül.' : e.localName === 'select' ? 'Válassz egy elemet a listából.' : e.type === 'file' ? 'Válassz egy fájlt.' : 'Töltsd ki ezt a mezőt.',
  tooLong: e => `Legfeljebb ${e.getAttribute('maxlength')} karakter lehet, most ${e.value.length}.`, tooShort: e => `Legalább ${e.getAttribute('minlength')} karakter kell, most ${e.value.length} van.`, rangeUnderflow: e => `Legalább ${shownValue(e, 'min')} legyen.`, rangeOverflow: e => `Legfeljebb ${shownValue(e, 'max')} lehet.`, stepMismatch: () => 'Ez az érték nem illik a megengedett lépésközhöz.',
};
const offBy = e => { if (e.hasAttribute('disabled')) return true; for (let f = e.closest('fieldset[disabled]'); f; f = f.parentElement && f.parentElement.closest('fieldset[disabled]')) { const l = Array.prototype.find.call(f.children, c => c.localName === 'legend'); if (!(l && l.contains(e)) && f !== e) return true; } return false; };
// What all fields of forms have in common.
class Field {
  get form() { return formOf(this); }
  get labels() { if (this.type === 'hidden') return null; const id = this.id; return listOf(NodeList, Array.prototype.filter.call(this.getRootNode().querySelectorAll('label'), l => l.contains(this) && !l.htmlFor || id && l.htmlFor === id)); }
  get willValidate() { const n = this.localName; return !(n === 'fieldset' || n === 'output' || n === 'object' || /^(hidden|reset|button)$/.test(this.type) || (n === 'input' || n === 'textarea') && this.hasAttribute('readonly') || offBy(this) || this.closest('datalist')); }
  get validity() { return cached(this, 'validity', () => new ValidityState(S, this)); }
  get validationMessage() { if (!this.willValidate) return ''; const v = this.validity; for (const p of PROBLEMS) if (v[p]) return p === 'customError' ? this[CACHE].invalid : SAY[p](this); return ''; }
  setCustomValidity(m) { need(arguments, 1); cached(this, 'invalid', () => ''); this[CACHE].invalid = `${m}`.replace(/\r\n?/g, '\n'); judged(this); }
  checkValidity() { return !this.willValidate || this.validity.valid || (dispatch(this, trust(new Event('invalid', { cancelable: true })), true), false); }
  reportValidity() { if (!this.willValidate || this.validity.valid) return true; if (dispatch(this, trust(new Event('invalid', { cancelable: true })), true)) { this.focus(); $.say(this.validationMessage); } return false; }
}
const field = c => { const all = Object.getOwnPropertyDescriptors(Field.prototype); for (const k in all) if (Object.hasOwn(c.prototype, k)) delete all[k]; Object.defineProperties(c.prototype, all); return c; };
const radios = e => Array.prototype.filter.call(e.getRootNode().querySelectorAll('input'), r => r.type === 'radio' && r.name === e.name && r.form === e.form);
const TYPES = 'hidden text search tel url email password date month week time datetime-local number range color checkbox radio file submit image reset button';
const typing = {
  get selectionStart() { return $.caret(this); }, set selectionStart(v) { $.setCaret(this, v); },
  get selectionEnd() { return $.caret(this, true); }, set selectionEnd(v) { $.setCaret(this, v); },
  get selectionDirection() { return $.caret(this, false, true) ? 'backward' : 'forward'; }, set selectionDirection(v) { this.setSelectionRange(this.selectionStart, this.selectionEnd, v); },
  setSelectionRange(a, b, way = undefined) { a = Math.min(a >>> 0, b >>> 0); if (way === 'backward') $.setCaret(this, a, b); else $.setCaret(this, b, a); },
  select() { $.focus(this); $.setCaret(this, this.value.length, 0); },
  setRangeText(t, a = this.selectionStart, b = this.selectionEnd) { const v = this.value; this.value = v.slice(0, a) + t + v.slice(b); },
};
const stepBy = (e, n) => {
  const k = kindOf(e), s = k ? stepOf(e, k) : 0; if (!s) throw new DOMException('This form element does not have an allowed value step.', 'InvalidStateError'); const lo = limit(e, k, 'min'), top = limit(e, k, 'max'), hi = isNaN(top) && k === KINDS.time ? DAY - 1 : top, f = stepBase(e, k); if (lo > hi) return;
  let v = k.read(e.value); if (isNaN(v)) v = 0; const from = v, q = (v - f) / s, whole = Math.abs(q - Math.round(q)) < 1e-7; v = whole ? v + n * s : f + (n > 0 ? Math.ceil(q) : Math.floor(q)) * s; if (v < lo) v = f + Math.ceil((lo - f) / s - 1e-9) * s; if (v > hi) v = f + Math.floor((hi - f) / s + 1e-9) * s;
  if (n > 0 && v < from || n < 0 && v > from) return; e.value = k.write(+v.toFixed(10));
};
const listOfFiles = madeList('FileList'), fileList = l => listOfFiles([...l]);
const takeFiles = (e, l) => { cached(e, 'files', () => null); const f = e[CACHE].files = fileList(l); $.shown(e, 'chosen', f.length === 0 ? null : f.length === 1 ? f[0].name : `${f.length} fájl`); };
const Input = element('HTMLInputElement', 'input', 'name placeholder accept alt autocomplete dirName formAction:u formMethod formTarget formNoValidate:b max min step pattern size:n src:u multiple:b readOnly:b required:b disabled:b maxLength:m minLength:m align formEnctype useMap defaultValue:s:value defaultChecked:b:checked width:n height:n', class extends HTMLElement {
  get type() { const t = (this.getAttribute('type') || 'text').toLowerCase(); return TYPES.split(' ').includes(t) ? t : 'text'; }
  set type(v) { this.setAttribute('type', v); }
  get value() { if (this.type === 'file') { const f = this.files[0]; return f ? 'C:\\fakepath\\' + f.name : ''; } const v = sane(this, $.value(this)); return v === '' && (this.type === 'checkbox' || this.type === 'radio') && !this.hasAttribute('value') ? 'on' : v; }
  set value(v) { v = v === null ? '' : String(v); if (this.type === 'file') { if (v) throw new DOMException("Failed to set the 'value' property on 'HTMLInputElement': This input element accepts a filename, which may only be programmatically set to the empty string.", 'InvalidStateError'); takeFiles(this, []); return; } /^(checkbox|radio|hidden|submit|button|reset|image)$/.test(this.type) ? this.setAttribute('value', v) : (typed.delete(this), $.setValue(this, sane(this, v.replace(/[\r\n]/g, ''))), known(this)); }
  get checked() { return $.flag(this, 'checked'); }
  set checked(v) { if (v && this.type === 'radio' && this.name) for (const r of radios(this)) if (r !== this) $.setFlag(r, 'checked', false); $.setFlag(this, 'checked', !!v); }
  get valueAsNumber() { const k = kindOf(this); return k ? k.read(this.value) : NaN; }
  set valueAsNumber(v) { const k = kindOf(this); if (!k) throw new DOMException("Failed to set the 'valueAsNumber' property on 'HTMLInputElement': This input element does not support Number values.", 'InvalidStateError'); v = +v; if (Math.abs(v) === Infinity) throw new TypeError('The value provided is infinite.'); this.value = isNaN(v) ? '' : k.write(v); }
  get valueAsDate() { const t = this.type; if (!/^(date|month|week|time)$/.test(t)) return null; const v = KINDS[t].read(this.value); return isNaN(v) ? null : new Date(t === 'month' ? dayOf(1970 + Math.floor(v / 12), (v % 12 + 12) % 12 + 1, 1) : v); }
  set valueAsDate(d) { const t = this.type; if (!/^(date|month|week|time)$/.test(t)) throw new DOMException("Failed to set the 'valueAsDate' property on 'HTMLInputElement': This input element does not support Date values.", 'InvalidStateError'); if (d !== null && !(d instanceof Date)) throw new TypeError('The provided value is not a Date.'); const v = d === null ? NaN : d.getTime(); this.value = isNaN(v) ? '' : KINDS[t].write(t === 'month' ? (d.getUTCFullYear() - 1970) * 12 + d.getUTCMonth() : t === 'week' ? v - ((new Date(v).getUTCDay() + 6) % 7) * DAY - v % DAY : v); }
  get files() { return this.type === 'file' ? cached(this, 'files', () => fileList([])) : null; }
  set files(l) { if (this.type === 'file' && l) takeFiles(this, l); }
  get list() { const id = this.getAttribute('list'); return id ? doc.getElementById(id) : null; }
  stepUp(n = 1) { stepBy(this, Math.trunc(n)); }
  stepDown(n = 1) { stepBy(this, -Math.trunc(n)); }
  showPicker() { if (this.disabled || this.readOnly) throw new DOMException("Failed to execute 'showPicker' on 'HTMLInputElement': HTMLInputElement::showPicker() cannot be used on immutable controls.", 'InvalidStateError'); if (!$.activeNow()) throw new DOMException("Failed to execute 'showPicker' on 'HTMLInputElement': HTMLInputElement::showPicker() requires a user gesture.", 'NotAllowedError'); showPanel(this); }
});
mix(Input, typing);
const TextArea = element('HTMLTextAreaElement', 'textarea', 'name placeholder autocomplete dirName rows:n cols:n wrap readOnly:b required:b disabled:b maxLength:m minLength:m', class extends HTMLElement {
  get type() { return 'textarea'; }
  get value() { return $.value(this).replace(/\r\n?/g, '\n'); }
  set value(v) { typed.delete(this); $.setValue(this, v === null ? '' : String(v)); known(this); }
  get defaultValue() { return this.textContent; } set defaultValue(v) { this.textContent = v; }
  get textLength() { return this.value.length; }
});
mix(TextArea, typing);
element('HTMLButtonElement', 'button', 'name value disabled:b formAction:u formMethod formEnctype formTarget formNoValidate:b', class extends HTMLElement {
  get type() { const t = (this.getAttribute('type') || '').toLowerCase(); return t === 'button' || t === 'reset' ? t : 'submit'; }
  set type(v) { this.setAttribute('type', v); }
});
const Option = element('HTMLOptionElement', 'option', 'disabled:b defaultSelected:b:selected', class extends HTMLElement {
  get value() { const v = this.getAttribute('value'); return v === null ? this.text : v; }
  set value(v) { this.setAttribute('value', v); }
  get text() { return this.textContent.replace(/[\t\n\f\r ]+/g, ' ').trim(); } set text(v) { this.textContent = v; }
  get label() { return this.getAttribute('label') || this.text; } set label(v) { this.setAttribute('label', v); }
  get selected() { const s = this.closest('select'); return s && !s.multiple ? s.options[s.selectedIndex] === this : $.flag(this, 'selected'); }
  set selected(v) { const s = this.closest('select'); if (s && !s.multiple) { for (const o of s.options) $.setFlag(o, 'selected', v ? o === this : o !== this && $.flag(o, 'selected')); } else $.setFlag(this, 'selected', !!v); }
  get index() { const s = this.closest('select'); return s ? Array.prototype.indexOf.call(s.options, this) : 0; }
  get form() { return formOf(this); }
});
element('HTMLSelectElement', 'select', 'name multiple:b required:b disabled:b size:n autocomplete', class extends HTMLElement {
  get type() { return this.multiple ? 'select-multiple' : 'select-one'; }
  get options() {
    return cached(this, 'options', () => {
      const l = $.live(this, 'option', HTMLOptionsCollection.prototype), s = this;
      hidden(l, OWNER, s); return l;
    });
  }
  get length() { return this.options.length; }
  set length(n) { const o = this.options; for (let i = o.length; i-- > n;) o[i].remove(); }
  get selectedOptions() { return Array.prototype.filter.call(this.options, o => o.selected); }
  get selectedIndex() { return $.selected(this); }
  set selectedIndex(i) { Array.prototype.forEach.call(this.options, (o, j) => $.setFlag(o, 'selected', i === j)); if (+i < 0) $.setValue(this, ''); else $.setValue(this, null); }
  get value() { const o = this.options[this.selectedIndex]; return o ? o.value : ''; }
  set value(v) { this.selectedIndex = Array.prototype.findIndex.call(this.options, o => o.value === String(v)); }
  add(o, before) { this.insertBefore(o, typeof before === 'number' ? this.options[before] || null : before || null); }
  remove(i) { if (i === undefined) childMethods.remove.call(this); else if (this.options[i]) this.options[i].remove(); }
  item(i) { return this.options[i] || null; }
  namedItem(n) { return Array.prototype.find.call(this.options, o => o.id === n || o.getAttribute('name') === n) || null; }
  showPicker() { if (!$.activeNow()) throw new DOMException("Failed to execute 'showPicker' on 'HTMLSelectElement': HTMLSelectElement::showPicker() requires a user gesture.", 'NotAllowedError'); $.openChoice(this); }
  [Symbol.iterator]() { return this.options[Symbol.iterator](); }
});
element('HTMLOptGroupElement', 'optgroup', 'label disabled:b');
element('HTMLLabelElement', 'label', 'htmlFor:s:for', class extends HTMLElement {
  get control() { return this.htmlFor ? doc.getElementById(this.htmlFor) : this.querySelector('input:not([type=hidden]),select,textarea,button'); }
  get form() { const c = this.control; return c && c.form; }
});
element('HTMLFieldSetElement', 'fieldset', 'name disabled:b', class extends HTMLElement { get elements() { return this.querySelectorAll('input,select,textarea,button,fieldset,output,object'); } get type() { return 'fieldset'; } });
element('HTMLLegendElement', 'legend', 'align');
element('HTMLOutputElement', 'output', 'name', class extends HTMLElement { get value() { return this.textContent; } set value(v) { cached(this, 'usual', () => this.textContent); this.textContent = v; } get type() { return 'output'; } get defaultValue() { return this[CACHE]?.usual ?? this.textContent; } set defaultValue(v) { if (this[CACHE]?.usual !== undefined) this[CACHE].usual = String(v); else this.textContent = v; } });
for (const n of ['Input', 'TextArea', 'Button', 'Select', 'FieldSet', 'Output']) field(window[`HTML${n}Element`]);
// Tells the fields that are not in order, and who did not object to a message.
const problems = f => [...f.elements].filter(e => e.willValidate && !e.validity.valid).map(e => [e, dispatch(e, trust(new Event('invalid', { cancelable: true })), true)]);
const Form = element('HTMLFormElement', 'form', 'name target enctype encoding:s:enctype acceptCharset:s:accept-charset autocomplete noValidate:b rel', class extends HTMLElement {
  get action() { const v = this.getAttribute('action'); const u = $.url(v || doc.URL, doc.baseURI); return u ? u[0] : v; }
  set action(v) { this.setAttribute('action', v); }
  get method() { const m = (this.getAttribute('method') || 'get').toLowerCase(); return m === 'post' || m === 'dialog' ? m : 'get'; }
  set method(v) { this.setAttribute('method', v); }
  get elements() {
    return $.live(this, null, HTMLFormControlsCollection.prototype);
  }
  get length() { return this.elements.length; }
  submit() { sends(this, this); }
  requestSubmit(by) { submitForm(this, by || null); }
  reset() { if (dispatch(this, new Event('reset', { bubbles: true, cancelable: true }))) { for (const e of this.elements) if (e.type === 'file') takeFiles(e, []); $.reset(this); } }
  checkValidity() { return !problems(this).length; }
  reportValidity() { const bad = problems(this), first = bad.find(x => x[1]); if (first) { first[0].focus(); $.say(first[0].validationMessage); } return !bad.length; }
  [Symbol.iterator]() { return this.elements[Symbol.iterator](); }
});
$.formNames(Form.prototype);

const Image_ = element('HTMLImageElement', 'img', 'alt src:u srcset sizes loading decoding crossOrigin:c useMap isMap:b referrerPolicy fetchPriority name align border hspace:n vspace:n longDesc:u lowsrc:u', class extends HTMLElement {
  get width() { const v = parseInt(this.getAttribute('width')); return $.isRendered(this) ? this.offsetWidth : isNaN(v) ? this.naturalWidth : v; }
  set width(v) { this.setAttribute('width', v); }
  get height() { const v = parseInt(this.getAttribute('height')); return $.isRendered(this) ? this.offsetHeight : isNaN(v) ? this.naturalHeight : v; }
  set height(v) { this.setAttribute('height', v); }
  get naturalWidth() { return $.image(this)[1]; }
  get naturalHeight() { return $.image(this)[2]; }
  get complete() { return $.image(this)[0]; }
  get currentSrc() { return $.imageAddress(this); }
  get x() { return this.getBoundingClientRect().left + window.scrollX; } get y() { return this.getBoundingClientRect().top + window.scrollY; }
  decode() { return this.complete ? this.naturalWidth ? Promise.resolve() : Promise.reject(new DOMException('The source image cannot be decoded.', 'EncodingError')) : new Promise((ok, no) => { this.addEventListener('load', () => ok(), { once: true }); this.addEventListener('error', () => no(new DOMException('The source image cannot be decoded.', 'EncodingError')), { once: true }); }); }
});
const factory = (name, make, proto) => { const f = called(function Factory(...a) { return make(...a); }, name); f.prototype = proto; Object.defineProperty(f, 'prototype', { writable: false }); define(name, f); };
factory('Image', (w, h) => { const i = doc.createElement('img'); if (w !== undefined) i.width = w; if (h !== undefined) i.height = h; return i; }, Image_.prototype);
factory('Option', (text, value, def, sel) => { const o = doc.createElement('option'); if (text !== undefined) o.text = text; if (value !== undefined) o.value = value; if (def) o.setAttribute('selected', ''); if (sel) o.selected = true; return o; }, Option.prototype);

// ---- Style sheets and their rules ----
const RULE = $.shared('rule'), SHEET = $.shared('sheet');
const listClass = name => { const C = { [name]: class { constructor() { illegal(); } item(i) { return this[i >>> 0] || null; } } }[name]; hidden(C.prototype, Symbol.iterator, Array.prototype.values); return C; };
const CSSRuleList = listClass('CSSRuleList'), StyleSheetList = listClass('StyleSheetList'); counted(CSSRuleList, StyleSheetList);
const listOf = (C, all) => $.disguise(Object.setPrototypeOf([...all], C.prototype));
const slipIn = (l, i, x) => { for (let k = l.length; k > i; k--) l[k] = l[k - 1]; l[i] = x; }, takeOut = (l, i) => { const x = l[i]; for (let k = i; k < l.length - 1; k++) l[k] = l[k + 1]; l.length--; return x; };
class MediaList {
  constructor(k = undefined, text, changed) { if (k !== S) illegal(); hidden(this, S, { all: [], changed }); MediaList.read(this, text); }
  static read(l, text) { const s = l[S]; for (let i = 0; i < s.all.length; i++) delete l[i]; s.all = splitTop(text).map(tidyMedia).filter(Boolean); s.all.forEach((x, i) => { l[i] = x; }); }
  get mediaText() { return this[S].all.join(', '); } set mediaText(v) { MediaList.read(this, v === null ? '' : `${v}`); this[S].changed(); }
  get length() { return this[S].all.length; } item(i) { const x = this[S].all[i >>> 0]; return x === undefined ? null : x; } toString() { return this.mediaText; }
  appendMedium(m) { m = tidyMedia(`${m}`); const { all } = this[S]; if (!m || all.includes(m)) return; MediaList.read(this, [...all, m].join()); this[S].changed(); }
  deleteMedium(m) { m = tidyMedia(`${m}`); const { all } = this[S]; if (!all.includes(m)) throw new DOMException(`Failed to delete '${m}'.`, 'NotFoundError'); MediaList.read(this, all.filter(x => x !== m).join()); this[S].changed(); }
}
hidden(MediaList.prototype, Symbol.iterator, Array.prototype.values);
// Cuts at commas that are not inside of brackets or quotes.
const splitTop = (t, at = ',') => { const out = []; let depth = 0, quote = '', from = 0; for (let i = 0; i < t.length; i++) { const c = t[i]; if (quote) { if (c === '\\') i++; else if (c === quote) quote = ''; } else if (c === '"' || c === "'") quote = c; else if ('([{'.includes(c)) depth++; else if (')]}'.includes(c)) depth--; else if (c === at && depth <= 0) { out.push(t.slice(from, i)); from = i + 1; } } out.push(t.slice(from)); return out; };
const squeeze = t => t.trim().replace(/\s+/g, ' ');
const tidyMedia = t => { t = squeeze(t); if (!t) return ''; const ok = /^(?:(?:not|only) )?[a-z][\w-]*(?: and (?:not )?\(.*\))*$/i.test(t) || /^(?:not )?\(.*\)(?: (?:and|or) (?:not )?\(.*\))*$/i.test(t); if (!ok) return 'not all'; return t.replace(/^[\w -]+?(?=$| and )/, x => x.toLowerCase()).replace(/\(\s*([\w-]+)\s*:\s*([^()]*?)\s*\)/g, (x, n, v) => `(${n.toLowerCase()}: ${v})`).replace(/^all and /, ''); };
// A selector as browsers write it, or null.
const tidySelector = t => {
  t = `${t}`.trim(); if (!t || !$.isSelector(t)) return null; let out = '', i = 0; const parts = t.match(/"(?:\\.|[^"])*"|'(?:\\.|[^'])*'|\\(?:[\da-f]{1,6}\s?|.)|\s*[>+~,]\s*|\s+|[()[\]]|[^\s>+~,()[\]"'\\]+/gis) || []; let box = 0, round = 0;
  for (const p of parts) {
    if (box) { if (p === ']') box--; out += p === ']' ? p : p.trim(); continue; } if (p === '[') { box++; out += p; continue; } if (p === '(') round++; if (p === ')') { round--; out = out.trimEnd(); }
    const s = p.trim(); if (!s) out += out.endsWith('(') || out.endsWith(' ') ? '' : ' '; else if (s === ',') out = `${out.trimEnd()}, `; else if (/^[>+~]$/.test(s) && !/:nth-[\w-]*\([^)]*$/i.test(out)) out = out.trim() ? `${out.trimEnd()} ${s} ` : `${s} `; else out += /^[>+~]$/.test(s) ? p : p;
  }
  return out.trim().replace(/\[\s*([^\s=~|^$*\]]+)\s*([~|^$*]?=)\s*([^"'\s\]]+)\s*(?:([is])\s*)?\]/gi, (x, n, op, v, f) => `[${n}${op}"${v}"${f ? ` ${f}` : ''}]`).replace(/(^|[^:]):(before|after|first-line|first-letter)\b/gi, (x, a, n) => `${a}::${n.toLowerCase()}`).replace(/(^|[\s>+~(,])\*(?=[.#:[])/g, '$1');
};
// What stands between the outer brackets, and before them.
const headOf = t => { const i = t.indexOf('{'); return i < 0 ? t.replace(/;\s*$/, '') : t.slice(0, i); }, bodyOf = t => { const i = t.indexOf('{'), j = t.lastIndexOf('}'); return i < 0 ? '' : t.slice(i + 1, j > i ? j : undefined); };
class CSSRule {
  constructor(k = undefined, text, sheet, parent) { if (k !== S) illegal(); hidden(this, RULE, { text, sheet, parent, own: false }); }
  get type() { const f = factOf(this, 'type'); return f ? f.call(this) : 0; } get parentRule() { return this[RULE].parent; } get parentStyleSheet() { return this[RULE].parent ? this[RULE].parent.parentStyleSheet : this[RULE].sheet; }
  get cssText() { const f = factOf(this, 'cssText'); return f ? f.call(this) : squeeze(this[RULE].text); } set cssText(v) {}
}
// What each kind of rule answers; only the common class has the accessors.
const RULE_FACTS = new Map(), factOf = (r, k) => { for (let p = Object.getPrototypeOf(r); p; p = Object.getPrototypeOf(p)) { const f = RULE_FACTS.get(p); if (f && f[k]) return f[k]; } return null; };
constants(CSSRule, { STYLE_RULE: 1, CHARSET_RULE: 2, IMPORT_RULE: 3, MEDIA_RULE: 4, FONT_FACE_RULE: 5, PAGE_RULE: 6, MARGIN_RULE: 9, NAMESPACE_RULE: 10, KEYFRAMES_RULE: 7, KEYFRAME_RULE: 8, COUNTER_STYLE_RULE: 11, SUPPORTS_RULE: 12, FONT_FEATURE_VALUES_RULE: 14 });
// The rule is no longer what the source says, nor is anything around it.
const ruleChanged = r => { for (let x = r; x; x = x[RULE].parent) x[RULE].own = true; const sheet = r.parentStyleSheet; if (sheet) CSSStyleSheet.changed(sheet); };
const sourceOf = r => r[RULE].own ? r.cssText : r[RULE].text;
// The declarations live in an element that is not part of any page.
const RULE_OF = new WeakMap();
const PARENTS = new WeakMap();
const styleOfRule = r => { const o = r[RULE]; if (!o.style) { const e = doc.createElement('i'), t = bodyOf(o.text); e.style.cssText = r instanceof CSSNestedDeclarations ? o.text : t.includes('{') ? firstOf($.splitRules(t, true)) : t; if (r instanceof CSSPositionTryRule) onlyPlaces(e.style); o.style = e.style; o.holder = e; PARENTS.set(o.style, r); RULE_OF.set(e, r); $.watchStyle(e); } return o.style; };
$.ruleStyle = e => { const r = RULE_OF.get(e); if (!r) return; if (r instanceof CSSPositionTryRule) onlyPlaces(e.style); ruleChanged(r); };
// What a style rule says before the rules in it.
const firstOf = all => all.length && all[0][0] === ';' ? all[0].slice(1) : '';
const TRY_WORDS = /^((min-|max-)?(width|height|inline-size|block-size)|top|right|bottom|left|(inset|margin)(-.+)?|(align|justify|place)-self|position-(anchor|area))$/;
const onlyPlaces = s => { for (let i = s.length; i--;) if (!TRY_WORDS.test(s[i])) s.removeProperty(s[i]); };
const isNested = r => { for (; r; r = r[RULE].parent) if (r instanceof CSSStyleRule) return true; return false; };
const block = style => { const t = style.cssText; return t ? `{ ${t} }` : '{ }'; };
const styled = (C, more) => { accessor(C.prototype, 'style', function () { return styleOfRule(this); }, function (v) { styleOfRule(this).cssText = v; }); return C; };
const groupList = o => { if (o.list) return o.list; const inner = isNested(o.self), all = $.splitRules(bodyOf(o.text), inner); if (o.self instanceof CSSStyleRule && all.length && all[0][0] === ';') all.shift(); return o.list = listOf(CSSRuleList, all.map(t => t[0] === ';' ? declarationsOf(t.slice(1), o.sheet, o.self) : ruleOf(t, o.sheet, o.self)).filter(Boolean)); };
const declarationsOf = (t, sheet, parent) => { const r = new CSSNestedDeclarations(S, t.trim(), sheet, parent); return styleOfRule(r).length ? r : null; };
class CSSGroupingRule extends CSSRule {
  constructor(...a) { super(...a); this[RULE].self = this; }
  get cssRules() { return groupList(this[RULE]); }
  insertRule(t, i = 0) { need(arguments, 1); const o = this[RULE]; i = addRule(groupList(o), `${t}`, i >>> 0, o.sheet, this); ruleChanged(this); return i; }
  deleteRule(i) { need(arguments, 1); dropRule(groupList(this[RULE]), i >>> 0); ruleChanged(this); }
}
const addRule = (l, t, i, sheet, parent) => {
  if (i > l.length) throw new DOMException(`Failed to execute 'insertRule': The index provided (${i}) is larger than the maximum index (${l.length}).`, 'IndexSizeError'); if (/^\s*@(import|namespace|layer)[^{;]*$/i.test(t)) t += ';'; const all = $.splitRules(t); if (parent && all.length === 1 && /^@(import|namespace)/i.test(all[0])) throw new DOMException("Failed to execute 'insertRule': Failed to insert the rule.", 'HierarchyRequestError'); const r = all.length === 1 && all[0].includes('{') ? ruleOf(all[0], sheet, parent) : all.length && all[0][0] === '@' ? ruleOf(all[0], sheet, parent) : isNested(parent) ? declarationsOf(t, sheet, parent) : null; if (!r) throw new DOMException(`Failed to execute 'insertRule': Failed to parse the rule '${t}'.`, 'SyntaxError');
  const early = x => x instanceof CSSImportRule || x instanceof CSSNamespaceRule, hier = () => { throw new DOMException("Failed to execute 'insertRule': Failed to insert the rule.", 'HierarchyRequestError'); };
  if (early(r)) { if (parent || Array.prototype.slice.call(l, 0, i).some(x => !(x instanceof CSSImportRule || x instanceof CSSLayerStatementRule || x instanceof CSSNamespaceRule && r instanceof CSSNamespaceRule))) hier(); if (r instanceof CSSNamespaceRule && Array.prototype.some.call(l, x => !early(x))) throw new DOMException('Failed to insert the rule.', 'InvalidStateError'); } else if (l[i] && early(l[i]) && !(r instanceof CSSLayerStatementRule)) hier();
  slipIn(l, i, r); return i;
};
const dropRule = (l, i) => { if (i >= l.length) throw new DOMException(`Failed to execute 'deleteRule': The index provided (${i}) is larger than the maximum index (${l.length - 1}).`, 'IndexSizeError'); const r = takeOut(l, i); r[RULE].parent = r[RULE].sheet = null; return r; };
const inside = l => l.length ? `{\n${Array.prototype.map.call(l, r => `  ${r.cssText.replace(/\n/g, '\n  ')}`).join('\n')}\n}` : '{\n}';
class CSSStyleRule extends CSSGroupingRule {
  get type() { return 1; }
  get selectorText() { const o = this[RULE]; if (!o.selector) { o.selector = tidySelector(headOf(o.text)) || squeeze(headOf(o.text)); if (isNested(o.parent)) o.selector = splitTop(o.selector).map(x => x.includes('&') ? x.trim() : `& ${x.trim()}`).join(', '); } return o.selector; } set selectorText(v) { const s = tidySelector(v); if (s) { styleOfRule(this); this[RULE].selector = s; ruleChanged(this); } }
  get cssText() { const l = this.cssRules, own = styleOfRule(this); return `${this.selectorText} ${l.length ? own.length ? `{\n  ${own.cssText}\n${inside(l).slice(2)}` : inside(l) : block(own)}`; } set cssText(v) {}
}
styled(CSSStyleRule); alike(CSSStyleRule, CSSGroupingRule, 'cssRules insertRule deleteRule');
class CSSNestedDeclarations extends CSSRule { get cssText() { return styleOfRule(this).cssText; } set cssText(v) {} }
styled(CSSNestedDeclarations);
class CSSConditionRule extends CSSGroupingRule { get conditionText() { return squeeze(headOf(this[RULE].text).replace(/^@[\w-]+/, '')); } }
class CSSMediaRule extends CSSConditionRule {
  get type() { return 4; } get media() { const o = this[RULE]; return o.media || (o.media = new MediaList(S, headOf(o.text).replace(/^@media/i, ''), () => ruleChanged(this))); } set media(v) { this.media.mediaText = v; }
  get conditionText() { return this.media.mediaText; } get matches() { return $.media(this.conditionText); } get cssText() { return `@media ${this.conditionText} ${inside(this.cssRules)}`; } set cssText(v) {}
}
class CSSSupportsRule extends CSSConditionRule { get type() { return 12; } get matches() { return $.supports(this.conditionText); } get cssText() { return `@supports ${this.conditionText} ${inside(this.cssRules)}`; } set cssText(v) {} }
class CSSContainerRule extends CSSConditionRule { get conditions() { return Object.freeze(splitTop(super.conditionText).map(t => { t = t.trim(); const m = /^(?!not\b|style\()([\w-]+)(?=\s|$)/i.exec(t), name = m ? m[1] : ''; return Object.freeze({ name, query: t.slice(name.length).trim() }); })); } get containerName() { const m = /^(?!not\b|style\()([\w-]+)(?=\s|$)/i.exec(super.conditionText); return m ? m[1] : ''; } get containerQuery() { return super.conditionText.slice(this.containerName.length).trim(); } get cssText() { return `@container ${this.conditionText} ${inside(this.cssRules)}`; } set cssText(v) {} }
class CSSLayerBlockRule extends CSSGroupingRule { get name() { return squeeze(headOf(this[RULE].text).replace(/^@layer/i, '')); } get cssText() { return `@layer ${this.name ? `${this.name} ` : ''}${inside(this.cssRules)}`; } set cssText(v) {} }
class CSSLayerStatementRule extends CSSRule { get nameList() { return Object.freeze(squeeze(headOf(this[RULE].text).replace(/^@layer/i, '')).split(/\s*,\s*/)); } get cssText() { return `@layer ${this.nameList.join(', ')};`; } set cssText(v) {} }
class CSSScopeRule extends CSSGroupingRule { get start() { const m = /^@scope\s*\(([^)]*)\)/i.exec(headOf(this[RULE].text)); return m ? m[1].trim() : null; } get end() { const m = /\bto\s*\(([^)]*)\)/i.exec(headOf(this[RULE].text)); return m ? m[1].trim() : null; } get cssText() { return `${squeeze(headOf(this[RULE].text))} ${inside(this.cssRules)}`; } set cssText(v) {} }
class CSSStartingStyleRule extends CSSGroupingRule { get cssText() { return `@starting-style ${inside(this.cssRules)}`; } set cssText(v) {} }
const keyText = t => { const l = `${t}`.split(',').map(x => { x = x.trim().toLowerCase(); if (x === 'from') return '0%'; if (x === 'to') return '100%'; const m = /^\+?(\d*\.?\d+(?:e[+-]?\d+)?)%$/.exec(x); return m && +m[1] <= 100 ? `${+m[1]}%` : null; }); return l.length && l.every(Boolean) ? l.join(', ') : null; };
class CSSKeyframeRule extends CSSRule {
  get type() { return 8; } get keyText() { const o = this[RULE]; return o.key || (o.key = keyText(headOf(o.text))); } set keyText(v) { const k = keyText(v); if (!k) throw new DOMException(`Failed to set the 'keyText' property on 'CSSKeyframeRule': The key '${v}' is invalid and cannot be parsed`, 'SyntaxError'); styleOfRule(this); this[RULE].key = k; ruleChanged(this); }
  get cssText() { return `${this.keyText} ${block(styleOfRule(this))}`; } set cssText(v) {}
}
styled(CSSKeyframeRule);
const frameOf = (t, o) => /\{/.test(t) && keyText(headOf(t)) ? new CSSKeyframeRule(S, t, o.sheet, o.self) : null;
const findFrame = (r, k) => { k = keyText(k); const l = r.cssRules; if (k) for (let i = l.length; i--;) if (l[i].keyText === k) return i; return -1; };
class CSSKeyframesRule extends CSSRule {
  constructor(...a) {
    super(...a); const o = this[RULE]; o.name = squeeze(headOf(o.text).replace(/^@(-webkit-)?keyframes/i, '')).replace(/^(["'])(.*)\1$/, '$2'); o.list = null;
    return o.self = new Proxy(this, { get: (t, k, r) => typeof k === 'string' && /^\d+$/.test(k) ? t.cssRules[k] : Reflect.get(t, k, t), has: (t, k) => typeof k === 'string' && /^\d+$/.test(k) ? k in t.cssRules : Reflect.has(t, k), set: (t, k, v) => Reflect.set(t, k, v, t) });
  }
  get type() { return 7; } get length() { return this.cssRules.length; }
  get name() { return this[RULE].name; } set name(v) { this.cssRules; this[RULE].name = `${v}`; ruleChanged(this); }
  get cssRules() { const o = this[RULE]; return o.list || (o.list = listOf(CSSRuleList, $.splitRules(bodyOf(o.text)).map(t => frameOf(t, o)).filter(Boolean))); }
  appendRule(t) { const all = $.splitRules(`${t}`), r = all.length === 1 ? frameOf(all[0], this[RULE]) : null; if (!r) return; const l = this.cssRules; l[l.length] = r; ruleChanged(this); }
  deleteRule(k) { const i = findFrame(this, k); if (i >= 0) { const r = takeOut(this.cssRules, i); r[RULE].parent = r[RULE].sheet = null; ruleChanged(this); } } findRule(k) { const i = findFrame(this, k); return i < 0 ? null : this.cssRules[i]; }
  get cssText() { const n = this.name; return `@keyframes ${/^-?[_a-zA-Z\u0080-\uFFFF][\w\u0080-\uFFFF-]*$/.test(n) && !/^(none|initial|inherit|unset|revert|default|revert-layer)$/i.test(n) ? n : JSON.stringify(n)} { \n${Array.prototype.map.call(this.cssRules, r => `  ${r.cssText}\n`).join('')}}`; } set cssText(v) {}
}
// `@font-face` and the like: names that no element knows.
class CSSFontFaceDescriptors {
  constructor(k, r) { if (k !== S) illegal(); const all = new Map(); for (const d of splitTop(bodyOf(r[RULE].text), ';')) { const i = d.indexOf(':'); if (i > 0) all.set(d.slice(0, i).trim().toLowerCase(), squeeze(d.slice(i + 1)).replace(/url\(\s*([^"'\s)][^)]*?)\s*\)/gi, 'url("$1")')); } hidden(this, S, { all, r }); [...all.keys()].forEach((n, i) => { this[i] = n; }); }
  get length() { return this[S].all.size; } item(i) { return [...this[S].all.keys()][i] || ''; } getPropertyValue(n) { return this[S].all.get(`${n}`.toLowerCase()) || ''; } getPropertyPriority() { return ''; } get parentRule() { return this[S].r; }
  setProperty(n, v) { const { all, r } = this[S]; v = `${v}`.trim(); if (v) all.set(`${n}`.toLowerCase(), v); else all.delete(`${n}`.toLowerCase()); ruleChanged(r); } removeProperty(n) { const v = this.getPropertyValue(n); this[S].all.delete(`${n}`.toLowerCase()); ruleChanged(this[S].r); return v; }
  get cssText() { return [...this[S].all].map(p => `${p[0]}: ${p[1]};`).join(' '); }
}
for (const n of 'src font-family font-style font-weight font-stretch font-display unicode-range size-adjust ascent-override descent-override line-gap-override font-feature-settings font-variation-settings'.split(' ')) for (const k of new Set([n, n.replace(/-(\w)/g, (x, c) => c.toUpperCase())])) accessor(CSSFontFaceDescriptors.prototype, k, function () { return this.getPropertyValue(n); }, function (v) { this.setProperty(n, v); });
const described = (name, at, type) => { const C = { [name]: class extends CSSRule { get type() { return type; } get style() { const o = this[RULE]; return o.style || (o.style = new CSSFontFaceDescriptors(S, this)); } get cssText() { return `${squeeze(headOf(this[RULE].text))} ${block(this.style)}`; } set cssText(v) {} } }[name]; return C; };
const CSSFontFaceRule = described('CSSFontFaceRule', 'font-face', 5), CSSPageRule = described('CSSPageRule', 'page', 6), CSSCounterStyleRule = described('CSSCounterStyleRule', 'counter-style', 11), CSSPropertyRule = described('CSSPropertyRule', 'property', 0);
accessor(CSSPageRule.prototype, 'selectorText', function () { return squeeze(headOf(this[RULE].text).replace(/^@page/i, '')); });
for (const n of 'system symbols additive-symbols negative prefix suffix range pad speak-as fallback'.split(' ')) accessor(CSSCounterStyleRule.prototype, n.replace(/-(\w)/g, (x, c) => c.toUpperCase()), function () { return this.style.getPropertyValue(n); }, function (v) { this.style.setProperty(n, v); });
for (const C of [CSSCounterStyleRule, CSSPropertyRule]) accessor(C.prototype, 'name', function () { return squeeze(headOf(this[RULE].text).replace(/^@[\w-]+/, '')); });
getters(CSSPropertyRule.prototype, { syntax() { return this.style.getPropertyValue('syntax').replace(/^["']|["']$/g, ''); }, inherits() { return this.style.getPropertyValue('inherits') === 'true'; }, initialValue() { return this.style.getPropertyValue('initial-value') || null; } });
class CSSPositionTryDescriptors extends $.CSSStyleDeclaration {}
for (const n of 'top right bottom left width height inline-size block-size inset inset-block inset-block-start inset-block-end inset-inline inset-inline-start inset-inline-end margin margin-top margin-right margin-bottom margin-left margin-block margin-block-start margin-block-end margin-inline margin-inline-start margin-inline-end min-width min-height min-inline-size min-block-size max-width max-height max-inline-size max-block-size align-self justify-self place-self position-anchor position-area'.split(' ')) for (const k of new Set([n, n.replace(/-(\w)/g, (x, c) => c.toUpperCase())])) accessor(CSSPositionTryDescriptors.prototype, k, function () { return this.getPropertyValue(n); }, function (v) { this.setProperty(n, v); });
class CSSPositionTryRule extends CSSRule { get name() { return squeeze(headOf(this[RULE].text).replace(/^@[\w-]+/, '')); } get style() { const o = this[RULE]; return o.typed || (o.typed = Object.setPrototypeOf(styleOfRule(this), CSSPositionTryDescriptors.prototype)); } set style(v) { this.style.cssText = v; } get cssText() { return `@position-try ${this.name} ${block(this.style)}`; } set cssText(v) {} }
// Rules whose declarations no element knows.
const saidIn = (r, n) => { const o = r[RULE]; if (!o.parts) o.parts = new Map(splitTop(bodyOf(o.text), ';').map(d => { const i = d.indexOf(':'); return i > 0 ? [d.slice(0, i).trim().toLowerCase(), squeeze(d.slice(i + 1))] : null; }).filter(Boolean)); return o.parts.get(n) || ''; };
const families = t => splitTop(t).map(x => { x = squeeze(x); const m = /^(["'])(.*)\1$/.exec(x); return m && /^[a-z_][\w-]*$/i.test(m[2]) ? m[2] : m ? `"${m[2]}"` : x; }).join(', ');
const colorText = c => { const e = doc.createElement('i'); e.style.color = c; return e.style.color || c; };
class CSSFontPaletteValuesRule extends CSSRule {
  get name() { return squeeze(headOf(this[RULE].text).replace(/^@[\w-]+/, '')); } get fontFamily() { return families(saidIn(this, 'font-family')); } get basePalette() { return saidIn(this, 'base-palette'); }
  get overrideColors() { return splitTop(saidIn(this, 'override-colors')).map(squeeze).filter(Boolean).map(x => { const i = x.indexOf(' '); return `${x.slice(0, i)} ${colorText(x.slice(i + 1))}`; }).join(', '); }
  get cssText() { const l = [['font-family', this.fontFamily], ['base-palette', this.basePalette], ['override-colors', this.overrideColors]].filter(p => p[1]).map(p => `${p[0]}: ${p[1]};`).join(' '); return `@font-palette-values ${this.name} { ${l}${l ? ' ' : ''}}`; } set cssText(v) {}
}
class CSSViewTransitionRule extends CSSRule {
  get navigation() { return saidIn(this, 'navigation').toLowerCase(); } get types() { const o = this[RULE]; return o.types || (o.types = Object.freeze(saidIn(this, 'types').split(' ').filter(x => x && x !== 'none'))); }
  get cssText() { const t = this.types.join(' '); return `@view-transition { ${this.navigation ? `navigation: ${this.navigation}; ` : ''}${t ? `types: ${t}; ` : ''}}`; } set cssText(v) {}
}
const FEATURES = { annotation: 1, ornaments: 1, stylistic: 1, swash: 1, 'character-variant': 2, styleset: 99 };
class CSSFontFeatureValuesMap {
  constructor(k, all, most, changed) { if (k !== S) illegal(); hidden(this, S, { all, most, changed }); }
  get size() { return this[S].all.size; } get(n) { return this[S].all.get(`${n}`); } has(n) { return this[S].all.has(`${n}`); } entries() { return this[S].all.entries(); } keys() { return this[S].all.keys(); } values() { return this[S].all.values(); } forEach(f, o) { this[S].all.forEach((v, k) => f.call(o, v, k, this)); }
  set(n, v) { const s = this[S], l = (Array.isArray(v) ? v : [v]).map(x => x >>> 0); if (!l.length || l.length > s.most) throw new DOMException("Failed to execute 'set' on 'CSSFontFeatureValuesMap': Invalid number of values.", 'InvalidAccessError'); s.all.set(`${n}`, l); s.changed(); return this; } delete(n) { const r = this[S].all.delete(`${n}`); this[S].changed(); return r; } clear() { this[S].all.clear(); this[S].changed(); }
}
hidden(CSSFontFeatureValuesMap.prototype, Symbol.iterator, CSSFontFeatureValuesMap.prototype.entries);
class CSSFontFeatureValuesRule extends CSSRule {
  get type() { return 14; } get fontFamily() { const o = this[RULE]; return o.family || (o.family = families(headOf(o.text).replace(/^@[\w-]+/, ''))); } set fontFamily(v) { this[RULE].family = families(`${v}`); ruleChanged(this); }
  get cssText() { const all = Object.keys(FEATURES).map(k => [k, featuresOf(this, k)]).filter(p => p[1].size).map(p => `@${p[0]} { ${[...p[1]].map(([n, v]) => `${n}: ${v.join(' ')}; `).join('')}} `).join(''); return `@font-feature-values ${this.fontFamily} { ${all}}`; } set cssText(v) {}
}
const featuresOf = (r, kind) => {
  const o = r[RULE], sets = o.sets || (o.sets = {}); if (sets[kind]) return sets[kind]; const all = new Map(), most = FEATURES[kind];
  for (const t of $.splitRules(bodyOf(o.text))) if (squeeze(headOf(t)).toLowerCase() === `@${kind}`) for (const d of splitTop(bodyOf(t), ';')) { const i = d.indexOf(':'), v = i > 0 ? squeeze(d.slice(i + 1)).split(' ') : []; if (v.length && v.length <= most && v.every(x => /^\d+$/.test(x))) all.set(d.slice(0, i).trim(), v.map(Number)); }
  return sets[kind] = new CSSFontFeatureValuesMap(S, all, most, () => ruleChanged(r));
};
for (const k in FEATURES) accessor(CSSFontFeatureValuesRule.prototype, k.replace(/-(\w)/g, (x, c) => c.toUpperCase()), function () { return featuresOf(this, k); });
class CSSImportRule extends CSSRule {
  #parts() { const o = this[RULE]; if (!o.parts) { const m = /^@import\s+(?:url\(\s*(?:"([^"]*)"|'([^']*)'|([^)]*?))\s*\)|"([^"]*)"|'([^']*)')\s*([^]*?);?\s*$/i.exec(o.text) || []; let rest = m[6] || '', layer = null, supports = null; rest = rest.replace(/^layer(\(([^)]*)\))?(?=\s|$)/i, (x, a, n) => { layer = n ? n.trim() : ''; return ''; }).trim().replace(/^supports\(((?:[^()]|\([^()]*\))*)\)/i, (x, c) => { supports = c.trim(); return ''; }); o.parts = { href: m[1] ?? m[2] ?? m[3] ?? m[4] ?? m[5] ?? '', layer, supports, media: new MediaList(S, rest, () => ruleChanged(this)) }; } return o.parts; }
  get type() { return 3; } get href() { return this.#parts().href; } get layerName() { return this.#parts().layer; } get supportsText() { return this.#parts().supports; } get media() { return this.#parts().media; } set media(v) { this.media.mediaText = v; }
  get styleSheet() { const o = this[RULE]; if (o.inner === undefined) { const u = $.url(this.href, o.sheet && o.sheet.href || doc.baseURI); o.inner = u ? CSSStyleSheet.make({ href: u[0], rule: this, up: o.sheet }) : null; } return o.inner; }
  get cssText() { const p = this.#parts(), m = p.media.mediaText; return `@import url("${p.href}")${p.layer === null ? '' : p.layer ? ` layer(${p.layer})` : ' layer'}${p.supports === null ? '' : ` supports(${p.supports})`}${m ? ` ${m}` : ''};`; } set cssText(v) {}
}
class CSSNamespaceRule extends CSSRule { #m() { return /^@namespace\s+(?:([\w-]+)\s+)?(?:url\(\s*["']?([^"')]*)["']?\s*\)|["']([^"']*)["'])/i.exec(this[RULE].text) || []; } get type() { return 10; } get prefix() { return this.#m()[1] || ''; } get namespaceURI() { const m = this.#m(); return m[2] || m[3] || ''; } get cssText() { return `@namespace ${this.prefix ? `${this.prefix} ` : ''}url("${this.namespaceURI}");`; } set cssText(v) {} }
const AT_RULES = { media: CSSMediaRule, supports: CSSSupportsRule, container: CSSContainerRule, scope: CSSScopeRule, 'starting-style': CSSStartingStyleRule, keyframes: CSSKeyframesRule, '-webkit-keyframes': CSSKeyframesRule, 'font-face': CSSFontFaceRule, page: CSSPageRule, 'counter-style': CSSCounterStyleRule, 'position-try': CSSPositionTryRule, 'font-feature-values': CSSFontFeatureValuesRule, 'font-palette-values': CSSFontPaletteValuesRule, 'view-transition': CSSViewTransitionRule, property: CSSPropertyRule, import: CSSImportRule, namespace: CSSNamespaceRule };
const ruleOf = (t, sheet, parent) => {
  const open = t.includes('{'); if (t[0] !== '@') return open && ((parent && parent instanceof CSSStyleRule) || $.isSelector(headOf(t))) ? new CSSStyleRule(S, t, sheet, parent) : null;
  const name = /^@([\w-]+)/.exec(t); if (!name) return null; const n = name[1].toLowerCase(); if (n === 'layer') return open ? new CSSLayerBlockRule(S, t, sheet, parent) : new CSSLayerStatementRule(S, t, sheet, parent);
  const C = Object.hasOwn(AT_RULES, n) ? AT_RULES[n] : null; if (!C || open === (C === CSSImportRule || C === CSSNamespaceRule) || parent && (C === CSSImportRule || C === CSSNamespaceRule)) return null; return new C(S, t, sheet, parent);
};

class StyleSheet {
  constructor() { illegal(); }
  get type() { return 'text/css'; } get href() { return this[SHEET].href; } get ownerNode() { return this[SHEET].node; } get parentStyleSheet() { return this[SHEET].up; } get title() { const { node } = this[SHEET]; return node && node.getAttribute('title') || null; }
  get media() { const o = this[SHEET]; return o.media || (o.media = new MediaList(S, o.query || o.node && o.node.getAttribute('media') || '', () => { if (o.node) o.node.setAttribute('media', o.media.mediaText); else CSSStyleSheet.changed(this); })); } set media(v) { this.media.mediaText = v; }
  get disabled() { return this[SHEET].disabled; } set disabled(v) { const o = this[SHEET]; if (o.disabled === !!v) return; o.disabled = !!v; CSSStyleSheet.told(this); }
}
class CSSStyleSheet extends StyleSheet {
  constructor(o = undefined) { const s = Object.create(new.target.prototype); o = dictionary(o, 'options'); hidden(s, SHEET, { node: null, href: null, up: null, rule: null, made: true, text: '', list: null, number: 0, disabled: !!o.disabled, media: null, query: o.media === undefined ? '' : `${o.media}`, base: o.baseURL }); if (o.baseURL !== undefined && !$.url(`${o.baseURL}`, doc.baseURI)) throw new DOMException('Constructed style sheets must have a valid base URL', 'NotAllowedError'); return s; }
  static make({ node = null, href = null, rule = null, up = null }) { const s = Object.create(CSSStyleSheet.prototype); hidden(s, SHEET, { node, href, up, rule, made: false, text: null, list: null, number: 0, disabled: false, media: null }); return s; }
  // Everything the sheet says, for the engine.
  static whole(s) { const o = s[SHEET]; if (o.disabled) return []; const all = o.list ? Array.prototype.map.call(o.list, sourceOf) : [CSSStyleSheet.source(s)], q = o.made && s.media.mediaText; return q ? [`@media ${q} {`, ...all, '}'] : all; }
  static source(s) {
    const o = s[SHEET]; if (o.text !== null) return o.text; if (!o.href) return o.text = o.node ? o.node.textContent : '';
    if (partsOrigin(o.href) !== location.origin && !/^data:/i.test(o.href)) throw new DOMException("Failed to read the 'cssRules' property from 'CSSStyleSheet': Cannot access rules", 'SecurityError');
    const [error, status, , , , , , data] = $.requestNow(o.href, 'GET', [], null, 'same-origin', true, false, false); return o.text = error !== null || status >= 400 ? '' : $.decode(data, 'utf-8', false, true);
  }
  // For the inspector; null if it has to be looked up elsewhere.
  static textOf(s) { const o = s[SHEET]; return o.list && (o.told || o.made) ? CSSStyleSheet.whole(s).join('\n') : o.text !== null ? o.text : o.href ? null : CSSStyleSheet.whole(s).join('\n'); }
  static told(s) { const o = s[SHEET]; if (o.made) { if (o.number) $.makeSheet(o.number, CSSStyleSheet.whole(s).join('\n')); } else if (o.node && o.node[CACHE] && o.node[CACHE].sheet === s) $.sheetText(o.node, CSSStyleSheet.whole(s)); }
  static changed(s) { if (s[SHEET].rule) return; CSSStyleSheet.told(s); }
  static number(s) { if (!(s instanceof CSSStyleSheet)) throw new TypeError("Failed to convert value to 'CSSStyleSheet'."); const o = s[SHEET]; if (!o.made) throw new DOMException("Can't adopt non-constructed stylesheets.", 'NotAllowedError'); if (!o.number) { o.number = ++sheetCount; $.makeSheet(o.number, CSSStyleSheet.whole(s).join('\n')); } return o.number; }
  static list(s) { const o = s[SHEET]; return o.list || (o.list = listOf(CSSRuleList, $.splitRules(CSSStyleSheet.source(s)).map(t => ruleOf(t, s, null)).filter(r => r && !(o.made && r instanceof CSSImportRule)))); }
  get ownerRule() { return this[SHEET].rule; } get cssRules() { return CSSStyleSheet.list(this); } get rules() { return this.cssRules; }
  insertRule(t, i = 0) {
    need(arguments, 1); const l = CSSStyleSheet.list(this), o = this[SHEET]; t = `${t}`; if (o.made && /^\s*@import/i.test(t)) throw new DOMException("Can't insert @import rules into a constructed stylesheet.", 'SyntaxError'); i = addRule(l, t, i >>> 0, this, null);
    if (o.node && o.told && !o.disabled) $.sheetRule(o.node, i, sourceOf(l[i])); else { CSSStyleSheet.changed(this); o.told = true; } return i;
  }
  deleteRule(i) { need(arguments, 1); const o = this[SHEET]; dropRule(CSSStyleSheet.list(this), i >>> 0); if (o.node && o.told && !o.disabled) $.sheetRule(o.node, i >>> 0, null); else { CSSStyleSheet.changed(this); o.told = true; } }
  addRule(s = 'undefined', t = 'undefined', i = this.cssRules.length) { this.insertRule(`${s} { ${t} }`, i); return -1; } removeRule(i = 0) { this.deleteRule(i); }
  replaceSync(t) { need(arguments, 1); const o = this[SHEET]; if (!o.made) throw new DOMException("Can't call replaceSync on non-constructed CSSStyleSheets.", 'NotAllowedError'); if (o.list) for (const r of o.list) r[RULE].sheet = null; o.text = `${t}`; o.list = null; CSSStyleSheet.told(this); }
  replace(t) { try { need(arguments, 1); const o = this[SHEET]; if (!o.made) throw new DOMException("Can't call replace on non-constructed CSSStyleSheets.", 'NotAllowedError'); this.replaceSync(t); return Promise.resolve(this); } catch (e) { return Promise.reject(e); } }
}
let sheetCount = 0;
const adoptNow = (tree, list) => $.adopt(tree, [...tree === doc && FACES_OF.sheet ? [FACES_OF.sheet] : [], ...list].map(CSSStyleSheet.number));
// The list may be changed in place, which counts like setting it.
const adoptable = c => accessor(c.prototype, 'adoptedStyleSheets', function () { return cached(this, 'adopted', () => watched(this, [])); }, function (v) {
  const list = watched(this, [...v]);
  adoptNow(this, list);
  cached(this, 'adopted', () => list); this[CACHE].adopted = list;
});
const watched = (tree, list) => {
  for (const m of ['push', 'pop', 'splice', 'unshift', 'shift', 'reverse', 'sort']) hidden(list, m, function (...a) { const r = Array.prototype[m].apply(this, a); adoptNow(tree, this); return r; });
  return list;
};
const sheetsIn = tree => {
  const l = cached(tree, 'sheets', () => listOf(StyleSheetList, [])), all = Array.prototype.map.call(tree.querySelectorAll('style,link[rel~=stylesheet i]'), e => e.sheet).filter(Boolean);
  l.length = 0; all.forEach((x, i) => { l[i] = x; }); return l;
};
// The sheet of an element is another one as soon as its source changes.
const sheetOf = e => {
  const isLink = e.localName === 'link', source = isLink ? e.href : e.textContent, old = e[CACHE] && e[CACHE].sheet; if (old && old[SHEET].source === source) return old;
  if (old) old[SHEET].node = null; const s = CSSStyleSheet.make({ node: e, href: isLink ? source : null }); s[SHEET].source = source; if (!isLink) s[SHEET].text = source; cached(e, 'sheet', () => s); return e[CACHE].sheet = s;
};
$.sheetReset = e => { const o = e[CACHE] && e[CACHE].sheet; if (o) { o[SHEET].node = null; delete e[CACHE].sheet; } $.sheetReady(e); };
// Styles written into the page are there at once, but whoever waits is told.
$.sheetReady = e => { if (e.isConnected && e.localName === 'style') $.task(() => dispatch(e, trust(new Event('load')), true)); };
element('HTMLStyleElement', 'style', 'media type', class extends HTMLElement { get sheet() { return this.isConnected ? sheetOf(this) : null; } get disabled() { const s = this.sheet; return !!s && s.disabled; } set disabled(v) { const s = this.sheet; if (s) s.disabled = v; } });
element('HTMLLinkElement', 'link', 'href:u rel media type hreflang as crossOrigin:c disabled:b integrity referrerPolicy fetchPriority', class extends HTMLElement { get sheet() { return this.isConnected && /\bstylesheet\b/i.test(this.rel) && !this.hasAttribute('disabled') ? sheetOf(this) : null; } get relList() { return cached(this, 'rel', () => new DOMTokenList(this, 'rel')); } set relList(v) { this.setAttribute('rel', v); } });
element('HTMLScriptElement', 'script', 'src:u type noModule:b charset crossOrigin:c defer:b integrity referrerPolicy fetchPriority event htmlFor:s:for', class extends HTMLElement {
  get text() { return this.textContent; } set text(v) { this.textContent = v; }
  get async() { return this.hasAttribute('async') || !(this[CACHE] && this[CACHE].ordered) && !$.fromParser(this); }
  set async(v) { cached(this, 'ordered', () => false); this[CACHE].ordered = !v; $.ordered(this, !v); this.toggleAttribute('async', !!v); }
  static supports(t) { return t === 'classic' || t === 'module' || t === 'importmap'; }
});
element('HTMLSlotElement', 'slot', 'name', class extends HTMLElement {
  assignedNodes(o) {
    const own = $.assigned(this);
    if (!o || !o.flatten || !$.host(this.getRootNode())) return own;
    return (own.length ? own : [...this.childNodes]).flatMap(n => n.localName === 'slot' && $.host(n.getRootNode()) ? n.assignedNodes(o) : [n]);
  }
  assignedElements(o) { return this.assignedNodes(o).filter(n => n.nodeType === 1); }
  assign() {}
});
element('HTMLTemplateElement', 'template', 'shadowRootDelegatesFocus:b shadowRootClonable:b shadowRootSerializable:b shadowRootCustomElementRegistry', class extends HTMLElement { get content() { return $.content(this); } });
element('HTMLIFrameElement', 'iframe', 'src:u srcdoc name width height allow allowFullscreen:b loading referrerPolicy frameBorder scrolling align marginWidth marginHeight longDesc:u', class extends HTMLElement { get contentWindow() { return $.frameWindow(this); } get contentDocument() { return $.frameDocument(this); } getSVGDocument() { return this.contentDocument; } get sandbox() { return cached(this, 'sandbox', () => new DOMTokenList(this, 'sandbox')); } set sandbox(v) { this.setAttribute('sandbox', v); } });
const CTX = $.shared('context'), LOOK = $.shared('look'), LIST = $.shared('steps');
const nodeOf = c => { const g = c && c[CACHE] && c[CACHE].context; if (g && g.flush2d) g.flush2d(); return c instanceof OffscreenCanvas || c instanceof ImageBitmap ? c[CTX] : codecs.used() && c instanceof codecs('VideoFrame') ? codecs('canvasOf')(c) : c; };
const fileOf = (c, type, quality) => {
  const r = $.export(nodeOf(c), String(type === undefined ? '' : type), typeof quality === 'number' ? quality : undefined);
  if (r === null) throw new DOMException("Failed to export the canvas: Tainted canvases may not be exported.", 'SecurityError');
  return r ? { type: r[0], bytes: r[1] } : null;
};
const HAS_GL = $.hasGl();
// Canvases that somebody else draws on, and those that have gone elsewhere.
const GIVEN = new WeakSet(), PLACE = Symbol(), denies = (m, what) => { throw new DOMException(m, what || 'InvalidStateError'); };
$.canvasSized = (c, w, h) => { $.setExact(c, 'width', String(w)); $.setExact(c, 'height', String(h)); };
const placed = (w, h, n) => { const o = new OffscreenCanvas(w, h); if (n) { hidden(o, PLACE, true); $.canvasPlace(o[CTX], n); } return o; };
const contextOf = (c, node, kind, options) => {
  kind = String(kind); const old = c[CACHE] && c[CACHE].context;
  if (kind === 'bitmaprenderer') return old ? old instanceof ImageBitmapRenderingContext ? old : null : cached(c, 'context', () => { $.canvas(node); return new ImageBitmapRenderingContext(S, { c, node }); });
  if (old instanceof ImageBitmapRenderingContext) return null;
  const second = kind === 'webgl2' && HAS_GL, solid = second || /^(experimental-)?webgl$/.test(kind);
  if (kind !== '2d' && !solid || old && !old.flush2d === solid || old && solid && (HAS_GL && old instanceof webgl('WebGL2RenderingContext')) !== second) return null;
  // Without a graphics card it is slow, which some pages would rather not have.
  if (solid && !old && !HAS_GL && options && options.failIfMajorPerformanceCaveat) return null;
  if (solid) { if (old) return old; $.canvas(node); const g = webgl(second ? 'make2' : 'make')(c, node, options); return g && cached(c, 'context', () => g); }
  return cached(c, 'context', () => { $.canvas(node); return new (c instanceof OffscreenCanvas ? OffscreenCanvasRenderingContext2D : CanvasRenderingContext2D)(S, c, node, options); });
};
const ImageBitmapRenderingContext = sealed('ImageBitmapRenderingContext', ''); getters(ImageBitmapRenderingContext.prototype, { canvas() { return this[S].c; } });
ImageBitmapRenderingContext.prototype.transferFromImageBitmap = { transferFromImageBitmap(b) { need(arguments, 1); const { c, node } = this[S]; c.width = c.width; if (b === null) return; if (!(b instanceof ImageBitmap)) throw new TypeError("Failed to execute 'transferFromImageBitmap' on 'ImageBitmapRenderingContext': parameter 1 is not of type 'ImageBitmap'."); if (!b.width) throw new DOMException("Failed to execute 'transferFromImageBitmap' on 'ImageBitmapRenderingContext': The input ImageBitmap has been detached", 'InvalidStateError'); const { width: w, height: h } = b; $.drawImage(node, b[CTX], 0, 0, w, h, 0, 0, w, h); b.close(); } }.transferFromImageBitmap;
// Another size, even the same again, resets everything.
const emptied = c => { const g = c[CACHE] && c[CACHE].context; if (g && !(g instanceof ImageBitmapRenderingContext)) g.resized ? g.resized() : freshLook(g); };
const HTMLCanvasElement = element('HTMLCanvasElement', 'canvas', '', class extends HTMLElement {
  get width() { const v = parseInt(this.getAttribute('width')); return v >= 0 ? v : 300; } set width(v) { if (GIVEN.has(this)) denies("Failed to set the 'width' property on 'HTMLCanvasElement': Cannot resize canvas after call to transferControlToOffscreen()."); this.setAttribute('width', v >>> 0); }
  get height() { const v = parseInt(this.getAttribute('height')); return v >= 0 ? v : 150; } set height(v) { if (GIVEN.has(this)) denies("Failed to set the 'height' property on 'HTMLCanvasElement': Cannot resize canvas after call to transferControlToOffscreen()."); this.setAttribute('height', v >>> 0); }
  setAttribute(k, v) { super.setAttribute(k, v); if (/^(width|height)$/i.test(k)) emptied(this); }
  removeAttribute(k) { super.removeAttribute(k); if (/^(width|height)$/i.test(k)) emptied(this); }
  getContext(kind, options) { if (GIVEN.has(this)) denies("Failed to execute 'getContext' on 'HTMLCanvasElement': Cannot get context from a canvas that has transferred its control to offscreen."); return contextOf(this, this, kind, options); }
  transferControlToOffscreen() {
    const to = "Failed to execute 'transferControlToOffscreen' on 'HTMLCanvasElement': "; if (this[CACHE] && this[CACHE].context) denies(to + 'Cannot transfer control from a canvas that has a rendering context.'); if (GIVEN.has(this)) denies(to + 'Cannot transfer control from a canvas for more than one time.');
    const { width, height } = this, n = $.canvasGive(this); GIVEN.add(this); return placed(width, height, n);
  }
  toDataURL(type, quality) { const f = fileOf(this, type, quality); return f ? `data:${f.type};base64,${$.toBase64(f.bytes)}` : 'data:,'; }
  toBlob(done, type, quality) { const f = fileOf(this, type, quality); $.task(() => done(f && new Blob([f.bytes], { type: f.type }))); }
});
class OffscreenCanvas extends EventTarget {
  constructor(w, h) { super(); const c = this[CTX] = doc.createElement('canvas'); c.width = w; c.height = h; }
  get width() { return this[CTX].width; } set width(v) { this[CTX].width = v; }
  get height() { return this[CTX].height; } set height(v) { this[CTX].height = v; }
  getContext(kind, options = undefined) { if (GIVEN.has(this)) denies("Failed to execute 'getContext' on 'OffscreenCanvas': OffscreenCanvas object is detached"); return contextOf(this, this[CTX], kind, options); }
  async convertToBlob(o = {}) { const f = fileOf(this, o.type, o.quality); if (!f) throw new DOMException('The canvas is empty.', 'IndexSizeError'); return new Blob([f.bytes], { type: f.type }); }
  transferToImageBitmap() { const b = new ImageBitmap(S, this, 0, 0, this.width, this.height); this.width = this.width; return b; }
}
class ImageBitmap {
  constructor(k = undefined, source, x, y, w, h, tw = Math.abs(w), th = Math.abs(h), flip) {
    if (k !== S) illegal();
    const c = this[CTX] = doc.createElement('canvas'); c.width = tw; c.height = th;
    const g = c.getContext('2d');
    if (flip) g.setTransform(1, 0, 0, -1, 0, th);
    if (source instanceof ImageData) { const all = doc.createElement('canvas'); all.width = source.width; all.height = source.height; all.getContext('2d').putImageData(source, 0, 0); source = all; }
    $.drawImage(c, nodeOf(source), x, y, w, h, 0, 0, tw, th);
  }
  get width() { return this[CTX].width; } get height() { return this[CTX].height; }
  close() { this[CTX].width = this[CTX].height = 0; }
}
define('createImageBitmap', async (source, ...a) => {
  const o = typeof a[a.length - 1] === 'object' && a.pop() || {};
  if (source instanceof Blob) {
    const url = URL.createObjectURL(source), i = doc.createElement('img');
    i.src = url;
    try { await i.decode(); } catch { throw new DOMException('The source image could not be decoded.', 'InvalidStateError'); } finally { URL.revokeObjectURL(url); }
    source = i;
  }
  const [sw, sh] = sizeOf(source);
  const [x, y, w, h] = a.length >= 4 ? a.map(Number) : [0, 0, sw, sh];
  if (!w || !h) throw new RangeError('The crop rect width is 0.');
  const tw = o.resizeWidth || (o.resizeHeight ? Math.round(Math.abs(w) * o.resizeHeight / Math.abs(h)) : Math.abs(w)), th = o.resizeHeight || (o.resizeWidth ? Math.round(Math.abs(h) * o.resizeWidth / Math.abs(w)) : Math.abs(h));
  return new ImageBitmap(S, source, x, y, w, h, tw, th, o.imageOrientation === 'flipY');
});
class ImageData {
  constructor(a, w, h = undefined, o) {
    const from = ArrayBuffer.isView(a);
    if (!from) [w, h, o] = [a, w, h];
    w = w >>> 0; if (h !== undefined || !from) h = h >>> 0;
    if (!w) throw new DOMException("Failed to construct 'ImageData': The source width is zero or not a number.", 'IndexSizeError');
    if (from) {
      if (a.length % (4 * w) || !a.length) throw new DOMException("Failed to construct 'ImageData': The input data length is not a multiple of (4 * width).", 'IndexSizeError');
      if (h === undefined) h = a.length / 4 / w; else if (h * w * 4 !== a.length) throw new DOMException("Failed to construct 'ImageData': The input data length is not equal to (4 * width * height).", 'IndexSizeError');
    } else if (!h) throw new DOMException("Failed to construct 'ImageData': The source height is zero or not a number.", 'IndexSizeError');
    hidden(this, S, { width: w, height: h, data: from ? a : new Uint8ClampedArray(w * h * 4), colorSpace: o && o.colorSpace || 'srgb' }); Object.defineProperty(this, 'data', { value: this[S].data, enumerable: true });
  }
}
fields(ImageData, 'width height data colorSpace');
const sizeOf = i => {
  if (i instanceof Image_) { if (!i.complete || !i.naturalWidth) { if (i.complete && i.src) throw new DOMException("The HTMLImageElement provided is in the 'broken' state.", 'InvalidStateError'); return null; } return [i.naturalWidth, i.naturalHeight]; }
  if (i instanceof HTMLCanvasElement || i instanceof OffscreenCanvas || i instanceof ImageBitmap || i instanceof ImageData) {
    if (!i.width || !i.height) { if (i instanceof ImageBitmap) return null; throw new DOMException('The image argument is a canvas element with a width or height of 0.', 'InvalidStateError'); }
    return [i.width, i.height];
  }
  const f = codecs.used() && i instanceof codecs('VideoFrame') ? i : null; if (f) { if (!f.displayWidth) throw new DOMException("The image argument is a VideoFrame that is closed.", 'InvalidStateError'); return [f.displayWidth, f.displayHeight]; }
  if (i instanceof HTMLVideoElement) return i.readyState >= 2 && i.videoWidth ? [i.videoWidth, i.videoHeight] : null;
  if (i instanceof SVGElement) return null;
  throw new TypeError("The provided value is not of type '(CSSImageValue or HTMLCanvasElement or HTMLImageElement or HTMLVideoElement or ImageBitmap or OffscreenCanvas or SVGImageElement or VideoFrame)'");
};

// The steps of a path have the numbers that canvas.rs knows.
const need = (a, n) => { if (a.length < n) throw new TypeError(`${n} arguments required, but only ${a.length} present.`); };
const radiiOf = (w, h, r) => {
  const all = (r === undefined ? [0] : typeof r === 'object' && r !== null && typeof r[Symbol.iterator] === 'function' ? [...r] : [r]).map(p => typeof p === 'object' && p ? [+p.x || 0, +p.y || 0] : [+p, +p]);
  if (all.length < 1 || all.length > 4) throw new RangeError(`${all.length} radii provided. Between one and four radii are necessary.`);
  if (all.some(p => p[0] < 0 || p[1] < 0)) throw new RangeError('Radius value is negative.');
  const [a, b = a, c = a, d = b] = all;
  return [...a, ...b, ...c, ...d];
};
const noNegative = r => { if (r < 0) throw new DOMException(`The radius provided (${r}) is negative.`, 'IndexSizeError'); };
const pathMethods = (c, step) => {
  const all = {
    closePath() { step(this, 1, []); },
    moveTo(x, y) { need(arguments, 2); step(this, 2, [+x, +y]); },
    lineTo(x, y) { need(arguments, 2); step(this, 3, [+x, +y]); },
    quadraticCurveTo(a, b, x, y) { need(arguments, 4); step(this, 4, [+a, +b, +x, +y]); },
    bezierCurveTo(a, b, c, d, x, y) { need(arguments, 6); step(this, 5, [+a, +b, +c, +d, +x, +y]); },
    arc(x, y, r, from, to, back = undefined) { need(arguments, 5); noNegative(+r); step(this, 6, [+x, +y, +r, +from, +to, back ? 1 : 0]); },
    arcTo(a, b, x, y, r) { need(arguments, 5); noNegative(+r); step(this, 7, [+a, +b, +x, +y, +r]); },
    ellipse(x, y, rx, ry, turn, from, to, back = undefined) { need(arguments, 7); noNegative(+rx); noNegative(+ry); step(this, 8, [+x, +y, +rx, +ry, +turn, +from, +to, back ? 1 : 0]); },
    rect(x, y, w, h) { need(arguments, 4); step(this, 9, [+x, +y, +w, +h]); },
    roundRect(x, y, w, h, r = undefined) { need(arguments, 4); step(this, 10, [+x, +y, +w, +h, ...radiiOf(+w, +h, r)]); },
  };
  for (const k in all) hidden(c.prototype, k, all[k]);
};
class Path2D {
  constructor(p = undefined) { this[LIST] = p instanceof Path2D ? p[LIST].slice() : p === undefined ? [] : $.svgPath(String(p)); }
  addPath(p, m = undefined) {
    if (!(p instanceof Path2D)) throw new TypeError("parameter 1 is not of type 'Path2D'.");
    this[LIST].push(...(m === undefined ? p[LIST] : movedPath(p[LIST], DOMMatrix.fromMatrix(m))));
  }
}
pathMethods(Path2D, (p, op, a) => { if (a.every(isFinite)) p[LIST].push(op, ...a); });
const ARITY = [0, 0, 2, 2, 4, 6, 6, 5, 8, 4, 12];
const movedPath = (list, m) => {
  const out = [], add = (op, ...pts) => { out.push(op); for (let i = 0; i < pts.length; i += 2) { const p = m.transformPoint({ x: pts[i], y: pts[i + 1] }); out.push(p.x, p.y); } };
  for (let i = 0; i < list.length;) {
    const op = list[i], a = list.slice(i + 1, i + 1 + ARITY[op]); i += 1 + ARITY[op];
    if (op < 6) add(op, ...a);
    else if (op === 9) { const [x, y, w, h] = a; add(2, x, y); add(3, x + w, y); add(3, x + w, y + h); add(3, x, y + h); add(1); add(2, x, y); }
    else if (op === 6 || op === 8) {
      const [x, y, rx, ry, turn, from, to, back] = op === 8 ? a : [a[0], a[1], a[2], a[2], 0, a[3], a[4], a[5]];
      let sweep = to - from; if (back) sweep = -sweep; sweep = sweep >= 2 * Math.PI ? 2 * Math.PI : (sweep % (2 * Math.PI) + 2 * Math.PI) % (2 * Math.PI); if (back) sweep = -sweep;
      const n = Math.max(1, Math.ceil(Math.abs(sweep) / (Math.PI / 2) - 1e-9)), s = sweep / n, k = 4 / 3 * Math.tan(s / 4), cos = Math.cos(turn), sin = Math.sin(turn);
      const at = (u, v) => [x + u * rx * cos - v * ry * sin, y + u * rx * sin + v * ry * cos];
      add(3, ...at(Math.cos(from), Math.sin(from)));
      for (let j = 0; j < n; j++) { const p = from + j * s, q = p + s, c0 = Math.cos(p), s0 = Math.sin(p), c1 = Math.cos(q), s1 = Math.sin(q); add(5, ...at(c0 - k * s0, s0 + k * c0), ...at(c1 + k * s1, s1 - k * c1), ...at(c1, s1)); }
    } else if (op === 7) add(3, a[0], a[1]);
    else { const [x, y, w, h] = a; add(2, x, y); add(3, x + w, y); add(3, x + w, y + h); add(3, x, y + h); add(1); }
  }
  return out;
};
class CanvasGradient {
  constructor(k = undefined, kind, at) { if (k !== S) illegal(); this[S] = { kind, at, stops: [], colors: [], version: 0 }; }
  addColorStop(at, color) {
    at = +at;
    if (!isFinite(at)) throw new TypeError("Failed to execute 'addColorStop' on 'CanvasGradient': The provided double value is non-finite.");
    if (at < 0 || at > 1) throw new DOMException(`The provided value (${at}) is outside the range (0.0, 1.0).`, 'IndexSizeError');
    const c = $.color(String(color)); if (c === null) throw new DOMException(`The value provided ('${color}') could not be parsed as a color.`, 'SyntaxError');
    const s = this[S]; s.stops.push(at); s.colors.push(c); s.version++;
  }
}
class CanvasPattern {
  constructor(k = undefined, source, x, y) { if (k !== S) illegal(); this[S] = { source, x, y, at: [1, 0, 0, 1, 0, 0], version: 0 }; }
  setTransform(m = undefined) { const t = DOMMatrix.fromMatrix(m || {}), s = this[S]; s.at = [t.a, t.b, t.c, t.d, t.e, t.f]; s.version++; }
}
class TextMetrics { constructor(k = undefined, m, off) { if (k !== S) illegal(); const [width, l, t, r, b, asc, desc] = m; const x = width * off; hidden(this, S, { width, actualBoundingBoxLeft: x - l, actualBoundingBoxRight: r - x, fontBoundingBoxAscent: asc, fontBoundingBoxDescent: desc, actualBoundingBoxAscent: -t, actualBoundingBoxDescent: b, emHeightAscent: asc, emHeightDescent: desc, hangingBaseline: asc * 0.8, alphabeticBaseline: 0, ideographicBaseline: -desc }); } }
fields(TextMetrics, 'width actualBoundingBoxLeft actualBoundingBoxRight fontBoundingBoxAscent fontBoundingBoxDescent actualBoundingBoxAscent actualBoundingBoxDescent emHeightAscent emHeightDescent hangingBaseline alphabeticBaseline ideographicBaseline');
const LOOKS = { fillStyle: '#000000', strokeStyle: '#000000', shadowColor: 'rgba(0, 0, 0, 0)', globalAlpha: 1, globalCompositeOperation: 'source-over', lineWidth: 1, lineCap: 'butt', lineJoin: 'miter', miterLimit: 10, lineDashOffset: 0, imageSmoothingEnabled: true, imageSmoothingQuality: 'low', shadowBlur: 0, shadowOffsetX: 0, shadowOffsetY: 0, font: '10px sans-serif', textAlign: 'start', textBaseline: 'alphabetic', direction: 'inherit', letterSpacing: '0px', wordSpacing: '0px', fontKerning: 'auto', fontStretch: 'normal', fontVariantCaps: 'normal', textRendering: 'auto', filter: 'none', lang: 'inherit' };
const BLENDS = 'source-over source-in source-out source-atop destination-over destination-in destination-out destination-atop lighter copy xor multiply screen overlay darken lighten color-dodge color-burn hard-light soft-light difference exclusion hue saturation color luminosity'.split(' ');
const context2D = name => {
  const C = { [name]: class {
    constructor(k, canvas, node, options) {
      if (k !== S) illegal();
      this[CTX] = node; this[S] = { ...options, canvas }; freshLook(this);
    }
    get canvas() { return this[S].canvas; }
    save() { const s = this[LOOK]; this[LOOK] = Object.create(s, { below: { value: s } }); this[LOOK].dash = s.dash; $.paint(this[CTX], 20); }
    restore() { const s = this[LOOK].below; if (s) { this[LOOK] = s; $.paint(this[CTX], 21); } }
    reset() { freshLook(this); $.paint(this[CTX], 22); }
    isContextLost() { return false; }
    getContextAttributes() { const o = this[S]; return { alpha: o.alpha !== false, colorSpace: 'srgb', desynchronized: !!o.desynchronized, willReadFrequently: !!o.willReadFrequently }; }
    scale(x, y) { need(arguments, 2); $.paint(this[CTX], 24, +x, 0, 0, +y, 0, 0); }
    rotate(a) { need(arguments, 1); a = +a; const c = Math.cos(a), s = Math.sin(a); $.paint(this[CTX], 24, c, s, -s, c, 0, 0); }
    translate(x, y) { need(arguments, 2); $.paint(this[CTX], 24, 1, 0, 0, 1, +x, +y); }
    transform(a, b, c, d, e, f) { need(arguments, 6); $.paint(this[CTX], 24, +a, +b, +c, +d, +e, +f); }
    setTransform(a, b, c, d, e, f) { if (arguments.length < 2) { const m = DOMMatrix.fromMatrix(a || {}); $.paint(this[CTX], 23, m.a, m.b, m.c, m.d, m.e, m.f); } else $.paint(this[CTX], 23, +a, +b, +c, +d, +e, +f); }
    resetTransform() { $.paint(this[CTX], 23, 1, 0, 0, 1, 0, 0); }
    getTransform() { return new DOMMatrix($.matrix(this[CTX])); }
    beginPath() { $.paint(this[CTX], 0); }
    clearRect(x, y, w, h) { need(arguments, 4); $.paint(this[CTX], 30, +x, +y, +w, +h); }
    fillRect(x, y, w, h) { need(arguments, 4); ready(this, 'fillStyle', 0); $.paint(this[CTX], 31, +x, +y, +w, +h); }
    strokeRect(x, y, w, h) { need(arguments, 4); ready(this, 'strokeStyle', 1); $.paint(this[CTX], 32, +x, +y, +w, +h); }
    fill(p, rule) { ready(this, 'fillStyle', 0); shaped(this, 33, p, rule); }
    stroke(p) { ready(this, 'strokeStyle', 1); shaped(this, 34, p); }
    clip(p, rule) { shaped(this, 35, p, rule); }
    isPointInPath(p, x, y, rule) { if (!(p instanceof Path2D)) [p, x, y, rule] = [null, p, x, y]; return isFinite(x) && isFinite(y) && $.hitPath(this[CTX], p && p[LIST], +x, +y, rule === 'evenodd' ? 1 : 0, 0); }
    isPointInStroke(p, x, y) { if (!(p instanceof Path2D)) [p, x, y] = [null, p, x]; return isFinite(x) && isFinite(y) && $.hitPath(this[CTX], p && p[LIST], +x, +y, 0, 1); }
    drawFocusIfNeeded() {}
    setLineDash(list) { const a = [...list].map(Number); if (a.some(v => !isFinite(v) || v < 0)) return; const all = a.length % 2 ? [...a, ...a] : a; this[LOOK].dash = all; $.dash(this[CTX], all); }
    getLineDash() { return this[LOOK].dash.slice(); }
    createLinearGradient(...a) { need(arguments, 4); return new CanvasGradient(S, 0, finite(a.slice(0, 4))); }
    createRadialGradient(...a) { need(arguments, 6); finite(a = a.slice(0, 6)); if (a[2] < 0 || a[5] < 0) throw new DOMException('The radius provided is less than 0.', 'IndexSizeError'); return new CanvasGradient(S, 1, a.map(Number)); }
    createConicGradient(...a) { need(arguments, 3); return new CanvasGradient(S, 2, finite(a.slice(0, 3))); }
    createPattern(image, repeat) {
      const kind = { '': 3, null: 3, repeat: 3, 'repeat-x': 1, 'repeat-y': 2, 'no-repeat': 0 }[repeat];
      if (kind === undefined) throw new DOMException(`The provided type ('${repeat}') is not one of 'repeat', 'no-repeat', 'repeat-x', or 'repeat-y'.`, 'SyntaxError');
      const size = sizeOf(image); if (!size) return null;
      return new CanvasPattern(S, new ImageBitmap(S, image, 0, 0, size[0], size[1])[CTX], kind & 1, kind >> 1);
    }
    drawImage(image, ...a) {
      if (![2, 4, 8].includes(a.length)) { if (a.length < 2) need(arguments, 3); throw new TypeError("Valid arities are: [3, 5, 9], but " + arguments.length + " arguments provided."); }
      const size = sizeOf(image); if (!size) return;
      a = a.map(Number);
      const [sx, sy, sw, sh, x, y, w, h] = a.length === 8 ? a : [0, 0, ...size, a[0], a[1], ...(a.length === 4 ? a.slice(2) : size)];
      $.drawImage(this[CTX], nodeOf(image), sx, sy, sw, sh, x, y, w, h);
    }
    createImageData(w, h) { return w instanceof ImageData ? new ImageData(w.width, w.height) : new ImageData(Math.abs(Math.trunc(w)), Math.abs(Math.trunc(h))); }
    getImageData(x, y, w, h) {
      need(arguments, 4); [x, y, w, h] = [x, y, w, h].map(Math.trunc);
      if (!w || !h) throw new DOMException(`The source ${w ? 'height' : 'width'} is 0.`, 'IndexSizeError');
      if (w < 0) { x += w; w = -w; } if (h < 0) { y += h; h = -h; }
      const b = $.pixels(this[CTX], x, y, w, h);
      if (!b) throw new DOMException("Failed to execute 'getImageData' on 'CanvasRenderingContext2D': The canvas has been tainted by cross-origin data.", 'SecurityError');
      return new ImageData(new Uint8ClampedArray(b), w, h);
    }
    putImageData(d, x, y, dx = 0, dy = 0, dw = d.width, dh = d.height) {
      if (!(d instanceof ImageData)) throw new TypeError("parameter 1 is not of type 'ImageData'.");
      if (dw < 0) { dx += dw; dw = -dw; } if (dh < 0) { dy += dh; dh = -dh; }
      $.putPixels(this[CTX], d.data, d.width, Math.trunc(x) || 0, Math.trunc(y) || 0, [Math.max(0, dx), Math.max(0, dy), Math.min(d.width, dx + dw), Math.min(d.height, dy + dh)]);
    }
    fillText(t, x, y, max) { need(arguments, 3); ready(this, 'fillStyle', 0); writes(this, t, x, y, max, 0); }
    strokeText(t, x, y, max) { need(arguments, 3); ready(this, 'strokeStyle', 1); writes(this, t, x, y, max, 1); }
    measureText(t) { return new TextMetrics(S, $.measureText(this[CTX], plain(t), baseOf(this)), shareOf(this)); }
  } }[name];
  pathMethods(C, (c, op, a) => $.paint(c[CTX], op, ...a));
  const p = C.prototype, own = (k, set) => accessor(p, k, function () { return this[LOOK][k]; }, set);
  const ink = (k, which) => own(k, function (v) {
    if (v instanceof CanvasGradient || v instanceof CanvasPattern) { this[LOOK][k] = v; this[LOOK][k + 'Version'] = -1; return; }
    if (typeof v !== 'string') v = String(v);
    if (v === this[LOOK][k]) return;
    const c = $.ink(this[CTX], which, v); if (c !== null) this[LOOK][k] = c;
  });
  ink('fillStyle', 0); ink('strokeStyle', 1); ink('shadowColor', 2);
  const num = (k, op, fine) => own(k, function (v) { v = +v; if (!isFinite(v) || !fine(v) || v === this[LOOK][k]) return; this[LOOK][k] = v; $.paint(this[CTX], op, v); });
  num('globalAlpha', 40, v => v >= 0 && v <= 1); num('lineWidth', 42, v => v > 0); num('miterLimit', 45, v => v > 0); num('lineDashOffset', 46, () => true);
  num('shadowBlur', 49, v => v >= 0); num('shadowOffsetX', 50, () => true); num('shadowOffsetY', 51, () => true);
  const word = (k, op, all) => own(k, function (v) { const i = all.indexOf(v = String(v)); if (i < 0) return; this[LOOK][k] = v; if (op) $.paint(this[CTX], op, i); });
  word('globalCompositeOperation', 41, BLENDS); word('lineCap', 43, ['butt', 'round', 'square']); word('lineJoin', 44, ['miter', 'round', 'bevel']);
  word('textAlign', 0, ['start', 'end', 'left', 'right', 'center']); word('textBaseline', 0, BASES); word('direction', 0, ['ltr', 'rtl', 'inherit']); word('imageSmoothingQuality', 0, ['low', 'medium', 'high']);
  own('imageSmoothingEnabled', function (v) { this[LOOK].imageSmoothingEnabled = !!v; $.paint(this[CTX], 48, v ? 1 : 0); });
  own('font', function (v) { v = String(v); if (v !== this[LOOK].font && $.font(this[CTX], v, parseFloat(this[LOOK].letterSpacing) || 0) !== null) this[LOOK].font = v.trim(); });
  own('letterSpacing', function (v) { if (/^-?[\d.]+px$/.test(v)) { this[LOOK].letterSpacing = v; $.font(this[CTX], this[LOOK].font, parseFloat(v)); } });
  for (const k of ['wordSpacing', 'fontKerning', 'fontStretch', 'fontVariantCaps', 'textRendering', 'filter', 'lang']) own(k, function (v) { this[LOOK][k] = String(v); });
  tagged(C); expose(C);
  return C;
};
const BASES = ['alphabetic', 'top', 'hanging', 'middle', 'ideographic', 'bottom'];
const freshLook = c => { c[LOOK] = { ...LOOKS, dash: [] }; };
const finite = a => { a = a.map(Number); if (!a.every(isFinite)) throw new TypeError('The provided double value is non-finite.'); return a; };
const plain = t => String(t).replace(/[\t\n\f\r\v]/g, ' ');
const isRtl = c => { const d = c[LOOK].direction; return d === 'rtl' || d === 'inherit' && c.canvas instanceof HTMLCanvasElement && $.isRendered(c.canvas) && getComputedStyle(c.canvas).direction === 'rtl'; };
const shareOf = c => { const a = c[LOOK].textAlign; return a === 'center' ? 0.5 : a === 'left' ? 0 : a === 'right' ? 1 : (a === 'end') !== isRtl(c) ? 1 : 0; };
const baseOf = c => BASES.indexOf(c[LOOK].textBaseline);
const writes = (c, t, x, y, max, lines) => { x = +x; y = +y; if (isFinite(x) && isFinite(y) && (max === undefined || isFinite(max))) $.text(c[CTX], plain(t), x, y, max === undefined ? undefined : +max, shareOf(c), baseOf(c), lines); };
// Gradients may get more colours after they were set.
const ready = (c, k, which) => {
  const v = c[LOOK][k]; if (typeof v === 'string') return;
  const s = v[S]; if (c[LOOK][k + 'Version'] === s.version) return;
  c[LOOK][k + 'Version'] = s.version;
  if (v instanceof CanvasGradient) $.gradientInk(c[CTX], which, s.kind, s.at, s.stops, s.colors); else $.patternInk(c[CTX], which, s.source, s.x, s.y, s.at);
};
const shaped = (c, op, p, rule) => {
  if (p instanceof Path2D) return $.drawPath(c[CTX], op, p[LIST], rule === 'evenodd' ? 1 : 0);
  if (p !== undefined && p !== 'evenodd' && p !== 'nonzero') throw new TypeError(`The provided value '${p}' is not a valid enum value of type CanvasFillRule.`);
  $.paint(c[CTX], op, p === 'evenodd' ? 1 : 0);
};
const CanvasRenderingContext2D = context2D('CanvasRenderingContext2D'), OffscreenCanvasRenderingContext2D = context2D('OffscreenCanvasRenderingContext2D');
[OffscreenCanvas, ImageBitmap, ImageData, Path2D, CanvasGradient, CanvasPattern, TextMetrics].forEach(c => { tagged(c); expose(c); });

// ---- Matrices ----

const NAMES_2D = { a: 0, b: 1, c: 4, d: 5, e: 12, f: 13 }, SAME = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
const times = (a, b) => { const r = []; for (let c = 0; c < 4; c++) for (let l = 0; l < 4; l++) { let s = 0; for (let k = 0; k < 4; k++) s += a[k * 4 + l] * b[c * 4 + k]; r.push(s); } return r; };
class DOMMatrixReadOnly {
  constructor(v = undefined) {
    let m = SAME.slice(), flat = true;
    if (typeof v === 'string') { const l = v === 'none' || !v.trim() ? null : $.matrixOf(v); if (l === null && v.trim() && v !== 'none') throw new DOMException(`Failed to parse '${v}'.`, 'SyntaxError'); if (l) v = l; else v = undefined; }
    if (v !== undefined) {
      const l = [...v].map(Number);
      if (l.length === 6) [m[0], m[1], m[4], m[5], m[12], m[13]] = l; else if (l.length === 16) { m = l; flat = false; } else throw new TypeError('The sequence must contain 6 elements for a 2D matrix or 16 elements for a 3D matrix.');
    }
    hidden(this, S, { m, flat });
  }
  static fromMatrix(o = {}) {
    const r = new this(), m = r[S].m;
    for (let i = 0; i < 16; i++) { const k = `m${(i >> 2) + 1}${i % 4 + 1}`; if (o[k] !== undefined) m[i] = +o[k]; }
    for (const k in NAMES_2D) if (o[k] !== undefined) m[NAMES_2D[k]] = +o[k];
    r[S].flat = o.is2D !== undefined ? !!o.is2D : m.every((v, i) => [0, 1, 4, 5, 12, 13].includes(i) || v === SAME[i]);
    return r;
  }
  static fromFloat32Array(a) { return new this(a); } static fromFloat64Array(a) { return new this(a); }
  get is2D() { return this[S].flat; } get isIdentity() { return this[S].m.every((v, i) => v === SAME[i]); }
  multiply(o = undefined) { return copyOf(this).multiplySelf(o); }
  translate(x = undefined, y, z) { return copyOf(this).translateSelf(x, y, z); }
  scale(...a) { return copyOf(this).scaleSelf(...a); }
  scaleNonUniform(x = undefined, y) { return copyOf(this).scaleSelf(x, y); }
  scale3d(k = undefined, ...o) { return copyOf(this).scale3dSelf(k, ...o); }
  rotate(...a) { return copyOf(this).rotateSelf(...a); }
  rotateFromVector(x = undefined, y) { return copyOf(this).rotateFromVectorSelf(x, y); }
  rotateAxisAngle(...a) { return copyOf(this).rotateAxisAngleSelf(...a); }
  skewX(a = undefined) { return copyOf(this).skewXSelf(a); } skewY(a = undefined) { return copyOf(this).skewYSelf(a); }
  flipX() { return copyOf(this).multiplySelf(new DOMMatrix([-1, 0, 0, 1, 0, 0])); } flipY() { return copyOf(this).multiplySelf(new DOMMatrix([1, 0, 0, -1, 0, 0])); }
  inverse() { return copyOf(this).invertSelf(); }
  transformPoint({ x = 0, y = 0, z = 0, w = 1 } = {}) { const m = this[S].m, at = i => m[i] * x + m[i + 4] * y + m[i + 8] * z + m[i + 12] * w; return new DOMPoint(at(0), at(1), at(2), at(3)); }
  toFloat32Array() { return new Float32Array(this[S].m); } toFloat64Array() { return new Float64Array(this[S].m); }
  toJSON() { const o = {}; for (const k in NAMES_2D) o[k] = this[k]; for (let i = 0; i < 16; i++) { const k = `m${(i >> 2) + 1}${i % 4 + 1}`; o[k] = this[k]; } return { ...o, is2D: this.is2D, isIdentity: this.isIdentity }; }
  toString() { const m = this[S].m; return this.is2D ? `matrix(${[m[0], m[1], m[4], m[5], m[12], m[13]].join(', ')})` : `matrix3d(${m.join(', ')})`; }
}
class DOMMatrix extends DOMMatrixReadOnly {
  static fromMatrix(m) { return super.fromMatrix(m); } static fromFloat32Array(a) { return super.fromFloat32Array(a); } static fromFloat64Array(a) { return super.fromFloat64Array(a); }
  multiplySelf(o = undefined) { const b = DOMMatrix.fromMatrix(o || {})[S], s = this[S]; s.m = times(s.m, b.m); s.flat = s.flat && b.flat; return this; }
  preMultiplySelf(o = undefined) { const b = DOMMatrix.fromMatrix(o || {})[S], s = this[S]; s.m = times(b.m, s.m); s.flat = s.flat && b.flat; return this; }
  translateSelf(x = 0, y = 0, z = 0) { return self16(this, [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, x, y, z, 1], !z); }
  scaleSelf(x = 1, y = x, z = 1, ox = 0, oy = 0, oz = 0) { this.translateSelf(ox, oy, oz); self16(this, [x, 0, 0, 0, 0, y, 0, 0, 0, 0, z, 0, 0, 0, 0, 1], z === 1); return this.translateSelf(-ox, -oy, -oz); }
  scale3dSelf(k = 1, ...o) { return this.scaleSelf(k, k, k, ...o); }
  rotateSelf(x = 0, y, z) { if (y === undefined && z === undefined) [x, y, z] = [0, 0, x]; if (z) this.rotateAxisAngleSelf(0, 0, 1, z); if (y) this.rotateAxisAngleSelf(0, 1, 0, y); if (x) this.rotateAxisAngleSelf(1, 0, 0, x); return this; }
  rotateFromVectorSelf(x = 0, y = 0) { return this.rotateSelf(x || y ? Math.atan2(y, x) * 180 / Math.PI : 0); }
  rotateAxisAngleSelf(x = 0, y = 0, z = 0, a = 0) {
    const l = Math.hypot(x, y, z); if (!l) return this; x /= l; y /= l; z /= l; a *= Math.PI / 180;
    const c = Math.cos(a), s = Math.sin(a), t = 1 - c;
    return self16(this, [t * x * x + c, t * x * y + s * z, t * x * z - s * y, 0, t * x * y - s * z, t * y * y + c, t * y * z + s * x, 0, t * x * z + s * y, t * y * z - s * x, t * z * z + c, 0, 0, 0, 0, 1], !x && !y);
  }
  skewXSelf(a = 0) { return self16(this, [1, 0, 0, 0, Math.tan(a * Math.PI / 180), 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1], true); }
  skewYSelf(a = 0) { return self16(this, [1, Math.tan(a * Math.PI / 180), 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1], true); }
  setMatrixValue(v) { this[S] = new DOMMatrix(v)[S]; return this; }
  invertSelf() {
    // Gauss and Jordan, with the columns as rows.
    const m = this[S].m, l = [0, 1, 2, 3].map(r => [...m.slice(r * 4, r * 4 + 4), ...[0, 1, 2, 3].map(c => c === r ? 1 : 0)]);
    for (let i = 0; i < 4; i++) {
      let p = i; for (let r = i + 1; r < 4; r++) if (Math.abs(l[r][i]) > Math.abs(l[p][i])) p = r;
      if (!l[p][i]) { this[S].m = m.map(() => NaN); this[S].flat = false; return this; }
      [l[i], l[p]] = [l[p], l[i]]; const d = l[i][i]; l[i] = l[i].map(v => v / d);
      for (let r = 0; r < 4; r++) if (r !== i && l[r][i]) { const k = l[r][i]; l[r] = l[r].map((v, c) => v - k * l[i][c]); }
    }
    this[S].m = l.flatMap(r => r.slice(4)).map(v => v + 0); return this;
  }
}
const self16 = (t, m, flat) => { const s = t[S]; s.m = times(s.m, m); s.flat = s.flat && flat; return t; };
const copyOf = m => { const r = new DOMMatrix(); r[S].m = m[S].m.slice(); r[S].flat = m[S].flat; return r; };
const matrixField = (k, i) => {
  accessor(DOMMatrixReadOnly.prototype, k, function () { return this[S].m[i]; });
  accessor(DOMMatrix.prototype, k, function () { return this[S].m[i]; }, function (v) { this[S].m[i] = +v; if (![0, 1, 4, 5, 12, 13].includes(i) && +v !== SAME[i]) this[S].flat = false; });
};
for (const k in NAMES_2D) matrixField(k, NAMES_2D[k]);
for (let i = 0; i < 16; i++) matrixField(`m${(i >> 2) + 1}${i % 4 + 1}`, i);
[DOMMatrixReadOnly, DOMMatrix].forEach(c => { tagged(c); expose(c); });
define('WebKitCSSMatrix', DOMMatrix);
const Media = element('HTMLMediaElement', '', 'src:u preload autoplay:b loop:b controls:b crossOrigin:c defaultMuted:b:muted', class extends HTMLElement {});
const HTMLVideoElement = element('HTMLVideoElement', 'video', 'poster:u width:n height:n playsInline:b', class extends Media {});
const Audio = element('HTMLAudioElement', 'audio', '', class extends Media {});
factory('Audio', src => { const a = doc.createElement('audio'); a.preload = 'auto'; if (src !== undefined) a.src = src; return a; }, Audio.prototype);
element('HTMLSourceElement', 'source', 'src:u srcset sizes media type width:n height:n');
constants(element('HTMLTrackElement', 'track', 'src:u srclang label default:b', class extends HTMLElement {
  get kind() { const k = this.getAttribute('kind'); return k === null ? 'subtitles' : ['subtitles', 'captions', 'descriptions', 'chapters', 'metadata'].includes(k.toLowerCase()) ? k.toLowerCase() : 'metadata'; } set kind(v) { this.setAttribute('kind', v); }
  get readyState() { return this[READ] || 0; } get track() { return cached(this, 'track', () => { const t = new TextTrack(S, '', '', '', '', 'disabled'); t[S].owner = this; return t; }); }
}), { NONE: 0, LOADING: 1, LOADED: 2, ERROR: 3 });
element('HTMLDialogElement', 'dialog', 'open:b', class extends HTMLElement {
  get returnValue() { return cached(this, 'returnValue', () => ''); } set returnValue(v) { this.returnValue; this[CACHE].returnValue = String(v); }
  get closedBy() { const v = (this.getAttribute('closedby') || '').toLowerCase(); return /^(any|closerequest|none)$/.test(v) ? v : MODALS.includes(this) ? 'closerequest' : 'none'; } set closedBy(v) { this.setAttribute('closedby', v); }
  show() { if (!this.open) openDialog(this); else if (MODALS.includes(this)) throw new DOMException("Failed to execute 'show' on 'HTMLDialogElement': The dialog is already open as modal, and therefore cannot be opened as non-modal.", 'InvalidStateError'); }
  showModal() {
    const no = why => { throw new DOMException("Failed to execute 'showModal' on 'HTMLDialogElement': " + why, 'InvalidStateError'); };
    if (this.open) { if (MODALS.includes(this)) return; no('The dialog is already open as non-modal, and therefore cannot be opened as modal.'); }
    if (!this.isConnected) no('The element is not in a Document.');
    openDialog(this, true);
  }
  close(v) {
    if (!this.open) return;
    dispatch(this, new ToggleEvent('beforetoggle', { oldState: 'open', newState: 'closed' }), true);
    if (!this.open) return;
    this.removeAttribute('open'); this.removeAttribute('data-fastshark-modal'); toggled(this, 'closed');
    const i = MODALS.indexOf(this); if (i >= 0) MODALS.splice(i, 1);
    if (v !== undefined) this.returnValue = v;
    const before = CAME_FROM.get(this); CAME_FROM.delete(this);
    if (before && before.isConnected && (i >= 0 || isInside(doc.activeElement, this))) before.focus({ preventScroll: true });
    $.task(() => dispatch(this, new Event('close'), true));
  }
  requestClose(v) { if (this.open && dispatch(this, new Event('cancel', { cancelable: true }), true)) this.close(v); }
});
// Modal dialogs, the last one on top, and who had the focus before.
const MODALS = [], CAME_FROM = new WeakMap();
const openDialog = (d, modal) => {
  if (!dispatch(d, new ToggleEvent('beforetoggle', { cancelable: true, oldState: 'closed', newState: 'open' }), true) || d.open) return;
  d.setAttribute('open', '');
  if (modal) { d.setAttribute('data-fastshark-modal', ''); MODALS.push(d); for (const p of [...POPOVERS]) if (p.popover !== 'manual' && !isInside(d, p)) p.hidePopover(); }
  toggled(d, 'open'); CAME_FROM.set(d, doc.activeElement);
  const f = d.querySelector('[autofocus]') || d.querySelector('input,button,select,textarea,a[href],[tabindex]') || d; f.focus();
};
// Buttons that say what they do to another element.
const pointing = (proto, name, attr) => accessor(proto, name, function () {
  const id = this.getAttribute(attr), set = this[CACHE] && this[CACHE][name], root = this.getRootNode();
  return id === '' && set ? set.isConnected ? set : null : id && root.getElementById ? root.getElementById(id) : null;
}, function (e) { if (e === null || e === undefined) { this.removeAttribute(attr); return; } this.setAttribute(attr, ''); cached(this, name, () => e); this[CACHE][name] = e; });
for (const p of [window.HTMLButtonElement.prototype, window.HTMLInputElement.prototype]) {
  pointing(p, 'popoverTargetElement', 'popovertarget');
  accessor(p, 'popoverTargetAction', function () { const v = (this.getAttribute('popovertargetaction') || '').toLowerCase(); return v === 'show' || v === 'hide' ? v : 'toggle'; }, function (v) { this.setAttribute('popovertargetaction', v); });
}
const COMMANDS = /^(toggle-popover|show-popover|hide-popover|close|request-close|show-modal|--.*)$/i;
pointing(window.HTMLButtonElement.prototype, 'commandForElement', 'commandfor');
accessor(window.HTMLButtonElement.prototype, 'command', function () { const v = this.getAttribute('command') || ''; return COMMANDS.test(v) ? v.startsWith('--') ? v : v.toLowerCase() : ''; }, function (v) { this.setAttribute('command', v); });
eventClass('CommandEvent', Event, { source: null, command: '' });
const order = b => {
  const t = b.localName === 'button' && b.hasAttribute('commandfor') ? b.commandForElement : null, what = t && b.command;
  if (what) {
    if (!dispatch(t, trust(new CommandEvent('command', { cancelable: true, composed: true, source: b, command: what })), true)) return;
    const [verb, on] = what.split('-');
    if (on === 'popover' && t.popover !== null) t.togglePopover({ source: b, force: verb === 'toggle' ? undefined : verb === 'show' });
    else if (t.localName === 'dialog') { if (what === 'show-modal') { if (!t.open && t.isConnected) t.showModal(); } else if (what === 'close') t.close(b.getAttribute('value') === null ? undefined : b.value); else if (what === 'request-close') t.requestClose(b.getAttribute('value') === null ? undefined : b.value); }
  }
  if (b.hasAttribute('commandfor')) return;
  const p = b.popoverTargetElement;
  if (p && p.popover !== null) { const how = b.popoverTargetAction; p.togglePopover({ source: b, force: how === 'toggle' ? undefined : how === 'show' }); }
};
element('HTMLDetailsElement', 'details', 'name', class extends HTMLElement { get open() { return $.flag(this, 'open'); } set open(v) { if (this.open !== !!v) { $.setFlag(this, 'open', !!v); this.toggleAttribute('open', !!v); $.task(() => dispatch(this, new Event('toggle'))); } } });
const fitting = (e, name) => { if (e === null || e === undefined) return; if (!(e instanceof HTMLElement)) throw new TypeError("Failed to convert value to 'HTMLElement'."); if (e.localName !== name) throw new DOMException(`Not a ${name} element.`, 'HierarchyRequestError'); };
const Table = element('HTMLTableElement', 'table', 'border cellPadding cellSpacing width align bgColor frame rules summary', class extends HTMLElement {
  get rows() { return $.live(this, ':scope > tr, :scope > thead > tr, :scope > tbody > tr, :scope > tfoot > tr'); }
  get tBodies() { return $.live(this, ':scope > tbody'); }
  get tHead() { return this.querySelector(':scope > thead'); } get tFoot() { return this.querySelector(':scope > tfoot'); } get caption() { return this.querySelector(':scope > caption'); }
  set tHead(e) { fitting(e, 'thead'); this.deleteTHead(); if (e) this.insertBefore(e, [...this.children].find(c => !/^(caption|colgroup)$/.test(c.localName)) || null); }
  set tFoot(e) { fitting(e, 'tfoot'); this.deleteTFoot(); if (e) this.append(e); }
  set caption(e) { fitting(e, 'caption'); this.deleteCaption(); if (e) this.prepend(e); }
  createTHead() { return this.tHead || this.insertBefore(doc.createElement('thead'), this.firstChild); }
  createTBody() { return this.appendChild(doc.createElement('tbody')); }
  deleteTHead() { this.tHead?.remove(); } deleteTFoot() { this.tFoot?.remove(); } deleteCaption() { this.caption?.remove(); }
  createTFoot() { return this.tFoot || this.appendChild(doc.createElement('tfoot')); }
  createCaption() { return this.caption || this.insertBefore(doc.createElement('caption'), this.firstChild); }
  insertRow(i = -1) { const r = this.rows, tr = doc.createElement('tr'); if (!r.length) (this.tBodies[0] || this.createTBody()).appendChild(tr); else if (i < 0 || i >= r.length) r[r.length - 1].parentNode.appendChild(tr); else r[i].before(tr); return tr; }
  deleteRow(i) { const r = this.rows; r[i < 0 ? r.length - 1 : i].remove(); }
});
element('HTMLTableSectionElement', 'thead tbody tfoot', 'align ch:s:char chOff:s:charoff vAlign', class extends HTMLElement {
  get rows() { return $.live(this, ':scope > tr'); }
  insertRow(i = -1) { const tr = doc.createElement('tr'); this.insertBefore(tr, i < 0 ? null : this.rows[i] || null); return tr; }
  deleteRow(i) { const r = this.rows; r[i < 0 ? r.length - 1 : i].remove(); }
});
element('HTMLTableRowElement', 'tr', 'align ch:s:char chOff:s:charoff vAlign bgColor', class extends HTMLElement {
  get cells() { return $.live(this, ':scope > td, :scope > th'); }
  get rowIndex() { const t = this.closest('table'); return t ? Array.prototype.indexOf.call(t.rows, this) : -1; }
  get sectionRowIndex() { return this.parentNode ? Array.prototype.indexOf.call(this.parentNode.rows || [], this) : -1; }
  insertCell(i = -1) { const td = doc.createElement('td'); this.insertBefore(td, i < 0 ? null : this.cells[i] || null); return td; }
  deleteCell(i) { const c = this.cells; c[i < 0 ? c.length - 1 : i].remove(); }
});
element('HTMLTableCellElement', 'td th', 'headers abbr scope width height align axis ch:s:char chOff:s:charoff noWrap:b vAlign bgColor', class extends HTMLElement {
  get cellIndex() { return this.parentNode ? Array.prototype.indexOf.call(this.parentNode.cells || [], this) : -1; }
  get colSpan() { return parseInt(this.getAttribute('colspan')) || 1; } set colSpan(v) { this.setAttribute('colspan', v); }
  get rowSpan() { return parseInt(this.getAttribute('rowspan')) || 1; } set rowSpan(v) { this.setAttribute('rowspan', v); }
});
element('HTMLTableCaptionElement', 'caption', 'align'); element('HTMLTableColElement', 'col colgroup', 'span:n align ch:s:char chOff:s:charoff vAlign width');
element('HTMLHtmlElement', 'html', 'version'); element('HTMLHeadElement', 'head'); element('HTMLTitleElement', 'title', '', class extends HTMLElement { get text() { return this.textContent; } set text(v) { this.textContent = v; } });
element('HTMLBaseElement', 'base', 'href:u target'); element('HTMLMetaElement', 'meta', 'name content httpEquiv:s:http-equiv media charset scheme');
element('HTMLBodyElement', 'body', 'bgColor text link vLink aLink background');
element('HTMLDivElement', 'div', 'align'); element('HTMLSpanElement', 'span'); element('HTMLParagraphElement', 'p', 'align'); element('HTMLHeadingElement', 'h1 h2 h3 h4 h5 h6', 'align');
element('HTMLUListElement', 'ul', 'type compact:b'); element('HTMLOListElement', 'ol', 'type start:n reversed:b compact:b'); element('HTMLLIElement', 'li', 'type value:n'); element('HTMLDListElement', 'dl', 'compact:b'); element('HTMLMenuElement', 'menu', 'compact:b');
element('HTMLBRElement', 'br', 'clear'); element('HTMLHRElement', 'hr', 'align color noShade:b size width'); element('HTMLPreElement', 'pre listing xmp', 'width:n'); element('HTMLQuoteElement', 'q blockquote', 'cite:u'); element('HTMLModElement', 'ins del', 'cite:u dateTime');
element('HTMLTimeElement', 'time', 'dateTime'); element('HTMLDataElement', 'data', 'value'); element('HTMLDataListElement', 'datalist', '', class extends HTMLElement { get options() { return $.live(this, 'option'); } });
element('HTMLProgressElement', 'progress', '', class extends HTMLElement { get value() { return +this.getAttribute('value') || 0; } set value(v) { this.setAttribute('value', v); } get max() { return +this.getAttribute('max') || 1; } set max(v) { this.setAttribute('max', v); } get position() { return this.hasAttribute('value') ? this.value / this.max : -1; } });
element('HTMLMeterElement', 'meter', 'low high optimum min', class extends HTMLElement { get value() { return +this.getAttribute('value') || 0; } set value(v) { this.setAttribute('value', v); } get max() { return +this.getAttribute('max') || 1; } set max(v) { this.setAttribute('max', v); } });
element('HTMLPictureElement', 'picture'); element('HTMLMapElement', 'map', 'name', class extends HTMLElement { get areas() { return $.live(this, 'area'); } }); element('HTMLObjectElement', 'object', 'data:u type name width height useMap align archive code declare:b hspace:n standby vspace:n codeBase:u codeType border'); element('HTMLEmbedElement', 'embed', 'src:u type width height align name'); element('HTMLParamElement', 'param', 'name value type valueType'); element('HTMLFontElement', 'font', 'color face size'); element('HTMLMarqueeElement', 'marquee', 'behavior bgColor direction height hspace:n vspace:n trueSpeed:b width', class extends HTMLElement { get loop() { const v = parseInt(this.getAttribute('loop')); return v > 0 ? v : -1; } set loop(v) { this.setAttribute('loop', v); } get scrollAmount() { const v = parseInt(this.getAttribute('scrollamount')); return v >= 0 ? v : 6; } set scrollAmount(v) { this.setAttribute('scrollamount', v); } get scrollDelay() { const v = parseInt(this.getAttribute('scrolldelay')); return v >= 0 ? v : 85; } set scrollDelay(v) { this.setAttribute('scrolldelay', v); } });
element('HTMLDirectoryElement', 'dir', 'compact:b'); element('HTMLFrameSetElement', 'frameset', 'cols rows');
// What happens to the window can also be written there.
for (const C of [HTMLBodyElement, HTMLFrameSetElement]) for (const n of 'blur error focus load resize scroll afterprint beforeprint beforeunload hashchange languagechange message messageerror offline online pagehide pageshow popstate rejectionhandled storage unhandledrejection unload'.split(' ')) accessor(C.prototype, 'on' + n, function () { return window['on' + n]; }, function (f) { window['on' + n] = f; }); element('HTMLFrameElement', 'frame', 'name scrolling src:u frameBorder longDesc:u noResize:b marginHeight marginWidth');
const Unknown = element('HTMLUnknownElement', '');
for (const n of 'Path:path Circle:circle Rect:rect Line:line Polygon:polygon Polyline:polyline Ellipse:ellipse G:g Defs:defs Use:use Text:text TSpan:tspan Image:image Symbol:symbol LinearGradient:lineargradient RadialGradient:radialgradient Stop:stop ClipPath:clippath Mask:mask Pattern:pattern Filter:filter ForeignObject:foreignobject A:a View:view Marker:marker TextPath:textpath Title:title Desc:desc Style:style Script:script Animate:animate AnimateTransform:animatetransform Metadata:metadata'.split(' ')) { const [a, b] = n.split(':'); element(`SVG${a}Element`, 'svg:' + b, '', null, SVGGraphicsElement); }
// The parts of filters, with the types of their attributes: a name, the kind,
// what it is when it is not there, and how the attribute is called.
const CHANNEL = 'e/A/R,G,B,A', FUNC = 'type:e/identity/identity,table,discrete,linear,gamma tableValues:l slope:n/1 intercept:n amplitude:n/1 exponent:n/1 offset:n';
const FILTERS = {
  Blend: 'in1:s//in in2:s mode:e/normal/normal,multiply,screen,darken,lighten,overlay,color-dodge,color-burn,hard-light,soft-light,difference,exclusion,hue,saturation,color,luminosity', ColorMatrix: 'in1:s//in type:e/matrix/matrix,saturate,hueRotate,luminanceToAlpha values:l', ComponentTransfer: 'in1:s//in',
  Composite: 'in2:s in1:s//in operator:e/over/over,in,out,atop,xor,arithmetic k1:n k2:n k3:n k4:n', ConvolveMatrix: 'in1:s//in orderX:i/3/order/0 orderY:i/3/order/1 kernelMatrix:l divisor:n/1 bias:n targetX:i targetY:i edgeMode:e/duplicate/duplicate,wrap,none kernelUnitLengthX:n//kernelUnitLength/0 kernelUnitLengthY:n//kernelUnitLength/1 preserveAlpha:b',
  DiffuseLighting: 'in1:s//in surfaceScale:n/1 diffuseConstant:n/1 kernelUnitLengthX:n//kernelUnitLength/0 kernelUnitLengthY:n//kernelUnitLength/1', DisplacementMap: `in1:s//in in2:s scale:n xChannelSelector:${CHANNEL} yChannelSelector:${CHANNEL}`,
  DropShadow: 'dx:n/2 dy:n/2 stdDeviationX:n/2/stdDeviation/0 stdDeviationY:n/2/stdDeviation/1 in1:s//in', Flood: '', GaussianBlur: 'in1:s//in stdDeviationX:n//stdDeviation/0 stdDeviationY:n//stdDeviation/1', Image: 'href:s', Merge: '', Morphology: 'in1:s//in operator:e/erode/erode,dilate radiusX:n//radius/0 radiusY:n//radius/1',
  Offset: 'in1:s//in dx:n dy:n', SpecularLighting: 'in1:s//in surfaceScale:n/1 specularConstant:n/1 specularExponent:n/1 kernelUnitLengthX:n//kernelUnitLength/0 kernelUnitLengthY:n//kernelUnitLength/1', Tile: 'in1:s//in', Turbulence: 'baseFrequencyX:n//baseFrequency/0 baseFrequencyY:n//baseFrequency/1 numOctaves:i/1 seed:n stitchTiles:e/noStitch/stitch,noStitch type:e/turbulence/fractalNoise,turbulence',
  // These belong to one of the others and have no area of their own.
  MergeNode: 'in1:s//in', DistantLight: 'azimuth:n elevation:n', PointLight: 'x:n y:n z:n', SpotLight: 'x:n y:n z:n pointsAtX:n pointsAtY:n pointsAtZ:n specularExponent:n/1 limitingConeAngle:n', FuncR: FUNC, FuncG: FUNC, FuncB: FUNC, FuncA: FUNC,
};
const PLAIN_PART = /^(MergeNode|DistantLight|PointLight|SpotLight|Func.)$/;
for (const n in FILTERS) element(`SVGFE${n}Element`, 'svg:fe' + n.toLowerCase(), '', null, SVGElement);
for (const n of ['AnimateMotion', 'Set', 'MPath']) element(`SVG${n}Element`, 'svg:' + n.toLowerCase(), '', null, SVGElement);
tags['svg:svg'] = SVGSVGElement.prototype;
// What drawings have in common, by those that build on it.
for (const [n, Base] of [['Geometry', 'Graphics'], ['TextContent', 'Graphics'], ['TextPositioning', 'TextContent'], ['Gradient', ''], ['Animation', ''], ['ComponentTransferFunction', '']]) element(`SVG${n}Element`, '', '', null, Base === 'Graphics' ? SVGGraphicsElement : Base ? window[`SVG${Base}Element`] : SVGElement);
for (const [n, all] of [['Geometry', 'Path Rect Circle Ellipse Line Polygon Polyline'], ['TextContent', 'TextPath'], ['TextPositioning', 'Text TSpan'], ['Gradient', 'LinearGradient RadialGradient'], ['Animation', 'Animate AnimateMotion AnimateTransform Set'], ['ComponentTransferFunction', 'FEFuncR FEFuncG FEFuncB FEFuncA'], ['', 'Stop Pattern Mask ClipPath Filter Marker View Script Style Title Desc Metadata']]) for (const k of all.split(' ')) Object.setPrototypeOf(window[`SVG${k}Element`].prototype, (n ? window[`SVG${n}Element`] : SVGElement).prototype);
Object.assign(tags, { '*': HTMLElement.prototype, '?': Unknown.prototype, 'svg:*': SVGElement.prototype, 'math:*': MathMLElement.prototype, '#text': Text.prototype, '#comment': Comment.prototype, '#fragment': DocumentFragment.prototype, '#shadow': ShadowRoot.prototype, '#doctype': DocumentType.prototype, '#instruction': ProcessingInstruction.prototype, '#cdata': CDATASection.prototype, '#element': Element.prototype, '#unknown': HTMLElement.prototype });

// ---- The document ----

class Document extends Node {
  constructor() { return $.xmlDocument('application/xml')[0]; }
  get defaultView() { return this === doc ? window : null; }
  get implementation() { return cached(this, 'implementation', () => { const i = Object.create(DOMImplementation.prototype); hidden(i, S, this); return i; }); }
  get doctype() { for (let n = this.firstChild; n && n.nodeType !== 1; n = n.nextSibling) if (n.nodeType === 10) return n; return null; }
  get compatMode() { return $.quirks ? 'BackCompat' : 'CSS1Compat'; }
  get characterSet() { return $.charset; } get charset() { return $.charset; } get inputEncoding() { return $.charset; }
  get contentType() { return $.contentType(this); }
  get URL() { return this === doc ? $.address() : 'about:blank'; } get documentURI() { return this.URL; }
  get domain() { return location.hostname; } set domain(v) {}
  get referrer() { return $.referrer; }
  get lastModified() { const d = new Date(), p = n => String(n).padStart(2, '0'); return `${p(d.getMonth() + 1)}/${p(d.getDate())}/${d.getFullYear()} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`; }
  get location() { return this === doc ? location : null; } set location(v) { location.href = v; }
  get cookie() { return $.cookie(); } set cookie(v) { $.setCookie(String(v)); }
  get title() { const t = this.querySelector('head > title') || this.querySelector('title'); return t ? t.textContent.replace(/[\t\n\f\r ]+/g, ' ').trim() : ''; }
  set title(v) { let t = this.querySelector('title'); if (!t) { t = doc.createElement('title'); (this.head || this.documentElement).appendChild(t); } t.textContent = v; }
  get readyState() { return this === doc ? $.ready() : 'complete'; }
  get visibilityState() { return $.visible() ? 'visible' : 'hidden'; } get hidden() { return !$.visible(); }
  get webkitVisibilityState() { return this.visibilityState; } get webkitHidden() { return this.hidden; }
  get prerendering() { return false; } get wasDiscarded() { return false; }
  get activeElement() { const e = $.focused(); return e && $.hasShadows() ? seenFrom(this, e) || this.body : e || this.body; }
  hasFocus() { return $.hasFocus(); }
  get currentScript() { return $.current(); }
  get scrollingElement() { return this.documentElement; }
  get images() { return this.getElementsByTagName('img'); } get forms() { return this.getElementsByTagName('form'); }
  get links() { return $.live(this, 'a[href],area[href]'); } get scripts() { return this.getElementsByTagName('script'); }
  get anchors() { return $.live(this, 'a[name]'); } get embeds() { return this.getElementsByTagName('embed'); } get plugins() { return this.embeds; } get applets() { return $.live(this, ':not(*)'); }
  clear() {} captureEvents() {} releaseEvents() {} // still there for old pages, and do nothing
  get all() { return $.all; } // otherwise old pages take us for Internet Explorer
  get styleSheets() { return sheetsIn(this); }
  get fonts() { return fonts; }
  get fullscreenElement() { return fullElement(); } get webkitFullscreenElement() { return fullElement(); } get webkitCurrentFullScreenElement() { return fullElement(); } get webkitIsFullScreen() { return !!fullElement(); }
  get fullscreenEnabled() { return true; } get webkitFullscreenEnabled() { return true; } get fullscreen() { return !!fullElement(); } get pointerLockElement() { return null; } get pictureInPictureElement() { return smallElement(this); } get pictureInPictureEnabled() { return true; } exitPictureInPicture() { return SMALL.e ? new Promise(ok => { SMALL.leaving.push(ok); $.small(null); leaveSmall(); }) : Promise.reject(new DOMException("Failed to execute 'exitPictureInPicture' on 'Document': There is no Picture-in-Picture element in this document.", 'InvalidStateError')); }
  get designMode() { return this === doc && EDIT.design ? 'on' : 'off'; } set designMode(v) { if (this === doc) EDIT.design = /^on$/i.test(v); } get dir() { return this.documentElement.dir; } set dir(v) { this.documentElement.dir = v; }
  get children() { return $.live(this, ''); }
  createEvent(kind) { const c = { event: Event, events: Event, htmlevents: Event, customevent: CustomEvent, mouseevent: MouseEvent, mouseevents: MouseEvent, uievent: UIEvent, uievents: UIEvent, keyboardevent: window.KeyboardEvent, focusevent: window.FocusEvent, messageevent: window.MessageEvent, textevent: window.TextEvent , compositionevent: window.CompositionEvent, storageevent: window.StorageEvent, dragevent: window.DragEvent, hashchangeevent: window.HashChangeEvent, beforeunloadevent: window.BeforeUnloadEvent, devicemotionevent: window.DeviceMotionEvent, deviceorientationevent: window.DeviceOrientationEvent, svgevents: Event }[String(kind).toLowerCase()]; if (!c) throw new DOMException(`The provided event type ('${kind}') is invalid.`, 'NotSupportedError'); return new c(''); }
  createAttribute(n) { need(arguments, 1); n = String(n); $.checkName(n); return newAttr(null, $.isXml(this) ? n : n.toLowerCase(), null, '', this); }
  createAttributeNS(ns, n) { need(arguments, 2); ns = ns === null || ns === undefined || ns === '' ? null : String(ns); n = String(n); $.checkName(n, ns, true); return newAttr(null, n, ns, '', this); }
  createCDATASection(t) { need(arguments, 1); return $.make(this, 'cdata', t); }
  createProcessingInstruction(t, d) { need(arguments, 2); return $.make(this, 'instruction', t, d); }
  createRange() { return newRange(this, 0, this, 0); }
  createTreeWalker(root, what = -1, filter = null) { return new TreeWalker(root, what, filter); }
  createNodeIterator(root, what = -1, filter = null) { return new NodeIterator(root, what, filter); }
  importNode(n, deep = false) {
    if (!(n && (n[ATTR] || $.isNode(n)))) throw new TypeError("Failed to execute 'importNode' on 'Document': parameter 1 is not of type 'Node'.");
    if (n.nodeType === 9 || n.nodeType === 11 && $.host(n)) throw new DOMException(`Failed to execute 'importNode' on 'Document': The node provided is a ${n.nodeType === 9 ? 'document' : 'shadow root'}, which may not be imported.`, 'NotSupportedError');
    if (n[ATTR]) return newAttr(null, n.name, n.namespaceURI, n.value, this);
    const c = n.cloneNode(typeof deep === 'object' && deep ? !deep.selfOnly : deep); if ($.contentNode(c)) $.setOwner(c, this); if (this === doc) $.upgradeAll(c); return c;
  }
  adoptNode(n) {
    if (!(n && (n[ATTR] || $.isNode(n)))) throw new TypeError("Failed to execute 'adoptNode' on 'Document': parameter 1 is not of type 'Node'.");
    if (n.nodeType === 9) throw new DOMException("Failed to execute 'adoptNode' on 'Document': The node provided is of type '#document', which may not be adopted.", 'NotSupportedError');
    if (n.nodeType === 11 && $.host(n)) throw new DOMException('A shadow root cannot be adopted.', 'HierarchyRequestError');
    if (n[ATTR]) { if (n[ATTR].e) n[ATTR].e.removeAttributeNode(n); n[ATTR].doc = this; return n; }
    if (n.parentNode) n.parentNode.removeChild(n); $.setOwner(n, this); return n;
  }
  getElementsByName(n) { return $.live(this, `[name="${CSS.escape(n)}"]`, NodeList.prototype); }
  elementFromPoint(x, y) { return seenFrom(this, $.elementAt(+x, +y)); }
  elementsFromPoint(x, y) { const all = []; for (let e = this.elementFromPoint(x, y); e; e = e.parentElement) all.push(e); return all; }
  caretRangeFromPoint(x = 0, y = 0) { const p = caretFrom(this, +x, +y); if (!p) return null; const r = this.createRange(); if (p[0].localName === 'input' || p[0].localName === 'textarea') r.selectNode(p[0]), r.collapse(true); else r.setStart(...p); return r; }
  caretPositionFromPoint(x, y) { need(arguments, 2); const p = caretFrom(this, +x, +y); return p && new CaretPosition(S, { offsetNode: p[0], offset: p[1] }); }
  getSelection() { return selection; }
  execCommand(name, ui = undefined, value) {
    switch (String(name).toLowerCase()) {
      case 'copy': case 'cut': return $.acting() ? $.copyNow(String(name).toLowerCase() === 'cut') : false;
      case 'selectall': selection.selectAllChildren(doc.body); return true;
      case 'unselect': selection.removeAllRanges(); return true;
      case 'defaultparagraphseparator': case 'stylewithcss': return true;
    }
    return command(String(name).toLowerCase(), value);
  }
  queryCommandSupported(name) { name = String(name).toLowerCase(); return /^(copy|cut|selectall|unselect|defaultparagraphseparator|stylewithcss)$/.test(name) || name in EDITS; }
  queryCommandEnabled(name) { name = String(name).toLowerCase(); return name in EDITS ? !!editing() : this.queryCommandSupported(name); } queryCommandIndeterm() { return false; }
  queryCommandState(name) { const h = editing(); name = String(name).toLowerCase(); return !!h && name in DRESSES && !!looks(h, name); } queryCommandValue() { return ''; }
  write(...t) { $.write(t.join('')); } writeln(...t) { $.write(t.join('') + '\n'); }
  open() { if (this === doc) $.openDocument(); return this; } close() { if (this === doc) $.closeDocument(); }
  exitFullscreen() { return leaveFull(); } webkitExitFullscreen() { leaveFull().catch(() => {}); } webkitCancelFullScreen() { this.webkitExitFullscreen(); } exitPointerLock() {} hasStorageAccess() { return Promise.resolve(!around.length); } requestStorageAccess() { return around.length ? Promise.reject(new DOMException("requestStorageAccess not allowed", "NotAllowedError")) : Promise.resolve(); }
}
for (const [name, of] of [['bgColor', 'bgColor'], ['fgColor', 'text'], ['linkColor', 'link'], ['vlinkColor', 'vLink'], ['alinkColor', 'aLink']]) accessor(Document.prototype, name, function () { return this.body?.[of] ?? ''; }, function (v) { if (this.body) this.body[of] = v; });
mix(Document, parentMethods);
handlers(Document.prototype, GLOBAL_EVENTS + ' readystatechange visibilitychange fullscreenchange fullscreenerror pointerlockchange');
class HTMLDocument extends Document {}

// ---- Animations ----

const kebab = k => k === 'cssFloat' ? 'float' : k === 'cssOffset' ? 'offset' : k.startsWith('--') ? k : k.replace(/[A-Z]/g, c => '-' + c.toLowerCase());
const framesOf = k => {
  if (k === null || k === undefined) return [];
  let list;
  if (typeof k[Symbol.iterator] === 'function') list = [...k].map(f => ({ ...f }));
  else {
    const at = [], of = n => at[n] || (at[n] = {}), many = v => Array.isArray(v) ? v : [v];
    list = [];
    for (const p in k) if (!['offset', 'easing', 'composite'].includes(p)) { const v = many(k[p]); v.forEach((x, i) => { const o = v.length === 1 ? 1 : i / (v.length - 1); let f = list.find(f => Math.abs(f.offset - o) < 1e-9); if (!f) list.push(f = { offset: o }); f[p] = x; }); }
    list.sort((a, b) => a.offset - b.offset);
    if (k.offset !== undefined) many(k.offset).forEach((o, i) => { if (list[i] && o !== null) list[i].offset = o; });
    if (k.composite !== undefined) { const c = many(k.composite); list.forEach((f, i) => { f.composite = c[i % c.length]; }); }
    if (k.easing !== undefined) { const e = many(k.easing); list.forEach((f, i) => { f.easing = e[i % e.length]; }); }
  }
  let last = 0;
  list.forEach(f => { if (f.offset === null || f.offset === undefined) { f.offset = null; return; } f.offset = +f.offset; if (!(f.offset >= 0 && f.offset <= 1)) throw new TypeError('Offsets must be null or in the range [0,1].'); if (f.offset < last) throw new TypeError('Offsets must be monotonically non-decreasing.'); last = f.offset; });
  list.forEach(f => { if (f.composite !== undefined && !['replace', 'add', 'accumulate', 'auto'].includes(String(f.composite))) throw new TypeError(`The provided value '${f.composite}' is not a valid enum value of type CompositeOperationOrAuto.`); });
  const n = list.length;
  if (n && list[n - 1].offset === null) list[n - 1].offset = 1;
  if (n > 1 && list[0].offset === null) list[0].offset = 0;
  for (let i = 1; i < n; i++) if (list[i].offset === null) { let j = i; while (list[j].offset === null) j++; const a = list[i - 1].offset; for (let m = i; m < j; m++) list[m].offset = a + (list[j].offset - a) * (m - i + 1) / (j - i + 1); }
  return list;
};
const TIMES = { delay: 0, endDelay: 0, fill: 'auto', iterationStart: 0, iterations: 1, duration: 'auto', direction: 'normal', easing: 'linear' };
const timesOf = o => {
  const t = { ...TIMES }; if (typeof o === 'number') t.duration = o; else for (const k in TIMES) if (o && o[k] !== undefined) t[k] = o[k];
  if (t.duration !== 'auto' && !(+t.duration >= 0) || !(+t.iterations >= 0)) throw new TypeError('The timing is not valid.');
  if ($.easing(String(t.easing)) === null) throw new TypeError(`'${t.easing}' is not a valid value for easing`);
  return t;
};
class AnimationEffect {
  constructor() { if (new.target === AnimationEffect) illegal(AnimationEffect); }
  getTiming() { return { ...this[S].times }; }
  getComputedTiming() {
    const t = this[S].times, a = this[S].of, duration = +t.duration || 0, active = duration && t.iterations ? duration * t.iterations : 0, now = a ? a.currentTime : null;
    const local = now === null ? null : now - t.delay, on = local !== null && local >= 0 && local < active;
    return { ...t, fill: t.fill === 'auto' ? 'none' : t.fill, duration, activeDuration: active, endTime: Math.max(0, t.delay + active + t.endDelay), localTime: now, progress: on ? local / duration % 1 : null, currentIteration: on ? Math.floor(local / duration) : null };
  }
  updateTiming(o) { this[S].times = timesOf({ ...this[S].times, ...o }); again(this[S].of); }
}
class KeyframeEffect extends AnimationEffect {
  constructor(target, frames = undefined, options) {
    super();
    if (target instanceof KeyframeEffect) { const o = target[S]; this[S] = { ...o }; return; }
    this[S] = { frames: framesOf(frames), times: timesOf(options), of: null, target, pseudoElement: options && options.pseudoElement || null, composite: options && options.composite || 'replace' };
  }
  getKeyframes() { return this[S].frames.map(f => ({ computedOffset: f.offset, easing: 'linear', composite: 'auto', ...f })); }
  setKeyframes(f) { this[S].frames = framesOf(f); again(this[S].of); }
}
fields(KeyframeEffect, '', 'target pseudoElement composite');
const moving = new Map();
const again = a => { if (a && a[S].id && a.playState !== 'finished') { const t = a.currentTime, p = a.playState; $.motion(a[S].id, 'cancel', 0); moving.delete(a[S].id); a[S].id = 0; begin(a); if (t) a.currentTime = t; if (p === 'paused') a.pause(); } };
const begin = a => {
  const s = a[S], e = s.effect; if (!e || !e.target) return;
  const t = e[S].times, frames = e[S].frames.map(f => { const all = []; for (const k in f) if (!['offset', 'easing', 'composite', 'computedOffset'].includes(k) && f[k] !== null && f[k] !== undefined) all.push(kebab(k), String(f[k])); return [f.offset, f.easing ? String(f.easing) : null, all, String(f.composite || '')]; });
  const part = viewPart(e.target, e.pseudoElement); s.id = $.animate(part || e.target, part ? null : e.pseudoElement, frames, [+t.delay, +t.endDelay, t.duration === 'auto' ? 0 : +t.duration, +t.iterations, +t.iterationStart], String(t.direction), String(t.fill), String(t.easing), String(e.composite));
  moving.set(s.id, a); if (s.rate !== 1) $.motion(s.id, 'rate', s.rate); drives(a);
};
// What moves an animation instead of time.
const drives = a => { const s = a[S], t = s.timeline, by = t instanceof ScrollTimeline ? t[S] : null; if (!s.id || !by && !s.driven) return; s.driven = !!by; $.motionBy(s.id, by ? [by.node, by.view, by.axis, by.inset, s.from || 'normal', s.to || 'normal'] : null); };
const rangeText = (v, what) => { if (v === undefined || v === null) return 'normal'; const t = typeof v === 'object' && 'rangeName' in v ? `${v.rangeName} ${v.offset === undefined ? '' : v.offset}`.trim() : String(v); if (!$.rangeFits(t, 'edge')) throw new TypeError(`Failed to set the '${what}' property on 'Animation': '${t}' is not a valid value.`); return t; };
const edgeOf = t => { if (!t || t === 'normal') return 'normal'; const m = /^([a-z-]+)?\s*(.*)$/.exec(t); return { rangeName: m[1] || 'none', offset: m[2] ? CSSNumericValue.parse(m[2]) : CSS.percent(0) }; };
const percent = v => v === null ? null : CSS.percent(v);
const promise = () => { const p = {}; p.promise = new Promise((ok, no) => { p.ok = ok; p.no = no; }); p.promise.catch(() => {}); return p; };
class Animation extends EventTarget {
  constructor(effect = null, timeline) { super(); this[S] = { effect, id: 0, rate: 1, state: 'idle', time: null, finished: promise(), timeline: timeline === undefined ? doc.timeline : timeline }; if (effect && effect[S]) effect[S].of = this; this[S].name = ''; this[S].kept = 'active'; }
  get id() { return this[S].name; } set id(v) { this[S].name = String(v); } get replaceState() { return this[S].kept; }
  get overallProgress() { const t = this.currentTime, e = this[S].effect; if (typeof t !== 'number' || !e) return null; const end = e.getComputedTiming().endTime; return end ? Math.min(1, Math.max(0, t / end)) : t < 0 ? 0 : 1; }
  get effect() { return this[S].effect; } set effect(e) { const o = this[S]; if (o.id) this.cancel(); o.effect = e; if (e) e[S].of = this; }
  get timeline() { const s = this[S]; if (s.styled) { const d = $.motionDriver(s.id); if (d === null) return doc.timeline; if (!d) return null; const [view, node, axis] = d, o = s.timeline; if (o instanceof ScrollTimeline && o[S].node === node && o[S].view === view && o[S].axis === axis) return o; s.timeline = view ? new ViewTimeline({ subject: node, axis }) : new ScrollTimeline({ source: node, axis }); } return s.timeline; }
  set timeline(t) { this[S].timeline = t; this[S].styled = false; drives(this); }
  get rangeStart() { return edgeOf(this[S].from); } set rangeStart(v) { this[S].from = rangeText(v, 'rangeStart'); drives(this); }
  get rangeEnd() { return edgeOf(this[S].to); } set rangeEnd(v) { this[S].to = rangeText(v, 'rangeEnd'); drives(this); }
  get ready() { return Promise.resolve(this); } get finished() { return this[S].finished.promise; } get pending() { return false; }
  get playState() { const s = this[S], r = s.id && $.motionState(s.id); return r ? r[1] : s.state; }
  get currentTime() { const s = this[S], r = s.id && $.motionState(s.id); return r ? r[2] ? percent(r[0]) : r[0] : s.time; }
  set currentTime(t) { const s = this[S]; if (t === null) return; if (!s.id) { begin(this); if (s.id) $.motion(s.id, 'pause', 0); } $.motion(s.id, 'time', +t); s.time = +t; }
  get startTime() { const t = this.currentTime; return t === null || this.playState !== 'running' ? null : doc.timeline.currentTime - t / this[S].rate; }
  set startTime(t) { if (t !== null) this.currentTime = (doc.timeline.currentTime - t) * this[S].rate; }
  get playbackRate() { return this[S].rate; } set playbackRate(r) { this[S].rate = +r; if (this[S].id) $.motion(this[S].id, 'rate', +r); }
  updatePlaybackRate(r) { this.playbackRate = r; }
  play() {
    const s = this[S]; if (this.playState === 'finished') s.finished = promise();
    if (s.id && $.motionState(s.id)) $.motion(s.id, 'play', 0); else { begin(this); if (s.rate < 0) $.motion(s.id, 'play', 0); }
    s.state = 'running';
  }
  pause() { const s = this[S]; if (!s.id || !$.motionState(s.id)) begin(this); $.motion(s.id, 'pause', 0); s.state = 'paused'; }
  reverse() { this.playbackRate = -this[S].rate; const s = this[S]; if (s.id && $.motionState(s.id)) $.motion(s.id, 'play', 0); else this.play(); }
  finish() { const s = this[S]; if (!s.id || !$.motionState(s.id)) begin(this); $.motion(s.id, 'finish', 0); ended(this, s.effect && s.effect.getComputedTiming ? s.effect.getComputedTiming().endTime : 0); }
  cancel() {
    const s = this[S]; if (s.id) { $.motion(s.id, 'cancel', 0); moving.delete(s.id); s.id = 0; }
    if (s.state !== 'idle') { s.state = 'idle'; s.finished.no(new DOMException('The user aborted a request.', 'AbortError')); s.finished = promise(); $.task(() => dispatch(this, new AnimationPlaybackEvent('cancel', { currentTime: null, timelineTime: doc.timeline.currentTime }))); }
    s.time = null;
  }
  commitStyles() { const e = this[S].effect; if (!e || !e.target || !e.target.style) return; const now = getComputedStyle(e.target), all = {}; for (const f of e[S].frames) for (const k in f) if (!['offset', 'easing', 'composite'].includes(k)) all[kebab(k)] = 1; for (const k in all) e.target.style.setProperty(k, now.getPropertyValue(k)); }
  persist() { this[S].kept = 'persisted'; }
}
const ended = (a, time) => {
  const s = a[S]; if (s.state === 'finished') return;
  s.state = 'finished'; s.time = s.rate < 0 ? 0 : time; s.finished.ok(a);
  $.task(() => dispatch(a, new AnimationPlaybackEvent('finish', { currentTime: s.time, timelineTime: doc.timeline.currentTime })));
};
$.motionEnded = (id, cancelled) => {
  const a = moving.get(id); if (!a) return;
  if (cancelled) { a[S].finished.no(new DOMException('The user aborted a request.', 'AbortError')); a[S].state = 'idle'; moving.delete(id); return; }
  const r = $.motionState(id); ended(a, r ? r[0] : a[S].effect ? a[S].effect.getComputedTiming().endTime : 0);
  if (!r) moving.delete(id);
};
handlers(Animation.prototype, 'finish cancel remove');
class CSSAnimation extends Animation { get animationName() { return this[S].called; } } class CSSTransition extends Animation { get transitionProperty() { return this[S].called; } }
const wrapMotion = (e, [id, kind, name]) => {
  let a = moving.get(id); if (a) return a;
  a = new (kind === 'animation' ? CSSAnimation : CSSTransition)(null); Object.assign(a[S], { id, state: 'running', styled: kind === 'animation' });
  a[S].called = name;
  const effect = Object.create(KeyframeEffect.prototype); effect[S] = { frames: [], times: { ...TIMES }, of: a, target: e, pseudoElement: null, composite: 'replace' }; a[S].effect = effect;
  const text = views.used() ? views('textOf')(e) : null; if (text) { effect[S].target = doc.documentElement; effect[S].pseudoElement = text; }
  moving.set(id, a); return a;
};
hidden(Element.prototype, 'animate', { animate(frames, options) { const o = options && typeof options === 'object' ? options : {}, a = new Animation(new KeyframeEffect(this, frames, options), o.timeline); if (o.rangeStart !== undefined) a[S].from = rangeText(o.rangeStart, 'rangeStart'); if (o.rangeEnd !== undefined) a[S].to = rangeText(o.rangeEnd, 'rangeEnd'); if (options && options.id) a.id = String(options.id); a.play(); return a; } }.animate);
hidden(Element.prototype, 'getAnimations', { getAnimations(o) { const all = [this]; if (o && o.subtree) all.push(...this.querySelectorAll('*')); return all.flatMap(e => $.motions(e).map(m => wrapMotion(e, m))); } }.getAnimations);
hidden(Document.prototype, 'getAnimations', { getAnimations() { return $.motions(null).map(m => wrapMotion(m[3], m)); } }.getAnimations);
hidden(ShadowRoot.prototype, 'getAnimations', { getAnimations() { return [...this.querySelectorAll('*')].flatMap(e => $.motions(e).map(m => wrapMotion(e, m))); } }.getAnimations);
class AnimationTimeline { constructor() { if (new.target === AnimationTimeline) illegal(AnimationTimeline); } get currentTime() { const s = this[S]; if (!s) return performance.now(); const p = s.node && $.timelineAt(s.node, s.view, s.axis, s.inset); return p ? CSS.percent(p[0] * 100) : null; } get duration() { return this[S] ? CSS.percent(100) : null; } }
class DocumentTimeline extends AnimationTimeline {}
class ScrollTimeline extends AnimationTimeline {
  constructor(o = {}, k = undefined) {
    super(); if (k === S) { this[S] = o; return; } const { source, axis = 'block' } = o || {}; if (source !== undefined && source !== null && !(source instanceof Element)) throw new TypeError("Failed to construct 'ScrollTimeline': Failed to read the 'source' property from 'ScrollTimelineOptions': Failed to convert value to 'Element'."); axisOnly(axis, 'ScrollTimeline'); this[S] = { node: source === undefined ? doc.scrollingElement : source, view: false, axis, inset: 'auto' };
  }
  get source() { return this[S].view ? scrollerOf(this[S].node) : this[S].node; } get axis() { return this[S].axis; }
}
const scrollerOf = e => { if (!e || !e.isConnected) return null; for (e = e.parentElement; e && e !== doc.body; e = e.parentElement) if (!/^((visible|clip) ?)*$/.test(getComputedStyle(e).overflow)) return e; return doc.scrollingElement; };
const axisOnly = (a, name) => { if (!/^(block|inline|x|y)$/.test(a)) throw new TypeError(`Failed to construct '${name}': Failed to read the 'axis' property from '${name}Options': The provided value '${a}' is not a valid enum value of type ScrollAxis.`); };
class ViewTimeline extends ScrollTimeline {
  constructor(o) {
    if (!arguments.length) throw new TypeError("Failed to construct 'ViewTimeline': 1 argument required, but only 0 present."); const { subject, axis = 'block', inset = 'auto' } = o || {}; if (subject === undefined) throw new TypeError("Failed to construct 'ViewTimeline': Missing subject in ViewTimelineOptions"); if (!(subject instanceof Element)) throw new TypeError("Failed to construct 'ViewTimeline': Failed to read the 'subject' property from 'ViewTimelineOptions': Failed to convert value to 'Element'."); axisOnly(axis, 'ViewTimeline'); const t = Array.isArray(inset) ? inset.join(' ') : String(inset); if (!$.rangeFits(t, 'inset')) throw new TypeError("Failed to construct 'ViewTimeline': Invalid inset"); super({ node: subject, view: true, axis, inset: t }, S);
  }
  get subject() { return this[S].node; }
  #end(i) { const s = this[S], p = s.node && $.timelineAt(s.node, true, s.axis, s.inset); return p ? CSS.px(p[i]) : null; } get startOffset() { return this.#end(1); } get endOffset() { return this.#end(2); }
}
{ const all = new WeakMap(); getters(Document.prototype, { timeline() { let t = all.get(this); if (!t) all.set(this, t = new DocumentTimeline()); return t; } }); }
[AnimationEffect, KeyframeEffect, Animation, CSSAnimation, CSSTransition, AnimationTimeline, DocumentTimeline, ScrollTimeline, ViewTimeline].forEach(c => { tagged(c); expose(c); });

class XMLDocument extends Document { constructor() { illegal(); } }
const nothing = v => v === null || v === undefined ? null : String(v);
class DOMImplementation {
  constructor() { illegal(); }
  createHTMLDocument(title = undefined) { const d = $.newDocument('<!doctype html>'); if (title !== undefined) { const t = d.createElement('title'); t.appendChild(d.createTextNode(String(title))); d.head.appendChild(t); } return d; }
  createDocument(ns, name, type = null) {
    need(arguments, 2); ns = nothing(ns); name = name === null ? '' : String(name); if (type !== null && !(type instanceof DocumentType)) throw new TypeError("Failed to execute 'createDocument' on 'DOMImplementation': parameter 3 is not of type 'DocumentType'.");
    const [d] = $.xmlDocument(ns === 'http://www.w3.org/1999/xhtml' ? 'application/xhtml+xml' : ns === 'http://www.w3.org/2000/svg' ? 'image/svg+xml' : 'application/xml'), e = name ? d.createElementNS(ns, name) : null;
    if (type) d.appendChild(type); if (e) d.appendChild(e); return d;
  }
  createDocumentType(name, publicId, systemId) { need(arguments, 3); return $.make(this[S], 'doctype', name, publicId, systemId); }
  hasFeature() { return true; }
}
const XML_TYPES = ['text/xml', 'application/xml', 'application/xhtml+xml', 'image/svg+xml'];
const readXml = (text, type) => {
  const [d, wrong] = $.xmlDocument(type, text); if (wrong === null) return d;
  const top = d.appendChild(d.createElementNS('http://www.w3.org/1999/xhtml', 'html')), e = top.appendChild(d.createElementNS('http://www.w3.org/1999/xhtml', 'body')).appendChild(d.createElementNS('http://www.w3.org/1999/xhtml', 'parsererror'));
  for (const [tag, t] of [['h3', 'This page contains the following errors:'], ['div', wrong], ['h3', 'Below is a rendering of the page up to the first error.']]) e.appendChild(d.createElementNS('http://www.w3.org/1999/xhtml', tag)).appendChild(d.createTextNode(t)); return d;
};
class DOMParser {
  parseFromString(s, type) { need(arguments, 2); type = String(type); if (type === 'text/html') return $.newDocument(String(s)); if (!XML_TYPES.includes(type)) throw new TypeError(`Failed to execute 'parseFromString' on 'DOMParser': The provided value '${type}' is not a valid enum value of type SupportedType.`); return readXml(String(s), type); }
}
class XMLSerializer { serializeToString(n) { need(arguments, 1); if (!$.isNode(n)) { if (n && n[ATTR]) return ''; throw new TypeError("Failed to execute 'serializeToString' on 'XMLSerializer': parameter 1 is not of type 'Node'."); } return $.serializeXml(n); } }
for (const [c, all] of [[Element, ['after', 'append', 'before', 'prepend', 'remove', 'replaceChildren', 'replaceWith', 'slot']], [Document, ['append', 'fullscreen', 'prepend', 'replaceChildren']], [DocumentFragment, ['append', 'prepend', 'replaceChildren']], [CharacterData, ['after', 'before', 'remove', 'replaceWith']], [DocumentType, ['after', 'before', 'remove', 'replaceWith']]]) Object.defineProperty(c.prototype, Symbol.unscopables, { value: Object.assign(Object.create(null), Object.fromEntries(all.map(k => [k, true]))), configurable: true });
tags['#xml'] = XMLDocument.prototype;
tags['#document'] = HTMLDocument.prototype;
// ---- Fonts of scripts ----

const FontFaceSetLoadEvent = eventClass('FontFaceSetLoadEvent', Event, { fontfaces: Object.freeze([]) });
const FACE_PARTS = { style: 'normal', weight: 'normal', stretch: 'normal', unicodeRange: 'U+0-10FFFF', featureSettings: 'normal', variationSettings: 'normal', display: 'auto', ascentOverride: 'normal', descentOverride: 'normal', lineGapOverride: 'normal', sizeAdjust: '100%' };
const faceProperty = k => k === 'unicodeRange' ? 'unicode-range' : /^(ascent|descent|lineGap|sizeAdjust)/.test(k) ? kebab(k) : 'font-' + kebab(k);
class FontFace {
  constructor(family, source = undefined, more) {
    if (family !== S) need(arguments, 2); const done = promise(), s = { family: String(family), source, status: 'unloaded', done, bytes: null, url: '', rule: null, ...FACE_PARTS }; hidden(this, S, s);
    if (family === S) { Object.assign(s, source); if (s.status === 'loaded') done.ok(this); return; }
    if (more) for (const k in FACE_PARTS) if (more[k] !== undefined) this[k] = more[k];
    const broken = m => { s.status = 'error'; done.no(new DOMException(m, 'SyntaxError')); };
    const bytes = typeof source === 'object' && source !== null ? view(source) : null;
    if (bytes) { s.status = 'loading'; const copy = bytes.slice(); $.task(() => { if ($.isFont(copy)) { s.bytes = copy; faceIs(this, 'loaded'); } else faceIs(this, 'error', new DOMException('Invalid font data in ArrayBuffer.', 'SyntaxError')); }); } else if (!facesIn(s.source = String(source)).length && !/\blocal\(/i.test(s.source)) broken("Failed to construct 'FontFace': The source provided ('" + s.source + "') could not be parsed as a value list.");
  }
  get family() { return this[S].family; } set family(v) { this[S].family = String(v); fontsChanged(this); }
  get status() { return this[S].status; } get loaded() { return this[S].done.promise; }
  load() {
    const s = this[S]; if (s.status !== 'unloaded') return s.done.promise; s.status = 'loading'; faceLoads(this);
    if (s.rule) { $.wantFont(s.source); return s.done.promise; }
    (async () => { for (const u of facesIn(s.source)) { try { const r = await fetch($.url(u, doc.baseURI)[0], { credentials: 'same-origin' }), b = r.ok ? new Uint8Array(await r.arrayBuffer()) : null; if (b && $.isFont(b)) { s.bytes = b; faceIs(this, 'loaded'); return; } } catch (e) { } } faceIs(this, 'error', new DOMException('A network error occurred.', 'NetworkError')); })();
    return s.done.promise;
  }
}
for (const k in FACE_PARTS) accessor(FontFace.prototype, k, function () { return this[S][k]; }, function (v) { v = String(v).trim(); if (!v || /[;{}]/.test(v)) throw new DOMException(`Failed to set the '${k}' property on 'FontFace': Failed to set '${v}' as a property value.`, 'SyntaxError'); this[S][k] = v; fontsChanged(this); });
alike(FontFace, { prototype: Object.defineProperty({}, 'width', Object.getOwnPropertyDescriptor(FontFace.prototype, 'stretch')) }, 'width');
// The addresses in a source that this browser can read, in their order.
const facesIn = t => splitTop(t).map(x => { const m = /^\s*url\(\s*(?:"([^"]*)"|'([^']*)'|([^)\s]*))\s*\)\s*(?:format\(\s*["']?([\w-]+))?/i.exec(x); return m && (!m[4] || /^(woff2?|truetype|opentype)/i.test(m[4])) ? m[1] ?? m[2] ?? m[3] : null; }).filter(u => u);
const FontFaceSet = sealed('FontFaceSet', ''); Object.setPrototypeOf(FontFaceSet.prototype, EventTarget.prototype); handlers(FontFaceSet.prototype, 'loading loadingdone loadingerror');
const FACES_OF = { own: new Set(), rules: new Map(), sheet: null, ready: null, coming: new Set() };
const fonts = Object.setPrototypeOf(new EventTarget(), FontFaceSet.prototype);
// Those of rules first, as the page has them now.
const allFaces = () => {
  const l = $.fontFaces(), out = [], F = FACES_OF, sheet = F.sheet, mine = new Set([...F.own].flatMap(f => f[S].url || facesIn(f[S].source).map(u => $.url(u, doc.baseURI)?.[0])));
  for (let i = 0; i < l.length; i += 10) {
    const [name, style, w0, w1, x0, x1, unicodeRange, display, source, state] = l.slice(i, i + 10); if (mine.has(source) || sheet && source.startsWith('blob:') && !F.rules.has(source)) continue;
    const key = l.slice(i, i + 9).join('|'); let f = F.rules.get(key); if (!f) F.rules.set(key, f = new FontFace(S, { family: name, style, weight: w0 === w1 ? String(w0) : `${w0} ${w1}`, stretch: x0 === x1 ? x0 === 100 ? 'normal' : `${x0}%` : `${x0}% ${x1}%`, unicodeRange: unicodeRange || 'U+0-10FFFF', display, source, rule: true, status: state }));
    const s = f[S]; if (s.status !== state && !(s.status === 'loading' && state === 'unloaded')) { if (state === 'loading') { s.status = state; F.coming.add(f); } else if (state !== 'unloaded') faceIs(f, state, state === 'error' ? new DOMException('A network error occurred.', 'NetworkError') : undefined); }
    else if (state === 'loading') F.coming.add(f); out.push(f);
  }
  return [...out, ...F.own];
};
const faceLoads = f => { const F = FACES_OF; if (!F.coming.size) $.task(() => dispatch(fonts, trust(new FontFaceSetLoadEvent('loading')), true)); F.coming.add(f); };
const faceIs = (f, status, why) => {
  const s = f[S], F = FACES_OF; if (s.status === status) return; s.status = status; if (status === 'loaded') s.done.ok(f); else s.done.no(why); if (F.own.has(f)) fontsChanged(f);
  if (!F.coming.delete(f)) return; (F.done ||= []).push(f); if (!F.coming.size) { const l = F.done; F.done = null; $.task(() => { for (const [t, x] of [['loadingdone', 'loaded'], ['loadingerror', 'error']]) { const fontfaces = Object.freeze(l.filter(f => f[S].status === x)); if (x === 'loaded' || fontfaces.length) dispatch(fonts, trust(new FontFaceSetLoadEvent(t, { fontfaces })), true); } settleFonts(); }); }
};
const faceText = f => { const s = f[S]; if (s.bytes && !s.url) s.url = URL.createObjectURL(new Blob([s.bytes])); return s.status === 'error' ? '' : `@font-face{font-family:${JSON.stringify(s.family.replace(/^(["'])(.*)\1$/, '$2'))};src:${s.url ? `url("${s.url}")` : s.source};${Object.keys(FACE_PARTS).filter(k => s[k] !== FACE_PARTS[k]).map(k => `${faceProperty(k)}:${s[k]}`).join(';')}}`; };
const fontsChanged = f => { const F = FACES_OF; if (!F.own.has(f)) return; if (!F.sheet) F.sheet = new CSSStyleSheet(); F.sheet.replaceSync([...F.own].map(faceText).join('')); adoptNow(doc, doc.adoptedStyleSheets); };
const settleFonts = () => { const F = FACES_OF; if (!F.ready || doc.readyState === 'loading') return; allFaces(); if (!F.coming.size) { F.ready.is = true; F.ready.ok(fonts); } };
$.fontsCame = () => { allFaces(); settleFonts(); };
// Which of them a text in this font would take.
const facesFor = (font, text = ' ') => {
  const e = doc.createElement('i'), st = e.style; st.font = String(font); if (!st.fontFamily) throw new DOMException(`Failed to execute 'check' on 'FontFaceSet': Could not resolve '${font}' as a font.`, 'SyntaxError');
  const want = { bold: 700, normal: 400 }[st.fontWeight] ?? (+st.fontWeight || 400), slanted = /italic|oblique/.test(st.fontStyle), all = allFaces(), out = [], letters = [...String(text)].map(c => c.codePointAt(0));
  const weightOf = f => f[S].weight.split(/\s+/).map(w => ({ bold: 700, normal: 400 }[w] ?? +w)), far = f => { const [a, b = a] = weightOf(f); return (want < a ? a - want : want > b ? want - b : 0) + (/italic|oblique/.test(f[S].style) === slanted ? 0 : 1e4); };
  const has = f => f[S].unicodeRange === 'U+0-10FFFF' || f[S].unicodeRange.split(',').some(r => { const m = /U\+([0-9a-f?]+)(?:-([0-9a-f]+))?/i.exec(r); if (!m) return false; const a = parseInt(m[1].replace(/\?/g, '0'), 16), b = parseInt(m[2] || m[1].replace(/\?/g, 'F'), 16); return letters.some(c => c >= a && c <= b); });
  for (const n of splitTop(st.fontFamily)) { const name = n.trim().replace(/^(["'])(.*)\1$/, '$2').toLowerCase(), of = all.filter(f => f[S].family.replace(/^(["'])(.*)\1$/, '$2').toLowerCase() === name); if (!of.length) continue; const best = Math.min(...of.map(far)); out.push(...of.filter(f => far(f) === best && has(f))); }
  return out;
};
mixInto(FontFaceSet, class {
  get size() { return allFaces().length; } get status() { allFaces(); return FACES_OF.coming.size ? 'loading' : 'loaded'; }
  get ready() { const F = FACES_OF; if (F.ready && F.ready.is) { allFaces(); if (F.coming.size) F.ready = null; } if (!F.ready) { F.ready = promise(); if (doc.readyState === 'loading') doc.addEventListener('DOMContentLoaded', () => $.task(settleFonts), { once: true }); else $.task(settleFonts); } return F.ready.promise; }
  check(font, text) { need(arguments, 1); return facesFor(font, text).every(f => f[S].status === 'loaded'); }
  load(font, text) { need(arguments, 1); try { return Promise.all(facesFor(font, text).map(f => f.load())); } catch (e) { return Promise.reject(e); } }
  add(f) { need(arguments, 1); if (!(f instanceof FontFace)) throw new TypeError("Failed to execute 'add' on 'FontFaceSet': parameter 1 is not of type 'FontFace'."); if (f[S].rule) return this; const F = FACES_OF; if (!F.own.has(f)) { F.own.add(f); fontsChanged(f); if (f[S].status === 'loading') F.coming.add(f); } return this; }
  delete(f) { need(arguments, 1); const F = FACES_OF; if (!F.own.delete(f)) return false; F.own.add(f); const s = f[S], was = s.status; s.status = 'error'; fontsChanged(f); s.status = was; F.own.delete(f); return true; }
  clear() { for (const f of [...FACES_OF.own]) this.delete(f); }
  has(f) { need(arguments, 1); return allFaces().includes(f); } forEach(f, t = undefined) { need(arguments, 1); for (const x of allFaces()) f.call(t, x, x, this); }
  values() { return allFaces().values(); } keys() { return allFaces().values(); } entries() { return allFaces().map(f => [f, f]).values(); }
}); hidden(FontFaceSet.prototype, Symbol.iterator, FontFaceSet.prototype.values);

class NodeFilter {}
constants(NodeFilter, { FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3, SHOW_ALL: 0xFFFFFFFF, SHOW_ELEMENT: 1, SHOW_TEXT: 4, SHOW_COMMENT: 128, SHOW_DOCUMENT: 256, SHOW_DOCUMENT_FRAGMENT: 1024 });
const nextNode = (n, root) => { if (n.firstChild) return n.firstChild; for (; n && n !== root; n = n.parentNode) if (n.nextSibling) return n.nextSibling; return null; };
const prevNode = (n, root) => { if (n === root) return null; let p = n.previousSibling; if (!p) return n.parentNode; while (p.lastChild) p = p.lastChild; return p; };
class TreeWalker {
  constructor(root = undefined, whatToShow, filter) { hidden(this, S, { root, whatToShow: whatToShow >>> 0, filter, currentNode: root }); }
  nextNode() {
    const s = this[S], { root } = s; let n = s.currentNode, r = 1;
    for (;;) {
      if (r !== 2 && n.firstChild) n = n.firstChild;
      else { for (; n && n !== root && !n.nextSibling;) n = n.parentNode; if (!n || n === root) return null; n = n.nextSibling; }
      if ((r = passes(s, n)) === 1) return s.currentNode = n;
    }
  }
  previousNode() { const s = this[S]; let n = s.currentNode; while ((n = prevNode(n, s.root))) if (passes(s, n) === 1) return s.currentNode = n; return null; }
  parentNode() { const s = this[S]; let n = s.currentNode; while (n && n !== s.root && (n = n.parentNode)) if (passes(s, n) === 1) return s.currentNode = n; return null; }
  firstChild() { return childOf(this[S], 'firstChild', 'nextSibling'); }
  lastChild() { return childOf(this[S], 'lastChild', 'previousSibling'); }
  nextSibling() { return besides(this[S], 'nextSibling'); }
  previousSibling() { return besides(this[S], 'previousSibling'); }
  get currentNode() { return this[S].currentNode; } set currentNode(n) { if (!$.isNode(n)) throw new TypeError("Failed to set the 'currentNode' property on 'TreeWalker': Failed to convert value to 'Node'."); this[S].currentNode = n; }
}
const passes = (s, n) => { if (!(s.whatToShow >>> (n.nodeType - 1) & 1)) return 3; const f = s.filter; return f ? typeof f === 'function' ? f(n) : f.acceptNode(n) : 1; };
const childOf = (s, first, next) => { let n = s.currentNode[first]; while (n) { const r = passes(s, n); if (r === 1) return s.currentNode = n; if (r === 3 && n[first]) { n = n[first]; continue; } while (n && !n[next]) { n = n.parentNode; if (!n || n === s.root || n === s.currentNode) return null; } n = n[next]; } return null; };
const besides = (s, next) => { let n = s.currentNode; if (n === s.root) return null; while ((n = n[next])) if (passes(s, n) === 1) return s.currentNode = n; return null; };
fields(TreeWalker, 'root whatToShow filter');
class NodeIterator {
  constructor(root = undefined, what, filter) { hidden(this, S, { root, whatToShow: what >>> 0, filter, referenceNode: root, pointerBeforeReferenceNode: true }); }
  nextNode() { const s = this[S]; let n = s.referenceNode; for (;;) { if (s.pointerBeforeReferenceNode) s.pointerBeforeReferenceNode = false; else n = nextNode(n, s.root); if (!n) return null; if (passes(s, n) === 1) return s.referenceNode = n; } }
  previousNode() { const s = this[S]; let n = s.referenceNode; for (;;) { if (!s.pointerBeforeReferenceNode) s.pointerBeforeReferenceNode = true; else n = prevNode(n, s.root); if (!n) return null; if (passes(s, n) === 1) return s.referenceNode = n; } }
  detach() {}
}
fields(NodeIterator, 'root referenceNode pointerBeforeReferenceNode whatToShow filter');

// The number of boundary points in a node, less one.
const size = n => n.nodeType === 10 || n.nodeType === 2 ? 0 : n.nodeType === 3 || n.nodeType === 8 || n.nodeType === 7 || n.nodeType === 4 ? n.nodeValue.length : $.count(n);
const isText = n => n.nodeType === 3 || n.nodeType === 4, isData = n => isText(n) || n.nodeType === 8 || n.nodeType === 7;
const indexOf = n => $.place(n);
const RANGE = $.shared('range');
// Where a point lies to another: -1, 0 or 1.
const comparePoints = (a, i, b, j) => {
  if (a === b) return i === j ? 0 : i < j ? -1 : 1;
  const p = a.compareDocumentPosition(b);
  if (p & 2) return -comparePoints(b, j, a, i);
  if (p & 16) { let c = b; while (c.parentNode !== a) c = c.parentNode; if (indexOf(c) < i) return 1; }
  return -1;
};
const needNode = (n, what, i = 1) => { if (!(n && (n[ATTR] || $.isNode(n)))) throw new TypeError(`Failed to execute '${what}' on 'Range': parameter ${i} is not of type 'Node'.`); };
const needPoint = (n, i, what) => { if (n.nodeType === 10) throw new DOMException(`Failed to execute '${what}' on 'Range': The node provided is of type 'doctype'.`, 'InvalidNodeTypeError'); if (i > size(n)) throw new DOMException(`Failed to execute '${what}' on 'Range': The offset ${i} is larger than the node's length (${size(n)}).`, 'IndexSizeError'); };
const parentOf = (n, what) => { needNode(n, what); const p = n.parentNode; if (!p) throw new DOMException(`Failed to execute '${what}' on 'Range': the given Node has no parent.`, 'InvalidNodeTypeError'); return p; };
// Ranges whose ends move with the document. They are looked through whenever nodes come or go.
let live = [], roomy = 64;
const enlist = s => {
  if (live.length >= roomy) { live = live.filter(w => w.deref()); roomy = Math.max(64, live.length * 2); }
  live.push(new WeakRef(s)); if (live.length === 1) $.ranging(true);
};
const eachRange = f => { for (const w of live) { const s = w.deref(); if (s) f(s); } };
class AbstractRange {
  constructor() { illegal(); }
  get startContainer() { return this[RANGE].a; } get startOffset() { return this[RANGE].i; }
  get endContainer() { return this[RANGE].b; } get endOffset() { return this[RANGE].j; }
  get collapsed() { const s = this[RANGE]; return s.a === s.b && s.i === s.j; }
}
const bare = c => Object.create(c.prototype);
class StaticRange extends AbstractRange {
  constructor(o) {
    if (!o || typeof o !== 'object' || !('startContainer' in o && 'startOffset' in o && 'endContainer' in o && 'endOffset' in o)) throw new TypeError("Failed to construct 'StaticRange': The provided value is not of type 'StaticRangeInit'.");
    for (const n of [o.startContainer, o.endContainer]) { if (!$.isNode(n)) throw new TypeError("Failed to construct 'StaticRange': member is not of type 'Node'."); if (n.nodeType === 10 || n.nodeType === 2) throw new DOMException('Neither startContainer nor endContainer can be a DocumentType or Attribute node.', 'InvalidNodeTypeError'); }
    const r = Object.create(new.target.prototype); hidden(r, RANGE, { a: o.startContainer, i: o.startOffset >>> 0, b: o.endContainer, j: o.endOffset >>> 0 }); return r;
  }
}
const newRange = (a, i, b, j, proto = Range.prototype) => { const r = Object.create(proto), s = { a, i, b, j, of: null }; hidden(r, RANGE, s); s.of = r; enlist(s); return r; };
// An inline element in several lines has a box in each. Its frame reaches around
// them, but is only closed at both ends.
const linesOf = e => {
  const s = getComputedStyle(e);
  if (s.display !== 'inline' || !e.firstChild) return null;
  const all = doc.createRange(), lines = [];
  all.selectNodeContents(e);
  for (const r of all.getClientRects()) {
    const l = lines[lines.length - 1];
    if (!l || r.top >= l[3] || r.bottom <= l[1]) lines.push([r.left, r.top, r.right, r.bottom]);
    else { l[0] = Math.min(l[0], r.left); l[1] = Math.min(l[1], r.top); l[2] = Math.max(l[2], r.right); l[3] = Math.max(l[3], r.bottom); }
  }
  if (lines.length < 2) return null;
  const [top, right, bottom, left] = ['Top', 'Right', 'Bottom', 'Left'].map(k => parseFloat(s['padding' + k]) + parseFloat(s['border' + k + 'Width']));
  lines[0][0] -= left; lines[lines.length - 1][2] += right;
  return lines.map(([a, b, c, d]) => new DOMRect(a, b - top, c - a, d - b + top + bottom));
};
class Range extends AbstractRange {
  constructor() { return newRange(doc, 0, doc, 0, new.target.prototype); }
  get commonAncestorContainer() { const { a, b } = this[RANGE]; let n = a; while (n !== b && !(n.compareDocumentPosition(b) & 16)) n = n.parentNode; return n; }
  setStart(n, i) { need(arguments, 2); needNode(n, 'setStart'); i >>>= 0; needPoint(n, i, 'setStart'); setEnds(this, n, i, true); }
  setEnd(n, i) { need(arguments, 2); needNode(n, 'setEnd'); i >>>= 0; needPoint(n, i, 'setEnd'); setEnds(this, n, i, false); }
  setStartBefore(n) { const p = parentOf(n, 'setStartBefore'); setEnds(this, p, indexOf(n), true); } setStartAfter(n) { const p = parentOf(n, 'setStartAfter'); setEnds(this, p, indexOf(n) + 1, true); }
  setEndBefore(n) { const p = parentOf(n, 'setEndBefore'); setEnds(this, p, indexOf(n), false); } setEndAfter(n) { const p = parentOf(n, 'setEndAfter'); setEnds(this, p, indexOf(n) + 1, false); }
  collapse(start = false) { const s = this[RANGE]; if (start) { s.b = s.a; s.j = s.i; } else { s.a = s.b; s.i = s.j; } rangeMoved(s); }
  selectNode(n) { const p = parentOf(n, 'selectNode'), s = this[RANGE], i = indexOf(n); s.a = s.b = p; s.i = i; s.j = i + 1; rangeMoved(s); }
  selectNodeContents(n) { needNode(n, 'selectNodeContents'); needPoint(n, 0, 'selectNodeContents'); const s = this[RANGE]; s.a = s.b = n; s.i = 0; s.j = size(n); rangeMoved(s); }
  cloneRange() { const s = this[RANGE]; return newRange(s.a, s.i, s.b, s.j); }
  compareBoundaryPoints(how, r) {
    need(arguments, 2); how &= 0xffff; if (how > 3) throw new DOMException('The comparison method provided must be one of START_TO_START, START_TO_END, END_TO_END, or END_TO_START.', 'NotSupportedError');
    if (!(r && r[RANGE])) throw new TypeError("Failed to execute 'compareBoundaryPoints' on 'Range': parameter 2 is not of type 'Range'.");
    const s = this[RANGE], t = r[RANGE]; if (s.a.getRootNode() !== t.a.getRootNode()) throw new DOMException('The source range is in a different document than this range.', 'WrongDocumentError');
    const [a, i] = how === 0 || how === 3 ? [s.a, s.i] : [s.b, s.j], [b, j] = how === 0 || how === 1 ? [t.a, t.i] : [t.b, t.j]; return comparePoints(a, i, b, j);
  }
  comparePoint(n, i) { needNode(n, 'comparePoint'); i >>>= 0; const s = this[RANGE]; if (n.getRootNode() !== s.a.getRootNode()) throw new DOMException('The node provided and the Range are not in the same tree.', 'WrongDocumentError'); needPoint(n, i, 'comparePoint'); return comparePoints(n, i, s.a, s.i) < 0 ? -1 : comparePoints(n, i, s.b, s.j) > 0 ? 1 : 0; }
  isPointInRange(n, i) { needNode(n, 'isPointInRange'); i >>>= 0; const s = this[RANGE]; if (n.getRootNode() !== s.a.getRootNode()) return false; needPoint(n, i, 'isPointInRange'); return comparePoints(n, i, s.a, s.i) >= 0 && comparePoints(n, i, s.b, s.j) <= 0; }
  intersectsNode(n) { needNode(n, 'intersectsNode'); const s = this[RANGE]; if (n.getRootNode() !== s.a.getRootNode()) return false; const p = n.parentNode; if (!p) return true; const i = indexOf(n); return comparePoints(p, i, s.b, s.j) < 0 && comparePoints(p, i + 1, s.a, s.i) > 0; }
  cloneContents() { return takeRange(this, 0); }
  extractContents() { return takeRange(this, 1); }
  deleteContents() { takeRange(this, 2); }
  insertNode(n) {
    needNode(n, 'insertNode'); const s = this[RANGE], { a, i } = s;
    if (a.nodeType === 7 || a.nodeType === 8 || isText(a) && !a.parentNode || a === n) throw new DOMException("Failed to execute 'insertNode' on 'Range': the node cannot be inserted here.", 'HierarchyRequestError');
    let before = isText(a) ? a : a.childNodes[i] || null; const parent = before ? before.parentNode : a;
    $.mayInsert(parent, n, before);
    if (isText(a)) before = a.splitText(i);
    if (n === before) before = before.nextSibling;
    if (n.parentNode) n.parentNode.removeChild(n);
    let at = before ? indexOf(before) : size(parent); at += n.nodeType === 11 ? size(n) : 1;
    parent.insertBefore(n, before);
    if (s.a === s.b && s.i === s.j) { s.b = parent; s.j = at; rangeMoved(s); }
  }
  surroundContents(n) {
    needNode(n, 'surroundContents'); const { a, b } = this[RANGE];
    const whole = (x, y) => { for (let c = x; c; c = c.parentNode) if (!isText(c) && !(c === y || c.contains(y))) return false; return true; };
    if (!whole(a, b) || !whole(b, a)) throw new DOMException("Failed to execute 'surroundContents' on 'Range': The Range has partially selected a non-Text node.", 'InvalidStateError');
    if (n.nodeType === 9 || n.nodeType === 10 || n.nodeType === 11) throw new DOMException(`Failed to execute 'surroundContents' on 'Range': The node provided is of type '${n.nodeName}'.`, 'InvalidNodeTypeError');
    const f = this.extractContents(); while (n.firstChild) n.removeChild(n.firstChild); this.insertNode(n); n.appendChild(f); this.selectNode(n);
  }
  createContextualFragment(html) { need(arguments, 1); const { a } = this[RANGE]; let e = a.nodeType === 1 ? a : a.nodeType === 9 || a.nodeType === 11 ? null : a.parentElement; if (!e || e.localName === 'html') e = doc.body || doc.createElement('body'); return $.parse(e, String(html), true); }
  getClientRects() { const s = this[RANGE], l = $.rectsOf(s.a, s.i, s.b, s.j), out = []; for (let i = 0; i < l.length; i += 4) out.push(new DOMRect(l[i], l[i + 1], l[i + 2], l[i + 3])); return rectList(out); }
  getBoundingClientRect() { const l = [...this.getClientRects()]; if (!l.length) return new DOMRect(); let [x0, y0, x1, y1] = [1 / 0, 1 / 0, -1 / 0, -1 / 0]; const all = l.filter(r => r.width || r.height); if (!all.length) return l[0]; for (const r of all) { x0 = Math.min(x0, r.left); y0 = Math.min(y0, r.top); x1 = Math.max(x1, r.right); y1 = Math.max(y1, r.bottom); } return new DOMRect(x0, y0, x1 - x0, y1 - y0); }
  toString() {
    const { a, i, b, j } = this[RANGE]; if (a === b && isText(a)) return a.data.slice(i, j);
    let out = isText(a) ? a.data.slice(i) : ''; const last = afterPoint(b, j);
    for (let n = isText(a) ? nextNode(a, null) : afterPoint(a, i); n && n !== last && n !== b; n = nextNode(n, null)) if (isText(n)) out += n.data;
    return isText(b) ? out + b.data.slice(0, j) : out;
  }
  detach() {}
}
constants(Range, { START_TO_START: 0, START_TO_END: 1, END_TO_END: 2, END_TO_START: 3 });
// The first node after a point, in the order of the document.
const afterPoint = (n, i) => { const c = isData(n) ? null : n.childNodes[i]; if (c) return c; for (; n; n = n.parentNode) if (n.nextSibling) return n.nextSibling; return null; };
const setEnds = (r, n, i, start) => {
  const s = r[RANGE], other = start ? s.b : s.a, apart = n.getRootNode() !== other.getRootNode(), c = apart ? 0 : comparePoints(n, i, other, start ? s.j : s.i);
  if (start) { s.a = n; s.i = i; if (apart || c > 0) { s.b = n; s.j = i; } } else { s.b = n; s.j = i; if (apart || c < 0) { s.a = n; s.i = i; } }
  rangeMoved(s);
};
// Copies (0), takes out (1) or deletes (2) what is in a range.
const takeRange = (r, how) => {
  const s = r[RANGE], { a, i, b, j } = s, f = how < 2 ? doc.createDocumentFragment() : null;
  if (a === b && i === j) return f;
  if (a === b && isData(a)) { if (f) { const c = a.cloneNode(false); c.data = a.data.slice(i, j); f.appendChild(c); } if (how) a.replaceData(i, j - i, ''); return f; }
  let top = a; while (!(top === b || top.contains(b))) top = top.parentNode;
  const kids = $.kids(top), first = a === top || a.contains(b) ? null : kids.find(c => c === a || c.contains(a)), last = b === top || b.contains(a) ? null : kids.find(c => c === b || c.contains(b));
  const inside = c => comparePoints(top, kids.indexOf(c), a, i) >= 0 && comparePoints(top, kids.indexOf(c) + 1, b, j) <= 0;
  const from = first ? kids.indexOf(first) + 1 : a === top ? i : 0, to = last ? kids.indexOf(last) : b === top ? j : kids.length, whole = kids.slice(from, to).filter(inside);
  if (f && whole.some(c => c.nodeType === 10)) throw new DOMException("Failed to execute 'extractContents' on 'Range': A document type is in the range.", 'HierarchyRequestError');
  let n = a, at = i; if (how && !(a === b || a.contains(b))) { let up = a; while (up.parentNode && !(up.parentNode === b || up.parentNode.contains(b))) up = up.parentNode; n = up.parentNode; at = indexOf(up) + 1; }
  const part = (c, x, y, x2, y2) => {
    if (isData(c)) { const [p, q] = c === a ? [i, c.data.length] : [0, j]; if (f) { const d = c.cloneNode(false); d.data = c.data.slice(p, q); f.appendChild(d); } if (how) c.replaceData(p, q - p, ''); return; }
    const d = f && c.cloneNode(false); if (f) f.appendChild(d); const inner = takeRange(newRange(x, y, x2, y2), how); if (f) d.appendChild(inner);
  };
  if (first) part(first, a, i, first, size(first));
  for (const c of whole) if (how === 1) f.appendChild(c); else if (how) c.parentNode && c.parentNode.removeChild(c); else f.appendChild(c.cloneNode(true));
  if (last) part(last, last, 0, b, j);
  if (how) { s.a = s.b = n; s.i = s.j = at; rangeMoved(s); }
  return f;
};
// What Rust tells about changes of the document while there are ranges.
$.rangeGone = (n, p, i) => eachRange(s => {
  let hit = false;
  if (s.a === n || n.contains(s.a)) { s.a = p; s.i = i; hit = true; } else if (s.a === p && s.i > i) { s.i--; hit = true; }
  if (s.b === n || n.contains(s.b)) { s.b = p; s.j = i; hit = true; } else if (s.b === p && s.j > i) { s.j--; hit = true; }
  if (hit) rangeMoved(s);
});
$.rangeCame = (p, i, count) => eachRange(s => { if (s.a === p && s.i > i) s.i += count; if (s.b === p && s.j > i) s.j += count; });
$.rangeText = (n, i, count, length) => eachRange(s => {
  const fit = o => o > i && o <= i + count ? i : o > i + count ? o + length - count : o;
  if (s.a === n) s.i = fit(s.i); if (s.b === n) s.j = fit(s.j); if (s.a === n || s.b === n) rangeMoved(s);
});

$.rangeSplit = (n, rest, i, p) => { const at = indexOf(n) + 1; eachRange(s => {
  if (s.a === n && s.i > i) { s.a = rest; s.i -= i; } if (s.b === n && s.j > i) { s.b = rest; s.j -= i; }
  if (s.a === p && s.i === at) s.i++; if (s.b === p && s.j === at) s.j++;
}); };

// ---- What is selected ----

// The one selection: its range, and whether the user went backwards.
const chosen = { range: null, back: false, told: false, quiet: false };
// Tells the window, and a little later whoever listens.
const chose = () => {
  if (!chosen.quiet) { const s = chosen.range && chosen.range[RANGE]; if (!s) $.select(); else if (chosen.back) $.select(s.b, s.j, s.a, s.i); else $.select(s.a, s.i, s.b, s.j); }
  if (EDIT.shown || hostOf(chosen.range && chosen.range[RANGE].b)) editMoved();
  choseLater();
};
const choseLater = $.caretMoved = () => { if (!chosen.told) { chosen.told = true; $.task(() => { chosen.told = false; dispatch(doc, trust(new Event('selectionchange')), true); }); } };
const rangeMoved = s => { if (lights.used()) lights('later')(); if (chosen.range && chosen.range[RANGE] === s) { if (s.a.getRootNode() !== doc) chosen.range = null; chose(); } };
const pick = (r, back = false) => { if (chosen.range === r && !r) return; chosen.range = r; chosen.back = back; chose(); };
const inPage = n => n.getRootNode({ composed: true }) === doc;
class Selection {
  constructor() { illegal(); }
  get rangeCount() { return chosen.range ? 1 : 0; }
  getRangeAt(i) { need(arguments, 1); if (!chosen.range || i >>> 0) throw new DOMException(`Failed to execute 'getRangeAt' on 'Selection': ${i} is not a valid index.`, 'IndexSizeError'); return chosen.range; }
  get anchorNode() { const s = chosen.range && chosen.range[RANGE]; return s ? chosen.back ? s.b : s.a : null; } get anchorOffset() { const s = chosen.range && chosen.range[RANGE]; return s ? chosen.back ? s.j : s.i : 0; }
  get focusNode() { const s = chosen.range && chosen.range[RANGE]; return s ? chosen.back ? s.a : s.b : null; } get focusOffset() { const s = chosen.range && chosen.range[RANGE]; return s ? chosen.back ? s.i : s.j : 0; }
  get baseNode() { return this.anchorNode; } get baseOffset() { return this.anchorOffset; } get extentNode() { return this.focusNode; } get extentOffset() { return this.focusOffset; }
  get isCollapsed() { return !chosen.range || chosen.range.collapsed; } get type() { return !chosen.range ? 'None' : chosen.range.collapsed ? 'Caret' : 'Range'; }
  get direction() { return !chosen.range || chosen.range.collapsed ? 'none' : chosen.back ? 'backward' : 'forward'; }
  addRange(r) { need(arguments, 1); if (!(r && r[RANGE] && r[RANGE].of)) throw new TypeError("Failed to execute 'addRange' on 'Selection': parameter 1 is not of type 'Range'."); if (chosen.range || !inPage(r[RANGE].a)) return; pick(r); }
  removeRange(r) { need(arguments, 1); if (!(r && r[RANGE] && r[RANGE].of)) throw new TypeError("Failed to execute 'removeRange' on 'Selection': parameter 1 is not of type 'Range'."); if (chosen.range !== r) throw new DOMException("Failed to execute 'removeRange' on 'Selection': The given range isn't in the selection.", 'NotFoundError'); pick(null); }
  removeAllRanges() { pick(null); } empty() { pick(null); }
  collapse(n, i = 0) { need(arguments, 1); if (n === null || n === undefined) return pick(null); needNode(n, 'collapse'); i >>>= 0; needPoint(n, i, 'collapse'); if (inPage(n)) pick(newRange(n, i, n, i)); }
  setPosition(n, i = undefined) { this.collapse(n, i); }
  collapseToStart() { const s = needChosen('collapseToStart'); pick(newRange(s.a, s.i, s.a, s.i)); } collapseToEnd() { const s = needChosen('collapseToEnd'); pick(newRange(s.b, s.j, s.b, s.j)); }
  extend(n, i = 0) {
    need(arguments, 1); needNode(n, 'extend'); i >>>= 0; if (!inPage(n)) return; needChosen('extend'); const a = this.anchorNode, o = this.anchorOffset; needPoint(n, i, 'extend');
    if (a.getRootNode() !== n.getRootNode()) return pick(newRange(n, i, n, i));
    const c = comparePoints(a, o, n, i); pick(c <= 0 ? newRange(a, o, n, i) : newRange(n, i, a, o), c > 0);
  }
  setBaseAndExtent(a, i, b, j) { need(arguments, 4); needNode(a, 'setBaseAndExtent'); needNode(b, 'setBaseAndExtent', 3); i >>>= 0; j >>>= 0; needPoint(a, i, 'setBaseAndExtent'); needPoint(b, j, 'setBaseAndExtent'); if (!inPage(a) || !inPage(b)) return; const c = comparePoints(a, i, b, j); pick(c <= 0 ? newRange(a, i, b, j) : newRange(b, j, a, i), c > 0); }
  selectAllChildren(n) { need(arguments, 1); needNode(n, 'selectAllChildren'); if (n.nodeType === 10) needPoint(n, 0, 'selectAllChildren'); if (inPage(n)) pick(newRange(n, 0, n, $.count(n))); }
  modify(how = undefined, where, unit) { const s = chosen.range && chosen.range[RANGE]; if (!s) return; const to = $.step(this.focusNode, this.focusOffset, /^(right|forward)$/i.test(where), String(unit).toLowerCase()); if (!to) return; if (/^extend$/i.test(how)) this.extend(to[0], to[1]); else this.collapse(to[0], to[1]); }
  deleteFromDocument() { if (chosen.range) chosen.range.deleteContents(); }
  containsNode(n, partly = false) { need(arguments, 1); needNode(n, 'containsNode'); const s = chosen.range && chosen.range[RANGE]; if (!s || n.getRootNode() !== s.a.getRootNode()) return false; if (partly) return chosen.range.intersectsNode(n); const p = n.parentNode; if (!p) return false; const i = indexOf(n); return comparePoints(p, i, s.a, s.i) >= 0 && comparePoints(p, i + 1, s.b, s.j) <= 0; }
  getComposedRanges() { const s = chosen.range && chosen.range[RANGE]; return s ? [new StaticRange({ startContainer: s.a, startOffset: s.i, endContainer: s.b, endOffset: s.j })] : []; }
  toString() { const s = chosen.range && chosen.range[RANGE]; return s ? $.textBetween(s.a, s.i, s.b, s.j) : ''; }
}
const needChosen = what => { if (!chosen.range) throw new DOMException(`Failed to execute '${what}' on 'Selection': there is no selection.`, 'InvalidStateError'); return chosen.range[RANGE]; };
const selection = bare(Selection);
// What moves by copying, pasting and dragging.
class DataTransferItem {
  constructor(k = undefined, kind, type, v) { if (k !== S) illegal(); hidden(this, S, { kind, type, v }); }
  getAsString(f) { need(arguments, 1); const { kind, v } = this[S]; if (typeof f === 'function' && kind === 'string') $.task(() => f(v)); } getAsFile() { const { kind, v } = this[S]; return kind === 'file' ? v : null; }
  webkitGetAsEntry() { const { kind, v } = this[S]; return kind === 'file' ? entryOf(v) : null; }
}
fields(DataTransferItem, 'kind type');
// A dropped file as older scripts want to have it.
const entryOf = f => {
  const e = Object.create(FileSystemFileEntry.prototype); hidden(e, S, { isFile: true, isDirectory: false, name: f.name, fullPath: '/' + f.name, f }); return e;
};
const FileSystemEntry = sealed('FileSystemEntry', 'isFile isDirectory name fullPath'), FileSystemFileEntry = sealed('FileSystemFileEntry', '', FileSystemEntry); hidden(FileSystemFileEntry.prototype, 'file', { file(ok) { need(arguments, 1); const { f } = this[S]; $.task(() => ok(f)); } }.file); delete window.FileSystemEntry; delete window.FileSystemFileEntry;
const formatOf = f => { f = String(f).toLowerCase(); return f === 'text' ? 'text/plain' : f === 'url' ? 'text/uri-list' : f; };
const DataTransferItemList = sealed('DataTransferItemList', '');
getters(DataTransferItemList.prototype, { length() { return this[S].all.length; } });
Object.assign(DataTransferItemList.prototype, {
  add(v, type = undefined) { need(arguments, 1); const { all, of } = this[S]; if (typeof v === 'string' || type !== undefined) of.setData(type, v); else all.push(new DataTransferItem(S, 'file', v.type, v)); return all[all.length - 1]; },
  remove(i) { need(arguments, 1); this[S].all.splice(i, 1); }, clear() { this[S].all.length = 0; },
});
hidden(DataTransferItemList.prototype, Symbol.iterator, function () { return this[S].all.values(); });
class DataTransfer {
  #all = []; #drop = 'none'; #may = 'none';
  get dropEffect() { return this.#drop; } set dropEffect(v) { if (['none', 'copy', 'link', 'move'].includes(v = String(v))) this.#drop = v; }
  get effectAllowed() { return this.#may; } set effectAllowed(v) { if (['none', 'copy', 'copyLink', 'copyMove', 'link', 'linkMove', 'move', 'all', 'uninitialized'].includes(v = String(v))) this.#may = v; }
  constructor() { hidden(this, 'list', new Proxy(new DataTransferItemList(S, { all: this.#all, of: this }), { get: (o, k) => typeof k === 'string' && /^\d+$/.test(k) ? o[S].all[k] : Reflect.get(o, k, o) })); }
  get items() { return this.list; }
  get types() { const l = [...new Set(this.#all.map(i => i.kind === 'file' ? 'Files' : i.type))]; return Object.freeze(l); }
  get files() { const l = this.#all.filter(i => i.kind === 'file').map(i => i[S].v); return fileList(l); }
  getData(f) { f = formatOf(f); const i = this.#all.find(i => i.kind === 'string' && i.type === f); return i ? i[S].v : ''; }
  setData(f, v) { f = formatOf(f); const at = this.#all.findIndex(i => i.kind === 'string' && i.type === f), n = new DataTransferItem(S, 'string', f, String(v)); if (at < 0) this.#all.push(n); else this.#all[at] = n; }
  clearData(f = undefined) { if (f === undefined) this.#all.length = 0; else { f = formatOf(f); const at = this.#all.findIndex(i => i.type === f); if (at >= 0) this.#all.splice(at, 1); } }
  setDragImage() {}
}
expose(DataTransfer, DataTransferItem); tagged(DataTransfer); tagged(DataTransferItem);
$.copying = cut => {
  const type = cut ? 'cut' : 'copy', n = $.focused() || selection.anchorNode, target = n ? n.nodeType === 1 ? n : n.parentElement : doc.body, data = new DataTransfer();
  const e = trust(new window.ClipboardEvent(type, { bubbles: true, cancelable: true, composed: true })); e[S].clipboardData = data;
  return dispatch(target || doc, e, true) ? undefined : ['text/plain', 'text/html'].map(t => data.types.includes(t) ? data.getData(t) : null);
};
$.chosenText = () => selection.toString();
$.chosenHtml = () => { if (!chosen.range) return null; const d = doc.createElement('div'); d.append(chosen.range.cloneContents()); return d.innerHTML; };
// The user has selected something with the mouse or the keyboard.
$.userChose = (a, i, b, j) => {
  chosen.quiet = true;
  try {
    if (!a) pick(null);
    else { const was = chosen.range, c = comparePoints(a, i, b, j); if (was && was[RANGE].a === (c <= 0 ? a : b) && was[RANGE].i === (c <= 0 ? i : j) && was[RANGE].b === (c <= 0 ? b : a) && was[RANGE].j === (c <= 0 ? j : i)) return; pick(c <= 0 ? newRange(a, i, b, j) : newRange(b, j, a, i), c > 0); }
  } finally { chosen.quiet = false; }
};


expose(CDATASection, ProcessingInstruction);
expose(Node, NodeList, HTMLCollection, RadioNodeList, HTMLFormControlsCollection, HTMLOptionsCollection, CharacterData, Text, Comment, DocumentFragment, ShadowRoot, DocumentType, Attr, DOMTokenList, NamedNodeMap, DOMRect, DOMRectReadOnly, DOMPoint, Element, HTMLElement, SVGElement, SVGGraphicsElement, SVGSVGElement, MathMLElement, CSSStyleSheet, Document, HTMLDocument, XMLDocument, DOMImplementation, DOMParser, XMLSerializer, FontFace, NodeFilter, TreeWalker, NodeIterator, Range, Selection);
[NodeList, HTMLCollection, RadioNodeList, HTMLFormControlsCollection, HTMLOptionsCollection, Text, Comment, DocumentFragment, DOMTokenList, NamedNodeMap, DOMRect, Element, HTMLElement, SVGElement, SVGSVGElement, HTMLDocument, Document, AbstractRange, StaticRange, Range, Selection].forEach(c => tagged(c));
expose(AbstractRange, StaticRange);
adoptable(Document); adoptable(ShadowRoot);
$.install(Node.prototype, Element.prototype, Document.prototype, DocumentFragment.prototype, tags, ShadowRoot.prototype);
const CSSStyleDeclaration = $.CSSStyleDeclaration;
hidden(CSSStyleDeclaration.prototype, Symbol.iterator, Array.prototype.values); getters(CSSStyleDeclaration.prototype, { parentRule() { return PARENTS.get(this) || null; } });
define('CSSStyleDeclaration', CSSStyleDeclaration);
const RULE_CLASSES = [CSSNestedDeclarations, CSSPositionTryRule, CSSPositionTryDescriptors, CSSFontFeatureValuesRule, CSSFontPaletteValuesRule, CSSViewTransitionRule, StyleSheet, CSSStyleSheet, StyleSheetList, MediaList, CSSRuleList, CSSRule, CSSGroupingRule, CSSStyleRule, CSSConditionRule, CSSMediaRule, CSSSupportsRule, CSSContainerRule, CSSLayerBlockRule, CSSLayerStatementRule, CSSScopeRule, CSSStartingStyleRule, CSSKeyframeRule, CSSKeyframesRule, CSSFontFaceDescriptors, CSSFontFaceRule, CSSPageRule, CSSCounterStyleRule, CSSPropertyRule, CSSImportRule, CSSNamespaceRule];
for (const C of RULE_CLASSES) if (C.prototype instanceof CSSRule) { const f = {}; for (const k of ['type', 'cssText']) { const d = Object.getOwnPropertyDescriptor(C.prototype, k); if (d) { f[k] = d.get; delete C.prototype[k]; } } RULE_FACTS.set(C.prototype, f); }
expose(...RULE_CLASSES); RULE_CLASSES.forEach(c => tagged(c));

// ---- Watching for changes ----

class MutationRecord { constructor(k = undefined, r) { if (k !== S) illegal(); hidden(this, S, r); } }
fields(MutationRecord, 'type target addedNodes removedNodes previousSibling nextSibling attributeName attributeNamespace oldValue');
const watching = new Map();
let notifying = false, observers = 0;
class MutationObserver {
  #f; #id = ++observers; #targets = []; records = [];
  constructor(f) { if (typeof f !== 'function') throw new TypeError("Failed to construct 'MutationObserver': parameter 1 is not of type 'Function'."); this.#f = f; Object.defineProperty(this, 'records', { enumerable: false }); }
  observe(target, o = {}) {
    if (!$.isNode(target)) throw new TypeError("Failed to execute 'observe' on 'MutationObserver': parameter 1 is not of type 'Node'.");
    const attributes = o.attributes !== undefined ? !!o.attributes : o.attributeOldValue !== undefined || o.attributeFilter !== undefined, text = o.characterData !== undefined ? !!o.characterData : o.characterDataOldValue !== undefined;
    if (!attributes && (o.attributeOldValue || o.attributeFilter !== undefined)) throw new TypeError("Failed to execute 'observe' on 'MutationObserver': The options object may only set 'attributeOldValue' or 'attributeFilter' when 'attributes' is true or not present.");
    if (!text && o.characterDataOldValue) throw new TypeError("Failed to execute 'observe' on 'MutationObserver': The options object may only set 'characterDataOldValue' to true when 'characterData' is true or not present.");
    if (!attributes && !text && !o.childList) throw new TypeError("Failed to execute 'observe' on 'MutationObserver': The options object must set at least one of 'attributes', 'characterData', or 'childList' to true.");
    this.#targets = this.#targets.filter(t => t !== target);
    this.#targets.push(target);
    watching.set(this.#id, this);
    const what = attributes | !!o.childList << 1 | text << 2 | !!o.subtree << 3 | !!o.attributeOldValue << 4 | !!o.characterDataOldValue << 5;
    $.observe(this.#id, target, what, o.attributeFilter ? [...o.attributeFilter].map(String) : null);
  }
  disconnect() { this.#targets = []; this.records = []; watching.delete(this.#id); $.observe(this.#id); }
  takeRecords() { const r = this.records; this.records = []; return r; }
  static deliver(o) { if (o.records.length) try { o.#f.call(o, o.takeRecords(), o); } catch (x) { report(x); } }
}
// Only called if somebody wants to know. `who` has their numbers, twice, plus one for those who want the old value.
$.mutated = (type, target, added, removed, previousSibling, nextSibling, attributeName, oldValue, who) => {
  for (const w of who) {
    const o = watching.get(w >> 1);
    if (o) o.records.push(new MutationRecord(S, { type, target, addedNodes: added || listOf(NodeList, []), removedNodes: removed || listOf(NodeList, []), previousSibling, nextSibling, attributeName, attributeNamespace: null, oldValue: w & 1 ? oldValue : null }));
  }
  $.notifyLater();
};
$.notifyLater = () => { if (notifying) return; notifying = true; queueMicrotask(() => { notifying = false; $.heard(); for (const w of [...watching.values()]) MutationObserver.deliver(w); }); };
const intersecting = new Set(), resizing = new Set();
const margins = (s, h, w) => { const v = String(s || '0px').trim().split(/\s+/).map(x => [parseFloat(x) || 0, x.endsWith('%')]); const p = [v[0], v[1] || v[0], v[2] || v[0], v[3] || v[1] || v[0]]; return p.map(([n, pct], i) => pct ? n / 100 * (i % 2 ? w : h) : n); };
const marginText = t => { const v = String(t || '0px').trim().split(/\s+/).map(x => { const m = /^([-+]?[\d.]+)(px|%)$/.exec(x === '0' ? '0px' : x); if (!m) throw new DOMException("Failed to construct 'IntersectionObserver': rootMargin must be specified in pixels or percent.", 'SyntaxError'); return +m[1] + m[2]; }); return [v[0], v[1] || v[0], v[2] || v[0], v[3] || v[1] || v[0]].join(' '); };
class IntersectionObserver {
  // The number of thresholds that every target has passed; -1 for none, -2 if nobody knows yet.
  #f; #targets = []; #steps = [];
  constructor(f, o = {}) { this.#f = f; hidden(this, S, { root: o.root || null, rootMargin: marginText(o.rootMargin), scrollMargin: marginText(o.scrollMargin), thresholds: Object.freeze([].concat(o.threshold === undefined ? 0 : o.threshold).map(Number).sort((a, b) => a - b)) }); }
  observe(e) { if (!this.#targets.includes(e)) { this.#targets.push(e); this.#steps.push(-2); intersecting.add(this); $.frame(); } }
  unobserve(e) { const i = this.#targets.indexOf(e); if (i >= 0) { this.#targets.splice(i, 1); this.#steps.splice(i, 1); } if (!this.#targets.length) intersecting.delete(this); }
  disconnect() { this.#targets = []; this.#steps = []; intersecting.delete(this); }
  takeRecords() { return []; }
  static check(o) {
    const root = o.root && o.root !== doc ? o.root.getBoundingClientRect() : new DOMRect(0, 0, window.innerWidth, window.innerHeight);
    const m = margins(o.rootMargin, root.height, root.width), records = [], targets = o.#targets;
    const r = { left: root.left - m[3], top: root.top - m[0], right: root.right + m[1], bottom: root.bottom + m[2] };
    const all = $.overlaps(targets, o.#steps, r.left, r.top, r.right, r.bottom, o.thresholds);
    for (let k = 0; k < all.length; k += 7) {
      const [i, step, ratio, x, y, w, h] = all.slice(k, k + 7), hit = step >= 0;
      o.#steps[i] = step;
      const b = new DOMRect(x, y, w, h), x0 = Math.max(b.left, r.left), y0 = Math.max(b.top, r.top);
      const shared = hit ? new DOMRect(x0, y0, Math.min(b.right, r.right) - x0, Math.min(b.bottom, r.bottom) - y0) : new DOMRect();
      records.push(new IntersectionObserverEntry({ target: targets[i], isVisible: false, isIntersecting: hit && step > 0, intersectionRatio: ratio, boundingClientRect: b, intersectionRect: shared, rootBounds: new DOMRect(r.left, r.top, r.right - r.left, r.bottom - r.top), time: now() }));
    }
    if (records.length) try { o.#f.call(o, records, o); } catch (x) { report(x); }
  }
}
const ResizeObserverEntry = sealed('ResizeObserverEntry', 'target contentRect contentBoxSize borderBoxSize devicePixelContentBoxSize'), ResizeObserverSize = sealed('ResizeObserverSize', 'inlineSize blockSize');
class ResizeObserver {
  // Width and height of every target, one after the other.
  #f; #targets = []; #sizes = [];
  constructor(f) { this.#f = f; }
  observe(e) { if (!this.#targets.includes(e)) { this.#targets.push(e); this.#sizes.push(0, 0); resizing.add(this); $.frame(); } }
  unobserve(e) { const i = this.#targets.indexOf(e); if (i >= 0) { this.#targets.splice(i, 1); this.#sizes.splice(2 * i, 2); } if (!this.#targets.length) resizing.delete(this); }
  disconnect() { this.#targets = []; this.#sizes = []; resizing.delete(this); }
  static check(o) {
    const records = [], all = $.newSizes(o.#targets, o.#sizes);
    for (let k = 0; k < all.length; k += 7) {
      const [i, w, h, bw, bh, x, y] = all.slice(k, k + 7);
      o.#sizes[2 * i] = w; o.#sizes[2 * i + 1] = h;
      const size = (inlineSize, blockSize) => Object.freeze([new ResizeObserverSize(S, { inlineSize, blockSize })]);
      records.push(new ResizeObserverEntry(S, { target: o.#targets[i], contentRect: new DOMRect(x, y, w, h), contentBoxSize: size(w, h), borderBoxSize: size(bw, bh), devicePixelContentBoxSize: size(w * window.devicePixelRatio, h * window.devicePixelRatio) }));
    }
    if (records.length) try { o.#f.call(o, records, o); } catch (x) { report(x); }
  }
}
fields(IntersectionObserver, 'root rootMargin scrollMargin thresholds');
class IntersectionObserverEntry { constructor(o) { need(arguments, 1); hidden(this, S, o); } } fields(IntersectionObserverEntry, 'time rootBounds boundingClientRect intersectionRect isIntersecting isVisible intersectionRatio target');
expose(MutationObserver, MutationRecord, IntersectionObserver, IntersectionObserverEntry, ResizeObserver);
define('WebKitMutationObserver', MutationObserver);

// ---- Custom elements ----

const customs = new Map(), waiting = new Map(), upgrading = [];
// What a class had when it was defined counts, not what it gets later.
const CALLBACKS = new Map();
const callback = (e, name, ...args) => { const f = CALLBACKS.get(customs.get(e.localName))?.[name]; if (f) try { f.apply(e, args); } catch (x) { report(x); } };
// Every element has its own list of what it still has to hear. Whoever changes
// the document in between tells those that are concerned about all of theirs.
const owe = (e, ...what) => cached(e, 'owed', () => []).push(what);
const tellNow = e => { const l = e[CACHE].owed; while (l.length) callback(e, ...l.shift()); };
const upgrade = (e, c) => {
  if (e[CACHE] && e[CACHE].upgraded) return;
  cached(e, 'upgraded', () => true);
  upgrading.push(e);
  const n = upgrading.length;
  try { new c(); } catch (x) { report(x); }
  if (upgrading.length >= n) upgrading.length = n - 1;
  for (const a of c.observedAttributes || []) { const v = e.getAttribute(a); if (v !== null) callback(e, 'attributeChangedCallback', a, null, v, null); }
};
class CustomElementRegistry {
  define(name, c, o = undefined) {
    if (typeof c !== 'function') throw new TypeError("Failed to execute 'define' on 'CustomElementRegistry': parameter 2 is not of type 'Function'.");
    if (!/^[a-z][^A-Z\s\/>]*-/.test(name)) throw new DOMException(`"${name}" is not a valid custom element name`, 'SyntaxError');
    if (customs.has(name)) throw new DOMException(`the name "${name}" has already been used with this registry`, 'NotSupportedError');
    if (o && o.extends) return;
    customs.set(name, c);
    const all = {}; for (const k of ['connectedCallback', 'disconnectedCallback', 'attributeChangedCallback']) { const f = c.prototype[k]; if (typeof f === 'function') all[k] = f; } CALLBACKS.set(c, all);
    $.custom(name, c.prototype, [...(c.observedAttributes || [])]);
    for (const e of $.deepTags(doc, name)) { upgrade(e, c); if (e.isConnected) callback(e, 'connectedCallback'); }
    const w = waiting.get(name);
    if (w) { waiting.delete(name); w.ok(c); }
  }
  get(name) { return customs.get(name); }
  initialize(root) { need(arguments, 1); this.upgrade(root); }
  getName(c) { for (const [n, d] of customs) if (c === d) return n; return null; }
  whenDefined(name) { if (customs.has(name)) return Promise.resolve(customs.get(name)); if (!waiting.has(name)) { let ok; const p = new Promise(f => ok = f); waiting.set(name, { p, ok }); } return waiting.get(name).p; }
  upgrade(root) { for (const [n, c] of customs) for (const e of $.deepTags(root, n)) upgrade(e, c); const c = customs.get(root.localName); if (c) upgrade(root, c); }
}
$.customCreated = e => { const c = customs.get(e.localName); if (c) upgrade(e, c); };
$.customMoved = (gone, came) => {
  for (const e of gone) if (e[CACHE] && e[CACHE].upgraded) owe(e, 'disconnectedCallback');
  for (const e of came) owe(e, 'connectedCallback');
  for (const e of gone) if (e[CACHE] && e[CACHE].owed) tellNow(e);
  for (const e of came) { upgrade(e, customs.get(e.localName)); tellNow(e); }
};
$.customAttribute = (e, name, old, value) => { if (e[CACHE] && e[CACHE].upgraded) { owe(e, 'attributeChangedCallback', name, old, value, null); tellNow(e); } };
expose(CustomElementRegistry);
{ const all = new CustomElementRegistry(); getters(window, { customElements: () => all }); for (const C of [Element, Document, ShadowRoot]) getters(C.prototype, { customElementRegistry: () => all }); }

// ---- Addresses and history ----

class URLSearchParams {
  #l = []; #u = null;
  constructor(init = '') {
    if (init === null || typeof init !== 'object') { this.#l = $.parseQuery(String(init).replace(/^\?/, '')); return; }
    if (typeof init[Symbol.iterator] === 'function') for (const p of init) { const [a, b] = p; this.#l.push([String(a), String(b)]); }
    else for (const k of Object.keys(init)) this.#l.push([k, String(init[k])]);
  }
  static of(u) { const p = new URLSearchParams(u.search); p.#u = u; return p; }
  static read(p, s) { p.#l = $.parseQuery(s.replace(/^\?/, '')); }
  #changed() { if (this.#u) setSearch(this.#u, this.toString()); }
  get size() { return this.#l.length; }
  append(k, v) { this.#l.push([String(k), String(v)]); this.#changed(); }
  delete(k, v = undefined) { this.#l = this.#l.filter(p => p[0] !== String(k) || v !== undefined && p[1] !== String(v)); this.#changed(); }
  get(k) { const p = this.#l.find(p => p[0] === String(k)); return p ? p[1] : null; }
  getAll(k) { return this.#l.filter(p => p[0] === String(k)).map(p => p[1]); }
  has(k, v = undefined) { return this.#l.some(p => p[0] === String(k) && (v === undefined || p[1] === String(v))); }
  set(k, v) { const i = this.#l.findIndex(p => p[0] === String(k)); if (i < 0) this.#l.push([String(k), String(v)]); else { this.#l[i][1] = String(v); this.#l = this.#l.filter((p, j) => j <= i || p[0] !== String(k)); } this.#changed(); }
  sort() { this.#l.sort((a, b) => a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0); this.#changed(); }
  forEach(f, that = undefined) { for (const [k, v] of [...this.#l]) f.call(that, v, k, this); }
  #walk(f) { let i = 0; const o = Object.create(FormDataIterator); hidden(o, R, () => i < this.#l.length ? { value: f(this.#l[i++]), done: false } : { value: undefined, done: true }); return o; }
  keys() { return this.#walk(p => p[0]); } values() { return this.#walk(p => p[1]); } entries() { return this.#walk(p => [...p]); }
  [Symbol.iterator]() { return this.entries(); }
  toString() { return $.formatQuery(this.#l); }
}
const { of: paramsOf, read: readParams } = URLSearchParams;
const PARTS = ['href', 'origin', 'protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'hash'];
class URL {
  #p; #q = null;
  constructor(u, base = undefined) { this.#p = $.url(String(u), base === undefined ? undefined : String(base)); if (!this.#p) throw new TypeError(`Failed to construct 'URL': Invalid URL`); }
  static canParse(u, b = undefined) { return !!$.url(String(u), b === undefined ? undefined : String(b)); }
  static parse(u, b = undefined) { try { return new URL(u, b); } catch { return null; } }
  static createObjectURL(b) { return $.objectUrl(b.type || '', bytesOf(b)); }
  static revokeObjectURL(u) { $.revoke(String(u)); }
  static search(u, s) { u.#set('search', s, true); }
  static part(u, i) { return u.#p[i]; }
  static set(u, part, v) { u.#set(part, String(v)); }
  #set(part, v, own) { const href = $.setUrl(this.#p[0], part, v); if (href) this.#p = $.url(href); if (!own && this.#q) readParams(this.#q, this.#p[9]); }
  get searchParams() { return this.#q || (this.#q = paramsOf(this)); }
  toString() { return this.#p[0]; } toJSON() { return this.#p[0]; }
}
PARTS.forEach((part, i) => accessor(URL.prototype, part, function () { return partOf(this, i); }, part === 'origin' ? undefined : function (v) { if (part === 'href' && !$.url(String(v))) throw new TypeError('Invalid URL'); setPart(this, part, v); }));
const partOf = URL.part, setPart = URL.set, setSearch = URL.search;
for (const k of ['part', 'set', 'search']) delete URL[k];
delete URLSearchParams.of; delete URLSearchParams.read;
expose(URL, URLSearchParams);
define('webkitURL', URL);
tagged(URL); tagged(URLSearchParams);

class Location {
  constructor() { illegal(); }
  assign(u) { go(u); } replace(u) { go(u, true); } reload() { reloads(); }
  toString() { return this.href; }
  get ancestorOrigins() { return Object.assign(ancestors(), { item(i) { return this[i] || null; }, contains(o) { return this.includes(o); } }); }
}
const ancestors = () => { const l = above ? [...above[0].location.ancestorOrigins] : around.filter((_, i) => i % 2); if (above) l.unshift(above[0].origin); return l; };
const go = (u, replace) => { const p = $.url(String(u), doc.baseURI); if (!p) throw new DOMException(`Failed to navigate: '${u}' is not a valid URL.`, 'SyntaxError'); if (p[2] === 'javascript:') return runUrl(p[0]); goTo({ url: p[0], replace: !!replace }); };
const runUrl = u => { if (!$.mayRun(1, u, null)) return; try { (0, eval)(decodeURIComponent(u.slice(11))); } catch (x) { report(x); } };
PARTS.forEach((part, i) => /^(username|password)$/.test(part) || accessor(Location.prototype, part, () => $.url($.address())[i], part === 'origin' ? undefined : v => { const u = part === 'href' ? v : $.setUrl($.address(), part, String(v)); if (u && (part !== 'hash' || u !== $.address())) go(u); }));
const location = Object.create(Location.prototype);
{
  // Nobody may put anything else in the place of these.
  const all = Object.getOwnPropertyDescriptors(Location.prototype); delete all.constructor;
  for (const k in all) { delete Location.prototype[k]; Object.assign(all[k], { enumerable: true, configurable: false }, 'value' in all[k] && { writable: false }); }
  Object.defineProperties(location, all); Object.defineProperty(location, 'valueOf', { value: Object.prototype.valueOf });
}
Object.defineProperty(window, 'location', { get: () => location, set: v => { location.href = v; }, configurable: !!$.worker, enumerable: true });
expose(Location);
// ---- Entries of the history ----

// What the browser keeps for each: a key, an id, and as bytes `h` for `history.state` and `n` for `navigation`.
// `is`: the object that scripts get.
const newName = () => { const b = $.random(16); b[6] = b[6] & 15 | 64; b[8] = b[8] & 63 | 128; return Array.from(b, (x, i) => (/^(4|6|8|10)$/.test(i) ? '-' : '') + x.toString(16).padStart(2, '0')).join(''); };
const stateOf = r => { if (r.b) { const b = r.b; r.b = null; try { [r.h, r.n] = $.unpack(b, reviver([])) || []; } catch {} } return r; };
const savedBytes = r => $.pack([stateOf(r).h ?? null, r.n], describer([]));
const keepOf = r => [r.key, r.id, savedBytes(r)];
const PLACES = [], CAME = { kind: 0, from: -1, old: null }; let HERE = 0;
{
  const l = $.worker ? [] : $.past(); if (l.length > 3) { [HERE, CAME.kind, CAME.from] = l; for (let i = 3; i < l.length; i += 5) PLACES.push({ url: l[i], key: l[i + 1], id: l[i + 2], b: l[i + 3].byteLength ? l[i + 3] : null, h: null, n: undefined, same: l[i + 4], is: null }); if (CAME.kind === 1 && PLACES.length > 1 && PLACES.at(-1).key === PLACES[HERE].key && PLACES.length - 1 > HERE) CAME.old = PLACES.pop(); }
  if (!PLACES.length) PLACES.push({ url: $.address(), key: newName(), id: newName(), b: null, h: null, n: undefined, same: true, is: null });
  if (NAVIGATION) NAVIGATION[S].type = ['navigate', 'navigate', 'back_forward', 'reload'][CAME.kind];
}
const stateHere = () => stateOf(PLACES[HERE]).h ?? null;
// Puts a new entry behind the current one or in its place. Returns those that are gone.
const putPlace = (r, replace) => { if (replace) { const [old] = PLACES.splice(HERE, 1, r); return [old]; } const gone = PLACES.splice(HERE + 1); PLACES.push(r); HERE++; if (PLACES.length > 200) { gone.push(PLACES.shift()); HERE--; } return gone; };
const newPlace = (url, h, n, replace) => ({ url, key: replace ? PLACES[HERE].key : newName(), id: newName(), b: null, h, n, same: true, is: null });
const noHash = u => u.split('#')[0], byHash = u => u.includes('#') && noHash(u) === noHash($.address());

// Another address for this page, once nothing stands in the way. `o` is as in `attempt`.
const settle = (o, tell) => {
  const { url, replace } = o, old = PLACES[HERE], r = newPlace(url, o.h === undefined ? null : o.h, o.n, replace), gone = putPlace(r, replace);
  if (o.isHash) { if (url === $.address()) $.saveEntry(keepOf(r)); else $.navigate(url, replace, keepOf(r)); } else $.pushState(url, 0, replace, keepOf(r));
  tell(old, r, gone); if (o.isHash) dispatch(window, trust(new PopStateEvent('popstate', { state: null })), true);
};
// All ways to another place go through here. What `o` says: `type`, `url`, `n` and `h` for the new states, `isHash` or `isState` if the
// page stays, `user`, `by`, `form`, `file`, `info`, `to` for an old entry, and `ask` with the promises. `leave` really goes there.
let LEAVING = null;
const attempt = (o, go) => { const leave = () => { LEAVING = o.isHash || o.isState ? null : o; return go(); }; if (navigations.used()) navigations('begin')(o, leave); else if (o.isHash || o.isState) settle(o, () => {}); else leave(); };
const stateFor = o => ['', '', $.pack([null, o.n], describer([]))];
const goTo = (o, leave) => {
  o.replace = !!o.replace || o.url === $.address(); o.type = o.replace ? 'replace' : 'push'; o.isHash = byHash(o.url);
  attempt(o, leave || (() => $.navigate(o.url, o.replace, stateFor(o))));
};
const reloads = (o = {}) => attempt({ ...o, type: 'reload', url: $.address() }, () => { if ('n' in o) { PLACES[HERE].n = o.n; $.saveEntry(keepOf(PLACES[HERE])); } $.reload(); });
// Those that a script has asked for.
const TRIPS = new Set();
const travel = (n, o = {}) => { const to = PLACES[HERE + n]; if (!to || to.same) { if (to) TRIPS.add(to.key); $.go(n); } else attempt({ ...o, type: 'traverse', url: to.url, to }, () => $.go(n)); };
const sends = (f, by, body = undefined, type) => {
  const p = navigations.used() && /^(_self)?$/i.test(by !== f && by.getAttribute('formtarget') || f.getAttribute('target') || '') ? $.submitTo(f, by) : null; if (!p) return $.submit(f, by, body, type);
  goTo({ url: p[0], by, form: p[1] ? new FormData(f, by === f ? undefined : by) : null }, () => $.submit(f, by, body, type));
};
const follows = (u, apart, a, e) => {
  const o = { url: u, by: a, user: e.isTrusted, file: a.hasAttribute('download') ? a.getAttribute('download') : null }; if (apart || !/^(_self)?$/i.test(a.getAttribute('target') || '')) return $.follow(u, apart, a);
  goTo(o, () => $.follow(u, false, a, stateFor(o)));
};
class History {
  constructor() { illegal(); }
  get length() { return $.historyLength(); }
  get state() { return stateHere(); }
  get scrollRestoration() { return 'auto'; } set scrollRestoration(v) {}
  pushState(state, _, url = undefined) { changeState(this, state, url, false); }
  replaceState(state, _, url = undefined) { changeState(this, state, url, true); }
  back() { travel(-1); } forward() { travel(1); } go(n = 0) { n |= 0; n ? travel(n) : reloads(); }
}
const changeState = (own, state, url, replace) => {
    if (own !== history) throw new TypeError('Illegal invocation');
    const p = $.url(url === undefined || url === null ? $.address() : String(url), doc.baseURI), here = $.url($.address());
    if (!p || p[1] !== here[1] || p[1] === 'null' && p[8] !== here[8]) throw new DOMException(`Failed to execute '${replace ? 'replaceState' : 'pushState'}' on 'History': A history state object with URL '${url}' cannot be created in a document with origin '${here[1]}'.`, 'SecurityError');
    attempt({ type: replace ? 'replace' : 'push', replace, url: p[0], isState: true, h: structuredClone(state === undefined ? null : state) });
};
const history = Object.create(History.prototype);
getters(window, { history: () => history });
expose(History);
// The user, or a script, has gone to another entry of this page.
$.pop = (key, url) => {
  const i = PLACES.findIndex(r => r.key === key), to = PLACES[i];
  if (i === HERE) { $.arrive(url); return; }
  const arrive = tell => {
    const old = PLACES[HERE], from = $.arrive(url); if (to) HERE = i; const r = to || { ...newPlace(url, null, undefined, false), key }, gone = to ? [] : putPlace(r, false); tell(old, r, gone);
    const rest = () => { dispatch(window, trust(new PopStateEvent('popstate', { state: stateHere() })), true); $.hashChanged(from); }; if (navigations.used()) $.task(rest); else rest();
  };
  const isTrip = TRIPS.delete(key); if (navigations.used()) navigations('arrives')({ isTrip, type: to ? 'traverse' : 'push', url, to, isHash: !to, user: activation.isActive }, arrive, i - HERE); else arrive(() => {});
};
$.hashChanged = (oldURL, newURL = $.address()) => { $.aim(); if ($.pointAt) $.pointAt(); if (oldURL !== newURL && oldURL.split('#')[0] === newURL.split('#')[0]) dispatch(window, trust(new HashChangeEvent('hashchange', { oldURL, newURL })), true); };
const trust = e => { e[S].trusted = true; return e; };

// ---- Copies, bytes and texts ----

// Ports are known by this, as they may come from a frame. It takes one out of its page.
const PORT = $.shared('port'), isPort = v => typeof v === 'object' && v !== null && !!v[PORT];
const NOT_CLONED = [Promise, WeakMap, WeakSet, WeakRef];
const refuse = v => { throw new DOMException(`${typeof v === 'object' ? Object.prototype.toString.call(v) : typeof v === 'symbol' ? String(v) : v} could not be cloned.`, 'DataCloneError'); };
// Says how to describe objects that are not part of the language. `ports` are
// those that go along; `kept` collects what stays in this thread.
const describer = (ports, kept, list = []) => v => {
  if (typeof v !== 'object' || $.isNode(v) || NOT_CLONED.some(c => v instanceof c)) refuse(v);
  if (isPort(v)) { const i = ports.indexOf(v); if (i < 0) throw new DOMException('A MessagePort could not be cloned because it was not transferred.', 'DataCloneError'); return ['port', i]; }
  if (kept && (v instanceof Blob || v instanceof DOMException || v instanceof ImageBitmap)) return ['#', kept.push(v) - 1];
  if (v instanceof File) return ['File', [v.type, v[S], v.name, v.lastModified]];
  if (v instanceof Blob) return ['Blob', [v.type, v[S]]];
  if (v instanceof DOMException) return ['DOMException', [v.message, v.name]];
  if (files.used()) { const k = files('pack')(v); if (k) return ['FileHandle', k]; }
  if (keyRing && keyRing.used()) { const k = keyRing('pack')(v); if (k) return ['CryptoKey', k]; }
  if (hasWasm) { const b = $.moduleBytes(v); if (b) return ['Module', b]; if (b === null) refuse(v); }
  if (v instanceof OffscreenCanvas) {
    if (!list.includes(v)) denies('An OffscreenCanvas could not be cloned because it was not transferred.', 'DataCloneError'); if (GIVEN.has(v)) denies('An OffscreenCanvas could not be cloned because it was detached.', 'DataCloneError'); if (v[CACHE] && v[CACHE].context) denies('An OffscreenCanvas could not be cloned because it had a rendering context.');
    return ['OffscreenCanvas', [v.width, v.height, v[PLACE] ? $.canvasGive(v[CTX]) : 0]];
  }
  if (v instanceof ImageData) return ['ImageData', [v.data, v.width, v.height]];
  if (v instanceof ImageBitmap) return ['ImageBitmap', v.width && v.height ? v[CTX].getContext('2d').getImageData(0, 0, v.width, v.height) : null];
  if (v instanceof DOMMatrixReadOnly) return ['DOMMatrix', [...v.toFloat64Array()]];
  if (v instanceof DOMRectReadOnly) return ['DOMRect', [v.x, v.y, v.width, v.height]];
  if (v instanceof DOMPoint) return ['DOMPoint', [v.x, v.y, v.z, v.w]];
  if (v instanceof EventTarget || v instanceof Event || v instanceof ReadableStream || v === window) refuse(v);
};
const reviver = (ports, kept) => (name, d) => {
  switch (name) {
    case '#': return kept[d];
    case 'port': return ports[d];
    case 'Blob': return new Blob([d[1]], { type: d[0] });
    case 'File': return new File([d[1]], d[2], { type: d[0], lastModified: d[3] });
    case 'DOMException': return new DOMException(...d);
    case 'Module': return $.moduleFrom(d);
    case 'FileHandle': return files('unpack')(d);
    case 'CryptoKey': return keyRing ? keyRing('unpack')(d) : null;
    case 'OffscreenCanvas': return placed(...d);
    case 'ImageData': return new ImageData(...d);
    case 'ImageBitmap': return d ? new ImageBitmap(S, d, 0, 0, d.width, d.height) : null;
    case 'DOMMatrix': return new DOMMatrix(d); case 'DOMRect': return new DOMRect(...d); case 'DOMPoint': return new DOMPoint(...d);
  }
};
const transferOf = o => { const list = Array.isArray(o) ? o : o && typeof o === 'object' && o.transfer !== undefined ? [...o.transfer] : []; if (new Set(list).size !== list.length) throw new DOMException('An ArrayBuffer is duplicated in the transfer list.', 'DataCloneError'); if (list.some(o => !(o instanceof ArrayBuffer || isPort(o) || o instanceof ImageBitmap || Object.prototype.toString.call(o) === '[object ArrayBuffer]' || o instanceof OffscreenCanvas || o instanceof ReadableStream || o instanceof WritableStream || o instanceof TransformStream))) throw new DOMException('Value at index 0 does not have a transferable type.', 'DataCloneError'); return list; };
const giveAway = list => { for (const o of list) if (o instanceof ArrayBuffer) $.detach(o); else if (o instanceof ImageBitmap) o.close(); else if (o instanceof OffscreenCanvas) { GIVEN.add(o); o.width = o.height = 0; } };
const structuredClone = (v, options) => {
  if (typeof v !== 'object' && typeof v !== 'function' && typeof v !== 'symbol' || v === null) return v;
  const kept = [], list = transferOf(options);
  const b = $.pack(v, describer([], kept, list)); giveAway(list);
  return $.unpack(b, reviver([], kept));
};
define('structuredClone', structuredClone);
// A message for another thread: the value, and the numbers of its ports.
const packed = $.packed = (v, transfer) => {
  const list = transferOf(transfer), ports = list.filter(isPort);
  const body = $.pack(v, describer(ports, undefined, list)); giveAway(list);
  return [body, ports.map(p => p[PORT]())];
};
const unpacked = ([body, ids]) => { const ports = ids.map(id => MessagePort.receive(id)); return [$.unpack(body, reviver(ports)), ports]; };

const view = b => b instanceof ArrayBuffer ? new Uint8Array(b) : ArrayBuffer.isView(b) ? new Uint8Array(b.buffer, b.byteOffset, b.byteLength) : null;
class TextEncoder {
  get encoding() { return 'utf-8'; }
  encode(s = '') { return new Uint8Array($.encode(String(s))); }
  encodeInto(s, to) { const b = this.encode(s), n = Math.min(b.length, to.length); to.set(b.subarray(0, n)); return { read: n === b.length ? s.length : this.decodeLength(b, n), written: n }; }
  decodeLength(b, n) { return $.decode(b.subarray(0, n), 'utf-8', false).length; }
}
class TextDecoder {
  #label; #fatal; #bom; #id = 0;
  constructor(label = 'utf-8', o = {}) { this.#label = $.encoding(String(label)); if (!this.#label) throw new RangeError(`Failed to construct 'TextDecoder': The encoding label provided ('${label}') is invalid.`); this.#fatal = !!o.fatal; this.#bom = !!o.ignoreBOM; }
  get encoding() { return this.#label; } get fatal() { return this.#fatal; } get ignoreBOM() { return this.#bom; }
  decode(b = undefined, o) {
    const v = b === undefined ? new Uint8Array() : Object.prototype.toString.call(b) === '[object SharedArrayBuffer]' ? new Uint8Array(b) : view(b), last = !(o && o.stream); if (!v) throw new TypeError("Failed to execute 'decode' on 'TextDecoder': parameter 1 is not of type 'ArrayBuffer'.");
    const r = $.decodePart(this.#id, this.#label, this.#fatal, this.#bom, v, last); this.#id = r ? r[1] : 0;
    if (!r) throw new TypeError("Failed to execute 'decode' on 'TextDecoder': The encoded data was not valid.");
    return r[0];
  }
}
const bytesOf = b => b[S];
const joinBytes = parts => {
  const all = parts.map(p => p instanceof Blob ? p[S] : view(p) || new TextEncoder().encode(p));
  const out = new Uint8Array(all.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of all) { out.set(p, at); at += p.length; }
  return out;
};
class Blob {
  constructor(parts = [], o = {}) { hidden(this, S, joinBytes([...parts])); hidden(this, 'kind', String(o.type || '').toLowerCase()); }
  get size() { return this[S].length; } get type() { return this.kind; }
  slice(a = 0, b = this.size, type = '') { const r = new Blob([], { type }); r[S] = this[S].slice(a, b); return r; }
  text() { return Promise.resolve($.decode(this[S], 'utf-8', false)); }
  arrayBuffer() { return Promise.resolve(this[S].slice().buffer); }
  bytes() { return Promise.resolve(this[S].slice()); }
  stream() { return streamOf(this[S]); }
}
class File extends Blob { #name; #when; constructor(parts, name, o = {}) { need(arguments, 2); super(parts, o); this.#name = String(name); this.#when = o.lastModified === undefined ? Date.now() : Math.trunc(+o.lastModified) || 0; } get name() { return this.#name; } get lastModified() { return this.#when; } get webkitRelativePath() { this.#name; return ''; } }
class FileReader extends EventTarget {
  #state = 0; #result = null; #error = null; #turn = 0;
  get readyState() { return this.#state; } get result() { return this.#result; } get error() { return this.#error; }
  #read(b, f) {
    if (!(b instanceof Blob)) throw new TypeError("Failed to execute 'readAs' on 'FileReader': parameter 1 is not of type 'Blob'."); if (this.#state === 1) throw new DOMException('The object is already busy reading Blobs.', 'InvalidStateError'); this.#state = 1; this.#result = this.#error = null; const turn = ++this.#turn, tell = t => dispatch(this, trust(new ProgressEvent(t, { lengthComputable: true, loaded: t === 'loadstart' ? 0 : b.size, total: b.size })), true);
    $.task(() => { if (turn !== this.#turn) return; tell('loadstart'); if (turn !== this.#turn) return; if (b.size) tell('progress'); if (turn !== this.#turn) return; this.#state = 2; this.#result = f(b[S]); tell('load'); if (this.#state !== 1) tell('loadend'); });
  }
  readAsText(b, label = undefined) { this.#read(b, v => { const n = label !== undefined && $.encoding(String(label)); return $.decode(v, n || 'utf-8', false); }); }
  readAsArrayBuffer(b) { this.#read(b, v => v.slice().buffer); }
  readAsDataURL(b) { this.#read(b, v => `data:${b.type || 'application/octet-stream'};base64,${$.toBase64(v)}`); }
  readAsBinaryString(b) { this.#read(b, v => Array.from(v, c => String.fromCharCode(c)).join('')); }
  abort() { if (this.#state !== 1) { this.#result = null; return; } this.#turn++; this.#state = 2; this.#result = null; this.#error = new DOMException('An ongoing operation was aborted.', 'AbortError'); for (const t of ['abort', 'loadend']) dispatch(this, trust(new ProgressEvent(t)), true); }
}
constants(FileReader, { EMPTY: 0, LOADING: 1, DONE: 2 });
handlers(FileReader.prototype, 'load loadend loadstart error abort progress');
define('atob', s => { const b = $.textFromBase64(String(s)); if (b === null) throw new DOMException("Failed to execute 'atob' on 'Window': The string to be decoded is not correctly encoded.", 'InvalidCharacterError'); return b; });
define('btoa', s => { const b = $.textToBase64(String(s)); if (b === null) throw new DOMException("Failed to execute 'btoa' on 'Window': The string to be encoded contains characters outside of the Latin1 range.", 'InvalidCharacterError'); return b; });

const LEADERS = $.shared('leaders'), FOLLOWERS = $.shared('followers');
class AbortSignal extends EventTarget {
  constructor(k = undefined) { super(); if (k !== S) illegal(); hidden(this, S, { aborted: false, reason: undefined }); }
  throwIfAborted() { if (this.aborted) throw this.reason; }
  static abort(r = undefined) { const s = new AbortSignal(S); abort(s, r); return s; }
  static timeout(ms) { const s = new AbortSignal(S); setTimeout(() => abort(s, new DOMException('signal timed out', 'TimeoutError')), ms); return s; }
  static any(all) {
    const s = new AbortSignal(S), l = new Set(); all = [...all]; for (const o of all) if (!(o instanceof AbortSignal)) throw new TypeError("Failed to execute 'any' on 'AbortSignal': Failed to convert value to 'AbortSignal'.");
    for (const o of all) { if (o.aborted) { s[S].aborted = true; s[S].reason = o.reason; return s; } if (o[LEADERS]) o[LEADERS].forEach(x => l.add(x)); else l.add(o); }
    hidden(s, LEADERS, l); for (const o of l) follow(o, s); return s;
  }
}
// Those without listeners may be forgotten, and need no place either.
const follow = (o, s) => {
  let l = o[FOLLOWERS]; if (!l) hidden(o, FOLLOWERS, l = { all: [], next: 32 });
  if (l.all.length >= l.next) { l.all = l.all.filter(r => r.deref()); l.next = Math.max(32, l.all.length * 2); } l.all.push(new WeakRef(s));
};
const strong = new Map();
handlers(AbortSignal.prototype, 'abort'); fields(AbortSignal, 'aborted reason');
const abort = (s, r) => {
  if (s.aborted) return; const reason = r === undefined ? new DOMException('signal is aborted without reason', 'AbortError') : r, l = [s];
  if (s[FOLLOWERS]) for (const w of s[FOLLOWERS].all) { const f = w.deref(); if (f && !f.aborted) l.push(f); } for (const x of l) { x[S].aborted = true; x[S].reason = reason; } if (s[FOLLOWERS]) s[FOLLOWERS].all = [];
  for (const x of l) { strong.delete(x); dispatch(x, trust(new Event('abort')), true); }
};
class AbortController { constructor() { hidden(this, S, { signal: new AbortSignal(S) }); } abort(r = undefined) { abort(this[S].signal, r); } } fields(AbortController, 'signal');
expose(AbortSignal, AbortController);

// ---- Streams ----
// Close to the steps of the standard, so that things happen in the same order.
const R = $.shared('stream');
const sLater = () => { const l = { open: true }; l.promise = new Promise((ok, no) => { l.ok = v => { l.open = false; ok(v); }; l.no = e => { l.open = false; no(e); }; }); return l; };
const sSettled = v => { const l = sLater(); l.ok(v); return l; };
const refused = e => { const l = sLater(); l.no(e); quiet(l.promise); return l; };
const quiet = p => { p.then(undefined, () => {}); return p; };
const promised = f => { try { return new Promise(ok => ok(f())); } catch (e) { return Promise.reject(e); } };
const method = (o, name) => { const f = o[name]; if (f === undefined) return undefined; if (typeof f !== 'function') throw new TypeError(`${name} is not a function`); return (...a) => Reflect.apply(f, o, a); };
const dictionary = (o, what) => { if (o === undefined || o === null) return {}; if (typeof o !== 'object' && typeof o !== 'function') throw new TypeError(`${what} is not an object`); return o; };
const highWater = (v, usual) => { if (v === undefined) return usual; v = +v; if (!(v >= 0)) throw new RangeError('Invalid highWaterMark'); return v; };
const sizing = f => { if (f === undefined) return () => 1; if (typeof f !== 'function') throw new TypeError('size is not a function'); return v => f(v); };
const own = (o, C) => { const r = Object(o) === o ? o[R] : undefined; if (!r || r.is !== C) throw new TypeError('Illegal invocation'); return r; };
const ownLater = (o, C, f) => { try { return f(own(o, C)); } catch (e) { return Promise.reject(e); } };
const put = (q, v, size) => { size = +size; if (!(size >= 0) || size === Infinity) throw new RangeError('The size of a chunk must be a finite, non-negative number'); q.items.push({ v, size }); q.total += size; };
const take = q => { const { v, size } = q.items.shift(); q.total = Math.max(0, q.total - size); return v; };
const sEmptied = q => { q.items = []; q.total = 0; };

class ByteLengthQueuingStrategy { #n; constructor(o) { if (Object(o) !== o || o.highWaterMark === undefined) throw new TypeError("required member highWaterMark is undefined."); this.#n = +o.highWaterMark; } get highWaterMark() { return this.#n; } get size() { this.#n; return byteSize; } }
class CountQueuingStrategy { #n; constructor(o) { if (Object(o) !== o || o.highWaterMark === undefined) throw new TypeError("required member highWaterMark is undefined."); this.#n = +o.highWaterMark; } get highWaterMark() { return this.#n; } get size() { this.#n; return countSize; } }
const byteSize = { size: v => v.byteLength }.size, countSize = { size: () => 1 }.size;

const rsHas = (s, C) => s.reader !== undefined && s.reader.is === C;
const rsClose = s => {
  s.state = 'closed'; const r = s.reader; if (!r) return;
  r.closed.ok(); if (r.is === ReadableStreamDefaultReader) for (const q of r.requests.splice(0)) q.close();
};
const rsError = (s, e) => {
  s.state = 'errored'; s.error = e; const r = s.reader; if (!r) return;
  r.closed.no(e); quiet(r.closed.promise); for (const q of r.requests.splice(0)) q.error(e);
};
const rsCancel = (s, reason) => {
  s.disturbed = true;
  if (s.state === 'closed') return Promise.resolve(); if (s.state === 'errored') return Promise.reject(s.error);
  rsClose(s); if (rsHas(s, ReadableStreamBYOBReader)) for (const q of s.reader.requests.splice(0)) q.close(undefined);
  return s.controller.cancelled(reason).then(() => {});
};
const readFrom = (r, q) => { const s = r.stream; s.disturbed = true; if (s.state === 'closed') q.close(); else if (s.state === 'errored') q.error(s.error); else s.controller.wanted(q); };
const newReader = (s, o, C) => {
  if (s.reader) throw new TypeError('ReadableStreamDefaultReader constructor can only accept readable streams that are not yet locked to a reader');
  const r = { is: C, stream: s, requests: [] }; hidden(o, R, r); s.reader = r;
  r.closed = s.state === 'readable' ? sLater() : s.state === 'closed' ? sSettled() : refused(s.error);
  return r;
};
const letGo = r => {
  const s = r.stream, e = new TypeError('The reader was released');
  if (s.state === 'readable') { r.closed.no(e); quiet(r.closed.promise); } else r.closed = refused(e);
  s.controller.released(); s.reader = undefined; r.stream = undefined; for (const q of r.requests.splice(0)) q.error(e);
};
const inner = (C, r) => { const o = Object.create(C.prototype); hidden(o, R, r); return o; };
const sBegin = (c, start, s, fail) => { const v = start ? start() : undefined; new Promise(ok => ok(v)).then(() => { c.started = true; c.next(); }, e => { c.started = true; fail(e); }); };
const pulling = (c, wants, fail) => () => {
  if (!wants()) return; if (c.busy) { c.again = true; return; } c.busy = true;
  promised(c.pull).then(() => { c.busy = false; if (c.again) { c.again = false; c.next(); } }, fail);
};

// The controller of ordinary streams.
const setupDefault = (s, start, pull, cancel, high, size) => {
  const c = { is: ReadableStreamDefaultController, stream: s, queue: { items: [], total: 0 }, pull, cancel, high, size, started: false, closing: false, busy: false, again: false };
  c.open = () => !c.closing && s.state === 'readable';
  c.room = () => s.state === 'errored' ? null : s.state === 'closed' ? 0 : c.high - c.queue.total;
  c.fail = e => { if (s.state !== 'readable') return; sEmptied(c.queue); c.pull = c.cancel = c.size = undefined; rsError(s, e); };
  c.next = pulling(c, () => c.open() && c.started && (rsHas(s, ReadableStreamDefaultReader) && s.reader.requests.length > 0 || c.room() > 0), c.fail);
  c.close = () => { if (!c.open()) return; c.closing = true; if (!c.queue.items.length) { c.pull = c.cancel = c.size = undefined; rsClose(s); } };
  c.enqueue = v => {
    if (!c.open()) return;
    if (rsHas(s, ReadableStreamDefaultReader) && s.reader.requests.length) s.reader.requests.shift().chunk(v);
    else try { put(c.queue, v, c.size(v)); } catch (e) { c.fail(e); throw e; }
    c.next();
  };
  c.cancelled = reason => { sEmptied(c.queue); const f = c.cancel; c.pull = c.cancel = c.size = undefined; return promised(() => f(reason)); };
  c.wanted = q => {
    if (!c.queue.items.length) { s.reader.requests.push(q); c.next(); return; }
    const v = take(c.queue); if (c.closing && !c.queue.items.length) { c.pull = c.cancel = c.size = undefined; rsClose(s); } else c.next(); q.chunk(v);
  };
  c.released = () => {};
  s.controller = c; c.face = inner(ReadableStreamDefaultController, c);
  sBegin(c, start && (() => start(c.face)), s, c.fail);
  return c;
};
class ReadableStreamDefaultController {
  constructor() { illegal(); }
  get desiredSize() { return own(this, ReadableStreamDefaultController).room(); }
  close() { const c = own(this, ReadableStreamDefaultController); if (!c.open()) throw new TypeError('The stream is not in a state that permits close'); c.close(); }
  enqueue(v = undefined) { const c = own(this, ReadableStreamDefaultController); if (!c.open()) throw new TypeError('The stream is not in a state that permits enqueue'); c.enqueue(v); }
  error(e = undefined) { own(this, ReadableStreamDefaultController).fail(e); }
}

// The controller of streams of bytes, which can write into memory of the reader.
const moved = b => { if (!(b instanceof ArrayBuffer)) throw new TypeError('The buffer cannot be transferred'); return b.transfer(); };
const setupBytes = (s, start, pull, cancel, high, auto) => {
  const c = { is: ReadableByteStreamController, stream: s, queue: [], total: 0, pull, cancel, high, auto, started: false, closing: false, busy: false, again: false, pending: [], request: null };
  const defaults = () => rsHas(s, ReadableStreamDefaultReader), byob = () => rsHas(s, ReadableStreamBYOBReader);
  const drop = () => { if (c.request) { c.request[R].c = null; c.request[R].view = null; c.request = null; } };
  const shift = () => { drop(); return c.pending.shift(); };
  const add = (buffer, at, length) => { c.queue.push({ buffer, at, length }); c.total += length; };
  const finished = () => { c.pull = c.cancel = undefined; rsClose(s); };
  const drained = () => { if (!c.total && c.closing) finished(); else c.next(); };
  const made = p => new p.C(moved(p.buffer), p.at, p.filled / p.unit);
  const hand = p => {
    if (p.kind === 'default') { const q = s.reader.requests.shift(); if (s.state === 'closed') q.close(); else q.chunk(made(p)); return; }
    const v = made(p), q = s.reader.requests.shift(); if (s.state === 'closed') q.close(v); else q.chunk(v);
  };
  const fill = p => {
    const most = Math.min(c.total, p.length - p.filled), end = p.filled + most, whole = end - end % p.unit; let left = most, ready = false;
    if (whole >= p.least) { left = whole - p.filled; ready = true; }
    while (left > 0) {
      const h = c.queue[0], n = Math.min(left, h.length);
      new Uint8Array(p.buffer, p.at + p.filled, n).set(new Uint8Array(h.buffer, h.at, n));
      if (h.length === n) c.queue.shift(); else { h.at += n; h.length -= n; }
      c.total -= n; p.filled += n; left -= n;
    }
    return ready;
  };
  const process = () => { const out = []; while (c.pending.length && c.total) if (fill(c.pending[0])) out.push(shift()); else break; return out; };
  const loose = p => { if (p.filled > 0) add(p.buffer.slice(p.at, p.at + p.filled), 0, p.filled); shift(); };
  c.room = () => s.state === 'errored' ? null : s.state === 'closed' ? 0 : c.high - c.total;
  c.fail = e => { if (s.state !== 'readable') return; drop(); c.pending = []; c.queue = []; c.total = 0; c.pull = c.cancel = undefined; rsError(s, e); };
  c.next = pulling(c, () => s.state === 'readable' && !c.closing && c.started && ((defaults() || byob()) && s.reader.requests.length > 0 || c.room() > 0), c.fail);
  c.close = () => {
    if (c.closing || s.state !== 'readable') return; if (c.total) { c.closing = true; return; }
    const p = c.pending[0]; if (p && p.filled % p.unit) { const e = new TypeError('Insufficient bytes to fill elements in the given buffer'); c.fail(e); throw e; }
    finished();
  };
  c.enqueue = v => {
    if (c.closing || s.state !== 'readable') return;
    const { byteOffset, byteLength } = v; if (v.buffer.detached) throw new TypeError('The buffer has been detached'); const b = moved(v.buffer), p = c.pending[0];
    if (p) { if (p.buffer.detached) throw new TypeError('The buffer of the request has been detached'); drop(); p.buffer = moved(p.buffer); if (p.kind === 'none') loose(p); }
    if (defaults()) {
      const l = s.reader.requests; while (l.length && c.total) fromQueue(l.shift());
      if (!l.length) add(b, byteOffset, byteLength); else { if (c.pending.length) shift(); l.shift().chunk(new Uint8Array(b, byteOffset, byteLength)); }
    } else { add(b, byteOffset, byteLength); if (byob()) process().forEach(hand); }
    c.next();
  };
  const fromQueue = q => { const h = c.queue.shift(); c.total -= h.length; drained(); q.chunk(new Uint8Array(h.buffer, h.at, h.length)); };
  c.cancelled = reason => { drop(); c.pending = []; c.queue = []; c.total = 0; const f = c.cancel; c.pull = c.cancel = undefined; return promised(() => f(reason)); };
  c.wanted = q => {
    if (c.total) return fromQueue(q);
    if (auto !== undefined) { let buffer; try { buffer = new ArrayBuffer(auto); } catch (e) { return q.error(e); } c.pending.push({ buffer, size: auto, at: 0, length: auto, filled: 0, least: 1, unit: 1, C: Uint8Array, kind: 'default' }); }
    s.reader.requests.push(q); c.next();
  };
  c.wantedInto = (v, min, q) => {
    const C = v instanceof DataView ? DataView : window[Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Uint8Array.prototype), Symbol.toStringTag).get.call(v)], unit = C.BYTES_PER_ELEMENT || 1;
    const p = { at: v.byteOffset, length: v.byteLength, filled: 0, least: min * unit, unit, C, kind: 'byob' };
    try { p.buffer = moved(v.buffer); } catch (e) { return q.error(e); } p.size = p.buffer.byteLength;
    if (c.pending.length) { c.pending.push(p); s.reader.requests.push(q); return; }
    if (s.state === 'closed') return q.close(new C(p.buffer, p.at, 0));
    if (c.total) {
      if (fill(p)) { const r = made(p); drained(); return q.chunk(r); }
      if (c.closing) { const e = new TypeError('Insufficient bytes to fill elements in the given buffer'); c.fail(e); return q.error(e); }
    }
    c.pending.push(p); s.reader.requests.push(q); c.next();
  };
  c.released = () => { if (c.pending.length) { c.pending[0].kind = 'none'; c.pending.length = 1; } };
  c.answered = n => {
    const p = c.pending[0]; drop();
    if (s.state === 'closed') {
      if (p.kind === 'none') shift(); if (byob()) { const out = []; while (out.length < s.reader.requests.length) out.push(shift()); out.forEach(hand); }
    } else {
      p.filled += n;
      if (p.kind === 'none') { loose(p); process().forEach(hand); }
      else if (p.filled >= p.least) {
        shift(); const rest = p.filled % p.unit; if (rest) { const end = p.at + p.filled; add(p.buffer.slice(end - rest, end), 0, rest); p.filled -= rest; }
        const out = process(); hand(p); out.forEach(hand);
      }
    }
    c.next();
  };
  c.asked = () => { const p = c.pending[0]; if (!c.request && p) c.request = inner(ReadableStreamBYOBRequest, { is: ReadableStreamBYOBRequest, c, view: new Uint8Array(p.buffer, p.at + p.filled, p.length - p.filled) }); return c.request; };
  s.controller = c; c.face = inner(ReadableByteStreamController, c);
  sBegin(c, start && (() => start(c.face)), s, c.fail);
  return c;
};
class ReadableByteStreamController {
  constructor() { illegal(); }
  get byobRequest() { return own(this, ReadableByteStreamController).asked(); }
  get desiredSize() { return own(this, ReadableByteStreamController).room(); }
  close() { const c = own(this, ReadableByteStreamController); if (c.closing || c.stream.state !== 'readable') throw new TypeError('The stream is not in a state that permits close'); c.close(); }
  enqueue(v) {
    const c = own(this, ReadableByteStreamController); if (!ArrayBuffer.isView(v)) throw new TypeError('The chunk is not an ArrayBufferView');
    if (!v.byteLength || !v.buffer.byteLength) throw new TypeError('The chunk is empty');
    if (c.closing || c.stream.state !== 'readable') throw new TypeError('The stream is not in a state that permits enqueue'); c.enqueue(v);
  }
  error(e = undefined) { own(this, ReadableByteStreamController).fail(e); }
}
class ReadableStreamBYOBRequest {
  constructor() { illegal(); }
  get view() { return own(this, ReadableStreamBYOBRequest).view; }
  respond(n) {
    const r = own(this, ReadableStreamBYOBRequest); if (!arguments.length) throw new TypeError('1 argument required'); n = +n; if (!(n >= 0) || n === Infinity) throw new TypeError('bytesWritten is not a valid number'); n = Math.trunc(n);
    if (!r.c) throw new TypeError('This request has been invalidated'); if (r.view.buffer.detached) throw new TypeError('The buffer has been detached');
    const p = r.c.pending[0]; if (r.c.stream.state === 'closed') { if (n) throw new TypeError('bytesWritten must be 0 on a closed stream'); } else { if (!n) throw new TypeError('bytesWritten must be greater than 0'); if (p.filled + n > p.length) throw new RangeError('bytesWritten is out of range'); }
    p.buffer = moved(p.buffer); r.c.answered(n);
  }
  respondWithNewView(v) {
    const r = own(this, ReadableStreamBYOBRequest); if (!ArrayBuffer.isView(v)) throw new TypeError('The view is not an ArrayBufferView');
    if (!r.c) throw new TypeError('This request has been invalidated'); if (v.buffer.detached) throw new TypeError('The buffer has been detached');
    const p = r.c.pending[0], n = v.byteLength; if (r.c.stream.state === 'closed') { if (n) throw new TypeError('The view must be empty on a closed stream'); } else if (!n) throw new TypeError('The view must not be empty');
    if (p.at + p.filled !== v.byteOffset || p.size !== v.buffer.byteLength || p.filled + n > p.length) throw new RangeError('The view does not belong to this request');
    p.buffer = moved(v.buffer); r.c.answered(n);
  }
}
class ReadableStreamDefaultReader {
  constructor(s) { newReader(own(s, ReadableStream), this, ReadableStreamDefaultReader); }
  get closed() { return ownLater(this, ReadableStreamDefaultReader, r => r.closed.promise); }
  cancel(reason = undefined) { return ownLater(this, ReadableStreamDefaultReader, r => { if (!r.stream) throw new TypeError('This reader was released'); return rsCancel(r.stream, reason); }); }
  read() { return ownLater(this, ReadableStreamDefaultReader, r => { if (!r.stream) throw new TypeError('This reader was released'); const l = sLater(); readFrom(r, { chunk: value => l.ok({ value, done: false }), close: () => l.ok({ value: undefined, done: true }), error: l.no }); return l.promise; }); }
  releaseLock() { const r = own(this, ReadableStreamDefaultReader); if (r.stream) letGo(r); }
}
class ReadableStreamBYOBReader {
  constructor(s) { s = own(s, ReadableStream); if (s.controller.is !== ReadableByteStreamController) throw new TypeError('Cannot use a BYOB reader with a non-byte stream'); newReader(s, this, ReadableStreamBYOBReader); }
  get closed() { return ownLater(this, ReadableStreamBYOBReader, r => r.closed.promise); }
  cancel(reason = undefined) { return ownLater(this, ReadableStreamBYOBReader, r => { if (!r.stream) throw new TypeError('This reader was released'); return rsCancel(r.stream, reason); }); }
  read(v, o = undefined) {
    return ownLater(this, ReadableStreamBYOBReader, r => {
      if (!ArrayBuffer.isView(v)) throw new TypeError('The view is not an ArrayBufferView'); let { min } = dictionary(o, 'options'); min = min === undefined ? 1 : Math.trunc(+min);
      if (!v.byteLength || !v.buffer.byteLength) throw new TypeError('This read request needs room for something'); if (v.buffer.detached) throw new TypeError('The buffer has been detached');
      if (!(min > 0)) throw new TypeError('min must be greater than 0'); if (min > (v instanceof DataView ? v.byteLength : v.length)) throw new RangeError('min is larger than the view');
      if (!r.stream) throw new TypeError('This reader was released');
      const l = sLater(), s = r.stream, q = { chunk: value => l.ok({ value, done: false }), close: (value = undefined) => l.ok({ value, done: true }), error: l.no };
      s.disturbed = true; if (s.state === 'errored') q.error(s.error); else s.controller.wantedInto(v, min, q); return l.promise;
    });
  }
  releaseLock() { const r = own(this, ReadableStreamBYOBReader); if (r.stream) letGo(r); }
}
const readable = (start, pull = () => {}, cancel = () => {}, high = 1, size = () => 1) => { const o = Object.create(ReadableStream.prototype), s = { is: ReadableStream, state: 'readable' }; hidden(o, R, s); setupDefault(s, start, pull, cancel, high, size); return o; };
const readableBytes = (start, pull = () => {}, cancel = () => {}, high = 0) => { const o = Object.create(ReadableStream.prototype), s = { is: ReadableStream, state: 'readable' }; hidden(o, R, s); setupBytes(s, start, pull, cancel, high); return o; };
const tee = (s, apart) => {
  const r = newReader(s, {}, ReadableStreamDefaultReader), gone = [false, false], reasons = [], all = sLater(); let busy = false, again = false;
  const make = s.controller.is === ReadableByteStreamController ? readableBytes : readable;
  const pull = () => {
    if (busy) { again = true; return; } busy = true;
    readFrom(r, {
      chunk: v => queueMicrotask(() => {
        again = false; let w = v; if (apart || make === readableBytes) try { if (!gone[0] && !gone[1]) w = apart ? structuredClone(v) : v.slice(); } catch (e) { out.forEach(o => o[R].controller.fail(e)); all.ok(rsCancel(s, e)); return; }
        if (!gone[0]) out[0][R].controller.enqueue(v); if (!gone[1]) out[1][R].controller.enqueue(w); busy = false; if (again) pull();
      }),
      close: () => { busy = false; out.forEach((o, i) => { if (!gone[i]) o[R].controller.close(); }); if (!gone[0] || !gone[1]) all.ok(); },
      error: () => { busy = false; },
    });
  };
  const cancel = i => reason => { gone[i] = true; reasons[i] = reason; if (gone[1 - i]) all.ok(rsCancel(s, reasons)); return all.promise; };
  const out = [0, 1].map(i => make(undefined, pull, cancel(i)));
  r.closed.promise.then(undefined, e => { out.forEach(o => o[R].controller.fail(e)); if (!gone[0] || !gone[1]) all.ok(); });
  return out;
};
const pipe = (s, d, o) => {
  const { preventClose, preventAbort, preventCancel, signal } = o, r = newReader(s, {}, ReadableStreamDefaultReader), w = newWriter(d, {}), done = sLater(); let over = false, current = Promise.resolve();
  s.disturbed = true;
  const finish = (failed, e) => { releaseWriter(w); letGo(r); if (signal) signal.removeEventListener('abort', stopped); failed ? done.no(e) : done.ok(); };
  const written = () => { const old = current; return current.then(() => old === current ? undefined : written()); };
  const shut = (action, failed, e) => {
    if (over) return; over = true;
    const go = () => action ? action().then(() => finish(failed, e), x => finish(true, x)) : finish(failed, e);
    if (d.state === 'writable' && !wsClosing(d)) written().then(go); else go();
  };
  const stopped = () => {
    const e = signal.reason, all = []; if (!preventAbort) all.push(() => d.state === 'writable' ? wsAbort(d, e) : Promise.resolve()); if (!preventCancel) all.push(() => s.state === 'readable' ? rsCancel(s, e) : Promise.resolve());
    shut(() => Promise.all(all.map(f => f())), true, e);
  };
  if (signal) { if (signal.aborted) { stopped(); return done.promise; } signal.addEventListener('abort', stopped); }
  const errored = (x, p, f) => { if (x.state === 'errored') f(x.error); else p.then(undefined, f); }, closed = (x, p, f) => { if (x.state === 'closed') f(); else p.then(f, () => {}); };
  errored(s, r.closed.promise, e => preventAbort ? shut(null, true, e) : shut(() => wsAbort(d, e), true, e));
  errored(d, w.closed.promise, e => preventCancel ? shut(null, true, e) : shut(() => rsCancel(s, e), true, e));
  closed(s, r.closed.promise, () => preventClose ? shut() : shut(() => wsClosing(d) || d.state === 'closed' ? Promise.resolve() : d.state === 'errored' ? Promise.reject(d.error) : wsClose(d)));
  if (wsClosing(d) || d.state === 'closed') { const e = new TypeError('The destination is closed or closing'); preventCancel ? shut(null, true, e) : shut(() => rsCancel(s, e), true, e); }
  const step = () => {
    if (over) return;
    w.ready.promise.then(() => { if (over) return; readFrom(r, { chunk: v => { current = Promise.resolve().then(() => sWriteTo(w, v)).then(undefined, () => {}); queueMicrotask(step); }, close: () => {}, error: () => {} }); }, () => {});
  };
  step();
  return done.promise;
};
class ReadableStream {
  constructor(source = undefined, strategy) {
    if (source === null) throw new TypeError('underlyingSource must be an object'); source = dictionary(source, 'underlyingSource');
    const s = { is: ReadableStream, state: 'readable', reader: undefined, error: undefined, disturbed: false }; hidden(this, R, s);
    const { highWaterMark, size } = dictionary(strategy, 'strategy'); let auto = source.autoAllocateChunkSize; const cancel = method(source, 'cancel') || (() => {}), pull = method(source, 'pull') || (() => {}), start = method(source, 'start'); let { type } = source; if (type !== undefined && (type = String(type)) !== 'bytes') throw new TypeError(`Invalid type: ${type}`);
    if (type) {
      if (size !== undefined) throw new RangeError('The strategy for a byte stream cannot have a size function'); const high = highWater(highWaterMark, 0); if (auto !== undefined) { auto = Math.trunc(+auto); if (!(auto > 0)) throw new TypeError('autoAllocateChunkSize must be greater than 0'); }
      setupBytes(s, start, () => pull(s.controller.face), cancel, high, auto);
    } else { const f = sizing(size); setupDefault(s, start, () => pull(s.controller.face), cancel, highWater(highWaterMark, 1), f); }
  }
  static from(all) {
    if (Object(all) !== all) throw new TypeError('The value is not iterable'); let f = all[Symbol.asyncIterator], sync = false; if (f === undefined || f === null) { f = all[Symbol.iterator]; sync = true; }
    if (typeof f !== 'function') throw new TypeError('The value is not iterable'); const i = Reflect.apply(f, all, []); if (Object(i) !== i) throw new TypeError('The iterator is not an object'); const { next } = i;
    const o = readable(undefined, () => promised(() => Reflect.apply(next, i, [])).then(r => { if (Object(r) !== r) throw new TypeError('The result of next() is not an object'); if (r.done) o[R].controller.close(); else { const v = r.value; return sync ? new Promise(ok => ok(v)).then(v => o[R].controller.enqueue(v)) : o[R].controller.enqueue(v); } }),
      reason => { const g = i.return; if (g === undefined || g === null) return; if (typeof g !== 'function') throw new TypeError('return is not a function'); return promised(() => Reflect.apply(g, i, [reason])).then(r => { if (Object(r) !== r) throw new TypeError('The result of return() is not an object'); }); }, 0);
    return o;
  }
  get locked() { return own(this, ReadableStream).reader !== undefined; }
  cancel(reason = undefined) { return ownLater(this, ReadableStream, s => { if (s.reader) throw new TypeError('Cannot cancel a locked stream'); return rsCancel(s, reason); }); }
  getReader(o = undefined) { own(this, ReadableStream); let { mode } = dictionary(o, 'options'); if (mode === undefined) return new ReadableStreamDefaultReader(this); if ((mode = String(mode)) !== 'byob') throw new TypeError(`Invalid mode: ${mode}`); return new ReadableStreamBYOBReader(this); }
  pipeThrough(t, o = undefined) {
    const s = own(this, ReadableStream); if (Object(t) !== t) throw new TypeError('The transform must be an object'); const to = t.readable; own(to, ReadableStream); const d = own(t.writable, WritableStream), p = pipeOptions(o);
    if (s.reader) throw new TypeError('Cannot pipe a locked stream'); if (d.writer) throw new TypeError('Cannot pipe to a locked stream'); quiet(pipe(s, d, p)); return to;
  }
  pipeTo(to, o = undefined) { return ownLater(this, ReadableStream, s => { const d = own(to, WritableStream), p = pipeOptions(o); if (s.reader) throw new TypeError('Cannot pipe a locked stream'); if (d.writer) throw new TypeError('Cannot pipe to a locked stream'); return pipe(s, d, p); }); }
  tee() { return tee(own(this, ReadableStream), false); }
  values(o = undefined) {
    const s = own(this, ReadableStream), { preventCancel } = dictionary(o, 'options'), r = newReader(s, {}, ReadableStreamDefaultReader), i = Object.create(IteratorOfStream); let last = null, over = false;
    const next = () => { if (over) return Promise.resolve({ value: undefined, done: true }); const l = sLater(); readFrom(r, { chunk: v => queueMicrotask(() => l.ok({ value: v, done: false })), close: () => { over = true; letGo(r); l.ok({ value: undefined, done: true }); }, error: e => { over = true; letGo(r); l.no(e); } }); return l.promise; };
    const end = value => { if (over) return Promise.resolve({ value, done: true }); over = true; let p; if (!preventCancel) { p = rsCancel(s, value); letGo(r); } else { letGo(r); p = Promise.resolve(); } return p.then(() => ({ value, done: true })); };
    hidden(i, R, { next: () => last = last ? last.then(next, next) : next(), end: v => last = last ? last.then(() => end(v), () => end(v)) : end(v) }); return i;
  }
}
hidden(ReadableStream.prototype, Symbol.asyncIterator, ReadableStream.prototype.values);
const IteratorOfStream = Object.create(Object.getPrototypeOf(Object.getPrototypeOf(async function* () {}.prototype)), Object.getOwnPropertyDescriptors({ next() { return Object(this) === this && this[R] ? this[R].next() : Promise.reject(new TypeError('Illegal invocation')); }, return(v) { return Object(this) === this && this[R] ? this[R].end(v) : Promise.reject(new TypeError('Illegal invocation')); } }));
const pipeOptions = o => { o = dictionary(o, 'options'); const p = { preventAbort: !!o.preventAbort, preventCancel: !!o.preventCancel, preventClose: !!o.preventClose, signal: o.signal }; if (p.signal !== undefined && !(Object(p.signal) === p.signal && p.signal instanceof AbortSignal && Object.hasOwn(p.signal, 'aborted'))) throw new TypeError("member signal is not of type AbortSignal."); return p; };

const CLOSE = $.shared('close');
const wsClosing = s => !!(s.closing || s.closes);
const wsAbort = (s, reason) => {
  if (s.state === 'closed' || s.state === 'errored') return Promise.resolve(); abort(s.controller.signal, reason); if (s.state === 'closed' || s.state === 'errored') return Promise.resolve();
  if (s.aborting) return s.aborting.promise; const was = s.state === 'erroring', l = sLater(); if (was) reason = undefined; Object.assign(l, { was, reason }); s.aborting = l; if (!was) failing(s, reason); return l.promise;
};
const wsClose = s => {
  if (s.state === 'closed' || s.state === 'errored') return Promise.reject(new TypeError(`Cannot close a ${s.state} stream`)); if (wsClosing(s)) return Promise.reject(new TypeError('Cannot close an already-closing stream'));
  const l = s.closing = sLater(); if (s.writer && s.pressed && s.state === 'writable') s.writer.ready.ok(); put(s.controller.queue, CLOSE, 0); s.controller.next(); return l.promise;
};
const failing = (s, e) => { s.state = 'erroring'; s.error = e; if (s.writer) notReady(s.writer, e); if (!s.writes && !s.closes && s.controller.started) failed(s); };
const failed = s => {
  s.state = 'errored'; sEmptied(s.controller.queue); for (const l of s.waiting.splice(0)) l.no(s.error); const a = s.aborting; s.aborting = undefined;
  if (!a) return lost(s); if (a.was) { a.no(s.error); return lost(s); }
  const f = s.controller.abort; cleared(s.controller); promised(() => f(a.reason)).then(() => { a.ok(); lost(s); }, e => { a.no(e); lost(s); });
};
const lost = s => { if (s.closing) { s.closing.no(s.error); s.closing = undefined; } if (s.writer) { s.writer.closed.no(s.error); quiet(s.writer.closed.promise); } };
const refusedBy = (s, e) => { if (s.state === 'writable') failing(s, e); else failed(s); };
const cleared = c => { c.write = c.close = c.abort = c.size = undefined; };
const pressed = (s, on) => { if (s.writer && on !== s.pressed) { if (on) s.writer.ready = sLater(); else s.writer.ready.ok(); } s.pressed = on; };
const notReady = (w, e) => { if (w.ready.open) { w.ready.no(e); quiet(w.ready.promise); } else w.ready = refused(e); };
const notClosed = (w, e) => { if (w.closed.open) { w.closed.no(e); quiet(w.closed.promise); } else w.closed = refused(e); };
const newWriter = (s, o) => {
  if (s.writer) throw new TypeError('The stream is locked to another writer'); const w = { is: WritableStreamDefaultWriter, stream: s }; hidden(o, R, w); s.writer = w;
  if (s.state === 'writable') { w.ready = !wsClosing(s) && s.pressed ? sLater() : sSettled(); w.closed = sLater(); } else if (s.state === 'erroring') { w.ready = refused(s.error); w.closed = sLater(); } else if (s.state === 'closed') { w.ready = sSettled(); w.closed = sSettled(); } else { w.ready = refused(s.error); w.closed = refused(s.error); }
  return w;
};
const releaseWriter = w => { const e = new TypeError('The writer was released'); notReady(w, e); notClosed(w, e); w.stream.writer = undefined; w.stream = undefined; };
const sWriteTo = (w, v) => {
  const s = w.stream, c = s.controller; let size = 1; if (c.size) try { size = c.size(v); } catch (e) { if (s.state === 'writable') { cleared(c); failing(s, e); } }
  if (s !== w.stream) return Promise.reject(new TypeError('The writer was released')); if (s.state === 'errored') return Promise.reject(s.error); if (wsClosing(s) || s.state === 'closed') return Promise.reject(new TypeError('The stream is closing or closed')); if (s.state === 'erroring') return Promise.reject(s.error);
  const l = sLater(); s.waiting.push(l);
  try { put(c.queue, v, size); } catch (e) { if (s.state === 'writable') { cleared(c); failing(s, e); } return l.promise; }
  if (!wsClosing(s) && s.state === 'writable') pressed(s, c.room() <= 0); c.next(); return l.promise;
};
const setupWritable = (s, start, write, close, stop, high, size) => {
  Object.assign(s, { state: 'writable', error: undefined, writer: undefined, writes: undefined, closing: undefined, closes: undefined, aborting: undefined, waiting: [], pressed: false });
  const c = { is: WritableStreamDefaultController, stream: s, queue: { items: [], total: 0 }, signal: new AbortSignal(S), started: false, write, close, abort: stop, high, size }; s.controller = c;
  c.room = () => c.high - c.queue.total;
  c.next = () => {
    if (!c.started || s.writes || s.closes && s.state !== 'erroring') return; if (s.state === 'erroring') { if (!s.closes) failed(s); return; } if (!c.queue.items.length) return; const { v } = c.queue.items[0];
    if (v === CLOSE) {
      s.closes = s.closing; s.closing = undefined; take(c.queue); const f = c.close; cleared(c);
      promised(f).then(() => { s.closes.ok(); s.closes = undefined; if (s.state === 'erroring') { s.error = undefined; if (s.aborting) { s.aborting.ok(); s.aborting = undefined; } } s.state = 'closed'; if (s.writer) s.writer.closed.ok(); },
        e => { s.closes.no(e); s.closes = undefined; if (s.aborting) { s.aborting.no(e); s.aborting = undefined; } refusedBy(s, e); });
    } else {
      s.writes = s.waiting.shift(); const f = c.write;
      promised(() => f(v)).then(() => { s.writes.ok(); s.writes = undefined; const { state } = s; take(c.queue); if (!wsClosing(s) && state === 'writable') pressed(s, c.room() <= 0); c.next(); },
        e => { if (s.state === 'writable') cleared(c); s.writes.no(e); s.writes = undefined; refusedBy(s, e); });
    }
  };
  c.face = inner(WritableStreamDefaultController, c); pressed(s, c.room() <= 0);
  sBegin(c, start && (() => start(c.face)), s, e => refusedBy(s, e));
};
class WritableStreamDefaultController {
  constructor() { illegal(); }
  get signal() { return own(this, WritableStreamDefaultController).signal; }
  error(e = undefined) { const c = own(this, WritableStreamDefaultController); if (c.stream.state === 'writable') { cleared(c); failing(c.stream, e); } }
}
class WritableStreamDefaultWriter {
  constructor(s) { newWriter(own(s, WritableStream), this); }
  get closed() { return ownLater(this, WritableStreamDefaultWriter, w => w.closed.promise); }
  get ready() { return ownLater(this, WritableStreamDefaultWriter, w => w.ready.promise); }
  get desiredSize() { const w = own(this, WritableStreamDefaultWriter), s = w.stream; if (!s) throw new TypeError('This writer was released'); return s.state === 'errored' || s.state === 'erroring' ? null : s.state === 'closed' ? 0 : s.controller.room(); }
  abort(reason = undefined) { return ownLater(this, WritableStreamDefaultWriter, w => { if (!w.stream) throw new TypeError('This writer was released'); return wsAbort(w.stream, reason); }); }
  close() { return ownLater(this, WritableStreamDefaultWriter, w => { if (!w.stream) throw new TypeError('This writer was released'); if (wsClosing(w.stream)) throw new TypeError('Cannot close an already-closing stream'); return wsClose(w.stream); }); }
  write(v = undefined) { return ownLater(this, WritableStreamDefaultWriter, w => { if (!w.stream) throw new TypeError('This writer was released'); return sWriteTo(w, v); }); }
  releaseLock() { const w = own(this, WritableStreamDefaultWriter); if (w.stream) releaseWriter(w); }
}
class WritableStream {
  constructor(sink = undefined, strategy) {
    if (sink === null) throw new TypeError('underlyingSink must be an object'); sink = dictionary(sink, 'underlyingSink'); const s = { is: WritableStream }; hidden(this, R, s);
    const { highWaterMark, size } = dictionary(strategy, 'strategy'), stop = method(sink, 'abort') || (() => {}), close = method(sink, 'close') || (() => {}), start = method(sink, 'start'), { type } = sink, write = method(sink, 'write') || (() => {}); if (type !== undefined) throw new RangeError('Invalid type is specified');
    const f = sizing(size); setupWritable(s, start, v => write(v, s.controller.face), close, stop, highWater(highWaterMark, 1), f);
  }
  get locked() { return own(this, WritableStream).writer !== undefined; }
  abort(reason = undefined) { return ownLater(this, WritableStream, s => { if (s.writer) throw new TypeError('Cannot abort a locked stream'); return wsAbort(s, reason); }); }
  close() { return ownLater(this, WritableStream, s => { if (s.writer) throw new TypeError('Cannot close a locked stream'); if (wsClosing(s)) throw new TypeError('Cannot close an already-closing stream'); return wsClose(s); }); }
  getWriter() { return new WritableStreamDefaultWriter(this); }
}

const makeTransform = (o, start, transform, flush, cancel, highIn = 1, sizeIn = () => 1, highOut = 0, sizeOut = () => 1) => {
  const t = { is: TransformStream }, c = { is: TransformStreamDefaultController, t, transform, flush, cancel }, begun = sLater(), w = { is: WritableStream }, r = { is: ReadableStream, state: 'readable' }; let ending = null;
  hidden(o, R, t); t.controller = c; c.face = inner(TransformStreamDefaultController, c); t.readable = Object.create(ReadableStream.prototype); hidden(t.readable, R, r); t.writable = Object.create(WritableStream.prototype); hidden(t.writable, R, w); t.change = undefined; t.pressed = undefined;
  const press = on => { if (t.change) t.change.ok(); t.change = sLater(); t.pressed = on; }, clear = () => { c.transform = c.flush = c.cancel = undefined; };
  t.unblock = () => { if (t.pressed) press(false); }; t.broken = e => { clear(); if (w.state === 'writable') { cleared(w.controller); failing(w, e); } t.unblock(); }; t.fail = e => { r.controller.fail(e); t.broken(e); };
  c.enqueue = v => { const q = r.controller; if (!q.open()) throw new TypeError('Readable side is not in a state that permits enqueue'); try { q.enqueue(v); } catch (e) { t.broken(e); throw r.error; } const full = !(q.room() > 0) && !(rsHas(r, ReadableStreamDefaultReader) && r.reader.requests.length); if (full !== t.pressed) press(true); };
  c.terminate = () => { r.controller.close(); t.broken(new TypeError('The transform stream has been terminated')); };
  const run = v => { const f = c.transform; return promised(() => f(v, c.face)).then(undefined, e => { t.fail(e); throw e; }); };
  setupWritable(w, () => begun.promise, v => t.pressed ? t.change.promise.then(() => { if (w.state === 'erroring') throw w.error; return run(v); }) : run(v),
    () => { if (ending) return ending.promise; ending = sLater(); const f = c.flush; clear(); promised(() => f(c.face)).then(() => { if (r.state === 'errored') ending.no(r.error); else { r.controller.close(); ending.ok(); } }, e => { r.controller.fail(e); ending.no(e); }); return ending.promise; },
    reason => { if (ending) return ending.promise; ending = sLater(); const f = c.cancel; clear(); promised(() => f(reason)).then(() => { if (r.state === 'errored') ending.no(r.error); else { r.controller.fail(reason); ending.ok(); } }, e => { r.controller.fail(e); ending.no(e); }); return ending.promise; }, highIn, sizeIn);
  setupDefault(r, () => begun.promise, () => { press(false); return t.change.promise; },
    reason => { if (ending) return ending.promise; ending = sLater(); const f = c.cancel; clear(); promised(() => f(reason)).then(() => { if (w.state === 'errored') ending.no(w.error); else { if (w.state === 'writable') { cleared(w.controller); failing(w, reason); } t.unblock(); ending.ok(); } }, e => { if (w.state === 'writable') { cleared(w.controller); failing(w, e); } t.unblock(); ending.no(e); }); return ending.promise; }, highOut, sizeOut);
  press(true); begun.ok(start ? start(c.face) : undefined); return t;
};
class TransformStreamDefaultController {
  constructor() { illegal(); }
  get desiredSize() { return own(this, TransformStreamDefaultController).t.readable[R].controller.room(); }
  enqueue(v = undefined) { own(this, TransformStreamDefaultController).enqueue(v); }
  error(e = undefined) { own(this, TransformStreamDefaultController).t.fail(e); }
  terminate() { own(this, TransformStreamDefaultController).terminate(); }
}
class TransformStream {
  constructor(o = undefined, into, out) {
    if (o === null) throw new TypeError('transformer must be an object'); o = dictionary(o, 'transformer'); into = dictionary(into, 'writableStrategy'); out = dictionary(out, 'readableStrategy');
    const cancel = method(o, 'cancel') || (() => {}), flush = method(o, 'flush') || (() => {}); if (o.readableType !== undefined) throw new RangeError('Invalid readableType'); const start = method(o, 'start'), transform = method(o, 'transform') || ((v, c) => { c.enqueue(v); }); if (o.writableType !== undefined) throw new RangeError('Invalid writableType');
    const outHigh = highWater(out.highWaterMark, 0), outSize = sizing(out.size), inHigh = highWater(into.highWaterMark, 1), inSize = sizing(into.size); makeTransform(this, start, transform, flush, cancel, inHigh, inSize, outHigh, outSize);
  }
  get readable() { return own(this, TransformStream).readable; }
  get writable() { return own(this, TransformStream).writable; }
}
// Classes that are a transform inside, but do not inherit from it.
const filterClass = (name, make, more) => {
  const C = { [name]: class { #t = {}; constructor(...a) { const [transform, flush, facts] = make(...a); makeTransform(this.#t, undefined, transform, flush, () => {}); if (facts) hidden(this, S, facts); } get readable() { return this.#t[R].readable; } get writable() { return this.#t[R].writable; } } }[name];
  return C;
};
const chunkBytes = v => { const b = view(v); if (!b) throw new TypeError('The chunk is not of type BufferSource'); return b; };
const TextDecoderStream = filterClass('TextDecoderStream', (label = 'utf-8', o = {}) => { const d = new TextDecoder(label, o), tell = (s, c) => { if (s) c.enqueue(s); }; return [(v, c) => tell(d.decode(chunkBytes(v), { stream: true }), c), c => tell(d.decode(), c), { encoding: d.encoding, fatal: d.fatal, ignoreBOM: d.ignoreBOM }]; });
fields(TextDecoderStream, 'encoding fatal ignoreBOM');
const TextEncoderStream = filterClass('TextEncoderStream', () => {
  let half = ''; const e = new TextEncoder();
  return [(v, c) => { v = half + `${v}`; half = ''; const last = v.charCodeAt(v.length - 1); if (last >= 0xD800 && last < 0xDC00) { half = v.slice(-1); v = v.slice(0, -1); } if (v) c.enqueue(e.encode(v)); }, c => { if (half) c.enqueue(e.encode(half)); }, { encoding: 'utf-8' }];
});
fields(TextEncoderStream, 'encoding');
const packing = (name, how) => filterClass(name, format => {
  format = String(format); if (!['gzip', 'deflate', 'deflate-raw'].includes(format)) throw new TypeError(`Unsupported compression format: '${format}'`); const id = $.packer(how, format), tell = (b, c) => { if (Array.isArray(b)) { tell(b[0], c); throw new TypeError(b[1]); } if (typeof b === 'string') throw new TypeError(b); if (b.byteLength) c.enqueue(new Uint8Array(b)); };
  return [(v, c) => tell($.squeeze(id, chunkBytes(v)), c), c => tell($.squeezed(id), c)];
});
const CompressionStream = packing('CompressionStream', true), DecompressionStream = packing('DecompressionStream', false);
const streamOf = bytes => readableBytes(c => { if (bytes.length) c.enqueue(bytes.slice()); c.close(); });
expose(TextEncoder, TextDecoder, Blob, File, FileReader, ReadableStream, ReadableStreamDefaultReader, ReadableStreamBYOBReader, ReadableStreamDefaultController, ReadableByteStreamController, ReadableStreamBYOBRequest, WritableStream, WritableStreamDefaultWriter, WritableStreamDefaultController, TransformStream, TransformStreamDefaultController, ByteLengthQueuingStrategy, CountQueuingStrategy, TextDecoderStream, TextEncoderStream, CompressionStream, DecompressionStream);
[ReadableStream, ReadableStreamDefaultReader, ReadableStreamBYOBReader, ReadableStreamDefaultController, ReadableByteStreamController, ReadableStreamBYOBRequest, WritableStream, WritableStreamDefaultWriter, WritableStreamDefaultController, TransformStream, TransformStreamDefaultController, ByteLengthQueuingStrategy, CountQueuingStrategy, TextDecoderStream, TextEncoderStream, CompressionStream, DecompressionStream].forEach(c => tagged(c));
tagged(Blob); tagged(File);

class FormData {
  #l = [];
  constructor(form = undefined, by) {
    if (!form) return;
    const others = $.ownValues ? $.ownValues(form) : [], until = e => { while (others.length && (!e || others[0][0].compareDocumentPosition(e) & 4)) for (const [k, v] of others.shift()[1]) this.append(k, v); };
    for (const e of form.elements) {
      if (others.length) until(e);
      const n = e.getAttribute('name');
      if (!n || e.disabled || e.closest('fieldset[disabled]') || /^(submit|button|reset|image)$/.test(e.type) && e !== by) continue;
      if (e.type === 'checkbox' || e.type === 'radio') { if (e.checked) this.append(n, e.value); }
      else if (e.type === 'select-multiple') { for (const o of e.selectedOptions) this.append(n, o.value); }
      else if (e.type === 'file') { if (!e.files.length) this.append(n, new File([], '', { type: 'application/octet-stream' })); for (const f of e.files) this.append(n, f); }
      else if (e.type === 'select-one' ? e.selectedIndex >= 0 : e.type !== 'fieldset' && e.type !== 'output') this.append(n, e.value);
    }
    until();
  }
static #value(v, name, given) { if (!(v instanceof Blob)) { if (given) throw new TypeError("parameter 2 is not of type 'Blob'."); return wholeText(v); } return v instanceof File && !given ? v : new File([v], given ? wholeText(name) : 'blob', { type: v.type, lastModified: v.lastModified }); }
  append(k, v, name = undefined) { need(arguments, 2); this.#l.push([wholeText(k), FormData.#value(v, name, arguments.length > 2)]); }
set(k, v, name = undefined) { need(arguments, 2); k = wholeText(k); const x = [k, FormData.#value(v, name, arguments.length > 2)], i = this.#l.findIndex(p => p[0] === k); if (i < 0) this.#l.push(x); else { this.#l[i] = x; this.#l = this.#l.filter((p, j) => j <= i || p[0] !== k); } }
  delete(k) { this.#l = this.#l.filter(p => p[0] !== String(k)); }
  get(k) { const p = this.#l.find(p => p[0] === String(k)); return p ? p[1] : null; }
  getAll(k) { return this.#l.filter(p => p[0] === String(k)).map(p => p[1]); }
  has(k) { return this.#l.some(p => p[0] === String(k)); }
  forEach(f, that = undefined) { for (const [k, v] of this.#l) f.call(that, v, k, this); }
  keys() { return this.#l.map(p => p[0]).values(); } values() { return this.#l.map(p => p[1]).values(); } entries() { return this.#l.map(p => [...p]).values(); }
  [Symbol.iterator]() { return this.entries(); }
}
expose(FormData);
tagged(FormData);

// ---- Requests ----


// ---- Requests and answers ----
const httpToken = /^[!#$%&'*+\-.^_`|~\da-zA-Z]+$/;
const byteText = v => { v = `${v}`; if (/[^\0-\xFF]/.test(v)) throw new TypeError('Cannot convert the string to a ByteString because it contains a character greater than 255.'); return v; };
const headerName = n => { n = byteText(n); if (!httpToken.test(n)) throw new TypeError(`Invalid name: ${n}`); return n.toLowerCase(); };
const trimmed = v => v.replace(/^[\t\n\r ]+|[\t\n\r ]+$/g, '');
const headerValue = v => { v = trimmed(byteText(v)); if (/[\0\r\n]/.test(v)) throw new TypeError(`Invalid value: ${v}`); return v; };
const FORBIDDEN = new Set('accept-charset accept-encoding access-control-request-headers access-control-request-method access-control-request-private-network connection content-length cookie cookie2 date dnt expect host keep-alive origin referer set-cookie te trailer transfer-encoding upgrade via'.split(' '));
const isForbidden = (k, v) => FORBIDDEN.has(k) || k.startsWith('proxy-') || k.startsWith('sec-') || /^x-(http-method|http-method-override|method-override)$/.test(k) && v.split(',').some(m => /^(connect|trace|track)$/i.test(m.trim()));
const essence = v => v.split(';')[0].trim().toLowerCase();
const SAFE = {
  accept: v => !/[\0-\x08\x10-\x1F"():<>?@[\\\]{}\x7F]/.test(v), 'accept-language': v => /^[\dA-Za-z *,\-.;=]*$/.test(v), 'content-language': v => /^[\dA-Za-z *,\-.;=]*$/.test(v),
  'content-type': v => SAFE.accept(v) && ['application/x-www-form-urlencoded', 'multipart/form-data', 'text/plain'].includes(essence(v)),
};
const isSafe = (k, v) => Object.hasOwn(SAFE, k) && v.length <= 128 && SAFE[k](v);
const GUARD = $.shared('guard');
class Headers {
  #l = [];
  constructor(init = undefined) { hidden(this, GUARD, 'none'); if (init !== undefined) Headers.fill(this, init); }
  static fill(h, init) {
    if (Object(init) !== init) throw new TypeError("Failed to construct 'Headers': The provided value is not of type '(record<ByteString, ByteString> or sequence<sequence<ByteString>>)'.");
    const it = init[Symbol.iterator];
    if (it !== undefined && it !== null) {
      if (typeof it !== 'function') throw new TypeError('The object is not iterable'); const all = [];
      for (const p of { [Symbol.iterator]: () => Reflect.apply(it, init, []) }) { if (Object(p) !== p) throw new TypeError('The provided value cannot be converted to a sequence'); const q = [...p]; if (q.length !== 2) throw new TypeError('Invalid value'); all.push([byteText(q[0]), byteText(q[1])]); }
      for (const [k, v] of all) h.append(k, v); return;
    }
    const all = new Map(); for (const k of Reflect.ownKeys(init)) { const d = Reflect.getOwnPropertyDescriptor(init, k); if (d && d.enumerable) all.set(byteText(typeof k === 'symbol' ? (() => { throw new TypeError('Cannot convert a Symbol value to a string'); })() : k), byteText(init[k])); }
    for (const [k, v] of all) h.append(k, v);
  }
  static all(h) {
    const m = new Map(), out = []; for (const [k, v] of h.#l) if (k === 'set-cookie') m.set(k, m.has(k) ? [...m.get(k), v] : [v]); else m.set(k, m.has(k) ? `${m.get(k)}, ${v}` : v);
    for (const k of [...m.keys()].sort()) { const v = m.get(k); if (Array.isArray(v)) for (const x of v) out.push([k, x]); else out.push([k, v]); } return out;
  }
  static raw(h) { return h.#l; }
  #may(k, v = '') { const g = this[GUARD]; if (g === 'immutable') throw new TypeError('Headers are immutable'); return !((g === 'request' || g === 'request-no-cors') && isForbidden(k, v) || g === 'response' && (k === 'set-cookie' || k === 'set-cookie2')); }
  append(k, v) {
    need(arguments, 2); k = headerName(k); v = headerValue(v); if (!this.#may(k, v)) return;
    if (this[GUARD] === 'request-no-cors') { const old = this.get(k); if (!isSafe(k, old === null ? v : `${old}, ${v}`)) return; this.#l = this.#l.filter(p => p[0] !== 'range'); }
    this.#l.push([k, v]);
  }
  delete(k) { need(arguments, 1); k = headerName(k); if (!this.#may(k) || this[GUARD] === 'request-no-cors' && !Object.hasOwn(SAFE, k) && k !== 'range') return; this.#l = this.#l.filter(p => p[0] !== k); if (this[GUARD] === 'request-no-cors') this.#l = this.#l.filter(p => p[0] !== 'range'); }
  get(k) { need(arguments, 1); k = headerName(k); const l = this.#l.filter(p => p[0] === k); return l.length ? l.map(p => p[1]).join(', ') : null; }
  has(k) { need(arguments, 1); k = headerName(k); return this.#l.some(p => p[0] === k); }
  set(k, v) {
    need(arguments, 2); k = headerName(k); v = headerValue(v); if (!this.#may(k, v) || this[GUARD] === 'request-no-cors' && !isSafe(k, v)) return;
    const i = this.#l.findIndex(p => p[0] === k); if (i < 0) this.#l.push([k, v]); else { this.#l[i] = [k, v]; this.#l = this.#l.filter((p, j) => j <= i || p[0] !== k); }
    if (this[GUARD] === 'request-no-cors') this.#l = this.#l.filter(p => p[0] !== 'range');
  }
  getSetCookie() { return this.#l.filter(p => p[0] === 'set-cookie').map(p => p[1]); }
  forEach(f, that = undefined) { need(arguments, 1); if (typeof f !== 'function') throw new TypeError("parameter 1 is not of type 'Function'."); for (let i = 0, l; i < (l = Headers.all(this)).length; i++) f.call(that, l[i][1], l[i][0], this); }
  keys() { return walk(this, p => p[0]); } values() { return walk(this, p => p[1]); } entries() { return walk(this, p => p); }
}
hidden(Headers.prototype, Symbol.iterator, Headers.prototype.entries);
const iteratorOf = name => Object.create(Object.getPrototypeOf(Object.getPrototypeOf([][Symbol.iterator]())), { next: { value: function next() { return this[R](); }, writable: true, enumerable: true, configurable: true }, [Symbol.toStringTag]: { value: `${name} Iterator`, configurable: true } });
const HeadersIterator = iteratorOf('Headers'), FormDataIterator = iteratorOf('FormData');
const walk = (h, f) => { let i = 0; const o = Object.create(HeadersIterator); hidden(o, R, () => { const l = Headers.all(h); return i < l.length ? { value: f(l[i++]), done: false } : { value: undefined, done: true }; }); return o; };

const wholeText = b => { b = `${b}`; return b.isWellFormed() ? b : b.toWellFormed(); };
// What to send for a value given as body, and its type.
const pack = b => {
  if (b === undefined || b === null) return [null, null];
  if (b instanceof URLSearchParams) return [new TextEncoder().encode(b.toString()), 'application/x-www-form-urlencoded;charset=UTF-8'];
  if (b instanceof Blob) return [b[S], b.type || null];
  if (b instanceof FormData) {
    const mark = '----fastshark' + Array.from($.random(12), x => x.toString(36)).join(''), lines = s => s.replace(/\r\n|\r|\n/g, '\r\n'), q = s => s.replace(/\n/g, '%0A').replace(/\r/g, '%0D').replace(/"/g, '%22'), parts = [];
    for (const [k, v] of b) v instanceof Blob ? parts.push(`--${mark}\r\nContent-Disposition: form-data; name="${q(lines(k))}"; filename="${q(v.name)}"\r\nContent-Type: ${v.type || 'application/octet-stream'}\r\n\r\n`, v, '\r\n') : parts.push(`--${mark}\r\nContent-Disposition: form-data; name="${q(lines(k))}"\r\n\r\n${lines(v)}\r\n`);
    return [joinBytes([...parts, `--${mark}--\r\n`]), 'multipart/form-data; boundary=' + mark];
  }
  const v = view(b);
  return v ? [v.slice(), null] : [new TextEncoder().encode(wholeText(b)), 'text/plain;charset=UTF-8'];
};
const BODY = $.shared('body'), STREAM = $.shared('stream of the body'), USED = $.shared('used');
// Whoever forgets an answer needs no more of it.
const forgotten = new FinalizationRegistry(id => $.cancel(id));
// The body of an answer while it arrives.
class Arriving {
  id; parts = []; over = false; failed = false; error; waiting = null; greedy = false; owner = {};
  constructor(id) { this.id = id; forgotten.register(this.owner, id); }
  data(b) { if (this.failed) return; this.parts.push(new Uint8Array(b)); if (this.greedy) $.took(this.id, b.byteLength); this.wake(); }
  end() { this.over = true; this.wake(); }
  fail(e) { if (this.over || this.failed) return; this.failed = true; this.error = e; this.parts = []; this.wake(); }
  wake() { const f = this.waiting; if (f && (!this.greedy || this.over || this.failed)) { this.waiting = null; f(); } }
  static async whole(a, owner) {
    a.greedy = true; for (const p of a.parts) $.took(a.id, p.length); if (!a.over && !a.failed) await new Promise(ok => { a.waiting = ok; }); if (a.failed) throw a.error;
    const l = a.parts; a.parts = []; return l.length === 1 ? l[0] : joinBytes(l);
  }
  static open(a) {
    const c = () => o[R].controller;
    const give = () => { if (a.failed) c().fail(a.error); else if (a.parts.length) { const p = a.parts.shift(); $.took(a.id, p.length); c().enqueue(p); } else if (a.over) c().close(); };
    const o = readableBytes(undefined, () => { if (a.failed || a.over || a.parts.length) give(); else return new Promise(ok => { a.waiting = () => { ok(); if (o[R].state === 'readable') give(); }; }); }, () => { a.failed = true; a.parts = []; $.cancel(a.id); });
    const { waiting } = a; if (!waiting) a.waiting = () => { if (a.failed && o[R].state === 'readable') c().fail(a.error); };
    return o;
  }
}
const collect = async o => {
  const r = newReader(o[R], {}, ReadableStreamDefaultReader), all = [];
  for (;;) { const v = await new Promise((ok, no) => readFrom(r, { chunk: ok, close: () => ok(all), error: no })); if (v === all) return joinBytes(all); if (!(v instanceof Uint8Array)) { const e = new TypeError('Received a chunk that is not a Uint8Array'); quiet(rsCancel(o[R], e)); throw e; } all.push(v); }
};
const isTaken = o => o[BODY] instanceof ReadableStream && (o[BODY][R].disturbed || o[BODY][R].reader) || o[USED] || !!(o[STREAM] && (o[STREAM][R].disturbed || o[STREAM][R].reader));
const bodyStream = o => { const b = o[BODY]; if (b === null) return null; if (!o[STREAM]) { o[STREAM] = b instanceof ReadableStream ? b : b instanceof Arriving ? Arriving.open(b) : streamOf(b); if (o[USED]) { const r = newReader(o[STREAM][R], {}, ReadableStreamDefaultReader); quiet(rsCancel(o[STREAM][R])); void r; } } return o[STREAM]; };
const consume = async (o, C, f) => {
  if (!(o instanceof C)) throw new TypeError('Illegal invocation'); if (isTaken(o)) throw new TypeError('body stream already read');
  const b = o[BODY], s = o[STREAM] || b instanceof ReadableStream; if (b === null) return f(new Uint8Array(), o); if (s) bodyStream(o); else o[USED] = true; return f(await (s ? collect(o[STREAM]) : b instanceof Arriving ? Arriving.whole(b, b.owner) : b), o);
};
const mimeOf = o => { const v = o.headers.get('content-type'); if (v === null) return ''; const l = v.split(/,(?=(?:[^"]*"[^"]*")*[^"]*$)/).map(x => x.trim()).filter(x => /^[^\s/;]+\/[^\s/;]+/.test(x)); if (!l.length) return ''; const m = l[l.length - 1], i = m.indexOf(';'); return i < 0 ? m.toLowerCase() : essence(m) + m.slice(i).replace(/;\s*([^=;]+)=/g, (x, n) => `;${n.trim().toLowerCase()}=`); };
const bodyParts = {
  text: b => $.decode(b, 'utf-8', false), json: b => JSON.parse($.decode(b, 'utf-8', false)), arrayBuffer: b => b.byteLength === b.buffer.byteLength ? b.buffer : b.slice().buffer, bytes: b => b.slice(), blob: (b, o) => { const x = new Blob([b]); hidden(x, 'kind', mimeOf(o)); return x; },
  formData: (b, o) => {
    const type = o.headers.get('content-type') || '', m = /^multipart\/form-data\s*;.*boundary=(?:"([^"]+)"|([^;\s]+))/i.exec(type);
    if (m) return partsOf(b, m[1] || m[2]); if (essence(type) !== 'application/x-www-form-urlencoded') throw new TypeError('Could not parse content as FormData.');
    const f = new FormData(); for (const [k, v] of new URLSearchParams($.decode(b, 'utf-8', false))) f.append(k, v); return f;
  },
};
const withBody = C => {
  getters(C.prototype, { body() { return bodyStream(this); }, bodyUsed() { const o = this[STREAM] || this[BODY]; return !!(this[USED] || o instanceof ReadableStream && o[R].disturbed); } });
  for (const k in bodyParts) Object.defineProperty(C.prototype, k, { value: { [k]() { return consume(this, C, bodyParts[k]); } }[k], writable: true, enumerable: true, configurable: true });
  Object.defineProperty(C.prototype, 'textStream', { value: { textStream() { if (isTaken(this)) throw new TypeError('body stream already read'); return (this.body || streamOf(new Uint8Array())).pipeThrough(new TextDecoderStream()); } }.textStream, writable: true, enumerable: true, configurable: true });
};
const noBody = o => { hidden(o, BODY, null); hidden(o, STREAM, null); hidden(o, USED, false); };
// The fields in a body of several parts. Every character stands for a byte.
const partsOf = (b, mark) => {
  const t = $.decode(b, 'latin1', false), f = new FormData(), bad = () => { throw new TypeError('Could not parse content as FormData.'); }, bytes = s => Uint8Array.from(s, c => c.charCodeAt(0)), text = s => $.decode(bytes(s), 'utf-8', false); mark = '--' + mark;
  let at = t.indexOf(mark); if (at < 0) bad();
  for (;;) {
    at += mark.length; if (t.startsWith('--', at)) return f; while (t[at] === ' ' || t[at] === '\t') at++; if (!t.startsWith('\r\n', at)) bad();
    const head = t.indexOf('\r\n\r\n', at), end = t.indexOf('\r\n' + mark, Math.max(at, head)); if (head < 0 || end < 0) bad();
    const h = t.slice(at + 2, head), v = t.slice(head + 4, end), name = /content-disposition:[^\r\n]*[;\s]name="([^"]*)"/i.exec(h), file = /content-disposition:[^\r\n]*filename="([^"]*)"/i.exec(h), kind = /content-type:\s*([^\r\n]*)/i.exec(h); if (!name) bad();
    const plain = s => text(s).replace(/%0A/gi, '\n').replace(/%0D/gi, '\r').replace(/%22/g, '"');
    if (file) f.append(plain(name[1]), new File([bytes(v)], plain(file[1]), { type: kind ? kind[1] : 'text/plain' })); else f.append(plain(name[1]), text(v)); at = end + 2;
  }
};
// Another body with the same content, for a copy.
const twice = o => {
  if (isTaken(o)) throw new TypeError('Body is already used'); const b = o[BODY]; if (b === null || !o[STREAM] && b instanceof Uint8Array) return b;
  const [x, y] = tee(bodyStream(o)[R], true); o[STREAM] = x; o[BODY] = x; return y;
};
const given = b => { if (!(b instanceof ReadableStream)) return pack(b); if (b[R].disturbed || b[R].reader) throw new TypeError('The stream is locked or was read already'); return [b, null]; };
const oneOf = (v, name, all) => { v = `${v}`; if (!all.includes(v)) throw new TypeError(`Failed to read the '${name}' property from 'RequestInit': The provided value '${v}' is not a valid enum value.`); return v; };
const ENUMS = {
  mode: ['navigate', 'same-origin', 'no-cors', 'cors'], credentials: ['omit', 'same-origin', 'include'], cache: ['default', 'no-store', 'reload', 'no-cache', 'force-cache', 'only-if-cached'], redirect: ['follow', 'error', 'manual'],
  referrerPolicy: ['', 'no-referrer', 'no-referrer-when-downgrade', 'same-origin', 'origin', 'strict-origin', 'origin-when-cross-origin', 'strict-origin-when-cross-origin', 'unsafe-url'], duplex: ['half'], priority: ['high', 'low', 'auto'],
};
const FACTS = $.shared('facts');
class Request {
  constructor(input, init = undefined) {
    need(arguments, 1); const o = dictionary(init, 'init'), from = Object(input) === input && input[FACTS] && input instanceof Request ? input : null; noBody(this); let f;
    if (from) f = { ...from[FACTS] }; else {
      const u = $.url(`${input}`, doc.baseURI); if (!u) throw new TypeError(`Failed to parse URL from ${input}`); if (u[3] || u[4]) throw new TypeError(`Request cannot be constructed from a URL that includes credentials: ${input}`);
      f = { url: u[0], method: 'GET', mode: 'cors', credentials: 'same-origin', cache: 'default', redirect: 'follow', referrer: 'about:client', referrerPolicy: '', integrity: '', keepalive: false, duplex: 'half', isReloadNavigation: false, isHistoryNavigation: false, destination: '' };
    }
    if (from && f.mode === 'navigate' && Object.keys(o).length) f.mode = 'same-origin';
    const v = {}; for (const k of ['body', 'cache', 'credentials', 'duplex', 'headers', 'integrity', 'keepalive', 'method', 'mode', 'priority', 'redirect', 'referrer', 'referrerPolicy', 'signal', 'window']) { const x = o[k]; if (x !== undefined) v[k] = Object.hasOwn(ENUMS, k) ? oneOf(x, k, ENUMS[k]) : x; }
    if (v.window !== undefined && v.window !== null) throw new TypeError("Failed to construct 'Request': 'window' can only be null."); if (v.mode === 'navigate') throw new TypeError("Failed to construct 'Request': Cannot construct a Request with a RequestInit whose mode member is set as 'navigate'.");
    if (v.referrer !== undefined) { const r = `${v.referrer}`; if (!r) f.referrer = ''; else { const u = $.url(r, doc.baseURI); if (!u) throw new TypeError(`Failed to construct 'Request': Referrer '${r}' is not a valid URL.`); f.referrer = u[0] === 'about:client' || u[1] !== location.origin ? 'about:client' : u[0]; } }
    for (const k of ['referrerPolicy', 'mode', 'credentials', 'cache', 'redirect']) if (v[k] !== undefined) f[k] = v[k];
    if (f.cache === 'only-if-cached' && f.mode !== 'same-origin') throw new TypeError("Failed to construct 'Request': 'only-if-cached' can be set only with 'same-origin' mode");
    if (v.integrity !== undefined) f.integrity = `${v.integrity}`; if (v.keepalive !== undefined) f.keepalive = !!v.keepalive;
    if (v.method !== undefined) { const m = `${v.method}`; if (!httpToken.test(m)) throw new TypeError(`'${m}' is not a valid HTTP method.`); if (/^(connect|trace|track)$/i.test(m)) throw new TypeError(`'${m}' HTTP method is unsupported.`); f.method = /^(DELETE|GET|HEAD|OPTIONS|POST|PUT)$/i.test(m) ? m.toUpperCase() : m; }
    let after = from ? from.signal : null; if (v.signal !== undefined) { after = v.signal; if (after !== null && !(after instanceof AbortSignal)) throw new TypeError("Failed to read the 'signal' property from 'RequestInit': Failed to convert value to 'AbortSignal'."); }
    hidden(this, FACTS, f); f.signal = after ? AbortSignal.any([after]) : new AbortSignal(S);
    const h = f.headers = new Headers(); h[GUARD] = 'request'; if (f.mode === 'no-cors') { if (!/^(GET|HEAD|POST)$/.test(f.method)) throw new TypeError(`'${f.method}' is unsupported in no-cors mode.`); h[GUARD] = 'request-no-cors'; }
    if (v.headers !== undefined) Headers.fill(h, v.headers); else if (from) for (const [k, x] of Headers.raw(from.headers)) h.append(k, x);
    const old = from ? from[BODY] : null, none = v.body === undefined || v.body === null; if ((!none || old !== null) && /^(GET|HEAD)$/.test(f.method)) throw new TypeError('Request with GET/HEAD method cannot have body.');
    let b = null, type = null; if (!none) { if (v.body instanceof ReadableStream && f.keepalive) throw new TypeError('Keepalive requests cannot have a stream as body.'); [b, type] = given(v.body); if (type && !h.has('content-type')) h.append('content-type', type); }
    if (b instanceof ReadableStream) { if (v.duplex === undefined) throw new TypeError("The `duplex` member must be specified for a request with a streaming body"); if (f.mode !== 'same-origin' && f.mode !== 'cors') throw new TypeError('If request is made from ReadableStream, mode should be "same-origin" or "cors"'); }
    if (none && old !== null && v.body === undefined) { if (isTaken(from)) throw new TypeError('Cannot construct a Request with a Request object that has already been used.'); if (from[STREAM] || old instanceof ReadableStream) b = bodyStream(from).pipeThrough(new TransformStream()); else { b = old; from[USED] = true; } }
    this[BODY] = b;
  }
  clone() { const b = twice(this), r = Object.create(Request.prototype); noBody(r); const f = { ...this[FACTS] }; f.headers = new Headers(Headers.raw(f.headers)); f.headers[GUARD] = this.headers[GUARD]; f.signal = AbortSignal.any([f.signal]); hidden(r, FACTS, f); r[BODY] = b; return r; }
}
getters(Request.prototype, Object.fromEntries(['method', 'url', 'headers', 'destination', 'referrer', 'referrerPolicy', 'mode', 'credentials', 'cache', 'redirect', 'integrity', 'keepalive', 'isReloadNavigation', 'isHistoryNavigation', 'signal', 'duplex'].map(k => [k, { [k]() { return this[FACTS][k]; } }[k]])));
withBody(Request);
const NULL_STATUS = [101, 103, 204, 205, 304];
const newResponse = (f, body, guard) => { const r = Object.create(Response.prototype); noBody(r); r[BODY] = body; f.headers[GUARD] = guard; hidden(r, FACTS, { type: 'default', url: '', redirected: false, status: 200, statusText: '', ...f }); return r; };
class Response {
  constructor(body = undefined, init) {
    const o = dictionary(init, 'init'); let { headers, status, statusText } = o; status = status === undefined ? 200 : +status & 0xFFFF; statusText = statusText === undefined ? '' : byteText(statusText);
    if (status < 200 || status > 599) throw new RangeError(`Failed to construct 'Response': The status provided (${o.status}) is outside the range [200, 599].`); if (/[^\t\x20-\x7E\x80-\xFF]/.test(statusText)) throw new TypeError("Failed to construct 'Response': Invalid statusText");
    noBody(this); const h = new Headers(); h[GUARD] = 'response'; if (headers !== undefined) Headers.fill(h, headers); hidden(this, FACTS, { type: 'default', url: '', redirected: false, status, statusText, headers: h });
    if (body !== undefined && body !== null) { if (NULL_STATUS.includes(status)) throw new TypeError("Failed to construct 'Response': Response with null body status cannot have body"); const [b, type] = given(body); this[BODY] = b; if (type && !h.has('content-type')) h.append('content-type', type); }
  }
  get ok() { const { status } = this[FACTS]; return status >= 200 && status < 300; }
  clone() { const b = twice(this), f = { ...this[FACTS] }; f.headers = new Headers(Headers.raw(f.headers)); return newResponse(f, b, this.headers[GUARD]); }
  static json(v, init = undefined) { const t = JSON.stringify(v); if (t === undefined) throw new TypeError("Failed to execute 'json' on 'Response': The data is not JSON serializable"); const o = dictionary(init, 'init'), r = new Response(null, o); if (NULL_STATUS.includes(r.status)) throw new TypeError("Response with null body status cannot have body"); r[BODY] = new TextEncoder().encode(t); if (!r.headers.has('content-type')) r.headers.set('content-type', 'application/json'); return r; }
  static error() { return newResponse({ type: 'error', status: 0, headers: new Headers() }, null, 'immutable'); }
  static redirect(url, status = 302) { need(arguments, 1); const u = $.url(`${url}`, doc.baseURI); if (!u) throw new TypeError(`Failed to execute 'redirect' on 'Response': Invalid URL`); if (![301, 302, 303, 307, 308].includes(+status)) throw new RangeError("Failed to execute 'redirect' on 'Response': Invalid status code"); return newResponse({ status: +status, headers: new Headers([['location', u[0]]]) }, null, 'immutable'); }
}
getters(Response.prototype, Object.fromEntries(['type', 'url', 'redirected', 'status', 'statusText', 'headers'].map(k => [k, { [k]() { return this[FACTS][k]; } }[k]])));
withBody(Response);
expose(Headers, Request, Response);
tagged(Headers); tagged(Request); tagged(Response);
const pagePolicy = () => { const m = doc && doc.querySelector ? doc.querySelector('meta[name=referrer i]') : null; return m ? m.content : ''; };
// Whether the content is what the page expects. Only the strongest kind counts.
const proven = (wanted, b) => {
  const l = wanted.trim().split(/\s+/).map(x => /^sha(256|384|512)-([\w+/=-]+)(\?.*)?$/i.exec(x)).filter(Boolean); if (!l.length) return true; const best = Math.max(...l.map(m => +m[1])), sum = $.toBase64(new Uint8Array($.digest(`SHA-${best}`, b)));
  return l.some(m => +m[1] === best && m[2].replace(/-/g, '+').replace(/_/g, '/') === sum);
};
const fetch = async (input, o) => {
  const r = new Request(input, o), f = r[FACTS], s = f.signal; if (s.aborted) { if (r[BODY] instanceof ReadableStream) quiet(rsCancel(r[BODY][R], s.reason)); throw s.reason; }
  if (/^blob:/i.test(f.url) && f.method !== 'GET') throw new TypeError('Failed to fetch: only GET is possible here');
  let b = r[BODY]; if (b !== null && !(b instanceof Uint8Array)) b = await consume(r, Request, x => x); if (s.aborted) throw s.reason;
  return new Promise((ok, no) => {
    let a = null; const start = now(), told = { first: 0, status: 0, size: 0, encoded: 0 };
    const over = () => { s.removeEventListener('abort', stop); addLoad(f.url, 'fetch', start, told.first, now(), told.status, told.encoded || told.size, told.size, told.timing, f.method, told.head); };
    const id = $.request(f.url, f.method, Headers.all(f.headers).flat(), b, f.credentials, f.mode === 'cors', false, f.mode === 'same-origin' || f.mode === 'navigate', (kind, status, text, url, redirected, headers, how) => {
      if (kind === 'data') { told.size += status.byteLength; a.data(status); }
      else if (kind === 'end') { over(); if (a) a.end(); }
      else if (kind === 'error') { over(); const e = new TypeError(a ? 'network error' : 'Failed to fetch'); if (!a) $.log('error', `${f.url}: ${status}`); if (a) a.fail(e); else no(e); }
      else {
        const h = new Headers(); for (let i = 0; i < headers.length; i += 2) h.append(headers[i], headers[i + 1]);
        told.first = now(); told.status = status; told.encoded = +h.get('content-length') || 0; if (inspected) told.head = headers; told.timing = h.get('server-timing') || '';
        const seen = how === 'basic' || how === 'cors', none = !seen || f.method === 'HEAD' || NULL_STATUS.includes(status); a = new Arriving(id);
        const x = newResponse({ status, statusText: how === 'opaque' ? '' : text, headers: h, url: how === 'opaque' ? '' : url, redirected: seen && redirected, type: how }, none ? null : a, 'immutable');
        if (!f.integrity || !seen) ok(x); else Arriving.whole(a).then(b => { if (!proven(f.integrity, b)) throw new TypeError('Failed to fetch: the content does not match its integrity'); if (!none) x[BODY] = b; ok(x); }).catch(no);
      }
    }, [f.redirect, f.cache, f.referrerPolicy || pagePolicy(), f.referrer]);
    const stop = () => { $.cancel(id); if (a) a.fail(s.reason); else no(s.reason); };
    s.addEventListener('abort', stop, { once: true });
  });
};
const partsOrigin = u => ($.url(u) || [])[1];
define('fetch', (input, init = undefined) => fetch(input, init));

class XMLHttpRequestEventTarget extends EventTarget { constructor(k = undefined) { if (k !== S) illegal(); super(); } }
handlers(XMLHttpRequestEventTarget.prototype, 'loadstart progress abort error load timeout loadend');
class XMLHttpRequestUpload extends XMLHttpRequestEventTarget {}
const NO_ANSWER = { status: 0, text: '', url: '', headers: [], data: new Uint8Array(), failed: true };
const wrongState = why => new DOMException(why, 'InvalidStateError');
const mimeText = v => { const m = /^\s*([!#$%&'*+\-.^_`|~\w]+\/[!#$%&'*+\-.^_`|~\w]+)\s*(;.*)?$/.exec(v); return m ? m[1].toLowerCase() + (m[2] || '') : null; };
const charsetIn = v => { const m = /;\s*charset\s*=\s*(?:"([^"]*)"|([^;\s]*))/i.exec(v || ''); return m ? m[1] === undefined ? m[2] : m[1] : null; };
class XMLHttpRequest extends XMLHttpRequestEventTarget {
  #state = 0; #sent = false; #timeout = 0; #with = false; #type = ''; #r = null; #headers = []; #answer = NO_ANSWER; #mime = null; #id = 0; #timer = 0; #began = 0; #loose = true; #heard = false; #size = 0; #upload = new XMLHttpRequestUpload(S); #turn = 0;
  constructor() { super(S); }
  get readyState() { return this.#state; } get status() { return this.#answer.status; } get statusText() { return this.#answer.text; } get responseURL() { return this.#answer.url.split('#')[0]; } get upload() { return this.#upload; }
  get timeout() { return this.#timeout; }
  set timeout(v) { if (doc && this.#r && !this.#r.async) throw new DOMException('Timeouts cannot be set for synchronous requests made from a document.', 'InvalidAccessError'); this.#timeout = v >>> 0; this.#watch(); }
  get withCredentials() { return this.#with; } set withCredentials(v) { if (this.#state > 1 || this.#sent) throw wrongState("The value may only be set if the object's state is UNSENT or OPENED."); this.#with = !!v; }
  get responseType() { return this.#type; }
  set responseType(v) { if (doc && this.#r && !this.#r.async && this.#state) throw new DOMException('The response type cannot be changed for synchronous requests made from a document.', 'InvalidAccessError'); if (this.#state > 2) throw wrongState("The response type cannot be set if the object's state is LOADING or DONE."); v = `${v}`; if (['', 'arraybuffer', 'blob', 'document', 'json', 'text'].includes(v)) this.#type = v; }
  #fire(type, n = 0, total = 0, to = this) { dispatch(to, trust(new ProgressEvent(type, { loaded: n, total, lengthComputable: total > 0 })), true); }
  #move(n) { this.#state = n; dispatch(this, trust(new Event('readystatechange')), true); }
  #stop() { if (this.#id) $.cancel(this.#id); this.#id = 0; this.#turn++; clearTimeout(this.#timer); this.#timer = 0; }
  #watch() { clearTimeout(this.#timer); this.#timer = 0; if (this.#timeout && this.#id) this.#timer = setTimeout(() => { if (this.#id) { this.#stop(); this.#fail('timeout'); } }, Math.max(0, this.#began + this.#timeout - $.now())); }
  #fail(type) {
    this.#state = 4; this.#sent = false; this.#answer = NO_ANSWER; const turn = this.#turn; dispatch(this, trust(new Event('readystatechange')), true); if (turn !== this.#turn) return;
    if (!this.#loose) { this.#loose = true; if (this.#heard) { this.#fire(type, 0, 0, this.#upload); this.#fire('loadend', 0, 0, this.#upload); } } this.#fire(type); if (turn === this.#turn) this.#fire('loadend');
  }
  open(method, url, async = true, user, password) {
    need(arguments, 2); method = byteText(method); if (!httpToken.test(method)) throw new DOMException(`Failed to execute 'open' on 'XMLHttpRequest': '${method}' is not a valid HTTP method.`, 'SyntaxError'); if (/^(connect|trace|track)$/i.test(method)) throw new DOMException(`Failed to execute 'open' on 'XMLHttpRequest': '${method}' HTTP method is unsupported.`, 'SecurityError');
    if (/^(DELETE|GET|HEAD|OPTIONS|POST|PUT)$/i.test(method)) method = method.toUpperCase(); const u = $.url(`${url}`, doc.baseURI); if (!u) throw new DOMException("Failed to execute 'open' on 'XMLHttpRequest': Invalid URL", 'SyntaxError');
    async = arguments.length < 3 || !!async; if (!async && doc && (this.#timeout || this.#type)) throw new DOMException("Failed to execute 'open' on 'XMLHttpRequest': Synchronous requests from a document must not set a timeout or a response type.", 'InvalidAccessError');
    const full = new URL(u[0]); if (full.host) { if (user !== undefined && user !== null) full.username = user; if (password !== undefined && password !== null) full.password = password; }
    this.#stop(); this.#sent = false; this.#r = { method, url: full.href, async }; this.#headers = []; this.#answer = NO_ANSWER; this.#mime = null; if (this.#state !== 1) this.#move(1);
  }
  setRequestHeader(k, v) {
    need(arguments, 2); k = byteText(k); v = byteText(v); if (this.#state !== 1 || this.#sent) throw wrongState("Failed to execute 'setRequestHeader' on 'XMLHttpRequest': The object's state must be OPENED."); v = trimmed(v);
    if (!httpToken.test(k) || /[\0\r\n]/.test(v)) throw new DOMException(`'${httpToken.test(k) ? v : k}' is not a valid HTTP header field ${httpToken.test(k) ? 'value' : 'name'}.`, 'SyntaxError'); k = k.toLowerCase(); if (isForbidden(k, v)) return;
    const l = this.#headers, i = l.findIndex((x, j) => j % 2 === 0 && x === k); if (i < 0) l.push(k, v); else l[i + 1] += `, ${v}`;
  }
  overrideMimeType(m) { need(arguments, 1); m = `${m}`; if (this.#state > 2) throw wrongState("MimeType cannot be overridden when the state is LOADING or DONE."); this.#mime = mimeText(m) || 'application/octet-stream'; }
  send(body = undefined) {
    if (this.#state !== 1 || this.#sent) throw wrongState("Failed to execute 'send' on 'XMLHttpRequest': The object's state must be OPENED.");
    let b = null, type = null; const l = this.#headers; if (/^blob:/i.test(this.#r.url) && this.#r.method !== 'GET') { if (!this.#r.async) throw new DOMException('Only GET is possible for blobs.', 'NetworkError'); this.#sent = true; this.#fail('error'); return; }
    if (body !== undefined && body !== null && !/^(GET|HEAD)$/.test(this.#r.method)) {
      const page = $.isNode(body) && body.nodeType === 9; [b, type] = pack(page ? new XMLSerializer().serializeToString(body) : body); if (page) type = 'text/html;charset=UTF-8';
      const i = l.findIndex((x, j) => j % 2 === 0 && x === 'content-type'); if (i < 0) { if (type) l.push('content-type', type); } else if (page || type === 'text/plain;charset=UTF-8') { const c = charsetIn(l[i + 1]); if (c !== null && !/^utf-8$/i.test(c)) l[i + 1] = l[i + 1].replace(/(;\s*charset\s*=\s*)(?:"[^"]*"|[^;\s]*)/i, '$1UTF-8'); }
    }
    this.#loose = !b; this.#size = b ? b.length : 0; const up = this.#upload, heard = up[LISTENERS] || {}, named = up[HANDLERS] || {}; this.#heard = Object.keys(heard).some(k => heard[k].length) || Object.keys(named).some(k => named[k]);
    this.#sent = true; const args = [this.#r.url, this.#r.method, l, b, this.#with ? 'include' : 'same-origin', true, false, false], more = ['follow', 'default', pagePolicy(), 'about:client', !this.#loose && this.#heard], turn = this.#turn;
    if (!this.#r.async) {
      const [error, status, text, url, , headers, , data] = $.requestNow(...args); this.#sent = false; if (error !== null) { this.#state = 4; this.#answer = NO_ANSWER; throw new DOMException(`Failed to execute 'send' on 'XMLHttpRequest': Failed to load '${this.#r.url}'.`, 'NetworkError'); }
      this.#answer = { status, text, url, headers, data: new Uint8Array(data) }; this.#move(4); const n = data.byteLength; this.#fire('load', n, n); this.#fire('loadend', n, n); return;
    }
    this.#fire('loadstart'); if (!this.#loose && this.#heard) this.#fire('loadstart', 0, this.#size, up); if (this.#state !== 1 || !this.#sent || turn !== this.#turn) return;
    // Every part as it arrives.
    let parts = [], n = 0, total = 0, told = 0;
    const join = () => { const a = this.#answer; if (parts.length) { a.data = joinBytes([a.data, ...parts.splice(0)]); a.words = undefined; } };
    this.#began = $.now(); let first = 0; const start = this.#began, name = this.#r.url, over = () => { const a = this.#answer; addLoad(name, 'xmlhttprequest', start, first, now(), a.status, +this.getResponseHeader('content-length') || n, n, this.getResponseHeader('server-timing'), this.#r.method, a.headers); };
    this.#id = $.request(...args, (kind, a, text, url, redirected, headers) => {
      const id = this.#id, going = () => this.#id === id && id !== 0;
      if (kind === 'head') {
        first = now(); if (!this.#loose) { this.#loose = true; if (this.#heard) for (const t of ['progress', 'load', 'loadend']) { this.#fire(t, this.#size, this.#size, up); if (!going()) return; } }
        this.#answer = { status: a, text, url, headers, data: new Uint8Array() }; total = this.getResponseHeader('content-encoding') ? 0 : +this.getResponseHeader('content-length') || 0; this.#move(2);
      } else if (kind === 'data') {
        $.took(id, a.byteLength); parts.push(new Uint8Array(a)); n += a.byteLength; const now = $.now(); if (now - told < 50) return; told = now; join(); this.#move(3); if (going()) this.#fire('progress', n, total);
      } else if (kind === 'error') { over(); this.#stop(); this.#fail('error'); } else {
        over(); const more = parts.length; join(); if (more) { this.#move(3); if (!going()) return; } this.#fire('progress', n, total); if (!going()) return;
        this.#id = 0; clearTimeout(this.#timer); this.#sent = false; const turn = this.#turn; this.#move(4); if (turn !== this.#turn || this.#state !== 4) return; this.#fire('load', n, total); if (turn === this.#turn) this.#fire('loadend', n, total);
      }
    }, more);
    this.#watch();
  }
  abort() {
    this.#stop(); const turn = this.#turn; if (this.#state === 1 && this.#sent || this.#state === 2 || this.#state === 3) this.#fail('abort');
    if (this.#state === 4 && turn === this.#turn) { this.#state = 0; this.#answer = NO_ANSWER; }
  }
  getResponseHeader(k) { need(arguments, 1); k = byteText(k).toLowerCase(); const h = this.#answer.headers, l = []; for (let i = 0; i < h.length; i += 2) if (h[i] === k && k !== 'set-cookie') l.push(trimmed(h[i + 1])); return l.length ? l.join(', ') : null; }
  getAllResponseHeaders() { const h = this.#answer.headers, m = new Map(); for (let i = 0; i < h.length; i += 2) if (!h[i].startsWith('set-cookie')) m.set(h[i], m.has(h[i]) ? `${m.get(h[i])}, ${trimmed(h[i + 1])}` : trimmed(h[i + 1])); return [...m].sort((a, b) => a[0].toUpperCase() < b[0].toUpperCase() ? -1 : 1).map(p => `${p[0]}: ${p[1]}\r\n`).join(''); }
  #kind() { return this.#mime || mimeText(this.getResponseHeader('content-type') || '') || 'text/xml'; }
  #charset() { return $.encoding(charsetIn(this.#mime) || charsetIn(this.getResponseHeader('content-type')) || '') || null; }
  #words() { const a = this.#answer; return a.words === undefined ? a.words = $.decode(a.data, this.#charset() || 'utf-8', false, true) : a.words; }
  get responseText() { if (this.#type && this.#type !== 'text') throw wrongState("Failed to read the 'responseText' property from 'XMLHttpRequest': The value is only accessible if the object's 'responseType' is '' or 'text'."); return this.#state > 2 ? this.#words() : ''; }
  #document() {
    const kind = essence(this.#kind()), xml = /^(text|application)\/xml$|\+xml$/.test(kind); if (!xml && (kind !== 'text/html' || !this.#type)) return null;
    const a = this.#answer, d = (xml ? (t, k) => { const d = $.xmlDocument(XML_TYPES.includes(kind) ? kind : 'application/xml', t); return d[1] === null ? d[0] : null; } : t => $.newDocument(t))(xml ? this.#words() : $.decode(a.data, this.#charset() || $.encoding((/<meta[^>]*charset=["']?([\w-]+)/i.exec($.decode(a.data.subarray(0, 1024), 'latin1', false)) || [])[1] || '') || 'utf-8', false, true), xml ? 'application/xml' : 'text/html'); return xml && d.querySelector('parsererror') ? null : d;
  }
  get response() {
    if (!this.#type || this.#type === 'text') return this.responseText; const a = this.#answer; if (this.#state !== 4 || a.failed) return null;
    if (a.value === undefined) switch (this.#type) {
      case 'json': try { a.value = JSON.parse($.decode(a.data, 'utf-8', false)); } catch { a.value = null; } break;
      case 'arraybuffer': a.value = a.data.slice().buffer; break;
      case 'blob': a.value = new Blob([a.data]); hidden(a.value, 'kind', this.#kind()); break;
      case 'document': a.value = this.#document(); break;
    }
    return a.value;
  }
  get responseXML() { if (this.#type && this.#type !== 'document') throw wrongState("Failed to read the 'responseXML' property from 'XMLHttpRequest': The value is only accessible if the object's 'responseType' is '' or 'document'."); const a = this.#answer; if (this.#state !== 4 || a.failed) return null; return a.value === undefined ? a.value = a.data.length ? this.#document() : null : a.value; }
}
constants(XMLHttpRequest, { UNSENT: 0, OPENED: 1, HEADERS_RECEIVED: 2, LOADING: 3, DONE: 4 });
handlers(XMLHttpRequest.prototype, 'readystatechange');
expose(XMLHttpRequestEventTarget, XMLHttpRequestUpload, XMLHttpRequest);

const PORTS = new Map();
class MessagePort extends EventTarget {
  // Either `other` is in this thread, or `id` stands for a way to another.
  #other = null; #id = 0; #open = false; #waiting = []; #closed = false;
  constructor(k = undefined) { super(); if (k !== S) illegal(); hidden(this, PORT, () => this.send()); }
  static pair() { const a = new MessagePort(S), b = new MessagePort(S); a.#other = b; b.#other = a; return [a, b]; }
  static receive(id) { const p = new MessagePort(S); p.#id = id; PORTS.set(id, p); $.takePort(id); return p; }
  send() {
    if (this.#closed) throw new DOMException('Port is already neutered.', 'DataCloneError');
    this.#closed = true;
    if (!this.#other) { PORTS.delete(this.#id); $.leavePort(this.#id); return this.#id; }
    const o = this.#other, [a, b] = $.newPorts();
    o.#other = null; o.#id = a; PORTS.set(a, o); $.takePort(a);
    for (const w of this.#waiting) $.sendPort(a, packed(w.data, w.ports));
    this.#other = null; this.#waiting = [];
    return b;
  }
  postMessage(m, transfer = undefined) {
    if (this.#closed) return;
    const list = transferOf(transfer); if (list.includes(this)) throw new DOMException('Port at index 0 contains the source port.', 'DataCloneError');
    const o = this.#other; if (!o) { if (this.#id) $.sendPort(this.#id, packed(m, list)); return; }
    if (list.length) { const [data, ports] = unpacked(packed(m, list)); o.take({ data, ports }); } else o.take({ data: structuredClone(m), ports: [] });
  }
  take(m) { if (this.#closed) return; if (this.#open) $.task(() => { if (!this.#closed) this.tell(m); }); else this.#waiting.push(m); }
  tell(m) { dispatch(this, trust(new MessageEvent('message', m)), true); }
  start() { if (this.#open) return; this.#open = true; const all = this.#waiting; this.#waiting = []; all.forEach(m => this.take(m)); }
  close() { if (this.#closed) return; this.#closed = true; if (this.#id) { PORTS.delete(this.#id); $.closePort(this.#id); } }
}
handlers(MessagePort.prototype, 'messageerror');
accessor(MessagePort.prototype, 'onmessage', function () { return handlerOf(this, 'message'); }, function (f) { if (!this[HANDLERS]) hidden(this, HANDLERS, {}); this[HANDLERS].onmessage = f; this.start(); });
class MessageChannel { constructor() { const [port1, port2] = MessagePort.pair(); hidden(this, S, { port1, port2 }); } } fields(MessageChannel, 'port1 port2');
const CHANNELS = new Map();
class BroadcastChannel extends EventTarget {
  #id;
  constructor(name) { super(); if (!arguments.length) need(arguments, 1); hidden(this, S, { name: String(name) }); this.#id = $.openChannel(this[S].name); CHANNELS.set(this.#id, this); }
  postMessage(m) { if (!this.#id) throw new DOMException('Channel is closed', 'InvalidStateError'); $.sendChannel(this.#id, packed(m, [])); }
  close() { if (this.#id) { $.closeChannel(this.#id); CHANNELS.delete(this.#id); this.#id = 0; } }
}
handlers(BroadcastChannel.prototype, 'message messageerror'); fields(BroadcastChannel, 'name');
const WORKERS = new Map();
class Worker extends EventTarget {
  #id;
  constructor(url, o = {}) {
    super(); need(arguments, 1);
    const p = $.url(String(url), $.worker ? location.href : doc.baseURI); if (!p) throw new DOMException(`Failed to construct 'Worker': Script at '${url}' cannot be accessed.`, 'SyntaxError');
    if (!/^(blob|data):/.test(p[0]) && p[1] !== partsOrigin(doc.URL)) throw new DOMException(`Failed to construct 'Worker': Script at '${p[0]}' cannot be accessed from origin '${partsOrigin(doc.URL)}'.`, 'SecurityError');
    this.#id = $.newWorker(p[0], o && o.type === 'module', o && o.name || '');
    if (this.#id) WORKERS.set(this.#id, this); else $.task(() => dispatch(this, new Event('error')));
  }
  postMessage(m, transfer = undefined) { if (this.#id) $.toWorker(this.#id, packed(m, transfer)); }
  terminate() { if (this.#id) { $.stopWorker(this.#id); WORKERS.delete(this.#id); this.#id = 0; } }
}
handlers(Worker.prototype, 'message messageerror error');
expose(MessagePort, MessageChannel, BroadcastChannel, Worker);
const sharedKit = () => {
  class SharedWorker extends EventTarget {
    constructor(url, o = {}) {
      super(); need(arguments, 1); const { name = '', type = 'classic' } = typeof o === 'object' && o ? o : { name: o };
      const p = $.url(String(url), doc.baseURI); if (!p) throw new DOMException(`Failed to construct 'SharedWorker': Invalid URL.`, 'SyntaxError');
      if (!/^(blob|data):/.test(p[0]) && p[1] !== partsOrigin(doc.URL)) throw new DOMException(`Failed to construct 'SharedWorker': Script at '${p[0]}' cannot be accessed from origin '${partsOrigin(doc.URL)}'.`, 'SecurityError');
      const [near, far] = $.newPorts(), id = $.newSharedWorker(p[0], type === 'module', String(name), far); hidden(this, S, { port: MessagePort.receive(near) });
      if (id > 0) WORKERS.set(id, this); else $.task(() => dispatch(this, trust(new Event('error')), true));
    }
    get port() { return this[S].port; }
  }
  handlers(SharedWorker.prototype, 'error'); tagged(SharedWorker); return { SharedWorker };
};
let early = $.worker ? [] : null;
// So a worker knows what is for a call and not from the page.
const TURNING = '\0turning';
const arrived = (target, b) => { const [data, ports] = unpacked(b); if ($.worker && data && typeof data === 'object' && TURNING in data) return new (turns('RTCTransformEvent'))('rtctransform', { transformer: turns('begin')(data.port, data[TURNING]) }); return new MessageEvent('message', { data, ports }); };
$.received = (kind, id, b) => {
  if (kind === 'me') { if (early) early.push(b); else dispatch(window, trust(arrived(window, b)), true); return; }
  if (kind === 'connect') { if (early) return void early.push(b); const port = MessagePort.receive(b[1][0]); dispatch(window, trust(new MessageEvent('connect', { data: null, ports: [port], source: port })), true); return; }
  if (kind === 'unstarted') { const w = WORKERS.get(id); WORKERS.delete(id); if (w) dispatch(w, trust(new Event('error')), true); return; }
  if (kind === 'service') return void service('deliver')(id, b);
  if (kind === 'client') { $.fromClient(id, b); return; }
  if (kind === 'port') { const p = PORTS.get(id); if (p) { const [data, ports] = unpacked(b); p.take({ data, ports }); } return; }
  if (kind === 'channel') { const c = CHANNELS.get(id); if (c) { const e = arrived(c, b); e.origin === undefined || Object.defineProperty(e, 'origin', { value: location.origin }); dispatch(c, trust(e), true); } return; }
  const w = WORKERS.get(id); if (!w) return;
  if (kind === 'worker') return void dispatch(w, trust(arrived(w, b)), true);
  const [message, filename, lineno, colno] = $.unpack(b[0]), e = new ErrorEvent('error', { message, filename, lineno, colno, cancelable: true });
  if (dispatch(w, e)) $.log('error', `${message} (${filename}:${lineno}:${colno})`);
};
// To whom a message goes: any page, only one of the sender's own origin, or a certain one.
const receiverOf = (target, own) => {
  const to = String(target === undefined || target === null ? '/' : typeof target === 'object' ? target.targetOrigin === undefined ? '/' : target.targetOrigin : target);
  if (to === '*') return to; if (to === '/') return own;
  const origin = partsOrigin(to); if (!origin) throw new DOMException(`Failed to execute 'postMessage' on 'Window': Invalid target origin '${to}' in a call to 'postMessage'.`, 'SyntaxError');
  return origin;
};
const receive = ([data, ports], origin, source) => { dispatch(window, trust(new MessageEvent('message', { data, ports, origin, source })), true); };
define('postMessage', { postMessage(m, target, transfer) {
  if (!arguments.length) need(arguments, 1);
  const [source, origin, pack] = $.frameCaller(), to = receiverOf(target, origin), b = pack(m, target && typeof target === 'object' ? target : transfer);
  if (to === '*' || to === $.frameOrigin()) $.task(() => receive(unpacked(b), origin, source));
} }.postMessage);

// ---- Windows elsewhere ----

const FAR = $.shared('far'), farWindows = new Map();
const keepOut = what => { throw new DOMException(`Failed to read a named property '${what}' from 'Window': Blocked a frame with origin "${$.frameOrigin()}" from accessing a cross-origin frame.`, 'SecurityError'); };
const farMethods = {
  postMessage(m, target, transfer) { const [id, inner] = this[FAR]; $.framePost(id, inner, packed(m, target && typeof target === 'object' ? target : transfer), receiverOf(target, $.frameOrigin())); },
  focus() { if (this[FAR][0] >= POPUP) $.windowFront(this[FAR][0]); }, blur() {}, close() { if (this[FAR][0] >= POPUP) $.windowShut(this[FAR][0]); },
};
// Windows that this page has opened, or that have opened it: what is known of them.
const POPUP = 2 ** 48, farStates = new Map(), byName = new Map();
$.windowTold = (id, gone, url) => { const s = farStates.get(id); if (s) { s.closed ||= gone; if (!gone) s.url = url; } };
const farWindow = (id, inner = 0) => {
  const key = id + '/' + inner; let w = farWindows.get(key);
  if (!w) {
    w = Object.create(null); hidden(w, FAR, [id, inner]); farWindows.set(key, w);
    for (const k in farMethods) hidden(w, k, farMethods[k]);
    for (const k of ['window', 'self', 'frames']) Object.defineProperty(w, k, { get() { return this; }, configurable: true });
    const go = u => { const p = $.url(String(u), doc.baseURI); if (!p) throw new DOMException(`Failed to navigate: '${u}' is not a valid URL.`, 'SyntaxError'); $.frameLead(id, p[0]); };
    const about = () => farStates.get(id), urlOf = what => { const s = about(); if (!s || s.url === null) keepOut(what); return s.url; };
    const place = Object.create(null); hidden(place, 'replace', go); hidden(place, 'assign', go); hidden(place, 'reload', () => go(urlOf('reload'))); hidden(place, 'toString', () => urlOf('toString'));
    Object.defineProperty(place, 'href', { set: go, get: () => urlOf('href') });
    for (const k of ['origin', 'protocol', 'host', 'hostname', 'port', 'pathname', 'search', 'hash']) Object.defineProperty(place, k, { get: () => new URL(urlOf(k))[k], set: v => { if (k === 'origin') return; const u = new URL(urlOf(k)); u[k] = v; go(u.href); } });
    Object.defineProperty(w, 'location', { get: () => place, set: go });
    getters(w, { closed: () => !!about()?.closed, length: () => 0, opener: () => id >= POPUP ? window : null, top: () => about() ? w : around.length ? farWindow(around[around.length - 2]) : window, parent: () => { const i = around.indexOf(id); return about() ? w : i >= 0 && i + 2 < around.length ? farWindow(around[i + 2]) : around.includes(id) ? farWindow(id) : window; } });
    for (const k of ['document', 'name', 'localStorage', 'sessionStorage', 'history', 'navigator', 'frameElement', 'origin']) Object.defineProperty(w, k, { get: () => keepOut(k), set: () => keepOut(k) });
    Object.defineProperty(w, 'then', { value: undefined }); Object.defineProperty(w, Symbol.toStringTag, { value: 'Object' });
  }
  return w;
};
$.remote = (id, _, w) => { const key = id + '/0'; if (w) { farWindows.set(key, w); return; } return farWindow(id); };
$.posted = (id, inner, origin, b) => { receive(unpacked(b), origin, farWindow(id, inner)); };
$.framed = name => { window.name = name; };
$.leaves = swaps => {
  if (swaps) { const o = LEAVING; dispatch(window, trust(new PageSwapEvent('pageswap', { activation: o && $.url(o.url)[1] === location.origin ? navigations('swaps')(o) : null })), true); }
  dispatch(window, trust(new PageTransitionEvent('pagehide', { bubbles: true, cancelable: true })), true); dispatch(window, trust(new Event('unload')), true); };

// ---- The window ----

class Window extends EventTarget { constructor() { super(); illegal(); } }
$.named(Window.prototype); Object.defineProperty(Object.getPrototypeOf(Window.prototype), Symbol.toStringTag, { value: 'WindowProperties', configurable: true });
handlers(window, GLOBAL_EVENTS + ' afterprint beforeprint beforeunload hashchange languagechange message messageerror offline online pagehide pagereveal pageshow pageswap popstate rejectionhandled storage unhandledrejection unload');
Object.setPrototypeOf(window, Window.prototype);
expose(Window);
tagged(Window);
const around = $.frameAround(), above = $.frameAbove();
// Everything uses these two, so they are plain values which only look like getters.
const FACES = $.shared('faces'); $.faces(FACES);
const fixed = (name, value, get) => { Object.defineProperty(window, name, { value, configurable: !!$.worker, enumerable: true }); (window[FACES] || hidden(window, FACES, Object.create(null))[FACES])[name] = Object.getOwnPropertyDescriptor(get, name).get; };
fixed('window', window, { get window() { return window; } });
replaceable('self', () => window); replaceable('frames', () => window);
Object.defineProperty(window, 'top', { get: () => above ? above[1] : around.length ? farWindow(around[around.length - 2]) : window, configurable: !!$.worker, enumerable: true });
replaceable('parent', () => above ? above[0] : around.length ? farWindow(around[0]) : window);
replaceable('length', () => $.frameList());
fixed('document', doc, { get document() { return doc; } });
{
  let title = '', status = ''; const gone = above && above[2], origin = $.frameOrigin(), secure = $.secure, external = {};
  accessor(window, 'name', () => title, v => { title = String(v); }); accessor(window, 'status', () => status, v => { status = String(v); });
  getters(window, { closed: () => false, frameElement: () => gone, isSecureContext: () => secure, crossOriginIsolated: () => false });
  const by = $.opener(); if (by) { farStates.set(by[0], { closed: false, url: by[2] }); if (by[3]) title = by[3]; }
  replaceable('opener', () => by ? farWindow(by[0], by[1]) : null); replaceable('origin', () => origin); replaceable('external', () => external);
  class BarProp { constructor() { illegal(); } get visible() { return true; } } tagged(BarProp); expose(BarProp);
  for (const k of ['locationbar', 'menubar', 'personalbar', 'scrollbars', 'statusbar', 'toolbar']) { const b = Object.create(BarProp.prototype); replaceable(k, () => b); }
}
for (const [k, f] of Object.entries({
  innerWidth: () => $.viewport()[0], innerHeight: () => $.viewport()[1], outerWidth: () => inFrame() ? monitor()[0] : $.viewport()[0], outerHeight: () => inFrame() ? monitor()[1] : $.viewport()[1] + 80, devicePixelRatio: () => $.viewport()[2],
  scrollX: () => $.scrolled()[0], scrollY: () => $.scrolled()[1], pageXOffset: () => $.scrolled()[0], pageYOffset: () => $.scrolled()[1],
  screenX: () => 0, screenY: () => 0, screenLeft: () => 0, screenTop: () => 0, event: () => undefined,
})) replaceable(k, f);
// Scrolling that takes a while: where each box is on its way to.
const GLIDES = new Map(), placeOf = e => $.scrolled(e), goalOf = e => { const g = GLIDES.get(e); return g ? g.to : placeOf(e); };
const glides = (e, how) => how === 'smooth' || how !== 'instant' && getComputedStyle(e || doc.documentElement).scrollBehavior === 'smooth';
const glide = (e, x, y, how, rest = 1) => {
  if (e && (e === doc.documentElement || e === doc.scrollingElement)) e = null;
  x = x === undefined ? undefined : +x || 0; y = y === undefined ? undefined : +y || 0; GLIDES.delete(e);
  if (!glides(e, how)) { $.scrollTo(e, x, y, rest); return; }
  const from = placeOf(e); $.tryScrolling(true); $.scrollTo(e, x, y, rest); const to = placeOf(e); $.scrollTo(e, ...from); $.tryScrolling(false); glideFrom(e, from, to);
};
const glideFrom = (e, from, to) => {
  const [dx, dy] = [to[0] - from[0], to[1] - from[1]], far = Math.max(Math.abs(dx), Math.abs(dy)); if (!far) return;
  const g = { to, last: from, start: 0 }, time = Math.min(Math.sqrt(far), 43) / 0.06; GLIDES.set(e, g);
  const step = t => {
    if (GLIDES.get(e) !== g) return; const now = placeOf(e);
    // Somebody else has scrolled in the meantime.
    if (Math.abs(now[0] - g.last[0]) > 1 || Math.abs(now[1] - g.last[1]) > 1) { GLIDES.delete(e); return; }
    g.start ||= t - 16; const p = Math.min(1, (t - g.start) / time), k = p * p * (3 - 2 * p);
    $.scrollTo(e, from[0] + dx * k, from[1] + dy * k); g.last = placeOf(e); if (p < 1) frame(step); else GLIDES.delete(e);
  };
  frame(step);
};
// The boxes around an element that would glide, with their places.
const scrollersOf = (e, how) => { const out = [null]; for (let p = e.parentElement; p && p !== doc.body && p !== doc.documentElement; p = p.parentElement) out.push(p); const slow = out.map(p => glides(p, how)); return slow.includes(true) ? out.map((p, i) => [p, placeOf(p), slow[i]]) : []; };
const RESTING = new Map();
$.scrolling = e => { clearTimeout(RESTING.get(e)); RESTING.set(e, setTimeout(() => { RESTING.delete(e); if (GLIDES.has(e === doc ? null : e)) $.scrolling(e); else dispatch(e, trust(new Event('scrollend', { bubbles: e === doc }))); }, 100)); };
const scrollTo = (x = undefined, y) => { let b; if (typeof x === 'object' && x) ({ left: x, top: y, behavior: b } = x); glide(null, x, y, b); };
define('scrollTo', scrollTo); define('scroll', (...a) => { scrollTo(...a); });
define('scrollBy', (x = undefined, y) => { let b; if (typeof x === 'object' && x) ({ left: x = 0, top: y = 0, behavior: b } = x); const [l, t] = goalOf(null); glide(null, l + (+x || 0), t + (+y || 0), b, 2); });
const monitor = () => $.screen() || [$.viewport()[0], $.viewport()[1] + 80], inFrame = () => !!(above || around.length);
const screen = {}; getters(screen, { width: () => monitor()[0], height: () => monitor()[1], availWidth: () => monitor()[0], availHeight: () => monitor()[1], availLeft: () => 0, availTop: () => 0 });
Object.assign(screen, { colorDepth: 24, pixelDepth: 24, orientation: Object.assign(new EventTarget(), { type: 'landscape-primary', angle: 0 }) });
replaceable('screen', () => screen);
const call = f => typeof f === 'function' ? f : (f = String(f), () => { if ($.mayRun(2, f, null)) (0, eval)(f); });
define('setTimeout', (f, ms = undefined, ...a) => $.timer(call(f), +ms || 0, false, a));
define('setInterval', (f, ms = undefined, ...a) => $.timer(call(f), +ms || 0, true, a));
define('clearTimeout', (id = undefined) => { $.clear(+id); }); define('clearInterval', (id = undefined) => { $.clear(+id); });
define('queueMicrotask', f => { if (typeof f !== 'function') throw new TypeError("Failed to execute 'queueMicrotask' on 'Window': parameter 1 is not of type 'Function'."); Promise.resolve().then(() => { try { f(); } catch (x) { report(x); } }); });
define('reportError', e => { report(e); });
const { setTimeout, clearTimeout, queueMicrotask, setInterval, clearInterval } = window;
let frames = new Map(), lastFrame = 0;
define('requestAnimationFrame', f => { if (typeof f !== 'function') throw new TypeError("Failed to execute 'requestAnimationFrame' on 'Window': parameter 1 is not of type 'Function'."); frames.set(++lastFrame, f); $.frame(); return lastFrame; });
define('cancelAnimationFrame', id => { frames.delete(+id); });
const frame = window.requestAnimationFrame; define('webkitRequestAnimationFrame', f => frame(f));
const IdleDeadline = sealed('IdleDeadline', 'didTimeout');
Object.assign(IdleDeadline.prototype, { timeRemaining() { return Math.max(0, this[S].end - now()); } });
define('requestIdleCallback', f => setTimeout(() => f(new IdleDeadline(S, { didTimeout: false, end: now() + 40 })), 1));
define('cancelIdleCallback', id => { $.clear(+id); });
{ const all = { postTask: (f, o = {}) => new Promise((ok, no) => setTimeout(() => { try { ok(f()); } catch (x) { no(x); } }, o.delay || 0)), yield: () => new Promise(ok => $.task(ok)) }; replaceable('scheduler', () => all); }
define('getComputedStyle', (e, pseudo = undefined) => { if (!$.isNode(e)) throw new TypeError("Failed to execute 'getComputedStyle' on 'Window': parameter 1 is not of type 'Element'."); const part = viewPart(e, pseudo); return $.computed(part || e, pseudo && !part ? String(pseudo) : ''); });
define('getSelection', () => selection);
define('alert', (m = undefined) => { $.dialog('alert', m === undefined ? '' : String(m), ''); });
define('confirm', (m = undefined) => $.dialog('confirm', m === undefined ? '' : String(m), '') !== null);
define('prompt', (m = undefined, v) => $.dialog('prompt', m === undefined ? '' : String(m), v === undefined ? '' : String(v)));
define('print', () => {}); define('stop', () => {}); define('close', () => { $.close(); }); define('focus', () => {}); define('blur', () => {}); define('moveTo', () => {}); define('moveBy', () => {}); define('resizeTo', () => {}); define('resizeBy', () => {}); define('find', () => false);
define('open', (u = undefined, target = undefined, features = undefined) => {
  const p = u === undefined || String(u) === '' ? null : $.url(String(u), doc.baseURI); target = target === undefined ? '_blank' : String(target);
  if (!p && u !== undefined && String(u) !== '') throw new DOMException(`Failed to execute 'open' on 'Window': Unable to open a window with invalid URL '${u}'.`, 'SyntaxError');
  if (target === '_self') { if (p) go(p[0]); return window; }
  if (target === '_top' || target === '_parent') { const w = target === '_top' ? window.top : window.parent; if (p) w.location = p[0]; return w; }
  if (p && $.frameTarget(target, p[0])) return window[target] || null;
  const name = target === '_blank' ? '' : target, old = name && byName.get(name);
  if (old && !old.closed) { if (p) old.location = p[0]; old.focus(); return old; }
  const alone = String(features ?? '').toLowerCase().split(/[\s,]+/).some(f => /^no(opener|referrer)(=(yes|true|[1-9]\d*))?$/.test(f));
  const id = alone ? 0 : $.popup(name, p ? p[0] : null);
  // Without a click the browser asks, or says that it has not opened anything.
  if (!id) { if (p) $.openTab(p[0]); return null; }
  farStates.set(id, { closed: false, url: 'about:blank' }); const w = farWindow(id); if (name) byName.set(name, w); return w;
});
const queries = new Set();
class MediaQueryList extends EventTarget { constructor(k = undefined, q) { super(); if (k !== S) illegal(); hidden(this, S, { text: q.trim().replace(/\s+/g, ' ').replace(/ ?([:<>=]+) ?/g, (m, c) => c === ':' ? ': ' : ` ${c} `).replace(/ ?, ?/g, ', ').replace(/\( /g, '(').replace(/ \)/g, ')').toLowerCase(), last: $.media(q) }); } get media() { return this[S].text; } get matches() { return $.media(this.media); } addListener(f) { queries.add(this); super.addEventListener('change', f); } removeListener(f) { this.removeEventListener('change', f); } addEventListener(...a) { queries.add(this); super.addEventListener(...a); } }
accessor(MediaQueryList.prototype, 'onchange', function () { return handlerOf(this, 'change'); }, function (f) { queries.add(this); if (!this[HANDLERS]) hidden(this, HANDLERS, {}); this[HANDLERS].onchange = f; });
define('matchMedia', q => new MediaQueryList(S, String(q)));
expose(MediaQueryList);
define('CSS', { supports: (a, b) => b === undefined ? $.supports(`${a}`) : $.supportsValue(`${a}`, `${b}`), escape: s => String(s).replace(/[\0-\x1f\x7f]|^-?\d|^-$|[^\x80-\uffff\w-]/g, (c, i) => c === '\0' ? '\ufffd' : c < ' ' || c === '\x7f' || /\d/.test(c) ? (c.length > 1 ? '-' : '') + `\\${c.charCodeAt(c.length - 1).toString(16)} ` : '\\' + c) });
Object.defineProperty(window.CSS, Symbol.toStringTag, { value: 'CSS' });

class Storage { constructor() { illegal(); } }
for (const [k, n] of Object.entries({ getItem: 1, setItem: 2, removeItem: 1, clear: 0, key: 1 })) hidden(Storage.prototype, k, { [k](...a) { if (a.length < n) throw new TypeError(`Failed to execute '${k}' on 'Storage': ${n} arguments required, but only ${a.length} present.`); const r = $.storage(this, k, a[0], a[1]); if (r === false) throw new DOMException(`Failed to execute 'setItem' on 'Storage': Setting the value of '${a[0]}' exceeded the quota.`, 'QuotaExceededError'); return r; } }[k]);
getters(Storage.prototype, { length() { return $.storage(this, 'length'); } });
expose(Storage);
{ const l = $.newStorage(Storage.prototype, false), s = $.newStorage(Storage.prototype, true); getters(window, { localStorage: () => l, sessionStorage: () => s }); }

const agent = $.agent, borrowed = agent.includes('Fastshark') ? null : /\((.*); rv/.exec(agent)[1], languages = Object.freeze($.languages);
class Navigator {}
const navigator = new Navigator(), PLUGINS = [{}, {}];
class UserActivation { constructor() { illegal(); } get hasBeenActive() { return $.active(); } get isActive() { return $.activeNow(); } }
tagged(UserActivation); expose(UserActivation);
const activation = Object.create(UserActivation.prototype); getters(Navigator.prototype, { userActivation: () => activation });
getters(Navigator.prototype, {
  userAgent: () => agent, appVersion: () => borrowed ? `5.0 (${borrowed.split(/[ ;]/)[0]})` : agent.replace(/^Mozilla\//, ''), appName: () => 'Netscape', appCodeName: () => 'Mozilla', product: () => 'Gecko', productSub: () => borrowed ? '20100101' : '20030107', vendor: () => '', vendorSub: () => '', platform: () => $.platform, oscpu: () => borrowed ? borrowed.replace(/^X11; /, '') : undefined,
  language: () => languages[0], languages: () => languages, onLine: () => true, cookieEnabled: () => true, doNotTrack: () => null, webdriver: () => false, pdfViewerEnabled: () => false,
  hardwareConcurrency: () => 4, deviceMemory: () => 4, maxTouchPoints: () => 0, plugins: () => PLUGINS[0], mimeTypes: () => PLUGINS[1],
});
class ClipboardItem {
  constructor(o) { need(arguments, 1); const k = Object.keys(o); if (!k.length) throw new TypeError("Failed to construct 'ClipboardItem': Empty dictionary argument"); hidden(this, S, { o: { ...o }, types: Object.freeze(k) }); }
  get types() { return this[S].types; }
  async getType(t) { need(arguments, 1); t = String(t); if (!this[S].types.includes(t)) throw new DOMException("Failed to execute 'getType' on 'ClipboardItem': The type was not found", 'NotFoundError'); const v = await this[S].o[t]; return v instanceof Blob ? v : new Blob([v], { type: t }); }
  static supports(t) { need(arguments, 1); return /^(text\/plain|text\/html|image\/png|image\/svg\+xml)$/.test(String(t)) || String(t).startsWith('web '); }
}
if ($.secure && !$.worker) { tagged(ClipboardItem); expose(ClipboardItem); }
Object.assign(Navigator.prototype, {
  javaEnabled: () => false, sendBeacon(u, d = undefined) { const [b, t] = pack(d), p = $.url(String(u), doc.baseURI); if (!p) throw new TypeError('Invalid URL'); $.request(p[0], 'POST', t ? ['content-type', t] : [], b, 'include', false, false, false, () => {}); return true; }, vibrate: () => false,
  clipboard: { writeText: t => { $.copy(String(t)); return Promise.resolve(); }, readText: () => Promise.reject(new DOMException('Read permission denied.', 'NotAllowedError')), async write(l) { need(arguments, 1); for (const i of l) { if (!(i instanceof ClipboardItem)) throw new TypeError("Failed to execute 'write' on 'Clipboard': The object is not a ClipboardItem."); const get = async t => i.types.includes(t) ? i.getType(t) : null, text = await get('text/plain'), html = await get('text/html'), png = await get('image/png'); if (!text && !html && !png) throw new DOMException(`Type ${i.types[0]} not supported on write.`, 'NotAllowedError'); let picture = []; if (png) { const b = await createImageBitmap(png).catch(() => { throw new DOMException('Failed to decode the image.', 'DataError'); }), c = new OffscreenCanvas(b.width, b.height).getContext('2d'); c.drawImage(b, 0, 0); picture = [c.getImageData(0, 0, b.width, b.height).data, b.width, b.height]; } $.copy(text && await text.text(), html && await html.text(), ...picture); } } },
  permissions: { query: () => Promise.resolve(Object.assign(new EventTarget(), { state: 'denied', onchange: null })) },
  mediaDevices: Object.assign(new EventTarget(), { enumerateDevices: () => Promise.resolve([]), getUserMedia: () => Promise.reject(new DOMException('Permission denied', 'NotAllowedError')) }),
  storage: { estimate: () => Promise.resolve({ usage: 0, quota: 5 << 20 }), persist: () => Promise.resolve(false), persisted: () => Promise.resolve(false) },
});
getters(window, { navigator: () => navigator }); replaceable('clientInformation', () => navigator);
expose(Navigator); tagged(Navigator);

class Crypto {
  getRandomValues(a) { const b = view(a); if (b && /Float|DataView/.test(a[Symbol.toStringTag])) throw new DOMException('The provided value is not an integer array.', 'TypeMismatchError'); if (!b) throw new TypeError('The provided value is not an integer array.'); if (b.length > 65536) throw new DOMException('The requested length exceeds 65536 bytes.', 'QuotaExceededError'); b.set($.random(b.length)); return a; }
  randomUUID() { const b = $.random(16); b[6] = b[6] & 15 | 64; b[8] = b[8] & 63 | 128; const h = Array.from(b, x => x.toString(16).padStart(2, '0')).join(''); return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20)}`; }
}
const crypto = new Crypto();
getters(window, { crypto: () => crypto });
expose(Crypto);

const counts = {}, timers = {};
let indent = '';
const quotedText = JSON.stringify;
const inspect = (v, depth = 0, seen = []) => {
  if (typeof v === 'string') return depth ? quotedText(v) : v;
  if (typeof v === 'function') return depth ? `ƒ ${v.name}` : String(v);
  if (typeof v !== 'object' || v === null) return typeof v === 'bigint' ? v + 'n' : Object.is(v, -0) ? '-0' : String(v);
  if (v instanceof Error) return String(v.stack || v);
  if ($.isNode(v)) return v.nodeType === 1 ? v.cloneNode(false).outerHTML : v.nodeName;
  if (seen.includes(v)) return '[Circular]';
  if (depth > 3) return Array.isArray(v) ? '[…]' : '{…}';
  const next = [...seen, v], inner = x => inspect(x, depth + 1, next);
  try {
    if (Array.isArray(v)) return '[' + v.slice(0, 100).map(inner).join(', ') + (v.length > 100 ? ', …' : '') + ']';
    if (v instanceof Date) return v.toISOString();
    if (v instanceof RegExp) return String(v);
    if (v instanceof Map) return `Map(${v.size}) {` + [...v].slice(0, 50).map(([k, x]) => `${inner(k)} => ${inner(x)}`).join(', ') + '}';
    if (v instanceof Set) return `Set(${v.size}) {` + [...v].slice(0, 50).map(inner).join(', ') + '}';
    const name = v.constructor && v.constructor !== Object ? v.constructor.name + ' ' : '';
    return name + '{' + Object.keys(v).slice(0, 50).map(k => `${/^[\w$]+$/.test(k) ? k : quotedText(k)}: ${inner(v[k])}`).join(', ') + '}';
  } catch { return Object.prototype.toString.call(v); }
};
const format = a => {
  if (typeof a[0] === 'string' && a.length > 1 && /%[sdifoOc]/.test(a[0])) {
    let i = 1;
    const s = a[0].replace(/%([sdifoOc%])/g, (m, c) => { if (c === '%') return '%'; if (i >= a.length) return m; const v = a[i++]; return c === 'c' ? '' : c === 'd' || c === 'i' ? String(parseInt(v)) : c === 'f' ? String(parseFloat(v)) : inspect(v, c === 's' ? 0 : 1); });
    a = [s, ...a.slice(i)];
  }
  return indent + a.map(v => inspect(v)).join(' ');
};
const log = level => (...a) => { $.log(level, format(a)); };
define('console', {
  log: log('log'), info: log('info'), debug: log('debug'), warn: log('warn'), error: log('error'), dir: log('log'), dirxml: log('log'), table: log('log'), trace: log('log'),
  group(...a) { if (a.length) this.log(...a); indent += '  '; }, groupCollapsed(...a) { this.group(...a); }, groupEnd() { indent = indent.slice(2); },
  assert(c, ...a) { if (!c) $.log('error', 'Assertion failed: ' + format(a)); },
  count(l = 'default') { counts[l] = (counts[l] || 0) + 1; $.log('log', `${l}: ${counts[l]}`); }, countReset(l = 'default') { delete counts[l]; },
  time(l = 'default') { timers[l] = now(); }, timeLog(l = 'default') { $.log('log', `${l}: ${(now() - timers[l]).toFixed(2)} ms`); }, timeEnd(l = 'default') { if (l in timers) { this.timeLog(l); delete timers[l]; } },
  clear() {}, profile() {}, profileEnd() {}, timeStamp() {}, createTask: () => ({ run: f => f() }),
});

// ---- Languages ----

// Only as much as pages commonly use; numbers and dates come from the engine.
const { toLocaleString: showNumber } = Number.prototype, { toLocaleString: showDate, toLocaleDateString: showDay } = Date.prototype;
const TAG = /^([a-z]{2,3}|[a-z]{5,8})(-[a-z]{4})?(-([a-z]{2}|\d{3}))?(-([\da-z]{5,8}|\d[\da-z]{3}))*(-[\da-wy-z](-[\da-z]{2,8})+)*(-x(-[\da-z]{1,8})+)?$/i;
const localeOf = l => { const all = l === undefined || l === null ? [] : Array.isArray(l) ? l.map(String) : [String(l)]; for (const v of all) if (!TAG.test(v)) throw new RangeError(`Invalid language tag: ${v}`); return all.length ? all[0] : languages[0]; };
const DATE_PARTS = ['weekday', 'era', 'year', 'month', 'day', 'dayPeriod', 'hour', 'minute', 'second'];
const intl = (name, methods, defaults = () => ({})) => {
  const c = called(function Formatter(locale, options) {
    const o = Object.create(c.prototype);
    hidden(o, S, { locale: localeOf(locale), options: { ...defaults(options || {}), ...options } });
    for (const k of ['format', 'compare']) if (k in methods) hidden(o, k, methods[k].bind(o));
    return o;
  }, name);
  for (const k in methods) if (k !== 'format' && k !== 'compare') hidden(c.prototype, k, methods[k]);
  hidden(c.prototype, 'constructor', c);
  if (!methods.resolvedOptions) hidden(c.prototype, 'resolvedOptions', { resolvedOptions() { return { locale: this[S].locale, ...this[S].options }; } }.resolvedOptions);
  hidden(c, 'supportedLocalesOf', l => l === undefined ? [] : [].concat(l).map(localeOf));
  Object.defineProperty(c.prototype, Symbol.toStringTag, { value: 'Intl.' + name });
  return c;
};
const isHungarian = o => /^hu\b/i.test(o[S].locale);
const UNITS = { second: 'másodperc', minute: 'perc', hour: 'óra', day: 'nap', week: 'hét', month: 'hónap', quarter: 'negyedév', year: 'év' };
const PAST = { second: 'másodperccel', minute: 'perccel', hour: 'órával', day: 'nappal', week: 'héttel', month: 'hónappal', quarter: 'negyedévvel', year: 'évvel' };
const FUTURE = { second: 'másodperc múlva', minute: 'perc múlva', hour: 'óra múlva', day: 'nap múlva', week: 'hét múlva', month: 'hónap múlva', quarter: 'negyedév múlva', year: 'év múlva' };
const joined = (list, o, hu) => { const l = [...list].map(String), last = o.type === 'disjunction' ? hu ? 'vagy' : 'or' : hu ? 'és' : 'and'; return l.length < 2 ? l.join('') : l.length === 2 ? `${l[0]} ${last} ${l[1]}` : `${l.slice(0, -1).join(', ')}${hu ? '' : ','} ${last} ${l[l.length - 1]}`; };
const dateText = (o, d) => { const { options, locale } = o[S], v = d === undefined ? new Date() : new Date(d); if (isNaN(v)) throw new RangeError('Invalid time value'); const any = Object.keys(options).some(k => DATE_PARTS.includes(k) || /Style$/.test(k)); return any ? showDate.call(v, locale, options) : showDay.call(v, locale, options); };
const Intl = {
  NumberFormat: intl('NumberFormat', {
    format(n) { return showNumber.call(typeof n === 'bigint' ? Number(n) : +n, this[S].locale, this[S].options); },
    formatToParts(n) { return (this.format(n).match(/\d+|[^\d]/gu) || []).reduce((l, t) => { const seen = l.some(p => p.type === 'decimal'); l.push({ type: /\d/.test(t) ? seen ? 'fraction' : 'integer' : t === '-' ? 'minusSign' : t === '%' ? 'percentSign' : /[.,]/.test(t) ? 'decimal' : /\s/.test(t) ? 'group' : 'currency', value: t }); return l; }, []); },
  }, () => ({ style: 'decimal', numberingSystem: 'latn' })),
  DateTimeFormat: intl('DateTimeFormat', {
    format(d) { return dateText(this, d); },
    formatToParts(d) {
      const { options, locale } = this[S], v = d === undefined ? new Date() : new Date(d), text = dateText(this, d), names = {};
      const zone = options.timeZone ? { timeZone: options.timeZone } : {};
      const wanted = DATE_PARTS.filter(k => options[k]);
      for (const k of wanted.length ? wanted : ['year', 'month', 'day']) names[k] = showDate.call(v, locale, { ...zone, [k]: options[k] || 'numeric', ...(k === 'hour' ? { hour12: options.hour12 } : {}) }).replace(/[^\p{L}\d]+$/u, '').replace(/\s?[AP]M$/, '');
      return (text.match(/[\p{L}\d]+|[^\p{L}\d]+/gu) || []).map(value => { const k = Object.keys(names).find(k => names[k] === value || +names[k] === +value); if (k) delete names[k]; return { type: k || (/^[AP]M$/.test(value) ? 'dayPeriod' : 'literal'), value }; });
    },
    formatRange(a, b) { return `${dateText(this, a)} – ${dateText(this, b)}`; },
    resolvedOptions() { return { locale: this[S].locale, calendar: 'gregory', numberingSystem: 'latn', timeZone: $.zone, ...this[S].options }; },
  }),
  Collator: intl('Collator', { compare(a, b) { a = String(a); b = String(b); if (this[S].options.numeric) { const x = a.split(/(\d+)/), y = b.split(/(\d+)/); for (let i = 0; i < Math.min(x.length, y.length); i++) { const d = i % 2 ? x[i] - y[i] : x[i].localeCompare(y[i]); if (d) return d < 0 ? -1 : 1; } return Math.sign(x.length - y.length); } return this[S].options.sensitivity === 'base' ? a.toLowerCase().localeCompare(b.toLowerCase()) : a.localeCompare(b); } }, () => ({ usage: 'sort', sensitivity: 'variant' })),
  PluralRules: intl('PluralRules', { select(n) { if (this[S].options.type === 'ordinal') { if (isHungarian(this)) return n === 1 || n === 5 ? 'one' : 'other'; const a = n % 10, b = n % 100; return a === 1 && b !== 11 ? 'one' : a === 2 && b !== 12 ? 'two' : a === 3 && b !== 13 ? 'few' : 'other'; } return Math.abs(n) === 1 ? 'one' : 'other'; } }, () => ({ type: 'cardinal' })),
  RelativeTimeFormat: intl('RelativeTimeFormat', { format(n, unit) {
    unit = String(unit).replace(/s$/, ''); const past = n < 0 || Object.is(n, -0), v = showNumber.call(Math.abs(n), this[S].locale), hu = isHungarian(this);
    if (!(unit in UNITS)) throw new RangeError(`Invalid unit argument for format() '${unit}'`);
    if (this[S].options.numeric === 'auto') { const near = (hu ? { day: ['tegnap', 'ma', 'holnap'], year: ['előző év', 'ez az év', 'következő év'], month: ['előző hónap', 'ez a hónap', 'következő hónap'], week: ['múlt hét', 'ez a hét', 'következő hét'], second: [, 'most'] } : { day: ['yesterday', 'today', 'tomorrow'], year: ['last year', 'this year', 'next year'], month: ['last month', 'this month', 'next month'], week: ['last week', 'this week', 'next week'], second: [, 'now'] })[unit]; if (near && near[n + 1]) return near[n + 1]; }
    return hu ? past ? `${v} ${PAST[unit]} ezelőtt` : `${v} ${FUTURE[unit]}` : past ? `${v} ${unit}${Math.abs(n) === 1 ? '' : 's'} ago` : `in ${v} ${unit}${Math.abs(n) === 1 ? '' : 's'}`;
  }, formatToParts(n, unit) { return [{ type: 'literal', value: this.format(n, unit) }]; } }, () => ({ style: 'long', numeric: 'always' })),
  ListFormat: intl('ListFormat', { format(l) { return joined(l, this[S].options, isHungarian(this)); } }, () => ({ type: 'conjunction', style: 'long' })),
  DisplayNames: intl('DisplayNames', { of(code) { return String(code); } }),
  Segmenter: intl('Segmenter', { segment(text) { const word = this[S].options.granularity === 'word', re = word ? /[\p{L}\p{N}_']+|\s+|./gsu : /\r\n|\P{M}(?:\p{M}|\u200d\P{M}|[\ufe0f\u{1f3fb}-\u{1f3ff}])*|./gsu, l = [...String(text).matchAll(re)].map(m => ({ segment: m[0], index: m.index, input: text, ...(word ? { isWordLike: /[\p{L}\p{N}]/u.test(m[0]) } : {}) })); return { [Symbol.iterator]: () => l.values(), containing: i => l.find(s => i >= s.index && i < s.index + s.segment.length) }; } }, () => ({ granularity: 'grapheme' })),
  Locale: class Locale { constructor(t) { const v = localeOf(t).split('-'); this.baseName = v.join('-'); this.language = v[0].toLowerCase(); this.region = v.find((x, i) => i && /^([A-Z]{2}|\d{3})$/i.test(x)); this.script = v.find((x, i) => i && /^[A-Z]{4}$/i.test(x)); } maximize() { return this; } minimize() { return this; } toString() { return this.baseName; } },
  getCanonicalLocales: l => l === undefined ? [] : [].concat(l).map(localeOf),
  supportedValuesOf: () => [],
};
Object.defineProperty(Intl, Symbol.toStringTag, { value: 'Intl', configurable: true });
define('Intl', Intl);

// ---- What Rust calls ----

const CLASSES = { textInput: window.TextEvent, click: PointerEvent, auxclick: PointerEvent, contextmenu: PointerEvent, dblclick: MouseEvent, wheel: window.WheelEvent, input: window.InputEvent, beforeinput: window.InputEvent, submit: window.SubmitEvent, paste: window.ClipboardEvent, copy: window.ClipboardEvent, cut: window.ClipboardEvent };
const classOf = type => CLASSES[type] || (/^mouse/.test(type) ? MouseEvent : /^pointer/.test(type) ? PointerEvent : /^key/.test(type) ? window.KeyboardEvent : /^(focus|blur)/.test(type) ? window.FocusEvent : /^animation/.test(type) ? window.AnimationEvent : /^transition/.test(type) ? window.TransitionEvent : Event);
// Sends an event and says whether the default action is allowed.
$.fire = (target, type, init) => {
  const isCounted = COUNTS.has(type); if (isCounted) COUNTS.set(type, COUNTS.get(type) + 1); if (type === 'scroll' || /^(key|pointer)down$/.test(type)) touched = true;
  const e = trust(new (classOf(type))(type, init));
  if (init && 'clientX' in init) e[S].view = window;
  if (init && init.pasted) { const [text, html, png] = init.pasted, d = e[S].clipboardData = new DataTransfer(); if (text !== null) d.setData('text/plain', text); if (html !== null) d.setData('text/html', html); if (png) d.items.add(new File([png], 'image.png', { type: 'image/png' })); }
  const from = isCounted ? now() : 0; try { return type === 'click' ? clickOn(target, e) : dispatch(target, e, true); } finally { if (isCounted && !$.worker) timed(e, from); }
};
// Boxes change before the handlers run, and back if one of them objects.
const clickOn = (t, e) => {
  const trusted = e[S].trusted;
  if (t.disabled && t.form !== undefined) return false;
  const box = t.localName === 'input' && /^(checkbox|radio)$/.test(t.type) ? t : null;
  const before = box && (box.type === 'radio' ? radios(box).find(r => r.checked) || null : box.checked);
  if (box) box.checked = box.type === 'radio' ? true : !before;
  const go = dispatch(t, e, trusted);
  if (box) {
    if (!go) { if (box.type === 'radio') { box.checked = false; if (before) before.checked = true; } else box.checked = before; }
    else if (box.isConnected && (box.type === 'radio' ? before !== box : true)) changed(box, trusted);
    return false;
  }
  if (go) activate(t, e);
  return go;
};
// Leaving a field tells of what was typed since then.
const known = e => { if (e[CACHE] && 'typed' in e[CACHE]) e[CACHE].typed = e.value; };
const changed = (e, trusted) => { known(e); if (trusted) usedOnce(e); for (const t of ['input', 'change']) { const x = new Event(t, { bubbles: true, composed: t === 'input' }); x[S].trusted = trusted; dispatch(e, x, trusted); } };
$.chosen = e => changed(e, true);

// ---- The list of a `<select>` ----

// It is an element of the page, but only the mouse and the keyboard of the
// user reach it: scripts are not told what happens in there.
let CHOICE = null;
const pickOption = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'selectedIndex').set, attachRoot = Element.prototype.attachShadow;
const closeChoice = () => { if (!CHOICE) return; const { host } = CHOICE; CHOICE = null; $.choice(null); host.remove(); for (const t of ['scroll', 'resize', 'blur']) window.removeEventListener(t, leaveChoice, true); };
const leaveChoice = e => { if (CHOICE && e.target !== CHOICE.host) closeChoice(); };
$.openChoice = s => {
  const again = CHOICE && CHOICE.s === s; closeChoice(); if (again || s.multiple || s.size > 1 || s.disabled || !s.options.length) return;
  const r = s.getBoundingClientRect(), look = getComputedStyle(s), host = doc.createElement('div'), root = attachRoot.call(host, { mode: 'closed' }), list = doc.createElement('div'), css = doc.createElement('style'), items = [];
  const solid = c => /^rgba\(.*, 0\)$/.test(c) ? '' : c, ground = solid(look.backgroundColor) || '#fff';
  css.textContent = `:host{all:initial!important;position:fixed!important;left:0!important;top:0!important;z-index:2147483647!important;display:block!important}.l{box-sizing:border-box;position:absolute;overflow:auto;border:1px solid #767676;box-shadow:0 3px 10px #0005;cursor:default;user-select:none;white-space:pre}.i{padding:0 10px 0 6px;line-height:1.55;min-height:1.55em}.g{font-weight:bold}.n{padding-left:20px}.x{opacity:.45}.o{background:#1967d2!important;color:#fff!important}`;
  list.className = 'l'; list.style.cssText = `min-width:${r.width}px;background:${ground};color:${look.color};font:${look.fontStyle} ${look.fontWeight} ${look.fontSize} ${look.fontFamily}`;
  const line = (text, name, o) => { const i = doc.createElement('div'); i.className = 'i ' + name; i.textContent = text || ' '; list.append(i); if (o) { const c = getComputedStyle(o); if (solid(c.backgroundColor)) i.style.background = c.backgroundColor; if (c.color !== look.color) i.style.color = c.color; } return i; };
  const add = (o, inner, off) => { if (getComputedStyle(o).display === 'none' || o.hidden) return; const no = off || o.disabled; items.push({ o, no, e: line(o.label || o.text, (inner ? 'n' : '') + (no ? ' x' : ''), o) }); };
  for (const c of s.children) if (c.localName === 'option') add(c); else if (c.localName === 'optgroup' && getComputedStyle(c).display !== 'none') { line(c.label, 'g' + (c.disabled ? ' x' : '')); for (const o of c.children) if (o.localName === 'option') add(o, true, c.disabled); } else if (c.localName === 'hr') { const h = line('', ''); h.style.cssText = 'min-height:0;height:1px;margin:4px 0;background:#ccc'; }
  if (!items.length) return;
  root.append(css, list); hang(s, host, list); $.choice(host); CHOICE = { s, host, list, items, now: -1, typed: '', when: 0 }; point(items.findIndex(i => i.o === s.options[s.selectedIndex]), true);
};
// In front of everything: inside of what is in front already.
const hang = (s, host, list) => {
  const r = s.getBoundingClientRect(); let up = doc.documentElement; for (let p = s; p; p = p.parentNode || p.host) if (p === FULL.e || p.nodeType === 1 && (p.localName === 'dialog' && p.open || p.hasAttribute('popover'))) { up = p; break; }
  up.append(host);
  const below = window.innerHeight - r.bottom - 4, above = r.top - 4, high = list.offsetHeight, down = high <= below || below >= above, room = Math.max(60, Math.min(down ? below : above, 520)), h = Math.min(high, room), at = host.getBoundingClientRect();
  Object.assign(list.style, { maxHeight: room + 'px', left: Math.max(0, Math.min(r.left, window.innerWidth - list.offsetWidth)) - at.left + 'px', top: (down ? r.bottom : r.top - h) - at.top + 'px' });
  for (const t of ['scroll', 'resize', 'blur']) window.addEventListener(t, leaveChoice, true);
};
const point = (i, show) => {
  const c = CHOICE, old = c.items[c.now], it = c.items[i]; if (!it || i === c.now) return; if (old) old.e.classList.remove('o'); c.now = i; it.e.classList.add('o');
  if (show) { const { list } = c, y = it.e.offsetTop; if (y < list.scrollTop) $.scrollTo(list, undefined, y); else if (y + it.e.offsetHeight > list.scrollTop + list.clientHeight) $.scrollTo(list, undefined, y + it.e.offsetHeight - list.clientHeight); }
};
// A click into a list that is always open.
const PICKED = new WeakMap();
$.pickOption = (s, t, many, range) => {
  const o = t.closest('option'); if (!o || o.disabled || s.disabled) return;
  const all = [...s.options], was = all.map(x => x.selected), i = all.indexOf(o), from = all.indexOf(PICKED.get(s));
  if (!s.multiple) o.selected = true;
  else if (range && from >= 0) all.forEach((x, j) => { x.selected = j >= Math.min(i, from) && j <= Math.max(i, from) && !x.disabled; });
  else if (many) o.selected = !o.selected; else all.forEach(x => { x.selected = x === o; });
  if (!range) PICKED.set(s, o); if (all.some((x, j) => x.selected !== was[j])) changed(s, true);
};
const takeOption = () => { const { s, items, now } = CHOICE, it = items[now]; closeChoice(); if (!it || it.no) return; const i = Array.prototype.indexOf.call(s.options, it.o); if (i >= 0 && i !== s.selectedIndex) { pickOption.call(s, i); changed(s, true); } };
// Whether the page must not see it.
$.choiceMouse = (e, kind) => {
  if (!e) { const { s } = CHOICE; closeChoice(); return s; }
  if (CHOICE.panel) { CHOICE.panel(e, kind); return null; }
  const i = CHOICE.items.findIndex(i => i.e === e || i.e.contains(e)); if (i >= 0 && !CHOICE.items[i].no) { point(i); if (kind === 'up' && CHOICE.moved) takeOption(); }
  if (kind !== 'up' && CHOICE) CHOICE.moved = true; return null;
};
$.choiceKey = (key, text) => {
  if (CHOICE.panel) { if (key === 'Escape' || key === 'Enter' || key === 'Tab') { closeChoice(); return true; } return $.fieldKey(CHOICE.s, key, text); }
  const c = CHOICE, n = c.items.length, step = (from, by) => { for (let i = from; i >= 0 && i < n; i += by) if (!c.items[i].no) { point(i, true); return; } };
  if (key === 'ArrowDown' || key === 'ArrowRight') step(c.now + 1, 1); else if (key === 'ArrowUp' || key === 'ArrowLeft') step(c.now - 1, -1); else if (key === 'Home' || key === 'PageUp') step(0, 1); else if (key === 'End' || key === 'PageDown') step(n - 1, -1);
  else if (key === 'Enter' || key === 'Tab' || key === ' ' && !c.typed) takeOption(); else if (key === 'Escape') closeChoice();
  else if (text) { const t = now(); c.typed = (t - c.when > 1000 ? '' : c.typed) + text.toLowerCase(); c.when = t; const i = c.items.findIndex(i => !i.no && i.e.textContent.trim().toLowerCase().startsWith(c.typed)); if (i >= 0) point(i, true); }
  return true;
};
// ---- Fields that are not only text ----
let CHOOSING = null, SLIDING = null;
const chooseFiles = e => { if (!$.activeNow()) return; CHOOSING = e; $.chooseFiles(e.accept, e.multiple); };
$.filesChosen = list => {
  const e = CHOOSING; CHOOSING = null; if (!e) return;
  if (!list.length) { dispatch(e, trust(new Event('cancel', { bubbles: true })), true); return; }
  takeFiles(e, filesFrom(list)); changed(e, true);
};
const filesFrom = list => list.map(([name, type, lastModified, bytes]) => new File([bytes], name, { type, lastModified }));
// Files were let go over an element. It gets them if it says in `dragover`
// that it wants them; a field for files always does.
$.dropped = (e, x, y, list) => {
  const data = new DataTransfer(), files = filesFrom(list); for (const f of files) data.items.add(f); data.effectAllowed = 'all';
  const send = type => !dispatch(e, trust(new DragEvent(type, { bubbles: true, cancelable: true, composed: true, clientX: x, clientY: y, screenX: x, screenY: y, dataTransfer: data })), true);
  send('dragenter'); if (send('dragover')) { send('drop'); return; } send('dragleave');
  const i = e.localName === 'label' ? e.control : e; if (i && i.localName === 'input' && i.type === 'file' && !i.disabled) { takeFiles(i, i.multiple ? files : files.slice(0, 1)); changed(i, true); }
};
const fireAt = (e, type) => { if (type === 'change') { known(e); usedOnce(e); } dispatch(e, trust(new Event(type, { bubbles: true, composed: type === 'input' })), true); };
const setBy = (e, v) => { const old = e.value; e.value = v; if (e.value === old) return false; typed.add(e); return true; };
// Whether the mouse holds a slider now.
$.slide = (e, x, kind, y) => {
  if (kind === 'grip') {
    const r = e.getBoundingClientRect(), c = getComputedStyle(e); if (x < r.right - 16 || y < r.bottom - 16) return false;
    SLIDING = { e, x, y, w: parseFloat(c.width), h: parseFloat(c.height), grip: c.resize }; return true;
  }
  if (SLIDING && SLIDING.grip) {
    const { w, h, grip } = SLIDING; e = SLIDING.e; if (kind === 'up') { SLIDING = null; return false; }
    if (!/^(vertical|block)$/.test(grip)) e.style.width = Math.max(0, Math.round(w + x - SLIDING.x)) + 'px'; if (!/^(horizontal|inline)$/.test(grip)) e.style.height = Math.max(0, Math.round(h + y - SLIDING.y)) + 'px'; return true;
  }
  if (kind === 'down') { if (e.type !== 'range' || e.disabled) return false; SLIDING = { e, from: e.value }; } if (!SLIDING) return false;
  const s = SLIDING; e = s.e;
  if (kind === 'up') { SLIDING = null; if (e.value !== s.from) fireAt(e, 'change'); return false; }
  const r = e.getBoundingClientRect(), k = KINDS.number, lo = limit(e, k, 'min') || 0, top = limit(e, k, 'max'), hi = isNaN(top) ? 100 : top, f = Math.max(0, Math.min(1, (x - r.left - 8) / Math.max(1, r.width - 16)));
  if (setBy(e, String(lo + (hi - lo) * (getComputedStyle(e).direction === 'rtl' ? 1 - f : f)))) fireAt(e, 'input'); return true;
};
const DIGITS = { date: [4, 2, 2], month: [4, 2], week: [4, 2], time: [2, 2], 'datetime-local': [4, 2, 2, 2, 2] };
const DRAFTS = new WeakMap(), draft = (e, d) => { if (d) DRAFTS.set(e, d); else DRAFTS.delete(e); $.shown(e, 'draft', d ? dated(e.type, d) : null); };
// Digits in the order in which they are typed, with what goes between.
const dated = (t, d) => { const out = []; for (const n of DIGITS[t]) { if (!d) break; out.push(d.slice(0, n)); d = d.slice(n); } return t === 'time' ? out.join(':') : t === 'week' ? out.join('-W') : out.slice(0, 3).join('-') + (out[3] ? 'T' + out.slice(3).join(':') : ''); };
// Whether the key was for this field.
$.fieldKey = (e, key, text) => {
  const t = e.type, k = kindOf(e); if (!k || e.disabled || e.readOnly) return false;
  const go = v => { if (setBy(e, v)) { fireAt(e, 'input'); fireAt(e, 'change'); } return true; }, step = n => { if (!stepOf(e, k)) return go(k.write(k.read(e.value) + n)); const old = e.value; stepBy(e, n); if (e.value !== old) { typed.add(e); fireAt(e, 'input'); fireAt(e, 'change'); } return true; };
  if (key === 'ArrowUp') { draft(e, ''); return step(1); } if (key === 'ArrowDown') { draft(e, ''); return step(-1); }
  if (t === 'number') return false;
  if (t === 'range') {
    const lo = limit(e, k, 'min') || 0, top = limit(e, k, 'max'), hi = isNaN(top) ? 100 : top, by = f => go(String(+e.value + (hi - lo) * f));
    return key === 'ArrowRight' ? step(1) : key === 'ArrowLeft' ? step(-1) : key === 'PageUp' ? by(.1) : key === 'PageDown' ? by(-.1) : key === 'Home' ? go(String(lo)) : key === 'End' ? go(String(hi)) : false;
  }
  if (key === 'Backspace' || key === 'Delete') { const d = DRAFTS.get(e); if (d) draft(e, key === 'Delete' ? '' : d.slice(0, -1)); else go(''); return true; }
  if (key === ' ' || key === 'F4') { showPanel(e); return true; }
  if (!/^\d$/.test(text || '')) return false;
  const all = DIGITS[t].reduce((a, b) => a + b), d = (DRAFTS.get(e) || '') + text; if (d.length < all) { draft(e, d); return true; }
  const v = dated(t, d); draft(e, ''); return isNaN(k.read(v)) ? true : go(v);
};
$.fieldMouse = e => { if (DIGITS[e.type] && !e.disabled && !e.readOnly) showPanel(e); };
const MONTHS = ['január', 'február', 'március', 'április', 'május', 'június', 'július', 'augusztus', 'szeptember', 'október', 'november', 'december'];
// A calendar, hours and minutes, or colours, below their field.
const showPanel = s => {
  const t = s.type; if (t === 'file') return chooseFiles(s); if (t !== 'color' && !DIGITS[t]) return;
  const again = CHOICE && CHOICE.s === s; closeChoice(); if (again) return;
  const host = doc.createElement('div'), root = attachRoot.call(host, { mode: 'closed' }), list = doc.createElement('div'), css = doc.createElement('style'), acts = new Map();
  css.textContent = `:host{all:initial!important;position:fixed!important;left:0!important;top:0!important;z-index:2147483647!important;display:block!important}.l{box-sizing:border-box;position:absolute;overflow:auto;padding:8px;border:1px solid #767676;border-radius:4px;box-shadow:0 3px 10px #0005;background:#fff;color:#000;font:13px Arial,sans-serif;cursor:default;user-select:none}.h{display:flex;align-items:center;margin-bottom:6px;font-weight:bold}.h>:nth-child(3){flex:1;text-align:center;min-width:130px}.g{display:grid;gap:2px}.b{padding:5px 0;min-width:28px;text-align:center;border-radius:3px}.b:hover{background:#e3eefb}.f{color:#888}.n{color:#bbb}.b.o{background:#0075ff;color:#fff}.c.o{outline:2px solid #0075ff}.w{color:#666;text-align:center;font-size:11px;padding:2px 0}.c{width:20px;height:20px}.c:hover{outline:2px solid #000}.u{color:#0060df;padding:6px 4px 0;text-align:center}`;
  list.className = 'l';
  const k = KINDS[t], put = (to, cls, text, act) => { const d = doc.createElement('div'); d.className = cls; if (text !== '') d.textContent = text; to.append(d); if (act) acts.set(d, act); return d; }, grid = n => { const g = put(list, 'g', ''); g.style.gridTemplateColumns = `repeat(${n}, auto)`; return g; };
  const take = (v, stay) => { draft(s, ''); if (setBy(s, v)) { fireAt(s, 'input'); fireAt(s, 'change'); } if (stay) draw(); else closeChoice(); };
  const fits = v => { const lo = limit(s, k, 'min'), hi = limit(s, k, 'max'), n = k.read(v); return !(n < lo || n > hi); };
  const today = dayText(Date.now() - new Date().getTimezoneOffset() * 6e4), at = s.value || today; let y = +at.slice(0, 4), m = t === 'week' && s.value ? new Date(k.read(at) + 3 * DAY).getUTCMonth() : +at.slice(5, 7) - 1; if (!(m >= 0 && m < 12)) m = 0;
  const times = () => {
    const [h, n] = (t === 'time' ? s.value : s.value.slice(11)).split(':'), day = t === 'time' ? '' : (s.value.slice(0, 10) || today) + 'T';
    put(list, 'w', 'óra'); const a = grid(12); for (let i = 0; i < 24; i++) put(a, 'b' + (h && +h === i ? ' o' : ''), two(i), () => take(`${day}${two(i)}:${n || '00'}`, true));
    put(list, 'w', 'perc'); const b = grid(12); for (let i = 0; i < 60; i += 5) put(b, 'b' + (n && +n === i ? ' o' : ''), two(i), () => take(`${day}${h || '00'}:${two(i)}`));
  };
  const draw = () => {
    list.textContent = ''; acts.clear();
    if (t === 'color') { const g = grid(12), now = s.value; const cell = c => { const d = put(g, 'c' + (c === now ? ' o' : ''), '', () => take(c)); d.style.background = c; d.style.borderRadius = 0; }, hex = (h, l) => '#' + [0, 8, 4].map(n => { const q = (n + h / 30) % 12; return Math.round(255 * (l - Math.min(l, 1 - l) * Math.max(-1, Math.min(q - 3, 9 - q, 1)))).toString(16).padStart(2, '0'); }).join('');
      for (let i = 0; i < 12; i++) cell('#' + Math.round(i * 255 / 11).toString(16).padStart(2, '0').repeat(3)); for (const l of [.9, .8, .7, .6, .5, .4, .3, .2]) for (let i = 0; i < 12; i++) cell(hex(i * 30, l)); return; }
    if (t === 'time') return times();
    const head = put(list, 'h', ''), turn = n => () => { const q = y * 12 + m + n; if (q >= 12) { y = Math.floor(q / 12); m = q % 12; draw(); } };
    put(head, 'b', '«', turn(-12)); const back = put(head, 'b', '‹', turn(-1)); put(head, '', t === 'month' ? `${y}.` : `${y}. ${MONTHS[m]}`); const on = put(head, 'b', '›', turn(1)); put(head, 'b', '»', turn(12)); if (t === 'month') back.style.visibility = on.style.visibility = 'hidden';
    if (t === 'month') { const g = grid(3); MONTHS.forEach((n, i) => { const v = `${two(y, 4)}-${two(i + 1)}`, ok = fits(v); const d = put(g, 'b' + (v === s.value ? ' o' : ok ? '' : ' n'), n, ok && (() => take(v))); d.style.padding = '7px 10px'; }); return; }
    const g = grid(7), first = dayOf(y, m + 1, 1), start = first - (new Date(first).getUTCDay() + 6) % 7 * DAY; for (const n of ['H', 'K', 'Sze', 'Cs', 'P', 'Szo', 'V']) put(g, 'w', n);
    for (let i = 0; i < 42; i++) { const at = start + i * DAY, day = dayText(at), v = t === 'week' ? k.write(at - (new Date(at).getUTCDay() + 6) % 7 * DAY) : t === 'date' ? day : `${day}T${s.value.slice(11) || '00:00'}`, ok = fits(v), is = t === 'week' ? v === s.value : s.value.slice(0, 10) === day; const d = put(g, 'b' + (is ? ' o' : !ok ? ' n' : new Date(at).getUTCMonth() !== m ? ' f' : ''), new Date(at).getUTCDate(), ok && (() => take(v, t === 'datetime-local'))); if (day === today && !is) d.style.fontWeight = 'bold'; }
    if (t === 'datetime-local') times(); else put(list, 'u', 'Törlés', () => take(''));
  };
  draw(); root.append(css, list); hang(s, host, list); $.choice(host); CHOICE = { s, host, list, items: [], panel: (e, kind) => { if (kind !== 'up') return; for (let n = e; n && n !== list; n = n.parentNode) { const f = acts.get(n); if (f) { f(); return; } } } };
};
// The default action of a click.
const activate = (t, e) => {
  // What is shown inside of a link or button belongs to it, no matter whose
  // shadow tree it comes from.
  for (let n = t; n; n = outwards(n)) {
    if (n.nodeType === 11 && !e.composed) return;
    if (n.nodeType !== 1) continue;
    const tag = n.localName;
    if (tag === 'label') { const c = n.control; if (c && !c.contains(t) && c !== t) { if (e.isTrusted) $.focus(c, true); c.click(); } return; }
    if ((tag === 'a' || tag === 'area') && n.hasAttribute('href')) {
      const u = $.url(n.getAttribute('href').trim(), doc.baseURI);
      if (!u) return;
      if (u[2] === 'javascript:') return runUrl(u[0]);
      return follows(u[0], e.ctrlKey || e.metaKey || e.button === 1, n, e);
    }
    if (tag === 'button' || tag === 'input') {
      if (n.disabled) return;
      const f = n.form;
      if (f && (n.type === 'submit' || n.type === 'image')) submitForm(f, n);
      else if (f && n.type === 'reset') f.reset();
      else if (n.type === 'file') chooseFiles(n);
      else if (n.type === 'color') { if ($.activeNow()) showPanel(n); }
      else order(n);
      return;
    }
    if (tag === 'summary' && n.parentNode && n.parentNode.localName === 'details') { n.parentNode.open = !n.parentNode.open; return; }
    if (tag === 'select' || tag === 'textarea') { return; }
  }
};
// Only what the user typed can be too long or too short.
$.edited = e => { typed.add(e); judged(e); };
const submitForm = (f, by) => {
  if (!f.isConnected) return;
  if (!f.noValidate && !(by && by.formNoValidate) && !f.reportValidity()) return;
  const e = trust(new SubmitEvent('submit', { bubbles: true, cancelable: true, submitter: by }));
  if (!dispatch(f, e)) return;
  if (f.method === 'dialog') { const d = f.closest('dialog'); if (d) d.close(by && by.value || undefined); return; }
  const own = (n, m) => by && by.getAttribute && by.hasAttribute(n) ? by.getAttribute(n) : f.getAttribute(m) || '';
  // Files are only here, and `formdata` may add more.
  if (own('formmethod', 'method').trim().toLowerCase() === 'post' && own('formenctype', 'enctype').trim().toLowerCase() === 'multipart/form-data') { const [body, type] = pack(new FormData(f, by || undefined)); sends(f, by || f, body, type); return; }
  sends(f, by || f);
};
$.enter = e => {
  const f = e.form;
  changedText(e);
  if (!f) return;
  const by = Array.prototype.find.call(f.elements, x => /^(submit|image)$/.test(x.type));
  if (by) { if (!by.disabled) by.click(); } else submitForm(f, null);
};
const changedText = e => { if (e[CACHE] && 'typed' in e[CACHE]) { const v = e[CACHE].typed; delete e[CACHE].typed; if (v !== e.value) usedOnce(e); if (v !== e.value) dispatch(e, trust(new Event('change', { bubbles: true })), true); } };
// Who goes into a frame leaves the window, which hears of it below.
$.focusLeft = (from, to) => {
  if (DRAFTS.has(from)) draft(from, '');
  changedText(from);
  if (isFrame(to)) to = null;
  if (!isFrame(from) && !isAway()) { sendFocus(from, 'blur', to, false); sendFocus(from, 'focusout', $.focused() ? null : to, true); }
  if (!$.focused()) editFocus(null);
};
$.focusCame = (from, to) => {
  if ('selectionStart' in to) { cached(to, 'typed', () => to.value); to[CACHE].typed = to.value; }
  if (isFrame(from)) from = null;
  if (!isFrame(to) && !isAway()) { sendFocus(to, 'focus', from, false); if ($.focused() === to) sendFocus(to, 'focusin', from, true); }
  editFocus($.focused());
};
const sendFocus = (t, type, related, bubbles) => { if (t) dispatch(t, trust(new FocusEvent(type, { relatedTarget: related, bubbles, composed: true })), true); }, isFrame = e => e && /^i?frame$/.test(e.localName),
  // Without the keyboard elements only learn of it once the window has it again.
  isAway = () => !$.hasFocus() && window.top === window;
$.windowFocus = on => {
  const e = $.focused(), t = isFrame(e) ? null : e, all = on ? [[window, 'focus'], [t, 'focus'], [t, 'focusin', true]] : [[t, 'blur'], [t, 'focusout', true], [window, 'blur']];
  for (const [o, type, bubbles = false] of all) sendFocus(o, type, null, bubbles);
};
$.error = report;
$.rejection = (promise, reason) => { const e = trust(new PromiseRejectionEvent('unhandledrejection', { promise, reason, cancelable: true })); if (dispatch(window, e)) $.log('error', 'Uncaught (in promise) ' + inspect(reason)); };
let isRevealed = false;
$.runFrame = time => {
  if (!isRevealed && doc.readyState !== 'loading') { isRevealed = true; dispatch(window, trust(new PageRevealEvent('pagereveal')), true); }
  if (frames.size) { const all = frames; frames = new Map(); for (const [id, f] of all) if (all.has(id)) { try { f(time); } catch (x) { report(x); } $.jobs(); } }
};
$.afterLayout = () => {
  if (lights.used()) lights('send')(); paintedNow(); lookForLargest(); if (ANSWERED.length) $.task(() => answered(true));
  for (const o of [...resizing]) { ResizeObserver.check(o); $.jobs(); }
  for (const o of [...intersecting]) { IntersectionObserver.check(o); $.jobs(); }
  if (EDIT.shown) showCaret();
  return frames.size > 0;
};

// ---- Text of the page that the user can change ----

const EDIT = { undo: [], redo: [], last: null, shown: '', x: null, own: false, scripted: false, design: false };
const isPlain = n => n.getAttribute('contenteditable').toLowerCase() === 'plaintext-only';
// The outermost element around a node that can be changed as a whole.
const hostOf = n => {
  let host = null;
  for (let e = n && (n.nodeType === 1 ? n : n.parentElement); e; e = e.parentElement) {
    const v = e.getAttribute('contenteditable');
    if (v === null) continue; if (v.toLowerCase() === 'false') return host; host = e;
  }
  return host || (EDIT.design && n && n.ownerDocument === doc ? doc.body : null);
};
const isAtom = n => n.nodeType === 1 && (/^(img|video|audio|canvas|svg|iframe|input|button|select|textarea|hr|object|embed)$/.test(n.localName) || /^false$/i.test(n.getAttribute('contenteditable') || ''));
const isBreak = n => n.nodeType === 1 && n.localName === 'br';
const isBlock = n => !/^(inline|contents|none|ruby)/.test(getComputedStyle(n).display);
const blockAt = (host, n) => { let e = n.nodeType === 1 && !isBreak(n) && !isAtom(n) ? n : n.parentElement; while (e !== host && !isBlock(e)) e = e.parentElement; return e; };
const lengthOf = n => n.nodeType === 1 ? $.count(n) : n.data.length;
// The next text, line break or thing in a tree; only what is seen counts.
const leaf = (root, n, i, ahead) => {
  for (let steps = 0; steps < 1e5; steps++) {
    let c = n.nodeType === 1 ? n.childNodes[ahead ? i : i - 1] : null;
    if (n.nodeType === 3 && steps === 0 && (ahead ? i < n.length : i > 0)) return n;
    while (c) {
      if (isAtom(c) || isBreak(c)) return c;
      if (c.nodeType === 3) { if (c.length && (/[^ \t\n\r\f]/.test(c.data) || $.caretIn(c, 0))) return c; break; }
      const inside = c.nodeType === 1 && (ahead ? c.firstChild : c.lastChild);
      if (!inside) break; n = c; c = inside;
    }
    if (c) n = c;
    if (n === root) return null;
    let next = c && c.parentNode === n ? c : n;
    while (!(ahead ? next.nextSibling : next.previousSibling)) { next = next.parentNode; if (!next || next === root) return null; }
    n = next.parentNode; i = indexOf(next) + (ahead ? 1 : 0);
  }
  return null;
};
// Where the cursor is: left, top and height in the window.
const caretRect = (host, n, i) => {
  const of = (t, k) => { const r = $.caretIn(t, k); if (!r) return null; if (!r[3]) return r; const e = blockAt(host, t); return [insideOf(e)[0], r[1] + r[3] * lineOf(e), r[2]]; };
  const edge = (e, right) => { const r = e.getBoundingClientRect(); return [right ? r.right : r.left, r.top, r.height]; };
  if (n.nodeType === 3) { const r = of(n, i); if (r) return r; [n, i] = [n.parentNode, indexOf(n)]; }
  const block = blockAt(host, n), next = leaf(block, n, i, true);
  let breaks = 0, at = leaf(block, n, i, false);
  for (; at && isBreak(at); at = leaf(block, at.parentNode, indexOf(at), false)) breaks++;
  if (next && !isBreak(next) && (breaks || !at)) return isAtom(next) ? edge(next, false) : of(next, 0) || edge(block, false);
  const [x, y] = insideOf(block), h = lineOf(block);
  if (!at) return [x, y + breaks * h, h];
  const r = (isAtom(at) ? edge(at, true) : of(at, at.length)) || [x, y, h];
  return breaks ? [x, r[1] + breaks * Math.max(h, r[2]), r[2]] : r;
};
const insideOf = e => {
  const r = e.getBoundingClientRect(), c = getComputedStyle(e), n = k => parseFloat(c[k]) || 0, left = r.left + n('borderLeftWidth') + n('paddingLeft'), right = r.right - n('borderRightWidth') - n('paddingRight');
  const end = /^(right|end)$/.test(c.textAlign) !== (c.direction === 'rtl' && c.textAlign === 'start');
  return [c.textAlign === 'center' ? (left + right) / 2 : end ? right : left, r.top + n('borderTopWidth') + n('paddingTop')];
};
const lineOf = e => { const c = getComputedStyle(e); return parseFloat(c.lineHeight) || 1.2 * parseFloat(c.fontSize) || 16; };
// Whose text the user changes now, and where the cursor is.
const editing = () => {
  const s = chosen.range && chosen.range[RANGE]; if (!s) return null;
  const host = hostOf(chosen.back ? s.a : s.b); if (!host || !(s.a === s.b || hostOf(chosen.back ? s.b : s.a) === host)) return null;
  const f = $.focused(); return f === host || f && host.contains(f) || host === doc.body ? host : null;
};
const spotNow = () => { const s = chosen.range[RANGE]; return chosen.back ? [s.a, s.i] : [s.b, s.j]; };
const showCaret = () => {
  const host = editing(); let now = '';
  if (host && chosen.range.collapsed) {
    const [n, i] = spotNow(), r = caretRect(host, n, i), c = getComputedStyle(n.nodeType === 1 ? n : n.parentElement).caretColor, [red, green, blue, a = 1] = (c.match(/[\d.]+/g) || [0, 0, 0]).map(Number);
    now = [r[0] + window.scrollX, r[1] + window.scrollY, r[2], red, green, blue, a * 255];
  }
  if (String(now) === EDIT.shown) return;
  EDIT.shown = String(now); now ? $.showCaret(...now) : $.showCaret();
};
const caretInView = host => {
  const [n, i] = spotNow(), r = caretRect(host, n, i);
  for (let e = n.nodeType === 1 ? n : n.parentElement; e; e = e.parentElement) if (e.scrollHeight > e.clientHeight && /auto|scroll|hidden/.test(getComputedStyle(e).overflowY)) { const b = e.getBoundingClientRect(); if (r[1] < b.top) e.scrollTop -= b.top - r[1]; else if (r[1] + r[2] > b.bottom) e.scrollTop += r[1] + r[2] - b.bottom + 4; break; }
  const now = caretRect(host, n, i); if (now[1] < 0) window.scrollBy(0, now[1] - 20); else if (now[1] + now[2] > innerHeight) window.scrollBy(0, now[1] + now[2] - innerHeight + 20);
};
const putCaret = (n, i, extend) => { if (extend && chosen.range) selection.extend(n, i); else selection.collapse(n, i); };

// ---- Moving the cursor ----

const graphemes = /\r\n|\P{M}(?:\p{M}|\u200d\P{M}|[\ufe0f\u{1f3fb}-\u{1f3ff}])*|./gsu;
const charEnd = (t, i) => { graphemes.lastIndex = 0; const m = t.slice(i, i + 40).match(graphemes); return i + (m ? m[0].length : 0); };
const charStart = (t, i) => { const from = Math.max(0, i - 40), m = t.slice(from, i).match(graphemes); return i - (m ? m[m.length - 1].length : 0); };
const nextTo = (host, n, i, ahead) => {
  if (n.nodeType !== 1) { if (n.nodeType === 3 && (ahead ? i < n.length : i > 0)) return [n, ahead ? charEnd(n.data, i) : charStart(n.data, i)]; return n === host ? null : [n.parentNode, indexOf(n) + (ahead ? 1 : 0)]; }
  const c = n.childNodes[ahead ? i : i - 1];
  if (!c) return n === host ? null : [n.parentNode, indexOf(n) + (ahead ? 1 : 0)];
  if (c.nodeType === 3) return [c, ahead ? 0 : c.length];
  return c.nodeType !== 1 || isAtom(c) || isBreak(c) ? [n, ahead ? i + 1 : i - 1] : [c, ahead ? 0 : lengthOf(c)];
};
const canStay = (host, n, i) => {
  if (n.nodeType === 3) return !!$.caretIn(n, i);
  const before = n.childNodes[i - 1], after = n.childNodes[i], block = blockAt(host, n);
  if (before && isAtom(before) || after && isAtom(after)) return true;
  if (after && isBreak(after)) { const b = leaf(block, n, i, false); return !b || isBreak(b); }
  if (before && isBreak(before)) { const a = leaf(block, n, i, true); return !!a && isBreak(a); }
  return i === 0 && !leaf(block, block, 0, true);
};
const oneStep = (host, n, i, ahead) => {
  const from = caretRect(host, n, i);
  for (let to = [n, i], k = 0; k < 1e4; k++) {
    to = nextTo(host, ...to, ahead); if (!to) return null;
    if (!canStay(host, ...to)) continue;
    const r = caretRect(host, ...to); if (Math.abs(r[0] - from[0]) > 0.3 || Math.abs(r[1] - from[1]) > 2) return to;
  }
  return null;
};
const kindOfChar = c => !c ? 0 : /[\p{L}\p{N}_'\u2019]/u.test(c) ? 1 : /\s/.test(c) ? 0 : 2;
const wordStep = (host, n, i, ahead) => {
  let at = [n, i], seen = 0;
  for (let k = 0; k < 500; k++) {
    const to = oneStep(host, ...at, ahead); if (!to) return at;
    const [t, j] = ahead ? [to[0], to[1] - 1] : to, c = t.nodeType === 3 ? t.data[ahead ? j : j] : null, kind = kindOfChar(c);
    if (seen && kind !== seen || c === null && k) return at;
    if (kind) seen = kind; at = to; if (c === null) return at;
  }
  return at;
};
// The place closest to a point of the window.
const spotAt = (host, x, y) => {
  const b = host.getBoundingClientRect(); x = Math.min(Math.max(x, b.left + 1), b.right - 1); y = Math.min(Math.max(y, b.top + 1), b.bottom - 1);
  let e = $.elementAt(x, y); if (!e || !host.contains(e) || isBreak(e)) e = host;
  // What lies over the text, such as a hint, is not in it.
  for (let a = e; a !== host; a = a.parentElement) if (/^(absolute|fixed)$/.test(getComputedStyle(a).position) && a.closest('[contenteditable=false i]')) e = a.parentElement;
  while (isAtom(e) && e !== host) { const r = e.getBoundingClientRect(); return [e.parentNode, indexOf(e) + (x > (r.left + r.right) / 2 ? 1 : 0)]; }
  while (e !== host && !isBlock(e)) e = e.parentElement;
  for (;;) {
    let best = null, least = Infinity;
    for (const c of e.children) if (!isAtom(c) && !isBreak(c) && isBlock(c)) { const r = c.getBoundingClientRect(); if (!r.height) continue; const d = Math.max(r.top - y, y - r.bottom, 0) * 1e4 + Math.max(r.left - x, x - r.right, 0); if (d < least) [best, least] = [c, d]; }
    if (!best) break; e = best;
  }
  let p = $.caretFrom(e, x, y), r = p && caretRect(host, ...p);
  // Empty lines have no words.
  if (!p || y < r[1] || y > r[1] + r[2]) for (const c of e.querySelectorAll('br')) { const to = [c.parentNode, indexOf(c)]; if (!canStay(host, ...to)) continue; const q = caretRect(host, ...to), far = v => Math.max(v[1] - y, y - v[1] - v[2], 0); if (!p || far(q) < far(r)) [p, r] = [to, q]; }
  return p || [e, 0];
};
const lineStep = (host, n, i, ahead) => {
  const r = caretRect(host, n, i), x = EDIT.x ?? r[0]; let best = null;
  for (let d = r[2] / 2; d < r[2] * 8 && !best; d += Math.max(4, r[2] / 3)) {
    const y = ahead ? r[1] + r[2] + d : r[1] - d, b = host.getBoundingClientRect(); if (y < b.top - r[2] || y > b.bottom + r[2]) break;
    const p = spotAt(host, x, y), q = caretRect(host, ...p); if (ahead ? q[1] > r[1] + r[2] / 2 : q[1] < r[1] - r[2] / 2) best = p;
  }
  EDIT.x = x; return best || hostEdge(host, ahead);
};
const hostEdge = (host, end) => { const l = leaf(host, host, end ? lengthOf(host) : 0, !end); return !l ? [host, 0] : l.nodeType === 3 ? [l, end ? l.length : 0] : [l.parentNode, indexOf(l) + (end && !isBreak(l) ? 1 : 0)]; };
// The same place, but in the text next to it.
const nearText = (host, n, i, ahead) => { if (n.nodeType === 3 || canStay(host, n, i)) return [n, i]; const l = leaf(host, n, i, ahead) || leaf(host, n, i, !ahead); return !l || l.nodeType !== 3 ? [n, i] : [l, !!(l.compareDocumentPosition(n) & 2) === true || !ahead && n.contains(l) ? l.length : 0]; };
const lineEdge = (host, n, i, end) => {
  let at = [n, i]; const y = caretRect(host, n, i);
  for (let k = 0; k < 5000; k++) { const to = oneStep(host, ...at, end); if (!to) break; const r = caretRect(host, ...to); if (Math.abs(r[1] - y[1]) > Math.max(4, y[2] / 2)) break; at = to; }
  return at;
};

// ---- Changing the text ----

const collapses = n => !/^(pre|break-spaces)/.test(getComputedStyle(n.nodeType === 1 ? n : n.parentElement).whiteSpace) || getComputedStyle(n.nodeType === 1 ? n : n.parentElement).whiteSpace === 'pre-line';
// A block without anything in it would have no height.
const keepLine = block => {
  if (leaf(block, block, 0, true)) return;
  let e = block; while (e.lastElementChild && !isAtom(e.lastElementChild)) e = e.lastElementChild;
  for (const c of [...e.childNodes]) if (c.nodeType === 3) c.remove(); e.append(doc.createElement('br'));
};
const removeRange = (host, r) => {
  const { a, i, b, j } = r[RANGE], one = blockAt(host, a), two = blockAt(host, b);
  r.deleteContents();
  if (one !== two && one.isConnected && two.isConnected && !two.contains(one)) join(host, one, two);
  let n = a, k = i; if (!host.contains(n)) [n, k] = [host, 0];
  if (n.nodeType === 3 && !n.length && n.isConnected) { const p = n.parentNode; k = indexOf(n); n.remove(); n = p; }
  const block = blockAt(host, n); if (!leaf(block, block, 0, true)) { keepLine(block); const br = block.querySelector('br'); [n, k] = br ? [br.parentNode, indexOf(br)] : [block, 0]; }
  tidySpaces(n, k); putCaret(n, k);
};
// Puts the content of a block behind that of the one before it.
const join = (host, one, two) => {
  const last = leaf(one, one, lengthOf(one), false); if (last && isBreak(last)) last.remove();
  const at = [one, lengthOf(one)], end = leaf(one, ...at, false);
  if (one.contains(two)) { two.replaceWith(...two.childNodes); }
  else { let up = two.parentNode; one.append(...two.childNodes); two.remove(); while (up && up !== host && !up.contains(one) && !leaf(up, up, 0, true)) { const p = up.parentNode; up.remove(); up = p; } }
  const first = leaf(one, ...at, true); if (!first && end) return [end.nodeType === 3 ? end : end.parentNode, end.nodeType === 3 ? end.length : indexOf(end) + 1];
  if (first && isBreak(first) && end) first.remove(); keepLine(one);
  return end && end.nodeType === 3 ? [end, end.length] : at;
};
// Spaces at the edge of a line are only seen if they may not break.
const tidySpaces = (n, i) => {
  if (n.nodeType !== 3 || !collapses(n)) return;
  const t = n.data; if (i > 0 && t[i - 1] === ' ' && (i === t.length || t[i] === ' ')) n.replaceData(i - 1, 1, '\u00a0'); else if (i === 0 && t[0] === ' ') n.replaceData(0, 1, '\u00a0');
};
const putText = (host, text) => {
  if (!chosen.range.collapsed) removeRange(host, chosen.range);
  let [n, i] = spotNow();
  if (n.nodeType !== 3) {
    const before = n.childNodes[i - 1], after = n.childNodes[i];
    if (before && before.nodeType === 3) [n, i] = [before, before.length];
    else if (after && after.nodeType === 3) [n, i] = [after, 0];
    else {
      const block = blockAt(host, n), t = doc.createTextNode('');
      if (after && isBreak(after) && !leaf(block, n, i + 1, true)) { const b = leaf(block, n, i, false); if (!b || isBreak(b)) after.remove(); }
      n.insertBefore(t, n.childNodes[i] || null); [n, i] = [t, 0];
    }
  }
  const all = n.data, end = i === all.length && !(n.nextSibling && n.nextSibling.nodeType === 3);
  if (collapses(n)) {
    text = text.replace(/[ \u00a0]+/g, (s, at) => [...s].map((c, k) => (at + k === 0 ? i === 0 || /\s/.test(all[i - 1]) : k > 0) || at + k === text.length - 1 && (end || all[i] === ' ') ? '\u00a0' : ' ').join(''));
    // The one before was only so to be seen at the end.
    if (i > 1 && all[i - 1] === '\u00a0' && !/\s/.test(all[i - 2]) && !/^\s/.test(text)) n.replaceData(i - 1, 1, ' ');
    if (all[i] === '\u00a0' && all[i + 1] && !/\s/.test(all[i + 1]) && !/\s$/.test(text)) n.replaceData(i, 1, ' ');
  }
  n.replaceData(i, 0, text); putCaret(n, i + text.length);
};
const putBreak = host => {
  if (!chosen.range.collapsed) removeRange(host, chosen.range);
  let [n, i] = spotNow(); const br = doc.createElement('br');
  if (n.nodeType === 3 && !collapses(n) && isPlain(host.closest('[contenteditable]') || host)) { n.replaceData(i, 0, '\n'); putCaret(n, i + 1); return; }
  if (n.nodeType === 3) { if (i === 0) [n, i] = [n.parentNode, indexOf(n)]; else { if (i < n.length) n.splitText(i); [n, i] = [n.parentNode, indexOf(n) + 1]; } }
  n.insertBefore(br, n.childNodes[i] || null);
  if (!leaf(blockAt(host, n), n, i + 1, true)) n.insertBefore(doc.createElement('br'), n.childNodes[i + 1] || null);
  const next = n.childNodes[i + 1]; next && next.nodeType === 3 ? putCaret(next, 0) : putCaret(n, i + 1);
};
const putParagraph = host => {
  if (!chosen.range.collapsed) removeRange(host, chosen.range);
  const [n, i] = spotNow(); let block = blockAt(host, n);
  if (block.localName === 'li' && !leaf(block, block, 0, true) | (leaf(block, block, 0, true) && isBreak(leaf(block, block, 0, true)) && !leaf(block, block, 1, true))) {
    // An empty point ends the list.
    const list = block.parentNode, rest = doc.createRange(), div = doc.createElement('div'); rest.setStartAfter(block); rest.setEnd(list, lengthOf(list));
    const tail = rest.cloneContents().firstElementChild ? list.cloneNode(false) : null; if (tail) tail.append(rest.extractContents());
    list.after(div); if (tail) div.after(tail); block.remove(); if (!list.firstElementChild) list.remove(); keepLine(div); putCaret(div, 0); return;
  }
  const r = doc.createRange(); r.setStart(n, i);
  let next;
  if (block === host || /^(td|th)$/.test(block.localName)) {
    let top = n; while (top !== block && top.parentNode !== block) top = top.parentNode;
    let last = top === block ? block.childNodes[i] : top; while (last && last.nextSibling && !(last.nextSibling.nodeType === 1 && !isBreak(last.nextSibling) && !isAtom(last.nextSibling) && isBlock(last.nextSibling))) last = last.nextSibling;
    if (last) r.setEndAfter(last); else r.setEnd(block, lengthOf(block));
    const has = leaf(block, n, i, false), rest = r.extractContents(); next = doc.createElement('div'); next.append(rest);
    const before = r.startContainer === block ? block.childNodes[r.startOffset] : null; let at = r.startContainer; while (at !== block && at.parentNode !== block) at = at.parentNode;
    if (!has) { const first = doc.createElement('div'); first.append(doc.createElement('br')); if (at === block) block.insertBefore(first, before || null); else at.after(first); first.after(next); }
    else if (at === block) block.insertBefore(next, before || null); else at.after(next);
  } else {
    r.setEnd(block, lengthOf(block)); const rest = r.extractContents(); next = block.cloneNode(false); next.removeAttribute('id'); next.append(rest); block.after(next);
    if (/^h\d$/.test(block.localName) && !next.textContent) { const div = doc.createElement('div'); next.replaceWith(div); next = div; }
    keepLine(block);
  }
  for (const w = doc.createTreeWalker(next, 4); w.nextNode();) if (!w.currentNode.length) { w.currentNode.remove(); w.currentNode = next; }
  keepLine(next); const first = leaf(next, next, 0, true); if (first.nodeType === 3) tidySpaces(first, 0);
  first.nodeType === 3 ? putCaret(first, 0) : putCaret(first.parentNode, indexOf(first));
  if (host.contains(n) && n.nodeType === 3) tidySpaces(n, Math.min(i, n.length));
};
const removeStep = (host, ahead, step) => {
  if (!chosen.range.collapsed) return removeRange(host, chosen.range);
  const [n, i] = spotNow(), block = blockAt(host, n), near = leaf(block, n, i, ahead);
  if (!near || ahead && isBreak(near) && !leaf(block, near.parentNode, indexOf(near) + 1, true)) {
    // At the edge of a block: it and the next one become one.
    const far = near ? leaf(host, near.parentNode, indexOf(near) + 1, true) : leaf(host, block === host ? n : block.parentNode, block === host ? i : indexOf(block) + (ahead ? 1 : 0), ahead);
    if (!far) return; const other = isAtom(far) ? blockAt(host, far.parentNode) : blockAt(host, far); if (other === block) return;
    if (isAtom(far) && other === host) { far.remove(); return; }
    putCaret(...(ahead ? join(host, block, other) : join(host, other, block))); return;
  }
  if (step === oneStep && (isAtom(near) || isBreak(near))) { const p = near.parentNode, k = indexOf(near); near.remove(); const b = blockAt(host, p); if (!leaf(b, b, 0, true)) keepLine(b); putCaret(p, k); return; }
  const to = step(host, n, i, ahead); if (!to) return;
  const [a, b] = ahead ? [[n, i], to] : [to, [n, i]]; removeRange(host, newRange(...a, ...b));
};
const DRESSES = { bold: ['b', /^(b|strong)$/], italic: ['i', /^(i|em)$/], underline: ['u', /^u$/], strikethrough: ['s', /^(s|strike|del)$/] };
const looks = (host, name) => { for (let e = spotNow()[0]; e && e !== host; e = e.parentNode) if (e.nodeType === 1 && DRESSES[name][1].test(e.localName)) return e; return null; };
const dress = (host, name) => {
  const r = chosen.range; if (r.collapsed) return; const on = looks(host, name), texts = [];
  const w = doc.createTreeWalker(r.commonAncestorContainer, 4); if (r.commonAncestorContainer.nodeType === 3) texts.push(r.commonAncestorContainer); else while (w.nextNode()) if (r.intersectsNode(w.currentNode)) texts.push(w.currentNode);
  let { a, i, b, j } = r[RANGE]; let first = null, last = null;
  for (let t of texts) {
    if (t === b && j < t.length) t.splitText(j); if (t === a && i > 0) { if (i >= t.length) continue; t = t.splitText(i); }
    if (!t.length) continue; let e = null; for (let p = t.parentNode; p && p !== host; p = p.parentNode) if (DRESSES[name][1].test(p.localName)) { e = p; break; }
    if (on && e) { const before = e.cloneNode(false), x = doc.createRange(); x.setStart(e, 0); x.setEndBefore(t.parentNode === e ? t : t.parentNode); before.append(x.extractContents()); if (before.textContent) e.before(before); const rest = e.cloneNode(false); let top = t; while (top.parentNode !== e) top = top.parentNode; while (top.nextSibling) rest.append(top.nextSibling); e.replaceWith(top); if (rest.textContent) top.after(rest); }
    else if (!on && !e) { const x = doc.createElement(DRESSES[name][0]); t.replaceWith(x); x.append(t); }
    first ||= t; last = t;
  }
  if (first) selection.setBaseAndExtent(first, 0, last, last.length);
};

// ---- What the user has asked for ----

const pathTo = (host, n, i) => { const p = [i]; for (; n !== host; n = n.parentNode) p.unshift(indexOf(n)); return p; };
const wayBack = (host, p) => { let n = host; for (let k = 0; k < p.length - 1; k++) { if (!n.childNodes[p[k]]) return [n, 0]; n = n.childNodes[p[k]]; } return [n, Math.min(p[p.length - 1], lengthOf(n))]; };
const snapshot = host => { const s = chosen.range && chosen.range[RANGE]; return { host, nodes: [...host.childNodes].map(n => n.cloneNode(true)), from: s && host.contains(s.a) ? pathTo(host, s.a, s.i) : [0], to: s && host.contains(s.b) ? pathTo(host, s.b, s.j) : [0] }; };
const restore = (from, to) => {
  let s; do s = from.pop(); while (s && !s.host.isConnected); if (!s) return;
  to.push(snapshot(s.host)); s.host.replaceChildren(...s.nodes); selection.setBaseAndExtent(...wayBack(s.host, s.from), ...wayBack(s.host, s.to)); EDIT.last = null;
};
const inputEvent = (type, how, data, more) => { const e = trust(new InputEvent(type, { bubbles: true, composed: true, cancelable: type === 'beforeinput', inputType: how, data, ...more })); if (type === 'beforeinput') e[S].ranges = more && more.ranges || (chosen.range ? selection.getComposedRanges() : []); return e; };
const change = (host, how, data, act, more = {}) => {
  // Scripts that give a command know of it already.
  if (!EDIT.scripted && !dispatch(host, inputEvent('beforeinput', how, data, more), true)) { showCaret(); return true; }
  if (!chosen.range || editing() !== host) return true;
  const typing = how === 'insertText' && EDIT.last && EDIT.last[0] === host && now() - EDIT.last[1] < 1500 && chosen.range.collapsed;
  if (!/^history/.test(how)) { if (!typing) { EDIT.undo.push(snapshot(host)); if (EDIT.undo.length > 60) EDIT.undo.shift(); } EDIT.redo.length = 0; EDIT.last = how === 'insertText' ? [host, now()] : null; }
  EDIT.own = true; try { act(host); } finally { EDIT.own = false; }
  dispatch(host, inputEvent('input', how, data, more), true);
  if (editing() === host) caretInView(host); EDIT.x = null; showCaret(); return true;
};
const EDITS = {
  inserttext: (h, v) => change(h, 'insertText', v, () => putText(h, v)),
  insertparagraph: h => isPlain(h.closest('[contenteditable]') || h) ? EDITS.insertlinebreak(h) : change(h, 'insertParagraph', null, putParagraph),
  insertlinebreak: h => change(h, 'insertLineBreak', null, putBreak),
  delete: h => change(h, 'deleteContentBackward', null, () => removeStep(h, false, oneStep)),
  forwarddelete: h => change(h, 'deleteContentForward', null, () => removeStep(h, true, oneStep)),
  bold: h => change(h, 'formatBold', null, () => dress(h, 'bold')), italic: h => change(h, 'formatItalic', null, () => dress(h, 'italic')), underline: h => change(h, 'formatUnderline', null, () => dress(h, 'underline')), strikethrough: h => change(h, 'formatStrikeThrough', null, () => dress(h, 'strikethrough')),
  undo: h => change(h, 'historyUndo', null, () => restore(EDIT.undo, EDIT.redo)), redo: h => change(h, 'historyRedo', null, () => restore(EDIT.redo, EDIT.undo)),
  inserthtml: (h, v) => change(h, 'insertHTML', v, () => { if (!chosen.range.collapsed) removeRange(h, chosen.range); const f = chosen.range.createContextualFragment(v), last = f.lastChild; if (!last) return; chosen.range.insertNode(f); last.nodeType === 3 ? putCaret(last, last.length) : putCaret(last.parentNode, indexOf(last) + 1); }),
};
const pasteText = (h, text) => { text.split(/\r\n|\r|\n/).forEach((l, i) => { if (i) isPlain(h.closest('[contenteditable]') || h) || !collapses(h) ? putBreak(h) : putParagraph(h); if (l) putText(h, l); }); };
$.editKey = (key, text, ctrl, shift, alt) => {
  const host = editing(); if (!host) return false;
  const move = (step, ahead) => {
    let to; const s = chosen.range[RANGE];
    if (!shift && !chosen.range.collapsed && step === oneStep) to = nearText(host, ...(ahead ? [s.b, s.j] : [s.a, s.i]), !ahead); else to = step(host, ...spotNow(), ahead);
    if (step !== lineStep) EDIT.x = null; EDIT.last = null; if (to) putCaret(...to, shift); caretInView(host); showCaret(); return true;
  };
  switch (key) {
    case 'ArrowLeft': case 'ArrowRight': return move(ctrl ? wordStep : oneStep, key === 'ArrowRight');
    case 'ArrowUp': case 'ArrowDown': return move(lineStep, key === 'ArrowDown');
    case 'Home': case 'End': return move(ctrl ? (h, n, i, end) => hostEdge(h, end) : lineEdge, key === 'End');
    case 'Backspace': case 'Delete': { const ahead = key === 'Delete'; return ctrl ? change(host, ahead ? 'deleteWordForward' : 'deleteWordBackward', null, () => removeStep(host, ahead, wordStep)) : EDITS[ahead ? 'forwarddelete' : 'delete'](host); }
    case 'Enter': return EDITS[shift ? 'insertlinebreak' : 'insertparagraph'](host);
  }
  if (ctrl && !alt) {
    const c = { b: 'bold', i: 'italic', u: 'underline', z: shift ? 'redo' : 'undo', y: 'redo' }[key.toLowerCase()];
    return c ? EDITS[c](host) : false;
  }
  return text ? EDITS.inserttext(host, text) : false;
};
$.editPaste = text => { const h = editing(); if (h) { const t = new DataTransfer(); t.setData('text/plain', text); change(h, 'insertFromPaste', isPlain(h.closest('[contenteditable]') || h) ? text : null, () => pasteText(h, text), { dataTransfer: t }); } };
$.editCut = () => { const h = editing(); if (h && !chosen.range.collapsed) change(h, 'deleteByCut', null, () => removeRange(h, chosen.range)); };
$.editAll = () => { const h = hostOf($.focused()); if (h) selection.selectAllChildren(h); };
$.editMouse = (target, x, y, shift) => {
  const host = hostOf(target); if (!host) return false;
  EDIT.x = null; EDIT.last = null; putCaret(...spotAt(host, x, y), shift); showCaret(); return true;
};
// With the focus comes a cursor, if it is not there yet.
const editFocus = to => { const h = to && hostOf(to); if (h && h === to && !(chosen.range && h.contains(chosen.range.startContainer))) putCaret(...hostEdge(h, false)); showCaret(); };
// The selection is somewhere else. In a text that can be changed it takes the focus along.
const editMoved = () => {
  const s = chosen.range && chosen.range[RANGE], h = s && hostOf(s.b), f = $.focused();
  if (h && !EDIT.own && h !== doc.body && f !== h && !(f && h.contains(f))) h.focus({ preventScroll: true });
  if (!EDIT.own) showCaret();
};
const command = (name, value) => { const h = editing(), c = EDITS[name]; if (!h || !c) return false; EDIT.scripted = true; try { return !!c(h, value == null ? '' : String(value)); } finally { EDIT.scripted = false; } };

// ---- Tabs that are frozen ----

const { stringify: toText, parse: fromText } = JSON;
// The way to an element: an id that only it has, then the numbers of children.
const wayTo = e => {
  const way = [], root = doc.documentElement;
  for (let n = e; n !== root; n = n.parentElement) {
    if (n.id && doc.getElementById(n.id) === n) { way.push(n.id); return way.reverse(); }
    if (!n.parentElement) return null;
    way.push(Array.prototype.indexOf.call(n.parentElement.children, n));
  }
  way.push('');
  return way.reverse();
};
const atWay = (way, name) => {
  let n = way[0] === '' ? doc.documentElement : doc.getElementById(way[0]);
  for (let i = 1; n && i < way.length; i++) n = n.children[way[i]];
  return n && nameOf(n) === name ? n : null;
};
const nameOf = e => e.localName + ':' + (e.getAttribute('type') || '') + ':' + (e.getAttribute('name') || '');
const isSecret = e => /^(password|file|hidden|submit|button|image|reset)$/.test(e.type) || /^(cc-|one-time|.*password)/i.test(e.getAttribute('autocomplete') || '');
const flags = e => Array.prototype.map.call(e.options, o => o.selected ? 1 : 0).join('');
// What the user changed: null while something is heard, or if the page objects.
// First comes where the film is, for the address.
$.freeze = (...boxes) => {
  for (const p of PLAYING) { const m = p[M]; if (!m.paused && !m.muted && m.volume > 0) return null; }
  const leave = trust(new BeforeUnloadEvent('beforeunload', { cancelable: true }));
  const free = dispatch(window, leave) && leave.returnValue === '';
  if (!free && $.active()) return null;
  const all = q => Array.prototype.slice.call(doc.querySelectorAll(q), 0, 5000);
  const found = (e, ...more) => { const way = wayTo(e); return way ? [[way, nameOf(e), ...more]] : []; };
  const fields = all('input,textarea,select,[contenteditable]').flatMap(e => {
    const tag = e.localName;
    if (tag === 'select') { const now = flags(e); return e.options.length < 2000 && now !== Array.prototype.map.call(e.options, o => o.defaultSelected ? 1 : 0).join('') ? found(e, 's', now) : []; }
    if (tag === 'input' && /^(checkbox|radio)$/.test(e.type)) return e.checked !== e.defaultChecked ? found(e, 'c', e.checked) : [];
    if (tag === 'input' || tag === 'textarea') return !isSecret(e) && e.value !== e.defaultValue && e.value.length < 2e5 ? found(e, 'v', e.value) : [];
    return e.isContentEditable && e.textContent.trim() && e.innerHTML.length < 2e5 ? found(e, 'h', e.innerHTML) : [];
  });
  const films = all('video,audio').filter(e => e[M] && e.currentTime > 0 && !e.ended);
  const main = films.filter(e => e.localName === 'video' && !e.loop).sort((a, b) => b.duration - a.duration)[0];
  return (main ? main.currentTime : 0) + '\n' + toText({
    y: window.scrollY, fields,
    boxes: boxes.flatMap(e => found(e, e.scrollLeft, e.scrollTop)),
    films: films.filter(e => /^(https?|file):/.test(e.currentSrc)).flatMap(e => found(e, e.currentSrc, e.currentTime)),
  });
};
const fill = ([way, name, kind, value]) => {
  const e = atWay(way, name);
  if (!e) return false;
  if (kind === 's') { if (flags(e) === value) return true; if (e.options.length !== value.length) return false; Array.prototype.forEach.call(e.options, (o, i) => $.setFlag(o, 'selected', value[i] === '1')); $.setValue(e, null); }
  else if (kind === 'c') { if (e.checked === value) return true; e.checked = value; }
  else if (kind === 'v') { if (isSecret(e) || e.value === value) return true; $.setValue(e, value); }
  else { if (e.innerHTML === value) return true; e.innerHTML = value; }
  changed(e, true);
  return true;
};
// Puts it back. Pages may make their content later, so this goes on for a
// while, until the user does something.
$.thaw = text => {
  let s, turns = 0, over = false;
  try { s = fromText(text); } catch { return; }
  const signs = ['wheel', 'mousedown', 'keydown'], stop = () => { over = true; for (const t of signs) window.removeEventListener(t, stop, true); };
  for (const t of signs) window.addEventListener(t, stop, true);
  const step = () => {
    if (over) return;
    s.fields = s.fields.filter(f => !fill(f));
    s.films = s.films.filter(([way, name, src, time]) => { const e = atWay(way, name); if (!e || e.currentSrc !== src) return true; e.currentTime = time; return false; });
    s.boxes = s.boxes.filter(([way, name, x, y]) => { const e = atWay(way, name); if (!e) return true; $.scrollTo(e, x, y); return Math.abs(e.scrollTop - y) > 1; });
    if (Math.abs(window.scrollY - s.y) > 1) scrollTo(0, s.y);
    if (++turns < 40 && (s.fields.length || s.films.length || s.boxes.length || Math.abs(window.scrollY - s.y) > 1)) setTimeout(step, 250); else stop();
  };
  step();
};

$.watchesLayout = () => intersecting.size > 0 || resizing.size > 0 || !painted || !touched || ANSWERED.length > 0 || lights.used();
$.resized = () => {
  dispatch(window, trust(new UIEvent('resize')), true);
  for (const q of queries) { const m = q.matches; if (m !== q[S].last) { q[S].last = m; dispatch(q, new MediaQueryListEvent('change', { media: q.media, matches: m }), true); } }
};
$.readyChanged = state => {
  if (state === 'content') { $.aim(); if ($.pointAt) $.pointAt(); PAGE_TIMES.domContentLoadedEventStart = now(); dispatch(doc, trust(new Event('DOMContentLoaded', { bubbles: true })), true); PAGE_TIMES.domContentLoadedEventEnd = now(); return; }
  PAGE_TIMES[state === 'complete' ? 'domComplete' : 'domInteractive'] = now();
  dispatch(doc, trust(new Event('readystatechange')), true);
  if (state !== 'complete') return;
  if ($.pointAt) $.task(() => $.pointAt(true));
  PAGE_TIMES.loadEventStart = now(); dispatch(window, trust(new Event('load')), true); PAGE_TIMES.loadEventEnd = PAGE_TIMES.duration = now();
  if (NAVIGATION) measured(NAVIGATION);
  dispatch(window, trust(new PageTransitionEvent('pageshow', { bubbles: true, cancelable: true })), true);
};
$.storageChanged = (area, key, oldValue, newValue, url) => dispatch(window, trust(new StorageEvent('storage', { key, oldValue, newValue, url, storageArea: area ? sessionStorage : localStorage })), true);
const { localStorage, sessionStorage } = window;
const { WheelEvent, FocusEvent, InputEvent, ErrorEvent, ProgressEvent, AnimationPlaybackEvent, MessageEvent, SubmitEvent, PopStateEvent, HashChangeEvent, PromiseRejectionEvent, MediaQueryListEvent, StorageEvent, PageTransitionEvent, CSS } = window;

// ---- WebSocket ----

eventClass('CloseEvent', Event, { wasClean: false, code: 0, reason: '' });
const SOCKETS = new Map(), TELL = $.shared('tell');
class WebSocket extends EventTarget {
  #id; #state = 0; #protocol = ''; #waiting = 0; #url; #kind = 'blob';
  constructor(url, protocols = []) {
    super(); need(arguments, 1);
    const p = $.url(String(url), doc.baseURI); if (!p) throw new DOMException(`Failed to construct 'WebSocket': The URL '${url}' is invalid.`, 'SyntaxError');
    const full = p[0].replace(/^http/, 'ws');
    if (!/^wss?:/.test(full)) throw new DOMException(`Failed to construct 'WebSocket': The URL's scheme must be either 'http', 'https', 'ws', or 'wss'. '${full.split(':')[0]}:' is not allowed.`, 'SyntaxError');
    if (full.includes('#')) throw new DOMException(`Failed to construct 'WebSocket': The URL contains a fragment identifier ('${full.split('#')[1]}'). Fragment identifiers are not allowed in WebSocket URLs.`, 'SyntaxError');
    const list = typeof protocols === 'string' ? [protocols] : [...protocols].map(String);
    if (new Set(list).size !== list.length || list.some(n => !/^[!#$%&'*+\-.^_`|~\w]+$/.test(n))) throw new DOMException(`Failed to construct 'WebSocket': The subprotocol '${list.join()}' is invalid.`, 'SyntaxError');
    this.#url = full; this.#id = $.socket(full, list); SOCKETS.set(this.#id, this);
  }
  get url() { return this.#url; } get readyState() { return this.#state; } get protocol() { return this.#protocol; } get extensions() { return ''; } get bufferedAmount() { return this.#waiting; }
  get binaryType() { return this.#kind; } set binaryType(v) { if (v === 'blob' || v === 'arraybuffer') this.#kind = v; }
  send(d) {
    if (!this.#state) throw new DOMException("Failed to execute 'send' on 'WebSocket': Still in CONNECTING state.", 'InvalidStateError');
    const b = d instanceof Blob ? d[S] : view(d) || String(d); this.#waiting += typeof b === 'string' ? new TextEncoder().encode(b).length : b.length;
    if (this.#state === 1) $.socketSend(this.#id, b);
  }
  close(code = undefined, reason = '') {
    if (code !== undefined && code !== 1000 && !(code >= 3000 && code < 5000)) throw new DOMException(`Failed to execute 'close' on 'WebSocket': The close code must be either 1000, or between 3000 and 4999. ${code} is neither.`, 'InvalidAccessError');
    if (new TextEncoder().encode(reason = String(reason)).length > 123) throw new DOMException('The message must not be greater than 123 bytes.', 'SyntaxError');
    if (this.#state > 1) return;
    if (!this.#state) { this.#state = 2; $.socketClose(this.#id, undefined, ''); SOCKETS.delete(this.#id); $.task(() => this[TELL]('close', 1006, '', false)); return; }
    this.#state = 2; $.socketClose(this.#id, code === undefined && reason ? 1000 : code, reason);
  }
  [TELL](kind, a, b, c) {
    if (kind === 'open') { this.#state = 1; this.#protocol = a; dispatch(this, trust(new Event('open')), true); }
    else if (kind === 'message') { if (this.#state === 1) dispatch(this, trust(new MessageEvent('message', { data: typeof a === 'string' ? a : this.#kind === 'blob' ? new Blob([a]) : a, origin: partsOrigin(this.#url) })), true); }
    else if (kind === 'sent') this.#waiting = Math.max(0, this.#waiting - a);
    else {
      const failed = a === 1006 && !c; this.#state = 3; SOCKETS.delete(this.#id);
      if (failed) { $.log('error', `WebSocket connection to '${this.#url}' failed: ${b}`); dispatch(this, trust(new Event('error')), true); }
      dispatch(this, trust(new window.CloseEvent('close', { code: a, reason: failed ? '' : b, wasClean: c })), true);
    }
  }
}
class EventSource extends EventTarget {
  #url; #with; #state = 0; #id = 0; #last = ''; #wait = 3000; #timer = 0; #origin = '';
  constructor(url, o = undefined) {
    super(); need(arguments, 1); const u = $.url(String(url), doc.baseURI); if (!u) throw new DOMException(`Failed to construct 'EventSource': Cannot open an EventSource to '${url}'. The URL is invalid.`, 'SyntaxError');
    this.#url = u[0]; this.#with = !!(o && o.withCredentials); this.#open();
  }
  get url() { return this.#url; } get withCredentials() { return this.#with; } get readyState() { return this.#state; }
  close() { this.#state = 2; $.cancel(this.#id); clearTimeout(this.#timer); }
  #fail() { this.#state = 2; $.cancel(this.#id); dispatch(this, trust(new Event('error')), true); }
  #again() { if (this.#state === 2) return; this.#state = 0; dispatch(this, trust(new Event('error')), true); if (this.#state === 0) this.#timer = setTimeout(() => this.#open(), this.#wait); }
  #open() {
    const d = new TextDecoder(), head = ['accept', 'text/event-stream', 'cache-control', 'no-cache']; if (this.#last) head.push('last-event-id', $.decode(new TextEncoder().encode(this.#last), 'latin1', false));
    let rest = '', data = [], type = '', id = this.#last;
    const line = l => {
      if (!l) { this.#last = id; if (data.length) { const e = new MessageEvent(type || 'message', { data: data.join('\n'), origin: this.#origin, lastEventId: id }); if (this.#state === 1) dispatch(this, trust(e), true); } data = []; type = ''; return; }
      const i = l.indexOf(':'); if (!i) return; const name = i < 0 ? l : l.slice(0, i), v = i < 0 ? '' : l.slice(l[i + 1] === ' ' ? i + 2 : i + 1);
      if (name === 'event') type = v; else if (name === 'data') data.push(v); else if (name === 'id') { if (!v.includes('\0')) id = v; } else if (name === 'retry' && /^\d+$/.test(v)) this.#wait = +v;
    };
    const now = this.#id = $.request(this.#url, 'GET', head, null, this.#with ? 'include' : 'same-origin', true, true, false, (kind, a, b, url, c, headers) => {
      if (this.#state === 2 || now !== this.#id) return;
      if (kind === 'head') {
        let t = ''; for (let i = 0; i < headers.length; i += 2) if (headers[i] === 'content-type') t = headers[i + 1];
        if (a !== 200 || !/^text\/event-stream\s*(;|$)/i.test(t)) { $.log('error', `EventSource's response has a status ${a} and a MIME type ("${t}") that does not fit. Aborting the connection.`); this.#fail(); return; }
        this.#origin = partsOrigin(url); this.#state = 1; dispatch(this, trust(new Event('open')), true);
      } else if (kind === 'data') {
        $.took(now, a.byteLength); const t = d.decode(a, { stream: true }); rest += t;
        const l = rest.split(/\r\n|\n|\r(?=[^])/); rest = l.pop(); for (const x of l) { if (this.#state === 2) return; line(x); }
      } else if (kind === 'end') { if (rest.endsWith('\r')) line(rest.slice(0, -1)); this.#again(); } else if (a.startsWith('tilos')) { $.log('error', a); this.#fail(); } else this.#again();
    });
  }
}
constants(EventSource, { CONNECTING: 0, OPEN: 1, CLOSED: 2 });
handlers(EventSource.prototype, 'open message error');
tagged(EventSource); expose(EventSource);
constants(WebSocket, { CONNECTING: 0, OPEN: 1, CLOSING: 2, CLOSED: 3 });
handlers(WebSocket.prototype, 'open message error close');
tagged(WebSocket); expose(WebSocket);
$.timedListen = (animation, target, name) => target.addEventListener(name, () => $.timedEvent(animation, target, name));
$.socketEvent = (id, kind, a, b, c) => { const s = SOCKETS.get(id); if (s) s[TELL](kind, a, b, c); };

// ---- IndexedDB ----

const failure = (name, message) => new DOMException(message, name);
const keyOf = v => { const k = $.dbKey(v); if (k === null) throw failure('DataError', 'The parameter is not a valid key.'); return k; };
const pathOf = p => { // Checks a key path and returns it as text for the file.
  if (p === null || p === undefined) return '';
  const all = Array.isArray(p) ? p.map(String) : String(p);
  for (const one of Array.isArray(all) ? all : [all]) if (one !== '' && !/^[\p{L}_$][\p{L}\p{N}_$]*(\.[\p{L}_$][\p{L}\p{N}_$]*)*$/u.test(one)) throw failure('SyntaxError', 'The keyPath argument contains an invalid key path.');
  if (Array.isArray(all) && !all.length) throw failure('SyntaxError', 'The keyPath argument contains an invalid key path.');
  return JSON.stringify(all);
};
const NONE = $.shared('none');
const along = (v, path) => {
  if (Array.isArray(path)) { const out = []; for (const p of path) { const x = along(v, p); if (x === NONE) return NONE; out.push(x); } return out; }
  if (path === '') return v;
  for (const k of path.split('.')) {
    if (typeof v === 'string' && k === 'length') { v = v.length; continue; }
    if (v instanceof Blob && (k === 'size' || k === 'type') || v instanceof File && (k === 'name' || k === 'lastModified')) { v = v[k]; continue; }
    if (v === null || typeof v !== 'object' || !Object.hasOwn(v, k) && !(Array.isArray(v) && k === 'length')) return NONE;
    v = v[k]; if (v === undefined) return NONE;
  }
  return v;
};
const keysIn = (v, index) => { // The keys of a value in an index, as [index, key, …].
  const k = along(v, index.path); if (k === NONE) return [];
  if (index.multi && Array.isArray(k)) { const seen = []; for (const x of k) { const b = $.dbKey(x); if (b !== null && !seen.some(s => !$.dbCompare(s, b))) seen.push(b); } return seen; }
  const b = $.dbKey(k); return b === null ? [] : [b];
};
class IDBKeyRange {
  constructor(k = undefined, a, b, c, d) { if (k !== S) illegal(); hidden(this, S, [a, c, b, d]); }
  get lower() { const [a] = this[S]; return a === null ? undefined : $.dbUnkey(a); } get upper() { const b = this[S][2]; return b === null ? undefined : $.dbUnkey(b); }
  get lowerOpen() { return this[S][1]; } get upperOpen() { return this[S][3]; }
  includes(v) { const k = keyOf(v), [a, ao, b, bo] = this[S], x = a === null ? 1 : $.dbCompare(k, a), y = b === null ? -1 : $.dbCompare(k, b); return (x > 0 || !x && !ao) && (y < 0 || !y && !bo); }
  static only(v) { const k = keyOf(v); return new IDBKeyRange(S, k, k, false, false); }
  static lowerBound(v, open = false) { return new IDBKeyRange(S, keyOf(v), null, !!open, true); }
  static upperBound(v, open = false) { return new IDBKeyRange(S, null, keyOf(v), true, !!open); }
  static bound(a, b, ao = false, bo = false) { const x = keyOf(a), y = keyOf(b), c = $.dbCompare(x, y); if (c > 0 || !c && (ao || bo)) throw failure('DataError', 'The lower key is greater than the upper key.'); return new IDBKeyRange(S, x, y, !!ao, !!bo); }
}
const EVERYTHING = [null, false, null, false];
const rangeOf = (v, needed) => {
  if (v instanceof IDBKeyRange) { const [a, ao, b, bo] = v[S]; return [a, a !== null && ao, b, b !== null && bo]; }
  if ((v === undefined || v === null) && !needed) return EVERYTHING;
  const k = keyOf(v); return [k, false, k, false];
};
class DOMStringList extends Array { item(i) { return this[i] === undefined ? null : this[i]; } contains(s) { return this.includes(String(s)); } static get [Symbol.species]() { return Array; } }
counted(DOMStringList);
const strings = l => DOMStringList.from([...l].sort((a, b) => a < b ? -1 : a > b ? 1 : 0));
eventClass('IDBVersionChangeEvent', Event, { oldVersion: 0, newVersion: null });
const { IDBVersionChangeEvent } = window;

class IDBRequest extends EventTarget {
  constructor(k = undefined, source, transaction) { super(); if (k !== S) illegal(); hidden(this, S, { state: 'pending', result: undefined, error: null, source, transaction }); }
  get result() { const s = this[S]; if (s.state === 'pending') throw failure('InvalidStateError', 'The request has not finished.'); return s.result; }
  get error() { const s = this[S]; if (s.state === 'pending') throw failure('InvalidStateError', 'The request has not finished.'); return s.error; }
  get readyState() { return this[S].state; } get source() { return this[S].source; } get transaction() { return this[S].transaction; }
}
class IDBOpenDBRequest extends IDBRequest {}
handlers(IDBRequest.prototype, 'success error'); handlers(IDBOpenDBRequest.prototype, 'blocked upgradeneeded');
const settled = (r, result, error = null) => { const s = r[S]; s.state = 'done'; s.result = result; s.error = error; };

const TRANSACTIONS = new Map(), CONNECTIONS = new Map(), OPENING = new Map();
class IDBTransaction extends EventTarget {
  constructor(k = undefined, db, names, mode, options = {}) {
    super(); if (k !== S) illegal();
    // `active`: requests may be made now. `queue`: those that are not done yet.
    hidden(this, S, { db, names, mode, durability: options.durability || 'default', id: 0, active: true, started: false, finished: false, committing: false, error: null, queue: [], stores: new Map() });
  }
  get db() { return this[S].db; } get mode() { return this[S].mode; } get durability() { return this[S].durability; } get error() { return this[S].error; }
  get objectStoreNames() { return strings(this[S].mode === 'versionchange' ? this[S].db[S].stores.keys() : this[S].names); }
  objectStore(name) {
    const s = this[S]; name = String(name);
    if (s.finished) throw failure('InvalidStateError', 'The transaction has finished.');
    const about = s.db[S].stores.get(name);
    if (!about || s.mode !== 'versionchange' && !s.names.includes(name)) throw failure('NotFoundError', 'The specified object store was not found.');
    return storeOf(this, about);
  }
  abort() { const s = this[S]; if (s.finished || s.committing) throw failure('InvalidStateError', 'The transaction has finished.'); abandon(this, null); }
  commit() { const s = this[S]; if (!s.active) throw failure('InvalidStateError', 'The transaction is not active.'); s.active = false; s.committing = true; }
}
handlers(IDBTransaction.prototype, 'abort complete error');
const storeOf = (t, about) => { const all = t[S].stores; let o = all.get(about); if (!o) all.set(about, o = new IDBObjectStore(S, t, about)); return o; };
// Requests bubble: transaction, then database.
const tell = (target, e, ...above) => {
  const before = troubles, r = dispatch(target, trust(e), true, [target, ...above.filter(Boolean)]);
  threw = troubles !== before; return r;
};
let threw = false;
const ask = (t, source, work) => {
  const s = t[S]; if (!s.active) throw failure('TransactionInactiveError', s.finished ? 'The transaction has finished.' : 'The transaction is not active.');
  const r = new IDBRequest(S, source, t); s.queue.push([r, work]); return r;
};
const mustWrite = t => { if (t[S].mode === 'readonly') throw failure('ReadOnlyError', 'The transaction is read-only.'); };
const abandon = (t, error) => {
  const s = t[S]; if (s.finished) return;
  s.finished = true; s.active = false; s.error = error; TRANSACTIONS.delete(s.id);
  try { $.dbFinish(s.db.name, s.id, false); } catch {}
  const db = s.db[S], upgrade = s.mode === 'versionchange';
  if (upgrade) { loadStores(s.db); db.version = s.before; db.closed = true; db.upgrade = null; }
  const left = s.queue; s.queue = [];
  $.task(() => {
    for (const [r] of left) { settled(r, undefined, failure('AbortError', 'The transaction was aborted.')); tell(r, new Event('error', { bubbles: true, cancelable: true }), t, s.db); }
    tell(t, new Event('abort', { bubbles: true }), s.db);
    if (upgrade) { const r = s.request; settled(r, undefined, failure('AbortError', 'The transaction was aborted.')); r[S].transaction = null; dropConnection(s.db); tell(r, new Event('error', { bubbles: true, cancelable: true })); } else leaveIfDone(s.db);
  });
};
// Does the requests of a transaction one after the other, and commits it when
// there are no more.
const pump = t => {
  const s = t[S], until = now() + 8;
  if (s.finished || !s.started) return;
  s.active = false;
  while (s.queue.length) {
    const [r, work] = s.queue.shift();
    let e, result, error = null;
    try { result = work(); } catch (x) { error = x; }
    settled(r, result, error);
    s.active = !s.committing;
    if (error) e = !tell(r, new Event('error', { bubbles: true, cancelable: true }), t, s.db); else tell(r, new Event('success'), t, s.db);
    const bad = threw; $.jobs(); s.active = false;
    if (s.finished) return;
    if (bad) return abandon(t, failure('AbortError', 'Uncaught exception in event handler.'));
    if (error && !e) return abandon(t, error);
    if (now() > until) { $.task(() => pump(t)); return; }
  }
  finishUp(t);
};
const finishUp = t => {
  const s = t[S]; let error = null;
  s.finished = true; TRANSACTIONS.delete(s.id);
  try { $.dbFinish(s.db.name, s.id, true); } catch (x) { error = x; }
  const db = s.db[S], upgrade = s.mode === 'versionchange';
  if (error) { s.finished = false; return abandon(t, error); }
  if (upgrade) db.upgrade = null;
  tell(t, new Event('complete'), s.db);
  if (!upgrade) { leaveIfDone(s.db); return; }
  const r = s.request; r[S].transaction = null;
  if (db.closed) { settled(r, undefined, failure('AbortError', 'The connection was closed.')); dropConnection(s.db); tell(r, new Event('error', { bubbles: true, cancelable: true })); }
  else tell(r, new Event('success'));
};
const loadStores = d => {
  const s = d[S]; s.stores = new Map();
  for (const [id, name, path, auto, indexes] of $.dbStores(d.name)) s.stores.set(name, { id, name, path: path ? JSON.parse(path) : null, auto, indexes: new Map(indexes.map(([id, name, path, unique, multi]) => [name, { id, name, path: JSON.parse(path), unique, multi }])) });
};
const leaveIfDone = d => { if (d[S].closing && ![...TRANSACTIONS.values()].some(t => t[S].db === d)) dropConnection(d); };
const dropConnection = d => { const s = d[S]; if (!s.gone) { s.gone = true; CONNECTIONS.delete(s.id); $.dbClose(d.name, s.id); } };

class IDBDatabase extends EventTarget {
  constructor(k = undefined, name, version, id) { super(); if (k !== S) illegal(); hidden(this, S, { name, version, id, stores: new Map(), closed: false, closing: false, gone: false, upgrade: null }); loadStores(this); CONNECTIONS.set(id, this); }
  get name() { return this[S].name; } get version() { return this[S].version; } get objectStoreNames() { return strings(this[S].stores.keys()); }
  transaction(names, mode = 'readonly', options) {
    const s = this[S];
    if (s.upgrade) throw failure('InvalidStateError', 'A version change transaction is running.');
    if (s.closed) throw failure('InvalidStateError', 'The database connection is closing.');
    names = typeof names === 'string' ? [names] : [...new Set([...names].map(String))];
    if (names.some(n => !s.stores.has(n))) throw failure('NotFoundError', 'One of the specified object stores was not found.');
    if (!names.length) throw failure('InvalidAccessError', 'The storeNames parameter was empty.');
    if (mode !== 'readonly' && mode !== 'readwrite') throw new TypeError(`The provided value '${mode}' is not a valid enum value of type IDBTransactionMode.`);
    const t = new IDBTransaction(S, this, names, mode, options);
    t[S].id = $.dbBegin(this.name, s.id, names, mode === 'readwrite'); TRANSACTIONS.set(t[S].id, t);
    // It is active until the script that made it is done.
    $.task(() => { t[S].active = false; });
    return t;
  }
  createObjectStore(name, o = {}) {
    const s = this[S], t = s.upgrade; name = String(name); o = o || {};
    if (!t) throw failure('InvalidStateError', 'The database is not running a version change transaction.');
    if (!t[S].active) throw failure('TransactionInactiveError', 'The transaction is not active.');
    const text = pathOf(o.keyPath), path = text ? JSON.parse(text) : null;
    if (s.stores.has(name)) throw failure('ConstraintError', 'An object store with the specified name already exists.');
    if (o.autoIncrement && (path === '' || Array.isArray(path))) throw failure('InvalidAccessError', 'The autoIncrement option was set but the keyPath option was empty or an array.');
    const about = { id: $.dbChange(this.name, t[S].id, 'addStore', name, text, !!o.autoIncrement), name, path, auto: !!o.autoIncrement, indexes: new Map() };
    s.stores.set(name, about); return storeOf(t, about);
  }
  deleteObjectStore(name) {
    const s = this[S], t = s.upgrade, about = s.stores.get(name = String(name));
    if (!t) throw failure('InvalidStateError', 'The database is not running a version change transaction.');
    if (!t[S].active) throw failure('TransactionInactiveError', 'The transaction is not active.');
    if (!about) throw failure('NotFoundError', 'The specified object store was not found.');
    s.stores.delete(name); about.deleted = true;
    // Requests before this one still see it.
    later(t, () => $.dbChange(this.name, t[S].id, 'dropStore', about.id));
  }
  close() { const s = this[S]; if (s.closed) return; s.closed = s.closing = true; leaveIfDone(this); }
}
handlers(IDBDatabase.prototype, 'abort close error versionchange');
const later = (t, work) => { if (t[S].queue.length) { const r = new IDBRequest(S, null, t); t[S].queue.push([r, work]); } else work(); };

const checked = o => { const a = o[S].about, s = o[S].store ? o[S].store[S].about : a; if (a.deleted || s.deleted) throw failure('InvalidStateError', 'The object store or index has been deleted.'); };
const DIRECTIONS = ['next', 'nextunique', 'prev', 'prevunique'];
const valueAt = (t, store, key) => { const b = $.dbGet(t.db.name, t[S].id, store, key); return b === undefined ? undefined : $.unpack(b, reviver([])); };
// What stores and indexes have in common.
class Source {
  get name() { return this[S].about.name; } get keyPath() { const p = this[S].about.path; return Array.isArray(p) ? p.slice() : p; }
  set name(v) {
    const { t, about, store } = this[S], all = store ? store[S].about.indexes : t.db[S].stores; v = String(v); checked(this);
    if (t[S].mode !== 'versionchange') throw failure('InvalidStateError', 'The database is not running a version change transaction.');
    if (!t[S].active) throw failure('TransactionInactiveError', 'The transaction is not active.');
    if (v === about.name) return; if (all.has(v)) throw failure('ConstraintError', 'The name is taken.');
    if (store) $.dbChange(t.db.name, t[S].id, 'renameIndex', store[S].about.id, about.id, v); else $.dbChange(t.db.name, t[S].id, 'renameStore', about.id, v);
    all.delete(about.name); about.name = v; all.set(v, about);
  }
  get(k) { return this[TELL](rangeOf(k, true), 1, l => l.length ? this[S].value(l[0]) : undefined); }
  getKey(k) { return this[TELL](rangeOf(k, true), 1, l => l.length ? $.dbUnkey(l[0][1]) : undefined); }
  getAll(q, n) { return this[TELL](rangeOf(q), n >>> 0, l => { const { t, at } = this[S]; return $.dbGetAll(t.db.name, t[S].id, at[0], l.map(f => f[1])).map(b => b === undefined ? undefined : $.unpack(b, reviver([]))); }); }
  getAllKeys(q, n) { return this[TELL](rangeOf(q), n >>> 0, l => l.map(f => $.dbUnkey(f[1]))); }
  count(q) { const range = rangeOf(q), { t, at } = this[S]; checked(this); return ask(t, this, () => $.dbCount(t.db.name, t[S].id, ...at, range)); }
  openCursor(q, d) { return openCursor(this, q, d, true); }
  openKeyCursor(q, d) { return openCursor(this, q, d, false); }
  [TELL](range, n, f) { const { t, at } = this[S]; checked(this); return ask(t, this, () => { const l = $.dbFind(t.db.name, t[S].id, ...at, range, null, null, false, false, n), out = []; for (let i = 0; i < l.length; i += 2) out.push([l[i], l[i + 1]]); return f(out); }); }
}
class IDBObjectStore extends Source {
  constructor(k = undefined, t, about) { super(); if (k !== S) illegal(); hidden(this, S, { t, about, at: [about.id, null], store: null, indexes: new Map(), value: f => valueAt(t, about.id, f[1]) }); }
  get transaction() { return this[S].t; } get autoIncrement() { return this[S].about.auto; } get indexNames() { return strings(this[S].about.indexes.keys()); }
  put(v, k = undefined) { return store(this, v, k, false); } add(v, k = undefined) { return store(this, v, k, true); }
  delete(k) { const range = rangeOf(k, true), { t, about } = this[S]; checked(this); mustWrite(t); return ask(t, this, () => $.dbRemove(t.db.name, t[S].id, about.id, range)); }
  clear() { const { t, about } = this[S]; checked(this); mustWrite(t); return ask(t, this, () => $.dbRemove(t.db.name, t[S].id, about.id, EVERYTHING)); }
  index(name) {
    const { t, about, indexes } = this[S], i = about.indexes.get(String(name)); if (t[S].finished || about.deleted) throw failure('InvalidStateError', 'The transaction has finished.');
    if (!i) throw failure('NotFoundError', 'The specified index was not found.');
    let o = indexes.get(i); if (!o) indexes.set(i, o = new IDBIndex(S, this, i)); return o;
  }
  createIndex(name, path, o = {}) {
    const { t, about } = this[S]; name = String(name); o = o || {}; checked(this);
    if (t[S].mode !== 'versionchange') throw failure('InvalidStateError', 'The database is not running a version change transaction.');
    if (!t[S].active) throw failure('TransactionInactiveError', 'The transaction is not active.');
    if (about.indexes.has(name)) throw failure('ConstraintError', 'An index with the specified name already exists.');
    const text = pathOf(path === null || path === undefined ? String(path) : path), db = t.db.name, id = t[S].id;
    const i = { id: 0, name, path: JSON.parse(text), unique: !!o.unique, multi: !!o.multiEntry };
    if (i.multi && Array.isArray(i.path)) throw failure('InvalidAccessError', 'The keyPath argument was an array and the multiEntry option is true.');
    i.id = $.dbChange(db, id, 'addIndex', about.id, name, text, i.unique, i.multi); about.indexes.set(name, i);
    // What is there already gets its keys now.
    const fill = () => { const l = $.dbFind(db, id, about.id, null, EVERYTHING, null, null, false, false, 0); for (let n = 0; n < l.length; n += 2) { const keys = keysIn(valueAt(t, about.id, l[n]), i); if (keys.length) $.dbFill(db, id, about.id, i.id, l[n], keys); } };
    if (t[S].queue.length || $.dbCount(db, id, about.id, null, EVERYTHING)) { const r = new IDBRequest(S, null, t); t[S].queue.push([r, fill]); }
    return this.index(name);
  }
  deleteIndex(name) {
    const { t, about } = this[S], i = about.indexes.get(name = String(name)); checked(this);
    if (t[S].mode !== 'versionchange') throw failure('InvalidStateError', 'The database is not running a version change transaction.');
    if (!t[S].active) throw failure('TransactionInactiveError', 'The transaction is not active.');
    if (!i) throw failure('NotFoundError', 'The specified index was not found.');
    about.indexes.delete(name); i.deleted = true; later(t, () => $.dbChange(t.db.name, t[S].id, 'dropIndex', about.id, i.id));
  }
}
class IDBIndex extends Source {
  constructor(k = undefined, store, about) { super(); if (k !== S) illegal(); const { t } = store[S], id = store[S].about.id; hidden(this, S, { t, about, store, at: [id, about.id], value: f => valueAt(t, id, f[1]) }); }
  get objectStore() { return this[S].store; } get unique() { return this[S].about.unique; } get multiEntry() { return this[S].about.multi; }
}
const store = (o, v, k, only) => {
  const { t, about } = o[S], s = t[S], { path } = about; checked(o); mustWrite(t);
  if (!s.active) throw failure('TransactionInactiveError', 'The transaction is not active.');
  if (path !== null && k !== undefined) throw failure('DataError', 'The object store uses in-line keys and the key parameter was provided.');
  if (path === null && k === undefined && !about.auto) throw failure('DataError', 'The object store uses out-of-line keys and has no key generator and the key parameter was not provided.');
  let key = k === undefined ? null : keyOf(k), bytes = $.pack(v, describer([])), copy = path !== null || about.indexes.size ? $.unpack(bytes, reviver([])) : v, inject = false;
  if (path !== null) {
    const x = along(copy, path);
    if (x === NONE) { if (!about.auto) throw failure('DataError', "Evaluating the object store's key path did not yield a value."); inject = true; if (copy === null || typeof copy !== 'object') throw failure('DataError', 'A generated key could not be inserted into the value.'); }
    else { k = x; key = $.dbKey(x); if (key === null) throw failure('DataError', "Evaluating the object store's key path yielded a value that is not a valid key."); }
  }
  return ask(t, o, () => {
    const db = t.db.name;
    if (key === null) {
      k = $.dbNextKey(db, s.id, about.id, undefined); key = $.dbKey(k);
      if (inject) { let at = copy; const parts = path.split('.'), last = parts.pop(); for (const p of parts) at = Object.hasOwn(at, p) ? at[p] : at[p] = {}; at[last] = k; bytes = $.pack(copy, describer([])); }
    } else if (about.auto && typeof k === 'number' && k >= 1) $.dbNextKey(db, s.id, about.id, k);
    const list = []; for (const i of about.indexes.values()) for (const x of keysIn(copy, i)) list.push(i.id, x);
    $.dbPut(db, s.id, about.id, key, bytes, list, only);
    return $.dbUnkey(key);
  });
};
class IDBCursor {
  constructor(k = undefined, source, range, direction, r, full) { if (k !== S) illegal(); hidden(this, S, { source, range, direction, request: r, full, place: null, ready: false }); }
  get source() { return this[S].source; } get direction() { return this[S].direction; } get request() { return this[S].request; }
  get key() { return this[S].key; } get primaryKey() { return this[S].primary; }
  continue(k = undefined) {
    const s = this[S], b = k === undefined ? null : keyOf(k); waits(this);
    if (b) { const c = $.dbCompare(b, s.place[0]); if (s.direction.startsWith('next') ? c <= 0 : c >= 0) throw failure('DataError', "The parameter is not ahead of the cursor's position."); }
    goOn(this, 1, b);
  }
  advance(n) { n = n >>> 0; if (!n) throw new TypeError('A count argument with value 0 (zero) was supplied, must be greater than 0.'); waits(this); goOn(this, n, null); }
  continuePrimaryKey(k, p) { const a = keyOf(k), b = keyOf(p); if (!(this.source instanceof IDBIndex) || this.direction.endsWith('unique')) throw failure('InvalidAccessError', 'The cursor does not support this.'); waits(this); goOn(this, 1, a, b); }
  update(v) {
    const { source, place, full } = this[S], o = source[S].store || source; mustWrite(source[S].t); waits(this); if (!full) throw failure('InvalidStateError', 'The cursor is a key cursor.');
    const { about } = o[S];
    if (about.path === null) return store(o, v, this.primaryKey, false);
    const k = along(v, about.path), b = k === NONE ? null : $.dbKey(k); if (!b || $.dbCompare(b, place[1])) throw failure('DataError', "The effective object store of this cursor uses in-line keys and evaluating the key path of the value parameter results in a different value than the cursor's effective key.");
    return store(o, v, undefined, false);
  }
  delete() { const { source, place, full } = this[S], o = source[S].store || source; mustWrite(source[S].t); waits(this); if (!full) throw failure('InvalidStateError', 'The cursor is a key cursor.'); const { t, about } = o[S]; return ask(t, this, () => $.dbRemove(t.db.name, t[S].id, about.id, [place[1], false, place[1], false])); }
}
class IDBCursorWithValue extends IDBCursor { get value() { const s = this[S]; if (!('value' in s)) s.value = s.source[S].value(s.place); return s.value; } set value(v) {} }
const waits = c => { const s = c[S]; if (!s.source[S].t[S].active) throw failure('TransactionInactiveError', 'The transaction is not active.'); checked(s.source); if (!s.ready) throw failure('InvalidStateError', 'The cursor is being iterated or has iterated past its end.'); };
const seek = (c, n, key, primary) => {
  const s = c[S], { t, at } = s.source[S], back = s.direction.startsWith('prev'), unique = s.direction.endsWith('unique');
  let range = s.range, after = s.place;
  if (key) { range = range.slice(); if (back) { range[2] = key; range[3] = false; } else { range[0] = key; range[1] = false; } if (!primary) after = null; }
  for (;;) {
    const l = $.dbFind(t.db.name, t[S].id, ...at, range, after ? after[0] : null, after ? after[1] : null, back, unique, n);
    if (l.length < 2 * n) { s.place = null; delete s.key; delete s.primary; delete s.value; return null; }
    s.place = l.slice(-2);
    if (primary) { const x = $.dbCompare(s.place[0], key), y = $.dbCompare(s.place[1], primary); if (back ? x > 0 || !x && y > 0 : x < 0 || !x && y < 0) { after = s.place; continue; } }
    break;
  }
  s.key = $.dbUnkey(s.place[0]); s.primary = $.dbUnkey(s.place[1]); delete s.value;
  // Later changes must not show through.
  if (s.full) s.value = s.source[S].value(s.place);
  s.ready = true; return c;
};
const goOn = (c, n, key, primary) => { const s = c[S], r = s.request, t = s.source[S].t; s.ready = false; r[S].state = 'pending'; t[S].queue.push([r, () => seek(c, n, key, primary)]); };
const openCursor = (o, q, d = 'next', full) => {
  const range = rangeOf(q); checked(o); if (!DIRECTIONS.includes(d)) throw new TypeError(`The provided value '${d}' is not a valid enum value of type IDBCursorDirection.`);
  let c; const r = ask(o[S].t, o, () => seek(c, 1, null)); c = new (full ? IDBCursorWithValue : IDBCursor)(S, o, range, d, r, full); return r;
};
const IDBRecord = sealed('IDBRecord', 'key primaryKey value');
hidden(Source.prototype, 'getAllRecords', { getAllRecords(o = {}) {
  const { query, count = 0, direction = 'next' } = o || {}, range = rangeOf(query), n = count >>> 0; if (!DIRECTIONS.includes(direction)) throw new TypeError(`Failed to execute 'getAllRecords' on '${this[Symbol.toStringTag]}': Failed to read the 'direction' property from 'IDBGetAllOptions': The provided value '${direction}' is not a valid enum value of type IDBCursorDirection.`);
  const { t, at } = this[S]; checked(this); return ask(t, this, () => {
    const l = $.dbFind(t.db.name, t[S].id, ...at, range, null, null, direction.startsWith('prev'), direction.endsWith('unique'), n), out = [], keys = []; for (let i = 0; i < l.length; i += 2) keys.push(l[i + 1]);
    $.dbGetAll(t.db.name, t[S].id, at[0], keys).forEach((b, i) => out.push(new IDBRecord(S, { key: $.dbUnkey(l[2 * i]), primaryKey: $.dbUnkey(keys[i]), value: b === undefined ? undefined : $.unpack(b, reviver([])) }))); return out;
  });
} }.getAllRecords);
class IDBFactory {
  open(name, version = undefined) {
    need(arguments, 1); if (version !== undefined) { version = Math.trunc(+version); if (!(version >= 1 && version <= Number.MAX_SAFE_INTEGER)) throw new TypeError(version === 0 ? 'The version provided must not be 0.' : "Value is outside the 'unsigned long long' value range."); }
    const r = new IDBOpenDBRequest(S, null, null); hidden(r, 'base', String(name)); OPENING.set($.dbOpen(String(name), version), r); return r;
  }
  deleteDatabase(name) { need(arguments, 1); const r = new IDBOpenDBRequest(S, null, null); OPENING.set($.dbDelete(String(name)), r); return r; }
  databases() { return Promise.resolve($.dbNames().filter(([name]) => name[0] !== '\0').map(([name, version]) => ({ name, version }))); }
  cmp(a, b) { need(arguments, 2); return $.dbCompare(keyOf(a), keyOf(b)); }
}
$.dbEvent = (kind, id, a, b, c, transaction) => {
  if (kind === 'started') { const t = TRANSACTIONS.get(id); if (t) { t[S].started = true; pump(t); } return; }
  if (kind === 'change') { const d = CONNECTIONS.get(id); if (d && !d[S].closed) tell(d, new IDBVersionChangeEvent('versionchange', { oldVersion: a, newVersion: b })); return; }
  const r = OPENING.get(id); if (!r) return;
  // Some left when they were asked to.
  if (kind === 'blocked') { $.task(() => { if (OPENING.has(id)) tell(r, new IDBVersionChangeEvent('blocked', { oldVersion: a, newVersion: b })); }); return; }
  OPENING.delete(id);
  if (kind === 'refused') { settled(r, undefined, failure(a, a === 'VersionError' ? 'The requested version is less than the existing version.' : 'Internal error opening backing store for indexedDB.open.')); tell(r, new Event('error', { bubbles: true, cancelable: true })); return; }
  if (kind === 'deleted') { settled(r, undefined); tell(r, new IDBVersionChangeEvent('success', { oldVersion: a, newVersion: null })); return; }
  const d = new IDBDatabase(S, r.base, b, a); settled(r, d);
  if (c === null) { tell(r, new Event('success')); return; }
  const t = new IDBTransaction(S, d, [], 'versionchange');
  Object.assign(t[S], { id: transaction, started: true, before: c, request: r }); TRANSACTIONS.set(transaction, t); d[S].upgrade = t; r[S].transaction = t;
  tell(r, new IDBVersionChangeEvent('upgradeneeded', { oldVersion: c, newVersion: b }));
  const bad = threw; $.jobs(); t[S].active = false;
  if (bad) abandon(t, failure('AbortError', 'Uncaught exception in event handler.')); else pump(t);
};
[Source].forEach(c => { for (const k of Object.getOwnPropertyNames(c.prototype)) if (k !== 'constructor') for (const to of [IDBObjectStore, IDBIndex]) Object.defineProperty(to.prototype, k, Object.getOwnPropertyDescriptor(c.prototype, k)); });
[IDBFactory, IDBKeyRange, IDBRequest, IDBOpenDBRequest, IDBDatabase, IDBTransaction, IDBObjectStore, IDBIndex, IDBCursor, IDBCursorWithValue, DOMStringList].forEach(c => { tagged(c); expose(c); });
{ const all = new IDBFactory(); getters(window, { indexedDB: () => all }); }

// ---- The whole screen ----

const FULL = { e: null, asked: null, leaving: [] };
const fullElement = () => { let e = FULL.e; if (!e) return null; for (let r; (r = e.getRootNode()) instanceof ShadowRoot;) e = r.host; return e; };
const fullEvent = (e, type) => dispatch(e && e.isConnected ? e : doc, trust(new Event(type, { bubbles: true, composed: true })), true);
const cover = e => { const old = FULL.e; if (old) old.removeAttribute('data-fastshark-fullscreen'); FULL.e = e; $.isFull(!!e); if (e) e.setAttribute('data-fastshark-fullscreen', ''); $.task(() => { for (const t of new Set([old, e])) if (t instanceof Media) bar(t); fullEvent(e || old, 'fullscreenchange'); }); };
const enterFull = e => new Promise((ok, no) => {
  const deny = m => { $.task(() => fullEvent(e, 'fullscreenerror')); no(new TypeError(m)); };
  if (!e.isConnected) return deny('Element is not connected');
  if (FULL.e === e) return ok();
  if (FULL.e) { cover(e); return ok(); }
  if (!$.acting()) return deny('Permissions check failed');
  if (FULL.asked) FULL.asked[2]('Fullscreen request denied');
  FULL.asked = [e, ok, deny]; $.goFull(true);
});
const leaveFull = () => FULL.e ? new Promise(ok => { FULL.leaving.push(ok); $.goFull(false); }) : Promise.reject(new TypeError('Document not active'));
// The browser has the last word.
$.fullscreen = on => {
  const a = FULL.asked; FULL.asked = null;
  if (on) { if (a && a[0].isConnected) { cover(a[0]); a[1](); } else if (!FULL.e) $.goFull(false); return; }
  if (a) a[2]('Fullscreen request denied');
  if (FULL.e) { const e = FULL.e, gone = !e.isConnected; cover(null); if (gone) $.goFull(false); $.frameScreen(e, false); }
  for (const ok of FULL.leaving.splice(0)) ok();
};

// The page in a frame wants the whole screen, and gets it with the element of the frame.
$.frameWants = (e, on) => {
  if (!on) { if (FULL.e === e) $.goFull(false); return; }
  if (FULL.asked) FULL.asked[2]('Fullscreen request denied');
  FULL.asked = [e, () => $.frameScreen(e, true), () => $.frameScreen(e, false)]; $.goFull(true);
};
$.frameFull = (on, e) => { if (on && e) cover(e); else if (FULL.e === e) cover(null); };

// ---- Films and music ----

const M = $.shared('media');
class TimeRanges {
  constructor(key = undefined, all) { if (key !== S) illegal(TimeRanges); hidden(this, S, all); }
  get length() { return this[S].length / 2; }
  start(i) { return rangeAt(this, i, 0, 'start'); } end(i) { return rangeAt(this, i, 1, 'end'); }
}
const rangeAt = (r, i, side, name) => { i = i >>> 0; if (i >= r.length) throw new DOMException(`Failed to execute '${name}' on 'TimeRanges': The index provided (${i}) is greater than or equal to the maximum bound (${r.length}).`, 'IndexSizeError'); return r[S][2 * i + side]; };
class MediaError {
  constructor(key = undefined, code, message) { if (key !== S) illegal(MediaError); hidden(this, S, [code, message]); }
  get code() { return this[S][0]; } get message() { return this[S][1]; }
}
constants(MediaError, { MEDIA_ERR_ABORTED: 1, MEDIA_ERR_NETWORK: 2, MEDIA_ERR_DECODE: 3, MEDIA_ERR_SRC_NOT_SUPPORTED: 4 });

const mediaOf = e => {
  let m = e[M];
  if (!m) hidden(e, M, m = { network: 0, ready: 0, film: false, paused: true, wants: true, error: null, src: '', at: 0, rate: 1, usual: 1, since: now(), muted: e.hasAttribute('muted'), volume: 1, seeking: false, waits: [], source: null, object: null, size: [0, 0], first: false, turn: 0, tick: 0, frames: new Map(), pitch: true, told: 0 });
  return m;
};
// Those that play are kept, even if no script knows them any more.
const PLAYING = new Set(), SOURCES = new Map();
// Those that load a file: somebody may wait for that without having them any more.
const LOADING = new Set();
const say = (e, type) => { if (e[M]) signs(e, e[M], type); dispatch(e, trust(new Event(type)), true); };
const signs = (e, m, type) => {
  if (type === 'waiting') m.waiting = true; else if (/^(playing|pause|seeked|canplay|emptied|ended)$/.test(type)) m.waiting = m.stuck = false; else if (type === 'stalled') m.stuck = true; else if (type === 'progress') m.stuck = false;
  const all = [!m.paused && 'playing', m.muted && 'muted', m.seeking && 'seeking', m.waiting && !m.paused && 'buffering', m.waiting && m.stuck && !m.paused && 'stalled'].filter(Boolean).join(' ');
  marked(e, 'data-fastshark-media', all || null);
};
const soon = (e, m, ...types) => { const turn = m.turn; $.task(() => { for (const t of types) if (m.turn === turn) say(e, t); }); };
const giveUp = (m, name, message) => { const all = m.waits; m.waits = []; for (const w of all) w[1](new DOMException(message, name)); };
const grant = m => { const all = m.waits; m.waits = []; for (const w of all) w[0](); };
const loud = (e, m) => {
  if (m.film) { $.film(e, 'volume', m.muted || m.trial ? 0 : m.volume); bar(e); }
  if (m.paused || m.free || !audible(e, m)) return;
  // Sound came later, as a film that began without it may not do by itself.
  if (!$.active()) e.pause(); else tries(e, m);
};
// Sound that nobody asked for is not wanted.
const audible = (e, m) => !m.muted && m.volume > 0, allowed = (e, m) => !audible(e, m) || $.active();
// One among others that the page lists, such as a post. Once such a film had to
// be silent, so are all in this page that nobody asks for.
let hushed = false;
const isEntry = e => { for (let n = e; n && !hushed; n = n.parentElement || $.host(n.getRootNode())) if (n.localName === 'article' || /^(article|feed)$/.test(n.getAttribute('role'))) return true; return hushed; };
// The user has clicked it, or it is what the page is about.
const wanted = (e, m) => {
  if (!(e instanceof HTMLVideoElement) || m.object && streams.used() && m.object instanceof streams('MediaStream') || FULL.e === e || SMALL.e === e) return true;
  const [ago, x, y] = $.lastAct() || [Infinity], entry = isEntry(e); if (!entry && ago < 1000) return true; if (!e.isConnected) return false;
  const r = e.getBoundingClientRect(), [w, h] = [window.innerWidth, window.innerHeight]; if (ago < 10000 && x >= r.left && x < r.right && y >= r.top && y < r.bottom && (!entry || now() - ago > m.since)) return true;
  if (entry) return ago < 1000 && x === undefined;
  return Math.max(0, Math.min(r.right, w) - Math.max(r.left, 0)) * Math.max(0, Math.min(r.bottom, h) - Math.max(r.top, 0)) > w * h * .3;
};
// Small films, such as those in advertisements, may not begin to speak by
// themselves. As players often get their size late, there is some time first.
const tries = (e, m) => {
  if (m.free || m.trial || !audible(e, m)) return; if (wanted(e, m)) { m.free = true; return; }
  if (isEntry(e)) { hushed = true; e.muted = true; return; }
  let n = 0; const over = ok => { clearInterval(m.trial); m.trial = 0; if (ok) m.free = true; else if (!m.paused && audible(e, m)) e.pause(); loud(e, m); };
  m.trial = setInterval(() => { if (m.paused || !audible(e, m)) over(false); else if (wanted(e, m)) over(true); else if (++n > 20) over(false); }, 100); loud(e, m);
};
// Films that begin by themselves only play where somebody sees them.
let sight = null; const inSight = new WeakMap(), sighted = e => { sight ||= new IntersectionObserver(l => { for (const { target: e, isIntersecting: on } of l) { const m = mediaOf(e), was = inSight.get(e); inSight.set(e, on); if (on) begins(e, m); else if (was && m.auto && !m.paused && !audible(e, m)) { e.pause(); m.wants = m.auto = true; } } }); if (!inSight.has(e)) { inSight.set(e, false); sight.observe(e); } return inSight.get(e); };

const ticking = (e, m) => {
  clearInterval(m.tick); m.tick = 0;
  const on = !m.paused && m.film;
  if (on) { PLAYING.add(e); m.tick = setInterval(() => { if (m.ready >= 3 && !m.seeking) say(e, 'timeupdate'); if (m.bar) bar(e); }, 250); }
  else if (!m.seeking) PLAYING.delete(e);
  bar(e); if (e[CACHE] && e[CACHE].textTracks) captions(e); if (SMALL.e === e) $.smallPaused(m.paused);
  // Films, but not the small ones that decorate a page.
  stayAwake();
};
let awake = false; const LOCKS = new Set();
const stayAwake = () => { const now = LOCKS.size > 0 || [...PLAYING].some(p => p instanceof HTMLVideoElement && !p[M].paused && !(p[M].muted && p.loop)); if (now !== awake) { awake = now; $.awake(now); } };
// The controls that `controls` asks for. How they look is in paint.rs.
const bar = e => {
  const m = e[M]; if (!m || !m.film) return;
  if (!e.hasAttribute('controls')) { if (m.bar) { m.bar = false; $.filmBar(e); } return; }
  m.bar = true;
  const s = $.filmState(e), b = $.filmBuffered(e), sound = !(e instanceof HTMLVideoElement);
  $.filmBar(e, sound || m.paused || !!m.over, m.paused, m.hold ?? (m.ready > 0 ? s[0] : m.at), s[1] || 0, b.length ? b[b.length - 1] : 0, m.muted ? 0 : m.volume, FULL.e === e);
};
$.mediaMouse = (e, what, x, y, clicks, buttons) => {
  const m = mediaOf(e), r = e.getBoundingClientRect(), sound = !(e instanceof HTMLVideoElement);
  clearTimeout(m.hide); m.over = true; m.hide = setTimeout(() => { m.over = false; bar(e); }, 3000);
  x -= r.left; y = r.bottom - y;
  const left = r.width >= 260 ? 144 : 44, right = r.width - (sound ? 48 : 84), low = sound || y < 40;
  const to = () => Math.min(1, Math.max(0, (x - left) / (right - left))) * (e.duration || 0);
  if (what === 'down') m.hold = low && x > left - 8 && x < right + 8 && isFinite(e.duration) ? to() : null;
  else if (m.hold != null) { if (what === 'click' || !buttons) { e.currentTime = m.hold; m.hold = null; } else m.hold = to(); }
  else if (what === 'click') {
    if (clicks === 2 && !low) { m.paused ? e.play().catch(() => {}) : e.pause(); FULL.e === e ? leaveFull() : enterFull(e).catch(() => {}); }
    else if (!low || x < 40) m.paused ? e.play().catch(() => {}) : e.pause();
    else if (!sound && x > r.width - 44) FULL.e === e ? leaveFull() : enterFull(e).catch(() => {});
    else if (x > r.width - (sound ? 48 : 84)) e.muted = !e.muted;
  }
  bar(e);
};
const close = (e, m) => {
  LOADING.delete(e);
  if (m.film) $.endFilm(e);
  if (m.source) detach(m.source);
  Object.assign(m, { film: false, source: null, ready: 0, at: 0, seeking: false, size: [0, 0], first: false, shown: false, error: null });
};
const loadMedia = e => {
  const m = mediaOf(e);
  m.turn++; m.list = null;
  giveUp(m, 'AbortError', 'The play() request was interrupted by a new load request. https://goo.gl/LdLk22');
  if (m.network !== 0) {
    const played = m.at || m.film && $.filmState(e)[0];
    close(e, m); m.network = 0;
    say(e, 'emptied'); if (played) say(e, 'timeupdate');
    if (!m.paused) m.paused = true;
  }
  m.rate = m.usual; m.wants = true; ticking(e, m);
  choose(e, m);
};
const choose = (e, m) => {
  const turn = m.turn;
  m.network = 3;
  queueMicrotask(() => {
    if (m.turn !== turn) return;
    const own = m.object || e.hasAttribute('src'), list = own ? [] : [...e.children].filter(c => c.localName === 'source');
    if (!own && !list.length) { m.network = 0; return; }
    m.network = 2;
    soon(e, m, 'loadstart');
    if (m.object) return attach(e, m, m.object);
    if (own) { const src = e.getAttribute('src'), u = src && $.url(src.trim(), doc.baseURI); m.src = u ? u[0] : ''; if (u) beginMedia(e, m); else $.task(() => { if (m.turn === turn) unusable(e, m, 'MEDIA_ELEMENT_ERROR: Empty src attribute'); }); }
    else { m.list = list; nextSource(e, m); }
  });
};
const nextSource = (e, m) => {
  for (let s; s = m.list.shift();) {
    const u = s.getAttribute('src') && $.url(s.getAttribute('src').trim(), doc.baseURI);
    if (u && (!s.type || $.canPlay(s.type)) && (!s.media || matchMedia(s.media).matches)) { m.src = u[0]; m.child = s; beginMedia(e, m); return; }
    $.task(() => say(s, 'error'));
  }
  m.network = 3; m.child = null;
  // More may be added.
};
const beginMedia = (e, m) => {
  const source = SOURCES.get(m.src.split('#')[0]);
  if (source) { attach(e, m, source); return; }
  if (e.preload === 'none' && m.paused && !e.autoplay) { m.network = 1; m.sleeps = true; if (e.hasAttribute('controls')) open(e, m); soon(e, m, 'suspend'); return; }
  m.sleeps = false; LOADING.add(e); open(e, m);
  $.openFilm(e, m.src);
};
const open = (e, m) => {
  $.newFilm(e); m.film = true; if (m.keys) keyKeeper('hand')(e, m.keys); loud(e, m);
  if (m.rate !== 1) $.film(e, 'speed', m.rate);
  if (!m.paused) $.film(e, 'play', 0);
  ticking(e, m);
};
const unusable = (e, m, message) => {
  LOADING.delete(e);
  if (m.list) { const s = m.child; $.endFilm(e); m.film = false; $.task(() => say(s, 'error')); nextSource(e, m); return; }
  if (m.film) $.endFilm(e);
  if (m.source) { detach(m.source); m.source = null; }
  m.film = false; m.network = 3; m.error = new MediaError(S, 4, message); m.seeking = false; ticking(e, m);
  say(e, 'error');
  giveUp(m, 'NotSupportedError', m.src ? 'Failed to load because no supported source was found.' : 'The element has no supported sources.');
};
const nowPlaying = (e, m) => { say(e, 'playing'); grant(m); };
const begins = (e, m) => {
  // By itself, as the page wished.
  if (m.wants && m.paused && e.hasAttribute('autoplay') && m.ready >= 4 && allowed(e, m) && (audible(e, m) || sighted(e))) { m.paused = false; m.wants = false; m.auto = true; tries(e, m); $.film(e, 'play', 0); ticking(e, m); say(e, 'play'); nowPlaying(e, m); }
};
// What the browser calls a loudspeaker that the page knows; the usual one has no name.
const speakerOf = (id, why) => { if (id === '' || id === 'default') return ''; const l = streams('places')().filter(d => d.kind === 'audiooutput'); if (!l.some(d => d.deviceId === id)) { if (why === undefined) return ''; if (!why.startsWith('A') && !l.some(d => d.deviceId)) throw new DOMException('No permission to use requested device', 'SecurityError'); throw new DOMException(why, 'NotFoundError'); } return id; };
if (!$.secure) { delete HTMLMediaElement.prototype.sinkId; delete HTMLMediaElement.prototype.setSinkId; }
// In line with everything else, so that `playing` never comes before `play`.
$.filmEvent = (e, kind, a, b) => { const m = mediaOf(e), turn = m.turn; $.task(() => { if (m.turn === turn) filmEvent(e, m, turn, kind, a, b); }); };
const filmEvent = (e, m, turn, kind, a, b) => { filmTells(e, m, turn, kind, a, b); if (m.bar || e.hasAttribute('controls')) bar(e); };
const filmTells = (e, m, turn, kind, a, b) => {
  const gone = () => m.turn !== turn;
  if (!m.film) return;
  if (kind === 'size') { const old = m.size; m.size = [a, b]; if ((old[0] !== a || old[1] !== b) && m.first) say(e, 'resize'); return; }
  if (kind === 'locked') { for (const [initDataType, initData] of $.filmNotes(e)) if (keyKeeper) { dispatch(e, trust(new (keyKeeper('MediaEncryptedEvent'))('encrypted', { initDataType, initData })), true); if (gone()) return; } return; }
  if (kind === 'thirsty') { say(e, 'waitingforkey'); return; }
  if (kind === 'duration') { if (m.ready > 0) say(e, 'durationchange'); return; }
  if (kind === 'loaded') {
    if (a) { m.network = 1; say(e, 'progress'); if (!gone()) say(e, 'suspend'); }
    else { m.network = 2; const t = now(); if (t - m.told > 340) { m.told = t; say(e, 'progress'); } }
    return;
  }
  if (kind === 'failed') {
    if (m.ready === 0) { unusable(e, m, 'DEMUXER_ERROR_COULD_NOT_OPEN: DemuxerOpen Error'); return; }
    m.error = new MediaError(S, 3, 'PIPELINE_ERROR_DECODE'); m.network = 1; say(e, 'error'); giveUp(m, 'AbortError', 'The play() request was interrupted.'); return;
  }
  if (kind === 'ready') {
    const old = m.ready; m.ready = a; if (a >= (e.preload === 'metadata' ? 1 : 3)) LOADING.delete(e);
    if (old < 1 && a >= 1) {
      if (m.at) { const t = m.at; m.at = 0; $.film(e, 'seek', t); m.seeking = true; }
      say(e, 'durationchange'); if (gone()) return;
      if (e instanceof HTMLVideoElement) { m.first = true; say(e, 'resize'); if (gone()) return; }
      say(e, 'loadedmetadata'); if (gone()) return;
    }
    if (old < 2 && a >= 2 && !m.shown) { m.shown = true; say(e, 'loadeddata'); if (gone()) return; }
    if (m.seeking) return;
    if (old >= 3 && a < 3 && !m.paused && !$.filmState(e)[6]) { say(e, 'timeupdate'); if (!gone()) say(e, 'waiting'); return; }
    if (old < 3 && a >= 3) { say(e, 'canplay'); if (gone()) return; }
    // After a `play` that may still wait.
    $.task(() => {
      if (gone()) return;
      if (old < 3 && a >= 3 && !m.paused) { nowPlaying(e, m); if (gone()) return; }
      if (old < 4 && a >= 4) { say(e, 'canplaythrough'); if (!gone()) begins(e, m); }
    });
    return;
  }
  if (kind === 'seeked') {
    if (!m.seeking || $.filmState(e)[5]) return;
    m.seeking = false; ticking(e, m); say(e, 'timeupdate'); if (gone()) return;
    const more = m.ready < 3 ? [] : ['canplay', ...(m.paused ? [] : ['playing']), ...(m.ready < 4 ? [] : ['canplaythrough'])];
    if (more.length) soon(e, m, ...more);
    say(e, 'seeked'); if (more[1] === 'playing') grant(m);
    return;
  }
  if (kind === 'ended') {
    say(e, 'timeupdate'); if (gone()) return;
    if (e.loop) { e.currentTime = 0; return; }
    if (!m.paused) { m.paused = true; $.film(e, 'pause', 0); ticking(e, m); say(e, 'pause'); if (gone()) return; }
    say(e, 'ended');
  }
};
const watchFrames = (e, m) => {
  if (m.watching) return;
  m.watching = true; let last = m.film ? $.filmState(e)[7] : 0;
  const look = t => {
    if (!m.frames.size) { m.watching = false; return; }
    const s = $.filmState(e);
    if (s && s[7] !== last && s[9] !== null) {
      last = s[7]; const all = [...m.frames]; m.frames.clear();
      const about = { presentationTime: t, expectedDisplayTime: t + 16, width: m.size[0], height: m.size[1], mediaTime: s[9], presentedFrames: s[7], processingDuration: 0.005 };
      for (const [, f] of all) try { f(t, about); } catch (x) { report(x); }
    }
    frame(look);
  };
  frame(look);
};
let frameNumber = 0;

// Whoever changes a cue or a track has to be seen by the film.
const retold = t => { if (t && t[S].e) captions(t[S].e); };
class TextTrackCue extends EventTarget {
  constructor(a = undefined, b) { super(); if (new.target === TextTrackCue) illegal(TextTrackCue); hidden(this, S, { id: '', startTime: +a, endTime: +b, pauseOnExit: false, track: null, text: '' }); }
  get track() { return this[S].track; }
}
const cueParts = (c, all) => { for (const k in all) accessor(c.prototype, k, function () { return this[S][k]; }, function (v) { v = all[k].call(this, v); if (v === undefined) return; this[S][k] = v; const t = this[S].track; if (t && k === 'startTime') t[S].cues.sort(inOrder); retold(t); }); };
const inOrder = (a, b) => a.startTime - b.startTime || b.endTime - a.endTime;
cueParts(TextTrackCue, { id: String, startTime: Number, endTime: Number, pauseOnExit: Boolean });
class VTTCue extends TextTrackCue {
  constructor(a, b, t) { need(arguments, 3); for (const v of [a, b]) if (!Number.isFinite(+v) && !(v === b && +v === Infinity)) throw new TypeError("Failed to construct 'VTTCue': The provided double value is non-finite."); super(a, b); Object.assign(this[S], { text: String(t), region: null, vertical: '', snapToLines: true, line: 'auto', position: 'auto', size: 100, align: 'center' }); }
  getCueAsHTML() { return cueNodes(this.text); }
}
{ const part = v => { if (v === 'auto') return v; v = +v; if (!(v >= 0 && v <= 100)) throw new DOMException(`The value provided (${v}) is outside the range [0, 100].`, 'IndexSizeError'); return v; }, one = (...l) => v => l.includes(v) ? v : undefined;
  cueParts(VTTCue, { text: String, region: v => v, vertical: one('', 'rl', 'lr'), snapToLines: Boolean, line: v => v === 'auto' ? v : +v, position: part, size: part, align: one('start', 'center', 'end', 'left', 'right') }); }
const cueNodes = text => {
  const f = doc.createDocumentFragment(), way = [f], names = [''], plain = t => t.replace(/&(amp|lt|gt|nbsp|lrm|rlm|quot|#\d+|#x[\da-f]+);/gi, (_, n) => ({ amp: '&', lt: '<', gt: '>', nbsp: '\u00a0', lrm: '\u200e', rlm: '\u200f', quot: '"' })[n.toLowerCase()] || String.fromCodePoint(n[1] === 'x' ? parseInt(n.slice(2), 16) : +n.slice(1) || 65533));
  for (const [, tag, t] of text.matchAll(/<([^>]*)>?|([^<]+)/g)) {
    const at = way[way.length - 1], name = names[names.length - 1]; if (t !== undefined) { at.append(plain(t)); continue; }
    const m = /^(\/?)(c|i|b|u|v|ruby|rt|lang)?((?:\.[^\s.]+)*)(?:\s+([^]*))?$/.exec(tag);
    if (/^[\d:.]+$/.test(tag)) { at.append(doc.createProcessingInstruction('timestamp', tag)); continue; } if (!m || !m[2]) continue;
    if (m[1]) { const n = name === m[2] ? 1 : m[2] === 'ruby' && name === 'rt' ? 2 : 0; way.length -= n; names.length -= n; continue; }
    const e = doc.createElement({ c: 'span', v: 'span', lang: 'span' }[m[2]] || m[2]); if (m[4]) { if (m[2] === 'v') e.title = plain(m[4].trim()); if (m[2] === 'lang') e.lang = plain(m[4].trim()); } if (m[3]) e.className = m[3].slice(1).replaceAll('.', ' '); at.append(e); way.push(e); names.push(m[2]);
  }
  return f;
};
const cueTime = t => { const m = /^(?:(\d{2,}):)?([0-5]\d):([0-5]\d)\.(\d{3})$/.exec(t); return m && (m[1] || 0) * 3600 + m[2] * 60 + +m[3] + m[4] / 1000; };
const readCues = text => {
  text = text.replace(/\0/g, '\ufffd').replace(/\r\n?/g, '\n'); if (text[0] === '\ufeff') text = text.slice(1); if (!/^WEBVTT(?![^ \t\n])/.test(text)) return null;
  const out = [], lines = text.split('\n'); let i = 1; while (i < lines.length && lines[i]) i++;
  while (i < lines.length) {
    while (i < lines.length && !lines[i]) i++; if (i >= lines.length) break;
    let id = '', l = lines[i]; if (!l.includes('-->')) { id = l; if (i + 1 < lines.length && lines[i + 1].includes('-->')) l = lines[++i]; else { while (i < lines.length && lines[i] && !lines[i].includes('-->')) i++; continue; } }
    const m = /^\s*([\d:.]+)[ \t]*-->[ \t]*([\d:.]+)(?:[ \t]+(.*))?$/.exec(l), body = []; i++; while (i < lines.length && lines[i] && !lines[i].includes('-->')) body.push(lines[i++]);
    const a = m && cueTime(m[1]), b = m && cueTime(m[2]); if (!m || a === null || b === null) continue;
    const c = new VTTCue(a, b, body.join('\n')); c.id = id;
    for (const s of (m[3] || '').split(/[ \t]+/)) {
      const at = s.indexOf(':'), k = s.slice(0, at), v = s.slice(at + 1).split(',')[0], p = /^\d+(\.\d+)?%$/.test(v) && parseFloat(v) <= 100 ? parseFloat(v) : null; if (at < 1) continue;
      if (k === 'vertical' || k === 'align') c[k] = v; else if (k === 'size') { if (p !== null) c.size = p; } else if (k === 'position') { if (p !== null) { c.position = p; } }
      else if (k === 'line') { if (p !== null) { c.line = p; c.snapToLines = false; } else if (/^-?\d+$/.test(v)) c.line = +v; else continue; }
    }
    out.push(c);
  }
  return out;
};
class TextTrackCueList { constructor(k = undefined, l) { if (k !== S) illegal(TextTrackCueList); hidden(this, S, l); return new Proxy(this, { get: (t, k) => typeof k === 'string' && /^\d+$/.test(k) ? t[S][k] : Reflect.get(t, k, t), has: (t, k) => typeof k === 'string' && /^\d+$/.test(k) ? k in t[S] : k in t, ownKeys: t => [...Object.keys(t[S]), ...Reflect.ownKeys(t)], getOwnPropertyDescriptor: (t, k) => typeof k === 'string' && k in t[S] && /^\d+$/.test(k) ? { value: t[S][k], enumerable: true, configurable: true } : Reflect.getOwnPropertyDescriptor(t, k) }); } get length() { return this[S].length; } getCueById(id) { return this[S].find(c => c.id === id) || null; } [Symbol.iterator]() { return this[S][Symbol.iterator](); } }
class TextTrack extends EventTarget {
  constructor(key = undefined, kind, label, language, id = '', mode = 'hidden') { super(); if (key !== S) illegal(TextTrack); hidden(this, S, { kind, label, language, id, mode, cues: [], active: [], e: null, owner: null }); this[S].list = new TextTrackCueList(S, this[S].cues); }
  get mode() { return this[S].mode; } set mode(v) { const s = this[S]; if (!['disabled', 'hidden', 'showing'].includes(v) || v === s.mode) return; s.mode = v; s.chosen = true; if (v !== 'disabled') fetchCues(s.owner); retold(this); if (s.e) { const l = s.e.textTracks; $.task(() => say(l, 'change')); } }
  get cues() { return this[S].mode === 'disabled' ? null : this[S].list; } get activeCues() { const s = this[S]; return s.mode === 'disabled' ? null : new TextTrackCueList(S, s.cues.filter(c => s.active.includes(c))); }
  addCue(c) { need(arguments, 1); if (!(c instanceof TextTrackCue)) throw new TypeError("Failed to execute 'addCue' on 'TextTrack': parameter 1 is not of type 'TextTrackCue'."); if (c.track) c.track.removeCue(c); c[S].track = this; this[S].cues.push(c); this[S].cues.sort(inOrder); retold(this); }
  removeCue(c) { need(arguments, 1); const l = this[S].cues, i = l.indexOf(c); if (i < 0) throw new DOMException("Failed to execute 'removeCue' on 'TextTrack': The specified cue is not listed in the TextTrack's list of cues.", 'NotFoundError'); l.splice(i, 1); c[S].track = null; retold(this); }
}
getters(TextTrack.prototype, Object.fromEntries(['kind', 'label', 'language', 'id'].map(k => [k, function () { const s = this[S], e = s.owner; return e ? { kind: e.kind, label: e.label, language: e.srclang, id: e.id }[k] : s[k]; }])));
const fetchCues = async e => {
  if (!e) return; const src = e.getAttribute('src'), u = src && $.url(src.trim(), doc.baseURI), s = e.track[S]; if (!u || s.src === u[0] || s.mode === 'disabled' || !s.e) return;
  s.src = u[0]; e[READ] = 1; s.cues.length = 0; let l = null;
  try { const r = await fetch(u[0], s.e.crossOrigin === null ? { mode: 'same-origin' } : { credentials: s.e.crossOrigin === 'use-credentials' ? 'include' : 'same-origin' }); if (r.ok || u[1] === 'file:') l = readCues(new TextDecoder().decode(await r.arrayBuffer())); } catch { /* Told below. */ }
  if (s.src !== u[0]) return; e[READ] = l ? 2 : 3; if (l) for (const c of l) { c[S].track = e.track; s.cues.push(c); } s.cues.sort(inOrder); retold(e.track); $.task(() => say(e, l ? 'load' : 'error'));
};
const READ = $.shared('read');
// The tracks among the children of a film, in their order, and then those of
// scripts.
const findTracks = e => {
  const l = e.textTracks, own = [...e.children].filter(c => c instanceof HTMLTrackElement), old = [...l], all = [...own.map(o => o.track), ...old.filter(t => !t[S].owner)];
  setList(l, all); for (const t of old) if (!all.includes(t)) { t[S].e = null; $.task(() => dispatch(l, trust(new TrackEvent('removetrack', { track: t })), true)); }
  let shown = all.some(t => t[S].mode === 'showing');
  for (const t of all) { const s = t[S]; if (!old.includes(t)) $.task(() => dispatch(l, trust(new TrackEvent('addtrack', { track: t })), true)); s.e = e; if (s.owner && s.owner.default && !s.chosen && s.mode === 'disabled' && !shown) { shown = true; s.mode = 'showing'; } fetchCues(s.owner); }
  captions(e);
};
// Shows what is said now, and comes back when that changes.
const captions = e => {
  const m = mediaOf(e); clearTimeout(m.speaks); const l = cached(e, 'textTracks', () => new TextTrackList()); if (!l.length) return;
  const t = e.currentTime, shown = []; let next = Infinity;
  // Nothing is said before a film has begun.
  if (m.paused && !m.seeking && !t && !m.said) return;
  for (const track of [...l]) {
    const s = track[S], now = s.mode === 'disabled' || !m.film ? [] : s.cues.filter(c => c.startTime <= t && t < c.endTime), old = s.active; let changed = false;
    if (s.mode !== 'disabled') for (const c of s.cues) for (const x of [c.startTime, c.endTime]) if (x > t && x < next) next = x;
    s.active = now;
    for (const c of old) if (!now.includes(c)) { changed = true; $.task(() => say(c, 'exit')); if (c.pauseOnExit && !m.paused && s.cues.includes(c)) e.pause(); }
    // Also those that were too short to be seen.
    const short = m.heard < t && t - m.heard < 1 && !m.seeking ? s.cues.filter(c => s.mode !== 'disabled' && c.startTime > m.heard && c.startTime <= t && c.endTime <= t && !old.includes(c)) : [];
    for (const c of [...short, ...now]) if (!old.includes(c)) { changed = true; $.task(() => say(c, 'enter')); if (short.includes(c)) $.task(() => say(c, 'exit')); }
    if (changed) $.task(() => { say(track, 'cuechange'); if (s.owner) say(s.owner, 'cuechange'); });
    if (s.mode === 'showing' && /^(subtitles|captions)$/.test(track.kind)) for (const c of now) if (c instanceof VTTCue) shown.push(cueNodes(c.text).textContent, c.snapToLines ? c.line === 'auto' ? NaN : c.line + 1000 : c.line, c.position === 'auto' ? { start: 0, left: 0, end: 100, right: 100 }[c.align] ?? 50 : c.position, c.size, { start: 0, left: 0, end: 1, right: 1 }[c.align] ?? 0.5);
  }
  m.heard = t; const key = JSON.stringify(shown); if (key !== m.said && m.film) { m.said = key; $.filmText(e, shown); }
  if (next < Infinity && !m.paused && !m.seeking && m.rate > 0) m.speaks = setTimeout(() => captions(e), Math.min(1e6, Math.max(1, (next - t) / m.rate * 1000)));
};
class TrackList extends EventTarget { constructor() { super(); hidden(this, S, { length: 0 }); } get length() { return this[S].length; } getTrackById(id) { return [...this].find(t => t.id === id) || null; } *[Symbol.iterator]() { for (let i = 0; i < this.length; i++) yield this[i]; } }
class TextTrackList extends TrackList {} alike(TextTrackList, TrackList, 'length getTrackById');
class TrackEvent extends Event { #t; constructor(t, o = {}) { super(t, o); this.#t = o.track || null; } get track() { return this.#t; } }
handlers(TextTrack.prototype, 'cuechange'); handlers(TextTrackCue.prototype, 'enter exit'); handlers(HTMLTrackElement.prototype, 'cuechange');
handlers(TrackList.prototype, 'change addtrack removetrack');

accessor(Media.prototype, 'error', function () { return mediaOf(this).error; });
Object.defineProperties(Media.prototype, Object.getOwnPropertyDescriptors({
  get muted() { return mediaOf(this).muted; }, set muted(v) { const m = mediaOf(this); v = !!v; if (v === m.muted) return; m.muted = v; soon(this, m, 'volumechange'); loud(this, m); },
  get volume() { return mediaOf(this).volume; }, set volume(v) { const m = mediaOf(this); v = +v; if (!isFinite(v)) throw new TypeError("Failed to set the 'volume' property on 'HTMLMediaElement': The provided double value is non-finite."); if (v < 0 || v > 1) throw new DOMException(`Failed to set the 'volume' property on 'HTMLMediaElement': The volume provided (${v}) is outside the range [0, 1].`, 'IndexSizeError'); if (v === m.volume) return; m.volume = v; soon(this, m, 'volumechange'); loud(this, m); },
  get paused() { return mediaOf(this).paused; }, get seeking() { return mediaOf(this).seeking; }, get readyState() { return mediaOf(this).ready; }, get networkState() { return mediaOf(this).network; },
  get ended() { const m = mediaOf(this); return m.film && m.ready > 0 && $.filmState(this)[6] && !this.loop; },
  get duration() { const m = mediaOf(this); if (m.source) return m.source.duration; if (m.ready < 1) return NaN; const d = $.filmState(this)[1]; return d === null ? Infinity : d; },
  get currentTime() { const m = mediaOf(this); return m.film && m.ready > 0 ? $.filmState(this)[0] : m.at; },
  set currentTime(v) {
    const m = mediaOf(this); v = +v; if (!isFinite(v)) throw new TypeError("Failed to set the 'currentTime' property on 'HTMLMediaElement': The provided double value is non-finite.");
    if (!m.film || m.ready < 1) { m.at = Math.max(0, v); return; }
    const d = this.duration; v = Math.max(0, d < v ? d : v);
    m.seeking = true; m.ready = 1; PLAYING.add(this); $.film(this, 'seek', v); soon(this, m, 'seeking');
  },
  fastSeek(t) { this.currentTime = t; },
  get playbackRate() { return mediaOf(this).rate; }, set playbackRate(v) { const m = mediaOf(this); v = +v; if (v && (v < 0.0625 || v > 16)) throw new DOMException(`Failed to set the 'playbackRate' property on 'HTMLMediaElement': The provided playback rate (${v}) is not in the supported playback range.`, 'NotSupportedError'); if (v === m.rate) return; m.rate = v; if (m.film) { if (v) $.film(this, 'speed', v); $.film(this, v && !m.paused ? 'play' : 'pause', 0); } ticking(this, m); soon(this, m, 'ratechange'); },
  get defaultPlaybackRate() { return mediaOf(this).usual; }, set defaultPlaybackRate(v) { const m = mediaOf(this); if (m.usual === +v) return; m.usual = +v; soon(this, m, 'ratechange'); },
  get preservesPitch() { return mediaOf(this).pitch; }, set preservesPitch(v) { mediaOf(this).pitch = !!v; }, get webkitPreservesPitch() { return this.preservesPitch; }, set webkitPreservesPitch(v) { this.preservesPitch = v; },
  get buffered() { const m = mediaOf(this); return new TimeRanges(S, m.film ? $.filmBuffered(this) : []); },
  get seekable() { const m = mediaOf(this), d = this.duration; if (m.ready < 1 || isNaN(d)) return new TimeRanges(S, []); if (m.source && m.source[S].live) return new TimeRanges(S, m.source[S].live); if (d === Infinity) { const b = $.filmBuffered(this); return new TimeRanges(S, b.length ? [0, b[b.length - 1]] : []); } return new TimeRanges(S, [0, d]); },
  get played() { const t = this.currentTime; return new TimeRanges(S, t ? [0, t] : []); },
  get currentSrc() { return mediaOf(this).src; },
  get srcObject() { return mediaOf(this).object; }, set srcObject(v) { if (v !== null && !(v instanceof MediaSource) && !(streams.used() && v instanceof streams('MediaStream'))) throw new TypeError("Failed to set the 'srcObject' property on 'HTMLMediaElement': The provided value is not of type '(MediaSourceHandle or MediaStream)'."); mediaOf(this).object = v; loadMedia(this); },
  get textTracks() { return cached(this, 'textTracks', () => new TextTrackList()); }, get audioTracks() { return cached(this, 'audioTracks', () => new TrackList()); }, get videoTracks() { return cached(this, 'videoTracks', () => new TrackList()); },
  addTextTrack(kind, label = '', language = '') { if (!['subtitles', 'captions', 'descriptions', 'chapters', 'metadata'].includes(kind)) throw new TypeError(`Failed to execute 'addTextTrack' on 'HTMLMediaElement': The provided value '${kind}' is not a valid enum value of type TextTrackKind.`); const t = new TextTrack(S, kind, String(label), String(language)), l = this.textTracks; t[S].e = this; l[l.length] = t; l[S].length++; $.task(() => dispatch(l, trust(new TrackEvent('addtrack', { track: t })), true)); return t; },
  get mediaKeys() { return mediaOf(this).keys || null; }, setMediaKeys(mediaKeys) { if (!arguments.length) return Promise.reject(new TypeError("Failed to execute 'setMediaKeys' on 'HTMLMediaElement': 1 argument required, but only 0 present.")); if (!keyKeeper) return Promise.reject(new DOMException('Encrypted media needs a secure page.', 'NotSupportedError')); return keyKeeper('give')(this, mediaKeys); },
  get disableRemotePlayback() { return true; }, set disableRemotePlayback(v) {}, get sinkId() { return mediaOf(this).sink || ''; }, setSinkId(sinkId) { return promised(() => { need(arguments, 1); sinkId = String(sinkId); const m = mediaOf(this); if (sinkId === (m.sink || '')) return; $.soundSpeaker(this, speakerOf(sinkId, 'Requested device not found')); m.sink = sinkId; if (m.moved) m.moved(); }); },
  get controlsList() { return cached(this, 'controlsList', () => new DOMTokenList(this, 'controlslist')); },
  load() { loadMedia(this); }, canPlayType(t) { need(arguments, 1); return $.canPlay(String(t)); },
  play() {
    const m = mediaOf(this);
    if (!allowed(this, m) && m.paused) return Promise.reject(new DOMException("play() failed because the user didn't interact with the document first. https://goo.gl/xX8pDD", 'NotAllowedError'));
    if (m.error && m.error.code === 4) return Promise.reject(new DOMException('The element has no supported sources.', 'NotSupportedError'));
    const p = new Promise((ok, no) => m.waits.push([ok, no]));
    if (m.network === 0 || m.network === 3 && !m.film) { const own = m.waits; m.waits = []; if (m.network === 0) loadMedia(this); m.waits = own; }
    else if (m.sleeps) { m.sleeps = false; m.network = 2; open(this, m); $.openFilm(this, m.src); }
    const over = m.film && m.ready > 0 && $.filmState(this)[6];
    if (over) this.currentTime = 0;
    m.auto = false;
    if (m.paused) {
      m.paused = false; m.wants = false; tries(this, m); if (m.film && m.rate) $.film(this, 'play', 0); ticking(this, m);
      soon(this, m, 'play');
      const turn = m.turn;
      if (m.ready < 3) soon(this, m, 'waiting'); else $.task(() => { if (m.turn === turn && !m.paused) nowPlaying(this, m); });
    } else if (m.ready >= 3) $.task(() => grant(m));
    return p;
  },
  pause() {
    const m = mediaOf(this); m.wants = false;
    if (m.network === 0 && !m.film && m.paused) return;
    if (m.paused) return;
    m.paused = true; if (m.film) $.film(this, 'pause', 0); ticking(this, m);
    soon(this, m, 'timeupdate', 'pause');
    giveUp(m, 'AbortError', 'The play() request was interrupted by a call to pause(). https://goo.gl/LdLk22');
  },
}));
for (const k of Object.getOwnPropertyNames(Media.prototype)) { const d = Object.getOwnPropertyDescriptor(Media.prototype, k); if (k !== 'constructor' && !d.enumerable && (d.get || typeof d.value === 'function')) Object.defineProperty(Media.prototype, k, { ...d, enumerable: true }); }
constants(Media, { NETWORK_EMPTY: 0, NETWORK_IDLE: 1, NETWORK_LOADING: 2, NETWORK_NO_SOURCE: 3, HAVE_NOTHING: 0, HAVE_METADATA: 1, HAVE_CURRENT_DATA: 2, HAVE_FUTURE_DATA: 3, HAVE_ENOUGH_DATA: 4 });
handlers(Media.prototype, 'encrypted waitingforkey');
class VideoPlaybackQuality { constructor(a = undefined, b) { hidden(this, S, { creationTime: now(), totalVideoFrames: a + b, droppedVideoFrames: b, corruptedVideoFrames: 0 }); } } fields(VideoPlaybackQuality, 'creationTime totalVideoFrames droppedVideoFrames corruptedVideoFrames');
Object.defineProperties(HTMLVideoElement.prototype, Object.getOwnPropertyDescriptors({
  get videoWidth() { const m = mediaOf(this); return m.ready > 0 ? m.size[0] : 0; }, get videoHeight() { const m = mediaOf(this); return m.ready > 0 ? m.size[1] : 0; },
  getVideoPlaybackQuality() { const s = mediaOf(this).film && $.filmState(this); return s ? new VideoPlaybackQuality(s[7], s[8]) : new VideoPlaybackQuality(0, 0); },
  get webkitDecodedFrameCount() { return this.getVideoPlaybackQuality().totalVideoFrames; }, get webkitDroppedFrameCount() { return this.getVideoPlaybackQuality().droppedVideoFrames; },
  requestVideoFrameCallback(f) { if (typeof f !== 'function') throw new TypeError("Failed to execute 'requestVideoFrameCallback' on 'HTMLVideoElement': parameter 1 is not of type 'Function'."); const m = mediaOf(this); m.frames.set(++frameNumber, f); watchFrames(this, m); return frameNumber; },
  cancelVideoFrameCallback(n) { mediaOf(this).frames.delete(n); },
  get disablePictureInPicture() { return this.hasAttribute('disablepictureinpicture'); }, set disablePictureInPicture(v) { this.toggleAttribute('disablepictureinpicture', !!v); },
  requestPictureInPicture() { return enterSmall(this, false); },
}));
handlers(HTMLVideoElement.prototype, 'enterpictureinpicture leavepictureinpicture');

// ---- A film in a small window of its own ----

const SMALL = { e: null, window: null, asked: null, leaving: [] };
class PictureInPictureWindow extends EventTarget {
  constructor(key = undefined) { super(); if (key !== S) illegal(PictureInPictureWindow); hidden(this, S, [0, 0]); }
  get width() { return this[S][0]; } get height() { return this[S][1]; }
}
handlers(PictureInPictureWindow.prototype, 'resize');
class PictureInPictureEvent extends Event {
  constructor(type, init) { if (arguments.length < 2) throw new TypeError(`Failed to construct 'PictureInPictureEvent': 2 arguments required, but only ${arguments.length} present.`); super(type, init); const w = init && init.pictureInPictureWindow; if (!(w instanceof PictureInPictureWindow)) throw new TypeError(`Failed to construct 'PictureInPictureEvent': Failed to read the 'pictureInPictureWindow' property from 'PictureInPictureEventInit': ${w === undefined ? 'Required member is undefined.' : "Failed to convert value to 'PictureInPictureWindow'."}`); this[S].small = init.pictureInPictureWindow; }
  get pictureInPictureWindow() { return this[S].small; }
}
[PictureInPictureWindow, PictureInPictureEvent].forEach(c => { tagged(c); expose(c); });
// From outside of a shadow tree only its host can be seen.
const smallElement = scope => { let e = SMALL.e; for (let r; e && (r = e.getRootNode()) !== scope && r instanceof ShadowRoot;) e = r.host; return e && e.getRootNode() === scope ? e : null; };
const smallEvent = (e, type, w) => $.task(() => dispatch(e, trust(new PictureInPictureEvent(type, { bubbles: true, pictureInPictureWindow: w })), true));
const enterSmall = (e, byUser) => new Promise((ok, no) => {
  const m = mediaOf(e), deny = (text, name) => no(new DOMException(`Failed to execute 'requestPictureInPicture' on 'HTMLVideoElement': ${text}`, name));
  if (m.ready === 0) return deny('Metadata for the video element are not loaded yet.', 'InvalidStateError');
  if (!m.size[0]) return deny('The video element has no video track.', 'InvalidStateError');
  if (e.disablePictureInPicture && !byUser) return deny("'disablePictureInPicture' attribute is present.", 'InvalidStateError');
  if (SMALL.e === e) return ok(SMALL.window);
  if (!SMALL.e && !byUser && !$.acting()) return deny("Must be handling a user gesture if there isn't already an element in Picture-in-Picture.", 'NotAllowedError');
  if (SMALL.asked) SMALL.asked[2]('The request was replaced.', 'NotAllowedError');
  SMALL.asked = [e, ok, deny]; $.small(e);
});
const leaveSmall = () => {
  const { e, window: w } = SMALL; if (!e) return;
  SMALL.e = SMALL.window = null; e.removeAttribute('data-fastshark-small'); w[S][0] = w[S][1] = 0;
  smallEvent(e, 'leavepictureinpicture', w); for (const ok of SMALL.leaving.splice(0)) ok();
};
// The browser has the last word here too: a size means that there is a window.
$.smallSized = (w, h) => {
  const a = SMALL.asked; SMALL.asked = null;
  if (a) {
    leaveSmall(); SMALL.e = a[0]; SMALL.window = new PictureInPictureWindow(S); SMALL.window[S][0] = w; SMALL.window[S][1] = h;
    a[0].setAttribute('data-fastshark-small', ''); $.smallPaused(a[0].paused); smallEvent(a[0], 'enterpictureinpicture', SMALL.window); a[1](SMALL.window); return;
  }
  const s = SMALL.window && SMALL.window[S]; if (!s || s[0] === w && s[1] === h) return;
  s[0] = w; s[1] = h; dispatch(SMALL.window, trust(new Event('resize')), true);
};
$.smallClosed = pause => {
  const a = SMALL.asked, e = SMALL.e; SMALL.asked = null;
  if (a) a[2]('The window could not be opened.', 'NotAllowedError');
  if (pause && e) e.pause();
  leaveSmall();
};
$.smallToggle = () => { const e = SMALL.e; if (e) e.paused ? e.play().catch(() => {}) : e.pause(); };
// The user wants it: the largest film that has something to show.
$.smallStart = () => {
  let best = null, most = 0;
  const look = root => { for (const e of root.querySelectorAll('*')) { if (e instanceof HTMLVideoElement && mediaOf(e).size[0]) { const r = e.getBoundingClientRect(), n = r.width * r.height * (e.paused ? 1 : 4); if (n > most) [best, most] = [e, n]; } const s = e.shadowRoot; if (s) look(s); } };
  look(doc); if (best) enterSmall(best, true).catch(() => {});
};
// Told by nodes.rs: an address was set, it came to the page or left it.
$.mediaChanged = (e, what) => {
  if (what === 'src') { if (!mediaOf(e).object) loadMedia(e); return; }
  if (what === 'controls') { bar(e); return; }
  if (what === 'track') { findTracks(e); return; }
  if (what === 'source') { if (!e.hasAttribute('src') && mediaOf(e).network === 0) loadMedia(e); return; }
  if (what === 'in') { const m = mediaOf(e); if (e.querySelector('track')) findTracks(e); if (m.network === 0 && (e.hasAttribute('src') || e.querySelector('source'))) loadMedia(e); return; }
  if (SMALL.e === e) { $.small(null); leaveSmall(); }
  $.task(() => { if (!e.isConnected && e[M] && !e[M].paused) e.pause(); });
};

// ---- Films in pieces ----

class SourceBufferList extends EventTarget { constructor(key = undefined) { super(); if (key !== S) illegal(SourceBufferList); hidden(this, S, { length: 0 }); } get length() { return this[S].length; } *[Symbol.iterator]() { for (let i = 0; i < this.length; i++) yield this[i]; } }
handlers(SourceBufferList.prototype, 'addsourcebuffer removesourcebuffer');
const setList = (l, all) => { for (let i = 0; i < Math.max(l.length, all.length); i++) if (i < all.length) l[i] = all[i]; else delete l[i]; if (l instanceof EventTarget) l[S].length = all.length; else l.length = all.length; };
const bad = (what, message) => new DOMException(`Failed to ${what}: ${message}`, 'InvalidStateError');
const GONE = 'This SourceBuffer has been removed from the parent media source.', BUSY = "This SourceBuffer is still processing an 'appendBuffer' or 'remove' operation.";
class MediaSource extends EventTarget {
  constructor() { super(); hidden(this, S, { e: null, state: 'closed', duration: NaN, all: [], live: null, sourceBuffers: new SourceBufferList(S), activeSourceBuffers: new SourceBufferList(S) }); }
  get sourceBuffers() { return this[S].sourceBuffers; } get activeSourceBuffers() { return this[S].activeSourceBuffers; }
  static isTypeSupported(t) { need(arguments, 1); return $.canPlay(t = String(t)) === 'probably' && /^\s*((audio|video)\/(mp4|webm)\s*;|audio\/(mpeg|aac)\s*$)/i.test(t); }
  static get canConstructInDedicatedWorker() { return false; }
  get readyState() { return this[S].state; }
  get duration() { return this[S].duration; }
  set duration(v) {
    const s = this[S]; v = +v; if (isNaN(v) || v < 0) throw new TypeError("Failed to set the 'duration' property on 'MediaSource': The value provided is invalid.");
    if (s.state !== 'open') throw bad("set the 'duration' property on 'MediaSource'", "The MediaSource's readyState is not 'open'.");
    if (s.all.some(b => b.updating)) throw bad("set the 'duration' property on 'MediaSource'", "The 'updating' attribute is true on one or more of this MediaSource's SourceBuffers.");
    lengthen(this, v);
  }
  addSourceBuffer(type) {
    need(arguments, 1); const s = this[S], to = "execute 'addSourceBuffer' on 'MediaSource'"; type = String(type);
    if (!type) throw new TypeError(`Failed to ${to}: The type provided is empty.`);
    if (!MediaSource.isTypeSupported(type)) throw new DOMException(`Failed to ${to}: The type provided ('${type}') is unsupported.`, 'NotSupportedError');
    if (s.state !== 'open') throw bad(to, "The MediaSource's readyState is not 'open'.");
    if (s.all.length > 7) throw new DOMException(`Failed to ${to}: This MediaSource has reached the limit of SourceBuffer objects it can handle. No additional SourceBuffer objects may be added.`, 'QuotaExceededError');
    const b = new SourceBuffer(S, this, $.addFeed(s.e), type);
    // These say nothing about their time.
    s.all.push(b); lists(this); if (/^\s*audio\/(mpeg|aac)/i.test(type)) b.mode = 'sequence'; return b;
  }
  removeSourceBuffer(b) {
    const s = this[S], i = s.all.indexOf(b); if (i < 0) throw new DOMException("Failed to execute 'removeSourceBuffer' on 'MediaSource': The SourceBuffer provided is not contained in this MediaSource.", 'NotFoundError');
    stop(b); if (s.e) $.feed(s.e, b[S].id, 'drop'); b[S].source = null; s.all.splice(i, 1); lists(this);
  }
  endOfStream(why = undefined) {
    const s = this[S], to = "execute 'endOfStream' on 'MediaSource'";
    if (s.state !== 'open') throw bad(to, "The MediaSource's readyState is not 'open'.");
    if (s.all.some(b => b.updating)) throw bad(to, "The 'updating' attribute is true on one or more of this MediaSource's SourceBuffers.");
    s.state = 'ended'; $.task(() => say(this, 'sourceended'));
    if (why === undefined) { $.film(s.e, 'finish', 1); const d = $.filmState(s.e)[1]; if (d !== null && s.all.some(b => b.buffered.length)) s.duration = d; }
    else if (why === 'network' || why === 'decode') { const m = mediaOf(s.e), e = s.e; if (m.ready === 0) $.task(() => unusable(e, m, '')); else { m.error = new MediaError(S, why === 'network' ? 2 : 3, ''); soon(e, m, 'error'); } }
    else throw new TypeError(`Failed to ${to}: The provided value '${why}' is not a valid enum value of type EndOfStreamError.`);
  }
  setLiveSeekableRange(a, b) { if (this[S].state !== 'open') throw bad("execute 'setLiveSeekableRange' on 'MediaSource'", "The MediaSource's readyState is not 'open'."); if (a < 0 || a > b) throw new TypeError("Failed to execute 'setLiveSeekableRange' on 'MediaSource': The start value provided is invalid."); this[S].live = [+a, +b]; }
  clearLiveSeekableRange() { this[S].live = null; }
}
handlers(MediaSource.prototype, 'sourceopen sourceended sourceclose');
const lengthen = (source, v) => { const s = source[S]; if (v === s.duration) return; const top = Math.max(0, ...s.all.map(b => { const r = b.buffered; return r.length ? r.end(r.length - 1) : 0; })); if (v < top - 0.05) throw bad("set the 'duration' property on 'MediaSource'", 'Setting duration below highest presentation timestamp of any buffered coded frames is disallowed. Instead, first do asynchronous remove(newDuration, oldDuration) on all sourceBuffers, where newDuration < oldDuration.'); s.duration = v; $.film(s.e, 'duration', v === Infinity ? -1 : v); };
const lists = source => { const all = source[S].all; for (const l of [source.sourceBuffers, source.activeSourceBuffers]) { const type = all.length > l.length ? 'addsourcebuffer' : 'removesourcebuffer'; if (all.length === l.length) continue; setList(l, all); $.task(() => say(l, type)); } };
const attach = (e, m, source) => {
  if (!(source instanceof MediaSource)) { open(e, m); streams('shows')(e, m, source); return; }
  const s = source[S];
  if (s.state !== 'closed') { const turn = m.turn; $.task(() => { if (m.turn === turn) unusable(e, m, 'MEDIA_ELEMENT_ERROR: Unable to attach MediaSource'); }); return; }
  m.source = source; Object.assign(s, { e, state: 'open', duration: NaN }); open(e, m); $.task(() => { if (s.e === e) say(source, 'sourceopen'); });
};
const detach = source => { const s = source[S]; if (s.state === 'closed') return; for (const b of s.all) { stop(b, true); b[S].source = null; } Object.assign(s, { e: null, state: 'closed', duration: NaN, all: [] }); lists(source); $.task(() => say(source, 'sourceclose')); };
const stop = b => { const s = b[S]; if (!s.job) return; s.job = 0; $.task(() => { say(b, 'abort'); say(b, 'updateend'); }); };
const usable = (b, to) => { const s = b[S]; if (!s.source) throw bad(to, GONE); if (s.job) throw bad(to, BUSY); return s; };
const reopen = source => { const s = source[S]; if (s.state === 'ended') { s.state = 'open'; $.film(s.e, 'finish', 0); $.task(() => say(source, 'sourceopen')); } };
const setPlace = s => $.feed(s.source[S].e, s.id, 'offset', s.offset, s.from, s.to === Infinity ? 1e11 : s.to);
let jobs = 0;
const work = (b, f) => {
  const s = b[S], job = s.job = ++jobs;
  $.task(() => { if (s.job === job) say(b, 'updatestart'); });
  $.task(() => { if (s.job !== job) return; const ok = f(); if (s.job !== job) return; s.job = 0; if (!ok) say(b, 'error'); else say(b, 'update'); say(b, 'updateend'); });
};
class SourceBuffer extends EventTarget {
  constructor(key = undefined, source, id, type) { super(); if (key !== S) illegal(SourceBuffer); hidden(this, S, { source, id, type, job: 0, offset: 0, from: 0, to: Infinity, mode: 'segments' }); }
  get updating() { return this[S].job !== 0; }
  get buffered() { const s = this[S]; if (!s.source) throw bad("read the 'buffered' property from 'SourceBuffer'", GONE); return new TimeRanges(S, $.filmBuffered(s.source[S].e, s.id)); }
  get mode() { return this[S].mode; } set mode(v) { const s = usable(this, "set the 'mode' property on 'SourceBuffer'"); if (v !== 'segments' && v !== 'sequence') return; reopen(s.source); s.mode = v; $.feed(s.source[S].e, s.id, 'sequence', +(v === 'sequence')); }
  get timestampOffset() { return this[S].offset; } set timestampOffset(v) { const s = usable(this, "set the 'timestampOffset' property on 'SourceBuffer'"); v = +v; if (!isFinite(v)) throw new TypeError("Failed to set the 'timestampOffset' property on 'SourceBuffer': The provided double value is non-finite."); reopen(s.source); s.offset = v; setPlace(s); }
  get appendWindowStart() { return this[S].from; } set appendWindowStart(v) { const s = usable(this, "set the 'appendWindowStart' property on 'SourceBuffer'"); if (!(v >= 0 && v < s.to)) throw new TypeError(`Failed to set the 'appendWindowStart' property on 'SourceBuffer': The value provided (${+v}) is outside the range [0, ${s.to}).`); s.from = +v; setPlace(s); }
  get appendWindowEnd() { return this[S].to; } set appendWindowEnd(v) { const s = usable(this, "set the 'appendWindowEnd' property on 'SourceBuffer'"); if (!(v > s.from)) throw new TypeError(`Failed to set the 'appendWindowEnd' property on 'SourceBuffer': The value provided (${+v}) is outside the range (${s.from}, Infinity].`); s.to = +v; setPlace(s); }
  get audioTracks() { return cached(this, 'audioTracks', () => new TrackList()); } get videoTracks() { return cached(this, 'videoTracks', () => new TrackList()); } get textTracks() { return cached(this, 'textTracks', () => new TextTrackList()); }
  appendBuffer(data) {
    need(arguments, 1); const to = "execute 'appendBuffer' on 'SourceBuffer'", v = view(data);
    if (!v) throw new TypeError(`Failed to ${to}: parameter 1 is not of type 'ArrayBuffer'.`);
    const s = usable(this, to), source = s.source, e = source[S].e;
    if (mediaOf(e).error) throw bad(to, 'The HTMLMediaElement.error attribute is not null.');
    reopen(source);
    if ($.feedFull(e, s.id, v.length)) throw new DOMException(`Failed to ${to}: The SourceBuffer is full, and cannot free space to append additional buffers.`, 'QuotaExceededError');
    const bytes = v.slice();
    work(this, () => {
      const r = $.append(e, s.id, bytes), x = source[S];
      if (r) { const m = mediaOf(e); $.task(() => { if (x.state === 'open') { x.state = 'ended'; say(source, 'sourceended'); if (m.ready === 0) unusable(e, m, 'CHUNK_DEMUXER_ERROR_APPEND_FAILED: Failed to parse the data'); else { m.error = new MediaError(S, 3, 'CHUNK_DEMUXER_ERROR_APPEND_FAILED: Failed to parse the data'); say(e, 'error'); } } }); return false; }
      const [, d, , , , , , , , , offset] = $.filmState(e, s.id);
      if (s.mode === 'sequence' && offset !== null) s.offset = offset;
      const b = $.filmBuffered(e, s.id), top = b.length ? b[b.length - 1] : 0;
      if (isNaN(x.duration) && $.feedStarted(e, s.id)) { x.duration = d === null ? Infinity : d; if (d === null) $.film(e, 'duration', -1); }
      const m = mediaOf(e), t = now(); if (t - m.told > 340) { m.told = t; soon(e, m, 'progress'); }
      if (top > x.duration) { x.duration = top; $.film(e, 'duration', top); }
      return true;
    });
  }
  abort() {
    const s = this[S], to = "execute 'abort' on 'SourceBuffer'"; if (!s.source) throw bad(to, GONE); if (s.source[S].state !== 'open') throw bad(to, "The parent media source's readyState is not 'open'.");
    if (s.removing && s.job) throw bad(to, "Aborting asynchronous remove() operation is disallowed.");
    stop(this); $.feed(s.source[S].e, s.id, 'reset'); s.from = 0; s.to = Infinity; setPlace(s);
  }
  remove(a, z) {
    need(arguments, 2); const to = "execute 'remove' on 'SourceBuffer'", s = usable(this, to), d = s.source[S].duration; a = +a; z = +z;
    if (isNaN(d) || !(a >= 0 && a <= d)) throw new TypeError(`Failed to ${to}: The start value provided (${a}) is outside the range [0, ${isNaN(d) ? 0 : d}].`);
    if (!(z > a)) throw new TypeError(`Failed to ${to}: The end value provided (${z}) must be greater than the start value provided (${a}).`);
    reopen(s.source); const e = s.source[S].e; s.removing = true;
    work(this, () => { s.removing = false; $.feed(e, s.id, 'remove', a, z === Infinity ? 1e11 : z); return true; });
  }
  changeType(type) { const to = "execute 'changeType' on 'SourceBuffer'", s = usable(this, to); type = String(type); if (!type) throw new TypeError(`Failed to ${to}: The type provided is empty.`); if (!MediaSource.isTypeSupported(type)) throw new DOMException(`Failed to ${to}: The type provided ('${type}') is not supported.`, 'NotSupportedError'); reopen(s.source); s.type = type; $.feed(s.source[S].e, s.id, 'reset'); }
}
handlers(SourceBuffer.prototype, 'updatestart update updateend error abort');
{
  const makeUrl = URL.createObjectURL, dropUrl = URL.revokeObjectURL;
  Object.defineProperty(URL, 'createObjectURL', { value: { createObjectURL(b) { if (!(b instanceof MediaSource)) return makeUrl(b); const u = makeUrl(new Blob([])); SOURCES.set(u, b); return u; } }.createObjectURL, writable: true, configurable: true });
  Object.defineProperty(URL, 'revokeObjectURL', { value: { revokeObjectURL(u) { SOURCES.delete(String(u)); dropUrl(u); } }.revokeObjectURL, writable: true, configurable: true });
}

class MediaCapabilities {
  decodingInfo(c) {
    const o = c && (c.video || c.audio); if (!o || !c.type) return Promise.reject(new TypeError("Failed to execute 'decodingInfo' on 'MediaCapabilities': The configuration dictionary has neither |video| nor |audio| specified and needs at least one of them."));
    const v = c.video, size = v ? `;width=${v.width};height=${v.height};framerate=${v.framerate}` : '';
    const ok = !c.keySystemConfiguration && [[c.video, size], [c.audio, '']].every(([x, more]) => !x || $.canPlay(String(x.contentType) + more) === 'probably') && !(v && (v.hdrMetadataType || v.transferFunction && v.transferFunction !== 'srgb'));
    return Promise.resolve({ supported: ok, smooth: ok, powerEfficient: ok && !!v && v.width * v.height > 640 * 480 && $.isHard(String(v.contentType), v.width * v.height), keySystemAccess: null, configuration: c });
  }
  encodingInfo(c) { return Promise.resolve({ supported: false, smooth: false, powerEfficient: false, configuration: c }); }
}
class MediaMetadata { constructor(o = {}) { hidden(this, S, { title: String(o.title || ''), artist: String(o.artist || ''), album: String(o.album || '') }); this.artwork = o.artwork || []; } get artwork() { return this[S].artwork; } set artwork(l) { this[S].artwork = Object.freeze([...l].map(a => Object.freeze({ sizes: '', type: '', ...a, src: $.url(String(a.src), doc.baseURI)?.[0] ?? String(a.src) }))); } }
fields(MediaMetadata, '', 'title artist album', String);
class MediaSession { constructor(k = undefined) { if (k !== S) illegal(); hidden(this, S, { metadata: null, playbackState: 'none' }); }
  get metadata() { return this[S].metadata; } set metadata(v) { if (v !== null && !(v instanceof MediaMetadata)) throw new TypeError("Failed to set the 'metadata' property on 'MediaSession': Failed to convert value to 'MediaMetadata'."); this[S].metadata = v; }
  get playbackState() { return this[S].playbackState; } set playbackState(v) { if (['none', 'paused', 'playing'].includes(v = String(v))) this[S].playbackState = v; }
  setActionHandler() {} setPositionState() {} setMicrophoneActive() {} setCameraActive() {} }
const capabilities = new MediaCapabilities(), session = new MediaSession(S);
getters(Navigator.prototype, { mediaCapabilities: () => capabilities, mediaSession: () => session });
let keyKeeper = null;
[TimeRanges, MediaError, TextTrackCue, VTTCue, TextTrackCueList, TextTrack, TextTrackList, TrackEvent, VideoPlaybackQuality, SourceBufferList, MediaSource, SourceBuffer, MediaCapabilities, MediaMetadata, MediaSession].forEach(c => { tagged(c); expose(c); });

// ---- Modules in machine code ----

// The engine has all of it, except what takes time or needs the network.
let hasWasm = false;
const wasmKit = W => {
  hasWasm = true;
  const make = (bytes, what) => new Promise((ok, no) => $.compileWasm(bytes, `WebAssembly.${what}()`, (m, e) => m ? ok(m) : no(e)));
  const source = (b, what) => { const v = Object(b) === b && !(typeof SharedArrayBuffer === 'function' && b instanceof SharedArrayBuffer) ? view(b) : null; if (!v) throw new TypeError(`WebAssembly.${what}(): Argument 0 must be a buffer source`); return v.length ? v.slice() : new Uint8Array(); };
  const wanted = (i, what) => { if (i !== undefined && Object(i) !== i) throw new TypeError(`WebAssembly.${what}(): Argument 1 must be an object`); return i; };
  // An instance is only made in a turn of its own.
  const both = async (m, i) => ({ module: await m, instance: new W.Instance(await m, i) });
  const loaded = async (r, what) => {
    r = await r; if (!(r instanceof Response)) throw new TypeError(`WebAssembly.${what}(): Argument 0 must be a Response or a Promise resolving to one`);
    if (r.type === 'opaque' || r.type === 'opaqueredirect') throw new TypeError(`Failed to execute '${what}' on 'WebAssembly': An argument must be provided, which must be a CORS-same-origin Response`); if (!r.ok) throw new TypeError(`Failed to execute '${what}' on 'WebAssembly': HTTP status code is not ok`);
    if (trimmed(r.headers.get('content-type') || '').toLowerCase() !== 'application/wasm') throw new TypeError(`Failed to execute '${what}' on 'WebAssembly': Incorrect response MIME type. Expected 'application/wasm'.`); return new Uint8Array(await r.arrayBuffer());
  };
  const all = {
    compile(bytes) { return (async () => make(source(bytes, 'compile'), 'compile'))(); },
    instantiate(from, imports) { return (async (f, i) => { if (Object(f) !== f) throw new TypeError('WebAssembly.instantiate(): Argument 0 must be a buffer source or a WebAssembly object'); wanted(i, 'instantiate'); if (f instanceof W.Module) { await null; return new W.Instance(f, i); } return both(make(source(f, 'instantiate'), 'instantiate'), i); })(from, imports); },
    compileStreaming(from) { return (async f => make(await loaded(f, 'compileStreaming'), 'compileStreaming'))(from); },
    instantiateStreaming(from, imports) { return (async (f, i) => { wanted(i, 'instantiateStreaming'); return both(make(await loaded(f, 'instantiateStreaming'), 'instantiateStreaming'), i); })(from, imports); },
  };
  for (const k in all) { const f = all[k]; Object.defineProperty(f, 'length', { value: 1 }); Object.defineProperty(W, k, { value: f, writable: true, enumerable: true, configurable: true }); }
  return W;
};
{ const d = Object.getOwnPropertyDescriptor(window, 'WebAssembly'); if (d && d.get) Object.defineProperty(window, 'WebAssembly', { get: () => wasmKit(d.get.call(window)), set: v => { hidden(window, 'WebAssembly', v); }, configurable: true }); }

// ---- Keys ----

const keyKit = () => {
  const USAGES = ['encrypt', 'decrypt', 'sign', 'verify', 'deriveKey', 'deriveBits', 'wrapKey', 'unwrapKey'], CURVES = { 'P-256': 32, 'P-384': 48, 'P-521': 66 }, HASHES = { 'SHA-1': 512, 'SHA-256': 512, 'SHA-384': 1024, 'SHA-512': 1024 };
  const no = (name, why) => { throw new DOMException(why || 'The operation failed for an operation-specific reason', name); };
  const run = (what, ...args) => new Promise((ok, bad) => { const end = r => typeof r === 'string' ? bad(new DOMException(r === 'DataError' ? 'The key data is not valid.' : 'The operation failed for an operation-specific reason', r)) : ok(r.map(b => new Uint8Array(b))), r = $.crypt(what, args, end); if (r !== undefined) end(r); });
  const one = async (...a) => (await run(...a))[0];
  // How the parts of an algorithm are read: `!` is needed, `?` is not.
  const bytes = (v, k) => { const b = Object(v) === v && !(typeof SharedArrayBuffer === 'function' && (v instanceof SharedArrayBuffer || v.buffer instanceof SharedArrayBuffer)) ? view(v) : null; if (!b) throw new TypeError(`${k}: Not a BufferSource`); return b; };
  const copied = (v, k) => { const b = bytes(v, k); return b.length ? b.slice() : new Uint8Array(); };
  const whole = max => (v, k) => { v = +v; if (!Number.isFinite(v) || Math.trunc(v) < 0 || v > max) throw new TypeError(`${k}: Outside of numeric range`); return Math.trunc(v); };
  const long = whole(0xFFFFFFFF), short = whole(0xFFFF), octet = whole(255), text = v => `${v}`, hash = v => normal('digest', v);
  const big = (v, k) => { if (!(v instanceof Uint8Array)) throw new TypeError(`${k}: Not a Uint8Array`); return v.slice(); }, pub = (v, k) => { if (!(v instanceof CryptoKey)) throw new TypeError(`${k}: Not a CryptoKey`); return v; };
  const none = {}, hashed = { 'hash!': hash }, curve = { 'namedCurve!': text }, sized = { 'length!': short }, mac = { 'hash!': hash, 'length?': long }, rsa = { 'modulusLength!': long, 'publicExponent!': big, 'hash!': hash }, peer = { 'public!': pub };
  const iv = { 'iv!': copied }, count = { 'counter!': copied, 'length!': octet }, seal = { 'iv!': copied, 'additionalData?': copied, 'tagLength?': octet }, label = { 'label?': copied };
  const all = (names, p) => Object.fromEntries(names.map(n => [n, p])), RSAS = ['RSASSA-PKCS1-v1_5', 'RSA-PSS', 'RSA-OAEP'], AESS = ['AES-CTR', 'AES-CBC', 'AES-GCM', 'AES-KW'];
  const signs = { 'RSASSA-PKCS1-v1_5': none, 'RSA-PSS': { 'saltLength!': long }, ECDSA: hashed, HMAC: none, Ed25519: none }, seals = { 'RSA-OAEP': label, 'AES-CTR': count, 'AES-CBC': iv, 'AES-GCM': seal }, wraps = { 'AES-KW': none };
  const makes = { ...all(RSAS, rsa), ...all(['ECDSA', 'ECDH'], curve), ...all(AESS, sized), HMAC: mac, Ed25519: none, X25519: none };
  const TABLE = {
    digest: all(Object.keys(HASHES), none), sign: signs, verify: signs, encrypt: seals, decrypt: seals, wrapKey: wraps, unwrapKey: wraps, generateKey: makes,
    importKey: { ...all(RSAS, hashed), ...all(['ECDSA', 'ECDH'], curve), ...all([...AESS, 'HKDF', 'PBKDF2', 'Ed25519', 'X25519'], none), HMAC: mac },
    deriveBits: { ECDH: peer, X25519: peer, HKDF: { 'hash!': hash, 'salt!': copied, 'info!': copied }, PBKDF2: { 'salt!': copied, 'iterations!': long, 'hash!': hash } }, 'get key length': { ...all(AESS, sized), HMAC: mac, HKDF: none, PBKDF2: none },
  };
  const lower = s => s.replace(/[A-Z]/g, c => c.toLowerCase());
  const normal = (what, a) => {
    if (Object(a) !== a) a = { name: `${a}` }; let { name } = a; if (name === undefined) throw new TypeError('Algorithm: name: Missing or not a string'); name = `${name}`;
    const known = TABLE[what], own = Object.keys(known).find(n => lower(n) === lower(name)); if (!own) no('NotSupportedError', `Unrecognized name.`);
    const out = { name: own }; for (const k of Object.keys(known[own]).sort()) { const n = k.slice(0, -1), v = a[n]; if (v !== undefined) out[n] = known[own][k](v, n); else if (k.endsWith('!')) throw new TypeError(`${own}: ${n}: Missing or not of the expected type`); } return out;
  };
  let raw;
  class CryptoKey {
    #raw; #type; #extractable; #algorithm; #usages;
    static { raw = k => k.#raw; }
    constructor(k = undefined, type, extractable, algorithm, usages, raw) { if (k !== S) illegal(); this.#type = type; this.#extractable = extractable; this.#algorithm = algorithm; this.#usages = USAGES.filter(u => usages.includes(u)); this.#raw = raw; }
    get type() { return this.#type; } get extractable() { return this.#extractable; } get algorithm() { return this.#algorithm; } get usages() { return this.#usages; }
  }
  tagged(CryptoKey); for (const k of ['type', 'extractable', 'algorithm', 'usages']) Object.defineProperty(CryptoKey.prototype, k, { enumerable: true });
  const ALLOWED = n => n === 'AES-KW' ? [['wrapKey', 'unwrapKey'], []] : n.startsWith('AES') ? [['encrypt', 'decrypt', 'wrapKey', 'unwrapKey'], []] : n === 'HMAC' ? [['sign', 'verify'], []] : n === 'HKDF' || n === 'PBKDF2' ? [['deriveKey', 'deriveBits'], []] : n === 'RSA-OAEP' ? [['decrypt', 'unwrapKey'], ['encrypt', 'wrapKey']] : n === 'ECDH' || n === 'X25519' ? [['deriveKey', 'deriveBits'], []] : [['sign'], ['verify']];
  const only = (usages, list) => { if (usages.some(u => !list.includes(u))) no('SyntaxError', 'Cannot create a key using the specified key usages.'); };
  const usagesOf = l => { if (Object(l) !== l || typeof l[Symbol.iterator] !== 'function') throw new TypeError("The provided value cannot be converted to a sequence."); return [...l].map(u => { u = `${u}`; if (!USAGES.includes(u) && !/^(en|de)capsulate(Key|Bits)$/.test(u)) throw new TypeError(`The provided value '${u}' is not a valid enum value of type KeyUsage.`); return u; }); };
  const formatOf = f => { f = `${f}`; if (!['raw', 'spki', 'pkcs8', 'jwk'].includes(f)) throw new TypeError(`The provided value '${f}' is not a valid enum value of type KeyFormat.`); return f; };
  const curveOf = a => a.name === 'Ed25519' || a.name === 'X25519' ? a.name : a.namedCurve, kindOf = a => RSAS.includes(a.name) ? 'RSA' : curveOf(a);
  const hashObject = h => ({ name: h.name });
  const same = (u, v) => u.length === v.length && u.every((x, i) => x === v[i]);
  const E3 = [3], E4 = [1, 0, 1], bare = b => { let i = 0; while (i < b.length && !b[i]) i++; return b.subarray(i); };
  const generate = async (a, extractable, usages) => {
    const [own, others] = ALLOWED(a.name), secret = a.name.startsWith('AES') || a.name === 'HMAC'; only(usages, [...own, ...others]);
    if (secret) {
      let bits = a.length, algorithm = { name: a.name, length: bits };
      if (a.name === 'HMAC') { if (bits === undefined) bits = HASHES[a.hash.name]; if (!bits) no('OperationError'); algorithm = { name: 'HMAC', hash: hashObject(a.hash), length: bits }; } else if (![128, 192, 256].includes(bits)) no('OperationError', 'AES key length must be 128, 192 or 256 bits');
      if (!usages.length) no('SyntaxError', 'Usages cannot be empty when creating a key.'); return new CryptoKey(S, 'secret', extractable, algorithm, usages, $.random(Math.ceil(bits / 8)));
    }
    let algorithm = { name: a.name }, key, open;
    if (kindOf(a) === 'RSA') { const e = bare(a.publicExponent); if (!same(e, E3) && !same(e, E4) || same(e, E3)) no('OperationError'); if (![2048, 3072, 4096].includes(a.modulusLength)) no('OperationError'); algorithm = { name: a.name, modulusLength: a.modulusLength, publicExponent: a.publicExponent, hash: hashObject(a.hash) }; }
    else if (a.namedCurve !== undefined) { if (!Object.hasOwn(CURVES, a.namedCurve)) no('NotSupportedError', 'Unrecognized namedCurve'); algorithm.namedCurve = a.namedCurve; }
    const mine = usages.filter(u => own.includes(u)); if (!mine.length) no('SyntaxError', 'Usages cannot be empty when creating a key.');
    if (kindOf(a) === 'RSA') { key = await one('rsa-make', a.modulusLength); open = await one('rsa-public', key); } else [key, open] = await run('curve-make', curveOf(a));
    return { publicKey: new CryptoKey(S, 'public', true, algorithm, usages.filter(u => others.includes(u)), open), privateKey: new CryptoKey(S, 'private', extractable, algorithm, mine, key) };
  };
  const to64 = b => $.toBase64(b).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  const from64 = (v, k) => { if (typeof v !== 'string' || !/^[\w-]*$/.test(v) || v.length % 4 === 1) no('DataError', `The JWK member "${k}" could not be base64url decoded or contained padding`); return Uint8Array.from(atob(v.replace(/-/g, '+').replace(/_/g, '/')), c => c.charCodeAt(0)); };
  const need64 = (j, k) => { if (j[k] === undefined) no('DataError', `The required JWK member "${k}" was missing`); return from64(j[k], k); };
  const checked = (j, kty, use, extractable, usages) => {
    if (j.kty !== kty) no('DataError', `The JWK "kty" member was not "${kty}"`); if (usages.length && j.use !== undefined && j.use !== use) no('DataError', 'The JWK "use" member was inconsistent with that specified by the Web Crypto call.');
    if (j.key_ops !== undefined) { const l = [...j.key_ops]; if (new Set(l).size !== l.length || usages.some(u => !l.includes(u))) no('DataError', 'The JWK "key_ops" member was inconsistent with that specified by the Web Crypto call.'); if (j.use !== undefined && l.some(u => (/sign|verify/.test(u) ? 'sig' : 'enc') !== j.use)) no('DataError'); }
    if (j.ext === false && extractable) no('DataError', 'The JWK "ext" member was inconsistent with that specified by the Web Crypto call.');
  };
  const algOf = (j, want) => { if (j.alg !== undefined && !want.includes(j.alg)) no('DataError', 'The JWK "alg" member was inconsistent with that specified by the Web Crypto call.'); };
  const digits = h => h.name === 'SHA-1' ? '1' : h.name.slice(4), aesName = a => a.name.slice(4);
  const jwkName = a => a.name === 'HMAC' ? 'HS' + digits(a.hash) : a.name === 'RSASSA-PKCS1-v1_5' ? 'RS' + digits(a.hash) : a.name === 'RSA-PSS' ? 'PS' + digits(a.hash) : a.name === 'RSA-OAEP' ? 'RSA-OAEP' + (a.hash.name === 'SHA-1' ? '' : '-' + digits(a.hash)) : undefined;
  const importKey = async (format, data, a, extractable, usages) => {
    const [own, others] = ALLOWED(a.name), { name } = a;
    if (name === 'HKDF' || name === 'PBKDF2') { if (format !== 'raw') no('NotSupportedError', 'Unsupported import key format for algorithm'); only(usages, own); if (extractable) no('SyntaxError', 'KDF keys must set extractable=false'); return new CryptoKey(S, 'secret', false, { name }, usages, data); }
    if (name.startsWith('AES') || name === 'HMAC') {
      only(usages, own); let b = data;
      if (format === 'jwk') { b = need64(data, 'k'); if (name === 'HMAC') { checked(data, 'oct', 'sig', extractable, usages); algOf(data, [jwkName(a)]); } else { if (data.kty === 'oct' && ![16, 24, 32].includes(b.length)) no('DataError', 'AES key data must be 128, 192 or 256 bits'); checked(data, 'oct', 'enc', extractable, usages); algOf(data, [`A${b.length * 8}${aesName(a)}`]); } }
      else if (format !== 'raw') no('NotSupportedError', 'Unsupported import key format for algorithm');
      let algorithm; if (name === 'HMAC') { let bits = b.length * 8; if (!bits) no('DataError', 'HMAC key data must not be empty'); if (a.length !== undefined) { if (a.length > bits || a.length <= bits - 8) no('DataError'); bits = a.length; if (bits % 8) { b = b.slice(); b[b.length - 1] &= 0xFF << 8 - bits % 8; } } algorithm = { name, hash: hashObject(a.hash), length: bits }; } else { if (![16, 24, 32].includes(b.length)) no('DataError', 'AES key data must be 128, 192 or 256 bits'); algorithm = { name, length: b.length * 8 }; }
      if (!usages.length) no('SyntaxError', 'Usages cannot be empty when creating a key.'); return new CryptoKey(S, 'secret', extractable, algorithm, usages, b);
    }
    const kind = kindOf(a); if (kind !== 'RSA' && a.namedCurve !== undefined && !Object.hasOwn(CURVES, a.namedCurve)) no('NotSupportedError', 'Unrecognized namedCurve');
    let isPrivate, key;
    if (format === 'pkcs8' || format === 'spki') { isPrivate = format === 'pkcs8'; only(usages, isPrivate ? own : others); key = await one(isPrivate ? 'open-private' : 'open-public', kind, data); }
    else if (format === 'raw') { if (kind === 'RSA') no('NotSupportedError', 'Unsupported import key format for algorithm'); isPrivate = false; only(usages, others); key = await one('curve-point', kind, data); }
    else {
      const j = data; isPrivate = j.d !== undefined; only(usages, isPrivate ? own : others); if (isPrivate && !usages.length) no('SyntaxError', 'Usages cannot be empty when creating a key.');
      checked(j, kind === 'RSA' ? 'RSA' : kind.startsWith('P-') ? 'EC' : 'OKP', name === 'RSA-OAEP' || name === 'ECDH' || name === 'X25519' ? 'enc' : 'sig', extractable, usages);
      if (kind === 'RSA') { algOf(j, [jwkName(a)]); if (j.oth !== undefined) no('NotSupportedError'); key = await one('rsa-join', ...(isPrivate ? ['n', 'e', 'd', 'p', 'q', 'dp', 'dq', 'qi'] : ['n', 'e']).map(k => need64(j, k))); await one(isPrivate ? 'rsa-public' : 'rsa-parts', key); if (!isPrivate && !bare(need64(j, 'n')).length) no('DataError'); }
      else if (kind.startsWith('P-')) {
        if (j.crv !== kind) no('DataError', 'The JWK "crv" member was inconsistent'); if (name === 'ECDSA') algOf(j, [{ 'P-256': 'ES256', 'P-384': 'ES384', 'P-521': 'ES512' }[kind]]); const x = need64(j, 'x'), y = need64(j, 'y'), n = CURVES[kind]; if (x.length !== n || y.length !== n) no('DataError');
        const p = await one('curve-point', kind, joinBytes([new Uint8Array([4]), x, y])); if (isPrivate) { key = need64(j, 'd'); if (key.length !== n || !same(await one('curve-public', kind, key), p)) no('DataError'); } else key = p;
      } else { if (j.crv !== kind) no('DataError', 'The JWK "crv" member was inconsistent'); if (name === 'Ed25519') algOf(j, ['Ed25519', 'EdDSA']); const x = need64(j, 'x'); if (x.length !== 32) no('DataError'); if (isPrivate) { key = need64(j, 'd'); if (key.length !== 32 || !same(await one('curve-public', kind, key), x)) no('DataError'); } else key = x; }
    }
    if (isPrivate && !usages.length) no('SyntaxError', 'Usages cannot be empty when creating a key.');
    let algorithm = { name }; if (kind === 'RSA') { const l = await run('rsa-parts', key), [n, e] = isPrivate ? [l[1], l[2]] : l; algorithm = { name, modulusLength: n.length * 8 - Math.clz32(n[0]) + 24, publicExponent: e, hash: hashObject(a.hash) }; } else if (a.namedCurve !== undefined) algorithm.namedCurve = a.namedCurve;
    return new CryptoKey(S, isPrivate ? 'private' : 'public', extractable, algorithm, usages, key);
  };
  const exportKey = async (format, key) => {
    const a = key.algorithm, { name } = a, k = raw(key), kind = kindOf(a), secret = key.type === 'secret', unfit = () => no('InvalidAccessError', 'The key is not of the expected type'), copy = b => b.slice().buffer;
    if (secret) { if (format === 'raw') return copy(k); if (format !== 'jwk') no('NotSupportedError', 'Unsupported export key format for algorithm'); return { alg: jwkName(a) || `A${a.length}${aesName(a)}`, ext: key.extractable, k: to64(k), key_ops: [...key.usages], kty: 'oct' }; }
    if (format === 'raw') { if (kind === 'RSA') no('NotSupportedError', 'Unsupported export key format for algorithm'); if (key.type !== 'public') unfit(); return copy(k); }
    if (format === 'spki') { if (key.type !== 'public') unfit(); return copy(await one('der-public', kind, k)); }
    if (format === 'pkcs8') { if (key.type !== 'private') unfit(); return copy(await one('der-private', kind, k, kind === 'RSA' ? new Uint8Array() : await one('curve-public', kind, k))); }
    const j = { key_ops: [...key.usages], ext: key.extractable };
    if (kind === 'RSA') { const l = await run('rsa-parts', k); j.kty = 'RSA'; j.alg = jwkName(a); (key.type === 'private' ? ['', 'n', 'e', 'd', 'p', 'q', 'dp', 'dq', 'qi'] : ['n', 'e']).forEach((n, i) => { if (n) j[n] = to64(l[i]); }); return j; }
    const p = key.type === 'private' ? await one('curve-public', kind, k) : k; j.crv = kind; if (kind.startsWith('P-')) { const n = CURVES[kind]; j.kty = 'EC'; j.x = to64(p.subarray(1, 1 + n)); j.y = to64(p.subarray(1 + n)); } else { j.kty = 'OKP'; j.x = to64(p); if (name === 'Ed25519') j.alg = 'Ed25519'; } if (key.type === 'private') j.d = to64(k); return j;
  };
  const crypt = async (sealing, a, key, data) => {
    const k = raw(key), fail = () => no('OperationError');
    if (a.name === 'RSA-OAEP') { if (key.type !== (sealing ? 'public' : 'private')) no('InvalidAccessError', 'The key is not of the expected type'); return one(sealing ? 'rsa-seal' : 'rsa-open', key.algorithm.hash.name, k, a.label || new Uint8Array(), data); }
    if (a.name === 'AES-CTR') { if (a.counter.length !== 16 || !a.length || a.length > 128) fail(); return one('aes-ctr', k, a.counter, a.length, data); } if (a.name === 'AES-CBC') { if (a.iv.length !== 16) fail(); return one('aes-cbc', +sealing, k, a.iv, data); } if (a.name === 'AES-KW') return one('aes-kw', +sealing, k, data);
    const t = a.tagLength === undefined ? 128 : a.tagLength; if (![32, 64, 96, 104, 112, 120, 128].includes(t) || !a.iv.length) fail(); return one('aes-gcm', +sealing, k, a.iv, a.additionalData || new Uint8Array(), t, data);
  };
  const signed = async (a, key, data) => {
    const k = raw(key), own = key.algorithm; if (a.name === 'HMAC') return one('hmac', own.hash.name, k, data); if (key.type !== 'private') no('InvalidAccessError', 'The key is not of the expected type');
    return kindOf(own) === 'RSA' ? one('rsa-sign', a.name, own.hash.name, a.saltLength || 0, k, data) : one('curve-sign', curveOf(own), a.hash ? a.hash.name : '', k, data);
  };
  const proves = async (a, key, sign, data) => {
    const k = raw(key), own = key.algorithm; if (a.name === 'HMAC') return !!(await one('same', await signed(a, key, data), sign))[0]; if (key.type !== 'public') no('InvalidAccessError', 'The key is not of the expected type');
    return !!(await (kindOf(own) === 'RSA' ? one('rsa-verify', a.name, own.hash.name, a.saltLength || 0, k, sign, data) : one('curve-verify', curveOf(own), a.hash ? a.hash.name : '', k, sign, data)))[0];
  };
  const derive = async (a, key, bits) => {
    const k = raw(key);
    if (a.public) {
      const p = a.public, own = key.algorithm; if (key.type !== 'private' || p.type !== 'public' || p.algorithm.name !== own.name || p.algorithm.namedCurve !== own.namedCurve) no('InvalidAccessError', 'The public parameter is not fit for the key');
      const b = await one('curve-agree', curveOf(own), k, raw(p)); if (bits === null) return b; const n = Math.ceil(bits / 8); if (n > b.length) no('OperationError', 'The length provided for the derived bits is too large'); const out = b.slice(0, n); if (bits % 8) out[n - 1] &= 0xFF << 8 - bits % 8; return out;
    }
    if (bits === null || bits % 8) no('OperationError', 'The length must be a multiple of 8'); if (a.name === 'PBKDF2') { if (!a.iterations) no('OperationError', 'PBKDF2 requires iterations > 0'); return one('pbkdf2', a.hash.name, k, a.salt, a.iterations, bits / 8); } return one('hkdf', a.hash.name, k, a.salt, a.info, bits / 8);
  };
  const lengthOf = a => { if (a.name === 'HKDF' || a.name === 'PBKDF2') return null; if (a.name === 'HMAC') { if (a.length === undefined) return HASHES[a.hash.name]; if (!a.length) throw new TypeError('HMAC length must not be 0'); return a.length; } if (![128, 192, 256].includes(a.length)) no('OperationError', 'AES key length must be 128, 192 or 256 bits'); return a.length; };
  const fits = (a, key, usage) => { if (a.name !== key.algorithm.name) no('InvalidAccessError', 'key.algorithm does not match that of operation'); if (!key.usages.includes(usage)) no('InvalidAccessError', `key.usages does not permit this operation`); };
  const keyed = k => { if (!(k instanceof CryptoKey)) throw new TypeError("parameter is not of type 'CryptoKey'."); return k; };
  const first = (whats, a) => { let bad; for (const w of whats) try { return normal(w, a); } catch (e) { bad = bad || e; if (e.name !== 'NotSupportedError') throw e; } throw bad; };
  const jwk = data => { if (Object(data) !== data || data instanceof ArrayBuffer || ArrayBuffer.isView(data)) throw new TypeError('Key data must be an object for JWK import'); const j = {}; for (const k of ['alg', 'crv', 'd', 'dp', 'dq', 'e', 'ext', 'k', 'key_ops', 'kty', 'n', 'oth', 'p', 'q', 'qi', 'use', 'x', 'y']) { const v = data[k]; if (v !== undefined) j[k] = k === 'ext' ? !!v : k === 'key_ops' || k === 'oth' ? [...v] : `${v}`; } return j; };
  // Another page may have taken the bytes away in the meantime.
  const taken = b => b.length ? b.slice() : new Uint8Array();
  class SubtleCrypto {
    constructor(k = undefined) { if (k !== S) illegal(); }
    async digest(a, data) { need(arguments, 2); data = bytes(data, 'data'); const { name } = normal('digest', a); return (await one('digest', name, taken(data))).buffer; }
    async encrypt(a, key, data) { need(arguments, 3); data = bytes(data, 'data'); keyed(key); a = normal('encrypt', a); fits(a, key, 'encrypt'); return (await crypt(true, a, key, taken(data))).buffer; }
    async decrypt(a, key, data) { need(arguments, 3); data = bytes(data, 'data'); keyed(key); a = normal('decrypt', a); fits(a, key, 'decrypt'); return (await crypt(false, a, key, taken(data))).buffer; }
    async sign(a, key, data) { need(arguments, 3); data = bytes(data, 'data'); keyed(key); a = normal('sign', a); fits(a, key, 'sign'); return (await signed(a, key, taken(data))).buffer; }
    async verify(a, key, sign, data) { need(arguments, 4); sign = bytes(sign, 'signature'); data = bytes(data, 'data'); keyed(key); a = normal('verify', a); fits(a, key, 'verify'); return proves(a, key, taken(sign), taken(data)); }
    async generateKey(a, extractable, usages) { need(arguments, 3); usages = usagesOf(usages); return generate(normal('generateKey', a), !!extractable, usages); }
    async importKey(format, data, a, extractable, usages) { need(arguments, 5); format = formatOf(format); data = format === 'jwk' ? jwk(data) : bytes(data, 'keyData'); usages = usagesOf(usages); a = normal('importKey', a); return importKey(format, format === 'jwk' ? data : taken(data), a, !!extractable, usages); }
    async exportKey(format, key) { need(arguments, 2); format = formatOf(format); keyed(key); if (/^(HKDF|PBKDF2)$/.test(key.algorithm.name)) no('NotSupportedError', 'The operation is not supported'); if (!key.extractable) no('InvalidAccessError', 'key is not extractable'); return exportKey(format, key); }
    async deriveBits(a, key, length = null) { need(arguments, 2); keyed(key); if (length !== null) length = long(length, 'length'); a = normal('deriveBits', a); fits(a, key, 'deriveBits'); return (await derive(a, key, length)).buffer; }
    async deriveKey(a, key, to, extractable, usages) { need(arguments, 5); keyed(key); usages = usagesOf(usages); a = normal('deriveBits', a); const kind = normal('importKey', to), n = normal('get key length', to); fits(a, key, 'deriveKey'); return importKey('raw', await derive(a, key, lengthOf(n)), kind, !!extractable, usages); }
    async wrapKey(format, key, by, a) { need(arguments, 4); format = formatOf(format); keyed(key); keyed(by); a = first(['wrapKey', 'encrypt'], a); fits(a, by, 'wrapKey'); if (!key.extractable) no('InvalidAccessError', 'key is not extractable'); const k = await exportKey(format, key); return (await crypt(true, a, by, format === 'jwk' ? new TextEncoder().encode(JSON.stringify(k)) : new Uint8Array(k))).buffer; }
    async unwrapKey(format, data, by, a, to, extractable, usages) {
      need(arguments, 7); format = formatOf(format); data = bytes(data, 'wrappedKey'); keyed(by); usages = usagesOf(usages); a = first(['unwrapKey', 'decrypt'], a); to = normal('importKey', to); fits(a, by, 'unwrapKey'); let k = await crypt(false, a, by, taken(data));
      if (format === 'jwk') { try { k = jwk(JSON.parse($.decode(k, 'utf-8', false))); } catch { no('DataError', 'The wrapped key is not valid JSON'); } } return importKey(format, k, to, !!extractable, usages);
    }
  }
  tagged(SubtleCrypto);
  return { CryptoKey, SubtleCrypto, subtle: new SubtleCrypto(S), pack: v => v instanceof CryptoKey ? [v.type, v.extractable, v.algorithm, v.usages, raw(v)] : null, unpack: d => new CryptoKey(S, ...d) };
};
let keyRing = null;

// ---- Notifications ----

const NOTES = new Map(), write64 = b => btoa(Array.from(b, c => String.fromCharCode(c)).join('')), read64 = t => Uint8Array.from(atob(t), c => c.charCodeAt(0));
const noteWith = (title, o) => {
  if (o !== undefined && o !== null && typeof o !== 'object') throw new TypeError("The provided value is not of type 'NotificationOptions'."); o = o || {};
  const s = { title: String(title), dir: 'auto', lang: '', body: '', tag: '', icon: '', badge: '', data: null, silent: false, requireInteraction: false };
  for (const k in s) if (k !== 'title' && o[k] !== undefined) s[k] = k === 'data' ? structuredClone(o[k]) : k === 'silent' ? !!o[k] : k === 'requireInteraction' ? !!o[k] : String(o[k]);
  if (!['auto', 'ltr', 'rtl'].includes(s.dir)) throw new TypeError(`The provided value '${s.dir}' is not a valid enum value of type NotificationDirection.`);
  for (const k of ['icon', 'badge']) if (s[k]) { const u = $.url(s[k], $.worker ? location.href : document.baseURI); s[k] = u ? u[0] : ''; } return s;
};
// Nobody waits long for the picture.
const noteIcon = url => !url ? Promise.resolve(null) : Promise.race([fetch(url).then(r => r.ok ? r.arrayBuffer() : null).then(b => b && $.noteIcon(b)), new Promise(ok => setTimeout(ok, 2000, null))]).catch(() => null);
class Notification extends EventTarget {
  constructor(title, options = {}) {
    if (!arguments.length) throw new TypeError("Failed to construct 'Notification': 1 argument required, but only 0 present."); super();
    if (title === S) { hidden(this, S, options); return; }
    if ($.worker && $.worker[3]) throw new TypeError("Failed to construct 'Notification': Illegal constructor. Use ServiceWorkerRegistration.showNotification() instead.");
    const s = noteWith(title, options); hidden(this, S, s); const bad = () => $.task(() => dispatch(this, trust(new Event('error')), true));
    if ($.noteMay() !== 'granted') { bad(); return; }
    void noteIcon(s.icon).then(icon => { if (s.over) return; if (s.tag) for (const n of NOTES.values()) if (n[S].tag === s.tag) n.close(); const id = $.noteShow(s.title, s.body, !!s.silent, s.requireInteraction, icon); if (id === null) bad(); else { s.id = id; NOTES.set(id, this); } });
  }
  close() { const s = this[S]; if (s.over) return; s.over = true; if (s.kept) $.noteCloseKept(s.kept); else if (s.id) { $.noteClose(s.id); NOTES.delete(s.id); $.task(() => dispatch(this, trust(new Event('close')), true)); } }
  static get permission() { return $.noteMay(); } static get maxActions() { return 2; }
  static requestPermission(f = undefined) {
    // As in Firefox and Safari, only while the user does something.
    const p = new Promise(ok => { const id = $.noteMay() === 'default' && navigator.userActivation && navigator.userActivation.isActive ? $.noteAsk() : null; if (id === null) $.task(() => ok($.noteMay())); else NOTES.set(id, { told: () => { NOTES.delete(id); $.noteClose(id); ok($.noteMay()); } }); });
    if (typeof f === 'function') p.then(f); return p;
  }
}
handlers(Notification.prototype, 'click show error close'); tagged(Notification); define('Notification', Notification); fields(Notification, 'title dir lang body tag icon badge data silent requireInteraction');
const noteOf = (about, kept) => { const s = JSON.parse(about); s.data = unpacked([read64(s.data).buffer, []])[0]; s.kept = kept; return new Notification(S, s); };
$.noteEvent = (id, kind) => {
  const n = NOTES.get(id); if (!n) return; if (n.told) { n.told(); return; } const s = n[S]; if (kind === 'closed' || kind === 'failed') { NOTES.delete(id); s.over = true; }
  dispatch(n, trust(new Event({ shown: 'show', clicked: 'click', closed: 'close', failed: 'error' }[kind], { cancelable: kind === 'clicked' })), true);
};

// ---- Service workers and their store ----

// Most pages need nothing of this, so it is only made when somebody asks.
const onDemand = (make, names) => { let kit = null; const get = k => { if (!kit) { kit = make(); for (const n in kit) if (names.includes(n)) { if (/^[a-z]/.test(n)) getters(window, { [n]: () => kit[n] }); else hidden(window, n, kit[n]); } $.finished(window, ...names); } return kit[k]; }; for (const k of names) Object.defineProperty(window, k, { get: hidden(() => get(k), FACES, true), set: v => { hidden(window, k, v); }, configurable: true, enumerable: false }); get.used = () => kit !== null; return get; };
const cacheKit = () => {
  let base = null;
  const FOLDER = '\0caches';
  const opened = () => base || (base = new Promise((ok, no) => {
    const q = indexedDB.open(FOLDER, 1); q.onerror = () => { base = null; no(q.error); }; q.onsuccess = () => ok(q.result);
    q.onupgradeneeded = () => { const d = q.result; d.createObjectStore('names', { autoIncrement: true }).createIndex('name', 'name'); const e = d.createObjectStore('entries', { autoIncrement: true }); e.createIndex('all', 'c'); e.createIndex('url', ['c', 'u']); e.createIndex('plain', ['c', 'p']); d.createObjectStore('bodies'); };
  }));
  const wait = q => new Promise((ok, no) => { q.onsuccess = () => ok(q.result); q.onerror = () => no(q.error); });
  // Runs `f` with the tables; the result counts once everything is written.
  const change = async (mode, f) => { const t = (await opened()).transaction(['names', 'entries', 'bodies'], mode), over = new Promise((ok, no) => { t.oncomplete = ok; t.onabort = () => no(t.error || new DOMException('The operation was aborted.', 'AbortError')); }); quiet(over); const x = await f(t.objectStore('names'), t.objectStore('entries'), t.objectStore('bodies')); if (mode === 'readwrite') await over; return x; };
  const plain = u => u.replace(/#.*$/, ''), pathOf = u => plain(u).replace(/\?.*$/, '');
  const toRequest = q => q instanceof Request ? q : new Request(q);
  const pairs = h => { const l = []; for (let i = 0; i < h.length; i += 2) l.push([h[i], h[i + 1]]); return l; };
  const fits = (e, q, o) => {
    if (o.ignoreVary) return true; const h = pairs(e.r[5]), all = h.filter(([k]) => k === 'vary').flatMap(([, v]) => v.split(',')).map(v => v.trim().toLowerCase()).filter(Boolean);
    const own = new Headers(pairs(e.h)); return all.every(k => k !== '*' && own.get(k) === q.headers.get(k));
  };
  // Numbers and contents of all that fits, in the order in which it came.
  const find = async (entries, id, q, o) => {
    const any = q === undefined; if (!any && q.method !== 'GET' && !o.ignoreMethod) return [];
    const index = entries.index(any ? 'all' : o.ignoreSearch ? 'plain' : 'url'), key = any ? id : [id, o.ignoreSearch ? pathOf(q.url) : plain(q.url)];
    const [keys, values] = await Promise.all([wait(index.getAllKeys(key)), wait(index.getAll(key))]);
    return keys.map((k, i) => [k, values[i]]).filter(([, e]) => any || fits(e, q, o)).sort((a, b) => a[0] - b[0]);
  };
  const answerOf = async ([k, e], bodies) => { const [type, url, redirected, status, statusText, headers] = e.r, b = e.b ? await wait(bodies.get(k)) : null; return newResponse({ type, url, redirected, status, statusText, headers: new Headers(pairs(headers)) }, b ? new Uint8Array(b) : null, 'immutable'); };
  const requestOf = e => { const q = new Request(e.u); Object.assign(q[FACTS], e.f, { url: e.u, method: e.m }); const h = new Headers(pairs(e.h)); h[GUARD] = 'immutable'; q[FACTS].headers = h; return q; };
  const wishesOf = o => { o = dictionary(o, 'options'); return { ignoreSearch: !!o.ignoreSearch, ignoreMethod: !!o.ignoreMethod, ignoreVary: !!o.ignoreVary, cacheName: o.cacheName === undefined ? undefined : String(o.cacheName) }; };
  const ready = async (id, q, a) => {
    const f = a[FACTS], u = plain(q.url); if (!/^https?:/i.test(q.url)) throw new TypeError(`Failed to execute 'put' on 'Cache': Request scheme '${q.url.split(':')[0]}' is unsupported`);
    if (q.method !== 'GET') throw new TypeError(`Failed to execute 'put' on 'Cache': Request method '${q.method}' is unsupported`); if (f.status === 206) throw new TypeError("Failed to execute 'put' on 'Cache': Partial response (status code 206) is unsupported");
    if ((a.headers.get('vary') || '').split(',').some(v => v.trim() === '*')) throw new TypeError("Failed to execute 'put' on 'Cache': Vary header contains *"); if (a[BODY] !== null && isTaken(a)) throw new TypeError("Failed to execute 'put' on 'Cache': Response body is already used");
    const b = a[BODY] === null ? null : await consume(a, Response, x => x), { mode, credentials, cache, redirect, referrer, referrerPolicy, integrity, destination } = q[FACTS];
    return [{ c: id, u, p: pathOf(u), m: 'GET', h: Headers.raw(q.headers).flat(), f: { mode, credentials, cache, redirect, referrer, referrerPolicy, integrity, destination }, r: [f.type, f.url, f.redirected, f.status, f.statusText, Headers.raw(f.headers).flat()], b: b !== null }, b, q];
  };
  const store = all => change('readwrite', async (names, entries, bodies) => { for (const [e, b, q] of all) { for (const [k] of await find(entries, e.c, q, {})) { entries.delete(k); bodies.delete(k); } const k = await wait(entries.add(e)); if (b) bodies.add(b.byteLength === b.buffer.byteLength ? b.buffer : b.slice().buffer, k); } });
  const ID = $.shared('cache');
  class Cache {
    constructor(k = undefined, id) { if (k !== S) illegal(); hidden(this, ID, id); }
    async match(q, o = undefined) { need(arguments, 1); o = wishesOf(o); q = toRequest(q); return change('readonly', async (n, entries, bodies) => { const [first] = await find(entries, this[ID], q, o); return first && answerOf(first, bodies); }); }
    async matchAll(q = undefined, o) { o = wishesOf(o); q = q === undefined ? q : toRequest(q); return change('readonly', async (n, entries, bodies) => Object.freeze(await Promise.all((await find(entries, this[ID], q, o)).map(e => answerOf(e, bodies))))); }
    async add(q) { need(arguments, 1); return this.addAll([q]); }
    async addAll(list) {
      need(arguments, 1); const all = [...list].map(toRequest); for (const q of all) if (!/^https?:/i.test(q.url) || q.method !== 'GET') throw new TypeError("Failed to execute 'addAll' on 'Cache': Request scheme or method is unsupported");
      const stop = new AbortController(); let got;
      try { got = await Promise.all(all.map(async q => { const a = await fetch(q, { signal: q.signal.aborted ? q.signal : AbortSignal.any([q.signal, stop.signal]) }); if (a.type === 'error' || a.type !== 'opaque' && !a.ok || a.status === 206) throw new TypeError("Failed to execute 'addAll' on 'Cache': Request failed"); return ready(this[ID], q, a); })); } catch (e) { stop.abort(); throw e; }
      for (let i = 0; i < got.length; i++) for (let j = 0; j < i; j++) if (got[i][0].u === got[j][0].u && fits(got[j][0], got[i][2], {})) throw new DOMException("Failed to execute 'addAll' on 'Cache': duplicate requests", 'InvalidStateError');
      await store(got);
    }
    async put(q, a) { need(arguments, 2); q = toRequest(q); if (!(a instanceof Response)) throw new TypeError("Failed to execute 'put' on 'Cache': parameter 2 is not of type 'Response'."); await store([await ready(this[ID], q, a)]); }
    async delete(q, o = undefined) { need(arguments, 1); o = wishesOf(o); q = toRequest(q); return change('readwrite', async (n, entries, bodies) => { const all = await find(entries, this[ID], q, o); for (const [k] of all) { entries.delete(k); bodies.delete(k); } return all.length > 0; }); }
    async keys(q = undefined, o) { o = wishesOf(o); q = q === undefined ? q : toRequest(q); return change('readonly', async (n, entries) => Object.freeze((await find(entries, this[ID], q, o)).map(e => requestOf(e[1])))); }
  }
  const idOf = async (names, name) => wait(names.index('name').getKey(name));
  class CacheStorage {
    constructor(k = undefined) { if (k !== S) illegal(); }
    async open(name) { need(arguments, 1); name = String(name); return new Cache(S, await change('readwrite', async names => await idOf(names, name) || wait(names.add({ name })))); }
    async has(name) { need(arguments, 1); name = String(name); return change('readonly', async names => await idOf(names, name) !== undefined); }
    async delete(name) { need(arguments, 1); name = String(name); return change('readwrite', async (names, entries, bodies) => { const id = await idOf(names, name); if (id === undefined) return false; names.delete(id); for (const k of await wait(entries.index('all').getAllKeys(id))) { entries.delete(k); bodies.delete(k); } return true; }); }
    async keys() { return change('readonly', async names => (await wait(names.getAll())).map(n => n.name)); }
    async match(q, o = undefined) {
      need(arguments, 1); o = wishesOf(o); q = toRequest(q);
      return change('readonly', async (names, entries, bodies) => { const all = await wait(names.getAllKeys()), called = await wait(names.getAll()); for (let i = 0; i < all.length; i++) if (o.cacheName === undefined || called[i].name === o.cacheName) { const [first] = await find(entries, all[i], q, o); if (first) return answerOf(first, bodies); } return undefined; });
    }
  }
  tagged(Cache); tagged(CacheStorage);
  return { Cache, CacheStorage, caches: new CacheStorage(S) };
};
const serviceKit = () => {
  const OF = $.shared('service'), workers = new Map(), places = new Map();
  class ServiceWorker extends EventTarget {
    constructor(k = undefined, [id, url, state]) { super(); if (k !== S) illegal(); hidden(this, OF, { id, url, state }); }
    get scriptURL() { return this[OF].url; } get state() { return this[OF].state; }
    postMessage(m, transfer = undefined) { need(arguments, 1); $.toService(this[OF].id, packed(m, transfer)); }
  }
  handlers(ServiceWorker.prototype, 'statechange error');
  const workerOf = l => { if (!l) return null; let w = workers.get(l[0]); if (!w) workers.set(l[0], w = new ServiceWorker(S, l)); return w; };
  class NavigationPreloadManager { async enable() {} async disable() {} async setHeaderValue() {} async getState() { return { enabled: false, headerValue: 'true' }; } }
  class ServiceWorkerRegistration extends EventTarget {
    #preload;
    constructor(k = undefined, id, scope) { super(); if (k !== S) illegal(); hidden(this, OF, { id, scope, slots: [null, null, null] }); }
    get installing() { return this[OF].slots[0]; } get waiting() { return this[OF].slots[1]; } get active() { return this[OF].slots[2]; } get scope() { return this[OF].scope; }
    get updateViaCache() { return 'imports'; } get navigationPreload() { return this.#preload || (this.#preload = new NavigationPreloadManager()); }
    async unregister() { return $.unregister(this[OF].id); }
    update() { return new Promise((ok, no) => $.updateService(this[OF].id, (name, why) => { look(); if (name) no(failed(name, why)); else ok(this); })); }
    async getNotifications(o = undefined) { const { tag = '' } = o || {}; const l = $.noteList(this[OF].id), out = []; for (let i = 0; i < l.length; i += 2) { const n = noteOf(l[i + 1], l[i]); if (!tag || n.tag === String(tag)) out.push(n); } return out; }
    showNotification(title, options = {}) {
      return promised(() => {
        need(arguments, 1); const to = "Failed to execute 'showNotification' on 'ServiceWorkerRegistration': "; if ($.noteMay() !== 'granted') throw new TypeError(`${to}No notification permission has been granted for this origin.`); if (!this.active) throw new TypeError(`${to}No active registration available on the ServiceWorkerRegistration.`);
        const n = noteWith(title, options), about = JSON.stringify({ ...n, data: write64(view(packed(n.data)[0])) });
        return noteIcon(n.icon).then(icon => new Promise((ok, no) => $.noteKeep(shown => shown ? ok() : no(new TypeError(`${to}It could not be shown.`)), this[OF].id, n.tag, about, n.title, n.body, !!n.silent, n.requireInteraction, icon)));
      });
    }
  }
  handlers(ServiceWorkerRegistration.prototype, 'updatefound');
  const failed = (name, why) => name === 'TypeError' ? new TypeError(why) : new DOMException(why, name);
  // Pages learn of every change with a message, so that they see one after the other. The workers themselves have to look.
  let known = [], control = null, version = -1;
  const apply = ([v, by, all]) => {
    version = v; const fresh = !!$.worker && $.worker[3];
    known = all.map(([id, scope, ...slots]) => { let g = places.get(id); if (!g) places.set(id, g = new ServiceWorkerRegistration(S, id, scope)); g[OF].slots = slots.map(l => { const w = workerOf(l); if (fresh && w) w[OF].state = l[2]; return w; }); return g; });
    for (const g of places.values()) if (!known.includes(g)) g[OF].slots = [null, null, null]; control = by === null ? null : workers.get(by) || null;
  };
  const look = () => { if (version < 0 || $.worker && $.worker[3]) apply($.services()[0]); return [known, control, $.worker && $.worker[3] ? $.services()[1] : null]; };
  const placeOf = (all, u) => all.filter(g => u.startsWith(g.scope)).sort((a, b) => b.scope.length - a.scope.length)[0];
  class ServiceWorkerContainer extends EventTarget {
    #ready; #waiting = []; #open = false;
    constructor(k = undefined) { super(); if (k !== S) illegal(); hidden(this, OF, { by: look()[1], give: b => { if (this.#open) this.#take(b); else this.#waiting.push(b); }, wake: null }); if (doc.readyState !== 'loading') this.startMessages(); else doc.addEventListener('DOMContentLoaded', () => this.startMessages()); }
    #take([w, b]) { const [data, ports] = unpacked(b); dispatch(this, trust(new MessageEvent('message', { data, ports, origin: location.origin, source: w })), true); }
    get controller() { return look()[1]; }
    get ready() { return this.#ready || (this.#ready = new Promise(ok => { const f = this[OF].wake = () => { const g = placeOf(look()[0], doc.URL); if (g && g.active && /^activ/.test(g.active.state)) { this[OF].wake = null; ok(g); } }; f(); })); }
    register(script, o = undefined) {
      if (!arguments.length) return Promise.reject(new TypeError("Failed to execute 'register' on 'ServiceWorkerContainer': 1 argument required, but only 0 present."));
      return new Promise((ok, no) => {
        o = dictionary(o, 'options'); const u = $.url(String(script), doc.baseURI), scope = o.scope === undefined ? null : $.url(String(o.scope), doc.baseURI); if (!u || o.scope !== undefined && !scope) throw new TypeError("Failed to register a ServiceWorker: The address is invalid.");
        if (o.type !== undefined) oneOf(o.type, 'type', ['classic', 'module']); for (const p of [u, scope]) if (p && (!/^https?:/.test(p[0]) || /%2f|%5c/i.test(p[0].replace(/[?#].*$/, '')))) throw new TypeError("Failed to register a ServiceWorker: The URL protocol or path is not supported.");
        $.registerService(plainOf(u[0]), scope && plainOf(scope[0]), o.type === 'module', (id, name, why) => { if (id === null) no(failed(name, `Failed to register a ServiceWorker for scope ('${scope ? scope[0] : u[0].replace(/[^/]*$/, '')}') with script ('${u[0]}'): ${why}`)); else { look(); ok(places.get(id)); } });
      });
    }
    async getRegistration(u = '') { const p = $.url(String(u), doc.baseURI); if (!p) throw new TypeError('Invalid URL'); if (p[1] !== location.origin) throw new DOMException("Failed to get a ServiceWorkerRegistration: The origin of the provided documentURL does not match the current origin.", 'SecurityError'); return placeOf(look()[0], plainOf(p[0])); }
    async getRegistrations() { return look()[0]; }
    startMessages() { if (this.#open) return; this.#open = true; const all = this.#waiting; this.#waiting = []; all.forEach(b => this.#take(b)); }
  }
  const plainOf = u => u.replace(/#.*$/, '');
  handlers(ServiceWorkerContainer.prototype, 'controllerchange messageerror');
  accessor(ServiceWorkerContainer.prototype, 'onmessage', function () { return handlerOf(this, 'message'); }, function (f) { if (!this[HANDLERS]) hidden(this, HANDLERS, {}); this[HANDLERS].onmessage = f; $.listens('message'); this.startMessages(); });
  let container = null; look();
  $.serviceNews = (id, state, seen) => {
    if (seen[0] <= version) return; apply(seen); const all = known, by = control, w = workers.get(id);
    if (w && state) { w[OF].state = state; if (state === 'installing') { const g = all.find(g => g.installing === w); if (g) dispatch(g, trust(new Event('updatefound')), true); } else dispatch(w, trust(new Event('statechange')), true); }
    if (container) { const c = container[OF]; if (c.by !== by) { c.by = by; dispatch(container, trust(new Event('controllerchange')), true); } if (c.wake) c.wake(); }
  };
  [ServiceWorker, NavigationPreloadManager, ServiceWorkerRegistration, ServiceWorkerContainer].forEach(c => tagged(c));
  return { ServiceWorker, NavigationPreloadManager, ServiceWorkerRegistration, ServiceWorkerContainer, serviceWorker: () => container || (container = new ServiceWorkerContainer(S)), deliver: (id, b) => { const c = container || (container = new ServiceWorkerContainer(S)); look(); c[OF].give([workers.get(id) || null, b]); }, workerById: id => { look(); return workers.get(id) || null; }, look, places };
};
let service = null;
if ($.secure) {
  onDemand(() => $.wayKit()({ $, S, hidden, tagged, illegal, view, quiet, fields }), ['WebTransport', 'WebTransportBidirectionalStream', 'WebTransportDatagramDuplexStream', 'WebTransportDatagramsWritable', 'WebTransportError', 'WebTransportReceiveStream', 'WebTransportSendGroup', 'WebTransportSendStream']);
  if (!$.worker) { keyKeeper = onDemand(() => $.keysKit()({ $, S, hidden, tagged, illegal, need, view, trust, dispatch, handlers, fields, mediaOf, eventClass, quiet }), ['MediaKeys', 'MediaKeySession', 'MediaKeyStatusMap', 'MediaKeySystemAccess', 'MediaKeyMessageEvent', 'MediaEncryptedEvent']); Navigator.prototype.requestMediaKeySystemAccess = { requestMediaKeySystemAccess(keySystem, supportedConfigurations) { return keyKeeper('access')(arguments, keySystem, supportedConfigurations); } }.requestMediaKeySystemAccess; }
  keyRing = onDemand(keyKit, ['CryptoKey', 'SubtleCrypto']); getters(Crypto.prototype, { subtle: () => keyRing('subtle') });
  onDemand(cacheKit, ['Cache', 'CacheStorage', 'caches']); service = onDemand(serviceKit, ['ServiceWorker', 'NavigationPreloadManager', 'ServiceWorkerRegistration', 'ServiceWorkerContainer']);
  if (!$.worker) getters(Navigator.prototype, { serviceWorker: () => service('serviceWorker')() });
}
$.serviceNews = () => {};

// ---- Text that a page vouches for ----

const CODE = $.shared('code'); $.codeLike(CODE);
const trustKit = () => {
  const [TrustedHTML, TrustedScript, TrustedScriptURL] = ['TrustedHTML', 'TrustedScript', 'TrustedScriptURL'].map(n => { const c = sealed(n, ''); Object.assign(c.prototype, { toString() { return this[S]; }, toJSON() { return this[S]; } }); return c; });
  const make = { createHTML: TrustedHTML, createScript: TrustedScript, createScriptURL: TrustedScriptURL };
  const trusted = (c, v) => { const o = new c(S, v); if (c === TrustedScript) hidden(o, CODE, v); return o; };
  const TrustedTypePolicy = sealed('TrustedTypePolicy', 'name'), TrustedTypePolicyFactory = sealed('TrustedTypePolicyFactory', '');
  for (const k in make) TrustedTypePolicy.prototype[k] = { [k](input, ...more) {
    need(arguments, 1); const { name, rules } = this[S];
    if (!rules[k]) throw new TypeError(`Failed to execute '${k}' on 'TrustedTypePolicy': Policy ${name}'s TrustedTypePolicyOptions did not specify a '${k}' member.`);
    const v = rules[k](String(input), ...more); return trusted(make[k], v === null || v === undefined ? '' : String(v));
  } }[k];
  Object.setPrototypeOf(TrustedTypePolicyFactory.prototype, EventTarget.prototype); handlers(TrustedTypePolicyFactory.prototype, 'beforecreatepolicy');
  const isHandler = n => /^on[a-z]/.test(n) && 'on' + n.slice(2) in HTMLElement.prototype, is = (tag, all) => all.split(' ').includes(tag);
  const factory = new TrustedTypePolicyFactory(S, { standard: null }); hidden(factory, LISTENERS, {});
  Object.assign(TrustedTypePolicyFactory.prototype, {
    createPolicy(name, o = {}) {
      need(arguments, 1); name = String(name); const rules = {};
      for (const k in make) { const f = o === null ? undefined : o[k]; if (f === undefined || f === null) continue; if (typeof f !== 'function') throw new TypeError(`Failed to execute 'createPolicy' on 'TrustedTypePolicyFactory': Failed to read the '${k}' property from 'TrustedTypePolicyOptions': The given value is not a function.`); rules[k] = f; }
      if (name === 'default' && this[S].standard) throw new TypeError("Failed to execute 'createPolicy' on 'TrustedTypePolicyFactory': Policy with name \"default\" already exists.");
      const p = new TrustedTypePolicy(S, { name, rules }); if (name === 'default') this[S].standard = p; return p;
    },
    isHTML: v => v instanceof TrustedHTML && S in v, isScript: v => v instanceof TrustedScript && S in v, isScriptURL: v => v instanceof TrustedScriptURL && S in v,
    getAttributeType(tag, name, ns = undefined) { need(arguments, 2); tag = String(tag).toLowerCase(); name = String(name).toLowerCase(); return isHandler(name) ? 'TrustedScript' : tag === 'iframe' && name === 'srcdoc' ? 'TrustedHTML' : tag === 'script' && name === 'src' || tag === 'embed' && name === 'src' || tag === 'object' && /^(data|codebase)$/.test(name) ? 'TrustedScriptURL' : null; },
    getPropertyType(tag, name) { need(arguments, 2); tag = String(tag).toLowerCase(); name = String(name); return is(name, 'innerHTML outerHTML') || tag === 'iframe' && name === 'srcdoc' ? 'TrustedHTML' : tag === 'script' && is(name, 'text innerText textContent') ? 'TrustedScript' : tag === 'script' && name === 'src' || tag === 'embed' && name === 'src' || tag === 'object' && is(name, 'data codeBase') ? 'TrustedScriptURL' : null; },
  });
  const none = [trusted(TrustedHTML, ''), trusted(TrustedScript, '')];
  getters(TrustedTypePolicyFactory.prototype, { emptyHTML: () => none[0], emptyScript: () => none[1], defaultPolicy() { return this[S].standard; } });
  return { TrustedHTML, TrustedScript, TrustedScriptURL, TrustedTypePolicy, TrustedTypePolicyFactory, trustedTypes: factory };
};
onDemand(trustKit, ['TrustedHTML', 'TrustedScript', 'TrustedScriptURL', 'TrustedTypePolicy', 'TrustedTypePolicyFactory', 'trustedTypes']);

// ---- Reading aloud ----

const speechKit = () => {
  const SpeechSynthesisVoice = sealed('SpeechSynthesisVoice', 'voiceURI name lang localService default');
  const SpeechSynthesisEvent = eventClass('SpeechSynthesisEvent', Event, { utterance: null, charIndex: 0, charLength: 0, elapsedTime: 0, name: '' }), SpeechSynthesisErrorEvent = eventClass('SpeechSynthesisErrorEvent', SpeechSynthesisEvent, { error: '' });
  class SpeechSynthesisUtterance extends EventTarget { constructor(text = '') { super(); hidden(this, S, { text: String(text), lang: '', voice: null, volume: 1, rate: 1, pitch: 1 }); } }
  for (const k of ['text', 'lang']) accessor(SpeechSynthesisUtterance.prototype, k, function () { return this[S][k]; }, function (v) { this[S][k] = String(v); });
  accessor(SpeechSynthesisUtterance.prototype, 'voice', function () { return this[S].voice; }, function (v) { if (v !== null && v !== undefined && !(v instanceof SpeechSynthesisVoice)) throw new TypeError("Failed to set the 'voice' property on 'SpeechSynthesisUtterance': Failed to convert value to 'SpeechSynthesisVoice'."); this[S].voice = v ?? null; });
  for (const [k, from, to] of [['volume', 0, 1], ['rate', 0.1, 10], ['pitch', 0, 2]]) accessor(SpeechSynthesisUtterance.prototype, k, function () { return this[S][k]; }, function (v) { v = +v; if (!isFinite(v)) throw new TypeError(`Failed to set the '${k}' property on 'SpeechSynthesisUtterance': The provided float value is non-finite.`); this[S][k] = Math.fround(Math.min(to, Math.max(from, v))); });
  handlers(SpeechSynthesisUtterance.prototype, 'start end error pause resume mark boundary');
  const SpeechSynthesis = sealed('SpeechSynthesis', ''); Object.setPrototypeOf(SpeechSynthesis.prototype, EventTarget.prototype); handlers(SpeechSynthesis.prototype, 'voiceschanged');
  // The voices, as soon as they are known. The first of the queue is being read.
  let voices = null, queue = [], count = 0, paused = false; const all = new SpeechSynthesis(S, {}); hidden(all, LISTENERS, {}); if (!$.speech('voices')) voices = [];
  const tell = (q, type, more = {}, C = SpeechSynthesisEvent) => dispatch(q.u, trust(new C(type, { utterance: q.u, elapsedTime: q.since ? (now() - q.since) / 1000 : 0, ...more })), true), fail = (q, error) => tell(q, 'error', { error }, SpeechSynthesisErrorEvent);
  const near = (a, b) => a.toLowerCase().replace(/_/g, '-') === b.toLowerCase().replace(/_/g, '-'), first = l => l.split(/[-_]/)[0].toLowerCase();
  const go = () => {
    const q = queue[0]; if (!q || q.id || !voices) return; const { text, lang, voice, volume, rate, pitch } = q.u[S], l = lang || doc.documentElement?.lang || '';
    const v = voices.find(v => voice && v.name === voice.name) || l && (voices.find(v => near(v.lang, l)) || voices.find(v => first(v.lang) === first(l))) || voices.find(v => v.default) || voices[0];
    q.id = ++count; if (v) $.speech('say', q.id, text, v.name, rate, pitch, volume); else $.task(() => { if (queue[0] === q) { queue.shift(); fail(q, 'synthesis-unavailable'); go(); } });
  };
  $.speechEvent = (kind, id, at, length) => {
    if (kind === 'voices') { voices = []; for (let i = 0; i < id.length; i += 3) voices.push(new SpeechSynthesisVoice(S, { voiceURI: id[i], name: id[i], lang: id[i + 1], localService: true, default: id[i + 2] })); if (voices.length) dispatch(all, trust(new Event('voiceschanged')), true); go(); return; }
    const q = queue[0]; if (!q || q.id !== id) return; if (kind === 'start') { q.since = now(); tell(q, 'start'); }
    else if (kind === 'word') tell(q, 'boundary', { name: 'word', charIndex: at, charLength: length }); else { queue.shift(); if (kind === 'end') tell(q, 'end', { charIndex: q.u[S].text.length }); else fail(q, 'synthesis-failed'); go(); }
  };
  getters(SpeechSynthesis.prototype, { pending: () => queue.length > 1 || queue.length === 1 && !queue[0].id, speaking: () => queue.length > 0 && !!queue[0].id, paused: () => paused });
  Object.assign(SpeechSynthesis.prototype, {
    getVoices: () => voices ? [...voices] : [],
    speak(u) { need(arguments, 1); if (!(u instanceof SpeechSynthesisUtterance)) throw new TypeError("Failed to execute 'speak' on 'SpeechSynthesis': parameter 1 is not of type 'SpeechSynthesisUtterance'."); const q = { u, id: 0, since: 0 }; if (!activation.hasBeenActive) { $.task(() => fail(q, 'not-allowed')); return; } queue.push(q); go(); },
    cancel() { const old = queue; queue = []; if (old.length) $.speech('stop'); old.forEach(q => $.task(() => fail(q, q.since ? 'interrupted' : 'canceled'))); },
    pause() { if (paused) return; paused = true; $.speech('pause'); const q = queue[0]; if (q && q.since) $.task(() => tell(q, 'pause')); }, resume() { if (!paused) return; paused = false; $.speech('resume'); const q = queue[0]; if (q && q.since) $.task(() => tell(q, 'resume')); },
  });
  tagged(SpeechSynthesisUtterance); return { SpeechSynthesis, SpeechSynthesisUtterance, SpeechSynthesisVoice, SpeechSynthesisEvent, SpeechSynthesisErrorEvent, speechSynthesis: all };
};
// What somebody says becomes a text. The system does that, not a server.
const hearingKit = () => {
  class SpeechGrammar { constructor() { hidden(this, S, { src: '', weight: 1 }); } get src() { return this[S].src; } set src(v) { this[S].src = String(v); } get weight() { return this[S].weight; } set weight(v) { this[S].weight = Math.fround(+v); } }
  class SpeechGrammarList {
    constructor() { hidden(this, S, []); }
    get length() { return this[S].length; }
    item(i) { need(arguments, 1); return this[S][i >>> 0] || null; }
    addFromUri(src, weight = 1) { need(arguments, 1); const g = new SpeechGrammar(); g.src = $.url(String(src), doc.baseURI)?.[0] ?? src; g.weight = weight; this[S].push(g); Object.defineProperty(this, this[S].length - 1, { value: g, enumerable: true, configurable: true }); }
    addFromString(text, weight = 1) { need(arguments, 1); this.addFromUri('data:application/xml,' + encodeURIComponent(String(text)), weight); }
    [Symbol.iterator]() { return this[S][Symbol.iterator](); }
  }
  const list = (name, more = {}) => { const c = sealed(name, ''); getters(c.prototype, { length() { return this[S].all.length; } }); c.prototype.item = { item(i) { need(arguments, 1); return this[S].all[i >>> 0] || null; } }.item; hidden(c.prototype, Symbol.iterator, function () { return this[S].all[Symbol.iterator](); }); getters(c.prototype, more); return all => { const o = new c(S, all); all.all.forEach((v, i) => Object.defineProperty(o, i, { value: v, enumerable: true, configurable: true })); return o; }; };
  const SpeechRecognitionAlternative = sealed('SpeechRecognitionAlternative', 'transcript confidence'), result = list('SpeechRecognitionResult', { isFinal() { return this[S].isFinal; } }), results = list('SpeechRecognitionResultList');
  class SpeechRecognitionEvent extends Event { constructor(type, o = {}) { super(type, o); const { resultIndex = 0, results = null } = o || {}; Object.assign(this[S], { resultIndex: resultIndex >>> 0, results }); } }
  class SpeechRecognitionErrorEvent extends Event { constructor(type, o = {}) { super(type, o); const { error = 'no-speech', message = '' } = o || {}; Object.assign(this[S], { error: String(error), message: String(message) }); } }
  fields(SpeechRecognitionEvent, 'resultIndex results'); fields(SpeechRecognitionErrorEvent, 'error message');
  const say = (o, type) => dispatch(o, trust(new Event(type)), true), SILENCE = 8000;
  class SpeechRecognition extends EventTarget {
    constructor() { super(); hidden(this, S, { grammars: new SpeechGrammarList(), lang: '', continuous: false, interimResults: false, maxAlternatives: 1, n: 0, state: 0, all: [] }); }
    get grammars() { return this[S].grammars; } set grammars(v) { if (!(v instanceof SpeechGrammarList)) throw new TypeError("Failed to set the 'grammars' property on 'SpeechRecognition': Failed to convert value to 'SpeechGrammarList'."); this[S].grammars = v; }
    start() {
      const s = this[S]; if (s.state) throw new DOMException("Failed to execute 'start' on 'SpeechRecognition': recognition has already started.", 'InvalidStateError');
      s.state = 1; s.all = []; s.sound = s.live = false; let clock = 0; const later = f => $.task(() => { if (s.state) f(); });
      const fails = (error, message = '') => dispatch(this, trust(new SpeechRecognitionErrorEvent('error', { error, message })), true);
      const quiet = () => { if (s.sound) { s.sound = false; say(this, 'speechend'); say(this, 'soundend'); } }, end = () => { clearTimeout(clock); if (!s.state) return; const n = s.n; quiet(); if (s.live) say(this, 'audioend'); s.state = s.n = 0; if (n) { streams('GRABS').delete(n); $.grabStop(n, true, true); } say(this, 'end'); };
      s.end = end; s.fails = fails;
      const got = window.isSecureContext ? $.grabListen(s.lang || doc.documentElement && doc.documentElement.lang || navigator.language, s.continuous, s.interimResults) : null; if (!got) { later(() => { fails(window.isSecureContext ? 'audio-capture' : 'not-allowed'); end(); }); return; }
      s.n = got[0]; streams('GRABS').set(s.n, {
        ok: () => { s.live = true; say(this, 'start'); say(this, 'audiostart'); clock = setTimeout(() => { if (!s.all.length && !s.sound) { fails('no-speech'); end(); } }, SILENCE); },
        bad: why => { fails({ NotAllowedError: 'not-allowed', NotSupportedError: 'language-not-supported' }[why] || 'audio-capture'); end(); },
        voice: on => { if (!on) quiet(); else if (!s.sound) { s.sound = true; say(this, 'soundstart'); say(this, 'speechstart'); } },
        nothing: () => say(this, 'nomatch'),
        words: (l, isFinal) => {
          const all = []; for (let i = 0; i < l.length && all.length < s.maxAlternatives; i += 2) all.push(new SpeechRecognitionAlternative(S, { transcript: (s.all.length && s.all.at(-1).isFinal ? ' ' : '') + l[i], confidence: l[i + 1] }));
          if (s.all.length && !s.all.at(-1).isFinal) s.all.pop(); s.all.push(result({ all, isFinal })); dispatch(this, trust(new SpeechRecognitionEvent('result', { resultIndex: s.all.length - 1, results: results({ all: [...s.all] }) })), true);
        },
        ended: () => end(),
      });
    }
    // The last words may still come.
    stop() { const s = this[S]; if (s.state !== 1) return; s.state = 2; if (s.n) $.grabStop(s.n, true, false); }
    abort() { const s = this[S]; if (!s.state) return; $.task(() => { if (!s.state) return; s.fails('aborted'); s.end(); }); }
  }
  fields(SpeechRecognition, '', 'lang', String); fields(SpeechRecognition, '', 'continuous interimResults', Boolean); fields(SpeechRecognition, '', 'maxAlternatives', v => v >>> 0);
  handlers(SpeechRecognition.prototype, 'audiostart audioend end error nomatch result soundstart soundend speechstart speechend start');
  const all = { SpeechGrammar, SpeechGrammarList, SpeechRecognition, SpeechRecognitionEvent, SpeechRecognitionErrorEvent }; for (const k in all) tagged(all[k]); for (const k in all) all['webkit' + (k === 'SpeechRecognitionErrorEvent' ? 'SpeechRecognitionError' : k)] = all[k]; return all;
};
const views = $.worker ? Object.assign(() => {}, { used: () => false }) : onDemand(() => $.viewKit()({ $, S, doc, need, sealed, getters, hidden, marked, inner: r => { (r[CACHE] || (r[CACHE] = {})).mode = 'closed'; } }), ['ViewTransition', 'ViewTransitionTypeSet']);
// The inspector: of a page this answers, in its own window this is how it asks.
if (!$.worker) { const { parse } = JSON, quote = JSON.stringify, later = setTimeout; let end = null;
  const isWindow = $.address().startsWith('fastshark://tools'), tools = isWindow ? { say: t => $.toolSay(String(t)), heard: null } : null; if (tools) hidden(window, 'tools', tools);
  const loads = () => { freshLoads(); return SEEN; }, listen = on => { inspected = on; if (!on) SEEN.length = Math.min(SEEN.length, 250); };
  $.tools = text => { if (tools) { if (typeof tools.heard === 'function') tools.heard(text); return; } if (!text) { if (end) end.end(); end = null; return; } if (!end) end = $.toolKit()({ $, S, doc, parse, quote, sheetsIn, sheetText: CSSStyleSheet.textOf, styleOf: getComputedStyle, inspect, MutationObserver, later, loads, listen }); end.heard(text); };
}
// The parts of a page that turns into another one, which are elements here.
const viewPart = (e, pseudo) => pseudo && views.used() && e === doc.documentElement && String(pseudo).startsWith('::view-transition') ? views('find')(String(pseudo)) : null;
if (!$.worker) onDemand(hearingKit, ['SpeechGrammar', 'SpeechGrammarList', 'SpeechRecognition', 'SpeechRecognitionEvent', 'SpeechRecognitionErrorEvent', 'webkitSpeechGrammar', 'webkitSpeechGrammarList', 'webkitSpeechRecognition', 'webkitSpeechRecognitionEvent', 'webkitSpeechRecognitionError']);
if (!$.worker) onDemand(speechKit, ['SpeechSynthesis', 'SpeechSynthesisUtterance', 'SpeechSynthesisVoice', 'SpeechSynthesisEvent', 'SpeechSynthesisErrorEvent', 'speechSynthesis']);

if (!$.worker) onDemand(sharedKit, ['SharedWorker']);

// ---- Text that runs ----

if (!$.worker) {
  const RUNS = new WeakMap(), way = e => { const d = (e.getAttribute('direction') || 'left').toLowerCase(); return ['left', 'right', 'up', 'down'].includes(d) ? d : 'left'; }, how = e => { const b = (e.getAttribute('behavior') || '').toLowerCase(); return b === 'slide' || b === 'alternate' ? b : 'scroll'; };
  const size = (e, name) => { const v = e.getAttribute(name); if (v === null) return null; const m = /^\s*(\d+(?:\.\d+)?)(%?)/.exec(v); return m ? m[1] + (m[2] || 'px') : null; };
  // What is in it lies in a box of its own, which is moved.
  $.marquee = e => {
    let r = RUNS.get(e);
    if (!r) {
      const root = $.attachShadow(e, false), css = doc.createElement('style'), box = doc.createElement('div'); (root[CACHE] || (root[CACHE] = {})).mode = 'closed';
      box.append(doc.createElement('slot')); root.append(css, box); RUNS.set(e, r = { css, box, id: 0, turns: 0, on: true });
      new MutationObserver(() => { look(e, r); go(e, r); }).observe(e, { attributes: true, attributeFilter: ['behavior', 'direction', 'loop', 'scrollamount', 'scrolldelay', 'truespeed', 'width', 'height', 'bgcolor', 'hspace', 'vspace'] });
    }
    look(e, r); r.turns = 0; if (r.on) requestAnimationFrame(() => go(e, r));
  };
  const look = (e, r) => {
    const upright = /up|down/.test(way(e)), w = size(e, 'width'), h = size(e, 'height'), x = size(e, 'hspace'), y = size(e, 'vspace'), c = e.getAttribute('bgcolor');
    r.css.textContent = `:host { ${w ? `width: ${w};` : ''} ${h ? `height: ${h};` : ''} ${x ? `margin-left: ${x}; margin-right: ${x};` : ''} ${y ? `margin-top: ${y}; margin-bottom: ${y};` : ''} ${c && CSS.supports('color', c) ? `background-color: ${c};` : ''} } div { will-change: transform; ${upright ? '' : 'width: max-content; min-width: 100%;'} }`;
  };
  // One way from one end to the other; `finish` begins the next one.
  const go = (e, r) => {
    if (r.id) { $.motion(r.id, 'cancel', 0); r.id = 0; r.now = null; } if (!r.on || !e.isConnected) return;
    const d = way(e), b = how(e), upright = /up|down/.test(d), loop = e.loop, count = b === 'slide' && loop < 0 ? 1 : loop; if (count > 0 && r.turns >= count) return;
    const outer = upright ? e.clientHeight : e.clientWidth, inner = upright ? r.box.scrollHeight : Math.max(r.box.firstChild.scrollWidth || 0, (range => { range.selectNodeContents(e); return range.getBoundingClientRect().width; })(doc.createRange()));
    const speed = e.scrollAmount, delay = Math.max(e.trueSpeed ? 1 : 60, e.scrollDelay); if (!speed || !e.clientWidth) return;
    // From where to where, for a movement to the left or up.
    const room = outer - inner; let from = outer, to = b === 'scroll' ? -inner : b === 'slide' ? Math.min(0, 0) : 0; if (b === 'alternate') { from = Math.max(room, 0); to = Math.min(room, 0); }
    let back = d === 'right' || d === 'down'; if (b === 'alternate' && r.turns % 2) back = !back;
    if (back) { if (b === 'scroll') [from, to] = [to, from]; else if (b === 'slide') [from, to] = [-inner, room]; else[from, to] = [to, from]; }
    const at = v => ({ transform: `translate${upright ? 'Y' : 'X'}(${v}px)` }), time = Math.abs(to - from) / speed * delay, last = count > 0 && r.turns + 1 >= count;
    if (!time) return; r.turns++;
    const a = r.box.animate([at(from), at(to)], { duration: time, fill: last && b === 'slide' ? 'forwards' : 'none' }); r.now = a; r.id = a[S].id;
    a.onfinish = () => { if (r.now !== a) return; if (last && b === 'slide') return; r.id = 0; r.now = null; go(e, r); };
  };
  Object.defineProperties(HTMLMarqueeElement.prototype, Object.getOwnPropertyDescriptors({
    start() { const r = RUNS.get(this); if (!r || r.on) return; r.on = true; if (r.now && r.now.playState === 'paused') r.now.play(); else { r.turns = 0; go(this, r); } },
    stop() { const r = RUNS.get(this); if (!r || !r.on) return; r.on = false; if (r.now) r.now.pause(); },
  }));
}

// ---- Keeping the screen on ----

if ($.secure && !$.worker) {
  const WakeLock = sealed('WakeLock', ''), WakeLockSentinel = sealed('WakeLockSentinel', 'released type'); Object.setPrototypeOf(WakeLockSentinel.prototype, EventTarget.prototype); handlers(WakeLockSentinel.prototype, 'release');
  const end = l => { if (l[S].released) return; l[S].released = true; LOCKS.delete(l); stayAwake(); dispatch(l, trust(new Event('release')), true); };
  Object.assign(WakeLockSentinel.prototype, { async release() { end(this); } });
  WakeLock.prototype.request = { async request(type = 'screen') {
    if (String(type) !== 'screen') throw new TypeError(`Failed to execute 'request' on 'WakeLock': The provided value '${type}' is not a valid enum value of type WakeLockType.`);
    if (!$.visible()) throw new DOMException("Failed to execute 'request' on 'WakeLock': The requesting page is not visible", 'NotAllowedError');
    const l = new WakeLockSentinel(S, { released: false, type: 'screen' }); hidden(l, LISTENERS, {}); LOCKS.add(l); stayAwake(); return l;
  } }.request;
  // Nobody looks at a page in the background.
  doc.addEventListener('visibilitychange', () => { if (!$.visible()) [...LOCKS].forEach(end); });
  const locks = new WakeLock(S, {}); getters(Navigator.prototype, { wakeLock: () => locks });
}

// ---- Small things ----

if (!$.worker) {
  const HTMLAllCollection = sealed('HTMLAllCollection', ''), every = () => doc.getElementsByTagName('*'), named = n => { const l = [...every()].filter(e => e.id === n || /^(a|button|embed|form|frame|frameset|iframe|img|input|map|meta|object|select|textarea)$/.test(e.localName) && e.getAttribute('name') === n); return l.length < 2 ? l[0] || null : l; };
  getters(HTMLAllCollection.prototype, { length: () => every().length }); Object.assign(HTMLAllCollection.prototype, { item: (k = undefined) => k === undefined ? null : /^\d+$/.test(k) ? every()[k] || null : named(String(k)), namedItem: n => named(String(n)) }); hidden(HTMLAllCollection.prototype, Symbol.iterator, () => every()[Symbol.iterator]()); Object.setPrototypeOf(Object($.all), HTMLAllCollection.prototype);
  // Only where programs that read the screen can be told something.
  if ($.announce()) for (const C of [Document, Element]) {
    const to = `Failed to execute 'ariaNotify' on '${C.name}': `;
    C.prototype.ariaNotify = { ariaNotify(announcement, options = undefined) {
      if (!arguments.length) throw new TypeError(to + '1 argument required, but only 0 present.'); const text = String(announcement);
      if (options !== undefined && options !== null && typeof options !== 'object' && typeof options !== 'function') throw new TypeError(to + "The provided value is not of type 'AriaNotificationOptions'.");
      const p = options?.priority, how = p === undefined ? 'normal' : String(p);
      if (how !== 'normal' && how !== 'high') throw new TypeError(to + `Failed to read the 'priority' property from 'AriaNotificationOptions': The provided value '${how}' is not a valid enum value of type AriaNotifyPriority.`);
      // A page that nobody is at says nothing.
      if ((C === Document ? this : this.ownerDocument).defaultView && text.trim()) $.announce(text, how === 'high');
    } }.ariaNotify;
  }
  hidden(Document.prototype, 'startViewTransition', { startViewTransition(callbackOptions = undefined) { return views('start')(callbackOptions); } }.startViewTransition);
  getters(Document.prototype, { activeViewTransition: () => views.used() ? views('active')() : null });
}

// ---- Drawings with depth ----

eventClass('WebGLContextEvent', Event, { statusMessage: '' });
const softGl = K => $.webgl()({ $, S, hidden, sealed, getters, constants, tagged, illegal, need, sizeOf, doc, WebGLContextEvent, K });
const webgl = onDemand(() => HAS_GL ? $.glKit()({ $, S, hidden, sealed, getters, constants, tagged, illegal, need, sizeOf, nodeOf, doc, WebGLContextEvent, soft: K => softGl(K).make }) : softGl(null), ['WebGLRenderingContext', ...('Object Buffer Framebuffer Program Renderbuffer Shader Texture UniformLocation ActiveInfo ShaderPrecisionFormat' + (HAS_GL ? ' Query Sampler Sync TransformFeedback VertexArrayObject' : '')).split(' ').map(n => 'WebGL' + n), ...HAS_GL ? ['WebGL2RenderingContext'] : []]);

// ---- Films and sound taken apart ----

const codecKit = () => {
  const no = (m, name) => { throw new DOMException(m, name); }, bytes = (v, what) => { const b = view(v); if (!b) throw new TypeError(`${what}: The provided value is not of type '([AllowShared] ArrayBuffer or [AllowShared] ArrayBufferView)'.`); return b; }, int = v => Math.trunc(+v) || 0;
  const must = (o, names, what) => { for (const k of names) if (!o || o[k] === undefined) throw new TypeError(`Failed to construct '${what}': Failed to read the '${k}' property from '${what}Init': Required member is undefined.`); };
  const chunk = name => {
    const C = { [name]: class { constructor(o) { need(arguments, 1); must(o, ['data', 'timestamp', 'type'], name); if (o.type !== 'key' && o.type !== 'delta') throw new TypeError(`Failed to construct '${name}': Failed to read the 'type' property from '${name}Init': The provided value '${o.type}' is not a valid enum value of type ${name}Type.`); hidden(this, S, { type: o.type, timestamp: int(o.timestamp), duration: o.duration === undefined || o.duration === null ? null : int(o.duration), data: bytes(o.data, `Failed to construct '${name}'`).slice() }); } } }[name];
    getters(C.prototype, { type() { return this[S].type; }, timestamp() { return this[S].timestamp; }, duration() { return this[S].duration; }, byteLength() { return this[S].data.length; } });
    C.prototype.copyTo = { copyTo(d) { need(arguments, 1); const b = bytes(d, `Failed to execute 'copyTo' on '${name}'`); if (b.length < this[S].data.length) throw new TypeError(`Failed to execute 'copyTo' on '${name}': destination is not large enough.`); b.set(this[S].data); } }.copyTo; tagged(C, name); return C;
  };
  const EncodedVideoChunk = chunk('EncodedVideoChunk'), EncodedAudioChunk = chunk('EncodedAudioChunk');

  const NUMBERS = { primaries: { bt709: 1, bt470bg: 5, smpte170m: 6, bt2020: 9, smpte432: 12 }, transfer: { bt709: 1, smpte170m: 6, linear: 8, 'iec61966-2-1': 13, pq: 16, hlg: 18 }, matrix: { rgb: 0, bt709: 1, bt470bg: 5, smpte170m: 6, 'bt2020-ncl': 9 } }, nameOf = (k, n) => Object.keys(NUMBERS[k]).find(x => NUMBERS[k][x] === n) || null;
  class VideoColorSpace { constructor(o = {}) { const v = {}; for (const k of ['primaries', 'transfer', 'matrix']) { const x = o && o[k]; if (x !== undefined && x !== null && !(x in NUMBERS[k])) throw new TypeError(`Failed to construct 'VideoColorSpace': The provided value '${x}' is not a valid enum value.`); v[k] = x ?? null; } v.fullRange = o && o.fullRange !== undefined && o.fullRange !== null ? !!o.fullRange : null; hidden(this, S, v); } toJSON() { const { fullRange, matrix, primaries, transfer } = this[S]; return { fullRange, matrix, primaries, transfer }; } }
  getters(VideoColorSpace.prototype, { primaries() { return this[S].primaries; }, transfer() { return this[S].transfer; }, matrix() { return this[S].matrix; }, fullRange() { return this[S].fullRange; } }); tagged(VideoColorSpace);

  // The planes of a picture: how much smaller they are, as powers of two, and bytes for each place.
  const Y = [0, 0, 1], PLANES = { I420: [Y, [1, 1, 1], [1, 1, 1]], I420A: [Y, [1, 1, 1], [1, 1, 1], Y], I422: [Y, [1, 0, 1], [1, 0, 1]], I444: [Y, Y, Y], NV12: [Y, [1, 1, 2]], RGBA: [[0, 0, 4]], RGBX: [[0, 0, 4]], BGRA: [[0, 0, 4]], BGRX: [[0, 0, 4]] };
  const half = (v, s) => v + (1 << s) - 1 >> s, planesOf = (format, w, h) => { let at = 0; return PLANES[format].map(([sx, sy, n]) => { const p = { at, sx, sy, n, row: half(w, sx) * n, rows: half(h, sy) }; at += p.row * p.rows; return p; }); }, sum = l => l.reduce((n, p) => n + p.row * p.rows, 0);
  const SRGB = { primaries: 'bt709', transfer: 'iec61966-2-1', matrix: 'rgb', fullRange: true }, rgba = s => {
    const { w, h, format, data } = s;
    if (/^(RGB|BGR)/.test(format)) { const out = new Uint8ClampedArray(data), swap = format[0] === 'B', solid = format[3] === 'X'; if (swap || solid) for (let i = 0; i < out.length; i += 4) { if (swap) [out[i], out[i + 2]] = [out[i + 2], out[i]]; if (solid) out[i + 3] = 255; } return out; }
    let flat = data; const [y, u, v, a] = planesOf(format, w, h); if (format === 'NV12') { flat = new Uint8Array(data.length); flat.set(data.subarray(0, u.at)); const n = u.row * u.rows / 2; for (let i = 0; i < n; i++) { flat[u.at + i] = data[u.at + 2 * i]; flat[u.at + n + i] = data[u.at + 2 * i + 1]; } } void y;
    const c = s.color, out = new Uint8ClampedArray($.colored(flat, w, h, u.sx, u.sy, NUMBERS.matrix[c.matrix] ?? 2, NUMBERS.transfer[c.transfer] ?? 2, !!c.fullRange)); if (a) for (let i = 0; i < w * h; i++) out[4 * i + 3] = data[a.at + i]; void v; return out;
  };
  const rectOf = (r, what) => { const [x, y, w, h] = ['x', 'y', 'width', 'height'].map(k => +r[k] || 0); if (x < 0 || y < 0 || w <= 0 || h <= 0) throw new TypeError(`${what}: visibleRect is not valid.`); return { x, y, w, h }; };
  class VideoFrame {
    constructor(source, o = undefined) {
      need(arguments, 1); const what = "Failed to construct 'VideoFrame'"; if (source === S) { hidden(this, S, o); return; }
      const time = d => o && o.timestamp !== undefined ? int(o.timestamp) : d, long = d => o && o.duration !== undefined ? int(o.duration) : d; let s;
      if (view(source)) {
        must(o, ['codedHeight', 'codedWidth', 'format', 'timestamp'], 'VideoFrame'); const { format, codedWidth: w, codedHeight: h } = o; if (!PLANES[format]) throw new TypeError(`${what}: The provided value '${format}' is not a valid enum value of type VideoPixelFormat.`); if (!(w > 0 && h > 0) || w > 16384 || h > 16384) throw new TypeError(`${what}: Invalid coded size.`);
        const b = bytes(source, what), all = planesOf(format, w, h), data = new Uint8Array(sum(all)); let from = 0;
        all.forEach((p, i) => { const l = o.layout && o.layout[i], stride = l ? l.stride : p.row; let at = l ? l.offset : from; if (stride < p.row || at + stride * (p.rows - 1) + p.row > b.length) throw new TypeError(`${what}: data is not large enough.`); for (let y = 0; y < p.rows; y++, at += stride) data.set(b.subarray(at, at + p.row), p.at + y * p.row); from += p.row * p.rows; });
        s = { format, data, w, h, color: { ...new VideoColorSpace(o.colorSpace || (/^(RGB|BGR)/.test(format) ? SRGB : { primaries: 'bt709', transfer: 'bt709', matrix: 'bt709', fullRange: false }))[S] }, time: time(0), long: long(null) }; s.vis = { x: 0, y: 0, w, h }; [s.dw, s.dh] = [w, h];
      } else if (source instanceof VideoFrame) { const f = live(source, what); s = { ...f, time: time(f.time), long: long(f.long) }; }
      else {
        const size = sizeOf(source); if (!size) no(`${what}: The image source is not usable.`, 'InvalidStateError'); if ((!o || o.timestamp === undefined) && !(source instanceof HTMLVideoElement)) throw new TypeError(`${what}: VideoFrames can't be constructed from ${source instanceof HTMLCanvasElement ? 'HTMLCanvasElement' : 'this source'}s without a timestamp.`);
        const [w, h] = size, c = doc.createElement('canvas'); c.width = w; c.height = h; const x = c.getContext('2d'); x.drawImage(source, 0, 0, w, h); const d = x.getImageData(0, 0, w, h).data; s = { format: o && o.alpha === 'discard' ? 'RGBX' : 'RGBA', data: new Uint8Array(d.buffer), w, h, vis: { x: 0, y: 0, w, h }, dw: w, dh: h, color: { ...SRGB }, time: time(source instanceof HTMLVideoElement ? Math.round(source.currentTime * 1e6) : 0), long: long(null) };
      }
      if (o && o.visibleRect) { s.vis = rectOf(o.visibleRect, what); if (s.vis.x + s.vis.w > s.w || s.vis.y + s.vis.h > s.h) throw new TypeError(`${what}: visibleRect is not valid.`); [s.dw, s.dh] = [s.vis.w, s.vis.h]; }
      if (o && o.displayWidth !== undefined && o.displayHeight !== undefined) [s.dw, s.dh] = [int(o.displayWidth), int(o.displayHeight)]; s.open = true; s.canvas = null; hidden(this, S, s);
    }
    get format() { return this[S].open ? this[S].format : null; } get codedWidth() { return this[S].open ? this[S].w : 0; } get codedHeight() { return this[S].open ? this[S].h : 0; }
    get codedRect() { const s = this[S]; return s.open ? new DOMRectReadOnly(0, 0, s.w, s.h) : null; } get visibleRect() { const { open, vis: v } = this[S]; return open ? new DOMRectReadOnly(v.x, v.y, v.w, v.h) : null; }
    get displayWidth() { return this[S].open ? this[S].dw : 0; } get displayHeight() { return this[S].open ? this[S].dh : 0; } get timestamp() { return this[S].time; } get duration() { return this[S].long; } get colorSpace() { return this[S].open ? new VideoColorSpace(this[S].color) : new VideoColorSpace(); } get rotation() { return 0; } get flip() { return false; }
    metadata() { live(this, "Failed to execute 'metadata' on 'VideoFrame'"); return {}; }
    allocationSize(o = {}) { return laidOut(this, o, "Failed to execute 'allocationSize' on 'VideoFrame'").size; }
    async copyTo(d, o = {}) { need(arguments, 1); const what = "Failed to execute 'copyTo' on 'VideoFrame'", { all, size, from, w, h } = laidOut(this, o, what), b = bytes(d, what); if (b.length < size) throw new TypeError(`${what}: destination is not large enough.`); void h; const data = from.data, own = planesOf(from.format, from.w, from.h); all.forEach((p, i) => { const q = own[i]; void w; for (let y = 0; y < p.rows; y++) { const at = q.at + ((p.y >> q.sy) + y) * q.row + (p.x >> q.sx) * q.n; b.set(data.subarray(at, at + p.row), p.offset + y * p.stride); } }); return all.map(({ offset, stride }) => ({ offset, stride })); }
    clone() { return new VideoFrame(S, { ...live(this, "Failed to execute 'clone' on 'VideoFrame'") }); }
    close() { const s = this[S]; s.open = false; s.data = s.canvas = null; }
  }
  const live = (f, what) => f[S].open ? f[S] : no(`${what}: VideoFrame is closed.`, 'InvalidStateError');
  const laidOut = (f, o, what) => {
    const s = live(f, what), format = o.format || s.format; let from = s; if (format !== s.format) { if (!/^(RGB|BGR)[AX]$/.test(format)) no(`${what}: This pixel format conversion is not supported.`, 'NotSupportedError'); const d = rgba(s); if (format[0] === 'B') for (let i = 0; i < d.length; i += 4) [d[i], d[i + 2]] = [d[i + 2], d[i]]; from = { format, data: new Uint8Array(d.buffer), w: s.w, h: s.h }; }
    const r = o.rect ? rectOf(o.rect, what) : s.vis; if (r.x + r.w > s.w || r.y + r.h > s.h) throw new TypeError(`${what}: rect exceeds the coded size.`); let at = 0, size = 0;
    const all = PLANES[format].map(([sx, sy, n], i) => { if ((r.x | r.y) & 1 && (sx || sy)) throw new TypeError(`${what}: rect is not sample-aligned.`); const row = half(r.w, sx) * n, rows = half(r.h, sy), l = o.layout && o.layout[i], p = { x: r.x, y: r.y, row, rows, offset: l ? l.offset : at, stride: l ? l.stride : row }; if (p.stride < row) throw new TypeError(`${what}: layout stride is too small.`); at += row * rows; size = Math.max(size, p.offset + p.stride * rows); return p; }); return { all, size, from, w: r.w, h: r.h };
  };
  tagged(VideoFrame);
  // A canvas with the picture, for all that can draw one.
  const canvasOf = f => {
    const s = live(f, "Failed to execute 'drawImage'"); if (s.canvas) return s.canvas; const make = (w, h) => { const c = doc.createElement('canvas'); c.width = w; c.height = h; $.canvas(c); return c; }, c = make(s.vis.w, s.vis.h); $.putPixels(c, rgba(s), s.w, -s.vis.x, -s.vis.y, [s.vis.x, s.vis.y, s.vis.x + s.vis.w, s.vis.y + s.vis.h]);
    if (s.dw === s.vis.w && s.dh === s.vis.h) return s.canvas = c; const d = make(s.dw, s.dh); $.drawImage(d, c, 0, 0, s.vis.w, s.vis.h, 0, 0, s.dw, s.dh); return s.canvas = d;
  };

  // Sound is kept as numbers from -1 to 1, each channel by itself.
  const SOUNDS = { u8: [1, (v, i) => (v.getUint8(i) - 128) / 128, (v, i, x) => v.setUint8(i, Math.min(255, Math.max(0, Math.round(x * 128 + 128))))], s16: [2, (v, i) => v.getInt16(i, true) / 32768, (v, i, x) => v.setInt16(i, Math.min(32767, Math.max(-32768, Math.round(x * 32768))), true)], s32: [4, (v, i) => v.getInt32(i, true) / 2147483648, (v, i, x) => v.setInt32(i, Math.min(2147483647, Math.max(-2147483648, Math.round(x * 2147483648))), true)], f32: [4, (v, i) => v.getFloat32(i, true), (v, i, x) => v.setFloat32(i, x, true)] };
  const soundOf = f => { const m = /^(u8|s16|s32|f32)(-planar)?$/.exec(f); return m && [...SOUNDS[m[1]], !!m[2]]; };
  class AudioData {
    constructor(o, k = undefined) {
      if (o === S) { hidden(this, S, k); return; } need(arguments, 1); const what = "Failed to construct 'AudioData'"; must(o, ['data', 'format', 'numberOfChannels', 'numberOfFrames', 'sampleRate', 'timestamp'], 'AudioData'); const f = soundOf(o.format); if (!f) throw new TypeError(`${what}: The provided value '${o.format}' is not a valid enum value of type AudioSampleFormat.`);
      const [size, read, , planar] = f, n = int(o.numberOfFrames), c = int(o.numberOfChannels), b = bytes(o.data, what); if (n <= 0) throw new TypeError(`${what}: numberOfFrames must be greater than 0.`); if (c <= 0) throw new TypeError(`${what}: numberOfChannels must be greater than 0.`); if (!(o.sampleRate > 0)) throw new TypeError(`${what}: sampleRate must be greater than 0.`); if (b.length < n * c * size) throw new TypeError(`${what}: data is too small.`);
      const v = new DataView(b.buffer, b.byteOffset, b.byteLength); hidden(this, S, { open: true, format: o.format, rate: +o.sampleRate, n, time: int(o.timestamp), all: Array.from({ length: c }, (_, k) => Float64Array.from({ length: n }, (_, i) => read(v, (planar ? k * n + i : i * c + k) * size))) });
    }
    get format() { return this[S].open ? this[S].format : null; } get sampleRate() { return this[S].open ? this[S].rate : 0; } get numberOfFrames() { return this[S].open ? this[S].n : 0; } get numberOfChannels() { return this[S].open ? this[S].all.length : 0; } get duration() { const s = this[S]; return s.open ? Math.trunc(s.n * 1e6 / s.rate) : 0; } get timestamp() { return this[S].time; }
    #part(o, what) { const s = this[S]; if (!s.open) no(`${what}: AudioData is closed.`, 'InvalidStateError'); if (!o || o.planeIndex === undefined) throw new TypeError(`${what}: Failed to read the 'planeIndex' property from 'AudioDataCopyToOptions': Required member is undefined.`); const f = soundOf(o.format || s.format), [size, , , planar] = f, from = int(o.frameOffset), count = o.frameCount === undefined ? s.n - from : int(o.frameCount), i = int(o.planeIndex); if (i >= (planar ? s.all.length : 1)) throw new RangeError(`${what}: Invalid planeIndex.`); if (from >= s.n) throw new RangeError(`${what}: Frame offset exceeds audio data frames (${s.n}).`); if (count > s.n - from) throw new RangeError(`${what}: Frame count exceeds audio data frames (${s.n}).`); return { f, from, count, i, planes: planar ? [s.all[i]] : s.all, size: count * size * (planar ? 1 : s.all.length) }; }
    allocationSize(o) { need(arguments, 1); return this.#part(o, "Failed to execute 'allocationSize' on 'AudioData'").size; }
    copyTo(d, o) { need(arguments, 2); const what = "Failed to execute 'copyTo' on 'AudioData'", b = bytes(d, what), { f: [size, , write], from, count, planes, size: all } = this.#part(o, what); if (b.length < all) throw new RangeError(`${what}: Destination size is too small.`); const v = new DataView(b.buffer, b.byteOffset, b.byteLength), c = planes.length; for (let k = 0; k < c; k++) for (let i = 0; i < count; i++) write(v, (i * c + k) * size, planes[k][from + i]); }
    clone() { if (!this[S].open) no("Failed to execute 'clone' on 'AudioData': AudioData is closed.", 'InvalidStateError'); return new AudioData(S, { ...this[S] }); }
    close() { this[S].open = false; this[S].all = null; }
  }
  tagged(AudioData);

  const DECODERS = new Map(), own = (o, names) => { const r = {}; for (const k of names) if (o[k] !== undefined) r[k] = o[k]; return r; };
  // How to open a decoder for this, or nothing.
  const setupOf = (kind, c, what) => {
    if (!c || c.codec === undefined) throw new TypeError(`${what}: Failed to read the 'codec' property from '${kind}DecoderConfig': Required member is undefined.`); if (kind === 'Audio') for (const k of ['numberOfChannels', 'sampleRate']) if (c[k] === undefined) throw new TypeError(`${what}: Failed to read the '${k}' property from 'AudioDecoderConfig': Required member is undefined.`);
    const codec = String(c.codec), d = c.description === undefined ? null : bytes(c.description, what); if (!codec.trim()) throw new TypeError(`${what}: Invalid codec; codec is required.`); const name = codec.split('.')[0], plays = t => $.canPlay(t) === 'probably';
    if (kind === 'Video') { if (c.codedWidth === 0 || c.codedHeight === 0) throw new TypeError(`${what}: Invalid codedSize.`); return codec === 'vp8' || /^(avc1|avc3|vp09|av01)\.\S+$/.test(codec) && plays(`video/mp4; codecs="${codec}"`) ? [name, name === 'av01' && d ? d.subarray(4) : d, int(c.codedWidth), int(c.codedHeight)] : null; }
    if (!(c.sampleRate > 0)) throw new TypeError(`${what}: Invalid sampleRate; sampleRate must be greater than 0.`); if (!(c.numberOfChannels > 0)) throw new TypeError(`${what}: Invalid numberOfChannels.`); if (c.numberOfChannels > 2) return null;
    const aac = name === 'mp4a'; if (!(aac ? d && plays(`audio/mp4; codecs="${codec}"`) : name === codec && /^(opus|mp3|flac|vorbis)$/.test(codec)) || /^(flac|vorbis)$/.test(name) && !d) return null; return [name, name === 'flac' ? d.subarray(8) : d, int(c.sampleRate), int(c.numberOfChannels)];
  };
  // Colours as the name of the codec has them, for films that do not say: primaries, transfer, matrix and range.
  const colorsOf = codec => { const p = codec.split('.'), at = { vp09: 5, av01: 6 }[p[0]]; return at ? [0, 1, 2, 3].map(i => p[at + i] === undefined ? +(i < 3) : +p[at + i]) : [2, 2, 2, 0]; };
  const decoder = (kind, Chunk) => {
    const name = kind + 'Decoder', config = kind === 'Video' ? ['codec', 'codedWidth', 'codedHeight', 'displayAspectWidth', 'displayAspectHeight', 'colorSpace', 'hardwareAcceleration', 'optimizeForLatency', 'description'] : ['codec', 'sampleRate', 'numberOfChannels', 'description'];
    const fresh = (s, why = new DOMException('Aborted due to reset()', 'AbortError')) => { if (s.id) { $.closeDecoder(s.id); DECODERS.delete(s.id); } s.id = 0; s.waiting = 0; s.held = []; s.times = new Map(); s.needsKey = true; for (const f of s.flushes.values()) f.no(why); s.flushes = new Map(); };
    const end = (s, e) => { if (s.state === 'closed') return; fresh(s, e); s.state = 'closed'; if (e) try { s.error.call(undefined, e); } catch (x) { report(x); } };
    const C = { [name]: class extends EventTarget {
      constructor(o) { super(); need(arguments, 1); for (const k of ['error', 'output']) if (!o || typeof o[k] !== 'function') throw new TypeError(`Failed to construct '${name}': Failed to read the '${k}' property from '${name}Init': ${!o || o[k] === undefined ? 'Required member is undefined' : 'The given value is not a function'}.`); hidden(this, S, { me: this, output: o.output, error: o.error, state: 'unconfigured', id: 0, waiting: 0, held: [], times: new Map(), flushes: new Map(), count: 0, needsKey: true }); }
      get state() { return this[S].state; } get decodeQueueSize() { return this[S].waiting; }
      configure(c) {
        need(arguments, 1); const s = this[S], what = `Failed to execute 'configure' on '${name}'`, setup = setupOf(kind, c, what); if (s.state === 'closed') no(`${what}: Cannot call 'configure' on a closed codec.`, 'InvalidStateError'); fresh(s); s.state = 'configured'; s.config = { ...c };
        // Films that show pictures in another order need some patience.
        s.patience = /^avc[13]\.(?!42)/.test(c.codec) && !c.optimizeForLatency ? 4 : 0; const id = setup ? $.newDecoder(setup[0], setup[1] || new Uint8Array(0), setup[2], setup[3]) : 0; if (!id) { $.task(() => end(s, new DOMException('Unsupported configuration. Check isConfigSupported() prior to calling configure().', 'NotSupportedError'))); return; } s.id = id; DECODERS.set(id, s);
      }
      decode(c) { need(arguments, 1); const s = this[S], what = `Failed to execute 'decode' on '${name}'`; if (!(c instanceof Chunk)) throw new TypeError(`${what}: parameter 1 is not of type '${Chunk.name}'.`); if (s.state !== 'configured') no(`${what}: Cannot call 'decode' on ${s.state === 'closed' ? 'a closed' : 'an unconfigured'} codec.`, 'InvalidStateError'); const { type, timestamp, duration, data } = c[S]; if (s.needsKey && type !== 'key') no(`${what}: A key frame is required after configure() or flush().${/^avc/.test(s.config.codec) ? ' If you\'re using AVC formatted H.264 you must fill out the description field in the VideoDecoderConfig.' : ''}`, 'DataError'); s.needsKey = false; if (!s.id) return; s.waiting++; s.times.set(timestamp, duration); $.decoderData(s.id, timestamp, data); }
      flush() { const s = this[S]; if (s.state !== 'configured') return Promise.reject(new DOMException(`Failed to execute 'flush' on '${name}': Cannot call 'flush' on ${s.state === 'closed' ? 'a closed' : 'an unconfigured'} codec.`, 'InvalidStateError')); s.needsKey = true; const n = ++s.count, p = promise(); s.flushes.set(n, p); if (s.id) $.decoderFlush(s.id, n); return p.promise; }
      reset() { const s = this[S]; if (s.state === 'closed') no(`Failed to execute 'reset' on '${name}': Cannot call 'reset' on a closed codec.`, 'InvalidStateError'); fresh(s); s.state = 'unconfigured'; }
      close() { const s = this[S]; if (s.state === 'closed') no(`Failed to execute 'close' on '${name}': Cannot call 'close' on a closed codec.`, 'InvalidStateError'); end(s); }
      static async isConfigSupported(c) { need(arguments, 1); const setup = setupOf(kind, c, `Failed to execute 'isConfigSupported' on '${name}'`); return { supported: !!setup, config: { ...own(c, config), ...kind === 'Video' ? { hardwareAcceleration: c.hardwareAcceleration ?? 'no-preference', rotation: c.rotation ?? 0, flip: !!c.flip } : {} } }; }
    } }[name];
    C[S] = { end }; handlers(C.prototype, 'dequeue'); tagged(C, name); return C;
  };
  const VideoDecoder = decoder('Video', EncodedVideoChunk), AudioDecoder = decoder('Audio', EncodedAudioChunk);
  // The other way round. VP9 and Opus are made here, H.264 and AV1 by the graphics card if it can.
  const cardFor = c => { const m = /^(avc[13]|av01)\./.exec(c.codec); return m && c.hardwareAcceleration !== 'prefer-software' && $.canPlay(`video/mp4; codecs="${c.codec}"`) === 'probably' && !(c.width % 2 || c.height % 2) && $.canEncode(m[1].replace('avc3', 'avc1')) ? m[1].replace('avc3', 'avc1') : undefined; };
  // Marks instead of lengths, and the settings before a key.
  const marked = (data, setup) => { const b = new Uint8Array(data), v = new DataView(data), out = [], put = part => { out.push(0, 0, 0, 1); for (const x of part) out.push(x); }; if (setup) { const d = new Uint8Array(setup), w = new DataView(setup); let at = 5; for (const mask of [31, 255]) { let n = d[at++] & mask; while (n--) { const long = w.getUint16(at); put(d.subarray(at + 2, at + 2 + long)); at += 2 + long; } } } for (let i = 0; i + 4 <= b.length;) { const n = v.getUint32(i); put(b.subarray(i + 4, i + 4 + n)); i += 4 + n; } return new Uint8Array(out).buffer; };
  const makes = (kind, c, what) => {
    const need_ = k => { if (!c || c[k] === undefined) throw new TypeError(`${what}: Failed to read the '${k}' property from '${kind}EncoderConfig': Required member is undefined.`); }; for (const k of kind === 'Video' ? ['codec', 'height', 'width'] : ['codec', 'numberOfChannels', 'sampleRate']) need_(k); const codec = String(c.codec); if (!codec.trim()) throw new TypeError(`${what}: Invalid codec; codec is required.`);
    if (kind === 'Video') { const w = int(c.width), h = int(c.height); if (w <= 0 || h <= 0) throw new TypeError(`${what}: Invalid width or height.`); if (c.bitrate !== undefined && !(c.bitrate > 0)) throw new TypeError(`${what}: Invalid bitrate.`); return (/^vp09\.00\.\d\d\.08(\.|$)/.test(codec) && $.canPlay(`video/mp4; codecs="${codec}"`) === 'probably' || !!cardFor(c)) && w * h <= 4096 * 2304 && c.alpha !== 'keep' && c.scalabilityMode === undefined; }
    if (!(c.sampleRate > 0)) throw new TypeError(`${what}: Invalid sample rate.`); if (!(c.numberOfChannels > 0)) throw new TypeError(`${what}: Invalid channel number.`); return codec === 'opus' && c.numberOfChannels <= 2 && c.sampleRate >= 8000 && c.sampleRate <= 384000 && (c.bitrate === undefined || c.bitrate >= 6000 && c.bitrate <= 510000);
  };
  // For Ogg, WebM and decoders.
  const opusHead = (channels, delay, rate) => { const b = new Uint8Array(19), v = new DataView(b.buffer); b.set([...'OpusHead'].map(c => c.charCodeAt(0))); b[8] = 1; b[9] = channels; v.setUint16(10, delay, true); v.setUint32(12, rate, true); return b; };
  const planesFrom = f => {
    const { w, h, vis, dw, dh, format, color } = f[S], whole = vis.x === 0 && vis.y === 0 && vis.w === w && vis.h === h; return (tw, th) => { if (format === 'I420' && whole && w === tw && h === th && /^(smpte170m|bt470bg)$/.test(color.matrix) && !color.fullRange) return [f[S].data, true]; if (whole && w === tw && h === th && dw === w && dh === h) return [rgba(f[S]), false]; const c = doc.createElement('canvas'); c.width = tw; c.height = th; const x = c.getContext('2d'); x.drawImage(f, 0, 0, tw, th); return [x.getImageData(0, 0, tw, th).data, false]; };
  };
  const encoder = kind => {
    const name = kind + 'Encoder', isVideo = kind === 'Video', Data = isVideo ? VideoFrame : AudioData, Chunk = isVideo ? EncodedVideoChunk : EncodedAudioChunk, defaults = isVideo ? { alpha: 'discard', bitrateMode: 'variable', contentHint: '', hardwareAcceleration: 'no-preference', latencyMode: 'quality' } : { bitrateMode: 'variable' }, names = isVideo ? ['alpha', 'bitrate', 'bitrateMode', 'codec', 'contentHint', 'displayHeight', 'displayWidth', 'framerate', 'hardwareAcceleration', 'height', 'latencyMode', 'scalabilityMode', 'width'] : ['bitrate', 'bitrateMode', 'codec', 'numberOfChannels', 'sampleRate'];
    const fresh = (s, why = new DOMException('Aborted due to reset()', 'AbortError')) => { if (s.id) { $.closeDecoder(s.id); DECODERS.delete(s.id); } s.id = 0; s.waiting = 0; s.times = new Map(); s.told = false; for (const f of s.flushes.values()) f.no(why); s.flushes = new Map(); };
    const end = (s, e) => { if (s.state === 'closed') return; fresh(s, e); s.state = 'closed'; if (e) try { s.error.call(undefined, e); } catch (x) { report(x); } };
    const about = s => { const c = s.config; return isVideo ? { codec: c.codec, codedHeight: c.height, codedWidth: c.width, colorSpace: { fullRange: false, matrix: 'smpte170m', primaries: 'bt709', transfer: 'iec61966-2-1' }, ...c.displayWidth && c.displayHeight ? { displayAspectHeight: c.displayHeight, displayAspectWidth: c.displayWidth } : {}, flip: false, hardwareAcceleration: 'no-preference', rotation: 0 } : { codec: 'opus', description: opusHead(c.numberOfChannels, s.delay, c.sampleRate).buffer, numberOfChannels: c.numberOfChannels, sampleRate: c.sampleRate }; };
    const C = { [name]: class extends EventTarget {
      constructor(o) { super(); need(arguments, 1); for (const k of ['error', 'output']) if (!o || typeof o[k] !== 'function') throw new TypeError(`Failed to construct '${name}': Failed to read the '${k}' property from '${name}Init': ${!o || o[k] === undefined ? 'Required member is undefined' : 'The given value is not a function'}.`); hidden(this, S, { me: this, output: o.output, error: o.error, state: 'unconfigured', id: 0, waiting: 0, times: new Map(), flushes: new Map(), count: 0, told: false, takes }); }
      get state() { return this[S].state; } get encodeQueueSize() { return this[S].waiting; }
      configure(c) {
        need(arguments, 1); const s = this[S], what = `Failed to execute 'configure' on '${name}'`, ok = makes(kind, c, what); if (s.state === 'closed') no(`${what}: Cannot call 'configure' on a closed codec.`, 'InvalidStateError'); const old = s.id; s.state = 'configured'; s.config = { ...c }; if (old) { $.closeDecoder(old); DECODERS.delete(old); } fresh(s);
        const made = ok && (isVideo ? $.newEncoder(true, +c.bitrate || c.width * c.height * 2.5, +c.framerate || 30, +(c.latencyMode === 'realtime'), cardFor(c), c.width, c.height) : $.newEncoder(false, +c.bitrate || 64000 * c.numberOfChannels, c.sampleRate, c.numberOfChannels)); if (!made) { $.task(() => end(s, new DOMException('Unsupported configuration. Check isConfigSupported() prior to calling configure().', 'NotSupportedError'))); return; } [s.id, s.delay] = made; DECODERS.set(s.id, s);
      }
      encode(d, o = undefined) {
        need(arguments, 1); const s = this[S], what = `Failed to execute 'encode' on '${name}'`; if (!(d instanceof Data)) throw new TypeError(`${what}: parameter 1 is not of type '${Data.name}'.`); if (s.state !== 'configured') no(`${what}: Cannot call 'encode' on ${s.state === 'closed' ? 'a closed' : 'an unconfigured'} codec.`, 'InvalidStateError'); if (!d[S].open) throw new TypeError(`${what}: Cannot encode closed ${isVideo ? 'frame' : 'data'}.`); if (!s.id) return; s.waiting++;
        if (isVideo) { const { width: w, height: h } = s.config, [b, isPlanes] = planesFrom(d)(w, h); s.times.set(d.timestamp, d.duration); $.encoderData(s.id, d.timestamp, b, w, h, !!(o && o.keyFrame), isPlanes); return; }
        const { all, n } = d[S], f = new Float32Array(2 * n), l = all[0], r = all[1] || l, one = s.config.numberOfChannels === 1 && all[1]; for (let i = 0; i < n; i++) { f[2 * i] = one ? (l[i] + r[i]) / 2 : l[i]; f[2 * i + 1] = r[i]; } $.encoderData(s.id, d.timestamp, f);
      }
      flush() { const s = this[S]; if (s.state !== 'configured') return Promise.reject(new DOMException(`Failed to execute 'flush' on '${name}': Cannot call 'flush' on ${s.state === 'closed' ? 'a closed' : 'an unconfigured'} codec.`, 'InvalidStateError')); const n = ++s.count, p = promise(); s.flushes.set(n, p); if (s.id) $.decoderFlush(s.id, n); return p.promise; }
      reset() { const s = this[S]; if (s.state === 'closed') no(`Failed to execute 'reset' on '${name}': Cannot call 'reset' on a closed codec.`, 'InvalidStateError'); fresh(s); s.state = 'unconfigured'; }
      close() { const s = this[S]; if (s.state === 'closed') no(`Failed to execute 'close' on '${name}': Cannot call 'close' on a closed codec.`, 'InvalidStateError'); end(s); }
      static async isConfigSupported(c) { need(arguments, 1); const supported = makes(kind, c, `Failed to execute 'isConfigSupported' on '${name}'`), all = { ...defaults, ...own(c, names) }, config = {}; for (const k of names) if (all[k] !== undefined) config[k] = all[k]; return { config, supported }; }
    } }[name];
    const takes = (s, kind, a) => {
      if (kind === 'broken') return end(s, new DOMException('Encoding error.', 'EncodingError')); if (kind === 'flushed') { const f = s.flushes.get(a); s.flushes.delete(a); if (f) f.ok(); return; }
      if (s.waiting) { s.waiting--; dispatch(s.me, trust(new Event('dequeue')), true); } for (let i = 0; i < a.length && DECODERS.has(s.id); i += 4) { const [time, key, plain, setup] = [a[i], a[i + 1], a[i + 2], a[i + 3]], byMarks = isVideo && /^avc/.test(s.config.codec) && s.config.avc && s.config.avc.format === 'annexb'; if (setup) s.setup = setup; const data = byMarks ? marked(plain, key ? s.setup : null) : plain, more = s.told ? {} : { decoderConfig: { ...about(s), ...setup && !byMarks ? { description: setup } : {} } }; s.told = true; const long = isVideo ? s.times.get(time) ?? undefined : 20000; s.times.delete(time); try { s.output.call(undefined, new Chunk({ type: key ? 'key' : 'delta', timestamp: time, duration: long, data }), more); } catch (e) { report(e); } }
    };
    handlers(C.prototype, 'dequeue'); tagged(C, name); return C;
  };
  const VideoEncoder = encoder('Video'), AudioEncoder = encoder('Audio');
  $.decoded = (id, kind, time, data, a, b, sx, sy, matrix, transfer, full) => {
    const s = DECODERS.get(id); if (!s) return; if (s.takes) return void s.takes(s, kind, time); const give = o => { try { s.output.call(undefined, o); } catch (e) { report(e); } }, some = n => { while (s.held.length > n) { s.held.sort((x, y) => x[S].time - y[S].time); give(s.held.shift()); } };
    if (kind === 'broken') return VideoDecoder[S].end(s, new DOMException('Decoding error.', 'EncodingError')); if (kind === 'flushed') { some(0); const f = s.flushes.get(time); s.flushes.delete(time); if (f) f.ok(); return; }
    s.waiting--; dispatch(s.me, trust(new Event('dequeue')), true); if (kind === 'nothing' || !DECODERS.has(id)) return; const long = s.times.get(time) ?? null; s.times.delete(time);
    if (kind === 'sound') { const f = new Float32Array(data), n = f.length / 2, c = Math.min(2, s.config.numberOfChannels); if (n) give(new AudioData(S, { open: true, format: 'f32', rate: a, n, time, all: Array.from({ length: c }, (_, k) => Float64Array.from({ length: n }, (_, i) => f[2 * i + k])) })); return; }
    const c = s.config, w = a, h = b, given = c.colorSpace || {}, usual = colorsOf(c.codec), pick = (k, n, i) => given[k] || nameOf(k, n) || nameOf(k, usual[i]), ratio = c.displayAspectWidth && c.displayAspectHeight ? c.displayAspectWidth / c.displayAspectHeight : 0;
    s.held.push(new VideoFrame(S, { open: true, canvas: null, format: sx ? sy ? 'I420' : 'I422' : 'I444', data: new Uint8Array(data), w, h, vis: { x: 0, y: 0, w, h }, dw: ratio ? Math.round(h * ratio) : w, dh: h, time, long, color: { primaries: pick('primaries', 2, 0), transfer: pick('transfer', transfer, 1), matrix: pick('matrix', matrix, 2), fullRange: given.fullRange ?? (full || !!usual[3]) } })); some(s.patience);
  };
  return { EncodedVideoChunk, EncodedAudioChunk, VideoColorSpace, VideoFrame, AudioData, VideoDecoder, AudioDecoder, VideoEncoder, AudioEncoder, canvasOf, opusHead, coders: DECODERS };
};
const codecs = onDemand(codecKit, ['EncodedVideoChunk', 'EncodedAudioChunk', 'VideoColorSpace', 'VideoFrame', 'AudioData', ...$.secure ? ['VideoDecoder', 'AudioDecoder', 'VideoEncoder', 'AudioEncoder'] : []]);

// ---- Files of a site ----

const fileKit = () => {
  // Entries know the number of their folder; the outermost one is 0. The contents lie apart.
  const wait = q => new Promise((ok, no) => { q.onsuccess = () => ok(q.result); q.onerror = () => no(q.error); }), no = (m, name) => { throw new DOMException(m, name); };
  let base = null; const opened = () => base || (base = new Promise((ok, bad) => {
    const q = indexedDB.open('\0files', 1); q.onerror = () => { base = null; bad(q.error); }; q.onsuccess = () => ok(q.result);
    q.onupgradeneeded = () => { const e = q.result.createObjectStore('entries', { autoIncrement: true }); e.createIndex('in', 'p'); e.createIndex('name', ['p', 'n'], { unique: true }); q.result.createObjectStore('bodies'); };
  }));
  const change = async (mode, f) => { const t = (await opened()).transaction(['entries', 'bodies'], mode), over = new Promise((ok, bad) => { t.oncomplete = ok; t.onabort = () => bad(t.error || new DOMException('The operation was aborted.', 'AbortError')); }); quiet(over); let x; try { x = await f(t.objectStore('entries'), t.objectStore('bodies')); } catch (e) { try { t.abort(); } catch {} throw e; } if (mode === 'readwrite') await over; return x; };
  const GONE = 'A requested file or directory could not be found at the time an operation was processed.', OTHER = 'The path supplied exists, but was not an entry of requested type.', BUSY = 'Access Handles cannot be created if there is another open Access Handle or Writable stream associated with the same file.';
  const there = async (entries, h) => h[S].id === 0 ? { k: 'directory' } : await wait(entries.get(h[S].id)) || no(GONE, 'NotFoundError');
  const nameOf = (n, to) => { n = String(n); if (!n || n === '.' || n === '..' || /[/\\]/.test(n)) throw new TypeError(`${to}: Name is not allowed.`); return n; };
  const drop = async (entries, bodies, id) => { for (const k of await wait(entries.index('in').getAllKeys(id))) await drop(entries, bodies, k); if (!$.fileLock(id, true)) no('An attempt was made to modify an object where modifications are not allowed.', 'NoModificationAllowedError'); $.fileUnlock(id, true); entries.delete(id); bodies.delete(id); };
  const remove = async (id, recursive) => change('readwrite', async (entries, bodies) => { if (id === 0) { for (const k of await wait(entries.index('in').getAllKeys(0))) await drop(entries, bodies, k); return; } if (!recursive && await wait(entries.index('in').count(id))) no('The object can not be modified in this way.', 'InvalidModificationError'); await drop(entries, bodies, id); });
  const KINDS = { txt: 'text/plain', html: 'text/html', htm: 'text/html', css: 'text/css', js: 'text/javascript', mjs: 'text/javascript', json: 'application/json', xml: 'text/xml', csv: 'text/csv', png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', svg: 'image/svg+xml', pdf: 'application/pdf', zip: 'application/zip', mp3: 'audio/mpeg', mp4: 'video/mp4', webm: 'video/webm', wasm: 'application/wasm' };

  class FileSystemHandle {
    constructor(k = undefined, v) { if (k !== S) illegal(); hidden(this, S, v); }
    get kind() { return this[S].kind; } get name() { return this[S].name; }
    async isSameEntry(o) { need(arguments, 1); if (!(o instanceof FileSystemHandle)) throw new TypeError("Failed to execute 'isSameEntry' on 'FileSystemHandle': parameter 1 is not of type 'FileSystemHandle'."); return this[S].id === o[S].id; }
    async queryPermission() { return 'granted'; } async requestPermission() { return 'granted'; }
    async remove(o = {}) { await change('readonly', entries => there(entries, this)); await remove(this[S].id, !!(o && o.recursive)); }
  }
  const handleOf = (id, e) => new (e.k === 'file' ? FileSystemFileHandle : FileSystemDirectoryHandle)(S, { id, kind: e.k, name: e.n });
  const dataOf = h => change('readonly', async (entries, bodies) => { const e = await there(entries, h), b = await wait(bodies.get(h[S].id)); return [e, new Uint8Array(b || 0)]; });
  // New contents of a file; its time is that of the writing.
  const keep = (id, data) => { data = data.slice(); return change('readwrite', async (entries, bodies) => { const e = await wait(entries.get(id)); if (!e) no(GONE, 'NotFoundError'); e.t = Date.now(); entries.put(e, id); bodies.put(data.buffer, id); }); };
  // Bytes that grow without being copied each time.
  class Room {
    constructor(b) { this.all = b.slice(); this.size = b.length; }
    get data() { return this.all.subarray(0, this.size); }
    cut(n) { if (n > this.all.length) { const b = new Uint8Array(Math.max(n, this.all.length * 2)); b.set(this.data); this.all = b; } else if (n < this.size) this.all.fill(0, n, this.size); this.size = n; }
    put(b, at) { if (at + b.length > this.size) this.cut(at + b.length); this.all.set(b, at); }
  }

  class FileSystemFileHandle extends FileSystemHandle {
    async move(to, name = undefined) {
      need(arguments, 1); const what = "Failed to execute 'move' on 'FileSystemFileHandle'", isFolder = to instanceof FileSystemDirectoryHandle; if (!isFolder) name = to; if (name !== undefined) name = nameOf(name, what); const s = this[S];
      if (!$.fileLock(s.id, true)) no(BUSY, 'NoModificationAllowedError');
      try { await change('readwrite', async (entries, bodies) => { const e = await there(entries, this); if (isFolder) { await there(entries, to); e.p = to[S].id; } e.n = name === undefined ? e.n : name; const old = await wait(entries.index('name').getKey([e.p, e.n])); if (old !== undefined && old !== s.id) { if ((await wait(entries.get(old))).k !== 'file') no(OTHER, 'TypeMismatchError'); await drop(entries, bodies, old); } await wait(entries.put(e, s.id)); s.name = e.n; }); } finally { $.fileUnlock(s.id, true); }
    }
    async getFile() { await LEAVING.get(this[S].id); const [e, b] = await dataOf(this); return new File([b], e.n, { lastModified: e.t, type: KINDS[(/\.([^.]+)$/.exec(e.n) || [])[1]?.toLowerCase()] || '' }); }
    async createWritable(o = {}) {
      const { id } = this[S], alone = !!o && o.mode === 'exclusive'; const [, b] = await dataOf(this); if (!$.fileLock(id, alone)) no(BUSY, 'NoModificationAllowedError');
      const s = { room: new Room(o && o.keepExistingData ? b : new Uint8Array(0)), at: 0 }, free = () => { if (s.room) { s.room = null; $.fileUnlock(id, alone); } }, number = (v, what) => { if (v === undefined || v === null) no(`Invalid params passed. ${what}`, 'SyntaxError'); return Math.max(0, Math.trunc(+v)); };
      const write = async c => {
        const raw = typeof c === 'string' || c instanceof Blob || view(c); if (!raw) { if (!c || typeof c !== 'object') throw new TypeError("Failed to execute 'write' on 'UnderlyingSinkBase': The provided value is not of type '(ArrayBuffer or ArrayBufferView or Blob or USVString or WriteParams)'."); if (c.type === 'seek') { s.at = number(c.position, 'seek requires a position argument'); return; } if (c.type === 'truncate') { const n = number(c.size, 'truncate requires a size argument'); s.room.cut(n); s.at = Math.min(s.at, n); return; } if (c.type !== 'write') throw new TypeError(`Failed to execute 'write' on 'UnderlyingSinkBase': Failed to read the 'type' property from 'WriteParams': The provided value '${c.type}' is not a valid enum value of type WriteCommandType.`); if (c.data === undefined || c.data === null) no('Invalid params passed. write requires a data argument', 'SyntaxError'); if (c.position !== undefined && c.position !== null) s.at = number(c.position); c = c.data; }
        const b = c instanceof Blob ? new Uint8Array(await c.arrayBuffer()) : view(c) || new TextEncoder().encode(String(c)); s.room.put(b, s.at); s.at += b.length;
      };
      // After an error nobody closes it.
      return new FileSystemWritableFileStream(S, { async write(c) { try { await write(c); } catch (e) { free(); throw e; } }, async close() { try { await keep(id, s.room.data); } finally { free(); } }, abort() { free(); } }, alone ? 'exclusive' : 'siloed');
    }
  }
  class FileSystemWritableFileStream extends WritableStream {
    constructor(k = undefined, sink, mode) { if (k !== S) illegal(); super(sink); hidden(this, S, mode); }
    get mode() { return this[S]; }
    async write(data) { need(arguments, 1); const w = this.getWriter(); try { await w.write(data); } finally { w.releaseLock(); } }
    async seek(position) { need(arguments, 1); return this.write({ type: 'seek', position }); }
    async truncate(size) { need(arguments, 1); return this.write({ type: 'truncate', size }); }
  }
  class FileSystemDirectoryHandle extends FileSystemHandle {
    async #get(name, o, kind, to) {
      name = nameOf(name, `Failed to execute '${to}' on 'FileSystemDirectoryHandle'`); const p = this[S].id, create = !!(o && o.create);
      return change(create ? 'readwrite' : 'readonly', async (entries, bodies) => { await there(entries, this); const id = await wait(entries.index('name').getKey([p, name])); if (id !== undefined) { const e = await wait(entries.get(id)); if (e.k !== kind) no(OTHER, 'TypeMismatchError'); return handleOf(id, e); } if (!create) no(GONE, 'NotFoundError'); const e = { p, n: name, k: kind, t: Date.now() }, n = await wait(entries.add(e)); if (kind === 'file') bodies.put(new ArrayBuffer(0), n); return handleOf(n, e); });
    }
    async getFileHandle(name, o = undefined) { need(arguments, 1); return this.#get(name, o, 'file', 'getFileHandle'); }
    async getDirectoryHandle(name, o = undefined) { need(arguments, 1); return this.#get(name, o, 'directory', 'getDirectoryHandle'); }
    async removeEntry(name, o = undefined) { need(arguments, 1); name = nameOf(name, "Failed to execute 'removeEntry' on 'FileSystemDirectoryHandle'"); const id = await change('readonly', async entries => { await there(entries, this); return wait(entries.index('name').getKey([this[S].id, name])); }); if (id === undefined) no(GONE, 'NotFoundError'); await remove(id, !!(o && o.recursive)); }
    async resolve(h) { need(arguments, 1); if (!(h instanceof FileSystemHandle)) throw new TypeError("Failed to execute 'resolve' on 'FileSystemDirectoryHandle': parameter 1 is not of type 'FileSystemHandle'."); return change('readonly', async entries => { const way = []; for (let id = h[S].id; id !== this[S].id;) { const e = id && await wait(entries.get(id)); if (!e) return null; way.unshift(e.n); id = e.p; } return way; }); }
    entries() { return walk(this, h => [h.name, h]); } keys() { return walk(this, h => h.name); } values() { return walk(this, h => h); }
  }
  const walk = (dir, f) => { let all = null, i = 0; const it = Object.create(WALK); hidden(it, S, async () => { all ||= await change('readonly', async entries => { await there(entries, dir); const index = entries.index('in'), id = dir[S].id, [k, v] = await Promise.all([wait(index.getAllKeys(id)), wait(index.getAll(id))]); return k.map((k, i) => handleOf(k, v[i])).sort((a, b) => a.name < b.name ? -1 : 1); }); return i < all.length ? { value: f(all[i++]), done: false } : { value: undefined, done: true }; }); return it; };
  const WALK = Object.create(Object.getPrototypeOf(Object.getPrototypeOf((async function* () {}).prototype)), { next: { value: function next() { return this[S](); }, writable: true, enumerable: true, configurable: true } }); hidden(WALK, Symbol.toStringTag, 'FileSystemDirectoryHandle AsyncIterator');
  hidden(FileSystemDirectoryHandle.prototype, Symbol.asyncIterator, FileSystemDirectoryHandle.prototype.entries);

  const own = {}; if ($.worker && !$.worker[3] && !$.worker[4]) {
    // Everything happens at once in memory, and is written when it is flushed.
    class FileSystemSyncAccessHandle {
      constructor(k = undefined, v) { if (k !== S) illegal(); hidden(this, S, v); }
      #open(to) { const s = this[S]; if (!s.open) no(`Failed to execute '${to}' on 'FileSystemSyncAccessHandle': The access handle was already closed.`, 'InvalidStateError'); return s; }
      read(b, o = undefined) { need(arguments, 1); const s = this.#open('read'), to = view(b), at = o && o.at !== undefined ? +o.at : s.at, part = s.room.data.subarray(at, at + to.length); to.set(part); s.at = at + part.length; return part.length; }
      write(b, o = undefined) { need(arguments, 1); const s = this.#open('write'), from = view(b), at = o && o.at !== undefined ? +o.at : s.at; s.room.put(from, at); s.at = at + from.length; s.isNew = true; return from.length; }
      getSize() { return this.#open('getSize').room.size; } truncate(n) { need(arguments, 1); const s = this.#open('truncate'); n = Math.max(0, Math.trunc(+n)); s.room.cut(n); s.at = Math.min(s.at, n); s.isNew = true; }
      flush() { const s = this.#open('flush'); if (s.isNew) { s.isNew = false; s.over = keep(s.id, s.room.data).catch(report); } }
      // The next one may be opened right away, but only sees what was written.
      close() { const s = this[S]; if (!s.open) return; this.flush(); s.open = false; s.room = null; const over = s.over.then(() => { LEAVING.delete(s.id); $.fileUnlock(s.id, true); }); LEAVING.set(s.id, over); }
    }
    tagged(FileSystemSyncAccessHandle); own.FileSystemSyncAccessHandle = FileSystemSyncAccessHandle;
    FileSystemFileHandle.prototype.createSyncAccessHandle = { async createSyncAccessHandle() {
      const { id } = this[S]; await LEAVING.get(id); if (!$.fileLock(id, true)) no(BUSY, 'NoModificationAllowedError');
      try { const [, b] = await dataOf(this); return new FileSystemSyncAccessHandle(S, { id, open: true, room: new Room(b), at: 0, isNew: false, over: Promise.resolve() }); } catch (e) { $.fileUnlock(id, true); throw e; }
    } }.createSyncAccessHandle;
  }
  const LEAVING = new Map();
  [FileSystemHandle, FileSystemFileHandle, FileSystemDirectoryHandle, FileSystemWritableFileStream].forEach(c => tagged(c));
  return { FileSystemHandle, FileSystemFileHandle, FileSystemDirectoryHandle, FileSystemWritableFileStream, ...own, open: async () => { try { await opened(); } catch { no('Security error when calling GetDirectory', 'SecurityError'); } return new FileSystemDirectoryHandle(S, { id: 0, kind: 'directory', name: '' }); }, pack: v => v instanceof FileSystemHandle ? [v[S].id, v[S].kind, v[S].name] : null, unpack: ([id, k, n]) => handleOf(id, { k, n }) };
};
const files = onDemand(fileKit, $.secure ? ['FileSystemHandle', 'FileSystemFileHandle', 'FileSystemDirectoryHandle', 'FileSystemWritableFileStream', ...$.worker && !$.worker[3] && !$.worker[4] ? ['FileSystemSyncAccessHandle'] : []] : []);
if ($.secure) Object.defineProperty(navigator.storage, 'getDirectory', { value: { getDirectory() { return files('open')(); } }.getDirectory, writable: true, enumerable: true, configurable: true });

// ---- Text that scripts mark ----

const lightKit = () => {
  const NAMES = new Map(); let waits = false, sent = 0, aim = null;
  // All that is marked, from the lowest to the topmost; ranges may have moved since.
  const layers = () => [...NAMES].map(([name, h], i) => [h[S].priority, i, name, h]).sort((a, b) => a[0] - b[0] || a[1] - b[1]);
  const send = () => { const l = []; if (aim && !aim.collapsed && inPage(aim.startContainer)) l.push('-fastshark-target', aim.startContainer, aim.startOffset, aim.endContainer, aim.endOffset); for (const [, , name, h] of layers()) for (const r of h[S].all) if (!r.collapsed && inPage(r.startContainer)) l.push(name, r.startContainer, r.startOffset, r.endContainer, r.endOffset); if (l.length || sent) $.mark(l); sent = l.length; };
  const later = () => { if (waits) return; waits = true; Promise.resolve().then(() => { waits = false; send(); }); };
  const like = (C, of, names) => { for (const k of names) C.prototype[k] = { [k](...a) { return of(this)[k](...a); } }[k]; C.prototype.forEach = { forEach(f, self = undefined) { need(arguments, 1); of(this).forEach((v, k) => f.call(self, v, k, this)); } }.forEach; getters(C.prototype, { size() { return of(this).size; } }); };
  const rangeOnly = r => { if (!(r instanceof AbstractRange)) throw new TypeError("Failed to execute 'add' on 'Highlight': parameter 1 is not of type 'AbstractRange'."); return r; };
  class Highlight {
    constructor(...ranges) { hidden(this, S, { all: new Set(ranges.map(rangeOnly)), priority: 0, type: 'highlight' }); }
    get priority() { return this[S].priority; } set priority(v) { this[S].priority = v | 0; later(); }
    get type() { return this[S].type; } set type(v) { if (/^(highlight|spelling-error|grammar-error)$/.test(v)) this[S].type = String(v); }
    add(r) { need(arguments, 1); this[S].all.add(rangeOnly(r)); later(); return this; } delete(r) { need(arguments, 1); const x = this[S].all.delete(r); later(); return x; } clear() { this[S].all.clear(); later(); }
  }
  like(Highlight, h => h[S].all, ['has', 'entries', 'keys', 'values']); hidden(Highlight.prototype, Symbol.iterator, Highlight.prototype.values); tagged(Highlight);
  class HighlightRegistry {
    constructor(k = undefined) { if (k !== S) illegal(); }
    set(name, h) { need(arguments, 2); if (!(h instanceof Highlight)) throw new TypeError("Failed to execute 'set' on 'HighlightRegistry': parameter 2 is not of type 'Highlight'."); NAMES.set(String(name), h); later(); return this; }
    delete(name) { need(arguments, 1); const x = NAMES.delete(String(name)); later(); return x; } clear() { NAMES.clear(); later(); }
    highlightsFromPoint(x, y) { need(arguments, 2); const hits = r => { const q = r instanceof Range ? r : doc.createRange(); if (q !== r) { q.setStart(r.startContainer, r.startOffset); q.setEnd(r.endContainer, r.endOffset); } return [...q.getClientRects()].some(b => x >= b.left && x < b.right && y >= b.top && y < b.bottom); }; return layers().reverse().map(([, , , highlight]) => ({ highlight, ranges: [...highlight[S].all].filter(hits) })).filter(o => o.ranges.length); }
  }
  like(HighlightRegistry, () => NAMES, ['get', 'has', 'entries', 'keys', 'values']); hidden(HighlightRegistry.prototype, Symbol.iterator, HighlightRegistry.prototype.entries); tagged(HighlightRegistry);
  return { Highlight, HighlightRegistry, highlights: new HighlightRegistry(S), later, send, aim: r => { aim = r; later(); } };
};
const lights = onDemand(lightKit, ['Highlight', 'HighlightRegistry']);
if (!$.worker) getters(CSS, { highlights: () => lights('highlights') });

// ---- What the page has forbidden itself, and other reports ----

if (!$.worker) {
  const like = (o, names) => { o.prototype.toJSON = { toJSON() { const out = {}; for (const k of names) { const v = this[k]; out[k] = v && typeof v.toJSON === 'function' ? v.toJSON() : v; } return out; } }.toJSON; };
  const ReportBody = sealed('ReportBody', ''); like(ReportBody, []);
  const FIELDS = 'documentURL referrer blockedURL effectiveDirective originalPolicy sourceFile sample disposition statusCode lineNumber columnNumber';
  const CSPViolationReportBody = sealed('CSPViolationReportBody', FIELDS, ReportBody), Report = sealed('Report', 'type url body'); delete window.Report;
  like(CSPViolationReportBody, FIELDS.split(' ').sort()); like(Report, ['body', 'type', 'url']);
  const PAST = [], OBSERVERS = new Set(), wants = (o, r) => !o.types || o.types.includes(r.type);
  const give = (o, r) => { if (!wants(o, r)) return; o.list.push(r); if (o.list.length === 1) $.task(() => { const all = o.list.splice(0); if (all.length) try { o.f.call(o.self, all, o.self); } catch (x) { report(x); } }); };
  class ReportingObserver {
    constructor(f, o = undefined) { need(arguments, 1, true); if (typeof f !== 'function') throw new TypeError("Failed to construct 'ReportingObserver': parameter 1 is not of type 'Function'."); const { types, buffered = false } = o || {}; hidden(this, S, { f, types: types === undefined ? null : [...types].map(String), buffered: !!buffered, list: [], self: this }); }
    observe() { const s = this[S]; if (OBSERVERS.has(s)) return; OBSERVERS.add(s); if (s.buffered) { s.buffered = false; for (const r of PAST) give(s, r); } }
    disconnect() { OBSERVERS.delete(this[S]); } takeRecords() { return this[S].list.splice(0); }
  }
  tagged(ReportingObserver); expose(ReportingObserver);
  $.violated = (directive, blocked, policy, sample, harmless, node) => {
    const disposition = harmless ? 'report' : 'enforce', place = doc.URL.split('#')[0];
    const all = { documentURI: place, referrer: doc.referrer, blockedURI: blocked, violatedDirective: directive, effectiveDirective: directive, originalPolicy: policy, sourceFile: '', sample, disposition, statusCode: 200 };
    dispatch(node || doc, trust(new window.SecurityPolicyViolationEvent('securitypolicyviolation', { ...all, bubbles: true, composed: true })), true);
    const r = new Report(S, { type: 'csp-violation', url: place, body: new CSPViolationReportBody(S, { documentURL: place, referrer: doc.referrer, blockedURL: blocked, effectiveDirective: directive, originalPolicy: policy, sourceFile: null, sample, disposition, statusCode: 200, lineNumber: null, columnNumber: null }) });
    PAST.push(r); if (PAST.length > 100) PAST.shift(); for (const o of OBSERVERS) give(o, r);
  };
} else $.violated = (directive, blocked, policy, sample, harmless) => { dispatch(window, trust(new SecurityPolicyViolationEvent('securitypolicyviolation', { documentURI: location.href, blockedURI: blocked, violatedDirective: directive, effectiveDirective: directive, originalPolicy: policy, sample, disposition: harmless ? 'report' : 'enforce', bubbles: true, composed: true })), true); };

// ---- Game controllers ----

if (!$.worker && $.secure) {
  const Gamepad = sealed('Gamepad', 'id index connected timestamp mapping axes buttons vibrationActuator'), GamepadButton = sealed('GamepadButton', 'pressed touched value'), GamepadHapticActuator = sealed('GamepadHapticActuator', ''); getters(GamepadHapticActuator.prototype, { type() { return this[S] && 'dual-rumble'; } });
  const GamepadEvent = eventClass('GamepadEvent', Event, { gamepad: null });
  // One is only told of once a button on it has been pressed.
  const PADS = [null, null, null, null], KNOWN = [false, false, false, false], MOTORS = []; let asks = false, waits = [];
  const ask = () => { if (!asks) { asks = true; $.pads(); } };
  const motor = i => MOTORS[i] = MOTORS[i] || new GamepadHapticActuator(S, { i });
  const done = why => { for (const w of waits.splice(0)) { clearTimeout(w.timer); w.ok(why); } };
  Object.defineProperties(GamepadHapticActuator.prototype, Object.getOwnPropertyDescriptors({
    get effects() { return ['dual-rumble']; },
    playEffect(type, o = undefined) {
      if (type !== 'dual-rumble') return Promise.reject(new TypeError(`Failed to execute 'playEffect' on 'GamepadHapticActuator': The provided value '${type}' is not a valid enum value of type GamepadHapticEffectType.`));
      const { duration = 0, startDelay = 0, strongMagnitude = 0, weakMagnitude = 0 } = o || {}, { i } = this[S]; if (![strongMagnitude, weakMagnitude].every(v => v >= 0 && v <= 1) || duration + startDelay > 5000) return Promise.resolve('invalid-parameter');
      done('preempted'); return new Promise(ok => { const w = { ok }; waits.push(w); w.timer = setTimeout(() => { $.rumble(i, +duration, +strongMagnitude, +weakMagnitude); w.timer = setTimeout(() => done('complete'), +duration); }, +startDelay); });
    },
    reset() { done('preempted'); $.rumble(this[S].i, 0, 0, 0); return Promise.resolve('complete'); },
  }));
  const make = ([index, buttons, axes], connected) => new Gamepad(S, { id: 'Xbox 360 Controller (XInput STANDARD GAMEPAD)', index, connected, timestamp: performance.now(), mapping: 'standard', axes: Object.freeze(axes), buttons: Object.freeze(buttons.map(v => new GamepadButton(S, { pressed: v > 0.117, touched: v > 0, value: v }))), vibrationActuator: motor(index) });
  $.padsChanged = all => {
    for (let i = 0; i < 4; i++) {
      const raw = all.find(p => p[0] === i), was = PADS[i];
      if (raw) { PADS[i] = make(raw, true); if (!KNOWN[i] && raw[1].some(v => v > 0.5)) { KNOWN[i] = true; dispatch(window, trust(new GamepadEvent('gamepadconnected', { gamepad: PADS[i] })), true); } }
      else if (was) { PADS[i] = null; if (KNOWN[i]) { KNOWN[i] = false; dispatch(window, trust(new GamepadEvent('gamepaddisconnected', { gamepad: make([i, was.buttons.map(() => 0), was.axes.map(() => 0)], false) })), true); } }
    }
  };
  Navigator.prototype.getGamepads = { getGamepads() { ask(); return PADS.map((p, i) => KNOWN[i] ? p : null); } }.getGamepads;
  handlers(window, 'gamepadconnected gamepaddisconnected');
  const listen = EventTarget.prototype.addEventListener; hidden(window, 'addEventListener', { addEventListener(t, ...a) { if (t === 'gamepadconnected') ask(); return listen.call(this ?? window, t, ...a); } }.addEventListener);
}

// ---- Text that an address points to: #:~:text=… ----

if (!$.worker) {
  const FragmentDirective = sealed('FragmentDirective', ''), directive = new FragmentDirective(S, {});
  getters(Document.prototype, { fragmentDirective() { return directive; } });
  // All that can be read, in small letters and with single spaces, and where each letter is.
  const reading = () => {
    const w = doc.createTreeWalker(doc.body, 4), all = [], at = [], blocks = new WeakMap(); let last = null, gap = true;
    const block = e => { if (!e) return null; if (!blocks.has(e)) { const c = getComputedStyle(e); blocks.set(e, c.display === 'none' || c.visibility === 'hidden' ? null : c.display === 'inline' || c.display === 'contents' ? block(e.parentElement) : e); } return blocks.get(e); };
    for (let n; (n = w.nextNode());) {
      if (/^(script|style|noscript|textarea|select|title)$/.test(n.parentNode.localName)) continue; const b = block(n.parentElement); if (!b) continue;
      if (b !== last && !gap) { all.push(' '); at.push([n, 0]); gap = true; } last = b;
      for (let i = 0; i < n.data.length; i++) { const c = n.data[i]; if (/\s/.test(c)) { if (!gap) { all.push(' '); at.push([n, i]); gap = true; } continue; } const l = c.toLowerCase(); all.push(l.length === 1 ? l : c); at.push([n, i]); gap = false; }
    }
    return [all.join(''), at];
  };
  const plain = t => { try { t = decodeURIComponent(t); } catch {} return t.replace(/\s+/g, ' ').trim().toLowerCase(); }, inWord = (t, i) => i > 0 && i < t.length && /[\p{L}\p{N}]/u.test(t[i - 1]) && /[\p{L}\p{N}]/u.test(t[i]);
  const search = (t, part) => {
    let l = part.split(','), before = '', after = ''; if (l.length > 1 && l[0].endsWith('-')) before = plain(l.shift().slice(0, -1)); if (l.length > 1 && l[l.length - 1].startsWith('-')) after = plain(l.pop().slice(1));
    const [from, to] = l.map(plain); if (!from || l.length > 2) return null;
    const ends = i => !inWord(t, i) && (!after || t.slice(i).trimStart().startsWith(after));
    for (let i = t.indexOf(from); i >= 0; i = t.indexOf(from, i + 1)) {
      if (inWord(t, i) || before && !t.slice(0, i).trimEnd().endsWith(before)) continue; let e = i + from.length;
      if (l.length === 1) { if (ends(e)) return [i, e]; continue; }
      for (let j = t.indexOf(to, e); j >= 0; j = t.indexOf(to, j + 1)) if (!inWord(t, j) && ends(j + to.length)) return [i, j + to.length];
    }
    return null;
  };
  // The text may only come later.
  let wish = '';
  $.pointAt = over => {
    const d = $.directive(); if (d !== null) { wish = d; if (!d && lights.used()) lights('aim')(null); } if (!wish || !doc.body) return;
    const [t, at] = reading();
    for (const p of wish.split('&')) {
      const found = p.startsWith('text=') && search(t, p.slice(5)); if (!found) continue;
      const r = doc.createRange(), [a, b] = [at[found[0]], at[found[1] - 1]]; r.setStart(a[0], a[1]); r.setEnd(b[0], b[1] + 1); lights('aim')(r);
      const box = r.getBoundingClientRect(); window.scrollTo(window.scrollX, window.scrollY + box.top - Math.max(0, (window.innerHeight - box.height) / 2)); wish = ''; return;
    }
    if (over) wish = '';
  };
}

// ---- Going from place to place ----

const navigationKit = () => {
  const own = {}, no = (m, name) => new DOMException(m, name), handled = p => { quiet(p); return p; };
  const faceOf = r => r.is || (r.is = new NavigationHistoryEntry(S, r)), copyOf = v => v === undefined ? undefined : structuredClone(v);
  class NavigationHistoryEntry extends EventTarget {
    constructor(k = undefined, r) { if (k !== S) illegal(); super(); hidden(this, S, r); }
    get key() { return this[S].key; } get id() { return this[S].id; } get url() { return this[S].url; } get index() { return PLACES.indexOf(this[S]); } get sameDocument() { return this[S].same; } getState() { return copyOf(stateOf(this[S]).n); }
  }
  handlers(NavigationHistoryEntry.prototype, 'dispose');
  const plain = (name, fields) => { const c = sealed(name, fields); delete window[name]; own[name] = c; return c; };
  const NavigationDestination = plain('NavigationDestination', 'url key id index sameDocument'); NavigationDestination.prototype.getState = { getState() { return copyOf(this[S].n()); } }.getState;
  const NavigationTransition = plain('NavigationTransition', 'navigationType from to committed finished'), NavigationActivation = plain('NavigationActivation', 'entry from navigationType');
  class NavigationCurrentEntryChangeEvent extends Event { constructor(t, o) { need(arguments, 2); if (!o || !(o.from instanceof NavigationHistoryEntry)) throw new TypeError("Failed to construct 'NavigationCurrentEntryChangeEvent': Failed to read the 'from' property from 'NavigationCurrentEntryChangeEventInit': Required member is undefined."); super(t, o); this[S].from = o.from; this[S].navigationType = o.navigationType ?? null; } }
  getters(NavigationCurrentEntryChangeEvent.prototype, { navigationType() { return this[S].navigationType; }, from() { return this[S].from; } });
  const FACTS = { navigationType: 'push', canIntercept: false, userInitiated: false, hashChange: false, formData: null, downloadRequest: null, info: undefined, hasUAVisualTransition: false, sourceElement: null };
  class NavigateEvent extends Event {
    constructor(t, o) {
      need(arguments, 2); const bad = (k, c) => { throw new TypeError(`Failed to construct 'NavigateEvent': Failed to read the '${k}' property from 'NavigateEventInit': Failed to convert value to '${c}'.`); };
      if (!o || !(o.destination instanceof NavigationDestination)) bad('destination', 'NavigationDestination'); if (!(o.signal instanceof AbortSignal)) bad('signal', 'AbortSignal'); super(t, o); const s = this[S]; for (const k in FACTS) s[k] = o[k] === undefined ? FACTS[k] : o[k]; s.destination = o.destination; s.signal = o.signal;
    }
    intercept(o = {}) {
      const s = this[S], to = "Failed to execute 'intercept' on 'NavigateEvent': "; if (!s.trusted) throw no(to + 'intercept() may only be called on a trusted event.', 'SecurityError'); if (!s.canIntercept) throw no(to + `A navigation with URL '${s.destination.url}' cannot be intercepted by a page with origin '${location.origin}' and URL '${location.href}'.`, 'SecurityError'); if (!s.busy) throw no(to + 'intercept() may only be called while the navigate event is being dispatched.', 'InvalidStateError'); if (s.prevented) throw no(to + 'intercept() may not be called if the event has been canceled.', 'InvalidStateError');
      const { handler, precommitHandler, focusReset, scroll } = dictionary(o, 'options'); for (const [k, v] of [['focusReset', focusReset], ['scroll', scroll]]) if (v !== undefined && v !== 'after-transition' && v !== 'manual') throw new TypeError(to + `Failed to read the '${k}' property from 'NavigationInterceptOptions': The provided value '${v}' is not a valid enum value.`);
      if (precommitHandler !== undefined && !s.cancelable) throw no(to + 'A precommitHandler cannot be used with a non-cancelable event.', 'InvalidStateError'); s.taken = true; s.after ||= []; s.before ||= []; if (handler) s.after.push(handler); if (precommitHandler) s.before.push(precommitHandler); if (focusReset) s.focusReset = focusReset; if (scroll) s.scroll = scroll;
    }
    scroll() { const s = this[S]; if (!s.taken || !s.isThere || s.hasScrolled) throw no("Failed to execute 'scroll' on 'NavigateEvent': scroll() may only be called on an intercepted event after it has been committed.", 'InvalidStateError'); scrolled(s); }
  }
  for (const k of [...Object.keys(FACTS), 'destination', 'signal']) getters(NavigateEvent.prototype, { [k]() { return this[S][k]; } });
  class NavigationPrecommitController {
    constructor(k = undefined, g) { if (k !== S) illegal(); hidden(this, S, g); }
    redirect(url, o = {}) {
      need(arguments, 1); const g = this[S], to = "Failed to execute 'redirect' on 'NavigationPrecommitController': ", p = $.url(String(url), doc.baseURI); if (g.isThere || g.isOver) throw no(to + 'The navigation has already been committed.', 'InvalidStateError'); if (!/push|replace/.test(g.o.type)) throw no(to + 'Only push and replace navigations can be redirected.', 'InvalidStateError'); if (!p) throw no(to + `Invalid URL '${url}'.`, 'SyntaxError'); if (!mayBecome(p)) throw no(to + 'The URL belongs to another origin.', 'SecurityError');
      const { state, history: how, info } = o || {}; g.o.url = p[0]; g.o.isHash = false; g.e[S].destination[S].url = p[0]; if (state !== undefined) g.o.n = structuredClone(state); if (info !== undefined) g.e[S].info = info; if (how === 'push' || how === 'replace') { g.o.type = g.e[S].navigationType = how; g.o.replace = how === 'replace'; }
    }
    addHandler(f) { need(arguments, 1); if (this[S].isThere || this[S].isOver) throw no("Failed to execute 'addHandler' on 'NavigationPrecommitController': The navigation has already been committed.", 'InvalidStateError'); this[S].e[S].after.push(f); }
  }
  // Whether this page may take on an address, as with `pushState`.
  const mayBecome = p => { const h = $.url($.address()); return p[2] === h[2] && p[5] === h[5] && p[3] === h[3] && p[4] === h[4] && (/^https?:$/.test(h[2]) || h[2] === 'file:' && p[8] === h[8] || p[8] === h[8] && p[9] === h[9]); };

  let going = null, transition = null; const ASKED = new Map();
  const tell = (type, more = {}) => dispatch(navigation, trust(Object.assign(new Event(type), more)), true);
  const changed = (type, from) => dispatch(navigation, trust(new NavigationCurrentEntryChangeEvent('currententrychange', { navigationType: type, from })), true);
  // What to do when the current entry is another one.
  const told = g => (old, r, gone) => {
    g.isThere = true; g.e[S].isThere = true; changed(g.o.type, faceOf(old)); for (const x of gone) if (x.is && x !== old) dispatch(x.is, trust(new Event('dispose')), true); if (g.o.replace && old.is && old !== r) dispatch(old.is, trust(new Event('dispose')), true);
    if (g.o.ask) g.o.ask.committed.ok(faceOf(r)); if (transition && transition.g === g) transition.committed.ok();
  };
  const scrolled = s => { s.hasScrolled = true; if (s.navigationType === 'reload' || s.navigationType === 'traverse') return; const name = $.url(location.href)[10].slice(1), e = name && doc.getElementById(decodeURIComponent(name)); if (e) e.scrollIntoView(); else window.scrollTo(0, 0); };
  const ends = g => { g.isOver = true; if (going === g) going = null; };
  const fails = (g, reason) => {
    if (g.isOver) return; ends(g); g.stop.abort(reason); dispatch(navigation, trust(new ErrorEvent('navigateerror', { error: reason, message: String(reason && reason.message || reason) })), true); const { ask } = g.o; if (ask) { ask.committed.no(reason); ask.finished.no(reason); }
    if (transition && transition.g === g) { const t = transition; transition = null; t.committed.no(reason); t.finished.no(reason); }
  };
  const succeeds = g => {
    if (g.isOver) return; ends(g); const s = g.e[S]; if (s.taken) { if (s.focusReset !== 'manual' && g.focus === doc.activeElement && g.focus && g.focus !== doc.body) g.focus.blur(); if (s.scroll !== 'manual' && !s.hasScrolled) scrolled(s); }
    tell('navigatesuccess'); const { ask } = g.o; if (transition && transition.g === g) { const t = transition; transition = null; t.finished.ok(); } if (ask) ask.finished.ok(navigation.currentEntry);
  };
  // `arrive` takes on the new entry and calls what it is given; `leave` goes to another page.
  const run = (o, arrive, leave) => {
    if (going) fails(going, no('Navigation was aborted', 'AbortError')); const p = $.url(o.url), { to } = o, stays = !!(o.isHash || o.isState || arrive), stop = new AbortController();
    const destination = new NavigationDestination(S, { url: o.url, key: to ? to.key : '', id: to ? to.id : '', index: to ? PLACES.indexOf(to) : -1, sameDocument: stays, n: () => to ? stateOf(to).n : o.type === 'reload' && !('n' in o) ? stateOf(PLACES[HERE]).n : o.n });
    const e = trust(new NavigateEvent('navigate', { cancelable: o.type !== 'traverse' || !arrive || !!o.user || !!o.isTrip, navigationType: o.type, destination, canIntercept: mayBecome(p) && (o.type !== 'traverse' || stays), userInitiated: !!o.user, hashChange: !!o.isHash && o.url !== $.address(), signal: stop.signal, formData: o.form || null, downloadRequest: o.file ?? null, info: o.info, sourceElement: o.by || null }));
    const g = { o, e, stop, isThere: false, isOver: false, focus: doc.activeElement }, s = e[S]; going = g; dispatch(navigation, e, true); if (g.isOver) return;
    if (s.prevented) { if (arrive && leave) leave(); return fails(g, no('Navigation was aborted', 'AbortError')); }
    const commit = () => { if (g.isOver) return; if (arrive) arrive(told(g)); else if (o.type === 'reload') { const r = PLACES[HERE]; if ('n' in o) { r.n = o.n; $.saveEntry(keepOf(r)); } told(g)(r, r, []); } else settle(o, told(g)); };
    if (!s.taken) { if (!stays) { leave(); if (o.file !== null && o.file !== undefined) ends(g); return; } commit(); Promise.resolve().then(() => succeeds(g)); return; }
    transition = { g, committed: promise(), finished: promise() }; transition.is = new NavigationTransition(S, { navigationType: o.type, from: faceOf(PLACES[HERE]), to: destination, committed: transition.committed.promise, finished: transition.finished.promise });
    const call = async (f, ...a) => f(...a), rest = () => { commit(); if (!g.isOver) Promise.all(s.after.map(f => call(f))).then(() => succeeds(g), x => fails(g, x)); };
    if (!s.before.length) return rest(); const c = new NavigationPrecommitController(S, g); Promise.all(s.before.map(f => call(f, c))).then(rest, x => fails(g, x));
  };

  const asks = f => { const committed = promise(), finished = promise(), r = { committed: handled(committed.promise), finished: handled(finished.promise) }, bad = e => { committed.no(e); finished.no(e); }; try { f({ committed, finished }, bad); } catch (e) { bad(e); } return r; };
  const toKey = (key, o) => asks((ask, bad) => { const i = PLACES.findIndex(r => r.key === key); if (i < 0) return bad(no('Invalid key', 'InvalidStateError')); if (i === HERE) { ask.committed.ok(faceOf(PLACES[i])); ask.finished.ok(faceOf(PLACES[i])); return; } const more = { ask, info: o && o.info }; if (PLACES[i].same) ASKED.set(key, more); travel(i - HERE, more); });
  class Navigation extends EventTarget {
    constructor(k = undefined) { if (k !== S) illegal(); super(); }
    get currentEntry() { return faceOf(PLACES[HERE]); } get transition() { return transition && transition.is; } get activation() { return activated; } get canGoBack() { return HERE > 0; } get canGoForward() { return HERE < PLACES.length - 1; }
    entries() { return PLACES.map(faceOf); }
    updateCurrentEntry(o) { need(arguments, 1); if (!o || o.state === undefined) throw new TypeError("Failed to execute 'updateCurrentEntry' on 'Navigation': Failed to read the 'state' property from 'NavigationUpdateCurrentEntryOptions': Required member is undefined."); const r = stateOf(PLACES[HERE]); r.n = structuredClone(o.state); $.saveEntry(keepOf(r)); changed(null, faceOf(r)); }
    navigate(url, o = {}) {
      need(arguments, 1); const { state, info, history: how = 'auto' } = dictionary(o, 'options'); if (!/^(auto|push|replace)$/.test(how)) throw new TypeError(`Failed to execute 'navigate' on 'Navigation': Failed to read the 'history' property from 'NavigationNavigateOptions': The provided value '${how}' is not a valid enum value of type NavigationHistoryBehavior.`);
      return asks((ask, bad) => { const p = $.url(String(url), doc.baseURI); if (!p) return bad(no(`Invalid URL '${url}'`, 'SyntaxError')); if (how === 'push' && (p[2] === 'javascript:' || p[0] === $.address())) return bad(no("A \"push\" navigation was explicitly requested, but only a \"replace\" navigation is possible.", 'NotSupportedError')); const n = copyOf(state); if (p[2] === 'javascript:') return runUrl(p[0]); goTo({ url: p[0], n, info, ask, replace: how === 'replace' }); });
    }
    reload(o = {}) { const { info } = dictionary(o, 'options'); return asks(ask => reloads({ info, ask, ...o && o.state !== undefined ? { n: structuredClone(o.state) } : {} })); }
    traverseTo(key, o = {}) { need(arguments, 1); return toKey(String(key), o); }
    back(o = {}) { return HERE ? toKey(PLACES[HERE - 1].key, o) : asks((_, bad) => bad(no('Cannot go back', 'InvalidStateError'))); }
    forward(o = {}) { return HERE < PLACES.length - 1 ? toKey(PLACES[HERE + 1].key, o) : asks((_, bad) => bad(no('Cannot go forward', 'InvalidStateError'))); }
  }
  handlers(Navigation.prototype, 'navigate navigatesuccess navigateerror currententrychange');
  [Navigation, NavigationHistoryEntry, NavigateEvent, NavigationCurrentEntryChangeEvent, NavigationPrecommitController].forEach(c => tagged(c));
  const navigation = new Navigation(S), before = CAME.kind === 1 ? CAME.old : CAME.from >= 0 ? PLACES[CAME.from] : null, activated = new NavigationActivation(S, { entry: faceOf(PLACES[HERE]), from: before && faceOf(before), navigationType: ['push', 'replace', 'traverse', 'reload'][CAME.kind] });
  return { Navigation, NavigationHistoryEntry, NavigateEvent, NavigationCurrentEntryChangeEvent, NavigationPrecommitController, ...own, navigation, begin: (o, leave) => run(o, null, leave), swaps: o => new NavigationActivation(S, { entry: faceOf(o.to || newPlace(o.url, null, o.n, o.type !== 'push')), from: faceOf(PLACES[HERE]), navigationType: o.type }), arrives: (o, arrive, step) => { const more = o.to && ASKED.get(o.to.key); if (more) { ASKED.delete(o.to.key); Object.assign(o, more); } run(o, arrive, () => $.go(-step)); } };
};
const navigations = onDemand(navigationKit, $.worker ? [] : ['Navigation', 'NavigationHistoryEntry', 'NavigateEvent', 'NavigationCurrentEntryChangeEvent', 'NavigationPrecommitController', 'NavigationDestination', 'NavigationTransition', 'NavigationActivation', 'navigation']);

// ---- Streams of pictures and sound ----

const streamKit = () => {
  const no = (m, name) => new DOMException(m, name), ids = () => crypto.randomUUID(); let watchers = 0;
  class MediaStreamTrack extends EventTarget {
    constructor(k = undefined, s) { if (k !== S) illegal(); super(); hidden(this, S, { id: ids(), enabled: true, state: 'live', hint: '', homes: new Set(), ...s }); const f = this[S].from; if (f.joins && this[S].state === 'live') f.joins(this); }
    get kind() { return this[S].kind; } get id() { return this[S].id; } get label() { return this[S].from.label; } get enabled() { return this[S].enabled; } set enabled(v) { const s = this[S]; v = !!v; if (v === s.enabled) return; s.enabled = v; for (const f of [...s.homes]) f(); } get muted() { return !!this[S].from.muted; } get readyState() { return this[S].state; }
    get contentHint() { return this[S].hint; } set contentHint(v) { v = String(v); if (['', ...this.kind === 'video' ? ['motion', 'detail', 'text'] : ['speech', 'speech-recognition', 'music']].includes(v)) this[S].hint = v; }
    clone() { const { kind, from, enabled, hint, state } = this[S]; return new this.constructor(S, { kind, from, enabled, hint, state }); }
    stop() { const s = this[S]; if (s.state === 'ended') return; s.state = 'ended'; if (s.from.leaves) s.from.leaves(this); for (const f of [...s.homes]) f(); }
    getSettings() { return this[S].from.settings(); } getCapabilities() { const f = this[S].from; return f.can ? f.can() : f.settings(); } getConstraints() { return { ...this[S].from.wishes }; } applyConstraints(o = undefined) { if (this[S].from.wishes) this[S].from.wishes = dictionary(o, 'constraints'); return Promise.resolve(); }
  }
  handlers(MediaStreamTrack.prototype, 'ended mute unmute');
  class CanvasCaptureMediaStreamTrack extends MediaStreamTrack { get canvas() { return this[S].from.canvas; } requestFrame() { this[S].from.take(true); } }
  // What several tracks may have in common: `ears` are called with each picture.
  const fromCanvas = (canvas, rate) => {
    const key = ++watchers, label = ids(), ears = new Set(); let timer = 0, last = null;
    const from = { canvas, label, ears, get last() { return last; }, settings: () => ({ aspectRatio: canvas.width / canvas.height, deviceId: label, frameRate: rate ?? 60, height: canvas.height, resizeMode: 'none', width: canvas.width }),
      take(forced) { const l = $.canvasTake(canvas, key); if (l) last = l; if ((l || forced) && last) for (const f of [...ears]) f(last); },
      listen(f) { ears.add(f); from.take(false); if (last) f(last); if (!timer && rate !== 0) timer = setInterval(() => from.take(false), Math.max(16, 1000 / (rate ?? 30))); return () => { ears.delete(f); if (!ears.size) { clearInterval(timer); timer = 0; $.canvasTake(null, key); last = null; } }; } };
    return from;
  };
  const captured = (canvas, rate, count) => {
    const to = "Failed to execute 'captureStream' on 'HTMLCanvasElement': "; if (count && rate !== undefined) { rate = +rate; if (!isFinite(rate)) throw new TypeError(to + 'The provided double value is non-finite.'); if (rate < 0) throw no(to + 'Given frame rate is not supported.', 'NotSupportedError'); }
    if ($.canvasTake(canvas, ++watchers) === false) throw no(to + 'Canvas is not origin-clean.', 'SecurityError'); $.canvasTake(null, watchers); return new MediaStream([new CanvasCaptureMediaStreamTrack(S, { kind: 'video', from: fromCanvas(canvas, rate) })]);
  };
  const audible = (cable, rate, keeps) => { const label = 'MediaStreamAudioDestinationNode'; return new MediaStreamTrack(S, { kind: 'audio', from: { label, cable, keeps, settings: () => ({ autoGainControl: false, channelCount: 2, deviceId: label, echoCancellation: false, latency: 0.01, noiseSuppression: false, sampleRate: rate, sampleSize: 16 }) } }); };

  class MediaStreamTrackEvent extends Event { constructor(t, o) { need(arguments, 2); if (!o || !(o.track instanceof MediaStreamTrack)) throw new TypeError("Failed to construct 'MediaStreamTrackEvent': Failed to read the 'track' property from 'MediaStreamTrackEventInit': Required member is undefined."); super(t, o); this[S].track = o.track; } get track() { return this[S].track; } }
  class MediaStream extends EventTarget {
    constructor(from = undefined) { super(); hidden(this, S, { id: ids(), all: new Set(), wasActive: false }); hidden(this, HOME, () => { const s = this[S], is = this.active; if (s.eyes) for (const f of [...s.eyes]) f(); if (is !== s.wasActive) { s.wasActive = is; $.task(() => dispatch(this, trust(new Event(is ? 'active' : 'inactive')), true)); } }); const l = from === undefined ? [] : from instanceof MediaStream ? from.getTracks() : from; for (const t of l) { if (!(t instanceof MediaStreamTrack)) throw new TypeError("Failed to construct 'MediaStream': Failed to convert value to 'MediaStreamTrack'."); joins(this, t); } this[S].wasActive = this.active; }
    get id() { return this[S].id; } get active() { return [...this[S].all].some(t => t[S].state === 'live'); } getTracks() { return [...this.getAudioTracks(), ...this.getVideoTracks()]; } getAudioTracks() { return [...this[S].all].filter(t => t.kind === 'audio'); } getVideoTracks() { return [...this[S].all].filter(t => t.kind === 'video'); } getTrackById(id) { need(arguments, 1); return this.getTracks().find(t => t.id === String(id)) || null; }
    addTrack(t) { need(arguments, 1); trackOnly(t, 'addTrack'); joins(this, t); this[HOME](); } removeTrack(t) { need(arguments, 1); trackOnly(t, 'removeTrack'); this[S].all.delete(t); t[S].homes.delete(this[HOME]); this[HOME](); } clone() { return new MediaStream(this.getTracks().map(t => t.clone())); }
  }
  const HOME = Symbol(), joins = (m, t) => { m[S].all.add(t); t[S].homes.add(m[HOME]); }, trackOnly = (t, f) => { if (!(t instanceof MediaStreamTrack)) throw new TypeError(`Failed to execute '${f}' on 'MediaStream': parameter 1 is not of type 'MediaStreamTrack'.`); };
  handlers(MediaStream.prototype, 'active addtrack inactive removetrack');
  class BlobEvent extends Event { constructor(t, o) { need(arguments, 2); if (!o || !(o.data instanceof Blob)) throw new TypeError("Failed to construct 'BlobEvent': Failed to read the 'data' property from 'BlobEventInit': Required member is undefined."); super(t, o); this[S].data = o.data; this[S].timecode = +o.timecode || 0; } get data() { return this[S].data; } get timecode() { return this[S].timecode; } }

  // A WebM file that is written while it grows, so its parts do not know their length.
  const bytes = (...l) => { const all = l.map(x => typeof x === 'number' ? [x] : typeof x === 'string' ? [...x].map(c => c.charCodeAt(0)) : x), b = new Uint8Array(all.reduce((n, x) => n + x.length, 0)); let at = 0; for (const x of all) { b.set(x, at); at += x.length; } return b; };
  const number = (v, least = 1) => { const l = []; do { l.unshift(v % 256); v = Math.floor(v / 256); } while (v || l.length < least); return l; }, idOf = id => number(id), size = n => [0x10 | n / 2 ** 24 & 15, n >> 16 & 255, n >> 8 & 255, n & 255], part = (id, ...l) => { const b = bytes(...l); return bytes(idOf(id), size(b.length), b); }, UNKNOWN = [1, 255, 255, 255, 255, 255, 255, 255], float64 = v => new Uint8Array(new DataView(new Float64Array([v]).buffer).buffer).slice().reverse();
  const film = (video, audio, setup) => bytes(part(0x1A45DFA3, part(0x4286, 1), part(0x42F7, 1), part(0x42F2, 4), part(0x42F3, 8), part(0x4282, 'webm'), part(0x4287, 4), part(0x4285, 2)), idOf(0x18538067), UNKNOWN, part(0x1549A966, part(0x2AD7B1, number(1000000)), part(0x4D80, 'Fastshark'), part(0x5741, 'Fastshark')),
    part(0x1654AE6B, ...video ? [part(0xAE, part(0xD7, 1), part(0x73C5, 1), part(0x83, 1), part(0x9C, 0), part(0x86, setup ? 'V_MPEG4/ISO/AVC' : 'V_VP9'), ...setup ? [part(0x63A2, new Uint8Array(setup))] : [], part(0xE0, part(0xB0, number(setup ? video[0] & ~1 : video[0])), part(0xBA, number(setup ? video[1] & ~1 : video[1])), part(0x55B0, part(0x55B1, 6), part(0x55B9, 1), part(0x55BA, 13), part(0x55BB, 1))))] : [], ...audio ? [part(0xAE, part(0xD7, 2), part(0x73C5, 2), part(0x83, 2), part(0x86, 'A_OPUS'), part(0x56AA, number(Math.round(audio / 48000 * 1e9))), part(0x56BB, number(80000000)), part(0x63A2, codecs('opusHead')(2, audio, 48000)), part(0xE1, part(0xB5, float64(48000)), part(0x9F, 2)))] : []));

  // An MP4 file in pieces that are written while it grows. Pictures count in microseconds, sound in its own samples.
  const u16 = v => [v >> 8 & 255, v & 255], u32 = v => [v >>> 24 & 255, v >>> 16 & 255, v >>> 8 & 255, v & 255], u64 = v => [...u32(Math.floor(v / 2 ** 32)), ...u32(v % 2 ** 32)], box = (type, ...l) => { const b = bytes(...l); return bytes(u32(b.length + 8), type, b); }, none = n => new Uint8Array(n), MATRIX = [1, 0, 0, 0, 1, 0, 0, 0, 0x4000].flatMap((v, i) => u32(i === 8 ? 0x40000000 : v * 0x10000));
  const mp4Writer = (video, audio) => {
    const waiting = { 1: [], 2: [] }, scale = { 1: 1000000, 2: 48000 }; let count = 0, since = -1;
    const track = (id, w, h, kind, name, head, entry) => box('trak', box('tkhd', [0, 0, 0, 3], none(8), u32(id), none(8), none(8), u16(0), u16(0), u16(kind === 'soun' ? 256 : 0), u16(0), MATRIX, u32(w * 65536), u32(h * 65536)), box('mdia', box('mdhd', none(12), u32(scale[id]), none(4), [0x55, 0xC4, 0, 0]), box('hdlr', none(8), kind, none(12), name, 0), box('minf', head, box('dinf', box('dref', none(4), u32(1), box('url ', [0, 0, 0, 1]))), box('stbl', box('stsd', none(4), u32(1), entry), box('stts', none(8)), box('stsc', none(8)), box('stsz', none(12)), box('stco', none(8))))));
    const head = () => {
      const all = []; if (video) { const { size: [w, h], setup } = video(); all.push(track(1, w, h, 'vide', 'Video', box('vmhd', [0, 0, 0, 1], none(8)), box('avc1', none(6), u16(1), none(16), u16(w), u16(h), u32(0x480000), u32(0x480000), none(4), u16(1), none(32), u16(24), [255, 255], box('avcC', setup ? new Uint8Array(setup) : []), box('colr', 'nclx', u16(6), u16(13), u16(6), 0)))); }
      if (audio) all.push(track(2, 0, 0, 'soun', 'Sound', box('smhd', none(8)), box('Opus', none(6), u16(1), none(8), u16(2), u16(16), none(4), u32(48000 * 65536), box('dOps', 0, 2, u16(audio()), u32(48000), u16(0), 0))));
      return bytes(box('ftyp', 'iso5', u32(512), 'iso5iso6mp41'), box('moov', box('mvhd', none(12), u32(1000), none(4), u32(0x10000), u16(256), none(10), MATRIX, none(24), u32(3)), ...all, box('mvex', ...[video && 1, audio && 2].filter(Boolean).map(id => box('trex', none(4), u32(id), u32(1), none(12))))));
    };
    // The last one of each track waits, because the next one says how long it is.
    const flush = isEnd => {
      const runs = []; for (const id of [1, 2]) { const l = waiting[id], n = isEnd ? l.length : l.length - 1; if (n > 0) runs.push([id, l.slice(0, n), l[n]]); waiting[id] = n > 0 ? l.slice(n) : l; } since = -1; if (!runs.length) return []; const datas = runs.flatMap(r => r[1].map(x => x.data)); count++;
      const make = at => box('moof', box('mfhd', none(4), u32(count)), ...runs.map(([id, l, next]) => { const list = l.flatMap((x, i) => { const y = l[i + 1] || next, long = y ? Math.max(1, y.at - x.at) : id === 2 ? 960 : i ? x.at - l[i - 1].at : 33333; return [...u32(long), ...u32(x.data.length), ...u32(x.key ? 0x02000000 : 0x01010000)]; }), start = at; at += l.reduce((n, x) => n + x.data.length, 0); return box('traf', box('tfhd', [0, 2, 0, 0], u32(id)), box('tfdt', [1, 0, 0, 0], u64(l[0].at)), box('trun', [0, 0, 7, 1], u32(l.length), u32(start), list)); }));
      const size = make(0).length; return [make(size + 8), bytes(u32(datas.reduce((n, d) => n + d.length, 8)), 'mdat'), ...datas];
    };
    // A new piece begins with a key, or after a second of sound alone.
    const add = (id, time, key, data) => { const at = Math.max(0, Math.round(id === 2 ? time * .048 : time)), last = waiting[id].at(-1); const x = { at: last ? Math.max(last.at + 1, at) : at, key, data }; const cut = since >= 0 && time - since > (video ? 500000 : 1000000) && (id === 1 ? key : !video); waiting[id].push(x); const out = cut ? flush(false) : []; if (since < 0) since = time; return out; };
    return { head, flush, add };
  };

  const kindOf = t => { const m = /^\s*(video|audio)\/(webm|mp4)\s*(?:;\s*codecs\s*=\s*(?:"([^"]*)"|([^;\s]*))\s*)?;?\s*$/i.exec(t); if (!m) return null; const l = (m[3] ?? m[4] ?? '').split(',').map(c => c.trim().toLowerCase()).filter(Boolean), is = m[1].toLowerCase(), box = m[2].toLowerCase(), card = c => /^(h264|avc1(\.[\da-f]{6})?)$/.test(c); if (!l.every(c => c === 'opus' || is === 'video' && (c === 'vp9' && box === 'webm' || card(c))) || new Set(l).size !== l.length || l.length > 2) return null; const by264 = is === 'video' && (l.some(card) || box === 'mp4'); return by264 && !$.canEncode('avc1') ? null : { is, codecs: l, box, by264 }; };
  class MediaRecorder extends EventTarget {
    constructor(stream, o = undefined) {
      need(arguments, 1); const to = "Failed to construct 'MediaRecorder': "; if (!(stream instanceof MediaStream)) throw new TypeError(to + "parameter 1 is not of type 'MediaStream'."); super(); o = dictionary(o, 'options'); const mime = o.mimeType === undefined ? '' : String(o.mimeType); if (mime && !kindOf(mime)) throw no(to + `Failed to initialize native MediaRecorder the type provided (${mime}) is not supported.`, 'NotSupportedError');
      const all = o.bitsPerSecond === undefined ? 0 : +o.bitsPerSecond, sound = all ? Math.min(128000, all * .1) : 128000; hidden(this, S, { stream, mime, said: mime, state: 'inactive', video: +(o.videoBitsPerSecond ?? (all ? all - sound : 2500000)), audio: +(o.audioBitsPerSecond ?? sound), run: null });
    }
    static isTypeSupported(t) { need(arguments, 1); t = String(t); return !t || !!kindOf(t); }
    get stream() { return this[S].stream; } get mimeType() { return this[S].said; } get state() { return this[S].state; } get videoBitsPerSecond() { return this[S].video; } get audioBitsPerSecond() { return this[S].audio; } get audioBitrateMode() { return 'variable'; }
    start(slice = undefined) { const s = this[S], to = "Failed to execute 'start' on 'MediaRecorder': "; if (s.state !== 'inactive') throw no(to + `The MediaRecorder's state is '${s.state}'.`, 'InvalidStateError'); const live = s.stream.getTracks().filter(t => t.readyState === 'live'), want = kindOf(s.mime || 'video/webm'); if (!live.length || want.is === 'audio' && live.some(t => t.kind === 'video')) throw no(to + 'The MediaRecorder cannot start because there are no audio or video tracks available.', live.length ? 'NotSupportedError' : 'NotSupportedError'); record(this, s, live, slice === undefined ? 0 : Math.max(10, +slice || 0), want); }
    stop() { const s = this[S]; if (s.state !== 'inactive') s.run.stop(); }
    pause() { const s = this[S]; if (s.state === 'inactive') throw no("Failed to execute 'pause' on 'MediaRecorder': The MediaRecorder's state is 'inactive'.", 'InvalidStateError'); if (s.state === 'paused') return; s.state = 'paused'; s.run.rest(true); this[TELLS]('pause'); }
    resume() { const s = this[S]; if (s.state === 'inactive') throw no("Failed to execute 'resume' on 'MediaRecorder': The MediaRecorder's state is 'inactive'.", 'InvalidStateError'); if (s.state === 'recording') return; s.state = 'recording'; s.run.rest(false); this[TELLS]('resume'); }
    requestData() { const s = this[S]; if (s.state === 'inactive') throw no("Failed to execute 'requestData' on 'MediaRecorder': The MediaRecorder's state is 'inactive'.", 'InvalidStateError'); s.run.give(); }
    [TELLS](type) { $.task(() => dispatch(this, trust(new Event(type)), true)); }
  }
  const record = (me, s, live, slice, want) => {
    const picture = live.find(t => t.kind === 'video'), voice = live.find(t => t.kind === 'audio'); s.state = 'recording'; const by264 = !!picture && want.by264, name264 = () => `avc1.${setup ? [...new Uint8Array(setup, 1, 3)].map(x => x.toString(16).padStart(2, '0')).join('') : '4d401f'}`, isMp4 = want.box === 'mp4', mime = () => `${picture ? 'video' : 'audio'}/${want.box}${by264 && isMp4 ? `;codecs="${[name264(), voice && 'opus'].filter(Boolean).join()}"` : `;codecs=${[picture && (by264 ? 'avc1' : 'vp9'), voice && 'opus'].filter(Boolean).join()}`}`; let setup = null; s.mime = mime();
    const ends = []; let parts = [], begun = false, dims = null, delay = 0, cluster = -1, lost = 0, restAt = 0, since = now(), isOver = false, eye = null, ear = null, early = [], heard = 0, busy = 0;
    const time = () => (restAt || now()) - since - lost, broken = m => { if (isOver) return; const x = no(m, 'UnknownError'); $.task(() => dispatch(me, trust(new ErrorEvent('error', { error: x, message: m })), true)); stop(); };
    const mp4 = isMp4 ? mp4Writer(picture && (() => ({ size: dims.map(x => x & ~1), setup })), voice && (() => delay)) : null;
    const write = (track, at, key, data) => { if (mp4) { parts.push(...mp4.add(track, at, key, new Uint8Array(data))); return; } at = Math.max(0, Math.round(at / 1000)); if (cluster < 0 || at - cluster > 30000 || at < cluster || key && track === 1 && at > cluster) { cluster = at; parts.push(bytes(idOf(0x1F43B675), UNKNOWN, part(0xE7, number(at)))); } const d = at - cluster; parts.push(bytes(0xA3, size(data.byteLength + 4), 0x80 | track, d >> 8 & 255, d & 255, key ? 128 : 0, new Uint8Array(data))); };
    // The beginning says how large the pictures are, so it waits for the first.
    const puts = (...a) => { if (!begun) { if (picture && !dims) { early.push(a); return; } begun = true; parts.push(head()); for (const x of early) write(...x); early = []; } write(...a); }, head = () => mp4 ? mp4.head() : film(dims, voice && delay, setup);
    const maker = (track, isVideo, ...more) => { const made = $.newEncoder(isVideo, ...more); if (!made) return null; const flushed = promise(); let waiting = 0; codecs('coders').set(made[0], { takes: (_, kind, a) => { if (kind === 'broken') { flushed.ok(); broken('The encoder has failed.'); return; } if (kind === 'flushed') { flushed.ok(); return; } if (waiting) waiting--; for (let i = 0; i < a.length; i += 4) { if (a[i + 3] && !setup) setup = a[i + 3]; puts(track, a[i], a[i + 1], a[i + 2]); } } }); return { delay: made[1], get waiting() { return waiting; }, put(...d) { waiting++; $.encoderData(made[0], ...d); }, flush() { $.decoderFlush(made[0], 1); return flushed.promise; }, close() { $.closeDecoder(made[0]); codecs('coders').delete(made[0]); } }; };
    if (voice) { ear = maker(2, false, s.audio, 48000, 2); if (ear) { delay = ear.delay; const cable = voice[S].from.cable, n = $.soundListen(cable); let at = -1;
      const hear = () => { const b = $.soundHear(n); if (restAt) return; if (!b || !b.byteLength) { const late = Math.floor((time() * 1000 - Math.max(at, 0)) * .048) - 4800; if (late > 9600) { if (at < 0) at = 0; ear.put(at, new Float32Array(late * 2)); at += late / .048; } return; } const f = new Float32Array(b); if (!voice.enabled) f.fill(0); if (at < 0) at = Math.max(0, time() * 1000 - f.length / 2 / .048); ear.put(at, f); at += f.length / 2 / .048; }, t = setInterval(hear, 40); ends.push(() => { hear(); clearInterval(t); $.soundHear(n, true); }); } }
    if (picture) { eye = maker(1, true, s.video, 30, 1, by264 ? 'avc1' : undefined, picture[S].from.settings().width, picture[S].from.settings().height); if (eye) { let last = -1; ends.push(picture[S].from.listen(([planes, w, h]) => { if (restAt || eye.waiting > 2) return; const at = Math.max(last + 1000, Math.round(time() * 1000)); if (dims && (dims[0] !== w || dims[1] !== h)) return; dims ||= [w, h]; last = at; eye.put(at, picture.enabled ? planes : new Uint8Array(planes.byteLength).fill(16, 0, w * h).fill(128, w * h), w, h, false, true); })); } }
    const give = () => { if (mp4 && begun) parts.push(...mp4.flush(false)); const data = new Blob(parts, { type: s.mime }), timecode = performance.timeOrigin + now(); parts = []; $.task(() => dispatch(me, trust(new BlobEvent('dataavailable', { data, timecode })), true)); };
    const stop = () => { if (isOver) return; isOver = true; s.state = 'inactive'; clearInterval(clock); for (const f of ends) f(); for (const t of live) t[S].homes.delete(gone); Promise.all([eye, ear].map(e => e && e.flush())).then(() => { for (const e of [eye, ear]) if (e) e.close(); if (!begun && early.length) { begun = true; parts.push(head()); for (const x of early) write(...x); } if (mp4 && begun) parts.push(...mp4.flush(true)); s.mime = mime(); give(); me[TELLS]('stop'); }); };
    const gone = () => { if (live.every(t => t.readyState === 'ended')) stop(); }; for (const t of live) t[S].homes.add(gone); const clock = slice ? setInterval(() => { if (!restAt) give(); }, slice) : 0; void heard; void busy;
    s.run = { give, stop, rest(on) { if (on) restAt = now(); else { lost += now() - restAt; restAt = 0; } } }; $.task(() => { s.said = s.mime; }); me[TELLS]('start');
  };
  handlers(MediaRecorder.prototype, 'dataavailable error pause resume start stop');

  // Microphone, camera and screen.
  const GRABS = new Map(); let allowed = false;
  const wished = (v, k, usual) => { const x = v && typeof v === 'object' ? v[k] : undefined; if (x === undefined || x === null) return usual; if (typeof x !== 'object') return x; const y = x.exact ?? x.ideal ?? (x.min !== undefined && x.min > usual ? x.min : x.max !== undefined && x.max < usual ? x.max : usual); return Array.isArray(y) ? y[0] : y; };
  const grab = (name, o, screen) => new Promise((ok, bad) => {
    const to = `Failed to execute '${name}' on 'MediaDevices': `; o = dictionary(o, 'constraints'); const audio = o.audio, video = screen ? o.video ?? true : o.video; if (!audio && !video) throw new TypeError(to + (screen ? 'video must be requested' : 'At least one of audio and video must be requested')); if (screen && typeof video === 'object' && Object.values(video).some(v => v && (v.exact !== undefined || v.min !== undefined))) throw new TypeError(to + 'exact and min constraints are not supported');
    const clean = ['echoCancellation', 'noiseSuppression', 'autoGainControl'].map(k => !screen && !!wished(audio, k, true)), w = Math.round(wished(video, 'width', screen ? 1920 : 640)), h = Math.round(wished(video, 'height', screen ? 1080 : w === 640 ? 480 : w * 9 / 16)), rate = wished(video, 'frameRate', screen ? 15 : 30), got = $.grab(audio ? screen ? '' : String(wished(audio, 'deviceId', '')) : undefined, video ? screen ? '' : String(wished(video, 'deviceId', '')) : undefined, screen, w, h, rate, ...clean);
    if (!got) throw no(screen ? 'Not supported' : 'Requested device not found', screen ? 'NotSupportedError' : 'NotFoundError'); const [n, cable] = got, live = { a: new Set(), v: new Set() }, over = p => { if (!live.a.size && !live.v.size) { $.grabStop(n, p, true); GRABS.delete(n); } else $.grabStop(n, p, false); }, part = (k, p) => ({ joins: t => live[k].add(t), leaves: t => { live[k].delete(t); if (!live[k].size) over(p); } });
    GRABS.set(n, { ok(sound, picture) {
      allowed = true; const l = [], id = s => s && s.id; if (sound !== null) l.push(new MediaStreamTrack(S, { kind: 'audio', from: { ...part('a', false), label: sound, cable, wishes: typeof audio === 'object' ? audio : {}, settings: () => ({ autoGainControl: clean[2], channelCount: screen ? 2 : 1, deviceId: id(places().find(d => d.label === sound)) || 'default', echoCancellation: clean[0], latency: .01, noiseSuppression: clean[1], sampleRate: 48000, sampleSize: 16 }) } }));
      if (picture !== null) { const ears = new Set(), from = { ...part('v', true), label: picture, ears, last: null, wishes: typeof video === 'object' ? video : {}, settings: () => { const [, x, y] = from.last || [0, w, h]; return { aspectRatio: x / y, frameRate: rate, height: y, width: x, resizeMode: 'none', ...screen ? { displaySurface: picture === 'Képernyő' ? 'monitor' : picture === 'Lap' ? 'browser' : 'window', cursor: 'always', logicalSurface: true, deviceId: 'screen:0:0' } : { deviceId: id(places().find(d => d.label === picture)) || 'default' } }; }, listen(f) { ears.add(f); if (from.last) f(from.last); return () => ears.delete(f); } }; this_.from = from; l.push(new MediaStreamTrack(S, { kind: 'video', from })); } ok(new MediaStream(l));
    }, bad: name => { GRABS.delete(n); bad(no({ NotAllowedError: 'Permission denied', NotFoundError: 'Requested device not found', NotReadableError: 'Could not start video source' }[name], name)); }, picture: l => { const f = this_.from; if (!f) return; f.last = l; for (const e of [...f.ears]) e(l); }, ended: p => { for (const t of [...live[p ? 'v' : 'a']]) { t.stop(); $.task(() => dispatch(t, trust(new Event('ended')), true)); } } }); const this_ = { from: null };
  });
  $.grabEvent = (n, kind, a, b, c) => { const g = GRABS.get(n); if (!g) return; if (kind === 'allowed') g.ok(a, b); else if (kind === 'refused') g.bad(a); else if (kind === 'place') g.place(a); else if (kind === 'clip') { GRABS.delete(n); $.grabStop(n, true, true); g.clip(a, b, c); } else if (kind === 'key') { GRABS.delete(n); $.grabStop(n, true, true); g.key(a); } else if (kind === 'picture') g.picture([a, b, c]); else if (g[kind]) g[kind](a, b); };
  const MediaDeviceInfo = sealed('MediaDeviceInfo', 'deviceId kind label groupId'), InputDeviceInfo = sealed('InputDeviceInfo', '', MediaDeviceInfo); MediaDeviceInfo.prototype.toJSON = { toJSON() { const { deviceId, kind, label, groupId } = this; return { deviceId, kind, label, groupId }; } }.toJSON; InputDeviceInfo.prototype.getCapabilities = { getCapabilities() { return {}; } }.getCapabilities; delete window.MediaDeviceInfo; delete window.InputDeviceInfo;
  // Without a permission a page only learns that there is something.
  const places = () => { const l = $.grabDevices(), out = [], seen = new Set(); for (let i = 0; i < l.length; i += 3) { if (l[i] === 'geolocation' || l[i] === 'clipboard') continue; const known = allowed || l[i + 2]; if (!known && seen.has(l[i])) continue; seen.add(l[i]); out.push(new (l[i] === 'audiooutput' ? MediaDeviceInfo : InputDeviceInfo)(S, { deviceId: known ? l[i + 1] : '', kind: l[i], label: l[i + 2], groupId: '' })); } return out; };

  // A stream in a `<video>` or `<audio>`.
  const shows = (e, m, stream) => {
    const turn = m.turn, left = () => m.turn !== turn || !m.film; let any = false, begun = false, picture = null, voice = null, blind = null, deaf = null; const play = () => { begun = true; if (!m.paused) $.film(e, 'play', 0); };
    const look = () => {
      if (left()) { stream[S].eyes.delete(look); blind && blind(); deaf && deaf(); blind = deaf = null; return; } const live = l => l.find(t => t.readyState === 'live') || null, p = e instanceof HTMLVideoElement ? live(stream.getVideoTracks()) : null, v = live(stream.getAudioTracks());
      if (p !== picture) { blind && blind(); picture = p; blind = p && p[S].from.listen(([planes, w, h, colors]) => { if (left()) { $.task(look); return; } if (any && m.paused || picture !== p) return; $.filmLive(e, planes, w, h, ...colors || []); if (!any) play(); any = true; }); }
      if (!p && v && !begun) { $.filmLive(e); play(); }
      if (v !== voice) { deaf && deaf(); deaf = null; voice = v; if (v && v[S].from.cable) { const c = new AudioContext(), n = new GainNode(c), moved = m.moved = () => { if (m.sink !== undefined) $.soundSpeaker(c[S].id, speakerOf(m.sink)); }; moved(); const src = c.createMediaStreamSource(new MediaStream([v])); src.connect(n).connect(c.destination); const t = setInterval(() => { if (left()) { look(); return; } n.gain.value = m.muted || m.paused || !v.enabled ? 0 : m.volume; }, 100); deaf = () => { clearInterval(t); c.close(); }; } }
    };
    (stream[S].eyes ||= new Set()).add(look); if (!stream.getTracks().length) { $.filmLive(e); } look();
  };
  [MediaStreamTrack, CanvasCaptureMediaStreamTrack, MediaStreamTrackEvent, MediaStream, BlobEvent, MediaRecorder].forEach(c => tagged(c));
  return { MediaStreamTrack, CanvasCaptureMediaStreamTrack, MediaStreamTrackEvent, MediaStream, BlobEvent, MediaRecorder, MediaDeviceInfo, InputDeviceInfo, captured, audible, shows, grab, places, GRABS };
};
const TELLS = Symbol(), streams = onDemand(streamKit, $.worker ? [] : ['MediaStreamTrack', 'CanvasCaptureMediaStreamTrack', 'MediaStreamTrackEvent', 'MediaStream', 'BlobEvent', 'MediaRecorder', ...$.secure ? ['MediaDeviceInfo', 'InputDeviceInfo'] : []]);
// Frames of a call that a script may change on their way, mostly to encrypt
// them. The page passes them on to the worker and back.
const turnKit = () => {
  const coded = (name, isVideo) => { const C = { [name]: class {
    constructor(k, s = undefined) { if (k === S) { hidden(this, S, s); return; } need(arguments, 1); if (!(k instanceof C)) throw new TypeError(`Failed to construct '${name}': parameter 1 is not of type '${name}'.`); const o = k[S], m = s && s.metadata; hidden(this, S, { ...o, id: 0, data: o.data.slice(0), meta: { ...o.meta, ...m } }); }
    getMetadata() { const m = this[S].meta; return { ...m, contributingSources: [...m.contributingSources], ...m.dependencies ? { dependencies: [...m.dependencies] } : {} }; }
    toString() { const { data, meta } = this[S]; return `${name}{rtpTimestamp: ${meta.rtpTimestamp}, size: ${data.byteLength} bytes${isVideo ? `, type: ${this[S].type}` : ''}}`; }
  } }[name]; getters(C.prototype, { ...isVideo ? { type() { return this[S].type; } } : {}, timestamp() { return this[S].meta.rtpTimestamp; } }); accessor(C.prototype, 'data', function () { return this[S].data; }, function (v) { if (!(v instanceof ArrayBuffer)) throw new TypeError(`Failed to set the 'data' property on '${name}': Failed to convert value to 'ArrayBuffer'.`); this[S].data = v; }); return tagged(C), C; };
  const RTCEncodedVideoFrame = coded('RTCEncodedVideoFrame', true), RTCEncodedAudioFrame = coded('RTCEncodedAudioFrame', false);
  // Both ends of the way through a script. `give` gets what comes out of it.
  const ends = give => {
    let c = null; const readable = new ReadableStream({ start(x) { c = x; } }, { highWaterMark: 0 });
    const writable = new WritableStream({ write(f) { if (!(f instanceof RTCEncodedVideoFrame || f instanceof RTCEncodedAudioFrame)) throw new TypeError('Invalid frame'); const s = f[S]; if (s.id) { const { id, data } = s; s.id = 0; give(id, data); } } });
    // Nobody reads: what is too old is of no use.
    return { readable, writable, take([id, video, type, data, meta]) { if (c.desiredSize > -300) c.enqueue(new (video ? RTCEncodedVideoFrame : RTCEncodedAudioFrame)(S, { id, type, data, meta })); } };
  };
  const kit = { RTCEncodedVideoFrame, RTCEncodedAudioFrame, ends };
  if (!$.worker) { class RTCRtpScriptTransform { constructor(worker, options = undefined, transfer = undefined) { const to = "Failed to construct 'RTCRtpScriptTransform': "; need(arguments, 1); if (!(worker instanceof Worker)) throw new TypeError(to + "parameter 1 is not of type 'Worker'."); const { port1, port2 } = new MessageChannel(); Worker.prototype.postMessage.call(worker, { [TURNING]: options, port: port2 }, [port2, ...transfer || []]); hidden(this, S, { used: false, post: (m, l) => port1.postMessage(m, l), on: null }); port1.onmessage = e => { if (this[S].on) this[S].on(e.data); }; } } tagged(RTCRtpScriptTransform); return { ...kit, RTCRtpScriptTransform }; }
  class RTCRtpScriptTransformer { constructor(k = undefined, s) { if (k !== S) illegal(); hidden(this, S, s); }
    generateKeyFrame(rid = undefined) { return this[S].asks('key', rid === undefined ? null : String(rid)); } sendKeyFrameRequest() { return this[S].asks('whole'); } }
  getters(RTCRtpScriptTransformer.prototype, { readable() { return this[S].readable; }, writable() { return this[S].writable; }, options() { return this[S].options; } });
  class RTCTransformEvent extends Event { constructor(...a) { if (!a[1] || !(a[1].transformer instanceof RTCRtpScriptTransformer)) illegal(); super(a[0]); this[S].transformer = a[1].transformer; } } getters(RTCTransformEvent.prototype, { transformer() { return this[S].transformer; } });
  const begin = (port, options) => {
    const waits = new Map(); let count = 0; const { readable, writable, take } = ends((id, data) => port.postMessage([id, data], [data])), asks = (what, x) => { const p = promise(); waits.set(++count, p); port.postMessage([what, count, x]); return p.promise; };
    port.onmessage = ({ data: m }) => { if (typeof m[0] === 'number') return take(m); const p = waits.get(m[1]); waits.delete(m[1]); if (m[0] === 'done') p.ok(m[2]); else p.no(new DOMException(m[2], 'InvalidStateError')); };
    return new RTCRtpScriptTransformer(S, { readable, writable, options, asks });
  };
  tagged(RTCRtpScriptTransformer); tagged(RTCTransformEvent); return { ...kit, RTCRtpScriptTransformer, RTCTransformEvent, begin };
};
const turns = onDemand(turnKit, $.worker ? $.worker[3] || $.worker[4] || $.worker[5] ? [] : ['RTCEncodedVideoFrame', 'RTCEncodedAudioFrame', 'RTCRtpScriptTransformer', 'RTCTransformEvent'] : ['RTCEncodedVideoFrame', 'RTCEncodedAudioFrame', 'RTCRtpScriptTransform']);
if (!$.worker) onDemand(() => $.rtcKit()({ turns, accessor, $, S, hidden, getters, tagged, illegal, need, handlers, trust, dispatch, promise, dictionary, streams, sealed, now }), ['RTCSessionDescription', 'RTCIceCandidate', 'RTCCertificate', 'RTCIceTransport', 'RTCDtlsTransport', 'RTCSctpTransport', 'RTCDataChannel', 'RTCRtpSender', 'RTCRtpReceiver', 'RTCRtpTransceiver', 'RTCDTMFSender', 'RTCTrackEvent', 'RTCDataChannelEvent', 'RTCPeerConnectionIceEvent', 'RTCPeerConnectionIceErrorEvent', 'RTCError', 'RTCErrorEvent', 'RTCDTMFToneChangeEvent', 'RTCStatsReport', 'RTCPeerConnection', 'webkitRTCPeerConnection']);
if (!$.worker) HTMLCanvasElement.prototype.captureStream = { captureStream(rate = undefined) { return streams('captured')(this, rate, arguments.length); } }.captureStream;

// ---- Pictures taken apart ----

const pictureKit = () => {
  const no = (m, name) => new DOMException(m, name), KINDS = /^image\/(png|apng|jpeg|jpg|gif|webp|avif)$/i;
  const ImageTrack = sealed('ImageTrack', 'animated frameCount repetitionCount selected'); delete window.ImageTrack;
  class ImageTrackList { constructor(k = undefined, s) { if (k !== S) illegal(); hidden(this, S, s); } get ready() { return this[S].ready.promise; } get length() { return this[S].all.length; } get selectedIndex() { return this[S].all.length ? 0 : -1; } get selectedTrack() { return this[S].all[0] || null; } }
  class ImageDecoder {
    constructor(o) {
      need(arguments, 1); const to = "Failed to construct 'ImageDecoder': "; for (const k of ['data', 'type']) if (!o || o[k] === undefined) throw new TypeError(to + `Failed to read the '${k}' property from 'ImageDecoderInit': Required member is undefined.`);
      const type = String(o.type).toLowerCase(), flows = o.data instanceof ReadableStream, b = flows ? null : view(o.data); if (!flows && !b) throw new TypeError(to + "The provided value is not of type '(ArrayBuffer or ArrayBufferView or ReadableStream)'."); if (b && !b.length) throw new TypeError(to + 'No image data provided');
      const s = { type, state: 'open', complete: !flows, data: b && b.slice(), all: [], ready: promise(), done: promise() }; hidden(this, S, s); s.list = new ImageTrackList(S, s);
      const begin = () => { const about = KINDS.test(type) && $.pictureAbout(s.data); if (!about) { s.state = 'failed'; s.ready.no(no('Failed to retrieve track metadata.', 'InvalidStateError')); return; } const [frameCount, times] = about; s.all = [new ImageTrack(S, { animated: frameCount > 1, frameCount, repetitionCount: frameCount > 1 ? times < 0 ? Infinity : times : 0, selected: true })]; s.ready.ok(); };
      if (!flows) $.task(() => { if (s.state !== 'open') return; begin(); s.done.ok(); }); else new Response(o.data).arrayBuffer().then(b => { if (s.state !== 'open') return; s.data = new Uint8Array(b); s.complete = true; begin(); s.done.ok(); }, e => { s.state = 'failed'; s.ready.no(e); s.done.no(e); });
    }
    get type() { return this[S].type; } get complete() { return this[S].complete; } get completed() { return this[S].done.promise; } get tracks() { return this[S].list; }
    async decode(o = undefined) {
      const s = this[S], i = o && o.frameIndex !== undefined ? o.frameIndex >>> 0 : 0; if (s.state === 'closed') throw no("Failed to execute 'decode' on 'ImageDecoder': The decoder has been closed.", 'InvalidStateError'); await s.ready.promise; if (s.state !== 'open') throw no("Failed to execute 'decode' on 'ImageDecoder': The decoder has been closed.", 'InvalidStateError'); if (i >= s.all[0].frameCount) throw new RangeError(`Frame index (${i}) is out of range.`);
      const got = await new Promise(ok => $.pictureFrame(s.data, i, (...a) => ok(a))); if (s.state !== 'open') throw no('Aborted by close.', 'AbortError'); if (!got[0]) throw no('Failed to decode frame.', 'EncodingError'); const [data, w, h, time, long, solid] = got, V = codecs('VideoFrame');
      return { complete: true, image: new V(S, { open: true, canvas: null, format: solid ? 'BGRX' : 'BGRA', data: new Uint8Array(data), w, h, vis: { x: 0, y: 0, w, h }, dw: w, dh: h, time, long: s.all[0].animated ? long : null, color: { primaries: 'bt709', transfer: 'iec61966-2-1', matrix: 'rgb', fullRange: true } }) };
    }
    reset() {} close() { const s = this[S]; if (s.state === 'closed') return; const e = no('Aborted by close.', 'AbortError'); s.state = 'closed'; s.data = null; s.all = []; s.ready.no(e); s.done.no(e); }
    static async isTypeSupported(t) { need(arguments, 1); return KINDS.test(String(t)); }
  }
  tagged(ImageDecoder); tagged(ImageTrackList); return { ImageDecoder, ImageTrack, ImageTrackList };
};
if ($.secure) onDemand(pictureKit, ['ImageDecoder', 'ImageTrack', 'ImageTrackList']);

// ---- Patterns for addresses ----

const patternKit = () => {
  const PARTS = ['protocol', 'username', 'password', 'hostname', 'port', 'pathname', 'search', 'hash'], PORTS = { http: '80', https: '443', ws: '80', wss: '443', ftp: '21', file: '' };
  const wrong = m => { throw new TypeError(`Failed to construct 'URLPattern': ${m}`); };
  const FIRST = /[$_\p{ID_Start}]/u, LATER = /[$_\u200c\u200d\p{ID_Continue}]/u, sign = (t, i) => i < t.length ? String.fromCodePoint(t.codePointAt(i)) : '';
  // The words of a pattern. Where it is not clear yet what belongs together, mistakes are only marked.
  const words = (t, loose) => {
    const out = []; let i = 0;
    const add = (type, value, to) => { out.push({ type, value, at: i }); i = to; }, bad = (m, c, to) => { if (!loose) wrong(m); add('bad', c, to); };
    while (i < t.length) {
      const c = sign(t, i), n = i + c.length;
      if (c === '*' || c === '{' || c === '}') add(c, c, n);
      else if (c === '+' || c === '?') add('mod', c, n);
      else if (c === '\\') { const e = sign(t, n); if (e) add('esc', e, n + e.length); else bad('Trailing escape character', c, n); }
      else if (c === ':') { let j = n; for (let d; (d = sign(t, j)) && (j === n ? FIRST : LATER).test(d); ) j += d.length; if (j === n) bad(`Missing parameter name at index ${i}`, c, n); else add('name', t.slice(n, j), j); }
      else if (c === '(') {
        let depth = 1, j = n;
        while (j < t.length && depth) {
          const d = t[j]; if (d > '\x7f' || j === n && d === '?') break;
          if (d === '\\') { if (j + 1 >= t.length || t[j + 1] > '\x7f') break; j += 2; continue; }
          if (d === ')') depth--; else if (d === '(') { if (t[j + 1] !== '?') break; depth++; }
          j++;
        }
        if (depth || j - 1 === n) bad(`Invalid group at index ${i}`, c, n); else add('re', t.slice(n, j - 1), j);
      } else add('char', c, n);
    }
    out.push({ type: 'end', value: '', at: t.length }); return out;
  };
  const quote = t => t.replace(/[.+*?^${}()[\]|/\\]/g, '\\$&'), escaped = t => t.replace(/[+*?:{}()\\]/g, '\\$&'), segmentOf = o => `[^${quote(o.delimiter)}]+?`;
  const parse = (t, o, encode) => {
    const w = words(t), parts = [], seen = new Set(), segment = segmentOf(o); let i = 0, next = 0, pending = '';
    const at = type => w[i] && w[i].type === type ? w[i++] : null, modifier = () => at('mod') || at('*');
    const flush = () => { if (pending) parts.push({ type: 'fixed', value: encode(pending), mod: '', name: '', prefix: '', suffix: '' }); pending = ''; };
    const text = () => { let r = '', x; while ((x = at('char') || at('esc'))) r += x.value; return r; };
    const add = (prefix, name, re, suffix, m) => {
      const mod = m ? m.value : ''; if (!name && !re && !mod) { pending += prefix; return; }
      flush(); if (!name && !re) { if (prefix) parts.push({ type: 'fixed', value: encode(prefix), mod, name: '', prefix: '', suffix: '' }); return; }
      const v = !re ? segment : re.type === '*' ? '.*' : re.value, type = v === segment ? 'segment' : v === '.*' ? 'full' : 'regexp', n = name ? name.value : String(next++);
      if (seen.has(n)) wrong(`Duplicate group name '${n}'`); seen.add(n); parts.push({ type, value: type === 'regexp' ? v : '', mod, name: n, prefix: encode(prefix), suffix: encode(suffix) });
    };
    for (;;) {
      const c = at('char'), name = at('name'), re = at('re') || (name ? null : at('*'));
      if (name || re) { let p = c ? c.value : ''; if (p && p !== o.prefix) { pending += p; p = ''; } flush(); add(p, name, re, '', modifier()); continue; }
      const f = c || at('esc'); if (f) { pending += f.value; continue; }
      if (at('{')) { const p = text(), n = at('name'), r = at('re') || (n ? null : at('*')), s = text(); if (!at('}')) wrong('Missing closing brace'); add(p, n, r, s, modifier()); continue; }
      flush(); if (!at('end')) wrong(`Unexpected '${w[i].value}' at index ${w[i].at}`); return parts;
    }
  };
  const compile = (t, encode, o, flags) => {
    const parts = parse(t, o, encode), names = []; let r = '^', s = '';
    for (const p of parts) {
      if (p.type === 'fixed') { r += p.mod ? `(?:${quote(p.value)})${p.mod}` : quote(p.value); continue; }
      names.push(p.name); const v = p.type === 'segment' ? segmentOf(o) : p.type === 'full' ? '.*' : p.value, [a, b] = [quote(p.prefix), quote(p.suffix)], once = p.mod === '' || p.mod === '?';
      r += !a && !b ? once ? `(${v})${p.mod}` : `((?:${v})${p.mod})` : once ? `(?:${a}(${v})${b})${p.mod}` : `(?:${a}((?:${v})(?:${b}${a}(?:${v}))*)${b})${p.mod === '*' ? '?' : ''}`;
    }
    parts.forEach((p, i) => {
      if (p.type === 'fixed') { s += p.mod ? `{${escaped(p.value)}}${p.mod}` : escaped(p.value); return; }
      const own = !/^\d/.test(p.name), last = parts[i - 1], next = parts[i + 1]; let group = p.suffix !== '' || p.prefix !== '' && p.prefix !== o.prefix;
      if (!group && own && p.type === 'segment' && !p.mod && next && !next.prefix && !next.suffix) group = next.type === 'fixed' ? LATER.test(sign(next.value, 0)) : /^\d/.test(next.name);
      if (!group && !p.prefix && last && last.type === 'fixed' && o.prefix && last.value.endsWith(o.prefix)) group = true;
      s += (group ? '{' : '') + escaped(p.prefix) + (own ? ':' + p.name : '');
      s += p.type === 'regexp' ? `(${p.value})` : p.type === 'segment' ? own ? '' : `(${segmentOf(o)})` : !own && (!last || last.type === 'fixed' || last.mod || group || p.prefix) ? '*' : '(.*)';
      if (p.type === 'segment' && own && p.suffix && LATER.test(sign(p.suffix, 0))) s += '\\';
      s += escaped(p.suffix) + (group ? '}' : '') + p.mod;
    });
    let re; try { re = new RegExp(r + '$', flags); } catch (e) { wrong(`The pattern '${t}' has an invalid regular expression`); }
    return { text: s, re, names, custom: parts.some(p => p.type === 'regexp') };
  };
  const via = (k, v) => { const u = new URL('https://d.invalid/'); u[k] = v; return u[k]; };
  const ENCODE = {
    protocol: v => { try { return v && new URL(v + '://d.invalid/').protocol.slice(0, -1); } catch (e) { return wrong(`Invalid protocol '${v}'`); } },
    username: v => v && via('username', v), password: v => v && via('password', v),
    hostname: v => { if (!v || /^[[\]0-9a-f:]*$/i.test(v) && /[[\]:]/.test(v)) return v.toLowerCase(); if (/[\0\t\n\r #/:<>?@[\\\]^|%]/.test(v)) wrong(`Invalid hostname '${v}'`); try { return new URL(`https://${v}/`).hostname; } catch (e) { return wrong(`Invalid hostname '${v}'`); } },
    port: v => { if (!/^\d*$/.test(v) || +v > 65535) wrong(`Invalid port '${v}'`); return v && String(+v); },
    pathname: v => { if (!v) return v; const slash = v[0] === '/', p = via('pathname', slash ? v : '/-' + v); return slash ? p : p.slice(2); },
    opaque: v => { try { return v && new URL('data:' + v).pathname; } catch (e) { return wrong(`Invalid pathname '${v}'`); } },
    search: v => v && via('search', v).slice(1), hash: v => v && via('hash', v).slice(1),
  };
  const PLAIN = { delimiter: '', prefix: '' }, HOST = { delimiter: '.', prefix: '' }, PATH = { delimiter: '/', prefix: '/' };
  const isSpecial = c => Object.keys(PORTS).some(s => c.re.test(s));
  // Takes an address apart that is a pattern as a whole.
  const split = t => {
    const w = words(t, true), r = {}; let i = 0, start = 0, step = 1, state = 'init', depth = 0, brackets = 0, special = false;
    const is = (k, v) => !!w[k] && w[k].value === v && /^(char|esc|bad)$/.test(w[k].type), query = () => is(i, '?') || w[i].value === '?' && (i === 0 || !/^(name|re|\}|\*)$/.test(w[i - 1].type));
    const back = s => { i = start; step = 0; if (s) state = s; };
    const go = (to, skip) => {
      if (!/^(init|authority|done)$/.test(state)) r[state] = t.slice(w[start].at, w[i].at);
      if (state !== 'init' && to !== 'done') {
        const early = /^(protocol|authority|username|password)$/.test(state), host = early || /^(hostname|port)$/.test(state);
        if (early && /^(port|pathname|search|hash)$/.test(to) && r.hostname === undefined) r.hostname = '';
        if (host && /^(search|hash)$/.test(to) && r.pathname === undefined) r.pathname = special ? '/' : '';
        if ((host || state === 'pathname') && to === 'hash' && r.search === undefined) r.search = '';
      }
      state = to; i += skip; start = i; step = 0;
    };
    const rest = path => { if (path && is(i, '/')) go('pathname', 0); else if (query()) go('search', 1); else if (is(i, '#')) go('hash', 1); };
    for (; i < w.length; i += step) {
      step = 1;
      if (w[i].type === 'end') {
        if (state === 'init') { back(); if (is(i, '#')) go('hash', 1); else if (query()) go('search', 1); else go('pathname', 0); continue; }
        if (state === 'authority') { back('hostname'); continue; }
        go('done', 0); break;
      }
      if (w[i].type === '{') { depth++; continue; }
      if (depth) { if (w[i].type !== '}') continue; depth--; }
      if (state === 'init') { if (is(i, ':')) back('protocol'); }
      else if (state === 'protocol') { if (is(i, ':')) { special = isSpecial(compile(t.slice(w[start].at, w[i].at), ENCODE.protocol, PLAIN, 'v')); const slashes = is(i + 1, '/') && is(i + 2, '/'); go(slashes || special ? 'authority' : 'pathname', slashes ? 3 : 1); } }
      else if (state === 'authority') { if (is(i, '@')) back('username'); else if (is(i, '/') || query() || is(i, '#')) back('hostname'); }
      else if (state === 'username') { if (is(i, ':')) go('password', 1); else if (is(i, '@')) go('hostname', 1); }
      else if (state === 'password') { if (is(i, '@')) go('hostname', 1); }
      else if (state === 'hostname') { if (is(i, '[')) brackets++; else if (is(i, ']')) brackets--; else if (is(i, ':') && !brackets) go('port', 1); else rest(true); }
      else if (state === 'port') rest(true); else if (state === 'pathname') rest(false); else if (state === 'search' && is(i, '#')) go('hash', 1);
    }
    if (r.hostname !== undefined && r.port === undefined) r.port = ''; return r;
  };
  // Fills in from the base address what comes before the first part that is given.
  const complete = (init, isPattern) => {
    const r = {}, given = k => init[k] !== undefined, keep = v => isPattern ? escaped(v) : v; let base = null;
    if (given('baseURL')) {
      try { base = new URL(String(init.baseURL)); } catch (e) { wrong(`Invalid baseURL '${init.baseURL}'.`); }
      const missing = (...k) => !k.some(given);
      if (missing('protocol')) r.protocol = keep(base.protocol.slice(0, -1));
      if (!isPattern && missing('protocol', 'hostname', 'port', 'username')) { r.username = base.username; if (missing('password')) r.password = base.password; }
      if (missing('protocol', 'hostname')) r.hostname = keep(base.hostname);
      if (missing('protocol', 'hostname', 'port')) r.port = base.port;
      if (missing('protocol', 'hostname', 'port', 'pathname')) r.pathname = keep(base.pathname);
      if (missing('protocol', 'hostname', 'port', 'pathname', 'search')) r.search = keep(base.search.slice(1));
      if (missing('protocol', 'hostname', 'port', 'pathname', 'search', 'hash')) r.hash = keep(base.hash.slice(1));
    }
    for (const k of PARTS) if (given(k)) r[k] = String(init[k]);
    if (given('protocol')) r.protocol = r.protocol.replace(/:$/, ''); if (given('search')) r.search = r.search.replace(/^\?/, ''); if (given('hash')) r.hash = r.hash.replace(/^#/, '');
    if (given('pathname') && base && !(r.pathname[0] === '/' || isPattern && /^(\\\/|\{\/)/.test(r.pathname))) { const p = keep(base.pathname), at = p.lastIndexOf('/'); if (at >= 0) r.pathname = p.slice(0, at + 1) + r.pathname; }
    if (!isPattern) for (const k in r) if (given(k)) r[k] = ENCODE[k === 'pathname' && r.protocol && !(r.protocol in PORTS) ? 'opaque' : k](r[k]);
    return r;
  };
  class URLPattern {
    constructor(input = {}, base = undefined, options = undefined) {
      if (base !== null && typeof base === 'object') { options = base; base = undefined; }
      let init;
      if (typeof input === 'object' && input !== null) { if (base !== undefined) wrong('A baseURL is not allowed when input is a dictionary.'); init = input; }
      else { init = split(String(input)); if (base === undefined && init.protocol === undefined) wrong('A base URL must be provided for a relative constructor string.'); if (base !== undefined) init.baseURL = String(base); }
      const v = complete(init, true), flags = options && options.ignoreCase ? 'vi' : 'v', all = {};
      for (const k of PARTS) if (v[k] === undefined) v[k] = '*'; if (v.protocol in PORTS && PORTS[v.protocol] === v.port) v.port = '';
      for (const k of PARTS) all[k] = k === 'hostname' ? compile(v[k], ENCODE[k], HOST, 'v') : k === 'pathname' ? isSpecial(all.protocol) ? compile(v[k], ENCODE[k], PATH, flags) : compile(v[k], ENCODE.opaque, PLAIN, flags) : compile(v[k], ENCODE[k], PLAIN, k === 'search' || k === 'hash' ? flags : 'v');
      hidden(this, S, all);
    }
    exec(input = {}, base = undefined) {
      const inputs = [input]; let v;
      if (typeof input === 'object' && input !== null) { if (base !== undefined) throw new TypeError("Failed to execute 'exec' on 'URLPattern': A baseURL is not allowed when input is a dictionary."); try { v = complete(input, false); } catch (e) { return null; } }
      else { inputs[0] = String(input); if (base !== undefined) inputs.push(String(base)); let u; try { u = new URL(inputs[0], base); } catch (e) { return null; } v = { protocol: u.protocol.slice(0, -1), username: u.username, password: u.password, hostname: u.hostname, port: u.port, pathname: u.pathname, search: u.search.slice(1), hash: u.hash.slice(1) }; }
      const out = { inputs };
      for (const k of PARTS) { const c = this[S][k], text = v[k] ?? '', m = c.re.exec(text); if (!m) return null; const groups = {}; c.names.forEach((n, i) => { groups[n] = m[i + 1]; }); out[k] = { input: text, groups }; }
      return out;
    }
    test(input = {}, base = undefined) { return this.exec(input, base) !== null; }
    get hasRegExpGroups() { return PARTS.some(k => this[S][k].custom); }
  }
  for (const k of PARTS) getters(URLPattern.prototype, { [k]() { return this[S][k].text; } });
  tagged(URLPattern); return { URLPattern };
};
onDemand(patternKit, ['URLPattern']);

// ---- Cookies one by one ----

const cookieKit = () => {
  class CookieChangeEvent extends Event { constructor(type, o = {}) { super(type, o); const { changed = [], deleted = [] } = o || {}; Object.assign(this[S], { changed: Object.freeze([...changed]), deleted: Object.freeze([...deleted]) }); } } fields(CookieChangeEvent, 'changed deleted');
  const CookieStore = sealed('CookieStore', ''); Object.setPrototypeOf(CookieStore.prototype, EventTarget.prototype); handlers(CookieStore.prototype, 'change');
  const store = new CookieStore(S, {}); hidden(store, LISTENERS, {});
  const all = () => doc.cookie.split('; ').filter(Boolean).map(c => { const i = c.indexOf('='); return i < 0 ? { name: '', value: c } : { name: c.slice(0, i), value: c.slice(i + 1) }; });
  const wanted = (o, what) => { if (o !== null && typeof o === 'object') { if (o.name === undefined && o.url === undefined && what === 'get') throw new TypeError("Failed to execute 'get' on 'CookieStore': CookieStoreGetOptions must not be empty"); if (o.url !== undefined && $.url(String(o.url), doc.baseURI)?.[0].split('#')[0] !== doc.URL.split('#')[0]) throw new TypeError(`Failed to execute '${what}' on 'CookieStore': URL must match the document URL`); return o.name; } return o; };
  const put = async (what, o) => {
    const fail = m => { throw new TypeError(`Failed to execute '${what}' on 'CookieStore': ${m}`); }, { name, value, expires = null, domain = null, path = '/', sameSite = 'strict', partitioned = false } = o;
    if (/[;\x00-\x08\x0a-\x1f\x7f=]/.test(name)) fail(name.includes('=') ? "Cookie name cannot contain '='" : 'Cookie name contains invalid characters'); if (/[;\x00-\x08\x0a-\x1f\x7f]/.test(value)) fail("Cookie value contains invalid characters"); if (!name && value.includes('=')) fail("Cookie value cannot contain '=' if the name is empty"); if (!name && !value) fail('Cookie name and value both cannot be empty');
    if (domain !== null && String(domain).startsWith('.')) fail('Cookie domain cannot start with "."'); if (!String(path).startsWith('/')) fail('Cookie path must start with "/"');
    const before = all(); doc.cookie = `${name}=${value}; path=${path}; samesite=${sameSite}` + ($.secure ? '; secure' : '') + (domain === null ? '' : `; domain=${domain}`) + (expires === null ? '' : `; expires=${new Date(+expires).toUTCString()}`) + (partitioned ? '; partitioned' : '');
    const was = before.find(c => c.name === name), now = all().find(c => c.name === name);
    if (now ? !was || was.value !== now.value : was) $.task(() => dispatch(store, trust(new CookieChangeEvent('change', now ? { changed: [now] } : { deleted: [{ name }] })), true));
  };
  Object.assign(CookieStore.prototype, {
    async get(o) { need(arguments, 1); const n = wanted(o, 'get'), l = all(); return (n === undefined ? l[0] : l.find(c => c.name === String(n))) || null; },
    async getAll(o = undefined) { const n = wanted(o, 'getAll'), l = all(); return n === undefined ? l : l.filter(c => c.name === String(n)); },
    async set(o, value = undefined) { need(arguments, 1); return put('set', o !== null && typeof o === 'object' ? { ...o, name: String(o.name), value: String(o.value) } : { name: String(o), value: String(value) }); },
    async delete(o) { need(arguments, 1); const { name, domain = null, path = '/' } = o !== null && typeof o === 'object' ? o : { name: o }; return put('delete', { name: String(name), value: 'x', domain, path, expires: 0 }); },
  });
  tagged(CookieChangeEvent); return { CookieChangeEvent, CookieStore, cookieStore: store };
};
if ($.secure && !$.worker) onDemand(cookieKit, ['CookieChangeEvent', 'CookieStore', 'cookieStore']);

// ---- Passkeys ----

const passKit = () => {
  const Credential = sealed('Credential', 'id type'), PublicKeyCredential = sealed('PublicKeyCredential', 'rawId response authenticatorAttachment', Credential);
  const AuthenticatorResponse = sealed('AuthenticatorResponse', 'clientDataJSON'), AuthenticatorAttestationResponse = sealed('AuthenticatorAttestationResponse', 'attestationObject', AuthenticatorResponse), AuthenticatorAssertionResponse = sealed('AuthenticatorAssertionResponse', 'authenticatorData signature userHandle', AuthenticatorResponse);
  const no = (m, name) => new DOMException(m, name), DENIED = 'The operation either timed out or was not allowed. See: https://www.w3.org/TR/webauthn-2/#sctn-privacy-considerations-client.';
  const to64 = b => $.toBase64(new Uint8Array(b)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  // Objects with options: what is read, how, and what it is if it is missing. The place of a mistake is in the message.
  const MUST = Symbol(), of = (name, all, from) => (o, at) => {
    if (o === undefined || o === null) o = {}; else if (typeof o !== 'object' && typeof o !== 'function') throw new TypeError(`${at}The provided value is not of type '${name}'.`);
    const out = from ? from(o, at) : {}; for (const k in all) { const [to, usual] = all[k], v = o[k], here = `${at}Failed to read the '${k}' property from '${name}': `; if (v !== undefined) out[k] = to(v, here); else if (usual === MUST) throw new TypeError(here + 'Required member is undefined.'); else if (usual !== undefined) out[k] = typeof usual === 'function' ? usual() : usual; } return out;
  };
  const text = v => String(v), yes = v => !!v, long = v => v | 0, time = v => v >>> 0, any = v => v, list = to => (v, at) => { if (v === null || typeof v !== 'object' || typeof v[Symbol.iterator] !== 'function') throw new TypeError(at + 'The provided value cannot be converted to a sequence.'); return Array.from(v, x => to(x, at)); };
  const bytes = (v, at) => { if (!(v instanceof ArrayBuffer) && !ArrayBuffer.isView(v)) throw new TypeError(at + "The provided value is not of type '(ArrayBuffer or ArrayBufferView)'."); return (v instanceof ArrayBuffer ? new Uint8Array(v) : new Uint8Array(v.buffer, v.byteOffset, v.byteLength)).slice().buffer; };
  const signal = (v, at) => { if (!(v instanceof AbortSignal)) throw new TypeError(at + "Failed to convert value to 'AbortSignal'."); return v; };
  const mediation = (v, at) => { if (!['silent', 'optional', 'conditional', 'required'].includes(v = String(v))) throw new TypeError(`${at}The provided value '${v}' is not a valid enum value of type CredentialMediationRequirement.`); return v; };
  const known = data => of('PublicKeyCredentialDescriptor' + (data === bytes ? '' : 'JSON'), { id: [data, MUST], transports: [list(text)], type: [text, MUST] });
  const entity = of('PublicKeyCredentialEntity', { name: [text, MUST] }), chosen = of('AuthenticatorSelectionCriteria', { authenticatorAttachment: [text], requireResidentKey: [yes, false], residentKey: [text], userVerification: [text, 'preferred'] }), kinds = list(of('PublicKeyCredentialParameters', { alg: [long, MUST], type: [text, MUST] })), site = of('PublicKeyCredentialRpEntity', { id: [text] }, entity);
  const none = () => [], making = (json, data, extensions) => of('PublicKeyCredentialCreationOptions' + json, { attestation: [text, 'none'], authenticatorSelection: [chosen], challenge: [data, MUST], excludeCredentials: [list(known(data)), none], extensions: [extensions], hints: [list(text), none], pubKeyCredParams: [kinds, MUST], rp: [site, MUST], timeout: [time], user: [of('PublicKeyCredentialUserEntity' + json, { displayName: [text, MUST], id: [data, MUST] }, entity), MUST] });
  const asking = (json, data, extensions) => of('PublicKeyCredentialRequestOptions' + json, { allowCredentials: [list(known(data)), none], challenge: [data, MUST], extensions: [extensions], hints: [list(text), none], rpId: [text], timeout: [time], userVerification: [text, 'preferred'] });
  const making_ = making('', bytes, any), asking_ = asking('', bytes, any);
  const how = { mediation: [mediation, 'optional'] }, MAKE = of('CredentialCreationOptions', { federated: [any], ...how, password: [any], publicKey: [making_], signal: [signal] }), ASK = of('CredentialRequestOptions', { federated: [any], ...how, password: [any], publicKey: [asking_], signal: [signal] });
  const WAYS = ['usb', 'nfc', 'ble', '', 'internal', 'hybrid', 'smart-card'], numbered = l => l.filter(k => k.type === 'public-key').flatMap(k => [k.id, (k.transports || []).reduce((n, t) => t && WAYS.includes(t) ? n | 1 << WAYS.indexOf(t) : n, 0)]), level = v => ({ discouraged: 0, required: 2 })[v] ?? 1;
  let busy = false;
  const ask = (what, o, domain, args) => new Promise((ok, bad) => {
    if (busy) throw no('A request is already pending.', 'OperationError');
    if (location.ancestorOrigins.some(x => x !== location.origin)) throw no(`The 'publickey-credentials-${what}' feature is not enabled in this document. Permissions Policy may be used to delegate Web Authentication capabilities to cross-origin child frames.`, 'NotAllowedError');
    if (!$.keyMay(domain)) throw no('The relying party ID is not a registrable domain suffix of, nor equal to the current domain. Subsequently, an attempt to fetch the .well-known/webauthn resource of the claimed RP ID failed.', 'SecurityError');
    const s = o.signal, end = () => { busy = false; if (s) s.removeEventListener('abort', stop); }, got = o.mediation === 'conditional' ? [] : $.grabKey(domain, ...args); let n = 0;
    const stop = () => { end(); if (n) { $.grabStop(n, true, true); streams('GRABS').delete(n); } bad(s.reason); }; if (s) s.addEventListener('abort', stop);
    // It would offer keys while the user writes a name. We have none to offer, so it waits, as others do then.
    if (o.mediation === 'conditional') return;
    if (!got) { end(); throw no(DENIED, 'NotAllowedError'); }
    busy = true; n = got[0]; streams('GRABS').set(n, { key(l) { end(); ok(l); }, bad(name) { streams('GRABS').delete(n); end(); bad(name === 'InvalidStateError' ? no('The user attempted to register an authenticator that contains one of the credentials already registered with the relying party.', name) : name === 'NotSupportedError' ? no('None of the algorithms specified in `pubKeyCredParams` are supported by this device.', name) : no(DENIED, 'NotAllowedError')); } });
  });
  const result = (id, inside, response, extensions) => new PublicKeyCredential(S, { id: to64(id), type: 'public-key', rawId: id, response, authenticatorAttachment: inside ? 'platform' : 'cross-platform', extensions });
  const container = new (sealed('CredentialsContainer', ''))(S, {}), before = o => { if (o.signal && o.signal.aborted) throw o.signal.reason; }, other = o => o.password !== undefined || o.federated !== undefined;
  Object.assign(CredentialsContainer.prototype, {
    async create(o = undefined) {
      o = MAKE(o, "Failed to execute 'create' on 'CredentialsContainer': "); const k = o.publicKey; if (!k || other(o)) throw no("Only exactly one of 'password', 'federated', and 'publicKey' credential types are currently supported.", 'NotSupportedError'); before(o);
      if (k.user.id.byteLength > 64) throw new TypeError('User handle exceeds 64 bytes.'); const l = k.pubKeyCredParams.filter(p => p.type === 'public-key').map(p => p.alg); if (k.pubKeyCredParams.length && !l.length) throw no('Required parameters missing in `options.publicKey`.', 'NotSupportedError');
      const c = k.authenticatorSelection || { requireResidentKey: false }, kept = { discouraged: 0, preferred: 1, required: 2 }[c.residentKey] ?? (c.requireResidentKey ? 2 : 0), domain = k.rp.id ?? location.hostname;
      const [id, client, data, , , ways, inside, resident] = await ask('create', o, domain, [k.challenge, k.timeout ?? 3e5, { platform: 1, 'cross-platform': 2 }[c.authenticatorAttachment] ?? 0, level(c.userVerification), numbered(k.excludeCredentials), k.rp.name, k.user.id, k.user.name, k.user.displayName, l.length ? l : [-7, -257], kept]);
      const [alg, key] = $.keyPublic(data) || [0, null]; return result(id, inside, new AuthenticatorAttestationResponse(S, { clientDataJSON: client, attestationObject: $.keyAttested(data), data, ways, alg, key }), k.extensions && k.extensions.credProps ? { credProps: resident === null ? {} : { rk: resident } } : {});
    },
    async get(o = undefined) {
      o = ASK(o, "Failed to execute 'get' on 'CredentialsContainer': "); const k = o.publicKey; if (!k && !other(o)) throw no('No credential type was specified in the request.', 'NotSupportedError'); before(o); if (!k) return null;
      const [id, client, authenticatorData, signature, userHandle, , inside] = await ask('get', o, k.rpId ?? location.hostname, [k.challenge, k.timeout ?? 3e5, 0, level(k.userVerification), numbered(k.allowCredentials)]);
      return result(id, inside, new AuthenticatorAssertionResponse(S, { clientDataJSON: client, authenticatorData, signature, userHandle }), {});
    },
    async store(c) { if (!arguments.length) throw new TypeError("Failed to execute 'store' on 'CredentialsContainer': 1 argument required, but only 0 present."); if (!(c instanceof Credential)) throw new TypeError("Failed to execute 'store' on 'CredentialsContainer': parameter 1 is not of type 'Credential'."); throw no('Store operation not permitted for PublicKey credentials.', 'NotSupportedError'); },
    async preventSilentAccess() {},
  });
  Object.assign(AuthenticatorAttestationResponse.prototype, { getAuthenticatorData() { return this[S].data; }, getPublicKey() { return this[S].key; }, getPublicKeyAlgorithm() { return this[S].alg; }, getTransports() { return [...this[S].ways]; } });
  Object.assign(PublicKeyCredential.prototype, {
    getClientExtensionResults() { return structuredClone(this[S].extensions); },
    toJSON() {
      const r = this.response, made = r instanceof AuthenticatorAttestationResponse, response = { clientDataJSON: to64(r.clientDataJSON) }, out = { authenticatorAttachment: this.authenticatorAttachment, clientExtensionResults: this.getClientExtensionResults(), id: this.id, rawId: this.id, response, type: this.type };
      if (made) { Object.assign(response, { attestationObject: to64(r.attestationObject), authenticatorData: to64(r.getAuthenticatorData()), publicKeyAlgorithm: r.getPublicKeyAlgorithm(), transports: r.getTransports() }); if (r.getPublicKey()) response.publicKey = to64(r.getPublicKey()); } else { Object.assign(response, { authenticatorData: to64(r.authenticatorData), signature: to64(r.signature) }); if (r.userHandle) response.userHandle = to64(r.userHandle); } return out;
    },
  });
  // Texts instead of bytes, as servers send them.
  const from64 = name => v => { v = String(v); if (!/^[\w-]*$/.test(v) || v.length % 4 === 1) throw name; return Uint8Array.from(atob(v.replace(/-/g, '+').replace(/_/g, '/')), c => c.charCodeAt(0)).buffer; };
  const NOTHING = {}, extensions = e => ({ ...e, enforceCredentialProtectionPolicy: !!Object(e).enforceCredentialProtectionPolicy });
  const parsed = (own, make) => { const f = { [own](o) { const at = `Failed to execute '${own}' on 'PublicKeyCredential': `; if (!arguments.length) throw new TypeError(at + '1 argument required, but only 0 present.'); try { return make(o, at); } catch (x) { if (x !== NOTHING) throw x; for (const k of ['challenge', 'user', 'excludeCredentials', 'allowCredentials']) { const v = Object(o)[k], bad = v => { try { from64(NOTHING)(v); } catch { return true; } }; if (k === 'challenge' && bad(v)) throw no(`${at}'challenge' contains invalid base64url data`, 'EncodingError'); if (k === 'user' && v && bad(v.id)) throw no(`${at}'user' contains PublicKeyCredentialUserEntityJSON with invalid base64url data in 'id'`, 'EncodingError'); if (Array.isArray(v) && v.some(d => bad(d.id))) throw no(`${at}'${k}' contains PublicKeyCredentialDescriptorJSON with invalid base64url data in 'id'`, 'EncodingError'); } throw no(at + 'invalid base64url data', 'EncodingError'); } } }[own]; return f; };
  const kept = () => $.keyKept();
  Object.assign(PublicKeyCredential, {
    async getClientCapabilities() { const here = kept(); return { conditionalCreate: false, conditionalGet: false, 'extension:credProps': true, passkeyPlatformAuthenticator: here, relatedOrigins: false, signalAllAcceptedCredentials: false, signalCurrentUserDetails: false, signalUnknownCredential: false, userVerifyingPlatformAuthenticator: here }; },
    async isConditionalMediationAvailable() { return false; }, async isUserVerifyingPlatformAuthenticatorAvailable() { return kept(); },
    parseCreationOptionsFromJSON: parsed('parseCreationOptionsFromJSON', making('JSON', from64(NOTHING), extensions)), parseRequestOptionsFromJSON: parsed('parseRequestOptionsFromJSON', asking('JSON', from64(NOTHING), extensions)),
  });
  return { Credential, PublicKeyCredential, AuthenticatorResponse, AuthenticatorAttestationResponse, AuthenticatorAssertionResponse, CredentialsContainer, container };
};
if ($.secure && !$.worker) { const keys = onDemand(passKit, ['Credential', 'PublicKeyCredential', 'AuthenticatorResponse', 'AuthenticatorAttestationResponse', 'AuthenticatorAssertionResponse', 'CredentialsContainer']); getters(Navigator.prototype, { credentials: () => keys('container') }); }

// ---- Values of styles as objects ----

const valueKit = () => {
  // The units by what they measure, with how many of the first one they are.
  const UNITS = { length: { px: 1, cm: 96 / 2.54, mm: 96 / 25.4, q: 96 / 101.6, in: 96, pt: 4 / 3, pc: 16 }, angle: { deg: 1, grad: 0.9, rad: 180 / Math.PI, turn: 360 }, time: { s: 1, ms: 0.001 }, frequency: { hz: 1, khz: 1000 }, resolution: { dppx: 1, x: 1, dpi: 1 / 96, dpcm: 2.54 / 96 }, flex: { fr: 1 }, percent: { percent: 1 }, number: { number: 1 } };
  const RELATIVE = 'em rem ex rex ch rch ic ric cap rcap lh rlh vw svw lvw dvw vh svh lvh dvh vi svi lvi dvi vb svb lvb dvb vmin svmin lvmin dvmin vmax svmax lvmax dvmax cqw cqh cqi cqb cqmin cqmax'.split(' '), KINDS = {};
  for (const k in UNITS) for (const u in UNITS[k]) KINDS[u] = [k, UNITS[k][u]]; for (const u of RELATIVE) KINDS[u] = ['length', 0];
  const BASE = { length: 'px', angle: 'deg', time: 's', frequency: 'hz', resolution: 'dppx', flex: 'fr', percent: 'percent', number: 'number' };
  const dom = (m, name = 'SyntaxError') => { throw new DOMException(m, name); }, no = (m, C = TypeError) => { throw new C(m); }, round = v => String(+v.toPrecision(6) === 0 ? 0 : +v.toPrecision(6));
  class CSSStyleValue {
    constructor() { if (new.target === CSSStyleValue) illegal(CSSStyleValue); }
    toString() { return this[S].text; }
    static parse(name, text) { need(arguments, 2); return parsed(this, name, text, 'parse')[0]; }
    static parseAll(name, text) { need(arguments, 2); return parsed(this, name, text, 'parseAll'); }
  }
  const plain = text => { const v = Object.create(CSSStyleValue.prototype); hidden(v, S, { text }); return v; };
  const amount = v => typeof v === 'number' ? new CSSUnitValue(v, 'number') : v instanceof CSSNumericValue ? v : no('The given value is not a CSSNumericValue.');
  // The powers of what is measured, of which plain numbers have none.
  const kindOf = v => {
    if (v instanceof CSSUnitValue) { const k = KINDS[v.unit][0]; return k === 'number' ? {} : { [k]: 1 }; }
    if (v instanceof CSSMathNegate) return kindOf(v.value); if (v instanceof CSSMathInvert) { const t = kindOf(v.value), r = {}; for (const k in t) r[k] = -t[k]; return r; }
    if (v instanceof CSSMathProduct) { const r = {}; for (const x of v.values) { const t = kindOf(x); for (const k in t) if (!(r[k] = (r[k] || 0) + t[k])) delete r[k]; } return r; }
    const all = v instanceof CSSMathClamp ? [v.lower, v.value, v.upper] : [...v.values]; return all.map(kindOf).reduce(together);
  };
  // What the sum of two is; percentages adapt to the other.
  const together = (a, b) => {
    if (!a || !b) return null; const { hint: h, ...f } = a, { hint: g, ...e } = b, same = (x, y) => Object.keys(x).length === Object.keys(y).length && Object.keys(x).every(k => x[k] === y[k]); if (same(f, e)) return h || !g ? a : b; if (h && g && h !== g) return null;
    const free = t => { const { percent = 0, ...r } = t, k = Object.keys(r); return [percent, r, k]; }, [p, x, k] = free(f), [q, y, l] = free(e); if (!p && !q) return null;
    const hint = h || g || k[0] || l[0]; if (!hint) return null; const full = (r, n) => { const o = { ...r }; if (n) o[hint] = (o[hint] || 0) + n; return o; }; return same(full(x, p), full(y, q)) ? { ...full(x, p), hint } : null;
  };
  const checked = (v, l) => { if (!l.map(kindOf).reduce(together)) no('Incompatible types'); return v; };
  class CSSNumericValue extends CSSStyleValue {
    constructor() { if (new.target === CSSNumericValue) illegal(CSSNumericValue); super(); }
    add(...v) { const all = [this, ...v.map(amount)]; if (all.every(x => x instanceof CSSUnitValue && x.unit === this.unit)) return new CSSUnitValue(all.reduce((n, x) => n + x.value, 0), this.unit); return new CSSMathSum(...flat(all, CSSMathSum)); }
    sub(...v) { return this.add(...v.map(x => minus(amount(x)))); }
    mul(...v) {
      const all = [this, ...v.map(amount)];
      if (all.every(x => x instanceof CSSUnitValue)) { const other = all.filter(x => x.unit !== 'number'); if (other.length < 2) return new CSSUnitValue(all.reduce((n, x) => n * x.value, 1), other.length ? other[0].unit : 'number'); }
      return new CSSMathProduct(...flat(all, CSSMathProduct));
    }
    div(...v) { return this.mul(...v.map(x => under(amount(x)))); }
    min(...v) { return extreme([this, ...v.map(amount)], CSSMathMin, Math.min); }
    max(...v) { return extreme([this, ...v.map(amount)], CSSMathMax, Math.max); }
    equals(...v) { return v.every(x => alike(this, amount(x))); }
    to(unit) {
      unit = String(unit).toLowerCase(); const k = KINDS[unit]; if (!k) dom("Failed to execute 'to' on 'CSSNumericValue': Invalid unit for conversion");
      const s = sumOf(this); if (!s || s.length !== 1) no("Failed to execute 'to' on 'CSSNumericValue': Cannot convert to a single unit"); const r = asUnit(s[0]), n = r && converted(r, unit); return n || no(`Failed to execute 'to' on 'CSSNumericValue': Cannot convert to ${unit}`);
    }
    toSum(...units) {
      const s = sumOf(this), bad = () => no("Failed to execute 'toSum' on 'CSSNumericValue': Invalid value for conversion"); if (!s) bad(); let l = s.map(asUnit); if (l.some(x => !x)) bad();
      if (!units.length) return new CSSMathSum(...l.sort((a, b) => a.unit < b.unit ? -1 : 1));
      const out = units.map(u => { const n = new CSSUnitValue(0, u); let v = 0; l = l.filter(x => { const c = converted(x, n.unit); if (c) v += c.value; return !c; }); return new CSSUnitValue(v, u); }); if (l.length) bad(); return new CSSMathSum(...out);
    }
    type() { const { hint, ...t } = kindOf(this); return hint ? { ...t, percentHint: hint } : t; }
    toString() { return written(this, false, false); }
    static parse(text) { need(arguments, 1); const v = numberFrom(String(text)); return v || dom("Failed to execute 'parse' on 'CSSNumericValue': Invalid math expression"); }
  }
  class CSSUnitValue extends CSSNumericValue {
    constructor(value, unit) { need(arguments, 2); super(); const u = String(unit).toLowerCase(); if (!KINDS[u]) no(`Failed to construct 'CSSUnitValue': Invalid unit: ${unit}`); value = +value; if (!isFinite(value)) no("Failed to construct 'CSSUnitValue': The provided double value is non-finite."); hidden(this, S, { value, unit: u }); }
    get value() { return this[S].value; } set value(v) { v = +v; if (!isFinite(v)) no("Failed to set the 'value' property on 'CSSUnitValue': The provided double value is non-finite."); this[S].value = v; }
    get unit() { return this[S].unit; }
  }
  const walked = c => { hidden(c.prototype, Symbol.iterator, Array.prototype.values); for (const k of ['entries', 'keys', 'values', 'forEach']) Object.defineProperty(c.prototype, k, { value: Array.prototype[k], writable: true, enumerable: true, configurable: true }); };
  const CSSNumericArray = sealed('CSSNumericArray', ''); getters(CSSNumericArray.prototype, { length() { return this[S].length; } }); walked(CSSNumericArray);
  const listed = l => { const o = new CSSNumericArray(S, l); l.forEach((v, i) => Object.defineProperty(o, i, { value: v, enumerable: true, configurable: true })); return o; };
  class CSSMathValue extends CSSNumericValue { constructor() { if (new.target === CSSMathValue) illegal(CSSMathValue); super(); } get operator() { return OPERATORS.get(Object.getPrototypeOf(this)); } }
  const several = v => { if (!v.length) dom("Arguments can't be empty"); return v.map(amount); };
  class CSSMathSum extends CSSMathValue { constructor(...v) { const l = several(v); super(); hidden(this, S, listed(l)); checked(this, l); } get values() { return this[S]; } }
  class CSSMathProduct extends CSSMathValue { constructor(...v) { const l = several(v); super(); hidden(this, S, listed(l)); } get values() { return this[S]; } }
  class CSSMathMin extends CSSMathValue { constructor(...v) { const l = several(v); super(); hidden(this, S, listed(l)); checked(this, l); } get values() { return this[S]; } }
  class CSSMathMax extends CSSMathValue { constructor(...v) { const l = several(v); super(); hidden(this, S, listed(l)); checked(this, l); } get values() { return this[S]; } }
  class CSSMathNegate extends CSSMathValue { constructor(v) { need(arguments, 1); super(); hidden(this, S, amount(v)); } get value() { return this[S]; } }
  class CSSMathInvert extends CSSMathValue { constructor(v) { need(arguments, 1); super(); hidden(this, S, amount(v)); } get value() { return this[S]; } }
  class CSSMathClamp extends CSSMathValue { constructor(a, b, c) { need(arguments, 3); super(); const l = [a, b, c].map(amount); hidden(this, S, l); checked(this, l); } get lower() { return this[S][0]; } get value() { return this[S][1]; } get upper() { return this[S][2]; } }
  const OPERATORS = new Map([[CSSMathSum, 'sum'], [CSSMathProduct, 'product'], [CSSMathMin, 'min'], [CSSMathMax, 'max'], [CSSMathNegate, 'negate'], [CSSMathInvert, 'invert'], [CSSMathClamp, 'clamp']].map(([c, n]) => [c.prototype, n]));
  const flat = (l, C) => l.flatMap(v => v instanceof C ? [...v.values] : [v]);
  const minus = v => v instanceof CSSMathNegate ? v.value : v instanceof CSSUnitValue ? new CSSUnitValue(-v.value, v.unit) : new CSSMathNegate(v);
  const under = v => { if (v instanceof CSSMathInvert) return v.value; if (v instanceof CSSUnitValue && v.unit === 'number') { if (!v.value) no("Can't divide by zero", RangeError); return new CSSUnitValue(1 / v.value, 'number'); } return new CSSMathInvert(v); };
  const extreme = (l, C, f) => l.every(x => x instanceof CSSUnitValue && x.unit === l[0].unit) ? new CSSUnitValue(f(...l.map(x => x.value)), l[0].unit) : new C(...flat(l, C));
  const alike = (a, b) => { if (Object.getPrototypeOf(a) !== Object.getPrototypeOf(b)) return false; if (a instanceof CSSUnitValue) return a.value === b.value && a.unit === b.unit; const l = v => v instanceof CSSMathClamp ? [v.lower, v.value, v.upper] : v.values ? [...v.values] : [v.value], [x, y] = [l(a), l(b)]; return x.length === y.length && x.every((v, i) => alike(v, y[i])); };
  const written = (v, inner, bare) => {
    if (v instanceof CSSUnitValue) return round(v.value) + (v.unit === 'percent' ? '%' : v.unit === 'number' ? '' : v.unit);
    const all = l => l.map(x => written(x, true, true)).join(', '); if (v instanceof CSSMathMin) return `min(${all([...v.values])})`; if (v instanceof CSSMathMax) return `max(${all([...v.values])})`; if (v instanceof CSSMathClamp) return `clamp(${all([v.lower, v.value, v.upper])})`;
    const [a, b] = bare ? ['', ''] : inner ? ['(', ')'] : ['calc(', ')'];
    if (v instanceof CSSMathNegate) return `${a}-${written(v.value, true, false)}${b}`; if (v instanceof CSSMathInvert) return `${a}1 / ${written(v.value, true, false)}${b}`;
    const [C, plus, less] = v instanceof CSSMathSum ? [CSSMathNegate, ' + ', ' - '] : [CSSMathInvert, ' * ', ' / '];
    return a + [...v.values].map((x, i) => i ? x instanceof C ? less + written(x.value, true, false) : plus + written(x, true, false) : written(x, true, false)).join('') + b;
  };
  // Sums of numbers with units, each a number and the powers of its units.
  const sumOf = v => {
    if (v instanceof CSSUnitValue) { const u = v[S].unit, [k, n] = KINDS[u]; return [[v.value * (n || 1), k === 'number' ? {} : { [n ? BASE[k] : u]: 1 }]]; }
    const key = m => Object.keys(m).sort().map(k => k + m[k]).join(), inner = v => sumOf(v);
    if (v instanceof CSSMathSum) { const out = []; for (const x of v.values) { const s = inner(x); if (!s) return null; for (const [n, m] of s) { const o = out.find(o => key(o[1]) === key(m)); if (o) o[0] += n; else out.push([n, m]); } } return out; }
    if (v instanceof CSSMathNegate) { const s = inner(v.value); return s && s.map(([n, m]) => [-n, m]); }
    if (v instanceof CSSMathInvert) { const s = inner(v.value); return s && s.length === 1 ? [[1 / s[0][0], Object.fromEntries(Object.entries(s[0][1]).map(([k, n]) => [k, -n]))]] : null; }
    if (v instanceof CSSMathProduct) { let out = [[1, {}]]; for (const x of v.values) { const s = inner(x); if (!s) return null; out = out.flatMap(([n, m]) => s.map(([p, q]) => { const r = { ...m }; for (const k in q) if (!(r[k] = (r[k] || 0) + q[k])) delete r[k]; return [n * p, r]; })); } return out; }
    const l = (v instanceof CSSMathClamp ? [v.lower, v.value, v.upper] : [...v.values]).map(inner); if (l.some(s => !s || s.length !== 1 || key(s[0][1]) !== key(l[0][0][1]))) return null; const n = l.map(s => s[0][0]);
    return [[v instanceof CSSMathMin ? Math.min(...n) : v instanceof CSSMathMax ? Math.max(...n) : Math.max(n[0], Math.min(n[1], n[2])), l[0][0][1]]];
  };
  const asUnit = ([n, m]) => { const k = Object.keys(m); return !k.length ? new CSSUnitValue(n, 'number') : k.length === 1 && m[k[0]] === 1 ? new CSSUnitValue(n, k[0]) : null; };
  const converted = (v, unit) => { const u = v[S].unit; if (u === unit) return new CSSUnitValue(v.value, unit); const [a, b] = [KINDS[u], KINDS[unit]]; return a[0] === b[0] && a[1] && b[1] ? new CSSUnitValue(v.value * a[1] / b[1], unit) : null; };
  // Reads a number, or something to calculate.
  const numberFrom = text => {
    const w = text.toLowerCase().match(/[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?(?:%|[a-z]+)?|[a-z-]+\(|[-+*/(),]|\s+|./g) || []; let i = 0; const skip = () => { while (w[i] && !w[i].trim()) i++; };
    const single = () => {
      skip(); const t = w[i++]; if (t === undefined) return null; const m = /^([+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?)(%|[a-z]+)?$/.exec(t); if (m) { const u = m[2] === '%' ? 'percent' : m[2] || 'number'; return KINDS[u] ? new CSSUnitValue(+m[1], u) : null; }
      const end = v => { skip(); return v && w[i++] === ')' ? v : null; }; if (t === '(' || t === 'calc(') return end(sum());
      if (/^(min|max|clamp)\($/.test(t)) { const l = []; do { const v = sum(); if (!v) return null; l.push(v); skip(); } while (w[i] === ',' && ++i); return end(t === 'min(' ? new CSSMathMin(...l) : t === 'max(' ? new CSSMathMax(...l) : l.length === 3 ? new CSSMathClamp(...l) : null); }
      return null;
    };
    const product = () => { const l = [single()]; for (;;) { const at = i; skip(); if (w[i] !== '*' && w[i] !== '/') { i = at; break; } const d = w[i++] === '/', v = single(); if (!v) return null; l.push(d ? under(v) : v); } return l[0] && (l.length > 1 ? l.every(x => x instanceof CSSUnitValue) ? l[0].mul(...l.slice(1)) : new CSSMathProduct(...l) : l[0]); };
    const sum = () => { const l = [product()]; for (;;) { const at = i; skip(); if (w[i] !== '+' && w[i] !== '-' || i === at) { i = at; break; } const m = w[i++] === '-', v = product(); if (!v) return null; l.push(m ? new CSSMathNegate(v) : v); } return l[0] && (l.length > 1 ? new CSSMathSum(...l) : l[0]); };
    skip(); const calculated = /^(calc\(|\()$/.test(w[i] || ''); let v; try { v = single(); } catch (e) { return null; } skip(); if (i < w.length || !v) return null; return calculated && v instanceof CSSUnitValue ? new CSSMathSum(v) : v;
  };
  class CSSKeywordValue extends CSSStyleValue { constructor(v) { need(arguments, 1); super(); if (String(v) === '') no("Failed to construct 'CSSKeywordValue': CSSKeywordValue does not support empty strings"); hidden(this, S, { value: String(v) }); } get value() { return this[S].value; } set value(v) { if (String(v) === '') no("Failed to set the 'value' property on 'CSSKeywordValue': CSSKeywordValue does not support empty strings"); this[S].value = String(v); } toString() { return CSS.escape(this[S].value); } }
  class CSSVariableReferenceValue { constructor(variable, fallback = null) { need(arguments, 1); if (!String(variable).startsWith('--')) no("Failed to construct 'CSSVariableReferenceValue': Invalid custom property name"); hidden(this, S, { variable: String(variable), fallback }); } get variable() { return this[S].variable; } set variable(v) { if (!String(v).startsWith('--')) no("Failed to set the 'variable' property on 'CSSVariableReferenceValue': Invalid custom property name"); this[S].variable = String(v); } get fallback() { return this[S].fallback; } }
  class CSSUnparsedValue extends CSSStyleValue {
    constructor(l) { need(arguments, 1); super(); const all = [...l].map(v => v instanceof CSSVariableReferenceValue ? v : String(v)); hidden(this, S, all); all.forEach((v, i) => Object.defineProperty(this, i, { value: v, writable: true, enumerable: true, configurable: true })); }
    get length() { return this[S].length; }
    toString() { let t = ''; for (const v of this) t += typeof v === 'string' ? v : `${/[\w%-]$/.test(t) ? '/**/' : ''}var(${v.variable}${v.fallback ? ',' + v.fallback : ''})`; return t; }
  }
  walked(CSSUnparsedValue);
  const pieces = text => { const out = []; let rest = text; for (;;) { const m = /(^|[^\w-])var\(\s*(--[^\s,)]+)\s*/i.exec(rest); if (!m) break; const from = m.index + m[1].length; let j = m.index + m[0].length, depth = 1, k = j; for (; k < rest.length && depth; k++) depth += rest[k] === '(' ? 1 : rest[k] === ')' ? -1 : 0; if (from) out.push(rest.slice(0, from)); const more = rest.slice(j, k - 1); out.push(new CSSVariableReferenceValue(m[2], more[0] === ',' ? new CSSUnparsedValue(pieces(more.slice(1))) : null)); rest = rest.slice(k); } if (rest) out.push(rest); return out; };
  class CSSImageValue extends CSSStyleValue { constructor() { super(); illegal(CSSImageValue); } }
  class CSSTransformComponent { constructor() { if (new.target === CSSTransformComponent) illegal(CSSTransformComponent); } get is2D() { return this[S].flat; } set is2D(v) { this[S].flat = !!v; } toMatrix() { return new DOMMatrix(String(this)); } toString() { illegal(); } }
  const kindIs = (v, k, percent) => { const t = Object.keys(kindOf(v)); return k === 'number' ? !t.length : t.length === 1 && (t[0] === k || percent && t[0] === 'percent') || percent && t.includes('hint') && t.includes(k); };
  const must = (v, k, name, percent) => { v = amount(v); if (!kindIs(v, k, percent)) no(`Must pass ${k === 'length' ? 'length or percentage' : k === 'angle' ? 'an angle' : 'a number'} to ${name} of ${name}`); return v; };
  const fields = (C, all) => { for (const [k, kind, percent] of all) { $.fields(C.prototype, S, k); accessor(C.prototype, k, Object.getOwnPropertyDescriptor(C.prototype, k).get, function (v) { this[S][k] = must(v, kind, C.name, percent); }); } };
  class CSSTranslate extends CSSTransformComponent { constructor(x, y, z = undefined) { need(arguments, 2); super(); hidden(this, S, { x: must(x, 'length', 'X', true), y: must(y, 'length', 'Y', true), z: z === undefined ? new CSSUnitValue(0, 'px') : must(z, 'length', 'Z'), flat: z === undefined }); } toString() { const { x, y, z, flat } = this[S]; return flat ? `translate(${x}, ${y})` : `translate3d(${x}, ${y}, ${z})`; } }
  class CSSRotate extends CSSTransformComponent { constructor(...a) { if (a.length !== 1 && a.length < 4) no(`Failed to construct 'CSSRotate': ${a.length ? 'Invalid number of arguments' : '1 argument required, but only 0 present.'}`); super(); const one = a.length === 1, n = one ? [0, 0, 1] : a.slice(0, 3); hidden(this, S, { x: must(n[0], 'number'), y: must(n[1], 'number'), z: must(n[2], 'number'), angle: must(one ? a[0] : a[3], 'angle'), flat: one }); } toString() { const { x, y, z, angle, flat } = this[S]; return flat ? `rotate(${angle})` : `rotate3d(${x}, ${y}, ${z}, ${angle})`; } }
  class CSSScale extends CSSTransformComponent { constructor(x, y, z = undefined) { need(arguments, 2); super(); hidden(this, S, { x: must(x, 'number'), y: must(y, 'number'), z: z === undefined ? new CSSUnitValue(1, 'number') : must(z, 'number'), flat: z === undefined }); } toString() { const { x, y, z, flat } = this[S]; return flat ? `scale(${x}, ${y})` : `scale3d(${x}, ${y}, ${z})`; } }
  class CSSSkew extends CSSTransformComponent { constructor(ax, ay) { need(arguments, 2); super(); hidden(this, S, { ax: must(ax, 'angle'), ay: must(ay, 'angle'), flat: true }); } toString() { const { ax, ay } = this[S]; return ay instanceof CSSUnitValue && !ay.value ? `skew(${ax})` : `skew(${ax}, ${ay})`; } }
  class CSSSkewX extends CSSTransformComponent { constructor(ax) { need(arguments, 1); super(); hidden(this, S, { ax: must(ax, 'angle'), flat: true }); } toString() { return `skewX(${this[S].ax})`; } }
  class CSSSkewY extends CSSTransformComponent { constructor(ay) { need(arguments, 1); super(); hidden(this, S, { ay: must(ay, 'angle'), flat: true }); } toString() { return `skewY(${this[S].ay})`; } }
  class CSSPerspective extends CSSTransformComponent { constructor(length) { need(arguments, 1); super(); hidden(this, S, { length: must(length, 'length'), flat: false }); } toString() { return `perspective(${this[S].length})`; } }
  class CSSMatrixComponent extends CSSTransformComponent { constructor(matrix, o = {}) { need(arguments, 1); super(); hidden(this, S, { matrix: DOMMatrix.fromMatrix(matrix), flat: o && o.is2D !== undefined ? !!o.is2D : matrix.is2D }); } get matrix() { return this[S].matrix; } set matrix(m) { this[S].matrix = DOMMatrix.fromMatrix(m); } toMatrix() { return DOMMatrix.fromMatrix(this[S].matrix); } toString() { return String(this[S].matrix); } }
  for (const C of [CSSSkew, CSSSkewX, CSSSkewY, CSSPerspective]) Object.defineProperty(C.prototype, 'is2D', { get: called(function () { return this[S].flat; }, 'get is2D'), set: called(function () {}, 'set is2D'), configurable: true });
  fields(CSSTranslate, [['x', 'length', 1], ['y', 'length', 1], ['z', 'length']]); fields(CSSRotate, [['x', 'number'], ['y', 'number'], ['z', 'number'], ['angle', 'angle']]); fields(CSSScale, [['x', 'number'], ['y', 'number'], ['z', 'number']]); fields(CSSSkew, [['ax', 'angle'], ['ay', 'angle']]); fields(CSSSkewX, [['ax', 'angle']]); fields(CSSSkewY, [['ay', 'angle']]); fields(CSSPerspective, [['length', 'length']]);
  class CSSTransformValue extends CSSStyleValue {
    constructor(l) { need(arguments, 1); super(); const all = [...l]; if (!all.length) no("Failed to construct 'CSSTransformValue': CSSTransformValue must have at least one component"); if (!all.every(c => c instanceof CSSTransformComponent)) no("Failed to construct 'CSSTransformValue': Failed to convert value to 'CSSTransformComponent'."); hidden(this, S, all); all.forEach((v, i) => Object.defineProperty(this, i, { value: v, writable: true, enumerable: true, configurable: true })); }
    get length() { return this[S].length; } get is2D() { return [...this].every(c => c.is2D); }
    toMatrix() { return [...this].reduce((m, c) => m.multiplySelf(c.toMatrix()), new DOMMatrix()); } toString() { return [...this].join(' '); }
  }
  walked(CSSTransformValue);
  const parts = t => { const out = []; let depth = 0, from = 0; for (let i = 0; i <= t.length; i++) { const c = t[i]; if (c === '(') depth++; else if (c === ')') depth--; else if ((c === ',' && !depth) || i === t.length) { out.push(t.slice(from, i).trim()); from = i + 1; } } return out; };
  const transformFrom = text => {
    const out = []; let rest = text.trim();
    while (rest) {
      const m = /^([a-z0-9]+)\(/i.exec(rest); if (!m) return null; let k = m[0].length, depth = 1; for (; k < rest.length && depth; k++) depth += rest[k] === '(' ? 1 : rest[k] === ')' ? -1 : 0;
      const a = parts(rest.slice(m[0].length, k - 1)).map(numberFrom), n = m[1].toLowerCase(), zero = new CSSUnitValue(0, 'px'), one = new CSSUnitValue(1, 'number'); if (a.some(v => !v)) return null; rest = rest.slice(k).trim();
      const MAKE = { translate: () => new CSSTranslate(a[0], a[1] || zero), translatex: () => new CSSTranslate(a[0], zero), translatey: () => new CSSTranslate(zero, a[0]), translatez: () => new CSSTranslate(zero, zero, a[0]), translate3d: () => new CSSTranslate(...a), scale: () => new CSSScale(a[0], a[1] || a[0]), scalex: () => new CSSScale(a[0], one), scaley: () => new CSSScale(one, a[0]), scalez: () => new CSSScale(one, one, a[0]), scale3d: () => new CSSScale(...a), rotate: () => new CSSRotate(a[0]), rotatex: () => new CSSRotate(1, 0, 0, a[0]), rotatey: () => new CSSRotate(0, 1, 0, a[0]), rotatez: () => new CSSRotate(0, 0, 1, a[0]), rotate3d: () => new CSSRotate(...a), skew: () => new CSSSkew(a[0], a[1] || new CSSUnitValue(0, 'deg')), skewx: () => new CSSSkewX(a[0]), skewy: () => new CSSSkewY(a[0]), perspective: () => new CSSPerspective(a[0]), matrix: () => new CSSMatrixComponent(new DOMMatrix(a.map(v => v.value))), matrix3d: () => new CSSMatrixComponent(new DOMMatrix(a.map(v => v.value)), { is2D: false }) };
      if (!MAKE[n]) return null; try { out.push(MAKE[n]()); } catch (e) { return null; }
    }
    return out.length ? new CSSTransformValue(out) : null;
  };
  const LISTS = /^(background-(image|position|size|repeat|attachment|clip|origin|blend-mode)|mask-(image|position|size|repeat|clip|origin|composite|mode)|transition-(property|duration|delay|timing-function|behavior)|animation-(name|duration|delay|timing-function|direction|fill-mode|iteration-count|play-state|composition))$/;
  const object = (name, text) => {
    if (name.startsWith('--')) return new CSSUnparsedValue(pieces(text)); if (/(^|[^\w-])var\(/i.test(text)) return new CSSUnparsedValue(pieces(text));
    if (name === 'transform' && text !== 'none') { const t = transformFrom(text); if (t) return t; } const n = numberFrom(text); if (n) return n;
    if (/^-?[a-z_][\w-]*$/i.test(text) && !(/color$|^(fill|stroke)$/.test(name) && !/^(currentcolor|inherit|initial|unset|revert|revert-layer|auto|none|transparent)$/i.test(text))) return new CSSKeywordValue(text);
    const v = plain(text); return /^url\(/i.test(text) ? Object.setPrototypeOf(v, CSSImageValue.prototype) : v;
  };
  const known = name => { name = String(name); if (!name.startsWith('--')) name = name.toLowerCase(); return name; };
  const parsed = (C, name, text, what) => {
    name = known(name); text = String(text).trim(); const isOwn = name.startsWith('--');
    if (!isOwn && !$.supportsValue(name, 'inherit')) no(`Failed to execute '${what}' on 'CSSStyleValue': Invalid property name`); if (!isOwn && !$.supportsValue(name, text)) no(`Failed to execute '${what}' on 'CSSStyleValue': The value provided ('${text}') could not be parsed as a '${name}'.`);
    return isOwn || !LISTS.test(name) || /var\(/.test(text) ? [object(name, text)] : parts(text).map(t => object(name, t));
  };
  // The values of a rule, of an attribute, or as they are computed.
  const textOf = (m, name, what) => { name = known(name); if (!name.startsWith('--') && !$.supportsValue(name, 'inherit')) no(`Failed to execute '${what}' on 'StylePropertyMapReadOnly': Invalid propertyName: ${name}`); return [name, m[S]().getPropertyValue(name).trim()]; };
  class StylePropertyMapReadOnly {
    constructor() { illegal(); }
    get(name) { need(arguments, 1); const [n, t] = textOf(this, name, 'get'); return t ? object(n, LISTS.test(n) && !/var\(/.test(t) ? parts(t)[0] : t) : undefined; }
    getAll(name) { need(arguments, 1); const [n, t] = textOf(this, name, 'getAll'); return !t ? [] : LISTS.test(n) && !/var\(/.test(t) ? parts(t).map(x => object(n, x)) : [object(n, t)]; }
    has(name) { need(arguments, 1); return textOf(this, name, 'has')[1] !== ''; }
    get size() { return this[S]().length; }
    entries() { return [...this[S]()].map(n => [n, this.getAll(n)]).values(); } keys() { return [...this[S]()].values(); } values() { return [...this[S]()].map(n => this.getAll(n)).values(); }
    forEach(f, self = undefined) { need(arguments, 1); for (const [k, v] of this.entries()) f.call(self, v, k, this); }
  }
  hidden(StylePropertyMapReadOnly.prototype, Symbol.iterator, StylePropertyMapReadOnly.prototype.entries);
  class StylePropertyMap extends StylePropertyMapReadOnly {
    set(name, ...v) {
      need(arguments, 2); name = known(name); const bad = m => no(`Failed to execute 'set' on 'StylePropertyMap': ${m}`), text = v.join(', '); if (!name.startsWith('--') && !$.supportsValue(name, 'inherit')) bad(`Invalid propertyName: ${name}`);
      if (v.length > 1 && !LISTS.test(name)) bad('Invalid type for property'); if (!name.startsWith('--') && !$.supportsValue(name, text)) bad('Invalid type for property'); this[S]().setProperty(name, text);
    }
    append(name, ...v) { need(arguments, 2); name = known(name); if (!LISTS.test(name)) no("Failed to execute 'append' on 'StylePropertyMap': Property does not support multiple values"); this.set(name, ...this.getAll(name), ...v); }
    delete(name) { need(arguments, 1); this[S]().removeProperty(known(name)); }
    clear() { this[S]().cssText = ''; }
  }
  const mapOf = (C, style) => { const m = Object.create(C.prototype); hidden(m, S, style); return m; };
  const all = { CSSStyleValue, CSSNumericValue, CSSUnitValue, CSSNumericArray, CSSMathValue, CSSMathSum, CSSMathProduct, CSSMathMin, CSSMathMax, CSSMathNegate, CSSMathInvert, CSSMathClamp, CSSKeywordValue, CSSVariableReferenceValue, CSSUnparsedValue, CSSImageValue, CSSTransformComponent, CSSTranslate, CSSRotate, CSSScale, CSSSkew, CSSSkewX, CSSSkewY, CSSPerspective, CSSMatrixComponent, CSSTransformValue, StylePropertyMapReadOnly, StylePropertyMap };
  for (const k in all) tagged(all[k], k); return { ...all, mapOf };
};
if (!$.worker) {
  const values = onDemand(valueKit, 'CSSStyleValue CSSNumericValue CSSUnitValue CSSNumericArray CSSMathValue CSSMathSum CSSMathProduct CSSMathMin CSSMathMax CSSMathNegate CSSMathInvert CSSMathClamp CSSKeywordValue CSSVariableReferenceValue CSSUnparsedValue CSSImageValue CSSTransformComponent CSSTranslate CSSRotate CSSScale CSSSkew CSSSkewX CSSSkewY CSSPerspective CSSMatrixComponent CSSTransformValue StylePropertyMapReadOnly StylePropertyMap'.split(' '));
  Object.assign(Element.prototype, { computedStyleMap() { return cached(this, 'computedStyleMap', () => values('mapOf')(values('StylePropertyMapReadOnly'), () => getComputedStyle(this))); } });
  for (const C of [HTMLElement, SVGElement, MathMLElement]) getters(C.prototype, { attributeStyleMap() { return cached(this, 'attributeStyleMap', () => values('mapOf')(values('StylePropertyMap'), () => this.style)); } });
  getters(CSSStyleRule.prototype, { styleMap() { return cached(this, 'styleMap', () => values('mapOf')(values('StylePropertyMap'), () => this.style)); } });
  for (const u of 'number percent cap ch em ex ic lh rcap rch rem rex ric rlh vw vh vi vb vmin vmax svw svh svi svb svmin svmax lvw lvh lvi lvb lvmin lvmax dvw dvh dvi dvb dvmin dvmax cqw cqh cqi cqb cqmin cqmax cm mm Q in pt pc px deg grad rad turn s ms Hz kHz dpi dpcm dppx x fr'.split(' ')) window.CSS[u] = { [u](v) { need(arguments, 1); return new (values('CSSUnitValue'))(v, u); } }[u];
}

// ---- Workers ----

// The world of a service worker.
const serveOthers = WorkerGlobalScope => {
  class ServiceWorkerGlobalScope extends WorkerGlobalScope {}
  handlers(ServiceWorkerGlobalScope.prototype, 'install activate fetch message messageerror push notificationclick notificationclose sync periodicsync');
  Object.setPrototypeOf(window, ServiceWorkerGlobalScope.prototype); delete window.postMessage; delete window.close; delete window.name; delete window.XMLHttpRequest;
  const LIFE = $.shared('life'), life = e => e[LIFE];
  class ExtendableEvent extends Event {
    constructor(type, o) { super(type, o); hidden(this, LIFE, { open: 0, bad: false, live: false, busy: false, done: null }); }
    waitUntil(p) {
      need(arguments, 1); const l = life(this); if (!l.live || !l.open && !l.busy) throw new DOMException("Failed to execute 'waitUntil' on 'ExtendableEvent': The event handler is already finished and no extend lifetime promises are outstanding.", 'InvalidStateError');
      l.open++; const over = ok => { if (!ok) l.bad = true; Promise.resolve().then(() => { if (!--l.open && !l.busy) l.done(!l.bad); }); }; Promise.resolve(p).then(() => over(true), () => over(false));
    }
  }
  class InstallEvent extends ExtendableEvent { async addRoutes() {} }
  class FetchEvent extends ExtendableEvent {
    #answer = null;
    constructor(type, o) { super(type, o); o = dictionary(o, 'eventInitDict'); if (!(o.request instanceof Request)) throw new TypeError("Failed to construct 'FetchEvent': Failed to read the 'request' property from 'FetchEventInit': Required member is undefined."); const { request, clientId = '', resultingClientId = '', replacesClientId = '', preloadResponse = Promise.resolve(undefined), handled } = o; for (const [k, v] of Object.entries({ request, clientId, resultingClientId, replacesClientId, preloadResponse, handled: handled || new Promise(() => {}), isReload: false })) Object.defineProperty(this, k, { value: v, enumerable: true, configurable: true }); }
    static answer(e) { return e.#answer; }
    respondWith(p) { need(arguments, 1); if (!life(this).busy) throw new DOMException("Failed to execute 'respondWith' on 'FetchEvent': The event has already been responded to or dispatched.", 'InvalidStateError'); if (this.#answer) throw new DOMException("Failed to execute 'respondWith' on 'FetchEvent': The event has already been responded to.", 'InvalidStateError'); this.stopImmediatePropagation(); this.#answer = Promise.resolve(p); this.waitUntil(this.#answer); }
  }
  class ExtendableMessageEvent extends ExtendableEvent { constructor(type, o) { super(type, o); o = dictionary(o, 'eventInitDict'); const { data = null, origin = '', lastEventId = '', source = null, ports = [] } = o; for (const [k, v] of Object.entries({ data, origin, lastEventId, source, ports: Object.freeze([...ports]) })) Object.defineProperty(this, k, { value: v, enumerable: true, configurable: true }); } }
  class NotificationEvent extends ExtendableEvent { constructor(type, o) { super(type, o); o = dictionary(o, 'eventInitDict'); if (!(o.notification instanceof Notification)) throw new TypeError("Failed to construct 'NotificationEvent': Failed to read the 'notification' property from 'NotificationEventInit': Required member is undefined."); Object.assign(this[S], { notification: o.notification, action: String(o.action ?? ''), reply: null }); } }
  fields(NotificationEvent, 'notification action reply'); let chosen = false;
  // Tells the event to everybody, and what came out of it once it is over.
  const run = e => new Promise(ok => { const l = life(e); l.done = ok; l.live = l.busy = true; $.busy(true); dispatch(window, trust(e), true); $.jobs(); l.busy = false; if (!l.open) ok(!l.bad); }).then(ok => { life(e).live = false; $.busy(false); return ok; });
  const whole = async (r, q) => {
    if (!(r instanceof Response)) throw new TypeError('an object that was not a Response was passed to respondWith().'); const { type, url, redirected, status, statusText, headers } = r[FACTS];
    if (type === 'error' || type === 'opaque' && q.mode !== 'no-cors' || type === 'opaqueredirect' && q.redirect !== 'manual') throw new TypeError(`a response of type '${type}' was passed to respondWith().`); if (r[BODY] !== null && isTaken(r)) throw new TypeError('the body of the response is already used.');
    const b = r[BODY] === null ? null : await consume(r, Response, x => x); return [status, statusText, url || q.url, redirected, Headers.raw(headers).flat(), type, b];
  };
  $.serve = async (ticket, kind, url, method, headers, body, mode, destination, client, referrer) => {
    if (kind.startsWith('note')) { chosen = kind === 'noteclick'; await run(new NotificationEvent(chosen ? 'notificationclick' : 'notificationclose', { notification: noteOf(url, 0) })); chosen = false; $.served(ticket, 'done'); return; }
    if (kind !== 'fetch') { const ok = await run(kind === 'install' ? new InstallEvent('install') : new ExtendableEvent('activate')); $.served(ticket, ok ? [200, '', 'about:blank', false, [], '', null] : 'failed'); return; }
    let handled, not; const h = new Headers(); for (let i = 0; i < headers.length; i += 2) h.append(headers[i], headers[i + 1]); h[GUARD] = 'immutable';
    const request = new Request(url, { method, ...body && !/^(GET|HEAD)$/.test(method) ? { body: new Uint8Array(body) } : {} }); Object.assign(request[FACTS], { mode, destination, referrer, headers: h, redirect: mode === 'navigate' ? 'manual' : 'follow', credentials: mode === 'navigate' || mode === 'no-cors' ? 'include' : 'same-origin' });
    const e = new FetchEvent('fetch', { request, cancelable: true, clientId: client ? String(client) : '', handled: new Promise((ok, no) => { handled = ok; not = no; }) }); quiet(e.handled);
    const over = run(e), answer = FetchEvent.answer(e);
    if (!answer) { $.served(ticket, e.defaultPrevented ? 'The service worker prevented the request.' : null); handled(); return; }
    try { const all = await whole(await answer, request); $.served(ticket, all); handled(); } catch (x) { $.log('error', `The FetchEvent for "${url}" resulted in a network error response: ${x && x.message || x}`); $.served(ticket, `The service worker failed: ${x && x.message || x}`); not(x); }
    await over;
  };
  const CLIENT = $.shared('client');
  class Client { constructor(k, id, url, type) { if (k !== S) illegal(); hidden(this, CLIENT, id); Object.assign(this, { id: String(id), url, type, frameType: type === 'window' ? 'top-level' : 'none' }); } postMessage(m, transfer) { need(arguments, 1); $.toClient(this[CLIENT], packed(m, transfer)); } }
  class WindowClient extends Client { get visibilityState() { return 'visible'; } get focused() { return false; } focus() { return chosen && $.visit(this.url) ? Promise.resolve(this) : Promise.reject(new DOMException('Not allowed to focus a window.', 'InvalidAccessError')); } navigate() { return Promise.reject(new TypeError('Cannot navigate this client.')); } }
  const clientOf = ([id, url, , page]) => page ? new WindowClient(S, id, url, 'window') : new Client(S, id, url, 'worker');
  class Clients {
    constructor(k) { if (k !== S) illegal(); }
    async get(id) { const c = $.clients().find(c => String(c[0]) === String(id)); return c && clientOf(c); }
    async matchAll(o) { const { includeUncontrolled = false, type = 'window' } = dictionary(o, 'options'); oneOf(type, 'type', ['window', 'worker', 'sharedworker', 'all']); return Object.freeze($.clients().filter(c => (includeUncontrolled || c[2]) && (type === 'all' || type === (c[3] ? 'window' : 'worker'))).map(clientOf)); }
    async claim() { $.claim(); }
    openWindow(url) { return promised(() => { need(arguments, 1); const u = $.url(String(url), location.href); if (!u) throw new TypeError(`Failed to execute 'openWindow' on 'Clients': '${url}' is not a valid URL.`); if (!chosen || !$.visit(u[0])) throw new DOMException('Not allowed to open a window.', 'InvalidAccessError'); return null; }); }
  }
  $.fromClient = (id, b) => { const [data, ports] = unpacked(b), c = $.clients().find(c => c[0] === id); void run(new ExtendableMessageEvent('message', { data, ports, origin: location.origin, source: c ? clientOf(c) : null })); };
  const others = new Clients(S), own = () => { const [all, , id] = service('look')(); return [all.find(g => [g.installing, g.waiting, g.active].some(w => w && w === service('workerById')(id))), service('workerById')(id)]; };
  getters(ServiceWorkerGlobalScope.prototype, { clients: () => others, registration: () => own()[0], serviceWorker: () => own()[1] });
  define('skipWaiting', async () => { $.skipWaiting(); });
  [ServiceWorkerGlobalScope, ExtendableEvent, NotificationEvent, InstallEvent, FetchEvent, ExtendableMessageEvent, Client, WindowClient, Clients].forEach(c => { tagged(c); expose(c); });
};

// ---- What else pages expect ----

if (!$.worker) {
  // Parts that most pages never use are only made when somebody asks for one of
  // their names.
  const later = (make, all) => {
    let made = false;
    const run = () => { if (made) return; made = true; for (const [o, names] of all) for (const n of names) delete o[n]; make(); for (const [o, names] of all) $.finished(o, ...names); };
    for (const [o, names] of all) for (const n of names) Object.defineProperty(o, n, { configurable: true, enumerable: o !== window, get: hidden(function () { run(); if (o === window) return window[n]; const d = Object.getOwnPropertyDescriptor(o, n); return d ? d.get ? d.get.call(this) : d.value : this === o ? undefined : this[n]; }, FACES, true), set(v) { run(); const t = o === window ? window : this; Reflect.set(t, n, v, t); } });
  };
  // An attribute that is not there is `null` here.
  const ARIA = 'Atomic AutoComplete BrailleLabel BrailleRoleDescription Busy Checked ColCount ColIndex ColIndexText ColSpan Current Description Disabled Expanded HasPopup Hidden Invalid KeyShortcuts Label Level Live Modal MultiLine MultiSelectable Orientation Placeholder PosInSet Pressed ReadOnly Relevant Required RoleDescription RowCount RowIndex RowIndexText RowSpan Selected SetSize Sort ValueMax ValueMin ValueNow ValueText'.split(' ');
  for (const n of ['role', ...ARIA]) { const a = n === 'role' ? n : 'aria-' + n.toLowerCase(); accessor(Element.prototype, n === 'role' ? n : 'aria' + n, function () { return this.getAttribute(a); }, function (v) { v === null || v === undefined ? this.removeAttribute(a) : this.setAttribute(a, v); }); }
  const onOff = (name, attr, yes, no) => accessor(HTMLElement.prototype, name, function () { for (let e = this; e; e = e.parentElement) { const v = (e.getAttribute(attr) || '').toLowerCase(); if (v === no) return false; if (v === yes || e.hasAttribute(attr) && v === '') return true; } return true; }, function (v) { this.setAttribute(attr, v ? yes : no); });
  // Lists of words in an attribute.
  for (const [C, k, a] of [[HTMLAreaElement, 'relList', 'rel'], [HTMLFormElement, 'relList', 'rel'], [HTMLOutputElement, 'htmlFor', 'for'], [HTMLLinkElement, 'sizes', 'sizes'], ...[HTMLLinkElement, HTMLStyleElement, HTMLScriptElement].map(C => [C, 'blocking', 'blocking'])]) accessor(C.prototype, k, function () { return cached(this, k, () => new DOMTokenList(this, a)); }, function (v) { this.setAttribute(a, v); });
  reflect(HTMLLinkElement.prototype, 'imageSrcset imageSizes charset rev target'); reflect(HTMLInputElement.prototype, 'webkitdirectory:b');
  getters(HTMLInputElement.prototype, { webkitEntries() { return Object.freeze([]); } }); getters(HTMLLegendElement.prototype, { form() { const p = this.parentNode; return p instanceof HTMLFieldSetElement ? p.form : null; } });
  alike(CharacterData, Element, 'previousElementSibling nextElementSibling'); for (const C of [HTMLMeterElement, HTMLProgressElement]) alike(C, HTMLInputElement, 'labels');
  for (const [k, all] of [['shadowRootMode', ['open', 'closed']], ['shadowRootSlotAssignment', ['named', 'manual']]]) accessor(HTMLTemplateElement.prototype, k, function () { const v = (this.getAttribute(k) || '').toLowerCase(); return all.includes(v) ? v : ''; }, function (v) { this.setAttribute(k.toLowerCase(), v); });
  for (const [k, from] of [['textContent', Node], ['innerText', HTMLElement]]) Object.defineProperty(HTMLScriptElement.prototype, k, Object.getOwnPropertyDescriptor(from.prototype, k));
  alike(HTMLObjectElement, HTMLInputElement, 'form willValidate validity validationMessage checkValidity reportValidity setCustomValidity'); Object.assign(HTMLObjectElement.prototype, { getSVGDocument() { return null; } }); getters(HTMLObjectElement.prototype, { contentDocument: () => null, contentWindow: () => null }); Object.assign(HTMLEmbedElement.prototype, { getSVGDocument() { return null; } });
  getters(HTMLFrameElement.prototype, { contentDocument: () => null, contentWindow: () => null });
  accessor(HTMLElement.prototype, 'autocorrect', function () { return (this.getAttribute('autocorrect') || '').toLowerCase() !== 'off'; }, function (v) { this.setAttribute('autocorrect', v ? 'on' : 'off'); });
  getters(Element.prototype, { currentCSSZoom() { return +getComputedStyle(this).zoom || 1; } }); getters(Document.prototype, { rootElement() { const e = this.documentElement; return e instanceof SVGSVGElement ? e : null; } });
  hidden(Document, 'parseHTMLUnsafe', { parseHTMLUnsafe(html) { need(arguments, 1); const d = $.newDocument(String(html)); $.declareShadows(d); return d; } }.parseHTMLUnsafe);
  // Elements that others point to: those that a script has set, or by their numbers.
  const POINTED = new WeakMap(), RELATED = ['ActiveDescendantElement', 'ControlsElements', 'DescribedByElements', 'DetailsElements', 'ErrorMessageElements', 'FlowToElements', 'LabelledByElements'];
  for (const k of RELATED) {
    const one = k.endsWith('Element'), a = 'aria-' + k.replace(/Elements?$/, '').toLowerCase(), check = v => { if (!(v instanceof Element)) throw new TypeError(`Failed to set the 'aria${k}' property on 'Element': Failed to convert value to 'Element'.`); return v; };
    accessor(Element.prototype, 'aria' + k, function () {
      const v = this.getAttribute(a), set = POINTED.get(this)?.[a]; if (v === null) return null; const root = this.getRootNode(), all = set && v === '' ? set.map(w => w.deref()).filter(e => e && e.getRootNode() === root) : v.trim().split(/\s+/).map(id => id && root.getElementById ? root.getElementById(id) : null).filter(Boolean);
      return one ? all[0] || null : Object.freeze(all);
    }, function (v) { const o = POINTED.get(this) || {}; POINTED.set(this, o); if (v === null || v === undefined) { delete o[a]; this.removeAttribute(a); return; } const l = (one ? [v] : [...v]).map(check); this.setAttribute(a, ''); o[a] = l.map(e => new WeakRef(e)); });
  }
  onOff('spellcheck', 'spellcheck', 'true', 'false'); onOff('translate', 'translate', 'yes', 'no');
  reflect(HTMLElement.prototype, 'autocapitalize');
  accessor(HTMLInputElement.prototype, 'indeterminate', function () { return !!(this[CACHE] && this[CACHE].undecided); }, function (v) { cached(this, 'undecided', () => false); this[CACHE].undecided = !!v; marked(this, 'data-fastshark-undecided', v ? '' : null); });

  // ---- Elements of the page's own ----

  const own = new WeakMap(), STATES = 'data-fastshark-states';
  class CustomStateSet {
    constructor(k = undefined, e) { if (k !== S) illegal(); hidden(this, S, { e, all: new Set() }); }
    get size() { return this[S].all.size; }
    #show() { const { e, all } = this[S]; all.size ? e.setAttribute(STATES, [...all].join(' ')) : e.removeAttribute(STATES); }
    add(v) { v = String(v); if (!this[S].all.has(v)) { this[S].all.add(v); this.#show(); } return this; }
    delete(v) { const had = this[S].all.delete(String(v)); if (had) this.#show(); return had; }
    clear() { if (this.size) { this[S].all.clear(); this.#show(); } }
    has(v) { return this[S].all.has(String(v)); }
    keys() { return this[S].all.keys(); } values() { return this[S].all.values(); } entries() { return this[S].all.entries(); }
    forEach(f, t = undefined) { this[S].all.forEach(v => f.call(t, v, v, this)); }
    [Symbol.iterator]() { return this[S].all.values(); }
  }
  const NO_FAULTS = { valueMissing: false, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false, rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false, customError: false };
  class OwnValidity { constructor(f) { hidden(this, S, f); } get valid() { return !Object.values(this[S]).some(Boolean); } }
  for (const k in NO_FAULTS) getters(OwnValidity.prototype, { [k]() { return this[S][k]; } });
  Object.setPrototypeOf(OwnValidity.prototype, ValidityState.prototype);
  const inForms = i => { const e = i[S].e; if (!(e.constructor && e.constructor.formAssociated)) throw new DOMException("Failed to execute 'ElementInternals': The target element is not a form-associated custom element.", 'NotSupportedError'); return e; };
  class ElementInternals {
    constructor(k = undefined, e) { if (k !== S) illegal(); hidden(this, S, { e, faults: new OwnValidity({ ...NO_FAULTS }), message: '', value: null, states: new CustomStateSet(S, e) }); }
    get shadowRoot() { return $.shadowRoot(this[S].e) || null; }
    get states() { return this[S].states; }
    get form() { return formOf(inForms(this)); }
    get labels() { const e = inForms(this), id = e.id; return listOf(NodeList, Array.prototype.filter.call(e.getRootNode().querySelectorAll('label'), l => l.contains(e) && !l.htmlFor || id && l.htmlFor === id)); }
    setFormValue(v) { inForms(this); need(arguments, 1); this[S].value = v instanceof FormData || v instanceof File || v === null || v === undefined ? v || null : String(v); }
    setValidity(f = {}, message, at) {
      inForms(this); const faults = { ...NO_FAULTS }; for (const k in NO_FAULTS) faults[k] = !!f[k];
      const bad = Object.values(faults).some(Boolean);
      if (bad && !message) throw new TypeError("Failed to execute 'setValidity' on 'ElementInternals': The second argument should not be empty if one or more flags in the first argument are true.");
      this[S].faults = new OwnValidity(faults); this[S].message = bad ? String(message) : '';
    }
    get willValidate() { return !offBy(inForms(this)); }
    get validity() { inForms(this); return this[S].faults; }
    get validationMessage() { inForms(this); return this[S].message; }
    checkValidity() { return !this.willValidate || this.validity.valid || (dispatch(this[S].e, trust(new Event('invalid', { cancelable: true })), true), false); }
    reportValidity() { const ok = this.checkValidity(); if (!ok) $.say(this[S].message); return ok; }
  }
  later(() => { for (const k of ['role', ...ARIA.map(n => 'aria' + n), ...RELATED.map(n => 'aria' + n)]) accessor(ElementInternals.prototype, k, function () { const v = this[S][k]; return v === undefined ? null : v; }, function (v) { this[S][k] = v; }); }, [[ElementInternals.prototype, ['role', ...ARIA.map(n => 'aria' + n), ...RELATED.map(n => 'aria' + n)]]]);
  hidden(HTMLElement.prototype, 'attachInternals', { attachInternals() {
    const fail = w => { throw new DOMException(`Failed to execute 'attachInternals' on 'HTMLElement': ${w}`, 'NotSupportedError'); };
    if (!this.localName.includes('-')) fail('Unable to attach ElementInternals to non-custom elements.');
    if (this.constructor && Array.isArray(this.constructor.disabledFeatures) && this.constructor.disabledFeatures.includes('internals')) fail('ElementInternals is disabled by disabledFeature static field.');
    if (own.has(this)) fail('ElementInternals for the specified element was already attached.');
    const i = new ElementInternals(S, this); own.set(this, i); return i;
  } }.attachInternals);
  // Values of the page's own elements in a form, with the elements.
  $.ownValues = form => [...form.getRootNode().querySelectorAll('*')].filter(e => own.has(e) && e.constructor.formAssociated && own.get(e)[S].value !== null && formOf(e) === form && !offBy(e)).map(e => { const v = own.get(e)[S].value; return [e, v instanceof FormData ? [...v] : e.getAttribute('name') ? [[e.getAttribute('name'), v]] : []]; });
  tagged(CustomStateSet); tagged(ElementInternals); expose(CustomStateSet, ElementInternals);

  // ---- Drawings ----

  const drawings = () => {

  const finite = v => { v = +v; if (!Number.isFinite(v)) throw new TypeError('The provided float value is non-finite.'); return v; };
  // The same, but with the values that an animation shows now.
  const shownOf = e => $.timedValue(e, '') === null ? e : { getAttribute: k => $.timedValue(e, k) ?? e.getAttribute(k), setAttribute() { throw new DOMException('The object is read-only.', 'NoModificationAllowedError'); }, localName: e.localName, ownerSVGElement: e.ownerSVGElement, getBoundingClientRect: () => e.getBoundingClientRect() };
  const moving = o => { if (!o || !(o.e instanceof SVGElement)) return o; const e = shownOf(o.e); return e === o.e ? o : { ...o, v: undefined, e }; };
  const animated = (name, get) => { const c = sealed(name, ''); accessor(c.prototype, 'baseVal', function () { return get(this[S]); }, name === 'SVGAnimatedString' ? function (v) { this[S].e.setAttribute(this[S].a, v); } : name === 'SVGAnimatedNumber' || name === 'SVGAnimatedEnumeration' ? function (v) { this[S].e.setAttribute(this[S].a, v); } : undefined); getters(c.prototype, { animVal() { return get(moving(this[S])); } }); return c; };
  const UNITS = ['', '', '%', 'em', 'ex', 'px', 'cm', 'mm', 'in', 'pt', 'pc'], PIXELS = [0, 1, 0, 16, 8, 1, 96 / 2.54, 9.6 / 2.54, 96, 96 / 72, 16];
  const frameOf = e => { const s = e.localName === 'svg' && !e.ownerSVGElement ? null : e.ownerSVGElement; if (!s) { const r = e.getBoundingClientRect(); return [r.width, r.height]; } const v = boxOf(s); if (v) return [v[2], v[3]]; const r = s.getBoundingClientRect(); return [r.width, r.height]; };
  const boxOf = s => { const v = (s.getAttribute('viewBox') || '').trim().split(/[\s,]+/).map(Number); return v.length === 4 && v.every(isFinite) ? v : null; };
  class SVGLength {
    constructor(k = undefined, o) { if (k !== S) illegal(); hidden(this, S, o); }
    #parts() { const t = this[S].e.getAttribute(this[S].a), m = /^\s*([-+]?[\d.]+(?:e[-+]?\d+)?)\s*(%|[a-z]*)\s*$/i.exec(t === null ? this[S].d : t); if (!m) return [0, 1]; const u = m[2] ? UNITS.indexOf(m[2].toLowerCase(), 2) : 1; return [+m[1], u < 0 ? 0 : u]; }
    get unitType() { return this.#parts()[1]; }
    #whole() { const [w, h] = frameOf(this[S].e), a = this[S].a; return /^(x|cx|dx|fx|x1|x2|width|rx)$/.test(a) ? w : /^(y|cy|dy|fy|y1|y2|height|ry)$/.test(a) ? h : Math.sqrt((w * w + h * h) / 2); }
    get value() { const [n, u] = this.#parts(); return u === 2 ? n / 100 * this.#whole() : n * PIXELS[u]; }
    set value(v) { const u = this.#parts()[1]; this.valueInSpecifiedUnits = u === 2 ? v / this.#whole() * 100 : v / (PIXELS[u] || 1); }
    get valueInSpecifiedUnits() { return this.#parts()[0]; }
    set valueInSpecifiedUnits(v) { this[S].e.setAttribute(this[S].a, +v + UNITS[this.#parts()[1]]); }
    get valueAsString() { const [n, u] = this.#parts(); return n + UNITS[u]; }
    set valueAsString(v) { this[S].e.setAttribute(this[S].a, v); }
    newValueSpecifiedUnits(u, v) { this[S].e.setAttribute(this[S].a, +v + UNITS[u]); }
    convertToSpecifiedUnits(u) { const v = this.value; this[S].e.setAttribute(this[S].a, (u === 2 ? v / this.#whole() * 100 : v / PIXELS[u]) + UNITS[u]); }
  }
  constants(SVGLength, { SVG_LENGTHTYPE_UNKNOWN: 0, SVG_LENGTHTYPE_NUMBER: 1, SVG_LENGTHTYPE_PERCENTAGE: 2, SVG_LENGTHTYPE_EMS: 3, SVG_LENGTHTYPE_EXS: 4, SVG_LENGTHTYPE_PX: 5, SVG_LENGTHTYPE_CM: 6, SVG_LENGTHTYPE_MM: 7, SVG_LENGTHTYPE_IN: 8, SVG_LENGTHTYPE_PT: 9, SVG_LENGTHTYPE_PC: 10 });
  class SVGRect extends DOMRect {} class SVGPoint extends DOMPoint { constructor(x = undefined, y) { super(x, y); } } class SVGMatrix extends DOMMatrix {} class SVGNumber { constructor() { hidden(this, S, { value: 0 }); } } fields(SVGNumber, '', 'value', Number); alike(SVGRect, DOMRect, 'x y width height'); alike(SVGPoint, DOMPoint, 'x y');
  const SVGAnimatedString = animated('SVGAnimatedString', ({ e, a }) => e.getAttribute(a) || (a === 'href' ? e.getAttribute('xlink:href') : '') || '');
  const SVGAnimatedLength = animated('SVGAnimatedLength', o => o.v || (o.v = new SVGLength(S, o)));
  const SVGAnimatedNumber = animated('SVGAnimatedNumber', ({ e, a }) => { const v = e.getAttribute(a) || '0'; return v.endsWith('%') ? parseFloat(v) / 100 : parseFloat(v) || 0; });
  const SVGAnimatedRect = animated('SVGAnimatedRect', ({ e }) => new SVGRect(...boxOf(e) || [0, 0, 0, 0]));
  class SVGPreserveAspectRatio { constructor(k = undefined, e) { if (k !== S) illegal(); const v = (e.getAttribute('preserveAspectRatio') || 'xMidYMid meet').trim().split(/\s+/); hidden(this, S, { align: ['none', 'xMinYMin', 'xMidYMin', 'xMaxYMin', 'xMinYMid', 'xMidYMid', 'xMaxYMid', 'xMinYMax', 'xMidYMax', 'xMaxYMax'].indexOf(v[0]) + 1, meetOrSlice: v[1] === 'slice' ? 2 : 1 }); } } fields(SVGPreserveAspectRatio, '', 'align meetOrSlice');
  const SVGAnimatedPreserveAspectRatio = animated('SVGAnimatedPreserveAspectRatio', ({ e }) => new SVGPreserveAspectRatio(S, e));
  // `translate(1 2) rotate(3)` as matrices.
  const steps = t => [...String(t || '').matchAll(/(matrix|translate|scale|rotate|skewX|skewY)\s*\(([^)]*)\)/g)].map(([, n, a]) => {
    const v = a.trim().split(/[\s,]+/).map(Number), m = new SVGMatrix();
    const set = (...x) => new SVGMatrix(x);
    return [n, v, n === 'matrix' ? set(...v) : n === 'translate' ? set(1, 0, 0, 1, v[0], v[1] || 0) : n === 'scale' ? set(v[0], 0, 0, v.length > 1 ? v[1] : v[0], 0, 0) : n === 'rotate' ? m.translateSelf(v[1] || 0, v[2] || 0).rotateSelf(v[0]).translateSelf(-(v[1] || 0), -(v[2] || 0)) : n === 'skewX' ? m.skewXSelf(v[0]) : m.skewYSelf(v[0])];
  });
  const matrixOf = e => { const way = $.timedValue(e, '\0way'); return steps((way === null ? '' : way + ' ') + (shownOf(e).getAttribute('transform') || '')).reduce((m, s) => m.multiplySelf(s[2]), new SVGMatrix()); };
    const turned = (t, type, angle, matrix) => { Object.assign(t[S], { type, angle, matrix }); t[S].save(); };
  class SVGTransform {
    constructor(k = undefined, type = 1, angle = 0, m = new SVGMatrix(), save = () => {}) { if (k !== S) illegal(); hidden(this, S, { type, angle, matrix: m, save }); }
    setMatrix(m) { turned(this, 1, 0, m); }
    setTranslate(x, y) { turned(this, 2, 0, new SVGMatrix([1, 0, 0, 1, x, y])); }
    setScale(x, y) { turned(this, 3, 0, new SVGMatrix([x, 0, 0, y, 0, 0])); }
    setRotate(a, x, y) { turned(this, 4, a, new SVGMatrix().translateSelf(x, y).rotateSelf(a).translateSelf(-x, -y)); }
    setSkewX(a) { turned(this, 5, a, new SVGMatrix().skewXSelf(a)); } setSkewY(a) { turned(this, 6, a, new SVGMatrix().skewYSelf(a)); }
  }
  fields(SVGTransform, 'type matrix angle');
  constants(SVGTransform, { SVG_TRANSFORM_UNKNOWN: 0, SVG_TRANSFORM_MATRIX: 1, SVG_TRANSFORM_TRANSLATE: 2, SVG_TRANSFORM_SCALE: 3, SVG_TRANSFORM_ROTATE: 4, SVG_TRANSFORM_SKEWX: 5, SVG_TRANSFORM_SKEWY: 6 });
  // Lists that write themselves back into the attribute.
  const listClass = (name, write) => {
    const c = { [name]: class { constructor(k = undefined, v) { if (k !== S) illegal(); hidden(this, S, v); counts(this); } } }[name]; tagged(c, name); define(name, c);
    getters(c.prototype, { numberOfItems() { return this[S].l.length; }, length() { return this[S].l.length; } });
    const at = (o, i) => { if (!(i in o[S].l)) throw new DOMException(`Failed to execute 'getItem' on '${name}': The index provided (${i}) is greater than or equal to the maximum bound (${o[S].l.length}).`, 'IndexSizeError'); return o[S].l[i]; };
    // The items also have numbers of their own.
    const counts = o => { const { l } = o[S]; for (let i = 0; i < l.length || Object.hasOwn(o, i); i++) if (i < l.length) Object.defineProperty(o, i, { value: l[i], enumerable: true, configurable: true }); else delete o[i]; return o; };
    const save = o => { o[S].e.setAttribute(o[S].a, o[S].l.map(write).join(' ')); counts(o); };
    Object.assign(c.prototype, {
      getItem(i) { return at(this, i); }, clear() { this[S].l = []; save(this); }, initialize(v) { this[S].l = [v]; save(this); return v; }, appendItem(v) { this[S].l.push(v); save(this); return v; },
      insertItemBefore(v, i) { this[S].l.splice(i, 0, v); save(this); return v; }, replaceItem(v, i) { at(this, i); this[S].l[i] = v; save(this); return v; }, removeItem(i) { const v = at(this, i); this[S].l.splice(i, 1); save(this); return v; },
      [Symbol.iterator]() { return this[S].l[Symbol.iterator](); },
    });
    if (name === 'SVGTransformList') Object.assign(c.prototype, { consolidate() { if (!this[S].l.length) return null; const t = new SVGTransform(S, 1, 0, this[S].l.reduce((m, x) => m.multiplySelf(x.matrix), new SVGMatrix())); this[S].l = [t]; save(this); return t; }, createSVGTransformFromMatrix(m) { return new SVGTransform(S, 1, 0, m); } });
    return c;
  };
  const SVGTransformList = listClass('SVGTransformList', t => { const m = t.matrix; return t.type === 2 ? `translate(${m.e}, ${m.f})` : t.type === 3 ? `scale(${m.a}, ${m.d})` : `matrix(${m.a} ${m.b} ${m.c} ${m.d} ${m.e} ${m.f})`; });
  const SVGPointList = listClass('SVGPointList', p => `${p.x} ${p.y}`), SVGLengthList = listClass('SVGLengthList', l => l.valueAsString);
  const SVGAnimatedTransformList = animated('SVGAnimatedTransformList', ({ e, a }) => new SVGTransformList(S, { e, a, l: steps(e.getAttribute(a)).map(([n, v, m]) => new SVGTransform(S, { matrix: 1, translate: 2, scale: 3, rotate: 4, skewX: 5, skewY: 6 }[n], /^(rotate|skew)/.test(n) ? v[0] : 0, m)) }));
  const pointsOf = e => { const v = (e.getAttribute('points') || '').trim().split(/[\s,]+/).map(Number), out = []; for (let i = 0; i + 1 < v.length; i += 2) out.push([v[i], v[i + 1]]); return out; };

  // A path as a chain of points; curves become short lines.
  const PATHS = new WeakMap();
  const chain = of => {
    const e = shownOf(of), n = e.localName, num = (a, i = 0) => new SVGLength(S, { e, a, d: String(i) }).value;
    const round = (cx, cy, rx, ry) => { const l = []; for (let i = 0; i <= 256; i++) l.push([cx + rx * Math.cos(i * Math.PI / 128), cy + ry * Math.sin(i * Math.PI / 128)]); return [l]; };
    if (n === 'rect') { const [x, y, w, h] = [num('x'), num('y'), num('width'), num('height')]; return [[[x, y], [x + w, y], [x + w, y + h], [x, y + h], [x, y]]]; }
    if (n === 'circle') return round(num('cx'), num('cy'), num('r'), num('r')); if (n === 'ellipse') return round(num('cx'), num('cy'), num('rx'), num('ry'));
    if (n === 'line') return [[[num('x1'), num('y1')], [num('x2'), num('y2')]]];
    if (n === 'polyline' || n === 'polygon') { const l = pointsOf(e); if (n === 'polygon' && l.length) l.push(l[0]); return [l]; }
    if (n !== 'path') return [];
    const d = e.getAttribute('d') || '', old = PATHS.get(of); if (old && old[0] === d) return old[1];
    const out = [], parts = d.match(/[a-z][^a-z]*(?:e[-+]?\d+[^a-z]*)*/gi) || []; let x = 0, y = 0, sx = 0, sy = 0, line = null, qx, qy, last = '';
    const to = (a, b) => { if (!line) out.push(line = [[x, y]]); line.push([a, b]); x = a; y = b; };
    const curve = (f, k = 48) => { const p = []; for (let i = 1; i <= k; i++) p.push(f(i / k)); for (const q of p) to(...q); };
    const cubic = (a, b, c, d2, g, h) => { const [u, v] = [x, y]; curve(t => { const s1 = 1 - t; return [s1 ** 3 * u + 3 * s1 * s1 * t * a + 3 * s1 * t * t * c + t ** 3 * g, s1 ** 3 * v + 3 * s1 * s1 * t * b + 3 * s1 * t * t * d2 + t ** 3 * h]; }); };
    const quad = (a, b, g, h) => { const [u, v] = [x, y]; curve(t => { const s1 = 1 - t; return [s1 * s1 * u + 2 * s1 * t * a + t * t * g, s1 * s1 * v + 2 * s1 * t * b + t * t * h]; }); };
    const arc = (rx, ry, turn, large, sweep, g, h) => {
      const [u, v] = [x, y]; rx = Math.abs(rx); ry = Math.abs(ry); if (!rx || !ry || u === g && v === h) return to(g, h);
      const f = turn * Math.PI / 180, c = Math.cos(f), s1 = Math.sin(f), p = (c * (u - g) + s1 * (v - h)) / 2, q = (c * (v - h) - s1 * (u - g)) / 2, k = p * p / rx / rx + q * q / ry / ry; if (k > 1) { rx *= Math.sqrt(k); ry *= Math.sqrt(k); }
      const m = (large === sweep ? -1 : 1) * Math.sqrt(Math.max(0, (rx * rx * ry * ry - rx * rx * q * q - ry * ry * p * p) / (rx * rx * q * q + ry * ry * p * p))), a = m * rx * q / ry, b = -m * ry * p / rx, cx = c * a - s1 * b + (u + g) / 2, cy = s1 * a + c * b + (v + h) / 2;
      const from = Math.atan2((q - b) / ry, (p - a) / rx); let by = Math.atan2((-q - b) / ry, (-p - a) / rx) - from; if (sweep && by < 0) by += 2 * Math.PI; if (!sweep && by > 0) by -= 2 * Math.PI;
      curve(t => { const w = from + by * t, i = rx * Math.cos(w), j = ry * Math.sin(w); return t === 1 ? [g, h] : [cx + c * i - s1 * j, cy + s1 * i + c * j]; }, 96);
    };
    for (const part of parts) {
      const c = part[0], C = c.toUpperCase(), rel = c !== C, size = { M: 2, L: 2, H: 1, V: 1, C: 6, S: 4, Q: 4, T: 2, A: 7, Z: 0 }[C]; if (size === undefined) break;
      if (C === 'Z') { if (line) to(sx, sy); [x, y] = [sx, sy]; line = null; last = C; continue; }
      let t = part.slice(1); const v = [];
      for (let m; (m = (C === 'A' && (v.length % 7 === 3 || v.length % 7 === 4) ? /^[\s,]*([01])/ : /^[\s,]*([-+]?(?:\d+\.?\d*|\.\d+)(?:e[-+]?\d+)?)/i).exec(t)); t = t.slice(m[0].length)) v.push(+m[1]);
      for (let i = 0; i + size <= v.length; i += size) {
        const [ox, oy] = rel ? [x, y] : [0, 0], a = v.slice(i, i + size), g = k => a[k] + (k % 2 ? oy : ox);
        if (C === 'M' && i === 0) { [x, y] = [sx, sy] = [g(0), g(1)]; line = null; } else if (C === 'M' || C === 'L') to(g(0), g(1)); else if (C === 'H') to(a[0] + ox, y); else if (C === 'V') to(x, a[0] + oy);
        else if (C === 'C') { [qx, qy] = [g(2), g(3)]; cubic(g(0), g(1), qx, qy, g(4), g(5)); } else if (C === 'S') { const [u, w] = /[CS]/.test(last) ? [2 * x - qx, 2 * y - qy] : [x, y]; [qx, qy] = [g(0), g(1)]; cubic(u, w, qx, qy, g(2), g(3)); }
        else if (C === 'Q') { [qx, qy] = [g(0), g(1)]; quad(qx, qy, g(2), g(3)); } else if (C === 'T') { [qx, qy] = /[QT]/.test(last) ? [2 * x - qx, 2 * y - qy] : [x, y]; quad(qx, qy, g(0), g(1)); } else arc(a[0], a[1], a[2], a[3], a[4], a[5] + ox, a[6] + oy);
        last = C;
      }
    }
    PATHS.set(of, [d, out]); return out;
  };
  const far = (a, b) => Math.hypot(b[0] - a[0], b[1] - a[1]);
  const boundsOf = of => {
    const e = shownOf(of), n = of.localName, all = [];
    if (/^(g|svg|a|symbol|switch|use)$/.test(n)) { for (const c of of.children) if (c instanceof SVGGraphicsElement && getComputedStyle(c).display !== 'none') { const b = boundsOf(c), m = matrixOf(c); if (b) for (const [x, y] of [[b.x, b.y], [b.right, b.y], [b.x, b.bottom], [b.right, b.bottom]]) { const p = m.transformPoint({ x, y }); all.push([p.x, p.y]); } } }
    else if (/^(text|tspan|textPath)$/.test(n)) { const s = getComputedStyle(of), c = doc.createElement('canvas').getContext('2d'), num = a => parseFloat(e.getAttribute(a)) || 0; c.font = `${s.fontStyle} ${s.fontWeight} ${s.fontSize} ${s.fontFamily}`; const w = c.measureText(of.textContent.trim()).width, h = parseFloat(s.fontSize) || 16, at = { middle: w / 2, end: w }[s.textAnchor] || 0; const x = num('x') - at, y = num('y') - h * 0.93; all.push([x, y], [x + w, y + h * 1.16]); }
    else if (/^(image|foreignObject)$/.test(n)) { const num = a => new SVGLength(S, { e, a, d: '0' }).value; all.push([num('x'), num('y')], [num('x') + num('width'), num('y') + num('height')]); }
    else for (const l of chain(of)) for (const p of l) all.push(p);
    if (!all.length) return null;
    let [a, b, c, d] = [1 / 0, 1 / 0, -1 / 0, -1 / 0]; for (const [x, y] of all) { a = Math.min(a, x); b = Math.min(b, y); c = Math.max(c, x); d = Math.max(d, y); }
    return new SVGRect(a, b, c - a, d - b);
  };
  // From the units inside of a drawing to those around it.
  const viewOf = s => {
    const v = boxOf(s), r = s.getBoundingClientRect(), m = new SVGMatrix(), top = !s.ownerSVGElement; let [x, y, w, h] = top ? [0, 0, r.width, r.height] : ['x', 'y', 'width', 'height'].map((a, i) => new SVGLength(S, { e: s, a, d: i > 1 ? '100%' : '0' }).value);
    m.translateSelf(x, y); if (!v || !v[2] || !v[3]) return m;
    const [how, kind] = (s.getAttribute('preserveAspectRatio') || 'xMidYMid').trim().split(/\s+/); let [a, b] = [w / v[2], h / v[3]], [dx, dy] = [0, 0];
    if (how !== 'none') { const k = kind === 'slice' ? Math.max(a, b) : Math.min(a, b); a = b = k; const part = t => t === 'Min' ? 0 : t === 'Max' ? 1 : 0.5; dx = (w - v[2] * k) * part(how.slice(1, 4)); dy = (h - v[3] * k) * part(how.slice(5, 8)); }
    return m.translateSelf(dx, dy).scaleSelf(a, b).translateSelf(-v[0], -v[1]);
  };
  const toRoot = e => { let m = e.localName === 'svg' ? viewOf(e) : matrixOf(e), top = e; for (let p = e.parentElement; e.ownerSVGElement && p && p instanceof SVGElement; p = p.parentElement) { m = (p.localName === 'svg' ? viewOf(p) : matrixOf(p)).multiplySelf(m); top = p; if (!p.ownerSVGElement) break; } return [m, top]; };
  Object.assign(SVGGraphicsElement.prototype, {
    getBBox() { return boundsOf(this) || new SVGRect(); },
    getCTM() { return toRoot(this)[0]; },
    getScreenCTM() { const [m, top] = toRoot(this), r = top.getBoundingClientRect(); return new SVGMatrix([1, 0, 0, 1, r.left, r.top]).multiplySelf(m); },
  });
  getters(SVGGraphicsElement.prototype, { transform() { return cached(this, 'transform', () => new SVGAnimatedTransformList(S, { e: this, a: 'transform' })); }, nearestViewportElement() { return this.ownerSVGElement; }, farthestViewportElement() { let s = this.ownerSVGElement; while (s && s.ownerSVGElement) s = s.ownerSVGElement; return s; } });
  hidden(SVGMatrix.prototype, 'constructor', SVGMatrix);
  hidden(SVGPoint.prototype, 'matrixTransform', { matrixTransform(m) { const p = DOMMatrixReadOnly.fromMatrix(m).transformPoint(this); return new SVGPoint(p.x, p.y); } }.matrixTransform);
  const shape = (name, tag, lengths, more = {}, Base = SVGGraphicsElement) => {
    const c = tags['svg:' + tag.toLowerCase()] === SVGElement.prototype || !window[name] ? { [name]: class extends Base {} }[name] : window[name];
    if (c !== window[name]) { define(name, c); tagged(c, name); }
    if (Object.getPrototypeOf(c.prototype) !== Base.prototype) Object.setPrototypeOf(c.prototype, Base.prototype);
    if (tag) tags['svg:' + tag.toLowerCase()] = c.prototype;
    for (const item of lengths.split(' ')) if (item) { const [a, d = '0'] = item.split('='); getters(c.prototype, { [a]() { return cached(this, 'svg ' + a, () => new SVGAnimatedLength(S, { e: this, a, d })); } }); }
    Object.defineProperties(c.prototype, Object.getOwnPropertyDescriptors(more));
    return c;
  };
  mixInto(SVGGeometryElement, class {
    getTotalLength() { let n = 0; for (const l of chain(this)) for (let i = 1; i < l.length; i++) n += far(l[i - 1], l[i]); return n; }
    getPointAtLength(d) { d = Math.max(0, +d || 0); let end = [0, 0]; for (const l of chain(this)) for (let i = 1; i < l.length; i++) { const k = far(l[i - 1], l[i]); if (d <= k && k) return new SVGPoint(l[i - 1][0] + (l[i][0] - l[i - 1][0]) * d / k, l[i - 1][1] + (l[i][1] - l[i - 1][1]) * d / k); d -= k; end = l[i]; } return new SVGPoint(...end); }
    isPointInFill(p = undefined) { let inside = false; for (const l of chain(this)) for (let i = 0, j = l.length - 1; i < l.length; j = i++) if (l[i][1] > p.y !== l[j][1] > p.y && p.x < (l[j][0] - l[i][0]) * (p.y - l[i][1]) / (l[j][1] - l[i][1]) + l[i][0]) inside = !inside; return inside; }
    isPointInStroke(p = undefined) { const w = (parseFloat(getComputedStyle(this).strokeWidth) || 1) / 2; for (const l of chain(this)) for (let i = 1; i < l.length; i++) { const [a, b] = [l[i - 1], l[i]], k = far(a, b) ** 2, t = k ? Math.max(0, Math.min(1, ((p.x - a[0]) * (b[0] - a[0]) + (p.y - a[1]) * (b[1] - a[1])) / k)) : 0; if (Math.hypot(p.x - a[0] - t * (b[0] - a[0]), p.y - a[1] - t * (b[1] - a[1])) <= w) return true; } return false; }
    get pathLength() { return cached(this, 'svg pathLength', () => new SVGAnimatedNumber(S, { e: this, a: 'pathLength' })); }
  });
  getters(SVGElement.prototype, { className() { return cached(this, 'svg class', () => new SVGAnimatedString(S, { e: this, a: 'class' })); }, viewportElement() { return this.ownerSVGElement; } });
  const box = 'x y width height', AROUND = 'x=-10% y=-10% width=120% height=120%', G = SVGGeometryElement;
  const linked = { get href() { return cached(this, 'svg href', () => new SVGAnimatedString(S, { e: this, a: 'href' })); } };
  shape('SVGPathElement', 'path', '', {}, G); shape('SVGRectElement', 'rect', box + ' rx ry', {}, G); shape('SVGCircleElement', 'circle', 'cx cy r', {}, G); shape('SVGEllipseElement', 'ellipse', 'cx cy rx ry', {}, G); shape('SVGLineElement', 'line', 'x1 y1 x2 y2', {}, G);
  const pointy = { get points() { return new SVGPointList(S, { e: this, a: 'points', l: pointsOf(this).map(p => new SVGPoint(...p)) }); }, get animatedPoints() { return this.points; } };
  shape('SVGPolygonElement', 'polygon', '', pointy, G); shape('SVGPolylineElement', 'polyline', '', pointy, G);
  shape('SVGGElement', 'g', ''); shape('SVGDefsElement', 'defs', ''); shape('SVGSwitchElement', 'switch', ''); shape('SVGUseElement', 'use', box, linked); shape('SVGImageElement', 'image', box, linked); shape('SVGForeignObjectElement', 'foreignObject', box);
  mixInto(SVGTextContentElement, class { getComputedTextLength() { const b = boundsOf(this); return b ? b.width : 0; } getNumberOfChars() { return this.textContent.trim().length; } getSubStringLength(a, n) { return this.getComputedTextLength() * n / Math.max(1, this.getNumberOfChars()); } get textLength() { return cached(this, 'svg textLength', () => new SVGAnimatedLength(S, { e: this, a: 'textLength', d: '0' })); } });
  const SVGAnimatedLengthList = animated('SVGAnimatedLengthList', l => l);
  for (const a of ['x', 'y', 'dx', 'dy']) getters(SVGTextPositioningElement.prototype, { [a]() { const e = this, l = (e.getAttribute(a) || '').trim().split(/[\s,]+/).filter(Boolean).map(d => new SVGLength(S, { e: { getAttribute: () => null, localName: '', ownerSVGElement: e.ownerSVGElement, setAttribute() {} }, a, d })), list = new SVGLengthList(S, { e, a, l }); return new SVGAnimatedLengthList(S, list); } });
  shape('SVGTextElement', 'text', '', {}, SVGTextPositioningElement); shape('SVGTSpanElement', 'tspan', '', {}, SVGTextPositioningElement);
  const inherits = (c, Base) => { if (window[c]) Object.setPrototypeOf(window[c].prototype, Base.prototype); };
  shape('SVGAElement', 'a', '', linked); getters(SVGAElement.prototype, { target() { return cached(this, 'svg target', () => new SVGAnimatedString(S, { e: this, a: 'target' })); } });
  Object.defineProperties(SVGGradientElement.prototype, Object.getOwnPropertyDescriptors(linked));
  shape('SVGLinearGradientElement', 'linearGradient', 'x1 y1 x2=100% y2', {}, SVGElement); shape('SVGRadialGradientElement', 'radialGradient', 'cx=50% cy=50% r=50% fx=50% fy=50% fr=0%', {}, SVGElement); inherits('SVGLinearGradientElement', SVGGradientElement); inherits('SVGRadialGradientElement', SVGGradientElement);
  shape('SVGStopElement', 'stop', '', { get offset() { return cached(this, 'svg offset', () => new SVGAnimatedNumber(S, { e: this, a: 'offset' })); } }, SVGElement);
  shape('SVGPatternElement', 'pattern', box, linked, SVGElement); shape('SVGMaskElement', 'mask', AROUND, {}, SVGElement); shape('SVGFilterElement', 'filter', AROUND, linked, SVGElement); shape('SVGClipPathElement', 'clipPath', '', {}, SVGElement); shape('SVGSymbolElement', 'symbol', ''); shape('SVGViewElement', 'view', '', {}, SVGElement); shape('SVGTextPathElement', 'textPath', 'startOffset', linked, SVGTextContentElement); shape('SVGScriptElement', 'script', '', linked, SVGElement); shape('SVGStyleElement', 'style', '', {}, SVGElement); shape('SVGMarkerElement', 'marker', 'refX refY markerWidth=3 markerHeight=3', {
    get orientAngle() { return cached(this, 'svg orientAngle', () => new SVGAnimatedAngle(S, new SVGAngle(S, { e: this, a: 'orient' }))); }, get orientType() { return cached(this, 'svg orientType', () => new SVGAnimatedEnumeration(S, { e: this, a: 'orient', all: ['auto', this.getAttribute('orient') === 'auto' ? '' : this.getAttribute('orient') ?? ''], d: '' })); }, get markerUnits() { return cached(this, 'svg markerUnits', () => new SVGAnimatedEnumeration(S, { e: this, a: 'markerUnits', all: ['userSpaceOnUse', 'strokeWidth'], d: 'strokeWidth' })); },
    setOrientToAuto() { this.setAttribute('orient', 'auto'); }, setOrientToAngle(v) { need(arguments, 1); this.setAttribute('orient', v.valueAsString); },
  }, SVGElement); constants(SVGMarkerElement, { SVG_MARKERUNITS_UNKNOWN: 0, SVG_MARKERUNITS_USERSPACEONUSE: 1, SVG_MARKERUNITS_STROKEWIDTH: 2, SVG_MARKER_ORIENT_UNKNOWN: 0, SVG_MARKER_ORIENT_AUTO: 1, SVG_MARKER_ORIENT_ANGLE: 2 });
  for (const [a, d] of [['x', '0'], ['y', '0'], ['width', '100%'], ['height', '100%']]) getters(SVGSVGElement.prototype, { [a]() { return cached(this, 'svg ' + a, () => new SVGAnimatedLength(S, { e: this, a, d })); } });
  for (const c of [SVGSVGElement, window.SVGSymbolElement, window.SVGPatternElement, window.SVGMarkerElement, window.SVGViewElement]) if (c) getters(c.prototype, { viewBox() { return cached(this, 'svg viewBox', () => new SVGAnimatedRect(S, { e: this })); }, preserveAspectRatio() { return cached(this, 'svg par', () => new SVGAnimatedPreserveAspectRatio(S, { e: this })); } });
  Object.assign(SVGSVGElement.prototype, { createSVGPoint: () => new SVGPoint(), createSVGRect: () => new SVGRect(), createSVGMatrix: () => new SVGMatrix(), createSVGNumber: () => new SVGNumber(), createSVGAngle: () => new SVGAngle(S, { v: '0' }), createSVGLength: () => { const a = { value: '0' }; return new SVGLength(S, { e: { getAttribute: () => a.value, setAttribute: (k, v) => { a.value = v; }, getBoundingClientRect: () => new DOMRect() }, a: 'r', d: '0' }); }, createSVGTransform: () => new SVGTransform(S), createSVGTransformFromMatrix: m => new SVGTransform(S, 1, 0, m), getElementById(id) { return this.querySelector('#' + CSS.escape(id)); }, pauseAnimations() { $.timed(this, 'pause', 0); }, unpauseAnimations() { $.timed(this, 'go', 0); }, animationsPaused() { return $.timed(this, 'paused', 0); }, getCurrentTime() { return Math.fround($.timed(this, 'now', 0)); }, setCurrentTime(seconds) { need(arguments, 1); $.timed(this, 'seek', finite(seconds)); }, suspendRedraw: () => 0, unsuspendRedraw() {}, unsuspendRedrawAll() {}, forceRedraw() {}, deselectAll() {}, checkIntersection: () => false, checkEnclosure: () => false });
  // An attribute may hold two numbers, of which the first one counts twice when it is alone.
  const partOf = ({ e, a, i }) => { const v = (e.getAttribute(a) || '').trim(); if (i === undefined || !v) return v; const l = v.split(/[\s,]+/); return l[i] ?? l[0]; };
  const putPart = (o, v) => { const { e, a, i } = o; if (i === undefined) return e.setAttribute(a, v); const l = [partOf({ e, a, i: 0 }) || o.d, partOf({ e, a, i: 1 }) || o.d]; l[i] = v; e.setAttribute(a, l.join(' ')); };
  const numeric = (name, whole) => { const c = sealed(name, ''), get = function () { const o = this[S], v = parseFloat(partOf(o)); return isNaN(v) ? +o.d || 0 : whole ? Math.trunc(v) : v; }; accessor(c.prototype, 'baseVal', get, function (v) { putPart(this[S], whole ? v | 0 : +v); }); getters(c.prototype, { animVal() { return get.call({ [S]: moving(this[S]) }); } }); return c; };
  const SVGAnimatedInteger = numeric('SVGAnimatedInteger', true);
  accessor(SVGAnimatedNumber.prototype, 'baseVal', function () { const o = this[S], v = partOf(o), n = parseFloat(v); return isNaN(n) ? +o.d || 0 : v.endsWith('%') ? n / 100 : n; }, function (v) { putPart(this[S], +v); });
  const SVGAnimatedEnumeration = sealed('SVGAnimatedEnumeration', '');
  accessor(SVGAnimatedEnumeration.prototype, 'baseVal', function () { const { e, a, all, d } = this[S], i = all.indexOf(e.getAttribute(a)); return (i < 0 ? all.indexOf(d) : i) + 1; }, function (v) { const { e, a, all } = this[S], n = v & 0xFFFF; if (!n || n > all.length) throw new TypeError(`Failed to set the 'baseVal' property on 'SVGAnimatedEnumeration': The enumeration value provided is ${n ? 'larger than the largest allowed value' : '0, which is not settable'}.`); e.setAttribute(a, all[n - 1]); });
  getters(SVGAnimatedEnumeration.prototype, { animVal() { return this.baseVal; } });
  const SVGAnimatedBoolean = sealed('SVGAnimatedBoolean', '');
  accessor(SVGAnimatedBoolean.prototype, 'baseVal', function () { return this[S].e.getAttribute(this[S].a) === 'true'; }, function (v) { this[S].e.setAttribute(this[S].a, !!v); }); getters(SVGAnimatedBoolean.prototype, { animVal() { return this.baseVal; } });
  const SVGNumberList = listClass('SVGNumberList', n => String(n.value)), SVGStringList = listClass('SVGStringList', String);
  const SVGAnimatedNumberList = animated('SVGAnimatedNumberList', ({ e, a }) => new SVGNumberList(S, { e, a, l: (e.getAttribute(a) || '').trim().split(/[\s,]+/).filter(Boolean).map(v => { const n = new SVGNumber(); n.value = +v; return n; }) }));
  const ANGLES = { '': [1, 1], deg: [2, 1], rad: [3, 180 / Math.PI], grad: [4, 0.9], turn: [5, 360] }, SVGAngle = sealed('SVGAngle', ''), SVGAnimatedAngle = animated('SVGAnimatedAngle', a => a), angleOf = o => { const m = /^\s*([-+]?[\d.]+(?:e[-+]?\d+)?)(deg|rad|grad|turn)?\s*$/i.exec(o.v ?? (o.e.getAttribute(o.a) || '')); return m ? [+m[1], (m[2] || '').toLowerCase()] : [0, '']; }, putAngle = (o, v) => { if (o.e) o.e.setAttribute(o.a, v); else o.v = v; };
  constants(SVGAngle, { SVG_ANGLETYPE_UNKNOWN: 0, SVG_ANGLETYPE_UNSPECIFIED: 1, SVG_ANGLETYPE_DEG: 2, SVG_ANGLETYPE_RAD: 3, SVG_ANGLETYPE_GRAD: 4 });
  getters(SVGAngle.prototype, { unitType() { return ANGLES[angleOf(this[S])[1]][0] % 5; } });
  accessor(SVGAngle.prototype, 'value', function () { const [n, u] = angleOf(this[S]); return Math.fround(n * ANGLES[u][1]); }, function (v) { const u = angleOf(this[S])[1]; putAngle(this[S], +v / ANGLES[u][1] + u); }); accessor(SVGAngle.prototype, 'valueInSpecifiedUnits', function () { return angleOf(this[S])[0]; }, function (v) { putAngle(this[S], +v + angleOf(this[S])[1]); }); accessor(SVGAngle.prototype, 'valueAsString', function () { return angleOf(this[S]).join(''); }, function (v) { putAngle(this[S], String(v)); });
  const unitOf = t => Object.keys(ANGLES)[t - 1] ?? (() => { throw new DOMException('Cannot set value with unknown or invalid units.', 'NotSupportedError'); })();
  Object.assign(SVGAngle.prototype, { newValueSpecifiedUnits(t, v) { need(arguments, 2); putAngle(this[S], +v + unitOf(t)); }, convertToSpecifiedUnits(t) { need(arguments, 1); const u = unitOf(t); putAngle(this[S], this.value / ANGLES[u][1] + u); } });
  const SVGUnitTypes = sealed('SVGUnitTypes', ''); constants(SVGUnitTypes, { SVG_UNIT_TYPE_UNKNOWN: 0, SVG_UNIT_TYPE_USERSPACEONUSE: 1, SVG_UNIT_TYPE_OBJECTBOUNDINGBOX: 2 });
  const TYPES = { s: SVGAnimatedString, n: SVGAnimatedNumber, i: SVGAnimatedInteger, e: SVGAnimatedEnumeration, b: SVGAnimatedBoolean, l: SVGAnimatedNumberList };
  const typed = (c, list) => { for (const item of list.split(' ')) if (item) { const [name, rest] = item.split(':'), [t, d = '', x = '', i] = rest.split('/'), all = t === 'e' ? x.split(',') : null, a = all ? name : x || name; getters(c.prototype, { [name]() { return cached(this, 'svg ' + name, () => new TYPES[t](S, { e: this, a, d, all, i: i && +i })); } }); } };
  constants(SVGComponentTransferFunctionElement, { SVG_FECOMPONENTTRANSFER_TYPE_UNKNOWN: 0, SVG_FECOMPONENTTRANSFER_TYPE_IDENTITY: 1, SVG_FECOMPONENTTRANSFER_TYPE_TABLE: 2, SVG_FECOMPONENTTRANSFER_TYPE_DISCRETE: 3, SVG_FECOMPONENTTRANSFER_TYPE_LINEAR: 4, SVG_FECOMPONENTTRANSFER_TYPE_GAMMA: 5 });
  typed(SVGComponentTransferFunctionElement, FUNC);
  for (const n in FILTERS) {
    if (n.startsWith('Func')) { inherits(`SVGFE${n}Element`, SVGComponentTransferFunctionElement); continue; }
    const area = PLAIN_PART.test(n) ? '' : 'x=0% y=0% width=100% height=100%', c = shape(`SVGFE${n}Element`, 'fe' + n, area, {}, SVGElement);
    typed(c, FILTERS[n] + (area ? ' result:s' : ''));
    for (const k of (FILTERS[n].match(/\b\w+(?=X:n\/2?\/stdDeviation)/g) || [])) c.prototype.setStdDeviation = { setStdDeviation(x, y) { need(arguments, 2); this.setAttribute(k, `${+x} ${+y}`); } }.setStdDeviation;
    for (const [k, prefix, all] of [['mode', 'SVG_FEBLEND_MODE_'], ['operator', n === 'Composite' ? 'SVG_FECOMPOSITE_OPERATOR_' : 'SVG_MORPHOLOGY_OPERATOR_'], ['edgeMode', 'SVG_EDGEMODE_'], ['xChannelSelector', 'SVG_CHANNEL_'], ['type', n === 'Turbulence' ? 'SVG_TURBULENCE_TYPE_' : 'SVG_FECOLORMATRIX_TYPE_'], ['stitchTiles', 'SVG_STITCHTYPE_']]) {
      const m = new RegExp(`\\b${k}:e/[^/]*/(\\S+)`).exec(FILTERS[n]); if (!m) continue;
      constants(c, Object.fromEntries(['unknown', ...m[1].split(',')].map((v, i) => [prefix + v.replace(/-/g, '_').toUpperCase(), i])));
    }
  }
  getters(SVGFEImageElement.prototype, { preserveAspectRatio() { return cached(this, 'svg par', () => new SVGAnimatedPreserveAspectRatio(S, { e: this })); } });
  const HOW = 'userSpaceOnUse,objectBoundingBox', turnedBy = (c, a) => getters(c.prototype, { [a]() { return cached(this, a, () => new SVGAnimatedTransformList(S, { e: this, a })); } });
  typed(SVGMaskElement, `maskUnits:e/objectBoundingBox/${HOW} maskContentUnits:e/userSpaceOnUse/${HOW}`); typed(SVGFilterElement, `filterUnits:e/objectBoundingBox/${HOW} primitiveUnits:e/userSpaceOnUse/${HOW}`); typed(SVGClipPathElement, `clipPathUnits:e/userSpaceOnUse/${HOW}`); turnedBy(SVGClipPathElement, 'transform');
  typed(SVGPatternElement, `patternUnits:e/objectBoundingBox/${HOW} patternContentUnits:e/userSpaceOnUse/${HOW}`); turnedBy(SVGPatternElement, 'patternTransform');
  typed(SVGGradientElement, `gradientUnits:e/objectBoundingBox/${HOW} spreadMethod:e/pad/pad,reflect,repeat`); turnedBy(SVGGradientElement, 'gradientTransform'); constants(SVGGradientElement, { SVG_SPREADMETHOD_UNKNOWN: 0, SVG_SPREADMETHOD_PAD: 1, SVG_SPREADMETHOD_REFLECT: 2, SVG_SPREADMETHOD_REPEAT: 3 });
  typed(SVGTextContentElement, 'lengthAdjust:e/spacing/spacing,spacingAndGlyphs'); typed(SVGTextPositioningElement, 'rotate:l'); constants(SVGTextContentElement, { LENGTHADJUST_UNKNOWN: 0, LENGTHADJUST_SPACING: 1, LENGTHADJUST_SPACINGANDGLYPHS: 2 });
  typed(SVGTextPathElement, 'method:e/align/align,stretch spacing:e/exact/auto,exact'); constants(SVGTextPathElement, { TEXTPATH_METHODTYPE_UNKNOWN: 0, TEXTPATH_METHODTYPE_ALIGN: 1, TEXTPATH_METHODTYPE_STRETCH: 2, TEXTPATH_SPACINGTYPE_UNKNOWN: 0, TEXTPATH_SPACINGTYPE_AUTO: 1, TEXTPATH_SPACINGTYPE_EXACT: 2 });
  reflect(SVGAElement.prototype, 'rel hreflang type'); accessor(SVGAElement.prototype, 'relList', function () { return cached(this, 'relList', () => new DOMTokenList(this, 'rel')); }, function (v) { this.setAttribute('rel', v); });
  reflect(SVGScriptElement.prototype, 'type async:b'); reflect(SVGStyleElement.prototype, 'type media title'); alike(SVGStyleElement, HTMLStyleElement, 'sheet disabled');
  reflect(SVGImageElement.prototype, 'crossOrigin:c'); Object.assign(SVGImageElement.prototype, { decode() { const i = doc.createElement('img'); i.src = this.href.baseVal; return i.decode(); } }); getters(SVGImageElement.prototype, { preserveAspectRatio() { return cached(this, 'svg par', () => new SVGAnimatedPreserveAspectRatio(S, { e: this })); } });
  getters(SVGSVGElement.prototype, { currentTranslate() { return cached(this, 'svg translate', () => new SVGPoint()); } }); accessor(SVGSVGElement.prototype, 'currentScale', function () { return this[CACHE]?.scale ?? 1; }, function (v) { cached(this, 'scale', () => 1); this[CACHE].scale = +v; });
  const demands = c => getters(c.prototype, Object.fromEntries(['requiredExtensions', 'systemLanguage'].map(a => [a, function () { return cached(this, a, () => new SVGStringList(S, { e: this, a, l: (this.getAttribute(a) || '').trim().split(a === 'systemLanguage' ? /\s*,\s*/ : /\s+/).filter(Boolean) })); }]))); demands(SVGGraphicsElement);
  // Where the letters of a text are, in its own coordinates.
  const letter = (e, i, name) => {
    const t = e.textContent.trim(), n = i >>> 0; if (i === undefined) need([], 1);
    if (n >= t.length) throw new DOMException(`Failed to execute '${name}' on 'SVGTextContentElement': The charnum provided (${n}) is greater than or equal to the maximum bound (${t.length}).`, 'IndexSizeError');
    const s = getComputedStyle(e), c = doc.createElement('canvas').getContext('2d'), num = a => parseFloat(e.getAttribute(a)) || 0; c.font = `${s.fontStyle} ${s.fontWeight} ${s.fontSize} ${s.fontFamily}`;
    const m = c.measureText(t), x = num('x') - ({ middle: m.width / 2, end: m.width }[s.textAnchor] || 0), a = x + c.measureText(t.slice(0, n)).width, b = x + c.measureText(t.slice(0, n + 1)).width, y = num('y');
    return { y, box: new SVGRect(a, y - m.fontBoundingBoxAscent, b - a, m.fontBoundingBoxAscent + m.fontBoundingBoxDescent) };
  };
  mixInto(SVGTextContentElement, class {
    getStartPositionOfChar(i) { const l = letter(this, i, 'getStartPositionOfChar'); return new SVGPoint(l.box.x, l.y); } getEndPositionOfChar(i) { const l = letter(this, i, 'getEndPositionOfChar'); return new SVGPoint(l.box.right, l.y); }
    getExtentOfChar(i) { return letter(this, i, 'getExtentOfChar').box; } getRotationOfChar(i) { letter(this, i, 'getRotationOfChar'); const l = (this.getAttribute('rotate') || '').trim().split(/[\s,]+/); return +(l[i] ?? l[l.length - 1]) || 0; }
    getCharNumAtPosition(p) { need(arguments, 1); for (let i = this.getNumberOfChars(); i--;) { const r = letter(this, i, 'getCharNumAtPosition').box; if (p.x >= r.left && p.x <= r.right && p.y >= r.top && p.y <= r.bottom) return i; } return -1; }
    selectSubString(i, n) { need(arguments, 2); const t = doc.createTreeWalker(this, 4).nextNode(); if (!t || i >= this.getNumberOfChars()) throw new DOMException("Failed to execute 'selectSubString' on 'SVGTextContentElement': The charnum provided is out of range.", 'IndexSizeError'); const lead = t.data.length - t.data.trimStart().length; selection.setBaseAndExtent(t, Math.min(t.length, lead + i), t, Math.min(t.length, lead + i + n)); }
  });
  // The clock of animations inside of drawings does not run here.
  mixInto(SVGAnimationElement, class { get targetElement() { const h = this.getAttribute('href') || this.getAttribute('xlink:href'); return h ? h[0] === '#' ? doc.getElementById(h.slice(1)) : null : this.parentElement; }
    beginElement() { $.timed(this, 'begin', 0); } beginElementAt(offset) { need(arguments, 1); $.timed(this, 'begin', finite(offset)); } endElement() { $.timed(this, 'end', 0); } endElementAt(offset) { need(arguments, 1); $.timed(this, 'end', finite(offset)); }
    getStartTime() { const t = $.timed(this, 'start', 0); if (t === null) throw new DOMException("Failed to execute 'getStartTime' on 'SVGAnimationElement': No current interval.", 'InvalidStateError'); return Math.fround(t); }
    getCurrentTime() { let s = this.ownerSVGElement; for (let u; s && (u = s.ownerSVGElement);) s = u; return s ? s.getCurrentTime() : 0; }
    getSimpleDuration() { const d = $.timed(this, 'round', 0); if (d === null) throw new DOMException("Failed to execute 'getSimpleDuration' on 'SVGAnimationElement': No simple duration defined.", 'NotSupportedError'); return Math.fround(d); } });
  demands(SVGAnimationElement); for (const n of ['Animate', 'AnimateMotion', 'AnimateTransform', 'Set']) inherits(`SVG${n}Element`, SVGAnimationElement);
  Object.defineProperties(SVGMPathElement.prototype, Object.getOwnPropertyDescriptors(linked));
  
  for (const c of [SVGLength, SVGRect, SVGPoint, SVGMatrix, SVGNumber, SVGTransform, SVGPreserveAspectRatio]) { tagged(c); expose(c); }

  };
  delete SVGElement.prototype.getBBox; delete SVGElement.prototype.getTotalLength; delete SVGElement.prototype.getComputedTextLength;
  // What the classes of drawings have, so that they say so before they are made.
  const DRAWN_WITH = ['Geometry:pathLength getTotalLength getPointAtLength isPointInFill isPointInStroke', 'Rect:x y width height rx ry', 'Circle:cx cy r', 'Ellipse:cx cy rx ry', 'Line:x1 y1 x2 y2', 'Polygon:points animatedPoints', 'Polyline:points animatedPoints', 'Use:x y width height href', 'Image:x y width height href preserveAspectRatio crossOrigin decode', 'ForeignObject:x y width height', 'TextContent:textLength lengthAdjust getComputedTextLength getNumberOfChars getSubStringLength getCharNumAtPosition getStartPositionOfChar getEndPositionOfChar getExtentOfChar getRotationOfChar selectSubString', 'TextPositioning:x y dx dy rotate', 'TextPath:startOffset method spacing href', 'A:href target rel relList hreflang type', 'Gradient:href gradientUnits gradientTransform spreadMethod', 'LinearGradient:x1 y1 x2 y2', 'RadialGradient:cx cy r fx fy fr', 'Stop:offset', 'Pattern:x y width height href patternUnits patternContentUnits patternTransform viewBox preserveAspectRatio', 'Mask:x y width height maskUnits maskContentUnits', 'ClipPath:clipPathUnits transform', 'Filter:x y width height href filterUnits primitiveUnits', 'Marker:refX refY markerWidth markerHeight viewBox preserveAspectRatio orientAngle orientType markerUnits setOrientToAuto setOrientToAngle', 'Symbol:viewBox preserveAspectRatio', 'View:viewBox preserveAspectRatio', 'Script:type href async', 'Style:type media title sheet disabled', 'Animation:targetElement beginElement beginElementAt endElement endElementAt getStartTime getCurrentTime getSimpleDuration requiredExtensions systemLanguage', 'MPath:href', 'ComponentTransferFunction:type tableValues slope intercept amplitude exponent offset'];
  const DRAWN = 'Length Rect Point Matrix Number Transform PreserveAspectRatio AnimatedString AnimatedLength AnimatedNumber AnimatedRect AnimatedPreserveAspectRatio AnimatedTransformList TransformList PointList LengthList SwitchElement AnimatedInteger AnimatedEnumeration AnimatedBoolean AnimatedNumberList NumberList StringList UnitTypes Angle AnimatedAngle AnimatedLengthList'.split(' ').map(n => 'SVG' + n);
  const having = (o, names) => [o && o.prototype || o, names.split(' ')];
  later(drawings, [[window, DRAWN], having(SVGElement, 'className viewportElement'), having(SVGGraphicsElement, 'getBBox getCTM getScreenCTM transform nearestViewportElement farthestViewportElement requiredExtensions systemLanguage'), ...DRAWN_WITH.map(t => { const [n, l] = t.split(':'); return having(window[`SVG${n}Element`], l); }), having(SVGSVGElement, 'x y width height currentScale currentTranslate viewBox preserveAspectRatio createSVGPoint createSVGRect createSVGMatrix createSVGNumber createSVGAngle createSVGLength createSVGTransform createSVGTransformFromMatrix getElementById pauseAnimations unpauseAnimations animationsPaused getCurrentTime setCurrentTime suspendRedraw unsuspendRedraw unsuspendRedrawAll forceRedraw deselectAll checkIntersection checkEnclosure'), ...Object.entries(FILTERS).filter(([n]) => !n.startsWith('Func')).map(([n, l]) => having(window[`SVGFE${n}Element`], [l.replace(/:\S*/g, ''), PLAIN_PART.test(n) ? '' : 'x y width height result', /Std|dDev/.test(l) ? 'setStdDeviation' : '', n === 'Image' ? 'preserveAspectRatio' : ''].filter(Boolean).join(' ')))]);

  // ---- The device ----

  const holder = (name, on, members, events) => { const c = sealed(name, ''); if (events || name === 'Clipboard') Object.setPrototypeOf(c.prototype, EventTarget.prototype); if (events) handlers(c.prototype, events); Object.defineProperties(c.prototype, Object.getOwnPropertyDescriptors(members)); const o = new c(S, {}); hidden(o, LISTENERS, {}); if (on) getters(on[0].prototype || on[0], { [on[1]]: () => o }); return o; };
  const refused = (own, what, name = 'NotAllowedError') => called(() => Promise.reject(new DOMException(what, name)), own);
  const lens = holder('VisualViewport', null, {
    get offsetLeft() { return 0; }, get offsetTop() { return 0; }, get pageLeft() { return window.scrollX; }, get pageTop() { return window.scrollY; }, get scale() { return 1; },
    get width() { return doc.documentElement ? doc.documentElement.clientWidth : window.innerWidth; }, get height() { return window.innerHeight; },
    addEventListener(t, ...a) { EventTarget.prototype.addEventListener.call(this, t, ...a); if ((t === 'resize' || t === 'scroll') && !this[S][t]) { this[S][t] = true; window.addEventListener(t, () => dispatch(this, trust(new Event(t)), true)); } },
  }, 'resize scroll scrollend'); replaceable('visualViewport', () => lens);
  const PermissionStatus = sealed('PermissionStatus', 'name state'); Object.setPrototypeOf(PermissionStatus.prototype, EventTarget.prototype); handlers(PermissionStatus.prototype, 'change');
  delete Navigator.prototype.permissions; delete Navigator.prototype.mediaDevices; const { storage, clipboard } = Navigator.prototype; delete Navigator.prototype.storage; delete Navigator.prototype.clipboard;
  const PERMISSIONS = 'accelerometer ambient-light-sensor background-fetch background-sync bluetooth camera captured-surface-control clipboard-read clipboard-sanitized-write clipboard-write display-capture fullscreen geolocation gyroscope idle-detection keyboard-lock local-fonts local-network-access magnetometer microphone midi nfc notifications payment-handler periodic-background-sync persistent-storage pointer-lock push screen-wake-lock speaker-selection storage-access top-level-storage-access window-management'.split(' ');
  // Devices have names once the user has allowed them.
  const mayGrab = kind => $.grabDevices().some((k, i, l) => i % 3 === 0 && k === kind && l[i + 2]) ? 'granted' : 'prompt';
  holder('Permissions', [Navigator, 'permissions'], { query(d) { if (!d || typeof d !== 'object' || d.name === undefined) return Promise.reject(new TypeError("Failed to execute 'query' on 'Permissions': The provided value is not of type 'PermissionDescriptor'.")); if (!PERMISSIONS.includes(String(d.name))) return Promise.reject(new TypeError(`Failed to execute 'query' on 'Permissions': Failed to read the 'name' property from 'PermissionDescriptor': The provided value '${d.name}' is not a valid enum value of type PermissionName.`)); const s = new PermissionStatus(S, { name: String(d.name), state: /^(clipboard-write|clipboard-sanitized-write|accelerometer|gyroscope|background-sync)$/.test(d.name) ? 'granted' : /^(camera|microphone|geolocation|clipboard-read)$/.test(d.name) ? mayGrab({ camera: 'videoinput', microphone: 'audioinput', 'clipboard-read': 'clipboard' }[d.name] || d.name) : d.name === 'notifications' ? { default: 'prompt' }[$.noteMay()] || $.noteMay() : 'denied' }); hidden(s, LISTENERS, {}); return Promise.resolve(s); } });
  holder('MediaDevices', [Navigator, 'mediaDevices'], { enumerateDevices: () => promised(() => streams('places')()), getUserMedia(o = undefined) { return promised(() => streams('grab')('getUserMedia', o, false)); }, getDisplayMedia(o = undefined) { return promised(() => streams('grab')('getDisplayMedia', o, true)); }, getSupportedConstraints: () => ({ aspectRatio: true, deviceId: true, facingMode: true, frameRate: true, height: true, width: true, autoGainControl: true, echoCancellation: true, noiseSuppression: true, sampleRate: true }) }, 'devicechange');
  // As it was before promises.
  for (const k of ['getUserMedia', 'webkitGetUserMedia']) Navigator.prototype[k] = { [k](o, ok, bad) { if (arguments.length < 3) throw new TypeError(`Failed to execute '${k}' on 'Navigator': 3 arguments required, but only ${arguments.length} present.`); navigator.mediaDevices.getUserMedia(o).then(ok, bad); } }[k];
  const GeolocationPositionError = sealed('GeolocationPositionError', 'code message'); constants(GeolocationPositionError, { PERMISSION_DENIED: 1, POSITION_UNAVAILABLE: 2, TIMEOUT: 3 });
  const numbers = o => { const l = {}; for (const k of 'accuracy latitude longitude altitude altitudeAccuracy heading speed'.split(' ')) l[k] = o[k]; return l; };
  const GeolocationCoordinates = sealed('GeolocationCoordinates', 'accuracy latitude longitude altitude altitudeAccuracy heading speed'), GeolocationPosition = sealed('GeolocationPosition', 'coords timestamp');
  GeolocationCoordinates.prototype.toJSON = { toJSON() { return numbers(this); } }.toJSON; GeolocationPosition.prototype.toJSON = { toJSON() { return { timestamp: this.timestamp, coords: this.coords.toJSON() }; } }.toJSON;
  let last = null, watches = 0; const watching = new Map();
  // One question for each, which goes on until nobody wants to know any more.
  const locate = (ok, no, o, name, once) => {
    const to = `Failed to execute '${name}' on 'Geolocation': `; if (typeof ok !== 'function') throw new TypeError(to + "parameter 1 is not of type 'Function'."); if (no !== undefined && no !== null && typeof no !== 'function') throw new TypeError(to + "parameter 2 is not of type 'Function'.");
    o = o === undefined || o === null ? {} : o; const id = ++watches, most = Math.max(0, +(o.maximumAge ?? 0) || 0), limit = o.timeout === undefined ? Infinity : Math.max(0, +o.timeout || 0); let clock = 0, n = 0, over = false;
    const end = () => { over = true; clearTimeout(clock); watching.delete(id); if (n) { $.grabStop(n, true, true); streams('GRABS').delete(n); } }, fails = (code, message) => { if (once) end(); if (typeof no === 'function') no(new GeolocationPositionError(S, { code, message })); };
    const waits = () => { clearTimeout(clock); if (limit < Infinity) clock = setTimeout(() => { if (!over) fails(3, 'Timeout expired'); }, limit); }, gives = () => { if (once) end(); ok(last); };
    watching.set(id, end);
    if (!window.isSecureContext) { $.task(() => { end(); fails(1, 'Only secure origins are allowed (see: https://goo.gl/Y0ZkNV).'); }); return id; }
    if (last && most && Date.now() - last.timestamp <= most) { $.task(() => { if (!over) gives(); }); if (once) return id; }
    const got = $.grabPlace(!!o.enableHighAccuracy); if (!got) { $.task(() => { end(); fails(2, 'Position is not available.'); }); return id; }
    let first = true; n = got[0]; streams('GRABS').set(n, { ok() { waits(); }, bad(name) { streams('GRABS').delete(n); n = 0; end(); if (name === 'NotAllowedError') fails(1, 'User denied Geolocation'); else fails(2, 'Position is not available.'); }, picture() {}, ended() {}, place(p) {
      const [latitude, longitude, accuracy, altitude, altitudeAccuracy, heading, speed] = p.split(',').map(x => x === '' ? null : +x), c = { latitude, longitude, accuracy, altitude, altitudeAccuracy, heading, speed }; clearTimeout(clock);
      const same = last && JSON.stringify(numbers(last.coords)) === JSON.stringify(numbers(c)); if (!same || !last) last = new GeolocationPosition(S, { coords: new GeolocationCoordinates(S, c), timestamp: Date.now() }); if (!same || first || once) { first = false; gives(); }
    } }); return id;
  };
  holder('Geolocation', [Navigator, 'geolocation'], { getCurrentPosition(ok, no = undefined, o = undefined) { need(arguments, 1); locate(ok, no, o, 'getCurrentPosition', true); }, watchPosition(ok, no = undefined, o = undefined) { need(arguments, 1); return locate(ok, no, o, 'watchPosition', false); }, clearWatch(n) { need(arguments, 1); const f = watching.get(n | 0); if (f) f(); } });
  // What was copied last, once the user has allowed it.
  const copied = name => { const to = `Failed to execute '${name}' on 'Clipboard': `, no = m => new DOMException(to + m, 'NotAllowedError'); if (!doc.hasFocus()) throw no('Document is not focused.'); const got = $.grabPaste(); if (!got) throw no('Read permission denied.'); return new Promise((ok, bad) => streams('GRABS').set(got[0], { ok() {}, bad: () => { streams('GRABS').delete(got[0]); bad(no('Read permission denied.')); }, clip: (...l) => ok(l), ended() {} })); };
  clipboard.readText = { async readText() { return (await copied('readText'))[0] ?? ''; } }.readText;
  clipboard.read = { async read() { const [text, html, png] = await copied('read'), o = {}; if (text !== null) o['text/plain'] = new Blob([text], { type: 'text/plain' }); if (html !== null) o['text/html'] = new Blob([html], { type: 'text/html' }); if (png) o['image/png'] = new Blob([png], { type: 'image/png' }); return Object.keys(o).length ? [new ClipboardItem(o)] : []; } }.read;
  holder('StorageManager', [Navigator, 'storage'], storage); holder('Clipboard', [Navigator, 'clipboard'], clipboard);
  const held = new Map();
  const turn = name => { const h = held.get(name); if (!h) return; while (h.wait.length) { const w = h.wait[0]; if (h.now.length && !(w.mode === 'shared' && h.now.every(x => x.mode === 'shared'))) break; h.wait.shift(); w.run(); } if (!h.now.length && !h.wait.length) held.delete(name); };
  const Lock = sealed('Lock', 'name mode');
  holder('LockManager', [Navigator, 'locks'], {
    request(name, o, f = undefined) {
      if (f === undefined) { f = o; o = {}; } name = String(name); const { mode = 'exclusive', ifAvailable = false, steal = false, signal } = o || {};
      const no = (m, t = 'NotSupportedError') => Promise.reject(new DOMException(`Failed to execute 'request' on 'LockManager': ${m}`, t));
      if (typeof f !== 'function') return Promise.reject(new TypeError("Failed to execute 'request' on 'LockManager': parameter 2 is not of type 'Function'."));
      if (name.startsWith('-')) return no("Names cannot start with '-'."); if (steal && ifAvailable) return no("The 'steal' and 'ifAvailable' options cannot be used together."); if (signal && (steal || ifAvailable)) return no("The 'signal' option cannot be used with 'steal' or 'ifAvailable'."); if (signal && signal.aborted) return Promise.reject(signal.reason);
      return new Promise((ok, bad) => {
        let h = held.get(name); if (!h) held.set(name, h = { now: [], wait: [] });
        const me = { name, mode, bad, run() { h.now.push(me); let r; try { r = Promise.resolve(f(new Lock(S, { name, mode }))); } catch (x) { r = Promise.reject(x); } const end = g => v => { const i = h.now.indexOf(me); if (i >= 0) h.now.splice(i, 1); g(v); turn(name); }; r.then(end(ok), end(bad)); } };
        if (steal) { for (const x of h.now.splice(0)) x.bad(new DOMException("Lock broken by another request with the 'steal' option.", 'AbortError')); h.wait.unshift(me); return $.task(() => turn(name)); }
        if (ifAvailable && (h.wait.length || h.now.length && !(mode === 'shared' && h.now.every(x => x.mode === 'shared')))) return $.task(() => { try { Promise.resolve(f(null)).then(ok, bad); } catch (x) { bad(x); } });
        if (signal) signal.addEventListener('abort', () => { const i = h.wait.indexOf(me); if (i >= 0) { h.wait.splice(i, 1); bad(signal.reason); turn(name); } }, { once: true });
        h.wait.push(me); $.task(() => turn(name));
      });
    },
    query() { const l = k => [...held].flatMap(([, h]) => h[k].map(x => ({ name: x.name, mode: x.mode, clientId: 'fastshark' }))); return Promise.resolve({ held: l('now'), pending: l('wait') }); },
  });
  Object.assign(Navigator.prototype, { registerProtocolHandler() {}, unregisterProtocolHandler() {} });
  // Nobody has allowed them, as if the user had said no.
  for (const [name, o] of [['Screen', screen], ['ScreenOrientation', screen.orientation], ['Scheduler', window.scheduler]]) {
    const c = sealed(name, ''); if (o !== window.scheduler) { Object.setPrototypeOf(c.prototype, EventTarget.prototype); handlers(c.prototype, 'change'); }
    { for (const k of Object.getOwnPropertyNames(o)) { const d = Object.getOwnPropertyDescriptor(o, k); if (!d.configurable) continue; delete o[k]; Object.defineProperty(c.prototype, k, 'value' in d && typeof d.value !== 'function' ? { get: called(function () { return d.value; }, 'get ' + k), enumerable: true, configurable: true } : d); } Object.setPrototypeOf(o, c.prototype); }
  }
  // There are none: what they were for is built in.
  ['PluginArray', 'MimeTypeArray'].forEach((name, i) => {
    const c = sealed(name, ''), of = o => { if (o !== PLUGINS[i]) throw new TypeError('Illegal invocation'); return o; };
    Object.defineProperties(c.prototype, Object.getOwnPropertyDescriptors({ get length() { return of(this), 0; }, item() { need(arguments, 1); of(this); return null; }, namedItem() { need(arguments, 1); of(this); return null; } }));
    if (!i) c.prototype.refresh = { refresh() { of(this); } }.refresh;
    hidden(c.prototype, Symbol.iterator, Array.prototype.values); Object.setPrototypeOf(PLUGINS[i], c.prototype);
  });
  { const P = sealed('Plugin', 'name filename description length'); sealed('MimeType', 'type suffixes description enabledPlugin'); Object.assign(P.prototype, { item(i) { need(arguments, 1); return this[S][i >>> 0] || null; }, namedItem(n) { need(arguments, 1); return this[S][n] || null; } }); hidden(P.prototype, Symbol.iterator, Array.prototype.values); }
  Object.assign(ScreenOrientation.prototype, { lock: refused('lock', 'screen.orientation.lock() is not available on this device.', 'NotSupportedError'), unlock() {} });
  if (!('stackTraceLimit' in Error)) Error.stackTraceLimit = 10;

  // ---- XPath ----

  later(() => {

  // Reads an expression into a tree of functions `(node, position, size) => value`.
  const xpathOf = (text, resolve) => {
    const bad = () => { throw new DOMException(`Failed to execute 'evaluate' on 'Document': The string '${text}' is not a valid XPath expression.`, 'SyntaxError'); };
    const words = []; let rest = text;
    for (;;) {
      rest = rest.trimStart(); if (!rest) break;
      const m = /^(?:"[^"]*"|'[^']*'|\d+(?:\.\d*)?|\.\d+|\/\/|::|\.\.|!=|<=|>=|[-+*|=<>()[\]@,./$]|[\p{L}_][\p{L}\p{N}_.-]*(?::(?!:)(?:\*|[\p{L}_][\p{L}\p{N}_.-]*))?)/u.exec(rest); if (!m) bad();
      let w = m[0]; const last = words[words.length - 1];
      // Names and `*` are operators where a value has just ended.
      const ends = last && !/^(::|[@([,/|+=<>$-]|\/\/|!=|<=|>=|op .*)$/.test(last);
      if (ends && /^(and|or|div|mod|\*)$/.test(w)) w = 'op ' + w;
      words.push(w); rest = rest.slice(m[0].length);
    }
    let i = 0; const at = w => words[i] === w && (i++, true), want = w => { if (!at(w)) bad(); };
    const str = v => Array.isArray(v) ? v.length ? own(v[0]) : '' : typeof v === 'number' ? String(v) : String(v);
    const own = n => n.nodeType === 2 ? n.value : n.nodeType === 9 ? n.documentElement ? n.documentElement.textContent : '' : n.textContent;
    const num = v => typeof v === 'number' ? v : typeof v === 'boolean' ? +v : /^\s*-?(\d+(\.\d*)?|\.\d+)\s*$/.test(v = str(v)) ? +v : NaN;
    const yes = v => Array.isArray(v) ? v.length > 0 : typeof v === 'number' ? v !== 0 && !isNaN(v) : !!v;
    const order = l => { const u = [...new Set(l)]; return u.sort((a, b) => { const [x, y] = [a.nodeType === 2 ? a.ownerElement : a, b.nodeType === 2 ? b.ownerElement : b]; if (x === y) return a.nodeType === 2 ? b.nodeType === 2 ? 0 : 1 : -1; return x.compareDocumentPosition(y) & 4 ? -1 : 1; }); };
    const up = n => n.nodeType === 2 ? n.ownerElement : n.parentNode, deep = (n, out = []) => { for (let c = n.firstChild; c; c = c.nextSibling) { out.push(c); deep(c, out); } return out; };
    const above = n => { const l = []; for (n = up(n); n; n = up(n)) l.push(n); return l; }, along = (n, k) => { const l = []; if (n.nodeType !== 2) for (n = n[k]; n; n = n[k]) l.push(n); return l; };
    const AXES = {
      child: n => [...n.childNodes || []], descendant: n => deep(n), 'descendant-or-self': n => [n, ...deep(n)], parent: n => up(n) ? [up(n)] : [], ancestor: above, 'ancestor-or-self': n => [n, ...above(n)], self: n => [n],
      attribute: n => n.nodeType === 1 ? [...n.attributes] : [], 'following-sibling': n => along(n, 'nextSibling'), 'preceding-sibling': n => along(n, 'previousSibling'), namespace: () => [],
      following: n => [n, ...above(n)].flatMap(a => along(a, 'nextSibling').flatMap(s => [s, ...deep(s)])), preceding: n => [n, ...above(n)].flatMap(a => along(a, 'previousSibling').flatMap(s => [s, ...deep(s)].reverse())),
    };
    const compare = (op, a, b) => {
      const one = (x, y) => { if (op === '=' || op === '!=') { const same = typeof x === 'boolean' || typeof y === 'boolean' ? yes(x) === yes(y) : typeof x === 'number' || typeof y === 'number' ? num(x) === num(y) : str(x) === str(y); return same === (op === '='); } [x, y] = [num(x), num(y)]; return op === '<' ? x < y : op === '>' ? x > y : op === '<=' ? x <= y : x >= y; };
      if (Array.isArray(a) && typeof b === 'boolean') a = yes(a); if (Array.isArray(b) && typeof a === 'boolean') b = yes(b);
      const l = Array.isArray(a) ? a.map(own) : [a], r = Array.isArray(b) ? b.map(own) : [b]; return l.some(x => r.some(y => one(x, y)));
    };
    const rounded = v => v < 0 && v >= -0.5 ? -0 : Math.floor(v + 0.5);
    const CALLS = {
      last: (c, n, p, s) => s, position: (c, n, p) => p, count: ([a]) => a.length, id: ([a], n) => { const d = n.ownerDocument || n; return order((Array.isArray(a) ? a.map(own).join(' ') : str(a)).split(/\s+/).map(x => x && d.getElementById(x)).filter(Boolean)); },
      'local-name': ([a], n) => { const x = a ? a[0] : n; return x && (x.nodeType === 1 || x.nodeType === 2) ? x.localName : ''; }, name: ([a], n) => { const x = a ? a[0] : n; return x && (x.nodeType === 1 || x.nodeType === 2) ? x.nodeName : ''; }, 'namespace-uri': ([a], n) => { const x = a ? a[0] : n; return x && x.namespaceURI || ''; },
      string: ([a], n) => a === undefined ? own(n) : str(a), concat: a => a.map(str).join(''), 'starts-with': ([a, b]) => str(a).startsWith(str(b)), contains: ([a, b]) => str(a).includes(str(b)), 'substring-before': ([a, b]) => { a = str(a); const k = a.indexOf(str(b)); return k < 0 ? '' : a.slice(0, k); }, 'substring-after': ([a, b]) => { a = str(a); b = str(b); const k = a.indexOf(b); return k < 0 ? '' : a.slice(k + b.length); },
      substring: ([a, b, c]) => { const from = rounded(num(b)), to = c === undefined ? 1 / 0 : from + rounded(num(c)); return [...str(a)].filter((x, k) => k + 1 >= from && k + 1 < to).join(''); }, 'string-length': ([a], n) => [...a === undefined ? own(n) : str(a)].length, 'normalize-space': ([a], n) => (a === undefined ? own(n) : str(a)).trim().replace(/[ \t\r\n]+/g, ' '), translate: ([a, b, c]) => { const f = [...str(b)], t = [...str(c)]; return [...str(a)].map(x => { const k = f.indexOf(x); return k < 0 ? x : t[k] || ''; }).join(''); },
      boolean: ([a]) => yes(a), not: ([a]) => !yes(a), true: () => true, false: () => false, lang: ([a], n) => { for (let e = n.nodeType === 1 ? n : up(n); e && e.nodeType === 1; e = e.parentNode) { const l = e.getAttribute('xml:lang') || e.getAttribute('lang'); if (l) return l.toLowerCase().split('-')[0] === str(a).toLowerCase() || l.toLowerCase() === str(a).toLowerCase(); } return false; },
      number: ([a], n) => num(a === undefined ? own(n) : a), sum: ([a]) => a.reduce((s, x) => s + num(own(x)), 0), floor: ([a]) => Math.floor(num(a)), ceiling: ([a]) => Math.ceil(num(a)), round: ([a]) => rounded(num(a)),
    };
    const isName = w => w !== undefined && /^[\p{L}_]/u.test(w);
    const predicates = () => { const l = []; while (at('[')) { l.push(any()); want(']'); } return l; };
    const chosen = (l, tests) => { for (const t of tests) { const n = l.length; l = l.filter((x, k) => { const v = t(x, k + 1, n); return typeof v === 'number' ? v === k + 1 : yes(v); }); } return l; };
    const step = () => {
      if (at('.')) return n => [n]; if (at('..')) return AXES.parent;
      let axis = 'child'; if (at('@')) axis = 'attribute'; else if (words[i + 1] === '::') { axis = words[i]; i += 2; }
      if (!Object.hasOwn(AXES, axis)) bad();
      const w = words[i++], main = axis === 'attribute' ? 2 : 1; let test;
      if (w === '*') test = n => n.nodeType === main; else if (!isName(w)) bad();
      else if (words[i] === '(' && /^(node|text|comment|processing-instruction)$/.test(w)) { i++; const target = words[i] !== ')' ? words[i++].slice(1, -1) : null; want(')'); test = w === 'node' ? () => true : w === 'text' ? n => n.nodeType === 3 || n.nodeType === 4 : w === 'comment' ? n => n.nodeType === 8 : n => n.nodeType === 7 && (target === null || n.target === target); }
      else {
        const [p, l] = w.includes(':') ? w.split(':') : [null, w]; let ns = null; if (p !== null) { ns = !resolve ? null : typeof resolve === 'function' ? resolve(p) : resolve.lookupNamespaceURI(p); if (!ns) throw new DOMException(`Failed to execute 'evaluate' on 'Document': The string '${text}' contains unresolvable namespaces.`, 'NamespaceError'); }
        test = n => { if (n.nodeType !== main) return false; if (p !== null) return n.namespaceURI === ns && (l === '*' || n.localName === l); const html = main === 1 && n.namespaceURI === 'http://www.w3.org/1999/xhtml' && n.ownerDocument.contentType === 'text/html'; return html ? n.localName === l.toLowerCase() : !n.namespaceURI && n.localName === (main === 2 && n.ownerElement && n.ownerElement.namespaceURI === 'http://www.w3.org/1999/xhtml' ? l.toLowerCase() : l); };
      }
      const tests = predicates(); return n => chosen(AXES[axis](n).filter(test), tests);
    };
    const DEEP = n => AXES['descendant-or-self'](n), begins = () => words[i] !== undefined && (words[i] === '.' || words[i] === '..' || words[i] === '@' || words[i] === '*' || isName(words[i]));
    const follow = steps => l => steps.reduce((all, f) => order(all.flatMap(n => f(n))), l);
    const steps = () => { const l = []; do l.push(step()); while (at('/') || at('//') && l.push(DEEP)); return l; };
    const path = () => {
      if (at('/')) { const l = begins() ? steps() : []; return n => follow(l)([n.nodeType === 9 ? n : n.ownerDocument && n.ownerDocument.contains(n.ownerElement || n) ? n.ownerDocument : above(n).pop() || n]); }
      if (at('//')) { const l = [DEEP, ...steps()]; return n => follow(l)([n.nodeType === 9 ? n : n.ownerDocument && n.ownerDocument.contains(n.ownerElement || n) ? n.ownerDocument : above(n).pop() || n]); }
      const w = words[i]; let first;
      if (at('(')) { first = any(); want(')'); } else if (/^["']/.test(w)) { i++; const v = w.slice(1, -1); first = () => v; } else if (/^[\d]|^\.\d/.test(w)) { i++; const v = +w; first = () => v; }
      else if (isName(w) && words[i + 1] === '(' && !/^(node|text|comment|processing-instruction)$/.test(w)) { if (!Object.hasOwn(CALLS, w)) bad(); i += 2; const a = []; if (!at(')')) { do a.push(any()); while (at(',')); want(')'); } first = (n, p, s) => CALLS[w](a.map(f => f(n, p, s)), n, p, s); }
      else { if (!begins()) bad(); const l = steps(); return n => follow(l)([n]); }
      const tests = predicates(), more = at('/') ? steps() : at('//') ? [DEEP, ...steps()] : [];
      return tests.length || more.length ? (n, p, s) => { const v = first(n, p, s); if (!Array.isArray(v)) bad(); return follow(more)(chosen(v, tests)); } : first;
    };
    const chainOf = (next, ops) => () => { let a = next(); for (;;) { const op = ops.find(o => words[i] === o[0]); if (!op) return a; i++; const [l, r] = [a, next()]; a = (n, p, s) => op[1](() => l(n, p, s), () => r(n, p, s)); } };
    const union = chainOf(path, [['|', (a, b) => order([...a(), ...b()])]]);
    const minus = () => { let k = 0; while (at('-')) k++; const f = union(); return k ? (n, p, s) => (k % 2 ? -1 : 1) * num(f(n, p, s)) : f; };
    const times = chainOf(minus, [['op *', (a, b) => num(a()) * num(b())], ['op div', (a, b) => num(a()) / num(b())], ['op mod', (a, b) => num(a()) % num(b())]]);
    const plus = chainOf(times, [['+', (a, b) => num(a()) + num(b())], ['-', (a, b) => num(a()) - num(b())]]);
    const less = chainOf(plus, ['<=', '>=', '<', '>'].map(o => [o, (a, b) => compare(o, a(), b())]));
    const same = chainOf(less, ['=', '!='].map(o => [o, (a, b) => compare(o, a(), b())]));
    const both = chainOf(same, [['op and', (a, b) => yes(a()) && yes(b())]]);
    const any = chainOf(both, [['op or', (a, b) => yes(a()) || yes(b())]]);
    const f = any(); if (i < words.length) bad();
    return { f, str, num, yes };
  };
  class XPathResult {
    constructor(k = undefined, v, type, { str, num, yes }) {
      if (k !== S) illegal();
      if (type === 0) type = Array.isArray(v) ? 4 : typeof v === 'number' ? 1 : typeof v === 'string' ? 2 : 3;
      if (type > 3 && !Array.isArray(v)) throw new DOMException("Failed to execute 'evaluate' on 'Document': The result is not a node set, and therefore cannot be converted to the desired type.", 'TypeMismatchError');
      hidden(this, S, { type, v: type === 1 ? num(v) : type === 2 ? str(v) : type === 3 ? yes(v) : v, i: 0 });
    }
    get resultType() { return this[S].type; } get invalidIteratorState() { return false; }
    #as(types, what) { if (!types.includes(this[S].type)) throw new TypeError(`Failed to read the '${what}' property from 'XPathResult': The result type is not a ${what}.`); return this[S].v; }
    get numberValue() { return this.#as([1], 'number'); } get stringValue() { return this.#as([2], 'string'); } get booleanValue() { return this.#as([3], 'boolean'); }
    get singleNodeValue() { return this.#as([8, 9], 'single node')[0] || null; } get snapshotLength() { return this.#as([6, 7], 'snapshot').length; }
    iterateNext() { return this.#as([4, 5], 'iterator')[this[S].i++] || null; } snapshotItem(i) { return this.#as([6, 7], 'snapshot')[i] || null; }
  }
  constants(XPathResult, { ANY_TYPE: 0, NUMBER_TYPE: 1, STRING_TYPE: 2, BOOLEAN_TYPE: 3, UNORDERED_NODE_ITERATOR_TYPE: 4, ORDERED_NODE_ITERATOR_TYPE: 5, UNORDERED_NODE_SNAPSHOT_TYPE: 6, ORDERED_NODE_SNAPSHOT_TYPE: 7, ANY_UNORDERED_NODE_TYPE: 8, FIRST_ORDERED_NODE_TYPE: 9 });
  class XPathExpression { constructor(k = undefined, x) { if (k !== S) illegal(); hidden(this, S, x); } evaluate(n, type = 0) { need(arguments, 1); return new XPathResult(S, this[S].f(n, 1, 1), type, this[S]); } }
  const xpath = { createExpression(t, r = null) { need(arguments, 1); return new XPathExpression(S, xpathOf(String(t), r)); }, createNSResolver: n => n, evaluate(t, n, r = null, type = 0) { need(arguments, 2); return this.createExpression(t, r).evaluate(n, type); } };
  class XPathEvaluator {}
  for (const [k, f] of Object.entries(xpath)) { hidden(Document.prototype, k, f); hidden(XPathEvaluator.prototype, k, f); }
  [XPathResult, XPathExpression, XPathEvaluator].forEach(c => { tagged(c); expose(c); });
  }, [[window, ['XPathResult', 'XPathExpression', 'XPathEvaluator']], [Document.prototype, ['evaluate', 'createExpression', 'createNSResolver']]]);

  // ---- Sound that scripts make ----

  later(() => {
  const SOUNDS = new Map(), MODES = ['max', 'clamped-max', 'explicit'], F32 = Float32Array;
  const no = (name, m) => new DOMException(m, name);
  const float = (v, to) => { v = +v; if (!Number.isFinite(v)) throw new TypeError(`Failed to ${to}: The provided float value is non-finite.`); return Math.fround(v); };
  const double = (v, to) => { v = +v; if (!Number.isFinite(v)) throw new TypeError(`Failed to ${to}: The provided double value is non-finite.`); return v; };
  const lost = new FinalizationRegistry(([c, n]) => $.soundLose(c, n)), lostClips = new FinalizationRegistry(n => $.soundKept(n, true));
  const long = v => { v = Math.trunc(+v); return Number.isFinite(v) ? v : 0; };
  const range = (what, v, low, high) => no('IndexSizeError', `The ${what} provided (${v}) is outside the range [${low}, ${high}].`);

  class AudioBuffer {
    constructor(o) {
      if (o === S) { const [, clip, rate, count, length] = arguments; hidden(this, S, { clip, data: null, rate, count, length }); lostClips.register(this, clip, this[S]); return; }
      const to = "construct 'AudioBuffer'"; need(arguments, 1);
      if (o === null || typeof o !== 'object') throw new TypeError(`Failed to ${to}: The provided value is not of type 'AudioBufferOptions'.`);
      for (const k of ['length', 'sampleRate']) if (o[k] === undefined) throw new TypeError(`Failed to ${to}: Failed to read the '${k}' property from 'AudioBufferOptions': Required member is undefined.`);
      const count = o.numberOfChannels === undefined ? 1 : long(o.numberOfChannels), length = long(o.length), rate = float(o.sampleRate, to);
      if (count < 1 || count > 32) throw no('NotSupportedError', `Failed to ${to}: The number of channels provided (${count}) is outside the range [1, 32].`);
      if (length < 1) throw no('NotSupportedError', `Failed to ${to}: The number of frames provided (${length}) is less than or equal to the minimum bound (0).`);
      if (rate < 3000 || rate > 768000) throw no('NotSupportedError', `Failed to ${to}: The sample rate provided (${rate}) is outside the range [3000, 768000].`);
      hidden(this, S, { clip: 0, data: Array.from({ length: count }, () => new F32(length)), rate, count, length });
    }
    get length() { return this[S].length; } get duration() { return this[S].length / this[S].rate; } get sampleRate() { return this[S].rate; } get numberOfChannels() { return this[S].count; }
    getChannelData(i) {
      need(arguments, 1); const s = this[S]; i = long(i);
      if (i < 0 || i >= s.count) throw no('IndexSizeError', `Failed to execute 'getChannelData' on 'AudioBuffer': channel index (${i}) exceeds number of channels (${s.count})`);
      return dataOf(this)[i];
    }
    copyFromChannel(to, i, from = 0) { need(arguments, 2); to.set(this.getChannelData(i).subarray(from >>> 0, (from >>> 0) + to.length)); }
    copyToChannel(from, i, to = 0) { need(arguments, 2); const d = this.getChannelData(i); to >>>= 0; if (to < d.length) d.set(from.subarray(0, d.length - to), to); }
  }
  // Only what somebody looks at is there twice.
  const dataOf = b => { const s = b[S]; if (!s.data) { s.data = $.soundKept(s.clip).map(x => new F32(x)); $.soundKept(s.clip, true); lostClips.unregister(s); s.clip = 0; } return s.data; };
  const withClip = (b, f) => { const s = b[S], n = s.clip || $.soundKeep(s.rate, s.data); f(n); if (!s.clip) $.soundKept(n, true); };

  class AudioParam {
    constructor(k = undefined, ctx, node, i, [name, value, min = -3.4028234663852886e38, max = 3.4028234663852886e38, rate = 'a-rate', fixed = false]) { if (k !== S) illegal(); hidden(this, S, { ctx, node, i, name, value: Math.fround(value), min: Math.fround(min), max: Math.fround(max), rate, fixed }); }
    #do(what, v, t, more) { const s = this[S]; return $.soundParam(s.ctx[S].id, s.node, s.i, what, v, t, more); }
    #when(t, to, what = 'Time') { t = double(t, to); if (t < 0) throw new RangeError(`Failed to ${to}: ${what} must be a finite non-negative number: ${t}`); return t; }
    #plan(to, what, v, t, more) { if (!this.#do(what, v, t, more)) throw no('NotSupportedError', `Failed to ${to}: ${what === 'curve' ? 'setValueCurveAtTime' : 'event'}(..., ${t}) overlaps with another event`); return this; }
    get value() { return this.#do('value'); } set value(v) { this.#do('now', float(v, "set the 'value' property on 'AudioParam'")); }
    get automationRate() { return this[S].rate; } set automationRate(v) { const s = this[S]; if (v !== 'a-rate' && v !== 'k-rate' || v === s.rate) return; if (s.fixed) throw no('InvalidStateError', `Failed to set the 'automationRate' property on 'AudioParam': ${s.name}.automationRate is fixed and cannot be changed to "${v}"`); s.rate = v; this.#do('slow', +(v === 'k-rate')); }
    get defaultValue() { return this[S].value; } get minValue() { return this[S].min; } get maxValue() { return this[S].max; }
    setValueAtTime(v, t) { need(arguments, 2); const to = "execute 'setValueAtTime' on 'AudioParam'"; return this.#plan(to, 'set', float(v, to), this.#when(t, to)); }
    linearRampToValueAtTime(v, t) { need(arguments, 2); const to = "execute 'linearRampToValueAtTime' on 'AudioParam'"; return this.#plan(to, 'linear', float(v, to), this.#when(t, to)); }
    exponentialRampToValueAtTime(v, t) { need(arguments, 2); const to = "execute 'exponentialRampToValueAtTime' on 'AudioParam'"; v = float(v, to); if (!v) throw new RangeError(`Failed to ${to}: The float target value provided (0) should not be in the range (-1.40130e-45, 1.40130e-45).`); return this.#plan(to, 'exponential', v, this.#when(t, to)); }
    setTargetAtTime(v, t, tau) { need(arguments, 3); const to = "execute 'setTargetAtTime' on 'AudioParam'"; return this.#plan(to, 'target', float(v, to), this.#when(t, to), this.#when(tau, to, 'Time constant')); }
    setValueCurveAtTime(l, t, d) { need(arguments, 3); const to = "execute 'setValueCurveAtTime' on 'AudioParam'"; l = F32.from(l); if (l.length < 2) throw no('InvalidStateError', `Failed to ${to}: The curve length provided (${l.length}) is less than the minimum bound (2).`); t = this.#when(t, to); d = double(d, to); if (d <= 0) throw new RangeError(`Failed to ${to}: Duration must be a finite positive number: ${d}`); return this.#plan(to, 'curve', l, t, d); }
    cancelScheduledValues(t) { need(arguments, 1); this.#do('cancel', 0, this.#when(t, "execute 'cancelScheduledValues' on 'AudioParam'")); return this; }
    cancelAndHoldAtTime(t) { need(arguments, 1); this.#do('hold', 0, this.#when(t, "execute 'cancelAndHoldAtTime' on 'AudioParam'")); return this; }
  }

  class AudioNode extends EventTarget {
    constructor(k = undefined) { super(); if (k !== S) illegal(); }
    get context() { return this[S].ctx; } get numberOfInputs() { return this[S].ins; } get numberOfOutputs() { return this[S].outs; }
    get channelCount() { return this[S].count; } set channelCount(v) {
      const s = this[S], to = `Failed to set the 'channelCount' property on 'AudioNode': `; v = long(v); if (v === s.count) return;
      if (s.fixed) throw no(s.fixed, to + (s.fixed === 'InvalidStateError' ? `The channelCount of this node cannot be changed from ${s.count}` : `The channelCount provided (${v}) is not supported by this node.`));
      if (v < 1 || v > (s.free ? 32 : s.most || 32)) throw no(s.most && s.kind === 'output' ? 'IndexSizeError' : 'NotSupportedError', to + `The channel count provided (${v}) is outside the range [1, ${s.most || 32}].`);
      s.count = v; $.soundSet(s.ctx[S].id, s.id, 'count', v);
    }
    get channelCountMode() { return this[S].mode; } set channelCountMode(v) { const s = this[S]; if (!MODES.includes(v) || v === s.mode) return; if (s.fixed || s.most && v === 'max' && s.kind !== 'output') throw no(s.fixed || 'NotSupportedError', `Failed to set the 'channelCountMode' property on 'AudioNode': The provided value '${v}' is not an allowed value for ChannelCountMode`); s.mode = v; $.soundSet(s.ctx[S].id, s.id, 'mode', v); }
    get channelInterpretation() { return this[S].plainly ? 'discrete' : 'speakers'; } set channelInterpretation(v) { const s = this[S]; if (v !== 'speakers' && v !== 'discrete') return; if (s.kind === 'split' && v === 'speakers') throw no('InvalidStateError', "Failed to set the 'channelInterpretation' property on 'AudioNode': ChannelSplitter: channelInterpretation cannot be changed from 'discrete'"); s.plainly = v === 'discrete'; $.soundSet(s.ctx[S].id, s.id, 'plainly', +s.plainly); }
    connect(to, output = 0, input = 0) {
      need(arguments, 1); const s = this[S], what = "Failed to execute 'connect' on 'AudioNode': "; output = long(output); input = long(input);
      const p = to instanceof AudioParam; if (!p && !(to instanceof AudioNode)) throw new TypeError(what + 'Overload resolution failed.');
      if (to[S].ctx !== s.ctx) throw no('InvalidAccessError', what + `cannot connect to an ${p ? 'AudioParam' : 'AudioNode'} belonging to a different audio context.`);
      if (output < 0 || output >= s.outs) throw no('IndexSizeError', what + `output index (${output}) exceeds number of outputs (${s.outs}).`);
      if (!p && (input < 0 || input >= to[S].ins)) throw no('IndexSizeError', what + `input index (${input}) exceeds number of inputs (${to[S].ins}).`);
      const t = to[S]; p ? $.soundLink(s.ctx[S].id, s.id, output, t.node, t.i, true) : $.soundLink(s.ctx[S].id, s.id, output, t.id, input, false);
      return p ? undefined : to;
    }
    disconnect(to = undefined, output, input) {
      const s = this[S], c = s.ctx[S].id, what = "Failed to execute 'disconnect' on 'AudioNode': ";
      if (!arguments.length) { $.soundUnlink(c, s.id, null, null, null, false); return; }
      if (typeof to === 'number') { to = long(to); if (to < 0 || to >= s.outs) throw no('IndexSizeError', what + `output index (${to}) is out of range.`); $.soundUnlink(c, s.id, to, null, null, false); return; }
      const p = to instanceof AudioParam; if (!p && !(to instanceof AudioNode)) throw new TypeError(what + 'Overload resolution failed.');
      output = output === undefined ? null : long(output); input = input === undefined ? null : long(input);
      if (output !== null && (output < 0 || output >= s.outs)) throw no('IndexSizeError', what + `The output provided (${output}) is outside the range [0, ${s.outs - 1}].`);
      if (!p && input !== null && (input < 0 || input >= to[S].ins)) throw no('IndexSizeError', what + `The input provided (${input}) is outside the range [0, ${to[S].ins - 1}].`);
      if (!$.soundUnlink(c, s.id, output, p ? to[S].node : to[S].id, p ? to[S].i : input, p)) throw no('InvalidAccessError', what + (p ? 'the given AudioParam is not connected.' : 'the given destination is not connected.'));
    }
  }
  const TINY = 1541.273681640625, HALF = 'half the rate', LOW = 'and below zero';
  // Kind for the engine, inputs, outputs, channels and how they are mixed,
  // what may not be changed, and the parameters in their order.
  const setUp = (node, ctx, o, [kind, ins, outs, params = [], more = {}], ...numbers) => {
    const name = node.constructor.name, c = ctx[S], id = $.soundNode(c.id, kind, ...numbers, ...[0, 0, 0].slice(numbers.length));
    hidden(node, S, { ctx, id, kind, ins, outs, count: 2, mode: 'max', plainly: false, ...more });
    for (const p of params) {
      const [n, v, low, high, rate, fixed] = p, half = ctx.sampleRate / 2, a = new AudioParam(S, ctx, id, params.indexOf(p), [`${name}.${n}`, v, low === LOW ? -half : low, high === HALF ? half : high, rate, fixed]);
      node[S][n] = a;
      if (o && o[n] !== undefined) a.value = float(o[n], `construct '${name}'`);
    }
    lost.register(node, [c.id, id]);
    if (o) { for (const k of ['channelCount', 'channelCountMode', 'channelInterpretation']) if (o[k] !== undefined) node[k] = o[k]; }
    return node;
  };
  const known = (a, c) => { const n = c.name; if (!a.length) throw new TypeError(`Failed to construct '${n}': 1 argument required, but only 0 present.`); if (!(a[0] instanceof BaseAudioContext)) throw new TypeError(`Failed to construct '${n}': parameter 1 is not of type 'BaseAudioContext'.`); return a[1] || {}; };
  const paramsOf = (c, ...names) => getters(c.prototype, Object.fromEntries(names.map(n => [n, function () { return this[S][n]; }])));
  const property = (c, k, check) => accessor(c.prototype, k, function () { return this[S][k]; }, function (v) { const s = this[S]; v = check.call(this, v); if (v === undefined) return; s[k] = v; $.soundSet(s.ctx[S].id, s.id, k, typeof v === 'boolean' ? +v : v); });
  const oneOf = (...all) => v => all.includes(v = String(v)) ? v : undefined;
  const take = (node, o, ...names) => { for (const n of names) if (o[n] !== undefined) node[n] = o[n]; };

  class AudioDestinationNode extends AudioNode { constructor(k = undefined, ctx, count) { super(k); hidden(this, S, { ctx, id: 0, kind: 'output', ins: 1, outs: 0, count, mode: 'explicit', plainly: false, most: ctx instanceof OfflineAudioContext ? count : 2, free: ctx instanceof OfflineAudioContext }); } get maxChannelCount() { return this[S].most; } }
  class AudioListener {
    constructor(k = undefined, ctx) { if (k !== S) illegal(); hidden(this, S, {}); ['positionX', 'positionY', 'positionZ', 'forwardX', 'forwardY', 'forwardZ', 'upX', 'upY', 'upZ'].forEach((n, i) => { this[S][n] = new AudioParam(S, ctx, 1, i, ['AudioListener.' + n, i === 5 ? -1 : +(i === 7)]); }); }
    setPosition(x, y, z) { need(arguments, 3); this.positionX.value = x; this.positionY.value = y; this.positionZ.value = z; }
    setOrientation(x, y, z, a, b, c) { need(arguments, 6); this.forwardX.value = x; this.forwardY.value = y; this.forwardZ.value = z; this.upX.value = a; this.upY.value = b; this.upZ.value = c; }
  }
  paramsOf(AudioListener, 'positionX', 'positionY', 'positionZ', 'forwardX', 'forwardY', 'forwardZ', 'upX', 'upY', 'upZ');

  class GainNode extends AudioNode { constructor(ctx) { const o = known(arguments, GainNode); super(S); setUp(this, ctx, o, ['gain', 1, 1, [['gain', 1]]]); } }
  paramsOf(GainNode, 'gain');
  class DelayNode extends AudioNode {
    constructor(ctx) {
      const o = known(arguments, DelayNode), to = "Failed to construct 'DelayNode': "; super(S); const most = o.maxDelayTime === undefined ? 1 : double(o.maxDelayTime, "construct 'DelayNode'");
      if (most <= 0 || most >= 180) throw no('NotSupportedError', to + `The max delay time provided (${most}) is outside the range (0, 180).`);
      setUp(this, ctx, o, ['delay', 1, 1, [['delayTime', 0, 0, most]]], 0, 0, most);
    }
  }
  paramsOf(DelayNode, 'delayTime');

  class AudioScheduledSourceNode extends AudioNode {
    start(when = 0) { begin(this, when, 0, null, "execute 'start' on 'AudioScheduledSourceNode'"); }
    stop(when = 0) {
      const s = this[S], to = "execute 'stop' on 'AudioScheduledSourceNode'"; when = double(when, to);
      if (!s.begun) throw no('InvalidStateError', `Failed to ${to}: cannot call stop without calling start first.`);
      if (when < 0) throw new RangeError(`Failed to ${to}: The stop time provided (${when}) is less than the minimum bound (0).`);
      $.soundGo(s.ctx[S].id, s.id, false, when);
    }
  }
  handlers(AudioScheduledSourceNode.prototype, 'ended');
  const begin = (node, when, offset, duration, to) => {
    const s = node[S], c = s.ctx[S]; when = double(when, to);
    if (when < 0) throw new RangeError(`Failed to ${to}: The start time provided (${when}) is less than the minimum bound (0).`);
    if (s.begun) throw no('InvalidStateError', `Failed to ${to}: cannot call start more than once.`);
    s.begun = true; if (s.clip) s.clip();
    // Whoever listens to its end has to be there then.
    c.busy.set(s.id, node); $.soundGo(c.id, s.id, true, when, offset, duration); c.wake();
  };
  const wave = o => o instanceof PeriodicWave;
  class OscillatorNode extends AudioScheduledSourceNode {
    constructor(ctx) { const o = known(arguments, OscillatorNode); super(S); setUp(this, ctx, o, ['oscillator', 0, 1, [['frequency', 440, LOW, HALF], ['detune', 0, -153600, 153600]], { type: 'sine' }]); if (wave(o.periodicWave)) this.setPeriodicWave(o.periodicWave); else if (o.type !== undefined) { if (o.type === 'custom') throw no('InvalidStateError', "Failed to construct 'OscillatorNode': A PeriodicWave must be specified if the type is set to \"custom\""); this.type = o.type; } }
    get type() { return this[S].type; } set type(v) { const s = this[S]; if (v === 'custom') throw no('InvalidStateError', "Failed to set the 'type' property on 'OscillatorNode': 'type' cannot be set directly to 'custom'.  Use setPeriodicWave() to create a custom Oscillator type."); if (!['sine', 'square', 'sawtooth', 'triangle'].includes(v)) return; s.type = v; $.soundSet(s.ctx[S].id, s.id, 'type', v); }
    setPeriodicWave(w) { need(arguments, 1); if (!wave(w)) throw new TypeError("Failed to execute 'setPeriodicWave' on 'OscillatorNode': parameter 1 is not of type 'PeriodicWave'."); const s = this[S]; s.type = 'custom'; $.soundData(s.ctx[S].id, s.id, 'wave', w[S].re, w[S].im, +w[S].normal); }
  }
  paramsOf(OscillatorNode, 'frequency', 'detune');
  class PeriodicWave {
    constructor(ctx) {
      const o = known(arguments, PeriodicWave), to = "Failed to construct 'PeriodicWave': "; let re = o.real && F32.from(o.real), im = o.imag && F32.from(o.imag);
      if (re && im && re.length !== im.length) throw no('IndexSizeError', to + `length of real array (${re.length}) and length of imaginary array (${im.length}) must match.`);
      const n = re ? re.length : im ? im.length : 2; if (n < 2) throw no('IndexSizeError', to + `length of the ${re ? 'real' : 'imaginary'} array (${n}) is less than the minimum bound (2).`);
      if (!re && !im) im = new F32([0, 1]); hidden(this, S, { re: re || new F32(n), im: im || new F32(n), normal: !o.disableNormalization });
    }
  }
  class ConstantSourceNode extends AudioScheduledSourceNode { constructor(ctx) { const o = known(arguments, ConstantSourceNode); super(S); setUp(this, ctx, o, ['constant', 0, 1, [['offset', 1]]]); } }
  paramsOf(ConstantSourceNode, 'offset');
  class AudioBufferSourceNode extends AudioScheduledSourceNode {
    constructor(ctx) { const o = known(arguments, AudioBufferSourceNode); super(S); setUp(this, ctx, o, ['clip', 0, 1, [['playbackRate', 1, undefined, undefined, 'k-rate', true], ['detune', 0, undefined, undefined, 'k-rate', true]], { buffer: null, loop: false, loopStart: 0, loopEnd: 0 }]); take(this, o, 'buffer', 'loop', 'loopStart', 'loopEnd'); }
    get buffer() { return this[S].buffer; } set buffer(b) {
      const s = this[S], to = "Failed to set the 'buffer' property on 'AudioBufferSourceNode': "; if (b !== null && !(b instanceof AudioBuffer)) throw new TypeError(to + "Failed to convert value to 'AudioBuffer'.");
      if (b && s.had) throw no('InvalidStateError', to + 'Cannot set buffer to non-null after it has been already been set to a non-null buffer'); s.had ||= !!b; s.buffer = b;
      // What it sounds like is what is in it when it begins.
      s.clip = () => { if (s.buffer) withClip(s.buffer, n => $.soundData(s.ctx[S].id, s.id, 'clip', n)); else $.soundData(s.ctx[S].id, s.id, 'clip', null); }; if (s.begun) s.clip();
    }
    start(when = 0, offset, duration) {
      const to = "execute 'start' on 'AudioBufferSourceNode'", at = offset === undefined ? 0 : double(offset, to), l = duration === undefined ? null : double(duration, to);
      for (const [n, v] of [['offset', at], ['duration', l]]) if (v < 0) throw new RangeError(`Failed to ${to}: The ${n} provided (${v}) is less than the minimum bound (0).`);
      begin(this, when, at, l, to);
    }
  }
  paramsOf(AudioBufferSourceNode, 'playbackRate', 'detune');
  for (const [k, n, f] of [['loop', 'looped', v => !!v], ['loopStart', 'loopStart', v => +v], ['loopEnd', 'loopEnd', v => +v]]) accessor(AudioBufferSourceNode.prototype, k, function () { return this[S][k]; }, function (v) { const s = this[S]; s[k] = f(v); $.soundSet(s.ctx[S].id, s.id, n, +s[k]); });

  const tones = (node, name, a) => {
    const to = `Failed to execute 'getFrequencyResponse' on '${name}': `; if (a.length < 3) throw new TypeError(to + `3 arguments required, but only ${a.length} present.`);
    if (a[0].length !== a[1].length || a[0].length !== a[2].length) throw no('InvalidAccessError', to + `The magResponse length must match frequencyHz length`);
    const [m, p] = $.soundRead(node[S].ctx[S].id, node[S].id, 'response', F32.from(a[0])); a[1].set(new F32(m)); a[2].set(new F32(p));
  };
  class BiquadFilterNode extends AudioNode { constructor(ctx) { const o = known(arguments, BiquadFilterNode); super(S); setUp(this, ctx, o, ['filter', 1, 1, [['frequency', 350, 0, HALF], ['detune', 0, -153600, 153600], ['Q', 1], ['gain', 0, undefined, TINY]], { type: 'lowpass' }]); take(this, o, 'type'); } getFrequencyResponse(f, m, p) { tones(this, 'BiquadFilterNode', arguments); } }
  paramsOf(BiquadFilterNode, 'frequency', 'detune', 'Q', 'gain'); property(BiquadFilterNode, 'type', oneOf('lowpass', 'highpass', 'bandpass', 'lowshelf', 'highshelf', 'peaking', 'notch', 'allpass'));
  class IIRFilterNode extends AudioNode {
    constructor(ctx, o) {
      need(arguments, 2); known(arguments, IIRFilterNode); super(S); const to = "Failed to construct 'IIRFilterNode': ", b = Array.from(o.feedforward, Number), a = Array.from(o.feedback, Number);
      for (const [n, l] of [['feedforward', b], ['feedback', a]]) if (!l.length || l.length > 20) throw no('NotSupportedError', to + `The number of ${n} coefficients provided (${l.length}) is outside the range [1, 20].`);
      if (!a[0]) throw no('InvalidStateError', to + 'First feedback coefficient cannot be zero.'); if (b.every(v => !v)) throw no('InvalidStateError', to + 'At least one feedforward coefficient must be non-zero.');
      setUp(this, ctx, o, ['iir', 1, 1]); $.soundData(ctx[S].id, this[S].id, 'iir', b.map(v => v / a[0]), a.map(v => v / a[0]));
    }
    getFrequencyResponse(f, m, p) { tones(this, 'IIRFilterNode', arguments); }
  }
  class WaveShaperNode extends AudioNode {
    constructor(ctx) { const o = known(arguments, WaveShaperNode); super(S); setUp(this, ctx, o, ['shaper', 1, 1, [], { curve: null, oversample: 'none' }]); take(this, o, 'curve', 'oversample'); }
    get curve() { return this[S].curve; } set curve(v) { const s = this[S]; if (v !== null) { v = F32.from(v); if (v.length < 2) throw no('InvalidAccessError', `Failed to set the 'curve' property on 'WaveShaperNode': The curve length provided (${v.length}) is less than the minimum bound (2).`); } s.curve = v; $.soundData(s.ctx[S].id, s.id, 'curve', v || new F32(0)); }
  }
  property(WaveShaperNode, 'oversample', oneOf('none', '2x', '4x'));
  class DynamicsCompressorNode extends AudioNode { constructor(ctx) { const o = known(arguments, DynamicsCompressorNode), k = ['k-rate', true]; super(S); setUp(this, ctx, o, ['compressor', 1, 1, [['threshold', -24, -100, 0, ...k], ['knee', 30, 0, 40, ...k], ['ratio', 12, 1, 20, ...k], ['attack', 0.003, 0, 1, ...k], ['release', 0.25, 0, 1, ...k]], { mode: 'clamped-max', most: 2 }]); } get reduction() { return $.soundRead(this[S].ctx[S].id, this[S].id, 'reduction') || 0; } }
  paramsOf(DynamicsCompressorNode, 'threshold', 'knee', 'ratio', 'attack', 'release');
  class ConvolverNode extends AudioNode {
    constructor(ctx) { const o = known(arguments, ConvolverNode); super(S); setUp(this, ctx, o, ['room', 1, 1, [], { mode: 'clamped-max', most: 2, buffer: null, normalize: !o.disableNormalization }]); take(this, o, 'buffer'); }
    get normalize() { return this[S].normalize; } set normalize(v) { this[S].normalize = !!v; }
    get buffer() { return this[S].buffer; } set buffer(b) {
      const s = this[S], to = "Failed to set the 'buffer' property on 'ConvolverNode': "; if (b !== null && !(b instanceof AudioBuffer)) throw new TypeError(to + "Failed to convert value to 'AudioBuffer'.");
      if (b && b.sampleRate !== s.ctx.sampleRate) throw no('NotSupportedError', to + `The buffer sample rate of ${b.sampleRate} does not match the context rate of ${s.ctx.sampleRate} Hz.`);
      if (b && ![1, 2, 4].includes(b.numberOfChannels)) throw no('NotSupportedError', to + 'The buffer must have 1, 2, or 4 channels, not ' + b.numberOfChannels + '.');
      s.buffer = b; if (b) withClip(b, n => $.soundData(s.ctx[S].id, s.id, 'room', n, s.normalize)); else $.soundData(s.ctx[S].id, s.id, 'room', null);
    }
  }
  class StereoPannerNode extends AudioNode { constructor(ctx) { const o = known(arguments, StereoPannerNode); super(S); setUp(this, ctx, o, ['side', 1, 1, [['pan', 0, -1, 1]], { mode: 'clamped-max', most: 2 }]); } }
  paramsOf(StereoPannerNode, 'pan');
  class PannerNode extends AudioNode {
    constructor(ctx) { const o = known(arguments, PannerNode); super(S); setUp(this, ctx, o, ['place', 1, 1, [['positionX', 0], ['positionY', 0], ['positionZ', 0], ['orientationX', 1], ['orientationY', 0], ['orientationZ', 0]], { mode: 'clamped-max', most: 2, panningModel: 'equalpower', distanceModel: 'inverse', refDistance: 1, maxDistance: 10000, rolloffFactor: 1, coneInnerAngle: 360, coneOuterAngle: 360, coneOuterGain: 0 }]); take(this, o, 'panningModel', 'distanceModel', 'refDistance', 'maxDistance', 'rolloffFactor', 'coneInnerAngle', 'coneOuterAngle', 'coneOuterGain'); }
    setPosition(x, y, z) { need(arguments, 3); this.positionX.value = x; this.positionY.value = y; this.positionZ.value = z; }
    setOrientation(x, y, z) { need(arguments, 3); this.orientationX.value = x; this.orientationY.value = y; this.orientationZ.value = z; }
  }
  paramsOf(PannerNode, 'positionX', 'positionY', 'positionZ', 'orientationX', 'orientationY', 'orientationZ');
  property(PannerNode, 'panningModel', oneOf('equalpower', 'HRTF')); property(PannerNode, 'distanceModel', oneOf('linear', 'inverse', 'exponential'));
  for (const [k, ok] of [['refDistance', v => v >= 0], ['maxDistance', v => v > 0], ['rolloffFactor', v => v >= 0]]) property(PannerNode, k, v => { v = double(v, `set the '${k}' property on 'PannerNode'`); if (!ok(v)) throw new RangeError(`Failed to set the '${k}' property on 'PannerNode': The ${k} provided (${v}) is ${k === 'maxDistance' ? 'less than or equal to' : 'less than'} the minimum bound (0).`); return v; });
  for (const k of ['coneInnerAngle', 'coneOuterAngle']) property(PannerNode, k, v => double(v, `set the '${k}' property on 'PannerNode'`));
  property(PannerNode, 'coneOuterGain', v => { v = double(v, "set the 'coneOuterGain' property on 'PannerNode'"); if (v < 0 || v > 1) throw no('InvalidStateError', `Failed to set the 'coneOuterGain' property on 'PannerNode': The value provided (${v}) is outside the range [0, 1].`); return v; });

  class AnalyserNode extends AudioNode {
    constructor(ctx) { const o = known(arguments, AnalyserNode); super(S); setUp(this, ctx, o, ['analyser', 1, 1, [], { fftSize: 2048, minDecibels: -100, maxDecibels: -30, smoothingTimeConstant: 0.8 }]); const { minDecibels: a = -100, maxDecibels: b = -30 } = o; if (a >= b) throw range('minDecibels', a, -Infinity, b); if (a >= -30) take(this, o, 'maxDecibels', 'minDecibels'); else take(this, o, 'minDecibels', 'maxDecibels'); take(this, o, 'fftSize', 'smoothingTimeConstant'); }
    get frequencyBinCount() { return this[S].fftSize / 2; }
    #read(what) { return new F32($.soundRead(this[S].ctx[S].id, this[S].id, what)[0]); }
    getFloatFrequencyData(a) { need(arguments, 1); const d = this.#read('tones'); a.set(d.subarray(0, a.length)); }
    getFloatTimeDomainData(a) { need(arguments, 1); const d = this.#read('shape'); a.set(d.subarray(0, a.length)); }
    getByteFrequencyData(a) { need(arguments, 1); const d = this.#read('tones'), { minDecibels: low, maxDecibels: high } = this[S], k = 255 / (high - low), n = Math.min(d.length, a.length); for (let i = 0; i < n; i++) { const v = k * (d[i] - low); a[i] = v > 0 ? v < 255 ? v : 255 : 0; } }
    getByteTimeDomainData(a) { need(arguments, 1); const d = this.#read('shape'), n = Math.min(d.length, a.length); for (let i = 0; i < n; i++) { const v = 128 * (1 + d[i]); a[i] = v > 0 ? v < 255 ? v : 255 : 0; } }
  }
  property(AnalyserNode, 'fftSize', v => { v = long(v); if (v < 32 || v > 32768 || v & v - 1) throw no('IndexSizeError', `Failed to set the 'fftSize' property on 'AnalyserNode': The value provided (${v}) is ${v < 32 || v > 32768 ? 'outside the range [32, 32768]' : 'not a power of two'}.`); return v; });
  property(AnalyserNode, 'minDecibels', function (v) { v = double(v, "set the 'minDecibels' property on 'AnalyserNode'"); if (v >= this[S].maxDecibels) throw no('IndexSizeError', `Failed to set the 'minDecibels' property on 'AnalyserNode': The minDecibels provided (${v}) is greater than or equal to the maximum bound (${this[S].maxDecibels}).`); return v; });
  property(AnalyserNode, 'maxDecibels', function (v) { v = double(v, "set the 'maxDecibels' property on 'AnalyserNode'"); if (v <= this[S].minDecibels) throw no('IndexSizeError', `Failed to set the 'maxDecibels' property on 'AnalyserNode': The maxDecibels provided (${v}) is less than or equal to the minimum bound (${this[S].minDecibels}).`); return v; });
  property(AnalyserNode, 'smoothingTimeConstant', v => { v = double(v, "set the 'smoothingTimeConstant' property on 'AnalyserNode'"); if (v < 0 || v > 1) throw no('IndexSizeError', `Failed to set the 'smoothingTimeConstant' property on 'AnalyserNode': The smoothing value provided (${v}) is outside the range [0, 1].`); return v; });
  const many = (o, k, name, usual) => { const n = o[k] === undefined ? usual : long(o[k]); if (n < 1 || n > 32) throw no('IndexSizeError', `Failed to construct '${name}': The number of ${k === 'numberOfInputs' ? 'inputs' : 'outputs'} provided (${n}) is outside the range [1, 32].`); return n; };
  class ChannelSplitterNode extends AudioNode { constructor(ctx) { const o = known(arguments, ChannelSplitterNode), n = many(o, 'numberOfOutputs', 'ChannelSplitterNode', 6); super(S); setUp(this, ctx, o, ['split', 1, n, [], { count: n, mode: 'explicit', plainly: true, fixed: 'InvalidStateError' }], n); } }
  class ChannelMergerNode extends AudioNode { constructor(ctx) { const o = known(arguments, ChannelMergerNode), n = many(o, 'numberOfInputs', 'ChannelMergerNode', 6); super(S); setUp(this, ctx, o, ['merge', n, 1, [], { count: 1, mode: 'explicit', fixed: 'InvalidStateError' }], n); } }
  class ScriptProcessorNode extends AudioNode { constructor(k = undefined, ctx, size, a, b) { super(k); setUp(this, ctx, null, ['script', 1, 1, [], { count: a, mode: 'explicit', fixed: 'NotSupportedError', size, given: b }], a, b, size); ctx[S].busy.set(this[S].id, this); } get bufferSize() { return this[S].size; } }
  handlers(ScriptProcessorNode.prototype, 'audioprocess');
  class AudioProcessingEvent extends Event { #o; constructor(t, o = {}) { super(t, o); this.#o = o; } get playbackTime() { return this.#o.playbackTime; } get inputBuffer() { return this.#o.inputBuffer; } get outputBuffer() { return this.#o.outputBuffer; } }
  class OfflineAudioCompletionEvent extends Event { #b; constructor(t, o) { need(arguments, 2); super(t, o); this.#b = o.renderedBuffer; } get renderedBuffer() { return this.#b; } }
  const HEARD = new WeakMap();
  class MediaStreamAudioDestinationNode extends AudioNode {
    constructor(ctx) { const o = known(arguments, MediaStreamAudioDestinationNode), to = "Failed to construct 'MediaStreamAudioDestinationNode': "; if (!(ctx instanceof AudioContext)) throw new TypeError(to + "parameter 1 is not of type 'AudioContext'."); super(S); setUp(this, ctx, o, ['sink', 1, 0, [], { count: 2, mode: 'explicit' }]); const s = this[S], c = ctx[S], M = streams('MediaStream'); s.stream = new M([streams('audible')($.soundCable(c.id, s.id), ctx.sampleRate, this)]); c.busy.set(s.id, this); }
    get stream() { return this[S].stream; }
  }
  class MediaStreamAudioSourceNode extends AudioNode {
    constructor(ctx, o) {
      need(arguments, 2); known(arguments, MediaStreamAudioSourceNode); const to = "Failed to construct 'MediaStreamAudioSourceNode': ", stream = o && o.mediaStream; if (!streams.used() || !(stream instanceof streams('MediaStream'))) throw new TypeError(to + "Failed to read the 'mediaStream' property from 'MediaStreamAudioSourceOptions': Failed to convert value to 'MediaStream'."); const t = stream.getAudioTracks()[0]; if (!t) throw no('InvalidStateError', to + 'MediaStream has no audio track');
      super(S); setUp(this, ctx, null, ['film', 0, 1, [], { given: stream }]); $.soundListen(t[S].from.cable, ctx[S].id, this[S].id); ctx[S].busy.set(this[S].id, this);
    }
    get mediaStream() { return this[S].given; }
  }
  class MediaElementAudioSourceNode extends AudioNode {
    constructor(ctx, o) {
      need(arguments, 2); known(arguments, MediaElementAudioSourceNode); const e = o.mediaElement, to = "Failed to construct 'MediaElementAudioSourceNode': "; if (!(e instanceof HTMLMediaElement)) throw new TypeError(to + "Failed to read the 'mediaElement' property from 'MediaElementAudioSourceOptions': Failed to convert value to 'HTMLMediaElement'.");
      if (HEARD.has(e)) throw no('InvalidStateError', "Failed to execute 'createMediaElementSource' on 'AudioContext': HTMLMediaElement already connected previously to a different MediaElementSourceNode."); super(S);
      setUp(this, ctx, null, ['film', 0, 1, [], { element: e }]); HEARD.set(e, this); $.soundFilm(ctx[S].id, this[S].id, e);
    }
    get mediaElement() { return this[S].element; }
  }

  class BaseAudioContext extends EventTarget {
    constructor(k = undefined, rate, channels, live) {
      super(); if (k !== S) illegal(); const [id, own] = $.soundNew(rate, channels, live);
      hidden(this, S, { id, rate: own, state: 'suspended', busy: new Map(), wake() {}, wished: [] }); SOUNDS.set(id, new WeakRef(this)); lost.register(this, [id, null]);
      this[S].output = new AudioDestinationNode(S, this, channels); this[S].listener = new AudioListener(S, this);
    }
    get destination() { return this[S].output; } get sampleRate() { return this[S].rate; } get currentTime() { return this[S].time ?? $.soundTime(this[S].id); } get listener() { return this[S].listener; } get state() { return this[S].state; } get renderQuantumSize() { return 128; }
    createBuffer(channels, length, sampleRate) { need(arguments, 3); return new AudioBuffer({ numberOfChannels: channels, length, sampleRate }); }
    createPeriodicWave(real, imag, o = {}) { need(arguments, 2); return new PeriodicWave(this, { ...o, real, imag }); }
    createDelay(maxDelayTime = 1) { return new DelayNode(this, { maxDelayTime }); }
    createIIRFilter(feedforward, feedback) { need(arguments, 2); return new IIRFilterNode(this, { feedforward, feedback }); }
    createChannelSplitter(numberOfOutputs = 6) { return new ChannelSplitterNode(this, { numberOfOutputs }); } createChannelMerger(numberOfInputs = 6) { return new ChannelMergerNode(this, { numberOfInputs }); }
    createScriptProcessor(size = 0, a = 2, b = 2) {
      const to = "Failed to execute 'createScriptProcessor' on 'BaseAudioContext': "; size = long(size); a = long(a); b = long(b);
      if (size && ![256, 512, 1024, 2048, 4096, 8192, 16384].includes(size)) throw no('IndexSizeError', to + `buffer size (${size}) must be 0 or a power of two between 256 and 16384.`);
      if (!a && !b) throw no('IndexSizeError', to + 'number of input channels and output channels cannot both be zero.'); if (a < 0 || b < 0 || a > 32 || b > 32) throw no('IndexSizeError', to + `number of channels is outside the range [0, 32].`);
      return new ScriptProcessorNode(S, this, size || 1024, a, b);
    }
    decodeAudioData(data, ok = undefined, bad) {
      const to = "Failed to execute 'decodeAudioData' on 'BaseAudioContext': "; if (!(data instanceof ArrayBuffer)) return Promise.reject(new TypeError(to + "parameter 1 is not of type 'ArrayBuffer'."));
      if (data.detached) return Promise.reject(no('DataCloneError', to + 'Cannot decode detached ArrayBuffer'));
      const s = this[S]; data = data.transfer();
      const p = new Promise((good, fail) => $.soundDecode(data, s.rate, (clip, count, length) => { if (!clip) { fail(no('EncodingError', 'Unable to decode audio data')); return; } good(new AudioBuffer(S, clip, s.rate, count, length)); }));
      const called = f => typeof f === 'function' && (v => { try { f(v); } catch (x) { report(x); } }); if (ok || bad) p.then(called(ok) || undefined, called(bad) || undefined); return p;
    }
  }
  handlers(BaseAudioContext.prototype, 'statechange');
  for (const [k, C] of Object.entries({ Analyser: AnalyserNode, BiquadFilter: BiquadFilterNode, BufferSource: AudioBufferSourceNode, ConstantSource: ConstantSourceNode, Convolver: ConvolverNode, DynamicsCompressor: DynamicsCompressorNode, Gain: GainNode, Oscillator: OscillatorNode, Panner: PannerNode, StereoPanner: StereoPannerNode, WaveShaper: WaveShaperNode })) hidden(BaseAudioContext.prototype, 'create' + k, { ['create' + k]() { return new C(this); } }['create' + k]);
  const turn = (ctx, state) => { const s = ctx[S]; if (s.state === state) return; s.state = state; say(ctx, 'statechange'); };
  // A page that nobody has touched must be quiet.
  const WAITING = new Set(); let watched = false;
  const listen = () => { if (watched) return; watched = true; for (const t of ['click', 'keydown', 'mousedown', 'pointerup']) window.addEventListener(t, () => { if (WAITING.size && $.active()) for (const c of [...WAITING]) c[S].wake(); }, true); };
  class AudioSinkInfo { constructor(k) { if (k !== S) illegal(); } get type() { return 'none'; } }
  class AudioContext extends BaseAudioContext {
    constructor(o = {}) {
      const rate = o && o.sampleRate; if (rate !== undefined && !(rate >= 3000 && rate <= 768000)) throw no('NotSupportedError', `Failed to construct 'AudioContext': The hardware sample rate provided (${rate}) is outside the range [3000, 768000].`);
      super(S, rate === undefined ? 0 : +rate, 2, true); const s = this[S]; s.wants = true;
      s.wake = () => { if (s.state === 'closed' || s.state === 'running' && s.on || !s.wants) return; if (!$.active()) { WAITING.add(this); listen(); return; } WAITING.delete(this); s.on = true; $.soundRun(s.id, true); $.task(() => { if (!s.on || s.state === 'closed') return; const l = s.wished.splice(0); for (const f of l) f(); turn(this, 'running'); }); };
      if ($.secure && o && o.sinkId !== undefined) this.setSinkId(o.sinkId).catch(() => say(this, 'error')); s.wake();
    }
    get baseLatency() { return 0.01; } get outputLatency() { return this[S].state === 'running' ? 0.09 : 0; } get sinkId() { return this[S].sink || ''; }
    setSinkId(sinkId) { return promised(() => { need(arguments, 1); const s = this[S], none = sinkId !== null && typeof sinkId === 'object', to = "Failed to execute 'setSinkId' on 'AudioContext': "; if (none && sinkId.type !== 'none') throw new TypeError(to + `Failed to read the 'type' property from 'AudioSinkOptions': The provided value '${sinkId.type}' is not a valid enum value of type AudioSinkType.`); if (s.state === 'closed') throw no('InvalidStateError', to + 'Cannot set sink on a closed AudioContext.'); if (none) { if (s.sink instanceof AudioSinkInfo) return; } else { sinkId = String(sinkId); if (sinkId === (s.sink || '')) return; } $.soundSpeaker(s.id, none ? 'none' : speakerOf(sinkId, `AudioContext.setSinkId(): failed: the device ${sinkId} is not found.`)); s.sink = none ? new AudioSinkInfo(S) : sinkId; $.task(() => say(this, 'sinkchange')); }); }
    getOutputTimestamp() { const t = this.currentTime; return { contextTime: Math.max(0, t - this.outputLatency), performanceTime: performance.now() }; }
    resume() { const s = this[S]; if (s.state === 'closed') return Promise.reject(no('InvalidStateError', "Failed to execute 'resume' on 'AudioContext': Cannot resume a closed AudioContext.")); s.wants = true; if (s.state === 'running') return Promise.resolve(); return new Promise(ok => { s.wished.push(ok); s.on = false; s.wake(); }); }
    suspend() { const s = this[S]; if (s.state === 'closed') return Promise.reject(no('InvalidStateError', "Failed to execute 'suspend' on 'AudioContext': Cannot suspend a closed AudioContext.")); s.wants = s.on = false; WAITING.delete(this); $.soundRun(s.id, false); return new Promise(ok => $.task(() => { ok(); if (!s.on) turn(this, 'suspended'); })); }
    close() { const s = this[S]; if (s.state === 'closed') return Promise.reject(no('InvalidStateError', "Failed to execute 'close' on 'AudioContext': Cannot close a closed AudioContext.")); s.time = this.currentTime; s.on = false; WAITING.delete(this); s.busy.clear(); $.soundLose(s.id, null); return new Promise(ok => $.task(() => { ok(); turn(this, 'closed'); })); }
    createMediaStreamDestination() { return new MediaStreamAudioDestinationNode(this); } createMediaStreamSource(mediaStream) { need(arguments, 1); return new MediaStreamAudioSourceNode(this, { mediaStream }); }
    createMediaElementSource(mediaElement) { need(arguments, 1); return new MediaElementAudioSourceNode(this, { mediaElement }); }
  }
  handlers(AudioContext.prototype, 'error sinkchange');
  class OfflineAudioContext extends BaseAudioContext {
    constructor(channels, length = undefined, rate) {
      const to = "Failed to construct 'OfflineAudioContext': "; if (channels !== null && typeof channels === 'object') ({ numberOfChannels: channels = 1, length, sampleRate: rate } = channels); else need(arguments, 3);
      channels = long(channels); length = long(length); rate = +rate;
      if (channels < 1 || channels > 32) throw no('NotSupportedError', to + `The number of channels provided (${channels}) is outside the range [1, 32].`); if (length < 1) throw no('NotSupportedError', to + `The number of frames provided (${length}) is less than the minimum bound (1).`);
      if (!(rate >= 3000 && rate <= 768000)) throw no('NotSupportedError', to + `The sample rate provided (${rate}) is outside the range [3000, 768000].`);
      super(S, rate, channels, false); Object.assign(this[S], { length, channels });
    }
    get length() { return this[S].length; }
    startRendering() {
      const s = this[S]; if (s.begun) return Promise.reject(no('InvalidStateError', "Failed to execute 'startRendering' on 'OfflineAudioContext': cannot call startRendering more than once")); s.begun = true; $.task(() => turn(this, 'running'));
      return new Promise(ok => $.soundRender(s.id, s.length, clip => { s.time = $.soundTime(s.id); const b = new AudioBuffer(S, clip, s.rate, s.channels, s.length); s.busy.clear(); turn(this, 'closed'); ok(b); $.task(() => dispatch(this, trust(new OfflineAudioCompletionEvent('complete', { renderedBuffer: b })), true)); }));
    }
    suspend() { return Promise.reject(no('InvalidStateError', "Failed to execute 'suspend' on 'OfflineAudioContext': cannot suspend this context")); }
    resume() { return Promise.reject(no('InvalidStateError', "Failed to execute 'resume' on 'OfflineAudioContext': cannot resume a context that has not started")); }
  }
  handlers(OfflineAudioContext.prototype, 'complete');

  // Scripts that make sound, in a thread of their own.
  const worklets = {};
  if ($.secure && !$.worker) {
    class Worklet { constructor(k = undefined, ctx) { if (k !== S) illegal(); hidden(this, S, { ctx, id: 0, known: new Map(), waits: new Map(), count: 0, nodes: new Map() }); }
      async addModule(url, o = undefined) {
        need(arguments, 1); const s = this[S], p = $.url(String(url), doc.baseURI); void o; if (!p) throw no('SyntaxError', "Failed to execute 'addModule' on 'Worklet': The URL is invalid."); if (!home(s)) throw no('AbortError', 'The worklet could not be started.');
        const n = ++s.count, over = promise(); s.waits.set(n, over); $.toWorker(s.id, packed({ add: p[0], n })); return over.promise;
      }
    }
    // Its thread, once somebody needs it.
    const home = s => {
      if (s.id) return s.id; s.id = $.newSoundWorker(s.ctx.sampleRate); if (!s.id) return 0; const t = new EventTarget(); WORKERS.set(s.id, t);
      t.addEventListener('message', ({ data: d }) => { if (d.name !== undefined) s.known.set(d.name, d.params); else if (d.broken) { const r = s.nodes.get(d.broken), e = r && r.deref(); if (e) { s.ctx[S].busy.delete(d.broken); dispatch(e, trust(new ErrorEvent('processorerror')), true); } } else { const w = s.waits.get(d.n); s.waits.delete(d.n); if (!w) return; if (!d.why) return void w.ok(); const [name, m] = d.why; w.no(/^(\w*Error)$/.test(name) && name !== 'AbortError' && typeof window[name] === 'function' ? new window[name](m) : no(name, m)); } }); return s.id;
    };
    class AudioWorklet extends Worklet {}
    class AudioParamMap { constructor(k = undefined, m) { if (k !== S) illegal(); hidden(this, S, m); } get size() { return this[S].size; } get(n) { need(arguments, 1); return this[S].get(String(n)); } has(n) { need(arguments, 1); return this[S].has(String(n)); } entries() { return this[S].entries(); } keys() { return this[S].keys(); } values() { return this[S].values(); } forEach(f, self = undefined) { need(arguments, 1); this[S].forEach((v, k) => f.call(self, v, k, this)); } }
    hidden(AudioParamMap.prototype, Symbol.iterator, AudioParamMap.prototype.entries);
    class AudioWorkletNode extends AudioNode {
      constructor(ctx, name, more = undefined) {
        need(arguments, 2); known([ctx], AudioWorkletNode); super(S); name = String(name); const to = "Failed to construct 'AudioWorkletNode': ", o = dictionary(more, 'options'), { numberOfInputs: a = 1, numberOfOutputs: b = 1, outputChannelCount: counts, parameterData = {}, processorOptions } = o, let_ = ctx[S].worklet && ctx[S].worklet[S];
        const listed = let_ && let_.known.get(name); if (!listed) throw no('InvalidStateError', to + `AudioWorkletNode cannot be created: The node name '${name}' is not defined in AudioWorkletGlobalScope.`); if (!a && !b) throw no('NotSupportedError', to + 'AudioWorkletNode cannot be created: Number of inputs and number of outputs cannot both be zero.');
        const each = counts === undefined ? [] : [...counts].map(long); if (counts !== undefined) { if (each.some(n => n < 1 || n > 32)) throw no('NotSupportedError', to + 'AudioWorkletNode cannot be created: Channel count must be between 1 and 32.'); if (each.length !== b) throw no('IndexSizeError', to + 'AudioWorkletNode cannot be created: Length of specified "outputChannelCount" does not match the given number of outputs.'); }
        setUp(this, ctx, o, ['worklet', a, b], a, b); const s = this[S], id = s.id, channel = new MessageChannel(), c = ctx[S]; s.port = channel.port1; s.map = new AudioParamMap(S, new Map(listed.map((p, i) => [p.name, new AudioParam(S, ctx, id, i, [`${name}.${p.name}`, p.value, p.min, p.max, p.rate])])));
        const usual = !counts && !(a === 1 && b === 1) ? Array(b).fill(1) : each; for (const k in parameterData) float(parameterData[k], "construct 'AudioWorkletNode'");
        // It hears of the node before the first sound comes.
        const own = { numberOfInputs: a, numberOfOutputs: b }; if (counts !== undefined) own.outputChannelCount = each; if (o.parameterData !== undefined) own.parameterData = { ...parameterData }; if (processorOptions !== undefined) own.processorOptions = processorOptions;
        $.toWorker(let_.id, packed({ make: name, node: id, own, port: channel.port2 }, [channel.port2])); $.soundData(c.id, id, 'worklet', F32.from(listed.flatMap(p => [p.name in parameterData ? parameterData[p.name] : p.value, p.min, p.max, +(p.rate === 'k-rate')])), usual, let_.id, ctx instanceof OfflineAudioContext ? undefined : 1);
        let_.nodes.set(id, new WeakRef(this)); c.busy.set(id, this); c.wake();
      }
      get port() { return this[S].port; } get parameters() { return this[S].map; }
    }
    handlers(AudioWorkletNode.prototype, 'processorerror');
    getters(BaseAudioContext.prototype, { audioWorklet() { return this[S].worklet || (this[S].worklet = new AudioWorklet(S, this)); } });
    Object.assign(worklets, { Worklet, AudioWorklet, AudioParamMap, AudioWorkletNode });
  }
  $.soundEvent = (id, n, time, sound) => {
    const r = SOUNDS.get(id), c = r && r.deref(); if (!c) { SOUNDS.delete(id); return; }
    const s = c[S], node = s.busy.get(n); if (!node) { if (sound) $.soundData(id, n, 'answer', []); return; }
    if (!sound) { s.busy.delete(n); say(node, 'ended'); return; }
    const x = node[S], buffer = l => { const b = new AudioBuffer({ numberOfChannels: Math.max(1, l.length), length: x.size, sampleRate: s.rate }); l.forEach((d, i) => b.getChannelData(i).set(new F32(d))); return b; };
    const out = buffer(Array.from({ length: x.given }, () => new ArrayBuffer(x.size * 4))), all = out[S].data;
    dispatch(node, trust(new AudioProcessingEvent('audioprocess', { playbackTime: time, inputBuffer: buffer(sound), outputBuffer: out })), true);
    $.soundData(id, n, 'answer', all.slice(0, x.given));
  };
  [AudioBuffer, AudioParam, AudioNode, AudioDestinationNode, AudioListener, GainNode, DelayNode, AudioScheduledSourceNode, OscillatorNode, PeriodicWave, ConstantSourceNode, AudioBufferSourceNode, BiquadFilterNode, IIRFilterNode, WaveShaperNode, DynamicsCompressorNode, ConvolverNode, StereoPannerNode, PannerNode, AnalyserNode, ChannelSplitterNode, ChannelMergerNode, ScriptProcessorNode, AudioProcessingEvent, OfflineAudioCompletionEvent, MediaElementAudioSourceNode, MediaStreamAudioDestinationNode, MediaStreamAudioSourceNode, BaseAudioContext, AudioContext, OfflineAudioContext, ...$.secure ? [AudioSinkInfo] : [], ...Object.values(worklets)].forEach(c => {
    const all = Object.getOwnPropertyDescriptors(c.prototype); delete all.constructor; for (const k in all) all[k].enumerable = true;
    Object.defineProperties(c.prototype, all); tagged(c); expose(c);
  });
  }, [[window, 'AudioBuffer AudioParam AudioNode AudioDestinationNode AudioListener GainNode DelayNode AudioScheduledSourceNode OscillatorNode PeriodicWave ConstantSourceNode AudioBufferSourceNode BiquadFilterNode IIRFilterNode WaveShaperNode DynamicsCompressorNode ConvolverNode StereoPannerNode PannerNode AnalyserNode ChannelSplitterNode ChannelMergerNode ScriptProcessorNode AudioProcessingEvent OfflineAudioCompletionEvent MediaElementAudioSourceNode MediaStreamAudioDestinationNode MediaStreamAudioSourceNode BaseAudioContext AudioContext OfflineAudioContext'.split(' ').concat($.secure ? ['AudioSinkInfo', 'Worklet', 'AudioWorklet', 'AudioParamMap', 'AudioWorkletNode'] : [])]]);
}

for (const c of [URLSearchParams, FormData, Headers]) hidden(c.prototype, Symbol.iterator, c.prototype.entries);
// Frameworks tell by these names what is a plain object, which they may wrap.
for (const k of 'AbortController AbortSignal Attr BroadcastChannel CDATASection CharacterData Crypto CustomElementRegistry DOMImplementation DOMParser DOMPoint DOMRectReadOnly DocumentType FileReader FontFace History IntersectionObserver IntersectionObserverEntry Location MathMLElement MediaQueryList MessageChannel MessagePort MutationObserver MutationRecord Node NodeIterator ProcessingInstruction ResizeObserver SVGGraphicsElement ShadowRoot Storage TextDecoder TextEncoder TreeWalker Worker XMLDocument XMLHttpRequest XMLHttpRequestEventTarget XMLHttpRequestUpload XMLSerializer'.split(' ')) if (window[k] && !Object.hasOwn(window[k].prototype, Symbol.toStringTag)) tagged(window[k], k);
// Their properties belong to the one object there is, not to the prototype.
const BRAND = $.shared('brand');
for (const o of [navigator, screen]) {
  hidden(o, BRAND, o === screen ? 'Screen' : 'Navigator'); const p = Object.getPrototypeOf(o), all = Object.getOwnPropertyDescriptors(p);
  for (const k in all) if (all[k].get) { const { get } = all[k], is = o[BRAND]; Object.defineProperty(p, k, { get: Object.getOwnPropertyDescriptor({ get [k]() { if (typeof this !== 'object' || !this || this[BRAND] !== is) throw new TypeError('Illegal invocation'); return get.call(this); } }, k).get }); }
}
if ($.worker) {
  // A worker has no document. What scripts may see of the rest is listed here.
  const keep = new Set('Notification WebTransport WebTransportBidirectionalStream WebTransportDatagramDuplexStream WebTransportDatagramsWritable WebTransportError WebTransportReceiveStream WebTransportSendGroup WebTransportSendStream RTCEncodedVideoFrame RTCEncodedAudioFrame RTCRtpScriptTransformer RTCTransformEvent ImageDecoder ImageTrack ImageTrackList VideoEncoder AudioEncoder FileSystemHandle FileSystemFileHandle FileSystemDirectoryHandle FileSystemWritableFileStream FileSystemSyncAccessHandle EncodedVideoChunk EncodedAudioChunk VideoColorSpace VideoFrame AudioData VideoDecoder AudioDecoder WebGLRenderingContext WebGLObject WebGLBuffer WebGLFramebuffer WebGLProgram WebGLRenderbuffer WebGLShader WebGLTexture WebGLUniformLocation WebGLActiveInfo WebGLShaderPrecisionFormat WebGLContextEvent TrustedHTML TrustedScript TrustedScriptURL TrustedTypePolicy TrustedTypePolicyFactory trustedTypes URLPattern Intl CryptoKey SubtleCrypto Cache CacheStorage caches ServiceWorker NavigationPreloadManager ServiceWorkerRegistration ServiceWorkerContainer AbortController AbortSignal Blob BroadcastChannel CanvasGradient CanvasPattern CloseEvent CompressionStream Crypto CSSNumericValue CustomEvent DOMException DOMMatrix DOMMatrixReadOnly DOMPoint DOMRect DOMRectReadOnly DecompressionStream ErrorEvent Event EventSource EventTarget File FileList FileReader FormData Headers ImageBitmap ImageData MessageChannel MessageEvent MessagePort OffscreenCanvas OffscreenCanvasRenderingContext2D Path2D Performance PerformanceEntry PerformanceObserver ProgressEvent PromiseRejectionEvent ByteLengthQueuingStrategy CountQueuingStrategy ReadableByteStreamController ReadableStream ReadableStreamBYOBReader ReadableStreamBYOBRequest ReadableStreamDefaultController ReadableStreamDefaultReader Request Response TextDecoder TextDecoderStream TextEncoder TextEncoderStream TextMetrics TransformStream TransformStreamDefaultController URL URLSearchParams WebSocket Worker WritableStream WritableStreamDefaultController WritableStreamDefaultWriter XMLHttpRequest XMLHttpRequestEventTarget XMLHttpRequestUpload atob btoa clearInterval clearTimeout console createImageBitmap crossOriginIsolated crypto fetch indexedDB isSecureContext navigator origin performance queueMicrotask reportError scheduler self setInterval setTimeout structuredClone'.split(' ').concat($.worker[3] || $.worker[4] ? [] : ['requestAnimationFrame', 'cancelAnimationFrame']));
  for (const k of Object.getOwnPropertyNames(window)) if (!$.before.has(k) && !keep.has(k) && !k.startsWith('IDB')) delete window[k];
  class WorkerGlobalScope extends EventTarget { constructor() { super(); illegal(); } }
  class DedicatedWorkerGlobalScope extends WorkerGlobalScope {}
  class WorkerLocation { toString() { return this.href; } }
  class WorkerNavigator {}
  handlers(WorkerGlobalScope.prototype, 'error languagechange offline online rejectionhandled unhandledrejection');
  handlers(DedicatedWorkerGlobalScope.prototype, 'message messageerror rtctransform');
  if (!$.worker[3]) Object.setPrototypeOf(window, DedicatedWorkerGlobalScope.prototype);
  Object.setPrototypeOf(Navigator.prototype, WorkerNavigator.prototype);
  const [address, name, module] = $.worker, place = $.url(address, 'about:blank') || [address, '', '', '', '', '', '', '', '', ''];
  const where = new WorkerLocation();
  ['href', 'origin', 'protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'hash'].forEach((k, i) => { if (!/name$|word$/.test(k) || k === 'hostname' || k === 'pathname') Object.defineProperty(where, k, { value: place[i], enumerable: true }); });
  if (address.startsWith('blob:')) Object.defineProperty(where, 'origin', { value: location.origin, enumerable: true });
  define('location', where); define('name', name);
  define('postMessage', (m, transfer = undefined) => $.toParent(packed(m, transfer), false));
  define('close', () => { $.leave(); });
  define('importScripts', (...all) => { if (module) throw new TypeError("Failed to execute 'importScripts' on 'WorkerGlobalScope': Module scripts don't support importScripts()."); for (const u of all.map(u => { const p = $.url(String(u), /^(blob|data):/.test(address) ? doc.baseURI : address); if (!p) throw new DOMException(`The URL '${u}' is invalid.`, 'SyntaxError'); return p[0]; })) $.importNow(u); });
  if ($.worker[3]) serveOthers(WorkerGlobalScope);
  if ($.worker[4]) { class SharedWorkerGlobalScope extends WorkerGlobalScope {} handlers(SharedWorkerGlobalScope.prototype, 'connect'); Object.setPrototypeOf(window, SharedWorkerGlobalScope.prototype); delete window.postMessage; tagged(SharedWorkerGlobalScope); expose(SharedWorkerGlobalScope); }
  [WorkerGlobalScope, ...$.worker[3] || $.worker[4] ? [] : [DedicatedWorkerGlobalScope], WorkerLocation, WorkerNavigator].forEach(c => { tagged(c); expose(c); });
  if ($.worker[5]) {
    // A thread for scripts that make sound knows little else.
    const rate = $.worker[5], KNOWN = new Map(), LISTED = new Map(), MADE = new Map(), no = (name, m) => new DOMException(`Failed to execute 'registerProcessor' on 'AudioWorkletGlobalScope': ${m}`, name), tell = m => $.toParent(packed(m), false); let frame = 0, making = null;
    const few = new Set('AudioWorkletGlobalScope AudioWorkletProcessor ByteLengthQueuingStrategy CountQueuingStrategy DOMException Event EventTarget MessageEvent MessagePort QuotaExceededError ReadableByteStreamController ReadableStream ReadableStreamBYOBReader ReadableStreamBYOBRequest ReadableStreamDefaultController ReadableStreamDefaultReader TransformStream TransformStreamDefaultController WebAssembly WorkletGlobalScope WritableStream WritableStreamDefaultController WritableStreamDefaultWriter console'.split(' '));
    for (const k of Object.getOwnPropertyNames(window)) if (!$.before.has(k) && !few.has(k)) delete window[k];
    class WorkletGlobalScope { constructor() { illegal(); } } class AudioWorkletGlobalScope extends WorkletGlobalScope {}
    class AudioWorkletProcessor { constructor() { if (!making) illegal(); hidden(this, S, making); making = null; } get port() { return this[S]; } }
    const wants = l => { const names = new Set(); return [...l || []].map(p => { if (!p || p.name === undefined) throw new TypeError("Failed to execute 'registerProcessor' on 'AudioWorkletGlobalScope': Failed to read the 'name' property from 'AudioParamDescriptor': Required member is undefined."); const { defaultValue: v = 0, minValue: min = -3.4028234663852886e38, maxValue: max = 3.4028234663852886e38, automationRate: rate = 'a-rate' } = p, name = String(p.name); if (names.has(name)) throw no('NotSupportedError', `Found a duplicate name '${name}' in parameterDescriptors() from the AudioWorkletProcessor definition.`); names.add(name); if (!(min <= v && v <= max)) throw no('InvalidStateError', `The default value of '${name}' is outside of its range.`); return { name, value: +v, min: +min, max: +max, rate }; }); };
    const own = { registerProcessor(name, C) {
      need(arguments, 2); name = String(name); if (typeof C !== 'function') throw new TypeError("Failed to execute 'registerProcessor' on 'AudioWorkletGlobalScope': parameter 2 is not of type 'Function'."); if (!name) throw no('NotSupportedError', 'The processor name cannot be empty.'); if (KNOWN.has(name)) throw no('NotSupportedError', `An AudioWorkletProcessor with name:"${name}" is already registered.`);
      if (!C.prototype || typeof C.prototype !== 'object') throw new TypeError("Failed to execute 'registerProcessor' on 'AudioWorkletGlobalScope': The \"prototype\" of the class is not an object."); const params = wants(C.parameterDescriptors); KNOWN.set(name, C); LISTED.set(name, params.map(p => p.name)); tell({ name, params });
    } };
    define('registerProcessor', own.registerProcessor); getters(window, { currentFrame: () => frame, currentTime: () => frame / rate, sampleRate: () => rate, renderQuantumSize: () => 128 });
    Object.setPrototypeOf(window, AudioWorkletGlobalScope.prototype); [WorkletGlobalScope, AudioWorkletGlobalScope, AudioWorkletProcessor].forEach(c => { tagged(c); expose(c); });
    $.free(); const load = (0, eval)('u => import(u)'), before = $.received;
    $.received = (kind, id, b) => {
      if (kind !== 'me') return before(kind, id, b); const [d] = unpacked(b); if (d.add) { load(d.add).then(() => tell({ n: d.n }), x => { const [, m] = /SyntaxError: (.*)/.exec(x && x.message) || []; tell({ n: d.n, why: m ? ['SyntaxError', m] : /^Failed to fetch/.test(x && x.message) ? ['AbortError', "Unable to load a worklet's module."] : [x && x.name || 'Error', String(x && x.message || x)] }); }); return; }
      making = d.port; try { MADE.set(d.node, { p: new (KNOWN.get(d.make))(d.own), names: LISTED.get(d.make) }); } catch (x) { report(x); tell({ broken: d.node }); } making = null;
    };
    $.quantum = (node, now, inputs, sound, sizes, values, outputs) => {
      frame = now; const m = MADE.get(node); if (!m) return []; let at = 0; const cut = (b, n) => { const f = new Float32Array(b, at, n); at += 4 * n; return f; }, frozen = l => Object.freeze(l);
      const ins = frozen(inputs.map(n => frozen(Array.from({ length: n }, () => cut(sound, 128))))); at = 0; const { p, names } = m, params = {}; sizes.forEach((n, i) => { params[names[i]] = cut(values, n); }); at = 0;
      const all = new ArrayBuffer(512 * outputs.reduce((a, b) => a + b, 0)), outs = frozen(outputs.map(n => frozen(Array.from({ length: n }, () => cut(all, 128)))));
      try { const goes = p.process(ins, outs, params); return [new Float32Array(all), !!goes]; } catch (x) { MADE.delete(node); report(x); tell({ broken: node }); return []; }
    };
  }
  const begin = () => { const all = early; early = null; for (const b of all) $.received($.worker[4] ? 'connect' : 'me', 0, b); };
  $.importScript = u => { $.free(); const f = (0, eval)('u => import(u)'); f(u).then(() => { $.moduleBegan(false); begin(); }, x => { $.moduleBegan(true); report(x); begin(); }); };
  $.begun = begin;
}
})
