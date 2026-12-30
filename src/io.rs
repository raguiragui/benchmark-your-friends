use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::steamvr::app_dir;

pub fn default_sessions_dir() -> PathBuf { app_dir().join("sessions") }

pub fn load_config(path: Option<&Path>) -> HashMap<String, serde_json::Value> {
    let mut cfg: HashMap<String, serde_json::Value> = HashMap::new();
    cfg.insert("out_dir".into(), serde_json::json!(null));
    cfg.insert("log_dir".into(), serde_json::json!(null));
    cfg.insert("poll_s".into(), serde_json::json!(0.03));
    cfg.insert("openvr_dll".into(), serde_json::json!(null));
    cfg.insert("openvr".into(), serde_json::json!(true));
    cfg.insert("metrics".into(), serde_json::json!("frame,gpu,cpu"));
    cfg.insert("last_session".into(), serde_json::json!(null));
    cfg.insert("start_with_windows".into(), serde_json::json!(false));
    cfg.insert("start_with_steamvr".into(), serde_json::json!(false));
    cfg.insert("language".into(), serde_json::json!("en"));
    cfg.insert("overlay_port".into(), serde_json::json!(8117));
    cfg.insert("overlay_enabled".into(), serde_json::json!(false));
    let p = path.map(PathBuf::from).unwrap_or_else(|| app_dir().join("config.json"));
    if let Ok(text) = std::fs::read_to_string(&p) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
            if let Some(obj) = v.as_object() {
                for (k, val) in obj {
                    if cfg.contains_key(k) { cfg.insert(k.clone(), val.clone()); }
                }
            }
        }
    }
    cfg
}

pub fn save_config(cfg: &HashMap<String, serde_json::Value>, path: Option<&Path>) {
    let p = path.map(PathBuf::from).unwrap_or_else(|| app_dir().join("config.json"));
    if let Ok(text) = serde_json::to_string_pretty(cfg) {
        let _ = std::fs::write(p, text);
    }
}

pub fn cfg_str(cfg: &HashMap<String, serde_json::Value>, key: &str) -> Option<String> {
    cfg.get(key).and_then(|v| v.as_str().map(str::to_string))
}

pub fn session_dirs(base: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(base) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && p.join("frames.csv").exists() { dirs.push(p); }
        }
    }
    dirs.sort_by_key(|d| std::fs::metadata(d).and_then(|m| m.modified()).ok());
    dirs.reverse();
    dirs
}
