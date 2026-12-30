//! Transient heat conduction across a depth (PRU-039): thermal action only.
//! It never gives a resistance.
use crate::declared::{Coefficient, Refusal, ValueOrigin, refusal};
use serde::{Deserialize, Serialize};

const CELLS: usize = 60;
const STEFAN_BOLTZMANN: f64 = 5.670_374_419e-8;
const KELVIN: f64 = 273.15;
/// Heat that entered against heat stored, relative.
pub const ENERGY_TOLERANCE: f64 = 1.0e-6;

/// Gas temperature against time (minutes, °C).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)]
pub enum GasCurve {
    /// θ₀ + a·log₁₀(b·t + 1).
    Logarithmic {
        initial_c: Coefficient,
        amplitude_c: Coefficient,
        rate_per_min: Coefficient,
    },
    Table {
        points: Vec<[f64; 2]>,
        origin: ValueOrigin,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FaceExposure {
    pub curve: GasCurve,
    /// W/(m²·K).
    pub convection: Coefficient,
    pub emissivity: Coefficient,
}

/// Property against temperature (°C); no extrapolation.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TemperatureTable {
    pub points: Vec<[f64; 2]>,
    pub origin: ValueOrigin,
}

fn increasing(p: &[[f64; 2]]) -> bool {
    !p.is_empty()
        && p.len() <= 200
        && p.iter().flatten().all(|v| v.is_finite())
        && p.windows(2).all(|w| w[1][0] > w[0][0])
}

fn interpolate(p: &[[f64; 2]], x: f64) -> Option<f64> {
    let k = p.partition_point(|v| v[0] < x);
    if k == 0 {
        return (p[0][0] == x).then_some(p[0][1]);
    }
    let b = p.get(k)?;
    let a = p[k - 1];
    Some(a[1] + (b[1] - a[1]) * (x - a[0]) / (b[0] - a[0]))
}

impl TemperatureTable {
    pub fn error(&self, what: &str) -> Option<String> {
        (!increasing(&self.points) || !self.origin.stated())
            .then(|| format!("{what}: tabela com temperaturas crescentes, fonte e justificativa"))
    }
    pub fn at(&self, celsius: f64) -> Option<f64> {
        interpolate(&self.points, celsius)
    }
}

impl GasCurve {
    pub fn error(&self) -> Option<String> {
        match self {
            Self::Logarithmic {
                initial_c,
                amplitude_c,
                rate_per_min,
            } => initial_c
                .error("temperatura inicial do gás", -60.0, 100.0)
                .or_else(|| amplitude_c.error("amplitude da curva", 0.0, 5000.0))
                .or_else(|| rate_per_min.error("taxa da curva", 0.0, 1000.0)),
            Self::Table { points, origin } => (!increasing(points) || !origin.stated())
                .then(|| "curva do gás: tempos crescentes, fonte e justificativa".into()),
        }
    }
    pub fn at(&self, minutes: f64) -> Option<f64> {
        match self {
            Self::Logarithmic {
                initial_c,
                amplitude_c,
                rate_per_min,
            } => Some(
                initial_c.value + amplitude_c.value * (rate_per_min.value * minutes + 1.0).log10(),
            ),
            Self::Table { points, .. } => interpolate(points, minutes),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Slab {
    pub depth_m: f64,
    pub initial_c: f64,
    /// W/(m·K).
    pub conductivity: TemperatureTable,
    /// J/(m³·K).
    pub volumetric_heat: TemperatureTable,
    /// Faces at the negative and at the positive end of the depth; absent is
    /// adiabatic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negative_face: Option<FaceExposure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub positive_face: Option<FaceExposure>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ThermalProfile {
    pub time_min: f64,
    /// Position from the middle of the depth (m) and temperature (°C).
    pub points: Vec<[f64; 2]>,
    /// Mean rise and equivalent linear gradient over the depth.
    pub uniform_k: f64,
    pub gradient_k_per_m: f64,
    /// Largest difference between the profile and its linear equivalent: the
    /// self-equilibrated part that a bar model does not see.
    pub nonlinear_residual_k: f64,
    pub energy_error: f64,
}

impl Slab {
    pub fn error(&self) -> Option<Refusal> {
        let bad = |m: String| {
            Some(refusal(
                "thermal_input_invalid",
                format!("Exposição térmica: {m}."),
            ))
        };
        if !self.depth_m.is_finite()
            || !(0.002..=5.0).contains(&self.depth_m)
            || !self.initial_c.is_finite()
        {
            return bad("altura de 2 mm a 5 m e temperatura inicial finita".into());
        }
        if let Some(e) = self
            .conductivity
            .error("condutividade")
            .or_else(|| self.volumetric_heat.error("calor volumétrico"))
        {
            return bad(e);
        }
        if self
            .conductivity
            .points
            .iter()
            .chain(&self.volumetric_heat.points)
            .any(|p| p[1] <= 0.0)
        {
            return bad("propriedades térmicas positivas".into());
        }
        let faces = [&self.negative_face, &self.positive_face];
        if faces.iter().all(|f| f.is_none()) {
            return bad("informe ao menos uma face exposta".into());
        }
        for f in faces.into_iter().flatten() {
            if let Some(e) = f
                .curve
                .error()
                .or_else(|| f.convection.error("convecção", 0.0, 1.0e6))
                .or_else(|| f.emissivity.error("emissividade", 0.0, 1.0))
            {
                return bad(e);
            }
        }
        None
    }

    /// Implicit finite volumes with the properties of each step iterated.
    pub fn profile(&self, minutes: f64) -> Result<ThermalProfile, Refusal> {
        if let Some(e) = self.error() {
            return Err(e);
        }
        if !minutes.is_finite() || !(0.0..=1440.0).contains(&minutes) || minutes == 0.0 {
            return Err(refusal(
                "thermal_time_invalid",
                "Tempo de exposição de até 24 h, maior que zero.",
            ));
        }
        let beyond = || {
            refusal(
                "thermal_out_of_domain",
                "A temperatura ou o tempo saiu das tabelas declaradas; o Prumo não extrapola propriedades.",
            )
        };
        let dx = self.depth_m / CELLS as f64;
        let steps = ((minutes * 60.0 / 2.0).ceil() as usize).clamp(200, 20_000);
        let dt = minutes * 60.0 / steps as f64;
        let mut t = vec![self.initial_c; CELLS];
        let (mut entered, mut stored) = (0.0, 0.0);
        for step in 1..=steps {
            let now = step as f64 * dt / 60.0;
            let old = t.clone();
            let mut flux = 0.0;
            let mut heat = 0.0;
            let mut converged = false;
            for _ in 0..60 {
                let mut k = Vec::with_capacity(CELLS);
                let mut c = Vec::with_capacity(CELLS);
                for (a, b) in t.iter().zip(&old) {
                    k.push(self.conductivity.at(*a).ok_or_else(beyond)?);
                    c.push(self.volumetric_heat.at((a + b) / 2.0).ok_or_else(beyond)?);
                }
                let mut low = vec![0.0; CELLS];
                let mut up = vec![0.0; CELLS];
                let mut diagonal: Vec<f64> = c.iter().map(|c| c * dx / dt).collect();
                let mut rhs: Vec<f64> = diagonal.iter().zip(&old).map(|(a, b)| a * b).collect();
                for i in 1..CELLS {
                    let g = 2.0 * k[i - 1] * k[i] / (k[i - 1] + k[i]) / dx;
                    up[i - 1] = -g;
                    low[i] = -g;
                    diagonal[i - 1] += g;
                    diagonal[i] += g;
                }
                let mut faces = Vec::new();
                for (face, i) in [(&self.negative_face, 0), (&self.positive_face, CELLS - 1)] {
                    let Some(f) = face else { continue };
                    let gas = f.curve.at(now).ok_or_else(beyond)?;
                    // Surface temperature from the balance of the half cell.
                    let inner = 2.0 * k[i] / dx;
                    let mut s = t[i];
                    let mut h = 0.0;
                    for _ in 0..50 {
                        let (a, b) = (gas + KELVIN, s + KELVIN);
                        h = f.convection.value
                            + f.emissivity.value * STEFAN_BOLTZMANN * (a * a + b * b) * (a + b);
                        let next = (h * gas + inner * t[i]) / (h + inner);
                        let done = (next - s).abs() < 1.0e-11 * (1.0 + s.abs());
                        s = next;
                        if done {
                            break;
                        }
                    }
                    let u = h * inner / (h + inner);
                    diagonal[i] += u;
                    rhs[i] += u * gas;
                    faces.push((i, u, gas));
                }
                for i in 1..CELLS {
                    let m = low[i] / diagonal[i - 1];
                    diagonal[i] -= m * up[i - 1];
                    rhs[i] -= m * rhs[i - 1];
                }
                let mut next = vec![0.0; CELLS];
                for i in (0..CELLS).rev() {
                    next[i] = (rhs[i]
                        - if i + 1 < CELLS {
                            up[i] * next[i + 1]
                        } else {
                            0.0
                        })
                        / diagonal[i];
                }
                let change = next
                    .iter()
                    .zip(&t)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0, f64::max);
                flux = faces
                    .iter()
                    .map(|(i, u, gas)| u * (gas - next[*i]))
                    .sum::<f64>()
                    * dt;
                heat = next
                    .iter()
                    .zip(&old)
                    .zip(&c)
                    .map(|((a, b), c)| c * dx * (a - b))
                    .sum();
                t = next;
                if change < 1.0e-8 {
                    converged = true;
                    break;
                }
            }
            if !converged {
                return Err(refusal(
                    "thermal_not_converged",
                    format!("A condução não convergiu em {now:.2} min."),
                ));
            }
            entered += flux;
            stored += heat;
        }
        let error =
            (entered - stored).abs() / stored.abs().max(entered.abs()).max(f64::MIN_POSITIVE);
        if error > ENERGY_TOLERANCE {
            return Err(refusal(
                "thermal_energy_balance",
                format!("O balanço de energia não fechou ({error:.1e})."),
            ));
        }
        let h = self.depth_m;
        let at = |i: usize| (i as f64 + 0.5) * dx - h / 2.0;
        let mean = t.iter().sum::<f64>() / CELLS as f64;
        let inertia: f64 = (0..CELLS).map(|i| at(i) * at(i)).sum();
        let gradient = t
            .iter()
            .enumerate()
            .map(|(i, v)| (v - mean) * at(i))
            .sum::<f64>()
            / inertia;
        Ok(ThermalProfile {
            time_min: minutes,
            nonlinear_residual_k: t
                .iter()
                .enumerate()
                .map(|(i, v)| (v - mean - gradient * at(i)).abs())
                .fold(0.0, f64::max),
            points: t.iter().enumerate().map(|(i, v)| [at(i), *v]).collect(),
            uniform_k: mean - self.initial_c,
            gradient_k_per_m: gradient,
            energy_error: error,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::concrete::tests::{c, origin};

    fn table(v: f64) -> TemperatureTable {
        TemperatureTable {
            points: vec![[-50.0, v], [2000.0, v]],
            origin: origin(),
        }
    }
    fn face(celsius: f64) -> FaceExposure {
        FaceExposure {
            curve: GasCurve::Table {
                points: vec![[0.0, celsius], [2000.0, celsius]],
                origin: origin(),
            },
            convection: c(1.0e6),
            emissivity: c(0.0),
        }
    }

    /// Regime permanente entre 20 °C e 120 °C: perfil linear.
    #[test]
    fn steady_state_is_linear_and_symmetric_exposure_has_no_gradient() {
        let mut s = Slab {
            depth_m: 0.1,
            initial_c: 20.0,
            conductivity: table(50.0),
            volumetric_heat: table(3.6e6),
            negative_face: Some(face(20.0)),
            positive_face: Some(face(120.0)),
        };
        let p = s.profile(60.0).unwrap();
        // Two films of 10⁻⁶ m²K/W in series with 0.1 m at 50 W/mK.
        let series = 100.0 / (0.1 / 50.0 + 2.0e-6) / 50.0;
        assert!(
            (p.uniform_k - 50.0).abs() < 1e-3 && (p.gradient_k_per_m - series).abs() < 1e-6,
            "{p:?}"
        );
        assert!(p.nonlinear_residual_k < 1e-3 && p.energy_error < ENERGY_TOLERANCE);
        s.negative_face = Some(face(120.0));
        assert!(s.profile(1.0).unwrap().gradient_k_per_m.abs() < 1e-6);
        // Trocar a face exposta troca o sinal do gradiente.
        s.positive_face = None;
        let a = s.profile(1.0).unwrap();
        s.positive_face = s.negative_face.take();
        let b = s.profile(1.0).unwrap();
        assert!((a.gradient_k_per_m + b.gradient_k_per_m).abs() < 1e-6 && b.gradient_k_per_m > 0.0);
    }

    /// Meio semi-infinito: θ = erfc(x/(2√(αt))).
    #[test]
    fn transient_matches_the_semi_infinite_solution() {
        let s = Slab {
            depth_m: 0.4,
            initial_c: 0.0,
            conductivity: table(1.5),
            volumetric_heat: table(2.25e6),
            negative_face: Some(face(100.0)),
            positive_face: None,
        };
        let p = s.profile(30.0).unwrap();
        let alpha = 1.5 / 2.25e6;
        for (x, erfc) in [
            (0.5_f64, 0.479_500_122_186_953),
            (1.0, 0.157_299_207_050_285),
        ] {
            let at = x * 2.0 * (alpha * 1800.0_f64).sqrt() - 0.2;
            let v = interpolate(&p.points, at).unwrap();
            assert!((v - 100.0 * erfc).abs() < 0.7, "{x}: {v}");
        }
    }

    #[test]
    fn nothing_is_extrapolated() {
        let mut s = Slab {
            depth_m: 0.1,
            initial_c: 20.0,
            conductivity: table(1.5),
            volumetric_heat: table(2.0e6),
            negative_face: Some(face(500.0)),
            positive_face: None,
        };
        s.conductivity.points = vec![[0.0, 1.5], [100.0, 1.2]];
        assert_eq!(s.profile(60.0).unwrap_err().code, "thermal_out_of_domain");
        s.conductivity = table(1.5);
        s.negative_face = Some(FaceExposure {
            curve: GasCurve::Table {
                points: vec![[0.0, 20.0], [30.0, 800.0]],
                origin: origin(),
            },
            ..face(0.0)
        });
        assert_eq!(s.profile(31.0).unwrap_err().code, "thermal_out_of_domain");
        s.negative_face = None;
        assert_eq!(s.profile(10.0).unwrap_err().code, "thermal_input_invalid");
    }
}
