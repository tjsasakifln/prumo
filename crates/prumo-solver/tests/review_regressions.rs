//! Regressions for the independent review of PRU-021/022. Expected values are
//! closed-form fixed-fixed beam formulas written here, independent of the
//! engine; tolerances are fixed before the comparison.
mod common;
use common::*;
use prumo_solver::analysis::recheck_equilibrium;
use prumo_solver::*;

const REL: f64 = 1.0e-9;
const Y: [f64; 3] = [0.0, 1.0, 0.0];
const P: f64 = 1_000.0;

/// Reactions (vertical force at A, at B; |moment| at A, at B) of a fixed-fixed
/// beam under a point load P at distance a from A: P b²(3a+b)/L³,
/// P a²(a+3b)/L³, P a b²/L², P a² b/L².
fn fixed_fixed(l: f64, a: f64) -> [f64; 4] {
    let b = l - a;
    [
        P * b * b * (3.0 * a + b) / l.powi(3),
        P * a * a * (a + 3.0 * b) / l.powi(3),
        P * a * b * b / (l * l),
        P * a * a * b / (l * l),
    ]
}

fn beam(origin: [f64; 3], l: f64, subdivisions: Option<u32>, fraction: f64) -> AnalysisInput {
    let section = props(1e-2, 1e-5, 2e-5, 1e-5);
    let mut member = frame("v", "A", "B", Y, section);
    if let Some(n) = subdivisions {
        // Same properties at both stations: the exact answer is the prismatic one.
        member.section = SectionDefinition::Variable {
            stations: vec![
                SectionStation {
                    fraction: 0.0,
                    properties: section,
                },
                SectionStation {
                    fraction: 1.0,
                    properties: section,
                },
            ],
            interpolation: Interpolation::Linear,
            subdivisions: n,
        };
    }
    let b = [origin[0] + l, origin[1], origin[2]];
    input(
        vec![node("A", origin), node("B", b)],
        vec![member],
        vec![fixed("A"), fixed("B")],
        vec![case(
            "p",
            vec![Load::Point {
                member: "v".into(),
                frame: LoadFrame::Local,
                fraction,
                force_n: [0.0, -P, 0.0],
                moment_nm: [0.0; 3],
            }],
        )],
    )
}

fn check(result: &AnalysisResult, l: f64, fraction: f64) {
    let [ra, rb, ma, mb] = fixed_fixed(l, fraction * l);
    let a = reaction(result, 0, "A");
    let b = reaction(result, 0, "B");
    close(a[1], ra, REL, 1e-9 * P);
    close(b[1], rb, REL, 1e-9 * P);
    close(a[5].abs(), ma, REL, 1e-9 * P * l);
    close(b[5].abs(), mb, REL, 1e-9 * P * l);
}

#[test]
fn point_load_at_the_ends_reaches_the_supports() {
    // Before the fix a load at fraction 0 was dropped from the fixed-end
    // forces and the analysis was refused by the equilibrium check.
    for fraction in [0.0, 0.5, 1.0] {
        let l = 4.0;
        let result = solved(&beam([0.0; 3], l, None, fraction));
        check(&result, l, fraction);
    }
}

#[test]
fn point_load_on_sub_element_boundaries_and_rounded_last_station_is_kept() {
    // L = 0.7 m with n = 3 has 0.7·3/3 ≠ 0.7 in floating point; boundaries
    // k/n put the load exactly at the start of a sub-element.
    let l = 0.7;
    for n in [2u32, 3, 4] {
        for k in 0..=n {
            let fraction = f64::from(k) / f64::from(n);
            let result = solved(&beam([0.0; 3], l, Some(n), fraction));
            check(&result, l, fraction);
        }
    }
}

#[test]
fn far_from_origin_a_moment_only_error_is_detected() {
    // Projected coordinates: the beam starts 7 000 km from the origin.
    let origin = [7.0e6, 7.0e6, 0.0];
    let l = 4.0;
    let model = beam(origin, l, None, 0.5);
    let result = solved(&model);
    check(&result, l, 0.5);
    recheck_equilibrium(&model, &result).unwrap();
    // A worker that adds a 5 N·m couple to one reaction (0.1 % of P·L/8) is
    // caught; with moments about the origin this was below the tolerance.
    let mut tampered = result.clone();
    tampered.cases[0].reactions[0].moment_nm[2] += 5.0;
    let error = recheck_equilibrium(&model, &tampered).unwrap_err();
    assert!(error.contains("desequilíbrio"), "{error}");
    // Dropping a reaction is caught as well.
    let mut dropped = result.clone();
    dropped.cases[0].reactions.pop();
    assert!(recheck_equilibrium(&model, &dropped).is_err());
    let reference = result.cases[0].equilibrium.moment_reference_m;
    close(reference[0], origin[0] + l / 2.0, 0.0, 1e-6);
}

#[test]
fn subdivisions_beyond_the_dof_limit_are_refused_before_discretisation() {
    let mut model = beam([0.0; 3], 4.0, Some(1_000), 0.5);
    model.settings.max_dofs = 2_000;
    let result = analyse(&model);
    assert_eq!(result.status, AnalysisStatus::Refused);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "dof_limit_exceeded" && d.message.contains("nós internos")),
        "{:?}",
        result.diagnostics
    );
}

#[test]
fn bending_spring_on_a_truss_end_is_refused_not_ignored() {
    let mut bar = truss("t", "A", "B", Y, 1e-3);
    bar.releases[1][5] = EndCondition::Spring {
        stiffness_si: 1.0e6,
    };
    let model = input(
        vec![node("A", [0.0; 3]), node("B", [2.0, 0.0, 0.0])],
        vec![bar],
        vec![pinned("A"), pinned("B")],
        vec![case("p", vec![])],
    );
    let result = analyse(&model);
    assert_eq!(result.status, AnalysisStatus::Refused);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "truss_end_spring")
    );
}
