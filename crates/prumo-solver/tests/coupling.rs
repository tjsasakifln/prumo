//! PRU-024: multipoint constraints, rigid diaphragms and static condensation
//! checked against closed forms, hand-solved floor systems and an independent
//! Lagrange-multiplier solution (dense LU of nalgebra). Tolerances are fixed
//! here, before each comparison.
#![allow(clippy::needless_range_loop)]
mod common;
use common::*;
use nalgebra::{DMatrix, DVector, Matrix3, Vector3};
use prumo_solver::*;

/// Elementary linear cases without discretization error.
const REL: f64 = 1.0e-9;

fn close(a: f64, b: f64, rel: f64, abs: f64) {
    assert!(
        (a - b).abs() <= rel * a.abs().max(b.abs()) + abs,
        "{a:e} ≠ {b:e}"
    );
}

fn codes(result: &AnalysisResult, severity: Severity) -> Vec<String> {
    result
        .diagnostics
        .iter()
        .filter(|d| d.severity == severity)
        .map(|d| d.code.clone())
        .collect()
}

fn link(id: &str, master: &str, slave: &str) -> RigidLink {
    RigidLink {
        id: id.into(),
        master_node: master.into(),
        slave_node: slave.into(),
        coupled: [true; 6],
    }
}

// ---------------------------------------------------------------- link/offset

const L: f64 = 4.0;
const ECC: f64 = 0.5;
const P: f64 = 10.0e3;

fn beam_section() -> SectionProperties {
    props(4.0e-3, 2.0e-5, 3.0e-5, 1.5e-5)
}

/// Cantilever A–B along X; the load acts at C = B + (0, 0, e).
fn eccentric(kind: &str) -> AnalysisInput {
    let load = vec![case("p", vec![nodal("C", [P, 0.0, 0.0], [0.0; 3])])];
    match kind {
        "link" | "equation" => {
            let mut model = input(
                vec![
                    node("A", [0.0; 3]),
                    node("B", [L, 0.0, 0.0]),
                    node("C", [L, 0.0, ECC]),
                ],
                vec![frame("v", "A", "B", [0.0, 1.0, 0.0], beam_section())],
                vec![fixed("A")],
                load,
            );
            if kind == "link" {
                model.coupling.rigid_links.push(link("L1", "B", "C"));
            } else {
                let term = |node: &str, dof: usize, coefficient: f64| EquationTerm {
                    node: node.into(),
                    dof,
                    coefficient,
                };
                // u_C − u_B − θ_B × (0, 0, e) = 0, written by hand.
                let rows = vec![
                    vec![term("C", 0, 1.0), term("B", 0, -1.0), term("B", 4, -ECC)],
                    vec![term("C", 1, 1.0), term("B", 1, -1.0), term("B", 3, ECC)],
                    vec![term("C", 2, 1.0), term("B", 2, -1.0)],
                    vec![term("C", 3, 1.0), term("B", 3, -1.0)],
                    vec![term("C", 4, 1.0), term("B", 4, -1.0)],
                    vec![term("C", 5, 1.0), term("B", 5, -1.0)],
                ];
                for (k, terms) in rows.into_iter().enumerate() {
                    model.coupling.equations.push(LinearEquation {
                        id: format!("E{k}"),
                        terms,
                    });
                }
            }
            model
        }
        _ => {
            let mut member = frame("v", "A", "C", [0.0, 1.0, 0.0], beam_section());
            member.offsets_m = [[0.0; 3], [0.0, 0.0, -ECC]];
            input(
                vec![node("A", [0.0; 3]), node("C", [L, 0.0, ECC])],
                vec![member],
                vec![fixed("A")],
                load,
            )
        }
    }
}

#[test]
fn rigid_link_offset_and_equation_match_closed_form_with_invariant_energy() {
    let (area, iy) = (4.0e-3, 2.0e-5);
    // Closed form: N = P and the couple e·P about +y at the tip.
    let moment = ECC * P;
    let theta = moment * L / (E * iy);
    let ux_c = P * L / (E * area) + ECC * theta;
    let uz = -moment * L * L / (2.0 * E * iy);
    let energy = 0.5 * P * ux_c;
    let mut energies = Vec::new();
    for kind in ["link", "offset", "equation"] {
        let result = solved(&eccentric(kind));
        let d = displacement(&result, 0, "C");
        close(d[0], ux_c, REL, 0.0);
        close(d[2], uz, REL, 0.0);
        close(d[4], theta, REL, 0.0);
        let r = reaction(&result, 0, "A");
        close(r[0], -P, REL, 0.0);
        close(r[4], -moment, REL, 1e-9);
        assert_eq!(
            result.cases[0].reactions.len(),
            1,
            "{kind}: reação só no apoio"
        );
        let e = result.cases[0].strain_energy_j.unwrap();
        close(e, energy, REL, 0.0);
        energies.push(e);
        if kind != "offset" {
            // The constraint holds C against the load: −P on C, internal force.
            let forces = &result.cases[0].constraint_forces;
            let fx: f64 = forces.iter().map(|f| f.force_n[0]).sum();
            close(fx, -P, REL, 0.0);
            assert!(forces.iter().all(|f| f.node == "C"));
            assert!(
                codes(&result, Severity::Information).contains(&"constraints_applied".to_string())
            );
        }
    }
    close(energies[0], energies[1], 1e-12, 0.0);
    close(energies[0], energies[2], 1e-12, 0.0);
}

#[test]
fn chained_links_are_flattened_onto_the_final_master() {
    // C ← B ← A2: A2 is a stub node of the beam; equal to linking C directly.
    let mut chained = eccentric("link");
    chained.nodes.push(node("D", [L, 0.0, 2.0 * ECC]));
    chained.coupling.rigid_links.push(link("L2", "C", "D"));
    chained.load_cases = vec![case("p", vec![nodal("D", [P, 0.0, 0.0], [0.0; 3])])];
    let mut direct = eccentric("link");
    direct.nodes.push(node("D", [L, 0.0, 2.0 * ECC]));
    direct.coupling.rigid_links.push(link("L2", "B", "D"));
    direct.load_cases = chained.load_cases.clone();
    let (a, b) = (solved(&chained), solved(&direct));
    for n in ["B", "C", "D"] {
        let (x, y) = (displacement(&a, 0, n), displacement(&b, 0, n));
        for k in 0..6 {
            close(x[k], y[k], REL, 1e-18);
        }
    }
    let theta = 2.0 * ECC * P * L / (E * 2.0e-5);
    close(displacement(&a, 0, "D")[4], theta, REL, 0.0);
}

// ----------------------------------------------------------- torsion of floor

const H: f64 = 3.0;
/// Columns: (id, x, y, Iy, Iz, J). Asymmetric stiffness on purpose.
const COLUMNS: [(&str, f64, f64, f64, f64, f64); 4] = [
    ("1", 0.0, 0.0, 2.0e-5, 6.0e-5, 1.0e-5),
    ("2", 8.0, 0.0, 8.0e-5, 2.0e-5, 2.0e-5),
    ("3", 8.0, 6.0, 3.0e-5, 3.0e-5, 1.5e-5),
    ("4", 0.0, 6.0, 1.0e-5, 4.0e-5, 0.5e-5),
];
const MASS: [f64; 3] = [5.0, 2.0, H];
const FX: f64 = 40.0e3;
const FY: f64 = 100.0e3;

fn floor(master: &str, in_plane: Option<InPlaneProperties>) -> AnalysisInput {
    let mut nodes = vec![node("M", MASS)];
    let mut members = Vec::new();
    let mut supports = Vec::new();
    for (id, x, y, iy, iz, j) in COLUMNS {
        nodes.push(node(&format!("B{id}"), [x, y, 0.0]));
        nodes.push(node(&format!("T{id}"), [x, y, H]));
        // Local x = Z, local y = X, local z = Y: Iz bends along X, Iy along Y.
        members.push(frame(
            &format!("P{id}"),
            &format!("B{id}"),
            &format!("T{id}"),
            [1.0, 0.0, 0.0],
            props(1.0e-2, iy, iz, j),
        ));
        supports.push(fixed(&format!("B{id}")));
    }
    let mut model = input(
        nodes,
        members,
        supports,
        vec![case("vento", vec![nodal("M", [FX, FY, 0.0], [0.0; 3])])],
    );
    model.coupling.diaphragms.push(Diaphragm {
        id: "D1".into(),
        kind: DiaphragmKind::Rigid,
        master_node: master.into(),
        nodes: ["M", "T1", "T2", "T3", "T4"].map(String::from).to_vec(),
        mass_centre_m: Some(MASS),
        in_plane,
    });
    model
}

/// Hand solution about the mass centre O: columns as lateral springs
/// kx = 3·E·Iz/h³, ky = 3·E·Iy/h³ (cantilevers, free top rotation) and
/// torsional springs kt = G·J/h. Unknowns (u, v, θ) of O.
fn hand_floor() -> (Vector3<f64>, Matrix3<f64>, Vec<[f64; 3]>) {
    let mut k = Matrix3::zeros();
    let mut springs = Vec::new();
    for (_, x, y, iy, iz, j) in COLUMNS {
        let (kx, ky, kt) = (
            3.0 * E * iz / H.powi(3),
            3.0 * E * iy / H.powi(3),
            G * j / H,
        );
        let (dx, dy) = (x - MASS[0], y - MASS[1]);
        // ux_i = u − θ·dy, uy_i = v + θ·dx; virtual work gives the rows.
        k[(0, 0)] += kx;
        k[(0, 2)] -= kx * dy;
        k[(2, 0)] -= kx * dy;
        k[(1, 1)] += ky;
        k[(1, 2)] += ky * dx;
        k[(2, 1)] += ky * dx;
        k[(2, 2)] += kx * dy * dy + ky * dx * dx + kt;
        springs.push([kx, ky, kt]);
    }
    let solution = k.lu().solve(&Vector3::new(FX, FY, 0.0)).unwrap();
    (solution, k, springs)
}

#[test]
fn asymmetric_floor_torsion_matches_hand_solution_with_offset_mass_centre() {
    let result = solved(&floor("M", None));
    let (s, k, springs) = hand_floor();
    let (u, v, theta) = (s[0], s[1], s[2]);
    assert!(
        theta.abs() > 1e-5,
        "o caso precisa de torção relevante: {theta}"
    );
    let m = displacement(&result, 0, "M");
    close(m[0], u, REL, 0.0);
    close(m[1], v, REL, 0.0);
    close(m[5], theta, REL, 0.0);
    let (mut sum_x, mut sum_y) = (0.0, 0.0);
    for ((id, x, y, ..), [kx, ky, kt]) in COLUMNS.iter().zip(&springs) {
        let top = displacement(&result, 0, &format!("T{id}"));
        let (ux, uy) = (u - theta * (y - MASS[1]), v + theta * (x - MASS[0]));
        close(top[0], ux, REL, 0.0);
        close(top[1], uy, REL, 0.0);
        close(top[5], theta, REL, 0.0);
        let base = reaction(&result, 0, &format!("B{id}"));
        close(base[0], -kx * ux, REL, 1e-6);
        close(base[1], -ky * uy, REL, 1e-6);
        close(base[5], -kt * theta, REL, 1e-6);
        sum_x += base[0];
        sum_y += base[1];
    }
    close(sum_x, -FX, REL, 0.0);
    close(sum_y, -FY, REL, 0.0);
    // Diaphragm forces on the column tops add up to the applied load.
    let forces = &result.cases[0].constraint_forces;
    assert_eq!(forces.len(), 4);
    close(forces.iter().map(|f| f.force_n[0]).sum(), FX, REL, 0.0);
    close(forces.iter().map(|f| f.force_n[1]).sum(), FY, REL, 0.0);
    // Energy ½·Fᵀ·u of the hand system.
    close(
        result.cases[0].strain_energy_j.unwrap(),
        0.5 * (FX * u + FY * v),
        REL,
        0.0,
    );
    // Centres: rigidity centre = stiffness centroid (principal columns).
    let report = result.coupling.as_ref().unwrap();
    let d = &report.diaphragms[0];
    let kx_sum: f64 = springs.iter().map(|s| s[0]).sum();
    let ky_sum: f64 = springs.iter().map(|s| s[1]).sum();
    let x_cr: f64 = COLUMNS
        .iter()
        .zip(&springs)
        .map(|(c, s)| s[1] * c.1)
        .sum::<f64>()
        / ky_sum;
    let y_cr: f64 = COLUMNS
        .iter()
        .zip(&springs)
        .map(|(c, s)| s[0] * c.2)
        .sum::<f64>()
        / kx_sum;
    let cr = d.rigidity_centre_m.unwrap();
    close(cr[0], x_cr, REL, 1e-12);
    close(cr[1], y_cr, REL, 1e-12);
    let e = d.eccentricity_m.unwrap();
    close(e[0], MASS[0] - x_cr, REL, 1e-12);
    close(e[1], MASS[1] - y_cr, REL, 1e-12);
    assert_eq!(d.dependent_dofs, 12);
    assert_eq!(report.dependent_dofs, 12);
    // The criterion was not checked: warning and hypothesis are recorded.
    assert!(codes(&result, Severity::Warning).contains(&"rigid_diaphragm_unverified".to_string()));
    assert!(
        codes(&result, Severity::Information).contains(&"rigid_diaphragm_hypothesis".to_string())
    );
    // The mass-centre node has only ux, uy and rz in the model; it is said so.
    assert!(codes(&result, Severity::Information).contains(&"partially_active_dofs".to_string()));
    let _ = k;
}

fn slab(thickness: f64, openings: f64) -> InPlaneProperties {
    InPlaneProperties {
        thickness_m: thickness,
        elastic_modulus_pa: 25.0e9,
        shear_modulus_pa: 25.0e9 / 2.4,
        opening_ratio: openings,
        max_deformation_ratio: 0.1,
        max_opening_ratio: 0.3,
    }
}

#[test]
fn rigid_diaphragm_criterion_warns_when_in_plane_deformation_or_openings_are_relevant() {
    let (_, k, _) = hand_floor();
    let flexibility = k.try_inverse().unwrap();
    let ratio = |t: f64, span: f64, depth: f64, lateral: f64| {
        let (e, g) = (25.0e9, 25.0e9 / 2.4);
        let i = t * depth.powi(3) / 12.0;
        let a = 5.0 / 6.0 * t * depth;
        (5.0 * span.powi(3) / (384.0 * e * i) + span / (8.0 * g * a)) / lateral
    };
    // Thick slab: passes. Extents are Lx = 8 m, Ly = 6 m.
    let result = solved(&floor("M", Some(slab(0.12, 0.0))));
    let check = result.coupling.as_ref().unwrap().diaphragms[0]
        .in_plane_check
        .clone()
        .unwrap();
    close(
        check.deformation_ratio_x,
        ratio(0.12, 6.0, 8.0, flexibility[(0, 0)]),
        REL,
        0.0,
    );
    close(
        check.deformation_ratio_y,
        ratio(0.12, 8.0, 6.0, flexibility[(1, 1)]),
        REL,
        0.0,
    );
    assert!(check.passed);
    let warnings = codes(&result, Severity::Warning);
    assert!(
        !warnings.iter().any(|c| c.starts_with("rigid_diaphragm")),
        "{warnings:?}"
    );
    // Thin slab: the rigid hypothesis hides relevant deformation.
    let result = solved(&floor("M", Some(slab(1.0e-4, 0.0))));
    assert!(
        codes(&result, Severity::Warning)
            .contains(&"rigid_diaphragm_deformation_relevant".to_string())
    );
    assert!(
        !result.coupling.unwrap().diaphragms[0]
            .in_plane_check
            .as_ref()
            .unwrap()
            .passed
    );
    // Large openings.
    let result = solved(&floor("M", Some(slab(0.12, 0.4))));
    assert!(
        codes(&result, Severity::Warning).contains(&"rigid_diaphragm_large_openings".to_string())
    );
}

#[test]
fn semirigid_without_shells_is_refused_and_flexible_adds_no_constraint() {
    let mut model = floor("M", Some(slab(0.12, 0.0)));
    model.coupling.diaphragms[0].kind = DiaphragmKind::SemiRigid;
    let result = analyse(&model);
    assert_eq!(result.status, AnalysisStatus::Refused);
    assert!(result.cases.is_empty());
    let d = result
        .diagnostics
        .iter()
        .find(|d| d.code == "semirigid_diaphragm_requires_shells")
        .unwrap();
    assert_eq!(d.constraint.as_deref(), Some("D1"));
    // Flexible: no relation, so the mass-centre node carries a load without
    // stiffness and the analysis is refused instead of inventing a path.
    let mut model = floor("M", None);
    model.coupling.diaphragms[0].kind = DiaphragmKind::Flexible;
    let result = analyse(&model);
    assert_eq!(result.status, AnalysisStatus::Refused);
    assert!(codes(&result, Severity::Error).contains(&"load_on_inactive_dof".to_string()));
    // With the load on a column top, the flexible floor is four free cantilevers.
    model.load_cases = vec![case("vento", vec![nodal("T1", [FX, 0.0, 0.0], [0.0; 3])])];
    let result = solved(&model);
    let kx = 3.0 * E * COLUMNS[0].4 / H.powi(3);
    close(displacement(&result, 0, "T1")[0], FX / kx, REL, 0.0);
    close(displacement(&result, 0, "T2")[0], 0.0, 0.0, 1e-15);
    assert!(
        codes(&result, Severity::Information)
            .contains(&"flexible_diaphragm_hypothesis".to_string())
    );
    // One column top moves alone: far from a rigid motion, and reported.
    let distortion = &result.coupling.as_ref().unwrap().diaphragms[0].in_plane_distortion[0];
    assert!(distortion.ratio > 0.1, "{distortion:?}");
    assert!(
        codes(&result, Severity::Warning)
            .contains(&"rigid_hypothesis_would_hide_deformation".to_string())
    );
}

#[test]
fn rigid_diaphragm_matches_independent_lagrange_multiplier_solution() {
    // Master = top of column 1 (has elements); load at the top of column 3.
    let mut constrained = floor("T1", None);
    constrained.nodes.retain(|n| n.id != "M");
    constrained.coupling.diaphragms[0]
        .nodes
        .retain(|n| n != "M");
    constrained.coupling.diaphragms[0].mass_centre_m = None;
    let load = [FX, FY, 0.0, 0.0, 0.0, 30.0e3];
    constrained.load_cases = vec![case(
        "c",
        vec![nodal(
            "T3",
            [load[0], load[1], load[2]],
            [load[3], load[4], load[5]],
        )],
    )];
    // Perimeter beams join the tops: their in-plane terms couple dependent
    // degrees of the same master and must cancel exactly in Tᵀ·K·T.
    for (id, a, b) in [
        ("V12", "T1", "T2"),
        ("V23", "T2", "T3"),
        ("V34", "T3", "T4"),
        ("V41", "T4", "T1"),
    ] {
        constrained.members.push(frame(
            id,
            a,
            b,
            [0.0, 0.0, 1.0],
            props(1.0e-2, 4.0e-5, 1.0e-5, 1.0e-5),
        ));
    }
    let result = solved(&constrained);
    // Unconstrained free system captured from the same columns and beams.
    let mut free = constrained.clone();
    free.coupling = Coupling::default();
    let (_, system) = analyse_capturing(&free);
    let system = system.unwrap();
    let n = system.equations.len();
    let index = |node: &str, dof: usize| {
        system
            .equations
            .iter()
            .position(|(l, d)| l == node && *d == dof)
            .unwrap()
    };
    // Constraint rows written here: u_i − u_1 + θ_1·(y_i − y_1) = 0, etc.
    let position = |id: &str| {
        COLUMNS
            .iter()
            .find(|c| c.0 == id)
            .map(|c| (c.1, c.2))
            .unwrap()
    };
    let (x1, y1) = position("1");
    type Row = (String, usize, Vec<(usize, f64)>);
    let mut rows: Vec<Row> = Vec::new();
    for id in ["2", "3", "4"] {
        let (x, y) = position(id);
        let top = format!("T{id}");
        rows.push((
            top.clone(),
            0,
            vec![
                (index(&top, 0), 1.0),
                (index("T1", 0), -1.0),
                (index("T1", 5), y - y1),
            ],
        ));
        rows.push((
            top.clone(),
            1,
            vec![
                (index(&top, 1), 1.0),
                (index("T1", 1), -1.0),
                (index("T1", 5), -(x - x1)),
            ],
        ));
        rows.push((
            top.clone(),
            5,
            vec![(index(&top, 5), 1.0), (index("T1", 5), -1.0)],
        ));
    }
    let m = rows.len();
    let mut kkt = DMatrix::zeros(n + m, n + m);
    for r in 0..n {
        for c in 0..n {
            kkt[(r, c)] = system.matrix[r][c];
        }
    }
    let mut rhs = DVector::zeros(n + m);
    for dof in 0..6 {
        rhs[index("T3", dof)] = load[dof];
    }
    for (k, (_, _, terms)) in rows.iter().enumerate() {
        for (c, value) in terms {
            kkt[(n + k, *c)] = *value;
            kkt[(*c, n + k)] = *value;
        }
    }
    let x = kkt.lu().solve(&rhs).unwrap();
    for (label, dof) in &system.equations {
        let d = displacement(&result, 0, label);
        close(d[*dof], x[index(label, *dof)], REL, 1e-15);
    }
    // r = K·u − F = −Cᵀ·λ at the dependent degree (coefficient +1).
    for (k, (node, dof, _)) in rows.iter().enumerate() {
        let force = result.cases[0]
            .constraint_forces
            .iter()
            .find(|f| &f.node == node)
            .unwrap();
        let value = if *dof < 3 {
            force.force_n[*dof]
        } else {
            force.moment_nm[dof - 3]
        };
        close(value, -x[n + k], REL, 1e-6);
    }
}

// ------------------------------------------------------------- condensation

fn three_span_cantilever(condense: Option<Vec<Substructure>>) -> AnalysisInput {
    let section = props(4.0e-3, 2.0e-5, 3.0e-5, 1.5e-5);
    let mut model = input(
        vec![
            node("A", [0.0; 3]),
            node("B", [1.0, 0.0, 0.0]),
            node("C", [2.0, 0.0, 0.0]),
            node("D", [3.0, 0.0, 0.0]),
        ],
        vec![
            frame("ab", "A", "B", [0.0, 1.0, 0.0], section),
            frame("bc", "B", "C", [0.0, 1.0, 0.0], section),
            frame("cd", "C", "D", [0.0, 1.0, 0.0], section),
        ],
        vec![fixed("A")],
        vec![
            case("p", vec![nodal("D", [0.0, 0.0, -P], [0.0; 3])]),
            case(
                "q",
                vec![nodal("C", [2.0e3, 3.0e3, 0.0], [500.0, 0.0, 0.0])],
            ),
        ],
    );
    if let Some(substructures) = condense {
        model.coupling.substructures = substructures;
    }
    model
}

fn sub(id: &str, nodes: &[&str]) -> Substructure {
    Substructure {
        id: id.into(),
        internal_nodes: nodes.iter().map(|n| (*n).to_owned()).collect(),
    }
}

#[test]
fn condensed_model_matches_full_model_and_closed_form() {
    let full = solved(&three_span_cantilever(None));
    let condensed = solved(&three_span_cantilever(Some(vec![sub("S", &["B", "C"])])));
    // Closed form for the tip load: δ = P·L³/(3·E·Iy), energy ½·P·δ.
    let delta = P * 27.0 / (3.0 * E * 2.0e-5);
    close(displacement(&condensed, 0, "D")[2], -delta, REL, 0.0);
    for (case, (a, b)) in full.cases.iter().zip(&condensed.cases).enumerate() {
        for n in ["B", "C", "D"] {
            let (x, y) = (
                displacement(&full, case, n),
                displacement(&condensed, case, n),
            );
            for k in 0..6 {
                close(x[k], y[k], 1e-10, 1e-18);
            }
        }
        let (ra, rb) = (reaction(&full, case, "A"), reaction(&condensed, case, "A"));
        for k in 0..6 {
            close(ra[k], rb[k], 1e-10, 1e-9);
        }
        for (ma, mb) in a.members.iter().zip(&b.members) {
            for (sa, sb) in ma.stations.iter().zip(&mb.stations) {
                for (va, vb) in [
                    (sa.n_n, sb.n_n),
                    (sa.vy_n, sb.vy_n),
                    (sa.vz_n, sb.vz_n),
                    (sa.t_nm, sb.t_nm),
                    (sa.my_nm, sb.my_nm),
                    (sa.mz_nm, sb.mz_nm),
                ] {
                    close(va, vb, 1e-10, 1e-8);
                }
            }
        }
        let energy = a.strain_energy_j.unwrap();
        close(b.strain_energy_j.unwrap(), energy, 1e-12, 0.0);
        // Work computed only from condensed quantities equals the full energy.
        close(b.condensed_work_j.unwrap(), energy, 1e-10, 0.0);
        assert!(a.condensed_work_j.is_none());
    }
    close(
        full.cases[0].strain_energy_j.unwrap(),
        0.5 * P * delta,
        REL,
        0.0,
    );
    let report = condensed.coupling.unwrap();
    assert_eq!(report.retained_equations, Some(6));
    let s = &report.substructures[0];
    assert_eq!(s.internal_equations, 12);
    assert_eq!(s.boundary.len(), 6);
    assert!(s.boundary.iter().all(|b| b.node == "D"));
}

#[test]
fn several_condensed_subsystems_and_coupled_partition() {
    let full = solved(&three_span_cantilever(None));
    // B and D condensed separately, C retained: same answer.
    let split = solved(&three_span_cantilever(Some(vec![
        sub("S1", &["B"]),
        sub("S2", &["D"]),
    ])));
    for case in 0..2 {
        for n in ["B", "C", "D"] {
            let (x, y) = (displacement(&full, case, n), displacement(&split, case, n));
            for k in 0..6 {
                close(x[k], y[k], 1e-10, 1e-18);
            }
        }
    }
    // B and C are joined by a bar: two subsystems cannot share stiffness.
    let result = analyse(&three_span_cantilever(Some(vec![
        sub("S1", &["B"]),
        sub("S2", &["C"]),
    ])));
    assert_eq!(result.status, AnalysisStatus::Refused);
    let d = result
        .diagnostics
        .iter()
        .find(|d| d.code == "substructures_coupled")
        .unwrap();
    assert!(d.node.is_some() && d.constraint.is_some(), "{d:?}");
    assert!(result.cases.is_empty());
    // Overlap and unknown nodes are refused by validation.
    let result = analyse(&three_span_cantilever(Some(vec![
        sub("S1", &["B"]),
        sub("S2", &["B", "X"]),
    ])));
    let errors = codes(&result, Severity::Error);
    assert!(
        errors.contains(&"node_in_two_substructures".to_string()),
        "{errors:?}"
    );
    assert!(errors.contains(&"unknown_node".to_string()));
}

// ------------------------------------------------------- conflicts, redundancy

fn refused_with(model: &AnalysisInput, code: &str) -> Diagnostic {
    let result = analyse(model);
    assert_eq!(
        result.status,
        AnalysisStatus::Refused,
        "{:#?}",
        result.diagnostics
    );
    assert!(result.cases.is_empty());
    result
        .diagnostics
        .iter()
        .find(|d| d.code == code)
        .unwrap_or_else(|| panic!("{code}: {:#?}", result.diagnostics))
        .clone()
}

#[test]
fn conflicting_redundant_and_circular_constraints_are_located_before_solving() {
    // Slave of two masters with different relations.
    let mut model = eccentric("link");
    model.coupling.rigid_links.push(link("L2", "A", "C"));
    let d = refused_with(&model, "conflicting_constraints");
    assert_eq!(d.node.as_deref(), Some("C"));
    assert!(d.dof.is_some());
    assert_eq!(d.constraint.as_deref(), Some("L2"));
    assert!(d.message.contains("L1") && d.message.contains("L2"));
    // The same link twice: redundant, refused (never silently dropped).
    let mut model = eccentric("link");
    model.coupling.rigid_links.push(link("L1bis", "B", "C"));
    let d = refused_with(&model, "redundant_constraint");
    assert_eq!(d.node.as_deref(), Some("C"));
    assert_eq!(d.constraint.as_deref(), Some("L1bis"));
    // A link and a diaphragm claiming the same degree.
    let mut model = floor("M", None);
    model.coupling.rigid_links.push(RigidLink {
        id: "LX".into(),
        master_node: "T1".into(),
        slave_node: "T2".into(),
        coupled: [true, false, false, false, false, false],
    });
    let d = refused_with(&model, "conflicting_constraints");
    assert_eq!(d.node.as_deref(), Some("T2"));
    assert_eq!(d.dof.as_deref(), Some("ux"));
    // Cycle C → B → C.
    let mut model = eccentric("link");
    model.coupling.rigid_links.push(RigidLink {
        id: "L3".into(),
        master_node: "C".into(),
        slave_node: "B".into(),
        coupled: [false, false, true, false, false, false],
    });
    let d = refused_with(&model, "constraint_cycle");
    assert!(d.message.contains("circular"), "{}", d.message);
    // Equation whose dependent degree refers to itself (linearly dependent).
    let mut model = eccentric("equation");
    model.coupling.equations.push(LinearEquation {
        id: "E9".into(),
        terms: vec![
            EquationTerm {
                node: "B".into(),
                dof: 1,
                coefficient: 1.0,
            },
            EquationTerm {
                node: "C".into(),
                dof: 1,
                coefficient: -1.0,
            },
        ],
    });
    refused_with(&model, "constraint_cycle");
    // Dependent degree fixed by a support.
    let mut model = eccentric("link");
    model.supports.push(support("C", [O, O, F, O, O, O]));
    let d = refused_with(&model, "constraint_conflicts_with_support");
    assert_eq!(
        (d.node.as_deref(), d.dof.as_deref()),
        (Some("C"), Some("uz"))
    );
    // Dependent node with rotated support axes.
    let mut model = eccentric("link");
    let mut rotated = support(
        "C",
        [
            O,
            O,
            O,
            O,
            O,
            SupportCondition::Spring { stiffness_si: 1e3 },
        ],
    );
    rotated.axes = Some([[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]]);
    model.supports.push(rotated);
    refused_with(&model, "constraint_on_rotated_support");
    // Invalid equations and links are refused by validation.
    let mut model = eccentric("link");
    model.coupling.equations.push(LinearEquation {
        id: "E0".into(),
        terms: vec![
            EquationTerm {
                node: "B".into(),
                dof: 2,
                coefficient: 0.0,
            },
            EquationTerm {
                node: "A".into(),
                dof: 2,
                coefficient: 1.0,
            },
        ],
    });
    model.coupling.rigid_links.push(link("L1", "C", "C"));
    let result = analyse(&model);
    let errors = codes(&result, Severity::Error);
    for code in ["invalid_equation", "duplicate_constraint", "link_to_itself"] {
        assert!(errors.contains(&code.to_string()), "{code}: {errors:?}");
    }
}

fn equation(id: &str, terms: &[(&str, usize, f64)]) -> LinearEquation {
    LinearEquation {
        id: id.into(),
        terms: terms
            .iter()
            .map(|(node, dof, coefficient)| EquationTerm {
                node: (*node).into(),
                dof: *dof,
                coefficient: *coefficient,
            })
            .collect(),
    }
}

/// Review M1: relations that a rigid motion does not satisfy strain or
/// restrain the structure without load. They must be refused before the
/// solve, with constraint, node and degree, never after it as an equilibrium
/// failure, and never solved silently.
#[test]
fn relations_that_violate_rigid_motion_are_refused_before_solving() {
    let floor_without_diaphragm = || {
        let mut model = floor("M", None);
        model.coupling.diaphragms.clear();
        model
    };
    // Rigid diaphragm with nodes at z = 3 m and z = 6 m.
    let mut model = floor("M", None);
    model
        .nodes
        .iter_mut()
        .find(|n| n.id == "T3")
        .unwrap()
        .position_m[2] = 2.0 * H;
    let d = refused_with(&model, "diaphragm_not_horizontal");
    assert_eq!(
        (d.constraint.as_deref(), d.node.as_deref()),
        (Some("D1"), Some("T3"))
    );
    assert!(d.message.contains("plano horizontal"), "{}", d.message);
    // Inclined floor: z grows with x (slope 5 %).
    let mut model = floor("M", None);
    for n in &mut model.nodes {
        if n.id.starts_with('T') || n.id == "M" {
            n.position_m[2] = H + 0.05 * n.position_m[0];
        }
    }
    let d = refused_with(&model, "diaphragm_not_horizontal");
    assert_eq!(d.constraint.as_deref(), Some("D1"));
    // A semi-rigid floor out of the XY plane is refused by the same check.
    let mut model = floor("M", None);
    model.coupling.diaphragms[0].kind = DiaphragmKind::SemiRigid;
    model
        .nodes
        .iter_mut()
        .find(|n| n.id == "T2")
        .unwrap()
        .position_m[2] = 2.0 * H;
    let result = analyse(&model);
    assert!(
        codes(&result, Severity::Error).contains(&"diaphragm_not_horizontal".to_string()),
        "{:#?}",
        result.diagnostics
    );
    // ux_T4 = ux_T1 with T4 6 m away in y: a rotation about Z breaks it.
    let mut model = floor_without_diaphragm();
    model
        .coupling
        .equations
        .push(equation("EQ", &[("T4", 0, 1.0), ("T1", 0, -1.0)]));
    let d = refused_with(&model, "constraint_not_rigid");
    assert_eq!(
        (d.constraint.as_deref(), d.node.as_deref(), d.dof.as_deref()),
        (Some("EQ"), Some("T4"), Some("ux"))
    );
    assert!(d.message.contains("rotação em torno de Z"), "{}", d.message);
    // Lever uy_T2 = 2·uy_T1: not even a translation is reproduced.
    let mut model = floor_without_diaphragm();
    model
        .coupling
        .equations
        .push(equation("ALAVANCA", &[("T2", 1, 1.0), ("T1", 1, -2.0)]));
    let d = refused_with(&model, "constraint_not_rigid");
    assert_eq!(
        (d.constraint.as_deref(), d.node.as_deref(), d.dof.as_deref()),
        (Some("ALAVANCA"), Some("T2"), Some("uy"))
    );
    assert!(d.message.contains("translação em Y"), "{}", d.message);
    // Coincident link B → C plus D.ux = C.ux − B.ux: flattened, D.ux = 0, a
    // hidden support. It used to be solved without any warning.
    let mut model = input(
        vec![
            node("A", [0.0; 3]),
            node("B", [L, 0.0, 0.0]),
            node("C", [L, 0.0, 0.0]),
            node("D", [2.0 * L, 0.0, 0.0]),
        ],
        vec![
            frame("v1", "A", "B", [0.0, 1.0, 0.0], beam_section()),
            frame("v2", "C", "D", [0.0, 1.0, 0.0], beam_section()),
        ],
        vec![fixed("A")],
        vec![case("p", vec![nodal("D", [P, 0.0, 0.0], [0.0; 3])])],
    );
    model.coupling.rigid_links.push(link("L1", "B", "C"));
    model.coupling.equations.push(equation(
        "E",
        &[("D", 0, 1.0), ("C", 0, -1.0), ("B", 0, 1.0)],
    ));
    let d = refused_with(&model, "implicit_restraint");
    assert_eq!(
        (d.constraint.as_deref(), d.node.as_deref(), d.dof.as_deref()),
        (Some("E"), Some("D"), Some("ux"))
    );
    // The same model without the equation is accepted: the check does not
    // refuse legitimate rigid links.
    model.coupling.equations.clear();
    assert_eq!(analyse(&model).status, AnalysisStatus::Solved);
}

/// Star: an internal hub X tied by `n` bars to pinned nodes B_i, whose free
/// rotations form a boundary of 3·n equations around the condensed hub.
fn star(n: usize) -> AnalysisInput {
    let mut nodes = vec![node("X", [0.0, 0.0, 1.0])];
    let mut members = Vec::new();
    let mut supports = Vec::new();
    for i in 0..n {
        let angle = 2.0 * std::f64::consts::PI * i as f64 / n as f64;
        let (s, c) = angle.sin_cos();
        nodes.push(node(&format!("B{i}"), [5.0 * c, 5.0 * s, 0.0]));
        members.push(frame(
            &format!("V{i}"),
            "X",
            &format!("B{i}"),
            [-s, c, 0.0],
            beam_section(),
        ));
        supports.push(pinned(&format!("B{i}")));
    }
    let mut model = input(
        nodes,
        members,
        supports,
        vec![case("p", vec![nodal("X", [P, 0.0, -P], [0.0; 3])])],
    );
    model.coupling.substructures.push(sub("S", &["X"]));
    model
}

/// Review M3: the dense Schur block of a large boundary (b²/2 terms) enters
/// the memory estimate before anything is allocated. The former estimate
/// (|internal|·(b + 1)·16 bytes) accepted this case and the condensation
/// would then exceed the limit silently.
#[test]
fn large_condensation_boundary_is_refused_before_allocating() {
    let n = 200;
    let limit = 4_000_000;
    let boundary = 3 * n as u64;
    assert!(
        6 * (boundary + 1) * 16 < limit,
        "the former estimate passed"
    );
    let mut model = star(n);
    model.settings.max_memory_bytes = limit;
    let result = analyse(&model);
    assert_eq!(
        result.status,
        AnalysisStatus::LimitExceeded,
        "{:#?}",
        result.diagnostics
    );
    let d = result
        .diagnostics
        .iter()
        .find(|d| d.code == "memory_limit_exceeded")
        .unwrap();
    assert!(d.message.contains("Schur"), "{}", d.message);
    assert!(result.cases.is_empty());
    // A smaller star with the same limit is condensed and matches the full
    // model (same displacements of the hub).
    let mut small = star(12);
    small.settings.max_memory_bytes = limit;
    let condensed = analyse(&small);
    assert_eq!(
        condensed.status,
        AnalysisStatus::Solved,
        "{:#?}",
        condensed.diagnostics
    );
    small.coupling.substructures.clear();
    let full = analyse(&small);
    let hub = |r: &AnalysisResult| displacement(r, 0, "X");
    for k in 0..6 {
        close(hub(&condensed)[k], hub(&full)[k], 1.0e-8, 1.0e-15);
    }
}

/// Low-severity review item: K* = Tᵀ·K·T is estimated before it is
/// assembled, so the refusal names the transformed matrix.
#[test]
fn transformed_matrix_is_estimated_before_assembly() {
    let mut model = floor("M", None);
    model.settings.max_memory_bytes = 1_000;
    let result = analyse(&model);
    assert_eq!(result.status, AnalysisStatus::LimitExceeded);
    let d = result
        .diagnostics
        .iter()
        .find(|d| d.code == "memory_limit_exceeded")
        .unwrap();
    assert!(d.message.contains("K* = Tᵀ·K·T"), "{}", d.message);
    assert!(result.dofs.estimated_memory_bytes > 1_000);
}

#[test]
fn inputs_without_coupling_keep_their_serialization() {
    let model = three_span_cantilever(None);
    let text = serde_json::to_string(&model).unwrap();
    assert!(!text.contains("coupling"));
    let back: AnalysisInput = serde_json::from_str(&text).unwrap();
    assert_eq!(back, model);
    let result = solved(&model);
    let text = serde_json::to_string(&result).unwrap();
    assert!(!text.contains("\"coupling\"") && !text.contains("constraint_forces"));
}
