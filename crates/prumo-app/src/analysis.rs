//! PRU-021/PRU-022/PRU-024: análise estática linear de pórticos e treliças,
//! com vínculos multiponto, diafragmas e condensação de subsistemas.
//!
//! O projeto é lido numa revisão, traduzido para o contrato SI do motor
//! (`prumo-solver`) e calculado num processo isolado. Vínculos rígidos,
//! equações de vínculo e diafragmas do domínio viram restrições exatas do
//! motor. A tradução recusa, com diagnóstico localizado, tudo o que o motor
//! linear não representa: regiões de superfície (PRU-023), apoios unilaterais e
//! barras não lineares (PRU-026), seções excêntricas ou com eixos não
//! principais. Nenhuma rigidez é acrescentada para obter solução.
//!
//! A análise não altera o modelo. Com escopo de modelo, um resumo do resultado
//! é registrado no grafo de dependências, ligado às fontes usadas; qualquer
//! alteração posterior dessas fontes torna o registro obsoleto.
use crate::{AccessMode, AccessScope, AppError, ProjectService, invalid_input};
use prumo_domain::Project;
use prumo_domain::canonical::{hash_bytes, model_snapshot};
use prumo_domain::catalogue::{
    CatalogPayload, ProjectCatalogue, SectionShape, analyse_section, project_catalogue,
};
use prumo_domain::dependencies::{
    InspectionPayload, ResultState, SourceKey, SourceKind, record_linear_analysis,
};
use prumo_domain::framing::{self, FramingRecord, MemberBehavior, SectionVariation};
use prumo_domain::mechanics::{self, ContactSense, MemberEnd, RestraintFrame, Severity};
use prumo_domain::model::force_and_couple_in_engineering;
use prumo_solver as solver;
use prumo_solver::process::{WorkerError, WorkerLimits, installed_worker, run_worker};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

/// Identificador do único caso de carga produzido pela tradução atual: a soma
/// das ações nodais do modelo. Combinações pertencem a issues posteriores.
pub const ACTIONS_CASE_ID: &str = "acoes";
pub const DEFAULT_VARIABLE_SUBDIVISIONS: u32 = 16;
/// Tolerância relativa de forma: abaixo dela o produto de inércia e o centroide
/// são tratados como nulos (arredondamento da integração poligonal).
const SECTION_SHAPE_TOLERANCE: f64 = 1.0e-9;
/// Critério de triagem adotado pelo Prumo para o diafragma rígido (não é item
/// normativo): deformação da laje no plano até 10% do deslocamento lateral.
pub const DEFAULT_DIAPHRAGM_MAX_DEFORMATION_RATIO: f64 = 0.1;
/// Critério de triagem adotado pelo Prumo: aberturas até 30% da área da laje.
pub const DEFAULT_DIAPHRAGM_MAX_OPENING_RATIO: f64 = 0.3;

/// Subsistema a condensar (superelemento): nós analíticos internos.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SubstructureRequest {
    pub name: String,
    pub node_ids: Vec<Uuid>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LinearAnalysisOptions {
    #[serde(default = "default_formulation")]
    pub formulation: solver::Formulation,
    /// Justificativa registrada para Euler-Bernoulli fora do domínio de esbeltez.
    #[serde(default)]
    pub formulation_justification: Option<String>,
    /// Subelementos de uma barra de seção variável (estudo de convergência).
    #[serde(default = "default_subdivisions")]
    pub variable_section_subdivisions: u32,
    /// Malha das superfícies analíticas (PRU-023).
    #[serde(default)]
    pub surfaces: crate::shells::SurfaceMeshOptions,
    /// Limite da razão entre a deformação da laje no plano e o deslocamento
    /// lateral para aceitar o diafragma rígido sem aviso (PRU-024).
    #[serde(default = "default_deformation_ratio")]
    pub diaphragm_max_deformation_ratio: f64,
    /// Limite da fração de aberturas da laje para o diafragma rígido.
    #[serde(default = "default_opening_ratio")]
    pub diaphragm_max_opening_ratio: f64,
    /// Subsistemas condensados na solução, com recuperação dos internos.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub substructures: Vec<SubstructureRequest>,
    /// Segunda ordem geométrica, flambagem elástica e imperfeições (PRU-026).
    /// Ausente: análise linear de primeira ordem, que recusa contato e
    /// barras dependentes do estado.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub second_order: Option<solver::NonlinearSettings>,
    /// Barras tratadas como tirante, escora ou cabo protendido só nesta
    /// análise, com justificativa. Somam-se às gravadas no modelo
    /// (`put_one_way_member`); a mesma barra não pode estar nas duas.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub member_states: Vec<MemberStateHypothesis>,
    /// Modos próprios, massas e participação modal (PRU-028). Ausente: sem
    /// análise modal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modal: Option<ModalOptions>,
    /// Espectro de resposta e histórico no tempo sobre os modos (PRU-029).
    /// Exige `modal`; os nós acompanhados são os identificadores do modelo e o
    /// caso de carga aceito é `acoes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic: Option<solver::DynamicSettings>,
    /// Ações transferidas aos elementos (PRU-025). Vazio: só ações nodais.
    #[serde(
        default,
        skip_serializing_if = "crate::loads::LoadModelOptions::is_empty"
    )]
    pub loads: crate::loads::LoadModelOptions,
}

/// Limite de massas nodais adicionais por análise (o mesmo do esquema MCP).
pub const MAX_MODAL_NODAL_MASSES: usize = 10_000;
pub const DEFAULT_MODAL_SEGMENTS: u32 = 4;
pub const DEFAULT_MODAL_ITERATIONS: u32 = 300;

/// Pedido de análise modal no serviço comum (interface, CLI e MCP).
///
/// Origens de massa, todas declaradas e somadas uma única vez:
/// - `material_density`: massa própria = peso próprio da PRU-025 / g (mesmas
///   barras e superfícies, mesmas deduções de sobreposição, trechos rígidos
///   excluídos), num único caso de natureza peso próprio;
/// - `nodal_masses`: massas concentradas com fonte e justificativa;
/// - `actions_as_mass`: as ações nodais do modelo (caso `acoes`) convertidas
///   em massa m = fator · W / g, com natureza e fator declarados.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModalOptions {
    pub modes: u32,
    pub mass_matrix: solver::MassMatrixKind,
    #[serde(default = "default_modal_segments")]
    pub segments_per_member: u32,
    #[serde(default = "default_modal_iterations")]
    pub max_iterations: u32,
    #[serde(default = "default_true")]
    pub material_density: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodal_masses: Vec<ModalNodalMass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actions_as_mass: Option<ActionsAsMass>,
    /// Critério de participação registrado pelo usuário (o Prumo não fornece
    /// valor normativo).
    pub participation: solver::ParticipationCriterion,
}

/// Massa concentrada num nó analítico, nos eixos de engenharia.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModalNodalMass {
    pub node_id: Uuid,
    /// kg em X, Y e Z.
    pub translational_kg: [f64; 3],
    /// kg·m² em torno de X, Y e Z.
    #[serde(default)]
    pub rotational_kg_m2: [f64; 3],
    pub origin: solver::ValueOrigin,
}

/// Ações nodais do modelo convertidas em massa.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActionsAsMass {
    pub nature: solver::LoadMassNature,
    /// 1 para peso próprio e permanente; em (0, 1] para variável, declarado
    /// pelo usuário com a fonte (pendência normativa registrada).
    pub factor: f64,
    pub origin: solver::ValueOrigin,
    /// Declaração explícita de que o caso `acoes` não contém peso próprio;
    /// exigida para ações permanentes junto com a massa própria.
    #[serde(default)]
    pub excludes_self_weight: bool,
}

const fn default_modal_segments() -> u32 {
    DEFAULT_MODAL_SEGMENTS
}

const fn default_modal_iterations() -> u32 {
    DEFAULT_MODAL_ITERATIONS
}

const fn default_true() -> bool {
    true
}

const fn default_formulation() -> solver::Formulation {
    solver::Formulation::EulerBernoulli
}

const fn default_deformation_ratio() -> f64 {
    DEFAULT_DIAPHRAGM_MAX_DEFORMATION_RATIO
}

const fn default_opening_ratio() -> f64 {
    DEFAULT_DIAPHRAGM_MAX_OPENING_RATIO
}

/// Limite de hipóteses de comportamento por análise.
pub const MAX_MEMBER_STATES: usize = 10_000;

/// Comportamento dependente do estado atribuído a uma barra numa análise.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MemberStateHypothesis {
    pub member_id: Uuid,
    pub behavior: MemberStateBehavior,
    /// Por que a barra só trabalha num sentido (obrigatória).
    pub justification: String,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
/// Externamente etiquetado (`"tension_only"` ou `{"cable":{"pretension_n":...}}`):
/// com `arbitrary_precision`, enums etiquetados internamente não aceitam f64.
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum MemberStateBehavior {
    /// Tirante: sem rigidez em compressão.
    TensionOnly,
    /// Escora: sem rigidez em tração.
    CompressionOnly,
    /// Cabo reto com protensão inicial (N, tração positiva).
    Cable { pretension_n: f64 },
}

const fn default_subdivisions() -> u32 {
    DEFAULT_VARIABLE_SUBDIVISIONS
}

impl Default for LinearAnalysisOptions {
    fn default() -> Self {
        Self {
            formulation: solver::Formulation::EulerBernoulli,
            formulation_justification: None,
            variable_section_subdivisions: DEFAULT_VARIABLE_SUBDIVISIONS,
            diaphragm_max_deformation_ratio: DEFAULT_DIAPHRAGM_MAX_DEFORMATION_RATIO,
            diaphragm_max_opening_ratio: DEFAULT_DIAPHRAGM_MAX_OPENING_RATIO,
            substructures: Vec::new(),
            surfaces: crate::shells::SurfaceMeshOptions::default(),
            second_order: None,
            member_states: Vec::new(),
            modal: None,
            dynamic: None,
            loads: crate::loads::LoadModelOptions::default(),
        }
    }
}

/// Motivo pelo qual o modelo não pôde ser traduzido para o motor linear.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TranslationIssue {
    pub code: String,
    pub message: String,
    pub entity_ids: Vec<Uuid>,
}

#[derive(Clone, Debug)]
pub struct Translation {
    pub input: solver::AnalysisInput,
    pub sources: BTreeSet<SourceKey>,
    /// Recusas da tradução. Se não estiver vazia, o motor não é executado.
    pub issues: Vec<TranslationIssue>,
    /// Malhas geradas para as superfícies analíticas.
    pub surfaces: Vec<crate::shells::SurfaceMeshSummary>,
    /// Avisos que não impedem o cálculo (por exemplo, nó de barra sobre uma
    /// casca sem ligação declarada).
    pub warnings: Vec<TranslationIssue>,
    /// Ações distribuídas e a sua origem (PRU-025).
    pub(crate) loads: Option<crate::loads::LoadPlan>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LinearAnalysisReport {
    pub project_id: Uuid,
    pub project_revision: u64,
    pub snapshot_sha256: String,
    pub options: LinearAnalysisOptions,
    /// `refused_by_translation` ou o estado do motor (`solved`, `singular_mechanism`...).
    pub status: String,
    pub translation_issues: Vec<TranslationIssue>,
    /// Malhas das superfícies analíticas usadas no cálculo.
    #[serde(default)]
    pub surfaces: Vec<crate::shells::SurfaceMeshSummary>,
    pub result: Option<solver::AnalysisResult>,
    pub result_sha256: Option<String>,
    /// Registro no grafo de dependências, quando a sessão tem escopo de modelo.
    pub record_id: Option<Uuid>,
    pub recorded_revision: Option<u64>,
    pub record_note: Option<String>,
    /// Avisos da tradução que não impedem o cálculo (PRU-025).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub translation_warnings: Vec<TranslationIssue>,
    /// Livro de balanço de cargas (PRU-025).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_balance: Option<crate::ledger::LoadBalanceReport>,
    /// Sempre falso: análise linear não libera dimensionamento nem emissão.
    pub engineering_release: bool,
}

/// Livro de balanço com o estado do cálculo de origem.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LastLoadBalance {
    pub ledger: crate::ledger::LoadBalanceReport,
    /// Estado do motor no cálculo de origem.
    pub status: String,
    /// Falso quando o modelo mudou depois do cálculo: o livro não vale mais.
    pub current: bool,
    pub project_revision: u64,
    pub analysed_revision: u64,
    pub result_sha256: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LastLinearAnalysis {
    pub report: LinearAnalysisReport,
    /// Falso quando o modelo, o material, a seção, um apoio ou uma ação usados
    /// mudaram depois do cálculo.
    pub current: bool,
    pub project_revision: u64,
}

pub(crate) fn issue(code: &str, message: impl Into<String>, ids: &[Uuid]) -> TranslationIssue {
    TranslationIssue {
        code: code.into(),
        message: message.into(),
        entity_ids: ids.to_vec(),
    }
}

pub(crate) fn status_name(status: solver::AnalysisStatus) -> String {
    serde_json::to_value(status)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".into())
}

struct MemberSource<'a> {
    object_id: Uuid,
    record: &'a FramingRecord,
}

/// Traduz o projeto lido (imutável) para o contrato do motor.
pub fn translate(
    project: &Project,
    options: &LinearAnalysisOptions,
) -> Result<Translation, AppError> {
    translate_with_cancel(project, options, &AtomicBool::new(false))
}

/// Limites do pedido de análise, os mesmos publicados no esquema MCP e
/// conferidos aqui, no serviço comum, para interface, CLI e MCP.
pub const MAX_SUBSTRUCTURES: usize = 64;
pub const MAX_SUBSTRUCTURE_NODES: usize = 50_000;
pub const MAX_SUBSTRUCTURE_NAME_CHARACTERS: usize = 128;
pub const MAX_JUSTIFICATION_CHARACTERS: usize = 2_000;

fn validate_request_limits(options: &LinearAnalysisOptions, issues: &mut Vec<TranslationIssue>) {
    if options
        .formulation_justification
        .as_ref()
        .is_some_and(|text| text.chars().count() > MAX_JUSTIFICATION_CHARACTERS)
    {
        issues.push(issue(
            "invalid_justification",
            format!("A justificativa da formulação tem mais de {MAX_JUSTIFICATION_CHARACTERS} caracteres."),
            &[],
        ));
    }
    if options.substructures.len() > MAX_SUBSTRUCTURES {
        issues.push(issue(
            "too_many_substructures",
            format!(
                "{} subsistemas pedidos; o limite é {MAX_SUBSTRUCTURES}.",
                options.substructures.len()
            ),
            &[],
        ));
    }
    for request in &options.substructures {
        let name = request.name.trim();
        if name.is_empty()
            || request.name.chars().count() > MAX_SUBSTRUCTURE_NAME_CHARACTERS
            || request.name.chars().any(char::is_control)
        {
            issues.push(issue(
                "invalid_substructure",
                format!("Nome de subsistema vazio, com controle ou acima de {MAX_SUBSTRUCTURE_NAME_CHARACTERS} caracteres."),
                &[],
            ));
        }
        if request.node_ids.is_empty() || request.node_ids.len() > MAX_SUBSTRUCTURE_NODES {
            issues.push(issue(
                "invalid_substructure",
                format!(
                    "Subsistema '{}': informe de 1 a {MAX_SUBSTRUCTURE_NODES} nós internos ({} informados).",
                    request.name,
                    request.node_ids.len()
                ),
                &[],
            ));
        }
    }
}

/// Como [`translate`], consultando o cancelamento durante a geração de malha
/// e a tradução das cargas.
pub fn translate_with_cancel(
    project: &Project,
    options: &LinearAnalysisOptions,
    cancel: &AtomicBool,
) -> Result<Translation, AppError> {
    translate_with_resolved_loads(project, options, Vec::new(), cancel)
}

/// Ponto de entrada para ações já resolvidas por quem chama (contrato da
/// PRU-031): cada [`crate::loads::ResolvedLoad`] traz a resultante declarada
/// e as cargas do motor; passa pela mesma conferência declarada contra
/// distribuída ([`crate::loads::DISTRIBUTION_TOLERANCE`]), pelos casos por
/// identificador e pelo livro, junto com as ações nodais do modelo e as do
/// pedido.
pub fn translate_with_resolved_loads(
    project: &Project,
    options: &LinearAnalysisOptions,
    extra: Vec<crate::loads::ResolvedLoad>,
    cancel: &AtomicBool,
) -> Result<Translation, AppError> {
    let mut translation = translate_base(project, options, extra, cancel)?;
    // PRU-027: a análise linear não usa as hipóteses não lineares, mas não
    // pode ignorar em silêncio uma mola que é o único vínculo de um grau.
    let state = mechanics::state(project).map_err(invalid_input)?;
    for spring in &state.nonlinear_springs {
        translation.issues.push(issue(
            "nonlinear_spring_requires_nonlinear_analysis",
            format!(
                "A mola não linear '{}' é o vínculo do grau {} do nó; a análise linear não a representa. Use a análise não linear ou retire a mola.",
                spring.spec.name,
                spring.spec.dof.label()
            ),
            &[spring.id, spring.spec.node_id],
        ));
    }
    Ok(translation)
}

/// Tradução comum às análises linear e não linear. As fontes não incluem as
/// hipóteses não lineares: mudar uma lei não torna obsoleta a análise linear.
pub(crate) fn translate_base(
    project: &Project,
    options: &LinearAnalysisOptions,
    extra: Vec<crate::loads::ResolvedLoad>,
    cancel: &AtomicBool,
) -> Result<Translation, AppError> {
    translate_with_cases(project, options, extra, None, cancel)
}

/// `nodal_cases` diz em que caso entra cada ação nodal do modelo (PRU-031);
/// sem ele todas formam o caso `acoes`.
pub(crate) fn translate_with_cases(
    project: &Project,
    options: &LinearAnalysisOptions,
    extra: Vec<crate::loads::ResolvedLoad>,
    nodal_cases: Option<&BTreeMap<Uuid, String>>,
    cancel: &AtomicBool,
) -> Result<Translation, AppError> {
    let mut issues = Vec::new();
    let mut sources = BTreeSet::new();
    let key = |kind, id| SourceKey { kind, id };
    sources.insert(key(SourceKind::Membership, project.id));
    sources.insert(key(SourceKind::Coordinates, project.id));

    if options.variable_section_subdivisions == 0 || options.variable_section_subdivisions > 1_000 {
        issues.push(issue(
            "invalid_subdivisions",
            "Informe de 1 a 1000 subelementos para barras de seção variável.",
            &[],
        ));
    }
    validate_request_limits(options, &mut issues);
    let _ = crate::shells::validate_options(&options.surfaces, &mut issues);
    let member_states = member_state_map(project, options, &mut issues);
    let surface_translation = crate::shells::translate_surfaces(
        project,
        options,
        options
            .surfaces
            .refinement_level
            .min(crate::shells::MAX_REFINEMENT_LEVEL),
        &mut sources,
        &mut issues,
        cancel,
    )?;
    let state = mechanics::state(project).map_err(invalid_input)?;
    let mut coupling = translate_coupling(project, &state, options, &mut sources, &mut issues)?;
    let report = mechanics::analyse(project).map_err(invalid_input)?;
    for diagnostic in report
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
    {
        issues.push(issue(
            &format!("mechanics_{}", diagnostic.code),
            diagnostic.message.clone(),
            &diagnostic.entity_ids,
        ));
    }
    let nonlinear_ids = prumo_domain::nonlinear::ids(&state);
    for id in mechanics::active_values(project)
        .map_err(invalid_input)?
        .into_keys()
        .filter(|id| !nonlinear_ids.contains(id))
    {
        sources.insert(key(SourceKind::MechanicalHypothesis, id));
    }

    let mut nodes: Vec<solver::Node> = project
        .model
        .analytical_nodes
        .iter()
        .map(|node| {
            sources.insert(key(SourceKind::AnalyticalNode, node.id));
            solver::Node {
                id: node.id.to_string(),
                position_m: node.position_m.as_array(),
            }
        })
        .collect();
    let positions: BTreeMap<Uuid, [f64; 3]> = project
        .model
        .analytical_nodes
        .iter()
        .map(|node| (node.id, node.position_m.as_array()))
        .collect();

    let records = project
        .objects
        .iter()
        .map(|object| Ok((object.id, framing::metadata(object)?)))
        .collect::<Result<Vec<_>, prumo_domain::DomainError>>()
        .map_err(invalid_input)?;
    let mut owners: BTreeMap<Uuid, MemberSource<'_>> = BTreeMap::new();
    for (object_id, record) in &records {
        if let Some(record) = record {
            for member_id in &record.member_ids {
                owners.insert(
                    *member_id,
                    MemberSource {
                        object_id: *object_id,
                        record,
                    },
                );
            }
        }
    }
    let catalogue = project_catalogue(project).map_err(invalid_input)?;
    let mut members = Vec::new();
    for member in &project.model.analytical_members {
        sources.insert(key(SourceKind::AnalyticalMember, member.id));
        let Some(owner) = owners.get(&member.id) else {
            issues.push(issue(
                "member_without_framing",
                format!(
                    "A barra '{}' não tem material e seção definidos pelo enquadramento; a análise não presume propriedades.",
                    member.name
                ),
                &[member.id],
            ));
            continue;
        };
        sources.insert(key(SourceKind::Physical, owner.object_id));
        let record = owner.record;
        let input = &record.input;
        let Some(material) = project
            .model
            .materials
            .iter()
            .find(|material| material.id == input.material_id)
        else {
            issues.push(issue(
                "unknown_material",
                format!("A barra '{}' cita um material inexistente.", member.name),
                &[member.id, input.material_id],
            ));
            continue;
        };
        sources.insert(key(SourceKind::Material, material.id));
        let eccentricity = input.eccentricity.to_si().map_err(invalid_input)?;
        if eccentricity.as_array().iter().any(|value| *value != 0.0) {
            issues.push(issue(
                "eccentric_member",
                format!(
                    "A barra '{}' tem excentricidade entre a linha analítica e o centroide; registre offsets rígidos explícitos em vez de presumir a transferência.",
                    member.name
                ),
                &[member.id, owner.object_id],
            ));
            continue;
        }
        let behavior = record.behavior;
        let check_centroid = input.alignment == framing::SectionAlignment::SectionOrigin;
        let mut station_properties = Vec::new();
        let mut failed = false;
        for station in &input.sections {
            sources.insert(key(SourceKind::CatalogEntry, station.section_id));
            match section_properties(
                &catalogue,
                station.section_id,
                options.formulation,
                check_centroid,
            ) {
                Ok(properties) => station_properties.push((station.fraction, properties)),
                Err((code, message)) => {
                    issues.push(issue(
                        code,
                        format!("Barra '{}': {message}", member.name),
                        &[member.id, station.section_id],
                    ));
                    failed = true;
                }
            }
        }
        if failed || station_properties.is_empty() {
            if station_properties.is_empty() && !failed {
                issues.push(issue(
                    "missing_section",
                    format!("A barra '{}' não tem seção.", member.name),
                    &[member.id],
                ));
            }
            continue;
        }
        let uniform = station_properties
            .windows(2)
            .all(|pair| pair[0].1 == pair[1].1);
        let section = if input.variation == SectionVariation::Constant || uniform {
            solver::SectionDefinition::Constant {
                properties: station_properties[0].1,
            }
        } else if record.member_ids.len() == 1 {
            solver::SectionDefinition::Variable {
                stations: station_properties
                    .iter()
                    .map(|(fraction, properties)| solver::SectionStation {
                        fraction: *fraction,
                        properties: *properties,
                    })
                    .collect(),
                interpolation: if input.variation == SectionVariation::Linear {
                    solver::Interpolation::Linear
                } else {
                    solver::Interpolation::Stepped
                },
                subdivisions: options.variable_section_subdivisions,
            }
        } else {
            issues.push(issue(
                "variable_section_on_split_member",
                format!(
                    "A barra '{}' tem seção variável distribuída por vários trechos analíticos; a repartição das estações por trecho ainda não é suportada.",
                    member.name
                ),
                &[member.id, owner.object_id],
            ));
            continue;
        };
        let mut releases = [[solver::EndCondition::Continuous; 6]; 2];
        for release in state
            .releases
            .iter()
            .filter(|release| release.spec.member_id == member.id)
        {
            let end = usize::from(release.spec.end == MemberEnd::End);
            for (dof, condition) in release.spec.conditions.iter().enumerate() {
                releases[end][dof] = match condition {
                    mechanics::EndCondition::Continuous {} => solver::EndCondition::Continuous,
                    mechanics::EndCondition::Released {} => solver::EndCondition::Released,
                    mechanics::EndCondition::Spring { stiffness } => solver::EndCondition::Spring {
                        stiffness_si: stiffness.si(),
                    },
                };
            }
        }
        let mut offsets_m = [[0.0; 3]; 2];
        if let Some(offset) = state
            .offsets
            .iter()
            .find(|offset| offset.member_id == member.id)
        {
            offsets_m = [offset.start_m.as_array(), offset.end_m.as_array()];
        }
        let (Some(start), Some(end)) = (
            positions.get(&member.start_node_id),
            positions.get(&member.end_node_id),
        ) else {
            issues.push(issue(
                "unknown_node",
                format!("A barra '{}' cita nó inexistente.", member.name),
                &[member.id],
            ));
            continue;
        };
        let Some(local_y) = flexible_local_y(*start, *end, offsets_m, member.local_y) else {
            issues.push(issue(
                "invalid_local_axis",
                format!(
                    "O eixo local y da barra '{}' é paralelo ao trecho flexível definido pelos offsets.",
                    member.name
                ),
                &[member.id],
            ));
            continue;
        };
        let elastic = material.elastic_modulus.si();
        members.push(solver::Member {
            id: member.id.to_string(),
            start_node: member.start_node_id.to_string(),
            end_node: member.end_node_id.to_string(),
            local_y,
            behavior: match (member_states.get(&member.id), behavior) {
                (Some(MemberStateBehavior::TensionOnly), _) => solver::MemberBehavior::TensionOnly,
                (Some(MemberStateBehavior::CompressionOnly), _) => {
                    solver::MemberBehavior::CompressionOnly
                }
                (Some(MemberStateBehavior::Cable { pretension_n }), _) => {
                    solver::MemberBehavior::Cable {
                        pretension_n: *pretension_n,
                    }
                }
                (None, MemberBehavior::Frame) => solver::MemberBehavior::Frame,
                (None, MemberBehavior::AxialOnly) => solver::MemberBehavior::Truss,
            },
            formulation: options.formulation,
            formulation_justification: options.formulation_justification.clone(),
            torsion: solver::TorsionModel::SaintVenant,
            material: solver::MaterialProperties {
                elastic_modulus_pa: elastic,
                shear_modulus_pa: elastic / (2.0 * (1.0 + material.poisson_ratio)),
                thermal_expansion_per_k: None,
            },
            section,
            releases,
            offsets_m,
        });
    }

    let mut supports = Vec::new();
    for support in &state.supports {
        let conditions = support.spec.conditions.map(|condition| match condition {
            mechanics::SupportCondition::Free {} => solver::SupportCondition::Free,
            mechanics::SupportCondition::Fixed {} => solver::SupportCondition::Fixed,
            mechanics::SupportCondition::Spring { stiffness } => solver::SupportCondition::Spring {
                stiffness_si: stiffness.si(),
            },
            mechanics::SupportCondition::Unilateral { prevents, .. } => {
                solver::SupportCondition::Unilateral {
                    prevents_positive: prevents == ContactSense::Positive,
                }
            }
        });
        if options.second_order.is_none()
            && conditions
                .iter()
                .any(|condition| matches!(condition, solver::SupportCondition::Unilateral { .. }))
        {
            issues.push(issue(
                "unilateral_requires_pru_026",
                format!(
                    "O apoio '{}' é unilateral; contato exige a análise de segunda ordem (opção second_order).",
                    support.spec.name
                ),
                &[support.id],
            ));
        }
        supports.push(solver::Support {
            node: support.spec.node_id.to_string(),
            axes: match support.spec.frame {
                RestraintFrame::Engineering {} => None,
                RestraintFrame::Rotated { rows } => Some(rows),
            },
            conditions,
        });
    }

    // Ações nodais do modelo: entram como ações resolvidas, pelo mesmo
    // caminho de conferência e do livro que as ações do pedido (PRU-025).
    let positions: BTreeMap<String, [f64; 3]> =
        nodes.iter().map(|n| (n.id.clone(), n.position_m)).collect();
    let mut resolved = Vec::new();
    for action in &project.model.actions {
        sources.insert(key(SourceKind::Action, action.id));
        let (force_n, moment_nm) =
            force_and_couple_in_engineering(project, action).map_err(invalid_input)?;
        let case = match nodal_cases {
            None => ACTIONS_CASE_ID,
            Some(cases) => match cases.get(&action.id) {
                Some(case) => case.as_str(),
                None => continue,
            },
        };
        let node = action.application_node_id.to_string();
        let p = positions.get(&node).copied().unwrap_or([0.0; 3]);
        let mut record = crate::loads::new_record(
            action.id.to_string(),
            case,
            "acao_nodal",
            action.name.clone(),
            "no",
            Some(action.application_node_id),
        );
        record.source_ids = vec![action.id];
        record.declared_force_n = force_n;
        record.declared_moment_nm = [
            p[1] * force_n[2] - p[2] * force_n[1] + moment_nm[0],
            p[2] * force_n[0] - p[0] * force_n[2] + moment_nm[1],
            p[0] * force_n[1] - p[1] * force_n[0] + moment_nm[2],
        ];
        resolved.push(crate::loads::ResolvedLoad {
            record,
            loads: vec![(
                solver::Load::Nodal {
                    node: node.clone(),
                    force_n,
                    moment_nm,
                },
                crate::loads::Target::Node(node),
            )],
        });
    }
    resolved.extend(extra);
    nodes.extend(surface_translation.nodes);
    coupling.rigid_links.extend(surface_translation.links);
    let settings = solver::SolverSettings {
        shell_drilling_factor: options.surfaces.drilling_factor,
        shell_singular_radius_m: surface_translation.singular_radius_m,
        nonlinear: options.second_order.clone(),
        ..Default::default()
    };
    let mut input = solver::AnalysisInput {
        schema_version: solver::SCHEMA_VERSION,
        units: solver::UNITS.into(),
        label: format!("{}@{}", project.id, project.revision),
        nodes,
        members,
        supports,
        load_cases: match nodal_cases {
            None => vec![solver::LoadCase {
                id: ACTIONS_CASE_ID.into(),
                loads: Vec::new(),
            }],
            Some(_) => Vec::new(),
        },
        settings,
        shells: surface_translation.shells,
        coupling,
        physical: None,
    };
    // PRU-025 com PRU-026: o rastreio isola uma ação num caso próprio e o
    // livro segue o caminho linear das forças; em segunda ordem o caso
    // isolado não se superpõe ao total. Recusa explícita.
    if options.second_order.is_some() && !options.loads.trace.is_empty() {
        issues.push(issue(
            "load_trace_requires_linear_analysis",
            "O rastreio de ações (trace) só é calculado na análise linear; retire o rastreio ou a opção second_order.",
            &[],
        ));
    }
    // PRU-028: a massa própria é o peso próprio da PRU-025 (mesmas barras e
    // superfícies, mesmas deduções, trechos rígidos excluídos), num único
    // caso convertido em massa com natureza do próprio registro.
    let mut load_options = options.loads.clone();
    if let Some(modal) = &options.modal {
        modal_request_checks(project, options, modal, &mut issues);
        if modal.material_density && load_options.self_weight.is_none() {
            load_options.self_weight = Some(crate::loads::SelfWeightOptions::default());
        }
    }
    let plan = crate::loads::translate_loads(
        project,
        &load_options,
        resolved,
        &mut input,
        &surface_translation.meshes,
        &mut sources,
        &mut issues,
        cancel,
    )?;
    if options.dynamic.is_some() && options.modal.is_none() {
        issues.push(issue(
            "dynamic_requires_modes",
            "A resposta dinâmica usa os modos próprios: peça também a análise modal.",
            &[],
        ));
    }
    input.settings.dynamic = options.dynamic.clone();
    if let Some(modal) = &options.modal {
        let settings = modal_settings(project, modal, &mut issues);
        if modal.material_density {
            self_mass_closure(&input, &settings, &plan, &mut issues);
        }
        input.settings.modal = Some(settings);
    }
    Ok(Translation {
        input,
        sources,
        issues,
        surfaces: surface_translation.summaries,
        warnings: plan.warnings.clone(),
        loads: Some(plan),
    })
}

/// Identificador da fonte de massa própria no contrato do motor.
pub const SELF_MASS_SOURCE_ID: &str = "massa_propria";

/// Recusas do pedido modal que dependem do projeto e das demais opções,
/// antes de traduzir as cargas (PRU-028).
fn modal_request_checks(
    project: &Project,
    options: &LinearAnalysisOptions,
    modal: &ModalOptions,
    issues: &mut Vec<TranslationIssue>,
) {
    // Qualquer análise não linear: o mesmo código do motor.
    let unilateral = mechanics::state(project).ok().is_some_and(|state| {
        state.supports.iter().any(|s| {
            s.spec
                .conditions
                .iter()
                .any(|c| matches!(c, mechanics::SupportCondition::Unilateral { .. }))
        })
    });
    if options.second_order.is_some()
        || !options.member_states.is_empty()
        || !one_way_members(project).is_empty()
        || unilateral
    {
        issues.push(issue(
            "modal_nonlinear_analysis_present",
            "A análise modal parte da rigidez elástica linear e não é combinada com nenhuma análise não linear (segunda ordem, tirantes, escoras, cabos, apoios unilaterais ou não linearidade física). Pedido recusado em vez de ignorar uma das opções.",
            &[],
        ));
    }
    if let Some(sw) = &options.loads.self_weight {
        if modal.material_density {
            issues.push(issue(
                "modal_self_weight_twice",
                "A massa própria (material_density) já é o peso próprio da PRU-025, gerado com a gravidade em −Z; não informe também loads.self_weight, para que o peso próprio não seja contado duas vezes.",
                &[],
            ));
        }
        if sw.direction != [0.0, 0.0, -1.0] {
            issues.push(issue(
                "modal_gravity_direction_not_supported",
                "A análise modal converte peso em massa só com a gravidade em −Z; a direção informada para o peso próprio é recusada.",
                &[],
            ));
        }
    }
    if let Some(actions) = &modal.actions_as_mass
        && modal.material_density
    {
        match actions.nature {
            solver::LoadMassNature::SelfWeight => issues.push(issue(
                "self_weight_mass_duplicated",
                "As ações nodais declaradas como peso próprio duplicariam a massa própria pela densidade do material.",
                &[],
            )),
            solver::LoadMassNature::Permanent if !actions.excludes_self_weight => issues.push(issue(
                "actions_mass_may_contain_self_weight",
                "Ações permanentes convertidas em massa junto com a massa própria: declare excludes_self_weight (o caso não contém peso próprio) ou use a natureza variável; o rótulo do pedido não basta para afastar a contagem dupla.",
                &[],
            )),
            _ => {}
        }
    }
}

/// Fechamento Σ peso próprio declarado / g = massa própria do livro do
/// motor, conferido antes do cálculo com a tolerância da distribuição das
/// cargas (PRU-025).
fn self_mass_closure(
    input: &solver::AnalysisInput,
    settings: &solver::ModalSettings,
    plan: &crate::loads::LoadPlan,
    issues: &mut Vec<TranslationIssue>,
) {
    let declared: f64 = plan
        .records
        .iter()
        .filter(|r| r.case_id == crate::loads::DEFAULT_SELF_WEIGHT_CASE)
        .map(|r| -r.declared_force_n[2])
        .sum::<f64>()
        / solver::STANDARD_GRAVITY_M_PER_S2;
    let ledger = prumo_solver::mass::ledger(input, settings);
    let assembled = ledger
        .iter()
        .find(|r| r.id == SELF_MASS_SOURCE_ID)
        .map_or(0.0, |r| r.mass_kg[2]);
    if (declared - assembled).abs()
        > crate::loads::DISTRIBUTION_TOLERANCE * declared.abs().max(assembled.abs()).max(1.0)
    {
        issues.push(issue(
            "modal_self_mass_closure",
            format!("O peso próprio declarado dividido por g ({declared:.9e} kg) difere da massa própria convertida pelo motor ({assembled:.9e} kg); nada foi calculado."),
            &[],
        ));
    }
}

/// Origens de massa do pedido modal no contrato do motor, depois da
/// tradução das cargas. A conferência completa (origem, sinal, duplicidade,
/// pareamento das deduções, limites) é a do motor; aqui só se recusa o que
/// o motor não pode localizar (nó inexistente, limite de lista).
fn modal_settings(
    project: &Project,
    modal: &ModalOptions,
    issues: &mut Vec<TranslationIssue>,
) -> solver::ModalSettings {
    let mut mass = solver::MassModel::default();
    if modal.material_density {
        mass.load_cases.push(solver::LoadCaseMass {
            id: SELF_MASS_SOURCE_ID.into(),
            case: crate::loads::DEFAULT_SELF_WEIGHT_CASE.into(),
            nature: solver::LoadMassNature::SelfWeight,
            factor: 1.0,
            origin: solver::ValueOrigin {
                source: "Peso próprio da PRU-025: densidade dos materiais do projeto, deduções de sobreposição e trechos rígidos excluídos".into(),
                justification: "Massa própria = peso próprio / g, a mesma fonte do caso estático de peso próprio; natureza peso próprio pelo próprio registro de carga.".into(),
            },
        });
    }
    if modal.nodal_masses.len() > MAX_MODAL_NODAL_MASSES {
        issues.push(issue(
            "too_many_nodal_masses",
            format!("Informe no máximo {MAX_MODAL_NODAL_MASSES} massas nodais por análise."),
            &[],
        ));
    } else {
        for (k, nodal) in modal.nodal_masses.iter().enumerate() {
            if !project
                .model
                .analytical_nodes
                .iter()
                .any(|n| n.id == nodal.node_id)
            {
                issues.push(issue(
                    "unknown_mass_node",
                    "A massa nodal cita um nó analítico que não existe no projeto.",
                    &[nodal.node_id],
                ));
                continue;
            }
            mass.nodal.push(solver::NodalMass {
                id: format!("massa:{}", k + 1),
                node: nodal.node_id.to_string(),
                translational_kg: nodal.translational_kg,
                rotational_kg_m2: nodal.rotational_kg_m2,
                origin: nodal.origin.clone(),
            });
        }
    }
    if let Some(actions) = &modal.actions_as_mass {
        mass.load_cases.push(solver::LoadCaseMass {
            id: format!("acoes:{ACTIONS_CASE_ID}"),
            case: ACTIONS_CASE_ID.into(),
            nature: actions.nature,
            factor: actions.factor,
            origin: actions.origin.clone(),
        });
    }
    solver::ModalSettings {
        modes: modal.modes,
        mass_matrix: modal.mass_matrix,
        segments_per_member: modal.segments_per_member,
        max_iterations: modal.max_iterations,
        participation: modal.participation.clone(),
        mass,
    }
}

/// Tirantes, escoras e cabos gravados no modelo (PRU-022).
pub(crate) fn one_way_members(project: &Project) -> Vec<mechanics::OneWayMember> {
    mechanics::state(project)
        .map(|state| state.one_way_members)
        .unwrap_or_default()
}

/// Hipóteses de comportamento por barra, conferidas antes do cálculo.
fn member_state_map(
    project: &Project,
    options: &LinearAnalysisOptions,
    issues: &mut Vec<TranslationIssue>,
) -> BTreeMap<Uuid, MemberStateBehavior> {
    let mut map = BTreeMap::new();
    // As hipóteses do modelo já foram validadas pelo domínio.
    for item in one_way_members(project) {
        map.insert(
            item.spec.member_id,
            match item.spec.behavior {
                mechanics::OneWayBehavior::TensionOnly {} => MemberStateBehavior::TensionOnly,
                mechanics::OneWayBehavior::CompressionOnly {} => {
                    MemberStateBehavior::CompressionOnly
                }
                mechanics::OneWayBehavior::Cable { pretension_n } => {
                    MemberStateBehavior::Cable { pretension_n }
                }
            },
        );
    }
    if map.is_empty() && options.member_states.is_empty() {
        return map;
    }
    if map.len() + options.member_states.len() > MAX_MEMBER_STATES {
        issues.push(issue(
            "too_many_member_states",
            format!(
                "Informe no máximo {MAX_MEMBER_STATES} hipóteses de comportamento por análise, somadas as do modelo."
            ),
            &[],
        ));
        return map;
    }
    if options.second_order.is_none() {
        issues.push(issue(
            "member_state_requires_second_order",
            "Tirantes, escoras e cabos só são calculados com a opção second_order; a análise linear não os aceita.",
            &map.keys().copied().collect::<Vec<_>>(),
        ));
    }
    for hypothesis in &options.member_states {
        let id = hypothesis.member_id;
        if !project.model.analytical_members.iter().any(|m| m.id == id) {
            issues.push(issue(
                "unknown_member_state",
                "A hipótese de comportamento cita uma barra analítica que não existe no projeto.",
                &[id],
            ));
            continue;
        }
        if hypothesis.justification.trim().is_empty() {
            issues.push(issue(
                "member_state_without_justification",
                "Justifique por que a barra só trabalha num sentido.",
                &[id],
            ));
        } else if hypothesis.justification.chars().count() > solver::MAX_JUSTIFICATION_CHARACTERS {
            issues.push(issue(
                "member_state_justification_too_long",
                format!(
                    "A justificativa da hipótese de comportamento tem no máximo {} caracteres.",
                    solver::MAX_JUSTIFICATION_CHARACTERS
                ),
                &[id],
            ));
        }
        if let MemberStateBehavior::Cable { pretension_n } = hypothesis.behavior
            && !(pretension_n.is_finite() && pretension_n >= 0.0)
        {
            issues.push(issue(
                "invalid_pretension",
                "A protensão do cabo deve ser finita e não negativa (N).",
                &[id],
            ));
        }
        if map.insert(id, hypothesis.behavior).is_some() {
            issues.push(issue(
                "duplicate_member_state",
                "Cada barra admite uma única hipótese de comportamento, no modelo ou no pedido de análise.",
                &[id],
            ));
        }
    }
    map
}

/// Vínculos rígidos, equações de vínculo, diafragmas e subsistemas (PRU-024)
/// no contrato do motor. Eixos de engenharia = eixos globais do motor.
fn translate_coupling(
    project: &Project,
    state: &mechanics::MechanicsState,
    options: &LinearAnalysisOptions,
    sources: &mut BTreeSet<SourceKey>,
    issues: &mut Vec<TranslationIssue>,
) -> Result<solver::Coupling, AppError> {
    let mut coupling = solver::Coupling::default();
    for link in &state.links {
        coupling.rigid_links.push(solver::RigidLink {
            id: link.id.to_string(),
            master_node: link.spec.master_node_id.to_string(),
            slave_node: link.spec.slave_node_id.to_string(),
            coupled: link.spec.coupled,
        });
    }
    for equation in &state.equations {
        coupling.equations.push(solver::LinearEquation {
            id: equation.id.to_string(),
            terms: equation
                .spec
                .terms
                .iter()
                .map(|term| solver::EquationTerm {
                    node: term.node_id.to_string(),
                    dof: term.dof.index(),
                    coefficient: term.coefficient,
                })
                .collect(),
        });
    }
    let ratios_ok = options.diaphragm_max_deformation_ratio.is_finite()
        && options.diaphragm_max_deformation_ratio > 0.0
        && options.diaphragm_max_opening_ratio.is_finite()
        && (0.0..1.0).contains(&options.diaphragm_max_opening_ratio);
    if !ratios_ok {
        issues.push(issue(
            "invalid_diaphragm_criterion",
            "Limites do critério de diafragma rígido: razão de deformação positiva e fração de aberturas em [0, 1).",
            &[],
        ));
    }
    for diaphragm in &state.diaphragms {
        let spec = &diaphragm.spec;
        let in_plane = match &spec.slab {
            None => None,
            Some(slab) => {
                let Some(material) = project
                    .model
                    .materials
                    .iter()
                    .find(|material| material.id == slab.material_id)
                else {
                    issues.push(issue(
                        "unknown_material",
                        format!(
                            "O diafragma '{}' cita um material de laje inexistente.",
                            spec.name
                        ),
                        &[diaphragm.id, slab.material_id],
                    ));
                    continue;
                };
                sources.insert(SourceKey {
                    kind: SourceKind::Material,
                    id: material.id,
                });
                let elastic = material.elastic_modulus.si();
                Some(solver::InPlaneProperties {
                    thickness_m: slab.thickness_m,
                    elastic_modulus_pa: elastic,
                    shear_modulus_pa: elastic / (2.0 * (1.0 + material.poisson_ratio)),
                    opening_ratio: slab.opening_ratio,
                    max_deformation_ratio: options.diaphragm_max_deformation_ratio,
                    max_opening_ratio: options.diaphragm_max_opening_ratio,
                })
            }
        };
        let mass_centre_m = match spec.mass_centre {
            Some(point) => Some(point.to_si().map_err(invalid_input)?.as_array()),
            None => None,
        };
        coupling.diaphragms.push(solver::Diaphragm {
            id: diaphragm.id.to_string(),
            kind: match spec.kind {
                mechanics::DiaphragmKind::Rigid => solver::DiaphragmKind::Rigid,
                mechanics::DiaphragmKind::Flexible => solver::DiaphragmKind::Flexible,
                mechanics::DiaphragmKind::SemiRigid => solver::DiaphragmKind::SemiRigid,
            },
            master_node: spec.master_node_id.to_string(),
            nodes: spec.node_ids.iter().map(Uuid::to_string).collect(),
            mass_centre_m,
            in_plane,
        });
    }
    for request in &options.substructures {
        coupling.substructures.push(solver::Substructure {
            id: request.name.clone(),
            internal_nodes: request.node_ids.iter().map(Uuid::to_string).collect(),
        });
    }
    Ok(coupling)
}

/// O eixo y declarado projetado no plano normal ao trecho flexível (com offsets).
fn flexible_local_y(
    start: [f64; 3],
    end: [f64; 3],
    offsets: [[f64; 3]; 2],
    local_y: [f64; 3],
) -> Option<[f64; 3]> {
    let axis: [f64; 3] = std::array::from_fn(|i| end[i] + offsets[1][i] - start[i] - offsets[0][i]);
    let length = axis.iter().map(|x| x * x).sum::<f64>().sqrt();
    if length == 0.0 || !length.is_finite() {
        return None;
    }
    let x = axis.map(|value| value / length);
    let dot: f64 = (0..3).map(|i| x[i] * local_y[i]).sum();
    let y: [f64; 3] = std::array::from_fn(|i| local_y[i] - dot * x[i]);
    let norm = y.iter().map(|v| v * v).sum::<f64>().sqrt();
    // Mesmo critério do motor: abaixo de 1e-6 o eixo é considerado paralelo.
    (norm > 1.0e-6).then(|| y.map(|value| value / norm))
}

/// Propriedades de seção nos eixos locais: x da seção corresponde ao y local e
/// y da seção ao z local; portanto Iy = ∫y_s² = `ixx` e Iz = ∫x_s² = `iyy`.
fn section_properties(
    catalogue: &ProjectCatalogue,
    section_id: Uuid,
    formulation: solver::Formulation,
    check_centroid: bool,
) -> Result<solver::SectionProperties, (&'static str, String)> {
    let entry = catalogue
        .latest(section_id)
        .map_err(|_| ("unknown_section", "seção inexistente no catálogo.".into()))?;
    let CatalogPayload::Section { shape } = &entry.payload else {
        return Err((
            "catalog_entry_not_section",
            "o item de catálogo não é uma seção.".into(),
        ));
    };
    let analysis = analyse_section(shape).map_err(|e| ("invalid_section", e.to_string()))?;
    let geometry = analysis.geometry;
    let scale = (geometry.ixx_m4 * geometry.iyy_m4).sqrt();
    if geometry.ixy_m4.abs() > SECTION_SHAPE_TOLERANCE * scale {
        return Err((
            "non_principal_section",
            "os eixos da seção não são principais (produto de inércia não nulo); flexão oblíqua acoplada não é presumida.".into(),
        ));
    }
    if check_centroid
        && geometry
            .centroid_m
            .iter()
            .any(|value| value.abs() > SECTION_SHAPE_TOLERANCE * geometry.area_m2.sqrt())
    {
        return Err((
            "eccentric_section",
            "o centroide da seção não coincide com a linha analítica; registre offsets rígidos explícitos.".into(),
        ));
    }
    let Some(torsion_j_m4) = analysis.torsion.j_m4 else {
        return Err((
            "torsion_constant_not_converged",
            "a constante de torção da seção não convergiu; o motor não usa estimativa.".into(),
        ));
    };
    let area = geometry.area_m2;
    // Fatores de cisalhamento clássicos apenas para seções maciças; demais
    // formas exigem área efetiva própria e Timoshenko é recusado sem ela.
    let shear = match (formulation, shape) {
        (solver::Formulation::Timoshenko, SectionShape::Rectangle { .. }) => Some(5.0 / 6.0 * area),
        (solver::Formulation::Timoshenko, SectionShape::Circle { .. }) => Some(0.9 * area),
        _ => None,
    };
    let (depth_y_m, depth_z_m) = match shape {
        SectionShape::Rectangle { width_m, height_m }
        | SectionShape::ISection {
            width_m, height_m, ..
        }
        | SectionShape::Box {
            width_m, height_m, ..
        } => (Some(*width_m), Some(*height_m)),
        SectionShape::Circle { diameter_m } => (Some(*diameter_m), Some(*diameter_m)),
        SectionShape::Polygon { .. } | SectionShape::Compound { .. } => (None, None),
    };
    Ok(solver::SectionProperties {
        area_m2: area,
        iy_m4: geometry.ixx_m4,
        iz_m4: geometry.iyy_m4,
        torsion_j_m4,
        shear_area_y_m2: shear,
        shear_area_z_m2: shear,
        depth_y_m,
        depth_z_m,
    })
}

pub(crate) fn summary(
    result: &solver::AnalysisResult,
    result_sha256: &str,
    input: &solver::AnalysisInput,
    ledger: Option<&crate::ledger::LoadBalanceReport>,
) -> InspectionPayload {
    let ledger_sha256 = ledger
        .and_then(|l| serde_json::to_vec(l).ok())
        .map(|bytes| hash_bytes(&bytes));
    let solved = result.status == solver::AnalysisStatus::Solved;
    InspectionPayload::LinearAnalysis {
        result_sha256: result_sha256.into(),
        input_sha256: result.input_sha256.clone(),
        status: status_name(result.status),
        engine: result.engine.name.clone(),
        engine_version: result.engine.version.clone(),
        method: result.engine.method.clone(),
        load_cases: input.load_cases.len(),
        nodes: input.nodes.len(),
        members: input.members.len(),
        free_dofs: result.dofs.free,
        diagnostics: result.diagnostics.len(),
        max_equilibrium_error: solved.then(|| {
            result
                .cases
                .iter()
                .map(|case| {
                    case.equilibrium
                        .relative_force_error
                        .max(case.equilibrium.relative_moment_error)
                })
                .fold(0.0_f64, f64::max)
                .min(1.0)
        }),
        condition_estimate: result.condition_estimate,
        shell_elements: input.shells.len(),
        second_order: second_order_summary(result, input).map(Box::new),
        modal: modal_summary(result, input).map(Box::new),
        load_balance: ledger.zip(ledger_sha256).map(|(l, sha256)| {
            Box::new(prumo_domain::dependencies::LoadBalanceStamp {
                status: l.status.clone(),
                sha256,
            })
        }),
    }
}

/// Origens de massa (pelo hash), modos e participação de uma análise modal.
/// Valores só quando o relatório convergiu e foi conferido pelo cliente.
fn modal_summary(
    result: &solver::AnalysisResult,
    input: &solver::AnalysisInput,
) -> Option<prumo_domain::dependencies::ModalSummary> {
    let settings = input.settings.modal.as_ref()?;
    let canonical = serde_json::to_vec(settings).ok()?;
    let report = result.modal.as_ref();
    let converged = report.filter(|r| r.state == solver::ModalState::Converged);
    Some(prumo_domain::dependencies::ModalSummary {
        state: report
            .map(|r| enum_name(&r.state))
            .unwrap_or_else(|| "refused".into()),
        mass_matrix: enum_name(&settings.mass_matrix),
        settings_sha256: hash_bytes(&canonical),
        requested_modes: settings.modes,
        modes: converged.map_or(0, |r| r.modes.len()),
        mass_sources: settings.mass.sources(),
        total_mass_kg: converged.and_then(|r| r.mass.as_ref()).map(|m| m.total_kg),
        first_frequency_hz: converged
            .and_then(|r| r.modes.first())
            .map(|m| m.frequency_hz),
        participation_criterion_met: converged.map(|r| r.participation_criterion_met),
    })
}

/// Nome serializado (snake_case) de um enum do contrato do motor.
fn enum_name<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".into())
}

/// Formulação, imperfeições com origem (pelo hash), hipóteses de barra e
/// fator crítico de cada caso de uma análise de segunda ordem (PRU-026).
fn second_order_summary(
    result: &solver::AnalysisResult,
    input: &solver::AnalysisInput,
) -> Option<prumo_domain::dependencies::SecondOrderSummary> {
    let settings = input.settings.nonlinear.as_ref()?;
    let behaviours: Vec<(&str, solver::MemberBehavior)> = input
        .members
        .iter()
        .map(|m| (m.id.as_str(), m.behavior))
        .collect();
    let canonical = serde_json::to_vec(&(settings, &behaviours)).ok()?;
    Some(prumo_domain::dependencies::SecondOrderSummary {
        formulation: match settings.formulation {
            solver::GeometricFormulation::FirstOrder => "first_order",
            solver::GeometricFormulation::PDelta => "p_delta",
            solver::GeometricFormulation::Corotational => "corotational",
        }
        .into(),
        settings_sha256: hash_bytes(&canonical),
        imperfections: settings
            .imperfections
            .iter()
            .map(|i| {
                match i {
                    solver::Imperfection::GlobalSway { .. } => "global_sway",
                    solver::Imperfection::MemberBow { .. } => "member_bow",
                    solver::Imperfection::Modal { .. } => "modal",
                    solver::Imperfection::NotionalLoads { .. } => "notional_loads",
                }
                .to_string()
            })
            .collect(),
        member_states: input
            .members
            .iter()
            .filter(|m| {
                !matches!(
                    m.behavior,
                    solver::MemberBehavior::Frame | solver::MemberBehavior::Truss
                )
            })
            .count(),
        first_critical_factors: result
            .nonlinear
            .as_ref()
            .map(|report| {
                report
                    .cases
                    .iter()
                    .map(|case| {
                        case.buckling
                            .as_ref()
                            .and_then(|b| b.modes.first())
                            .map(|m| m.load_factor)
                            .filter(|f| f.is_finite() && *f > 0.0)
                    })
                    .collect()
            })
            .unwrap_or_default(),
    })
}

impl ProjectService {
    /// Executável do motor escolhido pelo hospedeiro confiável. Nunca é parâmetro
    /// de CLI remota ou de ferramenta MCP.
    pub fn with_solver_worker(&self, path: impl Into<PathBuf>) -> Self {
        let mut scoped = self.clone();
        scoped.solver_worker = Some(path.into());
        scoped
    }

    pub fn with_solver_limits(&self, limits: WorkerLimits) -> Self {
        let mut scoped = self.clone();
        scoped.solver_limits = limits;
        scoped
    }

    /// Tradução sem cálculo, para inspeção do contrato enviado ao motor.
    pub fn linear_analysis_input(
        &self,
        options: &LinearAnalysisOptions,
    ) -> Result<Translation, AppError> {
        self.grant.check_scope(AccessScope::Calculation)?;
        translate(&self.read()?, options)
    }

    /// Executa a análise linear sobre a revisão informada, num processo isolado.
    /// O modelo não é alterado; com escopo de modelo o resumo é registrado.
    pub fn run_linear_analysis(
        &self,
        expected_revision: u64,
        options: LinearAnalysisOptions,
        cancel: &AtomicBool,
    ) -> Result<LinearAnalysisReport, AppError> {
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
        let translation = translate_with_cancel(&project, &options, cancel)?;
        let mut report = LinearAnalysisReport {
            project_id: project.id,
            project_revision: project.revision,
            snapshot_sha256,
            options,
            status: "refused_by_translation".into(),
            translation_issues: translation.issues.clone(),
            surfaces: translation.surfaces.clone(),
            result: None,
            result_sha256: None,
            record_id: None,
            recorded_revision: None,
            record_note: None,
            translation_warnings: translation.warnings.clone(),
            load_balance: None,
            engineering_release: false,
        };
        if !translation.issues.is_empty() {
            report.record_note =
                Some("O modelo foi recusado antes do cálculo; nada foi registrado.".into());
            self.store_last(&report);
            return Ok(report);
        }
        let worker = match &self.solver_worker {
            Some(path) => path.clone(),
            None => installed_worker()?,
        };
        let result = run_worker(&worker, &translation.input, cancel, self.solver_limits)?;
        let result_sha256 = hash_bytes(&serde_json::to_vec(&result)?);
        report.status = status_name(result.status);
        // Livro antes do registro: o resumo persistido guarda o seu estado e
        // o seu hash.
        report.load_balance = translation
            .loads
            .as_ref()
            .map(|plan| crate::ledger::build(&translation.input, plan, Some(&result)));
        if self.grant.allows(AccessScope::Model) && self.access == AccessMode::ReadWrite {
            let payload = summary(
                &result,
                &result_sha256,
                &translation.input,
                report.load_balance.as_ref(),
            );
            let title = match translation.input.settings.nonlinear.as_ref() {
                Some(s) => format!(
                    "Análise de segunda ordem ({}) {}",
                    match s.formulation {
                        solver::GeometricFormulation::FirstOrder =>
                            "primeira ordem com estabilidade",
                        solver::GeometricFormulation::PDelta => "P-Δ",
                        solver::GeometricFormulation::Corotational => "corrotacional",
                    },
                    report.status
                ),
                None if translation.input.settings.modal.is_some() => format!(
                    "Análise modal {}",
                    result
                        .modal
                        .as_ref()
                        .map_or_else(|| "refused".into(), |r| enum_name(&r.state))
                ),
                None => format!("Análise linear {}", report.status),
            };
            let request = serde_json::json!({
                "operation": "analysis.linear",
                "input_sha256": result.input_sha256,
                "result_sha256": result_sha256,
            });
            let (after, id) = self.commit_derived_result(
                expected_revision,
                "analysis.linear",
                request,
                |project| {
                    record_linear_analysis(project, title, payload, &translation.sources)
                        .map_err(invalid_input)
                },
            )?;
            report.record_id = Some(id);
            report.recorded_revision = Some(after.revision);
        } else {
            report.record_note = Some(
                "Sessão sem escopo de modelo: o resumo não foi registrado no grafo de dependências; a atualidade é conferida pelo snapshot.".into(),
            );
        }
        report.result_sha256 = Some(result_sha256);
        report.result = Some(result);
        self.store_last(&report);
        Ok(report)
    }

    /// Último resultado calculado nesta sessão, com a indicação de atualidade
    /// conferida contra o projeto lido agora.
    pub fn last_linear_analysis(&self) -> Result<Option<LastLinearAnalysis>, AppError> {
        self.grant.check_scope(AccessScope::Read)?;
        self.grant.check_scope(AccessScope::Calculation)?;
        let Some(report) = self
            .last_analysis
            .lock()
            .map_err(|_| AppError::InvalidInput("Estado da análise indisponível.".into()))?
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
                .is_some_and(|trace| trace.state == ResultState::Current),
            None => {
                report.result.is_some()
                    && model_snapshot(&project).map_err(invalid_input)?.sha256
                        == report.snapshot_sha256
                    && project.revision == report.project_revision
            }
        };
        Ok(Some(LastLinearAnalysis {
            report,
            current,
            project_revision: project.revision,
        }))
    }

    /// Livro de balanço de cargas do último cálculo desta sessão, com a
    /// indicação de atualidade (PRU-025).
    pub fn last_load_balance(&self) -> Result<Option<LastLoadBalance>, AppError> {
        let Some(last) = self.last_linear_analysis()? else {
            return Ok(None);
        };
        Ok(last
            .report
            .load_balance
            .clone()
            .map(|ledger| LastLoadBalance {
                ledger,
                status: last.report.status.clone(),
                current: last.current,
                project_revision: last.project_revision,
                analysed_revision: last.report.project_revision,
                result_sha256: last.report.result_sha256.clone(),
            }))
    }

    fn store_last(&self, report: &LinearAnalysisReport) {
        if let Ok(mut last) = self.last_analysis.lock() {
            *last = Some(report.clone());
        }
    }
}

impl From<WorkerError> for AppError {
    fn from(error: WorkerError) -> Self {
        AppError::Analysis(error)
    }
}
