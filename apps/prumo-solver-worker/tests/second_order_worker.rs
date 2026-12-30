//! PRU-026: the distributable worker on second-order and buckling cases,
//! against closed forms and the in-process engine, and the client refusing
//! tampered second-order answers.
use prumo_solver::process::{self, WorkerError, WorkerLimits};
use prumo_solver::*;
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

const E: f64 = 200.0e9;
const L: f64 = 4.0;
const I: f64 = 8.0e-6;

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

/// Column along +Z fixed at "A", axial P and lateral H at "B".
fn column(p: f64, h: f64, settings: NonlinearSettings) -> AnalysisInput {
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
                position_m: [0.0, 0.0, L],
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
                elastic_modulus_pa: E,
                shear_modulus_pa: 80.0e9,
                thermal_expansion_per_k: None,
            },
            section: SectionDefinition::Constant {
                properties: SectionProperties {
                    area_m2: 0.01,
                    iy_m4: I,
                    iz_m4: I,
                    torsion_j_m4: 1.4e-5,
                    shear_area_y_m2: None,
                    shear_area_z_m2: None,
                    depth_y_m: None,
                    depth_z_m: None,
                },
            },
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
                force_n: [h, 0.0, -p],
                moment_nm: [0.0; 3],
            }],
        }],
        settings: SolverSettings {
            nonlinear: Some(settings),
            ..Default::default()
        },
        shells: Vec::new(),
        coupling: Default::default(),
        physical: None,
    }
}

fn pcr() -> f64 {
    PI * PI * E * I / (4.0 * L * L)
}

fn pdelta(buckling: bool) -> NonlinearSettings {
    NonlinearSettings {
        formulation: GeometricFormulation::PDelta,
        segments_per_member: 16,
        buckling: buckling.then(BucklingSettings::default),
        ..Default::default()
    }
}

fn run(input: &AnalysisInput) -> Result<AnalysisResult, WorkerError> {
    process::run_worker(
        &worker(),
        input,
        &AtomicBool::new(false),
        WorkerLimits::default(),
    )
}

#[test]
fn distributable_worker_matches_closed_form_and_the_in_process_engine() {
    let (h, p) = (1000.0, 0.5 * pcr());
    let mut settings = pdelta(true);
    // A notional load of ratio 0 exercises the JSON of a tagged imperfection
    // with f64 fields through the process boundary without changing the case.
    settings.imperfections = vec![Imperfection::NotionalLoads {
        direction: [0.0, 1.0, 0.0],
        ratio: 0.0,
        origin: ImperfectionOrigin {
            source: "ensaio".into(),
            justification: "Fronteira JSON.".into(),
        },
    }];
    let input = column(p, h, settings);
    let result = run(&input).unwrap();
    assert_eq!(
        result.status,
        AnalysisStatus::Solved,
        "{:#?}",
        result.diagnostics
    );
    // The binary answer equals the in-process answer exactly.
    assert_eq!(result, analyse(&input));
    // Closed form, pre-registered tolerance 1e-4 (16 sub-elements).
    let k = (p / (E * I)).sqrt();
    let exact = h * ((k * L).tan() - k * L) / (p * k);
    let ux = result.cases[0]
        .displacements
        .iter()
        .find(|d| d.node == "B")
        .unwrap()
        .translation_m
        .unwrap()[0];
    assert!((ux - exact).abs() <= 1.0e-4 * exact, "{ux} {exact}");
    // Elastic critical factor: Pcr/P = 2 (double: equal inertias).
    let buckling = result.nonlinear.as_ref().unwrap().cases[0]
        .buckling
        .as_ref()
        .unwrap();
    assert!((buckling.modes[0].load_factor - 2.0).abs() <= 1.0e-4);
    assert_eq!(buckling.modes[0].multiplicity, 2);
    assert!(!buckling.usable_as_resistance);
}

#[test]
fn worker_reports_unstable_and_not_converged_without_results() {
    let unstable = run(&column(1.05 * pcr(), 1000.0, pdelta(false))).unwrap();
    assert_eq!(unstable.status, AnalysisStatus::Unstable);
    assert!(unstable.cases.is_empty());
    let mut settings = pdelta(false);
    settings.max_iterations = 1;
    let not_converged = run(&column(0.5 * pcr(), 1000.0, settings)).unwrap();
    assert_eq!(not_converged.status, AnalysisStatus::NotConverged);
    assert!(not_converged.cases.is_empty());
}

#[test]
fn tampered_second_order_answers_are_refused_by_the_client() {
    let input = column(0.5 * pcr(), 1000.0, pdelta(true));
    for (mode, expected) in [
        ("tamper_nl_axial", "Equilíbrio"),
        ("tamper_nl_amplification", "amplificação"),
        ("tamper_nl_resistance", "flambagem"),
        ("tamper_nl_lambda", "Sturm"),
    ] {
        let (directory, path) = fault_binary(mode);
        match process::run_worker(
            &path,
            &input,
            &AtomicBool::new(false),
            WorkerLimits::default(),
        ) {
            Err(WorkerError::Protocol(message)) => {
                assert!(message.contains(expected), "{mode}: {message}")
            }
            other => panic!("{mode}: {other:?}"),
        }
        directory.close().unwrap();
    }
}
