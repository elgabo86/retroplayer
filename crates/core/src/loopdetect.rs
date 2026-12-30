//! Détection de la boucle d'un rendu audio.
//!
//! Certains rips (PSF) ne donnent que la durée totale (`length`), que zxtune
//! remplit en rejouant la séquence : la durée du tag n'est donc pas la période
//! de boucle. Boucler sur `length` rejoue la même partie (vécu 20/11, Ape
//! Escape « Dark Ruins » : `length=6:02` = 2 × 3:00.73) ou coupe en plein
//! milieu (vécu 20/11, « Western Land » : `length=2:43` = intro 54 s + 1,7 × 64 s).
//!
//! Méthode : enveloppe RMS du rendu (50 ms) et, pour chaque décalage, moyenne
//! des corrélations par fenêtre sur toute la piste (robuste à une intro qu'un
//! seul tour contient). Les vrais tours se répètent à l'échantillon près → on
//! affine la période sur le signal décimé. Le point de reprise est le premier
//! endroit dont le contenu se retrouve une période plus loin : il saute le
//! silence d'entrée (vécu « Stage Select » : 218 ms de blanc à chaque tour) et
//! l'intro éventuelle.

/// Boucle trouvée dans un rendu.
pub struct Estimate {
    /// Début de la boucle (fin du silence ou de l'intro).
    pub start: f64,
    /// Période en secondes.
    pub period: f64,
    /// Nombre de tours contenus dans le rendu.
    pub passes: u32,
}

impl Estimate {
    pub fn window(&self) -> (f64, f64) {
        (self.start, self.start + self.period)
    }
}

/// Cherche la boucle d'un rendu de `total` secondes, s'il en contient une.
/// `None` = aucune répétition nette (le morceau ne boucle pas).
pub fn detect(pcm: &[f32], channels: u16, rate: u32, total: f64) -> Option<Estimate> {
    detect_with_score(pcm, channels, rate, total, 0.80)
}

/// Comme `detect`, avec un seuil de corrélation fine réglable : les rendus
/// USF N64 (synthèse qui varie légèrement d'une passe à l'autre) plafonnent
/// autour de 0,75 sur une vraie boucle (vécu 30/12 : Kirby 64 « Boss »).
pub fn detect_with_score(
    pcm: &[f32],
    channels: u16,
    rate: u32,
    total: f64,
    min_refine_score: f64,
) -> Option<Estimate> {
    let ch = channels.max(1) as usize;
    if total < 10.0 || pcm.len() < ch * rate as usize / 2 {
        return None;
    }

    // enveloppe RMS par tranches de 50 ms
    let hop = ((rate as f64 * 0.05) as usize).max(1) * ch;
    let env: Vec<f64> = pcm
        .chunks_exact(hop)
        .map(|blk| {
            let s: f64 = blk.iter().map(|v| (*v as f64) * (*v as f64)).sum();
            (s / blk.len() as f64).sqrt()
        })
        .collect();
    if env.len() < 64 {
        return None;
    }
    let hop_s = hop as f64 / (rate as f64 * channels.max(1) as f64);

    // 1) score de chaque décalage (pas de 50 ms : une grille plus grossière
    //    rate le pic quand la période est courte) : fraction des positions où
    //    le contenu se répète une période plus loin
    let m = (2.0 / hop_s).max(4.0) as usize;
    let posstep = if total < 60.0 {
        ((0.5 / hop_s) as usize).max(1)
    } else {
        ((1.0 / hop_s) as usize).max(1)
    };
    let mut scores: Vec<(f64, f64)> = Vec::new(); // (période, score)
    let mut best = (f64::NEG_INFINITY, 0.0);
    let mut lag = ((4.0 / hop_s) as usize).max(1);
    while lag + m < env.len() {
        let (mut good, mut n) = (0usize, 0usize);
        let mut i = 0usize;
        while i + lag + m <= env.len() {
            if corr_slice(&env[i..i + m], &env[i + lag..i + lag + m]) >= 0.85 {
                good += 1;
            }
            n += 1;
            i += posstep;
        }
        if n >= 8 {
            let score = good as f64 / n as f64;
            let period = lag as f64 * hop_s;
            scores.push((period, score));
            if score > best.0 {
                best = (score, period);
            }
        }
        lag += 1;
    }
    if best.0 < 0.20 {
        return None;
    }

    // 2) candidats à qualité comparable, du plus court au plus long (boucler
    //    sur deux tours ferait réentendre la même partie)
    // un rip PSF découpe en quelques tours ; un « passage » qui revient des
    // dizaines de fois est un motif, pas la boucle du morceau
    let plausible: Vec<(f64, f64)> = scores
        .iter()
        .copied()
        .filter(|(p, _)| total / *p <= 8.0)
        .collect();
    let top = plausible.iter().map(|c| c.1).fold(0.0f64, f64::max);
    if top < 0.20 {
        return None;
    }
    let mut cands: Vec<(f64, f64)> = plausible
        .into_iter()
        .filter(|(_, s)| *s >= top - 0.03)
        .collect();
    cands.sort_by(|a, b| a.0.total_cmp(&b.0));
    // un pic d'enveloppe s'étale sur plusieurs pas : on garde le meilleur de
    // chaque groupe, du plus court décalage au plus long
    let mut picked: Vec<(f64, f64)> = Vec::new();
    for (p, s) in cands {
        match picked.last_mut() {
            Some(last) if (p - last.0).abs() <= 0.75 => {
                if s > last.1 {
                    *last = (p, s);
                }
            }
            _ => picked.push((p, s)),
        }
        if picked.len() >= 6 {
            break;
        }
    }

    // 3) affinage de la période sur l'enveloppe fine (5 ms) : un rendu SPC
    //    n'est pas identique à l'échantillon près d'un tour à l'autre (le
    //    rééchantillonnage 32 kHz → 44,1 kHz décale la phase) → corréler la
    //    waveform échouait et retenait un alias (vécu 30/12 « Underground » :
    //    44,044 s au lieu de 44,239 s, d'où un curseur qui bouclait trop tôt).
    let fine_hop = ((rate as f64 * 0.005) as usize).max(1);
    let fine_env: Vec<f64> = pcm
        .chunks_exact(fine_hop * ch)
        .map(|blk| {
            let s: f64 = blk.iter().map(|v| (*v as f64) * (*v as f64)).sum();
            (s / blk.len() as f64).sqrt()
        })
        .collect();
    if fine_env.len() < 64 {
        return None;
    }
    let fine_hop_s = fine_hop as f64 / rate as f64;
    let dec = ((rate as usize) / 8000).max(1);
    let mono: Vec<f32> = pcm
        .chunks_exact(dec * ch)
        .map(|blk| blk.iter().sum::<f32>() / blk.len() as f32)
        .collect();
    let mrate = rate as f64 / dec as f64;

    let mut chosen: Option<(f64, f64)> = None; // (période, score)
    for (p, _) in &picked {
        let Some((refined, score)) = refine_env(&fine_env, fine_hop_s, *p) else {
            continue;
        };
        if score < min_refine_score {
            continue;
        }
        // à qualité comparable on garde la période la plus courte : boucler
        // sur deux tours ferait réentendre la même partie
        if chosen.as_ref().map_or(true, |c| score > c.1 + 0.02) {
            chosen = Some((refined, score));
        }
    }
    let (mut period, _) = chosen?;
    // période affinée au millième : l'enveloppe 5 ms quantifie à ±2,5 ms, ce
    // qui décale la couture d'export et accumule un drift visuel en boucle.
    if let Some(fine) = refine_period_fine(pcm, ch, rate, period) {
        period = fine;
    }

    // 4) point de reprise, recalculé avec la période affinée
    let mut start = find_start(&env, hop_s, &mono, mrate, period);

    // 5) recalage local de la couture : la période globale reste à quelques ms
    //    près (un rendu PSF n'est pas reproductible d'un tour à l'autre), et
    //    c'est à la couture que ça s'entend. On compare une fenêtre courte
    //    autour du début de boucle et une période plus loin — court, sinon la
    //    réverbération noie la comparaison.
    let seam = (0.25 * mrate) as usize;
    let i = (start * mrate) as usize;
    if seam > 64 && i + seam < mono.len() {
        let j0 = ((start + period) * mrate) as usize;
        let mut best_d = 0.0;
        let mut best_c = if j0 + seam < mono.len() {
            sample_corr(&mono[i..i + seam], &mono[j0..j0 + seam])
        } else {
            0.0
        };
        let mut k = -0.030 * mrate;
        while k <= 0.030 * mrate {
            let j = (start + period) * mrate + k;
            if j < 0.0 {
                k += 1.0;
                continue;
            }
            let j = j as usize;
            if j + seam < mono.len() {
                let c = sample_corr(&mono[i..i + seam], &mono[j..j + seam]);
                if c > best_c {
                    best_c = c;
                    best_d = k / mrate;
                }
            }
            k += 1.0;
        }
        // le recadrage ne vaut que s'il améliore nettement la couture
        if best_c >= 0.5 && best_d.abs() > 1.0 / mrate {
            period += best_d;
            start = find_start(&env, hop_s, &mono, mrate, period);
        }
    }
    // 4b) frontière fine de l'intro sur l'enveloppe 5 ms, APRÈS le recalage de
    // couture (sinon find_start grossier l'écrase) : la corrélation par fenêtre
    // de 2 s anticipe la fin de l'intro (vécu « Underground » : 1,75 s au lieu
    // de ~2,45 s → l'export de boucle reprenait un morceau d'intro).
    if let Some(refined) = refine_start_env(&fine_env, fine_hop_s, period, start) {
        let silence = leading_silence(&env, hop_s, &mono, mrate);
        start = refined.max(silence);
    }
    // 4c) USF N64 (seuil relâché) : l'enveloppe RMS confond une intro au même
    // motif rythmique avec le début de la boucle (vécu 30/12, DKR « Frosty
    // Village » : start 1,137 s au lieu de ~22 s → la fin de la boucle
    // manquait dans le pad). On recale la période et le point de reprise sur
    // la forme d'onde décimée : là où le contenu se répète vraiment à
    // l'échantillon près après une période.
    if min_refine_score < 0.75 {
        let (p2, s2) = waveform_fix(pcm, ch, rate, total, period, start);
        period = p2;
        start = s2;
    }
    let passes = ((total - start) / period).round().max(0.0) as u32;
    if period < 4.0 || start + period > total + 0.05 {
        return None;
    }
    Some(Estimate {
        start,
        period,
        passes: passes.max(2),
    })
}

/// Corrélation normalisée de deux tranches.
fn corr_slice(x: &[f64], y: &[f64]) -> f64 {
    let m = x.len().min(y.len());
    if m < 4 {
        return 0.0;
    }
    let (x, y) = (&x[..m], &y[..m]);
    let mx = x.iter().sum::<f64>() / m as f64;
    let my = y.iter().sum::<f64>() / m as f64;
    let (mut num, mut ex, mut ey) = (0.0f64, 0.0f64, 0.0f64);
    for (p, q) in x.iter().zip(y.iter()) {
        let dp = p - mx;
        let dq = q - my;
        num += dp * dq;
        ex += dp * dp;
        ey += dq * dq;
    }
    if ex <= 1e-12 || ey <= 1e-12 {
        return 0.0;
    }
    num / (ex.sqrt() * ey.sqrt())
}

/// Corrélation (Pearson) de deux tranches de `mono`. Sans le retrait des
/// moyennes, une composante continue ou un bourdon domine le score et le pic
/// de période devient invisible (vécu 20/11 : score 0,43 partout, détection
/// rejetée sur « Stage Select » et « Dark Ruins »).
fn sample_corr(x: &[f32], y: &[f32]) -> f64 {
    let m = x.len().min(y.len());
    if m < 4 {
        return 0.0;
    }
    let (x, y) = (&x[..m], &y[..m]);
    let mx = x.iter().map(|v| *v as f64).sum::<f64>() / m as f64;
    let my = y.iter().map(|v| *v as f64).sum::<f64>() / m as f64;
    let (mut num, mut ex, mut ey) = (0.0f64, 0.0f64, 0.0f64);
    for (p, q) in x.iter().zip(y.iter()) {
        let dp = *p as f64 - mx;
        let dq = *q as f64 - my;
        num += dp * dq;
        ex += dp * dp;
        ey += dq * dq;
    }
    if ex <= 1e-12 || ey <= 1e-12 {
        return 0.0;
    }
    num / (ex.sqrt() * ey.sqrt())
}

/// Affine la période sur l'enveloppe RMS fine (5 ms).
///
/// Balayage grossier (±0,6 s autour du candidat) puis fin au pas d'enveloppe.
/// Le score d'un décalage est le **maximum** des corrélations par fenêtre de
/// 6 s : une intro longue (Western Land, 52 s sur 163 s) laisse moins de la
/// moitié des fenêtres dans la boucle, une moyenne/ médiane les noie. Un
/// mauvais décalage plafonne autour de 0,5, la vraie période dépasse 0,9.
fn refine_env(env: &[f64], hop_s: f64, approx: f64) -> Option<(f64, f64)> {
    let win = ((6.0 / hop_s) as usize).max(16);
    if env.len() < win + 16 {
        return None;
    }
    let step = (win / 2).max(1);
    let lo = (((approx - 0.6).max(0.5)) / hop_s).round().max(1.0) as usize;
    let hi = ((approx + 0.6) / hop_s).round() as usize;
    let score_at = |lag: usize| -> f64 {
        if lag + win > env.len() {
            return f64::NEG_INFINITY;
        }
        let mut best = 0.0f64;
        let mut i = 0usize;
        while i + lag + win <= env.len() {
            let c = corr_slice(&env[i..i + win], &env[i + lag..i + lag + win]);
            if c > best {
                best = c;
            }
            i += step;
        }
        best
    };
    let mut best = (f64::NEG_INFINITY, 0usize);
    let mut lag = lo;
    while lag <= hi {
        let s = score_at(lag);
        if s > best.0 {
            best = (s, lag);
        }
        lag += 2;
    }
    if !best.0.is_finite() {
        return None;
    }
    let center = best.1;
    let from = center.saturating_sub(2).max(lo);
    let to = (center + 2).min(hi);
    let mut fine = (f64::NEG_INFINITY, center);
    for lag in from..=to {
        let s = score_at(lag);
        if s > fine.0 {
            fine = (s, lag);
        }
    }
    if !fine.0.is_finite() {
        return None;
    }
    Some((fine.1 as f64 * hop_s, fine.0))
}

/// Affinage de la période sur une enveloppe 1 ms (fenêtre 2 s, pas 1 ms).
fn refine_period_fine(pcm: &[f32], ch: usize, rate: u32, approx: f64) -> Option<f64> {
    let hop = ((rate as f64 * 0.001) as usize).max(1);
    let hop_s = hop as f64 / rate as f64;
    let env: Vec<f64> = pcm
        .chunks_exact(hop * ch)
        .map(|blk| {
            let s: f64 = blk.iter().map(|v| (*v as f64) * (*v as f64)).sum();
            (s / blk.len() as f64).sqrt()
        })
        .collect();
    let win = ((2.0 / hop_s) as usize).max(16);
    if env.len() < win + 16 {
        return None;
    }
    let step = (win / 2).max(1);
    let center = (approx / hop_s).round() as usize;
    let from = center.saturating_sub(10);
    let to = center + 10;
    let mut best = (f64::NEG_INFINITY, center);
    for lag in from..=to {
        if lag + win > env.len() {
            break;
        }
        let mut score = 0.0f64;
        let mut i = 0usize;
        while i + lag + win <= env.len() {
            let c = corr_slice(&env[i..i + win], &env[i + lag..i + lag + win]);
            if c > score {
                score = c;
            }
            i += step;
        }
        if score > best.0 {
            best = (score, lag);
        }
    }
    if best.0.is_finite() && best.0 > 0.3 {
        Some(best.1 as f64 * hop_s)
    } else {
        None
    }
}

/// Point de reprise précis : premier instant où l'enveloppe 5 ms reste égale
/// à celle d'une période plus loin pendant au moins 1 s (écart relatif moyen
/// sous 20 %). Une fenêtre de corrélation de 2 s anticipe la fin de l'intro,
/// celle-ci est repérée à ~50 ms près.
fn refine_start_env(env: &[f64], hop_s: f64, period: f64, rough: f64) -> Option<f64> {
    let lag = (period / hop_s).round() as usize;
    let span = (0.1 / hop_s) as usize; // 100 ms
    if lag + span >= env.len() || env.len() < 64 {
        return None;
    }
    // sommes préfixes pour les moyennes glissantes
    let mut prefix = vec![0.0f64; env.len() + 1];
    for (i, v) in env.iter().enumerate() {
        prefix[i + 1] = prefix[i] + v;
    }
    let mean = |a: usize, n: usize| -> f64 { (prefix[a + n] - prefix[a]) / n as f64 };
    let n = env.len() - lag - span;
    if n < 8 {
        return None;
    }
    let mut rdiff = vec![0.0f32; n];
    for i in 0..n {
        let a = mean(i, span);
        let b = mean(i + lag, span);
        rdiff[i] = if a + b < 1e-4 {
            0.0
        } else {
            ((a - b).abs() / (a + b)) as f32
        };
    }
    // premier point dont les 1 s suivantes restent sous le seuil
    let sustain = ((1.0 / hop_s) as usize).max(4);
    let threshold = 0.20f32;
    if sustain >= n {
        return None;
    }
    for i in 0..=n - sustain {
        if rdiff[i..i + sustain].iter().all(|v| *v <= threshold) {
            let t = i as f64 * hop_s;
            // garde-fou : ne pas dériver à plus de 3 s du point grossier
            if (t - rough).abs() <= 3.0 {
                return Some(t.max(0.0));
            }
            // sinon continuer à chercher une transition proche
        }
    }
    None
}

/// Point de reprise. Deux cas : un silence d'entrée que zxtune ne rejoue pas,
/// ou une intro franche suivie d'une partie franchement répétée. En l'absence
/// de transition nette on ne coupe rien : mieux vaut rejouer un peu d'intro que
/// décaler une boucle au hasard (vécu 20/11, « Dark Ruins » : rendu PSF qui
/// varie à l'échantillon près, aucune frontière fiable avant 2,7 s).
fn find_start(env: &[f64], hop_s: f64, mono: &[f32], mrate: f64, period: f64) -> f64 {
    let silence = leading_silence(env, hop_s, mono, mrate);

    let win = (2.0 / hop_s).max(4.0) as usize;
    let lag = (period / hop_s).round() as usize;
    let step = ((0.25 / hop_s) as usize).max(1);
    if lag == 0 || lag + win >= env.len() {
        return silence;
    }
    // corrélation par position sur la piste
    let mut curve: Vec<f64> = Vec::new();
    let mut i = 0usize;
    while i + lag + win <= env.len() {
        curve.push(corr_slice(&env[i..i + win], &env[i + lag..i + lag + win]));
        i += step;
    }
    // 8 s de contenu franchement répété après une zone qui ne l'est pas.
    // Le seuil de zone « avant » s'applique à tout le préfixe (pas seulement
    // aux 8 s précédentes) : une intro courte de 2 s (vécu 30/12 « Underground »
    // à 2 s) était invisible avec l'ancienne fenêtre fixe de 8 s.
    let need = ((8.0 / hop_s) as usize / step).max(4);
    if curve.len() < need * 2 {
        let need = (curve.len() / 2).max(4);
        if curve.len() < need * 2 {
            return silence;
        }
        for k in 1..=curve.len().saturating_sub(need) {
            let after = curve[k..k + need].iter().sum::<f64>() / need as f64;
            if after < 0.85 {
                continue;
            }
            let before = &curve[..k];
            let mean = if before.is_empty() {
                0.0
            } else {
                before.iter().sum::<f64>() / before.len() as f64
            };
            if mean < 0.60 {
                let mut kk = k;
                while kk + 1 < curve.len() && curve[kk] < 0.85 {
                    kk += 1;
                }
                return silence.max(kk as f64 * step as f64 * hop_s);
            }
        }
        return silence;
    }
    for k in 1..=curve.len().saturating_sub(need) {
        let after = curve[k..k + need].iter().sum::<f64>() / need as f64;
        if after < 0.85 {
            continue;
        }
        let before = if k >= need {
            &curve[k - need..k]
        } else {
            &curve[..k]
        };
        let mean = before.iter().sum::<f64>() / before.len().max(1) as f64;
        if mean < 0.60 {
            let mut kk = k;
            while kk + 1 < curve.len() && curve[kk] < 0.85 {
                kk += 1;
            }
            return silence.max(kk as f64 * step as f64 * hop_s);
        }
    }
    silence
}

/// Silence d'entrée à sauter : renvoie 0 s'il n'y en a pas.
fn leading_silence(env: &[f64], hop_s: f64, mono: &[f32], mrate: f64) -> f64 {
    let peak = env.iter().cloned().fold(0.0f64, f64::max);
    if peak <= 0.0 {
        return 0.0;
    }
    let thr = peak * 0.02;
    let Some(idx) = env.iter().position(|v| *v >= thr) else {
        return 0.0;
    };
    let rough = idx as f64 * hop_s;
    // un silence de plus de 5 s n'est pas un délai de séquence : on n'y touche pas
    if rough < 0.04 || rough > 5.0 {
        return 0.0;
    }
    // affinage à 1 ms sur le signal décimé (fenêtre RMS de 10 ms)
    let win = ((0.01 * mrate) as usize).max(16);
    let from = (((rough - 0.10).max(0.0)) * mrate) as usize;
    let to = (((rough + 0.10) * mrate) as usize).min(mono.len().saturating_sub(win));
    let mut i = from;
    while i < to {
        let seg = &mono[i..i + win];
        let rms = (seg.iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>() / seg.len() as f64)
            .sqrt();
        if rms >= thr {
            // on garde l'attaque : 5 ms avant le premier dépassement
            return ((i as f64 / mrate) - 0.005).max(0.0);
        }
        i += 1;
    }
    rough
}

/// Corrélation de deux tranches de `mono` avec décalage relatif `shift`
/// (échantillons de `b` par rapport à `a`), moyennes retirées.
fn corr_shift(a: &[f32], b: &[f32], shift: isize) -> f64 {
    let n = a.len().min(b.len());
    let (i0, j0, m) = if shift >= 0 {
        (0usize, shift as usize, n.saturating_sub(shift as usize))
    } else {
        ((-shift) as usize, 0usize, n.saturating_sub((-shift) as usize))
    };
    if m < 64 {
        return 0.0;
    }
    let x = &a[i0..i0 + m];
    let y = &b[j0..j0 + m];
    let mx = x.iter().map(|v| *v as f64).sum::<f64>() / m as f64;
    let my = y.iter().map(|v| *v as f64).sum::<f64>() / m as f64;
    let (mut num, mut ea, mut eb) = (0.0f64, 0.0f64, 0.0f64);
    for i in 0..m {
        let dx = x[i] as f64 - mx;
        let dy = y[i] as f64 - my;
        num += dx * dy;
        ea += dx * dx;
        eb += dy * dy;
    }
    if ea < 1e-12 || eb < 1e-12 {
        0.0
    } else {
        num / (ea * eb).sqrt()
    }
}

/// Meilleure corrélation waveform dans `±max_shift` (grossier au pas de 4
/// échantillons puis fin au pas de 1).
fn best_shift_corr(a: &[f32], b: &[f32], max_shift: isize) -> (f64, isize) {
    let mut best = (-2.0f64, 0isize);
    let mut sh = -max_shift;
    while sh <= max_shift {
        let c = corr_shift(a, b, sh);
        if c > best.0 {
            best = (c, sh);
        }
        sh += 4;
    }
    let center = best.1;
    for sh in (center - 4).max(-max_shift)..=(center + 4).min(max_shift) {
        let c = corr_shift(a, b, sh);
        if c > best.0 {
            best = (c, sh);
        }
    }
    best
}

/// Recale période et début de boucle sur la forme d'onde (rendus USF N64) :
/// 1) la période est corrigée par le décalage médian des fenêtres qui
///    corrèlent fort (la quantification à 1 ms de l'enveloppe laisse passer
///    ~10 ms sur 56 s, soit un écart audible à la couture et des coupes
///    décalées) ; 2) le début est cherché là où la corrélation à l'échantillon
///    près devient franchement soutenue, au lieu de se fier à la seule
///    enveloppe RMS (qui confond une intro au même motif rythmique).
fn waveform_fix(
    pcm: &[f32],
    channels: usize,
    rate: u32,
    total: f64,
    period: f64,
    start: f64,
) -> (f64, f64) {
    let dec = ((rate as usize) / 2205).max(1);
    let mrate = rate as f64 / dec as f64;
    let mono: Vec<f32> = pcm
        .chunks_exact(dec * channels)
        .map(|blk| blk.iter().sum::<f32>() / blk.len() as f32)
        .collect();
    if mono.len() < (mrate * 4.0) as usize {
        return (period, start);
    }
    let win = ((mrate * 0.5) as usize).max(64);
    let max_sh = (mrate * 0.04) as isize;
    if total - period <= 0.5 {
        return (period, start);
    }
    // 1) période : décalage médian des fenêtres qui corrèlent fort
    let mut shifts: Vec<isize> = Vec::new();
    let mut t = 0.0;
    while t + period + 0.5 <= total - 0.01 {
        let i = (t * mrate) as usize;
        let j = ((t + period) * mrate) as usize;
        if j + win > mono.len() {
            break;
        }
        let (c, sh) = best_shift_corr(&mono[i..i + win], &mono[j..j + win], max_sh);
        if c >= 0.80 {
            shifts.push(sh);
        }
        t += 0.25;
    }
    let mut period = period;
    if shifts.len() >= 8 {
        shifts.sort_unstable();
        let med = shifts[shifts.len() / 2];
        let q1 = shifts[shifts.len() / 4];
        let q3 = shifts[(shifts.len() * 3) / 4];
        if (q3 - q1).abs() <= 12 && med != 0 {
            period += med as f64 / mrate;
        }
    }
    // 2) courbe de corrélation à la période corrigée (petit décalage résiduel)
    let mut curve: Vec<(f64, f64)> = Vec::new();
    let mut t = 0.0;
    while t + period + 0.5 <= total - 0.01 {
        let i = (t * mrate) as usize;
        let j = ((t + period) * mrate) as usize;
        if j + win > mono.len() {
            break;
        }
        let (c, _) = best_shift_corr(&mono[i..i + win], &mono[j..j + win], 6);
        curve.push((t, c));
        t += 0.25;
    }
    if curve.len() < 8 {
        return (period, start);
    }
    // région soutenue : 4 s de moyenne >= 0,80 sans creux sous 0,55.
    // Les rendus N64 qui varient entre passes (Kirby « Boss ») ont des pics
    // isolés mais pas 4 s pleines : ils gardent le début trouvé sur l'enveloppe.
    let frames4 = 16usize;
    let mut region_start: Option<f64> = None;
    for k in 0..curve.len().saturating_sub(frames4) {
        let slice = &curve[k..k + frames4];
        let mean = slice.iter().map(|x| x.1).sum::<f64>() / frames4 as f64;
        let minc = slice.iter().map(|x| x.1).fold(f64::INFINITY, f64::min);
        if mean >= 0.80 && minc >= 0.55 {
            region_start = Some(curve[k].0);
            break;
        }
    }
    let Some(rs) = region_start else {
        return (period, start);
    };
    let cstart = if start + period + 0.5 <= total {
        let cs = (start * mrate) as usize;
        let js = ((start + period) * mrate) as usize;
        if cs + win <= mono.len() && js + win <= mono.len() {
            best_shift_corr(&mono[cs..cs + win], &mono[js..js + win], 6).0
        } else {
            0.0
        }
    } else {
        0.0
    };
    if rs > start + 0.75 && cstart < 0.5 {
        // frontière fine : fenêtres de 100 ms, moyenne sur 300 ms >= 0,75
        let wfine = ((mrate * 0.1) as usize).max(32);
        let stepfine = ((mrate * 0.02) as usize).max(1);
        let mut fine_t = (rs - 1.0).max(0.0);
        let mut new_start = rs;
        while fine_t <= rs + 1.0 && fine_t + period + 0.3 <= total {
            let i = (fine_t * mrate) as usize;
            let c0 = best_shift_corr(
                &mono[i..i + wfine],
                &mono[((fine_t + period) * mrate) as usize..((fine_t + period) * mrate) as usize + wfine],
                6,
            )
            .0;
            let mut sum = 0.0;
            let mut ok = c0 >= 0.55;
            for k in 1..=2 {
                let tt = fine_t + 0.1 * k as f64;
                let ii = (tt * mrate) as usize;
                let jj = ((tt + period) * mrate) as usize;
                if jj + wfine > mono.len() || ii + wfine > mono.len() {
                    ok = false;
                    break;
                }
                let c = best_shift_corr(&mono[ii..ii + wfine], &mono[jj..jj + wfine], 6).0;
                sum += c;
            }
            if ok && (c0 + sum) / 3.0 >= 0.75 {
                new_start = fine_t;
                break;
            }
            fine_t += stepfine as f64 / mrate;
        }
        return (period, new_start);
    }
    (period, start)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize, seed: u64) -> Vec<f32> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                ((s >> 33) as f32 / (1u64 << 31) as f32 - 0.5) * 0.8
            })
            .collect()
    }

    /// Bloc d'un tour : bruit avec une enveloppe percussive aléatoire (du bruit
    /// plat aurait une courbe RMS sans information ; une enveloppe régulière
    /// ferait ressembler deux blocs différents).
    fn body(period: f64, rate: u32, seed: u64, hit_rate: f64) -> Vec<f32> {
        let p = (period * rate as f64).round() as usize;
        let raw = noise(p, seed);
        // un vrai signal n'est pas du bruit blanc : il reste corrélé sur
        // quelques millisecondes (sinon l'affinage à 2 ms ne peut pas le suivre)
        let k = (rate as usize / 200).max(2);
        let mut base = vec![0.0f32; p];
        let mut acc = 0.0f32;
        for i in 0..p {
            acc += raw[i];
            if i >= k {
                acc -= raw[i - k];
            }
            base[i] = acc / k as f32;
        }
        let hits = noise((period * hit_rate) as usize + 1, seed ^ 0x7777);
        let mut shape = vec![0.15f32; p];
        let len = (0.18 * rate as f64) as usize;
        for h in hits {
            let pos = (((h + 0.5) * p as f32) as usize).min(p - 1);
            let amp = 0.3 + (h.abs() * 1.4);
            for i in 0..len.min(p) {
                let idx = (pos + i) % p;
                let v = amp * (1.0 - i as f32 / len as f32).powi(2);
                if v > shape[idx] {
                    shape[idx] = v;
                }
            }
        }
        base.iter()
            .zip(shape)
            .map(|(v, s)| v * s)
            .collect()
    }

    /// Intro unique + tours identiques, dernier tour coupé comme le fait
    /// `length` (cas « Western Land »).
    fn render(intro: f64, period: f64, passes: f64, rate: u32) -> (Vec<f32>, f64) {
        let p = (period * rate as f64).round() as usize;
        // l'intro est d'un autre caractère (frappes rares) : rien ne doit
        // permettre de la confondre avec le tour qui boucle
        let mut pcm = if intro > 0.0 {
            body(intro, rate, 0x1234, 0.7)
        } else {
            Vec::new()
        };
        let block = body(period, rate, 0x5eed, 4.0);
        let total_passes = passes as usize;
        for k in 0..total_passes {
            let gain = 1.0 / (1.0 + 0.05 * k as f32);
            let hiss = noise(p, 0xabc + k as u64);
            pcm.extend(
                block
                    .iter()
                    .zip(hiss)
                    .map(|(v, h)| (v * gain) + h * 0.01),
            );
        }
        // queue partielle du tour suivant
        let frac = passes - passes.floor();
        let cut = (p as f64 * frac) as usize;
        if cut > 0 {
            let hiss = noise(cut, 0xdead);
            pcm.extend(
                block[..cut]
                    .iter()
                    .zip(hiss)
                    .map(|(v, h)| (v * 0.6) + h * 0.01),
            );
        }
        let total = pcm.len() as f64 / rate as f64;
        (pcm, total)
    }

    #[test]
    fn deux_tours() {
        let (pcm, total) = render(0.0, 12.0, 2.0, 22050);
        let e = detect(&pcm, 1, 22050, total).expect("période trouvée");
        assert!((e.period - 12.0).abs() < 0.05, "période {}", e.period);
        assert!(e.start < 0.05, "début {}", e.start);
    }

    #[test]
    fn quatre_tours() {
        let (pcm, total) = render(0.0, 9.0, 4.0, 22050);
        let e = detect(&pcm, 1, 22050, total).expect("période trouvée");
        assert!((e.period - 9.0).abs() < 0.05, "période {}", e.period);
        assert_eq!(e.passes, 4);
    }

    #[test]
    fn silence_d_entree() {
        let rate = 22050;
        let (mut pcm, total) = render(0.0, 8.0, 2.0, rate);
        let lead = (0.25 * rate as f64) as usize;
        let mut out = vec![0.0f32; lead];
        out.extend_from_slice(&pcm);
        pcm = out;
        let e = detect(&pcm, 1, rate, total + 0.25).expect("période trouvée");
        assert!((e.start - 0.25).abs() < 0.03, "début {}", e.start);
        assert!((e.period - 8.0).abs() < 0.05, "période {}", e.period);
    }

    /// Intro non silencieuse de 14 s, puis 2 tours et demi de 8 s
    /// (`total` n'est pas un multiple de la période).
    #[test]
    fn intro_et_tours_partiels() {
        let (pcm, total) = render(14.0, 8.0, 2.5, 22050);
        let e = detect(&pcm, 1, 22050, total).expect("période trouvée");
        assert!((e.period - 8.0).abs() < 0.05, "période {}", e.period);
        // la fenêtre d'enveloppe fait 2 s : la frontière n'est pas au dixième
        assert!((e.start - 14.0).abs() < 0.9, "début {}", e.start);
    }

    #[test]
    fn sans_repetition() {
        let rate = 22050;
        let pcm = noise(rate as usize * 30, 7);
        assert!(detect(&pcm, 1, rate, 30.0).is_none());
    }
}


/// Recale une période **annoncée par le format** (durée du `.m3u`) sur la
/// répétition réelle du rendu.
///
/// Les durées des `.m3u` de joshw sont des secondes entières : elles tombent
/// souvent un peu court, et chaque tour perd alors un bout de musique (vécu
/// 21/11, Kirby's Adventure NES : « Vegetable Valley » annoncé 38 s, boucle
/// réelle 38,405 s → il manquait un temps à chaque tour). Le rendu de zxtune
/// contient plusieurs tours, donc l'enveloppe RMS se répète exactement même
/// quand le signal, lui, ne se répète pas à l'échantillon près (le driver émulé
/// n'est pas reproductible à l'échantillon). On garde la **médiane** des
/// corrélations sur toutes les positions : un motif interne ne tient pas
/// partout, la vraie boucle si.
pub fn refine_announced(
    pcm: &[f32],
    channels: u16,
    rate: u32,
    total: f64,
    announced: f64,
) -> Option<f64> {
    let ch = channels.max(1) as usize;
    if announced < 4.0 || total < announced * 1.5 {
        return None;
    }
    // enveloppe sur 5 ms : une résolution de 20 ms laissait 85 ms d'écart sur
    // la période retenue (mesuré Kirby NES), alors que le seuil de coupure d'un
    // temps s'entend
    let hop = ((rate as f64 * 0.005) as usize).max(1);
    let env: Vec<f64> = pcm
        .chunks_exact(hop * ch)
        .map(|blk| {
            let s: f64 = blk.iter().map(|v| (*v as f64) * (*v as f64)).sum();
            (s / blk.len() as f64).sqrt()
        })
        .collect();
    let hop_s = hop as f64 / rate as f64;
    let win = (6.0 / hop_s) as usize;
    if env.len() < win * 3 {
        return None;
    }
    let step = (win / 2).max(1);
    // ±0,8 s : au-delà, ce n'est plus un arrondi mais une autre boucle
    let lag_min = (((announced - 0.8) / hop_s).round() as usize).max(1);
    let lag_max = ((announced + 0.8) / hop_s).round() as usize;
    let mut best = (f64::NEG_INFINITY, 0.0f64);
    for lag in lag_min..=lag_max {
        let mut vals: Vec<f64> = Vec::new();
        let mut i = 0usize;
        while i + lag + win <= env.len() {
            vals.push(corr_slice(&env[i..i + win], &env[i + lag..i + lag + win]));
            i += step;
        }
        if vals.len() < 6 {
            continue;
        }
        vals.sort_by(|a, b| a.total_cmp(b));
        let median = vals[vals.len() / 2];
        if median > best.0 {
            best = (median, lag as f64 * hop_s);
        }
    }
    // sous ce seuil, le rendu ne se répète pas nettement à cette période
    if best.0 < 0.90 {
        return None;
    }
    Some(best.1)
}

