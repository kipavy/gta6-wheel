//! A manual car left to itself: it rolls freely with the drive cut (`freewheel = 1`), and creeps at idle in 1st or
//! reverse when the clutch is let out slowly (`creep = 1`). Pure; the game's own triggers carry both.

/// The smallest trigger value that counts as throttle for the game, which otherwise brakes a car nobody drives.
pub const COAST_TRIGGER: u8 = 40;

/// (LT, RT) to send while the drive is cut and the brake is up. The game reads the trigger against the direction
/// of travel as the brake, so rolling backward takes LT.
pub fn coast_triggers(speed_kmh: f32) -> (u8, u8) {
    if speed_kmh < -0.5 {
        (COAST_TRIGGER, 0)
    } else {
        (0, COAST_TRIGGER)
    }
}

/// The pedal from which the clutch counts as fully in, and the one under which it is fully out.
const IN: f32 = 0.85;
const OUT: f32 = 0.15;
/// A release from `IN` to `OUT` shorter than this is a dump: no creep, the engine stalls.
pub const DUMP_S: f32 = 0.6;
/// The idle speed creeped at, and the throttle that reaches it.
const IDLE_KMH: f32 = 6.0;
const BASE: f32 = 0.14;
const GAIN: f32 = 0.06;
const MAX: f32 = 0.40;
/// More throttle for each second the car has not got going (the game holds a stopped car), and its ceiling.
const PUSH_PER_S: f32 = 0.20;
const PUSH_MAX: f32 = 0.35;
const MOVING_KMH: f32 = 2.0;
const BRAKING: f32 = 0.2;

#[derive(Clone, Copy, Debug)]
pub struct CreepIn {
    /// -1 reverse, 0 neutral.
    pub gear: i32,
    /// The clutch pedal, 1 = pressed to the floor.
    pub clutch: f32,
    pub brake: f32,
    /// The car's own speed (km/h, either sign); 0 when not known.
    pub speed_kmh: f32,
    pub dt_s: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum State {
    #[default]
    Off,
    /// The clutch was fully in, in 1st or reverse.
    Ready(i32),
    /// Coming out, for this long so far.
    Releasing(i32, f32),
    Creeping(i32),
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Creep {
    state: State,
    push: f32,
}

impl Creep {
    /// The gear the car is creeping in; None: not creeping.
    pub fn gear(&self) -> Option<i32> {
        match self.state {
            State::Releasing(g, _) | State::Creeping(g) => Some(g),
            _ => None,
        }
    }

    /// The engine idles the car along (or the clutch is still on its slow way out): no stall from a lack of gas.
    pub fn active(&self) -> bool {
        matches!(self.state, State::Releasing(..) | State::Creeping(_))
    }

    pub fn reset(&mut self) {
        *self = Creep::default();
    }

    pub fn update(&mut self, i: &CreepIn) {
        let stuck = self.active() && i.speed_kmh * (i.gear as f32) < MOVING_KMH;
        let dt = i.dt_s.clamp(0.0, 0.05);
        self.push = if !self.active() {
            0.0
        } else if stuck {
            (self.push + PUSH_PER_S * dt).min(PUSH_MAX)
        } else {
            (self.push - 2.0 * PUSH_PER_S * dt).max(0.0)
        };
        let low = i.gear == 1 || i.gear == -1;
        self.state = if !low || i.brake > BRAKING {
            // Braking to a stop in gear stalls as before; the next creep needs the clutch again.
            if low && i.clutch >= IN { State::Ready(i.gear) } else { State::Off }
        } else if i.clutch >= IN {
            State::Ready(i.gear)
        } else {
            let dt = i.dt_s.clamp(0.0, 0.05);
            let (gear, t) = match self.state {
                State::Ready(g) => (g, 0.0),
                State::Releasing(g, t) => (g, t + dt),
                State::Creeping(g) if g == i.gear => return,
                _ => {
                    self.state = State::Off;
                    return;
                }
            };
            if gear != i.gear {
                State::Off
            } else if i.clutch > OUT {
                State::Releasing(gear, t)
            } else if t >= DUMP_S {
                State::Creeping(gear)
            } else {
                State::Off
            }
        };
    }

    /// The idle throttle to add to the driver's (0 when not creeping), from the car's speed (km/h, either sign).
    pub fn throttle(&self, speed_kmh: f32) -> f32 {
        let gear = match self.state {
            State::Releasing(g, _) | State::Creeping(g) => g,
            _ => return 0.0,
        };
        let along = speed_kmh * gear as f32;
        if !along.is_finite() || along >= IDLE_KMH + 1.0 {
            return 0.0;
        }
        (BASE + GAIN * (IDLE_KMH - along.max(0.0))).clamp(0.0, MAX) + self.push
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(c: &mut Creep, gear: i32, clutch: f32, brake: f32, secs: f32) {
        for _ in 0..(secs * 100.0).round() as u32 {
            c.update(&CreepIn { gear, clutch, brake, speed_kmh: 4.0 * gear as f32, dt_s: 0.01 });
        }
    }

    fn after_release(gear: i32, secs: f32) -> Creep {
        let mut c = Creep::default();
        run(&mut c, gear, 1.0, 0.0, 0.2);
        run(&mut c, gear, 0.5, 0.0, secs);
        run(&mut c, gear, 0.0, 0.0, 0.1);
        c
    }

    #[test]
    fn a_slow_release_creeps_in_first_and_reverse() {
        for gear in [1, -1] {
            let c = after_release(gear, 1.0);
            assert!(c.active());
            assert!(c.throttle(0.0) > 0.12);
        }
    }

    #[test]
    fn a_dump_does_not() {
        assert!(!after_release(1, 0.1).active());
        let mut c = Creep::default();
        run(&mut c, 1, 1.0, 0.0, 0.2);
        run(&mut c, 1, 0.0, 0.0, 2.0);
        assert!(!c.active(), "staying out after a dump does not start it");
    }

    #[test]
    fn higher_gears_and_neutral_never_creep() {
        for gear in [0, 2, 3, 6] {
            assert!(!after_release(gear, 2.0).active(), "{gear}");
        }
    }

    #[test]
    fn the_brake_ends_it_until_the_clutch_goes_in_again() {
        let mut c = after_release(1, 1.0);
        run(&mut c, 1, 0.0, 0.8, 0.1);
        assert!(!c.active());
        run(&mut c, 1, 0.0, 0.0, 2.0);
        assert!(!c.active());
    }

    #[test]
    fn a_change_of_gear_ends_it() {
        let mut c = after_release(1, 1.0);
        run(&mut c, 2, 0.0, 0.0, 0.1);
        assert!(!c.active());
    }

    #[test]
    fn a_car_entered_in_gear_does_not_creep() {
        let mut c = Creep::default();
        run(&mut c, 1, 0.0, 0.0, 2.0);
        assert!(!c.active());
    }

    #[test]
    fn the_throttle_fades_out_at_idle_speed_in_the_gear_direction() {
        let c = after_release(1, 1.0);
        assert!(c.throttle(0.0) > c.throttle(5.0));
        assert_eq!(c.throttle(7.5), 0.0);
        let r = after_release(-1, 1.0);
        assert!(r.throttle(-5.0) < r.throttle(0.0));
        assert_eq!(r.throttle(-7.5), 0.0);
    }

    #[test]
    fn a_car_that_does_not_get_going_gets_more_throttle() {
        let mut c = after_release(1, 1.0);
        let before = c.throttle(0.0);
        for _ in 0..300 {
            c.update(&CreepIn { gear: 1, clutch: 0.0, brake: 0.0, speed_kmh: 0.0, dt_s: 0.01 });
        }
        assert!(c.throttle(0.0) > before + 0.3);
        assert!(c.throttle(0.0) <= MAX + PUSH_MAX);
    }

    #[test]
    fn coasting_uses_the_trigger_of_the_direction_of_travel() {
        assert_eq!(coast_triggers(20.0), (0, COAST_TRIGGER));
        assert_eq!(coast_triggers(0.0), (0, COAST_TRIGGER));
        assert_eq!(coast_triggers(-2.0), (COAST_TRIGGER, 0));
    }
}
