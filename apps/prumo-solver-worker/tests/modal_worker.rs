//! PRU-028: modes, masses and participation through the distributable worker,
//! against closed forms and the in-process engine, and the client refusing
//! tampered modal answers (frequency, omitted mode, participation).
use prumo_solver::process::{self, WorkerError, WorkerLimits};
use prumo_solver::*;
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

const E: f64 = 200.0e9;
const L: f64 = 10.0;
const AREA: f64 = 0.01;
const I: f64 = 8.33e-6;
const RHO: f64 = 7850.0;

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

fn origin() -> ValueOrigin {
    ValueOrigin {
        source: "ensaio".into(),
        justification: "aço estrutural".into(),
    }
}

/// Simply supported beam along X with a square section (double bending
/// frequencies), torsion restrained at A. The participation criterion is
/// along X (axial), which the bending modes do not mobilize: dropping one
/// bending mode leaves the participation table unchanged.
fn beam(modes: u32, segments: u32) -> AnalysisInput {
    let free = SupportCondition::Free;
    let fixed = SupportCondition::Fixed;
    AnalysisInput {
        schema_version: SCHEMA_VERSION,
        units: UNITS.into(),
        label: "viga".into(),
        nodes: vec![
            Node {
                id: "A".into(),
                position_m: [0.0; 3],
            },
            Node {
                id: "B".into(),
                position_m: [L, 0.0, 0.0],
            },
        ],
        members: vec![Member {
            id: "b".into(),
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
                    area_m2: AREA,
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
        supports: vec![
            Support {
                node: "A".into(),
                axes: None,
                conditions: [fixed, fixed, fixed, fixed, free, free],
            },
            Support {
                node: "B".into(),
                axes: None,
                conditions: [free, fixed, fixed, free, free, free],
            },
        ],
        load_cases: vec![],
        settings: SolverSettings {
            modal: Some(ModalSettings {
                modes,
                mass_matrix: MassMatrixKind::Consistent,
                segments_per_member: segments,
                max_iterations: 500,
                participation: ParticipationCriterion {
                    directions: vec![Direction::X],
                    minimum_ratio: 0.8,
                    origin: origin(),
                },
                mass: MassModel {
                    density: vec![DensityMass {
                        id: "aço".into(),
                        target: MassTarget::Member("b".into()),
                        density_kg_per_m3: RHO,
                        origin: origin(),
                    }],
                    ..Default::default()
                },
            }),
            ..Default::default()
        },
        coupling: Default::default(),
        physical: None,
        shells: vec![],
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
fn worker_modes_match_euler_bernoulli_and_the_in_process_engine() {
    let input = beam(4, 16);
    let result = run(&input).unwrap();
    assert_eq!(
        result.status,
        AnalysisStatus::Solved,
        "{:#?}",
        result.diagnostics
    );
    assert_eq!(result, analyse(&input));
    let report = result.modal.as_ref().unwrap();
    let exact = (PI / L).powi(2) * (E * I / (RHO * AREA)).sqrt();
    // Pre-registered: consistent mass, 16 sub-elements, ≤ 2e-6.
    let w = report.modes[0].angular_frequency_rad_per_s;
    assert!((w - exact).abs() / exact <= 2.0e-6, "{w} {exact}");
    assert_eq!(report.modes[0].multiplicity, 2);
    assert!(report.sturm.as_ref().unwrap().passed);
    assert!(
        report
            .modes
            .iter()
            .all(|m| m.normalization == ModeNormalization::Mass && m.frequency_hz > 0.0)
    );
}

#[test]
fn blocked_modal_answers_carry_no_values() {
    let mut input = beam(4, 16);
    input.settings.modal.as_mut().unwrap().max_iterations = 1;
    let result = run(&input).unwrap();
    assert_eq!(result.status, AnalysisStatus::NotConverged);
    let report = result.modal.as_ref().unwrap();
    assert!(report.modes.is_empty() && report.mass.is_none() && report.participation.is_empty());
    let mut input = beam(4, 16);
    input.supports.clear();
    let result = run(&input).unwrap();
    assert_eq!(result.status, AnalysisStatus::SingularMechanism);
    assert_eq!(result.modal.as_ref().unwrap().state, ModalState::Mechanism);
}

#[test]
fn tampered_modal_answers_are_refused_by_the_client() {
    let input = beam(1, 8);
    for (mode, expected) in [
        ("tamper_modal_frequency", "Rayleigh"),
        ("tamper_modal_omit", "Sturm"),
        ("tamper_modal_participation", "participação"),
    ] {
        let (directory, path) = fault_binary(mode);
        match process::run_worker(
            &path,
            &input,
            &AtomicBool::new(false),
            WorkerLimits::default(),
        ) {
            Err(WorkerError::Protocol(message)) => {
                assert!(
                    message.contains("Análise modal") && message.contains(expected),
                    "{mode}: {message}"
                )
            }
            other => panic!("{mode}: {other:?}"),
        }
        directory.close().unwrap();
    }
}
