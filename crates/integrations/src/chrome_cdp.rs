use anyhow::{Context, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChromeTabInfo {
    pub id: String,
    pub title: String,
    pub url: String,
    #[serde(rename = "type", default)]
    pub tab_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParkedTabSession {
    pub group_name: String,
    pub saved_at: String,
    pub tabs: Vec<ChromeTabInfo>,
}

/// Chrome DevTools Protocol (CDP) & Tab Session Parking Bridge (#668-#672)
pub struct ChromeBridge {
    http: Client,
    cdp_port: u16,
}

impl ChromeBridge {
    pub fn new(cdp_port: u16) -> Self {
        Self {
            http: Client::builder().timeout(Duration::from_millis(1200)).build().unwrap(),
            cdp_port,
        }
    }

    pub async fn list_cdp_tabs(&self) -> Result<(Vec<ChromeTabInfo>, f64)> {
        let t0 = Instant::now();
        let url = format!("http://127.0.0.1:{}/json/list", self.cdp_port);
        let resp = self.http.get(&url).send().await.context("Chrome CDP port not open")?;
        let tabs: Vec<ChromeTabInfo> = resp.json().await?;
        let pages: Vec<ChromeTabInfo> = tabs.into_iter().filter(|t| t.tab_type == "page").collect();
        Ok((pages, t0.elapsed().as_secs_f64() * 1000.0))
    }

    /// Park a group of project tabs to disk so Chrome frees RAM (#671)
    pub fn park_tab_session(path: impl AsRef<Path>, group_name: &str, tabs: Vec<ChromeTabInfo>) -> Result<ParkedTabSession> {
        let sess = ParkedTabSession {
            group_name: group_name.to_string(),
            saved_at: chrono::Utc::now().to_rfc3339(),
            tabs,
        };
        if let Some(parent) = path.as_ref().parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(&sess)?)?;
        Ok(sess)
    }

    pub fn restore_tab_session(path: impl AsRef<Path>) -> Result<ParkedTabSession> {
        let raw = std::fs::read_to_string(path)?;
        Ok(serde_json::from_str(&raw)?)
    }
}
