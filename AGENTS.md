# RetroPlayer — contrat du dépôt

Navigateur et lecteur de bandes-son de jeux rétro (joshw.info), GUI egui.
Le code vit **ici** dans le dépôt `elgabo86/retroplayer` ; l'application est
publiée sous forme d'image OCI (`ghcr.io/elgabo86/retroplayer`, binaire
`retroplayer` + `libretrozxtune.so`) et **consommée par Gablue** via
`COPY --from` (aucune compilation RetroPlayer/zxtune dans les builds d'image
Gablue). Le `.desktop` et les icônes installés restent dans le dépôt Gablue
(`files/system/all/usr/share/...`).

Architecture : `libretrozxtune.so` (zxtune épinglé compilé + shim C maison,
`zxtune-lib/`) rend le PCM en process. En boucle naturelle, `Player` laisse le
moteur zxtune vivant (`LiveStream`) : le driver émulé boucle seul, comme
zxtune-qt. Le PCM fini + `LoopSource` (raccord PCM 2 ms) reste pour les A/B
explicites, les formats vgmstream et les exports (`rodio` joue dans les deux cas).

## Nom et périmètre

L'application s'appelle **RetroPlayer** : paquets `retroplayer` /
`retroplayer-core`, binaire `retroplayer`, app_id Wayland `retroplayer`, cache
`~/.cache/retroplayer`, variables `RETROPLAYER_*`.

Elle a porté le nom **GTracker** du 22/11 au 09/12/2026, avec un arrangeur
multitrack (mixer, tempo, découpe, projet) : cet arrangeur est **retiré** sur
demande user (09/12), le retour au simple lecteur est fait dans un seul commit
(jamais de renommage partiel, l'image pointerait sur un binaire absent).

Les données déjà sur le poste sont reprises, pas perdues : `util::cache_root`
renomme `~/.cache/gtracker` → `~/.cache/retroplayer` au premier lancement (et
`gtracker.db` → `retroplayer.db`), et `GTRACKER_CACHE`/`GTRACKER_RAM_MB` restent
acceptés en repli. Les exports déjà présents dans `~/Musique/GTracker/` ne
bougent pas ; les nouveaux vont dans `~/Musique/RetroPlayer/`.

## Publication de l'image OCI

- `Containerfile` (racine), multi-stage, construit l'image `scratch` publiée
  sur `ghcr.io/elgabo86/retroplayer:latest` par `.github/workflows/build.yml`
  (push `main`, PR pour validation, `workflow_dispatch`) :
  - `zxtune-lib/` (`Makefile`, `shim.cpp`) copié dans `/w/shim` + `scripts/build-zxtune-lib`
    compile zxtune (archive GitHub épinglée `af8dbbc463e17cd1766229c9939ed28418ec1de8`,
    sha256 vérifié, patch GCC 16 `include/string_type.h`) + shim C →
    `/out/libretrozxtune.so` (~18 Mo, deps `libstdc++/libm/libgcc_s/libc` seulement).
  - `scripts/build-retroplayer` (`alsa-lib-devel` + `pkg-config` pour `cpal`,
    `cargo build --release --locked`) → `/out/retroplayer`. **`assets/` est
    obligatoire** : l'icône est embarquée par `include_bytes!`.
  - l'image finale ne contient que `/usr/bin/retroplayer` et
    `/usr/lib64/libretrozxtune.so` ; la chaîne Rust/C++ n'est pas publiée.
- Le workflow pousse `latest` et logge le digest dans la sortie ; Gablue épingle
  `ghcr.io/elgabo86/retroplayer:latest@sha256:<digest>` dans son
  `Containerfile-gablue` (bump hebdo par `bump-image-digests.yml` dans Gablue).
  Le paquet GHCR doit rester **public** (sinon les builds Gablue ne peuvent pas
  tirer l'image sans login préalable).
- `libzxtune.rs` charge le `.so` par `dlopen` (`RETROPLAYER_ZXTUNE_LIB`,
  `~/.cache/retroplayer/bin`, voisins du binaire, `/usr/lib64`…). En local :
  copier la lib compilée dans `~/.cache/retroplayer/bin/libretrozxtune.so` ou
  pointer `RETROPLAYER_ZXTUNE_LIB`.
- Décodeur de secours : `vgmstream-cli`, fourni par l'image Gablue
  (`files/scripts/build-vgmstream` là-bas) et trouvé par PATH ; ce dépôt ne le
  compile pas.
- `.desktop` et icônes : dans Gablue (`files/system/all/usr/share/applications/retroplayer.desktop`
  avec `StartupWMClass=retroplayer`, `.../icons/hicolor/scalable/apps/retroplayer.svg`).
  L'app_id Wayland est fixé dans `main.rs` (`ViewportBuilder::with_app_id`) : sans
  lui KWin ne rattache pas la fenêtre au `.desktop` et affiche l'icône générique.
- Icône : `assets/make-icon.py` (PIL, supersampling 4×) écrit `assets/icon.rgba`
  (128×128, embarquée), `assets/icon-512.png` et `assets/icon.svg` ; la copie
  installée dans l'image Gablue
  (`files/system/all/usr/share/icons/hicolor/scalable/apps/retroplayer.svg`)
  vit dans le dépôt Gablue et doit être recopiée après toute retouche.

## Layout

- `crates/core` — bibliothèque : base SQLite (`db`), scraping joshw.info (`joshw`),
  téléchargement/extraction 7z + `.m3u` (`archive`, `m3u`), pont FFI zxtune
  (`libzxtune`), décodage (`decode`), lecteur (`player` : boucle, pads/speed),
  boucle (`loopdetect`, `psf`, `genh`), tempo (`tempo` : BPM estimé sur les
  onsets), découpe sur attaques (`slice`), export MP3/FLAC + tags (`convert`),
  divers (`util`, `model`, `vgmstream`).
- `crates/gui` — binaire `retroplayer`, egui/eframe **Wayland natif** (`eframe`
  avec la seule fonctionnalité `wayland` : la règle de la maison interdit X11, et
  un client XWayland n'est qu'un `WM_CLASS` pour KWin). Une seule fenêtre :
  `main.rs` (état, panneaux, jobs), `theme.rs` (palette sombre + style),
  `widgets.rs` (waveform/timeline, transport, pastilles, mètres de canaux,
  plan d'activité, tuiles de pad, égaliseur/spinner), `meter.rs` (visualiseur
  par canal en tâche de fond), `activity.rs` (plan d'activité des canaux en
  tâche de fond : rendu solo de chaque canal sur l'axe affiché).
- `zxtune-lib/` — sources du shim (`shim.cpp`, `Makefile`) copiées dans l'arbre
  zxtune par `scripts/build-zxtune-lib` ; la lib compilée se pose sur le poste en
  `~/.cache/retroplayer/bin/libretrozxtune.so` (ou via
  `RETROPLAYER_ZXTUNE_LIB`), l'image OCI la fournit en `/usr/lib64/`.
- `scripts/` — `build-zxtune-lib` et `build-retroplayer`, utilisés par
  `Containerfile` ; `Containerfile` + `.github/workflows/build.yml` publient
  l'image OCI.

## Interface (ce que l'utilisateur voit)

Refonte complète du 30/12/2026 (demande user : « pas très dynamique et réactive
cette interface, refait là entièrement comme un pro ») : thème sombre soigné
(`theme.rs`, palette `#0b0e14`/`#111620`/accent bleu/ambre pour la boucle),
cartes et pastilles arrondies, transitions animées, trois colonnes + lecteur en
bas.

- Barre supérieure : marque + seul le bouton « Mettre à jour » (la navigation
  et la recherche vivent uniquement dans la colonne de gauche).
- Colonne de gauche : navigation complète (`left_nav`, `big_nav_button`) —
  trois grands boutons **Catalogue / Téléchargés (N) / Playlist (N)**, la
  recherche multi-mots (Ctrl F), le filtre console, le tri nom / console / date
  et les compteurs n'apparaissent que dans cette colonne (vue Catalogue) ;
  dans Téléchargés, recherche multi-mots dédiée (`cached_query`, Ctrl F) et
  bouton « rafraîchir ». **Deux vues séparées**
  (`show_tracks`) — la liste **Catalogue / Téléchargés** (lignes dessinées,
  pastille de console colorée stable par console, point vert si l'archive est
  en cache, sélection = barre d'accent ; double-clic → téléchargement,
  extraction, playlist) ou la **playlist** de l'archive ouverte (`tracks_panel` :
  en-tête `tracks_entry`, compositeur/album/tags, mini-égaliseur animé sur la
  piste en lecture, **spinner + ligne ambrée** pendant le chargement
  `loading_track` : le clic suivant est ignoré pendant qu'elle charge, le
  lecteur affiche « Chargement · titre » avec barre indéterminée). Ouvrir une
  archive (`Msg::Tracks`) fait **prendre le dessus** à la playlist ; un grand
  bouton **Retour** plein accent (toute la largeur) revient à la vue liste, et
  le bouton **Playlist (N)** y ramène. La colonne numéro de la liste des pistes
  s'élargit au-delà de 99 entrées pour ne pas chevaucher la durée (`num_extra`).
  Dans la vue **Téléchargés**, ouvrir une archive ne bascule **pas** sur
  Catalogue (vécu 30/12 : « ça me ramène dans le catalogue »). La liste des
  téléchargés reprend le style du catalogue en **une seule ligne** (pastille de
  console, titre tronqué, `N pistes · taille` à droite, bouton supprimer /
  confirmer), avec sa recherche dédiée (`cached_panel`). **Au lancement**,
  si des archives sont déjà extraites, l'application ouvre directement la vue
  **Téléchargés** au lieu du Catalogue.
- Colonne centrale : **le pad rythmique en permanence** (plus d'onglet
  Pistes/Pad).
- **Téléchargement/extraction** : double-cliquer une archive non extraite passe
  par `Job::Open` → `archive::ensure` qui rapporte la progression (octets
  téléchargés / total si `Content-Length`, sinon indéterminé avec les Mo reçus ;
  puis extraction 7z fichier par fichier sur le total décompressé). Pendant
  `opening_id` : spinner + pourcentage + barre sur la ligne du catalogue, carte
  centrée « Téléchargement du soundtrack » avec titre, étape et barre (ou barre
  indéterminée animée), et barre de progression dans la barre d'état (18/12
  vécu : « on ne voit pas que c'est en train et pas de progression »). La carte
  laisse place à la liste des pistes dès `Msg::Tracks`.
- Détails (droite) : fiche de l'archive sélectionnée à gauche (pastille console,
  date, tags, fichier/URL, statut cache + suppression), export (format MP3 VBR /
  MP3 320 CBR / FLAC, dossier cible, boutons « Exporter la piste » / « Exporter la boucle »,
  mention des canaux coupés exclus de l'export), raccourcis clavier.
- Lecteur (bas) : titre + archive réellement en lecture (`playing_title` /
  `playing_archive`, conservés même si une autre archive est ouverte pendant la
  lecture), info boucle/tour, **barre de progression waveform** (voir plus
  bas), transport (bouton lecture/pause circulaire animé, Début, ±5 s, pastille
  Boucle, A/B/Appliquer, volume, temps écoulé / axe), puis **mélangeur de
  canaux** : un mètre vertical animé par canal + nom (numéro seul au-delà de 8
  canaux, nom complet en infobulle), clic = couper/réactiver, bouton
  « Démuter tout » à gauche (actif dès qu'un canal est coupé) pour remettre le
  masque à 0 et réactiver tous les canaux d'un coup. Au-dessus, le **plan
  d'activité** (`widgets::channel_map`, `activity.rs`) montre une ligne par canal
  avec des barres colorées proportionnelles au niveau (matrice 960 colonnes),
  grille temporelle, fenêtre de boucle et tête de lecture alignées sur la
  waveform (clic/glisser = seek ; lignes qui apparaissent au fur et à mesure de
  l'analyse en tâche de fond). Sa hauteur est **étirable à la souris** par la
  poignée au-dessus (`map_extra`, double-clic = hauteur par défaut) ; le
  panneau lecteur suit (`channel_map_height(lanes, extra)`).
  La ligne de transport porte aussi le **contrôle de vitesse** (curseur
  logarithmique 0,5x–2,0x, bouton `1x` pour revenir à la normale, valeur
  conservée entre pistes ; `Player::set_speed` délègue à rodio, la hauteur
  suit comme sur une platine vinyle) et le bouton **Pad**.
- **Boucle** : **ON par défaut** (demande user, 30/12/2026 ; elle était OFF
  depuis le 19/11). Fenêtre par défaut =
  A/B enregistrée en base → boucle du format (VGM, GENH) → période détectée
  dans le rendu (PSF, SPC, séries sans info) → longueur du `.m3u` recalée →
  fichier entier. Pour un module zxtune sans A/B (`natural`), la lecture
  bouclée laisse le moteur tourner en continu (`LiveStream` : le driver émulé
  boucle seul, position enroulée modulo la fenêtre pour l'UI, seek par
  `SetPosition`) ; le PCM fini reste pour les A/B, vgmstream et l'export. Le
  mode est global (piste suivante incluse). Une piste se termine **net**, sans
  fondu de sortie (demande user, 20/11) ; la couture d'un A/B PCM a un fondu
  croisé de 2 ms (voir plus bas). **Affichage en boucle** : l'axe temporel va du
  début de la piste à la fin de la boucle (`display_axis` : `[0, window.end]`) —
  l'avant-boucle reste visible dans la progression, la fin de boucle tombe au
  bord droit de la barre et la waveform s'arrête là (jamais le rendu au-delà de
  la boucle) ; la région de boucle est teintée à partir de `window.start`, le
  curseur repart au début de la boucle (pas à 0) et la waveform est recalculée
  sur `[0, window.end]` (`waveform_range`). Hors boucle, l'axe reste le rendu
  complet. Basculer Boucle ou appliquer un A/B relance waveform + plan
  d'activité + BPM sur le nouvel axe. Le pad choisit sa **zone** : `Boucle`
  seule (sans l'avant-boucle) ou `Tout` (piste entière), via `pad_source_window`
  et `pad_whole` (demandes user 30/12 : FF8 « boucle juste mais visuellement
  fausse », puis « montre la partie avant la boucle dans la progression »).
  **USF N64** : `decode_lib` rend **15 s de plus** que la durée annoncée pour
  que la vraie boucle (parfois presque toute la piste, ex. DKR « Walrus Cove »
  79,61 s sur 80 s, « Frosty Village » 102,19 s sur 108 s) se répète avec assez
  de recouvrement ; la détection travaille sur ce PCM prolongé puis le PCM est
  retaillé à la durée du rip. `decode::compute_window` utilise
  `detect_with_score(..., 0.70)` (la synthèse N64 varie entre passes : Kirby 64
  « Boss » 0,47→63,42 s) et **n'accepte la période que si elle couvre ≥ 40 % de
  la durée annoncée** et tient dans le PCM retaillé : un motif court trompe
  l'enveloppe (DKR « Options, Level Selection » : 16 s sur 63 s → repli sur
  toute la piste ; « Title Theme » : 21 s sur 68 s → idem). Pour les USF,
  `loopdetect::waveform_fix` recale en plus la période à l'échantillon près et
  déplace un début de boucle que l'enveloppe RMS aurait posé sur une intro au
  même motif rythmique. Fossil Canyon : intro 7,65 s puis boucle 73,60 s,
  affichée sur la progress bar. La détection USF se fait avant le retrait du
  blanc de tête (Kirby « Boss » échoue après ce glissement de 17 ms), puis la
  fenêtre est décalée avec le PCM. Quand une fenêtre USF est détectée, la
  lecture passe sur le PCM (`usf_window` force `natural=false`).
- **A/B** : deux bords réglables à la souris, mémorisés par piste dans `loops`
  (`db.set_loop_window`) ; le bouton « piste entière » efface la ligne pour que
  le morceau complet redevienne accessible. Les marqueurs A/B brouillons sont
  dessinés sur la timeline.
- **Barre de progression** (`widgets::timeline`) : axe = piste entière (ou sa
  durée réelle `axis_end` pour un rendu zxtune plus long qu'un NSF/SPC/GBS),
  **waveform** en 560 colonnes normalisée sur le pic (`waveform_peaks`),
  région de boucle teintée en ambre avec poignées et liserés, barres jouées en
  bleu accent, marqueurs A/B, tête de lecture avec halo, bulle de temps au
  survol (centièmes), clic/glisser = seek absolu. Le curseur revient au
  **début de la boucle** (pas à 0) à chaque tour et le libellé indique le numéro
  de tour.
- **Canaux** : pour les formats dont zxtune expose `ChannelsNames` (SPC 8 DSP,
  PSF 24/48 SPU, GSF 6, VGM/libvgm, GME, OpenMPT/XMP, SID, ASAP, 2SF/SDSF/NCSF…),
  **PS1** : PSF expose les 24 voix matérielles SPU (`SPU 1`…`SPU 24`, 48 pour
  PS2). Ce ne sont pas des instruments fixes : le driver du jeu affecte les voix
  aux notes à la volée (souvent en tourniquet), donc l'instrument change de
  voix au fil de la musique — vérifié sur Ape Escape « Time Station » : seules
  2 voix portent les nappes tenues, les autres reçoivent des percussions/notes
  courtes en rotation. Le masque `ChannelsMask` zxtune (`spu_set_mute_mask`,
  bit N = voix N) est bien par voix ; l'infobulle le rappelle pour `SPU*`.
  un clic sur un canal bascule son bit dans `ChannelsMask` (bit à 1 = muet). En
  flux live zxtune (`Player::set_channel_mask` → `zx_player_set_channels_mask`
  → `Parameters::Set<ChannelsMask>` sur le conteneur local du renderer), le
  changement s'applique **en direct** au tick suivant sans couper le flux. En
  mode PCM (A/B manuel, vgmstream), le masque est mémorisé pour le prochain
  flux live et l'export. Le masque est remis à 0 à chaque nouveau morceau.
- **Visualiseur par canal** (`meter::ChannelMeter`) : un thread dédié ouvre le
  même module avec N renderers zxtune solo (`ChannelsMask = !(1<<i)`), suit la
  position absolue de lecture (`Player::position_abs`, cible -1 en pause) et
  publie un niveau crête lissé 0..1 par canal toutes les 36 ms ; attaque
  immédiate, relâchement ×0,78. Les renderers sont créés dans le thread (jamais
  de gel de la GUI) ; un décalage > 140 ms (seek, boucle PCM) resynchronise par
  `seek_ms`. Les canaux coupés gardent leur mètre actif en gris.
- **Pad rythmique (slicer, style Fruity Slicer / Serato Sample)** : colonne
  centrale **en permanence** (la playlist est une vue séparée de la colonne de
  gauche) ; le bouton **Pad** du transport et la touche `P` quittent le mode
  pad actif pour revenir à la lecture globale. **Afficher le pad ne coupe pas
  la musique** : tant qu'on ne clique pas une tranche, la lecture globale
  continue ; la tuile sous la tête de lecture est allumée avec sa progression
  pendant qu'elle joue (`active_idx` hors `pad_active`). Le premier pad cliqué
  joue sa tranche immédiatement (`Player::pad_enter`, que la piste joue ou non :
  jamais de clic mis en file derrière la musique, vécu 30/12). **Mode Suivre**
  (`pad_follow`, activé par défaut) : si la piste globale jouait, la tranche
  cliquée reprend à la **même phase rythmique** (aimant sur le temps proche)
  au lieu de couper le son et repartir du début ; en PCM la bascule passe par
  `shared.seek` dans la source en cours (aucune coupure), en flux live il faut
  basculer sur le PCM à cette phase. Désactivé : la tranche démarre à son début.
  La grille active n'est jamais remplacée sous les doigts par l'arrivée
  asynchrone du BPM (`ensure_pad_slices` : tant que `pad_active`, une clé
  différente attend la sortie du pad). **Zone** : `Boucle` (fenêtre de
  boucle seule, sans avant-boucle) ou `Tout` (piste entière, grille calée sur
  le début de boucle pour rester alignée), via `pad_source_window` / `pad_whole` ;
  `Auto` découpe la même zone. Découpe en tuiles colorées avec mini-waveform
  de chaque tranche : grille **4 / 8 / 16 / 32 / 64** calée sur les **mesures**
  (4 temps) quand la zone en compte plusieurs, sinon sur les temps
  (`ensure_pad_slices`, dernière tranche partielle possible, max 128 tranches)
  ou **Auto** (`slice::detect_slices` : attaques RMS 10 ms, pics au-dessus du
  seuil espacés de ≥ 120 ms, jusqu'à 31 tranches). La grille est aussi
  **décalée de la phase des attaques** (`bpm_phase` renvoyé par
  `tempo::estimate_info`, phase du peigne temporel) : les coupes tombent sur
  les temps au lieu de ~40 ms avant l'attaque (vécu Ape Escape « Fossil
  Field », coupures perçues à côté) ; quand deux pics d'attaque sont forts
  dans un temps (temps + croche, vécu Ape Escape « Time Station » : 0,125 et
  0,625 temps), la phase retenue est le **premier** pic ≥ 70 % du max en
  partant du début de la boucle, pas le plus fort, pour garder la grille sur
  le temps et non sur le contretemps ; une phase inférieure à un temps est
  absorbée dans la première tranche (pas de micro-pad d'intro). BPM estimé en
  tâche de fond (`tempo::estimate`, enveloppe RMS **5 ms** — 10 ms lissait les
  attaques des breakbeats et donnait l'alias 2/3 —, onset centré) en deux
  temps : **ancre par autocorrélation** 60–220 puis repli 60–180 pour l'ordre
  de grandeur et l'octave (Yoshi SNES « Underground » = 97,66 BPM / 18
  mesures ; « Walrus Cove » = 97,99), puis **affinage cohérent en phase** dans
  ±8 % autour de l'ancre : FFT/DFT des onsets aux 8 harmoniques du temps
  (poids 1/k) maximisée sur la phase du temps, chaque candidat (y compris les
  nombres entiers de mesures voisins) re-raffiné par DFT exacte et vérifié
  par un **peigne temporel** (onset lissé ±25 ms sur la grille moins la
  moyenne globale, phase balayée). Corrige le biais d'enveloppe (Ape Escape
  « Fossil Field » : 163,57 → 165,00 BPM / 116 mesures ; « T-Rex's Lair » :
  126,34 → 118,74 ; « Thick Jungle » : 120 → 118,66) sans sauter sur les
  alias polyrythmiques 3/2 (Taj 90,98 et non 136,5) ni doubler Fossil Canyon
  (61,96 / 19 mesures). **Octave** : sous 90 BPM, si l'onset brut replié à un
  demi-temps porte une attaque ≥ 75 % du pic (deux attaques fortes par temps,
  donc temps perçu au double), le tempo est doublé (vécu Banjo-Tooie :
  « Klungo » 65 → 130, « Opening » 67,5 → 135 / 29 mesures, « Ordnance
  Storage » 62,5 → 125, « Clockwork Kazooie » 72,5 → 145, « Honey B.'s Hive »
  65 → 130 ; Fossil Canyon reste à 62, son demi-temps plafonne à ~68 %).
  Calage sur un nombre entier de mesures 4/4 seulement
  à moins de 0,03 mesure et si le score cohérent garde ≥ 97 % (l'ancienne
  tolérance de 2 % des mesures tordait Fossil Field de 164,0 à 163,57 pour
  115 mesures au lieu de 116) ; mesure sur la boucle seule, pas
  l'avant-boucle. Affiché dans un champ éditable (`bpm_scale`, boutons `/2`,
  `x2`, `auto`) : corriger le tempo recalcule la grille. Un clic gauche (ou touche
  `1-4 / QWER / ASDF / ZXCV` pour les 16 premières) sur un pad :
  - hors mode pad, `Player::pad_enter` démarre la tranche cliquée
    immédiatement ; en mode pad actif, le pad cliqué s'enchaîne à la couture
    suivante (`Player::pad_trigger`, file FIFO `Shared::pad_queue`, verrou pris
    seulement à la couture) : plusieurs pads cliqués d'avance s'enchaînent dans
    l'ordre ; file vide = la dernière tranche se répète. **Mode Mono**
    (`pad_mono`) : chaque appui (clavier ou clic) prend directement la main sur
    la tranche choisie (`Player::pad_mono_take`) par `shared.seek` dans la
    source en cours (aucun trou) et **repart toujours du début de cette
    tranche** (retrigger ; reporter la phase de la tranche précédente donnait
    l'impression de « reprendre » au milieu d'un pad quand on revenait dessus,
    vécu 30/12). **Clic droit**
    sur un pad : `Player::pad_stop` vide la file et met
    la sortie en pause immédiatement (stoppe l'enchaînement ; le pad suivant
    cliqué repart tout de suite). Les pads en attente portent un badge d'ordre,
    le pad actif un halo et sa progression ; la file affichée est synchronisée
    sur `loop_turns` (chaque couture = un tour). Changer de découpe, de zone, de
    BPM ou quitter le mode pad (`Player::pad_leave`) rend la boucle de base et,
    si elle bouclait naturellement, reprend le flux zxtune à la position
    courante. En mode pad le visualiseur de niveaux est en veille (il suit le
    flux live) ; le plan d'activité reste affiché.
- Export : dossier cible (dossier Musique XDG + `RetroPlayer`), MP3 (VBR
  `-q:a 0` ou CBR 320) ou FLAC via ffmpeg, tagué titre / compositeur / album.
  Deux boutons : **piste** (rendu complet) et **boucle** (fenêtre active
  détectée/format/A/B, suffixe ` (boucle)` dans le fichier) pour un fichier qui
  se répète proprement. Les deux appliquent le **masque de canaux courant** :
  `convert::export` / `export_loop` / `export_segments` prennent `channels_mask`
  et passent par `decode_with_mask` (cache RAM clé = hash + `:m<masque>`), le
  rendu refait avec le masque avant ffmpeg.

## Build / test

```
./build.sh                      # dev local : génère .build/alsa/alsa.pc (en-têtes de brew) puis cargo build --release
cargo test -p retroplayer-core  # loopdetect, m3u, liens et noms joshw, décodage
./check.sh                      # tests des deux crates, doit finir par OK
cargo run -p retroplayer-core --example loopcheck -- /chemin/piste.psf   # fenêtre + tours
cargo run -p retroplayer-core --example probe -- /chemin/piste.spc        # durée sans rendu
cargo run -p retroplayer-core --example inspect -- /chemin/fichier.vgz
cargo run -p retroplayer-core --example scancheck -- <id>                 # pistes vues dans une archive
./run.sh
```

Image OCI locale : `buildah build --file Containerfile --format docker --tag retroplayer-image .`
(le build CI fait la même chose puis pousse `ghcr.io/elgabo86/retroplayer:latest`).
Dans l'image Gablue, le build ne passe pas par `build.sh` : le `Containerfile`
de Gablue copie `/usr/bin/retroplayer` et `/usr/lib64/libretrozxtune.so` depuis
l'image OCI épinglée (le bricolage `alsa.pc` ne sert qu'à Kinoite local, où les
en-têtes manquent).
Vérification headless préférée à la GUI : `loopcheck` imprime la fenêtre détectée
et le nombre de tours en quelques centaines de ms.

## Règles et pièges (vécu)

- `cpal` exige les en-têtes ALSA absents de Kinoite : headers de brew + `libasound.so.2`
  du système lié via un `alsa.pc` généré. Ne pas remplacer par la libasound de brew
  (les plugins PipeWire sont ceux du système).
- **Shim zxtune** : les formats multitrack (GBS) exigent le sous-chemin `#N`
  même pour la piste 1, tandis que les monomodules (SPC/PSF/USF) refusent `#1` ;
  `libzxtune::Module::open` essaie donc le chemin simple puis `#1` pour
  `subsong == 1`. Les fichiers additionnels (`_lib` des USF/PSF) sont résolus
  par le shim depuis le dossier du module (`Module::AdditionalFiles` +
  `DirFiles`) : sans ça « Failed to resolve additional files ». `looped=1` =
  moteur infini sans fondu de fin ; `zx_player_render` rend des trames stéréo
  16 bits et un retour 0 ne tue pas le thread producteur (il attend un seek).
- Compteurs VGM en échantillons 44,1 kHz à partir de la v1.50 ; en ticks avant.
- L'API egui 0.37 est centrée `Ui` : `App::ui(&mut self, ui, frame)`, `Panel::top(..).show(ui, ..)`,
  `CentralPanel::show(ui, ..)`.
- Le dossier `folder` de la base est la source de l'URL (`a`…`z`, `0-9`, `zzz_*`) ;
  recalculer la première lettre casse les entrées `zzz_*` (bug de la version Go).
- **Mise à jour du catalogue : un dossier raté cachait des jeux entiers.** `joshw::update`
  lançait un thread par site (24 requêtes d'un coup, timeout 15 s) et avalait tout
  `Err` (`if let Ok(…)`) : un passage laissait des **sites entiers** absents (GBS, SMD,
  Wii…) et des dossiers tronqués, sans un mot — « il ne trouve pas Yoshi's Island sur
  SNES » (vécu 24/11 : base à 25 329 lignes au lieu de 39 646, dossier `spc/s` à 87
  entrées sur 410). Règles : un **404** est un dossier absent du site (tous n'ont pas
  `zzz_prototypes`) → `Ok("")`, pas un raté ; toute autre erreur **remet le dossier en
  fin de file** (5 tentatives, pause croissante, 4 requêtes à la fois — l'IPv6 de
  joshw.info est injoignable d'ici, `ureq` sort parfois « Network is unreachable »,
  constaté 24/11) ; `UpdateReport` porte `inserted` **et** `failed`, l'UI affiche
  « N dossiers non récupérés, relancer la mise à jour » et les URL partent sur stderr.
  Mesure après correction : 0 raté sur 696 dossiers, 128 s. L'update est **additif**
  (`INSERT OR IGNORE`, rien n'est supprimé) : le relancer ne coûte que le réseau.
- Cache : `~/.cache/retroplayer/{retroplayer.db,archives/<id>,bin}` — compatible avec la
  base de l'ancienne version (mêmes tables `files`). Les échantillons décodés ne vont
  pas sur le disque : cache mémoire (`RETROPLAYER_RAM_MB`, 1024 Mo par défaut).
- `archives/<id>/.complete` contient `CACHE_VERSION` : l'incrémenter quand l'analyse des
  pistes change, sinon les caches existants gardent un index périmé **sans retélécharger**
  (vécu 19/11 : titres « Title Theme,0:01:55.087 » figés dans la base).
- Un dossier `archives/<id>` sans `.complete` **n'est plus supprimé** : une analyse de
  pistes qui échoue (aucune piste reconnue) laissait le dossier sans marque, et la
  tentative suivante effaçait des centaines de Mo déjà extraits avant de les
  re-télécharger (vécu 21/11, Super Mario Galaxy : 732 Mo). L'extraction 7z réécrit
  par-dessus, elle est idempotente. Conséquence : `CACHE_VERSION` doit être incrémenté
  dès que `scan` change (passé à `5` quand `walk` a accepté les formats vgmstream).
- **Index des `.m3u` : vérifier la base avant de s'y fier.** Les sets GBS écrivent
  `0,1,…,N-1` (le premier morceau porte l'index 0) alors que zxtune compte à partir
  de 1 (`#0` est invalide) : sans décalage, chaque piste jouait le morceau
  *précédent* — titre, durée et boucle tombaient sur un autre morceau (vécu 21/11,
  Wario Land GB : « Title » jouait un thème de niveau). `m3u::parse` décale tout de
  +1 dès qu'une ligne porte l'index 0 (NSF, indexés à 1, ne bougent pas ; `$00`
  hexa est déjà converti en 1). Une réindexation vide les fenêtres A/B de l'entrée
  (`loops`) : elles désigneraient un autre morceau.
- **Durée `.m3u` = arrondi à la seconde, donc trop courte.** Boucler dessus perd un
  bout à chaque tour (vécu 21/11, Kirby's Adventure NES « Vegetable Valley » : 38 s
  annoncés, boucle réelle **38,318 s** — mesuré sur l'enveloppe, pic net, et le
  signal n'est *pas* reproductible à l'échantillon, seul le RMS l'est). Le rendu
  contient plusieurs tours : `loopdetect::refine_announced` cherche la meilleure
  médiane de corrélation à ±0,8 s (enveloppe 5 ms, fenêtres 6 s, toutes les
  positions) et n'accepte que ≥ 0,90. Sous ce seuil seulement, `detect` peut
  proposer une période dans ±10 % de la durée annoncée. Sonde : 300–400 ms par piste
  (mise en cache mémoire).
- Durées `.m3u` : `88` (s), `M:SS`, `M:SS.mmm`, `H:MM:SS` — `parse_len` accepte les quatre
  et traite `0:00:00` comme une valeur valide (champ de boucle vide) ; filtrer les zéros à
  l'usage, pas au parsing.
- Durées manquantes (PSF/XA, sets sans `.m3u`) : `decode::probe` ouvre le module
  via libzxtune et lit durée, tags et `LoopDuration` sans rendre (~15 ms/piste,
  aucun sous-processus ni `stdbuf`).
- Fondu PSF : zxtune l'applique seulement en lecture unique ; en mode boucle
  (`looped=1`) le moteur ne s'arrête pas et ne fadera jamais. `decode_lib` rend
  donc toujours sans fondu final (mesuré sur USF « Title Theme » : RMS des
  15 dernières secondes constant, aucun fade) ; plus de copie cachée
  `.[stem].__nofade.psf`. Les tags `length`/`fade` restent lus par `probe`
  (repli d'affichage) et `is_n64_usf` exclut les sets N64 de la détection.
  Ne pas couper au début du `fade` : il ampute 8 s de musique (vécu Ape Escape
  19/11).
- **SPC : le tag ID666 n'est PAS la période de boucle.** Le champ 0xA9
  (« FadeTimeSec » / « seconds until loop ») est la durée avant fondu, pas la
  période musicale : Kamek's Theme annonce 21 s + 9 s de fondu (30 s rendus)
  pour une période réelle de **8,548 s** (corrélation enveloppe 0,96 ; détectée
  start 8,0 s, period 8,548 s, 3 tours) ; Yoshi's Island annonce 148 s pour
  **29,462 s**. Boucler sur ID666 coupait en plein motif → `spc.rs` supprimé ;
  la période se détecte dans le rendu (`loopdetect`) et la boucle live naturelle
  garde le moteur SPC en marche. Pas de champ équivalent ailleurs : NSF/GBS/HES/
  SID bouclent par leur driver, PSF/USF donnent `length`/`fade`, VGM et GENH
  leur en-tête.
- `tracks.loop` / `tracks.loop_start` : `NULL` = jamais mesuré, `0` = mesuré sans
  boucle distincte, `> 0` = fenêtre. C'est ce qui évite de relancer la sonde à chaque
  ouverture. `PRAGMA user_version` invalide les mesures d'une version précédente
  (v2 : fenêtres PSF fausses ; v3 : boucle `.spc` non lue ; v4 : blanc de tête
  du rendu retiré ; v5 : lib zxtune en process, boucles SPC/USF et rendu sans
  fondu → `UPDATE tracks SET loop = NULL, loop_start = NULL`).
- **Fenêtre A/B en base : toujours la valider.** Une ligne `loops` périmée masque la
  boucle du format : constaté le 21/11, rendu PSF de 269 s et ligne `(0, 362 s)` en
  base → la boucle zxtune (20 → 192,6 s) n'était **jamais** jouée, l'intro et le
  silence après la boucle revenaient à chaque tour (« la boucle ne se fait pas alors
  que zxtune y arrivait »). Rejet si la fin dépasse `decoded.total`, ou si la
  fenêtre englobe la boucle détectée ; une A/B *intérieure* à la boucle reste
  valable.
- Boucle activable à tout moment, y compris après la fin du morceau : rodio a
  consommé la source, donc `Player` garde les PCM et `queue_from()` réinjecte une
  `LoopSource` (même chose pour seek/lecture après la fin). `LoopSource::next`
  enroule **avant** le test de fin de buffer : en mode boucle, la source ne rend
  jamais `None`. Pour un module zxtune sans A/B (`natural`), `set_looping(true)`
  démarre le `LiveStream` ; `set_looping(false)` et `set_window()` rebasculent
  sur le PCM à la position courante (l'A/B explicite reste un choix utilisateur).
- En boucle, l'axe de la barre est la **piste entière** (ou sa durée réelle :
  zxtune rend 3 min fixes pour un NSF de 1:55 → `axis_end`), jamais le zoom sur
  la fenêtre de boucle. La fenêtre est surlignée en ambre et le curseur revient
  au **début de la boucle** à chaque tour ; le libellé rappelle la durée totale
  de la piste quand le rendu contient plusieurs tours. La waveform
  (`waveform_peaks`, 560 colonnes) est calculée sur `axis_end` au chargement.
- Piste entière : un A/B « appliquer » est écrit dans `loops` et revient **à chaque
  lecture** de la piste ; sans le bouton « piste entière » (qui supprime la ligne
  `loops`), le morceau complet n'est plus accessible (demande user, 21/11).
- Cache audio **en mémoire seulement** (`decode.rs`) : libzxtune rend directement
  en RAM ; seul vgmstream écrit un WAV temporaire dans `/dev/shm` aussitôt relu
  puis supprimé (fichier *et* dossier). Les échantillons restent en RAM pour les
  relectures — LRU plafonné à 1024 Mo de PCM (`RETROPLAYER_RAM_MB`), analyse de
  boucle comprise dans l'entrée. Aucun WAV ne persiste : l'ancien cache disque
  montait à 1,7 Go pour 47 pistes (vécu 20/11) pour un gain nul. Supprimer une
  archive vide le cache mémoire (`decode::clear_ram_cache`).
- **La liste des pistes et le décodeur doivent accepter les mêmes extensions** :
  `walk` prend `is_audio(...) || vgmstream::handles(...)` (plus les fichiers non
  vides), sinon une archive dont tout l'audio passe par vgmstream apparaît **vide**
  (« aucune piste reconnue »). Vécu 21/11 : Super Mario Galaxy = 74 `.ast` +
  105 `.bms` de séquence, zéro piste — `.ast` manquait dans `vgmstream::EXTENSIONS`
  et dans `AUDIO_EXTS`. Les `.txtp` de 0 octet (marqueurs de canaux d'un rip
  multi-piste) sont ignorés ; les `.bms` Nintendo ne sont lus par **aucun** des deux
  décodeurs (zxtune sort en erreur) → ne pas les ajouter à `AUDIO_EXTS`.
  Diagnostic : `cargo run --release -p retroplayer-core --example scancheck -- <id>`.
- Formats que zxtune ne lit pas (`.txtp`, `.fsb`, `.bfstm`, `.btsnd`, `.hca`, `.at3`,
  `.at9`, `.xma`…) : repli sur `vgmstream-cli` (`vgmstream.rs`) — métadonnées `-I`
  (durée, points de boucle du format), décodage `-l 1 -f 0` (un tour, sans fondu),
  sous-piste `-s N`. `.vag` et `.mp3` restent à zxtune (reconnus, mesuré sur un set PS3
  `psf3.joshw.info`). Si vgmstream échoue (codec absent, conteneur exotique), `decode`
  **retombe sur zxtune** au lieu d'afficher une erreur.
- `loopingInfo` de `-I` est un sous-objet `{"start":N,"end":M}` (pas `loopStart`) : le
  lire à part, sinon la boucle du fichier est perdue (vécu 20/11, `.btsnd` Wii U).
- `vgmstream-cli` est un runtime fourni par l'image Gablue (compilé dans
  `files/scripts/build-vgmstream` côté Gablue, version r2168 épinglée + sha256,
  `USE_VORBIS`/`USE_MPEG` obligatoires, `USE_FFMPEG=OFF` pour le soname) : ce
  dépôt ne l'embarque pas, il le cherche par PATH ou `$VGMSTREAM`.
- PSF : `length` n'est **pas** la période de boucle, c'est N tours de la séquence
  (`loopdetect` : autocorrélation de l'enveloppe RMS, candidats `total/N`, affinage
  audio). Boucler sur `length` rejouait la même partie deux fois (vécu 20/11, Ape
  Escape « Dark Ruins » : 6:02 = 2 × 3:00.73). Résultat dans l'entrée du cache
  mémoire (`Decoded`), comme la boucle.
- Le premier tour peut être précédé d'un silence que les tours suivants n'ont pas
  (zxtune rejoue à partir du point de boucle) : `leading_silence()` démarre la boucle
  après lui, sinon on entend un blanc à chaque tour (vécu 20/11, « Stage Select » :
  218 ms). Une fenêtre « piste entière » en base (`loops`) cède à la période détectée :
  ce n'est pas un choix A/B.
- Une intro **non silencieuse** est sautée seulement si la transition est franche
  (`find_start` : 8 s de contenu répété après 8 s qui ne le sont pas) — vécu
  « Western Land » : intro 52 s puis boucle de 64 s, pour un `length` de 163 s (2,55
  tours, donc pas de « nombre entier de tours » à chercher). Un rendu qui varie à
  l'échantillon près (état de réverbération) ne donne aucune frontière fiable : on ne
  coupe rien.
- Période : `refine` garde le **maximum** de 4 fenêtres d'1 s (2 moitiés du rendu),
  pas la moyenne — mesuré 20/11 sur « Stage Select » : moyenne 0,43 partout (pic noyé
  par la réverbération, détection perdue), maximum 0,96. Le prix est qu'une coïncidence
  peut faire gagner quelques ms. D'où l'étape suivante.
- Recalage de couture (`detect` étape 5) : la période globale reste à quelques ms près,
  donc on recale la **fin** de boucle sur le début en corrélant une fenêtre courte
  (0,25 s) sur ±30 ms — court exprès, sinon la réverbération noie la comparaison.
  Mesuré : « Stage Select » passe de 5,9000 s (période de la grille) à 5,8835 s, ce que
  confirme une corrélation à 2 s sur le rendu (±0,1 ms).
- Le score d'un décalage est la **fraction** des positions où le contenu se répète
  (enveloppe RMS, fenêtres 2 s, balayage à 50 ms — une grille de 0,25 s rate le pic
  d'une période courte, vécu « Stage Select »). Un décalage qui revient des dizaines
  de fois (`total / P > 8`) est un motif, pas la boucle, et est écarté. L'analyse est
  refaite à chaque décodage (elle vit dans l'entrée du cache mémoire) : pas de fichier
  annexe à versionner.
- **Masque de canaux : bien celui de zxtune, jamais inversé.** `ChannelsMask`
  a un bit à 1 pour **couper** un canal (`zxtune-qt` coche le bouton quand
  `0 == State & (1<<idx)`). Le shim ajoute `zx_player_set_channels_mask` qui
  écrit `Parameters::ZXTune::Core::ChannelsMask` dans le conteneur local du
  player : les renderers zxtune (`spc.cpp`, `psf.cpp`, `gsf.cpp`, libvgm, gme,
  openmpt…) le relisent via leur `TrackingHelper` au tick suivant, donc un
  changement en cours de lecture s'applique sans reset ni coupure. Le
  shim/SONAME locale doit être recompilé (`make -C /tmp/opencode/zxtune/apps/retro-shim`
  puis copie dans `~/.cache/retroplayer/bin/libretrozxtune.so`) sinon
  `dlopen` échoue sur le symbole manquant : vérifier avec `nm -D`.
  Les SPC n'exposent leurs canaux que si `ChannelsNames` est présent (contrat
  zxtune) ; ne pas afficher le mélangeur pour vgmstream (liste vide).
- **Visualiseur par canal : renderers solo, pas d'analyse du mix stéréo.** Le
  mix est déjà sommé en 2 canaux par le moteur ; impossible de séparer les voix
  a posteriori. On ouvre donc un renderer par canal avec tous les autres
  mutés. Attention : un canal peut être muet sur les premières secondes (Kamek
  SPC : DSP 1 ne s'entend qu'après ~4 s) — un mètre à zéro au début est normal.
- **Toujours distinguer la sélection de gauche et l'archive dont la liste de
  pistes est affichée** (`selected` vs `tracks_entry`). Vécu 30/12 : un simple
  clic à gauche sur un soundtrack non téléchargé, puis un clic sur une piste de
  la liste en cours, déclenchait le téléchargement de l'archive sélectionnée à
  gauche (et jouait le même numéro de piste chez elle). `play_track`,
  l'export, l'application A/B, la sonde de durées et l'en-tête central lisent
  `tracks_entry` ; `selected` ne sert qu'à la fiche détails. Les messages
  `Tracks`/`Playing` renvoient l'`Entry` pour resynchroniser.
- **Chargement visible et clic unique** : `play_track` pose `loading_track`,
  affiche un spinner dans la ligne de la piste, un spinner + « Chargement ·
  titre » dans le lecteur et une barre indéterminée ambrée ; tant que
  `loading_track` est actif, `play_track` et `open_archive` ignorent les clics
  (pas de jobs en double ni de frustration). `Msg::Playing`/`Error`/`Tracks`
  l'effacent.
- **Boucle des USF/miniusf N64 : détectée sur un rendu prolongé de 15 s.** Le
  `[TAG]` donne `length`/`fade` (durée annoncée), mais le rendu de cette seule
  durée s'arrête parfois au milieu de la vraie boucle (DKR « Walrus Cove »
  79,61 s sur 80 s, « Frosty Village » 102,19 s sur 108 s) ; les reprises
  internes (motifs de 16 s) trompent l'enveloppe sur le premier passage. En
  rendant 15 s de plus, la vraie période se répète assez pour être mesurée, puis
  le PCM est retaillé à la durée annoncée (fenêtre refusée si elle dépasse ce
  PCM ou couvre < 40 % de la durée). Un SPC sans `.m3u` : aucune longueur
  déclarée, le moteur boucle naturellement.
- **Blanc numérique de tête de rendu : retiré du PCM** (vécu 21/11 sur FF8
  « Force Your Way », 36 ms ; étendu le 26/11). zxtune écrit **des zéros exacts**
  au début de chaque rendu — la montée en régime de son moteur : mesuré 74,94 ms
  à l'identique sur les USF N64 (Banjo-Tooie) et 28 à 39 ms sur les PSF (FF8).
  `decode_lib` le retire du PCM (`head_zeros`, zéros exacts seulement, cap
  200 ms) et décale d'autant les durées et fenêtres **absolues** (en-tête VGM,
  longueur `.m3u`) avec `shift_window` : sans ça la boucle désignerait un autre
  instant. `head_silence`/`LoopSource.head` restent un filet pour le PCM
  vgmstream, **rendus en échantillons entrelacés, pas en trames** — tout `pos`
  de `LoopSource` est un index d'échantillon. Version trames = index impair dès
  que la tête compte un nombre impair de trames (mesuré 1661 trames sur FF8) →
  **canaux inversés** : « une fois ça joue plus à gauche, une fois plus à
  droite » (vécu 21/11). Test : `le_blanc_de_tete_ne_decale_pas_les_canaux`,
  plus `blanc_numerique_de_tete_retire` (rognage + décalage de fenêtre). Les
  fenêtres mesurées en base sont oubliées (`user_version` 5).
- **Blanc de tête/queue d'un fichier audio courant : retiré du PCM**
  (`decode::trim_edge_silence`, demande user 21/11). Un `.wav`/`.mp3`/`.flac`/`.ogg`
  peut commencer par une ou deux secondes de blanc ; seuil 1e-4 (le bruit de fond
  d'un mp3 n'est pas du blanc), cap 10 s de chaque côté, rien si le reste ferait
  moins d'une seconde. **Réservé à `util::is_common_audio`** : sur un chiptune, les
  points de boucle et la durée du `.m3u` sont absolus et ne survivraient pas au
  décalage.
- **Pas** de fondu de sortie : une piste se termine net (demande utilisateur, 20/11).
  Ne pas réintroduire de `fade` de sortie dans `LoopSource`.
- Fondu croisé de couture en boucle : **2 ms**, rampe en cosinus (`LoopSource.xfade`).
  Plus long (10 ms) = on mélange la fin de phrase et l'attaque suivante → flam audible
  (« quelques ms de décalage », vécu 20/11) ; plus court = la marche de la couture
  s'entend comme un clic (vécu 20/11, « mini coupe » sans fondu).
- Export : `convert::export` passe par `decode_with_mask` (libzxtune, une passe
  sans fondu ; masque de canaux inclus) puis `export_pcm`/`ffmpeg` (stdin f32le, `libmp3lame -q:a 0` ou
  `-b:a 320k`, `flac -compression_level 8`), tags écrits avec `lofty`. Plus de
  backend MP3/FLAC de zxtune ni de fichier temporaire pour les virgules : le nom
  final est sanitizé et ffmpeg écrit directement la cible (déduplication
  `… (2).mp3` sur le nom final).
- Dossier d'export = dossier Musique XDG (`util::music_dir`) : `xdg-user-dir
  MUSIC`, puis `XDG_MUSIC_DIR` de `user-dirs.dirs`, puis `$HOME/Musique`. Ne jamais
  coder un nom en dur : sur ce poste c'est `~/Musique`, **sans « s »** (vécu 21/11).
  Sous-dossier `RetroPlayer`.
- Glyphes décoratifs : les polices egui par défaut n'ont pas `◆` (U+25C6) ni
  `●`/`○` (U+25CF/25CB) — ils sortaient en **carré vide** à gauche du titre
  « RetroPlayer » et de « boucle : piste entière » (vécu 30/12). Les dessiner
  avec le painter (`widgets::brand_mark`, `widgets::indicator_dot`) et éviter
  les flèches exotiques dans les libellés (`->`, `A-Z`, `x`).
- Couture de boucle avec fondu croisé (`LoopSource::next`) : c'est le chemin
  `pos >= end - xfade` qui atteint la fin de tranche quand `xfade > 0` (2 ms en
  réel), pas le `pos >= end` du haut. Il doit consulter la **file de pads**
  (`peek_next_window` pour fondre vers la tranche suivante, `take_next_window`
  à la couture), sinon la file n'est jamais consommée, le tour de la première
  tranche reboucle et la GUI croit avoir changé de pad (vécu 30/12 : « clique
  sur le 2e, joue toujours le 1er »). Test `file_de_pads_avec_fondu_croise`.
- egui 0.37 : `weak_text_alpha` vaut 0,6 par défaut, illisible sur les libellés
  11,5 px en thème sombre → passé à 0,86 dans `theme::install` (constaté 19/11,
  à revérifier à la prochaine version). Le thème surcharge les deux palettes
  via `all_styles_mut`, sinon un bureau clair écrase la palette sombre.

## État

Fait : base + recherche (par nom/console/année/tags), tri (nom, console, date),
filtre par console, mise à jour joshw.info, téléchargement/extraction avec cache
listé et supprimable (vue « Téléchargés »), pistes `.m3u`, lecture
(pause/seek/position/volume), décodage/probe par `libretrozxtune.so` en process,
boucle naturelle live (SPC/PSF/USF/NSF/GBS…) + A/B en base, boucle ON par défaut,
barre de progression waveform par piste avec fenêtre surlignée et bulle au
survol, détection de période dans le rendu, cache audio en RAM, export MP3/FLAC
taggé par ffmpeg (piste entière ou boucle active) avec canaux coupés, muting
dynamique par canal (SPC/PSF/GSF/VGM…) et visualiseur de niveaux par canal,
interface sombre redessinée (pastilles console, cartes, animations, spinners
de chargement), progression de téléchargement/extraction visible (ligne
catalogue + carte centrale + barre d'état), axe/waveform de boucle seule,
plan d'activité des canaux, vitesse de lecture + remise `1x`, pad rythmique
(découpe régulière ou auto sur attaques, BPM estimé, file synchronisée à la
couture), repli `vgmstream-cli`, icône, publication OCI
`ghcr.io/elgabo86/retroplayer`.

À faire : export « intro + N boucles + fondu », lecture des `.psf2`/`.ss2` non
couverts, message clair dans l'UI quand `libretrozxtune.so` est absente (la
lecture retombe déjà sur vgmstream/PCM si possible), note/instrument par canal
(pitch du rendu solo possible ; numéro d'instrument non exposé par zxtune sans
instrumenter l'émulateur).
