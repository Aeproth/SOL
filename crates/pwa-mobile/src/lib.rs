pub mod plan_board;

use anyhow::Result;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Json};
use axum::routing::{get, post};
use axum::Router;
use cognitive_router::CognitiveRouter;
use integrations::WizController;
use parking_lot::RwLock;
use qrcode::QrCode;
use rand::RngExt;
use serde::{Deserialize, Serialize};
use sol_types::{ActiveWindowContext, Language, PersonalitySliders, SpeakerIdentity};
use std::path::PathBuf;
use std::sync::Arc;
use tower_http::cors::CorsLayer;

pub struct PwaAppState {
    pub router: Arc<CognitiveRouter>,
    pub wiz: Option<Arc<WizController>>,
    pub pin_token: String,
    pub workspace_root: PathBuf,
    pub active_chrome_tab: RwLock<serde_json::Value>,
    pub mobile_handoff_notes: RwLock<Vec<String>>,
    pub ui_state: RwLock<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
pub struct ChatReq {
    pub text: String,
    #[serde(default)]
    pub lang: Option<String>,
    #[serde(default)]
    pub guest_name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct WizReq {
    pub target: String,
    #[serde(default)]
    pub scene: Option<String>,
    #[serde(default)]
    pub on: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct StatusResp {
    pub assistant: String,
    pub ollama_profile: String,
    pub sliders: PersonalitySliders,
    pub incognito: bool,
    pub air_gap: bool,
    pub wiz_bulbs: usize,
    pub handoff_notes: Vec<String>,
}

pub fn generate_session_pin() -> String {
    let mut rng = rand::rng();
    let code: u32 = rng.random_range(100_000..999_999);
    format!("{code}")
}

pub fn render_terminal_qr(url: &str) -> String {
    if let Ok(code) = QrCode::new(url.as_bytes()) {
        code.render::<char>()
            .quiet_zone(false)
            .module_dimensions(2, 1)
            .build()
    } else {
        url.to_string()
    }
}

fn check_pin(headers: &HeaderMap, expected: &str) -> bool {
    headers
        .get("x-sol-pin")
        .and_then(|v| v.to_str().ok())
        .map(|s| s == expected)
        .unwrap_or(false)
}

pub fn build_pwa_router(state: Arc<PwaAppState>) -> Router {
    Router::new()
        .route("/", get(serve_pwa_html))
        .route("/plan", get(serve_plan_board_html))
        .route("/manifest.json", get(serve_manifest))
        .route("/api/health", get(health_handler))
        .route("/api/ui-state", get(ui_state_handler))
        .route("/api/status", get(status_handler))
        .route("/api/chat", post(chat_handler))
        .route("/api/personality", post(personality_handler))
        .route("/api/wiz", post(wiz_handler))
        .route("/api/handoff", post(handoff_handler))
        .route("/ws/chrome-bridge", get(chrome_ws_handler))
        .layer(CorsLayer::permissive())
        .with_state(state)
}

async fn serve_plan_board_html() -> Html<&'static str> {
    Html(plan_board::PLAN_BOARD_HTML)
}

async fn health_handler() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "ok": true, "service": "sol-os-pwa", "third_party_cloud": false }))
}

async fn ui_state_handler(State(st): State<Arc<PwaAppState>>) -> Json<serde_json::Value> {
    Json(st.ui_state.read().clone())
}

async fn status_handler(State(st): State<Arc<PwaAppState>>, headers: HeaderMap) -> impl IntoResponse {
    if !check_pin(&headers, &st.pin_token) {
        return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error":"Invalid X-Sol-Pin"}))).into_response();
    }
    let resp = StatusResp {
        assistant: "Sol".into(),
        ollama_profile: st.router.active_ollama_profile_summary(),
        sliders: st.router.persona_cfg.read().sliders,
        incognito: false,
        air_gap: st.router.config.read().general.air_gap_offline,
        wiz_bulbs: st.wiz.as_ref().map(|w| w.devices.bulbs.len()).unwrap_or(0),
        handoff_notes: st.mobile_handoff_notes.read().clone(),
    };
    Json(resp).into_response()
}

async fn chat_handler(
    State(st): State<Arc<PwaAppState>>,
    headers: HeaderMap,
    Json(req): Json<ChatReq>,
) -> impl IntoResponse {
    if !check_pin(&headers, &st.pin_token) {
        return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error":"Invalid X-Sol-Pin"}))).into_response();
    }
    let speaker = match req.guest_name {
        Some(name) => SpeakerIdentity::Guest { name, session_id: uuid::Uuid::new_v4() },
        None => SpeakerIdentity::Owner,
    };
    let lang = match req.lang.as_deref().and_then(Language::from_code) {
        Some(explicit) => explicit,
        None if speaker.is_guest() => st.router.active_language(),
        None => st.router.resolve_turn_language(&req.text).0,
    };
    match st
        .router
        .handle_turn(&req.text, &speaker, lang, &ActiveWindowContext::default(), true)
        .await
    {
        Ok((resp, _)) => Json(resp).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({"error": e.to_string()}))).into_response(),
    }
}

async fn personality_handler(
    State(st): State<Arc<PwaAppState>>,
    headers: HeaderMap,
    Json(mut sliders): Json<PersonalitySliders>,
) -> impl IntoResponse {
    if !check_pin(&headers, &st.pin_token) {
        return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error":"Invalid X-Sol-Pin"}))).into_response();
    }
    sliders.clamp_all();
    {
        let mut p = st.router.persona_cfg.write();
        p.sliders = sliders;
        let _ = p.save_to(st.workspace_root.join("config/persona_config.toml"));
    }
    Json(serde_json::json!({"ok": true, "sliders": sliders})).into_response()
}

async fn wiz_handler(
    State(st): State<Arc<PwaAppState>>,
    headers: HeaderMap,
    Json(req): Json<WizReq>,
) -> impl IntoResponse {
    if !check_pin(&headers, &st.pin_token) {
        return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error":"Invalid X-Sol-Pin"}))).into_response();
    }
    let Some(wiz) = &st.wiz else {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(serde_json::json!({"error":"WiZ disabled"}))).into_response();
    };
    if let Some(sc) = &req.scene {
        match wiz.apply_scene(&req.target, sc).await {
            Ok(res) => return Json(serde_json::json!({"ok": true, "updated": res})).into_response(),
            Err(e) => return (StatusCode::BAD_REQUEST, Json(serde_json::json!({"error": e.to_string()}))).into_response(),
        }
    }
    let state_on = req.on.unwrap_or(true);
    let mut updated = Vec::new();
    for b in &wiz.devices.bulbs {
        if req.target == "all" || b.name == req.target {
            if let Ok(rtt) = wiz.set_pilot(&b.ip, serde_json::json!({"state": state_on})).await {
                updated.push(format!("{} ({:.1}ms)", b.name, rtt));
            }
        }
    }
    Json(serde_json::json!({"ok": true, "updated": updated})).into_response()
}

async fn handoff_handler(
    State(st): State<Arc<PwaAppState>>,
    headers: HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> impl IntoResponse {
    if !check_pin(&headers, &st.pin_token) {
        return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error":"Invalid X-Sol-Pin"}))).into_response();
    }
    let note = payload["note"].as_str().unwrap_or("").to_string();
    if !note.is_empty() {
        st.mobile_handoff_notes.write().push(note.clone());
    }
    Json(serde_json::json!({"ok": true, "handoff_received": note})).into_response()
}

async fn chrome_ws_handler(ws: WebSocketUpgrade, State(st): State<Arc<PwaAppState>>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_chrome_socket(socket, st))
}

async fn handle_chrome_socket(mut socket: WebSocket, st: Arc<PwaAppState>) {
    while let Some(Ok(msg)) = socket.recv().await {
        if let Message::Text(txt) = msg {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&txt) {
                *st.active_chrome_tab.write() = val;
            }
        }
    }
}

async fn serve_manifest() -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "name": "Sol — Personal AI",
        "short_name": "Sol",
        "start_url": "/",
        "display": "standalone",
        "background_color": "#0d0e11",
        "theme_color": "#0d0e11"
    }))
}

async fn serve_pwa_html() -> Html<&'static str> {
    Html(r#"<!doctype html><html lang="sv"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><link rel="manifest" href="/manifest.json"><title>Sol</title>
<style>
body{margin:0;background:#0d0e11;color:#eef0f4;font-family:-apple-system,BlinkMacSystemFont,Inter,system-ui,sans-serif;display:flex;justify-content:center;padding:20px}
.card{width:100%;max-width:460px;background:rgba(28,30,36,.78);backdrop-filter:blur(24px);border:1px solid rgba(255,255,255,.1);border-radius:24px;padding:20px;box-shadow:0 24px 60px rgba(0,0,0,.5)}
.orb{width:36px;height:36px;border-radius:50%;background:radial-gradient(circle at 30% 30%,#fff,#f5b978 45%,#6a7cff);box-shadow:0 0 24px rgba(245,185,120,.35)}
.row{display:flex;align-items:center;gap:12px}
input,button{border-radius:14px;border:1px solid rgba(255,255,255,.12);background:rgba(255,255,255,.06);color:#fff;padding:10px 14px;font-size:14px}
button{cursor:pointer;background:rgba(255,255,255,.12)} button:hover{background:rgba(255,255,255,.2)}
.log{margin-top:14px;min-height:110px;max-height:260px;overflow:auto;font-size:14px;line-height:1.5;color:#cfd4df}
</style></head><body><div class="card">
<div class="row"><div class="orb"></div><div><strong>Sol</strong><div style="font-size:12px;color:#8e95a5">Lokal Direct PWA · 0 tredje part</div></div></div>
<div style="margin-top:14px" class="row"><input id="pin" placeholder="PIN-kod" style="width:110px"><input id="msg" placeholder="Prata eller skriv med Sol..." style="flex:1"><button onclick="send()">Skicka</button></div>
<div style="margin-top:10px" class="row"><button onclick="wiz('focus')">Fokusljus</button><button onclick="wiz('date_mys')">Mys</button><button onclick="wiz('late_night')">Natt</button></div>
<div class="log" id="log">Ansluten lokalt via LAN/Tailscale.</div>
</div><script>
const p=new URLSearchParams(location.search).get('pin'); if(p) document.getElementById('pin').value=p;
async function send(){const pin=document.getElementById('pin').value;const text=document.getElementById('msg').value;if(!text)return;
document.getElementById('msg').value='';const log=document.getElementById('log');log.innerHTML+='<div><b>Du:</b> '+text+'</div>';
const r=await fetch('/api/chat',{method:'POST',headers:{'Content-Type':'application/json','X-Sol-Pin':pin},body:JSON.stringify({text})});
const d=await r.json();log.innerHTML+='<div><b>Sol:</b> '+(d.display_markdown||d.error)+'</div>';log.scrollTop=log.scrollHeight;}
async function wiz(scene){const pin=document.getElementById('pin').value;
await fetch('/api/wiz',{method:'POST',headers:{'Content-Type':'application/json','X-Sol-Pin':pin},body:JSON.stringify({target:'all',scene})});}
</script></body></html>"#)
}

pub async fn serve_pwa(bind: &str, state: Arc<PwaAppState>) -> Result<()> {
    let app = build_pwa_router(state);
    let listener = tokio::net::TcpListener::bind(bind).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
