//! PRU-028: translational mass of flat shells. Simply supported square plate
//! (hard support) against the closed form of its first transverse mode; the
//! tolerance is fixed before the comparison.
mod common;
use prumo_solver::*;
use std::f64::consts::PI;

const F: SupportCondition = SupportCondition::Fixed;
const O: SupportCondition = SupportCondition::Free;
const A: f64 = 1.0;
const T: f64 = 0.01;
const E: f64 = 200.0e9;
const NU: f64 = 0.3;
const RHO: f64 = 7850.0;

fn id(i: usize, j: usize) -> String {
    format!("n{i}_{j}")
}

fn plate(n: usize, matrix: MassMatrixKind) -> AnalysisInput {
    let mut nodes = Vec::new();
    for j in 0..=n {
        for i in 0..=n {
            nodes.push(common::node(
                &id(i, j),
                [A * i as f64 / n as f64, A * j as f64 / n as f64, 0.0],
            ));
        }
    }
    let mut shells = Vec::new();
    let mut density = Vec::new();
    for j in 0..n {
        for i in 0..n {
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
            density.push(DensityMass {
                id: format!("rho_{name}"),
                target: MassTarget::Shell(name),
                density_kg_per_m3: RHO,
                origin: ValueOrigin {
                    source: "ensaio".into(),
                    justification: "aço".into(),
                },
            });
        }
    }
    let mut supports = Vec::new();
    for j in 0..=n {
        for i in 0..=n {
            let (on_x, on_y) = (i == 0 || i == n, j == 0 || j == n);
            if on_x || on_y {
                supports.push(common::support(
                    &id(i, j),
                    [
                        F,
                        F,
                        F,
                        if on_x { F } else { O },
                        if on_y { F } else { O },
                        O,
                    ],
                ));
            }
        }
    }
    let mut input = AnalysisInput {
        schema_version: SCHEMA_VERSION,
        units: UNITS.into(),
        label: "placa".into(),
        nodes,
        members: Vec::new(),
        supports,
        load_cases: Vec::new(),
        settings: SolverSettings::default(),
        shells,
        coupling: Default::default(),
        physical: None,
    };
    input.settings.modal = Some(ModalSettings {
        modes: 1,
        mass_matrix: matrix,
        segments_per_member: 1,
        max_iterations: 500,
        participation: ParticipationCriterion {
            directions: vec![Direction::Z],
            minimum_ratio: 0.5,
            origin: ValueOrigin {
                source: "ensaio".into(),
                justification: "primeiro modo".into(),
            },
        },
        mass: MassModel {
            density,
            ..Default::default()
        },
    });
    input
}

#[test]
fn simply_supported_plate_first_mode_and_total_mass() {
    // Reissner-Mindlin first mode of the hard simply supported plate without
    // rotary inertia (neglected by the element mass):
    // ω² = (D·α⁴/(ρt)) / (1 + D·α²/(κ·G·t)), α² = 2π²/a², κ = 5/6.
    let d = E * T.powi(3) / (12.0 * (1.0 - NU * NU));
    let g = E / (2.0 * (1.0 + NU));
    let alpha2 = 2.0 * PI * PI / (A * A);
    let exact = (d * alpha2 * alpha2 / (RHO * T) / (1.0 + d * alpha2 / (5.0 / 6.0 * g * T))).sqrt();
    // Pre-registered: error ≤ 1e-2 with 16 × 16 elements, decreasing from 8.
    for matrix in [MassMatrixKind::Consistent, MassMatrixKind::Lumped] {
        let mut errors = Vec::new();
        for n in [8, 16] {
            let model = plate(n, matrix);
            let result = analyse(&model);
            assert_eq!(
                result.status,
                AnalysisStatus::Solved,
                "{:#?}",
                result.diagnostics
            );
            prumo_solver::modal::recheck(&model, &result).unwrap();
            let report = result.modal.as_ref().unwrap();
            let ledger = report.mass.as_ref().unwrap();
            assert!((ledger.total_kg[2] - RHO * T * A * A).abs() < 1.0e-9 * RHO * T);
            assert!((ledger.assembled_kg[2] - RHO * T * A * A).abs() < 1.0e-9 * RHO * T);
            let w = report.modes[0].angular_frequency_rad_per_s;
            errors.push(((w - exact) / exact).abs());
        }
        println!("{matrix:?}: {errors:?}");
        assert!(
            errors[1] < errors[0] && errors[1] <= 1.0e-2,
            "{matrix:?} {errors:?}"
        );
    }
}
