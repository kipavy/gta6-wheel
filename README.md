# gta6-wheel

Steering wheel support for **GTA VI story mode** on **VODKA**: force feedback,
three pedals, H-shifter with clutch. One DLL, no VODKA fork.

[Download](https://github.com/kipavy/gta6-wheel/releases/latest) · [Changelog](CHANGELOG.md) · [All settings](dist/README.md) · [Français](#français)

<p align="center"><img src="docs/menu.png" alt="In-game settings menu" width="360"></p>

## Features

- **Steering**: direct 1:1, lock adapted to each vehicle, the wheel in the cabin turns with yours.
- **Gearbox**: H-shifter with clutch (stalling, optional bite point and gear grinding), paddles or automatic, on the game's own gearbox.
- **Force feedback**: tyres, road and suspension, surfaces, rain and puddles, impacts, flat tyres, ABS, gear changes, engine, jumps. Driving-feel presets from city car to rally.
- **Your hardware**: pedals, shifter and handbrake on separate USB devices, controls assigned by pressing them, rev LEDs on Logitech and MOZA wheels.
- **Driving assists**: cruise control, speed limiter, launch control, auto-blip, drift counter-steer.
- **HUD** (optional): gear, speed, revs, pedals, force feedback, G-meter.
- **Boats**: steering, waves in the helm, slams, scraping the bottom.
- **In-game menu** (Home) with categories and search, in English, French and Russian, or a `.ini` re-read while you play.
- Stays out of the way on foot, as a passenger, on bikes and in aircraft, and pauses when you pick up a pad.

## Install

1. Download `gta6_wheel.dll` from the [latest release](https://github.com/kipavy/gta6-wheel/releases/latest).
2. Put it in `VODKA\mods`.
3. Start the game and press **Home** for the settings.

Delete the file to uninstall. Axes, buttons and every setting are described in [dist/README.md](dist/README.md).

## Compatibility

- GTA VI Xbox Series build **1.0.2.1** on VODKA, story mode only. You need your own copy of the game.
- Any DirectInput wheel with its driver should work. Developed for a **PXN V99**; most testing so far was done in game
  with a simulated wheel, so force feedback strengths may need tuning on yours. Reports are welcome in the
  [issues](https://github.com/kipavy/gta6-wheel/issues).
- A PlayStation pad is read by VODKA itself and cannot be muted while driving: leave it alone.
- Electric cars have no gearbox; everything else works.

## Development

Build, layout and the in-game test pilot: [docs/development.md](docs/development.md).

## Credits

- [Manual-6](https://github.com/jackonick/Manual-6) by jackonick: gearbox hook and game research (GPL-3.0).
- [wheel-support](https://github.com/ChuangHoward902/wheel-support) by ChuangHoward902: DirectInput force feedback (GPL-3.0).
- VODKA (its GitHub repository is no longer online) and the VIctory family of runtimes; seat detection ported from VODKA (GPL-3.0).
- ikt, *Manual Transmission & Steering Wheel Support* for GTA V, as the model for force feedback.
- [Wheel Bridge](https://github.com/maruyamajin/wheel-bridge) by maruyamajin (GPL-3.0): inspiration for several features (safety, effects, presets, HUD) and the MOZA shift-light protocol; how turbos need exactly full throttle.
- [VISE](https://github.com/letilav0/VISE) by letilav0 (MIT): the address of the game's turn-signal function.
- [WheelFFB](https://github.com/gorys4121/Larp-FFB-mod) by gorys4121: inspiration for several features (ABS pulse, driving assists, clutch bite point, HUD).

## Support

Enjoying the mod? A coffee helps keep it going:

<a href="https://ko-fi.com/kipavy"><img src="https://ko-fi.com/img/githubbutton_sm.svg" alt="Support on Ko-fi"></a>

## License

GPL-3.0-or-later.

---

## Français

Mod volant pour **GTA VI (mode histoire)** sur VODKA : retour de force, trois pédales, levier en H avec embrayage.
Une seule DLL.

- **Direction** 1:1, braquage adapté à chaque véhicule, le volant de l'habitacle tourne avec le vôtre.
- **Boîte** : levier en H avec embrayage (calage, point de patinage et craquement en option), palettes ou automatique.
- **Retour de force** : pneus, route et suspension, terrains, pluie et flaques, chocs, crevaisons, ABS, passages de vitesse, moteur, sauts. Ressentis de la citadine au rallye.
- **Votre matériel** : pédalier, levier et frein à main en USB séparés, assignation en appuyant dessus, LED de régime Logitech et MOZA.
- **Aides à la conduite** : régulateur, limiteur, launch control, coup de gaz au rétrogradage, contre-braquage.
- **Affichage** (en option) : rapport, vitesse, compte-tours, pédales, retour de force, G.
- **Bateaux** : direction, houle dans la barre, retombées, coque qui racle le fond.
- **Menu en jeu** (touche Origine) par catégories avec recherche, ou un fichier `.ini` relu pendant que vous jouez.

**Installer** : mettez `gta6_wheel.dll` ([dernière release](https://github.com/kipavy/gta6-wheel/releases/latest)) dans
`VODKA\mods`, lancez le jeu, touche **Origine** pour les réglages. Tous les réglages :
[dist/README.md](dist/README.md#réglages-gta6_wheelini).

Il faut votre propre copie du jeu (Xbox Series 1.0.2.1). Conçu pour un PXN V99 ; les dosages du retour de force sont
encore à affiner sur de vrais volants.
