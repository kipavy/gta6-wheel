//! Research only (`research = 1` at start): who reads the cabin wheel's transform. The hands follow the rim the mod
//! turns; the code placing them reads the `steeringwheel` bone's transform. This puts a hardware data breakpoint
//! (debug registers, every thread of the game but the poller's) on that transform for a few seconds and counts each
//! reading or writing instruction with the two nearest return addresses on its stack.
//!
//! The transform: the vehicle's skeleton is `0x144e258a0(V)` (as `vtable+0xd8` gets it); its bone `b` (the index the
//! mailbox call gives `0x14528a840`) is the 0x30-byte record at `arr + i*0x30 + slot*0x30 + 0x30`, with
//! `arr = [skel]`, `i = [skel+0x1d8]`, `slot = word [arr + i*0x60 + b*2 + 0x30]` (as `0x144ec0a70` reads it).

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const SKELETON_OF: usize = 0x04e2_58a0;
/// The mailbox call's return address (the bone rotation that turns the rim).
pub(crate) const MAILBOX_RET: usize = 0x03d0_0ca5;
const ARMED_FOR: Duration = Duration::from_secs(6);

static BASE: AtomicU64 = AtomicU64::new(0);
/// The watched addresses (0: none yet), set once on the game thread.
static ADDR: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static BONE: AtomicU32 = AtomicU32::new(u32::MAX);
/// What the address computation last saw: skeleton, array, index, slot word (for the research line).
static SEEN: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static DONE: AtomicBool = AtomicBool::new(false);
static HITS: AtomicU32 = AtomicU32::new(0);
const SLOTS: usize = 32;
/// Per slot: the instruction after the access, then the two return addresses (RVAs), and the count.
static SLOT_KEY: [[AtomicU64; 3]; SLOTS] = [const { [const { AtomicU64::new(0) }; 3] }; SLOTS];
static SLOT_N: [AtomicU32; SLOTS] = [const { AtomicU32::new(0) }; SLOTS];
static SLOT_BP: [AtomicU32; SLOTS] = [const { AtomicU32::new(0) }; SLOTS];

struct State {
    armed_at: Option<Instant>,
    note: String,
}
static STATE: Mutex<State> = Mutex::new(State { armed_at: None, note: String::new() });

/// From the bone probe, on the game thread: the player's vehicle's rim rotation (bone `bone`); the first time, the
/// transform's addresses.
pub(crate) fn rim_rotated(base: usize, v: u64, bone: u32) {
    if DONE.load(Relaxed) || ADDR[0].load(Relaxed) != 0 {
        return;
    }
    BASE.store(base as u64, Relaxed);
    BONE.store(bone, Relaxed);
    #[cfg(windows)]
    {
        // SAFETY: the game's own skeleton getter, given the live vehicle the game is rotating a bone of, on its thread.
        let skel = unsafe { std::mem::transmute::<usize, unsafe extern "win64" fn(u64) -> u64>(base + SKELETON_OF)(v) };
        SEEN[0].store(skel, Relaxed);
        if skel == 0 {
            return;
        }
        let q = |a: u64| {
            let mut b = [0u8; 8];
            crate::image::read_into(a as usize, &mut b).then(|| u64::from_le_bytes(b))
        };
        let (Some(arr), Some(i)) = (q(skel), q(skel + 0x1d8)) else { return };
        SEEN[1].store(arr, Relaxed);
        SEEN[2].store(i, Relaxed);
        // [skel+0x1d8] is the bone count n: arr holds n local transforms, n object transforms, then the slot map.
        let n = i as u32 as i32 as i64;
        if !(1..4096).contains(&n) {
            return;
        }
        let Some(w) = q(arr.wrapping_add((n * 0x60) as u64 + u64::from(bone) * 2 + 0x30)) else { return };
        SEEN[3].store(w & 0xffff, Relaxed);
        let slot = w as u16 as i16 as i64;
        if !(0..n).contains(&slot) {
            return;
        }
        ADDR[1].store(arr.wrapping_add((slot * 0x30 + 0x30) as u64), Relaxed);
        ADDR[0].store(arr.wrapping_add((n * 0x30 + slot * 0x30 + 0x30) as u64), Relaxed);
    }
}

/// The seat poller: arm once the addresses are known, disarm after [`ARMED_FOR`].
pub(crate) fn tick() {
    if DONE.load(Relaxed) || ADDR[0].load(Relaxed) == 0 {
        return;
    }
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    match st.armed_at {
        None => {
            #[cfg(windows)]
            {
                // SAFETY: the handler only touches atomics and the faulting context's debug status.
                unsafe { windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler(1, Some(handler)) };
                let n = set_all(true);
                st.note = format!("armed on {n}");
            }
            st.armed_at = Some(Instant::now());
        }
        Some(t) if t.elapsed() > ARMED_FOR => {
            #[cfg(windows)]
            {
                let n = set_all(false);
                st.note = format!("{} / disarmed on {n}", st.note);
            }
            DONE.store(true, Relaxed);
        }
        _ => {}
    }
}

/// For the research line: `watch: bone=173 at=0x… armed… hits=N [rip<-ret<-ret xN]…`.
pub(crate) fn text() -> String {
    let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = format!(
        "watch: bone={} skel={:#x} arr={:#x} i={:#x} w={:#x} at={:#x}/{:#x} {} copies={} hits={}",
        BONE.load(Relaxed) as i32,
        SEEN[0].load(Relaxed),
        SEEN[1].load(Relaxed),
        SEEN[2].load(Relaxed),
        SEEN[3].load(Relaxed),
        ADDR[0].load(Relaxed),
        ADDR[1].load(Relaxed),
        st.note,
        PATCHED.swap(0, Relaxed),
        HITS.load(Relaxed)
    );
    for i in 0..SLOTS {
        let n = SLOT_N[i].load(Relaxed);
        if n == 0 {
            break;
        }
        let k = |j: usize| SLOT_KEY[i][j].load(Relaxed);
        s.push_str(&format!(" [{:#x}<{:#x}<{:#x} d{} x{n}]", k(0), k(1), k(2), SLOT_BP[i].load(Relaxed)));
    }
    s
}

#[cfg(windows)]
fn set_all(on: bool) -> String {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::Debug::{GetThreadContext, SetThreadContext, CONTEXT};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT,
        THREAD_SET_CONTEXT, THREAD_SUSPEND_RESUME,
    };
    const CONTEXT_DEBUG_REGISTERS: u32 = 0x0010_0010;
    // Slots 0 and 1: read/write (0b11), 8 bytes (0b10), local enable.
    const MASK: u64 = 0b1111_1111 << 16 | 0b1111;
    const BITS: u64 = (0b10_11 << 16) | (0b10_11 << 20) | 0b0001;
    let a = [ADDR[0].load(Relaxed), ADDR[1].load(Relaxed)];
    let bits = if a[1] != 0 { BITS | 0b0100 } else { BITS & !(0b1111 << 20) };
    // SAFETY: plain queries of this process and thread.
    let (pid, me) = unsafe { (GetCurrentProcessId(), GetCurrentThreadId()) };
    let mut n = 0;
    let mut st = [0u32; 4];
    let mut err = 0u32;
    // SAFETY: Toolhelp and thread-context calls on this process's own threads, each suspended while its context
    // is changed; handles closed.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == INVALID_HANDLE_VALUE {
            return format!("no snapshot (error {})", windows_sys::Win32::Foundation::GetLastError());
        }
        let mut te: THREADENTRY32 = std::mem::zeroed();
        te.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut ok = Thread32First(snap, &mut te) != 0;
        while ok {
            if te.th32OwnerProcessID == pid && te.th32ThreadID != me {
                st[0] += 1;
                let h = OpenThread(THREAD_GET_CONTEXT | THREAD_SET_CONTEXT | THREAD_SUSPEND_RESUME, 0, te.th32ThreadID);
                if h.is_null() {
                    err = windows_sys::Win32::Foundation::GetLastError();
                }
                if !h.is_null() {
                    st[1] += 1;
                    if SuspendThread(h) != u32::MAX {
                        st[2] += 1;
                        let mut c: CONTEXT = std::mem::zeroed();
                        c.ContextFlags = CONTEXT_DEBUG_REGISTERS;
                        if GetThreadContext(h, &mut c) == 0 {
                            err = windows_sys::Win32::Foundation::GetLastError();
                        } else {
                            st[3] += 1;
                            c.Dr7 &= !MASK;
                            if on {
                                c.Dr0 = a[0];
                                c.Dr1 = a[1];
                                c.Dr7 |= bits;
                            }
                            c.Dr6 = 0;
                            if SetThreadContext(h, &c) != 0 {
                                n += 1;
                            } else {
                                err = windows_sys::Win32::Foundation::GetLastError();
                            }
                        }
                        ResumeThread(h);
                    }
                    CloseHandle(h);
                }
            }
            ok = Thread32Next(snap, &mut te) != 0;
        }
        CloseHandle(snap);
    }
    format!("{n} threads (seen {} opened {} suspended {} read {} error {err})", st[0], st[1], st[2], st[3])
}

/// Is `q` a return address in the image: preceded by a call?
#[cfg(windows)]
fn is_return(base: u64, q: u64) -> bool {
    if q < base + 0x1000 || q >= base + 0x0700_0000 {
        return false;
    }
    let mut b = [0u8; 7];
    if !crate::image::read_into(q as usize - 7, &mut b) {
        return false;
    }
    b[2] == 0xe8 // call rel32
        || (b[1] == 0xff && (b[2] & 0x38) == 0x10) // call [r+disp32] / [rip+disp32]
        || (b[4] == 0xff && (b[5] & 0xf8) == 0x50) // call [r+disp8]
        || (b[5] == 0xff && (b[6] & 0xf8) == 0xd0) // call r
}

#[cfg(windows)]
unsafe extern "system" fn handler(info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
    const SINGLE_STEP: i32 = 0x8000_0004_u32 as i32;
    // SAFETY: the system's exception record and context for this thread.
    unsafe {
        let rec = &*(*info).ExceptionRecord;
        let ctx = &mut *(*info).ContextRecord;
        if rec.ExceptionCode != SINGLE_STEP || ctx.Dr6 & 0b11 == 0 {
            return 0; // EXCEPTION_CONTINUE_SEARCH
        }
        let which = (ctx.Dr6 & 0b11) as u32;
        ctx.Dr6 = 0;
        HITS.fetch_add(1, Relaxed);
        let base = BASE.load(Relaxed);
        let rip = rec.ExceptionAddress as u64;
        let mut rets = [0u64; 2];
        let mut found = 0;
        for k in 0..96u64 {
            let mut b = [0u8; 8];
            if !crate::image::read_into((ctx.Rsp + k * 8) as usize, &mut b) {
                break;
            }
            let q = u64::from_le_bytes(b);
            if is_return(base, q) {
                rets[found] = q - base;
                found += 1;
                if found == 2 {
                    break;
                }
            }
        }
        let key = [rip.wrapping_sub(base), rets[0], rets[1]];
        for i in 0..SLOTS {
            let k0 = SLOT_KEY[i][0].load(Relaxed);
            if k0 == 0 {
                if SLOT_KEY[i][0].compare_exchange(0, key[0], Relaxed, Relaxed).is_ok() {
                    SLOT_KEY[i][1].store(key[1], Relaxed);
                    SLOT_KEY[i][2].store(key[2], Relaxed);
                    SLOT_BP[i].store(which, Relaxed);
                    SLOT_N[i].fetch_add(1, Relaxed);
                    break;
                }
                continue;
            }
            if k0 == key[0] && SLOT_KEY[i][1].load(Relaxed) == key[1] && SLOT_KEY[i][2].load(Relaxed) == key[2] {
                SLOT_N[i].fetch_add(1, Relaxed);
                break;
            }
        }
        -1 // EXCEPTION_CONTINUE_EXECUTION
    }
}

/// Experiment (research only): the per-frame copy of the skeleton's local transforms (memcpy `0x145f40570` called at
/// `0x144f875e2`, `rcx` the frame block, `rdx` the skeleton's array, `r8` its size). When it copies the player's
/// skeleton, the copy gets the rim's local transform frozen at its first value (the wheel centred), while the live
/// skeleton keeps turning with the wheel: on screen, a centred rim means the renderer draws the copy, and where the
/// hands go tells which one their IK reads.
const COPY_AT: usize = 0x04f8_75cd;
const COPY_CALL: usize = 0x04f8_75e2;
const COPY_TARGET: usize = 0x05f4_0570;
const COPY_CONTEXT: [u8; 0x1a] = [
    0x4c, 0x8b, 0x65, 0x00, // mov r12, [rbp]
    0x48, 0x8d, 0x55, 0x10, // lea rdx, [rbp+0x10]
    0x4c, 0x89, 0xf9, // mov rcx, r15
    0x49, 0xc1, 0xec, 0x10, // shr r12, 0x10
    0x4d, 0x21, 0xf4, // and r12, r14
    0x4d, 0x89, 0xe0, // mov r8, r12
    0xe8, 0x89, 0x8f, 0xfb, 0x00, // call 0x145f40570
];
static FROZEN: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static FROZEN_SET: AtomicBool = AtomicBool::new(false);
static PATCHED: AtomicU32 = AtomicU32::new(0);

/// Our copies' sources: a ring of leaked buffers (no thread-local storage: the DLL may be mapped without it).
const BUF_LEN: usize = (1 << 20) + 128;
static BUFS: [std::sync::atomic::AtomicPtr<u8>; 4] = [const { std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()) }; 4];
static BUF_NEXT: AtomicU32 = AtomicU32::new(0);

/// Installs the copy experiment (start, research only).
#[cfg(windows)]
pub(crate) fn install(base: usize) {
    let mut found = [0u8; COPY_CONTEXT.len()];
    if !crate::image::read_into(base + COPY_AT, &mut found) || found != COPY_CONTEXT {
        wheel_core::log::line(format!("bone watch: skeleton copy not found at base+{COPY_AT:#x}"));
        return;
    }
    // SAFETY: the image's code, the call just checked (`redirect_call` checks it again).
    match unsafe { crate::gearbox::hook::redirect_call(base + COPY_CALL, base + COPY_TARGET, copy_called) } {
        Ok(()) => wheel_core::log::line(format!("bone watch: skeleton copy hooked at base+{COPY_CALL:#x}")),
        Err(e) => wheel_core::log::line(format!("bone watch: skeleton copy not hooked ({e})")),
    }
}

/// Before the skeleton copy: for the player's skeleton, the copy is made from a buffer of ours with the rim frozen.
///
/// # Safety
/// Called by the call-site thunk with its saved registers.
#[cfg(windows)]
unsafe extern "C" fn copy_called(regs: *mut crate::gearbox::hook::Regs) {
    let a = ADDR[1].load(Relaxed);
    // SAFETY: the thunk's saved registers.
    let (src, len) = unsafe { ((*regs).rdx, (*regs).r8) };
    if a == 0 || len < 16 || len > 1 << 20 || a < src || a + 16 > src + len {
        return;
    }
    let off = (a - src) as usize;
    let mut live = [0u8; 16];
    if !crate::image::read_into(a as usize, &mut live) {
        return;
    }
    if !FROZEN_SET.load(Relaxed) {
        FROZEN[0].store(u64::from_le_bytes(live[..8].try_into().unwrap_or_default()), Relaxed);
        FROZEN[1].store(u64::from_le_bytes(live[8..].try_into().unwrap_or_default()), Relaxed);
        FROZEN_SET.store(true, Relaxed);
    }
    let slot = (BUF_NEXT.fetch_add(1, Relaxed) % 4) as usize;
    let mut p = BUFS[slot].load(Relaxed);
    if p.is_null() {
        p = Box::leak(vec![0u8; BUF_LEN].into_boxed_slice()).as_mut_ptr();
        BUFS[slot].store(p, Relaxed);
    }
    // The game's copy may use aligned loads: our data starts at the source's alignment (mod 64).
    let k = ((src as usize).wrapping_sub(p as usize)) & 63;
    // SAFETY: our leaked buffer of BUF_LEN bytes; k < 64 and len < 1 MiB.
    let data = unsafe { std::slice::from_raw_parts_mut(p.add(k), len as usize) };
    if !crate::image::read_into(src as usize, data) {
        return;
    }
    data[off..off + 8].copy_from_slice(&FROZEN[0].load(Relaxed).to_le_bytes());
    data[off + 8..off + 16].copy_from_slice(&FROZEN[1].load(Relaxed).to_le_bytes());
    // SAFETY: the thunk restores rdx from here: the copy is made from our buffer (reused four copies later).
    unsafe { (*regs).rdx = data.as_ptr() as u64 };
    PATCHED.fetch_add(1, Relaxed);
}