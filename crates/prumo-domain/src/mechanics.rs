//! PRU-016: explicit mechanical hypotheses of the analytical model.
//!
//! Supports, member end releases, springs, semi-rigid connections, rigid links,
//! end offsets and unilateral supports are domain data with units, frames and a
//! written justification. Nothing in this module adds stiffness to stabilise a
//! model: a local mechanism is reported, never hidden. Numerical response belongs
//! to the solver issues (PRU-021 onwards) and consumes this contract unchanged.
use crate::model::{member_axes, record_identity, validate_rotation};
use crate::units::{Point3, PointInput};
use crate::{DomainError, Project, validate_name};
use nalgebra::{Matrix3, SymmetricEigen, Vector3};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub const MECHANICS_KEY: &str = "prumo.mechanics.v1";
pub const MAX_ITEMS: usize = 50_000;
pub const MAX_JUSTIFICATION_CHARACTERS: usize = 2_000;
/// Relative eigenvalue below which a nodal indicator direction has no connection.
/// The indicator uses unit weights; this is a rank test, not a stiffness tolerance.
pub const RANK_TOLERANCE: f64 = 1.0e-9;
/// Spring stiffness accepted range in SI (N/m or N·m/rad).
pub const MAX_SPRING_SI: f64 = 1.0e20;

fn invalid(message: impl Into<String>) -> DomainError {
    DomainError::InvalidModel(message.into())
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Dof {
    Ux,
    Uy,
    Uz,
    Rx,
    Ry,
    Rz,
}
impl Dof {
    pub const ALL: [Dof; 6] = [Dof::Ux, Dof::Uy, Dof::Uz, Dof::Rx, Dof::Ry, Dof::Rz];
    pub const fn index(self) -> usize {
        self as usize
    }
    pub const fn is_rotation(self) -> bool {
        matches!(self, Dof::Rx | Dof::Ry | Dof::Rz)
    }
    pub const fn label(self) -> &'static str {
        match self {
            Dof::Ux => "ux",
            Dof::Uy => "uy",
            Dof::Uz => "uz",
            Dof::Rx => "rx",
            Dof::Ry => "ry",
            Dof::Rz => "rz",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpringUnit {
    NewtonPerMetre,
    KilonewtonPerMetre,
    KilonewtonPerMillimetre,
    NewtonMetrePerRadian,
    KilonewtonMetrePerRadian,
}
impl SpringUnit {
    pub const fn rotational(self) -> bool {
        matches!(
            self,
            SpringUnit::NewtonMetrePerRadian | SpringUnit::KilonewtonMetrePerRadian
        )
    }
    pub const fn factor_to_si(self) -> f64 {
        match self {
            SpringUnit::NewtonPerMetre | SpringUnit::NewtonMetrePerRadian => 1.0,
            SpringUnit::KilonewtonPerMetre | SpringUnit::KilonewtonMetrePerRadian => 1.0e3,
            SpringUnit::KilonewtonPerMillimetre => 1.0e6,
        }
    }
    pub const fn symbol(self) -> &'static str {
        match self {
            SpringUnit::NewtonPerMetre => "N/m",
            SpringUnit::KilonewtonPerMetre => "kN/m",
            SpringUnit::KilonewtonPerMillimetre => "kN/mm",
            SpringUnit::NewtonMetrePerRadian => "N·m/rad",
            SpringUnit::KilonewtonMetrePerRadian => "kN·m/rad",
        }
    }
}

/// Spring stiffness as entered. Translational degrees require force per length;
/// rotational degrees require moment per radian.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SpringStiffness {
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub value: f64,
    pub unit: SpringUnit,
}
impl SpringStiffness {
    pub fn si(self) -> f64 {
        self.value * self.unit.factor_to_si()
    }
    fn validate(self, dof: Dof, context: &str) -> Result<(), DomainError> {
        if dof.is_rotation() != self.unit.rotational() {
            return Err(invalid(format!(
                "{context}, grau {}: a mola {} exige unidade {}.",
                dof.label(),
                if dof.is_rotation() {
                    "rotacional"
                } else {
                    "translacional"
                },
                if dof.is_rotation() {
                    "N·m/rad ou kN·m/rad"
                } else {
                    "N/m, kN/m ou kN/mm"
                }
            )));
        }
        let si = self.si();
        if !si.is_finite() || si <= 0.0 || si > MAX_SPRING_SI {
            return Err(invalid(format!(
                "{context}, grau {}: rigidez de mola deve ser positiva e finita (até 1e20 em SI). Use 'livre' ou 'fixo' para os casos-limite.",
                dof.label()
            )));
        }
        Ok(())
    }
}

/// Sense of displacement, along the restraint axis, that a unilateral support prevents.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactSense {
    Positive,
    Negative,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SupportCondition {
    Free {},
    Fixed {},
    Spring {
        stiffness: SpringStiffness,
    },
    /// Contact support. Its active solution requires the nonlinear procedure of
    /// issue 26; a linear solver must refuse it instead of making it bilateral.
    Unilateral {
        prevents: ContactSense,
        stiffness: Option<SpringStiffness>,
    },
}
impl SupportCondition {
    pub const fn restrains(&self) -> bool {
        !matches!(self, SupportCondition::Free {})
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RestraintFrame {
    Engineering {},
    /// Rows are the local x, y and z restraint axes in engineering coordinates.
    Rotated {
        #[serde(deserialize_with = "crate::numeric::matrix3")]
        rows: [[f64; 3]; 3],
    },
}
impl RestraintFrame {
    pub fn rows(&self) -> [[f64; 3]; 3] {
        match self {
            RestraintFrame::Engineering {} => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            RestraintFrame::Rotated { rows } => *rows,
        }
    }
    /// Frame rotated by `angle_degrees` about the engineering Z axis, then tilted by
    /// `tilt_degrees` about the rotated local Y axis. Used by UI and documentation.
    pub fn from_angles(angle_degrees: f64, tilt_degrees: f64) -> Result<Self, DomainError> {
        if !angle_degrees.is_finite() || !tilt_degrees.is_finite() {
            return Err(DomainError::InvalidFrame);
        }
        if angle_degrees == 0.0 && tilt_degrees == 0.0 {
            return Ok(RestraintFrame::Engineering {});
        }
        let (a, t) = (angle_degrees.to_radians(), tilt_degrees.to_radians());
        let rz = Matrix3::new(a.cos(), -a.sin(), 0.0, a.sin(), a.cos(), 0.0, 0.0, 0.0, 1.0);
        let ry = Matrix3::new(t.cos(), 0.0, t.sin(), 0.0, 1.0, 0.0, -t.sin(), 0.0, t.cos());
        // Columns of rz*ry are the local axes; rows of the transpose.
        let m = (rz * ry).transpose();
        Ok(RestraintFrame::Rotated {
            rows: [
                [m[(0, 0)], m[(0, 1)], m[(0, 2)]],
                [m[(1, 0)], m[(1, 1)], m[(1, 2)]],
                [m[(2, 0)], m[(2, 1)], m[(2, 2)]],
            ],
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HypothesisTemplate {
    Fixed,
    Pinned,
    Roller,
    ElasticSpring,
    Unilateral,
    Hinge,
    SemiRigid,
    RigidLink,
    Custom,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SupportInput {
    pub name: String,
    pub node_id: Uuid,
    pub frame: RestraintFrame,
    pub conditions: [SupportCondition; 6],
    pub template: HypothesisTemplate,
    pub justification: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberEnd {
    Start,
    End,
}

/// Degrees of freedom of a member end in member local axes (x axial).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EndCondition {
    Continuous {},
    Released {},
    /// Partial (semi-rigid) connection with explicit stiffness.
    Spring {
        stiffness: SpringStiffness,
    },
}
impl EndCondition {
    pub const fn transmits(&self) -> bool {
        !matches!(self, EndCondition::Released {})
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseInput {
    pub member_id: Uuid,
    pub end: MemberEnd,
    pub conditions: [EndCondition; 6],
    pub template: HypothesisTemplate,
    pub justification: String,
}

/// Rigid kinematic link: the slave follows the master rigid-body motion in the
/// coupled engineering degrees of freedom. Distance between nodes is an explicit
/// eccentricity, not a tolerance.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RigidLinkInput {
    pub name: String,
    pub master_node_id: Uuid,
    pub slave_node_id: Uuid,
    pub coupled: [bool; 6],
    pub justification: String,
}

/// Behaviour of a floor in its own (horizontal) plane (PRU-024).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiaphragmKind {
    /// ux, uy and rz of the nodes follow the master node (exact constraint).
    Rigid,
    /// No constraint; in-plane stiffness only from the analytical elements.
    Flexible,
    /// In-plane stiffness of the slab membrane (requires shells, PRU-023).
    SemiRigid,
}

/// Slab data used by the rigid-diaphragm criterion. Thickness in metres.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SlabInPlane {
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub thickness_m: f64,
    pub material_id: Uuid,
    /// Opened fraction of the slab area, 0 ≤ ratio < 1.
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub opening_ratio: f64,
}

/// Floor diaphragm: the nodes of one level and the master node whose in-plane
/// motion governs them when rigid. The plane is horizontal (engineering XY).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiaphragmInput {
    pub name: String,
    pub kind: DiaphragmKind,
    pub master_node_id: Uuid,
    pub node_ids: Vec<Uuid>,
    pub slab: Option<SlabInPlane>,
    pub mass_centre: Option<PointInput>,
    pub justification: String,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EquationTermInput {
    pub node_id: Uuid,
    pub dof: Dof,
    /// SI coefficient (m/rad or rad/m when translations and rotations mix).
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub coefficient: f64,
}

/// Homogeneous multipoint equation Σ aₖ·uₖ = 0 in engineering axes. The first
/// term is the dependent degree and its coefficient cannot be zero.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConstraintEquationInput {
    pub name: String,
    pub terms: Vec<EquationTermInput>,
    pub justification: String,
}

/// Rigid end offsets of an analytical member in engineering axes.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OffsetInput {
    pub member_id: Uuid,
    pub start: PointInput,
    pub end: PointInput,
    pub justification: String,
}

/// Bar that works in one sense only (PRU-022). It has axial stiffness only and
/// its state depends on the solution: the linear analysis refuses it and the
/// active set of PRU-026 solves it.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum OneWayBehavior {
    /// Tie: no stiffness in compression.
    TensionOnly {},
    /// Strut: no stiffness in tension.
    CompressionOnly {},
    /// Straight cable: tie with an initial tension, in newtons.
    Cable {
        #[serde(deserialize_with = "crate::numeric::scalar")]
        pretension_n: f64,
    },
}
impl OneWayBehavior {
    pub const fn label(&self) -> &'static str {
        match self {
            OneWayBehavior::TensionOnly {} => "tirante (só tração)",
            OneWayBehavior::CompressionOnly {} => "escora (só compressão)",
            OneWayBehavior::Cable { .. } => "cabo protendido",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OneWayMemberInput {
    pub member_id: Uuid,
    pub behavior: OneWayBehavior,
    pub justification: String,
}

/// Largest initial cable tension accepted, in newtons.
pub const MAX_PRETENSION_N: f64 = 1.0e12;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Support {
    pub id: Uuid,
    pub spec: SupportInput,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    pub id: Uuid,
    pub spec: ReleaseInput,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RigidLink {
    pub id: Uuid,
    pub spec: RigidLinkInput,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Diaphragm {
    pub id: Uuid,
    pub spec: DiaphragmInput,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConstraintEquation {
    pub id: Uuid,
    pub spec: ConstraintEquationInput,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MemberOffset {
    pub id: Uuid,
    pub member_id: Uuid,
    pub start_m: Point3,
    pub end_m: Point3,
    pub justification: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OneWayMember {
    pub id: Uuid,
    pub spec: OneWayMemberInput,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MechanicsState {
    pub supports: Vec<Support>,
    pub releases: Vec<Release>,
    pub links: Vec<RigidLink>,
    pub offsets: Vec<MemberOffset>,
    /// PRU-024. Omitted when empty, so earlier projects keep their snapshot.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diaphragms: Vec<Diaphragm>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equations: Vec<ConstraintEquation>,
    /// PRU-022: ties, struts and cables.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub one_way_members: Vec<OneWayMember>,
    /// PRU-027: leis constitutivas, seções de fibras, barras e molas não lineares.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub laws: Vec<crate::nonlinear::ConstitutiveLaw>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fiber_sections: Vec<crate::nonlinear::FiberSectionDefinition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nonlinear_members: Vec<crate::nonlinear::NonlinearMember>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nonlinear_springs: Vec<crate::nonlinear::NonlinearSpring>,
}

impl MechanicsState {
    fn len(&self) -> usize {
        self.supports.len()
            + self.releases.len()
            + self.links.len()
            + self.offsets.len()
            + self.diaphragms.len()
            + self.equations.len()
            + self.one_way_members.len()
            + self.laws.len()
            + self.fiber_sections.len()
            + self.nonlinear_members.len()
            + self.nonlinear_springs.len()
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum MechanicsEdit {
    PutSupport {
        id: Uuid,
        support: SupportInput,
    },
    PutRelease {
        id: Uuid,
        release: ReleaseInput,
    },
    PutRigidLink {
        id: Uuid,
        link: RigidLinkInput,
    },
    PutOffset {
        id: Uuid,
        offset: OffsetInput,
    },
    PutDiaphragm {
        id: Uuid,
        diaphragm: DiaphragmInput,
    },
    PutConstraintEquation {
        id: Uuid,
        equation: ConstraintEquationInput,
    },
    PutOneWayMember {
        id: Uuid,
        member: OneWayMemberInput,
    },
    /// PRU-027.
    PutConstitutiveLaw {
        id: Uuid,
        law: crate::nonlinear::ConstitutiveLawInput,
    },
    PutFiberSection {
        id: Uuid,
        section: crate::nonlinear::FiberSectionInput,
    },
    PutNonlinearMember {
        id: Uuid,
        member: crate::nonlinear::NonlinearMemberInput,
    },
    PutNonlinearSpring {
        id: Uuid,
        spring: crate::nonlinear::NonlinearSpringInput,
    },
    Remove {
        id: Uuid,
    },
}

pub fn state(project: &Project) -> Result<MechanicsState, DomainError> {
    project.extensions.get(MECHANICS_KEY).map_or_else(
        || Ok(MechanicsState::default()),
        |value| serde_json::from_value(value.clone()).map_err(|e| invalid(e.to_string())),
    )
}

fn store(project: &mut Project, state: &MechanicsState) -> Result<(), DomainError> {
    if state.len() == 0 {
        project.extensions.remove(MECHANICS_KEY);
    } else {
        project.extensions.insert(
            MECHANICS_KEY.into(),
            serde_json::to_value(state).map_err(|e| invalid(e.to_string()))?,
        );
    }
    Ok(())
}

pub fn register_ids(project: &Project, ids: &mut BTreeSet<Uuid>) -> Result<(), DomainError> {
    let state = state(project)?;
    for id in state
        .supports
        .iter()
        .map(|x| x.id)
        .chain(state.releases.iter().map(|x| x.id))
        .chain(state.links.iter().map(|x| x.id))
        .chain(state.offsets.iter().map(|x| x.id))
        .chain(state.diaphragms.iter().map(|x| x.id))
        .chain(state.equations.iter().map(|x| x.id))
        .chain(state.one_way_members.iter().map(|x| x.id))
        .chain(crate::nonlinear::ids(&state))
    {
        crate::insert_id(ids, id)?;
    }
    Ok(())
}

pub fn active_values(project: &Project) -> Result<BTreeMap<Uuid, serde_json::Value>, DomainError> {
    let state = state(project)?;
    let mut values = BTreeMap::new();
    let mut put =
        |id: Uuid, value: serde_json::Result<serde_json::Value>| -> Result<(), DomainError> {
            values.insert(id, value.map_err(|e| invalid(e.to_string()))?);
            Ok(())
        };
    for x in &state.supports {
        put(x.id, serde_json::to_value(x))?;
    }
    for x in &state.releases {
        put(x.id, serde_json::to_value(x))?;
    }
    for x in &state.links {
        put(x.id, serde_json::to_value(x))?;
    }
    for x in &state.offsets {
        put(x.id, serde_json::to_value(x))?;
    }
    for x in &state.diaphragms {
        put(x.id, serde_json::to_value(x))?;
    }
    for x in &state.equations {
        put(x.id, serde_json::to_value(x))?;
    }
    for x in &state.one_way_members {
        put(x.id, serde_json::to_value(x))?;
    }
    for x in &state.laws {
        put(x.id, serde_json::to_value(x))?;
    }
    for x in &state.fiber_sections {
        put(x.id, serde_json::to_value(x))?;
    }
    for x in &state.nonlinear_members {
        put(x.id, serde_json::to_value(x))?;
    }
    for x in &state.nonlinear_springs {
        put(x.id, serde_json::to_value(x))?;
    }
    Ok(values)
}

fn node_name(project: &Project, id: Uuid) -> Result<String, DomainError> {
    project
        .model
        .analytical_nodes
        .iter()
        .find(|n| n.id == id)
        .map(|n| n.name.clone())
        .ok_or(DomainError::UnknownReference(id))
}

fn validate_justification(text: &str, context: &str) -> Result<(), DomainError> {
    if text.trim().is_empty()
        || text.chars().count() > MAX_JUSTIFICATION_CHARACTERS
        || text.chars().any(|c| c.is_control() && c != '\n')
    {
        return Err(invalid(format!(
            "{context}: registre a justificativa da hipótese (1 a 2000 caracteres)."
        )));
    }
    Ok(())
}

/// Validates the stored hypotheses against the current analytical model. Any
/// contradiction is reported with the entity name, identity and degree of freedom.
pub fn validate_project(project: &Project) -> Result<(), DomainError> {
    let state = state(project)?;
    if state.len() > MAX_ITEMS {
        return Err(DomainError::ModelLimit);
    }
    let mut supported = BTreeMap::new();
    for support in &state.supports {
        let s = &support.spec;
        let context = format!("Apoio '{}' ({})", s.name, support.id);
        validate_name(&s.name)?;
        validate_justification(&s.justification, &context)?;
        let node = node_name(project, s.node_id)
            .map_err(|_| invalid(format!("{context}: nó {} inexistente.", s.node_id)))?;
        if let RestraintFrame::Rotated { rows } = &s.frame {
            // Rows of a proper rotation are orthonormal and right-handed.
            validate_rotation(*rows).map_err(|_| {
                invalid(format!(
                    "{context}: referencial do apoio não é uma rotação própria."
                ))
            })?;
        }
        if let Some(other) = supported.insert(s.node_id, support.id) {
            return Err(invalid(format!(
                "{context}: o nó '{node}' já possui o apoio {other}. Una as restrições em um único apoio."
            )));
        }
        if !s.conditions.iter().any(SupportCondition::restrains) {
            return Err(invalid(format!(
                "{context}: todos os graus estão livres; retire o apoio em vez de registrá-lo vazio."
            )));
        }
        for dof in Dof::ALL {
            match s.conditions[dof.index()] {
                SupportCondition::Spring { stiffness } => stiffness.validate(dof, &context)?,
                SupportCondition::Unilateral { stiffness, .. } => {
                    if dof.is_rotation() {
                        return Err(invalid(format!(
                            "{context}, grau {}: apoio unilateral só é admitido em translação.",
                            dof.label()
                        )));
                    }
                    if let Some(stiffness) = stiffness {
                        stiffness.validate(dof, &context)?;
                    }
                }
                _ => {}
            }
        }
    }
    let mut ends = BTreeSet::new();
    for release in &state.releases {
        let r = &release.spec;
        let context = format!("Liberação ({}) da barra {}", release.id, r.member_id);
        validate_justification(&r.justification, &context)?;
        if !project
            .model
            .analytical_members
            .iter()
            .any(|m| m.id == r.member_id)
        {
            return Err(invalid(format!("{context}: barra analítica inexistente.")));
        }
        if !ends.insert((r.member_id, r.end == MemberEnd::End)) {
            return Err(invalid(format!(
                "{context}: a extremidade {:?} já possui liberação registrada; edite a existente.",
                r.end
            )));
        }
        if r.conditions
            .iter()
            .all(|c| matches!(c, EndCondition::Continuous {}))
        {
            return Err(invalid(format!(
                "{context}: todos os graus estão contínuos; retire a liberação em vez de registrá-la vazia."
            )));
        }
        let behavior = crate::framing::analytical_behavior(project, r.member_id)?;
        if behavior == crate::framing::MemberBehavior::AxialOnly {
            return Err(invalid(format!(
                "{context}: barra de treliça já não transmite momento; liberar graus nela é contraditório."
            )));
        }
        for dof in Dof::ALL {
            if let EndCondition::Spring { stiffness } = r.conditions[dof.index()] {
                stiffness.validate(dof, &context)?;
            }
        }
    }
    let mut slaves = BTreeMap::new();
    let mut masters = BTreeSet::new();
    for link in &state.links {
        let l = &link.spec;
        let context = format!("Vínculo rígido '{}' ({})", l.name, link.id);
        validate_name(&l.name)?;
        validate_justification(&l.justification, &context)?;
        node_name(project, l.master_node_id)
            .map_err(|_| invalid(format!("{context}: nó mestre inexistente.")))?;
        node_name(project, l.slave_node_id)
            .map_err(|_| invalid(format!("{context}: nó dependente inexistente.")))?;
        if l.master_node_id == l.slave_node_id {
            return Err(invalid(format!(
                "{context}: mestre e dependente devem ser nós distintos."
            )));
        }
        if !l.coupled.iter().any(|x| *x) {
            return Err(invalid(format!(
                "{context}: escolha ao menos um grau acoplado."
            )));
        }
        if slaves.insert(l.slave_node_id, link.id).is_some() {
            return Err(invalid(format!(
                "{context}: o nó dependente já é governado por outro vínculo (dependência redundante)."
            )));
        }
        masters.insert(l.master_node_id);
        if let Some(support) = state
            .supports
            .iter()
            .find(|s| s.spec.node_id == l.slave_node_id)
        {
            let rows = support.spec.frame.rows();
            for dof in Dof::ALL {
                if !l.coupled[dof.index()] {
                    continue;
                }
                // A support component along a coupled engineering direction contradicts the link.
                let axis = dof.index() % 3;
                let rotation = dof.is_rotation();
                for local in Dof::ALL.iter().filter(|d| d.is_rotation() == rotation) {
                    if support.spec.conditions[local.index()].restrains()
                        && rows[local.index() % 3][axis].abs() > 1.0e-12
                    {
                        return Err(invalid(format!(
                            "{context}: o nó dependente tem o apoio '{}' restringindo {} e o vínculo acopla {}. Apoie o nó mestre ou desacople o grau.",
                            support.spec.name,
                            local.label(),
                            dof.label()
                        )));
                    }
                }
            }
        }
    }
    for slave in slaves.keys() {
        if masters.contains(slave) {
            return Err(invalid(format!(
                "Vínculos rígidos encadeados no nó {slave}: um nó dependente não pode ser mestre. Ligue diretamente ao mestre comum."
            )));
        }
    }
    validate_coupling(project, &state)?;
    validate_one_way(project, &state)?;
    crate::nonlinear::validate(project, &state)?;
    let mut offset_members = BTreeSet::new();
    for offset in &state.offsets {
        let context = format!(
            "Excentricidade ({}) da barra {}",
            offset.id, offset.member_id
        );
        validate_justification(&offset.justification, &context)?;
        if !project
            .model
            .analytical_members
            .iter()
            .any(|m| m.id == offset.member_id)
        {
            return Err(invalid(format!("{context}: barra analítica inexistente.")));
        }
        if !offset_members.insert(offset.member_id) {
            return Err(invalid(format!(
                "{context}: a barra já possui excentricidade registrada."
            )));
        }
        crate::validate_point(offset.start_m.as_array())?;
        crate::validate_point(offset.end_m.as_array())?;
        let member = project
            .model
            .analytical_members
            .iter()
            .find(|m| m.id == offset.member_id)
            .ok_or(DomainError::UnknownReference(offset.member_id))?;
        let position = |id: Uuid| {
            project
                .model
                .analytical_nodes
                .iter()
                .find(|n| n.id == id)
                .map(|n| Vector3::from(n.position_m.as_array()))
                .ok_or(DomainError::UnknownReference(id))
        };
        let a = position(member.start_node_id)? + Vector3::from(offset.start_m.as_array());
        let b = position(member.end_node_id)? + Vector3::from(offset.end_m.as_array());
        if (b - a).norm() <= crate::MIN_MEMBER_LENGTH_M {
            return Err(invalid(format!(
                "{context}: as excentricidades anulam o comprimento deformável da barra."
            )));
        }
    }
    Ok(())
}

/// Ties, struts and cables: one per bar, and nothing on the bar that needs the
/// bending or the constitutive law that an axial one-way bar does not have.
fn validate_one_way(project: &Project, state: &MechanicsState) -> Result<(), DomainError> {
    let mut members = BTreeSet::new();
    for item in &state.one_way_members {
        let spec = &item.spec;
        let member = project
            .model
            .analytical_members
            .iter()
            .find(|m| m.id == spec.member_id)
            .ok_or_else(|| {
                invalid(format!(
                    "Barra de um só sentido ({}): barra analítica {} inexistente.",
                    item.id, spec.member_id
                ))
            })?;
        let context = format!("Barra '{}' como {}", member.name, spec.behavior.label());
        validate_justification(&spec.justification, &context)?;
        if !members.insert(spec.member_id) {
            return Err(invalid(format!(
                "{context}: a barra já tem outra hipótese de um só sentido; edite a existente."
            )));
        }
        if let OneWayBehavior::Cable { pretension_n } = spec.behavior
            && !(pretension_n.is_finite() && (0.0..=MAX_PRETENSION_N).contains(&pretension_n))
        {
            return Err(invalid(format!(
                "{context}: a protensão deve ser finita e não negativa, em N."
            )));
        }
        if let Some(release) = state
            .releases
            .iter()
            .find(|r| r.spec.member_id == spec.member_id)
        {
            return Err(invalid(format!(
                "{context}: a barra só tem rigidez axial, e a liberação {} contradiz isso. Retire a liberação.",
                release.id
            )));
        }
        if state
            .nonlinear_members
            .iter()
            .any(|m| m.spec.member_id == spec.member_id)
        {
            return Err(invalid(format!(
                "{context}: a barra já tem seção de fibras não linear; escolha uma das duas hipóteses."
            )));
        }
    }
    Ok(())
}

/// Diaphragms and multipoint equations (PRU-024). Conflicts between several
/// constraints on the same degree are located by the solver before solving.
/// Largest |Δz| (m) between the master and a node of a rigid or semi-rigid
/// diaphragm; the same value is enforced by the solver before solving.
pub const DIAPHRAGM_PLANE_TOLERANCE_M: f64 = 1.0e-6;

fn validate_coupling(project: &Project, state: &MechanicsState) -> Result<(), DomainError> {
    let mut in_diaphragm: BTreeMap<Uuid, Uuid> = BTreeMap::new();
    for diaphragm in &state.diaphragms {
        let d = &diaphragm.spec;
        let context = format!("Diafragma '{}' ({})", d.name, diaphragm.id);
        validate_name(&d.name)?;
        validate_justification(&d.justification, &context)?;
        node_name(project, d.master_node_id)
            .map_err(|_| invalid(format!("{context}: nó mestre inexistente.")))?;
        if d.node_ids.is_empty() || d.node_ids.len() > MAX_ITEMS {
            return Err(invalid(format!(
                "{context}: informe de 1 a {MAX_ITEMS} nós do pavimento além do mestre."
            )));
        }
        let mut seen = BTreeSet::new();
        for node in &d.node_ids {
            let name = node_name(project, *node)
                .map_err(|_| invalid(format!("{context}: nó {node} inexistente.")))?;
            if *node == d.master_node_id || !seen.insert(*node) {
                return Err(invalid(format!(
                    "{context}: o nó '{name}' está repetido ou é o próprio mestre."
                )));
            }
            if let Some(other) = in_diaphragm.insert(*node, diaphragm.id) {
                return Err(invalid(format!(
                    "{context}: o nó '{name}' já pertence ao diafragma {other}; um nó pertence a um só pavimento."
                )));
            }
        }
        if d.kind != DiaphragmKind::Flexible {
            let elevation = |id: Uuid| {
                project
                    .model
                    .analytical_nodes
                    .iter()
                    .find(|n| n.id == id)
                    .map(|n| n.position_m.as_array()[2])
            };
            if let Some(z0) = elevation(d.master_node_id) {
                for node in &d.node_ids {
                    if let Some(z) = elevation(*node)
                        && (z - z0).abs() > DIAPHRAGM_PLANE_TOLERANCE_M
                    {
                        return Err(invalid(format!(
                            "{context}: o nó '{}' está em z = {z} m e o mestre em z = {z0} m (|Δz| acima de {DIAPHRAGM_PLANE_TOLERANCE_M} m). O diafragma rígido ou semirrígido atua só no plano horizontal XY; pavimento inclinado ou nós de níveis diferentes são recusados. Separe um diafragma por nível.",
                            node_name(project, *node)?
                        )));
                    }
                }
            }
        }
        if let Some(slab) = &d.slab {
            if !(slab.thickness_m.is_finite() && slab.thickness_m > 0.0 && slab.thickness_m <= 10.0)
                || !(slab.opening_ratio.is_finite() && (0.0..1.0).contains(&slab.opening_ratio))
            {
                return Err(invalid(format!(
                    "{context}: espessura da laje entre 0 e 10 m e fração de aberturas em [0, 1)."
                )));
            }
            if !project
                .model
                .materials
                .iter()
                .any(|m| m.id == slab.material_id)
            {
                return Err(invalid(format!("{context}: material da laje inexistente.")));
            }
        }
        if let Some(centre) = d.mass_centre {
            centre.to_si()?;
        }
    }
    for equation in &state.equations {
        let e = &equation.spec;
        let context = format!("Equação de vínculo '{}' ({})", e.name, equation.id);
        validate_name(&e.name)?;
        validate_justification(&e.justification, &context)?;
        if e.terms.len() < 2 || e.terms.len() > 64 {
            return Err(invalid(format!(
                "{context}: informe de 2 a 64 termos; um termo único é um apoio."
            )));
        }
        let mut seen = BTreeSet::new();
        for term in &e.terms {
            node_name(project, term.node_id)
                .map_err(|_| invalid(format!("{context}: nó {} inexistente.", term.node_id)))?;
            if !term.coefficient.is_finite() || term.coefficient.abs() > 1.0e12 {
                return Err(invalid(format!(
                    "{context}: coeficiente não finito ou fora do domínio."
                )));
            }
            if !seen.insert((term.node_id, term.dof)) {
                return Err(invalid(format!(
                    "{context}: o grau {} de um nó aparece duas vezes; some os coeficientes.",
                    term.dof.label()
                )));
            }
        }
        if e.terms[0].coefficient == 0.0 || e.terms[1..].iter().all(|t| t.coefficient == 0.0) {
            return Err(invalid(format!(
                "{context}: o primeiro termo é o grau dependente (coeficiente não nulo) e ao menos outro termo deve ter coeficiente não nulo."
            )));
        }
    }
    Ok(())
}

pub fn apply(
    project: &mut Project,
    edit: MechanicsEdit,
    actor: &str,
    revision: u64,
) -> Result<(), DomainError> {
    let mut state = state(project)?;
    let created = |project: &Project, id: Uuid| -> Result<bool, DomainError> {
        if id.is_nil() {
            return Err(DomainError::DuplicateIdentity(id));
        }
        Ok(!project.model.identities.contains_key(&id))
    };
    macro_rules! put {
        ($items:expr, $id:expr, $value:expr) => {{
            let id = $id;
            let is_new = created(project, id)?;
            if let Some(existing) = $items.iter_mut().find(|x| x.id == id) {
                *existing = $value;
            } else if is_new {
                $items.push($value);
                record_identity(project, id, actor, revision, false)?;
            } else {
                return Err(invalid(format!(
                    "A identidade {id} pertence a outra entidade ou foi retirada; use nova identidade."
                )));
            }
        }};
    }
    match edit {
        MechanicsEdit::PutSupport { id, support } => {
            put!(state.supports, id, Support { id, spec: support })
        }
        MechanicsEdit::PutRelease { id, release } => {
            put!(state.releases, id, Release { id, spec: release })
        }
        MechanicsEdit::PutRigidLink { id, link } => {
            put!(state.links, id, RigidLink { id, spec: link })
        }
        MechanicsEdit::PutOffset { id, offset } => {
            let value = MemberOffset {
                id,
                member_id: offset.member_id,
                start_m: offset.start.to_si()?,
                end_m: offset.end.to_si()?,
                justification: offset.justification,
            };
            put!(state.offsets, id, value)
        }
        MechanicsEdit::PutDiaphragm { id, diaphragm } => {
            put!(
                state.diaphragms,
                id,
                Diaphragm {
                    id,
                    spec: diaphragm
                }
            )
        }
        MechanicsEdit::PutConstraintEquation { id, equation } => {
            put!(
                state.equations,
                id,
                ConstraintEquation { id, spec: equation }
            )
        }
        MechanicsEdit::PutOneWayMember { id, member } => {
            put!(state.one_way_members, id, OneWayMember { id, spec: member })
        }
        MechanicsEdit::PutConstitutiveLaw { id, law } => {
            put!(
                state.laws,
                id,
                crate::nonlinear::ConstitutiveLaw { id, spec: law }
            )
        }
        MechanicsEdit::PutFiberSection { id, section } => {
            put!(
                state.fiber_sections,
                id,
                crate::nonlinear::FiberSectionDefinition { id, spec: section }
            )
        }
        MechanicsEdit::PutNonlinearMember { id, member } => {
            put!(
                state.nonlinear_members,
                id,
                crate::nonlinear::NonlinearMember { id, spec: member }
            )
        }
        MechanicsEdit::PutNonlinearSpring { id, spring } => {
            put!(
                state.nonlinear_springs,
                id,
                crate::nonlinear::NonlinearSpring { id, spec: spring }
            )
        }
        MechanicsEdit::Remove { id } => {
            let before = state.len();
            state.supports.retain(|x| x.id != id);
            state.releases.retain(|x| x.id != id);
            state.links.retain(|x| x.id != id);
            state.offsets.retain(|x| x.id != id);
            state.diaphragms.retain(|x| x.id != id);
            state.equations.retain(|x| x.id != id);
            state.one_way_members.retain(|x| x.id != id);
            state.laws.retain(|x| x.id != id);
            state.fiber_sections.retain(|x| x.id != id);
            state.nonlinear_members.retain(|x| x.id != id);
            state.nonlinear_springs.retain(|x| x.id != id);
            if before == state.len() {
                return Err(DomainError::UnknownReference(id));
            }
            project
                .model
                .identities
                .get_mut(&id)
                .ok_or(DomainError::UnknownReference(id))?
                .retired_revision = Some(revision);
        }
    }
    store(project, &state)
}

/// Rigid motion of analytical nodes keeps every restraint attached to the same
/// physical direction: support frames and offsets of moved nodes are rotated.
pub fn transform(
    project: &mut Project,
    nodes: &BTreeSet<Uuid>,
    rotation: Matrix3<f64>,
) -> Result<(), DomainError> {
    let mut state = state(project)?;
    if (rotation - Matrix3::identity()).iter().all(|x| *x == 0.0) {
        return Ok(());
    }
    for support in &mut state.supports {
        if nodes.contains(&support.spec.node_id) {
            let rows = support.spec.frame.rows();
            let mut out = [[0.0; 3]; 3];
            for (axis, row) in rows.iter().enumerate() {
                let rotated = rotation * Vector3::from(*row);
                out[axis] = [rotated.x, rotated.y, rotated.z];
            }
            support.spec.frame = RestraintFrame::Rotated { rows: out };
        }
    }
    let moved_members: BTreeSet<Uuid> = project
        .model
        .analytical_members
        .iter()
        .filter(|m| nodes.contains(&m.start_node_id) && nodes.contains(&m.end_node_id))
        .map(|m| m.id)
        .collect();
    for offset in &mut state.offsets {
        if moved_members.contains(&offset.member_id) {
            let rotate = |p: Point3| -> Result<Point3, DomainError> {
                let v = rotation * Vector3::from(p.as_array());
                Point3::try_from([v.x, v.y, v.z])
            };
            offset.start_m = rotate(offset.start_m)?;
            offset.end_m = rotate(offset.end_m)?;
        }
    }
    store(project, &state)
}

/// Physical direction (engineering coordinates) of each local restraint axis.
pub fn restraint_directions(support: &SupportInput) -> [[f64; 3]; 3] {
    support.frame.rows()
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum DofState {
    /// The degree does not exist at the node: no element or link uses it.
    Inactive {},
    Free {},
    Restrained {},
    Spring {
        stiffness_si: f64,
        unit: String,
    },
    Unilateral {
        prevents: ContactSense,
    },
    Coupled {
        link_id: Uuid,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DofEntry {
    pub dof: Dof,
    /// Support/restraint axis in engineering coordinates; for coupled and free
    /// entries the engineering axis.
    pub direction: [f64; 3],
    pub state: DofState,
    pub source: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EndEntry {
    pub member_id: Uuid,
    pub member_name: String,
    pub end: MemberEnd,
    pub axial_only: bool,
    pub conditions: [EndCondition; 6],
    pub release_id: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NodeReport {
    pub node_id: Uuid,
    pub name: String,
    pub dofs: Vec<DofEntry>,
    pub member_ends: Vec<EndEntry>,
    pub support_id: Option<Uuid>,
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
pub struct MechanicsDiagnostic {
    pub severity: Severity,
    pub code: String,
    pub entity_ids: Vec<Uuid>,
    pub message: String,
    pub suggestion: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DofCounts {
    pub nodes: usize,
    pub active: usize,
    pub restrained: usize,
    pub springs: usize,
    pub unilateral: usize,
    pub coupled: usize,
    pub free: usize,
    pub released_member_end_dofs: usize,
    pub partial_member_end_dofs: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MechanicsReport {
    pub project_id: Uuid,
    pub revision: u64,
    pub length_unit: String,
    pub nodes: Vec<NodeReport>,
    pub counts: DofCounts,
    pub diagnostics: Vec<MechanicsDiagnostic>,
    pub library: Vec<HypothesisDefinition>,
    /// Always false here: hypotheses do not approve a calculation.
    pub engineering_release: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HypothesisDefinition {
    pub template: HypothesisTemplate,
    pub title: String,
    pub symbol: String,
    pub applies_to: String,
    pub description: String,
    pub justification_prompt: String,
}

/// Library of starting hypotheses. Every use still needs a project justification.
pub fn library() -> Vec<HypothesisDefinition> {
    let item =
        |template, title: &str, symbol: &str, applies_to: &str, description: &str, prompt: &str| {
            HypothesisDefinition {
                template,
                title: title.into(),
                symbol: symbol.into(),
                applies_to: applies_to.into(),
                description: description.into(),
                justification_prompt: prompt.into(),
            }
        };
    vec![
        item(
            HypothesisTemplate::Fixed,
            "Engaste",
            "▮",
            "apoio",
            "Restringe as três translações e as três rotações.",
            "Indique o elemento de fundação ou ligação que garante rigidez à rotação.",
        ),
        item(
            HypothesisTemplate::Pinned,
            "Articulação fixa",
            "▲",
            "apoio",
            "Restringe as três translações; rotações livres.",
            "Indique por que a rotação pode ocorrer sem momento apreciável.",
        ),
        item(
            HypothesisTemplate::Roller,
            "Apoio móvel",
            "◯",
            "apoio",
            "Restringe somente a translação no eixo local escolhido.",
            "Indique o aparelho de apoio ou a liberdade de deslizamento admitida.",
        ),
        item(
            HypothesisTemplate::ElasticSpring,
            "Apoio elástico",
            "⌇",
            "apoio",
            "Mola linear por grau, com unidade explícita.",
            "Cite o ensaio, coeficiente de reação ou cálculo geotécnico que origina a rigidez.",
        ),
        item(
            HypothesisTemplate::Unilateral,
            "Apoio unilateral",
            "⊥",
            "apoio",
            "Restringe apenas um sentido; exige solução não linear (issue 26).",
            "Indique o contato e o sentido em que ele atua.",
        ),
        item(
            HypothesisTemplate::Hinge,
            "Rótula de extremidade",
            "○",
            "barra",
            "Libera rotações na extremidade, em eixos locais.",
            "Indique o detalhe de ligação que não transmite momento.",
        ),
        item(
            HypothesisTemplate::SemiRigid,
            "Ligação semirrígida",
            "◐",
            "barra",
            "Mola rotacional na extremidade, entre rótula e engaste.",
            "Cite a curva momento-rotação ou o critério de classificação adotado.",
        ),
        item(
            HypothesisTemplate::RigidLink,
            "Vínculo rígido / excentricidade",
            "═",
            "nós",
            "Acopla o nó dependente ao movimento de corpo rígido do mestre.",
            "Indique o elemento físico rígido que justifica o acoplamento.",
        ),
        item(
            HypothesisTemplate::Custom,
            "Personalizado",
            "✎",
            "apoio ou barra",
            "Combinação explícita grau a grau.",
            "Descreva a origem de cada restrição e rigidez.",
        ),
    ]
}

/// Conditions of a template for supports, if the template applies to supports.
pub fn support_template(template: HypothesisTemplate) -> Option<[SupportCondition; 6]> {
    let f = SupportCondition::Fixed {};
    let o = SupportCondition::Free {};
    Some(match template {
        HypothesisTemplate::Fixed => [f; 6],
        HypothesisTemplate::Pinned => [f, f, f, o, o, o],
        HypothesisTemplate::Roller => [o, o, f, o, o, o],
        _ => return None,
    })
}

struct NodeIndicator {
    translation: Matrix3<f64>,
    rotation: Matrix3<f64>,
    frame_member_ends: usize,
    axial_member_ends: usize,
}

fn add_axes(target: &mut Matrix3<f64>, axes: &[[f64; 3]; 3], weights: [bool; 3]) {
    for (axis, weight) in axes.iter().zip(weights) {
        if weight {
            let v = Vector3::from(*axis);
            *target += v * v.transpose();
        }
    }
}

fn null_directions(matrix: &Matrix3<f64>) -> Vec<[f64; 3]> {
    let eigen = SymmetricEigen::new(*matrix);
    let scale = eigen.eigenvalues.amax().max(1.0);
    let mut result = Vec::new();
    for i in 0..3 {
        if eigen.eigenvalues[i] <= RANK_TOLERANCE * scale {
            let v = eigen.eigenvectors.column(i);
            // Present a deterministic sign and clean tiny components.
            let mut d = [v[0], v[1], v[2]];
            let lead = d.iter().copied().find(|x| x.abs() > 1.0e-9).unwrap_or(1.0);
            for value in &mut d {
                if lead < 0.0 {
                    *value = -*value;
                }
                if value.abs() < 1.0e-12 {
                    *value = 0.0;
                }
            }
            result.push(d);
        }
    }
    result
}

fn fmt_direction(d: [f64; 3]) -> String {
    format!("({:.3}; {:.3}; {:.3})", d[0], d[1], d[2])
}

/// Degree-of-freedom report and local mechanism diagnosis. The local test checks,
/// node by node, whether the connected member ends, supports and links provide
/// at least one path in every active direction. Global mechanisms that involve
/// several nodes are diagnosed by the solver contract (PRU-021) on the assembled
/// stiffness, never by adding stiffness here.
pub fn analyse(project: &Project) -> Result<MechanicsReport, DomainError> {
    let state = state(project)?;
    let mut diagnostics = Vec::new();
    let releases: BTreeMap<(Uuid, bool), &Release> = state
        .releases
        .iter()
        .map(|r| ((r.spec.member_id, r.spec.end == MemberEnd::End), r))
        .collect();
    let mut indicators: BTreeMap<Uuid, NodeIndicator> = project
        .model
        .analytical_nodes
        .iter()
        .map(|n| {
            (
                n.id,
                NodeIndicator {
                    translation: Matrix3::zeros(),
                    rotation: Matrix3::zeros(),
                    frame_member_ends: 0,
                    axial_member_ends: 0,
                },
            )
        })
        .collect();
    let mut member_ends: BTreeMap<Uuid, Vec<EndEntry>> = BTreeMap::new();
    let continuous = [EndCondition::Continuous {}; 6];
    let mut counts = DofCounts::default();
    for member in &project.model.analytical_members {
        let behavior = crate::framing::analytical_behavior(project, member.id)?;
        let axial_only = behavior == crate::framing::MemberBehavior::AxialOnly
            || state
                .one_way_members
                .iter()
                .any(|m| m.spec.member_id == member.id);
        let axes_columns = member_axes(project, member)?;
        let axes = [
            [axes_columns[0][0], axes_columns[1][0], axes_columns[2][0]],
            [axes_columns[0][1], axes_columns[1][1], axes_columns[2][1]],
            [axes_columns[0][2], axes_columns[1][2], axes_columns[2][2]],
        ];
        let mut both_released = [true; 6];
        for (end, node_id) in [
            (MemberEnd::Start, member.start_node_id),
            (MemberEnd::End, member.end_node_id),
        ] {
            let release = releases.get(&(member.id, end == MemberEnd::End));
            let conditions = release.map_or(continuous, |r| r.spec.conditions);
            for dof in Dof::ALL {
                match conditions[dof.index()] {
                    EndCondition::Released {} => counts.released_member_end_dofs += 1,
                    EndCondition::Spring { .. } => counts.partial_member_end_dofs += 1,
                    EndCondition::Continuous {} => {}
                }
                both_released[dof.index()] &= !conditions[dof.index()].transmits();
            }
            let indicator = indicators
                .get_mut(&node_id)
                .ok_or(DomainError::UnknownReference(node_id))?;
            if axial_only {
                indicator.axial_member_ends += 1;
                add_axes(&mut indicator.translation, &axes, [true, false, false]);
            } else {
                indicator.frame_member_ends += 1;
                let t = |d: Dof| conditions[d.index()].transmits();
                add_axes(
                    &mut indicator.translation,
                    &axes,
                    [t(Dof::Ux), t(Dof::Uy), t(Dof::Uz)],
                );
                add_axes(
                    &mut indicator.rotation,
                    &axes,
                    [t(Dof::Rx), t(Dof::Ry), t(Dof::Rz)],
                );
            }
            member_ends.entry(node_id).or_default().push(EndEntry {
                member_id: member.id,
                member_name: member.name.clone(),
                end,
                axial_only,
                conditions,
                release_id: release.map(|r| r.id),
            });
        }
        if !axial_only {
            for dof in [Dof::Ux, Dof::Uy, Dof::Uz, Dof::Rx] {
                if both_released[dof.index()] {
                    diagnostics.push(MechanicsDiagnostic {
                        severity: Severity::Error,
                        code: "member_mechanism".into(),
                        entity_ids: vec![member.id],
                        message: format!(
                            "A barra '{}' tem {} liberado nas duas extremidades: ela pode se deslocar sem resistência.",
                            member.name,
                            dof.label()
                        ),
                        suggestion: "Mantenha contínuo ou elástico esse grau em ao menos uma extremidade.".into(),
                    });
                }
            }
        }
    }
    let supports: BTreeMap<Uuid, &Support> =
        state.supports.iter().map(|s| (s.spec.node_id, s)).collect();
    // Dependent degrees of links, rigid diaphragms (ux, uy, rz) and multipoint
    // equations (first term), and every node that takes part in a constraint.
    let mut coupled: BTreeMap<(Uuid, Dof), Uuid> = BTreeMap::new();
    let mut masters: BTreeSet<Uuid> = BTreeSet::new();
    let mut slaves: BTreeSet<Uuid> = BTreeSet::new();
    for l in &state.links {
        masters.insert(l.spec.master_node_id);
        slaves.insert(l.spec.slave_node_id);
        for dof in Dof::ALL.into_iter().filter(|d| l.spec.coupled[d.index()]) {
            coupled.entry((l.spec.slave_node_id, dof)).or_insert(l.id);
        }
    }
    for d in &state.diaphragms {
        masters.insert(d.spec.master_node_id);
        slaves.extend(d.spec.node_ids.iter().copied());
        if d.spec.kind == DiaphragmKind::Rigid {
            for node in &d.spec.node_ids {
                for dof in [Dof::Ux, Dof::Uy, Dof::Rz] {
                    coupled.entry((*node, dof)).or_insert(d.id);
                }
            }
        }
    }
    for e in &state.equations {
        if let Some((first, rest)) = e.spec.terms.split_first() {
            slaves.insert(first.node_id);
            masters.extend(rest.iter().map(|t| t.node_id));
            coupled.entry((first.node_id, first.dof)).or_insert(e.id);
        }
    }
    let identity = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let mut nodes = Vec::new();
    for node in &project.model.analytical_nodes {
        let indicator = &indicators[&node.id];
        let has_translation = indicator.frame_member_ends + indicator.axial_member_ends > 0;
        let has_rotation = indicator.frame_member_ends > 0;
        let support = supports.get(&node.id);
        let is_slave = slaves.contains(&node.id);
        let in_link = is_slave || masters.contains(&node.id);
        let mut translation = indicator.translation;
        let mut rotation = indicator.rotation;
        let mut dofs = Vec::new();
        let rows = support.map_or(identity, |s| s.spec.frame.rows());
        for dof in Dof::ALL {
            let active = if dof.is_rotation() {
                has_rotation
            } else {
                has_translation || in_link
            };
            let axis = rows[dof.index() % 3];
            let (state_value, source) = if let Some(id) = coupled.get(&(node.id, dof)).copied() {
                counts.coupled += 1;
                (DofState::Coupled { link_id: id }, Some(id))
            } else if !active {
                (DofState::Inactive {}, None)
            } else {
                match support.map(|s| (s.spec.conditions[dof.index()], s.id)) {
                    Some((SupportCondition::Fixed {}, id)) => {
                        counts.restrained += 1;
                        (DofState::Restrained {}, Some(id))
                    }
                    Some((SupportCondition::Spring { stiffness }, id)) => {
                        counts.springs += 1;
                        (
                            DofState::Spring {
                                stiffness_si: stiffness.si(),
                                unit: if dof.is_rotation() { "N·m/rad" } else { "N/m" }.into(),
                            },
                            Some(id),
                        )
                    }
                    Some((SupportCondition::Unilateral { prevents, .. }, id)) => {
                        counts.unilateral += 1;
                        (DofState::Unilateral { prevents }, Some(id))
                    }
                    _ => {
                        counts.free += 1;
                        (DofState::Free {}, None)
                    }
                }
            };
            if active {
                counts.active += 1;
            }
            if let Some(support) = support
                && support.spec.conditions[dof.index()].restrains()
            {
                if !active {
                    diagnostics.push(MechanicsDiagnostic {
                        severity: Severity::Warning,
                        code: "restraint_without_degree".into(),
                        entity_ids: vec![support.id, node.id],
                        message: format!(
                            "O apoio '{}' restringe {} no nó '{}', mas nenhuma barra usa esse grau.",
                            support.spec.name,
                            dof.label(),
                            node.name
                        ),
                        suggestion: "Confira se a restrição é necessária; ela não terá efeito na análise.".into(),
                    });
                } else {
                    let target = if dof.is_rotation() {
                        &mut rotation
                    } else {
                        &mut translation
                    };
                    let v = Vector3::from(axis);
                    *target += v * v.transpose();
                }
            }
            if coupled.contains_key(&(node.id, dof)) {
                let target = if dof.is_rotation() {
                    &mut rotation
                } else {
                    &mut translation
                };
                let v = Vector3::from(identity[dof.index() % 3]);
                *target += v * v.transpose();
            }
            dofs.push(DofEntry {
                dof,
                direction: if support.is_some() {
                    axis
                } else {
                    identity[dof.index() % 3]
                },
                state: state_value,
                source,
            });
        }
        let ends = member_ends.remove(&node.id).unwrap_or_default();
        if in_link && (masters.contains(&node.id) || !has_translation) {
            // A master receives stiffness from its slaves, and a dependent node
            // without bars (e.g. a mass centre) moves with its master; the local
            // test is left to the assembled system to avoid a false mechanism.
            diagnostics.push(MechanicsDiagnostic {
                severity: Severity::Information,
                code: "link_master_checked_globally".into(),
                entity_ids: vec![node.id],
                message: format!(
                    "O nó '{}' participa de vínculo rígido, diafragma ou equação de vínculo; sua estabilidade é conferida no sistema montado.",
                    node.name
                ),
                suggestion: "Nenhuma ação necessária.".into(),
            });
        } else if has_translation {
            for direction in null_directions(&translation) {
                diagnostics.push(MechanicsDiagnostic {
                    severity: Severity::Error,
                    code: "local_translation_mechanism".into(),
                    entity_ids: std::iter::once(node.id).chain(ends.iter().map(|e| e.member_id)).collect(),
                    message: format!(
                        "O nó '{}' pode transladar na direção {} sem resistência das barras ligadas nem de apoio.",
                        node.name,
                        fmt_direction(direction)
                    ),
                    suggestion: "Acrescente barra não alinhada, apoio nessa direção ou mantenha contínuo o grau liberado.".into(),
                });
            }
            if has_rotation {
                for direction in null_directions(&rotation) {
                    let released: Vec<String> = ends
                        .iter()
                        .filter(|e| {
                            !e.axial_only && e.conditions[3..].iter().any(|c| !c.transmits())
                        })
                        .map(|e| format!("'{}'", e.member_name))
                        .collect();
                    diagnostics.push(MechanicsDiagnostic {
                        severity: Severity::Error,
                        code: "duplicate_hinge_mechanism".into(),
                        entity_ids: std::iter::once(node.id).chain(ends.iter().map(|e| e.member_id)).collect(),
                        message: format!(
                            "O nó '{}' pode girar em torno de {} sem resistência: todas as extremidades ligadas estão rotuladas nessa direção ({}) e não há apoio.",
                            node.name,
                            fmt_direction(direction),
                            if released.is_empty() { "nenhuma barra transmite momento".into() } else { released.join(", ") }
                        ),
                        suggestion: "Mantenha contínua uma das extremidades (rótula única equivalente) ou restrinja a rotação no apoio. O Prumo não acrescenta rigidez artificial.".into(),
                    });
                }
            }
        } else if support.is_none() && !is_slave {
            diagnostics.push(MechanicsDiagnostic {
                severity: Severity::Warning,
                code: "isolated_node".into(),
                entity_ids: vec![node.id],
                message: format!(
                    "O nó '{}' não está ligado a barra, apoio ou vínculo.",
                    node.name
                ),
                suggestion: "Ligue o nó a uma barra ou retire-o do modelo analítico.".into(),
            });
        }
        for dof in Dof::ALL {
            if matches!(dofs[dof.index()].state, DofState::Unilateral { .. }) {
                diagnostics.push(MechanicsDiagnostic {
                    severity: Severity::Warning,
                    code: "unilateral_requires_nonlinear".into(),
                    entity_ids: vec![node.id],
                    message: format!(
                        "O grau {} do nó '{}' é unilateral; a análise linear deve recusá-lo até a solução não linear (issue 26).",
                        dof.label(),
                        node.name
                    ),
                    suggestion: "Para análise linear, substitua por restrição bilateral apenas se essa hipótese for justificável.".into(),
                });
            }
        }
        counts.nodes += 1;
        nodes.push(NodeReport {
            node_id: node.id,
            name: node.name.clone(),
            dofs,
            member_ends: ends,
            support_id: support.map(|s| s.id),
        });
    }
    diagnostics.sort_by(|a, b| a.severity.cmp(&b.severity).then(a.code.cmp(&b.code)));
    Ok(MechanicsReport {
        project_id: project.id,
        revision: project.revision,
        length_unit: "m".into(),
        nodes,
        counts,
        diagnostics,
        library: library(),
        engineering_release: false,
    })
}
