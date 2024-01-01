use std::ffi::{c_char, c_void, CString};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::ptr;
use std::time::Duration;

use crate::{Cli, Cmd};

// ---- OpenVR FFI -------------------------------------------------------
// Compositor_FrameTiming (x64): 0 size | 4 idx | 8 presents | 12 mis
// | 16 dropped | 20 flags | 24 sys_time (double) | 32..96 16 floats
// | 96..176 pose | 176 vsyncs_ready | 180 vsyncs_to_view
// | 184 transfer (192-stride only)
pub const FT_FIELDS: [&str; 16] = [
    "pre_gpu", "post_gpu", "total_gpu", "comp_gpu", "comp_cpu", "idle_cpu",
    "interval", "present_call", "wait_present", "submit",
    "wait_poses_called", "new_poses_ready", "new_frame_ready",
    "comp_update_start", "comp_update_end", "comp_render_start",
];

#[derive(Clone, Debug)]
pub struct FrameTiming {
    pub frame_idx: u32,
    pub sys_time: f64,
    pub presents: u32,
    pub mis: u32,
    pub dropped: u32,
    pub flags: u32,
    pub floats: [f32; 16],
}

pub fn frame_ms_of(d: &FrameTiming) -> Option<f64> {
    None // computed by caller from successive sys_time
}

pub struct OpenVrClient {
    dll: *mut c_void,
    compositor: *mut c_void,
    system: *mut c_void,
    pub compositor_version: String,
    pub stride: usize,
    pub dll_path: Option<PathBuf>,
}

fn load_lib() -> Option<*mut c_void> {
    #[cfg(target_os = "windows")]
    {
        extern "system" {
            fn LoadLibraryW(path: *const u16) -> *mut c_void;
        }
        for cand in dll_path_candidates() {
            let wide: Vec<u16> = cand.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
            unsafe { let h = LoadLibraryW(wide.as_ptr()); if !h.is_null() { return Some(h); } }
        }
        None
    }
    #[cfg(not(target_os = "windows"))]
    {
        extern "C" {
            fn dlopen(filename: *const c_char, flag: i32) -> *mut c_void;
        }
        for cand in dll_path_candidates() {
            if let Ok(c) = CString::new(cand.to_string_lossy().into_owned()) {
                unsafe { let h = dlopen(c.as_ptr(), 2); if !h.is_null() { return Some(h); } }
            }
        }
        None
    }
}

fn get_sym(lib: *mut c_void, name: &str) -> *mut c_void {
    #[cfg(target_os = "windows")]
    {
        extern "system" {
            fn GetProcAddress(h: *mut c_void, name: *const c_char) -> *mut c_void;
        }
        let c = CString::new(name).unwrap();
        unsafe { GetProcAddress(lib, c.as_ptr()) }
    }
    #[cfg(not(target_os = "windows"))]
    {
        extern "C" {
            fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        }
        let c = CString::new(name).unwrap();
        unsafe { dlsym(lib, c.as_ptr()) }
    }
}

pub fn dll_path_candidates() -> impl Iterator<Item = PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    if let Ok(env) = std::env::var("OPENVR_API_DLL") {
        v.push(PathBuf::from(env));
    }
    #[cfg(target_os = "windows")]
    {
        // Steam registry InstallPath
        if let Some(steam) = steam_install_path() {
            v.push(steam.join(r"steamapps\common\SteamVR\bin\win64\openvr_api.dll"));
            v.push(steam.join(r"steamapps\common\SteamVR\bin\win32\openvr_api.dll"));
        }
        v.push(PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps\common\SteamVR\bin\win64\openvr_api.dll"));
        v.push(PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps\common\SteamVR\bin\win32\openvr_api.dll"));
    }
    #[cfg(not(target_os = "windows"))]
    {
        v.push(PathBuf::from("/usr/lib/libopenvr_api.so"));
        v.push(PathBuf::from("/usr/lib64/libopenvr_api.so"));
    }
    v.into_iter()
}

#[cfg(not(target_os = "windows"))]
pub fn steam_install_path() -> Option<PathBuf> { None }

#[cfg(target_os = "windows")]
pub fn steam_install_path() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(hkey: isize, subkey: *const u16, options: u32, sam: u32, phk: *mut isize) -> i32;
        fn RegQueryValueExW(hkey: isize, value: *const u16, reserved: u32, lptype: *mut u32, lpdata: *mut u8, lpcbdata: *mut u32) -> i32;
        fn RegCloseKey(hkey: isize) -> i32;
    }
    const HKEY_LOCAL_MACHINE: isize = 0x80000002;
    const HKEY_CURRENT_USER: isize = 0x80000001;
    let roots = [(HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Valve\Steam"),
                 (HKEY_CURRENT_USER, r"SOFTWARE\Valve\Steam")];
    for (root, path) in roots {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let mut hk: isize = 0;
        if unsafe { RegOpenKeyExW(root, wide.as_ptr(), 0, 0x20019, &mut hk) } != 0 {
            continue;
        }
        let mut size: u32 = 512;
        let mut buf = vec![0u8; size as usize];
        let val: Vec<u16> = "InstallPath".encode_utf16().chain(std::iter::once(0)).collect();
        let rc = unsafe { RegQueryValueExW(hk, val.as_ptr(), 0, ptr::null_mut(), buf.as_mut_ptr(), &mut size) };
        unsafe { RegCloseKey(hk); }
        if rc == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(size as usize);
            let s = String::from_utf16_lossy(&buf[..end / 2].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>());
            if !s.is_empty() { return Some(PathBuf::from(s)); }
        }
    }
    None
}

// VR_InitInternal2/VR_InitInternal return EVRInitError (int), not a pointer.
type FnVrInitInternal2 = unsafe extern "C" fn(*mut u32, u32, *const c_char) -> u32;
type FnVrInitInternal = unsafe extern "C" fn(*mut u32, u32) -> u32;
type FnGetInterface = unsafe extern "C" fn(*const c_char, u32, *mut u32) -> *mut c_void;

impl OpenVrClient {
    pub fn new() -> (Self, Result<(), String>) {
        let Some(h) = load_lib() else {
            return (Self { dll: ptr::null_mut(), compositor: ptr::null_mut(), system: ptr::null_mut(),
                           compositor_version: String::new(), stride: 0, dll_path: None },
                    Err("openvr_api.dll not found".into()));
        };
        let get_iface_sym = get_sym(h, "VR_GetGenericInterface");
        if get_iface_sym.is_null() {
            return (Self { dll: h, compositor: ptr::null_mut(), system: ptr::null_mut(),
                           compositor_version: String::new(), stride: 0, dll_path: None },
                    Err("VR_GetGenericInterface not found".into()));
        }
        let get_iface: FnGetInterface = unsafe { std::mem::transmute(get_iface_sym) };
        let mut err: u32 = 0;
        let empty = CString::new("").unwrap();
        let p_init2 = get_sym(h, "VR_InitInternal2");
        if !p_init2.is_null() {
            let init2: FnVrInitInternal2 = unsafe { std::mem::transmute(p_init2) };
            unsafe { init2(&mut err, 3, empty.as_ptr()) }; // VRApplication_Background
        } else if !get_sym(h, "VR_InitInternal").is_null() {
            let init: FnVrInitInternal = unsafe { std::mem::transmute(get_sym(h, "VR_InitInternal")) };
            unsafe { init(&mut err, 3) };
        } else {
            return (Self { dll: h, compositor: ptr::null_mut(), system: ptr::null_mut(),
                           compositor_version: String::new(), stride: 0, dll_path: None },
                    Err("VR_InitInternal2 not found".into()));
        }
        if err != 0 {
            return (Self { dll: h, compositor: ptr::null_mut(), system: ptr::null_mut(),
                           compositor_version: String::new(), stride: 0, dll_path: None },
                    Err(format!("VR_Init failed: error code {err}")));
        }
        // probe compositor stride: try IVRCompositor_029 then 028 (192 vs 184)
        let mut chosen = (String::new(), 0usize);
        for (ver, stride) in [("IVRCompositor_029", 192usize), ("IVRCompositor_028", 184)] {
            let name = CString::new(format!("FnTable:{ver}")).unwrap();
            let mut ver_err: u32 = 0;
            let comp = unsafe { get_iface(name.as_ptr(), 0, &mut ver_err) };
            if !comp.is_null() && ver_err == 0 {
                chosen = (ver.to_string(), stride);
                return (Self { dll: h, compositor: comp, system: comp,
                               compositor_version: ver.into(), stride, dll_path: None },
                        Ok(()));
            }
        }
        let _ = chosen;
        (Self { dll: h, compositor: ptr::null_mut(), system: ptr::null_mut(),
                compositor_version: String::new(), stride: 0, dll_path: None },
         Err("no IVRCompositor interface".into()))
    }

    fn vtable_slot(&self, slot: usize) -> *mut c_void {
        unsafe {
            let vt = self.compositor as *const *const c_void;
            *vt.add(slot) as *mut c_void
        }
    }

    pub fn poll_frames(&self, n: u32) -> Vec<FrameTiming> {
        // IVRCompositor_029: GetFrameTimings slot 11, GetFrameTiming slot 10
        let slot = if self.compositor_version == "IVRCompositor_029" { 11 } else { 11 };
        // SteamVR vtable entries take (buffer, count) directly (no `this`).
        let f: unsafe extern "C" fn(*mut u8, u32) -> u32 =
            unsafe { std::mem::transmute(self.vtable_slot(slot)) };
        let mut buf = vec![0u8; self.stride * n as usize];
        // compositor reads m_nSize (first u32 of each slot) to know stride
        for i in 0..n as usize {
            buf[i * self.stride..i * self.stride + 4].copy_from_slice(&(self.stride as u32).to_le_bytes());
        }
        let got = unsafe { f(buf.as_mut_ptr(), n) };
        let mut out = Vec::new();
        for i in 0..got as usize {
            let base = &buf[i * self.stride..];
            let get_u32 = |o: usize| u32::from_le_bytes(base[o..o + 4].try_into().unwrap());
            let sys_time = f64::from_le_bytes(base[24..32].try_into().unwrap());
            let mut floats = [0f32; 16];
            for j in 0..16 {
                floats[j] = f32::from_le_bytes(base[32 + j * 4..36 + j * 4].try_into().unwrap());
            }
            out.push(FrameTiming {
                frame_idx: get_u32(4), sys_time, presents: get_u32(8),
                mis: get_u32(12), dropped: get_u32(16), flags: get_u32(20),
                floats,
            });
        }
        out
    }

    pub fn shutdown(&self) {
        // VR_Shutdown frees the system; keep simple (process exit is fine)
    }
}

pub fn cmd_probe(cli: Cli) -> i32 {
    let (client, res) = OpenVrClient::new();
    match res {
        Ok(()) => {
            println!("connected {} stride={} dll={:?}", client.compositor_version, client.stride, client.dll_path);
            let secs = match &cli.cmd {
                Some(Cmd::Probe { seconds, .. }) => *seconds,
                _ => 5.0,
            };
            let t0 = std::time::Instant::now();
            let mut all = Vec::new();
            while t0.elapsed().as_secs_f64() < secs {
                all.extend(client.poll_frames(128));
                std::thread::sleep(Duration::from_millis(30));
            }
            println!("{} frames in {:.1}s ({:.1}/s)", all.len(), secs, all.len() as f64 / secs);
            0
        }
        Err(e) => {
            println!("CONNECT FAILED: {e}");
            1
        }
    }
}
