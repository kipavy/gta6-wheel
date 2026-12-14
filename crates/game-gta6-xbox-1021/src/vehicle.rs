//! Per-vehicle data for the vehicle the wheel drives: the steering lock, `f32` at D+0x08 with D = `*(S+0x48)`
//! (`.superpowers/sdd/2026-12-13-wheel-mod-phase1/research-phase15.md` §1). Read once per vehicle on the seat
//! poller's thread through guarded reads, published with the vehicle's handle so a reader never pairs it with
//! another vehicle. Reads only: nothing is written to the game.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

use crate::player::{ptr_ok, Mem};
use crate::research::{D_LOCK, SIM_D, VEH_PHYS};

/// The raw steering lock of the drivetrain sim `sim` (already walked and checked by the link): D = `*(sim+0x48)`
/// (a checked pointer), then the `f32` at D+0x08. Its unit and range are judged by the wheel code
/// (`wheel_core::shaping::game_lock_deg`). Err: why it could not be read.
pub(crate) fn read_lock(m: &Mem, sim: u64) -> Result<f32, String> {
    if !ptr_ok(sim) {
        return Err(format!("drivetrain {sim:#x}"));
    }
    let at = sim + SIM_D;
    let d = m.u64(at).ok_or_else(|| format!("D unreadable at {at:#x}"))?;
    if !ptr_ok(d) {
        return Err(format!("D pointer {d:#x} at {at:#x}"));
    }
    m.f32(d + D_LOCK).ok_or_else(|| format!("unreadable at {:#x}", d + D_LOCK))
}

/// The published word: the handle (high 32 bits) and the raw lock's bits (low 32); 0 with no reading.
pub(crate) fn pack_lock(handle: u32, raw: Option<f32>) -> u64 {
    match raw {
        Some(v) => (u64::from(handle) << 32) | u64::from(v.to_bits()),
        None => 0,
    }
}

/// The raw lock in `word` if it was read for the vehicle of `handle`.
pub(crate) fn unpack_lock(word: u64, handle: u32) -> Option<f32> {
    (word != 0 && (word >> 32) as u32 == handle).then(|| f32::from_bits(word as u32))
}

/// The steering lock's state on the poller, for the vehicle the wheel drives.
#[derive(Debug, Default)]
pub(crate) struct LockTrack {
    veh: u64,
    handle: u32,
    /// A reading the wheel code accepts (radians or degrees range): kept for the vehicle's life.
    raw: Option<f32>,
    /// The last reading out of range (the default lock applies): read again each poll.
    pending: Option<f32>,
    told_miss: bool,
    told_default: bool,
}

impl LockTrack {
    /// One poll: `veh`/`handle` the vehicle the wheel drives (0: none), `sim` its drivetrain sim as the link walked
    /// it this poll (0: none). Read until a reading in range is kept (an out-of-range or zero one, such as an
    /// uninitialised value right after getting in, is published, so the default lock applies, and read again each
    /// poll). Returns the word to publish and a line to log (once per vehicle each: a miss, an out-of-range reading).
    pub(crate) fn feed(&mut self, m: &Mem, veh: u64, handle: u32, sim: u64) -> (u64, Option<String>) {
        if (veh, handle) != (self.veh, self.handle) {
            *self = LockTrack { veh, handle, ..LockTrack::default() };
        }
        if veh == 0 {
            return (0, None);
        }
        let mut line = None;
        if self.raw.is_none() && sim != 0 {
            match read_lock(m, sim) {
                Ok(v) => {
                    if wheel_core::shaping::game_lock_deg(v, 0.0).1 != wheel_core::shaping::LockUnit::Default {
                        self.raw = Some(v);
                    } else {
                        self.pending = Some(v);
                        if !std::mem::replace(&mut self.told_default, true) {
                            line = Some(format!(
                                "steering lock: reads {v} for vehicle {veh:#x}, out of range; steer_lock_default_deg \
                                 applies, read again until it is in range"
                            ));
                        }
                    }
                }
                Err(why) => {
                    if !std::mem::replace(&mut self.told_miss, true) {
                        line = Some(format!(
                            "steering lock: not read for vehicle {veh:#x} ({why}); steer_lock_default_deg applies until it is"
                        ));
                    }
                }
            }
        }
        (pack_lock(handle, self.raw.or(self.pending)), line)
    }
}

/// The player's vehicle's steering lock, as [`pack_lock`] packs it.
static PLAYER_LOCK: AtomicU64 = AtomicU64::new(0);

pub(crate) fn publish_lock(word: u64) {
    PLAYER_LOCK.store(word, SeqCst);
}

/// The raw steering lock (D+0x08, unjudged) of the vehicle the wheel drives, `None` while it is not read (no link
/// yet, an unreadable chain, on foot). Cheap: callable from any thread.
pub fn player_steer_lock() -> Option<f32> {
    let (veh, handle) = crate::player::wheel_vehicle_and_handle();
    if veh == 0 {
        return None;
    }
    unpack_lock(PLAYER_LOCK.load(SeqCst), handle)
}

/// Whether the wheel drives a vehicle with a link (a published vehicle): then a missing or out-of-range lock means
/// `steer_lock_default_deg`, not the phase-1 `steer_lock_deg`. Cheap: callable from any thread.
pub fn player_linked() -> bool {
    crate::player::wheel_vehicle_and_handle().0 != 0
}

/// The vehicle's mass: `f32` (kg) at phys+0x22c, phys = `*(V+0x38)` the physics instance (Task 1's scan, three
/// vehicles: 1580 city car, 2205 sports sedan, 10000 six-wheel bus).
pub(crate) const PHYS_MASS: u64 = 0x22c;

/// The raw mass of the vehicle `veh`: phys = `*(veh+0x38)` (a checked pointer), then the `f32` at phys+0x22c. Its
/// range is judged by the caller ([`wheel_core::ffb::mass_in_range`]). Err: why it could not be read.
pub(crate) fn read_mass(m: &Mem, veh: u64) -> Result<f32, String> {
    if !ptr_ok(veh) {
        return Err(format!("vehicle {veh:#x}"));
    }
    let at = veh + VEH_PHYS;
    let phys = m.u64(at).ok_or_else(|| format!("physics instance unreadable at {at:#x}"))?;
    if !ptr_ok(phys) {
        return Err(format!("physics instance {phys:#x} at {at:#x}"));
    }
    m.f32(phys + PHYS_MASS).ok_or_else(|| format!("unreadable at {:#x}", phys + PHYS_MASS))
}

/// The mass's state on the poller, for the vehicle the wheel drives.
#[derive(Debug, Default)]
pub(crate) struct MassTrack {
    veh: u64,
    handle: u32,
    /// A reading in the sanity range: kept for the vehicle's life.
    kg: Option<f32>,
    /// The last in-range reading (f32 bits), kept once the next one is the same (a recycled physics instance can
    /// hold another vehicle's mass for a poll).
    pending: Option<u32>,
    told_miss: bool,
    told_range: bool,
}

impl MassTrack {
    /// One poll: `veh`/`handle` the vehicle the wheel drives (0: none). Read until two equal readings in a row in the
    /// sanity range keep one (until then nothing is published: weight 1.0, `steer_ratio`). Returns the word to publish
    /// ([`pack_lock`]'s layout) and a line to log (once per vehicle each: a miss, an out-of-range reading).
    pub(crate) fn feed(&mut self, m: &Mem, veh: u64, handle: u32) -> (u64, Option<String>) {
        if (veh, handle) != (self.veh, self.handle) {
            *self = MassTrack { veh, handle, ..MassTrack::default() };
        }
        if veh == 0 {
            return (0, None);
        }
        let mut line = None;
        if self.kg.is_none() {
            match read_mass(m, veh) {
                Ok(kg) if wheel_core::ffb::mass_in_range(kg) => {
                    // Kept after two equal readings in a row.
                    if self.pending.replace(kg.to_bits()) == Some(kg.to_bits()) {
                        self.kg = Some(kg);
                        line = Some(format!("vehicle mass: {kg:.0} kg for vehicle {veh:#x}"));
                    }
                }
                Ok(kg) => {
                    self.pending = None;
                    if !std::mem::replace(&mut self.told_range, true) {
                        line = Some(format!(
                            "vehicle mass: reads {kg} for vehicle {veh:#x}, out of range ({}..{} kg); FFB weight 1.0 \
                             and steer_ratio apply, read again until it is in range",
                            wheel_core::ffb::MASS_MIN_KG,
                            wheel_core::ffb::MASS_MAX_KG
                        ));
                    }
                }
                Err(why) => {
                    self.pending = None;
                    if !std::mem::replace(&mut self.told_miss, true) {
                        line = Some(format!(
                            "vehicle mass: not read for vehicle {veh:#x} ({why}); FFB weight 1.0 and steer_ratio apply \
                             until it is"
                        ));
                    }
                }
            }
        }
        (pack_lock(handle, self.kg), line)
    }
}

/// The player's vehicle's mass, as [`pack_lock`] packs it.
static PLAYER_MASS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn publish_mass(word: u64) {
    PLAYER_MASS.store(word, SeqCst);
}

/// The mass (kg, in the sanity range) of the vehicle the wheel drives, `None` while it is not read (on foot, an
/// unreadable chain, a reading out of range). Cheap: callable from any thread.
pub fn player_mass() -> Option<f32> {
    let (veh, handle) = crate::player::wheel_vehicle_and_handle();
    if veh == 0 {
        return None;
    }
    unpack_lock(PLAYER_MASS.load(SeqCst), handle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Sparse fake memory: any byte not written is unreadable.
    #[derive(Default)]
    struct Fake(BTreeMap<u64, u8>);

    impl Fake {
        fn put(&mut self, at: u64, bytes: &[u8]) {
            for (i, b) in bytes.iter().enumerate() {
                self.0.insert(at + i as u64, *b);
            }
        }
        fn read(&self, at: u64, len: usize) -> Option<Vec<u8>> {
            (0..len as u64).map(|i| self.0.get(&(at + i)).copied()).collect()
        }
    }

    const SIM: u64 = 0x2_0000_1000;
    const D: u64 = 0x2_0000_8000;
    const VEH: u64 = 0x3_0000_0000;
    const HANDLE: u32 = 0x0004_1234;

    fn car(lock: f32) -> Fake {
        let mut f = Fake::default();
        f.put(SIM + 0x48, &D.to_le_bytes());
        f.put(D + 0x08, &lock.to_le_bytes());
        f
    }

    #[test]
    fn the_lock_is_d_plus_8_through_s_plus_0x48() {
        let f = car(0.6981);
        let read = |at, len| f.read(at, len);
        assert_eq!(read_lock(&Mem(&read), SIM), Ok(0.6981));
        // A bad D pointer, an unreadable D or lock: not read.
        let mut bad = Fake::default();
        bad.put(SIM + 0x48, &0x10u64.to_le_bytes());
        let read = |at, len| bad.read(at, len);
        assert!(read_lock(&Mem(&read), SIM).is_err());
        let empty = Fake::default();
        let read = |at, len| empty.read(at, len);
        assert!(read_lock(&Mem(&read), SIM).is_err());
        let mut no_lock = Fake::default();
        no_lock.put(SIM + 0x48, &D.to_le_bytes());
        let read = |at, len| no_lock.read(at, len);
        assert!(read_lock(&Mem(&read), SIM).is_err());
        assert!(read_lock(&Mem(&read), 0).is_err(), "no sim");
    }

    #[test]
    fn the_word_carries_the_vehicle() {
        assert_eq!(pack_lock(HANDLE, None), 0);
        let w = pack_lock(HANDLE, Some(0.5));
        assert_ne!(w, 0);
        assert_eq!(unpack_lock(w, HANDLE), Some(0.5));
        assert_eq!(unpack_lock(w, HANDLE + 1), None, "another vehicle: not its lock");
        assert_eq!(unpack_lock(0, HANDLE), None);
        assert_eq!(unpack_lock(pack_lock(HANDLE, Some(0.0)), HANDLE), Some(0.0), "a zero reading is still a reading");
        assert!(unpack_lock(pack_lock(HANDLE, Some(f32::NAN)), HANDLE).is_some_and(f32::is_nan));
    }

    #[test]
    fn an_out_of_range_reading_is_published_but_read_again_until_in_range() {
        let mut t = LockTrack::default();
        let zero = car(0.0);
        let read = |at, len| zero.read(at, len);
        let (w, line) = t.feed(&Mem(&read), VEH, HANDLE, SIM);
        assert_eq!(unpack_lock(w, HANDLE), Some(0.0), "published: the default lock applies");
        assert!(line.is_some_and(|l| l.contains("out of range")));
        let (w, line) = t.feed(&Mem(&read), VEH, HANDLE, SIM);
        assert_eq!((unpack_lock(w, HANDLE), line), (Some(0.0), None), "told once");
        // Unreadable meanwhile: the last reading stays published.
        let empty = Fake::default();
        let read_none = |at, len| empty.read(at, len);
        assert_eq!(unpack_lock(t.feed(&Mem(&read_none), VEH, HANDLE, SIM).0, HANDLE), Some(0.0));
        // The game fills it in: kept from then on, even if it reads garbage again.
        let good = car(0.6981);
        let read_good = |at, len| good.read(at, len);
        assert_eq!(unpack_lock(t.feed(&Mem(&read_good), VEH, HANDLE, SIM).0, HANDLE), Some(0.6981));
        let junk = car(500.0);
        let read_junk = |at, len| junk.read(at, len);
        assert_eq!(unpack_lock(t.feed(&Mem(&read_junk), VEH, HANDLE, SIM).0, HANDLE), Some(0.6981));
        // Degrees are accepted too.
        let mut t = LockTrack::default();
        let deg = car(35.0);
        let read_deg = |at, len| deg.read(at, len);
        assert_eq!(unpack_lock(t.feed(&Mem(&read_deg), VEH, HANDLE, SIM).0, HANDLE), Some(35.0));
        assert_eq!(unpack_lock(t.feed(&Mem(&read_junk), VEH, HANDLE, SIM).0, HANDLE), Some(35.0));
    }

    #[test]
    fn read_once_per_vehicle_and_tried_again_until_it_reads() {
        let mut t = LockTrack::default();
        let empty = Fake::default();
        let read = |at, len| empty.read(at, len);
        // On foot, or no link yet: nothing.
        assert_eq!(t.feed(&Mem(&read), 0, 0, 0), (0, None));
        assert_eq!(t.feed(&Mem(&read), VEH, HANDLE, 0), (0, None));
        // Unreadable: one line, then quiet, tried again.
        let (w, line) = t.feed(&Mem(&read), VEH, HANDLE, SIM);
        assert_eq!(w, 0);
        assert!(line.is_some_and(|l| l.contains("steering lock")));
        assert_eq!(t.feed(&Mem(&read), VEH, HANDLE, SIM), (0, None));
        let f = car(0.6981);
        let read = |at, len| f.read(at, len);
        let (w, _) = t.feed(&Mem(&read), VEH, HANDLE, SIM);
        assert_eq!(unpack_lock(w, HANDLE), Some(0.6981));
        // Read: kept for this vehicle, even with the link lost (sim 0) or the memory changed.
        let other = car(0.3);
        let read2 = |at, len| other.read(at, len);
        assert_eq!(t.feed(&Mem(&read2), VEH, HANDLE, 0).0, w);
        assert_eq!(t.feed(&Mem(&read2), VEH, HANDLE, SIM).0, w);
        // Another vehicle (same address, new handle): read again.
        let (w2, _) = t.feed(&Mem(&read2), VEH, HANDLE + 0x10_0000, SIM);
        assert_eq!(unpack_lock(w2, HANDLE + 0x10_0000), Some(0.3));
        // Out of the car: nothing.
        assert_eq!(t.feed(&Mem(&read), 0, 0, 0).0, 0);
    }
}

#[cfg(test)]
mod mass_tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Fake(BTreeMap<u64, u8>);

    impl Fake {
        fn put(&mut self, at: u64, bytes: &[u8]) {
            for (i, b) in bytes.iter().enumerate() {
                self.0.insert(at + i as u64, *b);
            }
        }
        fn read(&self, at: u64, len: usize) -> Option<Vec<u8>> {
            (0..len as u64).map(|i| self.0.get(&(at + i)).copied()).collect()
        }
    }

    const VEH: u64 = 0x3_0000_0000;
    const PHYS: u64 = 0x3_0001_0000;
    const HANDLE: u32 = 0x0004_1234;

    fn car(kg: f32) -> Fake {
        let mut f = Fake::default();
        f.put(VEH + 0x38, &PHYS.to_le_bytes());
        f.put(PHYS + 0x22c, &kg.to_le_bytes());
        f
    }

    #[test]
    fn the_mass_is_phys_plus_0x22c_through_v_plus_0x38() {
        let f = car(1580.0);
        let read = |at, len| f.read(at, len);
        assert_eq!(read_mass(&Mem(&read), VEH), Ok(1580.0));
        let mut bad = Fake::default();
        bad.put(VEH + 0x38, &0x10u64.to_le_bytes());
        let read = |at, len| bad.read(at, len);
        assert!(read_mass(&Mem(&read), VEH).is_err(), "bad phys pointer");
        let mut no_mass = Fake::default();
        no_mass.put(VEH + 0x38, &PHYS.to_le_bytes());
        let read = |at, len| no_mass.read(at, len);
        assert!(read_mass(&Mem(&read), VEH).is_err(), "unreadable mass");
        let empty = Fake::default();
        let read = |at, len| empty.read(at, len);
        assert!(read_mass(&Mem(&read), VEH).is_err());
        assert!(read_mass(&Mem(&read), 0).is_err(), "no vehicle");
    }

    #[test]
    fn the_mass_is_read_once_per_vehicle_and_tried_again_until_it_reads() {
        let mut t = MassTrack::default();
        let empty = Fake::default();
        let read = |at, len| empty.read(at, len);
        assert_eq!(t.feed(&Mem(&read), 0, 0), (0, None), "on foot");
        // Unreadable: one line, then quiet, tried again.
        let (w, line) = t.feed(&Mem(&read), VEH, HANDLE);
        assert_eq!(w, 0);
        assert!(line.is_some_and(|l| l.contains("mass")));
        assert_eq!(t.feed(&Mem(&read), VEH, HANDLE), (0, None));
        let city = car(1580.0);
        let read_city = |at, len| city.read(at, len);
        assert_eq!(t.feed(&Mem(&read_city), VEH, HANDLE), (0, None), "one reading: not kept yet");
        let (w, line) = t.feed(&Mem(&read_city), VEH, HANDLE);
        assert_eq!(unpack_lock(w, HANDLE), Some(1580.0), "two equal readings in a row: kept");
        assert!(line.is_some_and(|l| l.contains("1580")), "the mass read is told once");
        // Kept for this vehicle, even if the memory changes or turns unreadable.
        let bus = car(10_000.0);
        let read_bus = |at, len| bus.read(at, len);
        assert_eq!(t.feed(&Mem(&read_bus), VEH, HANDLE), (w, None));
        assert_eq!(t.feed(&Mem(&read), VEH, HANDLE).0, w);
        // Another vehicle at the same address (new handle): read again; the old word never matches it.
        assert_eq!(unpack_lock(w, HANDLE + 0x10_0000), None, "stale: not this vehicle's mass");
        assert_eq!(t.feed(&Mem(&read_bus), VEH, HANDLE + 0x10_0000).0, 0);
        let (w2, _) = t.feed(&Mem(&read_bus), VEH, HANDLE + 0x10_0000);
        assert_eq!(unpack_lock(w2, HANDLE + 0x10_0000), Some(10_000.0));
        // Out of the car: nothing.
        assert_eq!(t.feed(&Mem(&read_bus), 0, 0).0, 0);
    }

    #[test]
    fn an_out_of_range_mass_is_not_published_and_read_again() {
        let mut t = MassTrack::default();
        for junk in [0.0, f32::NAN, f32::INFINITY, 120.0, 250_000.0] {
            let mut t2 = MassTrack::default();
            let f = car(junk);
            let read = |at, len| f.read(at, len);
            let (w, line) = t2.feed(&Mem(&read), VEH, HANDLE);
            assert_eq!(w, 0, "{junk}: weight 1.0");
            assert!(line.is_some_and(|l| l.contains("out of range")), "{junk}");
        }
        let zero = car(0.0);
        let read_zero = |at, len| zero.read(at, len);
        assert!(t.feed(&Mem(&read_zero), VEH, HANDLE).1.is_some());
        assert_eq!(t.feed(&Mem(&read_zero), VEH, HANDLE), (0, None), "told once per vehicle");
        // The game fills it in: kept from then on.
        let sedan = car(2205.0);
        let read_sedan = |at, len| sedan.read(at, len);
        assert_eq!(t.feed(&Mem(&read_sedan), VEH, HANDLE).0, 0);
        let (w, _) = t.feed(&Mem(&read_sedan), VEH, HANDLE);
        assert_eq!(unpack_lock(w, HANDLE), Some(2205.0));
        assert_eq!(t.feed(&Mem(&read_zero), VEH, HANDLE).0, w);
        // A new vehicle out of range is told again.
        assert!(t.feed(&Mem(&read_zero), VEH, HANDLE + 1).1.is_some_and(|l| l.contains("out of range")));
    }

    #[test]
    fn a_mass_is_kept_only_after_two_equal_readings_in_a_row() {
        // A recycled physics instance still holding another vehicle's mass for one poll is not kept.
        let mut t = MassTrack::default();
        let (city, sedan, zero, empty) = (car(1580.0), car(2205.0), car(0.0), Fake::default());
        let read_city = |at, len| city.read(at, len);
        let read_sedan = |at, len| sedan.read(at, len);
        let read_zero = |at, len| zero.read(at, len);
        let read_none = |at, len| empty.read(at, len);
        assert_eq!(t.feed(&Mem(&read_city), VEH, HANDLE).0, 0);
        assert_eq!(t.feed(&Mem(&read_sedan), VEH, HANDLE).0, 0, "changed: not kept");
        // Broken by an out-of-range or unreadable reading: starts over.
        assert_eq!(t.feed(&Mem(&read_zero), VEH, HANDLE).0, 0);
        assert_eq!(t.feed(&Mem(&read_sedan), VEH, HANDLE).0, 0);
        assert_eq!(t.feed(&Mem(&read_none), VEH, HANDLE).0, 0);
        assert_eq!(t.feed(&Mem(&read_sedan), VEH, HANDLE).0, 0);
        let (w, line) = t.feed(&Mem(&read_sedan), VEH, HANDLE);
        assert_eq!(unpack_lock(w, HANDLE), Some(2205.0));
        assert!(line.is_some_and(|l| l.contains("2205")));
        assert_eq!(t.feed(&Mem(&read_city), VEH, HANDLE).0, w, "kept for the vehicle's life");
    }
}
