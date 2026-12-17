//! VODKA mod entry point: a DLL loaded from VODKA's `mods\` folder.
//!
//! DllMain only spawns the runtime thread ([`runtime::run`]); everything else happens there.

mod autotest;
mod drive;
mod fakewheel;
mod hud;
mod iat;
mod keys;
mod leds;
mod menu;
mod overlay;
mod probe;
mod runtime;
mod sdl_hook;
mod window;
mod xinput_hook;

use core::ffi::c_void;
use std::path::PathBuf;
use windows_sys::Win32::Foundation::{BOOL, HMODULE, MAX_PATH, TRUE};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;

/// Directory containing this DLL, if it can be determined.
fn dll_dir() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    // SAFETY: the address passed is a function of this DLL (so the module found is ours, refcount untouched);
    // `module` and `buf` are valid out buffers of the sizes given.
    unsafe {
        let mut module: HMODULE = core::ptr::null_mut();
        let ok = GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            dll_dir as fn() -> Option<PathBuf> as usize as *const u16,
            &mut module,
        );
        if ok == 0 {
            return None;
        }
        let mut buf = [0u16; MAX_PATH as usize * 2];
        let n = GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) as usize;
        if n == 0 || n >= buf.len() {
            return None;
        }
        let path = PathBuf::from(std::ffi::OsString::from_wide(&buf[..n]));
        path.parent().map(|p| p.to_path_buf())
    }
}

fn entry() {
    let _ = std::panic::catch_unwind(|| {
        let dir = dll_dir().unwrap_or_default();
        runtime::run(&dir);
    });
}

/// # Safety
/// Called by the Windows loader. Under the loader lock this only records the
/// load time and spawns a thread; all real work happens on that thread.
#[no_mangle]
pub unsafe extern "system" fn DllMain(_hinst: HMODULE, reason: u32, _reserved: *mut c_void) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        probe::mark_load();
        let _ = std::thread::Builder::new()
            .name("gta6_wheel".into())
            .spawn(entry);
    }
    TRUE
}
