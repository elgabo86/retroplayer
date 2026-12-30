# RetroPlayer (Rust + egui)

Navigateur et lecteur de bandes-son rétro (joshw.info) avec lecture réelle et
boucle « comme dans le jeu ».

Dépôt standalone `elgabo86/retroplayer` : l'application et `libretrozxtune.so`
sont compilées et publiées ici en image OCI
(`ghcr.io/elgabo86/retroplayer:latest`) ; l'image Gablue la copie par
`COPY --from` (aucune compilation RetroPlayer/zxtune dans les variantes Gablue).
Le `.desktop` et l'icône installés restent dans le dépôt Gablue.

## Ce que fait cette version

- recherche dans 39 000+ archives (base SQLite existante réutilisée) ;
- téléchargement + extraction 7z (pur Rust) et lecture des `.m3u` de joshw.info,
  donc les **vrais titres de pistes** (au lieu du nom de l'archive) ;
- lecture par `rodio` sur le PCM rendu **en process** par `libretrozxtune.so`
  (zxtune + shim C : plus de CLI, plus de WAV temporaire) ;
- **boucle ON par défaut** ; boucle naturelle en flux continu pour les modules
  zxtune : le moteur reste vivant et le driver émulé boucle seul (SPC, PSF, USF,
  NSF, GBS…), comme zxtune-qt ; la fenêtre affichée (détectée dans le rendu pour
  SPC/PSF, en-tête VGM/GENH, `.m3u` recalé) sert à l'interface, au seek et à
  l'export ;
- barre de progression sur la piste entière avec la fenêtre de boucle
  surlignée : le curseur revient au début de la boucle (pas à 0) et indique le
  numéro de tour ;
- fenêtre A/B enregistrée en base (raccord PCM de 2 ms) et repli PCM pour les
  formats vgmstream ;
- les fichiers PSF/USF sont rendus sans fondu de fin (`looped=1` dans le moteur) ;
- repli sur `vgmstream-cli` (fourni par l'image Gablue) pour les formats que
  zxtune ne lit pas (`.txtp`, `.vgmstream`, `.ss2`, `.ast`…), avec les points de
  boucle exacts du fichier ;
- export MP3 (VBR `-q:a 0` ou CBR 320) ou FLAC par ffmpeg, tagué (titre /
  compositeur / album) : **piste entière** ou **boucle active** (fichier qui se
  répète proprement, suffixe ` (boucle)`).

## Dépendances

- `libretrozxtune.so` : compilée dans `Containerfile` (`zxtune-lib/` +
  `scripts/build-zxtune-lib`) et fournie par l'image OCI en `/usr/lib64/`. En
  dev : `~/.cache/retroplayer/bin/libretrozxtune.so` ou `$RETROPLAYER_ZXTUNE_LIB`.
- `vgmstream-cli` (fourni par l'image Gablue) pour les conteneurs que zxtune ne
  lit pas : `.txtp`, `.fsb`, `.bfstm`, `.btsnd`, `.hca`, `.at3`, `.ast`…
  (`$VGMSTREAM` pour en imposer un).
- ffmpeg pour l'export ; `libdl` (glibc) pour charger `libretrozxtune.so`.
- Pour compiler : `cargo` + les en-têtes ALSA (fournis par `brew install alsa-lib`,
  utilisés seulement à la compilation ; la libALSA du système est liée).

## Utilisation

```
./build.sh
./run.sh
```

- double-clic sur une archive → téléchargement, extraction, liste des pistes ;
- les durées absentes des `.m3u` (PSF, XA, sets sans playlist) sont mesurées en
  tâche de fond par `decode::probe` (~15 ms/piste, ouverture du module sans
  rendu) puis stockées en base ;
- clic sur une piste → décodage (0,1–0,5 s) puis lecture, boucle active ;
- boucle : bouton du lecteur, fenêtre du format, période détectée ou A/B posée à
  la souris et mémorisée par piste ;
- export : dossier cible + « exporter la piste » ou « exporter la boucle » en
  MP3/FLAC.

## Build de l'image OCI

```
buildah build --file Containerfile --format docker --tag localhost/retroplayer-image:latest .
```

Le workflow `.github/workflows/build.yml` construit cette image à chaque push
`main` et la pousse sur `ghcr.io/elgabo86/retroplayer:latest` ; Gablue l'épingle
par digest dans son `Containerfile-gablue`.

## Cache

`~/.cache/retroplayer/`

- `retroplayer.db` — base (partagée avec l'ancienne version) + tables `tracks` et `loops` ;
- `archives/<id>/x` — archives extraites (conservées : rejouer ne re-télécharge pas) ;
- rien pour l'audio : les pistes décodées restent en mémoire (LRU, 1024 Mo), un WAV
  temporaire dans `/dev/shm` ne sert qu'à vgmstream puis disparaît ;
- `bin/libretrozxtune.so` — décodeur en dev.

Un cache `gtracker` laissé par l'ancien nom est repris par un `rename` atomique au
premier lancement (`~/.cache/gtracker` → `~/.cache/retroplayer`, idem pour la base).

## Notes techniques

- Le shim (`zxtune-lib/shim.cpp`) expose `zx_open_file`, durée/tags, renderer PCM
  continu et seek ; il résout les `_lib=` des USF/PSF depuis le dossier du module.
- Boucle naturelle : `LiveStream` (thread producteur + anneau borné) tire le PCM
  de `zx_player_render` avec `looped=1`, sans saut PCM ni fondu. Le mode PCM
  (`LoopSource`) reste pour les A/B manuels et vgmstream.
- Les `.m3u` arrondissent à la seconde : `loopdetect::refine_announced` recale la
  période sur le rendu (Kirby NES annonce 38 s pour 38,318 s).
- `.m3u` indexés à partir de 0 (GBS) : zxtune compte à partir de 1 (`#0` invalide),
  sinon chaque piste joue le morceau précédent et le titre ne correspond plus au
  temps. Le shim accepte `#1` pour les formats multitrack (GBS) et le chemin
  simple pour les monomodules (SPC/PSF/USF).
- Le tag ID666 des SPC (`0xA9`) est la durée de jeu avant fondu, **pas** la période
  musicale (Kamek : 21 s annoncés pour 8,548 s réels) : la période se détecte dans
  le rendu.
- Le blanc numérique de tête du rendu zxtune (28 à 75 ms, montée en régime du
  moteur) est retiré du PCM et les fenêtres absolues suivent le décalage.
