//! Construction stages with ageing, creep and shrinkage (PRU-030).
//!
//! The history is a sequence of linear increments. Each one is a complete
//! [`AnalysisInput`] with only the members and supports active at that moment,
//! solved by whoever calls (the product runs every increment in the isolated
//! worker, with the client checks). This module decides the increments, keeps
//! the state of each member between them and adds the responses.
//!
//! * A member or support that becomes active is born without stress on the
//!   deformed structure: only later increments load it.
//! * A member or support that is removed gives back the force it carried: the
//!   opposite of what it exerted on the nodes acts on the remaining structure.
//!   Displacements and forces of the past are never reset.
//! * Creep follows the superposition of the declared compliance J(t, t′) over
//!   the whole stress history (trapezoidal rule), without internal variables or
//!   an ageing coefficient. The strain increments are compatible end
//!   displacements d*, so the fixed-end forces are −K·d*, exact for prismatic
//!   members with any span load.
//!
//! The laws are data of the caller, with origin. Nothing here comes from a
//! design code.
use crate::analysis::{Discrete, discretize};
use crate::contract::*;
use crate::element::Element;
use crate::modal_contract::ValueOrigin;
use nalgebra::{DVector, Matrix3, Vector3};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_STAGES: usize = 64;
pub const MAX_INCREMENTS: usize = 400;
pub const MAX_TABLE_POINTS: usize = 200;
pub const MAX_LAWS: usize = 200;
/// Relative nodal equilibrium of every accumulated state, fixed beforehand.
pub const STATE_EQUILIBRIUM_TOLERANCE: f64 = 1.0e-6;
pub const INCREMENT_CASE: &str = "incremento";
pub const METHOD: &str = "Incrementos lineares por etapa; superposição da fluência J(t, t′) sobre toda a história de tensões, regra trapezoidal";

/// Fraction of the final value reached after a time (days).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Development {
    /// 1 − exp(−t/τ).
    Exponential { time_constant_days: f64 },
    /// (t/(h + t))^n.
    Hyperbolic { half_time_days: f64, exponent: f64 },
}

impl Development {
    pub fn at(self, days: f64) -> f64 {
        let t = days.max(0.0);
        match self {
            Self::Exponential { time_constant_days } => -(-t / time_constant_days).exp_m1(),
            Self::Hyperbolic {
                half_time_days,
                exponent,
            } => (t / (half_time_days + t)).powf(exponent),
        }
    }
    fn valid(self) -> bool {
        let p = |v: f64| v.is_finite() && v > 0.0;
        match self {
            Self::Exponential { time_constant_days } => p(time_constant_days),
            Self::Hyperbolic {
                half_time_days,
                exponent,
            } => p(half_time_days) && p(exponent) && exponent <= 10.0,
        }
    }
}

/// φ(t, t′) = φ∞·β(t′)·g(t − t′), referred to `reference_modulus_pa`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CreepLaw {
    pub reference_modulus_pa: f64,
    pub final_coefficient: f64,
    /// `[age at loading (days), β]`, linear between points and constant beyond
    /// the last one.
    pub age_factor: Vec<[f64; 2]>,
    pub development: Development,
}

/// Free strain ε∞·g(age − start), negative for shortening.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ShrinkageLaw {
    pub final_strain: f64,
    pub start_age_days: f64,
    pub development: Development,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TimeDependentLaw {
    pub id: String,
    /// `[age (days), E (Pa)]`, linear between points and constant beyond the
    /// last one. An age before the first point is refused.
    pub modulus: Vec<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creep: Option<CreepLaw>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shrinkage: Option<ShrinkageLaw>,
    pub origin: ValueOrigin,
}

fn table(points: &[[f64; 2]], x: f64) -> f64 {
    let last = points[points.len() - 1];
    if x >= last[0] {
        return last[1];
    }
    if x <= points[0][0] {
        return points[0][1];
    }
    let k = points.partition_point(|p| p[0] <= x);
    let (a, b) = (points[k - 1], points[k]);
    a[1] + (b[1] - a[1]) * (x - a[0]) / (b[0] - a[0])
}

impl TimeDependentLaw {
    pub fn modulus_at(&self, age: f64) -> f64 {
        table(&self.modulus, age)
    }
    /// Strain at age `t` of a unit stress applied at age `s`.
    pub fn compliance(&self, t: f64, s: f64) -> f64 {
        let creep = self.creep.as_ref().map_or(0.0, |c| {
            c.final_coefficient * table(&c.age_factor, s) * c.development.at(t - s)
                / c.reference_modulus_pa
        });
        1.0 / self.modulus_at(s) + creep
    }
    pub fn shrinkage_at(&self, age: f64) -> f64 {
        self.shrinkage.as_ref().map_or(0.0, |s| {
            s.final_strain * s.development.at(age - s.start_age_days)
        })
    }
    pub fn error(&self) -> Option<String> {
        let positive = |v: f64| v.is_finite() && v > 0.0;
        let ordered = |points: &[[f64; 2]]| {
            !points.is_empty()
                && points.len() <= MAX_TABLE_POINTS
                && points
                    .iter()
                    .all(|p| p[0].is_finite() && p[0] >= 0.0 && positive(p[1]))
                && points.windows(2).all(|w| w[1][0] > w[0][0])
        };
        if !text(&self.id, MAX_ID_CHARACTERS) {
            return Some("identificador vazio ou longo".into());
        }
        if !text(&self.origin.source, MAX_JUSTIFICATION_CHARACTERS)
            || !text(&self.origin.justification, MAX_JUSTIFICATION_CHARACTERS)
        {
            return Some("informe fonte e justificativa da lei".into());
        }
        if !ordered(&self.modulus) {
            return Some("módulo: pontos com idade crescente e valores positivos".into());
        }
        if let Some(c) = &self.creep
            && (!positive(c.reference_modulus_pa)
                || !c.final_coefficient.is_finite()
                || !(0.0..=20.0).contains(&c.final_coefficient)
                || !ordered(&c.age_factor)
                || !c.development.valid())
        {
            return Some("fluência: parâmetros fora do domínio".into());
        }
        if let Some(s) = &self.shrinkage
            && (!s.final_strain.is_finite()
                || s.final_strain.abs() > 0.05
                || !s.start_age_days.is_finite()
                || s.start_age_days < 0.0
                || !s.development.valid())
        {
            return Some("retração: parâmetros fora do domínio".into());
        }
        None
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MemberActivation {
    pub member: String,
    /// Age of the material when the member starts to resist (days).
    pub age_days: f64,
    /// Law of the material; absent: constant elastic modulus.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub law: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StageLoad {
    pub case: String,
    /// Added to the factor already acting. −1 removes a case applied once.
    pub factor: f64,
}

/// Events at one instant, in this order: activations, removals and loads,
/// solved together as one increment.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Stage {
    pub id: String,
    pub time_days: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activate_members: Vec<MemberActivation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_members: Vec<String>,
    /// Nodes whose support starts to act.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activate_supports: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_supports: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loads: Vec<StageLoad>,
    /// Time steps from this stage to the next one (or to the end).
    pub steps_after: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StagedInput {
    /// Every member, support and load case of the whole history.
    pub model: AnalysisInput,
    pub laws: Vec<TimeDependentLaw>,
    /// In the order of execution.
    pub stages: Vec<Stage>,
    pub end_time_days: f64,
    /// Steps inside an interval end at (k/n)^grading of its length: 1 is
    /// uniform, larger values refine the beginning.
    pub step_grading: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StageState {
    /// Stage after which the state was taken, or the interval that follows it.
    pub stage: String,
    pub time_days: f64,
    /// `false`: right after the events. `true`: at the end of the interval,
    /// before the next stage.
    pub end_of_interval: bool,
    pub active_members: usize,
    /// Accumulated from the first increment of each node.
    pub displacements: Vec<NodeDisplacement>,
    pub reactions: Vec<NodeReaction>,
    pub members: Vec<MemberResult>,
    pub equilibrium_error: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StageFailure {
    pub stage: String,
    pub time_days: f64,
    pub status: AnalysisStatus,
    pub diagnostics: Vec<Diagnostic>,
}

/// Final structure loaded at once, for comparison with the history.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InstantComparison {
    pub result: CaseResult,
    /// Largest |history − instantaneous| of the end forces and end moments,
    /// with the member where it occurs.
    pub largest_force_difference_n: f64,
    pub force_member: String,
    pub largest_moment_difference_nm: f64,
    pub moment_member: String,
    /// Why the two may differ in this history.
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StagedResult {
    pub method: String,
    pub input_sha256: String,
    pub status: AnalysisStatus,
    pub increments: usize,
    /// Empty unless every increment was solved.
    pub states: Vec<StageState>,
    pub failure: Option<StageFailure>,
    pub instant: Option<InstantComparison>,
    pub hypotheses: Vec<String>,
    /// Always false.
    pub engineering_release: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StageRefusal {
    pub code: &'static str,
    pub message: String,
}

fn refuse<T>(code: &'static str, message: impl Into<String>) -> Result<T, StageRefusal> {
    Err(StageRefusal {
        code,
        message: message.into(),
    })
}

fn text(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.chars().count() <= max && !value.chars().any(char::is_control)
}

/// Checks everything that does not need a solution. Returns the total number
/// of increments.
pub fn validate(input: &StagedInput) -> Result<usize, StageRefusal> {
    let model = &input.model;
    let s = &model.settings;
    if s.nonlinear.is_some() || s.modal.is_some() || s.dynamic.is_some() || model.physical.is_some()
    {
        return refuse(
            "stage_combined_analysis",
            "As etapas construtivas usam incrementos lineares; retire segunda ordem, não linearidade física, modos e resposta dinâmica.",
        );
    }
    if !model.shells.is_empty() {
        return refuse(
            "stage_shells_pending",
            "Cascas ainda não têm história por etapas; nenhum resultado parcial é emitido.",
        );
    }
    if !model.coupling.substructures.is_empty() {
        return refuse(
            "stage_substructures_pending",
            "Subestruturas condensadas não são aceitas na análise por etapas.",
        );
    }
    if input.stages.is_empty() || input.stages.len() > MAX_STAGES {
        return refuse(
            "stage_count",
            format!("Informe de 1 a {MAX_STAGES} etapas."),
        );
    }
    if !(1.0..=10.0).contains(&input.step_grading) {
        return refuse("stage_grading", "A graduação dos passos vai de 1 a 10.");
    }
    if input.laws.len() > MAX_LAWS {
        return refuse("stage_laws", format!("No máximo {MAX_LAWS} leis."));
    }
    let mut laws = BTreeMap::new();
    for law in &input.laws {
        if let Some(message) = law.error() {
            return refuse("stage_law_invalid", format!("Lei '{}': {message}.", law.id));
        }
        if laws.insert(law.id.as_str(), law).is_some() {
            return refuse("stage_law_invalid", format!("Lei '{}' repetida.", law.id));
        }
    }
    let members: BTreeMap<&str, &Member> =
        model.members.iter().map(|m| (m.id.as_str(), m)).collect();
    let supports: BTreeSet<&str> = model.supports.iter().map(|x| x.node.as_str()).collect();
    let cases: BTreeMap<&str, &LoadCase> = model
        .load_cases
        .iter()
        .map(|c| (c.id.as_str(), c))
        .collect();
    // State of each member and support: never active, active, retired.
    let mut member_state: BTreeMap<&str, (bool, Option<&str>)> = BTreeMap::new();
    let mut support_state: BTreeMap<&str, bool> = BTreeMap::new();
    let mut ids = BTreeSet::new();
    let mut previous = f64::NEG_INFINITY;
    let mut increments = 0usize;
    for (k, stage) in input.stages.iter().enumerate() {
        let at = |m: String| format!("Etapa '{}': {m}", stage.id);
        if !text(&stage.id, MAX_ID_CHARACTERS) || !ids.insert(stage.id.as_str()) {
            return refuse(
                "stage_id",
                at("identificador vazio, longo ou repetido.".into()),
            );
        }
        if !stage.time_days.is_finite() || stage.time_days < previous {
            return refuse(
                "stage_time_order",
                at("o tempo deve ser finito e não pode voltar em relação à etapa anterior.".into()),
            );
        }
        previous = stage.time_days;
        let end = input
            .stages
            .get(k + 1)
            .map_or(input.end_time_days, |n| n.time_days);
        if !end.is_finite() || end < stage.time_days {
            return refuse(
                "stage_time_order",
                at("o tempo final é anterior à etapa.".into()),
            );
        }
        if (end > stage.time_days) != (stage.steps_after > 0) {
            return refuse(
                "stage_steps",
                at("informe passos de tempo quando há intervalo até a etapa seguinte, e zero quando não há.".into()),
            );
        }
        increments += 1 + stage.steps_after as usize;
        for a in &stage.activate_members {
            let Some(member) = members.get(a.member.as_str()) else {
                return refuse(
                    "stage_unknown_member",
                    at(format!("barra '{}' inexistente.", a.member)),
                );
            };
            if member_state
                .insert(&member.id, (true, a.law.as_deref()))
                .is_some()
            {
                return refuse(
                    "stage_member_order",
                    at(format!(
                        "a barra '{}' já foi ativada; uma barra retirada não volta com a mesma identidade.",
                        a.member
                    )),
                );
            }
            if !a.age_days.is_finite() || a.age_days < 0.0 {
                return refuse(
                    "stage_age",
                    at(format!("idade inválida da barra '{}'.", a.member)),
                );
            }
            if !matches!(
                member.behavior,
                MemberBehavior::Frame | MemberBehavior::Truss
            ) {
                return refuse(
                    "stage_state_dependent_member",
                    at(format!(
                        "a barra '{}' muda de rigidez com o sinal do esforço; não há história por etapas para ela.",
                        a.member
                    )),
                );
            }
            if let Some(law) = &a.law {
                let Some(law) = laws.get(law.as_str()) else {
                    return refuse("stage_unknown_law", at(format!("lei '{law}' inexistente.")));
                };
                if a.age_days < law.modulus[0][0] {
                    return refuse(
                        "stage_age",
                        at(format!(
                            "a barra '{}' começa a resistir com idade anterior ao primeiro ponto do módulo da lei '{}'.",
                            a.member, law.id
                        )),
                    );
                }
                if matches!(member.section, SectionDefinition::Variable { .. })
                    && (law.creep.is_some() || law.shrinkage.is_some())
                {
                    return refuse(
                        "stage_variable_section_creep",
                        at(format!(
                            "a barra '{}' tem seção variável; fluência e retração exigem seção constante nesta versão.",
                            a.member
                        )),
                    );
                }
            }
        }
        for m in &stage.remove_members {
            match member_state.get_mut(m.as_str()) {
                Some((active, _)) if *active => *active = false,
                _ => {
                    return refuse(
                        "stage_member_order",
                        at(format!(
                            "a barra '{m}' não está ativa e não pode ser retirada."
                        )),
                    );
                }
            }
        }
        for n in &stage.activate_supports {
            if !supports.contains(n.as_str()) {
                return refuse(
                    "stage_unknown_support",
                    at(format!("não há apoio no nó '{n}'.")),
                );
            }
            if support_state.insert(n, true) == Some(true) {
                return refuse(
                    "stage_support_order",
                    at(format!("o apoio do nó '{n}' já está ativo.")),
                );
            }
        }
        for n in &stage.remove_supports {
            if support_state.insert(n, false) != Some(true) {
                return refuse(
                    "stage_support_order",
                    at(format!("o apoio do nó '{n}' não está ativo.")),
                );
            }
        }
        let mut seen = BTreeSet::new();
        for load in &stage.loads {
            let Some(case) = cases.get(load.case.as_str()) else {
                return refuse(
                    "stage_unknown_case",
                    at(format!("caso '{}' inexistente.", load.case)),
                );
            };
            if !load.factor.is_finite() || load.factor == 0.0 || !seen.insert(load.case.as_str()) {
                return refuse(
                    "stage_load_factor",
                    at(format!(
                        "fator nulo, não finito ou caso '{}' repetido.",
                        load.case
                    )),
                );
            }
            for item in &case.loads {
                if let Some(m) = load_member(item) {
                    match member_state.get(m) {
                        Some((true, law)) => {
                            let strain =
                                matches!(item, Load::Thermal { .. } | Load::ImposedStrain { .. });
                            if strain && law.is_some() {
                                return refuse(
                                    "stage_strain_with_law",
                                    at(format!(
                                        "temperatura ou deformação imposta na barra '{m}', que tem lei dependente do tempo, ainda não é tratada."
                                    )),
                                );
                            }
                        }
                        _ => {
                            return refuse(
                                "stage_load_on_inactive_member",
                                at(format!(
                                    "o caso '{}' carrega a barra '{m}', que não está ativa.",
                                    load.case
                                )),
                            );
                        }
                    }
                }
                if let Load::SupportDisplacement { node, .. } = item
                    && support_state.get(node.as_str()) != Some(&true)
                {
                    return refuse(
                        "stage_settlement_without_support",
                        at(format!(
                            "recalque no nó '{node}', cujo apoio não está ativo."
                        )),
                    );
                }
            }
        }
    }
    if increments > MAX_INCREMENTS {
        return refuse(
            "stage_increments",
            format!("{increments} incrementos; o máximo é {MAX_INCREMENTS}."),
        );
    }
    if !member_state.values().any(|(active, _)| *active) {
        return refuse(
            "stage_empty_structure",
            "A história termina sem nenhuma barra ativa.",
        );
    }
    if let Some(m) = model
        .members
        .iter()
        .find(|m| !member_state.contains_key(m.id.as_str()))
    {
        return refuse(
            "stage_member_never_active",
            format!(
                "A barra '{}' do modelo não é ativada em nenhuma etapa.",
                m.id
            ),
        );
    }
    if let Some(x) = supports.iter().find(|n| !support_state.contains_key(*n)) {
        return refuse(
            "stage_support_never_active",
            format!("O apoio do nó '{x}' não é ativado em nenhuma etapa."),
        );
    }
    Ok(increments)
}

fn load_member(load: &Load) -> Option<&str> {
    match load {
        Load::Distributed { member, .. }
        | Load::Point { member, .. }
        | Load::Thermal { member, .. }
        | Load::ImposedStrain { member, .. } => Some(member),
        _ => None,
    }
}

fn scaled(load: &Load, k: f64) -> Load {
    let v = |a: &[f64; 3]| a.map(|x| k * x);
    match load {
        Load::Nodal {
            node,
            force_n,
            moment_nm,
        } => Load::Nodal {
            node: node.clone(),
            force_n: v(force_n),
            moment_nm: v(moment_nm),
        },
        Load::Distributed {
            member,
            frame,
            start_n_per_m,
            end_n_per_m,
        } => Load::Distributed {
            member: member.clone(),
            frame: *frame,
            start_n_per_m: v(start_n_per_m),
            end_n_per_m: v(end_n_per_m),
        },
        Load::Point {
            member,
            frame,
            fraction,
            force_n,
            moment_nm,
        } => Load::Point {
            member: member.clone(),
            frame: *frame,
            fraction: *fraction,
            force_n: v(force_n),
            moment_nm: v(moment_nm),
        },
        Load::Thermal {
            member,
            uniform_k,
            gradient_y_k_per_m,
            gradient_z_k_per_m,
        } => Load::Thermal {
            member: member.clone(),
            uniform_k: k * uniform_k,
            gradient_y_k_per_m: k * gradient_y_k_per_m,
            gradient_z_k_per_m: k * gradient_z_k_per_m,
        },
        Load::ImposedStrain {
            member,
            axial_strain,
            curvature_y_per_m,
            curvature_z_per_m,
        } => Load::ImposedStrain {
            member: member.clone(),
            axial_strain: k * axial_strain,
            curvature_y_per_m: k * curvature_y_per_m,
            curvature_z_per_m: k * curvature_z_per_m,
        },
        Load::SupportDisplacement { node, dof, value } => Load::SupportDisplacement {
            node: node.clone(),
            dof: *dof,
            value: k * value,
        },
        Load::ShellTraction { shell, traction_pa } => Load::ShellTraction {
            shell: shell.clone(),
            traction_pa: v(traction_pa),
        },
    }
}

/// Combines load cases with factors: every load scaled, in order.
pub fn combined_loads<'a>(cases: impl IntoIterator<Item = (&'a LoadCase, f64)>) -> Vec<Load> {
    cases
        .into_iter()
        .filter(|(_, k)| *k != 0.0)
        .flat_map(|(c, k)| c.loads.iter().map(move |l| scaled(l, k)))
        .collect()
}

/// One stress increment of a member: ages between which it was applied, the
/// modulus used and the elastic end displacements it produced.
struct StressStep {
    from: f64,
    to: f64,
    modulus: f64,
    elastic: DVector<f64>,
}

struct MemberHistory<'a> {
    law: Option<&'a TimeDependentLaw>,
    /// Material age = time + shift.
    shift: f64,
    steps: Vec<StressStep>,
    accumulated: Option<MemberResult>,
}

#[derive(Default)]
struct Accumulated {
    translation: Option<Vector3<f64>>,
    rotation: Option<Vector3<f64>>,
    reaction: [Vector3<f64>; 2],
    applied: [Vector3<f64>; 2],
}

/// End forces on the flexible ends, local axes, taken to the nodes.
fn to_nodes(
    ends: &[[f64; 6]; 2],
    rotation: &Matrix3<f64>,
    offsets: &[[f64; 3]; 2],
) -> [[Vector3<f64>; 2]; 2] {
    std::array::from_fn(|e| {
        let f = rotation.transpose() * Vector3::new(ends[e][0], ends[e][1], ends[e][2]);
        let m = rotation.transpose() * Vector3::new(ends[e][3], ends[e][4], ends[e][5]);
        [f, m + Vector3::from(offsets[e]).cross(&f)]
    })
}

/// The inverse: nodal global vector of 12 to local forces on the flexible ends.
fn to_ends(
    nodal: &DVector<f64>,
    rotation: &Matrix3<f64>,
    offsets: &[[f64; 3]; 2],
) -> [[f64; 6]; 2] {
    std::array::from_fn(|e| {
        let f = Vector3::new(nodal[6 * e], nodal[6 * e + 1], nodal[6 * e + 2]);
        let m = Vector3::new(nodal[6 * e + 3], nodal[6 * e + 4], nodal[6 * e + 5]);
        let (f, m) = (
            rotation * f,
            rotation * (m - Vector3::from(offsets[e]).cross(&f)),
        );
        [f.x, f.y, f.z, m.x, m.y, m.z]
    })
}

/// Increment of a member with the restraint of the free strain taken out: the
/// forces −K·d* act on the ends and vary linearly along the member.
fn subtract_restraint(result: &mut MemberResult, restraint: &[[f64; 6]; 2]) {
    for (end, r) in result.end_forces_local.iter_mut().zip(restraint) {
        for (v, x) in end.iter_mut().zip(r) {
            *v -= x;
        }
    }
    let s = restraint[0];
    for p in &mut result.stations {
        p.n_n += s[0];
        p.vy_n += s[1];
        p.vz_n += s[2];
        p.t_nm += s[3];
        p.my_nm += s[4] + p.x_m * s[2];
        p.mz_nm += s[5] - p.x_m * s[1];
    }
}

fn add_member(total: &mut Option<MemberResult>, inc: MemberResult) {
    let Some(t) = total else {
        *total = Some(inc);
        return;
    };
    for (a, b) in t
        .end_forces_local
        .iter_mut()
        .flatten()
        .zip(inc.end_forces_local.iter().flatten())
    {
        *a += b;
    }
    for (a, b) in t.stations.iter_mut().zip(&inc.stations) {
        a.n_n += b.n_n;
        a.vy_n += b.vy_n;
        a.vz_n += b.vz_n;
        a.t_nm += b.t_nm;
        a.my_nm += b.my_nm;
        a.mz_nm += b.mz_nm;
    }
}

fn arr(v: Vector3<f64>) -> [f64; 3] {
    [v.x, v.y, v.z]
}

pub fn staged_input_sha256(input: &StagedInput) -> Result<String, serde_json::Error> {
    Ok(Sha256::digest(serde_json::to_vec(input)?)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

struct Run<'a, F> {
    input: &'a StagedInput,
    solve: F,
    index: BTreeMap<&'a str, usize>,
    active: BTreeMap<&'a str, MemberHistory<'a>>,
    supports: BTreeSet<&'a str>,
    nodes: Vec<Accumulated>,
    /// Factor of each case acting now.
    factors: BTreeMap<&'a str, f64>,
    constrained: Vec<bool>,
    /// Largest −K·d* force so far: K·u and K·d* cancel in a member that is
    /// free to deform, and only this scale tells rounding from unbalance.
    cancelled: f64,
}

/// Share of the cancelled forces that enters the equilibrium scale.
const CANCELLED_SHARE: f64 = 1.0e-3;

enum Halt<E> {
    Refused(StageRefusal),
    Failed(Box<AnalysisResult>),
    Caller(E),
}

/// Failure of a staged run: a refusal of the data or an error of the caller's
/// solver (worker not found, cancelled process...).
#[derive(Debug)]
pub enum StageError<E> {
    Refused(StageRefusal),
    Solver(E),
}

impl<'a, F, E> Run<'a, F>
where
    F: FnMut(&AnalysisInput) -> Result<AnalysisResult, E>,
{
    /// Model with the active parts, the moduli given by `modulus` and one case.
    fn increment_input(
        &self,
        loads: Vec<Load>,
        modulus: impl Fn(&MemberHistory<'_>) -> Option<f64>,
    ) -> AnalysisInput {
        let model = &self.input.model;
        let mut out = model.clone();
        out.members
            .retain(|m| self.active.contains_key(m.id.as_str()));
        for m in &mut out.members {
            if let Some(e) = modulus(&self.active[m.id.as_str()]) {
                m.material.shear_modulus_pa *= e / m.material.elastic_modulus_pa;
                m.material.elastic_modulus_pa = e;
            }
        }
        // A node without active members takes no part in the increment.
        let used = self.used_nodes();
        out.supports
            .retain(|s| self.supports.contains(s.node.as_str()) && used.contains(s.node.as_str()));
        out.load_cases = vec![LoadCase {
            id: INCREMENT_CASE.into(),
            loads,
        }];
        out
    }

    fn used_nodes(&self) -> BTreeSet<&'a str> {
        self.input
            .model
            .members
            .iter()
            .filter(|m| self.active.contains_key(m.id.as_str()))
            .flat_map(|m| [m.start_node.as_str(), m.end_node.as_str()])
            .chain(
                self.input
                    .model
                    .nodes
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| self.constrained[*i])
                    .map(|(_, n)| n.id.as_str()),
            )
            .collect()
    }

    fn run(&mut self, input: &AnalysisInput) -> Result<CaseResult, Halt<E>> {
        let mut result = (self.solve)(input).map_err(Halt::Caller)?;
        if !result.solved() || result.cases.len() != 1 {
            return Err(Halt::Failed(Box::new(result)));
        }
        Ok(result.cases.remove(0))
    }

    fn discrete<'b>(&self, input: &'b AnalysisInput) -> Result<Discrete<'b>, Halt<E>> {
        let mut diagnostics = Vec::new();
        discretize(input, &mut diagnostics).ok_or_else(|| {
            Halt::Refused(StageRefusal {
                code: "stage_model_invalid",
                message: diagnostics.first().map_or_else(
                    || "O modelo não pôde ser discretizado.".into(),
                    |d| d.message.clone(),
                ),
            })
        })
    }

    /// Adds nodal results and, for every active member, its increment.
    /// `free` carries d* of each member that has free strains in the step.
    fn accumulate(
        &mut self,
        input: &AnalysisInput,
        case: CaseResult,
        interval: (f64, f64),
        mut free: BTreeMap<String, DVector<f64>>,
    ) -> Result<(), Halt<E>> {
        let mut disp = vec![[0.0; 6]; self.nodes.len()];
        for d in &case.displacements {
            let i = self.index[d.node.as_str()];
            if let Some(t) = d.translation_m {
                let v = Vector3::from(t);
                *self.nodes[i].translation.get_or_insert_with(Vector3::zeros) += v;
                disp[i][..3].copy_from_slice(&t);
            }
            if let Some(r) = d.rotation_rad {
                let v = Vector3::from(r);
                *self.nodes[i].rotation.get_or_insert_with(Vector3::zeros) += v;
                disp[i][3..].copy_from_slice(&r);
            }
        }
        for r in &case.reactions {
            let i = self.index[r.node.as_str()];
            self.nodes[i].reaction[0] += Vector3::from(r.force_n);
            self.nodes[i].reaction[1] += Vector3::from(r.moment_nm);
        }
        let model = self.discrete(input)?;
        for (mm, mut inc) in model.members.iter().zip(case.members) {
            let id = mm.member.id.as_str();
            let d_star = free.remove(id);
            if let Some(d) = &d_star {
                let bar = &model.elements[mm.segments[0]];
                let restraint = to_ends(&(bar.stiffness() * d), &mm.rotation, &mm.member.offsets_m);
                subtract_restraint(&mut inc, &restraint);
            }
            let Some(history) = self.active.get_mut(id) else {
                continue;
            };
            add_member(&mut history.accumulated, inc);
            if history.law.is_some_and(|l| l.creep.is_some()) {
                let mut u = DVector::zeros(12);
                for (e, n) in [&mm.member.start_node, &mm.member.end_node]
                    .iter()
                    .enumerate()
                {
                    for k in 0..6 {
                        u[6 * e + k] = disp[self.index[n.as_str()]][k];
                    }
                }
                if let Some(d) = d_star {
                    u -= d;
                }
                history.steps.push(StressStep {
                    from: interval.0 + history.shift,
                    to: interval.1 + history.shift,
                    modulus: mm.member.material.elastic_modulus_pa,
                    elastic: u,
                });
            }
        }
        Ok(())
    }

    fn events(&mut self, stage: &'a Stage) -> Result<(), Halt<E>> {
        let model = &self.input.model;
        let laws: BTreeMap<&str, &TimeDependentLaw> =
            self.input.laws.iter().map(|l| (l.id.as_str(), l)).collect();
        for a in &stage.activate_members {
            self.active.insert(
                &a.member,
                MemberHistory {
                    law: a.law.as_deref().and_then(|l| laws.get(l).copied()),
                    shift: a.age_days - stage.time_days,
                    steps: Vec::new(),
                    accumulated: None,
                },
            );
        }
        self.supports
            .extend(stage.activate_supports.iter().map(String::as_str));
        let mut given_back = vec![[Vector3::zeros(); 2]; self.nodes.len()];
        // What removed members carried returns to the nodes.
        let everything = self.increment_input(Vec::new(), |_| None);
        let discrete = self.discrete(&everything)?;
        for mm in &discrete.members {
            let id = mm.member.id.as_str();
            if !stage.remove_members.iter().any(|m| m == id) {
                continue;
            }
            if let Some(total) = self.active.get(id).and_then(|h| h.accumulated.as_ref()) {
                let forces = to_nodes(&total.end_forces_local, &mm.rotation, &mm.member.offsets_m);
                for (e, n) in [&mm.member.start_node, &mm.member.end_node]
                    .iter()
                    .enumerate()
                {
                    let i = self.index[n.as_str()];
                    given_back[i][0] += forces[e][0];
                    given_back[i][1] += forces[e][1];
                }
            }
        }
        for m in &stage.remove_members {
            self.active.remove(m.as_str());
        }
        for n in &stage.remove_supports {
            self.supports.remove(n.as_str());
            let i = self.index[n.as_str()];
            let r = std::mem::take(&mut self.nodes[i].reaction);
            given_back[i][0] -= r[0];
            given_back[i][1] -= r[1];
        }
        let cases: BTreeMap<&str, &LoadCase> = model
            .load_cases
            .iter()
            .map(|c| (c.id.as_str(), c))
            .collect();
        let mut loads = combined_loads(
            stage
                .loads
                .iter()
                .map(|l| (cases[l.case.as_str()], l.factor)),
        );
        for l in &stage.loads {
            *self.factors.entry(l.case.as_str()).or_insert(0.0) += l.factor;
        }
        for load in &loads {
            if let Load::Nodal {
                node,
                force_n,
                moment_nm,
            } = load
                && let Some(&i) = self.index.get(node.as_str())
            {
                self.nodes[i].applied[0] += Vector3::from(*force_n);
                self.nodes[i].applied[1] += Vector3::from(*moment_nm);
            }
        }
        let used = self.used_nodes();
        for (i, node) in model.nodes.iter().enumerate() {
            if used.contains(node.id.as_str()) {
                let [f, m] = given_back[i];
                if f != Vector3::zeros() || m != Vector3::zeros() {
                    loads.push(Load::Nodal {
                        node: node.id.clone(),
                        force_n: arr(f),
                        moment_nm: arr(m),
                    });
                }
            } else {
                // Nothing reaches the node any more, so its support unloads.
                self.nodes[i].reaction = [Vector3::zeros(); 2];
                if self.nodes[i].applied.iter().any(|v| *v != Vector3::zeros()) {
                    return Err(Halt::Refused(StageRefusal {
                        code: "stage_load_without_members",
                        message: format!(
                            "Etapa '{}': o nó '{}' tem carga aplicada e nenhuma barra ativa.",
                            stage.id, node.id
                        ),
                    }));
                }
            }
        }
        let t = stage.time_days;
        let input = self.increment_input(loads, |h| h.law.map(|l| l.modulus_at(t + h.shift)));
        let case = self.run(&input)?;
        self.accumulate(&input, case, (t, t), BTreeMap::new())
    }

    fn time_step(&mut self, from: f64, to: f64) -> Result<(), Halt<E>> {
        let mut input = self.increment_input(Vec::new(), |h| {
            h.law.map(|l| {
                let (a, b) = (from + h.shift, to + h.shift);
                2.0 / (l.compliance(b, b) + l.compliance(b, a))
            })
        });
        let discrete = self.discrete(&input)?;
        let mut free = BTreeMap::new();
        let mut nodal = vec![[Vector3::<f64>::zeros(); 2]; self.nodes.len()];
        for mm in &discrete.members {
            let id = mm.member.id.as_str();
            let h = &self.active[id];
            let Some(law) = h.law else { continue };
            let (a, b) = (from + h.shift, to + h.shift);
            let mut d = DVector::zeros(12);
            for s in &h.steps {
                let c = 0.5
                    * (law.compliance(b, s.to) + law.compliance(b, s.from)
                        - law.compliance(a, s.to)
                        - law.compliance(a, s.from));
                d += &s.elastic * (c * s.modulus);
            }
            let strain = law.shrinkage_at(b) - law.shrinkage_at(a);
            if strain != 0.0 {
                let axis = mm.rotation.row(0).transpose() * (strain * mm.length);
                for k in 0..3 {
                    d[6 + k] += axis[k];
                }
            }
            if d.iter().all(|v| *v == 0.0) {
                continue;
            }
            let f = discrete.elements[mm.segments[0]].stiffness() * &d;
            self.cancelled = self.cancelled.max(f.amax());
            for (e, n) in [&mm.member.start_node, &mm.member.end_node]
                .iter()
                .enumerate()
            {
                let i = self.index[n.as_str()];
                for k in 0..3 {
                    nodal[i][0][k] += f[6 * e + k];
                    nodal[i][1][k] += f[6 * e + 3 + k];
                }
            }
            free.insert(id.to_owned(), d);
        }
        if free.is_empty() {
            return Ok(());
        }
        let loads = nodal
            .iter()
            .enumerate()
            .filter(|(_, [f, m])| f.norm() + m.norm() > 0.0)
            .map(|(i, [f, m])| Load::Nodal {
                node: self.input.model.nodes[i].id.clone(),
                force_n: arr(*f),
                moment_nm: arr(*m),
            })
            .collect();
        drop(discrete);
        input.load_cases[0].loads = loads;
        let case = self.run(&input)?;
        self.accumulate(&input, case, (from, to), free)
    }

    /// Accumulated state, with the equilibrium of every node recomputed from
    /// member end forces, nodal loads and reactions.
    fn state(&self, stage: &str, time: f64, end: bool) -> Result<StageState, Halt<E>> {
        let input = self.increment_input(Vec::new(), |_| None);
        let discrete = self.discrete(&input)?;
        let mut sum = vec![[Vector3::<f64>::zeros(); 2]; self.nodes.len()];
        let mut gross = vec![[0.0_f64; 2]; self.nodes.len()];
        let mut members = Vec::new();
        for mm in &discrete.members {
            let Some(total) = self.active[mm.member.id.as_str()].accumulated.clone() else {
                continue;
            };
            let forces = to_nodes(&total.end_forces_local, &mm.rotation, &mm.member.offsets_m);
            for (e, n) in [&mm.member.start_node, &mm.member.end_node]
                .iter()
                .enumerate()
            {
                let i = self.index[n.as_str()];
                for q in 0..2 {
                    sum[i][q] -= forces[e][q];
                    gross[i][q] += forces[e][q].norm();
                }
            }
            members.push(total);
        }
        let centre = crate::load_flow::moment_reference(&self.input.model);
        let mut group = [Vector3::<f64>::zeros(); 2];
        let mut scale = [0.0_f64; 2];
        for (i, n) in self.nodes.iter().enumerate() {
            for q in 0..2 {
                sum[i][q] += n.applied[q] + n.reaction[q];
                gross[i][q] += n.applied[q].norm() + n.reaction[q].norm();
                scale[q] = scale[q].max(gross[i][q]);
            }
            let arm = Vector3::from(self.input.model.nodes[i].position_m) - centre;
            if self.constrained[i] {
                group[0] += sum[i][0];
                group[1] += sum[i][1] + arm.cross(&sum[i][0]);
            }
        }
        // Without moments anywhere the force scale still gives a length.
        let floor = scale[0]
            .max(CANCELLED_SHARE * self.cancelled)
            .max(f64::MIN_POSITIVE);
        let error = sum
            .iter()
            .zip(&self.constrained)
            .filter(|(_, c)| !**c)
            .map(|(s, _)| s)
            .chain(std::iter::once(&group))
            .map(|s| (s[0].norm() / floor).max(s[1].norm() / scale[1].max(floor)))
            .fold(0.0, f64::max);
        if error > STATE_EQUILIBRIUM_TOLERANCE {
            return Err(Halt::Refused(StageRefusal {
                code: "stage_equilibrium",
                message: format!(
                    "Etapa '{stage}': o estado acumulado não está em equilíbrio (erro {error:.2e})."
                ),
            }));
        }
        let names = &self.input.model.nodes;
        Ok(StageState {
            stage: stage.to_owned(),
            time_days: time,
            end_of_interval: end,
            active_members: self.active.len(),
            displacements: names
                .iter()
                .zip(&self.nodes)
                .map(|(n, a)| NodeDisplacement {
                    node: n.id.clone(),
                    translation_m: a.translation.map(arr),
                    rotation_rad: a.rotation.map(arr),
                })
                .collect(),
            reactions: self
                .input
                .model
                .supports
                .iter()
                .filter(|s| self.supports.contains(s.node.as_str()))
                .map(|s| {
                    let a = &self.nodes[self.index[s.node.as_str()]];
                    NodeReaction {
                        node: s.node.clone(),
                        force_n: arr(a.reaction[0]),
                        moment_nm: arr(a.reaction[1]),
                    }
                })
                .collect(),
            members,
            equilibrium_error: error,
        })
    }

    fn instant(&mut self, last: &StageState) -> Result<InstantComparison, Halt<E>> {
        let model = &self.input.model;
        let mut loads = combined_loads(
            model
                .load_cases
                .iter()
                .map(|c| (c, self.factors.get(c.id.as_str()).copied().unwrap_or(0.0))),
        );
        loads.retain(|l| {
            load_member(l).is_none_or(|m| self.active.contains_key(m))
                && !matches!(l, Load::SupportDisplacement { node, .. } if !self.supports.contains(node.as_str()))
        });
        let input = self.increment_input(loads, |_| None);
        let result = self.run(&input)?;
        let mut out = InstantComparison {
            largest_force_difference_n: 0.0,
            force_member: String::new(),
            largest_moment_difference_nm: 0.0,
            moment_member: String::new(),
            reasons: Vec::new(),
            result,
        };
        for (h, i) in last.members.iter().zip(&out.result.members) {
            for (a, b) in h.end_forces_local.iter().zip(&i.end_forces_local) {
                for k in 0..6 {
                    let d = (a[k] - b[k]).abs();
                    if k < 3 && d > out.largest_force_difference_n {
                        out.largest_force_difference_n = d;
                        out.force_member.clone_from(&h.member);
                    } else if k >= 3 && d > out.largest_moment_difference_nm {
                        out.largest_moment_difference_nm = d;
                        out.moment_member.clone_from(&h.member);
                    }
                }
            }
        }
        let stages = &self.input.stages;
        let any = |f: fn(&Stage) -> bool| stages.iter().skip(1).any(f);
        for (applies, reason) in [
            (
                any(|s| !s.activate_members.is_empty() || !s.activate_supports.is_empty()),
                "Barras ou apoios ativados depois da primeira etapa só recebem as ações posteriores; no modelo instantâneo recebem todas.",
            ),
            (
                any(|s| !s.remove_members.is_empty() || !s.remove_supports.is_empty()),
                "Escoramentos ou apoios retirados devolveram a carga à estrutura existente naquele momento; o modelo instantâneo nunca os teve.",
            ),
            (
                self.active
                    .values()
                    .any(|h| h.law.is_some_and(|l| l.creep.is_some())),
                "A fluência redistribui esforços ao longo do tempo; o modelo instantâneo usa o módulo elástico do material.",
            ),
            (
                self.active
                    .values()
                    .any(|h| h.law.is_some_and(|l| l.shrinkage.is_some())),
                "A retração impedida gera esforços que o modelo instantâneo não contém.",
            ),
            (
                self.active
                    .values()
                    .any(|h| h.law.is_some_and(|l| l.modulus.len() > 1)),
                "O módulo varia com a idade na data de cada carregamento.",
            ),
        ] {
            if applies {
                out.reasons.push(reason.into());
            }
        }
        Ok(out)
    }
}

/// Runs the whole history, calling `solve` once per increment.
pub fn run_stages<E>(
    input: &StagedInput,
    solve: impl FnMut(&AnalysisInput) -> Result<AnalysisResult, E>,
) -> Result<StagedResult, StageError<E>> {
    let increments = validate(input).map_err(StageError::Refused)?;
    let model = &input.model;
    let mut result = StagedResult {
        method: METHOD.into(),
        input_sha256: staged_input_sha256(input).map_err(|e| {
            StageError::Refused(StageRefusal {
                code: "stage_model_invalid",
                message: e.to_string(),
            })
        })?,
        status: AnalysisStatus::Solved,
        increments,
        states: Vec::new(),
        failure: None,
        instant: None,
        hypotheses: vec![
            "Barras e apoios novos nascem sem esforço na posição deformada; deslocamentos de cada nó são contados desde a primeira barra que o alcança.".into(),
            "A fluência é linear nas tensões e o coeficiente de Poisson não varia com o tempo.".into(),
            "Primeira ordem geométrica: a geometria de cada incremento é a de projeto.".into(),
        ],
        engineering_release: false,
    };
    let index: BTreeMap<&str, usize> = model
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();
    let mut constrained = vec![false; model.nodes.len()];
    let c = &model.coupling;
    for id in c
        .rigid_links
        .iter()
        .flat_map(|l| [&l.master_node, &l.slave_node])
        .chain(
            c.equations
                .iter()
                .flat_map(|e| e.terms.iter().map(|t| &t.node)),
        )
        .chain(
            c.diaphragms
                .iter()
                .flat_map(|d| std::iter::once(&d.master_node).chain(&d.nodes)),
        )
    {
        if let Some(&i) = index.get(id.as_str()) {
            constrained[i] = true;
        }
    }
    let mut run = Run {
        input,
        solve,
        index,
        active: BTreeMap::new(),
        supports: BTreeSet::new(),
        nodes: model.nodes.iter().map(|_| Accumulated::default()).collect(),
        factors: BTreeMap::new(),
        constrained,
        cancelled: 0.0,
    };
    let mut place = (String::new(), 0.0);
    let outcome = (|| {
        for (k, stage) in input.stages.iter().enumerate() {
            place = (stage.id.clone(), stage.time_days);
            run.events(stage)?;
            result
                .states
                .push(run.state(&stage.id, stage.time_days, false)?);
            let end = input
                .stages
                .get(k + 1)
                .map_or(input.end_time_days, |n| n.time_days);
            let n = stage.steps_after;
            let at = |j: u32| {
                if j == n {
                    end
                } else {
                    let x = f64::from(j) / f64::from(n);
                    stage.time_days + (end - stage.time_days) * x.powf(input.step_grading)
                }
            };
            for j in 0..n {
                place.1 = at(j + 1);
                run.time_step(at(j), at(j + 1))?;
            }
            if n > 0 {
                result.states.push(run.state(&stage.id, end, true)?);
            }
        }
        let last = result.states.last().cloned();
        if let Some(last) = last {
            "modelo instantâneo".clone_into(&mut place.0);
            result.instant = Some(run.instant(&last)?);
        }
        Ok(())
    })();
    match outcome {
        Ok(()) => Ok(result),
        Err(Halt::Refused(r)) => Err(StageError::Refused(r)),
        Err(Halt::Caller(e)) => Err(StageError::Solver(e)),
        Err(Halt::Failed(r)) => {
            result.status = r.status;
            result.states.clear();
            result.failure = Some(StageFailure {
                stage: place.0,
                time_days: place.1,
                status: r.status,
                diagnostics: r.diagnostics,
            });
            Ok(result)
        }
    }
}
