//! Who drives, the wheel or a gamepad (`pad_takeover = 1`): picking up a pad pauses the wheel, touching the wheel, a
//! pedal or a wheel button takes over again. Pure: fed every tick with the real pads' driving inputs and the wheel's.

use crate::types::WheelInput;

/// The real pads' driving inputs, the strongest of each over every pad (raw, before the mod mutes anything).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PadDrive {
    /// Left stick X, as a distance from the centre (0..32767).
    pub lx: u16,
    pub lt: u8,
    pub rt: u8,
}

impl PadDrive {
    pub fn with(self, lx: i16, lt: u8, rt: u8) -> PadDrive {
        PadDrive { lx: self.lx.max(lx.unsigned_abs()), lt: self.lt.max(lt), rt: self.rt.max(rt) }
    }
}

/// A pad is picked up: a trigger past 30% or the stick past half, held [`PAD_HOLD_MS`]...
const TRIGGER_ON: u8 = 77;
const STICK_ON: u16 = 16_384;
pub const PAD_HOLD_MS: u64 = 150;
/// ...having been at rest before (under these), so a drifting stick or a stuck trigger never counts.
const TRIGGER_REST: u8 = 38;
const STICK_REST: u16 = 8_000;
/// And not within this long of the wheel itself moving: a wheel that Windows also lists as a gamepad moves both.
pub const WHEEL_QUIET_MS: u64 = 500;
/// What counts as the wheel moving while it drives (of the steering's -1..1, of a pedal's travel).
const STEER_STIR: f32 = 0.01;
const PEDAL_STIR: f32 = 0.05;
/// After the pause the steering is not looked at for this long: the wheel may roll as its forces let go.
pub const SETTLE_MS: u64 = 800;
/// Taking over again: the wheel turned this far (degrees), or a pedal pressed this much further, held [`WHEEL_HOLD_MS`].
const RETAKE_DEG: f32 = 20.0;
const RETAKE_PEDAL: f32 = 0.15;
pub const WHEEL_HOLD_MS: u64 = 80;

/// What one tick knows.
#[derive(Clone, Copy, Debug)]
pub struct Tick<'a> {
    pub now_ms: u64,
    /// `pad_takeover = 1`, a real wheel (not `fake_wheel`, where the pad is the wheel) and no test pilot.
    pub enabled: bool,
    /// The player is at the wheel of a car or a boat (whether the mod drives it or not).
    pub seated: bool,
    /// The game window is focused and the mod's menu closed.
    pub listening: bool,
    /// The game's auto-drive drives: the wheel turns by itself.
    pub autodrive: bool,
    pub pads: PadDrive,
    /// The wheel's input; `None`: not read this tick.
    pub wheel: Option<&'a WheelInput>,
    pub wheel_range_deg: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    ToPad,
    ToWheel,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Takeover {
    paused: bool,
    /// The pads have been at rest since the last change.
    armed: bool,
    /// Since when a pad is pressed, or the wheel is past a retake threshold.
    since: Option<u64>,
    /// Driving: the wheel as of its last movement, and when that was.
    reference: Option<WheelInput>,
    stirred: Option<u64>,
    /// Paused: when the pause began, the steering it is measured from, the lowest each pedal has been.
    paused_at: u64,
    steer0: f32,
    floor: [f32; 3],
    buttons: u128,
    pov: Option<u16>,
}

impl Takeover {
    /// The wheel is paused: no steering, pedals or forces.
    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn update(&mut self, t: &Tick) -> Option<Change> {
        if !t.enabled || !t.seated {
            // Out of the seat, or turned off: the wheel's again, and the pads must be seen at rest first.
            let was = self.paused;
            *self = Takeover::default();
            return was.then_some(Change::ToWheel);
        }
        let Some(w) = t.wheel.filter(|_| t.listening) else {
            self.since = None;
            self.armed = false;
            self.reference = None;
            return None;
        };
        if self.paused {
            self.while_paused(t, w)
        } else {
            self.while_driving(t, w)
        }
    }

    fn while_driving(&mut self, t: &Tick, w: &WheelInput) -> Option<Change> {
        let moved = self.reference.is_some_and(|r| {
            (!t.autodrive && (w.steer - r.steer).abs() > STEER_STIR)
                || (w.gas - r.gas).abs() > PEDAL_STIR
                || (w.brake - r.brake).abs() > PEDAL_STIR
                || (w.clutch - r.clutch).abs() > PEDAL_STIR
                || w.buttons != r.buttons
                || w.pov != r.pov
        });
        if moved || self.reference.is_none() {
            self.reference = Some(*w);
        }
        if moved {
            self.stirred = Some(t.now_ms);
        }
        let p = t.pads;
        // While the wheel turns by itself a stick that moves with it would look like a pad: triggers only.
        let stick = !t.autodrive && p.lx >= STICK_ON;
        let pressed = stick || p.lt >= TRIGGER_ON || p.rt >= TRIGGER_ON;
        if p.lx < STICK_REST && p.lt < TRIGGER_REST && p.rt < TRIGGER_REST {
            self.armed = true;
        }
        if !pressed || !self.armed {
            self.since = None;
            return None;
        }
        if self.stirred.is_some_and(|at| t.now_ms.saturating_sub(at) < WHEEL_QUIET_MS) {
            self.since = None;
            self.armed = false;
            return None;
        }
        let since = *self.since.get_or_insert(t.now_ms);
        if t.now_ms.saturating_sub(since) < PAD_HOLD_MS {
            return None;
        }
        *self = Takeover {
            paused: true,
            paused_at: t.now_ms,
            steer0: w.steer,
            floor: [w.gas, w.brake, w.clutch],
            buttons: w.buttons,
            pov: w.pov,
            ..Takeover::default()
        };
        Some(Change::ToPad)
    }

    fn while_paused(&mut self, t: &Tick, w: &WheelInput) -> Option<Change> {
        let pressed = w.buttons & !self.buttons != 0 || (w.pov.is_some() && w.pov != self.pov);
        (self.buttons, self.pov) = (w.buttons, w.pov);
        let pedals = [w.gas, w.brake, w.clutch];
        let mut past = false;
        for (floor, v) in self.floor.iter_mut().zip(pedals) {
            *floor = floor.min(v);
            past |= v - *floor > RETAKE_PEDAL;
        }
        if t.now_ms.saturating_sub(self.paused_at) < SETTLE_MS {
            self.steer0 = w.steer;
        } else {
            past |= (w.steer - self.steer0).abs() * t.wheel_range_deg / 2.0 > RETAKE_DEG;
        }
        if !past {
            self.since = None;
        } else {
            let since = *self.since.get_or_insert(t.now_ms);
            if t.now_ms.saturating_sub(since) < WHEEL_HOLD_MS {
                past = false;
            }
        }
        if !(pressed || past) {
            return None;
        }
        *self = Takeover::default();
        Some(Change::ToWheel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wheel() -> WheelInput {
        WheelInput { steer: 0.0, gas: 0.0, brake: 0.0, clutch: 0.0, buttons: 0, pov: None }
    }

    const REST: PadDrive = PadDrive { lx: 600, lt: 0, rt: 0 };
    const GAS: PadDrive = PadDrive { lx: 600, lt: 0, rt: 200 };

    struct Rig {
        t: Takeover,
        now: u64,
        enabled: bool,
        seated: bool,
        listening: bool,
        autodrive: bool,
    }

    impl Rig {
        fn new() -> Rig {
            Rig { t: Takeover::default(), now: 0, enabled: true, seated: true, listening: true, autodrive: false }
        }

        /// `ms` of ticks with these inputs; the changes seen.
        fn run(&mut self, ms: u64, pads: PadDrive, w: WheelInput) -> Vec<Change> {
            let mut out = Vec::new();
            for _ in 0..ms / 4 {
                self.now += 4;
                out.extend(self.t.update(&Tick {
                    now_ms: self.now,
                    enabled: self.enabled,
                    seated: self.seated,
                    listening: self.listening,
                    autodrive: self.autodrive,
                    pads,
                    wheel: Some(&w),
                    wheel_range_deg: 900.0,
                }));
            }
            out
        }

        fn paused() -> Rig {
            let mut r = Rig::new();
            r.run(600, REST, wheel());
            assert_eq!(r.run(300, GAS, wheel()), [Change::ToPad]);
            r
        }
    }

    #[test]
    fn a_trigger_or_the_stick_held_picks_up_the_pad() {
        let mut r = Rig::paused();
        assert!(r.t.paused());
        r = Rig::new();
        r.run(600, REST, wheel());
        assert_eq!(r.run(300, PadDrive { lx: 30_000, ..REST }, wheel()), [Change::ToPad]);
    }

    #[test]
    fn noise_drift_and_a_brush_do_not() {
        let mut r = Rig::new();
        r.run(600, REST, wheel());
        assert_eq!(r.run(5000, PadDrive { lx: 12_000, lt: 60, rt: 70 }, wheel()), []);
        r.run(600, REST, wheel());
        assert_eq!(r.run(100, GAS, wheel()), [], "shorter than the hold");
        assert_eq!(r.run(600, REST, wheel()), []);
    }

    #[test]
    fn a_trigger_stuck_from_the_start_never_counts() {
        let mut r = Rig::new();
        assert_eq!(r.run(10_000, GAS, wheel()), []);
    }

    #[test]
    fn a_wheel_listed_as_a_gamepad_does_not_pause_itself() {
        let mut r = Rig::new();
        r.run(600, REST, wheel());
        for k in 1..=10 {
            let v = k as f32 / 10.0;
            let pads = PadDrive { rt: (v * 255.0) as u8, ..REST };
            assert_eq!(r.run(40, pads, WheelInput { gas: v, ..wheel() }), []);
        }
        assert_eq!(r.run(5000, GAS, WheelInput { gas: 1.0, ..wheel() }), [], "nor held afterwards");
    }

    #[test]
    fn auto_drive_turning_the_wheel_changes_nothing() {
        let mut r = Rig::new();
        r.autodrive = true;
        for k in 0..50 {
            let steer = (k as f32 / 5.0).sin();
            assert_eq!(r.run(40, PadDrive { lx: 30_000, ..REST }, WheelInput { steer, ..wheel() }), []);
        }
        r.run(600, REST, wheel());
        assert_eq!(r.run(300, GAS, wheel()), [Change::ToPad], "a trigger still picks up the pad");
    }

    #[test]
    fn the_wheel_rolling_as_the_forces_let_go_does_not_take_over() {
        let mut r = Rig::paused();
        assert_eq!(r.run(400, GAS, WheelInput { steer: 0.2, ..wheel() }), []);
        assert_eq!(r.run(2000, GAS, WheelInput { steer: 0.21, ..wheel() }), []);
        assert!(r.t.paused());
    }

    #[test]
    fn turning_the_wheel_takes_over() {
        let mut r = Rig::paused();
        r.run(1000, REST, wheel());
        assert_eq!(r.run(400, REST, WheelInput { steer: 0.03, ..wheel() }), [], "13 degrees");
        assert_eq!(r.run(400, REST, WheelInput { steer: 0.06, ..wheel() }), [Change::ToWheel]);
    }

    #[test]
    fn a_pedal_takes_over_but_releasing_one_does_not() {
        let mut r = Rig::new();
        let held = WheelInput { brake: 0.6, ..wheel() };
        r.run(1200, REST, held);
        assert_eq!(r.run(300, GAS, held), [Change::ToPad]);
        assert_eq!(r.run(1000, REST, wheel()), [], "let go");
        assert_eq!(r.run(1000, REST, WheelInput { brake: 0.1, ..wheel() }), [], "noise");
        assert_eq!(r.run(400, REST, WheelInput { brake: 0.3, ..wheel() }), [Change::ToWheel]);
    }

    #[test]
    fn a_wheel_button_or_the_hat_takes_over_at_once() {
        let mut r = Rig::paused();
        assert_eq!(r.run(4, GAS, WheelInput { buttons: 8, ..wheel() }), [Change::ToWheel]);
        let mut r = Rig::paused();
        assert_eq!(r.run(4, GAS, WheelInput { pov: Some(9000), ..wheel() }), [Change::ToWheel]);
    }

    #[test]
    fn after_taking_over_the_pad_must_come_to_rest_before_it_counts_again() {
        let mut r = Rig::paused();
        r.run(4, GAS, WheelInput { buttons: 8, ..wheel() });
        assert_eq!(r.run(5000, GAS, WheelInput { buttons: 8, ..wheel() }), []);
        r.run(600, REST, WheelInput { buttons: 8, ..wheel() });
        assert_eq!(r.run(300, GAS, WheelInput { buttons: 8, ..wheel() }), [Change::ToPad]);
    }

    #[test]
    fn off_fake_wheel_or_out_of_the_seat_the_wheel_is_never_paused() {
        let mut r = Rig::new();
        r.enabled = false;
        r.run(600, REST, wheel());
        assert_eq!(r.run(2000, GAS, wheel()), []);
        let mut r = Rig::paused();
        r.enabled = false;
        assert_eq!(r.run(4, GAS, wheel()), [Change::ToWheel]);
        let mut r = Rig::paused();
        r.seated = false;
        assert_eq!(r.run(4, GAS, wheel()), [Change::ToWheel]);
        assert!(!r.t.paused());
    }

    #[test]
    fn nothing_changes_while_unfocused_or_in_the_menu() {
        let mut r = Rig::new();
        r.run(600, REST, wheel());
        r.listening = false;
        assert_eq!(r.run(2000, GAS, wheel()), []);
        let mut r = Rig::paused();
        r.listening = false;
        assert_eq!(r.run(2000, REST, WheelInput { buttons: 1, ..wheel() }), []);
        assert!(r.t.paused());
    }

    #[test]
    fn the_strongest_of_several_pads() {
        let p = PadDrive::default().with(-20_000, 10, 0).with(5000, 3, 90);
        assert_eq!(p, PadDrive { lx: 20_000, lt: 10, rt: 90 });
        assert_eq!(PadDrive::default().with(i16::MIN, 0, 0).lx, 32_768);
    }
}
