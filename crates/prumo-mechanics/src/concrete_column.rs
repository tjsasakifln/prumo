//! Local second order effects of reinforced concrete columns (PRU-045):
//! curvature declared by the user, and the refined analysis with the real
//! moment-curvature relation. Compression is N < 0, as in the engine.
use crate::concrete::{Forces, SECTION_TOLERANCE, Section};
use crate::declared::{Coefficient, NormReference, Refusal, refusal, text};
use crate::deflection::{SpanSupport, integrate};
use serde::{Deserialize, Serialize};

const SEGMENTS: usize = 12;
const MAX_ITERATIONS: usize = 200;
/// Relative error of the moment for which a curvature is found.
const CURVATURE_TOLERANCE: f64 = 1.0e-7;
/// Relative change of the deflected shape that ends the iteration.
pub const DEFLECTION_TOLERANCE: f64 = 1.0e-6;

/// Equivalent length for bending about one axis, always with who assumed it
/// and why.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EffectiveLength {
    pub length_m: f64,
    /// Restraint at the ends that gives this length.
    pub hypothesis: String,
    pub reference: NormReference,
}

impl EffectiveLength {
    pub fn error(&self) -> Option<String> {
        (!(0.05..=200.0).contains(&self.length_m)
            || !text(&self.hypothesis, 2_000)
            || !self.reference.stated())
        .then(|| {
            "comprimento equivalente de 5 cm a 200 m, com a hipótese de vinculação e a referência"
                .into()
        })
    }
}

/// 1/r = numerator/(h·(ν + offset)) ≤ maximum/h and e₂ = le²·(1/r)/shape.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CurvatureMethod {
    pub numerator: Coefficient,
    pub offset: Coefficient,
    pub maximum: Coefficient,
    pub shape: Coefficient,
    /// Equivalent uniform moment: a + b·(M_B/M_A) ≥ minimum.
    pub uniform_moment: [Coefficient; 3],
    /// Largest slenderness of the method.
    pub maximum_slenderness: Coefficient,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnLimits {
    /// Up to here the local second order may be neglected.
    pub neglect_slenderness: Coefficient,
    /// Above here no implemented method applies.
    pub maximum_slenderness: Coefficient,
    /// Minimum first order moment: N·(a + b·h).
    pub minimum_eccentricity: [Coefficient; 2],
    /// Longitudinal steel over the gross concrete.
    pub minimum_steel_ratio: Coefficient,
    pub maximum_steel_ratio: Coefficient,
}

impl CurvatureMethod {
    pub fn error(&self) -> Option<String> {
        let [a, b, c] = &self.uniform_moment;
        self.numerator
            .error("numerador da curvatura", 1.0e-5, 0.1)
            .or_else(|| self.offset.error("parcela somada a ν", 0.0, 10.0))
            .or_else(|| self.maximum.error("curvatura máxima", 1.0e-5, 0.1))
            .or_else(|| self.shape.error("fator da deformada", 1.0, 20.0))
            .or_else(|| a.error("momento equivalente, termo constante", 0.0, 2.0))
            .or_else(|| b.error("momento equivalente, termo da razão", 0.0, 2.0))
            .or_else(|| c.error("momento equivalente mínimo", 0.0, 1.0))
            .or_else(|| {
                self.maximum_slenderness
                    .error("esbeltez máxima do método", 1.0, 500.0)
            })
    }
    /// `|M_A| ≥ |M_B|`; the ratio is positive in single curvature.
    pub fn equivalent(&self, a: f64, b: f64) -> f64 {
        let ratio = if a == 0.0 { 1.0 } else { b / a };
        let [x, y, z] = &self.uniform_moment;
        (x.value + y.value * ratio).max(z.value) * a
    }
    /// Second order moment for `axial` compression (N > 0) and the depth in
    /// the plane of bending.
    pub fn second_order(&self, axial: f64, length_m: f64, depth_m: f64, concrete_n: f64) -> f64 {
        let nu = axial / concrete_n;
        let curvature =
            (self.numerator.value / (nu + self.offset.value)).min(self.maximum.value) / depth_m;
        axial * length_m * length_m / self.shape.value * curvature
    }
}

impl ColumnLimits {
    pub fn error(&self) -> Option<String> {
        self.neglect_slenderness
            .error("esbeltez de dispensa", 0.0, 200.0)
            .or_else(|| {
                self.maximum_slenderness
                    .error("esbeltez máxima", 1.0, 500.0)
            })
            .or_else(|| {
                self.minimum_eccentricity[0].error(
                    "excentricidade mínima, termo constante (m)",
                    0.0,
                    0.2,
                )
            })
            .or_else(|| {
                self.minimum_eccentricity[1].error(
                    "excentricidade mínima, termo da altura",
                    0.0,
                    1.0,
                )
            })
            .or_else(|| {
                self.minimum_steel_ratio
                    .error("taxa mínima de armadura", 0.0, 0.1)
            })
            .or_else(|| {
                self.maximum_steel_ratio
                    .error("taxa máxima de armadura", 0.0, 0.2)
            })
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RefinedState {
    /// Largest total moment and where: the section to verify.
    pub fraction: f64,
    pub forces: Forces,
    /// Largest deflection for bending about y and about z (m).
    pub deflection_m: [f64; 2],
    pub iterations: usize,
}

/// Curvatures (κy, κz) that balance N, My and Mz, or `None` beyond the
/// resistance.
fn curvature(s: &Section<'_>, f: Forces, start: [f64; 2]) -> Option<[f64; 2]> {
    let target = f.my.hypot(f.mz);
    // Below the noise of the axial equilibrium times the size of the section
    // a moment is zero.
    let floor = 10.0 * SECTION_TOLERANCE * s.moment_scale();
    if target <= floor {
        return Some([0.0; 2]);
    }
    let moment = |k: [f64; 2]| s.moment_at(f.n, k[0], k[1]).map(|(f, _)| [f.my, f.mz]);
    let mut k = start;
    let mut m = moment(k);
    while m.is_none() {
        k = k.map(|v| v / 2.0);
        if k[0].hypot(k[1]) < 1.0e-12 {
            return None;
        }
        m = moment(k);
    }
    let error = |m: [f64; 2]| (m[0] - f.my).hypot(m[1] - f.mz) / target;
    let mut m = m?;
    for _ in 0..60 {
        let e = error(m);
        if e * target <= CURVATURE_TOLERANCE * target + floor {
            return Some(k);
        }
        // Large enough for the moment to change more than the tolerance of the
        // axial equilibrium.
        let h = 1.0e-3 * k[0].hypot(k[1]).max(1.0e-4);
        let one = |axis: usize| {
            let mut p = k;
            p[axis] += h;
            moment(p)
                .map(|v| [(v[0] - m[0]) / h, (v[1] - m[1]) / h])
                .or_else(|| {
                    p[axis] -= 2.0 * h;
                    moment(p).map(|v| [(m[0] - v[0]) / h, (m[1] - v[1]) / h])
                })
        };
        let (a, b) = (one(0)?, one(1)?);
        let det = a[0] * b[1] - b[0] * a[1];
        let r = [f.my - m[0], f.mz - m[1]];
        let d = [
            (r[0] * b[1] - r[1] * b[0]) / det,
            (a[0] * r[1] - a[1] * r[0]) / det,
        ];
        if !d[0].is_finite() || !d[1].is_finite() {
            return None;
        }
        let mut t = 1.0;
        loop {
            let next = [k[0] + t * d[0], k[1] + t * d[1]];
            if let Some(v) = moment(next)
                && error(v) < e
            {
                (k, m) = (next, v);
                break;
            }
            t /= 2.0;
            if t < 1.0e-4 {
                return None;
            }
        }
    }
    None
}

/// Column hinged at the two ends of its equivalent length, with the first
/// order moments `first(fraction)` of the analysis and the second order from
/// its own deflection. `sections` gives the section at each fraction.
///
/// `lengths[0]` is for bending about y. The divergence of the deflected shape
/// or a moment beyond the resistance is instability, never a result.
pub fn refined<'s, 'm: 's>(
    sections: &dyn Fn(f64) -> &'s Section<'m>,
    n: f64,
    first: &dyn Fn(f64) -> [f64; 2],
    lengths: [f64; 2],
) -> Result<RefinedState, Refusal> {
    let compression = (-n).max(0.0);
    let at: Vec<f64> = (0..=SEGMENTS).map(|i| i as f64 / SEGMENTS as f64).collect();
    let mut w = vec![[0.0_f64; 2]; at.len()];
    let mut k = vec![[1.0e-6_f64; 2]; at.len()];
    let unstable = || {
        refusal(
            "column_unstable",
            "A deformada não encontra equilíbrio: instabilidade ou ruptura antes da solicitação de cálculo.",
        )
    };
    for iteration in 1..=MAX_ITERATIONS {
        let mut worst = (0.0, 0.0, Forces::default());
        for (i, t) in at.iter().enumerate() {
            let own = first(*t);
            let m = |a: usize| own[a] + compression * w[i][a];
            let f = Forces {
                n,
                my: m(0),
                mz: m(1),
            };
            let size = f.my.hypot(f.mz);
            if size >= worst.0 {
                worst = (size, *t, f);
            }
            k[i] = curvature(
                sections(*t),
                f,
                if k[i] == [0.0; 2] { [1.0e-6; 2] } else { k[i] },
            )
            .ok_or_else(unstable)?;
        }
        let mut change = 0.0_f64;
        let mut largest = [0.0_f64; 2];
        for a in 0..2 {
            let x: Vec<f64> = at.iter().map(|t| t * lengths[a]).collect();
            // Positive curvature and positive deflection for a positive moment.
            let c: Vec<f64> = k.iter().map(|k| k[a]).collect();
            for (i, v) in integrate(&x, &c, SpanSupport::BothEnds)
                .into_iter()
                .enumerate()
            {
                change = change.max((v - w[i][a]).abs() / lengths[a]);
                w[i][a] = v;
                if v.abs() > largest[a].abs() {
                    largest[a] = v;
                }
            }
            if largest[a].abs() > lengths[a] / 4.0 {
                return Err(unstable());
            }
        }
        if change <= DEFLECTION_TOLERANCE * 1.0e-2 {
            return Ok(RefinedState {
                fraction: worst.1,
                forces: worst.2,
                deflection_m: largest,
                iterations: iteration,
            });
        }
    }
    Err(unstable())
}

/// First order moments between two ends: straight line.
pub fn between(start: [f64; 2], end: [f64; 2]) -> impl Fn(f64) -> [f64; 2] {
    move |t| [0, 1].map(|a| start[a] + (end[a] - start[a]) * t)
}

/// Distance from the fixed end, as a fraction of the cantilever, of a point of
/// the equivalent column: the fixed end is in the middle and the free end is
/// mirrored at both ends.
pub fn mirrored(t: f64) -> f64 {
    (2.0 * t - 1.0).abs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::concrete::tests::{c, concrete, rectangle, steel};
    use crate::concrete::{Bar, SectionGeometry};

    fn geometry(b: f64, h: f64, d: f64) -> SectionGeometry {
        let e = 0.04;
        SectionGeometry {
            outline_m: rectangle(b, h),
            openings_m: vec![],
            bars: [(e, e), (b - e, e), (b - e, h - e), (e, h - e)]
                .map(|(y_m, z_m)| Bar {
                    y_m,
                    z_m,
                    diameter_m: d,
                })
                .to_vec(),
            deduct_bar_area: false,
        }
    }

    /// Momento pequeno: o pilar responde com a rigidez tangente da seção e a
    /// amplificação é a da coluna elástica, sec(π/2·√(N/Ne)).
    #[test]
    fn small_moments_follow_the_elastic_secant_formula() {
        let (concrete, steel) = (concrete(), steel());
        let s = Section::new(geometry(0.3, 0.4, 0.02), &concrete, &steel).unwrap();
        let (n, l, m) = (-600.0e3, 6.0, 200.0);
        let (f, _) = s.moment_at(n, 1.0e-6, 0.0).unwrap();
        let ei = f.my / 1.0e-6;
        let r = refined(&|_| &s, n, &between([m, 0.0], [m, 0.0]), [l, l]).unwrap();
        let euler = std::f64::consts::PI.powi(2) * ei / (l * l);
        let exact = m / (std::f64::consts::FRAC_PI_2 * (600.0e3 / euler).sqrt()).cos();
        assert!(
            (r.forces.my - exact).abs() < 3e-3 * exact,
            "{} {exact}",
            r.forces.my
        );
        assert!((r.fraction - 0.5).abs() < 1e-12);
    }

    /// Integração independente por tiro (Runge-Kutta em 200 passos) da mesma
    /// relação momento-curvatura, com fissuração.
    #[test]
    fn cracked_column_matches_an_independent_shooting_solution() {
        let (concrete, steel) = (concrete(), steel());
        let s = Section::new(geometry(0.3, 0.3, 0.02), &concrete, &steel).unwrap();
        let (n, l, m) = (-400.0e3, 5.0, [40.0e3, 34.0e3]);
        let r = refined(&|_| &s, n, &between([m[0], 0.0], [m[1], 0.0]), [l, l]).unwrap();
        // Tabela κ(M) por varredura.
        let table: Vec<(f64, f64)> = (0..=600)
            .map_while(|i| {
                let k = 5.0e-5 * f64::from(i);
                s.moment_at(n, k, 0.0).map(|(f, _)| (f.my, k))
            })
            .collect();
        let kappa = |m: f64| {
            let i = table.partition_point(|p| p.0 < m).clamp(1, table.len() - 1);
            let (a, b) = (table[i - 1], table[i]);
            a.1 + (b.1 - a.1) * (m - a.0) / (b.0 - a.0)
        };
        let shoot = |slope: f64| {
            let (steps, mut w, mut v, mut top) = (200, 0.0, slope, 0.0_f64);
            let h = l / f64::from(steps);
            let g = |x: f64, w: f64| -kappa(m[0] + (m[1] - m[0]) * x / l + 400.0e3 * w);
            for i in 0..steps {
                let x = h * f64::from(i);
                top = top.max(m[0] + (m[1] - m[0]) * x / l + 400.0e3 * w);
                let (a1, b1) = (v, g(x, w));
                let (a2, b2) = (v + h / 2.0 * b1, g(x + h / 2.0, w + h / 2.0 * a1));
                let (a3, b3) = (v + h / 2.0 * b2, g(x + h / 2.0, w + h / 2.0 * a2));
                let (a4, b4) = (v + h * b3, g(x + h, w + h * a3));
                w += h * (a1 + 2.0 * a2 + 2.0 * a3 + a4) / 6.0;
                v += h * (b1 + 2.0 * b2 + 2.0 * b3 + b4) / 6.0;
            }
            (w, top)
        };
        let (mut a, mut b) = (0.0, 0.05);
        for _ in 0..80 {
            let x = (a + b) / 2.0;
            if shoot(x).0 > 0.0 { b = x } else { a = x }
        }
        let exact = shoot((a + b) / 2.0).1;
        assert!(
            (r.forces.my - exact).abs() < 0.01 * exact,
            "{} {exact}",
            r.forces.my
        );
        assert!(exact > 1.05 * m[0], "o caso tem segunda ordem: {exact}");
    }

    #[test]
    fn instability_is_not_a_result_and_creep_increases_the_moment() {
        let (concrete, steel) = (concrete(), steel());
        let mut s = Section::new(geometry(0.25, 0.25, 0.016), &concrete, &steel).unwrap();
        let at = |s: &Section<'_>, n: f64, l: f64| {
            refined(
                &|_| s,
                n,
                &between([12.0e3, 6.0e3], [12.0e3, 6.0e3]),
                [l, l],
            )
        };
        assert_eq!(at(&s, -500.0e3, 12.0).unwrap_err().code, "column_unstable");
        let short = at(&s, -500.0e3, 3.0).unwrap();
        s.creep = 2.0;
        let crept = at(&s, -500.0e3, 3.0).unwrap();
        assert!(crept.forces.my > 1.01 * short.forces.my && crept.forces.mz > short.forces.mz);
        // Tração não amplifica.
        let tension = at(&s, 10.0e3, 3.0).unwrap();
        assert!((tension.forces.my - 12.0e3).abs() < 1e-6);
    }

    /// Balanço com força horizontal na ponta: M = H·tan(kL)/k na base, no
    /// meio da coluna equivalente de comprimento 2L.
    #[test]
    fn cantilever_matches_the_elastic_tangent_formula() {
        let (concrete, steel) = (concrete(), steel());
        let s = Section::new(geometry(0.3, 0.4, 0.02), &concrete, &steel).unwrap();
        let (n, l, h) = (-600.0e3, 3.0, 60.0);
        let ei = s.moment_at(n, 1.0e-6, 0.0).unwrap().0.my / 1.0e-6;
        let first = |t: f64| [h * l * (1.0 - mirrored(t)), 0.0];
        let r = refined(&|_| &s, n, &first, [2.0 * l, 2.0 * l]).unwrap();
        let k = (600.0e3 / ei).sqrt();
        let exact = h * (k * l).tan() / k;
        assert!(
            (r.forces.my - exact).abs() < 5e-3 * exact,
            "{} {exact}",
            r.forces.my
        );
        assert!(r.fraction == 0.5 && exact > 1.05 * h * l);
    }

    /// Flexão oblíqua com compressão moderada: a curvatura é achada para
    /// qualquer direção abaixo da resistência, e só abaixo dela.
    #[test]
    fn oblique_curvature_is_found_up_to_the_resistance() {
        let (concrete, steel) = (concrete(), steel());
        let s = Section::new(geometry(0.4, 0.4, 0.025), &concrete, &steel).unwrap();
        for degrees in [0.0_f64, 20.0, 33.7, 45.0, 80.0, 123.7, 270.0] {
            let (sin, cos) = degrees.to_radians().sin_cos();
            for n in [-1.5e6, -5.0e5, -1.0e3, 0.0] {
                let unit = Forces {
                    n,
                    my: 1.0e4 * cos,
                    mz: 1.0e4 * sin,
                };
                let limit = 1.0 / s.capacity(unit).unwrap().utilisation;
                for share in [1.0e-3, 0.1, 0.5, 0.9, 0.98] {
                    let f = Forces {
                        n,
                        my: share * limit * unit.my,
                        mz: share * limit * unit.mz,
                    };
                    let k = curvature(&s, f, [1.0e-6; 2])
                        .unwrap_or_else(|| panic!("{degrees} {n} {share}"));
                    let (r, _) = s.moment_at(n, k[0], k[1]).unwrap();
                    // A precisão da seção é relativa à sua resistência.
                    assert!((r.my - f.my).hypot(r.mz - f.mz) < 1.0e-6 * limit * 1.0e4);
                }
                let beyond = Forces {
                    n,
                    my: 1.02 * limit * unit.my,
                    mz: 1.02 * limit * unit.mz,
                };
                assert!(
                    curvature(&s, beyond, [1.0e-6; 2]).is_none(),
                    "{degrees} {n}"
                );
            }
        }
    }

    #[test]
    fn curvature_method_matches_hand_values() {
        let m = CurvatureMethod {
            numerator: c(0.005),
            offset: c(0.5),
            maximum: c(0.005),
            shape: c(10.0),
            uniform_moment: [c(0.6), c(0.4), c(0.4)],
            maximum_slenderness: c(90.0),
        };
        // ν = 0,75: 1/r = 0,005/(0,3·1,25).
        let v = m.second_order(1.35e6, 4.0, 0.3, 1.8e6);
        assert!((v - 1.35e6 * 1.6 * 0.005 / 0.375).abs() < 1e-6);
        // ν pequeno: curvatura limitada.
        assert!((m.second_order(1.0e4, 4.0, 0.3, 1.8e6) - 1.0e4 * 1.6 * 0.005 / 0.3).abs() < 1e-9);
        assert!((m.equivalent(100.0, 50.0) - 80.0).abs() < 1e-12);
        assert!((m.equivalent(-100.0, 100.0) + 40.0).abs() < 1e-12);
    }
}
