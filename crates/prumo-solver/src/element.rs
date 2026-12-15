//! Element contract and the prismatic bar segment (frame and truss).
//!
//! An element contributes a symmetric matrix over the 6 degrees of freedom of
//! each of its nodes (global axes) and, per load case, the forces the nodes must
//! exert on it to keep its nodes fixed (fixed-end forces). Plates, shells and
//! constraint elements implement the same trait (issues 23 and 24).
use nalgebra::{DMatrix, DVector, Matrix3, SMatrix, SVector, Vector3};

pub type Matrix12 = SMatrix<f64, 12, 12>;
pub type Vector12 = SVector<f64, 12>;
pub type Vector6 = SVector<f64, 6>;

/// Which degree groups an element couples at one node: `[translations, rotations]`.
pub type NodeCoupling = [bool; 2];

pub trait Element: Send + Sync {
    /// Indices of the discrete nodes, in the order of the element matrix blocks.
    fn nodes(&self) -> &[usize];
    /// Translation/rotation groups coupled at each node. A group coupled by no
    /// element is inactive at that node and eliminated, never stiffened.
    fn coupling(&self) -> Vec<NodeCoupling>;
    /// Stiffness over 6 dofs per node, global axes (6n × 6n).
    fn stiffness(&self) -> DMatrix<f64>;
    /// Fixed-end forces for a load case (forces exerted on the element by its
    /// nodes, global axes, 6n). Equivalent nodal loads are their negative.
    fn fixed_end_forces(&self, case: usize) -> DVector<f64>;
    fn label(&self) -> &str;
}

pub fn skew(v: Vector3<f64>) -> Matrix3<f64> {
    Matrix3::new(0.0, -v.z, v.y, v.z, 0.0, -v.x, -v.y, v.x, 0.0)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Props {
    pub e: f64,
    pub g: f64,
    pub area: f64,
    pub iy: f64,
    pub iz: f64,
    pub j: f64,
    /// Effective shear areas; `None` means rigid in shear (Euler-Bernoulli).
    pub shear_y: Option<f64>,
    pub shear_z: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Frame,
    Truss,
}

/// Internal end condition of a segment end, in local axes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum End {
    Continuous,
    Released,
    Spring(f64),
}

/// Span action on a segment, local axes, positions measured from the segment start.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SpanLoad {
    /// Linear load per unit length from `w0` at s=0 to `w1` at s=L.
    Linear { w0: Vector3<f64>, w1: Vector3<f64> },
    Point {
        at: f64,
        force: Vector3<f64>,
        moment: Vector3<f64>,
    },
    /// Generalized initial strains: axial ε0, curvatures κy0, κz0 (My/EIy, Mz/EIz sense).
    Strain { axial: f64, ky: f64, kz: f64 },
}

/// Local 12×12 stiffness of a prismatic segment (dof order u, v, w, θx, θy, θz per end).
pub fn local_stiffness(p: &Props, length: f64, kind: Kind) -> Matrix12 {
    let mut k = Matrix12::zeros();
    let l = length;
    let ea = p.e * p.area / l;
    k[(0, 0)] = ea;
    k[(6, 6)] = ea;
    k[(0, 6)] = -ea;
    k[(6, 0)] = -ea;
    if kind == Kind::Truss {
        return k;
    }
    let gj = p.g * p.j / l;
    k[(3, 3)] = gj;
    k[(9, 9)] = gj;
    k[(3, 9)] = -gj;
    k[(9, 3)] = -gj;
    // Bending in x-y (v, θz) about z; φy = 12 E Iz / (G Ay L²).
    let phi_y = p
        .shear_y
        .map_or(0.0, |ay| 12.0 * p.e * p.iz / (p.g * ay * l * l));
    let ei = p.e * p.iz;
    let a = 12.0 * ei / (l.powi(3) * (1.0 + phi_y));
    let b = 6.0 * ei / (l * l * (1.0 + phi_y));
    let c = (4.0 + phi_y) * ei / (l * (1.0 + phi_y));
    let d = (2.0 - phi_y) * ei / (l * (1.0 + phi_y));
    let set = |k: &mut Matrix12, i: usize, j: usize, v: f64| {
        k[(i, j)] = v;
        k[(j, i)] = v;
    };
    set(&mut k, 1, 1, a);
    set(&mut k, 1, 5, b);
    set(&mut k, 1, 7, -a);
    set(&mut k, 1, 11, b);
    set(&mut k, 5, 5, c);
    set(&mut k, 5, 7, -b);
    set(&mut k, 5, 11, d);
    set(&mut k, 7, 7, a);
    set(&mut k, 7, 11, -b);
    set(&mut k, 11, 11, c);
    // Bending in x-z (w, θy) about y; θy = −dw/dx changes the coupling signs.
    let phi_z = p
        .shear_z
        .map_or(0.0, |az| 12.0 * p.e * p.iy / (p.g * az * l * l));
    let ei = p.e * p.iy;
    let a = 12.0 * ei / (l.powi(3) * (1.0 + phi_z));
    let b = 6.0 * ei / (l * l * (1.0 + phi_z));
    let c = (4.0 + phi_z) * ei / (l * (1.0 + phi_z));
    let d = (2.0 - phi_z) * ei / (l * (1.0 + phi_z));
    set(&mut k, 2, 2, a);
    set(&mut k, 2, 4, -b);
    set(&mut k, 2, 8, -a);
    set(&mut k, 2, 10, -b);
    set(&mut k, 4, 4, c);
    set(&mut k, 4, 8, b);
    set(&mut k, 4, 10, d);
    set(&mut k, 8, 8, a);
    set(&mut k, 8, 10, b);
    set(&mut k, 10, 10, c);
    k
}

/// Resultant (force, moment about x) of the loads acting on (x, L], for a
/// cantilever free at L, plus the same for [0, x]. Local axes.
pub fn loads_beyond(loads: &[SpanLoad], length: f64, x: f64) -> (Vector3<f64>, Vector3<f64>) {
    let ex = Vector3::x();
    let mut force = Vector3::zeros();
    let mut moment = Vector3::zeros();
    for load in loads {
        match *load {
            SpanLoad::Linear { w0, w1 } => {
                let c = (w1 - w0) / length;
                let l = length;
                force += w0 * (l - x) + c * (l * l - x * x) / 2.0;
                let first = w0 * (l - x).powi(2) / 2.0
                    + c * (l.powi(3) / 3.0 - x * l * l / 2.0 + x.powi(3) / 6.0);
                moment += ex.cross(&first);
            }
            SpanLoad::Point {
                at,
                force: f,
                moment: m,
            } => {
                if at > x {
                    force += f;
                    moment += (ex * (at - x)).cross(&f) + m;
                }
            }
            SpanLoad::Strain { .. } => {}
        }
    }
    (force, moment)
}

/// Resultant of the loads on [0, x] about the point x.
pub fn loads_before(loads: &[SpanLoad], length: f64, x: f64) -> (Vector3<f64>, Vector3<f64>) {
    let ex = Vector3::x();
    let mut force = Vector3::zeros();
    let mut moment = Vector3::zeros();
    for load in loads {
        match *load {
            SpanLoad::Linear { w0, w1 } => {
                let c = (w1 - w0) / length;
                force += w0 * x + c * x * x / 2.0;
                // ∫0^x (s − x) w(s) ds = −w0 x²/2 − c x³/6
                let first = -w0 * x * x / 2.0 - c * x.powi(3) / 6.0;
                moment += ex.cross(&first);
            }
            SpanLoad::Point {
                at,
                force: f,
                moment: m,
            } => {
                if at <= x {
                    force += f;
                    moment += (ex * (at - x)).cross(&f) + m;
                }
            }
            SpanLoad::Strain { .. } => {}
        }
    }
    (force, moment)
}

fn strains(loads: &[SpanLoad]) -> (f64, f64, f64) {
    loads.iter().fold((0.0, 0.0, 0.0), |acc, load| match *load {
        SpanLoad::Strain { axial, ky, kz } => (acc.0 + axial, acc.1 + ky, acc.2 + kz),
        _ => acc,
    })
}

/// Generalized compliance-weighted product S̄ᵀ C S + S̄ᵀ e0 at one section.
fn energy_density(p: &Props, kind: Kind, s: &Vector6, unit: &Vector6, e0: (f64, f64, f64)) -> f64 {
    let mut value = unit[0] * (s[0] / (p.e * p.area) + e0.0);
    if kind == Kind::Truss {
        return value;
    }
    if let Some(ay) = p.shear_y {
        value += unit[1] * s[1] / (p.g * ay);
    }
    if let Some(az) = p.shear_z {
        value += unit[2] * s[2] / (p.g * az);
    }
    value += unit[3] * s[3] / (p.g * p.j);
    value += unit[4] * (s[4] / (p.e * p.iy) + e0.1);
    value += unit[5] * (s[5] / (p.e * p.iz) + e0.2);
    value
}

const GAUSS: [(f64, f64); 4] = [
    (-0.861_136_311_594_052_6, 0.347_854_845_137_453_86),
    (-0.339_981_043_584_856_26, 0.652_145_154_862_546_1),
    (0.339_981_043_584_856_26, 0.652_145_154_862_546_1),
    (0.861_136_311_594_052_6, 0.347_854_845_137_453_86),
];

/// Fixed-end forces (forces exerted on the segment by its supports when both
/// ends are clamped), local axes. Computed by flexibility: the free-end
/// displacement Δ of the cantilever under the span actions (exact Gauss
/// integration of piecewise polynomials, shear compliance included when
/// declared) is cancelled by R_end = −K_ee Δ; the start follows from statics.
pub fn fixed_end_forces(p: &Props, length: f64, kind: Kind, loads: &[SpanLoad]) -> Vector12 {
    if loads.is_empty() {
        return Vector12::zeros();
    }
    let e0 = strains(loads);
    let mut breaks = vec![0.0, length];
    for load in loads {
        if let SpanLoad::Point { at, .. } = load {
            breaks.push(at.clamp(0.0, length));
        }
    }
    breaks.sort_by(f64::total_cmp);
    breaks.dedup();
    let mut delta = Vector6::zeros();
    let dof_count = if kind == Kind::Truss { 1 } else { 6 };
    for window in breaks.windows(2) {
        let (a, b) = (window[0], window[1]);
        if b - a <= 0.0 {
            continue;
        }
        for (xi, weight) in GAUSS {
            let x = 0.5 * (a + b) + 0.5 * (b - a) * xi;
            let (f, m) = loads_beyond(loads, length, x);
            let s = Vector6::new(f.x, f.y, f.z, m.x, m.y, m.z);
            for k in 0..dof_count {
                // Unit action at the free end: S̄ = (e_k, (L−x)e_x × e_k) or (0, e_k).
                let mut unit = Vector6::zeros();
                if k < 3 {
                    let ek = Vector3::ith(k, 1.0);
                    let lever = (Vector3::x() * (length - x)).cross(&ek);
                    unit[k] = 1.0;
                    unit[3] = lever.x;
                    unit[4] = lever.y;
                    unit[5] = lever.z;
                } else {
                    unit[k] = 1.0;
                }
                delta[k] += 0.5 * (b - a) * weight * energy_density(p, kind, &s, &unit, e0);
            }
        }
    }
    let k = local_stiffness(p, length, kind);
    let kee = k.fixed_view::<6, 6>(6, 6).into_owned();
    let r_end = if kind == Kind::Truss {
        let mut r = Vector6::zeros();
        r[0] = -kee[(0, 0)] * delta[0];
        r
    } else {
        -kee * delta
    };
    // Resultant of every load on the segment about its start, including point
    // loads applied exactly at the start (at = 0), which `loads_beyond` leaves
    // out because they produce no deformation of the segment.
    let (mut total_force, mut total_moment_at_end) = loads_beyond(loads, length, 0.0);
    for load in loads {
        if let SpanLoad::Point {
            at,
            force: f,
            moment: m,
        } = *load
            && at <= 0.0
        {
            total_force += f;
            total_moment_at_end += (Vector3::x() * at).cross(&f) + m;
        }
    }
    // Equilibrium of the whole segment, moments about the start.
    let fe = Vector3::new(r_end[0], r_end[1], r_end[2]);
    let me = Vector3::new(r_end[3], r_end[4], r_end[5]);
    let fs = -(fe + total_force);
    let ms = -(me + (Vector3::x() * length).cross(&fe) + total_moment_at_end);
    let mut out = Vector12::zeros();
    out.fixed_rows_mut::<3>(0).copy_from(&fs);
    out.fixed_rows_mut::<3>(3).copy_from(&ms);
    out.fixed_rows_mut::<3>(6).copy_from(&fe);
    out.fixed_rows_mut::<3>(9).copy_from(&me);
    if kind == Kind::Truss {
        for i in [1, 2, 3, 4, 5, 7, 8, 9, 10, 11] {
            out[i] = 0.0;
        }
    }
    out
}

/// Prismatic straight segment with end conditions and rigid offsets.
#[derive(Clone, Debug)]
pub struct BarSegment {
    pub label: String,
    pub nodes: [usize; 2],
    pub kind: Kind,
    pub props: Props,
    pub length: f64,
    /// Rows are local x, y, z in global coordinates.
    pub rotation: Matrix3<f64>,
    /// Offsets node → flexible end, global axes.
    pub offsets: [Vector3<f64>; 2],
    pub ends: [[End; 6]; 2],
    /// Span actions per load case (local axes).
    pub loads: Vec<Vec<SpanLoad>>,
}

/// Condensed segment: stiffness and fixed-end forces over the node-side local
/// dofs `a` (12), and the recovery operators for the element ends.
#[derive(Clone, Debug)]
pub struct Condensed {
    pub k: DMatrix<f64>,
    /// K_bb⁻¹ K_ba and the internal-to-end map, for recovery.
    internal: Option<(DMatrix<f64>, DMatrix<f64>, DMatrix<f64>)>,
    p: DMatrix<f64>,
    q: DMatrix<f64>,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ElementError(pub String);

impl BarSegment {
    /// 12×12 transformation from global node dofs to local flexible-end dofs.
    pub fn transformation(&self) -> Matrix12 {
        let mut t = Matrix12::zeros();
        for end in 0..2 {
            let o = self.offsets[end];
            // u_end = u_node + θ × o = u_node − skew(o) θ ; θ_end = θ_node
            let mut block = SMatrix::<f64, 6, 6>::identity();
            block.fixed_view_mut::<3, 3>(0, 3).copy_from(&(-skew(o)));
            let mut rot = SMatrix::<f64, 6, 6>::zeros();
            rot.fixed_view_mut::<3, 3>(0, 0).copy_from(&self.rotation);
            rot.fixed_view_mut::<3, 3>(3, 3).copy_from(&self.rotation);
            t.fixed_view_mut::<6, 6>(6 * end, 6 * end)
                .copy_from(&(rot * block));
        }
        t
    }

    /// Static condensation of released and spring end dofs. Released dofs carry
    /// no force; springs connect node-side and element-end dofs. An internal
    /// mechanism (K_bb singular) is an error, never stiffened.
    pub fn condense(&self) -> Result<Condensed, ElementError> {
        let k = local_stiffness(&self.props, self.length, self.kind);
        let mut internal_of = [None; 12];
        let mut springs = Vec::new();
        let mut count = 0;
        for end in 0..2 {
            for dof in 0..6 {
                let index = 6 * end + dof;
                if self.kind == Kind::Truss && dof != 0 {
                    continue;
                }
                match self.ends[end][dof] {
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
        for index in 0..12 {
            match internal_of[index] {
                Some(b) => q[(index, b)] = 1.0,
                None => p[(index, index)] = 1.0,
            }
        }
        let kd = DMatrix::from_column_slice(12, 12, k.as_slice());
        let mut kaa = p.transpose() * &kd * &p;
        if count == 0 {
            return Ok(Condensed {
                k: kaa,
                internal: None,
                p,
                q,
            });
        }
        let mut kab = p.transpose() * &kd * &q;
        let mut kbb = q.transpose() * &kd * &q;
        for &(a, b, s) in &springs {
            kaa[(a, a)] += s;
            kab[(a, b)] -= s;
            kbb[(b, b)] += s;
        }
        let scale = (0..count).map(|i| kbb[(i, i)].abs()).fold(0.0, f64::max);
        let chol = (scale > 0.0)
            .then(|| kbb.clone().cholesky())
            .flatten()
            .filter(|c| {
                let l = c.l();
                (0..count).all(|i| l[(i, i)] * l[(i, i)] > 1.0e-10 * kbb[(i, i)].abs())
            })
            .ok_or_else(|| {
                ElementError(format!(
                    "A barra '{}' tem mecanismo interno: as liberações das extremidades permitem movimento sem resistência.",
                    self.label
                ))
            })?;
        let kbb_inv_kba = chol.solve(&kab.transpose());
        let kbb_inv = chol.inverse();
        let condensed = &kaa - &kab * &kbb_inv_kba;
        let kc = (&condensed + condensed.transpose()) * 0.5;
        Ok(Condensed {
            k: kc,
            internal: Some((kab, kbb_inv_kba, kbb_inv)),
            p,
            q,
        })
    }

    /// Static shape Γ (12 × 12): local flexible-end dofs as a function of the
    /// node-side local dofs, d = Γ·a, with the released dofs eliminated by
    /// static condensation (b = −K_bb⁻¹·K_ba·a). The mass of a bar with
    /// releases is ΓᵀMΓ (PRU-028): the element keeps its static shape
    /// functions. End springs are refused by the modal analysis.
    pub fn static_shape(&self, condensed: &Condensed) -> DMatrix<f64> {
        match &condensed.internal {
            None => condensed.p.clone(),
            Some((_, kbb_inv_kba, _)) => &condensed.p - &condensed.q * kbb_inv_kba,
        }
    }

    /// Fixed-end forces in local node-side dofs (after condensation).
    pub fn condensed_fixed_end_forces(&self, condensed: &Condensed, case: usize) -> DVector<f64> {
        let f = fixed_end_forces(&self.props, self.length, self.kind, &self.loads[case]);
        let fd = DVector::from_column_slice(f.as_slice());
        let fa = condensed.p.transpose() * &fd;
        match &condensed.internal {
            None => fa,
            Some((kab, _, kbb_inv)) => {
                let fb = condensed.q.transpose() * &fd;
                fa - kab * (kbb_inv * fb)
            }
        }
    }

    /// End forces on the flexible ends (local axes) from node-side local
    /// displacements `a` (already transformed). Includes span actions.
    pub fn end_forces(&self, condensed: &Condensed, a: &DVector<f64>, case: usize) -> Vector12 {
        let f = fixed_end_forces(&self.props, self.length, self.kind, &self.loads[case]);
        let fd = DVector::from_column_slice(f.as_slice());
        let d = match &condensed.internal {
            None => condensed.p.clone() * a,
            Some((_, kbb_inv_kba, kbb_inv)) => {
                let fb = condensed.q.transpose() * &fd;
                let b = -(kbb_inv_kba * a) - kbb_inv * fb;
                &condensed.p * a + &condensed.q * b
            }
        };
        let k = local_stiffness(&self.props, self.length, self.kind);
        let dv = Vector12::from_column_slice(d.as_slice());
        k * dv + f
    }

    pub fn segment_coupling(&self) -> Vec<NodeCoupling> {
        (0..2)
            .map(|end| {
                if self.kind == Kind::Truss {
                    return [true, false];
                }
                let t = |range: std::ops::Range<usize>| {
                    range
                        .into_iter()
                        .any(|d| self.ends[end][d] != End::Released)
                };
                [t(0..3), t(3..6)]
            })
            .collect()
    }
}

/// A bar segment ready for assembly (condensation cached).
pub struct AssembledBar {
    pub bar: BarSegment,
    pub condensed: Condensed,
    pub transformation: Matrix12,
}

impl AssembledBar {
    pub fn new(bar: BarSegment) -> Result<Self, ElementError> {
        let condensed = bar.condense()?;
        let transformation = bar.transformation();
        Ok(Self {
            bar,
            condensed,
            transformation,
        })
    }
    fn t(&self) -> DMatrix<f64> {
        DMatrix::from_column_slice(12, 12, self.transformation.as_slice())
    }
    pub fn local_node_displacements(&self, global: &DVector<f64>) -> DVector<f64> {
        self.t() * global
    }
}

impl Element for AssembledBar {
    fn nodes(&self) -> &[usize] {
        &self.bar.nodes
    }
    fn coupling(&self) -> Vec<NodeCoupling> {
        self.bar.segment_coupling()
    }
    fn stiffness(&self) -> DMatrix<f64> {
        let t = self.t();
        let k = t.transpose() * &self.condensed.k * &t;
        (&k + k.transpose()) * 0.5
    }
    fn fixed_end_forces(&self, case: usize) -> DVector<f64> {
        let f = self.bar.condensed_fixed_end_forces(&self.condensed, case);
        self.t().transpose() * f
    }
    fn label(&self) -> &str {
        &self.bar.label
    }
}
