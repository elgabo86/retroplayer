//! Plan d'activité des canaux (façon playlist / piano roll FL Studio) :
//! rend chaque canal isolé de zxtune sur tout l'axe du morceau et publie une
//! matrice `canal × temps` (blocs d'activité) en tâche de fond. Les lignes
//! apparaissent au fur et à mesure (aucun gel de la GUI).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use retroplayer_core::libzxtune;

/// Nombre de colonnes de la matrice (résolution horizontale du plan).
pub const BINS: usize = 480;

pub struct ChannelActivity {
    rows: Arc<Mutex<Vec<Vec<f32>>>>,
    done: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ChannelActivity {
    pub fn start(
        file: PathBuf,
        subsong: u32,
        rate: u32,
        channels: usize,
        start: f64,
        seconds: f64,
    ) -> Self {
        let channels = channels.min(63);
        let rows = Arc::new(Mutex::new(Vec::new()));
        let done = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let rows2 = rows.clone();
        let done2 = done.clone();
        let stop2 = stop.clone();
        let seconds = seconds.max(0.05);
        let thread = std::thread::Builder::new()
            .name("retroplayer-activity".into())
            .spawn(move || {
                let Ok(module) = libzxtune::Module::open(&file, subsong) else {
                    done2.store(true, Ordering::Relaxed);
                    return;
                };
                let frames_total = ((seconds * rate as f64).round() as usize).max(1);
                let start_ms = (start.max(0.0) * 1000.0).round() as i64;
                let mut buf = vec![0i16; 4096 * 2];
                for ch in 0..channels {
                    if stop2.load(Ordering::Relaxed) {
                        return;
                    }
                    let Ok(p) = libzxtune::Player::new(&module, rate) else {
                        break;
                    };
                    p.set_looped(true);
                    // tous les canaux coupés sauf celui-ci
                    p.set_channels_mask(!(1u64 << ch));
                    if start_ms > 0 {
                        p.seek_ms(start_ms);
                    }
                    let mut bins = vec![0.0f32; BINS];
                    let mut frame = 0usize;
                    while frame < frames_total {
                        if stop2.load(Ordering::Relaxed) {
                            return;
                        }
                        let want = (frames_total - frame).min(4096);
                        let got = p.render(&mut buf[..want * 2]).unwrap_or(0);
                        if got == 0 {
                            break;
                        }
                        for i in 0..got {
                            let l = (buf[i * 2] as f32 / 32768.0).abs();
                            let r = (buf[i * 2 + 1] as f32 / 32768.0).abs();
                            let a = l.max(r);
                            let b = ((frame + i) * BINS / frames_total).min(BINS - 1);
                            if a > bins[b] {
                                bins[b] = a;
                            }
                        }
                        frame += got;
                    }
                    let max_v = bins.iter().cloned().fold(0.0f32, f32::max);
                    if max_v > 1e-4 {
                        for v in &mut bins {
                            *v = (*v / max_v).clamp(0.0, 1.0);
                        }
                    } else {
                        bins.fill(0.0);
                    }
                    if let Ok(mut r) = rows2.lock() {
                        r.push(bins);
                    }
                }
                done2.store(true, Ordering::Relaxed);
            })
            .ok();
        Self {
            rows,
            done,
            stop,
            thread,
        }
    }

    /// Lignes déjà analysées (0..canaux, dans l'ordre des canaux zxtune).
    pub fn rows(&self) -> Vec<Vec<f32>> {
        self.rows.lock().map(|r| r.clone()).unwrap_or_default()
    }

    pub fn done(&self) -> bool {
        self.done.load(Ordering::Relaxed)
    }
}

impl Drop for ChannelActivity {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
