use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::parse::{self, Event, iso_utc, hhmmss, ukey};
use crate::{Cli, Cmd};

pub const METRIC_KEYS: &[(&str, &str)] = &[
    ("frame", "interval_ms"), // m_flClientFrameIntervalMs, not vsync-quantized Δsys_time
    ("gpu", "app_gpu_ms"),
    ("cpu", "app_render_ms"),
    ("total_gpu", "total_gpu_ms"),
    ("comp_gpu", "comp_gpu_ms"),
    ("app_span", "app_span_ms"),
];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Frame {
    pub epoch: f64,
    pub frame_ms: Option<f64>,
    pub app_gpu_ms: Option<f64>,
    pub app_render_ms: Option<f64>,
    pub interval_ms: Option<f64>,
    pub total_gpu_ms: Option<f64>,
    pub app_span_ms: Option<f64>,
    pub comp_gpu_ms: Option<f64>,
    pub comp_cpu_ms: Option<f64>,
    #[serde(default)]
    pub src: String,
}

impl Frame {
    pub fn get(&self, key: &str) -> Option<f64> {
        match key {
            "frame_ms" => self.frame_ms,
            "app_gpu_ms" => self.app_gpu_ms,
            "app_render_ms" => self.app_render_ms,
            "interval_ms" => self.interval_ms,
            "total_gpu_ms" => self.total_gpu_ms,
            "app_span_ms" => self.app_span_ms,
            "comp_gpu_ms" => self.comp_gpu_ms,
            "comp_cpu_ms" => self.comp_cpu_ms,
            _ => None,
        }
    }
    pub fn set(&mut self, key: &str, v: Option<f64>) {
        match key {
            "frame_ms" => self.frame_ms = v,
            "app_gpu_ms" => self.app_gpu_ms = v,
            "app_render_ms" => self.app_render_ms = v,
            "interval_ms" => self.interval_ms = v,
            "total_gpu_ms" => self.total_gpu_ms = v,
            "app_span_ms" => self.app_span_ms = v,
            "comp_gpu_ms" => self.comp_gpu_ms = v,
            "comp_cpu_ms" => self.comp_cpu_ms = v,
            _ => {}
        }
    }
}

pub fn med(vals: &[f64]) -> f64 {
    if vals.is_empty() { return 0.0; }
    let mut s: Vec<f64> = vals.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = s.len();
    if n % 2 == 1 { s[n / 2] } else { (s[n / 2 - 1] + s[n / 2]) / 2.0 }
}

pub fn avg(vals: &[f64]) -> f64 {
    if vals.is_empty() { 0.0 } else { vals.iter().sum::<f64>() / vals.len() as f64 }
}

fn sgn(x: f64) -> i32 { if x > 0.0 { 1 } else if x < 0.0 { -1 } else { 0 } }

/// Mean of the MAD-trimmed values. Window medians are quantized to the
/// refresh interval (8.333 ms steps), so a median-of-medians gives
/// 0 / 8.333 / 4.168 (half-step) deltas; the trimmed mean is continuous.
fn trim_mean(vals: &[f64], k: f64) -> f64 {
    if vals.is_empty() { return 0.0; }
    let (kept, _) = trim_mad(vals, k);
    if kept.is_empty() { med(vals) } else { avg(&kept) }
}

fn trim_mad(vals: &[f64], k: f64) -> (Vec<f64>, f64) {
    if vals.is_empty() { return (vec![], 0.0); }
    let m = med(vals);
    let mut dev: Vec<f64> = vals.iter().map(|v| (v - m).abs()).collect();
    dev.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = dev.len();
    let mad = if n % 2 == 1 { dev[n / 2] } else { (dev[n / 2 - 1] + dev[n / 2]) / 2.0 };
    if mad <= 0.0 || k <= 0.0 { return (vals.to_vec(), m); }
    let thr = k * 1.4826 * mad;
    let kept: Vec<f64> = vals.iter().copied().filter(|v| (v - m).abs() <= thr).collect();
    if kept.is_empty() { (vals.to_vec(), m) } else { let m2 = med(&kept); (kept, m2) }
}

pub fn tier(n: usize, agree: f64, dmax: f64) -> &'static str {
    if n < 2 { "VERY LOW" }
    else if n >= 4 && agree >= 0.75 && dmax >= 1.0 { "HIGH" }
    else if n >= 3 && agree >= 0.60 { "MEDIUM" }
    else { "LOW" }
}

pub fn confidence_score(row: &Row) -> i32 {
    let n = row.n_pairs as f64;
    let mut score = (40.0 * n / 6.0).min(40.0) + 30.0 * row.sign_agreement;
    if row.n_h2s > 0 && row.n_s2h > 0 { score += 10.0; }
    score += match row.tier.as_str() {
        "HIGH" => 20.0, "MEDIUM" => 12.0, "LOW" => 5.0, _ => 0.0,
    };
    if row.drift_confounded { score -= 10.0; }
    score -= 15.0 * row.partial_frac;
    score.round().clamp(0.0, 100.0) as i32
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Row {
    pub avatar: String,
    pub avatar_name: String,
    pub worn_by: String,
    pub user_ids: String,
    pub n_pairs: usize,
    pub n_h2s: usize,
    pub n_s2h: usize,
    #[serde(default)]
    pub n_switch: usize, // avatar-switch (show->show) samples
    #[serde(default)]
    pub n_samples: usize,      // hide/show toggle samples evaluated
    #[serde(default)]
    pub n_dq: usize,           // pairs disqualified (skip reason)
    #[serde(default)]
    pub n_considered: usize,   // all pairs evaluated
    #[serde(default)]
    pub partial_frac: f64,   // share of kept pairs using the half-settle fallback
    #[serde(default)]
    pub deltas: BTreeMap<String, f64>,       // delta_<m>_ms
    #[serde(default)]
    pub weighted: BTreeMap<String, f64>,
    #[serde(default)]
    pub agree: BTreeMap<String, f64>,
    #[serde(default)]
    pub h2s: BTreeMap<String, Option<f64>>,
    #[serde(default)]
    pub s2h: BTreeMap<String, Option<f64>>,
    #[serde(default)]
    pub err: BTreeMap<String, f64>,
    #[serde(default)]
    pub iqr: BTreeMap<String, f64>,
    #[serde(default)]
    pub world_snr: BTreeMap<String, f64>,   // delta / background sigma (world-aware)
    #[serde(default)]
    pub world_sigma: BTreeMap<String, f64>, // background sigma per metric
    pub sign_agreement: f64,
    pub tier: String,
    pub drift_confounded: bool,
    pub confidence: i32,
}

impl Row {
    pub fn delta(&self, m: &str) -> f64 { *self.deltas.get(m).unwrap_or(&0.0) }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pair {
    pub direction: String,
    pub hide: (f64, Option<f64>),
    pub show: (f64, Option<f64>),
    #[serde(default)]
    pub skip: Option<String>,
    #[serde(default)]
    pub worn_avatar: Option<String>,
    #[serde(default)]
    pub n_hide: usize,
    #[serde(default)]
    pub n_show: usize,
    #[serde(default)]
    pub weight: f64,
    #[serde(default)]
    pub partial: bool,
    #[serde(default)]
    pub stats: BTreeMap<String, (f64, f64, f64)>, // mname -> (hide_med, show_med, delta)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SteadyRow {
    pub user: String,
    pub state: String,
    pub frames: usize,
    #[serde(default)]
    pub medians: BTreeMap<String, Option<f64>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rep {
    pub frames: Vec<Frame>,
    pub frame_epochs: Vec<f64>,
    pub events: Vec<Event>,
    pub namemap: HashMap<String, String>,
    pub users: Vec<String>,
    pub results: Vec<(String, Vec<Pair>)>,
    pub rows: Vec<Row>,
    pub steady: Vec<SteadyRow>,
    pub hitches: Vec<Hitch>,
    pub metrics: Vec<(String, String)>,
    pub stats: serde_json::Value,
}

pub struct Opts {
    pub settle: f64,
    pub fixed_window: f64,
    pub window: f64,
    pub gap_min: f64,
    pub trim_k: f64,
    pub contam_margin: f64,
    pub world_margin: f64,
    pub spike: f64,
    pub max_win: f64,
    pub event_lag: f64,
    pub metrics: Vec<String>,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            settle: 3.0, fixed_window: 5.0, window: 30.0, gap_min: 3.0,
            trim_k: 5.0, contam_margin: 2.0, world_margin: 3.0, spike: 3.0,
            max_win: 10.0, event_lag: 0.0,
            metrics: vec!["frame".into(), "gpu".into(), "cpu".into()],
        }
    }
}

fn metric_key(name: &str) -> &'static str {
    METRIC_KEYS.iter().find(|(n, _)| *n == name).map(|(_, k)| *k).unwrap_or("")
}

fn build_intervals(events: &[Event]) -> HashMap<String, Vec<(f64, Option<f64>, Option<String>)>> {
    let mut per_user: HashMap<String, Vec<&Event>> = HashMap::new();
    for e in events {
        if e.kind == "moderation" {
            per_user.entry(ukey(e)).or_default().push(e);
        }
    }
    let mut out = HashMap::new();
    for (u, evs) in per_user {
        let mut ivs = Vec::new();
        let mut cur_start: Option<f64> = None;
        let mut cur_state: Option<String> = None;
        for e in evs {
            if let Some(s) = cur_start {
                ivs.push((s, Some(e.epoch), cur_state.clone()));
            }
            cur_start = Some(e.epoch);
            cur_state = match e.state.as_deref() {
                Some("removed") | None => None,
                Some(s) => Some(s.to_string()),
            };
        }
        ivs.push((cur_start.unwrap_or(0.0), None, cur_state));
        out.insert(u, ivs);
    }
    out
}

fn window_frames_with_settle<'a>(frames: &'a [Frame], frame_epochs: &[f64], sorted_event_times: &[f64],
                               lo: f64, hi: f64, settle: f64) -> Vec<&'a Frame> {
    let i = frame_epochs.partition_point(|&x| x < lo);
    let j = frame_epochs.partition_point(|&x| x <= hi);
    frames[i..j].iter().filter(|f| {
        let idx = sorted_event_times.partition_point(|&x| x <= f.epoch);
        idx == 0 || (f.epoch - sorted_event_times[idx - 1]) >= settle
    }).collect()
}

/// Full-settle windows, falling back to half settle when that leaves
/// <25 frames (toggles closer than settle+window). Fallback pairs are
/// marked partial: usable, but lower weight/confidence.
fn window_pair<'a>(frames: &'a [Frame], frame_epochs: &[f64], sorted_event_times: &[f64],
               hide: (f64, f64), show: (f64, f64), settle: f64) -> (Vec<&'a Frame>, Vec<&'a Frame>, bool) {
    let mut fh = window_frames_with_settle(frames, frame_epochs, sorted_event_times, hide.0, hide.1, settle);
    let mut fs = window_frames_with_settle(frames, frame_epochs, sorted_event_times, show.0, show.1, settle);
    if fh.len() < 25 || fs.len() < 25 {
        let fh2 = window_frames_with_settle(frames, frame_epochs, sorted_event_times, hide.0, hide.1, settle * 0.5);
        let fs2 = window_frames_with_settle(frames, frame_epochs, sorted_event_times, show.0, show.1, settle * 0.5);
        if fh2.len() >= 25 && fs2.len() >= 25 { fh = fh2; fs = fs2; return (fh, fs, true); }
    }
    (fh, fs, false)
}

fn bench_pairs(
    frames: &[Frame], frame_epochs: &[f64],
    ivs: &[(f64, Option<f64>, Option<String>)],
    opts: &Opts, sorted_event_times: &[f64], other_times: &[f64],
    jl_times: &[f64], world_times: &[f64], camera_times: &[f64],
    switch_events: &[(f64, String)], metrics: &[(String, String)],
    last_frame_epoch: f64,
) -> Vec<Pair> {
    let settle_ok = |t: f64| -> bool {
        let i = frame_epochs.iter().take_while(|&&x| x <= t).count();
        // bisect_right on sorted_event_times
        let idx = sorted_event_times.partition_point(|&x| x <= t);
        idx == 0 || (t - sorted_event_times[idx - 1]) >= opts.settle
    };
    let _ = settle_ok;
    let window_frames = |lo: f64, hi: f64| -> Vec<&Frame> {
        window_frames_with_settle(frames, frame_epochs, sorted_event_times, lo, hi, opts.settle)
    };
    let any_in = |ts: &[f64], lo: f64, hi: f64| -> bool {
        let i = ts.partition_point(|&x| x < lo);
        i < ts.len() && ts[i] <= hi
    };

    let a_epochs: Vec<f64> = switch_events.iter().map(|(t, _)| *t).collect();
    let mut pairs = Vec::new();
    for k in 0..ivs.len().saturating_sub(1) {
        let (s1, e1, st1) = &ivs[k];
        let (s2, e2, st2) = &ivs[k + 1];
        let (st1, st2) = (st1.clone(), st2.clone());
        if !(st1.is_some() && st2.is_some() && st1 != st2) { continue; }
        let (hide, show, direction) = if st1.as_deref() == Some("hide") {
            ((*s1, *e1), (*s2, *e2), "h2s")
        } else {
            ((*s2, *e2), (*s1, *e1), "s2h")
        };
        let b = *s2; // boundary = start of second interval
        let hide_hi_eff = hide.1.unwrap_or(last_frame_epoch);
        let (hide_win, show_win) = if opts.fixed_window > 0.0 {
            let post_hi = b + opts.settle + opts.fixed_window;
            if st1.as_deref() == Some("hide") {
                ((hide.0.max(b - opts.fixed_window), b),
                 (b, show.1.unwrap_or(post_hi).min(post_hi)))
            } else {
                ((b, hide.1.unwrap_or(post_hi).min(post_hi)),
                 (show.0.max(b - opts.fixed_window), b))
            }
        } else {
            if st1.as_deref() == Some("hide") {
                let clip_hi = show.1.unwrap_or(b + opts.window).min(b + opts.window);
                ((hide.0, hide_hi_eff), (b, clip_hi))
            } else {
                let clip_lo = show.0.max(b - opts.window);
                ((b, hide_hi_eff), (clip_lo, b))
            }
        };
        let (hide_lo, hide_hi) = hide_win;
        let (show_lo, show_hi) = show_win;
        let skip = |reason: &str| Pair {
            direction: direction.to_string(), hide: (hide_lo, Some(hide_hi)),
            show: (show_lo, Some(show_hi)), skip: Some(reason.into()),
            worn_avatar: None, n_hide: 0, n_show: 0, weight: 0.0, stats: Default::default(), partial: false,
        };
        let span_lo = hide_lo.min(show_lo) - opts.contam_margin;
        let span_hi = hide_hi.max(show_hi) + opts.contam_margin;
        if any_in(other_times, span_lo, span_hi) {
            pairs.push(skip("other-user moderation change inside window")); continue;
        }
        if any_in(jl_times, span_lo, span_hi) {
            pairs.push(skip("player join/leave inside window")); continue;
        }
        if opts.fixed_window > 0.0 {
            if any_in(world_times, span_lo - opts.world_margin, span_hi + opts.world_margin) {
                pairs.push(skip("world change near window")); continue;
            }
        }
        // Camera on/off changes what renders entirely: any toggle inside
        // either window (plus contamination margin) disqualifies the pair.
        if any_in(camera_times, span_lo, span_hi) {
            pairs.push(skip("camera toggle inside window")); continue;
        }
        let lo_i = a_epochs.partition_point(|&x| x < show_lo);
        let hi_i = a_epochs.partition_point(|&x| x <= show_hi);
        let prior_avatar = if lo_i > 0 { Some(switch_events[lo_i - 1].1.clone()) } else { None };
        let mut worn_set: HashSet<String> = switch_events[lo_i..hi_i].iter().map(|(_, a)| a.clone()).collect();
        if let Some(p) = &prior_avatar { worn_set.insert(p.clone()); }
        if worn_set.len() > 1 || (prior_avatar.is_none() && !worn_set.is_empty()) {
            pairs.push(skip("avatar change inside show window")); continue;
        }
        let worn_avatar = prior_avatar.unwrap_or_else(|| "(unknown)".into());
        let (fh, fs, partial) = window_pair(frames, frame_epochs, sorted_event_times, (hide_lo, hide_hi), (show_lo, show_hi), opts.settle);
        // Frame lag spike: a single frame >= opts.spike x the window
        // median (and >= 25 ms) disqualifies the whole pair.
        let has_spike = |ws: &[&Frame]| -> bool {
            let vals: Vec<f64> = ws.iter().filter_map(|f| f.interval_ms).collect();
            if vals.len() < 10 { return false; }
            let m = med(&vals);
            m > 0.0 && vals.iter().any(|&v| v >= opts.spike * m)
        };
        if has_spike(&fh) || has_spike(&fs) {
            pairs.push(skip("frame lag spike in window")); continue;
        }
        if fh.len() < 25 || fs.len() < 25 {
            pairs.push(skip(&format!("too few frames (hide={}, show={})", fh.len(), fs.len())));
            continue;
        }
        let mut stats: BTreeMap<String, (f64, f64, f64)> = BTreeMap::new();
        let mut empty_metric: Option<String> = None;
        for (mname, mkey) in metrics {
            let hv: Vec<f64> = fh.iter().filter_map(|f| f.get(mkey)).collect();
            let sv: Vec<f64> = fs.iter().filter_map(|f| f.get(mkey)).collect();
            if hv.is_empty() || sv.is_empty() { empty_metric = Some(mname.clone()); break; }
            let (gh, gs) = if opts.trim_k > 0.0 {
                (trim_mean(&hv, opts.trim_k), trim_mean(&sv, opts.trim_k))
            } else { (med(&hv), med(&sv)) };
            stats.insert(mname.clone(), (gh, gs, gs - gh));
        }
        if let Some(m) = empty_metric {
            pairs.push(skip(&format!("no valid frames for metric {m}")));
            continue;
        }
        // Showing an avatar adds work: a negative delta on any metric
        // (shown faster than hidden) is a pacing/artefact, not the avatar.
        // The whole toggle reading is non-valid.
        let neg: Vec<&str> = stats.iter().filter(|(_, (_, _, d))| *d < 0.0).map(|(m, _)| m.as_str()).collect();
        if !neg.is_empty() {
            pairs.push(skip(&format!("negative delta ({})", neg.join(", ")))); continue;
        }
        pairs.push(Pair {
            direction: direction.to_string(), hide: (hide_lo, Some(hide_hi)),
            show: (show_lo, Some(show_hi)), skip: None,
            worn_avatar: Some(worn_avatar), n_hide: fh.len(), n_show: fs.len(),
            weight: (fh.len().min(fs.len())) as f64 * if partial { 0.5 } else { 1.0 }, stats, partial,
        });
    }
    pairs
}


/// A player leaving is a show->hide transition without moderation:
/// pre-leave frames have the avatar, post-leave frames do not.
/// Same windows, settle, DQs and stats as bench_pairs, direction "s2h".
fn bench_leave_pairs(
    frames: &[Frame], frame_epochs: &[f64],
    ivs: &[(f64, Option<f64>, Option<String>)],
    leave_epochs: &[f64], opts: &Opts, sorted_event_times: &[f64],
    all_mod_times: &[f64], jl_times: &[f64], world_times: &[f64],
    camera_times: &[f64], switch_events: &[(f64, String)],
    metrics: &[(String, String)], last_frame_epoch: f64,
) -> Vec<Pair> {
    let window_frames = |lo: f64, hi: f64| -> Vec<&Frame> {
        window_frames_with_settle(frames, frame_epochs, sorted_event_times, lo, hi, opts.settle)
    };
    let any_in = |ts: &[f64], lo: f64, hi: f64| -> bool {
        let i = ts.partition_point(|&x| x < lo);
        i < ts.len() && ts[i] <= hi
    };
    let a_epochs: Vec<f64> = switch_events.iter().map(|(t, _)| *t).collect();
    let mut pairs = Vec::new();
    for &b in leave_epochs {
        let (show_win, hide_win) = if opts.fixed_window > 0.0 {
            ((b - opts.fixed_window, b), (b, b + opts.settle + opts.fixed_window))
        } else {
            ((b - opts.window, b), (b, b + opts.window))
        };
        let (show_lo, show_hi) = show_win;
        let (hide_lo, hide_hi) = hide_win;
        let skip = |reason: &str| Pair {
            direction: "s2h".into(), hide: (hide_lo, Some(hide_hi)),
            show: (show_lo, Some(show_hi)), skip: Some(reason.into()),
            worn_avatar: None, n_hide: 0, n_show: 0, weight: 0.0, stats: Default::default(), partial: false,
        };
        let span_lo = show_lo - opts.contam_margin;
        let span_hi = hide_hi + opts.contam_margin;
        // No cost change if the avatar was hidden when they left.
        let hidden = ivs.iter().any(|(st, en, state)| *st <= b && en.map_or(true, |e| b < e)
            && state.as_deref() == Some("hide"));
        if hidden {
            pairs.push(skip("hidden at leave")); continue;
        }
        if any_in(all_mod_times, span_lo, span_hi) {
            pairs.push(skip("moderation change inside window")); continue;
        }
        // Any other join/leave (not this boundary itself) contaminates.
        let other_jl = jl_times.iter().filter(|&&t| t >= span_lo && t <= span_hi && (t - b).abs() > 1e-6).count();
        if other_jl > 0 {
            pairs.push(skip("player join/leave inside window")); continue;
        }
        if opts.fixed_window > 0.0 && any_in(world_times, span_lo - opts.world_margin, span_hi + opts.world_margin) {
            pairs.push(skip("world change near window")); continue;
        }
        if any_in(camera_times, span_lo, span_hi) {
            pairs.push(skip("camera toggle inside window")); continue;
        }
        let lo_i = a_epochs.partition_point(|&x| x < show_lo);
        let hi_i = a_epochs.partition_point(|&x| x <= show_hi);
        let prior_avatar = if lo_i > 0 { Some(switch_events[lo_i - 1].1.clone()) } else { None };
        let mut worn_set: HashSet<String> = switch_events[lo_i..hi_i].iter().map(|(_, a)| a.clone()).collect();
        if let Some(p) = &prior_avatar { worn_set.insert(p.clone()); }
        if worn_set.len() > 1 || (prior_avatar.is_none() && !worn_set.is_empty()) {
            pairs.push(skip("avatar change inside show window")); continue;
        }
        let worn_avatar = prior_avatar.unwrap_or_else(|| "(unknown)".into());
        let (fh, fs, partial) = window_pair(frames, frame_epochs, sorted_event_times, (hide_lo, hide_hi), (show_lo, show_hi), opts.settle);
        let has_spike = |ws: &[&Frame]| -> bool {
            let vals: Vec<f64> = ws.iter().filter_map(|f| f.interval_ms).collect();
            if vals.len() < 10 { return false; }
            let m = med(&vals);
            m > 0.0 && vals.iter().any(|&v| v >= opts.spike * m)
        };
        if has_spike(&fh) || has_spike(&fs) {
            pairs.push(skip("frame lag spike in window")); continue;
        }
        if fh.len() < 25 || fs.len() < 25 {
            pairs.push(skip(&format!("too few frames (hide={}, show={})", fh.len(), fs.len())));
            continue;
        }
        let mut stats: BTreeMap<String, (f64, f64, f64)> = BTreeMap::new();
        let mut empty_metric: Option<String> = None;
        for (mname, mkey) in metrics {
            let hv: Vec<f64> = fh.iter().filter_map(|f| f.get(mkey)).collect();
            let sv: Vec<f64> = fs.iter().filter_map(|f| f.get(mkey)).collect();
            if hv.is_empty() || sv.is_empty() { empty_metric = Some(mname.clone()); break; }
            let (gh, gs) = if opts.trim_k > 0.0 {
                (trim_mean(&hv, opts.trim_k), trim_mean(&sv, opts.trim_k))
            } else { (med(&hv), med(&sv)) };
            stats.insert(mname.clone(), (gh, gs, gs - gh));
        }
        if let Some(m) = empty_metric {
            pairs.push(skip(&format!("no valid frames for metric {m}")));
            continue;
        }
        let neg: Vec<&str> = stats.iter().filter(|(_, (_, _, d))| *d < 0.0).map(|(m, _)| m.as_str()).collect();
        if !neg.is_empty() {
            pairs.push(skip(&format!("negative delta ({})", neg.join(", ")))); continue;
        }
        pairs.push(Pair {
            direction: "s2h".into(), hide: (hide_lo, Some(hide_hi)),
            show: (show_lo, Some(show_hi)), skip: None,
            worn_avatar: Some(worn_avatar), n_hide: fh.len(), n_show: fs.len(),
            weight: (fh.len().min(fs.len())) as f64 * if partial { 0.5 } else { 1.0 }, stats, partial,
        });
    }
    pairs
}


/// Shared window evaluation for join/switch pairs: spike, >=25 frames,
/// MAD-trimmed medians, negative-delta DQ. show/hide roles are the
/// caller's (post/pre for join, post/pre for switch).
fn eval_window_pair(
    frames: &[Frame], frame_epochs: &[f64], opts: &Opts,
    sorted_event_times: &[f64], metrics: &[(String, String)],
    direction: &str, show_win: (f64, f64), hide_win: (f64, f64),
    worn_avatar: String,
) -> Pair {
    let skip = |reason: &str| Pair {
        direction: direction.into(), hide: (hide_win.0, Some(hide_win.1)),
        show: (show_win.0, Some(show_win.1)), skip: Some(reason.into()),
        worn_avatar: None, n_hide: 0, n_show: 0, weight: 0.0, stats: Default::default(), partial: false,
    };
    let window_frames = |lo: f64, hi: f64| -> Vec<&Frame> {
        window_frames_with_settle(frames, frame_epochs, sorted_event_times, lo, hi, opts.settle)
    };
    let (fh, fs, partial) = window_pair(frames, frame_epochs, sorted_event_times, hide_win, show_win, opts.settle);
    let has_spike = |ws: &[&Frame]| -> bool {
        let vals: Vec<f64> = ws.iter().filter_map(|f| f.interval_ms).collect();
        if vals.len() < 10 { return false; }
        let m = med(&vals);
        m > 0.0 && vals.iter().any(|&v| v >= opts.spike * m)
    };
    if has_spike(&fh) || has_spike(&fs) {
        return skip("frame lag spike in window");
    }
    if fh.len() < 25 || fs.len() < 25 {
        return skip(&format!("too few frames (hide={}, show={})", fh.len(), fs.len()));
    }
    let mut stats: BTreeMap<String, (f64, f64, f64)> = BTreeMap::new();
    for (mname, mkey) in metrics {
        let hv: Vec<f64> = fh.iter().filter_map(|f| f.get(mkey)).collect();
        let sv: Vec<f64> = fs.iter().filter_map(|f| f.get(mkey)).collect();
        if hv.is_empty() || sv.is_empty() {
            return skip(&format!("no valid frames for metric {mname}"));
        }
        let (gh, gs) = if opts.trim_k > 0.0 {
            (trim_mean(&hv, opts.trim_k), trim_mean(&sv, opts.trim_k))
        } else { (med(&hv), med(&sv)) };
        stats.insert(mname.clone(), (gh, gs, gs - gh));
    }
    let neg: Vec<&str> = stats.iter().filter(|(_, (_, _, d))| *d < 0.0).map(|(m, _)| m.as_str()).collect();
    if !neg.is_empty() {
        return skip(&format!("negative delta ({})", neg.join(", ")));
    }
    Pair {
        direction: direction.into(), hide: (hide_win.0, Some(hide_win.1)),
        show: (show_win.0, Some(show_win.1)), skip: None,
        worn_avatar: Some(worn_avatar), n_hide: fh.len(), n_show: fs.len(),
        weight: (fh.len().min(fs.len())) as f64 * if partial { 0.5 } else { 1.0 }, stats, partial,
    }
}

/// Joining is a hide->show transition: pre-join frames have no avatar,
/// post-join frames do. Same DQs as the other boundary pairs.
fn bench_join_pairs(
    frames: &[Frame], frame_epochs: &[f64],
    ivs: &[(f64, Option<f64>, Option<String>)],
    join_epochs: &[f64], opts: &Opts, sorted_event_times: &[f64],
    all_mod_times: &[f64], jl_times: &[f64], world_times: &[f64],
    camera_times: &[f64], switch_events: &[(f64, String)],
    metrics: &[(String, String)],
) -> Vec<Pair> {
    let any_in = |ts: &[f64], lo: f64, hi: f64| -> bool {
        let i = ts.partition_point(|&x| x < lo);
        i < ts.len() && ts[i] <= hi
    };
    let mut pairs = Vec::new();
    for &b in join_epochs {
        let (hide_win, show_win) = if opts.fixed_window > 0.0 {
            ((b - opts.fixed_window, b), (b, b + opts.settle + opts.fixed_window))
        } else {
            ((b - opts.window, b), (b, b + opts.window))
        };
        let skip = |reason: &str| Pair {
            direction: "h2s".into(), hide: (hide_win.0, Some(hide_win.1)),
            show: (show_win.0, Some(show_win.1)), skip: Some(reason.into()),
            worn_avatar: None, n_hide: 0, n_show: 0, weight: 0.0, stats: Default::default(), partial: false,
        };
        let span_lo = hide_win.0 - opts.contam_margin;
        let span_hi = show_win.1 + opts.contam_margin;
        // Count only if the avatar is shown at join: not hidden.
        if ivs.iter().any(|(st, en, state)| *st <= b && en.map_or(true, |e| b < e)
            && state.as_deref() == Some("hide")) {
            pairs.push(skip("hidden at join")); continue;
        }
        if any_in(all_mod_times, span_lo, span_hi) {
            pairs.push(skip("moderation change inside window")); continue;
        }
        if jl_times.iter().any(|&t| t >= span_lo && t <= span_hi && (t - b).abs() > 1e-6) {
            pairs.push(skip("player join/leave inside window")); continue;
        }
        if opts.fixed_window > 0.0 && any_in(world_times, span_lo - opts.world_margin, span_hi + opts.world_margin) {
            pairs.push(skip("world change near window")); continue;
        }
        if any_in(camera_times, span_lo, span_hi) {
            pairs.push(skip("camera toggle inside window")); continue;
        }
        // Worn avatar: a switch inside the post window is the spawn
        // avatar; a second distinct one (or one differing from a prior
        // avatar) means it changed mid-window.
        let prior = switch_events.iter().rev().find(|(t, _)| *t < b).map(|(_, a)| a.clone());
        let post: Vec<&String> = switch_events.iter()
            .filter(|(t, _)| *t > b && *t <= show_win.1).map(|(_, a)| a).collect();
        let distinct: HashSet<&String> = post.iter().copied().collect();
        if distinct.len() > 1 || (post.len() == 1 && prior.as_ref().map_or(false, |pr| pr != post[0])) {
            pairs.push(skip("avatar change inside show window")); continue;
        }
        let worn = if let Some(a) = post.first() { (*a).clone() }
                   else { prior.unwrap_or_else(|| "(unknown)".into()) };
        pairs.push(eval_window_pair(frames, frame_epochs, opts, sorted_event_times, metrics,
                                    "h2s", show_win, hide_win, worn));
    }
    pairs
}

/// Avatar switch is a show->show transition: pre = old avatar, post = new
/// avatar; delta = new - old (relative to the previous avatar, not hidden).
/// Direction "s2s"; the row is attributed to the new avatar.
fn bench_switch_pairs(
    frames: &[Frame], frame_epochs: &[f64],
    ivs: &[(f64, Option<f64>, Option<String>)],
    opts: &Opts, sorted_event_times: &[f64],
    all_mod_times: &[f64], jl_times: &[f64], world_times: &[f64],
    camera_times: &[f64], switch_events: &[(f64, String)],
    metrics: &[(String, String)],
) -> Vec<Pair> {
    let any_in = |ts: &[f64], lo: f64, hi: f64| -> bool {
        let i = ts.partition_point(|&x| x < lo);
        i < ts.len() && ts[i] <= hi
    };
    let mut pairs = Vec::new();
    for (idx, &(b, ref new_avatar)) in switch_events.iter().enumerate() {
        let (hide_win, show_win) = if opts.fixed_window > 0.0 {
            ((b - opts.fixed_window, b), (b, b + opts.settle + opts.fixed_window))
        } else {
            ((b - opts.window, b), (b, b + opts.window))
        };
        let span_lo = hide_win.0 - opts.contam_margin;
        let span_hi = show_win.1 + opts.contam_margin;
        // Only a visibility flip counts: hidden->shown or shown->hidden
        // across the switch. A show->show switch is a relative cost
        // change, not a hide/show sample.
        let state_at = |t: f64| -> &'static str {
            for (st, en, state) in ivs.iter() {
                if t >= *st && en.map_or(true, |e| t < e) {
                    return if state.as_deref() == Some("hide") { "hide" } else { "show" };
                }
            }
            "show"
        };
        let (before, after) = (state_at(b - 1e-6), state_at(b + 1e-6));
        let direction: &str = if before == "hide" && after == "show" { "h2s" }
            else if before == "show" && after == "hide" { "s2h" } else {
                pairs.push(Pair { direction: "s2s".into(), hide: (hide_win.0, Some(hide_win.1)),
                    show: (show_win.0, Some(show_win.1)), skip: Some("no visibility change (show->show)".into()),
                    worn_avatar: None, n_hide: 0, n_show: 0, weight: 0.0, stats: Default::default(), partial: false });
                continue;
            };
        let skip = |reason: &str| Pair {
            direction: direction.into(), hide: (hide_win.0, Some(hide_win.1)),
            show: (show_win.0, Some(show_win.1)), skip: Some(reason.into()),
            worn_avatar: None, n_hide: 0, n_show: 0, weight: 0.0, stats: Default::default(), partial: false,
        };
        if idx == 0 {
            pairs.push(skip("no prior avatar")); continue;
        }
        // Allow the flip's own moderation events (at b, and one just
        // before it); any other moderation in the span contaminates.
        let flip_allowed = all_mod_times.iter().filter(|&&t| t >= span_lo && t <= span_hi
            && ((t - b).abs() <= 1e-6 || (b - t > 0.0 && b - t <= 1.0))).count();
        if all_mod_times.iter().filter(|&&t| t >= span_lo && t <= span_hi).count() != flip_allowed {
            pairs.push(skip("moderation change inside window")); continue;
        }
        if any_in(jl_times, span_lo, span_hi) {
            pairs.push(skip("player join/leave inside window")); continue;
        }
        if opts.fixed_window > 0.0 && any_in(world_times, span_lo - opts.world_margin, span_hi + opts.world_margin) {
            pairs.push(skip("world change near window")); continue;
        }
        if any_in(camera_times, span_lo, span_hi) {
            pairs.push(skip("camera toggle inside window")); continue;
        }
        if switch_events[..idx].iter().chain(&switch_events[idx + 1..])
            .any(|(t, _)| *t >= span_lo && *t <= span_hi) {
            pairs.push(skip("avatar change inside window")); continue;
        }
        // hide_win/show_win are pre/post; map them to hide/show sides
        // by the visibility flip (h2s: pre=hide, post=show; s2h: reversed).
        let (eval_show, eval_hide) = if direction == "s2h" { (hide_win, show_win) } else { (show_win, hide_win) };
        pairs.push(eval_window_pair(frames, frame_epochs, opts, sorted_event_times, metrics,
                                    direction, eval_show, eval_hide, new_avatar.clone()));
    }
    pairs
}

pub fn aggregate_avatars(
    results: &[(String, Vec<Pair>)], metrics: &[(String, String)],
    max_win: f64, namemap: &HashMap<String, String>, last_frame_epoch: f64,
) -> Vec<Row> {
    aggregate_avatars_world(results, metrics, max_win, namemap, last_frame_epoch, &[])
}

pub fn aggregate_avatars_world(
    results: &[(String, Vec<Pair>)], metrics: &[(String, String)],
    max_win: f64, namemap: &HashMap<String, String>, last_frame_epoch: f64,
    world_bg: &[(f64, f64, BTreeMap<String, f64>)],
) -> Vec<Row> {
    // Split per (user, avatar): one row per wearer, not pooled across users.
    let mut per_avatar: HashMap<(String, String), Vec<&Pair>> = HashMap::new();
    let mut counts: HashMap<(String, String), (usize, usize)> = HashMap::new(); // (considered, disqualified)
    for (user, pairs) in results {
        for pc in pairs {
            let worn_all = pc.worn_avatar.clone().unwrap_or_else(|| "(unknown)".into());
            let ck = counts.entry((worn_all.clone(), user.clone())).or_default();
            ck.0 += 1;
            if pc.skip.is_some() { ck.1 += 1; continue; }
            let wh = pc.hide.1.map_or(last_frame_epoch - pc.hide.0, |e| e - pc.hide.0);
            let ws = pc.show.1.map_or(last_frame_epoch - pc.show.0, |e| e - pc.show.0);
            if wh > max_win || ws > max_win { continue; }
            // Belt-and-braces for cached/legacy pairs: any negative
            // metric delta disqualifies the reading; count it as DQ.
            if pc.stats.values().any(|st| st.2 < 0.0) { ck.1 += 1; continue; }
            let worn = pc.worn_avatar.clone().unwrap_or_else(|| "(unknown)".into());
            per_avatar.entry((worn, user.clone())).or_default().push(pc);
        }
    }
    let mut rows = Vec::new();
    for ((worn, user), ps) in per_avatar.iter_mut() {
        let users = vec![user.clone()];
        let worn = if worn == "(unknown)" { String::new() } else { worn.clone() };
        // Display names only, never usr_ ids. namemap is name -> usr_ id,
        // so reverse-lookup only when the key actually is a usr_ id;
        // a display-name key is already the name (looking it up in the
        // map would return the usr_ id itself -- the old bug).
        let name_of = |u: &str| -> String {
            let u = crate::parse::clean_uid(u.strip_prefix("name:").unwrap_or(u));
            if u.starts_with("usr_") {
                namemap.iter().find(|(_, uid)| crate::parse::clean_uid(uid) == u)
                    .map(|(n, _)| n.clone()).unwrap_or_else(|| u.to_string())
            } else { u.to_string() }
        };
        let display = if !worn.is_empty() { worn.clone() } else { name_of(user) };
        let worn_by = name_of(user);
        let (n_considered, n_dq) = counts.get(&(if worn.is_empty() { "(unknown)".into() } else { worn.clone() }, user.clone())).copied().unwrap_or((ps.len(), 0));
        let mut row = Row {
            avatar: display.clone(), avatar_name: if worn.is_empty() { "(unknown)".into() } else { worn.clone() },
            worn_by, user_ids: users.join("; "), n_pairs: ps.len(),
            n_samples: n_considered,
            n_dq, n_considered,
            n_h2s: ps.iter().filter(|p| p.direction == "h2s").count(),
            n_s2h: ps.iter().filter(|p| p.direction == "s2h").count(),
            n_switch: ps.iter().filter(|p| p.direction == "s2s").count(),
            ..Default::default()
        };
        let mut agrees = Vec::new();
        let mut dmax = 0.0f64;
        let mut drift = false;
        for (mname, _mkey) in metrics {
            let deltas: Vec<f64> = ps.iter().filter_map(|p| p.stats.get(mname).map(|s| s.2)).collect();
            if deltas.is_empty() { continue; }
            let m_med = med(&deltas);
            let tot_w: f64 = ps.iter().map(|p| p.weight).sum();
            let m_w = if tot_w > 0.0 {
                ps.iter().filter_map(|p| p.stats.get(mname).map(|s| p.weight * s.2)).sum::<f64>() / tot_w
            } else { 0.0 };
            let s = sgn(m_med);
            let ag = if s != 0 { deltas.iter().filter(|&&v| v * s as f64 > 0.0).count() as f64 / deltas.len() as f64 } else { 0.0 };
            let h: Vec<f64> = ps.iter().filter(|p| p.direction == "h2s").filter_map(|p| p.stats.get(mname).map(|s| s.2)).collect();
            let sh: Vec<f64> = ps.iter().filter(|p| p.direction == "s2h").filter_map(|p| p.stats.get(mname).map(|s| s.2)).collect();
            let h2s_m = if h.is_empty() { None } else { Some(med(&h)) };
            let s2h_m = if sh.is_empty() { None } else { Some(med(&sh)) };
            if let (Some(hm), Some(sm)) = (h2s_m, s2h_m) {
                if sgn(hm) != sgn(sm) && sgn(hm) != 0 && sgn(sm) != 0 { drift = true; }
            }
            row.deltas.insert(mname.clone(), m_med.round() / 1000.0 * 1000.0);
            row.deltas.insert(mname.clone(), (m_med * 1000.0).round() / 1000.0);
            row.weighted.insert(mname.clone(), (m_w * 1000.0).round() / 1000.0);
            row.agree.insert(mname.clone(), (ag * 100.0).round() / 100.0);
            row.h2s.insert(mname.clone(), h2s_m.map(|v| (v * 1000.0).round() / 1000.0));
            row.s2h.insert(mname.clone(), s2h_m.map(|v| (v * 1000.0).round() / 1000.0));
            row.err.insert(mname.clone(), (med(&deltas.iter().map(|d| (d - m_med).abs()).collect::<Vec<_>>()) * 1000.0).round() / 1000.0);
            let mut sd = deltas.clone();
            sd.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let q = |p: f64| sd[((p * sd.len() as f64) as usize).min(sd.len() - 1)];
            row.iqr.insert(mname.clone(), ((q(0.75) - q(0.25)) * 1000.0).round() / 1000.0);
            agrees.push(ag);
            dmax = dmax.max(m_med.abs());
        }
        row.sign_agreement = if agrees.is_empty() { 0.0 } else { (avg(&agrees) * 100.0).round() / 100.0 };
        // Partial pairs (half-settle fallback) are real data, but less
        // settled: trim the confidence proportionally.
        row.partial_frac = if ps.is_empty() { 0.0 } else { ps.iter().filter(|p| p.partial).count() as f64 / ps.len() as f64 };
        row.tier = tier(ps.len(), row.sign_agreement, dmax).into();
        row.drift_confounded = drift;
        // World-aware: SNR of each metric's delta against the background
        // variation of the world the pair was measured in.
        if !world_bg.is_empty() {
            for (mname, _) in metrics {
                let snrs: Vec<f64> = ps.iter().filter_map(|pc| {
                    let mid = (pc.hide.0 + pc.show.0) / 2.0;
                    let seg = world_bg.iter().find(|(lo, hi, _)| mid >= *lo && mid <= *hi)?;
                    let sigma = seg.2.get(mname).copied().unwrap_or(0.0);
                    if sigma <= 0.0 { return None; }
                    pc.stats.get(mname).map(|st| st.2.abs() / sigma)
                }).collect();
                if !snrs.is_empty() {
                    row.world_snr.insert(mname.clone(), (med(&snrs) * 100.0).round() / 100.0);
                    let sigma = world_bg.iter().find_map(|(_, _, m)| m.get(mname).copied());
                    if let Some(sg) = sigma { row.world_sigma.insert(mname.clone(), (sg * 1000.0).round() / 1000.0); }
                }
            }
        }
        row.confidence = confidence_score(&row);
        // Re-apply world adjustment after base scoring (same rule).
        if !world_bg.is_empty() && !row.world_snr.is_empty() {
            let snr_min = row.world_snr.values().fold(f64::INFINITY, |a, &b| a.min(b));
            if row.world_snr.len() == metrics.len() && snr_min.is_finite() {
                if snr_min >= 3.0 { row.confidence = (row.confidence + 10).min(100); }
                else if snr_min < 1.0 { row.confidence = (row.confidence - 12).max(0); }
            }
        }
        rows.push(row);
    }
    let tier_rank = |t: &str| match t { "HIGH" => 0, "MEDIUM" => 1, "LOW" => 2, _ => 3 };
    let primary = metrics.first().map(|(n, _)| n.clone()).unwrap_or_default();
    rows.sort_by(|a, b| {
        tier_rank(&a.tier).cmp(&tier_rank(&b.tier))
            .then_with(|| {
                let ma = metrics.iter().map(|(m, _)| a.delta(m).abs()).fold(0.0f64, f64::max);
                let mb = metrics.iter().map(|(m, _)| b.delta(m).abs()).fold(0.0f64, f64::max);
                mb.partial_cmp(&ma).unwrap()
            })
            .then_with(|| b.delta(&primary).abs().partial_cmp(&a.delta(&primary).abs()).unwrap())
            .then_with(|| a.avatar.cmp(&b.avatar))
    });
    rows
}

/// World segments from Enter/Exit world events: (start, end).
/// No world events -> one segment covering the whole capture.
pub fn world_segments(events: &[Event], last_epoch: f64) -> Vec<(f64, f64)> {
    let mut segs: Vec<(f64, Option<f64>)> = Vec::new();
    let mut open: Option<f64> = None;
    for e in events {
        if e.kind != "world" { continue; }
        match e.detail.as_deref() {
            Some("Enter") => { if open.is_none() { open = Some(e.epoch); } }
            Some("Exit") => {
                if let Some(st) = open.take() { segs.push((st, Some(e.epoch))); }
            }
            _ => {}
        }
    }
    if let Some(st) = open { segs.push((st, Some(last_epoch))); }
    if segs.is_empty() {
        return vec![(events.first().map(|e| e.epoch).unwrap_or(0.0), last_epoch)];
    }
    segs.into_iter().map(|(a, b)| (a, b.unwrap_or(last_epoch))).collect()
}

/// Per-world background variation: sigma (1.4826 * MAD) of each metric
/// over frames >= settle away from any moderation event.
pub fn world_background(
    frames: &[Frame], events: &[Event], metrics: &[(String, String)],
    settle: f64, last_epoch: f64,
) -> Vec<(f64, f64, BTreeMap<String, f64>)> {
    let mut mod_times: Vec<f64> = events.iter().filter(|e| e.kind == "moderation").map(|e| e.epoch).collect();
    mod_times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let epochs: Vec<f64> = frames.iter().map(|f| f.epoch).collect();
    world_segments(events, last_epoch).into_iter().map(|(lo, hi)| {
        let mut sigmas: BTreeMap<String, f64> = BTreeMap::new();
        let (fi, fj) = (epochs.partition_point(|&x| x < lo), epochs.partition_point(|&x| x <= hi));
        for (mname, mkey) in metrics {
            let vals: Vec<f64> = frames[fi..fj].iter()
                .filter(|f| {
                    let i = mod_times.partition_point(|&x| x <= f.epoch);
                    (i == 0 || f.epoch - mod_times[i - 1] >= settle)
                        && (i >= mod_times.len() || mod_times[i] - f.epoch >= settle)
                })
                .filter_map(|f| f.get(mkey)).collect();
            if vals.len() >= 20 {
                let m = med(&vals);
                let sigma = 1.4826 * med(&vals.iter().map(|v| (v - m).abs()).collect::<Vec<_>>());
                sigmas.insert(mname.clone(), sigma);
            }
        }
        (lo, hi, sigmas)
    }).collect()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Hitch {
    pub epoch: f64,               // first frame of the hitch
    pub peak_interval_ms: f64,
    pub peak_gpu_ms: f64,
    pub peak_cpu_ms: f64,         // app_render_ms at the peak frame
    pub baseline_ms: f64,         // median interval over preceding 5 s (excluding 0.5 s)
    pub ratio: f64,               // peak_interval / baseline
    #[serde(default)]
    pub cause_kind: Option<String>, // "show" | "joined" | "switch"
    #[serde(default)]
    pub cause_name: Option<String>,
    #[serde(default)]
    pub cause_avatar: Option<String>,
    #[serde(default)]
    pub seconds_after: Option<f64>, // hitch epoch - cause epoch
    #[serde(default)]
    pub tier: u8, // 1 = 0.5-3 s (instantiation/Awake), 2 = 3-10 s GPU/CPU-backed first-render
}

/// Experimental: frametime hitches from existing frame data only.
/// A hitch is a frame with interval >= 33 ms and >= 4x the local
/// baseline (median interval over the preceding 5 s, excluding the
/// last 0.5 s). Consecutive hitch frames within 0.5 s merge into one.
/// Attribution: the nearest preceding load event (show / join /
/// switch) 0.5-3 s before the hitch. A tight window is preferred
/// over more data: texture decompression and shader compile land
/// shortly after the event, and a wider window mostly adds noise.
pub fn detect_hitches(frames: &[Frame], events: &[Event]) -> Vec<Hitch> {
    if frames.is_empty() { return vec![]; }
    let epochs: Vec<f64> = frames.iter().map(|f| f.epoch).collect();
    // Baseline on a 1 s grid: median interval in [t-5, t-0.5].
    let mut grid: Vec<(f64, f64)> = Vec::new();
    let mut t = epochs.first().copied().unwrap_or(0.0);
    while t <= epochs.last().copied().unwrap_or(0.0) {
        let (i, j) = (epochs.partition_point(|&x| x < t - 5.0), epochs.partition_point(|&x| x <= t - 0.5));
        if j > i {
            // Most GetFrameTimings slots have near-zero intervals; the
            // frame cadence lives in the >= 1 ms ones.
            let vals: Vec<f64> = frames[i..j].iter().filter_map(|f| f.interval_ms).filter(|&v| v >= 1.0).collect();
            if vals.len() >= 25 { grid.push((t, med(&vals))); }
        }
        t += 1.0;
    }
    // The running user joins on every world enter; other players
    // re-join only sometimes. Identify them from the join batches:
    // the name present in (nearly) every Enter's batch is the local
    // player, whose own joins are not an avatar load on anyone else.
    let self_name: Option<String> = {
        let enters: Vec<&Event> = events.iter().filter(|e| e.kind == "world" && e.detail.as_deref() == Some("Enter")).collect();
        if enters.len() >= 2 {
            let mut counts: HashMap<String, usize> = HashMap::new();
            for en in &enters {
                let mut seen = std::collections::HashSet::new();
                for e in events.iter().filter(|e| e.kind == "joined" && e.epoch >= en.epoch && e.epoch <= en.epoch + 10.0) {
                    if let Some(n) = &e.name { if seen.insert(n.clone()) { *counts.entry(n.clone()).or_default() += 1; } }
                }
            }
            counts.into_iter().max_by_key(|(_, c)| *c)
                .filter(|(_, c)| *c as f64 >= 0.9 * enters.len() as f64)
                .map(|(n, _)| n)
        } else {
            // Slice feeds may contain < 2 world enters: fall back to the
            // most frequent joined name in this slice.
            let mut counts: HashMap<String, usize> = HashMap::new();
            for e in events.iter().filter(|e| e.kind == "joined") {
                if let Some(n) = &e.name { *counts.entry(n.clone()).or_default() += 1; }
            }
            counts.into_iter().max_by_key(|(_, c)| *c).filter(|(_, c)| *c >= 2).map(|(n, _)| n)
        }
    };
    // The running user's own loads (join / switch / show) are their
    // own avatar, not another player's load.
    let mut loads: Vec<&Event> = events.iter().filter(|e| match e.kind.as_str() {
        "switch" | "joined" => self_name.as_deref() != Some(e.name.as_deref().unwrap_or("")),
        "moderation" => e.state.as_deref() == Some("show")
            && self_name.as_deref() != Some(e.name.as_deref().unwrap_or("")),
        _ => false,
    }).collect();
    loads.sort_by(|a, b| a.epoch.partial_cmp(&b.epoch).unwrap());
    let mut out: Vec<Hitch> = Vec::new();
    let mut i = 0;
    while i < frames.len() {
        let Some(iv) = frames[i].interval_ms else { i += 1; continue; };
        let gi = grid.partition_point(|(gt, _)| *gt <= frames[i].epoch);
        let Some((_, baseline)) = gi.checked_sub(1).and_then(|k| grid.get(k)) else { i += 1; continue; };
        // > 1 s is a pause (SteamVR idle / log gap), not a hitch.
        if *baseline <= 0.0 || iv < 33.0 || iv > 1000.0 || iv < 4.0 * *baseline { i += 1; continue; }
        // Merge consecutive hitch frames within 0.5 s into one hitch.
        let mut peak = frames[i].clone();
        let mut j = i;
        while j + 1 < frames.len() && frames[j + 1].epoch - frames[i].epoch <= 0.5 {
            j += 1;
            if let Some(iv2) = frames[j].interval_ms {
                if iv2 > peak.interval_ms.unwrap_or(0.0) { peak = frames[j].clone(); }
            }
        }
        // Tight attribution: 0.5-3 s after the load event. The lower
        // bound keeps the event's own frame from claiming the hitch;
        // the upper bound keeps unrelated later loads from stealing it.
        // Two-tier attribution (Unity load pipeline: bundle deserialise
        // is async, then a main-thread instantiation tail, then first
        // render where the driver creates shader variants / textures
        // become VRAM resident). Tier 1 (0.5-3 s): instantiation. Tier
        // 2 (3-10 s): first-render costs, only when the peak frame
        // actually shows GPU/CPU work (not just a frame gap).
        let cause = loads.iter().rev().find(|e| {
            let dt = frames[i].epoch - e.epoch;
            if (0.5..=3.0).contains(&dt) {
                // Isolated cause: no other load in the 3 s before it,
                // otherwise several loads compete for the same hitch.
                !loads.iter().any(|o| o.epoch < e.epoch && o.epoch >= e.epoch - 3.0)
            } else if (3.0..=10.0).contains(&dt) {
                peak.app_gpu_ms.unwrap_or(0.0) >= 10.0 || peak.app_render_ms.unwrap_or(0.0) >= 10.0
            } else { false }
        });
        let tier: u8 = match cause.map(|e| frames[i].epoch - e.epoch) {
            Some(dt) if dt <= 3.0 => 1,
            Some(_) => 2,
            None => 0,
        };
        out.push(Hitch {
            epoch: frames[i].epoch,
            peak_interval_ms: peak.interval_ms.unwrap_or(0.0),
            peak_gpu_ms: peak.app_gpu_ms.unwrap_or(0.0),
            peak_cpu_ms: peak.app_render_ms.unwrap_or(0.0),
            baseline_ms: *baseline, ratio: peak.interval_ms.unwrap_or(0.0) / *baseline,
            cause_kind: cause.map(|e| match e.kind.as_str() { "moderation" => "show".into(), _ => e.kind.clone() }),
            cause_name: cause.and_then(|e| e.name.clone()),
            cause_avatar: cause.and_then(|e| e.avatar.clone()),
            seconds_after: cause.map(|e| frames[i].epoch - e.epoch),
            tier,
        });
        i = j + 1;
    }
    out
}

pub fn run_analysis(mut frames: Vec<Frame>, mut events: Vec<Event>, opts: &Opts) -> Rep {
    let metrics: Vec<(String, String)> = opts.metrics.iter()
        .map(|m| (m.clone(), metric_key(m).to_string())).collect();
    if opts.event_lag != 0.0 {
        for e in &mut events { e.epoch -= opts.event_lag; }
    }
    events.sort_by(|a, b| a.epoch.partial_cmp(&b.epoch).unwrap());
    // resolve users
    let (mut events, namemap) = parse::resolve_event_users(&mut events);
    // Old sessions were parsed before the OnPlayerLeftRoom fix and may
    // contain a phantom "Room" player with no usr_ id; drop it here so
    // pooled results never show it again.
    events.retain(|e| !(e.name.as_deref() == Some("Room") && e.user_id.is_none()
        && (e.kind == "joined" || e.kind == "left")));
    // gap filter
    let mut n_gap = 0usize;
    let mut n_gapf = 0usize;
    if opts.gap_min > 0.0 {
        for f in &mut frames {
            let iv = f.interval_ms;
            if iv.is_some() && iv.unwrap() < opts.gap_min {
                n_gapf += 1;
                for (_m, key) in &metrics { f.set(key, None); }
                continue;
            }
            for (_m, key) in &metrics {
                if let Some(v) = f.get(key) {
                    let drop = if key == "app_render_ms" { v <= 0.0 } else { v < opts.gap_min };
                    if drop { f.set(key, None); n_gap += 1; }
                }
            }
        }
    }
    // Events logged before the first frame (log backfill) have no
    // frames to measure against; drop them so they cannot create
    // intervals/windows with zero usable frames.
    if let Some(first) = frames.iter().map(|f| f.epoch).reduce(f64::min) {
        events.retain(|e| e.epoch >= first);
    }
    let mut frame_epochs: Vec<f64> = frames.iter().map(|f| f.epoch).collect();
    frame_epochs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let last_frame_epoch = frame_epochs.last().copied().unwrap_or(0.0);
    let intervals = build_intervals(&events);
    let mut counts: HashMap<String, usize> = HashMap::new();
    for e in &events {
        if e.kind == "moderation" { *counts.entry(ukey(e)).or_default() += 1; }
    }
    let mut user_set: HashSet<String> = counts.iter().filter(|(_, &n)| n >= 2).map(|(u, _)| u.clone()).collect();
    // Users who only ever leave/join/switch (no moderation toggles)
    // still give a pre/post-boundary delta sample.
    for e in &events {
        if e.kind == "left" || e.kind == "joined" || e.kind == "switch" {
            user_set.insert(ukey(e));
        }
    }
    let mut users: Vec<String> = user_set.into_iter().collect();
    users.sort();
    let mut all_event_times: HashMap<String, Vec<f64>> = HashMap::new();
    for e in &events {
        if e.kind == "moderation" { all_event_times.entry(ukey(e)).or_default().push(e.epoch); }
    }
    let mut sorted_all: Vec<f64> = all_event_times.values().flat_map(|v| v.iter().copied()).collect();
    sorted_all.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mut jl_times: Vec<f64> = events.iter().filter(|e| e.kind == "joined" || e.kind == "left").map(|e| e.epoch).collect();
    let mut world_times: Vec<f64> = events.iter().filter(|e| e.kind == "world").map(|e| e.epoch).collect();
    let mut camera_times: Vec<f64> = events.iter().filter(|e| e.kind == "camera").map(|e| e.epoch).collect();
    jl_times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    world_times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    camera_times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mut switch_by_user: HashMap<String, Vec<(f64, String)>> = HashMap::new();
    for e in &events {
        if e.kind == "switch" {
            if let Some(a) = &e.avatar {
                switch_by_user.entry(ukey(e)).or_default().push((e.epoch, a.clone()));
            }
        }
    }
    for v in switch_by_user.values_mut() { v.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap()); }

    let mut results: Vec<(String, Vec<Pair>)> = Vec::new();
    for u in &users {
        let ivs = intervals.get(u).cloned().unwrap_or_default();
        let own: HashSet<u64> = all_event_times.get(u).map(|ts| ts.iter().map(|t| t.to_bits()).collect()).unwrap_or_default();
        let other_times: Vec<f64> = sorted_all.iter().copied().filter(|t| !own.contains(&t.to_bits())).collect();
        let mut pairs = bench_pairs(&frames, &frame_epochs, &ivs, opts, &sorted_all,
                                &other_times, &jl_times, &world_times, &camera_times,
                                switch_by_user.get(u).map(|v| v.as_slice()).unwrap_or(&[]),
                                &metrics, last_frame_epoch);
        let leave_epochs: Vec<f64> = events.iter().filter(|e| e.kind == "left" && &ukey(e) == u)
            .map(|e| e.epoch).collect();
        if !leave_epochs.is_empty() {
            pairs.extend(bench_leave_pairs(&frames, &frame_epochs, &ivs, &leave_epochs, opts,
                &sorted_all, &sorted_all, &jl_times, &world_times, &camera_times,
                switch_by_user.get(u).map(|v| v.as_slice()).unwrap_or(&[]),
                &metrics, last_frame_epoch));
        }
        let join_epochs: Vec<f64> = events.iter().filter(|e| e.kind == "joined" && &ukey(e) == u)
            .map(|e| e.epoch).collect();
        if !join_epochs.is_empty() {
            pairs.extend(bench_join_pairs(&frames, &frame_epochs, &ivs, &join_epochs, opts,
                &sorted_all, &sorted_all, &jl_times, &world_times, &camera_times,
                switch_by_user.get(u).map(|v| v.as_slice()).unwrap_or(&[]),
                &metrics));
        }
        if let Some(sw) = switch_by_user.get(u) {
            if sw.len() >= 2 {
                pairs.extend(bench_switch_pairs(&frames, &frame_epochs, &ivs, opts,
                    &sorted_all, &sorted_all, &jl_times, &world_times, &camera_times,
                    sw, &metrics));
            }
        }
        results.push((u.clone(), pairs));
    }
    let world_bg = world_background(&frames, &events, &metrics, opts.settle, last_frame_epoch);
    let rows = aggregate_avatars_world(&results, &metrics, opts.max_win, &namemap, last_frame_epoch, &world_bg);

    // steady state
    let mut steady = Vec::new();
    for u in &users {
        let ivs = intervals.get(u).cloned().unwrap_or_default();
        let mut by_state: HashMap<String, Vec<&Frame>> = HashMap::new();
        let ev_times: Vec<f64> = all_event_times.get(u).cloned().unwrap_or_default();
        for f in &frames {
            let idx = ev_times.partition_point(|&x| x <= f.epoch);
            if idx > 0 && (f.epoch - ev_times[idx - 1]) < opts.settle { continue; }
            let state = state_at(&ivs, f.epoch);
            by_state.entry(state).or_default().push(f);
        }
        for state in ["show", "hide", "removed", "unmod"] {
            if let Some(fl) = by_state.get(state) {
                if fl.is_empty() { continue; }
                let mut row = SteadyRow { user: u.clone(), state: state.into(), frames: fl.len(), medians: Default::default() };
                for (m, key) in &metrics {
                    let vals: Vec<f64> = fl.iter().filter_map(|f| f.get(key)).collect();
                    row.medians.insert(m.clone(), if vals.is_empty() { None } else { Some(med(&vals)) });
                }
                steady.push(row);
            }
        }
    }
    let hitches = detect_hitches(&frames, &events);
    Rep {
        frames, frame_epochs, events, namemap, users, results, rows, steady,
        hitches,
        metrics,
        stats: serde_json::json!({"n_gap": n_gap, "n_gapf": n_gapf}),
    }
}

fn state_at(ivs: &[(f64, Option<f64>, Option<String>)], t: f64) -> String {
    for (s, e, st) in ivs {
        if t >= *s && e.map_or(true, |end| t < end) {
            return st.clone().unwrap_or_else(|| "unmod".into());
        }
    }
    "unmod".into()
}

pub struct IncrementalAnalyzer {
    pub metrics: Vec<String>,
    pub watermarks: HashMap<String, f64>,
    pub user_wm: HashMap<String, f64>,
    pub pool: HashMap<String, (String, Pair)>,
    slice_rep: Option<Rep>,
    pub rep: Option<Rep>,
    pub name_map: HashMap<String, String>,
    pub hitches: HashMap<u64, Hitch>,
    pub needs_full: bool,
    pool_version: u64,
    built_version: u64,
}

fn pool_key(sess: &str, user: &str, hide: f64, show: f64) -> String {
    format!("{}|{}|{}|{}", sess, user, hide.to_bits(), show.to_bits())
}
impl IncrementalAnalyzer {
    pub fn new(metrics: Vec<String>) -> Self {
        IncrementalAnalyzer { metrics, watermarks: Default::default(),
            user_wm: Default::default(), pool: Default::default(),
            slice_rep: None, rep: None, needs_full: false, name_map: Default::default(), hitches: Default::default(), pool_version: 0, built_version: u64::MAX }
    }
    pub fn watermark(&self) -> Option<f64> {
        self.watermarks.values().cloned().fold(None, |a, b| Some(a.map_or(b, |x| x.max(b))))
    }
    pub fn reset(&mut self) {
        self.watermarks.clear(); self.user_wm.clear(); self.name_map.clear();
        self.pool.clear(); self.hitches.clear(); self.slice_rep = None; self.rep = None; self.built_version = u64::MAX;
    }
    pub fn feed(&mut self, frames: &[Frame], events: &[Event],
                session_dir: Option<&std::path::Path>) -> Option<&Rep> {
        if frames.is_empty() { return self.rep.as_ref(); }
        let wkey = session_dir.map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
        let last_epoch = frames.last().unwrap().epoch;
        let prev_wm = self.watermarks.get(&wkey).copied();
        if let Some(w) = prev_wm { if last_epoch <= w { return self.rep.as_ref(); } }
        let lead = prev_wm.map(|w| w - 30.0);
        let slice_frames: Vec<Frame> = frames.iter()
            .filter(|f| lead.map_or(true, |l| f.epoch >= l)).cloned().collect();
        let slice_events: Vec<Event> = events.iter()
            .filter(|e| lead.map_or(true, |l| e.epoch >= l - 5.0)).cloned().collect();
        // Resolve names from the FULL event list first (join events may
        // predate the lead), so new_users keys match rep.results keys.
        let mut full_map: HashMap<String, String> = HashMap::new();
        for e in events {
            if (e.kind == "joined" || e.kind == "left") {
                if let (Some(n), Some(u)) = (&e.name, &e.user_id) {
                    full_map.entry(n.clone()).or_insert_with(|| crate::parse::clean_uid(u));
                }
            }
        }
        let mut slice_events = slice_events;
        for e in &mut slice_events {
            if e.user_id.is_none() {
                if let Some(n) = &e.name {
                    if let Some(u) = full_map.get(n) { e.user_id = Some(u.clone()); }
                }
            }
        }
        let mut new_users: HashMap<String, f64> = HashMap::new();
        for e in &slice_events {
            if e.kind == "moderation" || e.kind == "left" || e.kind == "joined" || e.kind == "switch" {
                let u = ukey(e);
                // Re-analyze if unseen, or if the last event is still inside
                // its settle+window (pair may not have been complete at
                // the previous tick, when the watermark already passed it).
                if e.epoch > self.user_wm.get(&u).copied().unwrap_or(0.0)
                    || e.epoch >= last_epoch - 12.0 {
                    let ent = new_users.entry(u).or_insert(0.0);
                    *ent = (*ent).max(e.epoch);
                }
            }
        }
        if new_users.is_empty() {
            self.watermarks.insert(wkey, last_epoch);
            return self.rep.as_ref();
        }
        for (k, v) in &full_map { self.name_map.entry(k.clone()).or_insert_with(|| v.clone()); }
        let mut opts = Opts::default();
        opts.metrics = self.metrics.clone();
        let rep = run_analysis(slice_frames, slice_events, &opts);
        for (k, v) in &rep.namemap { self.name_map.entry(k.clone()).or_insert_with(|| v.clone()); }
        let mut added: Vec<Pair> = Vec::new();
        for (user, pairs) in &rep.results {
            if !new_users.contains_key(user) { continue; }
            for pc in pairs {
                let key = pool_key(&wkey, user, pc.hide.0, pc.show.0);
                // Replace a placeholder skip with the completed pair.
                if !self.pool.contains_key(&key)
                    || (self.pool[&key].1.skip.is_some() && pc.skip.is_none()) {
                    self.pool.insert(key, (user.clone(), pc.clone()));
                    self.pool_version += 1;
                    added.push(pc.clone());
                }
            }
        }
        for h in &rep.hitches { self.hitches.insert((h.epoch * 1000.0).round() as u64, h.clone()); }
        self.slice_rep = Some(rep);
        self.watermarks.insert(wkey, last_epoch);
        // Only mark events as seen once their settle+window has elapsed;
        // newer ones stay "pending" so the next feed re-checks them even
        // if the pair was still incomplete this time.
        let cutoff = last_epoch - 12.0;
        for (u, epoch) in new_users {
            if epoch <= cutoff {
                let ent = self.user_wm.entry(u).or_insert(0.0);
                *ent = (*ent).max(epoch);
            }
        }
        if prev_wm.is_some() && added.iter().any(|pc| {
            pc.hide.0 < prev_wm.unwrap() && pc.show.1.unwrap_or(last_epoch) > prev_wm.unwrap()
        }) {
            self.needs_full = true;
        }
        self.rebuild_rows();
        self.rep.as_ref()
    }
    pub fn full_rebuild_all(&mut self, sessions_data: &[(Vec<Frame>, Vec<Event>, Option<std::path::PathBuf>)]) -> Option<&Rep> {
        self.pool.clear(); self.user_wm.clear(); self.needs_full = false;
        for (frames, events, session_dir) in sessions_data {
            if frames.is_empty() { continue; }
            let wkey = session_dir.as_ref().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
            let mut opts = Opts::default();
            opts.metrics = self.metrics.clone();
            let rep = run_analysis(frames.clone(), events.clone(), &opts);
            for (user, pairs) in &rep.results {
                for pc in pairs {
                    self.pool.insert(pool_key(&wkey, user, pc.hide.0, pc.show.0),
                                     (user.clone(), pc.clone()));
                }
                for e in events {
                    if e.kind == "moderation" && ukey(e) == *user {
                        let ent = self.user_wm.entry(user.clone()).or_insert(0.0);
                        *ent = (*ent).max(e.epoch);
                    }
                }
            }
            self.watermarks.insert(wkey, frames.last().unwrap().epoch);
            self.slice_rep = Some(rep);
        }
        self.rebuild_rows();
        self.rep.as_ref()
    }
    fn rebuild_rows(&mut self) {
        if self.built_version == self.pool_version && self.rep.is_some() { return; }
        self.built_version = self.pool_version;
        let last_epoch = self.watermark().unwrap_or(0.0);
        let mut grouped: HashMap<String, Vec<Pair>> = HashMap::new();
        for (_k, (user, pc)) in self.pool.iter() {
            if pc.skip.is_none() && !self.metrics.iter().all(|m| pc.stats.contains_key(m)) {
                continue;
            }
            grouped.entry(user.clone()).or_default().push(pc.clone());
        }
        let results: Vec<(String, Vec<Pair>)> = grouped.into_iter().collect();
        let namemap = self.name_map.clone();
        let metrics: Vec<(String, String)> = self.metrics.iter()
            .map(|m| (m.clone(), metric_key(m).to_string())).collect();
        let rows = aggregate_avatars(&results, &metrics, 10.0, &namemap, last_epoch);
        self.rep = Some(Rep {
            frames: vec![], frame_epochs: vec![],
            events: self.slice_rep.as_ref().map(|r| r.events.clone()).unwrap_or_default(),
            namemap, users: results.iter().map(|(u, _)| u.clone()).collect(),
            results, rows,
            steady: self.slice_rep.as_ref().map(|r| r.steady.clone()).unwrap_or_default(),
            hitches: { let mut v: Vec<Hitch> = self.hitches.values().cloned().collect(); v.sort_by(|a, b| a.epoch.partial_cmp(&b.epoch).unwrap()); v },
            metrics, stats: serde_json::json!({}),
        });
    }
    pub fn save(&self, path: &std::path::Path) {
        let data = serde_json::json!({
            "version": 10,
            "name_map": self.name_map,
            "watermarks": self.watermarks,
            "user_watermarks": self.user_wm,
            "metrics": self.metrics,
            "hitches": self.hitches.values().collect::<Vec<_>>(),
            "pool": self.pool.iter().map(|(k, (user, pc))| {
                serde_json::json!({
                    "session_dir": k.split('|').next().unwrap_or(""), "user": user,
                    "direction": pc.direction, "hide": [pc.hide.0, pc.hide.1],
                    "show": [pc.show.0, pc.show.1], "stats": pc.stats,
                    "weight": pc.weight, "n_hide": pc.n_hide, "n_show": pc.n_show, "partial": pc.partial,
                    "skip": pc.skip, "worn_avatar": pc.worn_avatar,
                })
            }).collect::<Vec<_>>(),
        });
        let _ = std::fs::write(path, serde_json::to_string(&data).unwrap_or_default());
    }
    pub fn load(&mut self, path: &std::path::Path) -> bool {
        let Ok(text) = std::fs::read_to_string(path) else { return false };
        let Ok(data) = serde_json::from_str::<serde_json::Value>(&text) else { return false };
        if data.get("version").and_then(|v| v.as_u64()) != Some(10) { return false; } // v5: self-user join filter
        if let Some(w) = data.get("watermarks").and_then(|v| v.as_object()) {
            self.watermarks = w.iter().filter_map(|(k, v)| v.as_f64().map(|x| (k.clone(), x))).collect();
        }
        if let Some(w) = data.get("user_watermarks").and_then(|v| v.as_object()) {
            self.user_wm = w.iter().filter_map(|(k, v)| v.as_f64().map(|x| (k.clone(), x))).collect();
        }
        if let Some(m) = data.get("metrics").and_then(|v| v.as_array()) {
            self.metrics = m.iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
        }
        if let Some(w) = data.get("name_map").and_then(|v| v.as_object()) {
            self.name_map = w.iter().filter_map(|(k, v)| v.as_str().map(|x| (k.clone(), x.to_string()))).collect();
        }
        self.pool.clear();
        if let Some(arr) = data["pool"].as_array() {
            for item in arr {
                let hide: (f64, Option<f64>) = (item["hide"][0].as_f64().unwrap_or(0.0),
                    item["hide"][1].as_f64());
                let show: (f64, Option<f64>) = (item["show"][0].as_f64().unwrap_or(0.0),
                    item["show"][1].as_f64());
                let mut stats: BTreeMap<String, (f64, f64, f64)> = BTreeMap::new();
                if let Some(obj) = item["stats"].as_object() {
                    for (k, v) in obj {
                        if let Some(a) = v.as_array() {
                            if a.len() >= 3 {
                                stats.insert(k.clone(), (a[0].as_f64().unwrap_or(0.0),
                                                         a[1].as_f64().unwrap_or(0.0),
                                                         a[2].as_f64().unwrap_or(0.0)));
                            }
                        }
                    }
                }
                let pc = Pair {
                    direction: item["direction"].as_str().unwrap_or("").into(),
                    hide, show, skip: item["skip"].as_str().map(str::to_string),
                    worn_avatar: item["worn_avatar"].as_str().map(str::to_string),
                    n_hide: item["n_hide"].as_u64().unwrap_or(0) as usize,
                    n_show: item["n_show"].as_u64().unwrap_or(0) as usize,
                    weight: item["weight"].as_f64().unwrap_or(1.0), stats, partial: item["partial"].as_bool().unwrap_or(false),
                };
                let user = item["user"].as_str().unwrap_or("").to_string();
                let key = pool_key(item["session_dir"].as_str().unwrap_or(""), &user, hide.0, show.0);
                self.pool.insert(key, (user, pc));
            }
        }
        if let Some(arr) = data["hitches"].as_array() {
            for h in arr.iter().filter_map(|v| serde_json::from_value::<Hitch>(v.clone()).ok()) {
                self.hitches.insert((h.epoch * 1000.0).round() as u64, h);
            }
        }
        self.rebuild_rows();
        !self.pool.is_empty()
    }
}

pub fn load_session_frames(session_dir: &std::path::Path) -> Vec<Frame> {
    let (frames, _) = load_session_frames_from(&session_dir.join("frames.csv"), 0);
    frames
}

/// Parse only bytes appended since `offset`. Returns the new offset
/// after the last *complete* line, so a half-written line is retried
/// next pass. The header (first line) is skipped when offset == 0.
pub fn load_session_frames_from(path: &std::path::Path, offset: u64) -> (Vec<Frame>, u64) {
    let mut out = Vec::new();
    let Ok(mut file) = std::fs::File::open(path) else { return (out, offset) };
    let len = file.metadata().map(|m| m.len()).unwrap_or(offset);
    if offset > len { return (out, 0); }
    use std::io::{Read, Seek, SeekFrom};
    if file.seek(SeekFrom::Start(offset)).is_err() { return (out, offset); }
    let mut buf = Vec::new();
    if file.read_to_end(&mut buf).is_err() { return (out, offset); }
    let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') else { return (out, offset) };
    let complete = &buf[..=last_nl];
    let text = String::from_utf8_lossy(complete);
    for (i, line) in text.lines().enumerate() {
        if offset == 0 && i == 0 { continue; } // header
        if line.trim().is_empty() { continue; }
        let cells: Vec<&str> = line.split(',').collect();
        let get = |idx: usize| -> Option<f64> { cells.get(idx).and_then(|s| s.parse().ok()) };
        if let Some(epoch) = get(2) {
            out.push(Frame {
                epoch, frame_ms: get(3), interval_ms: get(4),
                app_gpu_ms: get(5), app_render_ms: get(6),
                app_span_ms: get(7), total_gpu_ms: get(8),
                comp_gpu_ms: get(9), comp_cpu_ms: get(10), ..Default::default()
            });
        }
    }
    (out, offset + (last_nl + 1) as u64)
}

pub fn cmd_analyze(cli: Cli) -> i32 {
    let (session, metrics, out_dir, detail) = match &cli.cmd {
        Some(Cmd::Analyze { session, metrics, out_dir, detail, .. }) =>
            (session.clone(), metrics.clone(), out_dir.clone(), *detail),
        _ => return 2,
    };
    let metrics: Vec<String> = metrics.split(',').filter(|s| !s.is_empty()).map(|s| s.trim().into()).collect();
    let (frames, events, out) = if let Some(sdir) = session {
        (load_session_frames(&sdir), parse::load_own_events(&sdir),
         out_dir.unwrap_or(sdir))
    } else {
        eprintln!("analyze needs --session");
        return 2;
    };
    if frames.is_empty() || events.is_empty() {
        eprintln!("no frames/events loaded");
        return 2;
    }
    let mut opts = Opts::default();
    opts.metrics = metrics;
    if let Some(Cmd::Analyze { settle, fixed_window, window, gap_min, trim_k, contam_margin, world_margin, spike, max_win, event_lag, .. }) = &cli.cmd {
        opts.settle = *settle; opts.fixed_window = *fixed_window; opts.window = *window;
        opts.gap_min = *gap_min; opts.trim_k = *trim_k; opts.contam_margin = *contam_margin;
        opts.world_margin = *world_margin; opts.spike = *spike; opts.max_win = *max_win;
        opts.event_lag = *event_lag;
    }
    let rep = run_analysis(frames, events, &opts);
    print_report(&rep, &opts, detail);
    write_reports(&rep, &out);
    println!("\nwrote {}/report.csv and {}/pairs.csv", out.display(), out.display());
    0
}

fn print_report(rep: &Rep, opts: &Opts, detail: bool) {
    println!("{}", "=".repeat(92));
    println!("VRC IMPACT — avatar show/hide frametime impact (delta = shown - hidden)");
    println!("  frames: {}", rep.frames.len());
    println!("  events: {}  users_toggled={}", rep.events.len(), rep.users.len());
    println!("  metrics: {}", rep.metrics.iter().map(|(m, k)| format!("{m}({k})")).collect::<Vec<_>>().join(", "));
    println!("  settle={}s  fixed +/-{}s windows  gap_min={}ms", opts.settle, opts.fixed_window, opts.gap_min);
    println!("{}", "=".repeat(92));
    println!("\nAVATAR IMPACT  (median of per-pair deltas)");
    for r in &rep.rows {
        let cells = rep.metrics.iter().map(|(m, _)| format!("{:+8.2}", r.delta(m))).collect::<Vec<_>>().join(" ");
        println!("{:<26} {} {:>5} {:>4} {:>4} {:>5.2} {:>6} {:>5}  {}",
                 r.avatar.chars().take(26).collect::<String>(), cells,
                 r.n_pairs, r.n_h2s, r.n_s2h, r.sign_agreement, r.tier,
                 if r.drift_confounded { "True" } else { "False" }, r.worn_by);
    }
    let _ = detail;
}

fn write_reports(rep: &Rep, out_dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(out_dir);
    let mut fields: Vec<String> = vec!["avatar".into(), "avatar_name".into(), "worn_by".into(),
        "user_ids".into(), "n_pairs".into(), "n_h2s".into(), "n_s2h".into()];
    for (m, _) in &rep.metrics {
        fields.extend([format!("delta_{m}_ms"), format!("delta_{m}_ms_weighted"),
                       format!("agree_{m}"), format!("h2s_{m}"), format!("s2h_{m}"),
                       format!("err_{m}"), format!("iqr_{m}")]);
    }
    fields.extend(["sign_agreement".into(), "confidence".into(), "tier".into(), "drift_confounded".into()]);
    let mut wtr = csv::WriterBuilder::new().from_writer(Vec::new());
    wtr.write_record(&fields).unwrap();
    for r in &rep.rows {
        let mut rec: Vec<String> = vec![r.avatar.clone(), r.avatar_name.clone(), r.worn_by.clone(),
                                        r.user_ids.clone(), r.n_pairs.to_string(),
                                        r.n_h2s.to_string(), r.n_s2h.to_string()];
        for (m, _) in &rep.metrics {
            rec.push(r.delta(m).to_string());
            rec.push(r.weighted.get(m).copied().unwrap_or(0.0).to_string());
            rec.push(r.agree.get(m).copied().unwrap_or(0.0).to_string());
            rec.push(r.h2s.get(m).and_then(|v| *v).map(|v| v.to_string()).unwrap_or_default());
            rec.push(r.s2h.get(m).and_then(|v| *v).map(|v| v.to_string()).unwrap_or_default());
            rec.push(r.err.get(m).copied().unwrap_or(0.0).to_string());
            rec.push(r.iqr.get(m).copied().unwrap_or(0.0).to_string());
        }
        rec.push(r.sign_agreement.to_string());
        rec.push(r.confidence.to_string());
        rec.push(r.tier.clone());
        rec.push(r.drift_confounded.to_string());
        wtr.write_record(&rec).unwrap();
    }
    let _ = std::fs::write(out_dir.join("report.csv"), String::from_utf8_lossy(&wtr.into_inner().unwrap_or_default()).into_owned());
}
