//! PRU-030: a sequência gravada no projeto, executada incremento a
//! incremento no processo isolado.
use super::actions::translate_actions;
use super::{DesignOutcome, Run, Solve, common_refusals};
use crate::analysis::issue;
use crate::{AppError, LinearAnalysisOptions, invalid_input};
use prumo_domain::Project;
use prumo_domain::design_basis;
use prumo_solver as solver;
use prumo_solver::stages::{
    MemberActivation, Stage, StageError, StageLoad, StagedInput, run_stages,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StageOptions {
    #[serde(default)]
    pub base: LinearAnalysisOptions,
    pub plan_id: Uuid,
}

pub(super) fn run(
    project: &Project,
    options: &StageOptions,
    solve: &Solve<'_>,
    cancel: &AtomicBool,
) -> Result<Run, AppError> {
    let mut refusals = common_refusals(&options.base, false);
    if options.base.second_order.is_some() {
        refusals.push(issue(
            "stage_combined_analysis",
            "As etapas construtivas usam incrementos lineares; retire `base.second_order`.",
            &[],
        ));
    }
    let state = design_basis::state(project).map_err(invalid_input)?;
    let Some(plan) = state.stage_plans.iter().find(|p| p.id == options.plan_id) else {
        refusals.push(issue(
            "stage_plan_unknown",
            format!("Sequência {} inexistente.", options.plan_id),
            &[],
        ));
        return Ok(Run::refused(refusals));
    };
    if !refusals.is_empty() {
        return Ok(Run::refused(refusals));
    }
    let translated = translate_actions(project, &options.base, cancel)?;
    if !translated.translation.issues.is_empty() {
        return Ok(Run::refused(translated.translation.issues));
    }
    let mut model = translated.translation.input;
    let supports: BTreeMap<Uuid, String> = prumo_domain::mechanics::state(project)
        .map_err(invalid_input)?
        .supports
        .iter()
        .map(|s| (s.id, s.spec.node_id.to_string()))
        .collect();
    let nodes = |ids: &[Uuid]| {
        ids.iter()
            .filter_map(|id| supports.get(id).cloned())
            .collect::<Vec<_>>()
    };
    let mut stages = Vec::new();
    for (k, s) in plan.spec.stages.iter().enumerate() {
        let activated: BTreeSet<String> = s
            .activate_members
            .iter()
            .map(|m| m.member_id.to_string())
            .collect();
        let mut loads = Vec::new();
        for a in &s.actions {
            let mut case = a.action_id.to_string();
            if a.activated_only {
                // Peso próprio de cada etapa: só as barras que entram agora.
                let Some(source) = model.load_cases.iter().find(|c| c.id == case) else {
                    continue;
                };
                let mut own = Vec::new();
                for load in &source.loads {
                    match load {
                        solver::Load::Distributed { member, .. }
                        | solver::Load::Point { member, .. } => {
                            if activated.contains(member) {
                                own.push(load.clone());
                            }
                        }
                        _ => {
                            return Ok(Run::refused(vec![issue(
                                "stage_activated_only_unsupported",
                                format!(
                                    "Etapa '{}': a ação tem carga em nó ou casca e não pode ser limitada às barras ativadas.",
                                    s.name
                                ),
                                &[a.action_id],
                            )]));
                        }
                    }
                }
                if own.is_empty() {
                    return Ok(Run::refused(vec![issue(
                        "stage_activated_only_empty",
                        format!(
                            "Etapa '{}': a ação não tem carga nas barras ativadas nela.",
                            s.name
                        ),
                        &[a.action_id],
                    )]));
                }
                case = format!("{case}@{k}");
                model.load_cases.push(solver::LoadCase {
                    id: case.clone(),
                    loads: own,
                });
            }
            loads.push(StageLoad {
                case,
                factor: a.factor,
            });
        }
        stages.push(Stage {
            id: s.name.clone(),
            time_days: s.time_days,
            activate_members: s
                .activate_members
                .iter()
                .map(|m| MemberActivation {
                    member: m.member_id.to_string(),
                    age_days: m.age_days,
                    law: m.law_id.map(|l| l.to_string()),
                })
                .collect(),
            remove_members: s.remove_members.iter().map(Uuid::to_string).collect(),
            activate_supports: nodes(&s.activate_supports),
            remove_supports: nodes(&s.remove_supports),
            loads,
            steps_after: s.steps_after,
        });
    }
    let used: BTreeSet<Uuid> = plan
        .spec
        .stages
        .iter()
        .flat_map(|s| &s.activate_members)
        .filter_map(|m| m.law_id)
        .collect();
    let input = StagedInput {
        model,
        laws: state
            .laws
            .iter()
            .filter(|l| used.contains(&l.id))
            .map(|l| solver::stages::TimeDependentLaw {
                id: l.id.to_string(),
                ..l.spec.clone()
            })
            .collect(),
        stages,
        end_time_days: plan.spec.end_time_days,
        step_grading: plan.spec.step_grading,
    };
    match run_stages(&input, |i| solve(i)) {
        Err(StageError::Refused(r)) => Ok(Run::refused(vec![issue(r.code, r.message, &[plan.id])])),
        Err(StageError::Solver(e)) => Err(e),
        Ok(result) => {
            if let Some(f) = &result.failure {
                let mut run = Run::refused(
                    f.diagnostics
                        .iter()
                        .filter(|d| d.severity == solver::Severity::Error)
                        .map(|d| {
                            issue(
                                &d.code,
                                format!(
                                    "Etapa '{}' (t = {} dias): {}",
                                    f.stage, f.time_days, d.message
                                ),
                                &[plan.id],
                            )
                        })
                        .collect(),
                );
                run.status = crate::analysis::status_name(f.status);
                return Ok(run);
            }
            Ok(Run {
                status: "solved".into(),
                issues: Vec::new(),
                items: input.stages.len(),
                outcome: Some(DesignOutcome::Stages(Box::new(result))),
                sources: translated.translation.sources,
                retained: Some(super::Retained::new(input.model)),
            })
        }
    }
}
