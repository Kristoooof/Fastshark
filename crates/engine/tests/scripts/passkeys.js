// What passkeys do before any device is asked.
{
const c = navigator.credentials, b = (...l) => new Uint8Array(l), fails = async f => { try { return await Promise.race([f().then(() => 'fine'), new Promise(r => setTimeout(r, 400, 'waits'))]); } catch (e) { return [e.name, e.message]; } };
const made = (o = {}) => ({ publicKey: { rp: { name: 'r' }, user: { id: b(1), name: 'n', displayName: 'd' }, challenge: b(1, 2), pubKeyCredParams: [{ type: 'public-key', alg: -7 }], ...o } });
const named = async o => { const l = {}; for (const k in o) l[k] = await fails(o[k]); return JSON.stringify(l, null, 1); };
check('named', () => [c, PublicKeyCredential.prototype, Credential.prototype, AuthenticatorResponse.prototype, AuthenticatorAttestationResponse.prototype, AuthenticatorAssertionResponse.prototype].map(o => Object.prototype.toString.call(o)));
check('parents', () => [Object.getPrototypeOf(PublicKeyCredential) === Credential, Object.getPrototypeOf(AuthenticatorAttestationResponse) === AuthenticatorResponse, Object.getPrototypeOf(AuthenticatorAssertionResponse) === AuthenticatorResponse, c instanceof CredentialsContainer]);
check('not to be made', () => [Credential, PublicKeyCredential, AuthenticatorResponse, AuthenticatorAttestationResponse, AuthenticatorAssertionResponse, CredentialsContainer].map(C => { try { return typeof new C(); } catch (e) { return e.message; } }));
check('members', () => [Credential, PublicKeyCredential, AuthenticatorResponse, AuthenticatorAttestationResponse, AuthenticatorAssertionResponse, CredentialsContainer].map(C => Object.getOwnPropertyNames(C.prototype).sort().join()));
check('own', () => ['getClientCapabilities', 'isConditionalMediationAvailable', 'isUserVerifyingPlatformAuthenticatorAvailable', 'parseCreationOptionsFromJSON', 'parseRequestOptionsFromJSON'].map(k => typeof PublicKeyCredential[k] + PublicKeyCredential[k].length));
check('lengths', () => ['get', 'create', 'store', 'preventSilentAccess'].map(k => c[k].length));
check('nothing asked', () => named({ create: () => c.create(), empty: () => c.create({}), get: () => c.get(), none: () => c.get({}), five: () => c.get(5), key: () => c.get({ publicKey: 5 }) }));
check('nothing found', async () => [await c.create().catch(e => e.name), await c.get().catch(e => e.name)]);
check('store', () => named({ none: () => c.store(), five: () => c.store(5), any: () => c.store({}) }));
check('what is missing', () => named({
  all: () => c.create({ publicKey: {} }), rp: () => c.create(made({ rp: undefined })), rpName: () => c.create(made({ rp: {} })), user: () => c.create(made({ user: undefined })),
  userId: () => c.create(made({ user: { name: 'n', displayName: 'd' } })), userName: () => c.create(made({ user: { id: b(1), displayName: 'd' } })), shown: () => c.create(made({ user: { id: b(1), name: 'n' } })),
  challenge: () => c.create(made({ challenge: undefined })), params: () => c.create(made({ pubKeyCredParams: undefined })), noList: () => c.create(made({ pubKeyCredParams: 5 })), alg: () => c.create(made({ pubKeyCredParams: [{ type: 'public-key' }] })), type: () => c.create(made({ pubKeyCredParams: [{ alg: -7 }] })),
  get: () => c.get({ publicKey: {} }), allow: () => c.get({ publicKey: { challenge: b(1), allowCredentials: [{}] } }), allowType: () => c.get({ publicKey: { challenge: b(1), allowCredentials: [{ id: b(1) }] } }),
}));
check('what is wrong', () => named({
  text: () => c.create(made({ challenge: 'abc' })), longId: () => c.create(made({ user: { id: new Uint8Array(65), name: 'n', displayName: 'd' } })),
  foreign: () => c.create(made({ rp: { name: 'r', id: 'example.com' } })), foreignGet: () => c.get({ publicKey: { challenge: b(1), rpId: 'example.com' } }), longer: () => c.create(made({ rp: { name: 'r', id: 'a.localhost' } })),
  otherType: () => c.create(made({ pubKeyCredParams: [{ type: 'other', alg: -7 }] })), mediation: () => c.get({ mediation: 'other', publicKey: { challenge: b(1) } }), both: () => c.create({ ...made(), password: { id: 'a', password: 'b' } }),
  signal: () => c.create({ ...made(), signal: 5 }),
}));
check('stopped before', () => { const a = new AbortController, r = new AbortController; a.abort(); r.abort(new RangeError('own')); return named({ create: () => c.create({ ...made(), signal: a.signal }), get: () => c.get({ publicKey: { challenge: b(1) }, signal: a.signal }), own: () => c.get({ publicKey: { challenge: b(1) }, signal: r.signal }) }); });
const plain = o => JSON.stringify(o, (k, v) => v instanceof ArrayBuffer ? 'buffer:' + [...new Uint8Array(v)] : ArrayBuffer.isView(v) ? 'view:' + [...v] : v);
check('from text', () => plain(PublicKeyCredential.parseCreationOptionsFromJSON({ rp: { name: 'r', id: 'localhost' }, user: { id: 'AQI', name: 'n', displayName: 'd' }, challenge: 'AQID_-8', pubKeyCredParams: [{ type: 'public-key', alg: -7 }], excludeCredentials: [{ id: 'BAU', type: 'public-key', transports: ['usb', 'new'] }], timeout: 5, attestation: 'none', authenticatorSelection: { residentKey: 'required', userVerification: 'preferred' }, hints: ['client-device'], extensions: { credProps: true }, more: 1 })));
check('from text to ask', () => plain(PublicKeyCredential.parseRequestOptionsFromJSON({ challenge: 'AQID', rpId: 'localhost', allowCredentials: [{ id: 'BAU', type: 'public-key' }], userVerification: 'required' })));
check('little text', () => plain(PublicKeyCredential.parseRequestOptionsFromJSON({ challenge: 'AQID' })));
check('bad text', () => named({ none: async () => PublicKeyCredential.parseCreationOptionsFromJSON(), empty: async () => PublicKeyCredential.parseCreationOptionsFromJSON({}), base: async () => PublicKeyCredential.parseRequestOptionsFromJSON({ challenge: 'a+/=' }), id: async () => PublicKeyCredential.parseRequestOptionsFromJSON({ challenge: 'AQID', allowCredentials: [{ id: '**', type: 'public-key' }] }) }));
}
