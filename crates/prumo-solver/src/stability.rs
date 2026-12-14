//! Elastic bifurcation (linearized buckling) of the free system (PRU-026):
//! K φ = λ B φ with B = −Kg(N) built from the axial forces of a reference
//! state. λ multiplies the loads of the case.
//!
//! Method: subspace iteration (Bathe) written for the Prumo. Each iteration
//! solves K X̄ = B X with the skyline LDLᵀ factor of K, projects K and B on the
//! subspace (Rayleigh-Ritz, dense symmetric eigenproblems of nalgebra on the
//! projected matrices) and converges on the requested factors. B is
//! indefinite, so the iteration targets the largest |1/λ|; positive and
//! negative factors are kept apart. A Sturm check (positive definiteness of
//! K − σB just below and above λ₁, by the same LDLᵀ without pivoting)
//! confirms that no smaller positive factor was missed.
use crate::nonlinear_contract::{BucklingSettings, BucklingState};
use crate::sparse::{self, FactorOutcome, SkylineFactor, SymmetricTriplets};
use nalgebra::{DMatrix, SymmetricEigen};
use std::sync::atomic::AtomicBool;

pub const METHOD: &str = "Iteração de subespaço (Bathe) com fatoração LDLᵀ em perfil de K, projeção de Rayleigh-Ritz e conferência de Sturm por definição positiva de K − σB";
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
    match sparse::factor(
        matrix,
        order,
        pivot_tolerance,
        1,
        &AtomicBool::new(false),
    ) {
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
        return empty(BucklingState::NoCompression);
    }
    let Some(factor) = factor_spd(k, pivot_tolerance) else {
        return empty(BucklingState::Mechanism);
    };
    let q = (settings.modes as usize).min(n);
    let p = n.min((2 * q).max(q + 8));
    let kd = k.diagonal();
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
            extended.view_mut((0, 0), (n, x_new.ncols())).copy_from(&x_new);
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
        let factors: Vec<f64> = positive.iter().map(|(m, _)| 1.0 / m).collect();
        ritz = positive
            .iter()
            .map(|(m, i)| (1.0 / m, x_new.column(*i).iter().copied().collect()))
            .collect();
        let close = |a: f64, b: f64| (a - b).abs() <= settings.tolerance * a.abs().max(b.abs());
        let same_count = factors.len() == previous.len();
        let positive_converged =
            same_count && factors.iter().zip(&previous).all(|(a, b)| close(*a, *b));
        let negative_value = negative.map(|m| 1.0 / m);
        let negative_converged = match (negative_value, previous_negative) {
            (None, None) => true,
            (Some(a), Some(b)) => close(a, b),
            _ => false,
        };
        previous = factors;
        previous_negative = negative_value;
        x = x_new;
        if positive_converged && negative_converged && iterations > 1 {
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
    if ritz.is_empty() {
        return EigenOutcome {
            state: BucklingState::NoCompression,
            iterations,
            positive: Vec::new(),
            negative: previous_negative,
            sturm_check_passed: false,
        };
    }
    let lambda1 = ritz[0].0;
    let delta = (100.0 * settings.tolerance).max(1.0e-6);
    let sturm_check_passed =
        positive_definite_shift(k, b, lambda1 * (1.0 - delta), pivot_tolerance)
            && !positive_definite_shift(k, b, lambda1 * (1.0 + delta), pivot_tolerance);
    EigenOutcome {
        state: if sturm_check_passed {
            BucklingState::Converged
        } else {
            BucklingState::NotConverged
        },
        iterations,
        positive: ritz,
        negative: previous_negative,
        sturm_check_passed,
    }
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
