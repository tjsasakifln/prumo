//! Geometric (initial stress) stiffness of the bar segment and condensation
//! of the combined tangent K + Kg with the segment end conditions (PRU-026).
//!
//! Formulation (declared in the result):
//! - Frame segment: consistent geometric stiffness of the cubic Hermite
//!   (Euler-Bernoulli) interpolation for both bending planes, with constant
//!   axial force N over the segment (tension positive):
//!   δW = ∫ N (v'δv' + w'δw') dx + ∫ N (Ip/A) φ'δφ' dx.
//!   The torsional (Wagner) term uses the polar radius about the centroid,
//!   which assumes the shear centre at the centroid (doubly symmetric
//!   section). Bending-torsion coupling from end moments (lateral-torsional
//!   buckling) is not included. For Timoshenko segments the same Hermite
//!   functions are used (shear deformation is not included in Kg).
//! - Axial-only segment: string term N/L on both transverse translations.
use crate::element::{BarSegment, End, Kind, Matrix12, Vector12, fixed_end_forces};
use nalgebra::{DMatrix, DVector};

/// Local 12×12 geometric stiffness (dof order u, v, w, θx, θy, θz per end).
pub fn geometric_local(kind: Kind, length: f64, axial_n: f64, polar_over_area: f64) -> Matrix12 {
    let mut k = Matrix12::zeros();
    let l = length;
    let n = axial_n;
    if kind == Kind::Truss {
        for (a, b) in [(1, 7), (2, 8)] {
            k[(a, a)] = n / l;
            k[(b, b)] = n / l;
            k[(a, b)] = -n / l;
            k[(b, a)] = -n / l;
        }
        return k;
    }
    let set = |k: &mut Matrix12, i: usize, j: usize, v: f64| {
        k[(i, j)] = v;
        k[(j, i)] = v;
    };
    let c = n / l;
    // x-y plane: v (1, 7), θz = v' (5, 11).
    set(&mut k, 1, 1, c * 6.0 / 5.0);
    set(&mut k, 1, 5, c * l / 10.0);
    set(&mut k, 1, 7, -c * 6.0 / 5.0);
    set(&mut k, 1, 11, c * l / 10.0);
    set(&mut k, 5, 5, c * 2.0 * l * l / 15.0);
    set(&mut k, 5, 7, -c * l / 10.0);
    set(&mut k, 5, 11, -c * l * l / 30.0);
    set(&mut k, 7, 7, c * 6.0 / 5.0);
    set(&mut k, 7, 11, -c * l / 10.0);
    set(&mut k, 11, 11, c * 2.0 * l * l / 15.0);
    // x-z plane: w (2, 8), θy = −w' (4, 10).
    set(&mut k, 2, 2, c * 6.0 / 5.0);
    set(&mut k, 2, 4, -c * l / 10.0);
    set(&mut k, 2, 8, -c * 6.0 / 5.0);
    set(&mut k, 2, 10, -c * l / 10.0);
    set(&mut k, 4, 4, c * 2.0 * l * l / 15.0);
    set(&mut k, 4, 8, c * l / 10.0);
    set(&mut k, 4, 10, -c * l * l / 30.0);
    set(&mut k, 8, 8, c * 6.0 / 5.0);
    set(&mut k, 8, 10, c * l / 10.0);
    set(&mut k, 10, 10, c * 2.0 * l * l / 15.0);
    // Torsion (Wagner term).
    let t = c * polar_over_area;
    set(&mut k, 3, 3, t);
    set(&mut k, 9, 9, t);
    set(&mut k, 3, 9, -t);
    k
}

/// Segment tangent condensed on the node-side local dofs, with the data to
/// recover the full local end displacements and forces.
pub struct CondensedTangent {
    /// Full local tangent (before condensation).
    full: DMatrix<f64>,
    /// Condensed node-side tangent (12×12, local).
    pub k: DMatrix<f64>,
    p: DMatrix<f64>,
    q: DMatrix<f64>,
    /// (K_ab, K_bb⁻¹ K_ba, K_bb⁻¹) when there are internal dofs.
    internal: Option<(DMatrix<f64>, DMatrix<f64>, DMatrix<f64>)>,
}

/// Selectors of the node-side (P, 12×12) and internal (Q, 12×count) local
/// dofs of a segment, with its end springs (local index, internal index,
/// stiffness).
#[allow(clippy::type_complexity)]
fn internal_dofs(
    bar: &BarSegment,
) -> (DMatrix<f64>, DMatrix<f64>, Vec<(usize, usize, f64)>, usize) {
    let mut internal_of = [None; 12];
    let mut springs = Vec::new();
    let mut count = 0;
    for end in 0..2 {
        for dof in 0..6 {
            let index = 6 * end + dof;
            if bar.kind == Kind::Truss && dof != 0 {
                continue;
            }
            match bar.ends[end][dof] {
                End::Continuous => {}
                End::Released => {
                    internal_of[index] = Some(count);
                    count += 1;
                }
                End::Spring(stiffness) => {
                    internal_of[index] = Some(count);
                    springs.push((index, count, stiffness));
                    count += 1;
                }
            }
        }
    }
    let mut p = DMatrix::zeros(12, 12);
    let mut q = DMatrix::zeros(12, count);
    for (index, slot) in internal_of.iter().enumerate() {
        match slot {
            Some(b) => q[(index, *b)] = 1.0,
            None => p[(index, index)] = 1.0,
        }
    }
    (p, q, springs, count)
}

/// Local released or spring end dofs of a segment that are internal (not
/// connected to the node), as (end, dof) pairs in the order of the internal
/// unknowns of [`expanded`].
pub fn internal_end_dofs(bar: &BarSegment) -> Vec<(usize, usize)> {
    let (_, q, _, count) = internal_dofs(bar);
    (0..count)
        .map(|j| {
            let index = (0..12).find(|i| q[(*i, j)] != 0.0).unwrap_or(0);
            (index / 6, index % 6)
        })
        .collect()
}

/// Segment matrix without condensation: the 12 node-side local dofs followed
/// by the internal (released or spring) end dofs as separate unknowns. Linear
/// in `local`, so the eigenproblem K φ = λ B φ stays exact with released ends
/// (condensing K + λKg would make it nonlinear in λ). End springs are added
/// only when `springs` is true (elastic part).
pub fn expanded(bar: &BarSegment, local: &Matrix12, springs: bool) -> DMatrix<f64> {
    let (p, q, spring_list, count) = internal_dofs(bar);
    let full = DMatrix::from_column_slice(12, 12, local.as_slice());
    let mut out = DMatrix::zeros(12 + count, 12 + count);
    out.view_mut((0, 0), (12, 12))
        .copy_from(&(p.transpose() * &full * &p));
    if count > 0 {
        let kab = p.transpose() * &full * &q;
        out.view_mut((0, 12), (12, count)).copy_from(&kab);
        out.view_mut((12, 0), (count, 12))
            .copy_from(&kab.transpose());
        out.view_mut((12, 12), (count, count))
            .copy_from(&(q.transpose() * &full * &q));
    }
    if springs {
        for &(a, b, s) in &spring_list {
            out[(a, a)] += s;
            out[(a, 12 + b)] -= s;
            out[(12 + b, a)] -= s;
            out[(12 + b, 12 + b)] += s;
        }
    }
    out
}

impl CondensedTangent {
    /// Condenses `local` (12×12) with the released and spring ends of `bar`.
    /// `None` when the internal block is not positive definite (mechanism or
    /// local instability of a released end): never stiffened.
    pub fn new(bar: &BarSegment, local: &Matrix12) -> Option<Self> {
        let (p, q, springs, count) = internal_dofs(bar);
        let full = DMatrix::from_column_slice(12, 12, local.as_slice());
        let mut kaa = p.transpose() * &full * &p;
        if count == 0 {
            return Some(Self {
                full,
                k: kaa,
                p,
                q,
                internal: None,
            });
        }
        let mut kab = p.transpose() * &full * &q;
        let mut kbb = q.transpose() * &full * &q;
        for &(a, b, s) in &springs {
            kaa[(a, a)] += s;
            kab[(a, b)] -= s;
            kbb[(b, b)] += s;
        }
        let chol = kbb.clone().cholesky().filter(|c| {
            let l = c.l();
            (0..count).all(|i| l[(i, i)] * l[(i, i)] > 1.0e-10 * kbb[(i, i)].abs())
        })?;
        let kbb_inv_kba = chol.solve(&kab.transpose());
        let kbb_inv = chol.inverse();
        let condensed = &kaa - &kab * &kbb_inv_kba;
        Some(Self {
            full,
            k: (&condensed + condensed.transpose()) * 0.5,
            p,
            q,
            internal: Some((kab, kbb_inv_kba, kbb_inv)),
        })
    }

    /// Condensed fixed-end forces (node-side local) of local fixed-end forces.
    pub fn fixed_end_forces(&self, f: &Vector12) -> DVector<f64> {
        let fd = DVector::from_column_slice(f.as_slice());
        let fa = self.p.transpose() * &fd;
        match &self.internal {
            None => fa,
            Some((kab, _, kbb_inv)) => {
                let fb = self.q.transpose() * &fd;
                fa - kab * (kbb_inv * fb)
            }
        }
    }

    /// Full local flexible-end displacements and end forces (including the
    /// local fixed-end forces `f`) from node-side local displacements `a`.
    pub fn recover(&self, a: &DVector<f64>, f: &Vector12) -> (Vector12, Vector12) {
        let fd = DVector::from_column_slice(f.as_slice());
        let d = match &self.internal {
            None => &self.p * a,
            Some((_, kbb_inv_kba, kbb_inv)) => {
                let fb = self.q.transpose() * &fd;
                let b = -(kbb_inv_kba * a) - kbb_inv * fb;
                &self.p * a + &self.q * b
            }
        };
        let forces = &self.full * &d + fd;
        (
            Vector12::from_column_slice(d.as_slice()),
            Vector12::from_column_slice(forces.as_slice()),
        )
    }
}

/// Local fixed-end forces of a segment for a load case, plus the axial
/// pretension of a cable (an initial shortening ε₀ = −T₀/(EA), which pulls the
/// ends together with T₀ when they are held).
pub fn segment_fixed_end_forces(bar: &BarSegment, case: usize, pretension_n: f64) -> Vector12 {
    let mut f = fixed_end_forces(&bar.props, bar.length, bar.kind, &bar.loads[case]);
    if pretension_n != 0.0 {
        // Section force N = −f_start,x = f_end,x = T₀ (tension) with held ends.
        f[0] -= pretension_n;
        f[6] += pretension_n;
    }
    f
}
