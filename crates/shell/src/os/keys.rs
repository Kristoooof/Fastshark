//! Passkeys of Windows: Windows Hello, sticks and phones. All questions are
//! asked by Windows itself.

use super::Stop;
use fastshark_engine::capture::Why;
use fastshark_engine::passkey::{Proof, Wish};
use std::mem::{transmute, zeroed};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Networking::WindowsWebServices::*;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows_sys::core::{BOOL, GUID, HRESULT, PCWSTR, s, w};

type Function = unsafe extern "system" fn() -> isize;
type Version = unsafe extern "system" fn() -> u32;
type IsThere = unsafe extern "system" fn(*mut BOOL) -> HRESULT;
type Number = unsafe extern "system" fn(*mut GUID) -> HRESULT;
type Cancel = unsafe extern "system" fn(*const GUID) -> HRESULT;
type Name = unsafe extern "system" fn(HRESULT) -> PCWSTR;
type FreeMade = unsafe extern "system" fn(*const WEBAUTHN_CREDENTIAL_ATTESTATION);
type FreeFound = unsafe extern "system" fn(*const WEBAUTHN_ASSERTION);
type Make = unsafe extern "system" fn(
    HWND,
    *const WEBAUTHN_RP_ENTITY_INFORMATION,
    *const WEBAUTHN_USER_ENTITY_INFORMATION,
    *const WEBAUTHN_COSE_CREDENTIAL_PARAMETERS,
    *const WEBAUTHN_CLIENT_DATA,
    *const WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS,
    *mut *mut WEBAUTHN_CREDENTIAL_ATTESTATION,
) -> HRESULT;
type Find = unsafe extern "system" fn(
    HWND,
    PCWSTR,
    *const WEBAUTHN_CLIENT_DATA,
    *const WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS,
    *mut *mut WEBAUTHN_ASSERTION,
) -> HRESULT;

/// Old versions of Windows have no such library, so it is looked for when it
/// is needed.
#[derive(Clone, Copy)]
struct Api {
    version: Version,
    is_there: IsThere,
    number: Number,
    cancel: Cancel,
    name: Name,
    make: Make,
    find: Find,
    free_made: FreeMade,
    free_found: FreeFound,
}

fn api() -> Option<Api> {
    static ONE: OnceLock<Option<Api>> = OnceLock::new();
    *ONE.get_or_init(|| {
        // SAFETY: a name that ends in zero, only looked for in the folder of
        // the system. The library stays until the process ends.
        let l = unsafe { LoadLibraryExW(w!("webauthn.dll"), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if l.is_null() {
            return None;
        }
        macro_rules! get {
            ($name:literal, $what:ty) => {
                // SAFETY: the type is the one that the documentation gives the
                // function with this name.
                unsafe { transmute::<Function, $what>(GetProcAddress(l, s!($name))?) }
            };
        }
        Some(Api {
            version: get!("WebAuthNGetApiVersionNumber", Version),
            is_there: get!("WebAuthNIsUserVerifyingPlatformAuthenticatorAvailable", IsThere),
            number: get!("WebAuthNGetCancellationId", Number),
            cancel: get!("WebAuthNCancelCurrentOperation", Cancel),
            name: get!("WebAuthNGetErrorName", Name),
            make: get!("WebAuthNAuthenticatorMakeCredential", Make),
            find: get!("WebAuthNAuthenticatorGetAssertion", Find),
            free_made: get!("WebAuthNFreeCredentialAttestation", FreeMade),
            free_found: get!("WebAuthNFreeAssertion", FreeFound),
        })
    })
}

pub fn is_there() -> bool {
    let Some(a) = api() else { return false };
    let mut yes = 0;
    // SAFETY: a place for the result.
    unsafe { (a.is_there)(&mut yes) >= 0 && yes != 0 }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Bytes that Windows gives, which belong to it.
///
/// # Safety
/// `at` has to be good for `n` bytes, if it is something.
unsafe fn copy(at: *const u8, n: u32) -> Vec<u8> {
    // SAFETY: as above.
    if at.is_null() { Vec::new() } else { unsafe { std::slice::from_raw_parts(at, n as usize) }.to_vec() }
}

fn why(a: &Api, code: HRESULT) -> Why {
    // SAFETY: any code will do; the answer is a text that stays, ending in
    // zero.
    let name = unsafe {
        let at = (a.name)(code);
        let mut n = 0;
        while !at.is_null() && n < 64 && *at.add(n) != 0 {
            n += 1;
        }
        if at.is_null() { String::new() } else { String::from_utf16_lossy(std::slice::from_raw_parts(at, n)) }
    };
    match name.as_str() {
        "InvalidStateError" => Why::Known,
        "NotSupportedError" | "ConstraintError" => Why::Unable,
        _ => Why::Denied,
    }
}

pub fn ask(w: &Wish, mut client: Vec<u8>, window: isize, stops: impl FnOnce(Stop)) -> Result<Proof, Why> {
    let a = api().ok_or(Why::Denied)?;
    // SAFETY: only the version is asked for.
    let version = unsafe { (a.version)() };
    // SAFETY: numbers and pointers, for which zero is a good value.
    let mut number: GUID = unsafe { zeroed() };
    // SAFETY: a place for the result.
    if unsafe { (a.number)(&mut number) } < 0 {
        return Err(Why::Denied);
    }
    stops(Box::new(move || {
        // SAFETY: a number that Windows has given.
        unsafe { (a.cancel)(&number) };
    }));
    let domain = wide(&w.domain);
    let data = WEBAUTHN_CLIENT_DATA {
        dwVersion: WEBAUTHN_CLIENT_DATA_CURRENT_VERSION,
        cbClientDataJSON: client.len() as u32,
        pbClientDataJSON: client.as_mut_ptr(),
        pwszHashAlgId: WEBAUTHN_HASH_ALGORITHM_SHA_256,
    };
    let mut ids: Vec<Vec<u8>> = w.known.iter().map(|k| k.id.clone()).collect();
    let mut known: Vec<WEBAUTHN_CREDENTIAL_EX> = ids
        .iter_mut()
        .zip(&w.known)
        .map(|(id, k)| WEBAUTHN_CREDENTIAL_EX {
            dwVersion: WEBAUTHN_CREDENTIAL_EX_CURRENT_VERSION,
            cbId: id.len() as u32,
            pbId: id.as_mut_ptr(),
            pwszCredentialType: WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY,
            // Zero is anything.
            dwTransports: k.ways & 0x37,
        })
        .collect();
    let mut each: Vec<*mut WEBAUTHN_CREDENTIAL_EX> = known.iter_mut().map(|k| k as *mut _).collect();
    let mut list = WEBAUTHN_CREDENTIAL_LIST { cCredentials: each.len() as u32, ppCredentials: each.as_mut_ptr() };
    let list: *mut WEBAUTHN_CREDENTIAL_LIST = if each.is_empty() { null_mut() } else { &mut list };
    let sure = match w.sure {
        0 => WEBAUTHN_USER_VERIFICATION_REQUIREMENT_DISCOURAGED,
        1 => WEBAUTHN_USER_VERIFICATION_REQUIREMENT_PREFERRED,
        _ => WEBAUTHN_USER_VERIFICATION_REQUIREMENT_REQUIRED,
    };
    let place = match w.place {
        1 => WEBAUTHN_AUTHENTICATOR_ATTACHMENT_PLATFORM,
        2 => WEBAUTHN_AUTHENTICATOR_ATTACHMENT_CROSS_PLATFORM,
        _ => WEBAUTHN_AUTHENTICATOR_ATTACHMENT_ANY,
    };
    let window = window as HWND;

    let Some(new) = &w.new else {
        // The version says how many of the fields are there.
        let how = WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS {
            dwVersion: WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS_VERSION_4,
            dwTimeoutMilliseconds: w.patience,
            dwAuthenticatorAttachment: place,
            dwUserVerificationRequirement: sure,
            pCancellationId: &mut number,
            pAllowCredentialList: list,
            // SAFETY: numbers and pointers, for which zero is a good value.
            ..unsafe { zeroed() }
        };
        let mut found = null_mut();
        // SAFETY: everything that is pointed to lives until the end of this
        // function, and the result has a place.
        let code = unsafe { (a.find)(window, domain.as_ptr(), &data, &how, &mut found) };
        if code < 0 || found.is_null() {
            return Err(why(&a, code));
        }
        // SAFETY: a result as its version says, which is given back after
        // everything has been copied.
        let proof = unsafe {
            let f = &*found;
            let user = copy(f.pbUserId, f.cbUserId);
            Proof {
                id: copy(f.Credential.pbId, f.Credential.cbId),
                data: copy(f.pbAuthenticatorData, f.cbAuthenticatorData),
                signature: copy(f.pbSignature, f.cbSignature),
                user: (!user.is_empty()).then_some(user),
                ways: if f.dwVersion >= WEBAUTHN_ASSERTION_VERSION_4 { f.dwUsedTransport } else { 0 },
                client: Vec::new(),
                kept: None,
            }
        };
        // SAFETY: it came from there, and nobody uses it any more.
        unsafe { (a.free_found)(found) };
        return Ok(Proof { client, ..proof });
    };

    let (site, name, shown) = (wide(&new.site), wide(&new.name), wide(&new.shown));
    let mut user = new.user.clone();
    let site = WEBAUTHN_RP_ENTITY_INFORMATION {
        dwVersion: WEBAUTHN_RP_ENTITY_INFORMATION_CURRENT_VERSION,
        pwszId: domain.as_ptr(),
        pwszName: site.as_ptr(),
        pwszIcon: null(),
    };
    let user = WEBAUTHN_USER_ENTITY_INFORMATION {
        dwVersion: WEBAUTHN_USER_ENTITY_INFORMATION_CURRENT_VERSION,
        cbId: user.len() as u32,
        pbId: user.as_mut_ptr(),
        pwszName: name.as_ptr(),
        pwszIcon: null(),
        pwszDisplayName: shown.as_ptr(),
    };
    let one = |kind: &i32| WEBAUTHN_COSE_CREDENTIAL_PARAMETER {
        dwVersion: WEBAUTHN_COSE_CREDENTIAL_PARAMETER_CURRENT_VERSION,
        pwszCredentialType: WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY,
        lAlg: *kind,
    };
    let mut kinds: Vec<_> = new.kinds.iter().map(one).collect();
    let kinds = WEBAUTHN_COSE_CREDENTIAL_PARAMETERS {
        cCredentialParameters: kinds.len() as u32,
        pCredentialParameters: kinds.as_mut_ptr(),
    };
    // That a key is only rather to be kept can be said since the third version
    // of the library.
    let is_new = version >= WEBAUTHN_API_VERSION_3;
    let how = WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS {
        dwVersion: if is_new {
            WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS_VERSION_4
        } else {
            WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS_VERSION_3
        },
        dwTimeoutMilliseconds: w.patience,
        dwAuthenticatorAttachment: place,
        bRequireResidentKey: (new.kept >= 2).into(),
        dwUserVerificationRequirement: sure,
        dwAttestationConveyancePreference: WEBAUTHN_ATTESTATION_CONVEYANCE_PREFERENCE_NONE,
        pCancellationId: &mut number,
        pExcludeCredentialList: list,
        bPreferResidentKey: (new.kept == 1).into(),
        // SAFETY: numbers and pointers, for which zero is a good value.
        ..unsafe { zeroed() }
    };
    let mut made = null_mut();
    // SAFETY: as above.
    let code = unsafe { (a.make)(window, &site, &user, &kinds, &data, &how, &mut made) };
    if code < 0 || made.is_null() {
        return Err(why(&a, code));
    }
    // SAFETY: as above.
    let proof = unsafe {
        let m = &*made;
        Proof {
            id: copy(m.pbCredentialId, m.cbCredentialId),
            data: copy(m.pbAuthenticatorData, m.cbAuthenticatorData),
            signature: Vec::new(),
            user: None,
            ways: if m.dwVersion >= WEBAUTHN_CREDENTIAL_ATTESTATION_VERSION_3 { m.dwUsedTransport } else { 0 },
            kept: (m.dwVersion >= WEBAUTHN_CREDENTIAL_ATTESTATION_VERSION_4).then_some(m.bResidentKey != 0),
            client: Vec::new(),
        }
    };
    // SAFETY: it came from there, and nobody uses it any more.
    unsafe { (a.free_made)(made) };
    Ok(Proof { client, ..proof })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastshark_engine::passkey::New;
    use std::time::Duration;

    /// Nobody is there to say yes, but the library has to be the one that is
    /// expected, and a question has to go away when it is not wanted any more.
    #[test]
    fn asked_and_stopped() {
        let Some(a) = api() else { return };
        // SAFETY: only the version is asked for.
        assert!(unsafe { (a.version)() } >= 1);
        is_there();
        let new = New {
            site: "Próba".into(),
            user: vec![1, 2, 3],
            name: "n".into(),
            shown: "d".into(),
            kinds: vec![-7, -257],
            kept: 1,
        };
        for new in [Some(new), None] {
            let w = Wish {
                domain: "example.com".into(),
                challenge: vec![1; 32],
                patience: 3000,
                place: 0,
                sure: 1,
                known: Vec::new(),
                new,
            };
            let client = w.client("https://example.com");
            let later = |stop: Stop| {
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(1));
                    stop();
                });
            };
            assert!(ask(&w, client, 0, later).is_err());
        }
    }
}
