use sha2::{Digest, Sha256};

#[cfg(target_os = "macos")]
mod imp {
    const K_CC_SUCCESS: i32 = 0;
    const K_CC_PBKDF2: u32 = 2;
    const K_CC_PRF_HMAC_SHA1: u32 = 1;
    #[cfg(test)]
    const K_CC_ENCRYPT: u32 = 0;
    const K_CC_DECRYPT: u32 = 1;
    const K_CC_ALGORITHM_AES: u32 = 0;
    const K_CC_OPTION_PKCS7_PADDING: u32 = 0x0001;
    const CHROMIUM_SALT: &[u8] = b"saltysalt";
    const CHROMIUM_ROUNDS: u32 = 1003;
    const CHROMIUM_IV: [u8; 16] = [b' '; 16];

    unsafe extern "C" {
        fn CCKeyDerivationPBKDF(
            algorithm: u32,
            password: *const u8,
            password_len: usize,
            salt: *const u8,
            salt_len: usize,
            prf: u32,
            rounds: u32,
            derived_key: *mut u8,
            derived_key_len: usize,
        ) -> i32;

        fn CCCrypt(
            op: u32,
            alg: u32,
            options: u32,
            key: *const u8,
            key_len: usize,
            iv: *const u8,
            data_in: *const u8,
            data_in_len: usize,
            data_out: *mut u8,
            data_out_cap: usize,
            data_out_moved: *mut usize,
        ) -> i32;
    }

    pub fn derive_chromium_key(passphrase: &[u8]) -> Result<[u8; 16], String> {
        let mut key = [0u8; 16];
        let rc = unsafe {
            CCKeyDerivationPBKDF(
                K_CC_PBKDF2,
                passphrase.as_ptr(),
                passphrase.len(),
                CHROMIUM_SALT.as_ptr(),
                CHROMIUM_SALT.len(),
                K_CC_PRF_HMAC_SHA1,
                CHROMIUM_ROUNDS,
                key.as_mut_ptr(),
                key.len(),
            )
        };
        if rc != K_CC_SUCCESS {
            return Err(format!("PBKDF2 key derivation failed ({rc})"));
        }
        Ok(key)
    }

    pub fn aes128_cbc_decrypt(key: &[u8; 16], ciphertext: &[u8]) -> Result<Vec<u8>, String> {
        let mut out = vec![0u8; ciphertext.len() + 16];
        let mut out_len: usize = 0;
        let rc = unsafe {
            CCCrypt(
                K_CC_DECRYPT,
                K_CC_ALGORITHM_AES,
                K_CC_OPTION_PKCS7_PADDING,
                key.as_ptr(),
                key.len(),
                CHROMIUM_IV.as_ptr(),
                ciphertext.as_ptr(),
                ciphertext.len(),
                out.as_mut_ptr(),
                out.len(),
                &mut out_len,
            )
        };
        if rc != K_CC_SUCCESS {
            return Err(format!("AES decryption failed ({rc})"));
        }
        out.truncate(out_len);
        Ok(out)
    }

    #[cfg(test)]
    pub fn aes128_cbc_encrypt(key: &[u8; 16], plaintext: &[u8]) -> Result<Vec<u8>, String> {
        let mut out = vec![0u8; plaintext.len() + 16];
        let mut out_len: usize = 0;
        let rc = unsafe {
            CCCrypt(
                K_CC_ENCRYPT,
                K_CC_ALGORITHM_AES,
                K_CC_OPTION_PKCS7_PADDING,
                key.as_ptr(),
                key.len(),
                CHROMIUM_IV.as_ptr(),
                plaintext.as_ptr(),
                plaintext.len(),
                out.as_mut_ptr(),
                out.len(),
                &mut out_len,
            )
        };
        if rc != K_CC_SUCCESS {
            return Err(format!("AES encryption failed ({rc})"));
        }
        out.truncate(out_len);
        Ok(out)
    }

    pub fn read_browser_keychain_password(service: &str, account: &str) -> Result<String, String> {
        let entry = keyring::Entry::new(service, account).map_err(|e| e.to_string())?;
        entry.get_password().map_err(|e| {
            format!("could not read Keychain key for {service}: {e}")
        })
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    pub fn derive_chromium_key(_passphrase: &[u8]) -> Result<[u8; 16], String> {
        Err("Chromium Keychain decryption is currently supported on macOS".into())
    }

    pub fn aes128_cbc_decrypt(_key: &[u8; 16], _ciphertext: &[u8]) -> Result<Vec<u8>, String> {
        Err("Chromium Keychain decryption is currently supported on macOS".into())
    }

    pub fn read_browser_keychain_password(_service: &str, _account: &str) -> Result<String, String> {
        Err("Chromium Keychain access is currently supported on macOS".into())
    }
}

pub use imp::{aes128_cbc_decrypt, derive_chromium_key, read_browser_keychain_password};
#[cfg(all(test, target_os = "macos"))]
pub use imp::aes128_cbc_encrypt;

pub fn decrypt_chromium_v10(
    encrypted: &[u8],
    key: &[u8; 16],
    host_key_for_cookie: Option<&str>,
) -> Result<String, String> {
    if encrypted.is_empty() {
        return Ok(String::new());
    }
    if !encrypted.starts_with(b"v10") && !encrypted.starts_with(b"v11") {
        return std::str::from_utf8(encrypted)
            .map(str::to_owned)
            .map_err(|_| "unencrypted credential value is not valid UTF-8".to_owned());
    }
    let decrypted = aes128_cbc_decrypt(key, &encrypted[3..])?;
    let payload = if let Some(host_key) = host_key_for_cookie {
        let digest = Sha256::digest(host_key.as_bytes());
        if decrypted.len() >= 32 && decrypted[..32] == digest[..] {
            &decrypted[32..]
        } else {
            &decrypted[..]
        }
    } else {
        &decrypted[..]
    };
    String::from_utf8(payload.to_vec())
        .map_err(|_| "decrypted credential value is not valid UTF-8".to_owned())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use sha2::{Digest, Sha256};

    use super::{aes128_cbc_encrypt, decrypt_chromium_v10, derive_chromium_key};

    #[test]
    fn derives_key_and_decrypts_v10_passwords_and_v130_cookies() {
        let key = derive_chromium_key(b"example-passphrase").unwrap();

        let cipher = aes128_cbc_encrypt(&key, b"s3cr3t-password").unwrap();
        let mut blob = b"v10".to_vec();
        blob.extend_from_slice(&cipher);
        assert_eq!(
            decrypt_chromium_v10(&blob, &key, None).unwrap(),
            "s3cr3t-password"
        );

        let mut cookie_plain = Sha256::digest(b".github.com").to_vec();
        cookie_plain.extend_from_slice(b"session=xyz123");
        let cookie_cipher = aes128_cbc_encrypt(&key, &cookie_plain).unwrap();
        let mut cookie_blob = b"v10".to_vec();
        cookie_blob.extend_from_slice(&cookie_cipher);
        assert_eq!(
            decrypt_chromium_v10(&cookie_blob, &key, Some(".github.com")).unwrap(),
            "session=xyz123"
        );

        assert_eq!(decrypt_chromium_v10(b"plain", &key, None).unwrap(), "plain");
        assert_eq!(decrypt_chromium_v10(b"", &key, None).unwrap(), "");
    }
}
