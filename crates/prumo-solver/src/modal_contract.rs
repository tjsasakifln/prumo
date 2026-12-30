//! Contract of the modal analysis (PRU-028): mass sources with declared
//! origin, settings, natural modes with frequency, units and normalization,
//! modal participation and the mass ledger. SI units, as in
//! [`crate::contract`]: kg, m, s, rad.
//!
//! No mass is inferred. Each source names where its value comes from; the
//! engine bundles no standard value (variable-load mass factors in
//! particular are given and justified by the caller). Tolerances of the
//! eigenvalue procedure are fixed by the engine and copied into the report.
use serde::{Deserialize, Serialize};

pub const MAX_MODAL_MODES: u32 = 100;
pub const MAX_MODAL_ITERATIONS: u32 = 1_000;
pub const MAX_MODAL_SEGMENTS: u32 = 200;
pub const MAX_MASS_SOURCES: usize = 100_000;
/// Largest density accepted (kg/m³); above it the value is a unit error.
pub const MAX_DENSITY_KG_PER_M3: f64 = 1.0e5;
/// Largest nodal mass (kg) or rotational inertia (kg·m²) of one source.
pub const MAX_NODAL_MASS: f64 = 1.0e12;
/// Exported shape entries (modes × discrete nodes) accepted before solving.
pub const MAX_SHAPE_ENTRIES: usize = 1_000_000;
/// Standard gravity (CGPM, 1901): converts gravity loads of a load case
/// into mass (m = W/g). A definition of units, not a standard value of a
/// design code.
pub const STANDARD_GRAVITY_M_PER_S2: f64 = 9.80665;
/// Convergence of the subspace iteration: relative change of each
/// requested eigenvalue between two iterations, a stopping rule; the
/// accuracy is accepted only through the residual, the M-orthonormality and
/// the Sturm count. When the subspace spans every free equation the
/// Rayleigh-Ritz step is exact and the second iteration ends it. Fixed by
/// the engine.
pub const EIGENVALUE_TOLERANCE: f64 = 1.0e-10;
/// ‖Kφ − ω²Mφ‖₂ / ‖Kφ‖₂ of each returned mode (engine and client).
pub const RESIDUAL_TOLERANCE: f64 = 1.0e-6;
/// |φᵢᵀMφⱼ − δᵢⱼ| (engine and client).
pub const ORTHOGONALITY_TOLERANCE: f64 = 1.0e-8;
/// |ω² − φᵀKφ/φᵀMφ| / ω²: declared eigenvalue against the Rayleigh
/// quotient recomputed by the client.
pub const RAYLEIGH_TOLERANCE: f64 = 1.0e-8;
/// Sturm shift σ = ω²_last·(1 + margin): K − σM must have exactly as many
/// negative pivots as modes returned.
pub const STURM_MARGIN: f64 = 1.0e-7;
/// Relative distance under which eigenvalues form one multiple eigenvalue.
/// A cluster is never split: the modes returned complete it.
pub const CLUSTER_TOLERANCE: f64 = 1.0e-6;
/// Relative comparison of masses and participation recomputed by the client.
pub const MASS_COMPARISON_TOLERANCE: f64 = 1.0e-9;
/// Share of the kinetic energy of a mode in a single node above which the
/// mode is reported as local (possibly non-physical).
pub const LOCAL_MODE_SHARE: f64 = 0.9;

/// Who gives a value and why. Both texts are mandatory and recorded.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ValueOrigin {
    pub source: String,
    pub justification: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MassMatrixKind {
    /// Consistent with the element shape functions (Hermite cubics in
    /// bending, linear axially and in torsion, bilinear in shells).
    Consistent,
    /// Half of the bar (and the shape-function share of the shell) at each
    /// node in translation; torsional inertia ρ·Ip·L/2 in bars; no bending
    /// rotational inertia.
    Lumped,
}

/// Element that a density applies to.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum MassTarget {
    Member(String),
    Shell(String),
}

/// Self weight of an element: mass = density × volume of the flexible
/// length (bars) or of the mid-surface times thickness (shells).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DensityMass {
    pub id: String,
    pub target: MassTarget,
    pub density_kg_per_m3: f64,
    pub origin: ValueOrigin,
}

/// Concentrated mass at a node, global axes.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NodalMass {
    pub id: String,
    pub node: String,
    /// Mass along global X, Y, Z (kg). Usually equal.
    pub translational_kg: [f64; 3],
    /// Rotational inertia about global X, Y, Z through the node (kg·m²).
    pub rotational_kg_m2: [f64; 3],
    pub origin: ValueOrigin,
}

/// Nature of the loads of a case converted into mass. It is declared by the
/// caller until the load ledger (PRU-025) carries it with the case.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoadMassNature {
    /// Self weight of the structure: excludes density sources (it would be
    /// counted twice). Factor 1.
    SelfWeight,
    /// Other permanent loads. Factor 1.
    Permanent,
    /// Variable loads: factor in (0, 1] given and justified by the caller.
    Variable,
}

/// Gravity loads of a load case converted into mass m = factor · W / g.
/// Only downward (−Z) nodal forces, uniform global distributed loads and
/// shell tractions are accepted.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LoadCaseMass {
    pub id: String,
    pub case: String,
    pub nature: LoadMassNature,
    pub factor: f64,
    pub origin: ValueOrigin,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct MassModel {
    pub density: Vec<DensityMass>,
    pub nodal: Vec<NodalMass>,
    pub load_cases: Vec<LoadCaseMass>,
}

impl MassModel {
    pub fn sources(&self) -> usize {
        self.density.len() + self.nodal.len() + self.load_cases.len()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    X,
    Y,
    Z,
}

impl Direction {
    pub fn index(self) -> usize {
        match self {
            Direction::X => 0,
            Direction::Y => 1,
            Direction::Z => 2,
        }
    }
}

/// Participation criterion registered with the analysis: the cumulative
/// effective mass of the returned modes must reach `minimum_ratio` of the
/// mobilized mass in each listed direction.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ParticipationCriterion {
    pub directions: Vec<Direction>,
    pub minimum_ratio: f64,
    pub origin: ValueOrigin,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModalSettings {
    /// Lowest modes requested. A multiple eigenvalue is never split: more
    /// modes may be returned to complete it.
    pub modes: u32,
    pub mass_matrix: MassMatrixKind,
    /// Sub-elements per frame member (h-refinement of the modes).
    pub segments_per_member: u32,
    pub max_iterations: u32,
    pub participation: ParticipationCriterion,
    pub mass: MassModel,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModalState {
    Converged,
    NotConverged,
    /// No mass on the free degrees: no finite natural frequency.
    NoMass,
    /// The stiffness is singular (rigid body motion or mechanism): located
    /// in the diagnostics; no zero frequency is produced.
    Mechanism,
    LimitExceeded,
    Cancelled,
    /// Refused before the eigenvalue procedure (input, settings or the
    /// static part of the analysis).
    Refused,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModeNormalization {
    /// φᵀ·M·φ = 1: translations in m/√kg, rotations in rad/√kg.
    Mass,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModalNodeShape {
    /// Input node id, or `member#k` for internal nodes of subdivided bars.
    pub node: String,
    /// Global axes, m/√kg; `None` when the translations are inactive.
    pub translation: Option<[f64; 3]>,
    /// Global axes, rad/√kg; `None` when the rotations are inactive.
    pub rotation: Option<[f64; 3]>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModalMode {
    pub index: u32,
    /// ω² (rad²/s²).
    pub eigenvalue_rad2_per_s2: f64,
    pub angular_frequency_rad_per_s: f64,
    pub frequency_hz: f64,
    pub period_s: f64,
    /// Number of returned eigenvalues within [`CLUSTER_TOLERANCE`].
    pub multiplicity: u32,
    pub normalization: ModeNormalization,
    /// Units of the shape and of the participation factors.
    pub units: String,
    /// Γ_d = φᵀ·M·r_d (√kg) for global X, Y, Z.
    pub participation_factor: [f64; 3],
    /// Γ_d² (kg).
    pub effective_mass_kg: [f64; 3],
    /// Γ_d² / mobilized mass; 0 where nothing is mobilized.
    pub effective_mass_ratio: [f64; 3],
    pub cumulative_ratio: [f64; 3],
    /// ‖Kφ − ω²Mφ‖₂ / ‖Kφ‖₂.
    pub relative_residual: f64,
    /// Node with the largest share of the kinetic energy of the mode.
    pub dominant_node: String,
    pub dominant_share: f64,
    pub shape: Vec<ModalNodeShape>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MassSourceReport {
    pub id: String,
    /// `density`, `nodal` or `load_case`.
    pub kind: String,
    /// Element, node or load case concerned.
    pub target: String,
    /// Translational mass along global X, Y, Z (kg).
    pub mass_kg: [f64; 3],
    /// Nodal rotational inertia about X, Y, Z (kg·m²); zero for other kinds.
    pub rotational_kg_m2: [f64; 3],
    pub source: String,
    pub justification: String,
    /// Density of a `density` source (kg/m³).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub density_kg_per_m3: Option<f64>,
    /// Nature and factor of a `load_case` source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nature: Option<LoadMassNature>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub factor: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MassLedger {
    pub sources: Vec<MassSourceReport>,
    /// Σ of the sources (kg), from the input alone.
    pub total_kg: [f64; 3],
    /// rᵀ·M·r over every active degree (free, restrained and dependent),
    /// before restraints: equals `total_kg` when no mass is lost.
    pub assembled_kg: [f64; 3],
    /// rᵀ·M*·r over the free equations: base of the participation ratios.
    pub mobilized_kg: [f64; 3],
    /// Free equations without mass (infinite frequency, never a mode).
    pub massless_free_equations: usize,
    pub free_equations: usize,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectionParticipation {
    pub direction: Direction,
    pub mobilized_mass_kg: f64,
    pub cumulative_effective_mass_kg: f64,
    /// `None` when the direction mobilizes no mass.
    pub ratio: Option<f64>,
    pub minimum_ratio: f64,
    pub met: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SturmCheck {
    pub shift_rad2_per_s2: f64,
    pub negative_pivots: usize,
    pub modes_returned: usize,
    pub passed: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModalTolerances {
    pub eigenvalue: f64,
    pub residual: f64,
    pub orthogonality: f64,
    pub rayleigh: f64,
    pub sturm_margin: f64,
    pub cluster: f64,
}

impl ModalTolerances {
    pub fn current() -> Self {
        Self {
            eigenvalue: EIGENVALUE_TOLERANCE,
            residual: RESIDUAL_TOLERANCE,
            orthogonality: ORTHOGONALITY_TOLERANCE,
            rayleigh: RAYLEIGH_TOLERANCE,
            sturm_margin: STURM_MARGIN,
            cluster: CLUSTER_TOLERANCE,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModalReport {
    pub state: ModalState,
    pub method: String,
    pub mass_matrix: MassMatrixKind,
    pub segments_per_member: u32,
    /// Declared hypotheses and limits of the formulation.
    pub domain: Vec<String>,
    pub gravity_m_per_s2: f64,
    pub tolerances: ModalTolerances,
    pub requested_modes: u32,
    pub iterations: u32,
    pub subspace_size: u32,
    /// Empty, absent or `None` unless converged.
    pub mass: Option<MassLedger>,
    pub sturm: Option<SturmCheck>,
    pub participation: Vec<DirectionParticipation>,
    pub modes: Vec<ModalMode>,
    /// Converged and every participation criterion met. Even then the modes
    /// are a basis for dynamic analyses, not a design check.
    pub participation_criterion_met: bool,
}
