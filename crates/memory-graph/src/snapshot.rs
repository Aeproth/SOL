use age::secrecy::SecretString;
use anyhow::{Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotBundle {
    pub created_at: String,
    pub schema_version: u32,
    pub files: BTreeMap<String, Vec<u8>>,
}

/// Encrypted Time-Machine Snapshot (`age` + `zstd`, #392, #500, #686).
/// Packs persona.md, shared_lore.md, lessons.md, persona_config.toml, user_rules.toml, dont_do.md, and redb DB
/// into a single zstd-compressed, age-encrypted `.solsnap` archive.
pub fn create_encrypted_snapshot(
    workspace_root: &Path,
    out_dir: &Path,
    passphrase: &str,
) -> Result<PathBuf> {
    std::fs::create_dir_all(out_dir)?;
    let relative_targets = [
        "config/sol.toml",
        "config/persona.md",
        "config/persona_config.toml",
        "config/user_rules.toml",
        "config/behavior_rules.toml",
        "config/pronunciation.toml",
        "config/EXPERIENCE.md",
        "config/dont_do.md",
        "config/shared_lore.md",
        "config/lessons.md",
        "config/hotkeys_cache.toml",
        "config/wiz_devices.toml",
        "data/sol_memory.redb",
    ];

    let mut files = BTreeMap::new();
    for rel in relative_targets {
        let full = workspace_root.join(rel);
        if full.exists() {
            if let Ok(bytes) = std::fs::read(&full) {
                files.insert(rel.to_string(), bytes);
            }
        }
    }

    let bundle = SnapshotBundle {
        created_at: Utc::now().to_rfc3339(),
        schema_version: 1,
        files,
    };
    let json_bytes = serde_json::to_vec(&bundle)?;
    let compressed = zstd::encode_all(json_bytes.as_slice(), 3).context("zstd compression failed")?;

    let encryptor = age::Encryptor::with_user_passphrase(SecretString::from(passphrase.to_string()));
    let mut encrypted = Vec::new();
    {
        let mut writer = encryptor.wrap_output(&mut encrypted)?;
        writer.write_all(&compressed)?;
        writer.finish()?;
    }

    let ts = Utc::now().format("%Y%m%d_%H%M%S");
    let snap_path = out_dir.join(format!("sol_snapshot_{ts}.age.zst"));
    std::fs::write(&snap_path, &encrypted)?;
    Ok(snap_path)
}

/// Decrypt & verify an `age` + `zstd` Time-Machine snapshot (optionally restoring to target dir)
pub fn verify_and_restore_snapshot(
    snapshot_path: &Path,
    passphrase: &str,
    restore_dir: Option<&Path>,
) -> Result<SnapshotBundle> {
    let encrypted = std::fs::read(snapshot_path)
        .with_context(|| format!("Failed to read snapshot: {}", snapshot_path.display()))?;
    let decryptor = age::Decryptor::new(encrypted.as_slice())?;
    let identity = age::scrypt::Identity::new(SecretString::from(passphrase.to_string()));
    let mut compressed = Vec::new();
    {
        let mut reader = decryptor.decrypt(std::iter::once(&identity as &dyn age::Identity))?;
        reader.read_to_end(&mut compressed)?;
    }
    let json_bytes = zstd::decode_all(compressed.as_slice()).context("zstd decompression failed")?;
    let bundle: SnapshotBundle = serde_json::from_slice(&json_bytes)?;

    if let Some(dir) = restore_dir {
        for (rel, data) in &bundle.files {
            let dst = dir.join(rel);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&dst, data)?;
        }
    }
    Ok(bundle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn age_zstd_snapshot_roundtrip_and_incognito_isolation() {
        let tmp = std::env::temp_dir().join(format!("sol_mem_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("config")).unwrap();
        std::fs::write(tmp.join("config/persona.md"), "Du heter Sol.").unwrap();

        let store = crate::SolMemoryStore::open(tmp.join("data/sol_memory.redb"), 14.0).unwrap();
        store.remember("Levi bygger projektet Pane", "project", "test", "Pane", 0.9, true).unwrap();
        let persistent_before = store.persistent_node_count().unwrap();

        // Incognito MUST write zero nodes to redb!
        store.set_incognito(true);
        store.remember("Hemlig inkognito-fråga", "episodic", "incog", "", 0.8, false).unwrap();
        assert_eq!(store.persistent_node_count().unwrap(), persistent_before);
        store.set_incognito(false);
        let hits = store.search_hybrid("Hemlig inkognito", 5).unwrap();
        assert!(hits.is_empty(), "Incognito data leaked after close!");

        // Encrypted snapshot + restore roundtrip
        let snap = create_encrypted_snapshot(&tmp, &tmp.join("snaps"), "sol-test-pass-2026").unwrap();
        let restored_dir = tmp.join("restored");
        let bundle = verify_and_restore_snapshot(&snap, "sol-test-pass-2026", Some(&restored_dir)).unwrap();
        assert!(bundle.files.contains_key("config/persona.md"));
        assert_eq!(
            std::fs::read_to_string(restored_dir.join("config/persona.md")).unwrap(),
            "Du heter Sol."
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
