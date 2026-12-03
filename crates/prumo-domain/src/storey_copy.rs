//! PRU-019: cópia explícita de pavimento.
//!
//! A cópia recria geradores paramétricos (pilares, vigas, barras, treliças,
//! superfícies e conjuntos) em outro nível e replica apoios, liberações,
//! ligações rígidas e ações nodais que pertencem integralmente à seleção.
//! Materiais, seções, eixos, sistemas locais e níveis são partilhados, nunca
//! duplicados. Uma referência a entidade fora da seleção é recusada com a
//! peça e a entidade envolvidas, em vez de ser religada ou descartada.
use crate::framing::{self, FramingEdit, FramingInput, MemberPath};
use crate::layout::{self, LayoutPoint, LevelBinding};
use crate::model::{ActionFrame, Point3, SourceOrigin};
use crate::precalculation::{Instance, MemberRelease, NodeSupport, PrecalculationState, RigidLink};
use crate::surfaces::{EdgeBehavior, SurfaceSpec};
use crate::{DomainError, Project, validate_name};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const MAX_STOREY_OBJECTS: usize = 500;
/// Tolerância para reconhecer o nível correspondente pela cota, em metros.
const LEVEL_MATCH_TOLERANCE_M: f64 = 1.0e-6;

fn invalid(message: impl Into<String>) -> DomainError {
    DomainError::InvalidModel(message.into())
}

/// Identidades criadas pela cópia, da origem para o novo objeto.
#[derive(Default)]
struct Maps {
    objects: BTreeMap<Uuid, Uuid>,
    nodes: BTreeMap<Uuid, Uuid>,
    members: BTreeMap<Uuid, Uuid>,
}

struct LevelMap {
    dz: f64,
    levels: BTreeMap<Uuid, Uuid>,
    all: Vec<layout::Level>,
    source_level_id: Uuid,
    target_level_id: Uuid,
}

impl LevelMap {
    fn new(project: &Project, source: Uuid, target: Uuid) -> Result<Self, DomainError> {
        if source == target {
            return Err(invalid(
                "O nível de destino deve ser diferente do nível de origem.",
            ));
        }
        let all = layout::state(project)?.levels;
        let elevation = |id: Uuid| {
            all.iter()
                .find(|l| l.id == id)
                .map(|l| l.elevation_m)
                .ok_or(DomainError::UnknownReference(id))
        };
        let dz = elevation(target)? - elevation(source)?;
        if dz.abs() <= LEVEL_MATCH_TOLERANCE_M {
            return Err(invalid(
                "Os níveis de origem e destino têm a mesma cota; a cópia sobreporia as peças.",
            ));
        }
        Ok(Self {
            dz,
            levels: BTreeMap::from([(source, target)]),
            all,
            source_level_id: source,
            target_level_id: target,
        })
    }

    /// Um nível diferente da origem é levado ao nível de cota deslocada por dz.
    /// A ausência ou ambiguidade dessa cota é erro, nunca uma cota inventada.
    fn map(&mut self, level_id: Uuid, owner: Uuid) -> Result<Uuid, DomainError> {
        if let Some(found) = self.levels.get(&level_id) {
            return Ok(*found);
        }
        let level = self
            .all
            .iter()
            .find(|l| l.id == level_id)
            .ok_or(DomainError::UnknownReference(level_id))?;
        let wanted = level.elevation_m + self.dz;
        let matches: Vec<_> = self
            .all
            .iter()
            .filter(|l| (l.elevation_m - wanted).abs() <= LEVEL_MATCH_TOLERANCE_M)
            .collect();
        match matches.as_slice() {
            [single] => {
                self.levels.insert(level_id, single.id);
                Ok(single.id)
            }
            [] => Err(invalid(format!(
                "Peça {owner}: o nível \"{}\" não tem correspondente na cota {wanted:.6} m. Crie esse nível antes de copiar o pavimento.",
                level.name
            ))),
            _ => Err(invalid(format!(
                "Peça {owner}: há mais de um nível na cota {wanted:.6} m correspondente a \"{}\".",
                level.name
            ))),
        }
    }

    fn target_name(&self) -> String {
        self.all
            .iter()
            .find(|l| l.id == self.target_level_id)
            .map(|l| l.name.clone())
            .unwrap_or_default()
    }
}

fn shifted(point: Point3, dz: f64) -> Result<Point3, DomainError> {
    let p = point.as_array();
    Point3::try_from([p[0], p[1], p[2] + dz])
}

fn remap_point(
    point: &LayoutPoint,
    owner: Uuid,
    levels: &mut LevelMap,
    maps: &Maps,
) -> Result<LayoutPoint, DomainError> {
    Ok(match point.clone() {
        LayoutPoint::Coordinates { mut position } => {
            position.values[2] += levels.dz / position.unit.metres_per_unit();
            LayoutPoint::Coordinates { position }
        }
        // Os sistemas locais do Prumo giram em planta; a cota local soma-se à da origem.
        LayoutPoint::Local {
            frame_id,
            mut position,
        } => {
            position.values[2] += levels.dz / position.unit.metres_per_unit();
            LayoutPoint::Local { frame_id, position }
        }
        LayoutPoint::AxisStation {
            axis_id,
            station,
            level_id,
            offset,
        } => LayoutPoint::AxisStation {
            axis_id,
            station,
            level_id: levels.map(level_id, owner)?,
            offset,
        },
        LayoutPoint::GridIntersection {
            first_axis_id,
            second_axis_id,
            level_id,
            offset,
        } => LayoutPoint::GridIntersection {
            first_axis_id,
            second_axis_id,
            level_id: levels.map(level_id, owner)?,
            offset,
        },
        LayoutPoint::Node { node_id } => LayoutPoint::Node {
            node_id: mapped_node(maps, node_id, owner)?,
        },
    })
}

fn mapped_node(maps: &Maps, node_id: Uuid, owner: Uuid) -> Result<Uuid, DomainError> {
    maps.nodes.get(&node_id).copied().ok_or_else(|| {
        invalid(format!(
            "Peça {owner}: o nó {node_id} pertence a uma peça fora da seleção. Inclua a peça proprietária ou desfaça a ligação antes de copiar o pavimento."
        ))
    })
}

fn mapped_object(maps: &Maps, object_id: Uuid, owner: Uuid) -> Result<Uuid, DomainError> {
    maps.objects.get(&object_id).copied().ok_or_else(|| {
        invalid(format!(
            "Peça {owner}: o apoio indicado na peça {object_id} está fora da seleção. Inclua a peça de apoio ou retire o apoio antes de copiar."
        ))
    })
}

fn copy_name(name: &str, levels: &LevelMap) -> Result<String, DomainError> {
    let name = format!("{name} ({})", levels.target_name());
    validate_name(&name)?;
    Ok(name)
}

fn object_by_id(project: &Project, id: Uuid) -> Result<&crate::PhysicalObject, DomainError> {
    project
        .objects
        .iter()
        .find(|o| o.id == id)
        .ok_or(DomainError::UnknownReference(id))
}

fn copy_assignments(project: &mut Project, from: Uuid, to: Uuid) -> Result<(), DomainError> {
    let value = object_by_id(project, from)?
        .extensions
        .get(crate::catalogue::ASSIGNMENTS_KEY)
        .cloned();
    if let Some(value) = value {
        project
            .objects
            .iter_mut()
            .find(|o| o.id == to)
            .ok_or(DomainError::UnknownReference(to))?
            .extensions
            .insert(crate::catalogue::ASSIGNMENTS_KEY.into(), value);
    }
    Ok(())
}

fn record_origin(project: &mut Project, id: Uuid, source_id: Uuid) -> Result<(), DomainError> {
    project
        .model
        .identities
        .get_mut(&id)
        .ok_or(DomainError::UnknownReference(id))?
        .origin = SourceOrigin::Derived {
        operation: format!("copy_storey_from:{source_id}"),
    };
    Ok(())
}

fn zip_ids(
    map: &mut BTreeMap<Uuid, Uuid>,
    from: &[Uuid],
    to: &[Uuid],
    owner: Uuid,
) -> Result<(), DomainError> {
    if from.len() != to.len() {
        return Err(invalid(format!(
            "Peça {owner}: a cópia gerou discretização analítica diferente da origem."
        )));
    }
    for (a, b) in from.iter().zip(to) {
        if let Some(existing) = map.insert(*a, *b)
            && existing != *b
        {
            return Err(invalid(format!(
                "Peça {owner}: o nó {a} recebeu duas cópias diferentes."
            )));
        }
    }
    Ok(())
}

fn copy_member(
    project: &mut Project,
    source_id: Uuid,
    record: &framing::FramingRecord,
    levels: &mut LevelMap,
    maps: &mut Maps,
    actor: &str,
    revision: u64,
) -> Result<Uuid, DomainError> {
    let mut input: FramingInput = record.input.clone();
    input.name = copy_name(&input.name, levels)?;
    input.path = match &input.path {
        MemberPath::Straight { start, end } => MemberPath::Straight {
            start: remap_point(start, source_id, levels, maps)?,
            end: remap_point(end, source_id, levels, maps)?,
        },
        MemberPath::CircularArc {
            start,
            through,
            end,
            segments,
        } => MemberPath::CircularArc {
            start: remap_point(start, source_id, levels, maps)?,
            through: remap_point(through, source_id, levels, maps)?,
            end: remap_point(end, source_id, levels, maps)?,
            segments: *segments,
        },
    };
    for connection in input.connections.iter_mut().flatten() {
        *connection = mapped_node(maps, *connection, source_id)?;
    }
    let id = Uuid::new_v4();
    framing::apply(
        project,
        FramingEdit::PutMember {
            id,
            input: Box::new(input),
        },
        actor,
        revision,
    )?;
    let copy = framing::metadata(object_by_id(project, id)?)?
        .ok_or_else(|| invalid("A cópia da peça paramétrica não foi registrada."))?;
    zip_ids(&mut maps.nodes, &record.node_ids, &copy.node_ids, source_id)?;
    zip_ids(
        &mut maps.members,
        &record.member_ids,
        &copy.member_ids,
        source_id,
    )?;
    Ok(id)
}

/// Recria a treliça inteira com nova identidade e os mesmos pontos de construção remapeados.
fn copy_truss(
    project: &mut Project,
    truss_id: Uuid,
    bars: &[(Uuid, framing::FramingRecord)],
    levels: &mut LevelMap,
    maps: &mut Maps,
    actor: &str,
    revision: u64,
) -> Result<Vec<(Uuid, Uuid)>, DomainError> {
    let first = &bars[0].1;
    let section_id = first.input.sections[0].section_id;
    let material_id = first.input.material_id;
    if bars.iter().any(|(_, r)| {
        r.input.material_id != material_id
            || r.input.sections.iter().any(|s| s.section_id != section_id)
    }) {
        return Err(invalid(format!(
            "Treliça {truss_id}: barras com material ou seção diferentes. Uniformize ou copie as barras individualmente."
        )));
    }
    let mut node_index: Vec<Uuid> = Vec::new();
    let mut points: Vec<LayoutPoint> = Vec::new();
    let mut edges = Vec::with_capacity(bars.len());
    for (bar_id, record) in bars {
        let MemberPath::Straight { start, end } = &record.input.path else {
            return Err(invalid(format!(
                "Barra {bar_id} de treliça sem trecho reto."
            )));
        };
        let ends = [
            record.node_ids[0],
            record.node_ids[record.node_ids.len() - 1],
        ];
        let mut edge = [0usize; 2];
        for (slot, (node, point)) in ends.iter().zip([start, end]).enumerate() {
            edge[slot] = match node_index.iter().position(|n| n == node) {
                Some(index) => index,
                None => {
                    node_index.push(*node);
                    points.push(remap_point(point, *bar_id, levels, maps)?);
                    node_index.len() - 1
                }
            };
        }
        edges.push(edge);
    }
    let name = first
        .input
        .name
        .rsplit_once(" / barra ")
        .map_or(first.input.name.as_str(), |(head, _)| head);
    let new_truss = Uuid::new_v4();
    framing::apply(
        project,
        FramingEdit::CreateTruss {
            id: new_truss,
            name: copy_name(name, levels)?,
            points,
            edges,
            material_id,
            section_id,
        },
        actor,
        revision,
    )?;
    let copies: Vec<_> = project
        .objects
        .iter()
        .filter_map(|o| {
            framing::metadata(o)
                .ok()
                .flatten()
                .filter(|r| r.truss_id == Some(new_truss))
                .map(|r| (o.id, r))
        })
        .collect();
    if copies.len() != bars.len() {
        return Err(invalid(format!(
            "Treliça {truss_id}: a cópia não reproduziu todas as barras."
        )));
    }
    let mut pairs = Vec::new();
    for ((source_id, source), (copy_id, copy)) in bars.iter().zip(&copies) {
        zip_ids(
            &mut maps.nodes,
            &source.node_ids,
            &copy.node_ids,
            *source_id,
        )?;
        zip_ids(
            &mut maps.members,
            &source.member_ids,
            &copy.member_ids,
            *source_id,
        )?;
        pairs.push((*source_id, *copy_id));
    }
    Ok(pairs)
}

fn surface_without_links(spec: &SurfaceSpec) -> SurfaceSpec {
    let mut spec = spec.clone();
    spec.supports.clear();
    spec.edge_conditions.clear();
    spec
}

fn remap_surface_links(
    spec: &SurfaceSpec,
    owner: Uuid,
    maps: &Maps,
) -> Result<SurfaceSpec, DomainError> {
    let mut spec = spec.clone();
    for support in &mut spec.supports {
        support.object_id = mapped_object(maps, support.object_id, owner)?;
    }
    for condition in &mut spec.edge_conditions {
        if let EdgeBehavior::CandidateSupport { object_id } = &mut condition.behavior {
            *object_id = mapped_object(maps, *object_id, owner)?;
        }
    }
    Ok(spec)
}

/// Copia o pavimento selecionado. Retorna os pares origem/cópia das peças de topo.
pub(crate) fn copy_storey(
    project: &mut Project,
    state: &mut PrecalculationState,
    source_level_id: Uuid,
    target_level_id: Uuid,
    object_ids: &[Uuid],
    actor: &str,
    revision: u64,
) -> Result<Vec<(Uuid, Uuid)>, DomainError> {
    let selected: BTreeSet<_> = object_ids.iter().copied().collect();
    if selected.is_empty()
        || selected.len() != object_ids.len()
        || selected.len() > MAX_STOREY_OBJECTS
    {
        return Err(invalid(
            "Selecione de 1 a 500 peças distintas do pavimento a copiar.",
        ));
    }
    let mut levels = LevelMap::new(project, source_level_id, target_level_id)?;
    for id in &selected {
        object_by_id(project, *id)?;
        if crate::assemblies::is_child(project, *id)? {
            return Err(invalid(format!(
                "Peça {id} pertence a um conjunto. Selecione o conjunto completo."
            )));
        }
    }
    let bindings = layout::state(project)?.bindings;
    let mut maps = Maps::default();
    let mut pairs = Vec::new();
    let mut deferred_surfaces = Vec::new();
    let mut deferred_assemblies = Vec::new();
    let mut done_trusses = BTreeSet::new();
    // A ordem de criação garante que o proprietário de um nó partilhado venha antes.
    let ordered: Vec<_> = project
        .objects
        .iter()
        .filter(|o| selected.contains(&o.id))
        .cloned()
        .collect();
    for object in &ordered {
        if let Some(record) = framing::metadata(object)? {
            if let Some(truss_id) = record.truss_id {
                if !done_trusses.insert(truss_id) {
                    continue;
                }
                let bars: Vec<_> = project
                    .objects
                    .iter()
                    .filter_map(|o| {
                        framing::metadata(o)
                            .ok()
                            .flatten()
                            .filter(|r| r.truss_id == Some(truss_id))
                            .map(|r| (o.id, r))
                    })
                    .collect();
                if let Some((missing, _)) = bars.iter().find(|(id, _)| !selected.contains(id)) {
                    return Err(invalid(format!(
                        "Treliça {truss_id}: a barra {missing} não foi selecionada. Copie a treliça completa."
                    )));
                }
                for (source, copy) in copy_truss(
                    project,
                    truss_id,
                    &bars,
                    &mut levels,
                    &mut maps,
                    actor,
                    revision,
                )? {
                    record_origin(project, copy, source)?;
                    copy_assignments(project, source, copy)?;
                    maps.objects.insert(source, copy);
                    pairs.push((source, copy));
                }
            } else {
                let copy = copy_member(
                    project,
                    object.id,
                    &record,
                    &mut levels,
                    &mut maps,
                    actor,
                    revision,
                )?;
                record_origin(project, copy, object.id)?;
                copy_assignments(project, object.id, copy)?;
                maps.objects.insert(object.id, copy);
                pairs.push((object.id, copy));
            }
        } else if let Some(record) = crate::surfaces::metadata(object)? {
            let mut spec = surface_without_links(&record.surface);
            spec.name = copy_name(&spec.name, &levels)?;
            let copy = crate::surfaces::put_surface(project, None, spec, actor, revision)?;
            crate::surfaces::translate_object(project, copy, [0.0, 0.0, levels.dz])?;
            record_origin(project, copy, object.id)?;
            copy_assignments(project, object.id, copy)?;
            maps.objects.insert(object.id, copy);
            pairs.push((object.id, copy));
            deferred_surfaces.push((object.id, copy, record.surface));
        } else if let Some(record) = crate::assemblies::metadata(object)? {
            let mut spec = record.assembly.clone();
            spec.name = copy_name(&spec.name, &levels)?;
            spec.supports.clear();
            let copy =
                crate::assemblies::put_assembly(project, None, spec, None, None, actor, revision)?;
            crate::assemblies::translate_object(project, copy, [0.0, 0.0, levels.dz])?;
            record_origin(project, copy, object.id)?;
            copy_assignments(project, object.id, copy)?;
            let copied = crate::assemblies::metadata(object_by_id(project, copy)?)?
                .ok_or_else(|| invalid("A cópia do conjunto não foi registrada."))?;
            for (a, b) in record.parts.iter().zip(&copied.parts) {
                maps.objects.insert(a.object_id, b.object_id);
            }
            maps.objects.insert(object.id, copy);
            pairs.push((object.id, copy));
            deferred_assemblies.push((object.id, copy, record.assembly));
        } else {
            if project
                .model
                .links
                .iter()
                .any(|l| l.physical_id == object.id)
                || project.ports.iter().any(|p| p.object_id == object.id)
            {
                return Err(invalid(format!(
                    "Peça {}: peça genérica com vínculos analíticos ou portas. Use uma peça paramétrica para copiar o pavimento.",
                    object.id
                )));
            }
            let mut copy = object.clone();
            copy.id = Uuid::new_v4();
            copy.name = copy_name(&object.name, &levels)?;
            copy.start_m = shifted(object.start_m, levels.dz)?;
            copy.end_m = shifted(object.end_m, levels.dz)?;
            let id = copy.id;
            project.objects.push(copy);
            crate::model::record_identity(project, id, actor, revision, true)?;
            record_origin(project, id, object.id)?;
            maps.objects.insert(object.id, id);
            pairs.push((object.id, id));
        }
    }
    // Segunda passagem: apoios de superfícies e conjuntos podem citar qualquer peça copiada.
    for (source_id, copy, spec) in deferred_surfaces {
        if spec.supports.is_empty() && spec.edge_conditions.is_empty() {
            continue;
        }
        let current = crate::surfaces::metadata(object_by_id(project, copy)?)?
            .ok_or_else(|| invalid("Superfície copiada sem registro."))?
            .surface;
        let mut linked = remap_surface_links(&spec, source_id, &maps)?;
        linked.name = current.name;
        linked.frame = current.frame;
        crate::surfaces::put_surface(project, Some(copy), linked, actor, revision)?;
    }
    for (source_id, copy, spec) in deferred_assemblies {
        if spec.supports.is_empty() {
            continue;
        }
        let record = crate::assemblies::metadata(object_by_id(project, copy)?)?
            .ok_or_else(|| invalid("Conjunto copiado sem registro."))?;
        let mut current = record.assembly;
        current.supports = spec.supports.clone();
        for support in &mut current.supports {
            support.object_id = mapped_object(&maps, support.object_id, source_id)?;
        }
        let retained: Vec<_> = record.parts.iter().map(|p| Some(p.object_id)).collect();
        crate::assemblies::put_assembly(
            project,
            Some(copy),
            current,
            None,
            Some(&retained),
            actor,
            revision,
        )?;
    }
    // Vínculos de nível das peças não paramétricas acompanham o nível correspondente.
    let mut layout_state = layout::state(project)?;
    for binding in bindings.iter().filter(|b| selected.contains(&b.object_id)) {
        let level_id = levels.map(binding.level_id, binding.object_id)?;
        layout_state.bindings.push(LevelBinding {
            object_id: maps.objects[&binding.object_id],
            level_id,
            offset_m: binding.offset_m,
        });
    }
    layout::save(project, &layout_state)?;
    copy_mechanics(project, state, &maps, actor, revision)?;
    let translation = Point3::try_from([0.0, 0.0, levels.dz])?;
    for (source_id, object_id) in &pairs {
        state.instances.push(Instance {
            source_id: *source_id,
            object_id: *object_id,
            linked: false,
            overridden: false,
            translation_m: Some(translation),
        });
    }
    debug_assert_eq!(levels.source_level_id, source_level_id);
    Ok(pairs)
}

/// Apoios, liberações, ligações rígidas e ações seguem os nós e barras copiados.
/// Uma hipótese que liga a seleção a uma entidade externa é recusada.
fn copy_mechanics(
    project: &mut Project,
    state: &mut PrecalculationState,
    maps: &Maps,
    actor: &str,
    revision: u64,
) -> Result<(), DomainError> {
    let supports: Vec<NodeSupport> = state
        .supports
        .iter()
        .filter_map(|s| {
            maps.nodes.get(&s.node_id).map(|node| NodeSupport {
                id: Uuid::new_v4(),
                node_id: *node,
                ..s.clone()
            })
        })
        .collect();
    let releases: Vec<MemberRelease> = state
        .releases
        .iter()
        .filter_map(|r| {
            maps.members.get(&r.member_id).map(|member| MemberRelease {
                id: Uuid::new_v4(),
                member_id: *member,
                ..r.clone()
            })
        })
        .collect();
    let mut links: Vec<RigidLink> = Vec::new();
    for link in &state.rigid_links {
        match (
            maps.nodes.get(&link.independent_node_id),
            maps.nodes.get(&link.dependent_node_id),
        ) {
            (Some(a), Some(b)) => links.push(RigidLink {
                id: Uuid::new_v4(),
                independent_node_id: *a,
                dependent_node_id: *b,
                justification: link.justification.clone(),
            }),
            (None, None) => {}
            _ => {
                return Err(invalid(format!(
                    "Ligação rígida {} liga o pavimento selecionado a um nó externo. Inclua os dois nós ou remova a ligação antes de copiar.",
                    link.id
                )));
            }
        }
    }
    state.supports.extend(supports);
    state.releases.extend(releases);
    state.rigid_links.extend(links);
    let actions: Vec<_> = project
        .model
        .actions
        .iter()
        .filter(|a| maps.nodes.contains_key(&a.application_node_id))
        .cloned()
        .collect();
    for mut action in actions {
        let source_id = action.id;
        action.id = Uuid::new_v4();
        action.application_node_id = maps.nodes[&action.application_node_id];
        if let ActionFrame::MemberLocal { member_id } = &mut action.frame {
            *member_id = *maps.members.get(member_id).ok_or_else(|| {
                invalid(format!(
                    "Ação {source_id}: o referencial local pertence a barra fora da seleção."
                ))
            })?;
        }
        let id = action.id;
        project.model.actions.push(action);
        crate::model::record_identity(project, id, actor, revision, false)?;
        record_origin(project, id, source_id)?;
    }
    Ok(())
}
