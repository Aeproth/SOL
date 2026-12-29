use crate::{redact_secrets_for_cloud, ChatMessage};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use reqwest::Client;
use serde_json::{json, Value};
use sol_types::{GeminiConfig, Language};
use std::fmt;
use std::time::{Duration, Instant};

/// Structured Gemini API error categories (NEVER contains or logs API keys!).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GeminiError {
    MissingApiKey,
    BudgetExceeded { used: u64, limit: u64 },
    AuthError { status: u16, message: String },
    BadRequest { model: String, status: u16, message: String },
    ModelUnavailable { model: String, status: u16, message: String },
    RateLimited { model: String, retry_after_ms: Option<u64>, message: String },
    TransientUnavailable { model: String, status: u16, message: String },
    Timeout { model: String, timeout_ms: u64 },
    Network { model: String, message: String },
    EmptyResponse { model: String, finish_reason: String, block_reason: Option<String> },
    MalformedResponse { model: String, message: String },
}

impl GeminiError {
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. }
                | Self::TransientUnavailable { .. }
                | Self::Timeout { .. }
                | Self::Network { .. }
        )
    }

    pub fn should_try_fallback_model(&self) -> bool {
        matches!(
            self,
            Self::ModelUnavailable { .. }
                | Self::RateLimited { .. }
                | Self::TransientUnavailable { .. }
                | Self::Timeout { .. }
                | Self::Network { .. }
        )
    }

    /// Clear, non-hallucinated spoken/display error notice so SOL never silently stays mute
    /// or fakes an unrelated answer when Gemini Cloud Brain fails.
    pub fn user_facing_message(&self, lang: Language) -> String {
        match (self, lang) {
            (Self::MissingApiKey, Language::Swedish) => {
                "Gemini-nyckeln saknas i valvet. Kör sol setup för att lägga in den.".into()
            }
            (Self::MissingApiKey, Language::English) => {
                "The Gemini API key is missing from the vault. Run sol setup to add it.".into()
            }
            (Self::BudgetExceeded { .. }, Language::Swedish) => {
                "Dagens token-tak för Gemini är nått.".into()
            }
            (Self::BudgetExceeded { .. }, Language::English) => {
                "Today's Gemini token budget limit has been reached.".into()
            }
            (Self::AuthError { .. }, Language::Swedish) => {
                "Gemini nekade API-nyckeln eller behörigheten. Kontrollera nyckeln i Google AI Studio.".into()
            }
            (Self::AuthError { .. }, Language::English) => {
                "Gemini rejected the API key or permissions. Check the key in Google AI Studio.".into()
            }
            (Self::RateLimited { .. }, Language::Swedish) => {
                "Gemini har tillfälligt slagit i hastighetsgränsen. Prova igen om en liten stund.".into()
            }
            (Self::RateLimited { .. }, Language::English) => {
                "Gemini temporarily hit its rate limit. Try again in a moment.".into()
            }
            (Self::TransientUnavailable { .. } | Self::ModelUnavailable { .. }, Language::Swedish) => {
                "Gemini är tillfälligt överbelastad just nu. Prova igen om några sekunder.".into()
            }
            (Self::TransientUnavailable { .. } | Self::ModelUnavailable { .. }, Language::English) => {
                "Gemini is temporarily overloaded right now. Try again in a few seconds.".into()
            }
            (Self::Timeout { .. } | Self::Network { .. }, Language::Swedish) => {
                "Fick inget svar från Gemini i tid. Kontrollera nätverket eller prova igen.".into()
            }
            (Self::Timeout { .. } | Self::Network { .. }, Language::English) => {
                "Gemini did not respond in time. Check the connection or try again.".into()
            }
            (Self::EmptyResponse { .. } | Self::MalformedResponse { .. } | Self::BadRequest { .. }, Language::Swedish) => {
                "Gemini gav inget giltigt svar på den frågan. Prova att formulera om den.".into()
            }
            (Self::EmptyResponse { .. } | Self::MalformedResponse { .. } | Self::BadRequest { .. }, Language::English) => {
                "Gemini did not return a valid answer for that request. Try phrasing it again.".into()
            }
        }
    }
}

impl fmt::Display for GeminiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingApiKey => write!(f, "Gemini API key missing"),
            Self::BudgetExceeded { used, limit } => {
                write!(f, "Gemini daily token budget exceeded ({used}/{limit})")
            }
            Self::AuthError { status, message } => {
                write!(f, "Gemini auth error HTTP {status}: {message}")
            }
            Self::BadRequest { model, status, message } => {
                write!(f, "Gemini bad request on '{model}' HTTP {status}: {message}")
            }
            Self::ModelUnavailable { model, status, message } => {
                write!(f, "Gemini model '{model}' unavailable HTTP {status}: {message}")
            }
            Self::RateLimited { model, message, .. } => {
                write!(f, "Gemini rate limited (429) on '{model}': {message}")
            }
            Self::TransientUnavailable { model, status, message } => {
                write!(f, "Gemini transient HTTP {status} on '{model}': {message}")
            }
            Self::Timeout { model, timeout_ms } => {
                write!(f, "Gemini request timed out after {timeout_ms} ms on '{model}'")
            }
            Self::Network { model, message } => {
                write!(f, "Gemini network error on '{model}': {message}")
            }
            Self::EmptyResponse { model, finish_reason, block_reason } => {
                write!(
                    f,
                    "Gemini returned empty text on '{model}' (finishReason={finish_reason}, blockReason={block_reason:?})"
                )
            }
            Self::MalformedResponse { model, message } => {
                write!(f, "Gemini malformed JSON response on '{model}': {message}")
            }
        }
    }
}

impl std::error::Error for GeminiError {}

#[derive(Debug, Clone)]
pub struct GeminiReply {
    pub text: String,
    pub model_used: String,
    pub total_tokens: u64,
    pub finish_reason: String,
    pub latency_ms: f64,
    pub retries_used: usize,
}

#[derive(Debug, Clone)]
pub struct GeminiFunctionCall {
    pub id: Option<String>,
    pub name: String,
    pub args: Value,
}

#[derive(Debug, Clone)]
pub enum GeminiAgentOutcome {
    Text(String),
    FunctionCalls {
        calls: Vec<GeminiFunctionCall>,
        /// Full verbatim candidate `content` object preserving `thoughtSignature` for multi-turn tool calls!
        raw_model_content: Value,
    },
}

#[derive(Debug, Clone)]
pub struct GeminiAgentStep {
    pub outcome: GeminiAgentOutcome,
    pub model_used: String,
    pub total_tokens: u64,
    pub finish_reason: String,
    pub first_token_ms: f64,
    pub latency_ms: f64,
    pub retries_used: usize,
}

/// Strips any accidental `models/` prefix and surrounding whitespace.
pub fn normalize_model_id(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix("models/")
        .unwrap_or(trimmed)
        .trim()
        .to_string()
}

/// Selects the official compatible `thinkingLevel` for Gemini 3.x / 4.x models.
/// Official Google Gemini API contract:
/// - `gemini-3.5-flash-lite`, `gemini-3.1-flash-lite`, `gemini-3.6-flash`, `gemini-3-flash-preview`,
///   `gemini-flash-lite-latest`: support `"MINIMAL"` (lowest voice latency, near-off thinking) & `"LOW"`.
/// - `gemini-3.8-flash`, `gemini-3.7-flash`, `gemini-4-*`: DO NOT support `"MINIMAL"` (returns HTTP 400);
///   use `"LOW"` for fast mode and `"MEDIUM"` for deep reasoning.
/// - Legacy `gemini-2.5-*`: `thinkingLevel` is unsupported (returns `None`; uses `thinkingBudget: 0` instead).
pub fn thinking_config_for_model(model: &str, thinking_off_in_fast_mode: bool, is_deep: bool) -> Option<Value> {
    let m = normalize_model_id(model).to_ascii_lowercase();
    if m.starts_with("gemini-2.5") {
        if thinking_off_in_fast_mode && !is_deep {
            return Some(json!({ "thinkingBudget": 0, "includeThoughts": false }));
        }
        return Some(json!({ "includeThoughts": false }));
    }
    let supports_minimal = m.contains("flash-lite")
        || m.starts_with("gemini-3.6-flash")
        || m.starts_with("gemini-3.5-flash")
        || m.starts_with("gemini-3-flash");
    let level = if !is_deep && thinking_off_in_fast_mode {
        if supports_minimal { "MINIMAL" } else { "LOW" }
    } else if is_deep {
        if supports_minimal { "LOW" } else { "MEDIUM" }
    } else {
        "LOW"
    };
    Some(json!({
        "thinkingLevel": level,
        "includeThoughts": false
    }))
}

/// Returns the deduplicated ordered list of configured Free-Tier Gemini models to try.
/// Never invents paid-only models or silently substitutes Ollama!
pub fn candidate_models_for_tier(cfg: &GeminiConfig, is_deep: bool) -> Vec<String> {
    let raw_order: [&str; 3] = if is_deep {
        [&cfg.deep_model, &cfg.balanced_model, &cfg.fast_model]
    } else {
        [&cfg.fast_model, &cfg.balanced_model, &cfg.deep_model]
    };
    let mut out = Vec::with_capacity(3);
    for m in raw_order {
        let norm = normalize_model_id(m);
        if !norm.is_empty() && !out.iter().any(|x| x == &norm) {
            out.push(norm);
        }
    }
    out
}

/// Normalizes multi-turn conversation history into strictly alternating Gemini `user` / `model` contents:
/// - Redacts secrets from every message before cloud egress.
/// - Skips empty/whitespace-only entries.
/// - Drops leading `"model"` turns (Gemini requires starting with `"user"`).
/// - Merges consecutive same-role turns (prevents HTTP 400 INVALID_ARGUMENT).
/// - Drops any dangling unanswered trailing `"user"` turn from a prior failed call before appending `user_msg`
///   so Gemini always answers the current question cleanly without stale leftovers.
pub fn build_gemini_contents(
    history: &[ChatMessage],
    user_msg: &str,
    inline_jpeg_b64: Option<&str>,
) -> Vec<Value> {
    // Keep up to 12 recent messages (6 full exchanges) for crisp, low-latency Gemini context while long-term memory lives in redb!
    let start = history.len().saturating_sub(12);
    let mut turns: Vec<(&'static str, String)> = Vec::new();
    for m in &history[start..] {
        let safe_txt = redact_secrets_for_cloud(&m.content);
        let trimmed = safe_txt.trim();
        if trimmed.is_empty() {
            continue;
        }
        let role: &'static str = if m.role == "assistant" || m.role == "model" {
            "model"
        } else {
            "user"
        };
        if turns.is_empty() && role == "model" {
            continue;
        }
        if let Some((last_role, last_txt)) = turns.last_mut()
            && *last_role == role
        {
            last_txt.push('\n');
            last_txt.push_str(trimmed);
            continue;
        }
        turns.push((role, trimmed.to_string()));
    }
    // Never leave an unanswered stale `user` turn immediately before the new `user_msg`!
    if turns.last().is_some_and(|(r, _)| *r == "user") {
        turns.pop();
    }

    let mut contents: Vec<Value> = turns
        .into_iter()
        .map(|(role, txt)| {
            json!({
                "role": role,
                "parts": [{ "text": txt }]
            })
        })
        .collect();

    let safe_user = redact_secrets_for_cloud(user_msg);
    let mut user_parts = vec![json!({ "text": safe_user.trim() })];
    if let Some(b64) = inline_jpeg_b64
        && !b64.is_empty()
    {
        user_parts.push(json!({
            "inline_data": {
                "mime_type": "image/jpeg",
                "data": b64
            }
        }));
    }
    contents.push(json!({
        "role": "user",
        "parts": user_parts
    }));
    contents
}

/// Converts SOL's OpenAI/Ollama tool schema array (`[{ "type": "function", "function": { ... } }]`)
/// into Gemini `v1beta` `tools: [{ "functionDeclarations": [...] }]` format.
pub fn convert_tools_to_gemini_declarations(ollama_tools: &Value) -> Option<Value> {
    let arr = ollama_tools.as_array()?;
    let mut decls = Vec::with_capacity(arr.len());
    for item in arr {
        let f = &item["function"];
        let Some(name) = f["name"].as_str() else {
            continue;
        };
        let desc = f["description"].as_str().unwrap_or("");
        let mut decl = json!({
            "name": name,
            "description": desc,
        });
        let params = &f["parameters"];
        let has_props = params["properties"]
            .as_object()
            .is_some_and(|m| !m.is_empty());
        if has_props {
            decl["parameters"] = params.clone();
        }
        decls.push(decl);
    }
    if decls.is_empty() {
        None
    } else {
        Some(json!([{ "functionDeclarations": decls }]))
    }
}

/// Builds the complete `v1beta/models/{model}:generateContent` JSON request body.
#[allow(clippy::too_many_arguments)]
pub fn build_generate_content_request(
    model: &str,
    system: &str,
    contents: &[Value],
    thinking_off_in_fast_mode: bool,
    is_deep: bool,
    temperature: f32,
    max_output_tokens: u32,
    gemini_tools: Option<&Value>,
) -> Value {
    let safe_sys = redact_secrets_for_cloud(system);
    let mut gen_cfg = json!({
        "temperature": temperature,
        "maxOutputTokens": max_output_tokens.max(256),
    });
    if let Some(tc) = thinking_config_for_model(model, thinking_off_in_fast_mode, is_deep) {
        gen_cfg["thinkingConfig"] = tc;
    }
    let mut body = json!({
        "contents": contents,
        "generationConfig": gen_cfg,
    });
    if !safe_sys.trim().is_empty() {
        body["system_instruction"] = json!({ "parts": [{ "text": safe_sys }] });
    }
    if let Some(tools) = gemini_tools {
        body["tools"] = tools.clone();
    }
    body
}

/// Extracts Google's structured error message from a non-2xx response body (never echoes secrets).
fn extract_api_error_message(body_text: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(body_text) {
        let status = v["error"]["status"].as_str().unwrap_or("");
        let msg = v["error"]["message"].as_str().unwrap_or("");
        if !msg.is_empty() {
            return if status.is_empty() {
                msg.chars().take(240).collect()
            } else {
                format!("{status}: {}", msg.chars().take(200).collect::<String>())
            };
        }
    }
    let trimmed = body_text.trim();
    if trimmed.is_empty() {
        "empty error body".into()
    } else {
        trimmed.chars().take(200).collect()
    }
}

/// Maps HTTP status + error body + optional `Retry-After` header into a typed `GeminiError`.
pub fn classify_http_error(
    model: &str,
    status: u16,
    body_text: &str,
    retry_after_secs: Option<u64>,
) -> GeminiError {
    let message = extract_api_error_message(body_text);
    match status {
        401 | 403 => GeminiError::AuthError { status, message },
        404 => GeminiError::ModelUnavailable {
            model: model.to_string(),
            status,
            message,
        },
        429 => GeminiError::RateLimited {
            model: model.to_string(),
            retry_after_ms: retry_after_secs.map(|s| s.saturating_mul(1000).min(2500)),
            message,
        },
        500 | 502 | 503 | 504 => GeminiError::TransientUnavailable {
            model: model.to_string(),
            status,
            message,
        },
        _ => GeminiError::BadRequest {
            model: model.to_string(),
            status,
            message,
        },
    }
}

/// Parses a `generateContent` JSON response for either visible text OR function calls.
/// Strictly ignores `"thought": true` parts and rejects empty / blocked responses!
pub fn parse_generate_content_response(
    model: &str,
    json: &Value,
) -> std::result::Result<(GeminiAgentOutcome, u64, String), GeminiError> {
    if !json.is_object() {
        return Err(GeminiError::MalformedResponse {
            model: model.to_string(),
            message: "top-level response is not a JSON object".into(),
        });
    }
    let total_tokens = json["usageMetadata"]["totalTokenCount"].as_u64().unwrap_or(0);
    let block_reason = json["promptFeedback"]["blockReason"]
        .as_str()
        .map(|s| s.to_string());

    let Some(candidate) = json["candidates"].as_array().and_then(|arr| arr.first()) else {
        return Err(GeminiError::EmptyResponse {
            model: model.to_string(),
            finish_reason: "NO_CANDIDATES".into(),
            block_reason,
        });
    };
    let finish_reason = candidate["finishReason"]
        .as_str()
        .unwrap_or("UNKNOWN")
        .to_string();
    let content = &candidate["content"];
    let Some(parts) = content["parts"].as_array() else {
        return Err(GeminiError::EmptyResponse {
            model: model.to_string(),
            finish_reason,
            block_reason,
        });
    };

    // 1. Check for function calls first (preserving raw `content` verbatim so `thoughtSignature` stays intact!)
    let mut fcalls = Vec::new();
    let mut visible_text = String::new();
    for part in parts {
        if part["thought"].as_bool() == Some(true) {
            continue;
        }
        if let Some(fc) = part.get("functionCall")
            && let Some(name) = fc["name"].as_str()
        {
            let id = fc
                .get("id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
            fcalls.push(GeminiFunctionCall {
                id,
                name: name.to_string(),
                args,
            });
            continue;
        }
        if let Some(txt) = part["text"].as_str() {
            visible_text.push_str(txt);
        }
    }

    if !fcalls.is_empty() {
        return Ok((
            GeminiAgentOutcome::FunctionCalls {
                calls: fcalls,
                raw_model_content: content.clone(),
            },
            total_tokens,
            finish_reason,
        ));
    }

    let trimmed = visible_text.trim().to_string();
    if trimmed.is_empty() {
        return Err(GeminiError::EmptyResponse {
            model: model.to_string(),
            finish_reason,
            block_reason,
        });
    }
    Ok((GeminiAgentOutcome::Text(trimmed), total_tokens, finish_reason))
}

/// Low-level single HTTP attempt against `{endpoint}/models/{model}:generateContent`.
async fn send_single_attempt(
    http: &Client,
    endpoint: &str,
    api_key: &str,
    model: &str,
    body: &Value,
    timeout_ms: u64,
) -> std::result::Result<(GeminiAgentOutcome, u64, String), GeminiError> {
    let ep = endpoint.trim_end_matches('/');
    let url = format!("{ep}/models/{model}:generateContent");
    let resp = http
        .post(&url)
        .header("x-goog-api-key", api_key)
        .timeout(Duration::from_millis(timeout_ms.max(1000)))
        .json(body)
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                GeminiError::Timeout {
                    model: model.to_string(),
                    timeout_ms,
                }
            } else {
                GeminiError::Network {
                    model: model.to_string(),
                    message: e.without_url().to_string(),
                }
            }
        })?;

    let status = resp.status();
    let retry_after_secs = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());

    let raw_body = resp.text().await.map_err(|e| GeminiError::Network {
        model: model.to_string(),
        message: format!("failed reading response body: {}", e.without_url()),
    })?;

    if !status.is_success() {
        return Err(classify_http_error(model, status.as_u16(), &raw_body, retry_after_secs));
    }

    let json: Value = serde_json::from_str(&raw_body).map_err(|e| GeminiError::MalformedResponse {
        model: model.to_string(),
        message: format!("invalid JSON: {e}"),
    })?;
    parse_generate_content_response(model, &json)
}

/// Executes a Gemini `generateContent` request with bounded retries on transient `503`/`429`/network/timeout
/// AND automatic Free-Tier fallback across configured models (e.g. `gemini-3.5-flash-lite` -> `gemini-3.1-flash-lite`).
/// Never logs or exposes `api_key`.
#[allow(clippy::too_many_arguments)]
pub async fn execute_gemini_with_retries(
    http: &Client,
    cfg: &GeminiConfig,
    api_key: &str,
    system: &str,
    contents: &[Value],
    is_deep: bool,
    temperature: f32,
    max_output_tokens: u32,
    gemini_tools: Option<&Value>,
    max_retries_per_model: usize,
    base_backoff_ms: u64,
) -> std::result::Result<GeminiAgentStep, GeminiError> {
    let key = api_key.trim();
    if key.is_empty() {
        return Err(GeminiError::MissingApiKey);
    }
    let models = candidate_models_for_tier(cfg, is_deep);
    if models.is_empty() {
        return Err(GeminiError::ModelUnavailable {
            model: String::new(),
            status: 400,
            message: "No Gemini models configured in [router.gemini]".into(),
        });
    }

    let t0 = Instant::now();
    let mut last_err: Option<GeminiError> = None;
    let mut total_retries = 0usize;

    for (m_idx, model) in models.iter().enumerate() {
        let body = build_generate_content_request(
            model,
            system,
            contents,
            cfg.thinking_off_in_fast_mode,
            is_deep,
            temperature,
            max_output_tokens,
            gemini_tools,
        );

        let attempts = max_retries_per_model + 1;
        for attempt in 0..attempts {
            match send_single_attempt(http, &cfg.endpoint, key, model, &body, cfg.timeout_ms).await {
                Ok((outcome, total_tokens, finish_reason)) => {
                    let lat = t0.elapsed().as_secs_f64() * 1000.0;
                    return Ok(GeminiAgentStep {
                        outcome,
                        model_used: model.clone(),
                        total_tokens,
                        finish_reason,
                        first_token_ms: lat,
                        latency_ms: lat,
                        retries_used: total_retries,
                    });
                }
                Err(err) => {
                    let retryable = err.is_retryable();
                    let can_retry_here = retryable && attempt + 1 < attempts;
                    tracing::warn!(
                        "[gemini] attempt {}/{} failed on {}: {} (retryable={}, fallback_avail={})",
                        attempt + 1,
                        attempts,
                        model,
                        err,
                        retryable,
                        m_idx + 1 < models.len()
                    );
                    if can_retry_here {
                        total_retries += 1;
                        let backoff_ms = match &err {
                            GeminiError::RateLimited { retry_after_ms: Some(ms), .. } => *ms,
                            _ => base_backoff_ms.saturating_mul(1u64 << attempt).min(2000),
                        };
                        tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                        last_err = Some(err);
                        continue;
                    }
                    let try_next_model = err.should_try_fallback_model() && m_idx + 1 < models.len();
                    last_err = Some(err);
                    if try_next_model {
                        total_retries += 1;
                        break;
                    }
                    return Err(last_err.unwrap());
                }
            }
        }
    }

    Err(last_err.unwrap_or(GeminiError::Network {
        model: models[0].clone(),
        message: "all configured Gemini models failed".into(),
    }))
}

/// Low-level single SSE streaming attempt against `{endpoint}/models/{model}:streamGenerateContent?alt=sse`.
/// Streams visible text deltas immediately to `on_text_delta` while accumulating verbatim `raw_parts`
/// (preserving `thoughtSignature` and `functionCall.id` for multi-turn tool calls!).
/// Returns `(outcome, total_tokens, finish_reason, first_token_ms, emitted_any_text)`.
async fn send_single_sse_attempt<F>(
    http: &Client,
    endpoint: &str,
    api_key: &str,
    model: &str,
    body: &Value,
    timeout_ms: u64,
    on_text_delta: &mut F,
) -> std::result::Result<(GeminiAgentOutcome, u64, String, f64), (GeminiError, bool)>
where
    F: FnMut(&str),
{
    let t0 = Instant::now();
    let ep = endpoint.trim_end_matches('/');
    let url = format!("{ep}/models/{model}:streamGenerateContent?alt=sse");
    let mut resp = http
        .post(&url)
        .header("x-goog-api-key", api_key)
        .timeout(Duration::from_millis(timeout_ms.max(1000)))
        .json(body)
        .send()
        .await
        .map_err(|e| {
            let err = if e.is_timeout() {
                GeminiError::Timeout {
                    model: model.to_string(),
                    timeout_ms,
                }
            } else {
                GeminiError::Network {
                    model: model.to_string(),
                    message: e.without_url().to_string(),
                }
            };
            (err, false)
        })?;

    let status = resp.status();
    let retry_after_secs = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());

    if !status.is_success() {
        let raw_body = resp.text().await.unwrap_or_default();
        return Err((classify_http_error(model, status.as_u16(), &raw_body, retry_after_secs), false));
    }

    let mut raw_buf: Vec<u8> = Vec::with_capacity(4096);
    let mut fcalls: Vec<GeminiFunctionCall> = Vec::new();
    let mut raw_parts: Vec<Value> = Vec::new();
    let mut visible_text = String::new();
    let mut total_tokens: u64 = 0;
    let mut finish_reason = "UNKNOWN".to_string();
    let mut block_reason: Option<String> = None;
    let mut first_token_ms: f64 = 0.0;
    let mut emitted_any_text = false;

    let mut process_sse_line = |line: &str| {
        let trimmed = line.trim();
        let Some(payload) = trimmed.strip_prefix("data:") else {
            return;
        };
        let payload = payload.trim();
        if payload.is_empty() || payload == "[DONE]" {
            return;
        }
        let Ok(ev) = serde_json::from_str::<Value>(payload) else {
            return;
        };
        if let Some(tt) = ev["usageMetadata"]["totalTokenCount"].as_u64() {
            total_tokens = total_tokens.max(tt);
        }
        if let Some(br) = ev["promptFeedback"]["blockReason"].as_str() {
            block_reason = Some(br.to_string());
        }
        if let Some(cand) = ev["candidates"].as_array().and_then(|a| a.first()) {
            if let Some(fr) = cand["finishReason"].as_str()
                && !fr.is_empty()
            {
                finish_reason = fr.to_string();
            }
            if let Some(parts) = cand["content"]["parts"].as_array() {
                for part in parts {
                    raw_parts.push(part.clone());
                    if part["thought"].as_bool() == Some(true) {
                        continue;
                    }
                    if let Some(fc) = part.get("functionCall")
                        && let Some(name) = fc["name"].as_str()
                    {
                        if first_token_ms == 0.0 {
                            first_token_ms = t0.elapsed().as_secs_f64() * 1000.0;
                        }
                        let id = fc
                            .get("id")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                        fcalls.push(GeminiFunctionCall {
                            id,
                            name: name.to_string(),
                            args,
                        });
                        continue;
                    }
                    if let Some(txt) = part["text"].as_str()
                        && !txt.is_empty()
                    {
                        if first_token_ms == 0.0 {
                            first_token_ms = t0.elapsed().as_secs_f64() * 1000.0;
                        }
                        visible_text.push_str(txt);
                        emitted_any_text = true;
                        on_text_delta(txt);
                    }
                }
            }
        }
    };

    loop {
        match resp.chunk().await {
            Ok(Some(bytes)) => {
                raw_buf.extend_from_slice(&bytes);
                while let Some(pos) = raw_buf.iter().position(|&b| b == b'\n') {
                    let line_bytes: Vec<u8> = raw_buf.drain(..=pos).collect();
                    let line = String::from_utf8_lossy(&line_bytes);
                    process_sse_line(&line);
                }
            }
            Ok(None) => break,
            Err(e) => {
                let err = if e.is_timeout() {
                    GeminiError::Timeout {
                        model: model.to_string(),
                        timeout_ms,
                    }
                } else {
                    GeminiError::Network {
                        model: model.to_string(),
                        message: format!("SSE stream interrupted: {}", e.without_url()),
                    }
                };
                return Err((err, emitted_any_text));
            }
        }
    }
    if !raw_buf.is_empty() {
        let tail = String::from_utf8_lossy(&raw_buf);
        process_sse_line(&tail);
    }

    if !fcalls.is_empty() {
        return Ok((
            GeminiAgentOutcome::FunctionCalls {
                calls: fcalls,
                raw_model_content: json!({
                    "role": "model",
                    "parts": raw_parts,
                }),
            },
            total_tokens,
            finish_reason,
            first_token_ms,
        ));
    }

    let trimmed = visible_text.trim().to_string();
    if trimmed.is_empty() {
        return Err((
            GeminiError::EmptyResponse {
                model: model.to_string(),
                finish_reason,
                block_reason,
            },
            emitted_any_text,
        ));
    }
    Ok((GeminiAgentOutcome::Text(trimmed), total_tokens, finish_reason, first_token_ms))
}

/// True SSE streaming Gemini step with bounded retries + Free-Tier model fallback BEFORE first text delta.
/// Enables OmniVoice CUDA to synthesize Sentence #1 in parallel while Gemini streams Sentence #2–#5!
#[allow(clippy::too_many_arguments)]
pub async fn stream_gemini_with_retries<F>(
    http: &Client,
    cfg: &GeminiConfig,
    api_key: &str,
    system: &str,
    contents: &[Value],
    is_deep: bool,
    temperature: f32,
    max_output_tokens: u32,
    gemini_tools: Option<&Value>,
    max_retries_per_model: usize,
    base_backoff_ms: u64,
    on_text_delta: &mut F,
) -> std::result::Result<GeminiAgentStep, GeminiError>
where
    F: FnMut(&str),
{
    let key = api_key.trim();
    if key.is_empty() {
        return Err(GeminiError::MissingApiKey);
    }
    let models = candidate_models_for_tier(cfg, is_deep);
    if models.is_empty() {
        return Err(GeminiError::ModelUnavailable {
            model: String::new(),
            status: 400,
            message: "No Gemini models configured in [router.gemini]".into(),
        });
    }

    let t0 = Instant::now();
    let mut last_err: Option<GeminiError> = None;
    let mut total_retries = 0usize;

    for (m_idx, model) in models.iter().enumerate() {
        let body = build_generate_content_request(
            model,
            system,
            contents,
            cfg.thinking_off_in_fast_mode,
            is_deep,
            temperature,
            max_output_tokens,
            gemini_tools,
        );

        let attempts = max_retries_per_model + 1;
        for attempt in 0..attempts {
            match send_single_sse_attempt(http, &cfg.endpoint, key, model, &body, cfg.timeout_ms, on_text_delta).await {
                Ok((outcome, total_tokens, finish_reason, first_token_ms)) => {
                    return Ok(GeminiAgentStep {
                        outcome,
                        model_used: model.clone(),
                        total_tokens,
                        finish_reason,
                        first_token_ms,
                        latency_ms: t0.elapsed().as_secs_f64() * 1000.0,
                        retries_used: total_retries,
                    });
                }
                Err((err, emitted_any)) => {
                    // Never retry & double-speak once tokens have already streamed to TTS!
                    if emitted_any {
                        return Err(err);
                    }
                    let retryable = err.is_retryable();
                    let can_retry_here = retryable && attempt + 1 < attempts;
                    tracing::warn!(
                        "[gemini-sse] attempt {}/{} failed on {}: {} (retryable={}, fallback_avail={})",
                        attempt + 1,
                        attempts,
                        model,
                        err,
                        retryable,
                        m_idx + 1 < models.len()
                    );
                    if can_retry_here {
                        total_retries += 1;
                        let backoff_ms = match &err {
                            GeminiError::RateLimited { retry_after_ms: Some(ms), .. } => *ms,
                            _ => base_backoff_ms.saturating_mul(1u64 << attempt).min(2000),
                        };
                        tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                        last_err = Some(err);
                        continue;
                    }
                    let try_next_model = err.should_try_fallback_model() && m_idx + 1 < models.len();
                    last_err = Some(err);
                    if try_next_model {
                        total_retries += 1;
                        break;
                    }
                    return Err(last_err.unwrap());
                }
            }
        }
    }

    Err(last_err.unwrap_or(GeminiError::Network {
        model: models[0].clone(),
        message: "all configured Gemini models failed".into(),
    }))
}

/// Outcome of a live streaming Gemini Text-to-Speech synthesis (`gemini-3.8-flash-lite-tts` / `gemini-3.8-flash-tts`).
/// Produces 24 kHz mono f32 PCM directly from raw `audio/l16` SSE chunks (0 MiB local GPU VRAM).
#[derive(Debug, Clone)]
pub struct GeminiTtsResult {
    pub pcm: Vec<f32>,
    pub ttfa_ms: f64,
    pub total_ms: f64,
    pub chunks: usize,
    pub model_used: String,
    pub voice_used: String,
    pub cancelled: bool,
}

#[allow(clippy::too_many_arguments)]
async fn send_single_gemini_tts_attempt<F>(
    http: &Client,
    endpoint: &str,
    api_key: &str,
    model: &str,
    voice_name: &str,
    style: &str,
    text: &str,
    timeout_ms: u64,
    on_pcm_chunk: &mut F,
) -> std::result::Result<GeminiTtsResult, (GeminiError, bool)>
where
    F: FnMut(&[f32]) -> bool,
{
    let t0 = Instant::now();
    let url = format!("{}/interactions", endpoint.trim_end_matches('/'));
    let mut content_obj = json!({
        "type": "text",
        "text": text,
    });
    if !style.trim().is_empty()
        && let Some(obj) = content_obj.as_object_mut()
    {
        obj.insert(
            "annotations".into(),
            json!([{
                "type": "speech_metadata",
                "style": style.trim(),
            }]),
        );
    }
    let body = json!({
        "model": model,
        "store": false,
        "input": [{
            "type": "user_input",
            "content": [content_obj],
        }],
        "response_format": { "type": "audio" },
        "generation_config": {
            "speech_config": [{ "voice": voice_name }],
        },
        "stream": true,
    });

    let mut resp = http
        .post(&url)
        .header("x-goog-api-key", api_key)
        .timeout(Duration::from_millis(timeout_ms.max(8_000)))
        .json(&body)
        .send()
        .await
        .map_err(|e| {
            let err = if e.is_timeout() {
                GeminiError::Timeout {
                    model: model.to_string(),
                    timeout_ms,
                }
            } else {
                GeminiError::Network {
                    model: model.to_string(),
                    message: e.without_url().to_string(),
                }
            };
            (err, false)
        })?;

    let status = resp.status();
    let retry_after_secs = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());

    if !status.is_success() {
        let raw_body = resp.text().await.unwrap_or_default();
        return Err((classify_http_error(model, status.as_u16(), &raw_body, retry_after_secs), false));
    }

    let mut raw_buf: Vec<u8> = Vec::with_capacity(8192);
    let mut pcm_out: Vec<f32> = Vec::with_capacity(48_000);
    let mut odd_byte: Option<u8> = None;
    let mut ttfa_ms = 0.0_f64;
    let mut chunks = 0usize;
    let mut emitted_any = false;
    let mut cancelled = false;
    let mut stream_err: Option<GeminiError> = None;

    loop {
        if cancelled || stream_err.is_some() {
            break;
        }
        match resp.chunk().await {
            Ok(Some(bytes)) => {
                raw_buf.extend_from_slice(&bytes);
                while let Some(pos) = raw_buf.iter().position(|&b| b == b'\n') {
                    let line_bytes: Vec<u8> = raw_buf.drain(..=pos).collect();
                    let trimmed = String::from_utf8_lossy(&line_bytes);
                    let trimmed = trimmed.trim();
                    let Some(payload) = trimmed.strip_prefix("data:") else {
                        continue;
                    };
                    let payload = payload.trim();
                    if payload.is_empty() || payload == "[DONE]" {
                        continue;
                    }
                    let Ok(ev) = serde_json::from_str::<Value>(payload) else {
                        continue;
                    };
                    if ev["event_type"].as_str() == Some("error") {
                        let msg = ev["error"]["message"]
                            .as_str()
                            .unwrap_or("Gemini TTS stream error")
                            .to_string();
                        stream_err = Some(GeminiError::Network {
                            model: model.to_string(),
                            message: msg,
                        });
                        break;
                    }
                    if ev["event_type"].as_str() == Some("step.delta")
                        && ev["delta"]["type"].as_str() == Some("audio")
                        && let Some(b64) = ev["delta"]["data"].as_str()
                        && !b64.is_empty()
                        && let Ok(decoded) = B64.decode(b64.as_bytes())
                    {
                        if !emitted_any && decoded.len() <= 4 && decoded.iter().all(|&b| b == 0) {
                            continue;
                        }
                        let mut pcm_bytes = Vec::with_capacity(decoded.len() + 1);
                        if let Some(b) = odd_byte.take() {
                            pcm_bytes.push(b);
                        }
                        pcm_bytes.extend_from_slice(&decoded);
                        if pcm_bytes.len() % 2 == 1 {
                            odd_byte = pcm_bytes.pop();
                        }
                        if pcm_bytes.is_empty() {
                            continue;
                        }
                        let mut chunk_f32 = Vec::with_capacity(pcm_bytes.len() / 2);
                        for &[b0, b1] in pcm_bytes.as_chunks::<2>().0 {
                            let s = i16::from_le_bytes([b0, b1]);
                            chunk_f32.push(s as f32 / 32768.0);
                        }
                        if !emitted_any {
                            ttfa_ms = t0.elapsed().as_secs_f64() * 1000.0;
                            emitted_any = true;
                        }
                        chunks += 1;
                        pcm_out.extend_from_slice(&chunk_f32);
                        if !on_pcm_chunk(&chunk_f32) {
                            cancelled = true;
                            break;
                        }
                    }
                }
            }
            Ok(None) => break,
            Err(e) => {
                let err = if e.is_timeout() {
                    GeminiError::Timeout {
                        model: model.to_string(),
                        timeout_ms,
                    }
                } else {
                    GeminiError::Network {
                        model: model.to_string(),
                        message: format!("Gemini TTS stream interrupted: {}", e.without_url()),
                    }
                };
                return Err((err, emitted_any));
            }
        }
    }

    if let Some(err) = stream_err {
        return Err((err, emitted_any));
    }
    if pcm_out.is_empty() && !cancelled {
        return Err((
            GeminiError::EmptyResponse {
                model: model.to_string(),
                finish_reason: "EMPTY_TTS_AUDIO".into(),
                block_reason: None,
            },
            false,
        ));
    }
    Ok(GeminiTtsResult {
        pcm: pcm_out,
        ttfa_ms,
        total_ms: t0.elapsed().as_secs_f64() * 1000.0,
        chunks,
        model_used: model.to_string(),
        voice_used: voice_name.to_string(),
        cancelled,
    })
}

/// Streams natural studio speech directly from Google Gemini (`gemini-3.8-flash-lite-tts` with automatic
/// fallback to `gemini-3.8-flash-tts`) as 24 kHz mono f32 PCM chunks with zero local GPU VRAM usage!
#[allow(clippy::too_many_arguments)]
pub async fn synthesize_gemini_tts_streaming<F>(
    http: &Client,
    endpoint: &str,
    api_key: &str,
    primary_model: &str,
    fallback_model: &str,
    voice_name: &str,
    style: &str,
    text: &str,
    timeout_ms: u64,
    on_pcm_chunk: &mut F,
) -> std::result::Result<GeminiTtsResult, GeminiError>
where
    F: FnMut(&[f32]) -> bool,
{
    let key = api_key.trim();
    if key.is_empty() {
        return Err(GeminiError::MissingApiKey);
    }
    let clean_text = text.trim();
    if clean_text.is_empty() {
        return Err(GeminiError::EmptyResponse {
            model: primary_model.to_string(),
            finish_reason: "EMPTY_INPUT".into(),
            block_reason: None,
        });
    }
    let voice = if voice_name.trim().is_empty() { "Sulafat" } else { voice_name.trim() };
    let mut models = Vec::with_capacity(2);
    if !primary_model.trim().is_empty() {
        models.push(primary_model.trim().to_string());
    }
    if !fallback_model.trim().is_empty() && !models.iter().any(|m| m == fallback_model.trim()) {
        models.push(fallback_model.trim().to_string());
    }
    if models.is_empty() {
        models.push("gemini-3.8-flash-lite-tts".to_string());
    }

    let mut last_err: Option<GeminiError> = None;
    for (idx, model) in models.iter().enumerate() {
        match send_single_gemini_tts_attempt(
            http,
            endpoint,
            key,
            model,
            voice,
            style,
            clean_text,
            timeout_ms,
            on_pcm_chunk,
        )
        .await
        {
            Ok(res) => return Ok(res),
            Err((err, emitted_any)) => {
                if emitted_any || !err.should_try_fallback_model() || idx + 1 >= models.len() {
                    return Err(err);
                }
                tracing::warn!(
                    "[gemini-tts] primary '{}' failed before audio ({}), falling back to '{}'",
                    model,
                    err,
                    models[idx + 1]
                );
                last_err = Some(err);
            }
        }
    }
    Err(last_err.unwrap_or(GeminiError::Network {
        model: models[0].clone(),
        message: "all Gemini TTS models failed".into(),
    }))
}

/// High-level text generation call using `execute_gemini_with_retries`.
#[allow(clippy::too_many_arguments)]
pub async fn generate_text_with_retries(
    http: &Client,
    cfg: &GeminiConfig,
    api_key: &str,
    system: &str,
    history: &[ChatMessage],
    user_msg: &str,
    is_deep: bool,
    max_output_tokens: u32,
) -> std::result::Result<GeminiReply, GeminiError> {
    let contents = build_gemini_contents(history, user_msg, None);
    let step = execute_gemini_with_retries(
        http,
        cfg,
        api_key,
        system,
        &contents,
        is_deep,
        0.5,
        max_output_tokens,
        None,
        1,   // 1 fast retry on primary before falling back to balanced_model (keeps voice latency tight!)
        350, // 350 ms backoff
    )
    .await?;

    match step.outcome {
        GeminiAgentOutcome::Text(text) => Ok(GeminiReply {
            text,
            model_used: step.model_used,
            total_tokens: step.total_tokens,
            finish_reason: step.finish_reason,
            latency_ms: step.latency_ms,
            retries_used: step.retries_used,
        }),
        GeminiAgentOutcome::FunctionCalls { .. } => Err(GeminiError::MalformedResponse {
            model: step.model_used,
            message: "unexpected functionCall on text-only request".into(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Tiny zero-dependency local HTTP/1.1 mock server for deterministic Gemini API testing.
    async fn spawn_mock_gemini<F>(handler: F) -> (String, tokio::task::JoinHandle<()>)
    where
        F: Fn(String, String) -> (u16, Vec<(String, String)>, String, u64) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handler = Arc::new(handler);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let h = handler.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 65536];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let first_line = req.lines().next().unwrap_or("").to_string();
                    let path = first_line.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let body = req.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
                    let (status, extra_headers, resp_body, delay_ms) = h(path, body);
                    if delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    }
                    let reason = match status {
                        200 => "OK",
                        400 => "Bad Request",
                        401 => "Unauthorized",
                        403 => "Forbidden",
                        404 => "Not Found",
                        429 => "Too Many Requests",
                        503 => "Service Unavailable",
                        _ => "Error",
                    };
                    let mut hdrs = String::new();
                    for (k, v) in extra_headers {
                        hdrs.push_str(&format!("{k}: {v}\r\n"));
                    }
                    let http_resp = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{hdrs}\r\n{resp_body}",
                        resp_body.len()
                    );
                    let _ = sock.write_all(http_resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        (format!("http://127.0.0.1:{}/v1beta", addr.port()), handle)
    }

    fn test_gemini_cfg(endpoint: String) -> GeminiConfig {
        GeminiConfig {
            enabled: true,
            endpoint,
            fast_model: "gemini-3.5-flash-lite".into(),
            balanced_model: "gemini-3.1-flash-lite".into(),
            deep_model: "gemini-3.8-flash".into(),
            thinking_off_in_fast_mode: true,
            context_caching: false,
            timeout_ms: 2000,
        }
    }

    #[test]
    fn model_routing_and_thinking_levels_match_official_contract() {
        let cfg = test_gemini_cfg("http://localhost/v1beta".into());
        assert_eq!(
            candidate_models_for_tier(&cfg, false),
            vec!["gemini-3.5-flash-lite", "gemini-3.1-flash-lite", "gemini-3.8-flash"]
        );
        assert_eq!(
            candidate_models_for_tier(&cfg, true),
            vec!["gemini-3.8-flash", "gemini-3.1-flash-lite", "gemini-3.5-flash-lite"]
        );

        // Flash-Lite supports MINIMAL; 3.8 Flash & 4 Hydrogen MUST use LOW (MINIMAL is HTTP 400!)
        assert_eq!(
            thinking_config_for_model("gemini-3.5-flash-lite", true, false).unwrap()["thinkingLevel"],
            "MINIMAL"
        );
        assert_eq!(
            thinking_config_for_model("models/gemini-3.1-flash-lite", true, false).unwrap()["thinkingLevel"],
            "MINIMAL"
        );
        assert_eq!(
            thinking_config_for_model("gemini-3.8-flash", true, false).unwrap()["thinkingLevel"],
            "LOW"
        );
        assert_eq!(
            thinking_config_for_model("gemini-4-hydrogen", true, false).unwrap()["thinkingLevel"],
            "LOW"
        );
    }

    #[test]
    fn request_serialization_enforces_alternating_roles_and_redacts_secrets() {
        let hist = vec![
            ChatMessage { role: "assistant".into(), content: "Leading model turn should drop".into() },
            ChatMessage { role: "user".into(), content: "First Q".into() },
            ChatMessage { role: "assistant".into(), content: "First A".into() },
            ChatMessage { role: "user".into(), content: "Stale unanswered Q".into() },
        ];
        let contents = build_gemini_contents(&hist, "What is the capital of Sweden? key=AIzaSy123456789012345678901234567890", None);
        assert_eq!(contents.len(), 3);
        assert_eq!(contents[0]["role"], "user");
        assert_eq!(contents[0]["parts"][0]["text"], "First Q");
        assert_eq!(contents[1]["role"], "model");
        assert_eq!(contents[1]["parts"][0]["text"], "First A");
        assert_eq!(contents[2]["role"], "user");
        let u_txt = contents[2]["parts"][0]["text"].as_str().unwrap();
        assert!(u_txt.contains("capital of Sweden"));
        assert!(!u_txt.contains("AIzaSy"));
    }

    #[test]
    fn response_parser_skips_thought_parts_and_rejects_empty_responses() {
        let with_thought = json!({
            "candidates": [{
                "finishReason": "STOP",
                "content": {
                    "role": "model",
                    "parts": [
                        { "thought": true, "text": "Internal hidden chain of thought..." },
                        { "text": "The capital of Sweden is Stockholm." }
                    ]
                }
            }],
            "usageMetadata": { "totalTokenCount": 42 }
        });
        let (out, toks, _) = parse_generate_content_response("gemini-3.5-flash-lite", &with_thought).unwrap();
        match out {
            GeminiAgentOutcome::Text(t) => assert_eq!(t, "The capital of Sweden is Stockholm."),
            _ => panic!("expected text"),
        }
        assert_eq!(toks, 42);

        // Thought-only or empty parts MUST fail as EmptyResponse (never succeed silently!)
        let thought_only = json!({
            "candidates": [{
                "finishReason": "MAX_TOKENS",
                "content": { "role": "model", "parts": [{ "thought": true, "text": "only thinking" }] }
            }]
        });
        assert!(matches!(
            parse_generate_content_response("gemini-3.5-flash-lite", &thought_only),
            Err(GeminiError::EmptyResponse { .. })
        ));

        // Safety block with no candidates MUST fail as EmptyResponse with block_reason
        let blocked = json!({ "promptFeedback": { "blockReason": "SAFETY" } });
        match parse_generate_content_response("gemini-3.5-flash-lite", &blocked) {
            Err(GeminiError::EmptyResponse { block_reason, .. }) => {
                assert_eq!(block_reason.as_deref(), Some("SAFETY"));
            }
            other => panic!("expected EmptyResponse, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn live_mock_success_auth_rate_limit_retry_fallback_timeout_and_malformed() {
        let http = Client::new();

        // 1. Success + verify request body has thinkingConfig
        let (ep_ok, h_ok) = spawn_mock_gemini(|path, body| {
            assert!(path.contains("gemini-3.5-flash-lite:generateContent"));
            let v: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(v["generationConfig"]["thinkingConfig"]["thinkingLevel"], "MINIMAL");
            (
                200,
                vec![],
                json!({
                    "candidates": [{"finishReason": "STOP", "content": {"role": "model", "parts": [{"text": "Stockholm is the capital of Sweden."}]}}],
                    "usageMetadata": {"totalTokenCount": 25}
                }).to_string(),
                0,
            )
        }).await;
        let ok_reply = generate_text_with_retries(
            &http,
            &test_gemini_cfg(ep_ok),
            "dummy-test-key",
            "Be concise.",
            &[],
            "What is the capital of Sweden?",
            false,
            512,
        )
        .await
        .unwrap();
        assert_eq!(ok_reply.text, "Stockholm is the capital of Sweden.");
        assert_eq!(ok_reply.model_used, "gemini-3.5-flash-lite");
        assert_eq!(ok_reply.total_tokens, 25);
        h_ok.abort();

        // 2. Authentication failure (401/403) MUST fail immediately without leaking key or falling back!
        let auth_hits = Arc::new(AtomicUsize::new(0));
        let auth_hits_c = auth_hits.clone();
        let (ep_auth, h_auth) = spawn_mock_gemini(move |_, _| {
            auth_hits_c.fetch_add(1, Ordering::SeqCst);
            (403, vec![], json!({"error": {"code": 403, "status": "PERMISSION_DENIED", "message": "API key invalid"}}).to_string(), 0)
        }).await;
        let secret = "SUPER_SECRET_SHOULD_NEVER_APPEAR";
        let auth_err = generate_text_with_retries(&http, &test_gemini_cfg(ep_auth), secret, "", &[], "Hi", false, 512)
            .await
            .unwrap_err();
        assert!(matches!(auth_err, GeminiError::AuthError { status: 403, .. }));
        assert!(!auth_err.to_string().contains(secret));
        assert_eq!(auth_hits.load(Ordering::SeqCst), 1, "Auth errors must not waste retries");
        h_auth.abort();

        // 3. Rate-limit (429) on attempt 1 -> succeeds on retry attempt 2!
        let rl_hits = Arc::new(AtomicUsize::new(0));
        let rl_hits_c = rl_hits.clone();
        let (ep_rl, h_rl) = spawn_mock_gemini(move |_, _| {
            let n = rl_hits_c.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                (429, vec![("Retry-After".into(), "0".into())], json!({"error": {"code": 429, "status": "RESOURCE_EXHAUSTED", "message": "rate limit"}}).to_string(), 0)
            } else {
                (200, vec![], json!({"candidates": [{"finishReason": "STOP", "content": {"role": "model", "parts": [{"text": "Recovered after 429."}]}}]}).to_string(), 0)
            }
        }).await;
        let rl_ok = execute_gemini_with_retries(&http, &test_gemini_cfg(ep_rl), "k", "", &build_gemini_contents(&[], "Hi", None), false, 0.5, 512, None, 1, 20)
            .await
            .unwrap();
        assert_eq!(rl_ok.retries_used, 1);
        assert!(matches!(rl_ok.outcome, GeminiAgentOutcome::Text(ref t) if t == "Recovered after 429."));
        h_rl.abort();

        // 4. Persistent 503 on primary (3.5-flash-lite) -> automatic Free-Tier fallback to balanced (3.1-flash-lite)!
        let (ep_fb, h_fb) = spawn_mock_gemini(|path, _| {
            if path.contains("gemini-3.5-flash-lite") {
                (503, vec![], json!({"error": {"code": 503, "status": "UNAVAILABLE", "message": "high demand"}}).to_string(), 0)
            } else {
                (200, vec![], json!({"candidates": [{"finishReason": "STOP", "content": {"role": "model", "parts": [{"text": "Stockholm via 3.1 fallback."}]}}]}).to_string(), 0)
            }
        }).await;
        let fb_ok = execute_gemini_with_retries(&http, &test_gemini_cfg(ep_fb), "k", "", &build_gemini_contents(&[], "Hi", None), false, 0.5, 512, None, 1, 10)
            .await
            .unwrap();
        assert_eq!(fb_ok.model_used, "gemini-3.1-flash-lite");
        assert!(matches!(fb_ok.outcome, GeminiAgentOutcome::Text(ref t) if t.contains("Stockholm")));
        h_fb.abort();

        // 5. Malformed JSON -> MalformedResponse error (not crash, not empty success)
        let (ep_bad, h_bad) = spawn_mock_gemini(|_, _| (200, vec![], "{not valid json".into(), 0)).await;
        let bad_err = execute_gemini_with_retries(&http, &test_gemini_cfg(ep_bad), "k", "", &build_gemini_contents(&[], "Hi", None), false, 0.5, 512, None, 0, 10)
            .await
            .unwrap_err();
        assert!(matches!(bad_err, GeminiError::MalformedResponse { .. }));
        h_bad.abort();

        // 6. Network timeout -> Timeout error cleanly returned
        let (ep_to, h_to) = spawn_mock_gemini(|_, _| (200, vec![], "{}".into(), 1800)).await;
        let mut to_cfg = test_gemini_cfg(ep_to);
        to_cfg.timeout_ms = 1000;
        to_cfg.balanced_model = String::new();
        to_cfg.deep_model = String::new();
        let to_err = execute_gemini_with_retries(&http, &to_cfg, "k", "", &build_gemini_contents(&[], "Hi", None), false, 0.5, 512, None, 0, 10)
            .await
            .unwrap_err();
        assert!(matches!(to_err, GeminiError::Timeout { .. }));
        h_to.abort();
    }

    #[tokio::test]
    async fn sse_streaming_handles_multibyte_utf8_chunks_thoughts_tool_calls_and_no_post_delta_retry() {
        let http = Client::new();

        // 1. Multi-chunk SSE stream with UTF-8 'å/ä/ö' split across TCP writes, thought part skipped,
        //    and retry-before-first-delta on HTTP 503!
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = hits.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let h_sse = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let n = hits_c.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 65536];
                    let _ = sock.read(&mut buf).await;
                    if n == 0 {
                        let b = r#"{"error":{"code":503,"status":"UNAVAILABLE","message":"transient"}}"#;
                        let r = format!("HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len());
                        let _ = sock.write_all(r.as_bytes()).await;
                        return;
                    }
                    let ev1 = format!(
                        "data: {}\n\n",
                        json!({"candidates":[{"content":{"role":"model","parts":[{"thought":true,"text":"hidden thought"},{"text":"Åhus och Malmö "}]}}]})
                    );
                    let ev2 = format!(
                        "data: {}\n\n",
                        json!({"candidates":[{"finishReason":"STOP","content":{"role":"model","parts":[{"text":"har sol över Österlen."}]}}],"usageMetadata":{"totalTokenCount":33}})
                    );
                    let payload = format!("{ev1}{ev2}");
                    let hdr = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", payload.len());
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    // Split right inside multi-byte UTF-8 character 'Å' (0xC3 0x85)!
                    let raw = payload.as_bytes();
                    let split_at = raw.windows(2).position(|w| w == [0xC3, 0x85]).unwrap() + 1;
                    let _ = sock.write_all(&raw[..split_at]).await;
                    let _ = sock.flush().await;
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    let _ = sock.write_all(&raw[split_at..]).await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        let mut cfg = test_gemini_cfg(format!("http://127.0.0.1:{}/v1beta", addr.port()));
        cfg.balanced_model = String::new();
        cfg.deep_model = String::new();
        let mut streamed = Vec::new();
        let step = stream_gemini_with_retries(
            &http,
            &cfg,
            "dummy-key",
            "Sys",
            &build_gemini_contents(&[], "Hej", None),
            false,
            0.4,
            256,
            None,
            1,
            10,
            &mut |d| streamed.push(d.to_string()),
        )
        .await
        .unwrap();
        assert_eq!(step.retries_used, 1, "503 before first delta should retry once");
        assert_eq!(step.total_tokens, 33);
        assert!(step.first_token_ms > 0.0);
        assert_eq!(streamed.concat(), "Åhus och Malmö har sol över Österlen.");
        assert!(matches!(step.outcome, GeminiAgentOutcome::Text(ref t) if t == "Åhus och Malmö har sol över Österlen."));
        h_sse.abort();

        // 2. SSE functionCall preserves `id` and `thoughtSignature` inside `raw_model_content`!
        let (ep_fc, h_fc) = spawn_mock_gemini(|path, _| {
            assert!(path.contains(":streamGenerateContent?alt=sse"));
            let ev = json!({
                "candidates": [{
                    "finishReason": "STOP",
                    "content": {
                        "role": "model",
                        "parts": [{
                            "thoughtSignature": "sig-abc-123",
                            "functionCall": { "id": "call-7", "name": "wiz_lights", "args": { "action": "off", "target": "desk" } }
                        }]
                    }
                }],
                "usageMetadata": { "totalTokenCount": 41 }
            });
            (200, vec![], format!("data: {ev}\n\n"), 0)
        }).await;
        let fc_step = stream_gemini_with_retries(
            &http,
            &test_gemini_cfg(ep_fc),
            "dummy-key",
            "Sys",
            &build_gemini_contents(&[], "Too bright at my desk", None),
            false,
            0.3,
            256,
            None,
            0,
            10,
            &mut |_| {},
        )
        .await
        .unwrap();
        match fc_step.outcome {
            GeminiAgentOutcome::FunctionCalls { calls, raw_model_content } => {
                assert_eq!(calls.len(), 1);
                assert_eq!(calls[0].id.as_deref(), Some("call-7"));
                assert_eq!(calls[0].name, "wiz_lights");
                assert_eq!(raw_model_content["parts"][0]["thoughtSignature"], "sig-abc-123");
            }
            _ => panic!("expected FunctionCalls"),
        }
        h_fc.abort();

        // 3. Stream drop AFTER emitting text delta MUST NOT retry and double-speak!
        let drop_hits = Arc::new(AtomicUsize::new(0));
        let drop_hits_c = drop_hits.clone();
        let drop_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let drop_addr = drop_listener.local_addr().unwrap();
        let h_drop = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = drop_listener.accept().await else { break };
                drop_hits_c.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 65536];
                    let _ = sock.read(&mut buf).await;
                    let ev = format!(
                        "data: {}\n\n",
                        json!({"candidates":[{"content":{"role":"model","parts":[{"text":"First sentence already spoken. "}]}}]})
                    );
                    // Claim huge Content-Length and abruptly drop socket mid-stream!
                    let hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 99999\r\nConnection: close\r\n\r\n";
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(ev.as_bytes()).await;
                    let _ = sock.flush().await;
                    drop(sock);
                });
            }
        });
        let drop_cfg = test_gemini_cfg(format!("http://127.0.0.1:{}/v1beta", drop_addr.port()));
        let mut seen_deltas = Vec::new();
        let drop_err = stream_gemini_with_retries(
            &http,
            &drop_cfg,
            "dummy-key",
            "Sys",
            &build_gemini_contents(&[], "Tell me a story", None),
            false,
            0.4,
            256,
            None,
            2,
            10,
            &mut |d| seen_deltas.push(d.to_string()),
        )
        .await
        .unwrap_err();
        assert!(matches!(drop_err, GeminiError::Network { .. }));
        assert_eq!(seen_deltas.len(), 1);
        assert_eq!(drop_hits.load(Ordering::SeqCst), 1, "MUST NOT retry after text delta already emitted!");
        h_drop.abort();
    }

    #[tokio::test]
    async fn gemini_tts_streaming_decodes_pcm_skips_zero_lead_handles_odd_bytes_and_barge_in() {
        let http = Client::new();
        let sample_bytes: Vec<u8> = [16384i16, -16384i16, 8192i16]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let zero_b64 = B64.encode([0u8, 0, 0, 0]);
        let part1_b64 = B64.encode(&sample_bytes[..3]);
        let part2_b64 = B64.encode(&sample_bytes[3..]);

        let (ep, h) = spawn_mock_gemini(move |path, body| {
            assert!(path.ends_with("/interactions"));
            let v: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(v["store"], false);
            assert_eq!(v["stream"], true);
            assert_eq!(v["generation_config"]["speech_config"][0]["voice"], "Sulafat");
            let sse = format!(
                "data: {}\n\ndata: {}\n\ndata: {}\n\n",
                json!({"event_type":"step.delta","delta":{"type":"audio","data":zero_b64}}),
                json!({"event_type":"step.delta","delta":{"type":"audio","data":part1_b64}}),
                json!({"event_type":"step.delta","delta":{"type":"audio","data":part2_b64}}),
            );
            (200, vec![], sse, 0)
        })
        .await;

        let mut streamed_chunks = Vec::new();
        let res = synthesize_gemini_tts_streaming(
            &http,
            &ep,
            "dummy-key",
            "gemini-3.8-flash-lite-tts",
            "gemini-3.8-flash-tts",
            "Sulafat",
            "warm and calm",
            "Hello Levi.",
            5000,
            &mut |c| {
                streamed_chunks.push(c.to_vec());
                true
            },
        )
        .await
        .unwrap();
        assert!(!res.cancelled);
        assert_eq!(res.pcm.len(), 3, "Must carry odd trailing byte across chunks cleanly");
        assert!((res.pcm[0] - 0.5).abs() < 1e-3);
        assert!((res.pcm[1] + 0.5).abs() < 1e-3);
        assert!((res.pcm[2] - 0.25).abs() < 1e-3);
        assert_eq!(res.chunks, 2, "Leading 4-byte zero chunk must be skipped");
        assert_eq!(streamed_chunks.len(), 2);

        let mut cancel_count = 0usize;
        let res_cancel = synthesize_gemini_tts_streaming(
            &http,
            &ep,
            "dummy-key",
            "gemini-3.8-flash-lite-tts",
            "",
            "Sulafat",
            "",
            "Hello Levi.",
            5000,
            &mut |_| {
                cancel_count += 1;
                false
            },
        )
        .await
        .unwrap();
        assert!(res_cancel.cancelled);
        assert_eq!(cancel_count, 1);
        h.abort();
    }
}
