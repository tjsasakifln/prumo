//! Fiber sections: integration of uniaxial laws over the cross-section
//! (PRU-027).
//!
//! Coordinates y, z are member local axes measured from the analytical line.
//! The plane-section hypothesis gives the fiber strain
//! ε = ε0 − y·κz + z·κy, consistent with σ = N/A − Mz·y/Iz + My·z/Iy of the
//! linear engine: N = Σσ·A, Mz = −Σσ·y·A, My = Σσ·z·A. Shear and torsion are
//! not integrated (they stay elastic in the element, an explicit hypothesis).
use crate::constitutive::{LawModel, LawState, UniaxialLaw};
use nalgebra::{Matrix3, Vector3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

/// Maximum number of fibers of one section.
pub const MAX_FIBERS_PER_SECTION: usize = 20_000;
/// Maximum number of points of a moment-curvature study.
pub const MAX_STUDY_POINTS: usize = 10_000;
const AXIAL_ITERATIONS: usize = 100;
/// Smallest axial tangent dN/dε0 at a root, relative to the initial EA, for
/// the root to be unique (review N2). On a plateau (concrete at fc, a fully
/// yielded section) N(ε0) = N has a whole interval of roots and the point
/// found would depend on the starting value.
pub const AXIAL_UNIQUENESS_RATIO: f64 = 1.0e-9;
/// `stopped` value of a study ended at a point whose normal force does not
/// determine ε0.
pub const STOP_NOT_UNIQUE: &str = "axial_state_not_unique";

/// Rectangle [y_min, y_max] × [z_min, z_max] divided into equal fibers with
/// the midpoint rule.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FiberPatch {
    pub law: String,
    pub y_min_m: f64,
    pub y_max_m: f64,
    pub z_min_m: f64,
    pub z_max_m: f64,
    pub divisions_y: u32,
    pub divisions_z: u32,
}

/// Concentrated fiber (reinforcing bar, flange idealization).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FiberPoint {
    pub law: String,
    pub y_m: f64,
    pub z_m: f64,
    pub area_m2: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FiberSection {
    pub id: String,
    #[serde(default)]
    pub patches: Vec<FiberPatch>,
    #[serde(default)]
    pub points: Vec<FiberPoint>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BendingAxis {
    /// Curvature κz, moment Mz (bending in the local x-y plane).
    Z,
    /// Curvature κy, moment My (bending in the local x-z plane).
    Y,
}

/// Fiber after discretization.
#[derive(Clone, Copy, Debug)]
pub struct Fiber {
    pub law: usize,
    pub y: f64,
    pub z: f64,
    pub area: f64,
}

impl FiberSection {
    /// Fiber count without allocating them.
    pub fn fiber_count(&self) -> usize {
        self.patches
            .iter()
            .map(|p| (p.divisions_y as usize).saturating_mul(p.divisions_z as usize))
            .fold(self.points.len(), usize::saturating_add)
    }

    /// Checks geometry and law references. `laws` maps law id → index.
    pub fn validate(&self, laws: &BTreeMap<&str, usize>) -> Result<(), String> {
        if self.patches.is_empty() && self.points.is_empty() {
            return Err("seção sem fibras".into());
        }
        let count = self.fiber_count();
        if count > MAX_FIBERS_PER_SECTION {
            return Err(format!(
                "{count} fibras, acima do limite de {MAX_FIBERS_PER_SECTION}"
            ));
        }
        let ok = |v: f64| v.is_finite() && v.abs() <= 1.0e3;
        for p in &self.patches {
            if !laws.contains_key(p.law.as_str()) {
                return Err(format!("lei '{}' inexistente", p.law));
            }
            if ![p.y_min_m, p.y_max_m, p.z_min_m, p.z_max_m]
                .into_iter()
                .all(ok)
                || p.y_max_m <= p.y_min_m
                || p.z_max_m <= p.z_min_m
                || p.divisions_y == 0
                || p.divisions_z == 0
            {
                return Err(
                    "retângulo de fibras com limites crescentes e divisões positivas".into(),
                );
            }
        }
        for p in &self.points {
            if !laws.contains_key(p.law.as_str()) {
                return Err(format!("lei '{}' inexistente", p.law));
            }
            if !ok(p.y_m) || !ok(p.z_m) || !(p.area_m2.is_finite() && p.area_m2 > 0.0) {
                return Err("fibra pontual com posição finita e área positiva".into());
            }
        }
        Ok(())
    }

    /// Discretized fibers (call after `validate`).
    pub fn fibers(&self, laws: &BTreeMap<&str, usize>) -> Vec<Fiber> {
        let mut out = Vec::with_capacity(self.fiber_count());
        for p in &self.patches {
            let law = laws[p.law.as_str()];
            let dy = (p.y_max_m - p.y_min_m) / f64::from(p.divisions_y);
            let dz = (p.z_max_m - p.z_min_m) / f64::from(p.divisions_z);
            for i in 0..p.divisions_y {
                for j in 0..p.divisions_z {
                    out.push(Fiber {
                        law,
                        y: p.y_min_m + (f64::from(i) + 0.5) * dy,
                        z: p.z_min_m + (f64::from(j) + 0.5) * dz,
                        area: dy * dz,
                    });
                }
            }
        }
        for p in &self.points {
            out.push(Fiber {
                law: laws[p.law.as_str()],
                y: p.y_m,
                z: p.z_m,
                area: p.area_m2,
            });
        }
        out
    }
}

/// Section response for generalized strains e = (ε0, κz, κy).
#[derive(Clone, Debug)]
pub struct SectionResponse {
    /// (N, Mz, My).
    pub forces: Vector3<f64>,
    /// ∂(N, Mz, My)/∂(ε0, κz, κy).
    pub tangent: Matrix3<f64>,
    pub states: Vec<LawState>,
    pub inelastic_fibers: usize,
    pub outside_fibers: usize,
    pub max_abs_strain: f64,
    /// Fibers on a descending branch (negative tangent).
    pub softening_fibers: usize,
    /// Stretched fibers that carry no stress and have no tangent (crack
    /// fully open). With `softening_fibers`, marks where a fiber enters or
    /// leaves the descending branch (limit-point sampling, review N5).
    pub released_fibers: usize,
}

/// Integrates the laws over the fibers from the committed states.
pub fn respond(
    fibers: &[Fiber],
    laws: &[UniaxialLaw],
    committed: &[LawState],
    strains: Vector3<f64>,
    h: f64,
) -> SectionResponse {
    let mut forces = Vector3::zeros();
    let mut tangent = Matrix3::zeros();
    let mut states = Vec::with_capacity(fibers.len());
    let (mut inelastic, mut outside, mut max_abs) = (0, 0, 0.0_f64);
    let (mut softening, mut released) = (0, 0);
    for (fiber, state) in fibers.iter().zip(committed) {
        let strain = strains[0] - fiber.y * strains[1] + fiber.z * strains[2];
        let law: &LawModel = &laws[fiber.law].model;
        let r = law.evaluate(state, strain, h);
        let g = Vector3::new(1.0, -fiber.y, fiber.z);
        forces += g * (r.value * fiber.area);
        tangent += g * g.transpose() * (r.tangent * fiber.area);
        states.push(r.state);
        inelastic += usize::from(r.inelastic);
        outside += usize::from(r.outside_domain);
        softening += usize::from(r.tangent < 0.0);
        released += usize::from(strain > 0.0 && r.value == 0.0 && r.tangent == 0.0);
        max_abs = max_abs.max(strain.abs());
    }
    SectionResponse {
        forces,
        tangent,
        states,
        inelastic_fibers: inelastic,
        outside_fibers: outside,
        max_abs_strain: max_abs,
        softening_fibers: softening,
        released_fibers: released,
    }
}

/// Moment-curvature study: imposed curvature path at constant axial force.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SectionStudy {
    pub id: String,
    pub section: String,
    pub axis: BendingAxis,
    /// Constant axial force (N, tension positive) kept by iterating on ε0.
    pub axial_force_n: f64,
    /// Imposed curvature path (1/m); reversals describe cycles.
    pub curvatures_per_m: Vec<f64>,
    /// Length represented by the section for crack-band laws (m).
    pub characteristic_length_m: f64,
    /// Relative tolerance on the axial force.
    pub tolerance: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MomentCurvaturePoint {
    pub curvature_per_m: f64,
    /// Moment about the studied axis (N·m).
    pub moment_nm: f64,
    /// Moment about the other axis (N·m), non-zero for unsymmetric sections.
    pub cross_moment_nm: f64,
    pub axial_strain: f64,
    pub axial_force_n: f64,
    /// Secant flexural stiffness M/κ (N·m²); `None` at κ = 0.
    pub secant_stiffness_nm2: Option<f64>,
    pub tangent_stiffness_nm2: f64,
    pub iterations: u32,
    pub converged: bool,
    pub inelastic_fibers: usize,
    pub outside_domain_fibers: usize,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SectionStudyResult {
    pub id: String,
    pub section: String,
    pub axis: BendingAxis,
    pub axial_force_n: f64,
    pub fibers: usize,
    /// Initial flexural stiffness about the axis at constant normal force
    /// (condensed, N·m²); Σ E0·A·d² about the elastic centroid.
    pub initial_stiffness_nm2: f64,
    pub points: Vec<MomentCurvaturePoint>,
    /// Every point converged and stayed inside the domain of the laws.
    pub complete: bool,
    /// Why the diagram stops before the last curvature (`not_converged`,
    /// `outside_domain`, `axial_state_not_unique` or `cancelled`); the failed
    /// point is not in `points`.
    pub stopped: Option<String>,
    pub path_dependent: bool,
}

/// Runs a moment-curvature study (call after validating section and laws).
pub fn moment_curvature(
    study: &SectionStudy,
    fibers: &[Fiber],
    laws: &[UniaxialLaw],
) -> SectionStudyResult {
    moment_curvature_with(study, fibers, laws, &AtomicBool::new(false))
}

/// [`moment_curvature`] that stops (`stopped: cancelled`) when `cancel` is set.
pub fn moment_curvature_with(
    study: &SectionStudy,
    fibers: &[Fiber],
    laws: &[UniaxialLaw],
    cancel: &AtomicBool,
) -> SectionStudyResult {
    let (bend, cross) = match study.axis {
        BendingAxis::Z => (1, 2),
        BendingAxis::Y => (2, 1),
    };
    let virgin = vec![LawState::default(); fibers.len()];
    let initial = respond(
        fibers,
        laws,
        &virgin,
        Vector3::zeros(),
        study.characteristic_length_m,
    );
    let mut committed = virgin;
    let mut stop: Option<String> = None;
    let mut axial = 0.0;
    let mut points = Vec::with_capacity(study.curvatures_per_m.len());
    let mut path_dependent = false;
    let scale = laws_scale(fibers, laws).max(study.axial_force_n.abs());
    for &kappa in &study.curvatures_per_m {
        if cancel.load(Ordering::Acquire) {
            stop = Some("cancelled".to_string());
            break;
        }
        let at = |e0: f64| {
            let mut e = Vector3::zeros();
            e[0] = e0;
            e[bend] = kappa;
            respond(fibers, laws, &committed, e, study.characteristic_length_m)
        };
        let target = study.axial_force_n;
        let tol = study.tolerance * scale;
        let mut r = at(axial);
        let mut iterations = 0;
        let mut converged = (r.forces[0] - target).abs() <= tol;
        // Newton on ε0, with a bracketing fallback when the axial tangent
        // vanishes or the iteration leaves the bracket.
        let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
        while !converged && iterations < AXIAL_ITERATIONS as u32 {
            iterations += 1;
            let g = r.forces[0] - target;
            if g > 0.0 {
                hi = hi.min(axial);
            } else {
                lo = lo.max(axial);
            }
            let ea = r.tangent[(0, 0)];
            let mut next = if ea > 0.0 { axial - g / ea } else { f64::NAN };
            if !(next.is_finite() && next > lo && next < hi) {
                next = match (lo.is_finite(), hi.is_finite()) {
                    (true, true) => 0.5 * (lo + hi),
                    (true, false) => lo + (lo.abs()).max(1.0e-4),
                    (false, true) => hi - (hi.abs()).max(1.0e-4),
                    (false, false) => axial,
                };
            }
            axial = next;
            r = at(axial);
            converged = (r.forces[0] - target).abs() <= tol;
        }
        // The study stops at the first point without convergence of the
        // normal force or with a fiber outside the domain of its law: that
        // point is not part of the diagram (review M3).
        if !converged {
            stop = Some("not_converged".to_string());
            break;
        }
        if r.outside_fibers > 0 {
            stop = Some("outside_domain".to_string());
            break;
        }
        // The root must be unique: dN/dε0 > 0 (review N2).
        let unique = r.tangent[(0, 0)] > AXIAL_UNIQUENESS_RATIO * initial.tangent[(0, 0)].abs();
        if !unique {
            stop = Some(STOP_NOT_UNIQUE.to_string());
            break;
        }
        let moment = if bend == 1 { r.forces[1] } else { r.forces[2] };
        let tangent = condensed(&r.tangent, bend);
        points.push(MomentCurvaturePoint {
            curvature_per_m: kappa,
            moment_nm: moment,
            cross_moment_nm: r.forces[cross],
            axial_strain: axial,
            axial_force_n: r.forces[0],
            secant_stiffness_nm2: (kappa != 0.0).then(|| moment / kappa),
            tangent_stiffness_nm2: tangent,
            iterations,
            converged,
            inelastic_fibers: r.inelastic_fibers,
            outside_domain_fibers: r.outside_fibers,
        });
        path_dependent |=
            r.inelastic_fibers > 0 && fibers.iter().any(|f| laws[f.law].model.path_dependent());
        committed = r.states;
    }
    let complete = points.len() == study.curvatures_per_m.len()
        && points
            .iter()
            .all(|p| p.converged && p.outside_domain_fibers == 0);
    SectionStudyResult {
        id: study.id.clone(),
        section: study.section.clone(),
        axis: study.axis,
        axial_force_n: study.axial_force_n,
        fibers: fibers.len(),
        initial_stiffness_nm2: condensed(&initial.tangent, bend),
        points,
        complete,
        stopped: stop,
        path_dependent,
    }
}

/// Flexural tangent at constant normal force about axis `k` (1: z, 2: y):
/// K_kk − K_k0·K_0k/K_00, the stiffness comparable with Ec·Icr in a cracked
/// section. With no axial tangent the diagonal term is returned.
pub fn condensed(t: &Matrix3<f64>, k: usize) -> f64 {
    if t[(0, 0)] > 0.0 {
        t[(k, k)] - t[(k, 0)] * t[(0, k)] / t[(0, 0)]
    } else {
        t[(k, k)]
    }
}

/// Axial force scale Σ|E0|·A·1e-3 used as reference for the tolerance.
fn laws_scale(fibers: &[Fiber], laws: &[UniaxialLaw]) -> f64 {
    fibers
        .iter()
        .map(|f| laws[f.law].model.initial_modulus().abs() * f.area * 1.0e-3)
        .sum::<f64>()
        .max(1.0)
}
