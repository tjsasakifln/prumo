//! Physically nonlinear static analysis (PRU-027).
//!
//! Incremental-iterative solution with the full Newton-Raphson method on the
//! consistent tangent, under load control or displacement control (one free
//! degree of freedom, bordered system). Members declared nonlinear become
//! displacement-based Euler-Bernoulli fiber elements (cubic Hermite bending,
//! linear axial field, Gauss-Legendre integration along the axis, fibers over
//! the section); the other members are the linear elements of the linear
//! engine. Nonlinear springs connect a node degree to the ground.
//!
//! What this module never does: add stiffness or restraint to converge,
//! combine responses by superposition, accept a step whose residual,
//! displacement and energy criteria are not all met, or report a point
//! outside the declared domain of a law as a result. Geometric nonlinearity is
//! not included (small displacements); it belongs to PRU-026.
use super::contract::{GeometricFormulation, NonlinearReport};
use super::newton::*;
use crate::analysis::validate;
use crate::constitutive::{LawQuantity, LawState, UniaxialLaw};
use crate::contract::*;
use crate::element::{AssembledBar, BarSegment, End, Kind, Matrix12, Props, Vector12};
use crate::fiber::{self, Fiber, FiberSection, SectionStudy, SectionStudyResult};
use crate::sparse::SymmetricTriplets;
use nalgebra::{DMatrix, DVector, Matrix3, SMatrix, Vector3};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicBool;

pub const NONLINEAR_METHOD: &str = "Incremental-iterativo, Newton-Raphson completo com tangente consistente; controle de carga ou de deslocamento (sistema aumentado); bissecção do incremento declarada; LDL^T em perfil sem pivotamento, admitindo pivôs negativos (contados)";
pub use prumo_mechanics::limits::MAX_LAWS;
pub use prumo_mechanics::limits::MAX_SECTIONS;
pub const MAX_PATHS: usize = 100;
pub const MAX_STAGES: usize = 1_000;
pub use prumo_mechanics::limits::MAX_ELEMENTS_PER_MEMBER;
pub use prumo_mechanics::limits::MAX_INTEGRATION_POINTS;
/// Material points (fibers × integration points × elements) held in memory.
pub const MAX_STATE_POINTS: usize = 5_000_000;
/// Reported stage states (stages × (integration points of the fiber
/// members + springs)), bounded before anything is allocated (review A4).
pub const MAX_REPORTED_STATES: u64 = 2_000_000;
pub use prumo_mechanics::limits::MAX_SOURCE_CHARACTERS;
pub(crate) const DOF_LABELS: [&str; 6] = ["ux", "uy", "uz", "rx", "ry", "rz"];
pub(crate) const MAX_MODE_COMPONENTS: usize = 12;

pub const HYPOTHESES: [&str; 7] = [
    "Pequenos deslocamentos e pequenas deformações: equilíbrio na configuração inicial (sem segunda ordem geométrica, que pertence à PRU-026).",
    "Seções planas (Euler-Bernoulli) nas barras de fibras; cisalhamento e torção elásticos lineares, desacoplados da flexão.",
    "Elemento de fibras por deslocamentos: deformação axial constante e curvatura linear por subelemento; o erro de discretização exige estudo de malha.",
    "Leis uniaxiais e parâmetros declarados pelo usuário com a origem; nenhum valor normativo é presumido pelo motor.",
    "Resultados de etapas e combinações não lineares não são somados: cada caminho de carga é resolvido do estado virgem.",
    "Convergência só com os três critérios atendidos: resíduo, incremento de deslocamento e energia.",
    "Nenhuma rigidez ou vínculo é acrescentado para convergir; tangente singular interrompe o passo.",
];

/// Declared nonlinear content of an analysis. Present only for a nonlinear
/// analysis; the linear engine is used unchanged otherwise.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PhysicalModel {
    pub laws: Vec<UniaxialLaw>,
    #[serde(default)]
    pub sections: Vec<FiberSection>,
    #[serde(default)]
    pub members: Vec<NonlinearMember>,
    #[serde(default)]
    pub springs: Vec<NonlinearSpring>,
    #[serde(default)]
    pub paths: Vec<LoadPath>,
    #[serde(default)]
    pub section_studies: Vec<SectionStudy>,
    pub controls: NonlinearControls,
}

/// A member of the base model whose response is integrated over a fiber section.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NonlinearMember {
    pub member: String,
    pub section: String,
    /// Equal sub-elements along the flexible length.
    pub elements: u32,
    /// Gauss-Legendre points per sub-element (2 to 5; 1 accepted for trusses).
    pub integration_points: u32,
}

/// Spring between a node degree (global axes) and the ground.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NonlinearSpring {
    pub id: String,
    pub node: String,
    /// 0..6: ux, uy, uz, rx, ry, rz in global axes.
    pub dof: usize,
    pub law: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaseFactor {
    pub case: String,
    pub factor: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum StageControl {
    /// The total external load goes linearly from the total at the end of the
    /// previous stage to Σ factor·case (a total, not an increment), so a stage
    /// can unload or reverse the load.
    Load,
    /// The load F_prev + λ·Σ factor·case is applied with λ unknown while the
    /// displacement of `node`/`dof` (global axes, m or rad) goes linearly from
    /// its current value to `target`. Traces limit points and softening.
    Displacement {
        node: String,
        dof: usize,
        target: f64,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LoadStage {
    pub id: String,
    pub loads: Vec<CaseFactor>,
    pub increments: u32,
    pub control: StageControl,
}

/// Sequence of stages solved from the virgin state. Each combination is its
/// own path: nonlinear responses are never superposed.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LoadPath {
    pub id: String,
    pub stages: Vec<LoadStage>,
}

/// Iteration controls fixed before the solution and copied into the result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NonlinearControls {
    pub max_iterations: u32,
    /// Halvings of a failed increment before declaring non-convergence.
    pub max_bisections: u32,
    /// ‖R‖∞ / load scale (largest of the external load, the internal forces
    /// and the largest load applied so far in the path); at most
    /// [`super::contract::MAX_FORCE_TOLERANCE`], as in PRU-026.
    pub force_tolerance: f64,
    /// ‖δu‖∞ / ‖u‖∞ with rotations times the characteristic length (the
    /// longest sub-element), as in PRU-026; at most
    /// [`super::contract::MAX_DISPLACEMENT_TOLERANCE`].
    pub displacement_tolerance: f64,
    /// |δuᵀ·R| of the iteration / |δuᵀ·R| of the first correction (1 at the
    /// first one; R includes the load increment of the iteration under
    /// displacement control); at most [`super::contract::MAX_ENERGY_TOLERANCE`].
    pub energy_tolerance: f64,
    /// Converged steps of one path (bisections included).
    pub max_steps: u32,
    /// A residual ratio this many times the first one declares divergence.
    pub divergence_ratio: f64,
    /// Bound on the stored history (steps × 6 × discrete nodes).
    pub max_history_values: u64,
}

impl Default for NonlinearControls {
    fn default() -> Self {
        Self {
            max_iterations: 50,
            max_bisections: 6,
            force_tolerance: 1.0e-8,
            displacement_tolerance: 1.0e-8,
            energy_tolerance: 1.0e-12,
            max_steps: 2_000,
            divergence_ratio: 1.0e8,
            max_history_values: 20_000_000,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LawSummary {
    pub law: UniaxialLaw,
    pub path_dependent: bool,
    pub unloading_rule: String,
    pub initial_modulus_si: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NonlinearMemberSummary {
    pub member: String,
    pub section: String,
    pub element: String,
    pub elements: u32,
    pub integration: String,
    pub integration_points: u32,
    pub fibers: usize,
    /// Crack-band length of each integration point of a sub-element (m):
    /// the sub-element length for every point (see [`crack_band_length`]).
    pub characteristic_lengths_m: Vec<f64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PathStatus {
    Converged,
    NotConverged,
    /// Negative pivots of the tangent at a converged state (Sturm count).
    Unstable,
    OutsideDomain,
    LimitExceeded,
    Cancelled,
    NotRun,
}

/// One converged (sub)increment.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PhysicalStepRecord {
    pub stage: usize,
    pub step: u32,
    /// Progress of the stage, 0 to 1.
    pub fraction: f64,
    /// λ of a displacement-controlled stage; equal to `fraction` under load
    /// control. None when the analysis is blocked (review N1): under
    /// displacement control it is the computed load, often the ultimate one.
    pub load_factor: Option<f64>,
    pub iterations: u32,
    pub residual_ratio: f64,
    pub displacement_ratio: f64,
    pub energy_ratio: f64,
    pub bisection_level: u32,
    /// Negative pivots of the last tangent (limit point, softening).
    pub negative_pivots: usize,
    pub inelastic_points: usize,
    pub outside_domain_points: usize,
    /// Converged displacements of every discrete node (6 per node, global
    /// axes, order of `PhysicalReport::discrete_nodes`). Empty when the
    /// analysis is blocked.
    pub displacements: Vec<f64>,
    /// Displacement-controlled stage: value of the controlled degree (m or
    /// rad, global axes) at the end of the step. None under load control and
    /// when the analysis is blocked.
    pub control_value: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PathFailure {
    pub stage: usize,
    pub fraction: f64,
    pub reason: String,
    pub message: String,
    pub iterations: u32,
    pub residual_ratio: Option<f64>,
    pub bisection_level: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StageReport {
    pub id: String,
    /// Identifier of the stage result in `AnalysisResult::cases`.
    pub case_id: String,
    pub completed: bool,
    /// Final λ (displacement control) or 1 (load control); None when the
    /// stage did not complete or the analysis is blocked.
    pub load_factor: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PathReport {
    pub id: String,
    pub status: PathStatus,
    /// Some history-dependent law left its elastic range: the result depends
    /// on the load path and is not reversible.
    pub path_dependent: bool,
    /// Some stage reverses the load or the controlled displacement.
    pub load_reversal: bool,
    pub stages: Vec<StageReport>,
    pub steps: Vec<PhysicalStepRecord>,
    pub failure: Option<PathFailure>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IntegrationPointResult {
    pub x_m: f64,
    pub axial_strain: f64,
    pub curvature_z_per_m: f64,
    pub curvature_y_per_m: f64,
    pub n_n: f64,
    pub mz_nm: f64,
    pub my_nm: f64,
    pub axial_tangent_n: f64,
    /// Flexural tangent at constant normal force: the axial degree is
    /// condensed, K_bb − K_b0·K_0b/K_00 (N·m²). In a cracked section the
    /// neutral axis moves and this, not the diagonal term, is the stiffness
    /// comparable with Ec·Icr.
    pub flexural_tangent_z_nm2: f64,
    pub flexural_tangent_y_nm2: f64,
    /// Full section tangent [ε0, κz, κy] → [N, Mz, My] (not condensed).
    pub section_tangent: [[f64; 3]; 3],
    /// Condensed tangent / condensed initial stiffness (cracked or yielded
    /// section < 1).
    pub flexural_tangent_ratio_z: f64,
    pub flexural_tangent_ratio_y: f64,
    pub inelastic_fibers: usize,
    pub outside_domain_fibers: usize,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MemberStateResult {
    pub member: String,
    pub points: Vec<IntegrationPointResult>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SpringStateResult {
    pub spring: String,
    /// Displacement (m) or rotation (rad) of the node degree.
    pub deformation_si: f64,
    /// Force or moment the spring exerts on the node (N or N·m).
    pub force_on_node_si: f64,
    pub tangent_si: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaseState {
    pub case_id: String,
    pub members: Vec<MemberStateResult>,
    pub springs: Vec<SpringStateResult>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PhysicalReport {
    pub method: String,
    pub hypotheses: Vec<String>,
    pub laws: Vec<LawSummary>,
    pub members: Vec<NonlinearMemberSummary>,
    pub springs: Vec<NonlinearSpring>,
    pub controls: NonlinearControls,
    pub discrete_nodes: Vec<String>,
    pub paths: Vec<PathReport>,
    pub section_studies: Vec<SectionStudyResult>,
    pub states: Vec<CaseState>,
    /// Always false: nonlinear results are never superposed.
    pub superposition_valid: bool,
    /// Always empty: no normative simplified stiffness coefficient (reduced
    /// EI) is applied by the physically nonlinear analysis.
    pub simplified_coefficients: Vec<String>,
}

// ---------------------------------------------------------------- helpers ---

pub(crate) fn diag(severity: Severity, code: &str, message: String) -> Diagnostic {
    Diagnostic {
        severity,
        code: code.into(),
        message,
        node: None,
        member: None,
        dof: None,
        constraint: None,
        mode: Vec::new(),
    }
}

pub(crate) fn error(code: &str, message: String) -> Diagnostic {
    diag(Severity::Error, code, message)
}

/// What is kept of a finished stage: its result and its reported states.
/// The fiber states of the stage are not kept (review A4): only the current
/// state of the path is in memory, whatever the number of stages.
pub(crate) type StageEnd = (CaseResult, CaseState);

/// Crack-band length of the integration points of a sub-element of length
/// `element_length`. In the displacement-based element the axial strain is
/// constant along the sub-element (and the curvature linear), so a crack
/// localizes over the whole sub-element, not over the weight of one point:
/// with h = length the energy dissipated by a fully cracked sub-element is
/// Gf·A whatever the number of points. With h = w·L (the former choice) it
/// depended on the number of points (review M1).
pub fn crack_band_length(element_length: f64) -> f64 {
    element_length
}

pub(crate) fn gauss(points: u32) -> Vec<(f64, f64)> {
    // Abscissas on [0, 1] and weights summing to 1.
    let raw: &[(f64, f64)] = match points {
        1 => &[(0.0, 2.0)],
        2 => &[
            (-0.577_350_269_189_625_8, 1.0),
            (0.577_350_269_189_625_8, 1.0),
        ],
        3 => &[
            (-0.774_596_669_241_483_4, 0.555_555_555_555_555_6),
            (0.0, 0.888_888_888_888_888_8),
            (0.774_596_669_241_483_4, 0.555_555_555_555_555_6),
        ],
        4 => &[
            (-0.861_136_311_594_052_6, 0.347_854_845_137_453_9),
            (-0.339_981_043_584_856_3, 0.652_145_154_862_546_1),
            (0.339_981_043_584_856_3, 0.652_145_154_862_546_1),
            (0.861_136_311_594_052_6, 0.347_854_845_137_453_9),
        ],
        _ => &[
            (-0.906_179_845_938_664, 0.236_926_885_056_189_1),
            (-0.538_469_310_105_683_1, 0.478_628_670_499_366_5),
            (0.0, 0.568_888_888_888_888_9),
            (0.538_469_310_105_683_1, 0.478_628_670_499_366_5),
            (0.906_179_845_938_664, 0.236_926_885_056_189_1),
        ],
    };
    raw.iter()
        .map(|(x, w)| (0.5 * (x + 1.0), 0.5 * w))
        .collect()
}

// ------------------------------------------------------------ validation ---

/// Interior nodes created by the subdivision of nonlinear members.
pub fn interior_nodes(input: &AnalysisInput) -> usize {
    input.physical.as_ref().map_or(0, |model| {
        model
            .members
            .iter()
            .map(|m| (m.elements as usize).saturating_sub(1))
            .fold(0, usize::saturating_add)
    })
}

/// Bytes per number in the JSON answer (sign, 17 significant digits,
/// exponent, separator), used by the output estimate.
pub const JSON_BYTES_PER_NUMBER: u64 = 26;
/// Output ceiling of the isolated process (the client refuses a larger
/// answer); the estimate is checked against it before any calculation.
pub const MAX_RESULT_BYTES: u64 = 256 * 1024 * 1024;

/// Upper estimate of the JSON answer (review N3a): step history (6 values
/// per discrete node per step, plus the step record), stage results (cases
/// with displacements, reactions and member end forces) and states (about 30
/// values per reported integration point and per spring), and the section
/// studies (12 values per point).
pub fn estimated_output_bytes(input: &AnalysisInput, model: &PhysicalModel) -> u64 {
    let discrete = input.nodes.len() as u64 + interior_nodes(input) as u64;
    let steps = u64::from(model.controls.max_steps).saturating_mul(model.paths.len() as u64);
    let stages: u64 = model.paths.iter().map(|p| p.stages.len() as u64).sum();
    let reported: u64 = model
        .members
        .iter()
        .map(|m| u64::from(m.elements) * u64::from(m.integration_points))
        .fold(model.springs.len() as u64, u64::saturating_add);
    let case = discrete
        .saturating_mul(18)
        .saturating_add((input.members.len() as u64).saturating_mul(24));
    let study_points: u64 = model
        .section_studies
        .iter()
        .map(|s| s.curvatures_per_m.len() as u64)
        .sum();
    let values = steps
        .saturating_mul(discrete.saturating_mul(6).saturating_add(16))
        .saturating_add(stages.saturating_mul(case.saturating_add(reported.saturating_mul(30))))
        .saturating_add(study_points.saturating_mul(12));
    values
        .saturating_mul(JSON_BYTES_PER_NUMBER)
        .saturating_add(1 << 20)
}

/// Upper estimate of the memory of the analysis and of its replay in the
/// client (review N3b): four copies of every material state (committed,
/// trial, stage end, report), the step history in memory and in the answer,
/// and the element tangents. Checked against `settings.max_memory_bytes`
/// before anything is allocated.
pub fn estimated_memory_bytes(input: &AnalysisInput, model: &PhysicalModel) -> u64 {
    let points = state_points(model) as u64;
    let discrete = input.nodes.len() as u64 + interior_nodes(input) as u64;
    let steps = u64::from(model.controls.max_steps).saturating_mul(model.paths.len() as u64);
    let elements: u64 = model.members.iter().map(|m| u64::from(m.elements)).sum();
    points
        .saturating_mul(4 * std::mem::size_of::<LawState>() as u64)
        .saturating_add(steps.saturating_mul(discrete).saturating_mul(6 * 8))
        .saturating_add(elements.saturating_mul(78 * 24))
        .saturating_add(estimated_output_bytes(input, model))
}

/// Material points held by the analysis (refused above [`MAX_STATE_POINTS`]).
pub fn state_points(model: &PhysicalModel) -> usize {
    let fibers: BTreeMap<&str, usize> = model
        .sections
        .iter()
        .map(|s| (s.id.as_str(), s.fiber_count()))
        .collect();
    model
        .members
        .iter()
        .map(|m| {
            fibers
                .get(m.section.as_str())
                .copied()
                .unwrap_or(0)
                .saturating_mul(m.elements as usize)
                .saturating_mul(m.integration_points as usize)
        })
        .fold(model.springs.len(), usize::saturating_add)
}

/// Concrete laws of a section whose crack band `h` would need a snap-back
/// branch (fracture energy below the elastic energy of the band). One check
/// for members and section studies.
fn snap_back_laws<'a>(
    model: &PhysicalModel,
    laws: &BTreeMap<&str, usize>,
    section: &'a FiberSection,
    h: f64,
) -> Vec<&'a str> {
    let mut out: Vec<&str> = Vec::new();
    for law_id in section
        .patches
        .iter()
        .map(|p| p.law.as_str())
        .chain(section.points.iter().map(|p| p.law.as_str()))
    {
        if let Some(&i) = laws.get(law_id) {
            let law = &model.laws[i].model;
            if matches!(law, crate::constitutive::LawModel::Concrete { .. })
                && law.validate(LawQuantity::StressStrain).is_ok()
                && law.softening_strain(h).is_none()
                && !out.contains(&law_id)
            {
                out.push(law_id);
            }
        }
    }
    out
}

/// Checks of the nonlinear content. Errors refuse the analysis before any
/// allocation proportional to the model.
pub fn validate_physical(input: &AnalysisInput, model: &PhysicalModel) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let c = &model.controls;
    for message in tolerance_errors(
        c.force_tolerance,
        c.displacement_tolerance,
        c.energy_tolerance,
    ) {
        out.push(error("nonlinear_tolerance_above_cap", message));
    }
    if !(1..=1_000).contains(&c.max_iterations)
        || c.max_bisections > 20
        || !(1..=100_000).contains(&c.max_steps)
        || !(c.divergence_ratio.is_finite() && c.divergence_ratio > 1.0)
        || c.max_history_values == 0
        || c.max_history_values > 50_000_000
    {
        out.push(error("invalid_nonlinear_controls", "Controles: 1 a 1000 iterações, até 20 bissecções, 1 a 100000 passos, razão de divergência > 1 e histórico até 5e7 valores.".into()));
    }
    if !input.shells.is_empty() {
        out.push(error("nonlinear_shells_pending", "Cascas ainda não participam da análise não linear física; nenhuma casca é linearizada em silêncio.".into()));
    }
    if !input.coupling.is_empty() {
        out.push(error("nonlinear_coupling_pending", "Vínculos multiponto, diafragmas e subsistemas ainda não participam da análise não linear física.".into()));
    }
    for case in &input.load_cases {
        if case.loads.iter().any(|l| !matches!(l, Load::Nodal { .. })) {
            out.push(error("nonlinear_load_kind_unsupported", format!("O caso '{}' tem ações de vão, térmicas, deformações impostas, recalques ou trações de casca; a análise não linear física aceita somente ações nodais.", case.id)));
        }
    }
    if model.laws.len() > MAX_LAWS
        || model.sections.len() > MAX_SECTIONS
        || model.paths.len() > MAX_PATHS
        || model.section_studies.len() > MAX_PATHS
    {
        out.push(error(
            "nonlinear_limit_exceeded",
            format!("Até {MAX_LAWS} leis, {MAX_SECTIONS} seções, {MAX_PATHS} caminhos e {MAX_PATHS} estudos de seção."),
        ));
        return out;
    }
    let mut laws = BTreeMap::new();
    for (i, law) in model.laws.iter().enumerate() {
        if law.id.trim().is_empty() || law.id.chars().count() > MAX_ID_CHARACTERS {
            out.push(error(
                "invalid_law",
                "Identificador de lei vazio ou longo demais.".into(),
            ));
        }
        if laws.insert(law.id.as_str(), i).is_some() {
            out.push(error(
                "duplicate_law",
                format!("Lei '{}' repetida.", law.id),
            ));
        }
        if law.source.trim().is_empty()
            || law.source.chars().count() > MAX_SOURCE_CHARACTERS
            || law.source.chars().any(|ch| ch.is_control() && ch != '\n')
        {
            out.push(error("law_without_source", format!("Lei '{}': registre a origem dos parâmetros (1 a 2000 caracteres); o motor não presume valores.", law.id)));
        }
        if let Err(message) = law.model.validate(law.quantity) {
            out.push(error(
                "invalid_law",
                format!("Lei '{}': {message}.", law.id),
            ));
        }
    }
    let mut sections = BTreeMap::new();
    for section in &model.sections {
        if sections.insert(section.id.as_str(), section).is_some() {
            out.push(error(
                "duplicate_section",
                format!("Seção de fibras '{}' repetida.", section.id),
            ));
        }
        if let Err(message) = section.validate(&laws) {
            out.push(error(
                "invalid_fiber_section",
                format!("Seção '{}': {message}.", section.id),
            ));
            continue;
        }
        let wrong = section
            .patches
            .iter()
            .map(|p| p.law.as_str())
            .chain(section.points.iter().map(|p| p.law.as_str()))
            .filter(|id| model.laws[laws[id]].quantity != LawQuantity::StressStrain)
            .collect::<BTreeSet<_>>();
        for id in wrong {
            out.push(error(
                "law_quantity_mismatch",
                format!(
                    "Seção '{}': a lei '{id}' não é tensão-deformação.",
                    section.id
                ),
            ));
        }
    }
    let reported_per_stage = model
        .members
        .iter()
        .map(|m| u64::from(m.elements) * u64::from(m.integration_points))
        .fold(model.springs.len() as u64, u64::saturating_add);
    let stages: u64 = model.paths.iter().map(|p| p.stages.len() as u64).sum();
    if stages.saturating_mul(reported_per_stage) > MAX_REPORTED_STATES {
        out.push(diag(Severity::Error, "nonlinear_history_limit_exceeded", format!("Etapas × pontos relatados = {}, acima do limite de {MAX_REPORTED_STATES}; reduza etapas, subelementos ou pontos.", stages.saturating_mul(reported_per_stage))));
    }
    let output = estimated_output_bytes(input, model);
    if output > MAX_RESULT_BYTES {
        out.push(diag(Severity::Error, "nonlinear_output_limit_exceeded", format!("A resposta estimada tem cerca de {output} bytes, acima do teto de {MAX_RESULT_BYTES} bytes da saída do processo isolado; reduza passos, etapas, subelementos ou pontos relatados.")));
    }
    let memory = estimated_memory_bytes(input, model);
    if memory > input.settings.max_memory_bytes {
        out.push(diag(Severity::Error, "memory_limit_exceeded", format!("A análise e a sua reconferência exigiriam cerca de {memory} bytes, acima do limite de {} bytes; nada foi alocado.", input.settings.max_memory_bytes)));
    }
    if state_points(model) > MAX_STATE_POINTS {
        out.push(diag(Severity::Error, "nonlinear_state_limit_exceeded", format!("{} pontos materiais (fibras × pontos de integração × subelementos), acima do limite de {MAX_STATE_POINTS}.", state_points(model))));
    }
    let members: BTreeMap<&str, &Member> =
        input.members.iter().map(|m| (m.id.as_str(), m)).collect();
    let mut seen = BTreeSet::new();
    for nm in &model.members {
        let located = |code: &str, message: String| Diagnostic {
            member: Some(nm.member.clone()),
            ..error(code, message)
        };
        if !seen.insert(nm.member.as_str()) {
            out.push(located(
                "duplicate_nonlinear_member",
                format!("Barra '{}' declarada não linear duas vezes.", nm.member),
            ));
        }
        let Some(member) = members.get(nm.member.as_str()) else {
            out.push(located(
                "unknown_member",
                format!("Barra não linear '{}' inexistente.", nm.member),
            ));
            continue;
        };
        let Some(section) = sections.get(nm.section.as_str()) else {
            out.push(located(
                "unknown_fiber_section",
                format!(
                    "Barra '{}': seção de fibras '{}' inexistente.",
                    nm.member, nm.section
                ),
            ));
            continue;
        };
        let truss = member.behavior == MemberBehavior::Truss;
        let released = member
            .releases
            .iter()
            .flatten()
            .any(|c| *c != EndCondition::Continuous);
        let errors = prumo_mechanics::limits::fiber_member_errors(
            truss,
            nm.elements,
            nm.integration_points,
            released,
        );
        let invalid = errors
            .iter()
            .any(|(code, _)| *code == "invalid_nonlinear_discretization");
        for (code, message) in errors {
            out.push(located(code, format!("Barra '{}': {message}", nm.member)));
        }
        if invalid {
            continue;
        }
        if member.formulation != Formulation::EulerBernoulli {
            out.push(located("nonlinear_member_requires_euler_bernoulli", format!("Barra '{}': o elemento de fibras é de Euler-Bernoulli; Timoshenko não linear ainda não existe.", nm.member)));
        }
        if !matches!(member.section, SectionDefinition::Constant { .. }) {
            out.push(located(
                "nonlinear_variable_section_pending",
                format!(
                    "Barra '{}': seção variável com fibras ainda não é suportada.",
                    nm.member
                ),
            ));
        }
        if let Some((a, b)) = flexible_length(input, member) {
            let length = (b - a).norm() / f64::from(nm.elements);
            let h = crack_band_length(length);
            for law_id in snap_back_laws(model, &laws, section, h) {
                out.push(located("crack_band_snap_back", format!("Barra '{}': com subelementos de {length:.4} m, a energia de fratura da lei '{law_id}' é menor que a elástica do ponto (h = {h:.4} m): a regularização exigiria ramo com retorno. Refine a malha ou revise Gf.", nm.member)));
            }
        }
    }
    let supports: BTreeMap<&str, &Support> = input
        .supports
        .iter()
        .map(|s| (s.node.as_str(), s))
        .collect();
    let nodes: BTreeSet<&str> = input.nodes.iter().map(|n| n.id.as_str()).collect();
    let mut spring_ids = BTreeSet::new();
    let mut spring_dofs = BTreeSet::new();
    for spring in &model.springs {
        let located = |code: &str, message: String| Diagnostic {
            node: Some(spring.node.clone()),
            dof: DOF_LABELS.get(spring.dof).map(|d| (*d).to_owned()),
            ..error(code, message)
        };
        if !spring_ids.insert(spring.id.as_str())
            || !spring_dofs.insert((spring.node.as_str(), spring.dof))
        {
            out.push(located(
                "duplicate_nonlinear_spring",
                format!("Mola '{}' repetida ou segundo grau igual.", spring.id),
            ));
        }
        if !nodes.contains(spring.node.as_str()) || spring.dof > 5 {
            out.push(located(
                "invalid_nonlinear_spring",
                format!("Mola '{}': nó inexistente ou grau fora de 0..5.", spring.id),
            ));
            continue;
        }
        match laws.get(spring.law.as_str()) {
            None => out.push(located(
                "unknown_law",
                format!("Mola '{}': lei '{}' inexistente.", spring.id, spring.law),
            )),
            Some(&i) => {
                let expected = if spring.dof < 3 {
                    LawQuantity::ForceDisplacement
                } else {
                    LawQuantity::MomentRotation
                };
                if model.laws[i].quantity != expected {
                    out.push(located(
                        "law_quantity_mismatch",
                        format!(
                            "Mola '{}': o grau {} exige lei {}.",
                            spring.id,
                            DOF_LABELS[spring.dof],
                            if spring.dof < 3 {
                                "força-deslocamento"
                            } else {
                                "momento-rotação"
                            }
                        ),
                    ));
                }
            }
        }
        if let Some(support) = supports.get(spring.node.as_str()) {
            if support.axes.is_some() {
                out.push(located("nonlinear_spring_on_rotated_support", format!("Mola '{}': o nó tem apoio em eixos girados; a mola não linear atua nos eixos globais.", spring.id)));
            }
            if support.conditions[spring.dof] != SupportCondition::Free {
                out.push(located("nonlinear_spring_on_restrained_dof", format!("Mola '{}': o grau já tem apoio fixo ou mola linear; declare-o livre no apoio.", spring.id)));
            }
        }
    }
    let cases: BTreeSet<&str> = input.load_cases.iter().map(|c| c.id.as_str()).collect();
    let mut path_ids = BTreeSet::new();
    let mut total_increments = 0_u64;
    for path in &model.paths {
        if !path_ids.insert(path.id.as_str()) || path.id.trim().is_empty() || path.id.contains('/')
        {
            out.push(error(
                "invalid_load_path",
                format!("Caminho '{}' repetido, vazio ou com '/'.", path.id),
            ));
        }
        if path.stages.is_empty() || path.stages.len() > MAX_STAGES {
            out.push(error(
                "invalid_load_path",
                format!("Caminho '{}': 1 a {MAX_STAGES} etapas.", path.id),
            ));
        }
        let mut stage_ids = BTreeSet::new();
        for stage in &path.stages {
            if !stage_ids.insert(stage.id.as_str()) || stage.id.trim().is_empty() {
                out.push(error(
                    "invalid_load_stage",
                    format!(
                        "Caminho '{}': etapa '{}' repetida ou vazia.",
                        path.id, stage.id
                    ),
                ));
            }
            if stage.increments == 0 || stage.increments > c.max_steps {
                out.push(error(
                    "invalid_load_stage",
                    format!("Etapa '{}': 1 a {} incrementos.", stage.id, c.max_steps),
                ));
            }
            total_increments += u64::from(stage.increments);
            for f in &stage.loads {
                if !cases.contains(f.case.as_str())
                    || !f.factor.is_finite()
                    || f.factor.abs() > 1.0e6
                {
                    out.push(error(
                        "invalid_load_stage",
                        format!(
                            "Etapa '{}': caso '{}' inexistente ou fator inválido.",
                            stage.id, f.case
                        ),
                    ));
                }
            }
            if let StageControl::Displacement { node, dof, target } = &stage.control {
                if !nodes.contains(node.as_str())
                    || *dof > 5
                    || !target.is_finite()
                    || target.abs() > 1.0e3
                {
                    out.push(error(
                        "invalid_displacement_control",
                        format!("Etapa '{}': nó, grau (0..5) ou alvo inválido.", stage.id),
                    ));
                }
                if stage.loads.iter().all(|f| f.factor == 0.0) {
                    out.push(error("invalid_displacement_control", format!("Etapa '{}': controle de deslocamento exige um padrão de carga não nulo.", stage.id)));
                }
            }
        }
    }
    if total_increments > u64::from(c.max_steps) * model.paths.len().max(1) as u64 {
        out.push(error(
            "invalid_load_stage",
            "A soma dos incrementos excede o limite de passos.".into(),
        ));
    }
    let discrete = input.nodes.len() as u64 + interior_nodes(input) as u64;
    let history = u64::from(c.max_steps)
        .saturating_mul(model.paths.len() as u64)
        .saturating_mul(6)
        .saturating_mul(discrete);
    if history > c.max_history_values {
        out.push(error("nonlinear_history_limit_exceeded", format!("O histórico pode chegar a {history} valores (passos × 6 × nós), acima do limite declarado de {}; reduza passos ou caminhos.", c.max_history_values)));
    }
    let mut study_ids = BTreeSet::new();
    for study in &model.section_studies {
        if !study_ids.insert(study.id.as_str())
            || !sections.contains_key(study.section.as_str())
            || study.curvatures_per_m.is_empty()
            || study.curvatures_per_m.len() > fiber::MAX_STUDY_POINTS
            || study.curvatures_per_m.len() > c.max_steps as usize
            || study
                .curvatures_per_m
                .iter()
                .any(|k| !k.is_finite() || k.abs() > 1.0e3)
            || !study.axial_force_n.is_finite()
            || !(study.characteristic_length_m.is_finite() && study.characteristic_length_m > 0.0)
            || !(study.tolerance.is_finite()
                && study.tolerance > 0.0
                && study.tolerance <= super::contract::MAX_FORCE_TOLERANCE)
        {
            out.push(error("invalid_section_study", format!("Estudo de seção '{}': seção existente, 1 a {} curvaturas finitas (e no máximo `max_steps`), força normal finita, comprimento característico positivo e tolerância em (0, 1e-6].", study.id, fiber::MAX_STUDY_POINTS)));
        }
        // Monotonic curvature only: a reversal would make the diagram depend
        // on the history of laws with memory and is not a study result.
        let mut direction = 0.0_f64;
        let mut previous = 0.0_f64;
        for k in &study.curvatures_per_m {
            let step = k - previous;
            if step != 0.0 {
                if direction != 0.0 && step.signum() != direction {
                    out.push(error("section_study_reversal_unsupported", format!("Estudo de seção '{}': as curvaturas devem crescer em módulo, num só sentido a partir de zero; ciclos e inversões não são estudos de seção.", study.id)));
                    break;
                }
                direction = step.signum();
            }
            previous = *k;
        }
        // The same crack-band check as the members, with the declared length.
        if let Some(section) = sections.get(study.section.as_str()) {
            for law_id in snap_back_laws(model, &laws, section, study.characteristic_length_m) {
                out.push(error("crack_band_snap_back", format!("Estudo de seção '{}': com h = {} m, a energia de fratura da lei '{law_id}' é menor que a elástica: a regularização exigiria ramo com retorno.", study.id, study.characteristic_length_m)));
            }
        }
    }
    if model.paths.is_empty() && model.section_studies.is_empty() {
        out.push(error(
            "nonlinear_without_path",
            "Declare ao menos um caminho de carga ou um estudo de seção.".into(),
        ));
    }
    out
}

pub(crate) fn flexible_length(
    input: &AnalysisInput,
    member: &Member,
) -> Option<(Vector3<f64>, Vector3<f64>)> {
    let find = |id: &str| {
        input
            .nodes
            .iter()
            .find(|n| n.id == id)
            .map(|n| Vector3::from(n.position_m))
    };
    Some((
        find(&member.start_node)? + Vector3::from(member.offsets_m[0]),
        find(&member.end_node)? + Vector3::from(member.offsets_m[1]),
    ))
}

// ------------------------------------------------------------ discrete model ---

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Slot {
    Inactive,
    Free(usize),
    Prescribed(usize),
}

pub(crate) struct FiberElement {
    pub(crate) member: usize,
    pub(crate) nodes: [usize; 2],
    pub(crate) length: f64,
    /// Global node dofs → local flexible-end dofs.
    pub(crate) transformation: Matrix12,
    pub(crate) truss: bool,
    pub(crate) section: usize,
    pub(crate) gauss: Vec<(f64, f64)>,
    pub(crate) gj: f64,
    /// Offset of the first material point in the state vector.
    pub(crate) state_offset: usize,
    pub(crate) x0: f64,
}

pub(crate) struct LinearElement {
    pub(crate) bar: AssembledBar,
    pub(crate) k: DMatrix<f64>,
}

pub(crate) enum MemberKind {
    Linear(usize),
    Fiber(Vec<usize>),
}

pub(crate) struct MemberMap {
    pub(crate) id: String,
    pub(crate) length: f64,
    pub(crate) kind: MemberKind,
    pub(crate) truss: bool,
}

pub(crate) struct Model {
    pub(crate) labels: Vec<String>,
    pub(crate) positions: Vec<Vector3<f64>>,
    pub(crate) user_nodes: usize,
    pub(crate) frames: Vec<Matrix3<f64>>,
    pub(crate) slots: Vec<[Slot; 6]>,
    pub(crate) free: usize,
    pub(crate) prescribed: usize,
    pub(crate) linear: Vec<LinearElement>,
    pub(crate) fiber: Vec<FiberElement>,
    pub(crate) sections: Vec<Vec<Fiber>>,
    pub(crate) section_ids: Vec<String>,
    pub(crate) springs: Vec<(usize, usize, usize)>,
    /// Linear support springs (node, dof in node frame, stiffness).
    pub(crate) support_springs: Vec<(usize, usize, f64)>,
    pub(crate) members: Vec<MemberMap>,
    pub(crate) state_points: usize,
    pub(crate) node_index: BTreeMap<String, usize>,
    pub(crate) supported: Vec<bool>,
}

pub(crate) fn build(
    input: &AnalysisInput,
    model: &PhysicalModel,
    out: &mut Vec<Diagnostic>,
) -> Option<Model> {
    let node_index: BTreeMap<String, usize> = input
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.clone(), i))
        .collect();
    let mut positions: Vec<Vector3<f64>> = input
        .nodes
        .iter()
        .map(|n| Vector3::from(n.position_m))
        .collect();
    let mut labels: Vec<String> = input.nodes.iter().map(|n| n.id.clone()).collect();
    let user_nodes = positions.len();
    let laws: BTreeMap<&str, usize> = model
        .laws
        .iter()
        .enumerate()
        .map(|(i, l)| (l.id.as_str(), i))
        .collect();
    let section_index: BTreeMap<&str, usize> = model
        .sections
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id.as_str(), i))
        .collect();
    let sections: Vec<Vec<Fiber>> = model.sections.iter().map(|s| s.fibers(&laws)).collect();
    let nonlinear: BTreeMap<&str, &NonlinearMember> = model
        .members
        .iter()
        .map(|m| (m.member.as_str(), m))
        .collect();
    let mut linear = Vec::new();
    let mut fiber_elements = Vec::new();
    let mut members = Vec::new();
    let mut state_offset = 0;
    for (mi, member) in input.members.iter().enumerate() {
        let (i, j) = (node_index[&member.start_node], node_index[&member.end_node]);
        let a = positions[i] + Vector3::from(member.offsets_m[0]);
        let b = positions[j] + Vector3::from(member.offsets_m[1]);
        let length = (b - a).norm();
        let x = (b - a) / length;
        let y = Vector3::from(member.local_y);
        let z = x.cross(&y);
        let rotation = Matrix3::from_rows(&[x.transpose(), y.transpose(), z.transpose()]);
        let truss = member.behavior == MemberBehavior::Truss;
        let kind = if truss { Kind::Truss } else { Kind::Frame };
        let SectionDefinition::Constant { properties } = &member.section else {
            out.push(Diagnostic {
                member: Some(member.id.clone()),
                ..error("nonlinear_variable_section_pending", format!("Barra '{}': seção variável ainda não é suportada pela análise não linear física.", member.id))
            });
            return None;
        };
        let timoshenko = member.formulation == Formulation::Timoshenko;
        let props = Props {
            e: member.material.elastic_modulus_pa,
            g: member.material.shear_modulus_pa,
            area: properties.area_m2,
            iy: properties.iy_m4,
            iz: properties.iz_m4,
            j: properties.torsion_j_m4,
            shear_y: properties.shear_area_y_m2.filter(|_| timoshenko),
            shear_z: properties.shear_area_z_m2.filter(|_| timoshenko),
        };
        let map_end = |c: &EndCondition| match c {
            EndCondition::Continuous => End::Continuous,
            EndCondition::Released => End::Released,
            EndCondition::Spring { stiffness_si } => End::Spring(*stiffness_si),
        };
        match nonlinear.get(member.id.as_str()) {
            None => {
                let bar = BarSegment {
                    label: member.id.clone(),
                    nodes: [i, j],
                    kind,
                    props,
                    length,
                    rotation,
                    offsets: [
                        Vector3::from(member.offsets_m[0]),
                        Vector3::from(member.offsets_m[1]),
                    ],
                    ends: [
                        member.releases[0].map(|c| map_end(&c)),
                        member.releases[1].map(|c| map_end(&c)),
                    ],
                    loads: vec![Vec::new()],
                };
                match AssembledBar::new(bar) {
                    Ok(bar) => {
                        use crate::element::Element;
                        let k = bar.stiffness();
                        members.push(MemberMap {
                            id: member.id.clone(),
                            length,
                            kind: MemberKind::Linear(linear.len()),
                            truss,
                        });
                        linear.push(LinearElement { bar, k });
                    }
                    Err(e) => {
                        out.push(Diagnostic {
                            member: Some(member.id.clone()),
                            ..error("member_mechanism", e.0)
                        });
                        return None;
                    }
                }
            }
            Some(nm) => {
                let count = nm.elements as usize;
                let section = section_index[nm.section.as_str()];
                let mut chain = vec![i];
                for k in 1..count {
                    positions.push(a + (b - a) * (k as f64 / count as f64));
                    labels.push(format!("{}#{k}", member.id));
                    chain.push(positions.len() - 1);
                }
                chain.push(j);
                let mut ids = Vec::new();
                for k in 0..count {
                    let x0 = length * k as f64 / count as f64;
                    let x1 = if k + 1 == count {
                        length
                    } else {
                        length * (k + 1) as f64 / count as f64
                    };
                    let offsets = [
                        if k == 0 {
                            Vector3::from(member.offsets_m[0])
                        } else {
                            Vector3::zeros()
                        },
                        if k + 1 == count {
                            Vector3::from(member.offsets_m[1])
                        } else {
                            Vector3::zeros()
                        },
                    ];
                    let segment = BarSegment {
                        label: member.id.clone(),
                        nodes: [chain[k], chain[k + 1]],
                        kind,
                        props,
                        length: x1 - x0,
                        rotation,
                        offsets,
                        ends: [[End::Continuous; 6]; 2],
                        loads: vec![Vec::new()],
                    };
                    let points = gauss(nm.integration_points);
                    ids.push(fiber_elements.len());
                    fiber_elements.push(FiberElement {
                        member: mi,
                        nodes: segment.nodes,
                        length: x1 - x0,
                        transformation: segment.transformation(),
                        truss,
                        section,
                        gj: props.g * props.j,
                        state_offset,
                        x0,
                        gauss: points.clone(),
                    });
                    state_offset += points.len() * sections[section].len();
                }
                members.push(MemberMap {
                    id: member.id.clone(),
                    length,
                    kind: MemberKind::Fiber(ids),
                    truss,
                });
            }
        }
    }
    let node_count = positions.len();
    let mut frames = vec![Matrix3::identity(); node_count];
    let mut conditions = vec![[SupportCondition::Free; 6]; node_count];
    let mut supported = vec![false; node_count];
    for support in &input.supports {
        let i = node_index[&support.node];
        if let Some(rows) = &support.axes {
            frames[i] = Matrix3::from_rows(&[
                Vector3::from(rows[0]).transpose(),
                Vector3::from(rows[1]).transpose(),
                Vector3::from(rows[2]).transpose(),
            ]);
        }
        conditions[i] = support.conditions;
        supported[i] = true;
    }
    let springs: Vec<(usize, usize, usize)> = model
        .springs
        .iter()
        .map(|s| {
            let n = node_index[&s.node];
            supported[n] = true;
            (n, s.dof, laws[s.law.as_str()])
        })
        .collect();
    // Active groups: coupled by an element, a linear spring or a nonlinear spring.
    let mut active = vec![[false; 2]; node_count];
    for e in &linear {
        for (node, coupling) in e.bar.bar.nodes.iter().zip(e.bar.bar.segment_coupling()) {
            active[*node][0] |= coupling[0];
            active[*node][1] |= coupling[1];
        }
    }
    for e in &fiber_elements {
        for node in e.nodes {
            active[node][0] = true;
            active[node][1] |= !e.truss;
        }
    }
    let mut support_springs = Vec::new();
    for (i, condition) in conditions.iter().enumerate() {
        for (dof, c) in condition.iter().enumerate() {
            if let SupportCondition::Spring { stiffness_si } = c {
                active[i][dof / 3] = true;
                support_springs.push((i, dof, *stiffness_si));
            }
        }
    }
    for &(n, dof, _) in &springs {
        active[n][dof / 3] = true;
    }
    let mut slots = vec![[Slot::Inactive; 6]; node_count];
    let (mut free, mut prescribed) = (0, 0);
    for i in 0..node_count {
        for dof in 0..6 {
            if !active[i][dof / 3] {
                continue;
            }
            slots[i][dof] = if conditions[i][dof] == SupportCondition::Fixed {
                prescribed += 1;
                Slot::Prescribed(prescribed - 1)
            } else {
                free += 1;
                Slot::Free(free - 1)
            };
        }
    }
    if free > input.settings.max_dofs {
        out.push(error(
            "dof_limit_exceeded",
            format!(
                "{free} graus livres, acima do limite de {}.",
                input.settings.max_dofs
            ),
        ));
        return None;
    }
    Some(Model {
        labels,
        positions,
        user_nodes,
        frames,
        slots,
        free,
        prescribed,
        linear,
        fiber: fiber_elements,
        sections,
        section_ids: model.sections.iter().map(|s| s.id.clone()).collect(),
        springs,
        support_springs,
        members,
        state_points: state_offset,
        node_index,
        supported,
    })
}

// --------------------------------------------------------- state evaluation ---

#[derive(Clone)]
pub(crate) struct State {
    pub(crate) points: Vec<LawState>,
    pub(crate) springs: Vec<LawState>,
}

pub(crate) struct Evaluation {
    /// Internal forces on all node dofs, node frames (6 per node).
    pub(crate) internal: Vec<f64>,
    pub(crate) tangent: Option<SymmetricTriplets>,
    pub(crate) state: State,
    pub(crate) inelastic: usize,
    pub(crate) outside: usize,
    /// Fibers and springs on a descending branch and fully released ones
    /// (limit-point sampling, review N5).
    pub(crate) branches: (usize, usize),
    /// Local end forces of each fiber element (forces nodes exert on it).
    pub(crate) fiber_forces: Vec<Vector12>,
    /// Section results per fiber element and integration point.
    pub(crate) sections: Vec<Vec<IntegrationPointResult>>,
    pub(crate) spring_results: Vec<SpringStateResult>,
    pub(crate) outside_members: BTreeSet<usize>,
    pub(crate) outside_springs: BTreeSet<usize>,
}

pub(crate) fn to_frame(model: &Model, global: &[f64]) -> Vec<f64> {
    let mut out = vec![0.0; global.len()];
    for (i, frame) in model.frames.iter().enumerate() {
        for g in 0..2 {
            let v = frame
                * Vector3::new(
                    global[6 * i + 3 * g],
                    global[6 * i + 3 * g + 1],
                    global[6 * i + 3 * g + 2],
                );
            out[6 * i + 3 * g..6 * i + 3 * g + 3].copy_from_slice(v.as_slice());
        }
    }
    out
}

pub(crate) fn to_global(model: &Model, framed: &[f64]) -> Vec<f64> {
    let mut out = vec![0.0; framed.len()];
    for (i, frame) in model.frames.iter().enumerate() {
        for g in 0..2 {
            let v = frame.transpose()
                * Vector3::new(
                    framed[6 * i + 3 * g],
                    framed[6 * i + 3 * g + 1],
                    framed[6 * i + 3 * g + 2],
                );
            out[6 * i + 3 * g..6 * i + 3 * g + 3].copy_from_slice(v.as_slice());
        }
    }
    out
}

/// 12×12 block-diagonal transformation global → node frames of an element.
pub(crate) fn frame_block(model: &Model, nodes: [usize; 2]) -> Matrix12 {
    let mut t = Matrix12::zeros();
    for (k, n) in nodes.iter().enumerate() {
        for g in 0..2 {
            t.fixed_view_mut::<3, 3>(6 * k + 3 * g, 6 * k + 3 * g)
                .copy_from(&model.frames[*n]);
        }
    }
    t
}

pub(crate) fn element_vector(u: &[f64], nodes: [usize; 2]) -> Vector12 {
    let mut v = Vector12::zeros();
    for (k, n) in nodes.iter().enumerate() {
        for d in 0..6 {
            v[6 * k + d] = u[6 * n + d];
        }
    }
    v
}

pub(crate) fn b_matrix(length: f64, s: f64) -> SMatrix<f64, 3, 12> {
    let l = length;
    let mut b = SMatrix::<f64, 3, 12>::zeros();
    b[(0, 0)] = -1.0 / l;
    b[(0, 6)] = 1.0 / l;
    let l2 = l * l;
    // κz = v'': θz = v'.
    b[(1, 1)] = (-6.0 + 12.0 * s) / l2;
    b[(1, 5)] = (-4.0 + 6.0 * s) / l;
    b[(1, 7)] = (6.0 - 12.0 * s) / l2;
    b[(1, 11)] = (-2.0 + 6.0 * s) / l;
    // κy = −w'': θy = −w'.
    b[(2, 2)] = (6.0 - 12.0 * s) / l2;
    b[(2, 4)] = (-4.0 + 6.0 * s) / l;
    b[(2, 8)] = (-6.0 + 12.0 * s) / l2;
    b[(2, 10)] = (-2.0 + 6.0 * s) / l;
    b
}

pub(crate) fn evaluate(
    model: &Model,
    laws: &[UniaxialLaw],
    committed: &State,
    u_frame: &[f64],
    with_tangent: bool,
    with_sections: bool,
) -> Evaluation {
    let n = model.positions.len();
    let mut internal = vec![0.0; 6 * n];
    let mut tangent = with_tangent.then(|| SymmetricTriplets::new(model.free));
    // Without tangent and section results the trial state is not needed
    // (limit-point sampling, review N5/N3b): the material points are not
    // copied. Forces are the same either way.
    let keep_state = with_tangent || with_sections;
    let mut state = State {
        points: if keep_state {
            committed.points.clone()
        } else {
            Vec::new()
        },
        springs: committed.springs.clone(),
    };
    let (mut inelastic, mut outside) = (0, 0);
    let mut branches = (0, 0);
    let mut outside_members = BTreeSet::new();
    let mut outside_springs = BTreeSet::new();
    let scatter = |nodes: [usize; 2],
                   f: &DVector<f64>,
                   k: Option<&DMatrix<f64>>,
                   internal: &mut Vec<f64>,
                   tangent: &mut Option<SymmetricTriplets>| {
        for (a, na) in nodes.iter().enumerate() {
            for da in 0..6 {
                internal[6 * na + da] += f[6 * a + da];
            }
        }
        if let (Some(k), Some(t)) = (k, tangent.as_mut()) {
            for (a, na) in nodes.iter().enumerate() {
                for da in 0..6 {
                    let Slot::Free(r) = model.slots[*na][da] else {
                        continue;
                    };
                    for (b, nb) in nodes.iter().enumerate() {
                        for db in 0..6 {
                            let Slot::Free(c) = model.slots[*nb][db] else {
                                continue;
                            };
                            if r <= c {
                                t.add_upper(r, c, k[(6 * a + da, 6 * b + db)]);
                            }
                        }
                    }
                }
            }
        }
    };
    for e in &model.linear {
        let nodes = e.bar.bar.nodes;
        let fb = frame_block(model, nodes);
        let ue = fb.transpose() * element_vector(u_frame, nodes);
        let ug = DVector::from_column_slice(ue.as_slice());
        let fg = &e.k * ug;
        let fbd = DMatrix::from_column_slice(12, 12, fb.as_slice());
        let f = &fbd * fg;
        let k = with_tangent.then(|| &fbd * &e.k * fbd.transpose());
        scatter(nodes, &f, k.as_ref(), &mut internal, &mut tangent);
    }
    let mut fiber_forces = Vec::with_capacity(model.fiber.len());
    let mut sections = Vec::new();
    for (ei, e) in model.fiber.iter().enumerate() {
        let fb = frame_block(model, e.nodes);
        let ug = fb.transpose() * element_vector(u_frame, e.nodes);
        let d = e.transformation * ug;
        let fibers = &model.sections[e.section];
        let mut f = Vector12::zeros();
        let mut k = Matrix12::zeros();
        let mut points = Vec::new();
        for (ip, &(s, w)) in e.gauss.iter().enumerate() {
            let b = b_matrix(e.length, s);
            let mut strains = b * d;
            if e.truss {
                strains[1] = 0.0;
                strains[2] = 0.0;
            }
            let offset = e.state_offset + ip * fibers.len();
            let range = offset..offset + fibers.len();
            let h = crack_band_length(e.length);
            let r = fiber::respond(fibers, laws, &committed.points[range.clone()], strains, h);
            if keep_state {
                state.points[range].copy_from_slice(&r.states);
            }
            inelastic += r.inelastic_fibers;
            outside += r.outside_fibers;
            branches.0 += r.softening_fibers;
            branches.1 += r.released_fibers;
            if r.outside_fibers > 0 {
                outside_members.insert(e.member);
            }
            let (forces, ks) = if e.truss {
                let mut forces = Vector3::zeros();
                forces[0] = r.forces[0];
                let mut ks = Matrix3::zeros();
                ks[(0, 0)] = r.tangent[(0, 0)];
                (forces, ks)
            } else {
                (r.forces, r.tangent)
            };
            f += b.transpose() * forces * (w * e.length);
            k += b.transpose() * ks * b * (w * e.length);
            if with_sections {
                let initial = fiber::respond(
                    fibers,
                    laws,
                    &vec![LawState::default(); fibers.len()],
                    Vector3::zeros(),
                    h,
                )
                .tangent;
                let ratio = |t: f64, i: f64| if i > 0.0 { t / i } else { 0.0 };
                points.push(IntegrationPointResult {
                    x_m: e.x0 + s * e.length,
                    axial_strain: strains[0],
                    curvature_z_per_m: strains[1],
                    curvature_y_per_m: strains[2],
                    n_n: r.forces[0],
                    mz_nm: if e.truss { 0.0 } else { r.forces[1] },
                    my_nm: if e.truss { 0.0 } else { r.forces[2] },
                    axial_tangent_n: r.tangent[(0, 0)],
                    flexural_tangent_z_nm2: fiber::condensed(&r.tangent, 1),
                    flexural_tangent_y_nm2: fiber::condensed(&r.tangent, 2),
                    section_tangent: [
                        [r.tangent[(0, 0)], r.tangent[(0, 1)], r.tangent[(0, 2)]],
                        [r.tangent[(1, 0)], r.tangent[(1, 1)], r.tangent[(1, 2)]],
                        [r.tangent[(2, 0)], r.tangent[(2, 1)], r.tangent[(2, 2)]],
                    ],
                    flexural_tangent_ratio_z: ratio(
                        fiber::condensed(&r.tangent, 1),
                        fiber::condensed(&initial, 1),
                    ),
                    flexural_tangent_ratio_y: ratio(
                        fiber::condensed(&r.tangent, 2),
                        fiber::condensed(&initial, 2),
                    ),
                    inelastic_fibers: r.inelastic_fibers,
                    outside_domain_fibers: r.outside_fibers,
                });
            }
        }
        if !e.truss {
            let gj = e.gj / e.length;
            let twist = d[9] - d[3];
            f[3] -= gj * twist;
            f[9] += gj * twist;
            k[(3, 3)] += gj;
            k[(9, 9)] += gj;
            k[(3, 9)] -= gj;
            k[(9, 3)] -= gj;
        }
        fiber_forces.push(f);
        let t = fb * e.transformation.transpose();
        let fg = t * f;
        let f_frame = DVector::from_column_slice(fg.as_slice());
        let kd = with_tangent.then(|| {
            let kk = t * k * t.transpose();
            DMatrix::from_column_slice(12, 12, (0.5 * (kk + kk.transpose())).as_slice())
        });
        scatter(e.nodes, &f_frame, kd.as_ref(), &mut internal, &mut tangent);
        if with_sections {
            if sections.len() <= ei {
                sections.resize(ei + 1, Vec::new());
            }
            sections[ei] = points;
        }
    }
    for &(node, dof, stiffness) in &model.support_springs {
        internal[6 * node + dof] += stiffness * u_frame[6 * node + dof];
        if let (Slot::Free(r), Some(t)) = (model.slots[node][dof], tangent.as_mut()) {
            t.add_upper(r, r, stiffness);
        }
    }
    let mut spring_results = Vec::new();
    for (si, &(node, dof, law)) in model.springs.iter().enumerate() {
        // Global axes: the node frame is the identity (rotated supports refused).
        let x = u_frame[6 * node + dof];
        let r = laws[law].model.evaluate(&committed.springs[si], x, 1.0);
        state.springs[si] = r.state;
        internal[6 * node + dof] += r.value;
        inelastic += usize::from(r.inelastic);
        branches.0 += usize::from(r.tangent < 0.0);
        branches.1 += usize::from(x > 0.0 && r.value == 0.0 && r.tangent == 0.0);
        if r.outside_domain {
            outside += 1;
            outside_springs.insert(si);
        }
        if let (Slot::Free(row), Some(t)) = (model.slots[node][dof], tangent.as_mut()) {
            // add_upper skips exact zeros: a disengaged spring adds nothing.
            t.add_upper(row, row, r.tangent);
        }
        spring_results.push(SpringStateResult {
            spring: String::new(),
            deformation_si: x,
            force_on_node_si: -r.value,
            tangent_si: r.tangent,
        });
    }
    Evaluation {
        internal,
        tangent,
        state,
        inelastic,
        outside,
        branches,
        fiber_forces,
        sections,
        spring_results,
        outside_members,
        outside_springs,
    }
}

// ------------------------------------------------------------ load vectors ---

/// External nodal load of Σ factor·case in node frames (6 per node).
pub(crate) fn load_vector(
    model: &Model,
    input: &AnalysisInput,
    factors: &[CaseFactor],
) -> Vec<f64> {
    let mut global = vec![0.0; 6 * model.positions.len()];
    for f in factors {
        let Some(case) = input.load_cases.iter().find(|c| c.id == f.case) else {
            continue;
        };
        for load in &case.loads {
            if let Load::Nodal {
                node,
                force_n,
                moment_nm,
            } = load
            {
                let i = model.node_index[node];
                for d in 0..3 {
                    global[6 * i + d] += f.factor * force_n[d];
                    global[6 * i + 3 + d] += f.factor * moment_nm[d];
                }
            }
        }
    }
    to_frame(model, &global)
}

pub(crate) fn free_part(model: &Model, all: &[f64]) -> Vec<f64> {
    let mut out = vec![0.0; model.free];
    for (i, slots) in model.slots.iter().enumerate() {
        for (d, slot) in slots.iter().enumerate() {
            if let Slot::Free(r) = slot {
                out[*r] = all[6 * i + d];
            }
        }
    }
    out
}

pub(crate) fn active_norm(model: &Model, all: &[f64]) -> f64 {
    let mut m = 0.0_f64;
    for (i, slots) in model.slots.iter().enumerate() {
        for (d, slot) in slots.iter().enumerate() {
            if *slot != Slot::Inactive {
                m = m.max(all[6 * i + d].abs());
            }
        }
    }
    m
}

/// Residual ratio of a state: ‖F − f_int‖∞ over free dofs / load scale.
pub(crate) fn residual(
    model: &Model,
    external: &[f64],
    internal: &[f64],
    peak: f64,
) -> (Vec<f64>, f64) {
    let r: Vec<f64> = free_part(model, external)
        .iter()
        .zip(free_part(model, internal))
        .map(|(f, i)| f - i)
        .collect();
    let scale = active_norm(model, external)
        .max(active_norm(model, internal))
        .max(peak);
    let ratio = if scale > 0.0 {
        norm_inf(&r) / scale
    } else {
        norm_inf(&r)
    };
    (r, ratio)
}

pub(crate) fn expand(model: &Model, free: &[f64]) -> Vec<f64> {
    let mut all = vec![0.0; 6 * model.positions.len()];
    for (i, slots) in model.slots.iter().enumerate() {
        for (d, slot) in slots.iter().enumerate() {
            if let Slot::Free(r) = slot {
                all[6 * i + d] = free[*r];
            }
        }
    }
    all
}

// ------------------------------------------------------------- results -----

pub(crate) fn case_result(
    model: &Model,
    case_id: String,
    u_frame: &[f64],
    eval: &Evaluation,
    external: &[f64],
    tolerance: f64,
    floor: f64,
) -> CaseResult {
    let u = to_global(model, u_frame);
    let displacements = (0..model.user_nodes)
        .map(|i| {
            let active = |g: usize| (0..3).any(|k| model.slots[i][3 * g + k] != Slot::Inactive);
            NodeDisplacement {
                node: model.labels[i].clone(),
                translation_m: active(0).then(|| [u[6 * i], u[6 * i + 1], u[6 * i + 2]]),
                rotation_rad: active(1).then(|| [u[6 * i + 3], u[6 * i + 4], u[6 * i + 5]]),
            }
        })
        .collect();
    let reactions = reactions(model, u_frame, eval, external);
    let members = model
        .members
        .iter()
        .map(|m| member_result(model, m, u_frame, eval))
        .collect();
    let equilibrium = equilibrium(model, external, &reactions, tolerance, floor);
    let r: Vec<f64> = free_part(model, external)
        .iter()
        .zip(free_part(model, &eval.internal))
        .map(|(f, i)| f - i)
        .collect();
    let scale = active_norm(model, external).max(active_norm(model, &eval.internal));
    let free_u = free_part(model, u_frame);
    let external_work = 0.5
        * free_u
            .iter()
            .zip(free_part(model, external))
            .map(|(a, b)| a * b)
            .sum::<f64>();
    CaseResult {
        id: case_id,
        displacements,
        reactions,
        members,
        equilibrium,
        relative_residual: if scale > 0.0 {
            norm_inf(&r) / scale
        } else {
            norm_inf(&r)
        },
        strain_energy_j: None,
        condensed_work_j: None,
        constraint_forces: Vec::new(),
        external_work_j: external_work,
        shells: Vec::new(),
        shell_nodes: Vec::new(),
        shell_regions: Vec::new(),
    }
}

/// Reactions: force the supports and the springs to ground exert on the
/// structure (global axes), at supported nodes and nodes with springs.
pub(crate) fn reactions(
    model: &Model,
    u_frame: &[f64],
    eval: &Evaluation,
    external: &[f64],
) -> Vec<NodeReaction> {
    let mut by_node: BTreeMap<usize, [f64; 6]> = BTreeMap::new();
    for (i, slots) in model.slots.iter().enumerate() {
        for (d, slot) in slots.iter().enumerate() {
            if let Slot::Prescribed(_) = slot {
                by_node.entry(i).or_insert([0.0; 6])[d] +=
                    eval.internal[6 * i + d] - external[6 * i + d];
            }
        }
    }
    for &(node, dof, k) in &model.support_springs {
        by_node.entry(node).or_insert([0.0; 6])[dof] -= k * u_frame[6 * node + dof];
    }
    for (si, &(node, dof, _)) in model.springs.iter().enumerate() {
        by_node.entry(node).or_insert([0.0; 6])[dof] += eval.spring_results[si].force_on_node_si;
    }
    by_node
        .into_iter()
        .filter(|(i, _)| model.supported[*i])
        .map(|(i, r)| {
            let f = model.frames[i].transpose() * Vector3::new(r[0], r[1], r[2]);
            let m = model.frames[i].transpose() * Vector3::new(r[3], r[4], r[5]);
            NodeReaction {
                node: model.labels[i].clone(),
                force_n: [f.x, f.y, f.z],
                moment_nm: [m.x, m.y, m.z],
            }
        })
        .collect()
}

pub(crate) fn stations_from(ends: &[(f64, Vector12)], truss: bool) -> Vec<StationForces> {
    let mut out = Vec::new();
    let station = |x: f64, f: Vector3<f64>, m: Vector3<f64>| StationForces {
        x_m: x,
        n_n: f.x,
        vy_n: if truss { 0.0 } else { f.y },
        vz_n: if truss { 0.0 } else { f.z },
        t_nm: if truss { 0.0 } else { m.x },
        my_nm: if truss { 0.0 } else { m.y },
        mz_nm: if truss { 0.0 } else { m.z },
    };
    for (x0, f) in ends {
        out.push(station(
            *x0,
            -Vector3::new(f[0], f[1], f[2]),
            -Vector3::new(f[3], f[4], f[5]),
        ));
    }
    out
}

pub(crate) fn member_result(
    model: &Model,
    member: &MemberMap,
    u_frame: &[f64],
    eval: &Evaluation,
) -> MemberResult {
    match &member.kind {
        MemberKind::Linear(index) => {
            let e = &model.linear[*index];
            let nodes = e.bar.bar.nodes;
            let fb = frame_block(model, nodes);
            let ug = fb.transpose() * element_vector(u_frame, nodes);
            let local = e
                .bar
                .local_node_displacements(&DVector::from_column_slice(ug.as_slice()));
            let f = e.bar.bar.end_forces(&e.bar.condensed, &local, 0);
            let mut stations = stations_from(&[(0.0, f)], member.truss);
            stations.push(end_station(&f, member.length, member.truss));
            MemberResult {
                member: member.id.clone(),
                flexible_length_m: member.length,
                sub_elements: 1,
                end_forces_local: [
                    std::array::from_fn(|k| f[k]),
                    std::array::from_fn(|k| f[6 + k]),
                ],
                stations,
            }
        }
        MemberKind::Fiber(ids) => {
            let ends: Vec<(f64, Vector12)> = ids
                .iter()
                .map(|i| (model.fiber[*i].x0, eval.fiber_forces[*i]))
                .collect();
            let mut stations = stations_from(&ends, member.truss);
            let last = eval.fiber_forces[*ids.last().unwrap_or(&ids[0])];
            stations.push(end_station(&last, member.length, member.truss));
            let first = eval.fiber_forces[ids[0]];
            MemberResult {
                member: member.id.clone(),
                flexible_length_m: member.length,
                sub_elements: ids.len(),
                end_forces_local: [
                    std::array::from_fn(|k| first[k]),
                    std::array::from_fn(|k| last[6 + k]),
                ],
                stations,
            }
        }
    }
}

pub(crate) fn end_station(f: &Vector12, length: f64, truss: bool) -> StationForces {
    StationForces {
        x_m: length,
        n_n: f[6],
        vy_n: if truss { 0.0 } else { f[7] },
        vz_n: if truss { 0.0 } else { f[8] },
        t_nm: if truss { 0.0 } else { f[9] },
        my_nm: if truss { 0.0 } else { f[10] },
        mz_nm: if truss { 0.0 } else { f[11] },
    }
}

/// Global equilibrium of the applied nodal loads (input) and the reactions.
pub(crate) fn equilibrium(
    model: &Model,
    external_frame: &[f64],
    reactions: &[NodeReaction],
    tolerance: f64,
    floor: f64,
) -> Equilibrium {
    let external = to_global(model, external_frame);
    let mut lo = Vector3::repeat(f64::INFINITY);
    let mut hi = Vector3::repeat(f64::NEG_INFINITY);
    for p in &model.positions[..model.user_nodes] {
        lo = lo.inf(p);
        hi = hi.sup(p);
    }
    let centre = if model.user_nodes > 0 {
        (lo + hi) * 0.5
    } else {
        Vector3::zeros()
    };
    let arm = if model.user_nodes > 0 {
        ((hi - lo) * 0.5).norm().max(1.0)
    } else {
        1.0
    };
    let (mut fa, mut ma) = (Vector3::zeros(), Vector3::zeros());
    let mut scale_f = 0.0_f64;
    let mut scale_m = 0.0_f64;
    for (i, p) in model.positions.iter().enumerate() {
        let f = Vector3::new(external[6 * i], external[6 * i + 1], external[6 * i + 2]);
        let m = Vector3::new(
            external[6 * i + 3],
            external[6 * i + 4],
            external[6 * i + 5],
        );
        fa += f;
        ma += m + (p - centre).cross(&f);
        scale_f += f.norm();
        scale_m += m.norm() + f.norm() * arm;
    }
    let (mut fr, mut mr) = (Vector3::zeros(), Vector3::zeros());
    for r in reactions {
        let p = model.positions[model.node_index[&r.node]];
        let f = Vector3::from(r.force_n);
        let m = Vector3::from(r.moment_nm);
        fr += f;
        mr += m + (p - centre).cross(&f);
        scale_f += f.norm();
        scale_m += m.norm() + f.norm() * arm;
    }
    // Floor: the load scale of the Newton residual at that state, so a
    // self-equilibrated state (unloaded with residual stresses) is judged
    // against the forces it carries, not against a vanishing load.
    let rf = fa + fr;
    let rm = ma + mr;
    let ef = rf.norm() / scale_f.max(floor).max(1.0);
    let em = rm.norm() / scale_m.max(floor * arm).max(1.0);
    Equilibrium {
        moment_reference_m: [centre.x, centre.y, centre.z],
        applied_force_n: [fa.x, fa.y, fa.z],
        applied_moment_nm: [ma.x, ma.y, ma.z],
        reaction_force_n: [fr.x, fr.y, fr.z],
        reaction_moment_nm: [mr.x, mr.y, mr.z],
        residual_force_n: [rf.x, rf.y, rf.z],
        residual_moment_nm: [rm.x, rm.y, rm.z],
        relative_force_error: ef,
        relative_moment_error: em,
        tolerance,
        passed: ef <= tolerance && em <= tolerance,
    }
}

/// Relative tolerance of the global equilibrium of a stage (engine and
/// client): the fixed value of the common contract, independent of the
/// number of free degrees and of the convergence tolerances; the solver
/// setting can only make it stricter.
pub fn stage_equilibrium_tolerance(input: &AnalysisInput) -> f64 {
    super::geometric::equilibrium_tolerance(input)
}

// ------------------------------------------------------------------ entry ---

/// Report of a physically nonlinear analysis in the common nonlinear report.
pub(crate) fn physical_report(report: PhysicalReport) -> NonlinearReport {
    NonlinearReport {
        formulation: GeometricFormulation::FirstOrder,
        method: NONLINEAR_METHOD.into(),
        convergence_criteria: CRITERIA.into(),
        domain: HYPOTHESES.iter().map(|h| (*h).into()).collect(),
        segments_per_member: 1,
        cases: Vec::new(),
        physical: Some(report),
    }
}

/// Report of a refused input: what was declared, nothing computed.
pub(crate) fn refused_report(model: &PhysicalModel) -> PhysicalReport {
    PhysicalReport {
        method: NONLINEAR_METHOD.into(),
        hypotheses: HYPOTHESES.iter().map(|h| (*h).into()).collect(),
        laws: Vec::new(),
        members: Vec::new(),
        springs: model.springs.clone(),
        controls: model.controls.clone(),
        discrete_nodes: Vec::new(),
        paths: Vec::new(),
        section_studies: Vec::new(),
        states: Vec::new(),
        superposition_valid: false,
        simplified_coefficients: Vec::new(),
    }
}

pub(crate) fn report_skeleton(model: &PhysicalModel, discrete: &Model) -> PhysicalReport {
    PhysicalReport {
        method: NONLINEAR_METHOD.into(),
        hypotheses: HYPOTHESES.iter().map(|h| (*h).into()).collect(),
        laws: model
            .laws
            .iter()
            .map(|law| LawSummary {
                law: law.clone(),
                path_dependent: law.model.path_dependent(),
                unloading_rule: law.model.unloading_rule().into(),
                initial_modulus_si: law.model.initial_modulus(),
            })
            .collect(),
        members: model
            .members
            .iter()
            .map(|m| {
                let index = discrete
                    .section_ids
                    .iter()
                    .position(|s| *s == m.section)
                    .unwrap_or(0);
                let length = discrete
                    .members
                    .iter()
                    .find(|x| x.id == m.member)
                    .map_or(0.0, |x| x.length / f64::from(m.elements));
                NonlinearMemberSummary {
                    member: m.member.clone(),
                    section: m.section.clone(),
                    element: "bar.fiber.displacement_based.euler_bernoulli.v1".into(),
                    elements: m.elements,
                    integration: "Gauss-Legendre".into(),
                    integration_points: m.integration_points,
                    fibers: discrete.sections.get(index).map_or(0, Vec::len),
                    characteristic_lengths_m: gauss(m.integration_points)
                        .iter()
                        .map(|_| crack_band_length(length))
                        .collect(),
                }
            })
            .collect(),
        springs: model.springs.clone(),
        controls: model.controls.clone(),
        discrete_nodes: discrete.labels.clone(),
        paths: Vec::new(),
        section_studies: Vec::new(),
        states: Vec::new(),
        superposition_valid: false,
        simplified_coefficients: Vec::new(),
    }
}

pub(crate) fn section_studies(nl: &PhysicalModel, cancel: &AtomicBool) -> Vec<SectionStudyResult> {
    let laws: BTreeMap<&str, usize> = nl
        .laws
        .iter()
        .enumerate()
        .map(|(i, l)| (l.id.as_str(), i))
        .collect();
    nl.section_studies
        .iter()
        .filter_map(|study| {
            let section = nl.sections.iter().find(|s| s.id == study.section)?;
            let fibers = section.fibers(&laws);
            Some(fiber::moment_curvature_with(
                study, &fibers, &nl.laws, cancel,
            ))
        })
        .collect()
}

/// Runs the nonlinear analysis of `input` (which must carry `nonlinear`).
pub(crate) fn analyse_nonlinear(
    input: &AnalysisInput,
    cancel: &AtomicBool,
    result: &mut AnalysisResult,
) {
    let Some(nl) = &input.physical else {
        return;
    };
    let mut diagnostics = validate(input);
    diagnostics.extend(validate_physical(input, nl));
    if diagnostics.iter().any(|d| d.severity == Severity::Error) {
        let limit = diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error && d.code.ends_with("limit_exceeded"));
        diagnostics.sort_by_key(|d| d.severity);
        result.diagnostics = diagnostics;
        result.status = if limit {
            AnalysisStatus::LimitExceeded
        } else {
            AnalysisStatus::Refused
        };
        result.nonlinear = Some(physical_report(refused_report(nl)));
        return;
    }
    let Some(model) = build(input, nl, &mut diagnostics) else {
        diagnostics.sort_by_key(|d| d.severity);
        result.diagnostics = diagnostics;
        result.status = AnalysisStatus::Refused;
        result.nonlinear = Some(physical_report(refused_report(nl)));
        return;
    };
    result.dofs = DofSummary {
        nodes: model.user_nodes,
        internal_nodes: model.positions.len() - model.user_nodes,
        elements: model.linear.len() + model.fiber.len(),
        free: model.free,
        prescribed: model.prescribed,
        inactive_eliminated: model
            .slots
            .iter()
            .flatten()
            .filter(|s| **s == Slot::Inactive)
            .count(),
        profile_entries: 0,
        estimated_memory_bytes: 0,
    };
    let mut report = report_skeleton(nl, &model);
    report.section_studies = section_studies(nl, cancel);
    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        diagnostics.sort_by_key(|d| d.severity);
        result.diagnostics = diagnostics;
        result.status = AnalysisStatus::Cancelled;
        result.nonlinear = Some(physical_report(report));
        return;
    }
    // N2: a point whose normal force does not determine ε0 (plateau) is not
    // a result; the analysis is not approved.
    let mut not_unique = false;
    for study in &report.section_studies {
        if study.stopped.as_deref() == Some(fiber::STOP_NOT_UNIQUE) {
            not_unique = true;
            diagnostics.push(error("section_study_not_unique", format!("Estudo de seção '{}': na curvatura seguinte a força normal não determina a deformação axial (dN/dε0 não positiva, patamar das leis); o ponto dependeria do valor inicial. Nada é aprovado.", study.id)));
        } else if !study.complete {
            diagnostics.push(diag(Severity::Warning, "section_study_incomplete", format!("Estudo de seção '{}': há pontos sem convergência da força normal ou fora do domínio das leis; o diagrama termina no último ponto válido.", study.id)));
        }
    }
    let order = initial_order(&model, &nl.laws);
    let tolerance = stage_equilibrium_tolerance(input);
    let mut status = if not_unique {
        AnalysisStatus::NotConverged
    } else {
        AnalysisStatus::Solved
    };
    let mut cases = Vec::new();
    let mut states = Vec::new();
    for path in &nl.paths {
        let run = run_path(input, nl, &model, path, &order, tolerance, cancel);
        diagnostics.extend(run.diagnostics);
        if run.report.path_dependent {
            diagnostics.push(diag(Severity::Information, "path_dependent_result", format!("Caminho '{}': leis com memória saíram do regime elástico; o resultado depende da sequência de cargas declarada e não pode ser somado a outros.", path.id)));
        }
        let path_status = match run.report.status {
            PathStatus::Converged | PathStatus::NotRun => AnalysisStatus::Solved,
            PathStatus::NotConverged => AnalysisStatus::NotConverged,
            PathStatus::Unstable => AnalysisStatus::Unstable,
            PathStatus::OutsideDomain => AnalysisStatus::OutsideDomain,
            PathStatus::LimitExceeded => AnalysisStatus::LimitExceeded,
            PathStatus::Cancelled => AnalysisStatus::Cancelled,
        };
        if run.report.status == PathStatus::OutsideDomain
            && let Some(failure) = &run.report.failure
        {
            diagnostics.push(error(
                "law_outside_domain",
                format!("Caminho '{}': {}", path.id, failure.message),
            ));
        }
        if status == AnalysisStatus::Solved {
            status = path_status;
        }
        for (case, state) in run.cases {
            let case_id = case.id.clone();
            if !case.equilibrium.passed && status == AnalysisStatus::Solved {
                diagnostics.push(error(
                    "equilibrium_failed",
                    format!(
                        "Etapa '{case_id}': o equilíbrio global não fecha dentro da tolerância."
                    ),
                ));
                status = AnalysisStatus::NotConverged;
            }
            states.push(state);
            cases.push(case);
        }
        report.paths.push(run.report);
        if status == AnalysisStatus::Cancelled {
            break;
        }
    }
    for path in nl.paths.iter().skip(report.paths.len()) {
        report.paths.push(PathReport {
            id: path.id.clone(),
            status: PathStatus::NotRun,
            path_dependent: false,
            load_reversal: false,
            stages: Vec::new(),
            steps: Vec::new(),
            failure: None,
        });
    }
    report.states = states;
    if status != AnalysisStatus::Solved {
        cases.clear();
        report.states.clear();
    }
    result.cases = cases;
    result.status = status;
    diagnostics.sort_by_key(|d| d.severity);
    result.diagnostics = diagnostics;
    result.nonlinear = Some(physical_report(report));
}

pub(crate) fn case_state(
    nl: &PhysicalModel,
    model: &Model,
    case_id: &str,
    eval: &Evaluation,
) -> CaseState {
    let members = model
        .members
        .iter()
        .filter_map(|m| match &m.kind {
            MemberKind::Fiber(ids) => Some(MemberStateResult {
                member: m.id.clone(),
                points: ids
                    .iter()
                    .flat_map(|i| eval.sections.get(*i).cloned().unwrap_or_default())
                    .collect(),
            }),
            MemberKind::Linear(_) => None,
        })
        .collect();
    let springs = eval
        .spring_results
        .iter()
        .zip(&nl.springs)
        .map(|(r, s)| SpringStateResult {
            spring: s.id.clone(),
            ..r.clone()
        })
        .collect();
    CaseState {
        case_id: case_id.into(),
        members,
        springs,
    }
}
