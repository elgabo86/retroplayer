# RetroPlayer (Rust + egui)

Retro game soundtrack browser and player (joshw.info) with real playback and
"like in the game" looping.

Standalone repository `elgabo86/retroplayer`: the application and
`libretrozxtune.so` are built and published here as an OCI image
(`ghcr.io/elgabo86/retroplayer:latest`); the Gablue image copies it with
`COPY --from` (no RetroPlayer/zxtune build in any Gablue variant). The installed
`.desktop` file and icon stay in the Gablue repository.

## What this version does

- searches 39,000+ archives (the existing SQLite database is reused);
- downloads and extracts 7z archives (pure Rust) and reads joshw.info `.m3u`
  playlists, so you get the **real track titles** (instead of the archive name);
- playback through `rodio` of PCM rendered **in process** by
  `libretrozxtune.so` (zxtune + C shim: no CLI, no temporary WAV);
- **looping ON by default**; natural loop as a continuous stream for zxtune
  modules: the engine stays alive and the emulated driver loops by itself (SPC,
  PSF, USF, NSF, GBS…), like zxtune-qt; the displayed window (detected from the
  rendered audio for SPC/PSF, from VGM/GENH headers, or refined from `.m3u`) is
  used for the UI, seeking and export;
- modern dark interface: console-coloured archive list, cards, animated
  transport button, loading spinners on track click (extra clicks ignored while
  loading), details/export sidebar and keyboard shortcuts;
- waveform progress bar: in loop mode the bar runs from the **start of the
  track to the loop end** (pre-loop part stays visible, loop end at the right
  edge, waveform stops at loop end — not the full render), with handles, A/B
  markers, playhead halo, hover time bubble and click/drag seeking; the cursor
  returns to the loop start (not to 0) and shows the loop count;
- channel activity map (FL Studio playlist-like): one lane per channel with
  level-proportional coloured bars (960-column matrix), time grid, loop window
  and playhead, analyser running in the background; the map height can be
  dragged vertically (grip above the map, double-click resets);
- playback speed control (0.5x–2x logarithmic slider, `1x` reset button,
  pitch follows speed like a turntable, kept across tracks);
- rhythmic **Pad slicer** (Fruity Slicer / Serato Sample style): always shown
  in the central panel; the left column holds the only navigation (large
  Catalogue / Téléchargés / Playlist buttons, search, filters) and switches
  between the archive list and the opened archive playlist (opening an archive
  makes the playlist take over; a full-width accent **Retour** button goes back,
  and the app starts on Téléchargés when cached archives exist); the Téléchargés
  list uses the same single-line rows as the catalogue (console chip, title,
  track count · size, delete/confirm) with its own multi-word search field;
  viewing the pad does not pause global playback — the tile under the playhead is
  highlighted and shows progress while the track plays; the first pad click
  plays its slice immediately and **Suivre** (on by default) keeps the global
  track's rhythmic phase instead of cutting and restarting from the slice
  start (PCM switches via `shared.seek` without a gap); a **Zone** toggle
  slices either the loop only (`Boucle`) or the whole track (`Tout`) on a
  bar-aligned grid (4/8/16/32/64 targets, bars of 4 beats when applicable) or
  automatically on detected attacks, with one waveform tile per slice and an
  editable BPM (5 ms RMS onsets; 60–220 BPM autocorrelation anchor folded to
  60–180, then a phase-coherent FFT/DFT refinement of 8 tempo harmonics within
  ±8 %, each candidate confirmed by a temporal comb on the smoothed onset;
  below 90 BPM the tempo is doubled when the folded raw onset has an attack at
  the half-beat ≥ 75 % of the peak — Banjo-Tooie Klungo 65 → 130, Opening
  67.5 → 135 / 29 bars, Ordnance Storage 62.5 → 125, Clockwork Kazooie
  72.5 → 145; Fossil Canyon stays at 62; then snapped to whole 4/4 bars only
  within 0.03 bar when the coherent score stays ≥ 97 % — Yoshi SNES
  Underground = 97.66 BPM / 18 bars, Ape Escape Fossil Field = 165.00 BPM /
  116 bars, Time Station = 178.00 BPM, T-Rex's Lair = 118.74, DKR Player
  Select (Taj) = 90.98 BPM; `/2`, `x2`, `auto` — changing it recomputes the
  grid); the grid is also phase-shifted onto the detected attacks (about
  40 ms before them on Fossil Field before the fix) choosing the earliest
  strong attack peak when two fall in a beat (Time Station, on the beat
  instead of the off-beat eighth), absorbing sub-beat leading phase into the
  first slice rather than creating a tiny intro pad; clicking
  pads chains them at the next slice seam, sample-accurate and in rhythm;
  **Mono** mode makes each key/click take over immediately and restarts the
  clicked slice from its beginning (retrigger, never resumes mid-slice);
  right-click stops the chain immediately; keys 1-4/QWER/ASDF/ZXCV for
  the first 16 pads; `P` or the `Pad` transport button leaves pad mode and
  restores the base loop (and the natural zxtune stream when applicable);
- visible download/extraction progress: spinner + progress bar on the archive
  row, centred progress card with archive title and stage, and status bar bar
  (bytes downloaded when length is known, indeterminate moving bar otherwise);
- glyphs replaced by painted shapes where the default egui fonts lacked them
  (no more empty square left of the title or the loop indicator);
- **per-channel mute and level meters** for formats exposing zxtune channels
  (SPC 8 DSPs, PSF 24/48 SPUs, GSF, VGM/libvgm, GME, OpenMPT/XMP, SID, ASAP,
  2SF/SDSF/NCSF…): click a channel strip to cut/re-enable it live during
  playback (zxtune `ChannelsMask` applied on the next tick, no stream cut) and
  in exports (the export re-renders with the current mask); a « Démuter tout »
  button re-enables every muted channel at once. PS1 PSF channels are the 24
  hardware SPU voices (`SPU 1`…`SPU 24`), not fixed instruments: the game's
  driver allocates voices per note, often round-robin, so the instrument
  assigned to a voice changes over time;
- A/B loop window stored in the database (2 ms PCM splice) and PCM fallback for
  vgmstream formats;
- PSF/USF files are rendered without an end fade (`looped=1` in the engine);
- fallback to `vgmstream-cli` (shipped by the Gablue image) for formats zxtune
  cannot read (`.txtp`, `.vgmstream`, `.ss2`, `.ast`…), with the exact loop
  points from the file;
- MP3 export (VBR `-q:a 0` or CBR 320) or FLAC through ffmpeg, tagged (title /
  composer / album): **full track** or **active loop** (a file that repeats
  cleanly, with a ` (boucle)` suffix), with muted channels excluded;
- clicking an archive on the left no longer downloads it when you click a track
  from the playlist currently shown (the loaded archive is tracked separately
  from the left selection).

## Dependencies

- `libretrozxtune.so`: built in `Containerfile` (`zxtune-lib/` +
  `scripts/build-zxtune-lib`) and shipped by the OCI image in `/usr/lib64/`. In
  development: `~/.cache/retroplayer/bin/libretrozxtune.so` or
  `$RETROPLAYER_ZXTUNE_LIB`.
- `vgmstream-cli` (shipped by the Gablue image) for containers zxtune cannot
  read: `.txtp`, `.fsb`, `.bfstm`, `.btsnd`, `.hca`, `.at3`, `.ast`…
  (`$VGMSTREAM` to force a specific binary).
- ffmpeg for export; `libdl` (glibc) to load `libretrozxtune.so`.
- To build: `cargo` + ALSA headers (provided by `brew install alsa-lib`, used at
  build time only; the system libALSA is linked).

## Usage

```
./build.sh
./run.sh
```

- double-click an archive → download, extract, list the tracks;
- durations missing from `.m3u` files (PSF, XA, sets without a playlist) are
  measured in a background task by `decode::probe` (~15 ms/track, opening the
  module without rendering) and stored in the database;
- click a track → decode (0.1–0.5 s) then play, looping enabled;
- loop: player button, format window, detected period, or A/B window set with
  the mouse and remembered per track;
- pad (always in the centre): slice the loop or the whole track (Zone, grid or
  Auto on attacks), click pads in rhythm — they queue and start at the next
  seam, or with Mono take over immediately from the start of the clicked slice;
  `P` or the `Pad` button leaves pad playback and resumes the global track;
- speed: slider in the transport row, `1x` reset;
- export: target folder + "exporter la piste" (export track) or "exporter la
  boucle" (export loop) in MP3/FLAC.

## Building the OCI image

```
buildah build --file Containerfile --format docker --tag localhost/retroplayer-image:latest .
```

The `.github/workflows/build.yml` workflow builds this image on every push to
`main` and pushes it to `ghcr.io/elgabo86/retroplayer:latest`; Gablue pins it by
digest in its `Containerfile-gablue`.

## Cache

`~/.cache/retroplayer/`

- `retroplayer.db` — database (shared with the previous version) plus `tracks`
  and `loops` tables;
- `archives/<id>/x` — extracted archives (kept: replaying does not re-download);
- nothing for audio: decoded tracks stay in memory (LRU, 1024 MB), a temporary
  WAV in `/dev/shm` is only used for vgmstream and then removed;
- `bin/libretrozxtune.so` — decoder in development.

A `gtracker` cache left by the old name is picked up by an atomic `rename` on
first launch (`~/.cache/gtracker` → `~/.cache/retroplayer`, same for the
database).

## Technical notes

- The shim (`zxtune-lib/shim.cpp`) exposes `zx_open_file`, duration/tags,
  continuous PCM renderer and seek; it resolves `_lib=` references in USF/PSF
  files from the module directory.
- Natural loop: `LiveStream` (producer thread + bounded ring) pulls PCM from
  `zx_player_render` with `looped=1`, with no PCM jump or fade. PCM mode
  (`LoopSource`) remains for manual A/B, vgmstream, and N64 USF when a musical
  loop period is detected with a relaxed 0.70 score and at least 40 % of the
  announced duration. For USF, decoding renders 15 s beyond `length` so the
  real loop (DKR Walrus Cove 79.61 s on 80 s, Frosty Village 102.19 s on 108 s,
  Fossil Canyon 7.65 s intro + 73.60 s loop, Kirby 64 Boss 0.47→63.42 s) has
  enough overlap, refines period/start on the waveform, then trims PCM back to
  the announced duration; short rhythmic motifs such as DKR Options 16 s on
  63 s or Title Theme 21 s on 68 s are rejected and fall back to the full
  render.
- `.m3u` files round to the second: `loopdetect::refine_announced` snaps the
  period to the rendered audio (Kirby NES announces 38 s for 38.318 s).
- Loop period detection refines on a 5 ms RMS envelope (SPC resampling shifts
  the phase between passes, sample-level correlation picked an alias), then
  on a 1 ms envelope, and finds the intro boundary on the fine envelope.
- Pad slices use `Player`'s PCM loop source: queued slices are consumed at the
  loop seam inside the audio callback (including the crossfade path, which
  blends the tail of the current slice into the next slice's start), so
  clicking several pads ahead chains them in order without gaps; Mono switches
  through `shared.seek` and restarts the clicked slice from its start. BPM
  uses a 5 ms RMS onset envelope: an autocorrelation anchor (60–220 folded to
  60–180) followed by a phase-coherent FFT/DFT refinement within ±8 % over 8
  tempo harmonics (weights 1/k), with candidates refined by exact DFT and
  ranked by a temporal comb (smoothed onset sampled on the beat grid minus
  global mean; the earliest strong peak wins when two attacks share a beat,
  so Ape Escape Time Station cuts on the beat, not on the off-beat eighth);
  the same pass returns the beat phase used to align pad cuts. Below 90 BPM
  a strong half-beat attack (≥ 75 % of the peak on the folded raw onset)
  doubles the tempo (Banjo-Tooie Klungo 65 → 130, Opening 67.5 → 135, while
  DKR Fossil Canyon stays at 62). Bars snap only within 0.03 bar when the
  coherent score stays ≥ 97 % (Yoshi SNES Underground = 97.66 BPM / 18 bars,
  Ape Escape Fossil Field = 165.00 BPM / 116 bars, Time Station = 178.00 BPM,
  T-Rex's Lair = 118.74, DKR Walrus Cove = 97.99 BPM, Player Select (Taj) =
  90.98 BPM), auto slices from onset peaks
  (`slice::detect_slices`);
  grid slices snap to bars (or beats), so fixing the BPM fixes the cut
  positions.
- `.m3u` files are 0-indexed (GBS): zxtune counts from 1 (`#0` is invalid),
  otherwise each track plays the previous song and the title no longer matches
  the time. The shim accepts `#1` for multitrack formats (GBS) and the simple
  path for monomodules (SPC/PSF/USF).
- The ID666 tag of SPC files (`0xA9`) is the play duration before fade-out,
  **not** the musical period (Kamek: 21 s announced for 8.548 s actual): the
  period is detected from the rendered audio.
- The leading digital silence in zxtune output (28 to 75 ms, engine warm-up) is
  stripped from the PCM and absolute windows follow the offset.
