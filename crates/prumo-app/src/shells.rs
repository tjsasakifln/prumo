//! PRU-023: tradução das superfícies analíticas em elementos de casca e estudo
//! de convergência de malha.
//!
//! Cada superfície com papel de fonte analítica é malhada no seu plano pelo
//! gerador do motor (`prumo_solver::mesh`). A casca só se liga às barras pelos
//! nós que o modelo já declara: um apoio pontual da superfície cita a peça de
//! apoio, e o nó analítico dessa peça que coincide com o ponto declarado passa a
//! ser nó da malha. Coincidência visual de outras peças não cria ligação. Bordas
//! apoiadas em vigas, regiões de espessura e lajes nervuradas são recusadas com
//! código próprio até que sua tradução seja qualificada.
use crate::analysis::{LinearAnalysisOptions, TranslationIssue};
use crate::{AccessMode, AccessScope, AppError, ProjectService, invalid_input};
use prumo_domain::Project;
use prumo_domain::canonical::{hash_bytes, model_snapshot};
use prumo_domain::catalogue::{CatalogPayload, ProjectCatalogue, SectionShape, project_catalogue};
use prumo_domain::dependencies::{InspectionPayload, SourceKey, record_linear_analysis};
use prumo_domain::surfaces::{self, EdgeBehavior, LocalPoint, SurfaceKind};
use prumo_solver as solver;
use prumo_solver::convergence::{self, Assessment, ConvergenceStatus};
use prumo_solver::mesh::{self, HardPoint, LocalRefinement, MeshInput};
use prumo_solver::process::{installed_worker, run_worker};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

/// Distância máxima entre o ponto de apoio declarado e o nó analítico da peça.
pub const SUPPORT_NODE_TOLERANCE_M: f64 = 1.0e-6;
pub const MAX_REFINEMENT_LEVEL: u32 = 3;
/// Divisor do lado característico √A que define o tamanho-alvo automático.
pub const AUTOMATIC_SIZE_DIVISOR: f64 = 4.0;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceMeshOptions {
    /// Tamanho-alvo dos triângulos de base (m). Cada triângulo gera três
    /// quadriláteros. `None`: √(área líquida)/4 por superfície.
    #[serde(default)]
    pub target_size_m: Option<f64>,
    /// Refinamentos uniformes aninhados aplicados à malha de base (0 a 3).
    #[serde(default)]
    pub refinement_level: u32,
    #[serde(default = "default_factor")]
    pub local_refinement_factor: f64,
    #[serde(default = "default_grading")]
    pub grading: f64,
    #[serde(default)]
    pub formulation: solver::ShellFormulation,
    /// Penalidade de giro no plano α (γ = α·G·t), hipótese declarada.
    #[serde(default = "default_drilling")]
    pub drilling_factor: f64,
    /// Ligação da superfície às barras que a apoiam (PRU-024): por um único
    /// nó (padrão da PRU-023) ou pela seção da barra, com vínculos rígidos
    /// explícitos entre o nó da barra e os nós da malha dentro da seção.
    #[serde(default, skip_serializing_if = "SupportConnection::is_node")]
    pub support_connection: SupportConnection,
}

/// Como a barra de apoio se liga à malha da superfície.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportConnection {
    /// Um nó compartilhado: momento concentrado numa placa (rotação singular).
    #[default]
    Node,
    /// Região rígida do tamanho da seção: os nós da malha dentro da seção da
    /// barra seguem o nó da barra por vínculos rígidos (eliminação exata).
    Section,
}

impl SupportConnection {
    fn is_node(&self) -> bool {
        *self == Self::Node
    }
}

fn default_factor() -> f64 {
    LocalRefinement::default().factor
}
fn default_grading() -> f64 {
    LocalRefinement::default().grading
}
fn default_drilling() -> f64 {
    solver::DEFAULT_SHELL_DRILLING_FACTOR
}

impl Default for SurfaceMeshOptions {
    fn default() -> Self {
        Self {
            target_size_m: None,
            refinement_level: 0,
            local_refinement_factor: default_factor(),
            grading: default_grading(),
            formulation: solver::ShellFormulation::Mitc4,
            drilling_factor: default_drilling(),
            support_connection: SupportConnection::Node,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SharedNode {
    pub support_object_id: Uuid,
    pub analytical_node_id: Uuid,
}

/// Ligação pela seção (PRU-024): nós da malha vinculados rigidamente ao nó
/// da barra de apoio, com o contorno da seção no plano local da superfície.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SectionLinkSummary {
    pub support_object_id: Uuid,
    pub analytical_node_id: Uuid,
    pub section_id: Uuid,
    /// `rectangle` ou `circle` (polígono regular inscrito de
    /// `CIRCLE_VERTICES` vértices, o mesmo na malha e na pertinência).
    pub shape: String,
    pub linked_nodes: usize,
    pub footprint_local_m: Vec<[f64; 2]>,
    /// Avisos da ligação, por exemplo seção parcialmente fora da laje.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Malha gerada para uma superfície, com a qualidade medida.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceMeshSummary {
    pub object_id: Uuid,
    pub region_id: Uuid,
    pub name: String,
    pub thickness_m: f64,
    pub target_size_m: f64,
    pub refinement_level: u32,
    pub elements: usize,
    pub nodes: usize,
    pub representative_size_m: f64,
    pub min_angle_deg: f64,
    pub max_angle_deg: f64,
    pub max_aspect_ratio: f64,
    pub min_jacobian_ratio: f64,
    pub area_m2: f64,
    pub area_error: f64,
    pub refinement_features: usize,
    pub shared_nodes: Vec<SharedNode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub section_links: Vec<SectionLinkSummary>,
    /// Quadriláteros no plano local (u, v) da superfície, para desenho.
    pub outline_quads_local_m: Vec<[[f64; 2]; 4]>,
}

/// Malha de uma superfície, no plano local, para a distribuição de cargas
/// (PRU-025): nós (u, v), nomes dos nós no motor, quadriláteros e cascas.
#[derive(Clone, Debug)]
pub(crate) struct SurfaceMesh {
    pub object_id: Uuid,
    pub name: String,
    pub frame: surfaces::SurfaceFrame,
    pub thickness_m: f64,
    pub outline: Vec<[f64; 2]>,
    pub openings: Vec<Vec<[f64; 2]>>,
    pub net_area_m2: f64,
    pub local: Vec<[f64; 2]>,
    pub names: Vec<String>,
    pub quads: Vec<[usize; 4]>,
    pub shell_ids: Vec<String>,
    /// Peças de apoio declaradas e o nó analítico compartilhado.
    pub supports: Vec<(Uuid, Uuid)>,
}

pub(crate) struct SurfaceTranslation {
    /// Malhas geradas, na ordem das cascas.
    pub meshes: Vec<SurfaceMesh>,
    pub nodes: Vec<solver::Node>,
    pub shells: Vec<solver::Shell>,
    /// Vínculos rígidos da ligação pela seção, explícitos no contrato do motor.
    pub links: Vec<solver::RigidLink>,
    pub summaries: Vec<SurfaceMeshSummary>,
    /// Raio fixo das regiões singulares, igual em todos os níveis de refinamento.
    pub singular_radius_m: Option<f64>,
    /// Material de cada casca, na ordem de `shells` (massa própria, PRU-028).
    pub shell_materials: Vec<Uuid>,
}

fn issue(code: &str, message: impl Into<String>, ids: &[Uuid]) -> TranslationIssue {
    TranslationIssue {
        code: code.into(),
        message: message.into(),
        entity_ids: ids.to_vec(),
    }
}

fn mesh_cancelled() -> AppError {
    AppError::InvalidInput(
        "Análise cancelada durante a geração da malha; nada foi registrado.".into(),
    )
}

/// Verdadeiro quando as opções são aceitas; senão registra a recusa.
pub(crate) fn validate_options(
    options: &SurfaceMeshOptions,
    issues: &mut Vec<TranslationIssue>,
) -> bool {
    if options.refinement_level > MAX_REFINEMENT_LEVEL
        || options
            .target_size_m
            .is_some_and(|h| !(h.is_finite() && h >= mesh::MIN_TARGET_SIZE_M))
        || !(options.local_refinement_factor.is_finite()
            && options.local_refinement_factor >= mesh::MIN_REFINEMENT_FACTOR
            && options.local_refinement_factor <= 1.0)
        || !(options.grading.is_finite()
            && (mesh::MIN_GRADING..=mesh::MAX_GRADING).contains(&options.grading))
        || !(options.drilling_factor.is_finite()
            && (1.0e-8..=1.0).contains(&options.drilling_factor))
    {
        issues.push(issue("invalid_mesh_options", format!("Opções de malha inválidas: nível de refinamento de 0 a {MAX_REFINEMENT_LEVEL}, tamanho de pelo menos {} m, fator de refinamento local de {} a 1, gradação de {} a {} e fator de giro entre 1e-8 e 1.", mesh::MIN_TARGET_SIZE_M, mesh::MIN_REFINEMENT_FACTOR, mesh::MIN_GRADING, mesh::MAX_GRADING), &[]));
        return false;
    }
    if options.formulation != solver::ShellFormulation::Mitc4 {
        issues.push(issue("locking_study_formulation_refused", "A integração completa do cisalhamento existe só para o estudo de travamento do motor (testes); trava em placas finas e não é aceita na análise do projeto nem registrada como resultado.", &[]));
        return false;
    }
    true
}

/// Malha as superfícies analíticas do projeto no nível pedido.
pub(crate) fn translate_surfaces(
    project: &Project,
    options: &LinearAnalysisOptions,
    level: u32,
    sources: &mut BTreeSet<SourceKey>,
    issues: &mut Vec<TranslationIssue>,
    cancel: &AtomicBool,
) -> Result<SurfaceTranslation, AppError> {
    let mesh_options = &options.surfaces;
    let mut out = SurfaceTranslation {
        meshes: Vec::new(),
        nodes: Vec::new(),
        shells: Vec::new(),
        links: Vec::new(),
        summaries: Vec::new(),
        singular_radius_m: None,
        shell_materials: Vec::new(),
    };
    // Opções recusadas: nenhuma malha é gerada.
    if !validate_options(mesh_options, &mut Vec::new()) {
        return Ok(out);
    }
    let catalogue = if mesh_options.support_connection == SupportConnection::Section {
        Some(project_catalogue(project).map_err(invalid_input)?)
    } else {
        None
    };
    let mut radius: f64 = 0.0;
    for object in &project.objects {
        let Some(record) = surfaces::metadata(object).map_err(invalid_input)? else {
            continue;
        };
        let Some(region) = &record.region else {
            continue;
        };
        // PRU-025: superfície declarada como distribuidora por área
        // tributária não vira casca; suas cargas vão às vigas de borda.
        if options.loads.tributary_surfaces.contains(&object.id) {
            continue;
        }
        sources.extend(surfaces::object_sources(project, object.id).map_err(invalid_input)?);
        let spec = &record.surface;
        let ids = [object.id, region.id];
        let mut refused = false;
        if !matches!(
            spec.kind,
            SurfaceKind::SolidSlab {} | SurfaceKind::Panel {} | SurfaceKind::Cantilever {}
        ) {
            issues.push(issue("surface_kind_requires_equivalent_model", format!("A superfície '{}' é nervurada ou em grelha; o modelo de casca equivalente ainda não é qualificado e não é presumido.", spec.name), &ids));
            refused = true;
        }
        if !spec.regions.is_empty() {
            issues.push(issue("surface_thickness_regions_pending", format!("A superfície '{}' tem regiões de espessura; a malha conforme às regiões ainda não está implementada e a espessura não é uniformizada.", spec.name), &ids));
            refused = true;
        }
        let edge_supports: Vec<Uuid> = spec
            .edge_conditions
            .iter()
            .filter_map(|c| match c.behavior {
                EdgeBehavior::CandidateSupport { object_id } => Some(object_id),
                EdgeBehavior::Free {} => None,
            })
            .collect();
        if !edge_supports.is_empty() {
            issues.push(issue("surface_edge_support_requires_member_split", format!("A superfície '{}' declara borda apoiada; a ligação contínua com a peça de apoio exige dividir a barra nos nós da malha, ainda não implementado. Nenhuma ligação é presumida.", spec.name), &[ids.as_slice(), &edge_supports].concat()));
            refused = true;
        }
        let Some(material) = spec
            .material_id
            .and_then(|id| project.model.materials.iter().find(|m| m.id == id))
        else {
            issues.push(issue(
                "unknown_material",
                format!("A superfície '{}' não tem material válido.", spec.name),
                &ids,
            ));
            continue;
        };
        // Pontos de apoio: nós analíticos já existentes das peças citadas.
        let preview = surfaces::preview(project, spec).map_err(invalid_input)?;
        let mut hard_points = Vec::new();
        let mut shared = Vec::new();
        let mut corner_ids = BTreeSet::new();
        let mut footprints: Vec<(Uuid, Uuid, Footprint)> = Vec::new();
        for (support, contact) in spec.supports.iter().zip(&preview.supports) {
            if !contact.material_present {
                issues.push(issue("surface_support_outside_material", format!("O apoio da superfície '{}' na peça {} está sem material (abertura); não há ligação.", spec.name, support.object_id), &[object.id, support.object_id]));
                refused = true;
                continue;
            }
            let target = spec
                .frame
                .point(support.point, 0.0)
                .map_err(invalid_input)?
                .as_array();
            let framing = project
                .objects
                .iter()
                .find(|o| o.id == support.object_id)
                .map(prumo_domain::framing::metadata)
                .transpose()
                .map_err(invalid_input)?
                .flatten();
            let node = framing.as_ref().and_then(|framing| {
                project.model.analytical_nodes.iter().find(|n| {
                    framing.node_ids.contains(&n.id)
                        && n.position_m
                            .as_array()
                            .iter()
                            .zip(&target)
                            .map(|(a, b)| (a - b).powi(2))
                            .sum::<f64>()
                            .sqrt()
                            <= SUPPORT_NODE_TOLERANCE_M
                })
            });
            let Some(node) = node else {
                issues.push(issue("surface_support_without_member_node", format!("O apoio da superfície '{}' cita a peça {}, mas nenhum nó analítico dessa peça coincide com o ponto declarado (tolerância {SUPPORT_NODE_TOLERANCE_M} m). A ligação não é inventada por proximidade.", spec.name, support.object_id), &[object.id, support.object_id]));
                refused = true;
                continue;
            };
            hard_points.push(HardPoint {
                id: node.id.to_string(),
                position: [support.point.x_m, support.point.y_m],
                refine: true,
            });
            if let (Some(catalogue), Some(framing)) = (&catalogue, &framing) {
                match footprint(project, catalogue, framing, node, spec).and_then(|f| {
                    same_section_across(project, catalogue, support.object_id, node, spec, f)
                }) {
                    Ok(f) => {
                        sources.insert(SourceKey {
                            kind: prumo_domain::dependencies::SourceKind::CatalogEntry,
                            id: f.section_id,
                        });
                        let rings: Vec<Vec<[f64; 2]>> = std::iter::once(&spec.outline)
                            .chain(spec.openings.iter().map(|o| &o.outline))
                            .map(|ring| ring.iter().map(|p| [p.x_m, p.y_m]).collect())
                            .collect();
                        // Seção maior que a laje: a região rígida cobriria
                        // toda a superfície; recusada.
                        if rings[0].iter().all(|p| f.contains(*p)) {
                            issues.push(issue("section_link_covers_surface", format!("Superfície '{}', apoio na peça {}: a seção da barra cobre toda a superfície; a laje inteira seria rígida e a ligação pela seção não se aplica.", spec.name, support.object_id), &[object.id, support.object_id]));
                            refused = true;
                            continue;
                        }
                        for (k, corner) in
                            clipped_vertices(&f.corners, &rings).into_iter().enumerate()
                        {
                            let id = format!("{}:secao:{}:{k}", region.id, node.id);
                            corner_ids.insert(id.clone());
                            hard_points.push(HardPoint {
                                id,
                                position: corner,
                                refine: false,
                            });
                        }
                        footprints.push((support.object_id, node.id, f));
                    }
                    Err((code, message)) => {
                        issues.push(issue(
                            code,
                            format!(
                                "Superfície '{}', apoio na peça {}: {message}",
                                spec.name, support.object_id
                            ),
                            &[object.id, support.object_id],
                        ));
                        refused = true;
                        continue;
                    }
                }
            }
            shared.push(SharedNode {
                support_object_id: support.object_id,
                analytical_node_id: node.id,
            });
        }
        if refused {
            continue;
        }
        let outline: Vec<[f64; 2]> = spec.outline.iter().map(|p| [p.x_m, p.y_m]).collect();
        let holes: Vec<Vec<[f64; 2]>> = spec
            .openings
            .iter()
            .map(|o| o.outline.iter().map(|p| [p.x_m, p.y_m]).collect())
            .collect();
        let target = mesh_options
            .target_size_m
            .unwrap_or(preview.net_area_m2.sqrt() / AUTOMATIC_SIZE_DIVISOR);
        let generated = mesh::generate_with_cancel(
            &MeshInput {
                outline,
                holes,
                target_size_m: target,
                hard_points,
                refinement: LocalRefinement {
                    factor: mesh_options.local_refinement_factor,
                    grading: mesh_options.grading,
                },
            },
            cancel,
        );
        let mut m = match generated {
            Ok(m) => m,
            Err(mesh::MeshError::Cancelled) => return Err(mesh_cancelled()),
            Err(error) => {
                issues.push(issue(
                    "surface_mesh_invalid",
                    format!("Superfície '{}': {error}", spec.name),
                    &ids,
                ));
                continue;
            }
        };
        radius = radius.max(1.5 * m.size_m);
        for _ in 0..level {
            m = match mesh::refine_uniform(&m) {
                Ok(m) => m,
                Err(error) => {
                    issues.push(issue(
                        "surface_mesh_invalid",
                        format!("Superfície '{}': {error}", spec.name),
                        &ids,
                    ));
                    refused = true;
                    break;
                }
            };
        }
        if refused {
            continue;
        }
        if cancel.load(Ordering::Acquire) {
            return Err(mesh_cancelled());
        }
        // Limite global, antes de criar nós e cascas de mais uma superfície.
        if out.shells.len() + m.quads.len() > mesh::MAX_QUADS {
            issues.push(issue(
                "surface_mesh_invalid",
                format!(
                    "Superfície '{}': o total de cascas excederia {}.",
                    spec.name,
                    mesh::MAX_QUADS
                ),
                &ids,
            ));
            continue;
        }
        let hard: BTreeMap<usize, String> = m
            .hard_nodes
            .iter()
            .map(|(id, i)| (*i, id.clone()))
            .collect();
        let mut names = Vec::with_capacity(m.nodes.len());
        for (i, p) in m.nodes.iter().enumerate() {
            if let Some(id) = hard.get(&i).filter(|id| !corner_ids.contains(*id)) {
                names.push(id.clone());
            } else {
                let name = format!("{}:n{i}", region.id);
                let position = spec
                    .frame
                    .point(LocalPoint::new(p[0], p[1]), 0.0)
                    .map_err(invalid_input)?;
                out.nodes.push(solver::Node {
                    id: name.clone(),
                    position_m: position.as_array(),
                });
                names.push(name);
            }
        }
        // Ligação pela seção: todo nó da malha dentro da seção segue o nó da
        // barra (seis graus). Sem nó além do próprio apoio, nada é presumido.
        let mut section_links = Vec::new();
        let support_nodes: BTreeMap<String, Uuid> = footprints
            .iter()
            .map(|(object, node, _)| (node.to_string(), *object))
            .chain(
                shared
                    .iter()
                    .map(|s| (s.analytical_node_id.to_string(), s.support_object_id)),
            )
            .collect();
        let rings: Vec<Vec<[f64; 2]>> = std::iter::once(&spec.outline)
            .chain(spec.openings.iter().map(|o| &o.outline))
            .map(|ring| ring.iter().map(|p| [p.x_m, p.y_m]).collect())
            .collect();
        let mut owner: BTreeMap<usize, Uuid> = BTreeMap::new();
        let mut reported: BTreeSet<(Uuid, Uuid)> = BTreeSet::new();
        for (support_object_id, node_id, f) in &footprints {
            let master = node_id.to_string();
            let mut linked = 0;
            let mut notes = Vec::new();
            let outside = f
                .corners
                .iter()
                .filter(|p| !inside_material(**p, &rings))
                .count();
            if outside > 0 {
                notes.push(format!("{outside} de {} vértices da seção ficam fora do material da laje (borda ou abertura); a região rígida considera só a parte dentro da laje.", f.corners.len()));
            }
            for (i, p) in m.nodes.iter().enumerate() {
                if names[i] == master || !f.contains(*p) {
                    continue;
                }
                if let Some(other) = support_nodes.get(&names[i]) {
                    if reported.insert((*support_object_id, *other)) {
                        issues.push(issue("section_link_contains_other_support", format!("Superfície '{}': o nó de apoio '{}' da peça {other} fica dentro da seção da peça {support_object_id}; um pilar não pode seguir outro por vínculo rígido. Afaste os apoios ou use a ligação por nó.", spec.name, names[i]), &[object.id, *support_object_id, *other]));
                    }
                    continue;
                }
                if let Some(first) = owner.insert(i, *support_object_id) {
                    if reported.insert((first, *support_object_id)) {
                        issues.push(issue("section_link_overlap", format!("Superfície '{}': o nó '{}' da malha está dentro das seções das peças {first} e {support_object_id}; um nó não segue dois pilares. Afaste os pilares ou use a ligação por nó.", spec.name, names[i]), &[object.id, first, *support_object_id]));
                    }
                    continue;
                }
                out.links.push(solver::RigidLink {
                    id: format!("{}:secao:{}:{i}", region.id, node_id),
                    master_node: master.clone(),
                    slave_node: names[i].clone(),
                    coupled: [true; 6],
                });
                linked += 1;
            }
            section_links.push(SectionLinkSummary {
                support_object_id: *support_object_id,
                analytical_node_id: *node_id,
                section_id: f.section_id,
                shape: f.shape.into(),
                linked_nodes: linked,
                footprint_local_m: f.corners.clone(),
                notes,
            });
        }
        let normal = spec.frame.normal();
        out.meshes.push(SurfaceMesh {
            object_id: object.id,
            name: spec.name.clone(),
            frame: spec.frame.clone(),
            thickness_m: spec.thickness_m,
            outline: spec.outline.iter().map(|p| [p.x_m, p.y_m]).collect(),
            openings: spec
                .openings
                .iter()
                .map(|o| o.outline.iter().map(|p| [p.x_m, p.y_m]).collect())
                .collect(),
            net_area_m2: preview.net_area_m2,
            local: m.nodes.clone(),
            names: names.clone(),
            quads: m.quads.clone(),
            shell_ids: (0..m.quads.len())
                .map(|k| format!("{}:e{k}", region.id))
                .collect(),
            supports: shared
                .iter()
                .map(|s| (s.support_object_id, s.analytical_node_id))
                .collect(),
        });
        for (k, quad) in m.quads.iter().enumerate() {
            out.shell_materials.push(material.id);
            out.shells.push(solver::Shell {
                id: format!("{}:e{k}", region.id),
                region: region.id.to_string(),
                nodes: quad.map(|i| names[i].clone()),
                thickness_m: spec.thickness_m,
                material: solver::ShellMaterialProperties {
                    elastic_modulus_pa: material.elastic_modulus.si(),
                    poisson_ratio: material.poisson_ratio,
                },
                normal,
                local_x: spec.frame.u,
                formulation: mesh_options.formulation,
            });
        }
        out.summaries.push(SurfaceMeshSummary {
            object_id: object.id,
            region_id: region.id,
            name: spec.name.clone(),
            thickness_m: spec.thickness_m,
            target_size_m: target,
            refinement_level: level,
            elements: m.quads.len(),
            nodes: m.nodes.len(),
            representative_size_m: m.size_m,
            min_angle_deg: m.quality.min_angle_deg,
            max_angle_deg: m.quality.max_angle_deg,
            max_aspect_ratio: m.quality.max_aspect_ratio,
            min_jacobian_ratio: m.quality.min_jacobian_ratio,
            area_m2: m.quality.area_m2,
            area_error: m.quality.area_error,
            refinement_features: m.features.len(),
            shared_nodes: shared,
            section_links,
            outline_quads_local_m: if m.quads.len() <= 20_000 {
                m.quads.iter().map(|q| q.map(|i| m.nodes[i])).collect()
            } else {
                Vec::new()
            },
        });
    }
    out.singular_radius_m = (radius > 0.0).then_some(radius);
    Ok(out)
}

/// Contorno da seção da barra de apoio no plano local da superfície.
struct Footprint {
    section_id: Uuid,
    shape: &'static str,
    corners: Vec<[f64; 2]>,
    centre: [f64; 2],
    /// Retângulo: eixos y e z da barra no plano local e meias dimensões.
    axes: [[f64; 2]; 2],
    half: [f64; 2],
    /// Círculo: raio.
    radius: Option<f64>,
}

/// Vértices do polígono regular inscrito que representa a seção circular na
/// malha e no teste de pertinência (área 97,4 % do círculo).
pub const CIRCLE_VERTICES: usize = 16;

/// Tolerância relativa do teste de pertinência ao contorno da seção.
const FOOTPRINT_TOLERANCE: f64 = 1.0e-7;

impl Footprint {
    fn contains(&self, p: [f64; 2]) -> bool {
        let d = [p[0] - self.centre[0], p[1] - self.centre[1]];
        match self.radius {
            // Círculo: o mesmo polígono inscrito usado como contorno na malha.
            Some(r) => {
                let n = self.corners.len();
                let area: f64 = (0..n)
                    .map(|k| {
                        let (a, b) = (self.corners[k], self.corners[(k + 1) % n]);
                        a[0] * b[1] - a[1] * b[0]
                    })
                    .sum();
                let sign = area.signum();
                (0..n).all(|k| {
                    let (a, b) = (self.corners[k], self.corners[(k + 1) % n]);
                    let cross = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
                    sign * cross >= -FOOTPRINT_TOLERANCE * r * r
                })
            }
            None => (0..2).all(|k| {
                let a = self.axes[k];
                (d[0] * a[0] + d[1] * a[1]).abs() <= self.half[k] * (1.0 + FOOTPRINT_TOLERANCE)
            }),
        }
    }
}

/// Seção da barra que chega ao nó, perpendicular à superfície.
fn footprint(
    project: &Project,
    catalogue: &ProjectCatalogue,
    framing: &prumo_domain::framing::FramingRecord,
    node: &prumo_domain::model::AnalyticalNode,
    spec: &surfaces::SurfaceSpec,
) -> Result<Footprint, (&'static str, String)> {
    let member = project
        .model
        .analytical_members
        .iter()
        .find(|m| {
            framing.member_ids.contains(&m.id)
                && (m.start_node_id == node.id || m.end_node_id == node.id)
        })
        .ok_or((
            "section_link_without_member",
            "nenhuma barra da peça chega ao nó de apoio.".to_owned(),
        ))?;
    let position = |id: Uuid| {
        project
            .model
            .analytical_nodes
            .iter()
            .find(|n| n.id == id)
            .map(|n| n.position_m.as_array())
    };
    let (Some(a), Some(b)) = (position(member.start_node_id), position(member.end_node_id)) else {
        return Err((
            "section_link_without_member",
            "a barra cita nó inexistente.".into(),
        ));
    };
    let x = unit(sub(b, a));
    let normal = spec.frame.normal();
    if (dot(x, normal).abs() - 1.0).abs() > 1.0e-6 {
        return Err(("section_link_axis_not_normal", "o eixo da barra não é perpendicular à superfície; a seção não define uma região plana da malha.".into()));
    }
    let y = unit(sub(member.local_y, scale(x, dot(x, member.local_y))));
    let z = cross(x, y);
    // Seção no nó pela abscissa ao longo da linha analítica da peça.
    let k = framing
        .node_ids
        .iter()
        .position(|id| *id == node.id)
        .ok_or((
            "section_link_without_member",
            "o nó não pertence à peça.".to_owned(),
        ))?;
    let at = node_fraction(&framing.analytical_points_m, k);
    let section_id = section_at(&framing.input, at)?;
    let station = SectionAt { section_id };
    let entry = catalogue.latest(station.section_id).map_err(|_| {
        (
            "unknown_section",
            "seção inexistente no catálogo.".to_owned(),
        )
    })?;
    let CatalogPayload::Section { shape } = &entry.payload else {
        return Err((
            "catalog_entry_not_section",
            "o item de catálogo não é uma seção.".into(),
        ));
    };
    let (u, v) = (spec.frame.u, spec.frame.v);
    let origin = spec.frame.origin_m.as_array();
    let p = node.position_m.as_array();
    let local = |q: [f64; 3]| [dot(sub(q, origin), u), dot(sub(q, origin), v)];
    let at_offset = |dy: f64, dz: f64| local(add(p, add(scale(y, dy), scale(z, dz))));
    let centre = local(p);
    let axes = [[dot(y, u), dot(y, v)], [dot(z, u), dot(z, v)]];
    match shape {
        SectionShape::Rectangle { width_m, height_m } => {
            let (hy, hz) = (0.5 * width_m, 0.5 * height_m);
            let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
                .iter()
                .map(|(sy, sz)| at_offset(sy * hy, sz * hz))
                .collect();
            Ok(Footprint { section_id: station.section_id, shape: "rectangle", corners, centre, axes, half: [hy, hz], radius: None })
        }
        SectionShape::Circle { diameter_m } => {
            let r = 0.5 * diameter_m;
            let corners = (0..CIRCLE_VERTICES)
                .map(|k| {
                    let t = std::f64::consts::TAU * k as f64 / CIRCLE_VERTICES as f64;
                    at_offset(r * t.cos(), r * t.sin())
                })
                .collect();
            Ok(Footprint { section_id: station.section_id, shape: "circle", corners, centre, axes, half: [r, r], radius: Some(r) })
        }
        _ => Err(("section_link_shape_unsupported", "a ligação pela seção só é qualificada para seções retangulares e circulares maciças; nenhuma região rígida é presumida para outras formas.".into())),
    }
}

struct SectionAt {
    section_id: Uuid,
}

/// Abscissa relativa (0 a 1) do ponto `k` da polilinha analítica.
fn node_fraction(points: &[prumo_domain::units::Point3], k: usize) -> f64 {
    let length = |range: &[prumo_domain::units::Point3]| {
        range.windows(2).map(|w| w[0].distance(w[1])).sum::<f64>()
    };
    let total = length(points);
    if total <= 0.0 || k >= points.len() {
        return 0.0;
    }
    length(&points[..=k]) / total
}

/// Seção da peça na abscissa `at`. Recusa nó em trecho de seção variável
/// (linear entre seções diferentes) e nó interno onde a seção muda em degrau:
/// a região rígida não seria um prisma único.
fn section_at(
    input: &prumo_domain::framing::FramingInput,
    at: f64,
) -> Result<Uuid, (&'static str, String)> {
    const TOL: f64 = 1.0e-9;
    let mut stations: Vec<&prumo_domain::framing::SectionStation> = input.sections.iter().collect();
    stations.sort_by(|a, b| a.fraction.total_cmp(&b.fraction));
    let first = stations.first().ok_or((
        "section_link_without_section",
        "a peça não tem seção.".to_owned(),
    ))?;
    let before = stations
        .iter()
        .rev()
        .find(|s| s.fraction <= at + TOL)
        .copied()
        .unwrap_or(first);
    let after = stations.iter().find(|s| s.fraction >= at - TOL).copied();
    let interior = at > TOL && at < 1.0 - TOL;
    match input.variation {
        prumo_domain::framing::SectionVariation::Constant => Ok(first.section_id),
        prumo_domain::framing::SectionVariation::Stepped => {
            // Degrau exatamente no nó interno: seções diferentes dos dois lados.
            let below = stations
                .iter()
                .rev()
                .find(|s| s.fraction < at - TOL)
                .copied();
            if interior
                && (before.fraction - at).abs() <= TOL
                && below.is_some_and(|b| b.section_id != before.section_id)
            {
                return Err(("section_link_section_change", "a seção da peça muda em degrau no nó de apoio; a região rígida não é um prisma único.".into()));
            }
            Ok(before.section_id)
        }
        prumo_domain::framing::SectionVariation::Linear => match after {
            Some(after) if after.section_id != before.section_id && (after.fraction - at).abs() > TOL && (before.fraction - at).abs() > TOL => {
                Err(("section_link_section_change", "o nó de apoio está em trecho de seção variável; a seção no nó não é qualificada para a ligação pela seção.".into()))
            }
            Some(after) if (after.fraction - at).abs() <= TOL => Ok(after.section_id),
            _ => Ok(before.section_id),
        },
    }
}

/// Outra peça perpendicular à superfície que chega ao mesmo nó (pilar que
/// atravessa a laje) precisa ter a mesma seção no nó; senão a região rígida
/// seria ambígua e a ligação é recusada citando as duas peças.
fn same_section_across(
    project: &Project,
    catalogue: &ProjectCatalogue,
    support_object: Uuid,
    node: &prumo_domain::model::AnalyticalNode,
    spec: &surfaces::SurfaceSpec,
    f: Footprint,
) -> Result<Footprint, (&'static str, String)> {
    for object in &project.objects {
        if object.id == support_object {
            continue;
        }
        let Ok(Some(other)) = prumo_domain::framing::metadata(object) else {
            continue;
        };
        if !other.node_ids.contains(&node.id) {
            continue;
        }
        match footprint(project, catalogue, &other, node, spec) {
            Ok(g) => {
                let matched = f.corners.len() == g.corners.len()
                    && f.corners.iter().all(|p| {
                        g.corners
                            .iter()
                            .any(|q| (p[0] - q[0]).hypot(p[1] - q[1]) <= 1.0e-6)
                    });
                if !matched {
                    return Err((
                        "section_link_section_change",
                        format!(
                            "a peça {} também chega ao nó com outra seção ou orientação (pilar que atravessa a laje com mudança de seção); a região rígida seria ambígua.",
                            object.id
                        ),
                    ));
                }
            }
            // Peça não perpendicular (viga) ou sem seção qualificada: não
            // define região na laje.
            Err(("section_link_axis_not_normal" | "section_link_without_member", _)) => {}
            Err((code, message)) => {
                return Err((code, format!("peça {} no mesmo nó: {message}", object.id)));
            }
        }
    }
    Ok(f)
}

/// Ponto no material da superfície: dentro do contorno e fora das aberturas
/// (bordas incluídas, com tolerância).
fn inside_material(p: [f64; 2], rings: &[Vec<[f64; 2]>]) -> bool {
    let extent = rings
        .iter()
        .flatten()
        .fold(0.0_f64, |m, q| m.max(q[0].abs()).max(q[1].abs()))
        .max(1.0);
    let eps = 1.0e-9 * extent;
    let on_edge = rings.iter().any(|ring| {
        (0..ring.len()).any(|k| {
            let (a, b) = (ring[k], ring[(k + 1) % ring.len()]);
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let len2 = dx * dx + dy * dy;
            let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0);
            (p[0] - a[0] - t * dx).hypot(p[1] - a[1] - t * dy) <= eps
        })
    });
    on_edge || (point_in_ring(p, &rings[0]) && !rings[1..].iter().any(|h| point_in_ring(p, h)))
}

/// Vértices do contorno da seção dentro do material (contorno externo menos
/// aberturas) e interseções das suas arestas com as bordas: a malha passa a
/// ter nós exatamente no contorno da seção recortado pela superfície.
fn clipped_vertices(polygon: &[[f64; 2]], rings: &[Vec<[f64; 2]>]) -> Vec<[f64; 2]> {
    let extent = rings
        .iter()
        .flatten()
        .chain(polygon)
        .fold(0.0_f64, |m, p| m.max(p[0].abs()).max(p[1].abs()))
        .max(1.0);
    let eps = 1.0e-9 * extent;
    let on_edge = |p: [f64; 2]| {
        rings.iter().any(|ring| {
            (0..ring.len()).any(|k| {
                let (a, b) = (ring[k], ring[(k + 1) % ring.len()]);
                let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                let len2 = dx * dx + dy * dy;
                let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0);
                (p[0] - a[0] - t * dx).hypot(p[1] - a[1] - t * dy) <= eps
            })
        })
    };
    let inside = |p: [f64; 2]| {
        on_edge(p)
            || (point_in_ring(p, &rings[0]) && !rings[1..].iter().any(|h| point_in_ring(p, h)))
    };
    let mut out: Vec<[f64; 2]> = Vec::new();
    let push = |p: [f64; 2], out: &mut Vec<[f64; 2]>| {
        if !out.iter().any(|q| (q[0] - p[0]).hypot(q[1] - p[1]) <= eps) {
            out.push(p);
        }
    };
    for k in 0..polygon.len() {
        let (a, b) = (polygon[k], polygon[(k + 1) % polygon.len()]);
        if inside(a) {
            push(a, &mut out);
        }
        for ring in rings {
            for j in 0..ring.len() {
                let (c, d) = (ring[j], ring[(j + 1) % ring.len()]);
                let r = [b[0] - a[0], b[1] - a[1]];
                let q = [d[0] - c[0], d[1] - c[1]];
                let den = r[0] * q[1] - r[1] * q[0];
                if den.abs() <= f64::EPSILON * (r[0].hypot(r[1]) * q[0].hypot(q[1])) {
                    continue;
                }
                let w = [c[0] - a[0], c[1] - a[1]];
                let t = (w[0] * q[1] - w[1] * q[0]) / den;
                let u = (w[0] * r[1] - w[1] * r[0]) / den;
                if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u) {
                    push([a[0] + t * r[0], a[1] + t * r[1]], &mut out);
                }
            }
        }
    }
    out
}

fn point_in_ring(p: [f64; 2], ring: &[[f64; 2]]) -> bool {
    let mut inside = false;
    for k in 0..ring.len() {
        let (a, b) = (ring[k], ring[(k + 1) % ring.len()]);
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < a[0] + (p[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1])
        {
            inside = !inside;
        }
    }
    inside
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: [f64; 3], k: f64) -> [f64; 3] {
    [a[0] * k, a[1] * k, a[2] * k]
}
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn unit(a: [f64; 3]) -> [f64; 3] {
    scale(a, 1.0 / dot(a, a).sqrt())
}

// ------------------------------------------------------------ mesh study

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MeshStudyLevel {
    pub refinement_level: u32,
    pub status: String,
    pub shell_elements: usize,
    pub free_dofs: usize,
    pub representative_size_m: f64,
    pub result_sha256: Option<String>,
    pub surfaces: Vec<SurfaceMeshSummary>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct QuantityStudy {
    pub case_id: String,
    /// Região (superfície) da grandeza; `None` para grandezas globais.
    pub region_id: Option<String>,
    pub quantity: String,
    pub unit: String,
    pub singular_region: bool,
    pub assessment: Assessment,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MeshStudyReport {
    pub project_id: Uuid,
    pub project_revision: u64,
    pub snapshot_sha256: String,
    pub options: LinearAnalysisOptions,
    /// `converged`, `not_converged` (alguma grandeza regular não convergiu),
    /// `refused_by_translation` ou o estado do motor que impediu o estudo.
    pub status: String,
    pub translation_issues: Vec<TranslationIssue>,
    pub levels: Vec<MeshStudyLevel>,
    pub quantities: Vec<QuantityStudy>,
    pub criteria: String,
    pub record_id: Option<Uuid>,
    pub recorded_revision: Option<u64>,
    pub record_note: Option<String>,
    /// Sempre falso: picos singulares não são valores de dimensionamento.
    pub engineering_release: bool,
}

pub const CRITERIA_TEXT: &str = "Três malhas aninhadas (razão 2). Ordem observada, extrapolação de Richardson e GCI (Fs = 1,25). Convergido: variação monotônica, ordem ≥ 0,5 e GCI da malha fina ≤ 2 % (deslocamento, energia, reação) ou ≤ 5 % (momento fora das regiões singulares). Oscilação aceita só se Fs·(máx − mín)/|φ₁| cumprir a mesma tolerância. Pico em região singular que cresce com o refinamento: singular, nunca valor de dimensionamento.";

struct Series {
    case_id: String,
    region: Option<String>,
    quantity: &'static str,
    unit: &'static str,
    singular: bool,
    criteria: convergence::Criteria,
    values: Vec<f64>,
}

fn collect(results: &[solver::AnalysisResult]) -> Vec<Series> {
    let mut series: BTreeMap<(String, Option<String>, &'static str), Series> = BTreeMap::new();
    let levels = results.len();
    for (level, result) in results.iter().enumerate() {
        for case in &result.cases {
            let mut push = |region: Option<String>,
                            quantity: &'static str,
                            unit: &'static str,
                            singular: bool,
                            criteria,
                            value: f64| {
                let entry = series
                    .entry((case.id.clone(), region.clone(), quantity))
                    .or_insert_with(|| Series {
                        case_id: case.id.clone(),
                        region,
                        quantity,
                        unit,
                        singular,
                        criteria,
                        values: vec![f64::NAN; levels],
                    });
                entry.values[level] = value;
            };
            push(
                None,
                "external_work",
                "J",
                false,
                convergence::ENERGY,
                case.external_work_j,
            );
            for reaction in &case.reactions {
                let f = reaction.force_n;
                push(
                    Some(format!("apoio {}", reaction.node)),
                    "reaction_force",
                    "N",
                    false,
                    convergence::REACTION,
                    (f[0] * f[0] + f[1] * f[1] + f[2] * f[2]).sqrt(),
                );
            }
            for region in &case.shell_regions {
                let r = Some(region.region.clone());
                push(
                    r.clone(),
                    "max_translation",
                    "m",
                    false,
                    convergence::DISPLACEMENT,
                    region.max_translation_m,
                );
                push(
                    r.clone(),
                    "strain_energy",
                    "J",
                    false,
                    convergence::ENERGY,
                    region.strain_energy_j,
                );
                if let Some(m) = region.peak_moment_regular_nm_per_m {
                    push(
                        r.clone(),
                        "peak_moment_regular",
                        "N·m/m",
                        false,
                        convergence::MOMENT,
                        m,
                    );
                }
                if let Some(m) = region.peak_moment_singular_nm_per_m {
                    push(
                        r.clone(),
                        "peak_moment_singular_zone",
                        "N·m/m",
                        true,
                        convergence::MOMENT,
                        m,
                    );
                }
            }
        }
    }
    series.into_values().collect()
}

impl ProjectService {
    /// Estudo de convergência: analisa as superfícies em três níveis aninhados
    /// (o nível pedido e dois refinamentos) e classifica cada grandeza.
    pub fn run_mesh_study(
        &self,
        expected_revision: u64,
        options: LinearAnalysisOptions,
        cancel: &AtomicBool,
    ) -> Result<MeshStudyReport, AppError> {
        self.grant.check_scope(AccessScope::Read)?;
        self.grant.check_scope(AccessScope::Calculation)?;
        let project = self.read()?;
        if project.revision != expected_revision {
            return Err(AppError::Conflict {
                expected: expected_revision,
                actual: project.revision,
            });
        }
        let snapshot_sha256 = model_snapshot(&project).map_err(invalid_input)?.sha256;
        let base = options.surfaces.refinement_level;
        let mut report = MeshStudyReport {
            project_id: project.id,
            project_revision: project.revision,
            snapshot_sha256,
            options: options.clone(),
            status: "refused_by_translation".into(),
            translation_issues: Vec::new(),
            levels: Vec::new(),
            quantities: Vec::new(),
            criteria: CRITERIA_TEXT.into(),
            record_id: None,
            recorded_revision: None,
            record_note: None,
            engineering_release: false,
        };
        if base + 2 > MAX_REFINEMENT_LEVEL {
            report.translation_issues.push(issue("invalid_mesh_options", format!("O estudo usa os níveis n, n+1 e n+2; o nível de partida deve ser no máximo {}.", MAX_REFINEMENT_LEVEL - 2), &[]));
            return Ok(report);
        }
        if options.modal.is_some() {
            report.translation_issues.push(issue("modal_mesh_study_not_supported", "O estudo de malha compara grandezas estáticas; a convergência dos modos é estudada pela opção modal com subelementos por barra e níveis de refinamento em análises separadas.", &[]));
            return Ok(report);
        }
        let worker = match &self.solver_worker {
            Some(path) => path.clone(),
            None => installed_worker()?,
        };
        let mut results = Vec::new();
        let mut last_translation = None;
        for level in base..=base + 2 {
            let mut level_options = options.clone();
            level_options.surfaces.refinement_level = level;
            if cancel.load(Ordering::Acquire) {
                return Err(mesh_cancelled());
            }
            let translation =
                crate::analysis::translate_with_cancel(&project, &level_options, cancel)?;
            if !translation.issues.is_empty() {
                report.translation_issues = translation.issues;
                return Ok(report);
            }
            if translation.input.shells.is_empty() {
                report.translation_issues.push(issue(
                    "no_analytical_surface",
                    "O modelo não tem superfície analítica para o estudo de malha.",
                    &[],
                ));
                return Ok(report);
            }
            let result = run_worker(&worker, &translation.input, cancel, self.solver_limits)?;
            let result_sha256 = hash_bytes(&serde_json::to_vec(&result)?);
            let status = serde_json::to_value(result.status)?
                .as_str()
                .unwrap_or("unknown")
                .to_owned();
            let elements = translation.input.shells.len();
            let area: f64 = translation.surfaces.iter().map(|s| s.area_m2).sum();
            report.levels.push(MeshStudyLevel {
                refinement_level: level,
                status: status.clone(),
                shell_elements: elements,
                free_dofs: result.dofs.free,
                representative_size_m: (area / elements as f64).sqrt(),
                result_sha256: Some(result_sha256),
                surfaces: translation.surfaces.clone(),
            });
            if result.status != solver::AnalysisStatus::Solved {
                report.status = status;
                report.record_note = Some("Um nível não foi resolvido; nenhuma grandeza foi classificada e nada foi registrado.".into());
                self.store_last_study(&report);
                return Ok(report);
            }
            results.push(result);
            last_translation = Some(translation);
        }
        let sizes: Vec<f64> = report
            .levels
            .iter()
            .map(|l| l.representative_size_m)
            .collect();
        for s in collect(&results) {
            let assessment = convergence::assess(&s.values, &sizes, s.criteria, s.singular);
            report.quantities.push(QuantityStudy {
                case_id: s.case_id,
                region_id: s.region,
                quantity: s.quantity.into(),
                unit: s.unit.into(),
                singular_region: s.singular,
                assessment,
            });
        }
        let regular_ok = report
            .quantities
            .iter()
            .filter(|q| !q.singular_region)
            .all(|q| q.assessment.status == ConvergenceStatus::Converged);
        let locking = results
            .iter()
            .flat_map(|r| &r.cases)
            .flat_map(|c| &c.shell_regions)
            .any(|r| r.locking_suspected);
        report.status = if regular_ok && !locking {
            "converged"
        } else {
            "not_converged"
        }
        .into();
        // Registro do nível mais fino no grafo de dependências.
        let (Some(translation), Some(finest)) = (last_translation, results.last()) else {
            return Ok(report);
        };
        if self.grant.allows(AccessScope::Model) && self.access == AccessMode::ReadWrite {
            let result_sha256 = report
                .levels
                .last()
                .and_then(|l| l.result_sha256.clone())
                .unwrap_or_default();
            let mut payload =
                crate::analysis::summary(finest, &result_sha256, &translation.input, None);
            // O registro carrega o estado do estudo (convergido ou não), não o
            // `solved` do nível mais fino.
            if let InspectionPayload::LinearAnalysis { status, .. } = &mut payload {
                *status = format!("mesh_study_{}", report.status);
            }
            let request = serde_json::json!({
                "operation": "analysis.mesh_study",
                "input_sha256": finest.input_sha256,
                "result_sha256": result_sha256,
                "status": report.status,
            });
            let name = format!("Estudo de malha {}", report.status);
            let (after, id) = self.commit_derived_result(
                expected_revision,
                "analysis.mesh_study",
                request,
                |project| {
                    record_linear_analysis(project, name, payload, &translation.sources)
                        .map_err(invalid_input)
                },
            )?;
            report.record_id = Some(id);
            report.recorded_revision = Some(after.revision);
        } else {
            report.record_note = Some("Sessão sem escopo de modelo: o estudo não foi registrado no grafo de dependências.".into());
        }
        self.store_last_study(&report);
        Ok(report)
    }

    /// Último estudo de malha desta sessão e se ainda está atual.
    pub fn last_mesh_study(&self) -> Result<Option<(MeshStudyReport, bool)>, AppError> {
        self.grant.check_scope(AccessScope::Read)?;
        self.grant.check_scope(AccessScope::Calculation)?;
        let Some(report) = self
            .last_study
            .lock()
            .map_err(|_| AppError::InvalidInput("Estado do estudo indisponível.".into()))?
            .clone()
        else {
            return Ok(None);
        };
        let project = self.read()?;
        if project.id != report.project_id {
            return Ok(None);
        }
        let current = match report.record_id {
            Some(id) => project
                .dependencies
                .results
                .iter()
                .find(|trace| trace.id == id)
                .is_some_and(|trace| {
                    trace.state == prumo_domain::dependencies::ResultState::Current
                }),
            None => {
                model_snapshot(&project).map_err(invalid_input)?.sha256 == report.snapshot_sha256
            }
        };
        Ok(Some((report, current)))
    }

    fn store_last_study(&self, report: &MeshStudyReport) {
        if let Ok(mut last) = self.last_study.lock() {
            *last = Some(report.clone());
        }
    }
}

#[cfg(test)]
mod section_link_tests {
    use super::*;

    fn circle(r: f64) -> Footprint {
        let corners: Vec<[f64; 2]> = (0..CIRCLE_VERTICES)
            .map(|k| {
                let t = std::f64::consts::TAU * k as f64 / CIRCLE_VERTICES as f64;
                [r * t.cos(), r * t.sin()]
            })
            .collect();
        Footprint {
            section_id: Uuid::nil(),
            shape: "circle",
            corners,
            centre: [0.0, 0.0],
            axes: [[1.0, 0.0], [0.0, 1.0]],
            half: [r, r],
            radius: Some(r),
        }
    }

    /// Revisão: o círculo era um polígono na malha e um círculo verdadeiro na
    /// pertinência. Agora os dois usam o mesmo polígono inscrito.
    #[test]
    fn circle_membership_uses_the_same_polygon_as_the_mesh() {
        let r = 0.3;
        let f = circle(r);
        let half = std::f64::consts::PI / CIRCLE_VERTICES as f64;
        let apothem = r * half.cos();
        // Entre o polígono e o círculo, no meio de uma aresta: fora.
        let between = 0.5 * (apothem + r);
        assert!(!f.contains([between * half.cos(), between * half.sin()]));
        // Logo dentro do apótema: dentro. Vértices: dentro.
        let inner = 0.999 * apothem;
        assert!(f.contains([inner * half.cos(), inner * half.sin()]));
        assert!(f.corners.iter().all(|p| f.contains(*p)));
        // Orientação inversa dos vértices não muda a resposta.
        let mut reversed = circle(r);
        reversed.corners.reverse();
        assert!(!reversed.contains([between * half.cos(), between * half.sin()]));
        assert!(reversed.contains([inner * half.cos(), inner * half.sin()]));
    }

    /// Revisão: a estação era escolhida pela posição do nó na lista; agora pela
    /// abscissa ao longo da linha analítica (mesmo resultado com pontos
    /// uniformes, diferente com pontos não uniformes).
    #[test]
    fn station_fraction_follows_the_abscissa_not_the_node_index() {
        let point = |z: f64| prumo_domain::units::Point3::try_from([0.0, 0.0, z]).unwrap();
        let points = [point(0.0), point(1.0), point(10.0)];
        assert!((node_fraction(&points, 1) - 0.1).abs() < 1e-12);
        assert!((node_fraction(&points, 2) - 1.0).abs() < 1e-12);
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let input = |variation: &str,
                     sections: serde_json::Value|
         -> prumo_domain::framing::FramingInput {
            let p = |z: f64| serde_json::json!({"point":"coordinates","position":{"values":[0,0,z],"unit":"metre"}});
            serde_json::from_value(serde_json::json!({"name":"P","kind":"column",
                "path":{"kind":"straight","start":p(0.0),"end":p(10.0)},"material_id":Uuid::nil(),
                "sections":sections,"variation":variation,"alignment":"centroid",
                "eccentricity":{"values":[0,0,0],"unit":"metre"},"roll_degrees":0,"connections":[null,null]}))
            .unwrap()
        };
        let stepped = input(
            "stepped",
            serde_json::json!([{"fraction":0,"section_id":a},{"fraction":0.6,"section_id":b}]),
        );
        // Abscissa 0,1 pertence ao trecho da seção A; pelo índice (1 de 3 nós,
        // 0,5) a estação mais próxima seria a de B.
        assert_eq!(section_at(&stepped, 0.1).unwrap(), a);
        assert_eq!(section_at(&stepped, 1.0).unwrap(), b);
        // Degrau exatamente num nó interno: recusado.
        assert_eq!(
            section_at(&stepped, 0.6).unwrap_err().0,
            "section_link_section_change"
        );
        // Trecho de seção variável linear: recusado; nas estações, aceito.
        let linear = input(
            "linear",
            serde_json::json!([{"fraction":0,"section_id":a},{"fraction":1,"section_id":b}]),
        );
        assert_eq!(
            section_at(&linear, 0.5).unwrap_err().0,
            "section_link_section_change"
        );
        assert_eq!(section_at(&linear, 1.0).unwrap(), b);
        assert_eq!(section_at(&linear, 0.0).unwrap(), a);
    }
}
