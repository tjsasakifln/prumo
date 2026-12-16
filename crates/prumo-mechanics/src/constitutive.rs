//! Uniaxial constitutive laws of the physically nonlinear analysis (PRU-027).
//!
//! Every law and every parameter is declared by the caller together with the
//! origin of the values (`source`). The engine ships no normative curve: a
//! parabola-rectangle concrete law, for example, is evaluated with the strength,
//! strains and exponent the user declared, never with a built-in code value.
//!
//! Signs: positive strain and stress are tension (elongation). The same laws
//! describe springs with the quantity `force_displacement` (N, m) or
//! `moment_rotation` (N·m, rad); the field suffix `_si` means the SI unit of
//! the declared quantity (Pa, N/m or N·m/rad for moduli).
use serde::{Deserialize, Serialize};

/// Maximum number of points of a multilinear law.
pub const MAX_LAW_POINTS: usize = 256;
/// Bound on any declared modulus, strength or strain (SI), finite inputs only.
pub const MAX_LAW_VALUE: f64 = 1.0e15;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LawQuantity {
    /// Stress (Pa) against strain (dimensionless): fibers of a section.
    StressStrain,
    /// Force (N) against displacement (m): translational springs.
    ForceDisplacement,
    /// Moment (N·m) against rotation (rad): rotational springs.
    MomentRotation,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HardeningRule {
    /// Translation of the elastic range (Bauschinger effect).
    Kinematic,
    /// Symmetric expansion of the elastic range.
    Isotropic,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResistedSense {
    Tension,
    Compression,
}

/// Post-cracking branch of the concrete law.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum TensionSoftening {
    /// Linear softening to zero stress at the declared strain (not regularized:
    /// the dissipated energy depends on the element size).
    Linear { ultimate_strain: f64 },
    /// Crack band regularization: linear softening whose ultimate strain is
    /// 2·Gf/(ft·h), h the length represented by the integration point, so the
    /// energy per unit crack area equals the declared Gf (N/m).
    FractureEnergy { fracture_energy_n_per_m: f64 },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum LawModel {
    /// σ = E·ε. Reproduces the linear analysis.
    Linear { modulus_si: f64 },
    /// Elastoplastic law with linear hardening (tangent `hardening_modulus_si`
    /// after yield, 0 for perfectly plastic). Path dependent; load reversal and
    /// cycles follow the declared hardening rule. `max_abs_strain_si` bounds the
    /// domain (rupture or loss of validity) when declared.
    Bilinear {
        modulus_si: f64,
        yield_si: f64,
        hardening_modulus_si: f64,
        rule: HardeningRule,
        #[serde(default)]
        max_abs_strain_si: Option<f64>,
    },
    /// Nonlinear elastic polyline through the origin, strictly increasing
    /// (a unique state for each load): loading and unloading follow the same
    /// curve (no dissipation, path independent). Outside the
    /// first and last abscissas the law has no declared value: such a state
    /// is reported as outside the domain, never as a result.
    Multilinear { points: Vec<[f64; 2]> },
    /// Linear in one sense only (tie that does not take compression, support
    /// that only takes compression), with an optional gap before contact.
    Unilateral {
        modulus_si: f64,
        resists: ResistedSense,
        #[serde(default)]
        gap_si: f64,
    },
    /// Concrete-type law: compression σ = −fc·[1 − (1 − e/εc2)ⁿ] up to εc2,
    /// plateau −fc up to εcu (e = −ε); linear tension with the initial modulus
    /// E0 = n·fc/εc2 up to ft, then the declared softening. Unloading and
    /// reloading follow the secant to the origin of the largest strain reached
    /// in each sense (scalar damage, no plastic strain); cracks close in
    /// compression. All values are declared by the user.
    Concrete {
        compressive_strength_pa: f64,
        peak_strain: f64,
        ultimate_strain: f64,
        exponent: f64,
        tensile_strength_pa: f64,
        softening: TensionSoftening,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UniaxialLaw {
    pub id: String,
    pub quantity: LawQuantity,
    pub model: LawModel,
    /// Origin of the parameters (test report, standard and item, manufacturer
    /// data...). Mandatory: the engine never invents a value.
    pub source: String,
}

/// History variables of one material point. All zero for a virgin point.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LawState {
    pub plastic_strain: f64,
    /// Back stress (kinematic) of the bilinear law.
    pub back_stress: f64,
    /// Accumulated plastic strain (isotropic) of the bilinear law.
    pub accumulated: f64,
    /// Largest tensile strain reached (concrete), ≥ 0.
    pub max_tension_strain: f64,
    /// Most negative compressive strain reached (concrete), ≤ 0.
    pub max_compression_strain: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LawResponse {
    pub value: f64,
    pub tangent: f64,
    pub state: LawState,
    /// The point left the initial elastic branch (yield, cracking, damage).
    pub inelastic: bool,
    /// The strain is outside the declared domain of the law.
    pub outside_domain: bool,
}

fn positive(v: f64) -> bool {
    v.is_finite() && v > 0.0 && v <= MAX_LAW_VALUE
}

impl LawModel {
    /// The response depends on the history (plasticity, damage).
    pub fn path_dependent(&self) -> bool {
        matches!(self, Self::Bilinear { .. } | Self::Concrete { .. })
    }

    /// Text of the unloading and reloading rule, copied into the result.
    pub fn unloading_rule(&self) -> &'static str {
        match self {
            Self::Linear { .. } => "Elástica linear: carga e descarga pela mesma reta.",
            Self::Bilinear {
                rule: HardeningRule::Kinematic,
                ..
            } => {
                "Descarga elástica com o módulo inicial; encruamento cinemático (efeito Bauschinger); ciclos suportados."
            }
            Self::Bilinear {
                rule: HardeningRule::Isotropic,
                ..
            } => "Descarga elástica com o módulo inicial; encruamento isótropo; ciclos suportados.",
            Self::Multilinear { .. } => {
                "Elástica não linear: descarga pela mesma poligonal, sem dissipação."
            }
            Self::Unilateral { .. } => {
                "Elástica unilateral: sem força no sentido não resistido; reengate sem memória."
            }
            Self::Concrete { .. } => {
                "Dano escalar: descarga e recarga pela secante à origem do maior alongamento e do maior encurtamento atingidos; sem deformação plástica; fissura fecha na compressão; ciclos suportados por essa regra simplificada."
            }
        }
    }

    /// Initial tangent at the virgin state (resisting side for unilateral laws).
    pub fn initial_modulus(&self) -> f64 {
        match self {
            Self::Linear { modulus_si }
            | Self::Bilinear { modulus_si, .. }
            | Self::Unilateral { modulus_si, .. } => *modulus_si,
            Self::Multilinear { points } => {
                let i = points.iter().position(|p| p[0] == 0.0).unwrap_or(0);
                if i + 1 < points.len() {
                    (points[i + 1][1] - points[i][1]) / (points[i + 1][0] - points[i][0])
                } else if i > 0 {
                    (points[i][1] - points[i - 1][1]) / (points[i][0] - points[i - 1][0])
                } else {
                    0.0
                }
            }
            Self::Concrete {
                compressive_strength_pa,
                peak_strain,
                exponent,
                ..
            } => exponent * compressive_strength_pa / peak_strain,
        }
    }

    /// Validation of the declared parameters; `Err` carries a message.
    pub fn validate(&self, quantity: LawQuantity) -> Result<(), String> {
        match self {
            Self::Linear { modulus_si } => {
                if !positive(*modulus_si) {
                    return Err("módulo deve ser positivo e finito".into());
                }
            }
            Self::Bilinear {
                modulus_si,
                yield_si,
                hardening_modulus_si,
                max_abs_strain_si,
                ..
            } => {
                if !positive(*modulus_si) || !positive(*yield_si) {
                    return Err("módulo e limite de escoamento devem ser positivos".into());
                }
                if !(hardening_modulus_si.is_finite()
                    && *hardening_modulus_si >= 0.0
                    && hardening_modulus_si < modulus_si)
                {
                    return Err("módulo de encruamento deve estar em [0, E)".into());
                }
                if let Some(limit) = max_abs_strain_si
                    && !(positive(*limit) && *limit > yield_si / modulus_si)
                {
                    return Err("deformação limite deve exceder a de escoamento".into());
                }
            }
            Self::Multilinear { points } => {
                if points.len() < 2 || points.len() > MAX_LAW_POINTS {
                    return Err(format!("poligonal com 2 a {MAX_LAW_POINTS} pontos"));
                }
                if points
                    .iter()
                    .flatten()
                    .any(|v| !v.is_finite() || v.abs() > MAX_LAW_VALUE)
                {
                    return Err("pontos finitos".into());
                }
                if points.windows(2).any(|w| w[1][0] <= w[0][0]) {
                    return Err("abscissas estritamente crescentes".into());
                }
                if !points.iter().any(|p| p[0] == 0.0 && p[1] == 0.0) {
                    return Err("a poligonal deve passar pela origem (0, 0)".into());
                }
                if points.iter().any(|p| p[0] * p[1] < 0.0) {
                    return Err("força e deslocamento com o mesmo sinal (lei passiva)".into());
                }
                // Elastic without memory: a descending segment would give
                // several states for one load (review A2), so the polyline
                // must be strictly increasing. Softening needs a law with
                // history and displacement control.
                if points.windows(2).any(|w| w[1][1] <= w[0][1]) {
                    return Err("ordenadas estritamente crescentes: uma poligonal elástica com trecho descendente tem mais de um estado para a mesma carga".into());
                }
            }
            Self::Unilateral {
                modulus_si, gap_si, ..
            } => {
                if !positive(*modulus_si) || !(gap_si.is_finite() && (0.0..=1.0e6).contains(gap_si))
                {
                    return Err("módulo positivo e folga não negativa".into());
                }
            }
            Self::Concrete {
                compressive_strength_pa,
                peak_strain,
                ultimate_strain,
                exponent,
                tensile_strength_pa,
                softening,
            } => {
                if quantity != LawQuantity::StressStrain {
                    return Err("a lei de concreto é tensão-deformação".into());
                }
                if !positive(*compressive_strength_pa)
                    || !positive(*peak_strain)
                    || !positive(*ultimate_strain)
                    || ultimate_strain < peak_strain
                    || *peak_strain > 0.1
                    || *ultimate_strain > 0.1
                {
                    return Err("fc > 0 e 0 < εc2 ≤ εcu ≤ 0,1".into());
                }
                if !(exponent.is_finite() && (1.0..=10.0).contains(exponent)) {
                    return Err("expoente entre 1 e 10".into());
                }
                if !(tensile_strength_pa.is_finite()
                    && *tensile_strength_pa >= 0.0
                    && tensile_strength_pa < compressive_strength_pa)
                {
                    return Err("0 ≤ ft < fc".into());
                }
                let cracking = tensile_strength_pa / self.initial_modulus();
                match softening {
                    TensionSoftening::Linear { ultimate_strain } => {
                        if !(positive(*ultimate_strain)
                            && (*tensile_strength_pa == 0.0 || *ultimate_strain > cracking))
                        {
                            return Err(
                                "deformação última de tração deve exceder a de fissuração".into()
                            );
                        }
                    }
                    TensionSoftening::FractureEnergy {
                        fracture_energy_n_per_m,
                    } => {
                        if !positive(*fracture_energy_n_per_m) {
                            return Err("energia de fratura positiva".into());
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Ultimate tensile strain of the concrete softening branch for an
    /// integration point representing the length `h` (m). `None` when the
    /// crack band would snap back (h too large for the declared Gf).
    pub fn softening_strain(&self, h: f64) -> Option<f64> {
        let Self::Concrete {
            tensile_strength_pa,
            softening,
            ..
        } = self
        else {
            return None;
        };
        if *tensile_strength_pa == 0.0 {
            return Some(0.0);
        }
        let cracking = tensile_strength_pa / self.initial_modulus();
        let ultimate = match softening {
            TensionSoftening::Linear { ultimate_strain } => *ultimate_strain,
            TensionSoftening::FractureEnergy {
                fracture_energy_n_per_m,
            } => 2.0 * fracture_energy_n_per_m / (tensile_strength_pa * h),
        };
        (ultimate.is_finite() && ultimate > cracking).then_some(ultimate)
    }

    /// Stress, tangent and trial history for the total strain `strain`, from
    /// the committed history `committed`. `h` is the length represented by the
    /// point (crack band); it is ignored by the other laws.
    pub fn evaluate(&self, committed: &LawState, strain: f64, h: f64) -> LawResponse {
        let mut state = *committed;
        match self {
            Self::Linear { modulus_si } => LawResponse {
                value: modulus_si * strain,
                tangent: *modulus_si,
                state,
                inelastic: false,
                outside_domain: false,
            },
            Self::Bilinear {
                modulus_si: e,
                yield_si: fy,
                hardening_modulus_si: et,
                rule,
                max_abs_strain_si,
            } => {
                // Plastic modulus H such that E·H/(E + H) = Et.
                let hp = e * et / (e - et);
                let trial = e * (strain - committed.plastic_strain);
                let (shifted, radius) = match rule {
                    HardeningRule::Kinematic => (trial - committed.back_stress, *fy),
                    HardeningRule::Isotropic => (trial, fy + hp * committed.accumulated),
                };
                let f = shifted.abs() - radius;
                let outside = max_abs_strain_si.is_some_and(|limit| strain.abs() > limit);
                let inelastic = committed.accumulated > 0.0;
                if f <= 0.0 {
                    return LawResponse {
                        value: trial,
                        tangent: *e,
                        state,
                        inelastic,
                        outside_domain: outside,
                    };
                }
                let sign = shifted.signum();
                let gamma = f / (e + hp);
                state.plastic_strain += gamma * sign;
                state.accumulated += gamma;
                if *rule == HardeningRule::Kinematic {
                    state.back_stress += hp * gamma * sign;
                }
                LawResponse {
                    value: trial - e * gamma * sign,
                    tangent: *et,
                    state,
                    inelastic: true,
                    outside_domain: outside,
                }
            }
            Self::Multilinear { points } => {
                let first = points[0][0];
                let last = points[points.len() - 1][0];
                // Outside the declared abscissas the end segment is extended
                // only so that Newton can locate the state; the point is
                // flagged and the analysis stops as outside the domain.
                let outside = strain < first || strain > last;
                let x = strain;
                // Segment k with points[k].x ≤ x < points[k+1].x on the
                // tension side and points[k].x < x ≤ points[k+1].x on the
                // compression side, so the tangent at a breakpoint is the one
                // of the segment farther from the origin.
                let k = if x >= 0.0 {
                    points
                        .windows(2)
                        .position(|w| x >= w[0][0] && x < w[1][0])
                        .unwrap_or(points.len() - 2)
                } else {
                    points
                        .windows(2)
                        .position(|w| x > w[0][0] && x <= w[1][0])
                        .unwrap_or(0)
                };
                let (a, b) = (points[k], points[k + 1]);
                let slope = (b[1] - a[1]) / (b[0] - a[0]);
                LawResponse {
                    value: a[1] + slope * (x - a[0]),
                    tangent: slope,
                    state,
                    inelastic: false,
                    outside_domain: outside,
                }
            }
            Self::Unilateral {
                modulus_si,
                resists,
                gap_si,
            } => {
                // At exactly the contact strain the resisting tangent is used.
                let engaged = match resists {
                    ResistedSense::Tension => strain >= *gap_si,
                    ResistedSense::Compression => strain <= -gap_si,
                };
                let value = match (engaged, resists) {
                    (false, _) => 0.0,
                    (true, ResistedSense::Tension) => modulus_si * (strain - gap_si),
                    (true, ResistedSense::Compression) => modulus_si * (strain + gap_si),
                };
                LawResponse {
                    value,
                    tangent: if engaged { *modulus_si } else { 0.0 },
                    state,
                    inelastic: false,
                    outside_domain: false,
                }
            }
            Self::Concrete {
                compressive_strength_pa: fc,
                peak_strain: ec2,
                ultimate_strain: ecu,
                exponent: n,
                tensile_strength_pa: ft,
                ..
            } => {
                let e0 = self.initial_modulus();
                // Without a valid regularization for this band (snap-back),
                // the cracked branch is outside the domain of the law: never
                // silently brittle (review M3).
                let regularized = self.softening_strain(h);
                let etu = regularized.unwrap_or(f64::INFINITY);
                let tension = |eps: f64| -> (f64, f64) {
                    if *ft == 0.0 {
                        return (0.0, 0.0);
                    }
                    let ecr = ft / e0;
                    if eps <= ecr {
                        (e0 * eps, e0)
                    } else if eps < etu {
                        let slope = -ft / (etu - ecr);
                        (ft + slope * (eps - ecr), slope)
                    } else {
                        (0.0, 0.0)
                    }
                };
                let compression = |eps: f64| -> (f64, f64) {
                    let e = -eps;
                    if e <= *ec2 {
                        let r = 1.0 - e / ec2;
                        (-fc * (1.0 - r.powf(*n)), fc * n * r.powf(n - 1.0) / ec2)
                    } else {
                        (-fc, 0.0)
                    }
                };
                let outside =
                    -strain > *ecu || (regularized.is_none() && *ft > 0.0 && strain > ft / e0);
                let (value, tangent) = if strain >= 0.0 {
                    if strain >= committed.max_tension_strain {
                        state.max_tension_strain = strain;
                        tension(strain)
                    } else {
                        let m = committed.max_tension_strain;
                        let secant = tension(m).0 / m;
                        (secant * strain, secant)
                    }
                } else if strain <= committed.max_compression_strain {
                    state.max_compression_strain = strain;
                    compression(strain)
                } else {
                    let m = committed.max_compression_strain;
                    let secant = compression(m).0 / m;
                    (secant * strain, secant)
                };
                let degraded = |m: f64, envelope: (f64, f64)| {
                    m != 0.0 && envelope.0 / m < e0 * (1.0 - 1.0e-12)
                };
                let inelastic =
                    degraded(state.max_tension_strain, tension(state.max_tension_strain))
                        || degraded(
                            state.max_compression_strain,
                            compression(state.max_compression_strain),
                        );
                LawResponse {
                    value,
                    tangent,
                    state,
                    inelastic,
                    outside_domain: outside,
                }
            }
        }
    }
}
