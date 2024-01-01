use std::fs::File;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::analysis::{Frame, Rep};
use crate::parse::{Event, now_epoch};
use crate::recorder::Recorder;

#[derive(Clone, Default)]
pub struct OverlayState {
    pub cur_rec: Option<Arc<Mutex<Recorder>>>,
    pub enabled: bool,
    pub stop_requested: bool,
    pub events: std::collections::VecDeque<Event>,
    pub last_rep: Option<Rep>,
    pub start_cb: Option<Arc<dyn Fn() + Send + Sync>>,
    pub stop_cb: Option<Arc<dyn Fn() + Send + Sync>>,
    pub refresh_cb: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl OverlayState {
    pub fn new() -> Self {
        OverlayState { enabled: true, ..Default::default() }
    }
    pub fn add_event(&mut self, ev: Event) {
        if self.events.len() >= 40 { self.events.pop_front(); }
        self.events.push_back(ev);
    }
    pub fn snapshot(&self) -> serde_json::Value {
        let mut out = json!({
            "recording": false, "enabled": self.enabled, "frames": 0,
            "events": 0, "rate": null, "med_span": null, "med_gpu": null,
            "scene": null, "hz": null, "hmd": null, "session": null,
            "recent_events": [],
        });
        if let Some(rec) = &self.cur_rec {
            let mut g = rec.lock().unwrap();
            if g.running {
                let st = g.status();
                out["recording"] = json!(true);
                out["frames"] = json!(st.frames);
                out["events"] = json!(st.events);
                out["rate"] = serde_json::to_value(st.rate).unwrap();
                out["med_span"] = serde_json::to_value(st.med_span).unwrap();
                out["med_gpu"] = serde_json::to_value(st.med_gpu).unwrap();
                out["scene"] = serde_json::to_value(if st.scene_app.is_empty() { None } else { Some(st.scene_app.clone()) }).unwrap();
                out["hz"] = serde_json::to_value(st.hz).unwrap();
                out["hmd"] = serde_json::to_value(st.hmd.clone()).unwrap();
                out["session"] = serde_json::to_value(g.out_dir.to_string_lossy().into_owned()).unwrap();
            }
        }
        out["recent_events"] = serde_json::to_value(
            self.events.iter().map(|e| json!({
                "ts": e.ts, "kind": e.kind, "name": e.name, "state": e.state,
                "detail": e.detail,
            })).collect::<Vec<_>>()).unwrap();
        if let Some(rep) = &self.last_rep {
            out["top10"] = serde_json::to_value(
                worst_performers(&rep.rows, 10).iter().map(|r| json!({
                    "avatar": r.avatar, "delta_frame_ms": r.delta("frame"),
                    "delta_gpu_ms": r.delta("gpu"), "n_pairs": r.n_pairs,
                    "confidence": r.confidence, "tier": r.tier,
                })).collect::<Vec<_>>()).unwrap();
        }
        out
    }
}

pub fn worst_performers(rows: &[crate::analysis::Row], n: usize) -> Vec<crate::analysis::Row> {
    let mut cands: Vec<crate::analysis::Row> = rows.iter()
        .filter(|r| r.n_pairs >= 2).cloned().collect();
    // Rank by the largest of frame/gpu/cpu: the slowest dimension wins,
    // so a CPU-heavy avatar outranks a frame-quantized one.
    let worst = |r: &crate::analysis::Row| -> f64 {
        ["frame", "gpu", "cpu"].iter().map(|m| r.delta(m).abs()).fold(0.0f64, f64::max)
    };
    cands.sort_by(|a, b| {
        worst(b).partial_cmp(&worst(a)).unwrap()
            .then_with(|| b.delta("gpu").abs().partial_cmp(&a.delta("gpu").abs()).unwrap())
            .then_with(|| a.avatar.cmp(&b.avatar))
    });
    cands.truncate(n);
    cands
}

pub fn start_overlay_server(state: Arc<Mutex<OverlayState>>, port: u16) -> Option<TcpListener> {
    let listener = TcpListener::bind(("127.0.0.1", port)).ok()?;
    let st = state.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            if let Ok(stream) = stream {
                let st = st.clone();
                thread::spawn(move || handle_conn(stream, st));
            }
        }
    });
    None
}

fn handle_conn(mut stream: TcpStream, state: Arc<Mutex<OverlayState>>) {
    let mut buf = [0u8; 4096];
    let _ = stream.read(&mut buf);
    let req = String::from_utf8_lossy(&buf);
    let mut parts = req.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let path = parts.next().unwrap_or("/");
    let (code, ctype, body) = if method == "GET" && (path == "/" || path == "/index.html") {
        (200, "text/html; charset=utf-8", OVERLAY_HTML.to_string())
    } else if method == "GET" && path == "/api/state" {
        let snap = state.lock().unwrap().snapshot();
        (200, "application/json", snap.to_string())
    } else if method == "POST" {
        let mut g = state.lock().unwrap();
        match path {
            "/api/start" => {
                if let Some(cb) = &g.start_cb { cb(); } else { g.enabled = true; }
            }
            "/api/stop" => {
                if let Some(cb) = &g.stop_cb { cb(); } else { g.enabled = false; g.stop_requested = true; }
            }
            "/api/refresh" => {
                if let Some(cb) = &g.refresh_cb { cb(); }
            }
            _ => {}
        }
        (200, "application/json", "{\"ok\": true}".to_string())
    } else {
        (404, "text/plain", "not found".into())
    };
    let resp = format!("HTTP/1.1 {code} OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\r\n{}", body.len(), body);
    let _ = stream.write_all(resp.as_bytes());
}

pub const OVERLAY_HTML: &str = r#"<!DOCTYPE html>
<html><head><meta charset="utf-8"><title>Benchmark Your Friends</title>
<style>
body{background:#1e1e1e;color:#d4d4d4;font-family:Segoe UI,system-ui,sans-serif;margin:0;padding:14px}
h1{font-size:19px;margin:0 0 10px} .pill{padding:3px 10px;border-radius:10px;font-weight:600}
.rec{background:#1a7f37;color:#fff} .idle{background:#555;color:#eee}
.card{background:#2a2a2a;border:1px solid #444;border-radius:8px;padding:10px 12px;margin:10px 0}
.grid{display:grid;grid-template-columns:repeat(4,1fr);gap:10px}
.metric{font-size:22px;font-weight:600} .lbl{color:#aaa;font-size:12px}
table{border-collapse:collapse;width:100%} th,td{padding:4px 8px;text-align:right;border-bottom:1px solid #444}
th:first-child,td:first-child{text-align:left}
button{background:#2e7d32;color:#fff;border:0;border-radius:6px;padding:8px 14px;margin-right:8px;cursor:pointer;font-size:14px}
button.stop{background:#c62828} button.refresh{background:#0b5cad}
.ev{font-family:Consolas,monospace;font-size:12px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
</style></head><body>
<h1>Benchmark Your Friends <span id="pill" class="pill idle">IDLE</span></h1>
<div class="grid">
 <div class="card"><div class="metric" id="m_rate">—</div><div class="lbl">frames/s (5 s window)</div></div>
 <div class="card"><div class="metric" id="m_span">—</div><div class="lbl">median app span (ms)</div></div>
 <div class="card"><div class="metric" id="m_gpu">—</div><div class="lbl">median app GPU (ms)</div></div>
 <div class="card"><div class="metric" id="m_frames">—</div><div class="lbl">frames this session</div></div>
</div>
<div class="card"><div class="lbl" id="m_scene">scene: —</div></div>
<div><button id="b_start">Start recording</button><button id="b_stop" class="stop">Stop</button>
<button id="b_refresh" class="refresh">Refresh analysis</button></div>
<div class="card"><h3 style="margin:0 0 6px">Top 10 worst performers</h3>
<table><thead><tr><th>avatar</th><th>Δframe</th><th>Δgpu</th><th>pairs</th><th>conf</th><th>tier</th></tr></thead>
<tbody id="top10"><tr><td colspan="6">no analysis yet — press Refresh analysis</td></tr></tbody></table></div>
<div class="card"><h3 style="margin:0 0 6px">Recent events</h3><div id="events"></div></div>
<script>
const $=id=>document.getElementById(id);
function esc(s){return String(s??"").replace(/[&<>"]/g,c=>({"&":"&amp;","<":"&lt;",">":"&gt;",'"':"&quot;"}[c]))}
async function post(p){try{await fetch(p,{method:"POST"})}catch(e){}}
async function refresh(){
  try{
    const r=await fetch("/api/state"); if(!r.ok) return;
    const s=await r.json();
    const pill=$("pill");
    pill.textContent=s.recording?"RECORDING":"IDLE";
    pill.className="pill "+(s.recording?"rec":"idle");
    $("m_rate").textContent=s.rate!=null?s.rate.toFixed(1):"—";
    $("m_span").textContent=s.med_span!=null?s.med_span.toFixed(1):"—";
    $("m_gpu").textContent=s.med_gpu!=null?s.med_gpu.toFixed(1):"—";
    $("m_frames").textContent=s.frames;
    $("m_scene").textContent="scene: "+[s.scene||"?",s.hz?Math.round(s.hz)+" Hz":"",s.hmd||""].filter(Boolean).join(" · ")
      +" · events: "+s.events+(s.session?" · "+s.session:"");
    if(s.top10&&s.top10.length){
      $("top10").innerHTML=s.top10.map(r=>
        `<tr><td>${esc(r.avatar)}</td><td>${r.delta_frame_ms>=0?"+":""}${r.delta_frame_ms.toFixed(2)}</td><td>${r.delta_gpu_ms>=0?"+":""}${r.delta_gpu_ms.toFixed(2)}</td><td>${r.n_pairs}</td><td>${r.confidence}</td><td>${esc(r.tier)}</td></tr>`).join("");
    }
    $("events").innerHTML=(s.recent_events||[]).slice(-12).reverse().map(e=>
      `<div class="ev">${esc((e.ts||"").slice(11,19))} [${esc(e.kind)}] ${esc(e.name||"")} ${esc(e.state||"")} ${esc(e.detail||"")}</div>`).join("");
  }catch(e){}
}
$("b_start").onclick=async()=>{await post("/api/start");refresh()};
$("b_stop").onclick=async()=>{await post("/api/stop");refresh()};
$("b_refresh").onclick=async()=>{await post("/api/refresh");refresh()};
setInterval(refresh,1000);refresh();
</script></body></html>"#;
