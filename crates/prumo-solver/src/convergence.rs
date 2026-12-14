//! Mesh convergence assessment (PRU-023): observed order, Richardson
//! extrapolation and grid convergence index (GCI) on three meshes, following
//! Roache (1994) and Celik et al. (2008, ASME J. Fluids Eng. 130, 078001),
//! with a safety factor Fs = 1.25 for three meshes.
//!
//! The criteria are fixed before the study (`Criteria`) and copied into every
//! assessment. A quantity is `converged` only when the change between the two
//! finer meshes is monotone, the observed order is at least the minimum and the
//! GCI of the finest mesh is within the tolerance. A peak that grows with the
//! refinement inside a region marked singular is `singular`: it is reported,
//! never converted into a design value. Anything else is `not_converged`.
use serde::{Deserialize, Serialize};

pub const SAFETY_FACTOR: f64 = 1.25;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConvergenceStatus {
    Converged,
    NotConverged,
    Singular,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Criteria {
    /// Maximum GCI of the finest mesh (relative, e.g. 0.02 = 2 %).
    pub max_gci: f64,
    /// Minimum observed order accepted as asymptotic convergence.
    pub min_order: f64,
    /// Upper bound applied to the observed order in the GCI (conservative cap).
    pub max_order: f64,
    /// Relative change below which two meshes are considered identical.
    pub negligible_change: f64,
    pub safety_factor: f64,
}

impl Criteria {
    pub const fn new(max_gci: f64) -> Self {
        Self {
            max_gci,
            min_order: 0.5,
            max_order: 4.0,
            negligible_change: 1.0e-9,
            safety_factor: SAFETY_FACTOR,
        }
    }
}

/// Pre-registered tolerances by kind of quantity.
pub const DISPLACEMENT: Criteria = Criteria::new(0.02);
pub const ENERGY: Criteria = Criteria::new(0.02);
pub const REACTION: Criteria = Criteria::new(0.02);
pub const MOMENT: Criteria = Criteria::new(0.05);

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Assessment {
    /// Values from the coarsest to the finest mesh.
    pub values: Vec<f64>,
    /// Representative element sizes, same order (m).
    pub sizes_m: Vec<f64>,
    pub observed_order: Option<f64>,
    pub extrapolated: Option<f64>,
    /// GCI of the finest mesh, relative.
    pub gci_fine: Option<f64>,
    /// GCI₃₂ / (r₂₁ᵖ·GCI₂₁); close to 1 in the asymptotic range.
    pub asymptotic_ratio: Option<f64>,
    pub status: ConvergenceStatus,
    pub reason: String,
    pub criteria: Criteria,
}

fn observed_order(e21: f64, e32: f64, r21: f64, r32: f64) -> f64 {
    let s = (e32 / e21).signum();
    let ratio = (e32 / e21).abs().ln();
    let mut p = ratio / r21.ln();
    if (r21 - r32).abs() <= 1.0e-12 * r21 {
        return p;
    }
    for _ in 0..100 {
        let q = ((r21.powf(p) - s) / (r32.powf(p) - s)).ln();
        // No absolute value: a negative order means divergence and must stay
        // negative (it used to be folded into a positive order).
        let next = (ratio + q) / r21.ln();
        if !next.is_finite() {
            break;
        }
        if (next - p).abs() <= 1.0e-12 * p.abs().max(1.0) {
            return next;
        }
        p = next;
    }
    p
}

/// Assesses the last three values (coarse → fine) of a quantity.
pub fn assess(
    values: &[f64],
    sizes_m: &[f64],
    criteria: Criteria,
    singular_region: bool,
) -> Assessment {
    let mut out = Assessment {
        values: values.to_vec(),
        sizes_m: sizes_m.to_vec(),
        observed_order: None,
        extrapolated: None,
        gci_fine: None,
        asymptotic_ratio: None,
        status: ConvergenceStatus::NotConverged,
        reason: String::new(),
        criteria,
    };
    let n = values.len();
    if n < 3 || sizes_m.len() != n {
        out.reason = "São necessárias ao menos três malhas.".into();
        return out;
    }
    if values.iter().chain(sizes_m).any(|v| !v.is_finite()) || sizes_m.iter().any(|h| *h <= 0.0) {
        out.reason = "Valores ou tamanhos de malha não finitos.".into();
        return out;
    }
    let (f3, f2, f1) = (values[n - 3], values[n - 2], values[n - 1]);
    let (h3, h2, h1) = (sizes_m[n - 3], sizes_m[n - 2], sizes_m[n - 1]);
    if !(h3 > h2 && h2 > h1) {
        out.reason = "As malhas devem ser sucessivamente mais finas.".into();
        return out;
    }
    let (r21, r32) = (h2 / h1, h3 / h2);
    let scale = f1.abs().max(f2.abs()).max(f3.abs());
    let (e21, e32) = (f2 - f1, f3 - f2);
    let negligible = criteria.negligible_change * scale;
    if scale == 0.0 || (e21.abs() <= negligible && e32.abs() <= negligible) {
        out.status = ConvergenceStatus::Converged;
        out.gci_fine = Some(0.0);
        out.extrapolated = Some(f1);
        out.reason = "Sem variação entre as três malhas.".into();
        return out;
    }
    let not_converged = if singular_region {
        ConvergenceStatus::Singular
    } else {
        ConvergenceStatus::NotConverged
    };
    if e21.abs() <= negligible {
        // A large coarse change followed by a negligible fine change does not
        // demonstrate convergence (it can be a coincidence or a plateau).
        out.status = not_converged;
        out.reason = format!(
            "Variação desprezível só entre as duas malhas mais finas, depois de variação de {:.3} % entre as mais grossas: não demonstra convergência; use uma quarta malha.",
            100.0 * (e32 / scale).abs()
        );
        return out;
    }
    if e32 / e21 > 0.0 && e21.abs() >= e32.abs() {
        // Monotonic and the change does not shrink with refinement: divergent.
        out.status = not_converged;
        out.reason = format!(
            "Sequência divergente: a variação entre as malhas finas ({:.3e}) não é menor que entre as grossas ({:.3e}).",
            e21, e32
        );
        return out;
    }
    if e32 / e21 < 0.0 {
        // Oscillatory: no order. The uncertainty is bounded by the range of
        // the three values times Fs (Roache); it must still meet the tolerance.
        let range = f1.max(f2).max(f3) - f1.min(f2).min(f3);
        let reference = if f1 != 0.0 { f1.abs() } else { scale };
        let uncertainty = criteria.safety_factor * range / reference;
        out.gci_fine = Some(uncertainty);
        if uncertainty <= criteria.max_gci {
            out.status = ConvergenceStatus::Converged;
            out.reason = format!(
                "Convergência oscilatória com incerteza Fs·(máx − mín)/|φ₁| = {:.3} % ≤ {:.1} %; ordem não definida.",
                100.0 * uncertainty,
                100.0 * criteria.max_gci
            );
        } else {
            out.status = if singular_region {
                ConvergenceStatus::Singular
            } else {
                ConvergenceStatus::NotConverged
            };
            out.reason = format!(
                "Convergência oscilatória com incerteza {:.3} % acima de {:.1} %.",
                100.0 * uncertainty,
                100.0 * criteria.max_gci
            );
        }
        return out;
    }
    let p = observed_order(e21, e32, r21, r32);
    out.observed_order = Some(p);
    if !(p.is_finite() && p >= criteria.min_order) {
        out.status = if singular_region {
            ConvergenceStatus::Singular
        } else {
            ConvergenceStatus::NotConverged
        };
        out.reason = if singular_region {
            format!(
                "Ordem observada {p:.2} abaixo de {:.2} numa região singular: o pico cresce com o refinamento e não tem valor limite utilizável.",
                criteria.min_order
            )
        } else {
            format!(
                "Ordem observada {p:.2} abaixo de {:.2}: refinamento ainda fora do regime assintótico.",
                criteria.min_order
            )
        };
        return out;
    }
    let pc = p.min(criteria.max_order);
    let r21p = r21.powf(pc);
    let extrapolated = (r21p * f1 - f2) / (r21p - 1.0);
    let reference = if f1 != 0.0 { f1.abs() } else { scale };
    let gci21 = criteria.safety_factor * (e21 / reference).abs() / (r21p - 1.0);
    let gci32 = criteria.safety_factor * (e32 / f2.abs().max(f64::MIN_POSITIVE)).abs()
        / (r32.powf(pc) - 1.0);
    out.extrapolated = Some(extrapolated);
    out.gci_fine = Some(gci21);
    out.asymptotic_ratio = (gci21 > 0.0).then(|| gci32 / (r21p * gci21));
    if gci21 <= criteria.max_gci {
        out.status = ConvergenceStatus::Converged;
        out.reason = format!(
            "Ordem observada {p:.2}{}; GCI da malha fina {:.3} % ≤ {:.1} %.",
            if p > criteria.max_order {
                " (limitada a 4 no GCI)"
            } else {
                ""
            },
            100.0 * gci21,
            100.0 * criteria.max_gci
        );
    } else {
        out.status = if singular_region {
            ConvergenceStatus::Singular
        } else {
            ConvergenceStatus::NotConverged
        };
        out.reason = format!(
            "GCI da malha fina {:.3} % acima de {:.1} %.",
            100.0 * gci21,
            100.0 * criteria.max_gci
        );
    }
    out
}
