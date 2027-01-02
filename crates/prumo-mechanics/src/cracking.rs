//! PRU-048: cracked section in service. Linear elastic steel, linear elastic
//! concrete without tension, plane sections, bending about one axis with
//! axial force. Long term: effective modulus Ec/(1 + φ) and a free shrinkage
//! strain of the concrete, both declared. Crack width by two declared forms
//! of the type w = φ/(c₁·η)·(σs/Es)·(c₂·σs/fct) and
//! w = φ/(c₁·η)·(σs/Es)·(c₃/ρr + c₄), the smaller kept; ρr over the concrete
//! within a declared multiple of the diameter around the bar.
use crate::declared::{Refusal, refusal};
use serde::{Deserialize, Serialize};

type P2 = [f64; 2];

/// Layers of the concrete along z.
const LAYERS: usize = 4000;
const ITERATIONS: usize = 200;

/// Concrete strip of the section: width at each height, from the outline.
#[derive(Clone, Debug)]
pub struct Layered {
    z: Vec<f64>,
    area: Vec<f64>,
}

/// a > b, false with NaN.
fn greater(a: f64, b: f64) -> bool {
    matches!(a.partial_cmp(&b), Some(std::cmp::Ordering::Greater))
}

fn widths(ring: &[P2], z: f64) -> f64 {
    let mut c: Vec<f64> = (0..ring.len())
        .filter_map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            ((a[1] > z) != (b[1] > z)).then(|| a[0] + (z - a[1]) / (b[1] - a[1]) * (b[0] - a[0]))
        })
        .collect();
    c.sort_by(f64::total_cmp);
    c.as_chunks::<2>().0.iter().map(|p| p[1] - p[0]).sum()
}

impl Layered {
    /// Outline in the (y, z) plane of the section, z the axis of bending
    /// (compression positive on top for a positive moment).
    pub fn new(outline: &[P2], openings: &[Vec<P2>]) -> Result<Self, Refusal> {
        let (low, high) = outline
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| {
                (a.min(p[1]), b.max(p[1]))
            });
        if outline.len() < 3 || !greater(high, low) {
            return Err(refusal(
                "cracking_section_invalid",
                "Contorno da seção inválido.",
            ));
        }
        let h = (high - low) / LAYERS as f64;
        let mut z = Vec::with_capacity(LAYERS);
        let mut area = Vec::with_capacity(LAYERS);
        for i in 0..LAYERS {
            let at = low + (i as f64 + 0.5) * h;
            let w = widths(outline, at) - openings.iter().map(|o| widths(o, at)).sum::<f64>();
            z.push(at);
            area.push(w.max(0.0) * h);
        }
        Ok(Self { z, area })
    }
    pub fn gross_area(&self) -> f64 {
        self.area.iter().sum()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceBar {
    pub z_m: f64,
    pub area_m2: f64,
    pub diameter_m: f64,
}

/// Moduli and the free shrinkage strain of the concrete (shortening
/// positive) for one state.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Moduli {
    pub concrete_pa: f64,
    pub steel_pa: f64,
    pub shrinkage: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceState {
    /// Strain (shortening positive) at z = 0 and curvature (1/m), positive
    /// shortening the top.
    pub strain: f64,
    pub curvature: f64,
    /// Neutral axis height (m), None when the section is wholly compressed
    /// or wholly in tension.
    pub neutral_axis_m: Option<f64>,
    /// Largest compressive stress of the concrete (Pa, positive).
    pub concrete_pa: f64,
    /// Stress of each bar (Pa, tension positive).
    pub bars_pa: Vec<f64>,
    pub cracked: bool,
}

/// Solves N (compression positive) and M (positive shortens the top) about
/// the height `reference_m` (the axis of the member). The concrete takes no
/// tension.
pub fn solve(
    section: &Layered,
    bars: &[ServiceBar],
    moduli: Moduli,
    axial_n: f64,
    moment_nm: f64,
    reference_m: f64,
) -> Result<ServiceState, Refusal> {
    let ok = moduli.concrete_pa > 0.0
        && moduli.steel_pa > 0.0
        && moduli.shrinkage.is_finite()
        && axial_n.is_finite()
        && moment_nm.is_finite()
        && !bars.is_empty()
        && bars
            .iter()
            .all(|b| b.area_m2 > 0.0 && b.diameter_m > 0.0 && b.z_m.is_finite());
    if !ok {
        return Err(refusal(
            "cracking_input_invalid",
            "Módulos positivos, esforços finitos e ao menos uma barra.",
        ));
    }
    let (ec, es, sh) = (moduli.concrete_pa, moduli.steel_pa, moduli.shrinkage);
    // Moment about z = 0.
    let moment_nm = moment_nm + axial_n * reference_m;
    // Resultants and tangent for a strain plane.
    let state = |e0: f64, k: f64, all: bool| {
        let (mut n, mut m) = (0.0, 0.0);
        let mut size = 0.0;
        let mut t = [[0.0; 2]; 2];
        for (z, a) in section.z.iter().zip(&section.area) {
            let e = e0 + k * z;
            if e - sh > 0.0 {
                let s = ec * (e - sh);
                n += s * a;
                m += s * a * z;
                size += s * a;
            }
            if e - sh > 0.0 || all {
                let d = ec * a;
                t[0][0] += d;
                t[0][1] += d * z;
                t[1][1] += d * z * z;
            }
        }
        for b in bars {
            let e = e0 + k * b.z_m;
            // The layers hold concrete where the bar is: its share is taken
            // off while that concrete is compressed, (Es − Ec)·As.
            let active = e - sh > 0.0 || all;
            let s = es * e - if e - sh > 0.0 { ec * (e - sh) } else { 0.0 };
            n += s * b.area_m2;
            m += s * b.area_m2 * b.z_m;
            size += s.abs() * b.area_m2;
            let d = (es - if active { ec } else { 0.0 }) * b.area_m2;
            t[0][0] += d;
            t[0][1] += d * b.z_m;
            t[1][1] += d * b.z_m * b.z_m;
        }
        t[1][0] = t[0][1];
        (n, m, t, size)
    };
    // The resultants are the gradient of the convex energy
    // Π = ∫ ½·Ec·⟨ε − εcs⟩₊² dA + Σ ½·(Es·ε² − Ec·⟨ε − εcs⟩₊²)·As − N·ε₀ − M·κ:
    // Newton on Π with a backtracking line search converges whatever the
    // active zone does.
    let energy = |e0: f64, k: f64| {
        let mut w = 0.0;
        for (z, a) in section.z.iter().zip(&section.area) {
            let e = (e0 + k * z - sh).max(0.0);
            w += 0.5 * ec * e * e * a;
        }
        for b in bars {
            let e = e0 + k * b.z_m;
            let c = (e - sh).max(0.0);
            w += 0.5 * (es * e * e - ec * c * c) * b.area_m2;
        }
        w - axial_n * e0 - moment_nm * k
    };
    let (mut e0, mut k) = (0.0_f64, 0.0_f64);
    let scale = axial_n.abs() + moment_nm.abs() / 0.1 + 1.0;
    let mut converged = false;
    for iteration in 0..ITERATIONS {
        let (n, m, t, size) = state(e0, k, iteration == 0);
        let r = [axial_n - n, moment_nm - m];
        let residual = r[0].abs() + r[1].abs() / 0.1;
        // Relative to the loads and to the internal forces (round-off).
        if residual <= 1.0e-10 * scale + 1.0e-12 * size {
            converged = true;
            break;
        }
        let mut det = t[0][0] * t[1][1] - t[0][1] * t[1][0];
        let mut t = t;
        // No concrete in compression and one level of bars: the tangent of
        // the whole concrete is still a descent direction.
        if !greater(det.abs(), 1.0e-12 * t[0][0] * t[1][1]) {
            t = state(e0, k, true).2;
            det = t[0][0] * t[1][1] - t[0][1] * t[1][0];
        }
        if !greater(det.abs(), 0.0) || !det.is_finite() {
            return Err(refusal(
                "cracking_singular",
                "A seção fissurada não tem rigidez para estes esforços.",
            ));
        }
        let d0 = (r[0] * t[1][1] - r[1] * t[0][1]) / det;
        let d1 = (t[0][0] * r[1] - t[1][0] * r[0]) / det;
        // The full step when it reduces the residual; otherwise Armijo on Π
        // (slope along the step −r·d).
        let full = {
            let (n2, m2, _, _) = state(e0 + d0, k + d1, false);
            (axial_n - n2).abs() + (moment_nm - m2).abs() / 0.1
        };
        let mut step = 1.0;
        if full >= residual {
            let now = energy(e0, k);
            let slope = -(r[0] * d0 + r[1] * d1);
            while step > 1.0e-12
                && energy(e0 + step * d0, k + step * d1) > now + 1.0e-4 * step * slope
            {
                step /= 2.0;
            }
        }
        e0 += step * d0;
        k += step * d1;
    }
    if !converged {
        return Err(refusal(
            "cracking_not_converged",
            "O equilíbrio da seção fissurada não convergiu.",
        ));
    }
    let top = section.z.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let bottom = section.z.iter().copied().fold(f64::INFINITY, f64::min);
    let concrete = section
        .z
        .iter()
        .zip(&section.area)
        .filter(|(_, a)| **a > 0.0)
        .map(|(z, _)| ec * (e0 + k * z - sh).max(0.0))
        .fold(0.0, f64::max);
    let axis = (k != 0.0)
        .then(|| (sh - e0) / k)
        .filter(|x| *x > bottom && *x < top);
    let bars_pa = bars.iter().map(|b| -es * (e0 + k * b.z_m)).collect();
    let cracked = section
        .z
        .iter()
        .zip(&section.area)
        .any(|(z, a)| *a > 0.0 && e0 + k * z - sh < 0.0);
    Ok(ServiceState {
        strain: e0,
        curvature: k,
        neutral_axis_m: axis,
        concrete_pa: concrete,
        bars_pa,
        cracked,
    })
}

/// Declared crack width model.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WidthModel {
    pub c1: f64,
    pub c2: f64,
    pub c3: f64,
    pub c4: f64,
    /// Bond coefficient of the bar surface.
    pub bond: f64,
    /// Half side of the square of concrete around the bar, in diameters.
    pub region_diameters: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Width {
    pub first_m: f64,
    pub second_m: f64,
    pub width_m: f64,
    pub region_m2: f64,
    pub ratio: f64,
}

/// Area of the polygon clipped by an axis-aligned square.
fn clipped_area(polygon: &[P2], centre: P2, half: f64) -> f64 {
    let mut poly = polygon.to_vec();
    let edges: [(usize, f64, f64); 4] = [
        (0, centre[0] - half, 1.0),
        (0, centre[0] + half, -1.0),
        (1, centre[1] - half, 1.0),
        (1, centre[1] + half, -1.0),
    ];
    for (axis, at, sign) in edges {
        let inside = |p: &P2| sign * (p[axis] - at) >= 0.0;
        let mut out = Vec::new();
        for i in 0..poly.len() {
            let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
            let (ia, ib) = (inside(&a), inside(&b));
            if ia {
                out.push(a);
            }
            if ia != ib {
                let t = (at - a[axis]) / (b[axis] - a[axis]);
                out.push([a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]);
            }
        }
        poly = out;
        if poly.is_empty() {
            return 0.0;
        }
    }
    let mut s = 0.0;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        s += a[0] * b[1] - b[0] * a[1];
    }
    (s / 2.0).abs()
}

/// Crack width at a bar in tension. `outline` in the (y, z) plane; the bar
/// at (y, z). Without tension the width is zero.
pub fn width(
    model: &WidthModel,
    outline: &[P2],
    bar: [f64; 2],
    diameter: f64,
    stress_pa: f64,
    steel_modulus_pa: f64,
    tensile_pa: f64,
) -> Width {
    let region = clipped_area(outline, bar, model.region_diameters * diameter);
    let area = std::f64::consts::PI * diameter * diameter / 4.0;
    let ratio = area / region;
    if stress_pa <= 0.0 {
        return Width {
            first_m: 0.0,
            second_m: 0.0,
            width_m: 0.0,
            region_m2: region,
            ratio,
        };
    }
    let base = diameter / (model.c1 * model.bond) * stress_pa / steel_modulus_pa;
    let first = base * model.c2 * stress_pa / tensile_pa;
    let second = base * (model.c3 / ratio + model.c4);
    Width {
        first_m: first,
        second_m: second,
        width_m: first.min(second),
        region_m2: region,
        ratio,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(b: f64, h: f64) -> Vec<P2> {
        vec![[0.0, 0.0], [b, 0.0], [b, h], [0.0, h]]
    }

    #[test]
    fn cracked_rectangle_matches_the_transformed_section() {
        // Referência: b·x²/2 = n·As·(d − x), σs = n·M·(d − x)/Icr,
        // σc = M·x/Icr, Icr = b·x³/3 + n·As·(d − x)².
        let (b, h, d, a) = (0.2, 0.5, 0.45, 8.0e-4);
        let (ec, es) = (25.0e9, 200.0e9);
        let n = es / ec;
        let s = Layered::new(&rect(b, h), &[]).unwrap();
        let bars = [ServiceBar {
            z_m: h - d,
            area_m2: a,
            diameter_m: 0.016,
        }];
        let m = 60.0e3;
        // z medido da base; momento positivo encurta o topo.
        let r = solve(
            &s,
            &bars,
            Moduli {
                concrete_pa: ec,
                steel_pa: es,
                shrinkage: 0.0,
            },
            0.0,
            m,
            0.0,
        )
        .unwrap();
        let x = (-n * a + ((n * a).powi(2) + 2.0 * b * n * a * d).sqrt()) / b;
        let icr = b * x.powi(3) / 3.0 + n * a * (d - x).powi(2);
        assert!(
            (r.neutral_axis_m.unwrap() - (h - x)).abs() < 1e-3 * h,
            "{:?} {}",
            r.neutral_axis_m,
            h - x
        );
        assert!((r.bars_pa[0] / (n * m * (d - x) / icr) - 1.0).abs() < 1e-3);
        assert!((r.concrete_pa / (m * x / icr) - 1.0).abs() < 1e-3);
        assert!(r.cracked);
        // Bitola maior, mesma posição: tensão menor. Barra mais alta (d
        // menor): tensão maior.
        let more = solve(
            &s,
            &[ServiceBar {
                area_m2: 2.0 * a,
                ..bars[0]
            }],
            Moduli {
                concrete_pa: ec,
                steel_pa: es,
                shrinkage: 0.0,
            },
            0.0,
            m,
            0.0,
        )
        .unwrap();
        assert!(more.bars_pa[0] < r.bars_pa[0]);
        // Armadura dupla: referência com (n − 1)·As' na compressão,
        // b·x²/2 + (n − 1)·As'·(x − d') = n·As·(d − x).
        let (a2, d2) = (4.0e-4, 0.05);
        let double = solve(
            &s,
            &[
                bars[0],
                ServiceBar {
                    z_m: h - d2,
                    area_m2: a2,
                    diameter_m: 0.016,
                },
            ],
            Moduli {
                concrete_pa: ec,
                steel_pa: es,
                shrinkage: 0.0,
            },
            0.0,
            m,
            0.0,
        )
        .unwrap();
        let (p, q) = (n * a + (n - 1.0) * a2, n * a * d + (n - 1.0) * a2 * d2);
        let x2 = (-p + (p * p + 2.0 * b * q).sqrt()) / b;
        let i2 =
            b * x2.powi(3) / 3.0 + (n - 1.0) * a2 * (x2 - d2).powi(2) + n * a * (d - x2).powi(2);
        assert!(
            (double.concrete_pa / (m * x2 / i2) - 1.0).abs() < 1e-3,
            "{} {}",
            double.concrete_pa,
            m * x2 / i2
        );
        assert!((double.bars_pa[0] / (n * m * (d - x2) / i2) - 1.0).abs() < 1e-3);
        let higher = solve(
            &s,
            &[ServiceBar {
                z_m: 0.1,
                ..bars[0]
            }],
            Moduli {
                concrete_pa: ec,
                steel_pa: es,
                shrinkage: 0.0,
            },
            0.0,
            m,
            0.0,
        )
        .unwrap();
        assert!(higher.bars_pa[0] > r.bars_pa[0]);
    }

    #[test]
    fn a_single_bar_slab_strip_converges_from_any_start() {
        let s = Layered::new(&rect(0.15, 0.2), &[]).unwrap();
        let bar = [ServiceBar {
            z_m: 0.03,
            area_m2: 7.85e-5,
            diameter_m: 0.01,
        }];
        let moduli = Moduli {
            concrete_pa: 30.0e9,
            steel_pa: 200.0e9,
            shrinkage: 0.0,
        };
        for m in [1.0, 100.0, 1.0e3, 3.0e3] {
            let r = solve(&s, &bar, moduli, 0.0, m, 0.1).unwrap();
            assert!(r.bars_pa[0] > 0.0);
        }
        // Longo prazo com retração: mesma coisa.
        let r = solve(
            &s,
            &bar,
            Moduli {
                concrete_pa: 10.0e9,
                shrinkage: 3.0e-4,
                ..moduli
            },
            0.0,
            2.0e3,
            0.1,
        )
        .unwrap();
        assert!(r.bars_pa[0] > 0.0);
    }

    #[test]
    fn tie_long_term_and_width() {
        // Tirante: concreto todo tracionado, σs = N/As em cada barra.
        let (b, h) = (0.3, 0.3);
        let s = Layered::new(&rect(b, h), &[]).unwrap();
        let bar = |z| ServiceBar {
            z_m: z,
            area_m2: 4.0e-4,
            diameter_m: 0.02,
        };
        let bars = [bar(0.05), bar(0.25)];
        let moduli = Moduli {
            concrete_pa: 25.0e9,
            steel_pa: 200.0e9,
            shrinkage: 0.0,
        };
        let t = solve(&s, &bars, moduli, -200.0e3, 0.0, h / 2.0).unwrap();
        for s in &t.bars_pa {
            assert!((s - 200.0e3 / 8.0e-4).abs() < 1e-6 * 250.0e6, "{:?}", t);
        }
        assert_eq!(t.concrete_pa, 0.0);
        // Longo prazo em compressão centrada: módulo efetivo Ec/(1 + φ).
        // Referência: N = σc·(Ac − As) + σs·As, εc = ε.
        let phi = 2.0;
        let n = 1.0e6;
        let long = solve(
            &s,
            &bars,
            Moduli {
                concrete_pa: 25.0e9 / (1.0 + phi),
                ..moduli
            },
            n,
            0.0,
            h / 2.0,
        )
        .unwrap();
        // Concreto líquido: Ac − As.
        let ac = b * h - 8.0e-4;
        let e = n / (25.0e9 / (1.0 + phi) * ac + 200.0e9 * 8.0e-4);
        assert!((long.strain / e - 1.0).abs() < 1e-3, "{} {e}", long.strain);
        assert!((long.bars_pa[0] + 200.0e9 * e).abs() < 1e-3 * 200.0e9 * e);
        // Retração livre com carga nula: concreto tracionado não resiste; as
        // barras ficam sem tensão (seção sem aderência à tração do concreto).
        let sh = solve(
            &s,
            &bars,
            Moduli {
                shrinkage: 3.0e-4,
                ..moduli
            },
            0.0,
            0.0,
            h / 2.0,
        )
        .unwrap();
        assert!(sh.bars_pa.iter().all(|s| s.abs() < 1.0));
        // Abertura: dois ramos à mão.
        let model = WidthModel {
            c1: 12.5,
            c2: 3.0,
            c3: 4.0,
            c4: 45.0,
            bond: 2.25,
            region_diameters: 7.5,
        };
        let sigma = 250.0e6;
        let w = width(
            &model,
            &rect(b, h),
            [0.05, 0.05],
            0.02,
            sigma,
            200.0e9,
            2.9e6,
        );
        // Quadrado de meio lado 0,15 m em torno de (0,05; 0,05), cortado na
        // seção: 0,20 x 0,20.
        assert!((w.region_m2 - 0.04).abs() < 1e-12);
        let base = 0.02 / (12.5 * 2.25) * sigma / 200.0e9;
        let rho = std::f64::consts::PI * 0.0001 / 0.04;
        assert!((w.first_m - base * 3.0 * sigma / 2.9e6).abs() < 1e-12);
        assert!((w.second_m - base * (4.0 / rho + 45.0)).abs() < 1e-12);
        assert_eq!(w.width_m, w.first_m.min(w.second_m));
    }
}
#[cfg(test)]
mod robustness {
    use super::*;
    /// Momentos pequenos, nulos, negativos e forças normais residuais de
    /// arredondamento, em curto e longo prazo: todos convergem.
    #[test]
    fn every_demand_of_a_beam_converges() {
        let o = vec![[-0.1, -0.25], [0.1, -0.25], [0.1, 0.25], [-0.1, 0.25]];
        let s = Layered::new(&o, &[]).unwrap();
        let a = std::f64::consts::PI * 0.0125 * 0.0125;
        let t = std::f64::consts::PI * 0.005 * 0.005;
        let bars = [
            ServiceBar {
                z_m: -0.2,
                area_m2: a,
                diameter_m: 0.025,
            },
            ServiceBar {
                z_m: -0.2,
                area_m2: a,
                diameter_m: 0.025,
            },
            ServiceBar {
                z_m: 0.2,
                area_m2: t,
                diameter_m: 0.01,
            },
            ServiceBar {
                z_m: 0.2,
                area_m2: t,
                diameter_m: 0.01,
            },
        ];
        let moduli = Moduli {
            concrete_pa: 30.0e9,
            steel_pa: 200.0e9,
            shrinkage: 0.0,
        };
        let long = Moduli {
            concrete_pa: 10.0e9,
            steel_pa: 200.0e9,
            shrinkage: 3.0e-4,
        };
        for mo in [moduli, long] {
            for m in [-1.0e-6, 0.0, 1.0e-6, 1.0, 1.0e3, 2.0e4, 8.3e4, -5.0] {
                for n in [0.0, 1.0e-9, -1.0e-9] {
                    let r = solve(&s, &bars, mo, n, m, 0.0);
                    assert!(r.is_ok(), "m {m} n {n} {:?} {r:?}", mo.shrinkage);
                }
            }
        }
    }
}
