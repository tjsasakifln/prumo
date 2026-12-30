//! Global stability from storey cuts (PRU-036).
//!
//! With P the vertical force through a storey, V the horizontal force and u
//! the displacement of its top: M₁ = Σ V·h is the first order overturning
//! moment and ΔM = Σ P·(uᵢ − uᵢ₋₁) the moment of the vertical forces on the
//! displaced structure. Equilibrium gives both; every limit is declared.
use crate::declared::{Coefficient, Refusal, refusal, text};
use serde::{Deserialize, Serialize};

/// Quantities of one storey, one direction and one combination.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StoreyCut {
    pub storey: String,
    pub height_m: f64,
    /// Compression positive (N).
    pub vertical_n: f64,
    pub shear_n: f64,
    /// Mean displacement of the top and of the bottom of the storey (m).
    pub top_m: f64,
    pub bottom_m: f64,
    /// Largest displacement over the mean one.
    pub torsion_ratio: Option<f64>,
}

impl StoreyCut {
    pub fn drift(&self) -> f64 {
        self.top_m - self.bottom_m
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum IndicatorKind {
    /// 1/(1 − ΔM/M₁), for the whole structure.
    GlobalMoment {},
    /// 1/(1 − ΔM/(k·M₁)), storey by storey, with k declared.
    StoreyRatio { frame_factor: Coefficient },
    /// H·√(ΣP/EI), EI of the cantilever with the same top displacement.
    StiffnessParameter {},
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StructuralMaterial {
    Concrete,
    Steel,
    Timber,
    Generic,
}

/// A simplified indicator with the domain in which it may be used.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Indicator {
    pub name: String,
    pub kind: IndicatorKind,
    pub materials: Vec<StructuralMaterial>,
    pub minimum_storeys: Coefficient,
    /// Whether the method accepts columns that start on beams.
    pub allows_transfer: bool,
    /// Up to here second order effects may be neglected.
    pub sway_limit: Coefficient,
    /// Up to here the simplified amplification may be used.
    pub maximum: Coefficient,
    /// Horizontal actions are multiplied by `factor · indicator`.
    pub amplification_factor: Coefficient,
}

impl Indicator {
    pub fn error(&self) -> Option<String> {
        if !text(&self.name, 200) || self.materials.is_empty() {
            return Some("informe nome e materiais do indicador".into());
        }
        if let IndicatorKind::StoreyRatio { frame_factor } = &self.kind
            && let Some(e) = frame_factor.error("fator do pórtico", 0.1, 10.0)
        {
            return Some(e);
        }
        self.minimum_storeys
            .error("número mínimo de pavimentos", 1.0, 1000.0)
            .or_else(|| {
                self.sway_limit
                    .error("limite de deslocabilidade", 0.0, 10.0)
            })
            .or_else(|| {
                self.maximum
                    .error("limite do método simplificado", 0.0, 10.0)
            })
            .or_else(|| {
                self.amplification_factor
                    .error("fator de majoração", 0.0, 10.0)
            })
            .or_else(|| {
                (self.maximum.value < self.sway_limit.value)
                    .then(|| "limite do método menor que o de deslocabilidade".into())
            })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SwayClass {
    /// Second order may be neglected.
    LowSway,
    /// The simplified amplification is inside its domain.
    Amplify,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IndicatorValue {
    pub value: f64,
    pub class: SwayClass,
    /// Storey with the largest contribution.
    pub storey: String,
    /// Multiplies the horizontal actions; 1 in low sway.
    pub horizontal_factor: f64,
}

/// First order overturning moment and moment of the vertical forces.
pub fn moments(cuts: &[StoreyCut]) -> (f64, f64) {
    cuts.iter().fold((0.0, 0.0), |(a, b), c| {
        (a + c.shear_n * c.height_m, b + c.vertical_n * c.drift())
    })
}

/// Context of the domain check.
pub struct Structure<'a> {
    pub materials: &'a [StructuralMaterial],
    pub transfer: bool,
}

fn ratio(delta: f64, first: f64) -> Option<f64> {
    let k = 1.0 - delta / first;
    (k > 0.0).then(|| 1.0 / k)
}

/// The indicator, or the reason why it does not apply. Never extrapolates:
/// above `maximum` there is no value to approve with.
pub fn evaluate(
    i: &Indicator,
    cuts: &[StoreyCut],
    s: &Structure<'_>,
) -> Result<IndicatorValue, Refusal> {
    let out = |m: String| {
        Err(refusal(
            "stability_out_of_domain",
            format!("Indicador '{}': {m}.", i.name),
        ))
    };
    if let Some(m) = s.materials.iter().find(|m| !i.materials.contains(m)) {
        return out(format!(
            "a estrutura tem material {m:?}, fora dos materiais declarados para o método"
        ));
    }
    if (cuts.len() as f64) < i.minimum_storeys.value {
        return out(format!(
            "{} pavimento(s), abaixo do mínimo de {}",
            cuts.len(),
            i.minimum_storeys.value
        ));
    }
    if s.transfer && !i.allows_transfer {
        return out("há pilar que nasce em viga e o método não aceita transição".into());
    }
    let (first, delta) = moments(cuts);
    let weight = cuts.iter().map(|c| c.vertical_n).fold(0.0, f64::max);
    let height: f64 = cuts.iter().map(|c| c.height_m).sum();
    if weight <= 0.0 {
        return out("sem força vertical de compressão".into());
    }
    if first.abs() <= 1.0e-6 * weight * height {
        return Err(refusal(
            "stability_without_lateral_force",
            format!(
                "Indicador '{}': a combinação não tem força horizontal nesta direção; o indicador não é definido.",
                i.name
            ),
        ));
    }
    let largest = |f: &dyn Fn(&StoreyCut) -> f64| {
        cuts.iter()
            .map(|c| (f(c), c.storey.clone()))
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .unwrap_or_default()
    };
    let sense = first.signum();
    let (value, storey) = match &i.kind {
        IndicatorKind::GlobalMoment {} => {
            let (_, storey) = largest(&|c| sense * c.vertical_n * c.drift());
            match ratio(delta, first) {
                Some(v) => (v, storey),
                None => {
                    return out(
                        "o momento das forças verticais alcança o de primeira ordem: instável"
                            .into(),
                    );
                }
            }
        }
        IndicatorKind::StoreyRatio { frame_factor } => {
            let mut worst: Option<(f64, String)> = None;
            for c in cuts {
                let m = c.shear_n * c.height_m;
                if m.abs() <= 1.0e-6 * weight * c.height_m {
                    continue;
                }
                let Some(v) = ratio(c.vertical_n * c.drift() / frame_factor.value, m) else {
                    return out(format!(
                        "pavimento '{}' instável pelo método simplificado",
                        c.storey
                    ));
                };
                if worst.as_ref().is_none_or(|w| v > w.0) {
                    worst = Some((v, c.storey.clone()));
                }
            }
            match worst {
                Some(w) => w,
                None => return out("nenhum pavimento com força horizontal".into()),
            }
        }
        IndicatorKind::StiffnessParameter {} => {
            let ei = cantilever_stiffness(cuts);
            let base = cuts.first().map_or(0.0, |c| c.vertical_n);
            match ei {
                Some(ei) => (
                    height * (base / ei).sqrt(),
                    largest(&|c| sense * c.drift() / c.height_m).1,
                ),
                None => return out("o topo não se desloca no sentido das forças".into()),
            }
        }
    };
    if value > i.maximum.value {
        return out(format!(
            "valor {value:.4} acima do limite de {} do método simplificado; use a segunda ordem direta",
            i.maximum.value
        ));
    }
    let class = if value <= i.sway_limit.value {
        SwayClass::LowSway
    } else {
        SwayClass::Amplify
    };
    if class == SwayClass::Amplify && matches!(i.kind, IndicatorKind::StiffnessParameter {}) {
        return out(format!(
            "valor {value:.4} acima de {}; este parâmetro só dispensa a segunda ordem, não a substitui",
            i.sway_limit.value
        ));
    }
    Ok(IndicatorValue {
        value,
        class,
        storey,
        horizontal_factor: if class == SwayClass::Amplify {
            (i.amplification_factor.value * value).max(1.0)
        } else {
            1.0
        },
    })
}

/// EI of the uniform cantilever with the same top displacement under the
/// same storey forces.
pub fn cantilever_stiffness(cuts: &[StoreyCut]) -> Option<f64> {
    let h: f64 = cuts.iter().map(|c| c.height_m).sum();
    let mut z = 0.0;
    let mut sum = 0.0;
    for (k, c) in cuts.iter().enumerate() {
        z += c.height_m;
        let force = c.shear_n - cuts.get(k + 1).map_or(0.0, |n| n.shear_n);
        sum += force * z * z * (3.0 * h - z) / 6.0;
    }
    let ei = sum / cuts.last()?.top_m;
    (ei.is_finite() && ei > 0.0).then_some(ei)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::concrete::tests::c;

    fn indicator(kind: IndicatorKind) -> Indicator {
        Indicator {
            name: "ensaio".into(),
            kind,
            materials: vec![StructuralMaterial::Concrete],
            minimum_storeys: c(2.0),
            allows_transfer: false,
            sway_limit: c(1.1),
            maximum: c(1.3),
            amplification_factor: c(0.95),
        }
    }
    fn cut(name: &str, p: f64, v: f64, bottom: f64, top: f64) -> StoreyCut {
        StoreyCut {
            storey: name.into(),
            height_m: 3.0,
            vertical_n: p,
            shear_n: v,
            top_m: top,
            bottom_m: bottom,
            torsion_ratio: None,
        }
    }
    const S: Structure<'_> = Structure {
        materials: &[StructuralMaterial::Concrete],
        transfer: false,
    };

    /// M₁ = 3·(200 + 100) = 900; ΔM = 2000·u₁ + 1000·(u₂ − u₁).
    #[test]
    fn global_moment_matches_hand_values_at_the_limits() {
        let at = |scale: f64| {
            [
                cut("1", 2.0e6, 2.0e5, 0.0, 0.01 * scale),
                cut("2", 1.0e6, 1.0e5, 0.01 * scale, 0.018 * scale),
            ]
        };
        let i = indicator(IndicatorKind::GlobalMoment {});
        let v = evaluate(&i, &at(1.0), &S).unwrap();
        assert!((v.value - 1.0 / (1.0 - 28.0 / 900.0)).abs() < 1e-12);
        assert_eq!(
            (v.class, v.horizontal_factor, v.storey.as_str()),
            (SwayClass::LowSway, 1.0, "1")
        );
        let v = evaluate(&i, &at(6.0), &S).unwrap();
        let g = 1.0 / (1.0 - 168.0 / 900.0);
        assert!((v.horizontal_factor - 0.95 * g).abs() < 1e-12 && v.class == SwayClass::Amplify);
        // 1 − 1/1,3 = 0,230769: escala 7,4176 no limite.
        let limit = (1.0 - 1.0 / 1.3) * 900.0 / 28.0;
        assert!(evaluate(&i, &at(limit * 0.999_999), &S).is_ok());
        assert_eq!(
            evaluate(&i, &at(limit * 1.000_001), &S).unwrap_err().code,
            "stability_out_of_domain"
        );
        assert_eq!(
            evaluate(&i, &at(40.0), &S).unwrap_err().code,
            "stability_out_of_domain"
        );
        // Sentido contrário: mesmas razões.
        let mirrored: Vec<_> = at(6.0)
            .into_iter()
            .map(|c| StoreyCut {
                shear_n: -c.shear_n,
                top_m: -c.top_m,
                bottom_m: -c.bottom_m,
                ..c
            })
            .collect();
        assert_eq!(evaluate(&i, &mirrored, &S).unwrap(), v);
    }

    #[test]
    fn domain_blocks_material_storeys_transfer_and_missing_lateral_force() {
        let cuts = [
            cut("1", 2.0e6, 2.0e5, 0.0, 0.01),
            cut("2", 1.0e6, 1.0e5, 0.01, 0.018),
        ];
        let i = indicator(IndicatorKind::GlobalMoment {});
        let code = |cuts: &[StoreyCut], s: &Structure<'_>| evaluate(&i, cuts, s).unwrap_err().code;
        assert_eq!(
            code(
                &cuts,
                &Structure {
                    materials: &[StructuralMaterial::Steel],
                    transfer: false
                }
            ),
            "stability_out_of_domain"
        );
        assert_eq!(
            code(
                &cuts,
                &Structure {
                    transfer: true,
                    ..S
                }
            ),
            "stability_out_of_domain"
        );
        assert_eq!(code(&cuts[..1], &S), "stability_out_of_domain");
        let still = [
            cut("1", 2.0e6, 0.0, 0.0, 0.001),
            cut("2", 1.0e6, 0.0, 0.0, 0.001),
        ];
        assert_eq!(code(&still, &S), "stability_without_lateral_force");
    }

    #[test]
    fn storey_ratio_and_stiffness_parameter_match_hand_values() {
        let cuts = [
            cut("1", 2.0e6, 2.0e5, 0.0, 0.01),
            cut("2", 1.0e6, 1.0e5, 0.01, 0.04),
        ];
        let v = evaluate(
            &indicator(IndicatorKind::StoreyRatio {
                frame_factor: c(0.85),
            }),
            &cuts,
            &S,
        )
        .unwrap();
        assert!((v.value - 1.0 / (1.0 - 1.0e6 * 0.03 / (0.85 * 3.0e5))).abs() < 1e-12);
        assert_eq!(v.storey, "2");
        // Força F no topo de um balanço: u = F·H³/(3·EI).
        let ei = 4.0e8;
        let u = |z: f64| 1.0e5 * z * z * (18.0 - z) / (6.0 * ei);
        let cuts = [
            cut("1", 3.0e6, 1.0e5, 0.0, u(3.0)),
            cut("2", 1.0e6, 1.0e5, u(3.0), u(6.0)),
        ];
        assert!((cantilever_stiffness(&cuts).unwrap() - ei).abs() < 1e-6 * ei);
        let v = evaluate(&indicator(IndicatorKind::StiffnessParameter {}), &cuts, &S).unwrap();
        assert!((v.value - 6.0 * (3.0e6_f64 / ei).sqrt()).abs() < 1e-9);
        let mut low = indicator(IndicatorKind::StiffnessParameter {});
        low.sway_limit = c(0.5);
        assert_eq!(
            evaluate(&low, &cuts, &S).unwrap_err().code,
            "stability_out_of_domain"
        );
    }
}
