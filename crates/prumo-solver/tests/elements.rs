//! PRU-022: bar formulations against closed-form beam theory written by hand.
//! Tolerances are fixed per test before the comparison.
#![allow(clippy::needless_range_loop)]
mod common;
use common::*;
use prumo_solver::*;

const REL: f64 = 1.0e-9;
const X: [f64; 3] = [1.0, 0.0, 0.0];
const Y: [f64; 3] = [0.0, 1.0, 0.0];
const Z: [f64; 3] = [0.0, 0.0, 1.0];

fn distributed(member: &str, frame: LoadFrame, w0: [f64; 3], w1: [f64; 3]) -> Load {
    Load::Distributed {
        member: member.into(),
        frame,
        start_n_per_m: w0,
        end_n_per_m: w1,
    }
}

fn station_at(m: &MemberResult, x: f64) -> &StationForces {
    m.stations
        .iter()
        .min_by(|a, b| (a.x_m - x).abs().total_cmp(&(b.x_m - x).abs()))
        .unwrap()
}

/// Pin at A (with torsional restraint) and roller at B: statically determinate in bending.
fn simple_supports(a: &str, b: &str) -> Vec<Support> {
    vec![
        support(a, [F, F, F, F, O, O]),
        support(b, [O, F, F, O, O, O]),
    ]
}

#[test]
fn simply_supported_uniform_load_deflection_and_moment() {
    let (l, q, iz) = (6.0, 12_000.0, 3.0e-5);
    let section = props(5e-3, 1e-5, iz, 1e-5);
    let model = input(
        vec![
            node("A", [0.0; 3]),
            node("M", [l / 2.0, 0.0, 0.0]),
            node("B", [l, 0.0, 0.0]),
        ],
        vec![
            frame("a", "A", "M", Y, section),
            frame("b", "M", "B", Y, section),
        ],
        simple_supports("A", "B"),
        vec![case(
            "q",
            vec![
                distributed("a", LoadFrame::Local, [0.0, -q, 0.0], [0.0, -q, 0.0]),
                distributed("b", LoadFrame::Global, [0.0, -q, 0.0], [0.0, -q, 0.0]),
            ],
        )],
    );
    let result = solved(&model);
    close(
        displacement(&result, 0, "M")[1],
        -5.0 * q * l.powi(4) / (384.0 * E * iz),
        REL,
        1e-15,
    );
    let a = member(&result, 0, "a");
    // Sagging (+y fibre compressed) is positive Mz.
    close(a.stations.last().unwrap().mz_nm, q * l * l / 8.0, REL, 1e-6);
    close(a.stations[0].mz_nm, 0.0, 0.0, 1e-6);
    close(a.stations[0].vy_n, -q * l / 2.0, REL, 1e-6);
    // Parabolic moment at quarter span: 3qL²/32.
    close(
        station_at(a, l / 4.0).mz_nm,
        3.0 * q * l * l / 32.0,
        REL,
        1e-6,
    );
    close(reaction(&result, 0, "A")[1], q * l / 2.0, REL, 1e-6);
    assert!(result.cases[0].equilibrium.passed);
}

#[test]
fn cantilever_triangular_and_point_loads_inside_the_span() {
    let (l, q0, iz) = (4.0, 9_000.0, 2.0e-5);
    let section = props(5e-3, 1e-5, iz, 1e-5);
    let model = input(
        vec![node("A", [0.0; 3]), node("B", [l, 0.0, 0.0])],
        vec![frame("c", "A", "B", Y, section)],
        vec![fixed("A")],
        vec![
            // Triangular: q0 at the root, zero at the tip: δ = q0 L⁴ / (30 E I).
            case(
                "tri",
                vec![distributed(
                    "c",
                    LoadFrame::Local,
                    [0.0, -q0, 0.0],
                    [0.0; 3],
                )],
            ),
            // Point load at a = 0.25 L: δ_tip = P a² (3L − a) / (6 E I).
            case(
                "p",
                vec![Load::Point {
                    member: "c".into(),
                    frame: LoadFrame::Local,
                    fraction: 0.25,
                    force_n: [0.0, -5_000.0, 0.0],
                    moment_nm: [0.0; 3],
                }],
            ),
        ],
    );
    let result = solved(&model);
    close(
        displacement(&result, 0, "B")[1],
        -q0 * l.powi(4) / (30.0 * E * iz),
        REL,
        1e-15,
    );
    let a = 0.25 * l;
    close(
        displacement(&result, 1, "B")[1],
        -5_000.0 * a * a * (3.0 * l - a) / (6.0 * E * iz),
        REL,
        1e-15,
    );
    let m = member(&result, 1, "c");
    close(station_at(m, 0.0).mz_nm, -5_000.0 * a, REL, 1e-6);
    // Beyond the point load the cantilever is unloaded.
    close(station_at(m, 0.75 * l).mz_nm, 0.0, 0.0, 1e-6);
    close(station_at(m, 0.75 * l).vy_n, 0.0, 0.0, 1e-6);
    close(reaction(&result, 0, "A")[5], q0 * l * l / 6.0, REL, 1e-6);
}

#[test]
fn saint_venant_torsion_of_a_circular_shaft() {
    let (l, d, t): (f64, f64, f64) = (2.5, 0.08, 1_500.0);
    let j = std::f64::consts::PI * d.powi(4) / 32.0;
    let i = std::f64::consts::PI * d.powi(4) / 64.0;
    let model = input(
        vec![node("A", [0.0; 3]), node("B", [0.0, 0.0, l])],
        vec![frame(
            "s",
            "A",
            "B",
            X,
            props(std::f64::consts::PI * d * d / 4.0, i, i, j),
        )],
        vec![fixed("A")],
        vec![case("t", vec![nodal("B", [0.0; 3], [0.0, 0.0, t])])],
    );
    let result = solved(&model);
    close(
        displacement(&result, 0, "B")[5],
        t * l / (G * j),
        REL,
        1e-15,
    );
    let m = member(&result, 0, "s");
    for station in &m.stations {
        close(station.t_nm, t, REL, 1e-9);
        close(station.my_nm, 0.0, 0.0, 1e-9);
    }
}

/// L-shaped space cantilever loaded out of plane: bending of both arms plus
/// torsion of the first arm, δ = P a³/3EI + P b³/3EI + P a b²/GJ.
#[test]
fn space_frame_with_torsion_of_known_section() {
    let (a, b, p) = (3.0, 2.0, 4_000.0);
    let (iz, j) = (4.0e-5, 6.0e-5);
    let section = props(8e-3, 9e-5, iz, j);
    let model = input(
        vec![
            node("O", [0.0; 3]),
            node("K", [a, 0.0, 0.0]),
            node("T", [a, b, 0.0]),
        ],
        vec![
            frame("arm1", "O", "K", Z, section),
            frame("arm2", "K", "T", Z, section),
        ],
        vec![fixed("O")],
        vec![case("p", vec![nodal("T", [0.0, 0.0, -p], [0.0; 3])])],
    );
    let result = solved(&model);
    let expected =
        p * a.powi(3) / (3.0 * E * iz) + p * b.powi(3) / (3.0 * E * iz) + p * a * b * b / (G * j);
    close(displacement(&result, 0, "T")[2], -expected, REL, 1e-15);
    let arm1 = member(&result, 0, "arm1");
    for s in &arm1.stations {
        close(s.t_nm.abs(), p * b, REL, 1e-6);
    }
    let r = reaction(&result, 0, "O");
    close(r[2], p, REL, 1e-9);
    close(r[3], p * b, REL, 1e-6);
}

fn rectangle(b: f64, h: f64, timoshenko: bool) -> SectionProperties {
    let mut p = props(
        b * h,
        h * b.powi(3) / 12.0,
        b * h.powi(3) / 12.0,
        0.1 * b * h.powi(3),
    );
    p.depth_y_m = Some(h);
    p.depth_z_m = Some(b);
    if timoshenko {
        p.shear_area_y_m2 = Some(5.0 / 6.0 * b * h);
        p.shear_area_z_m2 = Some(5.0 / 6.0 * b * h);
    }
    p
}

#[test]
fn timoshenko_adds_shear_deflection_and_converges_to_euler_bernoulli() {
    let (l, p, b) = (2.0, 10_000.0, 0.2);
    let mut previous = f64::INFINITY;
    for h in [1.0, 0.5, 0.2, 0.1, 0.02] {
        let section = rectangle(b, h, true);
        let mut beam = frame("c", "A", "B", Y, section);
        beam.formulation = Formulation::Timoshenko;
        let model = input(
            vec![node("A", [0.0; 3]), node("B", [l, 0.0, 0.0])],
            vec![beam],
            vec![fixed("A")],
            vec![case("p", vec![nodal("B", [0.0, -p, 0.0], [0.0; 3])])],
        );
        let result = solved(&model);
        let bending = p * l.powi(3) / (3.0 * E * section.iz_m4);
        let shear = p * l / (G * section.shear_area_y_m2.unwrap());
        let delta = -displacement(&result, 0, "B")[1];
        close(delta, bending + shear, REL, 1e-15);
        let ratio = delta / bending;
        assert!(ratio > 1.0 && ratio < previous, "h={h}: {ratio}");
        previous = ratio;
    }
    assert!(previous - 1.0 < 1.0e-3);
    // Shear deformation under a span load: SS beam, δ = 5qL⁴/384EI + qL²/(8 G Ay).
    let (l, q) = (3.0, 20_000.0);
    let section = rectangle(0.3, 0.6, true);
    let beam = |id: &str, a: &str, z: &str| Member {
        formulation: Formulation::Timoshenko,
        ..frame(id, a, z, Y, section)
    };
    let model = input(
        vec![
            node("A", [0.0; 3]),
            node("M", [l / 2.0, 0.0, 0.0]),
            node("B", [l, 0.0, 0.0]),
        ],
        vec![beam("a", "A", "M"), beam("b", "M", "B")],
        simple_supports("A", "B"),
        vec![case(
            "q",
            vec![
                distributed("a", LoadFrame::Local, [0.0, -q, 0.0], [0.0, -q, 0.0]),
                distributed("b", LoadFrame::Local, [0.0, -q, 0.0], [0.0, -q, 0.0]),
            ],
        )],
    );
    let result = solved(&model);
    let expected = 5.0 * q * l.powi(4) / (384.0 * E * section.iz_m4)
        + q * l * l / (8.0 * G * section.shear_area_y_m2.unwrap());
    close(-displacement(&result, 0, "M")[1], expected, REL, 1e-15);
}

#[test]
fn inadequate_formulation_is_refused_or_requires_justification() {
    let section = rectangle(0.3, 0.8, false);
    let base = || {
        input(
            vec![node("A", [0.0; 3]), node("B", [2.0, 0.0, 0.0])],
            vec![frame("deep", "A", "B", Y, section)],
            vec![fixed("A")],
            vec![case("p", vec![nodal("B", [0.0, -1.0, 0.0], [0.0; 3])])],
        )
    };
    let refused = analyse(&base());
    assert_eq!(refused.status, AnalysisStatus::Refused);
    let d = &refused.diagnostics[0];
    assert_eq!(d.code, "formulation_outside_domain");
    assert_eq!(d.member.as_deref(), Some("deep"));
    assert!(refused.cases.is_empty());
    let mut justified = base();
    justified.members[0].formulation_justification =
        Some("Ensaio comparativo registrado no memorial.".into());
    let result = solved(&justified);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "euler_bernoulli_justified")
    );
    let mut timoshenko = base();
    timoshenko.members[0].formulation = Formulation::Timoshenko;
    assert_eq!(
        analyse(&timoshenko).status,
        AnalysisStatus::Refused,
        "sem áreas de cisalhamento"
    );
    timoshenko.members[0].section = SectionDefinition::Constant {
        properties: rectangle(0.3, 0.8, true),
    };
    solved(&timoshenko);
}

/// Fixed at A, end B released in rz and supported: propped cantilever.
/// M_A = −qL²/8 (hogging), M_B = 0 exactly, R_B = 3qL/8.
#[test]
fn released_end_keeps_no_spurious_moment() {
    let (l, q) = (5.0, 10_000.0);
    let mut beam = frame("b", "A", "B", Y, props(5e-3, 2e-5, 3e-5, 1e-5));
    beam.releases[1][5] = EndCondition::Released;
    let model = input(
        vec![node("A", [0.0; 3]), node("B", [l, 0.0, 0.0])],
        vec![beam],
        // B fully fixed: only the release lets the member end rotate.
        vec![fixed("A"), fixed("B")],
        vec![case(
            "q",
            vec![distributed(
                "b",
                LoadFrame::Local,
                [0.0, -q, 0.0],
                [0.0, -q, 0.0],
            )],
        )],
    );
    let result = solved(&model);
    let m = member(&result, 0, "b");
    close(m.stations.last().unwrap().mz_nm, 0.0, 0.0, 1e-9 * q * l * l);
    close(m.end_forces_local[1][5], 0.0, 0.0, 1e-9 * q * l * l);
    close(m.stations[0].mz_nm, -q * l * l / 8.0, REL, 1e-6);
    close(reaction(&result, 0, "B")[1], 3.0 * q * l / 8.0, REL, 1e-6);
    close(reaction(&result, 0, "B")[5], 0.0, 0.0, 1e-9 * q * l * l);
    // Rotational spring at the end: between pinned (0) and fixed (qL²/12) end moments.
    let moment_with = |k: f64| {
        let mut model = model.clone();
        model.members[0].releases[1][5] = EndCondition::Spring { stiffness_si: k };
        member(&solved(&model), 0, "b")
            .stations
            .last()
            .unwrap()
            .mz_nm
    };
    close(moment_with(1.0e18), -q * l * l / 12.0, 1e-6, 0.0);
    let soft = moment_with(1.0);
    assert!(soft.abs() < 1e-3 * q * l * l / 12.0);
    let mid = moment_with(3.0 * E * 3e-5 / l);
    assert!(mid < 0.0 && mid.abs() < q * l * l / 12.0 && mid.abs() > soft.abs());
}

#[test]
fn releases_at_both_ends_in_translation_are_a_member_mechanism() {
    let mut beam = frame("b", "A", "B", Y, props(5e-3, 2e-5, 3e-5, 1e-5));
    beam.releases[0][0] = EndCondition::Released;
    beam.releases[1][0] = EndCondition::Released;
    let model = input(
        vec![node("A", [0.0; 3]), node("B", [5.0, 0.0, 0.0])],
        vec![beam],
        vec![fixed("A"), fixed("B")],
        vec![case("p", vec![])],
    );
    let result = analyse(&model);
    assert_eq!(result.status, AnalysisStatus::Refused);
    assert_eq!(result.diagnostics[0].code, "member_mechanism");
    assert_eq!(result.diagnostics[0].member.as_deref(), Some("b"));
}

/// Rigid offset at the root: the flexible length is L − e; the support moment
/// includes the rigid arm. δ_tip = P (L−e)³ / 3EI + θ-free (root rigid).
#[test]
fn rigid_end_offset_by_transformation() {
    let (l, e, p, iz) = (3.0, 0.5, 2_000.0, 1.0e-5);
    let mut beam = frame("b", "A", "B", Y, props(5e-3, 1e-5, iz, 1e-5));
    beam.offsets_m[0] = [e, 0.0, 0.0];
    let model = input(
        vec![node("A", [0.0; 3]), node("B", [l, 0.0, 0.0])],
        vec![beam],
        vec![fixed("A")],
        vec![case("p", vec![nodal("B", [0.0, -p, 0.0], [0.0; 3])])],
    );
    let result = solved(&model);
    let lf = l - e;
    close(
        displacement(&result, 0, "B")[1],
        -p * lf.powi(3) / (3.0 * E * iz),
        REL,
        1e-15,
    );
    close(reaction(&result, 0, "A")[5], p * l, REL, 1e-9);
    let m = member(&result, 0, "b");
    close(m.flexible_length_m, lf, 1e-15, 0.0);
    close(m.stations[0].mz_nm, -p * lf, REL, 1e-9);
    // Offset on an eccentric beam end: vertical offset converts axial force into node moment.
    let mut ecc = frame("b", "A", "B", Y, props(5e-3, 1e-5, iz, 1e-5));
    ecc.offsets_m = [[0.0, 0.2, 0.0], [0.0, 0.2, 0.0]];
    let model = input(
        vec![node("A", [0.0; 3]), node("B", [l, 0.0, 0.0])],
        vec![ecc],
        vec![fixed("A")],
        vec![case("n", vec![nodal("B", [1_000.0, 0.0, 0.0], [0.0; 3])])],
    );
    let result = solved(&model);
    // Axial force N = 1000 along an axis 0.2 m above the nodes; the root moment is 0.
    let m = member(&result, 0, "b");
    for s in &m.stations {
        close(s.n_n, 1_000.0, REL, 1e-9);
        close(s.mz_nm, 1_000.0 * 0.2, REL, 1e-9);
    }
    close(reaction(&result, 0, "A")[5], 0.0, 0.0, 1e-9);
}

#[test]
fn thermal_actions_uniform_and_gradient() {
    let (l, alpha, dt, area, iz) = (4.0, 1.2e-5, 30.0, 5e-3, 2e-5);
    let section = props(area, 1e-5, iz, 1e-5);
    let thermal = |gy: f64| Load::Thermal {
        member: "b".into(),
        uniform_k: dt,
        gradient_y_k_per_m: gy,
        gradient_z_k_per_m: 0.0,
    };
    // Fixed-fixed: N = −E A α ΔT, M = E I α g (constant), no displacement.
    let model = input(
        vec![node("A", [0.0; 3]), node("B", [l, 0.0, 0.0])],
        vec![frame("b", "A", "B", Y, section)],
        vec![fixed("A"), fixed("B")],
        vec![case("t", vec![thermal(50.0)])],
    );
    let result = solved(&model);
    let m = member(&result, 0, "b");
    for s in &m.stations {
        close(s.n_n, -E * area * alpha * dt, REL, 1e-6);
        // Hotter +y fibre elongates: restrained, the member is bent with Mz = E I α g.
        close(s.mz_nm, E * iz * alpha * 50.0, REL, 1e-6);
        close(s.vy_n, 0.0, 0.0, 1e-6);
    }
    // Free cantilever: no force; δ_x = α ΔT L, δ_y = −α g L²/2 (curvature κz = −α g).
    let model = input(
        vec![node("A", [0.0; 3]), node("B", [l, 0.0, 0.0])],
        vec![frame("b", "A", "B", Y, section)],
        vec![fixed("A")],
        vec![case("t", vec![thermal(50.0)])],
    );
    let result = solved(&model);
    let d = displacement(&result, 0, "B");
    close(d[0], alpha * dt * l, REL, 1e-18);
    close(d[1], -alpha * 50.0 * l * l / 2.0, REL, 1e-18);
    for s in &member(&result, 0, "b").stations {
        close(s.mz_nm, 0.0, 0.0, 1e-6);
        close(s.n_n, 0.0, 0.0, 1e-6);
    }
    // Imposed axial strain on a truss bar between pins: N = −E A ε0.
    let model = input(
        vec![node("A", [0.0; 3]), node("B", [l, 0.0, 0.0])],
        vec![truss("b", "A", "B", Y, area)],
        vec![pinned("A"), pinned("B")],
        vec![case(
            "e",
            vec![Load::ImposedStrain {
                member: "b".into(),
                axial_strain: 1e-4,
                curvature_y_per_m: 0.0,
                curvature_z_per_m: 0.0,
            }],
        )],
    );
    let result = solved(&model);
    close(
        member(&result, 0, "b").stations[3].n_n,
        -E * area * 1e-4,
        REL,
        1e-6,
    );
}

/// Tapered cantilever, I(x) = I0 + (I1 − I0) x/L, tip load P:
/// δ = P/E ∫ (L−x)²/I(x) dx = P/(E b³) [c² ln(c/a) − 2c(c−a) + (c² − a²)/2],
/// a = I0, b = (I1−I0)/L, c = I1. Midpoint-property sub-elements converge as n⁻².
#[test]
fn variable_section_converges_with_declared_subdivision() {
    let (l, p, i0, i1): (f64, f64, f64, f64) = (4.0, 1_000.0, 8.0e-5, 1.0e-5);
    let (a, b, c) = (i0, (i1 - i0) / l, i1);
    let exact =
        p / (E * b.powi(3)) * (c * c * (c / a).ln() - 2.0 * c * (c - a) + (c * c - a * a) / 2.0);
    let mut errors = Vec::new();
    for n in [1, 2, 4, 8, 16, 32, 64] {
        let mut beam = frame("t", "A", "B", Y, props(1e-2, 1e-5, i0, 1e-5));
        beam.section = SectionDefinition::Variable {
            stations: vec![
                SectionStation {
                    fraction: 0.0,
                    properties: props(1e-2, 1e-5, i0, 1e-5),
                },
                SectionStation {
                    fraction: 1.0,
                    properties: props(1e-2, 1e-5, i1, 1e-5),
                },
            ],
            interpolation: Interpolation::Linear,
            subdivisions: n,
        };
        let model = input(
            vec![node("A", [0.0; 3]), node("B", [l, 0.0, 0.0])],
            vec![beam],
            vec![fixed("A")],
            vec![case("p", vec![nodal("B", [0.0, -p, 0.0], [0.0; 3])])],
        );
        let result = solved(&model);
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code == "variable_section_discretized")
        );
        let m = member(&result, 0, "t");
        assert_eq!(m.sub_elements, n as usize);
        // Statics are exact at every subdivision.
        close(m.stations[0].mz_nm, -p * l, REL, 1e-9);
        errors.push((-displacement(&result, 0, "B")[1] - exact).abs() / exact);
    }
    for pair in errors.windows(2) {
        assert!(pair[1] < pair[0], "{errors:?}");
    }
    // Second-order convergence once in the asymptotic range (ratio near 4).
    let ratio = errors[5] / errors[6];
    assert!((3.5..4.5).contains(&ratio), "{errors:?}");
    assert!(errors[6] < 2.0e-4, "{errors:?}");
}

#[test]
fn global_distributed_load_on_inclined_member_keeps_equilibrium() {
    let model = input(
        vec![node("A", [0.0; 3]), node("B", [3.0, 0.0, 4.0])],
        vec![frame("r", "A", "B", Y, props(5e-3, 1e-5, 2e-5, 1e-5))],
        vec![pinned("A"), support("B", [O, F, F, F, O, O])],
        vec![case(
            "g",
            vec![distributed(
                "r",
                LoadFrame::Global,
                [0.0, 0.0, -2_000.0],
                [0.0, 0.0, -6_000.0],
            )],
        )],
    );
    let result = solved(&model);
    let eq = &result.cases[0].equilibrium;
    assert!(eq.passed);
    // Total vertical load: L (w0 + w1)/2 with L = 5.
    close(eq.applied_force_n[2], -5.0 * 4_000.0, REL, 1e-9);
    close(eq.reaction_force_n[2], 5.0 * 4_000.0, REL, 1e-6);
}
