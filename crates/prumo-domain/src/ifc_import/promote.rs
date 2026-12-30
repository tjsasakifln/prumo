//! Controlled promotion of IFC reference elements to editable Prumo objects.
//!
//! Every promotion names the material and section explicitly and records its
//! hypotheses. Coincidence never connects members: shared nodes require an
//! explicit connection rule with tolerance and justification.
use super::*;
use crate::catalogue::{CatalogEntry, CatalogPayload, CatalogSource, SectionShape};
use crate::framing::{
    FramingEdit, FramingInput, MemberKind, MemberPath, SectionAlignment, SectionStation,
    SectionVariation,
};
use crate::layout::{LayoutEdit, LayoutPoint};
use crate::model::PhysicalRole;
use crate::surfaces::{LocalPoint, SurfaceFrame, SurfaceKind, SurfaceSpec};
use crate::units::PointInput;
use nalgebra::Vector3;
use sha2::{Digest, Sha256};

/// An IFC end displaced more than this between two revisions has moved.
const MOVED_END_TOLERANCE_M: f64 = 1e-6;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SectionChoice {
    /// A section already in the project catalogue.
    Existing { entry_id: Uuid },
    /// Authorizes creating a catalogue section from the IFC profile, with
    /// the IFC file recorded as its origin.
    FromProfile { entry_id: Uuid, name: String },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PromotionTarget {
    /// Column, beam or bar with analytical line.
    Member {
        member_kind: Option<MemberKind>,
        material_id: Uuid,
        section: SectionChoice,
    },
    /// Slab, plate or wall as a parametric surface (mid-surface).
    Surface {
        material_id: Uuid,
        role: PhysicalRole,
    },
    /// Building storey as a layout level.
    Level {},
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PromotionItem {
    pub guid: IfcGuid,
    pub target: PromotionTarget,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PromotionRecord {
    pub guid: IfcGuid,
    pub ifc_type: String,
    pub object_id: Uuid,
    pub target: PromotionTarget,
    pub promoted_revision: u64,
    /// Reference element digest the object was built from.
    pub source_element_sha256: String,
    /// Object digest right after promotion; a difference means local edit.
    pub object_sha256: String,
    pub hypotheses: Vec<String>,
    /// Set when a reimport kept the local object although the source changed.
    pub diverged_since_revision: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PromotionPreview {
    pub records: Vec<PromotionRecord>,
    pub created_objects: Vec<Uuid>,
    pub created_nodes: usize,
    pub created_members: usize,
    pub created_catalogue_entries: Vec<Uuid>,
    pub created_levels: Vec<Uuid>,
}

fn derived_id(source: Uuid, guid: &IfcGuid, role: &str) -> Uuid {
    let mut hash = Sha256::new();
    hash.update(b"prumo.ifc.promotion.v1");
    hash.update(source.as_bytes());
    hash.update(guid.as_str().as_bytes());
    hash.update(role.as_bytes());
    let bytes: [u8; 16] = hash.finalize()[..16].try_into().expect("16 bytes");
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

fn describe(element: &ReferenceElement) -> String {
    format!(
        "Elemento IFC {} ({}{})",
        element.guid.as_str(),
        element.ifc_type,
        element
            .name
            .as_ref()
            .map(|n| format!(", '{n}'"))
            .unwrap_or_default()
    )
}

/// Corners closer than this, or off square by less than this, count as exact:
/// far below any construction tolerance and above export rounding.
const RECTANGLE_TOLERANCE_M: f64 = 1e-6;

/// Rectangle in profile axes: its two unit side directions and lengths, centred
/// at the profile origin. Exporters write the same wall either as a rectangle
/// profile or as a closed polyline, possibly turned in the profile plane and
/// with extra points along a side. Anything else returns `None`.
fn plan_rectangle(profile: &IfcProfile) -> Option<([f64; 2], [f64; 2], f64, f64)> {
    let points = match profile {
        IfcProfile::Rectangle { x_dim_m, y_dim_m } => {
            return Some(([1.0, 0.0], [0.0, 1.0], *x_dim_m, *y_dim_m));
        }
        IfcProfile::Polygon { points_m } => points_m,
        _ => return None,
    };
    let side = |a: [f64; 2], b: [f64; 2]| {
        let d = [b[0] - a[0], b[1] - a[1]];
        let length = d[0].hypot(d[1]);
        (length > RECTANGLE_TOLERANCE_M).then(|| ([d[0] / length, d[1] / length], length))
    };
    // Keep the corners: points whose offset from the neighbours' line matters.
    let n = points.len();
    let mut corners = Vec::new();
    for i in 0..n {
        let (before, here, after) = (points[(i + n - 1) % n], points[i], points[(i + 1) % n]);
        let (u, _) = side(before, after)?;
        let offset = (here[0] - before[0]) * u[1] - (here[1] - before[1]) * u[0];
        if offset.abs() > RECTANGLE_TOLERANCE_M {
            corners.push(here);
        }
    }
    let [a, b, c, d] = corners.as_slice() else {
        return None;
    };
    let ((u, length), (v, width)) = (side(*a, *b)?, side(*b, *c)?);
    // A right angle at b plus d = a + c − b fixes the rectangle.
    let skew = (u[0] * v[0] + u[1] * v[1]).abs() * length.max(width);
    let gap = (a[0] + c[0] - b[0] - d[0]).hypot(a[1] + c[1] - b[1] - d[1]);
    (skew <= RECTANGLE_TOLERANCE_M && gap <= RECTANGLE_TOLERANCE_M).then_some((u, v, length, width))
}

pub(super) fn object_digest(
    project: &Project,
    record: &PromotionRecord,
) -> Result<Option<String>, DomainError> {
    if matches!(record.target, PromotionTarget::Level {}) {
        return crate::layout::state(project)?
            .levels
            .iter()
            .find(|l| l.id == record.object_id)
            .map(crate::canonical::digest)
            .transpose();
    }
    project
        .objects
        .iter()
        .find(|o| o.id == record.object_id)
        .map(crate::canonical::digest)
        .transpose()
}

fn extrusion(element: &ReferenceElement) -> Result<&ExtrusionGeometry, DomainError> {
    match &element.geometry {
        Some(IfcGeometry::Extrusion(g)) if g.normal_extrusion => Ok(g),
        Some(IfcGeometry::Extrusion(_)) => Err(invalid(format!(
            "{}: extrusão oblíqua ao perfil; promova com outra modelagem.",
            describe(element)
        ))),
        _ => Err(invalid(format!(
            "{}: sem extrusão interpretada ({}).",
            describe(element),
            if element.missing.is_empty() {
                "geometria de outro tipo".into()
            } else {
                element.missing.join("; ")
            }
        ))),
    }
}

fn section_shape(
    element: &ReferenceElement,
    profile: &IfcProfile,
) -> Result<SectionShape, DomainError> {
    Ok(match profile {
        IfcProfile::Rectangle { x_dim_m, y_dim_m } => SectionShape::Rectangle {
            width_m: *x_dim_m,
            height_m: *y_dim_m,
        },
        IfcProfile::Circle { radius_m } => SectionShape::Circle {
            diameter_m: 2.0 * radius_m,
        },
        IfcProfile::IShape {
            overall_width_m,
            overall_depth_m,
            web_thickness_m,
            flange_thickness_m,
            ..
        } => SectionShape::ISection {
            width_m: *overall_width_m,
            height_m: *overall_depth_m,
            flange_m: *flange_thickness_m,
            web_m: *web_thickness_m,
        },
        IfcProfile::Polygon { points_m } => {
            let value = serde_json::json!({"exterior_m": points_m, "holes_m": []});
            SectionShape::Polygon {
                section: serde_json::from_value(value).map_err(|e| {
                    invalid(format!(
                        "{}: contorno de seção inválido: {e}",
                        describe(element)
                    ))
                })?,
            }
        }
    })
}

fn default_axes(x: Vector3<f64>) -> (Vector3<f64>, Vector3<f64>) {
    // Same reference as the framing module for roll = 0.
    let helper = if x.z.abs() < 0.9 {
        Vector3::z()
    } else {
        Vector3::y()
    };
    let y = helper.cross(&x).normalize();
    (y, x.cross(&y))
}

fn material_name(project: &Project, id: Uuid) -> Result<String, DomainError> {
    project
        .model
        .materials
        .iter()
        .find(|m| m.id == id)
        .map(|m| m.name.clone())
        .ok_or_else(|| {
            invalid(format!(
                "Material {id} não existe no projeto. Cadastre o material estrutural antes de promover; o nome do material IFC não define propriedades mecânicas."
            ))
        })
}

fn coordinates(point: Point3) -> LayoutPoint {
    LayoutPoint::Coordinates {
        position: PointInput {
            values: point.as_array(),
            unit: crate::LengthUnit::Metre,
        },
    }
}

struct Built {
    object_id: Uuid,
    hypotheses: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
fn build_member(
    project: &mut Project,
    source: &IfcSource,
    element: &ReferenceElement,
    target: &PromotionTarget,
    connection: Option<&ConnectionRule>,
    existing: Option<Uuid>,
    actor: &str,
    revision: u64,
    created_entries: &mut Vec<Uuid>,
) -> Result<Built, DomainError> {
    let PromotionTarget::Member {
        member_kind,
        material_id,
        section,
    } = target
    else {
        unreachable!("member target");
    };
    let default_kind = match element.category {
        ElementCategory::Column => MemberKind::Column,
        ElementCategory::Beam => MemberKind::Beam,
        ElementCategory::Member | ElementCategory::StructuralCurveMember => MemberKind::Bar,
        other => {
            return Err(invalid(format!(
                "{}: categoria '{}' não é promovida a barra.",
                describe(element),
                other.label()
            )));
        }
    };
    let kind = member_kind.unwrap_or(default_kind);
    let material = material_name(project, *material_id)?;
    let mut hypotheses = vec![format!(
        "Material estrutural escolhido pelo usuário: '{material}'.{}",
        element
            .material
            .as_ref()
            .map(|m| format!(
                " Material IFC '{}' mantido só como referência.",
                material_label(m)
            ))
            .unwrap_or_default()
    )];
    let (start, end, profile, profile_x, notes) = match &element.geometry {
        Some(IfcGeometry::Edge { start_m, end_m }) => {
            hypotheses
                .push("Eixo analítico da aresta topológica de IfcStructuralCurveMember.".into());
            (*start_m, *end_m, None, None, vec![])
        }
        _ => {
            let g = extrusion(element)?;
            hypotheses.push(
                "Eixo analítico pelo centro do perfil IFC (centroide para contorno poligonal), sem excentricidade."
                    .into(),
            );
            (
                g.axis_start_m,
                g.axis_end_m,
                Some(g),
                Some(Vector3::from(g.profile_x)),
                g.ignored_operations.clone(),
            )
        }
    };
    hypotheses.extend(notes.into_iter().map(|n| format!("Perda declarada: {n}.")));
    let section_id = match section {
        SectionChoice::Existing { entry_id } => {
            let entry = crate::catalogue::project_catalogue(project)?
                .latest(*entry_id)
                .cloned()
                .map_err(|_| {
                    invalid(format!(
                        "Seção {entry_id} não existe no catálogo do projeto."
                    ))
                })?;
            if !matches!(entry.payload, CatalogPayload::Section { .. }) {
                return Err(invalid(format!("Entrada {entry_id} não é uma seção.")));
            }
            hypotheses.push(format!(
                "Seção do catálogo escolhida pelo usuário: '{}' (revisão {}).",
                entry.name, entry.revision
            ));
            *entry_id
        }
        SectionChoice::FromProfile { entry_id, name } => {
            let Some(g) = profile else {
                return Err(invalid(format!(
                    "{}: sem perfil IFC; escolha uma seção existente do catálogo.",
                    describe(element)
                )));
            };
            let shape = section_shape(element, &g.profile)?;
            let catalogue = crate::catalogue::project_catalogue(project)?;
            let versions = catalogue.entries.get(entry_id).map_or(0, Vec::len) as u64;
            let unchanged = versions > 0
                && matches!(&catalogue.latest(*entry_id)?.payload, CatalogPayload::Section { shape: s } if *s == shape);
            if versions > 0 && existing.is_none() {
                return Err(invalid(format!(
                    "Entrada de catálogo {entry_id} já existe; escolha-a como seção existente."
                )));
            }
            if !unchanged {
                let entry = CatalogEntry {
                    id: *entry_id,
                    revision: versions + 1,
                    name: name.clone(),
                    source: CatalogSource {
                        publisher: "Arquivo IFC importado pelo usuário".into(),
                        reference: format!(
                            "{} / {} / {}",
                            source.name,
                            element.guid.as_str(),
                            g.profile_entity
                        ),
                        edition: source.file.header.declared_schema.clone(),
                        revision: source.file.content_sha256[..16].to_owned(),
                        data_license:
                            "Dimensões do arquivo do usuário; sem licença de catálogo publicada"
                                .into(),
                        original_record: Some(
                            serde_json::to_string(&g.profile)
                                .map_err(|e| invalid(e.to_string()))?,
                        ),
                    },
                    applicability: vec![],
                    customization: None,
                    payload: CatalogPayload::Section { shape },
                };
                crate::catalogue::put_entry(project, entry, actor, revision)?;
                created_entries.push(*entry_id);
            }
            hypotheses.push(format!(
                "Seção criada do perfil IFC {} com autorização do usuário: '{name}'.{}",
                g.profile_entity,
                if matches!(g.profile, IfcProfile::IShape { fillet_radius_m: Some(r), .. } if r > 0.0) {
                    " Raio de concordância omitido."
                } else {
                    ""
                }
            ));
            *entry_id
        }
    };
    let axis = Vector3::from(end.as_array()) - Vector3::from(start.as_array());
    if axis.norm() <= crate::MIN_MEMBER_LENGTH_M {
        return Err(invalid(format!(
            "{}: eixo de comprimento nulo.",
            describe(element)
        )));
    }
    let x = axis.normalize();
    let roll = if let Some(px) = profile_x {
        let (y0, z0) = default_axes(x);
        let roll = px.dot(&z0).atan2(px.dot(&y0)).to_degrees();
        hypotheses.push(format!(
            "Eixo local y da peça alinhado ao eixo x do perfil IFC (rotação {roll:.3}°); a largura da seção segue o eixo y local."
        ));
        if roll.abs() < 1e-9 { 0.0 } else { roll }
    } else {
        hypotheses
            .push("Rotação da seção 0°: IfcStructuralCurveMember sem perfil associado.".into());
        0.0
    };
    // Explicit connections: kept from the existing object, or by the rule.
    let old_connections = match existing {
        Some(id) => project
            .objects
            .iter()
            .find(|o| o.id == id)
            .map(crate::framing::metadata)
            .transpose()?
            .flatten()
            .map(|r| r.input.connections),
        None => None,
    };
    let mut path_points = [coordinates(start), coordinates(end)];
    let mut connections = [None, None];
    if let Some(old) = old_connections {
        connections = old;
        for (index, node) in old.iter().enumerate() {
            if let Some(node_id) = node {
                path_points[index] = LayoutPoint::Node { node_id: *node_id };
                hypotheses.push(format!(
                    "Extremidade {} mantida no nó compartilhado existente.",
                    index + 1
                ));
            }
        }
    } else if let Some(rule) = connection {
        for (index, point) in [start, end].into_iter().enumerate() {
            let nearest = project
                .model
                .analytical_nodes
                .iter()
                .map(|n| (n.position_m.distance(point), n))
                .filter(|(d, _)| *d <= rule.tolerance_m)
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((distance, node)) = nearest {
                connections[index] = Some(node.id);
                path_points[index] = LayoutPoint::Node { node_id: node.id };
                hypotheses.push(format!(
                    "Extremidade {} ligada ao nó '{}' por regra explícita (tolerância {} m, deslocamento {distance:.6} m): {}",
                    index + 1,
                    node.name,
                    rule.tolerance_m,
                    rule.justification
                ));
            }
        }
    }
    let id = existing.unwrap_or_else(|| derived_id(source.id, &element.guid, "member"));
    let name = element
        .name
        .clone()
        .unwrap_or_else(|| format!("{} {}", element.ifc_type, element.guid.as_str()));
    let [path_start, path_end] = path_points;
    let input = FramingInput {
        name: name.chars().take(crate::MAX_NAME_CHARACTERS).collect(),
        kind,
        path: MemberPath::Straight {
            start: path_start,
            end: path_end,
        },
        material_id: *material_id,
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
        roll_degrees: roll,
        connections,
    };
    crate::framing::apply(
        project,
        FramingEdit::PutMember {
            id,
            input: Box::new(input),
        },
        actor,
        revision,
    )
    .map_err(|e| invalid(format!("{}: {e}", describe(element))))?;
    Ok(Built {
        object_id: id,
        hypotheses,
    })
}

fn ccw(mut points: Vec<LocalPoint>) -> Vec<LocalPoint> {
    let area: f64 = (0..points.len())
        .map(|i| {
            let a = points[i];
            let b = points[(i + 1) % points.len()];
            a.x_m * b.y_m - b.x_m * a.y_m
        })
        .sum();
    if area < 0.0 {
        points.reverse();
    }
    points
}

fn build_surface(
    project: &mut Project,
    element: &ReferenceElement,
    target: &PromotionTarget,
    existing: Option<Uuid>,
    actor: &str,
    revision: u64,
) -> Result<Built, DomainError> {
    let PromotionTarget::Surface { material_id, role } = target else {
        unreachable!("surface target");
    };
    let material = material_name(project, *material_id)?;
    let g = extrusion(element)?;
    let mut hypotheses = vec![format!(
        "Material estrutural escolhido pelo usuário: '{material}'.{}",
        element
            .material
            .as_ref()
            .map(|m| format!(
                " Material IFC '{}' mantido só como referência.",
                material_label(m)
            ))
            .unwrap_or_default()
    )];
    let start = Vector3::from(g.axis_start_m.as_array());
    let direction = Vector3::from(g.direction);
    let px = Vector3::from(g.profile_x);
    let py = Vector3::from(g.profile_y);
    let (kind, frame, outline, thickness) = match element.category {
        ElementCategory::Slab | ElementCategory::Plate => {
            let outline = match &g.profile {
                IfcProfile::Rectangle { x_dim_m, y_dim_m } => {
                    let (a, b) = (x_dim_m / 2.0, y_dim_m / 2.0);
                    vec![
                        LocalPoint::new(-a, -b),
                        LocalPoint::new(a, -b),
                        LocalPoint::new(a, b),
                        LocalPoint::new(-a, b),
                    ]
                }
                IfcProfile::Polygon { points_m } => points_m
                    .iter()
                    .map(|p| LocalPoint::new(p[0], p[1]))
                    .collect(),
                _ => {
                    return Err(invalid(format!(
                        "{}: perfil {} não forma contorno de laje.",
                        describe(element),
                        g.profile_entity
                    )));
                }
            };
            hypotheses.push(
                "Superfície média da laje no meio da espessura extrudada; contorno do perfil IFC."
                    .into(),
            );
            let origin = start + direction * (g.depth_m / 2.0);
            (
                if element.category == ElementCategory::Slab {
                    SurfaceKind::SolidSlab {}
                } else {
                    SurfaceKind::Panel {}
                },
                (origin, px, py),
                ccw(outline),
                g.depth_m,
            )
        }
        ElementCategory::Wall => {
            let Some((along, across, a, b)) = plan_rectangle(&g.profile) else {
                return Err(invalid(format!(
                    "{}: parede promovida exige perfil retangular em planta.",
                    describe(element)
                )));
            };
            let (side, length, thickness) = if a >= b {
                (along, a, b)
            } else {
                (across, b, a)
            };
            let axis = px * side[0] + py * side[1];
            hypotheses.push(format!(
                "Superfície média da parede pelo centro do perfil; comprimento {length:.4} m, espessura {thickness:.4} m, altura {:.4} m.",
                g.depth_m
            ));
            let origin = start - axis * (length / 2.0);
            (
                SurfaceKind::Panel {},
                (origin, axis, direction),
                vec![
                    LocalPoint::new(0.0, 0.0),
                    LocalPoint::new(length, 0.0),
                    LocalPoint::new(length, g.depth_m),
                    LocalPoint::new(0.0, g.depth_m),
                ],
                thickness,
            )
        }
        other => {
            return Err(invalid(format!(
                "{}: categoria '{}' não é promovida a superfície.",
                describe(element),
                other.label()
            )));
        }
    };
    hypotheses.extend(
        g.ignored_operations
            .iter()
            .map(|n| format!("Perda declarada: {n}.")),
    );
    if element.missing.iter().any(|m| m.contains("abertura")) {
        hypotheses.push(
            "Aberturas IFC não transferidas; declare-as na superfície se necessárias.".into(),
        );
    }
    let (origin, u, v) = frame;
    let u = u.normalize();
    let v = (v - u * v.dot(&u)).normalize();
    let spec = SurfaceSpec {
        name: element
            .name
            .clone()
            .unwrap_or_else(|| format!("{} {}", element.ifc_type, element.guid.as_str()))
            .chars()
            .take(crate::MAX_NAME_CHARACTERS)
            .collect(),
        role: *role,
        material_id: Some(*material_id),
        environment_id: None,
        frame: SurfaceFrame {
            origin_m: Point3::try_from([origin.x, origin.y, origin.z])?,
            u: [u.x, u.y, u.z],
            v: [v.x, v.y, v.z],
        },
        kind,
        outline,
        openings: vec![],
        thickness_m: thickness,
        regions: vec![],
        supports: vec![],
        edge_conditions: vec![],
    };
    let id = crate::surfaces::put_surface(project, existing, spec, actor, revision)
        .map_err(|e| invalid(format!("{}: {e}", describe(element))))?;
    crate::surfaces::validate_project(project)
        .map_err(|e| invalid(format!("{}: {e}", describe(element))))?;
    Ok(Built {
        object_id: id,
        hypotheses,
    })
}

fn build_level(
    project: &mut Project,
    source: &IfcSource,
    element: &ReferenceElement,
    existing: Option<Uuid>,
    actor: &str,
    revision: u64,
) -> Result<Built, DomainError> {
    let storey = source
        .file
        .storeys
        .iter()
        .find(|s| s.guid == element.guid)
        .ok_or_else(|| {
            invalid(format!(
                "{}: não é pavimento (IfcBuildingStorey).",
                describe(element)
            ))
        })?;
    let (elevation, basis) = match (storey.elevation_m, storey.placement_z_m) {
        (Some(e), _) => (e, "atributo Elevation"),
        (None, Some(z)) => (z, "origem do posicionamento (Elevation ausente)"),
        (None, None) => {
            return Err(invalid(format!(
                "{}: pavimento sem elevação nem posicionamento.",
                describe(element)
            )));
        }
    };
    let id = existing.unwrap_or_else(|| derived_id(source.id, &element.guid, "level"));
    crate::layout::apply(
        project,
        LayoutEdit::PutLevel {
            id,
            name: storey
                .name
                .chars()
                .take(crate::MAX_NAME_CHARACTERS)
                .collect(),
            elevation: format!("{elevation} m"),
        },
        actor,
        revision,
    )?;
    Ok(Built {
        object_id: id,
        hypotheses: vec![format!("Nível pela elevação do pavimento IFC ({basis}).")],
    })
}

fn stamp_identity(
    project: &mut Project,
    source: &IfcSource,
    element: &ReferenceElement,
    object_id: Uuid,
) -> Result<(), DomainError> {
    if let Some((other, _)) = project.model.identities.iter().find(|(id, identity)| {
        **id != object_id && identity.ifc_guid.as_ref() == Some(&element.guid)
    }) {
        return Err(invalid(format!(
            "{}: o GUID já identifica outra entidade do projeto ({other}).",
            describe(element)
        )));
    }
    let origin = super::imported_origin(source, element.guid.as_str());
    let identity = project
        .model
        .identities
        .get_mut(&object_id)
        .ok_or(DomainError::UnknownReference(object_id))?;
    identity.ifc_guid = Some(element.guid.clone());
    identity.origin = origin;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build(
    project: &mut Project,
    source: &IfcSource,
    element: &ReferenceElement,
    target: &PromotionTarget,
    connection: Option<&ConnectionRule>,
    existing: Option<Uuid>,
    actor: &str,
    revision: u64,
    created_entries: &mut Vec<Uuid>,
) -> Result<Built, DomainError> {
    if element.category == ElementCategory::Installation {
        return Err(invalid(format!(
            "{}: elementos de instalações permanecem referência; não viram rede calculável por importação.",
            describe(element)
        )));
    }
    let built = match target {
        PromotionTarget::Member { .. } => build_member(
            project,
            source,
            element,
            target,
            connection,
            existing,
            actor,
            revision,
            created_entries,
        )?,
        PromotionTarget::Surface { .. } => {
            build_surface(project, element, target, existing, actor, revision)?
        }
        PromotionTarget::Level {} => {
            build_level(project, source, element, existing, actor, revision)?
        }
    };
    stamp_identity(project, source, element, built.object_id)?;
    Ok(built)
}

pub(super) fn promote(
    project: &mut Project,
    source: &IfcSource,
    state: &IfcState,
    items: Vec<PromotionItem>,
    connection: Option<ConnectionRule>,
    actor: &str,
    revision: u64,
) -> Result<Vec<PromotionRecord>, DomainError> {
    if items.is_empty() || items.len() > 2_000 {
        return Err(invalid("Selecione de 1 a 2000 elementos para promover."));
    }
    if let Some(rule) = &connection {
        if !(rule.tolerance_m > 0.0 && rule.tolerance_m <= MAX_CONNECTION_TOLERANCE_M) {
            return Err(invalid(format!(
                "Tolerância de ligação deve estar entre 0 e {MAX_CONNECTION_TOLERANCE_M} m."
            )));
        }
        if rule.justification.trim().is_empty() || rule.justification.chars().count() > 2_000 {
            return Err(invalid(
                "Justifique a regra de ligação de extremidades (até 2000 caracteres).",
            ));
        }
    }
    let mut seen = BTreeSet::new();
    let mut records = Vec::new();
    let mut created_entries = Vec::new();
    for item in items {
        if !seen.insert(item.guid.clone()) {
            return Err(invalid(format!(
                "GUID {} repetido na seleção.",
                item.guid.as_str()
            )));
        }
        let element = source
            .file
            .elements
            .iter()
            .find(|e| e.guid == item.guid)
            .ok_or_else(|| {
                invalid(format!(
                    "GUID {} não pertence à referência '{}'.",
                    item.guid.as_str(),
                    source.name
                ))
            })?;
        if let Some(previous) = state
            .sources
            .iter()
            .flat_map(|s| &s.promotions)
            .find(|p| p.guid == item.guid)
        {
            return Err(invalid(format!(
                "{} já foi promovido ({}). Use a reimportação para atualizá-lo.",
                describe(element),
                previous.object_id
            )));
        }
        let built = build(
            project,
            source,
            element,
            &item.target,
            connection.as_ref(),
            None,
            actor,
            revision,
            &mut created_entries,
        )?;
        records.push(PromotionRecord {
            guid: element.guid.clone(),
            ifc_type: element.ifc_type.clone(),
            object_id: built.object_id,
            target: item.target,
            promoted_revision: revision,
            source_element_sha256: element.content_sha256.clone(),
            object_sha256: String::new(),
            hypotheses: built.hypotheses,
            diverged_since_revision: None,
        });
    }
    for record in &mut records {
        record.object_sha256 = object_digest(project, record)?
            .ok_or(DomainError::UnknownReference(record.object_id))?;
    }
    Ok(records)
}

/// Analytical axis ends read from an element, when it has a linear geometry.
fn axis_ends(element: &ReferenceElement) -> Option<[Point3; 2]> {
    match &element.geometry {
        Some(IfcGeometry::Edge { start_m, end_m }) => Some([*start_m, *end_m]),
        Some(IfcGeometry::Extrusion(g)) => Some([g.axis_start_m, g.axis_end_m]),
        _ => None,
    }
}

pub(super) fn repromote(
    project: &mut Project,
    source: &IfcSource,
    previous: &ReferenceElement,
    element: &ReferenceElement,
    record: PromotionRecord,
    actor: &str,
    revision: u64,
) -> Result<PromotionRecord, DomainError> {
    // A member end kept on a shared node cannot follow a moved IFC end
    // silently: the old node would stay and the element would read as synced.
    let connections = project
        .objects
        .iter()
        .find(|o| o.id == record.object_id)
        .map(crate::framing::metadata)
        .transpose()?
        .flatten()
        .map(|r| r.input.connections);
    if let (Some(connections), Some(old), Some(new)) =
        (connections, axis_ends(previous), axis_ends(element))
    {
        for index in 0..2 {
            let moved = old[index].distance(new[index]);
            if connections[index].is_some() && moved > MOVED_END_TOLERANCE_M {
                return Err(invalid(format!(
                    "{}: a extremidade {} mudou {moved:.4} m no IFC, mas está ligada a um nó compartilhado. Escolha keep_local ou desfaça a ligação no Prumo antes de aplicar a versão recebida.",
                    describe(element),
                    index + 1
                )));
            }
        }
    }
    let mut created = Vec::new();
    let built = build(
        project,
        source,
        element,
        &record.target,
        None,
        Some(record.object_id),
        actor,
        revision,
        &mut created,
    )?;
    let mut updated = PromotionRecord {
        source_element_sha256: element.content_sha256.clone(),
        hypotheses: built.hypotheses,
        promoted_revision: revision,
        diverged_since_revision: None,
        ..record
    };
    updated.object_sha256 = object_digest(project, &updated)?
        .ok_or(DomainError::UnknownReference(updated.object_id))?;
    Ok(updated)
}

/// Runs the promotion on a copy and reports what would be created.
pub fn preview_promotion(
    project: &Project,
    source_id: Uuid,
    items: Vec<PromotionItem>,
    connection: Option<ConnectionRule>,
) -> Result<PromotionPreview, DomainError> {
    let mut copy = project.clone();
    let revision = project.revision.saturating_add(1);
    let before_objects: BTreeSet<_> = project.objects.iter().map(|o| o.id).collect();
    let before_levels: BTreeSet<_> = crate::layout::state(project)?
        .levels
        .iter()
        .map(|l| l.id)
        .collect();
    let before_entries: BTreeSet<_> = crate::catalogue::project_catalogue(project)?
        .entries
        .keys()
        .copied()
        .collect();
    apply(
        &mut copy,
        IfcEdit::Promote {
            source_id,
            items,
            connection,
        },
        "previa",
        revision,
    )?;
    copy.validate_model_contents(revision)?;
    let state = state(&copy)?;
    let records = state
        .sources
        .iter()
        .find(|s| s.id == source_id)
        .map(|s| {
            s.promotions
                .iter()
                .filter(|p| p.promoted_revision == revision)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    Ok(PromotionPreview {
        records,
        created_objects: copy
            .objects
            .iter()
            .map(|o| o.id)
            .filter(|id| !before_objects.contains(id))
            .collect(),
        created_nodes: copy.model.analytical_nodes.len() - project.model.analytical_nodes.len(),
        created_members: copy.model.analytical_members.len()
            - project.model.analytical_members.len(),
        created_catalogue_entries: crate::catalogue::project_catalogue(&copy)?
            .entries
            .keys()
            .copied()
            .filter(|id| !before_entries.contains(id))
            .collect(),
        created_levels: crate::layout::state(&copy)?
            .levels
            .iter()
            .map(|l| l.id)
            .filter(|id| !before_levels.contains(id))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn polygon(points: &[[f64; 2]]) -> IfcProfile {
        IfcProfile::Polygon {
            points_m: points.to_vec(),
        }
    }

    #[test]
    fn plan_rectangle_accepts_turned_outlines_and_refuses_other_shapes() {
        // 5 × 0.2 m turned by the 3-4-5 angle, with one extra point on a side.
        let at = |x: f64, y: f64| [0.8 * x - 0.6 * y, 0.6 * x + 0.8 * y];
        let turned = [
            at(-2.5, -0.1),
            at(1.0, -0.1),
            at(2.5, -0.1),
            at(2.5, 0.1),
            at(-2.5, 0.1),
        ];
        let (u, v, a, b) = plan_rectangle(&polygon(&turned)).unwrap();
        assert!((a - 5.0).abs() < 1e-12 && (b - 0.2).abs() < 1e-12);
        assert!((u[0] - 0.8).abs() < 1e-12 && (u[1] - 0.6).abs() < 1e-12);
        assert!((v[0] + 0.6).abs() < 1e-12 && (v[1] - 0.8).abs() < 1e-12);
        for refused in [
            // trapezoid, parallelogram, L shape, triangle
            &[[0.0, 0.0], [5.0, 0.0], [4.9, 0.2], [0.0, 0.2]][..],
            &[[0.0, 0.0], [5.0, 0.0], [5.1, 0.2], [0.1, 0.2]],
            &[
                [0.0, 0.0],
                [5.0, 0.0],
                [5.0, 0.2],
                [0.2, 0.2],
                [0.2, 3.0],
                [0.0, 3.0],
            ],
            &[[0.0, 0.0], [5.0, 0.0], [0.0, 0.2]],
        ] {
            assert!(plan_rectangle(&polygon(refused)).is_none(), "{refused:?}");
        }
        assert!(plan_rectangle(&IfcProfile::Circle { radius_m: 0.2 }).is_none());
    }
}
