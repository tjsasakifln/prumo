//! PRU-020: model review and guided flow before calculation.
//!
//! The review reads the model and reports findings per step (project,
//! geometry, restraints, materials, actions, review), each with cause,
//! location, impact and alternatives. Three severities exist:
//! - `blocker`: cannot be acknowledged; it must be corrected;
//! - `confirm`: may be legitimate; it needs a justified acknowledgement;
//! - `information`: shown, never blocks.
//!
//! Finishing the review never approves a calculation: while no resistance
//! verification exists, `design_unavailable` stays a blocker and validated emission is
//! never allowed. The review never changes the model; acknowledgements are
//! traceable sources stored under `prumo.review.v1`.
use crate::framing::{self, MemberKind};
use crate::mechanics::{self, Severity as MechanicsSeverity, SupportCondition};
use crate::model::record_identity;
use crate::{DomainError, Project, patterns, surfaces, validate_name};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub const REVIEW_KEY: &str = "prumo.review.v1";
const MAX_ACKNOWLEDGEMENTS: usize = 10_000;
const MAX_LOCATIONS: usize = 50;
/// Two analytical members whose end points coincide within this distance are
/// duplicates. It is a modelling tolerance, not an engineering one.
const DUPLICATE_TOLERANCE_M: f64 = 1e-6;

fn invalid(message: impl Into<String>) -> DomainError {
    DomainError::InvalidModel(message.into())
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Project,
    Geometry,
    Restraints,
    Materials,
    Actions,
    Review,
}

impl Step {
    pub const ALL: [Step; 6] = [
        Step::Project,
        Step::Geometry,
        Step::Restraints,
        Step::Materials,
        Step::Actions,
        Step::Review,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Step::Project => "Projeto",
            Step::Geometry => "Geometria",
            Step::Restraints => "Vínculos",
            Step::Materials => "Materiais",
            Step::Actions => "Ações",
            Step::Review => "Revisão",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Blocker,
    Confirm,
    Information,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Blocked,
    AwaitingConfirmation,
    Complete,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Location {
    pub id: Uuid,
    pub name: String,
    pub kind: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Acknowledgement {
    pub id: Uuid,
    pub fingerprint: String,
    pub code: String,
    pub justification: String,
    pub actor: String,
    pub revision: u64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewState {
    pub acknowledgements: Vec<Acknowledgement>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    /// Stable for the same defect on the same entities; changes when they do.
    pub fingerprint: String,
    pub code: String,
    pub severity: Severity,
    pub step: Step,
    pub title: String,
    pub cause: String,
    pub locations: Vec<Location>,
    /// Number of locations beyond those listed.
    pub more_locations: usize,
    pub impact: String,
    pub alternatives: Vec<String>,
    pub acknowledgement: Option<Acknowledgement>,
}

impl Finding {
    /// A blocker always blocks; a confirmation blocks until acknowledged.
    pub fn blocks(&self) -> bool {
        match self.severity {
            Severity::Blocker => true,
            Severity::Confirm => self.acknowledgement.is_none(),
            Severity::Information => false,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StepReport {
    pub step: Step,
    pub label: String,
    pub status: StepStatus,
    pub blockers: usize,
    pub awaiting_confirmation: usize,
    pub information: usize,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewReport {
    pub project_id: Uuid,
    pub revision: u64,
    pub steps: Vec<StepReport>,
    /// First step that is not complete, in wizard order.
    pub current_step: Step,
    /// Ordered by severity, then step.
    pub findings: Vec<Finding>,
    /// True when only the missing calculation remains. Never an approval.
    pub ready_for_calculation: bool,
    /// Always false in this version: no calculation exists to validate.
    pub validated_emission_allowed: bool,
    pub calculation_available: bool,
    /// Acknowledgements whose finding no longer exists (kept for audit).
    pub obsolete_acknowledgements: Vec<Acknowledgement>,
    pub notice: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReviewEdit {
    /// Accepts a `confirm` finding with a justification. Blockers are refused.
    Acknowledge {
        id: Uuid,
        fingerprint: String,
        justification: String,
    },
    /// Withdraws an acknowledgement; the finding blocks again.
    Withdraw { id: Uuid },
}

pub fn state(project: &Project) -> Result<ReviewState, DomainError> {
    project.extensions.get(REVIEW_KEY).map_or_else(
        || Ok(ReviewState::default()),
        |value| serde_json::from_value(value.clone()).map_err(|e| invalid(e.to_string())),
    )
}

fn store(project: &mut Project, state: &ReviewState) -> Result<(), DomainError> {
    if state.acknowledgements.is_empty() {
        project.extensions.remove(REVIEW_KEY);
    } else {
        project.extensions.insert(
            REVIEW_KEY.into(),
            serde_json::to_value(state).map_err(|e| invalid(e.to_string()))?,
        );
    }
    Ok(())
}

pub fn register_ids(project: &Project, ids: &mut BTreeSet<Uuid>) -> Result<(), DomainError> {
    for ack in state(project)?.acknowledgements {
        crate::insert_id(ids, ack.id)?;
    }
    Ok(())
}

pub fn active_values(project: &Project) -> Result<BTreeMap<Uuid, serde_json::Value>, DomainError> {
    state(project)?
        .acknowledgements
        .iter()
        .map(|ack| {
            Ok((
                ack.id,
                serde_json::to_value(ack).map_err(|e| invalid(e.to_string()))?,
            ))
        })
        .collect()
}

fn validate_justification(text: &str) -> Result<(), DomainError> {
    let trimmed = text.trim();
    if trimmed.chars().count() < 10 || trimmed.chars().count() > 2000 {
        return Err(invalid(
            "Justifique a confirmação com 10 a 2000 caracteres: por que a situação é intencional.",
        ));
    }
    Ok(())
}

pub fn validate_project(project: &Project) -> Result<(), DomainError> {
    let state = state(project)?;
    if state.acknowledgements.len() > MAX_ACKNOWLEDGEMENTS {
        return Err(DomainError::ModelLimit);
    }
    let mut fingerprints = BTreeSet::new();
    for ack in &state.acknowledgements {
        validate_justification(&ack.justification)?;
        validate_name(&ack.actor)?;
        validate_name(&ack.code)?;
        if ack.fingerprint.len() != 64 || !ack.fingerprint.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid(
                "Confirmação de revisão com impressão digital inválida.",
            ));
        }
        if !fingerprints.insert(ack.fingerprint.clone()) {
            return Err(invalid("A mesma situação foi confirmada duas vezes."));
        }
    }
    Ok(())
}

pub fn apply(
    project: &mut Project,
    edit: ReviewEdit,
    actor: &str,
    revision: u64,
) -> Result<(), DomainError> {
    let mut state = state(project)?;
    match edit {
        ReviewEdit::Acknowledge {
            id,
            fingerprint,
            justification,
        } => {
            if id.is_nil() || project.model.identities.contains_key(&id) {
                return Err(DomainError::DuplicateIdentity(id));
            }
            validate_justification(&justification)?;
            let report = report(project)?;
            let finding = report
                .findings
                .iter()
                .find(|f| f.fingerprint == fingerprint)
                .ok_or_else(|| {
                    invalid("A situação a confirmar não existe mais na revisão atual. Atualize a revisão.")
                })?;
            match finding.severity {
                Severity::Blocker => {
                    return Err(invalid(format!(
                        "'{}' é um impedimento e não pode ser confirmado: corrija o modelo. {}",
                        finding.title,
                        finding.alternatives.join(" ")
                    )));
                }
                Severity::Information => {
                    return Err(invalid("Informações não exigem confirmação."));
                }
                Severity::Confirm => {}
            }
            if finding.acknowledgement.is_some() {
                return Err(invalid("Esta situação já está confirmada."));
            }
            state.acknowledgements.push(Acknowledgement {
                id,
                fingerprint,
                code: finding.code.clone(),
                justification: justification.trim().to_owned(),
                actor: actor.to_owned(),
                revision,
            });
            record_identity(project, id, actor, revision, false)?;
        }
        ReviewEdit::Withdraw { id } => {
            let before = state.acknowledgements.len();
            state.acknowledgements.retain(|a| a.id != id);
            if before == state.acknowledgements.len() {
                return Err(DomainError::UnknownReference(id));
            }
            project
                .model
                .identities
                .get_mut(&id)
                .ok_or(DomainError::UnknownReference(id))?
                .retired_revision = Some(revision);
        }
    }
    store(project, &state)
}

struct Builder<'a> {
    project: &'a Project,
    findings: Vec<Finding>,
    /// Physical owner (framing object) of each analytical member.
    owner: BTreeMap<Uuid, (Uuid, String)>,
}

impl Builder<'_> {
    fn member_location(&self, member: Uuid) -> Location {
        if let Some((id, name)) = self.owner.get(&member) {
            return Location {
                id: *id,
                name: name.clone(),
                kind: "peça".into(),
            };
        }
        let name = self
            .project
            .model
            .analytical_members
            .iter()
            .find(|m| m.id == member)
            .map_or_else(|| member.to_string(), |m| m.name.clone());
        Location {
            id: member,
            name,
            kind: "barra analítica".into(),
        }
    }

    fn node_location(&self, node: Uuid) -> Location {
        let name = self
            .project
            .model
            .analytical_nodes
            .iter()
            .find(|n| n.id == node)
            .map_or_else(|| node.to_string(), |n| n.name.clone());
        Location {
            id: node,
            name,
            kind: "nó".into(),
        }
    }

    fn entity_location(&self, id: Uuid) -> Location {
        if let Some(object) = self.project.objects.iter().find(|o| o.id == id) {
            return Location {
                id,
                name: object.name.clone(),
                kind: "peça".into(),
            };
        }
        if self
            .project
            .model
            .analytical_nodes
            .iter()
            .any(|n| n.id == id)
        {
            return self.node_location(id);
        }
        if self
            .project
            .model
            .analytical_members
            .iter()
            .any(|m| m.id == id)
        {
            return self.member_location(id);
        }
        if let Some(action) = self.project.model.actions.iter().find(|a| a.id == id) {
            return Location {
                id,
                name: action.name.clone(),
                kind: "ação".into(),
            };
        }
        Location {
            id,
            name: id.to_string(),
            kind: "entidade".into(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        code: &str,
        severity: Severity,
        step: Step,
        title: String,
        cause: String,
        mut locations: Vec<Location>,
        detail: &str,
        impact: &str,
        alternatives: &[&str],
    ) {
        // Deduplicate by id, keep order; the fingerprint uses the sorted ids.
        let mut seen = BTreeSet::new();
        locations.retain(|l| seen.insert(l.id));
        let mut hasher = Sha256::new();
        hasher.update(code.as_bytes());
        for id in &seen {
            hasher.update(id.as_bytes());
        }
        hasher.update(detail.as_bytes());
        let fingerprint: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let more_locations = locations.len().saturating_sub(MAX_LOCATIONS);
        locations.truncate(MAX_LOCATIONS);
        self.findings.push(Finding {
            fingerprint,
            code: code.into(),
            severity,
            step,
            title,
            cause,
            locations,
            more_locations,
            impact: impact.into(),
            alternatives: alternatives.iter().map(|s| (*s).to_owned()).collect(),
            acknowledgement: None,
        });
    }
}

fn names(locations: &[Location]) -> String {
    let mut text: Vec<_> = locations
        .iter()
        .take(5)
        .map(|l| format!("'{}'", l.name))
        .collect();
    if locations.len() > 5 {
        text.push(format!("e mais {}", locations.len() - 5));
    }
    text.join(", ")
}

fn quantize(p: [f64; 3]) -> [i64; 3] {
    p.map(|v| (v / DUPLICATE_TOLERANCE_M).round() as i64)
}

/// Runs every check. Pure: the model is not changed.
pub fn report(project: &Project) -> Result<ReviewReport, DomainError> {
    let mut owner = BTreeMap::new();
    let mut columns = Vec::new();
    let mut framing_materials = Vec::new();
    for object in &project.objects {
        if let Some(record) = framing::metadata(object)? {
            for member in &record.member_ids {
                owner.insert(*member, (object.id, object.name.clone()));
            }
            if record.input.kind == MemberKind::Column {
                columns.push((object.id, object.name.clone(), record.clone()));
            }
            framing_materials.push((object.id, object.name.clone(), record.input.material_id));
        }
    }
    for link in &project.model.links {
        if let Some(object) = project.objects.iter().find(|o| o.id == link.physical_id) {
            owner
                .entry(link.analytical_id)
                .or_insert((object.id, object.name.clone()));
        }
    }
    let mut b = Builder {
        project,
        findings: Vec::new(),
        owner,
    };
    let model = &project.model;
    let hypotheses = mechanics::state(project)?;

    // Project.
    if project.normative.active.is_none() {
        b.push(
            "normative_package_missing",
            Severity::Blocker,
            Step::Project,
            "Pacote normativo não escolhido".into(),
            "O projeto ainda não tem um pacote normativo ativo.".into(),
            vec![],
            "",
            "Sem pacote normativo não há combinações, coeficientes nem critérios de verificação aplicáveis.",
            &["Escolha o pacote normativo do projeto na área de normas."],
        );
    }

    // Geometry.
    let surfaces: Vec<_> = project
        .objects
        .iter()
        .filter_map(|o| surfaces::metadata(o).ok().flatten().map(|r| (o, r)))
        // Only structural surfaces carry load; visual ones are not reviewed.
        .filter(|(_, r)| r.surface.role == crate::model::PhysicalRole::AnalyticalSource)
        .collect();
    if model.analytical_members.is_empty() && surfaces.is_empty() {
        b.push(
            "empty_structure",
            Severity::Blocker,
            Step::Geometry,
            "Modelo sem peças estruturais".into(),
            "Não há barras analíticas nem superfícies estruturais no projeto.".into(),
            vec![],
            "",
            "Não existe estrutura a revisar ou calcular.",
            &["Lance pilares, vigas e lajes, ou crie um modelo de partida."],
        );
    }
    // Duplicate members, by node pair and by coincident geometry.
    let position: BTreeMap<Uuid, [f64; 3]> = model
        .analytical_nodes
        .iter()
        .map(|n| (n.id, n.position_m.as_array()))
        .collect();
    let mut by_geometry: BTreeMap<([i64; 3], [i64; 3]), Vec<Uuid>> = BTreeMap::new();
    for member in &model.analytical_members {
        let (Some(a), Some(c)) = (
            position.get(&member.start_node_id),
            position.get(&member.end_node_id),
        ) else {
            continue;
        };
        let (qa, qc) = (quantize(*a), quantize(*c));
        let key = if qa <= qc { (qa, qc) } else { (qc, qa) };
        by_geometry.entry(key).or_default().push(member.id);
    }
    for members in by_geometry.values().filter(|m| m.len() > 1) {
        let locations: Vec<_> = members.iter().map(|m| b.member_location(*m)).collect();
        b.push(
            "duplicate_member",
            Severity::Blocker,
            Step::Geometry,
            format!("Peças sobrepostas: {}", names(&locations)),
            format!(
                "{} barras ocupam o mesmo trecho entre os mesmos pontos.",
                members.len()
            ),
            locations,
            "",
            "A rigidez e o peso desse trecho seriam contados mais de uma vez.",
            &[
                "Exclua as cópias excedentes.",
                "Se forem peças distintas, desloque-as para a posição real.",
            ],
        );
    }
    // Connectivity: components of nodes joined by members and rigid links.
    let mut adjacency: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
    let mut degree: BTreeMap<Uuid, usize> = BTreeMap::new();
    for member in &model.analytical_members {
        adjacency
            .entry(member.start_node_id)
            .or_default()
            .insert(member.end_node_id);
        adjacency
            .entry(member.end_node_id)
            .or_default()
            .insert(member.start_node_id);
        *degree.entry(member.start_node_id).or_default() += 1;
        *degree.entry(member.end_node_id).or_default() += 1;
    }
    for link in &hypotheses.links {
        adjacency
            .entry(link.spec.master_node_id)
            .or_default()
            .insert(link.spec.slave_node_id);
        adjacency
            .entry(link.spec.slave_node_id)
            .or_default()
            .insert(link.spec.master_node_id);
    }
    let supported: BTreeSet<Uuid> = hypotheses
        .supports
        .iter()
        .filter(|s| {
            s.spec
                .conditions
                .iter()
                .any(|c| !matches!(c, SupportCondition::Free {}))
        })
        .map(|s| s.spec.node_id)
        .collect();
    let mut component = BTreeMap::new();
    let mut components: Vec<BTreeSet<Uuid>> = Vec::new();
    for start in adjacency.keys() {
        if component.contains_key(start) {
            continue;
        }
        let index = components.len();
        let mut nodes = BTreeSet::new();
        let mut stack = vec![*start];
        while let Some(node) = stack.pop() {
            if component.insert(node, index).is_some() {
                continue;
            }
            nodes.insert(node);
            stack.extend(
                adjacency[&node]
                    .iter()
                    .copied()
                    .filter(|n| !component.contains_key(n)),
            );
        }
        components.push(nodes);
    }
    // Disconnected columns: both ends touch nothing else and have no support.
    let mut reported_components = BTreeSet::new();
    for (id, name, record) in &columns {
        let (Some(first), Some(last)) = (record.node_ids.first(), record.node_ids.last()) else {
            continue;
        };
        let free = |node: &Uuid| {
            degree.get(node).copied().unwrap_or(0) <= 1
                && !supported.contains(node)
                && !hypotheses
                    .links
                    .iter()
                    .any(|l| l.spec.master_node_id == *node || l.spec.slave_node_id == *node)
        };
        let location = Location {
            id: *id,
            name: name.clone(),
            kind: "pilar".into(),
        };
        if free(first) && free(last) {
            if let Some(index) = component.get(first) {
                reported_components.insert(*index);
            }
            b.push(
                "disconnected_column",
                Severity::Blocker,
                Step::Geometry,
                format!("Pilar '{name}' desconectado"),
                format!("O pilar '{name}' não está ligado a nenhuma outra peça nem a apoio, na base ou no topo."),
                vec![location],
                "",
                "As cargas não chegam a esse pilar e ele não leva carga a lugar algum; o cálculo seria instável.",
                &[
                    "Ligue o topo às vigas pelo nó compartilhado (campo de ligações da peça).",
                    "Declare o apoio da base em Vínculos.",
                    "Exclua o pilar se ele foi lançado por engano.",
                ],
            );
        } else {
            let (low, _) = if position.get(first).map_or(0.0, |p| p[2])
                <= position.get(last).map_or(0.0, |p| p[2])
            {
                (first, last)
            } else {
                (last, first)
            };
            if free(low) {
                b.push(
                    "column_base_free",
                    Severity::Confirm,
                    Step::Restraints,
                    format!("Pilar '{name}' sem apoio na base"),
                    format!("A base do pilar '{name}' não tem apoio nem outra peça ligada."),
                    vec![location, b.node_location(*low)],
                    "",
                    "O pilar fica pendurado: sua carga sobe pela estrutura em vez de descer para a fundação.",
                    &[
                        "Declare o apoio da base em Vínculos.",
                        "Ligue a base à viga de transição que o recebe.",
                        "Confirme com justificativa se o pilar é de fato um tirante pendurado.",
                    ],
                );
            }
        }
    }
    for (index, nodes) in components.iter().enumerate() {
        if reported_components.contains(&index) || nodes.iter().any(|n| supported.contains(n)) {
            continue;
        }
        let members: Vec<_> = model
            .analytical_members
            .iter()
            .filter(|m| nodes.contains(&m.start_node_id))
            .map(|m| b.member_location(m.id))
            .collect();
        b.push(
            "unsupported_structure",
            Severity::Blocker,
            Step::Restraints,
            format!("Conjunto de peças sem apoio: {}", names(&members)),
            "Nenhum nó deste conjunto de peças ligadas entre si tem apoio declarado.".into(),
            members,
            "",
            "Não há caminho de cargas até a fundação; a estrutura é um mecanismo.",
            &[
                "Declare os apoios de fundação em Vínculos.",
                "Ligue o conjunto à estrutura apoiada por nós compartilhados.",
            ],
        );
    }
    // Slabs without any support.
    for (object, record) in &surfaces {
        let candidate_edges = record
            .surface
            .edge_conditions
            .iter()
            .any(|e| matches!(e.behavior, surfaces::EdgeBehavior::CandidateSupport { .. }));
        if record.surface.supports.is_empty() && !candidate_edges {
            b.push(
                "slab_without_support",
                Severity::Blocker,
                Step::Restraints,
                format!("Laje '{}' sem apoio", object.name),
                format!(
                    "A superfície '{}' não tem borda apoiada nem apoio pontual declarado.",
                    object.name
                ),
                vec![Location {
                    id: object.id,
                    name: object.name.clone(),
                    kind: "laje".into(),
                }],
                "",
                "A carga da laje não tem para onde ir; o caminho de cargas está interrompido.",
                &[
                    "Declare as vigas ou paredes que apoiam cada borda.",
                    "Declare apoios pontuais, se a laje for lisa sobre pilares.",
                ],
            );
        }
    }
    // Mechanics diagnostics (PRU-016) keep their own wording.
    for diagnostic in mechanics::analyse(project)?.diagnostics {
        let severity = match diagnostic.severity {
            MechanicsSeverity::Error => Severity::Blocker,
            MechanicsSeverity::Warning => Severity::Confirm,
            MechanicsSeverity::Information => Severity::Information,
        };
        let locations: Vec<_> = diagnostic
            .entity_ids
            .iter()
            .map(|id| b.entity_location(*id))
            .collect();
        b.push(
            &diagnostic.code,
            severity,
            Step::Restraints,
            diagnostic.message.clone(),
            diagnostic.message.clone(),
            locations,
            &diagnostic.message,
            "Vínculos contraditórios ou insuficientes tornam o cálculo instável ou diferente da intenção.",
            &[diagnostic.suggestion.as_str()],
        );
    }
    if !model.analytical_members.is_empty() && supported.is_empty() {
        b.push(
            "no_supports",
            Severity::Blocker,
            Step::Restraints,
            "Nenhum apoio declarado".into(),
            "O modelo não tem nenhum apoio de fundação.".into(),
            vec![],
            "",
            "Sem apoios, nenhuma carga chega ao solo.",
            &["Declare os apoios da base dos pilares em Vínculos (modelo engaste, articulação ou mola)."],
        );
    }

    // Materials.
    let materials: BTreeSet<Uuid> = model.materials.iter().map(|m| m.id).collect();
    for (id, name, material) in &framing_materials {
        if !materials.contains(material) {
            b.push(
                "missing_material",
                Severity::Blocker,
                Step::Materials,
                format!("Peça '{name}' sem material válido"),
                format!("A peça '{name}' indica um material que não existe no projeto."),
                vec![Location {
                    id: *id,
                    name: name.clone(),
                    kind: "peça".into(),
                }],
                "",
                "Sem material não há rigidez, peso próprio nem resistência.",
                &["Atribua um material cadastrado à peça (edição em lote também serve)."],
            );
        }
    }
    for (object, record) in &surfaces {
        if record
            .surface
            .material_id
            .is_none_or(|m| !materials.contains(&m))
        {
            b.push(
                "missing_material",
                Severity::Blocker,
                Step::Materials,
                format!("Laje '{}' sem material", object.name),
                format!("A superfície '{}' não tem material atribuído.", object.name),
                vec![Location {
                    id: object.id,
                    name: object.name.clone(),
                    kind: "laje".into(),
                }],
                "",
                "Sem material não há rigidez, peso próprio nem resistência.",
                &["Atribua um material cadastrado à laje."],
            );
        }
    }
    for member in &model.analytical_members {
        let material = b.owner.get(&member.id).and_then(|(id, _)| {
            project.objects.iter().find(|o| o.id == *id).and_then(|o| {
                framing::metadata(o)
                    .ok()
                    .flatten()
                    .map(|r| r.input.material_id)
                    .or(o.material_id)
            })
        });
        if material.is_none() {
            let location = b.member_location(member.id);
            b.push(
                "missing_material",
                Severity::Blocker,
                Step::Materials,
                format!("Barra '{}' sem material", location.name),
                format!("A barra analítica '{}' não está ligada a peça com material.", location.name),
                vec![location],
                "",
                "Sem material não há rigidez, peso próprio nem resistência.",
                &["Ligue a barra a uma peça física com material, ou relance-a como pilar ou viga com material."],
            );
        }
    }

    // Actions.
    if model.actions.is_empty() {
        b.push(
            "no_actions",
            Severity::Blocker,
            Step::Actions,
            "Nenhuma ação declarada".into(),
            "O modelo não tem cargas aplicadas.".into(),
            vec![],
            "",
            "Sem ações, qualquer resultado seria nulo e não representaria o uso da estrutura.",
            &["Declare as cargas permanentes e variáveis em Ações."],
        );
    }
    let mut by_load: BTreeMap<String, Vec<Uuid>> = BTreeMap::new();
    for action in &model.actions {
        let key = serde_json::to_string(&(
            action.application_node_id,
            action.force.si().map(|v| (v * 1e6).round() as i64),
            action.couple.si().map(|v| (v * 1e6).round() as i64),
            &action.frame,
        ))
        .map_err(|e| invalid(e.to_string()))?;
        by_load.entry(key).or_default().push(action.id);
    }
    for (key, actions) in by_load.iter().filter(|(_, a)| a.len() > 1) {
        let mut locations: Vec<_> = actions.iter().map(|a| b.entity_location(*a)).collect();
        let node = model
            .actions
            .iter()
            .find(|a| a.id == actions[0])
            .map(|a| a.application_node_id);
        if let Some(node) = node {
            locations.push(b.node_location(node));
        }
        b.push(
            "duplicate_action",
            Severity::Confirm,
            Step::Actions,
            format!("Carga duplicada: {}", names(&locations[..actions.len()])),
            format!("{} ações idênticas estão aplicadas no mesmo nó, com o mesmo valor e a mesma direção.", actions.len()),
            locations,
            key,
            "Se a repetição não for intencional, a carga nesse ponto está multiplicada.",
            &[
                "Exclua as ações repetidas.",
                "Se forem cargas distintas que coincidem (por exemplo, dois equipamentos), confirme com justificativa.",
            ],
        );
    }

    // Review: starter data still undefined and the missing calculation.
    for starter in patterns::state(project)?.starters {
        for item in &starter.undefined {
            b.push(
                "starter_undefined",
                Severity::Information,
                Step::Review,
                format!("Modelo de partida '{}': {}", starter.name, item),
                item.clone(),
                vec![],
                &format!("{}{}", starter.id, item),
                "Lembrete gerado pelo modelo de partida; as checagens acima dizem se ainda bloqueia.",
                &["Complete o dado indicado e refaça a revisão."],
            );
        }
    }
    b.push(
        "design_unavailable",
        Severity::Blocker,
        Step::Review,
        "Verificação e dimensionamento ainda não disponíveis".into(),
        "Esta versão executa a análise linear de barras em qualificação, mas ainda não verifica resistência, não dimensiona e não combina ações por norma.".into(),
        vec![],
        "",
        "Concluir a revisão não aprova o modelo; resultados de análise em qualificação não autorizam emissão validada.",
        &["Use a revisão para preparar o modelo; verificação e dimensionamento serão liberados nas etapas próprias."],
    );

    // Acknowledgements.
    let acks = state(project)?.acknowledgements;
    let mut used = BTreeSet::new();
    for finding in &mut b.findings {
        if finding.severity == Severity::Confirm
            && let Some(ack) = acks.iter().find(|a| a.fingerprint == finding.fingerprint)
        {
            used.insert(ack.id);
            finding.acknowledgement = Some(ack.clone());
        }
    }
    let obsolete_acknowledgements = acks.into_iter().filter(|a| !used.contains(&a.id)).collect();
    let mut findings = b.findings;
    findings.sort_by(|x, y| {
        (x.severity, x.step, &x.title, &x.fingerprint).cmp(&(
            y.severity,
            y.step,
            &y.title,
            &y.fingerprint,
        ))
    });
    let steps: Vec<StepReport> = Step::ALL
        .iter()
        .map(|step| {
            let of_step = || findings.iter().filter(move |f| f.step == *step);
            let blockers = of_step()
                .filter(|f| f.severity == Severity::Blocker)
                .count();
            let awaiting_confirmation = of_step()
                .filter(|f| f.severity == Severity::Confirm && f.blocks())
                .count();
            let information = of_step()
                .filter(|f| f.severity == Severity::Information)
                .count();
            StepReport {
                step: *step,
                label: step.label().into(),
                status: if blockers > 0 {
                    StepStatus::Blocked
                } else if awaiting_confirmation > 0 {
                    StepStatus::AwaitingConfirmation
                } else {
                    StepStatus::Complete
                },
                blockers,
                awaiting_confirmation,
                information,
            }
        })
        .collect();
    let current_step = steps
        .iter()
        .find(|s| s.status != StepStatus::Complete)
        .map_or(Step::Review, |s| s.step);
    let ready_for_calculation = findings
        .iter()
        .all(|f| !f.blocks() || f.code == "design_unavailable");
    Ok(ReviewReport {
        project_id: project.id,
        revision: project.revision,
        steps,
        current_step,
        findings,
        ready_for_calculation,
        validated_emission_allowed: false,
        calculation_available: false,
        obsolete_acknowledgements,
        notice: "A revisão prepara o modelo para o cálculo. Concluí-la não aprova cálculo, dimensionamento nem emissão.".into(),
    })
}

/// Gate for any future validated emission: refuses while any finding blocks,
/// listing the blockers in plain language. In this version the missing
/// calculation always blocks, so validated emission is always refused.
pub fn emission_gate(project: &Project) -> Result<(), DomainError> {
    let report = report(project)?;
    let blocking: Vec<String> = report
        .findings
        .iter()
        .filter(|f| f.blocks())
        .map(|f| format!("{}: {}", f.step.label(), f.title))
        .collect();
    if blocking.is_empty() && report.validated_emission_allowed {
        return Ok(());
    }
    Err(invalid(format!(
        "Emissão validada impedida pela revisão do modelo. Pendências: {}.",
        blocking.join("; ")
    )))
}
