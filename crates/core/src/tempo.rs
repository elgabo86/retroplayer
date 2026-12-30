//! Estimation du tempo (BPM) à partir du PCM rendu : sert à afficher le BPM
//! de la boucle et à guider la découpe en parties (pad rythmique).

/// Estime le tempo (BPM) sur l'intervalle `[start, end]` en secondes.
///
/// Enveloppe RMS par pas de 5 ms (10 ms lissait les attaques des breakbeats
/// rapides et faisait gagner l'alias 2/3, ex. Ape Escape « Fossil Field » :
/// 109,5 au lieu de 163,6 BPM), onset = montée d'énergie en log, puis
/// autocorrélation des onsets centrés sur une période de 60–220 BPM. Un a
/// priori log-normal autour de 140 BPM départage les octaves (60/120/240) et
/// un léger bonus récompense les tempos dont la boucle tombe sur un nombre
/// entier de temps. Renvoie `None` si le signal est trop court ou sans attaque.
pub fn estimate(pcm: &[f32], channels: u16, rate: u32, start: f64, end: f64) -> Option<f64> {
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
    let mut best = (f64::NEG_INFINITY, 120.0);
    let mut bpm = 60.0;
    while bpm <= 220.0 {
        let s = weighted(bpm);
        if s > best.0 {
            best = (s, bpm);
        }
        bpm += 0.25;
    }
    if !best.0.is_finite() {
        return None;
    }
    let mut fine = best;
    let mut b = (best.1 - 0.5).max(50.0);
    let hi = (best.1 + 0.5).min(230.0);
    while b <= hi {
        let s = weighted(b);
        if s > fine.0 {
            fine = (s, b);
        }
        b += 0.01;
    }
    let mut out = fine.1;
    while out < 60.0 {
        out *= 2.0;
    }
    // convention 60–180 BPM : un pouls d'eighth-note à 194 est un tempo de
    // 97 BPM (Yoshi SNES « Underground » : boucle de 18 mesures 4/4 à 97,66)
    while out > 180.0 {
        out /= 2.0;
    }
    // cale le tempo sur un nombre entier de mesures 4/4 de la boucle : la
    // valeur brute 96,955 dérivait de 97,657 (intersection du pouls et de la
    // longueur de boucle), ce qui décalait les coupes sur la durée du morceau
    let bars = duration * out / 240.0;
    if bars >= 0.5 {
        let k = bars.round();
        if k >= 1.0 && (bars - k).abs() <= (bars * 0.02).max(0.04) {
            let snapped = k * 240.0 / duration;
            // ne caler sur les mesures que si le tempo recalé corrèle encore
            // avec les attaques : sinon on tord un vrai tempo pour faire un
            // compte de mesures rond (vécu DKR N64 « Walrus Cove » : 98,15
            // corrigé en 99,70, score d'autocorrélation 0,54 → -0,02 et
            // découpage qui dérivait d'une seconde sur la boucle)
            let s_raw = score_at(out);
            let s_snap = score_at(snapped);
            if (55.0..=185.0).contains(&snapped) && s_snap >= s_raw * 0.85 {
                out = snapped;
            }
        }
    }
    // affinage local sur une enveloppe fine (2 ms / 6 ms glissante) et somme
    // harmonique des autocorrélations (1, 2, 4, 8 temps) : l'enveloppe 5 ms
    // quantifiée et l'alias d'une subdivision faisaient dériver le tempo
    // (vécu 30/12, DKR « Player Select (Taj) » : 90,705 au lieu de 90,98 BPM,
    // les coupes glissaient progressivement d'un quart de temps sur 42 s).
    // On ne remplace le tempo que si le gain de score est net (≥ 15 %) pour
    // ne pas toucher aux valeurs déjà justes (Underground, Fossil Field…).
    if duration >= 8.0 {
        if let Some((best_bpm, best_score, current_score)) =
            harmonic_refine(pcm, channels, rate, start, end, out)
        {
            if best_score >= current_score * 1.15 && (best_bpm - out).abs() > 0.02 {
                out = best_bpm;
            }
        }
    }
    Some(out)
}

/// Affinage local du tempo autour de `around` (BPM) : enveloppe RMS glissante
/// 6 ms au pas de 2 ms, onsets centrés, score = autocorrélation au temps + ½
/// à 2 temps + ¼ à 4 temps + ⅛ à 8 temps (somme harmonique). Renvoie
/// `(bpm, score_au_bpm, score_autour)`.
fn harmonic_refine(
    pcm: &[f32],
    channels: u16,
    rate: u32,
    start: f64,
    end: f64,
    around: f64,
) -> Option<(f64, f64, f64)> {
    let ch = channels.max(1) as usize;
    let rate_f = rate as f64;
    if rate == 0 || ch == 0 {
        return None;
    }
    let frames = pcm.len() / ch;
    let f0 = ((start.max(0.0) * rate_f).round() as usize).min(frames);
    let f1 = ((end.max(0.0) * rate_f).round() as usize).min(frames);
    if f1 <= f0 {
        return None;
    }
    let hop = ((rate_f * 0.002).round() as usize).max(1);
    let win = ((rate_f * 0.006).round() as usize).max(hop);
    // enveloppe glissante sans allouer tout le PCM en f64
    let mut env = Vec::with_capacity((f1 - f0) / hop + 1);
    let mut f = f0;
    while f + win <= f1 {
        let mut s = 0.0f64;
        for i in 0..win {
            let base = (f + i) * ch;
            for c in 0..ch {
                let v = pcm[base + c] as f64;
                s += v * v;
            }
        }
        env.push((s / (win * ch) as f64).sqrt());
        f += hop;
    }
    if env.len() < 50 {
        return None;
    }
    let hop_s = hop as f64 / rate_f;
    let mut onset = vec![0.0f64; env.len()];
    let mut prev = (1.0 + env[0] * 20.0).ln();
    let mut sum = 0.0;
    for i in 1..env.len() {
        let cur = (1.0 + env[i] * 20.0).ln();
        onset[i] = (cur - prev).max(0.0);
        sum += onset[i];
        prev = cur;
    }
    let mean = sum / onset.len() as f64;
    for v in &mut onset {
        *v -= mean;
    }
    let energy: f64 = onset.iter().map(|v| v * v).sum();
    if energy / onset.len() as f64 <= 1e-12 {
        return None;
    }
    let norm = energy / onset.len() as f64;
    let raw = |period_s: f64| -> f64 {
        let per = period_s / hop_s;
        if per < 2.0 || per + 1.0 >= onset.len() as f64 {
            return 0.0;
        }
        let mut acc = 0.0f64;
        let mut count = 0usize;
        let mut i = 0usize;
        while i as f64 + per + 1.0 < onset.len() as f64 {
            let j = i as f64 + per;
            let j0 = j.floor() as usize;
            let frac = j - j0 as f64;
            let b = onset[j0] * (1.0 - frac) + onset[j0 + 1] * frac;
            acc += onset[i] * b;
            count += 1;
            i += 1;
        }
        if count == 0 {
            0.0
        } else {
            acc / count as f64 / norm
        }
    };
    let max_period = onset.len() as f64 * hop_s * 0.95;
    let score = |bpm: f64| -> f64 {
        let t = 60.0 / bpm;
        let mut s = raw(t);
        let mut w = 0.5;
        for mult in [2.0, 4.0, 8.0] {
            if t * mult < max_period {
                s += w * raw(t * mult);
            }
            w *= 0.5;
        }
        s
    };
    let range = (around * 0.02).clamp(1.0, 3.0);
    let mut best = (f64::NEG_INFINITY, around);
    // grossier à 0.02 BPM puis fin à 0.002 BPM
    let mut b = (around - range).max(30.0);
    let hi = (around + range).min(220.0);
    while b <= hi {
        let s = score(b);
        if s > best.0 {
            best = (s, b);
        }
        b += 0.02;
    }
    let center = best.1;
    let mut b = (center - 0.04).max(30.0);
    let hi_fine = (center + 0.04).min(220.0);
    while b <= hi_fine {
        let s = score(b);
        if s > best.0 {
            best = (s, b);
        }
        b += 0.002;
    }
    if !best.0.is_finite() {
        return None;
    }
    Some((best.1, best.0, score(around)))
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
                pcm[start + i] = (1.0 - i as f32 / 2000.0) * (t * 2.0 * std::f32::consts::PI * 1000.0).sin();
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
