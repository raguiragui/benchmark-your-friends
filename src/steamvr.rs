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
    let exe = std::env::current_exe().unwrap_or_default();
    let binary = if exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
        exe
    } else {
        install_dir.join("benchmark-your-friends.exe")
    };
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

pub fn uninstall_all(steam_dir: Option<&PathBuf>, purge: bool) -> Vec<String> {
    uninstall_all_ex(steam_dir, purge, false, &app_dir())
}

pub fn uninstall_all_ex(steam_dir: Option<&PathBuf>, purge: bool, remove_exe: bool, install_dir: &std::path::Path) -> Vec<String> {
    let mut lines = Vec::new();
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

pub fn stop_running_processes(install_dir: &std::path::Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        let name = exe_file_name();
        // Only kill instances whose exe is in our install dir (avoid killing
        // a dev build elsewhere).
        let ps = format!(
            "Get-CimInstance Win32_Process | Where-Object {{ $_.Name -eq '{name}' -and $_.ExecutablePath -like '{dir}*' }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force }}",
            name = name, dir = install_dir.display());
        run_program("powershell.exe", &["-NoProfile", "-Command", &ps]).unwrap_or(false)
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

pub fn make_shortcuts(install_dir: &std::path::Path) -> Vec<String> {
    let mut lines = Vec::new();
    #[cfg(target_os = "windows")]
    {
        let exe = install_dir.join(exe_file_name()).display().to_string();
        for p in shortcut_paths() {
            if let Some(parent) = p.parent() { let _ = std::fs::create_dir_all(parent); }
            let ps = format!(
                "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{p}'); $s.TargetPath='{exe}'; $s.WorkingDirectory='{dir}'; $s.Save()",
                p = p.display(), exe = exe, dir = install_dir.display());
            if run_program("powershell.exe", &["-NoProfile", "-Command", &ps]).unwrap_or(false) {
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

pub fn add_uninstall_reg(install_dir: &std::path::Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        let exe = install_dir.join(exe_file_name()).display().to_string();
        let pairs = [
            ("DisplayName", "Benchmark Your Friends"),
            ("Publisher", "raguiragui"),
            ("DisplayIcon", &exe),
            ("InstallLocation", &install_dir.display().to_string()),
            ("UninstallString", &format!("\"{exe}\" uninstall --yes")),
            ("QuietUninstallString", &format!("\"{exe}\" uninstall --yes --purge")),
        ];
        pairs.iter().all(|(k, v)| run_program("reg", &["add", UNINSTALL_KEY, "/v", k, "/t", "REG_SZ", "/d", v, "/f"]).unwrap_or(false))
    }
    #[cfg(not(target_os = "windows"))]
    { let _ = install_dir; false }
}

pub fn remove_uninstall_reg() -> bool {
    #[cfg(target_os = "windows")]
    { run_program("reg", &["delete", UNINSTALL_KEY, "/f"]).unwrap_or(false) }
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
