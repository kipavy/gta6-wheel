//! The in-game settings menu without its drawing: the items and their values, stepping, clamping and cycling,
//! navigation with hold-to-repeat, the ways to open and close it, what is hidden from the game while it is open, and
//! the debounced ini writes. The ini stays the single source of truth: a change is written to it and the settings
//! reload applies it.

use crate::preset::{self, FeelPreset};
use crate::bind::{Target, TARGETS};
use crate::settings::{self, Language, Settings};
use crate::shaping::dpad;
use crate::types::{GearMode, WheelInput};

/// A change held down repeats after this long...
pub const REPEAT_DELAY_MS: u64 = 400;
/// ...then this often.
pub const REPEAT_EVERY_MS: u64 = 150;
/// How long View + Menu must be held on a pad to open (or close) the menu.
pub const PAD_COMBO_MS: u64 = 500;
/// Changes are written to the ini this long after the last one.
pub const WRITE_DELAY_MS: u64 = 300;

/// XInput button bits the menu reads.
pub const XI_UP: u16 = 0x0001;
pub const XI_DOWN: u16 = 0x0002;
pub const XI_LEFT: u16 = 0x0004;
pub const XI_RIGHT: u16 = 0x0008;
pub const XI_MENU: u16 = 0x0010;
pub const XI_VIEW: u16 = 0x0020;
pub const XI_A: u16 = 0x1000;
pub const XI_B: u16 = 0x2000;
/// What the menu navigates with on a pad: hidden from the game while it is open.
pub const NAV_BUTTONS: u16 = XI_UP | XI_DOWN | XI_LEFT | XI_RIGHT | XI_A | XI_B | XI_VIEW | XI_MENU;

/// The menu's language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Fr,
    En,
}

/// `language`; `auto` follows the Windows UI language id (`GetUserDefaultUILanguage`): French (primary language
/// 0x0C, any country) gives fr, anything else en.
pub fn resolve_language(setting: Language, ui_langid: u16) -> Lang {
    match setting {
        Language::Fr => Lang::Fr,
        Language::En => Lang::En,
        Language::Auto if ui_langid & 0x3ff == 0x0c => Lang::Fr,
        Language::Auto => Lang::En,
    }
}

fn tr(lang: Lang, (fr, en): (&'static str, &'static str)) -> &'static str {
    match lang {
        Lang::Fr => fr,
        Lang::En => en,
    }
}

/// The groups, in menu order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Ffb,
    Impacts,
    Tyres,
    Steering,
    Autodrive,
    Assists,
    Gearbox,
    Controls,
    Hud,
}

impl Group {
    pub fn title(self, lang: Lang) -> &'static str {
        tr(
            lang,
            match self {
                Group::Ffb => ("Retour de force", "Force feedback"),
                Group::Impacts => ("Chocs", "Impacts"),
                Group::Tyres => ("Pneus et route", "Tyres & road"),
                Group::Steering => ("Direction", "Steering"),
                Group::Autodrive => ("Conduite auto du jeu", "Game's auto-drive"),
                Group::Assists => ("Aides à la conduite", "Driving assists"),
                Group::Gearbox => ("Boîte", "Gearbox"),
                Group::Controls => ("Commandes", "Controls"),
                Group::Hud => ("Affichage", "Display"),
            },
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    None,
    Pct,
    Deg,
}

/// How an item's value changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// 0/1: left, right, A and Enter toggle it.
    Toggle,
    /// Left/right step it within the settings' range (clamped).
    Number { range: (f32, f32), step: f32, unit: Unit },
    /// `default_mode`: left/right (and A) cycle automatic, sequential, hpattern.
    Mode,
    /// `feel_preset`: left/right (and A) cycle the presets.
    Preset,
}

/// One menu item: an ini key, its group, how it changes, its label and one-line hint (French, English).
#[derive(Clone, Copy, Debug)]
pub struct Item {
    pub key: &'static str,
    pub group: Group,
    pub kind: Kind,
    pub label: (&'static str, &'static str),
    pub hint: (&'static str, &'static str),
}

const PCT: Kind = Kind::Number { range: (0.0, settings::PCT_MAX as f32), step: 5.0, unit: Unit::Pct };

/// The hint of `steer_direct` turned on while its hook was not installed at start.
pub const RESTART_HINT: (&str, &str) = ("redémarrage du jeu nécessaire", "restart the game to apply");

/// The items, in order.
pub const ITEMS: [Item; 47] = [
    Item {
        key: "ffb",
        group: Group::Ffb,
        kind: Kind::Toggle,
        label: ("Retour de force", "Force feedback"),
        hint: ("Toutes les forces du volant", "All of the wheel's forces"),
    },
    Item {
        key: "spring",
        group: Group::Ffb,
        kind: PCT,
        label: ("Rappel au centre", "Centring spring"),
        hint: ("Force qui ramène le volant au centre", "How hard the wheel pulls back to centre"),
    },
    Item {
        key: "damper",
        group: Group::Ffb,
        kind: PCT,
        label: ("Amortissement", "Damper"),
        hint: ("Freine les mouvements rapides du volant", "Resists fast wheel movements"),
    },
    Item {
        key: "rumble",
        group: Group::Ffb,
        kind: PCT,
        label: ("Vibrations", "Rumble"),
        hint: ("Vibrations du jeu : chocs, bordures", "The game's rumble: hits, kerbs"),
    },
    Item {
        key: "weight_by_mass",
        group: Group::Ffb,
        kind: Kind::Toggle,
        label: ("Poids selon la masse", "Weight by mass"),
        hint: ("Volant plus lourd dans les véhicules lourds", "A heavier wheel in heavier vehicles"),
    },
    Item {
        key: "feel_preset",
        group: Group::Ffb,
        kind: Kind::Preset,
        label: ("Ressenti de conduite", "Driving feel"),
        hint: ("Module vos réglages sans les modifier (Aucun : tels quels)", "Scales your settings without changing them (Off: as they are)"),
    },
    Item {
        key: "ffb_fade_in",
        group: Group::Ffb,
        kind: Kind::Toggle,
        label: ("Montée en douceur", "Soft start"),
        hint: ("Les forces montent en une seconde quand on prend le volant", "The forces come in over a second when you take the wheel"),
    },
    Item {
        key: "ffb_guard",
        group: Group::Ffb,
        kind: Kind::Toggle,
        label: ("Anti-emballement", "Runaway guard"),
        hint: ("Coupe 2 s une force qui fait filer le volant", "Cuts for 2 s a force that spins the wheel away"),
    },
    Item {
        key: "ffb_invert",
        group: Group::Ffb,
        kind: Kind::Toggle,
        label: ("Inverser les forces", "Invert forces"),
        hint: ("Si le volant joue chocs et pneus à l'envers", "If the wheel plays kicks and tyre forces backwards"),
    },
    Item {
        key: "min_force",
        group: Group::Ffb,
        kind: Kind::Number { range: (0.0, 40.0), step: 2.0, unit: Unit::Pct },
        label: ("Force minimale", "Minimum force"),
        hint: ("Pour les volants à courroie ou engrenages qui avalent les petites forces", "For belt and gear wheels that swallow small forces"),
    },
    Item {
        key: "soft_clip",
        group: Group::Ffb,
        kind: Kind::Toggle,
        label: ("Saturation douce", "Soft clipping"),
        hint: ("Compresse les forces les plus fortes au lieu de les écrêter", "Compresses the strongest forces instead of clipping them"),
    },
    Item {
        key: "abs_feel",
        group: Group::Ffb,
        kind: PCT,
        label: ("ABS", "ABS"),
        hint: ("Pulsation au freinage appuyé", "A pulse under hard braking"),
    },
    Item {
        key: "shift_feel",
        group: Group::Ffb,
        kind: PCT,
        label: ("Passage de vitesse", "Gear change"),
        hint: ("Un coup bref quand une vitesse passe", "A short kick when a gear engages"),
    },
    Item {
        key: "engine_feel",
        group: Group::Ffb,
        kind: PCT,
        label: ("Vibration moteur", "Engine vibration"),
        hint: ("Le moteur dans le volant, selon le régime", "The engine in the wheel, with the revs"),
    },
    Item {
        key: "stall_feel",
        group: Group::Ffb,
        kind: PCT,
        label: ("Calage dans le volant", "Stall feel"),
        hint: ("Ça broute avant de caler, ça pulse au démarreur", "A shudder before a stall, a pulse with the starter"),
    },
    Item {
        key: "air_feel",
        group: Group::Ffb,
        kind: PCT,
        label: ("Sauts", "Jumps"),
        hint: ("Volant léger en l'air, choc à la retombée", "A light wheel in the air, a thump on landing"),
    },
    Item {
        key: "impacts",
        group: Group::Impacts,
        kind: Kind::Toggle,
        label: ("Chocs directionnels", "Directional impacts"),
        hint: ("Un à-coup du côté où la voiture est poussée", "A kick the way the car is shoved"),
    },
    Item {
        key: "impact_strength",
        group: Group::Impacts,
        kind: Kind::Number { range: settings::IMPACT_STRENGTH, step: 0.1, unit: Unit::None },
        label: ("Force des chocs", "Impact strength"),
        hint: ("Négatif : l'à-coup part dans l'autre sens", "Negative: the kick goes the other way"),
    },
    Item {
        key: "passenger_impacts",
        group: Group::Impacts,
        kind: Kind::Toggle,
        label: ("Chocs en passager", "Impacts as a passenger"),
        hint: ("Ressentir les chocs assis en passager", "Feel the jolts while riding as a passenger"),
    },
    Item {
        key: "tyre_feel",
        group: Group::Tyres,
        kind: PCT,
        label: ("Ressenti des pneus", "Tyre feel"),
        hint: (
            "Les pneus avant prennent le relais du rappel avec la vitesse",
            "The front tyres take over from the spring as speed rises",
        ),
    },
    Item {
        key: "surface_feel",
        group: Group::Tyres,
        kind: PCT,
        label: ("Ressenti du terrain", "Surface feel"),
        hint: ("Vibration hors de la route (herbe, terre)", "A texture off the road (grass, dirt)"),
    },
    Item {
        key: "damage_feel",
        group: Group::Tyres,
        kind: PCT,
        label: ("Ressenti des crevaisons", "Damage feel"),
        hint: ("Un pneu crevé tire et fait vibrer le volant", "A flat tyre pulls and shakes the wheel"),
    },
    Item {
        key: "road_feel",
        group: Group::Tyres,
        kind: Kind::Number { range: settings::ROAD_FEEL, step: 0.1, unit: Unit::None },
        label: ("Ressenti de la route", "Road feel"),
        hint: (
            "Bosses et bordures du côté de la roue, grain du revêtement (0 = désactivé)",
            "Bumps and kerbs on the wheel's side, the surface's grain (0 = off)",
        ),
    },
    Item {
        key: "weather_feel",
        group: Group::Tyres,
        kind: PCT,
        label: ("Ressenti de la météo", "Weather feel"),
        hint: (
            "Volant plus léger sur route mouillée, ça tire et ça vibre dans les flaques et l'eau",
            "A lighter wheel on a wet road, a tug and a shake through puddles and water",
        ),
    },
    Item {
        key: "boat_feel",
        group: Group::Tyres,
        kind: PCT,
        label: ("Ressenti en bateau", "Boat feel"),
        hint: (
            "Vagues dans la barre, claque à la retombée, grondement quand la coque racle",
            "Waves in the helm, a slam when the hull lands, a rumble when it scrapes",
        ),
    },
    Item {
        key: "steer_direct",
        group: Group::Steering,
        kind: Kind::Toggle,
        label: ("Direction directe", "Direct steering"),
        hint: ("Les roues suivent exactement le volant", "The road wheels follow the wheel exactly"),
    },
    Item {
        key: "steer_ratio",
        group: Group::Steering,
        kind: Kind::Number { range: settings::STEER_RATIO, step: 1.0, unit: Unit::None },
        label: ("Démultiplication", "Steering ratio"),
        hint: ("Degrés de volant par degré de roue (0 = désactivé)", "Wheel degrees per road-wheel degree (0 = off)"),
    },
    Item {
        key: "wheel_range_deg",
        group: Group::Steering,
        kind: Kind::Number { range: settings::WHEEL_RANGE_DEG, step: 90.0, unit: Unit::Deg },
        label: ("Rotation du volant", "Wheel rotation"),
        hint: ("Rotation totale, de butée à butée", "Full rotation, lock to lock"),
    },
    Item {
        key: "pad_takeover",
        group: Group::Steering,
        kind: Kind::Toggle,
        label: ("Relais manette", "Gamepad takeover"),
        hint: (
            "Prendre une manette met le volant en pause ; toucher le volant le reprend",
            "Picking up a gamepad pauses the wheel; touching the wheel takes over again",
        ),
    },
    Item {
        key: "autodrive",
        group: Group::Autodrive,
        kind: Kind::Toggle,
        label: ("Détecter la conduite auto", "Detect auto-drive"),
        hint: (
            "Quand le jeu conduit (caméra ciné puis maintien Carré/X), le mod lui laisse la direction",
            "When the game drives (cinematic camera, then hold Square/X), the mod leaves it the steering",
        ),
    },
    Item {
        key: "autodrive_follow",
        group: Group::Autodrive,
        kind: Kind::Toggle,
        label: ("Volant suit la conduite auto", "Wheel follows auto-drive"),
        hint: ("Le volant tourne tout seul pendant la conduite auto", "The wheel turns by itself during auto-drive"),
    },
    Item {
        key: "autodrive_follow_strength",
        group: Group::Autodrive,
        kind: Kind::Number { range: settings::AUTODRIVE_FOLLOW_STRENGTH, step: 0.1, unit: Unit::None },
        label: ("Force du suivi", "Follow strength"),
        hint: ("Force maximale du suivi (part de la force du volant)", "The follow's largest force (share of full force)"),
    },
    Item {
        key: "cruise_control",
        group: Group::Assists,
        kind: Kind::Toggle,
        label: ("Régulateur de vitesse", "Cruise control"),
        hint: ("Bouton : cruise_button dans l'ini. Frein ou embrayage : annulé", "Button: cruise_button in the ini. Brake or clutch cancels"),
    },
    Item {
        key: "speed_limiter",
        group: Group::Assists,
        kind: Kind::Toggle,
        label: ("Limiteur de vitesse", "Speed limiter"),
        hint: ("Bouton : limiter_button dans l'ini. Frein : annulé", "Button: limiter_button in the ini. Brake cancels"),
    },
    Item {
        key: "launch_control",
        group: Group::Assists,
        kind: Kind::Toggle,
        label: ("Départ lancé (launch control)", "Launch control"),
        hint: ("À l'arrêt : tenir launch_button et les gaz, lâcher le bouton pour partir", "Stopped: hold launch_button and the throttle, let go of the button to launch"),
    },
    Item {
        key: "auto_blip",
        group: Group::Assists,
        kind: Kind::Toggle,
        label: ("Coup de gaz au rétrogradage", "Auto-blip on downshift"),
        hint: ("Un bref coup de gaz, roues débrayées, en rétrogradant", "A short blip, drive cut, when you shift down"),
    },
    Item {
        key: "ignition_cut",
        group: Group::Assists,
        kind: Kind::Toggle,
        label: ("Coupure au passage", "Ignition cut on upshift"),
        hint: ("Gaz coupés un instant en montant un rapport à fond", "Throttle cut for a moment on an upshift under power"),
    },
    Item {
        key: "drift_assist",
        group: Group::Assists,
        kind: PCT,
        label: ("Aide au contre-braquage", "Drift counter-steer"),
        hint: ("Ajoute du contre-braquage quand l'arrière glisse (0 = désactivé)", "Adds counter-steer when the rear slides (0 = off)"),
    },
    Item {
        key: "hud",
        group: Group::Hud,
        kind: Kind::Toggle,
        label: ("Affichage de conduite", "Driving HUD"),
        hint: (
            "Rapport, vitesse, régime, pédales, force au volant et G, en bas à droite",
            "Gear, speed, revs, pedals, wheel force and G, bottom right",
        ),
    },
    Item {
        key: "hud_mph",
        group: Group::Hud,
        kind: Kind::Toggle,
        label: ("Vitesse en mph", "Speed in mph"),
        hint: ("mph au lieu de km/h sur l'affichage", "mph instead of km/h on the HUD"),
    },
    Item {
        key: "default_mode",
        group: Group::Gearbox,
        kind: Kind::Mode,
        label: ("Mode de boîte", "Gearbox mode"),
        hint: ("Automatique, séquentielle ou grille en H", "Automatic, sequential or H-pattern"),
    },
    Item {
        key: "shift_leds",
        group: Group::Gearbox,
        kind: Kind::Toggle,
        label: ("LED de régime", "Rev shift LEDs"),
        hint: (
            "LED du volant selon le régime (Logitech G27/G29/G923, MOZA sans Pit House)",
            "The wheel's LEDs follow the revs (Logitech G27/G29/G923, MOZA without Pit House)",
        ),
    },
    Item {
        key: "stall",
        group: Group::Gearbox,
        kind: Kind::Toggle,
        label: ("Calage", "Engine stall"),
        hint: (
            "Grille en H : on cale sans gaz ou en freinant en prise. Redémarrer : embrayage + gaz",
            "H-pattern: stalls without throttle or braking in gear. Restart: clutch + throttle",
        ),
    },
    Item {
        key: "clutch_bite",
        group: Group::Gearbox,
        kind: Kind::Toggle,
        label: ("Point de patinage", "Clutch bite point"),
        hint: ("L'embrayage patine progressivement au lieu de couper d'un coup", "The clutch slips progressively instead of switching"),
    },
    Item {
        key: "clutch_bite_point",
        group: Group::Gearbox,
        kind: Kind::Number { range: (10.0, 90.0), step: 5.0, unit: Unit::Pct },
        label: ("Position du patinage", "Bite position"),
        hint: ("Milieu de la zone de patinage, en % de la course de la pédale", "Middle of the slip zone, % of the pedal's travel"),
    },
    Item {
        key: "gear_grind",
        group: Group::Gearbox,
        kind: Kind::Toggle,
        label: ("Craquement des vitesses", "Gear grinding"),
        hint: ("Grille en H : sans embrayage, ça craque et la vitesse ne passe pas", "H-pattern: without the clutch it grinds and the gear stays out"),
    },
    Item {
        key: "require_clutch",
        group: Group::Gearbox,
        kind: Kind::Toggle,
        label: ("Embrayage obligatoire", "Clutch required"),
        hint: ("Pas d'embrayage, pas de vitesse", "No clutch, no gear"),
    },
];

/// The item for an ini key.
pub fn item(key: &str) -> Option<&'static Item> {
    ITEMS.iter().find(|i| i.key == key)
}

/// An item's value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    Bool(bool),
    Num(f32),
    Mode(GearMode),
    Preset(FeelPreset),
}

/// The current value of a menu key in `s`.
pub fn value(s: &Settings, key: &str) -> Option<Value> {
    use Value::{Bool, Mode, Num};
    Some(match key {
        "ffb" => Bool(s.ffb),
        "spring" => Num(s.spring as f32),
        "damper" => Num(s.damper as f32),
        "rumble" => Num(s.rumble as f32),
        "ffb_fade_in" => Bool(s.ffb_fade_in),
        "ffb_guard" => Bool(s.ffb_guard),
        "ffb_invert" => Bool(s.ffb_invert),
        "min_force" => Num(s.min_force as f32),
        "soft_clip" => Bool(s.soft_clip),
        "abs_feel" => Num(s.abs_feel as f32),
        "shift_feel" => Num(s.shift_feel as f32),
        "engine_feel" => Num(s.engine_feel as f32),
        "stall_feel" => Num(s.stall_feel as f32),
        "air_feel" => Num(s.air_feel as f32),
        "feel_preset" => Value::Preset(s.feel_preset),
        "weight_by_mass" => Bool(s.weight_by_mass),
        "impacts" => Bool(s.impacts),
        "impact_strength" => Num(s.impact_strength),
        "passenger_impacts" => Bool(s.passenger_impacts),
        "tyre_feel" => Num(s.tyre_feel as f32),
        "surface_feel" => Num(s.surface_feel as f32),
        "damage_feel" => Num(s.damage_feel as f32),
        "road_feel" => Num(s.road_feel),
        "weather_feel" => Num(s.weather_feel as f32),
        "boat_feel" => Num(s.boat_feel as f32),
        "steer_direct" => Bool(s.steer_direct),
        "steer_ratio" => Num(s.steer_ratio),
        "wheel_range_deg" => Num(s.wheel_range_deg),
        "pad_takeover" => Bool(s.pad_takeover),
        "autodrive" => Bool(s.autodrive),
        "autodrive_follow" => Bool(s.autodrive_follow),
        "autodrive_follow_strength" => Num(s.autodrive_follow_strength),
        "cruise_control" => Bool(s.cruise_control),
        "speed_limiter" => Bool(s.speed_limiter),
        "launch_control" => Bool(s.launch_control),
        "auto_blip" => Bool(s.auto_blip),
        "ignition_cut" => Bool(s.ignition_cut),
        "drift_assist" => Num(s.drift_assist as f32),
        "default_mode" => Mode(s.default_mode),
        "require_clutch" => Bool(s.require_clutch),
        "stall" => Bool(s.stall),
        "clutch_bite" => Bool(s.clutch_bite),
        "clutch_bite_point" => Num(s.clutch_bite_point as f32),
        "gear_grind" => Bool(s.gear_grind),
        "hud" => Bool(s.hud),
        "hud_mph" => Bool(s.hud_mph),
        "shift_leds" => Bool(s.shift_leds),
        _ => return None,
    })
}

const MODES: [GearMode; 3] = [GearMode::Automatic, GearMode::Sequential, GearMode::HPattern];

fn mode_name(m: GearMode) -> &'static str {
    match m {
        GearMode::Automatic => "automatic",
        GearMode::Sequential => "sequential",
        GearMode::HPattern => "hpattern",
    }
}

fn decimals(kind: Kind) -> usize {
    match kind {
        Kind::Number { step, .. } if step < 1.0 => 1,
        _ => 0,
    }
}

fn number(x: f32, decimals: usize) -> String {
    let mut t = format!("{x:.decimals$}");
    // "1.0" is "1".
    if t.contains('.') {
        t = t.trim_end_matches('0').trim_end_matches('.').to_owned();
    }
    // No "-0".
    if t.trim_start_matches('-').chars().all(|c| c == '0' || c == '.') {
        t.trim_start_matches('-').to_owned()
    } else {
        t
    }
}

/// The ini text of a value (`1`/`0`, a number with the step's decimals, a mode name).
pub fn ini_value(kind: Kind, v: Value) -> String {
    match v {
        Value::Bool(b) => if b { "1" } else { "0" }.to_owned(),
        Value::Num(x) => number(x, decimals(kind)),
        Value::Mode(m) => mode_name(m).to_owned(),
        Value::Preset(p) => p.key().to_owned(),
    }
}

/// One step of a value: `dir` > 0 right, < 0 left. A toggle flips, a number goes to the next multiple of its step
/// (from the bottom of its range) that way and is clamped to its range, a mode cycles.
pub fn step_value(kind: Kind, v: Value, dir: i32) -> Value {
    match (kind, v) {
        (_, Value::Bool(b)) => Value::Bool(!b),
        (Kind::Number { range: (lo, hi), step, .. }, Value::Num(x)) if step > 0.0 => {
            let k = (x - lo) / step;
            let k = if dir > 0 { (k + 1e-3).floor() + 1.0 } else { (k - 1e-3).ceil() - 1.0 };
            let n = (lo + k * step).clamp(lo, hi);
            Value::Num((n * 10_000.0).round() / 10_000.0)
        }
        (_, Value::Mode(m)) => {
            let i = MODES.iter().position(|&x| x == m).unwrap_or(0);
            let n = MODES.len();
            let j = if dir > 0 { (i + 1) % n } else { (i + n - 1) % n };
            Value::Mode(MODES.get(j).copied().unwrap_or(m))
        }
        (_, Value::Preset(p)) => {
            let all = preset::ALL;
            let i = all.iter().position(|&x| x == p).unwrap_or(0);
            let n = all.len();
            let j = if dir > 0 { (i + 1) % n } else { (i + n - 1) % n };
            Value::Preset(all.get(j).copied().unwrap_or(p))
        }
        (_, v) => v,
    }
}

/// A or Enter: a toggle flips, a mode cycles; a number does not change.
pub fn accept_value(kind: Kind, v: Value) -> Option<Value> {
    match v {
        Value::Bool(_) | Value::Mode(_) | Value::Preset(_) => Some(step_value(kind, v, 1)),
        Value::Num(_) => None,
    }
}

/// How a value is shown.
pub fn display(kind: Kind, v: Value, lang: Lang) -> String {
    match v {
        Value::Bool(b) => tr(lang, if b { ("Activé", "On") } else { ("Désactivé", "Off") }).to_owned(),
        Value::Num(x) => {
            let mut t = number(x, decimals(kind));
            if lang == Lang::Fr {
                t = t.replace('.', ",");
            }
            match (kind, lang) {
                (Kind::Number { unit: Unit::Pct, .. }, Lang::Fr) => format!("{t} %"),
                (Kind::Number { unit: Unit::Pct, .. }, Lang::En) => format!("{t}%"),
                (Kind::Number { unit: Unit::Deg, .. }, _) => format!("{t}°"),
                _ => t,
            }
        }
        Value::Mode(m) => tr(
            lang,
            match m {
                GearMode::Automatic => ("Automatique", "Automatic"),
                GearMode::Sequential => ("Séquentielle", "Sequential"),
                GearMode::HPattern => ("Grille en H", "H-pattern"),
            },
        )
        .to_owned(),
        Value::Preset(p) => tr(lang, p.label()).to_owned(),
    }
}

/// How a value is coloured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    On,
    Off,
    Plain,
}

/// One row as drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub group: Group,
    pub label: &'static str,
    pub value: String,
    pub hint: &'static str,
    pub tone: Tone,
}

/// The row after the items, which opens the page where the controls are assigned.
fn bind_row(lang: Lang) -> Row {
    Row {
        group: Group::Controls,
        label: tr(lang, ("Assigner les commandes", "Assign controls")),
        value: "›".to_owned(),
        hint: tr(lang, ("Volant, pédales, levier, frein à main, palettes", "Wheel, pedals, shifter, handbrake, paddles")),
        tone: Tone::Plain,
    }
}

/// The rows for `s` (the menu's own copy of the settings). `direct_installed`: the direct steering hook was
/// installed at start (else turning `steer_direct` on needs a restart, and its hint says so).
pub fn rows(s: &Settings, lang: Lang, direct_installed: bool) -> Vec<Row> {
    ITEMS
        .iter()
        .map(|it| {
            let v = value(s, it.key).unwrap_or(Value::Bool(false));
            let hint = if it.key == "steer_direct" && s.steer_direct && !direct_installed { RESTART_HINT } else { it.hint };
            Row {
                group: it.group,
                label: tr(lang, it.label),
                value: display(it.kind, v, lang),
                hint: tr(lang, hint),
                tone: match v {
                    Value::Bool(true) => Tone::On,
                    Value::Bool(false) => Tone::Off,
                    _ => Tone::Plain,
                },
            }
        })
        .chain([bind_row(lang)])
        .collect()
}

/// The rows (start..end) drawn when they do not all fit in `budget` pixels: as many as fit around `selected`, each
/// group among them costing `group_h` for its title and each row `row_h`.
pub fn visible_rows(groups: &[Group], selected: usize, budget: i32, group_h: i32, row_h: i32) -> (usize, usize) {
    let cost = |a: usize, b: usize| {
        let part = groups.get(a..b).unwrap_or_default();
        let titles = usize::from(!part.is_empty()) + part.windows(2).filter(|p| p.first() != p.last()).count();
        titles as i32 * group_h + part.len() as i32 * row_h
    };
    let n = groups.len();
    if n == 0 || cost(0, n) <= budget {
        return (0, n);
    }
    let mut a = selected.min(n - 1);
    let mut b = a + 1;
    loop {
        let before = (a, b);
        if b < n && cost(a, b + 1) <= budget {
            b += 1;
        }
        if a > 0 && cost(a - 1, b) <= budget {
            a -= 1;
        }
        if (a, b) == before {
            return (a, b);
        }
    }
}

/// The footer of the page where the controls are assigned.
pub fn bind_footer(lang: Lang, waiting: bool, menu_key: u8) -> String {
    let key = key_name(menu_key, lang);
    match (lang, waiting) {
        (Lang::Fr, false) => "A : assigner · ← : effacer · B : retour".to_owned(),
        (Lang::En, false) => "A: assign · ←: clear · B: back".to_owned(),
        (Lang::Fr, true) => format!("{key} ou B sur une manette : annuler"),
        (Lang::En, true) => format!("{key} or B on a pad: cancel"),
    }
}

/// The name printed on a keyboard key (`menu_key`'s virtual-key code; the names `parse_key` accepts), in `lang`.
pub fn key_name(vk: u8, lang: Lang) -> String {
    let fr = lang == Lang::Fr;
    match vk {
        0x2D => if fr { "Inser" } else { "Insert" }.to_owned(),
        0x24 => if fr { "Origine" } else { "Home" }.to_owned(),
        0x23 => if fr { "Fin" } else { "End" }.to_owned(),
        0x2E => if fr { "Suppr" } else { "Delete" }.to_owned(),
        0x13 => "Pause".to_owned(),
        0x70..=0x7B => format!("F{}", vk - 0x6F),
        _ => format!("{vk:#04x}"),
    }
}

/// The menu's footer line; `menu_key` closes it.
pub fn footer(lang: Lang, menu_key: u8) -> String {
    let key = key_name(menu_key, lang);
    match lang {
        Lang::Fr => format!("↑↓ choisir · ←→ changer · {key} : fermer"),
        Lang::En => format!("↑↓ select · ←→ change · {key}: close"),
    }
}

/// The menu's title.
pub fn title(lang: Lang) -> &'static str {
    tr(lang, ("Volant GTA VI", "GTA VI Wheel"))
}

/// Hold-to-repeat: fires on the press, then after [`REPEAT_DELAY_MS`] held, then every [`REPEAT_EVERY_MS`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Repeat {
    /// When it fires next while held (`u64::MAX`: held since before the menu opened, waits for a release).
    next: Option<u64>,
}

impl Repeat {
    pub fn update(&mut self, down: bool, now_ms: u64) -> bool {
        if !down {
            self.next = None;
            return false;
        }
        match self.next {
            None => {
                self.next = Some(now_ms.saturating_add(REPEAT_DELAY_MS));
                true
            }
            Some(t) if now_ms >= t => {
                // After a stall, the next one a full period on, not a burst to catch up.
                let n = t.saturating_add(REPEAT_EVERY_MS);
                self.next = Some(if n <= now_ms { now_ms.saturating_add(REPEAT_EVERY_MS) } else { n });
                true
            }
            Some(_) => false,
        }
    }

    /// While the menu is closed: a held input never fires (not even once the menu opens) until released.
    pub fn suppress(&mut self, down: bool) {
        self.next = down.then_some(u64::MAX);
    }
}

/// A rising edge.
#[derive(Clone, Copy, Debug, Default)]
pub struct Edge {
    prev: bool,
}

impl Edge {
    pub fn update(&mut self, down: bool) -> bool {
        let rose = down && !self.prev;
        self.prev = down;
        rose
    }
}

/// Fires once when held for [`PAD_COMBO_MS`]; again only after a release.
#[derive(Clone, Copy, Debug, Default)]
pub struct Hold {
    since: Option<u64>,
    fired: bool,
}

impl Hold {
    pub fn update(&mut self, down: bool, now_ms: u64) -> bool {
        if !down {
            *self = Hold::default();
            return false;
        }
        let since = *self.since.get_or_insert(now_ms);
        if !self.fired && now_ms.saturating_sub(since) >= PAD_COMBO_MS {
            self.fired = true;
            return true;
        }
        false
    }
}

/// What the player holds this tick, from every input source together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Nav {
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    /// A, Enter.
    pub accept: bool,
    /// B (pad or wheel). Not Escape: the game gets it too (its pause menu).
    pub back: bool,
    /// `menu_key`.
    pub key: bool,
    /// Every `menu_combo` wheel button.
    pub combo: bool,
    /// View + Menu on a pad.
    pub pad_combo: bool,
}

impl Nav {
    pub fn or(self, o: Nav) -> Nav {
        Nav {
            up: self.up || o.up,
            down: self.down || o.down,
            left: self.left || o.left,
            right: self.right || o.right,
            accept: self.accept || o.accept,
            back: self.back || o.back,
            key: self.key || o.key,
            combo: self.combo || o.combo,
            pad_combo: self.pad_combo || o.pad_combo,
        }
    }
}

/// A pad's buttons (XInput bits): the D-pad, A, B, and View + Menu together.
pub fn pad_nav(buttons: u16) -> Nav {
    let on = |b: u16| buttons & b != 0;
    Nav {
        up: on(XI_UP),
        down: on(XI_DOWN),
        left: on(XI_LEFT),
        right: on(XI_RIGHT),
        accept: on(XI_A),
        back: on(XI_B),
        pad_combo: on(XI_VIEW) && on(XI_MENU),
        ..Nav::default()
    }
}

/// Mask of wheel button `n` (1-based); 0 when unassigned or out of range.
fn bit(n: u8) -> u128 {
    n.checked_sub(1).and_then(|b| 1u128.checked_shl(u32::from(b))).unwrap_or(0)
}

/// Every button of `combo` is down (as `mode_combo`: an empty or all-zero combo never is).
pub fn combo_down(buttons: u128, combo: &[u8]) -> bool {
    let masks: Vec<u128> = combo.iter().map(|&n| bit(n)).filter(|&m| m != 0).collect();
    !masks.is_empty() && masks.iter().all(|&m| buttons & m != 0)
}

/// The wheel (raw buttons and hat): the hat is the D-pad, a button mapped to a pad button (`buttons`, e.g. `1=A`)
/// acts as that pad button, and `menu_combo` opens and closes.
pub fn wheel_nav(buttons: u128, pov: Option<u16>, s: &Settings) -> Nav {
    let mapped = s.buttons.iter().filter(|&&(n, _)| buttons & bit(n) != 0).fold(0u16, |m, &(_, b)| m | b);
    Nav { combo: combo_down(buttons, &s.menu_combo), ..pad_nav(mapped | dpad(pov)) }
}

/// What is hidden from the game this tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mask {
    /// Pad buttons (XInput bits), on every pad the mod forwards and on its own virtual pad.
    pub pad: u16,
    /// Wheel buttons.
    pub wheel: u128,
    /// The wheel's hat.
    pub hat: bool,
}

impl Mask {
    pub fn input(&self, i: &mut WheelInput) {
        i.buttons &= !self.wheel;
        if self.hat {
            i.pov = None;
        }
    }

    pub fn pad_buttons(&self, buttons: u16) -> u16 {
        buttons & !self.pad
    }
}

/// The masking decision. Open: the pads' D-pad, A, B, View and Menu, the wheel's hat, its buttons mapped to those
/// and its `menu_combo` buttons are hidden; the steering, the pedals and the gearbox's buttons (shifter, paddles,
/// `mode_combo`) still pass, so the car keeps its driver. Closed: nothing, except View and Menu while both are held on a
/// pad (`pad_combo_held`: the opening combo under way, so the game does not take it as its own Menu press).
pub fn input_mask(open: bool, pad_combo_held: bool, s: &Settings) -> Mask {
    if !open {
        return Mask { pad: if pad_combo_held { XI_VIEW | XI_MENU } else { 0 }, ..Mask::default() };
    }
    let on_wheel: &[u8] = if s.shifter_device.trim().is_empty() { &s.shifter } else { &[] };
    let driving = on_wheel
        .iter()
        .chain([&s.paddle_up, &s.paddle_down])
        .chain(&s.mode_combo)
        .fold(0u128, |m, &n| m | bit(n));
    let nav = s.buttons.iter().filter(|&&(_, b)| b & NAV_BUTTONS != 0).fold(0u128, |m, &(n, _)| m | bit(n));
    let combo = s.menu_combo.iter().fold(0u128, |m, &n| m | bit(n));
    Mask { pad: NAV_BUTTONS, wheel: (nav | combo) & !driving, hat: true }
}

/// What is held down this tick, raw (before any masking): the real pads' buttons (XInput bits, every pad together),
/// the wheel's buttons and whether its hat is pushed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub pad: u16,
    pub wheel: u128,
    pub hat: bool,
}

/// The mask with release latching: an input hidden while held stays hidden until it is released, even once the menu
/// has closed (B or the menu key still held at the close, a D-pad held through it, View + Menu released one at a
/// time), so the game never sees a press it did not get the start of.
#[derive(Clone, Copy, Debug, Default)]
pub struct Masker {
    latched: Mask,
}

impl Masker {
    pub fn update(&mut self, open: bool, held: Held, s: &Settings) -> Mask {
        self.update_with(open, held, s, 0)
    }

    /// [`Masker::update`] with `extra` pad buttons hidden this tick too, latched like the rest (the research
    /// build's step marker, [`mark_mask`]).
    pub fn update_with(&mut self, open: bool, held: Held, s: &Settings, extra: u16) -> Mask {
        let mut base = input_mask(open, held.pad & (XI_VIEW | XI_MENU) == XI_VIEW | XI_MENU, s);
        base.pad |= extra;
        let l = &mut self.latched;
        // Released: no longer latched. Hidden and held: latched.
        l.pad = (l.pad | base.pad) & held.pad;
        l.wheel = (l.wheel | base.wheel) & held.wheel;
        l.hat = (l.hat || base.hat) && held.hat;
        Mask { pad: base.pad | l.pad, wheel: base.wheel | l.wheel, hat: base.hat || l.hat }
    }

    /// Nothing hidden any more (the menu turned off).
    pub fn clear(&mut self) {
        self.latched = Mask::default();
    }
}

/// The research build's step marker on a pad: View + D-pad Up held [`PAD_COMBO_MS`].
pub const XI_MARK: u16 = XI_VIEW | XI_UP;

/// The pad buttons hidden for the step marker: View and Up while both are held and markers are on (`research = 1`,
/// the menu closed), so the game does not take them as its own. Given to [`Masker::update_with`], each then stays
/// hidden until its own release.
pub fn mark_mask(enabled: bool, pad: u16) -> u16 {
    if enabled && pad & XI_MARK == XI_MARK {
        XI_MARK
    } else {
        0
    }
}

/// When to write a step marker (`research = 1`): `mark_key` pressed, or View + Up held [`PAD_COMBO_MS`] on a pad.
/// Once per press or hold; a press or hold begun while markers are off never fires.
#[derive(Clone, Copy, Debug, Default)]
pub struct MarkTrigger {
    key: Edge,
    pad: Hold,
}

impl MarkTrigger {
    /// One tick: `key` whether `mark_key` is down, `pad` the real pads' buttons (XInput bits). Whether to mark.
    pub fn update(&mut self, enabled: bool, key: bool, pad: u16, now_ms: u64) -> bool {
        // Both followed while off too, so a press or hold begun then is used up, never fired later.
        let key = self.key.update(key);
        let pad = self.pad.update(pad & XI_MARK == XI_MARK, now_ms);
        enabled && (key || pad)
    }
}

/// What the menu did this tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Opened,
    Closed,
    /// The item at this index changed (in the settings given to [`Menu::update`]).
    Changed(usize),
    /// An assignment was asked for: the caller watches the devices and calls [`Menu::bound`] when it has one.
    Bind(Target),
    /// The assignment under way was given up.
    BindCancelled,
    /// A control's assignment is to be cleared.
    Clear(Target),
}

/// The menu: open or not, the selected item, and the input trackers.
#[derive(Clone, Debug, Default)]
pub struct Menu {
    open: bool,
    selected: usize,
    /// On the page where the controls are assigned, with its own selection; and the assignment under way.
    binding: bool,
    bind_selected: usize,
    waiting: Option<Target>,
    up: Repeat,
    down: Repeat,
    left: Repeat,
    right: Repeat,
    accept: Edge,
    back: Edge,
    key: Edge,
    combo: Edge,
    pad: Hold,
}

impl Menu {
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The selected row of the page shown.
    pub fn selected(&self) -> usize {
        if self.binding {
            self.bind_selected
        } else {
            self.selected
        }
    }

    /// The page where the controls are assigned is shown.
    pub fn binding(&self) -> bool {
        self.open && self.binding
    }

    /// The control an assignment is under way for.
    pub fn waiting(&self) -> Option<Target> {
        self.waiting.filter(|_| self.open)
    }

    /// The assignment under way is over (made, timed out or refused).
    pub fn bound(&mut self) {
        self.waiting = None;
    }

    /// Closes it (the overlay failed); whether it was open.
    pub fn close(&mut self) -> bool {
        (self.binding, self.waiting) = (false, None);
        std::mem::replace(&mut self.open, false)
    }

    /// One tick: `nav` held now, at `now_ms`. A change is made to `s` (the menu's copy of the settings) through the
    /// ini parser, so it is exactly what the ini will read.
    pub fn update(&mut self, nav: &Nav, now_ms: u64, s: &mut Settings) -> Vec<Event> {
        let key = self.key.update(nav.key);
        let combo = self.combo.update(nav.combo);
        let pad = self.pad.update(nav.pad_combo, now_ms);
        let accept = self.accept.update(nav.accept);
        let back = self.back.update(nav.back);
        if !self.open {
            for (r, d) in [(&mut self.up, nav.up), (&mut self.down, nav.down), (&mut self.left, nav.left), (&mut self.right, nav.right)] {
                r.suppress(d);
            }
            if key || combo || pad {
                self.open = true;
                return vec![Event::Opened];
            }
            return Vec::new();
        }
        let up = self.up.update(nav.up, now_ms);
        let down = self.down.update(nav.down, now_ms);
        let left = self.left.update(nav.left, now_ms);
        let right = self.right.update(nav.right, now_ms);
        if self.waiting.is_some() {
            // Waiting for a control: the menu key or B gives up, nothing else does anything.
            if key || back {
                self.waiting = None;
                return vec![Event::BindCancelled];
            }
            return Vec::new();
        }
        if self.binding && back {
            self.binding = false;
            return Vec::new();
        }
        if key || combo || pad || back {
            (self.open, self.binding) = (false, false);
            return vec![Event::Closed];
        }
        let (n, sel) = if self.binding {
            (TARGETS.len(), &mut self.bind_selected)
        } else {
            (ITEMS.len() + 1, &mut self.selected)
        };
        if up && !down {
            *sel = (*sel + n - 1) % n;
        } else if down && !up {
            *sel = (*sel + 1) % n;
        }
        if self.binding {
            let Some(&t) = TARGETS.get(self.bind_selected) else { return Vec::new() };
            if accept {
                self.waiting = Some(t);
                return vec![Event::Bind(t)];
            }
            if left && !right {
                return vec![Event::Clear(t)];
            }
            return Vec::new();
        }
        if self.selected == ITEMS.len() {
            if accept || (right && !left) {
                (self.binding, self.bind_selected) = (true, 0);
            }
            return Vec::new();
        }
        let Some(it) = ITEMS.get(self.selected) else { return Vec::new() };
        let Some(v) = value(s, it.key) else { return Vec::new() };
        let new = if accept {
            accept_value(it.kind, v)
        } else if right && !left {
            Some(step_value(it.kind, v, 1))
        } else if left && !right {
            Some(step_value(it.kind, v, -1))
        } else {
            None
        };
        match new {
            Some(nv) if nv != v && s.set(it.key, &ini_value(it.kind, nv)).is_ok() => vec![Event::Changed(self.selected)],
            _ => Vec::new(),
        }
    }
}

/// The changed keys waiting to be written, written [`WRITE_DELAY_MS`] after the last change.
#[derive(Clone, Debug, Default)]
pub struct Pending {
    keys: Vec<&'static str>,
    due_ms: Option<u64>,
}

impl Pending {
    pub fn touch(&mut self, key: &'static str, now_ms: u64) {
        if !self.keys.contains(&key) {
            self.keys.push(key);
        }
        self.due_ms = Some(now_ms.saturating_add(WRITE_DELAY_MS));
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// The keys to write now, if their delay has passed.
    pub fn take_due(&mut self, now_ms: u64) -> Option<Vec<&'static str>> {
        match self.due_ms {
            Some(t) if now_ms >= t => {
                self.due_ms = None;
                Some(std::mem::take(&mut self.keys))
            }
            _ => None,
        }
    }
}

/// The ini edits for `keys`, with their values in `s`.
pub fn edits(s: &Settings, keys: &[&'static str]) -> Vec<(&'static str, String)> {
    keys.iter()
        .filter_map(|&k| {
            let it = item(k)?;
            Some((k, ini_value(it.kind, value(s, k)?)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idx(key: &str) -> usize {
        ITEMS.iter().position(|i| i.key == key).unwrap()
    }

    fn num(v: Value) -> f32 {
        match v {
            Value::Num(x) => x,
            other => panic!("not a number: {other:?}"),
        }
    }

    #[test]
    fn items_are_in_the_briefs_order_and_groups() {
        let keys: Vec<&str> = ITEMS.iter().map(|i| i.key).collect();
        assert_eq!(
            keys,
            [
                "ffb",
                "spring",
                "damper",
                "rumble",
                "weight_by_mass",
                "feel_preset",
                "ffb_fade_in",
                "ffb_guard",
                "ffb_invert",
                "min_force",
                "soft_clip",
                "abs_feel",
                "shift_feel",
                "engine_feel",
                "stall_feel",
                "air_feel",
                "impacts",
                "impact_strength",
                "passenger_impacts",
                "tyre_feel",
                "surface_feel",
                "damage_feel",
                "road_feel",
                "weather_feel",
                "boat_feel",
                "steer_direct",
                "steer_ratio",
                "wheel_range_deg",
                "pad_takeover",
                "autodrive",
                "autodrive_follow",
                "autodrive_follow_strength",
                "cruise_control",
                "speed_limiter",
                "launch_control",
                "auto_blip",
                "ignition_cut",
                "drift_assist",
                "hud",
                "hud_mph",
                "default_mode",
                "shift_leds",
                "stall",
                "clutch_bite",
                "clutch_bite_point",
                "gear_grind",
                "require_clutch"
            ]
        );
        let groups: Vec<Group> = ITEMS.iter().map(|i| i.group).collect();
        let mut seen: Vec<Group> = groups.clone();
        seen.dedup();
        assert_eq!(
            seen,
            [Group::Ffb, Group::Impacts, Group::Tyres, Group::Steering, Group::Autodrive, Group::Assists, Group::Hud, Group::Gearbox],
            "contiguous groups"
        );
        assert_eq!(Group::Ffb.title(Lang::Fr), "Retour de force");
        assert_eq!(Group::Gearbox.title(Lang::En), "Gearbox");
    }

    #[test]
    fn every_item_reads_and_writes_through_the_ini_parser() {
        let d = Settings::default();
        for it in &ITEMS {
            let v = value(&d, it.key).unwrap_or_else(|| panic!("{} has no value", it.key));
            // The default round-trips through its ini text.
            let mut s = d.clone();
            s.set(it.key, &ini_value(it.kind, v)).unwrap_or_else(|e| panic!("{}: {e}", it.key));
            assert_eq!(s, d, "{}", it.key);
            // A step changes the setting to what the ini would read.
            let nv = step_value(it.kind, v, 1);
            let mut s = d.clone();
            s.set(it.key, &ini_value(it.kind, nv)).unwrap_or_else(|e| panic!("{}: {e}", it.key));
            assert_eq!(value(&s, it.key), Some(nv), "{}", it.key);
            assert!(!it.label.0.is_empty() && !it.label.1.is_empty() && !it.hint.0.is_empty() && !it.hint.1.is_empty());
            assert_eq!(item(it.key).map(|i| i.key), Some(it.key));
        }
        assert!(value(&d, "device").is_none());
    }

    #[test]
    fn numbers_step_on_their_grid_and_clamp_to_the_settings_range() {
        let k = |key| ITEMS[idx(key)].kind;
        let up = |key, x| num(step_value(k(key), Value::Num(x), 1));
        let down = |key, x| num(step_value(k(key), Value::Num(x), -1));
        assert_eq!((up("spring", 30.0), down("spring", 30.0)), (35.0, 25.0));
        assert_eq!((up("spring", 100.0), down("spring", 0.0)), (100.0, 0.0), "clamped to 0..100");
        assert_eq!((up("spring", 33.0), down("spring", 33.0)), (35.0, 30.0), "off-grid: to the next multiple");
        assert_eq!((up("impact_strength", 0.7), down("impact_strength", 0.7)), (0.8, 0.6));
        assert_eq!((up("impact_strength", 1.0), down("impact_strength", -1.0)), (1.0, -1.0));
        assert_eq!(down("impact_strength", 0.1), 0.0);
        assert_eq!(down("impact_strength", 0.0), -0.1);
        assert_eq!((up("impact_strength", 0.73), down("impact_strength", 0.73)), (0.8, 0.7));
        assert_eq!((up("steer_ratio", 15.0), down("steer_ratio", 0.0)), (16.0, 0.0));
        assert_eq!(up("steer_ratio", settings::STEER_RATIO.1), settings::STEER_RATIO.1, "the settings' own range");
        assert_eq!((up("wheel_range_deg", 900.0), down("wheel_range_deg", 900.0)), (990.0, 810.0));
        assert_eq!((up("wheel_range_deg", 2520.0), down("wheel_range_deg", 90.0)), (2520.0, 90.0));
        assert_eq!((up("wheel_range_deg", 1000.0), down("wheel_range_deg", 1000.0)), (1080.0, 990.0));
        assert_eq!((up("autodrive_follow_strength", 0.3), down("autodrive_follow_strength", 0.0)), (0.4, 0.0));
        assert_eq!(up("autodrive_follow_strength", 1.0), 1.0);
        // Ten steps of 0.1 from -1 land on 0 exactly (no float drift in the ini).
        let mut x = Value::Num(-1.0);
        for _ in 0..10 {
            x = step_value(k("impact_strength"), x, 1);
        }
        assert_eq!(ini_value(k("impact_strength"), x), "0");
    }

    #[test]
    fn toggles_flip_and_modes_cycle_both_ways() {
        let t = Kind::Toggle;
        assert_eq!(step_value(t, Value::Bool(true), 1), Value::Bool(false));
        assert_eq!(step_value(t, Value::Bool(false), -1), Value::Bool(true));
        assert_eq!(accept_value(t, Value::Bool(false)), Some(Value::Bool(true)));
        let m = Kind::Mode;
        let next = |g, d| step_value(m, Value::Mode(g), d);
        assert_eq!(next(GearMode::Automatic, 1), Value::Mode(GearMode::Sequential));
        assert_eq!(next(GearMode::Sequential, 1), Value::Mode(GearMode::HPattern));
        assert_eq!(next(GearMode::HPattern, 1), Value::Mode(GearMode::Automatic));
        assert_eq!(next(GearMode::Automatic, -1), Value::Mode(GearMode::HPattern));
        assert_eq!(next(GearMode::HPattern, -1), Value::Mode(GearMode::Sequential));
        assert_eq!(accept_value(m, Value::Mode(GearMode::HPattern)), Some(Value::Mode(GearMode::Automatic)));
        assert_eq!(accept_value(ITEMS[idx("spring")].kind, Value::Num(30.0)), None, "A leaves a number alone");
    }

    #[test]
    fn values_print_for_the_ini_and_the_screen() {
        let k = |key| ITEMS[idx(key)].kind;
        assert_eq!(ini_value(Kind::Toggle, Value::Bool(true)), "1");
        assert_eq!(ini_value(Kind::Toggle, Value::Bool(false)), "0");
        assert_eq!(ini_value(k("spring"), Value::Num(35.0)), "35");
        assert_eq!(ini_value(k("impact_strength"), Value::Num(-0.4)), "-0.4");
        assert_eq!(ini_value(k("impact_strength"), Value::Num(-0.0)), "0");
        assert_eq!(ini_value(k("default_mode"), Value::Mode(GearMode::HPattern)), "hpattern");
        assert_eq!(display(k("spring"), Value::Num(35.0), Lang::Fr), "35 %");
        assert_eq!(display(k("spring"), Value::Num(35.0), Lang::En), "35%");
        assert_eq!(display(k("impact_strength"), Value::Num(0.7), Lang::Fr), "0,7");
        assert_eq!(display(k("impact_strength"), Value::Num(-0.7), Lang::En), "-0.7");
        assert_eq!(display(k("wheel_range_deg"), Value::Num(900.0), Lang::En), "900°");
        assert_eq!(display(Kind::Toggle, Value::Bool(true), Lang::Fr), "Activé");
        assert_eq!(display(Kind::Toggle, Value::Bool(false), Lang::En), "Off");
        assert_eq!(display(Kind::Mode, Value::Mode(GearMode::HPattern), Lang::Fr), "Grille en H");
    }

    #[test]
    fn the_auto_drive_section_says_what_it_detects_and_follows() {
        assert_eq!(Group::Autodrive.title(Lang::Fr), "Conduite auto du jeu");
        assert_eq!(Group::Autodrive.title(Lang::En), "Game's auto-drive");
        let it = |key: &str| ITEMS[idx(key)];
        assert_eq!(it("autodrive").label, ("Détecter la conduite auto", "Detect auto-drive"));
        assert_eq!(
            it("autodrive").hint,
            (
                "Quand le jeu conduit (caméra ciné puis maintien Carré/X), le mod lui laisse la direction",
                "When the game drives (cinematic camera, then hold Square/X), the mod leaves it the steering"
            )
        );
        assert_eq!(it("autodrive_follow").label, ("Volant suit la conduite auto", "Wheel follows auto-drive"));
        assert_eq!(
            it("autodrive_follow").hint,
            ("Le volant tourne tout seul pendant la conduite auto", "The wheel turns by itself during auto-drive")
        );
        assert_eq!(it("autodrive_follow_strength").label, ("Force du suivi", "Follow strength"));
        let r = rows(&Settings::default(), Lang::Fr, true);
        assert_eq!(r[idx("autodrive")].label, "Détecter la conduite auto");
    }

    #[test]
    fn the_tyres_and_road_section_has_the_four_feel_settings() {
        assert_eq!(Group::Tyres.title(Lang::Fr), "Pneus et route");
        assert_eq!(Group::Tyres.title(Lang::En), "Tyres & road");
        let keys: Vec<&str> = ITEMS.iter().filter(|i| i.group == Group::Tyres).map(|i| i.key).collect();
        assert_eq!(keys, ["tyre_feel", "surface_feel", "damage_feel", "road_feel", "weather_feel", "boat_feel"]);
        // road_feel: 0..2 by 0.1, shown as a plain number (1 = 100%), in French with a comma.
        let it = ITEMS[idx("road_feel")];
        assert_eq!(it.label, ("Ressenti de la route", "Road feel"));
        assert_eq!(rows(&Settings::default(), Lang::En, true)[idx("road_feel")].value, "1");
        assert_eq!(display(it.kind, Value::Num(1.5), Lang::Fr), "1,5");
        assert_eq!(step_value(it.kind, Value::Num(1.0), 1), Value::Num(1.1));
        assert_eq!(step_value(it.kind, Value::Num(2.0), 1), Value::Num(2.0), "at most 2");
        assert_eq!(step_value(it.kind, Value::Num(0.1), -1), Value::Num(0.0));
        assert_eq!(step_value(it.kind, Value::Num(0.0), -1), Value::Num(0.0), "at least 0");
        let mut t = Settings::default();
        t.set("road_feel", &ini_value(it.kind, Value::Num(0.0))).unwrap();
        assert_eq!(t.road_feel, 0.0);
        let s = Settings::default();
        let r = rows(&s, Lang::En, true);
        assert_eq!(r[idx("tyre_feel")].value, "60%");
        assert_eq!(r[idx("surface_feel")].value, "50%");
        assert_eq!(r[idx("damage_feel")].value, "60%");
        // Stepped by 5 within 0..100, as the other percentages.
        let k = ITEMS[idx("damage_feel")].kind;
        assert_eq!(step_value(k, Value::Num(60.0), 1), Value::Num(65.0));
        assert_eq!(step_value(k, Value::Num(0.0), -1), Value::Num(0.0));
        let mut t = s.clone();
        t.set("surface_feel", &ini_value(k, Value::Num(0.0))).unwrap();
        assert_eq!(t.surface_feel, 0);
    }

    #[test]
    fn rows_show_labels_values_tones_and_the_restart_hint() {
        let s = Settings::default();
        let r = rows(&s, Lang::En, true);
        assert_eq!(r.len(), ITEMS.len() + 1);
        assert_eq!(r[ITEMS.len()].label, "Assign controls");
        assert_eq!((r[0].label, r[0].value.as_str(), r[0].tone), ("Force feedback", "On", Tone::On));
        assert_eq!((r[1].value.as_str(), r[1].tone), ("30%", Tone::Plain));
        let d = idx("steer_direct");
        assert_eq!(r[d].hint, ITEMS[d].hint.1);
        // On, but the hook was not installed at start: restart.
        assert_eq!(rows(&s, Lang::Fr, false)[d].hint, "redémarrage du jeu nécessaire");
        assert_eq!(rows(&s, Lang::En, false)[d].hint, "restart the game to apply");
        // Off: no restart needed to stay off.
        let off = Settings { steer_direct: false, ..Settings::default() };
        let r = rows(&off, Lang::En, false);
        assert_eq!((r[d].hint, r[d].tone), (ITEMS[d].hint.1, Tone::Off));
        assert_eq!(title(Lang::Fr), "Volant GTA VI");
        assert_eq!(title(Lang::En), "GTA VI Wheel");
        assert_eq!(footer(Lang::Fr, settings::VK_HOME), "↑↓ choisir · ←→ changer · Origine : fermer");
        assert_eq!(footer(Lang::En, settings::VK_HOME), "↑↓ select · ←→ change · Home: close");
        assert_eq!(footer(Lang::En, Settings::default().menu_key), "↑↓ select · ←→ change · Home: close");
        assert_eq!(footer(Lang::Fr, 0x7B), "↑↓ choisir · ←→ changer · F12 : fermer");
        for (name, fr, en) in [("Insert", "Inser", "Insert"), ("End", "Fin", "End"), ("Delete", "Suppr", "Delete"), ("Pause", "Pause", "Pause"), ("F1", "F1", "F1")] {
            let vk = settings::parse_key(name).unwrap();
            assert_eq!((key_name(vk, Lang::Fr), key_name(vk, Lang::En)), (fr.to_owned(), en.to_owned()), "{name}");
        }
    }

    #[test]
    fn a_long_menu_shows_the_rows_around_the_selection() {
        let groups: Vec<Group> = ITEMS.iter().map(|i| i.group).collect();
        let n = groups.len();
        assert_eq!(visible_rows(&groups, 5, 100_000, 30, 34), (0, n), "all fit");
        for sel in 0..n {
            let (a, b) = visible_rows(&groups, sel, 600, 30, 34);
            assert!(a <= sel && sel < b && b <= n, "{sel}: {a}..{b}");
            assert!((b - a) * 34 <= 600 && b - a >= 8, "{sel}: {a}..{b}");
        }
        assert_eq!(visible_rows(&groups, 0, 600, 30, 34).0, 0);
        assert_eq!(visible_rows(&groups, n - 1, 600, 30, 34).1, n);
        assert_eq!(visible_rows(&groups, 3, 10, 30, 34), (3, 4), "no room at all: the selected row");
    }

    #[test]
    fn language_auto_follows_windows() {
        assert_eq!(resolve_language(Language::Auto, 0x040c), Lang::Fr, "fr-FR");
        assert_eq!(resolve_language(Language::Auto, 0x0c0c), Lang::Fr, "fr-CA");
        assert_eq!(resolve_language(Language::Auto, 0x080c), Lang::Fr, "fr-BE");
        assert_eq!(resolve_language(Language::Auto, 0x0409), Lang::En);
        assert_eq!(resolve_language(Language::Auto, 0x0407), Lang::En, "de: English");
        assert_eq!(resolve_language(Language::En, 0x040c), Lang::En);
        assert_eq!(resolve_language(Language::Fr, 0x0409), Lang::Fr);
    }

    #[test]
    fn hold_to_repeat_fires_at_press_then_400_then_every_150() {
        let mut r = Repeat::default();
        let fired: Vec<u64> = (0..=1000).step_by(4).filter(|&t| r.update(true, t)).collect();
        assert_eq!(fired, [0, 400, 552, 700, 852, 1000]);
        assert!(!r.update(false, 1004));
        assert!(r.update(true, 1008), "a new press fires at once");
        assert!(!r.update(true, 1012));
        // A stall: one fire, then a full period on.
        let mut r = Repeat::default();
        r.update(true, 0);
        assert!(r.update(true, 2000));
        assert!(!r.update(true, 2100));
        assert!(r.update(true, 2150));
        // Held while the menu was closed: never fires until released.
        let mut r = Repeat::default();
        r.suppress(true);
        assert!(!r.update(true, 0) && !r.update(true, 5000));
        assert!(!r.update(false, 5004));
        assert!(r.update(true, 5008));
    }

    #[test]
    fn pad_combo_fires_once_after_half_a_second() {
        let mut h = Hold::default();
        assert!(!h.update(true, 1000));
        assert!(!h.update(true, 1496));
        assert!(h.update(true, 1500));
        assert!(!h.update(true, 3000), "once per hold");
        assert!(!h.update(false, 3004));
        assert!(!h.update(true, 3008));
        assert!(h.update(true, 3508));
    }

    #[test]
    fn key_combo_parsing_and_detection() {
        let (s, w) = Settings::parse("menu_combo = 5,6\nbuttons = 1=A,2=B,3=X,4=UP");
        assert!(w.is_empty(), "{w:?}");
        assert!(combo_down(bit(5) | bit(6) | bit(9), &s.menu_combo));
        assert!(!combo_down(bit(5), &s.menu_combo));
        assert!(!combo_down(u128::MAX, &[]), "empty: never");
        assert!(!combo_down(u128::MAX, &[0, 0]), "all zero: never");
        let n = wheel_nav(bit(5) | bit(6), None, &s);
        assert_eq!(n, Nav { combo: true, ..Nav::default() });
        // The hat is the D-pad; mapped buttons act as their pad button.
        let n = wheel_nav(bit(1) | bit(4), Some(9000), &s);
        assert_eq!(n, Nav { accept: true, up: true, right: true, ..Nav::default() });
        assert_eq!(wheel_nav(bit(2), Some(22500), &s), Nav { back: true, down: true, left: true, ..Nav::default() });
        assert_eq!(wheel_nav(bit(3), None, &s), Nav::default(), "X does nothing");
        // A pad: View + Menu together.
        assert_eq!(pad_nav(XI_VIEW | XI_MENU), Nav { pad_combo: true, ..Nav::default() });
        assert_eq!(pad_nav(XI_VIEW), Nav::default());
        assert_eq!(pad_nav(XI_A | XI_DOWN), Nav { accept: true, down: true, ..Nav::default() });
        assert_eq!(pad_nav(XI_A).or(Nav { key: true, ..Nav::default() }), Nav { accept: true, key: true, ..Nav::default() });
    }

    #[test]
    fn closing_with_b_keeps_b_and_a_held_dpad_hidden_until_released() {
        let (s, _) = Settings::parse("buttons = 2=B");
        let mut menu = Menu::default();
        let mut work = s.clone();
        let mut mk = Masker::default();
        let none = Nav::default();
        menu.update(&Nav { key: true, ..none }, 0, &mut work);
        assert!(menu.is_open());
        // Open: the pad's B and d-pad down held, the wheel's B (button 2) and its hat too.
        let held = Held { pad: XI_B | XI_DOWN, wheel: bit(2), hat: true };
        let m = mk.update(menu.is_open(), held, &s);
        assert_eq!((m.pad & (XI_B | XI_DOWN), m.wheel & bit(2), m.hat), (XI_B | XI_DOWN, bit(2), true));
        // B closes; everything still held stays hidden.
        assert_eq!(menu.update(&Nav { back: true, down: true, ..none }, 8, &mut work), [Event::Closed]);
        let m = mk.update(menu.is_open(), held, &s);
        assert_eq!(m, Mask { pad: XI_B | XI_DOWN, wheel: bit(2), hat: true }, "held through the close: still hidden");
        // B let go, the d-pad, the wheel's B and its hat still held.
        let m = mk.update(false, Held { pad: XI_DOWN, ..held }, &s);
        assert_eq!(m, Mask { pad: XI_DOWN, wheel: bit(2), hat: true });
        // Pressed again after its release: it is the game's.
        let m = mk.update(false, Held { pad: XI_DOWN | XI_B, wheel: 0, hat: true }, &s);
        assert_eq!(m, Mask { pad: XI_DOWN, wheel: 0, hat: true }, "B pressed anew reaches the game; the wheel's B let go");
        // Everything let go: nothing hidden, and a new press passes.
        assert_eq!(mk.update(false, Held::default(), &s), Mask::default());
        assert_eq!(mk.update(false, Held { pad: XI_DOWN | XI_A, wheel: bit(2), hat: true }, &s), Mask::default());
        // A button pressed while closed and held through the opening stays hidden after the close too.
        let mut mk = Masker::default();
        let a = Held { pad: XI_A, ..Held::default() };
        assert_eq!(mk.update(false, a, &s), Mask::default());
        assert_eq!(mk.update(true, a, &s).pad, NAV_BUTTONS);
        assert_eq!(mk.update(false, a, &s).pad, XI_A);
        mk.clear();
        assert_eq!(mk.update(false, a, &s), Mask::default(), "cleared: nothing latched");
    }

    #[test]
    fn view_and_menu_stay_hidden_until_each_is_released() {
        let s = Settings::default();
        let mut menu = Menu::default();
        let mut work = s.clone();
        let mut mk = Masker::default();
        let both = Held { pad: XI_VIEW | XI_MENU, ..Held::default() };
        // View first, alone: the game's (a View press of its own).
        assert_eq!(mk.update(false, Held { pad: XI_VIEW, ..both }, &s), Mask::default());
        // Menu added: the combo recognised, both hidden from now on.
        let mut opened = false;
        for t in (0..=600).step_by(4) {
            let ev = menu.update(&Nav { pad_combo: true, ..Nav::default() }, t, &mut work);
            opened |= ev == [Event::Opened];
            let m = mk.update(menu.is_open(), both, &s);
            assert_eq!(m.pad & (XI_VIEW | XI_MENU), XI_VIEW | XI_MENU, "t = {t}");
        }
        assert!(opened);
        // Released one at a time: each stays hidden until its own release (the menu still open here).
        let m = mk.update(true, Held { pad: XI_MENU, ..both }, &s);
        assert_eq!(m.pad & XI_MENU, XI_MENU);
        // Closed by the combo again, then released one at a time: no Menu press leaks to the game.
        menu.update(&Nav::default(), 700, &mut work);
        for t in (704..=1300).step_by(4) {
            menu.update(&Nav { pad_combo: true, ..Nav::default() }, t, &mut work);
            mk.update(menu.is_open(), both, &s);
        }
        assert!(!menu.is_open());
        let m = mk.update(false, Held { pad: XI_VIEW, ..both }, &s);
        assert_eq!(m.pad, XI_VIEW, "Menu let go first: View still hidden");
        let m = mk.update(false, Held { pad: XI_VIEW, ..both }, &s);
        assert_eq!(m.pad, XI_VIEW);
        assert_eq!(mk.update(false, Held::default(), &s), Mask::default());
        // The other order too, with the menu closed all along (the combo only begun).
        let mut mk = Masker::default();
        mk.update(false, both, &s);
        assert_eq!(mk.update(false, Held { pad: XI_MENU, ..both }, &s).pad, XI_MENU, "View let go first: Menu still hidden");
        assert_eq!(mk.update(false, Held::default(), &s).pad, 0);
    }

    #[test]
    fn input_mask_hides_navigation_and_keeps_driving() {
        let (s, w) = Settings::parse(
            "buttons = 1=A,2=B,3=X,4=UP,13=RB\nmenu_combo = 5,6\nshifter = 13,8,9,10,11,12,14\npaddle_up = 20\nmode_combo = 21",
        );
        assert!(w.is_empty(), "{w:?}");
        let closed = input_mask(false, false, &s);
        assert_eq!(closed, Mask::default(), "closed: nothing hidden");
        assert_eq!(input_mask(false, true, &s).pad, XI_VIEW | XI_MENU, "the pad combo under way");
        let m = input_mask(true, false, &s);
        assert_eq!(m.pad, NAV_BUTTONS);
        assert!(m.hat);
        // Mapped to A, B, UP and the combo: hidden; X and the shifter's 13 (also mapped to RB): kept.
        assert_eq!(m.wheel, bit(1) | bit(2) | bit(4) | bit(5) | bit(6));
        let mut i = WheelInput {
            steer: 0.4,
            gas: 0.8,
            brake: 0.1,
            clutch: 0.5,
            buttons: bit(1) | bit(3) | bit(9) | bit(13) | bit(20) | bit(5),
            pov: Some(0),
        };
        m.input(&mut i);
        assert_eq!(i.buttons, bit(3) | bit(9) | bit(13) | bit(20), "gears, paddles and X pass");
        assert_eq!((i.steer, i.gas, i.brake, i.clutch, i.pov), (0.4, 0.8, 0.1, 0.5, None), "driving passes, the hat does not");
        assert_eq!(m.pad_buttons(0xffff), 0xffff & !NAV_BUTTONS);
        assert_eq!(m.pad_buttons(0x0100 | 0x0200 | 0x4000 | 0x8000), 0x0100 | 0x0200 | 0x4000 | 0x8000, "LB RB X Y pass");
        let mut j = i;
        closed.input(&mut j);
        assert_eq!(j, i);
        assert_eq!(closed.pad_buttons(0xffff), 0xffff);
    }

    fn tick(m: &mut Menu, nav: Nav, t: u64, s: &mut Settings) -> Vec<Event> {
        m.update(&nav, t, s)
    }

    #[test]
    fn the_menu_opens_navigates_changes_and_closes() {
        let mut s = Settings::default();
        let mut m = Menu::default();
        let none = Nav::default();
        let key = Nav { key: true, ..none };
        assert_eq!(tick(&mut m, none, 0, &mut s), []);
        assert_eq!(tick(&mut m, key, 4, &mut s), [Event::Opened]);
        assert_eq!(tick(&mut m, key, 8, &mut s), [], "held: no close");
        assert!(m.is_open());
        assert_eq!(m.selected(), 0);
        // Down to spring, right: 30 -> 35.
        tick(&mut m, Nav { down: true, ..none }, 12, &mut s);
        tick(&mut m, none, 16, &mut s);
        assert_eq!(m.selected(), 1);
        assert_eq!(tick(&mut m, Nav { right: true, ..none }, 20, &mut s), [Event::Changed(1)]);
        assert_eq!(s.spring, 35);
        // Held right: repeats at 420, 570.
        let changes = (24..=600).step_by(4).filter(|&t| !tick(&mut m, Nav { right: true, ..none }, t, &mut s).is_empty()).count();
        assert_eq!(changes, 2);
        assert_eq!(s.spring, 45);
        tick(&mut m, none, 604, &mut s);
        // Up twice wraps to the last item; A on require_clutch toggles it.
        tick(&mut m, Nav { up: true, ..none }, 608, &mut s);
        tick(&mut m, none, 612, &mut s);
        tick(&mut m, Nav { up: true, ..none }, 616, &mut s);
        tick(&mut m, none, 620, &mut s);
        assert_eq!(m.selected(), ITEMS.len(), "the last row assigns the controls");
        tick(&mut m, Nav { up: true, ..none }, 621, &mut s);
        tick(&mut m, none, 622, &mut s);
        assert_eq!(m.selected(), ITEMS.len() - 1);
        assert_eq!(tick(&mut m, Nav { accept: true, ..none }, 624, &mut s), [Event::Changed(ITEMS.len() - 1)]);
        assert!(s.require_clutch);
        assert_eq!(tick(&mut m, Nav { accept: true, ..none }, 628, &mut s), [], "A is an edge");
        // At the top of a range nothing changes (no event, no write).
        let mut full = Settings { spring: 100, ..Settings::default() };
        let mut m2 = Menu::default();
        tick(&mut m2, key, 0, &mut full);
        tick(&mut m2, Nav { down: true, ..none }, 4, &mut full);
        assert_eq!(tick(&mut m2, Nav { right: true, ..none }, 8, &mut full), []);
        // B closes; the selection is kept for the next opening.
        assert_eq!(tick(&mut m, Nav { back: true, ..none }, 632, &mut s), [Event::Closed]);
        assert!(!m.is_open());
        assert_eq!(tick(&mut m, Nav { back: true, ..none }, 636, &mut s), []);
        assert_eq!(tick(&mut m, key, 640, &mut s), [Event::Opened]);
        assert_eq!(m.selected(), ITEMS.len() - 1);
        tick(&mut m, none, 644, &mut s);
        assert_eq!(tick(&mut m, key, 648, &mut s), [Event::Closed], "the same key closes");
    }

    #[test]
    fn the_bind_page_asks_clears_cancels_and_goes_back() {
        let mut s = Settings::default();
        let mut m = Menu::default();
        let none = Nav::default();
        let mut t = 0;
        let mut press = |m: &mut Menu, nav: Nav, s: &mut Settings| {
            t += 1000;
            let e = m.update(&nav, t, s);
            m.update(&none, t + 4, s);
            e
        };
        press(&mut m, Nav { key: true, ..none }, &mut s);
        press(&mut m, Nav { up: true, ..none }, &mut s);
        assert_eq!(m.selected(), ITEMS.len());
        assert_eq!(press(&mut m, Nav { accept: true, ..none }, &mut s), []);
        assert!(m.binding());
        assert_eq!(m.selected(), 0);
        press(&mut m, Nav { down: true, ..none }, &mut s);
        assert_eq!(press(&mut m, Nav { accept: true, ..none }, &mut s), [Event::Bind(Target::Gas)]);
        assert_eq!(m.waiting(), Some(Target::Gas));
        // While waiting: navigation does nothing, B gives up and the page stays.
        assert_eq!(press(&mut m, Nav { down: true, ..none }, &mut s), []);
        assert_eq!(m.selected(), 1);
        assert_eq!(press(&mut m, Nav { back: true, ..none }, &mut s), [Event::BindCancelled]);
        assert!(m.binding() && m.waiting().is_none());
        // The menu key gives up too, without closing.
        press(&mut m, Nav { accept: true, ..none }, &mut s);
        assert_eq!(press(&mut m, Nav { key: true, ..none }, &mut s), [Event::BindCancelled]);
        assert!(m.is_open());
        assert_eq!(press(&mut m, Nav { left: true, ..none }, &mut s), [Event::Clear(Target::Gas)]);
        press(&mut m, Nav { accept: true, ..none }, &mut s);
        m.bound();
        assert!(m.waiting().is_none());
        // B goes back to the settings, then closes.
        assert_eq!(press(&mut m, Nav { back: true, ..none }, &mut s), []);
        assert!(m.is_open() && !m.binding());
        assert_eq!(press(&mut m, Nav { back: true, ..none }, &mut s), [Event::Closed]);
        assert_eq!(s, Settings::default(), "the page itself changes no setting");
    }

    #[test]
    fn closed_menu_ignores_navigation_and_the_pad_combo_toggles_it() {
        let mut s = Settings::default();
        let before = s.clone();
        let mut m = Menu::default();
        let none = Nav::default();
        for t in (0..1000).step_by(4) {
            assert_eq!(tick(&mut m, Nav { right: true, accept: true, back: true, up: true, ..none }, t, &mut s), []);
        }
        assert_eq!(s, before);
        // An arrow held while it opens does not fire until released.
        let combo = Nav { pad_combo: true, right: true, ..none };
        let mut opened_at = None;
        for t in (1000..1600).step_by(4) {
            if tick(&mut m, combo, t, &mut s) == [Event::Opened] {
                opened_at = Some(t);
            }
        }
        assert_eq!(opened_at, Some(1500), "View + Menu held 0.5 s");
        assert_eq!(s, before, "the arrow held since before opening did nothing");
        // Still held: stays open. Released, held again 0.5 s: closes.
        tick(&mut m, none, 1604, &mut s);
        assert!(m.is_open());
        let mut closed_at = None;
        for t in (1608..2200).step_by(4) {
            if tick(&mut m, Nav { pad_combo: true, ..none }, t, &mut s) == [Event::Closed] {
                closed_at = Some(t);
            }
        }
        assert_eq!(closed_at, Some(2108));
        // The wheel combo: an edge.
        tick(&mut m, none, 2200, &mut s);
        assert_eq!(tick(&mut m, Nav { combo: true, ..none }, 2204, &mut s), [Event::Opened]);
        assert_eq!(tick(&mut m, Nav { combo: true, ..none }, 2208, &mut s), []);
        assert!(m.close());
        assert!(!m.close());
    }

    #[test]
    fn mode_and_number_changes_match_the_ini() {
        let mut s = Settings::default();
        let mut m = Menu::default();
        let none = Nav::default();
        tick(&mut m, Nav { key: true, ..none }, 0, &mut s);
        for _ in 0..idx("default_mode") {
            tick(&mut m, Nav { down: true, ..none }, 4, &mut s);
            tick(&mut m, none, 8, &mut s);
        }
        assert_eq!(m.selected(), idx("default_mode"));
        tick(&mut m, Nav { left: true, ..none }, 12, &mut s);
        assert_eq!(s.default_mode, GearMode::Sequential, "hpattern <- sequential");
        tick(&mut m, none, 16, &mut s);
        tick(&mut m, Nav { accept: true, ..none }, 20, &mut s);
        assert_eq!(s.default_mode, GearMode::HPattern);
        assert_eq!(edits(&s, &["default_mode", "spring", "nope"]), [("default_mode", "hpattern".to_owned()), ("spring", "30".to_owned())]);
    }

    #[test]
    fn the_step_marker_fires_once_per_key_press_or_pad_hold_and_only_when_on() {
        let mut t = MarkTrigger::default();
        // The key: on its rising edge only.
        assert!(t.update(true, true, 0, 0));
        assert!(!t.update(true, true, 0, 4), "held: once");
        assert!(!t.update(true, false, 0, 8));
        assert!(t.update(true, true, 0, 12), "pressed again");
        assert!(!t.update(true, false, 0, 16));
        // Off (research = 0 or the menu open): never, and a press begun then does not fire later.
        assert!(!t.update(false, true, 0, 20));
        assert!(!t.update(true, true, 0, 24), "begun while off");
        assert!(!t.update(true, false, 0, 28));
        // View + Up held 0.5 s: once, at 500 ms.
        let mut fired = Vec::new();
        for now in (1000..=2000).step_by(4) {
            if t.update(true, false, XI_MARK, now) {
                fired.push(now);
            }
        }
        assert_eq!(fired, [1500]);
        assert!(!t.update(true, false, 0, 2004));
        // View alone, Up alone, or View + Menu: never.
        for pad in [XI_VIEW, XI_UP, XI_VIEW | XI_MENU] {
            for now in (3000..=4000).step_by(4) {
                assert!(!t.update(true, false, pad, now), "{pad:#x}");
            }
            t.update(true, false, 0, 4004);
        }
        // Off while the hold completes: used up, not fired later.
        for now in (5000..=5600).step_by(4) {
            assert!(!t.update(false, false, XI_MARK | XI_A, now));
        }
        assert!(!t.update(true, false, XI_MARK, 5604));
    }

    #[test]
    fn the_step_marker_combo_is_hidden_until_each_button_is_released() {
        let s = Settings::default();
        assert_eq!(mark_mask(true, XI_MARK | XI_A), XI_MARK);
        assert_eq!(mark_mask(true, XI_VIEW), 0, "View alone is the game's");
        assert_eq!(mark_mask(true, XI_UP), 0, "Up alone is the game's");
        assert_eq!(mark_mask(false, XI_MARK), 0, "off: nothing hidden");
        let mut mk = Masker::default();
        let held = |pad| Held { pad, ..Held::default() };
        assert_eq!(mk.update_with(false, held(XI_UP), &s, mark_mask(true, XI_UP)), Mask::default());
        let m = mk.update_with(false, held(XI_MARK), &s, mark_mask(true, XI_MARK));
        assert_eq!(m, Mask { pad: XI_MARK, ..Mask::default() });
        // Up let go first: View still hidden; then everything let go.
        let m = mk.update_with(false, held(XI_VIEW), &s, mark_mask(true, XI_VIEW));
        assert_eq!(m.pad, XI_VIEW);
        assert_eq!(mk.update_with(false, held(0), &s, 0), Mask::default());
        // An empty extra changes nothing of the menu's own mask.
        let mut a = Masker::default();
        let mut b = Masker::default();
        for (open, pad) in [(false, XI_VIEW | XI_MENU), (true, XI_A), (false, XI_A), (false, 0)] {
            assert_eq!(a.update(open, held(pad), &s), b.update_with(open, held(pad), &s, 0));
        }
    }

    #[test]
    fn writes_wait_300_ms_after_the_last_change() {
        let mut p = Pending::default();
        assert!(p.is_empty());
        assert_eq!(p.take_due(1000), None);
        p.touch("spring", 1000);
        p.touch("spring", 1100);
        p.touch("ffb", 1200);
        assert!(!p.is_empty());
        assert_eq!(p.take_due(1499), None);
        assert_eq!(p.take_due(1500), Some(vec!["spring", "ffb"]));
        assert!(p.is_empty());
        assert_eq!(p.take_due(5000), None);
    }
}
