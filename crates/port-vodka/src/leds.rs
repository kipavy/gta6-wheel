//! Rev shift LEDs on the wheel (`shift_leds = 1`). The 250 Hz loop only stores the revs in atomics ([`update`]);
//! finding the devices and every write (which may block) happen on this module's own thread. Only devices whose USB
//! vendor and product id are listed in [`wheel_core::leds::identify`] are opened. Any failure is a log line and the
//! LEDs stay off. Protocols and their sources: see [`wheel_core::leds`].

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use wheel_core::leds::{self, Kind};
use wheel_core::log;
use windows_sys::core::GUID;
use windows_sys::Win32::Devices::Communication::{
    GetCommState, SetCommState, SetCommTimeouts, COMMTIMEOUTS, DCB,
};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
};
use windows_sys::Win32::Devices::HumanInterfaceDevice::{
    HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetHidGuid, HidD_GetPreparsedData, HidP_GetCaps,
    HIDD_ATTRIBUTES, HIDP_CAPS,
};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, WriteFile, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};

/// Revs in thousandths of the top revs; [`NOT_DRIVING`]: LEDs off.
static REVS: AtomicU32 = AtomicU32::new(NOT_DRIVING);
/// When [`REVS`] was last stored (ms since the first call).
static AT: AtomicU64 = AtomicU64::new(0);
static ENABLED: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicBool = AtomicBool::new(false);

const NOT_DRIVING: u32 = u32::MAX;
/// Revs older than this (ms) are not shown.
const STALE_MS: u64 = 500;
const EVERY: Duration = Duration::from_millis(33);
const IDLE: Duration = Duration::from_millis(250);
/// How often the devices are looked for while driving with none open.
const SCAN: Duration = Duration::from_secs(5);
/// Not driving this long: the devices are closed (a serial port is exclusive: the vendor's app can have it back).
const RELEASE: Duration = Duration::from_secs(5);
/// Unchanged lit LEDs are sent again this often.
const RESEND: Duration = Duration::from_secs(1);
/// `GUID_DEVINTERFACE_COMPORT`.
const COM_PORTS: GUID = GUID::from_u128(0x86e0d1e0_8089_11d0_9ce4_08003e301f73);

/// From the runtime loop, every tick: the setting, and the revs as a share of the top revs (None: not driving a car
/// with known revs, or the game is not in front). Never blocks.
pub fn update(enabled: bool, revs: Option<f32>, now_ms: u64) {
    ENABLED.store(enabled, Relaxed);
    if !enabled {
        return;
    }
    let v = match revs.filter(|r| r.is_finite()) {
        Some(r) => (r.clamp(0.0, 2.0) * 1000.0).round() as u32,
        None => NOT_DRIVING,
    };
    REVS.store(v, Relaxed);
    AT.store(now_ms, Relaxed);
    if !STARTED.load(Relaxed) && !STARTED.swap(true, Relaxed) {
        let t0 = Instant::now();
        let spawned = std::thread::Builder::new().name("gta6_wheel leds".into()).spawn(move || run(t0, now_ms));
        if let Err(e) = spawned {
            log::line(format!("leds: thread not started ({e}); no shift LEDs"));
        }
    }
}

/// An open, identified device.
struct Device {
    kind: Kind,
    handle: HANDLE,
    /// The mask last written, and when.
    sent: Option<(u16, Instant)>,
}

impl Device {
    fn send(&mut self, mask: u16) -> Result<(), u32> {
        match self.kind {
            Kind::Logitech(_) => write(self.handle, &leds::logitech_report(mask))?,
            Kind::Moza(_) => {
                for m in leds::moza_messages(mask) {
                    write(self.handle, &m)?;
                }
            }
        }
        self.sent = Some((mask, Instant::now()));
        Ok(())
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        if self.sent.is_some_and(|(m, _)| m != 0) {
            let _ = self.send(0);
        }
        // SAFETY: our own open handle, closed once.
        unsafe { CloseHandle(self.handle) };
    }
}

fn write(h: HANDLE, bytes: &[u8]) -> Result<(), u32> {
    let mut n = 0u32;
    // SAFETY: an open handle of ours; `bytes` and `n` are valid for the call (synchronous handle).
    let ok = unsafe { WriteFile(h, bytes.as_ptr(), bytes.len() as u32, &mut n, core::ptr::null_mut()) };
    if ok == 0 {
        // SAFETY: plain query.
        return Err(unsafe { GetLastError() });
    }
    if n as usize != bytes.len() {
        return Err(0);
    }
    Ok(())
}

fn run(t0: Instant, t0_ms: u64) {
    let mut devices: Vec<Device> = Vec::new();
    let mut next_scan = Instant::now();
    let mut idle_since: Option<Instant> = None;
    // Told once until something changes: no device, a failing write.
    let mut told_none = false;
    let mut told_failure = false;
    loop {
        if !ENABLED.load(Relaxed) {
            devices.clear();
            (told_none, told_failure) = (false, false);
            std::thread::sleep(IDLE);
            continue;
        }
        let now = Instant::now();
        let now_ms = t0_ms + now.duration_since(t0).as_millis() as u64;
        let v = REVS.load(Relaxed);
        let fresh = now_ms.saturating_sub(AT.load(Relaxed)) < STALE_MS;
        let revs = (v != NOT_DRIVING && fresh).then_some(v as f32 / 1000.0);
        if revs.is_some() {
            idle_since = None;
            if devices.is_empty() && now >= next_scan {
                next_scan = now + SCAN;
                devices = scan(!told_none);
                if devices.is_empty() && !told_none {
                    told_none = true;
                    log::line("leds: no supported wheel available (Logitech G27, G29, G923 in PC mode, or a MOZA base with Pit House closed); looking again while you drive");
                }
                for d in &devices {
                    told_none = false;
                    log::line(format!("leds: shift LEDs on {}", d.kind.name()));
                }
            }
        } else if now.duration_since(*idle_since.get_or_insert(now)) >= RELEASE {
            devices.clear();
        }
        devices.retain_mut(|d| {
            let mask = leds::mask(revs, d.kind.leds(), now_ms);
            let due = match d.sent {
                None => mask != 0,
                Some((m, at)) => m != mask || (mask != 0 && at.elapsed() >= RESEND),
            };
            if !due {
                return true;
            }
            match d.send(mask) {
                Ok(()) => {
                    told_failure = false;
                    true
                }
                Err(e) => {
                    if !std::mem::replace(&mut told_failure, true) {
                        log::line(format!("leds: {} not written (error {e}); trying again later", d.kind.name()));
                    }
                    d.sent = None;
                    false
                }
            }
        });
        std::thread::sleep(if devices.is_empty() { IDLE } else { EVERY });
    }
}

/// The paths of the present device interfaces of class `guid`.
fn interfaces(guid: &GUID) -> Vec<Vec<u16>> {
    let mut out = Vec::new();
    // SAFETY: SetupAPI enumeration with valid structures of the declared sizes; the detail buffer is as large as
    // SetupAPI asked for and aligned for its u32 header; the list is destroyed once.
    unsafe {
        let set = SetupDiGetClassDevsW(guid, core::ptr::null(), core::ptr::null_mut(), DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
        if set as isize == -1 {
            return out;
        }
        for index in 0..1024u32 {
            let mut data: SP_DEVICE_INTERFACE_DATA = core::mem::zeroed();
            data.cbSize = core::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
            if SetupDiEnumDeviceInterfaces(set, core::ptr::null(), guid, index, &mut data) == 0 {
                break;
            }
            let mut need = 0u32;
            SetupDiGetDeviceInterfaceDetailW(set, &data, core::ptr::null_mut(), 0, &mut need, core::ptr::null_mut());
            if !(8..=8192).contains(&need) {
                continue;
            }
            let mut buf = vec![0u32; (need as usize).div_ceil(4)];
            let detail = buf.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
            (*detail).cbSize = core::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(set, &data, detail, need, core::ptr::null_mut(), core::ptr::null_mut()) == 0 {
                continue;
            }
            // The path starts after the u32 size field.
            let chars = core::slice::from_raw_parts(buf.as_ptr().add(1).cast::<u16>(), (need as usize - 4) / 2);
            let len = chars.iter().position(|&c| c == 0).unwrap_or(chars.len());
            let mut path = chars.get(..len).unwrap_or_default().to_vec();
            path.push(0);
            out.push(path);
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    out
}

fn identify(path: &[u16]) -> Option<(Kind, u16, u16)> {
    let (vid, pid) = leds::ids_in_path(&String::from_utf16_lossy(path))?;
    Some((leds::identify(vid, pid)?, vid, pid))
}

fn open(path: &[u16], access: u32, share: u32) -> Result<HANDLE, u32> {
    // SAFETY: `path` is NUL-terminated; no security attributes or template.
    let h = unsafe { CreateFileW(path.as_ptr(), access, share, core::ptr::null(), OPEN_EXISTING, 0, core::ptr::null_mut()) };
    if h == INVALID_HANDLE_VALUE {
        // SAFETY: plain query.
        Err(unsafe { GetLastError() })
    } else {
        Ok(h)
    }
}

/// Whether the open HID device confirms the ids from its path and takes 8-byte output reports (id + lg4ff's 7).
fn takes_lg4ff_report(h: HANDLE, vid: u16, pid: u16) -> bool {
    // SAFETY: an open HID handle and valid out structures; the preparsed data is freed once.
    unsafe {
        let mut at: HIDD_ATTRIBUTES = core::mem::zeroed();
        at.Size = core::mem::size_of::<HIDD_ATTRIBUTES>() as u32;
        if HidD_GetAttributes(h, &mut at) == 0 || (at.VendorID, at.ProductID) != (vid, pid) {
            return false;
        }
        let mut pp = core::mem::zeroed();
        if HidD_GetPreparsedData(h, &mut pp) == 0 {
            return false;
        }
        let mut caps: HIDP_CAPS = core::mem::zeroed();
        let ok = HidP_GetCaps(pp, &mut caps) == 0x0011_0000 && caps.OutputReportByteLength == 8;
        HidD_FreePreparsedData(pp);
        ok
    }
}

/// Opens every supported device present. `tell`: log a serial port that cannot be opened.
fn scan(tell: bool) -> Vec<Device> {
    let mut found = Vec::new();
    // SAFETY: a zeroed GUID is a valid out value.
    let mut hid: GUID = unsafe { core::mem::zeroed() };
    // SAFETY: valid out pointer.
    unsafe { HidD_GetHidGuid(&mut hid) };
    for path in interfaces(&hid) {
        let Some((kind @ Kind::Logitech(_), vid, pid)) = identify(&path) else { continue };
        let Ok(handle) = open(&path, GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE) else { continue };
        if takes_lg4ff_report(handle, vid, pid) {
            found.push(Device { kind, handle, sent: None });
        } else {
            // SAFETY: our handle, not kept.
            unsafe { CloseHandle(handle) };
        }
    }
    for path in interfaces(&COM_PORTS) {
        let Some((kind @ Kind::Moza(_), _, _)) = identify(&path) else { continue };
        let handle = match open(&path, GENERIC_READ | GENERIC_WRITE, 0) {
            Ok(h) => h,
            Err(e) => {
                if tell {
                    log::line(format!("leds: {} serial port not opened (error {e}): close MOZA Pit House while playing", kind.name()));
                }
                continue;
            }
        };
        // SAFETY: our open port and valid structures. 115200 8N1, DTR and RTS on, writes give up after 15 ms.
        unsafe {
            let mut dcb: DCB = core::mem::zeroed();
            dcb.DCBlength = core::mem::size_of::<DCB>() as u32;
            if GetCommState(handle, &mut dcb) != 0 {
                dcb.BaudRate = 115_200;
                dcb.ByteSize = 8;
                dcb.Parity = 0;
                dcb.StopBits = 0;
                // fDtrControl (bits 4-5) and fRtsControl (bits 12-13) = enable.
                dcb._bitfield = (dcb._bitfield & !((3 << 4) | (3 << 12))) | (1 << 4) | (1 << 12);
                SetCommState(handle, &dcb);
            }
            let to = COMMTIMEOUTS {
                ReadIntervalTimeout: u32::MAX,
                ReadTotalTimeoutMultiplier: 0,
                ReadTotalTimeoutConstant: 0,
                WriteTotalTimeoutMultiplier: 0,
                WriteTotalTimeoutConstant: 15,
            };
            SetCommTimeouts(handle, &to);
        }
        found.push(Device { kind, handle, sent: None });
    }
    found
}
