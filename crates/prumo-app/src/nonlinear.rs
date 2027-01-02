//! Análise não linear física (PRU-027) pelo mesmo serviço usado pela
//! interface, pela CLI e pelo MCP.
//!
//! A tradução parte da tradução linear (mesmos nós, barras, apoios e ações) e
//! acrescenta as hipóteses não lineares do projeto: leis, seções de fibras,
//! barras por fibras e molas. Cada ação nodal vira um caso de carga próprio,
//! de modo que as trajetórias declaram a ordem e os fatores das ações; o caso
//! `acoes` reúne todas. Cada trajetória parte do estado virgem e nenhuma
//! resposta é superposta.
use crate::analysis::{TranslationIssue, issue, status_name, translate_base};
use crate::{
    AccessMode, AccessScope, AppError, LinearAnalysisOptions, ProjectService, invalid_input,
};
use prumo_domain::Project;
use prumo_domain::canonical::{hash_bytes, model_snapshot};
use prumo_domain::dependencies::{
    InspectionPayload, PhysicalNonlinearSummary, ResultState, SourceKey, SourceKind,
    record_linear_analysis,
};
use prumo_domain::mechanics::{self, Dof};
use prumo_domain::model::force_and_couple_in_engineering;
use prumo_solver as solver;
use prumo_solver::fiber::BendingAxis;
use prumo_solver::nonlinear::{
    CaseFactor, LoadPath, LoadStage, NonlinearControls, PhysicalModel, StageControl,
};
use prumo_solver::process::{installed_worker, run_worker};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

/// Caso com a soma de todas as ações nodais (o mesmo da análise linear).
pub const ALL_ACTIONS: &str = crate::analysis::ACTIONS_CASE_ID;
pub const MAX_PATHS: usize = solver::nonlinear::MAX_PATHS;
pub const MAX_STAGES: usize = solver::nonlinear::MAX_STAGES;
pub const MAX_SECTION_STUDIES: usize = solver::nonlinear::MAX_PATHS;
pub const MAX_STUDY_POINTS: usize = solver::fiber::MAX_STUDY_POINTS;
pub const MAX_LOADS_PER_STAGE: usize = 1_000;
pub const MAX_LABEL_CHARACTERS: usize = 64;

/// Fator de uma ação nodal do projeto numa etapa. Sem `action_id`, o fator
/// multiplica a soma de todas as ações.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActionFactor {
    #[serde(default)]
    pub action_id: Option<Uuid>,
    pub factor: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum StageControlRequest {
    /// O total aplicado vai linearmente do fim da etapa anterior a Σ fator·ação.
    Load {},
    /// Fator de carga incógnito; o deslocamento do grau (eixos de engenharia,
    /// m ou rad) vai linearmente do valor atual até `target`.
    Displacement {
        node_id: Uuid,
        dof: Dof,
        target: f64,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StageRequest {
    pub id: String,
    pub loads: Vec<ActionFactor>,
    pub increments: u32,
    pub control: StageControlRequest,
}

/// Trajetória (combinação ou sequência de carregamento) resolvida a partir do
/// estado virgem.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PathRequest {
    pub id: String,
    pub stages: Vec<StageRequest>,
}

/// Estudo momento-curvatura de uma seção de fibras do projeto.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SectionStudyRequest {
    pub id: String,
    pub section_id: Uuid,
    pub axis: BendingAxis,
    /// Força normal constante (N, tração positiva).
    pub axial_force_n: f64,
    /// Curvaturas impostas (1/m); inversões descrevem ciclos.
    pub curvatures_per_m: Vec<f64>,
    /// Comprimento representado pela seção para leis com banda de fissuração (m).
    pub characteristic_length_m: f64,
    /// Tolerância relativa na força normal.
    pub tolerance: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NonlinearAnalysisOptions {
    /// Opções da tradução comum (formulação, malha das superfícies...).
    #[serde(default)]
    pub base: LinearAnalysisOptions,
    pub paths: Vec<PathRequest>,
    #[serde(default)]
    pub section_studies: Vec<SectionStudyRequest>,
    /// Critérios fixados antes do cálculo e copiados no resultado.
    #[serde(default)]
    pub controls: NonlinearControls,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NonlinearAnalysisReport {
    pub project_id: Uuid,
    pub project_revision: u64,
    pub snapshot_sha256: String,
    pub options: NonlinearAnalysisOptions,
    /// `refused_by_translation` ou o estado do motor (`solved`,
    /// `not_converged`, `outside_domain`...).
    pub status: String,
    pub translation_issues: Vec<TranslationIssue>,
    pub result: Option<solver::AnalysisResult>,
    pub result_sha256: Option<String>,
    pub record_id: Option<Uuid>,
    pub recorded_revision: Option<u64>,
    pub record_note: Option<String>,
    /// Sempre falso: a análise não linear não libera dimensionamento nem emissão.
    pub engineering_release: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LastNonlinearAnalysis {
    pub report: NonlinearAnalysisReport,
    /// Falso quando o modelo, uma lei, uma seção de fibras, uma mola, um apoio
    /// ou uma ação usados mudaram depois do cálculo.
    pub current: bool,
    pub project_revision: u64,
}

fn label(text: &str) -> bool {
    !text.trim().is_empty()
        && text.chars().count() <= MAX_LABEL_CHARACTERS
        && !text.contains('/')
        && !text.chars().any(char::is_control)
}

/// Limites conferidos no servidor antes de qualquer tradução ou alocação,
/// qualquer que seja o cliente (interface, CLI ou MCP).
/// Código da recusa de `base.loads` (PRU-025) na análise física.
pub const NONLINEAR_LOAD_MODEL_REFUSAL: &str = "nonlinear_load_model_unsupported";

pub fn check_options(options: &NonlinearAnalysisOptions) -> Result<(), AppError> {
    let refuse = |m: String| Err(AppError::InvalidInput(m));
    if options.paths.is_empty() && options.section_studies.is_empty() {
        return refuse("Informe ao menos uma trajetória de carga ou um estudo de seção.".into());
    }
    if options.paths.len() > MAX_PATHS || options.section_studies.len() > MAX_SECTION_STUDIES {
        return refuse(format!(
            "No máximo {MAX_PATHS} trajetórias e {MAX_SECTION_STUDIES} estudos de seção."
        ));
    }
    // Tetos comuns de tolerância (PRU-026 e PRU-027), também no serviço.
    let c = &options.controls;
    if let Some(message) = solver::nonlinear::newton::tolerance_errors(
        c.force_tolerance,
        c.displacement_tolerance,
        c.energy_tolerance,
    )
    .into_iter()
    .next()
    {
        return refuse(message);
    }
    // Análise física e segunda ordem ainda não combinadas.
    if options.base.second_order.is_some() {
        return refuse(format!(
            "{}: a análise não linear física não aceita a opção de segunda ordem; o motor combinado ainda não foi qualificado.",
            solver::nonlinear::COMBINED_REFUSAL
        ));
    }
    // Análise modal (PRU-028): parte da rigidez elástica linear e não se
    // combina com nenhuma análise não linear.
    if options.base.modal.is_some() || options.base.dynamic.is_some() {
        return refuse(
            "modal_nonlinear_analysis_present: a análise modal parte da rigidez elástica linear e não é combinada com a análise não linear física; retire `base.modal` e `base.dynamic` e peça os modos e a resposta dinâmica na análise linear.".into(),
        );
    }
    // Ações transferidas da PRU-025 (peso próprio, cargas de área, linha,
    // parede, rastreio) não são qualificadas na análise física: só as ações
    // nodais do modelo, um caso por ação.
    if !options.base.loads.is_empty() {
        return refuse(format!(
            "{NONLINEAR_LOAD_MODEL_REFUSAL}: a análise não linear física usa só as ações nodais do modelo; retire `base.loads` (ações transferidas e rastreio da PRU-025)."
        ));
    }
    // Estados de barra da PRU-026 (tirante, escora, cabo) pertencem ao
    // conjunto ativo da segunda ordem, que não se combina com as leis.
    if !options.base.member_states.is_empty() {
        return refuse(
            "nonlinear_member_requires_pru_026: estados de barra (tirante, escora, cabo) são hipóteses do conjunto ativo da segunda ordem; a análise física usa leis declaradas por fibras ou molas.".into(),
        );
    }
    let stages: usize = options.paths.iter().map(|p| p.stages.len()).sum();
    if stages > MAX_STAGES {
        return refuse(format!("No máximo {MAX_STAGES} etapas no total."));
    }
    let mut ids = BTreeSet::new();
    for path in &options.paths {
        if !label(&path.id) || !ids.insert(path.id.as_str()) {
            return refuse(format!(
                "Trajetória '{}': identificador vazio, repetido, com '/' ou com mais de {MAX_LABEL_CHARACTERS} caracteres.",
                path.id
            ));
        }
        if path.stages.is_empty() {
            return refuse(format!("Trajetória '{}' sem etapas.", path.id));
        }
        let mut stage_ids = BTreeSet::new();
        for stage in &path.stages {
            if !label(&stage.id) || !stage_ids.insert(stage.id.as_str()) {
                return refuse(format!(
                    "Etapa '{}' da trajetória '{}': identificador inválido ou repetido.",
                    stage.id, path.id
                ));
            }
            if stage.loads.len() > MAX_LOADS_PER_STAGE
                || stage.increments == 0
                || stage.increments > options.controls.max_steps
            {
                return refuse(format!(
                    "Etapa '{}': até {MAX_LOADS_PER_STAGE} ações e de 1 a {} incrementos.",
                    stage.id, options.controls.max_steps
                ));
            }
            if stage.loads.iter().any(|l| !l.factor.is_finite())
                || matches!(stage.control, StageControlRequest::Displacement { target, .. } if !target.is_finite())
            {
                return refuse(format!("Etapa '{}': fator ou alvo não finito.", stage.id));
            }
        }
    }
    let mut study_ids = BTreeSet::new();
    for study in &options.section_studies {
        if !label(&study.id) || !study_ids.insert(study.id.as_str()) {
            return refuse(format!(
                "Estudo de seção '{}': identificador inválido ou repetido.",
                study.id
            ));
        }
        // Mesmo teto de força do contrato comum (N4), conferido no serviço.
        if !(study.tolerance.is_finite()
            && study.tolerance > 0.0
            && study.tolerance <= solver::MAX_FORCE_TOLERANCE)
        {
            return refuse(format!(
                "Estudo de seção '{}': tolerance = {:e} fora de (0, {:e}]: tolerâncias acima do teto comum da análise não linear são recusadas.",
                study.id,
                study.tolerance,
                solver::MAX_FORCE_TOLERANCE
            ));
        }
        if study.curvatures_per_m.is_empty() || study.curvatures_per_m.len() > MAX_STUDY_POINTS {
            return refuse(format!(
                "Estudo de seção '{}': de 1 a {MAX_STUDY_POINTS} curvaturas.",
                study.id
            ));
        }
    }
    Ok(())
}

pub struct NonlinearTranslation {
    pub input: solver::AnalysisInput,
    pub sources: BTreeSet<SourceKey>,
    pub issues: Vec<TranslationIssue>,
}

/// Traduz o projeto e as trajetórias pedidas para o contrato do motor.
pub fn translate_nonlinear(
    project: &Project,
    options: &NonlinearAnalysisOptions,
    cancel: &AtomicBool,
) -> Result<NonlinearTranslation, AppError> {
    check_options(options)?;
    let base = translate_base(project, &options.base, Vec::new(), cancel)?;
    let mut input = base.input;
    let mut sources = base.sources;
    let mut issues = base.issues;
    let state = mechanics::state(project).map_err(invalid_input)?;
    if !input.shells.is_empty() {
        issues.push(issue(
            "nonlinear_shells_pending",
            "O modelo tem superfícies analíticas; a não linearidade física de cascas não está disponível. Nenhum resultado parcial é emitido.",
            &[],
        ));
    }
    let studied: BTreeSet<Uuid> = options
        .section_studies
        .iter()
        .map(|s| s.section_id)
        .collect();
    let used = prumo_domain::nonlinear::used_ids(&state, &studied);
    for id in used.iter().copied() {
        sources.insert(SourceKey {
            kind: SourceKind::MechanicalHypothesis,
            id,
        });
    }
    // Um caso por ação, além do caso com todas.
    let mut action_ids = BTreeSet::new();
    for action in &project.model.actions {
        let (force_n, moment_nm) =
            force_and_couple_in_engineering(project, action).map_err(invalid_input)?;
        action_ids.insert(action.id);
        input.load_cases.push(solver::LoadCase {
            id: action.id.to_string(),
            loads: vec![solver::Load::Nodal {
                node: action.application_node_id.to_string(),
                force_n,
                moment_nm,
            }],
        });
    }
    let nodes: BTreeSet<Uuid> = project
        .model
        .analytical_nodes
        .iter()
        .map(|n| n.id)
        .collect();
    let mut paths = Vec::new();
    for path in &options.paths {
        let mut stages = Vec::new();
        for stage in &path.stages {
            let mut loads = Vec::new();
            for load in &stage.loads {
                let case = match load.action_id {
                    None => ALL_ACTIONS.to_owned(),
                    Some(id) if action_ids.contains(&id) => id.to_string(),
                    Some(id) => {
                        issues.push(issue(
                            "unknown_action",
                            format!(
                                "Etapa '{}' da trajetória '{}': ação nodal inexistente.",
                                stage.id, path.id
                            ),
                            &[id],
                        ));
                        continue;
                    }
                };
                loads.push(CaseFactor {
                    case,
                    factor: load.factor,
                });
            }
            let control = match stage.control {
                StageControlRequest::Load {} => StageControl::Load,
                StageControlRequest::Displacement {
                    node_id,
                    dof,
                    target,
                } => {
                    if !nodes.contains(&node_id) {
                        issues.push(issue(
                            "unknown_node",
                            format!("Etapa '{}': nó controlado inexistente.", stage.id),
                            &[node_id],
                        ));
                    }
                    StageControl::Displacement {
                        node: node_id.to_string(),
                        dof: dof.index(),
                        target,
                    }
                }
            };
            stages.push(LoadStage {
                id: stage.id.clone(),
                loads,
                increments: stage.increments,
                control,
            });
        }
        paths.push(LoadPath {
            id: path.id.clone(),
            stages,
        });
    }
    let sections: BTreeMap<Uuid, &prumo_domain::nonlinear::FiberSectionDefinition> =
        state.fiber_sections.iter().map(|s| (s.id, s)).collect();
    let mut section_studies = Vec::new();
    for study in &options.section_studies {
        if !sections.contains_key(&study.section_id) {
            issues.push(issue(
                "unknown_fiber_section",
                format!("Estudo '{}': seção de fibras inexistente.", study.id),
                &[study.section_id],
            ));
            continue;
        }
        section_studies.push(solver::fiber::SectionStudy {
            id: study.id.clone(),
            section: study.section_id.to_string(),
            axis: study.axis,
            axial_force_n: study.axial_force_n,
            curvatures_per_m: study.curvatures_per_m.clone(),
            characteristic_length_m: study.characteristic_length_m,
            tolerance: study.tolerance,
        });
    }
    let translated: BTreeSet<String> = input.members.iter().map(|m| m.id.clone()).collect();
    let mut members = Vec::new();
    for member in &state.nonlinear_members {
        if !translated.contains(&member.spec.member_id.to_string()) {
            // A tradução comum já explicou a recusa da barra.
            continue;
        }
        members.push(solver::nonlinear::NonlinearMember {
            member: member.spec.member_id.to_string(),
            section: member.spec.section_id.to_string(),
            elements: member.spec.elements,
            integration_points: member.spec.integration_points,
        });
    }
    let springs = state
        .nonlinear_springs
        .iter()
        .map(|s| solver::nonlinear::NonlinearSpring {
            id: s.id.to_string(),
            node: s.spec.node_id.to_string(),
            dof: s.spec.dof.index(),
            law: s.spec.law_id.to_string(),
        })
        .collect();
    input.label = format!("{}@{}/nao-linear", project.id, project.revision);
    input.physical = Some(PhysicalModel {
        laws: state
            .laws
            .iter()
            .filter(|l| used.contains(&l.id))
            .map(|l| l.to_solver())
            .collect(),
        sections: state
            .fiber_sections
            .iter()
            .filter(|s| used.contains(&s.id))
            .map(|s| s.to_solver())
            .collect(),
        members,
        springs,
        paths,
        section_studies,
        controls: options.controls.clone(),
    });
    Ok(NonlinearTranslation {
        input,
        sources,
        issues,
    })
}

impl ProjectService {
    /// Tradução sem cálculo, para inspeção do contrato enviado ao motor.
    pub fn nonlinear_analysis_input(
        &self,
        options: &NonlinearAnalysisOptions,
    ) -> Result<NonlinearTranslation, AppError> {
        self.grant.check_scope(AccessScope::Calculation)?;
        translate_nonlinear(&self.read()?, options, &AtomicBool::new(false))
    }

    /// Executa a análise não linear física num processo isolado. O cliente
    /// refaz cada passo convergido antes de aceitar a resposta do motor.
    pub fn run_nonlinear_analysis(
        &self,
        expected_revision: u64,
        options: NonlinearAnalysisOptions,
        cancel: &AtomicBool,
    ) -> Result<NonlinearAnalysisReport, AppError> {
        self.grant.check_scope(AccessScope::Read)?;
        self.grant.check_scope(AccessScope::Calculation)?;
        check_options(&options)?;
        let project = self.read()?;
        if project.revision != expected_revision {
            return Err(AppError::Conflict {
                expected: expected_revision,
                actual: project.revision,
            });
        }
        let snapshot_sha256 = model_snapshot(&project).map_err(invalid_input)?.sha256;
        let translation = translate_nonlinear(&project, &options, cancel)?;
        let mut report = NonlinearAnalysisReport {
            project_id: project.id,
            project_revision: project.revision,
            snapshot_sha256,
            options,
            status: "refused_by_translation".into(),
            translation_issues: translation.issues.clone(),
            result: None,
            result_sha256: None,
            record_id: None,
            recorded_revision: None,
            record_note: None,
            engineering_release: false,
        };
        if !translation.issues.is_empty() {
            report.record_note =
                Some("O modelo foi recusado antes do cálculo; nada foi registrado.".into());
            self.store_last_nonlinear(&report);
            return Ok(report);
        }
        let worker = match &self.solver_worker {
            Some(path) => path.clone(),
            None => installed_worker()?,
        };
        let result = run_worker(&worker, &translation.input, cancel, self.solver_limits)?;
        let result_sha256 = hash_bytes(&serde_json::to_vec(&result)?);
        report.status = status_name(result.status);
        if self.grant.allows(AccessScope::Model) && self.access == AccessMode::ReadWrite {
            let payload = physical_summary(&result, &result_sha256, &translation.input)?;
            let request = serde_json::json!({
                "operation": "analysis.nonlinear",
                "input_sha256": result.input_sha256,
                "result_sha256": result_sha256,
            });
            let (after, id) = self.commit_derived_result(
                expected_revision,
                "analysis.nonlinear",
                request,
                |project| {
                    record_linear_analysis(
                        project,
                        format!("Análise não linear física {}", report.status),
                        payload,
                        &translation.sources,
                    )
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
        self.store_last_nonlinear(&report);
        Ok(report)
    }

    /// Último resultado não linear desta sessão, com a atualidade conferida
    /// contra o projeto lido agora.
    pub fn last_nonlinear_analysis(&self) -> Result<Option<LastNonlinearAnalysis>, AppError> {
        self.grant.check_scope(AccessScope::Read)?;
        self.grant.check_scope(AccessScope::Calculation)?;
        let Some(report) = self
            .last_nonlinear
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
        Ok(Some(LastNonlinearAnalysis {
            report,
            current,
            project_revision: project.revision,
        }))
    }

    fn store_last_nonlinear(&self, report: &NonlinearAnalysisReport) {
        if let Ok(mut last) = self.last_nonlinear.lock() {
            *last = Some(report.clone());
        }
    }
}

/// Registro próprio da análise não linear física (revisão M4): método,
/// controles, hash das leis, seções, barras e molas, e estado. Nunca é
/// apresentado como análise linear.
fn physical_summary(
    result: &solver::AnalysisResult,
    result_sha256: &str,
    input: &solver::AnalysisInput,
) -> Result<InspectionPayload, AppError> {
    let Some(model) = &input.physical else {
        return Err(AppError::InvalidInput(
            "Entrada sem análise não linear física.".into(),
        ));
    };
    let hypotheses =
        serde_json::to_vec(&(&model.laws, &model.sections, &model.members, &model.springs))?;
    let physical = result.nonlinear.as_ref().and_then(|r| r.physical.as_ref());
    Ok(InspectionPayload::PhysicalNonlinearAnalysis(Box::new(
        PhysicalNonlinearSummary {
            result_sha256: result_sha256.into(),
            input_sha256: result.input_sha256.clone(),
            status: status_name(result.status),
            engine: result.engine.name.clone(),
            engine_version: result.engine.version.clone(),
            method: solver::nonlinear::NONLINEAR_METHOD.into(),
            force_tolerance: model.controls.force_tolerance,
            displacement_tolerance: model.controls.displacement_tolerance,
            energy_tolerance: model.controls.energy_tolerance,
            max_iterations: model.controls.max_iterations,
            max_bisections: model.controls.max_bisections,
            hypotheses_sha256: hash_bytes(&hypotheses),
            paths: model.paths.len(),
            stages: model.paths.iter().map(|p| p.stages.len()).sum(),
            section_studies: model.section_studies.len(),
            path_dependent: physical.is_some_and(|r| r.paths.iter().any(|p| p.path_dependent)),
            free_dofs: result.dofs.free,
            diagnostics: result.diagnostics.len(),
        },
    )))
}
