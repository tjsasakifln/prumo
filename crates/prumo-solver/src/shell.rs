//! Four-node flat shell element (PRU-023).
//!
//! Formulation, chosen for thin and moderately thick plates and shells:
//!
//! - Membrane: bilinear isoparametric quadrilateral (u, v), 2×2 Gauss.
//! - Bending and transverse shear: Reissner-Mindlin plate with the MITC4
//!   assumed covariant transverse shear strain (Bathe e Dvorkin, 1985): the
//!   covariant shear strains are sampled at the edge midpoints and interpolated,
//!   which removes shear locking in thin plates. A fully integrated variant
//!   (`FullIntegration`) exists only for the locking study: it locks for thin
//!   plates and the result says so.
//! - Rotation about the normal (drilling): Hughes-Brezzi penalty
//!   γ·∫(θz − ω)² dA with ω = ½(∂v/∂x − ∂u/∂y) and γ = α·G·t, 2×2 Gauss. The
//!   penalty is zero for rigid rotations and for constant strain states, so it
//!   does not stiffen the patch test; α is an explicit, reported hypothesis
//!   (`SolverSettings::shell_drilling_factor`), never a hidden spring to ground.
//! - Flat element: the four nodes are projected on the plane through their
//!   centroid normal to the cross product of the diagonals. Warping (distance of
//!   the nodes to that plane) is measured and reported; above the limit the
//!   element is refused.
//!
//! Local axes: z is the element normal and must agree with the declared normal
//! (the node order is counter-clockwise seen from +z); x is the declared
//! reference direction projected on the plane; y = z × x. Local degrees per node:
//! u, v, w, θx, θy, θz (rotation vector components). Units SI.
//!
//! Stress resultants per unit length, element local axes:
//! nx, ny, nxy (N/m) = ∫σ dz; mx, my, mxy (N·m/m) = ∫σ·z dz, so mx > 0 pulls
//! the +z face; qx, qy (N/m) = ∫τ dz.
use crate::element::{Element, NodeCoupling};
use nalgebra::{DMatrix, DVector, Matrix2, Matrix3, SMatrix, Vector2, Vector3};

pub type Matrix24 = SMatrix<f64, 24, 24>;
pub type Vector24 = SMatrix<f64, 24, 1>;
type Row24 = SMatrix<f64, 1, 24>;

pub const SHEAR_CORRECTION: f64 = 5.0 / 6.0;
const GP: f64 = 0.577_350_269_189_625_8;
/// 2×2 Gauss points in the order of the corners (weights 1).
pub const GAUSS_2X2: [(f64, f64); 4] = [(-GP, -GP), (GP, -GP), (GP, GP), (-GP, GP)];
pub const CORNERS: [(f64, f64); 4] = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransverseShear {
    Mitc4,
    FullIntegration,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShellGeometry {
    pub center: Vector3<f64>,
    /// Rows: local x, y, z in global coordinates.
    pub rotation: Matrix3<f64>,
    /// Node coordinates in the element plane (m).
    pub local: [[f64; 2]; 4],
    /// Signed node distances to the element plane (m).
    pub warp: [f64; 4],
    pub area: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GeometryError {
    Degenerate,
    Inverted,
    ReferenceParallel,
}

/// Quality measures of a quadrilateral, all dimensionless except angles (degrees).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quality {
    /// min det J / max det J over the corners (1 for a parallelogram; ≤ 0 invalid).
    pub jacobian_ratio: f64,
    /// Longest over shortest edge.
    pub aspect_ratio: f64,
    pub min_angle_deg: f64,
    pub max_angle_deg: f64,
    /// max |warp| / sqrt(area).
    pub warp_ratio: f64,
    /// Longest edge (m), used as element size.
    pub size_m: f64,
}

pub fn geometry(
    points: &[Vector3<f64>; 4],
    declared_normal: &Vector3<f64>,
    reference_x: &Vector3<f64>,
) -> Result<ShellGeometry, GeometryError> {
    let center = points.iter().fold(Vector3::zeros(), |a, p| a + p) / 4.0;
    let cross = (points[2] - points[0]).cross(&(points[3] - points[1]));
    let scale = (points[2] - points[0]).norm() * (points[3] - points[1]).norm();
    if cross.norm().partial_cmp(&(1.0e-12 * scale)) != Some(std::cmp::Ordering::Greater)
        || scale <= 0.0
        || !scale.is_finite()
    {
        return Err(GeometryError::Degenerate);
    }
    let z = cross.normalize();
    if z.dot(declared_normal) <= 0.0 {
        return Err(GeometryError::Inverted);
    }
    let projected = reference_x - z * reference_x.dot(&z);
    if projected.norm() <= 1.0e-6 * reference_x.norm().max(f64::MIN_POSITIVE) {
        return Err(GeometryError::ReferenceParallel);
    }
    let x = projected.normalize();
    let y = z.cross(&x);
    let rotation = Matrix3::from_rows(&[x.transpose(), y.transpose(), z.transpose()]);
    let mut local = [[0.0; 2]; 4];
    let mut warp = [0.0; 4];
    for (k, p) in points.iter().enumerate() {
        let d = p - center;
        local[k] = [d.dot(&x), d.dot(&y)];
        warp[k] = d.dot(&z);
    }
    let area = 0.5 * cross.norm();
    Ok(ShellGeometry {
        center,
        rotation,
        local,
        warp,
        area,
    })
}

/// Shape functions and derivatives with respect to ξ and η.
pub fn shape(xi: f64, eta: f64) -> ([f64; 4], [f64; 4], [f64; 4]) {
    let mut n = [0.0; 4];
    let mut dxi = [0.0; 4];
    let mut deta = [0.0; 4];
    for (k, (a, b)) in CORNERS.iter().enumerate() {
        n[k] = 0.25 * (1.0 + a * xi) * (1.0 + b * eta);
        dxi[k] = 0.25 * a * (1.0 + b * eta);
        deta[k] = 0.25 * b * (1.0 + a * xi);
    }
    (n, dxi, deta)
}

/// J = [[∂x/∂ξ, ∂y/∂ξ], [∂x/∂η, ∂y/∂η]].
pub fn jacobian(local: &[[f64; 2]; 4], xi: f64, eta: f64) -> Matrix2<f64> {
    let (_, dxi, deta) = shape(xi, eta);
    let mut j = Matrix2::zeros();
    for k in 0..4 {
        j[(0, 0)] += dxi[k] * local[k][0];
        j[(0, 1)] += dxi[k] * local[k][1];
        j[(1, 0)] += deta[k] * local[k][0];
        j[(1, 1)] += deta[k] * local[k][1];
    }
    j
}

pub fn quality(g: &ShellGeometry) -> Quality {
    let dets: Vec<f64> = CORNERS
        .iter()
        .map(|(a, b)| jacobian(&g.local, *a, *b).determinant())
        .collect();
    let max_det = dets.iter().copied().fold(f64::MIN, f64::max);
    let min_det = dets.iter().copied().fold(f64::MAX, f64::min);
    let jacobian_ratio = if max_det > 0.0 {
        min_det / max_det
    } else {
        -1.0
    };
    let p: Vec<Vector2<f64>> = g.local.iter().map(|q| Vector2::new(q[0], q[1])).collect();
    let edges: Vec<f64> = (0..4).map(|k| (p[(k + 1) % 4] - p[k]).norm()).collect();
    let longest = edges.iter().copied().fold(0.0, f64::max);
    let shortest = edges.iter().copied().fold(f64::MAX, f64::min);
    let mut min_angle = 360.0_f64;
    let mut max_angle = 0.0_f64;
    for k in 0..4 {
        let a = p[(k + 3) % 4] - p[k];
        let b = p[(k + 1) % 4] - p[k];
        let cross = a.x * b.y - a.y * b.x;
        let dot = a.dot(&b);
        // Interior angle measured counter-clockwise from b to a.
        let mut angle = (-cross).atan2(dot).to_degrees();
        if angle < 0.0 {
            angle += 360.0;
        }
        min_angle = min_angle.min(angle);
        max_angle = max_angle.max(angle);
    }
    let warp = g.warp.iter().fold(0.0_f64, |m, w| m.max(w.abs()));
    Quality {
        jacobian_ratio,
        aspect_ratio: if shortest > 0.0 {
            longest / shortest
        } else {
            f64::INFINITY
        },
        min_angle_deg: min_angle,
        max_angle_deg: max_angle,
        warp_ratio: warp / g.area.sqrt(),
        size_m: longest,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellMaterial {
    pub e: f64,
    pub nu: f64,
}

impl ShellMaterial {
    pub fn g(&self) -> f64 {
        self.e / (2.0 * (1.0 + self.nu))
    }
    fn plane(&self, factor: f64) -> Matrix3<f64> {
        let c = factor / (1.0 - self.nu * self.nu);
        Matrix3::new(
            c,
            c * self.nu,
            0.0,
            c * self.nu,
            c,
            0.0,
            0.0,
            0.0,
            c * (1.0 - self.nu) / 2.0,
        )
    }
    pub fn membrane(&self, t: f64) -> Matrix3<f64> {
        self.plane(self.e * t)
    }
    pub fn bending(&self, t: f64) -> Matrix3<f64> {
        self.plane(self.e * t.powi(3) / 12.0)
    }
    pub fn shear(&self, t: f64) -> Matrix2<f64> {
        Matrix2::identity() * (SHEAR_CORRECTION * self.g() * t)
    }
}

/// Strain-displacement rows at one point, local dofs.
pub struct Strains {
    pub membrane: SMatrix<f64, 3, 24>,
    pub curvature: SMatrix<f64, 3, 24>,
    pub shear: SMatrix<f64, 2, 24>,
    pub drilling: Row24,
    pub det_j: f64,
}

const U: usize = 0;
const V: usize = 1;
const W: usize = 2;
const RX: usize = 3;
const RY: usize = 4;
const RZ: usize = 5;

/// Covariant transverse shear rows (γ_ξ, γ_η) computed directly at (ξ, η), with
/// βx = θy and βy = −θx.
fn covariant_shear(local: &[[f64; 2]; 4], xi: f64, eta: f64) -> (Row24, Row24) {
    let (n, dxi, deta) = shape(xi, eta);
    let j = jacobian(local, xi, eta);
    let mut gxi = Row24::zeros();
    let mut geta = Row24::zeros();
    for k in 0..4 {
        let b = 6 * k;
        gxi[b + W] = dxi[k];
        gxi[b + RY] = n[k] * j[(0, 0)];
        gxi[b + RX] = -n[k] * j[(0, 1)];
        geta[b + W] = deta[k];
        geta[b + RY] = n[k] * j[(1, 0)];
        geta[b + RX] = -n[k] * j[(1, 1)];
    }
    (gxi, geta)
}

pub fn strains(local: &[[f64; 2]; 4], shear: TransverseShear, xi: f64, eta: f64) -> Strains {
    let (n, dxi, deta) = shape(xi, eta);
    let j = jacobian(local, xi, eta);
    let det_j = j.determinant();
    let inv = j.try_inverse().unwrap_or_else(Matrix2::zeros);
    let mut dx = [0.0; 4];
    let mut dy = [0.0; 4];
    for k in 0..4 {
        let d = inv * Vector2::new(dxi[k], deta[k]);
        dx[k] = d.x;
        dy[k] = d.y;
    }
    let mut membrane = SMatrix::<f64, 3, 24>::zeros();
    let mut curvature = SMatrix::<f64, 3, 24>::zeros();
    let mut drilling = Row24::zeros();
    for k in 0..4 {
        let b = 6 * k;
        membrane[(0, b + U)] = dx[k];
        membrane[(1, b + V)] = dy[k];
        membrane[(2, b + U)] = dy[k];
        membrane[(2, b + V)] = dx[k];
        // κx = ∂βx/∂x, κy = ∂βy/∂y, κxy = ∂βx/∂y + ∂βy/∂x.
        curvature[(0, b + RY)] = dx[k];
        curvature[(1, b + RX)] = -dy[k];
        curvature[(2, b + RY)] = dy[k];
        curvature[(2, b + RX)] = -dx[k];
        // θz − ½(∂v/∂x − ∂u/∂y)
        drilling[b + RZ] = n[k];
        drilling[b + U] = 0.5 * dy[k];
        drilling[b + V] = -0.5 * dx[k];
    }
    let (gxi, geta) = match shear {
        TransverseShear::FullIntegration => covariant_shear(local, xi, eta),
        TransverseShear::Mitc4 => {
            let (a, _) = covariant_shear(local, 0.0, 1.0);
            let (c, _) = covariant_shear(local, 0.0, -1.0);
            let (_, bb) = covariant_shear(local, 1.0, 0.0);
            let (_, d) = covariant_shear(local, -1.0, 0.0);
            (
                a * (0.5 * (1.0 + eta)) + c * (0.5 * (1.0 - eta)),
                bb * (0.5 * (1.0 + xi)) + d * (0.5 * (1.0 - xi)),
            )
        }
    };
    let mut shear_rows = SMatrix::<f64, 2, 24>::zeros();
    for col in 0..24 {
        let v = inv * Vector2::new(gxi[col], geta[col]);
        shear_rows[(0, col)] = v.x;
        shear_rows[(1, col)] = v.y;
    }
    Strains {
        membrane,
        curvature,
        shear: shear_rows,
        drilling,
        det_j,
    }
}

/// Energy split of one element, J.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EnergySplit {
    pub membrane: f64,
    pub bending: f64,
    pub shear: f64,
    pub drilling: f64,
}

impl EnergySplit {
    pub fn total(&self) -> f64 {
        self.membrane + self.bending + self.shear + self.drilling
    }
}

/// Resultants at one point, element local axes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Resultants {
    pub n: [f64; 3],
    pub m: [f64; 3],
    pub q: [f64; 2],
}

#[derive(Clone, Debug)]
pub struct ShellElement {
    pub label: String,
    pub region: String,
    pub nodes: [usize; 4],
    pub geometry: ShellGeometry,
    pub thickness: f64,
    pub material: ShellMaterial,
    pub shear: TransverseShear,
    /// α in γ = α·G·t.
    pub drilling_factor: f64,
    /// Surface traction per load case, global axes (Pa = N/m² of mid-surface).
    pub tractions: Vec<Vector3<f64>>,
    k_local: Matrix24,
}

impl ShellElement {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        label: String,
        region: String,
        nodes: [usize; 4],
        geometry: ShellGeometry,
        thickness: f64,
        material: ShellMaterial,
        shear: TransverseShear,
        drilling_factor: f64,
        tractions: Vec<Vector3<f64>>,
    ) -> Self {
        let mut element = Self {
            label,
            region,
            nodes,
            geometry,
            thickness,
            material,
            shear,
            drilling_factor,
            tractions,
            k_local: Matrix24::zeros(),
        };
        element.k_local = element.local_stiffness();
        element
    }

    fn drilling_modulus(&self) -> f64 {
        self.drilling_factor * self.material.g() * self.thickness
    }

    pub fn local_stiffness(&self) -> Matrix24 {
        let t = self.thickness;
        let dm = self.material.membrane(t);
        let db = self.material.bending(t);
        let ds = self.material.shear(t);
        let gamma = self.drilling_modulus();
        let mut k = Matrix24::zeros();
        for (xi, eta) in GAUSS_2X2 {
            let s = strains(&self.geometry.local, self.shear, xi, eta);
            k += (s.membrane.transpose() * dm * s.membrane
                + s.curvature.transpose() * db * s.curvature
                + s.shear.transpose() * ds * s.shear
                + s.drilling.transpose() * s.drilling * gamma)
                * s.det_j;
        }
        (k + k.transpose()) * 0.5
    }

    /// Transformation from global node dofs to the local dofs of the flat
    /// (projected) element, 24 × 24: rotation to local axes followed by rigid
    /// links from each node to its projection on the mean plane. A warped node
    /// lies at h·z above its projection, so u_p = u − h·θy and v_p = v + h·θx
    /// (local axes). With the links a rigid motion of the warped element is a
    /// rigid motion of the flat element and stores no energy (Rankin e
    /// Nour-Omid, 1988, projeção de corpo rígido por elos).
    pub fn transformation(&self) -> Matrix24 {
        let mut t = Matrix24::zeros();
        for block in 0..8 {
            t.fixed_view_mut::<3, 3>(3 * block, 3 * block)
                .copy_from(&self.geometry.rotation);
        }
        let mut links = Matrix24::identity();
        for (k, h) in self.geometry.warp.iter().enumerate() {
            let b = 6 * k;
            links[(b + U, b + RY)] = -h;
            links[(b + V, b + RX)] = *h;
        }
        links * t
    }

    pub fn local_displacements(&self, global: &Vector24) -> Vector24 {
        self.transformation() * global
    }

    pub fn resultants_at(&self, local_u: &Vector24, xi: f64, eta: f64) -> Resultants {
        let t = self.thickness;
        let s = strains(&self.geometry.local, self.shear, xi, eta);
        let n = self.material.membrane(t) * (s.membrane * local_u);
        let m = self.material.bending(t) * (s.curvature * local_u);
        let q = self.material.shear(t) * (s.shear * local_u);
        Resultants {
            n: [n[0], n[1], n[2]],
            m: [m[0], m[1], m[2]],
            q: [q[0], q[1]],
        }
    }

    pub fn energy(&self, local_u: &Vector24) -> EnergySplit {
        let t = self.thickness;
        let dm = self.material.membrane(t);
        let db = self.material.bending(t);
        let ds = self.material.shear(t);
        let gamma = self.drilling_modulus();
        let mut e = EnergySplit::default();
        for (xi, eta) in GAUSS_2X2 {
            let s = strains(&self.geometry.local, self.shear, xi, eta);
            let em = s.membrane * local_u;
            let k = s.curvature * local_u;
            let g = s.shear * local_u;
            let d = (s.drilling * local_u)[0];
            e.membrane += 0.5 * em.dot(&(dm * em)) * s.det_j;
            e.bending += 0.5 * k.dot(&(db * k)) * s.det_j;
            e.shear += 0.5 * g.dot(&(ds * g)) * s.det_j;
            e.drilling += 0.5 * gamma * d * d * s.det_j;
        }
        e
    }

    /// Equivalent nodal forces (global, translations only) of a traction.
    pub fn traction_forces(&self, traction: &Vector3<f64>) -> [Vector3<f64>; 4] {
        let mut f = [Vector3::zeros(); 4];
        for (xi, eta) in GAUSS_2X2 {
            let (n, _, _) = shape(xi, eta);
            let det = jacobian(&self.geometry.local, xi, eta).determinant();
            for k in 0..4 {
                f[k] += traction * (n[k] * det);
            }
        }
        f
    }

    /// Mid-surface points and weights (area) for load resultants.
    pub fn integration_points(&self) -> Vec<(Vector3<f64>, f64)> {
        let rt = self.geometry.rotation.transpose();
        GAUSS_2X2
            .iter()
            .map(|(xi, eta)| {
                let (n, _, _) = shape(*xi, *eta);
                let mut p = Vector2::zeros();
                for (corner, nk) in self.geometry.local.iter().zip(n.iter()) {
                    p += Vector2::new(corner[0], corner[1]) * *nk;
                }
                let det = jacobian(&self.geometry.local, *xi, *eta).determinant();
                (self.geometry.center + rt * Vector3::new(p.x, p.y, 0.0), det)
            })
            .collect()
    }
}

impl Element for ShellElement {
    fn nodes(&self) -> &[usize] {
        &self.nodes
    }
    fn coupling(&self) -> Vec<NodeCoupling> {
        vec![[true, true]; 4]
    }
    fn stiffness(&self) -> DMatrix<f64> {
        let t = self.transformation();
        let k = t.transpose() * self.k_local * t;
        DMatrix::from_column_slice(24, 24, ((k + k.transpose()) * 0.5).as_slice())
    }
    fn fixed_end_forces(&self, case: usize) -> DVector<f64> {
        let mut out = DVector::zeros(24);
        if let Some(traction) = self.tractions.get(case)
            && traction.norm() > 0.0
        {
            // Consistent forces at the projected nodes, local axes, carried to
            // the nodes through the rigid links: f_node = (W·T)ᵀ f_projected.
            let mut local = Vector24::zeros();
            for (k, f) in self.traction_forces(traction).iter().enumerate() {
                let fl = self.geometry.rotation * f;
                for d in 0..3 {
                    local[6 * k + d] = -fl[d];
                }
            }
            let global = self.transformation().transpose() * local;
            out.copy_from_slice(global.as_slice());
        }
        out
    }
    fn label(&self) -> &str {
        &self.label
    }
}

/// Extrapolation of the four 2×2 Gauss values to the corners.
pub fn extrapolate_to_corners<const N: usize>(gauss: &[[f64; N]; 4]) -> [[f64; N]; 4] {
    let s = 3.0_f64.sqrt();
    let mut out = [[0.0; N]; 4];
    for (corner, (a, b)) in CORNERS.iter().enumerate() {
        let (n, _, _) = shape(a * s, b * s);
        for g in 0..4 {
            for c in 0..N {
                out[corner][c] += n[g] * gauss[g][c];
            }
        }
    }
    out
}
