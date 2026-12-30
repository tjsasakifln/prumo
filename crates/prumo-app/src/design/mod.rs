//! Bases de cálculo (PRU-030 a PRU-045) no serviço comum da interface, da CLI
//! e do MCP: ações cadastradas, combinações, etapas construtivas, vento,
//! sismo e verificações.
//!
//! Todas as análises passam por [`ProjectService::run_design`]: mesma
//! conferência de escopo e revisão, mesmo processo isolado, mesmo registro no
//! grafo de dependências. Recusas trazem código e nenhum resultado parcial.
mod actions;
mod checks;
mod combine;
mod explore;
mod lateral;
mod staged;

use crate::analysis::{TranslationIssue, issue};
use crate::{
    AccessMode, AccessScope, AppError, LinearAnalysisOptions, ProjectService, invalid_input,
};
pub use actions::{ActionSummary, WindLevelForce, WindPreview, WindPreviewCase};
pub(crate) use checks::Response;
pub use checks::*;
pub use combine::{
    CombinationOptions, CombinationOutcome, Enumeration, Governing, MemberEnvelope, NodeEnvelope,
    RuleOutcome,
};
pub use explore::*;
pub use lateral::{
    GustOptions, SeismicOptions, SeismicOutcome, SpectralBase, TunnelChannelMap, TunnelOptions,
    TunnelOutcome,
};
use prumo_domain::Project;
use prumo_domain::canonical::{hash_bytes, model_snapshot};
use prumo_domain::dependencies::{
    DesignBasisRunSummary, InspectionPayload, ResultState, SourceKey, SourceKind,
    record_linear_analysis,
};
use prumo_domain::design_basis::{self, BasisIssue, DesignBasis};
use prumo_solver as solver;
use prumo_solver::process::{installed_worker, run_worker};
use serde::{Deserialize, Serialize};
pub use staged::StageOptions;
use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DesignKind {
    Combinations,
    Stages,
    Gust,
    Tunnel,
    Seismic,
    Checks,
}

impl DesignKind {
    fn name(self) -> &'static str {
        match self {
            Self::Combinations => "combinations",
            Self::Stages => "stages",
            Self::Gust => "gust",
            Self::Tunnel => "tunnel",
            Self::Seismic => "seismic",
            Self::Checks => "checks",
        }
    }
    fn title(self) -> &'static str {
        match self {
            Self::Combinations => "Combinações de ações",
            Self::Stages => "Etapas construtivas",
            Self::Gust => "Resposta a rajadas",
            Self::Tunnel => "Dados de túnel de vento",
            Self::Seismic => "Ação sísmica",
            Self::Checks => "Verificações",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum DesignRequest {
    Combinations(CombinationOptions),
    Stages(StageOptions),
    Gust(Box<GustOptions>),
    Tunnel(Box<TunnelOptions>),
    Seismic(Box<SeismicOptions>),
    Checks(Box<CheckOptions>),
}

impl DesignRequest {
    pub fn kind(&self) -> DesignKind {
        match self {
            Self::Combinations(_) => DesignKind::Combinations,
            Self::Stages(_) => DesignKind::Stages,
            Self::Gust(_) => DesignKind::Gust,
            Self::Tunnel(_) => DesignKind::Tunnel,
            Self::Seismic(_) => DesignKind::Seismic,
            Self::Checks(_) => DesignKind::Checks,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum DesignOutcome {
    Combinations(Box<CombinationOutcome>),
    Stages(Box<solver::stages::StagedResult>),
    Gust(Box<prumo_mechanics::gust::GustResponse>),
    Tunnel(Box<TunnelOutcome>),
    Seismic(Box<SeismicOutcome>),
    Checks(Box<CheckOutcome>),
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesignReport {
    pub kind: DesignKind,
    pub project_id: Uuid,
    pub project_revision: u64,
    pub snapshot_sha256: String,
    /// SHA-256 do pedido; o conteúdo de um arquivo de túnel não é repetido.
    pub request_sha256: String,
    /// `refused` ou o estado do motor (`solved`, `singular_mechanism`...).
    pub status: String,
    pub issues: Vec<TranslationIssue>,
    /// Ausente em toda recusa.
    pub outcome: Option<DesignOutcome>,
    pub result_sha256: Option<String>,
    pub record_id: Option<Uuid>,
    pub recorded_revision: Option<u64>,
    pub record_note: Option<String>,
    /// Sempre falso.
    pub engineering_release: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LastDesign {
    pub report: DesignReport,
    /// Falso quando o modelo ou as bases usadas mudaram depois do cálculo.
    pub current: bool,
    pub project_revision: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesignBasisReport {
    pub project_id: Uuid,
    pub project_revision: u64,
    pub basis: DesignBasis,
    /// O que ainda impede a análise. Vazio: ações completas.
    pub issues: Vec<BasisIssue>,
    pub engineering_release: bool,
}

/// Resultado interno de uma execução antes do registro.
pub(crate) struct Run {
    pub status: String,
    pub issues: Vec<TranslationIssue>,
    pub outcome: Option<DesignOutcome>,
    pub items: usize,
    pub sources: BTreeSet<SourceKey>,
    pub retained: Option<Retained>,
}

impl Run {
    pub fn refused(issues: Vec<TranslationIssue>) -> Self {
        Self {
            status: "refused".into(),
            issues,
            outcome: None,
            items: 0,
            sources: BTreeSet::new(),
            retained: None,
        }
    }
    /// Motor sem solução: os diagnósticos viram recusas localizadas.
    pub fn unsolved(result: &solver::AnalysisResult, context: &str) -> Self {
        let mut run = Self::refused(
            result
                .diagnostics
                .iter()
                .filter(|d| d.severity == solver::Severity::Error)
                .map(|d| issue(&d.code, format!("{context}: {}", d.message), &[]))
                .collect(),
        );
        run.status = crate::analysis::status_name(result.status);
        run
    }
}

/// Executor do processo isolado, com o mesmo cancelamento e limites.
pub(crate) type Solve<'a> =
    dyn Fn(&solver::AnalysisInput) -> Result<solver::AnalysisResult, AppError> + 'a;

pub(crate) fn refusal_issue(
    r: &prumo_mechanics::declared::Refusal,
    ids: &[Uuid],
) -> TranslationIssue {
    issue(&r.code, r.message.clone(), ids)
}

/// Opções comuns que nenhuma análise das bases aceita: cada uma tem a sua
/// própria origem de ações.
pub(crate) fn common_refusals(base: &LinearAnalysisOptions, modal: bool) -> Vec<TranslationIssue> {
    let mut out = Vec::new();
    let mut loads = base.loads.clone();
    loads.tributary_surfaces.clear();
    if !loads.is_empty() {
        out.push(issue(
            "design_loads_come_from_actions",
            "As cargas vêm das ações cadastradas nas bases de cálculo; em `base.loads` só `tributary_surfaces` é aceito.",
            &[],
        ));
    }
    if base.dynamic.is_some() || base.modal.is_some() != modal {
        out.push(issue(
            if modal { "design_requires_modal" } else { "design_refuses_modal" },
            if modal {
                "Esta análise usa os modos próprios: informe `base.modal` e deixe `base.dynamic` vazio."
            } else {
                "Esta análise é estática: retire `base.modal` e `base.dynamic`."
            },
            &[],
        ));
    }
    out
}

fn basis_sources(project: &Project, sources: &mut BTreeSet<SourceKey>) -> Result<(), AppError> {
    if !project
        .extensions
        .contains_key(design_basis::DESIGN_BASIS_KEY)
    {
        return Ok(());
    }
    for id in design_basis::active_values(project)
        .map_err(invalid_input)?
        .into_keys()
        .chain(std::iter::once(project.id))
    {
        sources.insert(SourceKey {
            kind: SourceKind::DesignBasis,
            id,
        });
    }
    Ok(())
}

impl ProjectService {
    /// Bases gravadas e o que falta para concluir os casos.
    pub fn design_basis(&self) -> Result<DesignBasisReport, AppError> {
        self.grant.check_scope(AccessScope::Read)?;
        let project = self.read()?;
        self.grant.check_full_read(&project)?;
        Ok(DesignBasisReport {
            project_id: project.id,
            project_revision: project.revision,
            basis: design_basis::state(&project).map_err(invalid_input)?,
            issues: design_basis::review(&project).map_err(invalid_input)?,
            engineering_release: false,
        })
    }

    /// Pressões e resultantes de um vento em todas as direções, sem motor.
    pub fn wind_preview(&self, wind_id: Uuid) -> Result<WindPreview, AppError> {
        self.grant.check_scope(AccessScope::Read)?;
        self.grant.check_scope(AccessScope::Calculation)?;
        let project = self.read()?;
        self.grant.check_full_read(&project)?;
        actions::wind_preview(&project, wind_id)
    }

    pub fn run_design(
        &self,
        expected_revision: u64,
        request: DesignRequest,
        cancel: &AtomicBool,
    ) -> Result<DesignReport, AppError> {
        self.grant.check_scope(AccessScope::Read)?;
        self.grant.check_scope(AccessScope::Calculation)?;
        let project = self.read()?;
        self.grant.check_full_read(&project)?;
        if project.revision != expected_revision {
            return Err(AppError::Conflict {
                expected: expected_revision,
                actual: project.revision,
            });
        }
        let worker = std::cell::OnceCell::new();
        let solve = |input: &solver::AnalysisInput| -> Result<solver::AnalysisResult, AppError> {
            let path = match worker.get() {
                Some(path) => path,
                None => {
                    let found = match &self.solver_worker {
                        Some(path) => path.clone(),
                        None => installed_worker()?,
                    };
                    worker.get_or_init(|| found)
                }
            };
            Ok(run_worker(path, input, cancel, self.solver_limits)?)
        };
        let kind = request.kind();
        let request_sha256 = hash_bytes(&serde_json::to_vec(&request)?);
        let mut run = match &request {
            DesignRequest::Combinations(o) => combine::run(&project, o, &solve, cancel)?,
            DesignRequest::Stages(o) => staged::run(&project, o, &solve, cancel)?,
            DesignRequest::Gust(o) => lateral::run_gust(&project, o, &solve, cancel)?,
            DesignRequest::Tunnel(o) => lateral::run_tunnel(&project, o, &solve, cancel)?,
            DesignRequest::Seismic(o) => lateral::run_seismic(&project, o, &solve, cancel)?,
            DesignRequest::Checks(o) => checks::run(&project, o, &solve, cancel)?,
        };
        let mut report = DesignReport {
            kind,
            project_id: project.id,
            project_revision: project.revision,
            snapshot_sha256: model_snapshot(&project).map_err(invalid_input)?.sha256,
            request_sha256: request_sha256.clone(),
            status: run.status,
            issues: run.issues,
            outcome: run.outcome,
            result_sha256: None,
            record_id: None,
            recorded_revision: None,
            record_note: None,
            engineering_release: false,
        };
        match &report.outcome {
            None => {
                report.record_note =
                    Some("Pedido recusado ou sem solução; nada foi registrado.".into());
            }
            Some(outcome) => {
                let sha = hash_bytes(&serde_json::to_vec(outcome)?);
                report.result_sha256 = Some(sha.clone());
                if self.grant.allows(AccessScope::Model) && self.access == AccessMode::ReadWrite {
                    basis_sources(&project, &mut run.sources)?;
                    let payload =
                        InspectionPayload::DesignBasisRun(Box::new(DesignBasisRunSummary {
                            run: kind.name().into(),
                            status: report.status.clone(),
                            result_sha256: sha.clone(),
                            request_sha256: request_sha256.clone(),
                            engine_version: solver::ENGINE_VERSION.into(),
                            items: run.items,
                        }));
                    let operation = format!("design.{}", kind.name());
                    let (after, id) = self.commit_derived_result(
                        expected_revision,
                        &operation,
                        serde_json::json!({
                            "operation": operation,
                            "request_sha256": request_sha256,
                            "result_sha256": sha,
                        }),
                        |p| {
                            record_linear_analysis(
                                p,
                                format!("{} {}", kind.title(), report.status),
                                payload,
                                &run.sources,
                            )
                            .map_err(invalid_input)
                        },
                    )?;
                    report.record_id = Some(id);
                    report.recorded_revision = Some(after.revision);
                } else {
                    report.record_note = Some("Sessão sem escopo de modelo: o resumo não foi registrado no grafo de dependências; a atualidade é conferida pelo snapshot.".into());
                }
            }
        }
        if let Ok(mut last) = self.last_design.lock() {
            last.insert(kind, report.clone());
        }
        // Substitui sempre: um pedido recusado apaga o que havia para explorar.
        if let Ok(mut kept) = self.last_retained.lock() {
            match run.retained {
                Some(r) => kept.insert(kind, std::sync::Arc::new(r)),
                None => kept.remove(&kind),
            };
        }
        Ok(report)
    }

    /// Último resultado de cada tipo nesta sessão, com a atualidade conferida
    /// contra o projeto lido agora.
    pub fn last_design(&self, kind: DesignKind) -> Result<Option<LastDesign>, AppError> {
        self.grant.check_scope(AccessScope::Read)?;
        self.grant.check_scope(AccessScope::Calculation)?;
        let Some(report) = self
            .last_design
            .lock()
            .map_err(|_| AppError::InvalidInput("Estado da análise indisponível.".into()))?
            .get(&kind)
            .cloned()
        else {
            return Ok(None);
        };
        let project = self.read()?;
        self.grant.check_full_read(&project)?;
        if project.id != report.project_id {
            return Ok(None);
        }
        let current = match report.record_id {
            Some(id) => project
                .dependencies
                .results
                .iter()
                .find(|t| t.id == id)
                .is_some_and(|t| t.state == ResultState::Current),
            None => {
                report.outcome.is_some()
                    && project.revision == report.project_revision
                    && model_snapshot(&project).map_err(invalid_input)?.sha256
                        == report.snapshot_sha256
            }
        };
        Ok(Some(LastDesign {
            report,
            current,
            project_revision: project.revision,
        }))
    }
}
