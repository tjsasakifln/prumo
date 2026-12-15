//! PRU-023: cascas pelo binário distribuível do worker, comparadas com uma
//! referência independente escrita neste teste (série de Navier com o termo de
//! cisalhamento de Reissner-Mindlin) e com o motor em processo. Tolerâncias
//! fixadas antes da comparação.
use prumo_solver::process::{self, WorkerLimits};
use prumo_solver::*;
use std::f64::consts::PI;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

fn worker() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_prumo-solver-worker"))
}

const A: f64 = 1.0; // m, lado da placa quadrada
const T: f64 = 0.01; // m
const E: f64 = 1.0e9; // Pa
const NU: f64 = 0.3;
const Q: f64 = 1.0e3; // Pa, para baixo (−Z global)
const N: usize = 16;

fn id(i: usize, j: usize) -> String {
    format!("n{i}_{j}")
}

/// Placa simplesmente apoiada (apoio "rígido": u, v, w e a rotação tangencial
/// presos no contorno) sob pressão uniforme, malha N × N.
fn plate() -> AnalysisInput {
    use SupportCondition::{Fixed as F, Free as O};
    let mut nodes = Vec::new();
    let mut supports = Vec::new();
    for j in 0..=N {
        for i in 0..=N {
            nodes.push(Node {
                id: id(i, j),
                position_m: [A * i as f64 / N as f64, A * j as f64 / N as f64, 0.0],
            });
            let on_x = i == 0 || i == N;
            let on_y = j == 0 || j == N;
            if on_x || on_y {
                supports.push(Support {
                    node: id(i, j),
                    axes: None,
                    conditions: [
                        F,
                        F,
                        F,
                        if on_x { F } else { O },
                        if on_y { F } else { O },
                        O,
                    ],
                });
            }
        }
    }
    let mut shells = Vec::new();
    let mut loads = Vec::new();
    for j in 0..N {
        for i in 0..N {
            let name = format!("e{i}_{j}");
            shells.push(Shell {
                id: name.clone(),
                region: "placa".into(),
                nodes: [id(i, j), id(i + 1, j), id(i + 1, j + 1), id(i, j + 1)],
                thickness_m: T,
                material: ShellMaterialProperties {
                    elastic_modulus_pa: E,
                    poisson_ratio: NU,
                },
                normal: [0.0, 0.0, 1.0],
                local_x: [1.0, 0.0, 0.0],
                formulation: ShellFormulation::Mitc4,
            });
            loads.push(Load::ShellTraction {
                shell: name,
                traction_pa: [0.0, 0.0, -Q],
            });
        }
    }
    AnalysisInput {
        nonlinear: None,
        schema_version: SCHEMA_VERSION,
        units: UNITS.into(),
        label: "placa de Navier pelo worker".into(),
        nodes,
        members: Vec::new(),
        supports,
        load_cases: vec![LoadCase {
            id: "q".into(),
            loads,
        }],
        settings: SolverSettings::default(),
        shells,
        coupling: Default::default(),
    }
}

/// Série de Navier no centro, com o termo de cisalhamento D·α²/(κGt).
fn navier_center() -> (f64, f64) {
    let d = E * T.powi(3) / (12.0 * (1.0 - NU * NU));
    let ks = 5.0 / 6.0 * E / (2.0 * (1.0 + NU)) * T;
    let (mut w, mut mx) = (0.0, 0.0);
    for m in (1..400).step_by(2) {
        for n in (1..400).step_by(2) {
            let (am, bn) = (m as f64 * PI / A, n as f64 * PI / A);
            let alpha2 = am * am + bn * bn;
            let qmn = 16.0 * Q / (PI * PI * (m * n) as f64);
            let s = (am * A / 2.0).sin() * (bn * A / 2.0).sin();
            let wk = qmn / (d * alpha2 * alpha2);
            w += wk * (1.0 + d * alpha2 / ks) * s;
            mx += wk * d * (am * am + NU * bn * bn) * s;
        }
    }
    (w, mx)
}

#[test]
fn worker_shell_plate_matches_navier_and_the_in_process_engine() {
    let input = plate();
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
    let case = &result.cases[0];
    assert!(case.equilibrium.passed);
    assert_eq!(case.shells.len(), N * N);
    assert!(
        case.shell_regions
            .iter()
            .all(|r| !r.peaks_usable_for_design)
    );
    assert!(result.shell_mesh.is_some());

    // Estática independente da rigidez: reação vertical total = q·a².
    let vertical: f64 = case.reactions.iter().map(|r| r.force_n[2]).sum();
    assert!(
        (vertical - Q * A * A).abs() <= 1e-9 * Q * A * A,
        "{vertical}"
    );

    // Referência analítica. Tolerâncias registradas antes: 0,5 % (flecha) e
    // 2 % (momento nodal suavizado) com malha 16 × 16.
    let (w_ref, mx_ref) = navier_center();
    let centre = id(N / 2, N / 2);
    let w = -case
        .displacements
        .iter()
        .find(|d| d.node == centre)
        .unwrap()
        .translation_m
        .unwrap()[2];
    assert!((w - w_ref).abs() <= 0.005 * w_ref, "w {w} vs {w_ref}");
    // Convenção do Prumo: mx > 0 traciona a face +z. Carga para baixo traciona
    // a face inferior, logo mx < 0; Navier usa o sinal oposto (positivo ao
    // tracionar a face inferior).
    let mx = -case
        .shell_nodes
        .iter()
        .find(|r| r.node == centre)
        .unwrap()
        .moment_nm_per_m[0];
    assert!((mx - mx_ref).abs() <= 0.02 * mx_ref, "mx {mx} vs {mx_ref}");

    // O binário e o motor em processo dão o mesmo resultado (1e-12 relativo).
    let local = analyse(&input);
    let scale = w_ref;
    for (a, b) in case.displacements.iter().zip(&local.cases[0].displacements) {
        assert_eq!(a.node, b.node);
        for k in 0..3 {
            let (x, y) = (a.translation_m.unwrap()[k], b.translation_m.unwrap()[k]);
            assert!((x - y).abs() <= 1e-12 * scale);
        }
    }
}

#[test]
fn tampered_shell_answers_are_refused_by_the_client() {
    // O cliente não confia no worker: recusa pico liberado para
    // dimensionamento e refaz o equilíbrio incluindo as pressões das cascas.
    let real = worker();
    // Placa com carga pontual no centro: há ponto singular e picos distintos.
    let mut pointed = plate();
    pointed.load_cases[0].loads.push(Load::Nodal {
        node: id(N / 2, N / 2),
        force_n: [0.0, 0.0, -500.0],
        moment_nm: [0.0; 3],
    });
    let honest = analyse(&pointed);
    let region = &honest.cases[0].shell_regions[0];
    assert!(!region.singular_points.is_empty());
    assert_ne!(
        region.peak_moment_regular_nm_per_m,
        region.peak_moment_singular_nm_per_m
    );
    for (mode, expected, model) in [
        ("tamper_shell_peak", "Cascas", plate()),
        ("tamper_shell_load", "Equilíbrio", plate()),
        ("tamper_shell_moment", "Recuperação", pointed.clone()),
        ("tamper_shell_singular", "Recuperação", pointed.clone()),
        ("tamper_shell_swap", "Recuperação", pointed.clone()),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(if cfg!(windows) {
            format!("{mode}.exe")
        } else {
            mode.to_owned()
        });
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let source =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/fault_worker.rs");
        let status = std::process::Command::new(rustc)
            .args(["--edition", "2024"])
            .arg(source)
            .arg("-o")
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        std::fs::write(
            directory.path().join("real_worker_path"),
            real.to_str().unwrap(),
        )
        .unwrap();
        // O mesmo modelo, pelo worker real, é aceito (a recusa vem da adulteração).
        assert!(
            process::run_worker(
                &real,
                &model,
                &AtomicBool::new(false),
                WorkerLimits::default()
            )
            .is_ok()
        );
        match process::run_worker(
            &path,
            &model,
            &AtomicBool::new(false),
            WorkerLimits::default(),
        ) {
            Err(process::WorkerError::Protocol(message)) => {
                assert!(
                    message.to_lowercase().contains(&expected.to_lowercase()),
                    "{mode}: {message}"
                );
            }
            other => panic!("{mode}: {other:?}"),
        }
    }
}
