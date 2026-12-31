//! Shear, torsion and detailing limits of reinforced concrete beams
//! (PRU-043 and PRU-044): truss with inclined struts and thin walled tube.
//! Every factor is declared; the forms are the equilibrium of the model.
use crate::declared::{Coefficient, text};
use crate::verification::{CheckState, Verification};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Stirrups {
    pub diameter_m: f64,
    /// Vertical legs crossing the shear crack; the outer two also resist
    /// torsion.
    pub legs: u32,
    pub spacing_m: f64,
}

impl Stirrups {
    pub fn leg_area(&self) -> f64 {
        PI * self.diameter_m * self.diameter_m / 4.0
    }
    pub fn error(&self) -> Option<String> {
        (!(0.003..=0.032).contains(&self.diameter_m)
            || !(2..=20).contains(&self.legs)
            || !(0.02..=2.0).contains(&self.spacing_m))
        .then(|| "estribos de 3 a 32 mm, com 2 a 20 ramos, a cada 2 cm a 2 m".into())
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ShearModel {
    /// V_strut = k·fcd·bw·d.
    pub strut_factor: Coefficient,
    /// Vc = k·fct·bw·d.
    pub concrete_factor: Coefficient,
    /// Design tensile strength for Vc (Pa).
    pub tensile_strength_pa: Coefficient,
    /// Inclination of the struts (degrees).
    pub strut_angle_deg: Coefficient,
    /// z = k·d.
    pub lever_arm_ratio: Coefficient,
    /// Largest design stress in the stirrups (Pa).
    pub maximum_stirrup_stress_pa: Coefficient,
    /// Asw/(bw·s).
    pub minimum_ratio: Coefficient,
    /// Largest spacing: ratio of d and absolute (m), for V up to
    /// `spacing_change`·V_strut and above it.
    pub spacing_low: [Coefficient; 2],
    pub spacing_high: [Coefficient; 2],
    pub spacing_change: Coefficient,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum TorsionKind {
    /// Needed for the equilibrium: always verified.
    Equilibrium {},
    /// Only from the compatibility of deformations. Neglecting it needs the
    /// justification and the shear limit of the method.
    CompatibilityNeglected {
        justification: String,
        maximum_shear_ratio: Coefficient,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TorsionModel {
    pub kind: TorsionKind,
    /// T_strut = k·fcd·Ae·he·sin 2θ.
    pub strut_factor: Coefficient,
    /// Limit of V/V_strut + T/T_strut.
    pub interaction_limit: Coefficient,
    /// The wall must be at least this times the distance from the axis of the
    /// corner bar to the face.
    pub minimum_wall_ratio: Coefficient,
    /// Declared only when the norm accepts a thinner wall with the tube
    /// through the axes of the corner bars: he ≤ k·(b − 2·c1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thin_wall_ratio: Option<Coefficient>,
}

/// A web opening. Outside every declared limit the beam model stops.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Opening {
    pub member_id: String,
    pub centre_m: f64,
    pub width_m: f64,
    pub height_m: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OpeningLimits {
    /// Height and width over the depth of the beam.
    pub height_ratio: Coefficient,
    pub width_ratio: Coefficient,
    /// Distance from the centre to the support over the depth.
    pub support_distance_ratio: Coefficient,
}

impl ShearModel {
    pub fn error(&self) -> Option<String> {
        let spacing = |c: &[Coefficient; 2]| {
            c[0].error("espaçamento relativo", 0.01, 2.0)
                .or_else(|| c[1].error("espaçamento máximo (m)", 0.01, 2.0))
        };
        self.strut_factor
            .error("fator da biela", 1.0e-3, 1.0)
            .or_else(|| {
                self.concrete_factor
                    .error("fator da parcela do concreto", 0.0, 5.0)
            })
            .or_else(|| {
                self.tensile_strength_pa
                    .error("resistência à tração de cálculo", 0.0, 2.0e7)
            })
            .or_else(|| {
                self.strut_angle_deg
                    .error("inclinação da biela (graus)", 15.0, 75.0)
            })
            .or_else(|| {
                self.lever_arm_ratio
                    .error("braço de alavanca relativo", 0.3, 1.0)
            })
            .or_else(|| {
                self.maximum_stirrup_stress_pa
                    .error("tensão máxima nos estribos", 1.0e7, 1.0e9)
            })
            .or_else(|| {
                self.minimum_ratio
                    .error("taxa mínima de estribos", 0.0, 0.05)
            })
            .or_else(|| spacing(&self.spacing_low))
            .or_else(|| spacing(&self.spacing_high))
            .or_else(|| {
                self.spacing_change
                    .error("mudança de espaçamento", 0.0, 1.0)
            })
    }
}

impl TorsionModel {
    pub fn error(&self) -> Option<String> {
        if let TorsionKind::CompatibilityNeglected {
            justification,
            maximum_shear_ratio,
        } = &self.kind
        {
            if !text(justification, 2_000) {
                return Some("desprezar a torção de compatibilidade exige justificativa".into());
            }
            if let Some(e) = maximum_shear_ratio.error("limite de cortante", 0.0, 1.0) {
                return Some(e);
            }
        }
        self.strut_factor
            .error("fator da biela na torção", 1.0e-3, 2.0)
            .or_else(|| {
                self.interaction_limit
                    .error("limite da interação", 0.1, 2.0)
            })
            .or_else(|| {
                self.minimum_wall_ratio
                    .error("parede mínima relativa", 0.0, 5.0)
            })
            .or_else(|| {
                self.thin_wall_ratio
                    .as_ref()?
                    .error("parede fina relativa", 0.01, 1.0)
            })
    }
}

/// Web of the beam at one section.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Web {
    pub width_m: f64,
    pub height_m: f64,
    pub effective_depth_m: f64,
    /// Face to the axis of the corner bar.
    pub corner_distance_m: f64,
    /// fcd without long term factor and stirrup design strength.
    pub concrete_pa: f64,
    pub steel_pa: f64,
}

/// Thin walled tube of the web.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tube {
    pub area_m2: f64,
    pub wall_m: f64,
    pub perimeter_m: f64,
    /// The declared model covers this wall.
    pub covered: bool,
}

/// he = A/u with the axis in the middle of the wall. A wall thinner than the
/// declared minimum takes the axes of the corner bars, a smaller tube, even
/// when the model does not cover it: no other check may gain from it.
pub fn tube(web: &Web, model: Option<&TorsionModel>) -> Tube {
    let (b, h) = (web.width_m, web.height_m);
    let wall = b * h / (2.0 * (b + h));
    let axes = |inset: f64| {
        let (x, y) = (b - inset, h - inset);
        (x * y, 2.0 * (x + y))
    };
    let thin = model.filter(|m| wall < m.minimum_wall_ratio.value * web.corner_distance_m);
    let inner = b.min(h) - 2.0 * web.corner_distance_m;
    let ((area_m2, perimeter_m), covered) = match thin {
        None => (axes(wall), true),
        // The bars cross the axis of the web: there is no tube through them.
        Some(_) if inner <= 0.0 => (axes(wall), false),
        Some(m) => (
            axes((2.0 * web.corner_distance_m).max(wall)),
            m.thin_wall_ratio
                .as_ref()
                .is_some_and(|k| wall <= k.value * inner),
        ),
    };
    Tube {
        area_m2,
        wall_m: wall,
        perimeter_m,
        covered,
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ShearTorsion {
    pub strut_shear_n: f64,
    pub strut_torsion_nm: f64,
    pub concrete_shear_n: f64,
    /// Stirrup area per length needed by the shear (all legs) and by the
    /// torsion (one wall), in m²/m.
    pub shear_steel_m2_per_m: f64,
    pub torsion_steel_m2_per_m: f64,
    /// Tension of the longitudinal chords for the torsion, whole perimeter.
    pub torsion_tension_n: f64,
    /// Horizontal shift of the bending moment.
    pub moment_shift_m: f64,
}

/// Resistances and needs for |V| and |T| of the same combination.
pub fn resolve(
    web: &Web,
    m: &ShearModel,
    t: Option<&TorsionModel>,
    shear: f64,
    torsion: f64,
) -> ShearTorsion {
    let theta = m.strut_angle_deg.value.to_radians();
    let cot = theta.tan().recip();
    let bd = web.width_m * web.effective_depth_m;
    let z = m.lever_arm_ratio.value * web.effective_depth_m;
    let fy = web.steel_pa.min(m.maximum_stirrup_stress_pa.value);
    let concrete = m.concrete_factor.value * m.tensile_strength_pa.value * bd;
    let Tube {
        area_m2: ae,
        wall_m: he,
        perimeter_m: ue,
        ..
    } = tube(web, t);
    let torsion = match t {
        Some(TorsionModel {
            kind: TorsionKind::Equilibrium {},
            ..
        }) => torsion.abs(),
        _ => 0.0,
    };
    ShearTorsion {
        strut_shear_n: m.strut_factor.value * web.concrete_pa * bd,
        strut_torsion_nm: t.map_or(0.0, |t| {
            t.strut_factor.value * web.concrete_pa * ae * he * (2.0 * theta).sin()
        }),
        concrete_shear_n: concrete,
        shear_steel_m2_per_m: ((shear.abs() - concrete) / (z * fy * cot)).max(0.0),
        torsion_steel_m2_per_m: torsion / (2.0 * ae * fy * cot),
        torsion_tension_n: torsion * ue * cot / (2.0 * ae),
        moment_shift_m: z * cot / 2.0,
    }
}

/// Shear and torsion of one section with its real stirrups.
#[allow(clippy::too_many_arguments)]
pub fn verify(
    web: &Web,
    m: &ShearModel,
    t: Option<&TorsionModel>,
    s: &Stirrups,
    shear: f64,
    torsion: f64,
    element: &str,
    combination: &str,
    x_m: f64,
) -> (ShearTorsion, Vec<Verification>) {
    let r = resolve(web, m, t, shear, torsion);
    let mut out = Vec::new();
    let mut push = |v: Verification| out.push(v.at(x_m));
    let strut = "compressão diagonal da treliça; não depende dos estribos";
    push(
        Verification::at_most(
            "biela comprimida, cortante",
            element,
            combination,
            shear.abs(),
            r.strut_shear_n,
            "N",
            strut,
        )
        .by(&m.strut_factor),
    );
    match t.map(|t| (&t.kind, t)) {
        Some((TorsionKind::Equilibrium {}, t)) => {
            let wall = tube(web, Some(t));
            if !wall.covered {
                let least = t.minimum_wall_ratio.value * web.corner_distance_m;
                push(Verification::blocked("torção", element, combination, CheckState::OutOfDomain, format!("parede equivalente de {:.1} mm menor que a mínima do modelo, de {:.1} mm, e fora da regra declarada para parede fina", wall.wall_m * 1e3, least * 1e3)).by(&t.minimum_wall_ratio));
            } else {
                push(
                    Verification::at_most(
                        "biela comprimida, cortante com torção",
                        element,
                        combination,
                        shear.abs() / r.strut_shear_n + torsion.abs() / r.strut_torsion_nm,
                        t.interaction_limit.value,
                        "1",
                        strut,
                    )
                    .by(&t.interaction_limit),
                );
            }
        }
        Some((
            TorsionKind::CompatibilityNeglected {
                justification,
                maximum_shear_ratio,
            },
            _,
        )) => {
            push(Verification::blocked(
                "torção",
                element,
                combination,
                CheckState::NotApplicable,
                format!(
                    "torção de compatibilidade de {torsion:.4e} N·m não verificada: {justification}"
                ),
            ));
            push(
                Verification::at_most(
                    "cortante com torção desprezada",
                    element,
                    combination,
                    shear.abs(),
                    maximum_shear_ratio.value * r.strut_shear_n,
                    "N",
                    strut,
                )
                .by(maximum_shear_ratio),
            );
        }
        None if torsion.abs() > 1.0e-6 * r.strut_shear_n * web.width_m => {
            push(Verification::blocked(
                "torção",
                element,
                combination,
                CheckState::IncompleteData,
                format!("há torção de {torsion:.4e} N·m e nenhum modelo de torção foi declarado"),
            ));
        }
        None => {}
    }
    let leg = s.leg_area() / s.spacing_m;
    let legs = f64::from(s.legs);
    push(
        Verification::at_most(
            "estribos",
            element,
            combination,
            r.shear_steel_m2_per_m / legs + r.torsion_steel_m2_per_m,
            leg,
            "m²/m por ramo externo",
            "treliça: cortante em todos os ramos mais torção no ramo externo",
        )
        .by(&m.strut_angle_deg),
    );
    push(
        Verification::at_least(
            "estribos mínimos",
            element,
            combination,
            leg * legs / web.width_m,
            m.minimum_ratio.value,
            "1",
            "área dos ramos sobre bw·s",
        )
        .by(&m.minimum_ratio),
    );
    let change = m.spacing_change.value * r.strut_shear_n;
    let limits = if shear.abs() <= change {
        &m.spacing_low
    } else {
        &m.spacing_high
    };
    let relative = limits[0].value * web.effective_depth_m;
    let governing = if relative <= limits[1].value {
        &limits[0]
    } else {
        &limits[1]
    };
    push(
        Verification::at_most(
            "espaçamento dos estribos",
            element,
            combination,
            s.spacing_m,
            relative.min(limits[1].value),
            "m",
            "menor entre a fração de d e o valor absoluto",
        )
        .by(governing),
    );
    (r, out)
}

/// `Err` when the opening leaves the limits of the simplified method.
pub fn opening_error(
    o: &Opening,
    l: &OpeningLimits,
    depth_m: f64,
    member_length_m: f64,
) -> Option<String> {
    let bad = |what: &str, v: f64, limit: f64| {
        Some(format!(
            "abertura em x = {:.3} m: {what} de {v:.3}, limite de {limit:.3}",
            o.centre_m
        ))
    };
    let (h, w) = (o.height_m / depth_m, o.width_m / depth_m);
    let d = o.centre_m.min(member_length_m - o.centre_m) / depth_m;
    if h > l.height_ratio.value {
        return bad("altura relativa", h, l.height_ratio.value);
    }
    if w > l.width_ratio.value {
        return bad("largura relativa", w, l.width_ratio.value);
    }
    if d < l.support_distance_ratio.value {
        return bad(
            "distância relativa ao apoio",
            d,
            l.support_distance_ratio.value,
        );
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::concrete::tests::c;

    pub fn shear() -> ShearModel {
        ShearModel {
            strut_factor: c(0.25),
            concrete_factor: c(0.6),
            tensile_strength_pa: c(1.4e6),
            strut_angle_deg: c(45.0),
            lever_arm_ratio: c(0.9),
            maximum_stirrup_stress_pa: c(400.0e6),
            minimum_ratio: c(0.001),
            spacing_low: [c(0.6), c(0.3)],
            spacing_high: [c(0.3), c(0.2)],
            spacing_change: c(0.67),
        }
    }
    fn torsion() -> TorsionModel {
        TorsionModel {
            kind: TorsionKind::Equilibrium {},
            strut_factor: c(0.5),
            interaction_limit: c(1.0),
            minimum_wall_ratio: c(2.0),
            thin_wall_ratio: None,
        }
    }
    const WEB: Web = Web {
        width_m: 0.3,
        height_m: 0.6,
        effective_depth_m: 0.55,
        corner_distance_m: 0.05,
        concrete_pa: 20.0e6,
        steel_pa: 435.0e6,
    };
    const S: Stirrups = Stirrups {
        diameter_m: 0.008,
        legs: 2,
        spacing_m: 0.1,
    };

    fn find<'a>(v: &'a [Verification], name: &str) -> &'a Verification {
        v.iter().find(|x| x.name == name).unwrap()
    }

    /// Tudo refeito à mão: θ = 45°, z = 0,495 m, fyw = 400 MPa.
    #[test]
    fn shear_and_torsion_match_the_hand_truss() {
        let (v, t) = (300.0e3, 30.0e3);
        let (r, checks) = verify(&WEB, &shear(), Some(&torsion()), &S, -v, t, "b", "C1", 1.0);
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-9 * b.abs(), "{a} {b}");
        close(r.strut_shear_n, 825.0e3);
        close(r.concrete_shear_n, 138.6e3);
        close(
            r.shear_steel_m2_per_m,
            (300.0e3 - 138.6e3) / (0.495 * 400.0e6),
        );
        // he = 0,1; Ae = 0,2·0,5; ue = 1,4.
        close(r.strut_torsion_nm, 0.5 * 20.0e6 * 0.1 * 0.1);
        close(r.torsion_steel_m2_per_m, 30.0e3 / (0.2 * 400.0e6));
        close(r.torsion_tension_n, 30.0e3 * 1.4 / 0.2);
        close(r.moment_shift_m, 0.2475);
        close(
            find(&checks, "biela comprimida, cortante com torção")
                .demand
                .unwrap(),
            300.0 / 825.0 + 0.3,
        );
        let leg = PI * 16.0e-6 / 0.1;
        close(
            find(&checks, "estribos").utilisation.unwrap(),
            (r.shear_steel_m2_per_m / 2.0 + r.torsion_steel_m2_per_m) / leg,
        );
        close(
            find(&checks, "estribos mínimos").demand.unwrap(),
            2.0 * leg / 0.3,
        );
        close(
            find(&checks, "espaçamento dos estribos").limit.unwrap(),
            0.3,
        );
    }

    /// Biela rompida: mais estribos não mudam o resultado.
    #[test]
    fn crushed_strut_is_not_solved_with_stirrups() {
        for (spacing_m, legs) in [(0.1, 2), (0.05, 8)] {
            let s = Stirrups {
                spacing_m,
                legs,
                ..S
            };
            let (_, v) = verify(&WEB, &shear(), None, &s, 825.1e3, 0.0, "b", "C1", 0.0);
            assert_eq!(
                find(&v, "biela comprimida, cortante").state,
                CheckState::DoesNotSatisfy
            );
        }
        let (_, v) = verify(&WEB, &shear(), None, &S, 825.0e3, 0.0, "b", "C1", 0.0);
        assert_eq!(
            find(&v, "biela comprimida, cortante").state,
            CheckState::Satisfies
        );
        // Mudança de regime do espaçamento em 0,67·V_strut.
        let limit = |v| {
            find(
                &verify(&WEB, &shear(), None, &S, v, 0.0, "b", "C", 0.0).1,
                "espaçamento dos estribos",
            )
            .limit
            .unwrap()
        };
        assert!(
            (limit(0.669 * 825.0e3) - 0.3).abs() < 1e-12
                && (limit(0.671 * 825.0e3) - 0.165).abs() < 1e-12
        );
    }

    #[test]
    fn torsion_is_never_dropped_in_silence() {
        let (_, v) = verify(&WEB, &shear(), None, &S, 1.0e5, 2.0e4, "b", "C1", 0.0);
        assert_eq!(find(&v, "torção").state, CheckState::IncompleteData);
        let neglected = TorsionModel {
            kind: TorsionKind::CompatibilityNeglected {
                justification: "ensaio".into(),
                maximum_shear_ratio: c(0.7),
            },
            ..torsion()
        };
        let (r, v) = verify(
            &WEB,
            &shear(),
            Some(&neglected),
            &S,
            0.71 * 825.0e3,
            2.0e4,
            "b",
            "C1",
            0.0,
        );
        assert_eq!(
            (find(&v, "torção").state, r.torsion_steel_m2_per_m),
            (CheckState::NotApplicable, 0.0)
        );
        assert_eq!(
            find(&v, "cortante com torção desprezada").state,
            CheckState::DoesNotSatisfy
        );
        let thin = Web {
            corner_distance_m: 0.0501,
            ..WEB
        };
        let (_, v) = verify(
            &thin,
            &shear(),
            Some(&torsion()),
            &S,
            1.0e5,
            2.0e4,
            "b",
            "C1",
            0.0,
        );
        assert_eq!(find(&v, "torção").state, CheckState::OutOfDomain);
    }

    /// 19 × 40 cm, c1 = 4 cm: he = 6,44 cm < 8 cm. Tubo de 11 × 32 cm.
    #[test]
    fn thin_wall_needs_its_declared_rule_and_never_gains_area() {
        let web = Web {
            width_m: 0.19,
            height_m: 0.40,
            corner_distance_m: 0.04,
            ..WEB
        };
        let he = 0.076 / 1.18;
        let model = |k: Option<f64>| TorsionModel {
            thin_wall_ratio: k.map(c),
            ..torsion()
        };
        let run = |k| {
            verify(
                &web,
                &shear(),
                Some(&model(k)),
                &S,
                1.0e4,
                5.0e3,
                "b",
                "C1",
                0.0,
            )
        };
        for (k, covered) in [
            (None, false),
            (Some(he / 0.11 * 0.999), false),
            (Some(he / 0.11 * 1.001), true),
        ] {
            let (r, v) = run(k);
            assert_eq!(v.iter().any(|x| x.name == "torção"), !covered);
            assert_eq!(
                v.iter()
                    .any(|x| x.name == "biela comprimida, cortante com torção"),
                covered
            );
            // Mesmo impedida, a armadura sai do tubo menor.
            let steel = 5.0e3 / (2.0 * 0.0352 * 400.0e6);
            assert!((r.torsion_steel_m2_per_m / steel - 1.0).abs() < 1e-9);
            assert!((r.torsion_tension_n / (5.0e3 * 0.86 / 0.0704) - 1.0).abs() < 1e-9);
        }
        // Barras além do eixo da alma: não há tubo entre elas.
        let crossed = Web {
            corner_distance_m: 0.10,
            ..web
        };
        assert!(!tube(&crossed, Some(&model(Some(1.0)))).covered);
    }

    #[test]
    fn openings_beyond_the_limits_leave_the_simple_model() {
        let l = OpeningLimits {
            height_ratio: c(0.25),
            width_ratio: c(0.5),
            support_distance_ratio: c(2.0),
        };
        let o = |centre_m, width_m, height_m| Opening {
            member_id: "b".into(),
            centre_m,
            width_m,
            height_m,
        };
        assert!(opening_error(&o(1.2, 0.3, 0.15), &l, 0.6, 6.0).is_none());
        assert!(opening_error(&o(1.2, 0.3, 0.151), &l, 0.6, 6.0).is_some());
        assert!(opening_error(&o(1.2, 0.301, 0.15), &l, 0.6, 6.0).is_some());
        assert!(opening_error(&o(4.81, 0.3, 0.15), &l, 0.6, 6.0).is_some());
    }
}
