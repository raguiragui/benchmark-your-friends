use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    pub kind: String,
    pub epoch: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    #[serde(default)]
    pub no_frames: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_file: Option<String>,
}

impl Event {
    pub fn new(kind: &str, epoch: f64) -> Self {
        Event { kind: kind.into(), epoch, ts: None, name: None, user_id: None,
                state: None, detail: None, avatar: None, no_frames: false, scene_pid: None,
                scene_app: None, to_file: None }
    }
    pub fn ts(mut self) -> Self {
        self.ts = Some(iso_utc(self.epoch));
        self
    }
}

pub fn now_epoch() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64()
}

pub fn iso_utc(epoch: f64) -> String {
    // UTC ISO-8601 with milliseconds, std-only (civil-from-days algorithm)
    let secs = epoch.floor() as i64;
    let ms = ((epoch - secs as f64) * 1000.0).round() as i64;
    let days = secs.div_euclid(86400);
    let secs_of_day = secs.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            y, m, d, secs_of_day / 3600, (secs_of_day % 3600) / 60,
            secs_of_day % 60, ms)
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn parse_log_ts(s: &str, tz_offset_h: f64) -> Option<f64> {
    // "2024.01.01 10:00:00" local clock -> UTC epoch (offset in hours)
    let parts: Vec<&str> = s.split([' ', '.', ':']).filter(|x| !x.is_empty()).collect();
    if parts.len() != 6 { return None; }
    let (y, mo, d, h, mi, sec): (i64, i64, i64, i64, i64, i64) =
        (parts[0].parse().ok()?, parts[1].parse().ok()?, parts[2].parse().ok()?,
         parts[3].parse().ok()?, parts[4].parse().ok()?, parts[5].parse().ok()?);
    let days = days_from_civil(y, mo, d);
    Some((days * 86400 + h * 3600 + mi * 60 + sec) as f64 - tz_offset_h * 3600.0)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn hhmmss(epoch: f64) -> String {
    let secs = epoch.floor() as i64;
    let sod = secs.rem_euclid(86400);
    format!("{:02}:{:02}:{:02}", sod / 3600, (sod % 3600) / 60, sod % 60)
}

fn find_ts(line: &str) -> Option<(String, usize)> {
    // "2024.01.01 10:00:00" at start (after optional spaces)
    let trimmed = line.trim_start();
    if trimmed.len() >= 19 && trimmed.as_bytes()[4] == b'.' && trimmed.as_bytes()[7] == b'.' {
        Some((trimmed[..19].to_string(), line.len() - trimmed.len()))
    } else {
        None
    }
}

pub fn parse_log_line(line: &str, _lineno: usize, tz: f64) -> Option<Event> {
    let (ts_str, _off) = find_ts(line)?;
    let epoch = parse_log_ts(&ts_str, tz)?;
    if line.contains("[ModerationManager]") {
        if let Some(idx) = line.find(" avatar is ") {
            let name = line[..idx].rsplit("] ").next().unwrap_or("").trim();
            let state = line[idx + " avatar is ".len()..].trim();
            let mut e = Event::new("moderation", epoch);
            e.name = Some(name.to_string());
            e.state = Some(match state {
                s if s.starts_with("hidden") => "hide".into(),
                _ => "show".into(),
            });
            return Some(e.ts());
        }
    }
    // Exact tokens only: "OnPlayerLeftRoom" (Udon) must not parse as a
    // player named "Room" leaving.
    if line.contains("OnPlayerJoined ") || line.contains("OnPlayerLeft ") {
        let kind = if line.contains("OnPlayerJoined ") { "joined" } else { "left" };
        // "OnPlayerJoined <Name> (usr_...)"
        if let Some(p) = line.find(" (usr_") {
            let tok = if kind == "joined" { "OnPlayerJoined" } else { "OnPlayerLeft" };
            let name = line[line.find(tok).unwrap() + tok.len()..p].trim();
            let uid = line[p + 2..].trim_end().trim_end_matches(')').trim().to_string();
            let mut e = Event::new(kind, epoch);
            e.name = Some(name.to_string());
            e.user_id = Some(uid);
            return Some(e.ts());
        }
        // fallback: name only
        let tok = if kind == "joined" { "OnPlayerJoined" } else { "OnPlayerLeft" };
        if let Some(p) = line.find(tok) {
            let rest = line[p + tok.len()..].trim();
            let name = rest.split([' ', '(']).next().unwrap_or("").trim();
            let mut e = Event::new(kind, epoch);
            e.name = Some(name.to_string());
            return Some(e.ts());
        }
    }
    if line.contains("Switching") && line.contains(" to avatar ") {
        let mut e = Event::new("switch", epoch);
        if let Some(p) = line.find(" to avatar ") {
            e.avatar = Some(line[p + " to avatar ".len()..].trim().to_string());
        }
        if let Some(p) = line.find("Switching") {
            let rest = line[p + "Switching".len()..].trim();
            e.name = Some(rest.split(" to ").next().unwrap_or("").trim().to_string());
        }
        return Some(e.ts());
    }
    if line.contains("Invoking") && line.contains("EnterWorld") || line.contains("EnterWorld event") {
        let mut e = Event::new("world", epoch);
        e.detail = Some("Enter".into());
        return Some(e.ts());
    }
    if line.contains("ExitWorld") {
        let mut e = Event::new("world", epoch);
        e.detail = Some("Exit".into());
        return Some(e.ts());
    }
    if line.contains("[VRC_Camera]Toggle") {
        let mut e = Event::new("camera", epoch);
        e.detail = Some(line[line.find("[VRC_Camera]Toggle").unwrap_or(0)..].trim().to_string());
        return Some(e.ts());
    }
    if line.contains("Unpacking") && line.contains("Avatar") {
        let mut e = Event::new("asset_unpack", epoch);
        e.detail = Some(line[line.find("Unpacking").unwrap()..].trim().to_string());
        return Some(e.ts());
    }
    if line.contains("[AssetBundleDownloadManager]") {
        let mut e = Event::new("asset_download", epoch);
        e.detail = Some(line[line.find("[AssetBundleDownloadManager]").unwrap()..].trim().to_string());
        return Some(e.ts());
    }
    None
}

pub fn detect_vrchat_log_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Ok(up) = std::env::var("USERPROFILE") {
            let cand = PathBuf::from(up).join(r"AppData\LocalLow\VRChat\VRChat");
            if cand.is_dir() { return Some(cand); }
        }
        None
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

pub fn newest_log_file(dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in std::fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let p = entry.path();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with("output_log_") && name.ends_with(".txt") {
            if let Ok(m) = entry.metadata().and_then(|m| m.modified()) {
                if best.as_ref().map_or(true, |(t, _)| m > *t) {
                    best = Some((m, p));
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

pub struct LogTailer {
    pub path: Option<PathBuf>,
    dir: Option<PathBuf>,
    offset: u64,
    started: bool,
    tz: f64,
    pub last_event_epoch: f64,
}

impl LogTailer {
    pub fn new(dir: Option<PathBuf>, file: Option<PathBuf>, tz: f64) -> Self {
        let dir = dir.or_else(detect_vrchat_log_dir);
        let path = file.or_else(|| dir.as_ref().and_then(|d| newest_log_file(d)));
        LogTailer { path, dir, offset: 0, started: false, tz, last_event_epoch: 0.0 }
    }

    pub fn poll(&mut self) -> Vec<Event> {
        // rotate: pick newest if changed
        if let Some(d) = &self.dir {
            if let Some(newest) = newest_log_file(d) {
                if self.path.as_ref() != Some(&newest) {
                    self.path = Some(newest);
                    self.offset = 0;
                    return vec![{
                        let mut e = Event::new("meta", now_epoch());
                        e.detail = Some("log_open".into());
                        e.ts()
                    }];
                }
            }
        }
        if self.path.is_none() {
            if let Some(d) = &self.dir {
                if let Some(newest) = newest_log_file(d) {
                    self.path = Some(newest);
                    self.offset = 0;
                }
            }
        }
        let Some(path) = self.path.clone() else { return vec![] };
        let mut f = match File::open(&path) { Ok(f) => f, Err(_) => return vec![] };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if !self.started {
            // Start at the end: only events logged after recording starts
            // have frames to measure against. Reading the whole log
            // backfilled show/hides from before OpenVR connected, which
            // produced sessions full of pairs with no frames at all.
            self.started = true;
            self.offset = len;
            return vec![];
        }
        if len < self.offset { self.offset = 0; }
        if len == self.offset { return vec![]; }
        if f.seek(SeekFrom::Start(self.offset)).is_err() { return vec![]; }
        let mut r = BufReader::new(&mut f);
        let mut out = Vec::new();
        loop {
            let mut line = String::new();
            match r.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    if let Some(e) = parse_log_line(&line, 0, self.tz) {
                        if e.epoch >= self.last_event_epoch {
                            self.last_event_epoch = e.epoch;
                            out.push(e);
                        }
                    }
                }
                Err(_) => break,
            }
        }
        self.offset = f.metadata().map(|m| m.len()).unwrap_or(self.offset);
        out
    }
}

pub fn load_own_events(session_dir: &Path) -> Vec<Event> {
    let (events, _) = load_own_events_from(&session_dir.join("events.jsonl"), 0);
    events
}

/// Like load_own_events, but reads only bytes appended since `offset`,
/// returning the new offset after the last complete line.
pub fn load_own_events_from(path: &Path, offset: u64) -> (Vec<Event>, u64) {
    let mut out = Vec::new();
    let Ok(mut file) = std::fs::File::open(path) else { return (out, offset) };
    let len = file.metadata().map(|m| m.len()).unwrap_or(offset);
    if offset > len { return (out, 0); }
    use std::io::{Read, Seek, SeekFrom};
    if file.seek(SeekFrom::Start(offset)).is_err() { return (out, offset); }
    let mut buf = Vec::new();
    if file.read_to_end(&mut buf).is_err() { return (out, offset); }
    let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') else { return (out, offset) };
    let text = String::from_utf8_lossy(&buf[..=last_nl]);
    out.extend(text.lines().filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<Event>(l).ok()));
    (out, offset + (last_nl + 1) as u64)
}

pub fn clean_uid(uid: &str) -> String {
    uid.trim_end().trim_end_matches(')').trim().to_string()
}

pub fn resolve_event_users(events: &mut Vec<Event>) -> (Vec<Event>, HashMap<String, String>) {
    // join/leave presence intervals resolve display names -> usr_ ids
    for e in events.iter_mut() {
        if let Some(uid) = &e.user_id { e.user_id = Some(clean_uid(uid)); }
    }
    let mut namemap: HashMap<String, String> = HashMap::new();
    for e in events.iter() {
        if let (Some(name), Some(uid)) = (&e.name, &e.user_id) {
            if e.kind == "joined" || e.kind == "left" {
                namemap.entry(name.clone()).or_insert_with(|| uid.clone());
            }
        }
    }
    for e in events.iter_mut() {
        if e.user_id.is_none() {
            if let Some(name) = &e.name {
                if let Some(uid) = namemap.get(name) {
                    e.user_id = Some(uid.clone());
                }
            }
        }
    }
    (events.clone(), namemap)
}

pub fn ukey(e: &Event) -> String {
    // Display name when unresolved (never a usr_ id in the UI).
    e.user_id.clone().unwrap_or_else(|| e.name.clone().unwrap_or_else(|| "?".into()))
}

pub fn default_tz_offset() -> f64 {
    // std-only approximation: system local offset via TZ env / /etc/localtime
    // fallback 0 (the box runs UTC). Windows: use GetTimeZoneInformation.
    #[cfg(target_os = "windows")]
    {
        extern "system" {
            fn GetTimeZoneInformation(pz: *mut u8) -> u32;
        }
        // TIME_ZONE_INFORMATION is 176 bytes; Bias is first i32 (minutes)
        let mut buf = [0u8; 176];
        let rc = unsafe { GetTimeZoneInformation(buf.as_mut_ptr()) };
        if rc != 0xFFFFFFFF {
            let bias = i32::from_le_bytes(buf[0..4].try_into().unwrap());
            return -(bias as f64) / 60.0;
        }
        0.0
    }
    #[cfg(not(target_os = "windows"))]
    {
        0.0
    }
}
