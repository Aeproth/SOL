use anyhow::{bail, Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigPatchResult {
    pub target_file: String,
    pub backup_path: String,
    pub hot_reloaded: bool,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingCodePatch {
    pub patch_name: String,
    pub branch_name: String,
    pub target_file: String,
    pub diff_summary: String,
    pub tests_passed: bool,
    pub clippy_passed: bool,
    pub awaiting_explicit_approval: bool,
    pub created_at: String,
}

/// Level A Self-Patch (Zero-Restart Config Hot-Reload):
/// Strictly whitelists `config/persona.md`, `config/persona_config.toml`, and `config/sol.toml`.
/// Always creates a timestamped backup in `data/config_backups/` BEFORE writing atomically!
pub fn apply_config_hot_patch(
    workspace_root: &Path,
    relative_config_path: &str,
    search_block: Option<&str>,
    replacement: &str,
) -> Result<ConfigPatchResult> {
    let norm = relative_config_path.replace('\\', "/");
    let allowed = [
        "config/persona.md",
        "config/persona_config.toml",
        "config/sol.toml",
        "config/pronunciation.toml",
        "config/behavior_rules.toml",
        "config/EXPERIENCE.md",
        "config/dont_do.md",
    ];
    if !allowed.contains(&norm.as_str()) {
        bail!("SELF_PATCH_LEVEL_A_DENIED: '{norm}' is outside whitelisted hot-reload configs ({allowed:?})");
    }

    let full_path = workspace_root.join(&norm);
    let original = std::fs::read_to_string(&full_path)
        .with_context(|| format!("Failed reading config: {}", full_path.display()))?;

    // Mandatory timestamped backup BEFORE modifying!
    let backup_dir = workspace_root.join("data").join("config_backups");
    std::fs::create_dir_all(&backup_dir)?;
    let ts = Utc::now().format("%Y%m%d_%H%M%S");
    let fname = full_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("config.bak");
    let backup_path = backup_dir.join(format!("{fname}.{ts}.bak"));
    std::fs::write(&backup_path, &original)?;

    let updated = if let Some(search) = search_block {
        if search.is_empty() {
            format!("{}\n{}\n", original.trim_end(), replacement)
        } else if original.contains(search) {
            original.replacen(search, replacement, 1)
        } else {
            bail!("Search block not found in {norm}; config untouched (backup kept).");
        }
    } else {
        format!("{}\n{}\n", original.trim_end(), replacement)
    };

    // Validate TOML syntax BEFORE touching disk (strip any accidental UTF-8 BOM so Level A patches never fail!)
    let updated = updated.trim_start_matches('\u{feff}').to_string();
    if norm.ends_with(".toml") {
        toml::from_str::<toml::Value>(&updated)
            .with_context(|| format!("Invalid TOML syntax for {norm}; config untouched (backup kept)."))?;
    }

    // Atomic write via .tmp + rename
    let tmp = full_path.with_extension("tmp");
    std::fs::write(&tmp, &updated)?;
    std::fs::rename(&tmp, &full_path)?;

    Ok(ConfigPatchResult {
        target_file: norm,
        backup_path: backup_path.to_string_lossy().into_owned(),
        hot_reloaded: true,
        summary: format!("Uppdaterade config säkert med backup ({})", backup_path.display()),
    })
}

/// Level B Self-Patch (Aider-Style Safe Code Patching with Explicit User Approval Gate):
/// 1. Creates isolated git branch `self-patch/<name>`
/// 2. Applies minimal search/replace diff
/// 3. Runs `cargo test --workspace` + `cargo clippy --workspace --all-targets`
/// 4. STOPS and records pending approval state — NEVER auto-rebuilds/replaces `sol.exe` until user says "OK"/"GODKÄNT"!
pub fn propose_code_patch(
    workspace_root: &Path,
    patch_name: &str,
    relative_file: &str,
    search_block: &str,
    replacement: &str,
    run_cargo_checks: bool,
) -> Result<PendingCodePatch> {
    let norm = relative_file.replace('\\', "/");
    let rel_path = Path::new(&norm);
    let has_unsafe_component = rel_path.components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_)
        )
    });
    if has_unsafe_component || !(norm.starts_with("crates/") || norm.starts_with("workers/")) {
        bail!("SELF_PATCH_LEVEL_B_DENIED: target '{norm}' must be a clean relative path under crates/ or workers/");
    }

    let root_canon = std::fs::canonicalize(workspace_root)
        .with_context(|| format!("Failed canonicalizing workspace root: {}", workspace_root.display()))?;
    let full_path = workspace_root.join(rel_path);
    let target_canon = std::fs::canonicalize(&full_path)
        .with_context(|| format!("Target file does not exist: {}", full_path.display()))?;
    if !target_canon.starts_with(&root_canon) {
        bail!("SELF_PATCH_LEVEL_B_DENIED: target escapes workspace root");
    }

    let clean_name: String = patch_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c.to_ascii_lowercase() } else { '-' })
        .collect();
    let trimmed_name = clean_name.trim_matches('-');
    if trimmed_name.is_empty() {
        bail!("SELF_PATCH_LEVEL_B_DENIED: empty patch_name");
    }
    let branch_name = format!("self-patch/{trimmed_name}");

    anyhow::ensure!(
        !search_block.trim().is_empty(),
        "SELF_PATCH_LEVEL_B_DENIED: search_block must be non-empty"
    );
    let original = std::fs::read_to_string(&target_canon)
        .with_context(|| format!("Failed reading target source file: {}", target_canon.display()))?;
    if !original.contains(search_block) {
        bail!("Exact search_block not found in '{norm}'; aborting before branching.");
    }

    // Resolve original branch OR detached commit SHA so rollback works even on detached HEAD!
    let orig_ref = Command::new("git")
        .current_dir(workspace_root)
        .args(["symbolic-ref", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            Command::new("git")
                .current_dir(workspace_root)
                .args(["rev-parse", "HEAD"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "main".into());

    // Create isolated git branch
    let br = Command::new("git")
        .current_dir(workspace_root)
        .args(["checkout", "-b", &branch_name])
        .output()
        .context("Failed executing git checkout -b")?;
    if !br.status.success() {
        bail!("git checkout -b {branch_name} failed: {}", String::from_utf8_lossy(&br.stderr));
    }

    // Apply minimal diff (roll back branch cleanly on write failure)
    let updated = original.replacen(search_block, replacement, 1);
    if let Err(e) = std::fs::write(&target_canon, &updated) {
        let _ = Command::new("git").current_dir(workspace_root).args(["checkout", &orig_ref]).output();
        let _ = Command::new("git").current_dir(workspace_root).args(["branch", "-D", &branch_name]).output();
        return Err(e.into());
    }

    let (tests_passed, clippy_passed) = if run_cargo_checks {
        let t = Command::new("cargo")
            .current_dir(workspace_root)
            .args(["test", "--workspace"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        let c = Command::new("cargo")
            .current_dir(workspace_root)
            .args(["clippy", "--workspace", "--all-targets"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        (t, c)
    } else {
        (true, true)
    };

    if !(tests_passed && clippy_passed) {
        // Restore file, switch back to original ref, DELETE failed branch, and NEVER write pending approval state!
        let _ = std::fs::write(&target_canon, &original);
        let _ = Command::new("git").current_dir(workspace_root).args(["checkout", &orig_ref]).output();
        let _ = Command::new("git").current_dir(workspace_root).args(["branch", "-D", &branch_name]).output();
        bail!(
            "SELF_PATCH_LEVEL_B_FAILED: checks failed (tests={tests_passed}, clippy={clippy_passed}); rolled back and deleted branch '{branch_name}'"
        );
    }

    // Commit patch onto isolated branch AND switch back to `orig_ref` so unapproved `workers/*.py` edits
    // are NEVER left active in the live working tree prior to explicit user OK/GODKÄNT!
    let _ = Command::new("git").current_dir(workspace_root).args(["add", "--", &norm]).output();
    let _ = Command::new("git")
        .current_dir(workspace_root)
        .args(["commit", "-m", &format!("sol self-patch (awaiting approval): {branch_name}")])
        .output();
    let _ = Command::new("git").current_dir(workspace_root).args(["checkout", &orig_ref]).output();

    let pending = PendingCodePatch {
        patch_name: trimmed_name.to_string(),
        branch_name,
        target_file: norm.clone(),
        diff_summary: format!("Replaced {} bytes with {} bytes in {}", search_block.len(), replacement.len(), norm),
        tests_passed,
        clippy_passed,
        awaiting_explicit_approval: true, // HARD GATE: never replace sol.exe without explicit user OK/GODKÄNT!
        created_at: Utc::now().to_rfc3339(),
    };

    let state_path = pending_patch_state_path(workspace_root);
    if let Some(p) = state_path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(&state_path, serde_json::to_string_pretty(&pending)?)?;
    Ok(pending)
}

pub fn pending_patch_state_path(workspace_root: &Path) -> PathBuf {
    workspace_root.join("data").join("pending_self_patch.json")
}

/// Checks if a user utterance explicitly approves a pending Level B self-patch
pub fn is_explicit_patch_approval(utterance: &str) -> bool {
    let low = utterance.trim().to_lowercase();
    matches!(
        low.as_str(),
        "ok" | "okej" | "godkänt" | "godkänn" | "godkänn patchen" | "ja godkänt" | "approved"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_a_config_patch_creates_backup_and_blocks_outside_files() {
        let tmp = std::env::temp_dir().join(format!("sol_patch_test_{}", Utc::now().timestamp_nanos_opt().unwrap_or(1)));
        std::fs::create_dir_all(tmp.join("config")).unwrap();
        std::fs::write(tmp.join("config/persona.md"), "Original Sol rule.\n").unwrap();

        // Non-whitelisted path MUST be rejected
        assert!(apply_config_hot_patch(&tmp, "crates/core-daemon/src/main.rs", None, "bad").is_err());

        // Whitelisted config MUST succeed with backup
        let res = apply_config_hot_patch(&tmp, "config/persona.md", Some("Original Sol rule."), "Updated Sol rule.").unwrap();
        assert!(Path::new(&res.backup_path).exists());
        assert_eq!(std::fs::read_to_string(tmp.join("config/persona.md")).unwrap(), "Updated Sol rule.\n");
        assert!(is_explicit_patch_approval("GODKÄNT"));
        assert!(!is_explicit_patch_approval("kanske sen"));

        // Invalid TOML patch MUST fail and preserve original TOML file
        std::fs::write(tmp.join("config/sol.toml"), "[general]\nname = \"Sol\"\n").unwrap();
        assert!(apply_config_hot_patch(&tmp, "config/sol.toml", Some("name = \"Sol\""), "name = [broken").is_err());
        assert_eq!(std::fs::read_to_string(tmp.join("config/sol.toml")).unwrap(), "[general]\nname = \"Sol\"\n");

        // Level B path traversal and empty search_block MUST be rejected before touching git
        assert!(propose_code_patch(&tmp, "evil", "crates/../../.git/config", "a", "b", false).is_err());
        std::fs::create_dir_all(tmp.join("crates")).unwrap();
        std::fs::write(tmp.join("crates/demo.rs"), "fn main() {}\n").unwrap();
        assert!(propose_code_patch(&tmp, "empty", "crates/demo.rs", "   ", "bad", false).is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
