//! PRU-032: combinações das regras gravadas e envelopes com a combinação
//! governante e os seis esforços concomitantes.
//!
//! Análise linear: um caso por ação e superposição. Com `base.second_order`,
//! cada combinação é um caso próprio do motor, resolvido do início; nenhuma
//! resposta não linear é somada.
use super::actions::{ActionSummary, translate_actions};
use super::{DesignOutcome, Run, Solve, common_refusals, refusal_issue};
use crate::analysis::issue;
use crate::{AppError, LinearAnalysisOptions, invalid_input};
use prumo_domain::Project;
use prumo_domain::design_basis::{self, CombinationRule};
use prumo_mechanics::combinations::{Combination, Plan, number, signature};
use prumo_solver as solver;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

/// Combinações resolvidas uma a uma em segunda ordem, por análise.
pub const MAX_NONLINEAR_COMBINATIONS: usize = 60;
/// Produtos (combinações × seções × ações) da enumeração completa.
pub const MAX_COMBINATION_WORK: f64 = 2.0e9;
/// Buscas (seções × componentes) da enumeração otimizada.
pub const MAX_SEARCHES: usize = 2_000_000;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Enumeration {
    /// Todas as combinações possíveis, listadas.
    #[default]
    Full,
    /// Só as governantes, achadas por busca exata em resposta linear.
    Optimised,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CombinationOptions {
    #[serde(default)]
    pub base: LinearAnalysisOptions,
    /// Regras a aplicar; vazio aplica todas.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rule_ids: Vec<Uuid>,
    #[serde(default)]
    pub enumeration: Enumeration,
}

/// Extremo de uma componente, com o que ocorre junto com ele.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Governing {
    pub value: f64,
    pub combination: String,
    /// Posição na barra (m); zero em apoios e nós.
    pub x_m: f64,
    /// As seis componentes na mesma seção e na mesma combinação.
    pub concurrent: [f64; 6],
}

/// Máximo e mínimo de N, Vy, Vz, T, My, Mz ao longo da barra.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MemberEnvelope {
    pub member: String,
    pub maximum: [Governing; 6],
    pub minimum: [Governing; 6],
}

/// Reação (N, N·m) ou deslocamento (m, rad) de um nó.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NodeEnvelope {
    pub node: String,
    pub maximum: [Governing; 6],
    pub minimum: [Governing; 6],
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuleOutcome {
    pub rule_id: Uuid,
    /// A regra com cada coeficiente, norma, edição, item e condição.
    pub rule: CombinationRule,
    pub enumeration: Enumeration,
    /// Tamanho da enumeração completa antes de retirar repetições.
    pub possible: f64,
    pub combinations: Vec<Combination>,
    /// Texto de cada combinação, na mesma ordem.
    pub expressions: Vec<String>,
    /// SHA-256 da lista: a mesma entrada reproduz a mesma lista.
    pub list_sha256: String,
    pub members: Vec<MemberEnvelope>,
    pub reactions: Vec<NodeEnvelope>,
    pub displacements: Vec<NodeEnvelope>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CombinationOutcome {
    pub actions: Vec<ActionSummary>,
    /// Resposta de cada ação sem fator; ausente em segunda ordem.
    pub action_result: Option<solver::AnalysisResult>,
    /// Hash das respostas de segunda ordem, uma por regra.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nonlinear_results_sha256: Vec<String>,
    pub superposition: bool,
    pub load_balance: Option<crate::ledger::LoadBalanceReport>,
    pub rules: Vec<RuleOutcome>,
}

/// Seis componentes de uma seção, apoio ou nó em cada caso.
struct Place {
    owner: String,
    x: f64,
    values: Vec<[f64; 6]>,
}

struct Places {
    members: Vec<Place>,
    reactions: Vec<Place>,
    displacements: Vec<Place>,
}

fn places(cases: &[solver::CaseResult]) -> Places {
    let join = |a: [f64; 3], b: [f64; 3]| [a[0], a[1], a[2], b[0], b[1], b[2]];
    let first = &cases[0];
    Places {
        members: first
            .members
            .iter()
            .enumerate()
            .flat_map(|(i, m)| {
                (0..m.stations.len()).map(move |k| Place {
                    owner: m.member.clone(),
                    x: m.stations[k].x_m,
                    values: cases
                        .iter()
                        .map(|c| {
                            let s = &c.members[i].stations[k];
                            [s.n_n, s.vy_n, s.vz_n, s.t_nm, s.my_nm, s.mz_nm]
                        })
                        .collect(),
                })
            })
            .collect(),
        reactions: first
            .reactions
            .iter()
            .enumerate()
            .map(|(i, r)| Place {
                owner: r.node.clone(),
                x: 0.0,
                values: cases
                    .iter()
                    .map(|c| join(c.reactions[i].force_n, c.reactions[i].moment_nm))
                    .collect(),
            })
            .collect(),
        displacements: first
            .displacements
            .iter()
            .enumerate()
            .map(|(i, d)| Place {
                owner: d.node.clone(),
                x: 0.0,
                values: cases
                    .iter()
                    .map(|c| {
                        let d = &c.displacements[i];
                        join(
                            d.translation_m.unwrap_or_default(),
                            d.rotation_rad.unwrap_or_default(),
                        )
                    })
                    .collect(),
            })
            .collect(),
    }
}

/// Dono (barra ou nó) com os máximos e os mínimos das seis componentes.
type OwnerExtremes = (String, [[Governing; 6]; 2]);
type Extremes = [[Option<Governing>; 6]; 2];

fn offer(e: &mut Extremes, component: usize, side: usize, candidate: Governing) {
    let best = &mut e[side][component];
    let better = best.as_ref().is_none_or(|b| {
        if side == 0 {
            candidate.value > b.value
        } else {
            candidate.value < b.value
        }
    });
    if better {
        *best = Some(candidate);
    }
}

fn finish(e: Extremes) -> Option<[[Governing; 6]; 2]> {
    let [a, b] = e;
    let side = |s: [Option<Governing>; 6]| -> Option<[Governing; 6]> {
        s.into_iter().collect::<Option<Vec<_>>>()?.try_into().ok()
    };
    Some([side(a)?, side(b)?])
}

/// Envelope das combinações dadas: `factors[c]` são os pares (caso, fator).
fn envelope(
    places: &[Place],
    ids: &[String],
    factors: &[Vec<(usize, f64)>],
    cancel: &AtomicBool,
) -> Result<Vec<OwnerExtremes>, AppError> {
    let mut out: Vec<(String, Extremes)> = Vec::new();
    for p in places {
        if cancel.load(Ordering::Acquire) {
            return Err(solver::process::WorkerError::Cancelled.into());
        }
        if out.last().is_none_or(|(o, _)| *o != p.owner) {
            out.push((p.owner.clone(), Extremes::default()));
        }
        let Some((_, extremes)) = out.last_mut() else {
            continue;
        };
        for (id, terms) in ids.iter().zip(factors) {
            let mut v = [0.0; 6];
            for (case, k) in terms {
                for (x, y) in v.iter_mut().zip(&p.values[*case]) {
                    *x += k * y;
                }
            }
            for k in 0..6 {
                for side in 0..2 {
                    let current = extremes[side][k].as_ref().map(|g| g.value);
                    if current.is_none_or(|c| if side == 0 { v[k] > c } else { v[k] < c }) {
                        offer(
                            extremes,
                            k,
                            side,
                            Governing {
                                value: v[k],
                                combination: id.clone(),
                                x_m: p.x,
                                concurrent: v,
                            },
                        );
                    }
                }
            }
        }
    }
    Ok(out
        .into_iter()
        .filter_map(|(o, e)| Some((o, finish(e)?)))
        .collect())
}

fn member_envelopes(v: Vec<OwnerExtremes>) -> Vec<MemberEnvelope> {
    v.into_iter()
        .map(|(member, [maximum, minimum])| MemberEnvelope {
            member,
            maximum,
            minimum,
        })
        .collect()
}
fn node_envelopes(v: Vec<OwnerExtremes>) -> Vec<NodeEnvelope> {
    v.into_iter()
        .map(|(node, [maximum, minimum])| NodeEnvelope {
            node,
            maximum,
            minimum,
        })
        .collect()
}

/// Combinações que governam alguma componente de algum lugar.
fn governing_set(
    plan: &Plan<'_>,
    places: &Places,
    actions: &[String],
    cancel: &AtomicBool,
) -> Result<Vec<Combination>, AppError> {
    let mut found = BTreeMap::new();
    for p in places
        .members
        .iter()
        .chain(&places.reactions)
        .chain(&places.displacements)
    {
        if cancel.load(Ordering::Acquire) {
            return Err(solver::process::WorkerError::Cancelled.into());
        }
        for k in 0..6 {
            let response: BTreeMap<String, f64> = actions
                .iter()
                .cloned()
                .zip(p.values.iter().map(|v| v[k]))
                .collect();
            if response.values().all(|v| *v == 0.0) {
                continue;
            }
            for maximum in [true, false] {
                let c = plan.governing(&response, maximum);
                found.entry(signature(&c)).or_insert(c);
            }
        }
    }
    if found.is_empty() {
        let c = plan.governing(&BTreeMap::new(), true);
        found.insert(signature(&c), c);
    }
    Ok(found.into_values().collect())
}

pub(super) fn run(
    project: &Project,
    options: &CombinationOptions,
    solve: &Solve<'_>,
    cancel: &AtomicBool,
) -> Result<Run, AppError> {
    let mut refusals = common_refusals(&options.base, false);
    let state = design_basis::state(project).map_err(invalid_input)?;
    let nonlinear = options.base.second_order.is_some();
    if nonlinear && options.enumeration == Enumeration::Optimised {
        refusals.push(issue("nonlinear_requires_full_enumeration", "A busca otimizada depende da superposição; em segunda ordem use a enumeração completa.", &[]));
    }
    let rules: Vec<_> = state
        .rules
        .iter()
        .filter(|r| options.rule_ids.is_empty() || options.rule_ids.contains(&r.id))
        .collect();
    if let Some(id) = options
        .rule_ids
        .iter()
        .find(|id| !state.rules.iter().any(|r| r.id == **id))
    {
        refusals.push(issue(
            "combination_rule_unknown",
            format!("Regra {id} inexistente."),
            &[*id],
        ));
    } else if rules.is_empty() {
        refusals.push(issue("combination_rule_missing", "Nenhuma regra de combinação foi cadastrada. O Prumo não fornece coeficientes: informe-os com norma, edição, item e condição.", &[]));
    }
    let (combined, groups) = state.combined();
    let mut plans = Vec::new();
    for r in &rules {
        match Plan::new(&r.spec, &combined, &groups) {
            Ok(p) => plans.push(p),
            Err(e) => refusals.push(refusal_issue(&e, &[r.id])),
        }
    }
    if !refusals.is_empty() {
        return Ok(Run::refused(refusals));
    }
    let translated = translate_actions(project, &options.base, cancel)?;
    let input = translated.translation.input;
    if !translated.translation.issues.is_empty() {
        return Ok(Run::refused(translated.translation.issues));
    }
    let ids: Vec<String> = state.actions.iter().map(|a| a.id.to_string()).collect();
    let names: BTreeMap<String, String> = state
        .actions
        .iter()
        .map(|a| (a.id.to_string(), a.spec.name.clone()))
        .collect();
    // Casos na ordem das ações, qualquer que seja a da tradução.
    let mut by_action = input.clone();
    by_action.load_cases = ids
        .iter()
        .filter_map(|id| input.load_cases.iter().find(|c| c.id == *id).cloned())
        .collect();
    if by_action.load_cases.len() != ids.len() {
        return Ok(Run::refused(vec![issue(
            "action_without_effect",
            "Há ação sem caso de carga no motor.",
            &[],
        )]));
    }
    let mut outcome = CombinationOutcome {
        actions: translated.actions,
        action_result: None,
        nonlinear_results_sha256: Vec::new(),
        superposition: !nonlinear,
        load_balance: None,
        rules: Vec::new(),
    };
    let mut linear_places = None;
    let mut retained = super::Retained::new(by_action.clone());
    if !nonlinear {
        let result = solve(&by_action)?;
        if !result.solved() {
            return Ok(Run::unsolved(&result, "Resposta às ações"));
        }
        outcome.load_balance = translated
            .translation
            .loads
            .as_ref()
            .map(|plan| crate::ledger::build(&by_action, plan, Some(&result)));
        linear_places = Some(places(&result.cases));
        retained.actions = result.cases.iter().map(super::Response::of).collect();
        outcome.action_result = Some(result);
    }
    for (r, plan) in rules.iter().zip(&plans) {
        let mut combinations = match (options.enumeration, &linear_places) {
            (Enumeration::Optimised, Some(p)) => {
                let searches = 6 * (p.members.len() + p.reactions.len() + p.displacements.len());
                if searches > MAX_SEARCHES {
                    return Ok(Run::refused(vec![issue(
                        "combination_work_limit",
                        format!("{searches} buscas, acima de {MAX_SEARCHES}; reduza o modelo."),
                        &[r.id],
                    )]));
                }
                governing_set(plan, p, &ids, cancel)?
            }
            _ => match plan.enumerate() {
                Ok(c) => c,
                Err(e) => return Ok(Run::refused(vec![refusal_issue(&e, &[r.id])])),
            },
        };
        number(&mut combinations);
        let labels: Vec<String> = combinations.iter().map(|c| c.id.clone()).collect();
        let own;
        let (place, factors): (&Places, Vec<Vec<(usize, f64)>>) = if let Some(p) = &linear_places {
            let sections = p.members.len() + p.reactions.len() + p.displacements.len();
            if combinations.len() as f64 * sections as f64 * ids.len() as f64 > MAX_COMBINATION_WORK
            {
                return Ok(Run::refused(vec![issue(
                    "combination_work_limit",
                    format!(
                        "{} combinações em {sections} seções; use a enumeração otimizada, que dá os mesmos extremos.",
                        combinations.len()
                    ),
                    &[r.id],
                )]));
            }
            let factors = combinations
                .iter()
                .map(|c| {
                    c.terms
                        .iter()
                        .filter_map(|t| Some((ids.iter().position(|i| *i == t.action)?, t.factor)))
                        .collect()
                })
                .collect();
            (p, factors)
        } else {
            if combinations.len() > MAX_NONLINEAR_COMBINATIONS {
                return Ok(Run::refused(vec![issue(
                    "nonlinear_combination_limit",
                    format!(
                        "Regra '{}': {} combinações em segunda ordem, acima de {MAX_NONLINEAR_COMBINATIONS} por análise. Declare grupos de simultaneidade ou divida as ações.",
                        r.spec.name,
                        combinations.len()
                    ),
                    &[r.id],
                )]));
            }
            let mut data = by_action.clone();
            data.load_cases = combinations
                .iter()
                .map(|c| solver::LoadCase {
                    id: c.id.clone(),
                    loads: solver::stages::combined_loads(c.terms.iter().filter_map(|t| {
                        Some((
                            by_action.load_cases.iter().find(|x| x.id == t.action)?,
                            t.factor,
                        ))
                    })),
                })
                .collect();
            let result = solve(&data)?;
            if !result.solved() {
                return Ok(Run::unsolved(
                    &result,
                    &format!("Regra '{}' em segunda ordem", r.spec.name),
                ));
            }
            outcome
                .nonlinear_results_sha256
                .push(prumo_domain::canonical::hash_bytes(&serde_json::to_vec(
                    &result,
                )?));
            retained
                .second_order
                .push((r.id, result.cases.iter().map(super::Response::of).collect()));
            own = places(&result.cases);
            (
                &own,
                (0..combinations.len()).map(|k| vec![(k, 1.0)]).collect(),
            )
        };
        outcome.rules.push(RuleOutcome {
            rule_id: r.id,
            rule: r.spec.clone(),
            enumeration: options.enumeration,
            possible: plan.count(),
            expressions: combinations.iter().map(|c| c.expression(&names)).collect(),
            list_sha256: prumo_domain::canonical::hash_bytes(&serde_json::to_vec(&combinations)?),
            members: member_envelopes(envelope(&place.members, &labels, &factors, cancel)?),
            reactions: node_envelopes(envelope(&place.reactions, &labels, &factors, cancel)?),
            displacements: node_envelopes(envelope(
                &place.displacements,
                &labels,
                &factors,
                cancel,
            )?),
            combinations,
        });
    }
    Ok(Run {
        status: "solved".into(),
        issues: Vec::new(),
        items: outcome.rules.iter().map(|r| r.combinations.len()).sum(),
        outcome: Some(DesignOutcome::Combinations(Box::new(outcome))),
        sources: translated.translation.sources,
        retained: Some(retained),
    })
}
