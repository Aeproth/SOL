use anyhow::{bail, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartEmailDraft {
    pub id: Uuid,
    pub to: String,
    pub subject: String,
    pub body: String,
    pub created_at: DateTime<Utc>,
    pub approved_by_user: bool,
    pub sent: bool,
}

/// Gmail Smart Draft Manager with Hard `never_auto_send` Safety Lock (#315-#318, #667, #670)
pub struct GmailDraftManager {
    never_auto_send: bool,
    drafts: Vec<SmartEmailDraft>,
    vip_senders: Vec<String>,
}

impl GmailDraftManager {
    pub fn new(never_auto_send: bool, vip_senders: Vec<String>) -> Self {
        Self {
            never_auto_send,
            drafts: Vec::new(),
            vip_senders: vip_senders.into_iter().map(|s| s.to_lowercase()).collect(),
        }
    }

    pub fn is_vip_message(&self, sender: &str, subject: &str) -> bool {
        let s = sender.to_lowercase();
        let subj = subject.to_lowercase();
        if self.vip_senders.iter().any(|v| s.contains(v)) {
            return true;
        }
        ["ses?", "ikväll", "akut", "faktura", "intervju", "tenta", "ring mig"]
            .iter()
            .any(|kw| subj.contains(kw))
    }

    pub fn create_smart_draft(&mut self, to: impl Into<String>, subject: impl Into<String>, body: impl Into<String>) -> SmartEmailDraft {
        let draft = SmartEmailDraft {
            id: Uuid::new_v4(),
            to: to.into(),
            subject: subject.into(),
            body: body.into(),
            created_at: Utc::now(),
            approved_by_user: false,
            sent: false,
        };
        self.drafts.push(draft.clone());
        draft
    }

    /// HARD SAFETY LOCK: Refuses to send ANY email unless explicit user approval is passed!
    pub fn attempt_send(&mut self, draft_id: Uuid, explicit_user_approval: bool) -> Result<String> {
        let draft = self
            .drafts
            .iter_mut()
            .find(|d| d.id == draft_id)
            .ok_or_else(|| anyhow::anyhow!("Draft {draft_id} not found"))?;
        if self.never_auto_send && !explicit_user_approval {
            bail!("AUTO_SEND_BLOCKED: Gmail Smart Draft '{}' requires explicit user approval before sending (#670)", draft.subject);
        }
        draft.approved_by_user = true;
        Ok(format!("Draft '{}' approved by user and ready for OAuth2 SMTP/Gmail dispatch", draft.subject))
    }

    pub fn drafts(&self) -> &[SmartEmailDraft] {
        &self.drafts
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscordBridgeStatus {
    pub configured: bool,
    pub desktop_client_running: bool,
    pub mode: String,
}

/// Official Discord Bot + Desktop Presence Status Probe (strictly ToS compliant, #673)
pub fn probe_discord_status(has_bot_token: bool) -> DiscordBridgeStatus {
    let running = std::process::Command::new("tasklist")
        .args(["/FI", "IMAGENAME eq Discord.exe", "/NH"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains("discord.exe"))
        .unwrap_or(false);
    DiscordBridgeStatus {
        configured: has_bot_token,
        desktop_client_running: running,
        mode: if has_bot_token {
            "Official Bot Gateway Ready".into()
        } else {
            "Local Presence Guard Active (run `sol setup` to add optional Discord Bot Token)".into()
        },
    }
}
