//! Hybrid Google Workspace Integration (Gmail + Google Calendar)
//! - Fast OAuth2 REST path (`gmail.googleapis.com` / `calendar/v3`) when `GOOGLE_OAUTH_ACCESS_TOKEN` is present in Windows DPAPI vault.
//! - Zero-setup Chrome CDP (`port 9222`, persistent `data/chrome-sol-profile`) helpers + verified Event Edit URLs when no OAuth token is configured.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GmailSummary {
    pub id: String,
    pub from: String,
    pub subject: String,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarEventSummary {
    pub id: String,
    pub summary: String,
    pub start: String,
    pub end: String,
}

fn parse_aware_datetime(s: &str) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(dt);
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f%z",
        "%Y-%m-%dT%H:%M:%S%z",
        "%Y%m%dT%H%M%S%z",
        "%Y%m%dT%H%M%S%.f%z",
    ] {
        if let Ok(dt) = chrono::DateTime::parse_from_str(s, fmt) {
            return Some(dt);
        }
    }
    None
}

fn parse_naive_datetime(s: &str) -> Option<(chrono::NaiveDateTime, bool)> {
    let is_utc = s.ends_with('Z') || s.ends_with('z');
    let trimmed = if is_utc { &s[..s.len() - 1] } else { s };
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y%m%dT%H%M%S%.f",
        "%Y%m%dT%H%M%S",
    ] {
        if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Some((ndt, is_utc));
        }
    }
    None
}

/// Converts RFC3339, ISO-8601 (including fractional seconds & non-colon offsets like `-0500`),
/// or compact ISO (`20261230T190000`) into Google Calendar Event-Edit URL format (`YYYYMMDDTHHMMSSZ` / `YYYYMMDDTHHMMSS` / `YYYYMMDD`).
pub fn normalize_calendar_compact(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(dt) = parse_aware_datetime(s) {
        return Some(dt.with_timezone(&chrono::Utc).format("%Y%m%dT%H%M%SZ").to_string());
    }
    if let Some((ndt, is_utc)) = parse_naive_datetime(s) {
        return Some(if is_utc {
            ndt.format("%Y%m%dT%H%M%SZ").to_string()
        } else {
            ndt.format("%Y%m%dT%H%M%S").to_string()
        });
    }
    for fmt in ["%Y-%m-%d", "%Y%m%d"] {
        if let Ok(d) = chrono::NaiveDate::parse_from_str(s, fmt) {
            return Some(d.format("%Y%m%d").to_string());
        }
    }
    None
}

/// Converts RFC3339, ISO-8601 with non-colon offset, or compact ISO (`20261230T190000`) into strict RFC3339 for Google Calendar REST v3.
pub fn normalize_calendar_rfc3339(raw: &str) -> Result<String> {
    let s = raw.trim();
    anyhow::ensure!(!s.is_empty(), "Saknar start-/sluttid för kalenderhändelse");
    if let Some(dt) = parse_aware_datetime(s) {
        return Ok(dt.to_rfc3339());
    }
    if let Some((ndt, is_utc)) = parse_naive_datetime(s) {
        if is_utc {
            return Ok(chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(ndt, chrono::Utc).to_rfc3339());
        }
        use chrono::TimeZone as _;
        if let Some(local) = chrono::Local.from_local_datetime(&ndt).earliest() {
            return Ok(local.to_rfc3339());
        }
    }
    anyhow::bail!("Ogiltig kalendertid '{s}' (använd RFC3339 t.ex. 2026-12-30T19:00:00+01:00 eller 20261230T190000)")
}

fn base64url_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((data.len() * 4).div_ceil(3));
    let mut i = 0;
    while i < data.len() {
        let b0 = data[i];
        let b1 = if i + 1 < data.len() { data[i + 1] } else { 0 };
        let b2 = if i + 2 < data.len() { data[i + 2] } else { 0 };
        let triple = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if i + 1 < data.len() {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        }
        if i + 2 < data.len() {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        }
        i += 3;
    }
    out
}

/// Builds an official Google Calendar pre-filled event URL (works immediately with Chrome sign-in!).
pub fn build_calendar_eventedit_url(
    title: &str,
    start_raw: Option<&str>,
    end_raw: Option<&str>,
    details: Option<&str>,
) -> String {
    let mut params: Vec<(&str, String)> = vec![("text", title.trim().to_string())];
    if let (Some(cs), Some(ce)) = (
        start_raw.and_then(normalize_calendar_compact),
        end_raw.and_then(normalize_calendar_compact),
    ) {
        params.push(("dates", format!("{cs}/{ce}")));
    }
    if let Some(d) = details.map(str::trim).filter(|s| !s.is_empty()) {
        params.push(("details", d.to_string()));
    }
    reqwest::Url::parse_with_params("https://calendar.google.com/calendar/u/0/r/eventedit", &params)
        .map(|u| u.to_string())
        .unwrap_or_else(|_| "https://calendar.google.com/calendar/u/0/r/eventedit".to_string())
}

/// Builds a Gmail search or inbox URL for Chrome CDP.
pub fn build_gmail_url(query: Option<&str>) -> String {
    match query.map(str::trim).filter(|q| !q.is_empty()) {
        Some(q) => {
            let encoded = reqwest::Url::parse_with_params("https://mail.google.com/mail/u/0/", &[("q", q)])
                .ok()
                .and_then(|u| u.query().and_then(|qs| qs.strip_prefix("q=")).map(str::to_string))
                .unwrap_or_else(|| q.replace(' ', "+"));
            format!("https://mail.google.com/mail/u/0/#search/{encoded}")
        }
        None => "https://mail.google.com/mail/u/0/#inbox".to_string(),
    }
}

/// Builds a properly percent-encoded Gmail compose URL for Chrome CDP via `reqwest::Url`.
pub fn build_gmail_compose_url(to: &str, subject: &str, body: &str) -> String {
    reqwest::Url::parse_with_params(
        "https://mail.google.com/mail/u/0/",
        &[
            ("view", "cm"),
            ("fs", "1"),
            ("to", to.trim()),
            ("su", subject.trim()),
            ("body", body.trim()),
        ],
    )
    .map(|u| u.to_string())
    .unwrap_or_else(|_| "https://mail.google.com/mail/u/0/?view=cm&fs=1".to_string())
}

/// Fast Gmail REST API list + snippet fetch (~120 ms when OAuth2 Bearer token is stored in DPAPI vault).
pub async fn gmail_api_list(
    http: &reqwest::Client,
    bearer_token: &str,
    query: Option<&str>,
    max_results: usize,
) -> Result<Vec<GmailSummary>> {
    let max_n = max_results.clamp(1, 10);
    let mut url = reqwest::Url::parse("https://gmail.googleapis.com/gmail/v1/users/me/messages")?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("maxResults", &max_n.to_string());
        if let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) {
            pairs.append_pair("q", q);
        }
    }
    let resp: serde_json::Value = http
        .get(url)
        .bearer_auth(bearer_token)
        .send()
        .await
        .context("Gmail API list failed")?
        .error_for_status()?
        .json()
        .await?;
    let mut items = Vec::new();
    for m in resp["messages"].as_array().into_iter().flatten().take(max_n) {
        let Some(id) = m["id"].as_str() else { continue };
        let detail_url = format!(
            "https://gmail.googleapis.com/gmail/v1/users/me/messages/{id}?format=metadata&metadataHeaders=From&metadataHeaders=Subject"
        );
        if let Ok(r) = http.get(&detail_url).bearer_auth(bearer_token).send().await
            && let Ok(v) = r.json::<serde_json::Value>().await
        {
            let mut from = String::new();
            let mut subject = String::new();
            for h in v["payload"]["headers"].as_array().into_iter().flatten() {
                match h["name"].as_str().unwrap_or("") {
                    "From" => from = h["value"].as_str().unwrap_or("").to_string(),
                    "Subject" => subject = h["value"].as_str().unwrap_or("").to_string(),
                    _ => {}
                }
            }
            items.push(GmailSummary {
                id: id.to_string(),
                from,
                subject,
                snippet: v["snippet"].as_str().unwrap_or("").to_string(),
            });
        }
    }
    Ok(items)
}

/// Creates a Gmail Draft (default) or sends directly if `send_immediately == true` via Gmail REST API.
pub async fn gmail_api_draft_or_send(
    http: &reqwest::Client,
    bearer_token: &str,
    to: &str,
    subject: &str,
    body: &str,
    send_immediately: bool,
) -> Result<String> {
    let clean_to = to.replace(['\r', '\n'], " ").trim().to_string();
    let clean_subj = subject.replace(['\r', '\n'], " ").trim().to_string();
    anyhow::ensure!(!clean_to.is_empty(), "Mottagare (to) saknas för Gmail");
    let raw_mime = format!(
        "To: {clean_to}\r\nSubject: {clean_subj}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{}",
        body.trim()
    );
    let encoded = base64url_encode(raw_mime.as_bytes());
    let (endpoint, payload, label) = if send_immediately {
        (
            "https://gmail.googleapis.com/gmail/v1/users/me/messages/send",
            serde_json::json!({ "raw": encoded }),
            "Skickade mail",
        )
    } else {
        (
            "https://gmail.googleapis.com/gmail/v1/users/me/drafts",
            serde_json::json!({ "message": { "raw": encoded } }),
            "Sparade Gmail-utkast",
        )
    };
    let resp = http
        .post(endpoint)
        .bearer_auth(bearer_token)
        .json(&payload)
        .send()
        .await?
        .error_for_status()?
        .json::<serde_json::Value>()
        .await?;
    Ok(format!(
        "{label} till {clean_to} ('{clean_subj}', id={})",
        resp["id"].as_str().unwrap_or("ok")
    ))
}

/// Lists upcoming Google Calendar events via REST API.
pub async fn calendar_api_list(
    http: &reqwest::Client,
    bearer_token: &str,
    days_ahead: i64,
) -> Result<Vec<CalendarEventSummary>> {
    let now = chrono::Utc::now();
    let end = now + chrono::Duration::days(days_ahead.clamp(1, 31));
    let now_iso = now.to_rfc3339();
    let end_iso = end.to_rfc3339();
    let url = reqwest::Url::parse_with_params(
        "https://www.googleapis.com/calendar/v3/calendars/primary/events",
        &[
            ("singleEvents", "true"),
            ("orderBy", "startTime"),
            ("maxResults", "15"),
            ("timeMin", &now_iso),
            ("timeMax", &end_iso),
        ],
    )?;
    let resp: serde_json::Value = http
        .get(url)
        .bearer_auth(bearer_token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let mut out = Vec::new();
    for ev in resp["items"].as_array().into_iter().flatten() {
        out.push(CalendarEventSummary {
            id: ev["id"].as_str().unwrap_or("").to_string(),
            summary: ev["summary"].as_str().unwrap_or("(Namnlös händelse)").to_string(),
            start: ev["start"]["dateTime"]
                .as_str()
                .or_else(|| ev["start"]["date"].as_str())
                .unwrap_or("")
                .to_string(),
            end: ev["end"]["dateTime"]
                .as_str()
                .or_else(|| ev["end"]["date"].as_str())
                .unwrap_or("")
                .to_string(),
        });
    }
    Ok(out)
}

/// Creates a Google Calendar event via REST API.
pub async fn calendar_api_create(
    http: &reqwest::Client,
    bearer_token: &str,
    title: &str,
    start_rfc3339: &str,
    end_rfc3339: &str,
    details: Option<&str>,
) -> Result<String> {
    let start_iso = normalize_calendar_rfc3339(start_rfc3339)?;
    let end_iso = normalize_calendar_rfc3339(end_rfc3339)?;
    let payload = serde_json::json!({
        "summary": title.trim(),
        "description": details.unwrap_or("").trim(),
        "start": { "dateTime": start_iso },
        "end": { "dateTime": end_iso },
    });
    let resp: serde_json::Value = http
        .post("https://www.googleapis.com/calendar/v3/calendars/primary/events")
        .bearer_auth(bearer_token)
        .json(&payload)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(format!(
        "Skapade kalenderhändelse '{}' ({})",
        title.trim(),
        resp["htmlLink"].as_str().unwrap_or("ok")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_url_and_base64url_encode_cleanly() {
        let u = build_calendar_eventedit_url(
            "CS2 Kväll med Tim",
            Some("20261230T190000"),
            Some("20261230T210000"),
            Some("Discord röstsamtal"),
        );
        assert!(u.starts_with("https://calendar.google.com/calendar/u/0/r/eventedit?text="));
        assert!(u.contains("dates=20261230T190000%2F20261230T210000"));
        assert_eq!(base64url_encode(b"Sol"), "U29s");
        assert!(build_gmail_url(Some("faktura")).contains("#search/faktura"));
    }

    #[test]
    fn calendar_rfc3339_and_compact_formats_normalize_cleanly() {
        let u_rfc = build_calendar_eventedit_url(
            "Standup",
            Some("2026-12-30T19:00:00+01:00"),
            Some("2026-12-30T20:00:00+01:00"),
            None,
        );
        assert!(u_rfc.contains("20261230T180000Z%2F20261230T190000Z"));
        // Fractional seconds & non-colon offsets normalize cleanly without corruption or silent offset loss!
        assert_eq!(normalize_calendar_compact("2026-12-30T19:00:00.000").as_deref(), Some("20261230T190000"));
        assert_eq!(normalize_calendar_compact("2026-12-30T19:00:00-0500").as_deref(), Some("20261231T000000Z"));
        assert!(normalize_calendar_compact("hello123T456789").is_none());
        let rfc_off = normalize_calendar_rfc3339("20261230T190000+0100").unwrap();
        assert_eq!(rfc_off, "2026-12-30T19:00:00+01:00");
        let rfc = normalize_calendar_rfc3339("20261230T190000").unwrap();
        assert!(rfc.starts_with("2026-12-30T19:00:00"));
        assert!(normalize_calendar_rfc3339("").is_err());
    }
}
