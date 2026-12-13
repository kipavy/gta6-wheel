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

/// Copies `out.len()` bytes from `at` if they are readable: `ReadProcessMemory` on our own process, which fails
/// cleanly on memory that is not committed or not readable, and cannot race a free between a check and the copy.
///
/// Not a `VirtualQuery` check then a copy: `VirtualQuery` works out the size of the whole region holding `at`
/// by walking its pages, and VODKA keeps the title's memory in huge committed regions, so one query can take
/// milliseconds. Run 4: the player poller loop took 250 ms instead of 16 ms, the seat walk (about 45 reads)
/// being its only heavy work.
/// (Guard pages only sit at the bottom of thread stacks; the pointers read here are checked heap entities.)
#[cfg(windows)]
pub(crate) fn read_into(at: usize, out: &mut [u8]) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if out.is_empty() {
        return true;
    }
    if at < 0x1_0000 || at.checked_add(out.len()).map_or(true, |end| end >> 47 != 0) {
        return false;
    }
    let mut got: usize = 0;
    // SAFETY: our own process (pseudo handle), into our buffer of `out.len()` bytes; the kernel checks the source.
    let ok = unsafe {
        ReadProcessMemory(GetCurrentProcess(), at as *const _, out.as_mut_ptr().cast(), out.len(), &mut got)
    };
    ok != 0 && got == out.len()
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
