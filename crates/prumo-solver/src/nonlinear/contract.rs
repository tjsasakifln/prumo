//! Contract of the geometric second-order, stability and state-dependent
//! analysis (PRU-026). SI units, as in [`crate::contract`].
//!
//! The procedure is chosen explicitly (`formulation`); nothing is inferred.
//! Imperfection amplitudes and notional-load ratios are never defaulted: each
//! one carries the source and justification given by the caller, because no
//! standard package is bundled with the engine.
use crate::contract::ModeComponent;
use serde::{Deserialize, Serialize};

pub const MAX_SEGMENTS_PER_MEMBER: u32 = 200;
pub const MAX_LOAD_STEPS: u32 = 1_000;
pub const MAX_ITERATIONS: u32 = 500;
pub const MAX_ACTIVE_SET_ITERATIONS: u32 = 200;
pub const MAX_BUCKLING_MODES: u32 = 20;
pub const MAX_BUCKLING_ITERATIONS: u32 = 2_000;
pub const MAX_IMPERFECTIONS: usize = 1_000;
/// Halvings of a non-converged increment allowed in one load case.
pub const MAX_INCREMENT_CUTS: u32 = 10;
/// Largest local (deformational) rotation accepted by the co-rotational bar.
pub const MAX_LOCAL_ROTATION_RAD: f64 = 0.2;
/// Upper bounds of the convergence tolerances accepted from the caller. A
/// looser value is refused, not clipped.
pub const MAX_FORCE_TOLERANCE: f64 = 1.0e-6;
pub const MAX_DISPLACEMENT_TOLERANCE: f64 = 1.0e-3;
pub const MAX_ENERGY_TOLERANCE: f64 = 1.0e-3;
/// Relative tolerance of the global equilibrium of the analysed
/// configuration, fixed by the engine (engine and client). The solver
/// setting `equilibrium_tolerance` can only make it stricter.
pub const NONLINEAR_EQUILIBRIUM_TOLERANCE: f64 = 1.0e-6;
/// Relative tolerance with which the client compares the declared result
/// with the one it recomputes from the declared state.
pub const CLIENT_COMPARISON_TOLERANCE: f64 = 1.0e-9;

/// Geometric description of the equilibrium.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GeometricFormulation {
    /// Equilibrium on the undeformed geometry. Only the state-dependent
    /// members and supports make it nonlinear.
    FirstOrder,
    /// Linearized second order (small displacements): K + Kg(N), with N
    /// iterated to convergence. Captures P-Δ globally and P-δ with the
    /// declared subdivision of the bars.
    PDelta,
    /// Large displacements and rotations with small strains: co-rotational
    /// bars, incremental-iterative Newton-Raphson under load control.
    Corotational,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BowAxis {
    /// Bow along the member local y axis.
    Y,
    /// Bow along the member local z axis.
    Z,
}

/// Who gives the value and why. Both texts are mandatory and recorded.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ImperfectionOrigin {
    /// Standard, item and edition, or "informado pelo usuário".
    pub source: String,
    pub justification: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
// Externally tagged ({"global_sway": {...}}): with serde_json's
// arbitrary_precision, internally tagged enums cannot hold f64 fields.
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Imperfection {
    /// Initial out-of-plumb: every node is moved by `ratio·(Z − Z_min)` along
    /// the horizontal unit `direction`. Global Z is the vertical axis.
    GlobalSway {
        direction: [f64; 3],
        ratio: f64,
        origin: ImperfectionOrigin,
    },
    /// Initial bow of a frame member: half sine wave of signed amplitude
    /// (m) at mid-length along the local axis. Needs internal nodes.
    MemberBow {
        member: String,
        axis: BowAxis,
        amplitude_m: f64,
        origin: ImperfectionOrigin,
    },
    /// Shape of a buckling mode of the case, computed on the geometry with
    /// the global sway and member bows of the same settings already applied
    /// (the perfect geometry when there are none), scaled so that its largest
    /// nodal translation is `amplitude_m` (signed; the mode is normalized with
    /// its largest node component positive).
    Modal {
        mode: u32,
        amplitude_m: f64,
        origin: ImperfectionOrigin,
    },
    /// Horizontal notional loads: at each node, `ratio` times the downward
    /// (−Z) part of the vertical load of the case at the node (nodal actions
    /// plus equivalent nodal forces of the span loads; never thermal actions,
    /// imposed strains or cable pretension), along `direction`. Combined with
    /// a global sway in the same direction it counts the same imperfection
    /// twice (warning `sway_and_notional_loads`).
    NotionalLoads {
        direction: [f64; 3],
        ratio: f64,
        origin: ImperfectionOrigin,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct BucklingSettings {
    /// Number of positive critical factors requested.
    pub modes: u32,
    pub max_iterations: u32,
    /// Relative change of the requested eigenvalues between iterations.
    pub tolerance: f64,
}

impl Default for BucklingSettings {
    fn default() -> Self {
        Self {
            modes: 4,
            max_iterations: 200,
            tolerance: 1.0e-10,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MonitoredDof {
    pub node: String,
    /// 0..2 translation, 3..5 rotation (global axes).
    pub dof: usize,
}

/// Settings of the nonlinear procedure. All tolerances are fixed before the
/// solution and copied into the result with the rest of the settings.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct NonlinearSettings {
    pub formulation: GeometricFormulation,
    /// Sub-elements per frame member (P-δ and the co-rotational geometry).
    /// Axial-only bars are never subdivided.
    pub segments_per_member: u32,
    /// Equal load increments from 0 to the full case.
    pub load_steps: u32,
    /// Maximum equilibrium iterations per increment (and per active set).
    pub max_iterations: u32,
    /// ‖R‖∞ / max(‖F‖∞, ‖f_int‖∞, reactions) on the free equations; at
    /// most [`MAX_FORCE_TOLERANCE`].
    pub force_tolerance: f64,
    /// ‖Δu‖∞ / ‖u‖∞ of the last iteration; at most
    /// [`MAX_DISPLACEMENT_TOLERANCE`].
    pub displacement_tolerance: f64,
    /// |Δuᵀ R| / |Δu₁ᵀ R₀| (work of the residual); at most
    /// [`MAX_ENERGY_TOLERANCE`].
    pub energy_tolerance: f64,
    /// Maximum changes of the set of active members and supports per increment.
    pub max_active_set_iterations: u32,
    #[serde(default)]
    pub buckling: Option<BucklingSettings>,
    #[serde(default)]
    pub imperfections: Vec<Imperfection>,
    #[serde(default)]
    pub monitor: Option<MonitoredDof>,
}

impl Default for NonlinearSettings {
    fn default() -> Self {
        Self {
            formulation: GeometricFormulation::PDelta,
            segments_per_member: 4,
            load_steps: 1,
            max_iterations: 50,
            force_tolerance: 1.0e-8,
            displacement_tolerance: 1.0e-8,
            energy_tolerance: 1.0e-12,
            max_active_set_iterations: 20,
            buckling: None,
            imperfections: Vec::new(),
            monitor: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NonlinearState {
    Converged,
    /// Iteration or active-set limit reached; nothing is accepted.
    NotConverged,
    /// The tangent stiffness lost positive definiteness while the elastic
    /// stiffness alone is positive definite: limit point, bifurcation or load
    /// above the critical load. Nothing is accepted.
    Unstable,
    /// The elastic stiffness of the active set is singular (mechanism), e.g.
    /// after a slack tie: no stiffness is added.
    Mechanism,
    /// The converged state violates the declared domain of the formulation.
    OutsideDomain,
    Cancelled,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StepRecord {
    pub load_factor: f64,
    pub iterations: u32,
    pub force_residual: f64,
    pub displacement_change: f64,
    pub energy_ratio: f64,
    pub active_set_changes: u32,
    pub converged: bool,
    /// Value of the monitored degree (m or rad) at the end of the increment.
    pub monitored_value: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MemberActivity {
    pub member: String,
    pub behavior: String,
    pub active: bool,
    /// Axial force at the end of the case (N, tension positive); 0 if inactive.
    pub axial_force_n: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SupportActivity {
    pub node: String,
    pub dof: String,
    pub engaged: bool,
    /// Displacement (support axes, m or rad) when released, else 0.
    pub displacement: f64,
    /// Reaction (support axes, N or N·m) when engaged, else 0.
    pub reaction: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AppliedImperfection {
    pub kind: String,
    pub amplitude: f64,
    pub source: String,
    pub justification: String,
    /// Largest nodal offset produced (m); notional loads: total force (N).
    pub largest_effect: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BucklingMode {
    pub index: u32,
    /// λ: the case loads times λ reach the elastic bifurcation.
    pub load_factor: f64,
    /// Number of factors within the relative clustering tolerance.
    pub multiplicity: u32,
    /// Largest normalized components (max translation 1 when present).
    pub shape: Vec<ModeComponent>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BucklingState {
    Converged,
    NotConverged,
    /// No compressed member: no elastic bifurcation under this pattern.
    NoCompression,
    /// The elastic stiffness is singular: no reference state.
    Mechanism,
    /// There is compression, but K − σB stays positive definite up to the
    /// largest searched factor (1e12): no critical factor in range. It is
    /// never reported as `no_compression`.
    NoCriticalFactor,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BucklingReport {
    pub state: BucklingState,
    pub method: String,
    pub iterations: u32,
    /// Positive factors in ascending order.
    pub modes: Vec<BucklingMode>,
    /// Smallest-magnitude negative factor found (buckling under reversed
    /// loads), if any.
    pub negative_factor: Option<f64>,
    /// K + σ·Kg factored with σ just below λ₁ is positive definite, and just
    /// above λ₁ it is not: no smaller positive factor was missed.
    pub sturm_check_passed: bool,
    /// Always false: bending-torsion coupling (lateral-torsional buckling)
    /// is outside the formulation.
    pub lateral_torsional_covered: bool,
    /// The elastic critical factor is a diagnostic tool, never a resistance.
    pub usable_as_resistance: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiscreteNodeState {
    /// Input node id, or `member#k` for internal nodes of subdivided bars.
    pub node: String,
    /// Stress-free geometry analysed (input plus imperfections), m.
    pub initial_position_m: [f64; 3],
    pub translation_m: [f64; 3],
    /// Rotation vector (global axes, rad). Small rotations except in the
    /// co-rotational formulation, where it is the total rotation vector.
    pub rotation_rad: [f64; 3],
    /// Equivalent nodal action applied at full load (global, without
    /// notional loads; includes the equivalent forces of thermal actions,
    /// imposed strains and pretension), N and N·m.
    pub applied_force_n: [f64; 3],
    pub applied_moment_nm: [f64; 3],
    pub notional_force_n: [f64; 3],
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SegmentState {
    pub member: String,
    pub index: u32,
    /// Axial force used in the geometric stiffness (N, tension positive).
    pub axial_force_n: f64,
    /// Unit chord of the analysed (initial) geometry.
    pub axis: [f64; 3],
    /// Translation of the flexible end minus the flexible start (global, m).
    pub chord_translation_m: [f64; 3],
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NonlinearCaseReport {
    pub case: String,
    pub state: NonlinearState,
    pub load_factor_reached: f64,
    pub steps: Vec<StepRecord>,
    pub members: Vec<MemberActivity>,
    pub supports: Vec<SupportActivity>,
    pub imperfections: Vec<AppliedImperfection>,
    pub buckling: Option<BucklingReport>,
    /// Largest translation of the first-order solution of the same case.
    pub first_order_max_translation_m: Option<f64>,
    pub max_translation_m: Option<f64>,
    /// max translation (this formulation) / max translation (first order).
    pub amplification: Option<f64>,
    pub max_local_rotation_rad: Option<f64>,
    /// Σ N·e × Δu over the segments (P-Δ moment, N·m); zero otherwise.
    pub second_order_moment_nm: [f64; 3],
    /// Empty unless converged.
    pub nodes: Vec<DiscreteNodeState>,
    pub segments: Vec<SegmentState>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NonlinearReport {
    pub formulation: GeometricFormulation,
    pub method: String,
    pub convergence_criteria: String,
    /// Declared limits of the formulation.
    pub domain: Vec<String>,
    pub segments_per_member: u32,
    pub cases: Vec<NonlinearCaseReport>,
    /// Physically nonlinear analysis (PRU-027, `AnalysisInput::physical`):
    /// laws, members, springs, load paths, states and section studies. With
    /// it, `formulation` is `first_order` (equilibrium on the undeformed
    /// geometry), `segments_per_member` is 1 (the fiber sub-elements are in
    /// `physical.members`) and `cases` is empty. Absent in PRU-026.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical: Option<super::material::PhysicalReport>,
}
