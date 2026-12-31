//! PRU-036: estabilidade global por cortes horizontais em cada pavimento.
use super::context::{Context, Halt, Response, Step, stop};
use super::{Body, CheckDetail, MemberExtremes, extremes};
use prumo_domain::checks::StabilityInput;
use prumo_mechanics::combinations::{Combination, CombinationKind};
use prumo_mechanics::declared::Refusal;
use prumo_mechanics::stability::{
    IndicatorValue, StoreyCut, Structure, SwayClass, evaluate, moments,
};
use prumo_mechanics::verification::{CheckState, Verification};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IndicatorOutcome {
    pub name: String,
    pub value: Option<IndicatorValue>,
    /// Motivo de não valer aqui; nunca há valor extrapolado.
    pub refusal: Option<Refusal>,
}

/// A mesma combinação resolvida em segunda ordem direta.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectSecondOrder {
    /// (M₁ + Σ P·Δ₂)/M₁, com os deslocamentos de segunda ordem.
    pub amplification: f64,
    /// Maior razão entre o deslocamento relativo de segunda e de primeira
    /// ordem, e o pavimento em que ocorre.
    pub drift_ratio: f64,
    pub storey: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StabilityRow {
    pub combination: String,
    /// `x` ou `y` global.
    pub direction: String,
    pub storeys: Vec<StoreyCut>,
    pub first_order_moment_nm: f64,
    pub second_order_moment_nm: f64,
    pub indicators: Vec<IndicatorOutcome>,
    pub direct: Option<DirectSecondOrder>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AmplifiedCombination {
    pub combination: String,
    /// Multiplica as ações horizontais da combinação.
    pub horizontal_factor: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StabilityDetail {
    pub stiffness_hypothesis: String,
    pub transfer_columns: Vec<String>,
    pub rows: Vec<StabilityRow>,
    /// Só no domínio do método simplificado: cada combinação majorada inteira,
    /// com os esforços que ocorrem juntos nela.
    pub amplified: Vec<AmplifiedCombination>,
    pub amplified_members: Vec<MemberExtremes>,
}

/// O que a estabilidade autoriza às verificações locais.
pub(super) struct Verdict {
    /// Fator das ações horizontais por combinação; ausente quando a análise
    /// linear não pode ser usada.
    pub factors: Option<BTreeMap<String, f64>>,
    pub horizontal: BTreeSet<Uuid>,
}

const VERTICAL: f64 = 0.9;
const LEVEL_TOLERANCE_M: f64 = 1.0e-3;

struct Levels {
    /// Cotas da base e do topo de cada pavimento.
    z: Vec<f64>,
    /// Barras cortadas no meio de cada pavimento, com a posição na barra.
    cuts: Vec<Vec<(String, f64)>>,
}

fn levels(cx: &Context<'_>, c: &StabilityInput) -> Step<Levels> {
    let nodes: BTreeMap<&str, [f64; 3]> = cx
        .linear
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.position_m))
        .collect();
    let mut z = vec![c.base_elevation_m];
    for s in &c.storeys {
        let mut own = Vec::new();
        for id in &s.node_ids {
            match nodes.get(id.to_string().as_str()) {
                Some(p) => own.push(p[2]),
                None => {
                    return stop(
                        CheckState::IncompleteData,
                        format!("Pavimento '{}': nó {id} fora do modelo.", s.name),
                    );
                }
            }
        }
        let top = own[0];
        if own.iter().any(|v| (v - top).abs() > LEVEL_TOLERANCE_M) || top <= z[z.len() - 1] {
            return stop(
                CheckState::IncompleteData,
                format!(
                    "Pavimento '{}': os nós precisam estar na mesma cota, acima do pavimento de baixo.",
                    s.name
                ),
            );
        }
        z.push(top);
    }
    let mut cuts = Vec::new();
    for w in z.windows(2) {
        let middle = (w[0] + w[1]) / 2.0;
        let above = |id: &String| nodes.get(id.as_str()).is_some_and(|p| p[2] > middle);
        if cx
            .linear
            .shells
            .iter()
            .any(|s| s.nodes.iter().any(above) && !s.nodes.iter().all(above))
        {
            return stop(
                CheckState::OutOfDomain,
                "Há casca atravessando o pavimento; o corte soma só barras e deixaria parte da força de fora.",
            );
        }
        cuts.push(
            cx.bars
                .iter()
                .filter(|(_, b)| (b.start[2] > middle) != (b.end[2] > middle))
                .map(|(id, b)| {
                    (
                        id.clone(),
                        b.length * (middle - b.start[2]) / (b.end[2] - b.start[2]),
                    )
                })
                .collect::<Vec<_>>(),
        );
    }
    if cuts.iter().any(Vec::is_empty) {
        return stop(
            CheckState::IncompleteData,
            "Há pavimento sem nenhuma barra que o atravesse.",
        );
    }
    Ok(Levels { z, cuts })
}

/// Força vertical, força horizontal e deslocamentos de cada pavimento.
fn storey_cuts(
    cx: &Context<'_>,
    c: &StabilityInput,
    l: &Levels,
    r: &Response,
    axis: usize,
) -> Vec<StoreyCut> {
    let mean = |ids: &[Uuid]| {
        let u: Vec<f64> = ids
            .iter()
            .map(|id| r.nodes.get(&id.to_string()).map_or(0.0, |v| v[axis]))
            .collect();
        let mean = u.iter().sum::<f64>() / u.len() as f64;
        let peak = u
            .iter()
            .fold(0.0_f64, |a, v| if v.abs() > a.abs() { *v } else { a });
        (
            mean,
            (mean.abs() > 1.0e-3 * peak.abs() && mean != 0.0).then(|| (peak / mean).abs()),
        )
    };
    let mut bottom = 0.0;
    c.storeys
        .iter()
        .enumerate()
        .map(|(k, s)| {
            let (mut vertical, mut shear) = (0.0, 0.0);
            for (id, x) in &l.cuts[k] {
                let (Some(b), Some(f)) = (cx.bars.get(id), r.at(id, *x)) else {
                    continue;
                };
                // Ação da parte posterior sobre a anterior; aqui, a de cima
                // sobre a de baixo.
                let sign = if b.end[2] > b.start[2] { 1.0 } else { -1.0 };
                let global = |g: usize| sign * (0..3).map(|a| f[a] * b.axes[a][g]).sum::<f64>();
                vertical -= global(2);
                shear += global(axis);
            }
            let (top, torsion_ratio) = mean(&s.node_ids);
            let cut = StoreyCut {
                storey: s.name.clone(),
                height_m: l.z[k + 1] - l.z[k],
                vertical_n: vertical,
                shear_n: shear,
                top_m: top,
                bottom_m: bottom,
                torsion_ratio,
            };
            bottom = top;
            cut
        })
        .collect()
}

/// Pilares que nascem num nó sem apoio e sem outro pilar embaixo.
fn transfers(cx: &Context<'_>, base: f64) -> Vec<String> {
    let columns: Vec<_> = cx
        .bars
        .iter()
        .filter(|(_, b)| b.axes[0][2].abs() > VERTICAL)
        .collect();
    let foot = |b: &super::context::Bar| usize::from(b.start[2] > b.end[2]);
    columns
        .iter()
        .filter(|(_, b)| {
            let node = &b.nodes[foot(b)];
            let z = b.start[2].min(b.end[2]);
            z > base + LEVEL_TOLERANCE_M
                && !cx.linear.supports.iter().any(|s| s.node == *node)
                && !columns.iter().any(|(_, o)| o.nodes[1 - foot(o)] == *node)
        })
        .map(|(id, _)| (*id).clone())
        .collect()
}

pub(super) fn amplify(combinations: &[Combination], v: &Verdict) -> Vec<Combination> {
    let mut out = combinations.to_vec();
    for c in &mut out {
        let k = v
            .factors
            .as_ref()
            .and_then(|f| f.get(&c.id))
            .copied()
            .unwrap_or(1.0);
        for t in &mut c.terms {
            if Uuid::parse_str(&t.action).is_ok_and(|id| v.horizontal.contains(&id)) {
                t.factor *= k;
            }
        }
    }
    out
}

#[allow(clippy::too_many_lines)]
pub(super) fn run(cx: &Context<'_>, c: &StabilityInput) -> Step<(Body, Rc<Verdict>)> {
    let ultimate = [
        CombinationKind::UltimateNormal,
        CombinationKind::UltimateTransient,
    ];
    cx.requires(
        c.rule_id,
        &ultimate,
        "de estado limite último normal ou transitório",
    )?;
    let levels = levels(cx, c)?;
    let transfer = transfers(cx, c.base_elevation_m);
    let materials: Vec<_> = levels
        .cuts
        .iter()
        .flatten()
        .filter_map(|(id, _)| cx.bars.get(id).map(|b| b.material))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let structure = Structure {
        materials: &materials,
        transfer: !transfer.is_empty(),
    };
    let first = cx.responses(c.rule_id, false)?;
    // A segunda ordem que não converge não apaga a primeira: fica no estado.
    let (direct, failure) = if cx.second_order.is_some() {
        match cx.responses(c.rule_id, true) {
            Ok(r) => (Some(r), None),
            Err(Halt::Stop(_, m)) => (None, Some(m)),
            Err(e) => return Err(e),
        }
    } else {
        (None, None)
    };
    let mut v = Vec::new();
    let mut rows = Vec::new();
    let mut factors: Option<BTreeMap<String, f64>> = Some(BTreeMap::new());
    if let Some(m) = &failure {
        v.push(Verification::blocked(
            "segunda ordem direta",
            "estrutura",
            "",
            CheckState::NotConverged,
            m.clone(),
        ));
        factors = None;
    }
    for (k, (combination, response)) in first
        .usage
        .combinations
        .iter()
        .zip(&first.responses)
        .enumerate()
    {
        cx.alive()?;
        let mut factor = 1.0_f64;
        for (axis, direction) in ["x", "y"].into_iter().enumerate() {
            let cuts = storey_cuts(cx, c, &levels, response, axis);
            let (m1, dm) = moments(&cuts);
            let lateral = m1.abs()
                > 1.0e-6
                    * cuts.iter().map(|c| c.vertical_n.abs()).fold(0.0, f64::max)
                    * cuts.iter().map(|c| c.height_m).sum::<f64>();
            let refined = direct.as_ref().filter(|_| lateral).map(|d| {
                let second = storey_cuts(cx, c, &levels, &d.responses[k], axis);
                let (_, dm2) = moments(&second);
                let (drift_ratio, storey) = cuts
                    .iter()
                    .zip(&second)
                    .filter(|(a, _)| a.drift() != 0.0)
                    .map(|(a, b)| (b.drift() / a.drift(), a.storey.clone()))
                    .max_by(|a, b| a.0.total_cmp(&b.0))
                    .unwrap_or_default();
                DirectSecondOrder {
                    amplification: 1.0 + dm2 / m1,
                    drift_ratio,
                    storey,
                }
            });
            let mut outcomes = Vec::new();
            for i in &c.indicators {
                let name = format!("{} em {direction}", i.name);
                match evaluate(i, &cuts, &structure) {
                    Ok(value) => {
                        let mut check = Verification::at_most(
                            &name,
                            &value.storey,
                            &combination.id,
                            value.value,
                            i.maximum.value,
                            "1",
                            "indicador simplificado",
                        )
                        .by(&i.maximum);
                        if value.class == SwayClass::Amplify {
                            check = check.noted(format!(
                                "deslocável: ações horizontais multiplicadas por {:.4}",
                                value.horizontal_factor
                            ));
                        }
                        v.push(check);
                        factor = factor.max(value.horizontal_factor);
                        outcomes.push(IndicatorOutcome {
                            name: i.name.clone(),
                            value: Some(value),
                            refusal: None,
                        });
                    }
                    Err(e) => {
                        let no_force = e.code == "stability_without_lateral_force";
                        let note = if direct.is_some() && !no_force {
                            format!("{} Vale a segunda ordem direta desta análise.", e.message)
                        } else {
                            e.message.clone()
                        };
                        let state = if no_force || direct.is_some() {
                            CheckState::NotApplicable
                        } else {
                            CheckState::OutOfDomain
                        };
                        v.push(
                            Verification::blocked(&name, "estrutura", &combination.id, state, note)
                                .by(&i.maximum),
                        );
                        if !no_force {
                            factors = None;
                        }
                        outcomes.push(IndicatorOutcome {
                            name: i.name.clone(),
                            value: None,
                            refusal: Some(e),
                        });
                    }
                }
            }
            if let Some(limit) = &c.torsion_ratio {
                for cut in cuts.iter().filter(|_| lateral) {
                    if let Some(t) = cut.torsion_ratio {
                        v.push(
                            Verification::at_most(
                                &format!("torção do pavimento em {direction}"),
                                &cut.storey,
                                &combination.id,
                                t,
                                limit.value,
                                "1",
                                "maior deslocamento sobre o médio",
                            )
                            .by(limit),
                        );
                    }
                }
            }
            rows.push(StabilityRow {
                combination: combination.id.clone(),
                direction: direction.into(),
                storeys: cuts,
                first_order_moment_nm: m1,
                second_order_moment_nm: dm,
                indicators: outcomes,
                direct: refined,
            });
        }
        if let Some(f) = &mut factors {
            f.insert(combination.id.clone(), factor);
        }
    }
    let mut rules = vec![first.usage.clone()];
    if let Some(d) = &c.drift {
        let service = [
            CombinationKind::ServiceFrequent,
            CombinationKind::ServiceRare,
            CombinationKind::ServiceQuasiPermanent,
        ];
        cx.requires(
            d.rule_id,
            &service,
            "de serviço, exigida pelo deslocamento relativo",
        )?;
        let r = cx.responses(d.rule_id, cx.second_order.is_some())?;
        for (combination, response) in r.usage.combinations.iter().zip(&r.responses) {
            for (axis, direction) in ["x", "y"].into_iter().enumerate() {
                for cut in storey_cuts(cx, c, &levels, response, axis) {
                    v.push(
                        Verification::at_most(
                            &format!("deslocamento relativo em {direction}"),
                            &cut.storey,
                            &combination.id,
                            cut.drift() / cut.height_m,
                            d.maximum_ratio.value,
                            "1",
                            "diferença entre pavimentos sobre a altura",
                        )
                        .by(&d.maximum_ratio),
                    );
                }
            }
        }
        rules.push(r.usage.clone());
    }
    let verdict = Rc::new(Verdict {
        factors,
        horizontal: c.horizontal_action_ids.iter().copied().collect(),
    });
    let (mut amplified, mut amplified_members) = (Vec::new(), Vec::new());
    if let Some(f) = &verdict.factors
        && f.values().any(|k| *k > 1.0)
    {
        if verdict.horizontal.is_empty() {
            return stop(
                CheckState::IncompleteData,
                "A estrutura é deslocável e nenhuma ação horizontal foi indicada para a majoração.",
            );
        }
        amplified = f
            .iter()
            .map(|(c, k)| AmplifiedCombination {
                combination: c.clone(),
                horizontal_factor: *k,
            })
            .collect();
        let responses = cx.superpose(&amplify(&first.usage.combinations, &verdict))?;
        amplified_members = extremes(&first.usage.combinations, &responses);
    }
    Ok((
        Body {
            verifications: v,
            hypotheses: vec![
                format!("Rigidez: {}", c.stiffness_hypothesis),
                "P e V de cada pavimento vêm do corte das barras a meia altura; u é a média dos nós do piso.".into(),
                "O indicador simplificado usa os deslocamentos de primeira ordem; fora do domínio ele não dá valor.".into(),
            ],
            rules,
            detail: CheckDetail::Stability(Box::new(StabilityDetail { stiffness_hypothesis: c.stiffness_hypothesis.clone(), transfer_columns: transfer, rows, amplified, amplified_members })),
        },
        verdict,
    ))
}
