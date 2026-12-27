# gta6-wheel (français)

Mod volant pour **GTA VI, mode histoire**, sur **VODKA** : direction lue directement sur le volant (sans zone morte),
trois pédales, levier en H avec embrayage, palettes, retour de force. Un seul fichier à copier.

> Version de test. Seule version du jeu prise en charge : Xbox Series 1.0.2.1. Mode histoire uniquement, jamais en
> ligne. Il faut votre propre copie du jeu.

## Ce que ça fait

- Direction sans zone morte, rotation du volant réglable (900° par défaut), trois pédales analogiques.
- Boîte du jeu pilotée par le mod : levier en H + embrayage, séquentiel (palettes) ou automatique.
- En boîte manuelle, les pédales suivent la vitesse engagée : en marche arrière, l'accélérateur fait reculer ; freiner
  jusqu'à l'arrêt n'enclenche jamais la marche arrière du jeu ; à l'arrêt, le frein tient la voiture avec le frein à
  main (pente, feu rouge) jusqu'à ce que vous relâchiez le frein ou accélériez.
- Retour de force : rappel au centre selon la vitesse, amortissement, vibrations sur les chocs et les bordures ;
  ressenti des pneus (le volant s'allège quand l'avant glisse), texture hors de la route, crevaisons (catégorie « Route
  et pneus » du menu).
- Le volant n'est actif que lorsque vous êtes assis **au volant** d'une voiture, camionnette, camion, bus ou quad. À
  pied, en passager, en moto ou en avion, il n'envoie rien et la manette / le clavier fonctionnent comme
  d'habitude (en passager, seuls les chocs se ressentent : `passenger_impacts`).
- Les voitures électriques sont gérées (direction, pédales, retour de force) mais n'ont pas de boîte.

## Menu

![Menu](https://raw.githubusercontent.com/kipavy/gta6-wheel/main/docs/menu.png)

Appuyez sur **Origine** (`menu_key`, touche Home), maintenez **Affichage + Menu** une demi-seconde sur une manette
Xbox, ou appuyez sur les boutons du volant de `menu_combo` pour ouvrir le menu en jeu ; la même chose le ferme.
Les réglages sont rangés par catégorie (retour de force, route et pneus, chocs, direction, boîte et embrayage, aides à
la conduite, affichage et LED, commandes et périphériques). Haut/bas (flèches, croix ou chapeau du volant) choisissent,
**A** ou **Entrée** ouvre une catégorie, **B**, **Échap** ou **Retour arrière** revient (et ferme depuis la première
page). Dans une catégorie, gauche/droite changent le réglage (maintenir pour répéter), **A** ou **Entrée** bascule. Le
menu se rouvre sur la dernière catégorie utilisée.

**Recherche** : menu ouvert, tapez au clavier (« frein », « grass »...) pour filtrer tous les réglages par nom et
description, en français, en anglais ou en russe, sans tenir compte des accents ni des majuscules. Retour arrière efface, Échap
quitte la recherche. À la manette ou au volant seuls, passez par les catégories.

Chaque changement est écrit dans `gta6_wheel.ini` et appliqué en moins d'une
seconde, comme si vous aviez modifié le fichier. Menu ouvert, la croix, A, B, Affichage et Menu (et le chapeau du
volant et ses boutons associés à ceux-ci) n'arrivent pas au jeu ; direction et pédales continuent de marcher. Les touches
du clavier non plus (sauf Maj, Ctrl, Alt et F1 à F12). Si le mod n'arrive pas à les cacher au jeu (voir le journal), la
recherche, Échap et Retour arrière sont désactivés.

### Assigner les commandes

Les trois dernières lignes sont les **clignotants** : le jeu les a sur croix gauche et droite, un bouton du volant assigné là est ajouté à `buttons` (le chapeau du volant fait déjà office de croix). Un comodo branché à part marche aussi (`indicator_device`). S'il reste en place une fois poussé, assignez gauche, droite, puis « Clignotant : centre » : poussez-le d'un côté et ramenez-le au centre.

Dans « Commandes et périphériques », dernière ligne « Assigner les commandes » (**A**) : choisissez une commande, **A**, puis bougez-la (volant vers
la droite, pédale à fond, frein à main tiré, vitesse engagée, palette pressée). Le périphérique et l'axe ou le bouton
sont écrits dans `gta6_wheel.ini`. **Gauche** efface l'assignation, **B** revient aux réglages ; pendant l'attente, la
touche du menu ou B sur une manette annule. Les trois pédales partagent un périphérique, les vitesses aussi. Faites-le
voiture à l'arrêt.

## Installation

1. Copiez `gta6_wheel.dll` dans le dossier `VODKA\mods`.
2. Volant en **mode PC**, pilote PXN PC installé, volant branché **avant** de lancer VODKA.
3. Lancez le jeu. Au premier démarrage le mod écrit `gta6_wheel.ini` (réglages par défaut) à côté de la DLL, ainsi que
   `gta6_wheel.log` (journal, vidé à chaque démarrage).
4. Les réglages sont relus pendant que vous jouez : enregistrez le `.ini`, c'est appliqué en une demi-seconde. Une
   valeur invalide garde la valeur par défaut et laisse un avertissement dans le journal.

Le mod reconnaît votre voiture dès que vous montez dedans : il suit le lien exact entre le véhicule et sa boîte de
vitesses dans la mémoire du jeu (rien à faire, aucune autre voiture n'est touchée). Repli, seulement si ce lien échoue
(autre version du jeu) : la voiture est reconnue à son accélérateur après un instant de gaz partiel ; d'ici là elle
reste d'origine. À l'arrêt, la voiture reste contrôlée tant que vous êtes au volant : le jeu met sa boîte en veille
(le journal dit `car parked`), elle reprend dès que la voiture repart (`car awake`).

**Désinstallation** : supprimez `gta6_wheel.dll` et `gta6_wheel.ini` (et `gta6_wheel.log`, ainsi que le dossier vide
`gta6_wheel_nosdl`).

## Mode sonde (pour configurer un volant)

Mettez `probe = 1` dans la section `[debug]` du `.ini`, lancez le jeu, puis bougez chaque commande l'une après l'autre,
en attendant 2 secondes entre deux : volant de butée à butée, chaque pédale à fond, chaque position du levier
(R, 1 à 6), les deux palettes, chaque bouton. Envoyez ensuite `gta6_wheel.log`. (`probe_env = 1` est un journal
d'environnement réservé au développement.) La voiture reste au point mort dans cette version, c'est normal ; ne
cherchez pas à rouler.

## Réglages (`gta6_wheel.ini`)

Pour commencer, ne touchez qu'à `probe` ; le reste a des valeurs par défaut.

| Clé | Défaut | Rôle |
|---|---|---|
| `device` | vide | Nom (ou morceau du nom) du volant ; vide = premier périphérique à retour de force qui n'est pas une manette Xbox |
| `wheel_range_deg` | 900 | Rotation totale du volant, en degrés (90 à 2520) |
| `steer_lock_deg` | 225 | Degrés de volant (de chaque côté) qui donnent le braquage maximal du jeu (10 à 1260) ; utilisé seulement avec `steer_ratio = 0` ou sans voiture liée (dans une voiture liée sans braquage valide, `steer_lock_default_deg` s'applique) |
| `anti_deadzone` | 0.20 | 0 à 0.6 : saute la zone morte de direction du jeu |
| `center_deadband_deg` | 0.5 | 0 à 5 : degrés autour du centre sans direction (masque le bruit du codeur) |
| `steer_ratio` | 15 | Braquage par véhicule (vrai volant) : le braquage maximal du jeu arrive à (braquage du véhicule × `steer_ratio`) degrés de volant de chaque côté, comme une vraie voiture, au moins 90 et au plus la moitié de `wheel_range_deg` (avec 900°, la plupart des voitures saturent à ±450°) ; au-delà le volant sature et le retour de force durcit (butée). 0 à 40 ; 0 = désactivé (`steer_lock_deg` pour tous) |
| `steer_ratio_heavy` | 22 | 1 à 40 : rapport pour les véhicules de `heavy_kg` et plus (vrai volant, dès que la masse du véhicule est lue ; avant, `steer_ratio`) |
| `heavy_kg` | 3500 | 500 à 100000 : masse (kg) à partir de laquelle `steer_ratio_heavy` s'applique (un bus de 10 t en relève, une voiture de 1,5 à 2,2 t non) |
| `steer_lock_default_deg` | 40 | 10 à 80 : braquage (degrés) utilisé dans une voiture liée quand la valeur lue dans le jeu est illisible ou hors plage |
| `speed_steer_reduction` | 1 | 1 : la réduction de direction du jeu avec la vitesse reste d'origine. 0 : supprimée pour votre voiture seulement (pas encore active dans cette version : acceptée, journalisée, sans effet) |
| `steer_direct` | 1 | steer_direct = 1 (par défaut) : les roues suivent exactement le volant (sans le lissage ni la réduction de direction du jeu avec la vitesse). Demande le braquage par véhicule (`steer_ratio` > 0). Mettre 0 pour la direction d'origine du jeu (plus douce à haute vitesse). Lu au démarrage : relancer le jeu après l'avoir modifié |
| `wheel_anim` | 1 | 1 (par défaut) : le volant affiché dans l'habitacle tourne avec le vôtre, degré pour degré (volant de 900° : jusqu'à 450° de chaque côté). 0 : l'animation d'origine du jeu (elle tourne beaucoup moins). Lu au démarrage pour l'activer : relancer le jeu |
| `steer` | X | Axe de direction : X Y Z Rx Ry Rz Slider0 Slider1 None ; un `-` final inverse (ex. `Rz-`) |
| `gas` | Y | Axe de l'accélérateur |
| `brake` | Rz | Axe du frein |
| `clutch` | Slider0 | Axe de l'embrayage |
| `pedals_device` | vide | Pédalier branché à part : nom (ou morceau du nom) du périphérique, ou `VID_xxxx&PID_xxxx` ; `gas`, `brake` et `clutch` y sont lus. Vide = le volant. `probe = 1` liste les périphériques branchés dans le journal |
| `shifter_device` | vide | Levier en H branché à part (même écriture) : les boutons de `shifter` y sont lus ; les palettes et les autres boutons restent ceux du volant. Vide = le volant |
| `handbrake_device` | vide | Frein à main branché à part (même écriture) : `handbrake` et `handbrake_button` y sont lus. Vide = le volant |
| `handbrake` | None | Axe d'un frein à main analogique (mêmes noms que `steer`, `-` inverse) ; `None` = pas d'axe. Tiré au-delà de `handbrake_threshold`, il serre le frein à main du jeu (tout ou rien) |
| `handbrake_threshold` | 0.5 | 0.1 à 0.95 : course à partir de laquelle le frein à main est serré |
| `handbrake_button` | 0 | Bouton d'un frein à main numérique sur `handbrake_device` (0 = aucun) |
| `indicator_device` | vide | Comodo de clignotants branché à part (même écriture) : `indicator_left`, `indicator_right` et `indicator_neutral` y sont lus. Vide = le volant |
| `indicator_left` | 0 | Bouton du comodo pour le clignotant gauche (0 = aucun ; sur le volant, le bouton `LEFT` de `buttons` suffit) |
| `indicator_right` | 0 | Bouton du comodo pour le clignotant droit (0 = aucun ; sur le volant, le bouton `RIGHT` de `buttons` suffit) |
| `indicator_neutral` | 0 | Pour un comodo qui reste en place : le bouton de sa position centrale, ou `release` s'il n'en a pas (le bouton du côté est simplement relâché). Le pousser allume le clignotant du jeu, le ramener au centre l'éteint. 0 = comodo à rappel : chaque poussée est un appui |
| `wheel_profile` | 1 | 1 : un volant connu (Logitech G920) reçoit ses axes `gas`, `brake` et `clutch` (`Y-`, `Rz-`, `Slider0-`), écrits dans le `.ini` la première fois qu'il est trouvé, seulement si `steer`, `gas`, `brake` et `clutch` sont encore ceux par défaut et `pedals_device` vide ; la clé passe ensuite à 0. 0 = jamais. Après un changement de volant, réassigner les pédales |
| `pedal_deadzone` | 0.03 | 0 à 0.3 : zone morte au repos des pédales (bruit des capteurs à effet Hall) |
| `full_throttle` | 90 | 50 à 100 : course de la pédale de gaz (en %) qui compte comme plein gaz. Dans le jeu, un turbo ne monte en pression qu'à exactement plein gaz, et beaucoup de pédales s'arrêtent juste avant. 100 = toute la course |
| `clutch_threshold` | 0.6 | 0.1 à 0.95 : enfoncement de l'embrayage à partir duquel le moteur est libéré |
| `shifter` | 0,0,0,0,0,0,0 | Boutons du volant pour R,1,2,3,4,5,6 (0 = aucun) |
| `paddle_up` | 0 | Bouton de la palette « monter » (0 = aucun) |
| `paddle_down` | 0 | Bouton de la palette « descendre » (0 = aucun) |
| `mode_combo` | vide | Boutons pressés ensemble pour changer de mode de boîte (vide = désactivé) |
| `default_mode` | hpattern | Mode au démarrage : `automatic`, `sequential` ou `hpattern` |
| `require_clutch` | 0 | 1 : pas d'embrayage, pas de vitesse |
| `freewheel` | 1 | 1 : modes manuels, au point mort ou embrayage enfoncé la voiture roule librement (en pente aussi) au lieu d'être freinée par le jeu |
| `creep` | 1 | 1 : grille en H, embrayage lâché doucement en 1re ou marche arrière la voiture avance seule au ralenti ; lâché d'un coup, ça cale. Dans les rapports suivants le moteur tire au ralenti, avec un frein moteur pied levé |
| `stall` | 1 | 1 : grille en H, le moteur cale si tu lâches l'embrayage sans assez de gaz ou si tu freines jusqu'à l'arrêt en prise. Pour redémarrer : embrayage (ou point mort) + un coup de gaz |
| `cruise_control` | 1 | 1 : régulateur de vitesse, sans effet tant que `cruise_button` vaut 0. `cruise_button` à partir de 20 km/h tient la vitesse du moment ; le même bouton, le frein, l'embrayage, le point mort, quitter le siège, la pause ou la conduite auto du jeu l'annulent. Faux volant : touche J |
| `cruise_button` | 0 | Bouton du volant du régulateur (0 = aucun) |
| `speed_limiter` | 1 | 1 : limiteur de vitesse, sans effet tant que `limiter_button` vaut 0. `limiter_button` plafonne les gaz à la vitesse du moment (30 km/h au moins) ; le même bouton ou le frein l'enlève (les gaz reviennent en douceur). Faux volant : touche K |
| `limiter_button` | 0 | Bouton du volant du limiteur (0 = aucun) |
| `launch_control` | 1 | 1 : départ lancé, sans effet tant que `launch_button` vaut 0. À l'arrêt, en marche avant, tenir `launch_button` et les gaz : le moteur tient ses tours sans entraîner les roues ; lâcher le bouton gaz enfoncés pour partir. Le frein annule. Faux volant : touche L |
| `launch_button` | 0 | Bouton du volant du départ lancé, à maintenir (0 = aucun) |
| `auto_blip` | 0 | 1 : coup de gaz automatique au rétrogradage (levier en H ou séquentiel, au-dessus de 15 km/h), roues débrayées 0,2 s |
| `ignition_cut` | 0 | 1 : gaz coupés 0,12 s en montant un rapport pied au plancher (levier en H ou séquentiel) |
| `drift_assist` | 0 | 0 à 100 : contre-braquage ajouté par le mod quand l'arrière glisse (0 = désactivé). Le volant lui-même ne bouge pas |
| `clutch_bite` | 0 | 1 : point de patinage (levier en H ou séquentiel) : l'embrayage transmet le couple progressivement autour de `clutch_bite_point` au lieu de couper d'un coup à `clutch_threshold` (qui reste le seuil pour passer une vitesse). Le calage suit : il ne menace qu'une fois l'embrayage assez remonté. Faux volant : touche B = pédale à mi-course |
| `clutch_bite_point` | 45 | 10 à 90 : milieu de la zone de patinage, en % de la course de la pédale (0 = pédale relevée) |
| `clutch_bite_width` | 25 | 5 à 80 : largeur de la zone de patinage, en % de la course |
| `gear_grind` | 0 | 1 : grille en H, une vitesse passée sans embrayage craque (le volant vibre) et ne rentre pas tant que le levier n'est pas revenu au point mort. Différent de `require_clutch`, qui attend en silence et passe la vitesse dès qu'on débraye |
| `buttons` | vide | Bouton du volant vers bouton de manette, ex. `1=A,2=B` (A B X Y LB RB L3 R3 UP DOWN LEFT RIGHT MENU VIEW) |
| `input_path` | auto | Comment le volant arrive au jeu. `auto` : VODKA garde SDL3 (toutes les manettes marchent, DualSense compris) ; le volant devient une manette SDL de plus pendant la conduite, et le stick gauche X, les gâchettes et l'axe vertical du stick gauche avec un vrai volant de vos manettes sont coupés pendant ce temps (sauf une manette PlayStation lue par VODKA lui-même, qui ne peut pas être coupée : n'y touchez pas en conduisant) ; si VODKA passe par XInput, les crochets XInput prennent le relais. `sdl` : la voie SDL3 seule. `xinput` : comme dans les premières versions, VODKA forcé sur XInput. Lu au démarrage seulement |
| `pad_takeover` | 1 | 1 : relais manette. En conduisant, prendre une manette (gâchette au-delà de 30 % ou stick gauche à mi-course) met le volant en pause : ni direction, ni pédales, ni forces. Tourner le volant de 20°, appuyer sur une pédale ou sur un bouton du volant le reprend. Sans effet en `fake_wheel`. Une manette PlayStation est par défaut lue par VODKA lui-même, hors de vue du mod : elle ne met pas le volant en pause et ses entrées s'ajoutent à celles du volant (réglage du lanceur « PlayStation : SDL » pour qu'elle soit vue). 0 = le volant garde la voiture |
| `pad_mute` | 1 | 1 : le stick gauche et les gâchettes de vos manettes sont coupés pendant que le volant conduit. 0 : ils arrivent aussi au jeu et aucune manette ne met le volant en pause (`pad_takeover` ignoré), pour un pédalier fusionné dans une manette virtuelle par un autre programme. Assigner les pédales dans le mod (`pedals_device`) est préférable quand ça marche : la boîte, l'embrayage et le calage ont besoin de les voir |
| `keep_sdl` | — | Obsolète (phase 1) : `keep_sdl = 1` équivaut à `input_path = auto` ; `keep_sdl = 0` ne fait plus rien |
| `ffb` | 1 | 1 : retour de force activé |
| `spring` | 30 | 0 à 100 : force de rappel au centre |
| `spring_speed` | 40 | 0 à 100 : renforcement du rappel avec la vitesse |
| `damper` | 15 | 0 à 100 : amortissement (plus fort à l'arrêt) |
| `rumble` | 50 | 0 à 100 : vibrations des chocs et bordures |
| `ffb_fade_in` | 1 | Les forces montent en une seconde quand vous prenez le volant (0 = tout de suite) |
| `ffb_guard` | 1 | Garde anti-emballement : si une force forte fait filer le volant loin du centre, elle est coupée 2 s (0 = désactivé) |
| `ffb_invert` | 0 | 1 : inverse les forces constantes (chocs, pneus, route, suivi de la conduite auto), pour un volant qui les joue à l'envers |
| `min_force` | 0 | 0 à 40 : remonte les petites forces à environ ce pourcentage au moins, pour les volants à courroie ou à engrenages (0 = désactivé) |
| `soft_clip` | 1 | 1 : compresse les forces les plus fortes au lieu de les écrêter |
| `abs_feel` | 40 | 0 à 100 : pulsation de l'ABS au freinage appuyé, au-dessus de 30 km/h (0 = désactivé) |
| `shift_feel` | 40 | 0 à 100 : coup bref dans le volant quand une vitesse passe (0 = désactivé) |
| `engine_feel` | 15 | 0 à 100 : vibration du moteur dans le volant, selon le régime et l'accélérateur (0 = désactivé) |
| `stall_feel` | 50 | 0 à 100 : le volant tremble quand le moteur broute avant de caler, et pulse avec le démarreur au redémarrage (0 = désactivé) |
| `air_feel` | 60 | 0 à 100 : volant léger quand la voiture est en l'air, choc sourd à la retombée, dont la force suit ce réglage (0 = désactivé) |
| `feel_preset` | off | Ressenti de conduite : `off`, `sport`, `drift`, `city`, `muscle`, `supercar`, `rally`, `suv`. Module vos propres réglages (rappel, amortissement, pneus, route, vibrations, démultiplication) sans les modifier |
| `weight_by_mass` | 1 | 1 : volant plus lourd selon la masse du véhicule (vrai volant) : rappel et amortissement × (masse / 1400 kg)^0,5, au moins 0,6 et au plus `weight_max`, toujours plus forts à l'arrêt ; tant que la masse n'est pas lue : × 1. 0 = désactivé |
| `weight_max` | 2 | 1 à 4 : facteur maximal de masse (un bus de 10 t l'atteint ; une voiture de 1,6 t est à environ 1,06) ; le rappel ainsi alourdi plafonne à 80 % pour laisser sentir la butée et les chocs |
| `impacts` | 1 | 1 : chocs directionnels (vrai volant) : quand la voiture est poussée (choc latéral, choc arrière, bordure), le volant donne un bref coup dans le sens où la voiture est poussée (choc sur son flanc gauche → coup vers la droite) ; un choc avant ou arrière et une bordure donnent un bref aller-retour. Détectés d'après le changement de vitesse de la voiture (position lue toutes les 4 ms environ). Pendant les ralentis du jeu (roue des armes, visée, caméra d'accident), les secousses sont jouées au ralenti ; les fausses secousses dues au changement de vitesse du temps sont filtrées. 0 = désactivé (retour de force exactement comme avant) |
| `passenger_impacts` | 1 | les chocs se ressentent aussi en passager (le volant ne suit pas la route ; il reste amorti). 0 = conducteur seulement ; vrai volant seulement (faux volant : journalisés) |
| `impact_strength` | 0.7 | -1 à 1 : force du coup (1 = force maximale du volant). Négatif : sens inversé, si le coup part vers le côté du choc au lieu de l'opposé ; inverse aussi le sens du volant qui suit la conduite automatique (`autodrive_follow`), et les forces des pneus (`tyre_feel`, comme un axe de direction inversé) : si le volant s'éloigne du centre en roulant, mettre impact_strength négatif |
| `impact_threshold_g` | 2.5 | 1 à 20 : accélération (en g, dans le repère de la voiture) qui compte comme un choc ; un freinage fort (environ 1 g) et les virages (jusqu'à environ 1,2 g) restent en dessous. Chaque coup est écrit dans `gta6_wheel.log` avec ses g (au plus 2 par seconde) pour régler ce seuil |
| `impact_threshold_long_g` | 4 | 1 à 30 : seuil (en g) d'un choc avant ou arrière, plus haut (environ 1,6 × `impact_threshold_g`) : une saccade ou un ralenti du jeu ressemble à un choc avant/arrière ; quand les images arrivent à un autre rythme alors que chacune fait avancer la voiture d'autant, le changement de vitesse avant/arrière est ignoré (c'est l'horloge du jeu, pas un choc), alors qu'un vrai choc avant (arrêt net, ralentissement brutal) change la distance parcourue par image et compte. Les chocs latéraux n'en dépendent pas |
| `autodrive` | 1 | Détecter la conduite auto : quand le jeu conduit (caméra ciné puis maintien Carré/X), le mod lui laisse la direction ; le mod ne conduit jamais la voiture lui-même. 1 : la conduite automatique du jeu (caméra cinématique puis maintien de Carré (PS) / X (Xbox), qui l'arrête aussi) est détectée : pendant qu'elle conduit, le mod n'envoie pas la direction (les pédales règlent sa vitesse, les boutons passent) et le jeu choisit les rapports. 0 : la conduite automatique est entièrement ignorée (le volant envoie tout comme d'habitude, pas de suivi). Détection : seulement au passage de la conduite du joueur à celle du jeu, au moins 2 s après être monté ; dans une voiture où le jeu ne signale jamais la conduite du joueur (certaines voitures volées), la conduite auto n'est pas suivie et le volant reste entièrement au joueur. Rapports : à la fin de la conduite automatique, si le rapport du levier en H ferait sur-régimer le moteur, la voiture reste au point mort jusqu'à ce que le levier bouge |
| `autodrive_follow` | 1 | autodrive_follow = 1 : pendant la conduite automatique (caméra cinématique puis maintien de Carré (PS) / X (Xbox)), le volant tourne tout seul pour suivre la voiture ; reprendre la main redonne le contrôle. Vrai volant ; 0 = le volant est laissé tel quel. Pendant la conduite automatique, le mod n'envoie pas la direction au jeu ; les pédales (ou gâchettes) et les boutons passent : les pédales règlent la vitesse de la conduite automatique. Si le volant vibre ou part dans le mauvais sens, mettre autodrive_follow = 0 (un `impact_strength` négatif inverse aussi son sens). Pour reprendre la main, Carré/X doit être assigné sur le volant (buttons=). |
| `autodrive_follow_strength` | 0.3 | 0 à 1 : force maximale du volant qui suit la voiture (1 = force maximale du volant) |
| `tyre_feel` | 60 | 0 à 100 : ressenti des pneus avant, qui remplace peu à peu le rappel au centre avec la vitesse et allège le volant quand l'avant glisse (vrai volant ; faux volant : journalisé seulement). Son sens suit celui de `impact_strength` et l'inversion de l'axe de direction : si le volant s'éloigne du centre en roulant, mettre impact_strength négatif |
| `surface_feel` | 50 | 0 à 100 : vibration de texture quand une roue roule hors de la route (herbe, terre), plus forte et plus rapide avec la vitesse (vrai volant ; faux volant : journalisée seulement) |
| `damage_feel` | 60 | 0 à 100 : un pneu avant crevé tire le volant de son côté et tout pneu crevé fait vibrer le volant au rythme de la roue ; règle aussi le grondement du patinage (0 le coupe) (vrai volant ; faux volant : journalisé seulement) |
| `road_feel` | 1 | 0 à 2 (1 = 100 %) : ressenti de la route, d'après la suspension du jeu. Une bosse ou une bordure sous une seule roue avant donne un bref coup de volant de ce côté (roue avant gauche : vers la gauche) ; sous les deux roues avant, un bref choc sourd en vibration. Ajoute un grain léger sur l'asphalte et un grain propre à chaque terrain hors route (herbe douce, terre plus rugueuse, sous-bois le plus fort ; leur force suit `surface_feel`). Plus fort avec la vitesse, rien à l'arrêt. 0 = exactement comme avant (seule la texture hors route) (vrai volant ; faux volant : journalisé seulement) |
| `weather_feel` | 60 | Pluie, flaques, eau dans le volant : plus léger sur route mouillée, ça tire du côté de la roue dans l'eau et ça vibre (0 = désactivé) |
| `boats` | 1 | Le volant barre les bateaux : accélérateur = en avant, frein = en arrière (0 = manette / clavier seulement) |
| `boat_feel` | 60 | En bateau : vagues dans la barre, claque à la retombée, barre légère en l'air, grondement quand la coque racle le fond (0 = désactivé) |
| `hud` | 0 | 1 : affichage de conduite en bas à droite, en voiture (masqué quand le menu est ouvert) : rapport, vitesse, compte-tours avec témoin de passage, les trois pédales, force envoyée au volant (rouge : saturation) et G-mètre |
| `hud_mph` | 0 | 1 : la vitesse de l'affichage en mph au lieu de km/h |
| `shift_leds` | 0 | 1 : les LED de régime du volant suivent le moteur et clignotent quand il faut passer le rapport. Logitech G27, G29, G923 (modèle PC / PlayStation) et MOZA R3, R5, R9, R12, R16, R21 (fermer MOZA Pit House : il occupe le port série des LED). Aucun autre périphérique n'est touché |
| `probe` | 0 | 1 : journalise chaque axe et bouton (mode sonde) |
| `probe_env` | 0 | 1 : sonde d'environnement (développement) |
| `fake_wheel` | 0 | 1 : faux volant pour tester sans volant (manette + clavier). Conduite au clavier (en voiture) : U accélère, N freine, Y / O braquent à gauche / à droite (40 %) ; sans manette, relâcher les touches rend la direction au chemin d'origine du jeu (retour au centre à la vitesse du jeu, sans à-coup). Les chocs (`impacts`) y sont détectés et journalisés (lignes « impact: »), jamais ressentis |
| `fake_mode_key` | Insert | Faux volant : touche qui change le mode de boîte (Insert Home End Delete Pause F1 à F12) |
| `autotest` | 0 | 1 : pilote de test (développement) : `autotest_key` lance un court essai scripté (1re, 2e, freinage, point mort, marche arrière) et journalise PASS/FAIL ; toucher une commande l’arrête |
| `autotest_key` | Delete | Touche du pilote de test (mêmes noms que `fake_mode_key`) |
| `research` | 0 | 1 : build de découverte (développement) : journalise des données du jeu par véhicule (verrou de direction, direction et angle des roues toutes les 250 ms, vitesse, recherche de la masse à chaque entrée) en conduisant une voiture dont la boîte est liée. Recherche aussi l'échelle de temps du jeu dans ses données (ralentis), sur son propre thread et avec un budget limité. La ligne de direction donne aussi ce que le mod envoie au jeu (`cmd_steer`, `cmd_gas`, `cmd_brake`). Recherche enfin l'état de la conduite automatique (lignes « autodrive-scan: », toutes les 100 ms au volant d'une voiture ; chaque changement et les commandes du mod toutes les 250 ms vont aussi dans `gta6_wheel-autodrive.csv` à côté du journal, plafonné à 20 Mio) ; protocole : conduire 20 s, caméra cinématique 10 s sans conduite auto, maintenir Carré (PS) / X (Xbox) après la caméra cinématique pour la conduite auto 15 s (la même pression longue l'arrête), reprendre la main au stick ou à l'accélérateur, refaire deux fois, couper la caméra, quitter le jeu. Données des pneus par roue dans `gta6_wheel-tyres.log` (plafonné à 50 Mio) ; `mark_key` (End par défaut, mêmes noms de touches que `menu_key`) ou Affichage + croix haut maintenus 0,5 s sur une manette écrit un repère d’étape `mark: <n>` dans les deux journaux. Suspension des roues (route) échantillonnée à chaque mise à jour du jeu dans `gta6_wheel-road.csv` et `gta6_wheel-road-raw.log` (chacun plafonné à 200 Mio, repères compris), y compris pour une voiture non liée. Lecture seule |
| `menu_key` | Home | Touche qui ouvre et ferme le menu en jeu (Origine ; mêmes noms que `fake_mode_key`). Évitez F7 : c'est la vue à la première personne de VODKA |
| `menu_combo` | vide | Boutons du volant pressés ensemble pour ouvrir et fermer le menu, comme `mode_combo` (ex. `5,6` ; vide = aucun) |
| `language` | auto | Langue du menu : `auto` (langue d'affichage de Windows : français ou russe si Windows l'est, sinon anglais), `fr`, `en` ou `ru` |

Faux volant : la manette est transmise au jeu (stick gauche X = direction, gâchettes = pédales, LB = embrayage) ; les
vitesses se passent au clavier, touches du haut ou pavé numérique (verrouillage numérique actif) : 1 à 6, 0 point mort,
9 marche arrière ; Page Haut / Page Bas font office de palettes. Le mode levier en H se conduit comme un automatique tant qu'aucune touche n'est pressée (après le pilote de test : point mort, comme il laisse la voiture).

## Limites connues

- Direction 1:1 par défaut (`steer_direct = 1`, avec le braquage par véhicule) : sans lissage du jeu.
  `steer_direct = 0` revient à la direction du jeu (son stick virtuel et son lissage), lu au démarrage.
- Pédales sur 8 bits (256 pas).
- Une manette PlayStation (DualSense, DualShock 4) reste lue par VODKA lui-même : le mod ne peut pas couper son stick
  ni ses gâchettes pendant la conduite (voir `input_path`). Avec le réglage « PlayStation : Native » du lanceur
  (`LARP_DUALSENSE=native`), VODKA ignore toutes les autres manettes, volant compris, dès qu'elle est branchée.
- En marche arrière (boîte manuelle), l'accélérateur fait reculer ; la boîte d'une voiture électrique n'est pas gérée
  (elle n'en a pas).
- Si le lien exact véhicule → boîte échoue (autre version du jeu), la boîte n'est reconnue qu'après un instant de gaz
  partiel.
- Compatibilité Kerosene : **vérifiée en jeu** (Kerosene repose son crochet XInput toutes les ~10 s et passe par celui du mod ; le mod le laisse faire tant que son propre crochet est encore appelé).

## Crédits et licence

- Manual-6 par jackonick (crochet de boîte de vitesses et recherches) ; wheel-support par ChuangHoward902 (retour de
  force DirectInput) ; VODKA (détection du siège) ; Wheel Bridge par maruyamajin (plein gaz des turbos, frein à main
  silencieux) ; VISE par letilav0 (fonction des clignotants du jeu, MIT) ; le mod GTA V d'ikt (*Manual Transmission & Steering Wheel
  Support*) comme modèle de conception.
- Licence GPL-3.0-or-later.

---

# gta6-wheel (English)

Steering wheel mod for **GTA VI story mode** on **VODKA**: direct wheel input (no dead zone), three pedals, H-shifter
with clutch, paddles, force feedback. One file to copy.

> Test release. Only supported game build: Xbox Series 1.0.2.1. Story mode only, never online. You need your own copy
> of the game.

## What it does

- No-dead-zone steering, adjustable wheel rotation (900 degrees by default), three analog pedals.
- Drives the game's own gearbox: H-shifter + clutch, sequential (paddles) or automatic.
- In manual modes the pedals follow the gear: in reverse the throttle drives backward; braking to a stop never
  engages the game's reverse; at a stop the brake holds the car with the handbrake (slopes, lights) until you
  release the brake or press the throttle.
- Force feedback: centring spring that grows with speed, damping, shakes on impacts and kerbs; tyre feel (the wheel
  goes light when the front slides), a texture off the road, flat tyres (the menu's "Road & tyres" category).
- The wheel is active only while you are the **seated driver** of a car, van, truck, bus or quad. On foot, as a
  passenger, on a bike or aircraft it sends nothing and your pad / keyboard work as usual (as a passenger only
  the jolts are felt: `passenger_impacts`).
- Electric cars are supported (steering, pedals, force feedback) but have no gearbox.

## Menu

![Menu](https://raw.githubusercontent.com/kipavy/gta6-wheel/main/docs/menu.png)

Press **Home** (`menu_key`), hold **View + Menu** for half a second on an Xbox pad, or press the wheel buttons of
`menu_combo` to open the in-game menu; the same again closes it.
The settings are in categories (force feedback, road & tyres, impacts, steering, gearbox & clutch, driving assists,
HUD & LEDs, controls & devices). Up/down (arrows, D-pad or the wheel's hat) choose, **A** or **Enter** opens a category,
**B**, **Esc** or **Backspace** goes back (and closes from the first page). Inside a category, left/right change the
setting (hold to repeat), **A** or **Enter** toggles. The menu reopens on the category last used.

**Search**: with the menu open, type on the keyboard ("brake", "herbe"...) to filter every setting by name and
description, in French, English or Russian, ignoring accents and case. Backspace deletes, Esc leaves the search. With only a
pad or a wheel, use the categories.

Each change is
written to `gta6_wheel.ini` and applied within a second, as if you had edited the file. While the menu is open the
D-pad, A, B, View and Menu (and the wheel's hat and its buttons mapped to them) do not reach the game; steering and
pedals keep working. Neither do the keyboard keys (except Shift, Ctrl, Alt and F1 to F12). If the mod cannot hide them
from the game (see the log), the search, Esc and Backspace are off.

### Assigning controls

The last three rows are the **turn signals**: the game has them on D-pad left and right, so a wheel button assigned there is added to `buttons` (the wheel's hat already works as the D-pad). A stalk on its own USB port works too (`indicator_device`). If it stays in place once pushed, assign left, right, then "Indicator centre": push it to one side and bring it back to the centre.

In "Controls & devices", last row "Assign controls" (**A**): pick a control, press **A**, then move it (wheel to the right, pedal
fully down, handbrake pulled, gear selected, paddle pressed). The device and the axis or button are written to
`gta6_wheel.ini`. **Left** clears the assignment, **B** goes back to the settings; while it waits, the menu key or B on
a pad cancels. The three pedals share one device, and so do the gears. Do it with the car stopped.

## Install

1. Copy `gta6_wheel.dll` into `VODKA\mods`.
2. Wheel in **PC mode**, PXN PC driver installed, wheel plugged in **before** launching VODKA.
3. Start the game. The first run writes `gta6_wheel.ini` (defaults) next to the DLL, plus `gta6_wheel.log` (truncated
   at each start).
4. Settings are re-read while you play: save the `.ini`, applied within half a second. An invalid value keeps the
   default and logs a warning.

The mod recognises your car the moment you get in: it follows the exact link from the vehicle to its gearbox in the
game's memory (nothing to do, no other car is ever touched). Fallback, only if that link fails (another game build):
the car is recognised by its throttle after a moment of part throttle; until then it is stock. A stopped car stays
controlled while you are at the wheel: the game puts its gearbox to sleep (the log says `car parked`), and it picks up
again as soon as the car moves (`car awake`).

**Uninstall**: delete `gta6_wheel.dll` and `gta6_wheel.ini` (plus `gta6_wheel.log` and the empty `gta6_wheel_nosdl`
folder).

## Probe mode (to set up a wheel)

Set `probe = 1` in the `[debug]` section of the ini and start the game. Then move each control one at a time, waiting 2
seconds between each: wheel lock to lock, each pedal fully, each shifter position (R, 1 to 6), both paddles, each
button. Send `gta6_wheel.log` back. (`probe_env = 1` is a developer environment log.) The car stays in neutral in this
build; that's expected, don't try to drive.

## Settings (`gta6_wheel.ini`)

To start, only touch `probe`; everything else has defaults.

| Key | Default | Meaning |
|---|---|---|
| `device` | empty | Wheel name (or part of it); empty = first force-feedback device that is not an Xbox pad |
| `wheel_range_deg` | 900 | Total wheel rotation, in degrees (90 to 2520) |
| `steer_lock_deg` | 225 | Wheel degrees (each side) that give the game's full lock (10 to 1260); used only with `steer_ratio = 0` or with no linked car (in a linked car with no valid lock, `steer_lock_default_deg` applies) |
| `anti_deadzone` | 0.20 | 0 to 0.6: skips the game's steering dead zone |
| `center_deadband_deg` | 0.5 | 0 to 5: wheel degrees around the centre that send no steering (hides encoder noise) |
| `steer_ratio` | 15 | Per-vehicle steering lock (real wheel): the game's full lock comes at (vehicle lock × `steer_ratio`) wheel degrees each side, as in real cars, at least 90 and at most half of `wheel_range_deg` (on a 900° wheel most cars reach it at ±450°); past it the wheel saturates and the force feedback stiffens (end stop). 0 to 40; 0 = off (`steer_lock_deg` for every vehicle) |
| `steer_ratio_heavy` | 22 | 1 to 40: the ratio for vehicles of `heavy_kg` and more (real wheel, once the vehicle's mass is read; until then `steer_ratio`) |
| `heavy_kg` | 3500 | 500 to 100000: the mass (kg) from which `steer_ratio_heavy` applies (a 10 t bus does, a 1.5 to 2.2 t car does not) |
| `steer_lock_default_deg` | 40 | 10 to 80: the lock (degrees) used in a linked car when the game's reading is unreadable or out of range |
| `speed_steer_reduction` | 1 | 1: the game's own speed-sensitive steering reduction stays. 0: removed for your car only (not active yet in this build: accepted, logged, no effect) |
| `steer_direct` | 1 | steer_direct = 1 (default): the road wheels follow the wheel exactly (no game smoothing or speed-sensitive steering reduction). Needs the per-vehicle lock (`steer_ratio` > 0). Set 0 for the game's own steering (softer at high speed). Read at start: restart the game after changing it |
| `wheel_anim` | 1 | 1 (default): the steering wheel drawn in the cabin turns with yours, degree for degree (a 900° wheel: up to 450° each way). 0: the game's own animation (it turns much less). Turning it on is read at start: restart the game |
| `steer` | X | Steering axis: X Y Z Rx Ry Rz Slider0 Slider1 None; a trailing `-` inverts (e.g. `Rz-`) |
| `gas` | Y | Throttle axis |
| `brake` | Rz | Brake axis |
| `clutch` | Slider0 | Clutch axis |
| `pedals_device` | empty | Pedals on their own USB port: the device's name (or part of it), or `VID_xxxx&PID_xxxx`; `gas`, `brake` and `clutch` are read from it. Empty = the wheel. `probe = 1` lists the connected devices in the log |
| `shifter_device` | empty | H-shifter on its own USB port (same syntax): the `shifter` buttons are read from it; paddles and every other button stay the wheel's. Empty = the wheel |
| `handbrake_device` | empty | Handbrake on its own USB port (same syntax): `handbrake` and `handbrake_button` are read from it. Empty = the wheel |
| `handbrake` | None | Axis of an analog handbrake (same names as `steer`, `-` inverts); `None` = no axis. Pulled past `handbrake_threshold` it applies the game's handbrake (on/off) |
| `handbrake_threshold` | 0.5 | 0.1 to 0.95: how far the lever must be pulled |
| `handbrake_button` | 0 | Button of a digital handbrake on `handbrake_device` (0 = none) |
| `indicator_device` | empty | Turn-signal stalk on its own USB port (same syntax): `indicator_left`, `indicator_right` and `indicator_neutral` are read from it. Empty = the wheel |
| `indicator_left` | 0 | The stalk's button for the left signal (0 = none; on the wheel, the `LEFT` button of `buttons` is enough) |
| `indicator_right` | 0 | The stalk's button for the right signal (0 = none; on the wheel, the `RIGHT` button of `buttons` is enough) |
| `indicator_neutral` | 0 | For a stalk that stays in place: the button of its centre position, or `release` if it has none (the side's button is just let go). Pushing it turns the game's signal on, bringing it back to the centre turns it off. 0 = a stalk that springs back: each push is a press |
| `wheel_profile` | 1 | 1: a known wheel (Logitech G920) gets its own `gas`, `brake` and `clutch` axes (`Y-`, `Rz-`, `Slider0-`), written to the `.ini` the first time it is found, only while `steer`, `gas`, `brake` and `clutch` are still the defaults and `pedals_device` is empty; the key then turns to 0. 0 = never. After changing wheels, assign the pedals again |
| `pedal_deadzone` | 0.03 | 0 to 0.3: resting dead zone of the pedals (Hall-sensor noise) |
| `full_throttle` | 90 | 50 to 100: the throttle pedal's travel (%) that counts as full throttle. In the game a turbo builds boost only at exactly full throttle, and many pedals stop just short of it. 100 = the whole travel |
| `clutch_threshold` | 0.6 | 0.1 to 0.95: how far the clutch must be pressed to free the engine |
| `shifter` | 0,0,0,0,0,0,0 | Wheel buttons for R,1,2,3,4,5,6 (0 = none) |
| `paddle_up` | 0 | Upshift paddle button (0 = none) |
| `paddle_down` | 0 | Downshift paddle button (0 = none) |
| `mode_combo` | empty | Buttons pressed together to cycle the gear mode (empty = off) |
| `default_mode` | hpattern | Mode at start: `automatic`, `sequential` or `hpattern` |
| `require_clutch` | 0 | 1: no clutch, no gear |
| `freewheel` | 1 | 1: manual modes, in neutral or with the clutch pressed the car rolls freely (down a slope too) instead of being braked by the game |
| `creep` | 1 | 1: H-pattern, let the clutch out slowly in 1st or reverse and the car creeps at idle; let it out at once and it stalls. The higher gears idle along too, with engine braking off the throttle |
| `stall` | 1 | 1: H-pattern, the engine stalls if you let the clutch out without enough throttle or brake to a stop in gear. To restart: clutch (or neutral) and a touch of throttle |
| `cruise_control` | 1 | 1: cruise control, does nothing while `cruise_button` is 0. `cruise_button` from 20 km/h holds the current speed; the same button, the brake, the clutch, neutral, leaving the seat, pause or the game's auto-drive cancel it. Fake wheel: key J |
| `cruise_button` | 0 | Cruise control's wheel button (0 = none) |
| `speed_limiter` | 1 | 1: speed limiter, does nothing while `limiter_button` is 0. `limiter_button` caps the throttle at the current speed (30 km/h at least); the same button or the brake turns it off (the throttle comes back gradually). Fake wheel: key K |
| `limiter_button` | 0 | The speed limiter's wheel button (0 = none) |
| `launch_control` | 1 | 1: launch control, does nothing while `launch_button` is 0. Stopped, in a forward gear, hold `launch_button` and the throttle: the engine holds its revs without driving the wheels; let go of the button with the throttle down to launch. The brake cancels. Fake wheel: key L |
| `launch_button` | 0 | Launch control's wheel button, held (0 = none) |
| `auto_blip` | 0 | 1: automatic throttle blip on a downshift (H-pattern or sequential, over 15 km/h), drive cut for 0.2 s |
| `ignition_cut` | 0 | 1: throttle cut for 0.12 s on an upshift with the pedal down (H-pattern or sequential) |
| `drift_assist` | 0 | 0 to 100: counter-steer added by the mod when the rear slides (0 = off). The wheel itself does not move |
| `clutch_bite` | 0 | 1: clutch bite point (H-pattern or sequential): the clutch passes the torque progressively around `clutch_bite_point` instead of cutting at once at `clutch_threshold` (which stays the threshold for changing gear). The stall follows it: it only threatens once the clutch is out far enough. Fake wheel: key B = pedal part-way |
| `clutch_bite_point` | 45 | 10 to 90: the middle of the slip zone, % of the pedal's travel (0 = pedal up) |
| `clutch_bite_width` | 25 | 5 to 80: the width of the slip zone, % of the travel |
| `gear_grind` | 0 | 1: H-pattern, a gear put in without the clutch grinds (the wheel shakes) and stays out until the lever is back in neutral. Unlike `require_clutch`, which waits silently and puts the gear in as soon as you declutch |
| `buttons` | empty | Wheel button to pad button, e.g. `1=A,2=B` (A B X Y LB RB L3 R3 UP DOWN LEFT RIGHT MENU VIEW) |
| `input_path` | auto | How the wheel reaches the game. `auto`: VODKA keeps SDL3 (every pad works, DualSense too); the wheel is one more SDL gamepad while you drive, and your pads' left stick X and triggers (and left stick Y with a real wheel) are muted then (except a PlayStation pad read by VODKA itself, which cannot be muted: leave it alone while driving); if VODKA ends up on XInput, the XInput hooks take over. `sdl`: the SDL3 way only. `xinput`: as in the first versions, VODKA forced onto XInput. Read at start only |
| `pad_takeover` | 1 | 1: gamepad takeover. While driving, picking up a gamepad (a trigger past 30% or the left stick past half) pauses the wheel: no steering, pedals or forces. Turning the wheel 20°, pressing a pedal or a wheel button takes over again. No effect with `fake_wheel`. A PlayStation pad is by default read by VODKA itself, out of the mod's sight: it does not pause the wheel and its input adds to the wheel's (set the launcher's PlayStation input to "SDL" for the mod to see it). 0 = the wheel keeps the car |
| `pad_mute` | 1 | 1: your pads' left stick and triggers are muted while the wheel drives. 0: they reach the game too and no pad pauses the wheel (`pad_takeover` is ignored), for pedals merged into a virtual pad by another program. Assigning the pedals in the mod (`pedals_device`) is better when it works: the gearbox, the clutch and the stall need to see them |
| `keep_sdl` | — | Deprecated (phase 1): `keep_sdl = 1` is `input_path = auto`; `keep_sdl = 0` does nothing any more |
| `ffb` | 1 | 1: force feedback on |
| `spring` | 30 | 0 to 100: centring spring strength |
| `spring_speed` | 40 | 0 to 100: how much the spring grows with speed |
| `damper` | 15 | 0 to 100: damping (heavier when parked) |
| `rumble` | 50 | 0 to 100: shakes from impacts and kerbs |
| `ffb_fade_in` | 1 | The forces come in over one second when you take the wheel (0 = at once) |
| `ffb_guard` | 1 | Runaway guard: if a strong force spins the wheel away from the centre, that force is cut for 2 s (0 = off) |
| `ffb_invert` | 0 | 1: turns the constant forces round (impacts, tyres, road, auto-drive follow), for a wheel that plays them backwards |
| `min_force` | 0 | 0 to 40: lifts small forces to at least about this percentage, for belt and gear wheels (0 = off) |
| `soft_clip` | 1 | 1: compresses the strongest forces instead of clipping them |
| `abs_feel` | 40 | 0 to 100: the ABS pulse under hard braking, above 30 km/h (0 = off) |
| `shift_feel` | 40 | 0 to 100: a short kick in the wheel when a gear engages (0 = off) |
| `engine_feel` | 15 | 0 to 100: the engine's vibration in the wheel, with the revs and the throttle (0 = off) |
| `stall_feel` | 50 | 0 to 100: the wheel shudders as the engine lugs before a stall, and pulses with the starter on the restart (0 = off) |
| `air_feel` | 60 | 0 to 100: a light wheel while the car is in the air, a thump when it lands, as strong as this setting (0 = off) |
| `feel_preset` | off | Driving feel: `off`, `sport`, `drift`, `city`, `muscle`, `supercar`, `rally`, `suv`. Scales your own settings (spring, damper, tyres, road, vibrations, steering ratio) without changing them |
| `weight_by_mass` | 1 | 1: heavier wheel by vehicle mass (real wheel): spring and damper × (mass / 1400 kg)^0.5, at least 0.6 and at most `weight_max`, still stronger when parked; while the mass is not read: × 1. 0 = off |
| `weight_max` | 2 | 1 to 4: the largest mass factor (a 10 t bus reaches it; a 1.6 t car is about 1.06); the spring it makes heavier stops at 80% so the end stop and impacts are still felt |
| `impacts` | 1 | 1: directional impacts (real wheel): when the car is shoved (side hit, rear-end, kerb) the wheel gives a short kick the way the car is shoved (hit on its left side → kick to the right); a front or rear hit and a kerb give a short back-and-forth. Found from the car's velocity change (its position read about every 4 ms). During the game's slow-motion (weapon wheel, aiming, crash camera) jolts play slowed; false jolts from the time-scale change are filtered. 0 = off (force feedback exactly as before) |
| `passenger_impacts` | 1 | jolts are also felt as a passenger (the wheel does not follow the road; it stays damped). 0 = driver only; real wheel only (fake wheel: logged) |
| `impact_strength` | 0.7 | -1 to 1: the kick's strength (1 = the wheel's maximum force). Negative: the other way round, if the kick goes toward the hit instead of away; also reverses the direction of the wheel following auto-drive (`autodrive_follow`), and the tyre forces (`tyre_feel`, as an inverted steering axis does): if the wheel pushes away from centre while driving, make impact_strength negative |
| `impact_threshold_g` | 2.5 | 1 to 20: the acceleration (g, in the car's frame) that counts as an impact; hard braking (about 1 g) and cornering (up to about 1.2 g) stay under it. Each kick is written to `gta6_wheel.log` with its g values (at most 2 a second) to tune this threshold |
| `impact_threshold_long_g` | 4 | 1 to 30: the threshold (g) for a front or rear hit, higher (about 1.6 × `impact_threshold_g`): a stutter or slow motion in the game looks like a front/rear change; when frames come at another rate while each still moves the car as far, the front/rear speed change is ignored (that is the game's clock, not a hit), while a real front hit (a dead stop, a sharp slowdown) changes the distance per frame and counts. Side hits do not depend on it |
| `autodrive` | 1 | Detect auto-drive: when the game drives (cinematic camera, then hold Square/X), the mod leaves it the steering; the mod never drives the car itself. 1: the game's auto-drive (cinematic camera, then hold Square (PS) / X (Xbox), which also stops it) is detected: while it drives, the mod sends no steering (the pedals set its speed, the buttons pass) and the game picks the gears. 0: auto-drive is ignored entirely (the wheel sends everything as usual, no follow). Detection: only at the switch from the player driving to the game driving, at least 2 s after getting in; in a car where the game never flags the player as driving (some stolen cars), auto-drive is not followed and the wheel stays fully the player's. Gears: when auto-drive ends, if the H lever's gear would over-rev the engine, the car stays in neutral until the lever moves |
| `autodrive_follow` | 1 | autodrive_follow = 1: during auto-drive (cinematic camera, then hold Square (PS) / X (Xbox)) the wheel turns by itself to follow the car; taking back control hands it back to you. Real wheel; 0 = the wheel is left alone. During auto-drive the mod sends no steering to the game; the pedals (or triggers) and the buttons pass: the pedals set the auto-drive's speed. If the wheel buzzes or turns the wrong way, set autodrive_follow = 0 (a negative `impact_strength` also reverses its direction). To take back control, Square/X must be mapped on the wheel (buttons=). |
| `autodrive_follow_strength` | 0.3 | 0 to 1: the largest force of the wheel following the car (1 = the wheel's maximum force) |
| `tyre_feel` | 60 | 0 to 100: the front tyres' feel, which takes over from the centring spring as speed rises and goes light when the front slides (real wheel; fake wheel: logged only). Its direction follows `impact_strength`'s sign and the steering axis invert: if the wheel pushes away from centre while driving, make impact_strength negative |
| `surface_feel` | 50 | 0 to 100: a texture vibration when a wheel runs off the road (grass, dirt), stronger and faster with speed (real wheel; fake wheel: logged only) |
| `damage_feel` | 60 | 0 to 100: a flat front tyre pulls the wheel toward its side and any flat tyre shakes the wheel at the wheel's rotation rate; also sets the wheelspin rumble (0 silences it) (real wheel; fake wheel: logged only) |
| `road_feel` | 1 | 0 to 2 (1 = 100%): the road through the steering, from the game's suspension. A bump or a kerb under one front wheel gives a short kick toward that side (left front: to the left); under both front wheels, a short thud in the vibration. Adds a light grain on asphalt and a grain of its own to each off-road surface (grass soft, dirt rougher, undergrowth strongest; their strength follows `surface_feel`). Stronger with speed, nothing when stopped. 0 = exactly as before (the off-road texture only) (real wheel; fake wheel: logged only) |
| `weather_feel` | 60 | Rain, puddles, water in the wheel: lighter on a wet road, a tug toward the wheel in the water and a shake (0 = off) |
| `boats` | 1 | The wheel steers boats: throttle = ahead, brake = astern (0 = pad / keyboard only) |
| `boat_feel` | 60 | In a boat: waves in the helm, a slam when the hull lands, a light helm in the air, a rumble when the hull scrapes the bottom (0 = off) |
| `hud` | 0 | 1: driving HUD, bottom right, in a car (hidden while the menu is open): gear, speed, revs with a shift light, the three pedals, the force sent to the wheel (red: clipping) and a G-meter |
| `hud_mph` | 0 | 1: the HUD's speed in mph instead of km/h |
| `shift_leds` | 0 | 1: the wheel's rev LEDs follow the engine and flash when it is time to shift. Logitech G27, G29, G923 (PC / PlayStation model) and MOZA R3, R5, R9, R12, R16, R21 (close MOZA Pit House: it holds the LEDs' serial port). No other device is written to |
| `probe` | 0 | 1: log every axis and button (probe mode) |
| `probe_env` | 0 | 1: environment probe (development) |
| `fake_wheel` | 0 | 1: fake wheel to test without a wheel (pad + keyboard). Keyboard driving (in the car): U gas, N brake, Y / O steer left / right (40%); with no pad, releasing the keys hands the steering back to the game's own path (back to centre at the game's pace, no jolt). Impacts (`impacts`) are detected and logged ("impact:" lines), never felt |
| `fake_mode_key` | Insert | Fake wheel: key that cycles the gear mode (Insert Home End Delete Pause F1..F12) |
| `autotest` | 0 | 1: test pilot (development): `autotest_key` runs a short scripted drive (1st, 2nd, braking, neutral, reverse) and logs PASS/FAIL; touching any control stops it |
| `autotest_key` | Delete | The test pilot's key (same names as `fake_mode_key`) |
| `research` | 0 | 1: discovery build (development): logs per-vehicle game data (steering lock, steering and wheel angles every 250 ms, velocity, a mass scan at each entry) while driving a car whose gearbox is linked. Also scans the game's data for its time scale (slow motion), on its own thread and within a budget. The steering line also gives what the mod sends the game (`cmd_steer`, `cmd_gas`, `cmd_brake`). It also looks for the auto-drive state ("autodrive-scan:" lines, every 100 ms while driving a car; every change, and the mod's commands every 250 ms, also go to `gta6_wheel-autodrive.csv` next to the log, capped at 20 MiB); protocol: drive 20 s, cinematic camera on for 10 s without auto-drive, hold Square (PS) / X (Xbox) after the cinematic camera for auto-drive 15 s (the same long press stops it), take over with the stick or throttle, twice more, camera off, quit the game. Per-wheel tyre data goes to `gta6_wheel-tyres.log` (capped at 50 MiB); `mark_key` (End by default, same key names as `menu_key`) or View + D-pad Up held 0.5 s writes a step marker `mark: <n>` to both logs. The wheels' suspension (road) is sampled at every game update to `gta6_wheel-road.csv` and `gta6_wheel-road-raw.log` (each capped at 200 MiB, markers included), unlinked cars too. Reads only |
| `menu_key` | Home | Key that opens and closes the in-game menu (same names as `fake_mode_key`). Avoid F7: it is VODKA's first-person view |
| `menu_combo` | empty | Wheel buttons pressed together to open and close the menu, as `mode_combo` (e.g. `5,6`; empty = none) |
| `language` | auto | The menu's language: `auto` (Windows display language: French or Russian if it is one of them, else English), `fr`, `en` or `ru` |

Fake wheel: the pad is passed through to the game (left stick X steers, triggers are the pedals, LB is the clutch);
gears are keyboard keys, top row or numpad (NumLock on): 1 to 6, 0 neutral, 9 reverse. The H-pattern mode drives as an
automatic until you press a gear key (after the test pilot: neutral, as it leaves the car). Page Up / Page Down act as the paddles.

## Known limits

- Steering is direct 1:1 by default (`steer_direct = 1`, with the per-vehicle lock): no game smoothing.
  `steer_direct = 0` goes back to the game's own steering (its virtual stick and smoothing), read at start.
- Pedals have 8 bits (256 steps).
- A PlayStation pad (DualSense, DualShock 4) stays read by VODKA itself: the mod cannot mute its stick or triggers
  while you drive (see `input_path`). With the launcher's "PlayStation: Native" setting (`LARP_DUALSENSE=native`),
  VODKA drops every other pad, the wheel included, while one is connected.
- In manual modes, in reverse the throttle drives backward; electric cars have no gearbox to take over.
- If the exact vehicle → gearbox link fails (another game build), the gearbox is recognised only after a moment of part
  throttle.
- Kerosene compatibility: **checked in game** (Kerosene re-hooks XInput every ~10 s and calls through the mod's hook; the mod leaves it in place while its own hook is still called).

## Credits and license

- Manual-6 by jackonick (gearbox hook and game research); wheel-support by ChuangHoward902 (DirectInput force
  feedback); VODKA (seat detection); Wheel Bridge by maruyamajin (full throttle for turbos, silent handbrakes); VISE by
  letilav0 (the game's turn-signal function, MIT); ikt's GTA V *Manual Transmission & Steering Wheel Support* mod as the design
  reference.
- GPL-3.0-or-later.

## Support

Enjoying the mod? / Le mod vous plaît ? https://ko-fi.com/kipavy
