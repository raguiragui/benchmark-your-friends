use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc::{self, Receiver, Sender}};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Rect, Sense};

use crate::analysis::{self, IncrementalAnalyzer, Rep, run_analysis, Opts, Frame};
use crate::io::{self, cfg_str, load_config, save_config, session_dirs};
use crate::overlay::{self, OverlayState};
use crate::parse::{self, Event, load_own_events, load_own_events_from, now_epoch};
use crate::recorder::Recorder;
use crate::steamvr;
use crate::{Cli, Cmd};

pub struct App {
    cfg: HashMap<String, serde_json::Value>,
    cfg_path: Option<PathBuf>,
    rec: Option<Arc<Mutex<Recorder>>>,
    overlay_state: Arc<Mutex<OverlayState>>,
    analysis_tx: Sender<AnalysisRequest>,
    analysis_rx: Receiver<AnalysisUpdate>,
    analysis_pending: bool,
    pooled_rep: Option<Rep>,
    pool_len: usize,
    cache_path: PathBuf,
    feed: VecDeque<(String, String, String, String, String)>,
    feed_filter: HashMap<String, bool>,
    sel_rep: Option<Rep>,
    sel_frames: Vec<Frame>,
    sel_events: Vec<Event>,
    graph_sel: usize,
    result_sort: Option<usize>,
    result_desc: bool,
    result_cols: Vec<bool>,
    tab: usize,
    last_tick_ms: f64,
    last_inc_ms: Option<f64>,
    last_full_ms: Option<f64>,
    last_inc_time: Option<String>,
    last_full_time: Option<String>,
    debug_log: Vec<String>,
    status_msg: String,
    details_query: String,
    result_sel: usize,
    detail_selected: Option<usize>,
    log_text: String,
    probe_text: String,
    custom_topx: usize,
    custom_prop: usize,
    custom_kind: usize,
    purge_confirm: bool,
    reprocess_confirm: bool,
    hitch_sort: Option<usize>,
    hitch_sort_desc: bool,
    save_graph_pending: Option<(egui::Rect, PathBuf)>,
}

/// One completed background incremental-analysis pass.
struct AnalysisUpdate {
    rep: Option<Rep>,
    single: Option<PathBuf>,
    newest: Option<(Vec<Frame>, Vec<Event>)>,
    elapsed_ms: f64,
    pool_len: usize,
    n_sessions: usize,
}

#[derive(Clone, PartialEq)]
enum AnalysisRequest { Tick, RebuildAll, Single(PathBuf) }

/// Background analysis worker: owns the IncrementalAnalyzer so loading
/// session CSVs, bench_pairs and aggregation never block the UI thread.
/// Sessions are re-parsed only when their files changed since the last
/// pass (size/mtime signature), so on large data sets each 5 s tick
/// costs one parse of just the growing session, not all of them.
fn set_low_priority() {
    #[cfg(target_os = "windows")]
    {
        extern "system" {
            fn GetCurrentThread() -> isize;
            fn SetThreadPriority(h: isize, priority: i32) -> i32;
        }
        // THREAD_PRIORITY_BELOW_NORMAL: background work must not starve
        // VRChat / SteamVR / the GUI on the same CPU.
        unsafe { SetThreadPriority(GetCurrentThread(), -1); }
    }
    #[cfg(not(target_os = "windows"))]
    {
        extern "C" { fn nice(inc: i32) -> i32; }
        unsafe { nice(19); }
    }
}

fn analysis_worker(base: PathBuf, cache: PathBuf, overlay: Arc<Mutex<OverlayState>>,
                   rx: Receiver<AnalysisRequest>, tx: Sender<AnalysisUpdate>) {
    set_low_priority();
    let mut analyzer = IncrementalAnalyzer::new(vec!["frame".into(), "gpu".into(), "cpu".into()]);
    if analyzer.load(&cache) {
        if let Some(rep) = analyzer.rep.clone() {
            let _ = tx.send(AnalysisUpdate { rep: Some(rep), single: None, newest: None, elapsed_ms: 0.0,
                pool_len: analyzer.pool.len(), n_sessions: 0 });
        }
    }
    // Per-session rolling tail: parsing is bitewise, not session-wide.
    // Each tick reads only bytes appended since the last pass, plus a
    // 60 s overlap so pairs straddling the previous watermark still
    // have their hide/show windows. A 36 h session costs one tail
    // parse per tick, not a full re-read.
    struct SessionTail { frames_off: u64, events_off: u64, tail_frames: Vec<Frame>, tail_events: Vec<Event> }
    let mut tails: HashMap<PathBuf, SessionTail> = HashMap::new();
    while let Ok(mut req) = rx.recv() {
        // Coalesce queued requests into one pass; a re-process request
        // wins over plain ticks.
        while let Ok(next) = rx.try_recv() { if next == AnalysisRequest::RebuildAll { req = next; } }
        if let AnalysisRequest::Single(d) = req {
            let t0 = Instant::now();
            let frames = crate::analysis::load_session_frames(&d);
            let events = load_own_events(&d);
            if !frames.is_empty() {
                let rep = crate::analysis::run_analysis(frames.clone(), events.clone(), &crate::analysis::Opts::default());
                let _ = tx.send(AnalysisUpdate { rep: Some(rep), single: Some(d), newest: None,
                    elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
                    pool_len: analyzer.pool.len(), n_sessions: 1 });
            }
            continue;
        }
        let dirs = session_dirs(&base);
        if dirs.is_empty() { continue; }
        if req == AnalysisRequest::RebuildAll { analyzer.reset(); tails.clear(); }
        let t0 = Instant::now();
        // First sight of a session: parse frames+events for all new
        // sessions in parallel (independent files), keep oldest-first
        // feeding order below.
        let fresh: Vec<&PathBuf> = dirs.iter().filter(|d| !tails.contains_key(*d)).collect();
        let mut preloaded: HashMap<PathBuf, (Vec<Frame>, Vec<Event>)> = HashMap::new();
        if fresh.len() > 1 {
            let results: Vec<(PathBuf, Vec<Frame>, Vec<Event>)> = std::thread::scope(|scope| {
                let handles: Vec<_> = fresh.iter().map(|d| scope.spawn(move || {
                    let frames = crate::analysis::load_session_frames(d);
                    let events = load_own_events(d);
                    ((*d).clone(), frames, events)
                })).collect();
                handles.into_iter().filter_map(|h| h.join().ok()).collect()
            });
            for (d, frames, events) in results {
                if !frames.is_empty() { preloaded.insert(d, (frames, events)); }
            }
        }
        let mut loaded = Vec::new();
        let mut newest: Option<(Vec<Frame>, Vec<Event>)> = None;
        // Feed oldest first: feeding newest first poisons per-user
        // watermarks with recent epochs, so older sessions' events
        // look already-seen and never get analyzed.
        for d in dirs.iter().rev() {
            let (frames, events) = match tails.get_mut(d) {
                Some(t) => {
                    let (new_f, fo) = crate::analysis::load_session_frames_from(&d.join("frames.csv"), t.frames_off);
                    let (new_e, eo) = load_own_events_from(&d.join("events.jsonl"), t.events_off);
                    if new_f.is_empty() && new_e.is_empty() { continue; }
                    t.frames_off = fo; t.events_off = eo;
                    let mut merged_f = std::mem::take(&mut t.tail_frames);
                    merged_f.extend(new_f);
                    let mut merged_e = std::mem::take(&mut t.tail_events);
                    merged_e.extend(new_e);
                    let last = merged_f.last().map(|f| f.epoch).unwrap_or(0.0);
                    t.tail_frames = merged_f.iter().filter(|f| f.epoch >= last - 60.0).cloned().collect();
                    t.tail_events = merged_e.iter().filter(|e| e.epoch >= last - 60.0).cloned().collect();
                    (merged_f, merged_e)
                }
                None => {
                    let Some((frames, events)) = preloaded.remove(d).or_else(|| {
                        let frames = crate::analysis::load_session_frames(d);
                        if frames.is_empty() { None } else { Some((frames, load_own_events(d))) }
                    }) else { continue };
                    if frames.is_empty() { continue; }
                    let last = frames.last().map(|f| f.epoch).unwrap_or(0.0);
                    let tail = SessionTail {
                        frames_off: std::fs::metadata(d.join("frames.csv")).map(|m| m.len()).unwrap_or(0),
                        events_off: std::fs::metadata(d.join("events.jsonl")).map(|m| m.len()).unwrap_or(0),
                        tail_frames: frames.iter().filter(|f| f.epoch >= last - 60.0).cloned().collect(),
                        tail_events: events.iter().filter(|e| e.epoch >= last - 60.0).cloned().collect(),
                    };
                    tails.insert(d.clone(), tail);
                    (frames, events)
                }
            };
            if d == &dirs[0] { newest = Some((frames.clone(), events.clone())); }
            loaded.push((frames, events, Some(d.clone())));
        }
        if loaded.is_empty() { continue; } // nothing changed: no re-feed, no re-save
        let mut rep = None;
        for (frames, events, sess) in &loaded {
            rep = analyzer.feed(frames, events, sess.as_deref()).map(|r| r.clone());
        }
        if analyzer.needs_full {
            // A pair straddling the previous watermark needs every session
            // again, not just the changed ones.
            let all: Vec<_> = dirs.iter().rev().filter_map(|d| {
                let frames = crate::analysis::load_session_frames(d);
                if frames.is_empty() { None } else { Some((frames, load_own_events(d), Some(d.clone()))) }
            }).collect();
            if let Some(r) = analyzer.full_rebuild_all(&all) { rep = Some(r.clone()); }
        }
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        if let Some(r) = &rep {
            overlay.lock().unwrap().last_rep = Some(r.clone());
            analyzer.save(&cache);
        }
        let _ = tx.send(AnalysisUpdate { rep, single: None, newest, elapsed_ms,
            pool_len: analyzer.pool.len(), n_sessions: loaded.len() });
    }
}

const GRAPH_KINDS: [(&str, &str); 4] = [
    ("Top 10 worst (largest Δ, any metric)", "最悪上位 10 件（最大 Δ）"),
    ("Top 10 worst GPU (Δgpu + error bars)", "最悪 GPU 上位 10 件（Δgpu + エラーバー）"),
    ("Top 10 worst CPU (Δcpu + error bars)", "最悪 CPU 上位 10 件（Δcpu + エラーバー）"),
    ("GPU vs CPU split (top 10)", "GPU / CPU 内訳（上位 10 件）"),
];

const CUSTOM_PROPS: [(&str, &str); 6] = [
    ("Δframe", "frame"), ("Δgpu", "gpu"), ("Δcpu", "cpu"),
    ("confidence", "confidence"), ("pairs", "pairs"), ("sign agreement", "agree"),
];
const CUSTOM_KINDS: [(&str, &str); 4] = [
    ("Bars (+ error bars)", "バー（+ エラーバー）"), ("GPU vs CPU split", "GPU / CPU 内訳"),
    ("Scatter (property vs Δgpu)", "散布図（プロパティ vs Δgpu）"), ("Bars from zero (confidence/pairs)", "ゼロ起点バー（信頼度 / ペア数）"),
];

fn prop_value(r: &crate::analysis::Row, prop: &str) -> f64 {
    match prop {
        "confidence" => r.confidence as f64,
        "pairs" => r.n_pairs as f64,
        "agree" => r.sign_agreement,
        _ => r.delta(prop),
    }
}
fn prop_err(r: &crate::analysis::Row, prop: &str) -> f64 {
    if ["frame", "gpu", "cpu"].contains(&prop) {
        r.err.get(prop).copied().unwrap_or(0.0)
    } else { 0.0 }
}

/// egui's bundled font lacks Δ/▲/⚙ etc. on some systems; add a
/// system font as a fallback (once) so Unicode renders everywhere.
fn load_unicode_font(ctx: &egui::Context) {
    static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if DONE.swap(true, std::sync::atomic::Ordering::SeqCst) { return; }
    // Load *all* available system fonts (not just the first): Segoe UI
    // alone lacks ⚙/✎/◈, which live in Segoe UI Symbol; emoji/symbols
    // need seguiemj. egui falls through the family list per glyph.
    let candidates = [
        (r"C:\Windows\Fonts\segoeui.ttf", "segoeui"),
        (r"C:\Windows\Fonts\seguisym.ttf", "seguisym"),
        (r"C:\Windows\Fonts\seguiemj.ttf", "seguiemj"),
        ("C:/Windows/Fonts/segoeui.ttf", "segoeui"),
        ("C:/Windows/Fonts/seguisym.ttf", "seguisym"),
        ("C:/Windows/Fonts/seguiemj.ttf", "seguiemj"),
        // CJK names (Japanese kana/kanji, halfwidth katakana): Segoe UI has
        // none of these; Yu Gothic / Meiryo do (first face, index 0).
        (r"C:\Windows\Fonts\YuGothR.ttc", "yugoth"),
        (r"C:\Windows\Fonts\msjh.ttc", "meiryo"),
        ("C:/Windows/Fonts/YuGothR.ttc", "yugoth"),
        ("C:/Windows/Fonts/msjh.ttc", "meiryo"),
        ("/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc", "notocjk"),
        ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", "dejavu"),
        ("/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf", "liberation"),
        ("/usr/share/fonts/truetype/freefont/FreeSans.ttf", "freesans"),
    ];
    let mut defs = egui::FontDefinitions::default();
    let mut loaded = false;
    for (path, name) in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let key = format!("unicode_{name}");
            if defs.font_data.contains_key(&key) { continue; }
            defs.font_data.insert(key.clone(), egui::FontData::from_owned(bytes));
            defs.families.entry(egui::FontFamily::Proportional).or_default().push(key.clone());
            defs.families.entry(egui::FontFamily::Monospace).or_default().push(key);
            loaded = true;
        }
    }
    if loaded { ctx.set_fonts(defs); }
}

fn apply_theme(ctx: &egui::Context) {
    // Applied once per frame is cheap enough; keeps the look consistent.
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = Color32::from_rgb(20, 24, 30);
    visuals.window_fill = Color32::from_rgb(24, 29, 37);
    visuals.extreme_bg_color = Color32::from_rgb(14, 17, 22);
    visuals.faint_bg_color = Color32::from_rgb(30, 36, 46);
    visuals.hyperlink_color = Color32::from_rgb(96, 200, 255);
    visuals.selection.bg_fill = Color32::from_rgb(70, 130, 220);
    visuals.selection.stroke = egui::Stroke::new(1.0, Color32::from_rgb(120, 180, 255));
    visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(24, 29, 37);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(34, 41, 53);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(28, 34, 44);
    visuals.widgets.active.bg_fill = Color32::from_rgb(56, 110, 190);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(44, 54, 70);
    visuals.widgets.open.bg_fill = Color32::from_rgb(34, 41, 53);
    visuals.window_rounding = egui::Rounding::same(8.0);
    visuals.widgets.noninteractive.rounding = egui::Rounding::same(6.0);
    visuals.widgets.inactive.rounding = egui::Rounding::same(6.0);
    visuals.widgets.active.rounding = egui::Rounding::same(6.0);
    visuals.widgets.hovered.rounding = egui::Rounding::same(6.0);
    visuals.widgets.open.rounding = egui::Rounding::same(6.0);
    load_unicode_font(ctx);
    ctx.style_mut(|st| {
        st.visuals = visuals;
        st.spacing.item_spacing = egui::vec2(8.0, 6.0);
        st.spacing.button_padding = egui::vec2(12.0, 7.0);
        st.text_styles.insert(egui::TextStyle::Heading, egui::FontId::proportional(22.0));
        st.text_styles.insert(egui::TextStyle::Body, egui::FontId::proportional(16.0));
        st.text_styles.insert(egui::TextStyle::Monospace, egui::FontId::monospace(14.0));
        st.text_styles.insert(egui::TextStyle::Button, egui::FontId::proportional(16.0));
    });
}

pub const ACCENT: Color32 = Color32::from_rgb(96, 200, 255);
pub const GOOD: Color32 = Color32::from_rgb(80, 200, 130);
pub const BAD: Color32 = Color32::from_rgb(240, 100, 100);
pub const WARN: Color32 = Color32::from_rgb(240, 170, 60);

fn tier_color(tier: &str) -> Color32 {
    match tier {
        "HIGH" => GOOD, "MEDIUM" => WARN, "LOW" => Color32::from_rgb(220, 80, 40),
        "VERY LOW" => Color32::from_gray(158), _ => Color32::GRAY,
    }
}

fn stat_card(ui: &mut egui::Ui, title: &str, value: &str, sub: &str) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_min_width(140.0);
        ui.label(egui::RichText::new(title).small().color(Color32::from_gray(160)));
        ui.label(egui::RichText::new(value.to_string()).heading().color(Color32::BLACK));
        if !sub.is_empty() { ui.label(egui::RichText::new(sub).small().color(Color32::from_gray(140))); }
    });
}

const RESULT_COL_HEADERS: [&str; 11] = ["#", "avatar", "Δframe", "Δgpu", "Δcpu", "confidence", "pairs", "samples", "DQ", "agree", "conf"];
const RESULT_COL_EXPORT: [&str; 11] = ["rank", "user - avatar", "dframe", "dgpu", "dcpu", "confidence", "pairs", "samples", "dq/considered", "agree", "conf"];

fn tier_rank(t: &str) -> u8 { match t { "HIGH" => 3, "MEDIUM" => 2, "LOW" => 1, _ => 0 } }

fn delta_text(v: f64) -> String { format!("{v:+.2} ms") }

/// 3 significant figures: 2.50, 12.3, 0.980, 25.0 (not 4 decimals).
fn sig3(v: f64) -> String {
    if v == 0.0 { return "+0.00".into(); }
    let exp = v.abs().log10().floor() as i32;
    let decimals = (2 - exp).clamp(0, 6) as usize;
    format!("{v:+width$.decimals$}", width = decimals + 3, decimals = decimals)
}

/// "User - Avatar" tag (both names, when they differ).
fn row_label(r: &crate::analysis::Row) -> String {
    if !r.worn_by.is_empty() && r.worn_by != r.avatar {
        format!("{} - {}", r.worn_by, r.avatar)
    } else { r.avatar.clone() }
}

/// Two-line graph label ("User\nAvatar") so long names never clip.
fn two_line_label(r: &crate::analysis::Row) -> String {
    if !r.worn_by.is_empty() && r.worn_by != r.avatar {
        format!("{}\n{}", r.worn_by, r.avatar)
    } else { r.avatar.clone() }
}

// Minimal PNG writer: stored (uncompressed) DEFLATE blocks, no deps.
fn write_png_rgba(path: &std::path::Path, w: usize, h: usize, pixels: &[u8]) -> std::io::Result<()> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 { crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 }; }
        }
        !crc
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let mut dig = Vec::with_capacity(kind.len() + data.len());
        dig.extend_from_slice(kind); dig.extend_from_slice(data);
        out.extend_from_slice(&crc32(&dig).to_be_bytes());
    }
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // RGBA, no interlace
    // raw scanlines: filter byte 0 + pixels
    let mut raw = Vec::with_capacity(h * (1 + w * 4));
    for y in 0..h {
        raw.push(0);
        raw.extend_from_slice(&pixels[y * w * 4..(y + 1) * w * 4]);
    }
    // zlib stream: header + stored blocks (<=65535 bytes) + adler32
    let adler = {
        let (mut a, mut b) = (1u32, 0u32);
        for &byte in &raw { a = (a + byte as u32) % 65521; b = (b + a) % 65521; }
        (b << 16) | a
    };
    let mut z = vec![0x78, 0x01];
    let mut off = 0;
    loop {
        let n = raw.len().saturating_sub(off).min(65535);
        z.push(if off + n >= raw.len() { 1 } else { 0 });
        z.extend_from_slice(&(n as u16).to_le_bytes());
        z.extend_from_slice(&(!(n as u16)).to_le_bytes());
        z.extend_from_slice(&raw[off..off + n]);
        off += n;
        if off >= raw.len() { break; }
    }
    z.extend_from_slice(&adler.to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    std::fs::write(path, out)
}


impl App {
    fn new(cfg: HashMap<String, serde_json::Value>, cfg_path: Option<PathBuf>) -> Self {
        let overlay_state = Arc::new(Mutex::new(OverlayState::new()));
        let cache_path = steamvr::app_dir().join("analysis_cache.json");
        let sessions_base = cfg_str(&cfg, "out_dir").map(PathBuf::from)
            .unwrap_or_else(crate::io::default_sessions_dir);
        let (analysis_tx, analysis_rx) = mpsc::channel::<AnalysisRequest>();
        let (upd_tx, upd_rx) = mpsc::channel::<AnalysisUpdate>();
        {
            let overlay = overlay_state.clone();
            let base = sessions_base.clone();
            let cache = cache_path.clone();
            thread::spawn(move || analysis_worker(base, cache, overlay, analysis_rx, upd_tx));
        }
        let mut app = App {
            cfg, cfg_path,
            rec: None,
            overlay_state: overlay_state.clone(),
            analysis_tx, analysis_rx: upd_rx, analysis_pending: false,
            pooled_rep: None, pool_len: 0,
            cache_path,
            feed: VecDeque::new(),
            feed_filter: [
                ("show/hide".into(), true),
                ("joined/left".into(), false),
                ("context".into(), false),
                ("meta/notes".into(), false),
            ].into_iter().collect(),
            sel_rep: None, sel_frames: vec![], sel_events: vec![],
            graph_sel: 0, result_sort: None, result_desc: true, result_cols: vec![true; 11], tab: 0,
            last_tick_ms: 0.0, last_inc_ms: None, last_full_ms: None,
            last_inc_time: None, last_full_time: None,
            debug_log: vec![], status_msg: "ready".into(), details_query: String::new(),
            result_sel: 0, detail_selected: None, log_text: String::new(), probe_text: String::new(),
            custom_topx: 10, custom_prop: 1, custom_kind: 0, purge_confirm: false, reprocess_confirm: false, hitch_sort: None, hitch_sort_desc: true, save_graph_pending: None,
        };
        // in-headset overlay: opt-in setting, off by default
        if app.cfg.get("overlay_enabled").and_then(|v| v.as_bool()).unwrap_or(false) {
            let port = app.cfg.get("overlay_port").and_then(|v| v.as_u64()).unwrap_or(8117) as u16;
            let _ = overlay::start_overlay_server(overlay_state.clone(), port);
        }
        app
    }

    fn sessions_base(&self) -> PathBuf {
        cfg_str(&self.cfg, "out_dir").map(PathBuf::from)
            .unwrap_or_else(crate::io::default_sessions_dir)
    }

    fn on_start(&mut self) {
        if self.rec.is_some() { return; }
        let out_dir = self.sessions_base().join(crate::recorder::chrono_like_ts_public());
        let log_dir = cfg_str(&self.cfg, "log_dir").map(PathBuf::from);
        let mut rec = Recorder::new(out_dir, log_dir, 0.03, !self.cfg.get("openvr").and_then(|v| v.as_bool()).unwrap_or(true), None);
        if rec.start().is_err() {
            self.status_msg = "could not start recording".into();
            return;
        }
        let arc = Arc::new(Mutex::new(rec));
        self.overlay_state.lock().unwrap().cur_rec = Some(arc.clone());
        self.rec = Some(arc);
        self.status_msg = "● RECORDING".into();
    }

    fn on_stop(&mut self) {
        if let Some(rec) = self.rec.take() {
            if let Ok(mut g) = rec.lock() { g.stop(); }
            self.overlay_state.lock().unwrap().cur_rec = None;
            self.status_msg = "■ stopped".into();
        }
    }

    fn refresh_results(&mut self) {
        // pooled across all sessions (initial full analysis)
        let dirs = session_dirs(&self.sessions_base());
        let mut frames_all = Vec::new();
        let mut events_all = Vec::new();
        for d in &dirs {
            if let Ok(f) = std::fs::read_to_string(d.join("frames.csv")) {
                let _ = f;
            }
            frames_all.extend(crate::analysis::load_session_frames(d));
            events_all.extend(load_own_events(d));
        }
        if frames_all.is_empty() { return; }
        let t0 = Instant::now();
        let rep = run_analysis(frames_all.clone(), events_all.clone(), &Opts::default());
        self.last_full_ms = Some(t0.elapsed().as_secs_f64() * 1000.0);
        self.last_full_time = Some(parse::iso_utc(now_epoch()));
        self.sel_rep = Some(rep.clone());
        self.overlay_state.lock().unwrap().last_rep = Some(rep);
        self.sel_frames = frames_all;
        self.sel_events = events_all;
    }

    /// Queue a background analysis pass (non-blocking; skipped if one
    /// is already running so the UI never waits on CSV loading).
    fn schedule_analysis(&mut self) {
        if !self.analysis_pending {
            self.analysis_pending = true;
            let _ = self.analysis_tx.send(AnalysisRequest::Tick);
        }
    }
    fn schedule_reprocess_all(&mut self) {
        // Force a rebuild even if a tick is already queued: the worker
        // coalesces and lets RebuildAll win.
        let _ = self.analysis_tx.send(AnalysisRequest::RebuildAll);
    }

    fn apply_analysis_update(&mut self, upd: AnalysisUpdate) {
        self.analysis_pending = false;
        self.pool_len = upd.pool_len;
        self.last_inc_ms = Some(upd.elapsed_ms);
        self.last_inc_time = Some(parse::iso_utc(now_epoch()));
        self.debug_log.push(format!("incremental: {} sessions -> {:.0} ms, pool={} pairs (async)",
            upd.n_sessions, upd.elapsed_ms, upd.pool_len));
        if self.debug_log.len() > 30 { self.debug_log.remove(0); }
        let is_single = upd.single.is_some();
        if let Some(single) = upd.single.clone() {
            if self.result_sel > 0 {
                if let Some(d) = session_dirs(&self.sessions_base()).get(self.result_sel - 1) {
                    if d == &single {
                        self.sel_rep = upd.rep.clone();
                        self.sel_frames = crate::analysis::load_session_frames(&single);
                        self.sel_events = load_own_events(&single);
                    }
                }
            }
        }
        if let Some(rep) = upd.rep {
            if !is_single { self.pooled_rep = Some(rep.clone()); }
            // Pooled live view only: a single-session selection is a
            // snapshot until Refresh, so graphs stay in sync with it.
            if !is_single && self.result_sel == 0 { self.sel_rep = Some(rep); }
        }
        if self.result_sel == 0 {
            if let Some((frames, events)) = upd.newest {
                self.sel_frames = frames;
                self.sel_events = events;
            }
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        apply_theme(ctx);
        if self.save_graph_pending.is_some() {
            ctx.input(|i| {
                for ev in &i.events {
                    if let egui::Event::Screenshot { image, .. } = ev {
                        if let Some((rect, path)) = self.save_graph_pending.take() {
                            self.save_graph_image(image, rect, ctx.pixels_per_point(), path);
                        }
                        break;
                    }
                }
            });
        }
        // auto-start recording on launch (once)
        static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
            self.on_start();
            self.log_text = if self.is_jp() { "記録中です。VRChat でアバターを表示 / 非表示に切り替えてください。切り替えの間は 5 秒以上あけ、1 アバターにつき少なくとも 5 回繰り返してください。その 5 秒の間は移動したりメニューを閉じたりしないでください。".into() } else { "Recording. Toggle avatars on and off in vrchat to collect data. Please wait at least 5 seconds between toggle, and repeat at least 5 times per avatar. Try not to move around or close your menu during those 5 seconds.".into() };
        }
        // live tick (~4 Hz): poll OpenVR + log tail, drain events into feed
        static LAST_LIVE: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
        let do_live = {
            let mut last = LAST_LIVE.lock().unwrap();
            if last.is_none() || last.unwrap().elapsed() > Duration::from_millis(250) {
                *last = Some(Instant::now()); true
            } else { false }
        };
        if do_live {
            if let Some(rec) = &self.rec {
                let mut pending = Vec::new();
                let mut close_on_steamvr_exit = false;
                if let Ok(mut g) = rec.lock() {
                    if g.running { g.tick(); }
                    pending = std::mem::take(&mut g.pending_events);
                    close_on_steamvr_exit = g.steamvr_exited;
                }
                if close_on_steamvr_exit {
                    self.on_stop();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                for ev in pending { self.push_feed(&ev); }
            }
        }
        // drain finished background analysis passes, then queue the next pass
        while let Ok(upd) = self.analysis_rx.try_recv() {
            self.apply_analysis_update(upd);
        }
        static LAST_TICK: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
        let mut last = LAST_TICK.lock().unwrap();
        if last.is_none() || last.unwrap().elapsed() > Duration::from_secs(5) {
            *last = Some(Instant::now());
            self.schedule_analysis();
        }
        drop(last);
        ctx.request_repaint_after(Duration::from_millis(250));

        // ---- sidebar navigation ----
        egui::SidePanel::left("nav").resizable(false).default_width(190.0).show(ctx, |ui| {
            ui.add_space(4.0);
            ui.label(egui::RichText::new("Benchmark Your Friends").heading());
            ui.label(egui::RichText::new(self.tr("avatar show/hide x SteamVR frametimes", "アバター表示/非表示 × SteamVR フレームタイム")).small().color(Color32::from_gray(150)));
            ui.add_space(10.0);
            ui.separator();
            let nav: [(&str, &str, &str); 8] = [
                ("●", "Record", "記録"), ("▲", "Results", "結果"), ("◈", "Graphs", "グラフ"),
                ("✎", "Custom Graph", "カスタムグラフ"), ("≡", "Details", "詳細"),
                ("⚙", "Debug", "デバッグ"), ("★", "Settings", "設定"),
                ("⧖", "Hitches", "ヒッチ"),
            ];
            for (i, (icon, en, ja)) in nav.iter().enumerate() {
                if ui.selectable_label(self.tab == i, format!("{icon}  {}", self.tr(en, ja))).clicked() { self.tab = i; }
            }
            ui.add_space(12.0);
            ui.separator();
            let st = self.rec_status();
            if st.as_ref().map_or(false, |x| x.running) { ui.label(egui::RichText::new(if self.is_jp() { "● 記録中" } else { "● RECORDING" }).color(GOOD)); }
            else if st.is_some() { ui.label(egui::RichText::new(self.tr("■ stopped", "■ 停止")).color(WARN)); }
            else { ui.label(egui::RichText::new(self.tr("idle", "待機中")).color(Color32::GRAY)); }
            if let Some(st) = st {
                ui.label(egui::RichText::new(format!("{} {} · {} {}", st.frames, self.tr("frames", "フレーム"), st.events, self.tr("events", "イベント"))).small().monospace());
            }
            if self.cfg.get("overlay_enabled").and_then(|v| v.as_bool()).unwrap_or(false) {
                ui.label(egui::RichText::new(format!("overlay 127.0.0.1:{}", self.cfg.get("overlay_port").and_then(|v| v.as_u64()).unwrap_or(8117))).small().monospace());
            }
        });

        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.horizontal(|ui| {
                let recording = self.rec_status().map_or(false, |st| st.running);
                if ui.button(if recording { self.tr("■ Stop", "■ 停止") } else { self.tr("▶ Start", "▶ 開始") }).clicked() {
                    if recording { self.on_stop(); } else { self.on_start(); }
                }
                if let Some(st) = self.rec_status() {
                    ui.label(egui::RichText::new(format!("{}  {:02}:{:02}", if st.running { if self.is_jp() { "● 記録中" } else { "● RECORDING" } } else { self.tr("■ stopped", "■ 停止") }, (st.elapsed / 60.0) as i64, (st.elapsed % 60.0) as i64)).color(if st.running { GOOD } else { WARN }));
                    ui.label(egui::RichText::new(format!("{} {} · {} {}", st.frames, self.tr("frames", "フレーム"), st.events, self.tr("events", "イベント"))).monospace());
                } else {
                    ui.label(self.tr("idle", "待機中"));
                }
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            match self.tab {
                0 => self.ui_record(ui),
                1 => self.ui_results(ui),
                2 => self.ui_graphs(ui),
                3 => self.ui_custom(ui),
                4 => self.ui_details(ui),
                5 => self.ui_debug(ui),
                6 => self.ui_settings(ui),
                _ => self.ui_hitches(ui),
            }
        });
    }
}

impl App {
    fn is_jp(&self) -> bool {
        self.cfg.get("language").and_then(|v| v.as_str()) == Some("ja")
    }
    fn tr(&self, en: &'static str, ja: &'static str) -> &'static str {
        if self.is_jp() { ja } else { en }
    }

    fn rec_status(&self) -> Option<crate::recorder::Status> {
        self.rec.as_ref().and_then(|r| r.lock().ok().map(|mut g| g.status()))
    }

    fn push_feed(&mut self, ev: &Event) {
        let t = ev.ts.as_deref().map(|s| if s.len() >= 19 { s[11..19].to_string() } else { s.to_string() }).unwrap_or_else(|| "?".into());
        let who = ev.name.clone().unwrap_or_default();
        let mut det: Vec<String> = Vec::new();
        if ev.no_frames { det.push("⚠ no frame data".into()); }
        match ev.kind.as_str() {
            "moderation" => det.push(ev.state.clone().unwrap_or_else(|| "?".into()).to_uppercase()),
            "switch" => det.push(format!("-> {}", ev.avatar.clone().unwrap_or_default())),
            "world" | "camera" => det.push(ev.detail.clone().unwrap_or_default()),
            "asset_download" | "asset_unpack" => det.push(ev.detail.clone().unwrap_or_default()),
            _ => {}
        }
        // ids stay internal; the display name is already in `who`
        let cat = match ev.kind.as_str() {
            "moderation" => "show/hide",
            "joined" | "left" => "joined/left",
            "world" | "camera" | "scene" => "context",
            _ => "meta/notes",
        };
        self.feed.push_back((t, ev.kind.clone(), who, det.join("  "), cat.into()));
        while self.feed.len() > 1000 { self.feed.pop_front(); }
        self.overlay_state.lock().unwrap().add_event(ev.clone());
    }

    fn session_choices(&self) -> Vec<String> {
        let mut v = vec![if self.is_jp() { "すべてのセッション（統合）".to_string() } else { "All sessions (pooled)".to_string() }];
        for d in session_dirs(&self.sessions_base()) { v.push(d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()); }
        v
    }

    fn refresh_selected(&mut self) {
        let dirs = session_dirs(&self.sessions_base());
        if self.result_sel == 0 {
            // Pooled view comes from the background incremental worker;
            // never block the UI thread on a full re-analysis.
            if let Some(r) = self.pooled_rep.clone() { self.sel_rep = Some(r); }
            self.schedule_analysis();
        } else if let Some(d) = dirs.get(self.result_sel.wrapping_sub(1)) {
            // Single session: analyze on the worker thread too.
            let _ = self.analysis_tx.send(AnalysisRequest::Single(d.clone()));
        }
    }

    fn save_graph_image(&mut self, image: &egui::ColorImage, rect: egui::Rect, ppp: f32, path: PathBuf) {
        let x0 = (rect.min.x * ppp).round().max(0.0) as usize;
        let y0 = (rect.min.y * ppp).round().max(0.0) as usize;
        let x1 = ((rect.max.x * ppp).round() as usize).min(image.width());
        let y1 = ((rect.max.y * ppp).round() as usize).min(image.height());
        if x1 <= x0 || y1 <= y0 { self.status_msg = "graph save failed: empty region".into(); return; }
        let mut pixels = Vec::with_capacity((x1 - x0) * (y1 - y0) * 4);
        for y in y0..y1 {
            for x in x0..x1 {
                let c = image.pixels[y * image.width() + x];
                pixels.extend_from_slice(&[c.r(), c.g(), c.b(), c.a()]);
            }
        }
        if let Some(parent) = path.parent() { let _ = std::fs::create_dir_all(parent); }
        match write_png_rgba(&path, x1 - x0, y1 - y0, &pixels) {
            Ok(()) => self.status_msg = format!("saved graph to {}", path.display()),
            Err(e) => self.status_msg = format!("graph save failed: {e}"),
        }
    }

    fn export_csv(&mut self, name: &str, header: &[&str], rows: Vec<Vec<String>>) {
        let path = self.sessions_base().join(name);
        let mut out = header.join(",");
        for r in &rows { out.push('\n'); out.push_str(&r.iter().map(|c| format!("\"{}\"", c.replace('"', "\"\""))).collect::<Vec<_>>().join(",")); }
        match std::fs::write(&path, out) {
            Ok(_) => self.status_msg = format!("wrote {}", path.display()),
            Err(e) => self.status_msg = format!("export failed: {e}"),
        }
    }

    fn open_sessions_folder(&self) {
        let base = self.sessions_base();
        let _ = std::fs::create_dir_all(&base);
        #[cfg(target_os = "windows")]
        let _ = std::process::Command::new("explorer").arg(&base).spawn();
        #[cfg(not(target_os = "windows"))]
        let _ = std::process::Command::new("xdg-open").arg(&base).spawn();
    }
}

impl App {
    fn ui_record(&mut self, ui: &mut egui::Ui) {
        ui.heading(self.tr("Live capture", "ライブキャプチャ"));
        ui.label(egui::RichText::new(self.tr("Recording starts automatically on launch. Close the window to stop.", "起動時に自動で記録を開始します。ウィンドウを閉じると停止します。")).color(Color32::from_gray(160)));
        ui.add_space(6.0);
        // stat cards: wrap to the window width instead of a fixed row
        let st = self.rec_status();
        ui.horizontal_wrapped(|ui| {
            stat_card(ui, self.tr("FRAMES", "フレーム"), &st.as_ref().map_or("0".into(), |x| x.frames.to_string()), st.as_ref().and_then(|x| x.rate.map(|r| format!("{r:.1} f/s"))).unwrap_or_default().as_str());
            stat_card(ui, self.tr("EVENTS", "イベント"), &st.as_ref().map_or("0".into(), |x| x.events.to_string()), "");
            stat_card(ui, self.tr("MED GPU", "中央値 GPU"), &st.as_ref().and_then(|x| x.med_gpu).map_or("—".into(), |v| format!("{v:.1} ms")), "");
            stat_card(ui, self.tr("OPENVR", "OpenVR"), st.as_ref().and_then(|x| x.openvr.clone()).unwrap_or_else(|| self.tr("connecting…", "接続中…").into()).as_str(), st.as_ref().and_then(|x| x.stride).map(|v| format!("stride {v}")).unwrap_or_default().as_str());
        });
        ui.add_space(6.0);
        if let Some(st) = &st {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(egui::RichText::new(format!("{}: {}   {}: {} ({})", self.tr("state", "状態"), if st.running { if self.is_jp() { "● 記録中" } else { "● RECORDING" } } else { self.tr("stopped", "停止") }, self.tr("scene", "シーン"), if st.scene_app.is_empty() { "?" } else { &st.scene_app }, if st.scene_pid == 0 { "—".to_string() } else { st.scene_pid.to_string() })).monospace());
                ui.label(egui::RichText::new(format!("{}: {} · {} {} · {} {}", self.tr("openvr", "OpenVR"), st.openvr.clone().unwrap_or_else(|| self.tr("connecting…", "接続中…").into()), self.tr("connects", "接続"), st.connects, self.tr("errors", "エラー"), st.errors)).monospace());
                if let Some(f) = &st.log_file { ui.label(egui::RichText::new(format!("log: {}", PathBuf::from(f).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())).monospace()); }
            });
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(self.tr("events feed:", "イベントフィード:"));
            let jp = self.is_jp();
            for (name, val) in self.feed_filter.iter_mut() {
                let label = match name.as_str() {
                    "show/hide" => if jp { "表示/非表示" } else { "show/hide" },
                    "joined/left" => if jp { "参加/退出" } else { "joined/left" },
                    "context" => if jp { "コンテキスト" } else { "context" },
                    _ => if jp { "メタ/メモ" } else { "meta/notes" },
                };
                ui.checkbox(val, label);
            }
        });
        egui::Frame::group(ui.style()).show(ui, |ui| {
            let feed_h = (ui.available_height() - 200.0).clamp(120.0, 4000.0);
        egui::ScrollArea::vertical().max_height(feed_h).show(ui, |ui| {
                let mut shown = 0;
                for (t, kind, who, detail, cat) in self.feed.iter().rev() {
                    if !self.feed_filter.get(cat.as_str()).copied().unwrap_or(false) { continue; }
                    let col = match kind.as_str() { "moderation" => if detail.to_uppercase().starts_with("SHOW") { GOOD } else { BAD }, "joined" | "left" => ACCENT, _ => Color32::from_gray(170) };
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(t.clone()).monospace().color(Color32::from_gray(150)));
                        ui.label(egui::RichText::new(format!("[{kind}]")).color(col));
                        ui.label(who.clone());
                        ui.label(egui::RichText::new(detail.clone()).color(Color32::from_gray(170)));
                    });
                    shown += 1; if shown > 200 { break; }
                }
                if shown == 0 { ui.label(egui::RichText::new(self.tr("no events yet — toggle an avatar in VRChat", "まだイベントがありません — VRChat でアバターを表示/非表示にしてください")).color(Color32::from_gray(140))); }
            });
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.horizontal_wrapped(|ui| {
        let mut openvr = self.cfg.get("openvr").and_then(|v| v.as_bool()).unwrap_or(true);
            if ui.checkbox(&mut openvr, self.tr("OpenVR frametimes", "OpenVR フレームタイム")).changed() {
                self.cfg.insert("openvr".into(), serde_json::json!(openvr));
                crate::io::save_config(&self.cfg, self.cfg_path.as_deref());
            }
            if ui.button(self.tr("Analyze last session", "直前のセッションを分析")).clicked() { self.refresh_results(); }
            if ui.button(self.tr("Probe SteamVR", "SteamVR を確認")).clicked() {
                match crate::openvr::OpenVrClient::new().1 {
                    Ok(()) => self.probe_text = if self.is_jp() { "SteamVR に接続しました".into() } else { "SteamVR connected".into() },
                    Err(e) => self.probe_text = format!("probe: {e}"),
                }
            }
            if ui.button(self.tr("Open sessions folder", "セッションフォルダを開く")).clicked() { self.open_sessions_folder(); }
        });
        });
        if !self.probe_text.is_empty() { ui.label(egui::RichText::new(self.probe_text.clone()).monospace()); }
        if !self.log_text.is_empty() {
            egui::Frame::group(ui.style()).show(ui, |ui| { ui.monospace(&self.log_text); });
        }
    }


    /// Sorted rows for the Results table (default: worst-delta ranking,
    /// all rows, not just top 10). Sorting state is in result_sort.
    fn results_rows(&self, rep: &Rep) -> Vec<crate::analysis::Row> {
        let mut rows = rep.rows.clone();
        if let Some(col) = self.result_sort {
            let desc = self.result_desc;
            rows.sort_by(|a, b| {
                let ord = match col {
                    1 => a.avatar.to_lowercase().cmp(&b.avatar.to_lowercase())
                        .then_with(|| a.worn_by.to_lowercase().cmp(&b.worn_by.to_lowercase())),
                    2 => a.delta("frame").partial_cmp(&b.delta("frame")).unwrap(),
                    3 => a.delta("gpu").partial_cmp(&b.delta("gpu")).unwrap(),
                    4 => a.delta("cpu").partial_cmp(&b.delta("cpu")).unwrap(),
                    5 => tier_rank(&a.tier).cmp(&tier_rank(&b.tier)),
                    6 => a.n_pairs.cmp(&b.n_pairs),
                    7 => a.n_samples.cmp(&b.n_samples),
                    8 => a.n_dq.cmp(&b.n_dq).then_with(|| a.n_considered.cmp(&b.n_considered)),
                    9 => a.sign_agreement.partial_cmp(&b.sign_agreement).unwrap(),
                    10 => a.confidence.cmp(&b.confidence),
                    _ => std::cmp::Ordering::Equal,
                };
                if desc { ord.reverse() } else { ord }
            });
        } else {
            rows.sort_by(|a, b| {
                let worst = |r: &crate::analysis::Row| ["frame", "gpu", "cpu"].iter()
                    .map(|m| r.delta(m).abs()).fold(0.0f64, f64::max);
                worst(b).partial_cmp(&worst(a)).unwrap()
                    .then_with(|| b.delta("gpu").abs().partial_cmp(&a.delta("gpu").abs()).unwrap())
                    .then_with(|| a.avatar.cmp(&b.avatar))
            });
        }
        rows
    }

    fn ui_results(&mut self, ui: &mut egui::Ui) {
        ui.heading(self.tr("Results", "結果"));
        ui.horizontal(|ui| {
            let choices = self.session_choices();
            if choices.len() > (self.result_sel + 0).min(usize::MAX) {
                egui::ComboBox::from_label(self.tr("data", "データ")).selected_text(choices.get(self.result_sel).cloned().unwrap_or_default())
                    .show_ui(ui, |ui| {
                        for (i, c) in choices.iter().enumerate() {
                            if ui.selectable_value(&mut self.result_sel, i, c.clone()).clicked() { self.refresh_selected(); }
                        }
                    });
            }
            if ui.button(self.tr("Refresh analysis", "分析を更新")).clicked() { self.refresh_selected(); }
            if ui.button(self.tr("Export to CSV", "CSV にエクスポート")).clicked() { self.export_results_current(); }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(self.tr("Columns:", "列:"));
            for (i, h) in RESULT_COL_HEADERS.iter().enumerate() {
                ui.checkbox(&mut self.result_cols[i], *h);
            }
        });
        let Some(rep) = self.sel_rep.as_ref() else {
            ui.label(egui::RichText::new(self.tr("no data yet — record a session first", "データがありません — まずセッションを記録してください")).color(Color32::from_gray(160)));
            return;
        };
        let n_pairs: usize = rep.rows.iter().map(|r| r.n_pairs).sum();
        let summary = format!("{} {} · {} {} · HIGH {} · MEDIUM {} · LOW {} · VERY LOW {}", rep.rows.len(), self.tr("avatars", "アバター"), n_pairs, self.tr("pairs", "ペア数"),
            rep.rows.iter().filter(|r| r.tier == "HIGH").count(),
            rep.rows.iter().filter(|r| r.tier == "MEDIUM").count(),
            rep.rows.iter().filter(|r| r.tier == "LOW").count(),
            rep.rows.iter().filter(|r| r.tier == "VERY LOW").count());
        ui.label(egui::RichText::new(summary).monospace().color(Color32::from_gray(160)));
        ui.add_space(4.0);
        let rows = self.results_rows(rep);
        egui::ScrollArea::vertical().show(ui, |ui| {
          egui::ScrollArea::horizontal().show(ui, |ui| {
            ui.set_min_width(1100.0);
            egui::Grid::new("results").striped(true).show(ui, |ui| {
                for (ci, h) in RESULT_COL_HEADERS.iter().enumerate() {
                    if !self.result_cols[ci] { continue; }
                    let arrow = if self.result_sort == Some(ci) { if self.result_desc { " ▼" } else { " ▲" } } else { "" };
                    if ui.button(egui::RichText::new(format!("{h}{arrow}"))).clicked() {
                        if self.result_sort == Some(ci) { self.result_desc = !self.result_desc; }
                        else {
                            self.result_sort = Some(ci);
                            // text column: ascending first; numbers: descending first
                            self.result_desc = ci != 1;
                        }
                    }
                }
                ui.end_row();
                for (i, r) in rows.iter().enumerate() {
                    for (ci, _) in RESULT_COL_HEADERS.iter().enumerate() {
                        if !self.result_cols[ci] { continue; }
                        match ci {
                            0 => { ui.label(format!("{}", i + 1)); }
                            1 => { ui.label(row_label(r)); }
                            2 => { ui.label(egui::RichText::new(delta_text(r.delta("frame"))).color(if r.delta("frame") >= 0.0 { BAD } else { GOOD })); }
                            3 => { ui.label(egui::RichText::new(delta_text(r.delta("gpu"))).color(if r.delta("gpu") >= 0.0 { BAD } else { GOOD })); }
                            4 => { ui.label(egui::RichText::new(delta_text(r.delta("cpu"))).color(if r.delta("cpu") >= 0.0 { BAD } else { GOOD })); }
                            5 => { ui.label(egui::RichText::new(&r.tier).strong().color(tier_color(&r.tier))); }
                            6 => { ui.label(r.n_pairs.to_string()); }
                            7 => { ui.label(r.n_samples.to_string()); }
                            8 => { ui.label(format!("{}/{}", r.n_dq, r.n_considered)); }
                            9 => { ui.label(format!("{:.2}", r.sign_agreement)); }
                            10 => { ui.horizontal(|ui| { ui.add(egui::ProgressBar::new(r.confidence as f32 / 100.0).desired_width(60.0)); ui.label(r.confidence.to_string()); }); }
                            _ => {}
                        }
                    }
                    ui.end_row();
                }
            });
          });
        });
        ui.label(egui::RichText::new(self.tr("Confidence = f(pairs, sign agreement, both toggle directions, tier, drift). Δ = shown − hidden (ms). Click a column header to sort.", "信頼度 = f(ペア数、符号一致、両方向の切り替え、ティア、ドリフト)。Δ = 表示 − 非表示（ms）。列ヘッダをクリックしてソート。")).small().color(Color32::from_gray(140)));
    }

    fn export_results_current(&mut self) {
        let Some(rep) = self.sel_rep.clone() else { self.status_msg = "nothing to export".into(); return };
        let rows = self.results_rows(&rep);
        let mut header: Vec<&str> = Vec::new();
        let mut out: Vec<Vec<String>> = Vec::new();
        for (ci, _) in RESULT_COL_HEADERS.iter().enumerate() {
            if self.result_cols[ci] { header.push(RESULT_COL_EXPORT[ci]); }
        }
        for (i, r) in rows.iter().enumerate() {
            let mut rec: Vec<String> = Vec::new();
            for (ci, _) in RESULT_COL_HEADERS.iter().enumerate() {
                if !self.result_cols[ci] { continue; }
                rec.push(match ci {
                    0 => (i + 1).to_string(),
                    1 => row_label(r),
                    2 => format!("{:+.2}", r.delta("frame")),
                    3 => format!("{:+.2}", r.delta("gpu")),
                    4 => format!("{:+.2}", r.delta("cpu")),
                    5 => r.tier.clone(),
                    6 => r.n_pairs.to_string(),
                    7 => r.n_samples.to_string(),
                    8 => format!("{}/{}", r.n_dq, r.n_considered),
                    9 => format!("{:.2}", r.sign_agreement),
                    10 => r.confidence.to_string(),
                    _ => String::new(),
                });
            }
            out.push(rec);
        }
        self.export_csv("results.csv", &header, out);
    }

    fn ui_graphs(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let choices = self.session_choices();
            egui::ComboBox::from_label(self.tr("data", "データ")).selected_text(choices.get(self.result_sel).cloned().unwrap_or_default())
                .show_ui(ui, |ui| {
                    for (i, c) in choices.iter().enumerate() {
                        if ui.selectable_value(&mut self.result_sel, i, c.clone()).clicked() { self.refresh_selected(); }
                    }
                });
            if ui.button(self.tr("Refresh analysis", "分析を更新")).clicked() { self.refresh_selected(); }
            ui.label(egui::RichText::new(self.tr("All graphs plot the same analysis as Results (same rows); each just re-ranks the top 10 by its own metric.", "すべてのグラフは結果と同じ分析を表示します。各グラフは上位 10 件を独自の指標で再ランキングします。")).small().color(Color32::from_gray(150)));
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            for (idx, (en, ja)) in GRAPH_KINDS.iter().enumerate() {
                if ui.selectable_label(self.graph_sel == idx, self.tr(en, ja)).clicked() { self.graph_sel = idx; }
            }
        });
        ui.horizontal(|ui| {
            if ui.button(self.tr("Redraw", "再描画")).clicked() { /* redraw happens every frame */ }
            if ui.button(self.tr("Export data CSV", "データ CSV をエクスポート")).clicked() {
                if let Some(rep) = self.sel_rep.clone() {
                    let rows: Vec<Vec<String>> = rep.rows.iter().map(|r| vec![r.avatar.clone(), format!("{:+.2}", r.delta("frame")), format!("{:+.2}", r.delta("gpu")), format!("{:+.2}", r.delta("cpu")), r.n_pairs.to_string(), r.confidence.to_string(), r.tier.clone()]).collect();
                    self.export_csv("graph_data.csv", &["avatar", "dframe", "dgpu", "dcpu", "pairs", "conf", "confidence"], rows);
                }
            }
            if let Some(rep) = &self.sel_rep {
                ui.label(egui::RichText::new(format!("{} {} · {} {}", rep.rows.len(), self.tr("avatars", "アバター"), rep.rows.iter().map(|r| r.n_pairs).sum::<usize>(), self.tr("pairs", "ペア数"))).small().color(Color32::from_gray(150)));
            }
        });
        egui::Frame::canvas(ui.style()).show(ui, |ui| {
            let avail = ui.available_size();
            let want = egui::vec2(avail.x.max(200.0), avail.y.max(160.0));
            let (rect, resp) = ui.allocate_at_least(want, Sense::hover());
            resp.context_menu(|ui| {
                if ui.button(self.tr("Save graph to disk", "グラフを保存")).clicked() {
                    let default_name = format!("graph_{}.png", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0));
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("PNG image", &["png"])
                        .set_file_name(default_name)
                        .save_file() {
                        self.save_graph_pending = Some((rect, path));
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Screenshot);
                    }
                    ui.close_menu();
                }
            });
            let painter = ui.painter_at(rect);
            self.draw_graph(&painter, rect, ui.ctx());
        });
    }

    fn ui_custom(&mut self, ui: &mut egui::Ui) {
        ui.heading(self.tr("Custom graph", "カスタムグラフ"));
        ui.label(egui::RichText::new(self.tr("Same analysis as Results, re-ranked by the property you pick.", "結果と同じ分析を、選んだプロパティで再ランキングします。")).color(Color32::from_gray(160)));
        ui.horizontal_wrapped(|ui| {
            ui.label(self.tr("Top X:", "上位 X 件:"));
            let top_unit = self.tr("avatars", "アバター"); ui.add(egui::Slider::new(&mut self.custom_topx, 1..=50).text(top_unit));
            ui.label(self.tr("Property:", "プロパティ:"));
            for (i, (name, _)) in CUSTOM_PROPS.iter().enumerate() {
                let label = match *name { "confidence" => self.tr("confidence", "信頼度"), "pairs" => self.tr("pairs", "ペア数"), "sign agreement" => self.tr("sign agreement", "符号一致"), _ => *name };
                if ui.selectable_label(self.custom_prop == i, label).clicked() { self.custom_prop = i; }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(self.tr("Graph type:", "グラフの種類:"));
            for (i, (en, ja)) in CUSTOM_KINDS.iter().enumerate() {
                if ui.selectable_label(self.custom_kind == i, self.tr(en, ja)).clicked() { self.custom_kind = i; }
            }
        });
        ui.add_space(4.0);
        egui::Frame::canvas(ui.style()).show(ui, |ui| {
            let avail = ui.available_size();
            let want = egui::vec2(avail.x.max(200.0), avail.y.max(160.0));
            let (rect, resp) = ui.allocate_at_least(want, Sense::hover());
            resp.context_menu(|ui| {
                if ui.button(self.tr("Save graph to disk", "グラフを保存")).clicked() {
                    let default_name = format!("graph_{}.png", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0));
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("PNG image", &["png"])
                        .set_file_name(default_name)
                        .save_file() {
                        self.save_graph_pending = Some((rect, path));
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Screenshot);
                    }
                    ui.close_menu();
                }
            });
            let painter = ui.painter_at(rect);
            let Some(rep) = self.sel_rep.clone() else {
                painter.text(rect.left_top() + egui::vec2(8.0, 8.0), egui::Align2::LEFT_TOP,
                             if self.is_jp() { "データがありません" } else { "no data yet" }, egui::FontId::proportional(13.0), Color32::BLACK);
                return;
            };
            let prop = CUSTOM_PROPS[self.custom_prop. min(CUSTOM_PROPS.len() - 1)].1;
            match self.custom_kind {
                1 => self.draw_split_limit(&painter, rect, &rep.rows, self.custom_topx),
                2 => self.draw_custom_scatter(&painter, rect, &rep.rows, prop, self.custom_topx),
                3 => self.draw_custom_bars(&painter, rect, &rep.rows, prop, self.custom_topx, true),
                _ => self.draw_custom_bars(&painter, rect, &rep.rows, prop, self.custom_topx, false),
            }
        });
    }

    fn draw_custom_bars(&self, painter: &egui::Painter, rect: Rect,
                        rows: &[crate::analysis::Row], prop: &str, limit: usize, from_zero: bool) {
        painter.rect_filled(rect, 3.0, Color32::WHITE);
        let mut entries: Vec<crate::analysis::Row> = rows.iter()
            .filter(|r| r.n_pairs >= 2).cloned().collect();
        entries.sort_by(|a, b| prop_value(b, prop).abs().partial_cmp(&prop_value(a, prop).abs()).unwrap());
        entries.truncate(limit.max(1));
        if entries.is_empty() {
            painter.text(rect.left_top() + egui::vec2(8.0, 8.0), egui::Align2::LEFT_TOP,
                         "no avatars with >=2 pairs yet", egui::FontId::proportional(13.0), Color32::BLACK);
            return;
        }
        let left = 340.0;
        let plot_w = (rect.width() - left - 90.0).max(50.0);
        let top = rect.top() + 30.0;
        let plot_h = (rect.bottom() - top - 20.0).max(50.0);
        let maxv = entries.iter().map(|r| prop_value(r, prop).abs() + prop_err(r, prop)).fold(0.0f64, f64::max).max(1e-6);
        let origin_x = if from_zero { rect.left() + left } else { rect.left() + left + plot_w * 0.5 };
        let x_of = |v: f64| if from_zero {
            origin_x + (v.max(0.0) / maxv) as f32 * plot_w
        } else {
            origin_x + (v / maxv) as f32 * plot_w * 0.5
        };
        painter.line_segment([egui::pos2(origin_x, top), egui::pos2(origin_x, top + plot_h)], egui::Stroke::new(1.0, Color32::from_gray(120)));
        let row_h = plot_h / entries.len() as f32;
        for (i, r) in entries.iter().enumerate() {
            let y = top + i as f32 * row_h + (row_h - 14.0) / 2.0;
            painter.text(egui::pos2(rect.left() + left - 8.0, y + 7.0), egui::Align2::RIGHT_CENTER,
                         two_line_label(r), egui::FontId::monospace(11.0), Color32::BLACK);
            let v = prop_value(r, prop);
            let (x0, x1) = if from_zero || v >= 0.0 { (origin_x, x_of(v)) } else { (x_of(v), origin_x) };
            let color = match r.tier.as_str() {
                "HIGH" => Color32::from_rgb(46, 125, 50),
                "MEDIUM" => Color32::from_rgb(239, 108, 0),
                "LOW" => Color32::from_rgb(220, 80, 40),
                "VERY LOW" => Color32::from_gray(158),
                _ => Color32::from_gray(158),
            };
            painter.rect(egui::Rect::from_min_max(egui::pos2(x0, y), egui::pos2(x1, y + 14.0)), 3.0, color, egui::Stroke::default());
            let err = prop_err(r, prop);
            if err > 0.0 && !from_zero {
                let yc = y + 7.0;
                let (xa, xb) = (x_of(v - err), x_of(v + err));
                painter.line_segment([egui::pos2(xa, yc), egui::pos2(xb, yc)], egui::Stroke::new(2.0, Color32::from_gray(120)));
                painter.line_segment([egui::pos2(xa, yc - 4.0), egui::pos2(xa, yc + 4.0)], egui::Stroke::new(2.0, Color32::from_gray(120)));
                painter.line_segment([egui::pos2(xb, yc - 4.0), egui::pos2(xb, yc + 4.0)], egui::Stroke::new(2.0, Color32::from_gray(120)));
                painter.text(egui::pos2((xa + xb) / 2.0, yc), egui::Align2::CENTER_CENTER, sig3(v), egui::FontId::monospace(11.0), Color32::BLACK);
            } else {
                painter.text(egui::pos2(x1 + 6.0, y + 7.0), egui::Align2::LEFT_CENTER, sig3(v), egui::FontId::monospace(11.0), Color32::BLACK);
            }
        }
    }

    fn draw_custom_scatter(&self, painter: &egui::Painter, rect: Rect,
                           rows: &[crate::analysis::Row], prop: &str, limit: usize) {
        painter.rect_filled(rect, 3.0, Color32::WHITE);
        let y_metric = if prop == "gpu" { "frame" } else { "gpu" };
        let mut entries: Vec<&crate::analysis::Row> = rows.iter().filter(|r| r.n_pairs >= 2).collect();
        entries.sort_by(|a, b| {
            let ka = prop_value(a, prop).abs().max(a.delta(y_metric).abs());
            let kb = prop_value(b, prop).abs().max(b.delta(y_metric).abs());
            kb.partial_cmp(&ka).unwrap()
        });
        entries.truncate(limit.max(1));
        if entries.is_empty() {
            painter.text(rect.left_top() + egui::vec2(8.0, 8.0), egui::Align2::LEFT_TOP,
                         "no avatars with >=2 pairs yet", egui::FontId::proportional(13.0), Color32::BLACK);
            return;
        }
        let left = 60.0;
        let plot_w = (rect.width() - left - 30.0).max(50.0);
        let top = rect.top() + 30.0;
        let plot_h = (rect.bottom() - top - 40.0).max(50.0);
        let xmax = entries.iter().map(|r| prop_value(r, prop).abs()).fold(0.0f64, f64::max).max(1e-6) * 1.1;
        let ymax = entries.iter().map(|r| r.delta(y_metric).abs()).fold(0.0f64, f64::max).max(1e-6) * 1.1;
        let sx = |x: f64| rect.left() + left + plot_w / 2.0 + (x / xmax) as f32 * plot_w / 2.0;
        let sy = |y: f64| top + plot_h / 2.0 - (y / ymax) as f32 * plot_h / 2.0;
        painter.line_segment([egui::pos2(rect.left() + left, sy(0.0)), egui::pos2(rect.left() + left + plot_w, sy(0.0))], egui::Stroke::new(1.0, Color32::GRAY));
        painter.line_segment([egui::pos2(sx(0.0), top), egui::pos2(sx(0.0), top + plot_h)], egui::Stroke::new(1.0, Color32::GRAY));
        painter.text(egui::pos2(rect.left() + 8.0, top - 8.0), egui::Align2::LEFT_BOTTOM,
                     format!("x: {prop}   y: Δ{y_metric}"), egui::FontId::monospace(11.0), Color32::BLACK);
        for r in &entries {
            let color = match r.tier.as_str() {
                "HIGH" => Color32::from_rgb(46, 125, 50),
                "MEDIUM" => Color32::from_rgb(239, 108, 0),
                "LOW" => Color32::from_rgb(220, 80, 40),
                "VERY LOW" => Color32::from_gray(158),
                _ => Color32::from_gray(158),
            };
            painter.circle_filled(egui::pos2(sx(prop_value(r, prop)), sy(r.delta(y_metric))), 3.0 + (r.n_pairs as f32).min(6.0), color);
        }
    }

    fn draw_graph(&mut self, painter: &egui::Painter, rect: Rect, _ctx: &egui::Context) {
        let Some(rep) = self.sel_rep.clone() else {
            painter.text(rect.left_top() + egui::vec2(8.0, 8.0), egui::Align2::LEFT_TOP,
                         if self.is_jp() { "データがありません" } else { "no data yet" }, egui::FontId::proportional(13.0), Color32::BLACK);
            return;
        };
        match self.graph_sel {
            3 => self.draw_split_limit(painter, rect, &rep.rows, 10),
            1 => self.draw_bars(painter, rect, &rep.rows, "gpu", 10),
            2 => self.draw_bars(painter, rect, &rep.rows, "cpu", 10),
            0 => self.draw_bars_max(painter, rect, &rep.rows),
            _ => self.draw_bars(painter, rect, &rep.rows, "frame", 10),
        }
    }

    /// Top 10 worst by the largest of Δframe / Δgpu / Δcpu per avatar;
    /// the bar shows that winning metric's value.
    fn draw_bars_max(&self, painter: &egui::Painter, rect: Rect, rows: &[crate::analysis::Row]) {
        painter.rect_filled(rect, 3.0, Color32::WHITE);
        let mut entries: Vec<(crate::analysis::Row, &'static str, f64, f64)> = rows.iter()
            .filter(|r| r.n_pairs >= 2)
            .map(|r| {
                let (m, v) = ["frame", "gpu", "cpu"].iter()
                    .map(|m| (*m, r.delta(m)))
                    .max_by(|a, b| a.1.abs().partial_cmp(&b.1.abs()).unwrap())
                    .unwrap();
                (r.clone(), m, v, r.err.get(m).copied().unwrap_or(0.0))
            }).collect();
        entries.sort_by(|a, b| b.2.abs().partial_cmp(&a.2.abs()).unwrap());
        entries.truncate(10);
        if entries.is_empty() {
            painter.text(rect.left_top() + egui::vec2(8.0, 8.0), egui::Align2::LEFT_TOP,
                         "no avatars with >=2 pairs yet", egui::FontId::proportional(13.0), Color32::BLACK);
            return;
        }
        let left = 340.0;
        let plot_w = (rect.width() - left - 90.0).max(50.0);
        let top = rect.top() + 30.0;
        let plot_h = (rect.bottom() - top - 20.0).max(50.0);
        let maxv = entries.iter().map(|(_, _, v, e)| v.abs() + e).fold(0.0f64, f64::max).max(1e-6);
        let zero_x = rect.left() + left + plot_w * 0.5;
        let x_of = |v: f64| zero_x + (v / maxv) as f32 * plot_w * 0.5;
        painter.line_segment([egui::pos2(zero_x, top), egui::pos2(zero_x, top + plot_h)], egui::Stroke::new(1.0, Color32::from_gray(120)));
        let row_h = plot_h / entries.len() as f32;
        for (i, (r, m, v, err)) in entries.iter().enumerate() {
            let y = top + i as f32 * row_h + (row_h - 14.0) / 2.0;
            painter.text(egui::pos2(rect.left() + left - 8.0, y + 7.0), egui::Align2::RIGHT_CENTER,
                         format!("{} ({m})", two_line_label(r)), egui::FontId::monospace(11.0), Color32::BLACK);
            let (x0, x1) = if *v >= 0.0 { (zero_x, x_of(*v)) } else { (x_of(*v), zero_x) };
            let color = if *v >= 0.0 { Color32::from_rgb(240, 100, 100) } else { Color32::from_rgb(80, 200, 130) };
            painter.rect(egui::Rect::from_min_max(egui::pos2(x0, y), egui::pos2(x1, y + 14.0)), 3.0, color, egui::Stroke::default());
            let yc = y + 7.0;
            if *err > 0.0 {
                let (xa, xb) = (x_of(v - err), x_of(v + err));
                painter.line_segment([egui::pos2(xa, yc), egui::pos2(xb, yc)], egui::Stroke::new(2.0, Color32::from_gray(120)));
                painter.line_segment([egui::pos2(xa, yc - 4.0), egui::pos2(xa, yc + 4.0)], egui::Stroke::new(2.0, Color32::from_gray(120)));
                painter.line_segment([egui::pos2(xb, yc - 4.0), egui::pos2(xb, yc + 4.0)], egui::Stroke::new(2.0, Color32::from_gray(120)));
                painter.text(egui::pos2((xa + xb) / 2.0, yc), egui::Align2::CENTER_CENTER, sig3(*v), egui::FontId::monospace(11.0), Color32::BLACK);
            } else {
                painter.text(egui::pos2(x1 + 6.0, y + 7.0), egui::Align2::LEFT_CENTER, sig3(*v), egui::FontId::monospace(11.0), Color32::BLACK);
            }
        }
    }

    fn draw_bars(&self, painter: &egui::Painter, rect: Rect, rows: &[crate::analysis::Row], metric: &str, limit: usize) {
        painter.rect_filled(rect, 3.0, Color32::WHITE);
        let mut entries: Vec<crate::analysis::Row> = rows.iter()
            .filter(|r| r.n_pairs >= 2).cloned().collect();
        entries.sort_by(|a, b| b.delta(metric).abs().partial_cmp(&a.delta(metric).abs()).unwrap());
        entries.truncate(limit.max(1));
        if entries.is_empty() {
            painter.text(rect.left_top() + egui::vec2(8.0, 8.0), egui::Align2::LEFT_TOP,
                         "no avatars with >=2 pairs yet", egui::FontId::proportional(13.0), Color32::BLACK);
            return;
        }
        let left = 340.0;
        let plot_w = (rect.width() - left - 90.0).max(50.0);
        let top = rect.top() + 30.0;
        let plot_h = (rect.bottom() - top - 20.0).max(50.0);
        let maxv = entries.iter().map(|r| r.delta(metric).abs() + r.err.get(metric).copied().unwrap_or(0.0)).fold(0.0f64, f64::max).max(1e-6);
        // Zero line in the middle of the plot area; negative bars go
        // left into the plot, never over the name labels.
        let zero_x = rect.left() + left + plot_w * 0.5;
        let x_of = |v: f64| zero_x + (v / maxv) as f32 * plot_w * 0.5;
        painter.line_segment([egui::pos2(zero_x, top), egui::pos2(zero_x, top + plot_h)], egui::Stroke::new(1.0, Color32::from_gray(120)));
        let row_h = plot_h / entries.len() as f32;
        for (i, r) in entries.iter().enumerate() {
            let y = top + i as f32 * row_h + (row_h - 14.0) / 2.0;
            painter.text(egui::pos2(rect.left() + left - 8.0, y + 7.0), egui::Align2::RIGHT_CENTER,
                         two_line_label(r), egui::FontId::monospace(11.0), Color32::BLACK);
            let v = r.delta(metric);
            let (x0, x1) = if v >= 0.0 { (zero_x, x_of(v)) } else { (x_of(v), zero_x) };
            let color = match r.tier.as_str() {
                "HIGH" => Color32::from_rgb(46, 125, 50),
                "MEDIUM" => Color32::from_rgb(239, 108, 0),
                "LOW" => Color32::from_rgb(220, 80, 40),
                "VERY LOW" => Color32::from_gray(158),
                _ => Color32::from_gray(158),
            };
            painter.rect(egui::Rect::from_min_max(egui::pos2(x0, y), egui::pos2(x1, y + 14.0)), 3.0, color, egui::Stroke::default());
            if let Some(err) = r.err.get(metric) {
                let yc = y + 7.0;
                let (xa, xb) = (x_of(v - err), x_of(v + err));
                painter.line_segment([egui::pos2(xa, yc), egui::pos2(xb, yc)], egui::Stroke::new(2.0, Color32::from_gray(120)));
                painter.line_segment([egui::pos2(xa, yc - 4.0), egui::pos2(xa, yc + 4.0)], egui::Stroke::new(2.0, Color32::from_gray(120)));
                painter.line_segment([egui::pos2(xb, yc - 4.0), egui::pos2(xb, yc + 4.0)], egui::Stroke::new(2.0, Color32::from_gray(120)));
                painter.text(egui::pos2((xa + xb) / 2.0, yc), egui::Align2::CENTER_CENTER,
                             sig3(v), egui::FontId::monospace(11.0), Color32::BLACK);
            } else {
                painter.text(egui::pos2(x1 + 6.0, y + 7.0), egui::Align2::LEFT_CENTER,
                             sig3(v), egui::FontId::monospace(11.0), Color32::BLACK);
            }
        }
    }

    fn draw_split_limit(&self, painter: &egui::Painter, rect: Rect, rows: &[crate::analysis::Row], limit: usize) {
        painter.rect_filled(rect, 3.0, Color32::WHITE);
        let mut entries: Vec<crate::analysis::Row> = rows.iter()
            .filter(|r| r.n_pairs >= 2).cloned().collect();
        entries.sort_by(|a, b| {
            let ka = a.delta("gpu").abs().max(a.delta("cpu").abs());
            let kb = b.delta("gpu").abs().max(b.delta("cpu").abs());
            kb.partial_cmp(&ka).unwrap()
        });
        entries.truncate(limit.max(1));
        if entries.is_empty() {
            painter.text(rect.left_top() + egui::vec2(8.0, 8.0), egui::Align2::LEFT_TOP,
                         "no avatars with >=2 pairs yet", egui::FontId::proportional(13.0), Color32::BLACK);
            return;
        }
        let left = 340.0;
        let plot_w = (rect.width() - left - 90.0).max(50.0);
        let top = rect.top() + 30.0;
        let plot_h = (rect.bottom() - top - 20.0).max(50.0);
        let maxv = entries.iter().flat_map(|r| ["gpu", "cpu"].iter().map(move |m| r.delta(m).abs() + r.err.get(*m).copied().unwrap_or(0.0))).fold(0.0f64, f64::max).max(1e-6);
        let zero_x = rect.left() + left + plot_w * 0.5;
        let x_of = |v: f64| zero_x + (v / maxv) as f32 * plot_w * 0.5;
        let row_h = plot_h / entries.len() as f32;
        for (i, r) in entries.iter().enumerate() {
            let y0 = top + i as f32 * row_h;
            painter.text(egui::pos2(rect.left() + left - 8.0, y0 + row_h / 2.0), egui::Align2::RIGHT_CENTER,
                         two_line_label(r), egui::FontId::monospace(11.0), Color32::BLACK);
            for (j, (m, color)) in [("gpu", Color32::from_rgb(239, 108, 0)), ("cpu", Color32::from_rgb(21, 101, 192))].iter().enumerate() {
                let v = r.delta(m);
                let y = y0 + j as f32 * (row_h / 2.0);
                let (x0, x1) = if v >= 0.0 { (zero_x, x_of(v)) } else { (x_of(v), zero_x) };
                painter.rect(egui::Rect::from_min_max(egui::pos2(x0, y + 2.0), egui::pos2(x1, y + row_h / 2.0 - 2.0)), 0.0, *color, egui::Stroke::default());
                let yc = y + row_h / 4.0;
                if let Some(err) = r.err.get(*m) {
                    let (xa, xb) = (x_of(v - err), x_of(v + err));
                    painter.line_segment([egui::pos2(xa, yc), egui::pos2(xb, yc)], egui::Stroke::new(2.0, Color32::from_gray(120)));
                    painter.text(egui::pos2((xa + xb) / 2.0, yc), egui::Align2::CENTER_CENTER,
                                 sig3(v), egui::FontId::monospace(10.0), Color32::BLACK);
                }
            }
        }
    }

    fn ui_hitches(&mut self, ui: &mut egui::Ui) {
        use crate::parse::hhmmss;
        ui.heading(self.tr("Hitches (experimental)", "ヒッチ（実験的）"));
        ui.label(egui::RichText::new(self.tr("Frametime spikes vs a 5 s local baseline, attributed to the nearest show / join / switch within 10 s. Separate from the hide/show pair pool.", "5 秒のローカル基準に対するフレームタイムのスパイクを、10 秒以内の show / join / switch に帰属させたもの。hide/show ペアのプールとは別です。")).small().color(Color32::from_gray(150)));
        let Some(rep) = self.sel_rep.clone() else { ui.label(self.tr("no data yet", "データがありません")); return; };
        let attributed = rep.hitches.iter().filter(|h| h.cause_name.is_some()).count();
        let median_peak = if rep.hitches.is_empty() { 0.0 } else {
            let mut v: Vec<f64> = rep.hitches.iter().map(|h| h.peak_interval_ms).collect();
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            v[v.len() / 2]
        };
        let worst_peak = rep.hitches.iter().map(|h| h.peak_interval_ms).fold(0.0f64, f64::max);
        ui.horizontal_wrapped(|ui| {
            stat_card(ui, self.tr("HITCHES", "ヒッチ"), &rep.hitches.len().to_string(), "");
            stat_card(ui, self.tr("ATTRIBUTED", "帰属済み"), &attributed.to_string(), &format!("{}%", if rep.hitches.is_empty() { 0 } else { attributed * 100 / rep.hitches.len() }));
            stat_card(ui, self.tr("MEDIAN PEAK", "中央値ピーク"), &format!("{median_peak:.1} ms"), "");
            stat_card(ui, self.tr("WORST PEAK", "最大ピーク"), &format!("{worst_peak:.1} ms"), "");
        });
        ui.add_space(6.0);
        // Per-cause aggregation: kind + name.
        // Group by "Username - Avatar Name"; unattributed hitches are
        // not a cause, so they are not a row (the summary shows the count).
        let mut by_cause: std::collections::HashMap<(String, String), Vec<&crate::analysis::Hitch>> = std::collections::HashMap::new();
        for h in &rep.hitches {
            let (Some(kind), Some(name)) = (&h.cause_kind, &h.cause_name) else { continue };
            if name == "/" || name == "?" { continue; }
            let display = match &h.cause_avatar { Some(a) => format!("{name} - {a}"), None => name.clone() };
            by_cause.entry((kind.clone(), display)).or_default().push(h);
        }
        let mut groups: Vec<((String, String), Vec<&crate::analysis::Hitch>)> = by_cause.into_iter().collect();
        // Precompute sort keys: display, kind, count, worst, median.
        let key_of = |g: &((String, String), Vec<&crate::analysis::Hitch>)| -> (String, String, usize, f64, f64) {
            let mut peaks: Vec<f64> = g.1.iter().map(|h| h.peak_interval_ms).collect();
            peaks.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let med = if peaks.is_empty() { 0.0 } else { peaks[peaks.len() / 2] };
            (g.0.1.clone(), g.0.0.clone(), g.1.len(), peaks.last().copied().unwrap_or(0.0), med)
        };
        let col = self.hitch_sort.unwrap_or(0);
        let desc = self.hitch_sort_desc;
        groups.sort_by(|a, b| {
            let (ka, kb) = (key_of(a), key_of(b));
            let ord = match col {
                1 => ka.1.cmp(&kb.1),
                2 => ka.2.cmp(&kb.2),
                3 => ka.3.partial_cmp(&kb.3).unwrap_or(std::cmp::Ordering::Equal),
                4 => ka.4.partial_cmp(&kb.4).unwrap_or(std::cmp::Ordering::Equal),
                _ => ka.0.cmp(&kb.0).then_with(|| ka.1.cmp(&kb.1)),
            };
            if desc { ord.reverse() } else { ord }
        });
        ui.label(egui::RichText::new(self.tr("By cause", "原因別")).strong());
        egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
            egui::Grid::new("hitches_by_cause").striped(true).show(ui, |ui| {
                for (ci, h) in [self.tr("Username - Avatar", "ユーザー名 - アバター"), self.tr("kind", "種類"), self.tr("hitches", "ヒッチ"), self.tr("worst ms", "最大 ms"), self.tr("median ms", "中央値 ms")].iter().enumerate() {
                    let arrow = if self.hitch_sort == Some(ci) { if self.hitch_sort_desc { " ▼" } else { " ▲" } } else { "" };
                    if ui.selectable_label(self.hitch_sort == Some(ci), egui::RichText::new(format!("{h}{arrow}")).strong().color(Color32::from_gray(170))).clicked() {
                        if self.hitch_sort == Some(ci) { self.hitch_sort_desc = !self.hitch_sort_desc; }
                        else { self.hitch_sort = Some(ci); self.hitch_sort_desc = ci != 0; }
                    }
                }
                ui.end_row();
                for ((kind, display), hs) in &groups {
                    let mut peaks: Vec<f64> = hs.iter().map(|h| h.peak_interval_ms).collect();
                    peaks.sort_by(|a, b| a.partial_cmp(b).unwrap());
                    let med = if peaks.is_empty() { 0.0 } else { peaks[peaks.len() / 2] };
                    ui.label(display);
                    ui.label(kind);
                    ui.label(hs.len().to_string());
                    ui.label(format!("{:.1}", peaks.last().copied().unwrap_or(0.0)));
                    ui.label(format!("{med:.1}"));
                    ui.end_row();
                }
            });
        });
        ui.add_space(6.0);
        ui.label(egui::RichText::new(self.tr("Worst hitches", "最大のヒッチ")).strong());
        let mut worst: Vec<&crate::analysis::Hitch> = rep.hitches.iter().collect();
        worst.sort_by(|a, b| b.peak_interval_ms.partial_cmp(&a.peak_interval_ms).unwrap());
        egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
            for h in worst.iter().take(50) {
                let cause = match (&h.cause_kind, &h.cause_name, &h.seconds_after) {
                    (Some(k), Some(n), Some(dt)) => format!("{k} {n} (+{dt:.1}s)"),
                    _ => "—".into(),
                };
                ui.label(format!("{}  {:.1} ms ({}x of {:.1} ms baseline, GPU {:.1} ms, CPU {:.1} ms) — {}",
                    hhmmss(h.epoch), h.peak_interval_ms, h.ratio, h.baseline_ms, h.peak_gpu_ms, h.peak_cpu_ms, cause));
            }
        });
    }

    fn ui_details(&mut self, ui: &mut egui::Ui) {
        ui.heading(self.tr("Details", "詳細"));
        ui.horizontal(|ui| {
            ui.label(self.tr("filter:", "フィルター:"));
            ui.text_edit_singleline(&mut self.details_query);
            if ui.button(self.tr("Export details CSV", "詳細 CSV をエクスポート")).clicked() { self.export_details(); }
            if ui.button(self.tr("Export selected pairs CSV", "選択したペア CSV をエクスポート")).clicked() { self.export_selected_pairs(); }
        });
        let Some(rep) = self.sel_rep.clone() else { ui.label(self.tr("no data yet", "データがありません")); return; };
        let q = self.details_query.to_lowercase();
        egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
          egui::ScrollArea::horizontal().show(ui, |ui| {
            ui.set_min_width(1100.0);
            egui::Grid::new("details").striped(true).show(ui, |ui| {
                for h in ["avatar", "worn by", "pairs", "samples", "DQ", "direc", "Δframe", "Δgpu", "Δcpu", "agree", "conf", "confidence", "drift"].iter().map(|h| match *h { "avatar" => self.tr("avatar", "アバター"), "worn by" => self.tr("worn by", "着用者"), "pairs" => self.tr("pairs", "ペア数"), "samples" => self.tr("samples", "サンプル数"), "direc" => self.tr("direc", "方向"), "agree" => self.tr("agree", "符号一致"), "conf" => self.tr("conf", "信頼度"), "confidence" => self.tr("confidence", "信頼度"), "drift" => self.tr("drift", "ドリフト"), _ => *h }).collect::<Vec<_>>().iter() {
                    ui.label(egui::RichText::new(*h).strong().color(Color32::from_gray(170)));
                }
                ui.end_row();
                for (idx, r) in rep.rows.iter().enumerate() {
                    if !q.is_empty() && !r.avatar.to_lowercase().contains(&q) && !r.worn_by.to_lowercase().contains(&q) { continue; }
                    let sel = self.detail_selected == Some(idx);
                    if ui.selectable_label(sel, &row_label(r)).clicked() { self.detail_selected = Some(idx); }
                    ui.label(&r.worn_by);
                    ui.label(r.n_pairs.to_string());
                    ui.label(r.n_samples.to_string());
                    ui.label(format!("{}/{}", r.n_dq, r.n_considered));
                    ui.label(format!("{} h2s / {} s2h / {} switch", r.n_h2s, r.n_s2h, r.n_switch));
                    ui.label(egui::RichText::new(delta_text(r.delta("frame"))).color(if r.delta("frame") >= 0.0 { BAD } else { GOOD }));
                    ui.label(egui::RichText::new(delta_text(r.delta("gpu"))).color(if r.delta("gpu") >= 0.0 { BAD } else { GOOD }));
                    ui.label(egui::RichText::new(delta_text(r.delta("cpu"))).color(if r.delta("cpu") >= 0.0 { BAD } else { GOOD }));
                    ui.label(format!("{:.2}", r.sign_agreement));
                    ui.label(r.confidence.to_string());
                    ui.label(egui::RichText::new(&r.tier).strong().color(tier_color(&r.tier)));
                    ui.label(if r.drift_confounded { "yes" } else { "" });
                    ui.end_row();
                }
            });
          });
        });
        // Experimental hitches: frametime spikes attributed to nearby
        // load events (show / join / switch). Separate from the pair pool.
        egui::Frame::group(ui.style()).show(ui, |ui| {
            let attributed = rep.hitches.iter().filter(|h| h.cause_name.is_some()).count();
            ui.label(egui::RichText::new(self.tr("Hitches (experimental)", "ヒッチ（実験的）")).strong());
            ui.label(egui::RichText::new(format!("{} hitches, {} attributed to a load event within 10 s", rep.hitches.len(), attributed)).small().color(Color32::from_gray(150)));
            let mut worst: Vec<&crate::analysis::Hitch> = rep.hitches.iter().collect();
            worst.sort_by(|a, b| b.peak_interval_ms.partial_cmp(&a.peak_interval_ms).unwrap());
            egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                for h in worst.iter().take(20) {
                    let cause = match (&h.cause_kind, &h.cause_name, &h.seconds_after) {
                        (Some(k), Some(n), Some(dt)) => format!("{k} {n} (+{dt:.1}s)"),
                        _ => "—".into(),
                    };
                    ui.label(format!("{:.1} ms ({}x baseline, GPU {:.1} ms) — {}", h.peak_interval_ms, h.ratio, h.peak_gpu_ms, cause));
                }
            });
        });
        // selected avatar detail pane
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new(self.tr("selected avatar", "選択したアバター")).strong());
            match self.detail_selected.and_then(|i| rep.rows.get(i)) {
                Some(r) => {
                    let txt = self.detail_text(&rep, r);
                    ui.monospace(&txt);
                }
                None => { ui.label(egui::RichText::new(self.tr("pick an avatar row to see its pairs, steady states and hitches", "アバターの行を選んでペア・定常状態・ヒッチを確認してください")).color(Color32::from_gray(150))); }
            }
        });
    }

    fn detail_text(&self, rep: &Rep, r: &crate::analysis::Row) -> String {
        use crate::parse::hhmmss;
        let mut lines = vec![
            format!("avatar: {}   (name: {})", r.avatar, r.avatar_name),
            format!("worn by: {}", r.worn_by),
            format!("pairs: {} (h2s {} / s2h {})   toggle samples: {}   disqualified: {}   kept: {}   sign agreement: {:.2}   confidence: {}/100 ({})   drift_confounded: {}",
                r.n_pairs, r.n_h2s, r.n_s2h, r.n_samples, r.n_dq, r.n_pairs, r.sign_agreement, r.confidence, r.tier, r.drift_confounded),
            String::new(), "Δ (shown − hidden, ms):".into(),
        ];
        for m in ["frame", "gpu", "cpu"] {
            lines.push(format!("  {:6} Δ {:+.3} (weighted {:+.3})  agree {:.2}  h2s {:?}  s2h {:?}  world SNR {:?} (sigma {:?})",
                m, r.delta(m), r.weighted.get(m).copied().unwrap_or(0.0),
                r.agree.get(m).copied().unwrap_or(0.0), r.h2s.get(m), r.s2h.get(m),
                r.world_snr.get(m), r.world_sigma.get(m)));
        }
        let hitch_n = rep.hitches.iter().filter(|h| h.cause_name.as_deref() == Some(r.worn_by.as_str())
            || h.cause_avatar.as_deref() == Some(r.avatar_name.as_str())).count();
        if hitch_n > 0 {
            lines.push(format!("hitches attributed to this avatar (experimental): {hitch_n}"));
        }
        lines.push(String::new());
        lines.push("pairs (all sessions pooled):".into());
        for (user, pairs) in &rep.results {
            if !r.user_ids.split(';').any(|u| u.trim() == user) { continue; }
            lines.push(format!("  {user} ({})", rep.namemap.get(user).map(|s| s.as_str()).unwrap_or(user)));
            for pc in pairs {
                if let Some(skip) = &pc.skip {
                    lines.push(format!("    {:>3}  SKIP {}", pc.direction, skip));
                } else {
                    let d = ["frame", "gpu", "cpu"].iter().filter_map(|m| pc.stats.get(*m).map(|st| format!("Δ{m}={:+.2}", st.2))).collect::<Vec<_>>().join(" ");
                    lines.push(format!("    {:>3}  hide[{}..{}] show[{}..{}] {} [{}]",
                        pc.direction, hhmmss(pc.hide.0), pc.hide.1.map(hhmmss).unwrap_or_else(|| "open".into()),
                        hhmmss(pc.show.0), pc.show.1.map(hhmmss).unwrap_or_else(|| "open".into()),
                        d, pc.worn_avatar.as_deref().unwrap_or("?")));
                }
            }
        }
        let steady: Vec<_> = rep.steady.iter().filter(|st| r.user_ids.split(';').any(|u| u.trim() == st.user)).collect();
        if !steady.is_empty() {
            lines.push(String::new());
            lines.push("steady-state medians (settle-excluded, ms):".into());
            for st in steady {
                let cells = ["frame", "gpu", "cpu"].iter().map(|m| format!("{m}={}", st.medians.get(*m).and_then(|v| *v).map_or("-".into(), |v| format!("{v:.2}")))).collect::<Vec<_>>().join(" ");
                lines.push(format!("  {} [{}] n={}  {}", st.user, st.state, st.frames, cells));
            }
        }
        lines.join("\n")
    }

    fn export_details(&mut self) {
        let Some(rep) = self.sel_rep.clone() else { return };
        let rows: Vec<Vec<String>> = rep.rows.iter().map(|r| vec![r.avatar.clone(), r.worn_by.clone(), r.n_pairs.to_string(),
            format!("{} h2s / {} s2h", r.n_h2s, r.n_s2h), format!("{:+.2}", r.delta("frame")), format!("{:+.2}", r.delta("gpu")),
            format!("{:+.2}", r.delta("cpu")), format!("{:.2}", r.sign_agreement), r.confidence.to_string(), r.tier.clone(),
            if r.drift_confounded { "yes".into() } else { String::new() }]).collect();
        self.export_csv("details.csv", &["avatar", "worn", "pairs", "direc", "dframe", "dgpu", "dcpu", "agree", "conf", "confidence", "drift"], rows);
    }

    fn export_selected_pairs(&mut self) {
        let Some(rep) = self.sel_rep.clone() else { return };
        let Some(r) = self.detail_selected.and_then(|i| rep.rows.get(i)).cloned() else {
            self.status_msg = "select an avatar first".into(); return;
        };
        let mut rows = Vec::new();
        for (user, pairs) in &rep.results {
            if !r.user_ids.split(';').any(|u| u.trim() == user) { continue; }
            for pc in pairs {
                rows.push(vec![user.clone(), pc.direction.clone(), pc.hide.0.to_string(),
                    pc.hide.1.map(|v| v.to_string()).unwrap_or_default(), pc.show.0.to_string(),
                    pc.show.1.map(|v| v.to_string()).unwrap_or_default(),
                    pc.stats.get("frame").map(|st| format!("{:.2}", st.2)).unwrap_or_default(),
                    pc.stats.get("gpu").map(|st| format!("{:.2}", st.2)).unwrap_or_default(),
                    pc.stats.get("cpu").map(|st| format!("{:.2}", st.2)).unwrap_or_default(),
                    pc.worn_avatar.clone().unwrap_or_default()]);
            }
        }
        self.export_csv(&format!("pairs_{}.csv", r.avatar.replace(|c: char| !c.is_alphanumeric() && c != '-' && c != '_', "_")), &["user", "direction", "hide_start", "hide_end", "show_start", "show_end", "d_frame", "d_gpu", "d_cpu", "worn_avatar"], rows);
    }


    fn ui_debug(&mut self, ui: &mut egui::Ui) {
        ui.heading(self.tr("Debug", "デバッグ"));
        let st = self.rec_status();
        let diag: Vec<(&str, String)> = vec![
            ("time", parse::iso_utc(now_epoch())),
            ("recording", st.as_ref().map_or("idle".into(), |x| format!("{} ({:.1} min)", if x.running { "RECORDING" } else { "stopped" }, x.elapsed / 60.0))),
            ("session", self.rec.as_ref().map_or("—".into(), |r| r.lock().map(|g| g.out_dir.display().to_string()).unwrap_or_default())),
            ("frames/events", st.as_ref().map_or("—".into(), |x| format!("{} frames / {} events", x.frames, x.events))),
            ("steamvr", st.as_ref().and_then(|x| x.openvr.clone()).map(|v| format!("{v} stride {} ", st.as_ref().and_then(|x| x.stride).map(|s| s.to_string()).unwrap_or_default())).unwrap_or_else(|| "not connected".into())),
            ("log file", st.as_ref().and_then(|x| x.log_file.clone()).map(|f| PathBuf::from(f).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).unwrap_or_else(|| "—".into())),
            ("sessions", format!("{} stored", session_dirs(&self.sessions_base()).len())),
            ("last incremental", format!("{:?} ({:?} ms)", self.last_inc_time, self.last_inc_ms)),
            ("last full analysis", format!("{:?} ({:?} ms)", self.last_full_time, self.last_full_ms)),
            ("pool", format!("{} pairs pooled", self.pool_len)),
            ("config", format!("poll={}s metrics={}", self.cfg.get("poll_s").map(|v| v.to_string()).unwrap_or_else(|| "0.03".into()), self.cfg.get("metrics").map(|v| v.to_string()).unwrap_or_else(|| "\"frame,gpu,cpu\"".into()))),
        ];
        egui::Frame::group(ui.style()).show(ui, |ui| {
            for (k, v) in &diag {
                ui.horizontal(|ui| { ui.label(egui::RichText::new(format!("{k}:")).monospace().color(Color32::from_gray(150))); ui.monospace(v); });
            }
        });
        ui.add_space(6.0);
        ui.label(egui::RichText::new(self.tr("analysis history", "分析履歴")).strong());
        egui::Frame::group(ui.style()).show(ui, |ui| {
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for l in self.debug_log.iter().rev() { ui.monospace(l); }
                if self.debug_log.is_empty() { ui.label(egui::RichText::new(self.tr("no entries yet", "まだエントリがありません")).color(Color32::from_gray(140))); }
            });
        });
    }


    fn ui_settings(&mut self, ui: &mut egui::Ui) {
        ui.heading(self.tr("Settings", "設定"));
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new(self.tr("app behavior", "アプリの動作")).strong());
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(self.tr("Language:", "言語:")).strong());
                // Segmented button set: selected segment highlighted.
                for (lang, label) in [("en", "English"), ("ja", "日本語")] {
                    let selected = self.cfg.get("language").and_then(|v| v.as_str()) == Some(lang);
                    let mut btn = egui::Button::new(egui::RichText::new(label).strong().color(if selected { Color32::WHITE } else { Color32::from_gray(180) }));
                    if selected { btn = btn.fill(Color32::from_rgb(70, 130, 220)).stroke(egui::Stroke::new(2.0, Color32::from_rgb(120, 180, 255))); }
                    if ui.add(btn).clicked() && !selected {
                        self.cfg.insert("language".into(), serde_json::json!(lang));
                        crate::io::save_config(&self.cfg, self.cfg_path.as_deref());
                    }
                }
            });
            let mut ov = self.cfg.get("overlay_enabled").and_then(|v| v.as_bool()).unwrap_or(false);
            if ui.checkbox(&mut ov, self.tr("In-headset dashboard overlay (HTTP server, off by default)", "ヘッドセット内ダッシュボードオーバーレイ（HTTP サーバー、既定ではオフ）")).changed() {
                self.cfg.insert("overlay_enabled".into(), serde_json::json!(ov));
                crate::io::save_config(&self.cfg, self.cfg_path.as_deref());
                if ov {
                    let port = self.cfg.get("overlay_port").and_then(|v| v.as_u64()).unwrap_or(8117) as u16;
                    let _ = overlay::start_overlay_server(self.overlay_state.clone(), port);
                }
                // Refresh the SteamVR manifest so the localhost tile only
                // exists while the overlay is enabled.
                let install_dir = std::env::var("USERPROFILE")
                    .map(|u| PathBuf::from(u).join("benchmark-your-friends"))
                    .unwrap_or_else(|_| crate::steamvr::app_dir());
                let _ = crate::steamvr::register_steamvr_app_at(None, true, &install_dir);
            }
            ui.horizontal(|ui| {
                if ui.button(self.tr("Install...", "インストール...")).clicked() {
                    self.status_msg = crate::steamvr::install_all(None, true, None).join(" | ");
                }
                if ui.button(self.tr("Uninstall...", "アンインストール...")).clicked() { self.status_msg = crate::steamvr::uninstall_all(None).join(" | "); }
            });
            ui.label(egui::RichText::new(self.tr("Install registers the app with SteamVR (autostart); Uninstall removes it. Your recorded data (sessions/ and analysis_cache.json) is left in place.", "インストールで SteamVR に登録（自動起動）します。アンインストールで削除します。録画データ（sessions/ と analysis_cache.json）は残ります。")).small().color(Color32::from_gray(150)));
            ui.add_space(4.0);
            if !self.reprocess_confirm {
                let mut btn = egui::Button::new(egui::RichText::new(self.tr("Re-process all data...", "すべて再処理...")).strong().color(Color32::WHITE));
                btn = btn.fill(Color32::from_rgb(190, 40, 40));
                if ui.add(btn).clicked() { self.reprocess_confirm = true; }
            } else {
                ui.label(egui::RichText::new(self.tr("Re-process ALL data from scratch? This discards the cached analysis and re-runs everything — may be slow on large data sets.", "すべてのデータを最初から再処理しますか？キャッシュされた分析を破棄し、すべて再実行します — 大きなデータセットでは時間がかかる場合があります。")).color(Color32::from_rgb(230, 120, 120)));
                ui.horizontal(|ui| {
                    let mut yes = egui::Button::new(egui::RichText::new(self.tr("Yes, re-process all", "はい、すべて再処理")).strong().color(Color32::WHITE));
                    yes = yes.fill(Color32::from_rgb(190, 40, 40));
                    if ui.add(yes).clicked() {
                        self.reprocess_confirm = false;
                        self.schedule_reprocess_all();
                        self.status_msg = self.tr("re-processing all data (may be slow)…", "すべてのデータを再処理中（時間がかかる場合があります）…").into();
                    }
                    if ui.button(self.tr("Cancel", "キャンセル")).clicked() { self.reprocess_confirm = false; }
                });
            }
            ui.add_space(4.0);
            if !self.purge_confirm {
                let mut btn = egui::Button::new(egui::RichText::new(self.tr("Purge data...", "データを削除...")).strong().color(Color32::WHITE));
                btn = btn.fill(Color32::from_rgb(190, 40, 40));
                if ui.add(btn).clicked() { self.purge_confirm = true; }
            } else {
                ui.label(egui::RichText::new(self.tr("Are you sure? This will delete everything the program added (sessions, analysis cache, config, screenshots). The installed program itself stays.", "本当に削除しますか？プログラムが追加したすべて（sessions、分析キャッシュ、設定、スクリーンショット）が削除されます。インストールされたプログラム自体は残ります。")).color(Color32::from_rgb(230, 120, 120)));
                ui.horizontal(|ui| {
                    let mut yes = egui::Button::new(egui::RichText::new(self.tr("Yes, delete everything", "はい、すべて削除")).strong().color(Color32::WHITE));
                    yes = yes.fill(Color32::from_rgb(190, 40, 40));
                    if ui.add(yes).clicked() {
                        self.purge_confirm = false;
                        self.status_msg = crate::steamvr::purge_data(&crate::steamvr::resolve_install_dir(None)).join(" | ");
                    }
                    if ui.button(self.tr("Cancel", "キャンセル")).clicked() { self.purge_confirm = false; }
                });
            }
        });
        ui.add_space(6.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new(self.tr("locations", "保存場所")).strong());
            let mut out_dir = cfg_str(&self.cfg, "out_dir").unwrap_or_default();
            ui.horizontal(|ui| { ui.label(self.tr("sessions:", "セッション:")); ui.text_edit_singleline(&mut out_dir); });
            if ui.button(self.tr("Save locations", "保存場所を保存")).clicked() {
                self.cfg.insert("out_dir".into(), if out_dir.is_empty() { serde_json::Value::Null } else { serde_json::json!(out_dir) });
                crate::io::save_config(&self.cfg, self.cfg_path.as_deref());
            }
            let mut log_dir = cfg_str(&self.cfg, "log_dir").unwrap_or_default();
            ui.horizontal(|ui| { ui.label(self.tr("log dir:  ", "ログフォルダ:")); ui.text_edit_singleline(&mut log_dir); });
            if ui.button(self.tr("Save log dir", "ログフォルダを保存")).clicked() {
                self.cfg.insert("log_dir".into(), if log_dir.is_empty() { serde_json::Value::Null } else { serde_json::json!(log_dir) });
                crate::io::save_config(&self.cfg, self.cfg_path.as_deref());
            }
            ui.monospace(format!("sessions: {}", self.sessions_base().display()));
            ui.monospace(format!("exe: {}", std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default()));
        });
        if !self.status_msg.is_empty() { ui.label(egui::RichText::new(self.status_msg.clone()).monospace()); }
    }
}

pub fn run_gui(config: Option<PathBuf>, tab: Option<usize>) {
    set_low_priority();
    let cfg = crate::io::load_config(config.as_deref());
    let mut app = App::new(cfg, config);
    if let Some(t) = tab { app.tab = t.min(6); }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([700.0, 450.0]),
        ..Default::default()
    };
    let r = eframe::run_native("Benchmark Your Friends", options, Box::new(move |_cc| Ok(Box::new(app))));
    eprintln!("run_native -> {r:?}");
}
