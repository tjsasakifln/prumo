//! PRU-019: cópia explícita de pavimento.
//!
//! A cópia recria geradores paramétricos (pilares, vigas, barras, treliças,
//! superfícies e conjuntos) em outro nível e replica apoios, liberações,
//! ligações rígidas e ações nodais que pertencem integralmente à seleção.
//! Materiais, seções, eixos, sistemas locais e níveis são partilhados, nunca
//! duplicados. Uma referência a entidade fora da seleção é recusada com a
//! peça e a entidade envolvidas, em vez de ser religada ou descartada.
//!
//! Com vínculo paramétrico, cada cópia guarda os níveis e o lote de origem. A
//! atualização explícita recria o gerador da origem no nível de destino, nas
//! mesmas identidades da cópia, e preserva as cópias com exceção local.
//!
//! Apoios, liberações, ligações rígidas e ações da cópia vinculada guardam a
//! hipótese de origem. A mesma atualização explícita leva à cópia a hipótese
//! alterada, criada ou removida na origem. Uma hipótese editada ou removida
//! diretamente na cópia vira exceção local e não é sobrescrita.
use crate::framing::{self, FramingEdit, FramingInput, MemberPath};
use crate::layout::{self, LayoutPoint, LevelBinding};
use crate::model::{ActionFrame, NodalAction, Point3, SourceOrigin};
use crate::precalculation::{Instance, MemberRelease, NodeSupport, PrecalculationState, RigidLink};
use crate::surfaces::{EdgeBehavior, SurfaceSpec};
use crate::{DomainError, Project, validate_name};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const MAX_STOREY_OBJECTS: usize = 500;
/// Tolerância para reconhecer o nível correspondente pela cota, em metros.
const LEVEL_MATCH_TOLERANCE_M: f64 = 1.0e-6;

fn invalid(message: impl Into<String>) -> DomainError {
    DomainError::InvalidModel(message.into())
}

/// Origem de uma cópia de pavimento: lote e níveis usados na cópia.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StoreyLink {
    pub batch_id: Uuid,
    pub source_level_id: Uuid,
    pub target_level_id: Uuid,
}

/// Tipo de hipótese mecânica replicada pela cópia de pavimento.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HypothesisKind {
    Support,
    Release,
    RigidLink,
    Action,
}

impl HypothesisKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Support => "apoio",
            Self::Release => "liberação",
            Self::RigidLink => "ligação rígida",
            Self::Action => "ação",
        }
    }
}

/// Vínculo entre uma hipótese da origem e a sua cópia em um pavimento vinculado.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StoreyHypothesisLink {
    pub batch_id: Uuid,
    pub kind: HypothesisKind,
    pub source_id: Uuid,
    pub copy_id: Uuid,
    /// Exceção local: a hipótese da cópia foi editada ou removida diretamente.
    pub overridden: bool,
}

/// Diferença que a atualização explícita aplica a uma hipótese da cópia.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HypothesisChange {
    pub kind: HypothesisKind,
    /// Hipótese da origem; ausente quando ela foi removida.
    pub source_id: Option<Uuid>,
    /// Hipótese existente na cópia; ausente quando será criada.
    pub copy_id: Option<Uuid>,
    /// Nó ou barra da cópia que recebe a hipótese.
    pub anchor_id: Uuid,
}

pub(crate) struct StoreyCopyInput<'a> {
    pub source_level_id: Uuid,
    pub target_level_id: Uuid,
    pub object_ids: &'a [Uuid],
    pub linked: bool,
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
    input: StoreyCopyInput<'_>,
    actor: &str,
    revision: u64,
) -> Result<Vec<(Uuid, Uuid)>, DomainError> {
    let StoreyCopyInput {
        source_level_id,
        target_level_id,
        object_ids,
        linked,
    } = input;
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
    let link = StoreyLink {
        batch_id: Uuid::new_v4(),
        source_level_id,
        target_level_id,
    };
    copy_mechanics(
        project,
        state,
        &maps,
        linked.then_some(link.batch_id),
        actor,
        revision,
    )?;
    let translation = Point3::try_from([0.0, 0.0, levels.dz])?;
    for (source_id, object_id) in &pairs {
        state.instances.push(Instance {
            source_id: *source_id,
            object_id: *object_id,
            linked,
            overridden: false,
            translation_m: Some(translation),
            storey: Some(link),
        });
    }
    debug_assert_eq!(levels.source_level_id, source_level_id);
    Ok(pairs)
}

/// Apoios, liberações, ligações rígidas e ações seguem os nós e barras copiados.
/// Uma hipótese que liga a seleção a uma entidade externa é recusada. Com
/// vínculo paramétrico, cada cópia guarda a hipótese de origem.
fn copy_mechanics(
    project: &mut Project,
    state: &mut PrecalculationState,
    maps: &Maps,
    linked_batch: Option<Uuid>,
    actor: &str,
    revision: u64,
) -> Result<(), DomainError> {
    let mut tracked: Vec<(HypothesisKind, Uuid, Uuid)> = Vec::new();
    let supports: Vec<NodeSupport> = state
        .supports
        .iter()
        .filter_map(|s| {
            maps.nodes
                .get(&s.node_id)
                .map(|node| NodeSupport {
                    id: Uuid::new_v4(),
                    node_id: *node,
                    ..s.clone()
                })
                .inspect(|copy| tracked.push((HypothesisKind::Support, s.id, copy.id)))
        })
        .collect();
    let releases: Vec<MemberRelease> = state
        .releases
        .iter()
        .filter_map(|r| {
            maps.members
                .get(&r.member_id)
                .map(|member| MemberRelease {
                    id: Uuid::new_v4(),
                    member_id: *member,
                    ..r.clone()
                })
                .inspect(|copy| tracked.push((HypothesisKind::Release, r.id, copy.id)))
        })
        .collect();
    let mut links: Vec<RigidLink> = Vec::new();
    for link in &state.rigid_links {
        match (
            maps.nodes.get(&link.independent_node_id),
            maps.nodes.get(&link.dependent_node_id),
        ) {
            (Some(a), Some(b)) => {
                let id = Uuid::new_v4();
                tracked.push((HypothesisKind::RigidLink, link.id, id));
                links.push(RigidLink {
                    id,
                    independent_node_id: *a,
                    dependent_node_id: *b,
                    justification: link.justification.clone(),
                });
            }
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
    for source in actions {
        let action = source.remapped(maps, Uuid::new_v4())?;
        tracked.push((HypothesisKind::Action, source.id, action.id));
        add_action_copy(project, action, source.id, actor, revision)?;
    }
    if let Some(batch_id) = linked_batch {
        state
            .storey_hypotheses
            .extend(
                tracked
                    .into_iter()
                    .map(|(kind, source_id, copy_id)| StoreyHypothesisLink {
                        batch_id,
                        kind,
                        source_id,
                        copy_id,
                        overridden: false,
                    }),
            );
    }
    Ok(())
}

fn add_action_copy(
    project: &mut Project,
    action: NodalAction,
    source_id: Uuid,
    actor: &str,
    revision: u64,
) -> Result<(), DomainError> {
    let id = action.id;
    project.model.actions.push(action);
    crate::model::record_identity(project, id, actor, revision, false)?;
    record_origin(project, id, source_id)
}

fn outside(kind: HypothesisKind, id: Uuid, what: &str, entity: Uuid) -> DomainError {
    invalid(format!(
        "Hipótese {id} ({}): {what} {entity} da origem não tem correspondente no pavimento copiado. Inclua a peça na cópia ou edite a hipótese da cópia para registrá-la como exceção.",
        kind.label()
    ))
}

/// Hipótese mecânica que acompanha nós e barras de um pavimento copiado.
trait Hypothesis: Clone + PartialEq {
    const KIND: HypothesisKind;
    fn id(&self) -> Uuid;
    /// Nós ou barras a que a hipótese se prende.
    fn anchors(&self) -> Vec<Uuid>;
    /// A mesma hipótese nas identidades da cópia.
    fn remapped(&self, maps: &Maps, id: Uuid) -> Result<Self, DomainError>;
    /// Uma hipótese existente já ocupa o lugar da que seria criada.
    fn occupies(&self, wanted: &Self) -> bool;
    fn scope(maps: &Maps) -> &BTreeMap<Uuid, Uuid>;
}

impl Hypothesis for NodeSupport {
    const KIND: HypothesisKind = HypothesisKind::Support;
    fn id(&self) -> Uuid {
        self.id
    }
    fn anchors(&self) -> Vec<Uuid> {
        vec![self.node_id]
    }
    fn remapped(&self, maps: &Maps, id: Uuid) -> Result<Self, DomainError> {
        let node_id = *maps
            .nodes
            .get(&self.node_id)
            .ok_or_else(|| outside(Self::KIND, self.id, "o nó", self.node_id))?;
        Ok(Self {
            id,
            node_id,
            ..self.clone()
        })
    }
    fn occupies(&self, wanted: &Self) -> bool {
        self.node_id == wanted.node_id
    }
    fn scope(maps: &Maps) -> &BTreeMap<Uuid, Uuid> {
        &maps.nodes
    }
}

impl Hypothesis for MemberRelease {
    const KIND: HypothesisKind = HypothesisKind::Release;
    fn id(&self) -> Uuid {
        self.id
    }
    fn anchors(&self) -> Vec<Uuid> {
        vec![self.member_id]
    }
    fn remapped(&self, maps: &Maps, id: Uuid) -> Result<Self, DomainError> {
        let member_id = *maps
            .members
            .get(&self.member_id)
            .ok_or_else(|| outside(Self::KIND, self.id, "a barra", self.member_id))?;
        Ok(Self {
            id,
            member_id,
            ..self.clone()
        })
    }
    fn occupies(&self, wanted: &Self) -> bool {
        self.member_id == wanted.member_id && self.end == wanted.end
    }
    fn scope(maps: &Maps) -> &BTreeMap<Uuid, Uuid> {
        &maps.members
    }
}

impl Hypothesis for RigidLink {
    const KIND: HypothesisKind = HypothesisKind::RigidLink;
    fn id(&self) -> Uuid {
        self.id
    }
    fn anchors(&self) -> Vec<Uuid> {
        vec![self.dependent_node_id, self.independent_node_id]
    }
    fn remapped(&self, maps: &Maps, id: Uuid) -> Result<Self, DomainError> {
        let node = |node_id: Uuid| {
            maps.nodes
                .get(&node_id)
                .copied()
                .ok_or_else(|| outside(Self::KIND, self.id, "o nó", node_id))
        };
        Ok(Self {
            id,
            independent_node_id: node(self.independent_node_id)?,
            dependent_node_id: node(self.dependent_node_id)?,
            justification: self.justification.clone(),
        })
    }
    fn occupies(&self, wanted: &Self) -> bool {
        let pair = |link: &Self| {
            let mut ends = [link.independent_node_id, link.dependent_node_id];
            ends.sort();
            ends
        };
        pair(self) == pair(wanted)
    }
    fn scope(maps: &Maps) -> &BTreeMap<Uuid, Uuid> {
        &maps.nodes
    }
}

impl Hypothesis for NodalAction {
    const KIND: HypothesisKind = HypothesisKind::Action;
    fn id(&self) -> Uuid {
        self.id
    }
    fn anchors(&self) -> Vec<Uuid> {
        vec![self.application_node_id]
    }
    fn remapped(&self, maps: &Maps, id: Uuid) -> Result<Self, DomainError> {
        let mut action = self.clone();
        action.id = id;
        action.application_node_id = *maps
            .nodes
            .get(&self.application_node_id)
            .ok_or_else(|| outside(Self::KIND, self.id, "o nó", self.application_node_id))?;
        if let ActionFrame::MemberLocal { member_id } = &mut action.frame {
            *member_id = *maps.members.get(member_id).ok_or_else(|| {
                invalid(format!(
                    "Ação {}: o referencial local pertence a barra fora da seleção.",
                    self.id
                ))
            })?;
        }
        Ok(action)
    }
    fn occupies(&self, wanted: &Self) -> bool {
        // Várias ações podem atuar no mesmo nó; só a ação idêntica ocupa o lugar.
        let mut same = self.clone();
        same.id = wanted.id;
        same == *wanted
    }
    fn scope(maps: &Maps) -> &BTreeMap<Uuid, Uuid> {
        &maps.nodes
    }
}

/// Leva às cópias vinculadas de um lote as hipóteses atuais da origem.
///
/// `maps` cobre o lote inteiro; `scope` só as peças atualizadas nesta chamada.
/// Retorna as hipóteses criadas, para registro de identidade pelo chamador.
fn sync_kind<T: Hypothesis>(
    items: &mut Vec<T>,
    links: &mut Vec<StoreyHypothesisLink>,
    batch_id: Uuid,
    maps: &Maps,
    scope: &Maps,
    removable: bool,
    changes: &mut Vec<HypothesisChange>,
) -> Result<Vec<(Uuid, Uuid)>, DomainError> {
    let scope_map = T::scope(scope);
    let scope_copies: BTreeSet<Uuid> = scope_map.values().copied().collect();
    let in_source = |item: &T| item.anchors().iter().any(|a| scope_map.contains_key(a));
    let in_copy = |item: &T| item.anchors().iter().any(|a| scope_copies.contains(a));
    let link_of = |links: &[StoreyHypothesisLink], source_id: Uuid| {
        links
            .iter()
            .find(|l| l.batch_id == batch_id && l.kind == T::KIND && l.source_id == source_id)
            .copied()
    };
    let mut created = Vec::new();
    for source in items.clone() {
        match link_of(links, source.id()) {
            Some(link) if link.overridden => {}
            Some(link) => {
                // A cópia ausente já foi registrada como exceção ao ser removida.
                let Some(position) = items.iter().position(|i| i.id() == link.copy_id) else {
                    continue;
                };
                if !in_source(&source) && !in_copy(&items[position]) {
                    continue;
                }
                let wanted = source.remapped(maps, link.copy_id)?;
                if items[position] != wanted {
                    changes.push(HypothesisChange {
                        kind: T::KIND,
                        source_id: Some(source.id()),
                        copy_id: Some(link.copy_id),
                        anchor_id: wanted.anchors()[0],
                    });
                    items[position] = wanted;
                }
            }
            None => {
                if !in_source(&source) {
                    continue;
                }
                let wanted = source.remapped(maps, Uuid::new_v4())?;
                // Hipótese posta diretamente na cópia prevalece como decisão local.
                if items.iter().any(|i| i.occupies(&wanted)) {
                    continue;
                }
                changes.push(HypothesisChange {
                    kind: T::KIND,
                    source_id: Some(source.id()),
                    copy_id: None,
                    anchor_id: wanted.anchors()[0],
                });
                links.push(StoreyHypothesisLink {
                    batch_id,
                    kind: T::KIND,
                    source_id: source.id(),
                    copy_id: wanted.id(),
                    overridden: false,
                });
                created.push((source.id(), wanted.id()));
                items.push(wanted);
            }
        }
    }
    if removable {
        let gone: Vec<StoreyHypothesisLink> = links
            .iter()
            .filter(|l| {
                l.batch_id == batch_id
                    && l.kind == T::KIND
                    && !l.overridden
                    && !items.iter().any(|i| i.id() == l.source_id)
            })
            .copied()
            .collect();
        for link in gone {
            let Some(position) = items.iter().position(|i| i.id() == link.copy_id) else {
                continue;
            };
            if !in_copy(&items[position]) {
                continue;
            }
            changes.push(HypothesisChange {
                kind: T::KIND,
                source_id: None,
                copy_id: Some(link.copy_id),
                anchor_id: items[position].anchors()[0],
            });
            items.remove(position);
            links.retain(|l| *l != link);
        }
    }
    Ok(created)
}

fn sync_hypotheses(
    project: &mut Project,
    state: &mut PrecalculationState,
    batch_id: Uuid,
    (maps, scope): (&Maps, &Maps),
    (actor, revision): (&str, u64),
    changes: &mut Vec<HypothesisChange>,
) -> Result<(), DomainError> {
    let links = &mut state.storey_hypotheses;
    sync_kind(
        &mut state.supports,
        links,
        batch_id,
        maps,
        scope,
        true,
        changes,
    )?;
    sync_kind(
        &mut state.releases,
        links,
        batch_id,
        maps,
        scope,
        true,
        changes,
    )?;
    sync_kind(
        &mut state.rigid_links,
        links,
        batch_id,
        maps,
        scope,
        true,
        changes,
    )?;
    // Não há comando que remova ação nodal; a identidade da cópia permanece.
    let created = sync_kind(
        &mut project.model.actions,
        links,
        batch_id,
        maps,
        scope,
        false,
        changes,
    )?;
    for (source_id, id) in created {
        crate::model::record_identity(project, id, actor, revision, false)?;
        record_origin(project, id, source_id)?;
    }
    Ok(())
}

/// Hipótese atual de uma cópia rastreada, para reconhecer edição local.
#[derive(PartialEq)]
enum HypothesisSnapshot {
    Support(NodeSupport),
    Release(MemberRelease),
    RigidLink(RigidLink),
    Action(NodalAction),
}

fn hypothesis_snapshot(
    project: &Project,
    state: &PrecalculationState,
    kind: HypothesisKind,
    id: Uuid,
) -> Option<HypothesisSnapshot> {
    match kind {
        HypothesisKind::Support => state
            .supports
            .iter()
            .find(|i| i.id == id)
            .cloned()
            .map(HypothesisSnapshot::Support),
        HypothesisKind::Release => state
            .releases
            .iter()
            .find(|i| i.id == id)
            .cloned()
            .map(HypothesisSnapshot::Release),
        HypothesisKind::RigidLink => state
            .rigid_links
            .iter()
            .find(|i| i.id == id)
            .cloned()
            .map(HypothesisSnapshot::RigidLink),
        HypothesisKind::Action => project
            .model
            .actions
            .iter()
            .find(|i| i.id == id)
            .cloned()
            .map(HypothesisSnapshot::Action),
    }
}

/// Marca como exceção local a hipótese de cópia vinculada editada ou removida
/// por um comando que não é a atualização explícita. Retorna se algo mudou.
pub(crate) fn mark_local_hypothesis_edits(
    before: &Project,
    before_state: &PrecalculationState,
    after: &Project,
    after_state: &mut PrecalculationState,
) -> bool {
    let mut links = std::mem::take(&mut after_state.storey_hypotheses);
    let mut changed = false;
    for link in links.iter_mut().filter(|l| !l.overridden) {
        // Hipótese criada neste mesmo comando ainda não tem estado anterior.
        let Some(old) = hypothesis_snapshot(before, before_state, link.kind, link.copy_id) else {
            continue;
        };
        if hypothesis_snapshot(after, after_state, link.kind, link.copy_id) != Some(old) {
            link.overridden = true;
            changed = true;
        }
    }
    after_state.storey_hypotheses = links;
    changed
}

/// Atualização de gerador não linear, aplicada depois das peças lineares.
enum Pending {
    Surface(Box<SurfaceSpec>),
    Assembly(Box<crate::assemblies::AssemblySpec>),
    Plain,
}

/// Registro paramétrico de um objeto, quando existe.
enum Generator {
    Member(framing::FramingRecord),
    Surface(crate::surfaces::SurfaceRecord),
    Assembly(crate::assemblies::AssemblyRecord),
    Plain,
}

fn generator(object: &crate::PhysicalObject) -> Result<Generator, DomainError> {
    Ok(if let Some(record) = framing::metadata(object)? {
        Generator::Member(record)
    } else if let Some(record) = crate::surfaces::metadata(object)? {
        Generator::Surface(record)
    } else if let Some(record) = crate::assemblies::metadata(object)? {
        Generator::Assembly(record)
    } else {
        Generator::Plain
    })
}

fn shifted_by(point: Point3, dz: f64) -> Result<Point3, DomainError> {
    shifted(point, dz)
}

/// Identidades da origem para a cópia, reconstruídas dos registros atuais de um lote.
fn batch_maps(snapshot: &Project, pairs: &[(Uuid, Uuid)]) -> Result<Maps, DomainError> {
    let mut maps = Maps::default();
    for (source_id, copy_id) in pairs {
        maps.objects.insert(*source_id, *copy_id);
        let (Ok(source), Ok(copy)) = (
            object_by_id(snapshot, *source_id),
            object_by_id(snapshot, *copy_id),
        ) else {
            continue;
        };
        match (generator(source)?, generator(copy)?) {
            (Generator::Member(a), Generator::Member(b)) => {
                // Discretizações diferentes ficam sem mapa; quem precisar delas recebe erro localizado.
                if a.node_ids.len() == b.node_ids.len() {
                    for (x, y) in a.node_ids.iter().zip(&b.node_ids) {
                        maps.nodes.entry(*x).or_insert(*y);
                    }
                }
                if a.member_ids.len() == b.member_ids.len() {
                    for (x, y) in a.member_ids.iter().zip(&b.member_ids) {
                        maps.members.entry(*x).or_insert(*y);
                    }
                }
            }
            (Generator::Assembly(a), Generator::Assembly(b)) if a.parts.len() == b.parts.len() => {
                for (x, y) in a.parts.iter().zip(&b.parts) {
                    maps.objects.insert(x.object_id, y.object_id);
                }
            }
            _ => {}
        }
    }
    Ok(maps)
}

/// Atualiza as cópias de pavimento vinculadas, não excepcionadas, das origens selecionadas.
///
/// As origens são lidas de um instantâneo anterior à atualização, como na
/// atualização de cópias simples: atualizar origem e descendente na mesma
/// chamada não implica cascata. Os nomes das cópias permanecem como estão; uma
/// mudança de discretização ou de conexão da origem é recusada com a cópia
/// envolvida. Apoios, liberações, ligações rígidas e ações das peças
/// atualizadas seguem a origem, exceto as hipóteses com exceção local.
pub(crate) fn refresh_storey_copies(
    project: &mut Project,
    state: &mut PrecalculationState,
    selected: &BTreeSet<Uuid>,
    actor: &str,
    revision: u64,
) -> Result<Vec<HypothesisChange>, DomainError> {
    let snapshot = project.clone();
    let mut batches: BTreeMap<Uuid, (StoreyLink, Vec<(Uuid, Uuid)>)> = BTreeMap::new();
    for instance in &state.instances {
        if let Some(link) = instance.storey {
            batches
                .entry(link.batch_id)
                .or_insert_with(|| (link, Vec::new()))
                .1
                .push((instance.source_id, instance.object_id));
        }
    }
    let wanted: BTreeSet<(Uuid, Uuid)> = state
        .instances
        .iter()
        .filter(|i| {
            i.storey.is_some() && i.linked && !i.overridden && selected.contains(&i.source_id)
        })
        .map(|i| (i.source_id, i.object_id))
        .collect();
    let mut changes = Vec::new();
    if wanted.is_empty() {
        return Ok(changes);
    }
    let order: BTreeMap<Uuid, usize> = snapshot
        .objects
        .iter()
        .enumerate()
        .map(|(i, o)| (o.id, i))
        .collect();
    let owned: BTreeSet<Uuid> = snapshot
        .objects
        .iter()
        .filter_map(|o| framing::metadata(o).ok().flatten())
        .flat_map(|r| r.owned_node_ids)
        .collect();
    for (link, pairs) in batches.values() {
        let mut todo: Vec<(Uuid, Uuid)> = pairs
            .iter()
            .copied()
            .filter(|pair| wanted.contains(pair))
            .collect();
        if todo.is_empty() {
            continue;
        }
        todo.sort_by_key(|(source, _)| order.get(source).copied().unwrap_or(usize::MAX));
        let mut levels = LevelMap::new(&snapshot, link.source_level_id, link.target_level_id)?;
        let maps = batch_maps(&snapshot, pairs)?;
        let dz = levels.dz;
        let mut members = Vec::new();
        let mut node_positions = Vec::new();
        let mut others = Vec::new();
        for (source_id, copy_id) in todo {
            let source = object_by_id(&snapshot, source_id)?;
            let copy = object_by_id(&snapshot, copy_id)?;
            match (generator(source)?, generator(copy)?) {
                (Generator::Member(record), Generator::Member(current)) => {
                    let mut input = record.input.clone();
                    input.name = current.input.name.clone();
                    input.path = match &record.input.path {
                        MemberPath::Straight { start, end } => MemberPath::Straight {
                            start: remap_point(start, copy_id, &mut levels, &maps)?,
                            end: remap_point(end, copy_id, &mut levels, &maps)?,
                        },
                        MemberPath::CircularArc {
                            start,
                            through,
                            end,
                            segments,
                        } => MemberPath::CircularArc {
                            start: remap_point(start, copy_id, &mut levels, &maps)?,
                            through: remap_point(through, copy_id, &mut levels, &maps)?,
                            end: remap_point(end, copy_id, &mut levels, &maps)?,
                            segments: *segments,
                        },
                    };
                    for node in input.connections.iter_mut().flatten() {
                        let target = mapped_node(&maps, *node, copy_id)?;
                        // Nós sem peça proprietária (treliças) acompanham a origem.
                        if !owned.contains(node) {
                            let position = snapshot
                                .model
                                .analytical_nodes
                                .iter()
                                .find(|n| n.id == *node)
                                .ok_or(DomainError::UnknownReference(*node))?
                                .position_m;
                            node_positions.push((target, shifted_by(position, dz)?));
                        }
                        *node = target;
                    }
                    members.push((copy_id, input));
                }
                (Generator::Surface(record), Generator::Surface(current)) => {
                    let mut spec = remap_surface_links(&record.surface, copy_id, &maps)?;
                    spec.name = current.surface.name;
                    spec.frame.origin_m = shifted_by(record.surface.frame.origin_m, dz)?;
                    others.push((copy_id, source_id, Pending::Surface(Box::new(spec))));
                }
                (Generator::Assembly(record), Generator::Assembly(current)) => {
                    let mut spec = record.assembly.clone();
                    spec.name = current.assembly.name;
                    for support in &mut spec.supports {
                        support.object_id = mapped_object(&maps, support.object_id, copy_id)?;
                    }
                    others.push((copy_id, source_id, Pending::Assembly(Box::new(spec))));
                }
                (Generator::Plain, Generator::Plain) => {
                    others.push((copy_id, source_id, Pending::Plain));
                }
                _ => {
                    return Err(invalid(format!(
                        "Cópia {copy_id}: o tipo de gerador difere da origem {source_id}. Recrie a cópia."
                    )));
                }
            }
        }
        node_positions.sort_by_key(|(id, _)| *id);
        node_positions.dedup_by_key(|(id, _)| *id);
        if !members.is_empty() {
            framing::refresh_members(project, &node_positions, members, actor, revision)?;
        }
        for (copy_id, source_id, pending) in others {
            match pending {
                Pending::Surface(spec) => {
                    crate::surfaces::put_surface(project, Some(copy_id), *spec, actor, revision)
                        .map_err(|e| invalid(format!("Cópia {copy_id}: {e}")))?;
                }
                Pending::Assembly(spec) => {
                    crate::assemblies::put_assembly(
                        project,
                        Some(copy_id),
                        *spec,
                        None,
                        None,
                        actor,
                        revision,
                    )
                    .map_err(|e| invalid(format!("Cópia {copy_id}: {e}")))?;
                    crate::assemblies::translate_object(project, copy_id, [0.0, 0.0, dz])?;
                }
                Pending::Plain => {
                    let source = object_by_id(&snapshot, source_id)?.clone();
                    let target = project
                        .objects
                        .iter_mut()
                        .find(|o| o.id == copy_id)
                        .ok_or(DomainError::UnknownReference(copy_id))?;
                    target.start_m = shifted(source.start_m, dz)?;
                    target.end_m = shifted(source.end_m, dz)?;
                    target.material_id = source.material_id;
                    target.role = source.role;
                }
            }
        }
        for (source_id, copy_id) in pairs.iter().filter(|p| wanted.contains(p)) {
            copy_assignments_from(project, &snapshot, *source_id, *copy_id)?;
        }
        // As identidades de nós e barras são lidas depois da atualização das peças.
        let refreshed: Vec<(Uuid, Uuid)> = pairs
            .iter()
            .copied()
            .filter(|pair| wanted.contains(pair))
            .collect();
        let maps = batch_maps(project, pairs)?;
        let scope = batch_maps(project, &refreshed)?;
        sync_hypotheses(
            project,
            state,
            link.batch_id,
            (&maps, &scope),
            (actor, revision),
            &mut changes,
        )?;
    }
    Ok(changes)
}

/// Copia as atribuições de catálogo do instantâneo da origem para a cópia atual.
fn copy_assignments_from(
    project: &mut Project,
    snapshot: &Project,
    from: Uuid,
    to: Uuid,
) -> Result<(), DomainError> {
    let value = object_by_id(snapshot, from)?
        .extensions
        .get(crate::catalogue::ASSIGNMENTS_KEY)
        .cloned();
    let target = project
        .objects
        .iter_mut()
        .find(|o| o.id == to)
        .ok_or(DomainError::UnknownReference(to))?;
    match value {
        Some(value) => {
            target
                .extensions
                .insert(crate::catalogue::ASSIGNMENTS_KEY.into(), value);
        }
        None => {
            target.extensions.remove(crate::catalogue::ASSIGNMENTS_KEY);
        }
    }
    Ok(())
}

/// Situação das cópias de pavimento vinculadas diante das origens atuais.
pub(crate) enum LinkedStatus {
    /// Cópias e hipóteses que a atualização explícita alteraria, com a origem correspondente.
    Stale(Vec<(Uuid, Uuid)>, Vec<HypothesisChange>),
    /// A atualização seria recusada; o motivo localiza a cópia.
    Blocked(String),
}

/// Simula a atualização de todas as cópias vinculadas sem alterar o projeto.
pub(crate) fn linked_status(
    project: &Project,
    state: &PrecalculationState,
) -> Result<LinkedStatus, DomainError> {
    let pairs: Vec<(Uuid, Uuid)> = state
        .instances
        .iter()
        .filter(|i| i.storey.is_some() && i.linked && !i.overridden)
        .map(|i| (i.source_id, i.object_id))
        .collect();
    if pairs.is_empty() {
        return Ok(LinkedStatus::Stale(vec![], vec![]));
    }
    let selected: BTreeSet<Uuid> = pairs.iter().map(|(source, _)| *source).collect();
    let mut candidate = project.clone();
    let revision = project.revision.saturating_add(1);
    let mut candidate_state = state.clone();
    let changes = match refresh_storey_copies(
        &mut candidate,
        &mut candidate_state,
        &selected,
        "revisao",
        revision,
    ) {
        Ok(changes) => changes,
        Err(error) => return Ok(LinkedStatus::Blocked(error.to_string())),
    };
    let stale = pairs
        .into_iter()
        .filter(|(_, copy)| {
            project.objects.iter().find(|o| o.id == *copy)
                != candidate.objects.iter().find(|o| o.id == *copy)
        })
        .collect();
    Ok(LinkedStatus::Stale(stale, changes))
}
