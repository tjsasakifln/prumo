//! Planar mesh generator for shell regions (PRU-023).
//!
//! Input: a simple polygon with polygonal openings, in the 2D coordinates of
//! the surface plane (m), a target element size and hard points (point
//! supports, columns) that must become nodes. Output: a conforming mesh of
//! counter-clockwise quadrilaterals and its quality report.
//!
//! Method (written for the Prumo, no external mesher):
//! 1. Size field h(p) = min(H, h_f + g·|p − f|) graded from the features f:
//!    reentrant corners of the contour, opening vertices and hard points marked
//!    for refinement (h_f = factor·H, g = grading).
//! 2. Boundary sampled by equidistribution of ∫ds/h.
//! 3. Ear clipping with the openings bridged to the contour, followed by
//!    Delaunay edge flips (boundary edges are never flipped).
//! 4. Hard points inserted as nodes; longest-edge propagation bisection (LEPP)
//!    until every edge is below the local size; flips again; constrained
//!    Laplacian smoothing that never inverts or worsens a triangle.
//! 5. Each triangle split into three quadrilaterals (vertex, edge midpoints,
//!    centroid). Nested refinement splits each quadrilateral into four.
//!
//! Every boundary node lies on the declared straight boundary segments, so the
//! area is preserved exactly; the area check is part of the quality report.
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_TRIANGLES: usize = 60_000;
pub const MAX_QUADS: usize = 400_000;
/// Boundary nodes (ear clipping is quadratic or worse in this number).
pub const MAX_BOUNDARY_POINTS: usize = 4_000;
/// Smallest accepted target size (m), local refinement factor and grading.
pub const MIN_TARGET_SIZE_M: f64 = 0.01;
pub const MIN_REFINEMENT_FACTOR: f64 = 0.05;
pub const MIN_GRADING: f64 = 0.05;
pub const MAX_GRADING: f64 = 10.0;
pub const MAX_HARD_POINTS: usize = 1_000;
/// Equilateral triangle area per h²: √3/4.
const TRIANGLE_AREA_PER_H2: f64 = 0.433_012_701_892_219_3;
const SMOOTHING_PASSES: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub struct HardPoint {
    pub id: String,
    pub position: [f64; 2],
    /// Refine the mesh around the point (point supports and columns).
    pub refine: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalRefinement {
    /// Element size at a feature divided by the target size (0 < factor ≤ 1).
    pub factor: f64,
    /// Growth of the size per unit distance from a feature (dimensionless).
    pub grading: f64,
}

impl Default for LocalRefinement {
    fn default() -> Self {
        Self {
            factor: 0.35,
            grading: 0.4,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MeshInput {
    pub outline: Vec<[f64; 2]>,
    pub holes: Vec<Vec<[f64; 2]>>,
    pub target_size_m: f64,
    pub hard_points: Vec<HardPoint>,
    pub refinement: LocalRefinement,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FeatureKind {
    ReentrantCorner,
    OpeningCorner,
    HardPoint,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Feature {
    pub kind: FeatureKind,
    pub position: [f64; 2],
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshQuality {
    pub elements: usize,
    pub nodes: usize,
    pub min_angle_deg: f64,
    pub max_angle_deg: f64,
    pub max_aspect_ratio: f64,
    pub min_jacobian_ratio: f64,
    pub min_size_m: f64,
    pub max_size_m: f64,
    pub area_m2: f64,
    /// |Σ element areas − polygon area| / polygon area.
    pub area_error: f64,
    pub inverted_elements: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mesh2d {
    pub nodes: Vec<[f64; 2]>,
    /// Counter-clockwise quadrilaterals.
    pub quads: Vec<[usize; 4]>,
    pub hard_nodes: Vec<(String, usize)>,
    pub boundary: Vec<bool>,
    pub features: Vec<Feature>,
    pub quality: MeshQuality,
    /// Number of uniform refinements applied to the generated mesh.
    pub level: u32,
    /// Representative size √(area / elements) (m).
    pub size_m: f64,
    polygon_area: f64,
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum MeshError {
    #[error("Contorno inválido: {0}")]
    InvalidPolygon(String),
    #[error("A abertura {0} não está inteiramente dentro do contorno ou toca outra abertura.")]
    InvalidHole(usize),
    #[error(
        "O ponto '{0}' está fora do material da superfície (fora do contorno ou numa abertura)."
    )]
    PointOutside(String),
    #[error("Tamanho de elemento ou parâmetros de refinamento inválidos.")]
    InvalidSize,
    #[error("A malha excederia o limite de {0} elementos.")]
    TooManyElements(usize),
    #[error("Falha geométrica na triangulação: {0}")]
    Triangulation(String),
    #[error("Geração de malha cancelada.")]
    Cancelled,
}

fn sub(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}
fn cross(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}
fn dist(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}
fn orient(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    cross(sub(b, a), sub(c, a))
}
fn signed_area(ring: &[[f64; 2]]) -> f64 {
    (0..ring.len())
        .map(|i| cross(ring[i], ring[(i + 1) % ring.len()]))
        .sum::<f64>()
        * 0.5
}
fn mid(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5]
}

/// Proper or touching intersection of segments ab and cd, excluding shared endpoints.
fn segments_intersect(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2], eps: f64) -> bool {
    let d1 = orient(c, d, a);
    let d2 = orient(c, d, b);
    let d3 = orient(a, b, c);
    let d4 = orient(a, b, d);
    if ((d1 > eps && d2 < -eps) || (d1 < -eps && d2 > eps))
        && ((d3 > eps && d4 < -eps) || (d3 < -eps && d4 > eps))
    {
        return true;
    }
    let on = |p: [f64; 2], q: [f64; 2], r: [f64; 2], o: f64| {
        o.abs() <= eps
            && r[0] >= p[0].min(q[0]) - eps
            && r[0] <= p[0].max(q[0]) + eps
            && r[1] >= p[1].min(q[1]) - eps
            && r[1] <= p[1].max(q[1]) + eps
    };
    on(c, d, a, d1) || on(c, d, b, d2) || on(a, b, c, d3) || on(a, b, d, d4)
}

fn point_in_ring(p: [f64; 2], ring: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let n = ring.len();
    for i in 0..n {
        let (a, b) = (ring[i], ring[(i + 1) % n]);
        if (a[1] > p[1]) != (b[1] > p[1]) {
            let x = a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]);
            if p[0] < x {
                inside = !inside;
            }
        }
    }
    inside
}

fn distance_to_segment(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> (f64, f64) {
    let ab = sub(b, a);
    let len2 = ab[0] * ab[0] + ab[1] * ab[1];
    let t = if len2 > 0.0 {
        ((p[0] - a[0]) * ab[0] + (p[1] - a[1]) * ab[1]) / len2
    } else {
        0.0
    }
    .clamp(0.0, 1.0);
    (dist(p, [a[0] + t * ab[0], a[1] + t * ab[1]]), t)
}

fn validate_ring(ring: &[[f64; 2]], eps: f64, what: &str) -> Result<(), MeshError> {
    if ring.len() < 3 || ring.iter().flatten().any(|v| !v.is_finite()) {
        return Err(MeshError::InvalidPolygon(format!(
            "{what}: ao menos 3 vértices finitos."
        )));
    }
    let n = ring.len();
    for i in 0..n {
        if dist(ring[i], ring[(i + 1) % n]) <= eps {
            return Err(MeshError::InvalidPolygon(format!(
                "{what}: vértices repetidos."
            )));
        }
        for j in i + 1..n {
            if j == i + 1 || (i == 0 && j == n - 1) {
                continue;
            }
            if segments_intersect(
                ring[i],
                ring[(i + 1) % n],
                ring[j],
                ring[(j + 1) % n],
                eps * eps,
            ) {
                return Err(MeshError::InvalidPolygon(format!(
                    "{what}: autointersecção."
                )));
            }
        }
    }
    if signed_area(ring).abs() <= eps * eps {
        return Err(MeshError::InvalidPolygon(format!("{what}: área nula.")));
    }
    Ok(())
}

struct SizeField {
    target: f64,
    features: Vec<[f64; 2]>,
    near: f64,
    grading: f64,
}

impl SizeField {
    fn at(&self, p: [f64; 2]) -> f64 {
        self.features
            .iter()
            .map(|f| self.near + self.grading * dist(p, *f))
            .fold(self.target, f64::min)
    }
}

/// Triangulation with incremental edge → triangle map.
struct Triangulation {
    points: Vec<[f64; 2]>,
    tris: Vec<Option<[usize; 3]>>,
    edges: BTreeMap<(usize, usize), Vec<usize>>,
}

fn key(a: usize, b: usize) -> (usize, usize) {
    (a.min(b), a.max(b))
}

impl Triangulation {
    fn add(&mut self, t: [usize; 3]) -> usize {
        let id = self.tris.len();
        self.tris.push(Some(t));
        for k in 0..3 {
            self.edges
                .entry(key(t[k], t[(k + 1) % 3]))
                .or_default()
                .push(id);
        }
        id
    }
    fn remove(&mut self, id: usize) -> [usize; 3] {
        let t = self.tris[id].take().unwrap_or([0; 3]);
        for k in 0..3 {
            if let Some(list) = self.edges.get_mut(&key(t[k], t[(k + 1) % 3])) {
                list.retain(|x| *x != id);
            }
        }
        t
    }
    fn neighbours(&self, a: usize, b: usize) -> Vec<usize> {
        self.edges.get(&key(a, b)).cloned().unwrap_or_default()
    }
    fn alive(&self) -> Vec<usize> {
        (0..self.tris.len())
            .filter(|i| self.tris[*i].is_some())
            .collect()
    }
    fn p(&self, i: usize) -> [f64; 2] {
        self.points[i]
    }

    /// Lawson flips towards the (boundary constrained) Delaunay triangulation.
    fn delaunay(&mut self) {
        for _ in 0..200 {
            let mut flipped = 0;
            let keys: Vec<(usize, usize)> = self.edges.keys().copied().collect();
            for (a, b) in keys {
                let owners = self.neighbours(a, b);
                if owners.len() != 2 {
                    continue;
                }
                if self.try_flip(a, b, owners[0], owners[1]) {
                    flipped += 1;
                }
            }
            if flipped == 0 {
                break;
            }
        }
    }

    fn opposite(t: [usize; 3], a: usize, b: usize) -> Option<usize> {
        t.into_iter().find(|v| *v != a && *v != b)
    }

    fn try_flip(&mut self, a: usize, b: usize, t1: usize, t2: usize) -> bool {
        let (Some(x), Some(y)) = (self.tris[t1], self.tris[t2]) else {
            return false;
        };
        let (Some(c), Some(d)) = (Self::opposite(x, a, b), Self::opposite(y, a, b)) else {
            return false;
        };
        // Orient so that (a, b, c) is counter-clockwise.
        let (a, b) = if orient(self.p(a), self.p(b), self.p(c)) > 0.0 {
            (a, b)
        } else {
            (b, a)
        };
        let (pa, pb, pc, pd) = (self.p(a), self.p(b), self.p(c), self.p(d));
        if incircle(pa, pb, pc, pd) <= 1.0e-14 * scale4(pa, pb, pc, pd) {
            return false;
        }
        if orient(pa, pd, pc) <= 0.0 || orient(pd, pb, pc) <= 0.0 {
            return false;
        }
        self.remove(t1);
        self.remove(t2);
        self.add([a, d, c]);
        self.add([d, b, c]);
        true
    }

    /// Splits edge (a, b) at its midpoint in every triangle that uses it.
    fn bisect(&mut self, a: usize, b: usize) -> usize {
        let m = self.points.len();
        self.points.push(mid(self.p(a), self.p(b)));
        for t in self.neighbours(a, b) {
            let tri = self.remove(t);
            let k = (0..3)
                .find(|k| key(tri[*k], tri[(k + 1) % 3]) == key(a, b))
                .unwrap_or(0);
            let (u, v, w) = (tri[k], tri[(k + 1) % 3], tri[(k + 2) % 3]);
            self.add([u, m, w]);
            self.add([m, v, w]);
        }
        m
    }

    fn longest_edge(&self, t: [usize; 3]) -> (usize, usize, f64) {
        (0..3)
            .map(|k| {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                (a, b, dist(self.p(a), self.p(b)))
            })
            .fold((0, 0, -1.0), |m, e| if e.2 > m.2 { e } else { m })
    }

    /// Longest-edge propagation path: bisects the terminal edge reached from t.
    fn lepp(&mut self, start: usize) {
        let mut t = start;
        for _ in 0..1000 {
            let Some(tri) = self.tris[t] else { return };
            let (a, b, _) = self.longest_edge(tri);
            let other = self.neighbours(a, b).into_iter().find(|x| *x != t);
            match other {
                None => {
                    self.bisect(a, b);
                    return;
                }
                Some(o) => {
                    let Some(ot) = self.tris[o] else { return };
                    let (c, d, _) = self.longest_edge(ot);
                    if key(c, d) == key(a, b) {
                        self.bisect(a, b);
                        return;
                    }
                    t = o;
                }
            }
        }
    }
}

fn scale4(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> f64 {
    let s = [a, b, c, d]
        .iter()
        .flat_map(|p| [p[0].abs(), p[1].abs()])
        .fold(0.0, f64::max)
        .max(dist(a, c));
    s.powi(4)
}

/// > 0 when d lies inside the circumcircle of the counter-clockwise triangle abc.
fn incircle(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> f64 {
    let (adx, ady) = (a[0] - d[0], a[1] - d[1]);
    let (bdx, bdy) = (b[0] - d[0], b[1] - d[1]);
    let (cdx, cdy) = (c[0] - d[0], c[1] - d[1]);
    (adx * adx + ady * ady) * (bdx * cdy - cdx * bdy)
        - (bdx * bdx + bdy * bdy) * (adx * cdy - cdx * ady)
        + (cdx * cdx + cdy * cdy) * (adx * bdy - bdx * ady)
}

fn triangle_min_angle(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    let angle = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
        let (u, v) = (sub(q, p), sub(r, p));
        cross(u, v)
            .abs()
            .atan2(u[0] * v[0] + u[1] * v[1])
            .to_degrees()
    };
    angle(a, b, c).min(angle(b, c, a)).min(angle(c, a, b))
}

/// Ear clipping of a polygon given as a list of point indices (counter-clockwise,
/// possibly repeating indices along bridges).
fn ear_clip(points: &[[f64; 2]], polygon: Vec<usize>) -> Result<Vec<[usize; 3]>, MeshError> {
    let mut poly = polygon;
    let mut out = Vec::new();
    let mut guard = 0;
    while poly.len() > 3 {
        guard += 1;
        if guard > 10 * points.len() * points.len() + 100 {
            return Err(MeshError::Triangulation(
                "recorte de orelhas não convergiu".into(),
            ));
        }
        let n = poly.len();
        let mut clipped = false;
        // Prefer the ear with the best minimum angle among the first candidates.
        let mut best: Option<(usize, f64)> = None;
        for i in 0..n {
            let (ia, ib, ic) = (poly[(i + n - 1) % n], poly[i], poly[(i + 1) % n]);
            let (a, b, c) = (points[ia], points[ib], points[ic]);
            if orient(a, b, c) <= 1.0e-14 * dist(a, c).powi(2) {
                continue;
            }
            let blocked = poly.iter().any(|&j| {
                if j == ia || j == ib || j == ic {
                    return false;
                }
                let p = points[j];
                if p == a || p == b || p == c {
                    return false;
                }
                orient(a, b, p) >= 0.0 && orient(b, c, p) >= 0.0 && orient(c, a, p) >= 0.0
            });
            if blocked {
                continue;
            }
            let quality = triangle_min_angle(a, b, c);
            if best.is_none_or(|(_, q)| quality > q) {
                best = Some((i, quality));
            }
        }
        if let Some((i, _)) = best {
            let n = poly.len();
            out.push([poly[(i + n - 1) % n], poly[i], poly[(i + 1) % n]]);
            poly.remove(i);
            clipped = true;
        }
        if !clipped {
            return Err(MeshError::Triangulation("nenhuma orelha válida".into()));
        }
    }
    if poly.len() == 3 {
        out.push([poly[0], poly[1], poly[2]]);
    }
    Ok(out)
}

/// Samples a segment so that ∫ds/h is equidistributed.
fn sample_segment(
    a: [f64; 2],
    b: [f64; 2],
    size: &SizeField,
    budget: usize,
) -> Result<Vec<[f64; 2]>, MeshError> {
    const SAMPLES: usize = 256;
    let length = dist(a, b);
    let mut cumulative = vec![0.0];
    for k in 1..=SAMPLES {
        let s0 = (k - 1) as f64 / SAMPLES as f64;
        let s1 = k as f64 / SAMPLES as f64;
        let p0 = [a[0] + (b[0] - a[0]) * s0, a[1] + (b[1] - a[1]) * s0];
        let p1 = [a[0] + (b[0] - a[0]) * s1, a[1] + (b[1] - a[1]) * s1];
        let w = 0.5 * (1.0 / size.at(p0) + 1.0 / size.at(p1)) * length / SAMPLES as f64;
        cumulative.push(cumulative[k - 1] + w);
    }
    let total = cumulative[SAMPLES];
    // Checked before allocating: the count follows from ∫ds/h.
    if !(total.is_finite() && total.round() <= budget as f64) {
        return Err(MeshError::TooManyElements(MAX_QUADS));
    }
    let n = total.round().max(1.0) as usize;
    let mut out = vec![a];
    for k in 1..n {
        let level = total * k as f64 / n as f64;
        let j = cumulative.partition_point(|c| *c < level).clamp(1, SAMPLES);
        let (c0, c1) = (cumulative[j - 1], cumulative[j]);
        let s = ((j - 1) as f64
            + if c1 > c0 {
                (level - c0) / (c1 - c0)
            } else {
                0.0
            })
            / SAMPLES as f64;
        out.push([a[0] + (b[0] - a[0]) * s, a[1] + (b[1] - a[1]) * s]);
    }
    Ok(out)
}

/// Estimated triangle count ∫ dA / (√3/4·h(p)²), sampled on a 128 × 128 grid
/// over the bounding box, counting only points of the material.
fn estimated_triangles(outer: &[[f64; 2]], holes: &[Vec<[f64; 2]>], size: &SizeField) -> f64 {
    const GRID: usize = 128;
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for p in outer {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let (dx, dy) = ((hi[0] - lo[0]) / GRID as f64, (hi[1] - lo[1]) / GRID as f64);
    let mut total = 0.0;
    for i in 0..GRID {
        for j in 0..GRID {
            let p = [lo[0] + (i as f64 + 0.5) * dx, lo[1] + (j as f64 + 0.5) * dy];
            if point_in_ring(p, outer) && !holes.iter().any(|h| point_in_ring(p, h)) {
                let h = size.at(p);
                total += dx * dy / (TRIANGLE_AREA_PER_H2 * h * h);
            }
        }
    }
    total
}

fn check(cancel: &std::sync::atomic::AtomicBool) -> Result<(), MeshError> {
    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        Err(MeshError::Cancelled)
    } else {
        Ok(())
    }
}

pub fn generate(input: &MeshInput) -> Result<Mesh2d, MeshError> {
    generate_with_cancel(input, &std::sync::atomic::AtomicBool::new(false))
}

/// As [`generate`], polling `cancel` between stages and inside the loops. The
/// parameters have absolute lower bounds and the element count is estimated
/// from the size field before any large allocation.
pub fn generate_with_cancel(
    input: &MeshInput,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Mesh2d, MeshError> {
    let h = input.target_size_m;
    let r = input.refinement;
    if !(h.is_finite() && h >= MIN_TARGET_SIZE_M)
        || !(r.factor.is_finite() && r.factor >= MIN_REFINEMENT_FACTOR && r.factor <= 1.0)
        || !(r.grading.is_finite() && (MIN_GRADING..=MAX_GRADING).contains(&r.grading))
    {
        return Err(MeshError::InvalidSize);
    }
    if input.hard_points.len() > MAX_HARD_POINTS
        || input.outline.len() > MAX_BOUNDARY_POINTS
        || input.holes.iter().map(Vec::len).sum::<usize>() > MAX_BOUNDARY_POINTS
    {
        return Err(MeshError::TooManyElements(MAX_QUADS));
    }
    let extent = input
        .outline
        .iter()
        .flatten()
        .fold(0.0_f64, |m, v| m.max(v.abs()))
        .max(1.0);
    let eps = 1.0e-9 * extent;
    validate_ring(&input.outline, eps, "contorno")?;
    let mut outer = input.outline.clone();
    if signed_area(&outer) < 0.0 {
        outer.reverse();
    }
    let mut holes = Vec::new();
    for (k, hole) in input.holes.iter().enumerate() {
        validate_ring(hole, eps, &format!("abertura {}", k + 1))?;
        let mut ring = hole.clone();
        if signed_area(&ring) > 0.0 {
            ring.reverse();
        }
        if !ring.iter().all(|p| point_in_ring(*p, &outer)) {
            return Err(MeshError::InvalidHole(k + 1));
        }
        holes.push(ring);
    }
    // Rings must not touch or cross each other.
    let rings: Vec<&Vec<[f64; 2]>> = std::iter::once(&outer).chain(holes.iter()).collect();
    for i in 0..rings.len() {
        for j in i + 1..rings.len() {
            let (ri, rj) = (rings[i], rings[j]);
            for a in 0..ri.len() {
                for b in 0..rj.len() {
                    if segments_intersect(
                        ri[a],
                        ri[(a + 1) % ri.len()],
                        rj[b],
                        rj[(b + 1) % rj.len()],
                        eps * eps,
                    ) {
                        return Err(MeshError::InvalidHole(j));
                    }
                }
            }
            if j > i && i > 0 && (point_in_ring(rj[0], ri) || point_in_ring(ri[0], rj)) {
                return Err(MeshError::InvalidHole(j));
            }
        }
    }
    let polygon_area = signed_area(&outer) + holes.iter().map(|h| signed_area(h)).sum::<f64>();
    // Features.
    let mut features = Vec::new();
    let n = outer.len();
    for i in 0..n {
        if orient(outer[(i + n - 1) % n], outer[i], outer[(i + 1) % n]) < -eps * eps {
            features.push(Feature {
                kind: FeatureKind::ReentrantCorner,
                position: outer[i],
            });
        }
    }
    for hole in &holes {
        let m = hole.len();
        for i in 0..m {
            // A hole is clockwise: a convex hole vertex is reentrant for the material.
            if orient(hole[(i + m - 1) % m], hole[i], hole[(i + 1) % m]) < -eps * eps {
                features.push(Feature {
                    kind: FeatureKind::OpeningCorner,
                    position: hole[i],
                });
            }
        }
    }
    // Hard points: classify as vertex, boundary or interior.
    // Por anel, por aresta: pontos ordenados com o nome do ponto obrigatório.
    type EdgePoints = Vec<([f64; 2], Option<String>)>;
    let mut boundary_points: Vec<Vec<EdgePoints>> = rings
        .iter()
        .map(|ring| ring.iter().map(|p| vec![(*p, None)]).collect())
        .collect();
    let mut interior = Vec::new();
    for hp in &input.hard_points {
        let p = hp.position;
        if !(p[0].is_finite() && p[1].is_finite()) {
            return Err(MeshError::PointOutside(hp.id.clone()));
        }
        if hp.refine {
            features.push(Feature {
                kind: FeatureKind::HardPoint,
                position: p,
            });
        }
        let mut placed = false;
        'rings: for (ri, ring) in rings.iter().enumerate() {
            for (k, a) in ring.iter().enumerate() {
                let b = ring[(k + 1) % ring.len()];
                let (d, t) = distance_to_segment(p, *a, b);
                if d <= 1.0e-7 * extent {
                    let list = &mut boundary_points[ri][k];
                    if t <= 1.0e-9 {
                        list[0].1 = Some(hp.id.clone());
                    } else if t >= 1.0 - 1.0e-9 {
                        boundary_points[ri][(k + 1) % ring.len()][0].1 = Some(hp.id.clone());
                    } else {
                        list.push((p, Some(hp.id.clone())));
                    }
                    placed = true;
                    break 'rings;
                }
            }
        }
        if !placed {
            if !point_in_ring(p, &outer) || holes.iter().any(|h| point_in_ring(p, h)) {
                return Err(MeshError::PointOutside(hp.id.clone()));
            }
            interior.push(hp.clone());
        }
    }
    let size = SizeField {
        target: h,
        features: features.iter().map(|f| f.position).collect(),
        near: h * r.factor,
        grading: r.grading,
    };
    let estimate = estimated_triangles(&outer, &holes, &size);
    if !(estimate.is_finite() && estimate <= MAX_TRIANGLES as f64) {
        return Err(MeshError::TooManyElements(MAX_QUADS));
    }
    check(cancel)?;
    // Boundary sampling.
    let mut points: Vec<[f64; 2]> = Vec::new();
    let mut hard_nodes: Vec<(String, usize)> = Vec::new();
    let mut ring_indices: Vec<Vec<usize>> = Vec::new();
    for (ri, ring) in rings.iter().enumerate() {
        let mut indices = Vec::new();
        for k in 0..ring.len() {
            let mut stations = boundary_points[ri][k].clone();
            let a = ring[k];
            stations[1..].sort_by(|x, y| dist(a, x.0).total_cmp(&dist(a, y.0)));
            let end = ring[(k + 1) % ring.len()];
            for s in 0..stations.len() {
                let (p, id) = &stations[s];
                let q = if s + 1 < stations.len() {
                    stations[s + 1].0
                } else {
                    end
                };
                let budget = MAX_BOUNDARY_POINTS.saturating_sub(points.len());
                let samples = sample_segment(*p, q, &size, budget)?;
                for (j, sp) in samples.into_iter().enumerate() {
                    if j == 0
                        && let Some(id) = id
                    {
                        hard_nodes.push((id.clone(), points.len()));
                    }
                    indices.push(points.len());
                    points.push(sp);
                }
            }
        }
        ring_indices.push(indices);
    }
    let boundary_count = points.len();
    if boundary_count > MAX_BOUNDARY_POINTS {
        return Err(MeshError::TooManyElements(MAX_QUADS));
    }
    check(cancel)?;
    // Bridge holes into the outer ring (rightmost hole first).
    let mut polygon = ring_indices[0].clone();
    let mut order: Vec<usize> = (1..ring_indices.len()).collect();
    order.sort_by(|a, b| {
        let mx = |r: &Vec<usize>| r.iter().map(|i| points[*i][0]).fold(f64::MIN, f64::max);
        mx(&ring_indices[*b]).total_cmp(&mx(&ring_indices[*a]))
    });
    let all_segments = |polygon: &Vec<usize>, pending: &[usize]| -> Vec<(usize, usize)> {
        let mut s: Vec<(usize, usize)> = (0..polygon.len())
            .map(|i| (polygon[i], polygon[(i + 1) % polygon.len()]))
            .collect();
        for h in pending {
            let r = &ring_indices[*h];
            s.extend((0..r.len()).map(|i| (r[i], r[(i + 1) % r.len()])));
        }
        s
    };
    for (pos, &hole) in order.iter().enumerate() {
        let ring = &ring_indices[hole];
        let (mk, &m) = ring
            .iter()
            .enumerate()
            .max_by(|a, b| points[*a.1][0].total_cmp(&points[*b.1][0]))
            .ok_or_else(|| MeshError::Triangulation("abertura vazia".into()))?;
        let segments = all_segments(&polygon, &order[pos..]);
        let mut candidates: Vec<usize> = (0..polygon.len()).collect();
        candidates.sort_by(|a, b| {
            dist(points[polygon[*a]], points[m]).total_cmp(&dist(points[polygon[*b]], points[m]))
        });
        let visible = candidates.into_iter().find(|&ci| {
            let v = polygon[ci];
            let (pv, pm) = (points[v], points[m]);
            let crosses = segments.iter().any(|&(s0, s1)| {
                if s0 == v || s1 == v || s0 == m || s1 == m {
                    return false;
                }
                segments_intersect(pv, pm, points[s0], points[s1], 0.0)
            });
            if crosses {
                return false;
            }
            // The bridge must leave v into the polygon interior.
            let n = polygon.len();
            let (prev, next) = (
                points[polygon[(ci + n - 1) % n]],
                points[polygon[(ci + 1) % n]],
            );
            // Dentro do cone interno do vértice.
            if orient(prev, pv, next) >= 0.0 {
                orient(pv, next, pm) >= 0.0 && orient(prev, pv, pm) >= 0.0
            } else {
                !(orient(pv, next, pm) < 0.0 && orient(prev, pv, pm) < 0.0)
            }
        });
        let Some(ci) = visible else {
            return Err(MeshError::Triangulation(
                "abertura sem ponte visível".into(),
            ));
        };
        let v = polygon[ci];
        let mut merged = polygon[..=ci].to_vec();
        for k in 0..=ring.len() {
            merged.push(ring[(mk + k) % ring.len()]);
        }
        merged.push(v);
        merged.extend_from_slice(&polygon[ci + 1..]);
        polygon = merged;
    }
    let triangles = ear_clip(&points, polygon)?;
    let mut tri = Triangulation {
        points,
        tris: Vec::new(),
        edges: BTreeMap::new(),
    };
    for t in triangles {
        tri.add(t);
    }
    tri.delaunay();
    let mut fixed: BTreeSet<usize> = (0..boundary_count).collect();
    // Interior hard points.
    for hp in &interior {
        let p = hp.position;
        let owner = tri.alive().into_iter().find(|&t| {
            let [a, b, c] = tri.tris[t].unwrap_or([0; 3]);
            let (pa, pb, pc) = (tri.p(a), tri.p(b), tri.p(c));
            orient(pa, pb, p) >= -eps * eps
                && orient(pb, pc, p) >= -eps * eps
                && orient(pc, pa, p) >= -eps * eps
        });
        let Some(t) = owner else {
            return Err(MeshError::PointOutside(hp.id.clone()));
        };
        let [a, b, c] = tri.tris[t].unwrap_or([0; 3]);
        if let Some(existing) = [a, b, c]
            .into_iter()
            .find(|v| dist(tri.p(*v), p) <= 1.0e-7 * extent)
        {
            hard_nodes.push((hp.id.clone(), existing));
            fixed.insert(existing);
            continue;
        }
        let on_edge = [(a, b), (b, c), (c, a)]
            .into_iter()
            .find(|(u, v)| distance_to_segment(p, tri.p(*u), tri.p(*v)).0 <= 1.0e-7 * extent);
        let index = if let Some((u, v)) = on_edge {
            let m = tri.bisect(u, v);
            tri.points[m] = p;
            m
        } else {
            tri.remove(t);
            let m = tri.points.len();
            tri.points.push(p);
            tri.add([a, b, m]);
            tri.add([b, c, m]);
            tri.add([c, a, m]);
            m
        };
        hard_nodes.push((hp.id.clone(), index));
        fixed.insert(index);
        tri.delaunay();
    }
    // Refinement by longest-edge bisection.
    for _ in 0..200 {
        check(cancel)?;
        let mut refined = 0;
        for t in tri.alive() {
            let Some(tr) = tri.tris[t] else { continue };
            let (a, b, length) = tri.longest_edge(tr);
            if length > 1.05 * size.at(mid(tri.p(a), tri.p(b))) {
                tri.lepp(t);
                refined += 1;
            }
            if tri.tris.len() > 4 * MAX_TRIANGLES {
                return Err(MeshError::TooManyElements(MAX_QUADS));
            }
        }
        tri.delaunay();
        if refined == 0 {
            break;
        }
    }
    // New boundary nodes created by bisection are on the boundary: fix them.
    let alive = tri.alive();
    for (&(a, b), owners) in &tri.edges {
        if owners.len() == 1 {
            fixed.insert(a);
            fixed.insert(b);
        }
    }
    if alive.len() > MAX_TRIANGLES {
        return Err(MeshError::TooManyElements(MAX_QUADS));
    }
    // Constrained Laplacian smoothing.
    let mut incident: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for &t in &alive {
        for v in tri.tris[t].unwrap_or([0; 3]) {
            incident.entry(v).or_default().push(t);
        }
    }
    for _ in 0..SMOOTHING_PASSES {
        check(cancel)?;
        for (&v, ts) in &incident {
            if fixed.contains(&v) {
                continue;
            }
            let ring: BTreeSet<usize> = ts
                .iter()
                .flat_map(|t| tri.tris[*t].unwrap_or([v; 3]))
                .filter(|x| *x != v)
                .collect();
            let target = ring.iter().fold([0.0, 0.0], |acc, i| {
                [
                    acc[0] + tri.p(*i)[0] / ring.len() as f64,
                    acc[1] + tri.p(*i)[1] / ring.len() as f64,
                ]
            });
            let worst = |tri: &Triangulation| {
                ts.iter()
                    .map(|t| {
                        let [a, b, c] = tri.tris[*t].unwrap_or([0; 3]);
                        if orient(tri.p(a), tri.p(b), tri.p(c)) <= 0.0 {
                            -1.0
                        } else {
                            triangle_min_angle(tri.p(a), tri.p(b), tri.p(c))
                        }
                    })
                    .fold(f64::MAX, f64::min)
            };
            let before = worst(&tri);
            let old = tri.points[v];
            tri.points[v] = target;
            if worst(&tri) < before {
                tri.points[v] = old;
            }
        }
    }
    // Split triangles into quadrilaterals.
    let mut nodes = tri.points.clone();
    let mut midpoint: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    let mut quads = Vec::new();
    let mut boundary_edges: BTreeSet<(usize, usize)> = BTreeSet::new();
    for (&(a, b), owners) in &tri.edges {
        if owners.len() == 1 {
            boundary_edges.insert((a, b));
        }
    }
    for &t in &alive {
        let [a, b, c] = tri.tris[t].unwrap_or([0; 3]);
        let mut m = |u: usize, v: usize, nodes: &mut Vec<[f64; 2]>| {
            *midpoint.entry(key(u, v)).or_insert_with(|| {
                nodes.push(mid(nodes[u], nodes[v]));
                nodes.len() - 1
            })
        };
        let (mab, mbc, mca) = (
            m(a, b, &mut nodes),
            m(b, c, &mut nodes),
            m(c, a, &mut nodes),
        );
        let g = nodes.len();
        nodes.push([
            (nodes[a][0] + nodes[b][0] + nodes[c][0]) / 3.0,
            (nodes[a][1] + nodes[b][1] + nodes[c][1]) / 3.0,
        ]);
        quads.push([a, mab, g, mca]);
        quads.push([b, mbc, g, mab]);
        quads.push([c, mca, g, mbc]);
    }
    // Drop unused points (none expected) and mark boundary nodes.
    let mut boundary = vec![false; nodes.len()];
    for (a, b) in &boundary_edges {
        boundary[*a] = true;
        boundary[*b] = true;
        if let Some(m) = midpoint.get(&key(*a, *b)) {
            boundary[*m] = true;
        }
    }
    let mut mesh = Mesh2d {
        nodes,
        quads,
        hard_nodes,
        boundary,
        features,
        quality: MeshQuality::default(),
        level: 0,
        size_m: 0.0,
        polygon_area,
    };
    compact(&mut mesh);
    mesh.quality = quality(&mesh);
    if mesh.quality.inverted_elements > 0 || mesh.quality.area_error > 1.0e-9 {
        return Err(MeshError::Triangulation(format!(
            "{} elemento(s) invertido(s), erro de área {:.3e}",
            mesh.quality.inverted_elements, mesh.quality.area_error
        )));
    }
    Ok(mesh.finish())
}

/// Removes nodes not used by any quadrilateral and renumbers.
fn compact(mesh: &mut Mesh2d) {
    let mut used = vec![false; mesh.nodes.len()];
    for q in &mesh.quads {
        for v in q {
            used[*v] = true;
        }
    }
    let mut map = vec![usize::MAX; mesh.nodes.len()];
    let mut nodes = Vec::new();
    let mut boundary = Vec::new();
    for (i, p) in mesh.nodes.iter().enumerate() {
        if used[i] {
            map[i] = nodes.len();
            nodes.push(*p);
            boundary.push(mesh.boundary[i]);
        }
    }
    for q in &mut mesh.quads {
        for v in q.iter_mut() {
            *v = map[*v];
        }
    }
    for (_, v) in &mut mesh.hard_nodes {
        *v = map[*v];
    }
    mesh.nodes = nodes;
    mesh.boundary = boundary;
}

pub fn quad_area(nodes: &[[f64; 2]], q: &[usize; 4]) -> f64 {
    0.5 * cross(sub(nodes[q[2]], nodes[q[0]]), sub(nodes[q[3]], nodes[q[1]]))
}

pub fn quality(mesh: &Mesh2d) -> MeshQuality {
    let mut q = MeshQuality {
        elements: mesh.quads.len(),
        nodes: mesh.nodes.len(),
        min_angle_deg: f64::MAX,
        max_angle_deg: 0.0,
        max_aspect_ratio: 0.0,
        min_jacobian_ratio: f64::MAX,
        min_size_m: f64::MAX,
        max_size_m: 0.0,
        ..MeshQuality::default()
    };
    for quad in &mesh.quads {
        let p: Vec<[f64; 2]> = quad.iter().map(|i| mesh.nodes[*i]).collect();
        let area = quad_area(&mesh.nodes, quad);
        q.area_m2 += area;
        let mut dets = [0.0; 4];
        let mut edges = [0.0; 4];
        for k in 0..4 {
            let a = sub(p[(k + 3) % 4], p[k]);
            let b = sub(p[(k + 1) % 4], p[k]);
            let angle = (-cross(a, b)).atan2(a[0] * b[0] + a[1] * b[1]).to_degrees();
            let angle = if angle < 0.0 { angle + 360.0 } else { angle };
            q.min_angle_deg = q.min_angle_deg.min(angle);
            q.max_angle_deg = q.max_angle_deg.max(angle);
            // Corner jacobian of the bilinear map ∝ cross(b, a).
            dets[k] = cross(b, a);
            edges[k] = dist(p[k], p[(k + 1) % 4]);
        }
        let max_det = dets.iter().copied().fold(f64::MIN, f64::max);
        let min_det = dets.iter().copied().fold(f64::MAX, f64::min);
        if min_det <= 0.0 || area <= 0.0 {
            q.inverted_elements += 1;
        }
        q.min_jacobian_ratio = q.min_jacobian_ratio.min(if max_det > 0.0 {
            min_det / max_det
        } else {
            -1.0
        });
        let longest = edges.iter().copied().fold(0.0, f64::max);
        let shortest = edges.iter().copied().fold(f64::MAX, f64::min);
        q.max_aspect_ratio = q.max_aspect_ratio.max(longest / shortest);
        q.min_size_m = q.min_size_m.min(longest);
        q.max_size_m = q.max_size_m.max(longest);
    }
    q.area_error =
        (q.area_m2 - mesh.polygon_area).abs() / mesh.polygon_area.abs().max(f64::MIN_POSITIVE);
    q
}

/// Nested refinement: every quadrilateral split into four through the edge
/// midpoints and its centre. Existing node numbers are kept.
pub fn refine_uniform(mesh: &Mesh2d) -> Result<Mesh2d, MeshError> {
    if mesh.quads.len() * 4 > MAX_QUADS {
        return Err(MeshError::TooManyElements(MAX_QUADS));
    }
    let mut nodes = mesh.nodes.clone();
    let mut boundary = mesh.boundary.clone();
    let mut edge_count: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    for q in &mesh.quads {
        for k in 0..4 {
            *edge_count.entry(key(q[k], q[(k + 1) % 4])).or_default() += 1;
        }
    }
    let mut midpoint: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    let mut quads = Vec::with_capacity(mesh.quads.len() * 4);
    for q in &mesh.quads {
        let mut m = [0usize; 4];
        for k in 0..4 {
            let (a, b) = (q[k], q[(k + 1) % 4]);
            m[k] = *midpoint.entry(key(a, b)).or_insert_with(|| {
                nodes.push(mid(nodes[a], nodes[b]));
                boundary.push(edge_count[&key(a, b)] == 1);
                nodes.len() - 1
            });
        }
        let g = nodes.len();
        nodes.push([
            q.iter().map(|i| nodes[*i][0]).sum::<f64>() / 4.0,
            q.iter().map(|i| nodes[*i][1]).sum::<f64>() / 4.0,
        ]);
        boundary.push(false);
        quads.push([q[0], m[0], g, m[3]]);
        quads.push([m[0], q[1], m[1], g]);
        quads.push([g, m[1], q[2], m[2]]);
        quads.push([m[3], g, m[2], q[3]]);
    }
    let mut out = Mesh2d {
        nodes,
        quads,
        hard_nodes: mesh.hard_nodes.clone(),
        boundary,
        features: mesh.features.clone(),
        quality: MeshQuality::default(),
        level: mesh.level + 1,
        size_m: 0.0,
        polygon_area: mesh.polygon_area,
    };
    out.quality = quality(&out);
    out.size_m = (out.quality.area_m2 / out.quads.len() as f64).sqrt();
    Ok(out)
}

impl Mesh2d {
    pub fn polygon_area(&self) -> f64 {
        self.polygon_area
    }
    pub fn finish(mut self) -> Self {
        self.size_m = (self.quality.area_m2 / self.quads.len().max(1) as f64).sqrt();
        self
    }
}
