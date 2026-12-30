//! Interactive Visual Planning, Structure Flowchart, Mail Digest & Dayflow Board
//! Served locally at `http://127.0.0.1:8080/plan` (0 external CDNs, 100% local, PIN-authenticated).

pub const PLAN_BOARD_HTML: &str = r##"<!DOCTYPE html>
<html lang="sv">
<head>
<meta charset="utf-8"/>
<meta name="viewport" content="width=device-width, initial-scale=1"/>
<title>Sol — Visuell Dagsplan & Struktur</title>
<style>
  :root {
    --bg: #0d0f13;
    --surface: #14171e;
    --raised: #1b1f29;
    --border: rgba(255,255,255,0.08);
    --text: #f2f4f8;
    --muted: #9aa2b2;
    --solar: #e8a85a;
    --blue: #7cb7f5;
    --green: #7cd4a8;
    --purple: #b794f4;
    --red: #f27474;
  }
  * { box-sizing: border-box; }
  body {
    margin: 0; font-family: "Segoe UI", system-ui, -apple-system, sans-serif;
    background: var(--bg); color: var(--text); min-height: 100vh;
  }
  header {
    display: flex; align-items: center; justify-content: space-between; flex-wrap: wrap; gap: 12px;
    padding: 16px 24px; border-bottom: 1px solid var(--border); background: var(--surface);
    position: sticky; top: 0; z-index: 10;
  }
  .brand { display: flex; align-items: center; gap: 10px; }
  .dot { width: 12px; height: 12px; border-radius: 50%; background: var(--solar); box-shadow: 0 0 12px rgba(232,168,90,0.55); }
  h1 { margin: 0; font-size: 16px; font-weight: 600; letter-spacing: 0.2px; }
  .sub { font-size: 12px; color: var(--muted); }
  .tabs { display: flex; gap: 6px; flex-wrap: wrap; }
  .tab {
    border: 1px solid var(--border); background: var(--raised); color: var(--muted);
    padding: 7px 13px; border-radius: 9px; font-size: 12.5px; cursor: pointer; font-weight: 500;
  }
  .tab.active { background: var(--solar); color: #111318; border-color: transparent; font-weight: 600; }
  .wrap { max-width: 1180px; margin: 0 auto; padding: 20px 24px 96px; }
  .hero {
    display: grid; grid-template-columns: 1fr auto; gap: 18px; align-items: center;
    background: var(--surface); border: 1px solid var(--border); border-radius: 14px; padding: 18px 20px; margin-bottom: 18px;
  }
  .hero h2 { margin: 0 0 4px; font-size: 19px; }
  .hero p { margin: 0; color: var(--muted); font-size: 13px; }
  .pbar-wrap { width: 240px; }
  .pbar-top { display: flex; justify-content: space-between; font-size: 12px; color: var(--muted); margin-bottom: 6px; }
  .pbar { height: 8px; border-radius: 99px; background: var(--raised); overflow: hidden; }
  .pbar-fill { height: 100%; background: linear-gradient(90deg, var(--solar), var(--green)); transition: width 0.25s ease; }
  .timer-pill {
    display: inline-flex; align-items: center; gap: 8px; margin-top: 10px;
    background: rgba(232,168,90,0.12); border: 1px solid rgba(232,168,90,0.35);
    padding: 6px 11px; border-radius: 99px; font-size: 12px; color: var(--solar);
  }
  .btn {
    border: 1px solid var(--border); background: var(--raised); color: var(--text);
    padding: 6px 12px; border-radius: 8px; font-size: 12px; cursor: pointer;
  }
  .btn:hover { border-color: rgba(255,255,255,0.22); }
  .btn-solar { background: var(--solar); color: #111318; border: none; font-weight: 600; }
  .section { display: none; }
  .section.active { display: block; }
  .timeline { display: flex; flex-direction: column; gap: 10px; }
  .block {
    display: grid; grid-template-columns: 108px 1fr auto; gap: 14px; align-items: center;
    background: var(--surface); border: 1px solid var(--border); border-left: 4px solid var(--solar);
    border-radius: 12px; padding: 12px 16px; cursor: pointer; transition: transform 0.12s ease, border-color 0.15s;
  }
  .block:hover { transform: translateX(2px); border-color: rgba(255,255,255,0.16); }
  .block.cat-mail { border-left-color: var(--blue); }
  .block.cat-meeting { border-left-color: var(--purple); }
  .block.cat-break { border-left-color: var(--green); }
  .block.cat-game { border-left-color: #f472b6; }
  .block.done { opacity: 0.58; }
  .block.done .b-title { text-decoration: line-through; }
  .b-time { font-family: ui-monospace, Consolas, monospace; font-size: 12.5px; color: var(--muted); }
  .b-title { font-size: 14px; font-weight: 600; }
  .b-notes { font-size: 12px; color: var(--muted); margin-top: 2px; }
  .badge {
    display: inline-block; padding: 2px 8px; border-radius: 99px; font-size: 11px; font-weight: 600;
    background: var(--raised); color: var(--muted); margin-left: 6px;
  }
  .badge.P1 { background: rgba(242,116,116,0.18); color: var(--red); }
  .badge.P2 { background: rgba(232,168,90,0.18); color: var(--solar); }
  .badge.P3 { background: rgba(124,183,245,0.16); color: var(--blue); }
  .status-pill {
    padding: 4px 10px; border-radius: 8px; font-size: 11.5px; font-weight: 600; text-transform: uppercase;
    background: var(--raised); color: var(--muted);
  }
  .status-pill.doing { background: rgba(124,183,245,0.2); color: var(--blue); }
  .status-pill.done { background: rgba(124,212,168,0.2); color: var(--green); }
  .kanban { display: grid; grid-template-columns: repeat(3, 1fr); gap: 14px; }
  @media (max-width: 820px) { .kanban { grid-template-columns: 1fr; } .hero { grid-template-columns: 1fr; } }
  .col {
    background: var(--surface); border: 1px solid var(--border); border-radius: 14px; padding: 14px;
    min-height: 260px;
  }
  .col h3 { margin: 0 0 12px; font-size: 13px; color: var(--muted); text-transform: uppercase; letter-spacing: 0.6px; }
  .kcard {
    background: var(--raised); border: 1px solid var(--border); border-radius: 10px; padding: 10px 12px;
    margin-bottom: 10px; cursor: pointer;
  }
  .kcard:hover { border-color: var(--solar); }
  .svg-wrap {
    background: var(--surface); border: 1px solid var(--border); border-radius: 14px; padding: 16px;
    overflow-x: auto; min-height: 280px;
  }
  .mail-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(310px, 1fr)); gap: 12px; }
  .mcard {
    background: var(--surface); border: 1px solid var(--border); border-radius: 12px; padding: 14px;
  }
  .mcard.urgent { border-left: 4px solid var(--red); }
  .mcard.reply { border-left: 4px solid var(--solar); }
  .mcard.info { border-left: 4px solid var(--blue); }
  .act-bar { display: flex; align-items: center; gap: 12px; margin: 10px 0; }
  .act-track { flex: 1; height: 10px; background: var(--raised); border-radius: 99px; overflow: hidden; }
  .act-fill { height: 100%; background: var(--blue); border-radius: 99px; }
  .add-row {
    display: flex; gap: 8px; flex-wrap: wrap; margin-top: 14px; padding: 12px;
    background: var(--surface); border: 1px solid var(--border); border-radius: 12px;
  }
  input, select {
    background: var(--raised); border: 1px solid var(--border); color: var(--text);
    padding: 7px 10px; border-radius: 8px; font-size: 12.5px;
  }
  .cmd-bar {
    position: fixed; bottom: 0; left: 0; right: 0; background: rgba(13,15,19,0.94);
    backdrop-filter: blur(12px); border-top: 1px solid var(--border); padding: 12px 24px;
  }
  .cmd-inner { max-width: 1180px; margin: 0 auto; display: flex; gap: 10px; align-items: center; }
  .cmd-inner input { flex: 1; padding: 10px 14px; font-size: 13.5px; }
  .empty { color: var(--muted); font-size: 13px; padding: 24px 0; text-align: center; }
</style>
</head>
<body>
<header>
  <div class="brand">
    <div class="dot"></div>
    <div>
      <h1>Sol — Visuell Dagsplan & Struktur</h1>
      <div class="sub" id="metaLine">Laddar...</div>
    </div>
  </div>
  <div class="tabs">
    <button class="tab active" data-tab="timeline">Dagsplan</button>
    <button class="tab" data-tab="structure">Struktur & Flöde</button>
    <button class="tab" data-tab="kanban">Kanban</button>
    <button class="tab" data-tab="mail">Mail & Dayflow</button>
  </div>
</header>

<div class="wrap">
  <div class="hero">
    <div>
      <h2 id="headline">Dagens plan</h2>
      <p id="goal"></p>
      <div id="timerBox"></div>
    </div>
    <div class="pbar-wrap">
      <div class="pbar-top"><span>Framsteg idag</span><span id="progText">0 / 0</span></div>
      <div class="pbar"><div class="pbar-fill" id="progFill" style="width:0%"></div></div>
      <div style="display:flex;gap:6px;margin-top:10px;justify-content:flex-end;">
        <button class="btn" onclick="startFocus(25)">Fokus 25m</button>
        <button class="btn" onclick="stopFocus()">Stopp</button>
        <button class="btn" onclick="refreshAll()">Uppdatera</button>
      </div>
    </div>
  </div>

  <div id="sec-timeline" class="section active">
    <div id="timelineList" class="timeline"></div>
    <div class="add-row">
      <input id="newStart" placeholder="09:00" style="width:76px" value="10:00"/>
      <input id="newEnd" placeholder="10:00" style="width:76px" value="11:00"/>
      <input id="newTitle" placeholder="Ny uppgift / fokusblock..." style="flex:1;min-width:180px"/>
      <select id="newCat">
        <option value="focus">Fokus</option>
        <option value="mail">Mail</option>
        <option value="meeting">Möte</option>
        <option value="break">Paus</option>
        <option value="personal">Privat</option>
      </select>
      <select id="newPrio"><option>P1</option><option selected>P2</option><option>P3</option></select>
      <button class="btn btn-solar" onclick="addBlock()">+ Lägg till</button>
    </div>
  </div>

  <div id="sec-structure" class="section">
    <div class="svg-wrap">
      <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:10px;">
        <strong id="structTitle">Projekt- & arbetsstruktur</strong>
        <span class="sub">Klicka på en nod för att bocka av (todo → pågår → klar)</span>
      </div>
      <div id="structCanvas"></div>
    </div>
  </div>

  <div id="sec-kanban" class="section">
    <div class="kanban">
      <div class="col"><h3>Att göra</h3><div id="k-todo"></div></div>
      <div class="col"><h3>Pågår</h3><div id="k-doing"></div></div>
      <div class="col"><h3>Klart</h3><div id="k-done"></div></div>
    </div>
  </div>

  <div id="sec-mail" class="section">
    <h3 style="margin:0 0 10px;font-size:14px;color:var(--muted);">MAIL-BRIEFING (SENASTE SAMMANFATTNINGEN)</h3>
    <div id="mailGrid" class="mail-grid"></div>
    <h3 style="margin:24px 0 10px;font-size:14px;color:var(--muted);">DAYFLOW — VAR DIN TID GÅTT IDAG (100 % LOKALT)</h3>
    <div id="activityBox" class="mcard"></div>
  </div>
</div>

<div class="cmd-bar">
  <div class="cmd-inner">
    <input id="solCmd" placeholder="Be Sol planera dagen, rita en strukturplan eller summera nya mail..." onkeydown="if(event.key==='Enter')askSol()"/>
    <button class="btn btn-solar" id="askBtn" onclick="askSol()">Be Sol</button>
  </div>
</div>

<script>
// Exchange a short-lived one-time `#code=` fragment (never `?pin=` query string, never raw PIN in URL/History!)
const hashParams = new URLSearchParams(location.hash.replace(/^#/, ""));
const oneTimeCode = hashParams.get("code") || "";
let PIN = sessionStorage.getItem("sol_pin") || "";
if (location.hash) {
  history.replaceState({}, "", "/plan");
}
let authLocked = false;
function hdr() { return { "X-Sol-Pin": PIN, "Content-Type": "application/json" }; }
function esc(s) { return String(s || "").replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c])); }
function unlockPin() {
  const entered = prompt("Ange Sol sessions-PIN (står i Sol-terminalen):");
  if (entered && entered.trim()) {
    PIN = entered.trim();
    sessionStorage.setItem("sol_pin", PIN);
    authLocked = false;
    refreshAll();
  }
}
async function bootstrapCodeIfPresent() {
  if (!oneTimeCode) return;
  try {
    const res = await fetch("/api/plan/exchange", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ code: oneTimeCode })
    });
    if (res.ok) {
      const data = await res.json();
      if (data.pin) {
        PIN = data.pin;
        sessionStorage.setItem("sol_pin", PIN);
        authLocked = false;
      }
    }
  } catch (_) {}
}

document.querySelectorAll(".tab").forEach(btn => {
  btn.onclick = () => {
    document.querySelectorAll(".tab").forEach(b => b.classList.remove("active"));
    document.querySelectorAll(".section").forEach(s => s.classList.remove("active"));
    btn.classList.add("active");
    document.getElementById("sec-" + btn.dataset.tab).classList.add("active");
  };
});

// Delegated event listener (ZERO inline onclick string interpolation -> immune to stored DOM/SVG XSS!)
document.addEventListener("click", (ev) => {
  const blockEl = ev.target.closest("[data-block-id]");
  if (blockEl) { toggleBlock(blockEl.dataset.blockId); return; }
  const nodeEl = ev.target.closest("[data-node-id]");
  if (nodeEl) { toggleNode(nodeEl.dataset.nodeId); }
});

let latestPlan = null;
async function refreshAll() {
  if (authLocked) return;
  if (!PIN) {
    authLocked = true;
    document.getElementById("metaLine").innerHTML = 'Låst — <button class="btn" onclick="unlockPin()">Lås upp med PIN</button>';
    return;
  }
  const res = await fetch("/api/plan", { headers: hdr() });
  if (res.status === 401) {
    sessionStorage.removeItem("sol_pin");
    PIN = "";
    authLocked = true;
    document.getElementById("metaLine").innerHTML = 'Ogiltig/utgången PIN — <button class="btn" onclick="unlockPin()">Ange ny PIN</button>';
    return;
  }
  if (!res.ok) return;
  const data = await res.json();
  latestPlan = data.plan;
  renderPlan(data.plan);
  renderActivity(data.activity);
}

function renderPlan(p) {
  document.getElementById("headline").textContent = p.headline || "Dagens plan";
  document.getElementById("goal").textContent = p.goal || "";
  document.getElementById("metaLine").textContent = `${p.date} · Uppdaterad ${p.updated_at}`;
  const blocks = p.blocks || [];
  const done = blocks.filter(b => b.status === "done").length;
  const pct = blocks.length ? Math.round((done * 100) / blocks.length) : 0;
  document.getElementById("progText").textContent = `${done} / ${blocks.length} (${pct}%)`;
  document.getElementById("progFill").style.width = pct + "%";

  // Focus timer
  const tb = document.getElementById("timerBox");
  if (p.focus_timer && p.focus_timer.active) {
    const elapsed = Math.max(0, Math.floor(Date.now()/1000) - p.focus_timer.started_at_unix);
    const rem = Math.max(0, p.focus_timer.duration_secs - elapsed);
    const mm = String(Math.floor(rem / 60)).padStart(2, "0");
    const ss = String(rem % 60).padStart(2, "0");
    tb.innerHTML = `<div class="timer-pill"><span>⏱ ${mm}:${ss}</span><strong>${esc(p.focus_timer.task_title)}</strong></div>`;
  } else {
    tb.innerHTML = "";
  }

  // Timeline
  const tl = document.getElementById("timelineList");
  if (!blocks.length) {
    tl.innerHTML = `<div class="empty">Ingen dagsplan ännu. Skriv t.ex. "Planera min dag med 3 fokusblock" nedan eller säg det till Sol!</div>`;
  } else {
    tl.innerHTML = blocks.map(b => `
      <div class="block cat-${esc(b.category)} ${b.status === 'done' ? 'done' : ''}" data-block-id="${esc(b.id)}">
        <div class="b-time">${esc(b.start_hhmm)}–${esc(b.end_hhmm)}</div>
        <div>
          <div class="b-title">${esc(b.title)}<span class="badge ${esc(b.priority)}">${esc(b.priority)}</span></div>
          ${b.notes ? `<div class="b-notes">${esc(b.notes)}</div>` : ""}
        </div>
        <div class="status-pill ${esc(b.status)}">${esc(b.status)}</div>
      </div>`).join("");
  }

  // Kanban
  for (const st of ["todo", "doing", "done"]) {
    const el = document.getElementById("k-" + st);
    const list = blocks.filter(b => b.status === st);
    el.innerHTML = list.length ? list.map(b => `
      <div class="kcard" data-block-id="${esc(b.id)}">
        <div style="font-size:11.5px;color:var(--muted);">${esc(b.start_hhmm)}–${esc(b.end_hhmm)} · ${esc(b.priority)}</div>
        <div style="font-weight:600;margin-top:3px;">${esc(b.title)}</div>
      </div>`).join("") : `<div class="sub">Tomt</div>`;
  }

  // Visual Structure SVG Tree / Flowchart
  document.getElementById("structTitle").textContent = p.structure_title || "Projekt- & arbetsstruktur";
  renderStructureSvg(p.structure_nodes || []);

  // Mail digest
  const mg = document.getElementById("mailGrid");
  const mails = p.mail_digest || [];
  mg.innerHTML = mails.length ? mails.map(m => `
    <div class="mcard ${esc(m.urgency)}">
      <div style="display:flex;justify-content:space-between;gap:8px;">
        <strong style="font-size:13.5px;">${esc(m.subject)}</strong>
        <span class="badge">${esc(m.urgency)}</span>
      </div>
      <div class="sub" style="margin:3px 0 8px;">Från: ${esc(m.from)}</div>
      <div style="font-size:12.5px;line-height:1.45;">${esc(m.summary)}</div>
      ${m.suggested_action ? `<div style="margin-top:8px;font-size:12px;color:var(--solar);">→ ${esc(m.suggested_action)}</div>` : ""}
    </div>`).join("") : `<div class="empty">Ingen mail-sammanfattning ännu — be Sol "Summera mina nya mail"!</div>`;
}

function renderStructureSvg(nodes) {
  const host = document.getElementById("structCanvas");
  if (!nodes.length) {
    host.innerHTML = `<div class="empty">Ingen visuell strukturplan ännu — be Sol "Rita upp en strukturplan för mitt projekt eller min arbetsdag"!</div>`;
    return;
  }
  // Compute BFS depth layers using prototype-safe Maps (immune to "constructor"/"toString"/"__proto__" IDs!)
  const byId = new Map(nodes.map(n => [n.id, n]));
  const depth = new Map();
  nodes.forEach(n => {
    let d = 0, cur = n, guard = 0;
    while (cur.parent_id && byId.has(cur.parent_id) && guard++ < 8) { d++; cur = byId.get(cur.parent_id); }
    depth.set(n.id, d);
  });
  const cols = new Map();
  nodes.forEach(n => {
    const d = depth.get(n.id) || 0;
    if (!cols.has(d)) cols.set(d, []);
    cols.get(d).push(n);
  });
  const maxCol = Math.max(...Array.from(cols.keys()));
  const maxRows = Math.max(...Array.from(cols.values()).map(a => a.length));
  const nodeW = 210, nodeH = 68, gapX = 72, gapY = 22, pad = 20;
  const svgW = Math.max(640, (maxCol + 1) * (nodeW + gapX) + pad * 2);
  const svgH = Math.max(220, maxRows * (nodeH + gapY) + pad * 2);
  const pos = new Map();
  for (let c = 0; c <= maxCol; c++) {
    const arr = cols.get(c) || [];
    arr.forEach((n, idx) => {
      pos.set(n.id, { x: pad + c * (nodeW + gapX), y: pad + idx * (nodeH + gapY) });
    });
  }
  let paths = "";
  nodes.forEach(n => {
    if (n.parent_id && pos.has(n.parent_id) && pos.has(n.id)) {
      const a = pos.get(n.parent_id), b = pos.get(n.id);
      const x1 = a.x + nodeW, y1 = a.y + nodeH / 2, x2 = b.x, y2 = b.y + nodeH / 2;
      const mx = (x1 + x2) / 2;
      paths += `<path d="M ${x1} ${y1} C ${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}" stroke="rgba(232,168,90,0.45)" stroke-width="2" fill="none"/>`;
    }
  });
  let boxes = "";
  nodes.forEach(n => {
    const p = pos.get(n.id);
    if (!p) return;
    const stroke = n.status === "done" ? "#7cd4a8" : (n.status === "doing" ? "#7cb7f5" : "rgba(255,255,255,0.16)");
    const fill = n.status === "done" ? "rgba(124,212,168,0.12)" : "#1b1f29";
    boxes += `
      <g style="cursor:pointer" data-node-id="${esc(n.id)}">
        <rect x="${p.x}" y="${p.y}" width="${nodeW}" height="${nodeH}" rx="11" fill="${fill}" stroke="${stroke}" stroke-width="1.5"/>
        <text x="${p.x + 12}" y="${p.y + 22}" fill="#e8a85a" font-size="10" font-family="ui-monospace,Consolas,monospace">${esc((n.phase || n.status).toUpperCase())}</text>
        <text x="${p.x + 12}" y="${p.y + 40}" fill="#f2f4f8" font-size="13" font-weight="600">${esc(n.label.slice(0, 26))}</text>
        <text x="${p.x + 12}" y="${p.y + 56}" fill="#9aa2b2" font-size="11">${esc((n.detail || "").slice(0, 30))}</text>
      </g>`;
  });
  host.innerHTML = `<svg width="${svgW}" height="${svgH}" viewBox="0 0 ${svgW} ${svgH}">${paths}${boxes}</svg>`;
}

function renderActivity(act) {
  const el = document.getElementById("activityBox");
  if (!act || !act.total_seconds) {
    el.innerHTML = `<div class="sub">Dayflow samlar lokal app-tid i bakgrunden (var 15:e sekund, 0 molntrafik)...</div>`;
    return;
  }
  const total = act.total_seconds;
  el.innerHTML = (act.categories || []).map(c => {
    const pct = Math.max(4, Math.round((c.seconds * 100) / total));
    const mins = (c.seconds / 60).toFixed(1);
    return `<div class="act-bar">
      <div style="width:130px;font-size:12.5px;font-weight:600;">${esc(c.category)}</div>
      <div class="act-track"><div class="act-fill" style="width:${pct}%"></div></div>
      <div style="width:80px;text-align:right;font-size:12px;color:var(--muted);">${mins} min</div>
    </div>`;
  }).join("");
}

async function toggleBlock(id) {
  await fetch("/api/plan/toggle", { method: "POST", headers: hdr(), body: JSON.stringify({ kind: "block", id }) });
  refreshAll();
}
async function toggleNode(id) {
  await fetch("/api/plan/toggle", { method: "POST", headers: hdr(), body: JSON.stringify({ kind: "node", id }) });
  refreshAll();
}
async function addBlock() {
  const title = document.getElementById("newTitle").value.trim();
  if (!title) return;
  await fetch("/api/plan", {
    method: "POST", headers: hdr(),
    body: JSON.stringify({
      action: "add_block",
      start_hhmm: document.getElementById("newStart").value.trim() || "10:00",
      end_hhmm: document.getElementById("newEnd").value.trim() || "11:00",
      title,
      category: document.getElementById("newCat").value,
      priority: document.getElementById("newPrio").value
    })
  });
  document.getElementById("newTitle").value = "";
  refreshAll();
}
async function startFocus(mins) {
  const task = (latestPlan && latestPlan.blocks.find(b => b.status !== "done")?.title) || "Djupfokus";
  await fetch("/api/plan", { method: "POST", headers: hdr(), body: JSON.stringify({ action: "start_focus", task, minutes: mins }) });
  refreshAll();
}
async function stopFocus() {
  await fetch("/api/plan", { method: "POST", headers: hdr(), body: JSON.stringify({ action: "stop_focus" }) });
  refreshAll();
}
async function askSol() {
  const inp = document.getElementById("solCmd");
  const text = inp.value.trim();
  if (!text) return;
  const btn = document.getElementById("askBtn");
  btn.disabled = true; btn.textContent = "Sol tänker...";
  try {
    await fetch("/api/live-turn", { method: "POST", headers: hdr(), body: JSON.stringify({ text, play_audio: false }) });
    inp.value = "";
    await refreshAll();
  } finally {
    btn.disabled = false; btn.textContent = "Be Sol";
  }
}
bootstrapCodeIfPresent().then(refreshAll);
setInterval(refreshAll, 5000);
</script>
</body>
</html>
"##;
