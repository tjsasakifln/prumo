//! PRU-019: parametric sets, repetition, batch editing and starter models.
//!
//! A copy creates new identities whose origin names the base object, the set and
//! the instance. Shared entities (materials, catalogue entries, axes, levels and
//! frames) are referenced, never duplicated. Linked instances are refreshed from
//! their base only where the copy still equals what was last synchronised; a copy
//! changed locally is an exception that is reported and preserved.
use crate::assemblies::{self, AssemblyEdit, AssemblyShape, AssemblySpec};
use crate::framing::{self, FramingEdit, FramingInput, MemberPath};
use crate::identity::SourceOrigin;
use crate::layout::{self, LayoutEdit, LayoutPoint};
use crate::mechanics::{self, MechanicsEdit};
use crate::model::{ActionFrame, NodalAction, record_identity};
use crate::surfaces::{
    self, EdgeBehavior, LocalPoint, SurfaceEdit, SurfaceFrame, SurfaceKind, SurfaceSpec,
};
use crate::units::{Point3, PointInput};
use crate::{DomainError, Environment, LengthUnit, Project, validate_name};
use nalgebra::Vector3;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub const PATTERNS_KEY: &str = "prumo.patterns.v1";
pub const MAX_SET_OBJECTS: usize = 2_000;
pub const MAX_BATCH_OBJECTS: usize = 5_000;
pub const MAX_STARTER_BAYS: u16 = 12;
pub const MAX_STARTER_STOREYS: u16 = 40;
const SAME_POSITION_M: f64 = 1.0e-9;

fn invalid(message: impl Into<String>) -> DomainError {
    DomainError::InvalidModel(message.into())
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InstanceMember {
    pub base_id: Uuid,
    pub copy_id: Uuid,
    /// SHA-256 of the copy specification when it was last synchronised.
    pub synced_sha256: String,
    /// Explicit exception: never refreshed from the base.
    pub exception: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    pub translation_m: Point3,
    pub level_map: Option<[Uuid; 2]>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PatternInstance {
    pub id: Uuid,
    pub name: String,
    pub linked: bool,
    pub placement: Placement,
    pub members: Vec<InstanceMember>,
    pub copied_entities: Vec<[Uuid; 2]>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PatternGroup {
    pub id: Uuid,
    pub name: String,
    pub base_object_ids: Vec<Uuid>,
    pub instances: Vec<PatternInstance>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StarterKind {
    House,
    Building,
    Warehouse,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StarterRecord {
    pub id: Uuid,
    pub kind: StarterKind,
    pub name: String,
    pub created_object_ids: Vec<Uuid>,
    pub created_layout_ids: Vec<Uuid>,
    pub environment_ids: Vec<Uuid>,
    /// Hypotheses adopted by the generator that the engineer must confirm.
    pub hypotheses: Vec<String>,
    /// Data deliberately left undefined; the model review lists them as pending.
    pub undefined: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PatternState {
    pub groups: Vec<PatternGroup>,
    pub starters: Vec<StarterRecord>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StarterInput {
    pub name: String,
    pub kind: StarterKind,
    pub bays_x: u16,
    pub bays_y: u16,
    /// Lengths use the shared expression policy, e.g. "5 m" or "450 cm".
    pub span_x: String,
    pub span_y: String,
    pub storey_height: String,
    pub storeys: u16,
    pub material_id: Uuid,
    pub column_section_id: Uuid,
    pub beam_section_id: Uuid,
    pub slab_thickness: String,
    /// Warehouse only: rise of the ridge above the eaves.
    pub roof_rise: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum PatternEdit {
    /// Copies `object_ids` (or the existing base of `group_id`) once.
    CopySet {
        group_id: Uuid,
        instance_id: Uuid,
        name: String,
        object_ids: Vec<Uuid>,
        translation: PointInput,
        linked: bool,
    },
    /// Copies every object whose top lies on `from_level_id` to `to_level_id`.
    CopyLevel {
        group_id: Uuid,
        instance_id: Uuid,
        name: String,
        from_level_id: Uuid,
        to_level_id: Uuid,
        linked: bool,
        /// Explicit opt-in: a copied member end that lands exactly on a node of the
        /// copied storey's source (e.g. a column base on the column top below) is
        /// connected to it. Every such connection is listed in the instance notes.
        stack_on_source: bool,
    },
    /// Refreshes linked instances from the current base; exceptions are kept.
    Propagate {
        group_id: Uuid,
    },
    /// Marks a copied object as an exception of its instance.
    SetException {
        instance_id: Uuid,
        copy_id: Uuid,
        exception: bool,
    },
    BatchAssign {
        object_ids: Vec<Uuid>,
        material_id: Option<Uuid>,
        section_id: Option<Uuid>,
        level_map: Option<[Uuid; 2]>,
    },
    CreateStarter {
        id: Uuid,
        input: StarterInput,
    },
}

pub fn state(project: &Project) -> Result<PatternState, DomainError> {
    project.extensions.get(PATTERNS_KEY).map_or_else(
        || Ok(PatternState::default()),
        |value| serde_json::from_value(value.clone()).map_err(|e| invalid(e.to_string())),
    )
}

fn store(project: &mut Project, state: &PatternState) -> Result<(), DomainError> {
    if state.groups.is_empty() && state.starters.is_empty() {
        project.extensions.remove(PATTERNS_KEY);
    } else {
        project.extensions.insert(
            PATTERNS_KEY.into(),
            serde_json::to_value(state).map_err(|e| invalid(e.to_string()))?,
        );
    }
    Ok(())
}

pub fn register_ids(project: &Project, ids: &mut BTreeSet<Uuid>) -> Result<(), DomainError> {
    let state = state(project)?;
    for group in &state.groups {
        crate::insert_id(ids, group.id)?;
        for instance in &group.instances {
            crate::insert_id(ids, instance.id)?;
        }
    }
    for starter in &state.starters {
        crate::insert_id(ids, starter.id)?;
    }
    Ok(())
}

pub fn active_values(project: &Project) -> Result<BTreeMap<Uuid, serde_json::Value>, DomainError> {
    let state = state(project)?;
    let mut values = BTreeMap::new();
    for group in &state.groups {
        values.insert(
            group.id,
            serde_json::to_value(group).map_err(|e| invalid(e.to_string()))?,
        );
    }
    for starter in &state.starters {
        values.insert(
            starter.id,
            serde_json::to_value(starter).map_err(|e| invalid(e.to_string()))?,
        );
    }
    Ok(values)
}

pub fn validate_project(project: &Project) -> Result<(), DomainError> {
    let state = state(project)?;
    let objects: BTreeSet<Uuid> = project.objects.iter().map(|o| o.id).collect();
    let mut copies = BTreeSet::new();
    for group in &state.groups {
        validate_name(&group.name)?;
        if group.base_object_ids.is_empty() || group.base_object_ids.len() > MAX_SET_OBJECTS {
            return Err(invalid(format!(
                "Conjunto '{}': base vazia ou acima do limite.",
                group.name
            )));
        }
        for instance in &group.instances {
            validate_name(&instance.name)?;
            for member in &instance.members {
                if !copies.insert(member.copy_id) {
                    return Err(invalid(format!(
                        "Cópia {} registrada em mais de uma instância.",
                        member.copy_id
                    )));
                }
                // A retired base or copy keeps its record for traceability only
                // while the identity exists in the project history.
                for id in [member.base_id, member.copy_id] {
                    if !objects.contains(&id) && !project.model.identities.contains_key(&id) {
                        return Err(DomainError::UnknownReference(id));
                    }
                }
            }
        }
    }
    for starter in &state.starters {
        validate_name(&starter.name)?;
    }
    Ok(())
}

/// Specification of a copiable object: framing input, surface or assembly spec.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Spec {
    Framing(Box<FramingInput>),
    Surface(Box<SurfaceSpec>),
    Assembly(Box<AssemblySpec>),
}

fn spec_of(project: &Project, id: Uuid) -> Result<Spec, DomainError> {
    let object = project
        .objects
        .iter()
        .find(|o| o.id == id)
        .ok_or(DomainError::UnknownReference(id))?;
    if let Some(record) = framing::metadata(object)? {
        return Ok(Spec::Framing(Box::new(record.input)));
    }
    if let Some(record) = assemblies::metadata(object)? {
        return Ok(Spec::Assembly(Box::new(record.assembly)));
    }
    if let Some(record) = surfaces::metadata(object)? {
        return Ok(Spec::Surface(Box::new(record.surface)));
    }
    Err(invalid(format!(
        "A peça '{}' ({id}) não é paramétrica; use a cópia simples de peça ou recrie-a pelo formulário.",
        object.name
    )))
}

fn spec_hash(project: &Project, id: Uuid) -> Result<String, DomainError> {
    crate::canonical::digest(&spec_of(project, id)?)
}

struct Transform {
    translation: Vector3<f64>,
    level_map: Option<[Uuid; 2]>,
    node_map: BTreeMap<Uuid, Uuid>,
    object_map: BTreeMap<Uuid, Uuid>,
    suffix: String,
    stack_nodes: Vec<(Point3, Uuid)>,
}

impl Transform {
    fn horizontal(&self) -> bool {
        self.translation.x.abs() > SAME_POSITION_M || self.translation.y.abs() > SAME_POSITION_M
    }
    fn vector(&self, p: Point3) -> Result<Point3, DomainError> {
        let v = Vector3::from(p.as_array()) + self.translation;
        Point3::try_from([v.x, v.y, v.z])
    }
    fn name(&self, name: &str) -> String {
        let full = format!("{name} ({})", self.suffix);
        if full.chars().count() <= crate::MAX_NAME_CHARACTERS {
            full
        } else {
            full.chars().take(crate::MAX_NAME_CHARACTERS).collect()
        }
    }
    fn point(
        &self,
        project: &Project,
        point: &LayoutPoint,
        notes: &mut Vec<String>,
    ) -> Result<LayoutPoint, DomainError> {
        let metres = |p: Point3| LayoutPoint::Coordinates {
            position: PointInput {
                values: p.as_array(),
                unit: LengthUnit::Metre,
            },
        };
        Ok(match point {
            LayoutPoint::Coordinates { position } => metres(self.vector(position.to_si()?)?),
            LayoutPoint::Local { frame_id, position } => {
                let frame = layout::state(project)?
                    .frames
                    .into_iter()
                    .find(|f| f.id == *frame_id)
                    .ok_or(DomainError::UnknownReference(*frame_id))?;
                let a = -frame.angle_degrees.to_radians();
                let t = self.translation;
                let local = Vector3::new(
                    a.cos() * t.x - a.sin() * t.y,
                    a.sin() * t.x + a.cos() * t.y,
                    t.z,
                );
                let p = Vector3::from(position.to_si()?.as_array()) + local;
                LayoutPoint::Local {
                    frame_id: *frame_id,
                    position: PointInput {
                        values: [p.x, p.y, p.z],
                        unit: LengthUnit::Metre,
                    },
                }
            }
            LayoutPoint::AxisStation { level_id, .. }
            | LayoutPoint::GridIntersection { level_id, .. } => {
                if self.horizontal() {
                    notes.push("Ponto referenciado a eixo convertido em coordenadas pela translação horizontal.".into());
                    return Ok(metres(self.vector(layout::resolve_point(project, point)?)?));
                }
                let mapped = match self.level_map {
                    Some([from, to]) if from == *level_id => Some(to),
                    _ => None,
                };
                let dz = if mapped.is_some() {
                    0.0
                } else {
                    self.translation.z
                };
                let level = mapped.unwrap_or(*level_id);
                let adjust = |offset: &String| {
                    if dz.abs() <= SAME_POSITION_M {
                        offset.clone()
                    } else {
                        format!("({offset}) + ({dz} m)")
                    }
                };
                match point {
                    LayoutPoint::AxisStation {
                        axis_id,
                        station,
                        offset,
                        ..
                    } => LayoutPoint::AxisStation {
                        axis_id: *axis_id,
                        station: station.clone(),
                        level_id: level,
                        offset: adjust(offset),
                    },
                    LayoutPoint::GridIntersection {
                        first_axis_id,
                        second_axis_id,
                        offset,
                        ..
                    } => LayoutPoint::GridIntersection {
                        first_axis_id: *first_axis_id,
                        second_axis_id: *second_axis_id,
                        level_id: level,
                        offset: adjust(offset),
                    },
                    _ => unreachable!(),
                }
            }
            LayoutPoint::Node { node_id } => match self.node_map.get(node_id) {
                Some(mapped) => LayoutPoint::Node { node_id: *mapped },
                None => {
                    notes.push(format!(
                        "Ponto ligado ao nó externo {node_id} convertido em coordenadas; a cópia não se liga a ele."
                    ));
                    metres(self.vector(layout::resolve_point(project, point)?)?)
                }
            },
        })
    }

    fn framing(
        &self,
        project: &Project,
        input: &FramingInput,
        notes: &mut Vec<String>,
    ) -> Result<FramingInput, DomainError> {
        let mut out = input.clone();
        out.name = self.name(&input.name);
        out.path = match &input.path {
            MemberPath::Straight { start, end } => MemberPath::Straight {
                start: self.point(project, start, notes)?,
                end: self.point(project, end, notes)?,
            },
            MemberPath::CircularArc {
                start,
                through,
                end,
                segments,
            } => MemberPath::CircularArc {
                start: self.point(project, start, notes)?,
                through: self.point(project, through, notes)?,
                end: self.point(project, end, notes)?,
                segments: *segments,
            },
        };
        let stacked = if self.stack_nodes.is_empty() {
            [None, None]
        } else {
            let mut probe = out.clone();
            probe.connections = [None, None];
            let points = framing::resolve_geometry(project, &probe)?.analytical_points_m;
            // Only an unambiguous single node is used; coincident distinct nodes
            // are left unconnected rather than guessed.
            let find = |p: Point3| {
                let ids: BTreeSet<Uuid> = self
                    .stack_nodes
                    .iter()
                    .filter(|(q, _)| q.distance(p) <= SAME_POSITION_M)
                    .map(|(_, id)| *id)
                    .collect();
                (ids.len() == 1).then(|| *ids.first().unwrap())
            };
            [find(points[0]), find(*points.last().unwrap_or(&points[0]))]
        };
        for (index, (slot, connection)) in out
            .connections
            .iter_mut()
            .zip(input.connections)
            .enumerate()
        {
            if connection.is_none()
                && let Some(node) = stacked[index]
            {
                notes.push(format!(
                    "Extremidade de '{}' ligada ao nó {node} do pavimento de origem (empilhamento solicitado).",
                    out.name
                ));
                *slot = Some(node);
                continue;
            }
            *slot = match connection {
                None => None,
                Some(node) => match self.node_map.get(&node) {
                    Some(mapped) => Some(*mapped),
                    None => {
                        notes.push(format!(
                            "Ligação de '{}' ao nó externo {node} não copiada; declare-a na cópia se for real.",
                            input.name
                        ));
                        None
                    }
                },
            };
        }
        Ok(out)
    }

    fn map_object(&self, id: Uuid, context: &str, notes: &mut Vec<String>) -> Option<Uuid> {
        match self.object_map.get(&id) {
            Some(mapped) => Some(*mapped),
            None if self.translation.norm() <= SAME_POSITION_M => Some(id),
            None => {
                notes.push(format!(
                    "{context}: apoio em peça externa {id} não copiado; declare-o na cópia."
                ));
                None
            }
        }
    }

    fn frame(&self, frame: &SurfaceFrame) -> Result<SurfaceFrame, DomainError> {
        let mut out = frame.clone();
        out.origin_m = self.vector(frame.origin_m)?;
        Ok(out)
    }

    fn surface(
        &self,
        spec: &SurfaceSpec,
        notes: &mut Vec<String>,
    ) -> Result<SurfaceSpec, DomainError> {
        let mut out = spec.clone();
        out.name = self.name(&spec.name);
        out.frame = self.frame(&spec.frame)?;
        out.supports = spec
            .supports
            .iter()
            .filter_map(|s| {
                self.map_object(s.object_id, &spec.name, notes)
                    .map(|object_id| surfaces::SurfaceSupport {
                        object_id,
                        point: s.point,
                    })
            })
            .collect();
        for condition in &mut out.edge_conditions {
            if let EdgeBehavior::CandidateSupport { object_id } = condition.behavior {
                condition.behavior = match self.map_object(object_id, &spec.name, notes) {
                    Some(object_id) => EdgeBehavior::CandidateSupport { object_id },
                    None => EdgeBehavior::Free {},
                };
            }
        }
        Ok(out)
    }

    fn assembly(
        &self,
        spec: &AssemblySpec,
        notes: &mut Vec<String>,
    ) -> Result<AssemblySpec, DomainError> {
        let mut out = spec.clone();
        out.name = self.name(&spec.name);
        match &mut out.shape {
            AssemblyShape::Wall { panel } => panel.frame = self.frame(&panel.frame)?,
            AssemblyShape::Core {
                panels,
                coupling_beams,
            } => {
                for panel in panels {
                    panel.frame = self.frame(&panel.frame)?;
                }
                for beam in coupling_beams {
                    beam.start_m = self.vector(beam.start_m)?;
                    beam.end_m = self.vector(beam.end_m)?;
                }
            }
            AssemblyShape::Stair {
                flights, landings, ..
            }
            | AssemblyShape::Ramp { flights, landings } => {
                for flight in flights {
                    flight.start_m = self.vector(flight.start_m)?;
                    flight.end_m = self.vector(flight.end_m)?;
                }
                for landing in landings {
                    landing.frame = self.frame(&landing.frame)?;
                }
            }
        }
        out.supports = spec
            .supports
            .iter()
            .filter_map(|s| {
                self.map_object(s.object_id, &spec.name, notes)
                    .map(|object_id| assemblies::AssemblySupport {
                        object_id,
                        ..s.clone()
                    })
            })
            .collect();
        Ok(out)
    }
}

/// Objects whose highest physical point lies on the level elevation: slabs,
/// beams and the columns that end there (a typical storey).
pub fn objects_on_level(project: &Project, level_id: Uuid) -> Result<Vec<Uuid>, DomainError> {
    let level = layout::state(project)?
        .levels
        .into_iter()
        .find(|l| l.id == level_id)
        .ok_or(DomainError::UnknownReference(level_id))?;
    let tolerance = crate::geometry::project_tolerances(project)?.topology_m;
    let mut ids = Vec::new();
    for object in &project.objects {
        if assemblies::is_child(project, object.id)? {
            continue;
        }
        let top = if let Some(record) = framing::metadata(object)? {
            record
                .physical_points_m
                .iter()
                .map(|p| p.as_array()[2])
                .fold(f64::NEG_INFINITY, f64::max)
        } else if let Some(record) = surfaces::metadata(object)? {
            record.surface.frame.origin_m.as_array()[2]
        } else if assemblies::metadata(object)?.is_some() {
            object.start_m.as_array()[2].max(object.end_m.as_array()[2])
        } else {
            continue;
        };
        if (top - level.elevation_m).abs() <= tolerance {
            ids.push(object.id);
        }
    }
    Ok(ids)
}

fn origin(group: Uuid, instance: Uuid, base: Uuid) -> SourceOrigin {
    SourceOrigin::Derived {
        operation: format!("copia de {base}; conjunto {group}; instancia {instance}"),
    }
}

fn set_origin(project: &mut Project, id: Uuid, origin: SourceOrigin) -> Result<(), DomainError> {
    project
        .model
        .identities
        .get_mut(&id)
        .ok_or(DomainError::UnknownReference(id))?
        .origin = origin;
    Ok(())
}

fn new_object_ids(before: &BTreeSet<Uuid>, project: &Project) -> Vec<Uuid> {
    project
        .objects
        .iter()
        .map(|o| o.id)
        .filter(|id| !before.contains(id))
        .collect()
}

/// Copies `base` into `project` and returns the instance record.
#[allow(clippy::too_many_arguments)]
fn copy_set(
    project: &mut Project,
    group_id: Uuid,
    instance_id: Uuid,
    name: &str,
    base: &[Uuid],
    placement: Placement,
    linked: bool,
    stack_on_source: bool,
    actor: &str,
    revision: u64,
) -> Result<PatternInstance, DomainError> {
    let placement_level = placement.level_map;
    let set: BTreeSet<Uuid> = base.iter().copied().collect();
    if set.is_empty() || set.len() != base.len() || set.len() > MAX_SET_OBJECTS {
        return Err(invalid(
            "Selecione de 1 a 2000 peças distintas para copiar.",
        ));
    }
    let mut notes = Vec::new();
    let mut framing_items = Vec::new();
    let mut trusses: BTreeMap<Uuid, Vec<(Uuid, framing::FramingRecord)>> = BTreeMap::new();
    let mut surface_items = Vec::new();
    let mut assembly_items = Vec::new();
    for id in base {
        let object = project
            .objects
            .iter()
            .find(|o| o.id == *id)
            .ok_or(DomainError::UnknownReference(*id))?;
        if assemblies::is_child(project, *id)? {
            return Err(invalid(format!(
                "A peça '{}' pertence a um conjunto de paredes/escadas; selecione o conjunto inteiro.",
                object.name
            )));
        }
        if let Some(record) = framing::metadata(object)? {
            match record.truss_id {
                Some(truss) => trusses.entry(truss).or_default().push((*id, record)),
                None => framing_items.push((*id, record)),
            }
        } else if let Some(record) = assemblies::metadata(object)? {
            if linked {
                return Err(invalid(format!(
                    "O conjunto '{}' é copiado sem vínculo paramétrico nesta versão; desmarque o vínculo.",
                    object.name
                )));
            }
            assembly_items.push((*id, record.assembly));
        } else if let Some(record) = surfaces::metadata(object)? {
            surface_items.push((*id, record.surface));
        } else {
            spec_of(project, *id)?;
        }
    }
    let mut transform = Transform {
        translation: Vector3::from(placement.translation_m.as_array()),
        level_map: placement.level_map,
        node_map: BTreeMap::new(),
        object_map: BTreeMap::new(),
        suffix: name.to_owned(),
        stack_nodes: Vec::new(),
    };
    if stack_on_source && let Some([from, _]) = placement_level {
        let elevation = layout::state(project)?
            .levels
            .into_iter()
            .find(|l| l.id == from)
            .map(|l| l.elevation_m)
            .ok_or(DomainError::UnknownReference(from))?;
        for id in base {
            if let Some(record) = project
                .objects
                .iter()
                .find(|o| o.id == *id)
                .map(framing::metadata)
                .transpose()?
                .flatten()
            {
                for node in record.node_ids {
                    let position = project
                        .model
                        .analytical_nodes
                        .iter()
                        .find(|n| n.id == node)
                        .map(|n| n.position_m)
                        .ok_or(DomainError::UnknownReference(node))?;
                    if (position.as_array()[2] - elevation).abs() <= SAME_POSITION_M {
                        transform.stack_nodes.push((position, node));
                    }
                }
            }
        }
    }
    // Nodes that exist before the copy: hypotheses and loads are never
    // copied onto them (a stacked copy reuses source nodes as its base).
    let existing_nodes: BTreeSet<Uuid> = project
        .model
        .analytical_nodes
        .iter()
        .map(|n| n.id)
        .collect();
    let mut members = Vec::new();
    let mut member_map = BTreeMap::new();
    // Trusses are copied whole, so their shared nodes are recreated once.
    for (truss, bars) in &trusses {
        let total = project
            .objects
            .iter()
            .filter_map(|o| framing::metadata(o).ok().flatten())
            .filter(|r| r.truss_id == Some(*truss))
            .count();
        if total != bars.len() {
            return Err(invalid(
                "Selecione todas as barras da treliça para copiá-la.",
            ));
        }
        let mut node_index = BTreeMap::new();
        let mut points = Vec::new();
        let mut edges = Vec::new();
        for (_, record) in bars {
            let MemberPath::Straight { start, end } = &record.input.path else {
                return Err(invalid("Barra de treliça com traçado não retilíneo."));
            };
            let mut edge = [0usize; 2];
            for (slot, (node, point)) in edge
                .iter_mut()
                .zip(record.node_ids.iter().zip([start, end]))
            {
                *slot = *node_index.entry(*node).or_insert_with(|| {
                    points.push(point.clone());
                    points.len() - 1
                });
            }
            edges.push(edge);
        }
        let points = points
            .iter()
            .map(|p| transform.point(project, p, &mut notes))
            .collect::<Result<Vec<_>, _>>()?;
        let first = &bars[0].1.input;
        let section_id = first.sections[0].section_id;
        let truss_name = first
            .name
            .rsplit_once(" / barra ")
            .map_or(first.name.as_str(), |x| x.0);
        let new_truss = Uuid::new_v4();
        let before: BTreeSet<_> = project.objects.iter().map(|o| o.id).collect();
        framing::apply(
            project,
            FramingEdit::CreateTruss {
                id: new_truss,
                name: transform.name(truss_name),
                points,
                edges: edges.clone(),
                material_id: first.material_id,
                section_id,
            },
            actor,
            revision,
        )?;
        let created = new_object_ids(&before, project);
        for (index, (base_id, record)) in bars.iter().enumerate() {
            let suffix = format!(" / barra {}", index + 1);
            let copy = created
                .iter()
                .copied()
                .find(|id| {
                    project
                        .objects
                        .iter()
                        .any(|o| o.id == *id && o.name.ends_with(&suffix))
                })
                .ok_or_else(|| invalid("Cópia de treliça incompleta."))?;
            let new_record =
                framing::metadata(project.objects.iter().find(|o| o.id == copy).unwrap())?
                    .ok_or_else(|| invalid("Cópia de treliça sem registro."))?;
            for (old, new) in record.node_ids.iter().zip(&new_record.node_ids) {
                transform.node_map.insert(*old, *new);
            }
            for (old, new) in record.member_ids.iter().zip(&new_record.member_ids) {
                member_map.insert(*old, *new);
            }
            transform.object_map.insert(*base_id, copy);
            set_origin(project, copy, origin(group_id, instance_id, *base_id))?;
            members.push(InstanceMember {
                base_id: *base_id,
                copy_id: copy,
                synced_sha256: String::new(),
                exception: false,
            });
        }
    }
    // Framing members: owners of shared nodes first (topological order).
    let owner: BTreeMap<Uuid, Uuid> = framing_items
        .iter()
        .flat_map(|(id, record)| record.owned_node_ids.iter().map(move |n| (*n, *id)))
        .collect();
    let mut pending: Vec<_> = framing_items;
    while !pending.is_empty() {
        let ready = pending.iter().position(|(_, record)| {
            let mut refs: Vec<Uuid> = record.input.connections.iter().flatten().copied().collect();
            let path_nodes = match &record.input.path {
                MemberPath::Straight { start, end } => vec![start, end],
                MemberPath::CircularArc {
                    start,
                    through,
                    end,
                    ..
                } => vec![start, through, end],
            };
            refs.extend(path_nodes.into_iter().filter_map(|p| match p {
                LayoutPoint::Node { node_id } => Some(*node_id),
                _ => None,
            }));
            refs.iter().all(|n| {
                owner
                    .get(n)
                    .is_none_or(|o| transform.object_map.contains_key(o))
                    || transform.node_map.contains_key(n)
            })
        });
        let Some(index) = ready else {
            return Err(invalid(
                "Dependência circular entre nós compartilhados da seleção.",
            ));
        };
        let (base_id, record) = pending.remove(index);
        let input = transform.framing(project, &record.input, &mut notes)?;
        let copy = Uuid::new_v4();
        framing::apply(
            project,
            FramingEdit::PutMember {
                id: copy,
                input: Box::new(input),
            },
            actor,
            revision,
        )?;
        let new_record = framing::metadata(project.objects.iter().find(|o| o.id == copy).unwrap())?
            .ok_or_else(|| invalid("Cópia sem registro."))?;
        for (old, new) in record.node_ids.iter().zip(&new_record.node_ids) {
            transform.node_map.entry(*old).or_insert(*new);
        }
        for (old, new) in record.member_ids.iter().zip(&new_record.member_ids) {
            member_map.insert(*old, *new);
        }
        transform.object_map.insert(base_id, copy);
        set_origin(project, copy, origin(group_id, instance_id, base_id))?;
        members.push(InstanceMember {
            base_id,
            copy_id: copy,
            synced_sha256: String::new(),
            exception: false,
        });
    }
    for (base_id, spec) in surface_items {
        let copy_spec = transform.surface(&spec, &mut notes)?;
        let before: BTreeSet<_> = project.objects.iter().map(|o| o.id).collect();
        surfaces::apply(
            project,
            SurfaceEdit::Create { surface: copy_spec },
            actor,
            revision,
        )?;
        let copy = *new_object_ids(&before, project)
            .first()
            .ok_or_else(|| invalid("Cópia de superfície não criada."))?;
        transform.object_map.insert(base_id, copy);
        set_origin(project, copy, origin(group_id, instance_id, base_id))?;
        members.push(InstanceMember {
            base_id,
            copy_id: copy,
            synced_sha256: String::new(),
            exception: false,
        });
    }
    for (base_id, spec) in assembly_items {
        let copy_spec = transform.assembly(&spec, &mut notes)?;
        let before: BTreeSet<_> = project.objects.iter().map(|o| o.id).collect();
        assemblies::apply(
            project,
            AssemblyEdit::Create {
                assembly: copy_spec,
            },
            actor,
            revision,
        )?;
        let created = new_object_ids(&before, project);
        let copy = created
            .iter()
            .copied()
            .find(|id| {
                project
                    .objects
                    .iter()
                    .any(|o| o.id == *id && assemblies::metadata(o).ok().flatten().is_some())
            })
            .ok_or_else(|| invalid("Cópia de conjunto não criada."))?;
        transform.object_map.insert(base_id, copy);
        set_origin(project, copy, origin(group_id, instance_id, base_id))?;
        members.push(InstanceMember {
            base_id,
            copy_id: copy,
            synced_sha256: String::new(),
            exception: false,
        });
    }
    // Actions and mechanical hypotheses on copied nodes are copied with them.
    let mut copied_entities = Vec::new();
    let actions: Vec<NodalAction> = project
        .model
        .actions
        .iter()
        .filter(|a| transform.node_map.contains_key(&a.application_node_id))
        .cloned()
        .collect();
    let reused = |node: &Uuid| existing_nodes.contains(node);
    for action in actions {
        if reused(&transform.node_map[&action.application_node_id]) {
            notes.push(format!(
                "Ação '{}' não copiada: o nó de destino já existia (empilhamento).",
                action.name
            ));
            continue;
        }
        let frame = match action.frame {
            ActionFrame::Engineering {} => ActionFrame::Engineering {},
            ActionFrame::MemberLocal { member_id } => match member_map.get(&member_id) {
                Some(mapped) => ActionFrame::MemberLocal { member_id: *mapped },
                None => {
                    notes.push(format!(
                        "Ação '{}' em eixo de barra externa não copiada.",
                        action.name
                    ));
                    continue;
                }
            },
        };
        let id = Uuid::new_v4();
        project.model.actions.push(NodalAction {
            id,
            name: transform.name(&action.name),
            application_node_id: transform.node_map[&action.application_node_id],
            force: action.force,
            couple: action.couple,
            frame,
        });
        record_identity(project, id, actor, revision, false)?;
        set_origin(project, id, origin(group_id, instance_id, action.id))?;
        copied_entities.push([action.id, id]);
    }
    let hypotheses = mechanics::state(project)?;
    let mut edits = Vec::new();
    for support in &hypotheses.supports {
        if let Some(node) = transform.node_map.get(&support.spec.node_id) {
            if reused(node) {
                notes.push(format!(
                    "Apoio '{}' não copiado: o nó de destino já existia (empilhamento).",
                    support.spec.name
                ));
                continue;
            }
            let mut spec = support.spec.clone();
            spec.node_id = *node;
            spec.name = transform.name(&spec.name);
            edits.push((
                support.id,
                MechanicsEdit::PutSupport {
                    id: Uuid::new_v4(),
                    support: spec,
                },
            ));
        }
    }
    for release in &hypotheses.releases {
        if let Some(member) = member_map.get(&release.spec.member_id) {
            let mut spec = release.spec.clone();
            spec.member_id = *member;
            edits.push((
                release.id,
                MechanicsEdit::PutRelease {
                    id: Uuid::new_v4(),
                    release: spec,
                },
            ));
        }
    }
    for link in &hypotheses.links {
        if let (Some(master), Some(slave)) = (
            transform.node_map.get(&link.spec.master_node_id),
            transform.node_map.get(&link.spec.slave_node_id),
        ) {
            if reused(master) || reused(slave) {
                notes.push(format!(
                    "Vínculo '{}' não copiado: nó de destino já existia (empilhamento).",
                    link.spec.name
                ));
                continue;
            }
            let mut spec = link.spec.clone();
            spec.master_node_id = *master;
            spec.slave_node_id = *slave;
            spec.name = transform.name(&spec.name);
            edits.push((
                link.id,
                MechanicsEdit::PutRigidLink {
                    id: Uuid::new_v4(),
                    link: spec,
                },
            ));
        }
    }
    for item in &hypotheses.one_way_members {
        if let Some(member) = member_map.get(&item.spec.member_id) {
            let mut spec = item.spec.clone();
            spec.member_id = *member;
            edits.push((
                item.id,
                MechanicsEdit::PutOneWayMember {
                    id: Uuid::new_v4(),
                    member: spec,
                },
            ));
        }
    }
    // Floor diaphragms and multipoint equations are not copied: a copied level
    // needs its own master node and justification (PRU-024).
    for diaphragm in &hypotheses.diaphragms {
        if diaphragm
            .spec
            .node_ids
            .iter()
            .chain([&diaphragm.spec.master_node_id])
            .any(|n| transform.node_map.contains_key(n))
        {
            notes.push(format!(
                "Diafragma '{}' não copiado: registre o diafragma do nível copiado com seu próprio mestre.",
                diaphragm.spec.name
            ));
        }
    }
    for equation in &hypotheses.equations {
        if equation
            .spec
            .terms
            .iter()
            .any(|t| transform.node_map.contains_key(&t.node_id))
        {
            notes.push(format!(
                "Equação de vínculo '{}' não copiada: registre-a no elemento copiado.",
                equation.spec.name
            ));
        }
    }
    for offset in &hypotheses.offsets {
        if let Some(member) = member_map.get(&offset.member_id) {
            let metres = |p: Point3| PointInput {
                values: p.as_array(),
                unit: LengthUnit::Metre,
            };
            edits.push((
                offset.id,
                MechanicsEdit::PutOffset {
                    id: Uuid::new_v4(),
                    offset: mechanics::OffsetInput {
                        member_id: *member,
                        start: metres(offset.start_m),
                        end: metres(offset.end_m),
                        justification: offset.justification.clone(),
                    },
                },
            ));
        }
    }
    for (old, edit) in edits {
        let new = match &edit {
            MechanicsEdit::PutSupport { id, .. }
            | MechanicsEdit::PutRelease { id, .. }
            | MechanicsEdit::PutRigidLink { id, .. }
            | MechanicsEdit::PutOffset { id, .. }
            | MechanicsEdit::PutDiaphragm { id, .. }
            | MechanicsEdit::PutConstraintEquation { id, .. }
            | MechanicsEdit::PutOneWayMember { id, .. }
            | MechanicsEdit::PutConstitutiveLaw { id, .. }
            | MechanicsEdit::PutFiberSection { id, .. }
            | MechanicsEdit::PutNonlinearMember { id, .. }
            | MechanicsEdit::PutNonlinearSpring { id, .. } => *id,
            MechanicsEdit::Remove { .. } => unreachable!(),
        };
        mechanics::apply(project, edit, actor, revision)?;
        set_origin(project, new, origin(group_id, instance_id, old))?;
        copied_entities.push([old, new]);
    }
    for member in &mut members {
        member.synced_sha256 = spec_hash(project, member.copy_id)?;
    }
    notes.sort();
    notes.dedup();
    Ok(PatternInstance {
        id: instance_id,
        name: name.to_owned(),
        linked,
        placement,
        members,
        copied_entities,
        notes,
    })
}

/// What a propagation would do, for UI and MCP previews.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PropagationEntry {
    pub instance_id: Uuid,
    pub instance_name: String,
    pub base_id: Uuid,
    pub copy_id: Uuid,
    pub copy_name: String,
    pub action: String,
}

pub fn propagation_plan(
    project: &Project,
    group_id: Uuid,
) -> Result<Vec<PropagationEntry>, DomainError> {
    let state = state(project)?;
    let group = state
        .groups
        .iter()
        .find(|g| g.id == group_id)
        .ok_or(DomainError::UnknownReference(group_id))?;
    let mut plan = Vec::new();
    for instance in &group.instances {
        for member in &instance.members {
            let copy = project.objects.iter().find(|o| o.id == member.copy_id);
            let action = if !instance.linked {
                "sem vínculo: mantida"
            } else if copy.is_none() {
                "cópia retirada: ignorada"
            } else if member.exception {
                "exceção declarada: mantida"
            } else if spec_hash(project, member.copy_id)? != member.synced_sha256 {
                "alterada localmente: mantida como exceção"
            } else {
                "atualizar pela base"
            };
            plan.push(PropagationEntry {
                instance_id: instance.id,
                instance_name: instance.name.clone(),
                base_id: member.base_id,
                copy_id: member.copy_id,
                copy_name: copy.map_or_else(String::new, |o| o.name.clone()),
                action: action.into(),
            });
        }
    }
    Ok(plan)
}

/// Read-only view used by the interface and MCP: every group with its
/// instances and the propagation plan (which copy follows the base and which
/// stays as an exception), plus starter models with hypotheses and data still
/// undefined. Results invalidated by a change are given by the transaction
/// preview of the same command.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct PatternReport {
    pub groups: Vec<GroupReport>,
    pub starters: Vec<StarterRecord>,
    pub calculation_available: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct GroupReport {
    pub group: PatternGroup,
    pub plan: Vec<PropagationEntry>,
}

pub fn report(project: &Project) -> Result<PatternReport, DomainError> {
    let state = state(project)?;
    let groups = state
        .groups
        .iter()
        .map(|group| {
            Ok(GroupReport {
                group: group.clone(),
                plan: propagation_plan(project, group.id)?,
            })
        })
        .collect::<Result<Vec<_>, DomainError>>()?;
    Ok(PatternReport {
        groups,
        starters: state.starters,
        calculation_available: false,
    })
}

fn propagate(
    project: &mut Project,
    group_id: Uuid,
    actor: &str,
    revision: u64,
) -> Result<(), DomainError> {
    let mut state = state(project)?;
    let group_index = state
        .groups
        .iter()
        .position(|g| g.id == group_id)
        .ok_or(DomainError::UnknownReference(group_id))?;
    let group = state.groups[group_index].clone();
    let mut updated = 0usize;
    for (instance_index, instance) in group.instances.iter().enumerate() {
        if !instance.linked {
            continue;
        }
        let mut transform = Transform {
            translation: Vector3::from(instance.placement.translation_m.as_array()),
            level_map: instance.placement.level_map,
            node_map: BTreeMap::new(),
            object_map: instance
                .members
                .iter()
                .map(|m| (m.base_id, m.copy_id))
                .collect(),
            suffix: instance.name.clone(),
            stack_nodes: Vec::new(),
        };
        for member in &instance.members {
            let (Some(base), Some(copy)) = (
                project.objects.iter().find(|o| o.id == member.base_id),
                project.objects.iter().find(|o| o.id == member.copy_id),
            ) else {
                continue;
            };
            if let (Some(b), Some(c)) = (framing::metadata(base)?, framing::metadata(copy)?) {
                for (old, new) in b.node_ids.iter().zip(&c.node_ids) {
                    transform.node_map.insert(*old, *new);
                }
            }
        }
        for (member_index, member) in instance.members.iter().enumerate() {
            if member.exception
                || !project.objects.iter().any(|o| o.id == member.copy_id)
                || !project.objects.iter().any(|o| o.id == member.base_id)
                || spec_hash(project, member.copy_id)? != member.synced_sha256
            {
                continue;
            }
            let mut notes = Vec::new();
            match spec_of(project, member.base_id)? {
                Spec::Framing(input) => {
                    let mut input = transform.framing(project, &input, &mut notes)?;
                    // Topology of an existing copy is preserved; only parameters follow the base.
                    if let Spec::Framing(current) = spec_of(project, member.copy_id)? {
                        input.connections = current.connections;
                        if *current == input {
                            continue;
                        }
                    }
                    framing::apply(
                        project,
                        FramingEdit::PutMember {
                            id: member.copy_id,
                            input: Box::new(input),
                        },
                        actor,
                        revision,
                    )
                    .map_err(|e| {
                        invalid(format!(
                            "Atualizar a cópia {} exige recriá-la: {e}",
                            member.copy_id
                        ))
                    })?;
                }
                Spec::Surface(spec) => {
                    let spec = transform.surface(&spec, &mut notes)?;
                    if matches!(spec_of(project, member.copy_id)?, Spec::Surface(current) if *current == spec)
                    {
                        continue;
                    }
                    surfaces::apply(
                        project,
                        SurfaceEdit::Update {
                            object_id: member.copy_id,
                            surface: spec,
                        },
                        actor,
                        revision,
                    )?;
                }
                Spec::Assembly(_) => continue,
            }
            updated += 1;
            state.groups[group_index].instances[instance_index].members[member_index]
                .synced_sha256 = spec_hash(project, member.copy_id)?;
        }
    }
    if updated == 0 {
        return Err(invalid(
            "Nenhuma cópia vinculada a atualizar: todas são exceções, sem vínculo ou já iguais à base.",
        ));
    }
    store(project, &state)
}

fn batch_assign(
    project: &mut Project,
    object_ids: &[Uuid],
    material_id: Option<Uuid>,
    section_id: Option<Uuid>,
    level_map: Option<[Uuid; 2]>,
    actor: &str,
    revision: u64,
) -> Result<(), DomainError> {
    let unique: BTreeSet<_> = object_ids.iter().collect();
    if unique.is_empty() || unique.len() != object_ids.len() || unique.len() > MAX_BATCH_OBJECTS {
        return Err(invalid(
            "Selecione de 1 a 5000 peças distintas para a edição em lote.",
        ));
    }
    if material_id.is_none() && section_id.is_none() && level_map.is_none() {
        return Err(invalid(
            "Escolha material, seção ou nível para alterar em lote.",
        ));
    }
    if let Some(material) = material_id
        && !project.model.materials.iter().any(|m| m.id == material)
    {
        return Err(invalid(format!("Material {material} inexistente.")));
    }
    let dz = match level_map {
        Some([from, to]) => {
            let levels = layout::state(project)?.levels;
            let elevation = |id: Uuid| {
                levels
                    .iter()
                    .find(|l| l.id == id)
                    .map(|l| l.elevation_m)
                    .ok_or(DomainError::UnknownReference(id))
            };
            elevation(to)? - elevation(from)?
        }
        None => 0.0,
    };
    let from_elevation = match level_map {
        Some([from, _]) => layout::state(project)?
            .levels
            .into_iter()
            .find(|l| l.id == from)
            .map(|l| l.elevation_m),
        None => None,
    };
    let mut framing_batch = Vec::new();
    let mut surface_batch = Vec::new();
    for id in object_ids {
        let name = project
            .objects
            .iter()
            .find(|o| o.id == *id)
            .map(|o| o.name.clone())
            .ok_or(DomainError::UnknownReference(*id))?;
        let context = format!("Peça '{name}' ({id})");
        match spec_of(project, *id)? {
            Spec::Framing(input) => {
                let mut input = *input;
                if let Some(material) = material_id {
                    input.material_id = material;
                }
                if let Some(section) = section_id {
                    if input.variation != framing::SectionVariation::Constant {
                        return Err(invalid(format!(
                            "{context}: seção variável; altere suas estações individualmente."
                        )));
                    }
                    for station in &mut input.sections {
                        station.section_id = section;
                    }
                }
                if let Some([from, to]) = level_map {
                    let shift = |p: &LayoutPoint| -> Result<LayoutPoint, DomainError> {
                        Ok(match p {
                            LayoutPoint::AxisStation {
                                axis_id,
                                station,
                                level_id,
                                offset,
                            } if *level_id == from => LayoutPoint::AxisStation {
                                axis_id: *axis_id,
                                station: station.clone(),
                                level_id: to,
                                offset: offset.clone(),
                            },
                            LayoutPoint::GridIntersection {
                                first_axis_id,
                                second_axis_id,
                                level_id,
                                offset,
                            } if *level_id == from => LayoutPoint::GridIntersection {
                                first_axis_id: *first_axis_id,
                                second_axis_id: *second_axis_id,
                                level_id: to,
                                offset: offset.clone(),
                            },
                            LayoutPoint::Coordinates { position } => {
                                let mut v = position.to_si()?.as_array();
                                if from_elevation
                                    .is_some_and(|z| (v[2] - z).abs() <= SAME_POSITION_M)
                                {
                                    v[2] += dz;
                                }
                                LayoutPoint::Coordinates {
                                    position: PointInput {
                                        values: v,
                                        unit: LengthUnit::Metre,
                                    },
                                }
                            }
                            other => other.clone(),
                        })
                    };
                    input.path = match &input.path {
                        MemberPath::Straight { start, end } => MemberPath::Straight {
                            start: shift(start)?,
                            end: shift(end)?,
                        },
                        MemberPath::CircularArc {
                            start,
                            through,
                            end,
                            segments,
                        } => MemberPath::CircularArc {
                            start: shift(start)?,
                            through: shift(through)?,
                            end: shift(end)?,
                            segments: *segments,
                        },
                    };
                }
                framing_batch.push((*id, input));
            }
            Spec::Surface(spec) => {
                if section_id.is_some() {
                    return Err(invalid(format!(
                        "{context}: superfície não possui seção de barra."
                    )));
                }
                let mut spec = *spec;
                if let Some(material) = material_id {
                    spec.material_id = Some(material);
                }
                if let Some(z) = from_elevation {
                    let mut origin = spec.frame.origin_m.as_array();
                    if (origin[2] - z).abs() <= SAME_POSITION_M {
                        origin[2] += dz;
                        spec.frame.origin_m = Point3::try_from(origin)?;
                    }
                }
                surface_batch.push((*id, context, spec));
            }
            Spec::Assembly(_) => {
                return Err(invalid(format!(
                    "{context}: conjuntos são editados pelo formulário próprio."
                )));
            }
        }
    }
    // Bars first: slabs may be supported by them.
    if !framing_batch.is_empty()
        && let Err(error) = framing::put_members(project, framing_batch.clone(), actor, revision)
    {
        // Locate the offending piece for a precise message (error path only).
        let mut probe = project.clone();
        for (id, input) in framing_batch {
            if let Err(e) = framing::apply(
                &mut probe,
                FramingEdit::PutMember {
                    id,
                    input: Box::new(input),
                },
                actor,
                revision,
            ) {
                let name = probe
                    .objects
                    .iter()
                    .find(|o| o.id == id)
                    .map(|o| o.name.clone())
                    .unwrap_or_default();
                return Err(invalid(format!("Peça '{name}' ({id}): {e}")));
            }
        }
        return Err(error);
    }
    for (id, context, spec) in surface_batch {
        surfaces::apply(
            project,
            SurfaceEdit::Update {
                object_id: id,
                surface: spec,
            },
            actor,
            revision,
        )
        .map_err(|e| invalid(format!("{context}: {e}")))?;
    }
    Ok(())
}

fn starter(
    project: &mut Project,
    id: Uuid,
    input: &StarterInput,
    actor: &str,
    revision: u64,
) -> Result<StarterRecord, DomainError> {
    validate_name(&input.name)?;
    let bays_ok = |n: u16| (1..=MAX_STARTER_BAYS).contains(&n);
    let storeys = match input.kind {
        StarterKind::House | StarterKind::Warehouse => 1,
        StarterKind::Building => input.storeys,
    };
    if !bays_ok(input.bays_x)
        || !bays_ok(input.bays_y)
        || !(1..=MAX_STARTER_STOREYS).contains(&storeys)
    {
        return Err(invalid(
            "Use de 1 a 12 vãos por direção e de 1 a 40 pavimentos.",
        ));
    }
    let length = |value: &str, label: &str| -> Result<f64, DomainError> {
        let v = layout::parse_length(value).map_err(|e| invalid(format!("{label}: {e}")))?;
        if v <= 0.0 {
            Err(invalid(format!("{label}: informe medida positiva.")))
        } else {
            Ok(v)
        }
    };
    let sx = length(&input.span_x, "Vão em X")?;
    let sy = length(&input.span_y, "Vão em Y")?;
    let h = length(&input.storey_height, "Altura do pavimento")?;
    let thickness = length(&input.slab_thickness, "Espessura da laje")?;
    let rise = if input.kind == StarterKind::Warehouse {
        length(&input.roof_rise, "Altura da cumeeira")?
    } else {
        0.0
    };
    if !project
        .model
        .materials
        .iter()
        .any(|m| m.id == input.material_id)
    {
        return Err(invalid(
            "Escolha um material existente para o modelo de partida.",
        ));
    }
    let before_objects: BTreeSet<_> = project.objects.iter().map(|o| o.id).collect();
    let mut layout_ids = Vec::new();
    let mut levels = Vec::new();
    for k in 0..=storeys {
        let level = Uuid::new_v4();
        layout::apply(
            project,
            LayoutEdit::PutLevel {
                id: level,
                name: if k == 0 {
                    "Fundação".into()
                } else {
                    format!("Pavimento {k}")
                },
                elevation: format!("{} m", f64::from(k) * h),
            },
            actor,
            revision,
        )?;
        layout_ids.push(level);
        levels.push(level);
    }
    let mut axes_x = Vec::new();
    for i in 0..=input.bays_x {
        let axis = Uuid::new_v4();
        layout::apply(
            project,
            LayoutEdit::PutAxis {
                id: axis,
                input: layout::AxisInput {
                    name: format!("{}", i + 1),
                    origin: PointInput {
                        values: [f64::from(i) * sx, -1.0, 0.0],
                        unit: LengthUnit::Metre,
                    },
                    angle_degrees: 90.0,
                    offset: "0 m".into(),
                    extent: format!("{} m", f64::from(input.bays_y) * sy + 2.0),
                    frame_id: None,
                },
            },
            actor,
            revision,
        )?;
        layout_ids.push(axis);
        axes_x.push(axis);
    }
    let mut axes_y = Vec::new();
    for j in 0..=input.bays_y {
        let axis = Uuid::new_v4();
        let letter = char::from(b'A' + (j as u8 % 26));
        layout::apply(
            project,
            LayoutEdit::PutAxis {
                id: axis,
                input: layout::AxisInput {
                    name: letter.to_string(),
                    origin: PointInput {
                        values: [-1.0, f64::from(j) * sy, 0.0],
                        unit: LengthUnit::Metre,
                    },
                    angle_degrees: 0.0,
                    offset: "0 m".into(),
                    extent: format!("{} m", f64::from(input.bays_x) * sx + 2.0),
                    frame_id: None,
                },
            },
            actor,
            revision,
        )?;
        layout_ids.push(axis);
        axes_y.push(axis);
    }
    let grid = |i: usize, j: usize, level: Uuid| LayoutPoint::GridIntersection {
        first_axis_id: axes_x[i],
        second_axis_id: axes_y[j],
        level_id: level,
        offset: "0 m".into(),
    };
    let member = |project: &mut Project,
                  name: String,
                  kind: framing::MemberKind,
                  start: LayoutPoint,
                  end: LayoutPoint,
                  section: Uuid,
                  connections: [Option<Uuid>; 2]|
     -> Result<framing::FramingRecord, DomainError> {
        let id = Uuid::new_v4();
        framing::apply(
            project,
            FramingEdit::PutMember {
                id,
                input: Box::new(FramingInput {
                    name,
                    kind,
                    path: MemberPath::Straight { start, end },
                    material_id: input.material_id,
                    sections: vec![framing::SectionStation {
                        fraction: 0.0,
                        section_id: section,
                    }],
                    variation: framing::SectionVariation::Constant,
                    alignment: framing::SectionAlignment::Centroid,
                    eccentricity: PointInput {
                        values: [0.0; 3],
                        unit: LengthUnit::Metre,
                    },
                    roll_degrees: 0.0,
                    connections,
                }),
            },
            actor,
            revision,
        )?;
        framing::metadata(project.objects.iter().find(|o| o.id == id).unwrap())?
            .ok_or_else(|| invalid("Peça não registrada."))
    };
    let spec = |name: String,
                kind: framing::MemberKind,
                start: LayoutPoint,
                end: LayoutPoint,
                section: Uuid,
                connections: [Option<Uuid>; 2]| FramingInput {
        name,
        kind,
        path: MemberPath::Straight { start, end },
        material_id: input.material_id,
        sections: vec![framing::SectionStation {
            fraction: 0.0,
            section_id: section,
        }],
        variation: framing::SectionVariation::Constant,
        alignment: framing::SectionAlignment::Centroid,
        eccentricity: PointInput {
            values: [0.0; 3],
            unit: LengthUnit::Metre,
        },
        roll_degrees: 0.0,
        connections,
    };
    let record_of = |project: &Project, id: Uuid| -> Result<framing::FramingRecord, DomainError> {
        framing::metadata(
            project
                .objects
                .iter()
                .find(|o| o.id == id)
                .ok_or(DomainError::UnknownReference(id))?,
        )?
        .ok_or_else(|| invalid("Peça não registrada."))
    };
    let nx = usize::from(input.bays_x);
    let ny = usize::from(input.bays_y);
    let mut top_nodes: BTreeMap<(usize, usize), Uuid> = BTreeMap::new();
    let mut environments = Vec::new();
    for k in 1..=usize::from(storeys) {
        // Columns of one storey are independent of each other: one batch.
        let mut columns = Vec::new();
        for i in 0..=nx {
            for j in 0..=ny {
                let below = top_nodes.get(&(i, j)).copied();
                columns.push((
                    (i, j),
                    Uuid::new_v4(),
                    spec(
                        format!("P{}{} pav. {k}", i + 1, j + 1),
                        framing::MemberKind::Column,
                        grid(i, j, levels[k - 1]),
                        grid(i, j, levels[k]),
                        input.column_section_id,
                        [below, None],
                    ),
                ));
            }
        }
        framing::put_members(
            project,
            columns.iter().map(|(_, id, s)| (*id, s.clone())).collect(),
            actor,
            revision,
        )?;
        let mut next = BTreeMap::new();
        for (key, id, _) in &columns {
            next.insert(
                *key,
                *record_of(project, *id)?
                    .node_ids
                    .last()
                    .ok_or_else(|| invalid("Pilar sem nó."))?,
            );
        }
        top_nodes = next;
        let environment = Uuid::new_v4();
        project.environments.push(Environment {
            id: environment,
            name: format!("Pavimento {k}"),
            extensions: BTreeMap::new(),
        });
        record_identity(project, environment, actor, revision, true)?;
        environments.push(environment);
        if input.kind == StarterKind::Warehouse {
            // Portal frames along X at each Y line: two rafters to a ridge node.
            for j in 0..=ny {
                let left = top_nodes[&(0, j)];
                let right = top_nodes[&(nx, j)];
                let ridge = LayoutPoint::Coordinates {
                    position: PointInput {
                        values: [
                            f64::from(input.bays_x) * sx / 2.0,
                            f64::from(j as u16) * sy,
                            h + rise,
                        ],
                        unit: LengthUnit::Metre,
                    },
                };
                let a = member(
                    project,
                    format!("Banzo esquerdo {}", j + 1),
                    framing::MemberKind::Beam,
                    grid(0, j, levels[k]),
                    ridge.clone(),
                    input.beam_section_id,
                    [Some(left), None],
                )?;
                let ridge_node = *a.node_ids.last().unwrap();
                member(
                    project,
                    format!("Banzo direito {}", j + 1),
                    framing::MemberKind::Beam,
                    LayoutPoint::Node {
                        node_id: ridge_node,
                    },
                    grid(nx, j, levels[k]),
                    input.beam_section_id,
                    [Some(ridge_node), Some(right)],
                )?;
            }
            continue;
        }
        // Beams only reference column top nodes, never each other: one batch.
        let mut beams = Vec::new();
        for j in 0..=ny {
            for i in 0..nx {
                beams.push((
                    Uuid::new_v4(),
                    spec(
                        format!(
                            "V{}{}-{} pav. {k}",
                            char::from(b'A' + (j as u8 % 26)),
                            i + 1,
                            i + 2
                        ),
                        framing::MemberKind::Beam,
                        grid(i, j, levels[k]),
                        grid(i + 1, j, levels[k]),
                        input.beam_section_id,
                        [Some(top_nodes[&(i, j)]), Some(top_nodes[&(i + 1, j)])],
                    ),
                ));
            }
        }
        for i in 0..=nx {
            for j in 0..ny {
                beams.push((
                    Uuid::new_v4(),
                    spec(
                        format!(
                            "V{}{}-{} pav. {k}",
                            i + 1,
                            char::from(b'A' + (j as u8 % 26)),
                            char::from(b'A' + ((j + 1) as u8 % 26))
                        ),
                        framing::MemberKind::Beam,
                        grid(i, j, levels[k]),
                        grid(i, j + 1, levels[k]),
                        input.beam_section_id,
                        [Some(top_nodes[&(i, j)]), Some(top_nodes[&(i, j + 1)])],
                    ),
                ));
            }
        }
        framing::put_members(project, beams, actor, revision)?;
        for i in 0..nx {
            for j in 0..ny {
                let (x0, y0) = (f64::from(i as u16) * sx, f64::from(j as u16) * sy);
                surfaces::apply(
                    project,
                    SurfaceEdit::Create {
                        surface: SurfaceSpec {
                            name: format!("L{}{} pav. {k}", i + 1, j + 1),
                            role: crate::model::PhysicalRole::AnalyticalSource,
                            material_id: Some(input.material_id),
                            environment_id: Some(environment),
                            frame: SurfaceFrame {
                                origin_m: Point3::try_from([x0, y0, f64::from(k as u16) * h])?,
                                u: [1.0, 0.0, 0.0],
                                v: [0.0, 1.0, 0.0],
                            },
                            kind: SurfaceKind::SolidSlab {},
                            outline: vec![
                                LocalPoint { x_m: 0.0, y_m: 0.0 },
                                LocalPoint { x_m: sx, y_m: 0.0 },
                                LocalPoint { x_m: sx, y_m: sy },
                                LocalPoint { x_m: 0.0, y_m: sy },
                            ],
                            openings: vec![],
                            thickness_m: thickness,
                            regions: vec![],
                            supports: vec![],
                            edge_conditions: vec![],
                        },
                    },
                    actor,
                    revision,
                )?;
            }
        }
    }
    let created_object_ids = new_object_ids(&before_objects, project);
    let mut hypotheses = vec![
        "Pilares e vigas compartilham nós declarados explicitamente (ligação contínua); confirme cada ligação.".to_string(),
        "Seções e material escolhidos pelo usuário; nenhum pré-dimensionamento foi executado.".into(),
        "Eixos e níveis gerados em malha regular; ajuste à arquitetura real.".into(),
    ];
    let mut undefined = vec![
        "Apoios de fundação não definidos (nenhum vínculo foi criado).".to_string(),
        "Ações permanentes, variáveis e excepcionais não definidas.".into(),
        "Apoios das lajes não declarados: as bordas permanecem livres até a revisão.".into(),
        "Classe de agressividade, cobrimentos e durabilidade não definidos.".into(),
        "Cálculo estrutural não executado; o modelo é apenas de partida.".into(),
    ];
    match input.kind {
        StarterKind::Warehouse => {
            hypotheses.push("Pórticos planos com banzos inclinados ligados na cumeeira; travamentos não gerados.".into());
            undefined
                .push("Cobertura, terças, contraventamentos e ação do vento não definidos.".into());
        }
        StarterKind::House => undefined.push("Telhado e paredes de vedação não modelados.".into()),
        StarterKind::Building => {
            undefined.push("Escadas, núcleos e reservatórios não modelados.".into())
        }
    }
    Ok(StarterRecord {
        id,
        kind: input.kind,
        name: input.name.clone(),
        created_object_ids,
        created_layout_ids: layout_ids,
        environment_ids: environments,
        hypotheses,
        undefined,
    })
}

pub fn apply(
    project: &mut Project,
    edit: PatternEdit,
    actor: &str,
    revision: u64,
) -> Result<(), DomainError> {
    validate_name(actor)?;
    let fresh = |project: &Project, id: Uuid| -> Result<(), DomainError> {
        if id.is_nil() || project.model.identities.contains_key(&id) {
            Err(DomainError::DuplicateIdentity(id))
        } else {
            Ok(())
        }
    };
    let (copy_args, group_name) = match edit {
        PatternEdit::CopySet {
            group_id,
            instance_id,
            name,
            object_ids,
            translation,
            linked,
        } => {
            let t = translation.to_si()?;
            (
                (
                    group_id,
                    instance_id,
                    name,
                    object_ids,
                    Placement {
                        translation_m: t,
                        level_map: None,
                    },
                    linked,
                    false,
                ),
                None::<String>,
            )
        }
        PatternEdit::CopyLevel {
            group_id,
            instance_id,
            name,
            from_level_id,
            to_level_id,
            linked,
            stack_on_source,
        } => {
            let levels = layout::state(project)?.levels;
            let find = |id: Uuid| {
                levels
                    .iter()
                    .find(|l| l.id == id)
                    .ok_or(DomainError::UnknownReference(id))
            };
            let (from, to) = (find(from_level_id)?, find(to_level_id)?);
            if from.id == to.id {
                return Err(invalid("Escolha níveis de origem e destino distintos."));
            }
            let group_name = format!("Pavimento {}", from.name);
            let dz = to.elevation_m - from.elevation_m;
            let objects = if state(project)?.groups.iter().any(|g| g.id == group_id) {
                vec![]
            } else {
                let found = objects_on_level(project, from_level_id)?;
                if found.is_empty() {
                    return Err(invalid(format!(
                        "Nenhuma peça termina no nível '{}'.",
                        from.name
                    )));
                }
                found
            };
            (
                (
                    group_id,
                    instance_id,
                    name,
                    objects,
                    Placement {
                        translation_m: Point3::try_from([0.0, 0.0, dz])?,
                        level_map: Some([from_level_id, to_level_id]),
                    },
                    linked,
                    stack_on_source,
                ),
                Some(group_name),
            )
        }
        PatternEdit::Propagate { group_id } => {
            return propagate(project, group_id, actor, revision);
        }
        PatternEdit::SetException {
            instance_id,
            copy_id,
            exception,
        } => {
            let mut state = state(project)?;
            let member = state
                .groups
                .iter_mut()
                .flat_map(|g| g.instances.iter_mut())
                .find(|i| i.id == instance_id)
                .ok_or(DomainError::UnknownReference(instance_id))?
                .members
                .iter_mut()
                .find(|m| m.copy_id == copy_id)
                .ok_or(DomainError::UnknownReference(copy_id))?;
            if member.exception == exception {
                return Err(invalid("A cópia já está nesse estado."));
            }
            member.exception = exception;
            if !exception {
                // Re-linking requires the copy to be refreshed by the next propagation.
                member.synced_sha256 = spec_hash(project, copy_id)?;
            }
            return store(project, &state);
        }
        PatternEdit::BatchAssign {
            object_ids,
            material_id,
            section_id,
            level_map,
        } => {
            return batch_assign(
                project,
                &object_ids,
                material_id,
                section_id,
                level_map,
                actor,
                revision,
            );
        }
        PatternEdit::CreateStarter { id, input } => {
            fresh(project, id)?;
            let record = starter(project, id, &input, actor, revision)?;
            record_identity(project, id, actor, revision, false)?;
            let mut state = state(project)?;
            state.starters.push(record);
            return store(project, &state);
        }
    };
    let (group_id, instance_id, name, object_ids, placement, linked, stack) = copy_args;
    validate_name(&name)?;
    fresh(project, instance_id)?;
    let mut state = state(project)?;
    let base = match state.groups.iter().find(|g| g.id == group_id) {
        Some(group) => {
            if !object_ids.is_empty() && object_ids != group.base_object_ids {
                return Err(invalid(
                    "O conjunto já existe com outra base; use as mesmas peças ou outro conjunto.",
                ));
            }
            group.base_object_ids.clone()
        }
        None => {
            fresh(project, group_id)?;
            object_ids.clone()
        }
    };
    let instance = copy_set(
        project,
        group_id,
        instance_id,
        &name,
        &base,
        placement,
        linked,
        stack,
        actor,
        revision,
    )?;
    record_identity(project, instance_id, actor, revision, false)?;
    match state.groups.iter_mut().find(|g| g.id == group_id) {
        Some(group) => group.instances.push(instance),
        None => {
            record_identity(project, group_id, actor, revision, false)?;
            state.groups.push(PatternGroup {
                id: group_id,
                name: group_name.unwrap_or_else(|| format!("Conjunto {name}")),
                base_object_ids: base,
                instances: vec![instance],
            });
        }
    }
    store(project, &state)
}
