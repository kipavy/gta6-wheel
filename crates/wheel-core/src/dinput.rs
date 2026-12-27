//! DirectInput wheel: device discovery, polling, force-feedback effects, probe logging.
//!
//! `pick`, `choose` and `Probe` are pure and platform-independent; the device itself
//! (`Wheel`) only exists on Windows.

use crate::types::RawWheel;

/// One attached game controller, as seen by discovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dev {
    /// Product name.
    pub name: String,
    /// Reports force feedback.
    pub ffb: bool,
    /// USB vendor and product ids.
    pub vidpid: (u16, u16),
}

/// `VID_xxxx&PID_xxxx` (case-insensitive, 4 hex digits each).
fn parse_vidpid(s: &str) -> Option<(u16, u16)> {
    let u = s.to_ascii_uppercase();
    let (v, p) = u.strip_prefix("VID_")?.split_once("&PID_")?;
    let hex4 = |h: &str| {
        (h.len() == 4 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| u16::from_str_radix(h, 16).ok())
            .flatten()
    };
    Some((hex4(v)?, hex4(p)?))
}

/// The device to open: `wanted` as `VID_xxxx&PID_xxxx` or a product-name substring
/// (case-insensitive); empty → the first force-feedback device that is not an Xbox pad.
pub fn pick(devs: &[Dev], wanted: &str) -> Option<usize> {
    let wanted = wanted.trim();
    if wanted.is_empty() {
        return devs.iter().position(|d| d.ffb && !is_xbox_pad(&d.name));
    }
    if let Some(id) = parse_vidpid(wanted) {
        return devs.iter().position(|d| d.vidpid == id);
    }
    let w = wanted.to_lowercase();
    devs.iter().position(|d| d.name.to_lowercase().contains(&w))
}

/// What discovery opens: the wheel, or (probe mode only) a controller opened for input logging only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// The wheel ([`pick`]): its input drives the car, its effects are created.
    Wheel(usize),
    /// Probe mode found no wheel ([`pick`] none, e.g. DirectInput does not flag the wheel's force feedback): the
    /// first game controller that is not an Xbox/XInput pad, opened only so the probe logs its axes and buttons.
    /// Never used as the wheel, no effects.
    ProbeOnly(usize),
}

/// The device discovery opens: [`pick`]'s, else with `probe` on the first non-Xbox, non-XInput controller.
pub fn choose(devs: &[Dev], wanted: &str, probe: bool) -> Option<Choice> {
    if let Some(i) = pick(devs, wanted) {
        return Some(Choice::Wheel(i));
    }
    if !probe {
        return None;
    }
    devs.iter().position(|d| !is_xbox_pad(&d.name)).map(Choice::ProbeOnly)
}

/// An Xbox / XInput pad, by its product name (case-insensitive).
fn is_xbox_pad(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("xbox") || n.contains("xinput")
}

const AXIS_NAMES: [&str; 8] = ["X", "Y", "Z", "Rx", "Ry", "Rz", "Slider0", "Slider1"];

fn pov_text(p: Option<u16>) -> String {
    p.map_or_else(|| "centre".to_owned(), |v| v.to_string())
}

/// One line per button or hat that differs between `a` and `b`.
fn buttons_diff(a: &RawWheel, b: &RawWheel, out: &mut Vec<String>) {
    let changed = a.buttons ^ b.buttons;
    for bit in 0..128u32 {
        if (changed >> bit) & 1 != 0 {
            let on = (b.buttons >> bit) & 1 != 0;
            out.push(format!("button {}: {}", bit + 1, if on { "on" } else { "off" }));
        }
    }
    if a.pov != b.pov {
        out.push(format!("pov: {} -> {}", pov_text(a.pov), pov_text(b.pov)));
    }
}

/// Full state, for the first probe line after opening.
fn probe_state(r: &RawWheel) -> String {
    format!("axes {:?} buttons {:#x} pov {}", r.axes, r.buttons, pov_text(r.pov))
}

/// The probe logs an axis only when it has moved more than this (about 2% of 0..65535) from the value last logged
/// for it: a 1-count jitter at 250 Hz would flood the log.
pub const PROBE_AXIS_STEP: i64 = 1300;
/// Every this long (ms) while probing, one summary line per axis (rest, min, max).
pub const PROBE_SUMMARY_MS: u64 = 5000;

/// Probe-mode logging for one opened device: the lines (without the `probe: ` prefix) for each read.
#[derive(Debug, Default)]
pub struct Probe {
    /// The previous read (None: nothing read yet).
    prev: Option<RawWheel>,
    /// Per axis: the value last logged, the first value read (rest), the extremes seen.
    logged: [i32; 8],
    rest: [i32; 8],
    min: [i32; 8],
    max: [i32; 8],
    next_summary_ms: u64,
}

impl Probe {
    /// The lines for one read at `now_ms`: the full state on the first read; then an axis that moved more than
    /// [`PROBE_AXIS_STEP`] from its last logged value, each button and hat change, and every [`PROBE_SUMMARY_MS`]
    /// one summary line per axis.
    pub fn update(&mut self, raw: &RawWheel, now_ms: u64) -> Vec<String> {
        let Some(prev) = self.prev.replace(*raw) else {
            self.logged = raw.axes;
            self.rest = raw.axes;
            self.min = raw.axes;
            self.max = raw.axes;
            self.next_summary_ms = now_ms.saturating_add(PROBE_SUMMARY_MS);
            return vec![probe_state(raw)];
        };
        let mut out = Vec::new();
        for (i, &y) in raw.axes.iter().enumerate() {
            self.min[i] = self.min[i].min(y);
            self.max[i] = self.max[i].max(y);
            let x = self.logged[i];
            if (i64::from(y) - i64::from(x)).abs() > PROBE_AXIS_STEP {
                out.push(format!("axis {i} {}: {x} -> {y}", AXIS_NAMES[i]));
                self.logged[i] = y;
            }
        }
        buttons_diff(&prev, raw, &mut out);
        if now_ms >= self.next_summary_ms {
            out.extend(self.summary());
            self.next_summary_ms = now_ms.saturating_add(PROBE_SUMMARY_MS);
        }
        out
    }

    /// One line per axis: its first value read (rest) and the extremes seen.
    fn summary(&self) -> Vec<String> {
        (0..8)
            .map(|i| {
                format!(
                    "axis {i} {} summary: rest {} min {} max {}",
                    AXIS_NAMES[i], self.rest[i], self.min[i], self.max[i]
                )
            })
            .collect()
    }

    /// Probing ends (turned off, device gone): the summary lines if anything was read, then from scratch.
    pub fn finish(&mut self) -> Vec<String> {
        if self.prev.is_none() {
            return Vec::new();
        }
        let out = self.summary();
        *self = Probe::default();
        out
    }

    /// Something has been read since the start (or the last [`Probe::finish`]).
    pub fn active(&self) -> bool {
        self.prev.is_some()
    }
}

#[cfg(windows)]
pub use win::{Aux, Scanner, Wheel, HWND};

#[cfg(windows)]
mod win {
    use super::{choose, is_xbox_pad, pick, Choice, Dev, Probe};
    use crate::bind::Source;
    use crate::devices::{note_moved, pick_aux, rest_unmoved, Extra};
    use crate::ffb::{shake_period, Paced, DEFAULT_SHAKE_PERIOD_US};
    use crate::log;
    use crate::settings::{Axis, AxisMap, Settings};
    use crate::types::{Effects, RawWheel};
    use std::ffi::c_void;
    use std::mem::{offset_of, size_of};
    use std::time::{Duration, Instant};
    use windows::core::{Error, Interface, BOOL, GUID, HRESULT, PCWSTR};
    use windows::Win32::Devices::HumanInterfaceDevice::{
        DirectInput8Create, IDirectInput8W, IDirectInputDevice8W, IDirectInputEffect, DI8DEVCLASS_GAMECTRL,
        DICONDITION, DICONSTANTFORCE, DIDATAFORMAT, DIDC_FORCEFEEDBACK, DIDEVCAPS, DIDEVICEINSTANCEW, DIDFT_ANYINSTANCE, DIDFT_AXIS,
        DIDFT_BUTTON, DIDFT_POV, DIDF_ABSAXIS, DIDOI_ASPECTPOSITION, DIEB_NOTRIGGER, DIEDFL_ATTACHEDONLY,
        DIEDFL_FORCEFEEDBACK, DIEFFECT, DIEFF_CARTESIAN, DIEFF_OBJECTOFFSETS, DIENUM_CONTINUE, DIEP_TYPESPECIFICPARAMS,
        DIERR_INPUTLOST, DIERR_NOTACQUIRED, DIERR_UNPLUGGED, DIJOYSTATE2, DIOBJECTDATAFORMAT, DIPERIODIC,
        DIPH_BYOFFSET, DIPH_DEVICE, DIPROPAUTOCENTER_OFF, DIPROPDWORD, DIPROPHEADER, DIPROPRANGE, DISCL_BACKGROUND,
        DISCL_EXCLUSIVE, DISCL_FOREGROUND, DISCL_NONEXCLUSIVE, GUID_ConstantForce, GUID_Damper, GUID_POV, GUID_RxAxis, GUID_RyAxis, GUID_RzAxis, GUID_Sine,
        GUID_Slider, GUID_Spring, GUID_XAxis, GUID_YAxis, GUID_ZAxis,
    };
    pub use windows::Win32::Foundation::HWND;
    use windows::Win32::Foundation::{E_FAIL, HINSTANCE};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;

    /// Discovery retry period.
    const RETRY: Duration = Duration::from_secs(3);
    /// A device that keeps failing (reacquire not helping) this long is dropped.
    const LOST_AFTER: Duration = Duration::from_secs(3);
    /// `DIDFT_OPTIONAL` (not exported by the `windows` crate).
    const DIDFT_OPTIONAL: u32 = 0x8000_0000;
    /// `MAKEDIPROP(4)` and `MAKEDIPROP(9)`: DirectInput's predefined properties are small
    /// integers cast to `const GUID*`. The crate's `DIPROP_RANGE`/`DIPROP_AUTOCENTER` are GUID
    /// *values*, and a pointer to them is not what DirectInput expects.
    const PROP_RANGE: usize = 4;
    const PROP_AUTOCENTER: usize = 9;
    const INFINITE: u32 = u32::MAX;
    const NOMINAL_MAX: u32 = 10_000;
    const NO_WHEEL: &str = "no wheel (retrying every 3 s)";

    fn prop(id: usize) -> *const GUID {
        std::ptr::without_provenance(id)
    }

    /// Offsets in `DIJOYSTATE2` of X Y Z Rx Ry Rz Slider0 Slider1 (same order as `RawWheel::axes`).
    fn axis_offsets() -> [u32; 8] {
        let s = offset_of!(DIJOYSTATE2, rglSlider);
        [
            offset_of!(DIJOYSTATE2, lX),
            offset_of!(DIJOYSTATE2, lY),
            offset_of!(DIJOYSTATE2, lZ),
            offset_of!(DIJOYSTATE2, lRx),
            offset_of!(DIJOYSTATE2, lRy),
            offset_of!(DIJOYSTATE2, lRz),
            s,
            s + 4,
        ]
        .map(|o| o as u32)
    }

    fn is_lost(code: HRESULT) -> bool {
        code == DIERR_INPUTLOST || code == DIERR_NOTACQUIRED
    }

    fn wide(s: &[u16]) -> String {
        let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
        String::from_utf16_lossy(&s[..end])
    }

    struct Found {
        guid: GUID,
        dev: Dev,
    }

    unsafe extern "system" fn collect(inst: *mut DIDEVICEINSTANCEW, out: *mut c_void) -> BOOL {
        // SAFETY: DirectInput passes a valid instance for the duration of the callback, and
        // `out` is the `Vec<Found>` given to `EnumDevices` by `enumerate`, alive and not otherwise
        // borrowed while `EnumDevices` runs. Null pointers are skipped.
        let (inst, out) = unsafe { (inst.as_ref(), out.cast::<Vec<Found>>().as_mut()) };
        if let (Some(inst), Some(out)) = (inst, out) {
            let p = inst.guidProduct.data1;
            out.push(Found {
                guid: inst.guidInstance,
                dev: Dev {
                    name: wide(&inst.tszProductName),
                    ffb: false,
                    vidpid: ((p & 0xFFFF) as u16, (p >> 16) as u16),
                },
            });
        }
        BOOL(DIENUM_CONTINUE as i32)
    }

    fn enum_into(di: &IDirectInput8W, flags: u32) -> windows::core::Result<Vec<Found>> {
        let mut list: Vec<Found> = Vec::new();
        // SAFETY: `collect` only writes into `list`, which outlives this synchronous call.
        unsafe {
            di.EnumDevices(DI8DEVCLASS_GAMECTRL, Some(collect), (&mut list as *mut Vec<Found>).cast(), flags)?;
        }
        Ok(list)
    }

    /// Attached game controllers, with their force-feedback flag.
    fn enumerate(di: &IDirectInput8W) -> windows::core::Result<Vec<Found>> {
        let mut all = enum_into(di, DIEDFL_ATTACHEDONLY)?;
        let ff = enum_into(di, DIEDFL_ATTACHEDONLY | DIEDFL_FORCEFEEDBACK).unwrap_or_default();
        for f in &mut all {
            f.dev.ffb = ff.iter().any(|g| g.guid == f.guid);
        }
        Ok(all)
    }

    fn create_di() -> windows::core::Result<IDirectInput8W> {
        // SAFETY: a null name asks for the process executable's handle; no pointer is retained.
        let module = unsafe { GetModuleHandleW(PCWSTR::null())? };
        let mut raw: *mut c_void = std::ptr::null_mut();
        // SAFETY: valid instance handle, DirectInput 8 version, the interface's IID and a live out pointer.
        unsafe { DirectInput8Create(HINSTANCE(module.0), 0x0800, &IDirectInput8W::IID, &mut raw, None)? };
        if raw.is_null() {
            return Err(Error::from(E_FAIL));
        }
        // SAFETY: on success `raw` is an owned IDirectInput8W reference, handed over to the wrapper.
        Ok(unsafe { IDirectInput8W::from_raw(raw) })
    }

    /// The `c_dfDIJoystick2` equivalent: axes, sliders, 4 POVs and 128 buttons into a `DIJOYSTATE2`.
    fn set_format(device: &IDirectInputDevice8W) -> windows::core::Result<()> {
        let axis_guids = [
            GUID_XAxis, GUID_YAxis, GUID_ZAxis, GUID_RxAxis, GUID_RyAxis, GUID_RzAxis, GUID_Slider, GUID_Slider,
        ];
        let pov_guid = GUID_POV;
        let pov_ofs = offset_of!(DIJOYSTATE2, rgdwPOV) as u32;
        let btn_ofs = offset_of!(DIJOYSTATE2, rgbButtons) as u32;
        let mut objs: Vec<DIOBJECTDATAFORMAT> = Vec::with_capacity(8 + 4 + 128);
        for (g, ofs) in axis_guids.iter().zip(axis_offsets()) {
            objs.push(DIOBJECTDATAFORMAT {
                pguid: g,
                dwOfs: ofs,
                dwType: DIDFT_OPTIONAL | DIDFT_AXIS | DIDFT_ANYINSTANCE,
                dwFlags: DIDOI_ASPECTPOSITION,
            });
        }
        for i in 0..4 {
            objs.push(DIOBJECTDATAFORMAT {
                pguid: &pov_guid,
                dwOfs: pov_ofs + 4 * i,
                dwType: DIDFT_OPTIONAL | DIDFT_POV | DIDFT_ANYINSTANCE,
                dwFlags: 0,
            });
        }
        for i in 0..128 {
            objs.push(DIOBJECTDATAFORMAT {
                pguid: std::ptr::null(),
                dwOfs: btn_ofs + i,
                dwType: DIDFT_OPTIONAL | DIDFT_BUTTON | DIDFT_ANYINSTANCE,
                dwFlags: 0,
            });
        }
        let mut fmt = DIDATAFORMAT {
            dwSize: size_of::<DIDATAFORMAT>() as u32,
            dwObjSize: size_of::<DIOBJECTDATAFORMAT>() as u32,
            dwFlags: DIDF_ABSAXIS,
            dwDataSize: size_of::<DIJOYSTATE2>() as u32,
            dwNumObjs: objs.len() as u32,
            rgodf: objs.as_mut_ptr(),
        };
        // SAFETY: `fmt`, `objs` and the GUIDs they point to live through the call; DirectInput
        // copies the format.
        unsafe { device.SetDataFormat(&mut fmt) }
    }

    fn condition(coeff: i32, sat: u32) -> DICONDITION {
        let k = coeff.clamp(-(NOMINAL_MAX as i32), NOMINAL_MAX as i32);
        let sat = sat.min(NOMINAL_MAX);
        DICONDITION {
            lOffset: 0,
            lPositiveCoefficient: k,
            lNegativeCoefficient: k,
            dwPositiveSaturation: sat,
            dwNegativeSaturation: sat,
            lDeadBand: 0,
        }
    }

    fn periodic(magnitude: u32, period_us: u32) -> DIPERIODIC {
        DIPERIODIC { dwMagnitude: magnitude.min(NOMINAL_MAX), lOffset: 0, dwPhase: 0, dwPeriod: period_us.max(1) }
    }

    /// One infinite effect on the steering axis (`axis_ofs`, an offset in our data format).
    fn create_effect(
        device: &IDirectInputDevice8W,
        kind: &GUID,
        axis_ofs: u32,
        params: *mut c_void,
        size: u32,
    ) -> windows::core::Result<IDirectInputEffect> {
        let mut axes = [axis_ofs];
        let mut direction = [0i32];
        let mut eff = DIEFFECT {
            dwSize: size_of::<DIEFFECT>() as u32,
            dwFlags: DIEFF_CARTESIAN | DIEFF_OBJECTOFFSETS,
            dwDuration: INFINITE,
            dwGain: NOMINAL_MAX,
            dwTriggerButton: DIEB_NOTRIGGER,
            cAxes: 1,
            rgdwAxes: axes.as_mut_ptr(),
            rglDirection: direction.as_mut_ptr(),
            cbTypeSpecificParams: size,
            lpvTypeSpecificParams: params,
            ..Default::default()
        };
        let mut out = None;
        // SAFETY: a complete DIEFFECT whose pointers (axes, direction, params) live through the call.
        unsafe { device.CreateEffect(kind, &mut eff, &mut out, None)? };
        out.ok_or_else(|| Error::from(E_FAIL))
    }

    fn set_params<T>(fx: &IDirectInputEffect, params: &mut T) -> windows::core::Result<()> {
        let mut eff = DIEFFECT {
            dwSize: size_of::<DIEFFECT>() as u32,
            cbTypeSpecificParams: size_of::<T>() as u32,
            lpvTypeSpecificParams: (params as *mut T).cast(),
            ..Default::default()
        };
        // SAFETY: `eff` and `params` live through the call; only the type-specific block is read.
        unsafe { fx.SetParameters(&mut eff, DIEP_TYPESPECIFICPARAMS) }
    }

    /// The constant-force "created" line is logged once per session, not on every device reopen.
    static CONSTANT_TOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// "Second periodic effect created / refused" is logged once per session.
    static ROAD_TOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static ROAD_REFUSED_TOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    fn road_refused(what: &str, e: &Error) {
        if !ROAD_REFUSED_TOLD.swap(true, std::sync::atomic::Ordering::Relaxed) {
            log::line(format!("ffb: second sine effect {what} ({e}): the road texture shares the vibration effect"));
        }
    }

    /// The force-feedback effects (each one optional: a device may refuse one).
    struct Fx {
        spring: Option<IDirectInputEffect>,
        damper: Option<IDirectInputEffect>,
        shake: Option<IDirectInputEffect>,
        /// Per effect: the value last accepted and when it was last sent (each one paced on its own, so a refused
        /// effect does not make the others resend).
        spring_sent: Paced<(i32, u32)>,
        damper_sent: Paced<i32>,
        shake_sent: Paced<(u32, u32)>,
        /// The last sine period sent: kept while the magnitude is 0.
        shake_period: u32,
        /// The constant force (impacts): created at zero the first time a jolt needs it (never with `impacts = 0`,
        /// so the device sees exactly the phase-1 effects then), tried once per opened device; paced like the others.
        constant: Option<IDirectInputEffect>,
        constant_tried: bool,
        constant_sent: Paced<i32>,
        /// The road texture's own sine: created the first time it is wanted (never with `road_feel = 0`), tried once
        /// per opened device; None with `road_tried`: the device refused it, the texture shares `shake`.
        road: Option<IDirectInputEffect>,
        road_tried: bool,
        road_sent: Paced<(u32, u32)>,
        road_period: u32,
        /// The steering axis the effects are on (an offset in our data format).
        axis_ofs: u32,
        /// Time origin of the pacing.
        epoch: Instant,
    }

    impl Fx {
        fn all(&self) -> impl Iterator<Item = &IDirectInputEffect> {
            self.spring.iter().chain(self.damper.iter()).chain(self.shake.iter()).chain(self.constant.iter()).chain(self.road.iter())
        }

        /// Whether the road texture has its own effect, creating it (at zero) and starting it the first time it is
        /// `wanted`. The constant force is created first: on a device short of effect slots it matters more.
        fn road(&mut self, device: &IDirectInputDevice8W, wanted: bool) -> bool {
            if wanted && !self.road_tried && self.shake.is_some() {
                self.constant(device);
                let mut p = periodic(0, DEFAULT_SHAKE_PERIOD_US);
                let size = size_of::<DIPERIODIC>() as u32;
                let made = create_effect(device, &GUID_Sine, self.axis_ofs, (&mut p as *mut DIPERIODIC).cast(), size)
                    // SAFETY: an effect of our device, which is acquired (checked by the caller). A device out of
                    // slots may only say so here.
                    .and_then(|e| unsafe { e.Start(1, 0) }.map(|()| e));
                match made {
                    Ok(e) => {
                        self.road_tried = true;
                        self.road_sent.reset();
                        self.road = Some(e);
                        if !ROAD_TOLD.swap(true, std::sync::atomic::Ordering::Relaxed) {
                            log::line("ffb: second sine effect created: the road texture has its own vibration effect");
                        }
                    }
                    // Focus lost this instant: tried again once reacquired.
                    Err(e) if is_lost(e.code()) => {}
                    Err(e) => {
                        self.road_tried = true;
                        road_refused("refused", &e);
                    }
                }
            }
            self.road.is_some()
        }

        /// The constant-force effect, created (at zero) and started the first time it is needed.
        fn constant(&mut self, device: &IDirectInputDevice8W) -> Option<&IDirectInputEffect> {
            if self.constant.is_none() && !self.constant_tried {
                self.constant_tried = true;
                let mut c = DICONSTANTFORCE { lMagnitude: 0 };
                let size = size_of::<DICONSTANTFORCE>() as u32;
                match create_effect(device, &GUID_ConstantForce, self.axis_ofs, (&mut c as *mut DICONSTANTFORCE).cast(), size) {
                    Ok(e) => {
                        // SAFETY: an effect of our device, which is acquired (only called from `apply`).
                        let _ = unsafe { e.Start(1, 0) };
                        self.constant_sent.reset();
                        self.constant = Some(e);
                        if !CONSTANT_TOLD.swap(true, std::sync::atomic::Ordering::Relaxed) {
                            log::line(
                                "ffb: constant force effect created (impacts): a hit on the car's left should kick the wheel \
                                 right; if it kicks toward the hit, set impact_strength negative",
                            );
                        }
                    }
                    Err(e) => log::line(format!("ffb: constant force effect not created ({e}): no impact jolts")),
                }
            }
            self.constant.as_ref()
        }

        fn start(&mut self) {
            // SAFETY: an effect of our device, which has just been acquired.
            if let Some(Err(e)) = self.road.as_ref().map(|x| unsafe { x.Start(1, 0) }) {
                if !is_lost(e.code()) {
                    self.road = None;
                    road_refused("not restarted", &e);
                }
            }
            for e in self.all() {
                // SAFETY: an effect of our device, which has just been acquired.
                let _ = unsafe { e.Start(1, 0) };
            }
            self.road_sent.reset();
            self.spring_sent.reset();
            self.damper_sent.reset();
            self.shake_sent.reset();
            self.constant_sent.reset();
        }

        fn stop(&self) {
            for e in self.all() {
                // SAFETY: an effect of our device; stopping an idle effect is harmless.
                let _ = unsafe { e.Stop() };
            }
        }
    }

    /// Spring (centre 0), damper and sine, all at zero force.
    fn create_fx(device: &IDirectInputDevice8W, axis_ofs: u32) -> Fx {
        let make = |kind: &GUID, what: &str, params: *mut c_void, size: usize| {
            match create_effect(device, kind, axis_ofs, params, size as u32) {
                Ok(e) => Some(e),
                Err(e) => {
                    log::line(format!("ffb: {what} effect not created ({e})"));
                    None
                }
            }
        };
        let mut c = condition(0, 0);
        let spring = make(&GUID_Spring, "spring", (&mut c as *mut DICONDITION).cast(), size_of::<DICONDITION>());
        let mut c = condition(0, NOMINAL_MAX);
        let damper = make(&GUID_Damper, "damper", (&mut c as *mut DICONDITION).cast(), size_of::<DICONDITION>());
        let mut p = periodic(0, DEFAULT_SHAKE_PERIOD_US);
        let shake = make(&GUID_Sine, "sine", (&mut p as *mut DIPERIODIC).cast(), size_of::<DIPERIODIC>());
        Fx {
            spring,
            damper,
            shake,
            spring_sent: Paced::default(),
            damper_sent: Paced::default(),
            shake_sent: Paced::default(),
            shake_period: DEFAULT_SHAKE_PERIOD_US,
            constant: None,
            constant_tried: false,
            constant_sent: Paced::default(),
            road: None,
            road_tried: false,
            road_sent: Paced::default(),
            road_period: DEFAULT_SHAKE_PERIOD_US,
            axis_ofs,
            epoch: Instant::now(),
        }
    }

    /// An opened device. Field order matters: effects are released before the device.
    struct Open {
        fx: Option<Fx>,
        device: IDirectInputDevice8W,
        name: String,
        /// Instance GUID, to recognise the same device after a loss.
        guid: GUID,
        /// `Settings::device` and window it was opened for.
        wanted: String,
        hwnd: usize,
        acquired: bool,
        failing_since: Option<Instant>,
        /// The steering axis the effects were created on.
        steer: Axis,
        /// Opened by probe mode for input logging only ([`Choice::ProbeOnly`]): never the wheel, no effects.
        probe_only: bool,
        /// Probe-mode logging, and its time origin.
        probe: Probe,
        epoch: Instant,
        /// Opened with the `DISCL_FOREGROUND` fallback.
        foreground: bool,
        /// Turning autocenter off at open failed.
        autocenter_err: Option<Error>,
    }

    /// `DIPROP_AUTOCENTER = DIPROPAUTOCENTER_OFF`.
    fn autocenter_off(device: &IDirectInputDevice8W) -> windows::core::Result<()> {
        let mut auto = DIPROPDWORD {
            diph: DIPROPHEADER {
                dwSize: size_of::<DIPROPDWORD>() as u32,
                dwHeaderSize: size_of::<DIPROPHEADER>() as u32,
                dwObj: 0,
                dwHow: DIPH_DEVICE,
            },
            dwData: DIPROPAUTOCENTER_OFF,
        };
        // SAFETY: a full DIPROPDWORD living through the call; not every device supports it.
        unsafe { device.SetProperty(prop(PROP_AUTOCENTER), &mut auto.diph) }
    }

    /// Open `found`: as the wheel, or (`probe_only`) shared, read-only, for probe logging (no autocenter change, no
    /// effects).
    fn open(
        di: &IDirectInput8W,
        found: &Found,
        hwnd: HWND,
        s: &Settings,
        probe_only: bool,
    ) -> windows::core::Result<Open> {
        let mut device = None;
        // SAFETY: the instance GUID of an attached device and a live out pointer.
        unsafe { di.CreateDevice(&found.guid, &mut device, None)? };
        let device: IDirectInputDevice8W = device.ok_or_else(|| Error::from(E_FAIL))?;
        set_format(&device)?;
        let foreground = if probe_only {
            // SAFETY: `hwnd` is the game's top-level window, supplied by the port. Shared: the pad keeps working
            // for whoever else reads it.
            unsafe { device.SetCooperativeLevel(hwnd, DISCL_NONEXCLUSIVE | DISCL_BACKGROUND)? };
            false
        } else {
            // SAFETY: as above.
            match unsafe { device.SetCooperativeLevel(hwnd, DISCL_EXCLUSIVE | DISCL_BACKGROUND) } {
                Ok(()) => false,
                Err(_) => {
                    // SAFETY: as above.
                    unsafe { device.SetCooperativeLevel(hwnd, DISCL_EXCLUSIVE | DISCL_FOREGROUND)? };
                    true
                }
            }
        };
        for ofs in axis_offsets() {
            let mut r = DIPROPRANGE {
                diph: DIPROPHEADER {
                    dwSize: size_of::<DIPROPRANGE>() as u32,
                    dwHeaderSize: size_of::<DIPROPHEADER>() as u32,
                    dwObj: ofs,
                    dwHow: DIPH_BYOFFSET,
                },
                lMin: 0,
                lMax: 65535,
            };
            // SAFETY: a full DIPROPRANGE living through the call. Axes the device lacks fail
            // (DIERR_OBJECTNOTFOUND), which is fine.
            let _ = unsafe { device.SetProperty(prop(PROP_RANGE), &mut r.diph) };
        }
        let autocenter_err = if probe_only { None } else { autocenter_off(&device).err() };
        let mut caps = DIDEVCAPS { dwSize: size_of::<DIDEVCAPS>() as u32, ..Default::default() };
        // SAFETY: a sized DIDEVCAPS of our own.
        unsafe { device.GetCapabilities(&mut caps)? };
        let fx = if !probe_only && caps.dwFlags & DIDC_FORCEFEEDBACK != 0 {
            let idx = match s.axis_steer.axis {
                Axis::X | Axis::None => 0,
                Axis::Y => 1,
                Axis::Z => 2,
                Axis::Rx => 3,
                Axis::Ry => 4,
                Axis::Rz => 5,
                Axis::Slider0 => 6,
                Axis::Slider1 => 7,
            };
            let fx = create_fx(&device, axis_offsets()[idx]);
            let any = fx.spring.is_some() || fx.damper.is_some() || fx.shake.is_some();
            any.then_some(fx)
        } else {
            None
        };
        if s.probe {
            let (v, p) = found.dev.vidpid;
            log::line(format!(
                "probe: device {:?} VID_{v:04X}&PID_{p:04X} axes {} buttons {} povs {} ffb {}",
                found.dev.name,
                caps.dwAxes,
                caps.dwButtons,
                caps.dwPOVs,
                caps.dwFlags & DIDC_FORCEFEEDBACK != 0
            ));
        }
        Ok(Open {
            fx,
            device,
            name: found.dev.name.clone(),
            guid: found.guid,
            wanted: s.device.clone(),
            hwnd: hwnd.0 as usize,
            acquired: false,
            failing_since: None,
            steer: s.axis_steer.axis,
            probe_only,
            probe: Probe::default(),
            epoch: Instant::now(),
            foreground,
            autocenter_err,
        })
    }

    fn to_raw(st: &DIJOYSTATE2) -> RawWheel {
        let mut buttons = 0u128;
        for (i, b) in st.rgbButtons.iter().enumerate() {
            if b & 0x80 != 0 {
                buttons |= 1u128 << i;
            }
        }
        let p = st.rgdwPOV[0];
        let pov = if p & 0xFFFF == 0xFFFF { None } else { u16::try_from(p).ok() };
        RawWheel {
            axes: [st.lX, st.lY, st.lZ, st.lRx, st.lRy, st.lRz, st.rglSlider[0], st.rglSlider[1]],
            buttons,
            pov,
        }
    }

    /// The DirectInput wheel. Create and use it on one thread (COM interfaces are not `Send`).
    pub struct Wheel {
        open: Option<Open>,
        di: Option<IDirectInput8W>,
        next_scan: Option<Instant>,
        last_note: String,
        seen: Vec<Dev>,
        /// Device lost without a successful read since: its found/ffb/lost lines are not
        /// repeated (another app holding it exclusively would otherwise log a burst every 3 s).
        quiet: Option<GUID>,
        /// An autocenter failure has been logged.
        autocenter_warned: bool,
    }

    impl Default for Wheel {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Drop for Wheel {
        fn drop(&mut self) {
            self.release();
        }
    }

    impl Wheel {
        pub fn new() -> Wheel {
            Wheel {
                open: None,
                di: None,
                next_scan: None,
                last_note: String::new(),
                seen: Vec::new(),
                quiet: None,
                autocenter_warned: false,
            }
        }

        /// Log an autocenter failure, only the first one.
        fn autocenter_failed(&mut self, e: &Error) {
            if !self.autocenter_warned {
                self.autocenter_warned = true;
                log::line(format!("wheel: autocenter not turned off ({e})"));
            }
        }

        /// Log `msg` only when it differs from the previous state line.
        fn note(&mut self, msg: impl Into<String>) {
            let msg = msg.into();
            if msg != self.last_note {
                log::line(&msg);
                self.last_note = msg;
            }
        }

        /// The opened wheel's instance (never an input-only probe device).
        fn instance(&self) -> Option<GUID> {
            self.open.as_ref().filter(|o| !o.probe_only).map(|o| o.guid)
        }

        /// The opened wheel's USB vendor and product ids.
        pub fn vidpid(&self) -> Option<(u16, u16)> {
            self.listed().map(|d| d.vidpid)
        }

        /// The opened wheel as discovery listed it.
        fn listed(&self) -> Option<Dev> {
            let o = self.open.as_ref().filter(|o| !o.probe_only)?;
            Some(self.seen.iter().find(|d| d.name == o.name).cloned().unwrap_or(Dev {
                name: o.name.clone(),
                ffb: true,
                vidpid: (0, 0),
            }))
        }

        /// One tick: discovery while no device, else read it. `None` while there is no
        /// wheel, no window, or the game window is not focused (forces then released).
        pub fn poll(&mut self, s: &Settings, hwnd: Option<HWND>, focused: bool) -> Option<RawWheel> {
            if let Some(o) = &self.open {
                // The steering axis too: the effects are created on it.
                if o.wanted != s.device || o.steer != s.axis_steer.axis || hwnd.is_some_and(|h| h.0 as usize != o.hwnd)
                {
                    self.drop_device("wheel: device or steering axis setting or game window changed, looking again", false);
                    self.next_scan = None;
                } else if o.probe_only && !s.probe {
                    self.drop_device("probe: off, input-only device closed", false);
                    self.next_scan = None;
                }
            }
            let (Some(hwnd), true) = (hwnd, focused) else {
                if self.open.as_ref().is_some_and(|o| o.acquired) {
                    self.release();
                    self.note("wheel: released (game window not focused)");
                }
                return None;
            };
            if self.open.is_none() {
                self.discover(s, hwnd);
                if self.open.is_none() {
                    return None;
                }
            }
            self.read(s)
        }

        fn discover(&mut self, s: &Settings, hwnd: HWND) {
            let now = Instant::now();
            if self.next_scan.is_some_and(|t| now < t) {
                return;
            }
            self.next_scan = Some(now + RETRY);
            let di = match &self.di {
                Some(d) => d.clone(),
                None => match create_di() {
                    Ok(d) => {
                        self.di = Some(d.clone());
                        d
                    }
                    Err(e) => {
                        self.note(format!("wheel: DirectInput unavailable ({e}), retrying every 3 s"));
                        return;
                    }
                },
            };
            let found = match enumerate(&di) {
                Ok(f) => f,
                Err(e) => {
                    self.note(format!("wheel: device enumeration failed ({e}), retrying every 3 s"));
                    return;
                }
            };
            let devs: Vec<Dev> = found.iter().map(|f| f.dev.clone()).collect();
            if s.probe && devs != self.seen {
                let list: Vec<String> = devs
                    .iter()
                    .map(|d| format!("{:?} VID_{:04X}&PID_{:04X} ffb={}", d.name, d.vidpid.0, d.vidpid.1, d.ffb))
                    .collect();
                log::line(format!("probe: controllers: [{}]", list.join(", ")));
            }
            self.seen = devs;
            let (i, probe_only) = match choose(&self.seen, &s.device, s.probe) {
                Some(Choice::Wheel(i)) => (i, false),
                Some(Choice::ProbeOnly(i)) => (i, true),
                None => {
                    self.note(NO_WHEEL);
                    return;
                }
            };
            match open(&di, &found[i], hwnd, s, probe_only) {
                Ok(mut o) => {
                    // The same device lost earlier and not read since: its lines are not repeated (the probe-only
                    // note too: a device lost and reopened every 3 s would log it each time).
                    let quiet = self.quiet == Some(o.guid);
                    if probe_only && !quiet {
                        let (v, p) = found[i].dev.vidpid;
                        self.note(format!(
                            "probe: no wheel found ({}), logging the input of {:?} VID_{v:04X}&PID_{p:04X} only: \
                             not used as the wheel, no forces",
                            if s.device.trim().is_empty() {
                                "no controller flagged force feedback by DirectInput"
                            } else {
                                "nothing matches the device setting"
                            },
                            o.name
                        ));
                    } else if !probe_only && !quiet {
                        self.note(format!("wheel found: {}", o.name));
                        log::line(if o.fx.is_some() { "ffb: on" } else { "ffb: unsupported" });
                        if o.foreground {
                            log::line("wheel: DISCL_BACKGROUND refused, using DISCL_FOREGROUND");
                        }
                    }
                    if let Some(e) = o.autocenter_err.take() {
                        self.autocenter_failed(&e);
                    }
                    self.open = Some(o);
                }
                Err(e) => {
                    self.note(format!("wheel: cannot open {} ({e}), retrying every 3 s", found[i].dev.name));
                }
            }
        }

        fn read(&mut self, s: &Settings) -> Option<RawWheel> {
            let o = self.open.as_mut()?;
            let mut acquired_now = false;
            if !o.acquired {
                // SAFETY: our device, with its data format and cooperative level set.
                if let Err(e) = unsafe { o.device.Acquire() } {
                    return self.failed(&e, "acquire");
                }
                o.acquired = true;
                acquired_now = true;
                // Some FFB drivers restore autocenter on acquire (an input-only probe device is left as it is).
                if let Err(e) = if o.probe_only { Ok(()) } else { autocenter_off(&o.device) } {
                    self.autocenter_failed(&e);
                }
                // Re-borrow: `autocenter_failed` needed `self`.
                let o = self.open.as_mut()?;
                if let Some(fx) = o.fx.as_mut() {
                    fx.start();
                }
            }
            let o = self.open.as_mut()?;
            let mut st = DIJOYSTATE2::default();
            // SAFETY: an acquired device; `st` is a DIJOYSTATE2, the size given in the data format.
            let r = unsafe {
                o.device.Poll().and_then(|()| {
                    o.device.GetDeviceState(size_of::<DIJOYSTATE2>() as u32, (&mut st as *mut DIJOYSTATE2).cast())
                })
            };
            if let Err(e) = r {
                return self.failed(&e, "read");
            }
            let raw = to_raw(&st);
            let recovered = o.failing_since.take().is_some();
            let quiet = self.quiet == Some(o.guid);
            let announce = (quiet && !o.probe_only).then(|| (format!("wheel found: {}", o.name), o.fx.is_some()));
            if quiet {
                // The device lost earlier works again: the lines held back are due now.
                self.quiet = None;
            }
            if let Some((found, ffb)) = announce {
                self.note(found);
                log::line(if ffb { "ffb: on" } else { "ffb: unsupported" });
            }
            if acquired_now {
                self.note("wheel: acquired");
            } else if recovered {
                self.note("wheel: input back");
            }
            let o = self.open.as_mut()?;
            let lines = if s.probe {
                let ms = o.epoch.elapsed().as_millis() as u64;
                o.probe.update(&raw, ms)
            } else {
                // Probe turned off: the last summary.
                o.probe.finish()
            };
            for l in lines {
                log::line(format!("probe: {l}"));
            }
            // An input-only probe device is never the wheel.
            (!o.probe_only).then_some(raw)
        }

        /// A failed acquire or read: reacquire next tick, drop the device when unplugged or
        /// failing for `LOST_AFTER`.
        fn failed(&mut self, e: &Error, what: &str) -> Option<RawWheel> {
            let code = e.code();
            let o = self.open.as_mut()?;
            if is_lost(code) {
                o.acquired = false;
            }
            let since = *o.failing_since.get_or_insert_with(Instant::now);
            if code.0 == DIERR_UNPLUGGED || since.elapsed() >= LOST_AFTER {
                self.drop_device("wheel lost", true);
            } else {
                self.note(format!("wheel: {what} failed ({e}), retrying"));
            }
            None
        }

        /// Close the device and wait `RETRY` before looking again. `lost`: a failure, so the
        /// same device's found/ffb/lost lines are held back until a read on it succeeds.
        fn drop_device(&mut self, msg: &str, lost: bool) {
            let guid = self.open.as_ref().map(|o| o.guid);
            if let Some(o) = self.open.as_mut() {
                for l in o.probe.finish() {
                    log::line(format!("probe: {l}"));
                }
            }
            self.release();
            self.open = None;
            self.next_scan = Some(Instant::now() + RETRY);
            if !lost {
                self.note(msg);
            } else if guid.is_some() && self.quiet != guid {
                self.note(msg);
                self.quiet = guid;
            }
        }

        /// Send the effect values that changed since the last call. No-op without an
        /// acquired force-feedback device.
        pub fn apply(&mut self, e: &Effects) {
            let Some(o) = self.open.as_mut() else { return };
            if !o.acquired {
                return;
            }
            let Some(fx) = o.fx.as_mut() else { return };
            let now = fx.epoch.elapsed().as_millis() as u64;
            let mut errors: Vec<Error> = Vec::new();
            // Each effect: sent when its value changed, at most every 20 ms; recorded on its own (a refused one is
            // retried at that pace without the others being resent).
            let spring = (e.spring_coeff, e.spring_sat);
            if let Some(x) = fx.spring.as_ref().filter(|_| fx.spring_sent.due(spring, now)) {
                let r = set_params(x, &mut condition(spring.0, spring.1));
                fx.spring_sent.record(spring, r.is_ok(), now);
                errors.extend(r.err());
            }
            if let Some(x) = fx.damper.as_ref().filter(|_| fx.damper_sent.due(e.damper_coeff, now)) {
                let r = set_params(x, &mut condition(e.damper_coeff, NOMINAL_MAX));
                fx.damper_sent.record(e.damper_coeff, r.is_ok(), now);
                errors.extend(r.err());
            }
            // Silence keeps the last period: no update for the period alone, never a 0 (1 µs) period.
            let mut period = fx.shake_period;
            let shake = (e.shake_magnitude, shake_period(e.shake_magnitude, e.shake_period_us, &mut period));
            if let Some(x) = fx.shake.as_ref().filter(|_| fx.shake_sent.due(shake, now)) {
                let r = set_params(x, &mut periodic(shake.0, shake.1));
                if r.is_ok() {
                    fx.shake_period = period;
                }
                fx.shake_sent.record(shake, r.is_ok(), now);
                errors.extend(r.err());
            }
            let mut period = fx.road_period;
            let road = (e.road_magnitude, shake_period(e.road_magnitude, e.road_period_us, &mut period));
            if let Some(x) = fx.road.as_ref().filter(|_| fx.road_sent.due(road, now)) {
                let r = set_params(x, &mut periodic(road.0, road.1));
                if r.is_ok() {
                    fx.road_period = period;
                }
                fx.road_sent.record(road, r.is_ok(), now);
                errors.extend(r.err());
            }
            // The constant force (impacts): untouched (not even created) until a jolt asks for a force, then paced
            // like the others (a jolt's start, flip and end are each at least 20 ms apart). A positive magnitude on
            // the steering axis is taken to push the wheel toward the axis's higher values (right); a wheel that
            // does the opposite is fixed with a negative impact_strength.
            if (e.constant != 0 || fx.constant.is_some()) && fx.constant_sent.due(e.constant, now) {
                if let Some(x) = fx.constant(&o.device) {
                    let r = set_params(x, &mut DICONSTANTFORCE { lMagnitude: e.constant.clamp(-10_000, 10_000) });
                    fx.constant_sent.record(e.constant, r.is_ok(), now);
                    errors.extend(r.err());
                }
            }
            if errors.iter().any(|x| is_lost(x.code())) {
                // Reacquired (and every value resent) by the next poll.
                o.acquired = false;
            } else if let Some(x) = errors.first() {
                let msg = format!("ffb: SetParameters failed ({x})");
                self.note(msg);
            }
        }

        /// Whether the road texture plays on a periodic effect of its own, to be asked before computing the effects.
        /// `wanted`: the road feel is on (the effect is only created then). False without an acquired device, or when
        /// the device refused a second periodic effect.
        pub fn road_channel(&mut self, wanted: bool) -> bool {
            let Some(o) = self.open.as_mut().filter(|o| o.acquired) else { return false };
            let Open { fx, device, .. } = o;
            fx.as_mut().is_some_and(|fx| fx.road(device, wanted))
        }

        /// Stop the effects and unacquire. Safe to call repeatedly.
        pub fn release(&mut self) {
            let Some(o) = self.open.as_mut() else { return };
            if !o.acquired {
                return;
            }
            if let Some(fx) = &o.fx {
                fx.stop();
            }
            // SAFETY: our device; unacquiring is always allowed.
            let _ = unsafe { o.device.Unacquire() };
            o.acquired = false;
        }
    }

    /// One device named by a role setting.
    struct Slot {
        wanted: String,
        /// Opened shared, for input only. None: not connected, or it is the wheel (`is_wheel`).
        open: Option<Open>,
        is_wheel: bool,
        raw: Option<RawWheel>,
        /// "Not connected" was logged.
        told: bool,
        /// The axes that have reported since it was opened ([`note_moved`]).
        moved: [bool; 8],
    }

    /// The pedals, shifter, handbrake and stalk devices that are not the wheel: opened shared, input only, and looked for
    /// again every 3 s while one is missing. With no device setting it does nothing at all. Same thread as [`Wheel`].
    #[derive(Default)]
    pub struct Aux {
        di: Option<IDirectInput8W>,
        slots: Vec<Slot>,
        next_scan: Option<Instant>,
        /// The wheel the slots were resolved against.
        wheel: Option<GUID>,
    }

    impl Aux {
        pub fn new() -> Aux {
            Aux::default()
        }

        /// One tick, after `wheel.poll` (`wheel_raw` is what it returned): the reads for each role.
        pub fn poll(&mut self, s: &Settings, hwnd: Option<HWND>, focused: bool, wheel: &Wheel, wheel_raw: Option<&RawWheel>) -> Extra {
            let roles = [&s.pedals_device, &s.shifter_device, &s.handbrake_device, &s.indicator_device].map(|r| r.trim().to_owned());
            let mut wanted: Vec<String> = Vec::new();
            for r in &roles {
                if !r.is_empty() && !wanted.contains(r) {
                    wanted.push(r.clone());
                }
            }
            let same = wanted.len() == self.slots.len() && self.slots.iter().zip(&wanted).all(|(a, b)| &a.wanted == b);
            if !same || self.wheel != wheel.instance() {
                self.close();
                self.wheel = wheel.instance();
                self.slots = wanted
                    .into_iter()
                    .map(|wanted| Slot { wanted, open: None, is_wheel: false, raw: None, told: false, moved: [false; 8] })
                    .collect();
                self.next_scan = None;
            }
            if self.slots.is_empty() {
                return Extra::default();
            }
            let (Some(hwnd), true) = (hwnd, focused) else {
                for slot in &mut self.slots {
                    slot.raw = None;
                    if let Some(o) = slot.open.as_mut().filter(|o| o.acquired) {
                        // SAFETY: our device; unacquiring is always allowed.
                        let _ = unsafe { o.device.Unacquire() };
                        o.acquired = false;
                    }
                }
                return Extra::default();
            };
            if self.slots.iter().any(|x| x.open.is_none() && !x.is_wheel) {
                self.discover(s, hwnd);
            }
            for slot in &mut self.slots {
                slot.raw = if slot.is_wheel { wheel_raw.copied() } else { read_slot(slot, s) };
                if slot.open.is_none() {
                    slot.moved = [false; 8];
                }
                if let Some(r) = &slot.raw {
                    note_moved(r, &mut slot.moved);
                }
            }
            let get = |r: &String| {
                if r.is_empty() {
                    wheel_raw.copied()
                } else {
                    self.slots.iter().find(|x| &x.wanted == r).and_then(|x| x.raw)
                }
            };
            let [p, sh, hb, ind] = &roles;
            // An axis that has said nothing yet reads half way: released.
            let rested = |role: &String, maps: &[AxisMap]| match self.slots.iter().find(|x| &x.wanted == role && !x.is_wheel) {
                Some(slot) => slot.raw.map(|r| rest_unmoved(r, &slot.moved, maps)),
                None => get(role),
            };
            let pedals = rested(p, &[s.axis_gas, s.axis_brake, s.axis_clutch]);
            Extra { pedals, shifter: get(sh), handbrake: rested(hb, &[s.axis_handbrake]), indicator: get(ind) }
        }

        fn discover(&mut self, s: &Settings, hwnd: HWND) {
            let now = Instant::now();
            if self.next_scan.is_some_and(|t| now < t) {
                return;
            }
            self.next_scan = Some(now + RETRY);
            if self.di.is_none() {
                self.di = create_di().ok();
            }
            let Some(di) = self.di.clone() else { return };
            let Ok(found) = enumerate(&di) else { return };
            let devs: Vec<Dev> = found.iter().map(|f| f.dev.clone()).collect();
            // The opened wheel, else the one discovery would open: a role naming it must not wait for it.
            let wheel = match self.wheel {
                Some(g) => found.iter().position(|f| f.guid == g),
                None => pick(&devs, &s.device),
            };
            for slot in self.slots.iter_mut().filter(|x| x.open.is_none() && !x.is_wheel) {
                let Some((i, f)) = pick_aux(&devs, &slot.wanted, wheel).and_then(|i| Some((i, found.get(i)?))) else {
                    if !slot.told {
                        slot.told = true;
                        let names: Vec<&str> = devs.iter().map(|d| d.name.as_str()).collect();
                        log::line(format!(
                            "devices: nothing connected matches {:?} (connected: {names:?}), retrying every 3 s",
                            slot.wanted
                        ));
                    }
                    continue;
                };
                if Some(i) == wheel {
                    slot.is_wheel = self.wheel.is_some();
                    if slot.is_wheel {
                        log::line(format!("devices: {:?} is the wheel ({})", slot.wanted, f.dev.name));
                    }
                    continue;
                }
                match open(&di, f, hwnd, s, true) {
                    Ok(o) => {
                        log::line(format!("devices: {:?} -> {}", slot.wanted, o.name));
                        slot.told = false;
                        slot.open = Some(o);
                    }
                    Err(e) => {
                        if !slot.told {
                            slot.told = true;
                            log::line(format!("devices: cannot open {} ({e}), retrying every 3 s", f.dev.name));
                        }
                    }
                }
            }
        }

        fn close(&mut self) {
            for slot in &mut self.slots {
                if let Some(o) = slot.open.take() {
                    if o.acquired {
                        // SAFETY: our device; unacquiring is always allowed.
                        let _ = unsafe { o.device.Unacquire() };
                    }
                }
            }
            self.slots.clear();
        }
    }

    impl Drop for Aux {
        fn drop(&mut self) {
            self.close();
        }
    }

    /// Every connected controller read at once, for press-to-bind: opened shared and input only while an assignment
    /// is under way, closed otherwise. Xbox pads are left out. Same thread as [`Wheel`].
    #[derive(Default)]
    pub struct Scanner {
        di: Option<IDirectInput8W>,
        slots: Vec<(Dev, Slot)>,
        scanned: bool,
    }

    impl Scanner {
        pub fn new() -> Scanner {
            Scanner::default()
        }

        /// One tick after `wheel.poll`. `on = false` closes everything and returns nothing.
        pub fn poll(&mut self, on: bool, s: &Settings, hwnd: Option<HWND>, wheel: &Wheel, wheel_raw: Option<&RawWheel>) -> Vec<Source> {
            let (Some(hwnd), true) = (hwnd, on) else {
                self.close();
                return Vec::new();
            };
            if !self.scanned {
                self.scanned = true;
                if self.di.is_none() {
                    self.di = create_di().ok();
                }
                if let Some(di) = self.di.clone() {
                    for f in enumerate(&di).unwrap_or_default() {
                        if Some(f.guid) == wheel.instance() || is_xbox_pad(&f.dev.name) {
                            continue;
                        }
                        match open(&di, &f, hwnd, s, true) {
                            Ok(o) => {
                                let slot = Slot { wanted: String::new(), open: Some(o), is_wheel: false, raw: None, told: false, moved: [false; 8] };
                                self.slots.push((f.dev.clone(), slot));
                            }
                            Err(e) => log::line(format!("bind: cannot read {} ({e})", f.dev.name)),
                        }
                    }
                }
            }
            let mut out = Vec::new();
            if let (Some(dev), Some(raw)) = (wheel.listed(), wheel_raw) {
                out.push(Source { dev, wheel: true, raw: *raw });
            }
            for (dev, slot) in &mut self.slots {
                if let Some(raw) = read_slot(slot, s) {
                    out.push(Source { dev: dev.clone(), wheel: false, raw });
                }
            }
            out
        }

        fn close(&mut self) {
            for (_, slot) in &mut self.slots {
                if let Some(o) = slot.open.take().filter(|o| o.acquired) {
                    // SAFETY: our device; unacquiring is always allowed.
                    let _ = unsafe { o.device.Unacquire() };
                }
            }
            self.slots.clear();
            self.scanned = false;
        }
    }

    /// One read of a slot's device; a device that keeps failing is dropped and looked for again.
    fn read_slot(slot: &mut Slot, s: &Settings) -> Option<RawWheel> {
        let o = slot.open.as_mut()?;
        let mut st = DIJOYSTATE2::default();
        // SAFETY: our device with its data format and cooperative level set; `st` is the size given in the format.
        let r = unsafe {
            let acquired = if o.acquired { Ok(()) } else { o.device.Acquire() };
            acquired.and_then(|()| {
                o.acquired = true;
                o.device.Poll()?;
                o.device.GetDeviceState(size_of::<DIJOYSTATE2>() as u32, (&mut st as *mut DIJOYSTATE2).cast())
            })
        };
        match r {
            Ok(()) => {
                o.failing_since = None;
                let raw = to_raw(&st);
                if s.probe {
                    let ms = o.epoch.elapsed().as_millis() as u64;
                    for l in o.probe.update(&raw, ms) {
                        log::line(format!("probe: [{}] {l}", o.name));
                    }
                }
                Some(raw)
            }
            Err(e) => {
                let code = e.code();
                if is_lost(code) {
                    o.acquired = false;
                }
                let since = *o.failing_since.get_or_insert_with(Instant::now);
                if code.0 == DIERR_UNPLUGGED || since.elapsed() >= LOST_AFTER {
                    log::line(format!("devices: {} lost, looking again", o.name));
                    slot.open = None;
                }
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str, ffb: bool, vidpid: (u16, u16)) -> Dev {
        Dev { name: name.into(), ffb, vidpid }
    }

    #[test]
    fn picks_by_name_or_vidpid() {
        let devs = [dev("Xbox Controller", true, (0x045e, 0x02ff)), dev("PXN-V99", true, (0x11ff, 0x1211))];
        assert_eq!(pick(&devs, ""), Some(1));
        assert_eq!(pick(&devs, "VID_11FF&PID_1211"), Some(1));
        assert_eq!(pick(&devs, "vid_045e&pid_02ff"), Some(0));
        assert_eq!(pick(&devs, "pxn"), Some(1));
        assert_eq!(pick(&devs, "nomatch"), None);
        assert_eq!(pick(&devs, "VID_1234&PID_5678"), None);
        // No force feedback, or only an XInput pad: nothing picked by default.
        assert_eq!(pick(&[dev("PXN-V99", false, (0x11ff, 0x1211))], ""), None);
        assert_eq!(pick(&[dev("Controller (XInput)", true, (0x1234, 0x0001))], ""), None);
        assert_eq!(pick(&[], ""), None);
    }

    #[test]
    fn choose_falls_back_to_a_non_xbox_controller_only_when_probing() {
        let pxn = dev("PXN-V99", false, (0x11ff, 0x1211));
        let xbox = dev("Xbox Controller", true, (0x045e, 0x02ff));
        let xin = dev("Controller (XINPUT STANDARD GAMEPAD)", false, (0x1234, 0x0001));
        let devs = [xbox.clone(), xin.clone(), pxn.clone()];
        // Normal play: a wheel without the FFB flag is never picked.
        assert_eq!(choose(&devs, "", false), None);
        // Probe: input logging only, skipping Xbox / XInput pads (any case).
        assert_eq!(choose(&devs, "", true), Some(Choice::ProbeOnly(2)));
        assert_eq!(choose(&devs, "nomatch", true), Some(Choice::ProbeOnly(2)));
        assert_eq!(choose(&[xbox.clone(), xin.clone()], "", true), None);
        assert_eq!(choose(&[], "", true), None);
        // A wheel that pick finds stays the wheel, probe or not.
        let ffb = dev("PXN-V99", true, (0x11ff, 0x1211));
        assert_eq!(choose(&[xbox.clone(), ffb.clone()], "", true), Some(Choice::Wheel(1)));
        assert_eq!(choose(&[xbox.clone(), ffb], "", false), Some(Choice::Wheel(1)));
        assert_eq!(choose(&[xbox, pxn], "pxn", false), Some(Choice::Wheel(1)));
    }

    fn rest() -> RawWheel {
        RawWheel { axes: [32768; 8], buttons: 0, pov: None }
    }

    #[test]
    fn probe_logs_the_full_state_first_then_only_axes_past_the_step() {
        let mut p = Probe::default();
        assert!(!p.active());
        let first = p.update(&rest(), 0);
        assert_eq!(first.len(), 1, "{first:?}");
        assert!(first[0].starts_with("axes "), "{first:?}");
        assert!(p.active());
        // Jitter and small moves: nothing (250 Hz of them would flood the log).
        let mut r = rest();
        for (t, v) in [(4, 32769), (8, 32767), (12, 33768), (16, 34068)] {
            r.axes[0] = v;
            assert!(p.update(&r, t).is_empty(), "{v}");
        }
        // Past 1300 from the value last logged (32768): logged, from that value.
        r.axes[0] = 34069;
        assert_eq!(p.update(&r, 20), vec!["axis 0 X: 32768 -> 34069".to_owned()]);
        // The next step counts from 34069, either way.
        r.axes[0] = 33000;
        assert!(p.update(&r, 24).is_empty());
        r.axes[0] = 32768;
        assert_eq!(p.update(&r, 28), vec!["axis 0 X: 34069 -> 32768".to_owned()]);
        // Buttons and the hat: every change, as before.
        r.buttons |= 1 << 4;
        assert_eq!(p.update(&r, 32), vec!["button 5: on".to_owned()]);
        r.pov = Some(9000);
        assert_eq!(p.update(&r, 36), vec!["pov: centre -> 9000".to_owned()]);
        r.buttons = 0;
        r.pov = None;
        assert_eq!(p.update(&r, 40), vec!["button 5: off".to_owned(), "pov: 9000 -> centre".to_owned()]);
        assert!(p.update(&r, 44).is_empty());
    }

    #[test]
    fn probe_summarises_each_axis_every_five_seconds_and_at_the_end() {
        let mut p = Probe::default();
        assert!(p.finish().is_empty(), "nothing read: no summary");
        let mut r = rest();
        r.axes[1] = 65535;
        p.update(&r, 1000);
        r.axes[1] = 60000;
        r.axes[2] = 100;
        assert_eq!(p.update(&r, 5999).len(), 2, "two axis lines, no summary yet");
        r.axes[2] = 40000;
        let lines = p.update(&r, 6000);
        let summary: Vec<&String> = lines.iter().filter(|l| l.contains("summary")).collect();
        assert_eq!(summary.len(), 8, "{lines:?}");
        assert_eq!(summary[0], "axis 0 X summary: rest 32768 min 32768 max 32768");
        assert_eq!(summary[1], "axis 1 Y summary: rest 65535 min 60000 max 65535");
        assert_eq!(summary[2], "axis 2 Z summary: rest 32768 min 100 max 40000");
        assert!(p.update(&r, 6004).is_empty(), "next one 5 s later");
        assert!(p.update(&r, 10_999).is_empty());
        assert_eq!(p.update(&r, 11_000).len(), 8);
        // Probe turned off: one last summary, then from scratch.
        let end = p.finish();
        assert_eq!(end.len(), 8);
        assert_eq!(end[1], "axis 1 Y summary: rest 65535 min 60000 max 65535");
        assert!(!p.active());
        assert!(p.finish().is_empty());
        assert!(p.update(&rest(), 12_000)[0].starts_with("axes "), "starts over with the full state");
    }
}
