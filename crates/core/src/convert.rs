use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};
use lofty::config::WriteOptions;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::prelude::Accessor;
use lofty::tag::{Tag, TagType};

use crate::model::{LoopWindow, Track};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    /// MP3 à débit variable, qualité maximale (`-V 0`, ≈ 245 kb/s) : meilleur
    /// rapport taille/qualité pour une écoute (demande user 21/11).
    Mp3Vbr,
    /// MP3 à débit constant 320 kb/s : taille prévisible, compatible partout.
    Mp3Cbr,
    Flac,
}

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Format::Mp3Vbr | Format::Mp3Cbr => "mp3",
            Format::Flac => "flac",
        }
    }

    /// Libellé d'interface (boutons d'export).
    pub fn label(self) -> &'static str {
        match self {
            Format::Mp3Vbr => "MP3 VBR",
            Format::Mp3Cbr => "MP3 320",
            Format::Flac => "FLAC",
        }
    }

    /// Aide du bouton : ce que le choix coûte en taille.
    pub fn hint(self) -> &'static str {
        match self {
            Format::Mp3Vbr => {
                "MP3 à débit variable, qualité maximale (≈ 245 kb/s) : \
                              le plus léger à qualité équivalente"
            }
            Format::Mp3Cbr => {
                "MP3 à débit constant 320 kb/s : taille prévisible, \
                               compatible partout"
            }
            Format::Flac => "FLAC sans perte (≈ 2× plus gros qu'un MP3 320)",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Tags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
}

/// Exporte une piste en MP3/FLAC (nommage, tags, ffmpeg).
///
/// Le PCM vient de `decode` (libzxtune, une passe `Duration` sans fondu de
/// sortie) puis de l'encodeur ffmpeg déjà utilisé par les montages — plus de
/// dépendance au backend MP3 de la CLI zxtune.
pub fn export(
    track: &Track,
    channels_mask: u64,
    out_dir: &Path,
    format: Format,
    tags: &Tags,
) -> Result<PathBuf> {
    let decoded = crate::decode::decode_with_mask(track, channels_mask)?;
    let name = if sanitize(&track.title).is_empty() {
        "track".to_string()
    } else {
        track.title.clone()
    };
    export_pcm(
        &decoded.pcm,
        decoded.channels,
        decoded.rate,
        out_dir,
        format,
        tags,
        &name,
    )
}

/// Exporte la **boucle** active (`window`) en MP3/FLAC : un fichier court qui
/// se répète proprement (la fenêtre détectée, l'en-tête VGM/GENH ou l'A/B
/// appliqué). Le nom porte le suffixe ` (boucle)` pour ne pas écraser la piste.
pub fn export_loop(
    track: &Track,
    window: LoopWindow,
    channels_mask: u64,
    out_dir: &Path,
    format: Format,
    tags: &Tags,
) -> Result<PathBuf> {
    let start = window.start.max(0.0);
    let end = window.end.max(start);
    if end - start < 0.05 {
        bail!("boucle vide ou invalide ({start:.3} s → {end:.3} s)");
    }
    let base = sanitize(&track.title);
    let name = if base.is_empty() {
        "boucle".to_string()
    } else {
        format!("{base} (boucle)")
    };
    export_segments(track, &[(start, end)], channels_mask, out_dir, format, tags, &name)
}

/// Exporte une **suite** de tranches `[start, end]` d'une piste en un seul
/// fichier MP3/FLAC. Les tranches peuvent se répéter : c'est l'arrangement de
/// la découpe rythmique (« la même mesure deux fois, puis la suivante »).
///
/// Le PCM vient du cache mémoire (`decode`) : aucune piste n'est re-rendue si
/// elle vient d'être jouée. L'encodage passe par `ffmpeg`, qui reçoit les
/// échantillons en f32 LE sur stdin — rien d'intermédiaire sur le disque.
pub fn export_segments(
    track: &Track,
    spans: &[(f64, f64)],
    channels_mask: u64,
    out_dir: &Path,
    format: Format,
    tags: &Tags,
    name: &str,
) -> Result<PathBuf> {
    if spans.is_empty() {
        bail!("aucun segment à exporter");
    }
    let decoded = crate::decode::decode_with_mask(track, channels_mask)?;
    let ch = decoded.channels.max(1) as usize;
    let fps = decoded.rate as f64 * ch as f64;
    let head = crate::decode::head_silence(&decoded.pcm, ch, decoded.rate);
    let ranges = segment_ranges(spans, fps, ch, decoded.total, decoded.pcm.len(), head);
    if ranges.is_empty() {
        bail!("segments vides : rien à encoder");
    }

    std::fs::create_dir_all(out_dir)?;
    let mut base = sanitize(name);
    if base.is_empty() {
        base = "montage".into();
    }
    let mut target = out_dir.join(format!("{base}.{}", format.ext()));
    let mut n = 2;
    while target.exists() {
        target = out_dir.join(format!("{base} ({n}).{}", format.ext()));
        n += 1;
    }

    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "f32le",
        "-ar",
        &decoded.rate.to_string(),
        "-ac",
        &decoded.channels.to_string(),
        "-i",
        "pipe:0",
        "-map_metadata",
        "-1",
    ]);
    match format {
        // même échelle que zxtune : VBR qualité maximale, ou CBR 320
        Format::Mp3Vbr => cmd.args(["-c:a", "libmp3lame", "-q:a", "0"]),
        Format::Mp3Cbr => cmd.args(["-c:a", "libmp3lame", "-b:a", "320k"]),
        Format::Flac => cmd.args(["-c:a", "flac", "-compression_level", "8"]),
    };
    let mut child = cmd
        .arg(&target)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("lancement de ffmpeg (segments)")?;
    {
        let mut stdin = std::io::BufWriter::new(child.stdin.take().context("stdin ffmpeg")?);
        let mut buf = Vec::with_capacity(64 * 1024);
        for (a, b) in ranges {
            for v in &decoded.pcm[a..b] {
                buf.extend_from_slice(&v.to_le_bytes());
                if buf.len() >= 64 * 1024 {
                    stdin.write_all(&buf)?;
                    buf.clear();
                }
            }
        }
        stdin.write_all(&buf)?;
        stdin.flush()?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() || !target.exists() {
        bail!(
            "ffmpeg a échoué : {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let _ = tag(&target, format, tags);
    Ok(target)
}

/// Encode un PCM déjà rendu (projet RetroPlayer) en MP3/FLAC, avec les mêmes
/// règles de nommage et de tags que l'export d'un montage.
pub fn export_pcm(
    pcm: &[f32],
    channels: u16,
    rate: u32,
    out_dir: &Path,
    format: Format,
    tags: &Tags,
    name: &str,
) -> Result<PathBuf> {
    let ch = channels.max(1) as usize;
    let frames = pcm.len() / ch;
    if frames == 0 {
        bail!("rien à exporter");
    }
    std::fs::create_dir_all(out_dir)?;
    let mut base = sanitize(name);
    if base.is_empty() {
        base = "montage".into();
    }
    let mut target = out_dir.join(format!("{base}.{}", format.ext()));
    let mut n = 2;
    while target.exists() {
        target = out_dir.join(format!("{base} ({n}).{}", format.ext()));
        n += 1;
    }
    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "f32le",
        "-ar",
        &rate.max(1).to_string(),
        "-ac",
        &channels.max(1).to_string(),
        "-i",
        "pipe:0",
        "-map_metadata",
        "-1",
    ]);
    match format {
        Format::Mp3Vbr => cmd.args(["-c:a", "libmp3lame", "-q:a", "0"]),
        Format::Mp3Cbr => cmd.args(["-c:a", "libmp3lame", "-b:a", "320k"]),
        Format::Flac => cmd.args(["-c:a", "flac", "-compression_level", "8"]),
    };
    let mut child = cmd
        .arg(&target)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("lancement de ffmpeg (projet)")?;
    {
        let mut stdin = std::io::BufWriter::new(child.stdin.take().context("stdin ffmpeg")?);
        let mut buf = Vec::with_capacity(64 * 1024);
        for v in &pcm[..frames * ch] {
            buf.extend_from_slice(&v.to_le_bytes());
            if buf.len() >= 64 * 1024 {
                stdin.write_all(&buf)?;
                buf.clear();
            }
        }
        stdin.write_all(&buf)?;
        stdin.flush()?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() || !target.exists() {
        bail!(
            "ffmpeg a échoué : {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let _ = tag(&target, format, tags);
    Ok(target)
}

/// Bornes d'échantillons des tranches d'une suite, alignées sur des trames
/// complètes (un demi-échantillon inverserait les canaux du reste du fichier).
/// Le **blanc numérique de tête** du rendu (36 ms sur FF8 « Force Your Way »)
/// est retiré quand l'export commence à 0 — même règle qu'à la lecture ; au
/// milieu d'une suite, on n'y touche pas.
fn segment_ranges(
    spans: &[(f64, f64)],
    fps: f64,
    ch: usize,
    total: f64,
    pcm_len: usize,
    head_samples: usize,
) -> Vec<(usize, usize)> {
    let frame_of = |s: f64| -> usize { (((s.clamp(0.0, total) * fps).round() as usize) / ch) * ch };
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for (start, end) in spans {
        let a = frame_of(*start);
        let b = frame_of(*end).min(pcm_len);
        if b > a {
            ranges.push((a, b));
        }
    }
    if let Some((a, b)) = ranges.first_mut() {
        if *a == 0 && head_samples > 0 {
            *a = head_samples.min(*b);
        }
    }
    ranges.retain(|(a, b)| b > a);
    ranges
}

fn tag(path: &Path, format: Format, tags: &Tags) -> Result<()> {
    let mut tagged = lofty::read_from_path(path).context("lecture des tags")?;
    let tag_type = match format {
        Format::Mp3Vbr | Format::Mp3Cbr => TagType::Id3v2,
        Format::Flac => TagType::VorbisComments,
    };
    let mut tag = tagged
        .remove(tag_type)
        .unwrap_or_else(|| Tag::new(tag_type));
    if let Some(t) = &tags.title {
        tag.set_title(t.clone());
    }
    if let Some(a) = &tags.artist {
        tag.set_artist(a.clone());
    }
    if let Some(a) = &tags.album {
        tag.set_album(a.clone());
    }
    tagged.insert_tag(tag);
    tagged.save_to_path(path, WriteOptions::default())?;
    Ok(())
}

fn sanitize(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    cleaned.trim().trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// L'export d'une suite qui commence à la première tranche ne doit pas
    /// emporter le blanc numérique de tête du rendu (vécu 21/11, FF8).
    #[test]
    fn export_saute_le_blanc_de_tete() {
        // 1000 trames/s, stéréo : fps = 2000 échantillons par seconde
        let spans = [(0.0, 2.0), (2.0, 4.0)];
        let r = segment_ranges(&spans, 2000.0, 2, 10.0, 20000, 320);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].0, 320, "160 trames de blanc × 2 canaux");
        assert_eq!(r[0].1, 4000);
        assert_eq!(r[1], (4000, 8000), "la suite suivante est intacte");
        // une suite qui commence plus loin garde tout son début
        let r = segment_ranges(&[(3.0, 5.0)], 2000.0, 2, 10.0, 20000, 320);
        assert_eq!(r[0].0, 6000);
        // une tranche entièrement dans le blanc ne produit rien
        let r = segment_ranges(&[(0.0, 0.1)], 2000.0, 2, 10.0, 2000, 320);
        assert!(r.is_empty(), "{r:?}");
    }

    /// Une fenêtre de boucle vide est refusée avant de lancer ffmpeg.
    #[test]
    fn boucle_vide_refusee() {
        let track = Track {
            subsong: 1,
            title: "t".into(),
            file: PathBuf::from("/nonexistent.spc"),
            length: None,
            loop_start: None,
            loop_end: None,
        };
        let r = export_loop(
            &track,
            LoopWindow { start: 5.0, end: 5.0 },
            0,
            Path::new("/tmp"),
            Format::Flac,
            &Tags::default(),
        );
        assert!(r.is_err());
    }

    /// Les deux qualités MP3 restent du `.mp3` (même extension, même tag
    /// ID3v2) : c'est le mode d'encodage qui change.
    #[test]
    fn qualites_mp3_et_extension() {
        assert_eq!(Format::Mp3Vbr.ext(), "mp3");
        assert_eq!(Format::Mp3Cbr.ext(), "mp3");
        assert_eq!(Format::Flac.ext(), "flac");
        assert_eq!(Format::Mp3Vbr.label(), "MP3 VBR");
        assert_eq!(Format::Mp3Cbr.label(), "MP3 320");
        assert_eq!(Format::Flac.label(), "FLAC");
    }
}
