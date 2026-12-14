# Checklist de test du volant (pour mon frère)

Tu as besoin de : GTA VI sur VODKA, le volant PXN V99 en **mode PC** (pilote PXN PC installé), branché **avant** de
lancer VODKA. Les fichiers se trouvent dans `VODKA\mods` : `gta6_wheel.dll` (à copier), puis `gta6_wheel.ini` et
`gta6_wheel.log` (créés au premier lancement).

À chaque nouvelle version : remplace la DLL, **supprime l'ancien `gta6_wheel.ini`** (pour repartir des réglages par
défaut de la version), lance le jeu.

## Version 1 : sonde seulement (on apprend ce que fait ton volant)

1. Copie `gta6_wheel.dll` dans `VODKA\mods`, lance le jeu une fois, quitte. Ouvre `gta6_wheel.ini`, mets `probe = 1`
   dans la section `[debug]`, enregistre.
2. Lance le jeu, charge une partie, monte dans une voiture (tu n'as pas besoin de conduire). La voiture reste au point
   mort dans cette version, c'est normal ; ne cherche pas à rouler.
3. Fais chaque geste **un à la fois, en attendant 2 secondes entre deux** :
   - volant de butée gauche à butée droite, lentement, deux fois ;
   - chaque pédale à fond, puis relâchée : accélérateur, frein, embrayage ;
   - chaque position du levier : R, 1, 2, 3, 4, 5, 6, avec retour au point mort entre chaque ;
   - chaque palette, une fois ;
   - chaque bouton du volant, une fois.
4. Quitte le jeu et envoie-moi `gta6_wheel.log`.

## Version 2 : réglages du volant + retour de force (essai de conduite, 10 min)

Nouveau `.ini` fourni avec cette version (axes, levier, palettes, boutons issus de ton journal), retour de force actif.

1. Remplace la DLL, **supprime l'ancien `.ini`**, lance le jeu, charge une partie.
2. Conduis environ 10 minutes : en ville, sur autoroute, un accident, des bordures de trottoir.
3. Pour chaque point, note si c'est bon, moyen ou mauvais, et décris ce qui cloche :
   - réponse de la direction (précise, molle, saccadée, trop sensible ?)
   - pédales : accélérateur, frein, embrayage (sens, zone morte, course) ;
   - chaque vitesse : R, 1, 2, 3, 4, 5, 6 (passe-t-elle ? au bon endroit ? le moteur réagit-il ?) ;
   - embrayage : libère-t-il le moteur ? calage, refus de passer sans embrayage ;
   - changement de mode (levier en H, séquentiel, automatique) avec la combinaison de boutons ;
   - force de rappel au centre (trop forte, trop faible, selon la vitesse) ;
   - vibrations (chocs, bordures) ;
   - oscillations ou tremblements du volant, à l'arrêt ou en roulant ;
   - marche arrière : l'accélérateur fait-il reculer ? freiner jusqu'à l'arrêt fait-il reculer tout seul (ça ne doit pas) ?
   - à pied et en passager : le volant ne doit rien faire, la manette / le clavier fonctionnent normalement.
4. **Test Kerosene** (si tu l'utilises, à faire une fois avec le mod actif) :
   - le jeu démarre et le mod se charge (`gta6_wheel.log` contient des lignes de cette session) ;
   - la **caméra à la première personne** fonctionne en voiture et à pied ;
   - aucun conflit de touches : les touches de Kerosene (menu, noclip, etc.) font toujours ce qu'elles font, et le mod ne
     réagit pas à leur place (la touche du mode de boîte du faux volant, `Insert` par défaut, n'est utilisée qu'en mode
     faux volant) ;
   - volant, vitesses et retour de force marchent comme sans Kerosene.
5. Quitte le jeu et envoie-moi `gta6_wheel.log` **et** tes notes.
