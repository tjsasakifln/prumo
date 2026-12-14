//! PRU-021: solution contract checked against hand-derived systems, closed-form
//! answers and an independent dense LU solve (nalgebra), with tolerances fixed
//! in this file before each comparison.
#![allow(clippy::needless_range_loop)]
mod common;
use common::*;
use nalgebra::{DMatrix, DVector};
use prumo_solver::*;
use serde_json::Value;

/// Software tolerance for elementary closed-form linear cases (no discretization).
const REL: f64 = 1.0e-9;

#[test]
fn cantilever_tip_load_matches_pl3_over_3ei_with_reactions_and_equilibrium() {
    let (l, p, iz) = (2.0, 1000.0, 8.0e-6);
    let model = input(
        vec![node("A", [0.0; 3]), node("B", [l, 0.0, 0.0])],
        vec![frame(
            "b",
            "A",
            "B",
            [0.0, 1.0, 0.0],
            props(1.0e-3, 5.0e-6, iz, 1.0e-6),
        )],
        vec![fixed("A")],
        vec![case("ponta", vec![nodal("B", [0.0, -p, 0.0], [0.0; 3])])],
    );
    let result = solved(&model);
    let d = displacement(&result, 0, "B");
    close(d[1], -p * l.powi(3) / (3.0 * E * iz), REL, 1e-15);
    close(d[5], -p * l * l / (2.0 * E * iz), REL, 1e-15);
    let r = reaction(&result, 0, "A");
    close(r[1], p, REL, 1e-9);
    close(r[5], p * l, REL, 1e-9);
    let m = member(&result, 0, "b");
    // Internal forces: action of (x, L] on [0, x]; hogging moment is negative.
    close(m.stations[0].mz_nm, -p * l, REL, 1e-9);
    close(m.stations[0].vy_n, -p, REL, 1e-9);
    close(m.stations.last().unwrap().mz_nm, 0.0, REL, 1e-9);
    assert!(result.cases[0].equilibrium.passed);
    assert_eq!(result.input_sha256, input_sha256(&model));
    assert_eq!(result.engine.version, ENGINE_VERSION);
    assert_eq!(result.settings, model.settings);
    assert!(result.condition_estimate.unwrap() > 1.0);
    assert!(result.cases[0].relative_residual <= model.settings.residual_tolerance);
}

#[derive(serde::Deserialize)]
struct Protocol {
    id: String,
    inputs: serde_json::Map<String, Value>,
    expected: Value,
}

fn protocols() -> Vec<Protocol> {
    serde_json::from_str(include_str!(
        "../../prumo-verification/fixtures/reference-protocols.json"
    ))
    .unwrap()
}

fn value(p: &Protocol, key: &str) -> f64 {
    p.inputs[key]["value"].as_f64().unwrap()
}

/// The frozen PRU-008 analytical protocols (issue 8) drive backend qualification:
/// targets and tolerances are read from the reviewed fixture, not from this engine.
#[test]
fn backend_qualified_by_frozen_issue_8_protocols() {
    for protocol in protocols() {
        let targets = &protocol.expected["targets"];
        let check = |name: &str, actual: f64| {
            let t = &targets[name];
            let expected = t["expected"]["value"].as_f64().unwrap();
            let tol = &t["tolerance"];
            let allowed = tol["absolute"].as_f64().unwrap()
                + tol["relative"].as_f64().unwrap() * tol["reference_scale"].as_f64().unwrap();
            assert!(
                (actual - expected).abs() <= allowed,
                "{} {name}: {actual} vs {expected}",
                protocol.id
            );
        };
        match protocol.id.as_str() {
            "beam-cantilever-v1" => {
                let l = value(&protocol, "length");
                let model = input(
                    vec![node("A", [0.0; 3]), node("B", [l, 0.0, 0.0])],
                    vec![Member {
                        material: MaterialProperties {
                            elastic_modulus_pa: value(&protocol, "young_modulus"),
                            ..material()
                        },
                        ..frame(
                            "b",
                            "A",
                            "B",
                            [0.0, 1.0, 0.0],
                            props(1.0e-3, 1.0e-5, value(&protocol, "inertia"), 1.0e-5),
                        )
                    }],
                    vec![fixed("A")],
                    vec![case(
                        "p",
                        vec![nodal(
                            "B",
                            [0.0, -value(&protocol, "tip_force_down"), 0.0],
                            [0.0; 3],
                        )],
                    )],
                );
                let d = displacement(&solved(&model), 0, "B");
                check("tip_down", -d[1]);
                check("tip_clockwise_rotation", -d[5]);
            }
            "truss-v-v1" => {
                let (h, s) = (value(&protocol, "height"), value(&protocol, "half_span"));
                let area = value(&protocol, "area");
                let e = value(&protocol, "young_modulus");
                let bar = |id: &str, a: &str| Member {
                    material: MaterialProperties {
                        elastic_modulus_pa: e,
                        ..material()
                    },
                    ..truss(id, a, "C", [0.0, 0.0, 1.0], area)
                };
                let model = input(
                    vec![
                        node("L", [-s, 0.0, 0.0]),
                        node("R", [s, 0.0, 0.0]),
                        node("C", [0.0, h, 0.0]),
                    ],
                    vec![bar("l", "L"), bar("r", "R")],
                    // Plane truss in 3D: the out-of-plane translation of the apex is restrained.
                    vec![pinned("L"), pinned("R"), support("C", [O, O, F, O, O, O])],
                    vec![case(
                        "p",
                        vec![nodal(
                            "C",
                            [0.0, -value(&protocol, "apex_force_down"), 0.0],
                            [0.0; 3],
                        )],
                    )],
                );
                let result = solved(&model);
                let d = displacement(&result, 0, "C");
                check("apex_horizontal", d[0]);
                check("apex_down", -d[1]);
                // Truss-only nodes have no rotational degree: eliminated, not stiffened.
                assert!(
                    result.cases[0]
                        .displacements
                        .iter()
                        .all(|d| d.rotation_rad.is_none())
                );
                assert_eq!(result.dofs.inactive_eliminated, 9);
            }
            "frame-l-v1" => {
                let (h, b) = (
                    value(&protocol, "column_height"),
                    value(&protocol, "beam_span"),
                );
                let section = props(
                    value(&protocol, "area"),
                    value(&protocol, "inertia"),
                    value(&protocol, "inertia"),
                    value(&protocol, "inertia"),
                );
                let model = input(
                    vec![
                        node("A", [0.0; 3]),
                        node("B", [0.0, h, 0.0]),
                        node("C", [b, h, 0.0]),
                    ],
                    vec![
                        frame("col", "A", "B", [-1.0, 0.0, 0.0], section),
                        frame("beam", "B", "C", [0.0, 1.0, 0.0], section),
                    ],
                    vec![fixed("A")],
                    vec![case(
                        "p",
                        vec![nodal(
                            "C",
                            [0.0, value(&protocol, "tip_force_y"), 0.0],
                            [0.0; 3],
                        )],
                    )],
                );
                let d = displacement(&solved(&model), 0, "C");
                check("tip_x", d[0]);
                check("tip_y", d[1]);
                check("tip_rotation", d[5]);
            }
            "mechanism-v1" => {
                // Structural counterpart: a beam on two pins has no torsional restraint.
                let model = input(
                    vec![node("A", [0.0; 3]), node("B", [4.0, 0.0, 0.0])],
                    vec![frame(
                        "b",
                        "A",
                        "B",
                        [0.0, 1.0, 0.0],
                        props(1e-3, 1e-5, 1e-5, 1e-5),
                    )],
                    vec![pinned("A"), pinned("B")],
                    vec![case("p", vec![nodal("B", [0.0; 3], [0.0, 0.0, 1.0])])],
                );
                let result = analyse(&model);
                assert_eq!(result.status, AnalysisStatus::SingularMechanism);
                assert!(result.cases.is_empty());
                let first = &result.diagnostics[0];
                assert_eq!(first.code, "singular_mechanism");
                assert_eq!(first.dof.as_deref(), Some("rx"));
                assert!(!first.mode.is_empty());
            }
            other => panic!("protocolo sem execução: {other}"),
        }
    }
}

/// Independent derivation: a plane two-bar truss assembled by hand with direction
/// cosines; the engine's assembled free matrix and solution are compared.
#[test]
fn hand_assembled_truss_matrix_and_dense_lu_solution() {
    let (e, a) = (E, 2.0e-3);
    let model = input(
        vec![
            node("L", [0.0, 0.0, 0.0]),
            node("R", [6.0, 0.0, 0.0]),
            node("C", [2.0, 3.0, 0.0]),
        ],
        vec![
            truss("l", "L", "C", [0.0, 0.0, 1.0], a),
            truss("r", "R", "C", [0.0, 0.0, 1.0], a),
        ],
        vec![pinned("L"), pinned("R"), support("C", [O, O, F, O, O, O])],
        vec![case("p", vec![nodal("C", [500.0, -2000.0, 0.0], [0.0; 3])])],
    );
    let (result, system) = analyse_capturing(&model);
    assert_eq!(result.status, AnalysisStatus::Solved);
    let system = system.unwrap();
    assert_eq!(
        system.equations,
        vec![("C".to_string(), 0), ("C".to_string(), 1)]
    );
    let mut k = [[0.0; 2]; 2];
    for (dx, dy) in [(2.0_f64, 3.0_f64), (-4.0, 3.0)] {
        let l = (dx * dx + dy * dy).sqrt();
        let (c, s) = (dx / l, dy / l);
        let ea_l = e * a / l;
        k[0][0] += ea_l * c * c;
        k[0][1] += ea_l * c * s;
        k[1][0] += ea_l * c * s;
        k[1][1] += ea_l * s * s;
    }
    for r in 0..2 {
        for c in 0..2 {
            close(system.matrix[r][c], k[r][c], 1e-13, 0.0);
        }
    }
    let lu = DMatrix::from_fn(2, 2, |r, c| k[r][c]).lu();
    let u = lu.solve(&DVector::from_vec(vec![500.0, -2000.0])).unwrap();
    let d = displacement(&result, 0, "C");
    close(d[0], u[0], REL, 1e-18);
    close(d[1], u[1], REL, 1e-18);
}

fn space_frame() -> AnalysisInput {
    let section = props(4.0e-3, 2.0e-5, 3.0e-5, 1.5e-5);
    input(
        vec![
            node("A", [0.0, 0.0, 0.0]),
            node("B", [4.0, 0.0, 0.0]),
            node("C", [4.0, 3.0, 0.0]),
            node("D", [0.0, 3.0, 0.0]),
            node("E", [0.2, 0.1, 3.0]),
            node("F", [4.1, -0.1, 3.0]),
            node("G", [3.9, 3.2, 3.1]),
            node("H", [0.0, 2.9, 2.9]),
        ],
        vec![
            frame("c1", "A", "E", [1.0, 0.0, 0.0], section),
            frame("c2", "B", "F", [1.0, 0.0, 0.0], section),
            frame("c3", "C", "G", [1.0, 0.0, 0.0], section),
            frame("c4", "D", "H", [1.0, 0.0, 0.0], section),
            frame("b1", "E", "F", [0.0, 0.0, 1.0], section),
            frame("b2", "F", "G", [0.0, 0.0, 1.0], section),
            frame("b3", "G", "H", [0.0, 0.0, 1.0], section),
            frame("b4", "H", "E", [0.0, 0.0, 1.0], section),
        ]
        .into_iter()
        .map(|mut m| {
            // Make local y exactly orthogonal to each (inclined) axis.
            let find = |id: &str| match id {
                "A" => [0.0, 0.0, 0.0],
                "B" => [4.0, 0.0, 0.0],
                "C" => [4.0, 3.0, 0.0],
                "D" => [0.0, 3.0, 0.0],
                "E" => [0.2, 0.1, 3.0],
                "F" => [4.1, -0.1, 3.0],
                "G" => [3.9, 3.2, 3.1],
                _ => [0.0, 2.9, 2.9],
            };
            let (a, b) = (find(&m.start_node), find(&m.end_node));
            let x: nalgebra::Vector3<f64> = nalgebra::Vector3::from(b) - nalgebra::Vector3::from(a);
            let x = x / x.norm();
            let y = nalgebra::Vector3::from(m.local_y);
            let y = (y - x * x.dot(&y)).normalize();
            m.local_y = [y.x, y.y, y.z];
            m
        })
        .collect(),
        vec![fixed("A"), fixed("B"), fixed("C"), fixed("D")],
        vec![
            case(
                "vento",
                vec![
                    nodal("E", [10_000.0, 2_000.0, -5_000.0], [0.0, 0.0, 1_000.0]),
                    nodal("G", [10_000.0, 0.0, -5_000.0], [300.0, 0.0, 0.0]),
                ],
            ),
            case("torção", vec![nodal("F", [0.0; 3], [0.0, 0.0, 20_000.0])]),
        ],
    )
}

/// The same assembled system solved by dense LU with partial pivoting (a
/// different algorithm and implementation from the skyline LDLᵀ).
#[test]
fn skyline_ldlt_agrees_with_dense_lu_on_an_irregular_space_frame() {
    let model = space_frame();
    let (result, system) = analyse_capturing(&model);
    assert_eq!(
        result.status,
        AnalysisStatus::Solved,
        "{:#?}",
        result.diagnostics
    );
    let system = system.unwrap();
    let n = system.equations.len();
    assert_eq!(n, 24);
    let k = DMatrix::from_fn(n, n, |r, c| system.matrix[r][c]);
    let lu = k.clone().lu();
    for (case_index, rhs) in system.rhs.iter().enumerate() {
        let u = lu.solve(&DVector::from_column_slice(rhs)).unwrap();
        let scale = u.amax();
        for (eq, (label, dof)) in system.equations.iter().enumerate() {
            let d = displacement(&result, case_index, label);
            close(d[*dof], u[eq], 0.0, 1.0e-10 * scale);
        }
        assert!(result.cases[case_index].equilibrium.passed);
        assert!(result.cases[case_index].equilibrium.relative_moment_error < 1e-10);
    }
}

fn permuted(model: &AnalysisInput) -> AnalysisInput {
    let mut other = model.clone();
    other.nodes.reverse();
    other.members.reverse();
    other.supports.reverse();
    // Renaming identifiers must not change the numbers.
    for node in &mut other.nodes {
        node.id = format!("n-{}", node.id);
    }
    for member in &mut other.members {
        member.start_node = format!("n-{}", member.start_node);
        member.end_node = format!("n-{}", member.end_node);
    }
    for support in &mut other.supports {
        support.node = format!("n-{}", support.node);
    }
    for case in &mut other.load_cases {
        for load in &mut case.loads {
            if let Load::Nodal { node, .. } = load {
                *node = format!("n-{node}");
            }
        }
    }
    other
}

#[test]
fn node_order_and_identifier_invariance() {
    let model = space_frame();
    let a = solved(&model);
    let b = solved(&permuted(&model));
    for case in 0..2 {
        for d in &a.cases[case].displacements {
            let x = displacement(&a, case, &d.node);
            let y = displacement(&b, case, &format!("n-{}", d.node));
            let scale = x.iter().fold(0.0_f64, |m, v| m.max(v.abs())).max(1e-12);
            for k in 0..6 {
                close(y[k], x[k], 0.0, 1.0e-10 * scale);
            }
        }
    }
    assert_ne!(a.input_sha256, b.input_sha256);
}

/// Mirror X → −X: positions, forces and axial vectors transform as a reflection
/// (moments are pseudo-vectors: M' = −S M with S = diag(−1,1,1)).
#[test]
fn sign_invariance_under_reflection() {
    let model = space_frame();
    let reflect = |v: [f64; 3]| [-v[0], v[1], v[2]];
    let pseudo = |v: [f64; 3]| [v[0], -v[1], -v[2]];
    let mut mirror = model.clone();
    for node in &mut mirror.nodes {
        node.position_m = reflect(node.position_m);
    }
    for member in &mut mirror.members {
        member.local_y = reflect(member.local_y);
    }
    for case in &mut mirror.load_cases {
        for load in &mut case.loads {
            if let Load::Nodal {
                force_n, moment_nm, ..
            } = load
            {
                *force_n = reflect(*force_n);
                *moment_nm = pseudo(*moment_nm);
            }
        }
    }
    let a = solved(&model);
    let b = solved(&mirror);
    for case in 0..2 {
        for d in &a.cases[case].displacements {
            let x = displacement(&a, case, &d.node);
            let y = displacement(&b, case, &d.node);
            let expected_t = reflect([x[0], x[1], x[2]]);
            let expected_r = pseudo([x[3], x[4], x[5]]);
            let scale = x.iter().fold(0.0_f64, |m, v| m.max(v.abs())).max(1e-12);
            for k in 0..3 {
                close(y[k], expected_t[k], 0.0, 1e-10 * scale);
                close(y[3 + k], expected_r[k], 0.0, 1e-10 * scale);
            }
        }
    }
}

/// Inputs given in kN, kN·m, mm and MPa are converted to SI by the caller; the
/// engine accepts only "SI" and the converted model gives the SI answer.
#[test]
fn unit_system_conversion_and_refusal_of_non_si_contract() {
    let (l_mm, p_kn, e_mpa, i_mm4) = (3000.0, 12.5, 210_000.0, 8.0e7);
    let build = |l: f64, p: f64, e: f64, i: f64| {
        let mut m = input(
            vec![node("A", [0.0; 3]), node("B", [0.0, 0.0, l])],
            vec![frame("c", "A", "B", [1.0, 0.0, 0.0], props(1e-2, i, i, i))],
            vec![fixed("A")],
            vec![case("p", vec![nodal("B", [p, 0.0, 0.0], [0.0, 0.0, 0.0])])],
        );
        m.members[0].material.elastic_modulus_pa = e;
        m
    };
    let si = build(3.0, 12_500.0, 210.0e9, 8.0e-5);
    let converted = build(l_mm * 1e-3, p_kn * 1e3, e_mpa * 1e6, i_mm4 * 1e-12);
    let a = solved(&si);
    let b = solved(&converted);
    let (x, y) = (displacement(&a, 0, "B"), displacement(&b, 0, "B"));
    for k in 0..6 {
        close(y[k], x[k], 1e-12, 1e-18);
    }
    // δ = P L³ / (3 E I) about the axis normal to the load.
    close(x[0], 12_500.0 * 27.0 / (3.0 * 210.0e9 * 8.0e-5), REL, 0.0);
    // The diagonally scaled condition estimate does not depend on the force unit.
    let mut kilo = si.clone();
    kilo.members[0].material.elastic_modulus_pa *= 1.0e-3;
    let c = solved(&kilo);
    close(
        c.condition_estimate.unwrap(),
        a.condition_estimate.unwrap(),
        1e-9,
        0.0,
    );
    let mut wrong = si.clone();
    wrong.units = "kN-m".into();
    let refused = analyse(&wrong);
    assert_eq!(refused.status, AnalysisStatus::Refused);
    assert!(refused.cases.is_empty());
    assert_eq!(refused.diagnostics[0].code, "incompatible_contract");
}

#[test]
fn collinear_truss_mechanism_is_located_and_never_stiffened() {
    let model = input(
        vec![
            node("A", [0.0; 3]),
            node("M", [2.0, 0.0, 0.0]),
            node("B", [4.0, 0.0, 0.0]),
        ],
        vec![
            truss("a", "A", "M", [0.0, 1.0, 0.0], 1e-3),
            truss("b", "M", "B", [0.0, 1.0, 0.0], 1e-3),
        ],
        vec![pinned("A"), pinned("B")],
        vec![case("p", vec![nodal("M", [0.0, -1000.0, 0.0], [0.0; 3])])],
    );
    let result = analyse(&model);
    assert_eq!(result.status, AnalysisStatus::SingularMechanism);
    assert!(result.cases.is_empty());
    assert!(!result.engineering_release);
    let located: Vec<_> = result
        .diagnostics
        .iter()
        .filter(|d| d.code == "singular_mechanism")
        .map(|d| (d.node.clone().unwrap(), d.dof.clone().unwrap()))
        .collect();
    assert_eq!(located.len(), 2, "{located:?}");
    assert!(located.iter().all(|(node, _)| node == "M"));
    let dofs: std::collections::BTreeSet<_> = located.iter().map(|(_, d)| d.as_str()).collect();
    assert_eq!(dofs, ["uy", "uz"].into_iter().collect());
}

/// A soft bar in series with a bar 4·10¹¹ times stiffer: the scaled condition
/// estimate exceeds the pre-registered limit and no displacement is reported.
#[test]
fn ill_conditioned_system_is_not_approved() {
    let build = |ratio: f64| {
        let mut m = input(
            vec![
                node("A", [0.0; 3]),
                node("B", [1.0, 0.0, 0.0]),
                node("C", [2.0, 0.0, 0.0]),
            ],
            vec![
                truss("soft", "A", "B", [0.0, 1.0, 0.0], 1e-4),
                truss("stiff", "B", "C", [0.0, 1.0, 0.0], 1e-4 * ratio),
            ],
            vec![
                pinned("A"),
                support("B", [O, F, F, O, O, O]),
                support("C", [O, F, F, O, O, O]),
            ],
            vec![case("p", vec![nodal("C", [1000.0, 0.0, 0.0], [0.0; 3])])],
        );
        m.settings.max_condition_estimate = 1.0e11;
        m
    };
    let fine = solved(&build(1.0e3));
    assert!(fine.condition_estimate.unwrap() < 1.0e5);
    let bad = analyse(&build(4.0e11));
    assert_eq!(
        bad.status,
        AnalysisStatus::IllConditioned,
        "{:#?}",
        bad.diagnostics
    );
    assert!(bad.cases.is_empty());
    assert!(bad.condition_estimate.unwrap() > 1.0e11);
    assert!(bad.diagnostics.iter().any(|d| d.code == "ill_conditioned"));
    let singular = analyse(&build(1.0e16));
    assert_eq!(singular.status, AnalysisStatus::SingularMechanism);
}

#[test]
fn limits_and_cancellation_report_status_without_results() {
    let mut model = space_frame();
    model.settings.max_dofs = 10;
    let limited = analyse(&model);
    assert_eq!(limited.status, AnalysisStatus::LimitExceeded);
    assert!(limited.cases.is_empty());
    let mut model = space_frame();
    model.settings.max_memory_bytes = 1_000;
    let memory = analyse(&model);
    assert_eq!(memory.status, AnalysisStatus::LimitExceeded);
    assert!(
        memory
            .diagnostics
            .iter()
            .any(|d| d.code == "memory_limit_exceeded")
    );
    let cancel = std::sync::atomic::AtomicBool::new(true);
    let cancelled = analyse_with_cancel(&space_frame(), &cancel);
    assert_eq!(cancelled.status, AnalysisStatus::Cancelled);
    assert!(cancelled.cases.is_empty());
}

#[test]
fn settlement_of_a_support_produces_self_equilibrated_reactions() {
    // Propped cantilever: fixed at A, roller at B; B settles by δ.
    let (l, iz, delta) = (5.0, 1.0e-5, -0.01);
    let model = input(
        vec![node("A", [0.0; 3]), node("B", [l, 0.0, 0.0])],
        vec![frame(
            "b",
            "A",
            "B",
            [0.0, 1.0, 0.0],
            props(1e-2, 1e-5, iz, 1e-5),
        )],
        vec![fixed("A"), support("B", [F, F, F, F, O, O])],
        vec![case(
            "recalque",
            vec![Load::SupportDisplacement {
                node: "B".into(),
                dof: 1,
                value: delta,
            }],
        )],
    );
    let result = solved(&model);
    // R_B = 3 E I δ / L³, with the sign of δ: a downward settlement needs a
    // downward reaction to pull the propped end down to it.
    let rb = reaction(&result, 0, "B");
    close(rb[1], 3.0 * E * iz * delta / l.powi(3), REL, 1e-9);
    close(reaction(&result, 0, "A")[1], -rb[1], REL, 1e-9);
    close(displacement(&result, 0, "B")[1], delta, 0.0, 1e-15);
    assert!(result.cases[0].equilibrium.passed);
}

#[test]
fn rotated_support_axes_carry_the_restraint_in_the_physical_direction() {
    // Bar along X, pinned at A, roller at B inclined 45° in the XY plane.
    let c = std::f64::consts::FRAC_1_SQRT_2;
    let model = input(
        vec![node("A", [0.0; 3]), node("B", [3.0, 0.0, 0.0])],
        vec![frame(
            "b",
            "A",
            "B",
            [0.0, 1.0, 0.0],
            props(1e-2, 1e-5, 1e-5, 1e-5),
        )],
        vec![
            support("A", [F, F, F, F, O, O]),
            Support {
                node: "B".into(),
                axes: Some([[c, c, 0.0], [-c, c, 0.0], [0.0, 0.0, 1.0]]),
                conditions: [F, O, F, O, O, O],
            },
        ],
        vec![case("p", vec![nodal("B", [0.0, -1000.0, 0.0], [0.0; 3])])],
    );
    let result = solved(&model);
    let r = reaction(&result, 0, "B");
    // The roller reaction acts along (c, c, 0): its x and y parts are equal.
    close(r[0], r[1], 1e-9, 1e-9);
    let d = displacement(&result, 0, "B");
    close(c * d[0] + c * d[1], 0.0, 0.0, 1e-15);
    assert!(result.cases[0].equilibrium.passed);
}

#[test]
fn refusals_are_explicit_and_localized() {
    let base = || {
        input(
            vec![node("A", [0.0; 3]), node("B", [4.0, 0.0, 0.0])],
            vec![frame(
                "b",
                "A",
                "B",
                [0.0, 1.0, 0.0],
                props(1e-2, 1e-5, 1e-5, 1e-5),
            )],
            vec![fixed("A")],
            vec![case("p", vec![nodal("B", [0.0, -1.0, 0.0], [0.0; 3])])],
        )
    };
    let refused = |model: &AnalysisInput, code: &str| {
        let result = analyse(model);
        assert_eq!(result.status, AnalysisStatus::Refused, "{code}");
        assert!(result.cases.is_empty());
        assert!(!result.engineering_release);
        assert!(
            result.diagnostics.iter().any(|d| d.code == code),
            "{code}: {:#?}",
            result.diagnostics
        );
        result
    };
    for behavior in [
        MemberBehavior::TensionOnly,
        MemberBehavior::CompressionOnly,
        MemberBehavior::Cable {
            pretension_n: 1000.0,
        },
    ] {
        let mut m = base();
        m.members[0].behavior = behavior;
        let r = refused(&m, "nonlinear_member_requires_pru_026");
        assert!(r.diagnostics[0].message.contains("PRU-026"));
        assert_eq!(r.diagnostics[0].member.as_deref(), Some("b"));
    }
    let mut m = base();
    m.supports.push(support(
        "B",
        [
            O,
            SupportCondition::Unilateral {
                prevents_positive: false,
            },
            O,
            O,
            O,
            O,
        ],
    ));
    let r = refused(&m, "unilateral_requires_pru_026");
    assert_eq!(r.diagnostics[0].node.as_deref(), Some("B"));
    assert_eq!(r.diagnostics[0].dof.as_deref(), Some("uy"));
    let mut m = base();
    m.members[0].torsion = TorsionModel::RestrainedWarping;
    refused(&m, "restrained_warping_not_modelled");
    let mut m = base();
    m.members[0].local_y = [0.0, 0.8, 0.0];
    refused(&m, "invalid_local_axis");
    let mut m = base();
    m.load_cases[0]
        .loads
        .push(nodal("Z", [1.0, 0.0, 0.0], [0.0; 3]));
    refused(&m, "unknown_node");
    // A moment on a truss-only node cannot be resisted: refused, not dropped.
    let mut m = base();
    m.members[0] = truss("b", "A", "B", [0.0, 1.0, 0.0], 1e-3);
    m.supports = vec![pinned("A"), support("B", [O, F, F, O, O, O])];
    m.load_cases[0].loads = vec![nodal("B", [1.0, 0.0, 0.0], [0.0, 0.0, 5.0])];
    refused(&m, "load_on_inactive_dof");
}

#[test]
fn result_is_serializable_and_canonical_hash_is_stable() {
    let model = space_frame();
    let json = serde_json::to_string(&model).unwrap();
    let back: AnalysisInput = serde_json::from_str(&json).unwrap();
    assert_eq!(input_sha256(&back), input_sha256(&model));
    let result = solved(&model);
    let text = serde_json::to_string(&result).unwrap();
    let parsed: AnalysisResult = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed.input_sha256, result.input_sha256);
    let unknown = json.replacen("\"label\"", "\"extra\":1,\"label\"", 1);
    assert!(serde_json::from_str::<AnalysisInput>(&unknown).is_err());
}
