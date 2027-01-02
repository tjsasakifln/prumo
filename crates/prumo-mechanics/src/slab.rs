//! PRU-046: design of plates from their moment field.
//!
//! Three explicit steps, each one reported:
//! 1. rotation of the moments (mx, my, mxy) of the shell frame to the axes of
//!    the reinforcement (tensor transformation);
//! 2. Wood–Armer transformation of (mx, my, mxy) in those axes into the
//!    moments that the two orthogonal layers of each face must resist
//!    (Wood, 1968; Armer, 1968, published method of plate theory, not a
//!    value of a standard);
//! 3. integration of those moments along a cut, so that the reinforcement
//!    comes from the mean over a strip and not from a nodal peak that grows
//!    with the refinement of the mesh near a support or a point load.
//!
//! Sign: mx > 0 stretches the face +z of the plate (convention of the
//! shells of the engine). "Face +z" and "face −z" are used instead of top
//! and bottom, because the normal of a surface may point either way.
use crate::concrete::{Bar, ConcreteMaterial, Forces, Section, SectionGeometry, SteelMaterial};
use crate::declared::{Refusal, refusal};
use serde::{Deserialize, Serialize};

/// Moments of a plate per unit width (N·m/m): [mx, my, mxy].
pub type PlateMoments = [f64; 3];

/// Moments in axes turned by `angle_rad` from x towards y.
pub fn rotate(m: PlateMoments, angle_rad: f64) -> PlateMoments {
    let (s, c) = angle_rad.sin_cos();
    let [mx, my, mxy] = m;
    [
        mx * c * c + my * s * s + 2.0 * mxy * s * c,
        mx * s * s + my * c * c - 2.0 * mxy * s * c,
        (my - mx) * s * c + mxy * (c * c - s * s),
    ]
}

/// Which Wood–Armer equation gave the pair of moments of a face.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WoodArmerCase {
    /// m*x = m ± |mxy| in both directions.
    General,
    /// One direction would need a negative moment: it is set to zero and the
    /// other one carries mxy²/|m|.
    OneDirectionZero,
    /// No reinforcement needed on this face.
    None,
}

/// Moments that the layers x and y of one face must resist (N·m/m, ≥ 0).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FaceMoments {
    pub x: f64,
    pub y: f64,
    pub case: WoodArmerCase,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WoodArmer {
    /// Layers that the positive moments stretch.
    pub positive_z: FaceMoments,
    pub negative_z: FaceMoments,
}

/// Face stretched by positive moments; the other face is found with the
/// moments negated.
fn face(mx: f64, my: f64, mxy: f64) -> FaceMoments {
    let t = mxy.abs();
    let (mut x, mut y) = (mx + t, my + t);
    let mut case = WoodArmerCase::General;
    if x < 0.0 && y < 0.0 {
        return FaceMoments {
            x: 0.0,
            y: 0.0,
            case: WoodArmerCase::None,
        };
    }
    if x < 0.0 {
        // mx is negative here, so |mx| > 0.
        x = 0.0;
        y = my + mxy * mxy / mx.abs();
        case = WoodArmerCase::OneDirectionZero;
    } else if y < 0.0 {
        y = 0.0;
        x = mx + mxy * mxy / my.abs();
        case = WoodArmerCase::OneDirectionZero;
    }
    if x <= 0.0 && y <= 0.0 {
        return FaceMoments {
            x: 0.0,
            y: 0.0,
            case: WoodArmerCase::None,
        };
    }
    FaceMoments {
        x: x.max(0.0),
        y: y.max(0.0),
        case,
    }
}

/// Wood–Armer moments of both faces, in the axes of `m`.
pub fn wood_armer(m: PlateMoments) -> WoodArmer {
    let [mx, my, mxy] = m;
    WoodArmer {
        positive_z: face(mx, my, mxy),
        negative_z: face(-mx, -my, mxy),
    }
}

/// Resisted moment of the two layers of one face about a direction at angle
/// `phi` from x: mx·cos² + my·sin² (orthogonal bars, no dowel action). Used
/// by the tests to confirm that the Wood–Armer pair covers the normal moment
/// in every direction.
pub fn resisted_normal_moment(f: &FaceMoments, phi: f64) -> f64 {
    let (s, c) = phi.sin_cos();
    f.x * c * c + f.y * s * s
}

/// Trapezoidal integral of `values` over the abscissas `s` (increasing).
pub fn integrate(s: &[f64], values: &[f64]) -> f64 {
    s.windows(2)
        .zip(values.windows(2))
        .map(|(x, v)| 0.5 * (v[0] + v[1]) * (x[1] - x[0]))
        .sum()
}

/// Steel for a moment: per metre of a solid plate, or per rib.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RequiredSteel {
    /// m²/m for a plate, m² per rib; zero when no moment acts.
    pub area_m2_per_m: f64,
    /// x/d at the ultimate state with that steel; absent without moment.
    pub neutral_axis_ratio: Option<f64>,
    /// The resistance is limited by the concrete: even the largest steel
    /// area tried does not reach the moment.
    pub concrete_limited: bool,
}

/// One rib of a ribbed slab with its share of the topping: a T section with
/// the flange as wide as the spacing of the ribs. The topping is counted
/// once, in the flange of its own rib: the stiffness and the strength of the
/// topping and of the ribs are never added twice.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RibGeometry {
    /// Spacing of the ribs, axis to axis (m): width of the flange.
    pub spacing_m: f64,
    /// Thickness of the topping (m).
    pub topping_m: f64,
    pub rib_width_m: f64,
    /// Total depth, topping included (m).
    pub depth_m: f64,
}

impl RibGeometry {
    pub fn error(&self) -> Option<&'static str> {
        let ok = [
            self.spacing_m,
            self.topping_m,
            self.rib_width_m,
            self.depth_m,
        ]
        .iter()
        .all(|v| v.is_finite() && *v > 0.0 && *v <= 10.0)
            && self.rib_width_m <= self.spacing_m
            && self.topping_m < self.depth_m;
        (!ok).then_some("nervura com largura até o espaçamento e capa mais fina que a altura")
    }
}

/// What the steel is placed in.
#[derive(Clone, Copy, Debug)]
pub enum Strip {
    /// 1 m of a solid plate.
    Solid { thickness_m: f64 },
    /// One rib; `flange_compressed` for the moment that stretches the rib.
    Rib {
        rib: RibGeometry,
        flange_compressed: bool,
    },
}

/// Bars that stand for a distributed layer in the strip of 1 m.
const LAYER_BARS: usize = 100;
/// Bars that stand for the steel of a rib stretched in the web.
const RIB_BARS: usize = 2;
/// Largest area tried in a plate (m²/m): bars of 10 mm every 10 mm.
pub const MAX_LAYER_AREA: f64 = LAYER_BARS as f64 * std::f64::consts::PI * 0.01 * 0.01 / 4.0;
const MIN_BAR: f64 = 1.0e-3;

struct Layout {
    outline: Vec<[f64; 2]>,
    height: f64,
    /// Band where the bars are spread: start and width.
    band: [f64; 2],
    bars: usize,
}

fn layout(strip: Strip) -> Layout {
    match strip {
        Strip::Solid { thickness_m: h } => Layout {
            outline: vec![[0.0, 0.0], [1.0, 0.0], [1.0, h], [0.0, h]],
            height: h,
            band: [0.0, 1.0],
            bars: LAYER_BARS,
        },
        Strip::Rib {
            rib,
            flange_compressed,
        } => {
            let (bf, bw, hf, h) = (rib.spacing_m, rib.rib_width_m, rib.topping_m, rib.depth_m);
            let (y0, y1) = ((bf - bw) / 2.0, (bf + bw) / 2.0);
            // z measured from the compressed face.
            if flange_compressed {
                Layout {
                    outline: vec![
                        [0.0, 0.0],
                        [bf, 0.0],
                        [bf, hf],
                        [y1, hf],
                        [y1, h],
                        [y0, h],
                        [y0, hf],
                        [0.0, hf],
                    ],
                    height: h,
                    band: [y0, bw],
                    bars: RIB_BARS,
                }
            } else {
                let w = h - hf;
                Layout {
                    outline: vec![
                        [y0, 0.0],
                        [y1, 0.0],
                        [y1, w],
                        [bf, w],
                        [bf, h],
                        [0.0, h],
                        [0.0, w],
                        [y0, w],
                    ],
                    height: h,
                    band: [0.0, bf],
                    bars: LAYER_BARS,
                }
            }
        }
    }
}

fn largest(l: &Layout, depth: f64) -> f64 {
    let spacing = l.band[1] / l.bars as f64;
    // Slightly inside, so that rounding never puts a bar on the edge.
    let d = 0.999 * spacing.min(2.0 * (l.height - depth)).min(0.1);
    l.bars as f64 * std::f64::consts::PI * d * d / 4.0
}

fn strip_section<'a>(
    l: &Layout,
    depth: f64,
    area: f64,
    concrete: &'a ConcreteMaterial,
    steel: &'a SteelMaterial,
) -> Result<Section<'a>, Refusal> {
    let diameter = (4.0 * area / (l.bars as f64 * std::f64::consts::PI))
        .sqrt()
        .max(MIN_BAR);
    let spacing = l.band[1] / l.bars as f64;
    let bars = (0..l.bars)
        .map(|k| Bar {
            y_m: l.band[0] + spacing * (k as f64 + 0.5),
            // Measured from the compressed face (z = 0); the stretched face
            // is z = height, stretched by My > 0.
            z_m: depth,
            diameter_m: diameter,
        })
        .collect();
    Section::new(
        SectionGeometry {
            outline_m: l.outline.clone(),
            openings_m: vec![],
            bars,
            deduct_bar_area: false,
        },
        concrete,
        steel,
    )
}

fn checked(strip: Strip, moment: f64, depth: f64) -> Result<Layout, Refusal> {
    if let Strip::Rib { rib, .. } = strip
        && let Some(e) = rib.error()
    {
        return Err(refusal("slab_layer_invalid", e));
    }
    let l = layout(strip);
    if !(moment.is_finite() && l.height > 0.0 && depth > 0.0 && depth < l.height) {
        return Err(refusal(
            "slab_layer_invalid",
            "Momento finito e altura útil entre zero e a espessura.",
        ));
    }
    if l.height - depth < MIN_BAR / 2.0 || largest(&l, depth) <= 0.0 {
        return Err(refusal(
            "slab_layer_invalid",
            "A camada precisa ficar dentro do concreto.",
        ));
    }
    Ok(l)
}

/// Utilisation and x/d of `strip` with `area` of steel at `depth` from the
/// compressed face under `moment` (N·m per metre or per rib, ≥ 0).
pub fn utilisation(
    strip: Strip,
    moment: f64,
    depth: f64,
    area: f64,
    concrete: &ConcreteMaterial,
    steel: &SteelMaterial,
) -> Result<(f64, Option<f64>), Refusal> {
    let l = checked(strip, moment, depth)?;
    if !(area.is_finite() && area > 0.0 && area <= largest(&l, depth)) {
        return Err(refusal(
            "slab_layer_invalid",
            "Área de aço positiva e que caiba na camada.",
        ));
    }
    let s = strip_section(&l, depth, area, concrete, steel)?;
    let c = s.capacity(Forces {
        n: 0.0,
        my: moment.max(0.0),
        mz: 0.0,
    })?;
    Ok((c.utilisation, c.neutral_axis_ratio))
}

/// Steel area per metre that resists `moment` (N·m/m, ≥ 0) with the layer at
/// `depth` from the compressed face, by bisection on the capacity of the
/// section of the project (same diagrams as beams and columns).
pub fn required_steel(
    moment: f64,
    thickness: f64,
    depth: f64,
    concrete: &ConcreteMaterial,
    steel: &SteelMaterial,
) -> Result<RequiredSteel, Refusal> {
    required(
        Strip::Solid {
            thickness_m: thickness,
        },
        moment,
        depth,
        concrete,
        steel,
    )
}

/// Steel of one rib (m²) for `moment` per rib (N·m, ≥ 0).
pub fn required(
    strip: Strip,
    moment: f64,
    depth: f64,
    concrete: &ConcreteMaterial,
    steel: &SteelMaterial,
) -> Result<RequiredSteel, Refusal> {
    let l = checked(strip, moment, depth)?;
    if moment <= 0.0 {
        return Ok(RequiredSteel {
            area_m2_per_m: 0.0,
            neutral_axis_ratio: None,
            concrete_limited: false,
        });
    }
    let demand = Forces {
        n: 0.0,
        my: moment,
        mz: 0.0,
    };
    let largest = largest(&l, depth);
    let at = |area: f64| -> Result<(f64, Option<f64>), Refusal> {
        let s = strip_section(&l, depth, area, concrete, steel)?;
        let c = s.capacity(demand)?;
        Ok((c.utilisation, c.neutral_axis_ratio))
    };
    let top = at(largest)?;
    if top.0 > 1.0 {
        return Ok(RequiredSteel {
            area_m2_per_m: largest,
            neutral_axis_ratio: top.1,
            concrete_limited: true,
        });
    }
    let smallest = l.bars as f64 * std::f64::consts::PI * MIN_BAR * MIN_BAR / 4.0;
    let low = at(smallest)?;
    if low.0 <= 1.0 {
        return Ok(RequiredSteel {
            area_m2_per_m: smallest,
            neutral_axis_ratio: low.1,
            concrete_limited: false,
        });
    }
    let (mut lo, mut hi, mut ratio) = (smallest, largest, top.1);
    for _ in 0..80 {
        let mid = 0.5 * (lo + hi);
        let r = at(mid)?;
        if r.0 > 1.0 {
            lo = mid;
        } else {
            hi = mid;
            ratio = r.1;
        }
        if hi - lo <= 1.0e-10 * hi {
            break;
        }
    }
    Ok(RequiredSteel {
        area_m2_per_m: hi,
        neutral_axis_ratio: ratio,
        concrete_limited: false,
    })
}

/// Area per metre of bars of one diameter at one spacing.
pub fn provided_area(diameter_m: f64, spacing_m: f64) -> f64 {
    std::f64::consts::PI * diameter_m * diameter_m / 4.0 / spacing_m
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::concrete::tests::{concrete, steel};

    #[test]
    fn rotation_is_the_tensor_transformation() {
        let m = [10.0, -4.0, 3.0];
        // Invariants: trace and determinant.
        for angle in [0.0, 0.3, 1.0, -2.2] {
            let r = rotate(m, angle);
            assert!((r[0] + r[1] - 6.0).abs() < 1e-12);
            assert!((r[0] * r[1] - r[2] * r[2] - (-40.0 - 9.0)).abs() < 1e-9);
        }
        let q = rotate(m, std::f64::consts::FRAC_PI_2);
        assert!((q[0] + 4.0).abs() < 1e-12 && (q[1] - 10.0).abs() < 1e-12);
        assert!((q[2] + 3.0).abs() < 1e-12);
    }

    #[test]
    fn wood_armer_matches_hand_cases_and_covers_every_direction() {
        // Geral: 10 + 3 e 4 + 3 na face +z; na face −z nada (−10+3, −4+3 < 0).
        let w = wood_armer([10.0, 4.0, 3.0]);
        assert_eq!(w.positive_z.case, WoodArmerCase::General);
        assert!((w.positive_z.x - 13.0).abs() < 1e-12 && (w.positive_z.y - 7.0).abs() < 1e-12);
        assert_eq!(w.negative_z.case, WoodArmerCase::None);
        // my + |mxy| < 0: y zerado e x = mx + mxy²/|my| = 10 + 9/5.
        let w = wood_armer([10.0, -5.0, 3.0]);
        assert_eq!(w.positive_z.case, WoodArmerCase::OneDirectionZero);
        assert!((w.positive_z.x - 11.8).abs() < 1e-12 && w.positive_z.y == 0.0);
        // Face −z: −10 + 3 < 0 → x = 0 e y = 5 + 9/10.
        assert!((w.negative_z.y - 5.9).abs() < 1e-12 && w.negative_z.x == 0.0);
        // Torção pura: |mxy| nas duas faces e direções.
        let w = wood_armer([0.0, 0.0, 2.0]);
        for f in [w.positive_z, w.negative_z] {
            assert!((f.x - 2.0).abs() < 1e-12 && (f.y - 2.0).abs() < 1e-12);
        }
        // Em qualquer direção, o resistido cobre o momento normal de cada
        // face (condição que define o método).
        for m in [
            [10.0, 4.0, 3.0],
            [10.0, -5.0, 3.0],
            [-3.0, 1.0, 6.0],
            [1.0, 2.0, -7.0],
        ] {
            let w = wood_armer(m);
            for k in 0..=72 {
                let phi = f64::from(k) * std::f64::consts::PI / 72.0;
                let mn = rotate(m, phi)[0];
                assert!(
                    resisted_normal_moment(&w.positive_z, phi) >= mn - 1e-9,
                    "{m:?} {phi}"
                );
                assert!(
                    resisted_normal_moment(&w.negative_z, phi) >= -mn - 1e-9,
                    "{m:?} {phi}"
                );
            }
        }
    }

    #[test]
    fn required_steel_matches_the_rectangular_block_and_the_concrete_limit() {
        // Referência independente: mesma seção, braço z = d − 0,4·x com o
        // diagrama parábola-retângulo (n = 2, εc2 = 2‰, εcu = 3,5‰), aço
        // escoado: resultante 0,8095·fcd'·x a 0,416·x da borda (valores da
        // integral fechada do diagrama, refeitos aqui).
        let (c, s) = (concrete(), steel());
        let f = c.strengths().diagram_pa;
        let fyd = s.design_pa();
        let (h, d, m) = (0.2, 0.16, 40.0e3);
        // Referência por bissecção na linha neutra x, com os domínios de
        // deformação escritos aqui: aço a εsu (10‰) enquanto o concreto não
        // chega a εcu, senão concreto a εcu. α e β pela soma do ponto médio
        // (20 000 fatias), independente da integração por polígonos da
        // seção: σ = f·[1 − (1 − ε/εc2)²] até εc2 e f acima.
        let (e2, eu, esu) = (0.002_f64, 0.0035_f64, 0.01_f64);
        let block = |top: f64| {
            let n = 20_000;
            let (mut alpha, mut first) = (0.0, 0.0);
            for k in 0..n {
                let t = (f64::from(k) + 0.5) / f64::from(n);
                let e = top * (1.0 - t);
                let sigma = if e >= e2 {
                    1.0
                } else {
                    1.0 - (1.0 - e / e2).powi(2)
                };
                alpha += sigma / f64::from(n);
                first += sigma * t / f64::from(n);
            }
            (alpha, first / alpha)
        };
        let moment_of = |x: f64| {
            let top = if x / d < eu / (eu + esu) {
                esu * x / (d - x)
            } else {
                eu
            };
            let (alpha, beta) = block(top);
            (alpha * f * x * (d - beta * x), alpha * f * x, top)
        };
        let (mut lo, mut hi) = (1.0e-6, 0.5 * d);
        for _ in 0..200 {
            let mid = 0.5 * (lo + hi);
            if moment_of(mid).0 < m {
                lo = mid
            } else {
                hi = mid
            }
        }
        let x = 0.5 * (lo + hi);
        let (_, compression, top) = moment_of(x);
        // Aço escoado: εs ≥ fyd/Es.
        assert!(top * (d - x) / x >= fyd / 200.0e9);
        let reference = compression / fyd;

        let r = required_steel(m, h, d, &c, &s).unwrap();
        assert!(!r.concrete_limited);
        assert!(
            (r.area_m2_per_m / reference - 1.0).abs() < 2e-3,
            "{} contra {reference}",
            r.area_m2_per_m
        );
        assert!((r.neutral_axis_ratio.unwrap() - x / d).abs() < 2e-3);
        // Momento acima do que o concreto resiste: mais aço não resolve.
        let big = required_steel(2.0e6, h, d, &c, &s).unwrap();
        assert!(big.concrete_limited);
        assert_eq!(
            required_steel(0.0, h, d, &c, &s).unwrap().area_m2_per_m,
            0.0
        );
        assert!(required_steel(1.0, h, 0.25, &c, &s).is_err());
    }

    /// Independent rectangular reference: bisection on the neutral axis
    /// with the strain domains written here and the parabola-rectangle
    /// block integrated by the midpoint rule. Returns (As, x).
    fn reference(width: f64, d: f64, m: f64) -> (f64, f64) {
        let (c, s) = (concrete(), steel());
        let f = c.strengths().diagram_pa;
        let (e2, eu, esu) = (0.002_f64, 0.0035_f64, 0.01_f64);
        let block = |top: f64| {
            let n = 20_000;
            let (mut alpha, mut first) = (0.0, 0.0);
            for k in 0..n {
                let t = (f64::from(k) + 0.5) / f64::from(n);
                let e = top * (1.0 - t);
                let sigma = if e >= e2 {
                    1.0
                } else {
                    1.0 - (1.0 - e / e2).powi(2)
                };
                alpha += sigma / f64::from(n);
                first += sigma * t / f64::from(n);
            }
            (alpha, first / alpha)
        };
        let moment_of = |x: f64| {
            let top = if x / d < eu / (eu + esu) {
                esu * x / (d - x)
            } else {
                eu
            };
            let (alpha, beta) = block(top);
            (
                alpha * f * width * x * (d - beta * x),
                alpha * f * width * x,
            )
        };
        let (mut lo, mut hi) = (1.0e-6, 0.5 * d);
        for _ in 0..200 {
            let mid = 0.5 * (lo + hi);
            if moment_of(mid).0 < m {
                lo = mid
            } else {
                hi = mid
            }
        }
        let x = 0.5 * (lo + hi);
        (moment_of(x).1 / s.design_pa(), x)
    }

    #[test]
    fn rib_is_a_t_section_with_the_topping_counted_once() {
        let (c, s) = (concrete(), steel());
        let rib = RibGeometry {
            spacing_m: 0.5,
            topping_m: 0.05,
            rib_width_m: 0.1,
            depth_m: 0.3,
        };
        let d = 0.27;
        // Momento que estica a nervura: a mesa comprimida tem a largura do
        // espaçamento; com a linha neutra dentro da capa, a referência é o
        // retângulo de largura 0,5 m.
        let m = 30.0e3;
        let (reference_area, x) = reference(0.5, d, m);
        assert!(x < rib.topping_m, "linha neutra {x} fora da capa");
        let r = required(
            Strip::Rib {
                rib,
                flange_compressed: true,
            },
            m,
            d,
            &c,
            &s,
        )
        .unwrap();
        assert!(
            (r.area_m2_per_m / reference_area - 1.0).abs() < 2e-3,
            "{r:?} {reference_area}"
        );
        // Momento que estica a capa: comprime só a alma (0,1 m).
        let m = 20.0e3;
        let (reference_area, x) = reference(0.1, d, m);
        assert!(x < rib.depth_m - rib.topping_m);
        let r = required(
            Strip::Rib {
                rib,
                flange_compressed: false,
            },
            m,
            d,
            &c,
            &s,
        )
        .unwrap();
        assert!(
            (r.area_m2_per_m / reference_area - 1.0).abs() < 2e-3,
            "{r:?} {reference_area}"
        );
        // A capa entra uma vez: a área de concreto é bf·hf + bw·(h − hf).
        let l = layout(Strip::Rib {
            rib,
            flange_compressed: true,
        });
        let o = &l.outline;
        let area = 0.5
            * (0..o.len())
                .map(|i| {
                    let (a, b) = (o[i], o[(i + 1) % o.len()]);
                    a[0] * b[1] - b[0] * a[1]
                })
                .sum::<f64>();
        assert!((area - (0.5 * 0.05 + 0.1 * 0.25)).abs() < 1e-12);
        // Utilização com a área necessária é 1.
        let (u, _) = utilisation(
            Strip::Rib {
                rib,
                flange_compressed: false,
            },
            m,
            d,
            r.area_m2_per_m,
            &c,
            &s,
        )
        .unwrap();
        assert!((u - 1.0).abs() < 1e-6, "{u}");
        let bad = RibGeometry {
            rib_width_m: 0.6,
            ..rib
        };
        assert!(
            required(
                Strip::Rib {
                    rib: bad,
                    flange_compressed: true
                },
                m,
                d,
                &c,
                &s
            )
            .is_err()
        );
    }

    #[test]
    fn integral_of_a_strip() {
        let s = [0.0, 0.5, 1.0, 2.0];
        let v = [1.0, 1.0, 3.0, 3.0];
        assert!((integrate(&s, &v) - (0.5 + 1.0 + 3.0)).abs() < 1e-12);
        assert!((provided_area(0.01, 0.1) - 7.853_981_633_974_483e-4).abs() < 1e-15);
    }
}
