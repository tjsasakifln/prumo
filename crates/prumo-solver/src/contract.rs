//! Immutable, serializable contract between the product and the linear engine.
//!
//! Every quantity is SI: metre, newton, pascal, radian, kelvin. Field names carry
//! the unit. Identifiers are opaque strings chosen by the caller (the product uses
//! UUIDs) so the engine never depends on the BIM model. Nothing in this module
//! performs a calculation.
use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: u32 = 1;
pub const UNITS: &str = "SI";
pub const MAX_ID_CHARACTERS: usize = 128;
pub const MAX_JUSTIFICATION_CHARACTERS: usize = 2_000;
// Enums carrying numbers are externally tagged (`{"spring":{"stiffness_si":1e5}}`,
// unit variants as strings): the workspace enables serde_json arbitrary
// precision, which internally tagged enums cannot buffer into f64.

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisInput {
    pub schema_version: u32,
    /// Must be exactly "SI".
    pub units: String,
    pub label: String,
    pub nodes: Vec<Node>,
    pub members: Vec<Member>,
    pub supports: Vec<Support>,
    pub load_cases: Vec<LoadCase>,
    pub settings: SolverSettings,
    /// Constraints, diaphragms and substructures (PRU-024).
    #[serde(default, skip_serializing_if = "crate::coupling::Coupling::is_empty")]
    pub coupling: crate::coupling::Coupling,
    /// Four-node flat shell elements (PRU-023). Absent in bar-only models.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shells: Vec<Shell>,
    /// Physical nonlinearity (PRU-027): laws, fiber sections, nonlinear
    /// members and springs, load paths and section studies. Absent for the
    /// linear analysis, whose input and hash are unchanged. Geometric
    /// nonlinearity is `settings.nonlinear` (PRU-026); an input with both is
    /// refused until the combined engine is qualified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical: Option<crate::nonlinear::PhysicalModel>,
}

/// Transverse shear treatment of the shell element.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellFormulation {
    /// MITC4 assumed covariant shear strain: free of shear locking.
    #[default]
    Mitc4,
    /// Fully integrated shear strain. Locks in thin plates; accepted only for
    /// the locking study and always reported with a warning.
    FullIntegrationLockingStudy,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ShellMaterialProperties {
    pub elastic_modulus_pa: f64,
    pub poisson_ratio: f64,
}

/// Flat four-node shell. Nodes are counter-clockwise seen from `normal`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Shell {
    pub id: String,
    /// Region (surface) the element belongs to; results are grouped by region.
    pub region: String,
    pub nodes: [String; 4],
    pub thickness_m: f64,
    pub material: ShellMaterialProperties,
    /// Declared unit normal; the node order must agree with it.
    pub normal: [f64; 3],
    /// Reference direction of the local x axis (projected on the element plane).
    pub local_x: [f64; 3],
    pub formulation: ShellFormulation,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: String,
    pub position_m: [f64; 3],
}

/// Bar behaviour. Only `frame` and `truss` are linear; the other kinds are
/// axial-only bars whose stiffness depends on the sign of the axial force.
/// The linear analysis refuses them; the nonlinear procedure (PRU-026,
/// `settings.nonlinear`) activates, deactivates and re-engages them. A
/// cable is a tension-only bar with initial tension `pretension_n` (N).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum MemberBehavior {
    Frame,
    Truss,
    TensionOnly,
    CompressionOnly,
    Cable { pretension_n: f64 },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Formulation {
    /// Plane sections remain normal to the axis; shear deformation neglected.
    EulerBernoulli,
    /// First-order shear deformation with explicit shear areas (A·κ).
    Timoshenko,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TorsionModel {
    /// Uniform (Saint-Venant) torsion, free warping: T = G·J·θ'.
    SaintVenant,
    /// Restrained warping (Vlasov, bimoment). Not modelled; always refused.
    RestrainedWarping,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialProperties {
    pub elastic_modulus_pa: f64,
    pub shear_modulus_pa: f64,
    /// Required only by thermal loads.
    pub thermal_expansion_per_k: Option<f64>,
}

/// Section properties in member local axes (y, z principal and centroidal).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SectionProperties {
    pub area_m2: f64,
    /// ∫ z² dA, bending about local y (moment My, displacement uz).
    pub iy_m4: f64,
    /// ∫ y² dA, bending about local z (moment Mz, displacement uy).
    pub iz_m4: f64,
    /// Saint-Venant torsion constant.
    pub torsion_j_m4: f64,
    /// Effective shear area for shear force Vy (κ·A). Required by Timoshenko.
    pub shear_area_y_m2: Option<f64>,
    /// Effective shear area for shear force Vz (κ·A). Required by Timoshenko.
    pub shear_area_z_m2: Option<f64>,
    /// Section depth along local y, used by the formulation domain check.
    pub depth_y_m: Option<f64>,
    /// Section depth along local z, used by the formulation domain check.
    pub depth_z_m: Option<f64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Interpolation {
    /// Each sub-element takes the properties of the station at or before its midpoint.
    Stepped,
    /// Every property varies linearly between stations; each sub-element takes the
    /// value at its midpoint.
    Linear,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SectionStation {
    /// Position along the flexible length, 0 at the start and 1 at the end.
    pub fraction: f64,
    pub properties: SectionProperties,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SectionDefinition {
    Constant {
        properties: SectionProperties,
    },
    /// Variable section discretized in `subdivisions` equal prismatic sub-elements.
    /// The subdivision is declared by the caller and reported; it is a
    /// discretization, not an exact solution of the tapered member.
    Variable {
        stations: Vec<SectionStation>,
        interpolation: Interpolation,
        subdivisions: u32,
    },
}

/// Member end condition in member local axes.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum EndCondition {
    Continuous,
    /// The end force/moment in this local direction is zero (static condensation).
    Released,
    /// Spring between node and member end: N/m or N·m/rad.
    Spring {
        stiffness_si: f64,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub id: String,
    pub start_node: String,
    pub end_node: String,
    /// Unit vector of local y, orthogonal to the flexible axis (after offsets).
    pub local_y: [f64; 3],
    pub behavior: MemberBehavior,
    pub formulation: Formulation,
    /// Required to use Euler-Bernoulli below the slenderness limit.
    pub formulation_justification: Option<String>,
    pub torsion: TorsionModel,
    pub material: MaterialProperties,
    pub section: SectionDefinition,
    /// `[start, end]`, each in local dof order ux, uy, uz, rx, ry, rz.
    pub releases: [[EndCondition; 6]; 2],
    /// Rigid offsets `[start, end]` from the node to the flexible end, global axes.
    pub offsets_m: [[f64; 3]; 2],
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SupportCondition {
    Free,
    Fixed,
    Spring {
        stiffness_si: f64,
    },
    /// Contact support: prevents displacement in one sense only. Refused by
    /// the linear engine; solved by the active set of `settings.nonlinear`.
    Unilateral {
        prevents_positive: bool,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Support {
    pub node: String,
    /// Rows are the support local x, y, z axes in global coordinates. `None` means
    /// the global axes. The same frame applies to translations and rotations.
    pub axes: Option<[[f64; 3]; 3]>,
    /// ux, uy, uz, rx, ry, rz in the support axes.
    pub conditions: [SupportCondition; 6],
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoadFrame {
    Local,
    Global,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Load {
    /// Force and couple at a node, global axes.
    Nodal {
        node: String,
        force_n: [f64; 3],
        moment_nm: [f64; 3],
    },
    /// Linearly varying load per unit flexible length (N/m) over the whole
    /// flexible length. Uniform when start equals end. Not a projected load.
    Distributed {
        member: String,
        frame: LoadFrame,
        start_n_per_m: [f64; 3],
        end_n_per_m: [f64; 3],
    },
    /// Concentrated force and couple at `fraction` of the flexible length.
    Point {
        member: String,
        frame: LoadFrame,
        fraction: f64,
        force_n: [f64; 3],
        moment_nm: [f64; 3],
    },
    /// Temperature change: uniform ΔT and linear gradients across the section.
    Thermal {
        member: String,
        uniform_k: f64,
        gradient_y_k_per_m: f64,
        gradient_z_k_per_m: f64,
    },
    /// Imposed strain: axial strain and curvatures with the sign convention of
    /// My and Mz (κy = My/EIy, κz = Mz/EIz).
    ImposedStrain {
        member: String,
        axial_strain: f64,
        curvature_y_per_m: f64,
        curvature_z_per_m: f64,
    },
    /// Prescribed displacement (settlement) of a fixed support degree, in the
    /// support axes: metres for translations, radians for rotations.
    SupportDisplacement {
        node: String,
        dof: usize,
        value: f64,
    },
    /// Uniform traction on the mid-surface of a shell, global axes, N/m² of
    /// mid-surface area (a pressure p along the normal n is `p·n`).
    ShellTraction {
        shell: String,
        traction_pa: [f64; 3],
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LoadCase {
    pub id: String,
    pub loads: Vec<Load>,
}

/// Tolerances and limits fixed before the solution. They are copied into the result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SolverSettings {
    /// Maximum number of free equations.
    pub max_dofs: usize,
    /// Upper bound for the estimated working memory of the factorization.
    pub max_memory_bytes: u64,
    /// A pivot d_j ≤ pivot_tolerance · K_jj is a zero pivot (mechanism).
    pub pivot_tolerance: f64,
    /// Estimated 1-norm condition number above which the result is not accepted.
    pub max_condition_estimate: f64,
    /// Maximum ‖K u − F‖∞ / (‖K‖∞ ‖u‖∞ + ‖F‖∞).
    pub residual_tolerance: f64,
    /// Maximum relative unbalance of global force and moment equilibrium.
    pub equilibrium_tolerance: f64,
    /// Number of equally spaced result stations per member (≥ 2).
    pub stations_per_member: u32,
    /// Minimum flexible length / depth for Euler-Bernoulli without justification.
    pub euler_bernoulli_min_slenderness: f64,
    /// Shell drilling penalty α in γ = α·G·t (Hughes-Brezzi). Explicit hypothesis.
    #[serde(default = "default_drilling")]
    pub shell_drilling_factor: f64,
    /// Radius of the region marked singular around a singular point (m). `None`
    /// uses 1.5 × the largest element edge touching the point (mesh dependent).
    #[serde(default)]
    pub shell_singular_radius_m: Option<f64>,
    /// Maximum warping |w|/√A of a flat shell element.
    #[serde(default = "default_max_warp")]
    pub shell_max_warp_ratio: f64,
    /// Maximum aspect ratio (longest / shortest edge).
    #[serde(default = "default_max_aspect")]
    pub shell_max_aspect_ratio: f64,
    /// Second-order, stability and state-dependent procedure (PRU-026).
    /// `None` runs the linear static analysis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonlinear: Option<crate::nonlinear::contract::NonlinearSettings>,
    /// Natural modes, masses and modal participation (PRU-028). `None`
    /// runs no modal analysis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modal: Option<crate::modal_contract::ModalSettings>,
    /// Response spectrum and time history over the modes (PRU-029).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic: Option<crate::dynamics::DynamicSettings>,
}

pub const DEFAULT_SHELL_DRILLING_FACTOR: f64 = 1.0;
const fn default_drilling() -> f64 {
    DEFAULT_SHELL_DRILLING_FACTOR
}
const fn default_max_warp() -> f64 {
    0.05
}
const fn default_max_aspect() -> f64 {
    20.0
}

impl Default for SolverSettings {
    fn default() -> Self {
        Self {
            max_dofs: 200_000,
            max_memory_bytes: 1 << 30,
            pivot_tolerance: 1.0e-13,
            max_condition_estimate: 1.0e11,
            residual_tolerance: 1.0e-10,
            equilibrium_tolerance: 1.0e-8,
            stations_per_member: 11,
            euler_bernoulli_min_slenderness: 10.0,
            shell_drilling_factor: DEFAULT_SHELL_DRILLING_FACTOR,
            shell_singular_radius_m: None,
            shell_max_warp_ratio: default_max_warp(),
            shell_max_aspect_ratio: default_max_aspect(),
            nonlinear: None,
            modal: None,
            dynamic: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisStatus {
    Solved,
    SingularMechanism,
    IllConditioned,
    Refused,
    Cancelled,
    LimitExceeded,
    /// Nonlinear procedure (PRU-026 or PRU-027) without convergence of an
    /// increment within the declared iterations and bisections. Never a result.
    NotConverged,
    /// Loss of stability: limit point, bifurcation or load above critical
    /// (negative pivots of the tangent at the converged state under load
    /// control). Never a result.
    Unstable,
    /// A converged state left the declared domain of a law or of the
    /// formulation (rupture, crushing, extrapolation of a polyline). Never a
    /// result.
    OutsideDomain,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Information,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModeComponent {
    pub node: String,
    pub dof: String,
    pub value: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: String,
    pub message: String,
    pub node: Option<String>,
    pub member: Option<String>,
    pub dof: Option<String>,
    /// Constraint, diaphragm or substructure concerned (PRU-024).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constraint: Option<String>,
    /// Normalized null-space vector components (largest first) for mechanisms.
    pub mode: Vec<ModeComponent>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EngineIdentity {
    pub name: String,
    pub version: String,
    pub method: String,
    pub ordering: String,
    pub elements: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DofSummary {
    pub nodes: usize,
    pub internal_nodes: usize,
    pub elements: usize,
    pub free: usize,
    pub prescribed: usize,
    pub inactive_eliminated: usize,
    pub profile_entries: usize,
    pub estimated_memory_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SignConvention {
    pub axes: String,
    pub displacements: String,
    pub reactions: String,
    pub member_local_axes: String,
    pub internal_forces: String,
    pub stresses: String,
    #[serde(default)]
    pub shells: String,
}

impl SignConvention {
    pub fn current() -> Self {
        Self {
            axes: "Global X, Y, Z dextrogiros; rotações e momentos como vetores pela regra da mão direita.".into(),
            displacements: "Translações em m e rotações em rad nos eixos globais.".into(),
            reactions: "Força e momento que o apoio exerce sobre a estrutura, eixos globais, N e N·m.".into(),
            member_local_axes: "x do início ao fim do trecho flexível; y dado por local_y; z = x × y.".into(),
            internal_forces: "Esforço na seção x = ação da parte posterior (x, L] sobre a anterior [0, x], eixos locais: N > 0 tração; Vy, Vz forças nos sentidos +y, +z; T, My, Mz momentos pela regra da mão direita.".into(),
            stresses: "σ(y, z) = N/A − Mz·y/Iz + My·z/Iy; Mz > 0 comprime a fibra +y, My > 0 traciona a fibra +z.".into(),
            shells: "Cascas: z local = normal declarada (nós em sentido anti-horário vistos de +z); x local = direção de referência projetada; y = z × x. nx, ny, nxy (N/m) = ∫σ dz, positivos em tração; mx, my, mxy (N·m/m) = ∫σ·z dz, mx > 0 traciona a face +z; qx, qy (N/m) = ∫τ dz. Tração de superfície em N/m² da superfície média, eixos globais.".into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NodeDisplacement {
    pub node: String,
    /// `None` when the translations are inactive (isolated node).
    pub translation_m: Option<[f64; 3]>,
    /// `None` when the rotations are inactive (eliminated, e.g. truss-only node).
    pub rotation_rad: Option<[f64; 3]>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NodeReaction {
    pub node: String,
    pub force_n: [f64; 3],
    pub moment_nm: [f64; 3],
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StationForces {
    pub x_m: f64,
    pub n_n: f64,
    pub vy_n: f64,
    pub vz_n: f64,
    pub t_nm: f64,
    pub my_nm: f64,
    pub mz_nm: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MemberResult {
    pub member: String,
    pub flexible_length_m: f64,
    pub sub_elements: usize,
    /// Forces the nodes exert on the flexible ends, member local axes, `[start, end]`.
    pub end_forces_local: [[f64; 6]; 2],
    pub stations: Vec<StationForces>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Equilibrium {
    /// Moments are taken about `moment_reference_m`, the centre of the box
    /// that bounds the nodes, so the moment check keeps its sensitivity in
    /// models far from the global origin (projected coordinates).
    pub moment_reference_m: [f64; 3],
    pub applied_force_n: [f64; 3],
    pub applied_moment_nm: [f64; 3],
    pub reaction_force_n: [f64; 3],
    pub reaction_moment_nm: [f64; 3],
    pub residual_force_n: [f64; 3],
    pub residual_moment_nm: [f64; 3],
    pub relative_force_error: f64,
    pub relative_moment_error: f64,
    pub tolerance: f64,
    pub passed: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaseResult {
    pub id: String,
    pub displacements: Vec<NodeDisplacement>,
    pub reactions: Vec<NodeReaction>,
    pub members: Vec<MemberResult>,
    pub equilibrium: Equilibrium,
    pub relative_residual: f64,
    /// ½·uᵀ·K·u of the nodal displacement field, elements and springs (J).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strain_energy_j: Option<f64>,
    /// ½·(u_bᵀ·f*_b + Σ f_iᵀ·K_ii⁻¹·f_i) computed from the condensed system (J).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condensed_work_j: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constraint_forces: Vec<crate::coupling::ConstraintForce>,
    /// ½·uᵀf over the free equations: strain energy of the discrete solution
    /// when no displacement is prescribed (J).
    #[serde(default)]
    pub external_work_j: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shells: Vec<ShellResult>,
    /// Smoothed nodal resultants (recovered), per region.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shell_nodes: Vec<ShellNodeResult>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shell_regions: Vec<ShellRegionResult>,
}

/// Element resultants at the centroid (mean of the 2×2 Gauss values), element
/// local axes. See `SignConvention::shells`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ShellResult {
    pub shell: String,
    pub region: String,
    pub centroid_m: [f64; 3],
    pub local_x: [f64; 3],
    pub local_y: [f64; 3],
    pub normal: [f64; 3],
    pub membrane_n_per_m: [f64; 3],
    pub moment_nm_per_m: [f64; 3],
    pub shear_n_per_m: [f64; 2],
    pub strain_energy_j: f64,
    /// max |M_smoothed − M_element| at the corners / max |M| of the region:
    /// recovery (Zienkiewicz-Zhu type) error indicator, dimensionless.
    pub recovery_indicator: f64,
    pub singular_zone: bool,
}

/// Nodal resultants recovered by area-weighted nodal averaging of the
/// extrapolated Gauss values, rotated to the nodal frame of the region.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ShellNodeResult {
    pub node: String,
    pub region: String,
    pub membrane_n_per_m: [f64; 3],
    pub moment_nm_per_m: [f64; 3],
    pub shear_n_per_m: [f64; 2],
    /// max(|m1|, |m2|) of the principal moments (N·m/m).
    pub principal_moment_max_abs_nm_per_m: f64,
    pub singular_zone: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SingularityKind {
    /// Boundary vertex with interior angle above 180°.
    ReentrantCorner,
    /// Isolated node restrained across the surface (no neighbour of the region
    /// restrained across the surface; in-plane restraints do not count).
    PointSupport,
    /// End of a line of transverse restraints (wall or beam end under a slab):
    /// a restrained node with exactly one restrained neighbour.
    LineSupportEnd,
    /// Node of the region where a bar is attached at a single point.
    PointConnection,
    /// Concentrated nodal force or couple on the region.
    PointLoad,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SingularPoint {
    pub node: String,
    pub kind: SingularityKind,
    pub position_m: [f64; 3],
    pub radius_m: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ShellRegionResult {
    pub region: String,
    pub elements: usize,
    pub nodes: usize,
    pub strain_energy_j: f64,
    pub membrane_energy_j: f64,
    pub bending_energy_j: f64,
    pub shear_energy_j: f64,
    pub drilling_energy_j: f64,
    pub max_translation_m: f64,
    pub max_translation_node: Option<String>,
    /// Largest smoothed principal moment outside the singular zones.
    pub peak_moment_regular_nm_per_m: Option<f64>,
    pub peak_moment_regular_node: Option<String>,
    /// Largest smoothed principal moment inside the singular zones. It depends
    /// on the mesh and is never a design value.
    pub peak_moment_singular_nm_per_m: Option<f64>,
    pub singular_points: Vec<SingularPoint>,
    /// Transverse shear energy dominates although the region is thin.
    pub locking_suspected: bool,
    pub max_recovery_indicator: f64,
    pub recovery_method: String,
    /// Always false: peaks are never converted into reinforcement or design values.
    pub peaks_usable_for_design: bool,
}

/// Mesh quality of the shell elements, computed before the solution.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ShellMeshReport {
    pub elements: usize,
    pub regions: usize,
    pub min_jacobian_ratio: f64,
    pub max_aspect_ratio: f64,
    pub min_angle_deg: f64,
    pub max_angle_deg: f64,
    pub max_warp_ratio: f64,
    pub min_thickness_m: f64,
    pub max_thickness_m: f64,
    /// Largest t / √(region area).
    pub max_thickness_to_span: f64,
    pub drilling_factor: f64,
    pub formulation: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisResult {
    pub schema_version: u32,
    pub units: String,
    pub engine: EngineIdentity,
    pub status: AnalysisStatus,
    /// SHA-256 of the canonical serialization of the exact input.
    pub input_sha256: String,
    pub settings: SolverSettings,
    pub sign_convention: SignConvention,
    pub dofs: DofSummary,
    pub condition_estimate: Option<f64>,
    /// Largest K_jj / d_j over the factorization (digits lost ≈ log10).
    pub max_pivot_ratio: Option<f64>,
    pub diagnostics: Vec<Diagnostic>,
    /// Empty unless `status` is `solved`.
    pub cases: Vec<CaseResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coupling: Option<crate::coupling::CouplingReport>,
    /// Present when the input has shells, also when the analysis is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_mesh: Option<ShellMeshReport>,
    /// Present when `settings.nonlinear` is set, also when not converged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonlinear: Option<crate::nonlinear::contract::NonlinearReport>,
    /// Present when `settings.modal` is set, also when refused or not
    /// converged (then without modes, masses or participation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modal: Option<crate::modal_contract::ModalReport>,
    /// Present only when `settings.dynamic` is set and everything was solved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic: Option<crate::dynamics::DynamicReport>,
    /// Always false: a linear analysis never approves an engineering design.
    pub engineering_release: bool,
}

impl AnalysisResult {
    pub fn solved(&self) -> bool {
        self.status == AnalysisStatus::Solved
    }
}
