//! Visualiseur par canal : rend chaque canal isolé de zxtune en tâche de fond
//! (format `ChannelsMask` : tous coupés sauf un) et publie un niveau lissé
//! 0..1 par canal, aligné sur la position absolue de la lecture.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use retroplayer_core::libzxtune;

pub struct ChannelMeter {
    levels: Arc<Mutex<Vec<f32>>>,
    target_ms: Arc<AtomicI64>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ChannelMeter {
    /// Démarre le visualiseur. L'ouverture des renderers se fait dans le
    /// thread pour ne jamais bloquer la GUI ; en cas d'échec les niveaux
    /// restent simplement à zéro.
    pub fn start(file: PathBuf, subsong: u32, rate: u32, channels: usize) -> Self {
        let channels = channels.min(63);
        let levels = Arc::new(Mutex::new(vec![0.0f32; channels.max(1)]));
        let target_ms = Arc::new(AtomicI64::new(-1));
        let stop = Arc::new(AtomicBool::new(false));

        let levels2 = levels.clone();
        let target2 = target_ms.clone();
        let stop2 = stop.clone();
        let thread = std::thread::Builder::new()
            .name("retroplayer-meters".into())
            .spawn(move || {
                if channels == 0 {
                    return;
                }
                let Ok(module) = libzxtune::Module::open(&file, subsong) else {
                    return;
                };
                let mut players = Vec::with_capacity(channels);
                for i in 0..channels {
                    let Ok(p) = libzxtune::Player::new(&module, rate) else {
                        return;
                    };
                    p.set_looped(true);
                    // tous les canaux coupés sauf le i-ème
                    p.set_channels_mask(!(1u64 << i));
                    players.push(p);
                }
                let mut env = vec![0.0f32; channels];
                let mut own_ms: f64 = -1.0;
                let mut buf = vec![0i16; 2048 * 2];
                while !stop2.load(Ordering::Relaxed) {
                    let target = target2.load(Ordering::Relaxed);
                    if target < 0 {
                        for e in env.iter_mut() {
                            *e *= 0.78;
                            if *e < 0.004 {
                                *e = 0.0;
                            }
                        }
                        own_ms = -1.0;
                    } else {
                        let tms = target as f64;
                        if own_ms < 0.0 || (tms - own_ms).abs() > 140.0 {
                            for p in &players {
                                p.seek_ms(target);
                            }
                            own_ms = tms;
                        } else if tms > own_ms {
                            let delta = (tms - own_ms).min(250.0);
                            let frames = ((delta / 1000.0) * rate as f64).round() as usize;
                            if frames > 0 {
                                for (i, p) in players.iter().enumerate() {
                                    let mut done = 0usize;
                                    let mut peak = 0.0f32;
                                    while done < frames {
                                        let n = (frames - done).min(2048);
                                        let got = p.render(&mut buf[..n * 2]).unwrap_or(0);
                                        if got == 0 {
                                            break;
                                        }
                                        for &v in &buf[..got * 2] {
                                            let a = (v as f32 / 32768.0).abs();
                                            if a > peak {
                                                peak = a;
                                            }
                                        }
                                        done += got;
                                    }
                                    let lvl = (peak * 2.2).sqrt().min(1.0);
                                    env[i] = if lvl >= env[i] {
                                        lvl
                                    } else {
                                        (env[i] * 0.78).max(lvl)
                                    };
                                }
                                own_ms += frames as f64 * 1000.0 / rate as f64;
                            } else {
                                for e in env.iter_mut() {
                                    *e *= 0.88;
                                }
                            }
                        } else {
                            for e in env.iter_mut() {
                                *e *= 0.88;
                            }
                        }
                    }
                    if let Ok(mut lv) = levels2.lock() {
                        for i in 0..channels {
                            lv[i] = env[i];
                        }
                    }
                    std::thread::sleep(Duration::from_millis(36));
                }
            })
            .ok();

        Self {
            levels,
            target_ms,
            stop,
            thread,
        }
    }

    /// Position absolue de lecture en ms ; négatif = pause / arrêt (les
    /// niveaux redescendent en douceur).
    pub fn set_target_ms(&self, ms: i64) {
        self.target_ms.store(ms, Ordering::Relaxed);
    }

    pub fn levels(&self) -> Vec<f32> {
        self.levels.lock().map(|v| v.clone()).unwrap_or_default()
    }
}

impl Drop for ChannelMeter {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
