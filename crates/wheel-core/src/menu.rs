//! The in-game settings menu without its drawing: the items and their values, stepping, clamping and cycling,
//! navigation with hold-to-repeat, the ways to open and close it, what is hidden from the game while it is open, and
//! the debounced ini writes. The ini stays the single source of truth: a change is written to it and the settings
//! reload applies it.

use crate::preset::{self, FeelPreset};
use crate::bind::{Target, TARGETS};
use crate::ru;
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
    Ru,
}

/// `language`; `auto` follows the Windows UI language id (`GetUserDefaultUILanguage`): French (primary language
/// 0x0C, any country) gives fr, Russian (0x19) ru, anything else en.
pub fn resolve_language(setting: Language, ui_langid: u16) -> Lang {
    match setting {
        Language::Fr => Lang::Fr,
        Language::En => Lang::En,
        Language::Ru => Lang::Ru,
        Language::Auto if ui_langid & 0x3ff == 0x0c => Lang::Fr,
        Language::Auto if ui_langid & 0x3ff == 0x19 => Lang::Ru,
        Language::Auto => Lang::En,
    }
}

/// A text in `lang`, given in French and English (the other languages go by the English).
pub(crate) fn tr(lang: Lang, (fr, en): (&'static str, &'static str)) -> &'static str {
    match lang {
        Lang::Fr => fr,
        Lang::En => en,
        Lang::Ru => ru::text(en).unwrap_or(en),
    }
}

/// The categories of the root page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Ffb,
    Tyres,
    Impacts,
    Steering,
    Gearbox,
    Assists,
    Hud,
    Controls,
}

/// The categories, in the root page's order. Every item is in exactly one (its `group`).
pub const GROUPS: [Group; 8] =
    [Group::Ffb, Group::Tyres, Group::Impacts, Group::Steering, Group::Gearbox, Group::Assists, Group::Hud, Group::Controls];

impl Group {
    pub fn title(self, lang: Lang) -> &'static str {
        tr(
            lang,
            match self {
                Group::Ffb => ("Retour de force", "Force feedback"),
                Group::Tyres => ("Route et pneus", "Road & tyres"),
                Group::Impacts => ("Chocs", "Impacts"),
                Group::Steering => ("Direction", "Steering"),
                Group::Gearbox => ("Boîte et embrayage", "Gearbox & clutch"),
                Group::Assists => ("Aides à la conduite", "Driving assists"),
                Group::Hud => ("Affichage et LED", "HUD & LEDs"),
                Group::Controls => ("Commandes et périphériques", "Controls & devices"),
            },
        )
    }

    fn hint(self, lang: Lang) -> &'static str {
        tr(
            lang,
            match self {
                Group::Ffb => ("Forces, rappel, amortissement, ressenti", "Forces, spring, damper, feel"),
                Group::Tyres => ("Pneus, terrain, météo, ABS, bateaux", "Tyres, surface, weather, ABS, boats"),
                Group::Impacts => ("Chocs, sauts", "Hits, jumps"),
                Group::Steering => ("Direction directe, démultiplication, rotation", "Direct steering, ratio, rotation"),
                Group::Gearbox => ("Mode de boîte, calage, embrayage", "Gearbox mode, stall, clutch"),
                Group::Assists => ("Régulateur, launch control, conduite auto", "Cruise, launch control, auto-drive"),
                Group::Hud => ("Affichage de conduite, LED du volant", "Driving HUD, the wheel's LEDs"),
                Group::Controls => ("Assigner les commandes, relais manette", "Assign controls, gamepad takeover"),
            },
        )
    }
}

/// Listed last in their category, wherever they are in [`ITEMS`].
const LAST: [&str; 2] = ["shift_feel", "stall_feel"];

/// The indices in [`ITEMS`] of a category's items, in the order shown.
pub fn group_items(g: Group) -> Vec<usize> {
    let mut v: Vec<usize> = ITEMS.iter().enumerate().filter(|(_, i)| i.group == g).map(|(n, _)| n).collect();
    v.sort_by_key(|&n| ITEMS.get(n).is_some_and(|i| LAST.contains(&i.key)));
    v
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
pub const ITEMS: [Item; 50] = [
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
        group: Group::Tyres,
        kind: PCT,
        label: ("ABS", "ABS"),
        hint: ("Pulsation au freinage appuyé", "A pulse under hard braking"),
    },
    Item {
        key: "shift_feel",
        group: Group::Gearbox,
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
        group: Group::Gearbox,
        kind: PCT,
        label: ("Calage dans le volant", "Stall feel"),
        hint: ("Ça broute avant de caler, ça pulse au démarreur", "A shudder before a stall, a pulse with the starter"),
    },
    Item {
        key: "air_feel",
        group: Group::Impacts,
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
        group: Group::Controls,
        kind: Kind::Toggle,
        label: ("Relais manette", "Gamepad takeover"),
        hint: (
            "Prendre une manette met le volant en pause ; toucher le volant le reprend",
            "Picking up a gamepad pauses the wheel; touching the wheel takes over again",
        ),
    },
    Item {
        key: "autodrive",
        group: Group::Assists,
        kind: Kind::Toggle,
        label: ("Détecter la conduite auto", "Detect auto-drive"),
        hint: (
            "Quand le jeu conduit (caméra ciné puis maintien Carré/X), le mod lui laisse la direction",
            "When the game drives (cinematic camera, then hold Square/X), the mod leaves it the steering",
        ),
    },
    Item {
        key: "autodrive_follow",
        group: Group::Assists,
        kind: Kind::Toggle,
        label: ("Volant suit la conduite auto", "Wheel follows auto-drive"),
        hint: ("Le volant tourne tout seul pendant la conduite auto", "The wheel turns by itself during auto-drive"),
    },
    Item {
        key: "autodrive_follow_strength",
        group: Group::Assists,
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
        group: Group::Hud,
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
        key: "freewheel",
        group: Group::Gearbox,
        kind: Kind::Toggle,
        label: ("Roue libre", "Freewheel"),
        hint: ("Au point mort ou embrayé, la voiture roule librement, même en pente", "In neutral or with the clutch in, the car rolls freely, on a slope too"),
    },
    Item {
        key: "creep",
        group: Group::Gearbox,
        kind: Kind::Toggle,
        label: ("Ralenti en 1re", "Idle creep"),
        hint: ("Embrayage lâché doucement en 1re ou marche arrière : la voiture avance seule", "Clutch let out slowly in 1st or reverse: the car creeps on its own"),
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
    Item {
        key: "full_throttle",
        group: Group::Gearbox,
        kind: Kind::Number { range: (50.0, 100.0), step: 5.0, unit: Unit::Pct },
        label: ("Plein gaz à", "Full throttle at"),
        hint: ("Course de la pédale qui compte comme plein gaz (le turbo en a besoin)", "Pedal travel that counts as full throttle (turbos need it)"),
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
        "freewheel" => Bool(s.freewheel),
        "creep" => Bool(s.creep),
        "clutch_bite" => Bool(s.clutch_bite),
        "clutch_bite_point" => Num(s.clutch_bite_point as f32),
        "full_throttle" => Num(s.full_throttle as f32),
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
            if lang != Lang::En {
                t = t.replace('.', ",");
            }
            match (kind, lang) {
                (Kind::Number { unit: Unit::Pct, .. }, Lang::Fr | Lang::Ru) => format!("{t} %"),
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
    /// The row opens something (a category, the search): no arrows around its value.
    Link,
}

/// One row as drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// A small line under the label (a search result's category).
    pub sub: Option<&'static str>,
    pub label: &'static str,
    pub value: String,
    pub hint: &'static str,
    pub tone: Tone,
}

/// The row, last of [`Group::Controls`], which opens the page where the controls are assigned.
fn bind_row(lang: Lang) -> Row {
    Row {
        sub: None,
        label: tr(lang, ("Assigner les commandes", "Assign controls")),
        value: "›".to_owned(),
        hint: tr(lang, ("Volant, pédales, levier, frein à main, palettes", "Wheel, pedals, shifter, handbrake, paddles")),
        tone: Tone::Link,
    }
}

/// One item's row for `s` (the menu's own copy of the settings). `direct_installed`: the direct steering hook was
/// installed at start (else turning `steer_direct` on needs a restart, and its hint says so).
pub fn item_row(it: &Item, s: &Settings, lang: Lang, direct_installed: bool) -> Row {
    let v = value(s, it.key).unwrap_or(Value::Bool(false));
    let hint = if it.key == "steer_direct" && s.steer_direct && !direct_installed { RESTART_HINT } else { it.hint };
    Row {
        sub: None,
        label: tr(lang, it.label),
        value: display(it.kind, v, lang),
        hint: tr(lang, hint),
        tone: match v {
            Value::Bool(true) => Tone::On,
            Value::Bool(false) => Tone::Off,
            _ => Tone::Plain,
        },
    }
}

/// Lower case, accents removed, anything but letters and digits as a space: what the search compares.
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars().flat_map(char::to_lowercase) {
        match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => out.push('a'),
            'ç' => out.push('c'),
            'è' | 'é' | 'ê' | 'ë' => out.push('e'),
            'ì' | 'í' | 'î' | 'ï' => out.push('i'),
            'ñ' => out.push('n'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => out.push('o'),
            'ù' | 'ú' | 'û' | 'ü' => out.push('u'),
            'ý' | 'ÿ' => out.push('y'),
            'œ' => out.push_str("oe"),
            'æ' => out.push_str("ae"),
            'ё' => out.push('е'),
            '\u{300}'..='\u{36f}' => {}
            c if c.is_alphanumeric() => out.push(c),
            _ => out.push(' '),
        }
    }
    out
}

/// The indices in [`ITEMS`] of the items matching `query`: every word of it is found in the label or the hint, in
/// any of the menu's languages. Items whose labels hold every word come first. An empty query matches nothing.
pub fn search(query: &str) -> Vec<usize> {
    let q = fold(query);
    let words: Vec<&str> = q.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<(bool, usize)> = Vec::new();
    for g in GROUPS {
        for n in group_items(g) {
            let Some(it) = ITEMS.get(n) else { continue };
            let every = |t: (&'static str, &'static str)| fold(&format!("{} {} {}", t.0, t.1, tr(Lang::Ru, t)));
            let labels = every(it.label);
            let all = format!("{labels} {}", every(it.hint));
            if words.iter().all(|w| all.contains(w)) {
                found.push((!words.iter().all(|w| labels.contains(w)), n));
            }
        }
    }
    found.sort_by_key(|f| f.0);
    found.into_iter().map(|f| f.1).collect()
}

/// The rows (start..end) drawn when they do not all fit in `budget` pixels: as many as fit around `selected`, each
/// `row_h` tall.
pub fn visible_rows(n: usize, selected: usize, budget: i32, row_h: i32) -> (usize, usize) {
    let fit = usize::try_from(budget / row_h.max(1)).unwrap_or(0).max(1);
    if n <= fit {
        return (0, n);
    }
    let a = selected.min(n - 1).saturating_sub(fit / 2).min(n - fit);
    (a, a + fit)
}

/// The footer of the page where the controls are assigned.
pub fn bind_footer(lang: Lang, waiting: bool, menu_key: u8) -> String {
    let key = key_name(menu_key, lang);
    if !waiting {
        return tr(lang, ("A : assigner · ← : effacer · B : retour", "A: assign · ←: clear · B: back")).to_owned();
    }
    match lang {
        Lang::Fr => format!("{key} ou B sur une manette : annuler"),
        Lang::En => format!("{key} or B on a pad: cancel"),
        Lang::Ru => format!("{key} или B на геймпаде: отмена"),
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

/// The footer line of the root page; `menu_key` closes the menu.
pub fn root_footer(lang: Lang, menu_key: u8) -> String {
    let key = key_name(menu_key, lang);
    match lang {
        Lang::Fr => format!("↑↓ choisir · Entrée/A ouvrir · {key} : fermer"),
        Lang::En => format!("↑↓ select · Enter/A open · {key}: close"),
        Lang::Ru => format!("↑↓ выбор · Enter/A открыть · {key}: закрыть"),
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
    /// B (pad or wheel).
    pub back: bool,
    /// Escape and Backspace; only read while the keyboard is hidden from the game.
    pub esc: bool,
    pub erase: bool,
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
            esc: self.esc || o.esc,
            erase: self.erase || o.erase,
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

/// A set of virtual-key codes, one bit each.
pub type Keys = [u64; 4];

pub fn has_key(k: &Keys, vk: u8) -> bool {
    k.get(usize::from(vk >> 6)).is_some_and(|w| w >> (vk & 63) & 1 != 0)
}

pub fn add_key(k: &mut Keys, vk: u8) {
    if let Some(w) = k.get_mut(usize::from(vk >> 6)) {
        *w |= 1 << (vk & 63);
    }
}

/// A keyboard key that is hidden from the game while the menu is open: all but the mouse buttons, the modifiers, the
/// Windows keys, Print Screen, the locks and the function keys (VODKA's own F10 menu among them).
pub fn maskable(vk: u8) -> bool {
    !matches!(vk, 0x00..=0x07 | 0x10..=0x12 | 0x14 | 0x2C | 0x5B..=0x5D | 0x70..=0x87 | 0x90 | 0x91 | 0xA0..=0xA5 | 0xFF)
}

/// Which keys to hide from the game: every maskable key while the menu is open, and after it has closed those
/// still held from then, each until its release (Escape closing the menu never opens the game's pause menu).
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyMask {
    latched: Keys,
}

impl KeyMask {
    /// `down`: the maskable keys physically held now.
    pub fn update(&mut self, open: bool, down: &Keys) -> Keys {
        let mut all: Keys = [0; 4];
        for vk in (0..=255u8).filter(|&vk| maskable(vk)) {
            add_key(&mut all, vk);
        }
        for ((l, d), a) in self.latched.iter_mut().zip(down).zip(&all) {
            *l = (*l | if open { *a } else { 0 }) & *d;
        }
        if open {
            all
        } else {
            self.latched
        }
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

/// The page shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    /// The search row and the categories.
    #[default]
    Root,
    Category(Group),
    Search,
    /// Where the controls are assigned.
    Bind,
}

/// The longest search.
const QUERY_MAX: usize = 40;

/// The menu: open or not, the page and its selection, and the input trackers.
#[derive(Clone, Debug, Default)]
pub struct Menu {
    open: bool,
    page: Page,
    /// The root's selected category (the search row is above them), or the search row itself.
    root_group: usize,
    root_search: bool,
    /// Each category's selected row.
    group_selected: [usize; GROUPS.len()],
    /// The category last opened: the menu reopens on it.
    last: Option<Group>,
    query: String,
    search_selected: usize,
    /// The page the search was opened from.
    search_from: Page,
    bind_selected: usize,
    waiting: Option<Target>,
    /// An assignment just ended: no input until the directions are let go.
    settle: bool,
    up: Repeat,
    down: Repeat,
    left: Repeat,
    right: Repeat,
    erase: Repeat,
    erase_edge: Edge,
    esc: Edge,
    accept: Edge,
    back: Edge,
    key: Edge,
    combo: Edge,
    pad: Hold,
}

fn group_index(g: Group) -> usize {
    GROUPS.iter().position(|&x| x == g).unwrap_or(0)
}

impl Menu {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn page(&self) -> Page {
        self.page
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    /// The selected row of the page shown.
    pub fn selected(&self) -> usize {
        match self.page {
            Page::Root if self.root_search => 0,
            Page::Root => self.root_group + 1,
            Page::Category(g) => self.group_selected.get(group_index(g)).copied().unwrap_or(0),
            Page::Search => self.search_selected,
            Page::Bind => self.bind_selected,
        }
    }

    fn select(&mut self, i: usize) {
        match self.page {
            Page::Root => {
                self.root_search = i == 0;
                if i > 0 {
                    self.root_group = i - 1;
                }
            }
            Page::Category(g) => {
                if let Some(s) = self.group_selected.get_mut(group_index(g)) {
                    *s = i;
                }
            }
            Page::Search => self.search_selected = i,
            Page::Bind => self.bind_selected = i,
        }
    }

    /// How many rows of the page shown can be selected.
    fn count(&self) -> usize {
        match self.page {
            Page::Root => GROUPS.len() + 1,
            Page::Category(g) => group_items(g).len() + usize::from(g == Group::Controls),
            Page::Search => search(&self.query).len(),
            Page::Bind => TARGETS.len(),
        }
    }

    /// The index in [`ITEMS`] of the selected row's item, if it is one.
    fn selected_item(&self) -> Option<usize> {
        match self.page {
            Page::Category(g) => group_items(g).get(self.selected()).copied(),
            Page::Search => search(&self.query).get(self.search_selected).copied(),
            _ => None,
        }
    }

    /// The page where the controls are assigned is shown.
    pub fn binding(&self) -> bool {
        self.open && self.page == Page::Bind
    }

    /// The control an assignment is under way for.
    pub fn waiting(&self) -> Option<Target> {
        self.waiting.filter(|_| self.open)
    }

    /// The assignment under way is over (made, timed out or refused).
    pub fn bound(&mut self) {
        self.waiting = None;
        self.settle = true;
    }

    /// Closes it (the overlay failed); whether it was open.
    pub fn close(&mut self) -> bool {
        self.waiting = None;
        std::mem::replace(&mut self.open, false)
    }

    /// The heading of the page shown (empty on the root page).
    pub fn heading(&self, lang: Lang) -> String {
        match self.page {
            Page::Root => String::new(),
            Page::Category(g) => g.title(lang).to_owned(),
            Page::Search => format!("{}{}|", tr(lang, ("Recherche : ", "Search: ")), self.query),
            Page::Bind => tr(lang, ("Assigner les commandes", "Assign controls")).to_owned(),
        }
    }

    /// The rows of the page shown, except [`Page::Bind`]'s (those are [`crate::bind::rows`]).
    pub fn rows(&self, s: &Settings, lang: Lang, direct_installed: bool) -> Vec<Row> {
        let link = |label, value: &str, hint| Row { sub: None, label, value: value.to_owned(), hint, tone: Tone::Link };
        let item = |n: &usize| ITEMS.get(*n).map(|it| (it, item_row(it, s, lang, direct_installed)));
        match self.page {
            Page::Root => {
                let search = link(
                    tr(lang, ("Rechercher", "Search")),
                    "",
                    tr(lang, ("Tapez au clavier pour chercher un réglage", "Type on the keyboard to find a setting")),
                );
                std::iter::once(search).chain(GROUPS.iter().map(|g| link(g.title(lang), "›", g.hint(lang)))).collect()
            }
            Page::Category(g) => {
                let mut rows: Vec<Row> = group_items(g).iter().filter_map(item).map(|(_, r)| r).collect();
                if g == Group::Controls {
                    rows.push(bind_row(lang));
                }
                rows
            }
            Page::Search => {
                let found = search(&self.query);
                if found.is_empty() {
                    let label = if self.query.is_empty() {
                        tr(lang, ("Tapez au clavier...", "Type on the keyboard..."))
                    } else {
                        tr(lang, ("Aucun réglage trouvé", "No setting found"))
                    };
                    return vec![link(label, "", "")];
                }
                found.iter().filter_map(item).map(|(it, r)| Row { sub: Some(it.group.title(lang)), ..r }).collect()
            }
            Page::Bind => Vec::new(),
        }
    }

    /// The footer line of the page shown.
    pub fn footer(&self, lang: Lang, menu_key: u8) -> String {
        match self.page {
            Page::Root => root_footer(lang, menu_key),
            Page::Category(_) => tr(lang, ("↑↓ choisir · ←→ changer · Échap/B : retour", "↑↓ select · ←→ change · Esc/B: back")).to_owned(),
            Page::Search => tr(lang, ("↑↓ choisir · ←→ changer · Échap/B : quitter", "↑↓ select · ←→ change · Esc/B: leave")).to_owned(),
            Page::Bind => bind_footer(lang, self.waiting.is_some(), menu_key),
        }
    }

    fn open_search(&mut self) {
        if self.page != Page::Search {
            self.search_from = self.page;
            self.page = Page::Search;
        }
        self.search_selected = 0;
    }

    /// One tick without typing: see [`Menu::update_typed`].
    pub fn update(&mut self, nav: &Nav, now_ms: u64, s: &mut Settings) -> Vec<Event> {
        self.update_typed(nav, "", now_ms, s)
    }

    /// One tick: `nav` held now and the characters `typed` since the last one, at `now_ms`. A change is made to `s`
    /// (the menu's copy of the settings) through the ini parser, so it is exactly what the ini will read.
    pub fn update_typed(&mut self, nav: &Nav, typed: &str, now_ms: u64, s: &mut Settings) -> Vec<Event> {
        let key = self.key.update(nav.key);
        let combo = self.combo.update(nav.combo);
        let pad = self.pad.update(nav.pad_combo, now_ms);
        let accept = self.accept.update(nav.accept);
        let esc = self.esc.update(nav.esc);
        let erase_press = self.erase_edge.update(nav.erase);
        let mut back = self.back.update(nav.back) || esc;
        if !self.open {
            for (r, d) in [
                (&mut self.up, nav.up),
                (&mut self.down, nav.down),
                (&mut self.left, nav.left),
                (&mut self.right, nav.right),
                (&mut self.erase, nav.erase),
            ] {
                r.suppress(d);
            }
            if key || combo || pad {
                self.open = true;
                self.query.clear();
                self.page = self.last.map_or(Page::Root, Page::Category);
                if let Some(g) = self.last {
                    (self.root_group, self.root_search) = (group_index(g), false);
                }
                return vec![Event::Opened];
            }
            return Vec::new();
        }
        let up = self.up.update(nav.up, now_ms);
        let down = self.down.update(nav.down, now_ms);
        let left = self.left.update(nav.left, now_ms);
        let right = self.right.update(nav.right, now_ms);
        let erase = self.erase.update(nav.erase, now_ms);
        if self.settle {
            // A button just assigned may be a direction from now on, and it is still held: nothing until it is let go.
            if nav.up || nav.down || nav.left || nav.right {
                return Vec::new();
            }
            self.settle = false;
        }
        if self.waiting.is_some() {
            // Waiting for a control: the menu key, B, Escape or Backspace gives up, nothing else does anything.
            if key || back || erase_press {
                self.waiting = None;
                return vec![Event::BindCancelled];
            }
            return Vec::new();
        }
        if self.page != Page::Bind {
            for c in typed.chars().filter(|c| !c.is_control()) {
                // A space alone starts nothing.
                if c.is_whitespace() && (self.page != Page::Search || self.query.is_empty()) {
                    continue;
                }
                if self.page != Page::Search {
                    self.query.clear();
                }
                self.open_search();
                if self.query.chars().count() < QUERY_MAX {
                    self.query.push(c);
                }
            }
        }
        if self.page == Page::Search {
            // Backspace deletes; pressed with nothing left to delete, it leaves (held down it only deletes).
            if erase_press && self.query.is_empty() {
                back = true;
            } else if erase && self.query.pop().is_some() {
                self.search_selected = 0;
            }
        } else if erase_press {
            back = true;
        }
        if key || combo || pad || (back && self.page == Page::Root) {
            self.open = false;
            return vec![Event::Closed];
        }
        if back {
            match self.page {
                Page::Bind => self.page = Page::Category(Group::Controls),
                Page::Search => {
                    self.page = self.search_from;
                    self.query.clear();
                }
                _ => self.page = Page::Root,
            }
            return Vec::new();
        }
        let n = self.count();
        if n > 0 {
            let sel = self.selected().min(n - 1);
            if up && !down {
                self.select((sel + n - 1) % n);
            } else if down && !up {
                self.select((sel + 1) % n);
            }
        }
        match self.page {
            Page::Root => {
                if accept || (right && !left) {
                    match self.selected() {
                        0 => {
                            self.query.clear();
                            self.open_search();
                        }
                        i => {
                            if let Some(&g) = GROUPS.get(i - 1) {
                                self.page = Page::Category(g);
                                self.last = Some(g);
                            }
                        }
                    }
                }
                Vec::new()
            }
            Page::Bind => {
                let Some(&t) = TARGETS.get(self.bind_selected) else { return Vec::new() };
                if accept {
                    self.waiting = Some(t);
                    return vec![Event::Bind(t)];
                }
                if left && !right {
                    return vec![Event::Clear(t)];
                }
                Vec::new()
            }
            Page::Category(g) if g == Group::Controls && self.selected() == group_items(g).len() => {
                if accept || (right && !left) {
                    (self.page, self.bind_selected) = (Page::Bind, 0);
                }
                Vec::new()
            }
            Page::Category(_) | Page::Search => {
                let Some(index) = self.selected_item() else { return Vec::new() };
                let Some(it) = ITEMS.get(index) else { return Vec::new() };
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
                    Some(nv) if nv != v && s.set(it.key, &ini_value(it.kind, nv)).is_ok() => vec![Event::Changed(index)],
                    _ => Vec::new(),
                }
            }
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
                "freewheel",
                "creep",
                "clutch_bite",
                "clutch_bite_point",
                "gear_grind",
                "require_clutch",
                "full_throttle"
            ]
        );
        let mut listed: Vec<usize> = GROUPS.iter().flat_map(|&g| group_items(g)).collect();
        listed.sort_unstable();
        assert_eq!(listed, (0..ITEMS.len()).collect::<Vec<_>>(), "every item in exactly one category");
        assert!(GROUPS.iter().all(|&g| !group_items(g).is_empty()), "no empty category");
        assert_eq!(Group::Ffb.title(Lang::Fr), "Retour de force");
        assert_eq!(Group::Gearbox.title(Lang::En), "Gearbox & clutch");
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
        assert!(["autodrive", "autodrive_follow", "autodrive_follow_strength"].iter().all(|k| item(k).unwrap().group == Group::Assists));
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
        assert_eq!(row("autodrive", &Settings::default(), Lang::Fr, true).label, "Détecter la conduite auto");
    }

    #[test]
    fn the_tyres_and_road_section_has_the_four_feel_settings() {
        assert_eq!(Group::Tyres.title(Lang::Fr), "Route et pneus");
        assert_eq!(Group::Tyres.title(Lang::En), "Road & tyres");
        let keys: Vec<&str> = ITEMS.iter().filter(|i| i.group == Group::Tyres).map(|i| i.key).collect();
        assert_eq!(keys, ["abs_feel", "tyre_feel", "surface_feel", "damage_feel", "road_feel", "weather_feel", "boat_feel"]);
        // road_feel: 0..2 by 0.1, shown as a plain number (1 = 100%), in French with a comma.
        let it = ITEMS[idx("road_feel")];
        assert_eq!(it.label, ("Ressenti de la route", "Road feel"));
        assert_eq!(row("road_feel", &Settings::default(), Lang::En, true).value, "1");
        assert_eq!(display(it.kind, Value::Num(1.5), Lang::Fr), "1,5");
        assert_eq!(step_value(it.kind, Value::Num(1.0), 1), Value::Num(1.1));
        assert_eq!(step_value(it.kind, Value::Num(2.0), 1), Value::Num(2.0), "at most 2");
        assert_eq!(step_value(it.kind, Value::Num(0.1), -1), Value::Num(0.0));
        assert_eq!(step_value(it.kind, Value::Num(0.0), -1), Value::Num(0.0), "at least 0");
        let mut t = Settings::default();
        t.set("road_feel", &ini_value(it.kind, Value::Num(0.0))).unwrap();
        assert_eq!(t.road_feel, 0.0);
        let s = Settings::default();
        assert_eq!(row("tyre_feel", &s, Lang::En, true).value, "60%");
        assert_eq!(row("surface_feel", &s, Lang::En, true).value, "50%");
        assert_eq!(row("damage_feel", &s, Lang::En, true).value, "60%");
        // Stepped by 5 within 0..100, as the other percentages.
        let k = ITEMS[idx("damage_feel")].kind;
        assert_eq!(step_value(k, Value::Num(60.0), 1), Value::Num(65.0));
        assert_eq!(step_value(k, Value::Num(0.0), -1), Value::Num(0.0));
        let mut t = s.clone();
        t.set("surface_feel", &ini_value(k, Value::Num(0.0))).unwrap();
        assert_eq!(t.surface_feel, 0);
    }

    fn row(key: &str, s: &Settings, lang: Lang, direct: bool) -> Row {
        item_row(item(key).unwrap(), s, lang, direct)
    }

    #[test]
    fn rows_show_labels_values_tones_and_the_restart_hint() {
        let s = Settings::default();
        let r = row("ffb", &s, Lang::En, true);
        assert_eq!((r.label, r.value.as_str(), r.tone), ("Force feedback", "On", Tone::On));
        let r = row("spring", &s, Lang::En, true);
        assert_eq!((r.value.as_str(), r.tone), ("30%", Tone::Plain));
        let d = idx("steer_direct");
        assert_eq!(row("steer_direct", &s, Lang::En, true).hint, ITEMS[d].hint.1);
        // On, but the hook was not installed at start: restart.
        assert_eq!(row("steer_direct", &s, Lang::Fr, false).hint, "redémarrage du jeu nécessaire");
        assert_eq!(row("steer_direct", &s, Lang::En, false).hint, "restart the game to apply");
        // Off: no restart needed to stay off.
        let off = Settings { steer_direct: false, ..Settings::default() };
        let r = row("steer_direct", &off, Lang::En, false);
        assert_eq!((r.hint, r.tone), (ITEMS[d].hint.1, Tone::Off));
        assert_eq!(title(Lang::Fr), "Volant GTA VI");
        assert_eq!(title(Lang::En), "GTA VI Wheel");
        assert_eq!(root_footer(Lang::Fr, settings::VK_HOME), "↑↓ choisir · Entrée/A ouvrir · Origine : fermer");
        assert_eq!(root_footer(Lang::En, Settings::default().menu_key), "↑↓ select · Enter/A open · Home: close");
        assert_eq!(root_footer(Lang::Fr, 0x7B), "↑↓ choisir · Entrée/A ouvrir · F12 : fermer");
        for (name, fr, en) in [("Insert", "Inser", "Insert"), ("End", "Fin", "End"), ("Delete", "Suppr", "Delete"), ("Pause", "Pause", "Pause"), ("F1", "F1", "F1")] {
            let vk = settings::parse_key(name).unwrap();
            assert_eq!((key_name(vk, Lang::Fr), key_name(vk, Lang::En)), (fr.to_owned(), en.to_owned()), "{name}");
        }
    }

    #[test]
    fn a_long_menu_shows_the_rows_around_the_selection() {
        assert_eq!(visible_rows(11, 5, 100_000, 34), (0, 11), "all fit");
        for sel in 0..47 {
            let (a, b) = visible_rows(47, sel, 600, 34);
            assert!(a <= sel && sel < b && b <= 47, "{sel}: {a}..{b}");
            assert_eq!(b - a, 17);
        }
        assert_eq!(visible_rows(47, 0, 600, 34).0, 0);
        assert_eq!(visible_rows(47, 46, 600, 34).1, 47);
        assert_eq!(visible_rows(47, 3, 10, 34), (3, 4), "no room at all: the selected row");
        assert_eq!(visible_rows(0, 0, 600, 34), (0, 0));
    }

    #[test]
    fn language_auto_follows_windows() {
        assert_eq!(resolve_language(Language::Auto, 0x040c), Lang::Fr, "fr-FR");
        assert_eq!(resolve_language(Language::Auto, 0x0c0c), Lang::Fr, "fr-CA");
        assert_eq!(resolve_language(Language::Auto, 0x080c), Lang::Fr, "fr-BE");
        assert_eq!(resolve_language(Language::Auto, 0x0419), Lang::Ru, "ru-RU");
        assert_eq!(resolve_language(Language::Ru, 0x0409), Lang::Ru);
        assert_eq!(resolve_language(Language::Auto, 0x0409), Lang::En);
        assert_eq!(resolve_language(Language::Auto, 0x0407), Lang::En, "de: English");
        assert_eq!(resolve_language(Language::En, 0x040c), Lang::En);
        assert_eq!(resolve_language(Language::Fr, 0x0409), Lang::Fr);
    }

    #[test]
    fn every_text_of_the_menu_is_in_russian() {
        let mut texts = vec![RESTART_HINT.1, title(Lang::En), "button", "released"];
        texts.extend(GROUPS.iter().flat_map(|g| [g.title(Lang::En), g.hint(Lang::En)]));
        texts.extend(ITEMS.iter().flat_map(|i| [i.label.1, i.hint.1]));
        texts.extend(preset::ALL.iter().map(|p| p.label().1));
        texts.extend(TARGETS.iter().flat_map(|t| [t.label().1, t.hints().0 .1, t.hints().1 .1]));
        for t in texts {
            assert!(ru::text(t).is_some(), "no Russian for {t:?} (ru.rs)");
        }
        // What the pages add around them: nothing is left in English.
        let s = Settings::default();
        let pages = [Page::Root, Page::Search, Page::Bind, Page::Category(Group::Controls), Page::Category(Group::Gearbox)];
        for page in pages {
            for query in ["", "zzzz"] {
                for waiting in [None, Some(Target::Gas)] {
                    let m = Menu { open: true, page, query: query.into(), waiting, ..Menu::default() };
                    let all = |lang| {
                        let mut v: Vec<String> = m.rows(&s, lang, true).iter().flat_map(|r| [r.label.to_owned(), r.hint.to_owned()]).collect();
                        v.extend([m.heading(lang), m.footer(lang, s.menu_key)]);
                        v
                    };
                    for (en, ru) in all(Lang::En).iter().zip(all(Lang::Ru)) {
                        assert!(en.is_empty() || *en != ru, "{page:?}: {en:?} is not translated");
                    }
                }
            }
        }
        assert_eq!(display(PCT, Value::Num(35.0), Lang::Ru), "35 %");
        assert_eq!(display(PCT, Value::Bool(true), Lang::Ru), "Вкл.");
        assert_eq!(search("ПРУЖИНУ")[0], idx("tyre_feel"), "the search takes Russian too");
        assert_eq!(search("ПОЛОЖЕНИЕ схватывания")[0], idx("clutch_bite_point"));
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
    fn a_button_that_just_became_left_does_not_clear_its_own_assignment() {
        let s = &mut Settings::default();
        let mut m = Menu { open: true, page: Page::Bind, ..Menu::default() };
        m.waiting = Some(Target::IndicatorLeft);
        m.bound();
        let held = Nav { left: true, ..Nav::default() };
        assert!(m.update(&held, 1000, s).is_empty());
        assert!(m.update(&held, 3000, s).is_empty());
        assert!(m.update(&Nav::default(), 3100, s).is_empty());
        assert!(matches!(m.update(&held, 3200, s).as_slice(), [Event::Clear(_)]));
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

    /// A menu and its settings, pressed one input at a time.
    struct Player {
        m: Menu,
        s: Settings,
        t: u64,
    }

    impl Player {
        fn new() -> Player {
            Player { m: Menu::default(), s: Settings::default(), t: 0 }
        }

        /// One press of `nav`, then a tick with nothing held.
        fn press(&mut self, nav: Nav) -> Vec<Event> {
            self.t += 1000;
            let e = self.m.update(&nav, self.t, &mut self.s);
            self.m.update(&Nav::default(), self.t + 4, &mut self.s);
            e
        }

        fn typed(&mut self, text: &str) {
            self.t += 1000;
            self.m.update_typed(&Nav::default(), text, self.t, &mut self.s);
        }

        fn selected_key(&self) -> &'static str {
            ITEMS[self.m.selected_item().unwrap()].key
        }

        fn enter(&mut self, g: Group) {
            while self.m.selected() != group_index(g) + 1 {
                self.press(DOWN);
            }
            self.press(A);
        }
    }

    const NONE: Nav = Nav { up: false, down: false, left: false, right: false, accept: false, back: false, esc: false, erase: false, key: false, combo: false, pad_combo: false };
    const KEY: Nav = Nav { key: true, ..NONE };
    const UP: Nav = Nav { up: true, ..NONE };
    const DOWN: Nav = Nav { down: true, ..NONE };
    const LEFT: Nav = Nav { left: true, ..NONE };
    const RIGHT: Nav = Nav { right: true, ..NONE };
    const A: Nav = Nav { accept: true, ..NONE };
    const B: Nav = Nav { back: true, ..NONE };
    const ESC: Nav = Nav { esc: true, ..NONE };
    const ERASE: Nav = Nav { erase: true, ..NONE };

    #[test]
    fn the_menu_opens_navigates_changes_and_closes() {
        let mut p = Player::new();
        assert_eq!(p.press(NONE), []);
        assert_eq!(p.press(KEY), [Event::Opened]);
        assert_eq!((p.m.page(), p.m.selected()), (Page::Root, 1), "the root, on the first category");
        assert_eq!(p.press(A), []);
        assert_eq!((p.m.page(), p.m.selected()), (Page::Category(Group::Ffb), 0));
        // Down to spring, right: 30 -> 35.
        p.press(DOWN);
        assert_eq!(p.press(RIGHT), [Event::Changed(1)]);
        assert_eq!(p.s.spring, 35);
        // Held right: fires on the press, at 400 and at 552.
        let t0 = p.t + 1000;
        let changes = (0..=600).step_by(4).filter(|&d| !p.m.update(&RIGHT, t0 + d, &mut p.s).is_empty()).count();
        assert_eq!(changes, 3);
        assert_eq!(p.s.spring, 50);
        p.t = t0 + 1000;
        p.m.update(&NONE, p.t, &mut p.s);
        // Up twice wraps to the category's last item.
        p.press(UP);
        p.press(UP);
        assert_eq!(p.m.selected(), group_items(Group::Ffb).len() - 1);
        // B: back to the root, on that category; B again closes.
        assert_eq!(p.press(B), []);
        assert_eq!((p.m.page(), p.m.selected()), (Page::Root, 1));
        assert_eq!(p.press(B), [Event::Closed]);
        assert!(!p.m.is_open());
        assert_eq!(p.press(B), []);
        p.press(KEY);
        assert_eq!(p.press(KEY), [Event::Closed], "the same key closes");
    }

    #[test]
    fn a_toggle_and_the_end_of_a_range() {
        let mut p = Player::new();
        p.press(KEY);
        p.enter(Group::Gearbox);
        let at = group_items(Group::Gearbox).iter().position(|&n| n == idx("require_clutch")).unwrap();
        while p.m.selected() != at {
            p.press(DOWN);
        }
        assert_eq!(p.press(A), [Event::Changed(idx("require_clutch"))]);
        assert!(p.s.require_clutch);
        let mut p = Player::new();
        p.s.spring = 100;
        p.press(KEY);
        p.press(A);
        p.press(DOWN);
        assert_eq!(p.press(RIGHT), [], "no event, no write");
    }

    #[test]
    fn it_reopens_on_the_category_last_used() {
        let mut p = Player::new();
        p.press(KEY);
        p.enter(Group::Hud);
        p.press(DOWN);
        assert_eq!(p.press(KEY), [Event::Closed]);
        p.press(KEY);
        assert_eq!((p.m.page(), p.m.selected()), (Page::Category(Group::Hud), 1));
        p.press(B);
        assert_eq!((p.m.page(), p.m.selected()), (Page::Root, group_index(Group::Hud) + 1));
        assert_eq!(p.press(ESC), [Event::Closed], "Escape closes from the root");
        p.press(KEY);
        assert_eq!(p.m.page(), Page::Category(Group::Hud));
        p.press(ERASE);
        assert_eq!(p.m.page(), Page::Root, "Backspace goes back");
        assert_eq!(p.press(ERASE), [Event::Closed]);
    }

    #[test]
    fn typing_searches_and_a_result_can_be_changed() {
        let mut p = Player::new();
        p.typed("abc");
        assert!(!p.m.is_open() && p.m.query().is_empty(), "closed: typing does nothing");
        p.press(KEY);
        p.typed(" ");
        assert_eq!(p.m.page(), Page::Root, "a space alone starts nothing");
        p.typed("RAPPÉL au ce");
        assert_eq!((p.m.page(), p.m.query()), (Page::Search, "RAPPÉL au ce"));
        let rows = p.m.rows(&p.s, Lang::Fr, true);
        assert_eq!(rows[0].label, "Rappel au centre");
        assert_eq!(rows[0].sub, Some("Retour de force"));
        assert_eq!(p.press(RIGHT), [Event::Changed(idx("spring"))]);
        assert_eq!(p.s.spring, 35);
        p.press(ERASE);
        assert_eq!(p.m.query(), "RAPPÉL au c");
        assert_eq!(p.press(ESC), [], "Escape leaves the search");
        assert_eq!((p.m.page(), p.m.query()), (Page::Root, ""));
        // From a category, and back to it.
        p.enter(Group::Steering);
        p.typed("z");
        assert_eq!(p.m.page(), Page::Search);
        p.press(ERASE);
        assert_eq!((p.m.page(), p.m.query()), (Page::Search, ""));
        p.press(ERASE);
        assert_eq!(p.m.page(), Page::Category(Group::Steering), "Backspace with nothing left leaves");
    }

    #[test]
    fn held_backspace_deletes_and_never_leaves_the_search() {
        let mut p = Player::new();
        p.press(KEY);
        p.typed("abc");
        let t0 = p.t + 1000;
        for d in (0..=4000).step_by(4) {
            assert_eq!(p.m.update(&ERASE, t0 + d, &mut p.s), []);
        }
        assert_eq!((p.m.page(), p.m.query()), (Page::Search, ""));
    }

    #[test]
    fn the_search_row_opens_an_empty_search_that_b_leaves() {
        let mut p = Player::new();
        p.press(KEY);
        p.press(UP);
        assert_eq!(p.m.selected(), 0);
        p.press(A);
        assert_eq!(p.m.page(), Page::Search);
        assert_eq!(p.m.rows(&p.s, Lang::En, true)[0].label, "Type on the keyboard...");
        assert_eq!(p.press(A), [], "nothing to change");
        p.press(B);
        assert_eq!((p.m.page(), p.m.selected()), (Page::Root, 0));
        p.typed("qqqqxxxx");
        assert_eq!(p.m.rows(&p.s, Lang::En, true)[0].label, "No setting found");
    }

    #[test]
    fn search_ignores_case_and_accents_in_labels_and_hints_of_both_languages() {
        assert_eq!(fold("Démultiplication : ÊTRE, cœur"), "demultiplication   etre  coeur");
        assert_eq!(search(""), Vec::<usize>::new());
        assert_eq!(search("  "), Vec::<usize>::new());
        assert_eq!(search("demultipl")[0], idx("steer_ratio"));
        assert_eq!(search("DÉMULTIPL")[0], idx("steer_ratio"));
        assert!(search("steering ratio").contains(&idx("steer_ratio")), "the English label");
        assert!(search("herbe").contains(&idx("surface_feel")), "the French hint");
        assert!(search("grass").contains(&idx("surface_feel")), "the English hint");
        assert!(search("centre pull").contains(&idx("spring")), "words from anywhere, all of them");
        assert!(search("centre zzzz").is_empty());
        let embrayage = search("embrayage");
        let in_label = embrayage.iter().position(|&n| n == idx("require_clutch")).unwrap();
        let in_hint = embrayage.iter().position(|&n| n == idx("cruise_control")).unwrap();
        assert!(in_label < in_hint, "label matches first");
    }

    #[test]
    fn every_category_lists_its_items_and_controls_ends_with_the_bind_row() {
        let mut p = Player::new();
        p.press(KEY);
        assert_eq!(p.m.rows(&p.s, Lang::En, true).len(), GROUPS.len() + 1);
        for g in GROUPS {
            p.enter(g);
            let rows = p.m.rows(&p.s, Lang::En, true);
            assert_eq!(rows.len(), group_items(g).len() + usize::from(g == Group::Controls), "{g:?}");
            assert_eq!(p.m.heading(Lang::En), g.title(Lang::En));
            if g == Group::Controls {
                assert_eq!(rows.last().unwrap().label, "Assign controls");
            }
            p.press(B);
        }
    }

    #[test]
    fn the_bind_page_asks_clears_cancels_and_goes_back() {
        let mut p = Player::new();
        p.press(KEY);
        p.enter(Group::Controls);
        p.press(UP);
        assert_eq!(p.press(A), []);
        assert!(p.m.binding());
        assert_eq!(p.m.selected(), 0);
        p.typed("abc");
        assert!(p.m.binding(), "no search from the bind page");
        p.press(DOWN);
        assert_eq!(p.press(A), [Event::Bind(Target::Gas)]);
        assert_eq!(p.m.waiting(), Some(Target::Gas));
        // While waiting: navigation does nothing, B gives up and the page stays.
        assert_eq!(p.press(DOWN), []);
        assert_eq!(p.m.selected(), 1);
        assert_eq!(p.press(B), [Event::BindCancelled]);
        assert!(p.m.binding() && p.m.waiting().is_none());
        // The menu key and Escape give up too, without closing.
        p.press(A);
        assert_eq!(p.press(KEY), [Event::BindCancelled]);
        p.press(A);
        assert_eq!(p.press(ESC), [Event::BindCancelled]);
        assert!(p.m.is_open());
        assert_eq!(p.press(LEFT), [Event::Clear(Target::Gas)]);
        p.press(A);
        p.m.bound();
        assert!(p.m.waiting().is_none());
        // B goes back to the category, then the root, then closes.
        assert_eq!(p.press(B), []);
        assert_eq!(p.m.page(), Page::Category(Group::Controls));
        assert_eq!(p.press(B), []);
        assert_eq!(p.press(B), [Event::Closed]);
        assert_eq!(p.s, Settings::default(), "the page itself changes no setting");
    }

    #[test]
    fn keys_are_hidden_while_open_and_until_released_after() {
        let mut k = KeyMask::default();
        let none: Keys = [0; 4];
        assert_eq!(k.update(false, &none), none);
        let m = k.update(true, &none);
        for vk in [b'N', b'W', b'Z', 0x1B, 0x08, 0x0D, 0x20, 0x25, 0x24, 0x60, 0xDE] {
            assert!(has_key(&m, vk), "{vk:#x}");
        }
        for vk in [0x01, 0x10, 0x11, 0x12, 0x79, 0xA0, 0x5B] {
            assert!(!has_key(&m, vk), "{vk:#x}");
        }
        let mut esc = none;
        add_key(&mut esc, 0x1B);
        k.update(true, &esc);
        // Closed by Escape, still held: still hidden; other keys pass.
        let m = k.update(false, &esc);
        assert!(has_key(&m, 0x1B) && !has_key(&m, b'W'));
        assert_eq!(k.update(false, &none), none);
        assert_eq!(k.update(false, &esc), none, "a new press is the game's");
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
        let mut p = Player::new();
        p.press(KEY);
        p.enter(Group::Gearbox);
        assert_eq!(p.selected_key(), "default_mode");
        p.press(LEFT);
        assert_eq!(p.s.default_mode, GearMode::Sequential, "hpattern <- sequential");
        p.press(A);
        assert_eq!(p.s.default_mode, GearMode::HPattern);
        assert_eq!(edits(&p.s, &["default_mode", "spring", "nope"]), [("default_mode", "hpattern".to_owned()), ("spring", "30".to_owned())]);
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
