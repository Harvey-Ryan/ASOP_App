//! Windows Credential Manager store (generic credential, this user, this PC).
//!
//! The only `unsafe` code in the crate: three Win32 calls. The secret is the
//! credential blob (UTF-8 token bytes), which Windows protects with DPAPI for
//! the signed-in user. Persist is LOCAL_MACHINE: kept across log-ons on this
//! PC, never roamed to other PCs.

use super::{StoreError, Token, TokenStore};
use std::ptr;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND};
use windows_sys::Win32::Security::Credentials::{
    CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
};

/// Token store backed by Windows Credential Manager.
pub struct CredentialStore {
    target: Vec<u16>,
    user: Vec<u16>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

impl CredentialStore {
    /// A store for one target name (see [`super::CREDENTIAL_TARGET`]).
    pub fn new(target: &str) -> Self {
        Self { target: wide(target), user: wide("asop-player") }
    }
}

impl std::fmt::Debug for CredentialStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CredentialStore")
    }
}

impl TokenStore for CredentialStore {
    fn load(&self) -> Result<Option<Token>, StoreError> {
        let mut cred: *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: `target` is a NUL-terminated UTF-16 string that outlives the
        // call; `cred` receives a buffer Windows allocates, freed below.
        let ok = unsafe { CredReadW(self.target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred) };
        if ok == 0 {
            // SAFETY: no preconditions.
            let err = unsafe { GetLastError() };
            return if err == ERROR_NOT_FOUND { Ok(None) } else { Err(StoreError::Os(err)) };
        }
        // SAFETY: CredReadW succeeded, so `cred` points at a valid CREDENTIALW
        // whose blob holds `CredentialBlobSize` bytes (or is null when 0).
        let token = unsafe {
            let c = &*cred;
            let bytes = if c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
                &[][..]
            } else {
                std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize)
            };
            let token = std::str::from_utf8(bytes).ok().and_then(Token::parse);
            CredFree(cred as *const core::ffi::c_void);
            token
        };
        token.map(Some).ok_or(StoreError::Corrupt)
    }

    fn save(&self, token: &Token) -> Result<(), StoreError> {
        let blob = token.expose().as_bytes();
        let mut target = self.target.clone();
        let mut user = self.user.clone();
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            CredentialBlobSize: blob.len() as u32,
            // CredWriteW only reads the blob.
            CredentialBlob: blob.as_ptr() as *mut u8,
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: user.as_mut_ptr(),
            ..Default::default()
        };
        // SAFETY: every pointer in `cred` points at live buffers above.
        let ok = unsafe { CredWriteW(&cred, 0) };
        if ok == 0 {
            // SAFETY: no preconditions.
            return Err(StoreError::Os(unsafe { GetLastError() }));
        }
        Ok(())
    }

    fn delete(&self) -> Result<(), StoreError> {
        // SAFETY: `target` is NUL-terminated and outlives the call.
        let ok = unsafe { CredDeleteW(self.target.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok == 0 {
            // SAFETY: no preconditions.
            let err = unsafe { GetLastError() };
            if err != ERROR_NOT_FOUND {
                return Err(StoreError::Os(err));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs on the Windows CI runner: a real round trip through Credential
    /// Manager under a test-only target name.
    #[test]
    fn credential_manager_round_trip() {
        let store = CredentialStore::new("com.asop.player/test-only/round-trip");
        store.delete().unwrap();
        assert!(store.load().unwrap().is_none());
        store.save(&Token::parse(crate::auth::tests::FAKE).unwrap()).unwrap();
        assert_eq!(store.load().unwrap().unwrap().expose(), crate::auth::tests::FAKE);
        store.delete().unwrap();
        assert!(store.load().unwrap().is_none());
        store.delete().unwrap(); // deleting twice is fine
    }
}
