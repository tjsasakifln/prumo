//! PRU-024 through the distributable worker binary: rigid diaphragm with
//! torsion against a hand solution, condensation against the closed form, and
//! a tampered answer that violates a constraint refused by the client.
use nalgebra::{Matrix3, Vector3};
use prumo_solver::process::{self, WorkerError, WorkerLimits};
use prumo_solver::*;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

const E: f64 = 200.0e9;
const G: f64 = 80.0e9;
const H: f64 = 3.5;
/// Tolerance fixed before the comparison: linear case without discretization.
const REL: f64 = 1.0e-9;
/// (id, x, y, Iy, Iz, J): asymmetric columns.
const COLUMNS: [(&str, f64, f64, f64, f64, f64); 3] = [
    ("1", 0.0, 0.0, 5.0e-5, 1.0e-5, 1.0e-5),
    ("2", 10.0, 0.0, 1.0e-5, 4.0e-5, 3.0e-5),
    ("3", 4.0, 7.0, 6.0e-5, 6.0e-5, 1.0e-5),
];
const CM: [f64; 3] = [6.0, 3.0, H];
const LOAD: [f64; 3] = [-25.0e3, 60.0e3, 15.0e3];

fn worker() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_prumo-solver-worker"))
}

fn section(iy: f64, iz: f64, j: f64) -> SectionProperties {
    SectionProperties {
        area_m2: 1.0e-2,
        iy_m4: iy,
        iz_m4: iz,
        torsion_j_m4: j,
        shear_area_y_m2: None,
        shear_area_z_m2: None,
        depth_y_m: None,
        depth_z_m: None,
    }
}

fn column(id: &str, a: &str, b: &str, props: SectionProperties) -> Member {
    Member {
        id: id.into(),
        start_node: a.into(),
        end_node: b.into(),
        local_y: [1.0, 0.0, 0.0],
        behavior: MemberBehavior::Frame,
        formulation: Formulation::EulerBernoulli,
        formulation_justification: None,
        torsion: TorsionModel::SaintVenant,
        material: MaterialProperties {
            elastic_modulus_pa: E,
            shear_modulus_pa: G,
            thermal_expansion_per_k: None,
        },
        section: SectionDefinition::Constant { properties: props },
        releases: [[EndCondition::Continuous; 6]; 2],
        offsets_m: [[0.0; 3]; 2],
    }
}

fn floor() -> AnalysisInput {
    let node = |id: &str, p: [f64; 3]| Node {
        id: id.into(),
        position_m: p,
    };
    let mut nodes = vec![node("M", CM)];
    let mut members = Vec::new();
    let mut supports = Vec::new();
    for (id, x, y, iy, iz, j) in COLUMNS {
        nodes.push(node(&format!("B{id}"), [x, y, 0.0]));
        nodes.push(node(&format!("T{id}"), [x, y, H]));
        members.push(column(
            &format!("P{id}"),
            &format!("B{id}"),
            &format!("T{id}"),
            section(iy, iz, j),
        ));
        supports.push(Support {
            node: format!("B{id}"),
            axes: None,
            conditions: [SupportCondition::Fixed; 6],
        });
    }
    AnalysisInput {
        nonlinear: None,
        schema_version: SCHEMA_VERSION,
        units: UNITS.into(),
        label: "pavimento".into(),
        nodes,
        members,
        supports,
        load_cases: vec![LoadCase {
            id: "vento".into(),
            loads: vec![Load::Nodal {
                node: "M".into(),
                force_n: [LOAD[0], LOAD[1], 0.0],
                moment_nm: [0.0, 0.0, LOAD[2]],
            }],
        }],
        settings: SolverSettings::default(),
        shells: Vec::new(),
        coupling: Coupling {
            diaphragms: vec![Diaphragm {
                id: "D1".into(),
                kind: DiaphragmKind::Rigid,
                master_node: "M".into(),
                nodes: ["T1", "T2", "T3"].map(String::from).to_vec(),
                mass_centre_m: Some(CM),
                in_plane: None,
            }],
            ..Coupling::default()
        },
    }
}

fn run(model: &AnalysisInput) -> Result<AnalysisResult, WorkerError> {
    process::run_worker(
        &worker(),
        model,
        &AtomicBool::new(false),
        WorkerLimits::default(),
    )
}

fn close(a: f64, b: f64) {
    assert!((a - b).abs() <= REL * a.abs().max(b.abs()), "{a:e} ≠ {b:e}");
}

#[test]
fn worker_floor_with_torsion_matches_hand_solution() {
    // Hand system about the mass centre: lateral springs 3EI/h³, torsion GJ/h.
    let mut k = Matrix3::zeros();
    for (_, x, y, iy, iz, j) in COLUMNS {
        let (kx, ky, kt) = (
            3.0 * E * iz / H.powi(3),
            3.0 * E * iy / H.powi(3),
            G * j / H,
        );
        let (dx, dy) = (x - CM[0], y - CM[1]);
        k += Matrix3::new(
            kx,
            0.0,
            -kx * dy, //
            0.0,
            ky,
            ky * dx, //
            -kx * dy,
            ky * dx,
            kx * dy * dy + ky * dx * dx + kt,
        );
    }
    let s = k.lu().solve(&Vector3::from(LOAD)).unwrap();
    let result = run(&floor()).unwrap();
    assert_eq!(result.status, AnalysisStatus::Solved);
    let m = result.cases[0]
        .displacements
        .iter()
        .find(|d| d.node == "M")
        .unwrap();
    close(m.translation_m.unwrap()[0], s[0]);
    close(m.translation_m.unwrap()[1], s[1]);
    close(m.rotation_rad.unwrap()[2], s[2]);
    for (id, x, y, ..) in COLUMNS {
        let top = result.cases[0]
            .displacements
            .iter()
            .find(|d| d.node == format!("T{id}"))
            .unwrap();
        close(top.translation_m.unwrap()[0], s[0] - s[2] * (y - CM[1]));
        close(top.translation_m.unwrap()[1], s[1] + s[2] * (x - CM[0]));
    }
    close(
        result.cases[0].strain_energy_j.unwrap(),
        0.5 * Vector3::from(LOAD).dot(&s),
    );
    assert!(
        result.cases[0]
            .reactions
            .iter()
            .all(|r| r.node.starts_with('B'))
    );
}

#[test]
fn worker_condensation_matches_closed_form() {
    let mut model = floor();
    model.coupling = Coupling {
        substructures: vec![Substructure {
            id: "S".into(),
            internal_nodes: vec!["T1".into()],
        }],
        ..Coupling::default()
    };
    // Top of column 1 condensed: its load reaches the boundary through the
    // condensed vector and its displacement is recovered afterwards.
    model.load_cases[0].loads = vec![Load::Nodal {
        node: "T1".into(),
        force_n: [0.0, 1.0e4, 0.0],
        moment_nm: [0.0; 3],
    }];
    model.nodes.retain(|n| n.id != "M");
    let result = run(&model).unwrap();
    assert_eq!(
        result.status,
        AnalysisStatus::Solved,
        "{:#?}",
        result.diagnostics
    );
    let top = result.cases[0]
        .displacements
        .iter()
        .find(|d| d.node == "T1")
        .unwrap();
    let ky = 3.0 * E * COLUMNS[0].3 / H.powi(3);
    close(top.translation_m.unwrap()[1], 1.0e4 / ky);
    close(result.cases[0].condensed_work_j.unwrap(), 0.5 * 1.0e8 / ky);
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

#[test]
fn answer_violating_a_constraint_is_refused_by_the_client() {
    let (directory, path) = fault_binary("tamper_kinematics");
    std::fs::write(
        directory.path().join("real_worker_path"),
        worker().to_str().unwrap(),
    )
    .unwrap();
    match process::run_worker(
        &path,
        &floor(),
        &AtomicBool::new(false),
        WorkerLimits::default(),
    ) {
        Err(WorkerError::Protocol(message)) => {
            assert!(
                message.contains("Vínculos") && message.contains("T2"),
                "{message}"
            );
        }
        other => panic!("{other:?}"),
    }
    directory.close().unwrap();
}

fn tampered(mode: &str, model: &AnalysisInput) -> String {
    let (directory, path) = fault_binary(mode);
    std::fs::write(
        directory.path().join("real_worker_path"),
        worker().to_str().unwrap(),
    )
    .unwrap();
    let outcome = process::run_worker(
        &path,
        model,
        &AtomicBool::new(false),
        WorkerLimits::default(),
    );
    directory.close().unwrap();
    match outcome {
        Err(WorkerError::Protocol(message)) => message,
        other => panic!("{mode}: {other:?}"),
    }
}

/// Flexible floor loaded at one column top: the floor distorts far beyond the
/// default limit, so the solver must warn that a rigid hypothesis would hide it.
fn flexible_floor() -> AnalysisInput {
    let mut model = floor();
    model.coupling.diaphragms[0].kind = DiaphragmKind::Flexible;
    model.nodes.retain(|n| n.id != "M");
    model.coupling.diaphragms[0].master_node = "T1".into();
    model.coupling.diaphragms[0].nodes = vec!["T2".into(), "T3".into()];
    model.load_cases[0].loads = vec![Load::Nodal {
        node: "T1".into(),
        force_n: [1.0e4, 0.0, 0.0],
        moment_nm: [0.0; 3],
    }];
    model
}

/// Review M2: the client recomputes the coupling report, the distortion
/// warnings, the element residual with reactions and constraint forces, and
/// the energy. Each tampered answer below keeps the declared `passed` flags,
/// the global equilibrium and the constraint kinematics intact, and is still
/// refused.
#[test]
fn tampered_coupling_answers_are_refused_by_the_client() {
    // The honest answers pass every client check.
    let honest = run(&flexible_floor()).unwrap();
    assert!(
        honest
            .diagnostics
            .iter()
            .any(|d| d.code == "rigid_hypothesis_would_hide_deformation"),
        "{:#?}",
        honest.diagnostics
    );
    assert_eq!(run(&floor()).unwrap().status, AnalysisStatus::Solved);
    let message = tampered("tamper_drop_warning", &flexible_floor());
    assert!(
        message.contains("Relatório de vínculos") && message.contains("rigid_hypothesis"),
        "{message}"
    );
    let message = tampered("tamper_constraint_force", &floor());
    assert!(message.contains("Resíduo recalculado"), "{message}");
    let message = tampered("tamper_coupling_none", &floor());
    assert!(
        message.contains("relatório de vínculos está ausente"),
        "{message}"
    );
    let message = tampered("tamper_rigid_move", &floor());
    assert!(
        message.contains("Resíduo recalculado") && message.contains("K·u"),
        "{message}"
    );
    // A dependent degree declared inactive is refused as such, never read as
    // zero.
    let message = tampered("tamper_null", &floor());
    assert!(
        message.contains("T2") && message.contains("ausente ou inativo"),
        "{message}"
    );
    let message = tampered("tamper_energy", &floor());
    assert!(message.contains("energia de deformação"), "{message}");
}
