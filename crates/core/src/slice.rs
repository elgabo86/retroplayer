//! Découpe automatique d'une boucle en tranches (pads) sur les attaques
//! détectées dans le PCM, à la manière d'un slicer de sample (Fruity Slicer /
//! Serato Sample) : enveloppe RMS 10 ms, onset = montée d'énergie en log, pics
//! au-dessus du seuil et espacés d'au moins 120 ms.

/// Bornes de tranches dans `[start, end]` (secondes), toujours croissantes,
/// commençant à `start` et finissant à `end`. Renvoie vide si le signal est
/// trop court ou sans attaque exploitable.
pub fn detect_slices(
    pcm: &[f32],
    channels: u16,
    rate: u32,
    start: f64,
    end: f64,
    max_slices: usize,
) -> Vec<f64> {
    let ch = channels.max(1) as usize;
    let rate_f = rate as f64;
    if rate == 0 || ch == 0 || max_slices < 2 {
        return Vec::new();
    }
    let frames = pcm.len() / ch;
    let f0 = ((start.max(0.0) * rate_f).round() as usize).min(frames);
    let f1 = ((end.max(0.0) * rate_f).round() as usize).min(frames);
    let len_s = (f1.saturating_sub(f0)) as f64 / rate_f;
    if len_s < 0.25 {
        return Vec::new();
    }
    let hop = ((rate_f * 0.010).round() as usize).max(1);
    let hop_s = hop as f64 / rate_f;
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
    if env.len() < 16 {
        return Vec::new();
    }
    let mut onset = vec![0.0f64; env.len()];
    let mut prev = (1.0 + env[0] * 20.0).ln();
    for i in 1..env.len() {
        let cur = (1.0 + env[i] * 20.0).ln();
        onset[i] = (cur - prev).max(0.0);
        prev = cur;
    }
    // lissage 3 points pour éviter deux pics sur une même attaque
    let smooth: Vec<f64> = (0..onset.len())
        .map(|i| {
            let a = onset[i.saturating_sub(1)];
            let b = onset[i];
            let c = onset.get(i + 1).copied().unwrap_or(0.0);
            (a + b + c) / 3.0
        })
        .collect();
    let n = smooth.len() as f64;
    let mean = smooth.iter().sum::<f64>() / n;
    let var = smooth
        .iter()
        .map(|v| (v - mean) * (v - mean))
        .sum::<f64>()
        / n;
    let std = var.sqrt();
    if std <= 1e-9 {
        return Vec::new();
    }
    let threshold = mean + 1.2 * std;
    let min_gap = ((0.12 / hop_s).round() as usize).max(2);
    let mut peaks: Vec<(usize, f64)> = Vec::new();
    for i in 2..smooth.len().saturating_sub(1) {
        if smooth[i] < threshold {
            continue;
        }
        if smooth[i] >= smooth[i - 1] && smooth[i] >= smooth[i + 1] {
            peaks.push((i, smooth[i]));
        }
    }
    // les plus fortes d'abord, en respectant l'écart minimal
    peaks.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut kept: Vec<usize> = Vec::new();
    for (idx, _) in peaks {
        if kept.len() + 2 >= max_slices {
            break;
        }
        if kept.iter().all(|k| k.abs_diff(idx) >= min_gap) {
            kept.push(idx);
        }
    }
    if kept.is_empty() {
        return Vec::new();
    }
    kept.sort_unstable();
    // bornes en secondes (relatives à la piste)
    let mut bounds: Vec<f64> = Vec::with_capacity(kept.len() + 2);
    bounds.push(start);
    for idx in kept {
        let t = start + idx as f64 * hop_s;
        // pas de tranche plus courte que 40 ms ni collée à la fin
        if t > *bounds.last().unwrap_or(&start) + 0.04 && t < end - 0.04 {
            bounds.push(t);
        }
    }
    bounds.push(end);
    if bounds.len() >= 3 {
        bounds
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trois attaques à 0, 0.5 et 1.0 s dans une boucle de 1,5 s : la découpe
    /// auto doit poser des bornes près de ces attaques.
    #[test]
    fn detection_des_attaques() {
        let rate = 44_100u32;
        let mut pcm = vec![0.0f32; (rate as usize * 3) / 2];
        for t in [0.0f32, 0.5, 1.0] {
            let start = (t * rate as f32) as usize;
            for i in 0..2000usize {
                if start + i >= pcm.len() {
                    break;
                }
                let env = (1.0 - i as f32 / 2000.0).powi(2);
                pcm[start + i] =
                    env * (i as f32 * 0.4).sin();
            }
        }
        let b = detect_slices(&pcm, 1, rate, 0.0, 1.5, 16);
        assert!(b.len() >= 3, "bornes : {b:?}");
        assert_eq!(b[0], 0.0);
        assert!((*b.last().unwrap() - 1.5).abs() < 1e-9);
        assert!(
            b.iter().any(|t| (*t - 0.5).abs() < 0.06),
            "attaque de 0,5 s manquée : {b:?}"
        );
        assert!(
            b.iter().any(|t| (*t - 1.0).abs() < 0.06),
            "attaque de 1,0 s manquée : {b:?}"
        );
    }

    #[test]
    fn silence_sans_decoupe() {
        let pcm = vec![0.0f32; 44_100 * 2];
        assert!(detect_slices(&pcm, 1, 44_100, 0.0, 2.0, 16).is_empty());
    }
}
