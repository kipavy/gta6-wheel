//! Task 1 environment probe: when the mod loads, where the title image is,
//! how the host exe imports XInput, and whether the game window is findable.
//! Never panics and only reads memory that VirtualQuery says is readable.

use core::ffi::c_void;
use std::collections::HashSet;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{BOOL, HMODULE, HWND, LPARAM, RECT, TRUE};
use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
use windows_sys::Win32::System::Memory::{
    VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_GUARD, PAGE_NOACCESS,
};
use windows_sys::Win32::System::ProcessStatus::EnumProcessModules;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
    IsWindowVisible,
};

const IMAGE_BASE: usize = 0x1_4000_0000;
const PROLOGUE_ADDR: usize = 0x1_4519_9c60;
const PROLOGUE: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54];

static LOAD_TIME: OnceLock<Instant> = OnceLock::new();

/// Records the load time. Called from DllMain; does no allocation.
pub fn mark_load() {
    let _ = LOAD_TIME.set(Instant::now());
}

struct Log {
    file: Option<File>,
    t0: Instant,
}

impl Log {
    fn line(&mut self, msg: &str) {
        let ms = self.t0.elapsed().as_millis();
        if let Some(f) = self.file.as_mut() {
            let _ = writeln!(f, "[{:>7} ms] {}", ms, msg);
            let _ = f.flush();
        }
    }
}

/// True if `len` bytes at `addr` are committed and readable (single region).
fn readable(addr: usize, len: usize) -> bool {
    unsafe {
        let mut mbi: MEMORY_BASIC_INFORMATION = core::mem::zeroed();
        let got = VirtualQuery(
            addr as *const c_void,
            &mut mbi,
            core::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        );
        if got == 0 || mbi.State != MEM_COMMIT {
            return false;
        }
        // PAGE_EXECUTE (0x10) is not readable either.
        if mbi.Protect & (PAGE_NOACCESS | PAGE_GUARD) != 0 || mbi.Protect & 0xff == 0x10 {
            return false;
        }
        let end = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
        addr.checked_add(len).map_or(false, |e| e <= end)
    }
}

fn read_bytes(addr: usize, len: usize) -> Option<Vec<u8>> {
    if !readable(addr, len) {
        return None;
    }
    let mut v = vec![0u8; len];
    unsafe { core::ptr::copy_nonoverlapping(addr as *const u8, v.as_mut_ptr(), len) };
    Some(v)
}

fn read_u16(addr: usize) -> Option<u16> {
    read_bytes(addr, 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32(addr: usize) -> Option<u32> {
    read_bytes(addr, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_u64(addr: usize) -> Option<u64> {
    read_bytes(addr, 8).map(|b| {
        let mut a = [0u8; 8];
        a.copy_from_slice(&b);
        u64::from_le_bytes(a)
    })
}

fn read_cstr(addr: usize) -> Option<String> {
    let mut out = Vec::new();
    for i in 0..260 {
        let b = read_bytes(addr + i, 1)?[0];
        if b == 0 {
            break;
        }
        out.push(b);
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

fn wide_to_string(buf: &[u16]) -> String {
    String::from_utf16_lossy(buf)
}

fn module_path(h: HMODULE) -> String {
    let mut buf = [0u16; 520];
    let n = unsafe { GetModuleFileNameW(h, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    wide_to_string(&buf[..n.min(buf.len())])
}

fn list_modules() -> Vec<String> {
    let mut mods: Vec<HMODULE> = vec![core::ptr::null_mut(); 2048];
    let mut needed: u32 = 0;
    let ok = unsafe {
        EnumProcessModules(
            GetCurrentProcess(),
            mods.as_mut_ptr(),
            (mods.len() * core::mem::size_of::<HMODULE>()) as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return Vec::new();
    }
    let n = (needed as usize / core::mem::size_of::<HMODULE>()).min(mods.len());
    mods[..n]
        .iter()
        .map(|&h| format!("{:p} {}", h, module_path(h)))
        .collect()
}

fn image_state() -> String {
    match read_bytes(IMAGE_BASE, 2) {
        None => "unreadable".into(),
        Some(b) if b == b"MZ" => "readable, MZ".into(),
        Some(_) => "readable, no MZ".into(),
    }
}

fn prologue_state() -> String {
    match read_bytes(PROLOGUE_ADDR, 8) {
        None => "unreadable".into(),
        Some(b) if b == PROLOGUE => "readable, matches 41 57 41 56 41 55 41 54".into(),
        Some(b) => format!("readable, bytes differ: {:02x?}", b),
    }
}

/// Dump the host exe's xinput imports (regular and delay-load).
fn dump_xinput_imports(log: &mut Log, tag: &str) {
    let base = unsafe { GetModuleHandleW(core::ptr::null()) } as usize;
    log.line(&format!("[iat:{tag}] host exe base {:#x}", base));
    let Some(lfanew) = read_u32(base + 0x3c).map(|v| v as usize) else {
        return log.line("[iat] cannot read DOS header");
    };
    let nt = base + lfanew;
    if read_u32(nt) != Some(0x0000_4550) {
        return log.line("[iat] bad PE signature");
    }
    if read_u16(nt + 0x18) != Some(0x20b) {
        return log.line("[iat] host exe is not PE32+");
    }
    // Optional header at nt+0x18; data directories start at +0x70.
    let dir = |idx: usize| -> (usize, usize) {
        let a = nt + 0x18 + 0x70 + idx * 8;
        (
            read_u32(a).unwrap_or(0) as usize,
            read_u32(a + 4).unwrap_or(0) as usize,
        )
    };

    let (imp_rva, _) = dir(1);
    let mut all_dlls = Vec::new();
    let mut found = 0;
    if imp_rva != 0 {
        let mut d = base + imp_rva;
        for _ in 0..1024 {
            let (Some(oft), Some(name_rva), Some(ft)) =
                (read_u32(d), read_u32(d + 12), read_u32(d + 16))
            else {
                break;
            };
            if name_rva == 0 && ft == 0 {
                break;
            }
            let name = read_cstr(base + name_rva as usize).unwrap_or_default();
            all_dlls.push(name.clone());
            if name.to_ascii_lowercase().contains("xinput") {
                found += 1;
                log.line(&format!("[iat] import descriptor: {name}"));
                let names = if oft != 0 { oft } else { ft } as usize;
                for i in 0..512usize {
                    let Some(t) = read_u64(base + names + i * 8) else { break };
                    if t == 0 {
                        break;
                    }
                    let slot = base + ft as usize + i * 8;
                    let func = if t >> 63 == 1 {
                        format!("ordinal {}", t & 0xffff)
                    } else {
                        read_cstr(base + (t as usize & 0x7fff_ffff) + 2).unwrap_or_default()
                    };
                    let cur = read_u64(slot).unwrap_or(0);
                    log.line(&format!("[iat]   {func}  IAT slot {:#x} -> {:#x}", slot, cur));
                }
            }
            d += 20;
        }
    }
    log.line(&format!("[iat] imported DLLs: {}", all_dlls.join(", ")));
    if found == 0 {
        log.line("[iat] NO xinput DLL in the regular import table");
    }

    // Delay-load imports (directory 13).
    let (dl_rva, _) = dir(13);
    if dl_rva == 0 {
        return log.line("[iat] no delay-load import directory");
    }
    let mut d = base + dl_rva;
    for _ in 0..256 {
        let (Some(attrs), Some(name_rva), Some(iat), Some(int)) =
            (read_u32(d), read_u32(d + 4), read_u32(d + 12), read_u32(d + 16))
        else {
            break;
        };
        if name_rva == 0 {
            break;
        }
        let name = read_cstr(base + name_rva as usize).unwrap_or_default();
        log.line(&format!("[iat] delay-load descriptor: {name} (attrs {:#x})", attrs));
        if name.to_ascii_lowercase().contains("xinput") {
            log.line("[iat] XInput is imported via DELAY-LOAD");
            for i in 0..512usize {
                let Some(t) = read_u64(base + int as usize + i * 8) else { break };
                if t == 0 {
                    break;
                }
                let slot = base + iat as usize + i * 8;
                let func = if t >> 63 == 1 {
                    format!("ordinal {}", t & 0xffff)
                } else {
                    read_cstr(base + (t as usize & 0x7fff_ffff) + 2).unwrap_or_default()
                };
                let cur = read_u64(slot).unwrap_or(0);
                log.line(&format!("[iat]   {func}  IAT slot {:#x} -> {:#x}", slot, cur));
            }
        }
        d += 32;
    }
}

struct WinInfo {
    hwnd: usize,
    title: String,
    class: String,
    w: i32,
    h: i32,
}

unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let out = &mut *(lparam as *mut Vec<WinInfo>);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid != GetCurrentProcessId() || IsWindowVisible(hwnd) == 0 {
        return TRUE;
    }
    let mut t = [0u16; 256];
    let mut c = [0u16; 256];
    let tn = GetWindowTextW(hwnd, t.as_mut_ptr(), t.len() as i32).max(0) as usize;
    let cn = GetClassNameW(hwnd, c.as_mut_ptr(), c.len() as i32).max(0) as usize;
    let mut r: RECT = core::mem::zeroed();
    GetWindowRect(hwnd, &mut r);
    out.push(WinInfo {
        hwnd: hwnd as usize,
        title: wide_to_string(&t[..tn.min(t.len())]),
        class: wide_to_string(&c[..cn.min(c.len())]),
        w: r.right - r.left,
        h: r.bottom - r.top,
    });
    TRUE
}

fn visible_windows() -> Vec<WinInfo> {
    let mut v: Vec<WinInfo> = Vec::new();
    unsafe { EnumWindows(Some(enum_cb), &mut v as *mut _ as LPARAM) };
    v
}

/// Runs the probe for ~120 s, logging to `log_path` (truncated at start).
pub fn run(log_path: &Path) {
    let t0 = LOAD_TIME.get().copied().unwrap_or_else(Instant::now);
    let mut log = Log { file: File::create(log_path).ok(), t0 };
    log.line("probe started");
    let exe = module_path(core::ptr::null_mut());
    log.line(&format!("host exe: {exe}"));

    let mut seen_mods: HashSet<String> = HashSet::new();
    let mut seen_wins: HashSet<(usize, String)> = HashSet::new();
    let mut window_found = false;
    let mut last: Option<(String, String)> = None;

    dump_xinput_imports(&mut log, "start");

    let end = Instant::now() + Duration::from_secs(120);
    let mut tick = 0u32;
    while Instant::now() < end {
        let cur = (image_state(), prologue_state());
        if last.as_ref() != Some(&cur) {
            log.line(&format!("{:#x}: {}", IMAGE_BASE, cur.0));
            log.line(&format!("{:#x}: {}", PROLOGUE_ADDR, cur.1));
            last = Some(cur);
        }
        if tick % 20 == 0 {
            for m in list_modules() {
                if seen_mods.insert(m.clone()) {
                    log.line(&format!("module: {m}"));
                }
            }
            if !window_found {
                for w in visible_windows() {
                    if seen_wins.insert((w.hwnd, w.title.clone())) {
                        log.line(&format!(
                            "window {:#x}: title {:?} class {:?} size {}x{}",
                            w.hwnd, w.title, w.class, w.w, w.h
                        ));
                    }
                    if w.w >= 640 && w.h >= 360 {
                        window_found = true;
                    }
                }
                if window_found {
                    log.line("window found (>= 640x360), no longer listing windows");
                }
            }
        }
        tick += 1;
        std::thread::sleep(Duration::from_millis(50));
    }
    dump_xinput_imports(&mut log, "end");
    log.line("probe finished");
}
