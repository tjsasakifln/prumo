//! Co-rotational bar for large displacements and rotations with small
//! strains (PRU-026), written for the Prumo.
//!
//! - Nodes carry a position and a rotation matrix (updated multiplicatively by
//!   spin increments, global axes). Increments of rotation are spins and the
//!   applied couples are their conjugates (fixed global vectors).
//! - Element frame: x along the current chord; the reference for y is the
//!   mean of the initial local y carried by the two node triads.
//! - Deformational (local) quantities: elongation l − L₀ and the rotation
//!   vectors log(E·Rᵢ·E₀ᵀ) of each end relative to the element frame. The
//!   local end forces are the linear segment stiffness at L₀ times these.
//! - Global internal forces follow from virtual work with the spin of the
//!   element frame, so they are exactly self-equilibrated in the current
//!   geometry. The variation of the local rotation is taken as E(δθ − δω),
//!   valid for small local rotations (checked against a declared limit).
//! - The tangent is the central-difference derivative of these internal
//!   forces (consistent with them up to the difference error), symmetrized.
use crate::element::{Kind, Matrix12, Props, Vector12, local_stiffness, skew};
use nalgebra::{Matrix3, Vector3};

pub fn exp_so3(v: &Vector3<f64>) -> Matrix3<f64> {
    let angle = v.norm();
    let k = skew(*v);
    if angle < 1.0e-8 {
        return Matrix3::identity() + k + k * k * 0.5;
    }
    Matrix3::identity()
        + k * (angle.sin() / angle)
        + k * k * ((1.0 - angle.cos()) / (angle * angle))
}

pub fn log_so3(r: &Matrix3<f64>) -> Vector3<f64> {
    let cos = ((r.trace() - 1.0) / 2.0).clamp(-1.0, 1.0);
    let angle = cos.acos();
    let w = Vector3::new(
        r[(2, 1)] - r[(1, 2)],
        r[(0, 2)] - r[(2, 0)],
        r[(1, 0)] - r[(0, 1)],
    );
    if angle < 1.0e-8 {
        return w * 0.5;
    }
    if std::f64::consts::PI - angle < 1.0e-6 {
        // Near π: R + I ≈ 2·a·aᵀ; take the column of the largest diagonal.
        let b = (r + Matrix3::identity()) * 0.5;
        let i = (0..3)
            .max_by(|x, y| b[(*x, *x)].total_cmp(&b[(*y, *y)]))
            .unwrap_or(0);
        let mut axis: Vector3<f64> = b.column(i).into_owned() / b[(i, i)].max(1.0e-300).sqrt();
        // Sign: agree with the antisymmetric part when it is informative.
        if axis.dot(&w) < 0.0 {
            axis = -axis;
        }
        return axis.normalize() * angle;
    }
    w * (angle / (2.0 * angle.sin()))
}

#[derive(Clone, Debug)]
pub struct CoBar {
    pub kind: Kind,
    pub props: Props,
    /// Initial flexible length.
    pub l0: f64,
    /// Initial frame, rows x, y, z.
    pub e0: Matrix3<f64>,
    k: Matrix12,
}

/// Current state of the two ends of a bar.
#[derive(Clone, Copy, Debug)]
pub struct EndState {
    pub position: Vector3<f64>,
    pub rotation: Matrix3<f64>,
}

pub struct CoForces {
    /// Global internal forces [f_a, m_a, f_b, m_b].
    pub global: Vector12,
    /// Local end forces in the current element frame (forces exerted by
    /// the nodes on the bar, local dof order).
    pub local: Vector12,
    /// Current element frame (rows).
    pub frame: Matrix3<f64>,
    pub max_local_rotation: f64,
}

impl CoBar {
    pub fn new(kind: Kind, props: Props, l0: f64, e0: Matrix3<f64>) -> Self {
        Self {
            kind,
            props,
            l0,
            e0,
            k: local_stiffness(&props, l0, kind),
        }
    }

    /// Internal forces for the end states and the (load-scaled) pretension.
    pub fn forces(&self, a: &EndState, b: &EndState, pretension_n: f64) -> CoForces {
        let chord = b.position - a.position;
        let l = chord.norm();
        let e1 = chord / l;
        if self.kind == Kind::Truss {
            let n = self.props.e * self.props.area * (l - self.l0) / self.l0 + pretension_n;
            let mut global = Vector12::zeros();
            global.fixed_rows_mut::<3>(0).copy_from(&(-n * e1));
            global.fixed_rows_mut::<3>(6).copy_from(&(n * e1));
            let mut local = Vector12::zeros();
            local[0] = -n;
            local[6] = n;
            let any = if e1.x.abs() < 0.9 {
                Vector3::x()
            } else {
                Vector3::y()
            };
            let e3 = e1.cross(&any).normalize();
            let e2 = e3.cross(&e1);
            return CoForces {
                global,
                local,
                frame: Matrix3::from_rows(&[e1.transpose(), e2.transpose(), e3.transpose()]),
                max_local_rotation: 0.0,
            };
        }
        let y0: Vector3<f64> = self.e0.row(1).transpose();
        let q = (a.rotation * y0 + b.rotation * y0) * 0.5;
        let e3 = e1.cross(&q).normalize();
        let e2 = e3.cross(&e1);
        let frame = Matrix3::from_rows(&[e1.transpose(), e2.transpose(), e3.transpose()]);
        let theta_a = log_so3(&(frame * a.rotation * self.e0.transpose()));
        let theta_b = log_so3(&(frame * b.rotation * self.e0.transpose()));
        let mut d = Vector12::zeros();
        d.fixed_rows_mut::<3>(3).copy_from(&theta_a);
        d[6] = l - self.l0;
        d.fixed_rows_mut::<3>(9).copy_from(&theta_b);
        let local = self.k * d;
        let n = local[6];
        let ma = Vector3::new(local[3], local[4], local[5]);
        let mb = Vector3::new(local[9], local[10], local[11]);
        let m = ma + mb;
        let fb = e1 * n + (e3 * m.y - e2 * m.z) / l;
        let mut global = Vector12::zeros();
        global.fixed_rows_mut::<3>(0).copy_from(&(-fb));
        global
            .fixed_rows_mut::<3>(3)
            .copy_from(&(frame.transpose() * ma - e1 * (m.x / 2.0)));
        global.fixed_rows_mut::<3>(6).copy_from(&fb);
        global
            .fixed_rows_mut::<3>(9)
            .copy_from(&(frame.transpose() * mb - e1 * (m.x / 2.0)));
        CoForces {
            global,
            local,
            frame,
            max_local_rotation: theta_a.norm().max(theta_b.norm()),
        }
    }

    /// Tangent (global, 12×12): analytic for axial bars, central differences
    /// of the internal forces for frames.
    pub fn tangent(&self, a: &EndState, b: &EndState, pretension_n: f64) -> Matrix12 {
        if self.kind == Kind::Truss {
            let chord = b.position - a.position;
            let l = chord.norm();
            let e = chord / l;
            let n = self.props.e * self.props.area * (l - self.l0) / self.l0 + pretension_n;
            let block = e * e.transpose() * (self.props.e * self.props.area / self.l0)
                + (Matrix3::identity() - e * e.transpose()) * (n / l);
            let mut k = Matrix12::zeros();
            k.fixed_view_mut::<3, 3>(0, 0).copy_from(&block);
            k.fixed_view_mut::<3, 3>(6, 6).copy_from(&block);
            k.fixed_view_mut::<3, 3>(0, 6).copy_from(&(-block));
            k.fixed_view_mut::<3, 3>(6, 0).copy_from(&(-block));
            return k;
        }
        let ht = 1.0e-6 * self.l0;
        let hr = 1.0e-6;
        let mut k = Matrix12::zeros();
        for dof in 0..12 {
            let perturbed = |sign: f64| {
                let (mut ea, mut eb) = (*a, *b);
                let target = if dof < 6 { &mut ea } else { &mut eb };
                let local = dof % 6;
                if local < 3 {
                    target.position[local] += sign * ht;
                } else {
                    let spin = Vector3::ith(local - 3, sign * hr);
                    target.rotation = exp_so3(&spin) * target.rotation;
                }
                self.forces(&ea, &eb, pretension_n).global
            };
            let h = if dof % 6 < 3 { ht } else { hr };
            let column = (perturbed(1.0) - perturbed(-1.0)) / (2.0 * h);
            k.set_column(dof, &column);
        }
        (k + k.transpose()) * 0.5
    }
}
