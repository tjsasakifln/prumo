//! Along-wind response to turbulence in the frequency domain (PRU-034).
//!
//! Each mode is a linear oscillator under the generalised drag fluctuation
//! F = Σᵢ ρ·Cdᵢ·Aᵢ·Vᵢ·uᵢ(t)·φᵢ. The variance of the modal coordinate is
//! ∫|H(n)|²·S_F(n) dn, with the coherence exp(−C·n·|Δz|/V̄) between levels, and
//! the peak uses the factor of Davenport (1964) for a Gaussian process. The
//! spectrum forms are published functions; the turbulence, the length scale,
//! the decay and the damping are declared.
use crate::declared::{Refusal, ValueOrigin, refusal, text};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

pub const MAX_LEVELS: usize = 200;
pub const MAX_GUST_MODES: usize = 20;
/// Relative change of the variance between two frequency grids.
pub const INTEGRATION_TOLERANCE: f64 = 1.0e-3;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TurbulenceSpectrum {
    /// n·S/σ² = 4x/(1 + 70.8x²)^(5/6), x = n·L/V.
    VonKarman,
    /// n·S/σ² = 6.8x/(1 + 10.2x)^(5/3), x = n·L/V.
    Kaimal,
}

impl TurbulenceSpectrum {
    /// S(n)/σ² (s).
    pub fn density(self, n: f64, length: f64, speed: f64) -> f64 {
        let t = length / speed;
        let x = n * t;
        match self {
            Self::VonKarman => 4.0 * t / (1.0 + 70.8 * x * x).powf(5.0 / 6.0),
            Self::Kaimal => 6.8 * t / (1.0 + 10.2 * x).powf(5.0 / 3.0),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GustLevel {
    pub node_id: String,
    pub height_m: f64,
    /// Exposed area times the drag coefficient (m²).
    pub drag_area_m2: f64,
    /// Mean speed over the averaging time (m/s).
    pub mean_speed_m_per_s: f64,
    /// Standard deviation of the along-wind turbulence (m/s).
    pub turbulence_rms_m_per_s: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GustDefinition {
    pub name: String,
    pub air_density_kg_per_m3: f64,
    pub levels: Vec<GustLevel>,
    pub spectrum: TurbulenceSpectrum,
    pub length_scale_m: f64,
    /// Decay C of the vertical coherence.
    pub coherence_decay: f64,
    pub damping_ratio: f64,
    /// Averaging time of the mean speed and of the peak (s).
    pub duration_s: f64,
    pub wind_origin: ValueOrigin,
    pub damping_origin: ValueOrigin,
    /// Limit of the peak acceleration at the top for comfort (m/s²).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comfort_limit: Option<ComfortLimit>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ComfortLimit {
    pub peak_acceleration_m_per_s2: f64,
    pub origin: ValueOrigin,
}

/// Natural mode seen by the wind: displacement along the wind at each level.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GustMode {
    pub frequency_hz: f64,
    /// Generalised mass with the same normalisation of `shape` (kg).
    pub modal_mass_kg: f64,
    pub shape: Vec<f64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GustModeResult {
    pub frequency_hz: f64,
    pub mean_coordinate_m: f64,
    pub background_rms_m: f64,
    pub total_rms_m: f64,
    pub acceleration_rms_m_per_s2: f64,
    pub peak_factor: f64,
}

/// Forces and displacements, for the strength verification.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GustStrength {
    pub mean_displacement_m: Vec<f64>,
    /// Mean plus peak fluctuation.
    pub peak_displacement_m: Vec<f64>,
    /// Peak over mean displacement at the top.
    pub gust_factor: f64,
}

/// Accelerations, for the comfort verification.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GustComfort {
    pub rms_acceleration_m_per_s2: Vec<f64>,
    pub peak_acceleration_m_per_s2: Vec<f64>,
    pub limit_m_per_s2: Option<f64>,
    pub within_limit: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GustResponse {
    pub method: String,
    pub modes: Vec<GustModeResult>,
    /// Kept apart: one never replaces the other.
    pub strength: GustStrength,
    pub comfort: GustComfort,
    pub hypotheses: Vec<String>,
}

impl GustDefinition {
    pub fn error(&self) -> Option<Refusal> {
        let bad = |m: &str| {
            Some(refusal(
                "gust_definition_invalid",
                format!("Rajada '{}': {m}.", self.name),
            ))
        };
        let p = |v: f64| v.is_finite() && v > 0.0;
        if !text(&self.name, 200) {
            return bad("informe o nome");
        }
        if !self.wind_origin.stated() || !self.damping_origin.stated() {
            return bad("informe fonte e justificativa da turbulência e do amortecimento");
        }
        if self.levels.is_empty()
            || self.levels.len() > MAX_LEVELS
            || self
                .levels
                .windows(2)
                .any(|w| w[1].height_m <= w[0].height_m)
        {
            return bad("níveis em ordem crescente de altura");
        }
        if self.levels.iter().any(|l| {
            !p(l.height_m)
                || !l.drag_area_m2.is_finite()
                || l.drag_area_m2 < 0.0
                || !p(l.mean_speed_m_per_s)
                || l.mean_speed_m_per_s > 150.0
                || !p(l.turbulence_rms_m_per_s)
                || l.turbulence_rms_m_per_s > l.mean_speed_m_per_s
        }) {
            return bad(
                "área, velocidade média (até 150 m/s) e turbulência (até a média) de cada nível",
            );
        }
        if !p(self.air_density_kg_per_m3)
            || !p(self.length_scale_m)
            || !self.coherence_decay.is_finite()
            || self.coherence_decay < 0.0
            || !p(self.duration_s)
        {
            return bad("massa específica, escala de comprimento, coerência e duração");
        }
        if !p(self.damping_ratio) || self.damping_ratio > 0.3 {
            return bad("razão de amortecimento entre 0 e 0,3");
        }
        if self
            .comfort_limit
            .as_ref()
            .is_some_and(|c| !p(c.peak_acceleration_m_per_s2) || !c.origin.stated())
        {
            return bad("limite de conforto com valor, fonte e justificativa");
        }
        None
    }

    /// Variances of the generalised force response at the modal coordinate:
    /// (background, total, acceleration, mean square rate).
    fn variances(&self, mode: &GustMode, points: usize) -> [f64; 4] {
        let k = mode.modal_mass_kg * (2.0 * PI * mode.frequency_hz).powi(2);
        let weight: Vec<f64> = self
            .levels
            .iter()
            .zip(&mode.shape)
            .map(|(l, phi)| {
                self.air_density_kg_per_m3
                    * l.drag_area_m2
                    * l.mean_speed_m_per_s
                    * l.turbulence_rms_m_per_s
                    * phi
                    / k
            })
            .collect();
        let force = |n: f64| -> f64 {
            let root: Vec<f64> = self
                .levels
                .iter()
                .zip(&weight)
                .map(|(l, w)| {
                    w * self
                        .spectrum
                        .density(n, self.length_scale_m, l.mean_speed_m_per_s)
                        .sqrt()
                })
                .collect();
            let mut sum = 0.0;
            for (i, a) in self.levels.iter().enumerate() {
                sum += root[i] * root[i];
                for (j, b) in self.levels.iter().enumerate().skip(i + 1) {
                    let v = (a.mean_speed_m_per_s + b.mean_speed_m_per_s) / 2.0;
                    sum += 2.0
                        * root[i]
                        * root[j]
                        * (-self.coherence_decay * n * (b.height_m - a.height_m) / v).exp();
                }
            }
            sum
        };
        // Below n₀/2 the grid is logarithmic, for the slow gusts; above it,
        // n = n₀·(1 + ξ·sinh s), whose steps are ξ·n₀ near the resonance and
        // grow exponentially away from it. Midpoint rule in both.
        let (n0, xi) = (mode.frequency_hz, self.damping_ratio);
        let half = points / 2;
        let slow = 25.0 / half as f64;
        let (low, high) = (-(0.5 / xi).asinh(), (2_000.0 / xi).asinh());
        let step = (high - low) / half as f64;
        let grid = (0..half)
            .map(|i| {
                let n = 0.5 * n0 * (-(i as f64 + 0.5) * slow).exp();
                (n, n * slow)
            })
            .chain((0..half).map(|i| {
                let s = low + (i as f64 + 0.5) * step;
                (n0 * (1.0 + xi * s.sinh()), n0 * xi * s.cosh() * step)
            }));
        let mut out = [0.0; 4];
        for (n, dn) in grid {
            let r = n / n0;
            let h2 = 1.0 / ((1.0 - r * r).powi(2) + (2.0 * xi * r).powi(2));
            let f = force(n) * dn;
            let omega2 = (2.0 * PI * n).powi(2);
            out[0] += f;
            out[1] += f * h2;
            out[2] += f * h2 * omega2 * omega2;
            out[3] += f * h2 * omega2;
        }
        out
    }

    pub fn response(&self, modes: &[GustMode]) -> Result<GustResponse, Refusal> {
        if let Some(e) = self.error() {
            return Err(e);
        }
        let p = |v: f64| v.is_finite() && v > 0.0;
        if modes.is_empty()
            || modes.len() > MAX_GUST_MODES
            || modes.iter().any(|m| {
                !p(m.frequency_hz)
                    || !p(m.modal_mass_kg)
                    || m.shape.len() != self.levels.len()
                    || m.shape.iter().any(|v| !v.is_finite())
            })
        {
            return Err(refusal(
                "gust_modes_invalid",
                format!(
                    "Informe de 1 a {MAX_GUST_MODES} modos com frequência, massa modal e forma em cada nível."
                ),
            ));
        }
        let count = self.levels.len();
        let mut results = Vec::new();
        let mut mean = vec![0.0; count];
        let mut peak2 = vec![0.0; count];
        let mut rms2 = vec![0.0; count];
        let mut peak_a2 = vec![0.0; count];
        for m in modes {
            let coarse = self.variances(m, 4_000);
            let v = self.variances(m, 8_000);
            if (v[1] / coarse[1] - 1.0).abs() > INTEGRATION_TOLERANCE {
                return Err(refusal(
                    "gust_integration",
                    "A integração em frequência não convergiu; revise amortecimento e escala de turbulência.",
                ));
            }
            let k = m.modal_mass_kg * (2.0 * PI * m.frequency_hz).powi(2);
            let mean_q: f64 = self
                .levels
                .iter()
                .zip(&m.shape)
                .map(|(l, phi)| {
                    0.5 * self.air_density_kg_per_m3
                        * l.drag_area_m2
                        * l.mean_speed_m_per_s.powi(2)
                        * phi
                        / k
                })
                .sum();
            let rate = if v[1] > 0.0 {
                (v[3] / v[1]).sqrt() / (2.0 * PI)
            } else {
                m.frequency_hz
            };
            let displacement_factor = peak_factor(rate, self.duration_s);
            // The acceleration is narrow-band around the natural frequency.
            let acceleration_factor = peak_factor(m.frequency_hz, self.duration_s);
            for (i, phi) in m.shape.iter().enumerate() {
                mean[i] += phi * mean_q;
                peak2[i] += phi * phi * displacement_factor.powi(2) * v[1];
                rms2[i] += phi * phi * v[2];
                peak_a2[i] += phi * phi * acceleration_factor.powi(2) * v[2];
            }
            results.push(GustModeResult {
                frequency_hz: m.frequency_hz,
                mean_coordinate_m: mean_q,
                background_rms_m: v[0].sqrt(),
                total_rms_m: v[1].sqrt(),
                acceleration_rms_m_per_s2: v[2].sqrt(),
                peak_factor: displacement_factor,
            });
        }
        let peak: Vec<f64> = mean
            .iter()
            .zip(&peak2)
            .map(|(m, p)| m + m.signum() * p.sqrt())
            .collect();
        let top = count - 1;
        let peak_acceleration: Vec<f64> = peak_a2.iter().map(|v| v.sqrt()).collect();
        let limit = self
            .comfort_limit
            .as_ref()
            .map(|c| c.peak_acceleration_m_per_s2);
        Ok(GustResponse {
            method: "Vibração aleatória no domínio da frequência, modos somados em raiz da soma dos quadrados".into(),
            modes: results,
            strength: GustStrength {
                gust_factor: if mean[top] == 0.0 { 0.0 } else { peak[top] / mean[top] },
                mean_displacement_m: mean,
                peak_displacement_m: peak,
            },
            comfort: GustComfort {
                within_limit: limit.map(|l| peak_acceleration[top] <= l),
                rms_acceleration_m_per_s2: rms2.iter().map(|v| v.sqrt()).collect(),
                peak_acceleration_m_per_s2: peak_acceleration,
                limit_m_per_s2: limit,
            },
            hypotheses: vec![
                "Resposta longitudinal linear; termo quadrático da turbulência desprezado.".into(),
                "Coerência só na vertical: a largura exposta é tomada como totalmente correlacionada.".into(),
                "Sem amortecimento aerodinâmico e sem desprendimento de vórtices: a resposta transversal exige dados de túnel.".into(),
            ],
        })
    }
}

/// Davenport peak factor of a Gaussian process with mean rate `rate` (Hz).
pub fn peak_factor(rate: f64, duration: f64) -> f64 {
    let a = (2.0 * (rate * duration).max(std::f64::consts::E).ln()).sqrt();
    a + std::f64::consts::EULER_GAMMA / a
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin() -> ValueOrigin {
        ValueOrigin {
            source: "ensaio".into(),
            justification: "valor do teste".into(),
        }
    }

    fn tower(damping: f64) -> GustDefinition {
        GustDefinition {
            name: "torre".into(),
            air_density_kg_per_m3: 1.2,
            levels: vec![GustLevel {
                node_id: "topo".into(),
                height_m: 100.0,
                drag_area_m2: 500.0,
                mean_speed_m_per_s: 30.0,
                turbulence_rms_m_per_s: 4.0,
            }],
            spectrum: TurbulenceSpectrum::VonKarman,
            length_scale_m: 100.0,
            coherence_decay: 10.0,
            damping_ratio: damping,
            duration_s: 600.0,
            wind_origin: origin(),
            damping_origin: origin(),
            comfort_limit: None,
        }
    }
    fn mode(f: f64) -> GustMode {
        GustMode {
            frequency_hz: f,
            modal_mass_kg: 1.0e6,
            shape: vec![1.0],
        }
    }

    /// Área unitária dos espectros, por integração independente em ln n.
    #[test]
    fn spectra_have_unit_area() {
        for s in [TurbulenceSpectrum::VonKarman, TurbulenceSpectrum::Kaimal] {
            let (a, b, n) = (-25.0_f64, 25.0_f64, 200_000);
            let h = (b - a) / f64::from(n);
            let area: f64 = (0..n)
                .map(|k| {
                    let x = (a + (f64::from(k) + 0.5) * h).exp();
                    s.density(x, 80.0, 25.0) * x * h
                })
                .sum();
            assert!((area - 1.0).abs() < 2e-3, "{area}");
        }
    }

    /// Escala muito curta: espectro quase constante na ressonância. A
    /// variância tende à do ruído branco, π·n₀·S₀/(4ξ)/k², com ω = 2πn e S₀
    /// unilateral em n.
    #[test]
    fn flat_spectrum_matches_the_white_noise_oscillator() {
        let mut g = tower(0.02);
        g.length_scale_m = 0.01;
        let m = mode(0.2);
        let r = g.response(std::slice::from_ref(&m)).unwrap();
        let k = m.modal_mass_kg * (2.0 * PI * m.frequency_hz).powi(2);
        let force_rms = 1.2 * 500.0 * 30.0 * 4.0;
        let s0 = force_rms * force_rms * g.spectrum.density(0.2, 0.01, 30.0);
        let exact = (PI * m.frequency_hz * s0 / (4.0 * 0.02)).sqrt() / k;
        assert!(
            (r.modes[0].total_rms_m / exact - 1.0).abs() < 1e-3,
            "{} {exact}",
            r.modes[0].total_rms_m
        );
    }

    /// Estrutura muito rígida: parcela quase estática σ_F/k mais a ressonante.
    #[test]
    fn stiff_structure_follows_the_gust() {
        let g = tower(0.02);
        let r = g.response(&[mode(200.0)]).unwrap();
        let k = 1.0e6 * (2.0 * PI * 200.0_f64).powi(2);
        let exact = 1.2 * 500.0 * 30.0 * 4.0 / k;
        assert!((r.modes[0].background_rms_m / exact - 1.0).abs() < 5e-3);
        // A ressonância na cauda do espectro ainda vale 6 % da variância.
        let resonance = PI * 200.0 * g.spectrum.density(200.0, 100.0, 30.0) / (4.0 * 0.02);
        assert!((0.05..0.07).contains(&resonance));
        let total = exact * (1.0 + resonance).sqrt();
        assert!((r.modes[0].total_rms_m / total - 1.0).abs() < 1e-2);
        assert!((r.strength.mean_displacement_m[0] - 0.5 * 1.2 * 500.0 * 900.0 / k).abs() < 1e-15);
    }

    /// Mais amortecimento e maior frequência reduzem a resposta.
    #[test]
    fn damping_and_frequency_have_the_expected_trend() {
        let a = |xi: f64, f: f64| tower(xi).response(&[mode(f)]).unwrap();
        let base = a(0.01, 0.15);
        let damped = a(0.02, 0.15);
        let stiffer = a(0.01, 0.3);
        let top = |r: &GustResponse| r.comfort.peak_acceleration_m_per_s2[0];
        assert!(
            top(&damped) < top(&base)
                && damped.strength.peak_displacement_m[0] < base.strength.peak_displacement_m[0]
        );
        assert!(stiffer.strength.peak_displacement_m[0] < base.strength.peak_displacement_m[0]);
        // Ressonância domina a aceleração: razão perto de √2.
        assert!((1.3..1.45).contains(&(top(&base) / top(&damped))));
    }

    /// Dois níveis: sem decaimento somam em amplitude; com decaimento enorme,
    /// em raiz da soma dos quadrados.
    #[test]
    fn coherence_limits_are_full_and_no_correlation() {
        let mut g = tower(0.02);
        g.levels = [50.0, 100.0]
            .map(|h| GustLevel {
                height_m: h,
                ..g.levels[0].clone()
            })
            .to_vec();
        let m = GustMode {
            shape: vec![1.0, 1.0],
            ..mode(0.2)
        };
        let rms =
            |g: &GustDefinition| g.response(std::slice::from_ref(&m)).unwrap().modes[0].total_rms_m;
        let one = tower(0.02).response(&[mode(0.2)]).unwrap().modes[0].total_rms_m;
        g.coherence_decay = 0.0;
        assert!((rms(&g) / (2.0 * one) - 1.0).abs() < 1e-9);
        g.coherence_decay = 1.0e9;
        assert!((rms(&g) / (2.0_f64.sqrt() * one) - 1.0).abs() < 1e-3);
    }

    #[test]
    fn comfort_and_strength_are_separate_and_inputs_are_checked() {
        let mut g = tower(0.01);
        g.comfort_limit = Some(ComfortLimit {
            peak_acceleration_m_per_s2: 1.0e-6,
            origin: origin(),
        });
        let r = g.response(&[mode(0.2)]).unwrap();
        assert_eq!(r.comfort.within_limit, Some(false));
        assert!(r.strength.gust_factor > 1.0);
        g.damping_origin.source.clear();
        assert_eq!(
            g.response(&[mode(0.2)]).unwrap_err().code,
            "gust_definition_invalid"
        );
        assert_eq!(
            tower(0.01).response(&[]).unwrap_err().code,
            "gust_modes_invalid"
        );
    }
}
