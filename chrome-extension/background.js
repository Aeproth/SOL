// SOL Browser Bridge — Manifest V3 Background Worker (#669, #671, #672)
// Connects to local sol.exe WebSocket / Native Messaging with zero cloud dependency.

const LOCAL_WS_URL = "ws://127.0.0.1:8080/ws/chrome-bridge";
let ws = null;
let reconnectTimer = null;

function connect() {
  try {
    ws = new WebSocket(LOCAL_WS_URL);
    ws.onopen = () => {
      pushActiveTab();
    };
    ws.onmessage = async (event) => {
      try {
        const msg = JSON.parse(event.data);
        if (msg.cmd === "get_active_tab") {
          await pushActiveTab();
        } else if (msg.cmd === "list_tabs") {
          const tabs = await chrome.tabs.query({});
          ws.send(JSON.stringify({
            type: "tabs_list",
            request_id: msg.request_id,
            tabs: tabs.map(t => ({ id: t.id, title: t.title, url: t.url, active: t.active, windowId: t.windowId }))
          }));
        } else if (msg.cmd === "close_tabs" && Array.isArray(msg.tab_ids)) {
          await chrome.tabs.remove(msg.tab_ids);
          ws.send(JSON.stringify({ type: "ack", request_id: msg.request_id, ok: true }));
        }
      } catch (_) {}
    };
    ws.onclose = () => scheduleReconnect();
    ws.onerror = () => scheduleReconnect();
  } catch (_) {
    scheduleReconnect();
  }
}

function scheduleReconnect() {
  if (reconnectTimer) return;
  reconnectTimer = setTimeout(() => {
    reconnectTimer = null;
    connect();
  }, 3000);
}

async function pushActiveTab() {
  if (!ws || ws.readyState !== WebSocket.OPEN) return;
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  if (!tab || !tab.id) return;
  let pageData = { text: "", selection: "", json_ld: [] };
  try {
    pageData = await chrome.tabs.sendMessage(tab.id, { cmd: "extract_context" });
  } catch (_) {}
  ws.send(JSON.stringify({
    type: "active_tab_context",
    url: tab.url || "",
    title: tab.title || "",
    selection: pageData?.selection || "",
    text_snippet: (pageData?.text || "").slice(0, 8000),
    json_ld: pageData?.json_ld || []
  }));
}

chrome.tabs.onActivated.addListener(() => pushActiveTab());
chrome.tabs.onUpdated.addListener((_, info) => {
  if (info.status === "complete") pushActiveTab();
});

connect();
