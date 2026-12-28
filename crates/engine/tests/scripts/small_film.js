const say = (k, v) => console.log(`${k} = ${v}`);
const tried = async f => { try { return await f(); } catch (e) { return `${e.name}: ${e.message}`; } };
(async () => {
  const v = document.createElement('video');
  document.body.append(v);
  say('van', [document.pictureInPictureElement, 'pictureInPictureEnabled' in document, typeof document.exitPictureInPicture, v.onenterpictureinpicture, v.onleavepictureinpicture]);
  say('ures', await tried(() => v.requestPictureInPicture()));
  say('ki', await tried(() => document.exitPictureInPicture()));
  say('tiltva', [v.disablePictureInPicture, (v.disablePictureInPicture = true, v.outerHTML), (v.disablePictureInPicture = false, v.outerHTML)]);
  say('szabaly', [v.matches(':picture-in-picture'), document.querySelectorAll('video:picture-in-picture').length, CSS.supports('selector(:picture-in-picture)')]);
  say('ablak', await tried(() => new PictureInPictureWindow()));
  say('esemeny', await tried(() => new PictureInPictureEvent('x')));
  say('esemeny2', await tried(() => new PictureInPictureEvent('x', { pictureInPictureWindow: {} })));
  say('elodok', [Object.getPrototypeOf(PictureInPictureEvent) === Event, Object.getPrototypeOf(PictureInPictureWindow) === EventTarget, Object.keys(PictureInPictureWindow.prototype)]);
  const root = document.createElement('div').attachShadow({ mode: 'open' });
  say('arnyek', root.pictureInPictureElement);
  say('vege', 1);
})();
