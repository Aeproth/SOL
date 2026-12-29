//! NVIDIA PersonaPlex (`NVIDIA/personaplex` — `moshi/server.py`) wire protocol & connection helper.
//! Binary WebSocket framing (MIT-licensed client protocol):
//! - `0x00`: server handshake ready
//! - `0x01` + Opus bytes: full-duplex audio (client -> server and server -> client)
//! - `0x02` + UTF-8 bytes: streamed text token from PersonaPlex

use anyhow::Result;
use serde::{Deserialize, Serialize};

pub const PERSONAPLEX_FRAME_HANDSHAKE: u8 = 0x00;
pub const PERSONAPLEX_FRAME_AUDIO: u8 = 0x01;
pub const PERSONAPLEX_FRAME_TEXT: u8 = 0x02;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersonaPlexFrame {
    Handshake,
    Audio(Vec<u8>),
    Text(String),
    Unknown(u8, Vec<u8>),
}

impl PersonaPlexFrame {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Handshake => vec![PERSONAPLEX_FRAME_HANDSHAKE],
            Self::Audio(bytes) => {
                let mut out = Vec::with_capacity(1 + bytes.len());
                out.push(PERSONAPLEX_FRAME_AUDIO);
                out.extend_from_slice(bytes);
                out
            }
            Self::Text(s) => {
                let mut out = Vec::with_capacity(1 + s.len());
                out.push(PERSONAPLEX_FRAME_TEXT);
                out.extend_from_slice(s.as_bytes());
                out
            }
            Self::Unknown(kind, bytes) => {
                let mut out = Vec::with_capacity(1 + bytes.len());
                out.push(*kind);
                out.extend_from_slice(bytes);
                out
            }
        }
    }

    pub fn decode(raw: &[u8]) -> Option<Self> {
        let (&kind, payload) = raw.split_first()?;
        Some(match kind {
            PERSONAPLEX_FRAME_HANDSHAKE => Self::Handshake,
            PERSONAPLEX_FRAME_AUDIO => Self::Audio(payload.to_vec()),
            PERSONAPLEX_FRAME_TEXT => Self::Text(String::from_utf8_lossy(payload).to_string()),
            other => Self::Unknown(other, payload.to_vec()),
        })
    }
}

/// Wraps text prompt with PersonaPlex's `<system> ... <system>` tags (exact match for `moshi/server.py`).
pub fn wrap_personaplex_system_prompt(text: &str) -> String {
    let cleaned = text.trim();
    if cleaned.starts_with("<system>") && cleaned.ends_with("<system>") {
        cleaned.to_string()
    } else {
        format!("<system> {cleaned} <system>")
    }
}

/// Builds the authenticated PersonaPlex WebSocket URL with query params (`voice_prompt`, `text_prompt`, `seed`).
pub fn build_personaplex_ws_url(endpoint: &str, voice_prompt: &str, text_prompt: &str, seed: Option<i64>) -> Result<String> {
    let base = endpoint.trim();
    anyhow::ensure!(
        base.starts_with("ws://") || base.starts_with("wss://"),
        "PersonaPlex endpoint must start with ws:// or wss:// (got '{base}')"
    );
    fn pct_encode(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for b in s.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
                b' ' => out.push_str("%20"),
                _ => out.push_str(&format!("%{b:02X}")),
            }
        }
        out
    }
    let sep = if base.contains('?') { '&' } else { '?' };
    let wrapped = wrap_personaplex_system_prompt(text_prompt);
    let mut url = format!(
        "{base}{sep}voice_prompt={}&text_prompt={}",
        pct_encode(voice_prompt.trim()),
        pct_encode(&wrapped)
    );
    if let Some(sd) = seed {
        url.push_str(&format!("&seed={sd}"));
    }
    Ok(url)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuplexStatus {
    pub active: bool,
    pub backend: String,
    pub model: String,
    pub connected: bool,
    pub note: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personaplex_binary_frame_roundtrip_and_url_builder() {
        let audio = PersonaPlexFrame::Audio(vec![1, 2, 3, 4]);
        assert_eq!(PersonaPlexFrame::decode(&audio.encode()), Some(audio));

        let txt = PersonaPlexFrame::Text("Hello Levi".into());
        assert_eq!(PersonaPlexFrame::decode(&txt.encode()), Some(txt));

        assert_eq!(PersonaPlexFrame::decode(&[0x00]), Some(PersonaPlexFrame::Handshake));

        let url = build_personaplex_ws_url(
            "wss://127.0.0.1:8998/api/chat",
            "NATF2.pt",
            "You are Sol.",
            Some(42),
        )
        .unwrap();
        assert!(url.contains("voice_prompt=NATF2.pt"));
        assert!(url.contains("%3Csystem%3E"));
        assert!(url.contains("&seed=42"));
    }
}
