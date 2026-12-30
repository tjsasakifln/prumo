//! Traceable model measurements and a directed dependency graph, never engineering approval.
use crate::canonical::{
    ModelSnapshot, canonical_json, digest, hash_bytes, model_snapshot, source_index_unchecked,
};
use crate::model::PhysicalRole;
use crate::{DomainError, Project, validate_name};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use uuid::Uuid;

pub const MAX_RESULTS: usize = 20_000;
pub const MAX_DEPENDENCY_EDGES: usize = 100_000;
pub const MAX_INVALIDATIONS: usize = 10_000;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    ProjectMetadata,
    Membership,
    Physical,
    PhysicalGeometry,
    AnalyticalNode,
    AnalyticalMember,
    Link,
    Material,
    Action,
    Environment,
    Port,
    Network,
    Connection,
    Coordinates,
    Georeference,
    Normative,
    GeometrySettings,
    CatalogEntry,
    Layout,
    AnalyticalRegion,
    MechanicalHypothesis,
    /// Declared actions, rules, stages, wind and seismic data (PRU-030 to
    /// PRU-035); under the identity of the project, their scope and order.
    DesignBasis,
    ParametricSet,
    ReviewAcknowledgement,
    DrawingReference,
    IfcReference,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SourceKey {
    pub kind: SourceKind,
    pub id: Uuid,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SourceDigest {
    pub source: SourceKey,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Dependency {
    Source {
        source: SourceKey,
        sha256: String,
    },
    Result {
        result_id: Uuid,
        payload_sha256: String,
    },
}

impl Dependency {
    pub fn source(
        source: SourceKey,
        index: &BTreeMap<SourceKey, String>,
    ) -> Result<Self, DomainError> {
        Ok(Self::Source {
            source,
            sha256: index
                .get(&source)
                .ok_or_else(|| invalid("Fonte de resultado inexistente."))?
                .clone(),
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultState {
    Current,
    Stale,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum InspectionPayload {
    PhysicalLength {
        object_id: Uuid,
        length_m: f64,
    },
    ModelSummary {
        physical_objects: usize,
        visual_objects: usize,
        analytical_members: usize,
        materials: usize,
        actions: usize,
        networks: usize,
        connections: usize,
        total_length_m: f64,
    },
    /// Summary of a linear static analysis run in the isolated worker (PRU-021).
    /// The complete result is identified by `result_sha256`; no state approves a design.
    LinearAnalysis {
        result_sha256: String,
        input_sha256: String,
        status: String,
        engine: String,
        engine_version: String,
        method: String,
        load_cases: usize,
        nodes: usize,
        members: usize,
        free_dofs: usize,
        diagnostics: usize,
        /// Largest relative force/moment unbalance over the cases; absent unless solved.
        max_equilibrium_error: Option<f64>,
        condition_estimate: Option<f64>,
        /// Flat shell elements generated from analytical surfaces (PRU-023).
        #[serde(default)]
        shell_elements: usize,
        /// Second-order option of the run (PRU-026); absent for a linear run.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        second_order: Option<Box<SecondOrderSummary>>,
        /// Modal option of the run (PRU-028); absent without modal analysis.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        modal: Option<Box<ModalSummary>>,
        /// Load balance ledger state and SHA-256 of its JSON (PRU-025); absent
        /// in older summaries and in mesh studies.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        load_balance: Option<Box<LoadBalanceStamp>>,
    },
    /// Summary of a physically nonlinear analysis (PRU-027), with its own
    /// method, controls and hypotheses: never shown as a linear analysis.
    PhysicalNonlinearAnalysis(Box<PhysicalNonlinearSummary>),
    /// Summary of a run over the design basis (PRU-030 to PRU-035).
    DesignBasisRun(Box<DesignBasisRunSummary>),
    /// Metadata for future producers; no public command accepts or approves this evidence.
    ExternalEvidence {
        artifact_sha256: String,
        media_type: String,
    },
}

/// What a second-order run assumed (PRU-026), recorded with its summary so
/// that the graph never shows it as a linear analysis.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SecondOrderSummary {
    /// `first_order`, `p_delta` or `corotational`.
    pub formulation: String,
    /// SHA-256 of the canonical JSON of the nonlinear settings (imperfections
    /// with their origin and justification included) and of the member
    /// behaviours sent to the engine.
    pub settings_sha256: String,
    /// Kinds of the imperfections applied, in the order given.
    pub imperfections: Vec<String>,
    /// Members with a state hypothesis (tension or compression only, cable).
    pub member_states: usize,
    /// First critical factor of each case, when a buckling analysis was
    /// requested and gave one; never a resistance check.
    pub first_critical_factors: Vec<Option<f64>>,
}

/// What a modal run assumed and gave (PRU-028). Frequencies are recorded only
/// for a converged report; a blocked state records none.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModalSummary {
    /// `converged`, `not_converged`, `no_mass`, `mechanism`, `limit_exceeded`,
    /// `cancelled` or `refused`.
    pub state: String,
    /// `consistent` or `lumped`.
    pub mass_matrix: String,
    /// SHA-256 of the canonical JSON of the modal settings, mass sources with
    /// their origin and participation criterion included.
    pub settings_sha256: String,
    pub requested_modes: u32,
    pub modes: usize,
    /// Mass sources declared (density, nodal, load case).
    pub mass_sources: usize,
    /// Total declared mass in X, Y and Z (kg), when converged.
    pub total_mass_kg: Option<[f64; 3]>,
    /// Lowest frequency (Hz), when converged.
    pub first_frequency_hz: Option<f64>,
    /// Registered participation criterion met, when converged.
    pub participation_criterion_met: Option<bool>,
}

impl ModalSummary {
    fn validate(&self) -> Result<(), DomainError> {
        validate_hash(&self.settings_sha256)?;
        let converged = self.state == "converged";
        let positive = |v: Option<f64>| v.is_none_or(|v| v.is_finite() && v > 0.0);
        if ![
            "converged",
            "not_converged",
            "no_mass",
            "mechanism",
            "limit_exceeded",
            "cancelled",
            "refused",
        ]
        .contains(&self.state.as_str())
            || !["consistent", "lumped"].contains(&self.mass_matrix.as_str())
            || self.requested_modes == 0
            || self.requested_modes > 10_000
            || self.modes > 10_000_000
            || self.mass_sources > 10_000_000
            || self.total_mass_kg.is_some_and(|m| {
                m.iter().any(|v| !v.is_finite() || *v < 0.0) || m.iter().all(|v| *v == 0.0)
            })
            || !positive(self.first_frequency_hz)
            || (!converged
                && (self.modes != 0
                    || self.total_mass_kg.is_some()
                    || self.first_frequency_hz.is_some()
                    || self.participation_criterion_met.is_some()))
            || (converged
                && (self.modes == 0
                    || self.total_mass_kg.is_none()
                    || self.first_frequency_hz.is_none()
                    || self.participation_criterion_met.is_none()))
        {
            return Err(invalid("Resumo modal inválido."));
        }
        Ok(())
    }
}

/// Record of a physically nonlinear analysis (PRU-027). The complete result
/// is identified by `result_sha256`; no state approves a design.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PhysicalNonlinearSummary {
    pub result_sha256: String,
    pub input_sha256: String,
    /// `solved`, `not_converged`, `unstable`, `outside_domain`, `refused`,
    /// `cancelled` or `limit_exceeded`.
    pub status: String,
    pub engine: String,
    pub engine_version: String,
    pub method: String,
    pub force_tolerance: f64,
    pub displacement_tolerance: f64,
    pub energy_tolerance: f64,
    pub max_iterations: u32,
    pub max_bisections: u32,
    /// SHA-256 of the canonical JSON of the laws, fiber sections, nonlinear
    /// members and springs sent to the engine.
    pub hypotheses_sha256: String,
    pub paths: usize,
    pub stages: usize,
    pub section_studies: usize,
    /// Some path left the elastic range of a law with memory.
    pub path_dependent: bool,
    pub free_dofs: usize,
    pub diagnostics: usize,
}

impl PhysicalNonlinearSummary {
    fn validate(&self) -> Result<(), DomainError> {
        validate_hash(&self.result_sha256)?;
        validate_hash(&self.input_sha256)?;
        validate_hash(&self.hypotheses_sha256)?;
        validate_name(&self.engine)?;
        validate_name(&self.engine_version)?;
        let tolerance = |v: f64, cap: f64| v.is_finite() && v > 0.0 && v <= cap;
        if ![
            "solved",
            "not_converged",
            "unstable",
            "outside_domain",
            "refused",
            "cancelled",
            "limit_exceeded",
        ]
        .contains(&self.status.as_str())
            || self.method.is_empty()
            || self.method.chars().count() > 1_000
            || !tolerance(self.force_tolerance, 1.0e-6)
            || !tolerance(self.displacement_tolerance, 1.0e-3)
            || !tolerance(self.energy_tolerance, 1.0e-3)
            || [
                self.paths,
                self.stages,
                self.section_studies,
                self.free_dofs,
                self.diagnostics,
            ]
            .into_iter()
            .any(|count| count > 10_000_000)
        {
            return Err(invalid("Resumo de análise não linear física inválido."));
        }
        Ok(())
    }
}

/// Record of a run over the design basis: combinations, construction stages,
/// gust response, tunnel data or seismic action. The complete report is
/// identified by `result_sha256`; no state approves a design.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesignBasisRunSummary {
    /// `combinations`, `stages`, `gust`, `tunnel`, `seismic` or `checks`.
    pub run: String,
    pub status: String,
    pub result_sha256: String,
    pub request_sha256: String,
    pub engine_version: String,
    /// Combinations, stages, modes, channels or storeys.
    pub items: usize,
}

impl DesignBasisRunSummary {
    fn validate(&self) -> Result<(), DomainError> {
        validate_hash(&self.result_sha256)?;
        validate_hash(&self.request_sha256)?;
        validate_name(&self.status)?;
        validate_name(&self.engine_version)?;
        if ![
            "combinations",
            "stages",
            "gust",
            "tunnel",
            "seismic",
            "checks",
        ]
        .contains(&self.run.as_str())
            || self.items > 10_000_000
        {
            return Err(invalid("Resumo de análise das bases de cálculo inválido."));
        }
        Ok(())
    }
}

impl SecondOrderSummary {
    fn validate(&self) -> Result<(), DomainError> {
        validate_hash(&self.settings_sha256)?;
        if !["first_order", "p_delta", "corotational"].contains(&self.formulation.as_str())
            || self.imperfections.len() > 1_000
            || self.imperfections.iter().any(|k| {
                !["global_sway", "member_bow", "modal", "notional_loads"].contains(&k.as_str())
            })
            || self.member_states > 10_000_000
            || self.first_critical_factors.len() > 10_000_000
            || self
                .first_critical_factors
                .iter()
                .flatten()
                .any(|f| !f.is_finite() || *f <= 0.0)
        {
            return Err(invalid("Resumo de segunda ordem inválido."));
        }
        Ok(())
    }
}

/// Load balance ledger stamp kept in a linear analysis summary (PRU-025).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LoadBalanceStamp {
    /// `closed`, `not_closed`, `no_load` or `not_available`.
    pub status: String,
    /// SHA-256 of the ledger JSON returned with the analysis report.
    pub sha256: String,
}

impl InspectionPayload {
    fn validate(&self) -> Result<(), DomainError> {
        let length = match self {
            Self::PhysicalLength {
                object_id,
                length_m,
            } => {
                if object_id.is_nil() || *length_m <= 0.0 {
                    return Err(invalid("Medida geométrica inválida."));
                }
                Some(*length_m)
            }
            Self::ModelSummary {
                physical_objects,
                visual_objects,
                analytical_members,
                materials,
                actions,
                networks,
                connections,
                total_length_m,
            } => {
                if visual_objects > physical_objects
                    || [
                        physical_objects,
                        analytical_members,
                        materials,
                        actions,
                        networks,
                        connections,
                    ]
                    .into_iter()
                    .any(|count| *count > 160_000)
                {
                    return Err(invalid("Contagem de inspeção inválida."));
                }
                Some(*total_length_m)
            }
            Self::LinearAnalysis {
                result_sha256,
                input_sha256,
                status,
                engine,
                engine_version,
                method,
                load_cases,
                nodes,
                members,
                free_dofs,
                diagnostics,
                max_equilibrium_error,
                condition_estimate,
                shell_elements,
                second_order,
                modal,
                load_balance,
            } => {
                validate_hash(result_sha256)?;
                if let Some(second_order) = second_order {
                    second_order.validate()?;
                }
                if let Some(modal) = modal {
                    modal.validate()?;
                }
                validate_hash(input_sha256)?;
                if let Some(stamp) = load_balance {
                    validate_hash(&stamp.sha256)?;
                    if !["closed", "not_closed", "no_load", "not_available"]
                        .contains(&stamp.status.as_str())
                    {
                        return Err(invalid("Estado do livro de balanço inválido."));
                    }
                }
                validate_name(engine)?;
                validate_name(engine_version)?;
                if ![
                    "solved",
                    "singular_mechanism",
                    "ill_conditioned",
                    "refused",
                    "cancelled",
                    "limit_exceeded",
                    // Segunda ordem (PRU-026): nunca aprovados.
                    "not_converged",
                    "unstable",
                    // Estudo de malha (PRU-023): o estado do estudo, não o do
                    // nível mais fino, para não parecer resultado aprovado.
                    "mesh_study_converged",
                    "mesh_study_not_converged",
                ]
                .contains(&status.as_str())
                    || method.is_empty()
                    || method.chars().count() > 1_000
                    || [
                        load_cases,
                        nodes,
                        members,
                        free_dofs,
                        diagnostics,
                        shell_elements,
                    ]
                    .into_iter()
                    .any(|count| *count > 10_000_000)
                    || max_equilibrium_error
                        .is_some_and(|e| !e.is_finite() || !(0.0..=1.0).contains(&e))
                    || condition_estimate.is_some_and(|c| !c.is_finite() || c < 0.0)
                    || (!matches!(
                        status.as_str(),
                        "solved" | "mesh_study_converged" | "mesh_study_not_converged"
                    ) && max_equilibrium_error.is_some())
                {
                    return Err(invalid("Resumo de análise linear inválido."));
                }
                None
            }
            Self::DesignBasisRun(summary) => {
                summary.validate()?;
                None
            }
            Self::PhysicalNonlinearAnalysis(summary) => {
                summary.validate()?;
                None
            }
            Self::ExternalEvidence {
                artifact_sha256,
                media_type,
            } => {
                validate_hash(artifact_sha256)?;
                validate_name(media_type)?;
                None
            }
        };
        if length.is_some_and(|length| !length.is_finite() || !(0.0..=1.0e15).contains(&length)) {
            return Err(invalid(
                "Comprimento de inspeção não finito ou fora do domínio.",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResultTrace {
    pub id: Uuid,
    pub name: String,
    pub producer: String,
    pub input_revision: u64,
    pub created_revision: u64,
    pub input_snapshot_sha256: String,
    pub dependencies: Vec<Dependency>,
    pub payload: InspectionPayload,
    pub payload_sha256: String,
    pub state: ResultState,
    pub invalidated_revision: Option<u64>,
    pub engineering_release: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SourceChange {
    pub source: SourceKey,
    pub before_sha256: Option<String>,
    pub after_sha256: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InvalidationEvent {
    pub id: Uuid,
    pub revision: u64,
    pub actor: String,
    pub reason: String,
    pub changes: Vec<SourceChange>,
    pub result_ids: Vec<Uuid>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DependencyGraph {
    pub snapshots: BTreeMap<String, ModelSnapshot>,
    pub results: Vec<ResultTrace>,
    pub invalidations: Vec<InvalidationEvent>,
}

fn invalid(message: &str) -> DomainError {
    DomainError::InvalidDependency(message.into())
}

fn validate_hash(hash: &str) -> Result<(), DomainError> {
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Err(invalid(
            "A identidade do conteúdo deve ser SHA-256 hexadecimal.",
        ))
    } else {
        Ok(())
    }
}

impl DependencyGraph {
    pub fn validate(
        &self,
        revision: u64,
        sources: &BTreeMap<SourceKey, String>,
    ) -> Result<(), DomainError> {
        if self.results.len() > MAX_RESULTS
            || self.invalidations.len() > MAX_INVALIDATIONS
            || self
                .results
                .iter()
                .map(|result| result.dependencies.len())
                .sum::<usize>()
                > MAX_DEPENDENCY_EDGES
        {
            return Err(invalid(
                "O grafo excede os limites de resultados, relações ou histórico.",
            ));
        }
        let source_ids: BTreeSet<_> = sources.keys().map(|source| source.id).collect();
        let project_id = sources
            .keys()
            .find(|source| source.kind == SourceKind::ProjectMetadata)
            .map(|source| source.id)
            .ok_or_else(|| invalid("Identidade do projeto ausente."))?;
        let mut historical_sources = BTreeMap::new();
        for (hash, snapshot) in &self.snapshots {
            validate_hash(hash)?;
            let value: serde_json::Value = serde_json::from_str(&snapshot.canonical_json)
                .map_err(|_| invalid("Conteúdo de snapshot inválido."))?;
            if snapshot.version != 1
                || snapshot.project_id != project_id
                || snapshot.source_revision == 0
                || snapshot.source_revision > revision
                || snapshot.sha256 != *hash
                || hash_bytes(snapshot.canonical_json.as_bytes()) != *hash
                || canonical_json(&value)? != snapshot.canonical_json
                || value.get("source_digests")
                    != Some(
                        &serde_json::to_value(&snapshot.sources)
                            .map_err(|_| invalid("Índice histórico não serializável."))?,
                    )
            {
                return Err(invalid(
                    "Snapshot histórico perdeu identidade ou conteúdo canônico.",
                ));
            }
            let mut indexed_sources = BTreeMap::new();
            for source in &snapshot.sources {
                validate_hash(&source.sha256)?;
                if source.source.id.is_nil()
                    || indexed_sources
                        .insert(source.source, source.sha256.as_str())
                        .is_some()
                {
                    return Err(invalid("Fonte histórica nula ou duplicada."));
                }
            }
            historical_sources.insert(hash.as_str(), indexed_sources);
        }
        let by_id: BTreeMap<_, _> = self
            .results
            .iter()
            .map(|result| (result.id, result))
            .collect();
        if by_id.len() != self.results.len() {
            return Err(invalid("Resultado com identidade repetida."));
        }
        let mut indegree = BTreeMap::new();
        let mut children: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
        for result in &self.results {
            if result.id.is_nil()
                || source_ids.contains(&result.id)
                || result.input_revision == 0
                || result.input_revision > result.created_revision
                || result.created_revision > revision
                || result.engineering_release
            {
                return Err(invalid(
                    "Identidade, revisão ou estado de resultado inválido.",
                ));
            }
            validate_name(&result.name)?;
            validate_name(&result.producer)?;
            validate_hash(&result.input_snapshot_sha256)?;
            validate_hash(&result.payload_sha256)?;
            let snapshot = self
                .snapshots
                .get(&result.input_snapshot_sha256)
                .ok_or_else(|| invalid("Resultado sem snapshot imutável de origem."))?;
            if snapshot.source_revision > result.input_revision {
                return Err(invalid("Snapshot posterior à base do resultado."));
            }
            let snapshot_sources = historical_sources
                .get(result.input_snapshot_sha256.as_str())
                .ok_or_else(|| invalid("Índice histórico do resultado ausente."))?;
            result.payload.validate()?;
            if digest(&result.payload)? != result.payload_sha256 {
                return Err(invalid("O conteúdo do resultado foi alterado."));
            }
            match (result.state, result.invalidated_revision) {
                (ResultState::Current, None) => {}
                (ResultState::Stale, Some(at))
                    if at >= result.created_revision && at <= revision => {}
                _ => return Err(invalid("Estado de obsolescência incoerente.")),
            }
            if result.dependencies.is_empty() {
                return Err(invalid("Resultado sem dependências declaradas."));
            }
            let mut seen_sources = BTreeSet::new();
            let mut seen_results = BTreeSet::new();
            let mut degree = 0usize;
            for dependency in &result.dependencies {
                match dependency {
                    Dependency::Source { source, sha256 } => {
                        validate_hash(sha256)?;
                        if source.id.is_nil() || !seen_sources.insert(*source) {
                            return Err(invalid("Fonte nula ou repetida."));
                        }
                        if snapshot_sources.get(source).copied() != Some(sha256.as_str()) {
                            return Err(invalid(
                                "Dependência diverge do snapshot imutável de origem.",
                            ));
                        }
                        if result.state == ResultState::Current
                            && sources.get(source) != Some(sha256)
                        {
                            return Err(invalid(
                                "Um resultado atual usa uma fonte ausente ou alterada.",
                            ));
                        }
                    }
                    Dependency::Result {
                        result_id,
                        payload_sha256,
                    } => {
                        validate_hash(payload_sha256)?;
                        let parent = by_id
                            .get(result_id)
                            .ok_or_else(|| invalid("Dependência de resultado órfã."))?;
                        if !seen_results.insert(*result_id)
                            || parent.payload_sha256 != *payload_sha256
                            || parent.created_revision > result.created_revision
                            || (result.state == ResultState::Current
                                && parent.state != ResultState::Current)
                        {
                            return Err(invalid(
                                "Dependência de resultado inválida ou desatualizada.",
                            ));
                        }
                        degree += 1;
                        children.entry(*result_id).or_default().push(result.id);
                    }
                }
            }
            indegree.insert(result.id, degree);
        }
        // Iterative traversal also bounds stack usage for deliberately deep hostile graphs.
        let mut ready: VecDeque<Uuid> = indegree
            .iter()
            .filter(|(_, degree)| **degree == 0)
            .map(|(id, _)| *id)
            .collect();
        let mut visited = 0;
        while let Some(id) = ready.pop_front() {
            visited += 1;
            if let Some(dependents) = children.get(&id) {
                for child in dependents {
                    let degree = indegree
                        .get_mut(child)
                        .ok_or_else(|| invalid("Grafo inconsistente."))?;
                    *degree -= 1;
                    if *degree == 0 {
                        ready.push_back(*child);
                    }
                }
            }
        }
        if visited != self.results.len() {
            return Err(invalid("Ciclo no grafo de dependências de resultados."));
        }
        let mut event_ids = BTreeSet::new();
        let mut invalidation_causes = BTreeSet::new();
        for event in &self.invalidations {
            if event.id.is_nil()
                || !event_ids.insert(event.id)
                || by_id.contains_key(&event.id)
                || source_ids.contains(&event.id)
                || event.revision == 0
                || event.revision > revision
                || event.changes.is_empty()
                || event.result_ids.is_empty()
            {
                return Err(invalid("Evento de invalidação inválido."));
            }
            validate_name(&event.actor)?;
            validate_name(&event.reason)?;
            let mut changed = BTreeSet::new();
            for change in &event.changes {
                if change.source.id.is_nil()
                    || !changed.insert(change.source)
                    || change.before_sha256 == change.after_sha256
                {
                    return Err(invalid("Alteração de fonte inválida."));
                }
                for hash in [&change.before_sha256, &change.after_sha256]
                    .into_iter()
                    .flatten()
                {
                    validate_hash(hash)?;
                }
            }
            let mut affected = BTreeSet::new();
            for id in &event.result_ids {
                let result = by_id
                    .get(id)
                    .ok_or_else(|| invalid("Evento aponta resultado inexistente."))?;
                if !affected.insert(*id)
                    || result.created_revision > event.revision
                    || result.state != ResultState::Stale
                {
                    return Err(invalid("Evento de invalidação contradiz o resultado."));
                }
                invalidation_causes.insert((*id, event.revision));
            }
        }
        for result in self
            .results
            .iter()
            .filter(|result| result.state == ResultState::Stale)
        {
            if !result
                .invalidated_revision
                .is_some_and(|at| invalidation_causes.contains(&(result.id, at)))
            {
                return Err(invalid("Resultado obsoleto sem causa rastreável."));
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record(
        &mut self,
        name: String,
        producer: String,
        input_revision: u64,
        created_revision: u64,
        input_snapshot_sha256: String,
        dependencies: Vec<Dependency>,
        payload: InspectionPayload,
    ) -> Result<Uuid, DomainError> {
        if self.results.len() >= MAX_RESULTS {
            return Err(invalid("Limite de resultados atingido."));
        }
        if !self.snapshots.contains_key(&input_snapshot_sha256) {
            return Err(invalid("Capture o snapshot antes do resultado."));
        }
        payload.validate()?;
        let id = Uuid::new_v4();
        self.results.push(ResultTrace {
            id,
            name,
            producer,
            input_revision,
            created_revision,
            input_snapshot_sha256,
            dependencies,
            payload_sha256: digest(&payload)?,
            payload,
            state: ResultState::Current,
            invalidated_revision: None,
            engineering_release: false,
        });
        Ok(id)
    }

    pub fn invalidate_changes(
        &mut self,
        before: &BTreeMap<SourceKey, String>,
        after: &BTreeMap<SourceKey, String>,
        revision: u64,
        actor: &str,
        reason: &str,
    ) -> Result<(), DomainError> {
        let keys: BTreeSet<_> = before.keys().chain(after.keys()).copied().collect();
        let changes: Vec<_> = keys
            .into_iter()
            .filter(|key| before.get(key) != after.get(key))
            .map(|source| SourceChange {
                source,
                before_sha256: before.get(&source).cloned(),
                after_sha256: after.get(&source).cloned(),
            })
            .collect();
        let changed: BTreeSet<_> = changes.iter().map(|change| change.source).collect();
        let mut affected = BTreeSet::new();
        for result in &self.results {
            if result.dependencies.iter().any(|dependency| matches!(dependency, Dependency::Source {source, ..} if changed.contains(source))) {
                affected.insert(result.id);
            }
        }
        let mut children: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
        for result in &self.results {
            for dependency in &result.dependencies {
                if let Dependency::Result { result_id, .. } = dependency {
                    children.entry(*result_id).or_default().push(result.id);
                }
            }
        }
        let mut ready: VecDeque<_> = affected.iter().copied().collect();
        while let Some(id) = ready.pop_front() {
            if let Some(dependents) = children.get(&id) {
                for child in dependents {
                    if affected.insert(*child) {
                        ready.push_back(*child);
                    }
                }
            }
        }
        if affected.is_empty() {
            return Ok(());
        }
        if self.invalidations.len() >= MAX_INVALIDATIONS {
            return Err(invalid("Limite de histórico de invalidação atingido."));
        }
        for result in &mut self.results {
            if affected.contains(&result.id) {
                result.state = ResultState::Stale;
                result.invalidated_revision.get_or_insert(revision);
            }
        }
        self.invalidations.push(InvalidationEvent {
            id: Uuid::new_v4(),
            revision,
            actor: actor.into(),
            reason: reason.into(),
            changes,
            result_ids: affected.into_iter().collect(),
        });
        Ok(())
    }
}

/// Produces real geometric measurements. It does not verify a structural design.
pub fn inspect_model(project: &mut Project) -> Result<(), DomainError> {
    let snapshot = model_snapshot(project)?;
    let index = source_index_unchecked(project)?;
    let created_revision = project
        .revision
        .checked_add(1)
        .ok_or_else(|| invalid("Limite de revisão atingido."))?;
    let mut ordered: Vec<_> = project.objects.iter().collect();
    ordered.sort_by_key(|object| object.id);
    let mut graph = project.dependencies.clone();
    graph
        .snapshots
        .entry(snapshot.sha256.clone())
        .or_insert_with(|| snapshot.clone());
    let mut summary_dependencies = vec![Dependency::source(
        SourceKey {
            kind: SourceKind::Membership,
            id: project.id,
        },
        &index,
    )?];
    let mut total = 0.0;
    let mut correction = 0.0;
    for object in &ordered {
        let length_m = object.length_m();
        // Stable UUID order and compensated addition avoid storage-order dependent totals.
        let adjusted = length_m - correction;
        let next = total + adjusted;
        correction = (next - total) - adjusted;
        total = next;
        let dependencies = vec![
            Dependency::source(
                SourceKey {
                    kind: SourceKind::PhysicalGeometry,
                    id: object.id,
                },
                &index,
            )?,
            Dependency::source(
                SourceKey {
                    kind: SourceKind::Coordinates,
                    id: project.id,
                },
                &index,
            )?,
        ];
        let id = graph.record(
            format!(
                "Comprimento: {}",
                object.name.chars().take(140).collect::<String>()
            ),
            "prumo-model-inspection/1".into(),
            project.revision,
            created_revision,
            snapshot.sha256.clone(),
            dependencies,
            InspectionPayload::PhysicalLength {
                object_id: object.id,
                length_m,
            },
        )?;
        let result = graph
            .results
            .last()
            .ok_or_else(|| invalid("Resultado de inspeção ausente."))?;
        summary_dependencies.push(Dependency::Result {
            result_id: id,
            payload_sha256: result.payload_sha256.clone(),
        });
    }
    graph.record(
        "Resumo geométrico do modelo".into(),
        "prumo-model-inspection/1".into(),
        project.revision,
        created_revision,
        snapshot.sha256,
        summary_dependencies,
        InspectionPayload::ModelSummary {
            physical_objects: ordered.len(),
            visual_objects: ordered
                .iter()
                .filter(|object| object.role == PhysicalRole::VisualOnly)
                .count(),
            analytical_members: project.model.analytical_members.len(),
            materials: project.model.materials.len(),
            actions: project.model.actions.len(),
            networks: project.networks.len(),
            connections: project.connections.len(),
            total_length_m: total,
        },
    )?;
    graph.validate(created_revision, &index)?;
    project.dependencies = graph;
    Ok(())
}

/// Records a linear analysis summary computed from the current project, with
/// its immutable snapshot and the exact sources it used. Any later change of a
/// listed source marks the record stale. It is not a model edit.
pub fn record_linear_analysis(
    project: &mut Project,
    name: String,
    payload: InspectionPayload,
    sources: &BTreeSet<SourceKey>,
) -> Result<Uuid, DomainError> {
    if !matches!(
        payload,
        InspectionPayload::LinearAnalysis { .. }
            | InspectionPayload::PhysicalNonlinearAnalysis(_)
            | InspectionPayload::DesignBasisRun(_)
    ) || sources.is_empty()
    {
        return Err(invalid(
            "Registro de análise linear sem resumo ou sem fontes.",
        ));
    }
    let snapshot = model_snapshot(project)?;
    let index = source_index_unchecked(project)?;
    let created_revision = project
        .revision
        .checked_add(1)
        .ok_or_else(|| invalid("Limite de revisão atingido."))?;
    let mut graph = project.dependencies.clone();
    graph
        .snapshots
        .entry(snapshot.sha256.clone())
        .or_insert_with(|| snapshot.clone());
    let dependencies = sources
        .iter()
        .map(|source| Dependency::source(*source, &index))
        .collect::<Result<Vec<_>, _>>()?;
    let id = graph.record(
        name,
        "prumo-solver-worker/1".into(),
        project.revision,
        created_revision,
        snapshot.sha256,
        dependencies,
        payload,
    )?;
    graph.validate(created_revision, &index)?;
    project.dependencies = graph;
    Ok(id)
}

#[cfg(test)]
mod modal_summary_tests {
    use super::ModalSummary;

    fn converged() -> ModalSummary {
        ModalSummary {
            state: "converged".into(),
            mass_matrix: "consistent".into(),
            settings_sha256: "0".repeat(64),
            requested_modes: 2,
            modes: 2,
            mass_sources: 1,
            total_mass_kg: Some([628.0, 628.0, 628.0]),
            first_frequency_hz: Some(10.2),
            participation_criterion_met: Some(true),
        }
    }

    /// PRU-028: um resumo bloqueado nunca guarda frequência, massa ou
    /// participação; um convergido sempre guarda.
    #[test]
    fn blocked_modal_summary_never_records_values() {
        assert!(converged().validate().is_ok());
        let mut blocked = converged();
        blocked.state = "not_converged".into();
        assert!(blocked.validate().is_err());
        blocked.modes = 0;
        blocked.total_mass_kg = None;
        blocked.first_frequency_hz = None;
        assert!(blocked.validate().is_err(), "participação ainda presente");
        blocked.participation_criterion_met = None;
        assert!(blocked.validate().is_ok());
        let mut missing = converged();
        missing.first_frequency_hz = None;
        assert!(missing.validate().is_err());
        let mut negative = converged();
        negative.total_mass_kg = Some([-1.0, 628.0, 628.0]);
        assert!(negative.validate().is_err());
        let mut zero = converged();
        zero.first_frequency_hz = Some(0.0);
        assert!(zero.validate().is_err());
    }
}
