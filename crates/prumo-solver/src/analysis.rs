//! Validation, discretization, degree numbering, sparse assembly, solution,
//! reactions, equilibrium and member force recovery.
use crate::contract::*;
use crate::coupling::{ConstraintForce, CouplingReport, DofRef, SubstructureReport};
use crate::element::{AssembledBar, BarSegment, Element, End, Kind, Props, SpanLoad, loads_before};
use crate::shell::ShellElement;
use crate::shell_analysis;
use crate::sparse::{self, FactorOutcome, SymmetricTriplets};
use nalgebra::{DMatrix, DVector, Matrix3, Vector3};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};

pub const ENGINE_NAME: &str = "prumo-solver";
pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const METHOD: &str = "Rigidez direta; LDLᵀ em perfil (skyline) sem pivotamento; condensação estática de liberações; forças de engastamento por flexibilidade";
pub const ORDERING: &str = "Cuthill-McKee reverso com vértice pseudoperiférico";
pub(crate) const DOF_LABELS: [&str; 6] = ["ux", "uy", "uz", "rx", "ry", "rz"];
const MAX_SUBDIVISIONS: u32 = 1_000;
const MAX_MODES: usize = 12;
const UNIT_TOLERANCE: f64 = 1.0e-9;

pub fn engine_identity() -> EngineIdentity {
    EngineIdentity {
        name: ENGINE_NAME.into(),
        version: ENGINE_VERSION.into(),
        method: METHOD.into(),
        ordering: ORDERING.into(),
        elements: vec![
            "bar.frame.euler_bernoulli.v1".into(),
            "bar.frame.timoshenko.v1".into(),
            "bar.truss.v1".into(),
            "constraint.master_slave.exact.v1".into(),
            "condensation.static.v1".into(),
            "shell.flat.mitc4.v1".into(),
            "shell.flat.full_integration_locking_study.v1".into(),
            "bar.fiber.displacement_based.euler_bernoulli.v1".into(),
            "spring.nonlinear.uniaxial.v1".into(),
        ],
    }
}

/// SHA-256 of the canonical serialization: struct fields in declaration order,
/// no maps, shortest round-trip floats. Identical inputs give identical hashes.
pub fn input_sha256(input: &AnalysisInput) -> String {
    let bytes = serde_json::to_vec(input).unwrap_or_default();
    Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(crate) fn diagnostic(severity: Severity, code: &str, message: String) -> Diagnostic {
    Diagnostic {
        severity,
        code: code.into(),
        message,
        node: None,
        member: None,
        dof: None,
        constraint: None,
        mode: Vec::new(),
    }
}
pub(crate) fn error_member(code: &str, member: &str, message: String) -> Diagnostic {
    Diagnostic {
        member: Some(member.into()),
        ..diagnostic(Severity::Error, code, message)
    }
}
pub(crate) fn error_node(code: &str, node: &str, message: String) -> Diagnostic {
    Diagnostic {
        node: Some(node.into()),
        ..diagnostic(Severity::Error, code, message)
    }
}

fn finite3(v: &[f64; 3]) -> bool {
    v.iter().all(|x| x.is_finite())
}

pub(crate) fn empty_result(input: &AnalysisInput) -> AnalysisResult {
    AnalysisResult {
        schema_version: SCHEMA_VERSION,
        units: UNITS.into(),
        engine: engine_identity(),
        status: AnalysisStatus::Refused,
        input_sha256: input_sha256(input),
        settings: input.settings.clone(),
        sign_convention: SignConvention::current(),
        dofs: DofSummary::default(),
        condition_estimate: None,
        max_pivot_ratio: None,
        diagnostics: Vec::new(),
        cases: Vec::new(),
        coupling: None,
        shell_mesh: None,
        nonlinear: None,
        modal: None,
        dynamic: None,
        engineering_release: false,
    }
}

pub fn analyse(input: &AnalysisInput) -> AnalysisResult {
    analyse_with_cancel(input, &AtomicBool::new(false))
}

/// Free-equation system exactly as assembled (dense copy), for independent
/// verification of the sparse algebra. Equations are `(node label, dof)` in the
/// node frame (support axes when rotated).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FreeSystem {
    pub equations: Vec<(String, usize)>,
    pub matrix: Vec<Vec<f64>>,
    /// Right-hand side per load case (prescribed displacements already moved).
    pub rhs: Vec<Vec<f64>>,
}

/// Runs the analysis and also returns the assembled free system.
pub fn analyse_capturing(input: &AnalysisInput) -> (AnalysisResult, Option<FreeSystem>) {
    let mut capture = Some(FreeSystem::default());
    let result = run(
        input,
        &AtomicBool::new(false),
        &mut capture,
        &mut AssemblyCapture::default(),
    );
    (result, capture.filter(|c| !c.matrix.is_empty()))
}

pub fn analyse_with_cancel(input: &AnalysisInput, cancel: &AtomicBool) -> AnalysisResult {
    run(input, cancel, &mut None, &mut AssemblyCapture::default())
}

/// Stops the analysis after the assembly and keeps the modal system
/// (stiffness and mass of the free equations), for the client checks.
#[derive(Default)]
pub(crate) struct AssemblyCapture {
    pub(crate) only: bool,
    pub(crate) modal: Option<crate::modal::ModalSystem>,
    /// Trailing empty load cases that receive the unit modes (PRU-029), and
    /// the response recovered for each.
    pub(crate) unit_cases: usize,
    pub(crate) units: Vec<crate::dynamics::UnitResponse>,
}

/// Room for modes returned beyond the request to complete a multiple
/// eigenvalue, when their unit responses are recovered.
const EXTRA_UNIT_CASES: usize = 12;

/// Validates and assembles the stiffness and mass of the free equations
/// exactly as the analysis does, without factorizing (PRU-028 client).
pub fn modal_system(input: &AnalysisInput) -> Result<crate::modal::ModalSystem, String> {
    modal_system_with_cancel(input, &AtomicBool::new(false))
}

/// [`modal_system`] with cancellation, under the memory limits of the input.
pub fn modal_system_with_cancel(
    input: &AnalysisInput,
    cancel: &AtomicBool,
) -> Result<crate::modal::ModalSystem, String> {
    let mut assembly = AssemblyCapture {
        only: true,
        ..AssemblyCapture::default()
    };
    let result = run(input, cancel, &mut None, &mut assembly);
    assembly.modal.ok_or_else(|| {
        let codes: Vec<&str> = result
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .map(|d| d.code.as_str())
            .collect();
        format!(
            "a entrada não produz o sistema modal ({})",
            codes.join(", ")
        )
    })
}

fn run(
    input: &AnalysisInput,
    cancel: &AtomicBool,
    capture: &mut Option<FreeSystem>,
    assembly: &mut AssemblyCapture,
) -> AnalysisResult {
    // Second order, stability and state-dependent members (PRU-026).
    if input.settings.nonlinear.is_some() || input.physical.is_some() {
        if input.settings.dynamic.is_some() {
            let mut result = empty_result(input);
            result.status = AnalysisStatus::Refused;
            result.diagnostics.push(diagnostic(Severity::Error, "dynamic_nonlinear_analysis_present", "A resposta dinâmica por superposição modal é linear e não é combinada com segunda ordem, estados de barra ou não linearidade física.".into()));
            crate::modal::block(input, &mut result);
            return result;
        }
        let mut result = crate::nonlinear::run(input, cancel);
        crate::modal::block(input, &mut result);
        return result;
    }
    let mut result = empty_result(input);
    result.shell_mesh = shell_mesh_report(input);
    let mut diagnostics = validate(input);
    if diagnostics.iter().any(|d| d.severity == Severity::Error) {
        diagnostics.sort_by_key(|d| d.severity);
        result.diagnostics = diagnostics;
        result.status = AnalysisStatus::Refused;
        crate::modal::block(input, &mut result);
        return result;
    }
    if let Some(dynamic) = &input.settings.dynamic
        && let Err(crate::dynamics::DynamicError::Refused(code, message)) =
            crate::dynamics::validate(input, dynamic)
    {
        diagnostics.push(diagnostic(Severity::Error, code, message));
        diagnostics.sort_by_key(|d| d.severity);
        result.diagnostics = diagnostics;
        result.status = AnalysisStatus::Refused;
        crate::modal::block(input, &mut result);
        return result;
    }
    // The unit modes are recovered as trailing load cases of a copy of the
    // input; hash, settings and returned cases are those of the original.
    let extended = (input.settings.dynamic.is_some() && !assembly.only).then(|| {
        let mut copy = input.clone();
        let modes = input
            .settings
            .modal
            .as_ref()
            .map_or(0, |m| m.modes as usize);
        assembly.unit_cases = modes + EXTRA_UNIT_CASES;
        copy.load_cases
            .extend((0..assembly.unit_cases).map(|_| LoadCase {
                id: String::new(),
                loads: Vec::new(),
            }));
        copy
    });
    let mut outcome = solve(
        extended.as_ref().unwrap_or(input),
        cancel,
        &mut diagnostics,
        &mut result,
        capture,
        assembly,
    );
    if outcome == AnalysisStatus::Solved
        && !assembly.only
        && let (Some(dynamic), Some(modal)) = (&input.settings.dynamic, &result.modal)
    {
        let units = std::mem::take(&mut assembly.units);
        match crate::dynamics::solve(input, dynamic, modal, units, &result.cases, cancel) {
            Ok(report) => result.dynamic = Some(report),
            Err(crate::dynamics::DynamicError::Cancelled) => outcome = AnalysisStatus::Cancelled,
            Err(crate::dynamics::DynamicError::Refused(code, message)) => {
                diagnostics.push(diagnostic(Severity::Error, code, message));
                outcome = AnalysisStatus::Refused;
            }
        }
    }
    result.status = outcome;
    if outcome != AnalysisStatus::Solved {
        result.cases.clear();
    }
    // A blocked analysis never exposes modes, masses or participation.
    crate::modal::block(input, &mut result);
    diagnostics.sort_by_key(|d| d.severity);
    result.diagnostics = diagnostics;
    result.engineering_release = false;
    result
}

/// Mesh quality of the shells (also for refused inputs).
pub fn shell_mesh_report(input: &AnalysisInput) -> Option<ShellMeshReport> {
    let nodes: BTreeMap<&str, [f64; 3]> = input
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.position_m))
        .collect();
    let members: BTreeSet<&str> = input.members.iter().map(|m| m.id.as_str()).collect();
    shell_analysis::validate_shells(input, &nodes, &members, &mut Vec::new())
}

fn check_id(id: &str, kind: &str, out: &mut Vec<Diagnostic>) {
    if id.trim().is_empty()
        || id.chars().count() > MAX_ID_CHARACTERS
        || id.chars().any(char::is_control)
    {
        out.push(diagnostic(
            Severity::Error,
            "invalid_identifier",
            format!("Identificador de {kind} vazio, com controle ou acima de {MAX_ID_CHARACTERS} caracteres."),
        ));
    }
}

pub(crate) fn axes_matrix(rows: &[[f64; 3]; 3]) -> Matrix3<f64> {
    Matrix3::new(
        rows[0][0], rows[0][1], rows[0][2], rows[1][0], rows[1][1], rows[1][2], rows[2][0],
        rows[2][1], rows[2][2],
    )
}

fn validate_props(
    member: &str,
    p: &SectionProperties,
    formulation: Formulation,
    out: &mut Vec<Diagnostic>,
) {
    let positive = [p.area_m2, p.iy_m4, p.iz_m4, p.torsion_j_m4];
    if positive.iter().any(|v| !v.is_finite() || *v <= 0.0)
        || [
            p.shear_area_y_m2,
            p.shear_area_z_m2,
            p.depth_y_m,
            p.depth_z_m,
        ]
        .iter()
        .flatten()
        .any(|v| !v.is_finite() || *v <= 0.0)
    {
        out.push(error_member(
            "invalid_section",
            member,
            format!("Barra '{member}': área, inércias, constante de torção, áreas de cisalhamento e alturas devem ser positivas e finitas (m², m⁴, m)."),
        ));
    }
    if formulation == Formulation::Timoshenko
        && (p.shear_area_y_m2.is_none() || p.shear_area_z_m2.is_none())
    {
        out.push(error_member(
            "timoshenko_without_shear_area",
            member,
            format!("Barra '{member}': a formulação de Timoshenko exige áreas efetivas de cisalhamento Ay e Az (κ·A) declaradas."),
        ));
    }
}

fn member_sections(member: &Member) -> Vec<&SectionProperties> {
    match &member.section {
        SectionDefinition::Constant { properties } => vec![properties],
        SectionDefinition::Variable { stations, .. } => {
            stations.iter().map(|s| &s.properties).collect()
        }
    }
}

/// Flexible-end positions of a member, or `None` if a node is unknown.
fn flexible_ends(
    member: &Member,
    nodes: &BTreeMap<&str, [f64; 3]>,
) -> Option<(Vector3<f64>, Vector3<f64>)> {
    let a = nodes.get(member.start_node.as_str())?;
    let b = nodes.get(member.end_node.as_str())?;
    Some((
        Vector3::from(*a) + Vector3::from(member.offsets_m[0]),
        Vector3::from(*b) + Vector3::from(member.offsets_m[1]),
    ))
}

/// Interior nodes created by discretising variable sections (Σ subdivisions − 1).
pub fn interior_nodes(input: &AnalysisInput) -> usize {
    let min_segments = discretization_segments(input);
    input
        .members
        .iter()
        .map(|m| (segment_count(m, min_segments) as usize).saturating_sub(1))
        .fold(
            crate::nonlinear::material::interior_nodes(input),
            usize::saturating_add,
        )
}

/// Sub-elements of a member: the variable-section subdivision, and at least
/// Minimum sub-elements per frame member of this input, the same for the
/// static, nonlinear and modal assemblies and for the mass ledger. Stable
/// entry point: the nonlinear settings that also set it may move (PRU-027),
/// callers outside the nonlinear module use only this function.
pub fn discretization_segments(input: &AnalysisInput) -> u32 {
    crate::nonlinear::min_segments(input)
}

/// `min_segments` for frame members (P-δ). Axial-only bars are not divided.
pub(crate) fn segment_count(member: &Member, min_segments: u32) -> u32 {
    let own = match &member.section {
        SectionDefinition::Constant { .. } => 1,
        SectionDefinition::Variable { subdivisions, .. } => *subdivisions,
    };
    if member.behavior == MemberBehavior::Frame {
        own.max(min_segments)
    } else {
        own
    }
}

/// Bars with axial stiffness only.
pub(crate) fn axial_only(behavior: MemberBehavior) -> bool {
    !matches!(behavior, MemberBehavior::Frame)
}

pub fn validate(input: &AnalysisInput) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    // Interior nodes are never supported, so each adds at least three free
    // degrees of freedom: refuse before any discretisation is allocated.
    let interior = interior_nodes(input);
    if interior.saturating_mul(3) > input.settings.max_dofs {
        out.push(diagnostic(
            Severity::Error,
            "dof_limit_exceeded",
            format!(
                "As subdivisões de seção variável criam {interior} nós internos, ao menos {} graus de liberdade livres, acima do limite de {}.",
                interior.saturating_mul(3),
                input.settings.max_dofs
            ),
        ));
    }
    if input.schema_version != SCHEMA_VERSION || input.units != UNITS {
        out.push(diagnostic(
            Severity::Error,
            "incompatible_contract",
            format!("Contrato de análise incompatível: versão {} e unidades '{}' (esperado {SCHEMA_VERSION} e '{UNITS}').", input.schema_version, input.units),
        ));
    }
    let s = &input.settings;
    if s.max_dofs == 0
        || s.max_memory_bytes == 0
        || !(s.pivot_tolerance.is_finite() && s.pivot_tolerance > 0.0 && s.pivot_tolerance < 1.0)
        || !(s.max_condition_estimate.is_finite() && s.max_condition_estimate > 1.0)
        || !(s.residual_tolerance.is_finite()
            && s.residual_tolerance > 0.0
            && s.residual_tolerance < 1.0)
        || !(s.equilibrium_tolerance.is_finite()
            && s.equilibrium_tolerance > 0.0
            && s.equilibrium_tolerance < 1.0)
        || !(2..=1001).contains(&s.stations_per_member)
        || !(s.euler_bernoulli_min_slenderness.is_finite()
            && s.euler_bernoulli_min_slenderness >= 0.0)
    {
        out.push(diagnostic(
            Severity::Error,
            "invalid_settings",
            "Tolerâncias e limites devem ser positivos, finitos e menores que 1 quando relativos; estações entre 2 e 1001.".into(),
        ));
    }
    let mut nodes = BTreeMap::new();
    for node in &input.nodes {
        check_id(&node.id, "nó", &mut out);
        if !finite3(&node.position_m) || node.position_m.iter().any(|v| v.abs() > 1.0e9) {
            out.push(error_node(
                "invalid_node",
                &node.id,
                format!(
                    "Nó '{}': coordenadas não finitas ou fora do domínio (|x| ≤ 1e9 m).",
                    node.id
                ),
            ));
        }
        if nodes.insert(node.id.as_str(), node.position_m).is_some() {
            out.push(error_node(
                "duplicate_node",
                &node.id,
                format!("Nó '{}' repetido.", node.id),
            ));
        }
    }
    let mut members = BTreeMap::new();
    for member in &input.members {
        let id = member.id.as_str();
        check_id(id, "barra", &mut out);
        if members.insert(id, member).is_some() {
            out.push(error_member(
                "duplicate_member",
                id,
                format!("Barra '{id}' repetida."),
            ));
        }
        for node in [&member.start_node, &member.end_node] {
            if !nodes.contains_key(node.as_str()) {
                out.push(error_member(
                    "unknown_node",
                    id,
                    format!("Barra '{id}' referencia o nó inexistente '{node}'."),
                ));
            }
        }
        match member.behavior {
            MemberBehavior::Frame | MemberBehavior::Truss => {}
            other => {
                let name = match other {
                    MemberBehavior::TensionOnly => "somente tração",
                    MemberBehavior::CompressionOnly => "somente compressão",
                    _ => "cabo com pré-tensão",
                };
                out.push(error_member(
                    "nonlinear_member_requires_pru_026",
                    id,
                    format!("Barra '{id}' ({name}) tem resposta dependente do sentido do esforço; a análise linear a recusa. Use a análise não linear (`settings.nonlinear`, PRU-026). Não é convertida em barra bilateral."),
                ));
            }
        }
        if member.torsion == TorsionModel::RestrainedWarping {
            out.push(error_member(
                "restrained_warping_not_modelled",
                id,
                format!("Barra '{id}': empenamento restringido (bimomento, Vlasov) não é modelado. O motor usa somente torção uniforme de Saint-Venant; escolha-a explicitamente se a hipótese for aceitável."),
            ));
        }
        let m = &member.material;
        if !(m.elastic_modulus_pa.is_finite()
            && m.elastic_modulus_pa > 0.0
            && m.shear_modulus_pa.is_finite()
            && m.shear_modulus_pa > 0.0)
            || m.thermal_expansion_per_k
                .is_some_and(|a| !a.is_finite() || a < 0.0)
        {
            out.push(error_member(
                "invalid_material",
                id,
                format!(
                    "Barra '{id}': E e G devem ser positivos e finitos (Pa); α não negativo (1/K)."
                ),
            ));
        }
        for props in member_sections(member) {
            validate_props(id, props, member.formulation, &mut out);
        }
        if let SectionDefinition::Variable {
            stations,
            subdivisions,
            ..
        } = &member.section
        {
            let fractions: Vec<f64> = stations.iter().map(|s| s.fraction).collect();
            if stations.len() < 2
                || fractions.first() != Some(&0.0)
                || fractions.last() != Some(&1.0)
                || fractions.windows(2).any(|w| w[1] <= w[0] || w[1].is_nan())
                || !(1..=MAX_SUBDIVISIONS).contains(subdivisions)
            {
                out.push(error_member("invalid_variable_section", id, format!("Barra '{id}': seção variável exige estações estritamente crescentes de 0 a 1 e subdivisão declarada entre 1 e {MAX_SUBDIVISIONS}.")));
            }
        }
        let kind_truss = member.behavior == MemberBehavior::Truss;
        for (end, conditions) in member.releases.iter().enumerate() {
            for (dof, condition) in conditions.iter().enumerate() {
                if let EndCondition::Spring { stiffness_si } = condition
                    && !(stiffness_si.is_finite() && *stiffness_si > 0.0 && *stiffness_si <= 1.0e20)
                {
                    out.push(error_member("invalid_end_spring", id, format!("Barra '{id}', extremidade {}, grau {}: rigidez de mola positiva e finita (até 1e20 SI).", end + 1, DOF_LABELS[dof])));
                }
            }
            // A truss bar has no bending or torsion stiffness: a spring on those
            // degrees would be dropped, so it is refused instead of ignored.
            if kind_truss
                && conditions[1..]
                    .iter()
                    .any(|c| matches!(c, EndCondition::Spring { .. }))
            {
                out.push(error_member("truss_end_spring", id, format!("Barra de treliça '{id}', extremidade {}: mola em flexão ou torção não tem efeito numa barra só axial. Modele como pórtico ou retire a mola.", end + 1)));
            }
            if kind_truss && conditions[0] != EndCondition::Continuous {
                out.push(error_member(
                    "truss_axial_release",
                    id,
                    format!(
                        "Barra de treliça '{id}' com liberação axial: a barra não teria rigidez."
                    ),
                ));
            }
        }
        if !finite3(&member.offsets_m[0]) || !finite3(&member.offsets_m[1]) {
            out.push(error_member(
                "invalid_offset",
                id,
                format!("Barra '{id}': excentricidade não finita."),
            ));
        } else if kind_truss && member.offsets_m.iter().flatten().any(|v| *v != 0.0) {
            out.push(error_member("truss_offset", id, format!("Barra de treliça '{id}' com excentricidade rígida: a transferência exige rotação do nó. Modele como pórtico ou retire a excentricidade.")));
        }
        if !finite3(&member.local_y) {
            out.push(error_member(
                "invalid_local_axis",
                id,
                format!("Barra '{id}': eixo local y não finito."),
            ));
        } else if let Some((a, b)) = flexible_ends(member, &nodes) {
            let axis = b - a;
            let length = axis.norm();
            let y = Vector3::from(member.local_y);
            if length.is_nan() || length <= 1.0e-9 {
                out.push(error_member(
                    "degenerate_member",
                    id,
                    format!("Barra '{id}': comprimento flexível nulo depois das excentricidades."),
                ));
            } else if (y.norm() - 1.0).abs() > UNIT_TOLERANCE
                || (axis / length).dot(&y).abs() > UNIT_TOLERANCE
            {
                out.push(error_member("invalid_local_axis", id, format!("Barra '{id}': local_y deve ser unitário e ortogonal ao eixo flexível (tolerância {UNIT_TOLERANCE}).")));
            } else if member.formulation == Formulation::EulerBernoulli && !kind_truss {
                let depth = member_sections(member)
                    .iter()
                    .flat_map(|p| [p.depth_y_m, p.depth_z_m])
                    .flatten()
                    .fold(None::<f64>, |m, v| Some(m.map_or(v, |m| m.max(v))));
                let justified = member.formulation_justification.as_ref().is_some_and(|j| {
                    !j.trim().is_empty() && j.chars().count() <= MAX_JUSTIFICATION_CHARACTERS
                });
                match depth {
                    Some(h) if length / h < input.settings.euler_bernoulli_min_slenderness => {
                        if justified {
                            out.push(Diagnostic {
                                member: Some(id.into()),
                                ..diagnostic(Severity::Warning, "euler_bernoulli_justified", format!("Barra '{id}': L/h = {:.2} abaixo de {:.1}; Euler-Bernoulli mantido por justificativa registrada.", length / h, input.settings.euler_bernoulli_min_slenderness))
                            });
                        } else {
                            out.push(error_member("formulation_outside_domain", id, format!("Barra '{id}': L/h = {:.2} abaixo de {:.1}. A deformação por cisalhamento não é desprezível; use Timoshenko ou registre justificativa para Euler-Bernoulli.", length / h, input.settings.euler_bernoulli_min_slenderness)));
                        }
                    }
                    None => out.push(Diagnostic {
                        member: Some(id.into()),
                        ..diagnostic(Severity::Warning, "slenderness_not_checked", format!("Barra '{id}': altura da seção não informada; o domínio de Euler-Bernoulli não foi conferido."))
                    }),
                    _ => {}
                }
            }
        }
    }
    let mut supported = BTreeMap::new();
    for support in &input.supports {
        let node = support.node.as_str();
        if !nodes.contains_key(node) {
            out.push(error_node(
                "unknown_node",
                node,
                format!("Apoio em nó inexistente '{node}'."),
            ));
        }
        if supported.insert(node, support).is_some() {
            out.push(error_node(
                "duplicate_support",
                node,
                format!("Nó '{node}' com mais de um apoio."),
            ));
        }
        if let Some(rows) = &support.axes {
            let m = axes_matrix(rows);
            let ok = rows.iter().all(finite3)
                && (m * m.transpose() - Matrix3::identity()).amax() <= UNIT_TOLERANCE
                && (m.determinant() - 1.0).abs() <= UNIT_TOLERANCE;
            if !ok {
                out.push(error_node(
                    "invalid_support_axes",
                    node,
                    format!("Apoio do nó '{node}': eixos devem formar rotação própria ortonormal."),
                ));
            }
        }
        for (dof, condition) in support.conditions.iter().enumerate() {
            match condition {
                SupportCondition::Unilateral { .. } => out.push(Diagnostic {
                    dof: Some(DOF_LABELS[dof].into()),
                    ..error_node("unilateral_requires_pru_026", node, format!("Apoio unilateral no nó '{node}', grau {}: exige a análise não linear (`settings.nonlinear`, PRU-026). A análise linear não o converte em apoio bilateral.", DOF_LABELS[dof]))
                }),
                SupportCondition::Spring { stiffness_si } if !(stiffness_si.is_finite() && *stiffness_si > 0.0 && *stiffness_si <= 1.0e20) => {
                    out.push(error_node("invalid_support_spring", node, format!("Apoio do nó '{node}', grau {}: rigidez de mola positiva e finita.", DOF_LABELS[dof])));
                }
                _ => {}
            }
        }
    }
    let member_ids: BTreeSet<&str> = members.keys().copied().collect();
    shell_analysis::validate_shells(input, &nodes, &member_ids, &mut out);
    let shell_ids: BTreeSet<&str> = input.shells.iter().map(|s| s.id.as_str()).collect();
    if let Some(modal) = &input.settings.modal {
        out.extend(crate::mass::validate_modal(input, modal));
    }
    // A modal analysis alone needs no load case (PRU-028).
    if input.load_cases.is_empty() && input.settings.modal.is_none() {
        out.push(diagnostic(
            Severity::Error,
            "no_load_case",
            "Informe ao menos um caso de carga.".into(),
        ));
    }
    let mut case_ids = BTreeSet::new();
    for case in &input.load_cases {
        check_id(&case.id, "caso", &mut out);
        if !case_ids.insert(case.id.as_str()) {
            out.push(diagnostic(
                Severity::Error,
                "duplicate_case",
                format!("Caso '{}' repetido.", case.id),
            ));
        }
        let mut prescribed = BTreeSet::new();
        for load in &case.loads {
            validate_load(
                input,
                &case.id,
                load,
                &nodes,
                &members,
                &supported,
                &shell_ids,
                &mut prescribed,
                &mut out,
            );
        }
    }
    crate::constraints::validate(input, &mut out);
    out
}

#[allow(clippy::too_many_arguments)]
fn validate_load(
    _input: &AnalysisInput,
    case: &str,
    load: &Load,
    nodes: &BTreeMap<&str, [f64; 3]>,
    members: &BTreeMap<&str, &Member>,
    supports: &BTreeMap<&str, &Support>,
    shells: &BTreeSet<&str>,
    prescribed: &mut BTreeSet<(String, usize)>,
    out: &mut Vec<Diagnostic>,
) {
    let member_of = |id: &str, out: &mut Vec<Diagnostic>| -> Option<&Member> {
        let found = members.get(id).copied();
        if found.is_none() {
            out.push(error_member(
                "unknown_member",
                id,
                format!("Caso '{case}': carga em barra inexistente '{id}'."),
            ));
        }
        found
    };
    match load {
        Load::Nodal {
            node,
            force_n,
            moment_nm,
        } => {
            if !nodes.contains_key(node.as_str()) {
                out.push(error_node(
                    "unknown_node",
                    node,
                    format!("Caso '{case}': carga em nó inexistente '{node}'."),
                ));
            }
            if !finite3(force_n) || !finite3(moment_nm) {
                out.push(error_node(
                    "invalid_load",
                    node,
                    format!("Caso '{case}': carga nodal não finita."),
                ));
            }
        }
        Load::Distributed {
            member,
            start_n_per_m,
            end_n_per_m,
            frame,
        } => {
            if !finite3(start_n_per_m) || !finite3(end_n_per_m) {
                out.push(error_member(
                    "invalid_load",
                    member,
                    format!("Caso '{case}': carga distribuída não finita."),
                ));
            }
            if let Some(m) = member_of(member, out)
                && m.behavior == MemberBehavior::Truss
            {
                let transverse = match frame {
                    LoadFrame::Local => [start_n_per_m, end_n_per_m]
                        .iter()
                        .any(|w| w[1] != 0.0 || w[2] != 0.0),
                    LoadFrame::Global => true,
                };
                if transverse {
                    out.push(error_member("truss_transverse_load", member, format!("Caso '{case}': barra de treliça '{member}' só aceita carga distribuída axial em eixos locais; carga transversal exige pórtico.")));
                }
            }
        }
        Load::Point {
            member,
            fraction,
            force_n,
            moment_nm,
            ..
        } => {
            if !finite3(force_n) || !finite3(moment_nm) || !(0.0..=1.0).contains(fraction) {
                out.push(error_member(
                    "invalid_load",
                    member,
                    format!("Caso '{case}': carga pontual não finita ou posição fora de [0, 1]."),
                ));
            }
            if let Some(m) = member_of(member, out)
                && m.behavior == MemberBehavior::Truss
            {
                out.push(error_member("truss_transverse_load", member, format!("Caso '{case}': barra de treliça '{member}' não recebe carga pontual no vão; aplique-a em nó.")));
            }
        }
        Load::Thermal {
            member,
            uniform_k,
            gradient_y_k_per_m,
            gradient_z_k_per_m,
        } => {
            if ![uniform_k, gradient_y_k_per_m, gradient_z_k_per_m]
                .iter()
                .all(|v| v.is_finite())
            {
                out.push(error_member(
                    "invalid_load",
                    member,
                    format!("Caso '{case}': ação térmica não finita."),
                ));
            }
            if let Some(m) = member_of(member, out) {
                if m.material.thermal_expansion_per_k.is_none() {
                    out.push(error_member("missing_thermal_expansion", member, format!("Caso '{case}': barra '{member}' sem coeficiente de dilatação térmica declarado.")));
                }
                if m.behavior == MemberBehavior::Truss
                    && (*gradient_y_k_per_m != 0.0 || *gradient_z_k_per_m != 0.0)
                {
                    out.push(error_member("truss_transverse_load", member, format!("Caso '{case}': gradiente térmico em barra de treliça '{member}' exige rigidez à flexão.")));
                }
            }
        }
        Load::ImposedStrain {
            member,
            axial_strain,
            curvature_y_per_m,
            curvature_z_per_m,
        } => {
            if ![axial_strain, curvature_y_per_m, curvature_z_per_m]
                .iter()
                .all(|v| v.is_finite())
            {
                out.push(error_member(
                    "invalid_load",
                    member,
                    format!("Caso '{case}': deformação imposta não finita."),
                ));
            }
            if let Some(m) = member_of(member, out)
                && m.behavior == MemberBehavior::Truss
                && (*curvature_y_per_m != 0.0 || *curvature_z_per_m != 0.0)
            {
                out.push(error_member(
                    "truss_transverse_load",
                    member,
                    format!("Caso '{case}': curvatura imposta em barra de treliça '{member}'."),
                ));
            }
        }
        Load::ShellTraction { shell, traction_pa } => {
            shell_analysis::validate_traction(case, shell, traction_pa, shells, out);
        }
        Load::SupportDisplacement { node, dof, value } => {
            let fixed = supports
                .get(node.as_str())
                .is_some_and(|s| *dof < 6 && s.conditions[*dof] == SupportCondition::Fixed);
            if !fixed || !value.is_finite() {
                out.push(Diagnostic {
                    dof: (*dof < 6).then(|| DOF_LABELS[*dof].into()),
                    ..error_node("invalid_support_displacement", node, format!("Caso '{case}': deslocamento imposto exige grau fixo existente no apoio do nó '{node}' e valor finito."))
                });
            } else if !prescribed.insert((node.clone(), *dof)) {
                out.push(error_node(
                    "duplicate_support_displacement",
                    node,
                    format!(
                        "Caso '{case}': deslocamento imposto repetido no nó '{node}', grau {}.",
                        DOF_LABELS[*dof]
                    ),
                ));
            }
        }
    }
}

/// Section properties at a fraction of the flexible length.
/// Section properties at a fraction of the flexible length (mass ledger).
pub(crate) fn section_at(member: &Member, fraction: f64) -> SectionProperties {
    props_at(member, fraction)
}

fn props_at(member: &Member, fraction: f64) -> SectionProperties {
    match &member.section {
        SectionDefinition::Constant { properties } => *properties,
        SectionDefinition::Variable {
            stations,
            interpolation,
            ..
        } => {
            let index = stations
                .windows(2)
                .position(|w| fraction <= w[1].fraction)
                .unwrap_or(stations.len() - 2);
            let (a, b) = (&stations[index], &stations[index + 1]);
            match interpolation {
                Interpolation::Stepped => a.properties,
                Interpolation::Linear => {
                    let t = (fraction - a.fraction) / (b.fraction - a.fraction);
                    let lerp = |x: f64, y: f64| x + (y - x) * t;
                    let opt = |x: Option<f64>, y: Option<f64>| match (x, y) {
                        (Some(x), Some(y)) => Some(lerp(x, y)),
                        _ => None,
                    };
                    let (p, q) = (a.properties, b.properties);
                    SectionProperties {
                        area_m2: lerp(p.area_m2, q.area_m2),
                        iy_m4: lerp(p.iy_m4, q.iy_m4),
                        iz_m4: lerp(p.iz_m4, q.iz_m4),
                        torsion_j_m4: lerp(p.torsion_j_m4, q.torsion_j_m4),
                        shear_area_y_m2: opt(p.shear_area_y_m2, q.shear_area_y_m2),
                        shear_area_z_m2: opt(p.shear_area_z_m2, q.shear_area_z_m2),
                        depth_y_m: opt(p.depth_y_m, q.depth_y_m),
                        depth_z_m: opt(p.depth_z_m, q.depth_z_m),
                    }
                }
            }
        }
    }
}

pub(crate) struct MemberModel<'a> {
    pub(crate) member: &'a Member,
    pub(crate) start: Vector3<f64>,
    pub(crate) rotation: Matrix3<f64>,
    pub(crate) length: f64,
    /// Element indices of its segments, in order.
    pub(crate) segments: Vec<usize>,
    /// Member-level span actions per case (local axes, whole flexible length).
    pub(crate) loads: Vec<Vec<SpanLoad>>,
}

fn member_span_loads(
    input: &AnalysisInput,
    member: &Member,
    rotation: &Matrix3<f64>,
    length: f64,
) -> Vec<Vec<SpanLoad>> {
    input
        .load_cases
        .iter()
        .map(|case| {
            let mut loads = Vec::new();
            for load in &case.loads {
                match load {
                    Load::Distributed {
                        member: id,
                        frame,
                        start_n_per_m,
                        end_n_per_m,
                    } if *id == member.id => {
                        let convert = |v: &[f64; 3]| match frame {
                            LoadFrame::Local => Vector3::from(*v),
                            LoadFrame::Global => rotation * Vector3::from(*v),
                        };
                        loads.push(SpanLoad::Linear {
                            w0: convert(start_n_per_m),
                            w1: convert(end_n_per_m),
                        });
                    }
                    Load::Point {
                        member: id,
                        frame,
                        fraction,
                        force_n,
                        moment_nm,
                    } if *id == member.id => {
                        let convert = |v: &[f64; 3]| match frame {
                            LoadFrame::Local => Vector3::from(*v),
                            LoadFrame::Global => rotation * Vector3::from(*v),
                        };
                        loads.push(SpanLoad::Point {
                            at: fraction * length,
                            force: convert(force_n),
                            moment: convert(moment_nm),
                        });
                    }
                    Load::Thermal {
                        member: id,
                        uniform_k,
                        gradient_y_k_per_m,
                        gradient_z_k_per_m,
                    } if *id == member.id => {
                        let alpha = member.material.thermal_expansion_per_k.unwrap_or(0.0);
                        // ε(y,z) = α(ΔT + gy·y + gz·z); with σ = N/A − Mz y/Iz + My z/Iy
                        // the conjugate curvatures are κy = α gz and κz = −α gy.
                        loads.push(SpanLoad::Strain {
                            axial: alpha * uniform_k,
                            ky: alpha * gradient_z_k_per_m,
                            kz: -alpha * gradient_y_k_per_m,
                        });
                    }
                    Load::ImposedStrain {
                        member: id,
                        axial_strain,
                        curvature_y_per_m,
                        curvature_z_per_m,
                    } if *id == member.id => {
                        loads.push(SpanLoad::Strain {
                            axial: *axial_strain,
                            ky: *curvature_y_per_m,
                            kz: *curvature_z_per_m,
                        });
                    }
                    _ => {}
                }
            }
            loads
        })
        .collect()
}

/// Restrict member-level loads to the sub-interval [x0, x1] (local coordinates of the segment).
fn segment_loads(loads: &[SpanLoad], length: f64, x0: f64, x1: f64, last: bool) -> Vec<SpanLoad> {
    loads
        .iter()
        .filter_map(|load| match *load {
            SpanLoad::Linear { w0, w1 } => {
                let at = |x: f64| w0 + (w1 - w0) * (x / length);
                Some(SpanLoad::Linear {
                    w0: at(x0),
                    w1: at(x1),
                })
            }
            SpanLoad::Point { at, force, moment } => {
                let inside = at >= x0 && (at < x1 || (last && at <= x1));
                inside.then_some(SpanLoad::Point {
                    at: at - x0,
                    force,
                    moment,
                })
            }
            strain @ SpanLoad::Strain { .. } => Some(strain),
        })
        .collect()
}

pub(crate) struct Discrete<'a> {
    pub(crate) positions: Vec<Vector3<f64>>,
    pub(crate) labels: Vec<String>,
    pub(crate) user_nodes: usize,
    pub(crate) elements: Vec<AssembledBar>,
    pub(crate) shells: Vec<ShellElement>,
    pub(crate) members: Vec<MemberModel<'a>>,
}

impl Discrete<'_> {
    fn all_elements(&self) -> impl Iterator<Item = &dyn Element> {
        self.elements
            .iter()
            .map(|e| e as &dyn Element)
            .chain(self.shells.iter().map(|e| e as &dyn Element))
    }
}

pub(crate) fn discretize<'a>(
    input: &'a AnalysisInput,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<Discrete<'a>> {
    let min_segments = discretization_segments(input);
    let index: BTreeMap<&str, usize> = input
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();
    let mut positions: Vec<Vector3<f64>> = input
        .nodes
        .iter()
        .map(|n| Vector3::from(n.position_m))
        .collect();
    let mut labels: Vec<String> = input.nodes.iter().map(|n| n.id.clone()).collect();
    let user_nodes = positions.len();
    let mut elements = Vec::new();
    let mut members = Vec::new();
    let mut failed = false;
    for member in &input.members {
        let (i, j) = (
            index[member.start_node.as_str()],
            index[member.end_node.as_str()],
        );
        let a = positions[i] + Vector3::from(member.offsets_m[0]);
        let b = positions[j] + Vector3::from(member.offsets_m[1]);
        let length = (b - a).norm();
        let x = (b - a) / length;
        let y = Vector3::from(member.local_y);
        let z = x.cross(&y);
        let rotation = Matrix3::from_rows(&[x.transpose(), y.transpose(), z.transpose()]);
        let kind = if axial_only(member.behavior) {
            Kind::Truss
        } else {
            Kind::Frame
        };
        let count = segment_count(member, min_segments) as usize;
        if let SectionDefinition::Variable { interpolation, .. } = &member.section {
            diagnostics.push(Diagnostic {
                member: Some(member.id.clone()),
                ..diagnostic(Severity::Information, "variable_section_discretized", format!("Barra '{}': seção variável ({}) discretizada em {count} trechos prismáticos com propriedades no ponto médio. Resultado sujeito a erro de discretização; confira a convergência.", member.id, match interpolation { Interpolation::Stepped => "escalonada", Interpolation::Linear => "linear" }))
            });
        }
        let member_loads = member_span_loads(input, member, &rotation, length);
        let mut segment_nodes = vec![i];
        for k in 1..count {
            positions.push(a + (b - a) * (k as f64 / count as f64));
            labels.push(format!("{}#{k}", member.id));
            segment_nodes.push(positions.len() - 1);
        }
        segment_nodes.push(j);
        let mut segment_ids = Vec::new();
        let map_end = |c: &EndCondition| match c {
            EndCondition::Continuous => End::Continuous,
            EndCondition::Released => End::Released,
            EndCondition::Spring { stiffness_si } => End::Spring(*stiffness_si),
        };
        for k in 0..count {
            let x0 = length * k as f64 / count as f64;
            // The last segment ends exactly at the member length, so a load at
            // fraction 1 is never lost to rounding of length·n/n.
            let x1 = if k + 1 == count {
                length
            } else {
                length * (k + 1) as f64 / count as f64
            };
            let mid = (k as f64 + 0.5) / count as f64;
            let section = props_at(member, mid);
            let timoshenko = member.formulation == Formulation::Timoshenko;
            let props = Props {
                e: member.material.elastic_modulus_pa,
                g: member.material.shear_modulus_pa,
                area: section.area_m2,
                iy: section.iy_m4,
                iz: section.iz_m4,
                j: section.torsion_j_m4,
                shear_y: section.shear_area_y_m2.filter(|_| timoshenko),
                shear_z: section.shear_area_z_m2.filter(|_| timoshenko),
            };
            let continuous = [End::Continuous; 6];
            let ends = [
                if k == 0 {
                    member.releases[0].map(|c| map_end(&c))
                } else {
                    continuous
                },
                if k + 1 == count {
                    member.releases[1].map(|c| map_end(&c))
                } else {
                    continuous
                },
            ];
            let offsets = [
                if k == 0 {
                    Vector3::from(member.offsets_m[0])
                } else {
                    Vector3::zeros()
                },
                if k + 1 == count {
                    Vector3::from(member.offsets_m[1])
                } else {
                    Vector3::zeros()
                },
            ];
            let bar = BarSegment {
                label: member.id.clone(),
                nodes: [segment_nodes[k], segment_nodes[k + 1]],
                kind,
                props,
                length: x1 - x0,
                rotation,
                offsets,
                ends,
                loads: member_loads
                    .iter()
                    .map(|l| segment_loads(l, length, x0, x1, k + 1 == count))
                    .collect(),
            };
            match AssembledBar::new(bar) {
                Ok(element) => {
                    segment_ids.push(elements.len());
                    elements.push(element);
                }
                Err(error) => {
                    failed = true;
                    diagnostics.push(error_member("member_mechanism", &member.id, error.0));
                    break;
                }
            }
        }
        members.push(MemberModel {
            member,
            start: a,
            rotation,
            length,
            segments: segment_ids,
            loads: member_loads,
        });
    }
    let node_positions: BTreeMap<&str, [f64; 3]> = input
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.position_m))
        .collect();
    let shells = shell_analysis::build(input, &index, &node_positions);
    if shells.len() != input.shells.len() {
        failed = true;
        diagnostics.push(diagnostic(
            Severity::Error,
            "shell_degenerate",
            "Elemento de casca sem geometria válida.".into(),
        ));
    }
    (!failed).then_some(Discrete {
        positions,
        labels,
        user_nodes,
        elements,
        shells,
        members,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Slot {
    Inactive,
    Free(usize),
    Prescribed(usize),
    /// Eliminated by a multipoint constraint (PRU-024).
    Dependent(usize),
}

fn solve(
    input: &AnalysisInput,
    cancel: &AtomicBool,
    diagnostics: &mut Vec<Diagnostic>,
    result: &mut AnalysisResult,
    capture: &mut Option<FreeSystem>,
    assembly: &mut AssemblyCapture,
) -> AnalysisStatus {
    let settings = &input.settings;
    let Some(model) = discretize(input, diagnostics) else {
        return AnalysisStatus::Refused;
    };
    if cancel.load(Ordering::Acquire) {
        return AnalysisStatus::Cancelled;
    }
    let node_count = model.positions.len();
    let node_index: BTreeMap<&str, usize> = input
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();
    // Node frames: support axes (rows) or identity.
    let mut frames = vec![Matrix3::identity(); node_count];
    let mut conditions = vec![[SupportCondition::Free; 6]; node_count];
    for support in &input.supports {
        let i = node_index[support.node.as_str()];
        if let Some(rows) = &support.axes {
            frames[i] = axes_matrix(rows);
        }
        conditions[i] = support.conditions;
    }
    // Active groups from element coupling and support springs.
    let mut active = vec![[false; 2]; node_count];
    for element in model.all_elements() {
        for (node, coupling) in element.nodes().iter().zip(element.coupling()) {
            active[*node][0] |= coupling[0];
            active[*node][1] |= coupling[1];
        }
    }
    for (i, condition) in conditions.iter().enumerate() {
        for (dof, c) in condition.iter().enumerate() {
            if let SupportCondition::Spring { .. } = c {
                active[i][dof / 3] = true;
            }
        }
    }
    // Multipoint constraints (PRU-024): checked before numbering; dependent
    // degrees and the degrees they reference are activated one by one.
    let plan = if input.coupling.is_empty() {
        crate::constraints::Plan::default()
    } else {
        match crate::constraints::plan(input, &node_index, diagnostics) {
            Some(plan) => plan,
            None => return AnalysisStatus::Refused,
        }
    };
    let mut dof_active: Vec<[bool; 6]> = active
        .iter()
        .map(|groups| std::array::from_fn(|dof| groups[dof / 3]))
        .collect();
    for ((node, dof), (_, terms)) in &plan.dependents {
        dof_active[*node][*dof] = true;
        for ((master, component), _) in terms {
            if frames[*master] == Matrix3::identity() {
                dof_active[*master][*component] = true;
            } else {
                let group = component / 3;
                for k in 0..3 {
                    dof_active[*master][3 * group + k] = true;
                }
            }
        }
    }
    // Restraints and springs on inactive groups have no effect: warn, never activate.
    for support in &input.supports {
        let i = node_index[support.node.as_str()];
        for dof in 0..6 {
            if support.conditions[dof] == SupportCondition::Fixed && !dof_active[i][dof] {
                diagnostics.push(Diagnostic {
                    node: Some(support.node.clone()),
                    dof: Some(DOF_LABELS[dof].into()),
                    ..diagnostic(Severity::Warning, "restraint_on_inactive_dof", format!("O apoio do nó '{}' restringe {}, mas nenhum elemento usa esse grau; a restrição não tem efeito e o grau foi eliminado.", support.node, DOF_LABELS[dof]))
                });
            }
        }
    }
    let mut slots = vec![[Slot::Inactive; 6]; node_count];
    let (mut free, mut prescribed, mut inactive, mut dependent) = (0, 0, 0, 0);
    for i in 0..node_count {
        for dof in 0..6 {
            if !dof_active[i][dof] {
                inactive += 1;
                continue;
            }
            slots[i][dof] = if plan.dependents.contains_key(&(i, dof)) {
                dependent += 1;
                Slot::Dependent(dependent - 1)
            } else if conditions[i][dof] == SupportCondition::Fixed {
                prescribed += 1;
                Slot::Prescribed(prescribed - 1)
            } else {
                free += 1;
                Slot::Free(free - 1)
            };
        }
    }
    result.dofs = DofSummary {
        nodes: model.user_nodes,
        internal_nodes: node_count - model.user_nodes,
        elements: model.elements.len() + model.shells.len(),
        free,
        prescribed,
        inactive_eliminated: inactive,
        profile_entries: 0,
        estimated_memory_bytes: 0,
    };
    if dependent > 0 {
        diagnostics.push(diagnostic(Severity::Information, "constraints_applied", format!("{dependent} graus dependentes eliminados por vínculos multiponto (transformação exata mestre–escravo, sem penalidade).")));
    }
    for (i, groups) in dof_active.iter().enumerate().take(model.user_nodes) {
        for (g, name) in [(0, "translações"), (1, "rotações")] {
            let part = &groups[3 * g..3 * g + 3];
            if part.iter().any(|a| *a) && !part.iter().all(|a| *a) {
                let missing: Vec<&str> = (0..3)
                    .filter(|k| !part[*k])
                    .map(|k| DOF_LABELS[3 * g + k])
                    .collect();
                diagnostics.push(Diagnostic {
                    node: Some(model.labels[i].clone()),
                    ..diagnostic(Severity::Information, "partially_active_dofs", format!("Nó '{}': só parte das {name} participa do modelo (por vínculo); {} não pertence(m) ao modelo e é(são) informado(s) como zero, sem valor calculado.", model.labels[i], missing.join(", ")))
                });
            }
        }
    }
    if inactive > 0 {
        diagnostics.push(diagnostic(Severity::Information, "inactive_dofs_eliminated", format!("{inactive} graus sem elemento (por exemplo, rotações de nós só de treliça) foram eliminados da numeração, sem molas artificiais.")));
    }
    // Loads on inactive degrees cannot be resisted: refuse instead of dropping them.
    let mut refused = false;
    for case in &input.load_cases {
        for load in &case.loads {
            if let Load::Nodal {
                node,
                force_n,
                moment_nm,
            } = load
            {
                let i = node_index[node.as_str()];
                for (group, values) in [(0, force_n), (1, moment_nm)] {
                    let local = frames[i] * Vector3::from(*values);
                    if (0..3).any(|k| !dof_active[i][3 * group + k] && local[k] != 0.0) {
                        refused = true;
                        diagnostics.push(error_node("load_on_inactive_dof", node, format!("Caso '{}': {} aplicado no nó '{node}', que não tem rigidez {} (grau eliminado).", case.id, if group == 0 { "força" } else { "momento" }, if group == 0 { "translacional" } else { "rotacional" })));
                    }
                }
            }
        }
    }
    if refused {
        return AnalysisStatus::Refused;
    }
    if free == 0 {
        diagnostics.push(diagnostic(
            Severity::Information,
            "no_free_dof",
            "Todos os graus ativos estão restringidos; as reações resultam diretamente das ações."
                .into(),
        ));
    }
    if free > settings.max_dofs {
        diagnostics.push(diagnostic(
            Severity::Error,
            "dof_limit_exceeded",
            format!(
                "O modelo tem {free} equações livres, acima do limite de {}.",
                settings.max_dofs
            ),
        ));
        return AnalysisStatus::LimitExceeded;
    }
    // Assembly in node frames.
    let total = free + prescribed;
    let global_index = |slot: Slot| match slot {
        Slot::Free(k) => Some(k),
        Slot::Prescribed(k) => Some(free + k),
        Slot::Dependent(k) => Some(total + k),
        Slot::Inactive => None,
    };
    // Rows of T for the dependent equations, on independent equations.
    let transformation = crate::constraints::Transformation {
        independent: total,
        dependent: {
            let mut rows = vec![Vec::new(); dependent];
            for ((node, dof), (_, terms)) in &plan.dependents {
                let Slot::Dependent(k) = slots[*node][*dof] else {
                    continue;
                };
                let mut row: BTreeMap<usize, f64> = BTreeMap::new();
                for ((master, component), c) in terms {
                    // Global component e of the master from its frame dofs: u_e = Σ_k B[k][e]·q_k.
                    let group = component / 3;
                    for k in 0..3 {
                        let b = frames[*master][(k, component % 3)];
                        if b == 0.0 {
                            continue;
                        }
                        if let Some(g) =
                            global_index(slots[*master][3 * group + k]).filter(|g| *g < total)
                        {
                            *row.entry(g).or_insert(0.0) += c * b;
                        }
                    }
                }
                row.retain(|_, c| *c != 0.0);
                rows[k] = row.into_iter().collect();
            }
            rows
        },
    };
    let mut full = SymmetricTriplets::new(total + dependent);
    let frame_block = |nodes: &[usize]| {
        let mut b = DMatrix::zeros(6 * nodes.len(), 6 * nodes.len());
        for (k, node) in nodes.iter().enumerate() {
            for g in 0..2 {
                b.view_mut((6 * k + 3 * g, 6 * k + 3 * g), (3, 3))
                    .copy_from(&frames[*node]);
            }
        }
        b
    };
    let element_map = |nodes: &[usize]| -> Vec<Option<usize>> {
        nodes
            .iter()
            .flat_map(|n| {
                (0..6)
                    .map(|d| global_index(slots[*n][d]))
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    for (count, element) in model.all_elements().enumerate() {
        if count % 256 == 0 && cancel.load(Ordering::Acquire) {
            return AnalysisStatus::Cancelled;
        }
        let b = frame_block(element.nodes());
        let k = &b * element.stiffness() * b.transpose();
        let map = element_map(element.nodes());
        for (r, gr) in map.iter().enumerate() {
            let Some(gr) = gr else { continue };
            for (c, gc) in map.iter().enumerate() {
                let Some(gc) = gc else { continue };
                if gr <= gc {
                    full.add_upper(*gr, *gc, k[(r, c)]);
                }
            }
        }
    }
    for (i, condition) in conditions.iter().enumerate() {
        for (dof, c) in condition.iter().enumerate() {
            if let (SupportCondition::Spring { stiffness_si }, Some(g)) =
                (c, global_index(slots[i][dof]))
            {
                full.add_upper(g, g, *stiffness_si);
            }
        }
    }
    // Exact elimination K* = Tᵀ·K·T; `full_ext` keeps the extended matrix for
    // the constraint forces and the strain energy.
    let full_ext = full;
    if dependent > 0 {
        // Estimate K* before assembling it: the extended matrix plus every
        // product term of Tᵀ·K·T (an upper bound, duplicates not merged).
        let products = transformation.product_entries(&full_ext);
        let estimate = (full_ext.nonzeros() as u64)
            .saturating_add(products)
            .saturating_mul(crate::condensation::TRIPLET_BYTES);
        if estimate > settings.max_memory_bytes {
            result.dofs.estimated_memory_bytes = estimate;
            diagnostics.push(diagnostic(Severity::Error, "memory_limit_exceeded", format!("A matriz transformada K* = Tᵀ·K·T exigiria cerca de {estimate} bytes ({products} produtos de termos), acima do limite de {} bytes; nada foi montado. Reduza os vínculos com muitos termos ou o tamanho do modelo.", settings.max_memory_bytes)));
            return AnalysisStatus::LimitExceeded;
        }
    }
    let full = if dependent > 0 {
        transformation.matrix(&full_ext)
    } else {
        full_ext.clone()
    };
    let mut kff = SymmetricTriplets::new(free);
    for (r, c, v) in full.entries() {
        if r < free && c < free {
            kff.add_upper(r, c, v);
        }
    }
    // Mass of the free equations (PRU-028), assembled in the node frames and
    // transformed by the same T as the stiffness: M* = Tᵀ·M·T. Rotational
    // inertia of dependent degrees and the parallel-axis terms of rigid
    // links and diaphragms follow from T exactly.
    let modal_system = if let Some(modal) = settings.modal.as_ref() {
        let Some(blocks) =
            crate::mass::blocks(input, modal, &model, &node_index, &dof_active, diagnostics)
        else {
            return AnalysisStatus::Refused;
        };
        let mut mass_ext = SymmetricTriplets::new(total + dependent);
        for (count, block) in blocks.iter().enumerate() {
            if count % 256 == 0 && cancel.load(Ordering::Acquire) {
                return AnalysisStatus::Cancelled;
            }
            let b = frame_block(&block.nodes);
            let m = &b * &block.matrix * b.transpose();
            let map = element_map(&block.nodes);
            for (r, gr) in map.iter().enumerate() {
                let Some(gr) = gr else { continue };
                for (c, gc) in map.iter().enumerate() {
                    let Some(gc) = gc else { continue };
                    if gr <= gc {
                        mass_ext.add_upper(*gr, *gc, m[(r, c)]);
                    }
                }
            }
        }
        if dependent > 0 {
            let products = transformation.product_entries(&mass_ext);
            let estimate = (mass_ext.nonzeros() as u64)
                .saturating_add(products)
                .saturating_mul(crate::condensation::TRIPLET_BYTES);
            if estimate > settings.max_memory_bytes {
                result.dofs.estimated_memory_bytes = estimate;
                diagnostics.push(diagnostic(Severity::Error, "memory_limit_exceeded", format!("A massa transformada M* = Tᵀ·M·T exigiria cerca de {estimate} bytes, acima do limite de {} bytes; nada foi montado.", settings.max_memory_bytes)));
                return AnalysisStatus::LimitExceeded;
            }
        }
        let mass_star = if dependent > 0 {
            transformation.matrix(&mass_ext)
        } else {
            mass_ext.clone()
        };
        let mut mff = SymmetricTriplets::new(free);
        for (r, c, v) in mass_star.entries() {
            if r < free && c < free {
                mff.add_upper(r, c, v);
            }
        }
        let dofs: Vec<[crate::modal::Equation; 6]> = slots
            .iter()
            .map(|node| {
                node.map(|slot| match slot {
                    Slot::Inactive => crate::modal::Equation::Inactive,
                    Slot::Free(k) => crate::modal::Equation::Free(k),
                    Slot::Prescribed(k) => crate::modal::Equation::Prescribed(k),
                    Slot::Dependent(k) => crate::modal::Equation::Dependent(k),
                })
            })
            .collect();
        Some(crate::modal::ModalSystem::new(
            input,
            modal,
            kff.clone(),
            mff,
            &mass_ext,
            model.labels.clone(),
            model.user_nodes,
            frames.clone(),
            dofs,
            (free, prescribed),
            transformation.dependent.clone(),
        ))
    } else {
        None
    };
    if assembly.only {
        assembly.modal = modal_system;
        return AnalysisStatus::Solved;
    }
    // Ordering and memory estimate before allocating the profile.
    let order = sparse::reverse_cuthill_mckee(&kff);
    let mut inverse = vec![0; free];
    for (new, &old) in order.iter().enumerate() {
        inverse[old] = new;
    }
    let first = sparse::profile(&kff, &inverse);
    let entries = sparse::profile_entries(&first);
    let memory = (entries as u64) * 8
        + (full.nonzeros() as u64) * 64
        + (total as u64) * 8 * (8 + input.load_cases.len() as u64);
    result.dofs.profile_entries = entries;
    result.dofs.estimated_memory_bytes = memory;
    if memory > settings.max_memory_bytes {
        diagnostics.push(diagnostic(Severity::Error, "memory_limit_exceeded", format!("Memória estimada da fatoração ({memory} bytes; perfil com {entries} coeficientes) acima do limite de {} bytes.", settings.max_memory_bytes)));
        return AnalysisStatus::LimitExceeded;
    }
    // Inverse map equation → (node, dof) for diagnostics.
    let mut equation_owner = vec![(0usize, 0usize); total];
    for (i, node_slots) in slots.iter().enumerate() {
        for (dof, slot) in node_slots.iter().enumerate() {
            if let Some(g) = global_index(*slot).filter(|g| *g < total) {
                equation_owner[g] = (i, dof);
            }
        }
    }
    if let Some(system) = capture.as_mut() {
        system.equations = equation_owner[..free]
            .iter()
            .map(|(n, d)| (model.labels[*n].clone(), *d))
            .collect();
        let mut dense = vec![vec![0.0; free]; free];
        for (r, c, v) in kff.entries() {
            dense[r][c] = v;
            dense[c][r] = v;
        }
        system.matrix = dense;
    }
    let describe = |equation: usize| {
        let (node, dof) = equation_owner[equation];
        let rotated = node < model.user_nodes
            && input
                .supports
                .iter()
                .any(|s| s.node == model.labels[node] && s.axes.is_some());
        (
            model.labels[node].clone(),
            format!(
                "{}{}",
                DOF_LABELS[dof],
                if rotated { " (eixos do apoio)" } else { "" }
            ),
        )
    };
    let factor = match sparse::factor(&kff, order, settings.pivot_tolerance, MAX_MODES, cancel) {
        FactorOutcome::Cancelled => return AnalysisStatus::Cancelled,
        FactorOutcome::Singular(pivots) => {
            for pivot in pivots {
                let (node, dof) = describe(pivot.equation);
                let mut components: Vec<(usize, f64)> = pivot
                    .mode
                    .iter()
                    .copied()
                    .enumerate()
                    .filter(|(_, v)| v.abs() > 1.0e-6)
                    .collect();
                components.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()).then(a.0.cmp(&b.0)));
                let mode = components
                    .into_iter()
                    .take(12)
                    .map(|(eq, value)| {
                        let (node, dof) = describe(eq);
                        ModeComponent { node, dof, value }
                    })
                    .collect();
                diagnostics.push(Diagnostic {
                    severity: Severity::Error,
                    code: "singular_mechanism".into(),
                    message: format!("Pivô nulo (d/K = {:.3e}) no nó '{node}', grau {dof}: a estrutura pode se mover sem resistência (mecanismo). Nenhum resultado foi produzido e nenhuma rigidez foi acrescentada.", pivot.relative_pivot),
                    node: Some(node),
                    member: None,
                    dof: Some(dof),
                    constraint: None,
                    mode,
                });
            }
            return AnalysisStatus::SingularMechanism;
        }
        FactorOutcome::Factored(factor) => factor,
    };
    result.max_pivot_ratio = Some(factor.max_pivot_ratio);
    // Condition estimate of the diagonally scaled matrix (unit invariant).
    let scale: Vec<f64> = kff
        .diagonal()
        .iter()
        .map(|d| 1.0 / d.abs().sqrt())
        .collect();
    let condition = kff.scaled_norm_inf(&scale) * sparse::inverse_norm_estimate(&factor, &scale);
    result.condition_estimate = (free > 0).then_some(condition);
    if free > 0 && (!condition.is_finite() || condition > settings.max_condition_estimate) {
        diagnostics.push(diagnostic(Severity::Error, "ill_conditioned", format!("Número de condição estimado {condition:.3e} (matriz escalada pela diagonal) acima do limite {:.1e}. Resultados não são apresentados; revise rigidezes muito discrepantes ou vínculos quase singulares.", settings.max_condition_estimate)));
        return AnalysisStatus::IllConditioned;
    }
    if cancel.load(Ordering::Acquire) {
        return AnalysisStatus::Cancelled;
    }
    // Diaphragm reports: flexibility of the master in (ux, uy, rz).
    if !input.coupling.is_empty() {
        let reports = plan
            .diaphragms
            .iter()
            .map(|d| {
                let m = d.master;
                let equations: Option<Vec<usize>> = (frames[m] == Matrix3::identity())
                    .then(|| {
                        [0, 1, 5]
                            .iter()
                            .map(|dof| match slots[m][*dof] {
                                Slot::Free(k) => Some(k),
                                _ => None,
                            })
                            .collect()
                    })
                    .flatten();
                let flexibility = equations.map(|eqs| {
                    let mut f = [[0.0; 3]; 3];
                    for (j, eq) in eqs.iter().enumerate() {
                        let mut unit = vec![0.0; free];
                        unit[*eq] = 1.0;
                        let u = factor.solve(&unit);
                        for (i, row) in eqs.iter().enumerate() {
                            f[i][j] = u[*row];
                        }
                    }
                    f
                });
                crate::constraints::report_diaphragm(
                    d,
                    model.positions[m],
                    flexibility,
                    diagnostics,
                )
            })
            .collect();
        result.coupling = Some(CouplingReport {
            method: "Eliminação mestre–escravo exata: u = T·q, K* = Tᵀ·K·T, F* = Tᵀ·F; sem penalidade nem rigidez artificial.".into(),
            dependent_dofs: dependent,
            diaphragms: reports,
            substructures: Vec::new(),
            retained_equations: None,
        });
    }
    // Natural modes on the factor of K (PRU-028): K is positive definite
    // here (every pivot positive), so ω² = 0 never reaches the procedure.
    if let (Some(system), Some(modal)) = (&modal_system, settings.modal.as_ref()) {
        let budget = settings.max_memory_bytes.saturating_sub(memory);
        let (report, status) =
            crate::modal::solve(modal, system, &factor, budget, cancel, diagnostics);
        result.modal = Some(report);
        if status != AnalysisStatus::Solved {
            return status;
        }
    }
    // Static condensation of subsystems (superelements), when declared.
    let condensed = if input.coupling.substructures.is_empty() {
        None
    } else {
        let mut groups = Vec::new();
        for sub in &input.coupling.substructures {
            let group: Vec<usize> = sub
                .internal_nodes
                .iter()
                .flat_map(|n| slots[node_index[n.as_str()]])
                .filter_map(|slot| match slot {
                    Slot::Free(k) => Some(k),
                    _ => None,
                })
                .collect();
            if group.is_empty() {
                diagnostics.push(Diagnostic {
                    constraint: Some(sub.id.clone()),
                    ..diagnostic(
                        Severity::Error,
                        "substructure_without_free_equations",
                        format!(
                            "Subsistema '{}': os nós internos não têm equações livres a condensar.",
                            sub.id
                        ),
                    )
                });
                return AnalysisStatus::Refused;
            }
            groups.push(group);
        }
        match crate::condensation::Condensed::new(
            &kff,
            &groups,
            settings.pivot_tolerance,
            // The full factor stays alive: only the remaining budget.
            settings.max_memory_bytes.saturating_sub(memory),
            cancel,
        ) {
            Ok(condensed) => {
                let boundaries = condensed.boundaries();
                if let Some(report) = result.coupling.as_mut() {
                    report.retained_equations = Some(condensed.retained.len());
                    report.substructures = input
                        .coupling
                        .substructures
                        .iter()
                        .zip(&groups)
                        .zip(boundaries)
                        .map(|((sub, group), boundary)| SubstructureReport {
                            id: sub.id.clone(),
                            internal_equations: group.len(),
                            boundary: boundary
                                .iter()
                                .map(|eq| {
                                    let (node, dof) = describe(*eq);
                                    DofRef { node, dof }
                                })
                                .collect(),
                        })
                        .collect();
                }
                diagnostics.push(diagnostic(Severity::Information, "static_condensation", format!("{} subsistema(s) condensado(s) sobre {} equações de contorno; deslocamentos internos recuperados e resíduo conferido no sistema completo.", groups.len(), condensed.retained.len())));
                Some(condensed)
            }
            Err(crate::condensation::CondensationError::Cancelled) => {
                return AnalysisStatus::Cancelled;
            }
            Err(crate::condensation::CondensationError::Memory(bytes)) => {
                diagnostics.push(diagnostic(
                    Severity::Error,
                    "memory_limit_exceeded",
                    format!(
                        "A condensação exige cerca de {bytes} bytes (complemento de Schur denso do contorno, perfis e acoplamentos), acima dos {} bytes que restam do limite de {} bytes após a fatoração completa ({memory} bytes). Nada foi alocado; reduza o contorno dos subsistemas.",
                        settings.max_memory_bytes.saturating_sub(memory),
                        settings.max_memory_bytes
                    ),
                ));
                return AnalysisStatus::LimitExceeded;
            }
            Err(crate::condensation::CondensationError::Coupled { a, b, equations }) => {
                let (node_a, dof_a) = describe(equations.0);
                let (node_b, _) = describe(equations.1);
                diagnostics.push(Diagnostic {
                    node: Some(node_a.clone()),
                    dof: Some(dof_a),
                    constraint: Some(input.coupling.substructures[a].id.clone()),
                    ..diagnostic(Severity::Error, "substructures_coupled", format!("Os subsistemas '{}' e '{}' estão ligados diretamente (nós '{node_a}' e '{node_b}'); declare-os como um só subsistema ou mantenha o nó de ligação no contorno.", input.coupling.substructures[a].id, input.coupling.substructures[b].id))
                });
                return AnalysisStatus::Refused;
            }
            Err(crate::condensation::CondensationError::Singular {
                subsystem,
                equation,
            }) => {
                let (node, dof) = describe(equation);
                diagnostics.push(Diagnostic {
                    node: Some(node.clone()),
                    dof: Some(dof.clone()),
                    constraint: subsystem.map(|s| input.coupling.substructures[s].id.clone()),
                    ..diagnostic(Severity::Error, "substructure_singular", format!("Pivô nulo na condensação, nó '{node}', grau {dof}; nenhum resultado foi produzido."))
                });
                return AnalysisStatus::SingularMechanism;
            }
        }
    };
    // Load vectors and solution per case.
    let norm_k = kff.norm_inf();
    let mut cases = Vec::new();
    let real_cases = input.load_cases.len() - assembly.unit_cases;
    let unit_modes: Vec<Vec<f64>> = match (&modal_system, &result.modal) {
        (Some(system), Some(report)) if assembly.unit_cases > 0 => {
            if report.modes.len() > assembly.unit_cases {
                diagnostics.push(diagnostic(Severity::Error, "dynamic_modes_limit", format!("{} modos devolvidos para completar um autovalor múltiplo, acima dos {} previstos; peça mais modos.", report.modes.len(), assembly.unit_cases)));
                return AnalysisStatus::Refused;
            }
            let vectors: Result<Vec<_>, String> = report
                .modes
                .iter()
                .map(|mode| system.vector(&mode.shape))
                .collect();
            match vectors {
                Ok(vectors) => vectors,
                Err(e) => {
                    diagnostics.push(diagnostic(Severity::Error, "dynamic_mode_shape", e));
                    return AnalysisStatus::IllConditioned;
                }
            }
        }
        _ => Vec::new(),
    };
    for (case_index, case) in input.load_cases.iter().enumerate() {
        let unit = case_index.checked_sub(real_cases);
        if unit.is_some_and(|k| k >= unit_modes.len()) {
            break;
        }
        let mut load = vec![0.0; total + dependent];
        let mut imposed = vec![0.0; prescribed];
        for item in &case.loads {
            match item {
                Load::Nodal {
                    node,
                    force_n,
                    moment_nm,
                } => {
                    let i = node_index[node.as_str()];
                    let local = [
                        frames[i] * Vector3::from(*force_n),
                        frames[i] * Vector3::from(*moment_nm),
                    ];
                    for dof in 0..6 {
                        if let Some(g) = global_index(slots[i][dof]) {
                            load[g] += local[dof / 3][dof % 3];
                        }
                    }
                }
                Load::SupportDisplacement { node, dof, value } => {
                    let i = node_index[node.as_str()];
                    if let Slot::Prescribed(k) = slots[i][*dof] {
                        imposed[k] = *value;
                    } else {
                        diagnostics.push(Diagnostic {
                            dof: Some(DOF_LABELS[*dof].into()),
                            ..error_node("support_displacement_on_inactive_dof", node, format!("Caso '{}': deslocamento imposto em grau eliminado do nó '{node}'.", case.id))
                        });
                        return AnalysisStatus::Refused;
                    }
                }
                _ => {}
            }
        }
        for element in model.all_elements() {
            let b = frame_block(element.nodes());
            let f = &b * element.fixed_end_forces(case_index);
            for (r, g) in element_map(element.nodes()).iter().enumerate() {
                if let Some(g) = g {
                    load[*g] -= f[r];
                }
            }
        }
        // Loads on dependent degrees are transferred to the independent ones
        // (force and moment equivalent): F* = Tᵀ·F.
        let load_ext = load;
        let load = transformation.vector(&load_ext);
        let mut rhs: Vec<f64> = load[..free].to_vec();
        if imposed.iter().any(|v| *v != 0.0) {
            for (r, c, v) in full.entries() {
                if r < free && c >= free {
                    rhs[r] -= v * imposed[c - free];
                }
            }
        }
        if let Some(k) = unit {
            rhs = kff.multiply(&unit_modes[k]);
        } else if let Some(system) = capture.as_mut() {
            system.rhs.push(rhs.clone());
        }
        let mut condensed_work = None;
        let u = match &condensed {
            Some(condensed) => {
                let solution = condensed.solve(&rhs);
                condensed_work = Some(solution.work);
                solution.displacement
            }
            None => factor.solve(&rhs),
        };
        let ku = kff.multiply(&u);
        let residual = ku
            .iter()
            .zip(&rhs)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f64::max);
        let scale = norm_k * u.iter().fold(0.0_f64, |m, v| m.max(v.abs()))
            + rhs.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
        let relative_residual = if scale > 0.0 { residual / scale } else { 0.0 };
        if !relative_residual.is_finite()
            || relative_residual > settings.residual_tolerance
            || u.iter().any(|v| !v.is_finite())
        {
            diagnostics.push(diagnostic(
                Severity::Error,
                "residual_exceeded",
                format!(
                    "Caso '{}': resíduo relativo {relative_residual:.3e} acima de {:.1e}.",
                    case.id, settings.residual_tolerance
                ),
            ));
            return AnalysisStatus::IllConditioned;
        }
        let mut independent = vec![0.0; total];
        independent[..free].copy_from_slice(&u);
        independent[free..].copy_from_slice(&imposed);
        let displacement = transformation.expand(&independent);
        // Reactions at prescribed dofs: R = K u − F (node frame), springs: −k u.
        let mut reaction_frame = vec![[0.0; 6]; node_count];
        let mut has_reaction = vec![false; node_count];
        // Forces that hold an imposed displacement before the structure
        // follows it: on a determinate structure they cancel to round-off.
        let mut held = vec![0.0; total];
        {
            let mut kv = vec![0.0; total];
            for (r, c, v) in full.entries() {
                if c >= free {
                    held[r] += (v * imposed[c - free]).abs();
                }
                if r >= free && r != c {
                    held[c] += (v * imposed[r - free]).abs();
                }
                if r >= free || c >= free {
                    kv[r] += v * displacement[c];
                    if r != c {
                        kv[c] += v * displacement[r];
                    }
                }
            }
            for i in 0..node_count {
                for dof in 0..6 {
                    match (slots[i][dof], conditions[i][dof]) {
                        (Slot::Prescribed(k), _) => {
                            reaction_frame[i][dof] = kv[free + k] - load[free + k];
                            has_reaction[i] = true;
                        }
                        (Slot::Free(k), SupportCondition::Spring { stiffness_si }) => {
                            reaction_frame[i][dof] = -stiffness_si * u[k];
                            has_reaction[i] = true;
                        }
                        (Slot::Dependent(k), SupportCondition::Spring { stiffness_si }) => {
                            reaction_frame[i][dof] = -stiffness_si * displacement[total + k];
                            has_reaction[i] = true;
                        }
                        _ => {}
                    }
                }
            }
        }
        let to_global = |i: usize, v: [f64; 6]| -> ([f64; 3], [f64; 3]) {
            let f = frames[i].transpose() * Vector3::new(v[0], v[1], v[2]);
            let m = frames[i].transpose() * Vector3::new(v[3], v[4], v[5]);
            ([f.x, f.y, f.z], [m.x, m.y, m.z])
        };
        let node_displacement = |i: usize| -> [f64; 6] {
            let mut v = [0.0; 6];
            for (dof, value) in v.iter_mut().enumerate() {
                if let Some(g) = global_index(slots[i][dof]) {
                    *value = displacement[g];
                }
            }
            let (t, r) = to_global(i, v);
            [t[0], t[1], t[2], r[0], r[1], r[2]]
        };
        let displacements: Vec<NodeDisplacement> = (0..model.user_nodes)
            .map(|i| {
                let v = node_displacement(i);
                NodeDisplacement {
                    node: model.labels[i].clone(),
                    translation_m: dof_active[i][..3]
                        .iter()
                        .any(|a| *a)
                        .then_some([v[0], v[1], v[2]]),
                    rotation_rad: dof_active[i][3..]
                        .iter()
                        .any(|a| *a)
                        .then_some([v[3], v[4], v[5]]),
                }
            })
            .collect();
        let reactions: Vec<NodeReaction> = (0..model.user_nodes)
            .filter(|i| has_reaction[*i])
            .map(|i| {
                let (force_n, moment_nm) = to_global(i, reaction_frame[i]);
                NodeReaction {
                    node: model.labels[i].clone(),
                    force_n,
                    moment_nm,
                }
            })
            .collect();
        // Member recovery.
        let mut members = Vec::new();
        for mm in &model.members {
            let element_global = |e: &AssembledBar| {
                let mut v = DVector::zeros(12);
                for (k, node) in e.nodes().iter().enumerate() {
                    let d = node_displacement(*node);
                    for (dof, value) in d.iter().enumerate() {
                        v[6 * k + dof] = *value;
                    }
                }
                v
            };
            let first = &model.elements[mm.segments[0]];
            let last = &model.elements[*mm.segments.last().unwrap_or(&mm.segments[0])];
            let start_forces = first.bar.end_forces(
                &first.condensed,
                &first.local_node_displacements(&element_global(first)),
                case_index,
            );
            let end_forces = last.bar.end_forces(
                &last.condensed,
                &last.local_node_displacements(&element_global(last)),
                case_index,
            );
            let fs = Vector3::new(start_forces[0], start_forces[1], start_forces[2]);
            let ms = Vector3::new(start_forces[3], start_forces[4], start_forces[5]);
            let mut positions: Vec<f64> = (0..settings.stations_per_member)
                .map(|k| mm.length * k as f64 / (settings.stations_per_member - 1) as f64)
                .collect();
            for load in &mm.loads[case_index] {
                if let SpanLoad::Point { at, .. } = load {
                    positions.push(*at);
                }
            }
            positions.sort_by(f64::total_cmp);
            positions.dedup();
            let stations = positions
                .into_iter()
                .map(|x| {
                    let (lf, lm) = loads_before(&mm.loads[case_index], mm.length, x);
                    let f = -(fs + lf);
                    let m = -(ms + (Vector3::x() * -x).cross(&fs) + lm);
                    let truss = mm.member.behavior == MemberBehavior::Truss;
                    StationForces {
                        x_m: x,
                        n_n: f.x,
                        vy_n: if truss { 0.0 } else { f.y },
                        vz_n: if truss { 0.0 } else { f.z },
                        t_nm: if truss { 0.0 } else { m.x },
                        my_nm: if truss { 0.0 } else { m.y },
                        mz_nm: if truss { 0.0 } else { m.z },
                    }
                })
                .collect();
            let mut ends = [[0.0; 6]; 2];
            for k in 0..6 {
                ends[0][k] = start_forces[k];
                ends[1][k] = end_forces[6 + k];
            }
            members.push(MemberResult {
                member: mm.member.id.clone(),
                flexible_length_m: mm.length,
                sub_elements: mm.segments.len(),
                end_forces_local: ends,
                stations,
            });
        }
        if unit.is_some() {
            assembly.units.push(crate::dynamics::UnitResponse::new(
                &displacements,
                &reactions,
                &members,
            ));
            continue;
        }
        // Scale of the equivalent nodal actions (includes self-equilibrated
        // thermal and imposed-strain actions, whose resultant is zero) and of
        // the forces cancelled by a settlement.
        let mut equivalent = [0.0; 2];
        for node_slots in &slots {
            for (dof, slot) in node_slots.iter().enumerate() {
                if let Some(g) = global_index(*slot) {
                    equivalent[dof / 3] += load_ext[g].abs() + held.get(g).copied().unwrap_or(0.0);
                }
            }
        }
        let equilibrium = equilibrium(
            input,
            &model,
            case,
            &reactions,
            equivalent,
            settings.equilibrium_tolerance,
        );
        if !equilibrium.passed {
            diagnostics.push(diagnostic(Severity::Error, "equilibrium_not_satisfied", format!("Caso '{}': desequilíbrio relativo de força {:.3e} e de momento {:.3e}, acima de {:.1e}.", case.id, equilibrium.relative_force_error, equilibrium.relative_moment_error, settings.equilibrium_tolerance)));
            return AnalysisStatus::IllConditioned;
        }
        // Internal forces of the constraints, r = K·u − F at the dependent
        // equations (global axes: dependent nodes have no rotated support), and
        // the strain energy ½·uᵀ·K·u of the extended system.
        let k_ext_u = full_ext.multiply(&displacement);
        let strain_energy = 0.5
            * k_ext_u
                .iter()
                .zip(&displacement)
                .map(|(a, b)| a * b)
                .sum::<f64>();
        let mut constraint_forces: BTreeMap<(String, usize), [f64; 6]> = BTreeMap::new();
        for ((node, dof), (constraint, _)) in &plan.dependents {
            if let Slot::Dependent(k) = slots[*node][*dof] {
                let g = total + k;
                constraint_forces
                    .entry((constraint.clone(), *node))
                    .or_insert([0.0; 6])[*dof] = k_ext_u[g] - load_ext[g];
            }
        }
        let external_work_j = 0.5 * u.iter().zip(&rhs).map(|(a, b)| a * b).sum::<f64>();
        let (shells, shell_nodes, shell_regions) = if model.shells.is_empty() {
            (Vec::new(), Vec::new(), Vec::new())
        } else {
            let all: Vec<[f64; 6]> = (0..node_count).map(node_displacement).collect();
            recover_shells(input, &model, &all, case_index)
        };
        for region in &shell_regions {
            if region.drilling_energy_j
                > shell_analysis::DRILLING_ENERGY_FRACTION * region.strain_energy_j
            {
                diagnostics.push(diagnostic(Severity::Warning, "drilling_energy_significant", format!("Caso '{}', região '{}': a penalidade de giro no plano guarda {:.1} % da energia de deformação (limite {:.0} %). O resultado depende do fator declarado `shell_drilling_factor` = {}; não use sem estudo de sensibilidade.", case.id, region.region, 100.0 * region.drilling_energy_j / region.strain_energy_j, 100.0 * shell_analysis::DRILLING_ENERGY_FRACTION, input.settings.shell_drilling_factor)));
            }
            if region.locking_suspected {
                diagnostics.push(diagnostic(Severity::Warning, "shear_locking_suspected", format!("Caso '{}', região '{}': energia de cisalhamento transversal {:.3e} J é {:.0} % da energia de flexão e cisalhamento numa região delgada; há indício de travamento. Resultados da região não são aceitáveis.", case.id, region.region, region.shear_energy_j, 100.0 * region.shear_energy_j / (region.bending_energy_j + region.shear_energy_j))));
            }
        }
        // Flexible and semi-rigid floors: distortion relative to the rigid motion.
        for (k, d) in plan.diaphragms.iter().enumerate() {
            if d.kind == crate::coupling::DiaphragmKind::Rigid {
                continue;
            }
            let points: Vec<Vector3<f64>> =
                d.node_indices.iter().map(|i| model.positions[*i]).collect();
            let moved: Vec<[f64; 2]> = d
                .node_indices
                .iter()
                .map(|i| {
                    let v = node_displacement(*i);
                    [v[0], v[1]]
                })
                .collect();
            let distortion = crate::constraints::in_plane_distortion(&case.id, &points, &moved);
            let limit = d
                .in_plane
                .as_ref()
                .map_or(crate::constraints::DEFAULT_DISTORTION_LIMIT, |p| {
                    p.max_deformation_ratio
                });
            let (severity, code) = if distortion.ratio > limit {
                (Severity::Warning, "rigid_hypothesis_would_hide_deformation")
            } else {
                (Severity::Information, "in_plane_distortion")
            };
            let mut message = diagnostic(
                severity,
                code,
                format!(
                    "Caso '{}', diafragma '{}': deslocamento no plano até {:.3e} m e afastamento máximo {:.3e} m do melhor movimento rígido (razão {:.3}, limite {:.3}).{}",
                    case.id,
                    d.id,
                    distortion.max_in_plane_displacement_m,
                    distortion.max_deviation_from_rigid_m,
                    distortion.ratio,
                    limit,
                    if distortion.ratio > limit {
                        " Um diafragma rígido eliminaria essa deformação."
                    } else {
                        ""
                    }
                ),
            );
            message.constraint = Some(d.id.clone());
            message.node = Some(d.master_label.clone());
            diagnostics.push(message);
            if let Some(report) = result
                .coupling
                .as_mut()
                .and_then(|c| c.diaphragms.get_mut(k))
            {
                report.in_plane_distortion.push(distortion);
            }
        }
        cases.push(CaseResult {
            id: case.id.clone(),
            displacements,
            reactions,
            members,
            equilibrium,
            relative_residual,
            strain_energy_j: Some(strain_energy),
            condensed_work_j: condensed_work,
            constraint_forces: constraint_forces
                .into_iter()
                .map(|((constraint, node), v)| ConstraintForce {
                    constraint,
                    node: model.labels[node].clone(),
                    force_n: [v[0], v[1], v[2]],
                    moment_nm: [v[3], v[4], v[5]],
                })
                .collect(),
            external_work_j,
            shells,
            shell_nodes,
            shell_regions,
        });
    }
    result.cases = cases;
    AnalysisStatus::Solved
}

fn add(a: &mut [f64; 3], v: Vector3<f64>) {
    a[0] += v.x;
    a[1] += v.y;
    a[2] += v.z;
}

/// Global equilibrium computed from the input loads (not from equivalent nodal
/// loads), with moments about the origin.
pub(crate) fn equilibrium(
    input: &AnalysisInput,
    model: &Discrete,
    case: &LoadCase,
    reactions: &[NodeReaction],
    equivalent: [f64; 2],
    tolerance: f64,
) -> Equilibrium {
    // Reference point: centre of the bounding box of the nodes. Moments about
    // it are not inflated by the distance to the global origin.
    let (low, high) = input.nodes.iter().fold(
        (
            Vector3::repeat(f64::INFINITY),
            Vector3::repeat(f64::NEG_INFINITY),
        ),
        |(lo, hi), n| {
            let p = Vector3::from(n.position_m);
            (lo.inf(&p), hi.sup(&p))
        },
    );
    let reference = if input.nodes.is_empty() {
        Vector3::zeros()
    } else {
        (low + high) / 2.0
    };
    let positions: BTreeMap<&str, Vector3<f64>> = input
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), Vector3::from(n.position_m) - reference))
        .collect();
    let members: BTreeMap<&str, &MemberModel> = model
        .members
        .iter()
        .map(|m| (m.member.id.as_str(), m))
        .collect();
    let mut force = [0.0; 3];
    let mut moment = [0.0; 3];
    // Shell tractions, integrated on the element Gauss points.
    let case_index = input
        .load_cases
        .iter()
        .position(|c| std::ptr::eq(c, case))
        .unwrap_or(0);
    let shell_loads = shell_analysis::traction_resultant(&model.shells, case_index, &reference);
    let mut force_scale = equivalent[0] + shell_loads.2;
    let mut moment_scale = equivalent[1] + shell_loads.3;
    add(&mut force, shell_loads.0);
    add(&mut moment, shell_loads.1);
    for load in &case.loads {
        match load {
            Load::Nodal {
                node,
                force_n,
                moment_nm,
            } => {
                let f = Vector3::from(*force_n);
                let m = positions[node.as_str()].cross(&f) + Vector3::from(*moment_nm);
                add(&mut force, f);
                add(&mut moment, m);
                force_scale += f.abs().sum();
                moment_scale += m.abs().sum();
            }
            Load::Distributed {
                member,
                frame,
                start_n_per_m,
                end_n_per_m,
            } => {
                let mm = members[member.as_str()];
                let to_global = |v: &[f64; 3]| match frame {
                    LoadFrame::Global => Vector3::from(*v),
                    LoadFrame::Local => mm.rotation.transpose() * Vector3::from(*v),
                };
                let (w0, w1) = (to_global(start_n_per_m), to_global(end_n_per_m));
                let l = mm.length;
                let t = mm.rotation.transpose() * Vector3::x();
                let f = (w0 + w1) * (l / 2.0);
                let m =
                    (mm.start - reference).cross(&f) + t.cross(&((w0 / 6.0 + w1 / 3.0) * l * l));
                add(&mut force, f);
                add(&mut moment, m);
                force_scale += f.abs().sum();
                moment_scale += m.abs().sum();
            }
            Load::Point {
                member,
                frame,
                fraction,
                force_n,
                moment_nm,
            } => {
                let mm = members[member.as_str()];
                let to_global = |v: &[f64; 3]| match frame {
                    LoadFrame::Global => Vector3::from(*v),
                    LoadFrame::Local => mm.rotation.transpose() * Vector3::from(*v),
                };
                let r = mm.start - reference
                    + mm.rotation.transpose() * Vector3::x() * (fraction * mm.length);
                let f = to_global(force_n);
                let m = r.cross(&f) + to_global(moment_nm);
                add(&mut force, f);
                add(&mut moment, m);
                force_scale += f.abs().sum();
                moment_scale += m.abs().sum();
            }
            _ => {}
        }
    }
    let mut reaction_force = [0.0; 3];
    let mut reaction_moment = [0.0; 3];
    for reaction in reactions {
        let f = Vector3::from(reaction.force_n);
        let m = positions[reaction.node.as_str()].cross(&f) + Vector3::from(reaction.moment_nm);
        add(&mut reaction_force, f);
        add(&mut reaction_moment, m);
        force_scale += f.abs().sum();
        moment_scale += m.abs().sum();
    }
    let residual_force = [
        force[0] + reaction_force[0],
        force[1] + reaction_force[1],
        force[2] + reaction_force[2],
    ];
    let residual_moment = [
        moment[0] + reaction_moment[0],
        moment[1] + reaction_moment[1],
        moment[2] + reaction_moment[2],
    ];
    // Half-diagonal of the bounding box: the lever arm of the model itself.
    let extent = if input.nodes.is_empty() {
        1.0
    } else {
        ((high - low) / 2.0).norm().max(1.0)
    };
    let relative = |residual: &[f64; 3], scale: f64| {
        let max = residual.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
        if scale > 0.0 { max / scale } else { max }
    };
    // Pure-couple problems (e.g. a constant curvature state) have only
    // round-off forces: the force residual is also measured against the
    // couples divided by the model extent.
    let relative_force_error = relative(&residual_force, force_scale.max(moment_scale / extent));
    let relative_moment_error = relative(&residual_moment, moment_scale + extent * force_scale);
    Equilibrium {
        moment_reference_m: reference.into(),
        applied_force_n: force,
        applied_moment_nm: moment,
        reaction_force_n: reaction_force,
        reaction_moment_nm: reaction_moment,
        residual_force_n: residual_force,
        residual_moment_nm: residual_moment,
        relative_force_error,
        relative_moment_error,
        tolerance,
        passed: relative_force_error <= tolerance && relative_moment_error <= tolerance,
    }
}

/// Recomputes, from the input loads and the returned reactions, the global
/// equilibrium of every case of a `solved` result. Used by the client to
/// check a worker response instead of trusting its declared `passed`.
/// An absolute floor of 1 N and 1 N·m in the scales keeps self-equilibrated
/// cases (thermal actions on determinate structures) from failing on
/// round-off alone.
type ShellRecovery = (
    Vec<ShellResult>,
    Vec<ShellNodeResult>,
    Vec<ShellRegionResult>,
);

/// Shell recovery from nodal displacements (global axes, all model nodes).
/// Shared by the engine and by the client recheck of a worker answer.
fn recover_shells(
    input: &AnalysisInput,
    model: &Discrete,
    displacements: &[[f64; 6]],
    case_index: usize,
) -> ShellRecovery {
    let node_count = model.positions.len();
    let index: BTreeMap<&str, usize> = model
        .labels
        .iter()
        .enumerate()
        .map(|(i, l)| (l.as_str(), i))
        .collect();
    let mut restrained = vec![Vec::new(); node_count];
    for support in &input.supports {
        if let Some(&i) = index.get(support.node.as_str()) {
            let axes = support
                .axes
                .as_ref()
                .map_or_else(Matrix3::identity, axes_matrix);
            for (d, condition) in support.conditions.iter().take(3).enumerate() {
                if matches!(
                    condition,
                    SupportCondition::Fixed | SupportCondition::Spring { .. }
                ) {
                    let row = axes.row(d).transpose();
                    restrained[i].push(row / row.norm().max(f64::MIN_POSITIVE));
                }
            }
        }
    }
    let mut bar_neighbours = vec![Vec::new(); node_count];
    for bar in &model.elements {
        let [a, b] = bar.bar.nodes;
        bar_neighbours[a].push(b);
        bar_neighbours[b].push(a);
    }
    let context = shell_analysis::Context {
        input,
        labels: &model.labels,
        positions: &model.positions,
        restrained: &restrained,
        bar_neighbours: &bar_neighbours,
    };
    shell_analysis::recover(&context, &model.shells, displacements, case_index)
}

/// Client recheck of a worker answer with shells: recomputes element
/// resultants, smoothed nodal values, singular points, peaks, energies and the
/// locking flag from the returned displacements and the input, and compares
/// every field (numbers within 1e-9 of the largest value of the same field).
pub fn recheck_shells(input: &AnalysisInput, result: &AnalysisResult) -> Result<(), String> {
    if input.shells.is_empty() {
        return Ok(());
    }
    let mut diagnostics = Vec::new();
    let Some(model) = discretize(input, &mut diagnostics) else {
        return Err("a entrada não pôde ser discretizada no cliente".into());
    };
    let index: BTreeMap<&str, usize> = model
        .labels
        .iter()
        .enumerate()
        .map(|(i, l)| (l.as_str(), i))
        .collect();
    for (case_index, case) in result.cases.iter().enumerate() {
        let mut all = vec![[0.0; 6]; model.positions.len()];
        for d in &case.displacements {
            let Some(&i) = index.get(d.node.as_str()) else {
                return Err(format!("nó '{}' desconhecido no resultado", d.node));
            };
            let t = d.translation_m.unwrap_or([0.0; 3]);
            let r = d.rotation_rad.unwrap_or([0.0; 3]);
            all[i] = [t[0], t[1], t[2], r[0], r[1], r[2]];
        }
        let (shells, nodes, regions) = recover_shells(input, &model, &all, case_index);
        let pairs = [
            (
                "cascas",
                serde_json::to_value(&shells),
                serde_json::to_value(&case.shells),
            ),
            (
                "nós de casca",
                serde_json::to_value(&nodes),
                serde_json::to_value(&case.shell_nodes),
            ),
            (
                "regiões de casca",
                serde_json::to_value(&regions),
                serde_json::to_value(&case.shell_regions),
            ),
        ];
        for (what, expected, declared) in pairs {
            let (Ok(expected), Ok(declared)) = (expected, declared) else {
                return Err(format!("{what}: serialização falhou"));
            };
            if !same_values(&expected, &declared) {
                return Err(format!(
                    "caso '{}': {what} declaradas diferem da recuperação refeita a partir dos deslocamentos",
                    case.id
                ));
            }
        }
    }
    Ok(())
}

/// Structural equality of two JSON trees; numbers compared within 1e-9 of the
/// largest absolute value found under the same key path.
fn same_values(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    fn leaves(key: &str, v: &serde_json::Value, out: &mut Vec<(String, serde_json::Value)>) {
        match v {
            serde_json::Value::Object(m) => {
                for (k, x) in m {
                    leaves(&format!("{key}.{k}"), x, out);
                }
            }
            serde_json::Value::Array(items) => {
                out.push((format!("{key}#len"), serde_json::Value::from(items.len())));
                for x in items {
                    leaves(key, x, out);
                }
            }
            other => out.push((key.to_owned(), other.clone())),
        }
    }
    let (mut la, mut lb) = (Vec::new(), Vec::new());
    leaves("", a, &mut la);
    leaves("", b, &mut lb);
    if la.len() != lb.len() {
        return false;
    }
    let mut scale: BTreeMap<&str, f64> = BTreeMap::new();
    for (k, v) in &la {
        if let Some(x) = v.as_f64() {
            let e = scale.entry(k.as_str()).or_insert(0.0);
            *e = e.max(x.abs());
        }
    }
    la.iter().zip(&lb).all(|((ka, va), (kb, vb))| {
        ka == kb
            && match (va.as_f64(), vb.as_f64()) {
                (Some(x), Some(y)) => {
                    (x - y).abs() <= 1e-9 * scale[ka.as_str()].max(f64::MIN_POSITIVE)
                }
                _ => va == vb,
            }
    })
}

pub fn recheck_equilibrium(input: &AnalysisInput, result: &AnalysisResult) -> Result<(), String> {
    let mut diagnostics = Vec::new();
    let Some(model) = discretize(input, &mut diagnostics) else {
        return Err("a entrada não pôde ser discretizada no cliente".into());
    };
    let tolerance = input.settings.equilibrium_tolerance;
    for (case, declared) in input.load_cases.iter().zip(&result.cases) {
        let check = equilibrium(
            input,
            &model,
            case,
            &declared.reactions,
            [1.0, 1.0],
            tolerance,
        );
        if !check.passed {
            return Err(format!(
                "caso '{}': desequilíbrio recalculado de força {:.3e} e de momento {:.3e}",
                case.id, check.relative_force_error, check.relative_moment_error
            ));
        }
        let scale = check
            .applied_force_n
            .iter()
            .chain(&check.applied_moment_nm)
            .fold(1.0_f64, |m, v| m.max(v.abs()));
        let same = |a: &[f64; 3], b: &[f64; 3]| {
            a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 1e-9 * scale)
        };
        if !same(
            &check.applied_force_n,
            &declared.equilibrium.applied_force_n,
        ) || !same(
            &check.applied_moment_nm,
            &declared.equilibrium.applied_moment_nm,
        ) || check.moment_reference_m != declared.equilibrium.moment_reference_m
        {
            return Err(format!(
                "caso '{}': ações aplicadas declaradas diferem das ações da entrada",
                case.id
            ));
        }
    }
    Ok(())
}

/// Relative tolerance of the client residual check K·u − F (per row, relative
/// to the sum of the absolute contributions to that row).
pub const RESIDUAL_RECHECK_TOLERANCE: f64 = 1.0e-8;

/// Client check of a solved result by the element residual, without any
/// factorization: from the input and the returned displacements it assembles
/// K·u − F node by node (elements and equivalent loads, global axes) and
/// requires, on every active degree,
/// (K·u − F)ᵢ + Σ c·r (masters) − r (dependents) − reactionᵢ = 0,
/// where r are the returned constraint forces. It also recomputes the strain
/// energy ½·uᵀ·K·u (springs included) and compares it with the declared one
/// and, without imposed displacements, with the external work. The cost is
/// one pass over the elements (no matrix is stored).
///
/// Limitation: members of variable section have interior nodes whose
/// displacements are not returned; models with them skip this check (the
/// other client checks still apply).
pub fn recheck_residual(input: &AnalysisInput, result: &AnalysisResult) -> Result<(), String> {
    if interior_nodes(input) > 0 {
        return Ok(());
    }
    let mut scratch = Vec::new();
    let Some(model) = discretize(input, &mut scratch) else {
        return Err("a entrada não pôde ser discretizada no cliente".into());
    };
    let n = model.positions.len();
    let index: BTreeMap<&str, usize> = input
        .nodes
        .iter()
        .enumerate()
        .map(|(i, node)| (node.id.as_str(), i))
        .collect();
    let plan = if input.coupling.is_empty() {
        crate::constraints::Plan::default()
    } else {
        crate::constraints::plan(input, &index, &mut scratch)
            .ok_or("os vínculos da entrada são inconsistentes")?
    };
    let mut frames = vec![Matrix3::identity(); n];
    let mut springs = vec![[0.0; 6]; n];
    for support in &input.supports {
        let i = index[support.node.as_str()];
        if let Some(rows) = &support.axes {
            frames[i] = axes_matrix(rows);
        }
        for (dof, c) in support.conditions.iter().enumerate() {
            if let SupportCondition::Spring { stiffness_si } = c {
                springs[i][dof] = *stiffness_si;
            }
        }
    }
    for ((case_index, case), declared) in input.load_cases.iter().enumerate().zip(&result.cases) {
        let mut u = vec![[0.0; 6]; n];
        let mut active = vec![[false; 2]; n];
        for d in &declared.displacements {
            let Some(&i) = index.get(d.node.as_str()) else {
                return Err(format!("nó '{}' desconhecido no resultado", d.node));
            };
            if let Some(t) = d.translation_m {
                u[i][..3].copy_from_slice(&t);
                active[i][0] = true;
            }
            if let Some(r) = d.rotation_rad {
                u[i][3..].copy_from_slice(&r);
                active[i][1] = true;
            }
        }
        let mut residual = vec![[0.0; 6]; n];
        let mut weight = vec![[0.0; 6]; n];
        let mut energy = 0.0;
        let mut energy_weight = 0.0;
        for element in model.all_elements() {
            let nodes = element.nodes();
            let k = element.stiffness();
            let f = element.fixed_end_forces(case_index);
            let mut ue = DVector::zeros(6 * nodes.len());
            for (a, node) in nodes.iter().enumerate() {
                for dof in 0..6 {
                    ue[6 * a + dof] = u[*node][dof];
                }
            }
            for r in 0..ue.len() {
                let (node, dof) = (nodes[r / 6], r % 6);
                let mut row = f[r];
                let mut abs = f[r].abs();
                for c in 0..ue.len() {
                    let v = k[(r, c)] * ue[c];
                    row += v;
                    abs += v.abs();
                    energy += 0.5 * ue[r] * v;
                    energy_weight += 0.5 * (ue[r] * v).abs();
                }
                residual[node][dof] += row;
                weight[node][dof] += abs;
            }
        }
        for i in 0..n {
            let local = [
                frames[i] * Vector3::new(u[i][0], u[i][1], u[i][2]),
                frames[i] * Vector3::new(u[i][3], u[i][4], u[i][5]),
            ];
            for dof in 0..6 {
                let value = local[dof / 3][dof % 3];
                energy += 0.5 * springs[i][dof] * value * value;
                energy_weight += 0.5 * springs[i][dof] * value * value;
            }
        }
        let mut subtract = |i: usize, values: [f64; 6]| {
            for dof in 0..6 {
                residual[i][dof] -= values[dof];
                weight[i][dof] += values[dof].abs();
            }
        };
        for load in &case.loads {
            if let Load::Nodal {
                node,
                force_n,
                moment_nm,
            } = load
            {
                let [fx, fy, fz] = *force_n;
                let [mx, my, mz] = *moment_nm;
                subtract(index[node.as_str()], [fx, fy, fz, mx, my, mz]);
            }
        }
        for reaction in &declared.reactions {
            let Some(&i) = index.get(reaction.node.as_str()) else {
                return Err(format!("reação no nó desconhecido '{}'", reaction.node));
            };
            let [fx, fy, fz] = reaction.force_n;
            let [mx, my, mz] = reaction.moment_nm;
            subtract(i, [fx, fy, fz, mx, my, mz]);
        }
        // Constraint forces: exactly one entry per (constraint, dependent
        // node), non-zero only on dependent degrees.
        let mut forces: BTreeMap<(&str, &str), [f64; 6]> = BTreeMap::new();
        for force in &declared.constraint_forces {
            let [fx, fy, fz] = force.force_n;
            let [mx, my, mz] = force.moment_nm;
            let values = [fx, fy, fz, mx, my, mz];
            if values.iter().any(|v| !v.is_finite())
                || forces
                    .insert((force.constraint.as_str(), force.node.as_str()), values)
                    .is_some()
            {
                return Err(format!(
                    "caso '{}': força de vínculo de '{}' no nó '{}' repetida ou não finita",
                    case.id, force.constraint, force.node
                ));
            }
        }
        let mut used: BTreeMap<(&str, &str), [bool; 6]> = BTreeMap::new();
        for ((node, dof), (constraint, terms)) in &plan.dependents {
            let key = (constraint.as_str(), model.labels[*node].as_str());
            let Some(values) = forces.get(&key) else {
                return Err(format!(
                    "caso '{}': força de vínculo de '{constraint}' no nó '{}' ausente",
                    case.id, key.1
                ));
            };
            used.entry(key).or_insert([false; 6])[*dof] = true;
            let r = values[*dof];
            residual[*node][*dof] -= r;
            weight[*node][*dof] += r.abs();
            for ((master, component), c) in terms {
                residual[*master][*component] += c * r;
                weight[*master][*component] += (c * r).abs();
            }
        }
        for (key, values) in &forces {
            let Some(mask) = used.get(key) else {
                return Err(format!(
                    "caso '{}': força de vínculo de '{}' no nó '{}' sem grau dependente",
                    case.id, key.0, key.1
                ));
            };
            if values.iter().zip(mask).any(|(v, m)| !m && *v != 0.0) {
                return Err(format!(
                    "caso '{}': força de vínculo de '{}' no nó '{}' em grau independente",
                    case.id, key.0, key.1
                ));
            }
        }
        let largest = |group: usize| {
            weight
                .iter()
                .flat_map(|w| w[3 * group..3 * group + 3].iter().copied())
                .fold(0.0_f64, f64::max)
        };
        let floor = [largest(0), largest(1)].map(|w| 1.0e-12 * w);
        for i in 0..n {
            for dof in 0..6 {
                if !active[i][dof / 3] {
                    continue;
                }
                let tolerance = RESIDUAL_RECHECK_TOLERANCE * weight[i][dof] + floor[dof / 3];
                if residual[i][dof].is_nan() || residual[i][dof].abs() > tolerance {
                    return Err(format!(
                        "caso '{}': K·u − F recalculado no nó '{}', grau {}, deixa resíduo {:.3e} (tolerância {:.3e}); deslocamentos, reações ou forças de vínculo não conferem",
                        case.id, model.labels[i], DOF_LABELS[dof], residual[i][dof], tolerance
                    ));
                }
            }
        }
        let close = |a: f64, b: f64| {
            (a - b).abs() <= RESIDUAL_RECHECK_TOLERANCE * energy_weight.max(a.abs()).max(b.abs())
        };
        match declared.strain_energy_j {
            Some(declared_energy) if close(declared_energy, energy) => {}
            _ => {
                return Err(format!(
                    "caso '{}': energia de deformação declarada difere de ½·uᵀ·K·u recalculada ({energy:.6e} J)",
                    case.id
                ));
            }
        }
        let imposed = case
            .loads
            .iter()
            .any(|l| matches!(l, Load::SupportDisplacement { value, .. } if *value != 0.0));
        if !imposed && !close(declared.external_work_j, energy) {
            return Err(format!(
                "caso '{}': trabalho externo declarado {:.6e} J difere da energia {energy:.6e} J sem deslocamento imposto",
                case.id, declared.external_work_j
            ));
        }
        match (
            declared.condensed_work_j,
            input.coupling.substructures.is_empty(),
        ) {
            (None, true) => {}
            (Some(work), false) if close(work, declared.external_work_j) => {}
            _ => {
                return Err(format!(
                    "caso '{}': trabalho do sistema condensado ausente, indevido ou diferente do trabalho externo",
                    case.id
                ));
            }
        }
    }
    Ok(())
}
