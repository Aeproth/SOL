use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::LocalFree;
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN,
};

/// Windows DPAPI Encrypted Credential Vault (Production Safeguard #5, Vellum pattern #244).
/// ZERO plaintext secrets ever hit disk — every secret is encrypted with the Windows user DPAPI key!
pub struct DpapiVault {
    vault_path: PathBuf,
}

impl DpapiVault {
    pub fn new(workspace_root: &Path) -> Self {
        Self {
            vault_path: workspace_root.join("data").join("vault.dpapi.json"),
        }
    }

    pub fn encrypt_bytes(plain: &[u8]) -> Result<Vec<u8>> {
        let mut in_blob = CRYPT_INTEGER_BLOB {
            cbData: plain.len() as u32,
            pbData: plain.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB::default();
        unsafe {
            CryptProtectData(
                &mut in_blob,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
            .context("Windows DPAPI CryptProtectData failed")?;
            let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
            let out = slice.to_vec();
            let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(out_blob.pbData as *mut _)));
            Ok(out)
        }
    }

    pub fn decrypt_bytes(cipher: &[u8]) -> Result<Vec<u8>> {
        let mut in_blob = CRYPT_INTEGER_BLOB {
            cbData: cipher.len() as u32,
            pbData: cipher.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB::default();
        unsafe {
            CryptUnprotectData(
                &mut in_blob,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
            .context("Windows DPAPI CryptUnprotectData failed")?;
            let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
            let out = slice.to_vec();
            let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(out_blob.pbData as *mut _)));
            Ok(out)
        }
    }

    fn load_map(&self) -> BTreeMap<String, String> {
        if !self.vault_path.exists() {
            return BTreeMap::new();
        }
        std::fs::read_to_string(&self.vault_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn store_secret(&self, key_name: &str, plaintext: &str) -> Result<()> {
        if let Some(parent) = self.vault_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let cipher = Self::encrypt_bytes(plaintext.as_bytes())?;
        let mut map = self.load_map();
        map.insert(key_name.to_string(), B64.encode(cipher));
        let tmp = self.vault_path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&map)?)?;
        std::fs::rename(&tmp, &self.vault_path)?;
        Ok(())
    }

    pub fn get_secret(&self, key_name: &str) -> Option<String> {
        // Also allow optional env var override without persisting plaintext
        if let Ok(env_val) = std::env::var(key_name) {
            let trimmed = env_val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        let map = self.load_map();
        let b64 = map.get(key_name)?;
        let cipher = B64.decode(b64.trim()).ok()?;
        let plain = Self::decrypt_bytes(&cipher).ok()?;
        let s = String::from_utf8(plain).ok()?;
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }

    pub fn remove_secret(&self, key_name: &str) -> Result<()> {
        let mut map = self.load_map();
        map.remove(key_name);
        if self.vault_path.exists() {
            std::fs::write(&self.vault_path, serde_json::to_string_pretty(&map)?)?;
        }
        Ok(())
    }

    pub fn vault_path(&self) -> &Path {
        &self.vault_path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_vault_round_trips_and_trims_without_plaintext_on_disk() {
        let tmp = std::env::temp_dir().join(format!(
            "sol_dpapi_test_{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(1)
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let vault = DpapiVault::new(&tmp);
        let synthetic_secret = "sol-unit-test-token-do-not-persist";
        vault.store_secret("SOL_UNIT_TEST_KEY", &format!("  {synthetic_secret}\r\n")).unwrap();

        // Disk JSON MUST NOT contain the plaintext secret
        let on_disk = std::fs::read_to_string(vault.vault_path()).unwrap();
        assert!(!on_disk.contains(synthetic_secret), "DPAPI vault leaked plaintext to disk!");

        // Retrieved value MUST be trimmed & match exactly
        let got = vault.get_secret("SOL_UNIT_TEST_KEY").unwrap();
        assert_eq!(got, synthetic_secret);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
