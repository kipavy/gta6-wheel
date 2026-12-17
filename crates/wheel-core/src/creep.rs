//! A manual car left to itself: it rolls freely with the drive cut (`freewheel = 1`), and creeps at idle in 1st or
//! reverse when the clutch is let out slowly, idles along in the higher gears and brakes on the engine (`creep = 1`). Pure; the game's own triggers carry both.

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

/// The speed (km/h) a gear idles at: the vehicle's own (`own`, from its gearbox) within sane bounds, and in the
/// higher gears clear of the stall speed; a typical car's without it.
pub fn idle_kmh(gear: i32, own: Option<f32>) -> f32 {
    if let Some(v) = own.filter(|v| v.is_finite() && *v > 0.5) {
        return if gear.abs() <= 1 { v.clamp(3.0, 25.0) } else { v.clamp(crate::stall::stall_below_kmh(gear) + 3.0, 70.0) };
    }
    match gear.abs() {
        0 | 1 => IDLE_KMH,
        2 => 14.0,
        3 => 20.0,
        4 => 26.0,
        5 => 33.0,
        _ => 40.0,
    }
}

/// How much of the time the coast trigger is held in a gear: the rest is the game's own braking, as engine braking.
fn coast_share(gear: i32) -> f32 {
    match gear.abs() {
        0 => 1.0,
        1 => 0.60,
        2 => 0.70,
        3 => 0.80,
        4 => 0.88,
        5 => 0.94,
        _ => 1.0,
    }
}
const BRAKE_PERIOD_MS: u64 = 120;

/// The vehicle's top speed (km/h), learned from its own speed against the gearbox's share of top speed, to turn the
/// gearbox's idle share into a speed. A typical car's until the first reading.
#[derive(Clone, Copy, Debug, Default)]
pub struct TopSpeed {
    kmh: Option<f32>,
}

impl TopSpeed {
    /// One tick in a gear with the clutch out. Only readings with the revs clear of idle and a real speed count.
    pub fn learn(&mut self, kmh: f32, speed_fraction: f32, idle_fraction: f32) {
        if !(speed_fraction > idle_fraction.max(0.0) * 1.6 + 0.02) || !(kmh.abs() > 15.0) {
            return;
        }
        let v = kmh.abs() / speed_fraction;
        if (60.0..=500.0).contains(&v) {
            self.kmh = Some(self.kmh.map_or(v, |o| o + 0.02 * (v - o)));
        }
    }

    pub fn idle_kmh(&self, idle_fraction: f32) -> Option<f32> {
        (idle_fraction > 0.0).then(|| idle_fraction * self.kmh.unwrap_or(crate::pedals::NOMINAL_TOP_KMH))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CreepIn {
    /// -1 reverse, 0 neutral.
    pub gear: i32,
    /// The clutch pedal, 1 = pressed to the floor.
    pub clutch: f32,
    pub brake: f32,
    /// The car's own speed (km/h, either sign); 0 when not known.
    pub speed_kmh: f32,
    /// The speed this vehicle idles at in the gear (km/h), from its gearbox; None: not known.
    pub idle_kmh: Option<f32>,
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
    /// Rolling in a higher gear, clutch out, fast enough for the idle to hold.
    Running(i32),
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Creep {
    state: State,
    push: f32,
    idle: Option<f32>,
}

impl Creep {
    /// The gear the car is creeping in; None: not creeping.
    pub fn gear(&self) -> Option<i32> {
        match self.state {
            State::Releasing(g, _) | State::Creeping(g) | State::Running(g) => Some(g),
            _ => None,
        }
    }

    /// Whether the coast trigger is held at this instant: always with the drive cut, part of the time in gear.
    pub fn coasting_now(&self, drive_cut: bool, now_ms: u64) -> bool {
        match self.gear() {
            _ if drive_cut => true,
            Some(g) => ((now_ms % BRAKE_PERIOD_MS) as f32) < coast_share(g) * BRAKE_PERIOD_MS as f32,
            None => false,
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
        self.idle = i.idle_kmh;
        let stuck = self.active() && i.speed_kmh * (i.gear as f32) < MOVING_KMH;
        let dt = i.dt_s.clamp(0.0, 0.05);
        self.push = if !self.active() {
            0.0
        } else if stuck {
            (self.push + PUSH_PER_S * dt).min(PUSH_MAX)
        } else {
            (self.push - 2.0 * PUSH_PER_S * dt).max(0.0)
        };
        if i.gear >= 2 {
            let holds = i.speed_kmh >= crate::stall::stall_below_kmh(i.gear);
            self.state = if i.clutch <= OUT && i.brake <= BRAKING && holds { State::Running(i.gear) } else { State::Off };
            return;
        }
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
            State::Releasing(g, _) | State::Creeping(g) | State::Running(g) => g,
            _ => return 0.0,
        };
        let along = speed_kmh * gear.signum() as f32;
        let idle = idle_kmh(gear, self.idle);
        if !along.is_finite() || along >= idle + 1.0 {
            return 0.0;
        }
        (BASE + GAIN * (idle - along.max(0.0))).clamp(0.0, MAX) + self.push
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(c: &mut Creep, gear: i32, clutch: f32, brake: f32, secs: f32) {
        for _ in 0..(secs * 100.0).round() as u32 {
            c.update(&CreepIn { gear, clutch, brake, speed_kmh: 4.0 * gear as f32, idle_kmh: None, dt_s: 0.01 });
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

    fn rolling(gear: i32, clutch: f32, brake: f32, kmh: f32) -> Creep {
        let mut c = Creep::default();
        c.update(&CreepIn { gear, clutch, brake, speed_kmh: kmh, idle_kmh: None, dt_s: 0.01 });
        c
    }

    #[test]
    fn a_higher_gear_idles_along_only_while_fast_enough() {
        let c = rolling(3, 0.0, 0.0, 16.0);
        assert!(c.throttle(16.0) > 0.0);
        assert_eq!(c.throttle(25.0), 0.0);
        assert!(!c.active(), "no exemption from the stall");
        assert_eq!(rolling(3, 0.0, 0.0, 8.0).gear(), None);
        assert_eq!(rolling(3, 1.0, 0.0, 30.0).gear(), None);
        assert_eq!(rolling(3, 0.0, 0.8, 30.0).gear(), None);
    }

    #[test]
    fn each_gearbox_idles_at_its_own_speed() {
        assert_eq!(idle_kmh(1, Some(12.0)), 12.0);
        assert_eq!(idle_kmh(1, Some(4.5)), 4.5);
        assert_eq!(idle_kmh(3, Some(5.0)), 15.0, "clear of the stall speed");
        assert_eq!(idle_kmh(2, None), 14.0);
        let mut t = TopSpeed::default();
        assert_eq!(t.idle_kmh(0.0), None);
        t.learn(150.0, 0.5, 0.03);
        assert!((t.idle_kmh(0.03).unwrap() - 9.0).abs() < 0.01);
        let mut t = TopSpeed::default();
        t.learn(5.0, 0.03, 0.03);
        assert_eq!(t.idle_kmh(0.03), Some(0.03 * crate::pedals::NOMINAL_TOP_KMH), "idling teaches nothing");
    }

    #[test]
    fn engine_braking_is_stronger_in_the_low_gears() {
        let held = |g: i32| {
            let c = rolling(g, 0.0, 0.0, 60.0);
            (0..120).filter(|&t| c.coasting_now(false, t)).count()
        };
        assert!(held(2) < held(3) && held(3) < held(5));
        assert_eq!(held(6), 120);
        assert!(Creep::default().coasting_now(true, 119));
        assert!(!Creep::default().coasting_now(false, 0));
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
            c.update(&CreepIn { gear: 1, clutch: 0.0, brake: 0.0, speed_kmh: 0.0, idle_kmh: None, dt_s: 0.01 });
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
