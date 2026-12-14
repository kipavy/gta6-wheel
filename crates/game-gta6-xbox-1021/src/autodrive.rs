//! The game's auto-drive, detected for the vehicle the wheel drives. Run 15 (`research = 1`, the auto-drive scan):
//! the u32 at C0C+0x9c, and the same at C0C+0xa8 (C0C: the vehicle's component 0x0c, the controls store), reads 1
//! while the player drives and 0 while the game's auto-drive drives; exactly 4 changes in the session, at the start
//! and end of both auto-drive spells (the player starts it from the cinematic camera by holding Square/X, and leaves
//! it by holding it again). Run 17: in a car just stolen or lockpicked, both read 0 from entry and through 45 s of
//! manual driving, so a level (0 = auto-drive) cannot be trusted: only the change from 1 to 0 is.
//!
//! The seat poller reads both words every poll (50 ms) while the wheel drives a car. Auto-drive turns on at an edge:
//! the pair read 1 (both non-zero) three reads in a row on this vehicle, then 0 (both zero) three reads in a row, the
//! first of them at least 2 s after the last seat or vehicle change. A vehicle at 0 from entry is never auto-drive
//! until the pair has read 1. Off again once the pair is not 0 two reads in a row. A failed read keeps the state (and
//! the counts); leaving the vehicle, a seat change or another vehicle turns it off at once. The state goes to
//! [`crate::steering::set_autodrive`] (direct steering stands aside) and, while it is on, the game's steering Y+0x1b8
//! is published for the wheel's follow. Reads only: nothing is written to the game.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

use crate::player::{ptr_ok, veh_comp, Mem};
use crate::research::{SIM_STEER, VEH_COMP_CONTROLS};

/// In C0C: the two words that read 1 while the player drives, 0 while the game's auto-drive drives.
pub(crate) const C0C_DRIVER: u64 = 0x9c;
pub(crate) const C0C_DRIVER2: u64 = 0xa8;
/// Reads in a row at 1 before a change to 0 counts.
pub(crate) const ARM_READS: u32 = 3;
/// Reads in a row to turn auto-drive on (at 0), and off (not at 0).
pub(crate) const ENTER_READS: u32 = 3;
pub(crate) const EXIT_READS: u32 = 2;
/// After a seat or vehicle change, a change to 0 this soon is not followed.
pub(crate) const GUARD_MS: u64 = 2_000;
/// Driving this long without the pair at 1: told once.
pub(crate) const NEVER_ONE_MS: u64 = 10_000;

/// Both words of the vehicle of ECS `handle`, or None when a read fails.
pub(crate) fn read_flags(m: &Mem, base: u64, handle: u32) -> Option<(u32, u32)> {
    let (c0c, _) = veh_comp(m, base, handle, VEH_COMP_CONTROLS)?;
    if !ptr_ok(c0c) {
        return None;
    }
    Some((m.u32(c0c + C0C_DRIVER)?, m.u32(c0c + C0C_DRIVER2)?))
}

/// The detection for the vehicle the wheel drives.
#[derive(Debug, Default)]
pub(crate) struct Detect {
    veh: u64,
    handle: u32,
    /// When this vehicle (or seat) was first polled, on the poller's clock (ms).
    since: u64,
    on: bool,
    /// Reads in a row at 1, and at 0 (a read with one word zero breaks both).
    ones: u32,
    zeros: u32,
    /// The run at 1 before the current zeros was long enough, and the zeros began after the guard.
    armed: bool,
    /// Reads in a row not at 0 while on.
    exit: u32,
    /// The pair read 1 at least once in this vehicle.
    seen_one: bool,
    told_entry: bool,
    told_never: bool,
    lines: Vec<String>,
}

impl Detect {
    /// Whether auto-drive is on.
    pub(crate) fn on(&self) -> bool {
        self.on
    }

    /// One poll at `now` (ms): `veh`/`handle` the vehicle the wheel drives (0: none; the player is its seated
    /// driver) and its two words (None: a read failed). Returns the new state when it changes.
    pub(crate) fn feed(&mut self, now: u64, veh: u64, handle: u32, flags: Option<(u32, u32)>) -> Option<bool> {
        let mut changed = None;
        if (veh, handle) != (self.veh, self.handle) {
            if self.on {
                changed = Some(false);
            }
            let lines = std::mem::take(&mut self.lines);
            *self = Detect { veh, handle, since: now, lines, ..Detect::default() };
        }
        if veh == 0 {
            return changed;
        }
        let driven = now.saturating_sub(self.since);
        if !self.seen_one && !self.told_never && driven >= NEVER_ONE_MS {
            self.told_never = true;
            self.lines.push("autodrive: flag never 1 in this vehicle; auto-drive not followed here".to_owned());
        }
        // A failed read keeps the state (and the counts so far).
        let Some((a, b)) = flags else { return changed };
        if !self.told_entry {
            self.told_entry = true;
            self.lines.push(format!("autodrive: flag at entry = {a}/{b} (vehicle {veh:#x})"));
        }
        let one = a != 0 && b != 0;
        let zero = a == 0 && b == 0;
        if one {
            self.seen_one = true;
            self.zeros = 0;
            self.ones += 1;
            // A new run at 1 must be long enough on its own.
            self.armed = self.ones >= ARM_READS;
        } else if zero {
            self.ones = 0;
            self.zeros += 1;
            if driven < GUARD_MS {
                self.armed = false;
            }
        } else {
            self.ones = 0;
            self.zeros = 0;
        }
        if self.on {
            if zero {
                self.exit = 0;
                return changed;
            }
            self.exit += 1;
            if self.exit >= EXIT_READS {
                self.on = false;
                self.exit = 0;
                return Some(false);
            }
        } else if zero && self.armed && self.zeros >= ENTER_READS {
            self.on = true;
            self.exit = 0;
            // Used: the next spell needs its own change from 1.
            self.armed = false;
            return Some(true);
        }
        changed
    }

    /// The log lines since the last call.
    pub(crate) fn take_lines(&mut self) -> Vec<String> {
        std::mem::take(&mut self.lines)
    }

    /// A seat change (published by the poller): off at once, and the guard starts over. Returns true if it was on.
    pub(crate) fn seat_changed(&mut self) -> bool {
        let was = self.on;
        let lines = std::mem::take(&mut self.lines);
        *self = Detect { lines, ..Detect::default() };
        was
    }
}

/// The line for a change of state.
pub(crate) fn line(on: bool, veh: u64) -> String {
    if on {
        format!("autodrive: on (vehicle {veh:#x})")
    } else {
        "autodrive: off".to_owned()
    }
}

/// The last two words read, for the research line: the word in the low 32 bits, bit 32 set when it was read.
static FLAG_9C: AtomicU64 = AtomicU64::new(0);
static FLAG_A8: AtomicU64 = AtomicU64::new(0);
const READ: u64 = 1 << 32;
/// The game's steering Y+0x1b8 in the wheel's sign, as [`crate::vehicle::pack_lock`] packs it with the handle; 0
/// while auto-drive is off or unread.
static STEER: AtomicU64 = AtomicU64::new(0);

/// The poller: the words as read this poll (None: unread, or no vehicle).
pub(crate) fn publish_flags(flags: Option<(u32, u32)>) {
    let (a, b) = flags.map_or((0, 0), |(a, b)| (READ | u64::from(a), READ | u64::from(b)));
    FLAG_9C.store(a, SeqCst);
    FLAG_A8.store(b, SeqCst);
}

/// The poller: the game's steering (its own sign, left positive) of the vehicle of `handle` while auto-drive is on,
/// else None.
pub(crate) fn publish_steer(handle: u32, game: Option<f32>) {
    let wheel = game.filter(|g| g.is_finite()).map(crate::steering::wheel_steer);
    STEER.store(crate::vehicle::pack_lock(handle, wheel), SeqCst);
}

/// The poller, while auto-drive is on: the game's steering Y+0x1b8 of the drivetrain sim `sim` (0: none).
pub(crate) fn read_steer(m: &Mem, sim: u64) -> Option<f32> {
    if !ptr_ok(sim) {
        return None;
    }
    m.f32(sim + SIM_STEER)
}

/// Whether the game's auto-drive drives the vehicle the wheel drives. Cheap: callable from any thread.
pub fn autodrive_on() -> bool {
    crate::steering::autodrive()
}

/// The game's steering while its auto-drive drives (-1..1 of the full lock, in the wheel's sign: positive = right),
/// None otherwise or while unread. Cheap: callable from any thread.
pub fn autodrive_steer() -> Option<f32> {
    let (veh, handle) = crate::player::wheel_vehicle_and_handle();
    if veh == 0 || !autodrive_on() {
        return None;
    }
    crate::vehicle::unpack_lock(STEER.load(SeqCst), handle)
}

/// For the research line: `ad=0 ad9c=1 ada8=1` (`?` for a word not read).
pub(crate) fn research_text() -> String {
    let w = |v: u64| if v & READ != 0 { (v as u32).to_string() } else { "?".to_owned() };
    format!(
        "ad={} ad9c={} ada8={}",
        u8::from(autodrive_on()),
        w(FLAG_9C.load(SeqCst)),
        w(FLAG_A8.load(SeqCst))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const VEH: u64 = 0x1_0000_0040;
    const H: u32 = 0x0004_0007;
    const DRIVE: Option<(u32, u32)> = Some((1, 1));
    const AUTO: Option<(u32, u32)> = Some((0, 0));

    /// The detector on the poller's clock: one read every 50 ms.
    #[derive(Default)]
    struct Poll {
        d: Detect,
        t: u64,
    }

    impl Poll {
        /// One read of `veh`/`handle`.
        fn at(&mut self, veh: u64, handle: u32, r: Option<(u32, u32)>) -> Option<bool> {
            let c = self.d.feed(self.t, veh, handle, r);
            self.t += 50;
            c
        }
        /// Reads of VEH/H, and the changes.
        fn run(&mut self, reads: &[Option<(u32, u32)>]) -> Vec<Option<bool>> {
            reads.iter().map(|&r| self.at(VEH, H, r)).collect()
        }
        /// Enters VEH (one failed read) and drives past the 2 s guard.
        fn entered() -> Self {
            let mut p = Poll::default();
            p.run(&[None]);
            p.t += GUARD_MS;
            p
        }
        /// From off, after the guard: 1 then 0, auto-drive on.
        fn turn_on(&mut self) {
            assert_eq!(self.run(&[DRIVE, DRIVE, DRIVE, AUTO, AUTO, AUTO]), [None, None, None, None, None, Some(true)]);
        }
    }

    #[test]
    fn a_vehicle_at_zero_from_entry_is_never_auto_drive() {
        let mut p = Poll::default();
        // A stolen car (run 17): 0 from entry, 45 s of manual driving.
        assert!(p.run(&[AUTO; 900]).iter().all(Option::is_none));
        assert!(!p.d.on());
        assert_eq!(
            p.d.take_lines(),
            [
                "autodrive: flag at entry = 0/0 (vehicle 0x100000040)",
                "autodrive: flag never 1 in this vehicle; auto-drive not followed here",
            ]
        );
        // Seen at 1 at last: then a 1 to 0 change is followed.
        p.turn_on();
        assert!(p.d.take_lines().is_empty());
    }

    #[test]
    fn one_then_zero_turns_it_on_after_three_reads_and_two_reads_at_one_turn_it_off() {
        let mut p = Poll::entered();
        assert_eq!(p.run(&[DRIVE, DRIVE, DRIVE, AUTO, AUTO]), [None; 5]);
        assert!(!p.d.on(), "two reads at 0 are not enough");
        assert_eq!(p.at(VEH, H, AUTO), Some(true), "the third");
        assert!(p.d.on());
        assert_eq!(p.run(&[AUTO, AUTO, DRIVE]), [None; 3]);
        assert!(p.d.on(), "one read at 1 is not enough");
        assert_eq!(p.at(VEH, H, DRIVE), Some(false), "the second");
        assert!(!p.d.on());
        // Two reads at 1 are not a new edge: the pair needs three in a row first.
        assert_eq!(p.run(&[AUTO; 10]), [None; 10]);
        p.turn_on();
    }

    #[test]
    fn the_pair_must_read_one_three_times_in_a_row_before_the_zeros() {
        let mut p = Poll::entered();
        assert_eq!(p.run(&[DRIVE, DRIVE, AUTO, AUTO, AUTO, AUTO]), [None; 6], "two reads at 1");
        assert_eq!(p.run(&[DRIVE, DRIVE, Some((1, 0)), DRIVE, AUTO, AUTO, AUTO]), [None; 7], "interrupted by one word");
        p.turn_on();
    }

    #[test]
    fn the_edge_must_come_two_seconds_after_a_seat_or_vehicle_change() {
        // Entry at 1, then 0 within 2 s: not followed, even when the 0 lasts.
        let mut p = Poll::default();
        assert_eq!(p.run(&[DRIVE, DRIVE, DRIVE]), [None; 3]);
        assert!(p.run(&[AUTO; 100]).iter().all(Option::is_none));
        assert!(!p.d.on());
        // The first 0 at 2 s exactly: followed.
        let mut p = Poll::default();
        p.run(&[DRIVE]);
        p.t = GUARD_MS - 150;
        assert_eq!(p.run(&[DRIVE, DRIVE, DRIVE, AUTO, AUTO, AUTO]), [None, None, None, None, None, Some(true)]);
        // A seat change: the guard starts over.
        let mut p = Poll::entered();
        p.run(&[DRIVE; 3]);
        assert!(!p.d.seat_changed());
        assert_eq!(p.run(&[DRIVE, DRIVE, DRIVE, AUTO, AUTO, AUTO, AUTO]), [None; 7]);
        p.t += GUARD_MS;
        p.turn_on();
        // Another vehicle: the same.
        let mut p = Poll::entered();
        p.run(&[DRIVE; 3]);
        let other = |p: &mut Poll, r| p.at(VEH + 0x100, H, r);
        assert_eq!([DRIVE, DRIVE, DRIVE, AUTO, AUTO, AUTO].map(|r| other(&mut p, r)), [None; 6]);
        p.t += GUARD_MS;
        assert_eq!([DRIVE, DRIVE, DRIVE, AUTO, AUTO, AUTO].map(|r| other(&mut p, r)), [None, None, None, None, None, Some(true)]);
    }

    #[test]
    fn an_interrupted_streak_starts_over() {
        let mut p = Poll::entered();
        assert_eq!(p.run(&[DRIVE, DRIVE, DRIVE, AUTO, AUTO, DRIVE, AUTO, AUTO, AUTO]), [None; 9]);
        assert!(!p.d.on(), "the 1 between broke the zeros, and only one read at 1 came before the last ones");
        p.turn_on();
        assert_eq!(p.run(&[DRIVE, AUTO, DRIVE]), [None; 3]);
        assert!(p.d.on());
    }

    #[test]
    fn both_words_must_read_zero() {
        let mut p = Poll::entered();
        p.run(&[DRIVE; 3]);
        for flags in [Some((0, 1)), Some((1, 0)), Some((0, 2))] {
            assert_eq!(p.run(&[flags; 5]), [None; 5], "{flags:?}");
            assert!(!p.d.on());
        }
        // Both non-zero counts as 1.
        assert_eq!(p.run(&[Some((5, 5)); 3]), [None; 3]);
        assert_eq!(p.run(&[AUTO; 3]), [None, None, Some(true)]);
        // On: one word back to non-zero counts as the player's.
        assert_eq!(p.run(&[Some((0, 1)), Some((1, 0))]), [None, Some(false)]);
    }

    #[test]
    fn a_failed_read_keeps_the_state() {
        let mut p = Poll::entered();
        assert_eq!(p.run(&[DRIVE, None, DRIVE, None, DRIVE, AUTO, None, AUTO, None, None]), [None; 10]);
        assert_eq!(p.at(VEH, H, AUTO), Some(true), "failed reads are not counted, nor do they break a streak");
        assert_eq!(p.run(&[None; 10]), [None; 10]);
        assert!(p.d.on(), "unreadable: still on");
        assert_eq!(p.run(&[DRIVE, None, DRIVE]), [None, None, Some(false)]);
        assert_eq!(p.run(&[None; 10]), [None; 10]);
        assert!(!p.d.on(), "unreadable: still off");
    }

    #[test]
    fn leaving_the_vehicle_a_seat_change_or_another_vehicle_turns_it_off() {
        let mut p = Poll::entered();
        p.turn_on();
        assert_eq!(p.at(0, 0, None), Some(false), "on foot (or a passenger)");
        assert_eq!(p.at(0, 0, None), None);
        // Back in: counted from the start (the guard, then 1 then 0).
        assert_eq!(p.run(&[AUTO; 3]), [None; 3]);
        p.t += GUARD_MS;
        p.turn_on();
        assert_eq!(p.at(VEH + 0x100, H, AUTO), Some(false), "another vehicle: off");
        assert!(!p.d.on());
        assert_eq!(p.at(VEH + 0x100, H, AUTO), None, "and its 0 from entry is not followed");
        let mut p = Poll::entered();
        p.turn_on();
        assert_eq!(p.at(VEH, H + 1, AUTO), Some(false), "the same address, another vehicle (handle)");
        let mut p = Poll::entered();
        p.turn_on();
        assert!(p.d.seat_changed(), "a seat change: was on");
        assert!(!p.d.on());
        assert!(!p.d.seat_changed());
        assert_eq!(p.run(&[AUTO; 3]), [None; 3], "still off after it");
    }

    #[test]
    fn the_entry_line_gives_the_first_read_and_the_never_line_comes_once_after_ten_seconds() {
        let mut p = Poll::default();
        assert_eq!(p.run(&[None, None, Some((1, 0))]), [None; 3]);
        assert_eq!(p.d.take_lines(), ["autodrive: flag at entry = 1/0 (vehicle 0x100000040)"], "the first read made");
        p.t = NEVER_ONE_MS - 50;
        p.run(&[AUTO]);
        assert!(p.d.take_lines().is_empty(), "not yet 10 s");
        p.run(&[AUTO, AUTO, None, AUTO]);
        assert_eq!(p.d.take_lines(), ["autodrive: flag never 1 in this vehicle; auto-drive not followed here"]);
        p.run(&[AUTO; 100]);
        assert!(p.d.take_lines().is_empty(), "once");
        // Seen at 1 once: no such line.
        let mut p = Poll::default();
        p.run(&[DRIVE]);
        p.run(&[AUTO; 400]);
        assert_eq!(p.d.take_lines(), ["autodrive: flag at entry = 1/1 (vehicle 0x100000040)"]);
        // Each vehicle tells its own entry.
        p.at(VEH + 0x100, H, Some((0, 0)));
        assert_eq!(p.d.take_lines(), ["autodrive: flag at entry = 0/0 (vehicle 0x100000140)"]);
    }

    #[test]
    fn the_lines_say_on_with_the_vehicle_and_off() {
        assert_eq!(line(true, 0x1234_5670), "autodrive: on (vehicle 0x12345670)");
        assert_eq!(line(false, 0x1234_5670), "autodrive: off");
    }

    /// The statics as the poller and the runtime use them (tests run on one thread in this crate).
    #[test]
    fn the_steering_is_published_in_the_wheels_sign_only_while_auto_drive_is_on() {
        crate::player::test_publish(Some(crate::player::PlayerVehicle {
            ptr: VEH as usize,
            handle: H,
            driver: true,
            kind: crate::player::VehicleKind::Car,
        }));
        crate::steering::set_autodrive(false);
        publish_steer(H, Some(0.25));
        assert_eq!(autodrive_steer(), None, "off: nothing");
        crate::steering::set_autodrive(true);
        assert!(autodrive_on());
        // The game's +0.25 is to the left: the wheel's -0.25.
        assert_eq!(autodrive_steer(), Some(-0.25));
        publish_steer(H + 1, Some(0.25));
        assert_eq!(autodrive_steer(), None, "another vehicle's");
        publish_steer(H, None);
        assert_eq!(autodrive_steer(), None, "unread");
        publish_steer(H, Some(f32::NAN));
        assert_eq!(autodrive_steer(), None, "not a number");
        publish_flags(AUTO);
        assert_eq!(research_text(), "ad=1 ad9c=0 ada8=0");
        crate::steering::set_autodrive(false);
        publish_flags(Some((1, 1)));
        assert_eq!(research_text(), "ad=0 ad9c=1 ada8=1");
        publish_flags(None);
        assert_eq!(research_text(), "ad=0 ad9c=? ada8=?");
        crate::player::test_publish(None);
    }

    /// Sparse fake memory: any byte not written is unreadable.
    #[derive(Default)]
    struct World(std::collections::BTreeMap<u64, u8>);

    impl World {
        fn put(&mut self, at: u64, bytes: &[u8]) {
            for (i, b) in bytes.iter().enumerate() {
                self.0.insert(at + i as u64, *b);
            }
        }
        fn read(&self, at: u64, len: usize) -> Option<Vec<u8>> {
            (0..len as u64).map(|i| self.0.get(&(at + i)).copied()).collect()
        }
    }

    #[test]
    fn the_steering_is_read_at_y_0x1b8_of_the_sim() {
        let mut w = World::default();
        let sim = 0x2_0000_0000u64;
        w.put(sim + 0x2e30 + 0x1b8, &0.5f32.to_le_bytes());
        let read = |at: u64, len: usize| w.read(at, len);
        let m = Mem(&read);
        assert_eq!(read_steer(&m, sim), Some(0.5));
        assert_eq!(read_steer(&m, sim + 0x1000), None, "unreadable");
        assert_eq!(read_steer(&m, 0), None, "no sim");
    }
}
