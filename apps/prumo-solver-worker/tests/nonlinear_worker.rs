//! PRU-027: análise não linear física no executável isolado, contra solução
//! fechada, e respostas adulteradas recusadas pelo cliente.
use prumo_solver::constitutive::*;
use prumo_solver::fiber::*;
use prumo_solver::nonlinear::*;
use prumo_solver::process::{self, WorkerError, WorkerLimits};
use prumo_solver::*;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

const E: f64 = 200.0e9;
const FY: f64 = 250.0e6;
const AREA: f64 = 1.0e-3;
const L: f64 = 2.0;
/// Tolerância pré-registrada da solução fechada no binário: arredondamento.
const EXACT: f64 = 1.0e-9;

fn worker() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_prumo-solver-worker"))
}

fn fault_binary(mode: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let file = if cfg!(windows) {
        format!("{mode}.exe")
    } else {
        mode.to_owned()
    };
    let target = dir.path().join(file);
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/fault_worker.rs");
    let status = Command::new(rustc)
        .args(["--edition", "2024"])
        .arg(source)
        .arg("-o")
        .arg(&target)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::write(
        dir.path().join("real_worker_path"),
        worker().to_str().unwrap(),
    )
    .unwrap();
    (dir, target)
}

fn node(id: &str, p: [f64; 3]) -> Node {
    Node {
        id: id.into(),
        position_m: p,
    }
}

fn truss(id: &str, a: &str, b: &str) -> Member {
    Member {
        id: id.into(),
        start_node: a.into(),
        end_node: b.into(),
        local_y: [0.0, 1.0, 0.0],
        behavior: MemberBehavior::Truss,
        formulation: Formulation::EulerBernoulli,
        formulation_justification: None,
        torsion: TorsionModel::SaintVenant,
        material: MaterialProperties {
            elastic_modulus_pa: E,
            shear_modulus_pa: 80.0e9,
            thermal_expansion_per_k: None,
        },
        section: SectionDefinition::Constant {
            properties: SectionProperties {
                area_m2: AREA,
                iy_m4: 1.0e-6,
                iz_m4: 1.0e-6,
                torsion_j_m4: 1.0e-6,
                shear_area_y_m2: None,
                shear_area_z_m2: None,
                depth_y_m: None,
                depth_z_m: None,
            },
        },
        releases: [[EndCondition::Continuous; 6]; 2],
        offsets_m: [[0.0; 3]; 2],
    }
}

fn support(node: &str, c: [SupportCondition; 6]) -> Support {
    Support {
        node: node.into(),
        axes: None,
        conditions: c,
    }
}

const F: SupportCondition = SupportCondition::Fixed;
const O: SupportCondition = SupportCondition::Free;

/// Treliça de três barras elastoplásticas, θ = 30°, carga vertical no nó N.
fn three_bar(load_factor: f64) -> AnalysisInput {
    let dx = L * 30.0_f64.to_radians().tan();
    let laws = vec![UniaxialLaw {
        id: "aço".into(),
        quantity: LawQuantity::StressStrain,
        model: LawModel::Bilinear {
            modulus_si: E,
            yield_si: FY,
            hardening_modulus_si: 0.0,
            rule: HardeningRule::Kinematic,
            max_abs_strain_si: None,
        },
        source: "Ensaio de tração declarado (contraprova fechada do teste).".into(),
    }];
    let section = FiberSection {
        id: "barra".into(),
        patches: vec![],
        points: vec![FiberPoint {
            law: "aço".into(),
            y_m: 0.0,
            z_m: 0.0,
            area_m2: AREA,
        }],
    };
    let members = ["B1", "B2", "B3"]
        .into_iter()
        .map(|m| NonlinearMember {
            member: m.into(),
            section: "barra".into(),
            elements: 1,
            integration_points: 1,
        })
        .collect();
    let stage = |id: &str, factor: f64, increments: u32| LoadStage {
        id: id.into(),
        loads: vec![CaseFactor {
            case: "P".into(),
            factor,
        }],
        increments,
        control: StageControl::Load,
    };
    AnalysisInput {
        schema_version: SCHEMA_VERSION,
        units: UNITS.into(),
        label: "três barras".into(),
        nodes: vec![
            node("N", [0.0; 3]),
            node("S1", [0.0, 0.0, L]),
            node("S2", [-dx, 0.0, L]),
            node("S3", [dx, 0.0, L]),
        ],
        members: vec![
            truss("B1", "N", "S1"),
            truss("B2", "N", "S2"),
            truss("B3", "N", "S3"),
        ],
        supports: vec![
            support("S1", [F, F, F, O, O, O]),
            support("S2", [F, F, F, O, O, O]),
            support("S3", [F, F, F, O, O, O]),
            support("N", [O, F, O, O, O, O]),
        ],
        load_cases: vec![LoadCase {
            id: "P".into(),
            loads: vec![Load::Nodal {
                node: "N".into(),
                force_n: [0.0, 0.0, -1.0],
                moment_nm: [0.0; 3],
            }],
        }],
        settings: SolverSettings::default(),
        coupling: Default::default(),
        shells: Vec::new(),
        physical: Some(PhysicalModel {
            laws,
            sections: vec![section],
            members,
            springs: vec![],
            paths: vec![LoadPath {
                id: "ciclo".into(),
                stages: vec![stage("carga", load_factor, 10), stage("descarga", 0.0, 4)],
            }],
            section_studies: vec![],
            controls: NonlinearControls::default(),
        }),
    }
}

fn plastic_load() -> f64 {
    let c = 30.0_f64.to_radians().cos();
    let fya = FY * AREA;
    0.5 * (fya * (1.0 + 2.0 * c.powi(3)) + fya * (1.0 + 2.0 * c))
}

#[test]
fn distributable_worker_matches_the_closed_form_of_the_three_bar_truss() {
    let p = plastic_load();
    let result = process::run_worker(
        &worker(),
        &three_bar(p),
        &AtomicBool::new(false),
        WorkerLimits::default(),
    )
    .unwrap();
    assert_eq!(
        result.status,
        AnalysisStatus::Solved,
        "{:#?}",
        result.diagnostics
    );
    assert!(!result.engineering_release);
    let c = 30.0_f64.to_radians().cos();
    let fya = FY * AREA;
    let ea = E * AREA;
    let uz = |k: usize| {
        result.cases[k]
            .displacements
            .iter()
            .find(|d| d.node == "N")
            .unwrap()
            .translation_m
            .unwrap()[2]
    };
    let delta = (p - fya) * L / (2.0 * ea * c.powi(3));
    let residual = delta - p * L / (ea * (1.0 + 2.0 * c.powi(3)));
    assert!((-uz(0) - delta).abs() <= EXACT * delta);
    assert!((-uz(1) - residual).abs() <= EXACT * delta);
    let report = result
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap();
    assert!(report.paths[0].path_dependent);
    assert!(!report.superposition_valid);
    assert_eq!(
        report.laws[0].law.source,
        "Ensaio de tração declarado (contraprova fechada do teste)."
    );
}

#[test]
fn worker_reports_collapse_as_not_converged() {
    let c = 30.0_f64.to_radians().cos();
    let collapse = FY * AREA * (1.0 + 2.0 * c);
    let result = process::run_worker(
        &worker(),
        &three_bar(1.1 * collapse),
        &AtomicBool::new(false),
        WorkerLimits::default(),
    )
    .unwrap();
    assert_eq!(result.status, AnalysisStatus::NotConverged);
    assert!(result.cases.is_empty());
    let path = &result
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap()
        .paths[0];
    assert_eq!(path.status, PathStatus::NotConverged);
    // O último passo convergido fica abaixo da carga de colapso (fração
    // imposta, diagnóstico); nenhum fator de carga calculado é publicado (N1).
    let last = path.steps.last().unwrap();
    assert!(last.fraction * 1.1 * collapse <= collapse * (1.0 + 1.0e-9));
    assert!(path.steps.iter().all(|s| s.load_factor.is_none()));
    assert!(path.stages.iter().all(|s| s.load_factor.is_none()));
}

#[test]
fn tampered_nonlinear_answers_are_refused_by_the_client() {
    let p = plastic_load();
    let c = 30.0_f64.to_radians().cos();
    let collapse = FY * AREA * (1.0 + 2.0 * c);
    for (mode, input) in [
        ("tamper_nonlinear_step", three_bar(p)),
        ("tamper_nonlinear_law", three_bar(p)),
        ("tamper_nonlinear_path", three_bar(p)),
        ("tamper_nonlinear_state", three_bar(p)),
        ("tamper_nonlinear_pivots", three_bar(p)),
        ("tamper_nonlinear_iterations", three_bar(p)),
        ("tamper_nonlinear_hypotheses", three_bar(p)),
        ("tamper_nonlinear_converged", three_bar(1.1 * collapse)),
        ("tamper_nonlinear_blocked_factor", three_bar(1.1 * collapse)),
    ] {
        let (directory, path) = fault_binary(mode);
        let result = process::run_worker(
            &path,
            &input,
            &AtomicBool::new(false),
            WorkerLimits::default(),
        );
        match result {
            Err(WorkerError::Protocol(message)) => {
                assert!(
                    message.contains("não linear") || message.contains("estado declarado"),
                    "{mode}: {message}"
                );
                // N1: recusado já pela regra de bloqueio, antes da reexecução.
                if mode == "tamper_nonlinear_blocked_factor" {
                    assert!(message.contains("bloqueado"), "{mode}: {message}");
                }
            }
            other => panic!("{mode}: {other:?}"),
        }
        directory.close().unwrap();
    }
}
