//! PRU-036 a PRU-045: verificações declaradas nas bases de cálculo, todas no
//! mesmo formato de resultado. Uma verificação impedida não produz valor: diz
//! o estado e o motivo.
mod beam_detail;
mod column_detail;
mod concrete;
mod context;
mod cracking;
mod fire;
mod punching;
mod service;
mod slab;
mod stability;
mod strut_tie;
mod surface_detail;
mod wall;

use super::actions::{ActionSummary, translate_actions};
use super::{DesignOutcome, Run, Solve, combine::Governing, common_refusals};
use crate::analysis::{issue, translate_with_cancel};
use crate::{AppError, LinearAnalysisOptions};
pub use beam_detail::{
    BarMark, BeamDetailingDetail, DetailSection, DetailSpanReport, LapReport, PlacedBar,
};
pub use column_detail::{ColumnDetailingDetail, ColumnSegmentReport, ColumnStage, TieMark};
pub use concrete::{
    BarAlternative, ColumnReport, ColumnState, ConcreteBasis, ConcreteDetail, SectionResult,
    ShearResult,
};
pub(crate) use context::Response;
pub use context::RuleUse;
use context::{Context, Halt, Step};
pub use cracking::{CrackingDetail, ServicePoint};
pub(crate) use fire::profile as fire_profile;
pub use fire::{FireDetail, HotValue, SupportLossDetail};
use prumo_domain::Project;
use prumo_domain::checks::CheckKind;
use prumo_mechanics::combinations::Combination;
use prumo_mechanics::verification::{CheckState, Verification, governing, overall};
use prumo_solver as solver;
pub use punching::{PerimeterResult, PunchingDemand, PunchingDetail};
use serde::{Deserialize, Serialize};
pub use service::{
    DeflectionDetail, DeflectionMoment, FatigueReport, StressState, VibrationDetail,
};
pub use slab::{EdgeBand, SlabDetail, StripFace, StripResult};
pub use stability::{
    AmplifiedCombination, DirectSecondOrder, IndicatorOutcome, StabilityDetail, StabilityRow,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
pub use strut_tie::{StmCombination, StrutTieDetail};
pub use surface_detail::{
    FlexureReport, InterruptedBar, LayerDrawing, OpeningImpact, PunchingSetReport, SurfaceBar,
    SurfaceDetailingDetail, SurfaceLabel, SurfaceMark,
};
use uuid::Uuid;
pub use wall::{WallCutResult, WallDetail, WallResultant};

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CheckOptions {
    /// `second_order` resolve cada combinação em segunda ordem; `modal` só é
    /// usado pelas verificações de vibração.
    #[serde(default)]
    pub base: LinearAnalysisOptions,
    /// Verificações a executar; vazio executa todas.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub check_ids: Vec<Uuid>,
}

/// Extremos de N, Vy, Vz, T, My e Mz de uma barra, cada um com os seis
/// esforços da mesma seção e da mesma combinação.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MemberExtremes {
    pub member: String,
    pub maximum: Vec<Governing>,
    pub minimum: Vec<Governing>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum CheckDetail {
    Stability(Box<StabilityDetail>),
    Deflection(Box<DeflectionDetail>),
    Vibration(Box<VibrationDetail>),
    Fatigue(Box<FatigueReport>),
    Fire(Box<FireDetail>),
    SupportLoss(Box<SupportLossDetail>),
    Concrete(Box<ConcreteDetail>),
    Slab(Box<SlabDetail>),
    Punching(Box<PunchingDetail>),
    Cracking(Box<CrackingDetail>),
    Wall(Box<WallDetail>),
    StrutTie(Box<StrutTieDetail>),
    BeamDetailing(Box<BeamDetailingDetail>),
    ColumnDetailing(Box<ColumnDetailingDetail>),
    SurfaceDetailing(Box<SurfaceDetailingDetail>),
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CheckResult {
    pub check_id: Uuid,
    pub name: String,
    /// Pior estado entre as verificações obrigatórias.
    pub state: CheckState,
    /// A governante de cada nome e elemento.
    pub verifications: Vec<Verification>,
    /// Quantas comparações foram feitas antes de reter as governantes.
    pub compared: usize,
    pub hypotheses: Vec<String>,
    pub rules: Vec<RuleUse>,
    /// Ausente quando a verificação foi impedida.
    pub detail: Option<CheckDetail>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CheckOutcome {
    pub actions: Vec<ActionSummary>,
    pub second_order: bool,
    pub checks: Vec<CheckResult>,
    /// O que nenhuma destas verificações cobre.
    pub conclusion: String,
}

pub(super) struct Body {
    pub verifications: Vec<Verification>,
    pub hypotheses: Vec<String>,
    pub rules: Vec<RuleUse>,
    pub detail: CheckDetail,
}

pub(super) fn extremes(
    combinations: &[Combination],
    responses: &[Response],
) -> Vec<MemberExtremes> {
    let mut out: BTreeMap<&String, [Vec<Governing>; 2]> = BTreeMap::new();
    for (k, r) in responses.iter().enumerate() {
        let id = combinations.get(k).map_or("", |c| c.id.as_str());
        for (member, stations) in &r.members {
            let own = out.entry(member).or_default();
            for (x, f) in stations {
                let at = |i: usize| Governing {
                    value: f[i],
                    combination: id.into(),
                    x_m: *x,
                    concurrent: *f,
                };
                for (side, list) in own.iter_mut().enumerate() {
                    for i in 0..6 {
                        if list.len() <= i {
                            list.push(at(i));
                        } else if (side == 0 && f[i] > list[i].value)
                            || (side == 1 && f[i] < list[i].value)
                        {
                            list[i] = at(i);
                        }
                    }
                }
            }
        }
    }
    out.into_iter()
        .map(|(member, [maximum, minimum])| MemberExtremes {
            member: member.clone(),
            maximum,
            minimum,
        })
        .collect()
}

/// O que a verificação de estabilidade da mesma regra autoriza. Calculada
/// mesmo que não tenha sido pedida, uma vez por execução.
fn verdict(cx: &Context<'_>, rule: Uuid) -> Step<Option<Rc<stability::Verdict>>> {
    if let Some(v) = cx.verdicts.borrow().get(&rule) {
        return Ok(v.clone());
    }
    let mut found = None;
    for c in &cx.state.checks {
        if let CheckKind::Stability(s) = &c.spec.kind
            && s.rule_id == rule
        {
            // Só o domínio do método decide: deriva ou torção acima do limite
            // reprovam a verificação delas, não os esforços.
            found = Some(match stability::run(cx, s) {
                Ok((_, v)) => v,
                Err(Halt::Stop(..)) => Rc::new(stability::Verdict {
                    factors: None,
                    horizontal: Default::default(),
                }),
                Err(e) => return Err(e),
            });
            break;
        }
    }
    cx.verdicts.borrow_mut().insert(rule, found.clone());
    Ok(found)
}

const CONCLUSION: &str = "Cada verificação vale para o elemento, a regra e as hipóteses que ela cita. O conjunto não aprova o projeto: verificação ausente, impedida ou fora do domínio continua pendente, e a emissão técnica segue bloqueada.";

pub(super) fn run(
    project: &Project,
    options: &CheckOptions,
    solve: &Solve<'_>,
    cancel: &AtomicBool,
) -> Result<Run, AppError> {
    let mut statics = options.base.clone();
    let modal_options = statics.modal.take();
    let mut refusals = common_refusals(&statics, false);
    let state = context::basis_state(project)?;
    let checks: Vec<_> = state
        .checks
        .iter()
        .filter(|c| options.check_ids.is_empty() || options.check_ids.contains(&c.id))
        .collect();
    if let Some(id) = options
        .check_ids
        .iter()
        .find(|id| !state.checks.iter().any(|c| c.id == **id))
    {
        refusals.push(issue(
            "check_unknown",
            format!("Verificação {id} inexistente."),
            &[*id],
        ));
    } else if checks.is_empty() {
        refusals.push(issue(
            "check_missing",
            "Nenhuma verificação foi cadastrada nas bases de cálculo.",
            &[],
        ));
    }
    if !refusals.is_empty() {
        return Ok(Run::refused(refusals));
    }
    // Uma seção isolada não depende do modelo nem das ações.
    let isolated = checks
        .iter()
        .all(|c| matches!(c.spec.kind, CheckKind::ConcreteSection(_)));
    let mut sources = std::collections::BTreeSet::new();
    let (mut linear, mut actions) = (None, Vec::new());
    if !isolated {
        let t = translate_actions(project, &statics, cancel)?;
        if !t.translation.issues.is_empty() {
            return Ok(Run::refused(t.translation.issues));
        }
        actions = t.actions;
        sources = t.translation.sources;
        linear = Some(t.translation.input);
    }
    let mut linear = match linear {
        Some(i) => i,
        None => solver::AnalysisInput {
            schema_version: solver::SCHEMA_VERSION,
            units: "SI".into(),
            label: "seção isolada".into(),
            nodes: vec![],
            members: vec![],
            supports: vec![],
            load_cases: vec![],
            settings: Default::default(),
            coupling: Default::default(),
            shells: vec![],
            physical: None,
        },
    };
    let second_order = linear.settings.nonlinear.take();
    let modal = match modal_options {
        Some(m)
            if checks
                .iter()
                .any(|c| matches!(c.spec.kind, CheckKind::Vibration(_))) =>
        {
            let base = LinearAnalysisOptions {
                modal: Some(m),
                second_order: None,
                ..options.base.clone()
            };
            let t = translate_with_cancel(project, &base, cancel)?;
            Some(if t.issues.is_empty() {
                let r = solve(&t.input)?;
                sources.extend(t.sources);
                r.modal
                    .clone()
                    .filter(|m| r.solved() && m.state == solver::ModalState::Converged)
                    .ok_or_else(|| context::diagnostics(&r))
            } else {
                Err(t
                    .issues
                    .iter()
                    .map(|i| format!("{}: {}", i.code, i.message))
                    .collect::<Vec<_>>()
                    .join(" "))
            })
        }
        _ => None,
    };
    let cx = Context {
        project,
        state: &state,
        bars: context::bars(project, &linear),
        linear,
        second_order,
        actions,
        solve,
        cancel,
        modal,
        by_action: RefCell::default(),
        combined: RefCell::default(),
        verdicts: RefCell::default(),
    };
    let mut results = Vec::new();
    for c in checks {
        let body = match &c.spec.kind {
            CheckKind::Stability(s) => stability::run(&cx, s).map(|r| r.0),
            CheckKind::Deflection(s) => service::deflection(&cx, s),
            CheckKind::Vibration(s) => service::vibration(&cx, s),
            CheckKind::Fatigue(s) => service::fatigue(&cx, s),
            CheckKind::Fire(s) => fire::run(&cx, c.id, s),
            CheckKind::SupportLoss(s) => fire::support_loss(&cx, s),
            CheckKind::ConcreteSection(s) => concrete::isolated(&cx, s),
            CheckKind::ConcreteBeam(s) => concrete::beam(&cx, s),
            CheckKind::ConcreteColumn(s) => concrete::column(&cx, s, &statics),
            CheckKind::ConcreteSlab(s) => slab::run(&cx, s),
            CheckKind::Punching(s) => punching::run(&cx, s),
            CheckKind::Cracking(s) => cracking::run(&cx, s),
            CheckKind::Wall(s) => wall::run(&cx, s),
            CheckKind::StrutTie(s) => strut_tie::run(&cx, s),
            CheckKind::BeamDetailing(s) => beam_detail::run(&cx, s),
            CheckKind::ColumnDetailing(s) => column_detail::run(&cx, s),
            CheckKind::SurfaceDetailing(s) => surface_detail::run(&cx, s),
        };
        let (verifications, hypotheses, rules, detail) = match body {
            Ok(b) => (b.verifications, b.hypotheses, b.rules, Some(b.detail)),
            Err(Halt::Stop(state, message)) => (
                vec![Verification::blocked(&c.spec.name, "", "", state, message)],
                vec![],
                vec![],
                None,
            ),
            Err(Halt::App(e)) => return Err(e),
        };
        results.push(CheckResult {
            check_id: c.id,
            name: c.spec.name.clone(),
            state: overall(&verifications),
            compared: verifications.len(),
            verifications: governing(verifications),
            hypotheses,
            rules,
            detail,
        });
    }
    Ok(Run {
        status: "solved".into(),
        issues: Vec::new(),
        items: results.iter().map(|r| r.compared).sum(),
        outcome: Some(DesignOutcome::Checks(Box::new(CheckOutcome {
            second_order: cx.second_order.is_some(),
            actions: cx.actions,
            checks: results,
            conclusion: CONCLUSION.into(),
        }))),
        sources,
        retained: None,
    })
}
