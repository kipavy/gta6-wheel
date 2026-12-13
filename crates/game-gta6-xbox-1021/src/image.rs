//! Finds the title's mapped image.
//!
//! Under VODKA the title is not at its preferred base `0x140000000` (that address holds zeros): VODKA maps it
//! as a module from its cache (`VODKA\cache\images\larp-image-<hash>.dll`), relocated, about a second after
//! our DLL loads (docs/probe-results.md). It is the loaded module whose PE header names the 1.0.2.1 build
//! (TimeDateStamp and SizeOfImage below) and that has the gearbox prologue at its RVA.

#![cfg_attr(not(windows), allow(dead_code))]

/// `IMAGE_FILE_HEADER::TimeDateStamp` of the 1.0.2.1 title image.
pub(crate) const TIME_DATE_STAMP: u32 = 1_794_606_036;
/// `IMAGE_OPTIONAL_HEADER64::SizeOfImage` of the 1.0.2.1 title image.
pub(crate) const SIZE_OF_IMAGE: u32 = 0x0b06_d000;
/// Bytes of the header read from each module.
const HEADER: usize = 0x400;

/// `(TimeDateStamp, SizeOfImage)` of a PE32+ image from its first bytes (`MZ`, `PE\0\0`, magic `0x20b`).
pub(crate) fn pe_identity(header: &[u8]) -> Option<(u32, u32)> {
    let u16_at = |at: usize| header.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |at: usize| header.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    if header.get(0..2)? != b"MZ" {
        return None;
    }
    let pe = usize::try_from(u32_at(0x3c)?).ok()?;
    if header.get(pe..pe.checked_add(4)?)? != b"PE\0\0" {
        return None;
    }
    let optional = pe.checked_add(0x18)?;
    if u16_at(optional)? != 0x20b {
        return None;
    }
    Some((u32_at(pe + 8)?, u32_at(optional + 0x38)?))
}

/// What a look at the loaded modules found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Found {
    /// No module is the 1.0.2.1 title image.
    Nothing,
    /// The title image, its gearbox prologue checked.
    Image(usize),
    /// A module with the 1.0.2.1 header whose bytes at the gearbox RVA differ (not mapped yet, or another build).
    Mismatch(usize, [u8; 8]),
}

/// The base of the mapped title image, its gearbox prologue checked.
#[cfg(windows)]
pub fn base() -> Option<usize> {
    match find() {
        Found::Image(base) => Some(base),
        _ => None,
    }
}

/// Whether `len` bytes at `at` are committed and readable (one region). Manual-6's `readable()`, also refusing
/// execute-only pages.
#[cfg(windows)]
pub(crate) fn readable(at: usize, len: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_EXECUTE, PAGE_GUARD, PAGE_NOACCESS,
    };
    // SAFETY: an all-zero MEMORY_BASIC_INFORMATION is a valid value (plain integers and pointers).
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a query of our own address space into a struct of ours, of the size given.
    let n = unsafe { VirtualQuery(at as *const _, &mut info, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) };
    n != 0
        && info.State == MEM_COMMIT
        && info.Protect & (PAGE_NOACCESS | PAGE_GUARD) == 0
        && info.Protect & 0xff != PAGE_EXECUTE
        && at.checked_add(len).is_some_and(|end| end <= (info.BaseAddress as usize).saturating_add(info.RegionSize))
}

/// Copies `out.len()` bytes from `at` if they are readable.
#[cfg(windows)]
pub(crate) fn read_into(at: usize, out: &mut [u8]) -> bool {
    if !readable(at, out.len()) {
        return false;
    }
    // SAFETY: committed and readable memory of our own process, `out.len()` bytes, into our buffer.
    unsafe { std::ptr::copy_nonoverlapping(at as *const u8, out.as_mut_ptr(), out.len()) };
    true
}

/// Looks through the loaded modules for the title image.
#[cfg(windows)]
pub(crate) fn find() -> Found {
    use crate::gearbox::{UPDATE, UPDATE_PROLOGUE};
    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::ProcessStatus::EnumProcessModules;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut mods: Vec<HMODULE> = vec![std::ptr::null_mut(); 2048];
    let mut needed: u32 = 0;
    // SAFETY: our own process (pseudo handle) and a buffer of ours, its size in bytes given.
    let ok = unsafe {
        EnumProcessModules(
            GetCurrentProcess(),
            mods.as_mut_ptr(),
            (mods.len() * std::mem::size_of::<HMODULE>()) as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return Found::Nothing;
    }
    let n = (needed as usize / std::mem::size_of::<HMODULE>()).min(mods.len());
    let mut found = Found::Nothing;
    for &module in &mods[..n] {
        let base = module as usize;
        let mut header = [0u8; HEADER];
        if !read_into(base, &mut header) || pe_identity(&header) != Some((TIME_DATE_STAMP, SIZE_OF_IMAGE)) {
            continue;
        }
        let mut code = [0u8; 8];
        if !read_into(base + UPDATE, &mut code) {
            found = Found::Mismatch(base, code);
            continue;
        }
        if code == UPDATE_PROLOGUE {
            return Found::Image(base);
        }
        found = Found::Mismatch(base, code);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(stamp: u32, size: u32) -> Vec<u8> {
        let mut h = vec![0u8; HEADER];
        h[0..2].copy_from_slice(b"MZ");
        h[0x3c..0x40].copy_from_slice(&0x100u32.to_le_bytes());
        h[0x100..0x104].copy_from_slice(b"PE\0\0");
        h[0x108..0x10c].copy_from_slice(&stamp.to_le_bytes());
        h[0x118..0x11a].copy_from_slice(&0x20bu16.to_le_bytes());
        h[0x150..0x154].copy_from_slice(&size.to_le_bytes());
        h
    }

    #[test]
    fn pe_identity_reads_the_build_and_refuses_other_bytes() {
        let h = header(TIME_DATE_STAMP, SIZE_OF_IMAGE);
        assert_eq!(pe_identity(&h), Some((TIME_DATE_STAMP, SIZE_OF_IMAGE)));
        assert_eq!(pe_identity(&vec![0u8; HEADER]), None, "zeros (0x140000000 under VODKA)");
        let mut bad = h.clone();
        bad[0x3c..0x40].copy_from_slice(&0xffff_fff0u32.to_le_bytes());
        assert_eq!(pe_identity(&bad), None, "e_lfanew past the header");
        let mut pe32 = h.clone();
        pe32[0x118..0x11a].copy_from_slice(&0x10bu16.to_le_bytes());
        assert_eq!(pe_identity(&pe32), None);
        assert_eq!(pe_identity(&h[..0x120]), None, "truncated");
    }
}
