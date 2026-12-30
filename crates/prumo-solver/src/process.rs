//! Isolated worker process: bounded messages, deadline, cancellation by
//! termination, and verification of the answer's identity. A failed or killed
//! worker yields an explicit error; the caller's project is never touched here.
use crate::analysis::{ENGINE_NAME, input_sha256};
use crate::contract::{AnalysisInput, AnalysisResult, AnalysisStatus, SCHEMA_VERSION, UNITS};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const PROTOCOL_VERSION: u32 = 1;
pub const WORKER_NAME: &str = "prumo-solver-worker";
/// Hard ceilings accepted by the worker itself.
pub const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_OUTPUT_BYTES: usize = 512 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerRequest {
    pub protocol_version: u32,
    pub request_id: String,
    pub input: AnalysisInput,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerResponse {
    pub protocol_version: u32,
    pub request_id: String,
    pub worker: String,
    pub worker_version: String,
    pub result: AnalysisResult,
}

/// Client-side limits, checked before and while the worker runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorkerLimits {
    pub timeout: Duration,
    pub max_input_bytes: usize,
    pub max_output_bytes: usize,
    /// Upper bound on nodes plus members accepted before spawning.
    pub max_entities: usize,
}

impl Default for WorkerLimits {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(120),
            max_input_bytes: 32 * 1024 * 1024,
            max_output_bytes: 256 * 1024 * 1024,
            max_entities: 200_000,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    #[error("O executável do motor de análise não está disponível na instalação.")]
    Unavailable,
    #[error("A análise foi cancelada e o processo de cálculo foi encerrado.")]
    Cancelled,
    #[error("A análise excedeu o prazo de {0:?} e o processo de cálculo foi encerrado.")]
    Timeout(Duration),
    #[error("A mensagem do motor de análise excedeu o limite de {0} bytes.")]
    MessageTooLarge(usize),
    #[error("O modelo excede o limite do motor: {0}")]
    LimitExceeded(String),
    #[error(
        "O processo de cálculo terminou com falha (código {0:?}); nenhum resultado foi aceito."
    )]
    WorkerFailed(Option<i32>),
    #[error("Resposta inválida do motor de análise: {0}")]
    Protocol(String),
    #[error("Falha de comunicação com o processo de cálculo: {0}")]
    Io(#[from] std::io::Error),
}

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

pub fn new_request_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!(
        "{:x}-{:x}-{:x}",
        nanos,
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// Profile directory (`target/debug`) of a Cargo test executable: tests live in
/// `deps` or, since Cargo 1.100, in `build/<package>/<hash>/out`. Any other
/// location is an installed product and has no fallback.
fn cargo_profile_directory(directory: &Path) -> Option<&Path> {
    if directory.file_name()? == "deps" {
        return directory.parent();
    }
    let build = directory.ancestors().nth(3)?;
    (directory.file_name()? == "out" && build.file_name()? == "build").then(|| build.parent())?
}

/// The worker installed next to the running executable (or, for Cargo test
/// executables, in the profile directory).
pub fn installed_worker() -> Result<PathBuf, WorkerError> {
    let exe = std::env::current_exe()?;
    let directory = exe.parent().ok_or(WorkerError::Unavailable)?;
    let name = if cfg!(windows) {
        format!("{WORKER_NAME}.exe")
    } else {
        WORKER_NAME.to_string()
    };
    let adjacent = directory.join(&name);
    if adjacent.is_file() {
        return Ok(adjacent);
    }
    if let Some(development) = cargo_profile_directory(directory) {
        let development = development.join(&name);
        if development.is_file() {
            return Ok(development);
        }
    }
    Err(WorkerError::Unavailable)
}

/// Runs one analysis in the worker at `path`.
pub fn run_worker(
    path: &Path,
    input: &AnalysisInput,
    cancel: &AtomicBool,
    limits: WorkerLimits,
) -> Result<AnalysisResult, WorkerError> {
    if cancel.load(Ordering::Acquire) {
        return Err(WorkerError::Cancelled);
    }
    let entities = input.nodes.len()
        + input.members.len()
        + input.shells.len()
        + crate::analysis::interior_nodes(input);
    if entities > limits.max_entities {
        return Err(WorkerError::LimitExceeded(format!(
            "{entities} nós, barras, cascas e nós internos de seção variável, acima de {}.",
            limits.max_entities
        )));
    }
    let request = WorkerRequest {
        protocol_version: PROTOCOL_VERSION,
        request_id: new_request_id(),
        input: input.clone(),
    };
    let bytes = serde_json::to_vec(&request).map_err(|e| WorkerError::Protocol(e.to_string()))?;
    let max_input = limits.max_input_bytes.min(MAX_INPUT_BYTES);
    if bytes.len() > max_input {
        return Err(WorkerError::MessageTooLarge(max_input));
    }
    if !path.is_file() {
        return Err(WorkerError::Unavailable);
    }
    let expected_hash = input_sha256(input);
    let started = Instant::now();
    let mut child = ChildGuard(
        Command::new(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let mut stdin = child
        .0
        .stdin
        .take()
        .ok_or(WorkerError::WorkerFailed(None))?;
    let writer = thread::spawn(move || {
        let result = stdin.write_all(&bytes);
        drop(stdin);
        result
    });
    let stdout = child
        .0
        .stdout
        .take()
        .ok_or(WorkerError::WorkerFailed(None))?;
    let max_output = limits.max_output_bytes.min(MAX_OUTPUT_BYTES);
    let (sender, receiver) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut buffer = Vec::new();
        let result = stdout
            .take((max_output + 1) as u64)
            .read_to_end(&mut buffer)
            .map(|_| buffer);
        let _ = sender.send(result);
    });
    let mut output = None;
    let outcome = loop {
        if cancel.load(Ordering::Acquire) {
            break Err(WorkerError::Cancelled);
        }
        if started.elapsed() > limits.timeout {
            break Err(WorkerError::Timeout(limits.timeout));
        }
        if output.is_none() {
            match receiver.try_recv() {
                Ok(Ok(buffer)) => {
                    if buffer.len() > max_output {
                        break Err(WorkerError::MessageTooLarge(max_output));
                    }
                    output = Some(buffer);
                }
                Ok(Err(error)) => break Err(WorkerError::Io(error)),
                Err(mpsc::TryRecvError::Disconnected) => {
                    break Err(WorkerError::WorkerFailed(None));
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        match child.0.try_wait() {
            Ok(Some(status)) if !status.success() => {
                break Err(WorkerError::WorkerFailed(status.code()));
            }
            Ok(Some(_)) if output.is_some() => break Ok(output.take().unwrap_or_default()),
            Ok(_) => {}
            Err(error) => break Err(WorkerError::Io(error)),
        }
        thread::sleep(Duration::from_millis(2));
    };
    // Always terminate and reap the child and join the pipe threads.
    let _ = child.0.kill();
    let _ = child.0.wait();
    let _ = reader.join();
    let _ = writer.join();
    let output = outcome?;
    let response: WorkerResponse =
        serde_json::from_slice(&output).map_err(|e| WorkerError::Protocol(e.to_string()))?;
    let remaining = limits.timeout.saturating_sub(started.elapsed());
    verify(
        &response,
        &request.request_id,
        &expected_hash,
        input,
        cancel,
        remaining,
    )?;
    Ok(response.result)
}

/// Protocol and content checks of a worker answer, under the caller's
/// cancellation and what remains of the deadline (`budget`).
fn verify(
    response: &WorkerResponse,
    request_id: &str,
    expected_hash: &str,
    input: &AnalysisInput,
    cancel: &AtomicBool,
    budget: Duration,
) -> Result<(), WorkerError> {
    let deadline = Instant::now() + budget;
    let result = &response.result;
    let mismatch = |what: &str| Err(WorkerError::Protocol(format!("{what} não coincide.")));
    if response.protocol_version != PROTOCOL_VERSION || response.worker != WORKER_NAME {
        return mismatch("Versão do protocolo ou identidade do processo");
    }
    if response.request_id != request_id {
        return mismatch("Identidade do pedido");
    }
    if result.input_sha256 != expected_hash {
        return mismatch("Hash da entrada analisada");
    }
    if result.schema_version != SCHEMA_VERSION
        || result.units != UNITS
        || result.engine.name != ENGINE_NAME
        || result.engineering_release
        || result.settings != input.settings
    {
        return mismatch("Contrato, unidades, motor, tolerâncias ou estado de liberação");
    }
    // Nonlinear analysis (PRU-027): one result per stage of each load path,
    // identified as "path/stage"; load cases are never results by themselves.
    let expected_ids: Vec<String> = match &input.physical {
        Some(model) => model
            .paths
            .iter()
            .flat_map(|p| p.stages.iter().map(move |s| format!("{}/{}", p.id, s.id)))
            .collect(),
        None => input.load_cases.iter().map(|c| c.id.clone()).collect(),
    };
    let nonlinear_input = input.settings.nonlinear.is_some() || input.physical.is_some();
    // A linear input is never unstable or outside the domain; it is "not
    // converged" only through its modal iteration (PRU-028), whose report
    // must then say so.
    let modal_not_converged = result.status == AnalysisStatus::NotConverged
        && input.settings.modal.is_some()
        && result
            .modal
            .as_ref()
            .is_some_and(|r| r.state == crate::modal_contract::ModalState::NotConverged);
    let linear_only_status = matches!(
        result.status,
        AnalysisStatus::NotConverged | AnalysisStatus::Unstable | AnalysisStatus::OutsideDomain
    ) && !nonlinear_input
        && !modal_not_converged;
    let consistent = if result.status == AnalysisStatus::Solved {
        result.cases.len() == expected_ids.len()
            && result
                .cases
                .iter()
                .zip(&expected_ids)
                .all(|(r, id)| r.id == *id && r.equilibrium.passed)
    } else {
        result.cases.is_empty() && !linear_only_status
    };
    if !consistent {
        return mismatch("Conteúdo do resultado e estado declarado");
    }
    // A nonlinear request always returns its report, and a linear one never.
    if nonlinear_input != result.nonlinear.is_some()
        || result
            .nonlinear
            .as_ref()
            .is_some_and(|report| report.physical.is_some() != input.physical.is_some())
        || result.nonlinear.as_ref().is_some_and(|report| {
            report.cases.len() > input.load_cases.len()
                || (result.status == AnalysisStatus::Solved
                    && report
                        .cases
                        .iter()
                        .any(|c| c.state != crate::nonlinear::contract::NonlinearState::Converged))
        })
    {
        return mismatch("Relatório não linear e estado declarado");
    }
    // Common rule of both nonlinear formulations: an unconverged, unstable,
    // mechanism or out-of-domain answer has no case and no state value.
    if let Some(report) = &result.nonlinear
        && let Err(e) = crate::nonlinear::recheck::blocking(result.status, &result.cases, report)
    {
        return mismatch(&format!("Resultado não linear bloqueado: {e}"));
    }
    if result.engine.version != crate::analysis::ENGINE_VERSION {
        return mismatch("Versão do motor do processo isolado");
    }
    // Modal answer (PRU-028): the ledger, the assembly, every residual,
    // Rayleigh quotient, M-orthonormality, participation and a Sturm count
    // are recomputed here; a blocked answer must carry no value.
    // Under the caller's cancellation and the same deadline as the worker.
    crate::modal::recheck_bounded(input, result, cancel, Some(deadline)).map_err(|e| match e {
        crate::modal::RecheckFailure::Cancelled => WorkerError::Cancelled,
        crate::modal::RecheckFailure::Timeout => WorkerError::Timeout(budget),
        crate::modal::RecheckFailure::Memory(m) => WorkerError::LimitExceeded(m),
        crate::modal::RecheckFailure::Mismatch(m) => {
            WorkerError::Protocol(format!("Análise modal não confere: {m}."))
        }
    })?;
    // Dynamic answer (PRU-029): the unit modes against the shapes and the
    // modal inertia, then spectra and histories recomputed from them.
    crate::dynamics::recheck(input, result, cancel).map_err(|e| {
        if cancel.load(Ordering::Acquire) {
            WorkerError::Cancelled
        } else {
            WorkerError::Protocol(format!("Resposta dinâmica não confere: {e}."))
        }
    })?;
    if result.status == AnalysisStatus::Solved {
        // Every node and member of the input appears exactly once, and
        // reactions only name input nodes.
        let nodes: std::collections::BTreeSet<&str> =
            input.nodes.iter().map(|n| n.id.as_str()).collect();
        // Reactions belong to supports only: constraint forces are internal.
        let mut supported: std::collections::BTreeSet<&str> =
            input.supports.iter().map(|s| s.node.as_str()).collect();
        // Nonlinear springs to the ground also react (PRU-027).
        if let Some(model) = &input.physical {
            supported.extend(model.springs.iter().map(|s| s.node.as_str()));
        }
        let members: Vec<&str> = input.members.iter().map(|m| m.id.as_str()).collect();
        for case in &result.cases {
            let displaced: Vec<&str> = case.displacements.iter().map(|d| d.node.as_str()).collect();
            let unique: std::collections::BTreeSet<&str> = displaced.iter().copied().collect();
            let returned: Vec<&str> = case.members.iter().map(|m| m.member.as_str()).collect();
            let finite = case
                .reactions
                .iter()
                .all(|r| r.force_n.iter().chain(&r.moment_nm).all(|v| v.is_finite()));
            if displaced.len() != nodes.len()
                || unique != nodes
                || returned != members
                || !finite
                || case
                    .reactions
                    .iter()
                    .any(|r| !supported.contains(r.node.as_str()))
            {
                return mismatch("Nós, barras ou reações do resultado");
            }
            // Shells: every input shell once, in input order, with finite
            // resultants; regions never release peaks for design.
            let shells: Vec<&str> = input.shells.iter().map(|s| s.id.as_str()).collect();
            let returned: Vec<&str> = case.shells.iter().map(|s| s.shell.as_str()).collect();
            let regions: std::collections::BTreeSet<&str> =
                input.shells.iter().map(|s| s.region.as_str()).collect();
            let returned_regions: std::collections::BTreeSet<&str> = case
                .shell_regions
                .iter()
                .map(|r| r.region.as_str())
                .collect();
            let finite = case.shells.iter().all(|s| {
                s.membrane_n_per_m
                    .iter()
                    .chain(&s.moment_nm_per_m)
                    .chain(&s.shear_n_per_m)
                    .all(|v| v.is_finite())
            });
            if returned != shells
                || returned_regions != regions
                || case.shell_regions.len() != regions.len()
                || case.shell_regions.iter().any(|r| r.peaks_usable_for_design)
                || !finite
            {
                return mismatch("Cascas ou regiões do resultado");
            }
        }
        if input.shells.is_empty() != result.shell_mesh.is_none() {
            return mismatch("Relatório de malha de cascas");
        }
        // The declared equilibrium is not trusted: recompute it here. A
        // nonlinear result is checked in its analysed configuration (PRU-026).
        // The checks follow the client's own input, never the answer: a
        // response whose nonlinear report does not match the input was
        // refused above. The physically nonlinear replay (PRU-027) runs
        // below for every status.
        let linear = input.settings.nonlinear.is_none() && input.physical.is_none();
        if input.settings.nonlinear.is_some() {
            crate::nonlinear::geometric::recheck(input, result)
        } else if linear {
            crate::analysis::recheck_equilibrium(input, result)
        } else {
            Ok(())
        }
        .map_err(|e| WorkerError::Protocol(format!("Equilíbrio do resultado não confere: {e}.")))?;
        // The returned displacements must satisfy every constraint (PRU-024).
        crate::constraints::recheck_kinematics(input, result).map_err(|e| {
            WorkerError::Protocol(format!("Vínculos do resultado não conferem: {e}."))
        })?;
        // Coupling report, diaphragm distortion and its warnings, recomputed
        // from the input and the returned displacements (PRU-024, review M2).
        crate::constraints::recheck_coupling(input, result).map_err(|e| {
            WorkerError::Protocol(format!("Relatório de vínculos não confere: {e}."))
        })?;
        // Element residual K·u − F with reactions and constraint forces, and
        // the strain energy, recomputed without factorization, for linear
        // answers only: the elastic K does not describe a nonlinear state
        // (second order is checked by `nonlinear::geometric::recheck`, the
        // physical analysis by the replay below).
        if linear {
            crate::analysis::recheck_residual(input, result).map_err(|e| {
                WorkerError::Protocol(format!("Resíduo recalculado no cliente não confere: {e}."))
            })?;
        }
        // Shell resultants, singular zones and peaks are recomputed here from
        // the returned displacements; the worker is not trusted for them.
        crate::analysis::recheck_shells(input, result).map_err(|e| {
            WorkerError::Protocol(format!(
                "Recuperação de esforços das cascas não confere: {e}."
            ))
        })?;
        // PRU-025: equilíbrio de cada nó e de cada grupo de vínculos a partir
        // dos deslocamentos devolvidos, e esforços de extremidade das barras
        // recalculados; o livro de balanço usa essas forças.
        // The force flow is linear (K·u in the initial geometry): it applies
        // to linear answers only; the ledger is not published for second
        // order nor for the physical nonlinear analysis.
        if linear {
            crate::load_flow::recheck_load_flow(input, result).map_err(|e| {
                WorkerError::Protocol(format!("Fluxo de forças do resultado não confere: {e}."))
            })?;
        }
    }
    // Nonlinear analysis (PRU-027): every converged step is replayed from
    // the input, also when the analysis did not converge, so a declared
    // convergence, a hidden path dependence or a non-converged path reported
    // as solved are refused.
    // The replay is cancellable and bounded by what remains of the deadline.
    if let Err(e) = crate::nonlinear::recheck::recheck_physical_with(input, result, cancel, budget)
    {
        if cancel.load(Ordering::Acquire) {
            return Err(WorkerError::Cancelled);
        }
        if e.contains("limite de tempo") {
            return Err(WorkerError::Timeout(budget));
        }
        return Err(WorkerError::Protocol(format!(
            "Análise não linear do resultado não confere: {e}."
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    //! Selection of the client checks by the client's own input (PRU-025
    //! with PRU-026): the elastic residual K·u − F and the force flow apply to
    //! linear answers, the nonlinear recheck to second-order answers, and an
    //! answer labelled otherwise is refused.
    use super::*;
    use crate::contract::*;
    use crate::nonlinear::contract::*;

    fn input(nonlinear: Option<NonlinearSettings>) -> AnalysisInput {
        let props = SectionProperties {
            area_m2: 0.01,
            iy_m4: 8.0e-6,
            iz_m4: 8.0e-6,
            torsion_j_m4: 1.4e-5,
            shear_area_y_m2: None,
            shear_area_z_m2: None,
            depth_y_m: None,
            depth_z_m: None,
        };
        AnalysisInput {
            schema_version: SCHEMA_VERSION,
            units: UNITS.into(),
            label: "coluna".into(),
            nodes: vec![
                Node {
                    id: "A".into(),
                    position_m: [0.0; 3],
                },
                Node {
                    id: "B".into(),
                    position_m: [0.0, 0.0, 4.0],
                },
            ],
            members: vec![Member {
                id: "c".into(),
                start_node: "A".into(),
                end_node: "B".into(),
                local_y: [0.0, 1.0, 0.0],
                behavior: MemberBehavior::Frame,
                formulation: Formulation::EulerBernoulli,
                formulation_justification: None,
                torsion: TorsionModel::SaintVenant,
                material: MaterialProperties {
                    elastic_modulus_pa: 200.0e9,
                    shear_modulus_pa: 80.0e9,
                    thermal_expansion_per_k: None,
                },
                section: SectionDefinition::Constant { properties: props },
                releases: [[EndCondition::Continuous; 6]; 2],
                offsets_m: [[0.0; 3]; 2],
            }],
            supports: vec![Support {
                node: "A".into(),
                axes: None,
                conditions: [SupportCondition::Fixed; 6],
            }],
            load_cases: vec![LoadCase {
                id: "P".into(),
                loads: vec![Load::Nodal {
                    node: "B".into(),
                    force_n: [1000.0, 0.0, -100_000.0],
                    moment_nm: [0.0; 3],
                }],
            }],
            settings: SolverSettings {
                nonlinear,
                ..Default::default()
            },
            shells: Vec::new(),
            coupling: Default::default(),
            physical: None,
        }
    }

    fn check(
        response: &WorkerResponse,
        hash: &str,
        input: &AnalysisInput,
    ) -> Result<(), WorkerError> {
        verify(
            response,
            "r",
            hash,
            input,
            &AtomicBool::new(false),
            Duration::from_secs(60),
        )
    }

    fn pdelta() -> NonlinearSettings {
        // One sub-element: no interior node, so the elastic residual of the
        // linear analysis would be computable (and wrong) for this answer.
        NonlinearSettings {
            formulation: GeometricFormulation::PDelta,
            segments_per_member: 1,
            ..Default::default()
        }
    }

    fn response(result: AnalysisResult) -> WorkerResponse {
        WorkerResponse {
            protocol_version: PROTOCOL_VERSION,
            request_id: "r".into(),
            worker: WORKER_NAME.into(),
            worker_version: "0".into(),
            result,
        }
    }

    #[test]
    fn second_order_answer_is_checked_by_the_nonlinear_recheck_only() {
        let nl = input(Some(pdelta()));
        assert_eq!(crate::analysis::interior_nodes(&nl), 0);
        let result = crate::analysis::analyse(&nl);
        assert_eq!(result.status, AnalysisStatus::Solved);
        // The linear residual does not hold for a P-Δ answer...
        assert!(crate::analysis::recheck_residual(&nl, &result).is_err());
        // ...and the client does not apply it: the answer is accepted.
        let hash = input_sha256(&nl);
        check(&response(result.clone()), &hash, &nl).unwrap();
        // A tampered second-order answer is still refused.
        let mut tampered = result;
        tampered.cases[0].members[0].end_forces_local[0][0] *= 0.5;
        assert!(check(&response(tampered), &hash, &nl).is_err());
    }

    #[test]
    fn linear_input_never_escapes_the_elastic_checks_by_a_nonlinear_label() {
        let linear = input(None);
        let hash = input_sha256(&linear);
        let mut result = crate::analysis::analyse(&linear);
        check(&response(result.clone()), &hash, &linear).unwrap();
        // Same linear input answered with a nonlinear report attached.
        result.nonlinear = crate::analysis::analyse(&input(Some(pdelta()))).nonlinear;
        let error = check(&response(result), &hash, &linear).unwrap_err();
        assert!(
            matches!(&error, WorkerError::Protocol(m) if m.contains("Relatório não linear")),
            "{error:?}"
        );
        // A P-Δ answer (with its report and nonlinear settings) to the linear
        // input is refused as well.
        let mut answer = crate::analysis::analyse(&input(Some(pdelta())));
        answer.input_sha256 = hash.clone();
        assert!(check(&response(answer), &hash, &linear).is_err());
    }

    #[test]
    fn only_cargo_test_locations_have_a_development_fallback() {
        let profile = Some(Path::new("/w/target/debug"));
        for (directory, expected) in [
            ("/w/target/debug/deps", profile),
            ("/w/target/debug/build/prumo-desktop/3b96/out", profile),
            ("/w/target/debug", None),
            ("/opt/build/prumo/bin", None),
            ("/opt/prumo/out", None),
            ("/", None),
        ] {
            assert_eq!(
                cargo_profile_directory(Path::new(directory)),
                expected,
                "{directory}"
            );
        }
    }
}
