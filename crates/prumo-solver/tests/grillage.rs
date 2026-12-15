//! PRU-022: grillage generator. Force closure, mass closure and independent
//! comparison of the equivalent stiffness (plate theory, written by hand).
#![allow(clippy::needless_range_loop)]
mod common;
use common::close;
use prumo_solver::grillage::{EdgeSupport, GrillageSpec, generate};
use prumo_solver::*;

fn spec(edge: EdgeSupport, nx: u32, ny: u32) -> GrillageSpec {
    GrillageSpec {
        id_prefix: "laje".into(),
        origin_m: [1.0, 2.0, 3.0],
        span_x_m: 6.0,
        span_y_m: 6.0,
        divisions_x: nx,
        divisions_y: ny,
        thickness_m: 0.15,
        elastic_modulus_pa: 30.0e9,
        poisson_ratio: 0.2,
        density_kg_per_m3: 2_500.0,
        formulation: Formulation::EulerBernoulli,
        edge_support: edge,
    }
}

fn model(spec: &GrillageSpec, pressure: f64) -> AnalysisInput {
    let g = generate(spec).unwrap();
    AnalysisInput {
        nonlinear: None,
        schema_version: SCHEMA_VERSION,
        units: UNITS.into(),
        label: "grelha".into(),
        nodes: g.nodes,
        members: g.members,
        supports: g.supports,
        load_cases: vec![LoadCase {
            id: "q".into(),
            loads: spec.uniform_pressure(pressure),
        }],
        settings: SolverSettings::default(),
        coupling: Default::default(),
        shells: Vec::new(),
    }
}

fn uz(result: &AnalysisResult, node: &str) -> f64 {
    result.cases[0]
        .displacements
        .iter()
        .find(|d| d.node == node)
        .unwrap()
        .translation_m
        .unwrap()[2]
}

#[test]
fn equivalent_strip_properties_match_plate_rigidity() {
    let s = spec(EdgeSupport::SimplySupportedAll, 4, 3);
    let g = generate(&s).unwrap();
    let (e, nu, t) = (30.0e9, 0.2, 0.15);
    let d = e * t * t * t / (12.0 * (1.0 - nu * nu));
    close(g.plate_rigidity_nm, d, 1e-14, 0.0);
    let interior = g.members.iter().find(|m| m.id == "laje-x0-1").unwrap();
    let edge = g.members.iter().find(|m| m.id == "laje-x0-0").unwrap();
    let SectionDefinition::Constant { properties: p } = interior.section else {
        panic!()
    };
    let b = 6.0 / 3.0;
    // E·I = D·b and G·J = D·b (twisting term 2D of the plate equation), computed
    // independently from plate theory with G = E/(2(1+ν)).
    close(e * p.iz_m4, d * b, 1e-13, 0.0);
    close(e / (2.0 * (1.0 + nu)) * p.torsion_j_m4, d * b, 1e-13, 0.0);
    let SectionDefinition::Constant { properties: q } = edge.section else {
        panic!()
    };
    close(q.iz_m4, p.iz_m4 / 2.0, 1e-14, 0.0);
    assert_eq!(g.nodes.len(), 5 * 4);
    assert_eq!(g.members.len(), 4 * 4 + 5 * 3);
    // Mass closure: Σ m = ρ t Lx Ly.
    let total: f64 = g.masses.iter().map(|m| m.mass_kg).sum();
    close(total, 2_500.0 * t * 36.0, 1e-13, 0.0);
    let mut thick = s.clone();
    thick.thickness_m = 1.0;
    assert!(generate(&thick).is_err());
}

#[test]
fn regular_grillage_closes_forces_and_moments() {
    let s = spec(EdgeSupport::SimplySupportedAll, 8, 6);
    let q = 5_000.0;
    let result = analyse(&model(&s, q));
    assert_eq!(
        result.status,
        AnalysisStatus::Solved,
        "{:#?}",
        result.diagnostics
    );
    let eq = &result.cases[0].equilibrium;
    assert!(eq.passed);
    close(eq.applied_force_n[2], -q * 36.0, 1e-12, 0.0);
    close(eq.reaction_force_n[2], q * 36.0, 1e-9, 0.0);
    // Moment of the reactions about the slab centre (4, 5, 3) vanishes by symmetry.
    let mut mx = 0.0;
    let mut my = 0.0;
    for r in &result.cases[0].reactions {
        let n = result.cases[0]
            .displacements
            .iter()
            .position(|d| d.node == r.node)
            .unwrap();
        let p = model(&s, q).nodes[n].position_m;
        mx += (p[1] - 5.0) * r.force_n[2];
        my += -(p[0] - 4.0) * r.force_n[2];
    }
    close(mx, 0.0, 0.0, 1e-7 * q * 36.0);
    close(my, 0.0, 0.0, 1e-7 * q * 36.0);
    // Symmetric deflection at symmetric nodes.
    close(
        uz(&result, "laje-n2-1"),
        uz(&result, "laje-n6-5"),
        1e-9,
        0.0,
    );
    // Euler-Bernoulli strips are justified explicitly (grid spacing below L/h).
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "euler_bernoulli_justified")
    );
}

/// One-way slab (two opposite edges supported): every strip deflects alike, so
/// the strip bending stiffness alone governs. Independent references: exact
/// panel-point superposition for a beam with E·I = D·b (Roark), and the
/// continuous cylindrical-bending value 5qL⁴/(384 D).
#[test]
fn one_way_slab_matches_cylindrical_bending_of_the_plate() {
    let nx = 20;
    let s = GrillageSpec {
        span_y_m: 3.0,
        ..spec(EdgeSupport::SimplySupportedXEdges, nx, 4)
    };
    let q = 4_000.0;
    let result = analyse(&model(&s, q));
    assert_eq!(
        result.status,
        AnalysisStatus::Solved,
        "{:#?}",
        result.diagnostics
    );
    let d = generate(&s).unwrap().plate_rigidity_nm;
    let l = 6.0;
    let dx = l / nx as f64;
    // Per unit width: interior panel loads q·dx at x_k; midspan deflection by
    // superposition δ(L/2) = Σ P b x (L² − b² − x²)/(6 D L) with x = L/2, b = min(xk, L − xk).
    let x = l / 2.0;
    let mut discrete = 0.0;
    for k in 1..nx {
        let xk = dx * k as f64;
        let (a_load, b_load) = (xk, l - xk);
        let (near, far) = if a_load <= x {
            (a_load, b_load)
        } else {
            (b_load, a_load)
        };
        let _ = far;
        let p = q * dx;
        // Deflection at x of a SS beam under P at distance `near` from the closer support.
        let b = near;
        discrete += p * b * x * (l * l - b * b - x * x) / (6.0 * d * l);
    }
    for j in 0..=4 {
        let w = -uz(&result, &s.node_id(nx / 2, j));
        close(w, discrete, 1e-9, 0.0);
        close(w, 5.0 * q * l.powi(4) / (384.0 * d), 2.0e-3, 0.0);
    }
}

/// Simply supported square plate: Navier double series (written here) against
/// the grillage. The grillage is an approximation; the tolerance below was set
/// before the comparison from the published accuracy of isotropic grillages
/// (a few per cent for fine meshes).
#[test]
fn square_simply_supported_plate_against_navier_series() {
    let s = spec(EdgeSupport::SimplySupportedAll, 16, 16);
    let q = 10_000.0;
    let result = analyse(&model(&s, q));
    assert_eq!(
        result.status,
        AnalysisStatus::Solved,
        "{:#?}",
        result.diagnostics
    );
    let d = generate(&s).unwrap().plate_rigidity_nm;
    let a = 6.0;
    let mut navier = 0.0;
    for m in (1..200).step_by(2) {
        for n in (1..200).step_by(2) {
            let (mf, nf) = (m as f64, n as f64);
            let sign =
                (mf * std::f64::consts::FRAC_PI_2).sin() * (nf * std::f64::consts::FRAC_PI_2).sin();
            navier += sign / (mf * nf * (mf * mf / (a * a) + nf * nf / (a * a)).powi(2));
        }
    }
    navier *= 16.0 * q / (std::f64::consts::PI.powi(6) * d);
    // Classical coefficient 0.00406 q a⁴ / D (Timoshenko & Woinowsky-Krieger, table 8).
    close(navier, 0.00406 * q * a.powi(4) / d, 2e-3, 0.0);
    let w = -uz(&result, &s.node_id(8, 8));
    eprintln!(
        "grelha 16×16: w = {w:.6e} m; Navier = {navier:.6e} m; desvio {:.3} %",
        100.0 * (w / navier - 1.0)
    );
    close(w, navier, 0.05, 0.0);
}
