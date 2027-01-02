//! PRU-047: punching of slabs at columns.
//!
//! Geometry only comes from the model; every resistance parameter is
//! declared by the user with its reference. The control perimeter is the
//! curve at a declared distance from the loaded area (rounded rectangle),
//! cut by the free edges of the slab and by the radial shadow of the
//! openings: a column at an edge or a corner never gets the perimeter of an
//! interior column, and an opening reduces the perimeter traceably.
//!
//! Moment transfer: τ = V/(u·d)·(1 + k·|M|·u/(V·W)) in each direction,
//! W = ∫|e| dl along the actual perimeter about its centroid (a published
//! plastic shear distribution, with the factor k declared).
use crate::declared::{Refusal, refusal};
use serde::{Deserialize, Serialize};

type P2 = [f64; 2];

/// Points of the curve per quarter of circle; the straight sides are split
/// at the same size.
const ARC_POINTS: usize = 512;

/// Loaded area: rectangle centred at `centre_m`, sides along the local axes
/// of the slab.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LoadedArea {
    pub centre_m: P2,
    pub size_m: P2,
}

/// Slab material around the column: outline and openings in local
/// coordinates (m).
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub outline: Vec<P2>,
    pub openings: Vec<Vec<P2>>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Perimeter {
    /// Length kept (m).
    pub length_m: f64,
    /// Length of the full curve, before the edges and the openings (m).
    pub full_length_m: f64,
    /// Length removed by free edges and by openings (m).
    pub edge_cut_m: f64,
    pub opening_cut_m: f64,
    /// Centroid of the kept curve.
    pub centroid_m: P2,
    /// W = ∫|e| dl about the centroid, for moments about the local x and y
    /// axes (m²): e is the distance to the axis.
    pub modulus_m2: P2,
    /// Kept pieces, as polylines, for drawing and for the report.
    pub pieces: Vec<Vec<P2>>,
}

fn inside(ring: &[P2], p: P2) -> bool {
    let mut c = false;
    for i in 0..ring.len() {
        let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
        {
            c = !c;
        }
    }
    c
}

/// Distance from p to the segment a-b.
fn to_segment(p: P2, a: P2, b: P2) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 {
        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p[0] - a[0] - t * dx).hypot(p[1] - a[1] - t * dy)
}

/// Distance from p to the boundary of the ring.
fn to_ring(ring: &[P2], p: P2) -> f64 {
    (0..ring.len())
        .map(|i| to_segment(p, ring[i], ring[(i + 1) % ring.len()]))
        .fold(f64::INFINITY, f64::min)
}

/// Distance from the polygon to the loaded rectangle (zero if they touch).
fn to_area(ring: &[P2], area: &LoadedArea) -> f64 {
    let [cx, cy] = area.centre_m;
    let (hx, hy) = (area.size_m[0] / 2.0, area.size_m[1] / 2.0);
    let rect = [
        [cx - hx, cy - hy],
        [cx + hx, cy - hy],
        [cx + hx, cy + hy],
        [cx - hx, cy + hy],
    ];
    if ring.iter().any(|p| inside(&rect, *p)) || rect.iter().any(|p| inside(ring, *p)) {
        return 0.0;
    }
    let a = ring
        .iter()
        .map(|p| to_ring(&rect, *p))
        .fold(f64::INFINITY, f64::min);
    let b = rect
        .iter()
        .map(|p| to_ring(ring, *p))
        .fold(f64::INFINITY, f64::min);
    a.min(b)
}

/// Segment a→b crosses the polygon (any edge or ends inside).
fn crosses(ring: &[P2], a: P2, b: P2) -> bool {
    if inside(ring, a) || inside(ring, b) {
        return true;
    }
    let orient =
        |p: P2, q: P2, r: P2| (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]);
    (0..ring.len()).any(|i| {
        let (c, d) = (ring[i], ring[(i + 1) % ring.len()]);
        let (o1, o2) = (orient(a, b, c), orient(a, b, d));
        let (o3, o4) = (orient(c, d, a), orient(c, d, b));
        o1 * o2 < 0.0 && o3 * o4 < 0.0
    })
}

/// Rounded rectangle at `distance` from the loaded area, counter-clockwise.
fn curve(area: &LoadedArea, distance: f64) -> Vec<P2> {
    let [cx, cy] = area.centre_m;
    let (hx, hy) = (area.size_m[0] / 2.0, area.size_m[1] / 2.0);
    // Passo dos lados retos: o dos arcos, ou uma fração do lado quando a
    // distância é nula (contorno do próprio pilar).
    let scale = distance.max(area.size_m[0].min(area.size_m[1]));
    let step = std::f64::consts::FRAC_PI_2 * scale / ARC_POINTS as f64;
    let mut out = Vec::new();
    let corners = [[hx, -hy], [hx, hy], [-hx, hy], [-hx, -hy]];
    for (k, c) in corners.iter().enumerate() {
        // Straight side before the corner arc, then the arc.
        let start_angle = -std::f64::consts::FRAC_PI_2 + k as f64 * std::f64::consts::FRAC_PI_2;
        let previous = corners[(k + 3) % 4];
        let (a, b) = (
            [
                previous[0] + distance * start_angle.cos(),
                previous[1] + distance * start_angle.sin(),
            ],
            [
                c[0] + distance * start_angle.cos(),
                c[1] + distance * start_angle.sin(),
            ],
        );
        let side = (b[0] - a[0]).hypot(b[1] - a[1]);
        let n = ((side / step).ceil() as usize).max(1);
        for i in 0..n {
            let t = i as f64 / n as f64;
            out.push([cx + a[0] + t * (b[0] - a[0]), cy + a[1] + t * (b[1] - a[1])]);
        }
        if distance > 0.0 {
            for i in 0..ARC_POINTS {
                let angle =
                    start_angle + std::f64::consts::FRAC_PI_2 * i as f64 / ARC_POINTS as f64;
                out.push([
                    cx + c[0] + distance * angle.cos(),
                    cy + c[1] + distance * angle.sin(),
                ]);
            }
        }
    }
    out
}

/// Control perimeter at `distance` from the loaded area. A piece on or
/// outside the outline, or inside an opening, is removed. Openings closer
/// than `reach` to the loaded area (measured from its faces) cast a radial
/// shadow from the centre of the column (the reach is declared with its
/// reference).
pub fn perimeter(
    area: &LoadedArea,
    distance: f64,
    reach: f64,
    plan: &Plan,
) -> Result<Perimeter, Refusal> {
    let ok = area.size_m.iter().all(|s| s.is_finite() && *s > 0.0)
        && area.centre_m.iter().all(|c| c.is_finite())
        && distance.is_finite()
        && distance >= 0.0
        && reach.is_finite()
        && reach >= 0.0
        && plan.outline.len() >= 3;
    if !ok {
        return Err(refusal(
            "punching_geometry_invalid",
            "Área carregada com lados positivos, distância não negativa e contorno da laje.",
        ));
    }
    let size = area.size_m[0].max(area.size_m[1]).max(distance);
    let tol = 1.0e-9 * size;
    if !inside(&plan.outline, area.centre_m) && to_ring(&plan.outline, area.centre_m) > tol {
        return Err(refusal(
            "punching_geometry_invalid",
            "O centro do pilar fica fora da laje.",
        ));
    }
    let points = curve(area, distance);
    let centre = area.centre_m;
    // Openings near enough to shade the perimeter, and a ray length that
    // goes past the whole slab.
    let near: Vec<&Vec<P2>> = plan
        .openings
        .iter()
        .filter(|o| to_area(o, area) <= reach)
        .collect();
    let span = plan
        .outline
        .iter()
        .map(|p| (p[0] - centre[0]).hypot(p[1] - centre[1]))
        .fold(0.0, f64::max);
    let mut full = 0.0;
    let (mut edge_cut, mut opening_cut) = (0.0, 0.0);
    let mut pieces: Vec<Vec<P2>> = Vec::new();
    let mut current: Vec<P2> = Vec::new();
    let (mut length, mut sx, mut sy) = (0.0, 0.0, 0.0);
    for i in 0..points.len() {
        let (a, b) = (points[i], points[(i + 1) % points.len()]);
        let l = (b[0] - a[0]).hypot(b[1] - a[1]);
        full += l;
        let m = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
        // Free edge: the piece is outside the slab or on its outline.
        if !inside(&plan.outline, m) || to_ring(&plan.outline, m) <= tol {
            edge_cut += l;
            if current.len() > 1 {
                pieces.push(std::mem::take(&mut current));
            }
            current.clear();
            continue;
        }
        // Inside an opening, or in the radial shadow of a near one: the ray
        // from the centre of the column through the piece crosses it.
        let (dx, dy) = (m[0] - centre[0], m[1] - centre[1]);
        let r = dx.hypot(dy).max(f64::MIN_POSITIVE);
        let far = [
            centre[0] + dx / r * 2.0 * span,
            centre[1] + dy / r * 2.0 * span,
        ];
        let within = plan
            .openings
            .iter()
            .any(|o| inside(o, m) || to_ring(o, m) <= tol);
        if within || near.iter().any(|o| crosses(o, centre, far)) {
            opening_cut += l;
            if current.len() > 1 {
                pieces.push(std::mem::take(&mut current));
            }
            current.clear();
            continue;
        }
        if current.is_empty() {
            current.push(a);
        }
        current.push(b);
        length += l;
        sx += m[0] * l;
        sy += m[1] * l;
    }
    if current.len() > 1 {
        pieces.push(current);
    }
    if length <= 0.0 {
        return Err(refusal(
            "punching_perimeter_empty",
            "Nada resta do perímetro depois das bordas e das aberturas.",
        ));
    }
    let centroid = [sx / length, sy / length];
    let mut modulus = [0.0, 0.0];
    for piece in &pieces {
        for w in piece.windows(2) {
            let l = (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]);
            let m = [(w[0][0] + w[1][0]) / 2.0, (w[0][1] + w[1][1]) / 2.0];
            // Moment about the local x axis: e is the distance in y.
            modulus[0] += (m[1] - centroid[1]).abs() * l;
            modulus[1] += (m[0] - centroid[0]).abs() * l;
        }
    }
    if modulus.iter().any(|w| {
        !matches!(
            w.partial_cmp(&(1.0e-9 * length * length)),
            Some(std::cmp::Ordering::Greater)
        )
    }) {
        return Err(refusal(
            "punching_perimeter_degenerate",
            "O perímetro restante não resiste a momento em uma das direções (trechos alinhados).",
        ));
    }
    Ok(Perimeter {
        length_m: length,
        full_length_m: full,
        edge_cut_m: edge_cut,
        opening_cut_m: opening_cut,
        centroid_m: centroid,
        modulus_m2: modulus,
        pieces,
    })
}

/// Shear stress on a perimeter with the transferred moments (N/m²).
/// `moments` about the local x and y axes of the slab, at the centroid of
/// the perimeter (N·m); `k` the declared factors of each direction.
pub fn stress(shear: f64, moments: P2, p: &Perimeter, depth: f64, k: P2) -> f64 {
    let base = shear.abs() / (p.length_m * depth);
    if shear == 0.0 {
        return (0..2)
            .map(|i| k[i] * moments[i].abs() / (p.modulus_m2[i] * depth))
            .sum();
    }
    let amplify: f64 = (0..2)
        .map(|i| k[i] * moments[i].abs() / shear.abs() * p.length_m / p.modulus_m2[i])
        .sum();
    base * (1.0 + amplify)
}

/// Declared resistance of a perimeter without shear reinforcement:
/// τ = C·min(1 + √(d₀/d), k_max)·(100·ρ·fck)^(1/3), fck in MPa, τ in MPa,
/// all parameters declared with their reference.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConcreteShare {
    pub coefficient: f64,
    pub size_depth_m: f64,
    pub size_maximum: f64,
    pub ratio_maximum: f64,
}

impl ConcreteShare {
    pub fn resistance_pa(&self, depth: f64, ratio: f64, fck_pa: f64) -> f64 {
        let size = (1.0 + (self.size_depth_m / depth).sqrt()).min(self.size_maximum);
        let rho = ratio.min(self.ratio_maximum).max(0.0);
        self.coefficient * size * (100.0 * rho * fck_pa / 1.0e6).cbrt() * 1.0e6
    }
}

/// Shear reinforcement crossing the perimeter: rows of studs or stirrups.
/// τ = a·τc + b·(d/sr)·Asw·fyw·sin α/(u·d), a and b declared.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SteelShare {
    /// Area of one row around the column (m²).
    pub area_per_row_m2: f64,
    pub radial_spacing_m: f64,
    pub angle_deg: f64,
    pub concrete_factor: f64,
    pub steel_factor: f64,
    /// Stress of the reinforcement (Pa): the smaller of the design yield and
    /// the declared limit.
    pub stress_pa: f64,
}

impl SteelShare {
    pub fn resistance_pa(&self, concrete_pa: f64, depth: f64, length: f64) -> f64 {
        self.concrete_factor * concrete_pa
            + self.steel_factor
                * (depth / self.radial_spacing_m)
                * self.area_per_row_m2
                * self.stress_pa
                * self.angle_deg.to_radians().sin()
                / (length * depth)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn square(a: f64) -> Vec<P2> {
        vec![[0.0, 0.0], [a, 0.0], [a, a], [0.0, a]]
    }

    #[test]
    fn interior_edge_and_corner_perimeters_match_hand_values() {
        let plan = Plan {
            outline: square(10.0),
            openings: vec![],
        };
        let (c1, c2, a) = (0.4, 0.3, 0.36);
        let interior = perimeter(
            &LoadedArea {
                centre_m: [5.0, 5.0],
                size_m: [c1, c2],
            },
            a,
            3.0,
            &plan,
        )
        .unwrap();
        let hand = 2.0 * (c1 + c2) + 2.0 * PI * a;
        assert!(
            (interior.length_m / hand - 1.0).abs() < 1e-3,
            "{} {hand}",
            interior.length_m
        );
        assert_eq!(interior.edge_cut_m, 0.0);
        // W = ∫|e| dl à mão para o retângulo arredondado, momento em torno
        // de y (e medido em x): lados verticais 2·c2·(c1/2 + a), lados
        // horizontais 2·2·∫₀^{c1/2} x dx = c1²/2, arcos 4·∫ (c1/2 + a·cos θ)·a dθ.
        let w = 2.0 * c2 * (c1 / 2.0 + a) + c1 * c1 / 2.0 + 4.0 * a * (c1 / 2.0 * PI / 2.0 + a);
        assert!(
            (interior.modulus_m2[1] / w - 1.0).abs() < 2e-3,
            "{:?} {w}",
            interior.modulus_m2
        );
        // Em torno de x (e medido em y): a mesma expressão com c1 e c2 trocados.
        let wx = 2.0 * c1 * (c2 / 2.0 + a) + c2 * c2 / 2.0 + 4.0 * a * (c2 / 2.0 * PI / 2.0 + a);
        assert!(
            (interior.modulus_m2[0] / wx - 1.0).abs() < 2e-3,
            "{:?} {wx}",
            interior.modulus_m2
        );
        // Borda: pilar encostado na borda x = 0; o perímetro perde o lado
        // externo e os arcos externos, até a borda.
        let edge = perimeter(
            &LoadedArea {
                centre_m: [c1 / 2.0, 5.0],
                size_m: [c1, c2],
            },
            a,
            3.0,
            &plan,
        )
        .unwrap();
        let hand_edge = c2 + 2.0 * c1 + PI * a;
        assert!(
            (edge.length_m / hand_edge - 1.0).abs() < 2e-3,
            "{} {hand_edge}",
            edge.length_m
        );
        assert!(edge.length_m < interior.length_m - 0.5);
        // Canto.
        let corner = perimeter(
            &LoadedArea {
                centre_m: [c1 / 2.0, c2 / 2.0],
                size_m: [c1, c2],
            },
            a,
            3.0,
            &plan,
        )
        .unwrap();
        let hand_corner = c1 + c2 + PI * a / 2.0;
        assert!(
            (corner.length_m / hand_corner - 1.0).abs() < 2e-3,
            "{} {hand_corner}",
            corner.length_m
        );
        // O centroide do canto não é o do pilar: o momento é medido ali.
        assert!(corner.centroid_m[0] > c1 / 2.0 && corner.centroid_m[1] > c2 / 2.0);
    }

    #[test]
    fn the_column_face_is_a_rectangle_of_bounded_size() {
        let plan = Plan {
            outline: square(10.0),
            openings: vec![],
        };
        let p = perimeter(
            &LoadedArea {
                centre_m: [5.0, 5.0],
                size_m: [0.4, 0.3],
            },
            0.0,
            3.0,
            &plan,
        )
        .unwrap();
        assert!((p.length_m - 1.4).abs() < 1e-9);
        assert!(p.pieces.iter().map(Vec::len).sum::<usize>() < 10_000);
    }

    #[test]
    fn opening_removes_its_radial_shadow() {
        // Abertura quadrada 0,2 m a 1 m do centro, no eixo x: a sombra vista
        // do centro corta o lado do perímetro em x = c/2 + a.
        let (c, a) = (0.4, 0.5);
        let centre = [5.0, 5.0];
        let hole = vec![[6.0, 4.9], [6.2, 4.9], [6.2, 5.1], [6.0, 5.1]];
        let plan = Plan {
            outline: square(10.0),
            openings: vec![hole],
        };
        let p = perimeter(
            &LoadedArea {
                centre_m: centre,
                size_m: [c, c],
            },
            a,
            3.0,
            &plan,
        )
        .unwrap();
        // Sombra no lado x = 5 + 0,7: do centro, os cantos próximos da abertura
        // (6, ±0,1) definem as retas y = ±0,1·(x − 5)/1.
        let hand = 2.0 * 0.1 * (c / 2.0 + a) / 1.0;
        assert!(
            (p.opening_cut_m / hand - 1.0).abs() < 0.05,
            "{} {hand}",
            p.opening_cut_m
        );
        assert!((p.length_m + p.opening_cut_m - p.full_length_m).abs() < 1e-9);
        // Abertura do outro lado também corta, pela sua própria sombra.
        let far = Plan {
            outline: square(10.0),
            openings: vec![vec![[3.0, 4.9], [3.2, 4.9], [3.2, 5.1], [3.0, 5.1]]],
        };
        let q = perimeter(
            &LoadedArea {
                centre_m: centre,
                size_m: [c, c],
            },
            a,
            3.0,
            &far,
        )
        .unwrap();
        // Do centro, o canto mais próximo (3,2; ±0,1) está a 1,8 m.
        let hand_far = 2.0 * 0.1 / 1.8 * (c / 2.0 + a);
        assert!(
            (q.opening_cut_m / hand_far - 1.0).abs() < 0.05,
            "{} {hand_far}",
            q.opening_cut_m
        );
    }

    #[test]
    fn openings_crossed_reach_from_the_face_and_flush_edges() {
        let plan = |openings: Vec<Vec<P2>>| Plan {
            outline: square(10.0),
            openings,
        };
        let area = LoadedArea {
            centre_m: [5.0, 5.0],
            size_m: [0.6, 0.6],
        };
        // Abertura atravessada pela própria curva: cortada mesmo com alcance
        // nulo. Curva a 0,5 m: lado x = 5,8; abertura de 5,7 a 5,9 em x.
        let crossed = vec![vec![[5.7, 4.9], [5.9, 4.9], [5.9, 5.1], [5.7, 5.1]]];
        let p = perimeter(&area, 0.5, 0.0, &plan(crossed)).unwrap();
        // Discretização: os segmentos da curva têm cerca de 1 mm.
        assert!((p.opening_cut_m - 0.2).abs() < 5e-3, "{}", p.opening_cut_m);
        // Alcance medido da face: abertura a 1,4 m da face (1,7 m do
        // centro) entra com alcance 1,6 m e sai com 1,3 m.
        let far = vec![vec![[6.7, 4.9], [6.9, 4.9], [6.9, 5.1], [6.7, 5.1]]];
        assert!(
            perimeter(&area, 0.5, 1.6, &plan(far.clone()))
                .unwrap()
                .opening_cut_m
                > 0.0
        );
        assert_eq!(
            perimeter(&area, 0.5, 1.3, &plan(far))
                .unwrap()
                .opening_cut_m,
            0.0
        );
        // Face rente à borda: o lado sobre a borda sai à esquerda e à
        // direita igualmente.
        let left = perimeter(
            &LoadedArea {
                centre_m: [0.3, 5.0],
                size_m: [0.6, 0.6],
            },
            0.0,
            0.0,
            &plan(vec![]),
        )
        .unwrap();
        let right = perimeter(
            &LoadedArea {
                centre_m: [9.7, 5.0],
                size_m: [0.6, 0.6],
            },
            0.0,
            0.0,
            &plan(vec![]),
        )
        .unwrap();
        assert!((left.length_m - 1.8).abs() < 1e-6, "{}", left.length_m);
        assert!((right.length_m - 1.8).abs() < 1e-6, "{}", right.length_m);
        // Centro sobre a borda direita e no canto oposto: aceitos.
        let c = perimeter(
            &LoadedArea {
                centre_m: [10.0, 10.0],
                size_m: [0.4, 0.4],
            },
            0.3,
            0.0,
            &plan(vec![]),
        )
        .unwrap();
        let hand = 0.2 + 0.2 + std::f64::consts::PI * 0.3 / 2.0;
        assert!(
            (c.length_m / hand - 1.0).abs() < 2e-3,
            "{} {hand}",
            c.length_m
        );
    }

    #[test]
    fn moment_amplifies_the_stress_and_resistances_are_the_declared_forms() {
        let plan = Plan {
            outline: square(10.0),
            openings: vec![],
        };
        let p = perimeter(
            &LoadedArea {
                centre_m: [5.0, 5.0],
                size_m: [0.4, 0.4],
            },
            0.3,
            3.0,
            &plan,
        )
        .unwrap();
        let d = 0.15;
        let v = 300.0e3;
        let plain = stress(v, [0.0, 0.0], &p, d, [0.6, 0.6]);
        assert!((plain - v / (p.length_m * d)).abs() < 1e-6);
        let m = 30.0e3;
        let with = stress(v, [0.0, m], &p, d, [0.6, 0.6]);
        let hand = v / (p.length_m * d) * (1.0 + 0.6 * m / v * p.length_m / p.modulus_m2[1]);
        assert!((with - hand).abs() < 1e-6 * hand);
        let share = ConcreteShare {
            coefficient: 0.13,
            size_depth_m: 0.2,
            size_maximum: 2.0,
            ratio_maximum: 0.02,
        };
        // d = 0,15: 1 + √(0,2/0,15) = 2,1547 → limitado a 2.
        let r = share.resistance_pa(0.15, 0.01, 30.0e6);
        let hand = 0.13 * 2.0 * (100.0_f64 * 0.01 * 30.0).cbrt() * 1.0e6;
        assert!((r - hand).abs() < 1e-6 * hand);
        let steel = SteelShare {
            area_per_row_m2: 8.0e-4,
            radial_spacing_m: 0.1,
            angle_deg: 90.0,
            concrete_factor: 0.75,
            steel_factor: 1.5,
            stress_pa: 300.0e6,
        };
        let total = steel.resistance_pa(r, d, p.length_m);
        let hand = 0.75 * r + 1.5 * (d / 0.1) * 8.0e-4 * 300.0e6 / (p.length_m * d);
        assert!((total - hand).abs() < 1e-6 * hand);
    }
}
