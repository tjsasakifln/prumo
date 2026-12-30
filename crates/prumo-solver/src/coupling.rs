//! Contract of multipoint constraints, diaphragms and substructures (PRU-024).
//!
//! Every relation is kinematic and exact: a dependent degree of freedom is
//! written as a linear combination of independent ones and eliminated by the
//! transformation u = T·q (K* = Tᵀ·K·T, F* = Tᵀ·F). No penalty stiffness is
//! used. Axes are the global engineering axes (X, Y horizontal, Z up), degrees
//! in the order ux, uy, uz, rx, ry, rz; metres, radians, newtons.
use serde::{Deserialize, Serialize};

/// Constraints and subsystems that join the elements. Empty by default, and
/// omitted from the serialization when empty, so an input without coupling
/// keeps the canonical hash it had before PRU-024.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Coupling {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rigid_links: Vec<RigidLink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equations: Vec<LinearEquation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diaphragms: Vec<Diaphragm>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub substructures: Vec<Substructure>,
}

impl Coupling {
    pub fn is_empty(&self) -> bool {
        self.rigid_links.is_empty()
            && self.equations.is_empty()
            && self.diaphragms.is_empty()
            && self.substructures.is_empty()
    }
}

/// Rigid body link (master–slave). For each coupled degree, in global axes,
/// with r = x_slave − x_master:
/// u_slave = u_master + θ_master × r (translations) and θ_slave = θ_master.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RigidLink {
    pub id: String,
    pub master_node: String,
    pub slave_node: String,
    /// ux, uy, uz, rx, ry, rz in global axes.
    pub coupled: [bool; 6],
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EquationTerm {
    pub node: String,
    /// 0..6: ux, uy, uz, rx, ry, rz in global axes.
    pub dof: usize,
    /// Coefficient in SI; its unit makes every product a common quantity
    /// (for instance m/rad when a rotation is combined with translations).
    pub coefficient: f64,
}

/// Homogeneous linear equation Σ aₖ·uₖ = 0. The first term is the dependent
/// degree: u₀ = −Σ_{k≥1} (aₖ/a₀)·uₖ. Its coefficient must not be zero.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LinearEquation {
    pub id: String,
    pub terms: Vec<EquationTerm>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiaphragmKind {
    /// Rigid in its horizontal plane: ux, uy and rz of every node follow the
    /// master: ux = ux_m − rz_m·(y − y_m), uy = uy_m + rz_m·(x − x_m), rz = rz_m.
    Rigid,
    /// No constraint: the in-plane stiffness comes only from the elements.
    Flexible,
    /// No constraint: the in-plane stiffness comes from the membrane of the
    /// slab shells (PRU-023). Every node must belong to a shell element; the
    /// distortion relative to the best rigid motion is reported per case.
    SemiRigid,
}

/// Slab data used by the rigid-diaphragm criterion. The slab is estimated as a
/// simply supported deep beam under uniform load (bending and shear).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InPlaneProperties {
    pub thickness_m: f64,
    pub elastic_modulus_pa: f64,
    pub shear_modulus_pa: f64,
    /// Opened fraction of the slab area, 0 ≤ ratio < 1.
    pub opening_ratio: f64,
    /// Above this in-plane/lateral deformation ratio the rigid hypothesis is
    /// reported as hiding relevant deformation.
    pub max_deformation_ratio: f64,
    /// Above this opening ratio the rigid hypothesis is reported as doubtful.
    pub max_opening_ratio: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Diaphragm {
    pub id: String,
    pub kind: DiaphragmKind,
    /// Node whose in-plane motion governs the others (rigid kind).
    pub master_node: String,
    /// Other nodes of the floor. The master may be repeated here; it is ignored.
    pub nodes: Vec<String>,
    /// Centre of mass declared by the caller, global X, Y, Z (m).
    pub mass_centre_m: Option<[f64; 3]>,
    pub in_plane: Option<InPlaneProperties>,
}

/// Subsystem condensed onto its boundary (static condensation, superelement).
/// The free equations of `internal_nodes` are eliminated; the boundary system
/// is solved and the internal displacements are recovered.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Substructure {
    pub id: String,
    pub internal_nodes: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DofRef {
    pub node: String,
    pub dof: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InPlaneCheck {
    /// Slab in-plane deflection / lateral deflection of the master, for the
    /// same horizontal force, along X and along Y.
    pub deformation_ratio_x: f64,
    pub deformation_ratio_y: f64,
    pub max_deformation_ratio: f64,
    pub opening_ratio: f64,
    pub max_opening_ratio: f64,
    pub passed: bool,
    pub model: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiaphragmReport {
    pub id: String,
    pub kind: DiaphragmKind,
    pub master_node: String,
    pub nodes: usize,
    pub dependent_dofs: usize,
    /// Mean position of the master and the nodes (m).
    pub geometric_centre_m: [f64; 3],
    pub mass_centre_m: Option<[f64; 3]>,
    /// Point of the plane (X, Y) where a horizontal force causes no rotation
    /// of the diaphragm, from the flexibility of the master (other floors free).
    pub rigidity_centre_m: Option<[f64; 2]>,
    /// mass centre − rigidity centre (X, Y), when both are known.
    pub eccentricity_m: Option<[f64; 2]>,
    pub in_plane_check: Option<InPlaneCheck>,
    pub hypothesis: String,
    /// Flexible and semi-rigid kinds: departure of the in-plane displacements
    /// from the best-fitting rigid motion, per load case.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub in_plane_distortion: Vec<InPlaneDistortion>,
}

/// In-plane displacements (ux, uy) of the diaphragm nodes compared with the
/// rigid motion u = a + θ·ẑ×(p − c) fitted by least squares.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InPlaneDistortion {
    pub case: String,
    /// Largest in-plane displacement of a diaphragm node (m).
    pub max_in_plane_displacement_m: f64,
    /// Largest distance between a node and the fitted rigid motion (m).
    pub max_deviation_from_rigid_m: f64,
    /// deviation / displacement: what a rigid diaphragm would suppress.
    pub ratio: f64,
    /// Fitted rigid translation (X, Y) (m) and rotation about Z (rad).
    pub rigid_translation_m: [f64; 2],
    pub rigid_rotation_rad: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SubstructureReport {
    pub id: String,
    pub internal_equations: usize,
    pub boundary: Vec<DofRef>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CouplingReport {
    pub method: String,
    /// Degrees eliminated as dependent by the constraints.
    pub dependent_dofs: usize,
    pub diaphragms: Vec<DiaphragmReport>,
    pub substructures: Vec<SubstructureReport>,
    /// Free equations kept in the condensed (boundary) system.
    pub retained_equations: Option<usize>,
}

/// Force and couple that a constraint exerts on its dependent node (global
/// axes), the internal force transmitted by the link. Only the components of
/// dependent degrees are non-zero.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConstraintForce {
    pub constraint: String,
    pub node: String,
    pub force_n: [f64; 3],
    pub moment_nm: [f64; 3],
}
