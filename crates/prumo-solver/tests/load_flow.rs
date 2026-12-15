//! PRU-025: fluxo de forças entre elementos e conferência do cliente.
//!
//! Referências independentes: equilíbrio de cada nó, a soma das reações por
//! borda de uma placa retangular simplesmente apoiada comparada com a regra
//! das áreas tributárias calculada à mão, e adulterações do resultado que a
//! conferência deve recusar.
use prumo_solver::*;

const T: f64 = 0.1; // m
const E: f64 = 30.0e9; // Pa
const NU: f64 = 0.2;
const Q: f64 = 5.0e3; // Pa, para baixo (−Z global)

/// Tolerância da partição por bordas contra a regra tributária, fixada antes
/// da comparação: a regra das bissetrizes é uma aproximação de projeto, não
/// a solução elástica, e a placa rígida concentra reações nos cantos.
const TRIBUTARY_SHARE_TOLERANCE: f64 = 0.05;

fn id(i: usize, j: usize) -> String {
    format!("n{i}_{j}")
}

/// Placa a × b simplesmente apoiada (u, v, w e rotação tangencial presos no
/// contorno), malha nx × ny, pressão uniforme.
fn plate(a: f64, b: f64, nx: usize, ny: usize) -> AnalysisInput {
    use SupportCondition::{Fixed as F, Free as O};
    let mut nodes = Vec::new();
    let mut supports = Vec::new();
    for j in 0..=ny {
        for i in 0..=nx {
            nodes.push(Node {
                id: id(i, j),
                position_m: [a * i as f64 / nx as f64, b * j as f64 / ny as f64, 0.0],
            });
            let on_x = i == 0 || i == nx;
            let on_y = j == 0 || j == ny;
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
    for j in 0..ny {
        for i in 0..nx {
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
        schema_version: SCHEMA_VERSION,
        units: UNITS.into(),
        label: "placa apoiada".into(),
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

#[test]
fn every_node_of_a_plate_closes_and_the_client_recheck_accepts_it() {
    let input = plate(1.0, 1.0, 12, 12);
    let result = analyse(&input);
    assert!(result.solved());
    let flows = load_flow::load_flow(&input, &result).unwrap();
    assert_eq!(flows.len(), 1);
    let flow = &flows[0];
    assert!(flow.passed, "{}", flow.max_node_error);
    assert!(flow.max_node_error <= load_flow::NODE_BALANCE_TOLERANCE);
    // Os elementos recebem exatamente a pressão aplicada.
    let applied: f64 = flow.elements.iter().map(|e| e.applied_force_n[2]).sum();
    assert!((applied + Q).abs() <= 1e-9 * Q);
    load_flow::recheck_load_flow(&input, &result).unwrap();
}

#[test]
fn tampered_displacement_or_reaction_is_refused_by_the_flow_recheck() {
    let input = plate(1.0, 1.0, 8, 8);
    let result = analyse(&input);
    let mut tampered = result.clone();
    let d = tampered.cases[0]
        .displacements
        .iter_mut()
        .find(|d| d.node == id(4, 4))
        .unwrap();
    let mut t = d.translation_m.unwrap();
    t[2] *= 1.001;
    d.translation_m = Some(t);
    assert!(load_flow::recheck_load_flow(&input, &tampered).is_err());
    let mut tampered = result.clone();
    tampered.cases[0].reactions[0].force_n[2] += 1.0;
    assert!(load_flow::recheck_load_flow(&input, &tampered).is_err());
}

#[test]
fn rectangular_plate_edge_reactions_agree_with_hand_tributary_areas() {
    // Placa 4 x 6 m. Regra das bissetrizes à mão: bordas curtas (4 m)
    // recebem triângulos de 4·2/2 = 4 m², bordas longas trapézios de
    // (6 + 2)/2·2 = 8 m²; total 24 m². Parcela: curta 1/6, longa 1/3.
    let (a, b) = (4.0, 6.0);
    let (nx, ny) = (16, 24);
    let input = plate(a, b, nx, ny);
    let result = analyse(&input);
    assert!(result.solved());
    let total = Q * a * b;
    let mut short = 0.0; // y = 0 e y = b
    let mut long = 0.0; // x = 0 e x = a
    for r in &result.cases[0].reactions {
        let (i, j) = {
            let mut it = r.node[1..].split('_').map(|s| s.parse::<usize>().unwrap());
            (it.next().unwrap(), it.next().unwrap())
        };
        let on_x = i == 0 || i == nx;
        let on_y = j == 0 || j == ny;
        let fz = r.force_n[2];
        match (on_x, on_y) {
            (true, true) => {
                long += fz / 2.0;
                short += fz / 2.0;
            }
            (true, false) => long += fz,
            (false, true) => short += fz,
            _ => {}
        }
    }
    assert!(((short + long) - total).abs() <= 1e-6 * total);
    let short_share = short / total;
    let long_share = long / total;
    eprintln!("placa: curtas {short_share:.4}, longas {long_share:.4}");
    assert!((short_share - 1.0 / 3.0).abs() <= TRIBUTARY_SHARE_TOLERANCE);
    assert!((long_share - 2.0 / 3.0).abs() <= TRIBUTARY_SHARE_TOLERANCE);
}
