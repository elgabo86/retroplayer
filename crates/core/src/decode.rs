use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{bail, Context, Result};

use crate::model::Track;
use crate::util::is_vgm_file;

#[derive(Clone)]
pub struct Decoded {
    pub pcm: Arc<Vec<f32>>,
    pub channels: u16,
    pub rate: u32,
    pub total: f64,
    /// Fenêtre de boucle issue du format ou détectée dans le rendu, en secondes.
    pub window: Option<(f64, f64)>,
    /// Nombre de tours trouvés dans le rendu (formats sans info de boucle).
    pub window_passes: Option<u32>,
    /// Vrai si le module a été ouvert par libzxtune : la lecture bouclée peut
    /// alors laisser le moteur tourner en continu (boucle naturelle).
    pub streamable: bool,
    /// Noms des canaux audio (zxtune `ChannelsNames`) pour le muting et le
    /// visualiseur ; vide pour vgmstream ou les formats sans canaux.
    pub channels_names: Vec<String>,
}

/// Décode une piste (libzxtune en process, ou vgmstream), avec cache **en
/// mémoire**.
///
/// Rien n'est gardé sur le disque : zxtune rend directement en mémoire ;
/// vgmstream passe par un WAV temporaire dans `/dev/shm` aussitôt relu et
/// supprimé. Les échantillons restent en RAM pour les relectures (plafond
/// `RETROPLAYER_RAM_MB`, 1024 Mo par défaut). Un cache disque d'un WAV par
/// piste jouée remplissait 1,7 Go pour 47 pistes (vécu 20/11) pour un gain
/// nul : rejouer une piste redécode en ~1 s, et l'analyse de boucle reste,
/// elle, dans l'entrée mémoire.
pub fn decode(track: &Track) -> Result<Decoded> {
    decode_with_mask(track, 0)
}

/// Comme `decode`, mais avec des canaux coupés (masque zxtune : bit à 1 =
/// muet). Le rendu est refait avec le masque — le cache RAM distingue les
/// variantes par le masque.
pub fn decode_with_mask(track: &Track, channels_mask: u64) -> Result<Decoded> {
    let base = crate::util::hash_path(&track.file, track.subsong as u64);
    let key = if channels_mask == 0 {
        base
    } else {
        format!("{base}:m{channels_mask:016x}")
    };
    if let Some(d) = ram_get(&key) {
        return Ok(d);
    }
    let d = decode_uncached(track, channels_mask)?;
    ram_put(key, d.clone());
    Ok(d)
}

/// Dossier de rendu en RAM : vgmstream n'écrit que dans un fichier, mais il ne
/// doit rien rester sur le disque.
fn scratch_dir() -> PathBuf {
    let base = if Path::new("/dev/shm").is_dir() {
        PathBuf::from("/dev/shm")
    } else {
        std::env::temp_dir()
    };
    let dir = base.join(format!("retroplayer-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Supprime le WAV de rendu **et** le dossier s'il est vide : rien ne doit
/// rester dans `/dev/shm`, pas même un dossier vide par processus.
fn scratch_cleanup(wav: &Path) {
    let _ = std::fs::remove_file(wav);
    if let Some(dir) = wav.parent() {
        let _ = std::fs::remove_dir(dir);
    }
}

/// Nom de fichier de rendu unique (le worker décode une piste à la fois, mais
/// deux rendus dans le même processus ne doivent pas se marcher dessus).
fn scratch_name(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    scratch_dir().join(format!("{tag}-{n}.wav"))
}

/// Cache mémoire des pistes décodées, LRU, plafonné en octets de PCM.
const RAM_CAP_MB: usize = 1024;

static RAM: OnceLock<Mutex<Vec<(String, Decoded)>>> = OnceLock::new();
/// Sources du projet ouvert : jamais évincées (une éviction silencieuse
/// couperait la lecture en plein milieu).
static PINNED: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();

fn pinned() -> &'static Mutex<std::collections::HashSet<String>> {
    PINNED.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

/// Épingle une source (chemin + sous-morceau) : son PCM reste en RAM tant que
/// le projet la référence.
pub fn pin(file: &std::path::Path, subsong: usize) {
    let key = crate::util::hash_path(file, subsong as u64);
    if let Ok(mut set) = pinned().lock() {
        set.insert(key);
    }
}

/// Relâche toutes les épingles (nouveau projet, projet fermé).
pub fn unpin_all() {
    if let Ok(mut set) = pinned().lock() {
        set.clear();
    }
}

fn ram() -> &'static Mutex<Vec<(String, Decoded)>> {
    RAM.get_or_init(|| Mutex::new(Vec::new()))
}

fn ram_cap() -> usize {
    std::env::var("RETROPLAYER_RAM_MB")
        // ancien nom, gardé : une variable déjà exportée sur le poste ne doit
        // pas être ignorée en silence
        .or_else(|_| std::env::var("GTRACKER_RAM_MB"))
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(RAM_CAP_MB)
        * 1024
        * 1024
}

fn ram_get(key: &str) -> Option<Decoded> {
    let mut list = ram().lock().ok()?;
    let pos = list.iter().position(|(k, _)| k == key)?;
    let entry = list.remove(pos);
    let d = entry.1.clone();
    list.push(entry); // le plus récent en fin de liste
    Some(d)
}

fn ram_put(key: String, d: Decoded) {
    let Ok(mut list) = ram().lock() else {
        return;
    };
    list.retain(|(k, _)| k != &key);
    list.push((key, d));
    let cap = ram_cap();
    let keep = pinned().lock().map(|s| s.clone()).unwrap_or_default();
    while list.len() > 1 {
        let bytes: usize = list.iter().map(|(_, d)| d.pcm.len() * 4).sum();
        if bytes <= cap {
            break;
        }
        // évince la plus ancienne **non épinglée** ; si tout est épinglé, on
        // garde tout (mieux vaut dépasser le plafond que couper la lecture)
        match list.iter().position(|(k, _)| !keep.contains(k)) {
            Some(i) => {
                list.remove(i);
            }
            None => break,
        }
    }
}

/// Vide le cache mémoire (archive supprimée : ses pistes n'existent plus).
pub fn clear_ram_cache() {
    if let Ok(mut list) = ram().lock() {
        list.clear();
    }
}

fn decode_uncached(track: &Track, channels_mask: u64) -> Result<Decoded> {
    // formats que zxtune ne lit pas bien (.txtp, .fsb, .bfstm…) : vgmstream
    // donne en plus les points de boucle exacts du format. S'il échoue (codec
    // absent de la compilation, conteneur exotique), on retombe sur zxtune.
    if crate::vgmstream::handles(&track.file) {
        if let Some(bin) = crate::vgmstream::binary() {
            match decode_vgmstream(&bin, track) {
                Ok(d) => return Ok(d),
                Err(e) => eprintln!("vgmstream : {e:#} — repli sur zxtune"),
            }
        }
    }
    match decode_lib(track, channels_mask) {
        Ok(d) => Ok(d),
        Err(e) => {
            if let Some(bin) = crate::vgmstream::binary() {
                if let Ok(d) = decode_vgmstream(&bin, track) {
                    return Ok(d);
                }
            }
            Err(e)
        }
    }
}

/// Rendu fini (une passe `Duration`) via libzxtune, en process.
///
/// Le renderer est laissé en mode boucle pendant le rendu : le moteur ne
/// s'arrête pas et n'applique pas le fondu de fin (comme zxtune-qt en boucle)
/// ; on coupe nous-mêmes à `Duration`. Le PCM vient directement du moteur,
/// sans WAV temporaire ni processus externe.
fn decode_lib(track: &Track, channels_mask: u64) -> Result<Decoded> {
    let module = crate::libzxtune::Module::open(&track.file, track.subsong)
        .map_err(|e| anyhow::anyhow!("zxtune n'a pas ouvert {} : {e}", track.file.display()))?;
    let channels_names = module.channels();
    let dur_ms = module.duration_ms();
    if dur_ms <= 0 {
        bail!(
            "zxtune n'annonce aucune durée pour {}",
            track.file.display()
        );
    }
    let rate = 44100u32;
    let player = crate::libzxtune::Player::new(&module, rate)
        .map_err(|e| anyhow::anyhow!("création du lecteur zxtune : {e}"))?;
    player.set_looped(true);
    if channels_mask != 0 {
        player.set_channels_mask(channels_mask);
    }
    // USF N64 : le rendu de `length` secondes s'arrête parfois au milieu d'une
    // reprise interne (DKR « Walrus Cove » : boucle réelle 79,61 s sur 80 s ;
    // « Frosty Village » : 102,19 s sur 108 s) ; un motif court (ex. « Options »
    // 16 s) peut aussi tromper la détection sur le premier passage. On rend
    // 15 s de plus, la détection travaille sur ce rendu prolongé (la vraie
    // boucle s'y répète avec assez de recouvrement), puis on retaille le PCM à
    // la durée annoncée.
    let usf_extra = if crate::psf::is_n64_usf(&track.file) {
        15.0
    } else {
        0.0
    };
    let frames_total =
        ((dur_ms as f64 / 1000.0 + usf_extra) * rate as f64).round() as usize;
    let channel_count = 2usize;
    let mut pcm: Vec<f32> = Vec::with_capacity(frames_total * channel_count);
    let mut buf = vec![0i16; 4096 * channel_count];
    let mut remaining = frames_total;
    while remaining > 0 {
        let n = remaining.min(4096);
        let got = player
            .render(&mut buf[..n * channel_count])
            .map_err(|e| anyhow::anyhow!("rendu zxtune : {e}"))?;
        if got == 0 {
            break;
        }
        pcm.extend(
            buf[..got * channel_count]
                .iter()
                .map(|&v| v as f32 / 32768.0),
        );
        remaining -= got;
    }
    drop(player);
    drop(module);
    if pcm.is_empty() {
        bail!(
            "zxtune n'a produit aucun échantillon pour {}",
            track.file.display()
        );
    }
    let channels = channel_count as u16;
    // Fichier audio **courant** (mp3/flac/wav/ogg…) : le blanc de tête et de
    // queue n'est pas de la musique. Réservé aux formats courants : sur un
    // chiptune, les points de boucle et la durée du `.m3u` sont absolus.
    if crate::util::is_common_audio(&track.file) {
        trim_edge_silence(&mut pcm, channel_count, rate);
    }
    // zxtune/le SPU laisse quelques dizaines de ms de zéros exacts en tête du
    // rendu (montée en régime du moteur) : retirés du PCM, les fenêtres
    // absolues (VGM, `.m3u`) suivent le décalage.
    let lead = head_zeros(&pcm, channel_count, rate);
    let shift = lead as f64 / rate as f64;
    // USF : détecter AVANT de retirer le blanc de tête (le recalage de phase
    // de l'enveloppe sur Kirby « Boss » échoue après ce glissement de 17 ms),
    // puis décaler la fenêtre avec le PCM.
    let usf_window = if usf_extra > 0.0 {
        let raw_total = pcm.len() as f64 / (channels as f64 * rate as f64);
        let raw_orig = (dur_ms as f64 / 1000.0).clamp(0.0, raw_total);
        Some(compute_window(
            track,
            &pcm,
            channels,
            rate,
            raw_total,
            0.0,
            raw_orig,
        ))
    } else {
        None
    };
    if lead > 0 {
        pcm.drain(..lead * channel_count);
    }
    let rendered_total = pcm.len() as f64 / (channels as f64 * rate as f64);
    // durée annoncée par le rip (après retrait du blanc de tête)
    let orig_total = (dur_ms as f64 / 1000.0 - shift).clamp(0.0, rendered_total);
    let (mut window, mut window_passes) = match usf_window {
        Some((w, p)) => {
            let shifted = w.and_then(|(a, b)| {
                let a = (a - shift).max(0.0);
                let b = (b - shift).max(0.0);
                (a + 0.05 < b && b <= orig_total + 0.05).then_some((a, b))
            });
            let passes = if shifted.is_some() { p } else { None };
            (shifted, passes)
        }
        None => compute_window(
            track,
            &pcm,
            channels,
            rate,
            rendered_total,
            shift,
            orig_total,
        ),
    };
    if usf_extra > 0.0 {
        let keep_frames = ((orig_total * rate as f64).round() as usize)
            .min(pcm.len() / channels as usize);
        pcm.truncate(keep_frames * channels as usize);
        if let Some((a, b)) = window {
            if b > orig_total + 0.05 || a + 0.05 > b {
                window = None;
                window_passes = None;
            }
        }
    }
    let total = pcm.len() as f64 / (channels as f64 * rate as f64);
    Ok(Decoded {
        pcm: Arc::new(pcm),
        channels,
        rate,
        total,
        window,
        window_passes,
        streamable: true,
        channels_names,
    })
}

fn detect_window(
    pcm: &[f32],
    channels: u16,
    rate: u32,
    total: f64,
) -> (Option<(f64, f64)>, Option<u32>) {
    match crate::loopdetect::detect(pcm, channels, rate, total) {
        Some(e) => (Some(e.window()), Some(e.passes)),
        None => (None, None),
    }
}

fn compute_window(
    track: &Track,
    pcm: &[f32],
    channels: u16,
    rate: u32,
    total: f64,
    shift: f64,
    orig_total: f64,
) -> (Option<(f64, f64)>, Option<u32>) {
    if is_vgm_file(&track.file) {
        return (
            shift_window(vgm_window(&track.file, total).ok().flatten(), shift),
            None,
        );
    }
    // PSF : `length` vaut N tours (ou la longueur de lecture), la période se
    // retrouve dans le rendu.
    if crate::psf::length_fade(&track.file).is_some() && !crate::psf::is_n64_usf(&track.file) {
        return detect_window(pcm, channels, rate, total);
    }
    // USF N64 : le moteur zxtune annonce la durée du rip (length/fade) comme
    // boucle, mais le rendu contient souvent une vraie répétition (intro +
    // boucle, ex. DKR « Fossil Canyon » : 7,65 s puis 73,60 s) que la même
    // détection que les PSF retrouve sur l'enveloppe. Trouvée → fenêtre
    // affichée/exportée et lecture PCM ; sinon repli sur la durée du rip.
    if crate::psf::is_n64_usf(&track.file) {
        return match crate::loopdetect::detect_with_score(pcm, channels, rate, total, 0.70) {
            // un motif rythmique court (menu DKR « Options » : 16 s sur 63 s)
            // trompe l'enveloppe sans être la boucle du morceau : on exige que
            // la période couvre une part substantielle de la durée annoncée
            // (et qu'elle tienne dans le PCM retaillé à cette durée)
            Some(e)
                if e.period >= orig_total * 0.40
                    && e.start + e.period <= orig_total + 0.05 =>
            {
                (Some(e.window()), Some(e.passes))
            }
            _ => (None, None),
        };
    }
    // `.m3u` : la durée annoncée est arrondie à la seconde, donc presque
    // toujours un peu courte. Le rendu contient plusieurs tours : on recale
    // sur l'enveloppe.
    if let Some(len) = track
        .length
        .map(|l| l - shift)
        .filter(|l| *l > 4.0 && total > *l * 1.5)
    {
        let refined = crate::loopdetect::refine_announced(pcm, channels, rate, total, len);
        return match refined {
            Some(p) => {
                let passes = ((total / p).round() as u32).max(2);
                (Some((0.0, p)), Some(passes))
            }
            None => match crate::loopdetect::detect(pcm, channels, rate, total) {
                Some(e) if e.start < 1.5 && (e.period / len - 1.0).abs() < 0.10 => {
                    (Some(e.window()), Some(e.passes))
                }
                _ => (None, None),
            },
        };
    }
    // Formats de jeu sans `.m3u` ni info de boucle (SPC : le tag ID666 est la
    // durée avant fondu, pas la période musicale ; 2SF/GSF/… sans playlist) :
    // la vraie période est dans le rendu.
    if crate::util::is_audio(&track.file) && !crate::util::is_common_audio(&track.file) {
        return detect_window(pcm, channels, rate, total);
    }
    (None, None)
}

/// Retire le silence numérique de **tête et de queue** d'un rendu audio
/// courant (voir `decode_uncached`). Seuil très bas (1e-4) : le bruit de fond
/// d'un mp3 n'est pas du blanc, seule une vraie plage muette disparaît. Cap à
/// 10 s de chaque côté, et rien si le reste ferait moins d'une seconde. Le
/// blanc est retiré du PCM : l'export et la lecture voient le même morceau,
/// sans décalage.
fn trim_edge_silence(pcm: &mut Vec<f32>, ch: usize, rate: u32) {
    let ch = ch.max(1);
    let frames = pcm.len() / ch;
    if frames == 0 {
        return;
    }
    let eps = 1e-4f32;
    let cap = (10.0 * rate as f64) as usize;
    let loud = |f: usize| pcm[f * ch..f * ch + ch].iter().any(|v| v.abs() > eps);
    let mut head = 0;
    while head < frames.min(cap) && !loud(head) {
        head += 1;
    }
    let mut tail = frames;
    while tail > head && frames - tail < cap && !loud(tail - 1) {
        tail -= 1;
    }
    if head == 0 && tail == frames {
        return;
    }
    // moins d'une seconde de musique : on ne touche à rien
    if tail.saturating_sub(head) < rate as usize {
        return;
    }
    pcm.truncate(tail * ch);
    pcm.drain(..head * ch);
}

/// Zéros **exacts** en tête d'un rendu, en **trames**, capés à 200 ms
/// (l'artefact de démarrage de zxtune fait 28 à 75 ms ; au-delà c'est un blanc
/// voulu par le rip, on n'y touche pas).
fn head_zeros(pcm: &[f32], ch: usize, rate: u32) -> usize {
    let ch = ch.max(1);
    let cap = (rate as usize / 5).max(1);
    let frames = (pcm.len() / ch).min(cap);
    let mut n = 0;
    for f in 0..frames {
        if pcm[f * ch..f * ch + ch].iter().all(|v| *v == 0.0) {
            n += 1;
        } else {
            break;
        }
    }
    n
}

/// Décale une fenêtre de boucle **absolue** (en-tête VGM/SPC, durée `.m3u`) du
/// blanc retiré au décodage. Sans ce décalage la boucle désignerait un autre
/// instant du morceau (voir `decode_uncached`).
fn shift_window(win: Option<(f64, f64)>, shift: f64) -> Option<(f64, f64)> {
    if shift <= 0.0 {
        return win;
    }
    win.map(|(start, end)| ((start - shift).max(0.0), (end - shift).max(0.0)))
}

/// Zéros **exacts** en tête d'un rendu, capés à 200 ms, **rendus en
/// échantillons entrelacés** (trames × canaux) : c'est l'unité de tous les
/// index de `LoopSource`/`Player`. zxtune/le SPU laisse quelques dizaines de ms
/// à zéro avant la première attaque (mesuré 36 ms sur FF8 « Force Your Way »,
/// 75 ms sur les USF N64). Ce n'est pas de la musique : le rejouer à chaque
/// retour au début fabrique un faux trou. Le blanc est **retiré du PCM** au
/// décodage pour les rendus zxtune ; il ne reste ici qu'un filet pour un PCM
/// encore précédé de zéros (vgmstream), et la timeline n'est jamais touchée par
/// cette fonction.
///
/// Renvoyer des **trames** ici a déjà coûté cher : une trame impaire en stéréo
/// donnait un index impair, donc les canaux inversés (vécu 21/11 : « une fois
/// ça joue plus à gauche, une fois plus à droite »).
pub fn head_silence(pcm: &[f32], channels: usize, rate: u32) -> usize {
    head_zeros(pcm, channels, rate) * channels.max(1)
}

/// Décodage par vgmstream (un tour, sans fondu) + boucle du format.
fn decode_vgmstream(bin: &Path, track: &Track) -> Result<Decoded> {
    let info = crate::vgmstream::info(bin, &track.file, track.subsong)?;
    let wav = scratch_name("vgm");
    crate::vgmstream::decode(bin, &track.file, &wav, track.subsong)?;
    let read = read_wav(&wav);
    scratch_cleanup(&wav);
    let (pcm, channels, rate) = read?;
    let total = pcm.len() as f64 / (channels as f64 * rate as f64);
    // le format ne donne pas toujours de boucle : on regarde dans le rendu
    // (un tour unique a été décodé, donc pas de détection de plusieurs tours)
    let (window, passes) = match info.window() {
        Some(w) => (Some(w), None),
        None => (None, None),
    };
    Ok(Decoded {
        pcm: Arc::new(pcm),
        channels,
        rate,
        total,
        window,
        window_passes: passes,
        streamable: false,
        channels_names: Vec::new(),
    })
}

/// Métadonnées annoncées par zxtune avant de rendre l'audio.
pub struct Probe {
    /// Durée totale rendue (boucle + fondu éventuel).
    pub total: f64,
    /// Fenêtre de boucle `(début, fin)` quand le format la donne.
    pub window: Option<(f64, f64)>,
    pub title: Option<String>,
    pub author: Option<String>,
}

/// Interroge libzxtune pour obtenir durée, point de boucle et tags **sans
/// rendre l'audio** : ouverture du module + lecture des attributs (~ms/piste).
pub fn probe(track: &Track) -> Result<Probe> {
    // formats hors zxtune : vgmstream annonce durée et boucle directement
    if crate::vgmstream::handles(&track.file) {
        if let Some(bin) = crate::vgmstream::binary() {
            if let Ok(info) = crate::vgmstream::info(&bin, &track.file, track.subsong) {
                return Ok(Probe {
                    total: info.total(),
                    window: info.window(),
                    title: None,
                    author: None,
                });
            }
        }
    }
    let module = crate::libzxtune::Module::open(&track.file, track.subsong)
        .map_err(|e| anyhow::anyhow!("zxtune n'a pas ouvert {} : {e}", track.file.display()))?;
    let total = module.duration_ms() as f64 / 1000.0;
    if total <= 0.0 {
        bail!(
            "zxtune n'a pas annoncé de durée pour {}",
            track.file.display()
        );
    }
    let mut probe = Probe {
        total,
        window: None,
        title: module.property("Title"),
        author: module.property("Author"),
    };
    // le VGM est traité à part (en-tête, au sample près) : ne rien stocker ici
    if is_vgm_file(&track.file) {
        return Ok(probe);
    }
    // 1) genh : départ de boucle explicite dans l'en-tête
    if let Some((start, end)) = crate::genh::loop_window(&track.file) {
        probe.window = Some((start, end));
    // 2) PSF/USF : `length` est la durée de lecture déclarée (bound) ; sert de
    //    repli d'affichage, pas de période musicale exacte
    } else if let Some((length, _fade)) = crate::psf::length_fade(&track.file) {
        if length > 2.0 {
            probe.window = Some((0.0, length.min(probe.total.max(length))));
        }
    } else {
        let loop_len = module.loop_duration_ms() as f64 / 1000.0;
        if loop_len > 2.0 && loop_len < probe.total - 0.5 {
            probe.window = Some((0.0, loop_len));
        }
    }
    Ok(probe)
}

fn read_wav(path: &Path) -> Result<(Vec<f32>, u16, u32)> {
    let mut reader = hound::WavReader::open(path)
        .with_context(|| format!("lecture de {}", path.display()))?;
    let spec = reader.spec();
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int => {
            let max = (1u64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| v as f32 / max))
                .collect::<Result<_, _>>()?
        }
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<_, _>>()?,
    };
    Ok((samples, spec.channels, spec.sample_rate))
}

/// Fenêtre de boucle VGM : `total / loop` échantillons à 44,1 kHz (v1.50+).
fn vgm_window(path: &Path, total: f64) -> Result<Option<(f64, f64)>> {
    let mut raw = Vec::new();
    File::open(path)?.take(4 * 1024 * 1024).read_to_end(&mut raw)?;
    if raw.len() >= 2 && raw[0] == 0x1f && raw[1] == 0x8b {
        let mut dec = flate2::read::GzDecoder::new(File::open(path)?);
        raw.clear();
        dec.by_ref().take(4 * 1024 * 1024).read_to_end(&mut raw)?;
    }
    if raw.len() < 0x28 || &raw[0..4] != b"Vgm " {
        return Ok(None);
    }
    let u32_at = |o: usize| u32::from_le_bytes([raw[o], raw[o + 1], raw[o + 2], raw[o + 3]]) as u64;
    let version = u32_at(0x08);
    let total_samples = u32_at(0x18);
    let loop_samples = u32_at(0x20);
    let rate = if version >= 0x0000_0150 {
        44100.0
    } else {
        match u32_at(0x24) {
            0 => 50.0,
            r => r as f64,
        }
    };
    if loop_samples == 0 || total_samples <= loop_samples {
        return Ok(None);
    }
    let end = (total_samples as f64 / rate).min(total);
    let start = (total_samples - loop_samples) as f64 / rate;
    Ok(Some((start, end)))
}

#[cfg(test)]
mod tests {
    /// Le cache RAM et les épingles sont globaux : tous les tests qui les
    /// touchent prennent ce verrou (sinon l'un vide le cache de l'autre).
    static CACHE_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

    use super::*;

    fn fake(samples: usize) -> Decoded {
        Decoded {
            pcm: Arc::new(vec![0.0; samples]),
            channels: 2,
            rate: 44100,
            total: 0.0,
            window: None,
            window_passes: None,
            streamable: false,
            channels_names: Vec::new(),
        }
    }

    /// Le blanc numérique de tête d'un rendu zxtune (montée en régime du
    /// moteur : 75 ms sur les USF N64, 28 à 39 ms sur les PSF) est retiré du
    /// PCM, et les fenêtres absolues suivent le décalage — sans quoi la boucle
    /// désignerait un autre instant du morceau (vécu 26/11, Banjo-Tooie et
    /// FF8).
    #[test]
    fn blanc_numerique_de_tete_retire() {
        let rate = 1000; // 1 kHz : 1 trame = 1 ms
        let ch = 2;
        let mut pcm = vec![0.0f32; 75 * ch]; // 75 ms de zéros exacts
        for i in 0..500 {
            // départ franc mais pas à zéro : sin(0) serait pris pour du blanc
            let v = 0.3 * ((i as f32 + 1.0) * 0.02).sin();
            pcm.push(v);
            pcm.push(v);
        }
        assert_eq!(head_zeros(&pcm, ch, rate), 75);
        // `head_silence` rend des échantillons entrelacés, pas des trames
        assert_eq!(head_silence(&pcm, ch, rate), 150);
        let close = |a: (f64, f64), b: (f64, f64)| {
            (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6
        };
        // fenêtre de format (en-tête VGM, longueur `.m3u`) : décalée d'autant
        assert!(close(
            shift_window(Some((10.0, 120.0)), 0.075).unwrap(),
            (9.925, 119.925)
        ));
        assert!(close(
            shift_window(Some((0.0, 120.0)), 0.075).unwrap(),
            (0.0, 119.925)
        ));
        assert_eq!(shift_window(None, 0.075), None);
        // un blanc de plus de 200 ms n'est pas un artefact de moteur : capé
        assert_eq!(head_zeros(&vec![0.0f32; 5000], ch, rate), 200);
    }

    /// Un blanc numérique de tête et de queue est retiré du PCM (fichier audio
    /// courant) : la grille ne doit pas se caler dessus (vécu 21/11,
    /// `04_The Dungeons.wav` : 1,13 s de blanc au début).
    #[test]
    fn blanc_de_tete_et_queue_retire() {
        let rate = 1000;
        let ch = 2;
        let mut pcm = vec![0.0f32; 2 * ch]; // 2 s de blanc en tête
        for i in 0..(3 * rate) {
            // le premier échantillon doit être franc : sin(0) = 0 serait pris
            // pour du blanc et rognerait une trame
            let v = 0.5 * ((i as f32 + 1.0) * 0.01).sin();
            pcm.push(v);
            pcm.push(v);
        }
        pcm.extend(std::iter::repeat_n(0.0f32, 4 * ch)); // 4 s de blanc en queue
        trim_edge_silence(&mut pcm, ch, rate);
        assert_eq!(pcm.len(), 3 * rate as usize * ch, "3 s de musique, rien d'autre");
        // un morceau qui commence et finit par du son n'est pas touché
        let mut pcm = vec![0.5f32; 3 * rate as usize * ch];
        let avant = pcm.len();
        trim_edge_silence(&mut pcm, ch, rate);
        assert_eq!(pcm.len(), avant);
        // un blanc suivi de moins d'une seconde : on ne touche à rien
        let mut pcm = vec![0.0f32; 2 * ch];
        pcm.extend(std::iter::repeat_n(0.5f32, rate as usize / 2));
        trim_edge_silence(&mut pcm, ch, rate);
        assert_eq!(pcm.len(), 2 * ch + rate as usize / 2);
    }

    /// Le cache mémoire doit rester borné et oublier d'abord la piste la moins
    /// récemment jouée (JPEG des 512 Mo : 4 pistes de 6 min, 20/11).
    #[test]
    fn cache_memoire_borne_et_lru() {
        // le cache et les épingles sont globaux : les tests qui les touchent
        // ne doivent pas tourner en parallèle (sinon l'un vide l'autre)
        let _g = CACHE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("RETROPLAYER_RAM_MB", "1"); // 1 Mo : 250 000 f32
        ram().lock().unwrap().clear();
        unpin_all();

        ram_put("a".into(), fake(1000));
        ram_put("b".into(), fake(1000));
        assert_eq!(ram().lock().unwrap().len(), 2);

        // rejouer « a » le rend le plus récent
        assert!(ram_get("a").is_some());
        {
            let list = ram().lock().unwrap();
            assert_eq!(list.last().unwrap().0, "a");
            assert_eq!(list.first().unwrap().0, "b");
        }

        // deux grosses entrées de 800 Ko : la seconde pousse le total au-delà
        // du plafond, on évince par ordre d'ancienneté (b, puis a, puis c)
        ram_put("c".into(), fake(200_000));
        ram_put("d".into(), fake(200_000));
        assert!(ram_get("b").is_none(), "la plus ancienne doit partir d'abord");
        assert!(ram_get("a").is_none());
        assert!(ram_get("c").is_none());
        assert!(ram_get("d").is_some(), "la piste en cours ne s'évince jamais");

        clear_ram_cache();
        assert_eq!(ram().lock().unwrap().len(), 0);
    }

    #[test]
    fn source_epinglee_jamais_evincee() {
        let _g = CACHE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("RETROPLAYER_RAM_MB", "1");
        ram().lock().unwrap().clear();
        unpin_all();
        ram_put("projet".into(), fake(1000));
        pinned().lock().unwrap().insert("projet".into());
        ram_put("autre".into(), fake(200_000));
        ram_put("encore".into(), fake(200_000));
        assert!(ram_get("projet").is_some(), "la source du projet reste");
        assert!(ram_get("autre").is_none(), "la plus ancienne part d'abord");
        assert!(ram_get("encore").is_some(), "la dernière arrive reste");
        unpin_all();
        ram_put("encore2".into(), fake(200_000));
        ram_put("encore3".into(), fake(200_000));
        assert!(ram_get("projet").is_none(), "sans épingle, l'LRU reprend");
        clear_ram_cache();
    }
}



