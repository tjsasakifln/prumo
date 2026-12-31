//! PRU-039: incêndio e perda de suporte. Ação térmica, análise e resistência
//! a quente ficam separadas; a resistência não é calculada aqui.
use super::context::{Context, Halt, Step, refused, stop};
use super::{Body, CheckDetail, MemberExtremes, extremes};
use prumo_domain::checks::{FireClassification, FireInput, SupportLossInput};
use prumo_domain::design_basis::LoadPattern;
use prumo_mechanics::combinations::CombinationKind;
use prumo_mechanics::declared::NormReference;
use prumo_mechanics::stability::StructuralMaterial;
use prumo_mechanics::thermal::ThermalProfile;
use prumo_mechanics::verification::{CheckState, Verification};
use prumo_solver as solver;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HotValue {
    pub material: StructuralMaterial,
    pub name: String,
    pub reference: NormReference,
    /// Na temperatura média e na máxima; ausente fora da tabela declarada.
    pub at_mean: Option<f64>,
    pub at_maximum: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FireDetail {
    pub classification: Option<FireClassification>,
    pub required_time_min: f64,
    /// Ação térmica.
    pub profile: ThermalProfile,
    /// Análise: só a temperatura, a combinação excepcional e a normal.
    pub thermal_only: Vec<MemberExtremes>,
    pub exceptional: Vec<MemberExtremes>,
    pub normal: Vec<MemberExtremes>,
    /// Interface para as verificações de cada material.
    pub hot_properties: Vec<HotValue>,
}

/// Perfil no tempo requerido. Sem o tempo declarado não há cálculo.
pub(crate) fn profile(c: &FireInput) -> Result<ThermalProfile, prumo_mechanics::declared::Refusal> {
    let Some(time) = &c.required_time_min else {
        let missing = if c.classification.is_none() {
            "o enquadramento (ocupação, altura e área) e o tempo requerido"
        } else {
            "o tempo requerido para o enquadramento declarado"
        };
        return Err(prumo_mechanics::declared::refusal(
            "fire_time_invalid",
            format!("Falta {missing}. O Prumo não deduz o tempo de resistência."),
        ));
    };
    c.slab.profile(time.value)
}

const EXCEPTIONAL: [CombinationKind; 1] = [CombinationKind::UltimateExceptional];

pub(super) fn run(cx: &Context<'_>, id: uuid::Uuid, c: &FireInput) -> Step<Body> {
    let profile = profile(c).map_err(|e| refused(&e))?;
    cx.requires(
        c.rule_id,
        &EXCEPTIONAL,
        "de estado limite último excepcional",
    )?;
    let action = cx.state.actions.iter().find(|a| {
        a.spec
            .loads
            .iter()
            .any(|l| matches!(l, LoadPattern::Fire { check_id } if *check_id == id))
    });
    let Some(action) = action else {
        return stop(
            CheckState::IncompleteData,
            "Cadastre uma ação excepcional com a carga `fire` desta verificação, para que a temperatura entre nas combinações.",
        );
    };
    let combined = cx.responses(c.rule_id, false)?;
    let mut rules = vec![combined.usage.clone()];
    let normal = match c.normal_rule_id {
        None => Vec::new(),
        Some(rule) => {
            cx.requires(
                rule,
                &[CombinationKind::UltimateNormal],
                "de estado limite último normal",
            )?;
            let r = cx.responses(rule, false)?;
            rules.push(r.usage.clone());
            extremes(&r.usage.combinations, &r.responses)
        }
    };
    let only = cx.action_responses()?;
    let only = only
        .get(&action.id)
        .map(std::slice::from_ref)
        .unwrap_or_default();
    let maximum = profile
        .points
        .iter()
        .map(|p| p[1])
        .fold(f64::NEG_INFINITY, f64::max);
    let mean = profile.uniform_k + c.slab.initial_c;
    let hot_properties = c
        .hot_properties
        .iter()
        .map(|h| HotValue {
            material: h.material,
            name: h.name.clone(),
            reference: h.reference.clone(),
            at_mean: h.retained.at(mean),
            at_maximum: h.retained.at(maximum),
        })
        .collect();
    let mut v = Vec::new();
    for m in &c.member_ids {
        let bar = cx.bar(*m)?;
        v.push(Verification::blocked("resistência a quente", &m.to_string(), "", CheckState::NotCalculated, format!("Material {:?}: a resistência a quente é das verificações específicas do material. Aqui só há ação térmica e análise.", bar.material)));
    }
    Ok(Body {
        verifications: v,
        hypotheses: vec![
            "Condução unidimensional pela altura declarada, com propriedades sem extrapolação.".into(),
            format!("O modelo de barras recebe a variação média e o gradiente linear; a parcela não linear de até {:.1} K é autoequilibrada e não gera esforço nele.", profile.nonlinear_residual_k),
            "Rigidez a frio: a análise não reduz o módulo com a temperatura, o que tende a superestimar os esforços de restrição.".into(),
        ],
        rules,
        detail: CheckDetail::Fire(Box::new(FireDetail {
            classification: c.classification.clone(),
            required_time_min: profile.time_min,
            thermal_only: extremes(&[], only),
            exceptional: extremes(&combined.usage.combinations, &combined.responses),
            normal,
            profile,
            hot_properties,
        })),
    })
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SupportLossDetail {
    pub method: NormReference,
    pub removed_members: Vec<String>,
    pub removed_supports: usize,
    /// Cargas que estavam nos elementos perdidos e saíram com eles.
    pub removed_loads: usize,
    pub members: Vec<MemberExtremes>,
}

pub(super) fn support_loss(cx: &Context<'_>, c: &SupportLossInput) -> Step<Body> {
    cx.requires(
        c.rule_id,
        &EXCEPTIONAL,
        "de estado limite último excepcional",
    )?;
    let usage = cx.combinations(c.rule_id)?;
    let supports = prumo_domain::mechanics::state(cx.project)
        .map_err(crate::invalid_input)?
        .supports;
    let lost: BTreeSet<String> = c
        .removed_member_ids
        .iter()
        .map(ToString::to_string)
        .collect();
    let nodes: BTreeSet<String> = supports
        .iter()
        .filter(|s| c.removed_support_ids.contains(&s.id))
        .map(|s| s.spec.node_id.to_string())
        .collect();
    let mut model = cx.linear.clone();
    let before = (model.members.len(), model.supports.len());
    model.members.retain(|m| !lost.contains(&m.id));
    model.supports.retain(|s| !nodes.contains(&s.node));
    if before.0 - model.members.len() != lost.len()
        || before.1 - model.supports.len() != nodes.len()
    {
        return stop(
            CheckState::IncompleteData,
            "Há barra ou apoio perdido que não está na entrada do motor.",
        );
    }
    // Um nó que só existia pela barra perdida sai com ela.
    let used: BTreeSet<&String> = model
        .members
        .iter()
        .flat_map(|m| [&m.start_node, &m.end_node])
        .chain(model.shells.iter().flat_map(|s| &s.nodes))
        .chain(model.supports.iter().map(|s| &s.node))
        .collect();
    let links = serde_json::to_string(&model.coupling).map_err(crate::AppError::from)?;
    let orphans: BTreeSet<String> = model
        .nodes
        .iter()
        .filter(|n| !used.contains(&n.id) && !links.contains(&n.id))
        .map(|n| n.id.clone())
        .collect();
    model.nodes.retain(|n| !orphans.contains(&n.id));
    let mut removed_loads = 0;
    for case in &mut model.load_cases {
        let count = case.loads.len();
        case.loads.retain(|l| match l {
            solver::Load::Distributed { member, .. }
            | solver::Load::Point { member, .. }
            | solver::Load::Thermal { member, .. }
            | solver::Load::ImposedStrain { member, .. } => !lost.contains(member),
            solver::Load::SupportDisplacement { node, .. } => !nodes.contains(node),
            solver::Load::Nodal { node, .. } => !orphans.contains(node),
            solver::Load::ShellTraction { .. } => true,
        });
        removed_loads += count - case.loads.len();
    }
    let element = "estrutura sem o suporte perdido";
    let mut v = Vec::new();
    let mut input = cx.combined_input(&model, &usage.combinations);
    input.settings.nonlinear.clone_from(&cx.second_order);
    let members = match cx.run(&input, "Estrutura sem o suporte") {
        Ok(responses) => {
            for (combination, r) in usage.combinations.iter().zip(&responses) {
                let (d, node) = r
                    .nodes
                    .iter()
                    .map(|(id, u)| (u[..3].iter().map(|v| v * v).sum::<f64>().sqrt(), id))
                    .max_by(|a, b| a.0.total_cmp(&b.0))
                    .unwrap_or((0.0, &combination.id));
                v.push(
                    Verification::at_most(
                        "deslocamento após a perda",
                        element,
                        &combination.id,
                        d,
                        c.maximum_displacement_m.value,
                        "m",
                        "análise elástica da estrutura remanescente",
                    )
                    .by(&c.maximum_displacement_m)
                    .noted(format!("nó {node}")),
                );
            }
            extremes(&usage.combinations, &responses)
        }
        Err(Halt::Stop(CheckState::DoesNotSatisfy, m)) => {
            v.push(Verification::blocked(
                "equilíbrio após a perda",
                element,
                "",
                CheckState::DoesNotSatisfy,
                format!("A estrutura remanescente não tem solução. {m}"),
            ));
            Vec::new()
        }
        Err(e) => return Err(e),
    };
    v.push(Verification::blocked(
        "resistência após a perda",
        element,
        "",
        CheckState::NotCalculated,
        "Os esforços remanescentes precisam das verificações de resistência de cada material.",
    ));
    Ok(Body {
        verifications: v,
        hypotheses: vec![
            format!("Perda definida por {} {}, {}: {}", c.method.norm, c.method.edition, c.method.item, c.method.condition),
            format!("{removed_loads} carga(s) dos elementos perdidos saíram do modelo; destroços e impacto não estão incluídos."),
            "Análise estática: a amplificação dinâmica da perda súbita só entra se estiver nos coeficientes da regra.".into(),
        ],
        rules: vec![usage],
        detail: CheckDetail::SupportLoss(Box::new(SupportLossDetail { method: c.method.clone(), removed_members: lost.into_iter().collect(), removed_supports: nodes.len(), removed_loads, members })),
    })
}
