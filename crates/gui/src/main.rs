//! RetroPlayer — GUI egui : navigation joshw.info, lecture rodio, export MP3/FLAC.

mod meter;
mod theme;
mod widgets;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use eframe::egui::{
    self, Align, Align2, Button, Color32, CornerRadius, FontFamily, FontId, Frame, Layout, Margin,
    Pos2, Rect, RichText, Sense, Stroke, Vec2,
};
use retroplayer_core::archive::Archive;
use retroplayer_core::convert::{Format, Tags};
use retroplayer_core::db::Db;
use retroplayer_core::decode::{self, Decoded};
use retroplayer_core::model::{Entry, LoopWindow, Track};
use retroplayer_core::player::Player;
use retroplayer_core::{joshw, util};

use crate::meter::ChannelMeter;
use crate::widgets::{TimelineView, channel_strip, paint_eq, paint_spinner, pill_button, tab_button, timeline, transport_play};

fn main() -> eframe::Result<()> {
    // icône de la fenêtre (barre des tâches) : pixel-art embarquée,
    // générée par assets/make-icon.py
    let icon = egui::IconData {
        rgba: include_bytes!("../../../assets/icon.rgba").to_vec(),
        width: 128,
        height: 128,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1320.0, 840.0])
            .with_min_inner_size([900.0, 560.0])
            .with_icon(icon)
            // app_id Wayland = nom du `.desktop` : sans lui KWin ne rattache pas
            // la fenêtre et affiche l'icône générique (même piège que glauncher)
            .with_app_id("retroplayer")
            .with_title("RetroPlayer"),
        ..Default::default()
    };
    eframe::run_native(
        "RetroPlayer",
        options,
        Box::new(|_cc| Ok(Box::new(App::new()))),
    )
}

// ---------------------------------------------------------------- jobs

enum Job {
    Open(Entry),
    Play { entry: Entry, ordinal: usize },
    Convert {
        entry: Entry,
        ordinal: usize,
        out: PathBuf,
        format: Format,
        tags: Tags,
        /// Fenêtre de boucle à exporter ; `None` = piste entière.
        loop_window: Option<LoopWindow>,
        /// Canaux coupés pour cet export (masque zxtune).
        channel_mask: u64,
    },
    Delete(i64),
    Update,
}

enum Msg {
    Status(String),
    Progress(f32),
    Tracks(Vec<Track>, Option<String>, Option<String>, Entry),
    Playing(
        Vec<Track>,
        usize,
        Decoded,
        Option<String>,
        Option<String>,
        Entry,
    ),
    /// Durée / fenêtre de boucle mesurées pour une piste (entry, ordinal).
    Timing(i64, usize, Option<f64>, Option<(f64, f64)>),
    Converted(PathBuf),
    Deleted(i64, u64),
    ReloadDb,
    Error(String),
}

// ---------------------------------------------------------------- état

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Catalogue,
    Cached,
}

struct CachedRow {
    entry_idx: Option<usize>,
    entry_id: i64,
    bytes: u64,
    tracks: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortBy {
    Name,
    Console,
    Date,
}

impl SortBy {
    fn label(self) -> &'static str {
        match self {
            SortBy::Name => "tri : nom",
            SortBy::Console => "tri : console",
            SortBy::Date => "tri : date",
        }
    }
}

struct RowMeta {
    title: String,
    sort_key: String,
    console: &'static str,
    date: Option<String>,
    tags: String,
}

struct App {
    db: Db,
    entries: Vec<Entry>,
    rows: Vec<RowMeta>,
    consoles: Vec<&'static str>,
    filtered: Vec<usize>,

    query: String,
    last_query: String,
    console_filter: Option<&'static str>,
    sort: SortBy,
    last_console: Option<&'static str>,
    last_sort: SortBy,

    /// Sélection dans la liste de gauche (détails) — indépendante de l'archive
    /// dont la liste de pistes est affichée (`tracks_entry`).
    selected: Option<usize>,
    tracks: Vec<Track>,
    tracks_entry: Option<Entry>,
    track_ordinal: Option<usize>,
    composer: Option<String>,
    album: Option<String>,

    player: Option<Player>,
    looping: bool,
    volume: f32,
    ab_a: Option<f64>,
    ab_b: Option<f64>,
    ab_msg: Option<String>,

    /// Titre / archive de la piste réellement en lecture (même si l'utilisateur
    /// ouvre une autre archive pendant la lecture).
    playing_title: Option<String>,
    playing_archive: Option<String>,
    playing_entry_id: Option<i64>,
    /// Piste dont le chargement (téléchargement, extraction, décodage) est en cours.
    loading_track: Option<usize>,

    /// Canaux du module en cours (zxtune `ChannelsNames`), masque de coupure
    /// (bit N = 1 → canal N muet) et visualiseur par canal.
    channel_names: Vec<String>,
    channel_mask: u64,
    waveform: Vec<f32>,
    meter: Option<ChannelMeter>,

    status: String,
    busy: bool,
    progress: f32,

    job_tx: Sender<Job>,
    msg_tx: Sender<Msg>,
    msg_rx: Receiver<Msg>,

    out_dir: String,
    format: Format,
    last_export: Option<String>,

    styled: bool,
    focus_search: bool,
    window_title: String,

    view: View,
    cached: Vec<CachedRow>,
    pending_delete: Option<i64>,
    scroll_to_selected: bool,
    probe_cancel: Arc<AtomicBool>,
}

impl App {
    fn new() -> Self {
        let initial_query = std::env::args()
            .skip(1)
            .find(|a| !a.starts_with('-'))
            .unwrap_or_default();
        let (job_tx, msg_tx, msg_rx) = spawn_worker();
        let (db, entries, status) = match Db::open(&util::db_path()) {
            Ok(db) => {
                let entries = db.all_entries().unwrap_or_default();
                let n = entries.len();
                let status = if n == 0 {
                    "Base vide : clique sur « Mettre à jour »".to_string()
                } else {
                    format!("{n} archives en base")
                };
                (db, entries, status)
            }
            Err(e) => {
                let db = Db::open(&util::db_path()).expect("base");
                (db, Vec::new(), format!("Erreur base : {e}"))
            }
        };
        let (rows, consoles) = build_meta(&entries);
        let filtered = (0..entries.len()).collect();
        let out_dir = util::music_dir().join("RetroPlayer").display().to_string();
        // boucle active par défaut (demande user, 30/12/2026) ; le lecteur créé
        // avant tout chargement doit refléter le même état pour la touche L
        let mut player = Player::new().ok();
        if let Some(p) = player.as_mut() {
            p.set_looping(true);
        }
        let mut app = Self {
            db,
            entries,
            rows,
            consoles,
            filtered,
            query: initial_query,
            last_query: String::new(),
            console_filter: None,
            sort: SortBy::Name,
            last_console: None,
            last_sort: SortBy::Name,
            selected: None,
            tracks: Vec::new(),
            tracks_entry: None,
            track_ordinal: None,
            composer: None,
            album: None,
            player,
            looping: true,
            volume: 1.0,
            ab_a: None,
            ab_b: None,
            ab_msg: None,
            playing_title: None,
            playing_archive: None,
            playing_entry_id: None,
            loading_track: None,
            channel_names: Vec::new(),
            channel_mask: 0,
            waveform: Vec::new(),
            meter: None,
            status,
            busy: false,
            progress: 0.0,
            job_tx,
            msg_tx,
            msg_rx,
            out_dir,
            format: Format::Mp3Vbr,
            last_export: None,
            styled: false,
            focus_search: false,
            window_title: String::new(),
            view: View::Catalogue,
            cached: Vec::new(),
            pending_delete: None,
            scroll_to_selected: false,
            probe_cancel: Arc::new(AtomicBool::new(false)),
        };
        app.refresh_cached();
        app
    }

    fn refresh_cached(&mut self) {
        let list = retroplayer_core::archive::cached(&self.db).unwrap_or_default();
        let map: HashMap<i64, usize> = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.id, i))
            .collect();
        self.cached = list
            .into_iter()
            .map(|c| CachedRow {
                entry_idx: map.get(&c.entry_id).copied(),
                entry_id: c.entry_id,
                bytes: c.bytes,
                tracks: c.tracks,
            })
            .collect();
    }

    fn is_cached(&self, entry_id: i64) -> Option<&CachedRow> {
        self.cached.iter().find(|c| c.entry_id == entry_id)
    }

    fn refilter(&mut self) {
        let words: Vec<String> = self
            .query
            .to_lowercase()
            .split_whitespace()
            .map(|s| s.to_string())
            .collect();
        let mut idx: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| self.console_filter.map_or(true, |c| r.console == c))
            .filter(|(_, r)| words.iter().all(|w| r.sort_key.contains(w.as_str())))
            .map(|(i, _)| i)
            .collect();
        match self.sort {
            SortBy::Name => idx.sort_by(|a, b| self.rows[*a].sort_key.cmp(&self.rows[*b].sort_key)),
            SortBy::Console => idx.sort_by(|a, b| {
                let (ra, rb) = (&self.rows[*a], &self.rows[*b]);
                (ra.console, &ra.sort_key).cmp(&(rb.console, &rb.sort_key))
            }),
            SortBy::Date => idx.sort_by(|a, b| {
                let (ra, rb) = (&self.rows[*a], &self.rows[*b]);
                rb.date
                    .cmp(&ra.date)
                    .then_with(|| ra.sort_key.cmp(&rb.sort_key))
            }),
        }
        self.filtered = idx;
        self.last_query = self.query.clone();
        self.last_console = self.console_filter;
        self.last_sort = self.sort;
    }

    fn reload(&mut self) {
        self.entries = self.db.all_entries().unwrap_or_default();
        let (rows, consoles) = build_meta(&self.entries);
        self.rows = rows;
        self.consoles = consoles;
        self.refilter();
    }

    fn pump(&mut self) {
        while let Ok(msg) = self.msg_rx.try_recv() {
            match msg {
                Msg::Status(s) => self.status = s,
                Msg::Progress(p) => self.progress = p,
                Msg::Tracks(tracks, composer, album, entry) => {
                    self.refresh_cached();
                    let need = tracks
                        .iter()
                        .any(|t| t.length.is_none() || t.loop_end.is_none());
                    self.tracks = tracks;
                    self.tracks_entry = Some(entry);
                    self.composer = composer;
                    self.album = album;
                    self.track_ordinal = None;
                    self.loading_track = None;
                    self.busy = false;
                    self.progress = 1.0;
                    if need {
                        self.start_probe();
                    }
                }
                Msg::Timing(entry_id, ordinal, length, window) => {
                    if self.tracks_entry.as_ref().map(|e| e.id) == Some(entry_id) {
                        if let Some(t) = self.tracks.get_mut(ordinal) {
                            if length.is_some() {
                                t.length = length;
                            }
                            t.loop_start = window.map(|(s, _)| s);
                            t.loop_end = window.map(|(_, e)| e);
                        }
                    }
                }
                Msg::Playing(tracks, ordinal, decoded, composer, album, entry) => {
                    self.refresh_cached();
                    let stream_track = tracks
                        .get(ordinal)
                        .map(|t| (t.file.clone(), t.subsong))
                        .filter(|_| decoded.streamable);
                    let title = tracks
                        .get(ordinal)
                        .map(|t| t.title.clone())
                        .unwrap_or_default();
                    let track_len = tracks.get(ordinal).and_then(|t| t.length);
                    let clean = util::clean_name(&entry.name);
                    self.playing_title = Some(title);
                    self.playing_archive = Some(clean.title);
                    self.playing_entry_id = Some(entry.id);
                    self.tracks = tracks;
                    self.tracks_entry = Some(entry.clone());
                    self.composer = composer;
                    self.album = album;
                    self.track_ordinal = Some(ordinal);
                    self.loading_track = None;
                    self.busy = false;
                    self.progress = 1.0;
                    self.ab_a = None;
                    self.ab_b = None;
                    self.ab_msg = None;
                    let stored = self
                        .db
                        .loop_window(entry.id, ordinal)
                        .ok()
                        .flatten()
                        // une boucle « piste entière » n'est pas un choix A/B :
                        // si le rendu contient plusieurs tours, la période
                        // détectée dedans est plus juste
                        .filter(|w| {
                            !(decoded.window.is_some()
                                && w.start < 0.5
                                && (w.end - decoded.total).abs() <= 1.0)
                        });
                    // boucle par défaut : A/B enregistrée > boucle du format > longueur
                    // du .m3u (NSF/SPC/GBS rendent 3 min par défaut, la vraie piste
                    // dure ce que dit le .m3u) > fichier entier
                    let m3u_len = track_len.filter(|l| *l > 2.0 && *l < decoded.total - 0.5);
                    let loop_start = self.tracks.get(ordinal).and_then(|t| t.loop_start);
                    let loop_end = self.tracks.get(ordinal).and_then(|t| t.loop_end);
                    let fmt_loop = loop_end
                        .map(|end| (loop_start.unwrap_or(0.0), end))
                        .filter(|(s, e)| *e > *s + 1.0 && *e > 2.0);
                    let custom_window = stored.is_some();
                    let (w, origin) = if let Some(st) = stored {
                        (st, "boucle A/B enregistrée".to_string())
                    } else if let Some((a, b)) = decoded.window {
                        let origin = match decoded.window_passes {
                            Some(n) => format!("boucle détectée dans le rendu ({n} tours)"),
                            None => "boucle du format".to_string(),
                        };
                        (LoopWindow { start: a, end: b }, origin)
                    } else if let Some((start, end)) = fmt_loop {
                        let origin = if start > 0.5 {
                            "boucle du format"
                        } else {
                            "boucle du format (hors fondu)"
                        };
                        (LoopWindow { start, end }, origin.to_string())
                    } else if let Some(len) = m3u_len {
                        (
                            LoopWindow {
                                start: 0.0,
                                end: len,
                            },
                            "longueur du .m3u".to_string(),
                        )
                    } else {
                        (
                            LoopWindow {
                                start: 0.0,
                                end: decoded.total,
                            },
                            "fichier entier".to_string(),
                        )
                    };
                    let looping = self.looping;
                    let volume = self.volume;
                    let axis = axis_end(looping, track_len, w, decoded.total);
                    self.waveform = waveform_peaks(&decoded.pcm, decoded.channels, decoded.rate, axis, 560);
                    self.channel_names = decoded.channels_names.clone();
                    self.channel_mask = 0;
                    self.meter = if self.channel_names.is_empty() {
                        None
                    } else {
                        let (file, subsong) = stream_track.clone().unwrap_or_else(|| {
                            let t = &self.tracks[ordinal];
                            (t.file.clone(), t.subsong)
                        });
                        Some(ChannelMeter::start(
                            file,
                            subsong,
                            decoded.rate,
                            self.channel_names.len(),
                        ))
                    };
                    let status;
                    match self.player.as_mut() {
                        Some(player) => {
                            player.load(
                                decoded.pcm,
                                decoded.channels,
                                decoded.rate,
                                decoded.total,
                                w,
                                looping,
                                true,
                                stream_track,
                                !custom_window,
                            );
                            player.set_volume(volume);
                            player.set_channel_mask(0);
                            status = format!("Lecture — {origin}");
                        }
                        None => status = "Sortie audio indisponible".into(),
                    }
                    self.status = status;
                }
                Msg::Deleted(id, bytes) => {
                    if self.tracks_entry.as_ref().map(|e| e.id) == Some(id) {
                        self.tracks.clear();
                        self.tracks_entry = None;
                        self.track_ordinal = None;
                        self.composer = None;
                        self.album = None;
                        self.loading_track = None;
                    }
                    self.status = format!("{} libérés (archive #{id})", fmt_size(bytes));
                    self.refresh_cached();
                    self.pending_delete = None;
                }
                Msg::Converted(p) => {
                    self.busy = false;
                    self.progress = 1.0;
                    self.last_export = Some(p.display().to_string());
                    self.status = format!("Exporté : {}", p.display());
                }
                Msg::ReloadDb => {
                    self.reload();
                    self.busy = false;
                    self.progress = 1.0;
                    self.status = format!("Base à jour : {} archives", self.entries.len());
                }
                Msg::Error(e) => {
                    self.busy = false;
                    self.loading_track = None;
                    self.status = format!("Erreur : {e}");
                }
            }
        }
    }

    /// Mesure en tâche de fond les durées que les `.m3u` ne donnent pas
    /// (PSF, XA, sets sans playlist) : une sonde zxtune par piste, résultat
    /// écrit en base pour ne pas recommencer.
    fn start_probe(&mut self) {
        let Some(entry) = self
            .tracks_entry
            .as_ref()
            .map(|e| (e.id, e.name.clone()))
        else {
            return;
        };
        let tracks = self.tracks.clone();
        if tracks.is_empty() {
            return;
        }
        self.probe_cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.probe_cancel.clone();
        let tx = self.msg_tx.clone();
        let db_path = util::db_path();
        std::thread::spawn(move || {
            let Ok(db) = Db::open(&db_path) else {
                return;
            };
            for (i, t) in tracks.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                if t.length.is_some() && t.loop_end.is_some() {
                    continue;
                }
                match decode::probe(t) {
                    Ok(p) => {
                        let length = t.length.or(Some(p.total));
                        // (0, 0) = mesuré, aucune boucle distincte du fichier
                        let window = p.window.unwrap_or((0.0, 0.0));
                        let stored = Some(window).filter(|(_, e)| *e > 0.0);
                        let _ = db.set_track_timing(
                            entry.0,
                            i,
                            length,
                            stored.map(|(s, _)| s),
                            stored.map(|(_, e)| e),
                        );
                        let _ = tx.send(Msg::Timing(entry.0, i, length, stored));
                    }
                    // piste que zxtune ne sait pas lire : on note « mesuré »
                    // pour ne pas relancer la sonde à chaque ouverture
                    Err(_) => {
                        let _ = db.set_track_timing(entry.0, i, None, Some(0.0), Some(0.0));
                    }
                }
            }
            let _ = tx.send(Msg::Status(format!(
                "durées mesurées — {}",
                entry.1.trim_end_matches(".7z")
            )));
        });
    }

    fn open_archive(&mut self, ei: usize) {
        if self.loading_track.is_some() {
            return;
        }
        let Some(entry) = self.entries.get(ei).cloned() else {
            return;
        };
        self.probe_cancel.store(true, Ordering::Relaxed);
        self.tracks.clear();
        self.tracks_entry = None;
        self.track_ordinal = None;
        self.ab_a = None;
        self.ab_b = None;
        self.ab_msg = None;
        self.busy = true;
        self.progress = 0.0;
        self.status = "Ouverture de l'archive…".into();
        let _ = self.job_tx.send(Job::Open(entry));
    }

    fn play_track(&mut self, ordinal: usize) {
        // un chargement à la fois : le clic suivant pendant le chargement est
        // ignoré (le spinner de la piste indique déjà l'attente)
        if self.loading_track.is_some() {
            return;
        }
        // l'archive à jouer est celle de la liste de pistes affichée, pas la
        // sélection de gauche (sinon un simple clic à gauche téléchargeait
        // l'archive sélectionnée au lieu de jouer la piste cliquée)
        let Some(entry) = self.tracks_entry.clone() else {
            return;
        };
        self.loading_track = Some(ordinal);
        self.busy = true;
        self.progress = 0.0;
        self.status = "Préparation…".into();
        let _ = self.job_tx.send(Job::Play { entry, ordinal });
    }

    // ------------------------------------------------------------ UI

    fn style(&mut self, ctx: &egui::Context) {
        if self.styled {
            return;
        }
        self.styled = true;
        theme::install(ctx);
    }

    fn keyboard(&mut self, ctx: &egui::Context) {
        if ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        let (space, left, right, l, r) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::Space),
                i.key_pressed(egui::Key::ArrowLeft),
                i.key_pressed(egui::Key::ArrowRight),
                i.key_pressed(egui::Key::L),
                i.key_pressed(egui::Key::R),
            )
        });
        let Some(player) = self.player.as_mut() else {
            return;
        };
        if space {
            player.toggle_pause();
        }
        if left {
            let t = (player.position() - 5.0).max(0.0);
            player.seek(t);
        }
        if right {
            let t = (player.position() + 5.0).min(player.total());
            player.seek(t);
        }
        if l {
            let on = !player.looping();
            player.set_looping(on);
            self.looping = on;
            self.status = if on {
                "Lecture — boucle active".into()
            } else {
                "Lecture — boucle coupée".into()
            };
        }
        if r {
            player.seek(0.0);
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("◆").color(theme::ACCENT).size(17.0));
            ui.label(RichText::new("RetroPlayer").strong().size(17.0));
            ui.add_space(8.0);
            if tab_button(ui, "Catalogue", self.view == View::Catalogue).clicked() {
                self.view = View::Catalogue;
            }
            if tab_button(
                ui,
                &format!("Téléchargés  {}", self.cached.len()),
                self.view == View::Cached,
            )
            .on_hover_text("archives déjà extraites, conservées dans ~/.cache/retroplayer")
            .clicked()
            {
                self.view = View::Cached;
                self.refresh_cached();
            }
            ui.separator();
            match self.view {
                View::Catalogue => {
                    let reserved = 300.0;
                    let w = (ui.available_width() - reserved).clamp(150.0, 460.0);
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.query)
                            .hint_text("Rechercher un jeu, une console, une année…")
                            .desired_width(w)
                            .margin(Margin::symmetric(9, 5)),
                    );
                    if self.focus_search {
                        resp.request_focus();
                        self.focus_search = false;
                    }
                    if !self.query.is_empty()
                        && ui.small_button("✕").on_hover_text("effacer").clicked()
                    {
                        self.query.clear();
                    }
                    ui.label(
                        RichText::new(format!("{} / {}", self.filtered.len(), self.entries.len()))
                            .weak()
                            .small(),
                    );
                }
                View::Cached => {
                    ui.label(
                        RichText::new("archives extraites, gardées d'un lancement à l'autre")
                            .weak()
                            .small(),
                    );
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let btn = ui.add_enabled(
                    !self.busy,
                    Button::new(RichText::new("Mettre à jour").size(12.5))
                        .corner_radius(9)
                        .min_size(Vec2::new(0.0, 30.0)),
                );
                if btn.clicked() {
                    self.busy = true;
                    self.progress = 0.0;
                    let _ = self.job_tx.send(Job::Update);
                }
                btn.on_hover_text("réinterroge les 24 sites joshw.info (1–2 min)");
            });
        });

        ui.horizontal(|ui| {
            match self.view {
                View::Catalogue => {
                    egui::ComboBox::from_id_salt("console")
                        .selected_text(match self.console_filter {
                            Some(c) => format!("console : {c}"),
                            None => "toutes les consoles".to_string(),
                        })
                        .width(210.0)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(
                                    self.console_filter.is_none(),
                                    "toutes les consoles",
                                )
                                .clicked()
                            {
                                self.console_filter = None;
                            }
                            ui.separator();
                            for c in &self.consoles {
                                if ui
                                    .selectable_label(self.console_filter == Some(*c), *c)
                                    .clicked()
                                {
                                    self.console_filter = Some(*c);
                                }
                            }
                        });
                    egui::ComboBox::from_id_salt("tri")
                        .selected_text(self.sort.label())
                        .width(170.0)
                        .show_ui(ui, |ui| {
                            for (s, label) in [
                                (SortBy::Name, "nom (A→Z)"),
                                (SortBy::Console, "console puis nom"),
                                (SortBy::Date, "date (récent d'abord)"),
                            ] {
                                if ui.selectable_label(self.sort == s, label).clicked() {
                                    self.sort = s;
                                }
                            }
                        });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{} consoles", self.consoles.len()))
                                .weak()
                                .small(),
                        );
                    });
                }
                View::Cached => {
                    let total: u64 = self.cached.iter().map(|c| c.bytes).sum();
                    let tracks: usize = self.cached.iter().map(|c| c.tracks).sum();
                    ui.label(
                        RichText::new(format!(
                            "{} archives · {} · {tracks} pistes",
                            self.cached.len(),
                            fmt_size(total)
                        ))
                        .small()
                        .weak(),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("rafraîchir").clicked() {
                            self.refresh_cached();
                        }
                    });
                }
            }
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let color = if self.status.starts_with("Erreur") {
                theme::DANGER
            } else if self.busy {
                theme::ACCENT
            } else {
                theme::GREEN
            };
            let (r, _) = ui.allocate_exact_size(Vec2::new(10.0, 10.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 3.0, color);
            if self.busy {
                let t = ui.ctx().input(|i| i.time);
                let (sr, _) = ui.allocate_exact_size(Vec2::new(14.0, 14.0), Sense::hover());
                paint_spinner(ui.painter(), sr.center(), 5.0, t, theme::ACCENT);
            }
            ui.label(RichText::new(&self.status).size(11.5));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.busy {
                    ui.label(
                        RichText::new(format!("{:.0} %", self.progress * 100.0))
                            .small()
                            .monospace()
                            .color(theme::ACCENT),
                    );
                    ui.add(
                        egui::ProgressBar::new(self.progress)
                            .desired_width(140.0)
                            .desired_height(6.0)
                            .fill(theme::ACCENT)
                            .animate(true),
                    );
                }
                if let Some(m) = &self.ab_msg {
                    ui.label(RichText::new(m).small().color(theme::LOOP));
                    ui.separator();
                }
            });
        });
    }

    fn entries_panel(&mut self, ui: &mut egui::Ui) {
        let weak = ui.visuals().weak_text_color();
        let strong = ui.visuals().text_color();
        let accent = ui.visuals().selection.bg_fill;
        let on_sel = ui.visuals().selection.stroke.color;
        let row_h = 36.0;
        let n = self.filtered.len();
        ui.horizontal(|ui| {
            theme::section_header(ui, "CATALOGUE");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{n} archives"))
                        .small()
                        .color(weak),
                );
            });
        });
        ui.add_space(2.0);
        let mut sa = egui::ScrollArea::vertical()
            .id_salt("entries")
            .auto_shrink([false, false]);
        if self.scroll_to_selected {
            if let Some(ei) = self.selected {
                if let Some(pos) = self.filtered.iter().position(|i| *i == ei) {
                    let view = ui.available_height().max(60.0);
                    sa = sa.vertical_scroll_offset((pos as f32 * row_h - view * 0.35).max(0.0));
                    self.scroll_to_selected = false;
                }
            }
        }
        let mut click: Option<usize> = None;
        let mut dbl: Option<usize> = None;
        sa.show_rows(ui, row_h, n, |ui, range| {
            for idx in range {
                let ei = self.filtered[idx];
                let entry = &self.entries[ei];
                let row = &self.rows[ei];
                let selected = self.selected == Some(ei);
                let cached = self.is_cached(entry.id).is_some();

                let (rect, resp) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), row_h - 2.0),
                    Sense::click(),
                );
                let hovered = resp.hovered();
                let painter = ui.painter_at(rect);
                let bg = if selected {
                    accent
                } else if hovered {
                    theme::CARD_HI
                } else {
                    Color32::TRANSPARENT
                };
                if bg != Color32::TRANSPARENT {
                    painter.rect_filled(rect, CornerRadius::same(7), bg);
                }
                if selected {
                    painter.rect_filled(
                        Rect::from_min_size(rect.left_top(), Vec2::new(3.0, rect.height())),
                        CornerRadius::same(2),
                        on_sel,
                    );
                }
                let cc = theme::console_color(row.console);
                let chip = Rect::from_min_size(
                    Pos2::new(rect.left() + 10.0, rect.center().y - 9.0),
                    Vec2::new(58.0, 18.0),
                );
                painter.rect_filled(
                    chip,
                    CornerRadius::same(5),
                    Color32::from_rgba_unmultiplied(cc.r(), cc.g(), cc.b(), 34),
                );
                painter.text(
                    chip.center(),
                    Align2::CENTER_CENTER,
                    row.console,
                    FontId::new(9.5, FontFamily::Monospace),
                    cc,
                );
                let mut x = chip.right() + 10.0;
                if cached {
                    painter.circle_filled(
                        Pos2::new(x + 3.0, rect.center().y),
                        3.0,
                        theme::GREEN,
                    );
                    x += 13.0;
                }
                let avail_w = rect.right() - x - 8.0;
                let max_chars = ((avail_w / 6.8).floor() as usize).max(8);
                let title = truncate_chars(&row.title, max_chars);
                let color = if selected || hovered {
                    strong
                } else {
                    Color32::from_rgb(0xd2, 0xda, 0xe8)
                };
                painter.text(
                    Pos2::new(x, rect.center().y),
                    Align2::LEFT_CENTER,
                    title,
                    FontId::new(13.0, FontFamily::Proportional),
                    color,
                );
                if hovered {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    click = Some(ei);
                }
                if resp.double_clicked() {
                    dbl = Some(ei);
                }
                resp.on_hover_text(format!(
                    "{}\n{}{}{}\n{}{}",
                    row.title,
                    row.console,
                    row.date
                        .as_ref()
                        .map(|d| format!(" · {d}"))
                        .unwrap_or_default(),
                    if row.tags.is_empty() {
                        String::new()
                    } else {
                        format!("  ({})\n", row.tags)
                    },
                    entry.url(),
                    if cached { "\ntéléchargé" } else { "" }
                ));
            }
        });
        if let Some(ei) = dbl {
            self.selected = Some(ei);
            self.open_archive(ei);
        } else if let Some(ei) = click {
            self.selected = Some(ei);
        }
    }

    fn cached_panel(&mut self, ui: &mut egui::Ui) {
        if self.cached.is_empty() {
            ui.add_space(20.0);
            ui.label(
                RichText::new(
                    "Aucune archive téléchargée.\n\n\
                     Double-clique une archive dans Catalogue :\n\
                     elle est extraite puis conservée ici, sans retéléchargement.",
                )
                .weak(),
            );
            return;
        }

        let mut rows: Vec<(i64, Option<usize>, String, String, u64, usize)> = self
            .cached
            .iter()
            .map(|c| match c.entry_idx {
                Some(i) => (
                    c.entry_id,
                    Some(i),
                    self.rows[i].console.to_string(),
                    if self.rows[i].tags.is_empty() {
                        self.rows[i].title.clone()
                    } else {
                        format!("{} [{}]", self.rows[i].title, self.rows[i].tags)
                    },
                    c.bytes,
                    c.tracks,
                ),
                None => (
                    c.entry_id,
                    None,
                    "?".to_string(),
                    format!("archive #{}, absente du catalogue", c.entry_id),
                    c.bytes,
                    c.tracks,
                ),
            })
            .collect();
        rows.sort_by(|a, b| (&a.2, &a.3).cmp(&(&b.2, &b.3)));

        let mut open = None;
        let mut delete = None;
        let mut pending = self.pending_delete;
        let count = rows.len();
        egui::ScrollArea::vertical()
            .id_salt("cached")
            .auto_shrink([false, false])
            .show_rows(ui, 44.0, count, |ui, range| {
                for i in range {
                    let (id, idx, console, title, bytes, tracks) = &rows[i];
                    let budget = ((ui.available_width() - 120.0) / 7.1).max(14.0) as usize;
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            if ui
                                .selectable_label(
                                    false,
                                    RichText::new(truncate_chars(title, budget)).size(13.0),
                                )
                                .on_hover_text(title)
                                .clicked()
                            {
                                open = *idx;
                            }
                            ui.label(
                                RichText::new(format!(
                                    "{console} · {} · {tracks} pistes",
                                    fmt_size(*bytes)
                                ))
                                .small()
                                .weak(),
                            );
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let confirming = pending == Some(*id);
                            let label = if confirming { "confirmer" } else { "supprimer" };
                            let text_col = if confirming {
                                theme::DANGER
                            } else {
                                theme::TEXT
                            };
                            if ui
                                .add(
                                    Button::new(RichText::new(label).size(11.5).color(text_col))
                                        .corner_radius(8)
                                        .stroke(Stroke::new(
                                            1.0,
                                            if confirming {
                                                theme::DANGER
                                            } else {
                                                theme::BORDER
                                            },
                                        )),
                                )
                                .on_hover_text(
                                    "supprime l'archive extraite et ses WAV décodés\n\
                                     (elle sera retéléchargée à la prochaine ouverture)",
                                )
                                .clicked()
                            {
                                if confirming {
                                    delete = Some(*id);
                                } else {
                                    pending = Some(*id);
                                }
                            }
                        });
                    });
                }
            });
        self.pending_delete = pending;
        if let Some(i) = open {
            // ouvrir une archive depuis « Téléchargés » ne bascule pas sur le
            // catalogue : on reste dans la vue courante, la liste des pistes
            // s'affiche au centre (vécu 30/12 : « ça me ramène dans le catalogue »)
            self.selected = Some(i);
            if self.view == View::Catalogue {
                self.scroll_to_selected = true;
            }
            self.open_archive(i);
        }
        if let Some(id) = delete {
            self.status = "Suppression du cache…".into();
            let _ = self.job_tx.send(Job::Delete(id));
        }
    }

    fn tracks_panel(&mut self, ui: &mut egui::Ui) {
        if let Some(e) = self.tracks_entry.clone() {
            let clean = util::clean_name(&e.name);
            let console = joshw::short_name(&e.site);
            ui.horizontal(|ui| {
                ui.label(RichText::new(&clean.title).strong().size(19.0));
                ui.add_space(2.0);
                let cc = theme::console_color(console);
                Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(cc.r(), cc.g(), cc.b(), 34))
                    .corner_radius(5)
                    .inner_margin(Margin::symmetric(7, 2))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(console)
                                .size(10.0)
                                .monospace()
                                .color(cc),
                        );
                    });
            });
            let mut sub: Vec<String> = Vec::new();
            if let Some(c) = &self.composer {
                sub.push(c.clone());
            }
            if let Some(a) = &self.album {
                sub.push(a.clone());
            }
            if !clean.tags.is_empty() {
                sub.push(clean.tags.join(", "));
            }
            sub.push(format!("{} pistes", self.tracks.len()));
            ui.label(RichText::new(sub.join("  ·  ")).small().weak());
        } else {
            ui.label(RichText::new("Pistes").strong().size(19.0));
            ui.label(
                RichText::new("Sélectionne une archive à gauche puis double-clique-la")
                    .small()
                    .weak(),
            );
        }
        ui.add_space(8.0);

        if self.tracks.is_empty() {
            ui.add_space(36.0);
            ui.vertical_centered(|ui| {
                Frame::new()
                    .fill(theme::CARD)
                    .stroke(Stroke::new(1.0, theme::BORDER))
                    .corner_radius(12)
                    .inner_margin(Margin::same(18))
                    .show(ui, |ui| {
                        ui.set_max_width(430.0);
                        ui.label(RichText::new("Aucune piste chargée").strong().size(15.0));
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "Double-clique une archive à gauche : téléchargement, extraction, \
                                 puis liste des pistes.\n\nUn clic sur une piste lance la lecture \
                                 (zxtune rend le PCM, rodio joue).",
                            )
                            .weak()
                            .size(12.5),
                        );
                    });
            });
            return;
        }

        let count = self.tracks.len();
        let mut to_play = None;
        let paused = self
            .player
            .as_ref()
            .map(|p| p.is_paused())
            .unwrap_or(true);
        let time = ui.ctx().input(|i| i.time);
        egui::ScrollArea::vertical()
            .id_salt("tracks")
            .auto_shrink([false, false])
            .show_rows(ui, 36.0, count, |ui, range| {
                for i in range {
                    let t = &self.tracks[i];
                    let playing = self.track_ordinal == Some(i);
                    let loading = self.loading_track == Some(i);
                    let (rect, resp) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), 34.0),
                        Sense::click(),
                    );
                    let hovered = resp.hovered();
                    let painter = ui.painter_at(rect);
                    if loading {
                        painter.rect_filled(rect, CornerRadius::same(7), theme::LOOP_SOFT);
                        painter.rect_filled(
                            Rect::from_min_size(rect.left_top(), Vec2::new(3.0, rect.height())),
                            CornerRadius::same(2),
                            theme::LOOP,
                        );
                    } else if playing {
                        painter.rect_filled(rect, CornerRadius::same(7), theme::ACCENT_SOFT);
                        painter.rect_filled(
                            Rect::from_min_size(rect.left_top(), Vec2::new(3.0, rect.height())),
                            CornerRadius::same(2),
                            theme::ACCENT,
                        );
                    } else if hovered {
                        painter.rect_filled(rect, CornerRadius::same(7), theme::CARD_HI);
                    }
                    if loading {
                        paint_spinner(
                            &painter,
                            Pos2::new(rect.left() + 22.0, rect.center().y),
                            6.0,
                            time,
                            theme::LOOP,
                        );
                    } else if playing {
                        paint_eq(
                            &painter,
                            Rect::from_center_size(
                                Pos2::new(rect.left() + 22.0, rect.center().y),
                                Vec2::new(12.0, 12.0),
                            ),
                            time,
                            paused,
                            theme::ACCENT,
                        );
                    } else {
                        painter.text(
                            Pos2::new(rect.left() + 22.0, rect.center().y),
                            Align2::CENTER_CENTER,
                            format!("{}", i + 1),
                            FontId::new(10.0, FontFamily::Monospace),
                            theme::MUTED,
                        );
                    }
                    let dur = t
                        .length
                        .map(util::fmt_time)
                        .unwrap_or_else(|| "—".into());
                    painter.text(
                        Pos2::new(rect.left() + 52.0, rect.center().y),
                        Align2::RIGHT_CENTER,
                        dur,
                        FontId::new(11.0, FontFamily::Monospace),
                        if playing { theme::ACCENT } else { theme::MUTED },
                    );
                    let x = rect.left() + 64.0;
                    let max_chars = (((rect.right() - x - 8.0) / 6.6).floor() as usize).max(8);
                    let title = truncate_chars(&t.title, max_chars);
                    let color = if loading {
                        theme::LOOP
                    } else if playing {
                        theme::ACCENT
                    } else {
                        theme::TEXT
                    };
                    painter.text(
                        Pos2::new(x, rect.center().y),
                        Align2::LEFT_CENTER,
                        title,
                        FontId::new(13.0, FontFamily::Proportional),
                        color,
                    );
                    if hovered {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if resp.clicked() && !loading {
                        to_play = Some(i);
                    }
                    resp.on_hover_text(if loading {
                        format!("{} — chargement en cours…", t.title)
                    } else {
                        format!("{} — cliquer pour lire", t.title)
                    });
                }
            });
        if let Some(i) = to_play {
            self.play_track(i);
        }
    }

    fn details_panel(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .id_salt("details")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                theme::section_header(ui, "DÉTAILS");
                ui.add_space(4.0);

                if let Some(ei) = self.selected {
                    let title = self.rows[ei].title.clone();
                    let console = self.rows[ei].console;
                    let date = self.rows[ei].date.clone();
                    let tags = self.rows[ei].tags.clone();
                    let name = self.entries[ei].display_name();
                    let url = self.entries[ei].url();
                    let loc = format!(
                        "{}/{}",
                        self.entries[ei].site.trim_start_matches("https://"),
                        self.entries[ei].folder
                    );
                    let entry_id = self.entries[ei].id;
                    let cached = self.is_cached(entry_id).map(|c| (c.bytes, c.tracks));
                    let cc = theme::console_color(console);

                    Frame::new()
                        .fill(theme::CARD)
                        .stroke(Stroke::new(1.0, theme::BORDER))
                        .corner_radius(10)
                        .inner_margin(Margin::same(11))
                        .show(ui, |ui| {
                            ui.label(RichText::new(&title).strong().size(15.0));
                            ui.add_space(2.0);
                            ui.horizontal_wrapped(|ui| {
                                Frame::new()
                                    .fill(Color32::from_rgba_unmultiplied(cc.r(), cc.g(), cc.b(), 34))
                                    .corner_radius(5)
                                    .inner_margin(Margin::symmetric(6, 2))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(console)
                                                .size(9.5)
                                                .monospace()
                                                .color(cc),
                                        );
                                    });
                                if let Some(d) = &date {
                                    ui.label(RichText::new(d).small().weak());
                                }
                                if !tags.is_empty() {
                                    ui.label(RichText::new(format!("({tags})")).small().weak());
                                }
                            });
                            ui.add_space(4.0);
                            let char_w = 6.5;
                            let chars =
                                ((ui.available_width() - 4.0) / char_w).max(16.0) as usize;
                            ui.label(RichText::new(truncate_chars(&name, chars)).weak().small())
                                .on_hover_text(&name);
                            ui.label(RichText::new(truncate_chars(&loc, chars)).weak().small())
                                .on_hover_text(&url);
                            ui.add_space(6.0);
                            match cached {
                                Some((bytes, tracks)) => {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "téléchargé · {} · {tracks} pistes",
                                                fmt_size(bytes)
                                            ))
                                            .small()
                                            .color(theme::GREEN),
                                        );
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                let confirming =
                                                    self.pending_delete == Some(entry_id);
                                                let label = if confirming {
                                                    "confirmer"
                                                } else {
                                                    "supprimer"
                                                };
                                                let col = if confirming {
                                                    theme::DANGER
                                                } else {
                                                    theme::MUTED
                                                };
                                                if ui
                                                    .add(
                                                        Button::new(
                                                            RichText::new(label)
                                                                .size(11.0)
                                                                .color(col),
                                                        )
                                                        .corner_radius(7)
                                                        .stroke(Stroke::new(
                                                            1.0,
                                                            if confirming {
                                                                theme::DANGER
                                                            } else {
                                                                theme::BORDER
                                                            },
                                                        )),
                                                    )
                                                    .on_hover_text(
                                                        "supprimer du cache (~/.cache/retroplayer)",
                                                    )
                                                    .clicked()
                                                {
                                                    if confirming {
                                                        self.status =
                                                            "Suppression du cache…".into();
                                                        let _ = self
                                                            .job_tx
                                                            .send(Job::Delete(entry_id));
                                                    } else {
                                                        self.pending_delete = Some(entry_id);
                                                    }
                                                }
                                            },
                                        );
                                    });
                                }
                                None => {
                                    ui.label(
                                        RichText::new("pas encore téléchargé")
                                            .small()
                                            .weak(),
                                    );
                                }
                            }
                        });
                } else {
                    ui.label(
                        RichText::new("Sélectionne une archive dans la liste de gauche.")
                            .weak()
                            .small(),
                    );
                }

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);
                theme::section_header(ui, "EXPORT");
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    for fmt in [Format::Mp3Vbr, Format::Flac] {
                        if pill_button(ui, fmt.label(), self.format == fmt, theme::ACCENT, true)
                            .on_hover_text(fmt.hint())
                            .clicked()
                        {
                            self.format = fmt;
                        }
                    }
                });
                ui.add_space(3.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.out_dir)
                        .hint_text("dossier de sortie")
                        .desired_width(f32::INFINITY)
                        .margin(Margin::symmetric(8, 5)),
                );
                ui.add_space(3.0);

                let can = !self.busy
                    && self.track_ordinal.is_some()
                    && self.tracks_entry.is_some()
                    && self.loading_track.is_none();
                let bw = ui.available_width();
                let entry_for_job = if can {
                    self.tracks_entry.clone()
                } else {
                    None
                };
                let track_ordinal = self.track_ordinal;
                let mut start_export: Option<(Option<LoopWindow>, &'static str)> = None;
                let format = self.format;
                let channel_mask = self.channel_mask;

                let primary_text = RichText::new("Exporter la piste")
                    .strong()
                    .size(12.5)
                    .color(if can { theme::BG } else { theme::MUTED });
                if ui
                    .add_enabled(
                        can,
                        Button::new(primary_text)
                            .fill(if can { theme::ACCENT } else { theme::CARD })
                            .stroke(Stroke::NONE)
                            .corner_radius(9)
                            .min_size(Vec2::new(bw, 32.0)),
                    )
                    .on_hover_text(
                        "ffmpeg encode, les tags (titre/compositeur/album) sont écrits ensuite",
                    )
                    .clicked()
                {
                    start_export = Some((None, "Export en cours…"));
                }
                ui.add_space(2.0);

                let active_loop = self.player.as_ref().map(|p| p.window());
                let can_loop = can
                    && active_loop
                        .map(|w| w.end > w.start + 0.05)
                        .unwrap_or(false);
                let loop_text = RichText::new("Exporter la boucle")
                    .strong()
                    .size(12.5)
                    .color(if can_loop { theme::LOOP } else { theme::MUTED });
                if ui
                    .add_enabled(
                        can_loop,
                        Button::new(loop_text)
                            .fill(if can_loop {
                                Color32::from_rgba_unmultiplied(0xff, 0xb8, 0x6b, 24)
                            } else {
                                theme::CARD
                            })
                            .stroke(Stroke::new(
                                1.0,
                                if can_loop { theme::LOOP } else { theme::BORDER },
                            ))
                            .corner_radius(9)
                            .min_size(Vec2::new(bw, 32.0)),
                    )
                    .on_hover_text(
                        "exporte la boucle active (fenêtre détectée, format ou A/B) : le fichier se répète proprement",
                    )
                    .clicked()
                {
                    if let Some(w) = active_loop {
                        start_export = Some((Some(w), "Export de la boucle…"));
                    }
                }
                if let Some((loop_window, status)) = start_export {
                    if let (Some(entry), Some(ord)) = (entry_for_job, track_ordinal) {
                        if let Some(track) = self.tracks.get(ord).cloned() {
                            let tags = Tags {
                                title: Some(track.title.clone()),
                                artist: self.composer.clone(),
                                album: self.album.clone(),
                            };
                            self.busy = true;
                            self.progress = 0.0;
                            self.status = status.into();
                            let _ = self.job_tx.send(Job::Convert {
                                entry,
                                ordinal: ord,
                                out: PathBuf::from(&self.out_dir),
                                format,
                                tags,
                                loop_window,
                                channel_mask,
                            });
                        }
                    }
                }
                if channel_mask != 0 && self.track_ordinal.is_some() {
                    let n = channel_mask.count_ones();
                    ui.add_space(3.0);
                    ui.label(
                        RichText::new(format!(
                            "{n} canal{} coupé{} — exclu{} de l'export",
                            if n > 1 { "aux" } else { "" },
                            if n > 1 { "s" } else { "" },
                            if n > 1 { "s" } else { "" }
                        ))
                        .small()
                        .color(theme::LOOP),
                    );
                }
                if let Some(p) = &self.last_export {
                    ui.add_space(4.0);
                    ui.label(RichText::new(format!("Dernier export : {p}")).small().weak())
                        .on_hover_text(p);
                }

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(6.0);
                theme::section_header(ui, "RACCOURCIS");
                ui.add_space(3.0);
                for (key, desc) in [
                    ("Espace", "lecture / pause"),
                    ("←  →", "±5 secondes"),
                    ("L", "boucle on/off"),
                    ("R", "retour au début"),
                    ("Ctrl F", "rechercher"),
                ] {
                    ui.horizontal(|ui| {
                        Frame::new()
                            .fill(theme::BG)
                            .stroke(Stroke::new(1.0, theme::BORDER))
                            .corner_radius(4)
                            .inner_margin(Margin::symmetric(5, 1))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(key).size(10.0).monospace().color(theme::TEXT),
                                );
                            });
                        ui.label(RichText::new(desc).size(11.0).weak());
                    });
                }
            });
    }

    fn player_bar(&mut self, ui: &mut egui::Ui) {
        let Some(player) = self.player.as_ref() else {
            ui.add_space(10.0);
            ui.label(RichText::new("Périphérique audio indisponible").weak());
            return;
        };
        let total = player.total();
        let pos = player.position();
        let window = player.window();
        let looping = player.looping();
        let paused = player.is_paused();
        let volume = player.volume();
        let turns = player.loop_turns();
        let track_len = self
            .track_ordinal
            .and_then(|i| self.tracks.get(i))
            .and_then(|t| t.length);
        let loading_title = self
            .loading_track
            .and_then(|i| self.tracks.get(i))
            .map(|t| t.title.clone());
        let title = self
            .playing_title
            .clone()
            .or_else(|| {
                self.track_ordinal
                    .and_then(|i| self.tracks.get(i))
                    .map(|t| t.title.clone())
            })
            .unwrap_or_else(|| "—".to_string());
        let archive = self.playing_archive.clone().unwrap_or_default();
        let axis = axis_end(looping && total > 0.0, track_len, window, total);
        let whole = track_len
            .filter(|l| *l > 1.0)
            .map(|l| l.min(total))
            .unwrap_or(total);

        // --- ligne 1 : titre + info boucle
        ui.horizontal(|ui| {
            if let Some(lt) = &loading_title {
                let time = ui.ctx().input(|i| i.time);
                let (r, _) = ui.allocate_exact_size(Vec2::new(14.0, 14.0), Sense::hover());
                paint_spinner(ui.painter(), r.center(), 5.5, time, theme::LOOP);
                ui.label(
                    RichText::new(format!("Chargement · {lt}"))
                        .strong()
                        .size(15.0)
                        .color(theme::LOOP),
                );
                ui.label(RichText::new("décodage en cours…").weak().small());
            } else if total > 0.0 {
                if !paused {
                    let time = ui.ctx().input(|i| i.time);
                    let (r, _) = ui.allocate_exact_size(Vec2::new(14.0, 14.0), Sense::hover());
                    paint_eq(ui.painter(), r, time, false, theme::ACCENT);
                }
                ui.label(RichText::new(title).strong().size(16.0));
                if !archive.is_empty() {
                    ui.label(RichText::new(format!("· {archive}")).weak().small());
                }
            } else {
                ui.label(RichText::new("Rien en lecture").weak().size(15.0));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if total > 0.0 {
                    if looping {
                        let full = window.start < 0.5 && (window.end - whole).abs() <= 1.0;
                        let mut text = if full {
                            "boucle : piste entière".to_string()
                        } else {
                            format!(
                                "boucle {} → {}  ·  {}",
                                util::fmt_time_cs(window.start),
                                util::fmt_time_cs(window.end),
                                util::fmt_time(window.len())
                            )
                        };
                        if let Some(l) = track_len.filter(|l| *l > window.end + 1.0) {
                            text.push_str(&format!("  ·  piste {}", util::fmt_time(l)));
                        }
                        if turns > 0 {
                            text.push_str(&format!("  ·  tour {}", turns + 1));
                        }
                        ui.label(RichText::new(format!("● {text}")).small().color(theme::LOOP));
                    } else {
                        ui.label(RichText::new("○ boucle coupée").small().color(theme::MUTED));
                    }
                }
            });
        });

        // --- ligne 2 : waveform / chargement
        let mut seek = None;
        if total > 0.0 {
            let out = timeline(
                ui,
                TimelineView {
                    pos,
                    total: axis.max(0.001),
                    window,
                    looping,
                    waveform: &self.waveform,
                    ab_a: self.ab_a,
                    ab_b: self.ab_b,
                },
            );
            seek = out.seek;
        } else if loading_title.is_some() {
            let w = ui.available_width();
            let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 40.0), Sense::hover());
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, CornerRadius::same(10), Color32::from_rgb(0x0a, 0x0f, 0x17));
            painter.rect_stroke(
                rect,
                CornerRadius::same(10),
                Stroke::new(1.0, theme::BORDER),
                egui::StrokeKind::Inside,
            );
            let t = ui.ctx().input(|i| i.time) as f32;
            let phase = (t * 0.45).fract();
            let seg_w = (rect.width() * 0.24).max(60.0);
            let x0 = rect.left() - seg_w + phase * (rect.width() + seg_w);
            let x1 = x0 + seg_w;
            let inner = rect.shrink2(Vec2::new(4.0, 6.0));
            let min_x = x0.max(inner.left());
            let max_x = x1.min(inner.right());
            if max_x > min_x {
                painter.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(min_x, inner.top()),
                        Pos2::new(max_x, inner.bottom()),
                    ),
                    CornerRadius::same(6),
                    Color32::from_rgba_unmultiplied(0xff, 0xb8, 0x6b, 130),
                );
            }
        } else {
            ui.add_space(40.0);
        }

        // --- ligne 3 : transport
        let mut toggle_pause = false;
        let mut toggle_loop = false;
        let mut jump = None;
        let mut set_a = false;
        let mut set_b = false;
        let mut apply_ab = false;
        let mut vol = None;
        let ab_a = self.ab_a;
        let ab_b = self.ab_b;
        let has_ab = ab_a.is_some() || ab_b.is_some();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if transport_play(ui, paused, total > 0.0).clicked() {
                toggle_pause = true;
            }
            if ui
                .add_enabled(
                    total > 0.0,
                    Button::new(RichText::new("Début").size(12.0)).corner_radius(9),
                )
                .on_hover_text("R — revenir au début")
                .clicked()
            {
                jump = Some(0.0);
            }
            if ui
                .add_enabled(
                    total > 0.0,
                    Button::new(RichText::new("−5 s").size(12.0)).corner_radius(9),
                )
                .clicked()
            {
                jump = Some((pos - 5.0).max(0.0));
            }
            if ui
                .add_enabled(
                    total > 0.0,
                    Button::new(RichText::new("+5 s").size(12.0)).corner_radius(9),
                )
                .clicked()
            {
                jump = Some((pos + 5.0).min(axis));
            }
            if pill_button(ui, "Boucle", looping, theme::LOOP, total > 0.0)
                .on_hover_text("L — activer / couper la boucle")
                .clicked()
            {
                toggle_loop = true;
            }
            ui.separator();
            if ui
                .add_enabled(
                    total > 0.0,
                    Button::new(RichText::new("A").size(12.0).strong())
                        .corner_radius(9)
                        .min_size(Vec2::new(28.0, 26.0)),
                )
                .on_hover_text("poser le point A ici (début de boucle)")
                .clicked()
            {
                set_a = true;
            }
            if ui
                .add_enabled(
                    total > 0.0,
                    Button::new(RichText::new("B").size(12.0).strong())
                        .corner_radius(9)
                        .min_size(Vec2::new(28.0, 26.0)),
                )
                .on_hover_text("poser le point B ici (fin de boucle)")
                .clicked()
            {
                set_b = true;
            }
            if pill_button(ui, "Appliquer", has_ab, theme::ACCENT, total > 0.0 && has_ab)
                .on_hover_text("boucle la fenêtre A→B et la mémorise pour la piste")
                .clicked()
            {
                apply_ab = true;
            }
            if ui.available_width() > 300.0 {
                ui.label(
                    RichText::new(format!(
                        "A {}   B {}",
                        util::fmt_time_cs(ab_a.unwrap_or(window.start)),
                        util::fmt_time_cs(ab_b.unwrap_or(window.end))
                    ))
                    .small()
                    .monospace()
                    .color(theme::MUTED),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!(
                        "{} / {}",
                        util::fmt_time(pos),
                        util::fmt_time(axis.max(pos))
                    ))
                    .monospace()
                    .size(12.0)
                    .color(if total > 0.0 { theme::TEXT } else { theme::MUTED }),
                );
                ui.add_space(8.0);
                let mut v = volume;
                if ui
                    .add_sized(
                        [96.0, 18.0],
                        egui::Slider::new(&mut v, 0.0..=1.2).show_value(false),
                    )
                    .changed()
                {
                    vol = Some(v);
                }
                ui.label(RichText::new("VOL").size(9.5).color(theme::MUTED));
            });
        });

        // --- ligne 4 : canaux (muting + visualiseur)
        if !self.channel_names.is_empty() && (total > 0.0 || loading_title.is_some()) {
            let levels = self
                .meter
                .as_ref()
                .map(|m| m.levels())
                .unwrap_or_default();
            let names = self.channel_names.clone();
            let mut toggled: Option<usize> = None;
            let mut unmute_all = false;
            let any_muted = self.channel_mask != 0;
            ui.horizontal(|ui| {
                ui.label(RichText::new("CANAUX").size(9.5).color(theme::MUTED));
                if ui
                    .add_enabled(
                        any_muted,
                        Button::new(RichText::new("Démuter tout").size(11.0))
                            .corner_radius(8)
                            .min_size(Vec2::new(0.0, 22.0)),
                    )
                    .on_hover_text("réactive tous les canaux coupés")
                    .clicked()
                {
                    unmute_all = true;
                }
                ui.add_space(2.0);
                let avail = ui.available_width();
                egui::ScrollArea::horizontal()
                    .id_salt("channel_strips")
                    .max_width(avail)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            for (i, name) in names.iter().enumerate() {
                                let audible = self.channel_mask & (1u64 << i) == 0;
                                let level = levels.get(i).copied().unwrap_or(0.0);
                                let label = if names.len() <= 8 {
                                    name.clone()
                                } else {
                                    format!("{}", i + 1)
                                };
                                let resp = channel_strip(
                                    ui,
                                    ui.make_persistent_id(("ch", i)),
                                    &label,
                                    name,
                                    level,
                                    audible,
                                );
                                if resp.clicked() {
                                    toggled = Some(i);
                                }
                            }
                        });
                    });
            });
            if unmute_all {
                self.channel_mask = 0;
                let _ = self.player.as_mut().map(|p| p.set_channel_mask(0));
                self.status = "tous les canaux réactivés".into();
            }
            if let Some(i) = toggled {
                let bit = 1u64 << i;
                self.channel_mask ^= bit;
                let muted = self.channel_mask & bit != 0;
                let applied = self
                    .player
                    .as_mut()
                    .map(|p| p.set_channel_mask(self.channel_mask))
                    .unwrap_or(false);
                let name = self
                    .channel_names
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| format!("canal {}", i + 1));
                self.status = match (muted, applied) {
                    (true, true) => format!("canal {name} coupé"),
                    (true, false) => {
                        format!("canal {name} coupé (export ; effectif en boucle naturelle)")
                    }
                    (false, true) => format!("canal {name} réactivé"),
                    (false, false) => format!("canal {name} réactivé"),
                };
            }
        }

        // --- application des actions
        if set_a {
            self.ab_a = Some(pos);
            self.ab_msg = None;
        }
        if set_b {
            self.ab_b = Some(pos);
            self.ab_msg = None;
        }
        if apply_ab {
            let a = self.ab_a.unwrap_or(window.start);
            let b = self.ab_b.unwrap_or(window.end);
            let w = LoopWindow {
                start: a.min(b),
                end: a.max(b),
            };
            if let Some(p) = self.player.as_mut() {
                p.set_window(w);
                p.set_looping(true);
            }
            self.looping = true;
            if let (Some(entry_id), Some(ord)) =
                (self.tracks_entry.as_ref().map(|e| e.id), self.track_ordinal)
            {
                let _ = self.db.set_loop_window(entry_id, ord, w);
            }
            self.ab_msg = Some("boucle A/B active et enregistrée pour cette piste".into());
            self.status = "Lecture — boucle A/B".into();
        }
        if toggle_pause {
            if let Some(p) = self.player.as_mut() {
                p.toggle_pause();
            }
        }
        if toggle_loop {
            let now = !looping;
            if let Some(p) = self.player.as_mut() {
                p.set_looping(now);
            }
            self.looping = now;
            self.status = if now {
                "Lecture — boucle active".into()
            } else {
                "Lecture — boucle coupée".into()
            };
        }
        if let Some(t) = seek.or(jump) {
            if let Some(p) = self.player.as_mut() {
                p.seek(t);
            }
        }
        if let Some(v) = vol {
            if let Some(p) = self.player.as_mut() {
                p.set_volume(v);
            }
            self.volume = v;
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.style(ui.ctx());
        self.pump();
        if self.query != self.last_query
            || self.console_filter != self.last_console
            || self.sort != self.last_sort
        {
            self.refilter();
        }
        // visualiseur : cible = position absolue de lecture, -1 en pause
        if let Some(meter) = &self.meter {
            let target = match self.player.as_ref() {
                Some(p) if p.total() > 0.0 && !p.is_paused() => {
                    (p.position_abs() * 1000.0).round() as i64
                }
                _ => -1,
            };
            meter.set_target_ms(target);
        }
        if ui.ctx().input(|i| i.modifiers.command && i.key_pressed(egui::Key::F)) {
            self.focus_search = true;
        }
        self.keyboard(ui.ctx());

        egui::Panel::top("toolbar")
            .frame(
                Frame::new()
                    .fill(theme::PANEL)
                    .inner_margin(Margin::symmetric(14, 9)),
            )
            .show(ui, |ui| self.toolbar(ui));

        egui::Panel::bottom("status")
            .exact_size(26.0)
            .frame(
                Frame::new()
                    .fill(theme::BG)
                    .inner_margin(Margin::symmetric(14, 2)),
            )
            .show(ui, |ui| self.status_bar(ui));

        let player_h = if self.channel_names.is_empty() {
            144.0
        } else {
            200.0
        };
        egui::Panel::bottom("player")
            .exact_size(player_h)
            .frame(
                Frame::new()
                    .fill(theme::PANEL)
                    .inner_margin(Margin::symmetric(14, 8)),
            )
            .show(ui, |ui| self.player_bar(ui));

        egui::Panel::left("entries")
            .resizable(true)
            .default_size(420.0)
            .min_size(300.0)
            .frame(
                Frame::new()
                    .fill(theme::PANEL)
                    .inner_margin(Margin::same(10)),
            )
            .show(ui, |ui| {
                ui.add_space(2.0);
                match self.view {
                    View::Catalogue => self.entries_panel(ui),
                    View::Cached => self.cached_panel(ui),
                }
            });

        egui::Panel::right("details")
            .resizable(true)
            .default_size(310.0)
            .min_size(250.0)
            .frame(
                Frame::new()
                    .fill(theme::PANEL)
                    .inner_margin(Margin::same(12)),
            )
            .show(ui, |ui| self.details_panel(ui));

        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(theme::BG)
                    .inner_margin(Margin::symmetric(16, 12)),
            )
            .show(ui, |ui| self.tracks_panel(ui));

        let want = match self.track_ordinal.and_then(|i| self.tracks.get(i)) {
            Some(t) => format!("RetroPlayer — {}", t.title),
            None => match &self.playing_title {
                Some(t) => format!("RetroPlayer — {t}"),
                None => "RetroPlayer".to_string(),
            },
        };
        if want != self.window_title {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Title(want.clone()));
            self.window_title = want;
        }

        ui.ctx().request_repaint_after(Duration::from_millis(33));
    }
}

// ---------------------------------------------------------------- helpers

/// Fin de l'axe temporel : durée réelle de la piste quand elle est plus courte
/// que le rendu zxtune (NSF/SPC/GBS), sinon durée du rendu.
fn axis_end(looping: bool, track_len: Option<f64>, window: LoopWindow, total: f64) -> f64 {
    if looping && total > 0.0 {
        track_len
            .filter(|l| *l > 1.0)
            .map(|l| l.max(window.end).min(total))
            .unwrap_or(total)
    } else {
        total
    }
}

/// Enveloppe de la waveform pour la barre de progression (0..1 par colonne).
/// Échantillonnée sur `seconds` et normalisée sur le pic global.
fn waveform_peaks(
    pcm: &[f32],
    channels: u16,
    rate: u32,
    seconds: f64,
    buckets: usize,
) -> Vec<f32> {
    let ch = channels.max(1) as usize;
    let frames = (pcm.len() / ch).min((seconds.max(0.0) * rate as f64).round() as usize);
    if frames == 0 || buckets == 0 {
        return Vec::new();
    }
    let mut peaks = vec![0.0f32; buckets];
    let mut max_peak = 0.0f32;
    for (b, peak) in peaks.iter_mut().enumerate() {
        let a = b * frames / buckets;
        let e = (((b + 1) * frames) / buckets).max(a + 1).min(frames);
        let step = ((e - a) / 384).max(1);
        let mut m = 0.0f32;
        let mut f = a;
        while f < e {
            let base = f * ch;
            for c in 0..ch {
                let v = pcm[base + c].abs();
                if v > m {
                    m = v;
                }
            }
            f += step;
        }
        *peak = m;
        if m > max_peak {
            max_peak = m;
        }
    }
    if max_peak > 1e-4 {
        for p in peaks.iter_mut() {
            *p = (*p / max_peak).min(1.0);
        }
    } else {
        peaks.fill(0.0);
    }
    peaks
}

fn build_meta(entries: &[Entry]) -> (Vec<RowMeta>, Vec<&'static str>) {
    let mut rows = Vec::with_capacity(entries.len());
    let mut consoles: Vec<&'static str> = Vec::new();
    for e in entries {
        let c = util::clean_name(&e.name);
        let console = joshw::short_name(&e.site);
        if !consoles.contains(&console) {
            consoles.push(console);
        }
        // le nom brut reste indexé : on peut chercher « (1985 » ou « [NES] »
        let sort_key = format!(
            "{} {} {} {}",
            c.title,
            console,
            c.tags.join(" "),
            e.name
        )
        .to_lowercase();
        rows.push(RowMeta {
            title: c.title,
            sort_key,
            console,
            date: c.date,
            tags: c.tags.join(", "),
        });
    }
    consoles.sort_unstable();
    (rows, consoles)
}

fn fmt_size(bytes: u64) -> String {
    let mut v = bytes as f64;
    let mut unit = 0;
    while v >= 1024.0 && unit < 3 {
        v /= 1024.0;
        unit += 1;
    }
    match unit {
        0 => format!("{bytes} o"),
        1 => format!("{v:.0} Ko"),
        2 => format!("{v:.1} Mo"),
        _ => format!("{v:.2} Go"),
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn spawn_worker() -> (Sender<Job>, Sender<Msg>, Receiver<Msg>) {
    let (job_tx, job_rx) = mpsc::channel::<Job>();
    let (msg_tx, msg_rx) = mpsc::channel::<Msg>();
    let keep_tx = msg_tx.clone();
    std::thread::spawn(move || {
        while let Ok(job) = job_rx.recv() {
            let tx = msg_tx.clone();
            let res = match job {
                Job::Open(entry) => open_archive(&tx, &entry),
                Job::Play { entry, ordinal } => play(&tx, &entry, ordinal),
                Job::Convert {
                    entry,
                    ordinal,
                    out,
                    format,
                    tags,
                    loop_window,
                    channel_mask,
                } => convert_track(
                    &tx,
                    &entry,
                    ordinal,
                    &out,
                    format,
                    tags,
                    loop_window,
                    channel_mask,
                ),
                Job::Delete(id) => delete_cached(&tx, id),
                Job::Update => update(&tx),
            };
            if let Err(e) = res {
                let _ = msg_tx.send(Msg::Error(format!("{e:#}")));
            }
        }
    });
    (job_tx, keep_tx, msg_rx)
}

fn progress_fn(tx: &Sender<Msg>) -> impl FnMut(f32, &str) + '_ {
    move |p: f32, label: &str| {
        let _ = tx.send(Msg::Progress(p));
        let _ = tx.send(Msg::Status(format!("{label}… {:.0} %", p * 100.0)));
    }
}

fn open_archive(tx: &Sender<Msg>, entry: &Entry) -> Result<()> {
    let db = Db::open(&util::db_path())?;
    let mut cb = progress_fn(tx);
    let archive: Archive = retroplayer_core::archive::ensure(entry, &db, &mut cb)?;
    let _ = tx.send(Msg::Tracks(
        archive.tracks,
        archive.composer,
        archive.album,
        entry.clone(),
    ));
    Ok(())
}

fn play(tx: &Sender<Msg>, entry: &Entry, ordinal: usize) -> Result<()> {
    let db = Db::open(&util::db_path())?;
    let mut cb = progress_fn(tx);
    let archive = retroplayer_core::archive::ensure(entry, &db, &mut cb)?;
    let track = archive
        .tracks
        .get(ordinal)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("piste {ordinal} absente"))?;
    let _ = tx.send(Msg::Status(format!("Décodage : {}", track.title)));
    let decoded = decode::decode(&track)?;
    let _ = tx.send(Msg::Playing(
        archive.tracks,
        ordinal,
        decoded,
        archive.composer,
        archive.album,
        entry.clone(),
    ));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn convert_track(
    tx: &Sender<Msg>,
    entry: &Entry,
    ordinal: usize,
    out: &std::path::Path,
    format: Format,
    tags: Tags,
    loop_window: Option<LoopWindow>,
    channel_mask: u64,
) -> Result<()> {
    let db = Db::open(&util::db_path())?;
    let mut cb = progress_fn(tx);
    let archive = retroplayer_core::archive::ensure(entry, &db, &mut cb)?;
    let track = archive
        .tracks
        .get(ordinal)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("piste {ordinal} absente"))?;
    let _ = tx.send(Msg::Status(format!(
        "Export {} : {}",
        format.ext().to_uppercase(),
        track.title
    )));
    let path = match loop_window {
        Some(w) => retroplayer_core::convert::export_loop(
            &track,
            w,
            channel_mask,
            out,
            format,
            &tags,
        )?,
        None => retroplayer_core::convert::export(&track, channel_mask, out, format, &tags)?,
    };
    let _ = tx.send(Msg::Converted(path));
    Ok(())
}

fn delete_cached(tx: &Sender<Msg>, id: i64) -> Result<()> {
    let db = Db::open(&util::db_path())?;
    let _ = tx.send(Msg::Status("Suppression du cache…".into()));
    let bytes = retroplayer_core::archive::delete_cached(id, &db)?;
    let _ = tx.send(Msg::Deleted(id, bytes));
    Ok(())
}

fn update(tx: &Sender<Msg>) -> Result<()> {
    let mut db = Db::open(&util::db_path())?;
    let tx2 = tx.clone();
    let cb = std::sync::Arc::new(move |done: usize, total: usize| {
        let p = done as f32 / total.max(1) as f32;
        let _ = tx2.send(Msg::Progress(p));
        let _ = tx2.send(Msg::Status(format!("Mise à jour joshw.info… {done}/{total}")));
    });
    let report = joshw::update(&mut db, cb)?;
    let status = if report.failed.is_empty() {
        format!("{} nouvelles archives", report.inserted)
    } else {
        format!(
            "{} nouvelles archives — {} dossiers non récupérés, relancer la mise à jour",
            report.inserted,
            report.failed.len()
        )
    };
    let _ = tx.send(Msg::Status(status));
    let _ = tx.send(Msg::ReloadDb);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// La waveform est normalisée sur son pic et bornée à `buckets` colonnes.
    #[test]
    fn waveform_normalisee_et_bornee() {
        let mut pcm = vec![0.0f32; 100];
        pcm[0] = 0.25;
        pcm[50] = 1.0;
        let wf = waveform_peaks(&pcm, 1, 100, 1.0, 10);
        assert_eq!(wf.len(), 10);
        assert!((wf[0] - 0.25).abs() < 1e-6, "{:?}", wf[0]);
        assert!((wf[5] - 1.0).abs() < 1e-6, "{:?}", wf[5]);
        assert!(wf.iter().all(|v| (0.0..=1.0).contains(v)));
        // silence total : pas de division par zéro
        let wf = waveform_peaks(&vec![0.0f32; 100], 1, 100, 1.0, 10);
        assert_eq!(wf.len(), 10);
        assert!(wf.iter().all(|v| *v == 0.0));
    }

    /// Validation réelle du visualiseur par canal (hors tests par défaut :
    /// `RETROPLAYER_TEST_SPC=/chemin/piste.spc cargo test -p retroplayer`).
    #[test]
    fn visualiseur_par_canal() {
        let Ok(path) = std::env::var("RETROPLAYER_TEST_SPC") else {
            return;
        };
        if !std::path::Path::new(&path).exists() {
            return;
        }
        let meter = ChannelMeter::start(PathBuf::from(path), 1, 44_100, 8);
        for i in 0..14 {
            meter.set_target_ms(10_000 + i * 40);
            std::thread::sleep(Duration::from_millis(40));
        }
        let lv = meter.levels();
        assert_eq!(lv.len(), 8);
        assert!(
            lv.iter().any(|v| *v > 0.01),
            "aucun canal actif détecté : {lv:?}"
        );
    }

    /// L'axe temporel suit la durée réelle de la piste en boucle, sinon le
    /// rendu complet (NSF/SPC/GBS rendent 3 min pour une piste plus courte).
    #[test]
    fn axe_temporel_suit_la_piste_une_fois_en_boucle() {
        let w = LoopWindow { start: 0.0, end: 8.0 };
        assert_eq!(axis_end(true, Some(10.0), w, 30.0), 10.0);
        assert_eq!(axis_end(false, Some(10.0), w, 30.0), 30.0);
        assert_eq!(axis_end(true, None, w, 30.0), 30.0);
        // la fenêtre de boucle ne dépasse jamais l'axe
        let longer = LoopWindow { start: 0.0, end: 12.0 };
        assert_eq!(axis_end(true, Some(10.0), longer, 30.0), 12.0);
    }
}
