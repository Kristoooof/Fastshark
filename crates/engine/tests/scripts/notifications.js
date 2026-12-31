// Nobody has allowed any here.
const says = async f => { try { const v = await f(); return v === undefined ? 'undefined' : v; } catch (e) { return e.name + ': ' + e.message; } };
check('making one', async () => { const n = new Notification('a', { body: 'b', tag: 't', data: { x: [1] }, silent: true, dir: 'rtl', lang: 'hu', requireInteraction: 1, icon: '/i.png' }), e = await new Promise(o => { n.onerror = o; }); return [e.type, n.title, n.body, n.tag, n.data, n.silent, n.dir, n.lang, n.requireInteraction, n.icon.endsWith('/i.png'), n.badge, String(n)]; });
check('usual values', () => { const n = new Notification('a'); return [n.body, n.tag, n.data, n.silent, n.dir, n.lang, n.requireInteraction, n.icon, n.onclick, Notification.length, Notification.maxActions]; });
check('mistakes', async () => [await says(() => new Notification()), await says(() => new Notification('a', { dir: 'x' }) && 1).then(t => t.split(':')[0]), await says(() => new Notification('a', { data: () => 1 }) && 1).then(t => t.split(':')[0])]);
check('closing', () => { const n = new Notification('a'); return [String(n.close()), String(n.close())]; });
check('members', () => ['title', 'body', 'icon', 'tag', 'data', 'dir', 'lang', 'silent', 'requireInteraction', 'close', 'onclick', 'onshow', 'onerror', 'onclose'].every(k => k in Notification.prototype));
