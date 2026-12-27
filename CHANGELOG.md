# Changelog

The single source of the release notes: each `v*` tag publishes the section of the same name below as its GitHub
release notes (the release fails if the section is missing). French first, then English.

## v0.9.1 — 2026-12-27

**Français**
- **Turbos** : la pédale de gaz compte comme plein gaz dès 90 % de sa course. Le turbo du jeu ne monte en pression qu'à exactement plein gaz, et beaucoup de pédales s'arrêtent juste avant. Réglage `full_throttle` (100 = toute la course).
- **Comodo de clignotants qui reste en place** : sa position règle directement le clignotant du jeu. Si le jeu l'a déjà coupé après un virage, revenir au centre ne le rallume plus. Pas encore essayé en jeu. (#37)
- Un frein à main branché à part ne compte plus comme à moitié tiré tant que vous n'y avez pas touché.

**English**
- **Turbos**: the throttle pedal counts as full from 90% of its travel. The game's turbos build boost only at exactly full throttle, and many pedals stop just short of it. Setting `full_throttle` (100 = the whole travel).
- **Turn-signal stalk that stays in place**: its position now sets the game's signal directly. If the game already turned it off after a corner, bringing the stalk back to the centre no longer turns it on again. Not tried in game yet. (#37)
- A handbrake on its own USB port no longer counts as half pulled until you first touch it.

## v0.9.0 — 2026-12-27

**Français**
- **Pédales sans effet à côté d'un autre mod** : quand un autre mod (un `dxgi.dll` par exemple) passe lui aussi par SDL, le volant est maintenant présenté au jeu. Avant, seule la direction marchait. (#35)
- Un pédalier branché à part ne compte plus comme à moitié enfoncé tant que vous n'y avez pas touché.
- **Hors VODKA** (LarpMoreBetter) : en conduisant, vos manettes donnent aussi les valeurs du volant, quel que soit l'emplacement que le jeu suit. Pas encore essayé en jeu. (#38)
- `pad_mute = 0` : vos manettes ne sont plus coupées pendant que le volant conduit, pour un pédalier fusionné dans une manette virtuelle. (#38)
- **Comodo de clignotants** branché à part, à assigner dans le menu, y compris ceux qui restent en place (gauche, droite, centre). Réglages `indicator_*`. (#37)
- Menu en **russe** : automatique si Windows est en russe, ou `language = ru`. (#36)

**English**
- **Pedals with no effect next to another mod**: when another mod (a `dxgi.dll` for instance) goes through SDL too, the wheel is now presented to the game. Only the steering worked before. (#35)
- Pedals on their own USB port no longer count as half pressed until you first touch them.
- **Not on VODKA** (LarpMoreBetter): while you drive, your pads also give the wheel's values, whichever slot the game follows. Not tried in game yet. (#38)
- `pad_mute = 0`: your pads are no longer muted while the wheel drives, for pedals merged into a virtual pad. (#38)
- **Turn-signal stalk** on its own USB port, assigned in the menu, including one that stays in place (left, right, centre). Settings `indicator_*`. (#37)
- Menu in **Russian**: automatic when Windows is in Russian, or `language = ru`. (#36)

## v0.8.4 — 2026-12-17

- **Roue libre** : au point mort ou embrayage enfoncé, la voiture roule librement, en pente aussi (avant, le jeu la freinait tout seul). Réglage `freewheel`.
- **Ralenti en 1re** : embrayage relâché doucement en 1re ou en marche arrière, la voiture avance seule ; lâché d’un coup, ça cale. Les rapports suivants tirent aussi au ralenti, avec du frein moteur pied levé. Réglage `creep`.

---

- **Freewheel**: in neutral or with the clutch pressed, the car rolls freely, down a slope too (the game used to brake it on its own). Setting `freewheel`.
- **Idle creep**: let the clutch out slowly in 1st or reverse and the car creeps on its own; let it out at once and it stalls. The higher gears idle along too, with engine braking off the throttle. Setting `creep`.

## v0.8.3 — 2026-12-17

**Français**
- Clignotants dans « Assigner les commandes » : mettez-les sur les boutons du volant que vous voulez.

**English**
- Turn signals in "Assign controls": put them on any buttons of your wheel.

## v0.8.2 — 2026-12-17

**Français**
- Le menu en jeu s'affiche en haut à gauche (il était centré en hauteur).

**English**
- The in-game menu shows at the top left (it was vertically centred).

## v0.8.1 — 2026-12-17

**Français**
- Corrige un crash du jeu à l'ouverture du menu en jeu (0.8.0).

**English**
- Fixes a game crash when opening the in-game menu (0.8.0).

## v0.8.0 — 2026-12-17

**Français**
- Retour de force : la texture de la route (grain et chocs sourds) a sa propre vibration et n'est plus masquée par les
  autres (vibrations du jeu, ABS, moteur...). Si le volant refuse un deuxième effet, elle reste mélangée comme avant.
- Menu en jeu rangé par catégories, avec une recherche : tapez au clavier, menu ouvert, pour trouver un réglage par son
  nom ou sa description (français ou anglais, sans accents). Le menu se rouvre sur la dernière catégorie utilisée, et
  menu ouvert les touches du clavier n'arrivent plus au jeu.
- Réglages par défaut par volant : un Logitech G920 reçoit ses axes de pédales (`gas = Y-`, `brake = Rz-`,
  `clutch = Slider0-`) la première fois qu'il est détecté. Seulement si les axes n'ont jamais été modifiés ;
  `wheel_profile = 0` pour l'enlever.
- Ressentis de conduite (`feel_preset`, aussi dans le menu en jeu) : sport, drift, citadine, muscle car, supercar, rallye,
  SUV. Ils modulent vos propres réglages sans les modifier.
- Retour de force : le volant tremble quand le moteur broute avant de caler et pulse avec le démarreur (`stall_feel`) ;
  volant léger quand la voiture est en l'air et choc sourd à la retombée (`air_feel`).
- Retour de force : pulsation de l'ABS au freinage appuyé (`abs_feel`), coup bref au passage d'une vitesse (`shift_feel`),
  et vibration du moteur selon le régime (`engine_feel`, légère par défaut : 15).
- Options de retour de force : les forces les plus fortes sont compressées au lieu d'être écrêtées (`soft_clip`, activé
  par défaut) ; `ffb_invert` (volant qui joue les forces à l'envers) et `min_force` (volants à courroie ou engrenages)
  sont désactivés par défaut.
- Sécurité du retour de force : les forces montent en une seconde quand on prend le volant (`ffb_fade_in`), et une garde
  coupe 2 s une force qui fait filer le volant loin du centre (`ffb_guard`). Le menu en jeu défile quand il ne tient pas
  à l'écran.
- Périphériques séparés : pédalier, levier en H et frein à main peuvent être branchés chacun sur son propre port USB
  (`pedals_device`, `shifter_device`, `handbrake_device`), avec un frein à main analogique (`handbrake`,
  `handbrake_threshold`, `handbrake_button`). Rien ne change sans ces clés.
- Assignation en jeu : « Assigner les commandes », en bas du menu. Choisir une commande, A, puis bouger l'axe ou appuyer
  sur le bouton : le périphérique et l'axe (ou le bouton) sont écrits dans le `.ini`.
- Relais manette : prendre une manette en conduisant (gâchette ou stick gauche) met le volant en pause (ni direction, ni
  pédales, ni forces) ; tourner le volant, appuyer sur une pédale ou un bouton du volant le reprend. `pad_takeover = 0`
  ou le menu pour l'enlever. Une manette PlayStation lue par VODKA lui-même n'est pas détectée.
- Aides à la conduite (menu en jeu, catégorie « Aides à la conduite ») : régulateur de vitesse, limiteur de vitesse et
  départ lancé, sans effet tant qu'aucun bouton ne leur est donné dans l'ini (`cruise_button`, `limiter_button`,
  `launch_button`) ; coup de gaz au rétrogradage, coupure des gaz en montant un rapport et aide au contre-braquage,
  désactivés par défaut.
- Embrayage : point de patinage progressif, réglable (`clutch_bite`, expérimental), et craquement des vitesses passées
  sans débrayer en grille en H (`gear_grind`). Les deux sont désactivés par défaut et dans le menu en jeu.
- Affichage de conduite, désactivé par défaut (`hud = 1` ou le menu en jeu) : rapport, vitesse (km/h ou mph), compte-tours
  avec témoin de passage, pédales, force envoyée au volant avec saturation, G-mètre.
- LED de régime sur le volant, désactivées par défaut (`shift_leds = 1` ou le menu en jeu) : Logitech G27, G29, G923 et
  bases MOZA (Pit House fermé).

**English**
- Force feedback: the road texture (grain and thuds) has its own vibration and is no longer masked by the others
  (game rumble, ABS, engine...). If the wheel refuses a second effect, it stays mixed in as before.
- The in-game menu is in categories, with a search: type on the keyboard while it is open to find a setting by its name
  or description (French or English, accents ignored). It reopens on the category last used, and while it is open the
  keyboard keys no longer reach the game.
- Per-wheel default settings: a Logitech G920 gets its pedal axes (`gas = Y-`, `brake = Rz-`, `clutch = Slider0-`) the
  first time it is detected. Only if the axes were never changed; `wheel_profile = 0` turns this off.
- Driving-feel presets (`feel_preset`, also in the in-game menu): sport, drift, city, muscle, supercar, rally, SUV. They
  scale your own settings without changing them.
- Force feedback: a shudder as the engine lugs before a stall and a pulse with the starter (`stall_feel`); a light wheel
  while the car is in the air and a thump when it lands (`air_feel`).
- Force feedback: an ABS pulse under hard braking (`abs_feel`), a kick on gear changes (`shift_feel`), and the engine's
  vibration with the revs (`engine_feel`, light by default: 15).
- Force-feedback options: the strongest forces are compressed instead of clipped (`soft_clip`, on by default);
  `ffb_invert` (a wheel that plays the forces backwards) and `min_force` (belt and gear wheels) are off by default.
- Force-feedback safety: the forces come in over a second when you take the wheel (`ffb_fade_in`), and a guard cuts for
  2 s a force that spins the wheel away from the centre (`ffb_guard`). The in-game menu scrolls when it does not fit.
- Separate devices: pedals, an H-shifter and a handbrake can each be on their own USB port (`pedals_device`,
  `shifter_device`, `handbrake_device`), with an analog handbrake (`handbrake`, `handbrake_threshold`,
  `handbrake_button`). Nothing changes without these keys.
- Press-to-bind: "Assign controls", at the bottom of the in-game menu. Pick a control, press A, then move the axis or
  press the button: the device and the axis (or button) are written to the `.ini`.
- Gamepad takeover: picking up a gamepad while driving (a trigger or the left stick) pauses the wheel (no steering,
  pedals or forces); turning the wheel, pressing a pedal or a wheel button takes over again. `pad_takeover = 0` or the
  menu to turn it off. A PlayStation pad read by VODKA itself is not detected.
- Driving assists (in-game menu, "Driving assists"): cruise control, speed limiter and launch control, which do nothing
  until you bind their buttons in the ini (`cruise_button`, `limiter_button`, `launch_button`); auto-blip on a
  downshift, throttle cut on an upshift and drift counter-steer, off by default.
- Clutch: an adjustable progressive bite point (`clutch_bite`, experimental), and gear grinding when the H-shifter goes
  into gear without the clutch (`gear_grind`). Both off by default, both in the in-game menu.
- Driving HUD, off by default (`hud = 1` or the in-game menu): gear, speed (km/h or mph), revs with a shift light,
  pedals, the force sent to the wheel with clipping, a G-meter.
- Rev shift LEDs on the wheel, off by default (`shift_leds = 1` or the in-game menu): Logitech G27, G29, G923 and MOZA
  bases (Pit House closed).

## v0.7.0 — 2026-12-17

**Français**
- Bateaux : le volant barre les bateaux (accélérateur = en avant, frein = en arrière). `boats = 0` pour revenir à la
  manette / au clavier seulement.
- Retour de force en bateau : la houle dans la barre, une claque quand la coque retombe, la barre qui devient légère en
  l'air, un grondement quand la coque racle le fond, et les chocs comme en voiture. Réglage `boat_feel` (60 par défaut,
  0 = désactivé), aussi dans le menu en jeu.
- Mesuré et essayé en jeu sur un Como ; les dosages n'ont pas encore été essayés sur un vrai volant.

**English**
- Boats: the wheel steers them (throttle = ahead, brake = astern). `boats = 0` for pad / keyboard only.
- Force feedback in a boat: the swell in the helm, a slam when the hull lands, a light helm in the air, a rumble when
  the hull scrapes the bottom, and impacts as in a car. Setting `boat_feel` (60 by default, 0 = off), also in the
  in-game menu.
- Measured and tried in game on a Como; the strengths have not been tried on a real wheel yet.

## v0.6.0 — 2026-12-17

**Français**
- Calage (levier en H) : lâcher l'embrayage sans assez de gaz, ou freiner jusqu'à l'arrêt en prise sans débrayer, fait
  caler le moteur. Pour redémarrer : embrayage enfoncé (ou point mort) et un peu de gaz. Activé par défaut ; `stall = 0`
  ou le menu en jeu pour l'enlever.
- Météo dans le retour de force : volant plus léger sur route mouillée ; une roue avant dans une flaque ou dans l'eau
  fait tirer de son côté, et ça vibre. Réglage `weather_feel` (60 par défaut, 0 = désactivé), aussi dans le menu.
- Expérimental : roue arrachée (tire de son côté si elle est à l'avant, et ça secoue). Pas encore vu en jeu.
- Les dosages n'ont pas encore été essayés sur un vrai volant : retours bienvenus.

**English**
- Engine stall (H-pattern): letting the clutch out without enough throttle, or braking to a stop in gear without
  declutching, stalls the engine. Restart with the clutch in (or neutral) and a touch of throttle. On by default;
  `stall = 0` or the in-game menu to turn it off.
- Weather in the force feedback: a lighter wheel on a wet road; a front wheel in a puddle or in water tugs to its side,
  with a shake. Setting `weather_feel` (60 by default, 0 = off), also in the menu.
- Experimental: torn-off wheels (a pull to its side at the front, and a shake). Not seen in game yet.
- The strengths have not been tried on a real wheel yet: feedback welcome.

## v0.5.1 — 2026-12-16

**Français**
- Corrigé : à l'arrêt, garder le frein enfoncé faisait faire un doigt d'honneur au personnage. Pour tenir la voiture,
  la mod appuyait sur RB (le frein à main de GTA V) ; dans GTA VI le frein à main est A (X sur PlayStation) et RB, à
  l'arrêt, est un geste. La mod appuie maintenant sur A.
- Point mort aux palettes (mode séquentiel) : 1 ↔ N ↔ R. Palette « descendre » depuis la 1re = point mort (à toute
  vitesse), encore une fois à l'arrêt = marche arrière ; « monter » depuis R = point mort, puis la 1re. Depuis le point
  mort en roulant, « monter » prend le plus petit rapport que la vitesse permet.

**English**
- Fixed: holding the brake at a stop made the character flip the bird. To hold the car the mod pressed RB (GTA V's
  handbrake); in GTA VI the handbrake is A (X on PlayStation) and RB in a stopped car is a gesture. The mod now presses
  A.
- Neutral on the paddles (sequential mode): 1 ↔ N ↔ R. Paddle down from 1st = neutral (at any speed), once more at a
  stop = reverse; up from R = neutral, then 1st. Up from neutral while rolling engages the lowest gear the speed
  allows.
## v0.5.0 — 2026-12-16

**Français**
- Volant de l'habitacle : le volant affiché dans la voiture tourne avec le vôtre, degré pour degré (volant de 900° :
  jusqu'à 450° de chaque côté), selon `wheel_range_deg`. Activé par défaut ; `wheel_anim = 0` rend l'animation
  d'origine du jeu. Seulement sur le build du jeu connu : sur un autre, la mod vérifie le code et laisse l'animation du
  jeu.
- Limite connue : les mains du conducteur restent accrochées à la jante, donc au-delà d'environ 135° ses bras se
  tordent. Le jeu n'a pas d'animation où le personnage reprend le volant ; c'est en cours de recherche.

**English**
- Cabin steering wheel: the wheel drawn in the car turns with yours, degree for degree (a 900° wheel: up to 450° each
  way), following `wheel_range_deg`. On by default; `wheel_anim = 0` gives back the game's own animation. Only on the
  known game build: on another one the mod checks the code and leaves the game's animation.
- Known limit: the driver's hands stay attached to the rim, so past about 135° the arms twist. The game has no
  hand-over-hand animation; this is being researched.
## v0.4.1 — 2026-12-16

**Français**
- Corrigé : la fenêtre du jeu n'était pas trouvée quand elle ne s'appelle pas `larp` (vu sous VODKA 0.7.1, fenêtre
  `sgaWindowClass`). Le volant ne répondait pas et le menu (Origine) ne s'ouvrait pas. La mod prend maintenant la plus
  grande fenêtre visible du jeu.
- Lien Ko-fi dans le README.

**English**
- Fixed: the game window was not found when it is not named `larp` (seen on VODKA 0.7.1, window `sgaWindowClass`):
  no wheel input and no menu (Home). The mod now falls back to the game's largest visible window.
- Ko-fi link in the README.

## v0.4.0 — 2026-12-16

**Français**
- Ressenti de la route (`road_feel`, 0 à 2, 1 par défaut ; menu, rubrique Pneus et route) : bosses et bordures d'après
  la suspension du jeu (coup de volant du côté de la roue), grain de l'asphalte et de chaque terrain hors route.
- Faux volant au clavier : U accélérer, N freiner, Y / O tourner.

**English**
- Road feel (`road_feel`, 0 to 2, default 1; menu, Tyres & road): bumps and kerbs from the game's suspension (a kick on
  the wheel's side), the grain of asphalt and of each surface off the road.
- Fake wheel on the keyboard: U gas, N brake, Y / O steer.

## v0.3.0 — 2026-12-14

**Français**
- Retour de force des pneus : couple d'auto-alignement (volant plus léger quand l'avant glisse), texture hors route,
  crevaisons (le volant tire et vibre), patinage. Nouvelle rubrique « Pneus et route » dans le menu.

**English**
- Tyre force feedback: self-aligning torque (lighter when the front slides), off-road texture, flat tyres (the wheel
  pulls and shakes), wheelspin. New "Tyres & road" menu section.

## v0.2.1 — 2026-12-14

**Français**
- Menu de réglages en jeu (touche Origine, ou Select + Start), en français et en anglais ; il écrit le `.ini`.
- Corrigé : dans une voiture volée, le stick restait bloqué (détection de la conduite automatique du jeu).

**English**
- In-game settings menu (Home key, or View + Menu), in French and English; it writes the `.ini`.
- Fixed: a dead stick in stolen cars (the game's auto-drive detection).

## v0.2.0 — 2026-12-14

**Français**
- Direction 1:1 par défaut (`steer_direct = 1`) : les roues suivent exactement le volant, sans lissage du jeu.
- Braquage par véhicule, volant plus lourd selon la masse, chocs directionnels (aussi en passager), ralentis du jeu
  gérés, conduite automatique du jeu gérée, manettes via SDL3.

**English**
- Direct 1:1 steering by default (`steer_direct = 1`): the road wheels follow the wheel exactly, no game smoothing.
- Per-vehicle steering lock, a heavier wheel for heavier vehicles, directional impacts (also as a passenger), the
  game's slow motion and auto-drive handled, pads through SDL3.

## v0.1.0-probe — 2026-12-14

**Français**
- Version sonde : identifie le volant (axes et boutons dans le journal) ; la voiture reste au point mort.

**English**
- Probe build: identifies the wheel (axes and buttons in the log); the car stays in neutral.
