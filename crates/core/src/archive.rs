use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};

use crate::db::Db;
use crate::model::{Entry, Track};
use crate::util::{archives_dir, is_audio, is_playlist};

pub struct Archive {
    pub base: PathBuf,
    pub tracks: Vec<Track>,
    pub composer: Option<String>,
    pub album: Option<String>,
}

/// Version du marqueur d'archive : à incrémenter quand l'analyse des pistes
/// change, pour que les caches existants soient réindexés sans retéléchargement.
const CACHE_VERSION: &str = "5";

/// Télécharge et extrait l'archive si besoin, puis renvoie la liste des pistes.
pub fn ensure(
    entry: &Entry,
    db: &Db,
    on_progress: &mut dyn FnMut(f32, &str),
) -> Result<Archive> {
    // Fichier audio déposé sur la fenêtre (mp3, flac, wav, ogg…, demande user
    // 21/11) : il n'y a ni archive à extraire ni piste à sonder, le fichier
    // **est** la piste. Aucun accès réseau, aucune écriture dans le cache.
    if entry.site == crate::model::LOCAL_SITE {
        let file = PathBuf::from(&entry.path);
        if !file.exists() {
            bail!("fichier introuvable : {}", file.display());
        }
        let base = file
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("/"));
        return Ok(Archive {
            base,
            tracks: vec![Track {
                subsong: 1,
                title: entry.name.clone(),
                file,
                length: None,
                loop_start: None,
                loop_end: None,
            }],
            composer: None,
            album: None,
        });
    }

    let dir = archives_dir().join(entry.id.to_string());
    let base = dir.join("x");
    let marker = dir.join(".complete");
    fs::create_dir_all(&dir)?;

    // « ok » = extraction d'une version précédente : les fichiers restent bons,
    // seul l'index des pistes est à refaire. Absent = tentative interrompue.
    let marker_txt = fs::read_to_string(&marker).ok();
    let fresh = marker_txt
        .as_deref()
        .map(|s| s.trim() == CACHE_VERSION)
        .unwrap_or(false);

    if fresh && base.exists() {
        let tracks = db.load_tracks(entry.id, &base)?;
        if !tracks.is_empty() {
            let (composer, album) = read_meta(&base);
            return Ok(Archive {
                base,
                tracks,
                composer,
                album,
            });
        }
    }

    // Pas de suppression de `x/` quand la marque est absente : une analyse de
    // pistes qui a échoué (aucune piste reconnue) laissait le dossier sans
    // marque, et le lancement suivant **effaçait** 700 Mo déjà extraits avant
    // de les re-télécharger (vécu 21/11, Super Mario Galaxy). L'extraction 7z
    // est idempotente : elle réécrit les fichiers manquants par-dessus.

    if !base.exists() {
        let archive = dir.join("archive.7z");
        if !archive.exists() {
            on_progress(0.0, "connexion au serveur");
            let mut last_pct = -1i32;
            let mut last_pct_unknown = 0u64;
            download(&entry.url(), &archive, |got, total| {
                match total {
                    Some(t) if t > 0 => {
                        let frac = (got as f64 / t as f64).clamp(0.0, 1.0);
                        let pct = (frac * 100.0) as i32;
                        // un message par pourcent : le statut reste fluide sans
                        // inonder la GUI (64 Ko par message = des milliers)
                        if pct != last_pct || got >= t {
                            last_pct = pct;
                            on_progress(
                                (frac * 0.75) as f32,
                                &format!(
                                    "téléchargement {:.1} / {:.1} Mo",
                                    got as f64 / 1e6,
                                    t as f64 / 1e6
                                ),
                            );
                        }
                    }
                    // taille inconnue (chunked) : progression indéterminée,
                    // mais on montre les Mo reçus pour prouver que ça avance
                    _ => {
                        let step = 512 * 1024u64;
                        if got == 0 || got >= last_pct_unknown + step {
                            last_pct_unknown = got;
                            on_progress(
                                -1.0,
                                &format!("téléchargement {:.1} Mo", got as f64 / 1e6),
                            );
                        }
                    }
                }
            })?;
            on_progress(0.75, "téléchargement terminé");
        }
        on_progress(0.76, "extraction");
        fs::create_dir_all(&base)?;
        extract_with_progress(&archive, &base, on_progress)
            .with_context(|| format!("extraction de {}", archive.display()))?;
        let _ = fs::remove_file(&archive);
    }

    on_progress(0.95, "analyse des pistes");
    let (tracks, composer, album) = scan(&base)?;
    if tracks.is_empty() {
        bail!("aucune piste reconnue dans {}", entry.name);
    }
    db.save_tracks(entry.id, &tracks, &base)?;
    fs::write(&marker, CACHE_VERSION)?;
    on_progress(1.0, "prêt");
    Ok(Archive {
        base,
        tracks,
        composer,
        album,
    })
}

/// Extrait l'archive en reportant la progression (octets décompressés sur le
/// total annoncé par l'en-tête 7z, avec le nom du fichier courant). Le callback
/// `on_progress` de `ensure` reçoit une fraction 0,76..0,95.
fn extract_with_progress(
    archive: &Path,
    dest: &Path,
    on_progress: &mut dyn FnMut(f32, &str),
) -> Result<()> {
    use std::io::BufWriter;
    let (total_bytes, total_files) = match sevenz_rust2::Archive::open(archive) {
        Ok(a) => {
            let files: Vec<_> = a.files.iter().filter(|e| !e.is_directory).collect();
            (
                files.iter().map(|e| e.size).sum::<u64>(),
                files.len().max(1),
            )
        }
        Err(_) => (0, 1),
    };
    let mut done = 0u64;
    let mut files_done = 0usize;
    let mut last_emit = std::time::Instant::now()
        .checked_sub(Duration::from_millis(200))
        .unwrap_or_else(std::time::Instant::now);
    let mut last_pct = -1i32;
    sevenz_rust2::decompress_file_with_extract_fn(archive, dest, |entry, reader, path| {
        if entry.is_directory() {
            if !path.exists() {
                fs::create_dir_all(path)?;
            }
            return Ok(true);
        }
        if let Some(parent) = path.parent() {
            if !parent.exists() {
                fs::create_dir_all(parent)?;
            }
        }
        let file = File::create(path)?;
        let mut writer = BufWriter::new(file);
        let mut buf = vec![0u8; 128 * 1024];
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            writer.write_all(&buf[..n])?;
            done += n as u64;
            let now = std::time::Instant::now();
            let pct = if total_bytes > 0 {
                (done as f64 / total_bytes as f64 * 100.0).min(100.0) as i32
            } else {
                -1
            };
            if now.duration_since(last_emit) >= Duration::from_millis(120)
                || done >= total_bytes
                || pct != last_pct
            {
                last_emit = now;
                last_pct = pct;
                let frac = if total_bytes > 0 {
                    (done as f64 / total_bytes as f64).clamp(0.0, 1.0) as f32
                } else {
                    files_done as f32 / total_files as f32
                };
                on_progress(
                    0.76 + frac * 0.19,
                    &format!(
                        "extraction {}/{} : {}",
                        (files_done + 1).min(total_files),
                        total_files,
                        entry.name()
                    ),
                );
            }
        }
        writer.flush()?;
        files_done += 1;
        Ok(true)
    })?;
    on_progress(0.95, "analyse des pistes");
    Ok(())
}

fn download(
    url: &str,
    dest: &Path,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<()> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60))
        .user_agent("retroplayer/0.1")
        .build();
    let resp = agent.get(url).call().with_context(|| format!("GET {url}"))?;
    let total = resp
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok());
    let mut reader = resp.into_reader();
    let part = dest.with_extension("part");
    let mut file = File::create(&part)?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut got = 0u64;
    on_progress(0, total);
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        got += n as u64;
        on_progress(got, total);
    }
    file.flush()?;
    drop(file);
    if got == 0 {
        let _ = fs::remove_file(&part);
        bail!("téléchargement vide : {url}");
    }
    fs::rename(&part, dest)?;
    Ok(())
}

fn scan(base: &Path) -> Result<(Vec<Track>, Option<String>, Option<String>)> {
    let mut audio = Vec::new();
    let mut playlists = Vec::new();
    walk(base, &mut audio, &mut playlists)?;

    if let Some(m3u) = playlists
        .iter()
        .max_by_key(|p| fs::metadata(p).map(|m| m.len()).unwrap_or(0))
    {
        let text = fs::read_to_string(m3u).unwrap_or_default();
        let doc = crate::m3u::parse(&text);
        let dir = m3u.parent().unwrap_or(base);
        let mut tracks = Vec::new();
        for e in &doc.entries {
            // le .m3u référence des noms relatifs, parfois encodés en %20
            let raw = crate::m3u::unescape(&e.file);
            let path = dir.join(&raw);
            let path = if path.exists() {
                path
            } else {
                match audio
                    .iter()
                    .find(|p| p.file_name() == path.file_name())
                    .cloned()
                {
                    Some(p) => p,
                    None => continue,
                }
            };
            tracks.push(Track {
                subsong: e.subsong.unwrap_or(1),
                title: e.title.clone(),
                file: path,
                length: e.length,
                loop_start: None,
                loop_end: None,
            });
        }
        if !tracks.is_empty() {
            return Ok((tracks, doc.composer, doc.album));
        }
    }

    audio.sort();
    let tracks = audio
        .into_iter()
        .map(|p| {
            let title = p
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "piste".into());
            Track {
                subsong: 1,
                title,
                file: p,
                length: None,
                loop_start: None,
                loop_end: None,
            }
        })
        .collect();
    Ok((tracks, None, None))
}

fn read_meta(base: &Path) -> (Option<String>, Option<String>) {
    let mut audio = Vec::new();
    let mut playlists = Vec::new();
    if walk(base, &mut audio, &mut playlists).is_err() {
        return (None, None);
    }
    if let Some(m3u) = playlists.first() {
        if let Ok(text) = fs::read_to_string(m3u) {
            let doc = crate::m3u::parse(&text);
            return (doc.composer, doc.album);
        }
    }
    (None, None)
}

fn walk(dir: &Path, audio: &mut Vec<PathBuf>, playlists: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        // fichiers cachés / copies de travail : jamais des pistes
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if name.starts_with('.') {
                continue;
            }
        }
        if path.is_dir() {
            walk(&path, audio, playlists)?;
        } else if is_audio(&path) || crate::vgmstream::handles(&path) {
            // les formats que **seul** vgmstream lit (.ast, .brstm, .bfstm,
            // .adx, .fsb…) n'étaient pas vus du tout : l'archive apparaissait
            // vide (« aucune piste reconnue », vécu 21/11 — Super Mario Galaxy
            // a 74 .ast et zéro piste listée). `handles` est la source unique
            // des extensions que le décodeur sait ouvrir.
            // les `.txtp` de 0 octet des rips sont des marqueurs de canaux
            // (multi-piste), pas des morceaux : on ne les liste pas.
            if fs::metadata(&path).map(|m| m.len() > 0).unwrap_or(false) {
                audio.push(path);
            }
        } else if is_playlist(&path) {
            playlists.push(path);
        }
    }
    Ok(())
}

/// Archive déjà extraite dans le cache.
#[derive(Clone, Debug)]
pub struct Cached {
    pub entry_id: i64,
    pub bytes: u64,
    pub tracks: usize,
}

/// Liste les archives présentes dans `~/.cache/retroplayer/archives`.
pub fn cached(db: &Db) -> Result<Vec<Cached>> {
    let root = archives_dir();
    let mut out = Vec::new();
    if !root.exists() {
        return Ok(out);
    }
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Ok(id) = entry.file_name().to_string_lossy().parse::<i64>() else {
            continue;
        };
        if !path.join(".complete").exists() {
            continue;
        }
        out.push(Cached {
            entry_id: id,
            bytes: dir_size(&path).unwrap_or(0),
            tracks: db.track_count(id).unwrap_or(0),
        });
    }
    out.sort_by_key(|c| c.entry_id);
    Ok(out)
}

/// Supprime une archive du cache (extraction + WAV décodés associés).
pub fn delete_cached(entry_id: i64, db: &Db) -> Result<u64> {
    let dir = archives_dir().join(entry_id.to_string());
    let bytes = dir_size(&dir).unwrap_or(0);
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    // les échantillons décodés vivent en mémoire : ils n'ont plus de raison
    // d'y rester une fois l'archive supprimée
    crate::decode::clear_ram_cache();
    db.forget_tracks(entry_id)?;
    Ok(bytes)
}

fn dir_size(path: &Path) -> std::io::Result<u64> {
    let mut total = 0;
    if !path.exists() {
        return Ok(0);
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        total += if meta.is_dir() {
            dir_size(&entry.path())?
        } else {
            meta.len()
        };
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::LOCAL_SITE;

    /// Un fichier déposé sur la fenêtre n'est ni téléchargé ni extrait : le
    /// fichier est la piste (une seule).
    #[test]
    fn fichier_local_une_piste_sans_reseau() {
        let dir = std::env::temp_dir().join(format!("rp-local-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let f = dir.join("Morceau.mp3");
        fs::write(&f, b"ensure ne decode pas").unwrap();
        let db = Db::open(&dir.join("db.sqlite")).unwrap();
        let entry = Entry {
            id: -42,
            site: LOCAL_SITE.into(),
            folder: dir.display().to_string(),
            name: "Morceau".into(),
            path: f.display().to_string(),
        };
        let mut progressed = false;
        let a = ensure(&entry, &db, &mut |_, _| progressed = true).unwrap();
        assert_eq!(a.tracks.len(), 1);
        assert_eq!(a.tracks[0].title, "Morceau");
        assert_eq!(a.tracks[0].file, f);
        assert!(!progressed, "aucun téléchargement ni extraction");
        let _ = fs::remove_dir_all(&dir);
    }
}
