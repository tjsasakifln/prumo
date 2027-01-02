//! O que toda verificação usa: respostas por ação, combinações e a segunda
//! ordem, calculadas uma vez por execução.
use super::super::actions::ActionSummary;
use super::super::{Solve, combine::MAX_NONLINEAR_COMBINATIONS, refusal_issue};
use super::stability::Verdict;
use crate::{AppError, invalid_input};
use prumo_domain::Project;
use prumo_domain::checks::structural;
use prumo_domain::design_basis::{CombinationRule, DesignBasis};
use prumo_mechanics::combinations::{Combination, CombinationKind, Plan, number};
use prumo_mechanics::declared::Refusal;
use prumo_mechanics::stability::StructuralMaterial;
use prumo_mechanics::verification::CheckState;
use prumo_solver as solver;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

pub(super) type V3 = [f64; 3];
/// Combinações de uma regra por verificação, em regime linear.
pub const MAX_CHECK_COMBINATIONS: usize = 2_000;

/// Fim de uma verificação: erro do serviço ou estado que a impede.
pub(super) enum Halt {
    App(AppError),
    Stop(CheckState, String),
}
impl From<AppError> for Halt {
    fn from(e: AppError) -> Self {
        Self::App(e)
    }
}
pub(super) type Step<T> = Result<T, Halt>;

pub(super) fn stop<T>(state: CheckState, message: impl Into<String>) -> Step<T> {
    Err(Halt::Stop(state, message.into()))
}

/// Recusa da mecânica no estado que o relatório mostra.
pub(super) fn refused(r: &Refusal) -> Halt {
    let state = match r.code.as_str() {
        c if c.contains("not_converged") || c == "thermal_energy_balance" => {
            CheckState::NotConverged
        }
        "column_unstable" => CheckState::DoesNotSatisfy,
        c if c.contains("invalid") => CheckState::IncompleteData,
        _ => CheckState::OutOfDomain,
    };
    Halt::Stop(state, format!("{}: {}", r.code, r.message))
}

pub(crate) fn dot(a: V3, b: V3) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// Barra do motor: trecho flexível, eixos locais e propriedades.
#[derive(Clone)]
pub(super) struct Bar {
    pub start: V3,
    pub end: V3,
    pub nodes: [String; 2],
    pub axes: [V3; 3],
    pub length: f64,
    pub modulus: f64,
    /// Ausente em seção variável.
    pub section: Option<solver::SectionProperties>,
    pub material: StructuralMaterial,
}

/// Esforços (N, Vy, Vz, T, My, Mz) por seção e deslocamentos por nó.
#[derive(Clone, Debug, Default)]
pub(crate) struct Response {
    pub members: BTreeMap<String, Vec<(f64, [f64; 6])>>,
    pub nodes: BTreeMap<String, [f64; 6]>,
    pub reactions: BTreeMap<String, [f64; 6]>,
    /// nx, ny, nxy, mx, my, mxy, qx, qy por região e nó de casca.
    pub shells: BTreeMap<(String, String), [f64; 8]>,
}

fn six(a: V3, b: V3) -> [f64; 6] {
    [a[0], a[1], a[2], b[0], b[1], b[2]]
}

impl Response {
    pub fn new(
        members: &[solver::MemberResult],
        displacements: &[solver::NodeDisplacement],
        reactions: &[solver::NodeReaction],
    ) -> Self {
        Self {
            members: members
                .iter()
                .map(|m| {
                    let stations = m
                        .stations
                        .iter()
                        .map(|s| (s.x_m, [s.n_n, s.vy_n, s.vz_n, s.t_nm, s.my_nm, s.mz_nm]));
                    (m.member.clone(), stations.collect())
                })
                .collect(),
            nodes: displacements
                .iter()
                .map(|d| {
                    (
                        d.node.clone(),
                        six(
                            d.translation_m.unwrap_or_default(),
                            d.rotation_rad.unwrap_or_default(),
                        ),
                    )
                })
                .collect(),
            reactions: reactions
                .iter()
                .map(|r| (r.node.clone(), six(r.force_n, r.moment_nm)))
                .collect(),
            shells: BTreeMap::new(),
        }
    }
    pub fn of(case: &solver::CaseResult) -> Self {
        let mut out = Self::new(&case.members, &case.displacements, &case.reactions);
        for s in &case.shell_nodes {
            let ([a, b, c], [d, e, f], [g, h]) =
                (s.membrane_n_per_m, s.moment_nm_per_m, s.shear_n_per_m);
            out.shells
                .insert((s.region.clone(), s.node.clone()), [a, b, c, d, e, f, g, h]);
        }
        out
    }
    /// Nenhuma ação atuando: as mesmas seções e nós, com valor nulo.
    pub fn zeros(like: Option<&Self>) -> Self {
        let mut out = Self::default();
        if let Some(r) = like {
            out.add(0.0, r);
        }
        out
    }
    /// Soma `k` vezes a outra resposta, seção a seção.
    pub fn add(&mut self, k: f64, other: &Self) {
        for (id, stations) in &other.members {
            let own = self
                .members
                .entry(id.clone())
                .or_insert_with(|| stations.iter().map(|s| (s.0, [0.0; 6])).collect());
            for (a, b) in own.iter_mut().zip(stations) {
                a.1.iter_mut().zip(b.1).for_each(|(x, y)| *x += k * y);
            }
        }
        for (id, v) in &other.shells {
            let a = self.shells.entry(id.clone()).or_default();
            a.iter_mut().zip(v).for_each(|(x, y)| *x += k * y);
        }
        for (own, theirs) in [
            (&mut self.nodes, &other.nodes),
            (&mut self.reactions, &other.reactions),
        ] {
            for (id, v) in theirs {
                let a = own.entry(id.clone()).or_default();
                a.iter_mut().zip(v).for_each(|(x, y)| *x += k * y);
            }
        }
    }
    /// Os seis esforços, juntos, numa posição da barra.
    pub fn at(&self, member: &str, x: f64) -> Option<[f64; 6]> {
        let s = self.members.get(member)?;
        let k = s.partition_point(|p| p.0 < x);
        let Some(b) = s.get(k) else {
            return s.last().map(|p| p.1);
        };
        if k == 0 || b.0 == x {
            return Some(b.1);
        }
        let a = s[k - 1];
        let t = (x - a.0) / (b.0 - a.0);
        let mut v = a.1;
        v.iter_mut().zip(b.1).for_each(|(x, y)| *x += t * (y - *x));
        Some(v)
    }

    /// Como `at`, mas os momentos entre estações vêm da integral do
    /// cortante interpolado (exata com cortante linear, isto é, carga
    /// uniforme no trecho): dMy/dx = ±Vz e dMz/dx = ±Vy, com o sinal tirado
    /// das próprias estações. Sem essa coerência, fica a interpolação linear.
    pub fn at_integrated(&self, member: &str, x: f64) -> Option<[f64; 6]> {
        let mut v = self.at(member, x)?;
        let s = self.members.get(member)?;
        let k = s.partition_point(|p| p.0 < x);
        if k == 0 || k >= s.len() || s[k].0 == x {
            return Some(v);
        }
        let (a, b) = (s[k - 1], s[k]);
        let h = b.0 - a.0;
        let u = x - a.0;
        for (m, q) in [(4, 2), (5, 1)] {
            let whole = (a.1[q] + b.1[q]) / 2.0 * h;
            let change = b.1[m] - a.1[m];
            let scale = change.abs().max(whole.abs()).max(1.0);
            if whole.abs() < 1.0e-9 * scale {
                continue;
            }
            let sign = change / whole;
            if (sign.abs() - 1.0).abs() > 1.0e-6 {
                continue;
            }
            let partial = a.1[q] * u + (b.1[q] - a.1[q]) * u * u / (2.0 * h);
            v[m] = a.1[m] + sign.signum() * partial;
        }
        Some(v)
    }
}

/// Regra usada, com cada combinação em texto.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuleUse {
    pub rule_id: Uuid,
    pub name: String,
    pub kind: CombinationKind,
    pub combinations: Vec<Combination>,
    pub expressions: Vec<String>,
}

pub(super) struct Combined {
    pub usage: RuleUse,
    /// Na ordem das combinações.
    pub responses: Vec<Response>,
}

pub(super) struct Context<'a> {
    pub project: &'a Project,
    pub state: &'a DesignBasis,
    /// Um caso por ação, sem segunda ordem.
    pub linear: solver::AnalysisInput,
    pub second_order: Option<solver::NonlinearSettings>,
    pub actions: Vec<ActionSummary>,
    pub solve: &'a Solve<'a>,
    pub cancel: &'a AtomicBool,
    pub bars: BTreeMap<String, Bar>,
    pub modal: Option<Result<solver::ModalReport, String>>,
    pub by_action: RefCell<Option<Rc<BTreeMap<Uuid, Response>>>>,
    pub combined: RefCell<BTreeMap<(Uuid, bool), Rc<Combined>>>,
    pub verdicts: RefCell<BTreeMap<Uuid, Option<Rc<Verdict>>>>,
}

pub(super) fn diagnostics(result: &solver::AnalysisResult) -> String {
    result
        .diagnostics
        .iter()
        .filter(|d| d.severity == solver::Severity::Error)
        .map(|d| format!("{}: {}", d.code, d.message))
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn bars(project: &Project, input: &solver::AnalysisInput) -> BTreeMap<String, Bar> {
    let nodes: BTreeMap<&str, V3> = input
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.position_m))
        .collect();
    let mut families: BTreeMap<String, StructuralMaterial> = BTreeMap::new();
    for record in project
        .objects
        .iter()
        .filter_map(|o| prumo_domain::framing::metadata(o).ok().flatten())
    {
        let family = project
            .model
            .materials
            .iter()
            .find(|m| m.id == record.input.material_id)
            .map(|m| structural(m.family));
        for id in &record.member_ids {
            if let Some(f) = family {
                families.insert(id.to_string(), f);
            }
        }
    }
    input
        .members
        .iter()
        .filter_map(|m| {
            let offset = |p: V3, o: V3| [p[0] + o[0], p[1] + o[1], p[2] + o[2]];
            let start = offset(*nodes.get(m.start_node.as_str())?, m.offsets_m[0]);
            let end = offset(*nodes.get(m.end_node.as_str())?, m.offsets_m[1]);
            let d = sub(end, start);
            let length = dot(d, d).sqrt();
            let x = d.map(|v| v / length);
            let y = m.local_y;
            let z = [
                x[1] * y[2] - x[2] * y[1],
                x[2] * y[0] - x[0] * y[2],
                x[0] * y[1] - x[1] * y[0],
            ];
            Some((
                m.id.clone(),
                Bar {
                    start,
                    end,
                    nodes: [m.start_node.clone(), m.end_node.clone()],
                    axes: [x, y, z],
                    length,
                    modulus: m.material.elastic_modulus_pa,
                    section: match &m.section {
                        solver::SectionDefinition::Constant { properties } => Some(*properties),
                        solver::SectionDefinition::Variable { .. } => None,
                    },
                    material: families
                        .get(&m.id)
                        .copied()
                        .unwrap_or(StructuralMaterial::Generic),
                },
            ))
        })
        .collect()
}

impl Context<'_> {
    pub fn alive(&self) -> Step<()> {
        if self.cancel.load(Ordering::Acquire) {
            Err(Halt::App(solver::process::WorkerError::Cancelled.into()))
        } else {
            Ok(())
        }
    }
    pub fn bar(&self, id: Uuid) -> Step<&Bar> {
        match self.bars.get(&id.to_string()) {
            Some(b) => Ok(b),
            None => stop(
                CheckState::IncompleteData,
                format!("A barra {id} não está na entrada do motor."),
            ),
        }
    }
    pub fn run(&self, input: &solver::AnalysisInput, what: &str) -> Step<Vec<Response>> {
        self.alive()?;
        let result = (self.solve)(input)?;
        if result.solved() {
            Ok(result.cases.iter().map(Response::of).collect())
        } else {
            // Mecanismo e perda de estabilidade são resposta sobre a
            // estrutura; o resto é falta de resultado.
            stop(
                match result.status {
                    solver::AnalysisStatus::SingularMechanism
                    | solver::AnalysisStatus::Unstable => CheckState::DoesNotSatisfy,
                    solver::AnalysisStatus::OutsideDomain => CheckState::OutOfDomain,
                    _ => CheckState::NotConverged,
                },
                format!("{what}: {}", diagnostics(&result)),
            )
        }
    }
    pub fn action_responses(&self) -> Step<Rc<BTreeMap<Uuid, Response>>> {
        if let Some(r) = &*self.by_action.borrow() {
            return Ok(r.clone());
        }
        let responses = self.run(&self.linear, "Resposta às ações")?;
        let map = self
            .linear
            .load_cases
            .iter()
            .zip(responses)
            .filter_map(|(c, r)| Some((Uuid::parse_str(&c.id).ok()?, r)))
            .collect();
        let map = Rc::new(map);
        *self.by_action.borrow_mut() = Some(Rc::clone(&map));
        Ok(map)
    }
    pub fn rule(&self, id: Uuid) -> Step<&CombinationRule> {
        match self.state.rules.iter().find(|r| r.id == id) {
            Some(r) => Ok(&r.spec),
            None => stop(
                CheckState::IncompleteData,
                format!("Regra {id} inexistente."),
            ),
        }
    }
    /// A regra precisa ser do tipo que a verificação aceita.
    pub fn requires(&self, id: Uuid, kinds: &[CombinationKind], what: &str) -> Step<()> {
        let r = self.rule(id)?;
        if kinds.contains(&r.kind) {
            Ok(())
        } else {
            stop(
                CheckState::OutOfDomain,
                format!("A regra '{}' não é {what}.", r.name),
            )
        }
    }
    pub fn combinations(&self, id: Uuid) -> Step<RuleUse> {
        let rule = self.rule(id)?;
        let (actions, groups) = self.state.combined();
        let list = Plan::new(rule, &actions, &groups).and_then(|p| p.enumerate());
        let mut combinations = match list {
            Ok(c) => c,
            Err(e) => {
                let i = refusal_issue(&e, &[id]);
                return stop(
                    CheckState::IncompleteData,
                    format!("{}: {}", i.code, i.message),
                );
            }
        };
        number(&mut combinations);
        if combinations.len() > MAX_CHECK_COMBINATIONS {
            return stop(
                CheckState::NotCalculated,
                format!(
                    "Regra '{}': {} combinações, acima de {MAX_CHECK_COMBINATIONS} por verificação.",
                    rule.name,
                    combinations.len()
                ),
            );
        }
        let names = self
            .state
            .actions
            .iter()
            .map(|a| (a.id.to_string(), a.spec.name.clone()))
            .collect();
        Ok(RuleUse {
            rule_id: id,
            name: rule.name.clone(),
            kind: rule.kind,
            expressions: combinations.iter().map(|c| c.expression(&names)).collect(),
            combinations,
        })
    }
    /// Um caso do motor por combinação, na estrutura dada.
    pub fn combined_input(
        &self,
        model: &solver::AnalysisInput,
        combinations: &[Combination],
    ) -> solver::AnalysisInput {
        let mut data = model.clone();
        data.load_cases = combinations
            .iter()
            .map(|c| solver::LoadCase {
                id: c.id.clone(),
                loads: solver::stages::combined_loads(c.terms.iter().filter_map(|t| {
                    Some((
                        model.load_cases.iter().find(|x| x.id == t.action)?,
                        t.factor,
                    ))
                })),
            })
            .collect();
        data
    }
    pub fn superpose(&self, combinations: &[Combination]) -> Step<Vec<Response>> {
        let actions = self.action_responses()?;
        Ok(combinations
            .iter()
            .map(|c| {
                let mut r = Response::zeros(actions.values().next());
                for t in &c.terms {
                    if let Some(a) = Uuid::parse_str(&t.action)
                        .ok()
                        .and_then(|id| actions.get(&id))
                    {
                        r.add(t.factor, a);
                    }
                }
                r
            })
            .collect())
    }
    /// Combinações da regra, em primeira ou em segunda ordem.
    pub fn responses(&self, rule: Uuid, nonlinear: bool) -> Step<Rc<Combined>> {
        if let Some(c) = self.combined.borrow().get(&(rule, nonlinear)) {
            return Ok(c.clone());
        }
        let usage = self.combinations(rule)?;
        let responses = if nonlinear {
            if usage.combinations.len() > MAX_NONLINEAR_COMBINATIONS {
                return stop(
                    CheckState::NotCalculated,
                    format!(
                        "{} combinações em segunda ordem, acima de {MAX_NONLINEAR_COMBINATIONS}.",
                        usage.combinations.len()
                    ),
                );
            }
            let mut input = self.combined_input(&self.linear, &usage.combinations);
            input.settings.nonlinear.clone_from(&self.second_order);
            self.run(&input, &format!("Regra '{}' em segunda ordem", usage.name))?
        } else {
            self.superpose(&usage.combinations)?
        };
        let combined = Rc::new(Combined { usage, responses });
        self.combined
            .borrow_mut()
            .insert((rule, nonlinear), Rc::clone(&combined));
        Ok(combined)
    }
}

pub(super) fn basis_state(project: &Project) -> Result<DesignBasis, AppError> {
    prumo_domain::design_basis::state(project).map_err(invalid_input)
}
