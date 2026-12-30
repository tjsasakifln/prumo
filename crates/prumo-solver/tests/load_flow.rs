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
        physical: None,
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

/// Tolerâncias da contraprova em série, fixadas antes da comparação: a
/// solução de Navier é de Kirchhoff (sem deformação por cortante) e a malha
/// MITC4 16 × 24 tem erro de discretização; com a/t = 40 a cortante
/// acrescenta cerca de 0,5 % à flecha.
const NAVIER_DEFLECTION_TOLERANCE: f64 = 0.02;
const NAVIER_MOMENT_TOLERANCE: f64 = 0.03;

/// Série de Navier da placa retangular simplesmente apoiada sob pressão
/// uniforme q, no centro: (flecha, Mx, My). Termos ímpares até 199.
fn navier_centre(a: f64, b: f64, q: f64) -> (f64, f64, f64) {
    let d = E * T.powi(3) / (12.0 * (1.0 - NU * NU));
    let pi = std::f64::consts::PI;
    let (mut w, mut mx, mut my) = (0.0, 0.0, 0.0);
    for m in (1..200).step_by(2) {
        for n in (1..200).step_by(2) {
            let (mf, nf) = (f64::from(m), f64::from(n));
            let s = ((mf * pi / 2.0).sin()) * ((nf * pi / 2.0).sin());
            let k = (mf / a).powi(2) + (nf / b).powi(2);
            let wmn = 16.0 * q / (pi.powi(6) * d * mf * nf * k * k);
            let (am, bn) = (mf * pi / a, nf * pi / b);
            w += wmn * s;
            mx += d * wmn * (am * am + NU * bn * bn) * s;
            my += d * wmn * (bn * bn + NU * am * am) * s;
        }
    }
    (w, mx, my)
}

/// Contraprova independente do motor: a mesma placa 4 × 6 m comparada com a
/// série de Navier (flecha e momentos no centro). Não usa o código do motor
/// para a referência.
#[test]
fn rectangular_plate_centre_agrees_with_the_navier_series() {
    let (a, b) = (4.0, 6.0);
    let (nx, ny) = (16, 24);
    let input = plate(a, b, nx, ny);
    let result = analyse(&input);
    assert!(result.solved());
    let (w, mx, my) = navier_centre(a, b, Q);
    let centre = id(nx / 2, ny / 2);
    let case = &result.cases[0];
    let wz = case
        .displacements
        .iter()
        .find(|d| d.node == centre)
        .and_then(|d| d.translation_m)
        .unwrap()[2];
    let node = case.shell_nodes.iter().find(|n| n.node == centre).unwrap();
    let (fx, fy) = (node.moment_nm_per_m[0].abs(), node.moment_nm_per_m[1].abs());
    eprintln!(
        "Navier: w {w:.6e} m, Mx {mx:.2} N·m/m, My {my:.2}; MITC4: w {:.6e}, Mx {fx:.2}, My {fy:.2}",
        -wz
    );
    assert!(wz < 0.0, "a placa desce sob a pressão para baixo");
    assert!(((-wz) - w).abs() <= NAVIER_DEFLECTION_TOLERANCE * w);
    assert!((fx - mx).abs() <= NAVIER_MOMENT_TOLERANCE * mx);
    assert!((fy - my).abs() <= NAVIER_MOMENT_TOLERANCE * my);
}

/// Regressão: com a barra subdividida (opção modal), a ponta livre soma zero e
/// a conferência comparava arredondamento com arredondamento: 32 trechos
/// bastavam para recusar uma resposta correta. A adulteração de 1 N na mesma
/// barra continua recusada.
#[test]
fn subdivided_bar_with_a_free_end_is_accepted_and_tampering_is_not() {
    use SupportCondition::Fixed as F;
    let origin = ValueOrigin {
        source: "ensaio".into(),
        justification: "ensaio".into(),
    };
    for segments in [2, 32, 200] {
        let mut input = plate(1.0, 1.0, 1, 1);
        input.shells.clear();
        input.nodes = vec![
            Node {
                id: "a".into(),
                position_m: [0.0; 3],
            },
            Node {
                id: "b".into(),
                position_m: [4.0, 0.0, 0.0],
            },
        ];
        input.supports = vec![Support {
            node: "a".into(),
            axes: None,
            conditions: [F; 6],
        }];
        input.members = vec![Member {
            id: "m".into(),
            start_node: "a".into(),
            end_node: "b".into(),
            local_y: [0.0, 1.0, 0.0],
            behavior: MemberBehavior::Frame,
            formulation: Formulation::EulerBernoulli,
            formulation_justification: None,
            torsion: TorsionModel::SaintVenant,
            material: MaterialProperties {
                elastic_modulus_pa: 200.0e9,
                shear_modulus_pa: 77.0e9,
                thermal_expansion_per_k: None,
            },
            section: SectionDefinition::Constant {
                properties: SectionProperties {
                    area_m2: 0.08,
                    iy_m4: 1.0667e-3,
                    iz_m4: 2.6667e-4,
                    torsion_j_m4: 7.0e-4,
                    shear_area_y_m2: None,
                    shear_area_z_m2: None,
                    depth_y_m: None,
                    depth_z_m: None,
                },
            },
            releases: [[EndCondition::Continuous; 6]; 2],
            offsets_m: [[0.0; 3]; 2],
        }];
        let q = [0.0, 0.0, -6.0e3];
        input.load_cases[0].loads = vec![Load::Distributed {
            member: "m".into(),
            frame: LoadFrame::Global,
            start_n_per_m: q,
            end_n_per_m: q,
        }];
        input.settings.modal = Some(ModalSettings {
            modes: 1,
            mass_matrix: MassMatrixKind::Consistent,
            segments_per_member: segments,
            max_iterations: 200,
            participation: ParticipationCriterion {
                directions: vec![Direction::Y],
                minimum_ratio: 0.1,
                origin: origin.clone(),
            },
            mass: MassModel {
                density: vec![DensityMass {
                    id: "d".into(),
                    target: MassTarget::Member("m".into()),
                    density_kg_per_m3: 7850.0,
                    origin: origin.clone(),
                }],
                ..MassModel::default()
            },
        });
        let result = analyse(&input);
        assert!(result.solved(), "{:#?}", result.diagnostics);
        load_flow::recheck_load_flow(&input, &result).unwrap();
        for end in 0..2 {
            let mut tampered = result.clone();
            tampered.cases[0].members[0].end_forces_local[end][2] += 1.0;
            assert!(
                load_flow::recheck_load_flow(&input, &tampered).is_err(),
                "{segments} trechos, extremidade {end}"
            );
        }
    }
}

/// Recalque de estrutura isostática: ela acompanha o apoio sem esforço e o
/// que sobra é arredondamento de K·u. A resposta é aceita, também com seção
/// subdividida, e 1 N a mais numa reação continua recusado.
#[test]
fn settlement_of_a_determinate_bar_is_accepted_and_tampering_is_not() {
    use SupportCondition::{Fixed as F, Free as O};
    let properties = SectionProperties {
        area_m2: 0.1,
        iy_m4: 2.0833e-3,
        iz_m4: 3.3333e-4,
        torsion_j_m4: 1.0e-3,
        shear_area_y_m2: None,
        shear_area_z_m2: None,
        depth_y_m: None,
        depth_z_m: None,
    };
    for section in [
        SectionDefinition::Constant { properties },
        SectionDefinition::Variable {
            stations: [0.0, 1.0]
                .map(|fraction| SectionStation {
                    fraction,
                    properties,
                })
                .to_vec(),
            interpolation: Interpolation::Linear,
            subdivisions: 4,
        },
    ] {
        let mut input = plate(1.0, 1.0, 1, 1);
        input.shells.clear();
        input.nodes = [("a", 0.0), ("b", 8.0)]
            .map(|(id, x)| Node {
                id: id.into(),
                position_m: [x, 0.0, 0.0],
            })
            .to_vec();
        input.supports = [("a", [F, F, F, F, O, O]), ("b", [O, F, F, O, O, O])]
            .map(|(node, conditions)| Support {
                node: node.into(),
                axes: None,
                conditions,
            })
            .to_vec();
        input.members = vec![Member {
            id: "m".into(),
            start_node: "a".into(),
            end_node: "b".into(),
            local_y: [0.0, 1.0, 0.0],
            behavior: MemberBehavior::Frame,
            formulation: Formulation::EulerBernoulli,
            formulation_justification: None,
            torsion: TorsionModel::SaintVenant,
            material: MaterialProperties {
                elastic_modulus_pa: E,
                shear_modulus_pa: 12.5e9,
                thermal_expansion_per_k: None,
            },
            section,
            releases: [[EndCondition::Continuous; 6]; 2],
            offsets_m: [[0.0; 3]; 2],
        }];
        input.load_cases[0].loads = vec![Load::SupportDisplacement {
            node: "b".into(),
            dof: 2,
            value: -0.012,
        }];
        let result = analyse(&input);
        assert!(result.solved(), "{:#?}", result.diagnostics);
        let case = &result.cases[0];
        assert!(
            case.reactions
                .iter()
                .all(|r| r.force_n.iter().all(|f| f.abs() < 1.0e-6))
        );
        let turn = case.displacements[0].rotation_rad.unwrap()[1];
        assert!((turn - 0.012 / 8.0).abs() < 1.0e-12, "{turn}");
        load_flow::recheck_load_flow(&input, &result).unwrap();
        let mut tampered = result.clone();
        tampered.cases[0].reactions[1].force_n[2] += 1.0;
        assert!(load_flow::recheck_load_flow(&input, &tampered).is_err());
    }
}
