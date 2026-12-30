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
    let _ = std::fs::copy(&appconfig, cfg_dir.join("benchmark_your_friends_appconfig.bak"));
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

pub const TASK_NAME: &str = "Benchmark Your Friends";
pub const UNINSTALL_KEY: &str = r"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Uninstall\BenchmarkYourFriends";

pub fn canonical_install_dir() -> PathBuf {
    std::env::var("USERPROFILE")
        .map(|u| PathBuf::from(u).join("benchmark-your-friends"))
        .filter(|d| d.join(exe_file_name()).exists() || d.join("sessions").is_dir())
        .unwrap_or_else(app_dir)
}

pub fn uninstall_all(steam_dir: Option<&PathBuf>, purge: bool) -> Vec<String> {
    uninstall_all_ex(steam_dir, purge, false, &canonical_install_dir())
}

pub fn uninstall_all_ex(steam_dir: Option<&PathBuf>, purge: bool, remove_exe: bool, install_dir: &std::path::Path) -> Vec<String> {
    let mut lines = Vec::new();
    // Only stop other instances when removing the exe itself, so a GUI
    // Uninstall... does not kill the window it was clicked from.
    if remove_exe && stop_running_processes(install_dir) { lines.push("stopped background runner".into()); }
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
    }
    let manifest = install_dir.join("benchmark_your_friends.vrmanifest");
    if manifest.exists() {
        let _ = std::fs::remove_file(&manifest);
        lines.push("removed benchmark_your_friends.vrmanifest".into());
    }
    if let Some(p) = startup_link_path() {
        if p.exists() {
            let _ = std::fs::remove_file(&p);
            lines.push(format!("removed startup entry ({})", p.file_name().unwrap().to_string_lossy()));
        }
    }
    remove_shortcuts();
    if delete_scheduled_task() { lines.push("removed scheduled task".into()); }
    if remove_uninstall_reg() { lines.push("removed Add/Remove Programs entry".into()); }
    // Legacy pre-rename install (vrc_impact / "VRC Impact"): clean so a
    // second, differently-named registration does not survive uninstall.
    if let Ok(u) = std::env::var("USERPROFILE") {
        let legacy = PathBuf::from(&u).join("vrc-impact");
        let lm = legacy.join("vrc_impact.vrmanifest");
        if lm.exists() { let _ = std::fs::remove_file(&lm); lines.push("removed legacy vrc_impact.vrmanifest".into()); }
        if let Some(sd) = steam_dir.clone().or_else(find_steam_dir) {
            let appconfig = sd.join("config").join("appconfig.json");
            if appconfig.exists() {
                let mut data = read_json(&appconfig);
                if let Some(arr) = data["manifest_paths"].as_array_mut() {
                    let before = arr.len();
                    arr.retain(|v| v.as_str().map(|s| !s.contains("vrc-impact")).unwrap_or(true));
                    if arr.len() != before { let _ = std::fs::write(&appconfig, serde_json::to_string_pretty(&data).unwrap()); }
                }
            }
            for key in ["vrc_impact", "vrc_impact_overlay"] {
                let cfg_file = sd.join("config").join("vrappconfig").join(format!("{key}.vrappconfig"));
                if cfg_file.exists() { let _ = std::fs::remove_file(&cfg_file); lines.push(format!("removed legacy {key}.vrappconfig")); }
            }
        }
        let _ = std::fs::remove_file(PathBuf::from(&u).join("Desktop").join("VRC Impact.lnk"));
        if let Ok(a) = std::env::var("APPDATA") {
            let _ = std::fs::remove_file(PathBuf::from(&a).join(r"Microsoft\Windows\Start Menu\Programs\VRC Impact.lnk"));
        }
        #[cfg(target_os = "windows")]
        {
            if run_program("schtasks", &["/Delete", "/TN", "VRC Impact", "/F"]).unwrap_or(false) { lines.push("removed legacy 'VRC Impact' task".into()); }
            // Legacy registry key lives under a different subkey than UNINSTALL_KEY.
            reg_delete_tree(r"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Uninstall\VRCImpact");
        }
        let _ = legacy;
    }
    if purge {
        let cfg = install_dir.join("config.json");
        if cfg.exists() { let _ = std::fs::remove_file(&cfg); lines.push("removed config.json".into()); }
        let sessions = install_dir.join("sessions");
        if sessions.is_dir() { let _ = std::fs::remove_dir_all(&sessions); lines.push("removed sessions/".into()); }
    }
    if remove_exe {
        let exe = install_dir.join(exe_file_name());
        if exe.exists() {
            schedule_self_delete(&exe);
            lines.push(format!("removed {} (self-delete scheduled)", exe_file_name()));
        }
    }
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

fn shortcut_paths() -> Vec<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let mut v = Vec::new();
        if let Ok(d) = std::env::var("USERPROFILE") {
            v.push(PathBuf::from(&d).join(r"Desktop\Benchmark Your Friends.lnk"));
        }
        if let Ok(a) = std::env::var("APPDATA") {
            v.push(PathBuf::from(&a).join(r"Microsoft\Windows\Start Menu\Programs\Benchmark Your Friends.lnk"));
        }
        v
    }
    #[cfg(not(target_os = "windows"))]
    { Vec::new() }
}

#[cfg(target_os = "windows")]
fn make_shortcut_win(target: &std::path::Path, exe: &str, work_dir: &str) -> bool {
    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(reserved: *mut core::ffi::c_void, flags: u32) -> i32;
        fn CoCreateInstance(clsid: *const u8, outer: *mut core::ffi::c_void, ctx: u32, iid: *const u8, out: *mut *mut core::ffi::c_void) -> i32;
        fn CoUninitialize();
    }
    type FnSetPath = unsafe extern "system" fn(*mut core::ffi::c_void, *const u16) -> i32;
    type FnSetWorkDir = unsafe extern "system" fn(*mut core::ffi::c_void, *const u16) -> i32;
    type FnSave = unsafe extern "system" fn(*mut core::ffi::c_void, *const u16, i32) -> i32;
    type FnRelease = unsafe extern "system" fn(*mut core::ffi::c_void) -> u32;
    // CLSID_ShellLink {00021401-0000-0000-C000-000000000046},
    // IID_IShellLinkW {000214F9-0000-0000-C000-000000000046}
    let clsid: [u8; 16] = [0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x46, 0x00, 0x00, 0x00];
    let iid: [u8; 16] = [0xF9, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x46, 0x00, 0x00, 0x00];
    let init = unsafe { CoInitializeEx(core::ptr::null_mut(), 0x2) };
    let mut link: *mut core::ffi::c_void = core::ptr::null_mut();
    let ok = unsafe { CoCreateInstance(clsid.as_ptr(), core::ptr::null_mut(), 1, iid.as_ptr(), &mut link) } == 0 && !link.is_null();
    if !ok { if init >= 0 { unsafe { CoUninitialize() }; } return false; }
    let vt = link as *const *const core::ffi::c_void;
    let slot = |i: usize| -> *const core::ffi::c_void { unsafe { *vt.add(i) } };
    let set_path: FnSetPath = unsafe { core::mem::transmute(slot(17)) };
    let set_work: FnSetWorkDir = unsafe { core::mem::transmute(slot(9)) };
    let save: FnSave = unsafe { core::mem::transmute(slot(18)) }; // IPersistFile::Save (after Query/Add/Release/GetClassID/IsDirty/Load -- see note)
    let release: FnRelease = unsafe { core::mem::transmute(slot(2)) };
    let exe_w = wide(exe); let work_w = wide(work_dir); let target_w = wide(&target.display().to_string());
    let r1 = unsafe { set_path(link, exe_w.as_ptr()) };
    let r2 = unsafe { set_work(link, work_w.as_ptr()) };
    // IPersistFile vtable is separate; query it via QueryInterface.
    type FnQI = unsafe extern "system" fn(*mut core::ffi::c_void, *const u8, *mut *mut core::ffi::c_void) -> i32;
    let qi: FnQI = unsafe { core::mem::transmute(slot(0)) };
        let r3 = if r1 == 0 && r2 == 0 {
        // Save through IShellLinkW vtable slot 18 is wrong; use IPersistFile
        // obtained via QueryInterface with IID_IPersistFile.
        let iid_persist: [u8; 16] = [0x0C, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x46, 0x00, 0x00, 0x00];
        let mut persist: *mut core::ffi::c_void = core::ptr::null_mut();
        let q = unsafe { qi(link, iid_persist.as_ptr(), &mut persist) };
        if q != 0 || persist.is_null() { -1 } else {
            let pvt = persist as *const *const core::ffi::c_void;
            let save_fn: FnSave = unsafe { core::mem::transmute(*pvt.add(5)) };
            let res = unsafe { save_fn(persist, target_w.as_ptr(), 1) };
            let rel_p: FnRelease = unsafe { core::mem::transmute(*pvt.add(2)) };
            unsafe { rel_p(persist) };
            res
        }
    } else { -1 };
    let _ = save;
    unsafe { release(link) };
    if init >= 0 { unsafe { CoUninitialize() }; }
    r3 == 0
}

pub fn make_shortcuts(install_dir: &std::path::Path) -> Vec<String> {
    let mut lines = Vec::new();
    #[cfg(target_os = "windows")]
    {
        let exe = install_dir.join(exe_file_name()).display().to_string();
        for p in shortcut_paths() {
            if let Some(parent) = p.parent() { let _ = std::fs::create_dir_all(parent); }
            if make_shortcut_win(&p, &exe, &install_dir.display().to_string()) {
                lines.push(format!("shortcut: {}", p.display()));
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    { let _ = install_dir; }
    lines
}

pub fn remove_shortcuts() {
    for p in shortcut_paths() { let _ = std::fs::remove_file(p); }
}

pub fn make_scheduled_task(install_dir: &std::path::Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        let exe = install_dir.join(exe_file_name()).display().to_string();
        run_program("schtasks", &["/Create", "/TN", TASK_NAME, "/TR", &format!("\"{exe}\""), "/SC", "ONLOGON", "/RL", "LIMITED", "/F"]).unwrap_or(false)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = install_dir;
        let Some(dir) = startup_link_path() else { return false };
        if let Some(parent) = dir.parent() { let _ = std::fs::create_dir_all(parent); }
        let desktop = format!("[Desktop Entry]\nType=Application\nName=Benchmark Your Friends\nExec={}\nTerminal=false\n",
            install_dir.join(exe_file_name()).display());
        std::fs::write(&dir, desktop).is_ok()
    }
}

pub fn delete_scheduled_task() -> bool {
    #[cfg(target_os = "windows")]
    { run_program("schtasks", &["/Delete", "/TN", TASK_NAME, "/F"]).unwrap_or(false) }
    #[cfg(not(target_os = "windows"))]
    {
        if let Some(p) = startup_link_path() { if p.exists() { let _ = std::fs::remove_file(&p); } }
        false
    }
}

#[cfg(target_os = "windows")]
fn reg_set_strings(key_path: &str, pairs: &[(&str, String)]) -> bool {
    // UNINSTALL_KEY is HKEY_CURRENT_USER\Software\...\BenchmarkYourFriends
    let (root, sub) = match key_path.split_once('\\') {
        Some((r, rest)) if r.eq_ignore_ascii_case("HKEY_CURRENT_USER") => (0x80000001isize, rest),
        Some((r, rest)) if r.eq_ignore_ascii_case("HKEY_LOCAL_MACHINE") => (0x80000002isize, rest),
        _ => return false,
    };
    extern "system" {
        fn RegCreateKeyExW(root: isize, sub: *const u16, reserved: u32, cls: *const u16, opts: u32, sam: u32, out: *mut isize, disp: *mut u32) -> i32;
        fn RegSetValueExW(key: isize, name: *const u16, reserved: u32, ty: u32, data: *const u8, len: u32) -> i32;
        fn RegDeleteTreeW(key: isize, sub: *const u16) -> i32;
        fn RegCloseKey(key: isize) -> i32;
    }
    let mut hk: isize = 0;
    if unsafe { RegCreateKeyExW(root, wide(sub).as_ptr(), 0, core::ptr::null(), 0, 0x20019, &mut hk, core::ptr::null_mut()) } != 0 { return false; }
    let ok = pairs.iter().all(|(k, v)| {
        let data = v.encode_utf16().chain(std::iter::once(0)).collect::<Vec<_>>();
        (unsafe { RegSetValueExW(hk, wide(k).as_ptr(), 0, 1, data.as_ptr() as *const u8, (data.len() * 2) as u32) }) == 0
    });
    unsafe { RegCloseKey(hk) };
    ok
}

#[cfg(target_os = "windows")]
fn reg_delete_tree(key_path: &str) -> bool {
    extern "system" {
        fn RegOpenKeyExW(root: isize, sub: *const u16, opts: u32, sam: u32, out: *mut isize) -> i32;
        fn RegDeleteTreeW(key: isize, sub: *const u16) -> i32;
        fn RegCloseKey(key: isize) -> i32;
    }
    let (root, sub) = match key_path.split_once('\\') {
        Some((r, rest)) if r.eq_ignore_ascii_case("HKEY_CURRENT_USER") => (0x80000001isize, rest),
        Some((r, rest)) if r.eq_ignore_ascii_case("HKEY_LOCAL_MACHINE") => (0x80000002isize, rest),
        _ => return false,
    };
    // Open the parent and delete the leaf (previously opened the leaf
    // itself and deleted "Software" under it, which never matched).
    let Some((parent, leaf)) = sub.rsplit_once('\\') else { return false; };
    let mut hk: isize = 0;
    if unsafe { RegOpenKeyExW(root, wide(parent).as_ptr(), 0, 0x20019, &mut hk) } != 0 { return false; }
    let ok = unsafe { RegDeleteTreeW(hk, wide(leaf).as_ptr()) } == 0;
    unsafe { RegCloseKey(hk) };
    ok
}

pub fn add_uninstall_reg(install_dir: &std::path::Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        let exe = install_dir.join(exe_file_name()).display().to_string();
        let pairs: Vec<(&str, String)> = vec![
            ("DisplayName", "Benchmark Your Friends".into()),
            ("Publisher", "raguiragui".into()),
            ("DisplayIcon", exe.clone()),
            ("InstallLocation", install_dir.display().to_string()),
            ("UninstallString", format!("\"{exe}\" uninstall --yes")),
            ("QuietUninstallString", format!("\"{exe}\" uninstall --yes --purge")),
        ];
        reg_set_strings(UNINSTALL_KEY, &pairs)
    }
    #[cfg(not(target_os = "windows"))]
    { let _ = install_dir; false }
}

pub fn remove_uninstall_reg() -> bool {
    #[cfg(target_os = "windows")]
    { reg_delete_tree(UNINSTALL_KEY) }
    #[cfg(not(target_os = "windows"))]
    { false }
}

pub fn install_all(steam_dir: Option<&PathBuf>, autolaunch: bool, gui_autostart: bool,
                   shortcuts: bool, target: Option<&std::path::Path>) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    // Resolve install dir: copy exe there if invoked from elsewhere.
    let install_dir: PathBuf = match target {
        Some(t) => t.to_path_buf(),
        None => std::env::var("USERPROFILE").map(|u| PathBuf::from(u).join("benchmark-your-friends"))
            .unwrap_or_else(|_| app_dir()),
    };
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
    if shortcuts { lines.extend(make_shortcuts(&install_dir)); }
    if gui_autostart && make_scheduled_task(&install_dir) {
        lines.push(format!("scheduled task '{TASK_NAME}' (GUI at logon)"));
    }
    if add_uninstall_reg(&install_dir) { lines.push("Add/Remove Programs entry added".into()); }
    lines
}

pub fn startup_link_path() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var("APPDATA").ok().map(|a| {
            PathBuf::from(a).join(r"Microsoft\Windows\Start Menu\Programs\Startup\benchmark_your_friends.lnk")
        })
    }
    #[cfg(not(target_os = "windows"))]
    {
        Some(std::env::home_dir().unwrap().join(".config/autostart/benchmark_your_friends.desktop"))
    }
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
    let (steam_dir, purge, yes, no_stop, remove_exe) = match &cli.cmd {
        Some(Cmd::Uninstall { steam_dir, purge, yes, no_stop_runner, remove_exe }) =>
            (steam_dir.clone(), *purge, *yes, *no_stop_runner, *remove_exe),
        _ => return 2,
    };
    let _ = no_stop;
    let mut lines = uninstall_all_ex(steam_dir.as_ref(), purge, remove_exe, &app_dir());
    if !purge && !yes {
        use std::io::Write;
        print!("Remove sessions/ data too? [y/N] ");
        let _ = std::io::stdout().flush();
        let mut ans = String::new();
        let _ = std::io::stdin().read_line(&mut ans);
        if ["y", "yes"].contains(&ans.trim().to_lowercase().as_str()) {
            let _ = std::fs::remove_dir_all(app_dir().join("sessions"));
            lines.push("removed sessions/".into());
        } else {
            lines.push("kept sessions/ and config.json".into());
        }
    }
    for l in lines { println!("{l}"); }
    println!("uninstalled");
    0
}


pub fn cmd_install(cli: Cli) -> i32 {
    let (dir, steam_dir, autolaunch, gui_autostart, shortcuts) = match &cli.cmd {
        Some(Cmd::Install { dir, steam_dir, no_autolaunch, no_gui_autostart, no_shortcuts }) =>
            (dir.clone(), steam_dir.clone(), !no_autolaunch, !no_gui_autostart, !no_shortcuts),
        _ => return 2,
    };
    for l in install_all(steam_dir.as_ref(), autolaunch, gui_autostart, shortcuts, dir.as_deref()) {
        println!("{l}");
    }
    println!("installed");
    0
}
