//! One tick of driving, without the game: the wheel's input and the car's state -> the virtual pad, the
//! triggers for the gearbox's finder, and how the pedals are routed. Pure, so the runtime's glue is tested.

use wheel_core::pedals;
use wheel_core::settings::Settings;
use wheel_core::shaping::{self, full_lock_wheel_deg, to_pad, LockUnit, VehicleSteer};
use wheel_core::types::{CarState, GearCommand, GearMode, PadOut, ShifterOut, WheelInput};
use wheel_core::tyre::{TyreOut, TyreState};

use crate::fakewheel;
use game_gta6_xbox_1021::PlayerVehicle;

/// What the wheel does for the player's seat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SeatState {
    /// The seated driver of a car or a quad: the wheel drives.
    Driving,
    /// A passenger of a car or a quad, `passenger_impacts = 1` and `impacts = 1`: input idle, only the impact jolts
    /// are felt (the wheel does not follow the road).
    Riding,
    /// The seated driver of a boat, `boats = 1`: steering and the stock pedals, no gearbox, the boat's force feedback.
    Boat,
    /// Anything else (on foot, another kind of vehicle, `passenger_impacts = 0`): the wheel is idle.
    Idle,
}

/// The seat's state: see [`SeatState`].
pub(crate) fn seat_state(seat: Option<PlayerVehicle>, s: &Settings) -> SeatState {
    match seat {
        Some(v) if v.wheel() => SeatState::Driving,
        Some(v) if v.driver && v.kind == game_gta6_xbox_1021::VehicleKind::Boat && s.boats => SeatState::Boat,
        Some(v) if v.riding() && s.passenger_impacts && s.impacts => SeatState::Riding,
        _ => SeatState::Idle,
    }
}

/// Whether the impact jolts are wanted this tick: (felt, detected). Felt with a real wheel read (held 2 s), force
/// feedback and `impacts` on, driving or riding; detected too (and only logged) in fake-wheel mode.
pub(crate) fn impacts_wanted(state: SeatState, fake_wheel: bool, wheel_read: bool, s: &Settings) -> (bool, bool) {
    let seated = state != SeatState::Idle;
    let on = !fake_wheel && wheel_read && s.ffb && s.impacts && seated;
    (on, on || (fake_wheel && s.impacts && seated))
}

/// The log line for what the force feedback's safety pass did (`fake`: fake-wheel mode, nothing applied).
pub(crate) fn safety_line(ev: wheel_core::safety::SafetyEvent, fake: bool) -> &'static str {
    use wheel_core::safety::SafetyEvent::{FadeIn, Runaway};
    match (ev, fake) {
        (FadeIn, false) => "ffb: wheel taken: the forces come in over 1 s",
        (FadeIn, true) => "ffb: fake wheel (not applied): wheel taken: the forces would come in over 1 s",
        (Runaway, _) => {
            "ffb: the wheel ran away from the centre under force: constant force cut for 2 s (if it happens driving \
             straight, make impact_strength negative)"
        }
    }
}

/// Where the speed the pedals are routed by comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpeedSource {
    /// The vehicle's entity matrix (signed).
    Matrix,
    /// The gearbox's revs estimate (unsigned, the gear gives the direction).
    Gearbox,
}

/// A pedal (0..1) as a trigger byte.
pub(crate) fn trigger(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// What one tick knows.
pub(crate) struct Driving<'a> {
    pub input: &'a WheelInput,
    pub s: &'a Settings,
    pub out: &'a ShifterOut,
    /// The gear command sent to the gearbox (the fake wheel's H-pattern is `Automatic` until a gear key).
    pub command: GearCommand,
    /// The player drives a car or a quad.
    pub in_car: bool,
    /// The acquired gearbox's state (None: electric car, not found yet).
    pub car: Option<CarState>,
    /// The vehicle's own speed and acceleration (km/h, km/h per s) when available and trusted.
    pub matrix: Option<(f32, f32)>,
    /// R13: its state last tick (hysteresis, two ticks of predicted stop).
    pub handbrake_held: pedals::HoldState,
    /// The vehicle's steering lock and ratio (real wheel, lock known); None: the phase-1 mapping.
    pub steer: Option<VehicleSteer>,
    /// Fake-wheel mode: the real pad (hidden from the game while driving), passed through.
    pub fake_real: Option<PadOut>,
}

/// What one tick sends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DriveOut {
    /// The virtual pad.
    pub pad: PadOut,
    /// The triggers for the gearbox's finder: LT as the game gets it, RT the throttle pedal (NaN in reverse,
    /// where the throttle is the game's LT: no evidence).
    pub game_lt: f32,
    pub finder_rt: f32,
    /// The gear the pedals are routed for (None: stock).
    pub gear: Option<i32>,
    /// The pedals routed by gear, with the speed from this source (None: stock).
    pub routing: Option<SpeedSource>,
    /// R13: the brake holds the stopped car with the game's handbrake (pad A pressed on the virtual pad).
    pub handbrake: bool,
    /// R13's state, for the next tick.
    pub hold: pedals::HoldState,
    /// R13 holds in a forward gear or neutral: the player's gearbox has its drive cut too (as the clutch: the
    /// engaged gear kept, no gear command), released with the hold.
    pub cut: bool,
}

/// The pad's A: the game's handbrake in a car (GTA VI; RB held in a stopped car is a gesture, not the handbrake).
pub(crate) const XI_HANDBRAKE: u16 = 0x1000;

/// The pad with the player's handbrake lever on it: pulled, the game's handbrake is pressed with whatever else is.
pub(crate) fn with_handbrake(pad: PadOut, pulled: bool) -> PadOut {
    if pulled {
        PadOut { buttons: pad.buttons | XI_HANDBRAKE, ..pad }
    } else {
        pad
    }
}

/// A value's changes for the log, at most one line per `every_ms`: a change back within that time is never told
/// (run 5: the pedal source line flapped many times a second).
pub(crate) struct Throttled<T> {
    logged: T,
    at: Option<u64>,
    every_ms: u64,
}

impl<T: Copy + PartialEq> Throttled<T> {
    pub(crate) fn new(initial: T, every_ms: u64) -> Self {
        Throttled { logged: initial, at: None, every_ms }
    }

    /// The value at `now_ms`: `Some` when it differs from the last told and the time has passed.
    pub(crate) fn update(&mut self, v: T, now_ms: u64) -> Option<T> {
        if v == self.logged || self.at.is_some_and(|at| now_ms.saturating_sub(at) < self.every_ms) {
            return None;
        }
        self.logged = v;
        self.at = Some(now_ms);
        Some(v)
    }
}

/// Time (ms) counted only while `counting` (driving this vehicle with the game focused and in play): the finder's
/// "electric car" verdict needs 3 s of that, not of wall time (run 5: a petrol car while the window was unfocused).
#[derive(Debug, Default)]
pub(crate) struct PlayClock {
    ms: u64,
    last: Option<u64>,
}

impl PlayClock {
    /// One tick at `now_ms`: the time counted so far.
    pub(crate) fn tick(&mut self, counting: bool, now_ms: u64) -> u64 {
        if counting {
            if let Some(last) = self.last {
                self.ms = self.ms.saturating_add(now_ms.saturating_sub(last));
            }
            self.last = Some(now_ms);
        } else {
            self.last = None;
        }
        self.ms
    }

    /// Another vehicle: from 0.
    pub(crate) fn reset(&mut self) {
        *self = PlayClock::default();
    }
}

/// The vehicle's steering lock as the log tells it: once per reading (and ratio), the degrees unit once ever.
#[derive(Debug, Default)]
pub(crate) struct LockNews {
    told: Option<(u32, u32, u32)>,
    told_degrees: bool,
}

impl LockNews {
    /// This tick's raw reading and its mapping (None: not read, the phase-1 mapping). Returns the lines to log.
    pub(crate) fn update(&mut self, now: Option<(f32, VehicleSteer, LockUnit)>, wheel_range: f32) -> Vec<String> {
        let mut out = Vec::new();
        let Some((raw, v, unit)) = now else {
            self.told = None;
            return out;
        };
        let key = (raw.to_bits(), v.ratio.to_bits(), wheel_range.to_bits());
        if self.told == Some(key) {
            return out;
        }
        self.told = Some(key);
        if unit == LockUnit::Degrees && !std::mem::replace(&mut self.told_degrees, true) {
            out.push(format!(
                "steering lock: the game's lock reads {raw:.2}, taken as degrees (radians were expected; told once)"
            ));
        }
        let how = match unit {
            LockUnit::Radians => format!("{raw:.4} rad"),
            LockUnit::Degrees => format!("{raw:.2} deg"),
            LockUnit::Default => format!("{raw} out of range, steer_lock_default_deg"),
        };
        let side = full_lock_wheel_deg(v.lock_deg, v.ratio, wheel_range);
        out.push(format!(
            "steering lock: {:.1} deg ({how}); full lock at +-{side:.0} wheel deg (ratio {}, wheel {wheel_range:.0} deg)",
            v.lock_deg, v.ratio
        ));
        out
    }
}

/// The vehicle's steering mapping (real wheel): the raw lock reading (None: not read), whether the player is in a
/// car with a link, and the vehicle's mass (None: not read, `steer_ratio`), with the reading kept for the log. In a
/// linked car without a valid lock (unreadable, or out of range) `steer_lock_default_deg` applies; the phase-1
/// mapping (None) stays only with `steer_ratio = 0` or without a linked car.
pub(crate) fn vehicle_mapping(
    raw_lock: Option<f32>,
    linked: bool,
    mass_kg: Option<f32>,
    s: &Settings,
) -> Option<(f32, VehicleSteer, LockUnit)> {
    let r = raw_lock.or(if linked { Some(f32::NAN) } else { None })?;
    shaping::vehicle_steer(Some(r), mass_kg, s).map(|(v, u)| (r, v, u))
}

/// What direct steering (`steer_direct = 1`) needs to know this tick.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DirectAsk<'a> {
    /// The ini's `steer_direct`.
    pub steer_direct: bool,
    /// The player drives a car or a quad (the seated driver).
    pub in_car: bool,
    /// The test pilot drives (or its test runs).
    pub pilot: bool,
    /// The wheel's (or the fake wheel's) input this tick; None: no input (wheel not read, not focused).
    pub input: Option<&'a WheelInput>,
    /// The game's raw lock reading for the vehicle (None: not read), and its mass.
    pub raw_lock: Option<f32>,
    pub mass_kg: Option<f32>,
    /// The active settings (the fake wheel's overlay in fake-wheel mode).
    pub s: &'a Settings,
}

/// The direct-steering target: `(s, lock_deg)`, s = the per-vehicle steering (-1..1 of the game's full lock, positive =
/// right: the wheel's and the stick's sign; the game crate turns it into the game's left-positive steering) for the
/// wheel's angle ([`shaping::steer_from_wheel`], no dead zone), with the lock it was computed with. In fake-wheel mode
/// the same from the pad stick. None (the game's stock steering) unless `steer_direct` is on, the player drives with
/// input, the test pilot does not, and the mapping is available: `steer_ratio > 0` and the game's lock read in range
/// (a default lock would not be the game's).
pub(crate) fn direct_target(a: &DirectAsk) -> Option<(f32, f32)> {
    if !a.steer_direct || !a.in_car || a.pilot {
        return None;
    }
    let input = a.input?;
    let (v, unit) = shaping::vehicle_steer(a.raw_lock, a.mass_kg, a.s)?;
    if unit == LockUnit::Default {
        return None;
    }
    let s = shaping::steer_from_wheel(shaping::wheel_deg(input, a.s), v.lock_deg, v.ratio, a.s.wheel_range_deg);
    Some((s, v.lock_deg))
}

/// `input` with the drift assist's counter-steer (`offset`, -1..1 of the game's full lock, right positive) added to
/// the wheel's angle, for the virtual pad's stick (direct steering adds it to its target).
pub(crate) fn with_counter_steer(input: &WheelInput, offset: f32, steer: Option<VehicleSteer>, s: &Settings) -> WheelInput {
    let half = s.wheel_range_deg / 2.0;
    if offset == 0.0 || !offset.is_finite() || !(half > 0.0) {
        return *input;
    }
    let full = match steer {
        Some(v) => full_lock_wheel_deg(v.lock_deg, v.ratio, s.wheel_range_deg),
        None => s.steer_lock_deg,
    };
    WheelInput { steer: (input.steer + offset * full / half).clamp(-1.0, 1.0), ..*input }
}

/// The cabin wheel's angle (`wheel_anim = 1`): the wheel's angle from the centre (degrees, right positive,
/// [`shaping::wheel_deg`]: the whole physical range, past the game's full lock too), so the wheel drawn in the cabin
/// turns as the real one does. In fake-wheel mode the same from the pad stick. None (the game's own animation) unless
/// `wheel_anim` is on, the player drives with input read this tick, and the test pilot does not drive.
pub(crate) fn cabin_wheel_deg(wheel_anim: bool, in_car: bool, pilot: bool, input: Option<&WheelInput>, s: &Settings) -> Option<f32> {
    if !wheel_anim || !in_car || pilot {
        return None;
    }
    input.map(|i| shaping::wheel_deg(i, s))
}

/// Whether the input source was actually read this tick: a real wheel read OK (`wheel_read`), or in fake-wheel mode
/// the pad read OK on the slot in use (`pad_read`: XInput state, or the SDL path's real pad). Direct steering
/// publishes its target only then (run 15: a DualSense, not seen through XInput, gave a centred stick and the target
/// 0 locked the road wheels straight); otherwise the hook's freshness lets the stock path steer.
pub(crate) fn source_read(fake_wheel: bool, wheel_read: bool, pad_read: bool) -> bool {
    if fake_wheel {
        pad_read
    } else {
        wheel_read
    }
}

/// Whether the runtime handles the game's auto-drive this tick: the player drives a car, `autodrive = 1`, and the game
/// crate detected it. With `autodrive = 0` it is never on: no neutral steering, no Automatic, no clutch suppression,
/// no follow (the detection's own log lines may still come).
pub(crate) fn autodrive_active(in_car: bool, setting: bool, detected: bool) -> bool {
    in_car && setting && detected
}

/// The input sent to the game while its auto-drive drives: no steering (the wheel turned by the follow must not fight
/// the AI); the throttle and brake as they are (run 16: during auto-drive the game sets the AI's speed from RT/LT),
/// the buttons (and the clutch, for the shifter) too, so the player can hold Square/X to take back control.
pub(crate) fn autodrive_input(i: &WheelInput) -> WheelInput {
    WheelInput { steer: 0.0, ..*i }
}

/// The follow's target (wheel degrees from the centre, right positive) for the game's steering `wheel_steer` (-1..1 of
/// the full lock, already in the wheel's sign): through the per-vehicle mapping (`steer`, the inverse of
/// [`shaping::steer_from_wheel`]), else the phase-1 one (`steer_lock_deg` for the full stick); within the wheel's
/// range either way.
pub(crate) fn follow_target_deg(wheel_steer: f32, steer: Option<VehicleSteer>, s: &Settings) -> f32 {
    match steer {
        Some(v) => shaping::wheel_from_steer(wheel_steer, v.lock_deg, v.ratio, s.wheel_range_deg),
        None => {
            let half = (s.wheel_range_deg / 2.0).max(0.0);
            let deg = if wheel_steer.is_finite() { wheel_steer.clamp(-1.0, 1.0) * s.steer_lock_deg } else { 0.0 };
            deg.clamp(-half, half)
        }
    }
}

/// A gap (ms) the follow holds through: the last target (the game's steering unread) or the last wheel read (a
/// failed DirectInput read) is kept this long before the normal effects come back.
pub(crate) const FOLLOW_GAP_MS: u64 = 200;

/// What the force feedback does this tick while the wheel follows the auto-drive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum FollowMode {
    /// The servo toward `target` from the wheel at `pos` (wheel degrees).
    Servo { target: f32, pos: f32 },
    /// A short gap in the wheel's reads: no spring and no servo force (the follow's effects with force 0).
    Hold,
    /// The normal effects (no target yet, or a gap longer than [`FOLLOW_GAP_MS`]).
    Normal,
}

/// The follow's short gaps: the last target and the last wheel read, and when.
#[derive(Debug, Default)]
pub(crate) struct FollowGap {
    target: Option<(f32, u64)>,
    pos_at: Option<u64>,
}

impl FollowGap {
    pub(crate) fn reset(&mut self) {
        *self = FollowGap::default();
    }

    /// This tick at `now_ms`: the follow's target (None: the game's steering unread) and the wheel's angle (None:
    /// not read).
    pub(crate) fn mode(&mut self, target: Option<f32>, pos: Option<f32>, now_ms: u64) -> FollowMode {
        let fresh = |at: u64| now_ms.saturating_sub(at) <= FOLLOW_GAP_MS;
        if let Some(t) = target {
            self.target = Some((t, now_ms));
        }
        if pos.is_some() {
            self.pos_at = Some(now_ms);
        }
        let Some((target, _)) = self.target.filter(|&(_, at)| fresh(at)) else { return FollowMode::Normal };
        match pos {
            Some(pos) => FollowMode::Servo { target, pos },
            None if self.pos_at.is_some_and(fresh) => FollowMode::Hold,
            None => FollowMode::Normal,
        }
    }
}

/// How long (ms) after auto-drive hands control back a refused held gear is told.
pub(crate) const HANDBACK_MS: u64 = 2000;

/// The hand-back after auto-drive: the gearbox's over-rev guard refusing the held H-pattern gear (the lever left in a
/// gear too low for the speed the AI reached) is told once, until the lever moves or [`HANDBACK_MS`] pass.
#[derive(Debug, Default)]
pub(crate) struct HandBack {
    since: Option<u64>,
    command: Option<GearCommand>,
}

impl HandBack {
    /// Auto-drive just ended at `now_ms`.
    pub(crate) fn start(&mut self, now_ms: u64) {
        *self = HandBack { since: Some(now_ms), command: None };
    }

    /// A tick after the hand-back: the gear command sent and whether the gearbox refused it. Returns the line to log.
    pub(crate) fn check(&mut self, now_ms: u64, command: GearCommand, refused: bool) -> Option<String> {
        let since = self.since?;
        let first = *self.command.get_or_insert(command);
        if now_ms.saturating_sub(since) > HANDBACK_MS || command != first {
            self.since = None;
            return None;
        }
        match command {
            GearCommand::Hold(n) if refused => {
                self.since = None;
                let gear = if n < 0 { "R".to_owned() } else { n.to_string() };
                Some(format!("autodrive: held gear {gear} refused on hand-back (over-rev); neutral until the lever moves"))
            }
            _ => None,
        }
    }
}

/// The FFB mass weight as the log tells it: once per vehicle mass (and setting).
#[derive(Debug, Default)]
pub(crate) struct WeightNews {
    told: Option<(u32, u32)>,
}

impl WeightNews {
    /// This tick's vehicle mass (None: not read, weight 1.0). Returns the line to log.
    pub(crate) fn update(&mut self, mass_kg: Option<f32>, s: &Settings) -> Option<String> {
        let Some(kg) = mass_kg else {
            self.told = None;
            return None;
        };
        let w = wheel_core::ffb::weight_factor(Some(kg), s);
        let key = (kg.to_bits(), w.to_bits());
        if self.told == Some(key) {
            return None;
        }
        self.told = Some(key);
        let how = if s.weight_by_mass {
            format!("(mass / 1400)^0.5 in 0.6..{}", s.weight_max)
        } else {
            "weight_by_mass = 0".to_string()
        };
        Some(format!("ffb weight: vehicle mass {kg:.0} kg, spring and damper x{w:.2} ({how})"))
    }
}

/// The line told once per seating when the tyre signals first come in.
pub(crate) fn tyre_feel_line(s: &Settings, fake_wheel: bool) -> String {
    format!(
        "tyres: feel on (tyre_feel {}, surface_feel {}, damage_feel {}, road_feel {}; {})",
        s.tyre_feel,
        s.surface_feel,
        s.damage_feel,
        s.road_feel,
        if fake_wheel { "fake wheel: computed and logged, not applied" } else { "real wheel" }
    )
}

/// The fake wheel's tyre line: what the real wheel would get (`road`: the road feel's bump torque; None: off or not
/// read, and `o.texture` is then the tyre texture, else the road's grain).
pub(crate) fn tyre_fake_line(o: &TyreOut, st: &TyreState, road: Option<f32>) -> String {
    let periodic = |p: Option<(f32, f32)>| p.map_or("-".to_owned(), |(a, hz)| format!("{:.1}%@{hz:.1}Hz", a * 100.0));
    format!(
        "tyres: fake wheel (not applied): {:.0} km/h sat={:+.3} spring_kept={:.2} pull={:+.3} texture={} flat={} spin={} \
         road={} wet={:.2} water={} alpha_f={} alpha_r={}{}",
        st.speed_kmh(),
        o.sat,
        1.0 - (1.0 - wheel_core::tyre::SPRING_KEEP) * o.blend,
        o.pull,
        periodic(o.texture),
        periodic(o.flat_vib),
        u8::from(o.spin),
        road.map_or("-".to_owned(), |t| format!("{t:+.3}")),
        st.wetness,
        water_text(st),
        st.alpha_f_deg.map_or("?".to_owned(), |a| format!("{a:+.1}")),
        st.alpha_r_deg.map_or("?".to_owned(), |a| format!("{a:+.1}")),
        if st.oversteer() { " (oversteer)" } else { "" }
    )
}

/// Which wheels run through water or are torn off, for the fake wheel's line ("-": none).
fn water_text(st: &TyreState) -> String {
    let mut out = Vec::new();
    for (w, name) in st.wheels.iter().zip(wheel_core::tyre::NAMES) {
        let Some(w) = w else { continue };
        if w.gone {
            out.push(format!("{name}:gone"));
        } else if w.water_m > wheel_core::tyre::WATER_MIN_M {
            out.push(format!("{name}:{:.1}m", w.water_m));
        } else if w.splash() > 0.0 {
            out.push(format!("{name}:puddle"));
        }
    }
    if out.is_empty() { "-".to_owned() } else { out.join(",") }
}

/// When the fake wheel's tyre line is due: every [`TYRE_LOG_MS`], and at once when the surface, a flat or the spin
/// changes.
#[derive(Debug, Default)]
pub(crate) struct TyreNews {
    last: Option<(u64, (bool, [bool; 4], bool, [bool; 4]))>,
}

pub(crate) const TYRE_LOG_MS: u64 = 5000;

impl TyreNews {
    pub(crate) fn due(&mut self, now_ms: u64, o: &TyreOut, st: &TyreState) -> bool {
        let wet = st.wheels.map(|w| w.is_some_and(|w| w.gone || w.splash() > 0.0));
        let key = (o.texture.is_some(), st.flats(), o.spin, wet);
        let due = match self.last {
            None => true,
            Some((at, k)) => k != key || now_ms.saturating_sub(at) >= TYRE_LOG_MS,
        };
        if due {
            self.last = Some((now_ms, key));
        }
        due
    }

    pub(crate) fn reset(&mut self) {
        self.last = None;
    }
}

/// One tick.
pub(crate) fn drive_pad(d: &Driving) -> DriveOut {
    let (gas, brake) = (d.input.gas, d.input.brake);
    let gear = pedals::pedal_gear(d.command, d.car.map(|c| c.gear), d.car.and_then(|c| c.seq_held));
    // The speed a tenth of a second ahead from the matrix; else the gearbox estimate, the gear giving the sign.
    let (speed, source) = match (d.matrix, d.car) {
        (Some((v, a)), car) => {
            let mut kmh = pedals::predicted_kmh(v, a);
            // Reading backward while the gearbox clearly drives forward: not believed for this tick (a spike, run 4);
            // R11 would put the brake on the game's RT, an accelerator. The source stays the matrix.
            let forward = |c: &CarState| pedals::gearbox_moves_forward(c.gear, c.speed_fraction, c.idle_fraction);
            if let Some(c) = car.filter(|c| kmh < 0.0 && forward(c)) {
                // The shown gear is forward here: the estimate reads forward.
                kmh = pedals::fallback_speed_kmh(c.gear, c.speed_fraction, c.idle_fraction);
            }
            (kmh, SpeedSource::Matrix)
        }
        // Never negative in a forward gear: rolling back (R11, the brake on RT) only from the trusted matrix.
        (None, Some(c)) => (
            pedals::fallback_speed_kmh(gear.unwrap_or(c.gear), c.speed_fraction, c.idle_fraction),
            SpeedSource::Gearbox,
        ),
        (None, None) => (0.0, SpeedSource::Gearbox),
    };
    let routing = (d.in_car && gear.is_some() && d.out.mode != GearMode::Automatic).then_some(source);
    let (lt, rt) = pedals::map_pedals(gear, d.out.mode, speed, gas, brake);
    // In reverse the throttle is the game's LT: the finder has no trigger to compare.
    let finder_rt = if gear.is_some_and(|g| g < 0) { f32::NAN } else { gas };
    // Not driving (both modes): a neutral virtual pad; the real pad and keyboard reach the game untouched.
    // The fake wheel (pad stick) keeps the phase-1 mapping: never remapped by a lock.
    let steer = d.steer.filter(|_| d.fake_real.is_none());
    let mut pad = to_pad(d.input, d.s, d.in_car, d.out.consumed, steer);
    if d.in_car {
        pad.lt = trigger(lt);
        pad.rt = trigger(rt);
        if let Some(real) = d.fake_real {
            // The real pad is hidden while driving: passed through, the wheel's controls (routed triggers) on top.
            pad = fakewheel::pass_through(real, pad);
        }
    }
    // R13: at a stop the brake holds the car with the handbrake (ORed with whatever already presses A).
    // Judged on the trusted matrix speed only, measured and predicted (never the gearbox estimate, nor the forward
    // estimate replacing a backward spike above).
    let measured = d.matrix.map(|(v, _)| v);
    let predicted = d.matrix.map_or(f32::NAN, |(v, a)| pedals::predicted_kmh(v, a));
    let hold = if routing.is_some() {
        pedals::hold_with_handbrake(gear, d.out.mode, measured, predicted, gas, brake, d.handbrake_held)
    } else {
        pedals::HoldState::default()
    };
    let handbrake = hold.held;
    if handbrake {
        pad.buttons |= XI_HANDBRAKE;
    }
    // In a forward gear or neutral the handbrake alone does not hold a car driven at idle: the drive is cut too.
    let cut = pedals::hold_cuts_drive(gear, hold);
    DriveOut { pad, game_lt: lt, finder_rt, gear, routing, handbrake, hold, cut }
}

#[cfg(test)]
mod tests {
    use super::*;
    use game_gta6_xbox_1021::VehicleKind;

    #[test]
    fn the_tyre_lines_say_what_is_on_and_what_the_fake_wheel_would_feel() {
        let s = Settings::default();
        assert_eq!(tyre_feel_line(&s, false), "tyres: feel on (tyre_feel 60, surface_feel 50, damage_feel 60, road_feel 1; real wheel)");
        assert!(tyre_feel_line(&s, true).ends_with("; fake wheel: computed and logged, not applied)"));
        let st = TyreState { alpha_f_deg: Some(2.04), alpha_r_deg: Some(-7.0), ..TyreState::default() };
        let o = TyreOut { blend: 0.5, sat: 0.1, pull: -0.08, texture: Some((0.05, 20.0)), flat_vib: None, spin: true };
        assert_eq!(
            tyre_fake_line(&o, &st, None),
            "tyres: fake wheel (not applied): 0 km/h sat=+0.100 spring_kept=0.70 pull=-0.080 texture=5.0%@20.0Hz flat=- \
             spin=1 road=- wet=0.00 water=- alpha_f=+2.0 alpha_r=-7.0 (oversteer)"
        );
        assert!(tyre_fake_line(&o, &st, Some(-0.0712)).contains(" spin=1 road=-0.071 wet=0.00 water=- alpha_f="));
        // Every 5 s, and at once on a change of surface, flats or spin.
        let mut n = TyreNews::default();
        assert!(n.due(0, &o, &st));
        assert!(!n.due(4999, &o, &st));
        assert!(n.due(5000, &o, &st));
        let road = TyreOut { texture: None, ..o };
        assert!(n.due(5100, &road, &st), "back on the road");
        assert!(!n.due(5200, &road, &st));
        n.reset();
        assert!(n.due(5300, &road, &st));
    }

    fn seated(kind: VehicleKind, driver: bool) -> Option<PlayerVehicle> {
        Some(PlayerVehicle { ptr: 0x1_2345_6780, handle: 7, driver, kind })
    }

    #[test]
    fn the_seat_decides_driving_riding_or_idle() {
        let s = Settings::default();
        assert_eq!(seat_state(seated(VehicleKind::Car, true), &s), SeatState::Driving);
        assert_eq!(seat_state(seated(VehicleKind::Quad, true), &s), SeatState::Driving);
        assert_eq!(seat_state(seated(VehicleKind::Car, false), &s), SeatState::Riding);
        assert_eq!(seat_state(seated(VehicleKind::Quad, false), &s), SeatState::Riding);
        assert_eq!(seat_state(None, &s), SeatState::Idle, "on foot");
        assert_eq!(seat_state(seated(VehicleKind::Boat, true), &s), SeatState::Boat);
        assert_eq!(seat_state(seated(VehicleKind::Boat, false), &s), SeatState::Idle);
        assert_eq!(seat_state(seated(VehicleKind::Boat, true), &Settings { boats: false, ..s.clone() }), SeatState::Idle);
        for kind in [VehicleKind::Bike, VehicleKind::Bicycle, VehicleKind::Heli, VehicleKind::Other(9)] {
            assert_eq!(seat_state(seated(kind, true), &s), SeatState::Idle, "{kind:?} driver");
            assert_eq!(seat_state(seated(kind, false), &s), SeatState::Idle, "{kind:?} passenger");
        }
        // passenger_impacts = 0 (or impacts = 0): a passenger is idle as before; the driver unchanged.
        for off in [Settings { passenger_impacts: false, ..Settings::default() }, Settings { impacts: false, ..Settings::default() }] {
            assert_eq!(seat_state(seated(VehicleKind::Car, false), &off), SeatState::Idle);
            assert_eq!(seat_state(seated(VehicleKind::Car, true), &off), SeatState::Driving);
        }
    }

    #[test]
    fn impacts_are_felt_driving_or_riding_and_only_logged_with_the_fake_wheel() {
        let s = Settings::default();
        for state in [SeatState::Driving, SeatState::Riding] {
            assert_eq!(impacts_wanted(state, false, true, &s), (true, true), "{state:?}");
            assert_eq!(impacts_wanted(state, false, false, &s), (false, false), "{state:?}: no wheel read");
            assert_eq!(impacts_wanted(state, true, false, &s), (false, true), "{state:?}: fake wheel, detected only");
            assert_eq!(impacts_wanted(state, true, true, &s), (false, true));
            let no_ffb = Settings { ffb: false, ..Settings::default() };
            assert_eq!(impacts_wanted(state, false, true, &no_ffb), (false, false), "{state:?}: ffb = 0");
            let off = Settings { impacts: false, ..Settings::default() };
            assert_eq!(impacts_wanted(state, false, true, &off), (false, false), "{state:?}: impacts = 0");
            assert_eq!(impacts_wanted(state, true, true, &off), (false, false));
        }
        assert_eq!(impacts_wanted(SeatState::Idle, false, true, &s), (false, false));
        assert_eq!(impacts_wanted(SeatState::Idle, true, true, &s), (false, false));
    }

    const XI_LB: u16 = 0x0100;
    const XI_A: u16 = 0x1000;
    const XI_B: u16 = 0x2000;
    /// RB: a gesture in a stopped car in GTA VI; the hold must never press it.
    const XI_RB: u16 = 0x0200;

    fn input(gas: f32, brake: f32) -> WheelInput {
        WheelInput { steer: 0.0, gas, brake, clutch: 0.0, buttons: 0, pov: None }
    }

    fn shifter(mode: GearMode, command: GearCommand) -> ShifterOut {
        ShifterOut { command, clutch_disengaged: false, mode, consumed: 0, mode_changed: false }
    }

    fn car(gear: i32) -> Option<CarState> {
        Some(CarState { gear, speed_fraction: 0.05, idle_fraction: 0.05, ..CarState::default() })
    }

    /// One tick in a car (real wheel) with these pedals, command, car and matrix speed.
    fn tick(
        gas: f32,
        brake: f32,
        mode: GearMode,
        command: GearCommand,
        car: Option<CarState>,
        matrix: Option<(f32, f32)>,
    ) -> DriveOut {
        let s = Settings::default();
        let i = input(gas, brake);
        let out = shifter(mode, command);
        drive_pad(&Driving { input: &i, s: &s, out: &out, command, in_car: true, car, matrix, handbrake_held: pedals::HoldState::default(), steer: None, fake_real: None })
    }

    #[test]
    fn reverse_drives_on_lt_and_the_finder_gets_no_trigger() {
        let d = tick(0.6, 0.0, GearMode::HPattern, GearCommand::Hold(-1), car(1), Some((0.0, 0.0)));
        assert_eq!((d.pad.lt, d.pad.rt), (trigger(0.6), 0));
        assert!(d.finder_rt.is_nan());
        assert_eq!(d.game_lt, 0.6);
        assert_eq!((d.gear, d.routing), (Some(-1), Some(SpeedSource::Matrix)));
    }

    #[test]
    fn braking_in_a_forward_gear_stops_at_the_predicted_stop() {
        let moving = tick(0.0, 0.8, GearMode::HPattern, GearCommand::Hold(2), car(2), Some((20.0, -10.0)));
        assert_eq!((moving.pad.lt, moving.pad.rt), (trigger(0.8), 0));
        assert_eq!(moving.finder_rt, 0.0);
        // 4 km/h, braking at 30 km/h per s: 1 km/h a tenth of a second ahead: let go.
        let almost = tick(0.0, 0.8, GearMode::HPattern, GearCommand::Hold(2), car(2), Some((4.0, -30.0)));
        assert_eq!((almost.pad.lt, almost.pad.rt), (0, 0));
        assert_eq!(almost.game_lt, 0.0);
        // Rolling back in first (R11): the brake is RT.
        let back = tick(0.0, 0.8, GearMode::HPattern, GearCommand::Hold(1), car(1), Some((-6.0, 0.0)));
        assert_eq!((back.pad.lt, back.pad.rt), (0, trigger(0.8)));
    }

    #[test]
    fn stock_in_automatic_without_a_gearbox_or_on_foot() {
        let auto = tick(0.3, 0.7, GearMode::Automatic, GearCommand::Automatic, car(1), Some((0.0, 0.0)));
        assert_eq!((auto.pad.lt, auto.pad.rt, auto.routing), (trigger(0.7), trigger(0.3), None));
        let electric = tick(0.3, 0.7, GearMode::HPattern, GearCommand::Hold(-1), None, None);
        assert_eq!((electric.pad.lt, electric.pad.rt, electric.routing), (trigger(0.7), trigger(0.3), None));
        assert_eq!(electric.finder_rt, 0.3);
        // On foot: a neutral pad; the routing is off.
        let s = Settings::default();
        let i = input(0.3, 0.7);
        let out = shifter(GearMode::HPattern, GearCommand::Hold(-1));
        let d = drive_pad(&Driving {
            input: &i,
            s: &s,
            out: &out,
            command: GearCommand::Hold(-1),
            in_car: false,
            car: None,
            matrix: None,
            handbrake_held: pedals::HoldState::default(),
            steer: None,
            fake_real: None,
        });
        assert_eq!((d.pad, d.routing), (PadOut::default(), None));
    }

    #[test]
    fn without_the_matrix_the_gearbox_estimate_and_the_gear_give_the_speed() {
        // Rolling back in R per the gearbox (well above idle): the brake is RT.
        let mut c = car(-1);
        if let Some(c) = c.as_mut() {
            c.speed_fraction = 0.1;
        }
        let d = tick(0.0, 0.9, GearMode::HPattern, GearCommand::Hold(-1), c, None);
        assert_eq!((d.pad.lt, d.pad.rt, d.routing), (0, trigger(0.9), Some(SpeedSource::Gearbox)));
        // At idle: stopped, the brake does nothing.
        let d = tick(0.0, 0.9, GearMode::HPattern, GearCommand::Hold(2), car(2), None);
        assert_eq!((d.pad.lt, d.pad.rt), (0, 0));
    }

    #[test]
    fn rolling_back_in_a_forward_gear_needs_the_trusted_matrix() {
        // R11 (brake on RT while rolling back) only from the matrix (passed only when trusted): the gearbox
        // estimate in a forward gear, whatever it reads, never puts the brake on RT.
        for gear in [0, 1, 3] {
            for (fraction, idle) in [(0.05, 0.05), (0.3, 0.05), (f32::NAN, 0.05), (0.2, f32::NAN)] {
                let mut c = car(gear);
                if let Some(c) = c.as_mut() {
                    c.speed_fraction = fraction;
                    c.idle_fraction = idle;
                }
                let d = tick(0.0, 0.9, GearMode::HPattern, GearCommand::Hold(gear), c, None);
                assert_eq!(d.pad.rt, 0, "gear {gear}, estimate {fraction} / {idle}: the brake is never RT");
            }
        }
        // The matrix (trusted) rolling back: R11.
        let d = tick(0.0, 0.9, GearMode::HPattern, GearCommand::Hold(1), car(1), Some((-6.0, 0.0)));
        assert_eq!(d.pad.rt, trigger(0.9));
    }

    #[test]
    fn a_backward_spike_while_the_gearbox_drives_forward_never_puts_the_brake_on_rt() {
        // Run 4: the matrix read -196 km/h while driving forward. In 3rd at 30% of top speed: the brake stays the
        // game's brake (LT), from the gearbox estimate; the routing still says matrix (no source flip).
        let mut c = car(3);
        if let Some(c) = c.as_mut() {
            c.speed_fraction = 0.3;
        }
        let d = tick(0.0, 0.9, GearMode::HPattern, GearCommand::Hold(3), c, Some((-196.0, -2000.0)));
        assert_eq!((d.pad.lt, d.pad.rt, d.routing), (trigger(0.9), 0, Some(SpeedSource::Matrix)));
        // Truly rolling back in 1st on a slope (the gearbox at idle): R11 still works.
        let d = tick(0.0, 0.9, GearMode::HPattern, GearCommand::Hold(1), car(1), Some((-6.0, 0.0)));
        assert_eq!((d.pad.lt, d.pad.rt), (0, trigger(0.9)));
    }

    #[test]
    fn a_lost_car_is_stock_whatever_the_gear_and_the_speed() {
        // No gearbox (lost, or not found yet): stock triggers in every gear, whatever the matrix reads.
        for cmd in [GearCommand::Hold(-1), GearCommand::Hold(0), GearCommand::Hold(3), GearCommand::Sequential(0)] {
            for matrix in [None, Some((-196.0, 0.0)), Some((0.0, 0.0)), Some((80.0, 0.0))] {
                let mode =
                    if matches!(cmd, GearCommand::Sequential(_)) { GearMode::Sequential } else { GearMode::HPattern };
                let d = tick(0.3, 0.7, mode, cmd, None, matrix);
                let stock = (trigger(0.7), trigger(0.3), None);
                assert_eq!((d.pad.lt, d.pad.rt, d.routing), stock, "{cmd:?} {matrix:?}");
                assert_eq!(d.finder_rt, 0.3, "the finder sees the throttle pedal");
            }
        }
    }

    #[test]
    fn the_brake_at_a_stop_presses_the_handbrake_r13() {
        // Any gear, measured stopped (at or under 2 km/h, where the brake lets go), brake pressed: RB, no trigger.
        let stops = [(1, (0.0, 0.0)), (2, (1.4, -30.0)), (2, (1.8, 0.0)), (0, (-1.0, 0.0))];
        for (gear, matrix) in stops.into_iter().chain([(-1, (0.5, 0.0)), (-1, (-2.0, 0.0))]) {
            let d = tick(0.0, 0.8, GearMode::HPattern, GearCommand::Hold(gear), car(gear), Some(matrix));
            assert!(d.handbrake, "gear {gear} {matrix:?}");
            assert_eq!((d.pad.lt, d.pad.rt, d.pad.buttons & (XI_HANDBRAKE | XI_RB)), (0, 0, XI_HANDBRAKE), "gear {gear}");
            // A forward gear or neutral: the drive is cut too (the handbrake alone does not hold a car at idle).
            assert_eq!(d.cut, gear >= 0, "gear {gear} {matrix:?}");
        }
        let d = tick(0.0, 0.8, GearMode::Sequential, GearCommand::Sequential(0), car(2), Some((0.0, 0.0)));
        assert!(d.handbrake, "sequential too");
        // Braking hard at 5 km/h (the prediction reads a stop, LT already let go): no handbrake yet; at 3.6 km/h
        // (-100 km/h per s) neither. Nor in an impact (20 km/h, -2000 km/h per s).
        for matrix in [(5.0, -100.0), (3.6, -100.0), (20.0, -2000.0)] {
            let d = tick(0.0, 1.0, GearMode::HPattern, GearCommand::Hold(2), car(2), Some(matrix));
            assert!(!d.handbrake && d.pad.buttons & XI_HANDBRAKE == 0, "{matrix:?}");
        }
        // The gearbox estimate (no trusted matrix; its creep reads 0): never.
        let d = tick(0.0, 0.8, GearMode::HPattern, GearCommand::Hold(2), car(2), None);
        assert_eq!((d.routing, d.handbrake), (Some(SpeedSource::Gearbox), false));
        // Slowing at 2.6 km/h (the prediction reads a stop, the brake let go on it): held on the second tick in a
        // row only, then the drive cut too.
        let i = input(0.0, 1.0);
        let s = Settings::default();
        let out = shifter(GearMode::HPattern, GearCommand::Hold(2));
        let slowing = |last| {
            drive_pad(&Driving {
                input: &i,
                s: &s,
                out: &out,
                command: GearCommand::Hold(2),
                in_car: true,
                car: car(2),
                matrix: Some((2.6, -30.0)),
                handbrake_held: last,
                steer: None,
                fake_real: None,
            })
        };
        let first = slowing(pedals::HoldState::default());
        assert_eq!((first.handbrake, first.cut, first.hold.armed), (false, false, true));
        let second = slowing(first.hold);
        assert_eq!((second.handbrake, second.cut), (true, true));
        // Rolling, brake released, throttle pressed, automatic, no gearbox, on foot: no handbrake.
        let off = [
            tick(0.0, 0.8, GearMode::HPattern, GearCommand::Hold(2), car(2), Some((2.1, 0.0))),
            tick(0.0, 0.8, GearMode::HPattern, GearCommand::Hold(2), car(2), Some((20.0, 0.0))),
            tick(0.0, 0.0, GearMode::HPattern, GearCommand::Hold(2), car(2), Some((0.0, 0.0))),
            tick(0.4, 0.8, GearMode::HPattern, GearCommand::Hold(1), car(1), Some((0.0, 0.0))),
            tick(0.0, 0.8, GearMode::Automatic, GearCommand::Automatic, car(1), Some((0.0, 0.0))),
            tick(0.0, 0.8, GearMode::HPattern, GearCommand::Hold(1), None, Some((0.0, 0.0))),
        ];
        for (i, d) in off.iter().enumerate() {
            assert!(!d.handbrake && d.pad.buttons & XI_HANDBRAKE == 0, "case {i}: {d:?}");
            assert!(!d.cut, "case {i}: no hold, no cut");
        }
        let s = Settings::default();
        let i = input(0.0, 0.8);
        let out = shifter(GearMode::HPattern, GearCommand::Hold(1));
        let on_foot = drive_pad(&Driving {
            input: &i,
            s: &s,
            out: &out,
            command: GearCommand::Hold(1),
            in_car: false,
            car: car(1),
            matrix: Some((0.0, 0.0)),
            handbrake_held: pedals::HoldState::default(),
            steer: None,
            fake_real: None,
        });
        assert!(!on_foot.handbrake && on_foot.pad.buttons & XI_HANDBRAKE == 0);
        // Fake wheel: ORed with the passed-through pad (B kept, A added).
        let real = PadOut { buttons: XI_B, ..PadOut::default() };
        let fake = drive_pad(&Driving {
            input: &i,
            s: &s,
            out: &out,
            command: GearCommand::Hold(1),
            in_car: true,
            car: car(1),
            matrix: Some((0.0, 0.0)),
            handbrake_held: pedals::HoldState::default(),
            steer: None,
            fake_real: Some(real),
        });
        assert_eq!(fake.pad.buttons, XI_B | XI_HANDBRAKE);
        // A real A (the handbrake) pressed on the pad stays pressed without the brake.
        let i = input(0.0, 0.0);
        let fake = drive_pad(&Driving {
            input: &i,
            s: &s,
            out: &out,
            command: GearCommand::Hold(1),
            in_car: true,
            car: car(1),
            matrix: Some((0.0, 0.0)),
            handbrake_held: pedals::HoldState::default(),
            steer: None,
            fake_real: Some(PadOut { buttons: XI_HANDBRAKE, ..PadOut::default() }),
        });
        assert_eq!((fake.handbrake, fake.pad.buttons), (false, XI_HANDBRAKE));
    }

    #[test]
    fn the_handbrake_holds_with_hysteresis_and_does_not_alternate() {
        let s = Settings::default();
        let i = input(0.0, 1.0);
        let out = shifter(GearMode::HPattern, GearCommand::Hold(1));
        let step = |v: f32, held: bool| {
            drive_pad(&Driving {
                input: &i,
                s: &s,
                out: &out,
                command: GearCommand::Hold(1),
                in_car: true,
                car: car(1),
                matrix: Some((v, 0.0)),
                handbrake_held: pedals::HoldState { held, armed: false },
                steer: None,
                fake_real: None,
            })
            .handbrake
        };
        assert!(!step(2.5, false), "not engaged over 2 km/h (the brake brakes there)");
        assert!(step(2.5, true), "held: stays under 3 km/h");
        assert!(!step(3.1, true), "lets go over 3 km/h");
        // Pushed around 2 km/h on a slope once held: no alternation (the brake would flip LT / RB each tick).
        let mut held = false;
        let mut flips = 0;
        for v in [1.9, 1.2, 2.2, 1.8, 2.4, 2.0, 1.6, 2.3] {
            let now = step(v, held);
            flips += u32::from(now != held);
            held = now;
        }
        assert_eq!((flips, held), (1, true));
    }

    #[test]
    fn the_handbrake_lever_adds_the_games_handbrake_and_nothing_else() {
        let pad = PadOut { buttons: XI_B, lt: 3, rt: 4, lx: 5, ..PadOut::default() };
        assert_eq!(with_handbrake(pad, false), pad);
        assert_eq!(with_handbrake(pad, true), PadOut { buttons: XI_B | XI_A, ..pad });
    }

    #[test]
    fn the_play_clock_counts_only_focused_play() {
        let mut c = PlayClock::default();
        assert_eq!(c.tick(true, 1000), 0);
        assert_eq!(c.tick(true, 2000), 1000);
        // Unfocused or paused for 10 s: not counted.
        assert_eq!(c.tick(false, 2500), 1000);
        assert_eq!(c.tick(false, 12000), 1000);
        assert_eq!(c.tick(true, 12004), 1000);
        assert_eq!(c.tick(true, 14004), 3000);
        c.reset();
        assert_eq!(c.tick(true, 15000), 0);
    }

    #[test]
    fn the_routing_line_is_told_at_most_once_a_second() {
        let mut t = Throttled::new(None, 1000);
        assert_eq!(t.update(None, 0), None);
        assert_eq!(t.update(Some(SpeedSource::Matrix), 10), Some(Some(SpeedSource::Matrix)));
        // Flapping within the second: nothing; back to the told value: nothing.
        assert_eq!(t.update(Some(SpeedSource::Gearbox), 20), None);
        assert_eq!(t.update(Some(SpeedSource::Matrix), 30), None);
        assert_eq!(t.update(Some(SpeedSource::Gearbox), 500), None);
        // Still different after the second: told.
        assert_eq!(t.update(Some(SpeedSource::Gearbox), 1010), Some(Some(SpeedSource::Gearbox)));
        assert_eq!(t.update(Some(SpeedSource::Gearbox), 3000), None);
    }

    #[test]
    fn the_vehicle_lock_steers_the_real_wheel_and_never_the_fake_one() {
        let s = Settings::default();
        let mut i = input(0.0, 0.0);
        // 187.5 of 450 deg on a 25-deg, ratio-15 car (375 deg each side): half lock.
        i.steer = 187.5 / 450.0;
        let out = shifter(GearMode::HPattern, GearCommand::Hold(1));
        let tick = |steer: Option<VehicleSteer>, fake_real: Option<PadOut>| {
            drive_pad(&Driving {
                input: &i,
                s: &s,
                out: &out,
                command: GearCommand::Hold(1),
                in_car: true,
                car: car(1),
                matrix: Some((0.0, 0.0)),
                handbrake_held: pedals::HoldState::default(),
                steer,
                fake_real,
            })
            .pad
            .lx
        };
        let v = Some(VehicleSteer { lock_deg: 25.0, ratio: 15.0 });
        let half = 0.2 + 0.8 * 0.5;
        assert!((f32::from(tick(v, None)) - half * 32767.0).abs() < 2.0, "real wheel: per-vehicle lock");
        // Phase 1 (steer_lock_deg 225): 187.5 deg is well past half of it.
        let phase1 = tick(None, None);
        assert_ne!(phase1, tick(v, None));
        // Fake wheel: the phase-1 mapping of its stick, whatever the lock.
        let real = PadOut { lx: -1234, ..PadOut::default() };
        assert_eq!(tick(v, Some(real)), phase1);
        assert_eq!(tick(None, Some(real)), phase1);
    }

    #[test]
    fn the_lock_is_told_once_per_reading_and_degrees_once_ever() {
        let mut n = LockNews::default();
        let v = VehicleSteer { lock_deg: 40.0, ratio: 15.0 };
        assert!(n.update(None, 900.0).is_empty());
        let l = n.update(Some((0.6981, v, LockUnit::Radians)), 900.0);
        assert_eq!(l.len(), 1);
        assert!(l[0].contains("40.0 deg") && l[0].contains("+-450 wheel deg"), "{l:?}");
        assert!(n.update(Some((0.6981, v, LockUnit::Radians)), 900.0).is_empty(), "unchanged: quiet");
        let l = n.update(Some((35.0, VehicleSteer { lock_deg: 35.0, ratio: 15.0 }, LockUnit::Degrees)), 900.0);
        assert_eq!(l.len(), 2, "{l:?}");
        assert!(l[0].contains("degrees"));
        // Out of the car, back in another car read in degrees: the lock again, the unit not.
        assert!(n.update(None, 900.0).is_empty());
        let l = n.update(Some((30.0, VehicleSteer { lock_deg: 30.0, ratio: 15.0 }, LockUnit::Degrees)), 900.0);
        assert_eq!(l.len(), 1, "{l:?}");
    }

    #[test]
    fn heavy_vehicles_use_the_heavy_ratio_once_their_mass_is_read() {
        let s = Settings::default();
        let ratio = |mass: Option<f32>| vehicle_mapping(Some(0.6981), true, mass, &s).map(|(_, v, _)| v.ratio);
        assert_eq!(ratio(None), Some(15.0), "mass unknown: steer_ratio, as before");
        assert_eq!(ratio(Some(1580.0)), Some(15.0), "city car");
        assert_eq!(ratio(Some(2205.0)), Some(15.0), "sports sedan");
        assert_eq!(ratio(Some(3500.0)), Some(22.0), "from heavy_kg");
        assert_eq!(ratio(Some(10_000.0)), Some(22.0), "bus");
        assert_eq!(vehicle_mapping(None, false, Some(10_000.0), &s), None, "no linked car: the phase-1 mapping");
        let m = vehicle_mapping(Some(0.6981), true, Some(10_000.0), &s);
        assert!(m.is_some_and(|(r, v, u)| r == 0.6981 && (v.lock_deg - 40.0).abs() < 0.01 && u == LockUnit::Radians));
        let mut off = s.clone();
        off.steer_ratio = 0.0;
        assert_eq!(vehicle_mapping(Some(0.6981), true, Some(10_000.0), &off), None, "per-vehicle lock off");
    }

    #[test]
    fn a_linked_car_without_a_valid_lock_uses_the_default_lock() {
        let s = Settings::default();
        let d = |raw: Option<f32>| vehicle_mapping(raw, true, None, &s).map(|(_, v, u)| (v.lock_deg, u));
        assert_eq!(d(None), Some((40.0, LockUnit::Default)), "unreadable");
        assert_eq!(d(Some(7.0)), Some((40.0, LockUnit::Default)), "out of range");
        let mut off = s.clone();
        off.steer_ratio = 0.0;
        assert_eq!(vehicle_mapping(None, true, None, &off), None, "per-vehicle lock off: phase 1");
        assert_eq!(vehicle_mapping(None, false, None, &s), None, "no linked car: phase 1");
    }

    #[test]
    fn direct_steering_targets_the_per_vehicle_steering_only_when_asked_and_mapped() {
        let mut s = Settings::default();
        s.steer_direct = true;
        let mut i = input(0.0, 0.0);
        // 187.5 of 450 deg on a 25-deg (0.4363 rad), ratio-15 car (375 deg each side): half lock.
        i.steer = 187.5 / 450.0;
        fn ask<'a>(s: &'a Settings, i: Option<&'a WheelInput>) -> DirectAsk<'a> {
            DirectAsk {
                steer_direct: s.steer_direct,
                in_car: true,
                pilot: false,
                input: i,
                raw_lock: Some(25f32.to_radians()),
                mass_kg: None,
                s,
            }
        }
        let a = ask(&s, Some(&i));
        let (t, lock) = direct_target(&a).expect("asked and mapped");
        assert!((t - 0.5).abs() < 1e-4 && (lock - 25.0).abs() < 1e-3, "{t} {lock}");
        // The same as the stick's per-vehicle mapping, without the stick's dead zone or anti-dead zone.
        assert!((t - shaping::steer_from_wheel(187.5, 25.0, 15.0, 900.0)).abs() < 1e-4);
        // Past the full lock: saturated at 1; the other way: negative.
        i.steer = -1.0;
        assert_eq!(direct_target(&ask(&s, Some(&i))).map(|x| x.0), Some(-1.0));
        i.steer = 187.5 / 450.0;
        // steer_direct = 0, a passenger or on foot, the test pilot, no input: none (the stock path).
        let mut off = s.clone();
        off.steer_direct = false;
        assert_eq!(direct_target(&ask(&off, Some(&i))), None, "steer_direct = 0");
        assert_eq!(direct_target(&DirectAsk { in_car: false, ..ask(&s, Some(&i)) }), None, "not the driver");
        assert_eq!(direct_target(&DirectAsk { pilot: true, ..ask(&s, Some(&i)) }), None, "the test pilot");
        assert_eq!(direct_target(&ask(&s, None)), None, "no wheel input");
        // No mapping: steer_ratio = 0, the lock not read, or out of range (a default lock is not the game's).
        let mut no_ratio = s.clone();
        no_ratio.steer_ratio = 0.0;
        assert_eq!(direct_target(&ask(&no_ratio, Some(&i))), None, "steer_ratio = 0");
        assert_eq!(direct_target(&DirectAsk { raw_lock: None, ..ask(&s, Some(&i)) }), None, "no lock");
        assert_eq!(direct_target(&DirectAsk { raw_lock: Some(7.0), ..ask(&s, Some(&i)) }), None, "out of range");
        // A heavy vehicle: the heavy ratio (25 x 22 = 550 > 450: the full lock at the wheel's own stop).
        let heavy = direct_target(&DirectAsk { mass_kg: Some(10_000.0), ..ask(&s, Some(&i)) }).map(|x| x.0);
        assert!(heavy.is_some_and(|t| (t - 187.5 / 450.0).abs() < 1e-4), "{heavy:?}");
    }

    #[test]
    fn counter_steer_adds_to_the_wheels_angle() {
        let s = Settings::default();
        let mut i = input(0.0, 0.0);
        i.steer = 0.1;
        assert_eq!(with_counter_steer(&i, 0.0, None, &s), i);
        // 25 deg x 15: full lock at 375 of 450 wheel degrees; a fifth of it is 75 deg.
        let v = Some(VehicleSteer { lock_deg: 25.0, ratio: 15.0 });
        assert!((with_counter_steer(&i, 0.2, v, &s).steer - (0.1 + 75.0 / 450.0)).abs() < 1e-5);
        // Phase 1: of steer_lock_deg.
        assert!((with_counter_steer(&i, -0.2, None, &s).steer - 0.0).abs() < 1e-5);
    }

    #[test]
    fn the_cabin_wheel_turns_by_the_wheels_whole_angle_only_when_asked() {
        let s = Settings::default();
        let mut i = input(0.0, 0.0);
        // Full right on a 900-degree wheel: 450 degrees, past any vehicle's full lock (no saturation).
        i.steer = 1.0;
        assert_eq!(cabin_wheel_deg(true, true, false, Some(&i), &s), Some(450.0));
        i.steer = -0.25;
        assert_eq!(cabin_wheel_deg(true, true, false, Some(&i), &s), Some(-112.5));
        let mut narrow = s.clone();
        narrow.wheel_range_deg = 270.0;
        assert_eq!(cabin_wheel_deg(true, true, false, Some(&i), &narrow), Some(-33.75), "a 270-degree wheel");
        // wheel_anim = 0, a passenger or on foot, the test pilot, no input read: the game's own animation.
        assert_eq!(cabin_wheel_deg(false, true, false, Some(&i), &s), None);
        assert_eq!(cabin_wheel_deg(true, false, false, Some(&i), &s), None);
        assert_eq!(cabin_wheel_deg(true, true, true, Some(&i), &s), None);
        assert_eq!(cabin_wheel_deg(true, true, false, None, &s), None);
    }

    /// Run 15 (the car steered the wrong way): the target is in the wheel's convention, right positive, the same
    /// sign as the stick's LX for the same input (the game crate converts it to the game's sign).
    #[test]
    fn direct_steering_has_the_stick_s_sign_real_and_fake() {
        let mut user = Settings::default();
        user.steer_direct = true;
        let fake = {
            let mut u = user.clone();
            u.fake_wheel = true;
            fakewheel::settings(&u)
        };
        let lock = 38.4f32.to_radians();
        let v = shaping::vehicle_steer(Some(lock), None, &user).map(|x| x.0);
        for steer in [1.0f32, 0.6, 0.2, 0.05, -0.05, -0.2, -0.6, -1.0] {
            let mut i = input(0.0, 0.0);
            i.steer = steer;
            // Real wheel: the stick with the per-vehicle mapping. Fake wheel: the phase-1 stick (as drive_pad does).
            for (s, stick_steer) in [(&user, v), (&fake, None)] {
                let a = DirectAsk {
                    steer_direct: true,
                    in_car: true,
                    pilot: false,
                    input: Some(&i),
                    raw_lock: Some(lock),
                    mass_kg: None,
                    s,
                };
                let (t, _) = direct_target(&a).expect("mapped");
                let lx = to_pad(&i, s, true, 0, stick_steer).lx;
                assert!(lx != 0 && t != 0.0, "steer {steer}: lx {lx} target {t}");
                assert_eq!(t > 0.0, lx > 0, "steer {steer}: target {t} and stick {lx} agree in sign");
                assert_eq!(t > 0.0, steer > 0.0, "right (positive) gives a positive target");
            }
        }
    }

    #[test]
    fn direct_steering_in_fake_wheel_mode_follows_the_pad_stick() {
        let mut user = Settings::default();
        user.steer_direct = true;
        user.fake_wheel = true;
        let s = fakewheel::settings(&user);
        // Half stick: half of the wheel range, on a 40-deg car (600 > 450: full lock at the stop): s = 0.5.
        let mut i = input(0.0, 0.0);
        i.steer = 0.5;
        let a = DirectAsk {
            steer_direct: true,
            in_car: true,
            pilot: false,
            input: Some(&i),
            raw_lock: Some(40f32.to_radians()),
            mass_kg: None,
            s: &s,
        };
        let t = direct_target(&a).map(|x| x.0);
        assert!(t.is_some_and(|t| (t - 0.5).abs() < 1e-4), "{t:?}");
    }

    /// Run 15: fake-wheel mode with a DualSense (not seen through XInput) published a centred target and locked the
    /// road wheels straight. The target is published only when the source was read this tick.
    #[test]
    fn direct_steering_publishes_only_when_the_input_source_was_read() {
        let mut user = Settings::default();
        user.steer_direct = true;
        user.fake_wheel = true;
        let fake = fakewheel::settings(&user);
        // The fake wheel's input with the slot unread: a centred stick (what read() gives with no pad).
        let i = input(0.0, 0.0);
        let ask = |read: bool| {
            let a = DirectAsk {
                steer_direct: true,
                in_car: true,
                pilot: false,
                input: Some(&i).filter(|_| read),
                raw_lock: Some(40f32.to_radians()),
                mass_kg: None,
                s: &fake,
            };
            direct_target(&a)
        };
        assert_eq!(ask(source_read(true, false, false)), None, "fake wheel, pad not read: nothing published");
        assert_eq!(ask(source_read(true, true, false)), None, "fake wheel: the wheel's read does not count");
        assert_eq!(ask(source_read(true, false, true)).map(|x| x.0), Some(0.0), "fake wheel, pad read: centred");
        // Real wheel: its own read.
        assert!(source_read(false, true, false));
        assert!(!source_read(false, false, true));
    }

    #[test]
    fn auto_drive_sends_no_steering_and_passes_the_pedals_and_buttons() {
        let s = Settings { buttons: vec![(3, 0x4000)], ..Settings::default() };
        let mut i = input(0.8, 0.6);
        i.steer = 0.4;
        i.clutch = 0.9;
        i.buttons = 1 << 2;
        let a = autodrive_input(&i);
        assert_eq!((a.steer, a.gas, a.brake), (0.0, 0.8, 0.6), "only the steering is neutral (run 16: RT/LT set the AI's speed)");
        assert_eq!((a.clutch, a.buttons, a.pov), (0.9, i.buttons, i.pov));
        // Through the tick: LX 0, the pedals stock (brake = LT, throttle = RT: the game's automatic), no handbrake
        // hold; the button (X) passes.
        let out = shifter(GearMode::HPattern, GearCommand::Automatic);
        let d = drive_pad(&Driving {
            input: &a,
            s: &s,
            out: &out,
            command: GearCommand::Automatic,
            in_car: true,
            car: car(2),
            matrix: Some((0.0, 0.0)),
            handbrake_held: pedals::HoldState::default(),
            steer: Some(VehicleSteer { lock_deg: 40.0, ratio: 15.0 }),
            fake_real: None,
        });
        assert_eq!((d.pad.lx, d.pad.lt, d.pad.rt, d.handbrake), (0, trigger(0.6), trigger(0.8), false));
        assert_eq!(d.pad.buttons, 0x4000);
        // Fake wheel: the real pad's other sticks and buttons pass, LX neutral, the triggers (its pedals) pass.
        let real = PadOut { buttons: XI_A, lt: 200, rt: 200, lx: 30000, ly: -500, rx: 7, ry: 9 };
        let d = drive_pad(&Driving {
            input: &a,
            s: &s,
            out: &out,
            command: GearCommand::Automatic,
            in_car: true,
            car: car(2),
            matrix: Some((0.0, 0.0)),
            handbrake_held: pedals::HoldState::default(),
            steer: None,
            fake_real: Some(real),
        });
        assert_eq!((d.pad.lx, d.pad.lt, d.pad.rt), (0, trigger(0.6), trigger(0.8)));
        assert_eq!((d.pad.buttons & XI_A, d.pad.ly, d.pad.rx, d.pad.ry), (XI_A, -500, 7, 9));
    }

    #[test]
    fn the_follow_target_maps_the_games_steering_back_to_the_wheel() {
        let s = Settings::default();
        // 25 deg x 15: 375 wheel deg each side; half right is 187.5 deg.
        let v = Some(VehicleSteer { lock_deg: 25.0, ratio: 15.0 });
        assert!((follow_target_deg(0.5, v, &s) - 187.5).abs() < 1e-3);
        assert!((follow_target_deg(-1.0, v, &s) + 375.0).abs() < 1e-3, "left: negative");
        assert!((follow_target_deg(2.0, v, &s) - 375.0).abs() < 1e-3, "clamped to the lock");
        // The inverse of the stick's per-vehicle mapping.
        let t = follow_target_deg(0.3, v, &s);
        assert!((shaping::steer_from_wheel(t, 25.0, 15.0, s.wheel_range_deg) - 0.3).abs() < 1e-4);
        // No per-vehicle mapping: the phase-1 one (225 deg for the full stick), within the wheel's range.
        assert!((follow_target_deg(0.5, None, &s) - 112.5).abs() < 1e-3);
        let mut narrow = s.clone();
        narrow.wheel_range_deg = 270.0;
        assert!((follow_target_deg(-1.0, None, &narrow) + 135.0).abs() < 1e-3);
        assert_eq!(follow_target_deg(f32::NAN, None, &s), 0.0);
        assert_eq!(follow_target_deg(f32::NAN, v, &s), 0.0);
    }

    #[test]
    fn autodrive_0_ignores_the_games_auto_drive_entirely() {
        assert!(autodrive_active(true, true, true));
        assert!(!autodrive_active(true, false, true), "autodrive = 0: never on, even detected");
        assert!(!autodrive_active(true, true, false), "not detected");
        assert!(!autodrive_active(false, true, true), "not driving");
        // With it off, the tick is the driver's: the steering is not neutralised (the input as it is).
        let s = Settings { autodrive: false, ..Settings::default() };
        let mut i = input(0.5, 0.0);
        i.steer = 0.4;
        let sent = if autodrive_active(true, s.autodrive, true) { autodrive_input(&i) } else { i };
        assert_eq!(sent, i);
    }

    #[test]
    fn the_follow_holds_through_a_gap_of_up_to_200_ms() {
        let mut g = FollowGap::default();
        assert_eq!(g.mode(None, Some(5.0), 0), FollowMode::Normal, "no target yet");
        assert_eq!(g.mode(Some(30.0), Some(5.0), 10), FollowMode::Servo { target: 30.0, pos: 5.0 });
        // The game's steering unread: the last target kept for 200 ms.
        assert_eq!(g.mode(None, Some(6.0), 100), FollowMode::Servo { target: 30.0, pos: 6.0 });
        assert_eq!(g.mode(None, Some(6.0), 210), FollowMode::Servo { target: 30.0, pos: 6.0 });
        assert_eq!(g.mode(None, Some(6.0), 211), FollowMode::Normal, "over 200 ms: the normal effects");
        assert_eq!(g.mode(Some(-10.0), Some(6.0), 300), FollowMode::Servo { target: -10.0, pos: 6.0 });
        // The wheel unread: held (no spring, no servo force) for 200 ms.
        assert_eq!(g.mode(Some(-10.0), None, 304), FollowMode::Hold);
        assert_eq!(g.mode(Some(-10.0), None, 500), FollowMode::Hold);
        assert_eq!(g.mode(Some(-10.0), None, 501), FollowMode::Normal);
        assert_eq!(g.mode(Some(-10.0), Some(1.0), 504), FollowMode::Servo { target: -10.0, pos: 1.0 });
        // Both unread: held while both are within the gap.
        assert_eq!(g.mode(None, None, 600), FollowMode::Hold);
        assert_eq!(g.mode(None, None, 705), FollowMode::Normal);
        g.reset();
        assert_eq!(g.mode(None, Some(0.0), 706), FollowMode::Normal, "reset: no target");
    }

    #[test]
    fn a_held_gear_refused_on_hand_back_is_told_once() {
        let line = "autodrive: held gear 2 refused on hand-back (over-rev); neutral until the lever moves";
        let mut h = HandBack::default();
        assert_eq!(h.check(0, GearCommand::Hold(2), true), None, "no hand-back yet");
        h.start(1000);
        assert_eq!(h.check(1004, GearCommand::Hold(2), false), None);
        assert_eq!(h.check(1008, GearCommand::Hold(2), true), Some(line.to_owned()));
        assert_eq!(h.check(1012, GearCommand::Hold(2), true), None, "once");
        // Reverse is told as R.
        h.start(2000);
        assert!(h.check(2004, GearCommand::Hold(-1), true).is_some_and(|l| l.contains("held gear R refused")));
        // The lever moved first, or more than 2 s after: not told.
        h.start(3000);
        assert_eq!(h.check(3004, GearCommand::Hold(3), false), None);
        assert_eq!(h.check(3008, GearCommand::Hold(2), true), None, "the lever moved");
        h.start(4000);
        assert_eq!(h.check(6001, GearCommand::Hold(2), true), None, "too late");
        // Not a held gear: nothing.
        h.start(7000);
        assert_eq!(h.check(7004, GearCommand::Automatic, true), None);
    }

    #[test]
    fn the_weight_is_told_once_per_mass() {
        let s = Settings::default();
        let mut n = WeightNews::default();
        assert_eq!(n.update(None, &s), None, "not read: weight 1.0, nothing to tell");
        let l = n.update(Some(10_000.0), &s);
        assert!(l.as_deref().is_some_and(|l| l.contains("10000 kg") && l.contains("x2.00")), "{l:?}");
        assert_eq!(n.update(Some(10_000.0), &s), None, "unchanged: quiet");
        let mut off = s.clone();
        off.weight_by_mass = false;
        let l = n.update(Some(10_000.0), &off);
        assert!(l.as_deref().is_some_and(|l| l.contains("x1.00")), "setting changed: told again {l:?}");
        assert_eq!(n.update(None, &s), None);
        assert!(n.update(Some(1580.0), &s).is_some_and(|l| l.contains("x1.06")), "next vehicle");
    }

    #[test]
    fn sequential_routes_by_the_held_gear() {
        // Shifted down to R: the game still shows 1, the throttle already backs up.
        let mut c = car(1);
        if let Some(c) = c.as_mut() {
            c.seq_held = Some(-1);
        }
        let d = tick(0.5, 0.0, GearMode::Sequential, GearCommand::Sequential(0), c, Some((0.0, 0.0)));
        assert_eq!((d.pad.lt, d.pad.rt, d.gear), (trigger(0.5), 0, Some(-1)));
    }

    #[test]
    fn fake_wheel_passes_the_real_pad_through_with_routed_triggers() {
        let s = Settings::default();
        let i = input(0.6, 0.0);
        let out = shifter(GearMode::HPattern, GearCommand::Hold(-1));
        let real = PadOut { buttons: XI_A | XI_LB, lt: 0, rt: 153, lx: 0, ly: -9000, rx: 400, ry: 32767 };
        let d = drive_pad(&Driving {
            input: &i,
            s: &s,
            out: &out,
            command: GearCommand::Hold(-1),
            in_car: true,
            car: car(1),
            matrix: Some((0.0, 0.0)),
            handbrake_held: pedals::HoldState::default(),
            steer: None,
            fake_real: Some(real),
        });
        // Routed (reverse: the throttle on LT), then passed through: LB cleared, the other sticks kept.
        assert_eq!((d.pad.lt, d.pad.rt), (trigger(0.6), 0));
        assert_eq!((d.pad.buttons, d.pad.ly, d.pad.rx, d.pad.ry), (XI_A, -9000, 400, 32767));
    }
}
