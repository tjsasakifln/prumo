//! Reads declared connectivity. This module never assigns reactions or creates links.
use super::{Finding, Freedom, MemberEnd, PrecalculationState, Severity, finding, invalid};
use crate::surfaces::EdgeBehavior;
use crate::{Discipline, DomainError, Project, model::PhysicalRole};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use uuid::Uuid;

#[derive(Clone, Copy)]
struct Edge {
    force: Path,
    any_action: Path,
}

impl Edge {
    const DECLARED: Self = Self {
        force: Path::Declared,
        any_action: Path::Declared,
    };
    const CANDIDATE: Self = Self {
        force: Path::Conditional,
        any_action: Path::Conditional,
    };

    fn permits(self, force_required: bool, candidates: bool) -> bool {
        let path = if force_required {
            self.force
        } else {
            self.any_action
        };
        path == Path::Declared || (candidates && path == Path::Conditional)
    }
}

#[derive(Default)]
struct Graph {
    incoming: BTreeMap<Uuid, Vec<(Uuid, Edge)>>,
}

impl Graph {
    fn add(&mut self, from: Uuid, to: Uuid, edge: Edge) {
        self.incoming.entry(to).or_default().push((from, edge));
    }

    fn join(&mut self, a: Uuid, b: Uuid, edge: Edge) {
        self.add(a, b, edge);
        self.add(b, a, edge);
    }

    fn reached(
        &self,
        roots: impl Iterator<Item = Uuid>,
        force_required: bool,
        candidates: bool,
    ) -> BTreeSet<Uuid> {
        let mut seen: BTreeSet<_> = roots.collect();
        let mut pending: VecDeque<_> = seen.iter().copied().collect();
        while let Some(target) = pending.pop_front() {
            for &(source, edge) in self.incoming.get(&target).into_iter().flatten() {
                if edge.permits(force_required, candidates) && seen.insert(source) {
                    pending.push_back(source);
                }
            }
        }
        seen
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Path {
    Declared,
    Conditional,
    Missing,
}

struct Reach {
    declared: BTreeSet<Uuid>,
    potential: BTreeSet<Uuid>,
}

impl Reach {
    fn path(&self, start: Uuid) -> Path {
        if self.declared.contains(&start) {
            Path::Declared
        } else if self.potential.contains(&start) {
            Path::Conditional
        } else {
            Path::Missing
        }
    }
}

fn restraint(freedoms: &[Freedom]) -> Path {
    if freedoms
        .iter()
        .any(|f| matches!(f, Freedom::Fixed {} | Freedom::Spring { .. }))
    {
        Path::Declared
    } else if freedoms.iter().any(Freedom::restrained) {
        Path::Conditional
    } else {
        Path::Missing
    }
}

fn reach(graph: &Graph, state: &PrecalculationState, force_required: bool) -> Reach {
    let terminal = |f: &[Freedom; 6]| restraint(if force_required { &f[..3] } else { &f[..] });
    Reach {
        declared: graph.reached(
            state
                .supports
                .iter()
                .filter(|support| terminal(&support.freedoms) == Path::Declared)
                .map(|support| support.node_id),
            force_required,
            false,
        ),
        potential: graph.reached(
            state
                .supports
                .iter()
                .filter(|support| terminal(&support.freedoms) != Path::Missing)
                .map(|support| support.node_id),
            force_required,
            true,
        ),
    }
}

pub(super) fn inspect(
    project: &Project,
    state: &PrecalculationState,
    findings: &mut Vec<Finding>,
) -> Result<BTreeSet<Uuid>, DomainError> {
    let mut graph = Graph::default();
    let mut attached_nodes = BTreeSet::new();
    let releases: BTreeMap<_, _> = state
        .releases
        .iter()
        .map(|release| ((release.member_id, release.end as u8), &release.freedoms))
        .collect();
    for member in &project.model.analytical_members {
        for (end, node) in [
            (MemberEnd::Start, member.start_node_id),
            (MemberEnd::End, member.end_node_id),
        ] {
            let edge = releases
                .get(&(member.id, end as u8))
                .map_or(Edge::DECLARED, |f| Edge {
                    force: restraint(&f[..3]),
                    any_action: restraint(&f[..]),
                });
            if edge.any_action != Path::Missing {
                graph.join(member.id, node, edge);
                attached_nodes.insert(node);
            }
        }
    }
    for link in &state.rigid_links {
        // Kinematic master/slave identity is retained. Reachability is concerned
        // only with the existence of an explicitly declared connection.
        graph.join(
            link.independent_node_id,
            link.dependent_node_id,
            Edge::DECLARED,
        );
        attached_nodes.extend([link.independent_node_id, link.dependent_node_id]);
    }
    let objects: BTreeMap<_, _> = project
        .objects
        .iter()
        .filter(|object| {
            object.discipline == Discipline::Structure
                && object.role == PhysicalRole::AnalyticalSource
        })
        .map(|object| (object.id, object))
        .collect();
    let mut linked = BTreeSet::new();
    for link in &project.model.links {
        if objects.contains_key(&link.physical_id) {
            graph.add(link.physical_id, link.analytical_id, Edge::DECLARED);
            linked.insert(link.physical_id);
        }
    }
    let mut surfaces = BTreeMap::new();
    let mut surface_candidates = BTreeSet::new();
    for &object in objects.values() {
        if let Some(surface) = crate::surfaces::metadata(object)?
            && let Some(region) = surface.region
        {
            surfaces.insert(object.id, region.id);
            for support in region.supports {
                if support.material_present {
                    graph.add(region.id, support.object_id, Edge::CANDIDATE);
                    surface_candidates.insert(object.id);
                } else {
                    findings.push(finding(
                        "vínculos",
                        "surface_support_on_void",
                        Severity::Blocker,
                        Some(object.id),
                        &format!(
                            "O apoio de {} cai em abertura ou região sem material.",
                            object.name
                        ),
                        "O ponto indicado não pode ser usado no caminho de cargas.",
                        "Confirme a posição do apoio e a geometria da abertura ou das nervuras.",
                    ));
                }
            }
            for boundary in region.boundaries {
                if let EdgeBehavior::CandidateSupport { object_id } = boundary.behavior {
                    graph.add(region.id, object_id, Edge::CANDIDATE);
                    surface_candidates.insert(object.id);
                }
            }
        }
    }
    for &object in objects.values() {
        if let Some(assembly) = crate::assemblies::metadata(object)? {
            for part in &assembly.parts {
                graph.add(object.id, part.object_id, Edge::DECLARED);
                linked.insert(object.id);
            }
            for continuity in &assembly.assembly.continuities {
                let part_region = |index: usize| -> Result<(Uuid, Uuid), DomainError> {
                    let part = assembly
                        .parts
                        .get(index)
                        .ok_or_else(|| invalid("Parte de continuidade estrutural inexistente."))?;
                    let region = surfaces
                        .get(&part.object_id)
                        .ok_or_else(|| invalid("Parte de continuidade sem região analítica."))?;
                    Ok((part.object_id, *region))
                };
                let (a, region_a) = part_region(continuity.from_part)?;
                let (b, region_b) = part_region(continuity.to_part)?;
                graph.join(region_a, region_b, Edge::CANDIDATE);
                surface_candidates.extend([a, b]);
            }
        }
    }
    let force_paths = reach(&graph, state, true);
    let couple_paths = reach(&graph, state, false);
    let mut clear_paths = 0;
    for (id, object) in objects {
        if !linked.contains(&id) {
            findings.push(finding(
                "geometria",
                "unlinked_physical",
                Severity::Blocker,
                Some(id),
                &format!(
                    "{} não tem vínculo com barra ou região analítica.",
                    object.name
                ),
                "Nenhuma relação identifica por onde avançariam as cargas desta peça.",
                "Vincule a peça à representação analítica que lhe corresponde.",
            ));
            continue;
        }
        let is_surface = surfaces.contains_key(&id);
        match force_paths.path(id) {
            Path::Declared => clear_paths += 1,
            Path::Conditional => findings.push(finding(
                "vínculos",
                "conditional_physical_load_path",
                Severity::Blocker,
                Some(id),
                &format!("{} só alcança um apoio por contatos candidatos ou vínculos unilaterais.", object.name),
                "A presença de um candidato não fecha o caminho de cargas.",
                "Confira os contatos e registre a hipótese de transferência. Não trate apoio unilateral como bilateral.",
            )),
            Path::Missing if is_surface && !surface_candidates.contains(&id) => findings.push(finding(
                "vínculos",
                "unsupported_surface",
                Severity::Blocker,
                Some(id),
                &format!("{} não tem apoio ou continuidade declarada em contato com sua superfície.", object.name),
                "A região analítica, sozinha, não fornece caminho até uma peça apoiada.",
                "Indique apoios pontuais ou de borda fora das aberturas e confira a ligação com a estrutura.",
            )),
            Path::Missing => findings.push(finding(
                "vínculos",
                "physical_load_path_missing",
                Severity::Blocker,
                Some(id),
                &format!("{} não alcança um apoio translacional pelos vínculos declarados.", object.name),
                "Contato visual ou um conjunto suspenso sem apoio não fecham o caminho de cargas.",
                "Confira nós compartilhados, liberações de extremidade e apoios das peças que recebem a carga.",
            )),
        }
    }
    for action in &project.model.actions {
        let has_force = action.force.si() != [0.0; 3];
        if !has_force && action.couple.si() == [0.0; 3] {
            continue;
        }
        let paths = if has_force {
            &force_paths
        } else {
            &couple_paths
        };
        match paths.path(action.application_node_id) {
            Path::Declared => clear_paths += 1,
            Path::Conditional => findings.push(finding(
                "ações",
                "conditional_action_load_path",
                Severity::Blocker,
                Some(action.id),
                &format!(
                    "A ação {} só alcança um apoio por um caminho condicional.",
                    action.name
                ),
                "O caminho depende de contato candidato ou de atuação de um apoio unilateral.",
                "Confira os vínculos e apoios que recebem a ação antes de prosseguir.",
            )),
            Path::Missing => findings.push(finding(
                "ações",
                "action_load_path_missing",
                Severity::Blocker,
                Some(action.id),
                &format!(
                    "A ação {} não tem caminho declarado do nó de aplicação até um apoio.",
                    action.name
                ),
                "Não há percurso identificável para transferir a ação ao contorno.",
                "Confira a posição da ação, as extremidades liberadas e a conexão com os apoios.",
            )),
        }
    }
    for node in &project.model.analytical_nodes {
        if attached_nodes.contains(&node.id) && force_paths.path(node.id) == Path::Missing {
            findings.push(finding(
                "vínculos",
                "unsupported_component",
                Severity::Blocker,
                Some(node.id),
                &format!("O nó {} faz parte de um trecho sem caminho declarado até um apoio translacional.", node.name),
                "A ligação entre nós não garante que o trecho esteja apoiado.",
                "Confira os vínculos do trecho e defina seus apoios físicos.",
            ));
        }
    }
    if !project.model.analytical_nodes.is_empty() {
        findings.push(finding(
            "revisão",
            "declared_paths_only",
            Severity::Info,
            None,
            &format!("{clear_paths} peças ou ações têm um percurso declarado até um apoio bilateral."),
            "É uma conferência de conectividade. Não verifica direção de rigidez, equilíbrio, estabilidade ou resistência.",
            "Use os diagnósticos para revisar o modelo. As respostas numéricas pertencem à análise estrutural.",
        ));
    }
    Ok(attached_nodes)
}
