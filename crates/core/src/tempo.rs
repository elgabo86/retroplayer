//! Estimation du tempo (BPM) à partir du PCM rendu : sert à afficher le BPM
//! de la boucle et à guider la découpe en parties (pad rythmique).

use std::f64::consts::PI;

/// Nombre d'harmoniques du peigne cohérent et points de phase.
const HARMONICS: usize = 8;
const WEIGHTS: [f64; HARMONICS] = [
    1.0,
    1.0 / 2.0,
    1.0 / 3.0,
    1.0 / 4.0,
    1.0 / 5.0,
    1.0 / 6.0,
    1.0 / 7.0,
    1.0 / 8.0,
];
const PHASES: usize = 128;

/// Estime le tempo (BPM) sur l'intervalle `[start, end]` en secondes.
///
/// Deux étapes :
/// 1. **Ancre par autocorrélation** de l'enveloppe RMS (pas de 5 ms, onset =
///    montée d'énergie en log centré), balayage 60–220 BPM puis repli
///    conventionnel 60–180. L'autocorrélation donne l'ordre de grandeur et
///    l'octave (vécu Yoshi « Underground » : 97,66 et non 194, ou DKR
///    « Walrus Cove » : 97,98).
/// 2. **Affinage cohérent en phase** dans une fenêtre ±8 % autour de l'ancre :
///    pour un tempo candidat, on somme le spectre complexe des onsets à
///    `1, 2, …, 8` fois la fréquence du temps (poids `1/k`) en maximisant sur
///    la phase du temps. Un vrai tempo garde les pics d'attaque alignés sur
///    toute la boucle ; l'autocorrélation d'enveloppe, elle, était biaisée par
///    la forme des pics (vécu Ape Escape « Fossil Field » : 163,57 au lieu de
///    165,00 BPM, coupes qui dérivaient d'une mesure sur la boucle ; « T-Rex's
///    Lair » : 126,34 au lieu de 118,75). La fenêtre locale évite de sauter
///    sur un alias polyrythmique (3/2 ou 2/3) qu'un balayage global ferait
///    gagner à tort (DKR « Player Select (Taj) » : 136,5 au lieu de 90,98).
///
/// Le spectre est obtenu par FFT (zero-padding ×4) pour trouver les candidats,
/// puis chaque candidat est raffiné par DFT exacte et vérifié par **peigne
/// temporel** (moyenne de l'onset lissé sur la grille des temps moins la
/// moyenne globale, phase balayée) : c'est ce peigne qui tranche entre deux
/// tempos cohérents sur la boucle mais dont un seul tombe sur les attaques
/// (Ape Escape « Thick Jungle », Fossil Canyon 61,96 vs 62,61 BPM). Calage
/// sur un nombre entier de mesures 4/4 seulement si la boucle en est à moins
/// de 0,03 mesure et que le score cohérent ne s'effondre pas. Renvoie `None`
/// si le signal est trop court ou sans attaque.
pub fn estimate(pcm: &[f32], channels: u16, rate: u32, start: f64, end: f64) -> Option<f64> {
    estimate_info(pcm, channels, rate, start, end).map(|t| t.bpm)
}

/// Tempo estimé et décalage de la première attaque du temps par rapport au
/// début de l'intervalle analysé (secondes, dans `[0, beat)`), pour caler la
/// grille de découpe des pads sur les attaques.
#[derive(Clone, Copy, Debug)]
pub struct Tempo {
    pub bpm: f64,
    pub phase: f64,
}

pub fn estimate_info(pcm: &[f32], channels: u16, rate: u32, start: f64, end: f64) -> Option<Tempo> {
    let ch = channels.max(1) as usize;
    let rate_f = rate as f64;
    if rate == 0 || ch == 0 {
        return None;
    }
    let frames = pcm.len() / ch;
    let f0 = ((start.max(0.0) * rate_f).round() as usize).min(frames);
    let f1 = ((end.max(0.0) * rate_f).round() as usize).min(frames);
    let duration = (f1.saturating_sub(f0)) as f64 / rate_f;
    if duration < 2.0 {
        return None;
    }
    let hop = ((rate_f * 0.005).round() as usize).max(1);
    let mut env = Vec::with_capacity((f1 - f0) / hop);
    let mut f = f0;
    while f + hop <= f1 {
        let mut s = 0.0f64;
        for i in 0..hop {
            let base = (f + i) * ch;
            for c in 0..ch {
                let v = pcm[base + c] as f64;
                s += v * v;
            }
        }
        env.push((s / (hop * ch) as f64).sqrt());
        f += hop;
    }
    if env.len() < 50 {
        return None;
    }
    let hop_s = hop as f64 / rate_f;
    // montée d'énergie (log) : insensible au niveau global, capture les attaques
    let mut onset = vec![0.0f64; env.len()];
    let mut prev = (1.0 + env[0] * 20.0).ln();
    let mut onset_sum = 0.0;
    for i in 1..env.len() {
        let cur = (1.0 + env[i] * 20.0).ln();
        onset[i] = (cur - prev).max(0.0);
        onset_sum += onset[i];
        prev = cur;
    }
    let raw_onset = onset.clone();
    // centrer l'onset : sans ça, sa moyenne positive domine l'autocorrélation
    // et un tempo lent (moitié) gagne à tort (vécu Yoshi « Underground » :
    // 97 BPM au lieu de 194, et découpage à contretemps)
    let onset_mean = onset_sum / onset.len() as f64;
    for v in &mut onset {
        *v -= onset_mean;
    }
    let energy: f64 = onset.iter().map(|v| v * v).sum();
    if energy / onset.len() as f64 <= 1e-12 {
        return None;
    }
    let norm = energy / onset.len() as f64;

    // ---- 1. ancre par autocorrélation (ordre de grandeur + octave) --------
    let score_at = |bpm: f64| -> f64 {
        let period = 60.0 / bpm / hop_s;
        if period < 2.0 {
            return -1.0;
        }
        let mut sum = 0.0f64;
        let mut count = 0usize;
        let mut i = 0usize;
        while i as f64 + period + 1.0 < onset.len() as f64 {
            let j = i as f64 + period;
            let j0 = j.floor() as usize;
            let frac = j - j0 as f64;
            let a = onset[i];
            let b = onset[j0] * (1.0 - frac) + onset[j0 + 1] * frac;
            sum += a * b;
            count += 1;
            i += 1;
        }
        if count == 0 {
            return -1.0;
        }
        sum / count as f64 / norm
    };
    let weighted = |bpm: f64| -> f64 {
        let c = score_at(bpm);
        if c <= 0.0 {
            return -1.0;
        }
        let prior = (-((bpm / 140.0).ln()).powi(2) / (2.0 * 0.45 * 0.45)).exp();
        let beats = duration / (60.0 / bpm);
        let frac = (beats - beats.round()).abs();
        let align = if frac < 0.04 { 1.12 } else { 1.0 };
        c * (0.65 + 0.35 * prior) * align
    };
    let mut anchor = (f64::NEG_INFINITY, 120.0);
    let mut bpm = 60.0;
    while bpm <= 220.0 {
        let s = weighted(bpm);
        if s > anchor.0 {
            anchor = (s, bpm);
        }
        bpm += 0.25;
    }
    if !anchor.0.is_finite() {
        return None;
    }
    let mut b = (anchor.1 - 0.5).max(50.0);
    let hi = (anchor.1 + 0.5).min(230.0);
    let mut anchor_bpm = anchor.1;
    let mut anchor_score = anchor.0;
    while b <= hi {
        let s = weighted(b);
        if s > anchor_score {
            anchor_score = s;
            anchor_bpm = b;
        }
        b += 0.01;
    }
    while anchor_bpm < 60.0 {
        anchor_bpm *= 2.0;
    }
    while anchor_bpm > 180.0 {
        anchor_bpm /= 2.0;
    }

    // ---- 2. affinage cohérent en phase autour de l'ancre -------------------
    // tables de phase pour le maximum sur la phase du temps
    let mut cos_tab = [0.0f64; PHASES];
    let mut sin_tab = [0.0f64; PHASES];
    for p in 0..PHASES {
        let a = 2.0 * PI * p as f64 / PHASES as f64;
        cos_tab[p] = a.cos();
        sin_tab[p] = a.sin();
    }
    // spectre FFT de l'onset (zero-padding ×4) pour trouver les candidats
    let n = onset.len();
    let nfft = n.saturating_mul(4).next_power_of_two().max(8192);
    let mut spec = vec![Complex::default(); nfft];
    for (i, &v) in onset.iter().enumerate() {
        spec[i].re = v;
    }
    fft(&mut spec);
    let spec_at = |f_hz: f64| -> (f64, f64) {
        if f_hz < 0.0 || f_hz >= 0.5 / hop_s {
            return (0.0, 0.0);
        }
        let pos = f_hz * nfft as f64 * hop_s;
        let i0 = pos.floor() as usize;
        let frac = pos - i0 as f64;
        let a = spec[i0.min(nfft - 1)];
        let b = spec[(i0 + 1).min(nfft - 1)];
        (
            a.re * (1.0 - frac) + b.re * frac,
            a.im * (1.0 - frac) + b.im * frac,
        )
    };
    let coherent_from = |zs: &[(f64, f64); HARMONICS]| -> f64 {
        let mut best = f64::NEG_INFINITY;
        for p in 0..PHASES {
            let mut sum = 0.0;
            for k in 0..HARMONICS {
                let idx = ((k + 1) * p) % PHASES;
                // Re(Z_k * e^{i(k+1)φ})
                sum += zs[k].0 * cos_tab[idx] - zs[k].1 * sin_tab[idx];
            }
            if sum > best {
                best = sum;
            }
        }
        best
    };
    let spec_score = |bpm: f64| -> f64 {
        let f_beat = bpm / 60.0;
        let mut zs = [(0.0, 0.0); HARMONICS];
        for k in 0..HARMONICS {
            let (re, im) = spec_at(f_beat * (k + 1) as f64);
            zs[k] = (re * WEIGHTS[k], im * WEIGHTS[k]);
        }
        coherent_from(&zs)
    };
    let prior_factor = |bpm: f64| -> f64 {
        let prior = (-((bpm / 140.0).ln()).powi(2) / (2.0 * 0.45 * 0.45)).exp();
        0.65 + 0.35 * prior
    };
    // fenêtre locale ±8 % autour de l'ancre : assez large pour corriger un
    // biais d'enveloppe ou une ancre à quelques % (Fossil Field 164→165,
    // T-Rex 126,3→118,75), trop étroite pour un alias 3/2 ou 2/3
    let win_lo = (anchor_bpm * 0.92).max(60.0);
    let win_hi = (anchor_bpm * 1.08).min(180.0);
    let step = 0.02;
    let mut peaks: Vec<(f64, f64)> = Vec::new();
    let mut prev2 = f64::NEG_INFINITY;
    let mut prev_s = f64::NEG_INFINITY;
    let mut best_scan = (f64::NEG_INFINITY, anchor_bpm);
    let mut x = win_lo;
    while x <= win_hi {
        let s = spec_score(x) * prior_factor(x);
        if s > best_scan.0 {
            best_scan = (s, x);
        }
        if prev_s > prev2 && prev_s >= s && prev_s > 0.0 {
            peaks.push((prev_s, x - step));
        }
        prev2 = prev_s;
        prev_s = s;
        x += step;
    }
    if prev_s > prev2 && prev_s > 0.0 {
        peaks.push((prev_s, win_hi));
    }
    peaks.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut candidates: Vec<f64> = Vec::new();
    fn push_cand(candidates: &mut Vec<f64>, c: f64) {
        if c >= 55.0
            && c <= 185.0
            && candidates.iter().all(|v: &f64| (v - c).abs() > 0.2)
        {
            candidates.push(c);
        }
    }
    for (_, bp) in peaks {
        push_cand(&mut candidates, bp);
        if candidates.len() >= 6 {
            break;
        }
    }
    if candidates.is_empty() {
        push_cand(&mut candidates, best_scan.1);
    }
    // la boucle est souvent un nombre entier de mesures : ajoute les tempos
    // correspondant aux nombres de mesures voisins de l'ancre (Fossil Canyon
    // 62,6 → 19 mesures = 61,955 BPM, Fossil Field → 116 mesures = 165,00)
    let bars_anchor = duration * anchor_bpm / 240.0;
    for delta in -1..=1 {
        let k = bars_anchor.round() as i64 + delta;
        if k >= 1 {
            let bp = k as f64 * 240.0 / duration;
            if bp >= win_lo * 0.98 && bp <= win_hi * 1.02 {
                push_cand(&mut candidates, bp);
            }
        }
    }

    // raffinement exact des candidats : somme cohérente des 8 harmoniques
    let exact_score = |bpm: f64| -> f64 {
        let f_beat = bpm / 60.0;
        let mut zs = [(0.0, 0.0); HARMONICS];
        for k in 0..HARMONICS {
            let fk = f_beat * (k + 1) as f64;
            let w = -2.0 * PI * fk * hop_s;
            let cw = w.cos();
            let sw = w.sin();
            let mut c = 1.0f64;
            let mut s = 0.0f64;
            let mut re = 0.0f64;
            let mut im = 0.0f64;
            for &v in &onset {
                re += v * c;
                im += v * s;
                let nc = c * cw - s * sw;
                let ns = s * cw + c * sw;
                c = nc;
                s = ns;
            }
            zs[k] = (re * WEIGHTS[k], im * WEIGHTS[k]);
        }
        coherent_from(&zs)
    };
    let exact_weighted = |bpm: f64| -> f64 { exact_score(bpm) * prior_factor(bpm) };

    // peigne temporel : onset brut lissé par un noyau triangulaire ±25 ms
    // (tolère la gigue des attaques), moyenne sur les points de la grille
    // moins la moyenne globale, maximum sur la phase du temps
    let env_dur = onset.len() as f64 * hop_s;
    let k_smooth = ((0.025 / hop_s).round() as isize).max(1);
    let k_weight = (k_smooth + 1).pow(2) as f64;
    let mut smooth = vec![0.0f64; raw_onset.len()];
    for i in 0..raw_onset.len() {
        let mut acc = 0.0;
        for d in -k_smooth..=k_smooth {
            let j = i as isize + d;
            if j >= 0 && (j as usize) < raw_onset.len() {
                acc += raw_onset[j as usize] * (k_smooth + 1 - d.abs()) as f64;
            }
        }
        smooth[i] = acc / k_weight;
    }
    let sample_smooth = |t: f64| -> f64 {
        if t < 0.0 {
            return 0.0;
        }
        let pos = t / hop_s;
        let i = pos.floor() as usize;
        if i >= smooth.len() {
            return 0.0;
        }
        let frac = pos - i as f64;
        let b = smooth.get(i + 1).copied().unwrap_or(0.0);
        smooth[i] * (1.0 - frac) + b * frac
    };
    let comb_for = |bpm: f64| -> (f64, f64) {
        let beat = 60.0 / bpm;
        if beat <= 0.0 {
            return (f64::NEG_INFINITY, 0.0);
        }
        let nphi = 192usize;
        let mut vals = vec![f64::NEG_INFINITY; nphi];
        for p in 0..nphi {
            let phase = beat * p as f64 / nphi as f64;
            let mut sum = 0.0;
            let mut count = 0usize;
            let mut t = phase;
            while t < env_dur {
                sum += sample_smooth(t);
                count += 1;
                t += beat;
            }
            if count >= 2 {
                vals[p] = sum / count as f64 - onset_mean;
            }
        }
        let (max_p, mx) = vals
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, &v)| (i, v))
            .unwrap_or((0, f64::NEG_INFINITY));
        if !mx.is_finite() {
            return (mx, 0.0);
        }
        // Plusieurs pics peuvent être aussi forts (temps et contretemps
        // d'une croche, ex. Ape Escape « Time Station » : attaque à 0,125 et
        // 0,625 temps) : on prend le premier pic assez fort en partant du
        // début de la boucle, ce qui garde la grille sur le premier temps au
        // lieu de la décaler d'un demi-temps (contretemps).
        let mut chosen = max_p;
        if mx > 0.0 {
            for p in 0..nphi {
                let prev = vals[(p + nphi - 1) % nphi];
                let next = vals[(p + 1) % nphi];
                if vals[p] >= mx * 0.70 && vals[p] > 0.0 && vals[p] >= prev && vals[p] >= next {
                    chosen = p;
                    break;
                }
            }
        }
        (mx, beat * chosen as f64 / nphi as f64)
    };
    // force du pic à un demi-temps mesurée sur l'onset brut replié (32 bins
    // par temps) : moins lissée que le peigne, elle sépare une attaque
    // franche au demi-temps (vraie croche, tempo doublé) d'une syncope
    // secondaire (Fossil Canyon 62 BPM garde son demi-temps à ~0,68)
    let raw_half_ratio = |bpm: f64, phase: f64| -> f64 {
        let beat = 60.0 / bpm;
        if beat <= 0.0 {
            return 0.0;
        }
        let nb = 32usize;
        let mut fold = vec![0.0f64; nb];
        for (i, &v) in raw_onset.iter().enumerate() {
            let t = i as f64 * hop_s;
            let b = ((t / beat).fract() * nb as f64) as usize % nb;
            fold[b] += v;
        }
        let max_bin = fold.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
        if !max_bin.is_finite() || max_bin <= 0.0 {
            return 0.0;
        }
        let chosen_bin = (phase / beat).rem_euclid(1.0) * nb as f64;
        let half_pos = (chosen_bin + nb as f64 / 2.0).rem_euclid(nb as f64);
        let center = half_pos.round() as isize;
        let mut half_val = f64::NEG_INFINITY;
        for d in -1..=1 {
            let idx = (center + d).rem_euclid(nb as isize) as usize;
            if fold[idx] > half_val {
                half_val = fold[idx];
            }
        }
        (half_val / max_bin).max(0.0)
    };

    let mut best: Option<(f64, f64, f64)> = None; // (score combiné, bpm, phase)
    for bp in candidates {
        let mut local = (f64::NEG_INFINITY, bp);
        let lo = (bp - 0.2).max(55.0);
        let hi = (bp + 0.2).min(180.0);
        let mut x = lo;
        while x <= hi {
            let s = exact_weighted(x);
            if s > local.0 {
                local = (s, x);
            }
            x += 0.02;
        }
        let center = local.1;
        let lo = (center - 0.02).max(55.0);
        let hi = (center + 0.02).min(180.0);
        let mut x = lo;
        while x <= hi {
            let s = exact_weighted(x);
            if s > local.0 {
                local = (s, x);
            }
            x += 0.002;
        }
        if !local.0.is_finite() {
            continue;
        }
        let (comb, phase) = comb_for(local.1);
        // le peigne temporel prime pour tomber sur les attaques, le score
        // cohérent départage les grilles qui attrapent autant de pics mais
        // dont une n'est pas le pouls (T-Rex 118,75 vs 126,65)
        let comb_w = if comb > 0.0 { comb } else { 1e-6 };
        let combined = local.0 * comb_w;
        if best.map_or(true, |b| combined > b.0) {
            best = Some((combined, local.1, phase));
        }
    }
    let (_, mut out, _) = best?;
    while out < 60.0 {
        out *= 2.0;
    }
    while out > 180.0 {
        out /= 2.0;
    }
    // tempo estimé à la moitié : sous 90 BPM, si le demi-temps porte une
    // attaque presque aussi forte que le temps (onset brut replié ≥ 75 % du
    // pic), la musique bat en réalité au double (vécu Banjo-Tooie : Klungo
    // 65 → 130, Opening 67,5 → 135 / 29 mesures, Ordnance Storage 62,5 →
    // 125, Clockwork Kazooie 72,5 → 145, Honey B.'s Hive 65 → 130 ; Fossil
    // Canyon reste à 62 car son demi-temps plafonne à ~68 %, et les tempos
    // ≥ 90 ne sont pas touchés). Le score cohérent préférait déjà le double
    // dans ces cas mais l'ancre ±8 % l'empêchait.
    if out < 90.0 {
        let (mx, phase) = comb_for(out);
        if mx > 0.0 {
            let half_raw = raw_half_ratio(out, phase);
            if half_raw >= 0.75 {
                out *= 2.0;
            }
        }
    }
    // cale le tempo sur un nombre entier de mesures 4/4 de la boucle, mais
    // seulement si la boucle tombe vraiment sur une mesure entière (tolérance
    // 0,03 mesure ; l'ancienne tolérance de 2 % des mesures tordait Fossil
    // Field de 164,0 à 163,57 BPM pour 115 mesures au lieu de 116) et si le
    // score cohérent ne se dégrade pas
    let bars = duration * out / 240.0;
    if bars >= 0.5 {
        let k = bars.round();
        if k >= 1.0 && (bars - k).abs() <= 0.03 {
            let snapped = k * 240.0 / duration;
            if (55.0..=185.0).contains(&snapped) {
                let s_raw = exact_score(out);
                let s_snap = exact_score(snapped);
                if s_snap >= s_raw * 0.97 {
                    out = snapped;
                }
            }
        }
    }
    let (_, phase) = comb_for(out);
    Some(Tempo { bpm: out, phase })
}

#[derive(Clone, Copy, Default)]
struct Complex {
    re: f64,
    im: f64,
}

/// FFT radix-2 en place (signe `e^{-i...}`, comme la DFT de `estimate`).
fn fft(buf: &mut [Complex]) {
    let n = buf.len();
    debug_assert!(n.is_power_of_two());
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            buf.swap(i, j);
        }
    }
    let mut len = 2usize;
    while len <= n {
        let ang = -2.0 * PI / len as f64;
        let wlen = (ang.cos(), ang.sin());
        let mut i = 0usize;
        while i < n {
            let mut w = (1.0f64, 0.0f64);
            for j in 0..len / 2 {
                let u = buf[i + j];
                let v = buf[i + j + len / 2];
                let vr = v.re * w.0 - v.im * w.1;
                let vi = v.re * w.1 + v.im * w.0;
                buf[i + j] = Complex {
                    re: u.re + vr,
                    im: u.im + vi,
                };
                buf[i + j + len / 2] = Complex {
                    re: u.re - vr,
                    im: u.im - vi,
                };
                let nw = (
                    w.0 * wlen.0 - w.1 * wlen.1,
                    w.0 * wlen.1 + w.1 * wlen.0,
                );
                w = nw;
            }
            i += len;
        }
        len <<= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Train de clics à 120 BPM : le tempo doit être retrouvé à quelques BPM.
    #[test]
    fn tempo_sur_clics_a_120() {
        let rate = 44_100u32;
        let mut pcm = vec![0.0f32; rate as usize * 4];
        let step = rate as usize / 2; // 0,5 s
        for k in 0..8usize {
            let start = k * step;
            for i in 0..2000usize {
                if start + i >= pcm.len() {
                    break;
                }
                let t = i as f32 / rate as f32;
                pcm[start + i] =
                    (1.0 - i as f32 / 2000.0) * (t * 2.0 * std::f32::consts::PI * 1000.0).sin();
            }
        }
        let bpm = estimate(&pcm, 1, rate, 0.0, 4.0).expect("tempo");
        assert!((bpm - 120.0).abs() < 2.0, "bpm estimé {bpm}");
    }

    /// Pouls rapide (194 BPM) : replié en 97 BPM (convention 60–180), et
    /// calé sur des mesures entières quand la boucle le permet.
    #[test]
    fn tempo_rapide_replie_et_cale_sur_les_mesures() {
        let rate = 44_100u32;
        let period = (60.0 / 194.0 * rate as f64) as usize;
        // 8 mesures 4/4 à 194 BPM = 9,897 s
        let frames = (8.0 * 240.0 / 194.0 * rate as f64) as usize;
        let mut pcm = vec![0.0f32; frames];
        let mut start = 0usize;
        while start < pcm.len() {
            for i in 0..1500usize {
                if start + i >= pcm.len() {
                    break;
                }
                let t = i as f32 / rate as f32;
                pcm[start + i] = (1.0 - i as f32 / 1500.0)
                    * (t * 2.0 * std::f32::consts::PI * 900.0).sin();
            }
            start += period;
        }
        let dur = frames as f64 / rate as f64;
        let bpm = estimate(&pcm, 1, rate, 0.0, dur).expect("tempo");
        assert!((bpm - 97.0).abs() < 2.0, "bpm estimé {bpm}");
    }

    #[test]
    fn silence_sans_tempo() {
        let pcm = vec![0.0f32; 44_100 * 3];
        assert!(estimate(&pcm, 1, 44_100, 0.0, 3.0).is_none());
    }
}
