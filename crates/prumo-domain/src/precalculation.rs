//! PRU-016..020: mechanical hypotheses, traceable references, staged BIM input,
//! controlled repetition and pre-calculation review. No structural solver is implied.
use crate::identity::{IfcGuid, SourceOrigin};
use crate::model::{PhysicalRole, Point3, PointInput};
use crate::{Discipline, DomainError, ModelState, PhysicalObject, Project, validate_name};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub const KEY: &str = "prumo.precalculation.v1";
const MAX_SOURCES: usize = 100;
const MAX_ELEMENTS: usize = 2_000;
const MAX_BATCH: usize = 500;
const MAX_IFC_HISTORY: usize = 128;
const MAX_ARCHIVED_IFC_CANDIDATES: usize = 16_000;

fn invalid(message: impl Into<String>) -> DomainError {
    DomainError::InvalidModel(message.into())
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Freedom {
    Free {},
    Fixed {},
    Spring {
        #[serde(deserialize_with = "crate::numeric::scalar")]
        stiffness_si: f64,
    },
    CompressionOnly {
        #[serde(deserialize_with = "crate::numeric::scalar")]
        stiffness_si: f64,
    },
}

impl Freedom {
    fn validate(&self) -> Result<(), DomainError> {
        match self {
            Self::Spring { stiffness_si } | Self::CompressionOnly { stiffness_si }
                if !stiffness_si.is_finite() || *stiffness_si <= 0.0 =>
            {
                Err(invalid("A mola precisa de rigidez SI positiva e finita."))
            }
            _ => Ok(()),
        }
    }
    fn restrained(&self) -> bool {
        !matches!(self, Self::Free {})
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NodeSupport {
    pub id: Uuid,
    pub node_id: Uuid,
    /// Proper rotation: local degrees of freedom to engineering coordinates.
    #[serde(deserialize_with = "crate::numeric::matrix3")]
    pub rotation_to_engineering: [[f64; 3]; 3],
    /// Ux, Uy, Uz in N/m; Rx, Ry, Rz in N.m/rad when springs.
    pub freedoms: [Freedom; 6],
    pub justification: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberEnd {
    Start,
    End,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MemberRelease {
    pub id: Uuid,
    pub member_id: Uuid,
    pub end: MemberEnd,
    pub freedoms: [Freedom; 6],
    pub justification: String,
}

/// Rigid kinematic link. The end points are separate nodes, not merged geometry.
/// The eccentricity is the vector from independent to dependent node, in metres.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RigidLink {
    pub id: Uuid,
    pub independent_node_id: Uuid,
    pub dependent_node_id: Uuid,
    pub justification: String,
}

impl RigidLink {
    pub fn eccentricity_m(&self, project: &Project) -> Result<[f64; 3], DomainError> {
        let position = |id| {
            project
                .model
                .analytical_nodes
                .iter()
                .find(|node| node.id == id)
                .map(|node| node.position_m.as_array())
                .ok_or(DomainError::UnknownReference(id))
        };
        let independent = position(self.independent_node_id)?;
        let dependent = position(self.dependent_node_id)?;
        Ok(std::array::from_fn(|i| dependent[i] - independent[i]))
    }

    /// Kinematic map for small rotations: [u_d, theta_d] = T [u_i, theta_i].
    /// This does not add a spring or imply that the surrounding model is stable.
    pub fn small_rotation_map(&self, project: &Project) -> Result<[[f64; 6]; 6], DomainError> {
        let [x, y, z] = self.eccentricity_m(project)?;
        Ok([
            [1.0, 0.0, 0.0, 0.0, z, -y],
            [0.0, 1.0, 0.0, -z, 0.0, x],
            [0.0, 0.0, 1.0, y, -x, 0.0],
            [0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 0.0, 0.0, 1.0],
        ])
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceFormat {
    Dxf,
    PdfVector,
    PdfRaster,
    Image,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Calibration {
    /// First declared distance in drawing coordinates, not pixels guessed as metres.
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub measured_a: f64,
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub actual_a_m: f64,
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub measured_b: f64,
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub actual_b_m: f64,
}

impl Calibration {
    pub fn factors(&self) -> Result<(f64, f64, f64), DomainError> {
        if [
            self.measured_a,
            self.measured_b,
            self.actual_a_m,
            self.actual_b_m,
        ]
        .iter()
        .any(|v| !v.is_finite() || *v <= 0.0)
        {
            return Err(invalid(
                "A calibração exige duas medidas e cotas positivas.",
            ));
        }
        let a = self.actual_a_m / self.measured_a;
        let b = self.actual_b_m / self.measured_b;
        if !a.is_finite() || !b.is_finite() || a > 1e6 || b > 1e6 || a < 1e-9 || b < 1e-9 {
            return Err(invalid("A escala da referência está fora dos limites."));
        }
        let discrepancy = (a - b).abs() / a.max(b);
        Ok((a, b, discrepancy))
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceTrace {
    pub id: Uuid,
    pub layer: String,
    #[serde(deserialize_with = "crate::numeric::vector3")]
    pub a: [f64; 3],
    #[serde(deserialize_with = "crate::numeric::vector3")]
    pub b: [f64; 3],
    pub visible: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DrawingReference {
    pub id: Uuid,
    pub label: String,
    pub format: ReferenceFormat,
    pub sha256: String,
    pub calibration: Calibration,
    #[serde(deserialize_with = "crate::numeric::vector3")]
    pub origin_m: [f64; 3],
    /// Candidate reference geometry, not a structural calculation model.
    pub traces: Vec<ReferenceTrace>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DxfRecord {
    pub source_text: String,
    pub units: crate::dxf_reference::DxfUnits,
    pub layers: Vec<crate::dxf_reference::DxfLayer>,
    pub omissions: BTreeMap<String, usize>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IfcSchema {
    Ifc2x3,
    Ifc4,
    Ifc4x3,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IfcCandidate {
    pub guid: String,
    pub name: String,
    pub entity_type: String,
    #[serde(deserialize_with = "crate::numeric::vector3")]
    pub start_m: [f64; 3],
    #[serde(deserialize_with = "crate::numeric::vector3")]
    pub end_m: [f64; 3],
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IfcReference {
    pub id: Uuid,
    pub label: String,
    pub sha256: String,
    pub schema: IfcSchema,
    pub candidates: Vec<IfcCandidate>,
    /// Staging manifests never certify schema, placement or analytical connectivity.
    pub unknown_entity_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IfcChangeKind {
    Added,
    Changed,
    Removed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IfcFieldChanged {
    Geometry,
    Name,
    EntityType,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct IfcGuidOwner {
    pub guid: String,
    pub entity_id: Uuid,
    pub imported_from_sha256: Option<String>,
    pub retired: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct IfcCandidateChange {
    pub guid: String,
    pub name: String,
    pub kind: IfcChangeKind,
    pub fields_changed: Vec<IfcFieldChanged>,
    pub project_entity_id: Option<Uuid>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct IfcRevisionComparison {
    pub previous_sha256: String,
    pub previous_schema: IfcSchema,
    pub previous_unknown_entity_count: usize,
    pub added: usize,
    pub changed: usize,
    pub removed: usize,
    pub unchanged: usize,
    pub changes: Vec<IfcCandidateChange>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct IfcReferenceReview {
    pub reference_id: Uuid,
    pub current_sha256: String,
    pub archived_revisions: usize,
    pub comparison: Option<IfcRevisionComparison>,
    pub guid_owners: Vec<IfcGuidOwner>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Instance {
    pub source_id: Uuid,
    pub object_id: Uuid,
    pub linked: bool,
    pub overridden: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation_m: Option<Point3>,
    /// Cópia de pavimento: níveis e lote de origem, usados na atualização vinculada.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storey: Option<crate::storey_copy::StoreyLink>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PrecalculationState {
    pub supports: Vec<NodeSupport>,
    pub releases: Vec<MemberRelease>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rigid_links: Vec<RigidLink>,
    pub drawings: Vec<DrawingReference>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dxf_records: BTreeMap<Uuid, DxfRecord>,
    pub ifc: Vec<IfcReference>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ifc_history: Vec<IfcReference>,
    pub instances: Vec<Instance>,
    /// Hipóteses replicadas por cópia de pavimento vinculada, com a origem de cada uma.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub storey_hypotheses: Vec<crate::storey_copy::StoreyHypothesisLink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub starters: Vec<crate::starter::StarterRecord>,
    /// Leitura direta do arquivo IFC atual de cada referência.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ifc_readings: BTreeMap<Uuid, crate::ifc_reader::IfcReading>,
    /// Leitura de PDF e imagem de cada referência, com conferência e propostas.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub drawing_files: BTreeMap<Uuid, crate::drawing_import::DrawingFileRecord>,
    /// Lajes geradas de contornos de referência, com os traços de origem.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contours: Vec<crate::drawing_import::ContourRecord>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum PrecalculationEdit {
    PutSupport {
        support: NodeSupport,
    },
    RemoveSupport {
        id: Uuid,
    },
    PutRelease {
        release: MemberRelease,
    },
    RemoveRelease {
        id: Uuid,
    },
    PutRigidLink {
        link: RigidLink,
    },
    RemoveRigidLink {
        id: Uuid,
    },
    PutDrawing {
        reference: DrawingReference,
        expected_sha256: Option<String>,
    },
    ImportDxf {
        id: Uuid,
        label: String,
        source_text: String,
        expected_sha256: Option<String>,
        calibration: Calibration,
        #[serde(deserialize_with = "crate::numeric::vector3")]
        origin_m: [f64; 3],
    },
    /// PDF vetorial, PDF raster ou PNG, em base64, com calibração e conferência opcional.
    ImportDrawingFile {
        id: Uuid,
        label: String,
        format: ReferenceFormat,
        source_base64: String,
        expected_sha256: Option<String>,
        calibration: Calibration,
        #[serde(deserialize_with = "crate::numeric::vector3")]
        origin_m: [f64; 3],
        #[serde(default)]
        control_points: Vec<crate::raster_reference::ControlPoint>,
        #[serde(default)]
        residual_limit_m: Option<f64>,
        #[serde(default)]
        vectorize: Option<crate::raster_reference::VectorizeOptions>,
        /// Página do PDF, a partir de 1; ausente lê a primeira.
        #[serde(default)]
        page: Option<u32>,
    },
    /// Converte uma sequência fechada de traços conferidos em laje maciça editável.
    PromoteDrawingContour {
        reference_id: Uuid,
        trace_ids: Vec<Uuid>,
        name: String,
        material_id: Uuid,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        thickness_m: f64,
        confirm_dimensions: bool,
    },
    PutIfc {
        reference: IfcReference,
        expected_sha256: Option<String>,
    },
    /// Lê o arquivo IFC completo e registra candidatos, pavimentos, materiais,
    /// georreferência e elementos não interpretados. Não cria peças.
    ImportIfc {
        id: Uuid,
        label: String,
        source_text: String,
        expected_sha256: Option<String>,
    },
    PromoteDrawing {
        reference_id: Uuid,
        trace_id: Uuid,
        name: String,
        material_id: Option<Uuid>,
        confirm_dimensions: bool,
    },
    PromoteDrawingMember {
        reference_id: Uuid,
        trace_id: Uuid,
        member_id: Uuid,
        name: String,
        shape: DrawingMemberShape,
        material_id: Uuid,
        section_id: Uuid,
        confirm_dimensions: bool,
    },
    PromoteIfc {
        reference_id: Uuid,
        guid: String,
        material_id: Option<Uuid>,
        confirm_hypotheses: bool,
    },
    PromoteIfcMember {
        reference_id: Uuid,
        expected_sha256: String,
        guid: String,
        object_id: Uuid,
        material_id: Uuid,
        section_id: Uuid,
        confirm_hypotheses: bool,
    },
    CopyBatch {
        object_ids: Vec<Uuid>,
        translation: PointInput,
        linked: bool,
    },
    SetMaterialBatch {
        object_ids: Vec<Uuid>,
        material_id: Option<Uuid>,
    },
    SetFramingSectionBatch {
        object_ids: Vec<Uuid>,
        section_id: Uuid,
    },
    SetLevelBatch {
        object_ids: Vec<Uuid>,
        level_id: Uuid,
        offset: String,
    },
    RefreshLinkedCopies {
        source_ids: Vec<Uuid>,
    },
    /// Copia peças de um pavimento para outro nível existente, com novas identidades.
    CopyLevel {
        source_level_id: Uuid,
        target_level_id: Uuid,
        object_ids: Vec<Uuid>,
        /// Mantém as cópias ligadas aos geradores de origem para atualização explícita.
        #[serde(default)]
        linked: bool,
    },
    /// Gera um modelo de partida com dimensões informadas e pendências declaradas.
    ApplyStarterTemplate {
        id: Uuid,
        input: crate::starter::StarterInput,
    },
    /// Registra a decisão do projetista sobre uma pendência do modelo de partida.
    DecideStarterPending {
        starter_id: Uuid,
        code: String,
        justification: String,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DrawingMemberShape {
    Beam {},
    Column {
        #[serde(deserialize_with = "crate::numeric::scalar")]
        height_m: f64,
    },
}

pub fn state(project: &Project) -> Result<PrecalculationState, DomainError> {
    project.extensions.get(KEY).map_or_else(
        || Ok(PrecalculationState::default()),
        |value| {
            serde_json::from_value(value.clone())
                .map_err(|e| invalid(format!("Metadados de pré-cálculo inválidos: {e}")))
        },
    )
}

pub(crate) fn rebase_mechanical_coordinates(
    project: &mut Project,
    rotation: nalgebra::Matrix3<f64>,
) -> Result<(), DomainError> {
    if !project.extensions.contains_key(KEY) {
        return Ok(());
    }
    let mut saved = state(project)?;
    if saved.supports.is_empty() && saved.instances.is_empty() {
        return Ok(());
    }
    for support in &mut saved.supports {
        let old = support.rotation_to_engineering;
        support.rotation_to_engineering = std::array::from_fn(|i| {
            std::array::from_fn(|j| (0..3).map(|k| rotation[(i, k)] * old[k][j]).sum())
        });
    }
    for instance in &mut saved.instances {
        if let Some(translation) = instance.translation_m {
            let result = rotation * nalgebra::Vector3::from(translation.as_array());
            instance.translation_m = Some(Point3::try_from([result.x, result.y, result.z])?);
        }
    }
    project.extensions.insert(
        KEY.into(),
        serde_json::to_value(saved).map_err(|e| invalid(e.to_string()))?,
    );
    Ok(())
}

pub(crate) fn mark_local_instance_edits(
    before: &Project,
    after: &mut Project,
) -> Result<(), DomainError> {
    if !after.extensions.contains_key(KEY) {
        return Ok(());
    }
    let mut saved = state(after)?;
    let mut changed = !saved.storey_hypotheses.is_empty()
        && crate::storey_copy::mark_local_hypothesis_edits(
            before,
            &state(before)?,
            after,
            &mut saved,
        );
    let before_objects: BTreeMap<_, _> = before.objects.iter().map(|o| (o.id, o)).collect();
    let after_objects: BTreeMap<_, _> = after.objects.iter().map(|o| (o.id, o)).collect();
    for item in &mut saved.instances {
        if item.linked
            && !item.overridden
            && let Some(old) = before_objects.get(&item.object_id)
            && let Some(new) = after_objects.get(&item.object_id)
            && old != new
        {
            item.overridden = true;
            changed = true;
        }
    }
    if changed {
        after.extensions.insert(
            KEY.into(),
            serde_json::to_value(saved).map_err(|e| invalid(e.to_string()))?,
        );
    }
    Ok(())
}

fn sha_ok(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn good_point(p: [f64; 3]) -> Result<(), DomainError> {
    crate::validate_point(p)
}

fn member_geometry_ok(a: [f64; 3], b: [f64; 3]) -> Result<(), DomainError> {
    good_point(a)?;
    good_point(b)?;
    if (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>() <= 1e-12 {
        return Err(invalid(
            "A candidata tem comprimento nulo ou inferior à tolerância.",
        ));
    }
    Ok(())
}

pub fn validate_project(project: &Project) -> Result<(), DomainError> {
    let s = state(project)?;
    if s.starters.len() > MAX_SOURCES {
        return Err(invalid("Modelos de partida acima do limite do projeto."));
    }
    for id in s.drawing_files.keys() {
        if !s.drawings.iter().any(|reference| reference.id == *id) {
            return Err(invalid(format!(
                "Leitura de desenho {id} sem referência correspondente."
            )));
        }
    }
    for contour in &s.contours {
        if contour.trace_ids.is_empty() || contour.trace_ids.len() > 512 {
            return Err(invalid("Registro de contorno inválido."));
        }
    }
    for id in s.ifc_readings.keys() {
        if !s.ifc.iter().any(|reference| reference.id == *id) {
            return Err(invalid(format!(
                "Leitura IFC {id} sem referência correspondente."
            )));
        }
    }
    let mut starter_ids = BTreeSet::new();
    for starter in &s.starters {
        if starter.id.is_nil() || !starter_ids.insert(starter.id) {
            return Err(invalid("Identidade repetida de modelo de partida."));
        }
        validate_name(&starter.input.name)?;
        for decision in &starter.decisions {
            validate_name(&decision.justification)?;
            validate_name(&decision.actor)?;
            if !starter.pending.iter().any(|p| p.code == decision.code) {
                return Err(invalid(format!(
                    "Decisão sobre pendência não declarada no modelo de partida {}.",
                    starter.id
                )));
            }
        }
    }
    if s.supports.len() > MAX_ELEMENTS
        || s.releases.len() > MAX_ELEMENTS
        || s.rigid_links.len() > MAX_ELEMENTS
        || s.drawings.len() > MAX_SOURCES
        || s.ifc.len() > MAX_SOURCES
        || s.instances.len() > MAX_ELEMENTS
    {
        return Err(DomainError::ModelLimit);
    }
    let mut ids = BTreeSet::new();
    let mut target_nodes = BTreeSet::new();
    for support in &s.supports {
        if support.id.is_nil() || !ids.insert(support.id) {
            return Err(invalid("Identidade repetida de apoio."));
        }
        if !target_nodes.insert(support.node_id) {
            return Err(invalid(format!(
                "Apoios contraditórios no nó {}.",
                support.node_id
            )));
        }
        if !project
            .model
            .analytical_nodes
            .iter()
            .any(|n| n.id == support.node_id)
        {
            return Err(DomainError::UnknownReference(support.node_id));
        }
        crate::model::validate_rotation(support.rotation_to_engineering)?;
        validate_name(&support.justification)?;
        for freedom in &support.freedoms {
            freedom.validate()?;
        }
        if support.freedoms.iter().all(|f| !f.restrained()) {
            return Err(invalid("Apoio integralmente livre não é um vínculo."));
        }
    }
    let mut end_pairs = BTreeSet::new();
    for release in &s.releases {
        if release.id.is_nil() || !ids.insert(release.id) {
            return Err(invalid("Identidade repetida de liberação."));
        }
        if !project
            .model
            .analytical_members
            .iter()
            .any(|m| m.id == release.member_id)
        {
            return Err(DomainError::UnknownReference(release.member_id));
        }
        if !end_pairs.insert((release.member_id, release.end as u8)) {
            return Err(invalid(format!(
                "Liberações conflitantes na extremidade {:?} da barra {}.",
                release.end, release.member_id
            )));
        }
        validate_name(&release.justification)?;
        for freedom in &release.freedoms {
            freedom.validate()?;
        }
    }
    let mut independent_by_dependent = BTreeMap::new();
    let nodes: BTreeSet<_> = project
        .model
        .analytical_nodes
        .iter()
        .map(|node| node.id)
        .collect();
    for link in &s.rigid_links {
        if link.id.is_nil() || !ids.insert(link.id) {
            return Err(invalid("Identidade repetida de ligação rígida."));
        }
        validate_name(&link.justification)?;
        for node in [link.dependent_node_id, link.independent_node_id] {
            if !nodes.contains(&node) {
                return Err(DomainError::UnknownReference(node));
            }
        }
        if target_nodes.contains(&link.dependent_node_id) {
            return Err(invalid(format!(
                "Nó dependente {} já tem apoio. Declare a condição de contorno no nó independente.",
                link.dependent_node_id
            )));
        }
        if independent_by_dependent
            .insert(link.dependent_node_id, link.independent_node_id)
            .is_some()
        {
            return Err(invalid(format!(
                "Nó dependente {} tem duas ligações rígidas.",
                link.dependent_node_id
            )));
        }
    }
    for start in independent_by_dependent.keys() {
        let mut path = BTreeSet::new();
        let mut node = *start;
        while let Some(next) = independent_by_dependent.get(&node) {
            if !path.insert(node) {
                return Err(invalid(format!("Ciclo de ligações rígidas no nó {node}.")));
            }
            node = *next;
        }
    }
    for drawing in &s.drawings {
        if drawing.id.is_nil()
            || !ids.insert(drawing.id)
            || !sha_ok(&drawing.sha256)
            || drawing.traces.len() > MAX_ELEMENTS
        {
            return Err(invalid("Identidade, SHA ou limite de referência inválido."));
        }
        validate_name(&drawing.label)?;
        good_point(drawing.origin_m)?;
        drawing.calibration.factors()?;
        let mut local = BTreeSet::new();
        for trace in &drawing.traces {
            if trace.id.is_nil() || !local.insert(trace.id) {
                return Err(invalid("Traço repetido."));
            }
            validate_name(&trace.layer)?;
            member_geometry_ok(trace.a, trace.b)?;
        }
    }
    let mut total_source_bytes = 0;
    for (id, record) in &s.dxf_records {
        let source = s
            .drawings
            .iter()
            .find(|drawing| drawing.id == *id)
            .ok_or(DomainError::UnknownReference(*id))?;
        total_source_bytes += record.source_text.len();
        if record.source_text.len() > crate::dxf_reference::MAX_DXF_BYTES
            || total_source_bytes > 8 * 1024 * 1024
            || source.format != ReferenceFormat::Dxf
            || crate::canonical::hash_bytes(record.source_text.as_bytes()) != source.sha256
        {
            return Err(invalid(format!(
                "Referência DXF {id}: bytes de origem divergentes ou limite excedido."
            )));
        }
    }
    validate_ifc_history_size(&s.ifc_history)?;
    let mut current_ifc_ids = BTreeSet::new();
    for source in &s.ifc {
        if !ids.insert(source.id) {
            return Err(invalid("Identidade da referência IFC repetida."));
        }
        current_ifc_ids.insert(source.id);
        validate_ifc_reference(source)?;
    }
    for previous in &s.ifc_history {
        if !current_ifc_ids.contains(&previous.id) {
            return Err(invalid("Revisão IFC sem referência atual correspondente."));
        }
        validate_ifc_reference(previous)?;
    }
    let mut children = BTreeSet::new();
    for instance in &s.instances {
        if !children.insert(instance.object_id)
            || instance.source_id == instance.object_id
            || !project.objects.iter().any(|x| x.id == instance.object_id)
            || !project.model.identities.contains_key(&instance.source_id)
        {
            return Err(invalid("Relação de instância inválida ou repetida."));
        }
    }
    Ok(())
}

fn upsert<T: Clone>(
    items: &mut Vec<T>,
    id: Uuid,
    mut identifier: impl FnMut(&T) -> Uuid,
    value: T,
) {
    if let Some(existing) = items.iter_mut().find(|item| identifier(item) == id) {
        *existing = value;
    } else {
        items.push(value);
    }
}

fn update_source<T>(
    items: &mut Vec<T>,
    id: Uuid,
    expected_sha: Option<&str>,
    identifier: impl Fn(&T) -> Uuid,
    sha: impl Fn(&T) -> &str,
    replacement: T,
) -> Result<(), DomainError> {
    if let Some(old) = items.iter_mut().find(|item| identifier(item) == id) {
        if Some(sha(old)) != expected_sha {
            return Err(invalid(
                "A referência mudou. Confirme o SHA anterior para substituir.",
            ));
        }
        *old = replacement;
    } else if expected_sha.is_some() {
        return Err(invalid(
            "Referência não encontrada para a revisão informada.",
        ));
    } else {
        items.push(replacement);
    }
    Ok(())
}

fn validate_ifc_reference(source: &IfcReference) -> Result<(), DomainError> {
    if source.id.is_nil()
        || !sha_ok(&source.sha256)
        || source.candidates.len() > MAX_ELEMENTS
        || source.unknown_entity_count > 100_000
    {
        return Err(invalid("Identidade, SHA ou limite IFC inválido."));
    }
    validate_name(&source.label)?;
    let mut guids = BTreeSet::new();
    for candidate in &source.candidates {
        if IfcGuid::try_from(candidate.guid.clone())?
            .to_uuid()
            .is_nil()
        {
            return Err(DomainError::InvalidIfcGuid);
        }
        validate_name(&candidate.name)?;
        validate_name(&candidate.entity_type)?;
        member_geometry_ok(candidate.start_m, candidate.end_m)?;
        if !guids.insert(&candidate.guid) {
            return Err(invalid(format!(
                "GUID IFC {} duplicado na referência {}.",
                candidate.guid, source.id
            )));
        }
    }
    Ok(())
}

fn validate_ifc_history_size(history: &[IfcReference]) -> Result<(), DomainError> {
    if history.len() > MAX_IFC_HISTORY
        || history.iter().map(|r| r.candidates.len()).sum::<usize>() > MAX_ARCHIVED_IFC_CANDIDATES
    {
        return Err(invalid(
            "Limite do histórico IFC atingido. A nova revisão não foi registrada e o histórico anterior permanece intacto.",
        ));
    }
    Ok(())
}

fn ifc_candidate_index(source: &IfcReference) -> BTreeMap<&str, &IfcCandidate> {
    source
        .candidates
        .iter()
        .map(|c| (c.guid.as_str(), c))
        .collect()
}

fn put_ifc_reference(
    state: &mut PrecalculationState,
    mut replacement: IfcReference,
    expected_sha256: Option<&str>,
) -> Result<(), DomainError> {
    validate_ifc_reference(&replacement)?;
    let mut same_content = false;
    for version in state.ifc.iter().chain(&state.ifc_history) {
        if version.sha256 != replacement.sha256 {
            continue;
        }
        if version.id != replacement.id {
            return Err(invalid(format!(
                "O SHA IFC já pertence à referência {}. Use a referência de origem.",
                version.id
            )));
        }
        if !same_content {
            if version.schema != replacement.schema
                || version.unknown_entity_count != replacement.unknown_entity_count
                || ifc_candidate_index(version) != ifc_candidate_index(&replacement)
            {
                return Err(invalid(
                    "O mesmo SHA IFC não pode identificar conjuntos de candidatos, schemas ou contagens diferentes.",
                ));
            }
            same_content = true;
        }
    }
    replacement.candidates.sort_by(|a, b| a.guid.cmp(&b.guid));
    if let Some(index) = state.ifc.iter().position(|old| old.id == replacement.id) {
        let old = &state.ifc[index];
        if Some(old.sha256.as_str()) != expected_sha256 {
            return Err(invalid(format!(
                "A referência IFC {} mudou. Confira a revisão atual ({}) antes de importar outra.",
                old.id, old.sha256
            )));
        }
        if old.sha256 == replacement.sha256 {
            state.ifc[index].label = replacement.label;
        } else {
            let previous = std::mem::replace(&mut state.ifc[index], replacement);
            state.ifc_history.push(previous);
            validate_ifc_history_size(&state.ifc_history)?;
        }
    } else if expected_sha256.is_some() {
        return Err(invalid(
            "Referência IFC não encontrada para a revisão informada.",
        ));
    } else {
        state.ifc.push(replacement);
    }
    Ok(())
}

fn ifc_guid_owner(
    entity_id: Uuid,
    identity: &crate::identity::EntityIdentity,
) -> Option<IfcGuidOwner> {
    let guid = identity.ifc_guid.as_ref()?;
    let imported_from_sha256 = match &identity.origin {
        SourceOrigin::Imported {
            system, reference, ..
        } if system.eq_ignore_ascii_case("ifc") => Some(reference.clone()),
        _ => None,
    };
    Some(IfcGuidOwner {
        guid: guid.as_str().into(),
        entity_id,
        imported_from_sha256,
        retired: identity.retired_revision.is_some(),
    })
}

fn available_ifc_guid(project: &Project, guid: &str) -> Result<IfcGuid, DomainError> {
    let parsed = IfcGuid::try_from(guid.to_owned())?;
    let owner = project
        .model
        .identities
        .iter()
        .find(|(_, identity)| identity.ifc_guid.as_ref() == Some(&parsed))
        .and_then(|(&id, identity)| ifc_guid_owner(id, identity));
    if let Some(owner) = owner {
        let source_details = owner.imported_from_sha256.as_deref().map_or_else(
            || "sem origem IFC registrada".to_owned(),
            |sha| format!("origem IFC {sha}"),
        );
        let state = if owner.retired { "retirada" } else { "ativa" };
        return Err(invalid(format!(
            "Conflito de GUID IFC {guid}: a identidade {state} {} ({source_details}) já usa este GUID. A reimportação não modifica nem duplica a peça. Confira a divergência antes de editar a identidade existente.",
            owner.entity_id
        )));
    }
    Ok(parsed)
}

/// Supported mapping for a declared IFC axis. No physical geometry is inferred.
pub fn ifc_member_kind(entity_type: &str) -> Option<crate::framing::MemberKind> {
    use crate::framing::MemberKind;
    [
        ("IFCBEAM", MemberKind::Beam),
        ("IFCCOLUMN", MemberKind::Column),
        ("IFCMEMBER", MemberKind::Bar),
    ]
    .into_iter()
    .find_map(|(name, kind)| entity_type.eq_ignore_ascii_case(name).then_some(kind))
}

fn ifc_promotion_target<'a>(
    state: &'a PrecalculationState,
    reference_id: Uuid,
    guid: &str,
    expected_sha256: Option<&str>,
) -> Result<
    (
        &'a IfcReference,
        &'a IfcCandidate,
        crate::framing::MemberKind,
    ),
    DomainError,
> {
    let source = state
        .ifc
        .iter()
        .find(|r| r.id == reference_id)
        .ok_or(DomainError::UnknownReference(reference_id))?;
    if expected_sha256.is_some_and(|expected| expected != source.sha256) {
        return Err(invalid(format!(
            "A referência IFC {reference_id} mudou. Confira a revisão atual ({}) antes de promover.",
            source.sha256
        )));
    }
    let candidate = source
        .candidates
        .iter()
        .find(|c| c.guid == guid)
        .ok_or_else(|| {
            invalid(format!(
                "GUID {guid} não encontrado na referência IFC {reference_id}."
            ))
        })?;
    let kind = ifc_member_kind(&candidate.entity_type).ok_or_else(|| invalid(format!(
            "O tipo IFC {} não representa uma peça estrutural suportada. Mantenha o GUID {guid} como referência.",
            candidate.entity_type
        )))?;
    Ok((source, candidate, kind))
}

fn compare_ifc_revisions(
    previous: &IfcReference,
    current: &IfcReference,
    owners: &BTreeMap<String, IfcGuidOwner>,
) -> IfcRevisionComparison {
    let before = ifc_candidate_index(previous);
    let after = ifc_candidate_index(current);
    let guids = before
        .keys()
        .chain(after.keys())
        .copied()
        .collect::<BTreeSet<_>>();
    let mut report = IfcRevisionComparison {
        previous_sha256: previous.sha256.clone(),
        previous_schema: previous.schema,
        previous_unknown_entity_count: previous.unknown_entity_count,
        added: 0,
        changed: 0,
        removed: 0,
        unchanged: 0,
        changes: Vec::new(),
    };
    for guid in guids {
        let mut fields_changed = Vec::new();
        let (name, kind) = match (before.get(guid), after.get(guid)) {
            (None, Some(new)) => {
                report.added += 1;
                (&new.name, IfcChangeKind::Added)
            }
            (Some(old), None) => {
                report.removed += 1;
                (&old.name, IfcChangeKind::Removed)
            }
            (Some(old), Some(new)) => {
                if old.start_m != new.start_m || old.end_m != new.end_m {
                    fields_changed.push(IfcFieldChanged::Geometry);
                }
                if old.name != new.name {
                    fields_changed.push(IfcFieldChanged::Name);
                }
                if !old.entity_type.eq_ignore_ascii_case(&new.entity_type) {
                    fields_changed.push(IfcFieldChanged::EntityType);
                }
                if fields_changed.is_empty() {
                    report.unchanged += 1;
                    continue;
                }
                report.changed += 1;
                (&new.name, IfcChangeKind::Changed)
            }
            (None, None) => unreachable!("GUIDs come from the union of both revisions"),
        };
        report.changes.push(IfcCandidateChange {
            guid: guid.into(),
            name: name.clone(),
            kind,
            fields_changed,
            project_entity_id: owners.get(guid).map(|owner| owner.entity_id),
        });
    }
    report
}

/// Compare staged IFC revisions without promoting, replacing or retiring any object.
pub fn ifc_reference_reviews(
    project: &Project,
    state: &PrecalculationState,
) -> Vec<IfcReferenceReview> {
    let owners: BTreeMap<_, _> = project
        .model
        .identities
        .iter()
        .filter_map(|(&id, identity)| ifc_guid_owner(id, identity))
        .map(|owner| (owner.guid.clone(), owner))
        .collect();
    state
        .ifc
        .iter()
        .map(|current| {
            let mut archived = state
                .ifc_history
                .iter()
                .filter(|revision| revision.id == current.id);
            IfcReferenceReview {
                reference_id: current.id,
                current_sha256: current.sha256.clone(),
                archived_revisions: archived.clone().count(),
                comparison: archived
                    .next_back()
                    .map(|previous| compare_ifc_revisions(previous, current, &owners)),
                guid_owners: ifc_candidate_index(current)
                    .keys()
                    .filter_map(|guid| owners.get(*guid).cloned())
                    .collect(),
            }
        })
        .collect()
}

struct ImportedMember {
    id: Uuid,
    name: String,
    kind: crate::framing::MemberKind,
    points: ([f64; 3], [f64; 3]),
    material_id: Uuid,
    section_id: Uuid,
    origin: SourceOrigin,
    guid: Option<IfcGuid>,
}

fn promote_parametric_member(
    project: &mut Project,
    record: ImportedMember,
    actor: &str,
    revision: u64,
) -> Result<(), DomainError> {
    use crate::framing::{
        FramingEdit, FramingInput, MemberPath, SectionAlignment, SectionStation, SectionVariation,
    };
    let ImportedMember {
        id,
        name,
        kind,
        points: (a, b),
        material_id,
        section_id,
        origin,
        guid,
    } = record;
    if id.is_nil()
        || project.model.identities.contains_key(&id)
        || project.objects.iter().any(|o| o.id == id)
    {
        return Err(DomainError::DuplicateIdentity(id));
    }
    member_geometry_ok(a, b)?;
    let point = |values| crate::layout::LayoutPoint::Coordinates {
        position: PointInput {
            values,
            unit: crate::LengthUnit::Metre,
        },
    };
    crate::framing::apply(
        project,
        FramingEdit::PutMember {
            id,
            input: Box::new(FramingInput {
                name,
                kind,
                path: MemberPath::Straight {
                    start: point(a),
                    end: point(b),
                },
                material_id,
                sections: vec![SectionStation {
                    fraction: 0.0,
                    section_id,
                }],
                variation: SectionVariation::Constant,
                alignment: SectionAlignment::Centroid,
                eccentricity: PointInput {
                    values: [0.0; 3],
                    unit: crate::LengthUnit::Metre,
                },
                roll_degrees: 0.0,
                connections: [None, None],
            }),
        },
        actor,
        revision,
    )?;
    let identity = project
        .model
        .identities
        .get_mut(&id)
        .ok_or(DomainError::UnknownReference(id))?;
    identity.origin = origin;
    if let Some(guid) = guid {
        identity.ifc_guid = Some(guid);
    }
    Ok(())
}

fn insert_promoted(
    project: &mut Project,
    name: String,
    points: ([f64; 3], [f64; 3]),
    material_id: Option<Uuid>,
    provenance: (SourceOrigin, Option<IfcGuid>),
    actor: &str,
    revision: u64,
) -> Result<(), DomainError> {
    let (a, b) = points;
    let (origin, guid) = provenance;
    validate_name(&name)?;
    member_geometry_ok(a, b)?;
    if let Some(id) = material_id
        && !project.model.materials.iter().any(|m| m.id == id)
    {
        return Err(DomainError::UnknownReference(id));
    }
    let id = Uuid::new_v4();
    project.objects.push(PhysicalObject {
        id,
        name,
        discipline: Discipline::Structure,
        start_m: Point3::try_from(a)?,
        end_m: Point3::try_from(b)?,
        state: ModelState::Modelled,
        role: PhysicalRole::AnalyticalSource,
        material_id,
        environment_id: None,
        extensions: BTreeMap::new(),
    });
    crate::model::record_identity(project, id, actor, revision, true)?;
    let identity = project
        .model
        .identities
        .get_mut(&id)
        .ok_or(DomainError::UnknownReference(id))?;
    identity.origin = origin;
    if let Some(guid) = guid {
        identity.ifc_guid = Some(guid);
    }
    Ok(())
}

pub fn apply(
    project: &mut Project,
    command: PrecalculationEdit,
    actor: &str,
    revision: u64,
) -> Result<(), DomainError> {
    validate_name(actor)?;
    let mut state = state(project)?;
    match command {
        PrecalculationEdit::PutSupport { support } => {
            upsert(&mut state.supports, support.id, |item| item.id, support);
        }
        PrecalculationEdit::RemoveSupport { id } => {
            if !state.supports.iter().any(|item| item.id == id) {
                return Err(DomainError::UnknownReference(id));
            }
            state.supports.retain(|item| item.id != id);
        }
        PrecalculationEdit::PutRelease { release } => {
            upsert(&mut state.releases, release.id, |item| item.id, release);
        }
        PrecalculationEdit::RemoveRelease { id } => {
            if !state.releases.iter().any(|item| item.id == id) {
                return Err(DomainError::UnknownReference(id));
            }
            state.releases.retain(|item| item.id != id);
        }
        PrecalculationEdit::PutRigidLink { link } => {
            upsert(&mut state.rigid_links, link.id, |item| item.id, link);
        }
        PrecalculationEdit::RemoveRigidLink { id } => {
            if !state.rigid_links.iter().any(|item| item.id == id) {
                return Err(DomainError::UnknownReference(id));
            }
            state.rigid_links.retain(|item| item.id != id);
        }
        PrecalculationEdit::PutDrawing {
            reference,
            expected_sha256,
        } => {
            if (state.dxf_records.contains_key(&reference.id)
                || state.drawing_files.contains_key(&reference.id))
                && state.drawings.iter().any(|current| {
                    current.id == reference.id
                        && (current.traces != reference.traces
                            || current.sha256 != reference.sha256
                            || current.format != reference.format)
                })
            {
                return Err(invalid(
                    "Para atualizar a geometria deste DXF, importe o novo conteúdo original.",
                ));
            }
            update_source(
                &mut state.drawings,
                reference.id,
                expected_sha256.as_deref(),
                |r| r.id,
                |r| r.sha256.as_str(),
                reference,
            )?;
        }
        PrecalculationEdit::ImportDxf {
            id,
            label,
            source_text,
            expected_sha256,
            calibration,
            origin_m,
        } => {
            let parsed = crate::dxf_reference::parse_dxf_reference(source_text.as_bytes())?;
            state.drawing_files.remove(&id);
            if parsed.traces.is_empty() {
                return Err(invalid(
                    "Este DXF não contém traços no recorte aceito. Nenhuma referência foi gravada.",
                ));
            }
            let reference = DrawingReference {
                id,
                label,
                format: ReferenceFormat::Dxf,
                sha256: parsed.sha256,
                calibration,
                origin_m,
                traces: parsed.traces,
            };
            update_source(
                &mut state.drawings,
                id,
                expected_sha256.as_deref(),
                |r| r.id,
                |r| r.sha256.as_str(),
                reference,
            )?;
            state.dxf_records.insert(
                id,
                DxfRecord {
                    source_text,
                    units: parsed.units,
                    layers: parsed.layers,
                    omissions: parsed.omissions,
                },
            );
        }
        PrecalculationEdit::ImportDrawingFile {
            id,
            label,
            format,
            source_base64,
            expected_sha256,
            calibration,
            origin_m,
            control_points,
            residual_limit_m,
            vectorize,
            page,
        } => {
            calibration.factors()?;
            let reference = crate::drawing_import::import_drawing_file(
                &mut state,
                crate::drawing_import::DrawingFileInput {
                    id,
                    label,
                    format,
                    source_base64,
                    expected_sha256: expected_sha256.clone(),
                    calibration,
                    origin_m,
                    control_points,
                    residual_limit_m,
                    vectorize,
                    page,
                },
            )?;
            state.dxf_records.remove(&id);
            update_source(
                &mut state.drawings,
                id,
                expected_sha256.as_deref(),
                |r| r.id,
                |r| r.sha256.as_str(),
                reference,
            )?;
        }
        PrecalculationEdit::PromoteDrawingContour {
            reference_id,
            trace_ids,
            name,
            material_id,
            thickness_m,
            confirm_dimensions,
        } => {
            if !confirm_dimensions {
                return Err(invalid(
                    "Confira as cotas e o contorno antes de gerar a laje.",
                ));
            }
            crate::drawing_import::promote_contour(
                project,
                &mut state,
                crate::drawing_import::ContourInput {
                    reference_id,
                    trace_ids,
                    name,
                    material_id,
                    thickness_m,
                },
                actor,
                revision,
            )?;
        }
        PrecalculationEdit::PutIfc {
            reference,
            expected_sha256,
        } => {
            state.ifc_readings.remove(&reference.id);
            put_ifc_reference(&mut state, reference, expected_sha256.as_deref())?;
        }
        PrecalculationEdit::ImportIfc {
            id,
            label,
            source_text,
            expected_sha256,
        } => {
            validate_name(&label)?;
            let reading = crate::ifc_reader::read_ifc(&source_text)
                .map_err(|e| invalid(format!("Arquivo IFC recusado: {e}")))?;
            let reference = IfcReference {
                id,
                label,
                sha256: crate::canonical::hash_bytes(source_text.as_bytes()),
                schema: reading.schema,
                candidates: reading.candidates.clone(),
                unknown_entity_count: reading.uninterpreted.len(),
            };
            put_ifc_reference(&mut state, reference, expected_sha256.as_deref())?;
            state.ifc_readings.insert(id, reading);
        }
        PrecalculationEdit::PromoteDrawing {
            reference_id,
            trace_id,
            name,
            material_id,
            confirm_dimensions,
        } => {
            crate::drawing_import::ensure_promotable(&state, reference_id)?;
            if !confirm_dimensions {
                return Err(invalid("Confira duas cotas antes de promover o traço."));
            }
            let drawing = state
                .drawings
                .iter()
                .find(|r| r.id == reference_id)
                .ok_or(DomainError::UnknownReference(reference_id))?;
            let (_, _, discrepancy) = drawing.calibration.factors()?;
            if discrepancy > 0.01 {
                return Err(invalid(
                    "Escalas discrepantes em mais de 1%. Corrija a referência antes da promoção.",
                ));
            }
            let trace = drawing
                .traces
                .iter()
                .find(|r| r.id == trace_id && r.visible)
                .ok_or(DomainError::UnknownReference(trace_id))?;
            let (scale, _, _) = drawing.calibration.factors()?;
            let mapped = |p: [f64; 3]| {
                [
                    drawing.origin_m[0] + p[0] * scale,
                    drawing.origin_m[1] + p[1] * scale,
                    drawing.origin_m[2] + p[2] * scale,
                ]
            };
            insert_promoted(
                project,
                name,
                (mapped(trace.a), mapped(trace.b)),
                material_id,
                (
                    SourceOrigin::Imported {
                        system: format!("{:?}", drawing.format),
                        reference: drawing.sha256.clone(),
                        external_id: trace.id.to_string(),
                    },
                    None,
                ),
                actor,
                revision,
            )?;
        }
        PrecalculationEdit::PromoteDrawingMember {
            reference_id,
            trace_id,
            member_id,
            name,
            shape,
            material_id,
            section_id,
            confirm_dimensions,
        } => {
            crate::drawing_import::ensure_promotable(&state, reference_id)?;
            if !confirm_dimensions {
                return Err(invalid(
                    "Confira as duas cotas e confirme o traço antes da promoção.",
                ));
            }
            let drawing = state
                .drawings
                .iter()
                .find(|r| r.id == reference_id)
                .ok_or(DomainError::UnknownReference(reference_id))?;
            let (scale, _, discrepancy) = drawing.calibration.factors()?;
            if discrepancy > 0.01 {
                return Err(invalid(
                    "Escalas discrepantes em mais de 1%. Corrija a referência antes da promoção.",
                ));
            }
            let trace = drawing
                .traces
                .iter()
                .find(|r| r.id == trace_id && r.visible)
                .ok_or(DomainError::UnknownReference(trace_id))?;
            let map =
                |p: [f64; 3]| std::array::from_fn(|i| p[i].mul_add(scale, drawing.origin_m[i]));
            let a = map(trace.a);
            let (kind, b) = match shape {
                DrawingMemberShape::Beam {} => (crate::framing::MemberKind::Beam, map(trace.b)),
                DrawingMemberShape::Column { height_m }
                    if height_m.is_finite() && height_m > 1e-6 =>
                {
                    (
                        crate::framing::MemberKind::Column,
                        [a[0], a[1], a[2] + height_m],
                    )
                }
                DrawingMemberShape::Column { .. } => {
                    return Err(invalid("Informe altura positiva em metros para o pilar."));
                }
            };
            let origin = SourceOrigin::Imported {
                system: format!("{:?}", drawing.format),
                reference: drawing.sha256.clone(),
                external_id: trace.id.to_string(),
            };
            if project
                .model
                .identities
                .values()
                .any(|identity| identity.origin == origin && identity.retired_revision.is_none())
            {
                return Err(invalid(
                    "O traço já tem peça promovida nessa revisão da referência.",
                ));
            }
            promote_parametric_member(
                project,
                ImportedMember {
                    id: member_id,
                    name,
                    kind,
                    points: (a, b),
                    material_id,
                    section_id,
                    origin,
                    guid: None,
                },
                actor,
                revision,
            )?;
        }
        PrecalculationEdit::PromoteIfc {
            reference_id,
            guid,
            material_id,
            confirm_hypotheses,
        } => {
            if !confirm_hypotheses {
                return Err(invalid(
                    "A promoção IFC requer confirmação explícita das hipóteses físicas.",
                ));
            }
            let (source, c, _) = ifc_promotion_target(&state, reference_id, &guid, None)?;
            let parsed_guid = available_ifc_guid(project, &guid)?;
            insert_promoted(
                project,
                c.name.clone(),
                (c.start_m, c.end_m),
                material_id,
                (
                    SourceOrigin::Imported {
                        system: "IFC".into(),
                        reference: source.sha256.clone(),
                        external_id: guid,
                    },
                    Some(parsed_guid),
                ),
                actor,
                revision,
            )?;
        }
        PrecalculationEdit::PromoteIfcMember {
            reference_id,
            expected_sha256,
            guid,
            object_id,
            material_id,
            section_id,
            confirm_hypotheses,
        } => {
            if !confirm_hypotheses {
                return Err(invalid(
                    "Confira a geometria, a seção e o material antes de promover a candidata IFC.",
                ));
            }
            let (source, candidate, kind) =
                ifc_promotion_target(&state, reference_id, &guid, Some(&expected_sha256))?;
            let parsed_guid = available_ifc_guid(project, &guid)?;
            promote_parametric_member(
                project,
                ImportedMember {
                    id: object_id,
                    name: candidate.name.clone(),
                    kind,
                    points: (candidate.start_m, candidate.end_m),
                    material_id,
                    section_id,
                    origin: SourceOrigin::Imported {
                        system: "IFC".into(),
                        reference: source.sha256.clone(),
                        external_id: guid,
                    },
                    guid: Some(parsed_guid),
                },
                actor,
                revision,
            )?;
        }
        PrecalculationEdit::CopyBatch {
            object_ids,
            translation,
            linked,
        } => {
            if object_ids.is_empty()
                || object_ids.len() > MAX_BATCH
                || object_ids.iter().collect::<BTreeSet<_>>().len() != object_ids.len()
            {
                return Err(invalid(
                    "Selecione de 1 a 500 peças distintas para a cópia.",
                ));
            }
            let delta = translation.to_si()?.as_array();
            for source_id in object_ids {
                let mut object = project
                    .objects
                    .iter()
                    .find(|x| x.id == source_id)
                    .ok_or(DomainError::UnknownReference(source_id))?
                    .clone();
                if !object.extensions.is_empty() {
                    return Err(invalid(
                        "Peça com gerador paramétrico: copie pelo comando específico da geometria.",
                    ));
                }
                let id = Uuid::new_v4();
                object.id = id;
                object.name = format!("{} cópia", object.name);
                validate_name(&object.name)?;
                let offset = |p: Point3| -> Result<Point3, DomainError> {
                    let a = p.as_array();
                    Point3::try_from([a[0] + delta[0], a[1] + delta[1], a[2] + delta[2]])
                };
                object.start_m = offset(object.start_m)?;
                object.end_m = offset(object.end_m)?;
                project.objects.push(object);
                crate::model::record_identity(project, id, actor, revision, true)?;
                project
                    .model
                    .identities
                    .get_mut(&id)
                    .expect("registered")
                    .origin = SourceOrigin::Derived {
                    operation: format!("copy_from:{source_id}"),
                };
                state.instances.push(Instance {
                    source_id,
                    object_id: id,
                    linked,
                    overridden: false,
                    translation_m: Some(Point3::try_from(delta)?),
                    storey: None,
                });
            }
        }
        PrecalculationEdit::SetMaterialBatch {
            object_ids,
            material_id,
        } => {
            if object_ids.is_empty()
                || object_ids.len() > MAX_BATCH
                || object_ids.iter().collect::<BTreeSet<_>>().len() != object_ids.len()
            {
                return Err(invalid("Selecione de 1 a 500 peças distintas para editar."));
            }
            if let Some(id) = material_id
                && !project.model.materials.iter().any(|m| m.id == id)
            {
                return Err(DomainError::UnknownReference(id));
            }
            for id in object_ids {
                let object = project
                    .objects
                    .iter()
                    .find(|o| o.id == id)
                    .ok_or(DomainError::UnknownReference(id))?;
                if material_id.is_some()
                    && crate::catalogue::assignments(object)?
                        .contains_key(&crate::catalogue::CatalogKind::Material)
                {
                    return Err(invalid(format!(
                        "Peça {id}: remova explicitamente o material de catálogo antes da alteração em lote."
                    )));
                }
                if let Some(mut member) = crate::framing::metadata(object)? {
                    member.input.material_id = material_id.ok_or_else(|| {
                        invalid(format!("Peça {id}: o gerador exige material explícito."))
                    })?;
                    crate::framing::apply(
                        project,
                        crate::framing::FramingEdit::PutMember {
                            id,
                            input: Box::new(member.input),
                        },
                        actor,
                        revision,
                    )?;
                } else {
                    project
                        .objects
                        .iter_mut()
                        .find(|o| o.id == id)
                        .ok_or(DomainError::UnknownReference(id))?
                        .material_id = material_id;
                }
                // An explicit choice also establishes an exception when the
                // selected value matches the current source value.
                if let Some(instance) = state.instances.iter_mut().find(|x| x.object_id == id) {
                    instance.overridden = true;
                }
            }
        }
        PrecalculationEdit::SetFramingSectionBatch {
            object_ids,
            section_id,
        } => {
            if object_ids.is_empty()
                || object_ids.len() > MAX_BATCH
                || object_ids.iter().collect::<BTreeSet<_>>().len() != object_ids.len()
            {
                return Err(invalid(
                    "Selecione de 1 a 500 peças distintas para alterar seções.",
                ));
            }
            for id in object_ids {
                let object = project
                    .objects
                    .iter()
                    .find(|object| object.id == id)
                    .ok_or(DomainError::UnknownReference(id))?;
                let mut member = crate::framing::metadata(object)?.ok_or_else(|| {
                    invalid(format!(
                        "Peça {id} não pertence ao gerador de pilares, vigas ou barras."
                    ))
                })?;
                for station in &mut member.input.sections {
                    station.section_id = section_id;
                }
                crate::framing::apply(
                    project,
                    crate::framing::FramingEdit::PutMember {
                        id,
                        input: Box::new(member.input),
                    },
                    actor,
                    revision,
                )?;
            }
        }
        PrecalculationEdit::SetLevelBatch {
            object_ids,
            level_id,
            offset,
        } => {
            if object_ids.is_empty()
                || object_ids.len() > MAX_BATCH
                || object_ids.iter().collect::<BTreeSet<_>>().len() != object_ids.len()
            {
                return Err(invalid(
                    "Selecione de 1 a 500 peças distintas para alterar o nível.",
                ));
            }
            let bindings: BTreeSet<_> = crate::layout::state(project)?
                .bindings
                .into_iter()
                .map(|item| item.object_id)
                .collect();
            for object_id in object_ids {
                if bindings.contains(&object_id) {
                    crate::layout::apply(
                        project,
                        crate::layout::LayoutEdit::UnbindObject { object_id },
                        actor,
                        revision,
                    )?;
                }
                crate::layout::apply(
                    project,
                    crate::layout::LayoutEdit::BindObject {
                        object_id,
                        level_id,
                        offset: offset.clone(),
                    },
                    actor,
                    revision,
                )?;
            }
        }
        PrecalculationEdit::CopyLevel {
            source_level_id,
            target_level_id,
            object_ids,
            linked,
        } => {
            crate::storey_copy::copy_storey(
                project,
                &mut state,
                crate::storey_copy::StoreyCopyInput {
                    source_level_id,
                    target_level_id,
                    object_ids: &object_ids,
                    linked,
                },
                actor,
                revision,
            )?;
        }
        PrecalculationEdit::ApplyStarterTemplate { id, input } => {
            if state.starters.iter().any(|item| item.id == id)
                || project.model.identities.contains_key(&id)
            {
                return Err(DomainError::DuplicateIdentity(id));
            }
            let record = crate::starter::apply_starter(project, id, input, actor, revision)?;
            state.starters.push(record);
        }
        PrecalculationEdit::DecideStarterPending {
            starter_id,
            code,
            justification,
        } => {
            validate_name(&justification)?;
            let starter = state
                .starters
                .iter_mut()
                .find(|item| item.id == starter_id)
                .ok_or(DomainError::UnknownReference(starter_id))?;
            if !starter.pending.iter().any(|item| item.code == code) {
                return Err(invalid(format!(
                    "O modelo de partida {starter_id} não declara a pendência \"{code}\"."
                )));
            }
            if starter.decisions.iter().any(|item| item.code == code) {
                return Err(invalid(format!(
                    "A pendência \"{code}\" já tem decisão registrada."
                )));
            }
            starter.decisions.push(crate::starter::StarterDecision {
                code,
                justification,
                actor: actor.into(),
                revision,
            });
        }
        PrecalculationEdit::RefreshLinkedCopies { source_ids } => {
            let selected: BTreeSet<_> = source_ids.iter().copied().collect();
            if selected.is_empty()
                || selected.len() != source_ids.len()
                || selected.len() > MAX_BATCH
            {
                return Err(invalid(
                    "Selecione de 1 a 500 origens distintas para atualizar as cópias.",
                ));
            }
            // The input snapshot is frozen before applying the batch. Updating an
            // upstream source and a descendant in one call does not imply cascade.
            let originals: BTreeMap<_, _> = project
                .objects
                .iter()
                .filter(|o| selected.contains(&o.id))
                .map(|o| (o.id, o.clone()))
                .collect();
            if let Some(missing) = selected.iter().find(|id| !originals.contains_key(id)) {
                return Err(DomainError::UnknownReference(*missing));
            }
            // Cópias de pavimento recriam o gerador paramétrico no nível de destino.
            crate::storey_copy::refresh_storey_copies(
                project, &mut state, &selected, actor, revision,
            )?;
            for instance in state.instances.iter().filter(|item| {
                item.linked
                    && !item.overridden
                    && item.storey.is_none()
                    && selected.contains(&item.source_id)
            }) {
                let source = &originals[&instance.source_id];
                let target = project
                    .objects
                    .iter_mut()
                    .find(|o| o.id == instance.object_id)
                    .ok_or(DomainError::UnknownReference(instance.object_id))?;
                if !source.extensions.is_empty() || !target.extensions.is_empty() {
                    return Err(invalid(format!(
                        "Cópia {} ou origem com gerador/atribuição própria. Atualização automática não é suportada.",
                        target.id
                    )));
                }
                let offset = instance.translation_m.ok_or_else(|| invalid(format!("Cópia antiga {} sem deslocamento de origem registrado. Recrie a cópia para sincronizá-la.", target.id)))?.as_array();
                let shifted = |point: Point3| {
                    let p = point.as_array();
                    Point3::try_from(std::array::from_fn(|i| p[i] + offset[i]))
                };
                target.start_m = shifted(source.start_m)?;
                target.end_m = shifted(source.end_m)?;
                target.material_id = source.material_id;
            }
        }
    }
    project.extensions.insert(
        KEY.into(),
        serde_json::to_value(state).map_err(|e| invalid(e.to_string()))?,
    );
    validate_project(project)
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Blocker,
    Warning,
    Info,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    pub stage: String,
    pub code: String,
    pub severity: Severity,
    pub entity_id: Option<Uuid>,
    pub explanation: String,
    pub consequence: String,
    pub suggested_action: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub project_id: Uuid,
    pub revision: u64,
    pub stages: Vec<String>,
    pub findings: Vec<Finding>,
    pub ready_for_engineering_calculation: bool,
    pub calculation_approved: bool,
}

fn finding(
    stage: &str,
    code: &str,
    severity: Severity,
    entity_id: Option<Uuid>,
    explanation: &str,
    consequence: &str,
    suggested_action: &str,
) -> Finding {
    Finding {
        stage: stage.into(),
        code: code.into(),
        severity,
        entity_id,
        explanation: explanation.into(),
        consequence: consequence.into(),
        suggested_action: suggested_action.into(),
    }
}

#[path = "precalculation_load_path.rs"]
mod load_path;

pub fn review(project: &Project) -> Result<Review, DomainError> {
    let state = state(project)?;
    let mut findings = Vec::new();
    let has_structural_model = !project.model.analytical_members.is_empty()
        || project.objects.iter().any(|object| {
            object.discipline == Discipline::Structure
                && object.role == PhysicalRole::AnalyticalSource
        });
    if !has_structural_model {
        findings.push(finding(
            "projeto",
            "empty_model",
            Severity::Blocker,
            None,
            "Nenhuma peça estrutural analítica foi modelada.",
            "Referências, elementos visuais e objetos de instalações não formam um modelo estrutural.",
            "Insira ou promova peças estruturais e registre a hipótese analítica correspondente.",
        ));
    }
    for starter in &state.starters {
        for item in starter.open_pending() {
            findings.push(Finding {
                stage: "projeto".into(),
                code: format!("starter_pending:{}", item.code),
                severity: Severity::Blocker,
                entity_id: Some(starter.id),
                explanation: format!(
                    "Modelo de partida \"{}\": {}",
                    starter.input.name, item.description
                ),
                consequence: "O modelo de partida não define esse dado. Sem decisão registrada, o modelo não segue para cálculo.".into(),
                suggested_action: "Complete o dado no modelo e registre a decisão com justificativa no painel de revisão.".into(),
            });
        }
    }
    match crate::storey_copy::linked_status(project, &state)? {
        crate::storey_copy::LinkedStatus::Stale(pairs, hypotheses) => {
            for change in hypotheses {
                let kind = change.kind.label();
                let explanation = match (change.source_id, change.copy_id) {
                    (Some(source), Some(_)) => format!(
                        "Cópia vinculada: a hipótese de {kind} difere da hipótese atual da origem {source}."
                    ),
                    (Some(source), None) => format!(
                        "Cópia vinculada: a hipótese de {kind} {source} existe na origem e ainda não existe na cópia."
                    ),
                    (None, _) => format!(
                        "Cópia vinculada: a hipótese de {kind} não existe mais na origem e permanece na cópia."
                    ),
                };
                findings.push(Finding {
                    stage: "vínculos".into(),
                    code: "linked_copy_hypothesis_outdated".into(),
                    severity: Severity::Warning,
                    entity_id: Some(change.copy_id.unwrap_or(change.anchor_id)),
                    explanation,
                    consequence: "A hipótese mecânica do pavimento copiado difere da origem até a atualização explícita.".into(),
                    suggested_action: "Atualize as cópias vinculadas, ou edite a hipótese da cópia para registrá-la como exceção local.".into(),
                });
            }
            for (source, copy) in pairs {
                findings.push(Finding {
                    stage: "geometria".into(),
                    code: "linked_copy_outdated".into(),
                    severity: Severity::Warning,
                    entity_id: Some(copy),
                    explanation: format!(
                        "A cópia vinculada não acompanha a versão atual da origem {source}."
                    ),
                    consequence: "Geometria, seção ou material da cópia diferem da origem até a atualização explícita.".into(),
                    suggested_action: "Confira a prévia e atualize as cópias vinculadas, ou edite a cópia para registrá-la como exceção.".into(),
                });
            }
        }
        crate::storey_copy::LinkedStatus::Blocked(reason) => findings.push(Finding {
            stage: "geometria".into(),
            code: "linked_copy_refresh_blocked".into(),
            severity: Severity::Warning,
            entity_id: None,
            explanation: format!("A atualização das cópias vinculadas seria recusada: {reason}"),
            consequence: "As cópias vinculadas permanecem na versão anterior da origem.".into(),
            suggested_action: "Corrija a origem ou edite a cópia para registrá-la como exceção."
                .into(),
        }),
    }
    for obj in &project.objects {
        if obj.discipline == Discipline::Structure
            && obj.role == PhysicalRole::AnalyticalSource
            && obj.material_id.is_none()
            && !crate::catalogue::assignments(obj)?
                .contains_key(&crate::catalogue::CatalogKind::Material)
        {
            findings.push(finding(
                "materiais",
                "missing_material",
                Severity::Blocker,
                Some(obj.id),
                "Peça estrutural sem material associado.",
                "Rigidez e peso próprio não podem ser determinados.",
                "Escolha um material do catálogo e registre sua origem.",
            ));
        }
    }
    let attached_nodes = load_path::inspect(project, &state, &mut findings)?;
    let mut coordinates = BTreeMap::new();
    for node in &project.model.analytical_nodes {
        let pos = node.position_m.as_array();
        let key = [pos[0].to_bits(), pos[1].to_bits(), pos[2].to_bits()];
        if let Some(previous) = coordinates.insert(key, node.id) {
            findings.push(finding(
                "geometria",
                "coincident_nodes",
                Severity::Warning,
                Some(node.id),
                "Nós diferentes ocupam as mesmas coordenadas.",
                "Peças podem parecer conectadas sem compartilhar nó.",
                &format!(
                    "Inspecione os nós {previous} e {} e vincule-os explicitamente.",
                    node.id
                ),
            ));
        }
        if !attached_nodes.contains(&node.id) {
            findings.push(finding(
                "geometria",
                "disconnected_node",
                Severity::Blocker,
                Some(node.id),
                "Nó analítico sem barra ou vínculo rígido conectado.",
                "A transferência de esforços está indefinida.",
                "Conecte o nó explicitamente à geometria estrutural pertinente e confira suas liberações.",
            ));
        }
    }
    let mut actions = BTreeSet::new();
    if has_structural_model
        && project
            .model
            .actions
            .iter()
            .all(|action| action.force.si() == [0.0; 3] && action.couple.si() == [0.0; 3])
    {
        findings.push(finding(
            "ações",
            "no_declared_actions",
            Severity::Blocker,
            None,
            "O modelo não tem ações nodais declaradas com valor diferente de zero.",
            "Esta revisão não supõe peso próprio automático nem entradas de carga ausentes.",
            "Registre a força ou o momento e o nó onde a ação é aplicada.",
        ));
    }
    for action in &project.model.actions {
        let signature = serde_json::to_string(&(
            action.application_node_id,
            &action.force,
            &action.couple,
            &action.frame,
        ))
        .map_err(|e| invalid(e.to_string()))?;
        if !actions.insert(signature) {
            findings.push(finding(
                "ações",
                "duplicate_action",
                Severity::Blocker,
                Some(action.id),
                "A mesma ação nodal foi informada mais de uma vez.",
                "Há risco de somar cargas duplicadas.",
                "Remova a carga duplicada ou documente situações distintas.",
            ));
        }
    }
    for support in &state.supports {
        if support
            .freedoms
            .iter()
            .any(|f| matches!(f, Freedom::CompressionOnly { .. }))
        {
            findings.push(finding(
                "vínculos",
                "unilateral_support",
                Severity::Warning,
                Some(support.node_id),
                "Apoio unilateral declarado.",
                "Exige análise não linear ainda indisponível.",
                "Não interprete o vínculo como apoio bilateral linear.",
            ));
        }
    }
    for member in &project.model.analytical_members {
        let ends: Vec<_> = state
            .releases
            .iter()
            .filter(|r| r.member_id == member.id)
            .collect();
        if ends.len() == 2
            && ends
                .iter()
                .all(|r| r.freedoms.iter().all(|d| !d.restrained()))
        {
            findings.push(finding(
                "vínculos",
                "double_release_mechanism",
                Severity::Blocker,
                Some(member.id),
                "As duas extremidades foram liberadas em todos os graus de liberdade.",
                "O membro pode produzir um mecanismo sem rigidez.",
                "Defina vínculos físicos consistentes; não estabilize artificialmente.",
            ));
        }
    }
    if !project.model.analytical_nodes.is_empty() && state.supports.is_empty() {
        findings.push(finding(
            "vínculos",
            "no_support",
            Severity::Blocker,
            None,
            "Nenhum apoio analítico foi declarado.",
            "A estrutura não possui condições de contorno verificáveis.",
            "Informe apoios e suas restrições por grau de liberdade.",
        ));
    }
    for drawing in &state.drawings {
        if drawing.calibration.factors()?.2 > 0.01 {
            findings.push(finding(
                "geometria",
                "distorted_reference",
                Severity::Blocker,
                Some(drawing.id),
                "As duas cotas de calibração da referência divergem mais de 1%.",
                "A escala pode distorcer dimensões de peças promovidas.",
                "Corrija orientação, escala ou a origem do desenho antes da promoção.",
            ));
        }
    }
    for source in &state.ifc {
        findings.push(finding(
            "revisão",
            "ifc_staging_only",
            Severity::Info,
            Some(source.id),
            "Candidatos IFC em estágio de referência, sem validação completa de schema.",
            "A geometria recebida não prova conectividade ou modelo analítico.",
            "Confira GUIDs, unidades, localização e materiais antes da promoção.",
        ));
    }
    findings.push(finding(
        "revisão",
        "solver_unavailable",
        Severity::Info,
        None,
        "Cálculo estrutural de projeto ainda não foi implementado.",
        "Concluir as verificações de modelagem não certifica esforços nem dimensionamento.",
        "Somente uma etapa futura de solver qualificado poderá produzir resultados.",
    ));
    findings.sort_by_key(|finding| {
        let priority = match finding.severity {
            Severity::Blocker => 0,
            Severity::Warning => 1,
            Severity::Info => 2,
        };
        (priority, finding.entity_id)
    });
    Ok(Review {
        project_id: project.id,
        revision: project.revision,
        stages: [
            "projeto",
            "geometria",
            "vínculos",
            "materiais",
            "ações",
            "revisão",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
        ready_for_engineering_calculation: !findings
            .iter()
            .any(|f| f.severity == Severity::Blocker)
            && has_structural_model,
        calculation_approved: false,
        findings,
    })
}
