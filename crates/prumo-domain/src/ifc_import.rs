//! PRU-018: IFC import as an identified reference set and controlled promotion.
//!
//! An imported IFC file never becomes an analytical model by itself. Its
//! products are kept as reference elements keyed by their IFC GlobalId, with
//! type, level, material, properties and geometry in metres in the project
//! coordinates, plus a report of missing data and known losses. Only an
//! explicit promotion command, with material and section chosen by the user,
//! creates editable Prumo objects; each keeps the source GUID.
use crate::identity::{IfcGuid, SourceOrigin};
use crate::model::record_identity;
use crate::units::Point3;
use crate::{DomainError, Project, validate_name};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use thiserror::Error;
use uuid::Uuid;

mod promote;
mod read;
pub mod step;

pub use promote::{
    PromotionItem, PromotionPreview, PromotionRecord, PromotionTarget, SectionChoice,
    preview_promotion,
};
pub use read::{interpret, parse_source};

pub const IFC_KEY: &str = "prumo.ifc.v1";
/// Text accepted in one import command. The command journal admits 4 MiB.
pub const MAX_SOURCE_BYTES: usize = 3 * 1024 * 1024;
pub const MAX_ENTITIES: usize = 100_000;
/// Reference elements kept per project, across all sources.
pub const MAX_REFERENCE_ELEMENTS: usize = 20_000;
pub const MAX_SOURCES: usize = 64;
pub const MAX_PROPERTIES_PER_ELEMENT: usize = 512;
/// Endpoint tolerance accepted for an explicit coincident-end connection rule.
pub const MAX_CONNECTION_TOLERANCE_M: f64 = 0.05;

#[derive(Clone, Debug, Error, PartialEq)]
pub enum IfcError {
    #[error("Arquivo IFC recusado por limite de consumo: {0}.")]
    ResourceLimit(String),
    #[error("Sintaxe STEP inválida no byte {offset}: {reason}.")]
    Syntax { offset: usize, reason: String },
    #[error("Instância STEP #{0} repetida.")]
    DuplicateInstance(u64),
    #[error("Referência inválida: #{from} aponta para #{to}, que não existe no arquivo.")]
    DanglingReference { from: u64, to: u64 },
    #[error("Ciclo de referências passando por #{0}.")]
    ReferenceCycle(u64),
    #[error("Schema IFC não declarado ou fora dos perfis IFC2X3, IFC4 e IFC4X3: {0}.")]
    UnsupportedSchema(String),
    #[error("Unidade de comprimento ausente ou não suportada: {0}.")]
    Unit(String),
    #[error("Entidade #{id} ({entity}) inválida: {reason}.")]
    Entity {
        id: u64,
        entity: String,
        reason: String,
    },
    #[error("GlobalId repetido no arquivo: {0}. Identidades de origem precisam ser únicas.")]
    DuplicateGuid(String),
}

impl From<IfcError> for DomainError {
    fn from(error: IfcError) -> Self {
        DomainError::InvalidModel(format!("Importação IFC recusada: {error}"))
    }
}

fn invalid(message: impl Into<String>) -> DomainError {
    DomainError::InvalidModel(message.into())
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IfcSchema {
    Ifc2x3,
    Ifc4,
    Ifc4x3,
}
impl IfcSchema {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ifc2x3 => "IFC2X3",
            Self::Ifc4 => "IFC4",
            Self::Ifc4x3 => "IFC4X3",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IfcHeader {
    /// Schema identifier exactly as declared in FILE_SCHEMA.
    pub declared_schema: String,
    pub file_name: String,
    pub time_stamp: String,
    pub preprocessor_version: String,
    pub originating_system: String,
    pub description: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LengthUnitInfo {
    /// For example "metre", "millimetre", "foot", "inch".
    pub name: String,
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub metres_per_unit: f64,
    pub step_id: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum IfcGeoreference {
    /// IFC4 and later: IfcMapConversion with IfcProjectedCRS.
    MapConversion {
        crs_name: String,
        geodetic_datum: Option<String>,
        vertical_datum: Option<String>,
        map_projection: Option<String>,
        map_zone: Option<String>,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        eastings_m: f64,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        northings_m: f64,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        orthogonal_height_m: f64,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        x_axis_abscissa: f64,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        x_axis_ordinate: f64,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        scale: f64,
        /// How map-unit values were converted to metres.
        map_unit: String,
    },
    /// IfcSite reference position (also the only option in IFC2X3).
    SiteReference {
        site_guid: IfcGuid,
        latitude_degrees: Option<f64>,
        longitude_degrees: Option<f64>,
        elevation_m: Option<f64>,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IfcStorey {
    pub guid: IfcGuid,
    pub name: String,
    /// Elevation attribute, converted to metres; absent when the file omits it.
    pub elevation_m: Option<f64>,
    /// Height of the storey placement origin, in project metres.
    pub placement_z_m: Option<f64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ElementCategory {
    Column,
    Beam,
    Member,
    Slab,
    Wall,
    Plate,
    Foundation,
    StructuralCurveMember,
    StructuralPointConnection,
    StructuralOther,
    Installation,
    Opening,
    Spatial,
    Architectural,
    /// Rooted entity whose type is not in the reader's table.
    Unknown,
}
impl ElementCategory {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Column => "pilar",
            Self::Beam => "viga",
            Self::Member => "barra",
            Self::Slab => "laje",
            Self::Wall => "parede",
            Self::Plate => "placa",
            Self::Foundation => "fundação",
            Self::StructuralCurveMember => "barra analítica IFC",
            Self::StructuralPointConnection => "nó analítico IFC",
            Self::StructuralOther => "item analítico IFC",
            Self::Installation => "instalação",
            Self::Opening => "abertura",
            Self::Spatial => "espacial",
            Self::Architectural => "arquitetônico",
            Self::Unknown => "desconhecido",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum IfcProfile {
    Rectangle {
        #[serde(deserialize_with = "crate::numeric::scalar")]
        x_dim_m: f64,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        y_dim_m: f64,
    },
    Circle {
        #[serde(deserialize_with = "crate::numeric::scalar")]
        radius_m: f64,
    },
    IShape {
        #[serde(deserialize_with = "crate::numeric::scalar")]
        overall_width_m: f64,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        overall_depth_m: f64,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        web_thickness_m: f64,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        flange_thickness_m: f64,
        fillet_radius_m: Option<f64>,
    },
    /// Closed polygon in profile axes, relative to the polygon centroid.
    Polygon { points_m: Vec<[f64; 2]> },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExtrusionGeometry {
    pub profile: IfcProfile,
    pub profile_entity: String,
    pub profile_name: Option<String>,
    /// World position of the profile centre (or polygon centroid) at the start.
    pub axis_start_m: Point3,
    pub axis_end_m: Point3,
    /// World directions of the profile x and y axes.
    pub profile_x: [f64; 3],
    pub profile_y: [f64; 3],
    /// Unit world extrusion direction.
    pub direction: [f64; 3],
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub depth_m: f64,
    /// True when the extrusion direction is normal to the profile plane.
    pub normal_extrusion: bool,
    /// Operations of the source representation not reproduced here.
    pub ignored_operations: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
// Stored data, built once per element; boxing would only add indirection.
#[allow(clippy::large_enum_variant)]
pub enum IfcGeometry {
    Extrusion(ExtrusionGeometry),
    /// Analytical topology of IfcStructuralCurveMember (edge) in project metres.
    Edge {
        start_m: Point3,
        end_m: Point3,
    },
    /// IfcStructuralPointConnection (vertex) in project metres.
    Vertex {
        position_m: Point3,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum IfcMaterial {
    Single {
        name: String,
    },
    LayerSet {
        name: Option<String>,
        layers: Vec<IfcMaterialLayer>,
    },
    ProfileSet {
        name: Option<String>,
        profiles: Vec<IfcMaterialProfile>,
    },
    List {
        names: Vec<String>,
    },
    Constituents {
        name: Option<String>,
        names: Vec<String>,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IfcMaterialLayer {
    pub material: Option<String>,
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub thickness_m: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IfcMaterialProfile {
    pub material: Option<String>,
    pub profile_name: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum IfcValue {
    Text(String),
    Number(f64),
    Integer(i64),
    Boolean(bool),
    Logical(Option<bool>),
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IfcProperty {
    /// IFC measure or value type, for example IFCLABEL or IFCLENGTHMEASURE.
    pub value_type: String,
    /// As written in the file; measures keep the file units (see `source_units`).
    pub value: IfcValue,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceElement {
    pub guid: IfcGuid,
    pub ifc_type: String,
    pub category: ElementCategory,
    /// False when the type is unknown to this reader; it is still kept.
    pub recognized: bool,
    pub step_id: u64,
    pub name: Option<String>,
    pub object_type: Option<String>,
    pub tag: Option<String>,
    pub predefined_type: Option<String>,
    pub container_guid: Option<IfcGuid>,
    pub storey_guid: Option<IfcGuid>,
    pub parent_guid: Option<IfcGuid>,
    pub type_guid: Option<IfcGuid>,
    pub material: Option<IfcMaterial>,
    /// Property set name → property name → value.
    pub properties: BTreeMap<String, BTreeMap<String, IfcProperty>>,
    /// Placement origin in project metres when the placement chain is resolved.
    pub placement_m: Option<Point3>,
    pub geometry: Option<IfcGeometry>,
    /// Data the file does not provide, or this reader could not interpret.
    pub missing: Vec<String>,
    /// Digest of the interpreted content, without STEP instance numbers.
    pub content_sha256: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct KnownLoss {
    pub entity: String,
    pub count: usize,
    pub reason: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InterpretedFile {
    pub schema: IfcSchema,
    pub header: IfcHeader,
    pub project_guid: IfcGuid,
    pub project_name: Option<String>,
    pub length_unit: LengthUnitInfo,
    pub georeference: Vec<IfcGeoreference>,
    pub storeys: Vec<IfcStorey>,
    pub elements: Vec<ReferenceElement>,
    pub losses: Vec<KnownLoss>,
    pub warnings: Vec<String>,
    pub entity_count: usize,
    pub content_sha256: String,
    pub byte_count: usize,
}

/// An imported file revision kept as a reference, never as a validated model.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IfcSource {
    pub id: Uuid,
    pub name: String,
    /// Number of times this source was imported (1 for the first import).
    pub import_count: u32,
    pub imported_revision: u64,
    pub file: InterpretedFile,
    pub promotions: Vec<PromotionRecord>,
    /// Constant reminder for consumers: a reference set is not an analytical model.
    pub analytical_status: AnalyticalStatus,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalyticalStatus {
    ReferenceNotValidated,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IfcState {
    pub sources: Vec<IfcSource>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    /// Keep the promoted Prumo object as it is; the reference is updated.
    KeepLocal,
    /// Rebuild the promoted object from the incoming element (changed only).
    ApplyIncoming,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConflictResolution {
    pub guid: IfcGuid,
    pub decision: Resolution,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionRule {
    /// Ends of promoted members closer than this to an existing analytical
    /// node are attached to it; the endpoint moves to the node.
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub tolerance_m: f64,
    pub justification: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum IfcEdit {
    /// First import of a file. The caller chooses the new source identity.
    Import {
        source_id: Uuid,
        name: String,
        content: String,
    },
    /// New revision of an imported file, matched by GlobalId.
    Reimport {
        source_id: Uuid,
        content: String,
        #[serde(default)]
        resolutions: Vec<ConflictResolution>,
    },
    Promote {
        source_id: Uuid,
        items: Vec<PromotionItem>,
        connection: Option<ConnectionRule>,
    },
    /// Removes the reference set. Promoted objects remain with their origin.
    Retire { source_id: Uuid },
}

pub fn state(project: &Project) -> Result<IfcState, DomainError> {
    project.extensions.get(IFC_KEY).map_or_else(
        || Ok(IfcState::default()),
        |value| serde_json::from_value(value.clone()).map_err(|e| invalid(e.to_string())),
    )
}

fn store(project: &mut Project, state: &IfcState) -> Result<(), DomainError> {
    if state.sources.is_empty() {
        project.extensions.remove(IFC_KEY);
    } else {
        project.extensions.insert(
            IFC_KEY.into(),
            serde_json::to_value(state).map_err(|e| invalid(e.to_string()))?,
        );
    }
    Ok(())
}

pub fn register_ids(project: &Project, ids: &mut BTreeSet<Uuid>) -> Result<(), DomainError> {
    for source in state(project)?.sources {
        crate::insert_id(ids, source.id)?;
    }
    Ok(())
}

/// Compact source value for change reports and dependency hashes. Elements are
/// a deterministic function of the content digest, which is included.
pub fn active_values(project: &Project) -> Result<BTreeMap<Uuid, serde_json::Value>, DomainError> {
    let mut values = BTreeMap::new();
    for source in state(project)?.sources {
        values.insert(
            source.id,
            serde_json::json!({
                "name": source.name,
                "content_sha256": source.file.content_sha256,
                "import_count": source.import_count,
                "elements": source.file.elements.len(),
                "promotions": source.promotions,
            }),
        );
    }
    Ok(values)
}

fn finite(values: &[f64]) -> bool {
    values.iter().all(|v| v.is_finite())
}

pub fn validate_project(project: &Project) -> Result<(), DomainError> {
    let state = state(project)?;
    if state.sources.len() > MAX_SOURCES {
        return Err(invalid("Referências IFC acima do limite de 64 arquivos."));
    }
    let mut total = 0;
    let mut promoted_objects = BTreeSet::new();
    for source in &state.sources {
        validate_name(&source.name)?;
        let context = format!("Referência IFC '{}' ({})", source.name, source.id);
        total += source.file.elements.len();
        let mut guids = BTreeSet::new();
        for element in &source.file.elements {
            if !guids.insert(element.guid.clone()) {
                return Err(invalid(format!(
                    "{context}: GlobalId {} repetido.",
                    element.guid.as_str()
                )));
            }
            if element
                .properties
                .values()
                .map(BTreeMap::len)
                .sum::<usize>()
                > MAX_PROPERTIES_PER_ELEMENT
            {
                return Err(invalid(format!(
                    "{context}: elemento {} com propriedades em excesso.",
                    element.guid.as_str()
                )));
            }
            if let Some(IfcGeometry::Extrusion(g)) = &element.geometry
                && (!finite(&g.profile_x)
                    || !finite(&g.profile_y)
                    || !finite(&g.direction)
                    || !g.depth_m.is_finite()
                    || g.depth_m <= 0.0)
            {
                return Err(invalid(format!(
                    "{context}: geometria do elemento {} inválida.",
                    element.guid.as_str()
                )));
            }
        }
        let factor = source.file.length_unit.metres_per_unit;
        if !factor.is_finite() || factor <= 0.0 {
            return Err(invalid(format!(
                "{context}: unidade de comprimento inválida."
            )));
        }
        let mut promoted_guids = BTreeSet::new();
        for promotion in &source.promotions {
            if !promoted_guids.insert(promotion.guid.clone())
                || !promoted_objects.insert(promotion.object_id)
            {
                return Err(invalid(format!(
                    "{context}: promoção repetida para {}.",
                    promotion.guid.as_str()
                )));
            }
        }
        if source.analytical_status != AnalyticalStatus::ReferenceNotValidated {
            return Err(invalid(format!("{context}: estado analítico inválido.")));
        }
    }
    if total > MAX_REFERENCE_ELEMENTS {
        return Err(invalid(format!(
            "Referências IFC com {total} elementos excedem o limite de {MAX_REFERENCE_ELEMENTS}."
        )));
    }
    Ok(())
}

fn source_index(state: &IfcState, id: Uuid) -> Result<usize, DomainError> {
    state
        .sources
        .iter()
        .position(|s| s.id == id)
        .ok_or(DomainError::UnknownReference(id))
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ElementBrief {
    pub guid: IfcGuid,
    pub ifc_type: String,
    pub category: ElementCategory,
    pub name: Option<String>,
}

impl From<&ReferenceElement> for ElementBrief {
    fn from(e: &ReferenceElement) -> Self {
        Self {
            guid: e.guid.clone(),
            ifc_type: e.ifc_type.clone(),
            category: e.category,
            name: e.name.clone(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ElementChange {
    pub element: ElementBrief,
    pub fields: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    ChangedAfterPromotion,
    RemovedAfterPromotion,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ImportConflict {
    pub guid: IfcGuid,
    pub kind: ConflictKind,
    pub object_id: Uuid,
    /// The promoted object was edited in Prumo after its promotion.
    pub local_edit: bool,
    pub fields: Vec<String>,
    pub allowed: Vec<Resolution>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ImportDiff {
    pub source_id: Option<Uuid>,
    pub schema: IfcSchema,
    pub declared_schema: String,
    pub originating_system: String,
    pub length_unit: LengthUnitInfo,
    pub same_content: bool,
    pub new: Vec<ElementBrief>,
    pub changed: Vec<ElementChange>,
    pub removed: Vec<ElementBrief>,
    pub unchanged: usize,
    pub conflicts: Vec<ImportConflict>,
    pub losses: Vec<KnownLoss>,
    pub elements_with_missing_data: usize,
    pub warnings: Vec<String>,
}

fn changed_fields(old: &ReferenceElement, new: &ReferenceElement) -> Vec<String> {
    let mut fields = Vec::new();
    macro_rules! cmp {
        ($($field:ident),*) => {$(
            if old.$field != new.$field { fields.push(stringify!($field).to_owned()); }
        )*};
    }
    cmp!(
        ifc_type,
        name,
        object_type,
        tag,
        predefined_type,
        container_guid,
        storey_guid,
        parent_guid,
        type_guid,
        material,
        properties,
        placement_m,
        geometry
    );
    if fields.is_empty() && old.content_sha256 != new.content_sha256 {
        fields.push("missing".into());
    }
    fields
}

fn object_digest(
    project: &Project,
    record: &PromotionRecord,
) -> Result<Option<String>, DomainError> {
    promote::object_digest(project, record)
}

/// Compares an interpreted file with the reference stored for `source_id`, or
/// with nothing for a first import. It does not alter the project.
pub fn diff(
    project: &Project,
    source_id: Option<Uuid>,
    file: &InterpretedFile,
) -> Result<ImportDiff, DomainError> {
    let state = state(project)?;
    let source = source_id
        .map(|id| source_index(&state, id).map(|i| &state.sources[i]))
        .transpose()?;
    let old: BTreeMap<_, _> = source
        .map(|s| {
            s.file
                .elements
                .iter()
                .map(|e| (e.guid.clone(), e))
                .collect()
        })
        .unwrap_or_default();
    let new: BTreeMap<_, _> = file.elements.iter().map(|e| (e.guid.clone(), e)).collect();
    let mut report = ImportDiff {
        source_id,
        schema: file.schema,
        declared_schema: file.header.declared_schema.clone(),
        originating_system: file.header.originating_system.clone(),
        length_unit: file.length_unit.clone(),
        same_content: source.is_some_and(|s| s.file.content_sha256 == file.content_sha256),
        new: vec![],
        changed: vec![],
        removed: vec![],
        unchanged: 0,
        conflicts: vec![],
        losses: file.losses.clone(),
        elements_with_missing_data: file
            .elements
            .iter()
            .filter(|e| !e.missing.is_empty())
            .count(),
        warnings: file.warnings.clone(),
    };
    let promotions: BTreeMap<_, _> = source
        .map(|s| s.promotions.iter().map(|p| (p.guid.clone(), p)).collect())
        .unwrap_or_default();
    for (guid, element) in &new {
        match old.get(guid) {
            None => report.new.push((*element).into()),
            Some(previous) if previous.content_sha256 == element.content_sha256 => {
                report.unchanged += 1;
            }
            Some(previous) => {
                let fields = changed_fields(previous, element);
                if let Some(promotion) = promotions.get(guid) {
                    let current = object_digest(project, promotion)?;
                    report.conflicts.push(ImportConflict {
                        guid: guid.clone(),
                        kind: ConflictKind::ChangedAfterPromotion,
                        object_id: promotion.object_id,
                        local_edit: current.as_deref() != Some(promotion.object_sha256.as_str()),
                        fields: fields.clone(),
                        allowed: if current.is_some() {
                            vec![Resolution::KeepLocal, Resolution::ApplyIncoming]
                        } else {
                            vec![Resolution::KeepLocal]
                        },
                    });
                }
                report.changed.push(ElementChange {
                    element: (*element).into(),
                    fields,
                });
            }
        }
    }
    for (guid, element) in &old {
        if !new.contains_key(guid) {
            report.removed.push((*element).into());
            if let Some(promotion) = promotions.get(guid) {
                let current = object_digest(project, promotion)?;
                report.conflicts.push(ImportConflict {
                    guid: guid.clone(),
                    kind: ConflictKind::RemovedAfterPromotion,
                    object_id: promotion.object_id,
                    local_edit: current.as_deref() != Some(promotion.object_sha256.as_str()),
                    fields: vec![],
                    allowed: vec![Resolution::KeepLocal],
                });
            }
        }
    }
    Ok(report)
}

/// Read-only diff from source text (the same code path used by the edit).
pub fn diff_text(
    project: &Project,
    source_id: Option<Uuid>,
    content: &str,
) -> Result<ImportDiff, DomainError> {
    let file = parse_source(content)?;
    diff(project, source_id, &file)
}

fn imported_origin(source: &IfcSource, external_id: &str) -> SourceOrigin {
    SourceOrigin::Imported {
        system: format!("IFC {}", source.file.schema.label()),
        reference: source
            .name
            .chars()
            .take(crate::MAX_NAME_CHARACTERS)
            .collect(),
        external_id: external_id.into(),
    }
}

pub fn apply(
    project: &mut Project,
    command: IfcEdit,
    actor: &str,
    revision: u64,
) -> Result<(), DomainError> {
    validate_name(actor)?;
    let mut candidate = project.clone();
    let mut state = state(&candidate)?;
    match command {
        IfcEdit::Import {
            source_id,
            name,
            content,
        } => {
            validate_name(&name)?;
            let file = parse_source(&content)?;
            if let Some(existing) = state
                .sources
                .iter()
                .find(|s| s.file.project_guid == file.project_guid)
            {
                return Err(invalid(format!(
                    "O projeto IFC {} já foi importado como '{}' ({}). Use a reimportação para comparar revisões sem duplicar elementos.",
                    file.project_guid.as_str(),
                    existing.name,
                    existing.id
                )));
            }
            if source_id.is_nil() || candidate.model.identities.contains_key(&source_id) {
                return Err(DomainError::DuplicateIdentity(source_id));
            }
            record_identity(&mut candidate, source_id, actor, revision, false)?;
            let source = IfcSource {
                id: source_id,
                name,
                import_count: 1,
                imported_revision: revision,
                file,
                promotions: vec![],
                analytical_status: AnalyticalStatus::ReferenceNotValidated,
            };
            candidate
                .model
                .identities
                .get_mut(&source_id)
                .expect("recorded")
                .origin = imported_origin(&source, source.file.project_guid.as_str());
            state.sources.push(source);
        }
        IfcEdit::Reimport {
            source_id,
            content,
            resolutions,
        } => {
            let index = source_index(&state, source_id)?;
            let file = parse_source(&content)?;
            let source = &state.sources[index];
            if file.project_guid != source.file.project_guid {
                return Err(invalid(format!(
                    "Reimportação recusada: o arquivo pertence ao projeto IFC {}, não a {} de '{}'.",
                    file.project_guid.as_str(),
                    source.file.project_guid.as_str(),
                    source.name
                )));
            }
            let report = diff(&candidate, Some(source_id), &file)?;
            let mut decisions = BTreeMap::new();
            for resolution in resolutions {
                let Some(conflict) = report.conflicts.iter().find(|c| c.guid == resolution.guid)
                else {
                    return Err(invalid(format!(
                        "Resolução para {} não corresponde a conflito desta reimportação.",
                        resolution.guid.as_str()
                    )));
                };
                if !conflict.allowed.contains(&resolution.decision) {
                    return Err(invalid(format!(
                        "Decisão não permitida para {}: elemento removido no arquivo ou peça promovida retirada; mantenha a peça local e trate-a por comando próprio.",
                        resolution.guid.as_str()
                    )));
                }
                if decisions
                    .insert(resolution.guid.clone(), resolution.decision)
                    .is_some()
                {
                    return Err(invalid(format!(
                        "Resolução repetida para {}.",
                        resolution.guid.as_str()
                    )));
                }
            }
            let pending: Vec<_> = report
                .conflicts
                .iter()
                .filter(|c| !decisions.contains_key(&c.guid))
                .map(|c| c.guid.as_str().to_owned())
                .collect();
            if !pending.is_empty() {
                return Err(invalid(format!(
                    "Reimportação com {} conflito(s) sem decisão: {}. Escolha manter a peça local ou aplicar o elemento recebido.",
                    pending.len(),
                    pending.join(", ")
                )));
            }
            let previous_file = state.sources[index].file.clone();
            let source = &mut state.sources[index];
            source.file = file;
            source.import_count = source.import_count.saturating_add(1);
            source.imported_revision = revision;
            let source = source.clone();
            for conflict in &report.conflicts {
                let position = source
                    .promotions
                    .iter()
                    .position(|p| p.guid == conflict.guid)
                    .expect("conflicts come from promotions");
                match decisions[&conflict.guid] {
                    Resolution::KeepLocal => {
                        let promotion = &mut state.sources[index].promotions[position];
                        promotion.diverged_since_revision.get_or_insert(revision);
                    }
                    Resolution::ApplyIncoming => {
                        let record = source.promotions[position].clone();
                        let element = source
                            .file
                            .elements
                            .iter()
                            .find(|e| e.guid == conflict.guid)
                            .expect("changed element exists");
                        let previous = previous_file
                            .elements
                            .iter()
                            .find(|e| e.guid == conflict.guid)
                            .unwrap_or(element);
                        let updated = promote::repromote(
                            &mut candidate,
                            &source,
                            previous,
                            element,
                            record,
                            actor,
                            revision,
                        )?;
                        state.sources[index].promotions[position] = updated;
                    }
                }
            }
        }
        IfcEdit::Promote {
            source_id,
            items,
            connection,
        } => {
            let index = source_index(&state, source_id)?;
            let records = promote::promote(
                &mut candidate,
                &state.sources[index],
                &state,
                items,
                connection,
                actor,
                revision,
            )?;
            state.sources[index].promotions.extend(records);
        }
        IfcEdit::Retire { source_id } => {
            let index = source_index(&state, source_id)?;
            state.sources.remove(index);
            candidate
                .model
                .identities
                .get_mut(&source_id)
                .ok_or(DomainError::UnknownReference(source_id))?
                .retired_revision = Some(revision);
        }
    }
    store(&mut candidate, &state)?;
    validate_project(&candidate)?;
    *project = candidate;
    Ok(())
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SourceSummary {
    pub id: Uuid,
    pub name: String,
    pub schema: IfcSchema,
    pub declared_schema: String,
    pub originating_system: String,
    pub project_guid: IfcGuid,
    pub length_unit: LengthUnitInfo,
    pub georeference: Vec<IfcGeoreference>,
    pub storeys: Vec<IfcStorey>,
    pub import_count: u32,
    pub imported_revision: u64,
    pub element_count: usize,
    pub by_category: BTreeMap<ElementCategory, usize>,
    pub unrecognized: usize,
    pub elements_with_missing_data: usize,
    pub losses: Vec<KnownLoss>,
    pub warnings: Vec<String>,
    pub promotions: Vec<PromotionStatus>,
    pub analytical_status: AnalyticalStatus,
    pub notice: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PromotionStatus {
    pub record: PromotionRecord,
    /// False when the promoted object was retired, split or merged.
    pub object_active: bool,
    pub local_edit: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ElementRow {
    pub guid: IfcGuid,
    pub ifc_type: String,
    pub category: ElementCategory,
    pub recognized: bool,
    pub name: Option<String>,
    pub storey: Option<String>,
    pub material: Option<String>,
    pub geometry: Option<String>,
    pub missing: Vec<String>,
    pub promoted_object_id: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InspectReport {
    pub sources: Vec<SourceSummary>,
    pub elements: Vec<ElementRow>,
    pub element_offset: usize,
    pub element_total: usize,
    pub element: Option<ReferenceElement>,
}

pub fn material_label(material: &IfcMaterial) -> String {
    match material {
        IfcMaterial::Single { name } => name.clone(),
        IfcMaterial::LayerSet { name, layers } => format!(
            "{} ({} camada(s))",
            name.clone().unwrap_or_else(|| "conjunto de camadas".into()),
            layers.len()
        ),
        IfcMaterial::ProfileSet { name, profiles } => format!(
            "{} ({} perfil(is))",
            name.clone().unwrap_or_else(|| "conjunto de perfis".into()),
            profiles.len()
        ),
        IfcMaterial::List { names } => names.join(", "),
        IfcMaterial::Constituents { name, names } => {
            name.clone().unwrap_or_else(|| names.join(", "))
        }
    }
}

pub fn geometry_label(geometry: &IfcGeometry) -> String {
    match geometry {
        IfcGeometry::Extrusion(g) => {
            let profile = match &g.profile {
                IfcProfile::Rectangle { x_dim_m, y_dim_m } => {
                    format!("retângulo {x_dim_m:.3}×{y_dim_m:.3} m")
                }
                IfcProfile::Circle { radius_m } => format!("círculo r={radius_m:.3} m"),
                IfcProfile::IShape {
                    overall_width_m,
                    overall_depth_m,
                    ..
                } => format!("perfil I {overall_width_m:.3}×{overall_depth_m:.3} m"),
                IfcProfile::Polygon { points_m } => {
                    format!("polígono de {} vértices", points_m.len())
                }
            };
            format!("extrusão {:.3} m, {profile}", g.depth_m)
        }
        IfcGeometry::Edge { start_m, end_m } => {
            format!("aresta analítica {:.3} m", start_m.distance(*end_m))
        }
        IfcGeometry::Vertex { .. } => "vértice analítico".into(),
    }
}

/// Lists sources, a page of elements of one source, or one element in full.
pub fn inspect(
    project: &Project,
    source_id: Option<Uuid>,
    guid: Option<&IfcGuid>,
    offset: usize,
    limit: usize,
) -> Result<InspectReport, DomainError> {
    let state = state(project)?;
    let mut sources = Vec::new();
    for source in &state.sources {
        let mut by_category = BTreeMap::new();
        for element in &source.file.elements {
            *by_category.entry(element.category).or_insert(0) += 1;
        }
        let mut promotions = Vec::new();
        for record in &source.promotions {
            let digest = object_digest(project, record)?;
            promotions.push(PromotionStatus {
                object_active: digest.is_some(),
                local_edit: digest.as_deref() != Some(record.object_sha256.as_str()),
                record: record.clone(),
            });
        }
        sources.push(SourceSummary {
            id: source.id,
            name: source.name.clone(),
            schema: source.file.schema,
            declared_schema: source.file.header.declared_schema.clone(),
            originating_system: source.file.header.originating_system.clone(),
            project_guid: source.file.project_guid.clone(),
            length_unit: source.file.length_unit.clone(),
            georeference: source.file.georeference.clone(),
            storeys: source.file.storeys.clone(),
            import_count: source.import_count,
            imported_revision: source.imported_revision,
            element_count: source.file.elements.len(),
            by_category,
            unrecognized: source.file.elements.iter().filter(|e| !e.recognized).count(),
            elements_with_missing_data: source
                .file
                .elements
                .iter()
                .filter(|e| !e.missing.is_empty())
                .count(),
            losses: source.file.losses.clone(),
            warnings: source.file.warnings.clone(),
            promotions,
            analytical_status: source.analytical_status,
            notice: "Referência importada: não é modelo analítico validado. Promova elementos explicitamente para editá-los no Prumo.".into(),
        });
    }
    let mut report = InspectReport {
        sources,
        elements: vec![],
        element_offset: offset,
        element_total: 0,
        element: None,
    };
    if let Some(id) = source_id {
        let source = &state.sources[source_index(&state, id)?];
        let storeys: BTreeMap<_, _> = source
            .file
            .storeys
            .iter()
            .map(|s| (s.guid.clone(), s.name.clone()))
            .collect();
        report.element_total = source.file.elements.len();
        for element in source
            .file
            .elements
            .iter()
            .skip(offset)
            .take(limit.min(500))
        {
            report.elements.push(ElementRow {
                guid: element.guid.clone(),
                ifc_type: element.ifc_type.clone(),
                category: element.category,
                recognized: element.recognized,
                name: element.name.clone(),
                storey: element
                    .storey_guid
                    .as_ref()
                    .and_then(|g| storeys.get(g).cloned()),
                material: element.material.as_ref().map(material_label),
                geometry: element.geometry.as_ref().map(geometry_label),
                missing: element.missing.clone(),
                promoted_object_id: source
                    .promotions
                    .iter()
                    .find(|p| p.guid == element.guid)
                    .map(|p| p.object_id),
            });
        }
        if let Some(guid) = guid {
            report.element = Some(
                source
                    .file
                    .elements
                    .iter()
                    .find(|e| &e.guid == guid)
                    .cloned()
                    .ok_or_else(|| {
                        invalid(format!(
                            "GlobalId {} não pertence à referência '{}'.",
                            guid.as_str(),
                            source.name
                        ))
                    })?,
            );
        }
    } else if guid.is_some() {
        return Err(invalid(
            "Informe a referência IFC para consultar um elemento.",
        ));
    }
    Ok(report)
}
