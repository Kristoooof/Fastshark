const host = html => { const d = document.createElement('div'); d.setHTMLUnsafe(html); document.body.append(d); return d.firstElementChild; };
check('attach', () => { const d = document.createElement('div'), r = d.attachShadow({ mode: 'open' }); r.innerHTML = '<p>x</p>'; const c = document.createElement('div'); c.attachShadow({ mode: 'closed' }); const out = [d.shadowRoot === r, r.host === d, r.mode, c.shadowRoot, d.childNodes.length, r.querySelector('p').getRootNode() === r, r.querySelector('p').getRootNode({ composed: true }) === d]; for (const t of ['input', 'x-a']) try { document.createElement(t).attachShadow({ mode: 'open' }); out.push('ok'); } catch (e) { out.push(e.name); } try { d.attachShadow({ mode: 'open' }); } catch (e) { out.push(e.name); } return out; });
check('declarative', () => { const h = host('<div><template shadowrootmode=open><slot name=a>alap</slot><slot></slot></template><b slot=a>1</b><i>2</i>t</div>'); const [a, b] = h.shadowRoot.querySelectorAll('slot'); return [h.querySelector('template'), a.assignedElements().map(e => e.tagName), b.assignedNodes().map(n => n.nodeName), h.children[0].assignedSlot === a]; });
check('slotchange', async () => { const h = host('<div><template shadowrootmode=open><slot></slot></template></div>'), s = h.shadowRoot.firstChild, out = []; s.addEventListener('slotchange', () => out.push(s.assignedNodes().length)); h.append('a'); h.append('b'); await new Promise(r => setTimeout(r)); h.textContent = ''; await new Promise(r => setTimeout(r)); return [out, s.assignedNodes({ flatten: true }).length]; });
check('events', () => { const h = host('<div><template shadowrootmode=open><p><button>x</button></p></template></div>'), b = h.shadowRoot.querySelector('button'), out = []; const note = (w, t) => t.addEventListener('ev', e => out.push(w + ':' + (e.target === h ? 'host' : e.target.tagName) + e.composedPath().length + e.eventPhase)); note('button', b); note('root', h.shadowRoot); note('host', h); note('body', document.body); b.dispatchEvent(new Event('ev', { bubbles: true, composed: true })); b.dispatchEvent(new Event('ev', { bubbles: true })); return out; });
check('styles', () => { const h = host('<div class=o><template shadowrootmode=open><style>:host{display:block;color:rgb(1,2,3)}:host(.o){width:100px}p{color:red}::slotted(b){color:lime}.x{height:5px}</style><p part=q>a</p><slot></slot></template><b>s</b></div>'); const st = document.createElement('style'); st.textContent = '.o::part(q){margin-left:7px} p{border:9px solid} .o{color:blue}'; document.head.append(st); const p = h.shadowRoot.querySelector('p'), c = getComputedStyle; const r = [c(h).color, c(h).width, c(p).color, c(p).marginLeft, c(p).borderTopWidth, c(h.querySelector('b')).color]; st.remove(); return r; });
check('adopted', () => { const h = host('<div><template shadowrootmode=open><p>a</p></template></div>'), s = new CSSStyleSheet(); s.replaceSync('p{font-size:30px}'); h.shadowRoot.adoptedStyleSheets = [s]; const p = h.shadowRoot.querySelector('p'), a = getComputedStyle(p).fontSize; s.insertRule('p{font-size:31px}', 1); return [a, getComputedStyle(p).fontSize, h.shadowRoot.adoptedStyleSheets.length]; });
check('elements', () => { const out = []; class A extends HTMLElement { static observedAttributes = ['k']; constructor() { super(); out.push('new'); } connectedCallback() { out.push('in ' + this.isConnected); } disconnectedCallback() { out.push('out'); } attributeChangedCallback(...a) { out.push(a.slice(0, 3).join()); } } const e = document.createElement('test-a'); e.setAttribute('k', 1); const before = e instanceof A; document.body.append(e); customElements.define('test-a', A); e.setAttribute('k', 2); e.setAttribute('z', 2); e.remove(); const f = new A(); f.innerHTML = '<test-a k=3></test-a>'; return [before, e instanceof A, e.matches(':defined'), out, customElements.get('test-a') === A]; });
check('document.all', () => [typeof document.all, document.all == null, document.all === undefined, !document.all]);
check('template document', () => { const t = document.createElement('template'); t.innerHTML = '<img><x-y></x-y>'; return [t.content.ownerDocument === document, t.content.firstChild.isConnected, document.importNode(t.content, true).childNodes.length]; });
check('hit order', () => { const d = document.createElement('div'); d.style.cssText = 'position:fixed;left:0;top:0;width:50px;height:50px'; d.innerHTML = '<i style="position:absolute;inset:0;z-index:1"></i><u style="position:absolute;inset:0"></u><s style="position:absolute;inset:0;z-index:2;pointer-events:none"></s>'; document.body.append(d); const r = document.elementFromPoint(10, 10).tagName; d.remove(); return r; });
check('clicks through', () => {
  const out = [], h = host('<form id=f1><div><template shadowrootmode=open><button type=button id=in><slot></slot></button></template><i>a</i></div><a href="#x"><div id=w><template shadowrootmode=open><b><u>k</u></b></template></div></a><button id=go><div id=v><template shadowrootmode=open><em>e</em></template></div></button></form>');
  h.addEventListener('submit', e => { out.push('submit ' + e.submitter.id); e.preventDefault(); });
  h.querySelector('a').addEventListener('click', e => out.push('a ' + e.target.id));
  h.querySelector('#w').shadowRoot.querySelector('u').click(); out.push(location.hash); history.replaceState(null, '', location.pathname);
  h.querySelector('#v').shadowRoot.querySelector('em').click();
  h.querySelector('div').shadowRoot.querySelector('button').addEventListener('click', e => out.push('in ' + e.target.tagName)); h.querySelector('i').click();
  h.querySelector('#v').shadowRoot.querySelector('em').dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
  return out;
});
check('popover buttons', async () => {
  const out = [], h = host('<div><button popovertarget=pa1><b><template shadowrootmode=open></template></b><span id=sp><template shadowrootmode=open><i>x</i></template></span></button><p popover id=pa1>p</p><button id=other></button></div>'), p = h.querySelector('p'), b = h.querySelector('button');
  p.addEventListener('beforetoggle', e => out.push(e.oldState + e.newState)); p.onbeforetoggle = () => out.push('on');
  h.querySelector('#sp').shadowRoot.querySelector('i').click(); out.push(p.matches(':popover-open'));
  b.popoverTargetAction = 'show'; b.click(); out.push(p.matches(':popover-open'), b.popoverTargetElement === p, b.getAttribute('popovertargetaction')); b.popoverTargetAction = 'xx'; out.push(b.popoverTargetAction); p.hidePopover();
  const o = h.querySelector('#other'); o.popoverTargetElement = p; out.push(o.getAttribute('popovertarget'), o.popoverTargetElement === p); o.click(); out.push(p.matches(':popover-open')); p.hidePopover(); o.popoverTargetElement = null; out.push(o.hasAttribute('popovertarget'));
  return out;
});
check('commands', async () => {
  const out = [], h = host('<div><button commandfor=dl command=show-modal>o</button><button commandfor=dl command=close value=v>c</button><button commandfor=dl command=request-close>r</button><button commandfor=pq command=toggle-popover></button><button commandfor=pq command=--own></button><button commandfor=pq command=wrong></button><dialog id=dl><input></dialog><p popover id=pq></p></div>');
  const [a, b, r, t, own, wrong] = h.querySelectorAll('button'), d = h.querySelector('dialog'), p = h.querySelector('p');
  for (const e of [d, p]) e.addEventListener('command', e => out.push(e.command + (e.source && e.source.command) + e.bubbles + e.cancelable));
  d.addEventListener('cancel', () => out.push('cancel')); d.addEventListener('close', () => out.push('close ' + d.returnValue)); d.addEventListener('beforetoggle', e => out.push(e.newState));
  a.click(); out.push(d.open, d.matches(':modal')); b.click(); out.push(d.open); await new Promise(r => setTimeout(r, 20));
  a.click(); r.click(); out.push(d.open); await new Promise(r => setTimeout(r, 20));
  t.click(); out.push(p.matches(':popover-open')); t.click(); out.push(p.matches(':popover-open')); own.click(); wrong.click(); out.push(wrong.command, a.commandForElement === d);
  return out;
});
check('dialogs', () => {
  const out = [], d = document.createElement('dialog'), tried = f => { try { f(); out.push('ok'); } catch (e) { out.push(e.name); } };
  tried(() => d.showModal()); document.body.append(d); tried(() => d.showModal()); tried(() => d.showModal()); tried(() => d.show()); d.close(); tried(() => d.show()); tried(() => d.showModal()); out.push(d.closedBy); d.closedBy = 'any'; out.push(d.getAttribute('closedby'), d.closedBy); d.requestClose('q'); out.push(d.open, d.returnValue); d.remove(); return out;
});
check('reactions', () => {
  const out = [], note = (e, w) => out.push(w + ' ' + e.id + ' ' + e.isConnected + ' ' + (e.parentNode ? e.parentNode.id || e.parentNode.nodeName : '-'));
  class In extends HTMLElement { connectedCallback() { note(this, 'in'); } disconnectedCallback() { note(this, 'out'); } }
  customElements.define('re-in', In);
  customElements.define('re-out', class extends HTMLElement { connectedCallback() { note(this, 'in'); if (this.done) return; this.done = true; const d = document.createElement('div'); d.id = 'made'; for (const c of [...this.children]) d.append(c); this.append(d); } disconnectedCallback() { note(this, 'out'); } });
  In.prototype.connectedCallback = () => out.push('too late');
  const h = document.createElement('div'); h.innerHTML = '<re-out id=a><re-in id=b></re-in><re-in id=c></re-in></re-out>'; out.push('before'); document.body.append(h);
  out.push('move'); const m = h.querySelector('#made'); h.append(m); out.push('one'); m.append(m.firstChild); out.push('gone'); h.remove();
  out.push('fragment'); const f = document.createDocumentFragment(); f.append(m); document.body.append(f); m.remove();
  return out;
});
