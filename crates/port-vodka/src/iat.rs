//! Import-table patching: find a module's import slot for a function and swap the pointer in it.
//!
//! The DLL is matched by substring (case-insensitive), so it works whatever the XInput DLL is named and
//! whether or not it is a proxy (Kerosene's `xinput1_4.dll`): the slot is patched in the importing module,
//! never in the DLL.

use core::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::Memory::{VirtualProtect, PAGE_PROTECTION_FLAGS, PAGE_READWRITE};

/// Reads one byte of the image at an offset; `None` outside it.
type Rd<'a> = &'a dyn Fn(usize) -> Option<u8>;

fn le(rd: Rd, off: usize, n: usize) -> Option<u64> {
    let mut v = 0u64;
    for i in 0..n {
        v |= u64::from(rd(off.checked_add(i)?)?) << (8 * i);
    }
    Some(v)
}

fn rd16(rd: Rd, off: usize) -> Option<usize> {
    le(rd, off, 2).map(|v| v as usize)
}

fn rd32(rd: Rd, off: usize) -> Option<usize> {
    le(rd, off, 4).map(|v| v as usize)
}

fn cstr(rd: Rd, off: usize) -> Option<String> {
    let mut s = Vec::new();
    for i in 0..512 {
        match rd(off.checked_add(i)?)? {
            0 => return Some(String::from_utf8_lossy(&s).into_owned()),
            b => s.push(b),
        }
    }
    None
}

/// Offset of the PE32+ optional header, after checking the MZ and PE signatures.
fn optional_header(rd: Rd) -> Result<usize, String> {
    if rd16(rd, 0) != Some(0x5A4D) {
        return Err("no MZ header".into());
    }
    let nt = rd32(rd, 0x3c).ok_or("no e_lfanew")?;
    if rd32(rd, nt) != Some(0x4550) {
        return Err("no PE signature".into());
    }
    let opt = nt + 0x18;
    if rd16(rd, opt) != Some(0x20b) {
        return Err("not a PE32+ image".into());
    }
    Ok(opt)
}

/// Offset (RVA) of the import slot for `func` imported from the first DLL whose name contains `dll_contains`.
pub(crate) fn find_slot_rva(rd: Rd, dll_contains: &str, func: &str) -> Result<usize, String> {
    let opt = optional_header(rd)?;
    // DataDirectory[1] (imports) of a PE32+ optional header.
    let imports = rd32(rd, opt + 0x78).ok_or("unreadable import directory")?;
    if imports == 0 {
        return Err("no import directory".into());
    }
    let want = dll_contains.to_ascii_lowercase();
    let mut dlls: Vec<String> = Vec::new();
    for i in 0..4096 {
        let d = imports + i * 20;
        let (Some(oft), Some(name), Some(ft)) = (rd32(rd, d), rd32(rd, d + 12), rd32(rd, d + 16)) else {
            break;
        };
        if name == 0 && ft == 0 {
            break;
        }
        let Some(dll) = cstr(rd, name) else { continue };
        if !dll.to_ascii_lowercase().contains(&want) {
            continue;
        }
        // The lookup table keeps the names; without it the bound slots hold pointers (not readable as names).
        let lookup = if oft != 0 { oft } else { ft };
        for j in 0..65536 {
            let Some(entry) = le(rd, lookup + j * 8, 8) else { break };
            if entry == 0 {
                break;
            }
            if entry & (1 << 63) != 0 {
                continue; // by ordinal
            }
            let hint_name = (entry & 0x7fff_ffff) as usize;
            if cstr(rd, hint_name + 2).as_deref() == Some(func) {
                return Ok(ft + j * 8);
            }
        }
        dlls.push(dll);
    }
    if dlls.is_empty() {
        Err(format!("no import from a DLL containing '{dll_contains}'"))
    } else {
        Err(format!("{func} not imported by name from {}", dlls.join(", ")))
    }
}

/// Address of `module`'s import slot for `func` from the DLL whose name contains `dll_contains`.
pub fn find(module: HMODULE, dll_contains: &str, func: &str) -> Result<usize, String> {
    let base = module as usize;
    if base == 0 {
        return Err("null module".into());
    }
    // SAFETY: `module` is a loaded image of this process; its headers are mapped and readable. Until
    // SizeOfImage is known, reads stay within the first page (the headers).
    let header = |off: usize| (off < 0x1000).then(|| unsafe { ((base + off) as *const u8).read_volatile() });
    let opt = optional_header(&header)?;
    let size = rd32(&header, opt + 0x38).ok_or("no SizeOfImage")?;
    // SAFETY: every offset below SizeOfImage is inside the mapped image (all of an image's sections are
    // committed; the import data and names are in readable sections).
    let image = |off: usize| (off < size).then(|| unsafe { ((base + off) as *const u8).read_volatile() });
    let rva = find_slot_rva(&image, dll_contains, func)?;
    if rva % 8 != 0 || rva + 8 > size {
        return Err(format!("import slot at bad offset {rva:#x}"));
    }
    Ok(base + rva)
}

/// Current pointer in an import slot found by [`find`].
pub fn read(slot: usize) -> usize {
    // SAFETY: `slot` comes from `find`: an aligned, mapped 8-byte slot in a loaded image.
    unsafe { (*(slot as *const AtomicUsize)).load(SeqCst) }
}

/// Points `module`'s import slot for `func` at `new`; returns the pointer it held.
pub fn patch(module: HMODULE, dll_contains: &str, func: &str, new: usize) -> Result<usize, String> {
    let slot = find(module, dll_contains, func)?;
    let mut old: PAGE_PROTECTION_FLAGS = 0;
    // SAFETY: `slot` is 8 mapped bytes of a loaded image; making them writable changes nothing else.
    if unsafe { VirtualProtect(slot as *const c_void, 8, PAGE_READWRITE, &mut old) } == 0 {
        return Err(format!("VirtualProtect failed on the {func} slot at {slot:#x}"));
    }
    // SAFETY: aligned, mapped and now writable; an atomic swap so callers on other threads see either the old
    // or the new pointer, never a torn one.
    let prev = unsafe { (*(slot as *const AtomicUsize)).swap(new, SeqCst) };
    let mut ignored: PAGE_PROTECTION_FLAGS = 0;
    // SAFETY: same 8 bytes, protection put back as it was.
    unsafe { VirtualProtect(slot as *const c_void, 8, old, &mut ignored) };
    Ok(prev)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(img: &mut [u8], off: usize, v: u64, n: usize) {
        img[off..off + n].copy_from_slice(&v.to_le_bytes()[..n]);
    }

    /// A minimal PE32+ image importing `XInputGetState` (by name), ordinal 3 and `XInputSetState` from
    /// `XINPUT1_4.dll`, after a `KERNEL32.dll` descriptor.
    fn image() -> Vec<u8> {
        let mut img = vec![0u8; 0x2000];
        put(&mut img, 0, 0x5A4D, 2);
        put(&mut img, 0x3c, 0x80, 4);
        put(&mut img, 0x80, 0x4550, 4);
        put(&mut img, 0x98, 0x20b, 2);
        put(&mut img, 0x98 + 0x38, 0x2000, 4);
        put(&mut img, 0x98 + 0x78, 0x1000, 4);
        // descriptor 0: KERNEL32.dll, one import "Sleep"
        put(&mut img, 0x1000, 0x1200, 4);
        put(&mut img, 0x100c, 0x1400, 4);
        put(&mut img, 0x1010, 0x1300, 4);
        put(&mut img, 0x1200, 0x1500, 8);
        put(&mut img, 0x1300, 0xdead, 8);
        img[0x1400..0x140c].copy_from_slice(b"KERNEL32.dll");
        img[0x1502..0x1507].copy_from_slice(b"Sleep");
        // descriptor 1: XINPUT1_4.dll
        put(&mut img, 0x1014, 0x1600, 4);
        put(&mut img, 0x1020, 0x1700, 4);
        put(&mut img, 0x1024, 0x1800, 4);
        put(&mut img, 0x1600, 0x1900, 8);
        put(&mut img, 0x1608, (1 << 63) | 3, 8);
        put(&mut img, 0x1610, 0x1a00, 8);
        img[0x1700..0x170d].copy_from_slice(b"XINPUT1_4.dll");
        img[0x1902..0x1910].copy_from_slice(b"XInputGetState");
        img[0x1a02..0x1a10].copy_from_slice(b"XInputSetState");
        img
    }

    #[test]
    fn finds_slots_by_dll_substring_and_name() {
        let img = image();
        let rd = |off: usize| img.get(off).copied();
        assert_eq!(find_slot_rva(&rd, "xinput", "XInputGetState"), Ok(0x1800));
        assert_eq!(find_slot_rva(&rd, "xinput", "XInputSetState"), Ok(0x1810));
        assert!(find_slot_rva(&rd, "xinput", "XInputEnable").is_err());
        assert!(find_slot_rva(&rd, "dinput", "XInputGetState").is_err());
        let short = &img[..0x100];
        let rd = |off: usize| short.get(off).copied();
        assert!(find_slot_rva(&rd, "xinput", "XInputGetState").is_err());
    }
}
