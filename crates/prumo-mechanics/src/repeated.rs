//! Vibration in service and fatigue (PRU-038).
use crate::declared::{Coefficient, ValueOrigin, text};
use crate::stability::StructuralMaterial;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

/// Contribution of a mode with unit generalised mass.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModeAt {
    pub frequency_hz: f64,
    /// Shape at the loaded node and at the measured node (kg^-1/2).
    pub excited: f64,
    pub measured: f64,
}

/// Peak acceleration (m/s²) in steady state under `F·cos(2πf·t)`.
pub fn steady_acceleration(modes: &[ModeAt], force_n: f64, frequency_hz: f64, damping: f64) -> f64 {
    let w = 2.0 * PI * frequency_hz;
    let (mut re, mut im) = (0.0, 0.0);
    for m in modes {
        let wn = 2.0 * PI * m.frequency_hz;
        let (a, b) = (wn * wn - w * w, 2.0 * damping * wn * w);
        let k = m.excited * m.measured / (a * a + b * b);
        re += k * a;
        im -= k * b;
    }
    force_n.abs() * w * w * re.hypot(im)
}

/// One harmonic of a periodic action.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Harmonic {
    pub order: u32,
    pub amplitude_n: f64,
    pub origin: ValueOrigin,
}

/// Largest acceleration over a range of the fundamental frequency, with the
/// peaks of all harmonics added: (acceleration, frequency).
pub fn sweep(
    modes: &[ModeAt],
    harmonics: &[Harmonic],
    range: [f64; 2],
    damping: f64,
) -> (f64, f64) {
    let steps = 400;
    let mut at: Vec<f64> = (0..=steps)
        .map(|i| range[0] + (range[1] - range[0]) * f64::from(i) / f64::from(steps))
        .collect();
    // The peaks are at the natural frequencies: they are always sampled.
    for m in modes {
        for h in harmonics {
            for k in [1.0, (1.0 - 2.0 * damping * damping).max(0.0).sqrt().recip()] {
                let f = k * m.frequency_hz / f64::from(h.order);
                if (range[0]..=range[1]).contains(&f) {
                    at.push(f);
                }
            }
        }
    }
    at.into_iter()
        .map(|f| {
            (
                harmonics
                    .iter()
                    .map(|h| {
                        steady_acceleration(modes, h.amplitude_n, f * f64::from(h.order), damping)
                    })
                    .sum(),
                f,
            )
        })
        .max_by(|a: &(f64, f64), b| a.0.total_cmp(&b.0))
        .unwrap_or((0.0, range[0]))
}

/// A closed cycle of stress.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Cycle {
    pub range_pa: f64,
    pub mean_pa: f64,
    pub count: f64,
}

/// Rainflow count of a history that repeats: it starts and ends at its
/// largest absolute value, so every cycle closes.
pub fn rainflow(history: &[f64]) -> Vec<Cycle> {
    let Some(start) = (0..history.len()).max_by(|a, b| history[*a].total_cmp(&history[*b])) else {
        return Vec::new();
    };
    let mut points: Vec<f64> = Vec::new();
    for v in history[start..].iter().chain(&history[..=start]) {
        while let [.., a, b] = points[..] {
            if (b - a) * (v - b) >= 0.0 {
                points.pop();
            } else {
                break;
            }
        }
        if points.last() != Some(v) {
            points.push(*v);
        }
    }
    let mut out: Vec<Cycle> = Vec::new();
    let mut stack: Vec<f64> = Vec::new();
    for v in points {
        stack.push(v);
        while let [.., a, b, c] = stack[..] {
            if (c - b).abs() < (b - a).abs() {
                break;
            }
            out.push(Cycle {
                range_pa: (b - a).abs(),
                mean_pa: (a + b) / 2.0,
                count: 1.0,
            });
            let last = stack.len() - 1;
            stack.drain(last - 2..last);
        }
    }
    out.sort_by(|a, b| b.range_pa.total_cmp(&a.range_pa));
    out
}

/// Resistance of a detail: N = Nref·(Δσref/Δσ)^m, all declared. It belongs to
/// one material and is refused for any other.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FatigueDetail {
    pub category: String,
    pub material: StructuralMaterial,
    pub reference_range_pa: Coefficient,
    pub reference_cycles: Coefficient,
    pub slope: Coefficient,
    /// Ranges at or below do no damage when every range is at or below.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold_pa: Option<Coefficient>,
    pub load_factor: Coefficient,
    pub resistance_factor: Coefficient,
    pub damage_limit: Coefficient,
}

impl FatigueDetail {
    pub fn error(&self) -> Option<String> {
        if !text(&self.category, 200) {
            return Some("informe a categoria do detalhe".into());
        }
        self.reference_range_pa
            .error("faixa de tensão de referência", 1.0e3, 2.0e9)
            .or_else(|| {
                self.reference_cycles
                    .error("ciclos de referência", 1.0, 1.0e12)
            })
            .or_else(|| self.slope.error("inclinação da curva", 1.0, 30.0))
            .or_else(|| {
                self.threshold_pa
                    .as_ref()
                    .and_then(|t| t.error("limite de fadiga", 0.0, 2.0e9))
            })
            .or_else(|| self.load_factor.error("coeficiente da ação", 0.1, 5.0))
            .or_else(|| {
                self.resistance_factor
                    .error("coeficiente da resistência", 0.1, 5.0)
            })
            .or_else(|| self.damage_limit.error("limite de dano", 1.0e-6, 1.0))
    }
    /// Linear damage of the cycles repeated `repetitions` times.
    pub fn damage(&self, cycles: &[Cycle], repetitions: f64) -> f64 {
        let strength = self.reference_range_pa.value / self.resistance_factor.value;
        let range = |c: &Cycle| c.range_pa * self.load_factor.value;
        if let Some(t) = &self.threshold_pa
            && cycles
                .iter()
                .all(|c| range(c) <= t.value / self.resistance_factor.value)
        {
            return 0.0;
        }
        cycles
            .iter()
            .map(|c| {
                repetitions * c.count
                    / (self.reference_cycles.value * (strength / range(c)).powf(self.slope.value))
            })
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::concrete::tests::{c, origin};

    /// Um grau de liberdade: ressonância F/(2ξm) e estático nas altas.
    #[test]
    fn steady_state_matches_the_single_degree_solution() {
        let (mass, force, xi) = (2000.0_f64, 300.0, 0.03);
        let modes = [ModeAt {
            frequency_hz: 4.0,
            excited: mass.sqrt().recip(),
            measured: mass.sqrt().recip(),
        }];
        let r = steady_acceleration(&modes, force, 4.0, xi);
        assert!((r - force / (2.0 * xi * mass)).abs() < 1e-12);
        let b: f64 = 0.5;
        let expected =
            force / mass * b * b / ((1.0 - b * b).powi(2) + (2.0 * xi * b).powi(2)).sqrt();
        assert!((steady_acceleration(&modes, force, 2.0, xi) - expected).abs() < 1e-12);
        let h = |order, amplitude_n| Harmonic {
            order,
            amplitude_n,
            origin: origin(),
        };
        // O segundo harmônico ressoa com f = 2 Hz.
        let (a, f) = sweep(&modes, &[h(1, 0.0), h(2, force)], [1.6, 2.2], xi);
        assert!((f - 2.0).abs() < 0.01 && a >= r * (1.0 - 1e-12) && a < r * 1.01);
        // Metade do amortecimento dobra a resposta em ressonância.
        let (half, _) = sweep(&modes, &[h(2, force)], [1.6, 2.2], xi / 2.0);
        assert!((half / a - 2.0).abs() < 0.01);
    }

    /// Exemplo clássico de história repetida: faixas 9, 7, 4 e 3.
    #[test]
    fn rainflow_counts_the_published_history() {
        let ranges: Vec<f64> = rainflow(&[-2.0, 1.0, -3.0, 5.0, -1.0, 3.0, -4.0, 4.0, -2.0])
            .iter()
            .map(|c| c.range_pa)
            .collect();
        assert_eq!(ranges, [9.0, 7.0, 4.0, 3.0]);
        assert!(rainflow(&[2.0, 2.0]).is_empty() && rainflow(&[]).is_empty());
        let one = rainflow(&[0.0, 10.0]);
        assert_eq!((one.len(), one[0].mean_pa), (1, 5.0));
    }

    #[test]
    fn damage_matches_the_hand_value_and_the_threshold_edge() {
        let mut d = FatigueDetail {
            category: "ficção 80".into(),
            material: StructuralMaterial::Steel,
            reference_range_pa: c(80.0e6),
            reference_cycles: c(2.0e6),
            slope: c(3.0),
            threshold_pa: None,
            load_factor: c(1.0),
            resistance_factor: c(1.0),
            damage_limit: c(1.0),
        };
        let cycles = |r: f64| {
            [Cycle {
                range_pa: r,
                mean_pa: 0.0,
                count: 1.0,
            }]
        };
        assert!((d.damage(&cycles(80.0e6), 2.0e6) - 1.0).abs() < 1e-12);
        assert!((d.damage(&cycles(160.0e6), 1.0e5) - 0.4).abs() < 1e-12);
        d.threshold_pa = Some(c(50.0e6));
        assert_eq!(d.damage(&cycles(50.0e6), 1.0e9), 0.0);
        assert!(d.damage(&cycles(50.1e6), 1.0e9) > 1.0);
    }
}
