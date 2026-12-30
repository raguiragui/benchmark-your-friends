use std::path::PathBuf;

use crate::{Cli, Cmd};
use crate::openvr::steam_install_path;

pub const APP_KEY: &str = "benchmark_your_friends";
pub const OVERLAY_KEY: &str = "benchmark_your_friends_overlay";
pub const OVERLAY_PORT: u16 = 8117;

pub fn app_dir() -> PathBuf {
    std::env::current_exe().ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn find_steam_dir() -> Option<PathBuf> {
    steam_install_path().or_else(|| {
        for cand in [r"C:\Program Files (x86)\Steam", r"C:\Program Files\Steam"] {
            let p = PathBuf::from(cand);
            if p.is_dir() { return Some(p); }
        }
        None
    })
}

pub fn vrmanifest_data(port: u16) -> serde_json::Value {
    vrmanifest_data_at(port, &app_dir(), true)
}

pub fn vrmanifest_data_at(port: u16, install_dir: &std::path::Path, include_overlay: bool) -> serde_json::Value {
    // Point at the install dir, not current_exe: clicking Install in a
    // copy in Downloads used to register a manifest pointing at Downloads.
    let binary = install_dir.join(exe_file_name());
    serde_json::json!({
        "source": "builtin",
        "applications": [
            {
                "app_key": APP_KEY,
                "launch_type": "binary",
                "binary_path_windows": binary.to_string_lossy(),
                "arguments": "run",
                "is_dashboard_overlay": true,
                "strings": {
                    "en_us": {
                        "name": "Benchmark Your Friends",
                        "description": "VRChat avatar show/hide x SteamVR frametime recorder (background)."
                    }
                }
            },
            {
                "app_key": OVERLAY_KEY,
                "launch_type": "url",
                "url": format!("http://127.0.0.1:{port}"),
                "strings": {
                    "en_us": {
                        "name": "Benchmark Your Friends",
                        "description": "Live recording status, worst performers and event feed."
                    }
                },
                "is_dashboard_overlay": true,
                "is_webrender_overlay": true
            }
        ]
    })
}

fn read_json(path: &std::path::Path) -> serde_json::Value {
    std::fs::read_to_string(path).ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::json!({}))
}

pub fn register_steamvr_app(steam_dir: Option<&PathBuf>, autolaunch: bool) -> Result<PathBuf, String> {
    register_steamvr_app_at(steam_dir, autolaunch, &app_dir())
}

pub fn register_steamvr_app_at(steam_dir: Option<&PathBuf>, autolaunch: bool, install_dir: &std::path::Path) -> Result<PathBuf, String> {
    let steam_dir = steam_dir.cloned().or_else(find_steam_dir)
        .ok_or_else(|| "Steam install dir not found".to_string())?;
    let cfg_dir = steam_dir.join("config");
    std::fs::create_dir_all(&cfg_dir).map_err(|e| e.to_string())?;
    let manifest = install_dir.join("benchmark_your_friends.vrmanifest");
    // Only register the localhost overlay tile when the overlay is actually
    // enabled in config, and use the configured port. Otherwise SteamVR
    // loads http://127.0.0.1:<port> (in a desktop browser) at startup
    // even though nothing is listening.
    let cfg = crate::io::load_config(Some(&install_dir.join("config.json")));
    let overlay_enabled = cfg.get("overlay_enabled").and_then(|v| v.as_bool()).unwrap_or(false);
    let port = cfg.get("overlay_port").and_then(|v| v.as_u64()).unwrap_or(OVERLAY_PORT as u64) as u16;
    std::fs::write(&manifest, serde_json::to_string_pretty(&vrmanifest_data_at(port, install_dir, overlay_enabled)).unwrap())
        .map_err(|e| e.to_string())?;
    let appconfig = cfg_dir.join("appconfig.json");
    let mut data = read_json(&appconfig);
    let mut paths: Vec<String> = data["manifest_paths"].as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let mp = manifest.to_string_lossy().into_owned();
    if !paths.contains(&mp) { paths.push(mp); }
    data["manifest_paths"] = serde_json::to_value(paths).unwrap();
    // Keep the original only: overwriting it on every install loses the
    // pre-install state after the second click.
    let bak = cfg_dir.join("benchmark_your_friends_appconfig.bak");
    if !bak.exists() { let _ = std::fs::copy(&appconfig, &bak); }
    std::fs::write(&appconfig, serde_json::to_string_pretty(&data).unwrap()).map_err(|e| e.to_string())?;
    for key in [APP_KEY, OVERLAY_KEY] {
        let cfg_file = cfg_dir.join("vrappconfig").join(format!("{key}.vrappconfig"));
        std::fs::create_dir_all(cfg_file.parent().unwrap()).map_err(|e| e.to_string())?;
        let mut d = read_json(&cfg_file);
        // Only the binary app autostarts; the URL overlay must not, or
        // SteamVR opens it in the desktop browser at startup.
        d["autolaunch"] = serde_json::json!(autolaunch && key == APP_KEY);
        if d.get("last_launch_time").is_none() {
            d["last_launch_time"] = serde_json::json!("0");
        }
        std::fs::write(&cfg_file, serde_json::to_string_pretty(&d).unwrap()).map_err(|e| e.to_string())?;
    }
    Ok(manifest)
}

pub fn unregister_steamvr_app(steam_dir: Option<&PathBuf>) -> bool {
    unregister_steamvr_app_at(steam_dir, &app_dir())
}

pub fn unregister_steamvr_app_at(steam_dir: Option<&PathBuf>, install_dir: &std::path::Path) -> bool {
    let Some(steam_dir) = steam_dir.cloned().or_else(find_steam_dir) else { return false };
    let manifest = install_dir.join("benchmark_your_friends.vrmanifest");
    let appconfig = steam_dir.join("config").join("appconfig.json");
    if appconfig.exists() {
        let mut data = read_json(&appconfig);
        if let Some(arr) = data["manifest_paths"].as_array_mut() {
            let before = arr.len();
            arr.retain(|v| v.as_str() != Some(&manifest.to_string_lossy().into_owned()));
            if arr.len() != before {
                let _ = std::fs::write(&appconfig, serde_json::to_string_pretty(&data).unwrap());
            }
        }
    }
    for key in [APP_KEY, OVERLAY_KEY] {
        let cfg_file = steam_dir.join("config").join("vrappconfig").join(format!("{key}.vrappconfig"));
        if cfg_file.exists() {
            let mut d = read_json(&cfg_file);
            d["autolaunch"] = serde_json::json!(false);
            let _ = std::fs::write(&cfg_file, serde_json::to_string_pretty(&d).unwrap());
        }
    }
    true
}

pub fn steamvr_app_autolaunch(steam_dir: Option<&PathBuf>) -> Option<bool> {
    let steam_dir = steam_dir.cloned().or_else(find_steam_dir)?;
    let cfg_file = steam_dir.join("config").join("vrappconfig").join(format!("{APP_KEY}.vrappconfig"));
    if !cfg_file.exists() { return None; }
    read_json(&cfg_file)["autolaunch"].as_bool()
}

/// The one place the install dir is resolved: an explicit target, else
/// %USERPROFILE%\benchmark-your-friends, else the exe's own dir.
/// Installer and uninstaller both go through this so they target the
/// same files.
pub fn resolve_install_dir(target: Option<&std::path::Path>) -> PathBuf {
    match target {
        Some(t) => t.to_path_buf(),
        None => std::env::var("USERPROFILE")
            .map(|u| PathBuf::from(u).join("benchmark-your-friends"))
            .unwrap_or_else(|_| app_dir()),
    }
}

pub fn uninstall_all(steam_dir: Option<&PathBuf>) -> Vec<String> {
    uninstall_all_ex(steam_dir, &resolve_install_dir(None))
}

pub fn uninstall_all_ex(steam_dir: Option<&PathBuf>, install_dir: &std::path::Path) -> Vec<String> {
    let mut lines = Vec::new();
    // Stop other instances; skip this one (GUI Uninstall may run from it).
    if stop_running_processes(install_dir) { lines.push("stopped background runner".into()); }
    if let Some(sd) = steam_dir.cloned().or_else(find_steam_dir) {
        if unregister_steamvr_app_at(Some(&sd), install_dir) {
            lines.push("SteamVR registration removed (autolaunch off)".into());
        }
        for key in [APP_KEY, OVERLAY_KEY] {
            let cfg_file = sd.join("config").join("vrappconfig").join(format!("{key}.vrappconfig"));
            if cfg_file.exists() {
                let _ = std::fs::remove_file(&cfg_file);
                lines.push(format!("removed {}", cfg_file.file_name().unwrap().to_string_lossy()));
            }
        }
        // Backup register_steamvr_app_at makes before rewriting appconfig.
        let bak = sd.join("config").join("benchmark_your_friends_appconfig.bak");
        if bak.exists() { let _ = std::fs::remove_file(&bak); lines.push("removed benchmark_your_friends_appconfig.bak".into()); }
    }
    let manifest = install_dir.join("benchmark_your_friends.vrmanifest");
    if manifest.exists() {
        let _ = std::fs::remove_file(&manifest);
        lines.push("removed benchmark_your_friends.vrmanifest".into());
    }
    lines.push(format!("kept user data: sessions/ and analysis_cache.json in {}", install_dir.display()));
    // Remove the copied exe (self-delete: it may be the running one).
    let exe = install_dir.join(exe_file_name());
    if exe.exists() {
        schedule_self_delete(&exe);
        lines.push(format!("removed {} (self-delete scheduled)", exe_file_name()));
    }
    lines
}

/// Delete everything the program added to the install dir except the
/// installed exe and its SteamVR manifest: sessions/, analysis cache,
/// config, screenshots, ... Leaves the program itself installed.
pub fn purge_data(install_dir: &std::path::Path) -> Vec<String> {
    let mut lines = Vec::new();
    let keep = [exe_file_name(), "benchmark_your_friends.vrmanifest"];
    let Ok(entries) = std::fs::read_dir(install_dir) else {
        return vec!["no install dir found".into()];
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !keep.contains(&name.as_str()) {
            let path = e.path();
            if path.is_dir() { let _ = std::fs::remove_dir_all(&path); } else { let _ = std::fs::remove_file(&path); }
            lines.push(format!("removed {name}"));
        }
    }
    if lines.is_empty() { lines.push("nothing to purge".into()); }
    lines
}

pub fn exe_file_name() -> &'static str {
    if cfg!(target_os = "windows") { "benchmark-your-friends.exe" } else { "benchmark-your-friends" }
}

fn run_program(program: &str, args: &[&str]) -> Option<bool> {
    let out = std::process::Command::new(program).args(args).output().ok()?;
    Some(out.status.success())
}

fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() }

pub fn stop_running_processes(install_dir: &std::path::Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        struct Entry { inner: [u8; 8], pid: u32, _rest: [u8; 24], exe: [u16; 260] }
        extern "system" {
            fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
            fn Process32FirstW(snap: isize, entry: *mut Entry) -> i32;
            fn Process32NextW(snap: isize, entry: *mut Entry) -> i32;
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
            fn QueryFullProcessImageNameW(h: isize, drive: u32, buf: *mut u16, len: *mut u32) -> i32;
            fn TerminateProcess(h: isize, code: u32) -> i32;
            fn CloseHandle(h: isize) -> i32;
        }
        let name = exe_file_name();
        let dir_prefix = format!("{}\x5c", install_dir.display());
        let snap = unsafe { CreateToolhelp32Snapshot(0x2, 0) };
        if snap == -1 { return false; }
        let mut e = Entry { inner: [0; 8], pid: 0, _rest: [0; 24], exe: [0; 260] };
        let mut first = true;
        let mut killed = false;
        loop {
            let ok = if first { unsafe { Process32FirstW(snap, &mut e) } } else { unsafe { Process32NextW(snap, &mut e) } };
            first = false;
            if ok == 0 { break; }
            let end = e.exe.iter().position(|&c| c == 0).unwrap_or(e.exe.len());
            if String::from_utf16_lossy(&e.exe[..end]).eq_ignore_ascii_case(name) && e.pid != std::process::id() {
                let h = unsafe { OpenProcess(0x0001 | 0x0010, 0, e.pid) };
                if h != 0 && h != -1 {
                    let mut buf = vec![0u16; 1024];
                    let mut len = buf.len() as u32;
                    if unsafe { QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) } != 0 {
                        let path = String::from_utf16_lossy(&buf[..len as usize]);
                        if path.to_lowercase().starts_with(&dir_prefix.to_lowercase()) {
                            if unsafe { TerminateProcess(h, 0) } != 0 { killed = true; }
                        }
                    }
                    unsafe { CloseHandle(h) };
                }
            }
        }
        unsafe { CloseHandle(snap) };
        killed
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = install_dir;
        run_program("pkill", &["-f", "benchmark-your-friends (run|gui)"]).unwrap_or(false)
    }
}

fn schedule_self_delete(exe: &std::path::Path) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let script = format!("timeout /t 1 /nobreak >nul & del /f /q \"{}\"", exe.display());
        let _ = std::process::Command::new("cmd").args(["/c", &script])
            .creation_flags(0x08000000) // CREATE_NO_WINDOW
            .spawn();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let path = exe.display().to_string();
        let _ = std::process::Command::new("sh").args(["-c", &format!("sleep 1; rm -f '{path}'")]).spawn();
    }
}


pub fn install_all(steam_dir: Option<&PathBuf>, autolaunch: bool,
                   target: Option<&std::path::Path>) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let install_dir = resolve_install_dir(target);
    let _ = std::fs::create_dir_all(&install_dir);
    let dest = install_dir.join(exe_file_name());
    if let Ok(src) = std::env::current_exe() {
        if src != dest {
            match std::fs::copy(&src, &dest) {
                Ok(_) => lines.push(format!("copied {} -> {}", exe_file_name(), install_dir.display())),
                Err(e) => lines.push(format!("copy failed (using current exe): {e}")),
            }
        }
    }
    match register_steamvr_app_at(steam_dir, autolaunch, &install_dir) {
        Ok(m) => lines.push(format!("registered SteamVR: {}", m.display())),
        Err(e) => lines.push(format!("SteamVR registration failed: {e}")),
    }
    lines
}

pub fn cmd_steamvr(cli: Cli) -> i32 {
    let (install, uninstall, no_autolaunch, steam_dir) = match &cli.cmd {
        Some(Cmd::Steamvr { install, uninstall, no_autolaunch, steam_dir }) =>
            (*install, *uninstall, *no_autolaunch, steam_dir.clone()),
        _ => return 2,
    };
    if uninstall {
        if unregister_steamvr_app(steam_dir.as_ref()) {
            println!("unregistered (autolaunch off)");
        } else {
            println!("Steam dir not found; nothing changed");
        }
        return 0;
    }
    if install {
        match register_steamvr_app(steam_dir.as_ref(), !no_autolaunch) {
            Ok(m) => {
                println!("registered: {}", m.display());
                println!("autolaunch: {:?}", steamvr_app_autolaunch(steam_dir.as_ref()));
                println!("SteamVR will now launch benchmark_your_friends.exe run on startup.");
                0
            }
            Err(e) => { eprintln!("{e}"); 1 }
        }
    } else {
        println!("Steam dir: {:?}", find_steam_dir());
        println!("autolaunch: {:?}", steamvr_app_autolaunch(steam_dir.as_ref()));
        0
    }
}

pub fn cmd_uninstall(cli: Cli) -> i32 {
    let (steam_dir, no_stop) = match &cli.cmd {
        Some(Cmd::Uninstall { steam_dir, no_stop_runner, .. }) => (steam_dir.clone(), *no_stop_runner),
        _ => return 2,
    };
    let _ = no_stop;
    let install_dir = resolve_install_dir(None);
    for l in uninstall_all_ex(steam_dir.as_ref(), &install_dir) { println!("{l}"); }
    println!("uninstalled");
    0
}


pub fn cmd_install(cli: Cli) -> i32 {
    let (dir, steam_dir, autolaunch) = match &cli.cmd {
        Some(Cmd::Install { dir, steam_dir, no_autolaunch }) =>
            (dir.clone(), steam_dir.clone(), !no_autolaunch),
        _ => return 2,
    };
    for l in install_all(steam_dir.as_ref(), autolaunch, dir.as_deref()) {
        println!("{l}");
    }
    println!("installed");
    0
}
