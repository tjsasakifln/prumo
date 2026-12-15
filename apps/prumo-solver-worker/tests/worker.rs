//! The distributable worker binary against an independent dense reference, and
//! the client's limits, cancellation and failure handling.
#![allow(clippy::needless_range_loop)]
use nalgebra::{DMatrix, DVector};
use prumo_solver::process::{self, WorkerError, WorkerLimits};
use prumo_solver::*;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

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
    (dir, target)
}

fn section() -> SectionProperties {
    SectionProperties {
        area_m2: 4.0e-3,
        iy_m4: 2.0e-5,
        iz_m4: 3.0e-5,
        torsion_j_m4: 1.5e-5,
        shear_area_y_m2: None,
        shear_area_z_m2: None,
        depth_y_m: None,
        depth_z_m: None,
    }
}

fn member(id: &str, a: &str, b: &str, local_y: [f64; 3]) -> Member {
    Member {
        id: id.into(),
        start_node: a.into(),
        end_node: b.into(),
        local_y,
        behavior: MemberBehavior::Frame,
        formulation: Formulation::EulerBernoulli,
        formulation_justification: None,
        torsion: TorsionModel::SaintVenant,
        material: MaterialProperties {
            elastic_modulus_pa: 200.0e9,
            shear_modulus_pa: 80.0e9,
            thermal_expansion_per_k: None,
        },
        section: SectionDefinition::Constant {
            properties: section(),
        },
        releases: [[EndCondition::Continuous; 6]; 2],
        offsets_m: [[0.0; 3]; 2],
    }
}

/// Portal frame with a cantilever tip; closed form for the tip only where noted.
fn model() -> AnalysisInput {
    let node = |id: &str, p: [f64; 3]| Node {
        id: id.into(),
        position_m: p,
    };
    AnalysisInput {
        nonlinear: None,
        schema_version: SCHEMA_VERSION,
        units: UNITS.into(),
        label: "pórtico de referência".into(),
        nodes: vec![
            node("A", [0.0, 0.0, 0.0]),
            node("B", [0.0, 0.0, 3.0]),
            node("C", [5.0, 0.0, 3.0]),
            node("D", [5.0, 0.0, 0.0]),
            node("T", [7.0, 0.0, 3.0]),
        ],
        members: vec![
            member("c1", "A", "B", [1.0, 0.0, 0.0]),
            member("viga", "B", "C", [0.0, 0.0, 1.0]),
            member("c2", "D", "C", [1.0, 0.0, 0.0]),
            member("balanço", "C", "T", [0.0, 0.0, 1.0]),
        ],
        supports: vec![
            Support {
                node: "A".into(),
                axes: None,
                conditions: [SupportCondition::Fixed; 6],
            },
            Support {
                node: "D".into(),
                axes: None,
                conditions: [SupportCondition::Fixed; 6],
            },
        ],
        load_cases: vec![
            LoadCase {
                id: "vertical".into(),
                loads: vec![Load::Nodal {
                    node: "T".into(),
                    force_n: [0.0, 0.0, -10_000.0],
                    moment_nm: [0.0; 3],
                }],
            },
            LoadCase {
                id: "lateral".into(),
                loads: vec![
                    Load::Nodal {
                        node: "B".into(),
                        force_n: [5_000.0, 2_000.0, 0.0],
                        moment_nm: [0.0; 3],
                    },
                    Load::Distributed {
                        member: "viga".into(),
                        frame: LoadFrame::Global,
                        start_n_per_m: [0.0, 0.0, -3_000.0],
                        end_n_per_m: [0.0, 0.0, -3_000.0],
                    },
                ],
            },
        ],
        settings: SolverSettings::default(),
        coupling: Default::default(),
        shells: Vec::new(),
    }
}

#[test]
fn distributable_worker_matches_independent_dense_lu_reference() {
    let input = model();
    let result = process::run_worker(
        &worker(),
        &input,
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
    assert_eq!(result.input_sha256, input_sha256(&input));
    assert_eq!(result.engine.version, ENGINE_VERSION);
    // Reference: the assembled system solved by dense LU with partial pivoting.
    let (_, system) = analyse_capturing(&input);
    let system = system.unwrap();
    let n = system.equations.len();
    let lu = DMatrix::from_fn(n, n, |r, c| system.matrix[r][c]).lu();
    for (case, rhs) in system.rhs.iter().enumerate() {
        let u = lu.solve(&DVector::from_column_slice(rhs)).unwrap();
        // Tolerance registered before the run: 1e-9 of the largest displacement.
        let tolerance = 1.0e-9 * u.amax();
        for (eq, (label, dof)) in system.equations.iter().enumerate() {
            let d = result.cases[case]
                .displacements
                .iter()
                .find(|d| &d.node == label)
                .unwrap();
            let value = if *dof < 3 {
                d.translation_m.unwrap()[*dof]
            } else {
                d.rotation_rad.unwrap()[dof - 3]
            };
            assert!(
                (value - u[eq]).abs() <= tolerance,
                "{label} {dof}: {value} vs {}",
                u[eq]
            );
        }
        assert!(result.cases[case].equilibrium.passed);
    }
    // Closed-form statics independent of stiffness: total vertical reaction.
    let vertical: f64 = result.cases[0].reactions.iter().map(|r| r.force_n[2]).sum();
    assert!((vertical - 10_000.0).abs() <= 1e-6);
    let lateral: f64 = result.cases[1].reactions.iter().map(|r| r.force_n[2]).sum();
    assert!((lateral - 15_000.0).abs() <= 1e-6);
}

#[test]
fn worker_reports_non_solved_states_without_results() {
    let mut input = model();
    input.settings.max_memory_bytes = 512;
    let limited = process::run_worker(
        &worker(),
        &input,
        &AtomicBool::new(false),
        WorkerLimits::default(),
    )
    .unwrap();
    assert_eq!(limited.status, AnalysisStatus::LimitExceeded);
    assert!(limited.cases.is_empty());
    let mut input = model();
    input.supports.clear();
    let mechanism = process::run_worker(
        &worker(),
        &input,
        &AtomicBool::new(false),
        WorkerLimits::default(),
    )
    .unwrap();
    assert_eq!(mechanism.status, AnalysisStatus::SingularMechanism);
    assert!(mechanism.cases.is_empty());
}

#[test]
fn client_limits_refuse_before_spawning() {
    let input = model();
    let small = WorkerLimits {
        max_input_bytes: 100,
        ..WorkerLimits::default()
    };
    assert!(matches!(
        process::run_worker(&worker(), &input, &AtomicBool::new(false), small),
        Err(WorkerError::MessageTooLarge(100))
    ));
    let few = WorkerLimits {
        max_entities: 3,
        ..WorkerLimits::default()
    };
    assert!(matches!(
        process::run_worker(&worker(), &input, &AtomicBool::new(false), few),
        Err(WorkerError::LimitExceeded(_))
    ));
    let output = WorkerLimits {
        max_output_bytes: 200,
        ..WorkerLimits::default()
    };
    assert!(matches!(
        process::run_worker(&worker(), &input, &AtomicBool::new(false), output),
        Err(WorkerError::MessageTooLarge(200))
    ));
    assert!(matches!(
        process::run_worker(
            Path::new("/nonexistent/prumo-solver-worker"),
            &input,
            &AtomicBool::new(false),
            WorkerLimits::default()
        ),
        Err(WorkerError::Unavailable)
    ));
}

#[test]
fn cancellation_and_deadline_terminate_the_process() {
    let (directory, path) = fault_binary("hang");
    let cancel = Arc::new(AtomicBool::new(false));
    let trigger = cancel.clone();
    let interrupt = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(80));
        trigger.store(true, Ordering::Release);
    });
    let started = Instant::now();
    assert!(matches!(
        process::run_worker(&path, &model(), &cancel, WorkerLimits::default()),
        Err(WorkerError::Cancelled)
    ));
    assert!(started.elapsed() < Duration::from_secs(5));
    interrupt.join().unwrap();
    let limits = WorkerLimits {
        timeout: Duration::from_millis(60),
        ..WorkerLimits::default()
    };
    assert!(matches!(
        process::run_worker(&path, &model(), &AtomicBool::new(false), limits),
        Err(WorkerError::Timeout(_))
    ));
    directory.close().unwrap();
    // A later run with the real worker is unaffected.
    let result = process::run_worker(
        &worker(),
        &model(),
        &AtomicBool::new(false),
        WorkerLimits::default(),
    )
    .unwrap();
    assert!(result.solved());
}

#[test]
fn dead_silent_malformed_or_oversized_worker_fails_closed() {
    for (mode, expected) in [
        ("crash", "failed"),
        ("silent", "protocol"),
        ("invalid", "protocol"),
        ("oversized", "size"),
    ] {
        let (directory, path) = fault_binary(mode);
        let limits = WorkerLimits {
            max_output_bytes: 1024 * 1024,
            ..WorkerLimits::default()
        };
        let result = process::run_worker(&path, &model(), &AtomicBool::new(false), limits);
        assert!(
            matches!(
                (&result, expected),
                (Err(WorkerError::WorkerFailed(Some(17))), "failed")
                    | (Err(WorkerError::Protocol(_)), "protocol")
                    | (Err(WorkerError::MessageTooLarge(_)), "size")
            ),
            "{mode}: {result:?}"
        );
        directory.close().unwrap();
    }
}

#[test]
fn tampered_worker_answers_are_refused_by_the_client() {
    // The client does not trust the declared `passed`: it checks the engine
    // version and recomputes global equilibrium from the input loads.
    let real = worker();
    for (mode, expected) in [
        ("tamper_version", "Versão do motor"),
        ("tamper_reaction", "Equilíbrio"),
    ] {
        let (directory, path) = fault_binary(mode);
        std::fs::write(
            directory.path().join("real_worker_path"),
            real.to_str().unwrap(),
        )
        .unwrap();
        let result = process::run_worker(
            &path,
            &model(),
            &AtomicBool::new(false),
            WorkerLimits::default(),
        );
        match result {
            Err(WorkerError::Protocol(message)) => {
                assert!(message.contains(expected), "{mode}: {message}");
            }
            other => panic!("{mode}: {other:?}"),
        }
        directory.close().unwrap();
    }
}

#[test]
fn worker_rejects_wrong_protocol_and_unknown_fields() {
    for body in [
        r#"{"protocol_version":2,"request_id":"x","input":{}}"#.to_string(),
        serde_json::to_string(&process::WorkerRequest {
            protocol_version: 1,
            request_id: "x".into(),
            input: model(),
        })
        .unwrap()
        .replacen("\"request_id\"", "\"shell\":\"ls\",\"request_id\"", 1),
    ] {
        let mut child = Command::new(worker())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(body.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
}
