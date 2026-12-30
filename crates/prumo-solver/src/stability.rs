//! Elastic bifurcation (linearized buckling) of the free system (PRU-026):
//! K φ = λ B φ with B = −Kg(N) built from the axial forces of a reference
//! state. λ multiplies the loads of the case.
//!
//! Method: shift-invert subspace iteration (Bathe) written for the Prumo.
//! B is indefinite: tension members give negative factors, which may be much
//! closer to zero than the first positive one and would dominate a plain
//! inverse iteration. The positive factors are therefore separated first by
//! Sturm counts: σ is bracketed (doubling, halving and bisection) so that
//! K − σB is positive definite (no factor in (0, σ]) while K − 1,25σB is
//! not (λ₁ ∈ (σ, 1,25σ]). The iteration then works with (K − σB)⁻¹B, whose
//! eigenvalues are ν = 1/(λ − σ): the first positive factor gives ν₁ ≥ 4/σ,
//! every negative factor gives |ν| < 1/σ, so the positive end dominates.
//! Each iteration projects K − σB and B on the subspace (Rayleigh-Ritz,
//! dense symmetric eigenproblems of nalgebra on the projected matrices).
//! A final Sturm check (positive definiteness of K − σB just below and just
//! above λ₁, by the same LDLᵀ without pivoting) confirms that no smaller
//! positive factor was missed. Negative factors are reported only when they
//! converged; they are never used to accept a result.
use crate::nonlinear::contract::{BucklingSettings, BucklingState};
use crate::sparse::{self, FactorOutcome, SkylineFactor, SymmetricTriplets};
use nalgebra::{DMatrix, SymmetricEigen};
use std::sync::atomic::AtomicBool;

pub const METHOD: &str = "Iteração de subespaço (Bathe) com deslocamento espectral: σ separado por contagens de Sturm (K − σB definida positiva e K − 1,25σB não), fatoração LDLᵀ em perfil de K − σB, projeção de Rayleigh-Ritz e conferência de Sturm por definição positiva de K − σB abaixo e acima de λ₁";
/// Largest factor searched: above it the case is reported without a
/// critical factor (`no_critical_factor`), never as without compression.
pub const MAX_SEARCHED_FACTOR: f64 = 1.0e12;
/// Smallest factor bracketed; below it the search is declared not converged.
pub const MIN_SEARCHED_FACTOR: f64 = 1.0e-12;
/// Relative distance under which two factors are reported as one multiple factor.
pub const MULTIPLICITY_TOLERANCE: f64 = 1.0e-6;

pub struct EigenOutcome {
    pub state: BucklingState,
    pub iterations: u32,
    /// (λ, mode) for positive factors, ascending.
    pub positive: Vec<(f64, Vec<f64>)>,
    pub negative: Option<f64>,
    pub sturm_check_passed: bool,
}

fn factor_spd(matrix: &SymmetricTriplets, pivot_tolerance: f64) -> Option<SkylineFactor> {
    let order = sparse::reverse_cuthill_mckee(matrix);
    match sparse::factor(matrix, order, pivot_tolerance, 1, &AtomicBool::new(false)) {
        FactorOutcome::Factored(f) => Some(f),
        _ => None,
    }
}

/// True when K − σB is positive definite (LDLᵀ without pivoting, all pivots
/// above the relative tolerance).
pub fn positive_definite_shift(
    k: &SymmetricTriplets,
    b: &SymmetricTriplets,
    sigma: f64,
    pivot_tolerance: f64,
) -> bool {
    let mut shifted = SymmetricTriplets::new(k.size());
    for (r, c, v) in k.entries() {
        shifted.add_upper(r, c, v);
    }
    for (r, c, v) in b.entries() {
        shifted.add_upper(r, c, -sigma * v);
    }
    factor_spd(&shifted, pivot_tolerance).is_some()
}

/// Deterministic pseudo-random sequence (linear congruential), for start vectors.
fn lcg(state: &mut u64) -> f64 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    ((*state >> 11) as f64 / (1u64 << 53) as f64) - 0.5
}

pub fn buckling(
    k: &SymmetricTriplets,
    b: &SymmetricTriplets,
    settings: &BucklingSettings,
    pivot_tolerance: f64,
    cancel: &AtomicBool,
) -> EigenOutcome {
    let n = k.size();
    let empty = |state| EigenOutcome {
        state,
        iterations: 0,
        positive: Vec::new(),
        negative: None,
        sturm_check_passed: false,
    };
    if n == 0 || b.nonzeros() == 0 {
        return empty(BucklingState::NoCriticalFactor);
    }
    if factor_spd(k, pivot_tolerance).is_none() {
        return empty(BucklingState::Mechanism);
    }
    // Sturm bracketing of λ₁: K − σB positive definite ⇔ no factor in (0, σ]
    // (K itself is positive definite).
    let pd = |sigma: f64| positive_definite_shift(k, b, sigma, pivot_tolerance);
    let (mut lo, mut hi) = if pd(1.0) {
        let (mut lo, mut hi) = (1.0, 2.0);
        while pd(hi) {
            if cancel.load(std::sync::atomic::Ordering::Acquire) {
                return empty(BucklingState::NotConverged);
            }
            lo = hi;
            hi *= 2.0;
            if hi > MAX_SEARCHED_FACTOR {
                return empty(BucklingState::NoCriticalFactor);
            }
        }
        (lo, hi)
    } else {
        let (mut lo, mut hi) = (0.5, 1.0);
        while !pd(lo) {
            if cancel.load(std::sync::atomic::Ordering::Acquire) {
                return empty(BucklingState::NotConverged);
            }
            hi = lo;
            lo *= 0.5;
            if lo < MIN_SEARCHED_FACTOR {
                return empty(BucklingState::NotConverged);
            }
        }
        (lo, hi)
    };
    while hi > 1.25 * lo {
        let mid = (lo * hi).sqrt();
        if pd(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let sigma = lo;
    let mut shifted = SymmetricTriplets::new(n);
    for (r, c, v) in k.entries() {
        shifted.add_upper(r, c, v);
    }
    for (r, c, v) in b.entries() {
        shifted.add_upper(r, c, -sigma * v);
    }
    let Some(factor) = factor_spd(&shifted, pivot_tolerance) else {
        return empty(BucklingState::NotConverged);
    };
    let q = (settings.modes as usize).min(n);
    let p = n.min((2 * q).max(q + 8));
    let kd = shifted.diagonal();
    let bd = b.diagonal();
    // Start vectors: diag(|B|), then unit vectors at the largest |B_ii|/K_ii,
    // the last one pseudo-random.
    let mut ratios: Vec<(usize, f64)> = (0..n)
        .map(|i| (i, bd[i].abs() / kd[i].abs().max(f64::MIN_POSITIVE)))
        .collect();
    ratios.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut seed = 0x5eed_u64;
    let mut x = DMatrix::<f64>::zeros(n, p);
    for i in 0..n {
        x[(i, 0)] = bd[i].abs() + 1.0e-3 * lcg(&mut seed).abs() * bd[i].abs().max(1.0e-300);
    }
    for col in 1..p {
        if col + 1 == p {
            for i in 0..n {
                x[(i, col)] = lcg(&mut seed);
            }
        } else if let Some(&(i, _)) = ratios.get(col - 1) {
            x[(i, col)] = 1.0;
        }
    }
    let mut previous: Vec<f64> = Vec::new();
    let mut previous_negative: Option<f64> = None;
    let mut negative_converged = false;
    let mut iterations = 0;
    let mut converged = false;
    let mut ritz: Vec<(f64, Vec<f64>)> = Vec::new();
    while iterations < settings.max_iterations {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return empty(BucklingState::NotConverged);
        }
        iterations += 1;
        let cols = x.ncols();
        let mut y = DMatrix::<f64>::zeros(n, cols);
        let mut xb = DMatrix::<f64>::zeros(n, cols);
        for c in 0..cols {
            let column: Vec<f64> = x.column(c).iter().copied().collect();
            let mut bx = b.multiply(&column);
            let mut solved = factor.solve(&bx);
            // Unit scale per column, so that the dependence test below sees
            // directions and not the spread of the factors (a column scales
            // with 1/λ and the projected K with 1/λ²).
            let scale = solved.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
            if scale > 0.0 && scale.is_finite() {
                bx.iter_mut().for_each(|v| *v /= scale);
                solved.iter_mut().for_each(|v| *v /= scale);
            }
            for i in 0..n {
                y[(i, c)] = bx[i];
                xb[(i, c)] = solved[i];
            }
        }
        let kr = xb.transpose() * &y;
        let kr = (&kr + kr.transpose()) * 0.5;
        let mut bxb = DMatrix::<f64>::zeros(n, cols);
        for c in 0..cols {
            let column: Vec<f64> = xb.column(c).iter().copied().collect();
            let v = b.multiply(&column);
            for i in 0..n {
                bxb[(i, c)] = v[i];
            }
        }
        let br = xb.transpose() * &bxb;
        let br = (&br + br.transpose()) * 0.5;
        // K-orthonormal basis of the subspace (drops dependent directions).
        let ke = SymmetricEigen::new(kr);
        let dmax = ke.eigenvalues.iter().fold(0.0_f64, |m, v| m.max(*v));
        if !(dmax.is_finite() && dmax > 0.0) {
            return empty(BucklingState::NotConverged);
        }
        let keep: Vec<usize> = (0..cols)
            .filter(|&i| ke.eigenvalues[i] > 1.0e-12 * dmax)
            .collect();
        let mut t = DMatrix::<f64>::zeros(cols, keep.len());
        for (j, &i) in keep.iter().enumerate() {
            let s = 1.0 / ke.eigenvalues[i].sqrt();
            for r in 0..cols {
                t[(r, j)] = ke.eigenvectors[(r, i)] * s;
            }
        }
        let projected = t.transpose() * &br * &t;
        let projected = (&projected + projected.transpose()) * 0.5;
        let be = SymmetricEigen::new(projected);
        let z = &t * &be.eigenvectors;
        let mut x_new = &xb * &z;
        let mu: Vec<f64> = be.eigenvalues.iter().copied().collect();
        // Refill dropped directions with fresh pseudo-random vectors.
        if x_new.ncols() < p {
            let missing = p - x_new.ncols();
            let mut extended = DMatrix::<f64>::zeros(n, p);
            extended
                .view_mut((0, 0), (n, x_new.ncols()))
                .copy_from(&x_new);
            for c in 0..missing {
                for i in 0..n {
                    extended[(i, x_new.ncols() + c)] = lcg(&mut seed);
                }
            }
            x_new = extended;
        }
        let mumax = mu.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
        let mut positive: Vec<(f64, usize)> = mu
            .iter()
            .enumerate()
            .filter(|(_, m)| **m > 1.0e-12 * mumax)
            .map(|(i, m)| (*m, i))
            .collect();
        positive.sort_by(|a, b| b.0.total_cmp(&a.0));
        positive.truncate(q);
        let negative = mu
            .iter()
            .copied()
            .filter(|m| *m < -1.0e-12 * mumax)
            .fold(None::<f64>, |acc, m| Some(acc.map_or(m, |a| a.min(m))));
        // ν = 1/(λ − σ) ⇒ λ = σ + 1/ν.
        let factors: Vec<f64> = positive.iter().map(|(m, _)| sigma + 1.0 / m).collect();
        ritz = positive
            .iter()
            .map(|(m, i)| (sigma + 1.0 / m, x_new.column(*i).iter().copied().collect()))
            .collect();
        let close = |a: f64, b: f64| (a - b).abs() <= settings.tolerance * a.abs().max(b.abs());
        let same_count = factors.len() == previous.len();
        let positive_converged =
            same_count && factors.iter().zip(&previous).all(|(a, b)| close(*a, *b));
        let negative_value = negative.map(|m| sigma + 1.0 / m);
        negative_converged = match (negative_value, previous_negative) {
            (Some(a), Some(b)) => close(a, b),
            _ => false,
        };
        previous = factors;
        previous_negative = negative_value;
        x = x_new;
        // The negative end is not dominant after the shift: it is reported
        // when it converged, and never waited for.
        if positive_converged && iterations > 1 {
            converged = true;
            break;
        }
    }
    if !converged {
        return EigenOutcome {
            state: BucklingState::NotConverged,
            iterations,
            positive: Vec::new(),
            negative: None,
            sturm_check_passed: false,
        };
    }
    let negative = previous_negative.filter(|_| negative_converged);
    // λ₁ ∈ (σ, 1,25σ] was bracketed: a subspace without a positive factor
    // did not find it.
    if ritz.is_empty() {
        return EigenOutcome {
            state: BucklingState::NotConverged,
            iterations,
            positive: Vec::new(),
            negative,
            sturm_check_passed: false,
        };
    }
    let lambda1 = ritz[0].0;
    let delta = (100.0 * settings.tolerance).max(1.0e-6);
    let sturm_check_passed = sturm_confirms_first(k, b, lambda1, delta, pivot_tolerance);
    EigenOutcome {
        state: if sturm_check_passed {
            BucklingState::Converged
        } else {
            BucklingState::NotConverged
        },
        iterations,
        positive: ritz,
        negative,
        sturm_check_passed,
    }
}

/// Sturm confirmation that `lambda1` is the first positive factor: no factor
/// in (0, λ₁(1 − δ)] (K − λ₁(1 − δ)B positive definite) and at least one in
/// (0, λ₁(1 + δ)] (K − λ₁(1 + δ)B not positive definite).
pub fn sturm_confirms_first(
    k: &SymmetricTriplets,
    b: &SymmetricTriplets,
    lambda1: f64,
    delta: f64,
    pivot_tolerance: f64,
) -> bool {
    lambda1.is_finite()
        && lambda1 > 0.0
        && positive_definite_shift(k, b, lambda1 * (1.0 - delta), pivot_tolerance)
        && !positive_definite_shift(k, b, lambda1 * (1.0 + delta), pivot_tolerance)
}

/// Multiplicity of each factor: number of factors within the relative tolerance.
pub fn multiplicities(factors: &[f64]) -> Vec<u32> {
    factors
        .iter()
        .map(|a| {
            factors
                .iter()
                .filter(|b| (*a - **b).abs() <= MULTIPLICITY_TOLERANCE * a.abs())
                .count() as u32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// K = I, B = diag(1/2, 1/5, −1): factors 2, 5 and −1, known in closed form.
    fn diagonal() -> (SymmetricTriplets, SymmetricTriplets) {
        let mut k = SymmetricTriplets::new(3);
        let mut b = SymmetricTriplets::new(3);
        for (i, v) in [0.5, 0.2, -1.0].into_iter().enumerate() {
            k.add_upper(i, i, 1.0);
            b.add_upper(i, i, v);
        }
        (k, b)
    }

    #[test]
    fn sturm_check_rejects_a_factor_that_is_not_the_first() {
        let (k, b) = diagonal();
        assert!(sturm_confirms_first(&k, &b, 2.0, 1.0e-6, 1.0e-12));
        // The second factor, or a value between factors, is refused.
        assert!(!sturm_confirms_first(&k, &b, 5.0, 1.0e-6, 1.0e-12));
        assert!(!sturm_confirms_first(&k, &b, 3.0, 1.0e-6, 1.0e-12));
        assert!(!sturm_confirms_first(&k, &b, 1.0, 1.0e-6, 1.0e-12));
        assert!(!sturm_confirms_first(&k, &b, -1.0, 1.0e-6, 1.0e-12));
    }

    #[test]
    fn shift_separates_the_first_positive_factor_from_a_closer_negative_one() {
        let (k, b) = diagonal();
        let outcome = buckling(
            &k,
            &b,
            &BucklingSettings::default(),
            1.0e-12,
            &AtomicBool::new(false),
        );
        assert_eq!(outcome.state, BucklingState::Converged);
        assert!(outcome.sturm_check_passed);
        assert!((outcome.positive[0].0 - 2.0).abs() < 1.0e-8);
        // Without any compression there is no critical factor, never "no compression".
        let mut tension = SymmetricTriplets::new(3);
        for i in 0..3 {
            tension.add_upper(i, i, -1.0);
        }
        let outcome = buckling(
            &k,
            &tension,
            &BucklingSettings::default(),
            1.0e-12,
            &AtomicBool::new(false),
        );
        assert_eq!(outcome.state, BucklingState::NoCriticalFactor);
    }
}
