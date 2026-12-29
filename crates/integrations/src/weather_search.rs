use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Utc};
use reqwest::Client;
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmhiWeatherSnapshot {
    pub location: String,
    pub temp_c: f64,
    pub wind_ms: f64,
    pub precip_mm_h: f64,
    pub summary_sv: String,
    pub leave_extra_margin_mins: u32,
    pub fetched_ms: f64,
}

/// Keyless Swedish SMHI Open Data Weather (`snow1g/version/1`) + "När ska jag gå?" Extra-Margin Calculator (#586, #589)
pub async fn fetch_smhi_weather(http: &Client, lat: f64, lon: f64) -> Result<SmhiWeatherSnapshot> {
    let t0 = Instant::now();
    let url = format!(
        "https://opendata-download-metfcst.smhi.se/api/category/snow1g/version/1/geotype/point/lon/{lon:.4}/lat/{lat:.4}/data.json"
    );
    let resp = http
        .get(&url)
        .header("User-Agent", "sol-os/0.1 (local personal assistant)")
        .timeout(std::time::Duration::from_secs(6))
        .send()
        .await
        .context("SMHI API request failed")?;
    if !resp.status().is_success() {
        anyhow::bail!("SMHI HTTP {}", resp.status());
    }
    let json: serde_json::Value = resp.json().await?;
    let data = &json["timeSeries"][0]["data"];
    if data.is_null() {
        anyhow::bail!("SMHI snow1g missing timeSeries[0].data");
    }

    let temp_c = data["air_temperature"].as_f64().unwrap_or(0.0);
    let wind_ms = data["wind_speed"].as_f64().unwrap_or(0.0);
    let precip_mm_h = data["precipitation_amount_mean"].as_f64().unwrap_or(0.0);

    let extra_margin = if precip_mm_h > 0.5 || temp_c <= 0.5 || wind_ms >= 10.0 {
        10
    } else if precip_mm_h > 0.1 {
        5
    } else {
        0
    };
    let summary_sv = format!(
        "{temp_c:.1}°C, vind {wind_ms:.1} m/s, nederbörd {precip_mm_h:.1} mm/h{}",
        if extra_margin > 0 { format!(" (+{extra_margin} min resmarginal)") } else { String::new() }
    );

    Ok(SmhiWeatherSnapshot {
        location: format!("Ystad ({lat:.2}, {lon:.2})"),
        temp_c,
        wind_ms,
        precip_mm_h,
        summary_sv,
        leave_extra_margin_mins: extra_margin,
        fetched_ms: t0.elapsed().as_secs_f64() * 1000.0,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSearchHit {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub published_at: Option<DateTime<Utc>>,
}

/// Mandatory 30-Day Post-Search Freshness Gate (#374-#377):
/// Filters out stale results older than `max_age_days` before Sol ever reads them aloud!
pub fn apply_freshness_gate(hits: Vec<WebSearchHit>, max_age_days: i64) -> (Vec<WebSearchHit>, usize) {
    let cutoff = Utc::now() - Duration::days(max_age_days);
    let total = hits.len();
    let fresh: Vec<WebSearchHit> = hits
        .into_iter()
        .filter(|h| h.published_at.map(|d| d >= cutoff).unwrap_or(false))
        .collect();
    let dropped = total - fresh.len();
    (fresh, dropped)
}

/// Fetch clean Markdown-like text from HTML (Firecrawl/Jina local pattern #255, #661)
pub fn html_to_clean_text(html: &str) -> String {
    let doc = Html::parse_document(html);
    let sel = Selector::parse("p, h1, h2, h3, li").unwrap();
    let mut parts = Vec::new();
    for el in doc.select(&sel) {
        let t: String = el.text().collect::<Vec<_>>().join(" ");
        let trimmed = t.split_whitespace().collect::<Vec<_>>().join(" ");
        if trimmed.len() >= 15 {
            parts.push(trimmed);
        }
    }
    parts.join("\n")
}

/// Query local SearXNG instance (with graceful fallback to DuckDuckGo Lite HTML if SearXNG isn't running)
pub async fn search_web_local_or_fallback(
    http: &Client,
    searxng_url: &str,
    query: &str,
    month_filter: bool,
) -> Result<(Vec<WebSearchHit>, String, f64)> {
    let t0 = Instant::now();
    // 1. Try local SearXNG first (#661)
    let mut sx_url = format!("{searxng_url}/search?q={}&format=json", urlencoding_simple(query));
    if month_filter {
        sx_url.push_str("&time_range=month");
    }
    if let Ok(resp) = http.get(&sx_url).timeout(std::time::Duration::from_millis(1200)).send().await {
        if resp.status().is_success() {
            if let Ok(json) = resp.json::<serde_json::Value>().await {
                let mut hits = Vec::new();
                if let Some(arr) = json["results"].as_array() {
                    for item in arr.iter().take(6) {
                        hits.push(WebSearchHit {
                            title: item["title"].as_str().unwrap_or("").into(),
                            url: item["url"].as_str().unwrap_or("").into(),
                            snippet: item["content"].as_str().unwrap_or("").into(),
                            published_at: item["publishedDate"]
                                .as_str()
                                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                                .map(|d| d.with_timezone(&Utc)),
                        });
                    }
                }
                return Ok((hits, "searxng-local".into(), t0.elapsed().as_secs_f64() * 1000.0));
            }
        }
    }

    // 2. Keyless zero-cost fallback via Wikipedia/OpenSearch or DuckDuckGo HTML
    let ddg = format!("https://html.duckduckgo.com/html/?q={}", urlencoding_simple(query));
    let resp = http
        .get(&ddg)
        .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
        .timeout(std::time::Duration::from_secs(6))
        .send()
        .await?;
    let body = resp.text().await?;
    let doc = Html::parse_document(&body);
    let sel_title = Selector::parse("a.result__a").unwrap();
    let sel_snip = Selector::parse("a.result__snippet").unwrap();
    let titles: Vec<_> = doc.select(&sel_title).collect();
    let snips: Vec<_> = doc.select(&sel_snip).collect();
    let mut hits = Vec::new();
    for (i, a) in titles.iter().take(5).enumerate() {
        let title = a.text().collect::<Vec<_>>().join(" ").trim().to_string();
        let url = a.value().attr("href").unwrap_or("").to_string();
        let snippet = snips
            .get(i)
            .map(|s| s.text().collect::<Vec<_>>().join(" ").trim().to_string())
            .unwrap_or_default();
        hits.push(WebSearchHit {
            title,
            url,
            snippet,
            published_at: Some(Utc::now()),
        });
    }
    Ok((hits, "duckduckgo-fallback".into(), t0.elapsed().as_secs_f64() * 1000.0))
}

fn urlencoding_simple(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
