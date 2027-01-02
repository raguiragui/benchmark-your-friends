use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::openvr::{FrameTiming, OpenVrClient};
use crate::parse::{self, Event, LogTailer, iso_utc, now_epoch};
use crate::{Cli, Cmd};

pub const FRAME_COLS: [&str; 26] = [
    "frame_idx", "sys_time", "epoch", "frame_ms", "interval_ms",
    "app_gpu_ms", "app_render_ms", "app_span_ms", "total_gpu_ms",
    "comp_gpu_ms", "comp_cpu_ms", "idle_cpu_ms", "submit_ms",
    "present_call_ms", "wait_present_ms", "vsync_to_view_ms", "transfer_ms",
    "presents", "mis", "dropped", "repro_cpu", "repro_gpu", "motion",
    "throttle", "predict_extra", "scene_pid",
];

#[derive(Clone, Debug)]
pub struct FrameRow {
    pub epoch: f64,
    pub frame_ms: Option<f64>,
    pub interval_ms: Option<f64>,
    pub app_gpu_ms: Option<f64>,
    pub app_render_ms: Option<f64>,
    pub app_span_ms: Option<f64>,
    pub total_gpu_ms: Option<f64>,
    pub comp_gpu_ms: Option<f64>,
    pub comp_cpu_ms: Option<f64>,
    pub idle_cpu_ms: Option<f64>,
    pub submit_ms: Option<f64>,
    pub present_call_ms: Option<f64>,
    pub wait_present_ms: Option<f64>,
    pub vsync_to_view_ms: Option<f64>,
    pub transfer_ms: Option<f64>,
    pub presents: u32,
    pub mis: u32,
    pub dropped: u32,
    pub repro_cpu: u32,
    pub repro_gpu: u32,
    pub motion: u32,
    pub throttle: u32,
    pub predict_extra: u32,
    pub scene_pid: u32,
    pub frame_idx: u32,
    pub sys_time: f64,
}

impl FrameRow {
    fn from_timing(d: &FrameTiming, epoch: f64, _frame_ms: Option<f64>, scene_pid: u32) -> Self {
        // frame_ms is m_flClientFrameIntervalMs (floats[6]): time between
        // WaitGetPoses calls -- the app's own frame cadence. sys_time
        // differences are NOT used: sys_time is vsync-aligned (present
        // scanout), so sys_time deltas are quantized to exactly one
        // refresh interval (8.333 ms at 120 Hz, 25 ms at 40 Hz) even
        // when the app finished early.
        let f = |i: usize| Some(d.floats[i] as f64);
        // FT_FIELDS order: pre_gpu, post_gpu, total_gpu, comp_gpu, comp_cpu,
        // idle_cpu, interval, present_call, wait_present, submit,
        // wait_poses_called, new_poses_ready, new_frame_ready, ...
        let app_gpu = Some((d.floats[0] + d.floats[1]) as f64);
        let app_render = Some((d.floats[12] - d.floats[11]) as f64); // new_frame_ready - new_poses_ready
        let app_span = Some((d.floats[12] - d.floats[10]) as f64); // new_frame_ready - wait_poses_called
        FrameRow {
            epoch, frame_ms: f(6), interval_ms: f(6), app_gpu_ms: app_gpu,
            app_render_ms: app_render, app_span_ms: app_span,
            total_gpu_ms: f(2), comp_gpu_ms: f(3), comp_cpu_ms: f(4),
            idle_cpu_ms: f(5), submit_ms: f(9), present_call_ms: f(7),
            wait_present_ms: f(8), vsync_to_view_ms: None, transfer_ms: None,
            presents: d.presents, mis: d.mis, dropped: d.dropped,
            repro_cpu: if d.flags & 0x01 != 0 { 1 } else { 0 },
            repro_gpu: if d.flags & 0x02 != 0 { 1 } else { 0 },
            motion: if d.flags & 0x08 != 0 { 1 } else { 0 },
            throttle: (d.flags >> 8) & 0xFF, predict_extra: (d.flags >> 4) & 0xF,
            scene_pid, frame_idx: d.frame_idx, sys_time: d.sys_time,
        }
    }
    fn csv_line(&self) -> String {
        let fmt = |v: Option<f64>| v.map_or(String::new(), |x| format!("{x:.3}"));
        let mut cells: Vec<String> = vec![
            self.frame_idx.to_string(), format!("{:.6}", self.sys_time),
            format!("{:.6}", self.epoch), fmt(self.frame_ms),
            fmt(self.interval_ms), fmt(self.app_gpu_ms), fmt(self.app_render_ms),
            fmt(self.app_span_ms), fmt(self.total_gpu_ms), fmt(self.comp_gpu_ms),
            fmt(self.comp_cpu_ms), fmt(self.idle_cpu_ms), fmt(self.submit_ms),
            fmt(self.present_call_ms), fmt(self.wait_present_ms),
            fmt(self.vsync_to_view_ms), fmt(self.transfer_ms),
            self.presents.to_string(), self.mis.to_string(), self.dropped.to_string(),
            self.repro_cpu.to_string(), self.repro_gpu.to_string(),
            self.motion.to_string(), self.throttle.to_string(),
            self.predict_extra.to_string(), self.scene_pid.to_string(),
        ];
        cells.dedup_by(|a, b| a == b); // safety (no-op normally)
        cells.join(",")
    }
}

unsafe impl Send for Recorder {}
unsafe impl Sync for Recorder {}

pub struct Recorder {
    pub out_dir: PathBuf,
    log_dir: Option<PathBuf>,
    tz: f64,
    poll: f64,
    use_openvr: bool,
    pub running: bool,
    pub n_frames: u64,
    pub session: serde_json::Value,
    tailer: Option<LogTailer>,
    client: Option<OpenVrClient>,
    frames_f: Option<File>,
    events_f: Option<File>,
    last_idx: Option<u32>,
    last_sys: Option<f64>,
    prev_sys: Option<f64>,
    anchor_wall: f64,
    anchor_sys: f64,
    scene_pid: u32,
    next_connect: Instant,
    backoff: f64,
    connects: u32,
    started_at: f64,
    pub pending_events: Vec<Event>,
    recent_span: VecDeque<f64>,
    recent_gpu: VecDeque<f64>,
    status: Status,
    pub steamvr_exited: bool,
    steamvr_seen: bool,
    steamvr_gone_since: Option<Instant>,
    last_steamvr_check: Instant,
}

#[derive(Default, Clone)]
pub struct Status {
    pub running: bool,
    pub frames: u64,
    pub events: u64,
    pub elapsed: f64,
    pub rate: Option<f64>,
    pub med_span: Option<f64>,
    pub med_gpu: Option<f64>,
    pub hz: Option<f64>,
    pub hmd: Option<String>,
    pub openvr: Option<String>,
    pub stride: Option<usize>,
    pub connects: u32,
    pub errors: usize,
    pub log_file: Option<String>,
    pub scene_pid: u32,
    pub scene_app: String,
    pub steamvr_exited: bool,
}

#[cfg(not(target_os = "windows"))]
fn steamvr_running() -> bool { true }

#[cfg(target_os = "windows")]
fn steamvr_running() -> bool {
    #[repr(C)]
    struct Entry { inner: [u8; 8], pid: u32, _rest: [u8; 24], exe: [u16; 260] }
    extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
        fn Process32FirstW(snap: isize, entry: *mut Entry) -> i32;
        fn Process32NextW(snap: isize, entry: *mut Entry) -> i32;
        fn CloseHandle(h: isize) -> i32;
    }
    const SNAP_PROCESS: u32 = 0x2;
    let snap = unsafe { CreateToolhelp32Snapshot(SNAP_PROCESS, 0) };
    if snap == -1 { return true; }
    let mut e = Entry { inner: [0; 8], pid: 0, _rest: [0; 24], exe: [0; 260] };
    let mut found = false;
    loop {
        let ok = if !found { unsafe { Process32FirstW(snap, &mut e) } } else { unsafe { Process32NextW(snap, &mut e) } };
        found = true;
        if ok == 0 { break; }
        let end = e.exe.iter().position(|&c| c == 0).unwrap_or(e.exe.len());
        if String::from_utf16_lossy(&e.exe[..end]).eq_ignore_ascii_case("vrserver.exe") {
            unsafe { CloseHandle(snap) };
            return true;
        }
    }
    unsafe { CloseHandle(snap) };
    false
}

impl Recorder {
    pub fn new(out_dir: PathBuf, log_dir: Option<PathBuf>, poll: f64,
               no_openvr: bool, tz: Option<f64>) -> Self {
        Recorder {
            out_dir, log_dir, tz: tz.unwrap_or_else(parse::default_tz_offset),
            poll, use_openvr: !no_openvr, running: false, n_frames: 0,
            session: serde_json::json!({}),
            tailer: None, client: None, frames_f: None, events_f: None,
            last_idx: None, last_sys: None, prev_sys: None,
            anchor_wall: now_epoch(), anchor_sys: 0.0, scene_pid: 0,
            next_connect: Instant::now(), backoff: 1.0, connects: 0,
            started_at: 0.0, pending_events: Vec::new(),
            recent_span: VecDeque::new(), recent_gpu: VecDeque::new(),
            status: Status::default(),
            steamvr_exited: false, steamvr_seen: false, steamvr_gone_since: None,
            last_steamvr_check: Instant::now() - Duration::from_secs(10),
        }
    }

    pub fn start(&mut self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.out_dir)?;
        self.tailer = Some(LogTailer::new(self.log_dir.clone(), None, self.tz));
        self.session = serde_json::json!({
            "tool": "benchmark_your_friends", "version": "1.0",
            "started_utc": iso_utc(now_epoch()), "tz_offset_h": self.tz,
            "poll_s": self.poll, "out_dir": self.out_dir.to_string_lossy(),
            "log": {"dir": self.log_dir.as_ref().map(|d| d.to_string_lossy().into_owned()),
                    "file": null, "start": "end"},
            "openvr": {"enabled": self.use_openvr, "dll": null,
                       "compositor_version": null, "hz": null, "hmd": null,
                       "stride": null, "connects": 0, "errors": []},
            "frames": 0, "events": 0, "event_kinds": {}
        });
        let mut ff = File::create(self.out_dir.join("frames.csv"))?;
        writeln!(ff, "{}", FRAME_COLS.join(","))?;
        self.frames_f = Some(ff);
        self.events_f = Some(File::create(self.out_dir.join("events.jsonl"))?);
        self.write_session();
        self.steamvr_exited = false;
        self.steamvr_seen = false;
        self.steamvr_gone_since = None;
        self.running = true;
        self.started_at = now_epoch();
        if self.use_openvr {
            self.connect();
        }
        Ok(())
    }

    fn write_session(&mut self) {
        if let Some(t) = &self.tailer {
            self.session["log"]["file"] = serde_json::json!(
                t.path.as_ref().map(|p| p.to_string_lossy().into_owned()));
        }
        if let Some(c) = &self.client {
            self.session["openvr"]["compositor_version"] =
                serde_json::json!(c.compositor_version);
            self.session["openvr"]["stride"] = serde_json::json!(c.stride);
        }
        if let Ok(mut f) = std::fs::File::create(self.out_dir.join("session.json")) {
            let _ = writeln!(f, "{}", serde_json::to_string_pretty(&self.session).unwrap_or_default());
        }
    }

    fn connect(&mut self) {
        self.connects += 1;
        self.session["openvr"]["connects"] = serde_json::json!(self.connects);
        let (client, res) = OpenVrClient::new();
        match res {
            Ok(()) => {
                self.client = Some(client);
                self.backoff = 1.0;
            }
            Err(e) => {
                self.client = None;
                if let Some(arr) = self.session["openvr"]["errors"].as_array_mut() {
                    arr.push(serde_json::json!(format!("{}: {}", iso_utc(now_epoch()), e)));
                }
                self.backoff = (self.backoff * 2.0).min(15.0);
                self.next_connect = Instant::now() + Duration::from_secs_f64(self.backoff);
            }
        }
    }

    pub fn stop(&mut self) {
        if !self.running { return; }
        self.session["frames"] = serde_json::json!(self.n_frames);
        self.session["ended_utc"] = serde_json::json!(iso_utc(now_epoch()));
        if let Some(f) = &mut self.frames_f { let _ = f.flush(); }
        if let Some(f) = &mut self.events_f { let _ = f.flush(); }
        self.frames_f = None;
        self.events_f = None;
        self.client = None;
        self.write_session();
        self.running = false;
    }

    pub fn tick(&mut self) -> f64 {
        if !self.running { return self.poll; }
        // Exit when SteamVR exits: only once vrserver.exe has been seen,
        // then allow a 3 s grace period before flagging it gone.
        if self.use_openvr && self.last_steamvr_check.elapsed().as_secs() >= 1 {
            self.last_steamvr_check = Instant::now();
            if steamvr_running() {
                self.steamvr_seen = true;
                self.steamvr_gone_since = None;
            } else if self.steamvr_seen && self.steamvr_gone_since.is_none() {
                self.steamvr_gone_since = Some(Instant::now());
            }
            if let Some(since) = self.steamvr_gone_since {
                if since.elapsed().as_secs() >= 3 && !self.steamvr_exited {
                    self.steamvr_exited = true;
                }
            }
        }
        if self.use_openvr {
            if self.client.is_none() {
                if Instant::now() >= self.next_connect {
                    self.connect();
                }
            } else if let Some(client) = &self.client {
                let raw = client.poll_frames(128);
                if !raw.is_empty() {
                    let wall = now_epoch();
                    if self.last_sys.is_none() || raw.last().unwrap().sys_time >= self.last_sys.unwrap_or(0.0) {
                        self.anchor_wall = wall;
                        self.anchor_sys = raw.last().unwrap().sys_time;
                    }
                    for d in raw {
                        if let Some(li) = self.last_idx {
                            if d.frame_idx <= li { continue; }
                        }
                        let epoch = self.anchor_wall + (d.sys_time - self.anchor_sys);
                        let row = FrameRow::from_timing(&d, epoch, None, self.scene_pid);
                        if let Some(f) = &mut self.frames_f {
                            let _ = writeln!(f, "{}", row.csv_line());
                        }
                        self.n_frames += 1;
                        if let Some(v) = row.app_span_ms { self.recent_span.push_back(v); if self.recent_span.len() > 200 { self.recent_span.pop_front(); } }
                        if let Some(v) = row.app_gpu_ms { self.recent_gpu.push_back(v); if self.recent_gpu.len() > 200 { self.recent_gpu.pop_front(); } }
                        self.prev_sys = Some(d.sys_time);
                        self.last_idx = Some(d.frame_idx);
                        self.last_sys = Some(d.sys_time);
                    }
                }
            }
        }
        if let Some(tailer) = &mut self.tailer {
            for ev in tailer.poll() {
                self.emit_event(ev);
            }
        }
        self.poll
    }

    fn emit_event(&mut self, mut ev: Event) {
        // No frame data yet (OpenVR not connected): mark it so the feed
        // and the stored log show the event had no frametime to pair with.
        if self.n_frames == 0 { ev.no_frames = true; }
        self.pending_events.push(ev.clone());
        if let Some(f) = &mut self.events_f {
            let _ = writeln!(f, "{}", serde_json::to_string(&ev).unwrap_or_default());
            let _ = f.flush();
        }
        self.session["events"] = serde_json::json!(
            self.session["events"].as_u64().unwrap_or(0) + 1);
        if let Some(k) = self.session["event_kinds"].as_object_mut() {
            *k.entry(ev.kind.clone()).or_insert(serde_json::json!(0)) =
                serde_json::json!(k.get(&ev.kind).and_then(|v| v.as_u64()).unwrap_or(0) + 1);
        }
    }

    pub fn status(&mut self) -> Status {
        let mut st = Status {
            running: self.running, frames: self.n_frames,
            events: self.session["events"].as_u64().unwrap_or(0),
            elapsed: if self.started_at > 0.0 { now_epoch() - self.started_at } else { 0.0 },
            connects: self.connects,
            errors: self.session["openvr"]["errors"].as_array().map(|a| a.len()).unwrap_or(0),
            log_file: self.tailer.as_ref().and_then(|t| t.path.as_ref()).map(|p| p.to_string_lossy().into_owned()),
            rate: if self.started_at > 0.0 && now_epoch() > self.started_at { Some(self.n_frames as f64 / (now_epoch() - self.started_at)) } else { None },
            med_span: med_of(&self.recent_span),
            med_gpu: med_of(&self.recent_gpu),
            scene_pid: self.scene_pid, scene_app: String::new(),
            steamvr_exited: self.steamvr_exited,
            ..Status::default()
        };
        if let Some(c) = &self.client {
            st.openvr = Some(c.compositor_version.clone());
            st.stride = Some(c.stride);
        }
        st
    }
}

fn med_of(v: &VecDeque<f64>) -> Option<f64> {
    if v.is_empty() { return None; }
    let mut s: Vec<f64> = v.iter().copied().collect(); s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    Some(if s.len() % 2 == 1 { s[s.len() / 2] } else { (s[s.len() / 2 - 1] + s[s.len() / 2]) / 2.0 })
}

fn session_base() -> PathBuf {
    std::env::current_exe().ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("sessions")
}

pub fn cmd_record(cli: Cli) -> i32 {
    let (out, log_dir, log, poll, no_openvr, status_every, quiet, duration, tz) =
        match &cli.cmd {
            Some(Cmd::Record { out, log_dir, log, poll, no_openvr, status_every, quiet, duration, tz_offset, .. }) =>
                (out.clone(), log_dir.clone(), log.clone(), *poll, *no_openvr, *status_every, *quiet, *duration, *tz_offset),
            _ => return 2,
        };
    let _ = log;
    let out_dir = out.unwrap_or_else(|| {
        session_base().join(format!("{}", chrono_like_ts()))
    });
    let mut rec = Recorder::new(out_dir, log_dir, poll, no_openvr, tz);
    if let Err(e) = rec.start() {
        eprintln!("could not start: {e}");
        return 1;
    }
    let deadline = duration.map(|d| Instant::now() + Duration::from_secs_f64(d));
    let mut last_status = Instant::now();
    loop {
        if deadline.map_or(false, |d| Instant::now() >= d) { break; }
        let sleep_for = rec.tick();
        if rec.steamvr_exited { break; }
        if Instant::now().duration_since(last_status).as_secs_f64() >= status_every {
            last_status = Instant::now();
            let st = rec.status();
            eprintln!("[{}] frames={} events={} scene=({})",
                      &iso_utc(now_epoch())[11..19], st.frames, st.events, st.scene_pid);
        }
        std::thread::sleep(Duration::from_secs_f64(sleep_for));
    }
    rec.stop();
    let st = rec.status();
    eprintln!("done: {} frames, {} events -> {}", st.frames, st.events, rec.out_dir.display());
    0
}

pub fn chrono_like_ts_public() -> String { chrono_like_ts() }
fn chrono_like_ts() -> String {
    // YYYYMMDD_HHMMSS in UTC
    let now = now_epoch();
    let secs = now.floor() as i64;
    let days = secs.div_euclid(86400);
    let sod = secs.rem_euclid(86400);
    // civil-from-days (Howard Hinnant)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{:04}{:02}{:02}_{:02}{:02}{:02}", y, m, d, sod / 3600, (sod % 3600) / 60, sod % 60)
}

pub fn cmd_run(cli: Cli) -> i32 {
    let (log_dir, poll, no_openvr, grace, status_every, quiet) = match &cli.cmd {
        Some(Cmd::Run { log_dir, poll, no_openvr, grace, status_every, quiet, .. }) =>
            (log_dir.clone(), *poll, *no_openvr, *grace, *status_every, *quiet),
        _ => return 2,
    };
    let _ = quiet;
    // Serve the in-headset overlay only when enabled in config, so the
    // SteamVR dashboard tile always has a server to talk to.
    {
        let cfg = crate::io::load_config(None);
        if cfg.get("overlay_enabled").and_then(|v| v.as_bool()).unwrap_or(false) {
            let port = cfg.get("overlay_port").and_then(|v| v.as_u64()).unwrap_or(8117) as u16;
            let _ = crate::overlay::start_overlay_server(std::sync::Arc::new(std::sync::Mutex::new(crate::overlay::OverlayState::new())), port);
        }
    }
    loop {
        let out_dir = session_base().join(chrono_like_ts());
        let mut rec = Recorder::new(out_dir, log_dir.clone(), poll, no_openvr, None);
        if rec.start().is_err() { break; }
        let mut saw_openvr = false;
        let mut last_frame = 0u64;
        let mut last_frame_at = Instant::now();
        let mut last_status = Instant::now();
        loop {
            let sleep_for = rec.tick();
            if rec.steamvr_exited { break; }
            let st = rec.status();
            if st.openvr.is_some() || st.frames > 0 { saw_openvr = true; }
            if st.frames != last_frame {
                last_frame = st.frames;
                last_frame_at = Instant::now();
            }
            if saw_openvr && st.openvr.is_none()
                && last_frame_at.elapsed().as_secs_f64() >= grace {
                break;
            }
            if last_status.elapsed().as_secs_f64() >= status_every {
                last_status = Instant::now();
                eprintln!("[{}] frames={} events={} scene=({})",
                          &iso_utc(now_epoch())[11..19], st.frames, st.events, st.scene_pid);
            }
            std::thread::sleep(Duration::from_secs_f64(sleep_for));
        }
        rec.stop();
        if no_openvr { break; }
        std::thread::sleep(Duration::from_secs(1));
    }
    0
}
