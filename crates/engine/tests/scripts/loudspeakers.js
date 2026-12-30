// Which loudspeaker plays something, without having any.
{
const fails = async f => { try { return [await f()]; } catch (e) { return [e.name, e.message]; } };
const a = new Audio(), v = document.createElement('video');
check('the usual one', () => [a.sinkId, v.sinkId, HTMLMediaElement.prototype.setSinkId.length]);
check('the same again', () => fails(() => a.setSinkId('')));
check('unknown', async () => [await fails(() => a.setSinkId('nonsense')), await fails(() => v.setSinkId('0123')), a.sinkId]);
check('nothing given', async () => (await fails(() => a.setSinkId()))[0]);
const c = new AudioContext();
check('context', () => [c.sinkId, AudioContext.prototype.setSinkId.length, 'onsinkchange' in c]);
check('context unknown', async () => [(await fails(() => c.setSinkId('nonsense')))[0], c.sinkId]);
check('context to nowhere', async () => {
  const l = []; c.onsinkchange = e => l.push(e.type, e.target === c, e.bubbles);
  const r = c.setSinkId({ type: 'none' }); l.push(await r); await new Promise(ok => setTimeout(ok, 50));
  return [...l, c.sinkId instanceof AudioSinkInfo, c.sinkId.type, String(c.sinkId)];
});
check('wrong kind', async () => (await fails(() => c.setSinkId({ type: 'loud' })))[0]);
check('from the start', async () => { const c = new AudioContext({ sinkId: { type: 'none' } }); await new Promise(ok => setTimeout(ok, 100)); return c.sinkId.type; });
check('closed', async () => { const c = new AudioContext(); await c.close(); return (await fails(() => c.setSinkId({ type: 'none' })))[0]; });
check('info is not made', () => { try { new AudioSinkInfo(); } catch (e) { return e.name; } });
}
