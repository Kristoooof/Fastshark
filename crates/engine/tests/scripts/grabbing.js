// What can be known about cameras and microphones without having one.
{
const md = navigator.mediaDevices, fails = async f => { try { await f(); return 'fine'; } catch (e) { return [e.name, e instanceof TypeError]; } };
check('nothing wanted', async () => { const l = []; for (const o of [undefined, {}, { audio: false, video: false }, 5]) l.push(await fails(() => md.getUserMedia(o))); return l; });
check('screen without a picture', () => fails(() => md.getDisplayMedia({ video: false })));
check('exact wishes for a screen', () => fails(() => md.getDisplayMedia({ video: { width: { exact: 5 } } })));
check('known wishes', () => ['width', 'height', 'frameRate', 'deviceId', 'echoCancellation', 'noiseSuppression', 'autoGainControl', 'facingMode', 'nonsense'].map(k => md.getSupportedConstraints()[k]));
check('devices', async () => (await md.enumerateDevices()).every(d => d instanceof MediaDeviceInfo && d.label === '' && d.deviceId === ''));
check('named', () => [md, MediaDeviceInfo.prototype, InputDeviceInfo.prototype].map(o => Object.prototype.toString.call(o)));
check('not to be made', () => [MediaDevices, MediaDeviceInfo, InputDeviceInfo].map(C => { try { return typeof new C(); } catch (e) { return e.message; } }));
check('old way', () => [navigator.getUserMedia.length, navigator.webkitGetUserMedia.name, (() => { try { navigator.getUserMedia({}); } catch (e) { return e.name; } })()]);
}
